//! 6-color Waveshare PhotoPainter palette dithering and `palette4-v1` wire codec.
//!
//! Hardware color codes (matching Waveshare Rev2 EPD driver):
//! - 0: Black   (0, 0, 0)
//! - 1: White   (255, 255, 255)
//! - 2: Yellow  (255, 255, 0)
//! - 3: Red     (255, 0, 0)
//! - 4: reserved (invalid on wire)
//! - 5: Blue    (0, 0, 255)
//! - 6: Green   (0, 255, 0)
//!
//! Wire format (`192,054` bytes):
//! - `[0..54]`: standard 800x480 24-bit uncompressed BMP header
//! - `[54..192054]`: bottom-up rows (`y = 479..0`), left-to-right (`x = 0..799`),
//!   2 pixels per byte: `(left_code << 4) | right_code`.

use image::{Rgb, RgbImage};
use sha2::{Digest, Sha256};
use thiserror::Error;

pub const FRAME_WIDTH: u32 = 800;
pub const FRAME_HEIGHT: u32 = 480;
pub const BMP_HEADER_LEN: usize = 54;
pub const PALETTE4_DATA_LEN: usize = (FRAME_WIDTH as usize * FRAME_HEIGHT as usize) / 2;
pub const PALETTE4_LEN: usize = BMP_HEADER_LEN + PALETTE4_DATA_LEN; // 192,054
pub const CANONICAL_BMP_LEN: usize = BMP_HEADER_LEN + FRAME_WIDTH as usize * FRAME_HEIGHT as usize * 3; // 1,152,054

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaletteEntry {
    pub code: u8,
    pub rgb: [u8; 3],
}

pub const EPD6_PALETTE: [PaletteEntry; 6] = [
    PaletteEntry { code: 0, rgb: [0, 0, 0] },       // Black
    PaletteEntry { code: 1, rgb: [255, 255, 255] }, // White
    PaletteEntry { code: 2, rgb: [255, 255, 0] },   // Yellow
    PaletteEntry { code: 3, rgb: [255, 0, 0] },     // Red
    PaletteEntry { code: 5, rgb: [0, 0, 255] },     // Blue
    PaletteEntry { code: 6, rgb: [0, 255, 0] },     // Green
];

#[derive(Debug, Error)]
pub enum PaletteError {
    #[error("frame dimensions must be 800x480, got {0}x{1}")]
    BadDimensions(u32, u32),
    #[error("invalid palette4 length: expected 192054, got {0}")]
    BadLength(usize),
    #[error("invalid BMP header")]
    BadHeader,
    #[error("invalid hardware color code {0}")]
    InvalidColorCode(u8),
}

pub fn color_rgb(code: u8) -> Result<[u8; 3], PaletteError> {
    match code {
        0 => Ok([0, 0, 0]),
        1 => Ok([255, 255, 255]),
        2 => Ok([255, 255, 0]),
        3 => Ok([255, 0, 0]),
        5 => Ok([0, 0, 255]),
        6 => Ok([0, 255, 0]),
        other => Err(PaletteError::InvalidColorCode(other)),
    }
}

fn nearest_palette(r: f32, g: f32, b: f32) -> PaletteEntry {
    let mut best = EPD6_PALETTE[0];
    let mut best_dist = f32::INFINITY;
    for entry in EPD6_PALETTE {
        let dr = r - entry.rgb[0] as f32;
        let dg = g - entry.rgb[1] as f32;
        let db = b - entry.rgb[2] as f32;
        let dist = dr * dr + dg * dg + db * db;
        if dist < best_dist {
            best_dist = dist;
            best = entry;
        }
    }
    best
}

pub fn build_bmp_header() -> [u8; BMP_HEADER_LEN] {
    let mut h = [0u8; BMP_HEADER_LEN];
    h[0] = b'B';
    h[1] = b'M';
    h[2..6].copy_from_slice(&(CANONICAL_BMP_LEN as u32).to_le_bytes());
    h[10..14].copy_from_slice(&(BMP_HEADER_LEN as u32).to_le_bytes());
    h[14..18].copy_from_slice(&40u32.to_le_bytes());
    h[18..22].copy_from_slice(&(FRAME_WIDTH as i32).to_le_bytes());
    h[22..26].copy_from_slice(&(FRAME_HEIGHT as i32).to_le_bytes());
    h[26..28].copy_from_slice(&1u16.to_le_bytes());
    h[28..30].copy_from_slice(&24u16.to_le_bytes());
    h[34..38].copy_from_slice(&((FRAME_WIDTH * FRAME_HEIGHT * 3) as u32).to_le_bytes());
    h
}

pub fn validate_bmp_header(h: &[u8]) -> Result<(), PaletteError> {
    if h.len() < BMP_HEADER_LEN || h[0] != b'B' || h[1] != b'M' {
        return Err(PaletteError::BadHeader);
    }
    let file_size = u32::from_le_bytes(h[2..6].try_into().unwrap()) as usize;
    let offset = u32::from_le_bytes(h[10..14].try_into().unwrap()) as usize;
    let dib_size = u32::from_le_bytes(h[14..18].try_into().unwrap());
    let width = i32::from_le_bytes(h[18..22].try_into().unwrap());
    let height = i32::from_le_bytes(h[22..26].try_into().unwrap());
    let planes = u16::from_le_bytes(h[26..28].try_into().unwrap());
    let bpp = u16::from_le_bytes(h[28..30].try_into().unwrap());
    let compression = u32::from_le_bytes(h[30..34].try_into().unwrap());
    if file_size != CANONICAL_BMP_LEN
        || offset != BMP_HEADER_LEN
        || dib_size != 40
        || width != FRAME_WIDTH as i32
        || height != FRAME_HEIGHT as i32
        || planes != 1
        || bpp != 24
        || compression != 0
    {
        return Err(PaletteError::BadHeader);
    }
    Ok(())
}

/// Dither an 800x480 RGB image using Floyd-Steinberg into `palette4-v1` bytes and compute its SHA-256.
pub fn encode_palette4(img: &RgbImage) -> Result<(Vec<u8>, [u8; 32]), PaletteError> {
    if img.width() != FRAME_WIDTH || img.height() != FRAME_HEIGHT {
        return Err(PaletteError::BadDimensions(img.width(), img.height()));
    }
    let w = FRAME_WIDTH as usize;
    let h = FRAME_HEIGHT as usize;
    let mut buf = vec![[0.0f32; 3]; w * h];
    for (idx, px) in img.pixels().enumerate() {
        buf[idx] = [px[0] as f32, px[1] as f32, px[2] as f32];
    }

    let mut codes = vec![0u8; w * h];
    for y in 0..h {
        for x in 0..w {
            let idx = y * w + x;
            let old = buf[idx];
            let r = old[0].clamp(0.0, 255.0);
            let g = old[1].clamp(0.0, 255.0);
            let b = old[2].clamp(0.0, 255.0);
            let chosen = nearest_palette(r, g, b);
            codes[idx] = chosen.code;

            let er = r - chosen.rgb[0] as f32;
            let eg = g - chosen.rgb[1] as f32;
            let eb = b - chosen.rgb[2] as f32;

            let diffuse = |buf: &mut Vec<[f32; 3]>, nx: isize, ny: isize, factor: f32| {
                if nx >= 0 && nx < w as isize && ny >= 0 && ny < h as isize {
                    let p = &mut buf[ny as usize * w + nx as usize];
                    p[0] += er * factor;
                    p[1] += eg * factor;
                    p[2] += eb * factor;
                }
            };
            let xi = x as isize;
            let yi = y as isize;
            diffuse(&mut buf, xi + 1, yi, 7.0 / 16.0);
            diffuse(&mut buf, xi - 1, yi + 1, 3.0 / 16.0);
            diffuse(&mut buf, xi, yi + 1, 5.0 / 16.0);
            diffuse(&mut buf, xi + 1, yi + 1, 1.0 / 16.0);
        }
    }

    let mut out = Vec::with_capacity(PALETTE4_LEN);
    out.extend_from_slice(&build_bmp_header());
    // BMP stores rows bottom-up (y = 479 down to 0).
    for y in (0..h).rev() {
        let row_start = y * w;
        for x in (0..w).step_by(2) {
            let left = codes[row_start + x];
            let right = codes[row_start + x + 1];
            out.push((left << 4) | right);
        }
    }
    debug_assert_eq!(out.len(), PALETTE4_LEN);
    let sha: [u8; 32] = Sha256::digest(&out).into();
    Ok((out, sha))
}

/// Decode and validate a `palette4-v1` wire payload back into an 800x480 RGB image.
pub fn decode_palette4(bytes: &[u8]) -> Result<RgbImage, PaletteError> {
    if bytes.len() != PALETTE4_LEN {
        return Err(PaletteError::BadLength(bytes.len()));
    }
    validate_bmp_header(&bytes[..BMP_HEADER_LEN])?;

    let w = FRAME_WIDTH as usize;
    let h = FRAME_HEIGHT as usize;
    let mut img = RgbImage::new(FRAME_WIDTH, FRAME_HEIGHT);
    let data = &bytes[BMP_HEADER_LEN..];

    for (bmp_row, chunk) in data.chunks_exact(w / 2).enumerate() {
        let y = (h - 1 - bmp_row) as u32;
        for (pair_idx, &byte) in chunk.iter().enumerate() {
            let left = color_rgb(byte >> 4)?;
            let right = color_rgb(byte & 0x0f)?;
            let x = (pair_idx * 2) as u32;
            img.put_pixel(x, y, Rgb(left));
            img.put_pixel(x + 1, y, Rgb(right));
        }
    }
    Ok(img)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_decode_exact_six_colors_roundtrip() {
        let mut src = RgbImage::new(FRAME_WIDTH, FRAME_HEIGHT);
        for y in 0..FRAME_HEIGHT {
            for x in 0..FRAME_WIDTH {
                let entry = EPD6_PALETTE[((x / 100 + y / 80) as usize) % EPD6_PALETTE.len()];
                src.put_pixel(x, y, Rgb(entry.rgb));
            }
        }
        let (wire, sha) = encode_palette4(&src).unwrap();
        assert_eq!(wire.len(), 192_054);
        assert_eq!(sha, <[u8; 32]>::from(Sha256::digest(&wire)));

        let decoded = decode_palette4(&wire).unwrap();
        assert_eq!(decoded, src);
    }

    #[test]
    fn dithered_gradient_uses_only_six_colors() {
        let mut src = RgbImage::new(FRAME_WIDTH, FRAME_HEIGHT);
        for y in 0..FRAME_HEIGHT {
            for x in 0..FRAME_WIDTH {
                src.put_pixel(
                    x,
                    y,
                    Rgb([
                        ((x * 255) / FRAME_WIDTH) as u8,
                        ((y * 255) / FRAME_HEIGHT) as u8,
                        128,
                    ]),
                );
            }
        }
        let (wire, _) = encode_palette4(&src).unwrap();
        let decoded = decode_palette4(&wire).unwrap();
        for px in decoded.pixels() {
            assert!(EPD6_PALETTE.iter().any(|e| e.rgb == px.0));
        }
    }

    #[test]
    fn reject_reserved_code_and_bad_dimensions() {
        let small = RgbImage::new(100, 100);
        assert!(matches!(
            encode_palette4(&small),
            Err(PaletteError::BadDimensions(100, 100))
        ));

        let img = RgbImage::from_pixel(FRAME_WIDTH, FRAME_HEIGHT, Rgb([255, 255, 255]));
        let (mut wire, _) = encode_palette4(&img).unwrap();
        wire[BMP_HEADER_LEN] = 0x41; // reserved code 4
        assert!(matches!(
            decode_palette4(&wire),
            Err(PaletteError::InvalidColorCode(4))
        ));
    }
}
