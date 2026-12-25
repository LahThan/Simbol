//! PDF, Word, Excel and PowerPoint files into other formats. The work is done
//! on a copy in a folder of our own, by the Office on this PC or by Windows.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use super::convert::{Kind, To, cannot, ending_of};
use super::office::Made;
use super::{libre, office, pages};
use crate::config::data_dir;
use crate::log;
use crate::net;

/// How often a running job looks whether it should stop.
const LOOK: Duration = Duration::from_millis(100);
/// An Office that takes longer is stuck.
const LIMIT: Duration = Duration::from_secs(10 * 60);
/// An Office that was ended is gone by then.
const GOING: Duration = Duration::from_secs(2);
/// Office doesn't say how far it is: the bar gets slower and waits here.
const NEARLY: f32 = 0.95;
const USUAL_SECS: f32 = 10.0;

/// What on this PC can convert documents.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Engine {
    Office,
    Libre,
}

/// The one to use for `kind`; None: there is none, or it needs none.
pub fn engine(kind: Kind) -> Option<Engine> {
    if office::can(kind) {
        Some(Engine::Office)
    } else {
        libre::can(kind).then_some(Engine::Libre)
    }
}

/// A folder to work in; it goes when the work is done.
pub struct WorkDir(PathBuf);

impl WorkDir {
    pub fn new() -> std::io::Result<WorkDir> {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let all = data_dir().join("work");
        // Left by a job that was cut short. There is one job at a time.
        let _ = std::fs::remove_dir_all(&all);
        let dir = all.join(format!("{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed)));
        for d in ["in", "out", "pages"] {
            std::fs::create_dir_all(dir.join(d))?;
        }
        Ok(WorkDir(dir))
    }

    fn at(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        // A closed Office can hold its files for a moment.
        for _ in 0..10 {
            if std::fs::remove_dir_all(&self.0).is_ok() {
                return;
            }
            std::thread::sleep(LOOK);
        }
        log::debug("convert: the work folder is still in use");
    }
}

const BOM: &[u8] = &[0xEF, 0xBB, 0xBF];

/// Plain text in UTF-8 without the mark that says so is read as something
/// else by Office: words that aren't English come out garbled.
fn needs_mark(text: &[u8]) -> bool {
    !text.starts_with(BOM) && !text.is_ascii() && std::str::from_utf8(text).is_ok()
}

/// What our copy is called: like the original, as it may be printed on the
/// pages, unless Office would trip over that.
fn copy_name(file: &Path) -> String {
    const LONGEST: usize = 80;
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    if name.chars().count() <= LONGEST && !name.contains(['[', ']', '%', '#']) { name.into_owned() } else { format!("document.{}", ending_of(&name)) }
}

/// Our copy of `file`: the original is only ever read.
fn copy(file: &Path, dir: &Path) -> std::io::Result<PathBuf> {
    let to = dir.join(copy_name(file));
    std::fs::copy(file, &to)?;
    let mut rights = std::fs::metadata(&to)?.permissions();
    if rights.readonly() {
        #[allow(clippy::permissions_set_readonly_false)]
        rights.set_readonly(false);
        std::fs::set_permissions(&to, rights)?;
    }
    if matches!(ending_of(&to.to_string_lossy()).as_str(), "csv" | "txt") {
        let text = std::fs::read(&to)?;
        if needs_mark(&text) {
            std::fs::write(&to, [BOM, &text].concat())?;
        }
    }
    Ok(to)
}

/// An Office file with a password: not the usual package, but an old-style
/// container with the package locked inside.
fn locked(file: &Path) -> bool {
    const OLD_STYLE: [u8; 4] = [0xD0, 0xCF, 0x11, 0xE0];
    if !matches!(ending_of(&file.to_string_lossy()).as_str(), "docx" | "docm" | "dotx" | "xlsx" | "xlsm" | "xlsb" | "pptx" | "pptm" | "ppsx") {
        return false;
    }
    let mut start = [0u8; 4];
    let head = std::fs::File::open(file).and_then(|mut f| f.read_exact(&mut start));
    if head.is_err() || start != OLD_STYLE {
        return false;
    }
    let inside: Vec<u8> = "EncryptedPackage".encode_utf16().flat_map(u16::to_le_bytes).collect();
    std::fs::read(file).is_ok_and(|b| b.windows(inside.len()).any(|w| w == inside))
}

fn so_far(t: Duration) -> f32 {
    NEARLY * (1.0 - (-t.as_secs_f32() / USUAL_SECS).exp())
}

/// Lets Microsoft Office do it, and ends it when it should stop.
fn by_office(kind: Kind, file: &Path, to: To, out: &Path, stop: &AtomicBool, progress: &dyn Fn(f32)) -> Result<Vec<Made>, String> {
    let (pid, halt) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicBool::new(false)));
    let (tx, rx) = channel();
    let (file, out, at_work, halted) = (file.to_path_buf(), out.to_path_buf(), pid.clone(), halt.clone());
    net::spawn("office", move || {
        let done = office::make(kind, &file, to, &out, &at_work, &halted);
        let _ = tx.send(done.map_err(|e| e.to_string()));
    });
    let since = Instant::now();
    loop {
        let stopped = stop.load(Ordering::Relaxed);
        if stopped || since.elapsed() > LIMIT {
            halt.store(true, Ordering::Relaxed);
            office::end(pid.load(Ordering::Relaxed));
            let _ = rx.recv_timeout(GOING);
            return Err(if stopped { String::new() } else { crate::i18n::tr("Office took too long").into() });
        }
        match rx.recv_timeout(LOOK) {
            Ok(done) => return done.map_err(|e| cannot(k!("Office couldn't convert that file"), e)),
            Err(RecvTimeoutError::Timeout) => progress(so_far(since.elapsed())),
            Err(e) => return Err(cannot(k!("Office couldn't be started"), e)),
        }
    }
}

/// Makes `to` out of `file`, into `work`. An empty error means it was stopped.
pub fn make(file: &Path, kind: Kind, to: To, work: &WorkDir, stop: &AtomicBool, progress: &dyn Fn(f32)) -> Result<Vec<Made>, String> {
    let own = copy(file, &work.at("in")).map_err(|e| cannot(k!("That file can't be read"), e))?;
    if locked(&own) {
        return Err(crate::i18n::tr(pages::LOCKED).into());
    }
    let pictures = matches!(to, To::Jpg | To::Png);
    let drawn = |pdf: &Path, progress: &dyn Fn(f32)| {
        let made = pages::draw(pdf, to, &work.at("pages"), stop, progress)?;
        Ok(made.into_iter().map(|p| (p, String::new())).collect())
    };
    if kind == Kind::Pdf {
        if pictures {
            return drawn(&own, progress);
        }
        pages::check(&own)?;
    }
    // Pictures of other files are made of the PDF.
    let (first, share) = if pictures { (To::Pdf, 0.7) } else { (to, 1.0) };
    let part = |p: f32| progress(p * share);
    let out = work.at("out");
    let made = match engine(kind).ok_or(crate::i18n::tr("This needs Microsoft Office or LibreOffice"))? {
        Engine::Office => by_office(kind, &own, first, &out, stop, &part)?,
        Engine::Libre => libre::make(kind, &own, first, &out, &work.at("settings"), stop, LIMIT, &|t| part(so_far(t)))?,
    };
    if made.iter().any(|(f, _)| std::fs::metadata(f).map_or(true, |m| m.len() == 0)) {
        return Err(cannot(k!("Nothing came out of that file"), "a file is missing or empty"));
    }
    match made.first() {
        Some((pdf, _)) if pictures => drawn(pdf, &|p| progress(share + p * (1.0 - share))),
        _ => Ok(made),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_text_that_would_be_garbled_gets_the_mark() {
        assert!(needs_mark("চা,10".as_bytes()));
        assert!(!needs_mark(b"tea,10"));
        assert!(!needs_mark(&[BOM, "চা".as_bytes()].concat()));
        // Not UTF-8: left to Office.
        assert!(!needs_mark(&[b'a', 0xE9, b',']));
    }

    #[test]
    fn the_original_stays_as_it_is_and_the_work_folder_goes() {
        let dir = std::env::temp_dir().join(format!("np-doc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.csv");
        std::fs::write(&file, "চা,10").unwrap();
        let mut rights = std::fs::metadata(&file).unwrap().permissions();
        rights.set_readonly(true);
        std::fs::set_permissions(&file, rights.clone()).unwrap();
        let work = WorkDir::new().unwrap();
        let own = copy(&file, &work.at("in")).unwrap();
        assert!(std::fs::read(&own).unwrap().starts_with(BOM));
        assert_eq!(std::fs::read(&file).unwrap(), "চা,10".as_bytes());
        let at = work.0.clone();
        drop(work);
        assert!(!at.exists());
        #[allow(clippy::permissions_set_readonly_false)]
        rights.set_readonly(false);
        std::fs::set_permissions(&file, rights).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn names_office_would_trip_over_arent_used() {
        assert_eq!(copy_name(Path::new(r"D:\Budget 2026.xlsx")), "Budget 2026.xlsx");
        assert_eq!(copy_name(Path::new(r"D:\a[1].xlsx")), "document.xlsx");
        assert_eq!(copy_name(Path::new(&format!(r"D:\{}.docx", "x".repeat(200)))), "document.docx");
    }

    #[test]
    fn the_bar_goes_on_but_never_reaches_the_end_by_itself() {
        let at = |s| so_far(Duration::from_secs(s));
        assert!(at(0) < 0.01 && at(5) > 0.3 && at(5) < at(20) && at(600) <= NEARLY);
    }
}
