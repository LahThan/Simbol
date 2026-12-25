//! A place for text of several lines: the mouse, the keys, the clipboard and
//! how it looks. What the text is lives in `edit`.

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::DirectWrite::{DWRITE_HIT_TEST_METRICS, IDWriteTextLayout};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VIRTUAL_KEY, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_HOME, VK_LEFT, VK_RIGHT, VK_SHIFT, VK_UP,
};
use windows::core::BOOL;

use super::edit::{Text, from_utf16, to_utf16};
use super::field::Keyboard;
use crate::clipboard::watch::{self, Payload};
use crate::config::Rgba;
use crate::layout::RectF;
use crate::log;
use crate::ui::painter::{Painter, TextStyle};

const WHEEL_STEP: f32 = 48.0;
const CARET_W: f32 = 1.5;
/// Selections longer than this many lines are drawn up to there.
const MAX_LINES: usize = 64;

/// What Ctrl and a letter arrive as.
const CTRL_A: char = '\u{1}';
const CTRL_C: char = '\u{3}';
const CTRL_V: char = '\u{16}';
const CTRL_X: char = '\u{18}';
const CTRL_Z: char = '\u{1a}';
const CTRL_BACKSPACE: char = '\u{7f}';

#[derive(Default)]
pub struct TextBox {
    /// Drawn mirrored the last time.
    mirrored: bool,
    text: Text,
    pub keys: Keyboard,
    /// As drawn last: where, and the lines.
    area: RectF,
    lines: Option<IDWriteTextLayout>,
    scroll: f32,
    /// The caret has moved since: bring it into view.
    follow: bool,
    /// Where up and down keep to.
    column: Option<f32>,
}

fn held(key: VIRTUAL_KEY) -> bool {
    unsafe { GetKeyState(key.0.into()) < 0 }
}

/// How far to scroll so that `top..bottom` shows in a view `h` high.
fn into_view(scroll: f32, top: f32, bottom: f32, h: f32) -> f32 {
    scroll.max(bottom - h).min(top).max(0.0)
}

impl TextBox {
    pub fn text(&self) -> &str {
        self.text.as_str()
    }

    /// Another text, with the caret at its end.
    pub fn set(&mut self, text: &str) {
        self.text = Text::new(text);
        self.lines = None;
        self.scroll = 0.0;
        self.moved();
    }

    fn moved(&mut self) {
        self.follow = true;
        self.column = None;
    }

    /// The caret's place in the lines (x, top, height).
    fn caret(&self) -> Option<(f32, f32, f32)> {
        let lines = self.lines.as_ref()?;
        let (mut x, mut y, mut m) = (0f32, 0f32, DWRITE_HIT_TEST_METRICS::default());
        unsafe { lines.HitTestTextPosition(to_utf16(self.text(), self.text.caret()), false, &mut x, &mut y, &mut m).ok()? };
        Some((x, y, m.height))
    }

    /// The place in the text nearest to a point in the lines.
    fn at(&self, x: f32, y: f32) -> Option<usize> {
        let lines = self.lines.as_ref()?;
        let (mut after, mut inside, mut m) = (BOOL(0), BOOL(0), DWRITE_HIT_TEST_METRICS::default());
        unsafe { lines.HitTestPoint(x, y, &mut after, &mut inside, &mut m).ok()? };
        Some(from_utf16(self.text(), m.textPosition + if after.as_bool() { m.length } else { 0 }))
    }

    /// The button went down at a point of the island; whether it was in here.
    pub fn press(&mut self, x: f32, y: f32) -> bool {
        if !self.area.contains(x, y) {
            return false;
        }
        self.point(x, y, held(VK_SHIFT) && self.keys.has_keyboard());
        true
    }

    /// It is still down and has moved: select up to there.
    pub fn drag(&mut self, x: f32, y: f32) {
        self.point(x, y, true);
    }

    fn point(&mut self, x: f32, y: f32, select: bool) {
        if let Some(at) = self.at(self.across(x - self.area.x, 0.0), y - self.area.y + self.scroll) {
            self.text.go_to(at, select);
            self.moved();
        }
    }

    /// Up or down by lines.
    fn step(&mut self, down: bool, select: bool) {
        let Some((x, y, h)) = self.caret() else { return };
        let column = self.column.unwrap_or(x);
        let to = if down { y + h * 1.5 } else { y - h * 0.5 };
        let edge = if down { self.text().len() } else { 0 };
        let at = if to < 0.0 { Some(edge) } else { self.at(column, to) };
        // On the last line there is nothing below it: to its end.
        let last = down && self.height().is_some_and(|all| to > all);
        self.text.go_to(if last { edge } else { at.unwrap_or(edge) }, select);
        self.follow = true;
        self.column = Some(column);
    }

    fn height(&self) -> Option<f32> {
        let mut m = Default::default();
        unsafe { self.lines.as_ref()?.GetMetrics(&mut m).ok()? };
        Some(m.height)
    }

    /// The start or the end of the line the caret is in, as it is drawn.
    fn line_end(&mut self, end: bool, select: bool) {
        let Some((_, y, h)) = self.caret() else { return };
        if let Some(at) = self.at(if end { self.area.w * 4.0 } else { -1.0 }, y + h / 2.0) {
            self.text.go_to(at, select);
            self.moved();
        }
    }

    /// Whether the key meant something here.
    pub fn on_key(&mut self, key: VIRTUAL_KEY) -> bool {
        let (word, select) = (held(VK_CONTROL), held(VK_SHIFT));
        match key {
            VK_LEFT => self.text.left(word, select),
            VK_RIGHT => self.text.right(word, select),
            VK_DELETE => self.text.delete(word),
            VK_HOME if word => self.text.go_to(0, select),
            VK_END if word => self.text.go_to(self.text().len(), select),
            VK_UP | VK_DOWN => {
                self.step(key == VK_DOWN, select);
                return true;
            }
            VK_HOME | VK_END => {
                self.line_end(key == VK_END, select);
                return true;
            }
            _ => return false,
        }
        self.moved();
        true
    }

    /// A typed character, or Ctrl and a letter.
    pub fn on_char(&mut self, c: char, hwnd: HWND) {
        match c {
            '\r' | '\n' => self.text.type_char('\n'),
            '\u{8}' => self.text.backspace(false),
            CTRL_BACKSPACE => self.text.backspace(true),
            CTRL_A => self.text.select_all(),
            CTRL_C => self.copy(hwnd),
            CTRL_X => {
                self.copy(hwnd);
                if !self.text.selection().is_empty() {
                    self.text.backspace(false);
                }
            }
            CTRL_V => {
                if let Some(t) = watch::read_text(hwnd) {
                    self.text.insert(&t);
                }
            }
            CTRL_Z => {
                self.text.undo();
            }
            '\t' => self.text.type_char('\t'),
            c if c.is_control() => return,
            c => self.text.type_char(c),
        }
        self.moved();
    }

    fn copy(&self, hwnd: HWND) {
        if self.text.selection().is_empty() {
            return;
        }
        if let Err(e) = watch::write(hwnd, Payload::Text(&self.text.selected().replace('\n', "\r\n"))) {
            log::debug(&format!("copying from a note failed: {e}"));
        }
    }

    pub fn on_wheel(&mut self, delta: i32) {
        self.scroll -= delta as f32 / 120.0 * WHEEL_STEP;
    }

    /// A place across the lines, `w` wide, as the panel counts it or as the
    /// lines do: mirrored, the two run opposite ways.
    fn across(&self, x: f32, w: f32) -> f32 {
        if self.mirrored { self.area.w - x - w } else { x }
    }

    pub fn draw(&mut self, p: &mut Painter, r: RectF, hint: &str, size: f32) {
        self.mirrored = p.mirrored().is_some();
        let theme = p.theme.clone();
        let st = TextStyle { size, color: theme.text, ..TextStyle::default() };
        self.area = r;
        self.lines = p.lines(self.text(), r.w, &st);
        let Some(lines) = self.lines.clone() else { return };
        let caret = self.caret();
        if let Some((_, y, h)) = caret.filter(|_| std::mem::take(&mut self.follow)) {
            self.scroll = into_view(self.scroll, y, y + h, r.h);
        }
        self.scroll = self.scroll.min(self.height().unwrap_or(0.0) - r.h).max(0.0);
        p.push_clip(r);
        let origin = (r.x, r.y - self.scroll);
        if self.keys.active() {
            for mut s in self.selected_lines(&lines, origin) {
                s.x = r.x + self.across(s.x - r.x, s.w);
                p.round_rect(s, 2.0, Rgba(theme.accent.0, theme.accent.1, theme.accent.2, 0x55));
            }
        }
        p.draw_lines(&lines, origin.0, origin.1, theme.text);
        if let Some((x, y, h)) = caret.filter(|_| self.keys.active()) {
            let x = (r.x + self.across(x, 0.0)).clamp(r.x, r.x + r.w - CARET_W);
            p.round_rect(RectF { x, y: origin.1 + y, w: CARET_W, h }, CARET_W / 2.0, theme.text);
        }
        p.pop_clip();
        if self.text().is_empty() && !self.keys.active() {
            p.text(hint, RectF { h: size * 1.4, ..r }, &TextStyle { color: theme.subtext, ..st });
        }
    }

    fn selected_lines(&self, lines: &IDWriteTextLayout, (x, y): (f32, f32)) -> Vec<RectF> {
        let s = self.text.selection();
        if s.is_empty() {
            return Vec::new();
        }
        let (from, to) = (to_utf16(self.text(), s.start), to_utf16(self.text(), s.end));
        let mut found = vec![DWRITE_HIT_TEST_METRICS::default(); MAX_LINES];
        let mut n = 0;
        // More than fit: the first ones are still filled in.
        let _ = unsafe { lines.HitTestTextRange(from, to - from, x, y, Some(&mut found), &mut n) };
        found.iter().take((n as usize).min(MAX_LINES)).map(|m| RectF { x: m.left, y: m.top, w: m.width.max(3.0), h: m.height }).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::painter::shot;

    const AREA: RectF = RectF { x: 10.0, y: 10.0, w: 120.0, h: 60.0 };

    fn drawn(b: &mut TextBox) {
        shot::drawn(&shot::device(), (200, 100), 1.0, (0, 0), Rgba(0, 0, 0, 0), |p| b.draw(p, AREA, "", 13.0));
    }

    fn with(text: &str) -> TextBox {
        let mut b = TextBox::default();
        b.set(text);
        drawn(&mut b);
        b
    }

    #[test]
    fn scrolling_shows_the_caret_and_no_more_than_needed() {
        assert_eq!(into_view(0.0, 10.0, 26.0, 60.0), 0.0);
        assert_eq!(into_view(0.0, 80.0, 96.0, 60.0), 36.0);
        assert_eq!(into_view(50.0, 10.0, 26.0, 60.0), 10.0);
    }

    #[test]
    fn a_click_puts_the_caret_there_and_dragging_selects() {
        let mut b = with("one\ntwo\nthree");
        assert!(!b.press(5.0, 5.0));
        assert!(b.press(11.0, 12.0));
        assert_eq!(b.text.caret(), 0);
        b.drag(129.0, 30.0 + 2.0);
        assert_eq!(b.text.selected(), "one\ntwo");
        b.press(129.0, 69.0);
        assert_eq!(b.text.caret(), b.text().len());
    }

    #[test]
    fn up_and_down_keep_to_their_column() {
        let mut b = with("long line\nx\nlong line");
        let end = b.text.caret();
        b.step(false, false);
        assert_eq!(b.text.caret(), "long line\nx".len());
        b.step(false, false);
        assert_eq!(b.text.caret(), "long line".len());
        b.step(true, false);
        b.step(true, false);
        assert_eq!(b.text.caret(), end);
        b.step(true, false);
        assert_eq!(b.text.caret(), end);
        b.text.go_to(2, false);
        b.step(false, false);
        assert_eq!(b.text.caret(), 0);
    }

    #[test]
    fn an_empty_last_line_has_the_caret() {
        let mut b = with("one\n");
        let (x, y, h) = b.caret().unwrap();
        assert!(x < 1.0 && y >= h * 0.9, "{x} {y} {h}");
        b.on_char('\r', HWND::default());
        drawn(&mut b);
        assert!(b.caret().unwrap().1 > y);
    }

    #[test]
    fn home_and_end_go_by_the_lines_on_show() {
        let mut b = with("a sentence that needs several lines here");
        b.line_end(false, false);
        let start = b.text.caret();
        assert!(start > 0);
        b.step(false, false);
        b.line_end(true, false);
        assert!(b.text.caret() <= start && b.text.caret() > 0);
    }

    #[test]
    fn long_texts_scroll_to_where_one_writes() {
        let b = with(&"line\n".repeat(40));
        assert!(b.scroll > 400.0);
    }
}
