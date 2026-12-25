//! The built-in drives and how full they are. The processor and memory are
//! in the Stats tab.

use windows::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives};
use windows::core::HSTRING;

use crate::layout::RectF;

const DRIVE_FIXED: u32 = 3;
/// The most drives shown, and the most in one column.
pub const MOST: usize = 12;
const ONE_COLUMN: usize = 5;
/// Fewer rows than this are spaced as if there were this many.
const ROWS_SPREAD: usize = 4;
const COLUMN_GAP: f32 = 12.0;
/// The room between two drives' cards, where there is some to spare.
const CARD_GAP: f32 = 5.0;
/// What a drive's name and bar need.
pub const LINE_H: f32 = 24.0;

/// A line of the tile: how full, 0..=1, and how much is free in short.
#[derive(Clone, Debug, PartialEq)]
pub struct Drive {
    pub letter: char,
    pub free: String,
    pub value: f32,
}

impl Drive {
    fn new(letter: char, free: u64, total: u64) -> Self {
        let used = total.saturating_sub(free);
        Drive { letter, free: size_text(free), value: used as f32 / total.max(1) as f32 }
    }
}

/// "812 GB", "1.2 TB".
fn size_text(bytes: u64) -> String {
    let gb = bytes as f64 / (1u64 << 30) as f64;
    if gb >= 1000.0 { format!("{:.1} TB", gb / 1024.0) } else { format!("{gb:.0} GB") }
}

/// Where each drive goes: one column for the usual few, two for more. Past
/// `MOST` there are fewer cells than drives.
pub fn cells(n: usize, area: RectF) -> Vec<RectF> {
    let n = n.min(MOST);
    let cols = if n > ONE_COLUMN { 2 } else { 1 };
    let w = (area.w - (cols - 1) as f32 * COLUMN_GAP) / cols as f32;
    let h = area.h / n.div_ceil(cols).max(ROWS_SPREAD) as f32;
    (0..n).map(|i| RectF { x: area.x + (i % cols) as f32 * (w + COLUMN_GAP), y: area.y + (i / cols) as f32 * h, w, h }).collect()
}

/// The card in a drive's cell. Many drives sit closer together.
pub fn card(cell: RectF) -> RectF {
    let gap = (cell.h - LINE_H).clamp(0.0, CARD_GAP);
    RectF { y: cell.y + gap / 2.0, h: cell.h - gap, ..cell }
}

/// What File Explorer opens to show a drive.
pub fn root(letter: char) -> String {
    format!("{letter}:\\")
}

/// The built-in drives, and those plugged in that Windows counts as such.
pub fn read() -> Vec<Drive> {
    let mask = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|i| mask & (1 << i) != 0)
        .filter_map(|i| {
            let letter = char::from(b'A' + i);
            let root = HSTRING::from(format!("{letter}:\\"));
            if unsafe { GetDriveTypeW(&root) } != DRIVE_FIXED {
                return None;
            }
            let (mut free, mut total) = (0u64, 0u64);
            unsafe { GetDiskFreeSpaceExW(&root, Some(&mut free), Some(&mut total), None) }.ok()?;
            Some(Drive::new(letter, free, total))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_short() {
        assert_eq!(size_text(500 << 30), "500 GB");
        assert_eq!(size_text(1229 << 30), "1.2 TB");
    }

    #[test]
    fn a_drive_shows_its_letter_whats_free_and_how_full_it_is() {
        let d = Drive::new('F', 100 << 30, 400 << 30);
        assert_eq!(d, Drive { letter: 'F', free: "100 GB".into(), value: 0.75 });
        // A drive that reports no size isn't a division by zero.
        assert_eq!(Drive::new('G', 0, 0).value, 0.0);
    }

    #[test]
    fn this_pcs_drives_are_listed_by_letter() {
        let letters: Vec<char> = read().iter().map(|d| d.letter).collect();
        assert!(!letters.is_empty() && letters.is_sorted());
    }

    #[test]
    fn however_many_drives_there_are_their_cells_stay_apart_and_inside() {
        let area = RectF { x: 10.0, y: 20.0, w: 120.0, h: 152.0 };
        assert!(cells(0, area).is_empty());
        for n in 1..=26 {
            let c = cells(n, area);
            assert_eq!(c.len(), n.min(MOST));
            for (i, a) in c.iter().enumerate() {
                assert!(a.h >= LINE_H && a.x >= area.x && a.y >= area.y, "{n}");
                assert!(a.x + a.w <= area.x + area.w + 0.01 && a.y + a.h <= area.y + area.h + 0.01, "{n}");
                assert!(c[..i].iter().all(|b| a.x >= b.x + b.w || a.y >= b.y + b.h - 0.01), "{n}");
            }
        }
        // Its card has room for the drive's name and bar, and stays inside.
        for n in 1..=MOST {
            assert!(cells(n, area).iter().all(|c| card(*c).h >= LINE_H && card(*c).y >= c.y && card(*c).y + card(*c).h <= c.y + c.h + 0.01), "{n}");
        }
        assert_eq!(root('D'), "D:\\");
        // The usual few have the whole width.
        assert_eq!((cells(4, area)[0].w, cells(5, area)[4].w), (120.0, 120.0));
    }
}
