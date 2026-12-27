//! `wanjiru-codecs`: image decoders, EXIF, ICC profiles and resource limits (L2 I/O and runtime).
//!
//! Every decoder takes untrusted bytes and a [`Limits`], and returns a complete image or a typed
//! `WNJ-E2xxx` error; none panics, none allocates before the declared size has been checked against the
//! limits, and none runs past its deadline by more than one row or block. The contract is in
//! `CONTRACT.md`.
//!
//! ```
//! use wanjiru_codecs::{decode, Limits};
//!
//! // Bytes that are not an image are refused with a stable code, not a panic.
//! let error = decode(b"not an image", &Limits::default()).unwrap_err();
//! assert_eq!(error.code().to_string(), "WNJ-E2001");
//! ```

// Unsafe zone (see CONTRACT.md, "Unsafe policy"): unsafe code is denied crate-wide and allowed, with a
// SAFETY comment on every block, only in the private modules that need it. None needs it yet.
#![deny(unsafe_code)]

pub mod checksum;
pub mod decoded;
pub mod embedded;
pub mod exif;
pub mod inflate;
mod jpeg;
pub mod limits;
mod png;
pub mod sniff;
mod tiff;
pub mod write;

use wanjiru_types::{ErrorKind, Result, WnjError, codes};

pub use decoded::{Decoded, Info, Pixels, Warning};
pub use exif::Density;
pub use limits::{Budget, Limits};
pub use sniff::{Format, sniff};

/// Decode the first frame of an image file.
pub fn decode(bytes: &[u8], limits: &Limits) -> Result<Decoded> {
    decode_frame(bytes, limits, 0)
}

/// Decode frame `frame` (a page of a TIFF, say) of an image file; frames count from 0.
pub fn decode_frame(bytes: &[u8], limits: &Limits, frame: u32) -> Result<Decoded> {
    let mut budget = Budget::new(limits, bytes.len());
    match sniff(bytes) {
        Format::Png => {
            if frame != 0 {
                return Err(no_such_frame(frame, 1));
            }
            png::decode(bytes, &mut budget)
        }
        Format::Jpeg => {
            if frame != 0 {
                return Err(no_such_frame(frame, 1));
            }
            jpeg::decode(bytes, &mut budget)
        }
        Format::Tiff => tiff::decode(bytes, &mut budget, frame),
        other => Err(not_decodable(other)),
    }
}

/// Read what the header of an image file says, without decoding pixels.
pub fn probe(bytes: &[u8], limits: &Limits) -> Result<Info> {
    let budget = Budget::new(limits, bytes.len());
    match sniff(bytes) {
        Format::Png => png::probe(bytes, &budget),
        Format::Jpeg => jpeg::probe(bytes, &budget),
        Format::Tiff => tiff::probe(bytes, &budget),
        other => Err(not_decodable(other)),
    }
}

pub(crate) fn no_such_frame(frame: u32, frames: u32) -> WnjError {
    WnjError::new(
        codes::NO_SUCH_FRAME,
        ErrorKind::InvalidInput,
        format!("frame {frame} was asked for; the file holds {frames}"),
    )
}

fn not_decodable(format: Format) -> WnjError {
    match format {
        Format::Unknown => WnjError::new(
            codes::UNKNOWN_FORMAT,
            ErrorKind::Unsupported,
            "the data does not start with the signature of any image format this build knows",
        ),
        Format::Pdf => WnjError::new(
            codes::UNSUPPORTED_FORMAT,
            ErrorKind::Unsupported,
            "a PDF is not an image file; open it with the PDF reader",
        ),
        other => WnjError::new(
            codes::UNSUPPORTED_FORMAT,
            ErrorKind::Unsupported,
            format!(
                "{} files are recognised but this build does not decode them",
                other.name()
            ),
        ),
    }
}
