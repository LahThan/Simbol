//! Documents by LibreOffice, for PCs without Microsoft Office. It runs
//! unseen, with settings of its own: one the user has open isn't touched.

use std::ffi::OsString;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
};
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
use windows::Win32::System::Threading::CREATE_NO_WINDOW;
use windows::core::w;

use super::convert::{Kind, To};
use super::office::Made;

/// Where to get it.
pub const SITE: &str = "https://www.libreoffice.org/download/";

const LOOK: Duration = Duration::from_millis(100);

/// The folder it says it is in, when it was set up.
fn registered() -> Option<PathBuf> {
    let mut buf = [0u16; 520];
    let mut len = size_of_val(&buf) as u32;
    let key = w!(r"SOFTWARE\LibreOffice\UNO\InstallPath");
    let r = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, key, None, RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr().cast()), Some(&mut len)) };
    let n = buf.iter().position(|c| *c == 0)?;
    (r.is_ok() && n > 0).then(|| PathBuf::from(String::from_utf16_lossy(&buf[..n])))
}

/// The program, if it is on this PC.
fn program() -> Option<PathBuf> {
    let usual = ["ProgramFiles", "ProgramFiles(x86)"].into_iter().filter_map(std::env::var_os).map(|d| PathBuf::from(d).join(r"LibreOffice\program"));
    registered().into_iter().chain(usual).map(|d| d.join("soffice.exe")).find(|p| p.is_file())
}

pub fn can(kind: Kind) -> bool {
    matches!(kind, Kind::Document | Kind::Pdf | Kind::Sheet | Kind::Slides) && program().is_some()
}

/// The format in its own words. The numbers for CSV: commas, quotes, UTF-8,
/// from line 1, and a file for every sheet.
fn format(to: To) -> &'static str {
    match to {
        To::Docx => "docx",
        To::Rtf => "rtf",
        To::Txt => "txt:Text (encoded):UTF8",
        To::Xlsx => "xlsx",
        To::Csv => "csv:Text - txt - csv (StarCalc):44,34,76,1,,0,false,true,false,false,false,-1",
        To::Pptx => "pptx",
        _ => "pdf",
    }
}

/// A folder as an address: "file:///E:/a%20b".
pub fn address(dir: &Path) -> String {
    let path = dir.to_string_lossy().replace('\\', "/");
    let mut out = String::from("file:///");
    for b in path.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b':' | b'-' | b'_' | b'.' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn arguments(kind: Kind, file: &Path, to: To, out: &Path, settings: &Path) -> Vec<OsString> {
    let mut a: Vec<OsString> = vec![format!("-env:UserInstallation={}", address(settings)).into()];
    a.extend(["--headless", "--norestore", "--nolockcheck"].map(OsString::from));
    if kind == Kind::Pdf {
        a.push("--infilter=writer_pdf_import".into());
    }
    a.extend(["--convert-to".into(), format(to).into(), "--outdir".into(), out.into(), file.into()]);
    a
}

/// Ends everything in it when it goes.
struct Job(HANDLE);

impl Job {
    fn new() -> windows::core::Result<Job> {
        unsafe {
            let job = Job(CreateJobObjectW(None, None)?);
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(job.0, JobObjectExtendedLimitInformation, (&raw const limits).cast(), size_of_val(&limits) as u32)?;
            Ok(job)
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// What it made: for CSV it adds each sheet's name ("file-Sheet1.csv").
fn made(out: &Path, stem: &str) -> std::io::Result<Vec<Made>> {
    let mut all: Vec<Made> = std::fs::read_dir(out)?
        .flatten()
        .map(|f| {
            let own = f.path().file_stem().unwrap_or_default().to_string_lossy().into_owned();
            let sheet = own.strip_prefix(stem).and_then(|s| s.strip_prefix('-')).unwrap_or_default().to_string();
            (f.path(), sheet)
        })
        .collect();
    all.sort();
    Ok(all)
}

/// Makes `to` out of `file`, into the empty folder `out`.
pub fn make(kind: Kind, file: &Path, to: To, out: &Path, settings: &Path, stop: &AtomicBool, limit: Duration, wait: &dyn Fn(Duration)) -> Result<Vec<Made>, String> {
    let program = program().ok_or(crate::i18n::tr("LibreOffice isn't there any more"))?;
    run(&program, kind, file, to, out, settings, stop, limit, wait)
}

#[allow(clippy::too_many_arguments)]
fn run(program: &Path, kind: Kind, file: &Path, to: To, out: &Path, settings: &Path, stop: &AtomicBool, limit: Duration, wait: &dyn Fn(Duration)) -> Result<Vec<Made>, String> {
    let says = |e: &dyn std::fmt::Display| super::convert::cannot(k!("LibreOffice couldn't convert that file"), e);
    let job = Job::new().map_err(|e| says(&e))?;
    let mut run = Command::new(program);
    run.args(arguments(kind, file, to, out, settings)).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).creation_flags(CREATE_NO_WINDOW.0);
    let mut child = run.spawn().map_err(|e| says(&e))?;
    if let Err(e) = unsafe { AssignProcessToJobObject(job.0, HANDLE(child.as_raw_handle())) } {
        let _ = child.kill();
        return Err(says(&e));
    }
    let since = Instant::now();
    let ended = loop {
        if let Some(how) = child.try_wait().map_err(|e| says(&e))? {
            break how;
        }
        if stop.load(Ordering::Relaxed) {
            return Err(String::new());
        }
        if since.elapsed() > limit {
            return Err(crate::i18n::tr("LibreOffice took too long").into());
        }
        wait(since.elapsed());
        std::thread::sleep(LOOK);
    };
    // Cut short, what is there may be half a file.
    if !ended.success() {
        return Err(says(&ended));
    }
    let stem = file.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    match made(out, &stem) {
        Ok(all) if !all.is_empty() => Ok(all),
        Ok(_) => Err(says(&"nothing was made")),
        Err(e) => Err(says(&e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_asked_with_settings_of_its_own_and_reads_pdfs_as_text() {
        let a = |kind, to| arguments(kind, Path::new(r"E:\w\a b.pdf"), to, Path::new(r"E:\w\out"), Path::new(r"E:\w\own set"));
        let pdf = a(Kind::Pdf, To::Docx);
        assert_eq!(pdf[0], "-env:UserInstallation=file:///E:/w/own%20set");
        assert!(pdf.contains(&"--infilter=writer_pdf_import".into()) && pdf.contains(&"docx".into()));
        assert_eq!(pdf.last().unwrap(), r"E:\w\a b.pdf");
        assert!(!a(Kind::Document, To::Pdf).iter().any(|x| x.to_string_lossy().starts_with("--infilter")));
    }

    /// NP_SOFFICE is soffice.exe, NP_DOCS a folder with a.docx, a.pdf, b.xlsx,
    /// c.pptx, lockeda.docx.
    #[test]
    #[ignore]
    fn libreoffice_converts_documents() {
        let var = |n: &str| PathBuf::from(std::env::var(n).expect(n));
        let (program, dir) = (var("NP_SOFFICE"), var("NP_DOCS"));
        let work = dir.join("libre");
        let go = AtomicBool::new(false);
        let mut n = 0;
        let mut make = |name: &str, to: To| {
            n += 1;
            let file = dir.join(name);
            let out = work.join(format!("{n}"));
            std::fs::create_dir_all(&out).unwrap();
            let since = Instant::now();
            let kind = super::super::convert::kind_of(name).unwrap();
            let r = run(&program, kind, &file, to, &out, &work.join("own set"), &go, Duration::from_secs(90), &|_| {});
            println!("{n} {name} -> {}: {:?} ({} ms)", to.label(), r.as_ref().map(|v| v.iter().map(|m| (m.0.file_name().unwrap().to_owned(), m.1.clone())).collect::<Vec<_>>()), since.elapsed().as_millis());
            r
        };
        let pairs = [
            ("a.docx", To::Pdf), ("a.docx", To::Txt), ("a.docx", To::Rtf), ("n.txt", To::Docx), ("a.pdf", To::Docx), ("a.pdf", To::Txt),
            ("b.xlsx", To::Pdf), ("b.xlsx", To::Csv), ("n.csv", To::Xlsx), ("c.pptx", To::Pdf), ("c.pptx", To::Pptx),
        ];
        let bad = pairs.iter().filter(|(f, to)| make(f, *to).is_err()).count();
        assert!(make("lockeda.docx", To::Pdf).is_err());
        assert_eq!(bad, 0);
    }

    #[test]
    fn each_sheets_name_is_read_off_its_file() {
        let dir = std::env::temp_dir().join(format!("np-libre-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for n in ["a-b-Prices.csv", "a-b-Old.csv"] {
            std::fs::write(dir.join(n), b"1").unwrap();
        }
        let names: Vec<String> = made(&dir, "a-b").unwrap().into_iter().map(|m| m.1).collect();
        assert_eq!(names, ["Old", "Prices"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
