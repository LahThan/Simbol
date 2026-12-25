//! Smaller Windows switches and shortcuts for the Quick Controls tiles:
//! opening Windows' own pages and flyouts, live captions, nearby sharing,
//! energy saver and the battery.

use std::ffi::c_void;
use std::sync::Once;
use std::sync::atomic::{AtomicI32, Ordering};

use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, WPARAM};
use windows::Win32::System::Power::{
    DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, GetSystemPowerStatus, POWERBROADCAST_SETTING, PowerSettingRegisterNotification, SYSTEM_POWER_STATUS,
};
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    ASFW_ANY, AllowSetForegroundWindow, DEVICE_NOTIFY_CALLBACK, EnumWindows, GetWindowThreadProcessId, IsWindowVisible, PBT_POWERSETTINGCHANGE, PostMessageW, SW_SHOWNORMAL, WM_CLOSE,
};
use windows::core::{BOOL, GUID, HSTRING, w};

use crate::i18n::trf;
use crate::taskmgr::sys::ProcReader;

pub const VK_LWIN: u16 = 0x5B;
pub const KEYS_CAST: &[u16] = &[VK_LWIN, b'K' as u16];
pub const KEYS_PROJECT: &[u16] = &[VK_LWIN, b'P' as u16];
const LIVE_CAPTIONS_EXE: &str = "LiveCaptions.exe";
const CDP_KEY: windows::core::PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\CDP");
const NEAR_SHARE: windows::core::PCWSTR = w!("NearShareChannelUserAuthzPolicy");
/// Nearby sharing with "My devices only", what Windows' tile turns on.
const NEAR_SHARE_MY_DEVICES: u32 = 1;
const NO_BATTERY: u8 = 128;
const UNKNOWN_PERCENT: u8 = 255;

/// Presses `keys` together: down in order, up in reverse.
pub fn key_sequence(keys: &[u16]) -> Vec<(u16, bool)> {
    keys.iter().map(|k| (*k, false)).chain(keys.iter().rev().map(|k| (*k, true))).collect()
}

pub fn send_keys(keys: &[u16]) {
    let inputs: Vec<INPUT> = key_sequence(keys)
        .into_iter()
        .map(|(vk, up)| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) }, ..Default::default() },
            },
        })
        .collect();
    unsafe {
        SendInput(&inputs, size_of::<INPUT>() as i32);
    }
}

/// Opens a Windows page or flyout (`ms-settings:…`, `ms-availablenetworks:`).
pub fn open(target: &str) {
    unsafe {
        // Another program shows the page: it may come to the front for this
        // click, or it would open behind the window in use.
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        ShellExecuteW(None, w!("open"), &HSTRING::from(target), None, None, SW_SHOWNORMAL);
    }
}

/// (percent, charging) from GetSystemPowerStatus fields; None without a battery.
pub fn battery_from(flag: u8, percent: u8, ac_line: u8) -> Option<(u8, bool)> {
    if flag & NO_BATTERY != 0 || percent == UNKNOWN_PERCENT {
        return None;
    }
    Some((percent.min(100), ac_line == 1))
}

pub fn battery() -> Option<(u8, bool)> {
    let mut s = SYSTEM_POWER_STATUS::default();
    unsafe { GetSystemPowerStatus(&mut s) }.ok()?;
    battery_from(s.BatteryFlag, s.BatteryLifePercent, s.ACLineStatus)
}

/// GUID_ENERGY_SAVER_STATUS: 0 off, 1 standard, 2 high savings.
const GUID_ENERGY_SAVER_STATUS: GUID = GUID::from_u128(0x550e8400_e29b_41d4_a716_446655440000);
/// The notification state Windows' own Energy saver switch publishes
/// (seen in SettingsHandlers_OneCore_BatterySaver.dll): 1 on, 2 off.
const WNF_ENERGY_SAVER_OVERRIDE: u64 = 0x41C6_013D_A3BC_3075;
/// The latest status Windows sent, -1 before the first.
static SAVER_STATUS: AtomicI32 = AtomicI32::new(-1);

pub fn saver_override(on: bool) -> u32 {
    if on { 1 } else { 2 }
}

pub fn saver_on(status: i32) -> Option<bool> {
    (status >= 0).then_some(status > 0)
}

unsafe extern "system" fn on_saver_status(_ctx: *const c_void, kind: u32, setting: *const c_void) -> u32 {
    if kind == PBT_POWERSETTINGCHANGE && !setting.is_null() {
        let s = unsafe { &*setting.cast::<POWERBROADCAST_SETTING>() };
        if s.PowerSetting == GUID_ENERGY_SAVER_STATUS && s.DataLength >= 4 {
            let v = unsafe { std::ptr::read_unaligned(s.Data.as_ptr().cast::<i32>()) };
            SAVER_STATUS.store(v, Ordering::Relaxed);
        }
    }
    0
}

/// Subscribes once, for the life of the app; Windows calls back straight
/// away with the current status and again on every change.
fn watch_saver_status() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let params = Box::leak(Box::new(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS { Callback: Some(on_saver_status), Context: std::ptr::null_mut() }));
        let mut handle = std::ptr::null_mut();
        let recipient = HANDLE(std::ptr::from_mut(params).cast());
        let r = unsafe { PowerSettingRegisterNotification(&GUID_ENERGY_SAVER_STATUS, DEVICE_NOTIFY_CALLBACK, recipient, &mut handle) };
        if r.0 != 0 {
            crate::log::debug(&format!("energy saver status subscription failed: {}", r.0));
        }
    });
}

/// Energy saver's live status (WinRT's PowerManager can report a stale one).
pub fn energy_saver() -> Option<bool> {
    watch_saver_status();
    saver_on(SAVER_STATUS.load(Ordering::Relaxed))
}

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn NtUpdateWnfStateData(name: *const u64, buffer: *const c_void, length: u32, type_id: *const c_void, scope: *const c_void, stamp: u32, check: u32) -> i32;
}

/// Publishes a Windows notification state (WNF), as Windows' own switches do.
pub fn publish_wnf(name: u64, data: &[u8]) -> Result<(), String> {
    let len = u32::try_from(data.len()).map_err(|_| "notification too large".to_string())?;
    let buf = if data.is_empty() { std::ptr::null() } else { data.as_ptr().cast() };
    let status = unsafe { NtUpdateWnfStateData(&name, buf, len, std::ptr::null(), std::ptr::null(), 0, 0) };
    if status < 0 { Err(trf("Windows refused the change ({})", &[&format!("{status:#x}")])) } else { Ok(()) }
}

/// Turns Energy saver on or off the way Windows' Settings switch does.
pub fn set_energy_saver(on: bool) -> Result<(), String> {
    publish_wnf(WNF_ENERGY_SAVER_OVERRIDE, &saver_override(on).to_le_bytes())
}

fn pids_of(exe: &str, procs: &mut ProcReader) -> Vec<u32> {
    procs.read().into_iter().filter(|p| p.image.eq_ignore_ascii_case(exe)).map(|p| p.id.pid).collect()
}

pub fn live_captions(procs: &mut ProcReader) -> bool {
    !pids_of(LIVE_CAPTIONS_EXE, procs).is_empty()
}

/// `name` inside the Windows System32 folder, as a full path, so a file of
/// the same name elsewhere (e.g. next to our exe) is never the one started.
pub fn system32(name: &str) -> Option<String> {
    let mut buf = [0u16; 260];
    let n = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
    (n > 0 && n < buf.len()).then(|| format!("{}\\{name}",String::from_utf16_lossy(&buf[..n])))
}

pub fn set_live_captions(on: bool, procs: &mut ProcReader) {
    set_app_running(LIVE_CAPTIONS_EXE, on, procs);
}

/// Starts a Windows app from System32, or closes its windows (as its own
/// close button would).
pub fn set_app_running(exe: &str, on: bool, procs: &mut ProcReader) {
    if on {
        if let Some(path) = system32(exe) {
            open(&path);
        }
        return;
    }
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
        let pids = unsafe { &*(l.0 as *const Vec<u32>) };
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
        if pids.contains(&pid) && unsafe { IsWindowVisible(h) }.as_bool() {
            unsafe {
                let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
        BOOL(1)
    }
    let pids = pids_of(exe, procs);
    if !pids.is_empty() {
        unsafe {
            let _ = EnumWindows(Some(each), LPARAM(&pids as *const Vec<u32> as isize));
        }
    }
}

/// Nearby sharing on (any audience) or off; Some(false) when never set.
pub fn nearby() -> Option<bool> {
    let mut v = 0u32;
    let mut len = size_of::<u32>() as u32;
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, CDP_KEY, NEAR_SHARE, RRF_RT_REG_DWORD, None, Some((&mut v as *mut u32).cast()), Some(&mut len)) };
    Some(r.is_ok() && v != 0)
}

pub fn set_nearby(on: bool) -> Result<(), String> {
    super::registry::write_number(CDP_KEY, NEAR_SHARE, if on { NEAR_SHARE_MY_DEVICES } else { 0 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn energy_saver_sends_the_settings_switch_values_and_reads_any_saving_level_as_on() {
        assert_eq!(saver_override(true), 1);
        assert_eq!(saver_override(false), 2);
        assert_eq!(saver_on(-1), None);
        assert_eq!(saver_on(0), Some(false));
        assert_eq!(saver_on(1), Some(true));
        assert_eq!(saver_on(2), Some(true));
    }

    #[test]
    fn shortcut_keys_go_down_in_order_and_up_in_reverse() {
        assert_eq!(key_sequence(KEYS_CAST), [(VK_LWIN, false), (b'K' as u16, false), (b'K' as u16, true), (VK_LWIN, true)]);
    }

    #[test]
    fn live_captions_starts_from_its_full_system32_path() {
        let p = system32(LIVE_CAPTIONS_EXE).expect("system folder");
        assert!(p.to_ascii_lowercase().ends_with(r"\system32\livecaptions.exe"), "{p}");
        assert_eq!(&p[1..3], r":\");
    }

    #[test]
    fn battery_is_none_without_one_and_reports_charging() {
        assert_eq!(battery_from(NO_BATTERY, 100, 1), None);
        assert_eq!(battery_from(0, UNKNOWN_PERCENT, 0), None);
        assert_eq!(battery_from(8, 83, 1), Some((83, true)));
        assert_eq!(battery_from(0, 40, 0), Some((40, false)));
    }
}
