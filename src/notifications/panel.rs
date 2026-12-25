//! The Notifications tab: what Windows' notification centre holds, grouped
//! by app. Click opens the app, × dismisses (in Windows too).

use std::collections::{HashMap, HashSet};

use super::windows_settings::{self, Allowed};
use std::time::{SystemTime, UNIX_EPOCH};

use windows::Win32::System::SystemInformation::GetTickCount64;

use super::listener::{Listener, has_package_identity};
use super::store::{DismissTracker, NotifItem, NotifStore, is_muted, muted_with};
use super::swipe::{Lift, Swipe};
use crate::clipboard::panel::relative_time;
use crate::config::Rgba;
use crate::events::AppEvent;
use crate::i18n::tr;
use crate::layout::RectF;
use crate::panels::{Ctx, Panel, PanelId, StripIndicator};
use crate::popups::PopupKind;
use crate::setup::identity::{self, Outcome};
use crate::ui::hit::{Action, HitRegion};
use crate::ui::painter::{Align, Painter, TextStyle};

const HEAD_H: f32 = 24.0;
const GROUP_H: f32 = 22.0;
const ITEM_H: f32 = 54.0;
const GAP: f32 = 6.0;
const WHEEL_STEP: f32 = 48.0;
const CLEAR_CONFIRM_MS: u64 = 3000;
/// How long an optimistic DND toggle holds before snapping back to live OS state.
const DND_PENDING_MS: u64 = 2500;
const DANGER: Rgba = Rgba(0xFF, 0x45, 0x3A, 0xFF);
const GLYPH_BELL: char = '\u{EA8F}';
const GLYPH_CLOSE: char = '\u{E711}';
const GLYPH_DOT: char = '\u{E91F}';
const GLYPH_MUTE: char = '\u{E7ED}';
/// Quiet Hours crescent moon glyph (present in both Segoe Fluent Icons and Win10 MDL2).
const GLYPH_DND: char = '\u{E708}';

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NotifAction {
    Open(u32),
    Dismiss(u32),
    DismissAll,
    /// Toggle Windows Do Not Disturb (Quiet Hours) on/off.
    ToggleDnd,
    /// Never pop up this item's app again.
    Mute(u32),
    /// Get the identity Windows asks for.
    SetUp,
}

/// Where the panel stands with Windows.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Access {
    /// The exe has no package identity yet.
    NoIdentity,
    /// It is getting one.
    SettingUp,
    Waiting,
    Denied,
    Allowed,
}

/// Items that should pop up: new since the last list, not muted, and only
/// after the first list (what was already there at start isn't news).
/// `banner`: whether Windows lets the item's app show banners.
pub fn new_popups<'a>(known: &HashSet<u32>, items: &'a [NotifItem], muted: &[String], primed: bool, banner: &dyn Fn(&NotifItem) -> bool) -> Vec<&'a NotifItem> {
    if !primed {
        return Vec::new();
    }
    items.iter().filter(|i| !known.contains(&i.id) && !is_muted(&i.app, muted) && banner(i)).collect()
}

/// Whether the panel should queue popup banners for new notifications.
fn allow_popups(cfg_enabled: bool, suppressed: bool) -> bool {
    cfg_enabled && !suppressed
}

/// Resolves displayed DND state from live OS state and an optional in-flight
/// optimistic toggle `(target, started_ms)`.
fn resolve_dnd_state(pending: &mut Option<(bool, u64)>, os_dnd: bool, now_ms: u64) -> bool {
    if let Some((target, at)) = *pending {
        if os_dnd == target || now_ms.saturating_sub(at) >= DND_PENDING_MS {
            *pending = None;
            return os_dnd;
        }
        return target;
    }
    os_dnd
}

/// Layout choice for the Do Not Disturb header button next to the Clear All button.
#[derive(Clone, Copy, Debug, PartialEq)]
enum DndButton {
    Full(RectF),
    Compact(RectF),
    Hidden,
}

fn layout_dnd_button(left_end: f32, right_edge: f32, y: f32, h: f32, label_w: f32) -> DndButton {
    let avail = (right_edge - left_end).max(0.0);
    let full_w = label_w + 35.0;
    let compact_w = 28.0;
    if full_w <= avail {
        DndButton::Full(RectF { x: right_edge - full_w, y, w: full_w, h })
    } else if compact_w <= avail {
        DndButton::Compact(RectF { x: right_edge - compact_w, y, w: compact_w, h })
    } else {
        DndButton::Hidden
    }
}

/// The badge on the closed island counts at most this many (#73).
const BADGE_MOST: usize = 9;

/// Unread notifications after `fresh` new ones: they add up while the tab
/// is closed, and are all seen while it is open.
fn unread_after(unread: usize, fresh: usize, open: bool) -> usize {
    if open { 0 } else { unread + fresh }
}

/// The small count on the closed island; none while all are read.
fn unread_badge(n: usize) -> Option<String> {
    match n {
        0 => None,
        n if n > BADGE_MOST => Some(format!("{BADGE_MOST}+")),
        n => Some(n.to_string()),
    }
}

/// A card in view as last drawn: all of it, and the part the list shows.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Card {
    id: u32,
    whole: RectF,
    seen: RectF,
}

/// The card a press at (`x`, `y`) may swipe: in its shown part, and not on
/// its buttons (placed by the whole card, scrolled partly out of view or not).
fn card_at(cards: &[Card], x: f32, y: f32) -> Option<Card> {
    cards.iter().copied().find(|c| c.seen.contains(x, y) && !card_buttons(c.whole).iter().any(|b| b.contains(x, y)))
}

/// A card's mute and close buttons, at its top right.
fn card_buttons(r: RectF) -> [RectF; 2] {
    let at = |from_right: f32| RectF { x: r.x + r.w - from_right, y: r.y + 4.0, w: 26.0, h: 26.0 };
    [at(58.0), at(30.0)]
}

/// Total height of the grouped list.
pub fn list_height(groups: &[(String, Vec<&NotifItem>)]) -> f32 {
    groups.iter().map(|(_, v)| GROUP_H + v.len() as f32 * (ITEM_H + GAP)).sum()
}

/// The sending app's picture in a notification's row (DIP).
const APP_ICON: f32 = 28.0;
/// Shown until the app's picture is ready, or when it has none.
const GLYPH_NOTE: char = '\u{EA8F}';

pub struct NotifPanel {
    store: NotifStore,
    access: Access,
    listener: Option<Listener>,
    primed: bool,
    /// New notifications since the tab was last open.
    unread: usize,
    is_open: bool,
    scroll: f32,
    clear_armed: Option<u64>,
    popups: Vec<PopupKind>,
    /// A card being pressed or swiped (#73).
    swipe: Option<Swipe>,
    /// The cards in view as last drawn, to find the one pressed.
    cards: Vec<Card>,
    /// Recently dismissed IDs suppressed against stale async WinRT snapshots.
    dismissed: DismissTracker,
    /// Windows Do Not Disturb (Quiet Hours) state shown on the header pill.
    dnd: bool,
    /// Optimistic DND toggle state while COM finishes applying the change.
    dnd_pending: Option<(bool, u64)>,
}

impl NotifPanel {
    pub fn new(ctx_tx: &crate::events::EventSender) -> Self {
        let identity = has_package_identity();
        if identity {
            crate::ui::app_icons::start(ctx_tx.clone());
        }
        NotifPanel {
            store: NotifStore::default(),
            access: if identity { Access::Waiting } else { Access::NoIdentity },
            listener: identity.then(|| Listener::start(ctx_tx.clone())),
            primed: false,
            unread: 0,
            is_open: false,
            scroll: 0.0,
            clear_armed: None,
            popups: Vec::new(),
            swipe: None,
            cards: Vec::new(),
            dismissed: DismissTracker::default(),
            dnd: windows_settings::do_not_disturb(),
            dnd_pending: None,
        }
    }

    fn refresh_dnd(&mut self) {
        let os_dnd = windows_settings::do_not_disturb();
        self.dnd = resolve_dnd_state(&mut self.dnd_pending, os_dnd, tick_ms());
    }

    fn take_list(&mut self, items: &[NotifItem], ctx: &Ctx) {
        let now_ms = tick_ms();
        let os_dnd = windows_settings::do_not_disturb();
        let user_quiet = windows_settings::user_notification_state_quiet();
        let suppressed = windows_settings::popups_suppressed(os_dnd, user_quiet);
        self.dnd = resolve_dnd_state(&mut self.dnd_pending, os_dnd, now_ms);

        // What was turned off in Windows stays off here too.
        let mut looked: HashMap<String, Allowed> = HashMap::new();
        let mut allowed = |i: &NotifItem| *looked.entry(i.aumid.clone()).or_insert_with(|| windows_settings::for_app(&i.aumid));
        self.apply_snapshot(
            items,
            now_ms,
            &ctx.cfg.notifications.muted_apps,
            ctx.cfg.notifications.without_banners,
            ctx.cfg.popups.notifications,
            suppressed,
            &mut allowed,
        );
    }

    fn apply_snapshot(
        &mut self,
        items: &[NotifItem],
        now_ms: u64,
        muted: &[String],
        without_banners: bool,
        popups_enabled: bool,
        suppressed: bool,
        policy: &mut dyn FnMut(&NotifItem) -> Allowed,
    ) {
        let live = self.dismissed.filter(items, now_ms);
        let mut kept = Vec::with_capacity(live.len());
        let mut banners = HashSet::new();
        for item in live {
            let allow = policy(&item);
            if allow == Allowed::Nothing {
                continue;
            }
            if windows_settings::pops(allow, without_banners) {
                banners.insert(item.id);
            }
            kept.push(item);
        }
        let mut known: HashSet<u32> = self.store.items.iter().map(|i| i.id).collect();
        for i in &kept {
            if self.dismissed.was_dismissed(i.id) {
                known.insert(i.id);
            }
        }
        let fresh = new_popups(&known, &kept, muted, self.primed, &|i| banners.contains(&i.id));
        if allow_popups(popups_enabled, suppressed) {
            self.popups.extend(fresh.iter().map(|i| PopupKind::Notification {
                app: i.app.clone(),
                title: i.title.clone(),
                body: i.body.clone(),
                aumid: i.aumid.clone(),
            }));
        }
        self.unread = unread_after(self.unread, fresh.len(), self.is_open);
        let ids: HashSet<u32> = kept.iter().map(|i| i.id).collect();
        self.store.sync(&ids);
        for i in kept {
            self.store.upsert(i);
        }
        self.primed = true;
    }

    /// Opens the app that sent `id`, which is then read: it leaves the list,
    /// as in Windows' notification centre (#73).
    fn open(&mut self, id: u32) {
        if let Some(i) = self.store.items.iter().find(|i| i.id == id) {
            // Checked and opened as a shell item, never as an
            // explorer.exe command line.
            if !i.aumid.is_empty() {
                crate::search::running::go_to(&i.aumid, &i.app);
            }
        }
        self.dismiss(id);
    }

    fn dismiss(&mut self, id: u32) {
        self.store.remove(id);
        self.dismissed.mark(id, tick_ms());
        if let Some(l) = &self.listener {
            l.dismiss(id);
        }
    }

    fn draw_message(&self, p: &mut Painter, r: RectF, title: &str, sub: &str) {
        let theme = p.theme.clone();
        let mid = r.y + r.h / 2.0;
        p.icon(GLYPH_BELL, RectF { y: mid - 46.0, h: 30.0, ..r }, 22.0, theme.subtext);
        let t = TextStyle { size: 14.0, weight: 700, color: theme.text, align: Align::Center, ..TextStyle::default() };
        p.text(title, RectF { y: mid - 10.0, h: 20.0, ..r }, &t);
        let s = TextStyle { size: 12.0, color: theme.subtext, align: Align::Center, ..TextStyle::default() };
        p.text(sub, RectF { y: mid + 12.0, h: 18.0, ..r }, &s);
    }

    fn draw_head(&self, p: &mut Painter, r: RectF, count: usize, hits: &mut Vec<HitRegion>) {
        let theme = p.theme.clone();
        let t = TextStyle { size: 13.0, weight: 700, color: theme.text, ..TextStyle::default() };
        let title = tr("Notifications");
        let tw = p.text_width(title, &t).ceil().min(r.w * 0.45);
        p.text(title, RectF { w: tw + 2.0, ..r }, &t);
        let c = TextStyle { size: 12.0, color: theme.subtext, ..TextStyle::default() };
        let count_text = count.to_string();
        let count_x = r.x + tw + 8.0;
        let count_w = p.text_width(&count_text, &c).ceil().max(14.0);
        p.text(&count_text, RectF { x: count_x, w: count_w + 4.0, ..r }, &c);
        let left_end = count_x + count_w + 10.0;

        let mut right_edge = r.x + r.w;
        if count > 0 {
            let armed = self.clear_armed.is_some_and(|t| tick_ms().saturating_sub(t) <= CLEAR_CONFIRM_MS);
            let (label, least, fg, bg) = if armed {
                (tr("Clear all?"), 84.0, DANGER, Rgba(DANGER.0, DANGER.1, DANGER.2, 0x33))
            } else {
                (tr("Clear all"), 72.0, theme.subtext, Rgba(theme.text.0, theme.text.1, theme.text.2, 0x14))
            };
            let st = TextStyle { size: 11.5, weight: 600, color: fg, align: Align::Center, ..TextStyle::default() };
            let w = (p.text_width(label, &st).ceil() + 22.0).max(least);
            let b = RectF { x: right_edge - w, w, ..r };
            p.round_rect(b, r.h / 2.0, bg);
            p.text(label, b, &st);
            hits.push(HitRegion { rect: b, action: Action::Notif(NotifAction::DismissAll), drag: false });
            right_edge = b.x - 6.0;
        }

        let (dnd_fg, dnd_bg) = if self.dnd {
            (theme.accent, Rgba(theme.accent.0, theme.accent.1, theme.accent.2, 0x33))
        } else {
            (theme.subtext, Rgba(theme.text.0, theme.text.1, theme.text.2, 0x14))
        };
        let dnd_label = tr("Do not disturb");
        let dnd_st = TextStyle { size: 11.5, weight: 600, color: dnd_fg, align: Align::Left, ..TextStyle::default() };
        let label_w = p.text_width(dnd_label, &dnd_st).ceil();
        match layout_dnd_button(left_end, right_edge, r.y, r.h, label_w) {
            DndButton::Full(b) => {
                p.round_rect(b, r.h / 2.0, dnd_bg);
                p.icon(GLYPH_DND, RectF { x: b.x + 8.0, w: 13.0, ..b }, 11.5, dnd_fg);
                p.text(dnd_label, RectF { x: b.x + 25.0, w: label_w + 2.0, ..b }, &dnd_st);
                hits.push(HitRegion { rect: b, action: Action::Notif(NotifAction::ToggleDnd), drag: false });
            }
            DndButton::Compact(b) => {
                p.round_rect(b, r.h / 2.0, dnd_bg);
                p.icon(GLYPH_DND, b, 12.0, dnd_fg);
                hits.push(HitRegion { rect: b, action: Action::Notif(NotifAction::ToggleDnd), drag: false });
            }
            DndButton::Hidden => {}
        }
    }

    fn draw_item(&self, p: &mut Painter, r: RectF, it: &NotifItem, now: i64, hits: &mut Vec<HitRegion>) {
        let theme = p.theme.clone();
        // A card being swiped follows the pointer.
        let r = match self.swipe.filter(|s| s.id() == it.id) {
            Some(s) => RectF { x: r.x + s.offset(), ..r },
            None => r,
        };
        p.round_rect(r, 12.0, Rgba(theme.text.0, theme.text.1, theme.text.2, 0x12));
        hits.push(HitRegion { rect: r, action: Action::Notif(NotifAction::Open(it.id)), drag: false });
        // The app's own picture says who sent it (#24).
        let pic = RectF { x: r.x + 12.0, y: r.y + (r.h - APP_ICON) / 2.0, w: APP_ICON, h: APP_ICON };
        match crate::ui::app_icons::get(&it.aumid) {
            Some(bmp) => p.scaled_image(&bmp, pic),
            None => p.icon(GLYPH_NOTE, pic, 16.0, theme.subtext),
        }
        let x = pic.x + pic.w + 10.0;
        let w = r.x + r.w - 94.0 - x;
        let title = TextStyle { size: 12.5, weight: 700, color: theme.text, ..TextStyle::default() };
        p.text(&it.title, RectF { x, y: r.y + 8.0, w, h: 18.0 }, &title);
        let body = TextStyle { size: 12.0, color: theme.subtext, ..TextStyle::default() };
        let line = it.body.lines().next().unwrap_or("");
        p.text(line, RectF { x, y: r.y + 28.0, w, h: 18.0 }, &body);
        let age = TextStyle { size: 11.0, color: theme.subtext, align: Align::Right, ..TextStyle::default() };
        p.text(&relative_time(now, it.at_ms), RectF { x: r.x + r.w - 94.0, y: r.y + 8.0, w: 30.0, h: 18.0 }, &age);
        let [mute, close] = card_buttons(r);
        p.icon(GLYPH_MUTE, mute, 11.0, theme.subtext);
        hits.push(HitRegion { rect: mute, action: Action::Notif(NotifAction::Mute(it.id)), drag: false });
        p.icon(GLYPH_CLOSE, close, 10.0, theme.subtext);
        hits.push(HitRegion { rect: close, action: Action::Notif(NotifAction::Dismiss(it.id)), drag: false });
    }
}

impl Panel for NotifPanel {
    fn id(&self) -> PanelId {
        PanelId::Notifications
    }

    fn on_open(&mut self, _ctx: &mut Ctx) {
        self.is_open = true;
        self.unread = 0;
        self.refresh_dnd();
    }

    fn on_close(&mut self, _ctx: &mut Ctx) {
        self.is_open = false;
        self.clear_armed = None;
        self.swipe = None;
    }

    fn draw(&mut self, p: &mut Painter, area: RectF, hits: &mut Vec<HitRegion>) {
        // Only what this drawing shows can be pressed.
        self.cards.clear();
        match self.access {
            Access::NoIdentity => {
                self.draw_message(p, RectF { h: area.h - 40.0, ..area }, tr("Notifications need your permission"), tr("Windows asks once; Simbol then restarts"));
                let accent = p.theme.accent;
                let ink = Rgba(0x10, 0x10, 0x12, 0xFF);
                let st = TextStyle { size: 12.5, weight: 700, color: ink, align: Align::Center, ..TextStyle::default() };
                let label = tr("Set up");
                let bw = (p.text_width(label, &st).ceil() + 28.0).max(92.0);
                let b = RectF { x: area.x + (area.w - bw) / 2.0, y: area.y + area.h / 2.0 + 24.0, w: bw, h: 30.0 };
                p.round_rect(b, 15.0, accent);
                p.text(label, b, &st);
                hits.push(HitRegion { rect: b, action: Action::Notif(NotifAction::SetUp), drag: false });
                return;
            }
            Access::SettingUp => {
                return self.draw_message(p, area, tr("Setting up"), tr("Say Yes when Windows asks"));
            }
            Access::Denied => {
                return self.draw_message(p, area, tr("Notification access is off"), tr("Allow it in Windows Settings › Privacy & security › Notifications"));
            }
            Access::Waiting | Access::Allowed => {}
        }
        self.refresh_dnd();
        let groups = self.store.grouped();
        self.draw_head(p, RectF { h: HEAD_H, ..area }, self.store.items.len(), hits);
        let list = RectF { y: area.y + HEAD_H + 8.0, h: area.h - HEAD_H - 8.0, ..area };
        if groups.is_empty() {
            return self.draw_message(p, list, tr("You're all caught up"), tr("New notifications from your apps show up here"));
        }
        self.scroll = self.scroll.clamp(0.0, (list_height(&groups) - list.h).max(0.0));
        crate::ui::scroll::report(list, self.scroll, list_height(&groups), false, WHEEL_STEP);
        let now = now_unix_ms();
        let theme = p.theme.clone();
        p.push_clip(list);
        let mut y = list.y - self.scroll;
        for (app, items) in &groups {
            let st = TextStyle { size: 11.5, weight: 600, color: theme.subtext, ..TextStyle::default() };
            p.text(app, RectF { x: list.x + 4.0, y, w: list.w - 8.0, h: GROUP_H }, &st);
            y += GROUP_H;
            for it in items {
                let r = RectF { x: list.x, y, w: list.w, h: ITEM_H };
                if r.y + r.h >= list.y && r.y <= list.y + list.h {
                    self.draw_item(p, r, it, now, hits);
                    let seen = RectF { y: r.y.max(list.y), h: (r.y + r.h).min(list.y + list.h) - r.y.max(list.y), ..r };
                    self.cards.push(Card { id: it.id, whole: r, seen });
                }
                y += ITEM_H + GAP;
            }
        }
        p.pop_clip();
        clip_list_hits(hits, list);
    }

    fn on_action(&mut self, a: &Action, ctx: &mut Ctx) -> bool {
        let Action::Notif(a) = a else { return false };
        match *a {
            NotifAction::Open(id) => self.open(id),
            NotifAction::Dismiss(id) => self.dismiss(id),
            NotifAction::Mute(id) => {
                let Some(app) = self.store.items.iter().find(|i| i.id == id).map(|i| i.app.clone()) else { return false };
                let list = muted_with(&ctx.cfg.notifications.muted_apps, &app);
                if let Err(e) = crate::settings::edit::save_key("notifications", "muted_apps", &crate::settings::edit::toml_array(&list)) {
                    crate::log::debug(&format!("mute failed: {e}"));
                }
            }
            NotifAction::SetUp => {
                self.access = Access::SettingUp;
                let tx = ctx.tx.clone();
                crate::net::spawn("identity", move || {
                    let exe = std::env::current_exe().unwrap_or_default();
                    tx.send(AppEvent::Identity(identity::set_up(&exe)));
                });
            }
            NotifAction::ToggleDnd => {
                let target = !self.dnd;
                self.dnd = target;
                self.dnd_pending = Some((target, tick_ms()));
                if let Some(l) = &self.listener {
                    l.set_dnd(target);
                } else {
                    crate::net::spawn("dnd-toggle", move || {
                        if let Err(e) = windows_settings::set_do_not_disturb(target) {
                            crate::log::debug(&format!("dnd toggle failed: {e}"));
                        }
                    });
                }
            }
            NotifAction::DismissAll => {
                let armed = self.clear_armed.is_some_and(|t| tick_ms().saturating_sub(t) <= CLEAR_CONFIRM_MS);
                if !armed {
                    self.clear_armed = Some(tick_ms());
                    return true;
                }
                self.clear_armed = None;
                let ids = self.store.clear();
                self.dismissed.mark_all(ids.iter().copied(), tick_ms());
                self.unread = 0;
                if let Some(l) = &self.listener {
                    l.dismiss_all(ids);
                }
            }
        }
        true
    }

    fn on_event(&mut self, e: &AppEvent, ctx: &mut Ctx) -> bool {
        match e {
            AppEvent::NotificationAccess(ok) => {
                self.access = if *ok { Access::Allowed } else { Access::Denied };
                self.refresh_dnd();
                true
            }
            AppEvent::Identity(how) if *how != Outcome::Done => {
                self.access = Access::NoIdentity;
                true
            }
            AppEvent::Notifications(items) if ctx.cfg.notifications.enabled => {
                self.access = Access::Allowed;
                self.take_list(items, ctx);
                true
            }
            _ => false,
        }
    }

    fn smooth_wheel(&self) -> bool {
        true
    }

    fn set_scroll(&mut self, v: f32) {
        self.scroll = v;
    }

    fn on_wheel(&mut self, delta: i32) -> bool {
        self.scroll -= delta as f32 / 120.0 * WHEEL_STEP;
        true
    }

    fn on_visibility(&mut self, visible: bool) {
        if let Some(l) = &self.listener {
            l.set_active(visible);
        }
    }

    fn take_popups(&mut self) -> Vec<PopupKind> {
        std::mem::take(&mut self.popups)
    }

    /// A press on a card, not on its buttons, may become a swipe (#73).
    fn on_press(&mut self, x: f32, y: f32, _ctx: &mut Ctx) -> bool {
        self.swipe = card_at(&self.cards, x, y).map(|c| Swipe::start(c.id, x, y, c.whole.w, self.scroll));
        self.swipe.is_some()
    }

    fn on_press_move(&mut self, x: f32, y: f32) {
        if let Some(s) = &mut self.swipe {
            s.move_to(x, y);
            if let Some(to) = s.scroll() {
                self.scroll = to;
            }
        }
    }

    fn on_press_end(&mut self, let_go: bool, _ctx: &mut Ctx) -> bool {
        let Some(s) = self.swipe.take() else { return false };
        if let_go {
            match s.end() {
                Lift::Tap(id) => self.open(id),
                Lift::Dismiss(id) => self.dismiss(id),
                Lift::Back => {}
            }
        }
        true
    }

    fn strip_indicator(&self) -> Option<StripIndicator> {
        unread_badge(self.unread).map(|n| StripIndicator { glyph: GLYPH_DOT, color: DANGER, badge: Some(n) })
    }
}

fn now_unix_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

fn tick_ms() -> u64 {
    unsafe { GetTickCount64() }
}

/// Clips scrolled notification-row hit regions to the visible list bounds,
/// dropping any that lie completely outside. Without clipping, a card scrolled
/// partly behind the header extends over `Clear all` and steals its clicks.
fn clip_list_hits(hits: &mut Vec<HitRegion>, list: RectF) {
    let top = list.y;
    let bot = list.y + list.h;
    hits.retain_mut(|h| {
        if !matches!(h.action, Action::Notif(NotifAction::Open(_) | NotifAction::Dismiss(_) | NotifAction::Mute(_))) {
            return true;
        }
        let y0 = h.rect.y.max(top);
        let y1 = (h.rect.y + h.rect.h).min(bot);
        if y1 <= y0 {
            return false;
        }
        h.rect.y = y0;
        h.rect.h = y1 - y0;
        true
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notifications::store::DISMISS_TOMBSTONE_MS;

    fn n(id: u32, app: &str) -> NotifItem {
        NotifItem { id, aumid: String::new(), app: app.into(), title: "t".into(), body: String::new(), at_ms: id as i64 }
    }

    fn panel_for_test() -> NotifPanel {
        NotifPanel {
            store: NotifStore::default(),
            access: Access::Allowed,
            listener: None,
            primed: true,
            unread: 0,
            is_open: false,
            scroll: 0.0,
            clear_armed: None,
            popups: Vec::new(),
            swipe: None,
            cards: Vec::new(),
            dismissed: DismissTracker::default(),
            dnd: false,
            dnd_pending: None,
        }
    }

    #[test]
    fn a_press_on_a_half_hidden_cards_buttons_is_not_a_swipe() {
        // The card's top is scrolled under the header; its buttons are where
        // the whole card puts them, not where its visible part starts.
        let whole = RectF { x: 0.0, y: 80.0, w: 400.0, h: 60.0 };
        let seen = RectF { y: 100.0, h: 40.0, ..whole };
        let cards = [Card { id: 7, whole, seen }];
        let [mute, close] = card_buttons(whole);
        assert!(close.y + close.h > seen.y, "the close button still shows");
        assert_eq!(card_at(&cards, close.x + 5.0, seen.y + 2.0), None);
        assert_eq!(card_at(&cards, mute.x + 5.0, seen.y + 2.0), None);
        assert_eq!(card_at(&cards, 50.0, 120.0).map(|c| c.id), Some(7));
        assert_eq!(card_at(&cards, 50.0, 85.0), None, "hidden under the header");
    }

    #[test]
    fn scrolled_cards_are_clipped_to_the_list_so_clear_all_keeps_clicks() {
        use crate::ui::hit::hit_test;
        let clear = RectF { x: 300.0, y: 10.0, w: 80.0, h: 24.0 };
        let list = RectF { x: 0.0, y: 40.0, w: 400.0, h: 120.0 };
        let mut hits = vec![
            HitRegion { rect: clear, action: Action::Notif(NotifAction::DismissAll), drag: false },
            // Partially scrolled under the header (overlaps `clear`).
            HitRegion { rect: RectF { x: 0.0, y: 10.0, w: 400.0, h: 60.0 }, action: Action::Notif(NotifAction::Open(1)), drag: false },
            HitRegion { rect: RectF { x: 320.0, y: 14.0, w: 24.0, h: 24.0 }, action: Action::Notif(NotifAction::Mute(1)), drag: false },
            HitRegion { rect: RectF { x: 350.0, y: 14.0, w: 24.0, h: 24.0 }, action: Action::Notif(NotifAction::Dismiss(1)), drag: false },
            // Completely above / below the list.
            HitRegion { rect: RectF { x: 0.0, y: 0.0, w: 400.0, h: 30.0 }, action: Action::Notif(NotifAction::Open(2)), drag: false },
            HitRegion { rect: RectF { x: 0.0, y: 170.0, w: 400.0, h: 40.0 }, action: Action::Notif(NotifAction::Open(3)), drag: false },
            // Partially extending past the bottom of the list.
            HitRegion { rect: RectF { x: 0.0, y: 140.0, w: 400.0, h: 50.0 }, action: Action::Notif(NotifAction::Open(4)), drag: false },
        ];
        clip_list_hits(&mut hits, list);
        assert_eq!(hit_test(&hits, 340.0, 20.0).map(|h| &h.action), Some(&Action::Notif(NotifAction::DismissAll)));
        assert_eq!(hit_test(&hits, 50.0, 50.0).map(|h| &h.action), Some(&Action::Notif(NotifAction::Open(1))));
        assert!(!hits.iter().any(|h| matches!(h.action, Action::Notif(NotifAction::Mute(1) | NotifAction::Dismiss(1)))));
        assert!(!hits.iter().any(|h| matches!(h.action, Action::Notif(NotifAction::Open(2 | 3)))));
        let bottom = hits.iter().find(|h| h.action == Action::Notif(NotifAction::Open(4))).unwrap();
        assert_eq!(bottom.rect.y, 140.0);
        assert_eq!(bottom.rect.h, 20.0);
    }

    #[test]
    fn new_notifications_add_up_until_the_tab_is_opened() {
        assert_eq!(unread_after(0, 2, false), 2);
        assert_eq!(unread_after(2, 1, false), 3);
        assert_eq!(unread_after(3, 4, true), 0, "seen while the tab is open");
    }

    #[test]
    fn the_unread_badge_is_a_small_number() {
        // #73: a count instead of a big red dot.
        assert_eq!(unread_badge(0), None);
        assert_eq!(unread_badge(3).as_deref(), Some("3"));
        assert_eq!(unread_badge(9).as_deref(), Some("9"));
        assert_eq!(unread_badge(12).as_deref(), Some("9+"));
    }

    #[test]
    fn nothing_pops_up_for_the_first_list() {
        let items = [n(1, "Mail")];
        assert!(new_popups(&HashSet::new(), &items, &[], false, &|_| true).is_empty());
    }

    #[test]
    fn only_new_unmuted_items_pop_up() {
        let items = [n(1, "Mail"), n(2, "Mail"), n(3, "Spam")];
        let got = new_popups(&HashSet::from([1]), &items, &["spam".to_string()], true, &|_| true);
        assert_eq!(got.iter().map(|i| i.id).collect::<Vec<_>>(), [2]);
    }

    #[test]
    fn apps_without_banners_in_windows_do_not_pop_up() {
        let items = [n(1, "Mail"), n(2, "Chat")];
        let got = new_popups(&HashSet::new(), &items, &[], true, &|i: &NotifItem| i.app != "Chat");
        assert_eq!(got.iter().map(|i| i.id).collect::<Vec<_>>(), [1]);
    }

    #[test]
    fn list_height_counts_headers_and_rows() {
        let (a, b) = (n(1, "A"), n(2, "A"));
        let g = vec![("A".to_string(), vec![&a, &b])];
        assert_eq!(list_height(&g), GROUP_H + 2.0 * (ITEM_H + GAP));
    }

    #[test]
    fn clear_all_tombstone_blocks_stale_resurrection_but_allows_new_notification() {
        let mut panel = panel_for_test();
        panel.apply_snapshot(&[n(1, "Mail"), n(2, "Chat")], 1_000, &[], false, true, false, &mut |_| Allowed::Banner);
        panel.popups.clear();

        // Simulate Clear All at t=2000.
        let ids = panel.store.clear();
        panel.dismissed.mark_all(ids, 2_000);
        panel.unread = 0;

        // Stale snapshot arrives 50ms later with the cleared IDs: must NOT reappear or pop up.
        panel.apply_snapshot(&[n(1, "Mail"), n(2, "Chat")], 2_050, &[], false, true, false, &mut |_| Allowed::Banner);
        assert!(panel.store.items.is_empty());
        assert!(panel.popups.is_empty());

        // Brand-new notification #3 arrives alongside dying #2: #3 appears and pops up, #2 stays hidden.
        panel.apply_snapshot(&[n(2, "Chat"), n(3, "Slack")], 2_200, &[], false, true, false, &mut |_| Allowed::Banner);
        assert_eq!(panel.store.items.iter().map(|i| i.id).collect::<Vec<_>>(), [3]);
        assert_eq!(panel.popups.len(), 1);
        panel.popups.clear();

        // Even if Windows stubbornly keeps #2 after the tombstone window expires, it must not re-popup.
        panel.apply_snapshot(
            &[n(2, "Chat"), n(3, "Slack")],
            2_000 + DISMISS_TOMBSTONE_MS + 10,
            &[],
            false,
            true,
            false,
            &mut |_| Allowed::Banner,
        );
        assert!(panel.popups.is_empty(), "previously dismissed item must never fire a duplicate popup");
    }

    #[test]
    fn dnd_suppresses_popups_while_keeping_notifications_in_list() {
        let mut panel = panel_for_test();
        let items = [n(1, "Mail"), n(2, "Chat")];
        panel.apply_snapshot(&items, 1_000, &[], false, true, true, &mut |_| Allowed::Banner);
        assert!(panel.popups.is_empty(), "DND must suppress popup banners");
        assert_eq!(panel.store.items.len(), 2, "items still appear quietly in the list");
        assert_eq!(panel.unread, 2);

        // When DND turns off, a brand-new notification pops up normally.
        let more = [n(1, "Mail"), n(2, "Chat"), n(3, "Slack")];
        panel.apply_snapshot(&more, 1_100, &[], false, true, false, &mut |_| Allowed::Banner);
        assert_eq!(panel.popups.len(), 1);
    }

    #[test]
    fn dnd_optimistic_toggle_holds_until_os_catches_up_or_times_out() {
        let mut pending = Some((true, 1_000));
        assert!(resolve_dnd_state(&mut pending, false, 1_200));
        assert!(pending.is_some());
        // OS catches up.
        assert!(resolve_dnd_state(&mut pending, true, 1_300));
        assert!(pending.is_none());

        // Timeout reverts to real OS state if COM failed.
        let mut pending = Some((true, 1_000));
        assert!(!resolve_dnd_state(&mut pending, false, 1_000 + DND_PENDING_MS));
        assert!(pending.is_none());
    }

    #[test]
    fn dnd_header_button_collapses_gracefully_when_space_is_tight() {
        assert!(matches!(layout_dnd_button(110.0, 380.0, 0.0, HEAD_H, 80.0), DndButton::Full(_)));
        assert!(matches!(layout_dnd_button(110.0, 170.0, 0.0, HEAD_H, 80.0), DndButton::Compact(_)));
        assert_eq!(layout_dnd_button(110.0, 125.0, 0.0, HEAD_H, 80.0), DndButton::Hidden);
    }

    #[test]
    #[ignore = "a picture for the README"]
    fn picture_notifications() {
        let (tx, _rx) = crate::events::EventSender::new(Default::default());
        let mut panel = NotifPanel::new(&tx);
        panel.access = Access::Allowed;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
        let item = |id, app: &str, title: &str, body: &str| NotifItem { title: title.into(), body: body.into(), at_ms: now - id as i64 * 240_000, ..n(id, app) };
        panel.store.items = vec![
            item(1, "Mail", "Your tickets for Saturday", "Two seats, row F. Doors open at 19:30."),
            item(2, "Mail", "Book club", "Shall we take the one about the lighthouse next?"),
            item(3, "Calendar", "Dentist", "Tomorrow at 10:15"),
        ];
        crate::ui::painter::shot::tab(PanelId::Notifications, |p, area, hits| panel.draw(p, area, hits));
    }
}
