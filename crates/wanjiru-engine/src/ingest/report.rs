//! What ingest says about a file: the report, and its canonical JSON form.
//!
//! The report is a function of the bytes and the options alone (no clock, no path, no machine), so the
//! canonical JSON of a result (RFC 8785, the same writer as DocIR; see `Ingested::to_canonical_json`) can
//! be hashed and compared across platforms and across runs. That is what makes the golden hashes of the
//! intermediate images possible.

use wanjiru_codecs::{Density, Format, Pixels, Warning};
use wanjiru_docir::Json;
use wanjiru_imgproc::{Image, Orientation, PixelFormat, Quality, Skew};
use wanjiru_math::digest::sha256_hex;

/// The identifier of the JSON form of an ingest result (the report and the map to the page).
pub const SCHEMA_ID: &str = "wanjiru.ingest/0";

/// The size of an image: width, height and samples per pixel.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Shape {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Samples per pixel: 1 (grey) or 3 (RGB).
    pub channels: u8,
}

impl Shape {
    /// The shape of an image.
    #[must_use]
    pub fn of<P: PixelFormat>(img: &Image<P>) -> Self {
        Self {
            width: img.width(),
            height: img.height(),
            #[allow(clippy::cast_possible_truncation, reason = "1 or 3 samples per pixel")]
            channels: P::CHANNELS as u8,
        }
    }

    /// The shape of decoded samples.
    #[must_use]
    pub fn of_pixels(pixels: &Pixels) -> Self {
        match pixels {
            Pixels::Grey(img) => Self::of(img),
            Pixels::Rgb(img) => Self::of(img),
        }
    }

    fn json(self) -> Json {
        Json::Object(vec![
            ("width".to_owned(), Json::count(self.width)),
            ("height".to_owned(), Json::count(self.height)),
            ("channels".to_owned(), Json::count(u32::from(self.channels))),
        ])
    }
}

/// An intermediate image: where it came from in the pipeline, its shape, and the SHA-256 of its samples
/// (row after row, interleaved, nothing else; what `hashlib.sha256(image.tobytes())` gives in Python).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stage {
    /// Which step produced it; see [`IngestReport::stages`].
    pub name: &'static str,
    /// Its size.
    pub shape: Shape,
    /// The SHA-256 of its samples, as 64 lower-case hexadecimal digits.
    pub sha256: String,
}

impl Stage {
    /// The stage `name` holding `img`.
    #[must_use]
    pub fn of<P: PixelFormat>(name: &'static str, img: &Image<P>) -> Self {
        Self {
            name,
            shape: Shape::of(img),
            sha256: sha256_hex(img.as_raw()),
        }
    }

    /// The stage `name` holding decoded samples.
    #[must_use]
    pub fn of_pixels(name: &'static str, pixels: &Pixels) -> Self {
        Self {
            name,
            shape: Shape::of_pixels(pixels),
            sha256: sha256_hex(pixels.as_raw()),
        }
    }
}

/// Everything ingest learned and did, other than the page itself and the map to it.
#[derive(Clone, Debug, PartialEq)]
pub struct IngestReport {
    /// The format of the file.
    pub format: Format,
    /// The length of the file in bytes.
    pub input_bytes: u64,
    /// The SHA-256 of the file, when stage hashes were asked for.
    pub input_sha256: Option<String>,
    /// Which frame (page) of the file this is, from 0.
    pub frame: u32,
    /// How many frames the file holds.
    pub frames: u32,
    /// The decoded image as it is stored: before orientation, before conversion to grey.
    pub stored: Shape,
    /// What the file says about turning the image upright (applied; [`Orientation::Normal`] if it says
    /// nothing).
    pub orientation: Orientation,
    /// The resolution the file states, if any.
    pub density: Option<Density>,
    /// The size of the embedded colour profile, which is recorded and not applied.
    pub icc_bytes: Option<u64>,
    /// The size of the upright grey page before it was reduced to `max_page_pixels`, if it was.
    pub reduced_from: Option<Shape>,
    /// The block side of the illumination flattening, if the page was flattened.
    pub flattened_block: Option<u32>,
    /// The page is reduced by this whole number on each axis for the skew estimate (1: not reduced).
    pub analysis_factor: u32,
    /// The skew estimate, if one was made (deskewing on, page not blank).
    pub skew: Option<Skew>,
    /// The turn applied to the page, in degrees clockwise, if it was turned; the negative of the skew.
    pub rotated_degrees: Option<f64>,
    /// The quality of the page that is returned.
    pub quality: Quality,
    /// The page that is returned.
    pub page: Shape,
    /// What was odd: the decoder's warnings, then ingest's own (codes starting `ingest.`).
    pub warnings: Vec<Warning>,
    /// The intermediate images, in pipeline order, when stage hashes were asked for. The names, each
    /// present only if the step changed the image: `decoded` (as stored), `grey` (converted from
    /// colour), `oriented`, `reduced`, `flattened`, `analysis` (the reduced copy the skew is estimated
    /// on) and `page` (last, always).
    pub stages: Vec<Stage>,
}

fn number(value: f64) -> Json {
    Json::Number(value)
}

/// A count of bytes: far below 2^53, where an `f64` is exact.
#[allow(
    clippy::cast_precision_loss,
    reason = "byte counts stay far below 2^53"
)]
fn count64(n: u64) -> Json {
    Json::Number(n as f64)
}

impl IngestReport {
    /// The members of the JSON form of the result (see [`SCHEMA_ID`]) that come from the report; the
    /// order here is not the order written: the canonical writer sorts the keys.
    pub(crate) fn json_members(&self) -> Vec<(String, Json)> {
        let mut input = vec![
            ("bytes".to_owned(), count64(self.input_bytes)),
            ("format".to_owned(), Json::string(self.format.name())),
            ("frame".to_owned(), Json::count(self.frame)),
            ("frames".to_owned(), Json::count(self.frames)),
        ];
        if let Some(hash) = &self.input_sha256 {
            input.push(("sha256".to_owned(), Json::string(hash.as_str())));
        }
        let density = self.density.map_or(Json::Null, |d| {
            Json::Object(vec![
                ("x_dpi".to_owned(), number(d.x.get())),
                ("y_dpi".to_owned(), number(d.y.get())),
            ])
        });
        let mut members = vec![
            ("input".to_owned(), Json::Object(input)),
            ("stored".to_owned(), self.stored.json()),
            (
                "orientation".to_owned(),
                Json::count(u32::from(self.orientation.exif_value())),
            ),
            ("density".to_owned(), density),
            (
                "icc_bytes".to_owned(),
                self.icc_bytes.map_or(Json::Null, count64),
            ),
            (
                "reduced_from".to_owned(),
                self.reduced_from.map_or(Json::Null, Shape::json),
            ),
            (
                "flattened_block".to_owned(),
                self.flattened_block.map_or(Json::Null, Json::count),
            ),
            (
                "analysis_factor".to_owned(),
                Json::count(self.analysis_factor),
            ),
            ("skew".to_owned(), self.skew.map_or(Json::Null, skew_json)),
            (
                "rotated_degrees".to_owned(),
                self.rotated_degrees.map_or(Json::Null, number),
            ),
            ("quality".to_owned(), quality_json(&self.quality)),
            ("page".to_owned(), self.page.json()),
            (
                "warnings".to_owned(),
                Json::Array(self.warnings.iter().map(warning_json).collect()),
            ),
        ];
        if !self.stages.is_empty() {
            members.push((
                "stages".to_owned(),
                Json::Array(self.stages.iter().map(stage_json).collect()),
            ));
        }
        members
    }
}

fn skew_json(skew: Skew) -> Json {
    Json::Object(vec![
        ("angle_degrees".to_owned(), number(skew.angle_degrees)),
        ("confidence".to_owned(), number(skew.confidence)),
        ("peak_ratio".to_owned(), number(skew.peak_ratio)),
    ])
}

fn quality_json(q: &Quality) -> Json {
    Json::Object(vec![
        ("score".to_owned(), number(q.score)),
        (
            "flags".to_owned(),
            Json::Array(q.flags.names().into_iter().map(Json::string).collect()),
        ),
        ("contrast".to_owned(), number(q.contrast)),
        ("paper_level".to_owned(), number(q.paper_level)),
        ("ink_level".to_owned(), number(q.ink_level)),
        ("ink_fraction".to_owned(), number(q.ink_fraction)),
        ("black_clipped".to_owned(), number(q.black_clipped)),
        ("white_clipped".to_owned(), number(q.white_clipped)),
        ("blur_sigma".to_owned(), number(q.blur_sigma)),
        ("noise_sigma".to_owned(), number(q.noise_sigma)),
        ("unevenness".to_owned(), number(q.unevenness)),
        ("text_height".to_owned(), number(q.text_height)),
    ])
}

fn warning_json(warning: &Warning) -> Json {
    Json::Object(vec![
        ("code".to_owned(), Json::string(warning.code)),
        ("message".to_owned(), Json::string(warning.message.as_str())),
    ])
}

fn stage_json(stage: &Stage) -> Json {
    Json::Object(vec![
        ("name".to_owned(), Json::string(stage.name)),
        ("shape".to_owned(), stage.shape.json()),
        ("sha256".to_owned(), Json::string(stage.sha256.as_str())),
    ])
}
