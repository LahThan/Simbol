//! Files by name from Windows' own search index, asked directly.

use std::ffi::c_void;
use std::sync::mpsc::{Receiver, Sender, channel};

use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree};
use windows::Win32::System::Search::{
    DB_S_ENDOFROWSET, DBACCESSOR_ROWDATA, DBBINDING, DBMEMOWNER_CLIENTOWNED, DBPART_STATUS, DBPART_VALUE, DBSTATUS_S_OK, DBTYPE_WSTR, HACCESSOR,
    IAccessor, ICommandText, IDBCreateCommand, IDBCreateSession, IDBInitialize, IDataInitialize, IRowset, MSDAINITIALIZE,
};
use windows::core::{GUID, HSTRING, IUnknown, Interface, Result, w};

use super::{News, split_path, typed_path};
use crate::events::{AppEvent, EventSender};
use crate::log;
use crate::ui::field::MAX_TEXT;

/// Rows looked through at most, and files kept.
const ROWS: usize = 800;
const KEEP: usize = 40;
const BATCH: usize = 64;
/// A path's room in a row, in UTF-16 units.
const PATH_UNITS: usize = 1024;
/// "The provider's own language": `DBGUID_DEFAULT`.
const DEFAULT_DIALECT: GUID = GUID::from_u128(0xc8b521fb_5cf3_11ce_ade5_00aa0044773d);

/// Signs inside words that aren't letters by themselves: accents, and what
/// joins consonants or changes tones in Bengali, Hindi, Thai and others.
fn joins(c: char) -> bool {
    let n = u32::from(c);
    match n {
        0x0300..=0x036F | 0x0E47..=0x0E4E | 0x1039..=0x103A | 0x17D2 | 0x200C..=0x200D => true,
        // Every Indian script has them at the same place in its block.
        0x0900..=0x0DFF => matches!(n & 0x7F, 0x3C | 0x4D),
        _ => false,
    }
}

/// The words of `query` that can be asked for: letters, digits and the signs
/// in words only, so nothing typed can change the question.
fn words(query: &str) -> Vec<String> {
    query.split(|c: char| !c.is_alphanumeric() && !joins(c)).filter(|w| !w.is_empty()).map(str::to_lowercase).collect()
}

/// The question for the index, or `None` when too little was typed.
fn question(query: &str) -> Option<String> {
    // The field has room for a long path; that many words would be too much
    // to ask for.
    let query: String = query.chars().take(MAX_TEXT).collect();
    let words = words(&query);
    if words.iter().map(|w| w.chars().count()).max()? < 2 {
        return None;
    }
    let all = words.iter().map(|w| format!("\"{w}*\"")).collect::<Vec<_>>().join(" AND ");
    Some(format!(
        "SELECT TOP {ROWS} System.ItemUrl FROM SystemIndex WHERE SCOPE='file:' AND CONTAINS(System.FileName,'{all}') ORDER BY System.DateModified DESC"
    ))
}

/// The file a `file:` URL from the index is, as "C:\folder\name".
///
/// Not `System.ItemPathDisplay`: that one has the folders' shown names, and
/// on a Windows in another language "C:\Users\me\Desktop" shows as
/// "C:\Kullanıcılar\me\Masaüstü", which can't be opened (#119). The URL
/// keeps the real names, unencoded ("file:C:/a b/#1 100%.txt").
fn path_of(url: &str) -> Option<String> {
    let rest = url.get(..5).filter(|head| head.eq_ignore_ascii_case("file:")).map(|_| &url[5..])?;
    let path = rest.replace('/', "\\");
    let b = path.as_bytes();
    (b.len() > 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\').then_some(path)
}

/// Folders full of files nobody looks for by hand.
fn worth_showing(path: &str) -> bool {
    const SKIP: [&str; 8] = ["node_modules", "appdata", "__pycache__", "site-packages", "$recycle.bin", "winsxs", "programdata", "target"];
    let (name, dir) = split_path(path);
    path.contains(":\\")
        && !name.starts_with(['.', '~'])
        && !dir.split('\\').any(|part| part.starts_with('.') || SKIP.iter().any(|s| part.eq_ignore_ascii_case(s)))
}

/// One row as the index fills it in.
#[repr(C)]
struct Row {
    status: u32,
    path: [u16; PATH_UNITS],
}

struct Index(IDBCreateCommand);

impl Index {
    fn open() -> Result<Index> {
        unsafe {
            let init: IDataInitialize = CoCreateInstance(&MSDAINITIALIZE, None, CLSCTX_INPROC_SERVER)?;
            let mut source: Option<IUnknown> = None;
            init.GetDataSource(
                None,
                CLSCTX_INPROC_SERVER.0,
                w!("provider=Search.CollatorDSO.1;EXTENDED PROPERTIES=\"Application=Windows\""),
                &IDBInitialize::IID,
                &mut source,
            )?;
            let source: IDBInitialize = source.ok_or_else(windows::core::Error::empty)?.cast()?;
            source.Initialize()?;
            let session = source.cast::<IDBCreateSession>()?.CreateSession(None, &IDBCreateCommand::IID)?;
            Ok(Index(session.cast()?))
        }
    }

    fn paths(&self, sql: &str) -> Result<Vec<String>> {
        unsafe {
            let command: ICommandText = self.0.CreateCommand(None, &ICommandText::IID)?.cast()?;
            command.SetCommandText(&DEFAULT_DIALECT, &HSTRING::from(sql))?;
            let mut rows: Option<IUnknown> = None;
            command.Execute(None, &IRowset::IID, None, None, Some(&mut rows))?;
            let Some(rows) = rows else { return Ok(Vec::new()) };
            let rows: IRowset = rows.cast()?;
            let accessor: IAccessor = rows.cast()?;
            let bind = DBBINDING {
                iOrdinal: 1,
                obStatus: std::mem::offset_of!(Row, status),
                obValue: std::mem::offset_of!(Row, path),
                dwPart: (DBPART_VALUE.0 | DBPART_STATUS.0) as u32,
                dwMemOwner: DBMEMOWNER_CLIENTOWNED.0 as u32,
                cbMaxLen: PATH_UNITS * 2,
                wType: DBTYPE_WSTR.0 as u16,
                ..Default::default()
            };
            let mut h = HACCESSOR::default();
            accessor.CreateAccessor(DBACCESSOR_ROWDATA.0 as u32, 1, &bind, size_of::<Row>(), &mut h, None)?;
            let found = read_rows(&rows, h);
            let _ = accessor.ReleaseAccessor(h, None);
            found
        }
    }
}

unsafe fn read_rows(rows: &IRowset, accessor: HACCESSOR) -> Result<Vec<String>> {
    let mut out = Vec::new();
    let mut row = Box::new(Row { status: 0, path: [0; PATH_UNITS] });
    while out.len() < KEEP {
        let (mut got, mut list) = (0usize, std::ptr::null_mut::<usize>());
        let end = unsafe { (Interface::vtable(rows).GetNextRows)(Interface::as_raw(rows), 0, 0, BATCH as isize, &mut got, &mut list) };
        end.ok()?;
        if got > 0 && !list.is_null() {
            // SAFETY: the provider allocated `got` row handles at `list`.
            let handles = unsafe { std::slice::from_raw_parts(list, got) };
            for handle in handles {
                let filled = unsafe { rows.GetData(*handle, accessor, (&raw mut *row).cast::<c_void>()) };
                if filled.is_ok() && row.status == DBSTATUS_S_OK.0 as u32 {
                    let n = row.path.iter().position(|c| *c == 0).unwrap_or(PATH_UNITS);
                    let url = String::from_utf16_lossy(&row.path[..n]);
                    if let Some(path) = path_of(&url).filter(|p| worth_showing(p))
                        && out.len() < KEEP
                    {
                        out.push(path);
                    }
                }
            }
            unsafe {
                let _ = rows.ReleaseRows(got, list, std::ptr::null(), std::ptr::null_mut(), std::ptr::null_mut());
                CoTaskMemFree(Some(list.cast()));
            }
        }
        if got == 0 || end == DB_S_ENDOFROWSET {
            break;
        }
    }
    Ok(out)
}

/// What is at the path that was typed, or `None` when that is no path. Windows
/// is asked for the path itself, as its index leaves out many folders.
fn at_path(query: &str) -> Option<Vec<String>> {
    let path = typed_path(query)?;
    Some(if std::path::Path::new(&path).exists() { vec![path] } else { Vec::new() })
}

/// Asks the index from its own thread; of questions asked in a hurry only
/// the last is answered.
pub struct Files(Sender<(u64, String)>);

impl Files {
    pub fn start(tx: EventSender) -> Files {
        let (ask, asked) = channel();
        let spawned = std::thread::Builder::new().name("search-files".into()).spawn(move || run(&asked, &tx));
        if let Err(e) = spawned {
            log::debug(&format!("file search thread failed: {e}"));
        }
        Files(ask)
    }

    pub fn ask(&self, number: u64, query: &str) {
        // A dead thread means no files; apps and settings still work.
        let _ = self.0.send((number, query.to_string()));
    }
}

fn run(asked: &Receiver<(u64, String)>, tx: &EventSender) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let mut index: Option<Index> = None;
    while let Ok(first) = asked.recv() {
        let (number, query) = asked.try_iter().last().unwrap_or(first);
        let paths = match (at_path(&query), question(&query)) {
            (Some(there), _) => Some(there),
            (None, None) => Some(Vec::new()),
            (None, Some(sql)) => look(&mut index, &sql).inspect_err(|e| log::debug(&format!("file search failed: {e}"))).ok(),
        };
        tx.send(AppEvent::Search(News::Files { asked: number, paths }));
    }
}

/// Asks once more with a new connection when the old one is broken (the
/// search service was restarted).
fn look(index: &mut Option<Index>, sql: &str) -> Result<Vec<String>> {
    if let Some(i) = index {
        if let Ok(found) = i.paths(sql) {
            return Ok(found);
        }
    }
    *index = None;
    let fresh = Index::open()?;
    let found = fresh.paths(sql)?;
    *index = Some(fresh);
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_typed_path_is_found_only_when_something_is_there() {
        let exe = std::env::current_exe().unwrap();
        let (file, folder) = (exe.display().to_string(), exe.parent().unwrap().display().to_string());
        assert_eq!(at_path(&format!("\"{file}\"")), Some(vec![file.clone()]));
        assert_eq!(at_path(&folder.replace('\\', "/")), Some(vec![folder]));
        assert_eq!(at_path(&format!("{file}.nothing")), Some(Vec::new()));
        assert_eq!(at_path("report"), None);
    }

    #[test]
    fn a_long_text_asks_for_no_more_than_its_start() {
        let long = "word ".repeat(200);
        assert_eq!(question(&long), question(&long[..MAX_TEXT]));
    }

    #[test]
    fn what_is_typed_cannot_change_the_question() {
        let q = question("a' OR 1=1 --\"*").unwrap_or_default();
        assert!(q.is_empty() || !q.contains("1=1"));
        let q = question("o'neil \"x\" report%").unwrap();
        assert!(q.contains("CONTAINS(System.FileName,'\"o*\" AND \"neil*\" AND \"x*\" AND \"report*\"')"));
    }

    #[test]
    fn joined_letters_stay_one_word() {
        assert_eq!(words("ক্যালেন্ডার হিন্দী"), ["ক্যালেন্ডার", "হিন্দী"]);
        assert_eq!(words("हिन्दी.txt"), ["हिन्दी", "txt"]);
        assert_eq!(words("cafe\u{301} menu"), ["cafe\u{301}", "menu"]);
    }

    #[test]
    fn one_letter_is_too_little_to_ask_for() {
        assert_eq!(question("a"), None);
        assert_eq!(question("  '' "), None);
        assert!(question("re").is_some());
    }

    #[test]
    fn the_index_is_asked_for_real_paths_not_shown_names() {
        let q = question("report").unwrap();
        assert!(q.contains("SELECT TOP 800 System.ItemUrl FROM"), "{q}");
        assert!(!q.contains("ItemPathDisplay"));
    }

    #[test]
    fn a_file_url_becomes_the_path_to_open() {
        assert_eq!(path_of("file:C:/Users/Public/Desktop/Brave.lnk").as_deref(), Some("C:\\Users\\Public\\Desktop\\Brave.lnk"));
        assert_eq!(path_of("FILE:D:/a b/#1 100% ü.txt").as_deref(), Some("D:\\a b\\#1 100% ü.txt"));
        for no in ["file://server/share/a.txt", "mapi://x", "file:", "file:C:", "C:/a.txt", "fıle:C:/a.txt", ""] {
            assert_eq!(path_of(no), None, "{no:?}");
        }
    }

    #[test]
    fn files_programs_keep_for_themselves_are_left_out() {
        assert!(worth_showing("D:\\work\\report.docx"));
        assert!(!worth_showing("D:\\x\\node_modules\\a\\readme.md"));
        assert!(!worth_showing("C:\\Users\\me\\AppData\\Local\\a.txt"));
        assert!(!worth_showing("D:\\x\\.git\\config"));
        assert!(!worth_showing("D:\\x\\~$report.docx"));
        assert!(!worth_showing("mail item"));
    }

    /// Live check (run with --ignored): the index answers. Counts only.
    #[test]
    #[ignore]
    fn index_answers_on_this_pc() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let mut index = None;
        for q in ["re", "read", "pic"] {
            let t = std::time::Instant::now();
            let found = look(&mut index, &question(q).unwrap()).expect("index");
            println!("{q}: {} files in {} ms", found.len(), t.elapsed().as_millis());
        }
    }
}
