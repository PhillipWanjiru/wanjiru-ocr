//! Ingest on the pages of the real-glyph corpus and on pictures whose geometry is known.
//!
//! What is checked here is what ingest adds to the operations it calls (they have their own oracles in
//! `wanjiru-imgproc` and `wanjiru-codecs`): the decisions (turn, flatten, reduce), the order of the
//! steps, and above all the bookkeeping: that the map from the pixels of the file to the pixels of the
//! page says where a mark of the file really ended up.

use std::fs;
use std::time::Duration;

use wanjiru_codecs::{Limits, Pixels, decode, decode_frame, write};
use wanjiru_engine::ingest::{
    Flags, FlattenMode, Grey, Image, IngestOptions, Ingested, Orientation, ingest,
};
use wanjiru_imgproc::{Canvas, Interpolation, estimate_skew, rotate, to_grey};
use wanjiru_math::digest::sha256_hex;
use wanjiru_types::Page;

mod common;
use common::{ALL, MARK_CENTRE, Rng, centroid, corpora, file, glyph, lined_page};

/// The grey samples of a file, as a decoder and `to_grey` give them.
fn grey_of(bytes: &[u8]) -> Image<Grey> {
    match decode(bytes, &Limits::default()).expect("decodes").pixels {
        Pixels::Grey(grey) => grey,
        Pixels::Rgb(rgb) => to_grey(&rgb).expect("converts"),
    }
}

fn default_ingest(bytes: &[u8]) -> Ingested {
    ingest(bytes, &IngestOptions::default()).expect("ingests")
}

/// The rows of the corpus manifest of one kind: `(name, value)`.
fn rows(kind: &str) -> Vec<(String, String)> {
    let manifest = fs::read_to_string(corpora().join("glyphs/manifest.tsv")).expect("the manifest");
    manifest
        .lines()
        .filter(|line| !line.starts_with('#') && !line.starts_with("name"))
        .filter_map(|line| {
            let f: Vec<&str> = line.split('\t').collect();
            (f[1] == kind).then(|| (f[0].to_owned(), f[4].to_owned()))
        })
        .collect()
}

fn stage_names(out: &Ingested) -> Vec<&'static str> {
    out.report().stages.iter().map(|s| s.name).collect()
}

fn hashed() -> IngestOptions {
    IngestOptions {
        hash_stages: true,
        ..IngestOptions::default()
    }
}

// ------------------------------------------------------------------------------------ the corpus

#[test]
fn skewed_pages_are_turned_back_and_small_skews_are_left_alone() {
    let skewed = rows("skew");
    assert_eq!(skewed.len(), 53);
    let (mut turned, mut left) = (0, 0);
    for (name, value) in skewed {
        let truth: f64 = value.parse().expect("an angle");
        let bytes = glyph(&name);
        let out = default_ingest(&bytes);
        let report = out.report();
        let skew = report.skew.expect("a page of text has a skew estimate");
        assert!(
            (skew.angle_degrees - truth).abs() <= 0.05,
            "{name}: estimated {} for {truth}",
            skew.angle_degrees
        );
        if let Some(turn) = report.rotated_degrees {
            turned += 1;
            assert!(
                (turn + truth).abs() <= 0.05,
                "{name}: turned by {turn} for {truth}"
            );
            let again = estimate_skew(out.page(), 15.0).expect("estimated");
            assert!(
                again.angle_degrees.abs() <= 0.06,
                "{name}: {} degrees are left after the turn",
                again.angle_degrees
            );
        } else {
            left += 1;
            assert!(
                truth.abs() <= 0.15,
                "{name}: {truth} degrees were not corrected"
            );
            assert_eq!(
                out.page(),
                &grey_of(&bytes),
                "{name}: a page that needs nothing changes"
            );
        }
    }
    // The corpus has 9 skews under a tenth of a degree (0.05 and 0.07) and 44 above.
    assert_eq!((turned, left), (44, 9));
}

#[test]
fn a_page_that_needs_nothing_comes_back_as_it_was() {
    for name in [
        "base-letter",
        "base-invoice",
        "base-paragraphs",
        "qbase-letter",
    ] {
        let bytes = glyph(name);
        let out = ingest(&bytes, &hashed()).expect("ingests");
        assert_eq!(out.page(), &grey_of(&bytes), "{name}");
        assert_eq!(out.report().rotated_degrees, None);
        assert_eq!(out.report().flattened_block, None);
        assert_eq!(out.transform().map_point(123.4, 56.7), Some((123.4, 56.7)));
        // Nothing changed the picture, so there are two stages and they are the same picture.
        assert_eq!(stage_names(&out), ["decoded", "page"]);
        assert_eq!(out.report().stages[0].sha256, out.report().stages[1].sha256);
    }
}

#[test]
fn lighting_is_flattened_when_the_page_is_flagged_and_not_otherwise() {
    for name in [
        "q-letter-ramp-0.6",
        "q-invoice-vignette-0.7",
        "q-receipt-ramp-0.4",
    ] {
        let bytes = glyph(name);
        let out = ingest(&bytes, &hashed()).expect("ingests");
        assert_eq!(out.report().flattened_block, Some(32), "{name}");
        assert_eq!(
            stage_names(&out),
            ["decoded", "flattened", "page"],
            "{name}"
        );
        assert!(
            !out.report()
                .quality
                .flags
                .contains(Flags::UNEVEN_ILLUMINATION),
            "{name}: the page returned is still flagged uneven"
        );
        let never = IngestOptions {
            flatten: FlattenMode::Never,
            ..IngestOptions::default()
        };
        let left = ingest(&bytes, &never).expect("ingests");
        assert_eq!(left.report().flattened_block, None);
        assert!(
            left.report()
                .quality
                .flags
                .contains(Flags::UNEVEN_ILLUMINATION),
            "{name}: without flattening the page is flagged uneven"
        );
        assert!(left.report().quality.unevenness > out.report().quality.unevenness);
    }
    // An evenly lit page, or a mild ramp that is under the flag, is left alone; `Always` flattens it.
    for name in ["base-letter", "q-letter-ramp-0.2"] {
        let bytes = glyph(name);
        assert_eq!(
            default_ingest(&bytes).report().flattened_block,
            None,
            "{name}"
        );
        let always = IngestOptions {
            flatten: FlattenMode::Always,
            ..IngestOptions::default()
        };
        assert_eq!(
            ingest(&bytes, &always)
                .expect("ingests")
                .report()
                .flattened_block,
            Some(32)
        );
    }
}

#[test]
fn a_blank_page_is_not_looked_at_for_skew() {
    for name in ["q-blank-white", "q-blank-black", "q-blank-specks"] {
        let out = default_ingest(&glyph(name));
        assert!(out.report().quality.flags.contains(Flags::BLANK), "{name}");
        assert_eq!(out.report().skew, None, "{name}");
        assert_eq!(out.report().rotated_degrees, None, "{name}");
    }
}

#[test]
fn the_decisions_follow_the_options() {
    let bytes = glyph("skew-letter-m5.00");
    let base = IngestOptions::default();
    let off = ingest(
        &bytes,
        &IngestOptions {
            deskew: false,
            ..base.clone()
        },
    )
    .expect("ingests");
    assert_eq!(
        (off.report().skew, off.report().rotated_degrees),
        (None, None)
    );
    assert_eq!(off.page(), &grey_of(&bytes));

    let small_only = IngestOptions {
        min_skew_degrees: 10.0,
        ..base.clone()
    };
    let kept = ingest(&bytes, &small_only).expect("ingests");
    assert!(kept.report().skew.is_some());
    assert_eq!(
        kept.report().rotated_degrees,
        None,
        "5 degrees is under the 10 asked for"
    );

    // A sparse page is estimated with a confidence of about 0.4: believed by default, not at 0.5.
    let sparse = glyph("skew-sparse-m3.10");
    assert!(default_ingest(&sparse).report().rotated_degrees.is_some());
    let strict = IngestOptions {
        min_skew_confidence: 0.5,
        ..base.clone()
    };
    assert_eq!(
        ingest(&sparse, &strict)
            .expect("ingests")
            .report()
            .rotated_degrees,
        None
    );

    // The search stops at the limit: a 9.8 degree skew is outside 5 degrees, so what comes out is not
    // trusted into a turn of 9.8.
    let narrow = IngestOptions {
        max_skew_degrees: 5.0,
        ..base
    };
    let out = ingest(&glyph("skew-letter-m9.80"), &narrow).expect("ingests");
    assert!(
        out.report()
            .rotated_degrees
            .is_none_or(|turn| turn.abs() <= 5.0)
    );
}

#[test]
fn a_skew_near_the_edge_of_the_search_comes_with_a_warning() {
    // 9.8 degrees is inside the default limit of 15 by far, but within half a degree of a limit of 10:
    // the true skew may lie beyond the edge of what was searched, so the report says so.
    let bytes = glyph("skew-letter-m9.80");
    let roomy = default_ingest(&bytes);
    assert!(
        roomy.report().warnings.is_empty(),
        "{:?}",
        roomy.report().warnings
    );
    let tight = IngestOptions {
        max_skew_degrees: 10.0,
        ..IngestOptions::default()
    };
    let out = ingest(&bytes, &tight).expect("ingests");
    let codes: Vec<&str> = out.report().warnings.iter().map(|w| w.code).collect();
    assert_eq!(codes, ["ingest.skew-at-limit"]);
    // It is a warning, not a refusal: the page is still turned back.
    assert!(out.report().rotated_degrees.is_some());
    // A page with a small skew is not warned about, whatever the limit.
    let gentle = ingest(&glyph("skew-letter-p2.60"), &tight).expect("ingests");
    assert!(gentle.report().warnings.is_empty());
}

#[test]
fn a_large_page_is_reduced_on_request_and_the_chain_scales() {
    let bytes = glyph("bench-a4-200dpi");
    let full = default_ingest(&bytes);
    let (w, h) = (full.page().width(), full.page().height());
    assert_eq!((w, h), (1654, 2339));
    assert_eq!(full.report().analysis_factor, 2);
    assert_eq!(full.report().reduced_from, None);

    let options = IngestOptions {
        max_page_pixels: Some(1_000_000),
        hash_stages: true,
        ..IngestOptions::default()
    };
    let small = ingest(&bytes, &options).expect("ingests");
    let (rw, rh) = (small.page().width(), small.page().height());
    assert!(u64::from(rw) * u64::from(rh) <= 1_000_000, "{rw} x {rh}");
    assert!(
        u64::from(rw + 1) * u64::from(rh + 1) > 1_000_000,
        "{rw} x {rh}: reduced further than asked"
    );
    assert_eq!(
        small.report().reduced_from.map(|s| (s.width, s.height)),
        Some((w, h))
    );
    assert_eq!(
        small.report().analysis_factor,
        1,
        "a megapixel page is its own analysis copy"
    );
    assert_eq!(stage_names(&small), ["decoded", "reduced", "page"]);
    // The map is a scale: the corners of the file go to the corners of the page.
    let (x, y) = small
        .transform()
        .map_point(f64::from(w), f64::from(h))
        .expect("maps");
    assert!(
        (x - f64::from(rw)).abs() < 1e-9 && (y - f64::from(rh)).abs() < 1e-9,
        "({x}, {y})"
    );
    assert_eq!(small.transform().map_point(0.0, 0.0), Some((0.0, 0.0)));
}

// ------------------------------------------------------------------- pictures with known geometry

#[test]
fn the_chain_carries_a_mark_from_the_file_to_the_page() {
    for angle in [3.2, -6.5] {
        // The upright page, skewed by `angle` degrees; the mark rides with it.
        let (skewed, turn) = rotate::<Grey, Page, Page>(
            &lined_page(),
            angle,
            Interpolation::Bilinear,
            Canvas::Keep,
            255,
        )
        .expect("rotates");
        let mark = turn.apply_f64(MARK_CENTRE.0, MARK_CENTRE.1);
        for orientation in ALL {
            // What a camera stores so that `orientation` brings it back upright.
            let stored = orientation.inverse().apply(&skewed).expect("turns");
            let to_stored = orientation
                .inverse()
                .affine::<Page, Page>(skewed.width(), skewed.height());
            let (sx, sy) = to_stored.apply_f64(mark.0, mark.1);
            let bytes = write::png(&stored, orientation);

            let out = default_ingest(&bytes);
            let report = out.report();
            assert_eq!(report.orientation, orientation);
            let applied = report
                .rotated_degrees
                .expect("the skew is large enough to turn");
            assert!(
                (applied + angle).abs() <= 0.05,
                "{orientation:?} {angle}: turned by {applied}"
            );
            // The page is straight, whichever way the file was stored.
            let again = estimate_skew(out.page(), 15.0).expect("estimated");
            assert!(
                again.angle_degrees.abs() <= 0.06,
                "{orientation:?} {angle}: {again:?}"
            );
            // And the map says where the mark went: measure it.
            let (ex, ey) = out.transform().map_point(sx, sy).expect("maps");
            let (mx, my) = centroid(out.page(), ex, ey, 24.0);
            assert!(
                (mx - ex).abs() <= 0.75 && (my - ey).abs() <= 0.75,
                "{orientation:?} {angle}: the map says ({ex:.2}, {ey:.2}), the mark is at ({mx:.2}, {my:.2})"
            );
            // The map can be undone.
            let back = out.transform().inverse().expect("inverts");
            let (bx, by) = back.map_point(ex, ey).expect("maps");
            assert!(
                (bx - sx).abs() < 1e-6 && (by - sy).abs() < 1e-6,
                "({bx}, {by}) for ({sx}, {sy})"
            );
        }
    }
}

#[test]
fn orientation_alone_is_exact_and_the_map_says_where_every_pixel_went() {
    // 37 x 23 is below the 64 rows the skew estimate needs, so only the orientation acts.
    let (width, height) = (37_u32, 23_u32);
    let mut rng = Rng(0xFEED);
    let samples = (0..width * height)
        .map(|_| (rng.next() >> 56) as u8)
        .collect();
    let stored = Image::<Grey>::from_raw(width, height, samples).expect("a valid size");
    for orientation in ALL {
        let out = default_ingest(&write::png(&stored, orientation));
        assert_eq!(
            out.page(),
            &orientation.apply(&stored).expect("turns"),
            "{orientation:?}"
        );
        assert_eq!(
            out.report().skew.map(|s| s.confidence),
            Some(0.0),
            "{orientation:?}"
        );
        assert_eq!(out.report().rotated_degrees, None);
        for y in 0..height {
            for x in 0..width {
                let (nx, ny) = orientation.map_pixel(x, y, width, height);
                let (mx, my) = out
                    .transform()
                    .map_point(f64::from(x) + 0.5, f64::from(y) + 0.5)
                    .expect("maps");
                assert!(
                    (mx - (f64::from(nx) + 0.5)).abs() < 1e-9
                        && (my - (f64::from(ny) + 0.5)).abs() < 1e-9,
                    "{orientation:?}: ({x}, {y}) went to ({mx}, {my}), not ({nx}, {ny})"
                );
            }
        }
    }
}

// ------------------------------------------------------------------------------- files and errors

#[test]
fn every_frame_of_a_tiff_is_a_page_and_the_report_says_which() {
    let bytes = file("tiff/frames-orientation-per-frame.tif");
    let first = decode(&bytes, &Limits::default()).expect("decodes");
    assert!(
        first.frames >= 2,
        "the file is meant to have several frames"
    );
    for frame in 0..first.frames {
        let options = IngestOptions {
            frame,
            ..IngestOptions::default()
        };
        let out = ingest(&bytes, &options).expect("ingests");
        let direct = decode_frame(&bytes, &Limits::default(), frame).expect("decodes");
        let report = out.report();
        assert_eq!((report.frame, report.frames), (frame, first.frames));
        assert_eq!(report.orientation, direct.orientation);
        let (w, h) = direct
            .orientation
            .output_size(direct.pixels.width(), direct.pixels.height());
        assert_eq!(
            (out.page().width(), out.page().height()),
            (w, h),
            "frame {frame}"
        );
    }
    let past = IngestOptions {
        frame: first.frames,
        ..IngestOptions::default()
    };
    let error = ingest(&bytes, &past).expect_err("no such frame");
    let direct = decode_frame(&bytes, &Limits::default(), first.frames).expect_err("no such frame");
    assert_eq!(error.code(), direct.code());
}

#[test]
fn colour_files_are_converted_and_what_the_file_says_is_reported() {
    let bytes = file("jpeg/meta-exif-dpi-and-orient.jpg");
    let direct = decode(&bytes, &Limits::default()).expect("decodes");
    let out = ingest(&bytes, &hashed()).expect("ingests");
    let report = out.report();
    assert_eq!(report.format.name(), "jpeg");
    assert_eq!(report.orientation, direct.orientation);
    assert_eq!(report.density, direct.density);
    assert!(report.density.is_some() && report.orientation != Orientation::Normal);
    assert_eq!(report.input_bytes, bytes.len() as u64);
    assert_eq!(
        report.input_sha256.as_deref(),
        Some(sha256_hex(&bytes).as_str())
    );
    assert_eq!(report.stored.width, direct.pixels.width());
    // The grey page is the luma of the decoded samples, turned upright.
    let grey = match &direct.pixels {
        Pixels::Rgb(rgb) => to_grey(rgb).expect("converts"),
        Pixels::Grey(grey) => grey.clone(),
    };
    let upright = direct.orientation.apply(&grey).expect("turns");
    let names = stage_names(&out);
    assert_eq!(names.first(), Some(&"decoded"));
    assert_eq!(names.last(), Some(&"page"));
    if report.stored.channels == 3 {
        assert_eq!(names[1], "grey");
        assert_eq!(report.stages[1].sha256, sha256_hex(grey.as_raw()));
    }
    // Hashing is of the samples, nothing else: what `hashlib.sha256(image.tobytes())` gives.
    assert_eq!(report.stages[0].sha256, sha256_hex(direct.pixels.as_raw()));
    if report.rotated_degrees.is_none() && report.flattened_block.is_none() {
        assert_eq!(out.page(), &upright);
    }
}

#[test]
fn what_cannot_be_read_is_the_decoders_error() {
    let garbage =
        ingest(b"definitely not an image", &IngestOptions::default()).expect_err("refused");
    assert_eq!(garbage.code().to_string(), "WNJ-E2001");

    let bytes = glyph("base-letter");
    let cut = &bytes[..bytes.len() / 2];
    let direct = decode(cut, &Limits::default()).expect_err("truncated");
    let error = ingest(cut, &IngestOptions::default()).expect_err("truncated");
    assert_eq!(error.code(), direct.code());

    let small = IngestOptions {
        limits: Limits {
            max_pixels: 1_000,
            ..Limits::default()
        },
        ..IngestOptions::default()
    };
    let direct = decode(&bytes, &small.limits).expect_err("too many pixels");
    assert_eq!(
        ingest(&bytes, &small).expect_err("too many pixels").code(),
        direct.code()
    );

    let late = IngestOptions {
        limits: Limits {
            deadline: Some(Duration::ZERO),
            ..Limits::default()
        },
        ..IngestOptions::default()
    };
    let error = ingest(&glyph("bench-a4-200dpi"), &late).expect_err("out of time");
    assert_eq!(error.code().to_string(), "WNJ-E2011");
}

#[test]
fn a_run_is_a_function_of_its_inputs() {
    for name in [
        "skew-invoice-p2.60",
        "q-letter-vignette-0.7",
        "bench-a4-200dpi",
    ] {
        let bytes = glyph(name);
        let (a, b) = (
            ingest(&bytes, &hashed()).expect("ingests"),
            ingest(&bytes, &hashed()).expect("ingests"),
        );
        assert_eq!(a, b, "{name}");
        assert_eq!(
            a.to_canonical_json().expect("writes"),
            b.to_canonical_json().expect("writes")
        );
    }
}

#[test]
fn the_page_can_be_written_and_read_back() {
    let out = default_ingest(&glyph("skew-letter-m2.30"));
    let again = decode(&out.page_png(), &Limits::default()).expect("decodes");
    assert_eq!(again.pixels, Pixels::Grey(out.page().clone()));
    assert_eq!(again.orientation, Orientation::Normal);
}

#[test]
fn the_corners_a_turn_brings_in_are_paper() {
    for name in ["skew-letter-m9.80", "skew-invoice-p7.30", "skew-id-m5.00"] {
        let out = default_ingest(&glyph(name));
        assert!(out.report().rotated_degrees.is_some(), "{name}");
        let page = out.page();
        let paper = out.report().quality.paper_level;
        let (w, h) = (page.width() as usize, page.height());
        for (x, y) in [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)] {
            let value = f64::from(page.row(y)[x]);
            assert!(
                (value - paper).abs() <= 8.0,
                "{name}: corner ({x}, {y}) is {value}, the paper {paper}"
            );
        }
    }
}

#[test]
fn the_result_is_canonical_json_that_says_what_the_page_and_the_map_are() {
    use wanjiru_docir::{parse, to_canonical_string};

    let out = ingest(&glyph("skew-invoice-p2.60"), &hashed()).expect("ingests");
    let text = out.to_canonical_json().expect("writes");
    let json = parse(&text).expect("reads back");
    assert_eq!(
        to_canonical_string(&json).expect("writes"),
        text,
        "canonical text is a fixed point"
    );
    let get = |value: &wanjiru_docir::Json, key: &str| -> wanjiru_docir::Json {
        match value {
            wanjiru_docir::Json::Object(members) => members
                .iter()
                .find(|(k, _)| k == key)
                .unwrap_or_else(|| panic!("no member {key} in {text}"))
                .1
                .clone(),
            other => panic!("{other:?} is not an object"),
        }
    };
    assert_eq!(
        get(&json, "schema"),
        wanjiru_docir::Json::string("wanjiru.ingest/0")
    );
    let page = get(&json, "page");
    assert_eq!(
        get(&page, "width"),
        wanjiru_docir::Json::count(out.page().width())
    );
    assert_eq!(
        get(&page, "height"),
        wanjiru_docir::Json::count(out.page().height())
    );
    let transform = get(&json, "transform");
    // Members are kept sorted once parsed, so compare the canonical texts, not the trees.
    assert_eq!(
        to_canonical_string(&transform).expect("writes"),
        to_canonical_string(&out.transform().to_json()).expect("writes")
    );
    // The member names are the documented ones, and the stages carry the hashes.
    let wanjiru_docir::Json::Object(members) = &json else {
        panic!("an object")
    };
    let names: Vec<&str> = members.iter().map(|(k, _)| k.as_str()).collect();
    for key in [
        "analysis_factor",
        "density",
        "flattened_block",
        "icc_bytes",
        "input",
        "orientation",
        "page",
        "quality",
        "reduced_from",
        "rotated_degrees",
        "schema",
        "skew",
        "stages",
        "stored",
        "transform",
        "warnings",
    ] {
        assert!(names.contains(&key), "no member {key}: {names:?}");
    }
    assert_eq!(names.len(), 16, "{names:?}");
}
