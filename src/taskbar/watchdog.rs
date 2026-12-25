//! The watchdog: a tiny second copy of the exe (`--watchdog <pid>`) that
//! waits for the main process to end and, if Windows' taskbar is still
//! hidden (the marker file exists), restores it. It holds no windows.

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Threading::{INFINITE, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_SHUTTINGDOWN};

use super::explorer;
use crate::log;

/// The pid after `--watchdog`, when this run is a watchdog.
pub fn watchdog_pid(args: &[String]) -> Option<u32> {
    let i = args.iter().position(|a| a == "--watchdog")?;
    args.get(i + 1)?.parse().ok()
}

/// A running watchdog; dropping it ends it (the taskbar was turned off
/// cleanly, so there is nothing to watch).
pub struct Watchdog {
    child: std::process::Child,
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Starts a watchdog for this process.
pub fn spawn() -> Result<Watchdog, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let child = std::process::Command::new(exe)
        .arg("--watchdog")
        .arg(std::process::id().to_string())
        .spawn()
        .map_err(|e| format!("watchdog failed to start: {e}"))?;
    Ok(Watchdog { child })
}

/// Watchdog mode: wait for `pid` to end, then restore Windows' taskbar if
/// it was left hidden.
pub fn run(pid: u32) {
    unsafe {
        match OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            Ok(h) => {
                WaitForSingleObject(h, INFINITE);
                let _ = CloseHandle(h);
            }
            Err(e) => log::debug(&format!("watchdog: can't watch {pid}: {e}")),
        }
    }
    let marker = explorer::read_marker();
    let shutting_down = unsafe { GetSystemMetrics(SM_SHUTTINGDOWN) } != 0;
    if let Some(m) = marker.filter(|_| should_restore(true, shutting_down)) {
        log::debug("watchdog: Simbol stopped with Windows' taskbar hidden; restoring it");
        explorer::restore(&m, &[]);
    }
}

/// Whether to give Windows' taskbar back once Simbol has stopped. Not
/// while Windows shuts down or signs out: the next start takes over a taskbar
/// still hidden, instead of showing it and hiding it again (a blink, #21).
fn should_restore(hidden: bool, shutting_down: bool) -> bool {
    hidden && !shutting_down
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn at_shutdown_the_taskbar_stays_hidden_for_the_next_start() {
        assert!(should_restore(true, false));
        assert!(!should_restore(true, true));
        assert!(!should_restore(false, false));
    }

    #[test]
    fn watchdog_flag_needs_a_pid() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(watchdog_pid(&a(&["x.exe", "--watchdog", "42"])), Some(42));
        assert_eq!(watchdog_pid(&a(&["x.exe", "--watchdog"])), None);
        assert_eq!(watchdog_pid(&a(&["x.exe", "--settings"])), None);
    }
}
