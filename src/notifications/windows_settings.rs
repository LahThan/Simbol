//! What Windows' own notification settings allow for an app, and Windows'
//! Do Not Disturb (Quiet Hours / Focus Assist) state, so what the person
//! turned off in Windows stays off on the island too.

use std::ffi::c_void;
use std::sync::OnceLock;

use windows::Win32::Foundation::ERROR_MORE_DATA;
use windows::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, KEY_READ, RRF_RT_REG_BINARY, RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW};
use windows::Win32::UI::Shell::{QUNS_PRESENTATION_MODE, QUNS_QUIET_TIME, SHQueryUserNotificationState};
use windows::core::{HSTRING, PCWSTR, PWSTR, w};

use crate::controls::registry::read_number;

/// Where Windows keeps them, one key per app under it.
const SETTINGS: &str = r"Software\Microsoft\Windows\CurrentVersion\Notifications\Settings";

/// `WNF_SHEL_QUIETHOURS_ACTIVE_PROFILE_CHANGED`: 0 = Unrestricted (off),
/// 1 = PriorityOnly (Do Not Disturb), 2 = AlarmsOnly.
const WNF_QUIET_HOURS_ACTIVE_PROFILE: u64 = 0x0D83_063E_A3BF_1C75;

const CLOUDSTORE_CURRENT: &str = r"Software\Microsoft\Windows\CurrentVersion\CloudStore\Store\DefaultAccount\Current";
const QUIET_HOURS_SUBKEY: &str = "windows.data.donotdisturb.quiethourssettings";
const QUIET_HOURS_SUFFIX: &str = "$windows.data.donotdisturb.quiethourssettings";
const MAX_CLOUDSTORE_BLOB: usize = 8192;

const PROFILE_UNRESTRICTED: &str = "Microsoft.QuietHoursProfile.Unrestricted";
const PROFILE_PRIORITY_ONLY: &str = "Microsoft.QuietHoursProfile.PriorityOnly";
const PROFILE_ALARMS_ONLY: &str = "Microsoft.QuietHoursProfile.AlarmsOnly";

/// What one app's notifications may do.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Allowed {
    /// Turned off in Windows: not listed, not popped up.
    Nothing,
    /// Banners off: listed in the tab, but no popup.
    ListOnly,
    Banner,
}

/// From Windows' values: notifications for every app, for this one, and
/// its banners. A value that isn't there is on, as Windows takes it.
pub fn allowed(all: Option<u32>, app: Option<u32>, banner: Option<u32>) -> Allowed {
    let off = |v: Option<u32>| v == Some(0);
    if off(all) || off(app) {
        Allowed::Nothing
    } else if off(banner) {
        Allowed::ListOnly
    } else {
        Allowed::Banner
    }
}

/// Whether it pops up on the island: as Windows would, or also with its
/// banners off when the person wants it only here (#24).
pub fn pops(allowed: Allowed, without_banners: bool) -> bool {
    allowed == Allowed::Banner || (without_banners && allowed == Allowed::ListOnly)
}

/// Windows' settings for the app with this id, read now. Only read, never
/// changed; an app id that isn't sound reads as allowed.
pub fn for_app(aumid: &str) -> Allowed {
    let all = number(&HSTRING::from(SETTINGS), w!("NOC_GLOBAL_SETTING_TOASTS_ENABLED"));
    if !crate::taskbar::pins::valid_app_id(aumid) {
        return allowed(all, None, None);
    }
    let key = HSTRING::from(format!(r"{SETTINGS}\{aumid}"));
    allowed(all, number(&key, w!("Enabled")), number(&key, w!("ShowBanner")))
}

fn number(key: &HSTRING, name: PCWSTR) -> Option<u32> {
    read_number(PCWSTR(key.as_ptr()), name)
}

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn NtQueryWnfStateData(
        state_name: *const u64,
        type_id: *const c_void,
        explicit_scope: *const c_void,
        change_stamp: *mut u32,
        buffer: *mut c_void,
        buffer_size: *mut u32,
    ) -> i32;
}

/// Whether a WNF Quiet Hours active profile value means Do Not Disturb is on.
/// 0 = Unrestricted (off), 1 = PriorityOnly, 2 = AlarmsOnly.
pub fn wnf_quiet_hours_on(profile: u32) -> bool {
    profile != 0
}

/// Live Windows Quiet Hours state and WNF change stamp from
/// `WNF_SHEL_QUIETHOURS_ACTIVE_PROFILE_CHANGED`, or None if unavailable/empty.
pub fn quiet_hours_wnf() -> Option<(bool, u32)> {
    let mut stamp = 0u32;
    let mut buf = [0u8; 4];
    let mut len = buf.len() as u32;
    let status = unsafe {
        NtQueryWnfStateData(
            &WNF_QUIET_HOURS_ACTIVE_PROFILE,
            std::ptr::null(),
            std::ptr::null(),
            &mut stamp,
            buf.as_mut_ptr().cast(),
            &mut len,
        )
    };
    if status < 0 || len < 4 {
        return None;
    }
    Some((wnf_quiet_hours_on(u32::from_le_bytes(buf)), stamp))
}

fn contains_utf16le_ascii(haystack: &[u8], ascii: &str) -> bool {
    let bytes = ascii.as_bytes();
    let need = bytes.len() * 2;
    if need == 0 || haystack.len() < need {
        return false;
    }
    (0..=haystack.len() - need).any(|start| {
        bytes
            .iter()
            .enumerate()
            .all(|(k, &b)| haystack[start + k * 2].eq_ignore_ascii_case(&b) && haystack[start + k * 2 + 1] == 0)
    })
}

/// Parses a CloudStore `windows.data.donotdisturb.quiethourssettings` binary
/// blob for the selected Quiet Hours profile (works at any byte alignment).
pub fn cloudstore_quiet_hours_on(data: &[u8]) -> Option<bool> {
    if contains_utf16le_ascii(data, PROFILE_PRIORITY_ONLY) || contains_utf16le_ascii(data, PROFILE_ALARMS_ONLY) {
        Some(true)
    } else if contains_utf16le_ascii(data, PROFILE_UNRESTRICTED) {
        Some(false)
    } else {
        None
    }
}

struct RegKeyGuard(HKEY);

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

fn read_reg_binary(key: &HSTRING, name: PCWSTR) -> Option<Vec<u8>> {
    let mut buf = vec![0u8; 512];
    let mut len = buf.len() as u32;
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            name,
            RRF_RT_REG_BINARY,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut len),
        )
    };
    if r == ERROR_MORE_DATA && (len as usize) <= MAX_CLOUDSTORE_BLOB {
        buf.resize(len as usize, 0);
        let r2 = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                PCWSTR(key.as_ptr()),
                name,
                RRF_RT_REG_BINARY,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&mut len),
            )
        };
        if r2.is_err() {
            return None;
        }
    } else if r.is_err() {
        return None;
    }
    buf.truncate(len as usize);
    Some(buf)
}

/// Discovers the account-scoped CloudStore subkey for Quiet Hours once and
/// caches it so repeated fallback checks never re-enumerate the registry tree.
fn find_cloudstore_quiet_hours_key() -> Option<String> {
    let mut raw = HKEY::default();
    unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, &HSTRING::from(CLOUDSTORE_CURRENT), None, KEY_READ, &mut raw) }.ok().ok()?;
    let key = RegKeyGuard(raw);
    for i in 0.. {
        let mut name = [0u16; 260];
        let mut len = name.len() as u32;
        if unsafe { RegEnumKeyExW(key.0, i, Some(PWSTR(name.as_mut_ptr())), &mut len, None, None, None, None) }.is_err() {
            break;
        }
        let sub = String::from_utf16_lossy(&name[..len as usize]);
        if sub.to_ascii_lowercase().ends_with(QUIET_HOURS_SUFFIX) {
            return Some(format!(r"{CLOUDSTORE_CURRENT}\{sub}\{QUIET_HOURS_SUBKEY}"));
        }
    }
    None
}

/// Fallback CloudStore lookup for Windows 11 Do Not Disturb when WNF is empty
/// or unavailable.
fn cloudstore_quiet_hours() -> Option<bool> {
    static KEY_PATH: OnceLock<Option<String>> = OnceLock::new();
    let path = KEY_PATH.get_or_init(find_cloudstore_quiet_hours_key).as_deref()?;
    let blob = read_reg_binary(&HSTRING::from(path), w!("Data"))?;
    cloudstore_quiet_hours_on(&blob)
}

/// Whether Windows Do Not Disturb (Focus Assist / Quiet Hours) is currently on.
/// Uses the live WNF state first and falls back to CloudStore if unavailable.
pub fn do_not_disturb() -> bool {
    quiet_hours_wnf()
        .map(|(on, _)| on)
        .or_else(cloudstore_quiet_hours)
        .unwrap_or(false)
}

/// Whether a `QUERY_USER_NOTIFICATION_STATE` value requests quiet banners
/// (presentation mode or initial sign-in quiet time).
pub fn notification_state_quiet(state: i32) -> bool {
    state == QUNS_PRESENTATION_MODE.0 || state == QUNS_QUIET_TIME.0
}

pub fn user_notification_state_quiet() -> bool {
    unsafe { SHQueryUserNotificationState() }.is_ok_and(|s| notification_state_quiet(s.0))
}

/// Whether notification popups should be suppressed right now.
pub fn popups_suppressed(dnd: bool, user_state_quiet: bool) -> bool {
    dnd || user_state_quiet
}

/// `popups_suppressed` as Windows stands now.
pub fn popups_suppressed_now() -> bool {
    popups_suppressed(do_not_disturb(), user_notification_state_quiet())
}

/// The Windows Quiet Hours profile name for turning Do Not Disturb on or off.
pub fn quiet_hours_profile(on: bool) -> &'static str {
    if on { PROFILE_PRIORITY_ONLY } else { PROFILE_UNRESTRICTED }
}

/// Turns Windows 11 Do Not Disturb (Quiet Hours) on or off via Windows' own
/// `CLSID_QuietHoursSettings` COM service. Run from a background thread so
/// out-of-process COM cannot block the UI thread.
pub fn set_do_not_disturb(on: bool) -> Result<(), String> {
    let profile = if on {
        w!("Microsoft.QuietHoursProfile.PriorityOnly")
    } else {
        w!("Microsoft.QuietHoursProfile.Unrestricted")
    };
    quiet_hours_com::set_profile(profile).map_err(|e| format!("QuietHoursSettings failed: {e}"))
}

#[allow(non_snake_case)]
mod quiet_hours_com {
    use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
    use windows::Win32::System::Com::{CLSCTX_LOCAL_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize};
    use windows::core::{GUID, HRESULT, IUnknown, PCWSTR, PWSTR, Result, interface};

    const CLSID_QUIET_HOURS_SETTINGS: GUID = GUID::from_u128(0xf53321fa_34f8_4b7f_b9a3_361877cb94cf);

    #[interface("6bff4732-81ec-4ffb-ae67-b6c1bc29631f")]
    unsafe trait IQuietHoursSettings: IUnknown {
        fn get_UserSelectedProfile(&self, profile: *mut PWSTR) -> HRESULT;
        fn put_UserSelectedProfile(&self, profile: PCWSTR) -> HRESULT;
    }

    struct ComInit(bool);

    impl Drop for ComInit {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }

    pub fn set_profile(profile: PCWSTR) -> Result<()> {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let _com = ComInit(hr.is_ok());
        if hr.is_err() && hr != RPC_E_CHANGED_MODE {
            return Err(hr.into());
        }
        unsafe {
            let settings: IQuietHoursSettings = CoCreateInstance(&CLSID_QUIET_HOURS_SETTINGS, None, CLSCTX_LOCAL_SERVER)?;
            settings.put_UserSelectedProfile(profile).ok()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::Shell::QUNS_ACCEPTS_NOTIFICATIONS;

    fn utf16le_blob(prefix_len: usize, text: &str) -> Vec<u8> {
        let mut out = vec![0x43; prefix_len];
        for b in text.bytes() {
            out.push(b);
            out.push(0);
        }
        out.extend([0xCA, 0x28, 0x00, 0x00]);
        out
    }

    #[test]
    fn an_app_turned_off_in_windows_shows_nothing() {
        assert_eq!(allowed(None, Some(0), None), Allowed::Nothing);
        assert_eq!(allowed(Some(0), Some(1), Some(1)), Allowed::Nothing, "all notifications off");
    }

    #[test]
    fn banners_off_keeps_it_in_the_list_only() {
        assert_eq!(allowed(None, None, Some(0)), Allowed::ListOnly);
    }

    #[test]
    fn with_banners_off_in_windows_it_pops_up_only_when_asked_to() {
        assert!(pops(Allowed::Banner, false));
        assert!(!pops(Allowed::ListOnly, false));
        assert!(pops(Allowed::ListOnly, true));
        assert!(!pops(Allowed::Nothing, true), "turned off in Windows stays off");
    }

    #[test]
    fn values_that_are_not_there_are_on() {
        assert_eq!(allowed(None, None, None), Allowed::Banner);
        assert_eq!(allowed(Some(1), Some(1), Some(1)), Allowed::Banner);
    }

    #[test]
    fn wnf_profile_zero_is_off_and_priority_or_alarms_is_on() {
        assert!(!wnf_quiet_hours_on(0));
        assert!(wnf_quiet_hours_on(1));
        assert!(wnf_quiet_hours_on(2));
    }

    #[test]
    fn cloudstore_blob_parses_at_odd_and_even_offsets() {
        // Real Windows 11 CloudStore blobs place the UTF-16LE profile string at odd offset 0x1D.
        assert_eq!(cloudstore_quiet_hours_on(&utf16le_blob(0x1D, PROFILE_PRIORITY_ONLY)), Some(true));
        assert_eq!(cloudstore_quiet_hours_on(&utf16le_blob(0x1C, PROFILE_ALARMS_ONLY)), Some(true));
        assert_eq!(cloudstore_quiet_hours_on(&utf16le_blob(0x1D, PROFILE_UNRESTRICTED)), Some(false));
        assert_eq!(cloudstore_quiet_hours_on(&[0x43, 0x42, 0x01, 0x00]), None);
    }

    #[test]
    fn notification_state_and_suppression_respect_dnd_and_presentation() {
        assert!(!notification_state_quiet(QUNS_ACCEPTS_NOTIFICATIONS.0));
        assert!(notification_state_quiet(QUNS_PRESENTATION_MODE.0));
        assert!(notification_state_quiet(QUNS_QUIET_TIME.0));
        assert!(!popups_suppressed(false, false));
        assert!(popups_suppressed(true, false));
        assert!(popups_suppressed(false, true));
        assert!(popups_suppressed(true, true));
    }

    #[test]
    fn quiet_hours_profile_maps_toggle_to_windows_profiles() {
        assert_eq!(quiet_hours_profile(true), PROFILE_PRIORITY_ONLY);
        assert_eq!(quiet_hours_profile(false), PROFILE_UNRESTRICTED);
    }

    #[test]
    #[ignore = "live Windows 11 DND round-trip; restores original state"]
    fn live_windows_dnd_round_trip() {
        struct Restore(bool);
        impl Drop for Restore {
            fn drop(&mut self) {
                let _ = set_do_not_disturb(self.0);
                for _ in 0..20 {
                    if do_not_disturb() == self.0 {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            }
        }
        let orig = do_not_disturb();
        let _restore = Restore(orig);
        let toggled = !orig;
        set_do_not_disturb(toggled).expect("set_do_not_disturb toggled");
        let mut matched = false;
        for _ in 0..20 {
            if do_not_disturb() == toggled {
                matched = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(matched, "WNF/CloudStore did not reflect toggled DND={toggled}");
        // Also verify CloudStore fallback agrees once Windows flushes it.
        if let Some(cs) = cloudstore_quiet_hours() {
            assert_eq!(cs, toggled, "CloudStore mismatch after toggle");
        }
        drop(_restore);
        assert_eq!(do_not_disturb(), orig, "original DND state was not restored");
    }
}
