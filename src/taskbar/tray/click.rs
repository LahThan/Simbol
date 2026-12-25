//! Clicks on a tray icon, sent to its app as Windows' taskbar sends them.

use windows::Win32::Foundation::{E_ACCESSDENIED, HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, GetWindowThreadProcessId, IsWindow, PostMessageW};

use super::host::Icon;
use super::wide_handle;
use crate::log;

/// What the pointer did on an icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayClick {
    Left,
    Right,
    Double,
    Hover,
}

const WM_MOUSEMOVE: usize = 0x200;
const WM_LBUTTONDOWN: usize = 0x201;
const WM_LBUTTONUP: usize = 0x202;
const WM_LBUTTONDBLCLK: usize = 0x203;
const WM_RBUTTONDOWN: usize = 0x204;
const WM_RBUTTONUP: usize = 0x205;
const WM_CONTEXTMENU: usize = 0x7B;
const NIN_SELECT: usize = 0x400;
/// From this version on, icons also get `NIN_SELECT` and `WM_CONTEXTMENU`.
pub(super) const VERSION_3: u32 = 3;
/// Icons at this version get the pointer and their id with each message.
const VERSION_4: u32 = 4;

/// The (wParam, lParam) of each callback message for `click`, in order.
pub fn callback_messages(version: u32, click: TrayClick, uid: u32, x: i16, y: i16) -> Vec<(usize, isize)> {
    let v4 = version >= VERSION_4;
    let mut msgs = match click {
        TrayClick::Left => vec![WM_LBUTTONDOWN, WM_LBUTTONUP, NIN_SELECT],
        TrayClick::Right => vec![WM_RBUTTONDOWN, WM_RBUTTONUP, WM_CONTEXTMENU],
        TrayClick::Double => vec![WM_LBUTTONDBLCLK, WM_LBUTTONUP],
        TrayClick::Hover => vec![WM_MOUSEMOVE],
    };
    if version < VERSION_3 {
        // Older icons get only the mouse messages.
        msgs.retain(|&m| m != NIN_SELECT && m != WM_CONTEXTMENU);
    }
    let point = (x as u16 as usize) | ((y as u16 as usize) << 16);
    msgs.into_iter()
        .map(|m| if v4 { (point, (m | ((uid as u16 as usize) << 16)) as isize) } else { (uid as usize, m as isize) })
        .collect()
}

/// Sends `click` to the icon's app; false when its window is gone (the
/// icon should go too).
pub fn post_click(icon: &Icon, click: TrayClick, anchor: (i32, i32)) -> bool {
    // GUID-adopted icons have no owning hwnd; let the caller handle them via
    // `click_silent` instead of treating them as dead windows (which would
    // also remove every other `hwnd == 0` icon).
    if icon.hwnd == 0 {
        return true;
    }
    let hwnd = HWND(wide_handle(icon.hwnd) as *mut _);
    if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
        return false;
    }
    if icon.callback == 0 {
        return true;
    }
    // The app may bring its own menu or window to the front.
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let _ = AllowSetForegroundWindow(pid);
    }
    for (wp, lp) in callback_messages(icon.version, click, icon.uid, anchor.0 as i16, anchor.1 as i16) {
        if let Err(e) = unsafe { PostMessageW(Some(hwnd), icon.callback, WPARAM(wp), LPARAM(lp)) } {
            if e.code() == E_ACCESSDENIED {
                log::debug("tray click blocked (admin app)");
            }
            break;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn left_click_sends_down_up_select_to_version_4_icons() {
        assert_eq!(
            callback_messages(4, TrayClick::Left, 3, 10, 20),
            vec![(10 | (20 << 16), 0x201 | (3 << 16)), (10 | (20 << 16), 0x202 | (3 << 16)), (10 | (20 << 16), 0x400 | (3 << 16))]
        );
    }

    #[test]
    fn old_icons_get_the_mouse_message_and_id() {
        assert_eq!(callback_messages(0, TrayClick::Left, 3, 10, 20), vec![(3, 0x201), (3, 0x202)]);
    }

    #[test]
    fn right_click_ends_with_contextmenu_for_version_4() {
        assert_eq!(callback_messages(4, TrayClick::Right, 1, 0, 0).last().unwrap().1 & 0xFFFF, 0x7B);
        assert_eq!(callback_messages(0, TrayClick::Right, 1, 0, 0), vec![(1, 0x204), (1, 0x205)]);
    }

    #[test]
    fn version_3_icons_get_the_extra_messages_in_the_old_form() {
        assert_eq!(callback_messages(3, TrayClick::Right, 5, 10, 20), vec![(5, 0x204), (5, 0x205), (5, 0x7B)]);
        assert_eq!(callback_messages(3, TrayClick::Left, 5, 10, 20), vec![(5, 0x201), (5, 0x202), (5, 0x400)]);
    }

    #[test]
    fn double_click_sequence() {
        assert_eq!(callback_messages(0, TrayClick::Double, 1, 0, 0), vec![(1, 0x203), (1, 0x202)]);
        assert_eq!(callback_messages(0, TrayClick::Hover, 1, 0, 0), vec![(1, 0x200)]);
    }

    #[test]
    fn a_pointer_left_of_the_main_screen_keeps_its_sign() {
        let (wp, _) = callback_messages(4, TrayClick::Hover, 1, -5, 7)[0];
        assert_eq!(((wp & 0xFFFF) as u16 as i16, (wp >> 16) as u16 as i16), (-5, 7));
    }

    #[test]
    fn guid_adopted_icon_without_hwnd_is_not_treated_as_dead() {
        let icon = Icon {
            id: super::super::parse::TrayId::Guid(1),
            hwnd: 0,
            uid: 0,
            callback: 0,
            icon: None,
            tip: String::new(),
            hidden: false,
            version: VERSION_3,
            exe: String::new(),
        };
        assert!(post_click(&icon, TrayClick::Left, (0, 0)));
    }
}
