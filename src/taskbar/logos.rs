//! Packaged apps' logos without a plate. For many of them the shell hands
//! out the logo on a coloured square; the picture without one is in the
//! app's own folder, named as its manifest says.

use std::path::{Path, PathBuf};

/// `shell:AppsFolder\<family>!<app>`: the package's family and the app in it.
fn package_app(source: &str) -> Option<(&str, &str)> {
    const FOLDER: &str = "shell:appsfolder\\";
    let id = source.get(FOLDER.len()..).filter(|_| source[..FOLDER.len()].eq_ignore_ascii_case(FOLDER))?;
    id.split_once('!').filter(|(family, app)| family.contains('_') && !app.is_empty())
}

/// The value of `name` in the XML tag `tag`.
fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    tag.match_indices(name).find_map(|(at, _)| {
        if !tag[..at].ends_with(|c: char| c.is_ascii_whitespace()) {
            return None;
        }
        let rest = tag[at + name.len()..].trim_start().strip_prefix('=')?.trim_start();
        let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        rest[1..].split(quote).next()
    })
}

/// The small logo of the app `id` in a package's manifest, as named there.
fn logo_in<'a>(manifest: &'a str, id: &str) -> Option<&'a str> {
    let app = manifest.split("<Application").skip(1).find(|part| {
        // Not `<Applications>`, around them all.
        let tag = part.split('>').next().unwrap_or_default();
        part.starts_with(|c: char| c.is_ascii_whitespace()) && attribute(tag, "Id").is_some_and(|i| i.eq_ignore_ascii_case(id))
    })?;
    let app = app.split("</Application>").next()?;
    let tag = app.split('<').find(|t| t.split(|c: char| c.is_ascii_whitespace()).next().is_some_and(|n| n.rsplit(':').next() == Some("VisualElements")))?;
    attribute(tag, "Square44x44Logo").filter(|l| !l.is_empty())
}

/// How good a logo file is, by its name: made to stand without a plate (0)
/// or not (1), and its size. `None`: not a picture of `stem`, or one for high
/// contrast, a light taskbar or another language.
fn rated(file: &str, stem: &str) -> Option<(u8, i32)> {
    let file = file.to_ascii_lowercase();
    let marks = file.strip_prefix(&stem.to_ascii_lowercase())?.strip_suffix(".png")?;
    let marks = if marks.is_empty() { marks } else { marks.strip_prefix('.')? };
    let (mut plated, mut size) = (1, 44);
    for mark in marks.split(['_', '.']).filter(|m| !m.is_empty()) {
        match mark.split_once('-')? {
            ("targetsize", n) => size = n.parse().ok()?,
            ("scale", n) => size = 44 * n.parse::<i32>().ok()? / 100,
            ("altform", "unplated") => plated = 0,
            ("contrast", "standard") | ("theme", "dark") => {}
            _ => return None,
        }
    }
    Some((plated, size))
}

/// The files to try for a logo `px` large, best first: without a plate
/// before the others, then the nearest size that needn't be made larger.
fn ranked(files: &[String], stem: &str, px: i32) -> Vec<String> {
    let mut found: Vec<_> = files
        .iter()
        // Half the size or less would only be a blur.
        .filter_map(|f| rated(f, stem).filter(|&(_, size)| size * 2 > px).map(|(plated, size)| ((plated, size < px, (size - px).abs()), f)))
        .collect();
    found.sort();
    found.into_iter().map(|(_, f)| f.clone()).collect()
}

/// The pictures to try for the packaged app `source`, best first.
pub fn files(source: &str, px: i32) -> Vec<PathBuf> {
    let look = || {
        let (family, app) = package_app(source)?;
        let root = super::jumplist::package_install_dir(family)?;
        let manifest = std::fs::read_to_string(root.join("AppxManifest.xml")).ok()?;
        let logo = root.join(Path::new(&logo_in(&manifest, app)?.replace('/', "\\")));
        let (folder, stem) = (logo.parent()?, logo.file_stem()?.to_str()?);
        let names: Vec<String> = std::fs::read_dir(folder).ok()?.flatten().filter_map(|e| e.file_name().into_string().ok()).collect();
        Some(ranked(&names, stem, px).into_iter().map(|n| folder.join(n)).collect())
    };
    look().unwrap_or_default()
}

/// Whether a logo (premultiplied BGRA) can be shown on any dock without a
/// plate: some of it is see-through, and it isn't all white or all black,
/// which a light or a dark dock would swallow.
pub fn stands_alone(px: &[u8]) -> bool {
    let (mut clear, mut seen, mut white, mut black) = (0usize, 0usize, 0usize, 0usize);
    for p in px.chunks_exact(4) {
        clear += usize::from(p[3] < 16);
        if p[3] >= 128 {
            let of = |c: u8| u32::from(c) * 255 / u32::from(p[3]);
            seen += 1;
            white += usize::from(p[..3].iter().all(|&c| of(c) > 215));
            black += usize::from(p[..3].iter().all(|&c| of(c) < 40));
        }
    }
    let most = seen * 19 / 20;
    clear > 0 && seen > 0 && white <= most && black <= most
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_packaged_apps_have_logos_of_their_own() {
        assert_eq!(package_app(r"shell:AppsFolder\Maker.Notes_abc123!App"), Some(("Maker.Notes_abc123", "App")));
        assert_eq!(package_app(r"SHELL:appsfolder\Maker.Notes_abc123!App"), Some(("Maker.Notes_abc123", "App")));
        assert_eq!(package_app(r"shell:AppsFolder\Spotify"), None);
        assert_eq!(package_app(r"C:\Apps\notes.exe"), None);
        assert_eq!(package_app("é"), None);
    }

    #[test]
    fn the_manifest_names_each_apps_logo() {
        let m = r#"<Package><Applications>
            <Application Id="Other" Executable="o.exe"><uap:VisualElements Square44x44Logo="Assets\Other.png"/></Application>
            <Application Executable="n.exe"
                Id='App'><uap:VisualElements DisplayName="Notes" Square150x150Logo="Assets\Big.png" Square44x44Logo="Assets\Small.png">
                <uap:DefaultTile/></uap:VisualElements></Application>
            <Application Id="Bare" Executable="b.exe"></Application>
            </Applications></Package>"#;
        assert_eq!(logo_in(m, "App"), Some(r"Assets\Small.png"));
        assert_eq!(logo_in(m, "Other"), Some(r"Assets\Other.png"));
        assert_eq!(logo_in(m, "Bare"), None);
        assert_eq!(logo_in(m, "None"), None);
    }

    #[test]
    fn a_logo_without_a_plate_comes_first_and_in_the_nearest_size() {
        let files = [
            "Small.png",
            "Small.scale-200.png",
            "Small.targetsize-48.png",
            "Small.targetsize-16_altform-unplated.png",
            "Small.targetsize-32_altform-unplated.png",
            "Small.altform-unplated_targetsize-48.png",
            "Small.targetsize-48_altform-unplated_contrast-black.png",
            "Small.targetsize-48_altform-lightunplated.png",
            "SmallOther.targetsize-48_altform-unplated.png",
        ]
        .map(String::from);
        let order = ranked(&files, "Small", 40);
        assert_eq!(order[..3], ["Small.altform-unplated_targetsize-48.png", "Small.targetsize-32_altform-unplated.png", "Small.png"]);
        assert_eq!(order.len(), 5, "{order:?}");
        assert_eq!(ranked(&files, "small", 32)[0], "Small.targetsize-32_altform-unplated.png");
    }

    #[test]
    fn a_logo_stands_alone_unless_it_is_solid_or_one_plain_tone() {
        let (clear, blue, white, black) = ([0u8, 0, 0, 0], [200u8, 90, 20, 255], [255u8, 255, 255, 255], [0u8, 0, 0, 255]);
        assert!(stands_alone(&[clear, blue, white].concat()));
        assert!(stands_alone(&[clear, black, white].concat()));
        assert!(!stands_alone(&[blue, white].concat()), "solid");
        assert!(!stands_alone(&[clear, white].concat()));
        assert!(!stands_alone(&[clear, black].concat()));
        assert!(!stands_alone(&[clear, clear].concat()), "empty");
    }
}
