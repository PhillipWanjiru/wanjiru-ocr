//! The operations against independent programs: Pillow, OpenCV, SciPy, scikit-image, and brute-force
//! NumPy programs written from the definitions. The vectors are in `tests/golden/`, written by
//! `tools/oracles/make_imgproc_vectors.py`; see `crates/wanjiru-imgproc/CONTRACT.md` for what each is
//! compared with and how closely.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::cast_possible_truncation,
    reason = "a test reports failures by panicking; the casts take bytes out of values below 256"
)]

mod common;

use common::cases;
use wanjiru_imgproc::resample::{Filter, resize};
use wanjiru_imgproc::rotate::{Canvas, Interpolation, rotate};
use wanjiru_imgproc::{
    Connectivity, Grey, Image, Rgb, binarise, box_blur, close, dilate, distance_squared, erode,
    gaussian_blur, grey, label_components, open,
};
use wanjiru_math::digest::sha256_hex;
use wanjiru_types::{Page, Source};

#[test]
fn to_grey_equals_pillow_on_every_colour() {
    let all = cases(include_str!("golden/grey.txt"));
    let digest = all
        .iter()
        .find(|c| c.name == "all-colours")
        .expect("the exhaustive case")
        .text("sha256")
        .to_string();
    // The 4096 x 4096 image of all 2^24 colours, blue varying fastest, converted and hashed.
    let mut grey_image = Vec::with_capacity(1 << 24);
    for rgb in 0..(1_u32 << 24) {
        grey_image.push(grey::luma((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8));
    }
    assert_eq!(sha256_hex(&grey_image), digest);
    let mut n = 0;
    for c in all.iter().filter(|c| c.name.starts_with("random-")) {
        let img = Image::<Rgb>::from_raw(c.uint("w"), c.uint("h"), c.bytes("in").to_vec()).unwrap();
        assert_eq!(
            grey::to_grey(&img).unwrap().as_raw(),
            c.bytes("out"),
            "{}",
            c.name
        );
        n += 1;
    }
    assert!(n >= 10);
}

#[test]
fn resize_equals_pillow_bit_for_bit() {
    let mut n = 0;
    for c in cases(include_str!("golden/resize.txt")) {
        let (w, h, ow, oh) = (c.uint("w"), c.uint("h"), c.uint("ow"), c.uint("oh"));
        let filter = match c.text("filter") {
            "nearest" => Filter::Nearest,
            "box" => Filter::Box,
            "bilinear" => Filter::Bilinear,
            "bicubic" => Filter::Bicubic,
            other => panic!("unknown filter {other}"),
        };
        let got = if c.text("mode") == "L" {
            let img = Image::<Grey>::from_raw(w, h, c.bytes("in").to_vec()).unwrap();
            resize::<Grey, Source, Page>(&img, ow, oh, filter)
                .unwrap()
                .0
                .into_raw()
        } else {
            let img = Image::<Rgb>::from_raw(w, h, c.bytes("in").to_vec()).unwrap();
            resize::<Rgb, Source, Page>(&img, ow, oh, filter)
                .unwrap()
                .0
                .into_raw()
        };
        assert_eq!(
            got,
            c.bytes("out"),
            "{} ({w}x{h} -> {ow}x{oh}, {})",
            c.name,
            c.text("filter")
        );
        n += 1;
    }
    assert!(n >= 90, "cases run: {n}");
}

#[test]
fn otsu_is_the_exact_lowest_maximiser_and_agrees_with_opencv_and_scikit_image() {
    let (mut n, mut unique) = (0, 0);
    for c in cases(include_str!("golden/otsu.txt")) {
        let img =
            Image::<Grey>::from_raw(c.uint("w"), c.uint("h"), c.bytes("in").to_vec()).unwrap();
        let t = binarise::otsu_threshold(&img);
        // The exact rational maximiser, lowest of any plateau.
        assert_eq!(u32::from(t), c.uint("exact"), "{}", c.name);
        // When the maximiser is unique both libraries find it too; otherwise they pick a member of the
        // plateau by the rounding of their arithmetic (the generator checked that they did).
        if c.uint("plateau") == 1 {
            assert_eq!(u32::from(t), c.uint("opencv"), "{} (OpenCV)", c.name);
            assert_eq!(u32::from(t), c.uint("skimage"), "{} (scikit-image)", c.name);
            unique += 1;
        }
        n += 1;
    }
    assert!(
        n >= 100 && unique >= 60,
        "cases {n}, with a unique maximiser {unique}"
    );
}

#[test]
fn sauvola_equals_the_definition_with_clipped_windows() {
    let mut n = 0;
    for c in cases(include_str!("golden/sauvola.txt")) {
        let img =
            Image::<Grey>::from_raw(c.uint("w"), c.uint("h"), c.bytes("in").to_vec()).unwrap();
        let got = binarise::sauvola(&img, c.uint("window"), c.float("k"), c.float("r")).unwrap();
        assert_eq!(
            got.as_raw(),
            c.bytes("out"),
            "{} (window {}, k {}, r {})",
            c.name,
            c.uint("window"),
            c.float("k"),
            c.float("r")
        );
        n += 1;
    }
    assert!(n >= 60);
}

#[test]
fn rotate_equals_the_documented_algorithm_that_scipy_and_opencv_confirm() {
    // The reference is the algorithm in the module documentation written in NumPy; the generator checked
    // it against SciPy's exact bilinear affine transform (at most 1 level apart) and OpenCV's warpAffine
    // (at most 1 level apart here, 4 allowed) on every pixel whose four taps are inside the source, which
    // pins the direction of the angle, the centre and the canvas.
    let mut n = 0;
    for c in cases(include_str!("golden/rotate.txt")) {
        let img =
            Image::<Grey>::from_raw(c.uint("w"), c.uint("h"), c.bytes("in").to_vec()).unwrap();
        let canvas = if c.text("canvas") == "keep" {
            Canvas::Keep
        } else {
            Canvas::Expand
        };
        let interp = if c.text("interp") == "nearest" {
            Interpolation::Nearest
        } else {
            Interpolation::Bilinear
        };
        let (out, _) = rotate::<Grey, Source, Page>(
            &img,
            c.float("angle"),
            interp,
            canvas,
            c.uint("fill") as u8,
        )
        .unwrap();
        assert_eq!(
            (out.width(), out.height()),
            (c.uint("ow"), c.uint("oh")),
            "{} size",
            c.name
        );
        assert_eq!(
            out.as_raw(),
            c.bytes("out"),
            "{} (angle {}, {}, {})",
            c.name,
            c.text("angle"),
            c.text("canvas"),
            c.text("interp")
        );
        n += 1;
    }
    assert!(n >= 100, "cases run: {n}");
}

fn grey_image(c: &common::Case) -> Image<Grey> {
    Image::<Grey>::from_raw(c.uint("w"), c.uint("h"), c.bytes("in").to_vec()).unwrap()
}

#[test]
fn gaussian_blur_equals_the_exact_integer_program_and_stays_within_a_level_of_scipy() {
    // The reference is the same arithmetic written in NumPy (16-bit kernel from 60-digit decimals, rows to
    // 8 bits of fraction, columns to 8 bits). The generator checked it against SciPy's float
    // `gaussian_filter` (at most 1 level apart) and, for kernels up to 65 taps, OpenCV's `GaussianBlur`
    // (at most 2 apart; its own kernel has 8 bits). The cases include images far smaller than the kernel.
    let mut n = 0;
    for c in cases(include_str!("golden/blur.txt"))
        .iter()
        .filter(|c| c.name.starts_with("blur-"))
    {
        let got = gaussian_blur(&grey_image(c), c.float("sigma")).unwrap();
        assert_eq!(
            got.as_raw(),
            c.bytes("out"),
            "{} (sigma {}, {}x{})",
            c.name,
            c.text("sigma"),
            c.uint("w"),
            c.uint("h")
        );
        n += 1;
    }
    assert!(n >= 70, "cases run: {n}");
}

#[test]
fn box_blur_equals_the_clipped_window_mean_rounded_half_up() {
    // The reference is the definition in integers; SciPy's `uniform_filter` and (for windows that are not a
    // power of two pixels) OpenCV's `boxFilter` agree on every pixel whose window is inside the image and
    // whose mean is not an exact half.
    let mut n = 0;
    for c in cases(include_str!("golden/box.txt")) {
        let got = box_blur(&grey_image(&c), c.uint("wx"), c.uint("wy")).unwrap();
        assert_eq!(
            got.as_raw(),
            c.bytes("out"),
            "{} (window {}x{}, image {}x{})",
            c.name,
            c.uint("wx"),
            c.uint("wy"),
            c.uint("w"),
            c.uint("h")
        );
        n += 1;
    }
    assert!(n >= 90, "cases run: {n}");
}

#[test]
fn morphology_equals_the_definition_opencv_and_scipy_for_every_window() {
    // Erosion and dilation: the definition, OpenCV's `erode`/`dilate` with the anchor at the window's
    // centre-by-integer-division, and SciPy's `minimum_filter`/`maximum_filter` agree on every pixel. Opening
    // and closing: the second step uses the reflected window, which OpenCV reproduces with the mirrored anchor.
    let mut n = 0;
    for c in cases(include_str!("golden/morph.txt")) {
        let img = grey_image(&c);
        let (wx, wy) = (c.uint("wx"), c.uint("wy"));
        let what = format!(
            "{} (window {wx}x{wy}, image {}x{})",
            c.name,
            c.uint("w"),
            c.uint("h")
        );
        assert_eq!(
            erode(&img, wx, wy).unwrap().as_raw(),
            c.bytes("erode"),
            "erode {what}"
        );
        assert_eq!(
            dilate(&img, wx, wy).unwrap().as_raw(),
            c.bytes("dilate"),
            "dilate {what}"
        );
        assert_eq!(
            open(&img, wx, wy).unwrap().as_raw(),
            c.bytes("open"),
            "open {what}"
        );
        assert_eq!(
            close(&img, wx, wy).unwrap().as_raw(),
            c.bytes("close"),
            "close {what}"
        );
        n += 1;
    }
    assert!(n >= 100, "cases run: {n}");
}

#[test]
fn components_equal_the_flood_fill_that_scipy_opencv_and_scikit_image_confirm() {
    // Labels: numbered by the first pixel in raster order, which SciPy and scikit-image give exactly and
    // OpenCV gives for four-connectivity (for eight it finds the same components and numbers them in its
    // own order; the generator compared after renumbering). Statistics: from the label image in NumPy, and
    // OpenCV's area, bounding box and centroid agree.
    let (mut n, mut components) = (0, 0);
    for c in cases(include_str!("golden/components.txt")) {
        let connectivity = if c.uint("connectivity") == 8 {
            Connectivity::Eight
        } else {
            Connectivity::Four
        };
        let labelling = label_components(&grey_image(&c), connectivity).unwrap();
        let what = format!(
            "{} ({}-connected, {}x{})",
            c.name,
            c.uint("connectivity"),
            c.uint("w"),
            c.uint("h")
        );
        assert_eq!(labelling.count(), c.uint("count") as usize, "count {what}");
        assert_eq!(labelling.labels(), c.words("out32"), "labels {what}");
        let stats = c.words("stats32");
        assert_eq!(stats.len(), 7 * labelling.count(), "statistics {what}");
        for (k, (component, want)) in labelling
            .components()
            .iter()
            .zip(stats.chunks_exact(7))
            .enumerate()
        {
            let got = [
                component.area,
                component.x_min,
                component.y_min,
                component.x_max,
                component.y_max,
                u32::try_from(component.sum_x).unwrap(),
                u32::try_from(component.sum_y).unwrap(),
            ];
            assert_eq!(got, want, "component {} of {what}", k + 1);
        }
        components += labelling.count();
        n += 1;
    }
    assert!(
        n >= 100 && components >= 1000,
        "cases {n}, components {components}"
    );
}

#[test]
fn squared_distances_equal_the_exhaustive_search_that_scipy_and_opencv_confirm() {
    let mut n = 0;
    for c in cases(include_str!("golden/distance.txt")) {
        let map = distance_squared(&grey_image(&c)).unwrap();
        assert_eq!(
            map.squared(),
            c.words("out32"),
            "{} ({}x{})",
            c.name,
            c.uint("w"),
            c.uint("h")
        );
        assert_eq!(map.max_squared(), c.uint("max"), "{} maximum", c.name);
        n += 1;
    }
    assert!(n >= 80, "cases run: {n}");
}
