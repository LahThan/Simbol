//! Reading and writing the Windows clipboard (UI thread only).

use std::time::Duration;

use windows::Win32::Foundation::{HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData, GetClipboardOwner,
    GetClipboardFormatNameW, IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::System::Ole::{CF_DIB, CF_HDROP, CF_UNICODETEXT};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY, VK_CONTROL,
    VK_V,
};
use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::{GetClassNameW, GetForegroundWindow, GetWindowThreadProcessId};
use windows::core::{HSTRING, Result};

/// Our own marker, so copying an item back isn't recorded again.
pub const INTERNAL_FORMAT: &str = "SimbolInternal";
/// Formats password managers and private apps use to opt out of history.
pub const PRIVATE_FORMATS: [&str; 2] = ["ExcludeClipboardContentFromMonitorProcessing", "Clipboard Viewer Ignore"];
const OPEN_TRIES: u32 = 3;
const OPEN_RETRY_MS: u64 = 50;
const DIB_HEADER: usize = 40;
const BMP_FILE_HEADER: usize = 14;
const BI_BITFIELDS: u32 = 3;

/// What to do with a clipboard change: `None` to ignore it, otherwise
/// whether it is private (a password manager or an app that opted out of
/// history). `names` are the registered format names present;
/// `can_include` is the `CanIncludeInClipboardHistory` DWORD when present.
pub fn capture_decision(paused: bool, names: &[String], can_include: Option<u32>, keep_private: bool) -> Option<bool> {
    if paused || names.iter().any(|n| n == INTERNAL_FORMAT) {
        return None;
    }
    let private = can_include == Some(0) || names.iter().any(|n| PRIVATE_FORMATS.contains(&n.as_str()));
    (!private || keep_private).then_some(private)
}

/// Programs that save their pictures as files themselves: a copy kept in
/// the history too would be the same picture twice (#22).
const SAVES_ITS_PICTURES: [&str; 2] = ["snippingtool.exe", "screenclippinghost.exe"];

/// Whether a copy from the program `owner` (file name, lowercase) is kept:
/// not from an app the person said to skip, nor a picture a screenshot tool
/// has already saved.
pub fn keep_copy(owner: Option<&str>, picture: bool, skip: &[String]) -> bool {
    let Some(owner) = owner else { return true };
    !skip.iter().any(|s| s.eq_ignore_ascii_case(owner)) && !(picture && SAVES_ITS_PICTURES.contains(&owner))
}

/// The program that put what is on the clipboard there (file name,
/// lowercase), while the clipboard is open.
fn owner_app() -> Option<String> {
    let w = unsafe { GetClipboardOwner() }.ok()?;
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(w, Some(&mut pid)) };
    let path = crate::taskmgr::sys::exe_path(pid)?;
    path.rsplit(['\\', '/']).next().map(str::to_lowercase)
}

/// A `CF_HDROP` payload: a DROPFILES header then the wide paths, each
/// null-terminated, with an extra null at the end.
pub fn dropfiles_bytes(paths: &[String]) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&20u32.to_le_bytes()); // pFiles
    b.extend_from_slice(&[0; 8]); // pt
    b.extend_from_slice(&0u32.to_le_bytes()); // fNC
    b.extend_from_slice(&1u32.to_le_bytes()); // fWide
    for p in paths {
        for u in p.encode_utf16().chain([0]) {
            b.extend_from_slice(&u.to_le_bytes());
        }
    }
    b.extend_from_slice(&[0, 0]);
    b
}

/// A bottom-up 32-bit `CF_DIB` (BITMAPINFOHEADER + rows) from top-down BGRA.
pub fn dib_from_bgra(w: u32, h: u32, bgra: &[u8]) -> Vec<u8> {
    let stride = w as usize * 4;
    let mut d = Vec::with_capacity(DIB_HEADER + stride * h as usize);
    d.extend_from_slice(&(DIB_HEADER as u32).to_le_bytes());
    d.extend_from_slice(&(w as i32).to_le_bytes());
    d.extend_from_slice(&(h as i32).to_le_bytes());
    d.extend_from_slice(&1u16.to_le_bytes()); // planes
    d.extend_from_slice(&32u16.to_le_bytes()); // bit count
    d.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    d.extend_from_slice(&((stride * h as usize) as u32).to_le_bytes());
    d.extend_from_slice(&[0; 16]); // resolution, colours used/important
    for row in bgra.chunks_exact(stride).rev() {
        d.extend_from_slice(row);
    }
    d
}

/// A .bmp file (BITMAPFILEHEADER + `dib`) so WIC can decode a `CF_DIB`.
pub fn bmp_from_dib(dib: &[u8]) -> Option<Vec<u8>> {
    if dib.len() < DIB_HEADER {
        return None;
    }
    let u32_at = |at: usize| u32::from_le_bytes(dib[at..at + 4].try_into().unwrap_or_default());
    let header = u32_at(0) as usize;
    let bits = u16::from_le_bytes([dib[14], dib[15]]) as u32;
    let compression = u32_at(16);
    let used = u32_at(32);
    let palette = if used > 0 { used } else if bits <= 8 { 1 << bits } else { 0 } as usize * 4;
    let masks = if compression == BI_BITFIELDS && header == DIB_HEADER { 12 } else { 0 };
    let offset = BMP_FILE_HEADER + header + palette + masks;
    let total = BMP_FILE_HEADER + dib.len();
    let mut b = Vec::with_capacity(total);
    b.extend_from_slice(b"BM");
    b.extend_from_slice(&(total as u32).to_le_bytes());
    b.extend_from_slice(&[0; 4]);
    b.extend_from_slice(&(offset as u32).to_le_bytes());
    b.extend_from_slice(dib);
    Some(b)
}

/// What a clipboard change held, in priority order.
pub enum Captured {
    Files(Vec<String>),
    /// Encoded image bytes (PNG, or BMP built from a DIB).
    Image(Vec<u8>),
    Text(String),
}

/// Starts `WM_CLIPBOARDUPDATE` messages to `hwnd`.
pub fn listen(hwnd: HWND) -> Result<()> {
    unsafe { AddClipboardFormatListener(hwnd) }
}

fn format(name: &str) -> u32 {
    unsafe { RegisterClipboardFormatW(&HSTRING::from(name)) }
}

/// Opens the clipboard, retrying briefly when another app holds it.
fn open(hwnd: HWND) -> bool {
    for i in 0..OPEN_TRIES {
        if unsafe { OpenClipboard(Some(hwnd)) }.is_ok() {
            return true;
        }
        if i + 1 < OPEN_TRIES {
            std::thread::sleep(Duration::from_millis(OPEN_RETRY_MS));
        }
    }
    false
}

/// Bytes of a clipboard format (the clipboard must be open).
fn bytes_of(fmt: u32) -> Option<Vec<u8>> {
    unsafe {
        let h = GetClipboardData(fmt).ok()?;
        let g = HGLOBAL(h.0);
        let size = GlobalSize(g);
        let p = GlobalLock(g) as *const u8;
        if p.is_null() {
            return None;
        }
        let out = std::slice::from_raw_parts(p, size).to_vec();
        let _ = GlobalUnlock(g);
        Some(out)
    }
}

fn format_names() -> Vec<String> {
    let mut names = Vec::new();
    let mut f = 0;
    loop {
        f = unsafe { EnumClipboardFormats(f) };
        if f == 0 {
            break;
        }
        let mut buf = [0u16; 128];
        let n = unsafe { GetClipboardFormatNameW(f, &mut buf) };
        if n > 0 {
            names.push(String::from_utf16_lossy(&buf[..n as usize]));
        }
    }
    names
}

fn files() -> Option<Vec<String>> {
    let h = unsafe { GetClipboardData(CF_HDROP.0 as u32) }.ok()?;
    Some(files_in(HDROP(h.0))).filter(|f| !f.is_empty())
}

/// The paths in a `CF_HDROP` payload.
pub fn files_in(drop: HDROP) -> Vec<String> {
    unsafe {
        let n = DragQueryFileW(drop, u32::MAX, None);
        let one = |i: u32| {
            let len = DragQueryFileW(drop, i, None) as usize;
            let mut buf = vec![0u16; len + 1];
            DragQueryFileW(drop, i, Some(&mut buf));
            String::from_utf16_lossy(&buf[..len])
        };
        (0..n).map(one).collect()
    }
}

fn text() -> Option<String> {
    let b = bytes_of(CF_UNICODETEXT.0 as u32)?;
    let wide: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&u| u != 0).collect();
    Some(String::from_utf16_lossy(&wide))
}

fn read_open(paused: bool, keep_private: bool, skip: &[String]) -> Option<(Captured, bool, Option<String>)> {
    let can = format("CanIncludeInClipboardHistory");
    let can_include = unsafe { IsClipboardFormatAvailable(can) }
        .is_ok()
        .then(|| bytes_of(can))
        .flatten()
        .and_then(|b| b.get(..4).map(|x| u32::from_le_bytes([x[0], x[1], x[2], x[3]])));
    let private = capture_decision(paused, &format_names(), can_include, keep_private)?;
    let has = |f: u32| unsafe { IsClipboardFormatAvailable(f) }.is_ok();
    let png = format("PNG");
    let got = if has(CF_HDROP.0 as u32) {
        files().map(Captured::Files)
    } else if has(png) {
        bytes_of(png).map(Captured::Image)
    } else if has(CF_DIB.0 as u32) {
        bytes_of(CF_DIB.0 as u32).and_then(|d| bmp_from_dib(&d)).map(Captured::Image)
    } else if has(CF_UNICODETEXT.0 as u32) {
        text().map(Captured::Text)
    } else {
        None
    };
    let app = owner_app();
    got.filter(|c| keep_copy(app.as_deref(), matches!(c, Captured::Image(_)), skip)).map(|c| (c, private, app))
}

/// The text on the clipboard, for pasting.
pub fn read_text(hwnd: HWND) -> Option<String> {
    if !open(hwnd) {
        return None;
    }
    let out = unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT.0 as u32) }.ok().and_then(|_| text());
    unsafe {
        let _ = CloseClipboard();
    }
    out
}

/// Reads the clipboard after `WM_CLIPBOARDUPDATE`; `None` when skipped,
/// empty, or another app keeps it locked.
/// Returns the content, whether it is private, and the program it came from.
pub fn read(hwnd: HWND, paused: bool, keep_private: bool, skip: &[String]) -> Option<(Captured, bool, Option<String>)> {
    if paused || !open(hwnd) {
        return None;
    }
    let out = read_open(paused, keep_private, skip);
    unsafe {
        let _ = CloseClipboard();
    }
    out
}

fn set(fmt: u32, data: &[u8]) -> Result<()> {
    unsafe {
        let g = GlobalAlloc(GMEM_MOVEABLE, data.len().max(1))?;
        let p = GlobalLock(g) as *mut u8;
        if !p.is_null() {
            std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
            let _ = GlobalUnlock(g);
        }
        // On success the clipboard owns the memory.
        SetClipboardData(fmt, Some(HANDLE(g.0)))?;
        Ok(())
    }
}

/// Desktop and taskbar windows: pasting there means nothing (or would
/// drop files on the desktop), so a click only copies.
const NO_PASTE_CLASSES: [&str; 4] = ["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd"];

/// Whether clicking a card should also paste into the focused app.
/// `class` is the foreground window's class; `is_self` when it is ours.
pub fn should_paste(enabled: bool, class: Option<&str>, is_self: bool) -> bool {
    enabled && !is_self && class.is_some_and(|c| !NO_PASTE_CLASSES.contains(&c))
}

/// The foreground window and its class name.
pub fn foreground() -> (HWND, Option<String>) {
    unsafe {
        let h = GetForegroundWindow();
        if h.is_invalid() {
            return (h, None);
        }
        let mut buf = [0u16; 128];
        let n = GetClassNameW(h, &mut buf);
        (h, (n > 0).then(|| String::from_utf16_lossy(&buf[..n as usize])))
    }
}

/// Presses Ctrl+V in whatever app has keyboard focus.
pub fn send_paste() {
    let key = |vk: VIRTUAL_KEY, up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT { wVk: vk, dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) }, ..Default::default() },
        },
    };
    let inputs = [key(VK_CONTROL, false), key(VK_V, false), key(VK_V, true), key(VK_CONTROL, true)];
    unsafe {
        SendInput(&inputs, size_of::<INPUT>() as i32);
    }
}

/// What to put back on the clipboard for an item.
pub enum Payload<'a> {
    Text(&'a str),
    Files(&'a [String]),
    /// PNG bytes plus a DIB of the same picture, for apps that want either.
    Image { png: &'a [u8], dib: &'a [u8] },
}

/// Replaces the clipboard with `p`, marked as ours so it isn't recorded again.
pub fn write(hwnd: HWND, p: Payload) -> Result<()> {
    if !open(hwnd) {
        return Err(windows::core::Error::from_thread());
    }
    let res = (|| unsafe {
        EmptyClipboard()?;
        match p {
            Payload::Text(t) => {
                let wide: Vec<u8> = t.encode_utf16().chain([0]).flat_map(|u| u.to_le_bytes()).collect();
                set(CF_UNICODETEXT.0 as u32, &wide)?;
            }
            Payload::Files(f) => set(CF_HDROP.0 as u32, &dropfiles_bytes(f))?,
            Payload::Image { png, dib } => {
                set(format("PNG"), png)?;
                set(CF_DIB.0 as u32, dib)?;
            }
        }
        set(format(INTERNAL_FORMAT), &[0])
    })();
    unsafe {
        let _ = CloseClipboard();
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    fn le32(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
    }

    #[test]
    fn copies_from_skipped_apps_and_pictures_screenshot_tools_saved_are_not_kept() {
        let skip = ["chat.exe".to_string()];
        assert!(!keep_copy(Some("chat.exe"), false, &skip));
        assert!(keep_copy(Some("notepad.exe"), false, &skip));
        // Snipping Tool saves its pictures as files already (#22).
        assert!(!keep_copy(Some("snippingtool.exe"), true, &skip));
        assert!(!keep_copy(Some("screenclippinghost.exe"), true, &skip));
        // Its text, or pictures from elsewhere, are kept.
        assert!(keep_copy(Some("snippingtool.exe"), false, &skip));
        assert!(keep_copy(None, true, &skip));
    }

    #[test]
    fn pastes_only_into_a_real_app_window() {
        assert!(should_paste(true, Some("Chrome_WidgetWin_1"), false));
        assert!(should_paste(true, Some("Notepad"), false));
        assert!(!should_paste(false, Some("Notepad"), false), "turned off");
        assert!(!should_paste(true, Some("Notepad"), true), "our own window");
        assert!(!should_paste(true, None, false), "nothing focused");
        for shell in ["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd"] {
            assert!(!should_paste(true, Some(shell), false), "{shell}");
        }
    }

    #[test]
    fn private_copies_are_kept_marked_or_skipped_by_setting() {
        let ex = |n: &str| vec![n.to_string()];
        assert_eq!(capture_decision(false, &ex("PNG"), None, true), Some(false));
        assert_eq!(capture_decision(true, &[], None, true), None, "paused");
        assert_eq!(capture_decision(false, &ex(INTERNAL_FORMAT), None, true), None, "our own copy back");
        let pm = ex("ExcludeClipboardContentFromMonitorProcessing");
        assert_eq!(capture_decision(false, &pm, None, true), Some(true), "password: kept, marked private");
        assert_eq!(capture_decision(false, &pm, None, false), None, "password: skipped when turned off");
        assert_eq!(capture_decision(false, &ex("Clipboard Viewer Ignore"), None, true), Some(true));
        assert_eq!(capture_decision(false, &[], Some(0), true), Some(true));
        assert_eq!(capture_decision(false, &[], Some(0), false), None);
        assert_eq!(capture_decision(false, &[], Some(1), false), Some(false));
    }

    #[test]
    fn dropfiles_lists_wide_paths_double_terminated() {
        let b = dropfiles_bytes(&["C:/a".into(), "D:/bc".into()]);
        assert_eq!(le32(&b, 0), 20, "pFiles offset = header size");
        assert_eq!(le32(&b, 16), 1, "fWide");
        let wide: Vec<u16> = b[20..].chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        let expect: Vec<u16> = "C:/a\0D:/bc\0\0".encode_utf16().collect();
        assert_eq!(wide, expect);
    }

    #[test]
    fn dib_is_bottom_up_with_a_v3_header() {
        // 1x2 image: top pixel red, bottom pixel blue (BGRA).
        let px = [0, 0, 255, 255, 255, 0, 0, 255];
        let d = dib_from_bgra(1, 2, &px);
        assert_eq!(le32(&d, 0), 40);
        assert_eq!(le32(&d, 4), 1);
        assert_eq!(le32(&d, 8), 2, "positive height = bottom-up");
        assert_eq!(u16::from_le_bytes([d[14], d[15]]), 32);
        assert_eq!(&d[40..44], &[255, 0, 0, 255], "first row stored is the bottom (blue)");
        assert_eq!(&d[44..48], &[0, 0, 255, 255]);
    }

    #[test]
    fn bmp_header_points_past_the_palette() {
        let d = dib_from_bgra(1, 1, &[1, 2, 3, 4]);
        let bmp = bmp_from_dib(&d).unwrap();
        assert_eq!(&bmp[0..2], b"BM");
        assert_eq!(le32(&bmp, 2) as usize, bmp.len());
        assert_eq!(le32(&bmp, 10), 14 + 40, "pixels right after the header (32-bit, no palette)");
        assert!(bmp_from_dib(&[0; 10]).is_none(), "too short");
    }
}

