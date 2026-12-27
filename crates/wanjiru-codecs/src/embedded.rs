//! Decoders for image data that lives inside another file: the JPEG and CCITT fax streams of a PDF image.
//!
//! They differ from the file decoders in one thing: the caller already knows more than the data says. A
//! PDF image dictionary names the size, the colour space and the fax parameters, and the matrices of the page
//! decide the orientation, so what a JPEG stream says about its orientation (EXIF) or resolution is not used
//! by the caller, and a damaged fax stream is not an error but a picture with its first rows
//! ([`FaxPage::stopped`]). The limits are the same: every call takes a [`Budget`].

use wanjiru_types::Result;

pub use crate::tiff::ccitt::{Fax, FaxPage};

use crate::decoded::{Decoded, Info};
use crate::limits::Budget;

/// Decode a JPEG stream: grey or three components, baseline, extended or progressive.
///
/// A four-component stream (CMYK or YCCK) is `WNJ-E2003`, as it is in a file.
pub fn jpeg(bytes: &[u8], budget: &mut Budget) -> Result<Decoded> {
    crate::jpeg::decode(bytes, budget)
}

/// The size and components of a JPEG stream from its headers, without decoding it.
pub fn jpeg_info(bytes: &[u8], budget: &Budget) -> Result<Info> {
    crate::jpeg::probe(bytes, budget)
}

/// Decode CCITT data (Group 3 or Group 4) as a PDF image holds it. See [`Fax`] and [`FaxPage`].
pub fn fax(bytes: &[u8], params: &Fax, budget: &mut Budget) -> Result<FaxPage> {
    crate::tiff::ccitt::decode_fax(bytes, params, budget)
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::limits::Limits;

    #[test]
    fn a_stream_that_is_no_jpeg_is_refused_with_a_code() {
        let mut budget = Budget::new(&Limits::small(), 8);
        let e = jpeg(b"not a jpeg", &mut budget).expect_err("refused");
        assert!(e.code().to_string().starts_with("WNJ-E2"), "{e}");
        assert!(jpeg_info(b"", &budget).is_err());
    }

    #[test]
    fn fax_data_comes_back_as_a_page_even_when_it_is_empty() {
        let params = Fax {
            k: -1,
            columns: 16,
            rows: 2,
            end_of_line: false,
            byte_align: false,
            black_is_1: false,
        };
        let mut budget = Budget::new(&Limits::small(), 0);
        let page = fax(&[], &params, &mut budget).expect("a blank page");
        assert_eq!(page.rows, 0);
        assert!(page.stopped.is_some());
        assert_eq!(page.data, [0xFF; 4]);
    }
}
