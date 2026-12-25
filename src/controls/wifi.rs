//! The Wi-Fi network list shown inside the island, through Windows' native
//! Wi-Fi API: scan, join a network Windows has a saved profile for, disconnect.
//! The first list may wait for the user: Windows asks them for permission.

use crate::i18n::trf;
use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, HANDLE};
use windows::Win32::NetworkManagement::WiFi::{
    DOT11_BSS_TYPE, WLAN_AVAILABLE_NETWORK, WLAN_AVAILABLE_NETWORK_CONNECTED, WLAN_AVAILABLE_NETWORK_HAS_PROFILE, WLAN_AVAILABLE_NETWORK_LIST,
    WLAN_CONNECTION_ATTRIBUTES, WLAN_CONNECTION_PARAMETERS, WLAN_INTERFACE_INFO_LIST, WLAN_INTERFACE_STATE, WLAN_INTF_OPCODE, WlanCloseHandle,
    WlanConnect, WlanDisconnect, WlanEnumInterfaces, WlanFreeMemory, WlanGetAvailableNetworkList, WlanOpenHandle, WlanQueryInterface, WlanScan,
    wlan_connection_mode_profile, wlan_interface_state_connected, wlan_intf_opcode_current_connection, wlan_intf_opcode_interface_state,
};
use windows::core::{GUID, PCWSTR};

/// One row. A secured and an open network with the same name are two rows,
/// so a look-alike open network can't stand in for a secured one.
#[derive(Clone, Debug, PartialEq)]
pub struct WifiNet {
    pub ssid: String,
    /// 0..=4, like Windows' signal icon.
    pub bars: u8,
    pub secure: bool,
    pub connected: bool,
}

/// Hidden networks dropped, one row per name and security (connected, else
/// strongest), connected first, then by signal, then by name.
pub fn tidy_networks(nets: Vec<WifiNet>) -> Vec<WifiNet> {
    let mut out: Vec<WifiNet> = Vec::new();
    for n in nets.into_iter().filter(|n| !n.ssid.is_empty()) {
        match out.iter_mut().find(|o| o.ssid == n.ssid && o.secure == n.secure) {
            Some(o) if (n.connected, n.bars) > (o.connected, o.bars) => *o = n,
            Some(_) => {}
            None => out.push(n),
        }
    }
    out.sort_by(|a, b| b.connected.cmp(&a.connected).then(b.bars.cmp(&a.bars)).then_with(|| a.ssid.to_lowercase().cmp(&b.ssid.to_lowercase())));
    out
}

/// Windows' 0..=100 signal quality as its four signal bars.
pub fn bars_of(quality: u32) -> u8 {
    match quality {
        0 => 0,
        1..=25 => 1,
        26..=50 => 2,
        51..=75 => 3,
        _ => 4,
    }
}

/// An SSID is up to 32 raw bytes; only `len` of them are the name.
pub fn ssid_text(len: u32, raw: &[u8; 32]) -> String {
    let n = usize::try_from(len).unwrap_or(usize::MAX).min(raw.len());
    String::from_utf8_lossy(&raw[..n]).into_owned()
}

/// The error `connect` gives when Windows has no saved password for it.
pub const NEEDS_PASSWORD: &str = k!("Needs a password: opening Windows' Wi-Fi list");
/// Windows hides nearby networks from apps while location is off.
pub const LOCATION_OFF: &str = k!("Turn on location for desktop apps to see networks");

const CLIENT_VERSION: u32 = 2;

/// A network as Windows lists it: the row, plus what joining it needs.
struct Seen {
    net: WifiNet,
    /// The saved profile's name, null-terminated.
    profile: Option<Vec<u16>>,
    bss: DOT11_BSS_TYPE,
}

fn seen_from(n: &WLAN_AVAILABLE_NETWORK) -> Seen {
    let name = &n.strProfileName;
    let len = name.iter().position(|c| *c == 0).unwrap_or(name.len());
    let profile = (n.dwFlags & WLAN_AVAILABLE_NETWORK_HAS_PROFILE != 0 && len > 0).then(|| {
        let mut v = name[..len].to_vec();
        v.push(0);
        v
    });
    Seen {
        net: WifiNet {
            ssid: ssid_text(n.dot11Ssid.uSSIDLength, &n.dot11Ssid.ucSSID),
            bars: bars_of(n.wlanSignalQuality),
            secure: n.bSecurityEnabled.as_bool(),
            connected: n.dwFlags & WLAN_AVAILABLE_NETWORK_CONNECTED != 0,
        },
        profile,
        bss: n.dot11BssType,
    }
}

pub struct Wifi {
    handle: HANDLE,
    iface: GUID,
}

// SAFETY: the handle stands for a connection to Windows' Wi-Fi service, whose
// functions may be called from any thread; nothing else in here changes.
unsafe impl Send for Wifi {}
unsafe impl Sync for Wifi {}

impl Drop for Wifi {
    fn drop(&mut self) {
        unsafe { WlanCloseHandle(self.handle, None) };
    }
}

impl Wifi {
    /// None when there's no Wi-Fi adapter.
    pub fn open() -> Option<Wifi> {
        let (mut version, mut handle) = (0u32, HANDLE::default());
        if unsafe { WlanOpenHandle(CLIENT_VERSION, None, &mut version, &mut handle) } != 0 {
            return None;
        }
        let mut w = Wifi { handle, iface: GUID::zeroed() };
        unsafe {
            let mut list: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
            if WlanEnumInterfaces(handle, None, &mut list) != 0 || list.is_null() {
                return None;
            }
            let first = ((*list).dwNumberOfItems > 0).then(|| (*list).InterfaceInfo[0].InterfaceGuid);
            WlanFreeMemory(list.cast());
            w.iface = first?;
        }
        Some(w)
    }

    /// Starts a scan; Windows fills in the results over the next few seconds.
    pub fn scan(&self) {
        unsafe { WlanScan(self.handle, &self.iface, None, None, None) };
    }

    fn seen(&self) -> Result<Vec<Seen>, String> {
        unsafe {
            let mut list: *mut WLAN_AVAILABLE_NETWORK_LIST = std::ptr::null_mut();
            let r = WlanGetAvailableNetworkList(self.handle, &self.iface, 0, None, &mut list);
            if r == ERROR_ACCESS_DENIED.0 {
                return Err(LOCATION_OFF.into());
            }
            if r != 0 || list.is_null() {
                return Err(k!("Windows couldn't list Wi-Fi networks").into());
            }
            let first = std::ptr::addr_of!((*list).Network).cast::<WLAN_AVAILABLE_NETWORK>();
            let items = std::slice::from_raw_parts(first, (*list).dwNumberOfItems as usize);
            let out = items.iter().map(seen_from).collect();
            WlanFreeMemory(list.cast());
            Ok(out)
        }
    }

    pub fn networks(&self) -> Result<Vec<WifiNet>, String> {
        Ok(tidy_networks(self.seen()?.into_iter().map(|s| s.net).collect()))
    }

    /// Joins the row's network through its saved profile only. The profile
    /// carries the network's security, so Windows won't join a look-alike
    /// with the same name. Without one the caller opens Windows' own list.
    pub fn connect(&self, want: &WifiNet) -> Result<(), String> {
        let seen = self.seen()?;
        let mut same = seen.iter().filter(|s| s.net.ssid == want.ssid && s.net.secure == want.secure).peekable();
        if same.peek().is_none() {
            return Err(trf("{} is out of range", &[&want.ssid]));
        }
        let Some((s, profile)) = same.find_map(|s| s.profile.as_ref().map(|p| (s, p))) else {
            return Err(NEEDS_PASSWORD.into());
        };
        let params = WLAN_CONNECTION_PARAMETERS {
            wlanConnectionMode: wlan_connection_mode_profile,
            strProfile: PCWSTR(profile.as_ptr()),
            pDot11Ssid: std::ptr::null_mut(),
            pDesiredBssidList: std::ptr::null_mut(),
            dot11BssType: s.bss,
            dwFlags: 0,
        };
        match unsafe { WlanConnect(self.handle, &self.iface, &params, None) } {
            0 => Ok(()),
            _ => Err(trf("Windows couldn't join {}", &[&want.ssid])),
        }
    }

    pub fn disconnect(&self) {
        unsafe { WlanDisconnect(self.handle, &self.iface, None) };
    }

    /// Whether the adapter is on a network now. Asked of the adapter itself,
    /// so it answers with Wi-Fi switched off (as "no") and with Location off,
    /// when Windows won't list networks. Unreadable counts as on none.
    pub fn joined(&self) -> bool {
        self.query(wlan_intf_opcode_interface_state, |p| unsafe { *p.cast::<WLAN_INTERFACE_STATE>() }) == Some(wlan_interface_state_connected)
    }

    /// The name of the network it is on; None when Windows won't say
    /// (Location off for apps) or it is on none.
    pub fn joined_name(&self) -> Option<String> {
        self.query(wlan_intf_opcode_current_connection, |p| {
            let ssid = unsafe { &(*p.cast::<WLAN_CONNECTION_ATTRIBUTES>()).wlanAssociationAttributes.dot11Ssid };
            ssid_text(ssid.uSSIDLength, &ssid.ucSSID)
        })
        .filter(|s| !s.is_empty())
    }

    /// One answer about the adapter, read by `read` before Windows' copy is freed.
    fn query<T>(&self, what: WLAN_INTF_OPCODE, read: impl FnOnce(*const core::ffi::c_void) -> T) -> Option<T> {
        let (mut size, mut data) = (0u32, std::ptr::null_mut());
        let r = unsafe { WlanQueryInterface(self.handle, &self.iface, what, None, &mut size, &mut data, None) };
        if r != 0 || data.is_null() {
            return None;
        }
        let out = read(data.cast_const());
        unsafe { WlanFreeMemory(data) };
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn net(ssid: &str, bars: u8, connected: bool) -> WifiNet {
        WifiNet { ssid: ssid.into(), bars, secure: true, connected }
    }

    #[test]
    fn signal_quality_maps_to_windows_four_bars() {
        assert_eq!(bars_of(0), 0);
        assert_eq!(bars_of(10), 1);
        assert_eq!(bars_of(50), 2);
        assert_eq!(bars_of(70), 3);
        assert_eq!(bars_of(100), 4);
    }

    #[test]
    fn ssid_reads_only_its_length_and_never_past_32_bytes() {
        let mut raw = [b'x'; 32];
        raw[..4].copy_from_slice(b"Home");
        assert_eq!(ssid_text(4, &raw), "Home");
        assert_eq!(ssid_text(99, &raw).len(), 32);
        assert_eq!(ssid_text(0, &raw), "");
    }

    #[test]
    fn networks_are_deduped_and_the_connected_one_comes_first() {
        let got = tidy_networks(vec![
            net("Cafe", 2, false),
            net("", 4, false),
            net("Home", 1, true),
            net("Cafe", 4, false),
            net("Attic", 4, false),
        ]);
        assert_eq!(got, [net("Home", 1, true), net("Attic", 4, false), net("Cafe", 4, false)]);
    }

    #[test]
    fn an_open_network_using_a_secured_networks_name_gets_its_own_row() {
        let open = WifiNet { secure: false, ..net("Home", 4, false) };
        let got = tidy_networks(vec![net("Home", 2, false), open.clone()]);
        assert_eq!(got, [open, net("Home", 2, false)]);
    }
}
