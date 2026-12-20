//! Writing an image: a PNG whose DEFLATE stream is stored, not compressed.
//!
//! The decoders are the point of this crate; this is its one encoder, and it is kept as small as it can
//! be. It exists so that a tool can show what the pipeline produced (every viewer opens a PNG) and so that
//! a test can build an input without a Python script. A zlib stream made of *stored* blocks is valid
//! DEFLATE (RFC 1951, section 3.2.4), the file is a function of the pixels alone, and nothing in it needs
//! auditing beyond two checksums and a few headers. The price is size: a page takes its raw samples plus
//! one filter byte per row, five bytes per 65,535, and about 70 bytes of chunks.
//!
//! The samples are written as they are (filter 0, no interlacing, 8 bits per sample): grey for an
//! [`Image<Grey>`](wanjiru_imgproc::Image), RGB for an `Image<Rgb>`. A turn other than
//! [`Orientation::Normal`] is recorded in an `eXIf` chunk, the way a camera or a scanner records it,
//! and [`crate::decode`] reads it back.

use wanjiru_imgproc::{Image, Orientation, PixelFormat};

use crate::checksum::{adler32, crc32, crc32_update};

const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

/// The most bytes one stored DEFLATE block can hold (its length is 16 bits).
const STORED_MAX: usize = 65_535;

/// One PNG chunk: length, type, data, CRC of type and data.
fn chunk(out: &mut Vec<u8>, kind: [u8; 4], data: &[u8]) {
    // Image sizes are limited to 2^28 pixels (3 samples each) by `Image`, so a chunk is far below 2^31.
    #[allow(clippy::cast_possible_truncation, reason = "see above: below 2^31")]
    let length = data.len() as u32;
    out.extend_from_slice(&length.to_be_bytes());
    out.extend_from_slice(&kind);
    out.extend_from_slice(data);
    out.extend_from_slice(&crc32_update(crc32(&kind), data).to_be_bytes());
}

/// The EXIF block (big-endian TIFF) that says only the orientation.
fn exif_orientation(orientation: Orientation) -> Vec<u8> {
    let mut block = Vec::with_capacity(26);
    block.extend_from_slice(b"MM\0*"); // byte order and the TIFF magic number
    block.extend_from_slice(&8_u32.to_be_bytes()); // the directory follows the header
    block.extend_from_slice(&1_u16.to_be_bytes()); // one entry
    block.extend_from_slice(&0x0112_u16.to_be_bytes()); // tag: Orientation
    block.extend_from_slice(&3_u16.to_be_bytes()); // type: SHORT
    block.extend_from_slice(&1_u32.to_be_bytes()); // one value
    block.extend_from_slice(&orientation.exif_value().to_be_bytes()); // the value, left-justified
    block.extend_from_slice(&[0, 0]);
    block.extend_from_slice(&0_u32.to_be_bytes()); // no next directory
    block
}

/// The bytes of a PNG file holding `img`; see the module documentation.
#[must_use]
pub fn png<P: PixelFormat>(img: &Image<P>, orientation: Orientation) -> Vec<u8> {
    let row_len = img.row_len();
    let mut raw = Vec::with_capacity((row_len + 1) * img.height() as usize);
    for y in 0..img.height() {
        raw.push(0); // filter type: none
        raw.extend_from_slice(img.row(y));
    }
    let mut zlib = Vec::with_capacity(raw.len() + raw.len() / STORED_MAX * 5 + 16);
    zlib.extend_from_slice(&[0x78, 0x01]); // deflate, 32 KiB window; (0x78 * 256 + 1) is a multiple of 31
    let blocks = raw.chunks(STORED_MAX);
    let last = blocks.len().saturating_sub(1);
    for (i, block) in blocks.enumerate() {
        #[allow(
            clippy::cast_possible_truncation,
            reason = "a block is at most 65,535 bytes"
        )]
        let length = block.len() as u16;
        zlib.push(u8::from(i == last)); // BFINAL in bit 0, BTYPE 00 (stored) in bits 1 and 2
        zlib.extend_from_slice(&length.to_le_bytes());
        zlib.extend_from_slice(&(!length).to_le_bytes());
        zlib.extend_from_slice(block);
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut header = Vec::with_capacity(13);
    header.extend_from_slice(&img.width().to_be_bytes());
    header.extend_from_slice(&img.height().to_be_bytes());
    // 8 bits per sample; colour type 0 (grey) or 2 (RGB); deflate; adaptive filtering; no interlacing.
    header.extend_from_slice(&[8, if P::CHANNELS == 1 { 0 } else { 2 }, 0, 0, 0]);

    let mut out = Vec::with_capacity(zlib.len() + 128);
    out.extend_from_slice(&SIGNATURE);
    chunk(&mut out, *b"IHDR", &header);
    if orientation != Orientation::Normal {
        chunk(&mut out, *b"eXIf", &exif_orientation(orientation));
    }
    chunk(&mut out, *b"IDAT", &zlib);
    chunk(&mut out, *b"IEND", &[]);
    out
}

#[cfg(test)]
mod tests {
    use wanjiru_imgproc::{Grey, Rgb};

    use super::*;
    use crate::{Limits, Pixels, decode};

    const ALL: [Orientation; 8] = [
        Orientation::Normal,
        Orientation::MirrorHorizontal,
        Orientation::Rotate180,
        Orientation::MirrorVertical,
        Orientation::Transpose,
        Orientation::Rotate90Clockwise,
        Orientation::Transverse,
        Orientation::Rotate90CounterClockwise,
    ];

    fn grey(width: u32, height: u32) -> Image<Grey> {
        let samples = (0..width * height)
            .map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8)
            .collect();
        Image::from_raw(width, height, samples).expect("a valid size")
    }

    #[test]
    fn a_grey_image_comes_back_sample_for_sample() {
        // 400 x 400 is 160,400 bytes of rows: three stored blocks, the last one short.
        for (w, h) in [(1, 1), (7, 5), (255, 3), (400, 400), (1, 70_000)] {
            let img = grey(w, h);
            let decoded =
                decode(&png(&img, Orientation::Normal), &Limits::default()).expect("decodes");
            assert_eq!(decoded.pixels, Pixels::Grey(img), "{w} x {h}");
            assert_eq!(decoded.orientation, Orientation::Normal);
            assert!(decoded.warnings.is_empty(), "{:?}", decoded.warnings);
        }
    }

    #[test]
    fn a_colour_image_comes_back_sample_for_sample() {
        let samples = (0_u32..30 * 20 * 3)
            .map(|i| u8::try_from(i * 37 % 256).expect("below 256"))
            .collect();
        let img = Image::<Rgb>::from_raw(30, 20, samples).expect("a valid size");
        let decoded = decode(&png(&img, Orientation::Normal), &Limits::default()).expect("decodes");
        assert_eq!(decoded.pixels, Pixels::Rgb(img));
    }

    #[test]
    fn every_orientation_is_read_back() {
        let img = grey(9, 4);
        for orientation in ALL {
            let decoded = decode(&png(&img, orientation), &Limits::default()).expect("decodes");
            assert_eq!(decoded.orientation, orientation);
            assert_eq!(decoded.pixels, Pixels::Grey(img.clone()));
            assert!(
                decoded.warnings.is_empty(),
                "{orientation:?}: {:?}",
                decoded.warnings
            );
        }
    }

    /// The bytes of a 3 x 2 grey image as an independent writer makes them: Python's `struct` and
    /// `zlib` (level 0 gives stored blocks), following the PNG specification and not this module.
    ///
    /// ```text
    /// raw = b"\x00\x00\x40\xff" + b"\x00\x10\x80\xf0"   # a filter byte and 3 samples per row
    /// chunks: IHDR 3 2 8 0 0 0 0, IDAT zlib.compress(raw, 0), IEND
    /// ```
    #[test]
    fn the_bytes_are_those_of_an_independent_writer() {
        let img =
            Image::<Grey>::from_raw(3, 2, vec![0x00, 0x40, 0xFF, 0x10, 0x80, 0xF0]).expect("valid");
        let expected = hex(EXPECTED_3X2);
        assert_eq!(png(&img, Orientation::Normal), expected);
    }

    /// Written by `tools/oracles/write_png_stored.py` (Python's `struct` and `zlib`; no shared code),
    /// which also checks that this constant is what it makes (`--check`).
    const EXPECTED_3X2: &str = "89504e470d0a1a0a0000000d4948445200000003000000020800000000b81f39\
                                c600000013494441547801010800f7ff000040ff001080f008a302c08067969f\
                                0000000049454e44ae426082";

    fn hex(text: &str) -> Vec<u8> {
        let digits: Vec<u8> = text.bytes().filter(u8::is_ascii_hexdigit).collect();
        digits
            .chunks(2)
            .map(|pair| {
                let text = std::str::from_utf8(pair).expect("ascii");
                u8::from_str_radix(text, 16).expect("hex")
            })
            .collect()
    }
}
