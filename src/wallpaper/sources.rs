//! Where the pictures come from: the tab's sections, each day's list for
//! one, and the addresses. A picture's name says which service has it:
//! `OHR.…` Bing's picture of the day, `wh-…` Wallhaven, `ps-…` Unsplash
//! photos (through Picsum). None of them is told anything about the user.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::net::{Net, url_encode};

const BING: &str = "https://www.bing.com";
/// Bing lists at most 8 days at a time, from up to 7 days back.
const BING_PAGES: [&str; 2] = ["idx=0&n=8", "idx=7&n=8"];
const WALLHAVEN: &str = "https://wallhaven.cc/api/v1/search";
const PICSUM: &str = "https://picsum.photos";
const PHOTOS: i64 = 24;
/// A section goes through this many pages of its best pictures, one a day.
const DAYS: i64 = 30;
pub const THUMB: (u32, u32) = (320, 180);
/// Asked for at least this much, however large the screen.
const ENOUGH: (u32, u32) = (3840, 2160);

/// One row of chips in the tab, in this order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Section {
    #[default]
    Calm,
    Anime,
    Ghibli,
    Nature,
    Space,
    City,
    Minimal,
    Today,
    Photos,
}

/// Every section with its name in config.toml and on its chip (English:
/// `tr` where shown).
pub const SECTIONS: [(Section, &str, &str); 9] = [
    (Section::Calm, "calm", k!("Calm")),
    (Section::Anime, "anime", k!("Anime")),
    (Section::Ghibli, "ghibli", k!("Ghibli")),
    (Section::Nature, "nature", k!("Nature")),
    (Section::Space, "space", k!("Space")),
    (Section::City, "city", k!("City")),
    (Section::Minimal, "minimal", k!("Minimal")),
    (Section::Today, "today", k!("Today")),
    (Section::Photos, "photos", k!("Photos")),
];

impl Section {
    fn entry(self) -> (Section, &'static str, &'static str) {
        SECTIONS.into_iter().find(|s| s.0 == self).unwrap_or(SECTIONS[0])
    }

    pub fn name(self) -> &'static str {
        self.entry().1
    }

    /// Wallhaven's kind (100 general, 010 anime) and what to look for. The
    /// anime ones leave out pictures of women, which keeps them to scenery.
    fn search(self) -> Option<(&'static str, &'static str)> {
        match self {
            Section::Calm => Some(("010", "landscape -women")),
            Section::Anime => Some(("010", "anime -women")),
            Section::Ghibli => Some(("010", "studio ghibli")),
            Section::Nature => Some(("100", "nature landscape -women")),
            Section::Space => Some(("100", "space -women")),
            Section::City => Some(("100", "cityscape -women")),
            Section::Minimal => Some(("100", "minimalism -women")),
            Section::Today | Section::Photos => None,
        }
    }

    /// Whether the list can change within a day.
    pub fn changes_any_time(self) -> bool {
        self == Section::Today
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Picture {
    /// Its name here; safe as (part of) a file name.
    pub id: String,
    pub title: String,
}

/// Only plain names: an id becomes part of a path and of an address.
fn safe_id(id: &str) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-');
    let known = ["OHR.", "wh-", "ps-"].iter().any(|p| id.starts_with(p));
    known && id.len() <= 120 && id.chars().all(plain) && !id.contains("..")
}

fn picture(id: String, title: &str) -> Option<Picture> {
    safe_id(&id).then(|| Picture { id, title: title.trim().to_string() })
}

fn list<'a>(v: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    v.get(key).and_then(Value::as_array).into_iter().flatten()
}

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn parse_bing(v: &Value) -> Vec<Picture> {
    list(v, "images").filter_map(|i| picture(text(i, "urlbase").strip_prefix("/th?id=")?.to_string(), text(i, "title"))).collect()
}

/// The pictures marked safe for work, and how many pages there are.
fn parse_wallhaven(v: &Value) -> (Vec<Picture>, i64) {
    let one = |i: &Value| {
        let ext = match text(i, "file_type") {
            "image/jpeg" => "jpg",
            "image/png" => "png",
            _ => return None,
        };
        let id = text(i, "id");
        let plain = id.len() >= 4 && id.chars().all(|c| c.is_ascii_alphanumeric());
        (plain && text(i, "purity") == "sfw").then(|| picture(format!("wh-{id}-{ext}"), ""))?
    };
    let pages = v.pointer("/meta/last_page").and_then(Value::as_i64).unwrap_or(1);
    (list(v, "data").filter_map(one).collect(), pages.clamp(1, DAYS))
}

fn parse_picsum(v: &Value) -> Vec<Picture> {
    let one = |i: &Value| {
        let wide = i.get("width")?.as_u64()? > i.get("height")?.as_u64()?;
        let id: u32 = text(i, "id").parse().ok()?;
        wide.then(|| picture(format!("ps-{id}"), &format!("Photo by {}", text(i, "author"))))?
    };
    v.as_array().into_iter().flatten().filter_map(one).collect()
}

/// Each picture once, in order.
fn once_each(all: Vec<Picture>) -> Vec<Picture> {
    let mut out: Vec<Picture> = Vec::new();
    for p in all {
        if !out.iter().any(|o| o.id == p.id) {
            out.push(p);
        }
    }
    out
}

/// The page for a day, and how many times all pages were gone through.
fn page_of(day: i64, pages: i64) -> (i64, usize) {
    (1 + day.rem_euclid(pages), day.div_euclid(pages).max(0) as usize)
}

/// The shape asked for; the picture is then cut to the screen exactly.
fn ratio((w, h): (u32, u32)) -> &'static str {
    match w as f32 / h.max(1) as f32 {
        r if r < 1.0 => "9x16",
        r if r > 2.0 => "21x9",
        _ => "16x9",
    }
}

fn wallhaven_search(kind: &str, query: &str, page: i64, size: (u32, u32)) -> String {
    let (w, h) = (size.0.min(ENOUGH.0), size.1.min(ENOUGH.1));
    let (q, shape) = (url_encode(query), ratio(size));
    format!("{WALLHAVEN}?q={q}&categories={kind}&purity=100&sorting=favorites&atleast={w}x{h}&ratios={shape}&page={page}")
}

/// Day `day`'s pictures of a section, today's own first. Empty when the
/// service gave none.
pub fn fetch(net: &Net, section: Section, day: i64, size: (u32, u32)) -> windows::core::Result<Vec<Picture>> {
    if let Some((kind, query)) = section.search() {
        let ask = |page| Ok::<_, windows::core::Error>(net.json(&wallhaven_search(kind, query, page, size))?.as_ref().map(parse_wallhaven));
        let (page, mut round) = page_of(day, DAYS);
        let Some((mut pictures, pages)) = ask(page)? else { return Ok(Vec::new()) };
        if pages < DAYS {
            let (right, r) = page_of(day, pages);
            round = r;
            if right != page {
                pictures = ask(right)?.map(|(p, _)| p).unwrap_or_default();
            }
        }
        let n = pictures.len().max(1);
        pictures.rotate_left(round % n);
        return Ok(once_each(pictures));
    }
    if section == Section::Photos {
        let url = format!("{PICSUM}/v2/list?page={}&limit={PHOTOS}", page_of(day, DAYS).0);
        return Ok(net.json(&url)?.as_ref().map(parse_picsum).unwrap_or_default());
    }
    let mut all = Vec::new();
    for page in BING_PAGES {
        let url = format!("{BING}/HPImageArchive.aspx?format=js&{page}&mkt=en-US");
        all.extend(net.json(&url)?.as_ref().map(parse_bing).unwrap_or_default());
    }
    Ok(once_each(all))
}

/// Where a picture is, at about this size (Wallhaven has the full one only)
/// or as a small card.
pub fn address(id: &str, (w, h): (u32, u32), small: bool) -> Option<String> {
    if !safe_id(id) {
        return None;
    }
    let (w, h) = if small { THUMB } else { (w, h) };
    if let Some(rest) = id.strip_prefix("wh-") {
        let (name, ext) = rest.split_once('-')?;
        let folder = name.get(..2)?;
        return Some(match small {
            true => format!("https://th.wallhaven.cc/lg/{folder}/{name}.jpg"),
            false => format!("https://w.wallhaven.cc/full/{folder}/wallhaven-{name}.{ext}"),
        });
    }
    if let Some(n) = id.strip_prefix("ps-") {
        return Some(format!("{PICSUM}/id/{n}/{w}/{h}.jpg"));
    }
    Some(format!("{BING}/th?id={id}_UHD.jpg&w={w}&h={h}&rs=1&c=4"))
}

/// Starts as a JPEG or PNG does.
pub fn is_picture(bytes: &[u8]) -> bool {
    bytes.len() > 1024 && (bytes.starts_with(&[0xFF, 0xD8, 0xFF]) || bytes.starts_with(b"\x89PNG\r\n\x1a\n"))
}

pub fn file_name(id: &str, (w, h): (u32, u32)) -> String {
    format!("{id}_{w}x{h}.jpg")
}

/// Which picture a file of ours shows.
pub fn id_of_file(name: &str) -> Option<&str> {
    let id = name.strip_suffix(".jpg")?.rsplit_once('_')?.0;
    safe_id(id).then_some(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const HD: (u32, u32) = (1920, 1080);

    #[test]
    fn bings_list_is_read_and_what_cannot_be_used_skipped() {
        let got = parse_bing(&json!({ "images": [
            { "urlbase": "/th?id=OHR.OldTown_EN-US123", "title": " An old town " },
            { "urlbase": "/th?id=OHR.../../evil", "title": "x" },
            { "urlbase": "https://elsewhere/OHR.A_1" },
            { "title": "no address" },
        ]}));
        assert_eq!(got, [Picture { id: "OHR.OldTown_EN-US123".into(), title: "An old town".into() }]);
        assert!(parse_bing(&json!({})).is_empty());
    }

    #[test]
    fn wallhaven_gives_only_safe_pictures_it_can_show() {
        let (got, pages) = parse_wallhaven(&json!({ "meta": { "last_page": 12 }, "data": [
            { "id": "ly9qzq", "file_type": "image/jpeg", "purity": "sfw" },
            { "id": "9mjoy1", "file_type": "image/png", "purity": "sfw" },
            { "id": "aaaaaa", "file_type": "image/png", "purity": "sketchy" },
            { "id": "../../x", "file_type": "image/png", "purity": "sfw" },
            { "id": "bbbbbb", "file_type": "video/mp4", "purity": "sfw" },
        ]}));
        assert_eq!(got.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["wh-ly9qzq-jpg", "wh-9mjoy1-png"]);
        assert_eq!(pages, 12);
        assert_eq!(parse_wallhaven(&json!({})), (vec![], 1));
    }

    #[test]
    fn photos_are_the_wide_ones_with_their_maker() {
        let got = parse_picsum(&json!([
            { "id": "1015", "author": "Someone", "width": 6000, "height": 4000 },
            { "id": "7", "author": "Other", "width": 3000, "height": 4000 },
            { "id": "x/..", "author": "Other", "width": 6000, "height": 4000 },
        ]));
        assert_eq!(got, [Picture { id: "ps-1015".into(), title: "Photo by Someone".into() }]);
    }

    #[test]
    fn every_day_has_another_page_until_all_were_shown() {
        let pages: Vec<i64> = (0..12).map(|d| page_of(20_000 + d, 12).0).collect();
        assert!((1..=12).all(|p| pages.contains(&p)));
        // The next time round another of the page's pictures comes first.
        assert_eq!(page_of(20_012, 12).0, page_of(20_000, 12).0);
        assert_eq!(page_of(20_012, 12).1, page_of(20_000, 12).1 + 1);
        assert_eq!(page_of(5, 1).0, 1);
    }

    #[test]
    fn searches_ask_for_safe_pictures_as_large_as_the_screen() {
        for (s, ..) in SECTIONS {
            let Some((kind, q)) = s.search() else { continue };
            let url = wallhaven_search(kind, q, 3, HD);
            assert!(url.contains("purity=100&") && url.contains("atleast=1920x1080") && url.contains("ratios=16x9") && !url.contains(' '), "{url}");
        }
        assert_eq!((ratio((3440, 1440)), ratio((1080, 1920)), ratio((1920, 1200))), ("21x9", "9x16", "16x9"));
        assert!(wallhaven_search("100", "a", 1, (7680, 4320)).contains("atleast=3840x2160"));
    }

    #[test]
    fn addresses_stay_on_the_services_own_hosts() {
        assert_eq!(address("wh-ly9qzq-png", HD, false).unwrap(), "https://w.wallhaven.cc/full/ly/wallhaven-ly9qzq.png");
        assert_eq!(address("wh-ly9qzq-png", HD, true).unwrap(), "https://th.wallhaven.cc/lg/ly/ly9qzq.jpg");
        assert_eq!(address("ps-1015", HD, false).unwrap(), "https://picsum.photos/id/1015/1920/1080.jpg");
        assert!(address("OHR.A_1", HD, true).unwrap().starts_with("https://www.bing.com/th?id=OHR.A_1_UHD.jpg&w=320&h=180"));
        for bad in ["wh-ly", "x-1", "OHR.a/../b", "OHR.a&url=evil"] {
            assert_eq!(address(bad, HD, false), None, "{bad}");
        }
    }

    #[test]
    fn a_file_name_leads_back_to_its_picture() {
        for id in ["OHR.OldTown_EN-US123", "wh-ly9qzq-jpg", "ps-1015"] {
            assert_eq!(id_of_file(&file_name(id, HD)), Some(id));
        }
        assert_eq!((id_of_file("yours-0.jpg"), id_of_file("holiday.png")), (None, None));
    }

    #[test]
    fn only_pictures_are_kept() {
        let mut j = vec![0xFF, 0xD8, 0xFF, 0xE0];
        assert!(!is_picture(&j));
        j.resize(5000, 0);
        assert!(is_picture(&j) && !is_picture(&[b'<'; 5000]));
    }

    #[test]
    fn section_names_read_back_from_the_config() {
        for (s, name, _) in SECTIONS {
            assert_eq!(serde_json::from_value::<Section>(json!(name)).unwrap(), s);
            assert_eq!(s.name(), name);
        }
    }
}
