//! Setting Simbol up on a PC. There is one program: released as
//! Simbol-Setup.exe it opens a window that puts a copy of itself where
//! the user wants it; that copy is the app, and can update and remove itself.

pub mod identity;
pub mod install;
pub mod window;

use std::path::{Path, PathBuf};

use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories};

use crate::log;

/// Replace the app in the folder that follows, without a window.
pub const UPDATE: &str = "--update";
/// The same for a first install.
pub const INSTALL_TO: &str = "--install-to";
/// From Windows' list of apps.
pub const UNINSTALL: &str = "--uninstall";
/// The same, as a copy outside the folder that follows.
pub const UNINSTALL_FROM: &str = "--uninstall-from";
/// As an administrator: the certificate for notifications.
pub const TRUST: &str = "--trust";
pub const UNTRUST: &str = "--untrust";

#[derive(Debug, PartialEq)]
pub enum Job {
    Install,
    InstallTo(PathBuf),
    Update(PathBuf),
    Uninstall,
    UninstallFrom(PathBuf),
    Trust(bool),
}

/// What this start is for; None: it is the app. `args` without the program.
pub fn job(exe: &Path, args: &[String]) -> Option<Job> {
    if crate::store::STORE {
        return None;
    }
    let folder = || args.get(1).map(PathBuf::from).filter(|p| p.is_absolute());
    match args.first().map(String::as_str) {
        Some(UPDATE) => folder().map(Job::Update),
        Some(INSTALL_TO) => folder().map(Job::InstallTo),
        Some(UNINSTALL) => Some(Job::Uninstall),
        Some(UNINSTALL_FROM) => folder().map(Job::UninstallFrom),
        Some(TRUST) => Some(Job::Trust(true)),
        Some(UNTRUST) => Some(Job::Trust(false)),
        Some(_) => None,
        // Browsers add a number to a second download's name.
        None => exe.file_stem().is_some_and(|n| n.to_string_lossy().to_lowercase().contains("setup")).then_some(Job::Install),
    }
}

/// Does it; the exit code.
pub fn run(job: Job) -> i32 {
    // What is loaded later comes from System32 too (see build.rs).
    if let Err(e) = unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) } {
        log::debug(&format!("setup: {e}"));
        return 1;
    }
    if !matches!(job, Job::Install | Job::UninstallFrom(_)) {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
    }
    let done = match job {
        Job::Install => window::show(window::Page::install()),
        Job::UninstallFrom(dir) => window::show(window::Page::remove(dir)),
        Job::InstallTo(dir) => install::install(&dir, false).map(|_| ()),
        Job::Update(dir) => install::update(&dir),
        Job::Uninstall => install::leave_and_uninstall(),
        Job::Trust(on) => identity::trust(on).map_err(|e| e.to_string()),
    };
    match done {
        Ok(()) => 0,
        Err(e) => {
            log::debug(&format!("setup: {e}"));
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(exe: &str, args: &[&str]) -> Option<Job> {
        job(Path::new(exe), &args.iter().map(|a| a.to_string()).collect::<Vec<_>>())
    }

    #[test]
    #[cfg_attr(feature = "store", ignore = "the Store sets it up")]
    fn the_download_installs_and_the_copy_is_the_app() {
        assert_eq!(asked(r"C:\D\Simbol-Setup.exe", &[]), Some(Job::Install));
        assert_eq!(asked(r"C:\D\simbol-setup (2).exe", &[]), Some(Job::Install));
        assert_eq!(asked(r"C:\Setup\simbol.exe", &[]), None);
        assert_eq!(asked(r"C:\P\simbol.exe", &["--settings"]), None);
    }

    #[test]
    #[cfg_attr(feature = "store", ignore = "the Store sets it up")]
    fn folders_must_be_whole_paths() {
        assert_eq!(asked(r"C:\T\Simbol-Setup.exe", &[UPDATE, r"D:\P"]), Some(Job::Update(r"D:\P".into())));
        assert_eq!(asked(r"C:\T\Simbol-Setup.exe", &[UPDATE]), None);
        assert_eq!(asked(r"C:\T\Simbol-Setup.exe", &[UNINSTALL_FROM, "P"]), None);
        assert_eq!(asked(r"C:\T\Simbol-Setup.exe", &[TRUST]), Some(Job::Trust(true)));
    }
}
