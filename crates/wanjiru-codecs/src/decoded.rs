//! What a decoder returns.

use wanjiru_imgproc::{Grey, Image, Orientation, Rgb};

use crate::exif::Density;
use crate::sniff::Format;

/// Decoded samples: 8-bit grey or 8-bit RGB. Every other layout (palettes, 16 bits, alpha, CMYK,
/// bilevel) is converted on the way in; see each decoder for the rules.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pixels {
    /// One 8-bit sample per pixel.
    Grey(Image<Grey>),
    /// Three 8-bit samples per pixel.
    Rgb(Image<Rgb>),
}

impl Pixels {
    /// Width in pixels.
    #[must_use]
    pub const fn width(&self) -> u32 {
        match self {
            Self::Grey(i) => i.width(),
            Self::Rgb(i) => i.width(),
        }
    }

    /// Height in pixels.
    #[must_use]
    pub const fn height(&self) -> u32 {
        match self {
            Self::Grey(i) => i.height(),
            Self::Rgb(i) => i.height(),
        }
    }

    /// Samples per pixel: 1 or 3.
    #[must_use]
    pub const fn channels(&self) -> usize {
        match self {
            Self::Grey(_) => 1,
            Self::Rgb(_) => 3,
        }
    }

    /// All samples, row after row.
    #[must_use]
    pub fn as_raw(&self) -> &[u8] {
        match self {
            Self::Grey(i) => i.as_raw(),
            Self::Rgb(i) => i.as_raw(),
        }
    }
}

/// Something odd that did not stop the decode: a damaged ancillary chunk, EXIF that could not be read, a
/// feature that was ignored. `code` is stable (`png.missing-iend`); `message` is for people.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Warning {
    /// Stable identifier: format, a dot, a short kebab-case name.
    pub code: &'static str,
    /// Human-readable detail.
    pub message: String,
}

impl Warning {
    /// A warning.
    #[must_use]
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

/// One decoded image and what the file said about it.
#[derive(Clone, Debug, PartialEq)]
pub struct Decoded {
    /// The pixels, as stored: the orientation below has **not** been applied.
    pub pixels: Pixels,
    /// The format of the file.
    pub format: Format,
    /// How the file says the image is to be turned upright ([`Orientation::Normal`] if it says nothing).
    pub orientation: Orientation,
    /// The embedded ICC profile, recorded and not applied.
    pub icc: Option<Vec<u8>>,
    /// The stated resolution, if any.
    pub density: Option<Density>,
    /// Which frame (page or image) of the file this is, from 0.
    pub frame: u32,
    /// How many frames the file holds.
    pub frames: u32,
    /// What was odd about the file.
    pub warnings: Vec<Warning>,
}

/// What the header of a file says, without decoding any pixels.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Info {
    /// The format.
    pub format: Format,
    /// Width of the first frame, as stored.
    pub width: u32,
    /// Height of the first frame, as stored.
    pub height: u32,
    /// Frames in the file.
    pub frames: u32,
}
