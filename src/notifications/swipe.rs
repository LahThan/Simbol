//! A notification card dragged sideways is swiped away (#73); dragged up or
//! down, the list scrolls; pressed and let go where it was, it was a click.

/// Moved less than this (DIP), the press is still a click and has no way yet.
const LOCK_DIP: f32 = 6.0;
/// How far a card goes before letting go swipes it away: this share of its
/// width, but never more than `DISMISS_MAX_DIP`.
const DISMISS_SHARE: f32 = 0.35;
const DISMISS_MAX_DIP: f32 = 90.0;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Way {
    Across,
    Along,
}

/// What letting go of a card did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lift {
    /// Pressed and let go in place: open it.
    Tap(u32),
    /// Swiped away.
    Dismiss(u32),
    /// Not far enough, or it scrolled: nothing.
    Back,
}

/// A card being pressed or dragged.
#[derive(Clone, Copy, Debug)]
pub struct Swipe {
    id: u32,
    from: (f32, f32),
    now: (f32, f32),
    way: Option<Way>,
    width: f32,
    scroll_from: f32,
}

impl Swipe {
    /// Card `id`, `width` wide, pressed at (`x`, `y`) with the list
    /// scrolled `scroll` down.
    pub fn start(id: u32, x: f32, y: f32, width: f32, scroll: f32) -> Self {
        Swipe { id, from: (x, y), now: (x, y), way: None, width, scroll_from: scroll }
    }

    pub fn id(&self) -> u32 {
        self.id
    }

    pub fn move_to(&mut self, x: f32, y: f32) {
        self.now = (x, y);
        if self.way.is_none() {
            let (dx, dy) = (x - self.from.0, y - self.from.1);
            if dx.abs().max(dy.abs()) >= LOCK_DIP {
                self.way = Some(if dx.abs() > dy.abs() { Way::Across } else { Way::Along });
            }
        }
    }

    /// How far the card is drawn from its place.
    pub fn offset(&self) -> f32 {
        if self.way == Some(Way::Across) { self.now.0 - self.from.0 } else { 0.0 }
    }

    /// Where the list is scrolled to, while dragged up or down.
    pub fn scroll(&self) -> Option<f32> {
        (self.way == Some(Way::Along)).then(|| self.scroll_from - (self.now.1 - self.from.1))
    }

    pub fn end(&self) -> Lift {
        match self.way {
            None => Lift::Tap(self.id),
            Some(Way::Across) if self.offset().abs() >= (self.width * DISMISS_SHARE).min(DISMISS_MAX_DIP) => Lift::Dismiss(self.id),
            Some(_) => Lift::Back,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: f32 = 400.0;

    #[test]
    fn a_press_let_go_in_place_is_a_click() {
        let s = Swipe::start(7, 100.0, 50.0, W, 0.0);
        assert_eq!(s.end(), Lift::Tap(7));
        let mut shaky = Swipe::start(7, 100.0, 50.0, W, 0.0);
        shaky.move_to(103.0, 51.0);
        assert_eq!(shaky.end(), Lift::Tap(7), "a hand's tremble is still a click");
    }

    #[test]
    fn far_enough_either_way_swipes_it_away() {
        for to in [230.0, -30.0] {
            let mut s = Swipe::start(7, 100.0, 50.0, W, 0.0);
            s.move_to(to, 55.0);
            assert_eq!(s.offset(), to - 100.0);
            assert_eq!(s.end(), Lift::Dismiss(7));
        }
    }

    #[test]
    fn not_far_enough_springs_back() {
        let mut s = Swipe::start(7, 100.0, 50.0, W, 0.0);
        s.move_to(140.0, 50.0);
        assert_eq!(s.offset(), 40.0);
        assert_eq!(s.end(), Lift::Back);
    }

    #[test]
    fn up_or_down_scrolls_the_list_instead() {
        let mut s = Swipe::start(7, 100.0, 50.0, W, 30.0);
        s.move_to(102.0, 10.0);
        assert_eq!(s.offset(), 0.0);
        assert_eq!(s.scroll(), Some(70.0), "dragged up 40 from 30");
        // Once it scrolls, going sideways doesn't swipe.
        s.move_to(300.0, 10.0);
        assert_eq!(s.offset(), 0.0);
        assert_eq!(s.end(), Lift::Back);
    }

    #[test]
    fn once_it_swipes_it_does_not_scroll() {
        let mut s = Swipe::start(7, 100.0, 50.0, W, 0.0);
        s.move_to(130.0, 50.0);
        s.move_to(130.0, 200.0);
        assert_eq!(s.scroll(), None);
        assert_eq!(s.offset(), 30.0);
    }
}
