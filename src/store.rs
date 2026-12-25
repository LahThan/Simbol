//! What is different in the copy from the Microsoft Store (`--features store`,
//! made by scripts/store.ps1). Windows installs, updates and removes that one,
//! so it has no setup and no updater; and its folder is read-only, so its files
//! are elsewhere.

use std::path::PathBuf;
use std::sync::OnceLock;

use windows::ApplicationModel::{StartupTask, StartupTaskState};
use windows::Storage::ApplicationData;
use windows::Win32::System::Recovery::{RESTART_NO_CRASH, RESTART_NO_HANG, RESTART_NO_REBOOT, RegisterApplicationRestart};
use windows::core::{HSTRING, Result};

use crate::log;

pub const STORE: bool = cfg!(feature = "store");

/// As in package/store/AppxManifest.xml.
const TASK: &str = "Simbol";

/// Where this copy keeps its files: a folder Windows made for it, and takes
/// away with it. None: beside the exe, as usual.
pub fn folder() -> Option<PathBuf> {
    static FOUND: OnceLock<Option<PathBuf>> = OnceLock::new();
    if !STORE {
        return None;
    }
    let own = || Some(PathBuf::from(ApplicationData::Current().ok()?.LocalFolder().ok()?.Path().ok()?.to_os_string()));
    FOUND.get_or_init(own).clone()
}

/// Windows' own list of what starts at sign-in. What the user switched off
/// there stays off.
pub fn start_with_windows(on: bool) {
    crate::net::spawn("startup", move || {
        if let Err(e) = set_startup(on) {
            log::debug(&format!("start with windows failed: {e}"));
        }
    });
}

fn set_startup(on: bool) -> Result<()> {
    let task = StartupTask::GetAsync(&HSTRING::from(TASK))?.join()?;
    match (on, task.State()?) {
        (true, StartupTaskState::Disabled) => task.RequestEnableAsync()?.join().map(drop),
        (false, StartupTaskState::Enabled) => task.Disable(),
        _ => Ok(()),
    }
}

/// The Store closes the app to update it; this opens it again afterwards.
pub fn come_back_after_updates() {
    if !STORE {
        return;
    }
    if let Err(e) = unsafe { RegisterApplicationRestart(None, RESTART_NO_CRASH | RESTART_NO_HANG | RESTART_NO_REBOOT) } {
        log::debug(&format!("restart after updates not set: {e}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_manifest_names_the_same_startup_task() {
        let m = include_str!("../package/store/AppxManifest.xml");
        assert!(m.contains(&format!("TaskId=\"{TASK}\"")));
    }
}
