//! Small shared helpers and artwork constants for the UI glue layer: one source of truth
//! for the row conversions, the technical-metadata display strings and the cover-decode
//! sizes, rather than a comment in each copy asserting they match.

use std::collections::{HashMap, HashSet};

use slint::{Rgb8Pixel, SharedPixelBuffer, SharedString};

/// Side length (px) a sharp cover tile is downscaled to. Matches the 384 px maximum on-screen
/// tile in Now Playing, the largest cover the app paints, so it neither upscales nor pays for a
/// 2× `HiDPI` buffer — one decode size across the app being worth more than the buffers it would
/// save on surfaces holding a single image. The two are equal only at 1×, one being a Slint
/// logical length and the other a decode size in physical pixels; neither derives from the other.
pub const COVER_SIZE: u32 = 384;

/// Side length a cover is downscaled to before blurring. A backdrop carries no fine detail and is
/// stretched under `image-fit: cover`, so downscaling first makes the blur cheap and anything
/// larger buys nothing — but **the floor binds harder than the ceiling**: the box average that
/// gets a cover here dilutes thin bright detail into its ground *before* the blur can bloom it, so
/// a sleeve of fine highlights on a dark field flattens well before the wash itself looks any
/// different.
pub const BLUR_TARGET: u32 = 128;

/// `fast_blur` sigma at [`BLUR_TARGET`] — a soft wash of colour with no recognisable
/// shapes left in it. Proportional to that side, so the two move together or the wash changes
/// strength. The Now Playing tier's, that being the one backdrop with nothing painted over it;
/// every band runs lighter and says so at its own `BlurSpec`.
pub const BLUR_SIGMA: f32 = 16.0;

/// Copy an `image` RGB8 buffer into a Slint `SharedPixelBuffer`. Both are tightly packed,
/// so the byte lengths match and one `copy_from_slice` suffices.
pub fn buffer_from_rgb(img: &image::RgbImage) -> SharedPixelBuffer<Rgb8Pixel> {
    let (w, h) = img.dimensions();
    let mut buf = SharedPixelBuffer::<Rgb8Pixel>::new(w, h);
    buf.make_mut_bytes().copy_from_slice(img.as_raw());
    buf
}

/// An optional field as the empty string Slint gates on when it is absent. `default()` allocates
/// nothing, where `SharedString::from("")` allocates for its terminator like any other text.
pub fn opt_shared(text: Option<impl AsRef<str>>) -> SharedString {
    match text {
        Some(text) if !text.as_ref().is_empty() => SharedString::from(text.as_ref()),
        _ => SharedString::default(),
    }
}

/// One `SharedString` per distinct text over a conversion pass, so the artist, album, genre and
/// cover path an album's tracks repeat are one buffer shared by every row. Drop it with the pass;
/// the rows keep what they were handed.
#[derive(Default)]
pub struct StringPool {
    seen: HashSet<SharedString>,
    ids: HashMap<i64, SharedString>,
}

impl StringPool {
    pub fn intern(&mut self, text: &str) -> SharedString {
        if text.is_empty() {
            return SharedString::default();
        }
        if let Some(shared) = self.seen.get(text) {
            return shared.clone();
        }
        let shared = SharedString::from(text);
        self.seen.insert(shared.clone());
        shared
    }

    /// Album and artist links repeat between tracks. Format each exact ID once per conversion.
    pub fn entity_id(&mut self, id: Option<i64>) -> SharedString {
        let Some(id) = id else {
            return SharedString::default();
        };
        self.ids.entry(id).or_insert_with(|| SharedString::from(id.to_string())).clone()
    }
}

/// Saturating `i64 → i32`: Slint's generated models use `i32` ids, the DB `i64`.
/// Real ids never overflow; saturating keeps the conversion total.
pub fn clamp_i64_to_i32(v: i64) -> i32 {
    i32::try_from(v).unwrap_or(if v < 0 { i32::MIN } else { i32::MAX })
}

/// Parse a cloud entity ID carried as decimal text across Slint's 32-bit integer boundary.
pub fn parse_cloud_id(value: &str) -> Option<i64> {
    let id = value.parse::<i64>().ok()?;
    (id > 0).then_some(id)
}

/// Saturating `usize → i32` for a collection length. A library that overflows an
/// `i32` has bigger problems than a wrong stats line, so saturate rather than wrap.
pub fn len_as_i32(len: usize) -> i32 {
    i32::try_from(len).unwrap_or(i32::MAX)
}

/// Saturating `u32 → i32` for a tally on its way into a gettext plural. Same
/// argument as [`len_as_i32`]; the input type is what differs, the counts that
/// reach a toast being accumulated as `u32`.
pub fn count_as_i32(n: u32) -> i32 {
    i32::try_from(n).unwrap_or(i32::MAX)
}

/// Hz → "44.1 kHz" / "48 kHz" (drops a trailing ".0").
///
/// Here rather than beside either reader: the Now Playing chip row and the Edit-Tags Summary tab
/// state the same technical facts, and two copies of the rounding is how one of them comes to
/// round differently.
pub fn format_sample_rate(hz: i32) -> String {
    let khz = f64::from(hz) / 1000.0;
    if khz.fract().abs() < f64::EPSILON { format!("{khz:.0} kHz") } else { format!("{khz:.1} kHz") }
}

/// Channel count → "Mono" / "Stereo" / "N channels". Technical terms left
/// untranslated for v1 (built in Rust; Slint's `@tr` only covers literals).
pub fn format_channels(n: i32) -> String {
    match n {
        1 => "Mono".to_owned(),
        2 => "Stereo".to_owned(),
        n => format!("{n} channels"),
    }
}

#[cfg(test)]
#[path = "tests/util_tests.rs"]
mod tests;
