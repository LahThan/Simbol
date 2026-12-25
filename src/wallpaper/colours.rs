//! Colours for the island taken from the desktop's picture.

use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use super::desk;
use crate::config::{self, Backdrop, Rgba, Theme};
use crate::events::{AppEvent, EventSender};
use crate::net;
use crate::render::image::{decode_pixels, hsv_to_rgb, rgb_to_hsv};

/// The picture is looked at this small.
const LOOK_PX: u32 = 64;
/// Hues are put into this many boxes; the fullest one wins.
const BOXES: usize = 24;
/// Less colour than this in all (0..=1): a grey picture.
const GREY: f32 = 0.02;
/// The accent is at least this light (0..=255), so dark words read on it.
const ACCENT_LIGHT: f32 = 150.0;
/// Windows goes on telling of the old picture for a moment.
const AFTER_CHANGE: Duration = Duration::from_millis(1500);
/// How see-through the island stays.
const TINT_ALPHA: u8 = 0xB8;

/// The picture looked at last, and when it was written.
static SEEN: Mutex<Option<(String, Option<SystemTime>)>> = Mutex::new(None);

/// The hue (degrees) there is most of, and how saturated it is there.
fn main_hue(bgra: &[u8]) -> Option<(f32, f32)> {
    let mut boxes = [(0f32, 0f32, 0f32, 0f32); BOXES];
    let mut n = 0f32;
    for px in bgra.chunks_exact(4) {
        let (h, s, v) = rgb_to_hsv(f32::from(px[2]) / 255.0, f32::from(px[1]) / 255.0, f32::from(px[0]) / 255.0);
        let w = s * v;
        let b = &mut boxes[(h / 360.0 * BOXES as f32) as usize % BOXES];
        let a = h.to_radians();
        *b = (b.0 + w, b.1 + a.sin() * w, b.2 + a.cos() * w, b.3 + s * w);
        n += 1.0;
    }
    let total: f32 = boxes.iter().map(|b| b.0).sum();
    if n == 0.0 || total / n < GREY {
        return None;
    }
    // With its neighbours, so a colour on the edge of two boxes isn't halved.
    let around = |i: usize| {
        [BOXES - 1, 0, 1].iter().map(|d| boxes[(i + d) % BOXES]).fold((0.0, 0.0, 0.0, 0.0), |a, b| (a.0 + b.0, a.1 + b.1, a.2 + b.2, a.3 + b.3))
    };
    let best = (0..BOXES).map(around).max_by(|a, b| a.0.total_cmp(&b.0))?;
    Some((best.1.atan2(best.2).to_degrees().rem_euclid(360.0), best.3 / best.0))
}

fn rgb(h: f32, s: f32, v: f32, a: u8) -> Rgba {
    let (r, g, b) = hsv_to_rgb(h, s, v);
    let to8 = |c: f32| (c.clamp(0.0, 1.0) * 255.0).round() as u8;
    Rgba(to8(r), to8(g), to8(b), a)
}

fn lightness(c: Rgba) -> f32 {
    0.299 * f32::from(c.0) + 0.587 * f32::from(c.1) + 0.114 * f32::from(c.2)
}

/// A dark island in the picture's own colour.
fn theme_of(bgra: &[u8]) -> Theme {
    let glass = |tint, accent| Theme { backdrop: Backdrop::Glass, tint, accent, ..Theme::default() };
    let Some((hue, s)) = main_hue(bgra) else {
        return glass(Rgba(0x1E, 0x1E, 0x21, TINT_ALPHA), Rgba(0xE4, 0xE4, 0xEA, 0xFF));
    };
    // Paler until it is light enough (pure blue is dark at its brightest).
    let pale = |i: i32| rgb(hue, (s.clamp(0.45, 0.75) - 0.05 * i as f32).max(0.0), 1.0, 0xFF);
    let accent = (0..).map(pale).find(|c| lightness(*c) >= ACCENT_LIGHT).unwrap_or(Rgba(0xFF, 0xFF, 0xFF, 0xFF));
    glass(rgb(hue, s.clamp(0.3, 0.6), 0.17, TINT_ALPHA), accent)
}

/// Looks at the desktop's picture in the background; tells when its colours
/// are others. `changed`: Windows has just said there is a new one.
pub fn look(changed: bool, tx: EventSender) {
    net::spawn("colours", move || {
        if changed {
            std::thread::sleep(AFTER_CHANGE);
        }
        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        let Some(path) = desk::now().unwrap_or_default().into_iter().map(|s| s.path).find(|p| !p.is_empty()) else { return };
        let now = (path.clone(), std::fs::metadata(Path::new(&path)).and_then(|m| m.modified()).ok());
        if seen.as_ref() == Some(&now) {
            return;
        }
        let Some((_, _, px)) = std::fs::read(&path).ok().and_then(|b| decode_pixels(&b, LOOK_PX).ok()) else { return };
        *seen = Some(now);
        if config::set_wallpaper_theme(theme_of(&px)) {
            tx.send(AppEvent::WallpaperColours);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fill(r: u8, g: u8, b: u8, n: usize) -> Vec<u8> {
        [b, g, r, 255].repeat(n)
    }

    #[test]
    fn the_island_takes_the_colour_there_is_most_of() {
        let px = [fill(200, 110, 30, 30), fill(20, 90, 200, 70)].concat();
        let t = theme_of(&px);
        assert!(t.tint.2 > t.tint.0 && t.accent.2 > t.accent.0, "{t:?}");
        // Dark enough for white words, with an accent dark words read on.
        assert!(lightness(t.tint) < 60.0 && lightness(t.accent) >= ACCENT_LIGHT);
    }

    #[test]
    fn every_hue_gives_readable_colours() {
        for h in 0..360 {
            let c = rgb(h as f32, 1.0, 1.0, 255);
            let t = theme_of(&fill(c.0, c.1, c.2, 16));
            assert!(lightness(t.tint) < 60.0 && lightness(t.accent) >= ACCENT_LIGHT, "{h}: {t:?}");
        }
    }

    #[test]
    fn reds_on_both_sides_of_zero_stay_red() {
        let t = theme_of(&[fill(220, 20, 40, 10), fill(220, 40, 20, 10)].concat());
        assert!(t.accent.0 > t.accent.1 && t.accent.0 > t.accent.2 && t.accent.1.abs_diff(t.accent.2) < 12, "{t:?}");
    }

    #[test]
    fn a_grey_picture_gives_grey() {
        let t = theme_of(&fill(90, 90, 90, 16));
        assert!(t.tint.0.abs_diff(t.tint.2) < 6 && t.accent.0.abs_diff(t.accent.2) < 8);
        assert_eq!(theme_of(&[]).tint, t.tint);
    }
}
