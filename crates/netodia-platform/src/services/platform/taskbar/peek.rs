//! DWM requests a fresh bitmap each time the user hovers over the thumbnail.

use image::{ImageFormat, Pixel, Rgba, imageops::FilterType};
use netodia_core::error::describe;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Dwm::DwmSetIconicLivePreviewBitmap;
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

use super::bitmap;

const LOGO: &[u8] = include_bytes!("../../../../../../assets/icons/netodia.png");
const BACKGROUND: [u8; 4] = [0x20, 0x20, 0x20, 0xff];

#[allow(unsafe_code, reason = "read the live window's client dimensions")]
pub(super) fn client_size(hwnd: HWND) -> Option<(u32, u32)> {
    let mut rect = RECT::default();
    // SAFETY: the subclass supplies a live HWND and a writable stack-local rectangle.
    unsafe { GetClientRect(hwnd, &raw mut rect) }.ok()?;
    let width = u32::try_from(rect.right).ok()?;
    let height = u32::try_from(rect.bottom).ok()?;
    (width > 0 && height > 0).then_some((width, height))
}

#[allow(unsafe_code, reason = "supply a 32-bit client bitmap in response to DWM")]
pub(super) fn send(hwnd: HWND, last_size: Option<(u32, u32)>) -> bool {
    let Some((width, height)) = last_size.or_else(|| client_size(hwnd)) else { return false };
    let Some(bitmap) = bitmap::draw_section(width, height, |bits| paint(bits, width, height))
    else {
        return false;
    };
    // SAFETY: DWM copies the live top-down DIB before the owning wrapper drops it.
    // This is the main window, so there is no tab offset or extra frame.
    if let Err(e) = unsafe { DwmSetIconicLivePreviewBitmap(hwnd, bitmap.0, None, 0) } {
        log::warn!("taskbar: could not set the Peek preview: {}", describe(&e));
        return false;
    }
    true
}

fn paint(bits: &mut [u8], width: u32, height: u32) {
    for pixel in bits.chunks_exact_mut(4) {
        pixel.copy_from_slice(&BACKGROUND);
    }
    let Ok(logo) = image::load_from_memory_with_format(LOGO, ImageFormat::Png) else { return };
    let edge = (width.min(height) / 3).clamp(1, logo.width());
    let logo = logo.resize(edge, edge, FilterType::Triangle).into_rgba8();
    let left = (width - logo.width()) / 2;
    let top = (height - logo.height()) / 2;
    for (x, y, pixel) in logo.enumerate_pixels() {
        let mut colour = Rgba(BACKGROUND);
        colour.blend(pixel);
        let [r, g, b, _] = colour.0;
        let offset = ((top + y) as usize * width as usize + (left + x) as usize) * 4;
        bits[offset..offset + 4].copy_from_slice(&[b, g, r, 255]);
    }
}

#[cfg(test)]
#[path = "tests/peek_tests.rs"]
mod tests;
