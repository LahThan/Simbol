//! Start with Windows: a per-user "Run" entry pointing at this exe.

use std::path::Path;

use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ, RRF_RT_REG_SZ, RegCloseKey, RegDeleteKeyValueW, RegDeleteValueW,
    RegGetValueW, RegOpenKeyExW, RegSetValueExW,
};
use windows::core::{PCWSTR, w};

const RUN_KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const VALUE: PCWSTR = w!("Simbol");

/// The Run value for `exe`: the quoted path and a flag to distinguish sign-in from a click.
pub fn run_command(exe: &Path) -> String {
    format!("\"{}\" {}", exe.display(), crate::launch::SIGN_IN)
}

/// Whether the Run entry must change to match `want` (None = no entry).
pub fn needs_update(current: &Option<String>, want: &Option<String>) -> bool {
    current != want
}

/// Adds or removes the Run entry so Windows starts this exe at sign-in.
/// Writes only when it differs, so moving the exe re-points it.
pub fn apply(enabled: bool) -> windows::core::Result<()> {
    if crate::store::STORE {
        crate::store::start_with_windows(enabled);
        return Ok(());
    }
    let exe = std::env::current_exe().map_err(|e| windows::core::Error::new(windows::core::HRESULT(-1), e.to_string()))?;
    let want = enabled.then(|| run_command(&exe));
    let current = read();
    if !needs_update(&current, &want) {
        return Ok(());
    }
    unsafe {
        let mut key = HKEY::default();
        RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY, None, KEY_SET_VALUE | KEY_QUERY_VALUE, &mut key).ok()?;
        let res = match &want {
            Some(cmd) => {
                let wide: Vec<u8> = cmd.encode_utf16().chain([0]).flat_map(|u| u.to_le_bytes()).collect();
                RegSetValueExW(key, VALUE, None, REG_SZ, Some(&wide)).ok()
            }
            None => RegDeleteValueW(key, VALUE).ok(),
        };
        let _ = RegCloseKey(key);
        res
    }
}

/// When the app is removed from this PC.
pub fn remove() -> windows::core::Result<()> {
    if read().is_none() {
        return Ok(());
    }
    unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, VALUE) }.ok()
}

fn read() -> Option<String> {
    let mut buf = [0u16; 1024];
    let mut len = (buf.len() * 2) as u32;
    let r = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, VALUE, RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr().cast()), Some(&mut len))
    };
    if r.is_err() {
        return None;
    }
    let n = (len as usize / 2).saturating_sub(1);
    Some(String::from_utf16_lossy(&buf[..n]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_command_quotes_the_path_and_marks_the_launch_as_sign_in() {
        assert_eq!(run_command(Path::new(r"E:\My Apps\simbol.exe")), r#""E:\My Apps\simbol.exe" --startup"#);
    }

    #[test]
    fn an_enabled_entry_written_by_the_older_version_is_updated() {
        let path = Path::new(r"E:\My Apps\simbol.exe");
        let old = Some(format!("\"{}\"", path.display()));
        let new = Some(run_command(path));
        assert!(needs_update(&old, &new));
        assert!(!needs_update(&new, &new));
    }

    #[test]
    fn needs_update_only_when_entry_differs() {
        let want = Some("\"a\"".to_string());
        assert!(!needs_update(&want, &want));
        assert!(needs_update(&None, &want));
        assert!(needs_update(&Some("\"old\"".into()), &want));
        assert!(needs_update(&want, &None));
        assert!(!needs_update(&None, &None));
    }
}
