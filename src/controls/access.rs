//! The Accessibility page: the same switches as Windows' quick settings
//! accessibility list.

use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::UI::Accessibility::{SKF_STICKYKEYSON, STICKYKEYS};
use windows::Win32::UI::WindowsAndMessaging::{
    SPI_GETSTICKYKEYS, SPI_SETSTICKYKEYS, SPIF_SENDCHANGE, SPIF_UPDATEINIFILE, SystemParametersInfoW,
};
use windows::core::{PCWSTR, w};

use super::registry;
use super::system::{self, VK_LWIN};
use crate::taskmgr::sys::ProcReader;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AccessItem {
    Magnifier,
    ColorFilters,
    Narrator,
    MonoAudio,
    LiveCaptions,
    StickyKeys,
    VoiceAccess,
}

/// On/off for each item; None when this PC or Windows build lacks it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AccessState {
    pub magnifier: Option<bool>,
    pub color_filters: Option<bool>,
    pub narrator: Option<bool>,
    pub mono_audio: Option<bool>,
    pub live_captions: Option<bool>,
    pub sticky_keys: Option<bool>,
    pub voice_access: Option<bool>,
}

const VK_CONTROL: u16 = 0x11;
const VK_RETURN: u16 = 0x0D;
/// Windows' own shortcuts for these two (narrator: Win+Ctrl+Enter).
const KEYS_NARRATOR: &[u16] = &[VK_LWIN, VK_CONTROL, VK_RETURN];
const KEYS_COLOR_FILTERS: &[u16] = &[VK_LWIN, VK_CONTROL, b'C' as u16];
const MAGNIFY_EXE: &str = "Magnify.exe";
const NARRATOR_EXE: &str = "Narrator.exe";
const VOICE_ACCESS_EXE: &str = "VoiceAccess.exe";
const COLOR_KEY: PCWSTR = w!(r"Software\Microsoft\ColorFiltering");
const MONO_KEY: PCWSTR = w!(r"Software\Microsoft\Multimedia\Audio");
const MONO_VALUE: PCWSTR = w!("AccessibilityMonoMixState");

/// Sticky keys flags with the on bit set or cleared.
pub fn sticky_flags(flags: u32, on: bool) -> u32 {
    if on { flags | SKF_STICKYKEYSON.0 } else { flags & !SKF_STICKYKEYSON.0 }
}

fn read_dword(key: PCWSTR, value: PCWSTR) -> Option<u32> {
    let mut v = 0u32;
    let mut len = size_of::<u32>() as u32;
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, key, value, RRF_RT_REG_DWORD, None, Some((&mut v as *mut u32).cast()), Some(&mut len)) };
    r.is_ok().then_some(v)
}

fn sticky() -> Option<STICKYKEYS> {
    let mut sk = STICKYKEYS { cbSize: size_of::<STICKYKEYS>() as u32, ..Default::default() };
    unsafe { SystemParametersInfoW(SPI_GETSTICKYKEYS, sk.cbSize, Some((&mut sk as *mut STICKYKEYS).cast()), Default::default()) }.ok()?;
    Some(sk)
}

/// An app item: on while its process runs; None when the exe isn't installed.
fn app(exe: &str, running: &[String]) -> Option<bool> {
    let path = system::system32(exe)?;
    std::path::Path::new(&path).exists().then(|| running.iter().any(|r| r.eq_ignore_ascii_case(exe)))
}

pub fn read(procs: &mut ProcReader) -> AccessState {
    let running: Vec<String> = procs.read().into_iter().map(|p| p.image).collect();
    AccessState {
        magnifier: app(MAGNIFY_EXE, &running),
        color_filters: Some(read_dword(COLOR_KEY, w!("Active")) == Some(1)),
        narrator: app(NARRATOR_EXE, &running),
        mono_audio: Some(read_dword(MONO_KEY, MONO_VALUE) == Some(1)),
        live_captions: app("LiveCaptions.exe", &running),
        sticky_keys: sticky().map(|s| s.dwFlags.0 & SKF_STICKYKEYSON.0 != 0),
        voice_access: app(VOICE_ACCESS_EXE, &running),
    }
}

pub fn set(item: AccessItem, on: bool, procs: &mut ProcReader) -> Result<(), String> {
    match item {
        AccessItem::Magnifier => system::set_app_running(MAGNIFY_EXE, on, procs),
        AccessItem::VoiceAccess => system::set_app_running(VOICE_ACCESS_EXE, on, procs),
        AccessItem::LiveCaptions => system::set_live_captions(on, procs),
        AccessItem::Narrator => system::send_keys(KEYS_NARRATOR),
        AccessItem::ColorFilters => {
            // The shortcut only works when it's allowed in Settings.
            if read_dword(COLOR_KEY, w!("HotkeyEnabled")) != Some(1) {
                system::open("ms-settings:easeofaccess-colorfilter");
                return Err(k!("Turn on the color filter shortcut in Settings once").into());
            }
            system::send_keys(KEYS_COLOR_FILTERS);
        }
        AccessItem::MonoAudio => registry::write_number(MONO_KEY, MONO_VALUE, u32::from(on))?,
        AccessItem::StickyKeys => {
            let mut sk = sticky().ok_or_else(|| k!("Sticky keys aren't available").to_string())?;
            sk.dwFlags = windows::Win32::UI::Accessibility::STICKYKEYS_FLAGS(sticky_flags(sk.dwFlags.0, on));
            unsafe {
                SystemParametersInfoW(SPI_SETSTICKYKEYS, sk.cbSize, Some((&mut sk as *mut STICKYKEYS).cast()), SPIF_UPDATEINIFILE | SPIF_SENDCHANGE)
            }
            .map_err(|e| e.message().to_string())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sticky_keys_flag_turns_on_and_off_leaving_others() {
        let other = 0x0004;
        assert_eq!(sticky_flags(other, true), other | SKF_STICKYKEYSON.0);
        assert_eq!(sticky_flags(other | SKF_STICKYKEYSON.0, false), other);
    }
}
