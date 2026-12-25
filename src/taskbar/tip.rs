//! The small glass label naming what the pointer rests on: a tray icon's
//! tip, an app's window, the date, Start. It springs out beside the dock
//! and never takes focus or the pointer.

use std::sync::Once;

use windows::Foundation::Numerics::Vector2;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_USE_HOSTBACKDROPBRUSH, DwmSetWindowAttribute};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, HTTRANSPARENT, HWND_TOPMOST, RegisterClassExW, SWP_NOACTIVATE, SWP_SHOWWINDOW,
    SetWindowPos, WM_NCHITTEST, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{BOOL, PCWSTR, Result, w};

use super::flyout::pop_origin;
use super::geometry::{self, Side};
use crate::config::Theme;
use crate::layout::{RectF, RectI};
use crate::log;
use crate::monitors::MonitorInfo;
use crate::render::device::RenderDevice;
use crate::render::island::IslandVisual;
use crate::ui::painter::{Align, TextCache, TextStyle, draw_on};

pub const CLASS: PCWSTR = w!("SimbolTip");

/// Sizes (DIP): corner radius, padding, line height, the widest a tip
/// grows, and its gap from the dock.
const RADIUS: f32 = 6.0;
const PAD_X: f32 = 10.0;
const PAD_Y: f32 = 5.0;
const LINE_H: f32 = 18.0;
const TEXT: f32 = 12.0;
const MAX_W: f32 = 360.0;
const MAX_LINES: usize = 4;
const GAP: f32 = 8.0;

/// The tip, when one is up.
#[derive(Default)]
pub struct Tip {
    shown: Option<TipWindow>,
}

impl Tip {
    /// Shows `text` beside `anchor` (screen px), toward the middle of the
    /// screen; replaces any tip up. Nothing shows for empty text.
    #[allow(clippy::too_many_arguments)]
    pub fn show(&mut self, dev: &RenderDevice, cache: &TextCache, theme: &Theme, text: &str, anchor: RectI, mon: &MonitorInfo, side: Side) {
        self.hide();
        let lines = tip_lines(text);
        if lines.is_empty() {
            return;
        }
        match TipWindow::open(dev, cache, theme, &lines, anchor, mon, side) {
            Ok(t) => self.shown = Some(t),
            Err(e) => log::debug(&format!("taskbar tip failed: {e}")),
        }
    }

    /// Like `show`, but a tip already up with as many lines only has its
    /// words drawn again, with no blink: for words that change while shown.
    #[allow(clippy::too_many_arguments)]
    pub fn update(&mut self, dev: &RenderDevice, cache: &TextCache, theme: &Theme, text: &str, anchor: RectI, mon: &MonitorInfo, side: Side) {
        let lines = tip_lines(text);
        if let Some(t) = self.shown.as_mut().filter(|t| t.lines == lines.len()) {
            match t.redraw(dev, cache, theme, &lines, anchor, mon, side) {
                Ok(()) => return,
                Err(e) => log::debug(&format!("taskbar tip redraw failed: {e}")),
            }
        }
        self.show(dev, cache, theme, text, anchor, mon, side);
    }

    pub fn hide(&mut self) {
        self.shown = None;
    }

    pub fn is_shown(&self) -> bool {
        self.shown.is_some()
    }
}

/// Draws `lines` on a tip's surface; the widest line's width (DIP).
fn draw_lines(dev: &RenderDevice, cache: &TextCache, theme: &Theme, visual: &IslandVisual, scale: f32, lines: &[String]) -> Result<f32> {
    let st = TextStyle { size: TEXT, color: theme.text, align: Align::Left, ..TextStyle::default() };
    let mut widest = 0.0f32;
    draw_on(visual.content_surface(), &dev.dwrite, cache, theme, scale, |p| {
        for (k, line) in lines.iter().enumerate() {
            let tw = p.text_width(line, &st).min(MAX_W - 2.0 * PAD_X);
            widest = widest.max(tw);
            p.text(line, RectF { x: PAD_X, y: PAD_Y + k as f32 * LINE_H, w: tw + 1.0, h: LINE_H }, &st);
        }
    })?;
    Ok(widest)
}

/// A tip's lines: blank ones dropped, at most `MAX_LINES`.
pub fn tip_lines(text: &str) -> Vec<String> {
    text.lines().map(str::trim).filter(|l| !l.is_empty()).take(MAX_LINES).map(String::from).collect()
}

struct TipWindow {
    hwnd: HWND,
    visual: IslandVisual,
    lines: usize,
    /// Its width (px): words drawn again never make it narrower, so it
    /// doesn't jump about as numbers change.
    w: i32,
}

fn register_class() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        let Ok(instance) = GetModuleHandleW(None) else { return };
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassExW(&wc);
    });
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_NCHITTEST {
        // The pointer passes straight through to whatever is below.
        return LRESULT(HTTRANSPARENT as isize);
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

impl TipWindow {
    fn open(dev: &RenderDevice, cache: &TextCache, theme: &Theme, lines: &[String], anchor: RectI, mon: &MonitorInfo, side: Side) -> Result<TipWindow> {
        register_class();
        let s = mon.scale;
        let px = |v: f32| (v * s).round() as i32;
        let h_dip = 2.0 * PAD_Y + lines.len() as f32 * LINE_H;
        let (max_w, h) = (px(MAX_W), px(h_dip));
        let ex = WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_NOREDIRECTIONBITMAP;
        let hwnd = unsafe {
            CreateWindowExW(ex, CLASS, w!("Simbol tip"), WS_POPUP, 0, 0, max_w, h, None, None, Some(GetModuleHandleW(None)?.into()), None)?
        };
        let built = (|| {
            let on = BOOL(1);
            unsafe {
                let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_HOSTBACKDROPBRUSH, (&on as *const BOOL).cast(), size_of::<BOOL>() as u32);
            }
            let mut visual = IslandVisual::new(dev, hwnd)?;
            visual.set_pace(super::pace());
            visual.set_theme(theme)?;
            visual.resize_content(dev, max_w as f32, h as f32)?;
            // Drawn first at the widest; the glass then fits the text.
            let widest = draw_lines(dev, cache, theme, &visual, s, lines)?;
            let w = px(widest.ceil() + 2.0 * PAD_X).min(max_w);
            visual.set_shape(Vector2 { x: w as f32, y: h as f32 }, Vector2 { x: 0.0, y: 0.0 }, RADIUS * s, None, 0.0, false)?;
            let r = geometry::beside(anchor, w, h, mon.rect, px(GAP), side);
            let (ox, oy) = pop_origin(r, anchor);
            visual.pop(Vector2 { x: ox, y: oy }, true)?;
            unsafe {
                SetWindowPos(hwnd, Some(HWND_TOPMOST), r.left, r.top, w, h, SWP_SHOWWINDOW | SWP_NOACTIVATE)?;
            }
            Ok((visual, w))
        })();
        match built {
            Ok((visual, w)) => Ok(TipWindow { hwnd, visual, lines: lines.len(), w }),
            Err(e) => {
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                Err(e)
            }
        }
    }
}

impl TipWindow {
    /// New words in the same window; it grows if they need more room.
    #[allow(clippy::too_many_arguments)]
    fn redraw(&mut self, dev: &RenderDevice, cache: &TextCache, theme: &Theme, lines: &[String], anchor: RectI, mon: &MonitorInfo, side: Side) -> Result<()> {
        let s = mon.scale;
        let px = |v: f32| (v * s).round() as i32;
        let widest = draw_lines(dev, cache, theme, &self.visual, s, lines)?;
        let w = px(widest.ceil() + 2.0 * PAD_X).min(px(MAX_W)).max(self.w);
        if w == self.w {
            return Ok(());
        }
        self.w = w;
        let h = px(2.0 * PAD_Y + lines.len() as f32 * LINE_H);
        self.visual.set_shape(Vector2 { x: w as f32, y: h as f32 }, Vector2 { x: 0.0, y: 0.0 }, RADIUS * s, None, 0.0, false)?;
        let r = geometry::beside(anchor, w, h, mon.rect, px(GAP), side);
        unsafe { SetWindowPos(self.hwnd, Some(HWND_TOPMOST), r.left, r.top, w, h, SWP_NOACTIVATE) }
    }
}

impl Drop for TipWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tip_keeps_its_first_lines_without_blanks() {
        assert_eq!(tip_lines("Wi-Fi\n\n  Internet access  \n"), vec!["Wi-Fi", "Internet access"]);
        assert_eq!(tip_lines("a\nb\nc\nd\ne").len(), 4);
        assert!(tip_lines("  \n ").is_empty());
    }
}
