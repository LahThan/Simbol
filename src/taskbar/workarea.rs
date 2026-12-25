//! The part of each screen Windows gives maximised windows.
//!
//! Windows' taskbar, hidden while ours runs, can go on holding its strip:
//! switching it to auto-hide should free it, but Windows ignores that for a
//! bar on the side. So the strip is taken back here, and given back with
//! Windows' bar.
//!
//! Explorer puts its own value back whenever it hears of a change, and so
//! would argue with us for ever, every maximised window shaking along. So
//! nothing is announced: the windows already maximised or snapped are moved
//! here instead. Explorer still sets its value for reasons of its own (an
//! app bar came, a screen changed); `Guard` bounds the answers to that.

use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect, MonitorFromWindow};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowRect, IsIconic, IsWindowArranged, IsWindowVisible, IsZoomed, SPI_SETWORKAREA, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE,
    SWP_NOZORDER, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SetWindowPos, SystemParametersInfoW,
};
use windows::core::BOOL;

use super::geometry::Side;
use crate::layout::RectI;
use crate::monitors::MonitorInfo;
use crate::{log, monitors};

/// The side of `screen` a taskbar at `tray` lies along; `None` when it
/// isn't on this screen (or has slid off it).
fn side_of(tray: RectI, screen: RectI) -> Option<Side> {
    let inside = tray.left >= screen.left && tray.top >= screen.top && tray.right <= screen.right && tray.bottom <= screen.bottom;
    if !inside || tray.width() <= 0 || tray.height() <= 0 {
        return None;
    }
    let across = tray.width() >= tray.height();
    match () {
        _ if across && tray.bottom == screen.bottom => Some(Side::Bottom),
        _ if across && tray.top == screen.top => Some(Side::Top),
        _ if !across && tray.left == screen.left => Some(Side::Left),
        _ if !across && tray.right == screen.right => Some(Side::Right),
        _ => None,
    }
}

/// `work` with the strip a bar at `strip` held freed. `None` when that
/// strip isn't what limits it.
pub fn reclaimed(work: RectI, screen: RectI, strip: RectI) -> Option<RectI> {
    let new = match side_of(strip, screen)? {
        Side::Left if work.left == strip.right => RectI { left: screen.left, ..work },
        Side::Right if work.right == strip.left => RectI { right: screen.right, ..work },
        Side::Top if work.top == strip.bottom => RectI { top: screen.top, ..work },
        Side::Bottom if work.bottom == strip.top => RectI { bottom: screen.bottom, ..work },
        _ => return None,
    };
    (new != work).then_some(new)
}

/// `work` with the strip of a bar at `strip` taken out of it. `None` when
/// it already is, or the bar isn't on this screen.
pub fn taken(work: RectI, screen: RectI, strip: RectI) -> Option<RectI> {
    let new = match side_of(strip, screen)? {
        Side::Left => RectI { left: work.left.max(strip.right), ..work },
        Side::Right => RectI { right: work.right.min(strip.left), ..work },
        Side::Top => RectI { top: work.top.max(strip.bottom), ..work },
        Side::Bottom => RectI { bottom: work.bottom.min(strip.top), ..work },
    };
    (new != work).then_some(new)
}

/// `work` once the bars at `gone` hold nothing any more and those at `here`
/// hold their strips. Space other apps' bars hold stays theirs.
pub fn settled(work: RectI, screen: RectI, gone: &[RectI], here: &[RectI]) -> RectI {
    settled_keeping(work, screen, gone, here, &[])
}

/// As `settled`, but never freeing what our app bars at `ours` hold:
/// Windows keeps that strip out of the work area for them.
pub fn settled_keeping(work: RectI, screen: RectI, gone: &[RectI], here: &[RectI], ours: &[RectI]) -> RectI {
    let still_ours = |w: RectI| ours.iter().all(|o| taken(w, screen, *o).is_none());
    let freed = gone.iter().fold(work, |w, g| reclaimed(w, screen, *g).filter(|n| still_ours(*n)).unwrap_or(w));
    here.iter().fold(freed, |w, h| taken(w, screen, *h).unwrap_or(w))
}

/// Where a maximised or snapped window at `r` goes when the work area
/// turns from `old` into `new`: its edges that lay on the old one's follow
/// (a maximised window's lie a frame's width outside it). `None` when none
/// do.
pub fn followed(r: RectI, old: RectI, new: RectI) -> Option<RectI> {
    let edge = |at: i32, was: i32, now: i32| if (at - was).abs() <= FRAME_PX { at + now - was } else { at };
    let moved = RectI {
        left: edge(r.left, old.left, new.left),
        top: edge(r.top, old.top, new.top),
        right: edge(r.right, old.right, new.right),
        bottom: edge(r.bottom, old.bottom, new.bottom),
    };
    (moved != r).then_some(moved)
}

/// The most a window's frame hangs over the work area (physical px).
const FRAME_PX: i32 = 24;

/// Lets a change through at most `GUARD_MAX` times in `GUARD_MS`.
#[derive(Default, Debug)]
pub struct Guard {
    since: u64,
    count: u32,
}

const GUARD_MS: u64 = 10_000;
const GUARD_MAX: u32 = 6;

impl Guard {
    /// How long until it lets a change through again (0: now).
    pub fn opens_in(&self, now: u64) -> u64 {
        if self.count < GUARD_MAX { 0 } else { (self.since + GUARD_MS).saturating_sub(now) }
    }

    pub fn pass(&mut self, now: u64) -> bool {
        if now.saturating_sub(self.since) >= GUARD_MS {
            *self = Guard { since: now, count: 0 };
        }
        self.count += 1;
        self.count <= GUARD_MAX
    }
}

fn rect_i(r: RECT) -> RectI {
    RectI { left: r.left, top: r.top, right: r.right, bottom: r.bottom }
}

/// Every screen: its whole rect and work area.
fn screens() -> Vec<(RectI, RectI)> {
    let of = |m: &MonitorInfo| {
        let r = RECT { left: m.rect.left, top: m.rect.top, right: m.rect.right, bottom: m.rect.bottom };
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let ok = unsafe { GetMonitorInfoW(MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST), &mut mi) }.as_bool();
        ok.then(|| (rect_i(mi.rcMonitor), rect_i(mi.rcWork)))
    };
    monitors::enumerate().iter().filter_map(of).collect()
}

/// The work areas to change, (from, to).
fn changes(gone: &[RectI], here: &[RectI], ours: &[RectI]) -> Vec<(RectI, RectI)> {
    let one = |(screen, work): (RectI, RectI)| (work, settled_keeping(work, screen, gone, here, ours));
    screens().into_iter().map(one).filter(|(old, new)| old != new).collect()
}

/// While our dock runs: the bars at `gone` (Windows' hidden ones, and
/// places our docks had) hold nothing, and our docks at `here` their strips;
/// what our app bars at `ours` hold, Windows keeps for them.
/// Returns true when a change was held back by `guard`: try again later.
pub fn keep(gone: &[RectI], here: &[RectI], ours: &[RectI], guard: &mut Guard, now: u64) -> bool {
    let changes = changes(gone, here, ours);
    if changes.is_empty() {
        return false;
    }
    if !guard.pass(now) {
        return true;
    }
    log::debug(&format!("taskbar: work area of {} screen(s) set", changes.len()));
    changes.into_iter().for_each(|(old, new)| change(old, new));
    false
}

/// Our docks at `gone` leave; Windows' taskbars at `here` are back.
pub fn give_back(gone: &[RectI], here: &[RectI]) {
    changes(gone, here, &[]).into_iter().for_each(|(old, new)| change(old, new));
}

/// Turns the work area `old` of a screen into `new` (until sign-out;
/// Windows doesn't save it) and moves the windows that filled it.
fn change(old: RectI, new: RectI) {
    let mut r = RECT { left: new.left, top: new.top, right: new.right, bottom: new.bottom };
    let quietly = SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0);
    match unsafe { SystemParametersInfoW(SPI_SETWORKAREA, 0, Some((&mut r as *mut RECT).cast()), quietly) } {
        Ok(()) => move_windows(old, new),
        Err(e) => log::debug(&format!("taskbar: work area not set: {e}")),
    }
}

/// Moves the maximised and snapped windows that filled `old` along to `new`.
fn move_windows(old: RectI, new: RectI) {
    struct Walk(HMONITOR, RectI, RectI);
    unsafe extern "system" fn each(hwnd: HWND, lp: LPARAM) -> BOOL {
        // SAFETY: lp is the &Walk passed below, alive for the call.
        let Walk(monitor, old, new) = unsafe { &*(lp.0 as *const Walk) };
        unsafe {
            let fills = IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() && (IsZoomed(hwnd).as_bool() || IsWindowArranged(hwnd).as_bool());
            let mut r = RECT::default();
            if fills
                && MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) == *monitor
                && GetWindowRect(hwnd, &mut r).is_ok()
                && let Some(to) = followed(rect_i(r), *old, *new)
            {
                // Asynchronous: a hung window doesn't hold up the dock.
                let flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS;
                let _ = SetWindowPos(hwnd, None, to.left, to.top, to.width(), to.height(), flags);
            }
        }
        BOOL(1)
    }
    let r = RECT { left: old.left, top: old.top, right: old.right, bottom: old.bottom };
    let walk = Walk(unsafe { MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST) }, old, new);
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&walk as *const Walk as isize));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: RectI = RectI { left: 0, top: 0, right: 1920, bottom: 1080 };
    const LEFT: RectI = RectI { left: 0, top: 0, right: 60, bottom: 1080 };
    const BOTTOM: RectI = RectI { left: 0, top: 1020, right: 1920, bottom: 1080 };

    #[test]
    fn space_our_app_bar_holds_is_never_freed() {
        // Windows' hidden bar held the same bottom strip our dock holds now.
        let work = RectI { bottom: 1020, ..SCREEN };
        assert_eq!(settled_keeping(work, SCREEN, &[BOTTOM], &[], &[BOTTOM]), work);
        // Another strip of Windows' is freed as ever.
        let both = RectI { left: 60, bottom: 1020, ..SCREEN };
        assert_eq!(settled_keeping(both, SCREEN, &[LEFT], &[], &[BOTTOM]), work);
    }

    #[test]
    fn a_hidden_taskbar_gives_its_strip_to_maximised_windows() {
        assert_eq!(settled(RectI { left: 60, ..SCREEN }, SCREEN, &[LEFT], &[]), SCREEN);
        assert_eq!(settled(RectI { bottom: 1020, ..SCREEN }, SCREEN, &[BOTTOM], &[]), SCREEN);
        // Already free: nothing to do.
        assert_eq!(settled(SCREEN, SCREEN, &[LEFT], &[]), SCREEN);
    }

    #[test]
    fn a_dock_that_stays_keeps_only_its_own_strip() {
        let dock = RectI { right: 45, ..LEFT };
        let held = RectI { left: 45, ..SCREEN };
        assert_eq!(settled(RectI { left: 60, ..SCREEN }, SCREEN, &[LEFT], &[dock]), held);
        assert_eq!(settled(held, SCREEN, &[LEFT, dock], &[dock]), held);
        // It starts hiding: the strip goes to the windows.
        assert_eq!(settled(held, SCREEN, &[LEFT, dock], &[]), SCREEN);
        // Ours at the bottom, Windows' on the left: only the left is freed.
        let bottom = RectI { top: 1035, ..SCREEN };
        assert_eq!(settled(RectI { left: 60, ..SCREEN }, SCREEN, &[LEFT], &[bottom]), RectI { bottom: 1035, ..SCREEN });
    }

    #[test]
    fn another_apps_bar_keeps_its_space() {
        // Something else holds 100 px there, past Windows' own bar.
        let work = RectI { left: 160, ..SCREEN };
        assert_eq!(settled(work, SCREEN, &[LEFT], &[]), work);
        // A bar that slid off the screen (real auto-hide) holds nothing, and
        // one on another screen nothing here.
        assert_eq!(settled(SCREEN, SCREEN, &[], &[RectI { left: -58, right: 2, ..LEFT }]), SCREEN);
        assert_eq!(settled(SCREEN, SCREEN, &[], &[RectI { left: 1920, right: 1980, ..LEFT }]), SCREEN);
    }

    #[test]
    fn windows_taskbar_gets_its_strip_back_and_only_once() {
        let dock = RectI { right: 45, ..LEFT };
        let work = RectI { left: 60, ..SCREEN };
        assert_eq!(settled(SCREEN, SCREEN, &[], &[LEFT]), work);
        assert_eq!(settled(RectI { left: 45, ..SCREEN }, SCREEN, &[dock], &[LEFT]), work);
        assert_eq!(settled(work, SCREEN, &[dock], &[LEFT]), work);
    }

    #[test]
    fn maximised_and_snapped_windows_follow_the_work_area() {
        let old = RectI { left: 60, ..SCREEN };
        // Maximised: its frame hangs 9 px over each side.
        let max = RectI { left: 51, top: -9, right: 1929, bottom: 1089 };
        assert_eq!(followed(max, old, SCREEN), Some(RectI { left: -9, ..max }));
        // Snapped left grows; snapped right stays.
        let left = RectI { left: 53, top: 0, right: 990, bottom: 1087 };
        assert_eq!(followed(left, old, SCREEN), Some(RectI { left: -7, ..left }));
        assert_eq!(followed(RectI { left: 990, ..max }, old, SCREEN), None);
    }

    #[test]
    fn it_stops_arguing_with_windows_and_tries_again_later() {
        let mut g = Guard::default();
        assert_eq!((0..8).filter(|i| g.pass(20_000 + i)).count(), 6);
        assert!(g.pass(20_000 + GUARD_MS));
    }

    #[test]
    fn a_change_held_back_is_tried_again_once_the_guard_opens() {
        let mut g = Guard::default();
        (0..6).for_each(|i| assert!(g.pass(20_000 + i)));
        assert!(!g.pass(20_100));
        let wait = g.opens_in(20_100);
        assert_eq!(wait, GUARD_MS - 100);
        assert!(g.pass(20_100 + wait));
    }
}
