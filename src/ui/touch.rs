//! A finger on the island or in Settings: taps stay clicks, a sideways
//! swipe changes tabs, an upward swipe from the tab row closes the island,
//! and a drag up or down scrolls the list under it.
//!
//! Only touches that start on our own windows count, so Windows' own
//! gestures (edge swipes, three and four fingers on a touchpad) are left
//! alone. Mouse and touchpad input never comes here: Windows marks the
//! mouse messages a touch makes, and only those are read as a finger.

use windows::Win32::UI::WindowsAndMessaging::GetMessageExtraInfo;

/// Windows' mark on mouse messages made by a pen or a finger, and the bit
/// that says a finger.
const MARK_MASK: usize = 0xFFFF_FF00;
const MARK: usize = 0xFF51_5700;
const FINGER: usize = 0x80;

/// How far a finger moves before it is a drag, not a tap (DIP).
const DECIDE_DIP: f32 = 12.0;
/// How far a swipe must go to change a tab or close (DIP).
const SWIPE_DIP: f32 = 48.0;
/// One wheel notch for each this many DIPs dragged.
const DIP_PER_NOTCH: f32 = 40.0;
const NOTCH: f32 = 120.0;

/// Whether the mouse message being handled was made by a finger.
pub fn from_finger() -> bool {
    finger_mark(unsafe { GetMessageExtraInfo() }.0 as usize)
}

/// Whether a finger that moved by (`dx`, `dy`) DIPs is dragging, not tapping.
pub fn is_drag(dx: f32, dy: f32) -> bool {
    dx.hypot(dy) >= DECIDE_DIP
}

fn finger_mark(info: usize) -> bool {
    info & MARK_MASK == MARK && info & FINGER != 0
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Way {
    Undecided,
    Sideways,
    /// Up or down over a list: it scrolls.
    Scroll,
    /// Up or down on the tab row: maybe a swipe that closes.
    TabRow,
}

/// What a finger's lift means.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lift {
    /// Barely moved: a click where it was put down.
    Tap,
    /// Swiped left: the next tab (as pages turn on a phone).
    NextTab,
    PreviousTab,
    /// Swiped up from the tab row.
    Close,
    /// Scrolled, or went too short a way: nothing more to do.
    Nothing,
}

/// One finger, from touch-down to lift.
#[derive(Clone, Debug)]
pub struct TouchDrag {
    start: (f32, f32),
    on_tabs: bool,
    way: Way,
    /// Dragged but not yet sent as wheel steps (DIP).
    unsent: f32,
    last_y: f32,
}

impl TouchDrag {
    /// A finger put down at (`x`, `y`); `on_tabs` when that is the tab row.
    pub fn new(x: f32, y: f32, on_tabs: bool) -> Self {
        TouchDrag { start: (x, y), on_tabs, way: Way::Undecided, unsent: 0.0, last_y: y }
    }

    /// Whether it has become a drag: the click and press under it are off.
    pub fn moved(&self) -> bool {
        self.way != Way::Undecided
    }

    /// The finger is at (`x`, `y`); returns wheel steps to scroll by
    /// (positive: up, as the wheel says it), 0 for none.
    pub fn move_to(&mut self, x: f32, y: f32) -> i32 {
        let (dx, dy) = (x - self.start.0, y - self.start.1);
        if self.way == Way::Undecided && is_drag(dx, dy) {
            self.way = match () {
                _ if dx.abs() > dy.abs() => Way::Sideways,
                _ if self.on_tabs => Way::TabRow,
                _ => Way::Scroll,
            };
            self.last_y = y;
            return 0;
        }
        if self.way != Way::Scroll {
            return 0;
        }
        // The list follows the finger: down drags it down, as the wheel's up.
        self.unsent += y - self.last_y;
        self.last_y = y;
        let notches = (self.unsent / DIP_PER_NOTCH * NOTCH) as i32;
        self.unsent -= notches as f32 / NOTCH * DIP_PER_NOTCH;
        notches
    }

    /// The finger lifted at (`x`, `y`).
    pub fn lift(&self, x: f32, y: f32) -> Lift {
        let (dx, dy) = (x - self.start.0, y - self.start.1);
        match self.way {
            Way::Undecided => Lift::Tap,
            Way::Sideways if dx <= -SWIPE_DIP => Lift::NextTab,
            Way::Sideways if dx >= SWIPE_DIP => Lift::PreviousTab,
            Way::TabRow if dy <= -SWIPE_DIP => Lift::Close,
            _ => Lift::Nothing,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_fingers_mouse_messages_count_as_touch() {
        assert!(finger_mark(0xFF51_5780));
        assert!(finger_mark(0xFF51_5781));
        // A pen.
        assert!(!finger_mark(0xFF51_5700));
        // A real mouse, a touchpad, or another app's own mark.
        assert!(!finger_mark(0));
        assert!(!finger_mark(0x1234_5680));
    }

    #[test]
    fn a_finger_drags_once_it_has_moved_twelve_dips() {
        assert!(!is_drag(5.0, 8.0));
        assert!(is_drag(0.0, -12.0));
        assert!(is_drag(9.0, 9.0));
    }

    #[test]
    fn a_short_touch_is_a_tap() {
        let mut t = TouchDrag::new(100.0, 100.0, false);
        assert_eq!(t.move_to(105.0, 104.0), 0);
        assert!(!t.moved());
        assert_eq!(t.lift(105.0, 104.0), Lift::Tap);
    }

    #[test]
    fn a_swipe_left_goes_to_the_next_tab_and_right_to_the_one_before() {
        let mut t = TouchDrag::new(300.0, 120.0, false);
        t.move_to(280.0, 122.0);
        t.move_to(230.0, 125.0);
        assert!(t.moved());
        assert_eq!(t.lift(230.0, 125.0), Lift::NextTab);
        let mut t = TouchDrag::new(300.0, 120.0, true);
        t.move_to(360.0, 118.0);
        assert_eq!(t.lift(360.0, 118.0), Lift::PreviousTab);
        // Too short a way: nothing, and no click either.
        let mut t = TouchDrag::new(300.0, 120.0, false);
        t.move_to(280.0, 120.0);
        assert_eq!(t.lift(270.0, 120.0), Lift::Nothing);
    }

    #[test]
    fn dragging_a_list_scrolls_it_with_the_finger() {
        let mut t = TouchDrag::new(200.0, 150.0, false);
        assert_eq!(t.move_to(200.0, 165.0), 0); // decides: a scroll
        // 40 DIPs down: one notch up, as the wheel moves a list down.
        let sent: i32 = (1..=8).map(|i| t.move_to(200.0, 165.0 + 5.0 * i as f32)).sum();
        assert_eq!(sent, 120);
        let back: i32 = (1..=16).map(|i| t.move_to(200.0, 205.0 - 5.0 * i as f32)).sum();
        assert_eq!(back, -240);
        assert_eq!(t.lift(200.0, 125.0), Lift::Nothing);
    }

    #[test]
    fn a_swipe_up_from_the_tab_row_closes_but_one_on_a_list_only_scrolls() {
        let mut t = TouchDrag::new(200.0, 20.0, true);
        assert_eq!(t.move_to(200.0, 5.0) + t.move_to(200.0, -40.0), 0);
        assert_eq!(t.lift(200.0, -40.0), Lift::Close);
        let mut t = TouchDrag::new(200.0, 150.0, false);
        t.move_to(200.0, 130.0);
        t.move_to(200.0, 80.0);
        assert_eq!(t.lift(200.0, 80.0), Lift::Nothing);
    }
}
