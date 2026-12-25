//! Files into other formats, next to the originals, which stay as they are.

use std::fs::OpenOptions;
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Storage::FileSystem::{MOVE_FILE_FLAGS, MoveFileExW};
use windows::core::HSTRING;

use super::documents::{self, Engine, WorkDir};
use super::office::Made;
use super::pdf::{self, Page};
use super::{News, media};
use crate::events::{AppEvent, EventSender};
use crate::log;
use crate::net;
use crate::render::picture;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Picture,
    Sound,
    Video,
    Document,
    Pdf,
    Sheet,
    Slides,
}

impl Kind {
    /// Converted by Office, or from a PDF.
    pub fn is_document(self) -> bool {
        !matches!(self, Kind::Picture | Kind::Sound | Kind::Video)
    }
}

pub const SOUND: [&str; 9] = ["mp3", "m4a", "wav", "flac", "wma", "aac", "ogg", "opus", "amr"];
pub const VIDEO: [&str; 10] = ["mp4", "mov", "mkv", "avi", "wmv", "webm", "m4v", "3gp", "mts", "mpg"];

pub const DOCUMENT: [&str; 7] = ["docx", "doc", "docm", "dotx", "rtf", "odt", "txt"];
pub const SHEET: [&str; 6] = ["xlsx", "xls", "xlsm", "xlsb", "ods", "csv"];
pub const SLIDES: [&str; 6] = ["pptx", "ppt", "pptm", "ppsx", "pps", "odp"];

/// Every ending that can be converted.
pub fn endings() -> impl Iterator<Item = &'static str> {
    let of = |l: &'static [&'static str]| l.iter().copied();
    of(&picture::ENDINGS).chain(of(&SOUND)).chain(of(&VIDEO)).chain(of(&DOCUMENT)).chain(of(&SHEET)).chain(of(&SLIDES)).chain(["pdf"])
}

/// What a file can be made into.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum To {
    Png,
    Jpg,
    Pdf,
    Bmp,
    Tiff,
    Mp4,
    /// A smaller film: 720 lines.
    Mp4Small,
    Mp3,
    M4a,
    Wav,
    Flac,
    Docx,
    Rtf,
    Txt,
    Xlsx,
    /// A file for each sheet.
    Csv,
    Pptx,
}

impl To {
    pub fn label(self) -> &'static str {
        match self {
            To::Png => "PNG",
            To::Jpg => "JPG",
            To::Pdf => "PDF",
            To::Bmp => "BMP",
            To::Tiff => "TIFF",
            To::Mp4 => "MP4",
            To::Mp4Small => "MP4 720p",
            To::Mp3 => "MP3",
            To::M4a => "M4A",
            To::Wav => "WAV",
            To::Flac => "FLAC",
            To::Docx => "Word",
            To::Rtf => "RTF",
            To::Txt => crate::i18n::tr("Text"),
            To::Xlsx => "Excel",
            To::Csv => "CSV",
            To::Pptx => "PowerPoint",
        }
    }

    pub fn ending(self) -> &'static str {
        match self {
            To::Png => "png",
            To::Jpg => "jpg",
            To::Pdf => "pdf",
            To::Bmp => "bmp",
            To::Tiff => "tiff",
            To::Mp4 | To::Mp4Small => "mp4",
            To::Mp3 => "mp3",
            To::M4a => "m4a",
            To::Wav => "wav",
            To::Flac => "flac",
            To::Docx => "docx",
            To::Rtf => "rtf",
            To::Txt => "txt",
            To::Xlsx => "xlsx",
            To::Csv => "csv",
            To::Pptx => "pptx",
        }
    }
}

pub fn ending_of(path: &str) -> String {
    Path::new(path).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

pub fn kind_of(path: &str) -> Option<Kind> {
    let e = ending_of(path);
    let e = e.as_str();
    let kinds: [(&[&str], Kind); 7] = [
        (&picture::ENDINGS, Kind::Picture),
        (&SOUND, Kind::Sound),
        (&VIDEO, Kind::Video),
        (&DOCUMENT, Kind::Document),
        (&["pdf"], Kind::Pdf),
        (&SHEET, Kind::Sheet),
        (&SLIDES, Kind::Slides),
    ];
    kinds.into_iter().find(|(all, _)| all.contains(&e)).map(|(_, k)| k)
}

/// The files of the first one's kind: what is converted together.
pub fn together(files: &[String]) -> Option<(Kind, Vec<String>)> {
    let kind = files.iter().find_map(|f| kind_of(f))?;
    Some((kind, files.iter().filter(|f| kind_of(f) == Some(kind)).cloned().collect()))
}

/// What to offer for `files`, with what is on this PC: not the format they
/// already have.
pub fn offers(kind: Kind, files: &[String], engine: Option<Engine>) -> Vec<To> {
    let all: &[To] = match kind {
        Kind::Picture => &[To::Png, To::Jpg, To::Pdf, To::Tiff, To::Bmp],
        Kind::Sound => &[To::Mp3, To::M4a, To::Wav, To::Flac],
        Kind::Video => &[To::Mp4, To::Mp4Small, To::Mp3, To::Wav],
        // LibreOffice takes a PDF's text for drawings.
        Kind::Pdf if engine == Some(Engine::Libre) => &[To::Docx, To::Jpg, To::Png],
        Kind::Pdf if engine.is_some() => &[To::Docx, To::Txt, To::Jpg, To::Png],
        Kind::Pdf => &[To::Jpg, To::Png],
        _ if engine.is_none() => &[],
        Kind::Document => &[To::Pdf, To::Docx, To::Txt, To::Rtf, To::Jpg, To::Png],
        Kind::Sheet => &[To::Pdf, To::Xlsx, To::Csv],
        Kind::Slides => &[To::Pdf, To::Pptx, To::Jpg, To::Png],
    };
    let same = |to: To, file: &str| match ending_of(file).as_str() {
        "jpeg" | "jfif" => to == To::Jpg,
        "tif" => to == To::Tiff,
        e => to != To::Mp4Small && e == to.ending(),
    };
    all.iter().copied().filter(|to| !files.iter().all(|f| same(*to, f))).collect()
}

/// A name in `dir` nothing has yet: "a.png", "a (2).png", …
pub fn free_name(dir: &Path, stem: &str, ending: &str, taken: impl Fn(&Path) -> bool) -> PathBuf {
    let first = dir.join(format!("{stem}.{ending}"));
    if !taken(&first) {
        return first;
    }
    (2..).map(|n| dir.join(format!("{stem} ({n}).{ending}"))).find(|p| !taken(p)).unwrap_or(first)
}

/// Goes on with the next free name while others take them in between.
fn until_free<T>(dir: &Path, stem: &str, ending: &str, make: impl Fn(&Path) -> io::Result<T>) -> io::Result<(PathBuf, T)> {
    const TRIES: usize = 50;
    let mut last = io::Error::from(ErrorKind::AlreadyExists);
    for _ in 0..TRIES {
        let path = free_name(dir, stem, ending, Path::exists);
        match make(&path) {
            Ok(t) => return Ok((path, t)),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => last = e,
            Err(e) => return Err(e),
        }
    }
    Err(last)
}

/// Writes `bytes` to a file that wasn't there before.
pub fn write_new(dir: &Path, stem: &str, ending: &str, bytes: &[u8]) -> io::Result<PathBuf> {
    let (path, mut file) = until_free(dir, stem, ending, |p| OpenOptions::new().write(true).create_new(true).open(p))?;
    file.write_all(bytes).inspect_err(|_| {
        let _ = std::fs::remove_file(&path);
    })?;
    Ok(path)
}

/// A file being made, under a name that says so; it goes away unless it is
/// finished.
struct Unfinished(PathBuf);

impl Unfinished {
    fn begin(dir: &Path, name: &str) -> io::Result<Unfinished> {
        write_new(dir, name, "part", &[]).map(Unfinished)
    }

    /// Gives it its name; a file that has it already stays as it is.
    fn finish(self, dir: &Path, stem: &str, ending: &str) -> io::Result<PathBuf> {
        let from = HSTRING::from(self.0.as_path());
        let moved = |to: &Path| unsafe { MoveFileExW(&from, &HSTRING::from(to), MOVE_FILE_FLAGS(0)) }.map_err(io::Error::from);
        until_free(dir, stem, ending, moved).map(|(path, _)| path)
    }
}

impl Drop for Unfinished {
    fn drop(&mut self) {
        // Finished, it is no longer under this name.
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Says `what`, and notes why.
/// Logs why, in English; gives `what` (a key) in the current language.
pub fn cannot(what: &str, e: impl std::fmt::Display) -> String {
    log::debug(&format!("convert: {what}: {e}"));
    crate::i18n::tr(what).to_string()
}

const UNREADABLE: &str = k!("Windows can't read that picture");

/// The picture upright, at full size.
fn read(wic: &windows::Win32::Graphics::Imaging::IWICImagingFactory, file: &str) -> Result<(u32, u32, Vec<u8>), String> {
    picture::open(wic, Path::new(file)).and_then(|p| picture::pixels(wic, &p, u32::MAX)).map_err(|e| cannot(UNREADABLE, e))
}

/// A picture file's new bytes.
fn picture_bytes(files: &[String], to: To, stop: &AtomicBool, progress: &dyn Fn(f32)) -> Result<Vec<u8>, String> {
    let wic = picture::factory().map_err(|e| cannot(k!("Windows' picture support is missing"), e))?;
    let format = match to {
        To::Jpg | To::Pdf => picture::Format::Jpeg,
        To::Bmp => picture::Format::Bmp,
        To::Tiff => picture::Format::Tiff,
        _ => picture::Format::Png,
    };
    let encode = |file: &String| -> Result<Page, String> {
        let (w, h, px) = read(&wic, file)?;
        let jpeg = picture::encode(&wic, w, h, &px, format).map_err(|e| cannot(k!("That picture couldn't be written"), e))?;
        Ok(Page { jpeg, size: (w, h) })
    };
    if to != To::Pdf {
        return files.first().ok_or_else(|| crate::i18n::tr(UNREADABLE).to_string()).and_then(encode).map(|p| p.jpeg);
    }
    let mut pages = Vec::new();
    for (i, f) in files.iter().enumerate() {
        if stop.load(Ordering::Relaxed) {
            return Err(String::new());
        }
        // Which one it is matters among many.
        let named = |why: String| format!("{why}: {}", Path::new(f).file_name().unwrap_or_default().to_string_lossy());
        pages.push(encode(f).map_err(|e| if files.len() > 1 { named(e) } else { e })?);
        progress((i + 1) as f32 / files.len() as f32);
    }
    Ok(pdf::write(&pages))
}

const NO_ROOM: &str = k!("That folder can't be written to");

/// A name Windows takes: sheets may be called things files may not.
fn cleaned(name: &str) -> String {
    let ok = |c: char| !c.is_control() && !"<>:\"/\\|?*".contains(c);
    let name: String = name.chars().map(|c| if ok(c) { c } else { '_' }).collect();
    name.trim().trim_end_matches('.').to_string()
}

/// A folder called `name` that wasn't there before.
fn new_folder(dir: &Path, name: &str) -> io::Result<PathBuf> {
    free_folder(dir, name, |p| std::fs::create_dir(p))
}

/// Does `make` with the first free name for a folder: "a", "a (2)", …
fn free_folder(dir: &Path, name: &str, make: impl Fn(&Path) -> io::Result<()>) -> io::Result<PathBuf> {
    let names = std::iter::once(name.to_string()).chain((2..).map(|n| format!("{name} ({n})")));
    for path in names.map(|n| dir.join(n)).take(1000) {
        match make(&path) {
            // (Moving onto a folder is "access denied".)
            Err(_) if path.exists() => {}
            done => return done.map(|()| path),
        }
    }
    Err(io::Error::from(ErrorKind::AlreadyExists))
}

/// Puts what was made next to the original: one file, or a folder of them
/// ("report 01.png", "prices - May.csv").
fn place(made: &[Made], dir: &Path, stem: &str, ending: &str, stop: &AtomicBool) -> io::Result<PathBuf> {
    if let [(one, _)] = made {
        let part = Unfinished::begin(dir, &format!("{stem}.{ending}"))?;
        std::fs::copy(one, &part.0)?;
        return part.finish(dir, stem, ending);
    }
    // Under a name that says it isn't finished, until it is.
    let folder = new_folder(dir, &format!("{stem}.part"))?;
    let digits = made.len().to_string().len();
    let fill = || {
        for (i, (file, name)) in made.iter().enumerate() {
            if stop.load(Ordering::Relaxed) {
                return Err(io::Error::from(ErrorKind::Interrupted));
            }
            let own = if name.is_empty() { format!("{stem} {:0digits$}", i + 1) } else { format!("{stem} - {}", cleaned(name)) };
            std::fs::copy(file, free_name(&folder, &own, ending, Path::exists))?;
        }
        let from = HSTRING::from(folder.as_path());
        free_folder(dir, stem, |to| unsafe { MoveFileExW(&from, &HSTRING::from(to), MOVE_FILE_FLAGS(0)) }.map_err(io::Error::from))
    };
    fill().inspect_err(|_| {
        let _ = std::fs::remove_dir_all(&folder);
    })
}

/// One new file from `files` (several pictures become one PDF).
fn make(files: &[String], kind: Kind, to: To, stop: &AtomicBool, progress: &(dyn Fn(f32) + Sync)) -> Result<String, String> {
    let first = Path::new(&files[0]);
    let (dir, stem) = first.parent().zip(first.file_stem()).ok_or(crate::i18n::tr("That file has no name"))?;
    let stem = stem.to_string_lossy();
    if kind.is_document() {
        let work = WorkDir::new().map_err(|e| cannot(k!("There is no room to work in"), e))?;
        let made = documents::make(first, kind, to, &work, stop, progress)?;
        if stop.load(Ordering::Relaxed) || made.is_empty() {
            return Err(if made.is_empty() { crate::i18n::tr("Nothing came out of that file").into() } else { String::new() });
        }
        let placed = place(&made, dir, &stem, to.ending(), stop).map(|p| p.to_string_lossy().into_owned());
        return placed.map_err(|e| if e.kind() == ErrorKind::Interrupted { String::new() } else { cannot(NO_ROOM, e) });
    }
    let part = Unfinished::begin(dir, &format!("{stem}.{}", to.ending())).map_err(|e| cannot(NO_ROOM, e))?;
    match kind {
        Kind::Picture => std::fs::write(&part.0, picture_bytes(files, to, stop, progress)?).map_err(|e| cannot(NO_ROOM, e))?,
        _ => media::convert(first, &part.0, to, stop, progress)?,
    }
    let done = part.finish(dir, &stem, to.ending()).map_err(|e| cannot(NO_ROOM, e))?;
    Ok(done.to_string_lossy().into_owned())
}

/// How a job went.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Outcome {
    pub made: Vec<String>,
    /// The files that couldn't be converted, and why the first one couldn't.
    pub failed: Vec<String>,
    pub why: String,
    pub stopped: bool,
}

/// Converts `files` one after another (pictures into one PDF together). One
/// that can't be converted doesn't keep the others from it.
pub fn convert(files: &[String], kind: Kind, to: To, stop: &AtomicBool, progress: &(dyn Fn(f32) + Sync)) -> Outcome {
    let jobs: Vec<&[String]> = if to == To::Pdf && kind == Kind::Picture { vec![files] } else { files.chunks(1).collect() };
    let mut out = Outcome::default();
    for (i, job) in jobs.iter().enumerate() {
        let part = |p: f32| progress((i as f32 + p) / jobs.len() as f32);
        let done = if stop.load(Ordering::Relaxed) { Err(String::new()) } else { make(job, kind, to, stop, &part) };
        match done {
            Ok(file) => out.made.push(file),
            // Stopped.
            Err(why) if why.is_empty() => {
                out.stopped = true;
                break;
            }
            Err(why) => {
                if out.failed.is_empty() {
                    out.why = why;
                }
                out.failed.push(job[0].clone());
            }
        }
        part(1.0);
    }
    out
}

/// The job going on, to stop it when the app ends.
static RUNNING: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);

fn running() -> std::sync::MutexGuard<'static, Option<Arc<AtomicBool>>> {
    RUNNING.lock().unwrap_or_else(|e| e.into_inner())
}

/// Stops what is running and waits (not for long) until its unfinished file
/// is gone.
pub fn end() {
    const WAIT: Duration = Duration::from_secs(3);
    let since = Instant::now();
    if let Some(stop) = running().as_ref() {
        stop.store(true, Ordering::Relaxed);
    }
    while running().is_some() && since.elapsed() < WAIT {
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Runs a job in the background, telling `tx` how it goes. The flag stops it.
pub fn start(job: u64, files: Vec<String>, kind: Kind, to: To, tx: EventSender) -> Arc<AtomicBool> {
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    *running() = Some(stop.clone());
    net::spawn("convert", move || {
        let tell = std::sync::Mutex::new((tx.clone(), 0.0f32));
        let progress = |part: f32| {
            // A hundred steps are plenty.
            if let Ok(mut t) = tell.lock() {
                if part - t.1 >= 0.01 {
                    t.1 = part;
                    t.0.send(AppEvent::Tool(News::Progress { job, part }));
                }
            }
        };
        let outcome = convert(&files, kind, to, &flag, &progress);
        *running() = None;
        tx.send(AppEvent::Tool(News::Converted { job, outcome }));
    });
    stop
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn files_are_told_apart_by_their_endings() {
        assert_eq!(kind_of("D:\\a.JPG"), Some(Kind::Picture));
        assert_eq!(kind_of("D:\\a.flac"), Some(Kind::Sound));
        assert_eq!(kind_of("D:\\a.mkv"), Some(Kind::Video));
        assert_eq!(kind_of("D:\\a.DOCX"), Some(Kind::Document));
        assert_eq!(kind_of("D:\\a.pdf"), Some(Kind::Pdf));
        assert_eq!(kind_of("D:\\a.csv"), Some(Kind::Sheet));
        assert_eq!(kind_of("D:\\a.ppt"), Some(Kind::Slides));
        assert_eq!(kind_of("D:\\a.exe"), None);
        assert!(endings().all(|e| kind_of(&format!("a.{e}")).is_some()));
        assert_eq!(kind_of("D:\\folder"), None);
    }

    #[test]
    fn a_mixed_lot_goes_by_the_first_that_can_be_converted() {
        let (k, f) = together(&s(&["x.zip", "a.png", "b.mp3", "c.jpg"])).unwrap();
        assert_eq!((k, f), (Kind::Picture, s(&["a.png", "c.jpg"])));
        assert!(together(&s(&["x.zip"])).is_none());
    }

    #[test]
    fn the_format_it_already_has_is_not_offered() {
        let offers = |k, f: &[&str]| offers(k, &s(f), Some(Engine::Office));
        assert!(!offers(Kind::Picture, &["a.jpeg"]).contains(&To::Jpg));
        assert!(offers(Kind::Picture, &["a.jpeg", "b.png"]).contains(&To::Jpg));
        assert_eq!(offers(Kind::Document, &["a.docx"]), [To::Pdf, To::Txt, To::Rtf, To::Jpg, To::Png]);
        assert!(offers(Kind::Document, &["a.doc"]).contains(&To::Docx));
        let film = offers(Kind::Video, &["a.mp4"]);
        assert!(!film.contains(&To::Mp4) && film.contains(&To::Mp4Small) && film.contains(&To::Mp3));
    }

    #[test]
    fn without_an_office_only_what_windows_can_do_is_offered() {
        assert_eq!(offers(Kind::Pdf, &s(&["a.pdf"]), None), [To::Jpg, To::Png]);
        assert!(offers(Kind::Document, &s(&["a.docx"]), None).is_empty());
        assert!(!offers(Kind::Picture, &s(&["a.webp"]), None).is_empty());
        assert!(offers(Kind::Pdf, &s(&["a.pdf"]), Some(Engine::Libre)).contains(&To::Docx));
    }

    #[test]
    fn several_results_get_a_folder_of_their_own() {
        let dir = std::env::temp_dir().join(format!("np-place-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("in")).unwrap();
        let go = AtomicBool::new(false);
        let made = |names: &[&str]| -> Vec<Made> {
            let file = |(i, n): (usize, &&str)| {
                let p = dir.join("in").join(format!("{i}"));
                std::fs::write(&p, [i as u8]).unwrap();
                (p, n.to_string())
            };
            names.iter().enumerate().map(file).collect()
        };
        assert_eq!(place(&made(&["Only"]), &dir, "a", "csv", &go).unwrap(), dir.join("a.csv"));
        let pages = place(&made(&[""; 10]), &dir, "a", "png", &go).unwrap();
        assert!(pages == dir.join("a") && pages.join("a 01.png").exists() && pages.join("a 10.png").exists());
        // Names files can't have, and two that end up the same.
        let sheets = place(&made(&["In|Out", "In\"Out"]), &dir, "a", "csv", &go).unwrap();
        assert_eq!(sheets, dir.join("a (2)"));
        assert!(sheets.join("a - In_Out.csv").exists() && sheets.join("a - In_Out (2).csv").exists());
        // Stopped: no half-filled folder stays.
        go.store(true, Ordering::Relaxed);
        assert!(place(&made(&["", ""]), &dir, "b", "png", &go).is_err());
        assert!(std::fs::read_dir(&dir).unwrap().flatten().all(|f| !f.file_name().to_string_lossy().starts_with('b')));
        assert!(std::fs::read_dir(&dir).unwrap().flatten().all(|f| !f.file_name().to_string_lossy().contains(".part")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nothing_is_ever_written_over() {
        let d = Path::new("D:\\x");
        assert_eq!(free_name(d, "a", "png", |_| false), d.join("a.png"));
        let taken = [d.join("a.png"), d.join("a (2).png")];
        assert_eq!(free_name(d, "a", "png", |p| taken.contains(&p.to_path_buf())), d.join("a (3).png"));
    }

    #[test]
    fn a_name_taken_meanwhile_is_left_alone() {
        let dir = std::env::temp_dir().join(format!("np-taken-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let part = Unfinished::begin(&dir, "a.png").unwrap();
        std::fs::write(&part.0, b"new").unwrap();
        // Someone else saves under the name while it is being made.
        let taken = dir.join("a.png");
        let raced = std::cell::Cell::new(false);
        let (path, ()) = until_free(&dir, "a", "png", |p| {
            if !raced.replace(true) {
                std::fs::write(&taken, b"theirs").unwrap();
            }
            unsafe { MoveFileExW(&HSTRING::from(part.0.as_path()), &HSTRING::from(p), MOVE_FILE_FLAGS(0)) }.map_err(io::Error::from)
        })
        .unwrap();
        assert_eq!((std::fs::read(&taken).unwrap(), std::fs::read(&path).unwrap()), (b"theirs".to_vec(), b"new".to_vec()));
        let again = Unfinished::begin(&dir, "a.png").unwrap().finish(&dir, "a", "png").unwrap();
        assert!(again.ends_with("a (3).png"));
        // Never finished: gone.
        let p = Unfinished::begin(&dir, "b.png").unwrap();
        let name = p.0.clone();
        drop(p);
        assert!(!name.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pictures_are_converted_beside_the_originals() {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        }
        let dir = std::env::temp_dir().join(format!("np-convert-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let wic = picture::factory().unwrap();
        let files: Vec<String> = ["a.png", "b.png"]
            .map(|n| {
                let p = dir.join(n);
                std::fs::write(&p, picture::encode(&wic, 2, 1, &[9, 9, 9, 255, 0, 0, 0, 0], picture::Format::Png).unwrap()).unwrap();
                p.to_string_lossy().into_owned()
            })
            .to_vec();
        let go = AtomicBool::new(false);
        let made = convert(&files, Kind::Picture, To::Jpg, &go, &|_| {}).made;
        assert_eq!(made.len(), 2);
        assert!(std::fs::read(&made[0]).unwrap().starts_with(&[0xFF, 0xD8]));
        let one = convert(&files, Kind::Picture, To::Pdf, &go, &|_| {}).made;
        assert_eq!(one.len(), 1);
        assert!(std::fs::read(&one[0]).unwrap().windows(8).any(|w| w == b"/Count 2"));
        // Stopped: nothing new, and no message.
        // A bad one in the middle: the others are made, and it is named.
        let bad = dir.join("bad.png");
        std::fs::write(&bad, b"no picture").unwrap();
        let mixed = [files[0].clone(), bad.to_string_lossy().into_owned(), files[1].clone()];
        let o = convert(&mixed, Kind::Picture, To::Bmp, &go, &|_| {});
        assert_eq!((o.made.len(), o.failed.as_slice(), o.why.as_str()), (2, &mixed[1..2], UNREADABLE));
        let o = convert(&mixed, Kind::Picture, To::Pdf, &go, &|_| {});
        assert!(o.made.is_empty() && o.why.ends_with("bad.png"));
        go.store(true, Ordering::Relaxed);
        assert_eq!(convert(&files, Kind::Picture, To::Jpg, &go, &|_| {}), Outcome { stopped: true, ..Default::default() });
        assert!(files.iter().all(|f| Path::new(f).exists()));
        let left = std::fs::read_dir(&dir).unwrap().flatten().any(|f| f.path().extension().is_some_and(|e| e == "part"));
        assert!(!left, "an unfinished file stayed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Needs Microsoft Office; NP_DOCS is a folder with a.docx, a.pdf, b.xlsx,
    /// c.pptx, lockeda.docx, locked.xlsx and lockedc.pptx.
    #[test]
    #[ignore]
    fn office_converts_documents() {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        }
        let dir = PathBuf::from(std::env::var("NP_DOCS").expect("NP_DOCS"));
        std::fs::write(dir.join("n.csv"), "চা,10\nকফি,20\n").unwrap();
        std::fs::write(dir.join("n.txt"), "চা and coffee\n").unwrap();
        let go = AtomicBool::new(false);
        let run = |file: &str, to: To| {
            let since = Instant::now();
            let path = dir.join(file).to_string_lossy().into_owned();
            let before = std::fs::read(&path).unwrap();
            let kind = kind_of(&path).unwrap();
            let o = convert(&[path.clone()], kind, to, &go, &|_| {});
            assert_eq!(std::fs::read(&path).unwrap(), before, "{file} was changed");
            let name = |p: &String| Path::new(p).file_name().unwrap().to_string_lossy().into_owned();
            println!("{file} -> {}: {:?} {} ({} ms)", to.label(), o.made.iter().map(name).collect::<Vec<_>>(), o.why, since.elapsed().as_millis());
            o
        };
        let pairs = [
            ("a.docx", To::Pdf), ("a.docx", To::Txt), ("a.docx", To::Rtf), ("a.docx", To::Jpg), ("n.txt", To::Docx),
            ("a.pdf", To::Docx), ("a.pdf", To::Txt), ("a.pdf", To::Png),
            ("b.xlsx", To::Pdf), ("b.xlsx", To::Csv), ("n.csv", To::Xlsx),
            ("c.pptx", To::Pdf), ("c.pptx", To::Png), ("b.pdf", To::Jpg),
        ];
        for (file, to) in pairs {
            assert_eq!(run(file, to).made.len(), 1, "{file}");
        }
        for file in ["lockeda.docx", "locked.xlsx", "lockedc.pptx"] {
            assert_eq!(run(file, To::Pdf).why, super::super::pages::LOCKED);
        }
        // Stopped while Word is at it.
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(700));
                go.store(true, Ordering::Relaxed);
            });
            let o = run("a.pdf", To::Docx);
            assert!(o.stopped && o.made.is_empty());
        });
    }
}
