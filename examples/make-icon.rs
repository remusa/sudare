//! Writes `assets/sudare.ico` from the plated mark in `src/icon.rs`.
//!
//! Run from the repo root with `cargo run --example make-icon` and commit the
//! result: the executable icon (build.rs -> sudare.rc) embeds that file, and
//! the tray draws the same mark at runtime.

#[path = "../src/icon.rs"]
mod icon;

/// The sizes Windows asks for: the shell list, small buttons, the taskbar, the
/// Alt-Tab and large-icon views, and the 256 px jumbo view.
const SIZES: [u32; 6] = [16, 24, 32, 48, 64, 256];

/// One ICO image as a 32-bit BMP: BITMAPINFOHEADER with the height doubled
/// (colour and mask), BGRA rows bottom-up, then the 1-bit AND mask (all zero -
/// the alpha channel already carries transparency).
fn bmp_image(rgba: &[u8], size: u32) -> Vec<u8> {
    let n = size as usize;
    let mask_row = (n + 31) / 32 * 4;
    let mask = mask_row * n;
    let image = n * n * 4;
    let mut out = Vec::with_capacity(40 + image + mask);
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(size as i32).to_le_bytes());
    out.extend_from_slice(&((size * 2) as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&((image + mask) as u32).to_le_bytes());
    for _ in 0..4 {
        out.extend_from_slice(&0i32.to_le_bytes());
    }
    for y in (0..n).rev() {
        for x in 0..n {
            let i = (y * n + x) * 4;
            out.extend_from_slice(&[rgba[i + 2], rgba[i + 1], rgba[i], rgba[i + 3]]);
        }
    }
    out.resize(out.len() + mask, 0);
    out
}

fn main() {
    let images: Vec<(u32, Vec<u8>)> =
        SIZES.iter().map(|&s| (s, bmp_image(&icon::plate_rgba(s), s))).collect();
    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&(images.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * images.len() as u32;
    for (size, data) in &images {
        let dim = if *size >= 256 { 0 } else { *size as u8 };
        out.extend_from_slice(&[dim, dim, 0, 0]);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += data.len() as u32;
    }
    for (_, data) in &images {
        out.extend_from_slice(data);
    }
    std::fs::create_dir_all("assets").expect("assets dir");
    std::fs::write("assets/sudare.ico", &out).expect("write icon");
    println!("assets/sudare.ico: {} bytes, sizes {:?}", out.len(), SIZES);
}
