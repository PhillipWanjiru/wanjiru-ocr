//! TIFF decoder (TIFF 6.0 with Adobe's technical notes on Deflate and the predictor): classic files,
//! either byte order, any number of frames (one per directory), strips or tiles, chunky or planar.
//!
//! Compression: none, `PackBits`, LZW, Deflate (both codes), CCITT RLE, Group 3 and Group 4 (see
//! [`ccitt`]) and JPEG with or without shared tables (see [`jpeg`]). Samples: 1, 2, 4, 8 and 16 bits
//! of whole numbers, as grey (either polarity), palette or RGB, with alpha. The horizontal predictor
//! (Predictor 2) is applied to 8 and 16-bit samples.
//!
//! Output is 8-bit grey or RGB, by the rules of the PNG decoder (`CONTRACT.md`, invariant 5): samples
//! are scaled to the full range (16 bits are rounded), palettes are expanded (to grey if every colour
//! is grey), alpha is composited over white, with colours taken as already multiplied when
//! `ExtraSamples` says so. The orientation, the resolution and an ICC profile are reported, never
//! applied. Frames are directories in the order of the chain; the first is frame 0.
//!
//! Refused with `WNJ-E2003`: `BigTIFF`, samples that are signed, floating point or of another size than
//! 1, 2, 4, 8 or 16 bits, CMYK, Lab and raw camera data, YCbCr without JPEG, JPEG with extra samples,
//! planes or old-style data, other compressions (JPEG 2000, LZMA, Zstandard, WebP, JBIG), the
//! floating-point predictor, uncompressed mode in CCITT data and LZW in its old bit order.
//!
//! What is strict and what is not: a missing or doubled required tag, counts that do not match the
//! layout, a strip that lies outside the file or holds fewer bytes than its rows need, a stream that
//! ends early or decodes to nonsense: errors. A damaged directory after the one asked for, an
//! unreadable orientation or resolution or ICC profile, extra samples that are not alpha, a palette
//! of 8-bit values: warnings, because the pixels are known to be complete. Bytes after the data a
//! strip needs are not read.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    reason = "sample values, row geometry and table indices are bounded by the header checks (at most 16 samples of at most 16 bits, sides below 2^31) and every size is computed in u64 before it is narrowed"
)]

pub(crate) mod ccitt;
mod ccitt_tables;
mod convert;
mod ifd;
mod lzw;
mod packbits;
mod plan;

use std::borrow::Cow;

use wanjiru_imgproc::{Grey, Image, Rgb};
use wanjiru_types::{ErrorKind, Result, WnjError, codes};

use crate::decoded::{Decoded, Info, Pixels, Warning};
use crate::inflate;
use crate::jpeg::{self, Components, Embedded};
use crate::limits::Budget;
use crate::sniff::Format;
use convert::Converter;
use ifd::Reader;
use plan::{Colour, Compression, Layout, Plan};

pub(super) fn corrupt(message: impl Into<String>) -> WnjError {
    WnjError::new(
        codes::CORRUPT,
        ErrorKind::Corrupt,
        format!("tiff: {}", message.into()),
    )
}

pub(super) fn truncated(message: impl Into<String>) -> WnjError {
    WnjError::new(
        codes::TRUNCATED,
        ErrorKind::Corrupt,
        format!("tiff: {}", message.into()),
    )
}

pub(super) fn unsupported(message: impl Into<String>) -> WnjError {
    WnjError::new(
        codes::UNSUPPORTED_FEATURE,
        ErrorKind::Unsupported,
        format!("tiff: {}", message.into()),
    )
}

/// The directory of a frame, read and checked.
struct Frame<'a> {
    plan: Plan<'a>,
    frames: u32,
    /// Why the directory chain ends early, if it does.
    broken: Option<WnjError>,
}

/// Find directory `frame` and turn it into a plan. Frames count from 0.
fn open<'a>(r: &Reader<'a>, first: usize, frame: u32, budget: &mut Budget) -> Result<Frame<'a>> {
    let chain = ifd::chain(r, first, budget)?;
    let frames = chain.ifds.len() as u32;
    let Some(&at) = chain.ifds.get(frame as usize) else {
        return Err(chain
            .broken
            .unwrap_or_else(|| crate::no_such_frame(frame, frames)));
    };
    let tags = ifd::read_tags(r, at, budget)?;
    let plan = plan::plan(r, tags, budget)?;
    Ok(Frame {
        plan,
        frames,
        broken: chain.broken,
    })
}

/// Read the header and the first directory of a TIFF without decoding it.
pub(crate) fn probe(bytes: &[u8], budget: &Budget) -> Result<Info> {
    let (r, first) = ifd::header(bytes)?;
    let mut own = Budget::new(budget.limits(), bytes.len());
    let frame = open(&r, first, 0, &mut own)?;
    Ok(Info {
        format: Format::Tiff,
        width: frame.plan.width,
        height: frame.plan.height,
        frames: frame.frames,
    })
}

/// Decode frame `frame` of a TIFF.
pub(crate) fn decode(bytes: &[u8], budget: &mut Budget, frame: u32) -> Result<Decoded> {
    let (r, first) = ifd::header(bytes)?;
    let Frame {
        mut plan,
        frames,
        broken,
    } = open(&r, first, frame, budget)?;
    if let Some(error) = broken {
        plan.warnings.push(Warning::new(
            "tiff.damaged-chain",
            format!(
                "the frames after frame {} cannot be reached: {}",
                frames - 1,
                error.message()
            ),
        ));
    }

    let channels = plan.out_channels;
    let width = plan.width as usize;
    let height = plan.height as usize;
    let mut samples = budget.alloc(width * height * channels)?;
    let warnings = std::mem::take(&mut plan.warnings);
    let mut warnings = warnings;
    decode_pieces(&r, &plan, bytes, &mut samples, &mut warnings, budget)?;

    let pixels = if channels == 1 {
        Pixels::Grey(Image::<Grey>::from_raw(plan.width, plan.height, samples)?)
    } else {
        Pixels::Rgb(Image::<Rgb>::from_raw(plan.width, plan.height, samples)?)
    };
    Ok(Decoded {
        pixels,
        format: Format::Tiff,
        orientation: plan.orientation,
        icc: plan.icc,
        density: plan.density,
        frame,
        frames,
        warnings,
    })
}

/// Where a piece (a strip or a tile) lies in the image, and how much of it is picture.
struct Place {
    x0: usize,
    y0: usize,
    /// Pixels and rows of the piece that are inside the image.
    used_w: usize,
    used_rows: usize,
}

fn place(plan: &Plan<'_>, k: u64) -> Place {
    let (across, rows, piece_w) = (
        u64::from(plan.across),
        u64::from(plan.piece_rows()),
        u64::from(plan.piece_width()),
    );
    let (tx, ty) = (k % across, k / across);
    let (x0, y0) = (tx * piece_w, ty * rows);
    Place {
        x0: x0 as usize,
        y0: y0 as usize,
        used_w: piece_w.min(u64::from(plan.width) - x0) as usize,
        used_rows: rows.min(u64::from(plan.height) - y0) as usize,
    }
}

/// What a piece is called in messages.
fn piece_name(plan: &Plan<'_>, index: u64) -> String {
    match plan.layout {
        Layout::Strips { .. } => format!("strip {index}"),
        Layout::Tiles { .. } => format!("tile {index}"),
    }
}

/// Decode every piece and write the pixels into `out`.
fn decode_pieces(
    r: &Reader<'_>,
    plan: &Plan<'_>,
    bytes: &[u8],
    out: &mut [u8],
    warnings: &mut Vec<Warning>,
    budget: &mut Budget,
) -> Result<()> {
    let converter = Converter::new(plan, r.big);
    let planes = plan.planes();
    let per_plane = plan.per_plane();
    let row_bytes =
        usize::try_from(plan.row_bytes()).map_err(|_| corrupt("a row would not fit in memory"))?;
    let channels = plan.out_channels;
    let width = plan.width as usize;
    let piece_rows = plan.piece_rows() as usize;
    // Pixels in one whole piece: a tile larger than the limit is refused before anything is read.
    if let Layout::Tiles {
        width: tw,
        height: th,
    } = plan.layout
    {
        let limit = budget.limits().max_pixels.min(wanjiru_imgproc::MAX_PIXELS);
        if u64::from(tw) * u64::from(th) > limit {
            return Err(WnjError::new(
                codes::LIMIT_PIXELS,
                ErrorKind::ResourceLimit,
                format!("tiff: a tile of {tw} x {th} pixels; the limit is {limit}"),
            ));
        }
    }

    for k in 0..per_plane {
        budget.tick()?;
        let at = place(plan, k);
        // Strips hold as many rows as the image has left; a tile is always whole.
        let needed_rows = match plan.layout {
            Layout::Strips { .. } => at.used_rows,
            Layout::Tiles { .. } => piece_rows,
        };
        let mark = budget.mark();
        let mut raw: Vec<Cow<'_, [u8]>> = Vec::with_capacity(planes);
        for p in 0..planes {
            let index = p as u64 * per_plane + k;
            raw.push(raw_piece(
                r,
                plan,
                bytes,
                index,
                row_bytes,
                needed_rows,
                piece_rows,
                warnings,
                budget,
            )?);
        }
        if plan.predictor {
            for piece in &mut raw {
                let buffer = piece.to_mut();
                for row in 0..at.used_rows {
                    budget.tick()?;
                    let line = &mut buffer[row * row_bytes..(row + 1) * row_bytes];
                    converter.undo_predictor(line, plan.piece_width() as usize);
                }
            }
        }
        // Convert row by row.
        for row in 0..at.used_rows {
            budget.tick()?;
            let from = row * row_bytes;
            let mut rows: [&[u8]; 16] = [&[]; 16];
            for (slot, piece) in rows.iter_mut().zip(&raw) {
                *slot = &piece[from..from + row_bytes];
            }
            let start = ((at.y0 + row) * width + at.x0) * channels;
            converter.convert_row(
                &rows[..planes],
                at.used_w,
                &mut out[start..start + at.used_w * channels],
            );
        }
        budget.rewind_to(mark);
    }
    Ok(())
}

/// The stored bytes of piece `index`, decompressed: `needed_rows` rows, and for Deflate as many as
/// `cap_rows` (a zlib stream is read to its end to check it, and a writer may pad the last strip to a
/// whole one). `PackBits`, LZW and the fax codes stop when the rows that are needed are there, so what
/// follows them is not looked at.
#[allow(
    clippy::too_many_arguments,
    reason = "the geometry of one piece, passed as it is"
)]
fn raw_piece<'a>(
    r: &Reader<'_>,
    plan: &Plan<'_>,
    bytes: &'a [u8],
    index: u64,
    row_bytes: usize,
    needed_rows: usize,
    cap_rows: usize,
    warnings: &mut Vec<Warning>,
    budget: &mut Budget,
) -> Result<Cow<'a, [u8]>> {
    let needed = row_bytes
        .checked_mul(needed_rows)
        .ok_or_else(|| corrupt("a piece would not fit in memory"))?;
    let cap = row_bytes
        .checked_mul(cap_rows)
        .ok_or_else(|| corrupt("a piece would not fit in memory"))?;
    let name = piece_name(plan, index);
    // The arrays lie inside the file (`ifd::values` saw to that) and the plan has counted them against
    // the pieces, so `get` cannot fail here; an error stands where an `unwrap` would.
    let offset = plan
        .offsets
        .get(r, index as u32)
        .ok_or_else(|| corrupt(format!("the offset of {name} cannot be read")))?
        as usize;
    let count = plan
        .counts
        .map(|c| {
            c.get(r, index as u32)
                .ok_or_else(|| corrupt(format!("the byte count of {name} cannot be read")))
        })
        .transpose()?
        .map(|c| c as usize);
    let stored = if plan.compression == Compression::None {
        // The size is known from the geometry; a count, if there is one, may be larger.
        if offset
            .checked_add(needed)
            .is_none_or(|end| end > bytes.len())
        {
            return Err(truncated(format!(
                "the file ends inside {name}: {needed} bytes are needed at {offset}"
            )));
        }
        if let Some(c) = count {
            if c < needed {
                return Err(corrupt(format!(
                    "{name} has a byte count of {c} but its rows take {needed} bytes"
                )));
            }
        }
        needed
    } else {
        // The plan refused a compressed frame without byte counts; this is the `unwrap` it replaces.
        let c = count.ok_or_else(|| corrupt("the byte counts are missing"))?;
        if offset.checked_add(c).is_none_or(|end| end > bytes.len()) {
            return Err(truncated(format!(
                "the file ends inside {name}: {c} bytes are listed at {offset}"
            )));
        }
        c
    };
    let data: &'a [u8] = &bytes[offset..offset + stored];
    let data: Cow<'a, [u8]> = if plan.reverse_bits {
        let mut flipped = budget.alloc(data.len())?;
        for (d, s) in flipped.iter_mut().zip(data) {
            *d = s.reverse_bits();
        }
        Cow::Owned(flipped)
    } else {
        Cow::Borrowed(data)
    };
    let short = |got: usize| {
        truncated(format!(
            "the data of {name} holds {got} bytes; its rows need {needed}"
        ))
    };
    match plan.compression {
        Compression::None => Ok(data),
        Compression::PackBits => {
            budget.produce(needed as u64)?;
            let mut buffer = budget.alloc(needed)?;
            let got = packbits::decode(&data, &mut buffer, budget)?;
            if got < needed {
                return Err(short(got));
            }
            Ok(Cow::Owned(buffer))
        }
        Compression::Lzw => {
            budget.produce(needed as u64)?;
            let mut buffer = budget.alloc(needed)?;
            let got = lzw::decode(&data, &mut buffer, budget)?;
            if got < needed {
                return Err(short(got));
            }
            Ok(Cow::Owned(buffer))
        }
        Compression::Deflate => {
            budget.produce(needed as u64)?;
            let inflated = inflate::zlib(&data, needed, cap, codes::CORRUPT, budget)?;
            if inflated.data.len() < needed {
                return Err(short(inflated.data.len()));
            }
            Ok(Cow::Owned(inflated.data))
        }
        Compression::Rle | Compression::Group3 { .. } | Compression::Group4 => {
            budget.produce(needed as u64)?;
            let mut buffer = budget.alloc(needed)?;
            ccitt::decode(
                &data,
                plan.compression,
                plan.piece_width(),
                needed_rows,
                row_bytes,
                &mut buffer,
                budget,
            )?;
            Ok(Cow::Owned(buffer))
        }
        Compression::Jpeg => {
            let components = if plan.colour == Colour::YCbCr {
                Components::YCbCr
            } else {
                Components::Rgb
            };
            let embedded = Embedded {
                tables: plan.jpeg_tables,
                components,
            };
            let decoded = jpeg::decode_embedded(&data, &embedded, budget)?;
            for w in decoded.warnings {
                if !warnings.iter().any(|seen| seen.code == w.code) {
                    warnings.push(w);
                }
            }
            let (width, height, channels, samples) = match decoded.pixels {
                Pixels::Grey(i) => (i.width(), i.height(), 1, i.into_raw()),
                Pixels::Rgb(i) => (i.width(), i.height(), 3, i.into_raw()),
            };
            if width != plan.piece_width()
                || (height as usize) < needed_rows
                || channels != plan.samples
            {
                return Err(corrupt(format!(
                    "the JPEG data of {name} is {width} x {height} with {channels} components; \
                     the directory needs {} x {needed_rows} with {}",
                    plan.piece_width(),
                    plan.samples
                )));
            }
            Ok(Cow::Owned(samples))
        }
    }
}
