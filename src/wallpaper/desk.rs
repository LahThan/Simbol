//! Windows' side: which picture each screen shows, and setting another.

use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree};
use windows::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, KEY_READ, RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyW, RegGetValueW, RegOpenKeyExW};
use windows::Win32::UI::Shell::{DesktopWallpaper, IDesktopWallpaper};
use windows::Win32::UI::WindowsAndMessaging::{SPI_GETDESKWALLPAPER, SPI_SETDESKWALLPAPER, SPIF_SENDCHANGE, SPIF_UPDATEINIFILE, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW};
use windows::core::{HSTRING, PCWSTR, PWSTR, Result, w};

/// A screen (as Windows names it) and its picture; empty for none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slot {
    pub screen: String,
    pub path: String,
}

fn desktop() -> Result<IDesktopWallpaper> {
    unsafe { CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL) }
}

fn taken(s: PWSTR) -> String {
    if s.is_null() {
        return String::new();
    }
    unsafe {
        let out = s.to_string().unwrap_or_default();
        CoTaskMemFree(Some(s.0 as *const _));
        out
    }
}

/// What every connected screen shows now.
pub fn now() -> Result<Vec<Slot>> {
    match now_desktop() {
        Ok(slots) if !slots.is_empty() => Ok(slots),
        _ => now_spi(),
    }
}

fn now_desktop() -> Result<Vec<Slot>> {
    let d = desktop()?;
    unsafe {
        let mut out = Vec::new();
        for i in 0..d.GetMonitorDevicePathCount()? {
            let screen = taken(d.GetMonitorDevicePathAt(i)?);
            // Screens no longer connected are listed too, without a place.
            let there = d.GetMonitorRECT(&HSTRING::from(&screen)).is_ok_and(|r| r.right > r.left);
            if there {
                let path = taken(d.GetWallpaper(&HSTRING::from(&screen))?);
                out.push(Slot { screen, path });
            }
        }
        Ok(out)
    }
}

fn now_spi() -> Result<Vec<Slot>> {
    let mut buf = [0u16; 1024];
    unsafe {
        SystemParametersInfoW(
            SPI_GETDESKWALLPAPER,
            buf.len() as u32,
            Some(buf.as_mut_ptr().cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )?;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let path = String::from_utf16_lossy(&buf[..len]);
    Ok(vec![Slot { screen: String::new(), path }])
}

/// The pictures of Windows' virtual desktops (Win+Tab). Each has its own,
/// and `now` only tells of the one in use.
pub fn on_virtual_desktops() -> Vec<String> {
    const DESKTOPS: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\VirtualDesktops\\Desktops");
    let mut out = Vec::new();
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, DESKTOPS, None, KEY_READ, &mut key).is_err() {
            return out;
        }
        let mut name = [0u16; 256];
        for i in 0.. {
            if RegEnumKeyW(key, i, Some(&mut name)).is_err() {
                break;
            }
            let mut path = [0u16; 1024];
            let mut len = size_of_val(&path) as u32;
            let read = RegGetValueW(key, PCWSTR(name.as_ptr()), w!("Wallpaper"), RRF_RT_REG_SZ, None, Some(path.as_mut_ptr().cast()), Some(&mut len));
            if read.is_ok() {
                out.push(String::from_utf16_lossy(&path[..(len as usize / 2).saturating_sub(1)]));
            }
        }
        let _ = RegCloseKey(key);
    }
    out.retain(|p| !p.is_empty());
    out
}

fn set_spi(path: &str) -> Result<()> {
    let wide = HSTRING::from(path);
    unsafe { SystemParametersInfoW(SPI_SETDESKWALLPAPER, 0, Some(wide.as_ptr() as *mut _), SPIF_UPDATEINIFILE | SPIF_SENDCHANGE) }
}

/// `path` on every screen.
pub fn set_all(path: &str) -> Result<()> {
    let res = desktop().and_then(|d| unsafe { d.SetWallpaper(PCWSTR::null(), &HSTRING::from(path)) });
    res.or_else(|_| set_spi(path))
}

/// Puts each screen's own picture back.
pub fn set_each(slots: &[Slot]) -> Result<()> {
    let Some(first) = slots.first() else { return Ok(()) };
    if slots.iter().all(|s| s.path.is_empty()) {
        // No picture, just the desktop's colour.
        return set_spi("");
    }
    if slots.iter().all(|s| s.path == first.path) {
        return set_all(&first.path);
    }
    let Ok(d) = desktop() else {
        return slots.iter().find(|s| !s.path.is_empty()).map_or(Ok(()), |s| set_spi(&s.path));
    };
    let mut done = Ok(());
    for s in slots.iter().filter(|s| !s.path.is_empty()) {
        // One screen gone since must not keep the others from theirs.
        let r = unsafe { d.SetWallpaper(&HSTRING::from(&s.screen), &HSTRING::from(&s.path)) };
        done = done.and(r);
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn now_returns_at_least_one_slot() {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        }
        let slots = now().expect("now() should fall back to SystemParametersInfoW if IDesktopWallpaper is unavailable");
        assert!(!slots.is_empty());
    }

    /// By hand: `cargo test what_windows_says_after_a_change -- --ignored --nocapture`.
    /// Changes the desktop for a few seconds, then puts it back.
    #[test]
    #[ignore]
    fn what_windows_says_after_a_change() {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        }
        let before = now().unwrap();
        assert!(before.iter().all(|s| std::path::Path::new(&s.path).exists()), "nothing to go back to");
        let file = std::env::var("NP_WALL").expect("NP_WALL names a picture");
        for round in 0..3 {
            let t = Instant::now();
            set_all(&file).unwrap();
            println!("round {round}: set took {:?}", t.elapsed());
            let mut last = String::from("-");
            while t.elapsed() < Duration::from_secs(4) {
                let s = match now() {
                    Ok(v) => format!("{:?}", v.iter().map(|s| if s.path.is_empty() { "empty" } else if s.path.eq_ignore_ascii_case(&file) { "new" } else { "old" }).collect::<Vec<_>>()),
                    Err(e) => format!("{:#010x}", e.code().0),
                };
                if s != last {
                    println!("  {:?} {s}", t.elapsed());
                    last = s;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            set_each(&before).unwrap();
            std::thread::sleep(Duration::from_secs(2));
        }
        println!("restored: {}", now().unwrap() == before);
    }
}
