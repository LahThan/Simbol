//! The File shelf: files dropped on the island wait here until they are
//! dragged out again. Only where they are is kept (`data\shelf.json`); the
//! files themselves stay where they were.

pub mod drop;
pub mod panel;

use std::io::ErrorKind;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};

use crate::events::{AppEvent, EventSender};
use crate::log;
use crate::taskbar::icons::{icon_pixels, thumbnail_pixels};

pub const MOST: usize = 60;
/// Pictures are kept at this size (px) and drawn smaller.
const PICTURE_PX: i32 = 112;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub path: String,
    /// It was dragged out: when it is gone, it was moved.
    #[serde(default)]
    pub out: bool,
}

impl Item {
    pub fn name(&self) -> String {
        // A whole drive has no name of its own.
        Path::new(&self.path).file_name().map_or_else(|| self.path.clone(), |n| n.to_string_lossy().into_owned())
    }
}

/// What is kept.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Shelf {
    pub items: Vec<Item>,
    /// Dragged out, files are moved as with cut and paste; otherwise they are
    /// copied, and stay here for the next place.
    pub moves: bool,
}

/// News from a drag over the island, and from the background.
#[derive(Debug)]
pub enum News {
    /// Files are over the island, at a point of the screen. `convert`: some
    /// of them can be converted.
    Over { x: i32, y: i32, convert: bool },
    Left,
    Dropped { files: Vec<String>, x: i32, y: i32, convert: bool },
    /// Those looked for, and whether they are still there.
    Looked(Vec<(String, bool)>),
    Picture { of: String, size: (u32, u32), pixels: Vec<u8> },
}

pub fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// The list with `files` at its end, without doubles; false: not all fit.
pub fn with(list: &[Item], files: &[String]) -> (Vec<Item>, bool) {
    let mut out = list.to_vec();
    for f in files {
        // Dropped again: it is wanted again.
        if let Some(i) = out.iter_mut().find(|i| same(&i.path, f)) {
            i.out = false;
        } else if out.len() < MOST {
            out.push(Item { path: f.clone(), out: false });
        } else {
            return (out, false);
        }
    }
    (out, true)
}

/// Those that were dragged out and aren't there any more were moved.
pub fn without_moved(list: &[Item], looked: &[(String, bool)]) -> Vec<Item> {
    let gone = |i: &Item| looked.iter().any(|(p, there)| !there && same(p, &i.path));
    list.iter().filter(|i| !(i.out && gone(i))).cloned().collect()
}

fn is_there(path: &str) -> bool {
    !matches!(std::fs::symlink_metadata(path), Err(e) if e.kind() == ErrorKind::NotFound)
}

/// Looks in the background (after `wait`) whether files are still there, and
/// for pictures of those in `bare`.
fn look(all: Vec<String>, bare: Vec<String>, wait: Duration, tx: EventSender) {
    let spawned = std::thread::Builder::new().name("shelf".into()).spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        std::thread::sleep(wait);
        let looked = all.into_iter().map(|p| (is_there(&p), p)).map(|(there, p)| (p, there)).collect();
        tx.send(AppEvent::Shelf(News::Looked(looked)));
        for of in bare {
            match thumbnail_pixels(&of, PICTURE_PX).or_else(|_| icon_pixels(&of, PICTURE_PX)) {
                Ok((w, h, pixels)) => tx.send(AppEvent::Shelf(News::Picture { of, size: (w, h), pixels })),
                Err(e) => log::debug(&format!("shelf: no picture: {e}")),
            }
        }
    });
    if let Err(e) = spawned {
        log::debug(&format!("shelf thread failed: {e}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    fn paths(l: &[Item]) -> Vec<&str> {
        l.iter().map(|i| i.path.as_str()).collect()
    }

    #[test]
    fn files_are_there_once_and_not_more_than_fit() {
        let (a, all) = with(&[], &s(&["D:/a.txt", "D:/b.txt", "d:/A.TXT"]));
        assert_eq!((paths(&a), all), (vec!["D:/a.txt", "D:/b.txt"], true));
        let many: Vec<String> = (0..MOST + 1).map(|i| format!("{i}")).collect();
        let (b, all) = with(&[], &many);
        assert_eq!((b.len(), all), (MOST, false));
        // One that is there already still counts as taken.
        assert!(with(&b, &s(&["3"])).1);
    }

    #[test]
    fn only_those_dragged_out_leave_when_they_are_gone() {
        let item = |p: &str, out| Item { path: p.into(), out };
        let list = [item("moved", true), item("copied", true), item("on a stick", false)];
        let looked = [("moved".to_string(), false), ("copied".into(), true), ("on a stick".into(), false)];
        assert_eq!(paths(&without_moved(&list, &looked)), ["copied", "on a stick"]);
        // Dropped on the shelf again before it was looked for.
        let (again, _) = with(&list, &s(&["moved"]));
        assert_eq!(without_moved(&again, &looked).len(), 3);
    }

    #[test]
    fn files_are_found_or_not() {
        assert!(is_there(&std::env::temp_dir().to_string_lossy()));
        assert!(!is_there(&kept_name()));
    }

    fn kept_name() -> String {
        crate::kept::test_file("shelf-none").to_string_lossy().into_owned()
    }

    #[test]
    fn names_are_the_last_part() {
        let name = |p: &str| Item { path: p.into(), out: false }.name();
        assert_eq!((name("D:/x/holiday.png").as_str(), name("D:/").as_str()), ("holiday.png", "D:/"));
    }
}
