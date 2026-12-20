//! Helpers shared by the ingest tests: the corpora, and pictures whose geometry is known.

#![allow(
    dead_code,
    reason = "each test binary uses a different part of this module"
)]

use std::fs;
use std::path::PathBuf;

use wanjiru_engine::ingest::{Grey, Image, Orientation};

pub fn corpora() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../wanjiru-codecs/tests/corpora")
}

pub fn file(relative: &str) -> Vec<u8> {
    fs::read(corpora().join(relative)).unwrap_or_else(|e| panic!("{relative}: {e}"))
}

pub fn glyph(name: &str) -> Vec<u8> {
    file(&format!("glyphs/{name}.png"))
}

/// A small deterministic generator (xorshift64*).
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
}

pub fn fill(img: &mut Image<Grey>, x: u32, y: u32, w: u32, h: u32, value: u8) {
    for row in y..(y + h).min(img.height()) {
        let line = img.row_mut(row);
        let end = ((x + w) as usize).min(line.len());
        for sample in &mut line[x as usize..end] {
            *sample = value;
        }
    }
}

/// A page of lines of "words" (bars 12 pixels high), with a solid 17 x 17 mark in the left margin.
pub const MARK: (u32, u32) = (20, 300);
pub const MARK_CENTRE: (f64, f64) = (28.5, 308.5);

pub fn lined_page() -> Image<Grey> {
    let (width, height) = (1000, 700);
    let mut page = Image::<Grey>::filled(width, height, 255).expect("a valid size");
    let mut rng = Rng(0x5EED_0001);
    let mut y = 60;
    while y + 14 < height - 60 {
        let mut x = 90;
        while x + 100 < width - 90 {
            let w = 30 + (rng.next() % 60) as u32;
            fill(&mut page, x, y, w, 12, 0);
            x += w + 9 + (rng.next() % 6) as u32;
        }
        y += 30;
    }
    fill(&mut page, MARK.0, MARK.1, 17, 17, 0);
    page
}

/// The darkness-weighted centre of the pixels of `img` within `radius` of `(cx, cy)`, in pixel-edge
/// coordinates (the centre of pixel `(i, j)` is `(i + 0.5, j + 0.5)`).
pub fn centroid(img: &Image<Grey>, cx: f64, cy: f64, radius: f64) -> (f64, f64) {
    let (mut sum, mut sx, mut sy) = (0.0, 0.0, 0.0);
    for j in 0..img.height() {
        for i in 0..img.width() {
            let (x, y) = (f64::from(i) + 0.5, f64::from(j) + 0.5);
            if (x - cx).abs() <= radius && (y - cy).abs() <= radius {
                let weight = 255.0 - f64::from(img.row(j)[i as usize]);
                sum += weight;
                sx += weight * x;
                sy += weight * y;
            }
        }
    }
    assert!(sum > 0.0, "no mark near ({cx}, {cy})");
    (sx / sum, sy / sum)
}

pub const ALL: [Orientation; 8] = [
    Orientation::Normal,
    Orientation::MirrorHorizontal,
    Orientation::Rotate180,
    Orientation::MirrorVertical,
    Orientation::Transpose,
    Orientation::Rotate90Clockwise,
    Orientation::Transverse,
    Orientation::Rotate90CounterClockwise,
];
