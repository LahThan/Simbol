//! Windows' quick settings, opened from the dock's battery.
//!
//! Win+A opens the panel with the keyboard, so a click anywhere else closes
//! it, as with Windows' own taskbar; a second press of the battery closes it.

use windows::Win32::UI::Input::KeyboardAndMouse::VK_LWIN;
use windows::Win32::UI::WindowsAndMessaging::{GetClassNameW, GetForegroundWindow};

use crate::controls::system::send_keys;

/// Opens or closes Windows' panel.
const WIN_A: [u16; 2] = [VK_LWIN.0, b'A' as u16];
/// The window Windows shows its panel in (shellhost.exe).
const CLASS: &str = "ControlCenterWindow";

/// Whether Windows' panel is open; looked at when the battery is pressed.
/// It has the keyboard while open, and closes when it loses it.
pub fn is_open() -> bool {
    let mut buf = [0u16; 64];
    let n = unsafe { GetClassNameW(GetForegroundWindow(), &mut buf) };
    n > 0 && is_panel_class(&String::from_utf16_lossy(&buf[..n as usize]))
}

fn is_panel_class(name: &str) -> bool {
    name == CLASS
}

/// Opens the panel, or closes it when it was open as the battery was pressed.
pub fn toggle(was_open: bool) {
    if let Some(keys) = keys_for(was_open, is_open()) {
        send_keys(&keys);
    }
}

/// The keys to send: none when the press already closed the panel.
fn keys_for(was_open: bool, open_now: bool) -> Option<[u16; 2]> {
    (!was_open || open_now).then_some(WIN_A)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_press_opens_the_panel_and_a_second_closes_it() {
        assert_eq!(keys_for(false, false), Some(WIN_A), "opens");
        assert_eq!(keys_for(true, true), Some(WIN_A), "Win+A again closes it");
        assert_eq!(keys_for(true, false), None, "the press already closed it: don't reopen");
    }

    #[test]
    fn the_panel_is_known_by_its_window() {
        assert!(is_panel_class("ControlCenterWindow"));
        assert!(!is_panel_class("Shell_TrayWnd"));
    }

    /// Opens Windows' panel on screen and closes it; prints only booleans.
    #[test]
    #[ignore]
    fn live_quick_panel_opens_focused_and_closes() {
        assert!(!is_open(), "the panel must start closed");
        toggle(false);
        std::thread::sleep(std::time::Duration::from_millis(1500));
        println!("open={}", is_open());
        toggle(true);
        std::thread::sleep(std::time::Duration::from_millis(1000));
        println!("open_after_close={}", is_open());
    }
}
