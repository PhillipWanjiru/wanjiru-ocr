//! The few EXIF tags that matter to a page: orientation and resolution.
//!
//! EXIF is a TIFF structure. JPEG carries it in an `APP1` segment after `Exif\0\0`, PNG in an `eXIf`
//! chunk, WebP in an `EXIF` chunk. Only the first directory (IFD0) is read, and only for
//! `Orientation` (0x0112), `XResolution` (0x011A), `YResolution` (0x011B) and `ResolutionUnit` (0x0128).
//! Every offset and count is checked against the data; entries that do not fit are skipped; nothing
//! here allocates in proportion to what the data claims.

use wanjiru_imgproc::Orientation;
use wanjiru_types::Dpi;

/// Most directory entries looked at.
const MAX_ENTRIES: usize = 4096;

const TAG_ORIENTATION: u16 = 0x0112;
const TAG_X_RESOLUTION: u16 = 0x011A;
const TAG_Y_RESOLUTION: u16 = 0x011B;
const TAG_RESOLUTION_UNIT: u16 = 0x0128;

/// A resolution in pixels per inch, per axis.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Density {
    /// Horizontal resolution.
    pub x: Dpi,
    /// Vertical resolution.
    pub y: Dpi,
}

impl Density {
    /// From pixels per inch; `None` unless both are finite and positive.
    #[must_use]
    pub fn from_dpi(x: f64, y: f64) -> Option<Self> {
        Some(Self {
            x: Dpi::new(x)?,
            y: Dpi::new(y)?,
        })
    }

    /// From pixels per metre (PNG `pHYs`).
    #[must_use]
    pub fn from_pixels_per_metre(x: u32, y: u32) -> Option<Self> {
        Self::from_dpi(f64::from(x) * 0.0254, f64::from(y) * 0.0254)
    }

    /// From pixels per centimetre (JFIF, EXIF, TIFF).
    #[must_use]
    pub fn from_pixels_per_cm(x: f64, y: f64) -> Option<Self> {
        Self::from_dpi(x * 2.54, y * 2.54)
    }
}

/// What was found.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Exif {
    /// The orientation, if the tag is there and is 1..=8.
    pub orientation: Option<Orientation>,
    /// The orientation tag held a value outside 1..=8.
    pub orientation_invalid: bool,
    /// The resolution, if both axes and a unit are there and make sense.
    pub density: Option<Density>,
}

#[derive(Copy, Clone)]
struct Reader<'a> {
    data: &'a [u8],
    big: bool,
}

impl Reader<'_> {
    fn u16(&self, at: usize) -> Option<u16> {
        let b = self.data.get(at..at.checked_add(2)?)?;
        Some(if self.big {
            u16::from_be_bytes([b[0], b[1]])
        } else {
            u16::from_le_bytes([b[0], b[1]])
        })
    }

    fn u32(&self, at: usize) -> Option<u32> {
        let b = self.data.get(at..at.checked_add(4)?)?;
        Some(if self.big {
            u32::from_be_bytes([b[0], b[1], b[2], b[3]])
        } else {
            u32::from_le_bytes([b[0], b[1], b[2], b[3]])
        })
    }
}

/// One directory entry: its type, count and the position of its value.
struct Entry {
    tag: u16,
    kind: u16,
    count: u32,
    /// Where the value bytes are: inside the entry for values of at most four bytes, else the offset.
    value_at: usize,
}

/// Parse TIFF-structured EXIF data. `Err` says why it could not be read; the caller records a warning
/// and carries on without it.
pub fn parse(data: &[u8]) -> Result<Exif, &'static str> {
    let big = match data.get(..4) {
        Some(b"II*\0") => false,
        Some(b"MM\0*") => true,
        Some(_) => return Err("the EXIF data does not start with a TIFF header"),
        None => return Err("the EXIF data is shorter than a TIFF header"),
    };
    let r = Reader { data, big };
    let ifd = r.u32(4).ok_or("the EXIF header is cut short")? as usize;
    if ifd < 8 {
        return Err("the first EXIF directory overlaps the header");
    }
    let count = usize::from(
        r.u16(ifd)
            .ok_or("the first EXIF directory is outside the data")?,
    );
    if count > MAX_ENTRIES {
        return Err("the first EXIF directory has an implausible number of entries");
    }
    let mut orientation_value: Option<u32> = None;
    let mut x_res: Option<f64> = None;
    let mut y_res: Option<f64> = None;
    let mut unit: Option<u32> = None;
    for i in 0..count {
        let at = ifd + 2 + i * 12;
        let (Some(tag), Some(kind), Some(n)) = (r.u16(at), r.u16(at + 2), r.u32(at + 4)) else {
            break; // the entries that fit have been read
        };
        if at + 12 > data.len() {
            break;
        }
        let size = match kind {
            1 | 2 | 6 | 7 => 1,
            3 | 8 => 2,
            4 | 9 | 11 => 4,
            5 | 10 | 12 => 8,
            _ => 0,
        };
        let total = u64::from(n) * size;
        let value_at = if total <= 4 {
            at + 8
        } else {
            match r.u32(at + 8) {
                Some(offset) => offset as usize,
                None => break,
            }
        };
        let entry = Entry {
            tag,
            kind,
            count: n,
            value_at,
        };
        match entry.tag {
            TAG_ORIENTATION => orientation_value = integer(&r, &entry),
            TAG_RESOLUTION_UNIT => unit = integer(&r, &entry),
            TAG_X_RESOLUTION => x_res = rational(&r, &entry),
            TAG_Y_RESOLUTION => y_res = rational(&r, &entry),
            _ => {}
        }
    }
    let mut exif = Exif::default();
    if let Some(value) = orientation_value {
        match u16::try_from(value).ok().and_then(Orientation::from_exif) {
            Some(o) => exif.orientation = Some(o),
            None => exif.orientation_invalid = true,
        }
    }
    if let (Some(x), Some(y)) = (x_res, y_res) {
        // Unit 2 is inches (also the default when the tag is missing), 3 is centimetres, 1 is "none".
        exif.density = match unit.unwrap_or(2) {
            2 => Density::from_dpi(x, y),
            3 => Density::from_pixels_per_cm(x, y),
            _ => None,
        };
    }
    Ok(exif)
}

/// The first value of an entry of type BYTE, SHORT or LONG.
fn integer(r: &Reader<'_>, e: &Entry) -> Option<u32> {
    if e.count == 0 {
        return None;
    }
    match e.kind {
        1 => r.data.get(e.value_at).map(|&b| u32::from(b)),
        3 => r.u16(e.value_at).map(u32::from),
        4 => r.u32(e.value_at),
        _ => None,
    }
}

/// The first value of an entry of type RATIONAL, as a number; `None` for a zero denominator.
fn rational(r: &Reader<'_>, e: &Entry) -> Option<f64> {
    if e.count == 0 || e.kind != 5 {
        return None;
    }
    let numerator = r.u32(e.value_at)?;
    let denominator = r.u32(e.value_at.checked_add(4)?)?;
    (denominator != 0).then(|| f64::from(numerator) / f64::from(denominator))
}

#[cfg(test)]
#[allow(
    clippy::cast_possible_truncation,
    reason = "the test patterns wrap on purpose and the offsets are small"
)]
mod tests {
    use super::*;

    /// A little-endian EXIF block with the given IFD0 entries `(tag, type, count, value bytes)`; values
    /// longer than four bytes are placed after the directory.
    fn build(entries: &[(u16, u16, u32, Vec<u8>)], big: bool) -> Vec<u8> {
        let put16 = |v: u16| {
            if big {
                v.to_be_bytes()
            } else {
                v.to_le_bytes()
            }
        };
        let put32 = |v: u32| {
            if big {
                v.to_be_bytes()
            } else {
                v.to_le_bytes()
            }
        };
        let mut out = Vec::new();
        out.extend_from_slice(if big { b"MM\0*" } else { b"II*\0" });
        out.extend_from_slice(&put32(8));
        out.extend_from_slice(&put16(entries.len() as u16));
        let heap_start = 8 + 2 + entries.len() * 12 + 4;
        let mut heap: Vec<u8> = Vec::new();
        for (tag, kind, count, value) in entries {
            out.extend_from_slice(&put16(*tag));
            out.extend_from_slice(&put16(*kind));
            out.extend_from_slice(&put32(*count));
            if value.len() <= 4 {
                let mut v = value.clone();
                v.resize(4, 0);
                out.extend_from_slice(&v);
            } else {
                out.extend_from_slice(&put32((heap_start + heap.len()) as u32));
                heap.extend_from_slice(value);
            }
        }
        out.extend_from_slice(&put32(0));
        out.extend_from_slice(&heap);
        out
    }

    fn short(v: u16, big: bool) -> Vec<u8> {
        if big {
            v.to_be_bytes().to_vec()
        } else {
            v.to_le_bytes().to_vec()
        }
    }

    fn rational_bytes(num: u32, den: u32, big: bool) -> Vec<u8> {
        let mut v = Vec::new();
        for x in [num, den] {
            v.extend_from_slice(&if big {
                x.to_be_bytes()
            } else {
                x.to_le_bytes()
            });
        }
        v
    }

    #[test]
    fn orientation_is_read_in_both_byte_orders() {
        for big in [false, true] {
            for value in 1..=8_u16 {
                let data = build(&[(0x0112, 3, 1, short(value, big))], big);
                let exif = parse(&data).expect("valid");
                assert_eq!(
                    exif.orientation,
                    Orientation::from_exif(value),
                    "{big} {value}"
                );
                assert!(!exif.orientation_invalid);
            }
        }
    }

    #[test]
    fn an_orientation_outside_one_to_eight_is_flagged_not_used() {
        for value in [0_u16, 9, 255, 65535] {
            let data = build(&[(0x0112, 3, 1, short(value, false))], false);
            let exif = parse(&data).expect("valid");
            assert_eq!(exif.orientation, None);
            assert!(exif.orientation_invalid, "{value}");
        }
    }

    #[test]
    fn orientation_stored_as_a_byte_or_a_long_is_accepted() {
        let data = build(&[(0x0112, 1, 1, vec![6])], false);
        assert_eq!(
            parse(&data).expect("byte").orientation,
            Some(Orientation::Rotate90Clockwise)
        );
        let data = build(&[(0x0112, 4, 1, 8_u32.to_le_bytes().to_vec())], false);
        assert_eq!(
            parse(&data).expect("long").orientation,
            Some(Orientation::Rotate90CounterClockwise)
        );
        // A type that cannot hold an integer is ignored, not misread.
        let data = build(&[(0x0112, 2, 2, vec![b'6', 0])], false);
        assert_eq!(parse(&data).expect("ascii").orientation, None);
    }

    #[test]
    fn resolution_in_inches_and_centimetres() {
        for big in [false, true] {
            let inches = build(
                &[
                    (0x011A, 5, 1, rational_bytes(300, 1, big)),
                    (0x011B, 5, 1, rational_bytes(600, 2, big)),
                    (0x0128, 3, 1, short(2, big)),
                ],
                big,
            );
            let d = parse(&inches).expect("valid").density.expect("density");
            assert!((d.x.get() - 300.0).abs() < 1e-9 && (d.y.get() - 300.0).abs() < 1e-9);
            let cm = build(
                &[
                    (0x011A, 5, 1, rational_bytes(118, 1, big)),
                    (0x011B, 5, 1, rational_bytes(118, 1, big)),
                    (0x0128, 3, 1, short(3, big)),
                ],
                big,
            );
            let d = parse(&cm).expect("valid").density.expect("density");
            assert!((d.x.get() - 299.72).abs() < 1e-9, "{}", d.x.get());
        }
    }

    #[test]
    fn a_missing_unit_means_inches_and_unit_one_means_no_density() {
        let no_unit = build(
            &[
                (0x011A, 5, 1, rational_bytes(72, 1, false)),
                (0x011B, 5, 1, rational_bytes(72, 1, false)),
            ],
            false,
        );
        assert!(parse(&no_unit).expect("valid").density.is_some());
        let none = build(
            &[
                (0x011A, 5, 1, rational_bytes(72, 1, false)),
                (0x011B, 5, 1, rational_bytes(72, 1, false)),
                (0x0128, 3, 1, short(1, false)),
            ],
            false,
        );
        assert_eq!(parse(&none).expect("valid").density, None);
    }

    #[test]
    fn nonsense_resolutions_are_dropped() {
        for (num, den) in [(0, 1), (1, 0), (0, 0)] {
            let data = build(
                &[
                    (0x011A, 5, 1, rational_bytes(num, den, false)),
                    (0x011B, 5, 1, rational_bytes(72, 1, false)),
                ],
                false,
            );
            assert_eq!(parse(&data).expect("valid").density, None, "{num}/{den}");
        }
    }

    #[test]
    fn damaged_data_is_an_error_or_a_partial_result_and_never_a_panic() {
        assert!(parse(b"").is_err());
        assert!(parse(b"II*").is_err());
        assert!(parse(b"XX*\0\x08\0\0\0").is_err());
        assert!(parse(b"II*\0\x04\0\0\0").is_err()); // directory inside the header
        assert!(parse(b"II*\0\xFF\xFF\xFF\x7F").is_err()); // directory far outside
        // Every prefix and every single-byte change of a valid block is survivable.
        let good = build(
            &[
                (0x0112, 3, 1, short(6, false)),
                (0x011A, 5, 1, rational_bytes(300, 1, false)),
                (0x011B, 5, 1, rational_bytes(300, 1, false)),
                (0x0128, 3, 1, short(2, false)),
            ],
            false,
        );
        for len in 0..good.len() {
            let _ = parse(&good[..len]);
        }
        for i in 0..good.len() {
            for v in [0_u8, 1, 0x7F, 0x80, 0xFF] {
                let mut data = good.clone();
                data[i] = v;
                let _ = parse(&data);
            }
        }
        // A directory that claims 65535 entries is refused, not walked.
        let mut big = b"II*\0\x08\0\0\0".to_vec();
        big.extend_from_slice(&u16::MAX.to_le_bytes());
        assert!(parse(&big).is_err());
    }

    #[test]
    fn entries_past_the_end_stop_the_walk_without_losing_earlier_ones() {
        let mut data = build(
            &[
                (0x0112, 3, 1, short(3, false)),
                (0x011A, 5, 1, rational_bytes(300, 1, false)),
            ],
            false,
        );
        // Claim a third entry that is not there.
        data[8..10].copy_from_slice(&3_u16.to_le_bytes());
        data.truncate(8 + 2 + 2 * 12);
        let exif = parse(&data).expect("partial");
        assert_eq!(exif.orientation, Some(Orientation::Rotate180));
    }

    #[test]
    fn densities_from_png_and_jfif_units() {
        let d = Density::from_pixels_per_metre(11811, 11811).expect("valid");
        assert!((d.x.get() - 299.9994).abs() < 1e-3);
        assert!(Density::from_pixels_per_metre(0, 5).is_none());
        let d = Density::from_pixels_per_cm(118.0, 118.0).expect("valid");
        assert!((d.y.get() - 299.72).abs() < 1e-9);
        assert!(Density::from_dpi(f64::NAN, 1.0).is_none());
        assert!(Density::from_dpi(1.0, -1.0).is_none());
    }
}
