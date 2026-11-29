//! PNG decoder (ISO/IEC 15948, PNG 1.2 with the 1.5 `eXIf` chunk).
//!
//! Every colour type and bit depth, Adam7 interlacing, `tRNS`, `pHYs`, `iCCP` and `eXIf` are read.
//! Output is 8-bit grey or 8-bit RGB (see [`Pixels`]):
//!
//! - grey (colour types 0 and 4) gives grey, RGB (types 2 and 6) gives RGB, and a palette gives grey if
//!   every colour of the palette is grey and RGB otherwise;
//! - 1, 2 and 4-bit samples are scaled to the full range (`v * 255 / (2^depth - 1)`);
//! - 16-bit samples are rounded to 8 bits (`(v * 255 + 32767) / 65535`);
//! - transparency (an alpha channel, a `tRNS` colour or palette alpha) is composited over white
//!   (`(c * a + 255 * (255 - a) + 127) / 255`), after the samples have been narrowed to 8 bits;
//! - gamma and colour profiles are recorded, not applied.
//!
//! What is strict and what is not: a bad CRC or Adler-32 in the image data, an unknown critical chunk, an
//! impossible header, a filter type above 4, a palette index outside the palette, image data longer or
//! shorter than the header says: errors. A bad CRC in an ancillary chunk, unreadable EXIF or ICC data, a
//! missing `IEND`, damage after the image data, a stray `PLTE`: warnings, because the pixels are known to
//! be complete. Animated PNG decodes as its default image.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    reason = "sample values, channel counts and row geometry are bounded by the header checks (depth at most 16, at most 8 samples per pixel, sides at most 2^31) and every size is computed in u64 before it is narrowed"
)]

use std::borrow::Cow;

use wanjiru_imgproc::{Grey, Image, Orientation, Rgb};
use wanjiru_types::{ErrorKind, Result, WnjError, codes};

use crate::checksum::crc32;
use crate::decoded::{Decoded, Info, Pixels, Warning};
use crate::exif::{self, Density};
use crate::inflate;
use crate::limits::Budget;
use crate::sniff::Format;

const SIGNATURE: [u8; 8] = *b"\x89PNG\r\n\x1a\n";
/// An embedded ICC profile may expand to at most this many bytes; a larger one is dropped.
const MAX_ICC_BYTES: usize = 8 << 20;
/// Adam7: `(x0, y0, dx, dy)` of the seven passes.
const ADAM7: [(u32, u32, u32, u32); 7] = [
    (0, 0, 8, 8),
    (4, 0, 8, 8),
    (0, 4, 4, 8),
    (2, 0, 4, 4),
    (0, 2, 2, 4),
    (1, 0, 2, 2),
    (0, 1, 1, 2),
];

fn corrupt(message: impl Into<String>) -> WnjError {
    WnjError::new(
        codes::CORRUPT,
        ErrorKind::Corrupt,
        format!("png: {}", message.into()),
    )
}

fn truncated(message: impl Into<String>) -> WnjError {
    WnjError::new(
        codes::TRUNCATED,
        ErrorKind::Corrupt,
        format!("png: {}", message.into()),
    )
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Colour {
    Grey,
    Rgb,
    Palette,
    GreyAlpha,
    Rgba,
}

impl Colour {
    const fn channels(self) -> usize {
        match self {
            Self::Grey | Self::Palette => 1,
            Self::GreyAlpha => 2,
            Self::Rgb => 3,
            Self::Rgba => 4,
        }
    }
}

/// One Adam7 pass, or the whole image when it is not interlaced.
#[derive(Copy, Clone, Debug)]
struct Pass {
    x0: u32,
    y0: u32,
    dx: u32,
    dy: u32,
    width: u32,
    height: u32,
}

#[derive(Copy, Clone, Debug)]
struct Header {
    width: u32,
    height: u32,
    depth: u8,
    colour: Colour,
    interlaced: bool,
}

impl Header {
    fn parse(data: &[u8]) -> Result<Self> {
        let width = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
        let height = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
        let (depth, colour_code, compression, filter, interlace) =
            (data[8], data[9], data[10], data[11], data[12]);
        if width == 0 || height == 0 || width > 0x7FFF_FFFF || height > 0x7FFF_FFFF {
            return Err(corrupt(format!(
                "the header declares a size of {width} x {height}"
            )));
        }
        let (colour, depths): (Colour, &[u8]) = match colour_code {
            0 => (Colour::Grey, &[1, 2, 4, 8, 16]),
            2 => (Colour::Rgb, &[8, 16]),
            3 => (Colour::Palette, &[1, 2, 4, 8]),
            4 => (Colour::GreyAlpha, &[8, 16]),
            6 => (Colour::Rgba, &[8, 16]),
            other => return Err(corrupt(format!("the header names colour type {other}"))),
        };
        if !depths.contains(&depth) {
            return Err(corrupt(format!(
                "a bit depth of {depth} is not allowed for colour type {colour_code}"
            )));
        }
        if compression != 0 {
            return Err(corrupt(format!("unknown compression method {compression}")));
        }
        if filter != 0 {
            return Err(corrupt(format!("unknown filter method {filter}")));
        }
        if interlace > 1 {
            return Err(corrupt(format!("unknown interlace method {interlace}")));
        }
        Ok(Self {
            width,
            height,
            depth,
            colour,
            interlaced: interlace == 1,
        })
    }

    const fn bits_per_pixel(&self) -> usize {
        self.colour.channels() * self.depth as usize
    }

    /// Bytes of one row of `width` pixels, without the filter byte.
    fn row_bytes(&self, width: u32) -> u64 {
        (u64::from(width) * self.bits_per_pixel() as u64).div_ceil(8)
    }

    /// The distance, in bytes, to the corresponding byte of the previous pixel (at least one).
    const fn filter_unit(&self) -> usize {
        let bytes = self.bits_per_pixel() / 8;
        if bytes == 0 { 1 } else { bytes }
    }

    fn passes(&self) -> Vec<Pass> {
        if !self.interlaced {
            return vec![Pass {
                x0: 0,
                y0: 0,
                dx: 1,
                dy: 1,
                width: self.width,
                height: self.height,
            }];
        }
        ADAM7
            .iter()
            .filter_map(|&(x0, y0, dx, dy)| {
                let width = self.width.saturating_sub(x0).div_ceil(dx);
                let height = self.height.saturating_sub(y0).div_ceil(dy);
                (width > 0 && height > 0).then_some(Pass {
                    x0,
                    y0,
                    dx,
                    dy,
                    width,
                    height,
                })
            })
            .collect()
    }

    /// Bytes of filtered image data the header implies, or `None` if that overflows.
    fn raw_size(&self) -> Option<u64> {
        let mut total = 0_u64;
        for pass in self.passes() {
            let row = 1 + self.row_bytes(pass.width);
            total = total.checked_add(row.checked_mul(u64::from(pass.height))?)?;
        }
        Some(total)
    }
}

/// One chunk of the file.
struct Chunk<'a> {
    kind: [u8; 4],
    data: &'a [u8],
    crc_ok: bool,
}

impl Chunk<'_> {
    fn name(&self) -> String {
        self.kind.iter().map(|&b| char::from(b)).collect()
    }

    /// A chunk a decoder must understand: the first letter is upper case.
    const fn is_critical(&self) -> bool {
        self.kind[0] & 0x20 == 0
    }
}

/// Read the chunk at `pos`; returns it and the position after it.
fn read_chunk(bytes: &[u8], pos: usize) -> Result<(Chunk<'_>, usize)> {
    let Some(head) = bytes.get(pos..pos + 8) else {
        return Err(truncated("the file ends inside a chunk header"));
    };
    let length = u32::from_be_bytes([head[0], head[1], head[2], head[3]]);
    let kind = [head[4], head[5], head[6], head[7]];
    if length > 0x7FFF_FFFF {
        return Err(corrupt(format!("a chunk declares a length of {length}")));
    }
    if !kind.iter().all(u8::is_ascii_alphabetic) {
        return Err(corrupt(
            "a chunk type contains something other than letters",
        ));
    }
    let data_start = pos + 8;
    let data_end = data_start + length as usize;
    let Some(data) = bytes.get(data_start..data_end) else {
        return Err(truncated("the file ends inside a chunk"));
    };
    let Some(crc_bytes) = bytes.get(data_end..data_end + 4) else {
        return Err(truncated("the file ends inside a chunk checksum"));
    };
    let stored = u32::from_be_bytes([crc_bytes[0], crc_bytes[1], crc_bytes[2], crc_bytes[3]]);
    let crc_ok = crc32(&bytes[pos + 4..data_end]) == stored;
    Ok((Chunk { kind, data, crc_ok }, data_end + 4))
}

/// Read the header of a PNG without decoding it.
pub(crate) fn probe(bytes: &[u8], budget: &Budget) -> Result<Info> {
    let header = read_header(bytes)?;
    budget.check_image(u64::from(header.width), u64::from(header.height))?;
    Ok(Info {
        format: Format::Png,
        width: header.width,
        height: header.height,
        frames: 1,
    })
}

fn read_header(bytes: &[u8]) -> Result<Header> {
    if !bytes.starts_with(&SIGNATURE) {
        return Err(corrupt("the PNG signature is wrong"));
    }
    let (ihdr, _) = read_chunk(bytes, SIGNATURE.len())?;
    if ihdr.kind != *b"IHDR" {
        return Err(corrupt("the first chunk is not IHDR"));
    }
    if ihdr.data.len() != 13 {
        return Err(corrupt(format!(
            "IHDR is {} bytes long, not 13",
            ihdr.data.len()
        )));
    }
    if !ihdr.crc_ok {
        return Err(corrupt("the checksum of IHDR fails"));
    }
    Header::parse(ihdr.data)
}

/// Everything the chunks before and among the image data said.
#[derive(Default)]
struct Meta<'a> {
    palette: Option<Vec<[u8; 3]>>,
    trns: Option<&'a [u8]>,
    icc: Option<Vec<u8>>,
    density: Option<Density>,
    orientation: Option<Orientation>,
    exif_density: Option<Density>,
    animated: bool,
}

/// Decode a PNG.
pub(crate) fn decode(bytes: &[u8], budget: &mut Budget) -> Result<Decoded> {
    let header = read_header(bytes)?;
    budget.check_image(u64::from(header.width), u64::from(header.height))?;
    let raw_size = header
        .raw_size()
        .and_then(|n| usize::try_from(n).ok())
        .ok_or_else(|| corrupt("the image data would not fit in memory"))?;

    let mut warnings: Vec<Warning> = Vec::new();
    let mut meta = Meta::default();
    let mut idat: Vec<&[u8]> = Vec::new();
    let mut pos = SIGNATURE.len() + 12 + 13;

    // The chunks up to the end of the image data.
    let trailer_start = loop {
        budget.tick()?;
        if pos == bytes.len() {
            if idat.is_empty() {
                return Err(truncated("the file ends before any image data"));
            }
            break pos;
        }
        let (chunk, next) = match read_chunk(bytes, pos) {
            Ok(read) => read,
            Err(e) if idat.is_empty() => return Err(e),
            Err(e) => {
                warnings.push(Warning::new("png.damaged-trailer", e.message().to_owned()));
                break bytes.len();
            }
        };
        budget.structure(1)?;
        match &chunk.kind {
            b"IDAT" => {
                if !chunk.crc_ok {
                    return Err(corrupt("the checksum of an IDAT chunk fails"));
                }
                idat.push(chunk.data);
            }
            b"IHDR" => return Err(corrupt("a second IHDR chunk")),
            b"IEND" => {
                if idat.is_empty() {
                    return Err(corrupt("IEND comes before any image data"));
                }
                break pos;
            }
            _ if !idat.is_empty() => break pos, // the image data is complete
            b"PLTE" => read_palette(&chunk, &header, &mut meta, &mut warnings)?,
            _ => read_ancillary(&chunk, &header, &mut meta, &mut warnings, budget)?,
        }
        pos = next;
    };

    let converter = Converter::new(&header, &meta, &mut warnings)?;

    // Inflate. The size is exact: one byte more or less than the header implies is an error.
    budget.produce(raw_size as u64)?;
    let image_bytes = header_image_bytes(&header, converter.out_channels)?;
    budget.reserve(image_bytes as u64)?;
    let compressed: Cow<'_, [u8]> = if let [only] = idat.as_slice() {
        Cow::Borrowed(*only)
    } else {
        let total: usize = idat.iter().map(|d| d.len()).sum();
        budget.reserve(total as u64)?;
        let mut joined: Vec<u8> = Vec::new();
        joined.try_reserve_exact(total).map_err(|_| {
            WnjError::new(
                codes::LIMIT_MEMORY,
                ErrorKind::ResourceLimit,
                "png: cannot join the image data",
            )
        })?;
        for part in &idat {
            joined.extend_from_slice(part);
        }
        Cow::Owned(joined)
    };
    let mut inflated = inflate::zlib(&compressed, raw_size, raw_size, codes::CORRUPT, budget)?;
    if inflated.data.len() < raw_size {
        return Err(truncated(format!(
            "the image data holds {} bytes; the header needs {raw_size}",
            inflated.data.len()
        )));
    }
    if inflated.consumed < compressed.len() {
        warnings.push(Warning::new(
            "png.extra-image-data",
            format!(
                "{} bytes follow the end of the compressed image data",
                compressed.len() - inflated.consumed
            ),
        ));
    }

    let samples = unfilter_and_convert(&header, &converter, &mut inflated.data, budget)?;
    let pixels = if converter.out_channels == 1 {
        Pixels::Grey(Image::<Grey>::from_raw(
            header.width,
            header.height,
            samples,
        )?)
    } else {
        Pixels::Rgb(Image::<Rgb>::from_raw(
            header.width,
            header.height,
            samples,
        )?)
    };

    // What follows the image data: EXIF may live here. Trouble here costs nothing already decoded.
    read_trailer(bytes, trailer_start, &mut meta, &mut warnings, budget);

    if meta.animated {
        warnings.push(Warning::new(
            "png.animated",
            "an animated PNG: only the default image was decoded",
        ));
    }
    Ok(Decoded {
        pixels,
        format: Format::Png,
        orientation: meta.orientation.unwrap_or(Orientation::Normal),
        icc: meta.icc,
        density: meta.density.or(meta.exif_density),
        frame: 0,
        frames: 1,
        warnings,
    })
}

fn header_image_bytes(header: &Header, channels: usize) -> Result<usize> {
    usize::try_from(u64::from(header.width) * u64::from(header.height) * channels as u64)
        .map_err(|_| corrupt("the image would not fit in memory"))
}

fn read_palette(
    chunk: &Chunk<'_>,
    header: &Header,
    meta: &mut Meta<'_>,
    warnings: &mut Vec<Warning>,
) -> Result<()> {
    if !chunk.crc_ok {
        return Err(corrupt("the checksum of PLTE fails"));
    }
    if meta.palette.is_some() {
        return Err(corrupt("more than one PLTE chunk"));
    }
    if chunk.data.is_empty() || chunk.data.len() % 3 != 0 || chunk.data.len() > 3 * 256 {
        return Err(corrupt(format!("PLTE is {} bytes long", chunk.data.len())));
    }
    match header.colour {
        Colour::Palette => {
            let mut entries: Vec<[u8; 3]> = chunk
                .data
                .chunks_exact(3)
                .map(|c| [c[0], c[1], c[2]])
                .collect();
            let most = 1_usize << header.depth;
            if entries.len() > most {
                warnings.push(Warning::new(
                    "png.palette-too-long",
                    format!(
                        "the palette has {} entries, more than {most} indices can name",
                        entries.len()
                    ),
                ));
                entries.truncate(most);
            }
            meta.palette = Some(entries);
        }
        Colour::Grey | Colour::GreyAlpha => warnings.push(Warning::new(
            "png.palette-ignored",
            "a PLTE chunk in a grey image is not allowed and was ignored",
        )),
        Colour::Rgb | Colour::Rgba => {} // a suggested palette: legal, and of no use here
    }
    Ok(())
}

/// The chunks that carry metadata. A bad checksum or unreadable content costs the chunk, not the image.
fn read_ancillary<'a>(
    chunk: &Chunk<'a>,
    header: &Header,
    meta: &mut Meta<'a>,
    warnings: &mut Vec<Warning>,
    budget: &mut Budget,
) -> Result<()> {
    if chunk.is_critical() {
        return Err(WnjError::new(
            codes::UNSUPPORTED_FEATURE,
            ErrorKind::Unsupported,
            format!("png: the critical chunk {} is not known", chunk.name()),
        ));
    }
    match &chunk.kind {
        b"tRNS" | b"pHYs" | b"iCCP" | b"eXIf" | b"acTL" => {}
        _ => return Ok(()),
    }
    if !chunk.crc_ok {
        warnings.push(Warning::new(
            "png.chunk-checksum",
            format!(
                "the checksum of {} fails; the chunk was ignored",
                chunk.name()
            ),
        ));
        return Ok(());
    }
    match &chunk.kind {
        b"tRNS" => {
            let expected_ok = match header.colour {
                Colour::Grey => chunk.data.len() == 2,
                Colour::Rgb => chunk.data.len() == 6,
                Colour::Palette => chunk.data.len() <= 256,
                Colour::GreyAlpha | Colour::Rgba => false,
            };
            if expected_ok {
                meta.trns = Some(chunk.data);
            } else {
                warnings.push(Warning::new(
                    "png.trns-ignored",
                    format!(
                        "a tRNS chunk of {} bytes does not fit this colour type",
                        chunk.data.len()
                    ),
                ));
            }
        }
        b"pHYs" => {
            if chunk.data.len() == 9 && chunk.data[8] == 1 {
                let x = u32::from_be_bytes([
                    chunk.data[0],
                    chunk.data[1],
                    chunk.data[2],
                    chunk.data[3],
                ]);
                let y = u32::from_be_bytes([
                    chunk.data[4],
                    chunk.data[5],
                    chunk.data[6],
                    chunk.data[7],
                ]);
                meta.density = Density::from_pixels_per_metre(x, y);
            }
        }
        b"iCCP" => read_icc(chunk.data, meta, warnings, budget),
        b"eXIf" => read_exif(chunk.data, meta, warnings),
        _ => meta.animated = true, // acTL
    }
    Ok(())
}

/// `iCCP`: a profile name, a compression method, a zlib stream. A profile that cannot be read is dropped.
fn read_icc(data: &[u8], meta: &mut Meta<'_>, warnings: &mut Vec<Warning>, budget: &mut Budget) {
    let Some(name_end) = data.iter().take(80).position(|&b| b == 0) else {
        warnings.push(Warning::new(
            "png.icc-dropped",
            "the iCCP chunk has no profile name",
        ));
        return;
    };
    if data.get(name_end + 1) != Some(&0) {
        warnings.push(Warning::new(
            "png.icc-dropped",
            "the iCCP chunk names an unknown compression method",
        ));
        return;
    }
    let stream = &data[name_end + 2..];
    let mark = budget.mark();
    match inflate::zlib(
        stream,
        stream.len().saturating_mul(4),
        MAX_ICC_BYTES,
        codes::LIMIT_MEMORY,
        budget,
    ) {
        Ok(profile) => {
            // The profile is metadata: it is not held against the budget of the image.
            budget.rewind_to(mark);
            meta.icc = Some(profile.data);
        }
        Err(e) => {
            budget.rewind_to(mark);
            warnings.push(Warning::new("png.icc-dropped", e.message().to_owned()));
        }
    }
}

fn read_exif(data: &[u8], meta: &mut Meta<'_>, warnings: &mut Vec<Warning>) {
    match exif::parse(data) {
        Ok(found) => {
            if found.orientation_invalid {
                warnings.push(Warning::new(
                    "exif.orientation-invalid",
                    "the EXIF orientation is not 1 to 8",
                ));
            }
            meta.orientation = found.orientation;
            meta.exif_density = found.density;
        }
        Err(reason) => warnings.push(Warning::new("exif.unreadable", reason)),
    }
}

/// Walk the chunks after the image data to `IEND`, taking `eXIf` and noting damage.
fn read_trailer<'a>(
    bytes: &'a [u8],
    start: usize,
    meta: &mut Meta<'a>,
    warnings: &mut Vec<Warning>,
    budget: &mut Budget,
) {
    let mut pos = start;
    loop {
        if pos >= bytes.len() {
            warnings.push(Warning::new(
                "png.missing-iend",
                "the file ends without an IEND chunk",
            ));
            return;
        }
        if budget.tick().is_err() {
            warnings.push(Warning::new(
                "png.damaged-trailer",
                "the time limit ran out reading the end of the file",
            ));
            return;
        }
        let Ok((chunk, next)) = read_chunk(bytes, pos) else {
            warnings.push(Warning::new(
                "png.damaged-trailer",
                "the file ends inside a chunk after the image data",
            ));
            return;
        };
        if budget.structure(1).is_err() {
            warnings.push(Warning::new(
                "png.damaged-trailer",
                "too many chunks after the image data",
            ));
            return;
        }
        match &chunk.kind {
            b"IEND" => {
                if next < bytes.len() {
                    warnings.push(Warning::new(
                        "png.trailing-data",
                        format!("{} bytes follow IEND", bytes.len() - next),
                    ));
                }
                return;
            }
            b"eXIf" if chunk.crc_ok && meta.orientation.is_none() => {
                read_exif(chunk.data, meta, warnings);
            }
            b"eXIf" if !chunk.crc_ok => warnings.push(Warning::new(
                "png.chunk-checksum",
                "the checksum of eXIf fails; the chunk was ignored",
            )),
            _ => {}
        }
        pos = next;
    }
}

/// Turns the samples of one reconstructed row into 8-bit grey or RGB.
struct Converter {
    colour: Colour,
    depth: u8,
    /// 1 (grey) or 3 (RGB) samples in the output.
    out_channels: usize,
    /// Palette colours with their alpha already composited over white.
    palette: Vec<[u8; 3]>,
    trns_grey: Option<u16>,
    trns_rgb: Option<[u16; 3]>,
}

/// Composite an 8-bit sample `c` of alpha `a` over white.
#[inline]
const fn over_white(c: u8, a: u8) -> u8 {
    ((c as u32 * a as u32 + 255 * (255 - a as u32) + 127) / 255) as u8
}

/// A 16-bit sample rounded to 8 bits.
#[inline]
const fn narrow16(v: u16) -> u8 {
    ((v as u32 * 255 + 32767) / 65535) as u8
}

impl Converter {
    fn new(header: &Header, meta: &Meta<'_>, warnings: &mut Vec<Warning>) -> Result<Self> {
        // The colour key of a tRNS chunk is a sample value, 0 to 2^depth - 1. A key with bits above that is
        // malformed and the specification gives no answer; libpng warns and compares the low bits, and so
        // does this decoder (tests/corpora/png: trns-*-highbits).
        let depth_mask: u16 = if header.depth == 16 {
            0xFFFF
        } else {
            (1 << header.depth) - 1
        };
        let mut trns_grey = None;
        let mut trns_rgb = None;
        let mut palette = Vec::new();
        let out_channels = match header.colour {
            Colour::Grey => {
                if let Some(t) = meta.trns {
                    trns_grey = Some(u16::from_be_bytes([t[0], t[1]]) & depth_mask);
                }
                1
            }
            Colour::GreyAlpha => 1,
            Colour::Rgb => {
                if let Some(t) = meta.trns {
                    trns_rgb = Some([
                        u16::from_be_bytes([t[0], t[1]]) & depth_mask,
                        u16::from_be_bytes([t[2], t[3]]) & depth_mask,
                        u16::from_be_bytes([t[4], t[5]]) & depth_mask,
                    ]);
                }
                3
            }
            Colour::Rgba => 3,
            Colour::Palette => {
                let Some(entries) = &meta.palette else {
                    return Err(corrupt("a palette image has no PLTE chunk"));
                };
                let alphas = meta.trns.unwrap_or(&[]);
                if alphas.len() > entries.len() {
                    warnings.push(Warning::new(
                        "png.trns-ignored",
                        format!(
                            "tRNS has {} alpha values for {} palette entries",
                            alphas.len(),
                            entries.len()
                        ),
                    ));
                }
                palette = entries
                    .iter()
                    .enumerate()
                    .map(|(i, &[r, g, b])| {
                        let a = alphas.get(i).copied().unwrap_or(255);
                        [over_white(r, a), over_white(g, a), over_white(b, a)]
                    })
                    .collect();
                if palette.iter().all(|c| c[0] == c[1] && c[1] == c[2]) {
                    1
                } else {
                    3
                }
            }
        };
        Ok(Self {
            colour: header.colour,
            depth: header.depth,
            out_channels,
            palette,
            trns_grey,
            trns_rgb,
        })
    }

    /// Convert `width` pixels of `src` (one reconstructed row, no filter byte) into `dst`.
    fn convert_row(&self, src: &[u8], width: usize, dst: &mut [u8]) -> Result<()> {
        match (self.colour, self.depth) {
            (Colour::Grey, 8) => match self.trns_grey {
                None => dst.copy_from_slice(&src[..width]),
                Some(t) => {
                    for (out, &g) in dst.iter_mut().zip(src) {
                        *out = if u16::from(g) == t { 255 } else { g };
                    }
                }
            },
            (Colour::Grey, 16) => {
                for (out, s) in dst.iter_mut().zip(src.chunks_exact(2)) {
                    let v = u16::from_be_bytes([s[0], s[1]]);
                    *out = if self.trns_grey == Some(v) {
                        255
                    } else {
                        narrow16(v)
                    };
                }
            }
            (Colour::Grey, depth) => {
                let scale = (255 / ((1_u16 << depth) - 1)) as u8;
                for (i, out) in dst.iter_mut().enumerate().take(width) {
                    let v = sub_byte(src, i, depth);
                    *out = if self.trns_grey == Some(u16::from(v)) {
                        255
                    } else {
                        v * scale
                    };
                }
            }
            (Colour::GreyAlpha, 8) => {
                for (out, s) in dst.iter_mut().zip(src.chunks_exact(2)) {
                    *out = over_white(s[0], s[1]);
                }
            }
            (Colour::GreyAlpha, _) => {
                for (out, s) in dst.iter_mut().zip(src.chunks_exact(4)) {
                    let g = narrow16(u16::from_be_bytes([s[0], s[1]]));
                    let a = narrow16(u16::from_be_bytes([s[2], s[3]]));
                    *out = over_white(g, a);
                }
            }
            (Colour::Rgb, 8) => match self.trns_rgb {
                None => dst.copy_from_slice(&src[..width * 3]),
                Some(t) => {
                    for (out, s) in dst.chunks_exact_mut(3).zip(src.chunks_exact(3)) {
                        let transparent = u16::from(s[0]) == t[0]
                            && u16::from(s[1]) == t[1]
                            && u16::from(s[2]) == t[2];
                        out.copy_from_slice(if transparent { &[255, 255, 255] } else { s });
                    }
                }
            },
            (Colour::Rgb, _) => {
                for (out, s) in dst.chunks_exact_mut(3).zip(src.chunks_exact(6)) {
                    let v = [
                        u16::from_be_bytes([s[0], s[1]]),
                        u16::from_be_bytes([s[2], s[3]]),
                        u16::from_be_bytes([s[4], s[5]]),
                    ];
                    if self.trns_rgb == Some(v) {
                        out.copy_from_slice(&[255, 255, 255]);
                    } else {
                        out.copy_from_slice(&[narrow16(v[0]), narrow16(v[1]), narrow16(v[2])]);
                    }
                }
            }
            (Colour::Rgba, 8) => {
                for (out, s) in dst.chunks_exact_mut(3).zip(src.chunks_exact(4)) {
                    out.copy_from_slice(&[
                        over_white(s[0], s[3]),
                        over_white(s[1], s[3]),
                        over_white(s[2], s[3]),
                    ]);
                }
            }
            (Colour::Rgba, _) => {
                for (out, s) in dst.chunks_exact_mut(3).zip(src.chunks_exact(8)) {
                    let a = narrow16(u16::from_be_bytes([s[6], s[7]]));
                    for (k, o) in out.iter_mut().enumerate() {
                        *o = over_white(narrow16(u16::from_be_bytes([s[2 * k], s[2 * k + 1]])), a);
                    }
                }
            }
            (Colour::Palette, depth) => self.convert_palette(src, width, depth, dst)?,
        }
        Ok(())
    }

    fn convert_palette(&self, src: &[u8], width: usize, depth: u8, dst: &mut [u8]) -> Result<()> {
        let entries = self.palette.len();
        let grey = self.out_channels == 1;
        let mut highest = 0_u8;
        for i in 0..width {
            let index = if depth == 8 {
                src[i]
            } else {
                sub_byte(src, i, depth)
            };
            highest = highest.max(index);
            // A bad index is caught below; until then it reads a harmless entry.
            let colour = self
                .palette
                .get(usize::from(index))
                .copied()
                .unwrap_or([0, 0, 0]);
            if grey {
                dst[i] = colour[0];
            } else {
                dst[3 * i..3 * i + 3].copy_from_slice(&colour);
            }
        }
        if usize::from(highest) >= entries && width > 0 {
            return Err(corrupt(format!(
                "a pixel names palette entry {highest}; the palette has {entries}"
            )));
        }
        Ok(())
    }
}

/// Sample `i` of a row of 1, 2 or 4-bit samples, most significant bits first.
#[inline]
fn sub_byte(row: &[u8], i: usize, depth: u8) -> u8 {
    let per_byte = 8 / usize::from(depth);
    let shift = 8 - usize::from(depth) * (1 + i % per_byte);
    (row[i / per_byte] >> shift) & ((1_u8 << depth) - 1)
}

/// Undo the row filters in place, convert each row, and place it (Adam7 passes are scattered).
fn unfilter_and_convert(
    header: &Header,
    converter: &Converter,
    raw: &mut [u8],
    budget: &mut Budget,
) -> Result<Vec<u8>> {
    let out_channels = converter.out_channels;
    let out_len = header_image_bytes(header, out_channels)?;
    let mut out = vec_zeroed(out_len)?;
    let unit = header.filter_unit();
    let image_row = header.width as usize * out_channels;
    let mut offset = 0_usize;
    for pass in header.passes() {
        let row_bytes = header.row_bytes(pass.width) as usize;
        let pass_width = pass.width as usize;
        let mut scratch = if header.interlaced {
            vec_zeroed(pass_width * out_channels)?
        } else {
            Vec::new()
        };
        for y in 0..pass.height as usize {
            if y % 8 == 0 {
                budget.tick()?;
            }
            let start = offset + y * (1 + row_bytes);
            let (head, tail) = raw.split_at_mut(start);
            let filter = tail[0];
            let current = &mut tail[1..=row_bytes];
            let previous = if y == 0 {
                None
            } else {
                Some(&head[start - row_bytes..])
            };
            unfilter(filter, current, previous, unit)?;
            if header.interlaced {
                converter.convert_row(current, pass_width, &mut scratch)?;
                let dest_y = pass.y0 as usize + y * pass.dy as usize;
                for i in 0..pass_width {
                    let dest_x = pass.x0 as usize + i * pass.dx as usize;
                    let at = dest_y * image_row + dest_x * out_channels;
                    out[at..at + out_channels]
                        .copy_from_slice(&scratch[i * out_channels..(i + 1) * out_channels]);
                }
            } else {
                converter.convert_row(
                    current,
                    pass_width,
                    &mut out[y * image_row..(y + 1) * image_row],
                )?;
            }
        }
        offset += pass.height as usize * (1 + row_bytes);
    }
    Ok(out)
}

fn vec_zeroed(len: usize) -> Result<Vec<u8>> {
    let mut v: Vec<u8> = Vec::new();
    v.try_reserve_exact(len).map_err(|_| {
        WnjError::new(
            codes::LIMIT_MEMORY,
            ErrorKind::ResourceLimit,
            "png: cannot allocate the image",
        )
    })?;
    v.resize(len, 0);
    Ok(v)
}

/// Reconstruct one row from its filtered bytes. `unit` is the distance to the corresponding byte of the
/// previous pixel; `previous` is the reconstructed row above, if there is one.
fn unfilter(filter: u8, row: &mut [u8], previous: Option<&[u8]>, unit: usize) -> Result<()> {
    let len = row.len();
    match filter {
        0 => {}
        1 => {
            for i in unit..len {
                row[i] = row[i].wrapping_add(row[i - unit]);
            }
        }
        2 => {
            if let Some(above) = previous {
                for (x, &b) in row.iter_mut().zip(above) {
                    *x = x.wrapping_add(b);
                }
            }
        }
        3 => match previous {
            Some(above) => {
                for i in 0..unit.min(len) {
                    row[i] = row[i].wrapping_add(above[i] >> 1);
                }
                for i in unit..len {
                    let mean = (u16::from(row[i - unit]) + u16::from(above[i])) >> 1;
                    row[i] = row[i].wrapping_add(mean as u8);
                }
            }
            None => {
                for i in unit..len {
                    row[i] = row[i].wrapping_add(row[i - unit] >> 1);
                }
            }
        },
        4 => match previous {
            Some(above) => {
                for i in 0..unit.min(len) {
                    row[i] = row[i].wrapping_add(above[i]);
                }
                for i in unit..len {
                    let a = i32::from(row[i - unit]);
                    let b = i32::from(above[i]);
                    let c = i32::from(above[i - unit]);
                    let (pa, pb, pc) = ((b - c).abs(), (a - c).abs(), (a + b - 2 * c).abs());
                    let predictor = if pa <= pb && pa <= pc {
                        a
                    } else if pb <= pc {
                        b
                    } else {
                        c
                    };
                    row[i] = row[i].wrapping_add(predictor as u8);
                }
            }
            // With nothing above, the Paeth predictor is always the byte to the left.
            None => {
                for i in unit..len {
                    row[i] = row[i].wrapping_add(row[i - unit]);
                }
            }
        },
        other => return Err(corrupt(format!("a row uses the filter type {other}"))),
    }
    Ok(())
}
