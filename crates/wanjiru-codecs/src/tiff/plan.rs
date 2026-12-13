//! What one directory means: the colour model, the compression, the layout of strips or tiles, all
//! checked against each other and against the limits before any pixel buffer exists.

use wanjiru_imgproc::Orientation;
use wanjiru_types::Result;

use super::ifd::{Reader, Tags, Values};
use super::{corrupt, unsupported};
use crate::decoded::Warning;
use crate::exif::Density;
use crate::limits::Budget;

/// Most samples in one pixel (three colours, alpha and a few spares).
const MAX_SAMPLES: u32 = 16;
/// An ICC profile may be at most this many bytes; a larger one is dropped.
const MAX_ICC_BYTES: usize = 8 << 20;

/// How the strips or tiles are compressed.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum Compression {
    None,
    PackBits,
    Lzw,
    Deflate,
    /// CCITT modified Huffman: one-dimensional runs, every row starting on a byte boundary.
    Rle,
    /// CCITT Group 3 (T.4); `two_dimensional` is the `T4Options` bit that adds T.4 2-D coding.
    Group3 {
        two_dimensional: bool,
    },
    /// CCITT Group 4 (T.6).
    Group4,
    Jpeg,
}

impl Compression {
    pub const fn is_fax(self) -> bool {
        matches!(self, Self::Rle | Self::Group3 { .. } | Self::Group4)
    }
}

/// How samples become pixels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Colour {
    /// One sample is grey; `invert` is `WhiteIsZero`.
    Grey {
        invert: bool,
    },
    /// Indices into a palette whose colours are all grey.
    PaletteGrey(Vec<u8>),
    /// Indices into a palette.
    PaletteRgb(Vec<[u8; 3]>),
    Rgb,
    /// Only with JPEG: the decoder does the conversion.
    YCbCr,
}

/// Which sample is alpha, and how it was applied.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum Alpha {
    None,
    /// The colours are as they were; composite over white.
    Straight(usize),
    /// The colours are already multiplied by alpha.
    Premultiplied(usize),
}

/// How the image is cut into pieces that are compressed separately.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum Layout {
    Strips { rows: u32 },
    Tiles { width: u32, height: u32 },
}

/// Everything needed to decode one frame.
pub(super) struct Plan<'a> {
    pub width: u32,
    pub height: u32,
    pub bits: u32,
    /// Samples in one pixel, all planes together.
    pub samples: usize,
    pub planar: bool,
    pub compression: Compression,
    pub predictor: bool,
    /// `FillOrder` 2: the bits of every byte of compressed data are in the opposite order.
    pub reverse_bits: bool,
    pub colour: Colour,
    pub alpha: Alpha,
    pub layout: Layout,
    /// 1 (grey) or 3 (colour).
    pub out_channels: usize,
    pub offsets: Values,
    pub counts: Option<Values>,
    /// Pieces across and down within one plane (strips: one across).
    pub across: u32,
    pub down: u32,
    pub jpeg_tables: Option<&'a [u8]>,
    pub orientation: Orientation,
    pub density: Option<Density>,
    pub icc: Option<Vec<u8>>,
    pub warnings: Vec<Warning>,
}

impl Plan<'_> {
    /// Planes stored separately: 1, or one per sample.
    pub const fn planes(&self) -> usize {
        if self.planar { self.samples } else { 1 }
    }

    /// Pieces in one plane.
    pub fn per_plane(&self) -> u64 {
        u64::from(self.across) * u64::from(self.down)
    }

    /// Samples per pixel inside one piece.
    pub const fn piece_samples(&self) -> usize {
        if self.planar { 1 } else { self.samples }
    }

    /// Pixels across one piece, as it is stored (a tile is whole even where it hangs over the edge).
    pub const fn piece_width(&self) -> u32 {
        match self.layout {
            Layout::Strips { .. } => self.width,
            Layout::Tiles { width, .. } => width,
        }
    }

    /// Rows in a whole piece.
    pub const fn piece_rows(&self) -> u32 {
        match self.layout {
            Layout::Strips { rows } => rows,
            Layout::Tiles { height, .. } => height,
        }
    }

    /// Bytes of one stored row of a piece.
    pub fn row_bytes(&self) -> u64 {
        (u64::from(self.piece_width()) * u64::from(self.bits) * self.piece_samples() as u64)
            .div_ceil(8)
    }
}

fn int_of(tag: Option<u32>, default: u32) -> u32 {
    tag.unwrap_or(default)
}

/// Check one directory and turn it into a plan.
#[allow(
    clippy::too_many_lines,
    reason = "one list of checks, read top to bottom"
)]
pub(super) fn plan<'a>(r: &Reader<'_>, mut tags: Tags<'a>, budget: &Budget) -> Result<Plan<'a>> {
    let mut warnings = std::mem::take(&mut tags.warnings);
    let width = tags
        .width
        .ok_or_else(|| corrupt("the directory has no ImageWidth"))?;
    let height = tags
        .height
        .ok_or_else(|| corrupt("the directory has no ImageLength"))?;
    budget.check_image(u64::from(width), u64::from(height))?;

    let compression = compression_of(&tags)?;
    let photometric = tags
        .photometric
        .ok_or_else(|| corrupt("the directory has no PhotometricInterpretation"))?;
    let samples = int_of(tags.samples, 1);
    if samples == 0 {
        return Err(corrupt("SamplesPerPixel is 0"));
    }
    if samples > MAX_SAMPLES {
        return Err(unsupported(format!(
            "{samples} samples per pixel are not decoded"
        )));
    }
    let samples = samples as usize;
    let bits = bits_of(r, &tags, samples)?;
    if let Some(formats) = tags.sample_format {
        let wanted = if formats.len() == 1 {
            1
        } else {
            samples as u32
        };
        if formats.len() != wanted {
            return Err(corrupt("SampleFormat does not have one value per sample"));
        }
        for i in 0..formats.len() {
            match formats.get(r, i) {
                Some(1) => {}
                Some(other) => {
                    return Err(unsupported(format!(
                        "samples of format {other} (signed, floating point or undefined) are not decoded"
                    )));
                }
                None => return Err(corrupt("SampleFormat cannot be read")),
            }
        }
    }

    // The colour model and how many samples it needs.
    let (base, kind) = match photometric {
        0 | 1 => (1, Kind::Grey),
        2 => (3, Kind::Rgb),
        3 => (1, Kind::Palette),
        6 => (3, Kind::YCbCr),
        4 => {
            return Err(unsupported(
                "a transparency mask (PhotometricInterpretation 4) is not decoded",
            ));
        }
        5 => {
            return Err(unsupported(
                "CMYK (PhotometricInterpretation 5) is not decoded in this version",
            ));
        }
        8..=10 => return Err(unsupported("CIE L*a*b* images are not decoded")),
        32803 | 34892 => return Err(unsupported("raw camera data is not decoded")),
        other => {
            return Err(corrupt(format!(
                "PhotometricInterpretation {other} does not exist"
            )));
        }
    };
    if kind == Kind::YCbCr && compression != Compression::Jpeg {
        return Err(unsupported(
            "YCbCr data that is not JPEG-compressed is not decoded",
        ));
    }
    if samples < base {
        return Err(corrupt(format!(
            "PhotometricInterpretation {photometric} needs {base} samples per pixel; the directory has {samples}"
        )));
    }
    let extras = samples - base;

    let planar = match int_of(tags.planar, 1) {
        1 => false,
        2 => samples > 1,
        other => {
            return Err(corrupt(format!(
                "PlanarConfiguration {other} does not exist"
            )));
        }
    };

    // Compression against the colour model.
    if compression.is_fax() && (bits != 1 || samples != 1 || !matches!(kind, Kind::Grey)) {
        return Err(corrupt(
            "CCITT compression needs one 1-bit grey sample per pixel",
        ));
    }
    if compression == Compression::Jpeg {
        if bits != 8 {
            return Err(corrupt(format!(
                "JPEG compression with {bits} bits per sample"
            )));
        }
        if extras != 0 {
            return Err(unsupported(
                "JPEG compression with extra samples is not decoded",
            ));
        }
        if planar {
            return Err(unsupported(
                "JPEG compression with separate planes is not decoded",
            ));
        }
    }
    let colour_ok = match kind {
        Kind::Grey => matches!(bits, 1 | 2 | 4 | 8 | 16),
        Kind::Palette => matches!(bits, 1 | 2 | 4 | 8),
        Kind::Rgb => matches!(bits, 8 | 16),
        Kind::YCbCr => bits == 8,
    };
    if !colour_ok {
        return Err(unsupported(format!(
            "{bits} bits per sample are not decoded for PhotometricInterpretation {photometric}"
        )));
    }
    if bits < 8 && samples != 1 {
        return Err(unsupported(format!(
            "{samples} samples of {bits} bits per pixel are not decoded"
        )));
    }

    let alpha = alpha_of(r, &tags, base, extras, &mut warnings)?;

    // Predictor.
    let predictor = match int_of(tags.predictor, 1) {
        1 => false,
        2 => {
            if !matches!(compression, Compression::Lzw | Compression::Deflate) {
                warnings.push(Warning::new(
                    "tiff.predictor-ignored",
                    "the Predictor tag is ignored: the compression does not use one",
                ));
                false
            } else if !matches!(bits, 8 | 16) {
                return Err(unsupported(format!(
                    "horizontal differencing of {bits}-bit samples is not decoded"
                )));
            } else {
                true
            }
        }
        3 => return Err(unsupported("the floating-point predictor is not decoded")),
        other => return Err(corrupt(format!("Predictor {other} does not exist"))),
    };

    let reverse_bits = match int_of(tags.fill_order, 1) {
        1 => false,
        2 => true,
        other => return Err(corrupt(format!("FillOrder {other} does not exist"))),
    };

    let compression = fax_options(compression, &tags)?;

    // The colour, now that the sample size is known.
    let colour = match kind {
        Kind::Grey => Colour::Grey {
            invert: photometric == 0,
        },
        Kind::Rgb => Colour::Rgb,
        Kind::YCbCr => Colour::YCbCr,
        Kind::Palette => {
            if extras != 0 {
                return Err(unsupported("a palette with extra samples is not decoded"));
            }
            palette(r, &tags, bits, &mut warnings)?
        }
    };

    // Strips or tiles.
    let (layout, offsets, counts, across, down) = layout_of(&tags, width, height, planar, samples)?;
    let out_channels = match &colour {
        Colour::Grey { .. } | Colour::PaletteGrey(_) => 1,
        Colour::Rgb | Colour::PaletteRgb(_) | Colour::YCbCr => 3,
    };
    if counts.is_none() && compression != Compression::None {
        return Err(corrupt(
            "the byte counts of the compressed data are missing",
        ));
    }

    let plan = Plan {
        width,
        height,
        bits,
        samples,
        planar,
        compression,
        predictor,
        reverse_bits,
        colour,
        alpha,
        layout,
        out_channels,
        offsets,
        counts,
        across,
        down,
        jpeg_tables: tags.jpeg_tables,
        orientation: Orientation::Normal,
        density: None,
        icc: None,
        warnings,
    };
    Ok(metadata(plan, &tags))
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Kind {
    Grey,
    Rgb,
    Palette,
    YCbCr,
}

fn compression_of(tags: &Tags<'_>) -> Result<Compression> {
    Ok(match int_of(tags.compression, 1) {
        1 => Compression::None,
        2 => Compression::Rle,
        3 => Compression::Group3 {
            two_dimensional: false,
        },
        4 => Compression::Group4,
        5 => Compression::Lzw,
        7 => Compression::Jpeg,
        8 | 32946 => Compression::Deflate,
        32773 => Compression::PackBits,
        6 => {
            return Err(unsupported(
                "old-style JPEG compression (Compression 6) is not decoded",
            ));
        }
        other => {
            return Err(unsupported(format!("Compression {other} is not decoded")));
        }
    })
}

/// `T4Options` and `T6Options`: the bits that change how the data is read.
fn fax_options(compression: Compression, tags: &Tags<'_>) -> Result<Compression> {
    match compression {
        Compression::Group3 { .. } => {
            let options = int_of(tags.t4_options, 0);
            if options & 2 != 0 {
                return Err(unsupported("CCITT uncompressed mode is not decoded"));
            }
            Ok(Compression::Group3 {
                two_dimensional: options & 1 != 0,
            })
        }
        Compression::Group4 => {
            if int_of(tags.t6_options, 0) & 2 != 0 {
                return Err(unsupported("CCITT uncompressed mode is not decoded"));
            }
            Ok(compression)
        }
        other => Ok(other),
    }
}

/// `BitsPerSample`: one value, or one per sample, all equal.
fn bits_of(r: &Reader<'_>, tags: &Tags<'_>, samples: usize) -> Result<u32> {
    let Some(values) = tags.bits else {
        return Ok(1);
    };
    let n = values.len();
    if n == 0 || (n != 1 && n as usize != samples) {
        return Err(corrupt(format!(
            "BitsPerSample has {n} values for {samples} samples per pixel"
        )));
    }
    let first = values
        .get(r, 0)
        .ok_or_else(|| corrupt("BitsPerSample cannot be read"))?;
    for i in 1..n {
        if values.get(r, i) != Some(first) {
            return Err(unsupported("samples of different sizes are not decoded"));
        }
    }
    match first {
        0 | 65..=u32::MAX => Err(corrupt(format!("{first} bits per sample"))),
        1 | 2 | 4 | 8 | 16 => Ok(first),
        other => Err(unsupported(format!(
            "{other} bits per sample are not decoded"
        ))),
    }
}

/// `ExtraSamples`: which of the samples beyond the colours is alpha, if any.
fn alpha_of(
    r: &Reader<'_>,
    tags: &Tags<'_>,
    base: usize,
    extras: usize,
    warnings: &mut Vec<Warning>,
) -> Result<Alpha> {
    if extras == 0 {
        if tags.extra.is_some_and(|v| v.len() != 0) {
            return Err(corrupt(
                "ExtraSamples is given for an image without extra samples",
            ));
        }
        return Ok(Alpha::None);
    }
    let mut alpha = Alpha::None;
    match tags.extra {
        None => {}
        Some(values) => {
            if values.len() as usize != extras {
                return Err(corrupt(format!(
                    "ExtraSamples has {} values for {extras} extra samples",
                    values.len()
                )));
            }
            for i in 0..values.len() {
                let index = base + i as usize;
                match values.get(r, i) {
                    Some(1) if alpha == Alpha::None => alpha = Alpha::Premultiplied(index),
                    Some(2) if alpha == Alpha::None => alpha = Alpha::Straight(index),
                    // Unspecified, or alpha after the first, which is ignored.
                    Some(0..=2) => {}
                    Some(other) => {
                        return Err(corrupt(format!(
                            "ExtraSamples value {other} does not exist"
                        )));
                    }
                    None => return Err(corrupt("ExtraSamples cannot be read")),
                }
            }
        }
    }
    let used = usize::from(alpha != Alpha::None);
    if extras > used {
        warnings.push(Warning::new(
            "tiff.extra-samples-ignored",
            format!(
                "{} extra samples that are not alpha were ignored",
                extras - used
            ),
        ));
    }
    Ok(alpha)
}

/// `ColorMap`: three runs of `2^bits` 16-bit values, red then green then blue.
fn palette(
    r: &Reader<'_>,
    tags: &Tags<'_>,
    bits: u32,
    warnings: &mut Vec<Warning>,
) -> Result<Colour> {
    let map = tags
        .colour_map
        .ok_or_else(|| corrupt("a palette image without a ColorMap"))?;
    let n = 1_u32 << bits;
    if map.len() != 3 * n {
        return Err(corrupt(format!(
            "ColorMap has {} values; {} bits per sample need {}",
            map.len(),
            bits,
            3 * n
        )));
    }
    let mut table: Vec<[u16; 3]> = Vec::with_capacity(n as usize);
    for i in 0..n {
        let (Some(red), Some(green), Some(blue)) =
            (map.get(r, i), map.get(r, n + i), map.get(r, 2 * n + i))
        else {
            return Err(corrupt("ColorMap cannot be read"));
        };
        table.push([red as u16, green as u16, blue as u16]);
    }
    // Entries are 16 bits wide. A map with nothing above 255 is taken to hold 8-bit values, as libtiff
    // does: read as 16 bits it would be a black image.
    let eight = table.iter().all(|c| c.iter().all(|&v| v < 256));
    if eight {
        warnings.push(Warning::new(
            "tiff.palette-8-bit",
            "every ColorMap entry is below 256: the entries are taken to be 8-bit values",
        ));
    }
    let to8 = |v: u16| if eight { v as u8 } else { (v >> 8) as u8 };
    let rgb: Vec<[u8; 3]> = table
        .iter()
        .map(|c| [to8(c[0]), to8(c[1]), to8(c[2])])
        .collect();
    if rgb.iter().all(|c| c[0] == c[1] && c[1] == c[2]) {
        Ok(Colour::PaletteGrey(rgb.iter().map(|c| c[0]).collect()))
    } else {
        Ok(Colour::PaletteRgb(rgb))
    }
}

type LayoutParts = (Layout, Values, Option<Values>, u32, u32);

/// Strips or tiles, and the tables that say where they are.
fn layout_of(
    tags: &Tags<'_>,
    width: u32,
    height: u32,
    planar: bool,
    samples: usize,
) -> Result<LayoutParts> {
    let planes = if planar { samples as u64 } else { 1 };
    let tiled = tags.tile_width.is_some()
        || tags.tile_height.is_some()
        || tags.tile_offsets.is_some()
        || tags.tile_counts.is_some();
    let (layout, offsets, counts, across, down) = if tiled {
        let (Some(tw), Some(th)) = (tags.tile_width, tags.tile_height) else {
            return Err(corrupt("the tile size is incomplete"));
        };
        if tw == 0 || th == 0 {
            return Err(corrupt("a tile with no area"));
        }
        let offsets = tags
            .tile_offsets
            .ok_or_else(|| corrupt("a tiled image without TileOffsets"))?;
        (
            Layout::Tiles {
                width: tw,
                height: th,
            },
            offsets,
            tags.tile_counts,
            width.div_ceil(tw),
            height.div_ceil(th),
        )
    } else {
        let offsets = tags
            .strip_offsets
            .ok_or_else(|| corrupt("the directory has no StripOffsets"))?;
        let rows = int_of(tags.rows_per_strip, u32::MAX);
        if rows == 0 {
            return Err(corrupt("RowsPerStrip is 0"));
        }
        let rows = rows.min(height);
        (
            Layout::Strips { rows },
            offsets,
            tags.strip_counts,
            1,
            height.div_ceil(rows),
        )
    };
    let pieces = u64::from(across) * u64::from(down) * planes;
    if u64::from(offsets.len()) != pieces {
        return Err(corrupt(format!(
            "the layout needs {pieces} pieces; the offsets list {}",
            offsets.len()
        )));
    }
    if let Some(c) = counts {
        if u64::from(c.len()) != pieces {
            return Err(corrupt(format!(
                "the layout needs {pieces} pieces; the byte counts list {}",
                c.len()
            )));
        }
    }
    Ok((layout, offsets, counts, across, down))
}

/// Orientation, resolution and the ICC profile.
fn metadata<'a>(mut plan: Plan<'a>, tags: &Tags<'_>) -> Plan<'a> {
    if let Some(value) = tags.orientation {
        match u16::try_from(value).ok().and_then(Orientation::from_exif) {
            Some(o) => plan.orientation = o,
            None => plan.warnings.push(Warning::new(
                "tiff.orientation-invalid",
                format!("Orientation {value} is not 1 to 8; the image is taken as upright"),
            )),
        }
    }
    if let Some((x, y)) = tags.resolution {
        // 2 is inches (and the default), 3 centimetres, 1 "no unit".
        plan.density = match int_of(tags.resolution_unit, 2) {
            2 => Density::from_dpi(x, y),
            3 => Density::from_pixels_per_cm(x, y),
            _ => None,
        };
    }
    if let Some(profile) = tags.icc {
        if profile.len() > MAX_ICC_BYTES {
            plan.warnings.push(Warning::new(
                "tiff.icc-dropped",
                format!("the ICC profile is larger than {MAX_ICC_BYTES} bytes"),
            ));
        } else if !profile.is_empty() {
            plan.icc = Some(profile.to_vec());
        }
    }
    plan
}
