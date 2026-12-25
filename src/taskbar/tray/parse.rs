//! What `Shell_NotifyIcon` sends the taskbar, as it arrives in
//! `WM_COPYDATA`: a signature, the operation, then a `NOTIFYICONDATAW` in
//! its 32-bit layout (handles are 32 bits wide whatever the app's bitness).

pub const TRAY_SIGNATURE: u32 = 0x3475_3423;

pub const NIM_ADD: u32 = 0;
pub const NIM_MODIFY: u32 = 1;
pub const NIM_DELETE: u32 = 2;
pub const NIM_SETFOCUS: u32 = 3;
pub const NIM_SETVERSION: u32 = 4;

pub const NIF_MESSAGE: u32 = 0x1;
pub const NIF_ICON: u32 = 0x2;
pub const NIF_TIP: u32 = 0x4;
pub const NIF_STATE: u32 = 0x8;
pub const NIF_GUID: u32 = 0x20;

pub const NIS_HIDDEN: u32 = 0x1;

/// One `Shell_NotifyIcon` call.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TrayMsg {
    pub op: u32,
    pub flags: u32,
    pub hwnd: u32,
    pub uid: u32,
    pub callback: u32,
    pub icon: u32,
    pub tip: String,
    pub state: u32,
    pub state_mask: u32,
    pub version: u32,
    pub guid: Option<u128>,
}

/// Which icon a message is about: its GUID when it has one, else its
/// window and id.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TrayId {
    Guid(u128),
    Window(u32, u32),
}

impl TrayMsg {
    pub fn id(&self) -> TrayId {
        match self.guid {
            Some(g) => TrayId::Guid(g),
            None => TrayId::Window(self.hwnd, self.uid),
        }
    }
}

/// Parses a `dwData == 1` payload; `None` when it is too short or not
/// signed as one.
pub fn parse_tray(bytes: &[u8]) -> Option<TrayMsg> {
    if bytes.len() < HEADER + OFF_TIP || u32_at(bytes, 0)? != TRAY_SIGNATURE {
        return None;
    }
    let op = u32_at(bytes, 4)?;
    let block = &bytes[HEADER..];
    // Only what both the app's size and the payload cover.
    let size = (u32_at(block, 0)? as usize).min(block.len());
    let nid = &block[..size];
    let field = |off: usize| u32_at(nid, off).unwrap_or(0);
    let flags = field(OFF_FLAGS);
    let guid = if flags & NIF_GUID != 0 { u128_at(nid, OFF_GUID) } else { None };
    Some(TrayMsg {
        op,
        flags,
        hwnd: field(OFF_HWND),
        uid: field(OFF_UID),
        callback: field(OFF_CALLBACK),
        icon: field(OFF_ICON),
        tip: text_at(nid, OFF_TIP, TIP_CHARS),
        state: field(OFF_STATE),
        state_mask: field(OFF_STATE_MASK),
        version: field(OFF_VERSION),
        guid,
    })
}

/// Parses a `dwData == 3` payload (an app asking where its icon is):
/// (what it asks for, which icon).
pub fn parse_icon_query(bytes: &[u8]) -> Option<(u32, TrayId)> {
    // [magic][message][size][padding][window][id][GUID]
    let msg = u32_at(bytes, 4)?;
    let (hwnd, uid) = (u32_at(bytes, 16)?, u32_at(bytes, 20)?);
    let id = match u128_at(bytes, 24) {
        Some(g) if g != 0 => TrayId::Guid(g),
        _ => TrayId::Window(hwnd, uid),
    };
    Some((msg, id))
}

/// The payload `parse_icon_query` reads, asking `what` of one window's icon.
pub fn icon_query(what: u32, hwnd: u32, uid: u32) -> Vec<u8> {
    // The size is NOTIFYICONIDENTIFIER's in 32-bit form; no GUID.
    let head = [TRAY_SIGNATURE, what, 32, 0, hwnd, uid, 0, 0, 0, 0];
    head.iter().flat_map(|v| v.to_le_bytes()).collect()
}

/// The payload `parse_icon_query` reads, asking `what` of a GUID-identified icon.
pub fn icon_query_guid(what: u32, guid: u128) -> Vec<u8> {
    let mut out = Vec::with_capacity(40);
    for v in [TRAY_SIGNATURE, what, 32, 0, 0, 0] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&guid.to_le_bytes());
    out
}

/// `[signature][op]` before the icon data.
const HEADER: usize = 8;
const OFF_HWND: usize = 4;
const OFF_UID: usize = 8;
const OFF_FLAGS: usize = 12;
const OFF_CALLBACK: usize = 16;
const OFF_ICON: usize = 20;
const OFF_TIP: usize = 24;
const TIP_CHARS: usize = 128;
const OFF_STATE: usize = 280;
const OFF_STATE_MASK: usize = 284;
const OFF_VERSION: usize = 800;
const OFF_GUID: usize = 936;

fn u32_at(b: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(off..off + 4)?.try_into().ok()?))
}

fn u128_at(b: &[u8], off: usize) -> Option<u128> {
    Some(u128::from_le_bytes(b.get(off..off + 16)?.try_into().ok()?))
}

/// UTF-16 text of at most `max` characters, up to its terminator or the
/// end of `b`.
fn text_at(b: &[u8], off: usize, max: usize) -> String {
    let units: Vec<u16> = b
        .get(off..)
        .unwrap_or_default()
        .chunks_exact(2)
        .take(max)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|&u| u != 0)
        .collect();
    String::from_utf16_lossy(&units)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A payload as `Shell_NotifyIcon` sends it, cut to `8 + cb_size`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn nid(
        op: u32,
        cb_size: u32,
        flags: u32,
        hwnd: u32,
        uid: u32,
        cb: u32,
        icon: u32,
        tip: &str,
        state: u32,
        mask: u32,
        version: u32,
        guid: Option<u128>,
    ) -> Vec<u8> {
        let mut b = vec![0u8; 8 + 956];
        let put = |b: &mut Vec<u8>, off: usize, v: u32| b[8 + off..8 + off + 4].copy_from_slice(&v.to_le_bytes());
        b[0..4].copy_from_slice(&TRAY_SIGNATURE.to_le_bytes());
        b[4..8].copy_from_slice(&op.to_le_bytes());
        put(&mut b, 0, cb_size);
        put(&mut b, 4, hwnd);
        put(&mut b, 8, uid);
        put(&mut b, 12, flags | if guid.is_some() { NIF_GUID } else { 0 });
        put(&mut b, 16, cb);
        put(&mut b, 20, icon);
        for (i, u) in tip.encode_utf16().take(127).enumerate() {
            b[8 + 24 + i * 2..8 + 26 + i * 2].copy_from_slice(&u.to_le_bytes());
        }
        put(&mut b, 280, state);
        put(&mut b, 284, mask);
        put(&mut b, 800, version);
        if let Some(g) = guid {
            b[8 + 936..8 + 952].copy_from_slice(&g.to_le_bytes());
        }
        b.truncate(8 + cb_size as usize);
        b
    }

    #[test]
    fn an_icon_query_reads_back() {
        let q = icon_query(2, 0xFFFF_0001, 7);
        assert_eq!((q.len(), parse_icon_query(&q)), (40, Some((2, TrayId::Window(0xFFFF_0001, 7)))));
        let qg = icon_query_guid(2, 0x0123_4567_89AB_CDEF_FEDC_BA98_7654_3210);
        assert_eq!((qg.len(), parse_icon_query(&qg)), (40, Some((2, TrayId::Guid(0x0123_4567_89AB_CDEF_FEDC_BA98_7654_3210)))));
    }

    #[test]
    fn parse_reads_an_add_with_tip_icon_and_callback() {
        let m = parse_tray(&nid(0, 956, 1 | 2 | 4, 0x1234, 7, 0x8001, 0x99, "Hi", 0, 0, 0, None)).unwrap();
        assert_eq!((m.op, m.hwnd, m.uid, m.callback, m.icon, m.tip.as_str(), m.guid), (0, 0x1234, 7, 0x8001, 0x99, "Hi", None));
    }

    #[test]
    fn parse_accepts_v1_sized_data() {
        let m = parse_tray(&nid(0, 152, 4, 1, 2, 0, 0, "Old app tip", 1, 1, 4, Some(5))).unwrap();
        assert_eq!((m.tip.as_str(), m.state, m.version, m.guid), ("Old app tip", 0, 0, None));
    }

    #[test]
    fn parse_rejects_a_wrong_signature() {
        let mut b = nid(0, 956, 0, 1, 1, 0, 0, "", 0, 0, 0, None);
        b[0] = 0;
        assert!(parse_tray(&b).is_none());
    }

    #[test]
    fn parse_rejects_a_payload_too_short_for_the_icon() {
        let b = nid(0, 956, 0, 1, 1, 0, 0, "", 0, 0, 0, None);
        assert!(parse_tray(&b[..8 + 23]).is_none());
        assert!(parse_tray(&b[..8 + 24]).is_some());
    }

    #[test]
    fn parse_reads_a_guid_only_under_its_flag() {
        let m = parse_tray(&nid(1, 956, 0, 1, 1, 0, 0, "", 0, 0, 0, Some(0xABCD))).unwrap();
        assert_eq!((m.guid, m.id()), (Some(0xABCD), TrayId::Guid(0xABCD)));
        let mut b = nid(1, 956, 0, 1, 1, 0, 0, "", 0, 0, 0, Some(0xABCD));
        b[8 + 12] &= !(NIF_GUID as u8);
        assert_eq!(parse_tray(&b).unwrap().id(), TrayId::Window(1, 1));
    }

    fn query(msg: u32, hwnd: u32, uid: u32, guid: u128) -> Vec<u8> {
        let mut b = Vec::new();
        // As Windows 11 sends it: 4 bytes of padding before the window.
        for v in [TRAY_SIGNATURE, msg, 32, 0, hwnd, uid] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        b.extend_from_slice(&guid.to_le_bytes());
        b
    }

    #[test]
    fn icon_query_reads_message_and_identity() {
        assert_eq!(parse_icon_query(&query(2, 5, 6, 0)), Some((2, TrayId::Window(5, 6))));
        assert_eq!(parse_icon_query(&query(1, 5, 6, 9)), Some((1, TrayId::Guid(9))));
        assert_eq!(parse_icon_query(&query(1, 5, 6, 9)[..20]), None);
    }
}
