//! Keeps `lang/keys.txt` in step with the code, and checks the language
//! files against it. The keys are found by reading the source for
//! `tr("…")`, `trf("…")` and `k!("…")` with a string literal.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use super::{Lang, entry, placeholders};

const KEYS: &str = include_str!("lang/keys.txt");

/// The string literals marked in `src`: (key, where it is).
pub fn scan(src: &str) -> Vec<String> {
    let bytes = src.as_bytes();
    let mut out = Vec::new();
    for marker in ["tr(", "trf(", "k!("] {
        let mut from = 0;
        while let Some(at) = src[from..].find(marker).map(|i| i + from) {
            from = at + marker.len();
            // `str(`, `attr(`…: part of a longer name.
            if at > 0 && (bytes[at - 1].is_ascii_alphanumeric() || bytes[at - 1] == b'_') {
                continue;
            }
            let rest = src[from..].trim_start();
            if let Some(lit) = rest.strip_prefix('"')
                && let Some(s) = literal(lit)
            {
                out.push(s);
            }
        }
    }
    out
}

/// The text of a string literal whose opening quote is just before `s`.
fn literal(s: &str) -> Option<String> {
    let mut out = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'r' => out.push('\r'),
                '0' => out.push('\0'),
                '\\' => out.push('\\'),
                '"' => out.push('"'),
                '\'' => out.push('\''),
                'u' => {
                    let hex: String = chars.by_ref().skip(1).take_while(|c| *c != '}').collect();
                    out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
                }
                '\n' | '\r' => {
                    while chars.peek().is_some_and(|c| c.is_whitespace()) {
                        chars.next();
                    }
                }
                other => out.push(other),
            },
            c => out.push(c),
        }
    }
    None
}

/// Every key marked in the source files under `dir` (but not this module's
/// own, whose examples are no keys), with the file of its first use.
fn keys_in(dir: &Path, found: &mut BTreeMap<String, String>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let path = e.path();
        if path.is_dir() {
            if path.file_name().is_some_and(|n| n != "i18n") {
                keys_in(&path, found);
            }
        } else if path.extension().is_some_and(|x| x == "rs") {
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            for k in scan(&text) {
                found.entry(k).or_insert_with(|| path.strip_prefix(env!("CARGO_MANIFEST_DIR")).unwrap_or(&path).display().to_string());
            }
        }
    }
}

fn code_keys() -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    keys_in(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut found);
    found
}

fn listed_keys() -> BTreeSet<&'static str> {
    KEYS.lines().map(|l| l.trim_end_matches('\r')).filter(|l| !l.is_empty() && !l.starts_with('#')).collect()
}

#[test]
fn the_scan_finds_marked_literals() {
    let src = r#"
        p.text(tr("Wi-Fi"), r);
        let s = trf( "Volume {}%", &[&v]);
        const O: &[(&str, &str)] = &[("a", k!("Thin line"))];
        let n = str("not this"); attr("nor this"); tr(name);
        crate::i18n::tr("Say \"hi\"\u{2026}");
        tr("Long \
            line");
    "#;
    assert_eq!(scan(src), ["Wi-Fi", "Say \"hi\"…", "Long line", "Volume {}%", "Thin line"]);
}

#[test]
fn keys_are_single_lines_without_spaces_at_the_ends() {
    for (k, file) in code_keys() {
        assert!(!k.is_empty(), "an empty key in {file}");
        assert!(!k.contains(['\n', '\r', '\t']), "{k:?} in {file}: a key is one line without tabs");
        assert_eq!(k.trim(), k, "{k:?} in {file}: no spaces at its ends");
        assert!(!k.starts_with('#'), "{k:?} in {file}: would be a comment");
    }
}

/// Every key in the code is in keys.txt, and nothing else. After changing
/// strings, `NP_WRITE_KEYS=1 cargo test keys_txt` writes it again.
#[test]
fn keys_txt_lists_every_key_in_the_code() {
    let code = code_keys();
    if std::env::var_os("NP_WRITE_KEYS").is_some() {
        let mut text: String = code.keys().map(|k| format!("{k}\n")).collect();
        if text.is_empty() {
            text.push('\n');
        }
        std::fs::write(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/i18n/lang/keys.txt"), text).unwrap();
        return;
    }
    let listed = listed_keys();
    let missing: Vec<String> = code.iter().filter(|(k, _)| !listed.contains(k.as_str())).map(|(k, f)| format!("{k:?} ({f})")).collect();
    let unused: Vec<&&str> = listed.iter().filter(|k| !code.contains_key(**k)).collect();
    assert!(missing.is_empty() && unused.is_empty(), "keys.txt is out of date (NP_WRITE_KEYS=1 cargo test keys_txt):\nmissing: {missing:#?}\nnot in the code: {unused:#?}");
    let lines: Vec<&str> = KEYS.lines().collect();
    let mut sorted = lines.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(lines, sorted, "keys.txt is sorted, one key per line");
}

/// Each line of each language file is a known key, a TAB and its
/// translation with as many `{}` as the key.
#[test]
fn language_files_are_well_formed() {
    let listed = listed_keys();
    let mut problems = Vec::new();
    for lang in Lang::ALL.into_iter().filter(|l| *l != Lang::En) {
        let mut seen = BTreeSet::new();
        for (n, line) in lang.file().strip_prefix('\u{FEFF}').unwrap_or(lang.file()).lines().enumerate() {
            let line = line.trim_end_matches('\r');
            let at = format!("{}.txt line {}", lang.code(), n + 1);
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line.matches('\t').count() != 1 {
                problems.push(format!("{at}: needs exactly one TAB between the English and the translation"));
                continue;
            }
            let Some((key, text)) = entry(line) else {
                problems.push(format!("{at}: the English or the translation is empty"));
                continue;
            };
            if !listed.contains(key) {
                problems.push(format!("{at}: {key:?} is not in keys.txt"));
            }
            if placeholders(key) != placeholders(text) {
                problems.push(format!("{at}: {key:?} has {} {{}} but the translation has {}", placeholders(key), placeholders(text)));
            }
            if !seen.insert(key) {
                problems.push(format!("{at}: {key:?} is there twice"));
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// Un-ignore when the translations are done: every key has a translation
/// in every language file.
#[test]
fn every_key_is_translated_in_every_language() {
    let listed = listed_keys();
    let mut report = Vec::new();
    for lang in Lang::ALL.into_iter().filter(|l| *l != Lang::En) {
        let table = super::parse(lang.file());
        let missing: Vec<&&str> = listed.iter().filter(|k| !table.contains_key(**k)).collect();
        if !missing.is_empty() {
            report.push(format!("{}: {} of {} missing, e.g. {:?}", lang.code(), missing.len(), listed.len(), &missing[..missing.len().min(5)]));
        }
    }
    assert!(report.is_empty(), "{}", report.join("\n"));
}
