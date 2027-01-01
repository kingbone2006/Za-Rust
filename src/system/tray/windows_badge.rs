//! High-contrast unread counts for Windows. The masks are generated from the
//! bundled Inter Bold font by scripts/render_windows_badges.py, never at startup.

use image::{imageops, GrayAlphaImage, GrayImage, LumaA};
use std::sync::OnceLock;

const CELL: u32 = 64;
const BUBBLE: u32 = 100;
const DISC: u32 = 101;
const PILL: u32 = 103;
pub(super) const MAX_SIZE: usize = 256;

#[derive(Clone, Copy, Debug)]
pub(super) enum Badge {
    Tray,
    Taskbar,
}

/// The AND mask passed to CreateBitmap is 1 bpp, with **each row** WORD-aligned.
/// Check the color buffer here too, before copying it to the top-down 32-bit DIB.
pub(super) fn mask_bytes(size: usize, rgba_len: usize) -> Option<usize> {
    if !(1..=MAX_SIZE).contains(&size) || rgba_len != size * size * 4 {
        return None;
    }
    Some(size.div_ceil(16) * 2 * size)
}

fn masks() -> Option<&'static GrayImage> {
    static MASKS: OnceLock<Option<GrayImage>> = OnceLock::new();
    MASKS
        .get_or_init(|| {
            let image =
                image::load_from_memory(include_bytes!("../../../assets/windows-badges.png"))
                    .ok()?
                    .into_luma8();
            (image.dimensions() == (CELL * 10, CELL * 11)).then_some(image)
        })
        .as_ref()
}

pub(super) fn render(badge: Badge, count: i64, size: usize) -> Option<Vec<u8>> {
    if count <= 0 || !(1..=MAX_SIZE).contains(&size) {
        return None;
    }
    let sheet = masks()?;
    let digits = count.min(100) as u32 - 1;
    let (shape, rise, rgb) = match badge {
        Badge::Tray => (BUBBLE, 4, [0, 91, 214]),
        Badge::Taskbar => (if count < 10 { DISC } else { PILL }, 0, [211, 15, 53]),
    };
    // The taskbar mask has a narrow white rim to separate it from the ZR icon.
    let fill = if shape == BUBBLE { shape } else { shape + 1 };
    let sample =
        |tile: u32, x: u32, y: u32| sheet.get_pixel(tile % 10 * CELL + x, tile / 10 * CELL + y)[0];
    let layers = GrayAlphaImage::from_fn(CELL, CELL, |x, y| {
        let alpha = sample(shape, x, y);
        let ink = sample(digits, x, (y + rise).min(CELL - 1));
        let colored = u16::from(sample(fill, x, y)) * u16::from(255 - ink);
        LumaA([((colored + 127) / 255) as u8, alpha])
    });
    // Resize the coverage masks together, then recover straight RGBA. This avoids
    // dark fringes at fractional DPI when Win32 premultiplies the final pixels.
    let scaled = imageops::resize(
        &layers,
        size as u32,
        size as u32,
        imageops::FilterType::Lanczos3,
    );
    let mut pixels = Vec::with_capacity(size * size * 4);
    for &LumaA([color, alpha]) in scaled.pixels() {
        if alpha == 0 {
            pixels.extend([0; 4]);
            continue;
        }
        let a = u16::from(alpha);
        let c = u16::from(color.min(alpha));
        pixels.extend(rgb.map(|channel: u16| (255 - ((255 - channel) * c + a / 2) / a) as u8));
        pixels.push(alpha);
    }
    Some(pixels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gdi_mask_aligns_each_scanline_and_checks_the_dib() {
        for (size, bytes) in [(16, 32), (20, 80), (24, 96), (32, 128), (40, 240)] {
            let len = size * size * 4;
            assert_eq!(mask_bytes(size, len), Some(bytes));
            assert_eq!(mask_bytes(size, len - 1), None);
            assert_eq!(mask_bytes(size, len + 1), None);
        }
        assert_eq!(mask_bytes(0, 0), None);
        assert_eq!(mask_bytes(usize::MAX, 4), None);
    }

    #[test]
    fn counts_use_one_tile_each_and_saturate_at_99_plus() {
        for badge in [Badge::Tray, Badge::Taskbar] {
            let mut seen = std::collections::HashSet::new();
            for n in 1..=100 {
                assert!(seen.insert(render(badge, n, 16).unwrap()), "{badge:?} {n}");
            }
            assert_eq!(render(badge, 100, 16), render(badge, i64::MAX, 16));
            assert!(render(badge, 0, 16).is_none());
            assert!(render(badge, -1, 16).is_none());
            assert!(render(badge, 1, usize::MAX).is_none());
        }
    }

    #[test]
    fn windows_dpi_sizes_have_visible_ink_color_and_smooth_edges() {
        for size in [16, 20, 24, 28, 32, 48, 64] {
            for n in [1, 8, 10, 25, 99, 100] {
                for badge in [Badge::Tray, Badge::Taskbar] {
                    let data = render(badge, n, size).unwrap();
                    assert_eq!(data.len(), size * size * 4);
                    assert!(data[3] < 8);
                    let pixels = data.as_chunks::<4>().0.iter();
                    assert!(pixels.clone().any(|p| (30..225).contains(&p[3])));
                    assert!(pixels.clone().any(|p| p[3] > 240
                        && match badge {
                            Badge::Tray => p[2] > 200 && p[0] < 50,
                            Badge::Taskbar => p[0] > 200 && p[1] < 50,
                        }));
                    assert!(
                        pixels.enumerate().any(|(i, p)| {
                            let (x, y) = (i % size, i / size);
                            (size / 4..3 * size / 4).contains(&x)
                                && (size / 4..3 * size / 4).contains(&y)
                                && p.iter().all(|&v| v > 190)
                        }),
                        "{badge:?} {size} {n}"
                    );
                }
            }
        }
    }
}
