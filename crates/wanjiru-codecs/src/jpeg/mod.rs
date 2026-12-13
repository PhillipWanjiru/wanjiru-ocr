//! JPEG decoder (ITU-T T.81, ISO/IEC 10918-1): baseline, extended sequential and progressive
//! Huffman coding at 8 bits, one or three components, any sampling factors with whole-number
//! ratios, restart intervals, JFIF, Adobe, EXIF and ICC metadata.
//!
//! The pixels are those libjpeg-turbo produces with its defaults (accurate integer inverse DCT,
//! "fancy" chroma upsampling, its fixed-point YCbCr conversion): the corpus test compares them
//! sample for sample with Pillow, which wraps it. See [`idct`] and [`output`] for the arithmetic.
//!
//! What is read, and how the colours are decided, follows libjpeg's `jdapimin.c`: one component is
//! grey; three are YCbCr if a JFIF marker is present, else as an Adobe marker says (transform 0 is
//! RGB, 1 or anything else YCbCr), else by their identifiers (1, 2, 3 is YCbCr; `R`, `G`, `B` is
//! RGB; anything else YCbCr). Output is [`Pixels::Grey`] or [`Pixels::Rgb`]; an ICC profile is
//! recorded, not applied; the EXIF orientation is reported, not applied.
//!
//! Not decoded, with `WNJ-E2003`: arithmetic coding, lossless and hierarchical modes, 12-bit
//! samples, two or four components (CMYK and YCCK among them), sampling ratios that are not whole
//! numbers, a height given by a DNL marker.
//!
//! Where libjpeg warns and goes on with made-up data this decoder stops with an error, because
//! what would follow is not in the file: a Huffman code that does not exist, a run of zeros that
//! leaves its block, a wrong or missing restart marker, entropy-coded data that ends before the
//! last block (`WNJ-E2004`: what is missing is at the end, as when a marker, the end of the file or only
//! padding bits are found where more is needed) or that is wrong in the middle (`WNJ-E2005`: a bit
//! pattern that is no code, an out-of-sequence restart marker). What is only odd stays a warning: bytes between
//! segments or after the entropy-coded data, a missing end-of-image marker, data after it, scan
//! parameters libjpeg would also complain about, a progression that does not carry every
//! coefficient to full precision (the image is then decoded from what there is, without
//! libjpeg's block smoothing), an unreadable EXIF block or ICC profile.
//!
//! Resource limits: the declared size is checked before anything is allocated; a scan cannot hold
//! fewer bits than its blocks need at the least, which refuses a header that promises far more
//! than the file holds before any buffer exists; memory is reserved before it is allocated; the
//! deadline is checked once per row of MCUs.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    reason = "sample values, table entries and block coordinates are bounded by the header checks (sides at most 65535, sampling factors at most 4, at most 4 components) and sizes are computed in u64 before they are narrowed"
)]

mod huffman;
mod idct;
mod output;
mod scan;

use wanjiru_imgproc::{Grey, Image, Orientation, Rgb};
use wanjiru_types::{ErrorKind, Result, WnjError, codes};

use crate::decoded::{Decoded, Info, Pixels, Warning};
use crate::exif::{self, Density};
use crate::limits::Budget;
use crate::sniff::Format;
use huffman::{Decoder, RawTable};
use output::{Method, Source, Space};
use scan::{Entropy, Scan, ScanComp};

/// Zigzag position to natural (row-major) position within a block.
pub(super) const NATURAL: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// An embedded ICC profile may be at most this many bytes; a larger one is dropped.
const MAX_ICC_BYTES: usize = 8 << 20;
/// Most scans in one image. Real files have a handful (a progressive one rarely more than thirty).
const MAX_SCANS: u32 = 1024;
/// Most blocks in one MCU (T.81 B.2.3).
const MAX_BLOCKS_IN_MCU: u32 = 10;

pub(super) fn corrupt(message: impl Into<String>) -> WnjError {
    WnjError::new(
        codes::CORRUPT,
        ErrorKind::Corrupt,
        format!("jpeg: {}", message.into()),
    )
}

pub(super) fn truncated(message: impl Into<String>) -> WnjError {
    WnjError::new(
        codes::TRUNCATED,
        ErrorKind::Corrupt,
        format!("jpeg: {}", message.into()),
    )
}

fn unsupported(message: impl Into<String>) -> WnjError {
    WnjError::new(
        codes::UNSUPPORTED_FEATURE,
        ErrorKind::Unsupported,
        format!("jpeg: {}", message.into()),
    )
}

/// The next marker at or after `from`: the position of its code byte and the code. Bytes that are
/// not part of a marker are skipped and counted in `skipped`, as are stuffed zeros; fill bytes
/// (`FF` repeated) are not. `None` if the data holds no further marker.
pub(super) fn find_marker(data: &[u8], from: usize, skipped: &mut u64) -> Option<(usize, u8)> {
    let mut i = from;
    loop {
        while *data.get(i)? != 0xFF {
            i += 1;
            *skipped += 1;
        }
        while *data.get(i)? == 0xFF {
            i += 1;
        }
        let code = *data.get(i)?;
        if code != 0 {
            return Some((i, code));
        }
        *skipped += 2;
        i += 1;
    }
}

/// A segment's payload and the position after it. `code_pos` is where its marker code is.
fn segment(data: &[u8], code_pos: usize) -> Result<(&[u8], usize)> {
    let at = code_pos + 1;
    let Some(length) = data.get(at..at + 2) else {
        return Err(truncated("the file ends inside a segment header"));
    };
    let length = usize::from(u16::from_be_bytes([length[0], length[1]]));
    if length < 2 {
        return Err(corrupt("a segment whose length is below 2"));
    }
    let Some(payload) = data.get(at + 2..at + length) else {
        return Err(truncated("the file ends inside a segment"));
    };
    Ok((payload, at + length))
}

/// One component of the frame.
#[derive(Clone, Debug)]
struct Comp {
    id: u8,
    h: u32,
    v: u32,
    /// The quantisation table it selects.
    table: usize,
    /// Samples across and down, before padding to blocks: `ceil(side * factor / largest factor)`.
    width: u32,
    height: u32,
    /// Blocks across and down that hold image data.
    blocks_w: u32,
    blocks_h: u32,
    method: Method,
}

/// The frame header.
#[derive(Clone, Debug)]
struct Frame {
    progressive: bool,
    width: u32,
    height: u32,
    comps: Vec<Comp>,
    /// MCUs across and down in a scan of several components.
    mcus_x: u32,
    mcus_y: u32,
}

/// Where the decoded blocks go.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Mode {
    /// No scan yet.
    Unset,
    /// Sequential, all components in one scan: each block is transformed as it is decoded.
    Direct,
    /// Any other file: the coefficients are kept until every scan has been read.
    Store,
}

/// What the JFIF marker said.
#[derive(Copy, Clone, Debug)]
struct Jfif {
    density: Option<Density>,
}

/// The header of a scan, checked against the frame.
struct ScanHeader {
    /// Indices into the frame's components, in the order the scan lists them.
    comps: Vec<usize>,
    dc_selector: Vec<usize>,
    ac_selector: Vec<usize>,
    ss: usize,
    se: usize,
    ah: u32,
    al: u32,
}

struct State<'a> {
    data: &'a [u8],
    quant: [Option<[u16; 64]>; 4],
    dc_tables: [Option<RawTable>; 4],
    ac_tables: [Option<RawTable>; 4],
    restart_interval: u32,
    frame: Option<Frame>,
    jfif: Option<Jfif>,
    adobe: Option<u8>,
    exif: Option<exif::Exif>,
    icc: Vec<(u8, u8, &'a [u8])>,
    icc_bytes: usize,
    icc_overflow: bool,
    warnings: Vec<Warning>,
    extraneous: u64,
    stray_markers: u64,
    scans: u32,
    mode: Mode,
    /// The quantisation table each component first met in a scan.
    latched: Vec<Option<[u16; 64]>>,
    /// Per component and coefficient (zigzag order): -1 not yet seen, else the lowest bit carried.
    coef_bits: Vec<[i8; 64]>,
    planes: Vec<Vec<u8>>,
    store: Vec<Vec<[i16; 64]>>,
    /// Set when the JPEG lives inside another file, which says how three components are to be read.
    space_override: Option<Space>,
}

/// How the three components of a JPEG inside another file are to be read; the file's own markers
/// are not consulted.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Components {
    Rgb,
    YCbCr,
}

/// A JPEG that is one piece of another file (a TIFF strip or tile).
#[derive(Copy, Clone, Debug)]
pub(crate) struct Embedded<'a> {
    /// A tables-only stream read before the data, as TIFF's `JPEGTables` is.
    pub tables: Option<&'a [u8]>,
    pub components: Components,
}

/// Read the header of a JPEG without decoding it.
pub(crate) fn probe(bytes: &[u8], budget: &Budget) -> Result<Info> {
    let mut state = State::new(bytes);
    state.read_markers(&mut Budget::new(budget.limits(), bytes.len()), true)?;
    match &state.frame {
        Some(frame) => Ok(Info {
            format: Format::Jpeg,
            width: frame.width,
            height: frame.height,
            frames: 1,
        }),
        None => Err(corrupt("the file holds no frame header")),
    }
}

/// Decode a JPEG.
pub(crate) fn decode(bytes: &[u8], budget: &mut Budget) -> Result<Decoded> {
    let mut state = State::new(bytes);
    state.read_markers(budget, false)?;
    state.finish(budget)
}

/// Decode a JPEG that is a piece of another file. Its metadata (JFIF, EXIF, ICC, Adobe) is not
/// consulted: the file around it describes the picture.
pub(crate) fn decode_embedded(
    bytes: &[u8],
    embedded: &Embedded<'_>,
    budget: &mut Budget,
) -> Result<Decoded> {
    let mut state = State::new(bytes);
    state.space_override = Some(match embedded.components {
        Components::Rgb => Space::Rgb,
        Components::YCbCr => Space::YCbCr,
    });
    if let Some(tables) = embedded.tables {
        state.read_tables(tables, budget)?;
    }
    state.read_markers(budget, false)?;
    state.finish(budget)
}

impl<'a> State<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            quant: [None; 4],
            dc_tables: [None, None, None, None],
            ac_tables: [None, None, None, None],
            restart_interval: 0,
            frame: None,
            jfif: None,
            adobe: None,
            exif: None,
            icc: Vec::new(),
            icc_bytes: 0,
            icc_overflow: false,
            warnings: Vec::new(),
            extraneous: 0,
            stray_markers: 0,
            scans: 0,
            mode: Mode::Unset,
            latched: Vec::new(),
            coef_bits: Vec::new(),
            planes: Vec::new(),
            store: Vec::new(),
            space_override: None,
        }
    }

    /// Record a warning, once per code.
    fn warn(&mut self, code: &'static str, message: impl Into<String>) {
        if !self.warnings.iter().any(|w| w.code == code) {
            self.warnings.push(Warning::new(code, message));
        }
    }

    /// Read marker segments, decoding the scans on the way, to the end-of-image marker or the end
    /// of the data. With `stop_at_frame`, stop as soon as the frame header has been read.
    fn read_markers(&mut self, budget: &mut Budget, stop_at_frame: bool) -> Result<()> {
        let data = self.data;
        if !data.starts_with(&[0xFF, 0xD8]) {
            return Err(corrupt("the start-of-image marker is missing"));
        }
        let mut pos = 2;
        let mut end_of_image = None;
        loop {
            budget.tick()?;
            let Some((code_pos, marker)) = find_marker(data, pos, &mut self.extraneous) else {
                break;
            };
            budget.structure(1)?;
            match marker {
                0xD8 => return Err(corrupt("a second start-of-image marker")),
                0xD9 => {
                    end_of_image = Some(code_pos + 1);
                    break;
                }
                // TEM and the restart markers carry nothing and belong inside entropy-coded data.
                0x01 | 0xD0..=0xD7 => {
                    self.stray_markers += 1;
                    pos = code_pos + 1;
                }
                _ => {
                    let (payload, next) = segment(data, code_pos)?;
                    pos = next;
                    match marker {
                        0xC0..=0xC2 => {
                            self.read_frame(marker, payload, budget)?;
                            if stop_at_frame {
                                return Ok(());
                            }
                        }
                        0xC4 => self.read_huffman_tables(payload)?,
                        0xDB => self.read_quant_tables(payload)?,
                        0xDD => self.read_restart_interval(payload)?,
                        0xDA => {
                            if stop_at_frame {
                                return Err(corrupt("a scan comes before the frame header"));
                            }
                            pos = self.read_scan(payload, next, budget)?;
                        }
                        0xE0..=0xEF => self.read_application(marker, payload),
                        // Comments, the arithmetic-coding conditioning table (not used by Huffman
                        // coding) and the number-of-lines marker (a height of 0 is refused).
                        0xFE | 0xCC | 0xDC => {}
                        0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF => {
                            return Err(unsupported_frame(marker));
                        }
                        0xDE | 0xDF => return Err(unsupported("hierarchical JPEG is not decoded")),
                        0xF7 | 0xF8 => return Err(unsupported("JPEG-LS is not decoded")),
                        other => {
                            return Err(corrupt(format!("unknown marker 0xFF{other:02X}")));
                        }
                    }
                }
            }
        }
        if self.frame.is_none() {
            return Err(if end_of_image.is_some() {
                corrupt("the file ends without a frame header")
            } else {
                truncated("the file ends before the frame header")
            });
        }
        if stop_at_frame {
            return Ok(());
        }
        if self.scans == 0 {
            return Err(if end_of_image.is_some() {
                corrupt("the file ends without a scan")
            } else {
                truncated("the file ends before the first scan")
            });
        }
        match end_of_image {
            None => self.warn(
                "jpeg.missing-eoi",
                "the data ends without an end-of-image marker; every block was decoded",
            ),
            Some(after) if after < data.len() => {
                let extra = data.len() - after;
                self.warn(
                    "jpeg.trailing-data",
                    format!(
                        "the end-of-image marker is followed by {}",
                        counted(extra as u64, "byte")
                    ),
                );
            }
            Some(_) => {}
        }
        Ok(())
    }

    /// A stream that holds only tables: start of image, quantisation and Huffman tables, a restart
    /// interval, comments and application data (which are ignored), end of image.
    fn read_tables(&mut self, tables: &[u8], budget: &mut Budget) -> Result<()> {
        if !tables.starts_with(&[0xFF, 0xD8]) {
            return Err(corrupt(
                "the shared tables do not start with a start-of-image marker",
            ));
        }
        let mut pos = 2;
        let mut skipped = 0;
        loop {
            budget.tick()?;
            let Some((code_pos, marker)) = find_marker(tables, pos, &mut skipped) else {
                break;
            };
            budget.structure(1)?;
            match marker {
                0xD9 => break,
                0x01 | 0xD0..=0xD7 => pos = code_pos + 1,
                0xD8 => {
                    return Err(corrupt(
                        "a second start-of-image marker in the shared tables",
                    ));
                }
                0xC4 | 0xDB | 0xDD | 0xE0..=0xEF | 0xFE => {
                    let (payload, next) = segment(tables, code_pos)?;
                    pos = next;
                    match marker {
                        0xC4 => self.read_huffman_tables(payload)?,
                        0xDB => self.read_quant_tables(payload)?,
                        0xDD => self.read_restart_interval(payload)?,
                        _ => {}
                    }
                }
                _ => {
                    return Err(corrupt(
                        "the shared tables hold something other than tables",
                    ));
                }
            }
        }
        Ok(())
    }

    /// SOF0, SOF1 or SOF2.
    fn read_frame(&mut self, marker: u8, p: &[u8], budget: &Budget) -> Result<()> {
        if self.frame.is_some() {
            return Err(corrupt("a second frame header"));
        }
        let [precision, h1, h0, w1, w0, count, rest @ ..] = p else {
            return Err(corrupt("a frame header cut short"));
        };
        let height = u32::from(u16::from_be_bytes([*h1, *h0]));
        let width = u32::from(u16::from_be_bytes([*w1, *w0]));
        let count = usize::from(*count);
        if rest.len() != 3 * count {
            return Err(corrupt(
                "a frame header whose length does not match its components",
            ));
        }
        match precision {
            8 => {}
            12 => return Err(unsupported("12-bit samples are not decoded")),
            other => return Err(corrupt(format!("a sample precision of {other} bits"))),
        }
        if width == 0 {
            return Err(corrupt("an image 0 pixels wide"));
        }
        if height == 0 {
            return Err(unsupported(
                "an image whose height is set by a DNL marker is not decoded",
            ));
        }
        match count {
            1 | 3 => {}
            0 => return Err(corrupt("a frame without components")),
            4 => {
                return Err(unsupported(
                    "four components (CMYK or YCCK) are not decoded in this version",
                ));
            }
            n => {
                return Err(unsupported(format!(
                    "a frame of {n} components is not decoded"
                )));
            }
        }
        budget.check_image(u64::from(width), u64::from(height))?;

        let mut comps: Vec<Comp> = Vec::with_capacity(count);
        for c in rest.chunks_exact(3) {
            let (h, v) = (u32::from(c[1] >> 4), u32::from(c[1] & 15));
            if !(1..=4).contains(&h) || !(1..=4).contains(&v) {
                return Err(corrupt(format!("a sampling factor of {h}x{v}")));
            }
            let table = usize::from(c[2]);
            if table > 3 {
                return Err(corrupt(format!("quantisation table selector {table}")));
            }
            if comps.iter().any(|other| other.id == c[0]) {
                return Err(corrupt(format!(
                    "component identifier {} is used twice",
                    c[0]
                )));
            }
            comps.push(Comp {
                id: c[0],
                h,
                v,
                table,
                width: 0,
                height: 0,
                blocks_w: 0,
                blocks_h: 0,
                method: Method::Full,
            });
        }
        let h_max = comps.iter().map(|c| c.h).max().unwrap_or(1);
        let v_max = comps.iter().map(|c| c.v).max().unwrap_or(1);
        for c in &mut comps {
            c.width = (width * c.h).div_ceil(h_max);
            c.height = (height * c.v).div_ceil(v_max);
            c.blocks_w = c.width.div_ceil(8);
            c.blocks_h = c.height.div_ceil(8);
            c.method = output::method(c.h, c.v, h_max, v_max, c.width)?;
        }
        self.latched = vec![None; comps.len()];
        self.coef_bits = vec![[-1; 64]; comps.len()];
        self.frame = Some(Frame {
            progressive: marker == 0xC2,
            width,
            height,
            comps,
            mcus_x: width.div_ceil(8 * h_max),
            mcus_y: height.div_ceil(8 * v_max),
        });
        Ok(())
    }

    /// DHT: any number of tables.
    fn read_huffman_tables(&mut self, p: &[u8]) -> Result<()> {
        let mut rest = p;
        while !rest.is_empty() {
            if rest.len() < 17 {
                return Err(corrupt("a Huffman table definition cut short"));
            }
            let (class, id) = (rest[0] >> 4, usize::from(rest[0] & 15));
            if class > 1 || id > 3 {
                return Err(corrupt(format!(
                    "Huffman table class {class}, number {id}: the class is 0 or 1, the number 0 to 3"
                )));
            }
            let mut counts = [0_u8; 17];
            counts[1..].copy_from_slice(&rest[1..17]);
            let total: usize = counts.iter().map(|&c| usize::from(c)).sum();
            if total > 256 || rest.len() < 17 + total {
                return Err(corrupt(
                    "a Huffman table whose symbols do not fit its segment",
                ));
            }
            let mut symbols = [0_u8; 256];
            symbols[..total].copy_from_slice(&rest[17..17 + total]);
            let table = RawTable {
                counts,
                symbols,
                len: total,
            };
            if class == 0 {
                self.dc_tables[id] = Some(table);
            } else {
                self.ac_tables[id] = Some(table);
            }
            rest = &rest[17 + total..];
        }
        Ok(())
    }

    /// DQT: any number of tables, 8 or 16 bits per entry, stored in zigzag order.
    fn read_quant_tables(&mut self, p: &[u8]) -> Result<()> {
        let mut rest = p;
        while let Some((&head, tail)) = rest.split_first() {
            let (precision, id) = (head >> 4, usize::from(head & 15));
            if precision > 1 || id > 3 {
                return Err(corrupt(format!(
                    "quantisation table precision {precision}, number {id}: the precision is 0 or 1, the number 0 to 3"
                )));
            }
            let width = 1 + usize::from(precision);
            if tail.len() < 64 * width {
                return Err(corrupt("a quantisation table cut short"));
            }
            let mut table = [0_u16; 64];
            for (zigzag, entry) in tail.chunks_exact(width).take(64).enumerate() {
                table[NATURAL[zigzag]] = if width == 1 {
                    u16::from(entry[0])
                } else {
                    u16::from_be_bytes([entry[0], entry[1]])
                };
            }
            self.quant[id] = Some(table);
            rest = &tail[64 * width..];
        }
        Ok(())
    }

    /// DRI.
    fn read_restart_interval(&mut self, p: &[u8]) -> Result<()> {
        let [a, b] = p else {
            return Err(corrupt(
                "a restart interval segment that is not 4 bytes long",
            ));
        };
        self.restart_interval = u32::from(u16::from_be_bytes([*a, *b]));
        Ok(())
    }

    /// APP0 (JFIF), APP1 (EXIF), APP2 (ICC), APP14 (Adobe); the others are ignored.
    fn read_application(&mut self, marker: u8, p: &'a [u8]) {
        match marker {
            0xE0 if p.len() >= 14 && p.starts_with(b"JFIF\0") => {
                if self.scans == 0 && self.jfif.is_none() {
                    let units = p[7];
                    let x = f64::from(u16::from_be_bytes([p[8], p[9]]));
                    let y = f64::from(u16::from_be_bytes([p[10], p[11]]));
                    let density = match units {
                        1 => Density::from_dpi(x, y),
                        2 => Density::from_pixels_per_cm(x, y),
                        _ => None,
                    };
                    self.jfif = Some(Jfif { density });
                }
            }
            0xE1 if p.starts_with(b"Exif\0\0") => {
                if self.exif.is_none() {
                    match exif::parse(&p[6..]) {
                        Ok(found) => {
                            if found.orientation_invalid {
                                self.warn(
                                    "exif.orientation-invalid",
                                    "the EXIF orientation is not 1 to 8",
                                );
                            }
                            self.exif = Some(found);
                        }
                        Err(reason) => self.warn("exif.unreadable", reason),
                    }
                }
            }
            0xE2 if p.len() >= 14 && p.starts_with(b"ICC_PROFILE\0") => {
                if self.icc_bytes + p.len() - 14 > MAX_ICC_BYTES {
                    self.icc_overflow = true;
                } else {
                    self.icc_bytes += p.len() - 14;
                    self.icc.push((p[12], p[13], &p[14..]));
                }
            }
            0xEE if self.scans == 0 && p.len() >= 12 && p.starts_with(b"Adobe") => {
                self.adobe = Some(p[11]);
            }
            _ => {}
        }
    }

    /// The scan header: components, tables and the coefficient range, checked against the frame.
    fn read_scan_header(&mut self, frame: &Frame, p: &[u8]) -> Result<ScanHeader> {
        let Some(&count) = p.first() else {
            return Err(corrupt("a scan header cut short"));
        };
        let count = usize::from(count);
        if !(1..=4).contains(&count) || p.len() != 4 + 2 * count {
            return Err(corrupt(
                "a scan header whose length does not match its component count",
            ));
        }
        let mut comps = Vec::with_capacity(count);
        let mut dc_selector = Vec::with_capacity(count);
        let mut ac_selector = Vec::with_capacity(count);
        for pair in p[1..=2 * count].chunks_exact(2) {
            let Some(index) = frame.comps.iter().position(|c| c.id == pair[0]) else {
                return Err(corrupt(format!(
                    "a scan names component {}, which the frame does not have",
                    pair[0]
                )));
            };
            if comps.contains(&index) {
                return Err(corrupt(format!("a scan names component {} twice", pair[0])));
            }
            comps.push(index);
            dc_selector.push(usize::from(pair[1] >> 4));
            ac_selector.push(usize::from(pair[1] & 15));
        }
        let tail = &p[1 + 2 * count..];
        let (mut ss, mut se) = (usize::from(tail[0]), usize::from(tail[1]));
        let (mut ah, mut al) = (u32::from(tail[2] >> 4), u32::from(tail[2] & 15));
        if frame.progressive {
            let bad = if ss == 0 {
                se != 0
            } else {
                ss > se || se > 63 || count != 1
            } || (ah != 0 && al != ah - 1)
                || al > 13;
            if bad {
                return Err(corrupt(format!(
                    "progressive scan parameters Ss={ss} Se={se} Ah={ah} Al={al} are not allowed"
                )));
            }
        } else {
            if (ss, se, ah, al) != (0, 63, 0, 0) {
                self.warn(
                    "jpeg.sequential-scan-parameters",
                    format!(
                        "a sequential scan declares Ss={ss} Se={se} Ah={ah} Al={al}; it is decoded as a full scan"
                    ),
                );
            }
            (ss, se, ah, al) = (0, 63, 0, 0);
        }
        Ok(ScanHeader {
            comps,
            dc_selector,
            ac_selector,
            ss,
            se,
            ah,
            al,
        })
    }

    fn build_table(&self, dc: bool, selector: usize) -> Result<Decoder> {
        let tables = if dc { &self.dc_tables } else { &self.ac_tables };
        match tables.get(selector).and_then(Option::as_ref) {
            Some(raw) => Decoder::build(raw, dc),
            None => Err(corrupt(format!(
                "a scan uses {} Huffman table {selector}, which was not defined",
                if dc { "DC" } else { "AC" }
            ))),
        }
    }

    /// SOS: decode the scan. Returns where to look for the next marker from.
    fn read_scan(&mut self, payload: &[u8], start: usize, budget: &mut Budget) -> Result<usize> {
        let Some(frame) = self.frame.take() else {
            return Err(corrupt("a scan comes before the frame header"));
        };
        let result = self.run_scan(&frame, payload, start, budget);
        self.frame = Some(frame);
        result
    }

    fn run_scan(
        &mut self,
        frame: &Frame,
        payload: &[u8],
        start: usize,
        budget: &mut Budget,
    ) -> Result<usize> {
        let header = self.read_scan_header(frame, payload)?;
        self.scans += 1;
        if self.scans > MAX_SCANS {
            return Err(WnjError::new(
                codes::LIMIT_STRUCTURE,
                ErrorKind::ResourceLimit,
                format!("jpeg: more than {MAX_SCANS} scans"),
            ));
        }

        // The geometry: MCUs and the blocks in each.
        let interleaved = header.comps.len() > 1;
        let (mcus_x, mcus_y) = if interleaved {
            (frame.mcus_x, frame.mcus_y)
        } else {
            let c = &frame.comps[header.comps[0]];
            (c.blocks_w, c.blocks_h)
        };
        let mut scan_comps: Vec<ScanComp> = Vec::with_capacity(header.comps.len());
        let mut blocks_in_mcu = 0;
        for &index in &header.comps {
            let c = &frame.comps[index];
            let (h, v) = if interleaved { (c.h, c.v) } else { (1, 1) };
            blocks_in_mcu += h * v;
            scan_comps.push(ScanComp {
                comp: index,
                h,
                v,
                blocks_w: c.blocks_w,
                blocks_h: c.blocks_h,
                dc: None,
                ac: None,
            });
        }
        if blocks_in_mcu > MAX_BLOCKS_IN_MCU {
            return Err(corrupt(format!(
                "a scan with {blocks_in_mcu} blocks in its MCU; the most is {MAX_BLOCKS_IN_MCU}"
            )));
        }

        // A scan cannot be shorter than the least that its blocks can be coded in: two bits for a
        // sequential block (a DC code and an end-of-block code), one for a progressive DC block,
        // none for an AC band, which a run of end-of-band codes can cover. A header that promises
        // far more than the file holds is refused here, before anything is allocated.
        let blocks = u64::from(mcus_x) * u64::from(mcus_y) * u64::from(blocks_in_mcu);
        let least_bits = if frame.progressive {
            u64::from(header.ss == 0)
        } else {
            2
        };
        let available_bits = (self.data.len().saturating_sub(start) as u64) * 8;
        if blocks * least_bits > available_bits {
            return Err(truncated(format!(
                "the scan has {blocks} blocks and needs at least {} bytes; the file holds {}",
                (blocks * least_bits).div_ceil(8),
                available_bits / 8
            )));
        }

        // Tables: those this kind of scan uses must exist.
        let (dc, ac) = if !frame.progressive {
            (true, true)
        } else if header.ss == 0 {
            (header.ah == 0, false)
        } else {
            (false, true)
        };
        for (k, sc) in scan_comps.iter_mut().enumerate() {
            if dc {
                sc.dc = Some(self.build_table(true, header.dc_selector[k])?);
            }
            if ac {
                sc.ac = Some(self.build_table(false, header.ac_selector[k])?);
            }
        }
        // Each component keeps the quantisation table it first met in a scan.
        for &index in &header.comps {
            if self.latched[index].is_none() {
                let selector = frame.comps[index].table;
                match self.quant[selector] {
                    Some(table) => self.latched[index] = Some(table),
                    None => {
                        return Err(corrupt(format!(
                            "a scan uses quantisation table {selector}, which was not defined"
                        )));
                    }
                }
            }
        }

        self.note_progress(&header);
        self.prepare_buffers(frame, header.comps.len(), budget)?;

        let scan = Scan {
            comps: scan_comps,
            mcus_x,
            mcus_y,
            restart_interval: self.restart_interval,
            ss: header.ss,
            se: header.se,
            ah: header.ah,
            al: header.al,
        };
        let mut entropy = Entropy::new(self.data, start, self.restart_interval);
        match (self.mode, frame.progressive) {
            (Mode::Direct, _) => {
                let quant: Vec<[u16; 64]> =
                    self.latched.iter().map(|q| q.unwrap_or([1; 64])).collect();
                scan::sequential_to_planes(&scan, &mut entropy, budget, &mut self.planes, &quant)?;
            }
            (Mode::Store, false) => {
                scan::sequential_to_coefficients(&scan, &mut entropy, budget, &mut self.store)?;
            }
            (Mode::Store, true) => {
                scan::progressive(&scan, &mut entropy, budget, &mut self.store)?;
            }
            (Mode::Unset, _) => {
                return Err(WnjError::new(
                    codes::CORRUPT,
                    ErrorKind::Internal,
                    "jpeg: no buffers for the scan",
                ));
            }
        }
        let end = entropy.end();
        if entropy.extraneous > 0 {
            self.extraneous += entropy.extraneous;
        }
        Ok(end)
    }

    /// Track which coefficients have been carried to which precision, as libjpeg's `coef_bits`. A
    /// sequential scan's header has been made the full scan (0, 63, 0, 0) by now, which this never
    /// finds out of order.
    fn note_progress(&mut self, header: &ScanHeader) {
        let mut bogus = false;
        for &index in &header.comps {
            let bits = &mut self.coef_bits[index];
            if header.ss > 0 && bits[0] < 0 {
                bogus = true;
            }
            for bit in &mut bits[header.ss..=header.se] {
                let expected = i32::from((*bit).max(0));
                if header.ah as i32 != expected {
                    bogus = true;
                }
                *bit = header.al as i8;
            }
        }
        if bogus {
            self.warn(
                "jpeg.bogus-progression",
                "the scans do not refine the coefficients in the order the format prescribes",
            );
        }
    }

    /// Before the first scan: decide where blocks go and allocate it.
    fn prepare_buffers(
        &mut self,
        frame: &Frame,
        components_in_scan: usize,
        budget: &mut Budget,
    ) -> Result<()> {
        match self.mode {
            Mode::Direct => {
                return Err(corrupt(
                    "a second scan follows the only scan of a sequential image",
                ));
            }
            Mode::Store => return Ok(()),
            Mode::Unset => {}
        }
        let direct = !frame.progressive && components_in_scan == frame.comps.len();
        let pixels = u64::from(frame.width) * u64::from(frame.height);
        budget.produce(pixels * 3)?;
        if direct {
            for c in &frame.comps {
                let len = u64::from(c.blocks_w) * 8 * u64::from(c.blocks_h) * 8;
                let len = usize::try_from(len).map_err(|_| too_big())?;
                self.planes.push(budget.alloc(len)?);
            }
            self.mode = Mode::Direct;
        } else {
            for c in &frame.comps {
                let count = u64::from(c.blocks_w) * u64::from(c.blocks_h);
                let count = usize::try_from(count).map_err(|_| too_big())?;
                budget.reserve(count as u64 * 128)?;
                let mut blocks: Vec<[i16; 64]> = Vec::new();
                blocks.try_reserve_exact(count).map_err(|_| too_big())?;
                blocks.resize(count, [0; 64]);
                self.store.push(blocks);
            }
            self.mode = Mode::Store;
        }
        Ok(())
    }

    /// The colour space of a three-component image, decided as libjpeg does.
    fn colour_space(&mut self, frame: &Frame) -> Space {
        if frame.comps.len() == 1 {
            return Space::Grey;
        }
        if let Some(space) = self.space_override {
            return space;
        }
        if self.jfif.is_some() {
            return Space::YCbCr;
        }
        if let Some(transform) = self.adobe {
            return match transform {
                0 => Space::Rgb,
                1 => Space::YCbCr,
                other => {
                    self.warn(
                        "jpeg.adobe-transform",
                        format!("the Adobe marker has transform {other}; YCbCr is assumed"),
                    );
                    Space::YCbCr
                }
            };
        }
        let ids = [frame.comps[0].id, frame.comps[1].id, frame.comps[2].id];
        if ids == *b"RGB" {
            Space::Rgb
        } else {
            Space::YCbCr
        }
    }

    /// The ICC profile, if its chunks form a whole: they all give the same count, are numbered 1 to
    /// that count, and each number is there once (the checks of libjpeg's `jpeg_read_icc_profile`). A
    /// profile with nothing in it is no profile.
    fn icc_profile(&mut self) -> Option<Vec<u8>> {
        if self.icc_overflow {
            self.warn(
                "jpeg.icc-dropped",
                format!("the ICC profile is larger than {MAX_ICC_BYTES} bytes"),
            );
            return None;
        }
        let count = usize::from(self.icc.first()?.1);
        let mut parts: Vec<Option<&[u8]>> = vec![None; count];
        let mut whole = true;
        for &(number, of, data) in &self.icc {
            let slot = usize::from(number)
                .checked_sub(1)
                .and_then(|i| parts.get_mut(i));
            match slot {
                Some(slot) if slot.is_none() && usize::from(of) == count => *slot = Some(data),
                _ => whole = false,
            }
        }
        if !whole || parts.iter().any(Option::is_none) {
            self.warn(
                "jpeg.icc-dropped",
                "the chunks of the ICC profile are missing, repeated or inconsistent",
            );
            return None;
        }
        let profile: Vec<u8> = parts.into_iter().flatten().flatten().copied().collect();
        (!profile.is_empty()).then_some(profile)
    }

    /// All scans are in: build the planes, upsample, convert.
    fn finish(mut self, budget: &mut Budget) -> Result<Decoded> {
        let Some(frame) = self.frame.take() else {
            return Err(corrupt("the file holds no frame header"));
        };
        if self.stray_markers > 0 {
            self.warn(
                "jpeg.stray-marker",
                format!(
                    "ignored {} outside entropy-coded data",
                    counted(self.stray_markers, "restart or TEM marker")
                ),
            );
        }
        if self.extraneous > 0 {
            self.warn(
                "jpeg.extraneous-data",
                format!(
                    "skipped {} between or after segments",
                    counted(self.extraneous, "byte")
                ),
            );
        }
        if self
            .coef_bits
            .iter()
            .any(|bits| bits.iter().any(|&b| b != 0))
        {
            self.warn(
                "jpeg.incomplete-progression",
                "the scans do not carry every coefficient of every component to full precision; \
                 the image is decoded from what the file holds",
            );
        }

        if self.mode == Mode::Store {
            self.planes_from_coefficients(&frame, budget)?;
        }
        let space = self.colour_space(&frame);
        let mut sources = Vec::with_capacity(frame.comps.len());
        for (c, plane) in frame.comps.iter().zip(&self.planes) {
            sources.push(Source {
                data: plane,
                stride: c.blocks_w as usize * 8,
                width: c.width as usize,
                height: c.height as usize,
                method: c.method,
            });
        }
        let (width, height) = (frame.width as usize, frame.height as usize);
        let mut samples = budget.alloc(width * height * space.channels())?;
        output::assemble(width, height, &sources, space, &mut samples, budget)?;
        let pixels = if space == Space::Grey {
            Pixels::Grey(Image::<Grey>::from_raw(frame.width, frame.height, samples)?)
        } else {
            Pixels::Rgb(Image::<Rgb>::from_raw(frame.width, frame.height, samples)?)
        };

        let density = self
            .jfif
            .and_then(|j| j.density)
            .or_else(|| self.exif.as_ref().and_then(|e| e.density));
        let orientation = self
            .exif
            .as_ref()
            .and_then(|e| e.orientation)
            .unwrap_or(Orientation::Normal);
        let icc = self.icc_profile();
        Ok(Decoded {
            pixels,
            format: Format::Jpeg,
            orientation,
            icc,
            density,
            frame: 0,
            frames: 1,
            warnings: self.warnings,
        })
    }

    /// Inverse-transform the stored coefficients into planes, one component at a time so that the
    /// coefficients of a component are freed as soon as its plane exists.
    fn planes_from_coefficients(&mut self, frame: &Frame, budget: &mut Budget) -> Result<()> {
        for (index, c) in frame.comps.iter().enumerate() {
            let stride = c.blocks_w as usize * 8;
            let len = stride * c.blocks_h as usize * 8;
            let mut plane = budget.alloc(len)?;
            match self.latched[index] {
                Some(quant) => {
                    let blocks = std::mem::take(&mut self.store[index]);
                    for by in 0..c.blocks_h as usize {
                        budget.tick()?;
                        for bx in 0..c.blocks_w as usize {
                            let block = &blocks[by * c.blocks_w as usize + bx];
                            idct::idct(
                                block,
                                &quant,
                                &mut plane[by * 8 * stride + bx * 8..],
                                stride,
                            );
                        }
                    }
                    budget.release(blocks.len() as u64 * 128);
                }
                // A component no scan carried: all its coefficients are zero.
                None => plane.fill(128),
            }
            self.planes.push(plane);
        }
        Ok(())
    }
}

/// `n` of a thing, with the plural if there is more than one: `1 byte`, `3 bytes`.
fn counted(n: u64, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

fn too_big() -> WnjError {
    WnjError::new(
        codes::LIMIT_MEMORY,
        ErrorKind::ResourceLimit,
        "jpeg: cannot allocate the image",
    )
}

/// The error for a frame type that is not decoded.
fn unsupported_frame(marker: u8) -> WnjError {
    let what = match marker {
        0xC3 => "lossless coding",
        0xC5..=0xC7 | 0xCD..=0xCF => "differential (hierarchical) coding",
        0xC9 => "arithmetic-coded sequential JPEG",
        0xCA => "arithmetic-coded progressive JPEG",
        _ => "arithmetic-coded lossless JPEG",
    };
    unsupported(format!(
        "{what} (frame type 0xFF{marker:02X}) is not decoded"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_natural_order_is_the_zigzag_walk() {
        // Walk the anti-diagonals of an 8x8 block, alternating direction, as T.81 Figure A.6 does.
        let mut walk = Vec::new();
        for diagonal in 0..15_usize {
            let cells: Vec<(usize, usize)> = (0..8)
                .filter_map(|row| {
                    diagonal
                        .checked_sub(row)
                        .filter(|&col| col < 8)
                        .map(|col| (row, col))
                })
                .collect();
            // Even diagonals run up and to the right, odd ones down and to the left.
            let ordered: Vec<(usize, usize)> = if diagonal % 2 == 0 {
                cells.into_iter().rev().collect()
            } else {
                cells
            };
            walk.extend(ordered.into_iter().map(|(row, col)| row * 8 + col));
        }
        assert_eq!(walk, NATURAL.to_vec());
    }

    #[test]
    fn markers_are_found_past_junk_and_fill_bytes() {
        let data = [0x12, 0x34, 0xFF, 0xFF, 0xFF, 0xD9, 0x00];
        let mut skipped = 0;
        assert_eq!(find_marker(&data, 0, &mut skipped), Some((5, 0xD9)));
        assert_eq!(skipped, 2, "two bytes of junk, the fill bytes are free");
        // A stuffed zero is skipped, and costs two.
        let data = [0xFF, 0x00, 0xFF, 0xC4];
        let mut skipped = 0;
        assert_eq!(find_marker(&data, 0, &mut skipped), Some((3, 0xC4)));
        assert_eq!(skipped, 2);
        // No marker at all.
        let mut skipped = 0;
        assert_eq!(find_marker(&[1, 2, 3], 0, &mut skipped), None);
        assert_eq!(find_marker(&[0xFF], 0, &mut skipped), None);
    }

    #[test]
    fn a_segment_may_have_no_payload() {
        let (payload, next) =
            segment(&[0xFF, 0xFE, 0x00, 0x02, 0x55], 1).expect("length 2 is empty");
        assert!(payload.is_empty());
        assert_eq!(next, 4);
    }

    #[test]
    fn data_that_does_not_start_with_the_marker_is_corrupt() {
        let limits = crate::limits::Limits::default();
        for bytes in [&[0x00_u8, 0x00][..], &[0xFF, 0xAA], &[0xD8, 0xFF], &[]] {
            let mut budget = Budget::new(&limits, bytes.len());
            let e = decode(bytes, &mut budget).expect_err("no start of image");
            assert_eq!(e.code(), codes::CORRUPT, "{bytes:02X?}");
        }
    }

    /// One APP2 segment of an ICC profile: `chunk` of `of`, `len` bytes of profile, each the number of
    /// its chunk so that the order they are joined in shows.
    fn icc_chunk(chunk: u8, of: u8, len: usize) -> Vec<u8> {
        let mut p = b"ICC_PROFILE\0".to_vec();
        p.extend([chunk, of]);
        p.resize(14 + len, chunk);
        p
    }

    /// The profile a file with these APP2 segments (chunk, count, length) yields, and the codes of the
    /// warnings.
    fn profile_of(chunks: &[(u8, u8, usize)]) -> (Option<Vec<u8>>, Vec<&'static str>) {
        let segments: Vec<Vec<u8>> = chunks
            .iter()
            .map(|&(c, of, len)| icc_chunk(c, of, len))
            .collect();
        let mut state = State::new(&[]);
        for segment in &segments {
            state.read_application(0xE2, segment);
        }
        let profile = state.icc_profile();
        (profile, state.warnings.iter().map(|w| w.code).collect())
    }

    #[test]
    fn the_chunks_of_an_icc_profile_are_joined_in_the_order_of_their_numbers() {
        assert_eq!(profile_of(&[(1, 1, 3)]), (Some(vec![1, 1, 1]), vec![]));
        assert_eq!(
            profile_of(&[(1, 3, 2), (2, 3, 1), (3, 3, 2)]),
            (Some(vec![1, 1, 2, 3, 3]), vec![])
        );
        // The order in the file does not matter.
        assert_eq!(
            profile_of(&[(3, 3, 1), (1, 3, 1), (2, 3, 1)]),
            (Some(vec![1, 2, 3]), vec![])
        );
        // No chunk at all is no profile and no complaint.
        assert_eq!(profile_of(&[]), (None, vec![]));
        // A profile with nothing in it is no profile, and no complaint either.
        assert_eq!(profile_of(&[(1, 1, 0)]), (None, vec![]));
    }

    #[test]
    fn chunks_that_do_not_make_a_whole_profile_are_dropped_with_a_warning() {
        let dropped = (None, vec!["jpeg.icc-dropped"]);
        // One of two is missing, from either end.
        assert_eq!(profile_of(&[(1, 2, 3)]), dropped);
        assert_eq!(profile_of(&[(2, 2, 3)]), dropped);
        // Fewer than the count in all, with a gap, or one past the end.
        assert_eq!(profile_of(&[(1, 3, 3), (3, 3, 3)]), dropped);
        assert_eq!(profile_of(&[(1, 3, 3), (2, 3, 3)]), dropped);
        // One more than the count: a number out of range, or one that is repeated.
        assert_eq!(profile_of(&[(1, 2, 3), (2, 2, 3), (3, 2, 3)]), dropped);
        assert_eq!(profile_of(&[(1, 2, 3), (2, 2, 3), (2, 2, 3)]), dropped);
        assert_eq!(profile_of(&[(1, 2, 3), (1, 2, 3)]), dropped);
        // Chunk 0 does not exist, and a count of 0 cannot be met.
        assert_eq!(profile_of(&[(0, 1, 3)]), dropped);
        assert_eq!(profile_of(&[(1, 0, 3)]), dropped);
        // The chunks disagree about the count.
        assert_eq!(profile_of(&[(1, 2, 3), (2, 3, 3)]), dropped);
        assert_eq!(profile_of(&[(1, 3, 3), (2, 2, 3), (3, 3, 3)]), dropped);
    }

    #[test]
    fn a_profile_of_exactly_eight_mebibytes_is_kept_and_one_byte_more_is_dropped() {
        const CAP: usize = 8 * 1024 * 1024;
        // 128 chunks of 64 KiB: the cap exactly.
        let chunks: Vec<Vec<u8>> = (1..=128_u8).map(|n| icc_chunk(n, 128, 65_536)).collect();
        let mut state = State::new(&[]);
        for chunk in &chunks {
            state.read_application(0xE2, chunk);
        }
        assert!(!state.icc_overflow, "8 MiB is within the cap");
        assert_eq!(state.icc_bytes, CAP);
        let profile = state.icc_profile().expect("a whole profile at the cap");
        assert_eq!(profile.len(), CAP);
        assert!(state.warnings.is_empty());

        // One byte more, in the last chunk: the profile is whole but over the cap.
        let mut chunks: Vec<Vec<u8>> = (1..=127_u8).map(|n| icc_chunk(n, 128, 65_536)).collect();
        chunks.push(icc_chunk(128, 128, 65_537));
        let mut state = State::new(&[]);
        for chunk in &chunks {
            state.read_application(0xE2, chunk);
        }
        assert!(state.icc_overflow, "one byte over");
        assert_eq!(state.icc_profile(), None);
        assert_eq!(state.warnings.len(), 1);
        assert_eq!(state.warnings[0].code, "jpeg.icc-dropped");
        assert!(
            state.warnings[0].message.contains("larger than"),
            "{:?}",
            state.warnings
        );
    }

    /// The state after `read_application` has seen one segment.
    fn app(marker: u8, payload: &[u8]) -> State<'_> {
        let mut state = State::new(&[]);
        state.read_application(marker, payload);
        state
    }

    #[test]
    fn jfif_needs_its_name_and_fourteen_bytes() {
        // "JFIF\0", version 1.2, units 1 (dots per inch), 72 by 72, no thumbnail: 14 bytes.
        let jfif = b"JFIF\0\x01\x02\x01\x00\x48\x00\x48\x00\x00";
        assert_eq!(jfif.len(), 14);
        assert!(app(0xE0, jfif).jfif.is_some());
        assert!(
            app(0xE0, &jfif[..13]).jfif.is_none(),
            "13 bytes are too few"
        );
        assert!(
            app(0xE0, b"JFXX\0\x01\x02\x01\x00\x48\x00\x48\x00\x00")
                .jfif
                .is_none()
        );
        // Only the first one counts, and none after the first scan.
        let mut state = State::new(&[]);
        state.read_application(0xE0, jfif);
        state.read_application(0xE0, b"JFIF\0\x01\x02\x02\x00\x01\x00\x01\x00\x00");
        assert_eq!(
            state.jfif.expect("the first").density,
            Density::from_dpi(72.0, 72.0)
        );
    }

    #[test]
    fn exif_needs_its_whole_signature_and_is_reported_when_it_cannot_be_read() {
        let state = app(0xE1, b"Exif\0\x01more");
        assert!(state.exif.is_none());
        assert!(state.warnings.is_empty(), "this is not an EXIF block");
        let state = app(0xE1, b"Exif\0\0not a TIFF header");
        assert!(state.exif.is_none());
        let codes: Vec<_> = state.warnings.iter().map(|w| w.code).collect();
        assert_eq!(codes, ["exif.unreadable"]);
    }

    #[test]
    fn icc_chunks_need_their_name_and_fourteen_bytes() {
        assert!(
            app(0xE2, b"ICC_PROFILE\0\x01").icc.is_empty(),
            "13 bytes are too few"
        );
        assert_eq!(
            app(0xE2, b"ICC_PROFILE\0\x01\x01").icc.len(),
            1,
            "14 bytes: a chunk with nothing in it"
        );
        assert!(
            app(0xE2, b"ICC_PROFILX\0\x01\x01data").icc.is_empty(),
            "another name"
        );
        assert!(
            app(0xE2, b"MPF\0\x01\x02\x03\x04\x05\x06\x07\x08\x09\x0A\x0B")
                .icc
                .is_empty()
        );
    }

    #[test]
    fn adobe_needs_its_name_and_twelve_bytes() {
        // "Adobe", version 100, two sets of flags, transform 1.
        let adobe = b"Adobe\0\x64\x00\x00\x00\x00\x01";
        assert_eq!(adobe.len(), 12);
        assert_eq!(app(0xEE, adobe).adobe, Some(1));
        assert_eq!(app(0xEE, &adobe[..11]).adobe, None, "11 bytes are too few");
        assert_eq!(app(0xEE, b"Adobx\0\x64\x00\x00\x00\x00\x01").adobe, None);
    }

    /// One marker segment.
    fn seg(code: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![0xFF, code];
        out.extend(((payload.len() + 2) as u16).to_be_bytes());
        out.extend(payload);
        out
    }

    /// A Huffman table with the one code `0`, for `symbol`: a DC table of class 0 or an AC table of class 1.
    fn one_code_table(class: u8, symbol: u8) -> Vec<u8> {
        let mut payload = vec![class << 4, 1];
        payload.extend([0_u8; 15]);
        payload.push(symbol);
        seg(0xC4, &payload)
    }

    /// Everything up to the first scan of a tiny file: the start, an all-ones quantisation table, the
    /// frame (`comps` are the identifier and the sampling factors of each component) and tables 0.
    fn tiny_header(sof: u8, width: u16, height: u16, comps: &[(u8, u8)]) -> Vec<u8> {
        let mut out = vec![0xFF, 0xD8];
        let mut dqt = vec![0x00];
        dqt.extend([1_u8; 64]);
        out.extend(seg(0xDB, &dqt));
        let mut frame = vec![8];
        frame.extend(height.to_be_bytes());
        frame.extend(width.to_be_bytes());
        frame.push(comps.len() as u8);
        for &(id, sampling) in comps {
            frame.extend([id, sampling, 0]);
        }
        out.extend(seg(sof, &frame));
        out.extend(one_code_table(0, 0));
        out.extend(one_code_table(1, 0));
        out
    }

    /// A scan header for the components `ids`, all with tables 0.
    fn tiny_scan(ids: &[u8], ss: u8, se: u8, approximation: u8) -> Vec<u8> {
        let mut payload = vec![ids.len() as u8];
        for &id in ids {
            payload.extend([id, 0x00]);
        }
        payload.extend([ss, se, approximation]);
        seg(0xDA, &payload)
    }

    /// An 8 x 8 grey image with one block: the DC code `0`, the end-of-block code `0`, and padding ones
    /// make the byte 0x3F. `after_data` follows the data, before the end-of-image marker.
    fn tiny_grey(after_data: &[u8]) -> Vec<u8> {
        let mut out = tiny_header(0xC0, 8, 8, &[(1, 0x11)]);
        out.extend(tiny_scan(&[1], 0, 63, 0));
        out.push(0x3F);
        out.extend(after_data);
        out.extend([0xFF, 0xD9]);
        out
    }

    /// A 16 x 16 progressive image sampled 4:2:0 with every block empty: the DC of its six blocks in one
    /// scan, then the AC coefficients 1 to `last` of each component, one scan each.
    fn tiny_progressive(last: u8) -> Vec<u8> {
        let mut out = tiny_header(0xC2, 16, 16, &[(1, 0x22), (2, 0x11), (3, 0x11)]);
        out.extend(tiny_scan(&[1, 2, 3], 0, 0, 0));
        out.push(0x03); // six DC codes `0`, then two ones
        out.extend(tiny_scan(&[1], 1, last, 0));
        out.push(0x0F); // four end-of-band codes `0`, then four ones
        out.extend(tiny_scan(&[2], 1, last, 0));
        out.push(0x7F);
        out.extend(tiny_scan(&[3], 1, last, 0));
        out.push(0x7F);
        out.extend([0xFF, 0xD9]);
        out
    }

    /// Decode with the default limits: the result and the budget that was used.
    fn run(bytes: &[u8]) -> (Result<Decoded>, Budget) {
        run_with(bytes, &crate::limits::Limits::default())
    }

    fn run_with(bytes: &[u8], limits: &crate::limits::Limits) -> (Result<Decoded>, Budget) {
        let mut budget = Budget::new(limits, bytes.len());
        (decode(bytes, &mut budget), budget)
    }

    /// The code and message of each warning of a file that decodes.
    fn warnings_of(bytes: &[u8]) -> Vec<(&'static str, String)> {
        let (result, _) = run(bytes);
        let decoded = result.expect("the file decodes");
        decoded
            .warnings
            .into_iter()
            .map(|w| (w.code, w.message))
            .collect()
    }

    #[test]
    fn the_tiny_files_are_valid_and_warn_of_nothing() {
        let (result, _) = run(&tiny_grey(&[]));
        let decoded = result.expect("decodes");
        assert_eq!((decoded.pixels.width(), decoded.pixels.height()), (8, 8));
        assert!(decoded.warnings.is_empty(), "{:?}", decoded.warnings);
        let (result, _) = run(&tiny_progressive(63));
        let decoded = result.expect("decodes");
        assert_eq!((decoded.pixels.width(), decoded.pixels.height()), (16, 16));
        assert!(decoded.warnings.is_empty(), "{:?}", decoded.warnings);
    }

    #[test]
    fn bytes_inside_the_data_that_no_block_used_are_counted_and_worded_in_the_singular() {
        assert_eq!(
            warnings_of(&tiny_grey(&[0xAA])),
            [(
                "jpeg.extraneous-data",
                "skipped 1 byte between or after segments".to_owned()
            )]
        );
        assert_eq!(
            warnings_of(&tiny_grey(&[0xAA, 0xBB, 0xCC])),
            [(
                "jpeg.extraneous-data",
                "skipped 3 bytes between or after segments".to_owned()
            )]
        );
        // The same bytes before a segment are counted as well, and added to those inside the data.
        let mut bytes = tiny_grey(&[0xAA]);
        bytes.splice(2..2, [0x11, 0x22]);
        assert_eq!(
            warnings_of(&bytes),
            [(
                "jpeg.extraneous-data",
                "skipped 3 bytes between or after segments".to_owned()
            )]
        );
    }

    #[test]
    fn restart_markers_outside_the_data_are_counted_and_ignored() {
        let one = warnings_of(&tiny_grey(&[0xFF, 0xD7]));
        assert_eq!(
            one,
            [(
                "jpeg.stray-marker",
                "ignored 1 restart or TEM marker outside entropy-coded data".to_owned()
            )]
        );
        let two = warnings_of(&tiny_grey(&[0xFF, 0xD0, 0xFF, 0x01]));
        assert_eq!(
            two,
            [(
                "jpeg.stray-marker",
                "ignored 2 restart or TEM markers outside entropy-coded data".to_owned()
            )]
        );
    }

    #[test]
    fn the_end_of_the_image_is_where_its_marker_ends() {
        // Nothing after the marker: no warning. One byte after it is data that follows it.
        let mut bytes = tiny_grey(&[]);
        assert!(warnings_of(&bytes).is_empty());
        bytes.push(0x00);
        assert_eq!(
            warnings_of(&bytes),
            [(
                "jpeg.trailing-data",
                "the end-of-image marker is followed by 1 byte".to_owned()
            )]
        );
        bytes.extend([1, 2]);
        assert_eq!(
            warnings_of(&bytes),
            [(
                "jpeg.trailing-data",
                "the end-of-image marker is followed by 3 bytes".to_owned()
            )]
        );
        // No marker at all: every block was decoded, and the file says so.
        let mut cut = tiny_grey(&[]);
        cut.truncate(cut.len() - 2);
        assert_eq!(
            warnings_of(&cut).iter().map(|w| w.0).collect::<Vec<_>>(),
            ["jpeg.missing-eoi"]
        );
    }

    #[test]
    fn the_extension_and_the_frame_of_jpeg_ls_are_refused_as_such() {
        for marker in [0xF7_u8, 0xF8] {
            let mut bytes = vec![0xFF, 0xD8];
            bytes.extend(seg(marker, &[0; 4]));
            let (result, _) = run(&bytes);
            let e = result.expect_err("JPEG-LS");
            assert_eq!(e.code(), codes::UNSUPPORTED_FEATURE, "0xFF{marker:02X}");
        }
    }

    #[test]
    fn a_frame_with_no_width_is_corrupt_whatever_its_height() {
        // Height 0 alone is a DNL image, which is not decoded; width 0 is corrupt even then.
        for (width, height, code) in [
            (0_u16, 8_u16, codes::CORRUPT),
            (0, 0, codes::CORRUPT),
            (8, 0, codes::UNSUPPORTED_FEATURE),
        ] {
            let mut bytes = tiny_header(0xC0, width, height, &[(1, 0x11)]);
            bytes.extend(tiny_scan(&[1], 0, 63, 0));
            bytes.push(0x3F);
            bytes.extend([0xFF, 0xD9]);
            let (result, _) = run(&bytes);
            assert_eq!(
                result.expect_err("no image").code(),
                code,
                "{width} x {height}"
            );
        }
    }

    /// A frame of three components for the tests of scan headers.
    fn frame_of_three(progressive: bool) -> Frame {
        let comp = |id: u8| Comp {
            id,
            h: 1,
            v: 1,
            table: 0,
            width: 8,
            height: 8,
            blocks_w: 1,
            blocks_h: 1,
            method: Method::Full,
        };
        Frame {
            progressive,
            width: 8,
            height: 8,
            comps: vec![comp(1), comp(2), comp(3)],
            mcus_x: 1,
            mcus_y: 1,
        }
    }

    /// What a scan header is read as: `(ss, se, ah, al)`.
    type Parameters = (usize, usize, u32, u32);

    /// The scan header of `ids` with the parameters `(ss, se, ah, al)`: its parse and the warnings.
    fn scan_header(
        progressive: bool,
        ids: &[u8],
        (ss, se, ah, al): (u8, u8, u8, u8),
    ) -> (Result<Parameters>, Vec<&'static str>) {
        let mut payload = vec![ids.len() as u8];
        for &id in ids {
            payload.extend([id, 0x00]);
        }
        payload.extend([ss, se, (ah << 4) | al]);
        let mut state = State::new(&[]);
        let result = state
            .read_scan_header(&frame_of_three(progressive), &payload)
            .map(|h| (h.ss, h.se, h.ah, h.al));
        (result, state.warnings.iter().map(|w| w.code).collect())
    }

    #[test]
    fn the_parameters_of_a_progressive_scan_are_those_of_annex_g() {
        let one = &[1_u8][..];
        let ok = |p| scan_header(true, one, p).0.is_ok();
        // DC scans: only coefficient 0.
        assert!(ok((0, 0, 0, 0)));
        assert!(ok((0, 0, 0, 1)));
        assert!(ok((0, 0, 1, 0)));
        assert!(!ok((0, 1, 0, 0)), "a DC scan ends at 0");
        assert!(!ok((0, 63, 0, 0)));
        // AC scans: a band of one coefficient or more, inside the block.
        assert!(ok((1, 1, 0, 0)), "one coefficient is a band");
        assert!(ok((63, 63, 0, 0)));
        assert!(ok((1, 63, 0, 0)));
        assert!(!ok((5, 3, 0, 0)), "the band ends before it starts");
        assert!(!ok((1, 64, 0, 0)), "past the block");
        // An AC scan holds a single component; a DC scan may hold several.
        assert!(scan_header(true, &[1, 2], (1, 5, 0, 0)).0.is_err());
        assert!(scan_header(true, &[1, 2, 3], (1, 5, 0, 0)).0.is_err());
        assert!(scan_header(true, &[1, 2], (0, 0, 0, 0)).0.is_ok());
        assert!(scan_header(true, &[1, 2, 3], (0, 0, 0, 0)).0.is_ok());
        // Successive approximation: a refinement follows the bit above it, and no bit is above 13.
        assert!(ok((1, 5, 2, 1)));
        assert!(!ok((1, 5, 3, 1)), "two bits at once");
        assert!(!ok((1, 5, 1, 1)), "the same bit twice");
        assert!(!ok((1, 5, 1, 3)), "a bit above the last");
        assert!(ok((0, 0, 0, 13)));
        assert!(!ok((0, 0, 0, 14)));
        assert!(ok((1, 5, 14, 13)));
        // A scan is a header of a count, that many components, and three bytes.
        assert!(
            scan_header(true, &[1, 1], (0, 0, 0, 0)).0.is_err(),
            "a component twice"
        );
        assert!(
            scan_header(true, &[9], (0, 0, 0, 0)).0.is_err(),
            "a component that is not in the frame"
        );
    }

    #[test]
    fn a_sequential_scan_is_the_full_scan_and_says_so_when_it_declares_anything_else() {
        let ids = &[1_u8, 2, 3][..];
        let (result, warnings) = scan_header(false, ids, (0, 63, 0, 0));
        assert_eq!(result.expect("parses"), (0, 63, 0, 0));
        assert!(warnings.is_empty());
        for declared in [
            (1, 63, 0, 0),
            (0, 5, 0, 0),
            (0, 63, 1, 0),
            (0, 63, 0, 1),
            (0, 63, 1, 1),
            (5, 6, 7, 8),
        ] {
            let (result, warnings) = scan_header(false, ids, declared);
            assert_eq!(
                result.expect("parses"),
                (0, 63, 0, 0),
                "{declared:?} is read as the full scan"
            );
            assert_eq!(
                warnings,
                ["jpeg.sequential-scan-parameters"],
                "{declared:?}"
            );
        }
    }

    /// A header for a scan of the first of one component, `(ss, se, ah, al)`, as `note_progress` takes it.
    fn progress_header(ss: usize, se: usize, ah: u32, al: u32) -> ScanHeader {
        ScanHeader {
            comps: vec![0],
            dc_selector: vec![0],
            ac_selector: vec![0],
            ss,
            se,
            ah,
            al,
        }
    }

    /// Whether the scans in this order are found out of order, and the lowest bit carried to for each coefficient.
    fn progression_of(scans: &[(usize, usize, u32, u32)]) -> (bool, i8, i8) {
        let mut state = State::new(&[]);
        state.coef_bits = vec![[-1; 64]];
        for &(ss, se, ah, al) in scans {
            state.note_progress(&progress_header(ss, se, ah, al));
        }
        let bogus = state
            .warnings
            .iter()
            .any(|w| w.code == "jpeg.bogus-progression");
        (bogus, state.coef_bits[0][0], state.coef_bits[0][63])
    }

    #[test]
    fn a_progression_is_in_order_when_each_scan_continues_from_the_bit_before() {
        // libjpeg's own order: the DC at bit 1, a band at 2, the rest, the refinements down to bit 0.
        let script = [
            (0, 0, 0, 1),
            (1, 5, 0, 2),
            (6, 63, 0, 2),
            (1, 63, 2, 1),
            (0, 0, 1, 0),
            (1, 63, 1, 0),
        ];
        assert_eq!(progression_of(&script), (false, 0, 0));
        // The AC before the DC; a refinement of what was never seen; a refinement from the wrong bit.
        assert!(progression_of(&[(1, 5, 0, 0)]).0);
        assert!(progression_of(&[(0, 0, 1, 0)]).0);
        assert!(progression_of(&[(0, 0, 0, 1), (0, 0, 2, 1)]).0);
        // A first scan again is only in order at the lowest bit, where there is nothing above to refine.
        assert!(!progression_of(&[(0, 0, 0, 0), (0, 0, 0, 0)]).0);
        assert!(progression_of(&[(0, 0, 0, 1), (0, 0, 0, 0)]).0);
        // A refinement after the coefficient was carried to the last bit has no bit to refine.
        assert!(progression_of(&[(0, 0, 0, 0), (1, 63, 0, 0), (1, 63, 1, 0)]).0);
        // What the scans carried: nothing of the last coefficient is -1.
        assert_eq!(progression_of(&[(0, 0, 0, 3)]), (false, 3, -1));
        assert_eq!(
            progression_of(&[(0, 0, 0, 3), (1, 63, 0, 2)]),
            (false, 3, 2)
        );
    }

    #[test]
    fn a_progression_that_misses_the_last_coefficient_is_incomplete() {
        let warns = |bytes: &[u8]| {
            warnings_of(bytes)
                .iter()
                .any(|w| w.0 == "jpeg.incomplete-progression")
        };
        assert!(!warns(&tiny_progressive(63)));
        assert!(warns(&tiny_progressive(62)), "coefficient 63 never arrives");
        assert!(warns(&tiny_progressive(1)));
    }

    #[test]
    fn the_memory_of_a_progressive_file_is_the_coefficients_then_the_planes_then_the_pixels() {
        // 4:2:0 of 16 x 16: six blocks of coefficients (128 bytes each), planes of 256 + 64 + 64, the
        // pixels (768), and a row of each component to upsample into (3 x 16).
        let (result, budget) = run(&tiny_progressive(63));
        result.expect("decodes");
        // The coefficients are released as each plane is made. The most is at the end: the planes, the
        // pixels and the rows: 384 + 768 + 48. The coefficients with the first plane come to 768 + 256.
        assert_eq!(budget.peak_memory(), 384 + 768 + 48);
    }

    #[test]
    fn a_tight_limit_on_memory_is_met_exactly() {
        let bytes = tiny_progressive(63);
        let at = |max_memory| {
            let limits = crate::limits::Limits {
                max_memory,
                ..crate::limits::Limits::default()
            };
            run_with(&bytes, &limits).0
        };
        at(384 + 768 + 48).expect("exactly what it needs");
        assert_eq!(
            at(384 + 768 + 47).expect_err("a byte less").code(),
            codes::LIMIT_MEMORY
        );
    }

    #[test]
    fn the_output_is_judged_against_the_ratio_at_three_bytes_a_pixel() {
        // An 8 x 8 image is 64 pixels, which are 192 bytes by the count of three to a pixel. With a
        // ratio of 0 everything over the free allowance is a bomb.
        let bytes = tiny_grey(&[]);
        let limits = |ratio_free_bytes| crate::limits::Limits {
            max_ratio: 0,
            ratio_free_bytes,
            ..crate::limits::Limits::default()
        };
        run_with(&bytes, &limits(192))
            .0
            .expect("192 bytes are within the allowance");
        let e = run_with(&bytes, &limits(191)).0.expect_err("one byte over");
        assert_eq!(e.code(), codes::LIMIT_RATIO);
    }

    #[test]
    fn segments_are_bounded_by_their_length() {
        let data = [0xFF, 0xDD, 0x00, 0x04, 0x00, 0x08, 0xFF];
        let (payload, next) = segment(&data, 1).expect("fits");
        assert_eq!(payload, &[0x00, 0x08]);
        assert_eq!(next, 6);
        assert_eq!(
            segment(&data[..5], 1).expect_err("cut short").code(),
            codes::TRUNCATED
        );
        assert_eq!(
            segment(&[0xFF, 0xDD, 0x00, 0x01], 1)
                .expect_err("below 2")
                .code(),
            codes::CORRUPT
        );
        assert_eq!(
            segment(&[0xFF, 0xDD, 0x00], 1)
                .expect_err("no length")
                .code(),
            codes::TRUNCATED
        );
    }
}
