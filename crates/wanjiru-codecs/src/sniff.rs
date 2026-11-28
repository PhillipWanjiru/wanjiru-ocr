//! Recognising a format from its first bytes.
//!
//! Only the signature is looked at; a file that matches may still be damaged, and the decoder says so.

/// A file format this crate recognises.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum Format {
    /// PNG.
    Png,
    /// JPEG (baseline, extended sequential and progressive Huffman).
    Jpeg,
    /// TIFF, classic or `BigTIFF`.
    Tiff,
    /// WebP.
    WebP,
    /// PDF; decoded by `wanjiru-pdf`, not by this crate.
    Pdf,
    /// GIF; recognised, not decoded.
    Gif,
    /// Windows bitmap; recognised, not decoded.
    Bmp,
    /// JPEG 2000; recognised, not decoded.
    Jpeg2000,
    /// HEIF, HEIC or AVIF; recognised, not decoded.
    Heif,
    /// None of the above.
    Unknown,
}

impl Format {
    /// A stable lower-case name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpeg",
            Self::Tiff => "tiff",
            Self::WebP => "webp",
            Self::Pdf => "pdf",
            Self::Gif => "gif",
            Self::Bmp => "bmp",
            Self::Jpeg2000 => "jpeg2000",
            Self::Heif => "heif",
            Self::Unknown => "unknown",
        }
    }
}

/// How far into a file a PDF header may start (ISO 32000-1, Annex H allows leading junk).
const PDF_HEADER_WINDOW: usize = 1024;

/// The format of `bytes`, judged by its signature.
#[must_use]
pub fn sniff(bytes: &[u8]) -> Format {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Format::Png;
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Format::Jpeg;
    }
    if bytes.starts_with(b"II*\0")
        || bytes.starts_with(b"MM\0*")
        || bytes.starts_with(b"II+\0")
        || bytes.starts_with(b"MM\0+")
    {
        return Format::Tiff;
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Format::WebP;
    }
    let head = &bytes[..bytes.len().min(PDF_HEADER_WINDOW)];
    if head.windows(5).any(|w| w == b"%PDF-") {
        return Format::Pdf;
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Format::Gif;
    }
    if is_bmp(bytes) {
        return Format::Bmp;
    }
    if bytes.starts_with(&[
        0, 0, 0, 0x0C, b'j', b'P', b' ', b' ', 0x0D, 0x0A, 0x87, 0x0A,
    ]) || bytes.starts_with(&[0xFF, 0x4F, 0xFF, 0x51])
    {
        return Format::Jpeg2000;
    }
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        let brand = &bytes[8..12];
        if matches!(
            brand,
            b"heic" | b"heix" | b"hevc" | b"hevx" | b"mif1" | b"msf1" | b"avif" | b"avis"
        ) {
            return Format::Heif;
        }
    }
    Format::Unknown
}

/// `BM`, two reserved words that are zero, and a DIB header of a size that exists.
fn is_bmp(bytes: &[u8]) -> bool {
    if bytes.len() < 18 || &bytes[..2] != b"BM" || bytes[6..10] != [0, 0, 0, 0] {
        return false;
    }
    let dib = u32::from_le_bytes([bytes[14], bytes[15], bytes[16], bytes[17]]);
    matches!(dib, 12 | 40 | 52 | 56 | 64 | 108 | 124)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_signature_is_recognised() {
        assert_eq!(sniff(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"), Format::Png);
        assert_eq!(sniff(&[0xFF, 0xD8, 0xFF, 0xE0, 0, 16]), Format::Jpeg);
        assert_eq!(sniff(b"II*\0\x08\0\0\0"), Format::Tiff);
        assert_eq!(sniff(b"MM\0*\0\0\0\x08"), Format::Tiff);
        assert_eq!(sniff(b"II+\0\x08\0\0\0"), Format::Tiff);
        assert_eq!(sniff(b"MM\0+\0\x08\0\0"), Format::Tiff);
        assert_eq!(sniff(b"RIFF\x24\0\0\0WEBPVP8 "), Format::WebP);
        assert_eq!(sniff(b"%PDF-1.7\n"), Format::Pdf);
        assert_eq!(sniff(b"GIF89a\x01\0\x01\0"), Format::Gif);
        assert_eq!(sniff(b"GIF87a"), Format::Gif);
        assert_eq!(sniff(&[0xFF, 0x4F, 0xFF, 0x51, 0, 0]), Format::Jpeg2000);
        assert_eq!(sniff(b"\0\0\0\x0CjP  \r\n\x87\n\0\0"), Format::Jpeg2000);
        assert_eq!(sniff(b"\0\0\0\x18ftypheic\0\0\0\0"), Format::Heif);
        assert_eq!(sniff(b"\0\0\0\x20ftypavif\0\0\0\0"), Format::Heif);
    }

    #[test]
    fn a_bitmap_needs_more_than_its_two_letters() {
        let mut bmp = b"BM\x36\0\0\0\0\0\0\0\x36\0\0\0\x28\0\0\0".to_vec();
        assert_eq!(sniff(&bmp), Format::Bmp);
        bmp[14] = 0x29; // not a DIB header size
        assert_eq!(sniff(&bmp), Format::Unknown);
        assert_eq!(sniff(b"BM is a prefix of many a word"), Format::Unknown);
        assert_eq!(sniff(b"BM"), Format::Unknown);
    }

    #[test]
    fn pdf_may_start_after_leading_junk_but_not_after_a_kilobyte() {
        let mut junk = vec![b' '; 1000];
        junk.extend_from_slice(b"%PDF-1.4");
        assert_eq!(sniff(&junk), Format::Pdf);
        let mut far = vec![b' '; 1020];
        far.extend_from_slice(b"%PDF-1.4");
        assert_eq!(sniff(&far), Format::Unknown);
        // The header must be wholly inside the window.
        let mut edge = vec![b' '; 1019];
        edge.extend_from_slice(b"%PDF-");
        assert_eq!(sniff(&edge), Format::Pdf);
        let mut over = vec![b' '; 1020];
        over.extend_from_slice(b"%PDF-");
        assert_eq!(sniff(&over), Format::Unknown);
    }

    #[test]
    fn short_and_foreign_inputs_are_unknown() {
        for bytes in [
            &b""[..],
            b"\x89PNG",
            b"RIFF",
            b"RIFF\0\0\0\0WAVE",
            b"hello",
            &[0xFF, 0xD8],
        ] {
            assert_eq!(sniff(bytes), Format::Unknown, "{bytes:?}");
        }
        assert_eq!(sniff(b"\0\0\0\x18ftypmp42\0\0\0\0"), Format::Unknown);
    }

    #[test]
    fn names_are_distinct_and_lower_case() {
        let all = [
            Format::Png,
            Format::Jpeg,
            Format::Tiff,
            Format::WebP,
            Format::Pdf,
            Format::Gif,
            Format::Bmp,
            Format::Jpeg2000,
            Format::Heif,
            Format::Unknown,
        ];
        let mut names: Vec<&str> = all.iter().map(|f| f.name()).collect();
        assert!(names.iter().all(|n| {
            n.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        }));
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), all.len());
    }
}
