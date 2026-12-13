//! The container of a TIFF file: the header, the chain of directories, and the tags of one directory.
//!
//! Nothing here allocates in proportion to what the file claims. A directory is read in place: an
//! array tag is kept as a position, a count and a type ([`Values`]) and its elements are fetched one
//! at a time, after the position and the length have been checked against the file.

use std::collections::BTreeSet;

use wanjiru_types::{Result, WnjError};

use super::{corrupt, truncated, unsupported};
use crate::decoded::Warning;
use crate::limits::Budget;

const TAG_WIDTH: u16 = 256;
const TAG_HEIGHT: u16 = 257;
const TAG_BITS: u16 = 258;
const TAG_COMPRESSION: u16 = 259;
const TAG_PHOTOMETRIC: u16 = 262;
const TAG_FILL_ORDER: u16 = 266;
const TAG_STRIP_OFFSETS: u16 = 273;
const TAG_ORIENTATION: u16 = 274;
const TAG_SAMPLES: u16 = 277;
const TAG_ROWS_PER_STRIP: u16 = 278;
const TAG_STRIP_COUNTS: u16 = 279;
const TAG_X_RESOLUTION: u16 = 282;
const TAG_Y_RESOLUTION: u16 = 283;
const TAG_PLANAR: u16 = 284;
const TAG_T4_OPTIONS: u16 = 292;
const TAG_T6_OPTIONS: u16 = 293;
const TAG_RESOLUTION_UNIT: u16 = 296;
const TAG_PREDICTOR: u16 = 317;
const TAG_COLOUR_MAP: u16 = 320;
const TAG_TILE_WIDTH: u16 = 322;
const TAG_TILE_HEIGHT: u16 = 323;
const TAG_TILE_OFFSETS: u16 = 324;
const TAG_TILE_COUNTS: u16 = 325;
const TAG_EXTRA_SAMPLES: u16 = 338;
const TAG_SAMPLE_FORMAT: u16 = 339;
const TAG_JPEG_TABLES: u16 = 347;
const TAG_ICC: u16 = 34675;

/// The tags that are read, in the order of their bits in the "seen" word: a tag that appears twice is
/// an error, because the file does not say which of the two it means.
const KNOWN: [u16; 27] = [
    TAG_WIDTH,
    TAG_HEIGHT,
    TAG_BITS,
    TAG_COMPRESSION,
    TAG_PHOTOMETRIC,
    TAG_FILL_ORDER,
    TAG_STRIP_OFFSETS,
    TAG_ORIENTATION,
    TAG_SAMPLES,
    TAG_ROWS_PER_STRIP,
    TAG_STRIP_COUNTS,
    TAG_X_RESOLUTION,
    TAG_Y_RESOLUTION,
    TAG_PLANAR,
    TAG_T4_OPTIONS,
    TAG_T6_OPTIONS,
    TAG_RESOLUTION_UNIT,
    TAG_PREDICTOR,
    TAG_COLOUR_MAP,
    TAG_TILE_WIDTH,
    TAG_TILE_HEIGHT,
    TAG_TILE_OFFSETS,
    TAG_TILE_COUNTS,
    TAG_EXTRA_SAMPLES,
    TAG_SAMPLE_FORMAT,
    TAG_JPEG_TABLES,
    TAG_ICC,
];

/// A tag's name for messages.
fn name(tag: u16) -> &'static str {
    match tag {
        TAG_WIDTH => "ImageWidth",
        TAG_HEIGHT => "ImageLength",
        TAG_BITS => "BitsPerSample",
        TAG_COMPRESSION => "Compression",
        TAG_PHOTOMETRIC => "PhotometricInterpretation",
        TAG_FILL_ORDER => "FillOrder",
        TAG_STRIP_OFFSETS => "StripOffsets",
        TAG_ORIENTATION => "Orientation",
        TAG_SAMPLES => "SamplesPerPixel",
        TAG_ROWS_PER_STRIP => "RowsPerStrip",
        TAG_STRIP_COUNTS => "StripByteCounts",
        TAG_X_RESOLUTION => "XResolution",
        TAG_Y_RESOLUTION => "YResolution",
        TAG_PLANAR => "PlanarConfiguration",
        TAG_T4_OPTIONS => "T4Options",
        TAG_T6_OPTIONS => "T6Options",
        TAG_RESOLUTION_UNIT => "ResolutionUnit",
        TAG_PREDICTOR => "Predictor",
        TAG_COLOUR_MAP => "ColorMap",
        TAG_TILE_WIDTH => "TileWidth",
        TAG_TILE_HEIGHT => "TileLength",
        TAG_TILE_OFFSETS => "TileOffsets",
        TAG_TILE_COUNTS => "TileByteCounts",
        TAG_EXTRA_SAMPLES => "ExtraSamples",
        TAG_SAMPLE_FORMAT => "SampleFormat",
        TAG_JPEG_TABLES => "JPEGTables",
        TAG_ICC => "the ICC profile",
        _ => "a tag",
    }
}

/// Bytes in one value of a data type; 0 for a type that is not known.
const fn type_size(kind: u16) -> u64 {
    match kind {
        1 | 2 | 6 | 7 => 1,
        3 | 8 => 2,
        4 | 9 | 11 | 13 => 4,
        5 | 10 | 12 => 8,
        _ => 0,
    }
}

const BYTE: u16 = 1;
const SHORT: u16 = 3;
const LONG: u16 = 4;
const RATIONAL: u16 = 5;
const UNDEFINED: u16 = 7;

/// Bytes of the file with the byte order its header names.
#[derive(Copy, Clone, Debug)]
pub(super) struct Reader<'a> {
    pub data: &'a [u8],
    pub big: bool,
}

impl<'a> Reader<'a> {
    pub fn u16(&self, at: usize) -> Option<u16> {
        let b = self.data.get(at..at.checked_add(2)?)?;
        Some(if self.big {
            u16::from_be_bytes([b[0], b[1]])
        } else {
            u16::from_le_bytes([b[0], b[1]])
        })
    }

    pub fn u32(&self, at: usize) -> Option<u32> {
        let b = self.data.get(at..at.checked_add(4)?)?;
        Some(if self.big {
            u32::from_be_bytes([b[0], b[1], b[2], b[3]])
        } else {
            u32::from_le_bytes([b[0], b[1], b[2], b[3]])
        })
    }

    pub fn bytes(&self, at: usize, len: usize) -> Option<&'a [u8]> {
        self.data.get(at..at.checked_add(len)?)
    }
}

/// Read the header: the byte order and the position of the first directory.
pub(super) fn header(bytes: &[u8]) -> Result<(Reader<'_>, usize)> {
    let Some(head) = bytes.get(..8) else {
        return Err(truncated("the file ends inside the header"));
    };
    let big = match &head[..2] {
        b"II" => false,
        b"MM" => true,
        _ => return Err(corrupt("the header names no byte order")),
    };
    let reader = Reader { data: bytes, big };
    match reader.u16(2) {
        Some(42) => {}
        Some(43) => return Err(unsupported("BigTIFF is not decoded")),
        _ => return Err(corrupt("the header does not carry the number 42")),
    }
    let first = reader.u32(4).map_or(0, |v| v as usize);
    if first < 8 {
        return Err(corrupt("the first directory overlaps the header"));
    }
    Ok((reader, first))
}

/// The directories of a file, in order: each is one frame.
pub(super) struct Chain {
    /// Position of each directory that can be read.
    pub ifds: Vec<usize>,
    /// Why the chain ends where it does, when it is not at a zero link.
    pub broken: Option<WnjError>,
}

/// Follow the links from the first directory. A directory that cannot be read, a link that loops and
/// a link that points outside the file end the chain and are reported in `broken`; more directories
/// than the frame limit allows is an error.
pub(super) fn chain(r: &Reader<'_>, first: usize, budget: &mut Budget) -> Result<Chain> {
    let mut ifds: Vec<usize> = Vec::new();
    let mut seen: BTreeSet<usize> = BTreeSet::new();
    let mut broken = None;
    let mut at = first;
    loop {
        budget.tick()?;
        if !seen.insert(at) {
            broken = Some(corrupt("the directory links lead back to one already read"));
            break;
        }
        if at < 8 {
            broken = Some(corrupt("a directory link points into the header"));
            break;
        }
        let Some(count) = r.u16(at).map(usize::from) else {
            broken = Some(truncated("the file ends before a directory"));
            break;
        };
        let Some(next) = r.u32(at + 2 + 12 * count) else {
            broken = Some(truncated("the file ends inside a directory"));
            break;
        };
        if count == 0 {
            broken = Some(corrupt("a directory without entries"));
            break;
        }
        budget.structure(1)?;
        ifds.push(at);
        budget.check_frames(ifds.len() as u64)?;
        if next == 0 {
            break;
        }
        at = next as usize;
    }
    Ok(Chain { ifds, broken })
}

/// One directory entry.
#[derive(Copy, Clone, Debug)]
struct Entry {
    tag: u16,
    kind: u16,
    count: u32,
    /// Where the value starts: inside the entry for values of at most four bytes, else the offset.
    at: usize,
}

/// An array of whole numbers in the file, read element by element.
#[derive(Copy, Clone, Debug)]
pub(super) struct Values {
    at: usize,
    count: u32,
    kind: u16,
}

impl Values {
    /// No values at all: for tests that need a plan and no file.
    #[cfg(test)]
    pub(super) const fn none() -> Self {
        Self {
            at: 0,
            count: 0,
            kind: SHORT,
        }
    }

    pub const fn len(&self) -> u32 {
        self.count
    }

    /// Element `i`; `None` past the end.
    pub fn get(&self, r: &Reader<'_>, i: u32) -> Option<u32> {
        if i >= self.count {
            return None;
        }
        let i = i as usize;
        // `values` lets only SHORT and LONG arrays through.
        match self.kind {
            SHORT => r.u16(self.at + 2 * i).map(u32::from),
            LONG => r.u32(self.at + 4 * i),
            _ => None,
        }
    }
}

/// What one directory said, of the tags that are read.
#[derive(Default)]
pub(super) struct Tags<'a> {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub bits: Option<Values>,
    pub compression: Option<u32>,
    pub photometric: Option<u32>,
    pub fill_order: Option<u32>,
    pub samples: Option<u32>,
    pub rows_per_strip: Option<u32>,
    pub strip_offsets: Option<Values>,
    pub strip_counts: Option<Values>,
    pub planar: Option<u32>,
    pub predictor: Option<u32>,
    pub tile_width: Option<u32>,
    pub tile_height: Option<u32>,
    pub tile_offsets: Option<Values>,
    pub tile_counts: Option<Values>,
    pub extra: Option<Values>,
    pub sample_format: Option<Values>,
    pub colour_map: Option<Values>,
    pub t4_options: Option<u32>,
    pub t6_options: Option<u32>,
    pub jpeg_tables: Option<&'a [u8]>,
    pub orientation: Option<u32>,
    pub resolution: Option<(f64, f64)>,
    pub resolution_unit: Option<u32>,
    pub icc: Option<&'a [u8]>,
    pub warnings: Vec<Warning>,
}

/// The value of an entry that holds one BYTE, SHORT or LONG.
fn int(r: &Reader<'_>, e: &Entry) -> Result<u32> {
    let value = if e.count == 1 {
        match e.kind {
            BYTE => r.data.get(e.at).map(|&b| u32::from(b)),
            SHORT => r.u16(e.at).map(u32::from),
            LONG => r.u32(e.at),
            _ => None,
        }
    } else {
        None
    };
    value.ok_or_else(|| {
        corrupt(format!(
            "{} is not a single whole number (type {}, count {})",
            name(e.tag),
            e.kind,
            e.count
        ))
    })
}

/// The values of an entry whose type is one of `kinds`, checked to lie inside the file.
fn values(r: &Reader<'_>, e: &Entry, kinds: &[u16]) -> Result<Values> {
    if !kinds.contains(&e.kind) {
        return Err(corrupt(format!(
            "{} has the data type {}, which it may not have",
            name(e.tag),
            e.kind
        )));
    }
    let end = (e.at as u64).saturating_add(u64::from(e.count) * type_size(e.kind));
    if end > r.data.len() as u64 {
        return Err(truncated(format!(
            "the values of {} lie outside the file",
            name(e.tag)
        )));
    }
    Ok(Values {
        at: e.at,
        count: e.count,
        kind: e.kind,
    })
}

/// The bytes of an entry of type BYTE or UNDEFINED, checked to lie inside the file.
fn byte_string<'a>(r: &Reader<'a>, e: &Entry) -> Result<&'a [u8]> {
    if !matches!(e.kind, BYTE | UNDEFINED) {
        return Err(corrupt(format!(
            "{} has the data type {}, which it may not have",
            name(e.tag),
            e.kind
        )));
    }
    r.bytes(e.at, e.count as usize)
        .ok_or_else(|| truncated(format!("the bytes of {} lie outside the file", name(e.tag))))
}

/// The value of an entry that holds one RATIONAL, as a number.
fn rational(r: &Reader<'_>, e: &Entry) -> Result<f64> {
    let parts = if e.kind == RATIONAL && e.count == 1 {
        r.u32(e.at).zip(r.u32(e.at + 4))
    } else {
        None
    };
    match parts {
        Some((n, d)) if d != 0 => Ok(f64::from(n) / f64::from(d)),
        _ => Err(corrupt(format!("{} is not a usable fraction", name(e.tag)))),
    }
}

/// Read the tags of the directory at `at`. The caller has seen, in [`chain`], that all its entries lie
/// inside the file.
pub(super) fn read_tags<'a>(r: &Reader<'a>, at: usize, budget: &mut Budget) -> Result<Tags<'a>> {
    let count = r.u16(at).map_or(0, usize::from);
    budget.structure(count as u64)?;
    let mut tags = Tags::default();
    let mut seen: u32 = 0;
    let mut x_res: Option<f64> = None;
    let mut y_res: Option<f64> = None;
    for i in 0..count {
        if i % 256 == 0 {
            budget.tick()?;
        }
        let pos = at + 2 + 12 * i;
        let (Some(tag), Some(kind), Some(n)) = (r.u16(pos), r.u16(pos + 2), r.u32(pos + 4)) else {
            return Err(truncated("the file ends inside a directory"));
        };
        let Some(index) = KNOWN.iter().position(|&t| t == tag) else {
            continue;
        };
        if seen & (1 << index) != 0 {
            return Err(corrupt(format!(
                "{} appears twice in one directory",
                name(tag)
            )));
        }
        seen |= 1 << index;
        let total = u64::from(n) * type_size(kind);
        let value_at = if total <= 4 {
            pos + 8
        } else {
            r.u32(pos + 8).map_or(usize::MAX, |v| v as usize)
        };
        let e = Entry {
            tag,
            kind,
            count: n,
            at: value_at,
        };
        match tag {
            TAG_WIDTH => tags.width = Some(int(r, &e)?),
            TAG_HEIGHT => tags.height = Some(int(r, &e)?),
            TAG_BITS => tags.bits = Some(values(r, &e, &[SHORT])?),
            TAG_COMPRESSION => tags.compression = Some(int(r, &e)?),
            TAG_PHOTOMETRIC => tags.photometric = Some(int(r, &e)?),
            TAG_FILL_ORDER => tags.fill_order = Some(int(r, &e)?),
            TAG_STRIP_OFFSETS => tags.strip_offsets = Some(values(r, &e, &[SHORT, LONG])?),
            TAG_SAMPLES => tags.samples = Some(int(r, &e)?),
            TAG_ROWS_PER_STRIP => tags.rows_per_strip = Some(int(r, &e)?),
            TAG_STRIP_COUNTS => tags.strip_counts = Some(values(r, &e, &[SHORT, LONG])?),
            TAG_PLANAR => tags.planar = Some(int(r, &e)?),
            TAG_T4_OPTIONS => tags.t4_options = Some(int(r, &e)?),
            TAG_T6_OPTIONS => tags.t6_options = Some(int(r, &e)?),
            TAG_PREDICTOR => tags.predictor = Some(int(r, &e)?),
            TAG_COLOUR_MAP => tags.colour_map = Some(values(r, &e, &[SHORT])?),
            TAG_TILE_WIDTH => tags.tile_width = Some(int(r, &e)?),
            TAG_TILE_HEIGHT => tags.tile_height = Some(int(r, &e)?),
            TAG_TILE_OFFSETS => tags.tile_offsets = Some(values(r, &e, &[SHORT, LONG])?),
            TAG_TILE_COUNTS => tags.tile_counts = Some(values(r, &e, &[SHORT, LONG])?),
            TAG_EXTRA_SAMPLES => tags.extra = Some(values(r, &e, &[SHORT])?),
            TAG_SAMPLE_FORMAT => tags.sample_format = Some(values(r, &e, &[SHORT])?),
            TAG_JPEG_TABLES => tags.jpeg_tables = Some(byte_string(r, &e)?),
            // What follows describes the page, not how to read it: trouble with it costs a warning,
            // never the pixels.
            TAG_ORIENTATION => match int(r, &e) {
                Ok(v) => tags.orientation = Some(v),
                Err(error) => note(&mut tags.warnings, &e, &error),
            },
            TAG_RESOLUTION_UNIT => match int(r, &e) {
                Ok(v) => tags.resolution_unit = Some(v),
                Err(error) => note(&mut tags.warnings, &e, &error),
            },
            TAG_X_RESOLUTION => match rational(r, &e) {
                Ok(v) => x_res = Some(v),
                Err(error) => note(&mut tags.warnings, &e, &error),
            },
            TAG_Y_RESOLUTION => match rational(r, &e) {
                Ok(v) => y_res = Some(v),
                Err(error) => note(&mut tags.warnings, &e, &error),
            },
            TAG_ICC => match byte_string(r, &e) {
                Ok(v) => tags.icc = Some(v),
                Err(error) => note(&mut tags.warnings, &e, &error),
            },
            _ => {}
        }
    }
    if let (Some(x), Some(y)) = (x_res, y_res) {
        tags.resolution = Some((x, y));
    }
    Ok(tags)
}

/// Note that a metadata tag could not be read, once.
fn note(warnings: &mut Vec<Warning>, e: &Entry, error: &WnjError) {
    if !warnings.iter().any(|w| w.code == "tiff.unreadable-tag") {
        warnings.push(Warning::new(
            "tiff.unreadable-tag",
            format!("{} was ignored: {}", name(e.tag), error.message()),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::limits::Limits;

    use std::time::Duration;

    /// A little-endian file with the given entries `(tag, type, count, value)`; a value of up to four
    /// bytes goes in the entry, a longer one after the directory.
    pub(crate) fn file(entries: &[(u16, u16, u32, &[u8])], next: u32, big: bool) -> Vec<u8> {
        let p16 = |v: u16| {
            if big {
                v.to_be_bytes()
            } else {
                v.to_le_bytes()
            }
        };
        let p32 = |v: u32| {
            if big {
                v.to_be_bytes()
            } else {
                v.to_le_bytes()
            }
        };
        let mut out = Vec::new();
        out.extend_from_slice(if big { b"MM\0*" } else { b"II*\0" });
        out.extend_from_slice(&p32(8));
        out.extend_from_slice(&p16(u16::try_from(entries.len()).expect("few")));
        let heap = 8 + 2 + entries.len() * 12 + 4;
        let mut tail: Vec<u8> = Vec::new();
        for &(tag, kind, count, value) in entries {
            out.extend_from_slice(&p16(tag));
            out.extend_from_slice(&p16(kind));
            out.extend_from_slice(&p32(count));
            if value.len() <= 4 {
                let mut v = value.to_vec();
                v.resize(4, 0);
                out.extend_from_slice(&v);
            } else {
                out.extend_from_slice(&p32(u32::try_from(heap + tail.len()).expect("small")));
                tail.extend_from_slice(value);
            }
        }
        out.extend_from_slice(&p32(next));
        out.extend_from_slice(&tail);
        out
    }

    fn budget(len: usize) -> Budget {
        Budget::new(&Limits::small(), len)
    }

    fn short(v: u16) -> Vec<u8> {
        v.to_le_bytes().to_vec()
    }

    fn shorts(values: &[u16]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    fn long(v: u32) -> Vec<u8> {
        v.to_le_bytes().to_vec()
    }

    fn longs(values: &[u32]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    fn fraction(n: u32, d: u32) -> Vec<u8> {
        let mut v = long(n);
        v.extend_from_slice(&long(d));
        v
    }

    /// A budget whose deadline has passed.
    fn late(len: usize) -> Budget {
        let limits = Limits {
            deadline: Some(Duration::ZERO),
            ..Limits::small()
        };
        let budget = Budget::new(&limits, len);
        std::thread::sleep(Duration::from_millis(2));
        budget
    }

    /// A little-endian file whose directories are `(position, link)`: each has one entry (`ImageWidth`, 1)
    /// and takes 18 bytes. `first` is what the header says.
    fn with_directories(first: u32, directories: &[(usize, u32)]) -> Vec<u8> {
        let mut data = b"II*\0".to_vec();
        data.extend_from_slice(&long(first));
        for &(at, link) in directories {
            if data.len() < at + 18 {
                data.resize(at + 18, 0);
            }
            data[at..at + 2].copy_from_slice(&1_u16.to_le_bytes());
            data[at + 2..at + 4].copy_from_slice(&TAG_WIDTH.to_le_bytes());
            data[at + 4..at + 6].copy_from_slice(&SHORT.to_le_bytes());
            data[at + 6..at + 10].copy_from_slice(&long(1));
            data[at + 10..at + 12].copy_from_slice(&short(1));
            data[at + 14..at + 18].copy_from_slice(&long(link));
        }
        data
    }

    #[test]
    fn the_header_names_its_byte_order_and_its_first_directory() {
        let le = file(&[], 0, false);
        let (r, first) = header(&le).expect("header");
        assert!(!r.big);
        assert_eq!(first, 8);
        let be = file(&[], 0, true);
        assert!(header(&be).expect("header").0.big);
    }

    #[test]
    fn a_bad_header_is_refused_with_the_right_code() {
        let code = |bytes: &[u8]| header(bytes).err().map(|e| e.code().to_string());
        assert_eq!(code(b"II*\0\x08"), Some("WNJ-E2004".to_owned()));
        assert_eq!(code(b"IX*\0\x08\0\0\0"), Some("WNJ-E2005".to_owned()));
        assert_eq!(
            code(b"II\x2b\0\x08\0\0\0\x08\0\0\0"),
            Some("WNJ-E2003".to_owned())
        );
        assert_eq!(code(b"II\x2c\0\x08\0\0\0"), Some("WNJ-E2005".to_owned()));
        assert_eq!(code(b"II*\0\x07\0\0\0"), Some("WNJ-E2005".to_owned()));
        assert_eq!(code(b"II*\0\0\0\0\0"), Some("WNJ-E2005".to_owned()));
    }

    #[test]
    fn a_chain_of_directories_is_followed_and_a_loop_ends_it() {
        // A directory with one entry takes 18 bytes, so the second one starts at 8 + 18 = 26. The
        // first links to the second, which links back to the first.
        let mut data = file(&[(256, SHORT, 1, &short(1))], 26, false);
        let second = file(&[(257, SHORT, 1, &short(1))], 8, false);
        data.extend_from_slice(&second[8..]);
        assert_eq!(data.len(), 26 + 18);
        let (r, first) = header(&data).expect("header");
        let c = chain(&r, first, &mut budget(data.len())).expect("chain");
        assert_eq!(c.ifds, vec![8, 26]);
        let broken = c.broken.expect("a loop is reported");
        assert_eq!(broken.code().to_string(), "WNJ-E2005");
    }

    #[test]
    fn a_link_beyond_the_file_ends_the_chain_after_the_good_directories() {
        let data = file(&[(256, SHORT, 1, &short(1))], 9999, false);
        let (r, first) = header(&data).expect("header");
        let c = chain(&r, first, &mut budget(data.len())).expect("chain");
        assert_eq!(c.ifds, vec![8]);
        assert_eq!(c.broken.expect("reported").code().to_string(), "WNJ-E2004");
    }

    #[test]
    fn more_directories_than_the_frame_limit_is_an_error() {
        // 17 directories in a chain, against a limit of 16.
        let link = |k: u32| if k == 16 { 0 } else { 8 + 18 * (k + 1) };
        let mut data = file(&[(256, SHORT, 1, &short(1))], link(0), false);
        for k in 1..17_u32 {
            let d = file(&[(256, SHORT, 1, &short(1))], link(k), false);
            data.extend_from_slice(&d[8..]);
        }
        let (r, first) = header(&data).expect("header");
        let e = chain(&r, first, &mut budget(data.len()))
            .err()
            .expect("too many");
        assert_eq!(e.code().to_string(), "WNJ-E2008");
        // Sixteen are within the limit.
        let mut ok = data.clone();
        let cut = 8 + 18 * 15 + 14;
        ok[cut..cut + 4].copy_from_slice(&0_u32.to_le_bytes());
        let (r_ok, _) = header(&ok).expect("header");
        let c = chain(&r_ok, first, &mut budget(ok.len())).expect("sixteen are allowed");
        assert_eq!(c.ifds.len(), 16);
    }

    #[test]
    fn tags_are_read_in_either_byte_order() {
        for big in [false, true] {
            let p16 = |v: u16| {
                if big {
                    v.to_be_bytes()
                } else {
                    v.to_le_bytes()
                }
            };
            let p32 = |v: u32| {
                if big {
                    v.to_be_bytes()
                } else {
                    v.to_le_bytes()
                }
            };
            let data = file(
                &[
                    (256, SHORT, 1, &p16(640)),
                    (257, LONG, 1, &p32(480)),
                    (259, SHORT, 1, &p16(5)),
                    (274, SHORT, 1, &p16(6)),
                ],
                0,
                big,
            );
            let (r, first) = header(&data).expect("header");
            let t = read_tags(&r, first, &mut budget(data.len())).expect("tags");
            assert_eq!((t.width, t.height), (Some(640), Some(480)), "big={big}");
            assert_eq!((t.compression, t.orientation), (Some(5), Some(6)));
            assert!(t.warnings.is_empty());
        }
    }

    #[test]
    fn a_tag_that_appears_twice_is_corrupt() {
        let data = file(
            &[(256, SHORT, 1, &short(8)), (256, SHORT, 1, &short(9))],
            0,
            false,
        );
        let (r, first) = header(&data).expect("header");
        let e = read_tags(&r, first, &mut budget(data.len()))
            .err()
            .expect("twice");
        assert_eq!(e.code().to_string(), "WNJ-E2005");
    }

    #[test]
    fn a_whole_number_tag_must_hold_exactly_one_value_of_a_whole_number_type() {
        for (kind, count, value) in [
            (RATIONAL, 1_u32, vec![0_u8; 8]),
            (SHORT, 2, vec![1, 0, 2, 0]),
            (SHORT, 0, vec![]),
        ] {
            let data = file(&[(256, kind, count, &value)], 0, false);
            let (r, first) = header(&data).expect("header");
            let e = read_tags(&r, first, &mut budget(data.len()))
                .err()
                .expect("refused");
            assert_eq!(
                e.code().to_string(),
                "WNJ-E2005",
                "type {kind} count {count}"
            );
        }
    }

    #[test]
    fn an_array_that_lies_outside_the_file_is_truncated_data() {
        let mut data = file(&[(273, LONG, 100, &[0; 8])], 0, false);
        // Point the value far beyond the end.
        let pos = 8 + 2 + 8;
        data[pos..pos + 4].copy_from_slice(&0x00FF_FFFF_u32.to_le_bytes());
        let (r, first) = header(&data).expect("header");
        let e = read_tags(&r, first, &mut budget(data.len()))
            .err()
            .expect("outside");
        assert_eq!(e.code().to_string(), "WNJ-E2004");
    }

    #[test]
    fn values_are_fetched_one_at_a_time_from_the_file() {
        let mut array = Vec::new();
        for v in [10_u16, 20, 30] {
            array.extend_from_slice(&v.to_le_bytes());
        }
        let data = file(&[(258, SHORT, 3, &array)], 0, false);
        let (r, first) = header(&data).expect("header");
        let t = read_tags(&r, first, &mut budget(data.len())).expect("tags");
        let bits = t.bits.expect("bits");
        assert_eq!(bits.len(), 3);
        assert_eq!(
            [
                bits.get(&r, 0),
                bits.get(&r, 1),
                bits.get(&r, 2),
                bits.get(&r, 3)
            ],
            [Some(10), Some(20), Some(30), None]
        );
    }

    #[test]
    fn unreadable_metadata_is_a_warning_and_never_an_error() {
        let data = file(
            &[
                (256, SHORT, 1, &short(8)),
                (274, RATIONAL, 1, &[0; 8]), // an orientation that is a fraction
                (282, RATIONAL, 1, &[0; 8]), // a resolution with a zero denominator
            ],
            0,
            false,
        );
        let (r, first) = header(&data).expect("header");
        let t = read_tags(&r, first, &mut budget(data.len())).expect("tags");
        assert_eq!(t.width, Some(8));
        assert_eq!(t.orientation, None);
        assert_eq!(t.warnings.len(), 1, "one warning per code");
        assert_eq!(t.warnings[0].code, "tiff.unreadable-tag");
    }

    #[test]
    fn the_resolution_needs_both_axes() {
        let mut one = Vec::new();
        one.extend_from_slice(&300_u32.to_le_bytes());
        one.extend_from_slice(&1_u32.to_le_bytes());
        let data = file(&[(282, RATIONAL, 1, &one)], 0, false);
        let (r, first) = header(&data).expect("header");
        assert_eq!(
            read_tags(&r, first, &mut budget(data.len()))
                .expect("tags")
                .resolution,
            None
        );
        let data = file(
            &[(282, RATIONAL, 1, &one), (283, RATIONAL, 1, &one)],
            0,
            false,
        );
        let t = read_tags(&r_of(&data), first, &mut budget(data.len())).expect("tags");
        assert_eq!(t.resolution, Some((300.0, 300.0)));
    }

    fn r_of(data: &[u8]) -> Reader<'_> {
        header(data).expect("header").0
    }

    #[test]
    fn the_number_of_entries_is_counted_against_the_structure_limit() {
        let entries: Vec<(u16, u16, u32, &[u8])> = (0..40_u16)
            .map(|i| (1000 + i, SHORT, 1, &[1_u8, 0][..]))
            .collect();
        let data = file(&entries, 0, false);
        let (r, first) = header(&data).expect("header");
        let mut limits = Limits::small();
        limits.max_structure = 39;
        let mut b = Budget::new(&limits, data.len());
        let e = read_tags(&r, first, &mut b).err().expect("limit");
        assert_eq!(e.code().to_string(), "WNJ-E2010");
    }

    #[test]
    fn a_header_of_seven_bytes_is_cut_and_one_of_eight_is_whole() {
        let code = |bytes: &[u8]| header(bytes).err().map(|e| e.code().to_string());
        assert_eq!(code(b"II*\0\x08\0\0"), Some("WNJ-E2004".to_owned()));
        assert_eq!(code(b"MM\0*\0\0\0"), Some("WNJ-E2004".to_owned()));
        assert_eq!(code(b""), Some("WNJ-E2004".to_owned()));
        assert_eq!(code(b"II*\0\x08\0\0\0"), None);
        // The position of the first directory is the four bytes after the number.
        let (r, first) = header(b"MM\0*\0\0\x01\x02").expect("eight bytes");
        assert!(r.big);
        assert_eq!(first, 0x0102);
        let (r, first) = header(b"II*\0\x02\x01\0\0").expect("eight bytes");
        assert!(!r.big);
        assert_eq!(first, 0x0102);
    }

    #[test]
    fn a_link_may_lead_to_the_first_byte_after_the_header_and_not_into_it() {
        // The first directory is at 26 and links to one at 8.
        let data = with_directories(26, &[(26, 8), (8, 0)]);
        let (r, first) = header(&data).expect("header");
        let c = chain(&r, first, &mut budget(data.len())).expect("chain");
        assert_eq!(c.ifds, vec![26, 8]);
        assert!(c.broken.is_none());
        // A link into the header, from a directory that is whole.
        for link in [1_u32, 4, 7] {
            let data = with_directories(8, &[(8, link)]);
            let (r, first) = header(&data).expect("header");
            let c = chain(&r, first, &mut budget(data.len())).expect("chain");
            assert_eq!(c.ifds, vec![8]);
            let broken = c.broken.expect("a link into the header");
            assert_eq!(broken.code().to_string(), "WNJ-E2005");
            assert!(
                broken.message().contains("into the header"),
                "{}",
                broken.message()
            );
        }
    }

    #[test]
    fn a_directory_that_is_cut_or_empty_ends_the_chain_with_the_right_error() {
        let ends = |data: &[u8]| {
            let (r, first) = header(data).expect("header");
            let c = chain(&r, first, &mut budget(data.len())).expect("chain");
            let broken = c.broken.map(|e| e.code().to_string());
            (c.ifds, broken)
        };
        // The link after the last entry is cut.
        let whole = with_directories(8, &[(8, 0)]);
        assert_eq!(
            ends(&whole[..whole.len() - 1]),
            (vec![], Some("WNJ-E2004".to_owned()))
        );
        // Nothing where the first directory should be.
        assert_eq!(ends(&whole[..8]), (vec![], Some("WNJ-E2004".to_owned())));
        // A directory without entries, whole and cut.
        let mut empty = b"II*\0\x08\0\0\0\0\0".to_vec();
        assert_eq!(ends(&empty), (vec![], Some("WNJ-E2004".to_owned())));
        empty.extend_from_slice(&[0; 4]);
        assert_eq!(ends(&empty), (vec![], Some("WNJ-E2005".to_owned())));
    }

    #[test]
    fn each_directory_of_the_chain_is_counted_as_structure() {
        let data = with_directories(8, &[(8, 26), (26, 44), (44, 0)]);
        let (r, first) = header(&data).expect("header");
        let mut limits = Limits::small();
        limits.max_structure = 3;
        let c = chain(&r, first, &mut Budget::new(&limits, data.len())).expect("three");
        assert_eq!(c.ifds.len(), 3);
        limits.max_structure = 2;
        let e = chain(&r, first, &mut Budget::new(&limits, data.len()))
            .err()
            .expect("too many");
        assert_eq!(e.code().to_string(), "WNJ-E2010");
    }

    #[test]
    fn the_clock_is_read_for_each_directory_and_at_the_start_of_the_entries() {
        let data = with_directories(8, &[(8, 0)]);
        let (r, first) = header(&data).expect("header");
        let e = chain(&r, first, &mut late(data.len())).err().expect("late");
        assert_eq!(e.code().to_string(), "WNJ-E2011");
        let e = read_tags(&r, first, &mut late(data.len()))
            .err()
            .expect("late");
        assert_eq!(e.code().to_string(), "WNJ-E2011");
    }

    #[test]
    fn an_array_is_fetched_at_the_width_of_its_elements_and_not_past_its_end() {
        let mut data = file(
            &[
                (TAG_STRIP_OFFSETS, LONG, 3, &longs(&[7, 70_000, 9])),
                (TAG_BITS, SHORT, 3, &shorts(&[10, 20, 30])),
            ],
            0,
            false,
        );
        // Bytes after the arrays, which the element after the last must not be read from.
        data.extend_from_slice(&[0xEE; 16]);
        let (r, first) = header(&data).expect("header");
        let t = read_tags(&r, first, &mut budget(data.len())).expect("tags");
        let offsets = t.strip_offsets.expect("offsets");
        assert_eq!(offsets.len(), 3);
        assert_eq!(
            [0, 1, 2, 3, 4].map(|i| offsets.get(&r, i)),
            [Some(7), Some(70_000), Some(9), None, None]
        );
        let bits = t.bits.expect("bits");
        assert_eq!(bits.len(), 3);
        assert_eq!(
            [0, 1, 2, 3, 4].map(|i| bits.get(&r, i)),
            [Some(10), Some(20), Some(30), None, None]
        );
    }

    #[test]
    fn a_whole_number_is_read_at_its_own_width_from_the_entry() {
        for big in [false, true] {
            // The bytes after the number in its four-byte field are not part of it.
            let (short_field, byte_field, long_field) = if big {
                (
                    [0, 8, 0xAA, 0xBB],
                    [200, 0xAA, 0xBB, 0xCC],
                    0x0001_0203_u32.to_be_bytes(),
                )
            } else {
                (
                    [8, 0, 0xAA, 0xBB],
                    [200, 0xAA, 0xBB, 0xCC],
                    0x0001_0203_u32.to_le_bytes(),
                )
            };
            let data = file(
                &[
                    (TAG_WIDTH, SHORT, 1, &short_field),
                    (TAG_HEIGHT, BYTE, 1, &byte_field),
                    (TAG_COMPRESSION, LONG, 1, &long_field),
                ],
                0,
                big,
            );
            let (r, first) = header(&data).expect("header");
            let t = read_tags(&r, first, &mut budget(data.len())).expect("tags");
            assert_eq!(
                (t.width, t.height, t.compression),
                (Some(8), Some(200), Some(0x0001_0203)),
                "big={big}"
            );
        }
    }

    #[test]
    fn an_array_must_end_inside_the_file_and_may_end_with_it() {
        let data = file(&[(TAG_STRIP_OFFSETS, LONG, 2, &longs(&[1, 2]))], 0, false);
        let read = |bytes: &[u8]| {
            let (r, first) = header(bytes).expect("header");
            read_tags(&r, first, &mut budget(bytes.len())).map(|t| t.strip_offsets.is_some())
        };
        assert!(read(&data).expect("the array ends with the file"));
        let e = read(&data[..data.len() - 1]).expect_err("one byte short");
        assert_eq!(e.code().to_string(), "WNJ-E2004");
        let e = read(&data[..data.len() - 8]).expect_err("all of it short");
        assert_eq!(e.code().to_string(), "WNJ-E2004");
        // The same for bytes: JPEGTables of six bytes at the end of the file.
        let tables = file(
            &[(TAG_JPEG_TABLES, UNDEFINED, 6, &[1, 2, 3, 4, 5, 6])],
            0,
            false,
        );
        let (r, first) = header(&tables).expect("header");
        let t = read_tags(&r, first, &mut budget(tables.len())).expect("tags");
        assert_eq!(t.jpeg_tables, Some(&[1, 2, 3, 4, 5, 6][..]));
        let (r, first) = header(&tables[..tables.len() - 1]).expect("header");
        let e = read_tags(&r, first, &mut budget(tables.len() - 1))
            .err()
            .expect("one byte short");
        assert_eq!(e.code().to_string(), "WNJ-E2004");
    }

    #[test]
    fn bytes_are_read_where_the_entry_puts_them_and_only_as_bytes() {
        // Four bytes or fewer are in the entry; five or more are where it points.
        for len in 1..=8_u8 {
            let value: Vec<u8> = (1..=len).collect();
            for kind in [BYTE, UNDEFINED] {
                let data = file(
                    &[
                        (TAG_JPEG_TABLES, kind, u32::from(len), &value),
                        (TAG_ICC, kind, u32::from(len), &value),
                    ],
                    0,
                    false,
                );
                let (r, first) = header(&data).expect("header");
                let t = read_tags(&r, first, &mut budget(data.len())).expect("tags");
                assert_eq!(t.jpeg_tables, Some(&value[..]), "len {len} type {kind}");
                assert_eq!(t.icc, Some(&value[..]), "len {len} type {kind}");
            }
        }
        // A SHORT is not a byte string: an error for the tables, a warning for the profile.
        let data = file(&[(TAG_JPEG_TABLES, SHORT, 2, &[1, 0, 2, 0])], 0, false);
        let (r, first) = header(&data).expect("header");
        let e = read_tags(&r, first, &mut budget(data.len()))
            .err()
            .expect("a SHORT");
        assert_eq!(e.code().to_string(), "WNJ-E2005");
    }

    #[test]
    fn every_known_tag_lands_in_its_own_field() {
        let data = file(
            &[
                (TAG_WIDTH, LONG, 1, &long(11)),
                (TAG_HEIGHT, SHORT, 1, &short(12)),
                (TAG_BITS, SHORT, 3, &shorts(&[8, 8, 8])),
                (TAG_COMPRESSION, SHORT, 1, &short(8)),
                (TAG_PHOTOMETRIC, SHORT, 1, &short(3)),
                (TAG_FILL_ORDER, SHORT, 1, &short(2)),
                (TAG_STRIP_OFFSETS, LONG, 2, &longs(&[100, 200])),
                (TAG_ORIENTATION, SHORT, 1, &short(6)),
                (TAG_SAMPLES, SHORT, 1, &short(4)),
                (TAG_ROWS_PER_STRIP, SHORT, 1, &short(7)),
                (TAG_STRIP_COUNTS, SHORT, 2, &shorts(&[50, 60])),
                (TAG_X_RESOLUTION, RATIONAL, 1, &fraction(300, 1)),
                (TAG_Y_RESOLUTION, RATIONAL, 1, &fraction(150, 1)),
                (TAG_PLANAR, SHORT, 1, &short(13)),
                (TAG_T4_OPTIONS, LONG, 1, &long(21)),
                (TAG_T6_OPTIONS, LONG, 1, &long(22)),
                (TAG_RESOLUTION_UNIT, SHORT, 1, &short(9)),
                (TAG_PREDICTOR, SHORT, 1, &short(5)),
                (TAG_COLOUR_MAP, SHORT, 4, &shorts(&[1, 2, 3, 4])),
                (TAG_TILE_WIDTH, SHORT, 1, &short(16)),
                (TAG_TILE_HEIGHT, SHORT, 1, &short(32)),
                (TAG_TILE_OFFSETS, LONG, 1, &long(1000)),
                (TAG_TILE_COUNTS, SHORT, 1, &short(40)),
                (TAG_EXTRA_SAMPLES, SHORT, 1, &short(1)),
                (TAG_SAMPLE_FORMAT, SHORT, 3, &shorts(&[4, 4, 4])),
                (TAG_JPEG_TABLES, UNDEFINED, 6, &[1, 2, 3, 4, 5, 6]),
                (TAG_ICC, UNDEFINED, 5, &[9, 8, 7, 6, 5]),
            ],
            0,
            false,
        );
        let (r, first) = header(&data).expect("header");
        let t = read_tags(&r, first, &mut budget(data.len())).expect("tags");
        let all = |v: Option<Values>| {
            v.map(|v| {
                (0..v.len())
                    .map(|i| v.get(&r, i).expect("inside"))
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!((t.width, t.height), (Some(11), Some(12)));
        assert_eq!((t.compression, t.photometric), (Some(8), Some(3)));
        assert_eq!((t.fill_order, t.predictor), (Some(2), Some(5)));
        assert_eq!((t.samples, t.planar), (Some(4), Some(13)));
        assert_eq!((t.orientation, t.resolution_unit), (Some(6), Some(9)));
        assert_eq!((t.rows_per_strip, t.tile_height), (Some(7), Some(32)));
        assert_eq!(
            (t.tile_width, t.t4_options, t.t6_options),
            (Some(16), Some(21), Some(22))
        );
        assert_eq!(t.resolution, Some((300.0, 150.0)));
        assert_eq!(all(t.bits), Some(vec![8, 8, 8]));
        assert_eq!(all(t.strip_offsets), Some(vec![100, 200]));
        assert_eq!(all(t.strip_counts), Some(vec![50, 60]));
        assert_eq!(all(t.colour_map), Some(vec![1, 2, 3, 4]));
        assert_eq!(all(t.tile_offsets), Some(vec![1000]));
        assert_eq!(all(t.tile_counts), Some(vec![40]));
        assert_eq!(all(t.extra), Some(vec![1]));
        assert_eq!(all(t.sample_format), Some(vec![4, 4, 4]));
        assert_eq!(t.jpeg_tables, Some(&[1, 2, 3, 4, 5, 6][..]));
        assert_eq!(t.icc, Some(&[9, 8, 7, 6, 5][..]));
        assert!(t.warnings.is_empty());
    }

    #[test]
    fn an_array_tag_of_a_type_it_may_not_have_is_corrupt() {
        // LONG where only SHORT is allowed, SHORT or LONG where bytes are, a BYTE where SHORT or LONG are.
        let only_short = [
            TAG_BITS,
            TAG_COLOUR_MAP,
            TAG_EXTRA_SAMPLES,
            TAG_SAMPLE_FORMAT,
        ];
        for tag in only_short {
            let data = file(&[(tag, LONG, 1, &long(8))], 0, false);
            let (r, first) = header(&data).expect("header");
            let e = read_tags(&r, first, &mut budget(data.len()))
                .err()
                .expect("a LONG");
            assert_eq!(e.code().to_string(), "WNJ-E2005", "tag {tag}");
        }
        let short_or_long = [
            TAG_STRIP_OFFSETS,
            TAG_STRIP_COUNTS,
            TAG_TILE_OFFSETS,
            TAG_TILE_COUNTS,
        ];
        for tag in short_or_long {
            for kind in [SHORT, LONG] {
                let value = if kind == SHORT { short(3) } else { long(3) };
                let data = file(&[(tag, kind, 1, &value)], 0, false);
                let (r, first) = header(&data).expect("header");
                let t = read_tags(&r, first, &mut budget(data.len())).expect("tags");
                let v = [
                    t.strip_offsets,
                    t.strip_counts,
                    t.tile_offsets,
                    t.tile_counts,
                ]
                .into_iter()
                .flatten()
                .next()
                .expect("one array");
                assert_eq!(v.get(&r, 0), Some(3), "tag {tag} type {kind}");
            }
            let data = file(&[(tag, BYTE, 1, &[3])], 0, false);
            let (r, first) = header(&data).expect("header");
            let e = read_tags(&r, first, &mut budget(data.len()))
                .err()
                .expect("a BYTE");
            assert_eq!(e.code().to_string(), "WNJ-E2005", "tag {tag}");
        }
    }

    #[test]
    fn metadata_that_cannot_be_read_is_one_warning_whichever_tag_it_is() {
        // Each of these alone, in a directory that has a width after it (so that the four bytes after an
        // entry's own value are not zeros, as a reader that looks past the value would find).
        let cases: [(u16, u16, u32, Vec<u8>, &str); 8] = [
            (TAG_ORIENTATION, RATIONAL, 1, fraction(1, 1), "Orientation"),
            (
                TAG_RESOLUTION_UNIT,
                RATIONAL,
                1,
                fraction(1, 1),
                "ResolutionUnit",
            ),
            (TAG_X_RESOLUTION, RATIONAL, 1, fraction(1, 0), "XResolution"),
            (
                TAG_X_RESOLUTION,
                RATIONAL,
                2,
                [fraction(300, 1), fraction(1, 1)].concat(),
                "XResolution",
            ),
            (TAG_Y_RESOLUTION, LONG, 1, long(300), "YResolution"),
            (TAG_Y_RESOLUTION, SHORT, 2, shorts(&[300, 1]), "YResolution"),
            (TAG_Y_RESOLUTION, BYTE, 4, vec![3, 0, 1, 0], "YResolution"),
            (TAG_ICC, SHORT, 2, shorts(&[1, 2]), "the ICC profile"),
        ];
        for (tag, kind, count, value, name) in cases {
            let data = file(
                &[(tag, kind, count, &value), (TAG_WIDTH, SHORT, 1, &short(8))],
                0,
                false,
            );
            let (r, first) = header(&data).expect("header");
            let t = read_tags(&r, first, &mut budget(data.len())).expect("a warning, not an error");
            assert_eq!(t.width, Some(8));
            assert_eq!(t.warnings.len(), 1, "{name}");
            assert_eq!(t.warnings[0].code, "tiff.unreadable-tag");
            assert!(
                t.warnings[0]
                    .message
                    .starts_with(&format!("{name} was ignored")),
                "{}",
                t.warnings[0].message
            );
            assert_eq!(t.orientation, None);
            assert_eq!(t.resolution_unit, None);
            assert_eq!(t.resolution, None);
            assert_eq!(t.icc, None);
        }
    }

    #[test]
    fn the_resolution_is_the_x_axis_and_then_the_y_axis() {
        let data = file(
            &[
                (TAG_X_RESOLUTION, RATIONAL, 1, &fraction(300, 1)),
                (TAG_Y_RESOLUTION, RATIONAL, 1, &fraction(150, 2)),
            ],
            0,
            false,
        );
        let (r, first) = header(&data).expect("header");
        let t = read_tags(&r, first, &mut budget(data.len())).expect("tags");
        assert_eq!(t.resolution, Some((300.0, 75.0)));
        // Either axis alone is nothing.
        for (tag, other) in [(TAG_X_RESOLUTION, "x"), (TAG_Y_RESOLUTION, "y")] {
            let data = file(&[(tag, RATIONAL, 1, &fraction(300, 1))], 0, false);
            let (r, first) = header(&data).expect("header");
            let t = read_tags(&r, first, &mut budget(data.len())).expect("tags");
            assert_eq!(t.resolution, None, "only the {other} axis");
        }
        // A fraction is its numerator over its denominator, and may be zero.
        let data = file(
            &[
                (TAG_X_RESOLUTION, RATIONAL, 1, &fraction(0, 5)),
                (TAG_Y_RESOLUTION, RATIONAL, 1, &fraction(7, 2)),
            ],
            0,
            false,
        );
        let (r, first) = header(&data).expect("header");
        let t = read_tags(&r, first, &mut budget(data.len())).expect("tags");
        assert_eq!(t.resolution, Some((0.0, 3.5)));
    }

    #[test]
    fn a_fraction_that_cannot_be_used_is_corrupt_and_one_that_can_is_a_number() {
        // Three fractions after a header: 3/4 at 8, 1/0 at 16, 0/7 at 24.
        let data = [
            b"II*\0\x08\0\0\0".to_vec(),
            fraction(3, 4),
            fraction(1, 0),
            fraction(0, 7),
        ]
        .concat();
        let r = r_of(&data);
        let entry = |at: usize, kind: u16, count: u32| Entry {
            tag: TAG_X_RESOLUTION,
            kind,
            count,
            at,
        };
        assert_eq!(rational(&r, &entry(8, RATIONAL, 1)).ok(), Some(0.75));
        assert_eq!(rational(&r, &entry(24, RATIONAL, 1)).ok(), Some(0.0));
        let unusable = [
            entry(16, RATIONAL, 1),
            entry(8, LONG, 1),
            entry(8, SHORT, 1),
            entry(8, RATIONAL, 2),
            entry(8, RATIONAL, 0),
            entry(1000, RATIONAL, 1),
            entry(28, RATIONAL, 1),
        ];
        for bad in unusable {
            let e = rational(&r, &bad).expect_err("unusable");
            assert_eq!(e.code().to_string(), "WNJ-E2005", "{bad:?}");
        }
    }

    #[test]
    fn a_directory_that_is_cut_inside_an_entry_is_a_short_file() {
        // The caller of `read_tags` has seen that the directory is whole, but the function does not
        // rely on it. Entry 2 is at 22; its offset field is 30..34.
        let data = file(
            &[
                (TAG_WIDTH, SHORT, 1, &short(8)),
                (TAG_STRIP_OFFSETS, SHORT, 3, &shorts(&[1, 2, 3])),
            ],
            0,
            false,
        );
        let (r, first) = header(&data).expect("header");
        read_tags(&r, first, &mut budget(data.len())).expect("whole");
        for cut in [26, 29, 30, 32, 33] {
            let part = &data[..cut];
            let r = r_of(part);
            let e = read_tags(&r, first, &mut budget(cut)).err().expect("cut");
            assert_eq!(e.code().to_string(), "WNJ-E2004", "cut at {cut}");
        }
    }

    #[test]
    fn a_tag_that_is_not_known_is_skipped_and_the_ones_after_it_are_read() {
        let data = file(
            &[
                (1000, SHORT, 1, &short(5)),
                (TAG_WIDTH, SHORT, 1, &short(8)),
                (65_000, LONG, 3, &longs(&[1, 2, 3])),
                (TAG_ICC, UNDEFINED, 5, &[1, 2, 3, 4, 5]),
            ],
            0,
            false,
        );
        let (r, first) = header(&data).expect("header");
        let t = read_tags(&r, first, &mut budget(data.len())).expect("tags");
        assert_eq!(t.width, Some(8));
        assert_eq!(t.icc, Some(&[1, 2, 3, 4, 5][..]));
        // Unknown tags may repeat: nothing is said about what they mean.
        let data = file(
            &[(1000, SHORT, 1, &short(5)), (1000, SHORT, 1, &short(6))],
            0,
            false,
        );
        let (r, first) = header(&data).expect("header");
        read_tags(&r, first, &mut budget(data.len())).expect("tags");
    }
}
