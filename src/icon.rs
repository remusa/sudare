//! The Sudare mark: a bamboo blind - horizontal slats bound by two cords.
//!
//! One source for every place the mark appears: the tray icon at runtime and
//! the embedded executable icon (`examples/make-icon.rs` writes the `.ico`).
//!
//! Two renderings of the same mark:
//! - [`mark_rgba`] - the bare mark on transparency (the tray, over any taskbar).
//! - [`plate_rgba`] - the mark on the deck-icon plate the OpenDeck keys use
//!   (Catppuccin Mocha base, rounded corners, an accent bar on top), so the app
//!   icon sits in the same family as the icons made for the stream deck.

/// Pastel bamboo slat (Catppuccin Mocha peach).
const SLAT: [u8; 3] = [0xfa, 0xb3, 0x87];
/// Binding cord and plate accent (Catppuccin Mocha teal).
const CORD: [u8; 3] = [0x94, 0xe2, 0xd5];
/// Plate background (Catppuccin Mocha base).
const BASE: [u8; 3] = [0x1e, 0x1e, 0x2e];

const SLATS: usize = 5;
/// Where the blind starts and ends, as a fraction of the icon side.
const TOP: f32 = 0.14;
const BOTTOM: f32 = 0.90;
const LEFT: f32 = 0.12;
const RIGHT: f32 = 0.88;
/// Cord width as a fraction of the side.
const CORD_W: f32 = 0.045;
const CORDS: [f32; 2] = [0.32, 0.68];
/// Corner radius of the plate, and height of its accent bar.
const PLATE_RADIUS: f32 = 0.125;
const ACCENT_H: f32 = 0.028;

/// Colour at a point of the mark, in `0..=1` icon coordinates; none outside it.
fn mark(x: f32, y: f32) -> Option<[u8; 3]> {
    if (TOP..=BOTTOM + 0.02).contains(&y) {
        for cx in CORDS {
            if (x - cx).abs() <= CORD_W / 2.0 {
                return Some(CORD);
            }
        }
    }
    let pitch = (BOTTOM - TOP) / SLATS as f32;
    // A slat covers 60% of its pitch, leaving a visible gap at any size.
    let h = pitch * 0.6;
    let mut i = 0;
    while i < SLATS {
        let y0 = TOP + i as f32 * pitch;
        if y >= y0 && y < y0 + h && (LEFT..=RIGHT).contains(&x) {
            return Some(SLAT);
        }
        i += 1;
    }
    None
}

/// Whether a point lies inside a rounded square spanning `0..=1` with radius `r`.
fn in_plate(x: f32, y: f32) -> bool {
    let r = PLATE_RADIUS;
    let cx = x.clamp(r, 1.0 - r);
    let cy = y.clamp(r, 1.0 - r);
    let (dx, dy) = (x - cx, y - cy);
    dx * dx + dy * dy <= r * r
}

/// Colour at a point of the plated icon: accent bar, then mark, then base.
fn plated(x: f32, y: f32) -> [u8; 4] {
    if !in_plate(x, y) {
        return [0, 0, 0, 0];
    }
    let c = if y < ACCENT_H { CORD } else { mark(x, y).unwrap_or(BASE) };
    [c[0], c[1], c[2], 255]
}

/// Averages `4x4` sub-samples of `f` per pixel into straight RGBA.
fn render(size: u32, f: fn(f32, f32) -> [u8; 4]) -> Vec<u8> {
    const SS: u32 = 4;
    let mut px = vec![0u8; (size * size * 4) as usize];
    let n = size as f32;
    for y in 0..size {
        for x in 0..size {
            // Premultiplied accumulation, un-premultiplied once at the end.
            let mut acc = [0f32; 4];
            for sy in 0..SS {
                for sx in 0..SS {
                    let fx = (x as f32 + (sx as f32 + 0.5) / SS as f32) / n;
                    let fy = (y as f32 + (sy as f32 + 0.5) / SS as f32) / n;
                    let c = f(fx, fy);
                    let a = f32::from(c[3]) / 255.0;
                    for ch in 0..3 {
                        acc[ch] += f32::from(c[ch]) * a;
                    }
                    acc[3] += a;
                }
            }
            let k = (SS * SS) as f32;
            let a = acc[3] / k;
            let idx = ((y * size + x) * 4) as usize;
            if a > 0.0 {
                for ch in 0..3 {
                    px[idx + ch] = (acc[ch] / k / a).round().clamp(0.0, 255.0) as u8;
                }
            }
            px[idx + 3] = (a * 255.0).round() as u8;
        }
    }
    px
}

/// The bare mark on transparency, `size` x `size`, anti-aliased - the tray icon.
pub fn mark_rgba(size: u32) -> Vec<u8> {
    render(size, |x, y| match mark(x, y) {
        Some(c) => [c[0], c[1], c[2], 255],
        None => [0, 0, 0, 0],
    })
}

/// The mark on the deck-icon plate - the executable icon.
#[allow(dead_code)] // Only examples/make-icon calls it; the app draws the tray variant.
pub fn plate_rgba(size: u32) -> Vec<u8> {
    render(size, plated)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(px: &[u8], size: u32, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * size + x) * 4) as usize;
        [px[i], px[i + 1], px[i + 2], px[i + 3]]
    }

    #[test]
    fn the_mark_covers_slats_and_cords_and_stays_transparent_around_them() {
        let px = mark_rgba(64);
        // Corners are outside the blind.
        assert_eq!(at(&px, 64, 0, 0)[3], 0);
        assert_eq!(at(&px, 64, 63, 63)[3], 0);
        // The first slat, away from a cord.
        let first = at(&px, 64, 52, (TOP * 64.0) as u32 + 1);
        assert_eq!(first[3], 255);
        assert_eq!(&first[..3], &SLAT);
        // A cord pixel, in the gap between two slats.
        let pitch = (BOTTOM - TOP) / SLATS as f32;
        let gap_y = ((TOP + pitch * 0.9) * 64.0) as u32;
        let cord = at(&px, 64, (CORDS[0] * 64.0) as u32, gap_y);
        assert_eq!(cord[3], 255);
        assert_eq!(&cord[..3], &CORD);
    }

    #[test]
    fn the_plate_is_rounded_accented_and_opaque_inside() {
        let px = plate_rgba(64);
        // Rounded corner: the very corner is outside the plate.
        assert_eq!(at(&px, 64, 0, 0)[3], 0);
        // Centre: slats or base, never transparent.
        assert_eq!(at(&px, 64, 32, 32)[3], 255);
        // The accent bar spans the top inside the rounding.
        let top = at(&px, 64, 32, 0);
        assert_eq!(top[3], 255);
        assert_eq!(&top[..3], &CORD);
        // Between slats, away from cords: the plate base shows through.
        let pitch = (BOTTOM - TOP) / SLATS as f32;
        let gap = at(&px, 64, 10, ((TOP + pitch * 0.9) * 64.0) as u32);
        assert_eq!(gap[3], 255);
        assert_eq!(&gap[..3], &BASE);
    }
}
