//! Our dock as a Windows app bar: Windows then keeps its strip out of the
//! work area itself, so Explorer and the dock never fight over it.

use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::UI::Shell::{ABE_BOTTOM, ABE_LEFT, ABE_RIGHT, ABE_TOP, ABM_NEW, ABM_REMOVE, ABM_SETPOS, APPBARDATA, SHAppBarMessage};

use super::geometry::Side;
use crate::events::WM_APP_APPBAR;
use crate::layout::RectI;

/// What to tell Windows about one dock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// It already knows.
    Nothing,
    /// Hold this strip (registering first when `new`).
    Hold { strip: RectI, new: bool },
    /// Hold nothing any more.
    Remove,
}

/// From the strip Windows holds for a dock (`held`) to the one it should
/// (`want`). An unchanged strip sends nothing, so a reply can't loop.
pub fn step(held: Option<RectI>, want: Option<RectI>) -> Step {
    match (held, want) {
        (h, Some(w)) if h == Some(w) => Step::Nothing,
        (h, Some(w)) => Step::Hold { strip: w, new: h.is_none() },
        (Some(_), None) => Step::Remove,
        (None, None) => Step::Nothing,
    }
}

/// Windows' edge number for a dock on `side`.
pub fn edge_of(side: Side) -> u32 {
    match side {
        Side::Bottom => ABE_BOTTOM,
        Side::Top => ABE_TOP,
        Side::Left => ABE_LEFT,
        Side::Right => ABE_RIGHT,
    }
}

fn data(hwnd: HWND, side: Side, strip: RectI) -> APPBARDATA {
    APPBARDATA {
        cbSize: size_of::<APPBARDATA>() as u32,
        hWnd: hwnd,
        uCallbackMessage: WM_APP_APPBAR,
        uEdge: edge_of(side),
        rc: RECT { left: strip.left, top: strip.top, right: strip.right, bottom: strip.bottom },
        lParam: LPARAM(0),
    }
}

/// Makes `held` (the strip Windows holds for the dock `hwnd`) `want`.
/// Returns the new `held`: `None` when Windows refused, so the caller
/// keeps the space itself.
pub fn apply(hwnd: HWND, side: Side, held: Option<RectI>, want: Option<RectI>) -> Option<RectI> {
    match step(held, want) {
        Step::Nothing => held,
        Step::Remove => {
            remove(hwnd);
            None
        }
        Step::Hold { strip, new } => {
            let mut d = data(hwnd, side, strip);
            if new && unsafe { SHAppBarMessage(ABM_NEW, &mut d) } == 0 {
                return None;
            }
            // The strip is the dock's own, so Windows' answer isn't used to
            // move it; the work area follows what is sent.
            unsafe { SHAppBarMessage(ABM_SETPOS, &mut d) };
            Some(strip)
        }
    }
}

/// Windows holds nothing for `hwnd` any more (harmless if it held nothing).
pub fn remove(hwnd: HWND) {
    let mut d = data(hwnd, Side::Bottom, RectI::default());
    unsafe {
        SHAppBarMessage(ABM_REMOVE, &mut d);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STRIP: RectI = RectI { left: 0, top: 1020, right: 1920, bottom: 1080 };

    #[test]
    fn a_new_strip_is_registered_then_held() {
        assert_eq!(step(None, Some(STRIP)), Step::Hold { strip: STRIP, new: true });
    }

    #[test]
    fn an_unchanged_strip_sends_nothing() {
        assert_eq!(step(Some(STRIP), Some(STRIP)), Step::Nothing);
        assert_eq!(step(None, None), Step::Nothing);
    }

    #[test]
    fn a_moved_strip_is_sent_again_without_registering() {
        let moved = RectI { top: 1000, ..STRIP };
        assert_eq!(step(Some(STRIP), Some(moved)), Step::Hold { strip: moved, new: false });
    }

    #[test]
    fn a_dock_that_hides_holds_nothing() {
        assert_eq!(step(Some(STRIP), None), Step::Remove);
    }

    #[test]
    fn each_side_has_its_own_edge() {
        let edges = [Side::Bottom, Side::Top, Side::Left, Side::Right].map(edge_of);
        assert_eq!(edges, [ABE_BOTTOM, ABE_TOP, ABE_LEFT, ABE_RIGHT]);
    }
}
