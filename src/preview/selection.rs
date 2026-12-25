//! The file selected in an Explorer window or on the desktop.

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CLSCTX_LOCAL_SERVER, CoCreateInstance, CoTaskMemFree, IDispatch, IServiceProvider};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::{
    CSIDL_DESKTOP, IFolderView, IShellBrowser, IShellItemArray, IShellWindows, IWebBrowserApp, SID_STopLevelBrowser, SIGDN_FILESYSPATH, SVGIO_SELECTION,
    SWC_DESKTOP, SWFO_NEEDDISPATCH, ShellWindows,
};
use windows::Win32::UI::WindowsAndMessaging::FindWindowExW;
use windows::core::{Interface, Result, w};

/// The first selected file or folder in `explorer`, if it has a path.
pub fn selected(explorer: HWND) -> Option<String> {
    let view = browser_of(explorer).and_then(|b| unsafe { b.QueryActiveShellView() }?.cast::<IFolderView>());
    let view = view.inspect_err(|e| crate::log::debug(&format!("preview: no view: {e}"))).ok()?;
    unsafe {
        // Fails when nothing is selected.
        let items: IShellItemArray = view.Items(SVGIO_SELECTION).ok()?;
        let path = items.GetItemAt(0).ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = path.to_string().ok();
        CoTaskMemFree(Some(path.0 as *const _));
        s.filter(|s| !s.is_empty())
    }
}

fn top_browser(window: &IDispatch) -> Result<IShellBrowser> {
    unsafe { window.cast::<IServiceProvider>()?.QueryService(&SID_STopLevelBrowser) }
}

fn browser_of(explorer: HWND) -> Result<IShellBrowser> {
    unsafe {
        let all: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER)?;
        // An Explorer window has one entry per tab; the tab in front comes
        // first among its children.
        let tab = FindWindowExW(Some(explorer), None, w!("ShellTabWindowClass"), None).ok();
        for i in 0..all.Count()? {
            let Ok(window) = all.Item(&VARIANT::from(i)) else { continue };
            let same = window.cast::<IWebBrowserApp>().and_then(|b| b.HWND()).is_ok_and(|h| h.0 == explorer.0 as isize);
            if !same {
                continue;
            }
            let browser = top_browser(&window)?;
            if tab.is_none() || browser.GetWindow().ok() == tab {
                return Ok(browser);
            }
        }
        let mut hwnd = 0;
        let desktop = all.FindWindowSW(&VARIANT::from(CSIDL_DESKTOP as i32), &VARIANT::default(), SWC_DESKTOP, &mut hwnd, SWFO_NEEDDISPATCH)?;
        top_browser(&desktop)
    }
}
