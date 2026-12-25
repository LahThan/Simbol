//! Files dragged onto the dock: dropped on an app they open with it;
//! resting on a running app brings its window forward, to drop them there;
//! a program or shortcut dropped beside the apps is pinned.

use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Foundation::{HWND, POINTL};
use windows::Win32::System::Com::{CLSCTX_LOCAL_SERVER, CoCreateInstance, DVASPECT_CONTENT, FORMATETC, IDataObject, TYMED_HGLOBAL};
use windows::Win32::System::Ole::{
    CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_NONE, IDropTarget, IDropTarget_Impl, RegisterDragDrop, ReleaseStgMedium,
    RevokeDragDrop,
};
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    ApplicationActivationManager, HDROP, IApplicationActivationManager, ILCreateFromPathW, ILFree, SEE_MASK_FLAG_NO_UI, SHCreateShellItemArrayFromIDLists,
    SHELLEXECUTEINFOW, ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, PCWSTR, Ref, Result, implement, w};

use super::bar::BarHit;
use super::buttons::now_ms;
use super::hide::Place;
use super::pins::{self, PinTarget};
use super::tasks::Group;
use super::{Host, enter, winwatch};
use crate::clipboard::watch::files_in;
use crate::log;

/// How long a drag rests on a running app before its window comes (ms).
const SPRING_MS: u64 = 600;

/// What a drag over the dock is on, and since when.
#[derive(Default)]
pub(super) struct DragOver {
    key: String,
    since: u64,
    sprung: bool,
}

/// Takes drags over one dock's window.
#[implement(IDropTarget)]
struct Target {
    hwnd: isize,
    /// The drag carries files; some could be pinned.
    has_files: AtomicBool,
    can_pin: AtomicBool,
}

/// What a drag brings.
#[derive(Clone, Copy)]
struct Carried {
    files: bool,
    can_pin: bool,
}

fn hdrop_format() -> FORMATETC {
    FORMATETC { cfFormat: CF_HDROP.0, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 }
}

pub fn dropped_files(data: &IDataObject) -> Vec<String> {
    unsafe {
        let Ok(mut m) = data.GetData(&hdrop_format()) else { return Vec::new() };
        let files = files_in(HDROP(m.u.hGlobal.0));
        ReleaseStgMedium(&mut m);
        files
    }
}

impl Target {
    fn over(&self, pt: &POINTL) -> DROPEFFECT {
        let hwnd = HWND(self.hwnd as *mut _);
        let carried = Carried { files: self.has_files.load(Ordering::Relaxed), can_pin: self.can_pin.load(Ordering::Relaxed) };
        enter(|slot| slot.as_mut().map(|h| h.drag_over(hwnd, pt.x, pt.y, carried))).flatten().unwrap_or(DROPEFFECT_NONE)
    }
}

impl IDropTarget_Impl for Target_Impl {
    fn DragEnter(&self, data: Ref<IDataObject>, _keys: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        let files = data.as_ref().map(dropped_files).unwrap_or_default();
        self.has_files.store(!files.is_empty(), Ordering::Relaxed);
        self.can_pin.store(pinnable(&files).next().is_some(), Ordering::Relaxed);
        self.set(effect, pt);
        Ok(())
    }

    fn DragOver(&self, _keys: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        self.set(effect, pt);
        Ok(())
    }

    fn DragLeave(&self) -> Result<()> {
        let hwnd = HWND(self.hwnd as *mut _);
        enter(|slot| slot.iter_mut().for_each(|h| h.drag_left(hwnd)));
        Ok(())
    }

    fn Drop(&self, data: Ref<IDataObject>, _keys: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        self.set(effect, pt);
        let files = data.as_ref().map(dropped_files).unwrap_or_default();
        let hwnd = HWND(self.hwnd as *mut _);
        enter(|slot| {
            for h in slot.iter_mut() {
                h.dropped(hwnd, pt.x, pt.y, &files);
                h.drag_left(hwnd);
            }
        });
        Ok(())
    }
}

impl Target_Impl {
    /// What a drop here would do, within what the source allows.
    fn set(&self, effect: *mut DROPEFFECT, pt: &POINTL) {
        let want = self.over(pt);
        // SAFETY: OLE passes a valid effect for the call (checked anyway).
        if let Some(e) = unsafe { effect.as_mut() } {
            let allowed = DROPEFFECT(e.0 & want.0);
            *e = if allowed.0 == 0 && want.0 != 0 { DROPEFFECT(e.0 & DROPEFFECT_COPY.0) } else { allowed };
        }
    }
}

/// Lets `hwnd` take drags.
pub(super) fn accept(hwnd: HWND) {
    let target: IDropTarget = Target { hwnd: hwnd.0 as isize, has_files: AtomicBool::new(false), can_pin: AtomicBool::new(false) }.into();
    if let Err(e) = unsafe { RegisterDragDrop(hwnd, &target) } {
        log::debug(&format!("taskbar: no drops: {e}"));
    }
}

pub(super) fn refuse(hwnd: HWND) {
    unsafe {
        let _ = RevokeDragDrop(hwnd);
    }
}

/// One command-line argument, quoted the way Windows programs read it.
fn quoted(path: &str) -> String {
    let slashes = path.len() - path.trim_end_matches('\\').len();
    format!("\"{path}{}\"", "\\".repeat(slashes))
}

/// Only whole paths go on a command line: never a switch, a quote or a
/// control character.
fn sound(path: &str) -> bool {
    let whole = path.starts_with(r"\\") || path.as_bytes().get(1..3) == Some(&b":\\"[..]);
    whole && !path.chars().any(|c| c.is_control() || c == '"')
}

/// The programs and shortcuts among `files`, which can be pinned.
fn pinnable(files: &[String]) -> impl Iterator<Item = &String> {
    files.iter().filter(|f| {
        let f = f.to_lowercase();
        f.ends_with(".exe") || f.ends_with(".lnk")
    })
}

/// Opens `files` with a program (or a shortcut to one).
fn open_with_program(program: &str, files: &[String]) -> bool {
    let args: Vec<String> = files.iter().map(|f| quoted(f)).collect();
    let (file, args) = (HSTRING::from(program), HSTRING::from(args.join(" ")));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_FLAG_NO_UI,
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(args.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe { ShellExecuteExW(&mut info) }.is_ok()
}

/// Opens `files` with a packaged (Store) app.
fn open_with_app(id: &str, files: &[String]) -> Result<()> {
    unsafe {
        let lists: Vec<_> = files.iter().map(|f| ILCreateFromPathW(&HSTRING::from(f.as_str()))).collect();
        let real: Vec<*const ITEMIDLIST> = lists.iter().map(|p| *p as *const ITEMIDLIST).filter(|p| !p.is_null()).collect();
        let opened = SHCreateShellItemArrayFromIDLists(&real).and_then(|items| {
            let m: IApplicationActivationManager = CoCreateInstance(&ApplicationActivationManager, None, CLSCTX_LOCAL_SERVER)?;
            m.ActivateForFile(&HSTRING::from(id), &items, w!("open")).map(|_| ())
        });
        lists.into_iter().for_each(|p| ILFree(Some(p as *const _)));
        opened
    }
}

impl Host {
    fn drag_over(&mut self, hwnd: HWND, x: i32, y: i32, carried: Carried) -> DROPEFFECT {
        let Some(i) = self.bar_index(hwnd) else { return DROPEFFECT_NONE };
        if self.bars[i].hiding.place() != Place::Out {
            self.call_out(i);
            return DROPEFFECT_NONE;
        }
        let (x, y) = (x - self.bars[i].rect.left, y - self.bars[i].rect.top);
        let part = self.bars[i].hit(x, y);
        self.set_hover(i, part);
        let Some(BarHit::Task(g)) = part else {
            self.over = DragOver::default();
            return if carried.can_pin { DROPEFFECT_LINK } else { DROPEFFECT_NONE };
        };
        let Some(group) = self.bar_groups(i).get(g).cloned() else { return DROPEFFECT_NONE };
        self.spring(&group);
        if carried.files { DROPEFFECT_COPY } else { DROPEFFECT_NONE }
    }

    /// A drag resting on a running app brings its window forward.
    fn spring(&mut self, g: &Group) {
        let now = now_ms();
        if self.over.key != g.key {
            self.over = DragOver { key: g.key.clone(), since: now, sprung: false };
        } else if !self.over.sprung && now.saturating_sub(self.over.since) >= SPRING_MS {
            self.over.sprung = true;
            if let Some(w) = g.windows.first() {
                winwatch::activate(*w);
            }
        }
    }

    fn drag_left(&mut self, hwnd: HWND) {
        self.over = DragOver::default();
        if let Some(i) = self.bar_index(hwnd) {
            self.set_hover(i, None);
        }
    }

    fn dropped(&mut self, hwnd: HWND, x: i32, y: i32, files: &[String]) {
        let files: Vec<String> = files.iter().filter(|f| sound(f)).cloned().collect();
        let Some(i) = self.bar_index(hwnd) else { return };
        if files.is_empty() {
            return;
        }
        match self.bars[i].hit(x - self.bars[i].rect.left, y - self.bars[i].rect.top) {
            Some(BarHit::Task(g)) => {
                if let Some(group) = self.bar_groups(i).get(g).cloned()
                    && !self.open_files(&group, &files)
                {
                    log::debug("taskbar: dropped files failed to open");
                }
            }
            _ => {
                let list = self.cfg.pinned.clone().unwrap_or_default();
                let new = pinnable(&files).fold(list.clone(), |l, f| pins::pinned_with(&l, f));
                if new != list {
                    self.set_pinned(new);
                }
            }
        }
    }

    fn open_files(&self, g: &Group, files: &[String]) -> bool {
        let running = self.first_window(g).map(|w| w.exe.clone()).filter(|e| !e.is_empty());
        match self.launch_entry(g).map(|e| pins::pin_target(&e)) {
            Some(PinTarget::App(id)) if id.contains('!') => pins::valid_app_id(&id) && open_with_app(&id, files).is_ok(),
            Some(PinTarget::Path(p)) => open_with_program(&p, files),
            // A desktop app known by its id: the program behind it.
            Some(PinTarget::App(id)) => {
                let program = running.or_else(|| pins::keys_for(&format!("shell:AppsFolder\\{id}")).exe).or_else(|| pins::program_of_app(&id));
                program.is_some_and(|p| open_with_program(&p, files))
            }
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_stays_one_argument() {
        assert_eq!(quoted(r"C:\my files\a.txt"), r#""C:\my files\a.txt""#);
        // A trailing backslash would swallow the closing quote.
        assert_eq!(quoted(r"D:\"), r#""D:\\""#);
    }

    #[test]
    fn only_whole_paths_are_passed_to_programs() {
        assert!(sound(r"C:\a.txt") && sound(r"\\server\share\a.txt"));
        assert!(!sound("-switch") && !sound(r"a.txt") && !sound("C:\\a\" /evil") && !sound("C:\\a\nb"));
    }

    #[test]
    fn only_programs_and_shortcuts_can_be_pinned() {
        let files = [r"C:\a.EXE".to_string(), r"C:\b.txt".into(), r"C:\c.lnk".into()];
        assert_eq!(pinnable(&files).collect::<Vec<_>>(), [&files[0], &files[2]]);
    }
}
