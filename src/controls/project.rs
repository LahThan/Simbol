//! The Project page: PC screen only, Duplicate, Extend, Second screen only
//! (the same four choices as Win+P).

use crate::i18n::tr;
use windows::Win32::Devices::Display::{
    DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_TOPOLOGY_ID, GetDisplayConfigBufferSizes, QDC_DATABASE_CURRENT,
    QueryDisplayConfig, SDC_APPLY, SET_DISPLAY_CONFIG_FLAGS, SetDisplayConfig,
};
use windows::Win32::Foundation::ERROR_SUCCESS;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ProjectMode {
    PcOnly,
    Duplicate,
    Extend,
    SecondOnly,
}

pub const ALL: [ProjectMode; 4] = [ProjectMode::PcOnly, ProjectMode::Duplicate, ProjectMode::Extend, ProjectMode::SecondOnly];

/// Windows' topology bits: internal 1, clone 2, extend 4, external 8 (the
/// same values for reading and for setting).
pub fn topology_bits(m: ProjectMode) -> u32 {
    match m {
        ProjectMode::PcOnly => 1,
        ProjectMode::Duplicate => 2,
        ProjectMode::Extend => 4,
        ProjectMode::SecondOnly => 8,
    }
}

pub fn mode_of(bits: u32) -> Option<ProjectMode> {
    ALL.into_iter().find(|m| topology_bits(*m) == bits)
}

pub fn label(m: ProjectMode) -> &'static str {
    match m {
        ProjectMode::PcOnly => tr("PC screen only"),
        ProjectMode::Duplicate => tr("Duplicate"),
        ProjectMode::Extend => tr("Extend"),
        ProjectMode::SecondOnly => tr("Second screen only"),
    }
}

pub fn current() -> Option<ProjectMode> {
    unsafe {
        let (mut np, mut nm) = (0u32, 0u32);
        if GetDisplayConfigBufferSizes(QDC_DATABASE_CURRENT, &mut np, &mut nm) != ERROR_SUCCESS {
            return None;
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
        let mut topo = DISPLAYCONFIG_TOPOLOGY_ID::default();
        let r = QueryDisplayConfig(QDC_DATABASE_CURRENT, &mut np, paths.as_mut_ptr(), &mut nm, modes.as_mut_ptr(), Some(&mut topo));
        if r != ERROR_SUCCESS {
            return None;
        }
        mode_of(topo.0 as u32)
    }
}

pub fn set(m: ProjectMode) -> Result<(), String> {
    let flags = SET_DISPLAY_CONFIG_FLAGS(topology_bits(m)) | SDC_APPLY;
    let r = unsafe { SetDisplayConfig(None, None, flags) };
    if r == 0 { Ok(()) } else { Err(k!("Windows couldn't switch the display mode").into()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_mode_round_trips_through_windows_topology_bits() {
        for m in ALL {
            assert_eq!(mode_of(topology_bits(m)), Some(m));
        }
        assert_eq!(topology_bits(ProjectMode::Extend), windows::Win32::Devices::Display::SDC_TOPOLOGY_EXTEND.0);
        assert_eq!(mode_of(0), None);
    }
}
