//! Documents, spreadsheets and presentations into other formats, by the
//! Microsoft Office on this PC. It works unseen, on a copy, and runs no
//! macros; an Office the user is working in is left as it is.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, DISP_E_PARAMNOTFOUND, HWND, LPARAM, RPC_E_CALL_REJECTED, RPC_E_SERVERCALL_RETRYLATER};
use windows::Win32::System::Com::{
    CLSCTX_LOCAL_SERVER, CLSIDFromProgID, CoCreateInstance, DISPATCH_FLAGS, DISPATCH_METHOD, DISPATCH_PROPERTYGET, DISPATCH_PROPERTYPUT, DISPPARAMS, EXCEPINFO, IDispatch,
};
use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS};
use windows::Win32::System::Ole::DISPID_PROPERTYPUT;
use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject};
use windows::Win32::System::Variant::{VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_ERROR};
use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetClassNameW, GetWindowThreadProcessId, IsWindowVisible};
use windows::core::{BOOL, Error, GUID, HRESULT, HSTRING, PCWSTR, Result};

use super::convert::{Kind, To};
use crate::log;

/// A busy Office is asked again this often, for this long (or, when it should
/// stop, just long enough to tidy up).
const AGAIN: Duration = Duration::from_millis(100);
const PATIENCE: Duration = Duration::from_secs(60);
const HURRY: Duration = Duration::from_secs(2);
/// Excel's own word for being busy.
const EXCEL_BUSY: HRESULT = HRESULT(0x800AC472_u32 as i32);
/// An Office that was told to quit is gone by then.
const LEAVING: Duration = Duration::from_secs(5);
/// Never a real one: a locked file is then refused instead of asked about.
const NO_PASSWORD: &str = "\u{1}none";

const MACROS_OFF: i32 = 3;
const UTF8: i32 = 65001;

/// The Office program for a kind of file.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Program {
    Word,
    Excel,
    PowerPoint,
}

impl Program {
    fn of(kind: Kind) -> Option<Program> {
        match kind {
            Kind::Document | Kind::Pdf => Some(Program::Word),
            Kind::Sheet => Some(Program::Excel),
            Kind::Slides => Some(Program::PowerPoint),
            Kind::Picture | Kind::Sound | Kind::Video => None,
        }
    }

    fn class(self) -> Result<GUID> {
        let name = match self {
            Program::Word => "Word.Application",
            Program::Excel => "Excel.Application",
            Program::PowerPoint => "PowerPoint.Application",
        };
        unsafe { CLSIDFromProgID(&HSTRING::from(name)) }
    }

    fn exe(self) -> &'static str {
        match self {
            Program::Word => "WINWORD.EXE",
            Program::Excel => "EXCEL.EXE",
            Program::PowerPoint => "POWERPNT.EXE",
        }
    }

    /// The collection of its open files.
    fn files(self) -> &'static str {
        match self {
            Program::Word => "Documents",
            Program::Excel => "Workbooks",
            Program::PowerPoint => "Presentations",
        }
    }

    /// `DisplayAlerts` that asks nothing.
    fn quiet(self) -> VARIANT {
        match self {
            Program::Word => 0.into(),
            Program::Excel => false.into(),
            Program::PowerPoint => 1.into(),
        }
    }
}

/// Office can convert this kind here.
pub fn can(kind: Kind) -> bool {
    Program::of(kind).is_some_and(|p| p.class().is_ok())
}

/// A left-out argument.
fn none() -> VARIANT {
    let inner = VARIANT_0_0 { vt: VT_ERROR, wReserved1: 0, wReserved2: 0, wReserved3: 0, Anonymous: VARIANT_0_0_0 { scode: DISP_E_PARAMNOTFOUND.0 } };
    VARIANT { Anonymous: VARIANT_0 { Anonymous: std::mem::ManuallyDrop::new(inner) } }
}

fn text(p: &Path) -> VARIANT {
    VARIANT::from(p.to_string_lossy().as_ref())
}

/// An Office object, used by the names of its members; and whether to hurry.
struct Obj<'a>(IDispatch, &'a AtomicBool);

impl<'a> Obj<'a> {
    fn invoke(&self, name: &str, flags: DISPATCH_FLAGS, args: &[VARIANT]) -> Result<VARIANT> {
        // Arguments go last to first.
        let mut args: Vec<VARIANT> = args.iter().rev().cloned().collect();
        let mut put = DISPID_PROPERTYPUT;
        let mut params = DISPPARAMS { rgvarg: args.as_mut_ptr(), cArgs: args.len() as u32, ..Default::default() };
        if flags == DISPATCH_PROPERTYPUT {
            params.rgdispidNamedArgs = &mut put;
            params.cNamedArgs = 1;
        }
        let name = HSTRING::from(name);
        let since = Instant::now();
        loop {
            let mut id = 0;
            let mut out = VARIANT::default();
            let mut what = EXCEPINFO::default();
            // SAFETY: everything pointed at lives to the end of this turn.
            let done = unsafe {
                self.0
                    .GetIDsOfNames(&GUID::zeroed(), &PCWSTR(name.as_ptr()), 1, 0, &mut id)
                    .and_then(|()| self.0.Invoke(id, &GUID::zeroed(), 0, flags, &params, Some(&mut out), Some(&mut what), None))
            };
            let code = match (&done, what.scode) {
                (Err(e), 0) => e.code(),
                (_, code) => HRESULT(code),
            };
            // SAFETY: filled by this call or empty, and not used after this.
            unsafe {
                std::mem::ManuallyDrop::drop(&mut what.bstrSource);
                std::mem::ManuallyDrop::drop(&mut what.bstrDescription);
                std::mem::ManuallyDrop::drop(&mut what.bstrHelpFile);
            }
            let patience = if self.1.load(Ordering::Relaxed) { HURRY } else { PATIENCE };
            match done {
                Ok(()) => return Ok(out),
                Err(_) if [RPC_E_CALL_REJECTED, RPC_E_SERVERCALL_RETRYLATER, EXCEL_BUSY].contains(&code) && since.elapsed() < patience => std::thread::sleep(AGAIN),
                // Its description names the file: that stays out of the log.
                Err(_) => return Err(Error::new(code, name.to_string_lossy())),
            }
        }
    }

    fn call(&self, name: &str, args: &[VARIANT]) -> Result<VARIANT> {
        self.invoke(name, DISPATCH_METHOD | DISPATCH_PROPERTYGET, args)
    }

    fn set(&self, name: &str, v: VARIANT) -> Result<()> {
        self.invoke(name, DISPATCH_PROPERTYPUT, &[v]).map(|_| ())
    }

    fn object(&self, name: &str, args: &[VARIANT]) -> Result<Obj<'a>> {
        IDispatch::try_from(&self.call(name, args)?).map(|o| Obj(o, self.1))
    }

    fn number(&self, name: &str) -> Result<i32> {
        i32::try_from(&self.call(name, &[])?)
    }

    fn words(&self, name: &str) -> Result<String> {
        windows::core::BSTR::try_from(&self.call(name, &[])?).map(|s| String::from_utf16_lossy(&s))
    }
}

/// The running programs: number, parent's number, name.
fn processes() -> Vec<(u32, u32, String)> {
    let mut out = Vec::new();
    unsafe {
        let Ok(all) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(all, &mut e).is_ok();
        while more {
            let len = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(e.szExeFile.len());
            out.push((e.th32ProcessID, e.th32ParentProcessID, String::from_utf16_lossy(&e.szExeFile[..len])));
            more = Process32NextW(all, &mut e).is_ok();
        }
        let _ = CloseHandle(all);
    }
    out
}

/// The `exe` Windows started for us: new since `before`, and started by a
/// Windows service, as no program is that the user opens.
fn ours(exe: &str, before: &[u32], now: &[(u32, u32, String)]) -> Option<u32> {
    let is = |name: &str, want: &str| name.eq_ignore_ascii_case(want);
    let by_service = |parent: u32| now.iter().any(|(id, _, name)| *id == parent && is(name, "svchost.exe"));
    now.iter().find(|(id, parent, name)| is(name, exe) && !before.contains(id) && by_service(*parent)).map(|p| p.0)
}

/// The user sees an Office window of `pid`; a mere question isn't one.
fn shows_a_window(pid: u32) -> bool {
    const MAIN: [&str; 4] = ["OpusApp", "XLMAIN", "PPTFrameClass", "PP12FrameClass"];

    unsafe extern "system" fn look(h: HWND, l: LPARAM) -> BOOL {
        // SAFETY: `l` is the pair below, which outlives the call.
        let (pid, found) = unsafe { &mut *(l.0 as *mut (u32, bool)) };
        let mut of = 0;
        unsafe { GetWindowThreadProcessId(h, Some(&mut of)) };
        if of == *pid && unsafe { IsWindowVisible(h) }.as_bool() {
            let mut class = [0u16; 32];
            let n = unsafe { GetClassNameW(h, &mut class) }.max(0) as usize;
            *found |= MAIN.contains(&String::from_utf16_lossy(&class[..n]).as_str());
        }
        BOOL::from(!*found)
    }
    let mut ask = (pid, false);
    unsafe {
        let _ = EnumWindows(Some(look), LPARAM(&raw mut ask as isize));
    }
    ask.1
}

/// Ends the Office we started, unless the user sees something in it: a file
/// they opened meanwhile may have landed there.
pub fn end(pid: u32) {
    if pid == 0 || shows_a_window(pid) {
        return;
    }
    unsafe {
        if let Ok(h) = OpenProcess(PROCESS_TERMINATE, false, pid) {
            let _ = TerminateProcess(h, 1);
            let _ = CloseHandle(h);
        }
    }
}

/// Waits until a program that was told to quit is gone: the next file must
/// not go to one that is closing.
fn wait_gone(pid: u32) {
    unsafe {
        if let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            WaitForSingleObject(h, LEAVING.as_millis() as u32);
            let _ = CloseHandle(h);
        }
    }
}

/// An Office program at work.
struct Office<'a> {
    program: Program,
    app: Obj<'a>,
    /// Nobody else uses it: it was started for this and can go after it.
    own: bool,
}

impl<'a> Office<'a> {
    fn open(program: Program, pid: &AtomicU32, halt: &'a AtomicBool) -> Result<Office<'a>> {
        let class = program.class()?;
        let exe = program.exe();
        let before: Vec<u32> = processes().iter().filter(|p| p.2.eq_ignore_ascii_case(exe)).map(|p| p.0).collect();
        let app = Obj(unsafe { CoCreateInstance(&class, None, CLSCTX_LOCAL_SERVER) }?, halt);
        pid.store(ours(exe, &before, &processes()).unwrap_or(0), Ordering::Relaxed);
        let files = app.object(program.files(), &[])?.number("Count")?;
        // PowerPoint says -1 for yes, the others true (-1 too, as a number).
        let seen = app.number("Visible")? != 0;
        let office = Office { program, app, own: !seen && files == 0 };
        if office.own {
            office.app.set("DisplayAlerts", program.quiet())?;
        } else if program != Program::PowerPoint {
            // There is only ever one PowerPoint, and it opens files without a
            // window; in the user's Word or Excel the copy would pop up.
            return Err(Error::new(RPC_E_CALL_REJECTED, "in use"));
        }
        Ok(office)
    }

    /// Opens it with macros off. What the program did about them before is
    /// put back at once.
    fn open_file(&self, file: &Path) -> Result<Obj<'a>> {
        const MACROS: &str = "AutomationSecurity";
        let was = self.app.call(MACROS, &[])?;
        self.app.set(MACROS, MACROS_OFF.into())?;
        let opened = self.open_safe(file);
        if let Err(e) = self.app.set(MACROS, was) {
            log::debug(&format!("office: {e}"));
        }
        opened
    }

    fn open_safe(&self, file: &Path) -> Result<Obj<'a>> {
        let files = self.app.object(self.program.files(), &[])?;
        match self.program {
            // No questions about converting, read only, not in "recent".
            Program::Word => files.object("Open", &[text(file), false.into(), true.into(), false.into(), NO_PASSWORD.into()]),
            // Without updating links, read only.
            Program::Excel => files.object("Open", &[text(file), 0.into(), true.into(), none(), NO_PASSWORD.into()]),
            // Read only, without a window.
            Program::PowerPoint => {
                let with_password = format!("{}::{NO_PASSWORD}::", file.to_string_lossy());
                files.object("Open", &[with_password.as_str().into(), (-1).into(), 0.into(), 0.into()])
            }
        }
    }

    fn close_file(&self, file: &Obj) -> Result<VARIANT> {
        match self.program {
            Program::PowerPoint => file.call("Close", &[]),
            // Without saving.
            _ => file.call("Close", &[0.into()]),
        }
    }
}

impl Drop for Office<'_> {
    fn drop(&mut self) {
        if !self.own {
            return;
        }
        let left = self.app.object(self.program.files(), &[]).and_then(|f| f.number("Count"));
        let ended = match left {
            Ok(0) => self.app.call("Quit", &[]).map(|_| ()),
            // The user opened something and Office put it in here: theirs now.
            Ok(_) => {
                // (The number for "ask everything" in Word; true in Excel.)
                let ask = if self.program == Program::PowerPoint { 2 } else { -1 };
                self.app.set("DisplayAlerts", ask.into()).and_then(|()| self.app.set("Visible", (-1).into()))
            }
            // Ended by `end`.
            Err(e) => Err(e),
        };
        if let Err(e) = ended {
            log::debug(&format!("office: {e}"));
        }
    }
}

/// A file made in `out`, and what to add to its name if there are several.
pub type Made = (PathBuf, String);

fn word(doc: &Obj, to: To, out: &Path) -> Result<Vec<Made>> {
    let file = out.join(format!("made.{}", to.ending()));
    match to {
        To::Docx | To::Rtf | To::Txt => {
            let format = match to {
                To::Docx => 16,
                To::Rtf => 6,
                _ => 7,
            };
            // The fifth: not among the recent files.
            let mut args = vec![text(&file), format.into(), none(), none(), false.into()];
            if to == To::Txt {
                args.extend((0..6).map(|_| none()));
                args.push(UTF8.into());
            }
            doc.call("SaveAs2", &args)?
        }
        _ => doc.call("ExportAsFixedFormat", &[text(&file), 17.into()])?,
    };
    Ok(vec![(file, String::new())])
}

/// CSV holds one sheet: each gets a file.
fn excel(book: &Obj, to: To, out: &Path) -> Result<Vec<Made>> {
    let file = out.join(format!("made.{}", to.ending()));
    match to {
        To::Xlsx => book.call("SaveAs", &[text(&file), 51.into()])?,
        To::Csv => {
            let sheets = book.object("Worksheets", &[])?;
            return (1..=sheets.number("Count")?)
                .map(|i| {
                    let sheet = sheets.object("Item", &[i.into()])?;
                    let name = sheet.words("Name")?;
                    let file = out.join(format!("{i}.csv"));
                    sheet.call("SaveAs", &[text(&file), 62.into()])?;
                    Ok((file, name))
                })
                .collect();
        }
        _ => book.call("ExportAsFixedFormat", &[0.into(), text(&file)])?,
    };
    Ok(vec![(file, String::new())])
}

fn powerpoint(show: &Obj, to: To, out: &Path) -> Result<Vec<Made>> {
    let file = out.join(format!("made.{}", to.ending()));
    let format = if to == To::Pptx { 24 } else { 32 };
    show.call("SaveAs", &[text(&file), format.into()])?;
    Ok(vec![(file, String::new())])
}

/// Makes `to` out of `file`, into the folder `out`. `pid` tells which
/// program is at work, for `end`.
pub fn make(kind: Kind, file: &Path, to: To, out: &Path, pid: &AtomicU32, stop: &AtomicBool) -> Result<Vec<Made>> {
    let program = Program::of(kind).ok_or_else(Error::empty)?;
    let office = Office::open(program, pid, stop)?;
    let made = if stop.load(Ordering::Relaxed) { Ok(Vec::new()) } else { work(&office, file, to, out) };
    let own = office.own;
    // PowerPoint only goes once nothing holds on to it.
    drop(office);
    if own {
        wait_gone(pid.load(Ordering::Relaxed));
    }
    made
}

fn work(office: &Office, file: &Path, to: To, out: &Path) -> Result<Vec<Made>> {
    let opened = office.open_file(file)?;
    let made = match office.program {
        Program::Word => word(&opened, to, out),
        Program::Excel => excel(&opened, to, out),
        Program::PowerPoint => powerpoint(&opened, to, out),
    };
    if let Err(e) = office.close_file(&opened) {
        log::debug(&format!("office: {e}"));
    }
    made
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_office_started_for_us_is_ours() {
        let p = |id, parent, name: &str| (id, parent, name.to_string());
        let now = [p(1, 0, "svchost.exe"), p(2, 0, "explorer.exe"), p(10, 1, "WINWORD.EXE"), p(11, 2, "winword.exe"), p(12, 1, "WinWord.exe")];
        // 10 was there before; 11 was opened by the user meanwhile.
        assert_eq!(ours("WINWORD.EXE", &[10], &now), Some(12));
        assert_eq!(ours("WINWORD.EXE", &[10, 12], &now), None);
        assert_eq!(ours("EXCEL.EXE", &[], &now), None);
    }

    #[test]
    fn this_test_is_among_the_running_programs() {
        let me = std::process::id();
        assert!(processes().iter().any(|p| p.0 == me));
        assert!(!shows_a_window(me));
    }

    #[test]
    fn pictures_sound_and_video_need_no_office() {
        assert!(Program::of(Kind::Picture).is_none() && !can(Kind::Video));
        assert_eq!(Program::of(Kind::Pdf), Some(Program::Word));
    }
}
