//! Windows' own preview handlers, the ones Explorer's preview pane (Alt+P)
//! uses: PDF, Word, Excel, video… whatever the apps on this PC installed for
//! a kind of file. Nothing is named here: a kind of file shows inside the
//! preview exactly when Windows has a handler for it.
//!
//! A handler runs in its own process, as Explorer runs it, and only while a
//! preview is up: it is unloaded and let go when the preview closes or goes
//! on to another file, so nothing of it stays. It is driven from a thread of
//! its own, so one that hangs can't hold up the island and the dock.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Once};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWM_WINDOW_CORNER_PREFERENCE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUNDSMALL, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{BLACK_BRUSH, GetStockObject, HBRUSH};
use windows::Win32::System::Com::{CLSCTX_LOCAL_SERVER, CLSIDFromString, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize, STGM_READ, STGM_SHARE_DENY_NONE};
use windows::Win32::System::Registry::{
    HKEY_CLASSES_ROOT, REG_ROUTINE_FLAGS, RRF_NOEXPAND, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6432KEY, RRF_SUBKEY_WOW6464KEY, RegGetValueW,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::PropertiesSystem::{IInitializeWithFile, IInitializeWithStream};
use windows::Win32::UI::Shell::{
    ASSOCF_INIT_DEFAULTTOSTAR, ASSOCSTR_SHELLEXTENSION, AssocQueryStringW, IInitializeWithItem, IPreviewHandler, IShellItem, SHCreateItemFromParsingName,
    SHCreateStreamOnFileEx,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, HWND_TOPMOST, IDC_ARROW, LoadCursorW, MA_NOACTIVATE, MSG, PM_NOREMOVE,
    PeekMessageW, PostThreadMessageW, RegisterClassExW, SWP_ASYNCWINDOWPOS, SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SetWindowPos, TranslateMessage, WM_MOUSEACTIVATE, WM_QUIT, WNDCLASSEXW,
    WS_CLIPCHILDREN, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{GUID, HSTRING, Interface, PCWSTR, PWSTR, Result, w};

const CLASS: PCWSTR = w!("SimbolPreviewHost");
/// The shell extension Windows lists a kind of file's preview handler under.
const PREVIEW_HANDLER: PCWSTR = w!("{8895b1c6-b41f-4c1c-a562-0d564250836f}");

/// The preview handler Windows has for `path`'s kind of file, if any.
pub fn handler_for(path: &str) -> Option<GUID> {
    let ext = Path::new(path).extension()?.to_string_lossy();
    let mut buf = [0u16; 64];
    let mut len = buf.len() as u32;
    let found = unsafe {
        AssocQueryStringW(ASSOCF_INIT_DEFAULTTOSTAR, ASSOCSTR_SHELLEXTENSION, &HSTRING::from(format!(".{ext}")), PREVIEW_HANDLER, Some(PWSTR(buf.as_mut_ptr())), &mut len)
    };
    if found.is_err() {
        return None;
    }
    let clsid = unsafe { CLSIDFromString(PCWSTR(buf.as_ptr())) }.ok()?;
    runs_apart(&clsid).then_some(clsid)
}

/// Whether Windows can run handler `clsid` in a process of its own; one it
/// can't would only leave a large empty page.
fn runs_apart(clsid: &GUID) -> bool {
    let key = format!("CLSID\\{{{clsid:?}}}");
    let has = |sub: &str, value: PCWSTR, view: REG_ROUTINE_FLAGS| unsafe {
        RegGetValueW(HKEY_CLASSES_ROOT, &HSTRING::from(sub), value, RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND | view, None, None, None).is_ok()
    };
    [RRF_SUBKEY_WOW6464KEY, RRF_SUBKEY_WOW6432KEY].into_iter().any(|v| has(&key, w!("AppID"), v) || has(&format!("{key}\\LocalServer32"), PCWSTR::null(), v))
}

fn register_class() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        let Ok(instance) = GetModuleHandleW(None) else { return };
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            // Dark until the handler has drawn, not a white flash.
            hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassExW(&wc);
    });
}

/// A click inside a handler leaves Explorer in front: the preview stays up.
unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

/// A file shown by its handler, in a window of its own above the preview.
///
/// The handler lives on a thread of its own: a handler that hangs holds up
/// only that thread, never the island and the dock.
pub struct Shown {
    stop: Arc<AtomicBool>,
    /// The thread's id, once it can take messages.
    thread: Arc<AtomicU32>,
    /// The handler's window, while it is up.
    host: Arc<AtomicIsize>,
}

/// Handler threads running now. One whose handler hangs never ends; past
/// `MOST_RUNNING` a file just shows its thumbnail.
static RUNNING: AtomicUsize = AtomicUsize::new(0);
const MOST_RUNNING: usize = 4;

/// One place among the running threads, given back when it goes.
struct Place;

impl Place {
    fn take() -> Option<Place> {
        let more = |n| (n < MOST_RUNNING).then_some(n + 1);
        RUNNING.try_update(Ordering::SeqCst, Ordering::SeqCst, more).ok().map(|_| Place)
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        RUNNING.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Shown {
    /// Shows `path` with handler `clsid` over `r` (screen pixels). Until the
    /// handler has drawn, and if it fails, what is under it stays in view.
    pub fn open(clsid: GUID, path: String, r: RECT) -> Shown {
        let stop = Arc::new(AtomicBool::new(false));
        let thread = Arc::new(AtomicU32::new(0));
        let host = Arc::new(AtomicIsize::new(0));
        let Some(place) = Place::take() else {
            crate::log::debug("preview handler: too many still running");
            return Shown { stop, thread, host };
        };
        let (s, t, up) = (stop.clone(), thread.clone(), host.clone());
        let spawned = std::thread::Builder::new().name("preview handler".into()).spawn(move || unsafe {
            let _place = place;
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let mut m = MSG::default();
            // Its message queue, so it can be told to stop.
            let _ = PeekMessageW(&mut m, None, 0, 0, PM_NOREMOVE);
            t.store(GetCurrentThreadId(), Ordering::SeqCst);
            match show(&clsid, &path, r, &s, &up) {
                Ok((host, handler)) => {
                    while !s.load(Ordering::SeqCst) && GetMessageW(&mut m, None, 0, 0).as_bool() {
                        let _ = TranslateMessage(&m);
                        DispatchMessageW(&m);
                    }
                    let _ = handler.Unload();
                    drop(handler);
                    up.store(0, Ordering::SeqCst);
                    let _ = DestroyWindow(host);
                }
                Err(e) => crate::log::debug(&format!("preview handler failed: {e}")),
            }
            CoUninitialize();
        });
        if let Err(e) = spawned {
            crate::log::debug(&format!("preview handler thread failed: {e}"));
        }
        Shown { stop, thread, host }
    }
}

/// Makes the handler's window and has it draw there, shown once it has.
unsafe fn show(clsid: &GUID, path: &str, r: RECT, stop: &AtomicBool, up: &AtomicIsize) -> Result<(HWND, IPreviewHandler)> {
    register_class();
    let ex = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST;
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    unsafe {
        let host = CreateWindowExW(ex, CLASS, None, WS_POPUP | WS_CLIPCHILDREN, r.left, r.top, w, h, None, None, Some(GetModuleHandleW(None)?.into()), None)?;
        let made = (|| -> Result<IPreviewHandler> {
            // In its own process, as Explorer runs it: nothing of it is
            // loaded into Simbol.
            let handler: IPreviewHandler = CoCreateInstance(clsid, None, CLSCTX_LOCAL_SERVER)?;
            init(&handler, path)?;
            handler.SetWindow(host, &RECT { left: 0, top: 0, right: w, bottom: h })?;
            handler.DoPreview()?;
            Ok(handler)
        })();
        match made {
            Ok(handler) if !stop.load(Ordering::SeqCst) => {
                let round = DWMWCP_ROUNDSMALL;
                let _ = DwmSetWindowAttribute(host, DWMWA_WINDOW_CORNER_PREFERENCE, (&round as *const DWM_WINDOW_CORNER_PREFERENCE).cast(), size_of_val(&round) as u32);
                let _ = SetWindowPos(host, Some(HWND_TOPMOST), r.left, r.top, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
                up.store(host.0 as isize, Ordering::SeqCst);
                Ok((host, handler))
            }
            made => {
                if let Ok(handler) = made {
                    let _ = handler.Unload();
                }
                let _ = DestroyWindow(host);
                Err(windows::core::Error::from_hresult(windows::Win32::Foundation::E_ABORT))
            }
        }
    }
}

/// Hands the file to the handler the way it takes it: a stream (what
/// Explorer prefers), the shell item, or the path.
fn init(handler: &IPreviewHandler, path: &str) -> Result<()> {
    let p = HSTRING::from(path);
    let mode = (STGM_READ | STGM_SHARE_DENY_NONE).0;
    if let Ok(i) = handler.cast::<IInitializeWithStream>() {
        let stream = unsafe { SHCreateStreamOnFileEx(&p, mode, 0, false, None)? };
        return unsafe { i.Initialize(&stream, STGM_READ.0) };
    }
    if let Ok(i) = handler.cast::<IInitializeWithItem>() {
        let item: IShellItem = unsafe { SHCreateItemFromParsingName(&p, None)? };
        return unsafe { i.Initialize(&item, STGM_READ.0) };
    }
    unsafe { handler.cast::<IInitializeWithFile>()?.Initialize(&p, STGM_READ.0) }
}

/// Tells its thread to unload the handler and go, without waiting for it.
impl Drop for Shown {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Off the screen first: unloading a handler can take its time. Not
        // waited for, as its thread may be stuck in it.
        let host = self.host.load(Ordering::SeqCst);
        if host != 0 {
            let flags = SWP_HIDEWINDOW | SWP_ASYNCWINDOWPOS | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER;
            unsafe {
                let _ = SetWindowPos(HWND(host as *mut _), None, 0, 0, 0, 0, flags);
            }
        }
        let t = self.thread.load(Ordering::SeqCst);
        if t != 0 {
            unsafe {
                let _ = PostThreadMessageW(t, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_so_many_handlers_run_at_once() {
        let mut taken: Vec<Place> = (0..MOST_RUNNING).filter_map(|_| Place::take()).collect();
        assert_eq!(taken.len(), MOST_RUNNING);
        assert!(Place::take().is_none());
        taken.pop();
        assert!(Place::take().is_some(), "one that ended makes room");
    }

    #[test]
    fn a_handler_windows_does_not_know_is_not_used() {
        assert!(!runs_apart(&GUID::from_u128(0x1234)));
    }

    /// Live: the handler for a file of each kind found in Downloads,
    /// Documents…, and how much of its window it drew (pictures of it go to
    /// .tmp/handlers). Fails when a handler drew nothing at all.
    /// Run: cargo test live_preview_handlers -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_preview_handlers() {
        use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let home = std::env::var("USERPROFILE").unwrap();
        let mut seen = std::collections::BTreeMap::new();
        for dir in ["Downloads", "Documents", "Desktop", "Videos", "Music"] {
            let Ok(rd) = std::fs::read_dir(Path::new(&home).join(dir)) else { continue };
            for e in rd.flatten().filter(|e| e.path().is_file()) {
                let p = e.path();
                let Some(ext) = p.extension().map(|x| x.to_string_lossy().to_lowercase()) else { continue };
                seen.entry(ext).or_insert(p);
            }
        }
        let mut broken = Vec::new();
        let only = std::env::var("PREVIEW_ONLY").unwrap_or_default();
        for (ext, p) in seen.iter().filter(|(e, _)| only.is_empty() || only.split(',').any(|o| o == e.as_str())) {
            let path = p.to_string_lossy();
            let Some(clsid) = handler_for(&path) else {
                println!("{ext:>6}  no handler");
                continue;
            };
            let r = RECT { left: 100, top: 100, right: 900, bottom: 700 };
            let shown = Shown::open(clsid, path.to_string(), r);
            let px = drawn(r);
            drop(shown);
            let lit = px.chunks(4).filter(|c| c[0] > 16 || c[1] > 16 || c[2] > 16).count() * 100 / (px.len() / 4).max(1);
            println!("{ext:>6}  {clsid:?}  {lit}% of it drawn");
            if lit == 0 {
                broken.push(ext.clone());
            }
            let out = Path::new(env!("CARGO_MANIFEST_DIR")).join(".tmp").join("handlers");
            let _ = std::fs::create_dir_all(&out);
            save_bmp(&out.join(format!("{ext}.bmp")), r.right - r.left, r.bottom - r.top, &px);
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
        assert!(broken.is_empty(), "handlers that failed: {broken:?}");
    }

    /// What is on screen over `r` after the handler had two seconds to draw.
    fn drawn(r: RECT) -> Vec<u8> {
        use windows::Win32::Graphics::Gdi::*;
        use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage};
        let wait = std::env::var("PREVIEW_WAIT").ok().and_then(|v| v.parse().ok()).unwrap_or(3);
        let until = std::time::Instant::now() + std::time::Duration::from_secs(wait);
        while std::time::Instant::now() < until {
            let mut m = MSG::default();
            unsafe {
                while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&m);
                    DispatchMessageW(&m);
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let mut px = vec![0u8; (w * h * 4) as usize];
        unsafe {
            let screen = GetDC(None);
            let mem = CreateCompatibleDC(Some(screen));
            let bmp = CreateCompatibleBitmap(screen, w, h);
            let old = SelectObject(mem, bmp.into());
            let _ = BitBlt(mem, 0, 0, w, h, Some(screen), r.left, r.top, SRCCOPY);
            let mut bi = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..Default::default() }, ..Default::default() };
            GetDIBits(mem, bmp, 0, h as u32, Some(px.as_mut_ptr().cast()), &mut bi, DIB_RGB_COLORS);
            SelectObject(mem, old);
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(mem);
            ReleaseDC(None, screen);
        }
        px
    }

    fn save_bmp(path: &Path, w: i32, h: i32, bgra: &[u8]) {
        let mut f = Vec::with_capacity(54 + bgra.len());
        f.extend(b"BM");
        f.extend(((54 + bgra.len()) as u32).to_le_bytes());
        f.extend([0u8; 4]);
        f.extend(54u32.to_le_bytes());
        f.extend(40u32.to_le_bytes());
        f.extend(w.to_le_bytes());
        f.extend((-h).to_le_bytes());
        f.extend(1u16.to_le_bytes());
        f.extend(32u16.to_le_bytes());
        f.extend([0u8; 24]);
        f.extend(bgra);
        let _ = std::fs::write(path, f);
    }
}
