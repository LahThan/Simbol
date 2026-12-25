//! Looks every few seconds which app is in front and whether anyone is
//! there, on a thread of its own.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use windows::Win32::System::Power::{CallNtPowerInformation, ES_DISPLAY_REQUIRED, SystemExecutionState};
use windows::Win32::System::SystemInformation::{GetTickCount, GetTickCount64};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::WindowsAndMessaging::{GA_ROOTOWNER, GetAncestor, GetForegroundWindow, GetWindowThreadProcessId};

use super::{App, Log};
use crate::calendar::dates::Day;
use crate::taskbar::winwatch::{class_of, process_of};
use crate::taskmgr::calc::display_fallback;
use crate::taskmgr::sys::{ProcReader, exe_path, file_description};
use crate::{kept, log, net};

const EVERY: Duration = Duration::from_secs(5);
/// What runs behind the front is looked for at every so many looks.
const LOOKS: u32 = 6;
/// A longer gap was sleep, not use.
const MOST_MS: u64 = 10_000;
/// Nobody is there after this long without keys or mouse, unless something
/// plays.
const AWAY_MS: u32 = 2 * 60_000;
const SAVE_MS: u64 = 60_000;

/// Windows' own surfaces, and the lock screen: no app is used.
const NOT_APPS: [&str; 8] = [
    "lockapp.exe",
    "logonui.exe",
    "searchhost.exe",
    "searchapp.exe",
    "startmenuexperiencehost.exe",
    "shellexperiencehost.exe",
    "textinputhost.exe",
    "screenclippinghost.exe",
];
/// Explorer's folders; its other windows are the desktop and the taskbar.
const FOLDERS: [&str; 2] = ["CabinetWClass", "ExploreWClass"];

#[derive(Default)]
struct State {
    log: Log,
    off: bool,
    dirty: bool,
    saved_at: u64,
}

/// The counting; it ends when this is dropped.
pub struct Counter {
    state: Arc<Mutex<State>>,
    file: PathBuf,
}

fn locked(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

fn save(s: &mut State, file: &Path) {
    if !s.dirty {
        return;
    }
    s.saved_at = unsafe { GetTickCount64() };
    match kept::save(file, &s.log) {
        Ok(()) => s.dirty = false,
        Err(e) => log::debug(&format!("keeping the screen time failed: {e}")),
    }
}

impl Counter {
    pub fn start(file: PathBuf) -> Counter {
        let mut log: Log = kept::load(&file);
        log.forget(Day::today().number());
        let state = Arc::new(Mutex::new(State { log, saved_at: unsafe { GetTickCount64() }, ..State::default() }));
        let (shared, to) = (state.clone(), file.clone());
        net::spawn("screen-time", move || run(&shared, &to));
        Counter { state, file }
    }

    pub fn log(&self) -> Log {
        locked(&self.state).log.clone()
    }

    pub fn clear(&self) {
        let mut s = locked(&self.state);
        s.log = Log::default();
        s.dirty = true;
        save(&mut s, &self.file);
    }
}

impl Drop for Counter {
    fn drop(&mut self) {
        let mut s = locked(&self.state);
        s.off = true;
        save(&mut s, &self.file);
    }
}

fn run(state: &Mutex<State>, file: &Path) {
    let mut finder = Finder::default();
    let mut last = unsafe { GetTickCount64() };
    let (mut running, mut looks) = (BTreeSet::new(), 0);
    loop {
        std::thread::sleep(EVERY);
        let now = unsafe { GetTickCount64() };
        let ms = now - std::mem::replace(&mut last, now);
        let here = ms <= MOST_MS && present(idle_ms(), playing());
        let app = if here { finder.in_front() } else { None };
        if here {
            if looks % LOOKS == 0 {
                let known = locked(state).log.known().clone();
                running = finder.running(&known);
            }
            looks = looks.wrapping_add(1);
        }
        let mut s = locked(state);
        if s.off {
            return;
        }
        let today = Day::today().number();
        if here {
            let front = app.as_ref().map(|a| a.name.as_str());
            for name in running.iter().filter(|n| Some(n.as_str()) != front) {
                s.log.add_behind(today, name, ms);
                s.dirty = true;
            }
        }
        if let Some(app) = app {
            s.log.add(today, &app, ms);
            s.dirty = true;
        }
        if now - s.saved_at >= SAVE_MS {
            save(&mut s, file);
        }
    }
}

fn present(idle: u32, playing: bool) -> bool {
    idle < AWAY_MS || playing
}

fn idle_ms() -> u32 {
    let mut i = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    if unsafe { GetLastInputInfo(&mut i) }.as_bool() { unsafe { GetTickCount() }.wrapping_sub(i.dwTime) } else { 0 }
}

/// Something keeps the screen on: a video, a game, a call.
fn playing() -> bool {
    let mut state = 0u32;
    let out = Some((&mut state as *mut u32).cast());
    let read = unsafe { CallNtPowerInformation(SystemExecutionState, None, 0, out, size_of::<u32>() as u32) };
    read.is_ok() && state & ES_DISPLAY_REQUIRED.0 != 0
}

/// Whether a window of this kind, of this program, is an app in use.
fn is_app(exe: &str, class: &str) -> bool {
    match file_of(exe).as_str() {
        "" => false,
        "explorer.exe" => FOLDERS.contains(&class),
        f => !NOT_APPS.contains(&f),
    }
}

fn file_of(path: &str) -> String {
    Path::new(path).file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default()
}

/// Windows' own programs run all the time, or sleep after they were closed.
fn is_windows_own(exe: &str) -> bool {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into()).to_lowercase();
    exe.to_lowercase().starts_with(&format!("{root}\\")) || file_of(exe) == "explorer.exe"
}

#[derive(Default)]
struct Finder {
    /// The last window looked at, and what it was.
    last: Option<(isize, u32, Option<App>)>,
    names: HashMap<String, String>,
    procs: ProcReader,
}

impl Finder {
    fn in_front(&mut self) -> Option<App> {
        // A dialog belongs to its app's window.
        let front = unsafe { GetAncestor(GetForegroundWindow(), GA_ROOTOWNER) };
        if front.is_invalid() {
            return None;
        }
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(front, Some(&mut pid)) };
        if pid == std::process::id() {
            return None;
        }
        let key = (front.0 as isize, pid);
        if let Some((hwnd, p, app)) = &self.last
            && (*hwnd, *p) == key
        {
            return app.clone();
        }
        let (app_pid, path) = process_of(front);
        let exe = if path.is_empty() { self.image(app_pid) } else { path };
        let app = is_app(&exe, &class_of(front)).then(|| App { name: self.name(&exe), exe });
        self.last = Some((key.0, key.1, app.clone()));
        app
    }

    /// Which of the `known` apps (name, program) run now, with a window or
    /// without. Others are never counted: most of what runs is no app.
    fn running(&mut self, known: &BTreeMap<String, String>) -> BTreeSet<String> {
        let files: HashMap<String, &String> = known.iter().filter(|(_, exe)| !is_windows_own(exe)).map(|(name, exe)| (file_of(exe), name)).collect();
        let mut out = BTreeSet::new();
        for p in self.procs.read() {
            let Some(name) = files.get(&p.image.to_lowercase()) else { continue };
            // Two apps may have programs of the same name; and one that was
            // updated is in another folder.
            let name = exe_path(p.id.pid).map_or_else(|| name.to_string(), |exe| self.name(&exe));
            if known.contains_key(&name) {
                out.insert(name);
            }
        }
        out
    }

    /// Only the program's name: some games don't let anyone look at them.
    fn image(&mut self, pid: u32) -> String {
        self.procs.read().into_iter().find(|p| p.id.pid == pid).map(|p| p.image).unwrap_or_default()
    }

    fn name(&mut self, exe: &str) -> String {
        if let Some(n) = self.names.get(exe) {
            return n.clone();
        }
        let file = Path::new(exe).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let name = file_description(exe).unwrap_or_else(|| display_fallback(&file));
        self.names.insert(exe.into(), name.clone());
        name
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn away_means_no_input_and_nothing_playing() {
        assert!(present(0, false) && present(AWAY_MS - 1, false));
        assert!(!present(AWAY_MS, false) && present(AWAY_MS, true));
    }

    #[test]
    fn windows_own_surfaces_are_no_apps() {
        assert!(is_app("C:\\Windows\\explorer.exe", "CabinetWClass"));
        assert!(!is_app("C:\\Windows\\explorer.exe", "Progman"));
        assert!(!is_app("C:\\Windows\\SystemApps\\x\\LockApp.exe", "Windows.UI.Core.CoreWindow"));
        assert!(is_app("D:\\game.exe", "Game") && is_app("game.exe", "Game") && !is_app("", "Game"));
    }

    #[test]
    fn only_known_apps_that_run_are_behind() {
        let exe = std::env::current_exe().unwrap().to_string_lossy().into_owned();
        let mut f = Finder::default();
        let me = f.name(&exe);
        let known = |exe: &str| BTreeMap::from([(me.clone(), exe.to_string()), ("gone".into(), "C:/gone/none.exe".into())]);
        assert_eq!(f.running(&known(&exe)), BTreeSet::from([me.clone()]));
        // After an update it is in another folder.
        assert_eq!(f.running(&known(&format!("C:\\old\\{}", file_of(&exe)))), BTreeSet::from([me.clone()]));
        assert!(f.running(&BTreeMap::new()).is_empty());
        assert!(is_windows_own("C:\\Windows\\explorer.exe") && !is_windows_own(&exe));
    }

    #[test]
    fn what_was_counted_is_kept_when_it_is_switched_off() {
        let file = kept::test_file("screentime");
        let c = Counter::start(file.clone());
        let today = Day::today().number();
        {
            let mut s = locked(&c.state);
            s.log.add(today, &App { name: "a".into(), exe: "a.exe".into() }, 90_000);
            s.dirty = true;
        }
        let state = c.state.clone();
        drop(c);
        assert!(locked(&state).off);
        let c = Counter::start(file.clone());
        assert_eq!(c.log().total(today..=today), 90_000);
        c.clear();
        drop(c);
        assert_eq!(kept::load::<Log>(&file), Log::default());
        std::fs::remove_file(file).unwrap();
    }

    /// Live check (run with --ignored): the calls work here. Names nothing.
    #[test]
    #[ignore]
    fn live_screen_time_calls_work() {
        let app = Finder::default().in_front();
        println!("app found {}, idle {} s, playing {}", app.is_some_and(|a| !a.name.is_empty()), idle_ms() / 1000, playing());
    }
}
