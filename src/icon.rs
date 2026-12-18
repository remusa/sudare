//! The Sudare mark: a bamboo blind - horizontal slats bound by two cords.
//!
//! One source for every place the mark appears: the tray icon at runtime and
//! the embedded executable icon (`examples/make-icon.rs` writes the `.ico`).

/// Bamboo slat.
const SLAT: [u8; 3] = [0xC9, 0xA8, 0x6A];
/// Binding cord, in the window accent.
const CORD: [u8; 3] = [0x00, 0xC8, 0xA0];

const SLATS: usize = 5;
/// Where the blind starts and ends, as a fraction of the icon side.
const TOP: f32 = 0.12;
const BOTTOM: f32 = 0.90;
const LEFT: f32 = 0.10;
const RIGHT: f32 = 0.90;
/// Cord width as a fraction of the side.
const CORD_W: f32 = 0.045;
const CORDS: [f32; 2] = [0.30, 0.70];

/// Colour at a point, in `0..=1` icon coordinates; alpha 0 outside the mark.
fn sample(x: f32, y: f32) -> [u8; 4] {
    let in_span = (TOP..=BOTTOM + 0.02).contains(&y);
    if in_span {
        for cx in CORDS {
            if (x - cx).abs() <= CORD_W / 2.0 {
                return [CORD[0], CORD[1], CORD[2], 255];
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
            return [SLAT[0], SLAT[1], SLAT[2], 255];
        }
        i += 1;
    }
    [0, 0, 0, 0]
}

/// Straight RGBA pixels, `size` x `size`, of the mark - anti-aliased by
/// sampling 4x4 sub-pixels and averaging their coverage.
pub fn mark_rgba(size: u32) -> Vec<u8> {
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
                    let c = sample(fx, fy);
                    let a = f32::from(c[3]) / 255.0;
                    acc[0] += f32::from(c[0]) * a;
                    acc[1] += f32::from(c[1]) * a;
                    acc[2] += f32::from(c[2]) * a;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mark_covers_slats_and_cords_and_stays_transparent_around_them() {
        let px = mark_rgba(64);
        let at = |x: u32, y: u32| {
            let i = ((y * 64 + x) * 4) as usize;
            [px[i], px[i + 1], px[i + 2], px[i + 3]]
        };
        // Corners are outside the blind.
        assert_eq!(at(0, 0)[3], 0);
        assert_eq!(at(63, 63)[3], 0);
        // The first slat, away from a cord.
        let first = at(52, (TOP * 64.0) as u32 + 1);
        assert_eq!(first[3], 255);
        assert_eq!(&first[..3], &SLAT);
        // A cord pixel, in the gap between two slats.
        let pitch = (BOTTOM - TOP) / SLATS as f32;
        let gap_y = ((TOP + pitch * 0.9) * 64.0) as u32;
        let cord = at((CORDS[0] * 64.0) as u32, gap_y);
        assert_eq!(cord[3], 255);
        assert_eq!(&cord[..3], &CORD);
    }
}
