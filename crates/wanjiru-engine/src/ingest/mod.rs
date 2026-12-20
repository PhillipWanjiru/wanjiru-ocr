//! Ingest: from the bytes of an image file to a page the recogniser can read.
//!
//! [`ingest`] is a function of the bytes and the [`IngestOptions`] and of nothing else (no file, no clock
//! except the optional deadline, no thread), so that the sandboxed worker can call it on untrusted bytes
//! and the library can call it in process, and the two give the same page, bit for bit.
//!
//! The steps, in order. Each is exact or deterministic; none uses a floating-point function whose result
//! differs between platforms (rotation uses the deterministic `sin_cos` of `wanjiru-math`).
//!
//! 1. **Decode** the frame asked for ([`wanjiru_codecs::decode_frame`]); a file that cannot be read is a
//!    typed `WNJ-E2xxx` error, never a panic.
//! 2. **Grey**: colour becomes luma (`to_grey`); the embedded colour profile is recorded, not applied.
//! 3. **Orient**: the EXIF (or TIFF, or PNG `eXIf`) orientation is applied once, exactly. It is applied to
//!    the grey page, which is three times fewer samples than the colour one and gives the same result,
//!    because both operations act on one pixel at a time.
//! 4. **Reduce** (only if `max_page_pixels` is set and exceeded): a box-filter reduction to at most that
//!    many pixels, before anything costly runs.
//! 5. **Assess** the page (`assess`): contrast, blur, noise, lighting, text height; the flags and score.
//! 6. **Flatten** the lighting (`flatten_illumination`) if the page is flagged uneven (or always, or
//!    never, as the options say).
//! 7. **Skew**: estimated on a copy reduced by the smallest whole number that brings it to a megapixel
//!    or less (the page itself if it is already that small); a blank page is not estimated.
//! 8. **Rotate** the page by the negative of the skew if the estimate is confident and large enough
//!    (bilinear, same canvas, the corners that come in filled with the paper level).
//! 9. **Assess again**, if the page was flattened or turned, so that the quality reported is the quality
//!    of the page returned.
//!
//! The map from the pixels of the file (the `source` frame) to the pixels of the page (the `page` frame)
//! is one affine step, the composition of the orientation, the reduction and the rotation, so that a box
//! found on the page can be carried back to the customer's original (ADR-004).

mod report;

use std::time::{Duration, Instant};

use wanjiru_codecs::{Decoded, Pixels, decode_frame, write};
use wanjiru_docir::{Chain, Json, to_canonical_string};
use wanjiru_imgproc::{
    Canvas, Filter, Interpolation, assess, estimate_skew, flatten_illumination, resize, rotate,
    to_grey,
};
use wanjiru_math::digest::sha256_hex;
use wanjiru_types::{Affine, ErrorKind, Page, Result, Source, WnjError, codes};

pub use report::{IngestReport, SCHEMA_ID, Shape, Stage};
// The types of the signatures below, so that a caller needs no other crate to use them.
pub use wanjiru_codecs::{Density, Format, Limits, Warning};
pub use wanjiru_imgproc::{Flags, Grey, Image, Orientation, Quality, Skew};

/// The copy the skew is estimated on has at most this many pixels (see step 7).
const ANALYSIS_PIXELS: u64 = 1_000_000;
/// The skew estimator needs this many pixels in each direction (`wanjiru-imgproc` refuses less).
const ANALYSIS_MIN_SIDE: u32 = 64;
/// The block side of the flattening is this fraction of the longer side of the page, within the range
/// below: 32 to 96 pixels suit text at 150 to 300 dpi (`wanjiru-imgproc`'s documentation).
const FLATTEN_BLOCK_DIVISOR: u32 = 40;
const FLATTEN_BLOCK_MIN: u32 = 32;
const FLATTEN_BLOCK_MAX: u32 = 96;
/// A skew estimate within this many degrees of the limit of the search is warned about.
const SKEW_LIMIT_MARGIN_DEGREES: f64 = 0.5;

/// What to do about uneven lighting.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum FlattenMode {
    /// Flatten a page whose quality flags say the lighting is uneven.
    Auto,
    /// Flatten every page.
    Always,
    /// Never flatten.
    Never,
}

/// How [`ingest`] runs. [`Default`] is what the engine uses.
#[derive(Clone, Debug, PartialEq)]
pub struct IngestOptions {
    /// Which frame (page) of the file to read, from 0.
    pub frame: u32,
    /// Resource limits of the decode, and the deadline of the whole run (checked between the steps, so
    /// the run overshoots it by at most one step).
    pub limits: Limits,
    /// Whether to flatten uneven lighting.
    pub flatten: FlattenMode,
    /// Whether to straighten a skewed page.
    pub deskew: bool,
    /// The largest skew looked for, in degrees, in `(0, 45]`.
    pub max_skew_degrees: f64,
    /// A skew smaller than this is left alone, in degrees: turning a page by less changes the picture
    /// (the interpolation softens it) more than it straightens it.
    pub min_skew_degrees: f64,
    /// A skew estimate below this confidence (`0..=1`) is not believed. On the corpus, estimates of
    /// 0.3 and more were right, and every wrong one had a confidence below 0.1.
    pub min_skew_confidence: f64,
    /// Reduce the page to at most this many pixels before anything else runs (`None`: keep the size).
    pub max_page_pixels: Option<u64>,
    /// Record the SHA-256 of the file and of every intermediate image in the report. Hashing a
    /// 3.87-megapixel page costs several milliseconds a time, so it is off by default.
    pub hash_stages: bool,
}

impl Default for IngestOptions {
    fn default() -> Self {
        Self {
            frame: 0,
            limits: Limits::default(),
            flatten: FlattenMode::Auto,
            deskew: true,
            max_skew_degrees: 15.0,
            min_skew_degrees: 0.1,
            min_skew_confidence: 0.3,
            max_page_pixels: None,
            hash_stages: false,
        }
    }
}

fn bad_option(message: String) -> WnjError {
    WnjError::new(codes::IMAGE_ARGUMENT, ErrorKind::InvalidInput, message)
}

impl IngestOptions {
    /// Refuse options that cannot mean anything, before any work is done.
    fn validate(&self) -> Result<()> {
        if !(self.max_skew_degrees > 0.0 && self.max_skew_degrees <= 45.0) {
            return Err(bad_option(format!(
                "the largest skew to search must be in (0, 45] degrees, not {}",
                self.max_skew_degrees
            )));
        }
        if !(self.min_skew_degrees >= 0.0 && self.min_skew_degrees.is_finite()) {
            return Err(bad_option(format!(
                "the smallest skew to correct must be a number of degrees, 0 or more, not {}",
                self.min_skew_degrees
            )));
        }
        if !(0.0..=1.0).contains(&self.min_skew_confidence) {
            return Err(bad_option(format!(
                "the least skew confidence to believe must be in [0, 1], not {}",
                self.min_skew_confidence
            )));
        }
        if self.max_page_pixels == Some(0) {
            return Err(bad_option(
                "the page must be allowed at least one pixel".to_owned(),
            ));
        }
        Ok(())
    }
}

/// The result of [`ingest`]: the page, where it came from, and what was found.
#[derive(Clone, Debug, PartialEq)]
pub struct Ingested {
    page: Image<Grey>,
    transform: Chain,
    report: IngestReport,
}

impl Ingested {
    /// The conditioned page: grey, upright, straightened, with the lighting evened out if it needed it.
    #[must_use]
    pub const fn page(&self) -> &Image<Grey> {
        &self.page
    }

    /// The page, taking ownership.
    #[must_use]
    pub fn into_page(self) -> Image<Grey> {
        self.page
    }

    /// The map from the `source` frame (the pixels of the file, as stored) to the `page` frame: one
    /// affine step. Boxes that DocIR keeps in source pixels are carried to the page with it, and back
    /// with its inverse.
    #[must_use]
    pub const fn transform(&self) -> &Chain {
        &self.transform
    }

    /// What ingest found and did.
    #[must_use]
    pub const fn report(&self) -> &IngestReport {
        &self.report
    }

    /// The page as a PNG file (uncompressed, so that it is exact and quick to make).
    #[must_use]
    pub fn page_png(&self) -> Vec<u8> {
        write::png(&self.page, Orientation::Normal)
    }

    /// Everything but the pixels as JSON (see [`SCHEMA_ID`]): the report, and under `transform` the map
    /// from the file's pixels to the page's, in the form DocIR keeps chains in.
    #[must_use]
    pub fn to_json(&self) -> Json {
        let mut members = self.report.json_members();
        members.push(("schema".to_owned(), Json::string(SCHEMA_ID)));
        members.push(("transform".to_owned(), self.transform.to_json()));
        Json::Object(members)
    }

    /// The canonical JSON text (RFC 8785) of [`to_json`](Self::to_json): the same bytes on every
    /// platform, so that a hash of them identifies the result.
    ///
    /// # Errors
    ///
    /// Only if a number in the report is not finite, which ingest does not produce.
    pub fn to_canonical_json(&self) -> Result<String> {
        to_canonical_string(&self.to_json())
    }
}

/// The deadline of a run.
struct Clock {
    started: Instant,
    limit: Option<Duration>,
}

impl Clock {
    fn check(&self, after: &str) -> Result<()> {
        // No `if let ... && ...`: let chains need Rust 1.88 and the declared minimum is 1.85.
        match self.limit {
            Some(limit) if self.started.elapsed() > limit => Err(WnjError::new(
                codes::DEADLINE,
                ErrorKind::ResourceLimit,
                format!("ingest took longer than {limit:?} (after {after})"),
            )),
            _ => Ok(()),
        }
    }
}

/// The smallest whole number by which to reduce a page of `width x height` so that the copy has at most
/// [`ANALYSIS_PIXELS`] pixels, but not so far that a side falls below [`ANALYSIS_MIN_SIDE`].
fn analysis_factor(width: u32, height: u32) -> u32 {
    let pixels = u64::from(width) * u64::from(height);
    let mut factor = 1_u32;
    while pixels / (u64::from(factor) * u64::from(factor)) > ANALYSIS_PIXELS {
        factor += 1;
    }
    factor.min((width.min(height) / ANALYSIS_MIN_SIDE).max(1))
}

/// The size a page of `width x height` is reduced to so that it has at most `limit` pixels: the same
/// shape, each side rounded down (so the product is at most `limit`), at least one pixel.
fn reduced_size(width: u32, height: u32, limit: u64) -> (u32, u32) {
    let pixels = u64::from(width) * u64::from(height);
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "pixel counts are below 2^28, exact in an f64; the sides are below 2^28 and positive"
    )]
    let side = |n: u32, ratio: f64| ((f64::from(n) * ratio).floor() as u32).max(1);
    #[allow(clippy::cast_precision_loss, reason = "pixel counts are below 2^28")]
    let scale = (limit as f64 / pixels as f64).sqrt();
    (side(width, scale), side(height, scale))
}

/// The side of the blocks of the illumination flattening for a page of `width x height`.
fn flatten_block(width: u32, height: u32) -> u32 {
    (width.max(height) / FLATTEN_BLOCK_DIVISOR).clamp(FLATTEN_BLOCK_MIN, FLATTEN_BLOCK_MAX)
}

/// The state of one run: what to record on the way.
struct Run<'a> {
    options: &'a IngestOptions,
    clock: Clock,
    warnings: Vec<Warning>,
    stages: Vec<Stage>,
}

/// What the reduction step gives back: the page, the map into it, and the size it had before, if it
/// was reduced.
type Reduction = (Image<Grey>, Affine<Page, Page>, Option<Shape>);

impl Run<'_> {
    /// Record an intermediate image if stage hashes were asked for.
    fn record(&mut self, name: &'static str, img: &Image<Grey>) {
        if self.options.hash_stages {
            self.stages.push(Stage::of(name, img));
        }
    }

    /// Step 2.
    fn grey(&mut self, pixels: Pixels) -> Result<Image<Grey>> {
        match pixels {
            Pixels::Grey(img) => Ok(img),
            Pixels::Rgb(img) => {
                let grey = to_grey(&img)?;
                drop(img);
                self.record("grey", &grey);
                self.clock.check("the conversion to grey")?;
                Ok(grey)
            }
        }
    }

    /// Step 3: the page upright, and the map from the stored pixels to it.
    fn orient(
        &mut self,
        grey: Image<Grey>,
        orientation: Orientation,
        stored: Shape,
    ) -> Result<(Image<Grey>, Affine<Source, Page>)> {
        let to_page = orientation.affine::<Source, Page>(stored.width, stored.height);
        if orientation == Orientation::Normal {
            return Ok((grey, to_page));
        }
        let upright = orientation.apply(&grey)?;
        drop(grey);
        self.record("oriented", &upright);
        self.clock.check("the orientation")?;
        Ok((upright, to_page))
    }

    /// Step 4.
    fn reduce(&mut self, grey: Image<Grey>) -> Result<Reduction> {
        let Some(limit) = self.options.max_page_pixels else {
            return Ok((grey, Affine::identity(), None));
        };
        if grey.pixel_count() <= limit {
            return Ok((grey, Affine::identity(), None));
        }
        let before = Shape::of(&grey);
        let (width, height) = reduced_size(grey.width(), grey.height(), limit);
        let (reduced, scale) = resize::<Grey, Page, Page>(&grey, width, height, Filter::Box)?;
        drop(grey);
        self.record("reduced", &reduced);
        self.clock.check("the reduction")?;
        Ok((reduced, scale, Some(before)))
    }

    /// Step 6: the page, flattened or not, and the block it was flattened with.
    fn flatten(
        &mut self,
        grey: Image<Grey>,
        first: &Quality,
    ) -> Result<(Image<Grey>, Option<u32>)> {
        let wanted = match self.options.flatten {
            FlattenMode::Auto => first.flags.contains(Flags::UNEVEN_ILLUMINATION),
            FlattenMode::Always => true,
            FlattenMode::Never => false,
        };
        if !wanted {
            return Ok((grey, None));
        }
        let block = flatten_block(grey.width(), grey.height());
        let flat = flatten_illumination(&grey, block)?;
        drop(grey);
        self.record("flattened", &flat);
        self.clock.check("the flattening")?;
        Ok((flat, Some(block)))
    }

    /// Step 7: the skew of the page, from a reduced copy; `None` if skew is not to be looked for.
    fn skew(&mut self, grey: &Image<Grey>, first: &Quality) -> Result<(Option<Skew>, u32)> {
        let factor = analysis_factor(grey.width(), grey.height());
        if !self.options.deskew || first.flags.contains(Flags::BLANK) {
            return Ok((None, factor));
        }
        let max = self.options.max_skew_degrees;
        let skew = if factor == 1 {
            estimate_skew(grey, max)?
        } else {
            let (width, height) = (
                (grey.width() / factor).max(1),
                (grey.height() / factor).max(1),
            );
            let (copy, _) = resize::<Grey, Page, Page>(grey, width, height, Filter::Box)?;
            self.record("analysis", &copy);
            estimate_skew(&copy, max)?
        };
        self.clock.check("the skew estimate")?;
        if skew.confidence >= self.options.min_skew_confidence
            && skew.angle_degrees.abs() >= max - SKEW_LIMIT_MARGIN_DEGREES
        {
            self.warnings.push(Warning::new(
                "ingest.skew-at-limit",
                format!(
                    "the skew, {:.2} degrees, is at the edge of the {max} degrees searched; the page may be turned further",
                    skew.angle_degrees
                ),
            ));
        }
        Ok((Some(skew), factor))
    }

    /// Step 8: the page turned by `degrees`, and the map into the turned page.
    fn turn(
        &mut self,
        grey: Image<Grey>,
        degrees: f64,
        fill: u8,
    ) -> Result<(Image<Grey>, Affine<Page, Page>)> {
        let (turned, map) = rotate::<Grey, Page, Page>(
            &grey,
            degrees,
            Interpolation::Bilinear,
            Canvas::Keep,
            fill,
        )?;
        drop(grey);
        self.clock.check("the rotation")?;
        Ok((turned, map))
    }
}

/// The turn to apply for a skew estimate, in degrees clockwise: the negative of the skew, if the
/// estimate is believed and large enough to be worth correcting.
fn turn_for(skew: Skew, options: &IngestOptions) -> Option<f64> {
    let believed = skew.confidence >= options.min_skew_confidence;
    let worth_it = skew.angle_degrees.abs() >= options.min_skew_degrees;
    (believed && worth_it).then_some(-skew.angle_degrees)
}

/// The grey level the corners brought in by a turn are filled with: the paper.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the value is rounded and limited to 0..=255 first"
)]
fn paper_fill(quality: &Quality, flattened: bool) -> u8 {
    if flattened {
        255 // flattening brings the paper to 255 wherever it was
    } else {
        quality.paper_level.round().clamp(0.0, 255.0) as u8
    }
}

/// Turn the bytes of an image file into a page.
///
/// The steps are in the module documentation. The result carries the page, the map from the file's
/// pixels to the page's, and a report of what was found and done.
///
/// # Errors
///
/// A file that cannot be decoded is `WNJ-E2001` to `WNJ-E2008` (see `docs/errors.md`; the codes of the
/// decoders), a decode or step that outlasts `options.limits.deadline` is `WNJ-E2011`, an option that
/// cannot mean anything is `WNJ-E1009`, and an image that cannot be had in memory is `WNJ-E1008`.
pub fn ingest(bytes: &[u8], options: &IngestOptions) -> Result<Ingested> {
    options.validate()?;
    let mut run = Run {
        options,
        clock: Clock {
            started: Instant::now(),
            limit: options.limits.deadline,
        },
        warnings: Vec::new(),
        stages: Vec::new(),
    };

    let decoded = decode_frame(bytes, &options.limits, options.frame)?;
    run.clock.check("the decode")?;
    let Decoded {
        pixels,
        format,
        orientation,
        icc,
        density,
        frame,
        frames,
        warnings,
    } = decoded;
    run.warnings = warnings;
    let stored = Shape::of_pixels(&pixels);
    if options.hash_stages {
        run.stages.push(Stage::of_pixels("decoded", &pixels));
    }
    let input_sha256 = options.hash_stages.then(|| sha256_hex(bytes));

    let grey = run.grey(pixels)?;
    let (grey, upright) = run.orient(grey, orientation, stored)?;
    let (grey, scale, reduced_from) = run.reduce(grey)?;
    let first = assess(&grey)?;
    run.clock.check("the first assessment")?;
    let (grey, flattened_block) = run.flatten(grey, &first)?;
    let (skew, analysis_factor) = run.skew(&grey, &first)?;
    let turn = skew.and_then(|s| turn_for(s, options));

    let (page, rotation) = match turn {
        Some(degrees) => {
            let fill = paper_fill(&first, flattened_block.is_some());
            let (page, map) = run.turn(grey, degrees, fill)?;
            (page, map)
        }
        None => (grey, Affine::identity()),
    };
    // The measures of the first assessment hold for the page returned only if nothing changed it.
    let quality = if flattened_block.is_none() && turn.is_none() {
        first
    } else {
        let quality = assess(&page)?;
        run.clock.check("the final assessment")?;
        quality
    };
    run.record("page", &page);

    let mut transform = Chain::starting_in::<Source>();
    transform.push_affine(&upright.then(&scale).then(&rotation))?;
    let report = IngestReport {
        format,
        input_bytes: bytes.len() as u64,
        input_sha256,
        frame,
        frames,
        stored,
        orientation,
        density,
        icc_bytes: icc.map(|profile| profile.len() as u64),
        reduced_from,
        flattened_block,
        analysis_factor,
        skew,
        rotated_degrees: turn,
        quality,
        page: Shape::of(&page),
        warnings: run.warnings,
        stages: run.stages,
    };
    Ok(Ingested {
        page,
        transform,
        report,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_analysis_copy_is_a_megapixel_or_less() {
        // (width, height, factor)
        for (w, h, k) in [
            (1_000, 720, 1),   // 0.72 MP
            (1_000, 1_000, 1), // exactly 1 MP
            (1_001, 1_000, 2), // just over
            (1_654, 2_339, 2), // A4 at 200 dpi, 3.87 MP: 0.97 MP at half the size
            (4_000, 3_000, 4), // 12 MP: 3 would leave 1.33 MP
            (8_192, 8_192, 9), // 67 MP
            (100_000, 40, 1),  // a strip: not reduced below 64 pixels a side
            (30_000, 200, 3),  // 6 MP, but 200 / 64 limits the factor to 3
        ] {
            assert_eq!(analysis_factor(w, h), k, "{w} x {h}");
        }
    }

    #[test]
    fn a_reduced_page_fits_the_limit_and_keeps_its_shape() {
        for (w, h, limit) in [
            (4_000, 3_000, 4_000_000_u64),
            (1_654, 2_339, 1_000_000),
            (10, 10, 1),
            (7, 3, 5),
        ] {
            let (rw, rh) = reduced_size(w, h, limit);
            assert!(rw >= 1 && rh >= 1);
            assert!(
                u64::from(rw) * u64::from(rh) <= limit.max(1),
                "{w} x {h} to {limit}: {rw} x {rh}"
            );
            // Rounding down loses less than a pixel on each side of the ideal ratio.
            let ideal = (limit as f64 / (f64::from(w) * f64::from(h))).sqrt();
            assert!(
                (f64::from(rw) - f64::from(w) * ideal) > -1.0 - 1e-9,
                "{w} x {h}: {rw}"
            );
            assert!(
                (f64::from(rh) - f64::from(h) * ideal) > -1.0 - 1e-9,
                "{w} x {h}: {rh}"
            );
        }
    }

    #[test]
    fn the_flatten_block_follows_the_page_within_its_range() {
        assert_eq!(flatten_block(1_000, 720), 32);
        assert_eq!(flatten_block(1_654, 2_339), 58);
        assert_eq!(flatten_block(4_000, 3_000), 96);
        assert_eq!(flatten_block(10, 10), 32);
    }

    #[test]
    fn options_that_mean_nothing_are_refused_before_any_work() {
        let bad: [IngestOptions; 7] = [
            IngestOptions {
                max_skew_degrees: 0.0,
                ..IngestOptions::default()
            },
            IngestOptions {
                max_skew_degrees: 46.0,
                ..IngestOptions::default()
            },
            IngestOptions {
                max_skew_degrees: f64::NAN,
                ..IngestOptions::default()
            },
            IngestOptions {
                min_skew_degrees: -1.0,
                ..IngestOptions::default()
            },
            IngestOptions {
                min_skew_confidence: 1.5,
                ..IngestOptions::default()
            },
            IngestOptions {
                min_skew_confidence: f64::NAN,
                ..IngestOptions::default()
            },
            IngestOptions {
                max_page_pixels: Some(0),
                ..IngestOptions::default()
            },
        ];
        for options in bad {
            let error = ingest(b"", &options).expect_err("refused");
            assert_eq!(error.code(), codes::IMAGE_ARGUMENT, "{options:?}");
        }
        assert!(IngestOptions::default().validate().is_ok());
    }

    #[test]
    fn what_is_not_an_image_is_a_typed_error() {
        let error = ingest(b"not an image at all", &IngestOptions::default()).expect_err("refused");
        assert_eq!(error.code().to_string(), "WNJ-E2001");
    }

    #[test]
    fn a_skew_is_corrected_only_if_it_is_believed_and_large_enough() {
        let options = IngestOptions::default();
        let skew = |angle_degrees, confidence| Skew {
            angle_degrees,
            confidence,
            peak_ratio: 2.0,
        };
        assert_eq!(turn_for(skew(2.3, 0.9), &options), Some(-2.3));
        assert_eq!(turn_for(skew(-7.0, 0.31), &options), Some(7.0));
        assert_eq!(turn_for(skew(2.3, 0.29), &options), None, "not believed");
        assert_eq!(
            turn_for(skew(0.09, 0.9), &options),
            None,
            "too small to be worth a turn"
        );
        assert_eq!(
            turn_for(skew(-0.1, 0.9), &options),
            Some(0.1),
            "the limits are inclusive"
        );
    }

    #[test]
    fn the_paper_fills_the_corners() {
        let mut q = tiny_quality();
        q.paper_level = 231.6;
        assert_eq!(paper_fill(&q, false), 232);
        assert_eq!(paper_fill(&q, true), 255);
        q.paper_level = 400.0;
        assert_eq!(paper_fill(&q, false), 255);
    }

    #[test]
    fn the_clock_stops_a_run_that_outlasts_its_deadline() {
        let none = Clock {
            started: Instant::now(),
            limit: None,
        };
        assert!(none.check("anything").is_ok());
        let generous = Clock {
            started: Instant::now(),
            limit: Some(Duration::from_secs(3600)),
        };
        assert!(generous.check("anything").is_ok());
        let spent = Clock {
            started: Instant::now(),
            limit: Some(Duration::from_millis(1)),
        };
        std::thread::sleep(Duration::from_millis(20));
        let error = spent.check("the test").expect_err("out of time");
        assert_eq!(error.code(), codes::DEADLINE);
        assert!(error.to_string().contains("the test"), "{error}");
    }

    fn tiny_quality() -> Quality {
        let page = Image::<Grey>::filled(8, 8, 255).expect("a valid size");
        assess(&page).expect("assessed")
    }
}
