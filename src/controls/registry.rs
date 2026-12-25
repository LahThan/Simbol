//! Windows' own switches that are values in the user's registry.

use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};

use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_BINARY, REG_DWORD, REG_VALUE_TYPE, RRF_RT_REG_DWORD, RegGetValueW, RegSetKeyValueW};
use windows::Win32::System::Threading::CREATE_NO_WINDOW;
use windows::core::PCWSTR;

use crate::store::STORE;

/// A number of the user's, or None when it isn't there.
pub fn read_number(key: PCWSTR, name: PCWSTR) -> Option<u32> {
    let mut v = 0u32;
    let mut len = 4u32;
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, key, name, RRF_RT_REG_DWORD, None, Some((&mut v as *mut u32).cast()), Some(&mut len)) };
    (r == ERROR_SUCCESS).then_some(v)
}

pub fn write_number(key: PCWSTR, name: PCWSTR, v: u32) -> Result<(), String> {
    write(key, name, REG_DWORD, &v.to_le_bytes())
}

pub fn write_bytes(key: PCWSTR, name: PCWSTR, v: &[u8]) -> Result<(), String> {
    write(key, name, REG_BINARY, v)
}

/// What an app from the Store writes stays in a registry of its own, which
/// Windows doesn't look at. Windows' reg.exe isn't part of the app.
fn write(key: PCWSTR, name: PCWSTR, kind: REG_VALUE_TYPE, v: &[u8]) -> Result<(), String> {
    if !STORE {
        let r = unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, key, name, kind.0, Some(v.as_ptr().cast()), v.len() as u32) };
        return r.ok().map_err(|e| e.message().to_string());
    }
    by_reg_exe(key, name, kind, v)
}

fn by_reg_exe(key: PCWSTR, name: PCWSTR, kind: REG_VALUE_TYPE, v: &[u8]) -> Result<(), String> {
    let exe = super::system::system32("reg.exe").ok_or(k!("Windows' folder wasn't found"))?;
    let text = |s: PCWSTR| unsafe { s.to_string() }.map_err(|e| e.to_string());
    let (kind, data) = as_text(kind, v);
    let done = Command::new(exe)
        .args(["add", &format!(r"HKCU\{}", text(key)?), "/v", &text(name)?, "/t", kind, "/d", &data, "/f"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW.0)
        .status()
        .map_err(|e| e.to_string())?;
    if done.success() { Ok(()) } else { Err(k!("Windows refused the change").into()) }
}

/// A value the way reg.exe wants it: its type's name, and the text for `/d`.
fn as_text(kind: REG_VALUE_TYPE, v: &[u8]) -> (&'static str, String) {
    match <[u8; 4]>::try_from(v) {
        Ok(n) if kind == REG_DWORD => ("REG_DWORD", u32::from_le_bytes(n).to_string()),
        _ => ("REG_BINARY", v.iter().map(|b| format!("{b:02x}")).collect()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Registry::{RRF_RT_ANY, RegDeleteTreeW, RegGetValueW};
    use windows::core::w;

    #[test]
    fn both_ways_write_the_same() {
        let key = w!(r"Software\Simbol test $a.b");
        let read = |name| {
            let (mut buf, mut len, mut kind) = ([0u8; 64], 64u32, REG_VALUE_TYPE(0));
            unsafe { RegGetValueW(HKEY_CURRENT_USER, key, name, RRF_RT_ANY, Some(&mut kind), Some(buf.as_mut_ptr().cast()), Some(&mut len)) }.ok().unwrap();
            (kind, buf[..len as usize].to_vec())
        };
        // Four bytes that aren't a number stay bytes.
        for (kind, v) in [(REG_DWORD, vec![1, 0, 0, 0]), (REG_DWORD, vec![0, 0, 0, 0x80]), (REG_BINARY, vec![0x43, 0, 0xFF, 1]), (REG_BINARY, vec![7; 43])] {
            by_reg_exe(key, w!("new way"), kind, &v).unwrap();
            assert_eq!(read(w!("new way")), (kind, v.clone()));
            write(key, w!("usual way"), kind, &v).unwrap();
            assert_eq!(read(w!("usual way")), (kind, v));
        }
        unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, key) }.ok().unwrap();
    }
}
