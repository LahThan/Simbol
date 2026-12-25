//! Night light. Windows keeps its on/off state in a CloudStore registry
//! blob (Bond CompactBinary v1) and applies a change when a newer blob is
//! written. Unknown formats are left untouched.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

const KEY: windows::core::PCWSTR = windows::core::w!(
    r"Software\Microsoft\Windows\CurrentVersion\CloudStore\Store\DefaultAccount\Current\default$windows.data.bluelightreduction.bluelightreductionstate\windows.data.bluelightreduction.bluelightreductionstate"
);

/// Bond CompactBinary v1 marshal header (`CB\x01\x00`).
const BOND_HEADER: [u8; 4] = [0x43, 0x42, 0x01, 0x00];
/// Outer CloudStore envelope prefix before the LEB128 Unix timestamp.
const HEAD: [u8; 10] = [0x43, 0x42, 0x01, 0x00, 0x0A, 0x02, 0x01, 0x00, 0x2A, 0x06];
/// Outer CloudStore envelope bytes between the Unix timestamp and inner length.
const MID: [u8; 3] = [0x2A, 0x2B, 0x0E];
/// The value Windows writes before night light was ever turned on.
const NEVER_USED: [u8; 13] = [0x43, 0x42, 0x01, 0x00, 0x0A, 0x02, 0x01, 0x00, 0x2A, 0x2A, 0x00, 0x00, 0x00];

/// 100 ns ticks between 1601-01-01 (FILETIME epoch) and 1970-01-01 (Unix epoch).
const FILETIME_UNIX_EPOCH_TICKS: u64 = 116_444_736_000_000_000;
const MAX_BOND_DEPTH: usize = 16;
const MAX_STORED_BYTES: usize = 64 * 1024;

// Bond CompactBinary v1 wire types.
const BT_STOP: u8 = 0;
const BT_STOP_BASE: u8 = 1;
const BT_BOOL: u8 = 2;
const BT_UINT8: u8 = 3;
const BT_UINT16: u8 = 4;
const BT_UINT32: u8 = 5;
const BT_UINT64: u8 = 6;
const BT_FLOAT: u8 = 7;
const BT_DOUBLE: u8 = 8;
const BT_STRING: u8 = 9;
const BT_STRUCT: u8 = 10;
const BT_LIST: u8 = 11;
const BT_SET: u8 = 12;
const BT_MAP: u8 = 13;
const BT_INT8: u8 = 14;
const BT_INT16: u8 = 15;
const BT_INT32: u8 = 16;
const BT_INT64: u8 = 17;
const BT_WSTRING: u8 = 18;

// Windows.Data.BlueLightReduction.BlueLightReductionState Bond field IDs.
const FIELD_STATE: u16 = 0;
const FIELD_SOURCE: u16 = 10;
const FIELD_TIMESTAMP_UTC: u16 = 20;
const FIELD_IS_SUPPORTED: u16 = 30;

// ActiveState enum (BT_INT32; default is Off = 1 so Off omits field 0).
const STATE_ON: i32 = 0;
const STATE_OFF: i32 = 1;

// Source::User = 1 (zigzag(1) = 2); Source::Schedule = 0 is default (omitted).
const FIELD_STATE_ON_BYTES: [u8; 2] = [0x10, 0x00];
const FIELD_SOURCE_USER_BYTES: [u8; 3] = [0xD0, 0x0A, 0x02];
const FIELD_TIMESTAMP_TAG: [u8; 2] = [0xC6, 0x14];

/// Unsigned LEB128, as the blob stores its timestamps and payload lengths.
pub fn leb128(mut v: u64) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let b = (v & 0x7F) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b);
            return out;
        }
        out.push(b | 0x80);
    }
}

fn decode_leb128(bytes: &[u8]) -> Option<(u64, usize)> {
    let mut val = 0u64;
    for (i, &b) in bytes.iter().take(10).enumerate() {
        if i == 9 && b > 0x01 {
            return None;
        }
        val |= u64::from(b & 0x7F) << (7 * i);
        if b & 0x80 == 0 {
            return Some((val, i + 1));
        }
    }
    None
}

fn decode_zigzag32(raw: u64) -> Option<i32> {
    let u = u32::try_from(raw).ok()?;
    Some(((u >> 1) as i32) ^ -((u & 1) as i32))
}

fn skip_bond_value(bytes: &[u8], pos: usize, ty: u8, depth: usize) -> Option<usize> {
    if depth > MAX_BOND_DEPTH {
        return None;
    }
    match ty {
        BT_BOOL | BT_UINT8 | BT_INT8 => pos.checked_add(1).filter(|&end| end <= bytes.len()),
        BT_FLOAT => pos.checked_add(4).filter(|&end| end <= bytes.len()),
        BT_DOUBLE => pos.checked_add(8).filter(|&end| end <= bytes.len()),
        BT_UINT16 | BT_UINT32 | BT_UINT64 | BT_INT16 | BT_INT32 | BT_INT64 => {
            let (_, n) = decode_leb128(bytes.get(pos..)?)?;
            Some(pos + n)
        }
        BT_STRING => {
            let (len, n) = decode_leb128(bytes.get(pos..)?)?;
            let len = usize::try_from(len).ok()?;
            pos.checked_add(n)?.checked_add(len).filter(|&end| end <= bytes.len())
        }
        BT_WSTRING => {
            let (units, n) = decode_leb128(bytes.get(pos..)?)?;
            let byte_len = usize::try_from(units.checked_mul(2)?).ok()?;
            pos.checked_add(n)?.checked_add(byte_len).filter(|&end| end <= bytes.len())
        }
        BT_STRUCT => skip_bond_struct_body(bytes, pos, depth + 1),
        BT_LIST | BT_SET => {
            let elem_ty = *bytes.get(pos)? & 0x1F;
            if !(BT_BOOL..=BT_WSTRING).contains(&elem_ty) {
                return None;
            }
            let (count, n) = decode_leb128(bytes.get(pos + 1..)?)?;
            let mut cur = pos + 1 + n;
            let remaining = bytes.len().checked_sub(cur)?;
            if count > remaining as u64 {
                return None;
            }
            if matches!(elem_ty, BT_BOOL | BT_UINT8 | BT_INT8) {
                return cur.checked_add(count as usize).filter(|&end| end <= bytes.len());
            }
            for _ in 0..count {
                cur = skip_bond_value(bytes, cur, elem_ty, depth + 1)?;
            }
            Some(cur)
        }
        BT_MAP => {
            let key_ty = *bytes.get(pos)? & 0x1F;
            let val_ty = *bytes.get(pos + 1)? & 0x1F;
            if !(BT_BOOL..=BT_WSTRING).contains(&key_ty) || !(BT_BOOL..=BT_WSTRING).contains(&val_ty) {
                return None;
            }
            let (count, n) = decode_leb128(bytes.get(pos + 2..)?)?;
            let mut cur = pos + 2 + n;
            let remaining = bytes.len().checked_sub(cur)?;
            if count > (remaining / 2) as u64 {
                return None;
            }
            for _ in 0..count {
                cur = skip_bond_value(bytes, cur, key_ty, depth + 1)?;
                cur = skip_bond_value(bytes, cur, val_ty, depth + 1)?;
            }
            Some(cur)
        }
        _ => None,
    }
}

fn skip_bond_struct_body(bytes: &[u8], mut pos: usize, depth: usize) -> Option<usize> {
    if depth > MAX_BOND_DEPTH {
        return None;
    }
    loop {
        let tag = *bytes.get(pos)?;
        pos += 1;
        let ty = tag & 0x1F;
        if ty == BT_STOP {
            return Some(pos);
        }
        if ty == BT_STOP_BASE {
            continue;
        }
        match tag >> 5 {
            0..=5 => {}
            6 => {
                bytes.get(pos)?;
                pos += 1;
            }
            7 => {
                bytes.get(pos..pos + 2)?;
                pos += 2;
            }
            _ => return None,
        }
        pos = skip_bond_value(bytes, pos, ty, depth)?;
    }
}

struct OuterEnvelope<'a> {
    unix_secs: u64,
    inner: &'a [u8],
    tail: &'a [u8],
}

fn parse_outer(data: &[u8]) -> Option<OuterEnvelope<'_>> {
    if !data.starts_with(&HEAD) {
        return None;
    }
    let (unix_secs, ts_len) = decode_leb128(&data[HEAD.len()..])?;
    let mid_at = HEAD.len() + ts_len;
    if !data.get(mid_at..)?.starts_with(&MID) {
        return None;
    }
    let len_at = mid_at + MID.len();
    let (inner_len, len_bytes) = decode_leb128(data.get(len_at..)?)?;
    let inner_len = usize::try_from(inner_len).ok()?;
    let inner_start = len_at + len_bytes;
    let inner_end = inner_start.checked_add(inner_len)?;
    let inner = data.get(inner_start..inner_end)?;
    let tail = data.get(inner_end..)?;
    // Close the 3 nested outer structs (data container, value record, root).
    let p = skip_bond_struct_body(tail, 0, 0)?;
    let p = skip_bond_struct_body(tail, p, 0)?;
    let p = skip_bond_struct_body(tail, p, 0)?;
    if p != tail.len() {
        return None;
    }
    Some(OuterEnvelope { unix_secs, inner, tail })
}

struct RawField<'a> {
    id: u16,
    raw: &'a [u8],
}

struct ParsedState<'a> {
    on: bool,
    is_supported: bool,
    extra_fields: Vec<RawField<'a>>,
    derived_tail: &'a [u8],
}

fn parse_inner(inner: &[u8]) -> Option<ParsedState<'_>> {
    if !inner.starts_with(&BOND_HEADER) {
        return None;
    }
    let mut pos = BOND_HEADER.len();
    // Default ActiveState is Off (1); default isSupported is true.
    let mut on = false;
    let mut is_supported = true;
    let mut extra_fields = Vec::new();
    let mut derived_tail: &[u8] = &[];

    loop {
        let field_start = pos;
        let tag = *inner.get(pos)?;
        pos += 1;
        let ty = tag & 0x1F;
        if ty == BT_STOP {
            if pos != inner.len() {
                return None;
            }
            break;
        }
        if ty == BT_STOP_BASE {
            // Derived struct (e.g. BlueLightReductionStatePerDevice); validate and preserve verbatim.
            let end = skip_bond_struct_body(inner, pos, 0)?;
            if end != inner.len() {
                return None;
            }
            derived_tail = &inner[field_start..end];
            break;
        }
        let id = match tag >> 5 {
            n @ 0..=5 => u16::from(n),
            6 => {
                let b = *inner.get(pos)?;
                pos += 1;
                u16::from(b)
            }
            7 => {
                let lo = *inner.get(pos)?;
                let hi = *inner.get(pos + 1)?;
                pos += 2;
                u16::from_le_bytes([lo, hi])
            }
            _ => return None,
        };
        let val_start = pos;
        let val_end = skip_bond_value(inner, val_start, ty, 0)?;
        pos = val_end;

        match id {
            FIELD_STATE => {
                if ty != BT_INT32 {
                    return None;
                }
                let (raw, _) = decode_leb128(&inner[val_start..val_end])?;
                match decode_zigzag32(raw)? {
                    STATE_ON => on = true,
                    STATE_OFF => on = false,
                    _ => return None,
                }
            }
            FIELD_SOURCE => {
                if ty != BT_INT32 {
                    return None;
                }
                let (raw, _) = decode_leb128(&inner[val_start..val_end])?;
                decode_zigzag32(raw)?;
            }
            FIELD_TIMESTAMP_UTC => {
                if ty != BT_UINT64 {
                    return None;
                }
                decode_leb128(&inner[val_start..val_end])?;
            }
            FIELD_IS_SUPPORTED => {
                if ty != BT_BOOL {
                    return None;
                }
                match inner[val_start] {
                    0 => is_supported = false,
                    1 => is_supported = true,
                    _ => return None,
                }
                extra_fields.push(RawField { id, raw: &inner[field_start..val_end] });
            }
            _ => {
                extra_fields.push(RawField { id, raw: &inner[field_start..val_end] });
            }
        }
    }

    Some(ParsedState { on, is_supported, extra_fields, derived_tail })
}

fn wrap_outer(unix_secs: u64, inner: &[u8], tail: &[u8]) -> Vec<u8> {
    let mut b = HEAD.to_vec();
    b.extend(leb128(unix_secs));
    b.extend(MID);
    b.extend(leb128(inner.len() as u64));
    b.extend_from_slice(inner);
    b.extend_from_slice(tail);
    b
}

/// Whether the blob says night light is on; None for a format we don't know
/// or when Windows reports night light is unsupported.
pub fn is_on(data: &[u8]) -> Option<bool> {
    if data == NEVER_USED {
        return Some(false);
    }
    let env = parse_outer(data)?;
    let state = parse_inner(env.inner)?;
    state.is_supported.then_some(state.on)
}

/// A fresh state blob saying `on` (from `Source::User`), stamped `unix_secs`
/// (and `filetime` inside).
pub fn blob(on: bool, unix_secs: u64, filetime: u64) -> Vec<u8> {
    let mut inner = BOND_HEADER.to_vec();
    if on {
        inner.extend(FIELD_STATE_ON_BYTES);
    }
    inner.extend(FIELD_SOURCE_USER_BYTES);
    inner.extend(FIELD_TIMESTAMP_TAG);
    inner.extend(leb128(filetime));
    inner.push(BT_STOP);
    wrap_outer(unix_secs, &inner, &[BT_STOP, BT_STOP, BT_STOP])
}

/// Patches an existing CloudStore night light blob to `on` (`Source::User`)
/// while preserving any unknown/extra Bond fields, derived-struct tail, and
/// outer envelope tail. Returns `None` if `old` isn't a recognized blob.
pub fn patch_blob(old: &[u8], on: bool, unix_secs: u64, filetime: u64) -> Option<Vec<u8>> {
    if old == NEVER_USED {
        return Some(blob(on, unix_secs, filetime));
    }
    let env = parse_outer(old)?;
    let state = parse_inner(env.inner)?;
    if !state.is_supported {
        return None;
    }

    let mut inner = BOND_HEADER.to_vec();
    if on {
        inner.extend(FIELD_STATE_ON_BYTES);
    }
    for f in state.extra_fields.iter().filter(|f| f.id > FIELD_STATE && f.id < FIELD_SOURCE) {
        inner.extend_from_slice(f.raw);
    }
    inner.extend(FIELD_SOURCE_USER_BYTES);
    for f in state.extra_fields.iter().filter(|f| f.id > FIELD_SOURCE && f.id < FIELD_TIMESTAMP_UTC) {
        inner.extend_from_slice(f.raw);
    }
    inner.extend(FIELD_TIMESTAMP_TAG);
    inner.extend(leb128(filetime));
    for f in state.extra_fields.iter().filter(|f| f.id > FIELD_TIMESTAMP_UTC) {
        inner.extend_from_slice(f.raw);
    }
    if state.derived_tail.is_empty() {
        inner.push(BT_STOP);
    } else {
        inner.extend_from_slice(state.derived_tail);
    }
    Some(wrap_outer(unix_secs, &inner, env.tail))
}

/// The second a state blob was written in.
fn stamp(data: &[u8]) -> Option<u64> {
    parse_outer(data).map(|e| e.unix_secs)
}

/// How long to wait so that a change made `now` is in a later second than the
/// `last` one: Windows takes only newer ones, and counts in seconds. A `last`
/// from the future (the clock was set back) isn't waited for.
fn pause(now: Duration, last: u64) -> Duration {
    if now.as_secs() == last { Duration::from_secs(last + 1) - now } else { Duration::ZERO }
}

/// Ensures the outer CloudStore timestamp strictly increases even if `last`
/// was written in the future, without shifting the inner `timestampUTC`.
fn next_stamp(now_secs: u64, last: Option<u64>) -> u64 {
    match last {
        Some(prev) if now_secs <= prev => prev.saturating_add(1),
        _ => now_secs,
    }
}

fn current_filetime() -> u64 {
    let ft = unsafe { windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime() };
    (u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime)
}

fn filetime_to_unix_secs(filetime: u64) -> u64 {
    filetime.saturating_sub(FILETIME_UNIX_EPOCH_TICKS) / 10_000_000
}

/// The current state; None when the value is missing or unfamiliar.
pub fn read() -> Option<bool> {
    is_on(&stored()?)
}

fn stored() -> Option<Vec<u8>> {
    use windows::Win32::Foundation::ERROR_MORE_DATA;
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_BINARY, RegGetValueW};
    let mut buf = vec![0u8; 256];
    let mut len = buf.len() as u32;
    let r = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, KEY, windows::core::w!("Data"), RRF_RT_REG_BINARY, None, Some(buf.as_mut_ptr().cast()), Some(&mut len))
    };
    if r == ERROR_MORE_DATA {
        let needed = len as usize;
        if needed > MAX_STORED_BYTES {
            return None;
        }
        buf.resize(needed, 0);
        let r2 = unsafe {
            RegGetValueW(HKEY_CURRENT_USER, KEY, windows::core::w!("Data"), RRF_RT_REG_BINARY, None, Some(buf.as_mut_ptr().cast()), Some(&mut len))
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

/// Turns night light on or off. Refuses when the stored value isn't one
/// this code understands, so an unknown format is never overwritten.
pub fn set(on: bool) -> Result<(), String> {
    let Some(old) = stored().filter(|b| is_on(b).is_some()) else {
        return Err(k!("Night light can't be changed on this Windows build").into());
    };
    let last = stamp(&old);
    if let Some(last) = last {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_err(|e| e.to_string())?;
        let wait = pause(now, last);
        if !wait.is_zero() {
            std::thread::sleep(wait);
        }
    }
    // Use Windows' exact FILETIME so BlueLightReductionManager never rejects
    // `timestampUTC` as being in the future when a schedule is enabled.
    let filetime = current_filetime();
    let unix_secs = next_stamp(filetime_to_unix_secs(filetime), last);
    let data = patch_blob(&old, on, unix_secs, filetime)
        .ok_or_else(|| k!("Night light can't be changed on this Windows build").to_string())?;
    super::registry::write_bytes(KEY, windows::core::w!("Data"), &data)?;
    // Windows' own CloudStore sends this "store changed" ping when it saves;
    // without it Windows notices a direct write only later.
    super::system::publish_wnf(CLOUDSTORE_CHANGED, &[])
}

/// The empty notification Windows.CloudStore.dll publishes after a save.
const CLOUDSTORE_CHANGED: u64 = 0x1282_0D3A_A3BC_0875;

#[cfg(test)]
mod tests {
    use super::*;

    /// Helper to build a scheduled blob (Source::Schedule = 0 omitted, so length byte is 0x12 ON / 0x10 OFF).
    fn scheduled_blob(on: bool, unix_secs: u64, filetime: u64) -> Vec<u8> {
        let mut inner = BOND_HEADER.to_vec();
        if on {
            inner.extend(FIELD_STATE_ON_BYTES);
        }
        inner.extend(FIELD_TIMESTAMP_TAG);
        inner.extend(leb128(filetime));
        inner.push(BT_STOP);
        wrap_outer(unix_secs, &inner, &[BT_STOP, BT_STOP, BT_STOP])
    }

    #[test]
    fn timestamps_are_unsigned_leb128() {
        assert_eq!(leb128(1_752_830_477), [0x8D, 0xA4, 0xE8, 0xC3, 0x06]);
        assert_eq!(leb128(5), [0x05]);
        assert_eq!(leb128(300), [0xAC, 0x02]);
        assert_eq!(decode_leb128(&leb128(u64::MAX)), Some((u64::MAX, 10)));
        assert_eq!(decode_leb128(&[0x80; 10]), None);
        assert_eq!(decode_leb128(&[0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x02]), None);
    }

    #[test]
    fn two_changes_are_never_in_the_same_second() {
        let ts = 1_752_830_477;
        assert_eq!(stamp(&blob(true, ts, 1)), Some(ts));
        assert_eq!(is_on(&blob(true, ts, 1)), Some(true));
        assert_eq!(is_on(&blob(false, ts, 1)), Some(false));
        assert_eq!(stamp(&[1, 2, 3]), None);
        assert_eq!(stamp(&NEVER_USED), None);
        let at = |ms| Duration::from_secs(ts) + Duration::from_millis(ms);
        assert_eq!(pause(at(300), ts), Duration::from_millis(700));
        assert_eq!(pause(at(1000), ts), Duration::ZERO);
        assert_eq!(pause(at(0), ts + 60), Duration::ZERO);
        // Monotonic outer stamp advances even when `last` was in the future.
        assert_eq!(next_stamp(ts, Some(ts)), ts + 1);
        assert_eq!(next_stamp(ts, Some(ts + 60)), ts + 61);
        assert_eq!(next_stamp(ts + 5, Some(ts)), ts + 5);
        assert_eq!(next_stamp(ts, None), ts);
    }

    #[test]
    fn the_never_used_value_reads_as_off_and_patches_cleanly() {
        assert_eq!(is_on(&NEVER_USED), Some(false));
        assert_eq!(is_on(&[1, 2, 3]), None);
        let patched = patch_blob(&NEVER_USED, true, 1_798_049_036, 134_425_226_360_000_000).unwrap();
        assert_eq!(is_on(&patched), Some(true));
        assert_eq!(patched, blob(true, 1_798_049_036, 134_425_226_360_000_000));
    }

    #[test]
    fn unscheduled_manual_on_and_off_match_windows_wire_format() {
        let (ts, ft) = (1_752_830_477, 133_960_000_000_000_000);
        let on = blob(true, ts, ft);
        let off = blob(false, ts, ft);
        assert_eq!(is_on(&on), Some(true));
        assert_eq!(is_on(&off), Some(false));
        assert_eq!(&off[..10], [0x43, 0x42, 0x01, 0x00, 0x0A, 0x02, 0x01, 0x00, 0x2A, 0x06]);
        assert_eq!(&off[10..15], leb128(ts).as_slice());
        assert_eq!(&off[15..23], [0x2A, 0x2B, 0x0E, 0x13, 0x43, 0x42, 0x01, 0x00]);
        assert_eq!((on[18], &on[23..25]), (0x15, &[0x10, 0x00][..]));
        let mut stripped = on.clone();
        stripped.drain(23..25);
        stripped[18] = 0x13;
        assert_eq!(stripped, off);
        assert!(off.ends_with(&[0x00, 0x00, 0x00, 0x00]));
    }

    #[test]
    fn scheduled_on_and_off_blobs_parse_and_toggle_with_user_source() {
        // 2026+ 9-byte LEB128 FILETIME (2026-12-23T21:03:56+03:00).
        let (ts, ft) = (1_798_049_036, 134_425_226_361_234_567);
        assert_eq!(leb128(ft).len(), 9);

        let sched_on = scheduled_blob(true, ts, ft);
        let sched_off = scheduled_blob(false, ts, ft);
        // Inner payload lengths without Source::User (3B) are 0x12 (18) and 0x10 (16).
        assert_eq!(sched_on[18], 0x12);
        assert_eq!(sched_off[18], 0x10);
        assert_eq!(is_on(&sched_on), Some(true));
        assert_eq!(is_on(&sched_off), Some(false));

        // Toggling a scheduled blob emits Source::User (D0 0A 02) and updates the length byte.
        let manual_off = patch_blob(&sched_on, false, ts + 1, ft + 10_000_000).unwrap();
        assert_eq!(manual_off[18], 0x13);
        assert_eq!(is_on(&manual_off), Some(false));
        assert_eq!(manual_off, blob(false, ts + 1, ft + 10_000_000));

        let manual_on = patch_blob(&sched_off, true, ts + 2, ft + 20_000_000).unwrap();
        assert_eq!(manual_on[18], 0x15);
        assert_eq!(is_on(&manual_on), Some(true));
        assert_eq!(manual_on, blob(true, ts + 2, ft + 20_000_000));
    }

    #[test]
    fn real_win11_26h2_captured_blobs_parse_accurately() {
        // Captured live from SettingsHandlers_Display.dll on Windows 11 26H2 (2026-12-23):
        let win_on: [u8; 43] = [
            0x43, 0x42, 0x01, 0x00, 0x0A, 0x02, 0x01, 0x00, 0x2A, 0x06,
            0x8C, 0x9A, 0xB0, 0xD9, 0x06, 0x2A, 0x2B, 0x0E, 0x15,
            0x43, 0x42, 0x01, 0x00, 0x10, 0x00, 0xD0, 0x0A, 0x02, 0xC6, 0x14,
            0x9D, 0x8C, 0x88, 0xD2, 0xFF, 0xE0, 0xE4, 0xEE, 0x01,
            0x00, 0x00, 0x00, 0x00,
        ];
        let win_off: [u8; 41] = [
            0x43, 0x42, 0x01, 0x00, 0x0A, 0x02, 0x01, 0x00, 0x2A, 0x06,
            0xE3, 0x83, 0xB1, 0xD9, 0x06, 0x2A, 0x2B, 0x0E, 0x13,
            0x43, 0x42, 0x01, 0x00, 0xD0, 0x0A, 0x02, 0xC6, 0x14,
            0xCE, 0xC8, 0x9F, 0xC8, 0xF7, 0xE4, 0xE4, 0xEE, 0x01,
            0x00, 0x00, 0x00, 0x00,
        ];
        // Real PerDevice blob with BT_STOP_BASE (0x01) before BT_STOP (0x00), scheduled OFF:
        let win_perdevice_off: [u8; 39] = [
            0x43, 0x42, 0x01, 0x00, 0x0A, 0x02, 0x01, 0x00, 0x2A, 0x06,
            0xB2, 0xF5, 0x8D, 0xD9, 0x06, 0x2A, 0x2B, 0x0E, 0x11,
            0x43, 0x42, 0x01, 0x00, 0xC6, 0x14,
            0xDB, 0xD5, 0xE9, 0xC9, 0xB4, 0xBD, 0xE3, 0xEE, 0x01,
            0x01, 0x00, 0x00, 0x00, 0x00,
        ];
        assert_eq!(is_on(&win_on), Some(true));
        assert_eq!(stamp(&win_on), Some(1_798_049_036));
        assert_eq!(is_on(&win_off), Some(false));
        assert_eq!(is_on(&win_perdevice_off), Some(false));

        // Patching a PerDevice blob preserves BT_STOP_BASE (0x01) and adjusts length byte.
        let patched_pd = patch_blob(&win_perdevice_off, true, 1_798_050_000, 134_425_226_361_234_567).unwrap();
        assert_eq!(is_on(&patched_pd), Some(true));
        assert_eq!(patched_pd[18], 0x16); // 0x15 + 1 byte for BT_STOP_BASE
        assert!(patched_pd.ends_with(&[0x01, 0x00, 0x00, 0x00, 0x00]));
    }

    #[test]
    fn preserves_unknown_extra_fields_and_handles_explicit_off_and_unsupported() {
        let (ts, ft) = (1_798_060_000, 134_425_350_000_000_000);
        // Inner with explicit state=Off (10 02), unknown field 5 (BT_UINT8: A3 7F),
        // isSupported=true (C2 1E 01), and unknown field 40 (BT_STRING: C9 28 02 b"hi").
        let mut inner = BOND_HEADER.to_vec();
        inner.extend([0x10, 0x02]); // field 0 = ActiveState::Off (zigzag(1) = 2)
        inner.extend([0xA3, 0x7F]); // field 5 (BT_UINT8) = 0x7F
        inner.extend(FIELD_TIMESTAMP_TAG);
        inner.extend(leb128(ft));
        inner.extend([0xC2, 0x1E, 0x01]); // field 30 isSupported = true
        inner.extend([0xC9, 0x28, 0x02, b'h', b'i']); // field 40 string "hi"
        inner.push(BT_STOP);
        let original = wrap_outer(ts, &inner, &[BT_STOP, BT_STOP, BT_STOP]);

        assert_eq!(is_on(&original), Some(false));
        let toggled = patch_blob(&original, true, ts + 1, ft + 10_000_000).unwrap();
        assert_eq!(is_on(&toggled), Some(true));
        // Both unknown fields and explicit isSupported=true are preserved in field-ID order.
        let env = parse_outer(&toggled).unwrap();
        assert!(env.inner.windows(2).any(|w| w == [0xA3, 0x7F]));
        assert!(env.inner.windows(3).any(|w| w == [0xC2, 0x1E, 0x01]));
        assert!(env.inner.windows(5).any(|w| w == [0xC9, 0x28, 0x02, b'h', b'i']));

        // isSupported = false (C2 1E 00) reports None and refuses patching.
        let mut unsup_inner = BOND_HEADER.to_vec();
        unsup_inner.extend(FIELD_TIMESTAMP_TAG);
        unsup_inner.extend(leb128(ft));
        unsup_inner.extend([0xC2, 0x1E, 0x00, BT_STOP]);
        let unsup = wrap_outer(ts, &unsup_inner, &[BT_STOP, BT_STOP, BT_STOP]);
        assert_eq!(is_on(&unsup), None);
        assert_eq!(patch_blob(&unsup, true, ts + 1, ft), None);
    }

    #[test]
    fn rejects_corrupt_truncated_or_unknown_enum_blobs() {
        let (ts, ft) = (1_798_060_000, 134_425_350_000_000_000);
        let valid = blob(true, ts, ft);
        // Truncated
        assert_eq!(is_on(&valid[..valid.len() - 1]), None);
        // Trailing garbage
        let mut extra = valid.clone();
        extra.push(0x00);
        assert_eq!(is_on(&extra), None);
        // Wrong length byte (mismatch)
        let mut bad_len = valid.clone();
        bad_len[18] += 1;
        assert_eq!(is_on(&bad_len), None);
        // Invalid ActiveState enum (zigzag(2) = 4)
        let mut bad_enum = valid.clone();
        bad_enum[24] = 0x04;
        assert_eq!(is_on(&bad_enum), None);
        // 10-byte far-future FILETIME still parses cleanly
        let far_ft = (1u64 << 63) + 12345;
        assert_eq!(leb128(far_ft).len(), 10);
        let far = blob(true, ts, far_ft);
        assert_eq!(is_on(&far), Some(true));
        assert_eq!(stamp(&far), Some(ts));
    }

    #[test]
    fn filetime_conversion_matches_unix_epoch() {
        let ft = FILETIME_UNIX_EPOCH_TICKS + 1_798_049_036 * 10_000_000 + 9_999_999;
        assert_eq!(filetime_to_unix_secs(ft), 1_798_049_036);
        assert_eq!(filetime_to_unix_secs(0), 0);
        assert!(current_filetime() > FILETIME_UNIX_EPOCH_TICKS);
    }

    #[test]
    #[ignore]
    fn live_windows_nightlight_round_trip() {
        const SETTINGS_KEY: windows::core::PCWSTR = windows::core::w!(
            r"Software\Microsoft\Windows\CurrentVersion\CloudStore\Store\DefaultAccount\Current\default$windows.data.bluelightreduction.settings\windows.data.bluelightreduction.settings"
        );
        fn read_key(key: windows::core::PCWSTR) -> Option<Vec<u8>> {
            use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_BINARY, RegGetValueW};
            let mut buf = vec![0u8; 512];
            let mut len = buf.len() as u32;
            let r = unsafe {
                RegGetValueW(HKEY_CURRENT_USER, key, windows::core::w!("Data"), RRF_RT_REG_BINARY, None, Some(buf.as_mut_ptr().cast()), Some(&mut len))
            };
            r.is_ok().then(|| {
                buf.truncate(len as usize);
                buf
            })
        }

        struct Restore {
            was_on: bool,
            orig_bytes: Vec<u8>,
        }
        impl Drop for Restore {
            fn drop(&mut self) {
                // Restore cleanly with a newer monotonic timestamp so CloudStore sees the restored state.
                let last = stored().and_then(|b| stamp(&b));
                let ft = current_filetime();
                let ts = next_stamp(filetime_to_unix_secs(ft), last);
                if let Some(restored) = patch_blob(&self.orig_bytes, self.was_on, ts, ft) {
                    let _ = super::super::registry::write_bytes(KEY, windows::core::w!("Data"), &restored);
                    let _ = super::super::system::publish_wnf(CLOUDSTORE_CHANGED, &[]);
                }
            }
        }

        let orig_bytes = stored().expect("nightlight state key must exist");
        let was_on = is_on(&orig_bytes).expect("nightlight state must be recognized");
        let orig_settings = read_key(SETTINGS_KEY);
        let _guard = Restore { was_on, orig_bytes: orig_bytes.clone() };

        // 1. Toggle opposite -> verify read() updates -> toggle back -> verify read() matches.
        set(!was_on).expect("toggle opposite");
        assert_eq!(read(), Some(!was_on));
        set(was_on).expect("toggle back");
        assert_eq!(read(), Some(was_on));

        // 2. Simulate a scheduled blob (0x12 ON / 0x10 OFF, Source::Schedule omitted) and verify
        //    both read() and set() handle it cleanly without touching settings.
        let last = stored().and_then(|b| stamp(&b));
        let ft = current_filetime();
        let ts = next_stamp(filetime_to_unix_secs(ft), last);
        let sched = scheduled_blob(was_on, ts, ft);
        super::super::registry::write_bytes(KEY, windows::core::w!("Data"), &sched).expect("write scheduled test blob");
        assert_eq!(read(), Some(was_on));
        set(!was_on).expect("toggle from scheduled blob");
        assert_eq!(read(), Some(!was_on));

        // 3. Settings blob (user schedule + color temperature) must be completely untouched.
        assert_eq!(read_key(SETTINGS_KEY), orig_settings);
    }
}
