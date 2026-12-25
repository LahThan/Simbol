//! The Notes tab: short notes, kept in `data\notes.json` by themselves.

pub mod panel;

use serde::{Deserialize, Serialize};

/// The most notes there are.
pub const MOST: usize = 100;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Note {
    pub text: String,
    /// When it was last written in (ms since 1970).
    pub at_ms: i64,
}

impl Note {
    pub fn is_blank(&self) -> bool {
        self.text.trim().is_empty()
    }

    /// Its first line with something in it.
    pub fn title(&self) -> &str {
        self.text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or(crate::i18n::tr("New note"))
    }
}

/// Without the blank ones, the last written in first.
pub fn tidied(notes: &[Note]) -> Vec<Note> {
    let mut out: Vec<Note> = notes.iter().filter(|n| !n.is_blank()).cloned().collect();
    out.sort_by_key(|n| std::cmp::Reverse(n.at_ms));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(text: &str, at_ms: i64) -> Note {
        Note { text: text.into(), at_ms }
    }

    #[test]
    fn a_note_is_called_by_its_first_words() {
        assert_eq!(note("\n  Shopping \nmilk", 0).title(), "Shopping");
        assert_eq!(note(" \n", 0).title(), "New note");
    }

    #[test]
    fn the_last_written_comes_first_and_blank_ones_go() {
        let n = tidied(&[note("old", 1), note("  ", 9), note("new", 5)]);
        assert_eq!(n, [note("new", 5), note("old", 1)]);
    }
}
