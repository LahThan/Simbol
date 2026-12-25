//! Reads the notifications Windows holds (needs package identity: see
//! setup/identity.rs). Runs on its own thread; the UI gets the
//! full list as `AppEvent::Notifications` whenever it changes.

use std::collections::HashSet;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use windows::Foundation::TypedEventHandler;
use windows::UI::Notifications::Management::{UserNotificationListener, UserNotificationListenerAccessStatus};
use windows::UI::Notifications::{KnownNotificationBindings, NotificationKinds, UserNotification};
use windows::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
use windows::Win32::Storage::Packaging::Appx::GetCurrentPackageFullName;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::System::SystemInformation::GetTickCount64;

use super::store::{DismissTracker, NotifItem};
use super::windows_settings;
use crate::events::{AppEvent, EventSender};
use crate::log;

/// Fallback poll period when Windows won't send change events to this app.
const POLL_MS: u64 = 3000;
/// Wait after `ClearNotifications` / `RemoveNotification` before checking what
/// Windows still holds, because WinRT removes toasts asynchronously.
const DISMISS_SETTLE_MS: u64 = 160;
/// Follow-up verification delay after fallback per-ID removals or while
/// tombstones are active.
const DISMISS_VERIFY_MS: u64 = 450;
/// Step and max attempts waiting for Windows' WNF state to reflect a DND toggle.
const DND_SETTLE_STEP_MS: u64 = 30;
const DND_SETTLE_STEPS: usize = 6;
/// 100 ns ticks between 1601-01-01 and 1970-01-01.
const EPOCH_DIFF_TICKS: i64 = 116_444_736_000_000_000;

/// Whether this process runs with a package identity (the sparse package).
pub fn has_package_identity() -> bool {
    let mut len = 0u32;
    unsafe { GetCurrentPackageFullName(&mut len, None) == ERROR_INSUFFICIENT_BUFFER }
}

/// A WinRT `DateTime` (100 ns since 1601) as Unix milliseconds.
pub fn winrt_time_to_unix_ms(universal: i64) -> i64 {
    (universal - EPOCH_DIFF_TICKS) / 10_000
}

/// A toast's text lines as (title, body): the first line, then the rest.
pub fn split_text(lines: &[String]) -> (String, String) {
    let mut it = lines.iter().map(|l| l.trim()).filter(|l| !l.is_empty());
    let title = it.next().unwrap_or_default().to_string();
    let body = it.collect::<Vec<_>>().join("\n");
    (title, body)
}

/// IDs from `targets` that Windows still reports in `current`, needing a
/// fallback `RemoveNotification(id)` call.
pub fn remaining_to_remove(targets: &HashSet<u32>, current: &[NotifItem]) -> Vec<u32> {
    current.iter().map(|i| i.id).filter(|id| targets.contains(id)).collect()
}

/// Computes the next `recv_timeout` wait duration for the listener loop.
pub fn next_wait(active: bool, events: bool, settle_in: Option<Duration>, has_pending_dismiss: bool) -> Option<Duration> {
    let mut wait = (active && !events).then_some(Duration::from_millis(POLL_MS));
    let take_min = |cur: Option<Duration>, cand: Duration| Some(cur.map_or(cand, |c| c.min(cand)));
    if let Some(d) = settle_in {
        wait = take_min(wait, d);
    } else if has_pending_dismiss {
        wait = take_min(wait, Duration::from_millis(DISMISS_VERIFY_MS));
    }
    wait
}

enum Cmd {
    /// Island visible and not paused (poll) or not (sleep).
    Active(bool),
    Refresh,
    Dismiss(u32),
    DismissAll(Vec<u32>),
    SetDnd(bool),
    /// The tab was switched off. Windows' change events hold a sender too, so
    /// the channel doesn't end by itself.
    Stop,
}

enum Wake {
    Cmd(Cmd),
    Timeout,
}

/// Handle to the listener thread; dropping it stops the thread.
pub struct Listener {
    cmd: Sender<Cmd>,
}

impl Listener {
    pub fn start(tx: EventSender) -> Listener {
        let (cmd, rx) = channel();
        let refresh = cmd.clone();
        let spawned = std::thread::Builder::new().name("notifications".into()).spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            if let Err(e) = run(&tx, &rx, refresh) {
                log::debug(&format!("notifications listener stopped: {e}"));
            }
        });
        if let Err(e) = spawned {
            log::debug(&format!("notifications thread failed to start: {e}"));
        }
        Listener { cmd }
    }

    pub fn set_active(&self, on: bool) {
        let _ = self.cmd.send(Cmd::Active(on));
    }

    pub fn dismiss(&self, id: u32) {
        let _ = self.cmd.send(Cmd::Dismiss(id));
    }

    pub fn dismiss_all(&self, ids: Vec<u32>) {
        let _ = self.cmd.send(Cmd::DismissAll(ids));
    }

    pub fn set_dnd(&self, on: bool) {
        let _ = self.cmd.send(Cmd::SetDnd(on));
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = self.cmd.send(Cmd::Stop);
    }
}

fn run(tx: &EventSender, rx: &Receiver<Cmd>, refresh: Sender<Cmd>) -> windows::core::Result<()> {
    let l = UserNotificationListener::Current()?;
    let status = l.RequestAccessAsync()?.join()?;
    if status != UserNotificationListenerAccessStatus::Allowed {
        tx.send(AppEvent::NotificationAccess(false));
        return Ok(());
    }
    tx.send(AppEvent::NotificationAccess(true));
    // Change events are the cheap path; many desktop apps don't get them,
    // so fall back to polling while the island is on screen.
    let handler = TypedEventHandler::new(move |_, _| {
        let _ = refresh.send(Cmd::Refresh);
        Ok(())
    });
    let events = l.NotificationChanged(&handler).ok();
    serve(&l, tx, rx, events.is_some());
    if let Some(token) = events {
        let _ = l.RemoveNotificationChanged(token);
    }
    Ok(())
}

/// Keeps the UI's list up to date until the handle is dropped.
fn serve(l: &UserNotificationListener, tx: &EventSender, rx: &Receiver<Cmd>, events: bool) {
    log::debug(&format!("notifications: change events {}", if events { "on" } else { "off, polling" }));
    let mut active = true;
    let mut last = 0u64;
    let mut pending_dismiss = DismissTracker::default();
    let mut retry_ids: HashSet<u32> = HashSet::new();
    let mut settle_at: Option<Instant> = None;

    let mut broadcast = |items: &[NotifItem], pending: &mut DismissTracker| {
        let filtered = pending.filter(items, tick_ms());
        let h = digest(&filtered);
        if h != last {
            last = h;
            tx.send(AppEvent::Notifications(filtered));
        }
    };

    if let Ok(items) = read_all(l) {
        broadcast(&items, &mut pending_dismiss);
    }

    loop {
        let now_ms = tick_ms();
        let settle_in = settle_at.map(|t| t.saturating_duration_since(Instant::now()));
        let wait = next_wait(active, events, settle_in, pending_dismiss.has_pending(now_ms));
        let Some(wake) = next(rx, wait) else { break };
        match wake {
            Wake::Cmd(Cmd::Active(on)) => {
                active = on;
                if !on {
                    continue;
                }
                if let Ok(items) = read_all(l) {
                    broadcast(&items, &mut pending_dismiss);
                }
            }
            Wake::Cmd(Cmd::Dismiss(id)) => {
                pending_dismiss.mark(id, tick_ms());
                retry_ids.insert(id);
                if let Err(e) = l.RemoveNotification(id) {
                    log::debug(&format!("dismiss failed: {e}"));
                }
                settle_at = Some(Instant::now() + Duration::from_millis(DISMISS_SETTLE_MS));
            }
            Wake::Cmd(Cmd::DismissAll(ids)) => {
                let mut targets: HashSet<u32> = ids.into_iter().collect();
                if let Ok(current) = read_all(l) {
                    targets.extend(current.into_iter().map(|i| i.id));
                }
                pending_dismiss.mark_all(targets.iter().copied(), tick_ms());
                retry_ids.extend(targets);
                if let Err(e) = l.ClearNotifications() {
                    log::debug(&format!("dismiss all failed: {e}"));
                }
                settle_at = Some(Instant::now() + Duration::from_millis(DISMISS_SETTLE_MS));
            }
            Wake::Cmd(Cmd::Refresh) => {
                if let Ok(items) = read_all(l) {
                    broadcast(&items, &mut pending_dismiss);
                }
            }
            Wake::Cmd(Cmd::Stop) => break,
            Wake::Timeout => {
                let settled = settle_at.is_some_and(|t| Instant::now() >= t);
                let expired = pending_dismiss.prune(tick_ms());
                if settled {
                    settle_at = None;
                    match read_all(l) {
                        Ok(items) => {
                            let retries = std::mem::take(&mut retry_ids);
                            let still_there = remaining_to_remove(&retries, &items);
                            if !still_there.is_empty() {
                                for id in still_there {
                                    if let Err(e) = l.RemoveNotification(id) {
                                        log::debug(&format!("fallback dismiss failed for {id}: {e}"));
                                    }
                                }
                                settle_at = Some(Instant::now() + Duration::from_millis(DISMISS_VERIFY_MS));
                            }
                            broadcast(&items, &mut pending_dismiss);
                        }
                        Err(e) => log::debug(&format!("notifications read failed: {e}")),
                    }
                } else if expired || (active && !events) {
                    match read_all(l) {
                        Ok(items) => broadcast(&items, &mut pending_dismiss),
                        Err(e) => log::debug(&format!("notifications read failed: {e}")),
                    }
                }
            }
            Wake::Cmd(Cmd::SetDnd(on)) => {
                if let Err(e) = windows_settings::set_do_not_disturb(on) {
                    log::debug(&format!("set DND failed: {e}"));
                } else {
                    for _ in 0..DND_SETTLE_STEPS {
                        if windows_settings::quiet_hours_wnf().is_some_and(|(cur, _)| cur == on) {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(DND_SETTLE_STEP_MS));
                    }
                }
                tx.send(AppEvent::NotificationAccess(true));
            }
        }
    }
}

/// What to do next: a command, a timeout wakeup, or nothing more.
fn next(rx: &Receiver<Cmd>, wait: Option<Duration>) -> Option<Wake> {
    let got = match wait {
        Some(w) => rx.recv_timeout(w),
        None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
    };
    match got {
        Ok(Cmd::Stop) | Err(RecvTimeoutError::Disconnected) => None,
        Ok(c) => Some(Wake::Cmd(c)),
        Err(RecvTimeoutError::Timeout) => Some(Wake::Timeout),
    }
}

fn read_all(l: &UserNotificationListener) -> windows::core::Result<Vec<NotifItem>> {
    let list = l.GetNotificationsAsync(NotificationKinds::Toast)?.join()?;
    let mut out = Vec::new();
    for n in list {
        match to_item(&n) {
            Ok(i) => out.push(i),
            Err(e) => log::debug(&format!("notification skipped: {e}")),
        }
    }
    Ok(out)
}

fn to_item(n: &UserNotification) -> windows::core::Result<NotifItem> {
    let info = n.AppInfo()?;
    let app = info.DisplayInfo().and_then(|d| d.DisplayName()).map(|s| s.to_string_lossy()).unwrap_or_default();
    let aumid = info.AppUserModelId().map(|s| s.to_string_lossy()).unwrap_or_default();
    let lines: Vec<String> = n
        .Notification()?
        .Visual()?
        .GetBinding(&KnownNotificationBindings::ToastGeneric()?)
        .and_then(|b| b.GetTextElements())
        .map(|els| els.into_iter().filter_map(|t| t.Text().ok()).map(|s| s.to_string_lossy()).collect())
        .unwrap_or_default();
    let (title, body) = split_text(&lines);
    let at_ms = winrt_time_to_unix_ms(n.CreationTime()?.universal_time);
    Ok(NotifItem { id: n.Id()?, aumid, app, title, body, at_ms })
}

fn digest(items: &[NotifItem]) -> u64 {
    let mut h = DefaultHasher::new();
    for i in items {
        (i.id, &i.title, &i.body).hash(&mut h);
    }
    h.finish().max(1)
}

fn tick_ms() -> u64 {
    unsafe { GetTickCount64() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: u32) -> NotifItem {
        NotifItem { id, aumid: String::new(), app: "Mail".into(), title: "t".into(), body: String::new(), at_ms: id as i64 }
    }

    #[test]
    fn winrt_time_converts_to_unix_ms() {
        assert_eq!(winrt_time_to_unix_ms(EPOCH_DIFF_TICKS), 0);
        assert_eq!(winrt_time_to_unix_ms(EPOCH_DIFF_TICKS + 15_000), 1);
    }

    #[test]
    fn reading_ends_with_the_handle_although_windows_still_holds_a_sender() {
        let (cmd, rx) = channel();
        let windows = cmd.clone();
        let l = Listener { cmd };
        l.dismiss(7);
        drop(l);
        let soon = Some(Duration::from_millis(1));
        assert!(matches!(next(&rx, soon), Some(Wake::Cmd(Cmd::Dismiss(7)))));
        assert!(next(&rx, soon).is_none());
        drop(windows);
    }

    #[test]
    fn first_text_line_is_the_title_rest_is_body() {
        let l = ["  Anna ".to_string(), "".into(), "Lunch?".into(), "At 1".into()];
        assert_eq!(split_text(&l), ("Anna".into(), "Lunch?\nAt 1".into()));
        assert_eq!(split_text(&[]), (String::new(), String::new()));
    }

    #[test]
    fn fallback_removal_only_targets_dismissed_ids_not_brand_new_toasts() {
        let targets = HashSet::from([10, 11, 12]);
        let current = [item(11), item(13)];
        assert_eq!(remaining_to_remove(&targets, &current), [11]);
    }

    #[test]
    fn next_wait_prioritizes_settle_timer_and_sleeps_when_idle() {
        assert_eq!(next_wait(false, true, None, false), None);
        assert_eq!(next_wait(true, false, None, false), Some(Duration::from_millis(POLL_MS)));
        assert_eq!(next_wait(true, true, None, false), None);
        assert_eq!(
            next_wait(true, false, Some(Duration::from_millis(120)), true),
            Some(Duration::from_millis(120))
        );
        assert_eq!(
            next_wait(false, true, None, true),
            Some(Duration::from_millis(DISMISS_VERIFY_MS))
        );
    }
}
