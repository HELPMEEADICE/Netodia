//! The cover + blur decode cache both artwork tiers are built from.
//!
//! Two surfaces want the active cover in two forms at once — a sharp tile and a
//! heavily-blurred backdrop — and both derive from the *same* source image, so each
//! decodes it **once** and produces both buffers from that single `DynamicImage`, held as
//! an [`ArtworkPair`] in a small path-keyed LRU. [`crate::ui::now_playing_artwork`] and
//! [`crate::ui::detail_artwork`] differ only in capacity and [`BlurSpec`], which is why
//! each is a newtype over the machinery here.
//!
//! Deliberately **separate, small** caches rather than a share of the row-tier
//! [`netodia_artwork::media::image::cover_thumbs::CoverThumbs`]: mixing these much larger
//! buffers into that LRU would evict row thumbnails wholesale. Buffers rather than `Image`,
//! `slint::Image` being neither `Send` nor `Sync` and so unable to cross the `spawn_blocking`
//! boundary the decode runs on.

use std::borrow::Cow;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};

use image::DynamicImage;
use image::imageops::fast_blur;
use lru::LruCache;
use parking_lot::Mutex;
use slint::{Rgb8Pixel, SharedPixelBuffer};

use crate::ui::backdrop::BackdropSample;
use crate::ui::util::{BLUR_TARGET, COVER_SIZE, buffer_from_rgb};
use netodia_artwork::media::image::decoded::Decoded;
use netodia_artwork::media::image::image_decode::{
    FilterType, MAX_SOURCE_DIM, decode_capped_to, decode_memory_capped_to, fit_within,
    large_decode_guard, memory_dimensions, resize_rgb8_image, resize_shared_rgb8, source_pixels,
};

/// The blurred half's shape: [`BLUR_TARGET`] wide by `height`, softened at `sigma`. The
/// width is shared, a backdrop carrying no fine detail either way.
///
/// A tier holds it as an `Option` — `None` under the aurora setting, where nothing paints a
/// blur and building one would be the whole cost the setting exists to avoid.
#[derive(Clone, Copy)]
pub struct BlurSpec {
    /// Height the cover is downscaled to before blurring. A landscape band wants a
    /// landscape buffer, and squashing a square source into one is invisible once blurred.
    pub height: u32,
    /// `fast_blur` sigma. A backdrop with nothing painted over it wants the full wash;
    /// one under a gradient floor and a solved scrim needs less of its own.
    pub sigma: f32,
}

/// The sharp foreground tile and the blurred backdrop, both from one source decode.
#[derive(Clone)]
pub struct ArtworkPair {
    /// Sharp, aspect-preserved cover tile (≤ [`COVER_SIZE`] on its long edge).
    pub cover: SharedPixelBuffer<Rgb8Pixel>,
    /// Heavily-blurred backdrop, sized by the tier's [`BlurSpec`]. `None` when the tier has
    /// no spec, the aurora being mounted instead.
    pub blur: Option<SharedPixelBuffer<Rgb8Pixel>>,
    /// What the cover quantized to, and — on the blur arm alone — how bright it is. Everything
    /// the mounted backdrop needs to colour its surface.
    pub(crate) sample: BackdropSample,
}

/// A lookup's answer, `None` for a cover that won't decode or isn't there.
pub type CachedArtwork = Option<ArtworkPair>;

/// A path-keyed LRU of `(cover, blur)` pairs at one blur shape.
pub struct ArtworkCache {
    cache: Mutex<LruCache<PathBuf, Decoded<ArtworkPair>>>,
    blur: Option<BlurSpec>,
}

impl ArtworkCache {
    pub fn new(capacity: NonZeroUsize, blur: Option<BlurSpec>) -> Self {
        Self { cache: Mutex::new(LruCache::new(capacity)), blur }
    }

    /// Cached lookup, decoding the source **once** and deriving both buffers on a miss.
    /// Hands back the raw `SharedPixelBuffer` pair, both `Send`, so this can run inside
    /// `spawn_blocking`; the caller wraps each in a `slint::Image` on the UI thread.
    pub fn get_or_decode(&self, path: &Path) -> CachedArtwork {
        // `LruCache::get` needs `&mut self`, hence the Mutex.
        if let Some(cached) = self.cache.lock().get(path).filter(|held| held.is_current(path)) {
            return cached.ready().cloned();
        }
        // Decode and blur without holding the lock, so a concurrent lookup isn't parked
        // behind the CPU work.
        let pair =
            decode_artwork(path, self.blur).map_or_else(|| Decoded::failed(path), Decoded::Ready);
        let returned = pair.ready().cloned();
        self.cache.lock().put(path.to_path_buf(), pair);
        returned
    }

    /// Decode a remote image body already fetched under a byte cap, deriving the same sharp cover
    /// and blurred backdrop as [`Self::get_or_decode`]. The URL is the stable in-memory cache key;
    /// no file is created and no filesystem metadata is consulted.
    pub fn get_or_decode_memory(&self, source: &str, bytes: &[u8]) -> CachedArtwork {
        let key = Path::new(source);
        if let Some(cached) = self.cache.lock().get(key) {
            return cached.ready().cloned();
        }

        // Keep the same forged-dimension guard as the disk decoder. It spans the full decode and
        // the one downsized pair, so a remote response can't inflate concurrent process RSS.
        let _oversized = memory_dimensions(bytes, MAX_SOURCE_DIM)
            .map(|(width, height)| u64::from(width) * u64::from(height))
            .and_then(large_decode_guard);
        let pair = decode_memory_capped_to(bytes, MAX_SOURCE_DIM, COVER_SIZE)
            .and_then(|decoded| pair_from_image(decoded, self.blur))?;
        self.cache.lock().put(key.to_owned(), Decoded::Ready(pair.clone()));
        Some(pair)
    }

    /// Drop every cached pair when the surface goes away. The caller pairs this with
    /// `allocator::trim()` so glibc hands the freed pages back; re-opening re-decodes.
    pub fn clear(&self) {
        self.cache.lock().clear();
    }

    /// Whether `path` has an entry — a hit or a remembered failure.
    #[cfg(test)]
    pub(crate) fn contains(&self, path: &Path) -> bool {
        self.cache.lock().contains(path)
    }

    /// How many entries are resident.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.cache.lock().len()
    }
}

/// Decode `path` **once**, then derive both halves from that single `DynamicImage`.
fn decode_artwork(path: &Path, blur_spec: Option<BlurSpec>) -> CachedArtwork {
    // `COVER_SIZE` rather than the blur band's target: both halves come off this one decode and
    // the tile is the larger of them, so it is what the source has to still cover.
    let _oversized = source_pixels(path).and_then(large_decode_guard);
    pair_from_image(decode_capped_to(path, MAX_SOURCE_DIM, COVER_SIZE).ok()?, blur_spec)
}

/// Both halves plus the measurement, from an image already in hand.
///
/// Split out for the curated heroes, whose source is a composed collage rather than a file.
///
/// The **seeds survive a `None` spec** — the aurora is what wants them — but nothing else of the
/// blur's preamble does. That second downscale exists to make `fast_blur` cheap, so with no blur to
/// make cheap the quantizer reads the cover tile already in hand and takes no brightness. The tile
/// is the better sample besides, sharp and aspect-preserved where the band's buffer is squashed.
pub(crate) fn pair_from_image(
    decoded: DynamicImage,
    blur_spec: Option<BlurSpec>,
) -> Option<ArtworkPair> {
    // Aspect-preserving, so a non-square cover keeps its ratio and the Slint side's
    // `image-fit: cover` crops it to the square tile.
    let (cover_w, cover_h) = fit_within(decoded.width(), decoded.height(), COVER_SIZE, COVER_SIZE);
    let rgb = decoded.into_rgb8();
    let cover = resize_shared_rgb8(&rgb, cover_w, cover_h, FilterType::Lanczos3)?;

    let Some(spec) = blur_spec else {
        let sample = BackdropSample::quantize(cover.as_bytes());
        return Some(ArtworkPair { cover, blur: None, sample });
    };

    // Downscale hard first, so the blur is cheap. The aspect distortion is deliberate — a square
    // cover squashed into a landscape band — and invisible once blurred and re-cropped;
    // `fast_blur`'s 3-pass box blur is indistinguishable from a true Gaussian here.
    let (band_w, band_h) = fit_within(BLUR_TARGET, spec.height, rgb.width(), rgb.height());
    let small = resize_rgb8_image(Cow::Owned(rgb), band_w, band_h, FilterType::Box)?;
    let blur = buffer_from_rgb(&fast_blur(&small, spec.sigma));

    // Seeds off the sharp downscale, brightness off the blurred one — `BackdropSample::measure`
    // argues why. Here rather than at the publisher: this runs on the blocking pool and is cached,
    // so both are paid once per cover rather than once per open.
    let sample = BackdropSample::measure(small.as_raw(), blur.as_bytes());

    Some(ArtworkPair { cover, blur: Some(blur), sample })
}

#[cfg(test)]
#[path = "tests/artwork_cache_tests.rs"]
mod tests;
