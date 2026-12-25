//! The overlay window: class registration, styles and the window procedure.
//!
//! The window is a borderless, topmost tool window that never activates on
//! click. Its frame has room for every size. A window region keeps clicks
//! beside the closed island going to the windows underneath.

use std::cell::Cell;

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{CreateRectRgn, DeleteObject, SetWindowRgn};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, GWLP_USERDATA, GetWindowLongPtrW, IDC_ARROW, LoadCursorW,
    DestroyWindow, ENDSESSION_CLOSEAPP, MA_NOACTIVATE, PostQuitMessage, RegisterClassExW, SetWindowLongPtrW, WM_CLOSE, WM_DESTROY, WM_ENDSESSION, WM_MOUSEACTIVATE, WNDCLASSEXW,
    WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_EX_LAYERED, WS_EX_TRANSPARENT,
    GWL_EXSTYLE, LWA_ALPHA, SetLayeredWindowAttributes,
};
use windows::core::{PCWSTR, Result, w};

use crate::app::App;
use crate::events::{WM_APP_ANIM_DONE, WM_APP_EVENT, WM_APP_QUIT};

pub const CLASS_NAME: PCWSTR = w!("SimbolOverlay");

thread_local! {
    /// True while `App::handle_message` runs. Modal loops (tray menu) can
    /// re-enter the window procedure; we must not hand out a second `&mut App`.
    static BUSY: Cell<bool> = const { Cell::new(false) };
    /// Events arrived while busy; drain them once the outer call returns.
    static PENDING_DRAIN: Cell<bool> = const { Cell::new(false) };
    /// Each spring must finish even if a menu is open when it settles.
    static PENDING_ANIMATIONS: Cell<usize> = const { Cell::new(0) };
    /// Asked to quit while busy: destroying the window frees the `App`.
    static PENDING_QUIT: Cell<bool> = const { Cell::new(false) };
}

pub fn create() -> Result<HWND> {
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: CLASS_NAME,
            ..Default::default()
        };
        RegisterClassExW(&wc);
        // Layered (fully opaque) so WS_EX_TRANSPARENT can make the closed
        // island click-through; see `set_click_through`.
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP | WS_EX_LAYERED,
            CLASS_NAME,
            w!("Simbol"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(instance.into()),
            None,
        )?;
        SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA)?;
        // Desktop windows must opt in before the compositor's host-backdrop
        // (blurred glass) brush shows anything but its flat fallback colour.
        let on = windows::core::BOOL(1);
        let _ = windows::Win32::Graphics::Dwm::DwmSetWindowAttribute(
            hwnd,
            windows::Win32::Graphics::Dwm::DWMWA_USE_HOSTBACKDROPBRUSH,
            (&on as *const windows::core::BOOL).cast(),
            size_of::<windows::core::BOOL>() as u32,
        );
        Ok(hwnd)
    }
}

/// Hands the app to the window procedure. The box is leaked for the life of
/// the process; it is reclaimed in `WM_DESTROY`.
pub fn attach(hwnd: HWND, app: Box<App>) {
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(app) as isize);
    }
}

/// Windows is about to replace or remove the app and will end it next. This
/// is the moment to give Windows' taskbar back. Signing out is left alone.
fn is_being_closed(msg: u32, wparam: WPARAM, lparam: LPARAM) -> bool {
    msg == WM_ENDSESSION && wparam.0 != 0 && lparam.0 as u32 & ENDSESSION_CLOSEAPP != 0
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;

        if msg == WM_DESTROY {
            // Gives back any room Windows kept for the island (#28).
            crate::taskbar::appbar::remove(hwnd);
            if !app.is_null() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(app));
            }
            PostQuitMessage(0);
            return LRESULT(0);
        }
        if msg == WM_MOUSEACTIVATE {
            return LRESULT(MA_NOACTIVATE as isize);
        }

        if msg == WM_APP_QUIT || is_being_closed(msg, wparam, lparam) {
            if BUSY.get() {
                PENDING_QUIT.set(true);
            } else {
                let _ = DestroyWindow(hwnd);
            }
            return LRESULT(0);
        }

        if !app.is_null() {
            if BUSY.get() {
                if msg == WM_APP_ANIM_DONE {
                    PENDING_ANIMATIONS.set(PENDING_ANIMATIONS.get() + 1);
                    return LRESULT(0);
                }
                if msg == WM_APP_EVENT {
                    PENDING_DRAIN.set(true);
                    return LRESULT(0);
                }
            } else {
                BUSY.set(true);
                let handled = (*app).handle_message(msg, wparam, lparam);
                while PENDING_DRAIN.get() || PENDING_ANIMATIONS.get() != 0 {
                    if PENDING_DRAIN.replace(false) {
                        (*app).handle_message(WM_APP_EVENT, WPARAM(0), LPARAM(0));
                    }
                    for _ in 0..PENDING_ANIMATIONS.replace(0) {
                        (*app).handle_message(WM_APP_ANIM_DONE, WPARAM(0), LPARAM(0));
                    }
                }
                BUSY.set(false);
                if PENDING_QUIT.replace(false) {
                    let _ = DestroyWindow(hwnd);
                    return handled.unwrap_or_default();
                }
                if let Some(r) = handled {
                    return r;
                }
            }
        }
        // Alt+F4 in the search field closes the island, never the app.
        if msg == WM_CLOSE {
            return LRESULT(0);
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

/// Limits the window to `rect` in window pixels, or restores the whole frame.
pub fn set_region(hwnd: HWND, rect: Option<crate::layout::RectI>) {
    unsafe {
        let region = rect.map(|r| CreateRectRgn(r.left, r.top, r.right, r.bottom));
        if region.is_some_and(|r| r.is_invalid()) || SetWindowRgn(hwnd, region, true) == 0 {
            // Windows takes ownership only on success. Never catch clicks on the whole frame by mistake.
            if let Some(r) = region {
                if !r.is_invalid() {
                    let _ = DeleteObject(r.into());
                }
                set_click_through(hwnd, true);
            }
            crate::log::debug("island region failed");
        }
    }
}

/// Lets mouse input pass through to whatever is underneath, or catches it again.
pub fn set_click_through(hwnd: HWND, on: bool) {
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let t = WS_EX_TRANSPARENT.0 as isize;
        let new = if on { ex | t } else { ex & !t };
        if new != ex {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_uninstall_closes_the_app_but_signing_out_does_not() {
        let closed = |msg, w, l| is_being_closed(msg, WPARAM(w), LPARAM(l));
        assert!(closed(WM_ENDSESSION, 1, 1));
        // Signing out, and an uninstall that was called off.
        assert!(!closed(WM_ENDSESSION, 1, 0x8000_0000));
        assert!(!closed(WM_ENDSESSION, 0, 1));
        assert!(!closed(WM_CLOSE, 1, 1));
    }
}
