//! Wi-Fi and Bluetooth on/off (Windows.Devices.Radios, like quick settings).

use windows::Devices::Radios::{Radio, RadioAccessStatus, RadioKind, RadioState};
use windows::core::Result;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Wifi,
    Bluetooth,
}

fn to_winrt(k: Kind) -> RadioKind {
    match k {
        Kind::Wifi => RadioKind::WiFi,
        Kind::Bluetooth => RadioKind::Bluetooth,
    }
}

pub struct Radios {
    allowed: bool,
}

impl Radios {
    pub fn new() -> Radios {
        let allowed = Radio::RequestAccessAsync().and_then(|op| op.join()).is_ok_and(|s| s == RadioAccessStatus::Allowed);
        Radios { allowed }
    }

    fn find(&self, k: Kind) -> Result<Option<Radio>> {
        let list = Radio::GetRadiosAsync()?.join()?;
        Ok(list.into_iter().find(|r| r.Kind().is_ok_and(|x| x == to_winrt(k))))
    }

    /// (Wi-Fi, Bluetooth): None when that radio isn't in this PC.
    pub fn states(&self) -> (Option<bool>, Option<bool>) {
        let Ok(list) = Radio::GetRadiosAsync().and_then(|op| op.join()) else { return (None, None) };
        let list: Vec<Radio> = list.into_iter().collect();
        let on = |k: Kind| {
            list.iter().find(|r| r.Kind().is_ok_and(|x| x == to_winrt(k))).and_then(|r| r.State().ok()).map(|s| s == RadioState::On)
        };
        (on(Kind::Wifi), on(Kind::Bluetooth))
    }

    pub fn set(&self, k: Kind, on: bool) -> Result<()> {
        if !self.allowed {
            return Err(windows::core::Error::from_hresult(windows::Win32::Foundation::E_ACCESSDENIED));
        }
        if let Some(r) = self.find(k)? {
            let said = r.SetStateAsync(if on { RadioState::On } else { RadioState::Off })?.join()?;
            if said != RadioAccessStatus::Allowed {
                return Err(windows::core::Error::from_hresult(windows::Win32::Foundation::E_ACCESSDENIED));
            }
        }
        Ok(())
    }
}

/// Airplane mode is on; None when this PC has no radio manager.
pub fn airplane() -> Option<bool> {
    rm::airplane().ok()
}

pub fn set_airplane(on: bool) -> Result<()> {
    rm::set_airplane(on)
}

/// Windows' radio manager (the object behind the Airplane mode tile).
/// Undocumented; only the system-wide radio state is used.
#[allow(non_snake_case)]
mod rm {
    use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
    use windows::core::{GUID, HRESULT, IUnknown, Result, interface};

    const CLSID_RADIO_MANAGEMENT: GUID = GUID::from_u128(0x581333f6_28db_41be_bc7a_ff201f12f3f6);

    #[interface("db3afbfb-08e6-46c6-aa70-bf9a34c30ab7")]
    unsafe trait IRadioManager: IUnknown {
        fn IsRMSupported(&self, supported: *mut u32) -> HRESULT;
        fn GetUIRadioInstances(&self, instances: *mut *mut core::ffi::c_void) -> HRESULT;
        fn GetSystemRadioState(&self, enabled: *mut i32, policy: *mut i32, reason: *mut i32) -> HRESULT;
        fn SetSystemRadioState(&self, enabled: i32) -> HRESULT;
    }

    fn manager() -> Result<IRadioManager> {
        unsafe { CoCreateInstance(&CLSID_RADIO_MANAGEMENT, None, CLSCTX_ALL) }
    }

    pub fn airplane() -> Result<bool> {
        let (mut enabled, mut policy, mut reason) = (0i32, 0i32, 0i32);
        unsafe { manager()?.GetSystemRadioState(&mut enabled, &mut policy, &mut reason).ok()? };
        Ok(enabled == 0)
    }

    pub fn set_airplane(on: bool) -> Result<()> {
        unsafe { manager()?.SetSystemRadioState(if on { 0 } else { 1 }).ok() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What Windows says the radios are, on or off only.
    #[test]
    #[ignore = "reads this PC's radios"]
    fn live_radio_states() {
        let r = Radios::new();
        let list = Radio::GetRadiosAsync().and_then(|op| op.join()).map(|l| l.into_iter().collect::<Vec<_>>()).unwrap_or_default();
        let bt: Vec<_> = list.iter().filter(|r| r.Kind().is_ok_and(|k| k == RadioKind::Bluetooth)).map(|r| r.State().ok().map(|s| s == RadioState::On)).collect();
        println!("allowed {}, (wifi, bluetooth) {:?}, bluetooth radios {:?}", r.allowed, r.states(), bt);
    }
}
