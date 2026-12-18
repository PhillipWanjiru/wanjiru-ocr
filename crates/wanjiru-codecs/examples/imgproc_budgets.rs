//! Measures `B-imgproc-01` to `B-imgproc-15` and prints the tables of `docs/budgets.md`.
//!
//! ```text
//! cargo run --release -p wanjiru-codecs --example imgproc_budgets
//! ```
//!
//! The input is the real-glyph page of the corpus (`tests/corpora/glyphs/bench-a4-200dpi.png`, A4 at
//! 200 dpi, 1,654 x 2,339 = 3.87 megapixels), a copy at half the size, and the page binarised.
//!
//! **Time** is the median of nine runs after two warm-ups, in milliseconds per megapixel of the input (of
//! the output for the upscaling row), beside the target that was set before anything was measured.
//!
//! **Scratch** is the memory an operation allocates beyond its input and its output, at the peak, in bytes
//! per pixel. Each row is run in a fresh process (this program starts itself with `--scratch`): the process
//! runs the row once on a small synthetic page, so that the code it needs is resident and counted before
//! the measurement, reads its input from a file, and runs the row on it; the peak is the growth of the
//! resident set (`VmHWM` of `/proc/self/status`, reset by `/proc/self/clear_refs`) minus the output and
//! minus what a process that runs nothing grows by. Allocation is not counted one call at a time: the
//! figure is what the process had resident, read in kilobytes. This works on Linux only; elsewhere the
//! scratch column is left out.

#![forbid(unsafe_code)]
#![allow(
    clippy::print_stdout,
    clippy::print_stderr,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "this program's job is to print what it measured; sizes are far below 2^52 pixels"
)]

use std::fmt::Write as _;
use std::fs;
use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use wanjiru_codecs::{Limits, Pixels, decode};
use wanjiru_imgproc::resample::{Filter, resize};
use wanjiru_imgproc::rotate::{Canvas, Interpolation, rotate};
use wanjiru_imgproc::{
    Connectivity, Grey, Image, Rgb, assess, binarise, box_blur, dilate, distance_squared, erode,
    estimate_skew, flatten_illumination, gaussian_blur, label_components, to_grey,
};
use wanjiru_types::{Page, Source};

type Outcome<T> = Result<T, Box<dyn std::error::Error>>;

/// Which image a row is run on.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
enum Input {
    /// The colour page (the grey page with a fixed tint).
    Colour,
    /// The grey page, 3.87 MP.
    Page,
    /// The grey page at half the size on each axis, 0.97 MP.
    Half,
    /// The grey page binarised at Otsu's level.
    Binary,
}

impl Input {
    const ALL: [Self; 4] = [Self::Colour, Self::Page, Self::Half, Self::Binary];

    fn file(self) -> &'static str {
        match self {
            Self::Colour => "colour.raw",
            Self::Page => "page.raw",
            Self::Half => "half.raw",
            Self::Binary => "binary.raw",
        }
    }
}

/// The images of a run.
struct Images {
    colour: Image<Rgb>,
    page: Image<Grey>,
    half: Image<Grey>,
    binary: Image<Grey>,
}

impl Images {
    fn raw(&self, input: Input) -> (u32, u32, &[u8]) {
        match input {
            Input::Colour => (
                self.colour.width(),
                self.colour.height(),
                self.colour.as_raw(),
            ),
            Input::Page => (self.page.width(), self.page.height(), self.page.as_raw()),
            Input::Half => (self.half.width(), self.half.height(), self.half.as_raw()),
            Input::Binary => (
                self.binary.width(),
                self.binary.height(),
                self.binary.as_raw(),
            ),
        }
    }

    fn from_page(page: Image<Grey>) -> Outcome<Self> {
        let mut colour = Image::<Rgb>::new(page.width(), page.height())?;
        // A fixed warm tint: the paper is a little yellow, the ink a little brown.
        for (px, &v) in colour.as_raw_mut().chunks_exact_mut(3).zip(page.as_raw()) {
            px.copy_from_slice(&[v, v - (v >> 4), v - (v >> 3)]);
        }
        let half = half_size(&page)?;
        let binary = binarise::threshold(&page, binarise::otsu_threshold(&page))?;
        Ok(Self {
            colour,
            page,
            half,
            binary,
        })
    }
}

fn half_size(page: &Image<Grey>) -> Outcome<Image<Grey>> {
    let (w, h) = (page.width().div_ceil(2), page.height().div_ceil(2));
    Ok(resize::<Grey, Source, Page>(page, w, h, Filter::Box)?.0)
}

/// What a row is: the order is the order of the table.
struct Spec {
    id: &'static str,
    what: &'static str,
    input: Input,
    /// Time per megapixel of the output instead of the input.
    per_output: bool,
    /// Target, milliseconds per megapixel (`B-imgproc-15`: milliseconds in all).
    target_ms: f64,
    /// Target, scratch bytes per pixel.
    target_scratch: f64,
}

const SPECS: [Spec; 16] = [
    Spec {
        id: "B-imgproc-01",
        what: "`to_grey`, RGB page",
        input: Input::Colour,
        per_output: false,
        target_ms: 1.5,
        target_scratch: 0.0,
    },
    Spec {
        id: "B-imgproc-02",
        what: "`resize`, Box, half the size",
        input: Input::Page,
        per_output: false,
        target_ms: 3.0,
        target_scratch: 0.5,
    },
    Spec {
        id: "B-imgproc-03",
        what: "`resize`, Bilinear, twice the size (per MP of output)",
        input: Input::Half,
        per_output: true,
        target_ms: 4.0,
        target_scratch: 0.5,
    },
    Spec {
        id: "B-imgproc-04",
        what: "`gaussian_blur`, sigma 2",
        input: Input::Page,
        per_output: false,
        target_ms: 25.0,
        target_scratch: 2.0,
    },
    Spec {
        id: "B-imgproc-05",
        what: "`box_blur`, 31 x 31",
        input: Input::Page,
        per_output: false,
        target_ms: 8.0,
        target_scratch: 2.0,
    },
    Spec {
        id: "B-imgproc-06a",
        what: "`erode`, 31 x 31",
        input: Input::Page,
        per_output: false,
        target_ms: 12.0,
        target_scratch: 1.0,
    },
    Spec {
        id: "B-imgproc-06b",
        what: "`dilate`, 31 x 31",
        input: Input::Page,
        per_output: false,
        target_ms: 12.0,
        target_scratch: 1.0,
    },
    Spec {
        id: "B-imgproc-07",
        what: "`sauvola`, window 31",
        input: Input::Page,
        per_output: false,
        target_ms: 25.0,
        target_scratch: 16.0,
    },
    Spec {
        id: "B-imgproc-08",
        what: "`otsu_threshold` and `threshold`",
        input: Input::Page,
        per_output: false,
        target_ms: 2.0,
        target_scratch: 0.0,
    },
    Spec {
        id: "B-imgproc-09",
        what: "`label_components`, eight-connected, binarised page",
        input: Input::Binary,
        per_output: false,
        target_ms: 10.0,
        target_scratch: 2.0,
    },
    Spec {
        id: "B-imgproc-10",
        what: "`distance_squared`, binarised page",
        input: Input::Binary,
        per_output: false,
        target_ms: 20.0,
        target_scratch: 4.0,
    },
    Spec {
        id: "B-imgproc-11",
        what: "`rotate`, Bilinear, 3 degrees, same canvas",
        input: Input::Page,
        per_output: false,
        target_ms: 7.0,
        target_scratch: 0.0,
    },
    Spec {
        id: "B-imgproc-12",
        what: "`flatten_illumination`, block 32",
        input: Input::Page,
        per_output: false,
        target_ms: 12.0,
        target_scratch: 1.5,
    },
    Spec {
        id: "B-imgproc-13",
        what: "`estimate_skew`, 15 degrees, half-size page",
        input: Input::Half,
        per_output: false,
        target_ms: 12.0,
        target_scratch: 1.0,
    },
    Spec {
        id: "B-imgproc-14",
        what: "`assess`, half-size page",
        input: Input::Half,
        per_output: false,
        target_ms: 10.0,
        target_scratch: 1.0,
    },
    Spec {
        id: "B-imgproc-15",
        what: "the chain on the full page (total ms)",
        input: Input::Colour,
        per_output: false,
        target_ms: 70.0,
        target_scratch: 10.0,
    },
];

/// Runs one row once and returns the size of what it produced, in bytes.
fn run(id: &str, images: &Images) -> Outcome<usize> {
    let page = &images.page;
    let bytes = |img: &Image<Grey>| img.as_raw().len();
    Ok(match id {
        "B-imgproc-01" => bytes(&black_box(to_grey(&images.colour)?)),
        "B-imgproc-02" => bytes(&black_box(half_size(page)?)),
        "B-imgproc-03" => {
            let (w, h) = (images.half.width() * 2, images.half.height() * 2);
            bytes(&black_box(
                resize::<Grey, Source, Page>(&images.half, w, h, Filter::Bilinear)?.0,
            ))
        }
        "B-imgproc-04" => bytes(&black_box(gaussian_blur(page, 2.0)?)),
        "B-imgproc-05" => bytes(&black_box(box_blur(page, 31, 31)?)),
        "B-imgproc-06a" => bytes(&black_box(erode(page, 31, 31)?)),
        "B-imgproc-06b" => bytes(&black_box(dilate(page, 31, 31)?)),
        "B-imgproc-07" => bytes(&black_box(binarise::sauvola(page, 31, 0.34, 128.0)?)),
        "B-imgproc-08" => bytes(&black_box(binarise::threshold(
            page,
            binarise::otsu_threshold(page),
        )?)),
        "B-imgproc-09" => {
            let labelling = black_box(label_components(&images.binary, Connectivity::Eight)?);
            labelling.labels().len() * 4 + size_of_val(labelling.components())
        }
        "B-imgproc-10" => black_box(distance_squared(&images.binary)?).squared().len() * 4,
        "B-imgproc-11" => {
            let (out, _) = rotate::<Grey, Source, Page>(
                page,
                3.0,
                Interpolation::Bilinear,
                Canvas::Keep,
                255,
            )?;
            bytes(&black_box(out))
        }
        "B-imgproc-12" => bytes(&black_box(flatten_illumination(page, 32)?)),
        "B-imgproc-13" => {
            black_box(estimate_skew(&images.half, 15.0)?);
            0
        }
        "B-imgproc-14" => {
            black_box(assess(&images.half)?);
            0
        }
        "B-imgproc-15" => chain(&images.colour)?.0,
        other => return Err(format!("no row {other}").into()),
    })
}

/// The chain: the page as colour to grey, a copy at half the size, the skew and the quality measured on
/// the copy, the page turned by 3 degrees (every page is skewed in the worst case). Returns the size of
/// the result and the time of each step in seconds.
fn chain(colour: &Image<Rgb>) -> Outcome<(usize, [f64; 5])> {
    let mut times = [0.0; 5];
    let mut lap = |slot: usize, start: Instant| times[slot] = start.elapsed().as_secs_f64();
    let t = Instant::now();
    let grey = to_grey(colour)?;
    lap(0, t);
    let t = Instant::now();
    let half = half_size(&grey)?;
    lap(1, t);
    let t = Instant::now();
    let skew = black_box(estimate_skew(&half, 15.0)?);
    lap(2, t);
    let t = Instant::now();
    black_box(assess(&half)?);
    lap(3, t);
    let t = Instant::now();
    let angle = if skew.angle_degrees.abs() < 3.0 {
        3.0
    } else {
        skew.angle_degrees
    };
    let (turned, _) =
        rotate::<Grey, Source, Page>(&grey, -angle, Interpolation::Bilinear, Canvas::Keep, 255)?;
    let size = black_box(turned).as_raw().len();
    lap(4, t);
    Ok((size, times))
}

fn median(mut seconds: Vec<f64>) -> f64 {
    seconds.sort_by(f64::total_cmp);
    let n = seconds.len();
    if n % 2 == 1 {
        seconds[n / 2]
    } else {
        0.5 * (seconds[n / 2 - 1] + seconds[n / 2])
    }
}

/// Median seconds of `runs` runs after `warm_up` unmeasured ones, and the fastest and the slowest.
fn time(
    warm_up: usize,
    runs: usize,
    mut work: impl FnMut() -> Outcome<()>,
) -> Outcome<(f64, f64, f64)> {
    for _ in 0..warm_up {
        work()?;
    }
    let mut seconds = Vec::with_capacity(runs);
    for _ in 0..runs {
        let start = Instant::now();
        work()?;
        seconds.push(start.elapsed().as_secs_f64());
    }
    let (fastest, slowest) = (
        seconds.iter().copied().fold(f64::INFINITY, f64::min),
        seconds.iter().copied().fold(0.0, f64::max),
    );
    Ok((median(seconds), fastest, slowest))
}

/// A number of `/proc/self/status`, in KiB.
fn status_kib(field: &str) -> Option<usize> {
    let status = fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|l| l.starts_with(field))?;
    line.split_whitespace().nth(1)?.parse().ok()
}

/// Runs a row once on a small synthetic page of text-like bars, so that the code it needs has been
/// loaded (the resident set counts those file-backed pages when they are first touched) before the
/// baseline is read. What the run allocates is freed again, and the real input is read afterwards.
fn warm_up(id: &str) -> Outcome<()> {
    let (width, height) = (256_u32, 256_u32);
    let mut data = vec![235_u8; (width * height) as usize];
    for y in (0..height).filter(|y| y % 16 < 6) {
        for x in 16..240 {
            data[(y * width + x) as usize] = 20;
        }
    }
    let tiny = Images::from_page(Image::<Grey>::from_raw(width, height, data)?)?;
    // A row that cannot run on so small a page still has touched its code; the result does not matter.
    let _ = run(id, &tiny);
    Ok(())
}

/// The child: warms up, reads its input, runs the row once, prints `baseline_kib peak_kib output_bytes`.
/// The row `null` does nothing, to measure what the process grows by when no operation is run.
fn child(args: &[String]) -> Outcome<()> {
    let [id, dir, width, height] = args else {
        return Err("usage: --scratch ID DIR WIDTH HEIGHT".into());
    };
    let (width, height): (u32, u32) = (width.parse()?, height.parse()?);
    // Only the input the row needs is read; the others are empty stand-ins.
    let mut images = Images {
        colour: Image::<Rgb>::new(1, 1)?,
        page: Image::<Grey>::new(1, 1)?,
        half: Image::<Grey>::new(1, 1)?,
        binary: Image::<Grey>::new(1, 1)?,
    };
    if id != "null" {
        let spec = SPECS.iter().find(|s| s.id == id).ok_or("unknown row")?;
        warm_up(id)?;
        let bytes = fs::read(Path::new(dir).join(spec.input.file()))?;
        match spec.input {
            Input::Colour => images.colour = Image::<Rgb>::from_raw(width, height, bytes)?,
            Input::Page => images.page = Image::<Grey>::from_raw(width, height, bytes)?,
            Input::Half => images.half = Image::<Grey>::from_raw(width, height, bytes)?,
            Input::Binary => images.binary = Image::<Grey>::from_raw(width, height, bytes)?,
        }
    }
    let baseline = status_kib("VmRSS").ok_or("no /proc/self/status")?;
    // Writing 5 to clear_refs makes VmHWM the current resident size again (Linux 4.0 and later).
    let _ = fs::write("/proc/self/clear_refs", "5");
    let produced = if id == "null" { 0 } else { run(id, &images)? };
    let peak = status_kib("VmHWM").ok_or("no VmHWM")?;
    println!("{baseline} {peak} {produced}");
    Ok(())
}

/// Starts this program for one row and returns how far the resident set grew beyond the output, in bytes.
fn growth(id: &str, dir: &Path, width: u32, height: u32) -> Option<f64> {
    let exe = std::env::current_exe().ok()?;
    let out = Command::new(exe)
        .args([
            "--scratch",
            id,
            &dir.to_string_lossy(),
            &width.to_string(),
            &height.to_string(),
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        eprintln!(
            "{id}: scratch child failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut numbers = text.split_whitespace().map(|t| t.parse::<f64>().ok());
    let (baseline, peak, produced) = (numbers.next()??, numbers.next()??, numbers.next()??);
    Some((peak - baseline) * 1024.0 - produced)
}

fn machine() -> String {
    let cpu = fs::read_to_string("/proc/cpuinfo")
        .ok()
        .and_then(|t| {
            t.lines()
                .find(|l| l.starts_with("model name"))
                .map(|l| l.split(':').nth(1).unwrap_or("").trim().to_owned())
        })
        .unwrap_or_else(|| "unknown CPU".to_owned());
    let cores = std::thread::available_parallelism().map_or(0, std::num::NonZero::get);
    format!(
        "{cpu}, {cores} cores, {} {}",
        std::env::consts::OS,
        std::env::consts::ARCH
    )
}

/// How many times the whole set is measured, one round after the other, so that a quiet or a busy
/// minute of the machine does not decide a row.
const ROUNDS: usize = 5;
/// A scratch figure is judged with this much room (bytes per pixel), about forty kilobytes for the
/// page: the resident set is read in kilobytes, and the figure is net of a process that runs nothing.
const SCRATCH_ROOM: f64 = 0.01;

fn verdict(met: bool) -> &'static str {
    if met { "met" } else { "**missed**" }
}

fn main() -> Outcome<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--scratch") {
        return child(&args[2..]);
    }
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/corpora/glyphs/bench-a4-200dpi.png");
    let decoded = decode(&fs::read(&path)?, &Limits::default())?;
    let page = match decoded.pixels {
        Pixels::Grey(g) => g,
        Pixels::Rgb(c) => to_grey(&c)?,
    };
    let images = Images::from_page(page)?;
    println!("machine: {}", machine());
    println!(
        "page {} x {} = {:.3} MP, half-size {} x {} = {:.3} MP; {ROUNDS} rounds of nine runs\n",
        images.page.width(),
        images.page.height(),
        megapixels_of(&images, Input::Page),
        images.half.width(),
        images.half.height(),
        megapixels_of(&images, Input::Half)
    );

    let dir = std::env::temp_dir().join(format!("wanjiru-imgproc-budgets-{}", std::process::id()));
    fs::create_dir_all(&dir)?;
    for input in Input::ALL {
        fs::write(dir.join(input.file()), images.raw(input).2)?;
    }

    // Time: the median of nine runs for each row, in each round.
    let mut rounds: Vec<Vec<f64>> = vec![Vec::new(); SPECS.len()];
    let names = [
        "`to_grey`",
        "`resize`, Box, by a half",
        "`estimate_skew`",
        "`assess`",
        "`rotate`, Bilinear",
    ];
    let mut steps: Vec<Vec<f64>> = vec![Vec::new(); names.len()];
    for round in 0..ROUNDS {
        for (spec, medians) in SPECS.iter().zip(&mut rounds) {
            let (median_s, _, _) = time(2, 9, || run(spec.id, &images).map(|_| ()))?;
            medians.push(median_s * 1e3 / time_basis(&images, spec));
        }
        for run_number in 0..11 {
            let (_, times) = chain(&images.colour)?;
            if run_number >= 2 {
                for (all, t) in steps.iter_mut().zip(times) {
                    all.push(t * 1e3);
                }
            }
        }
        eprintln!("round {} of {ROUNDS} done", round + 1);
    }

    // Scratch: one fresh process per row, net of a process that runs nothing.
    let nothing = growth("null", &dir, 1, 1);
    let mut table = String::from(
        "| ID | What | Target | Median of the rounds | Rounds, fastest to slowest | Rounds that met it | Time | Target B/px | Scratch B/px | Scratch |\n|---|---|---|---|---|---|---|---|---|---|\n",
    );
    for (spec, medians) in SPECS.iter().zip(rounds) {
        let (width, height, _) = images.raw(spec.input);
        let rounds_met = medians.iter().filter(|&&m| m <= spec.target_ms).count();
        let (fastest, slowest) = (
            medians.iter().copied().fold(f64::INFINITY, f64::min),
            medians.iter().copied().fold(0.0, f64::max),
        );
        let m = median(medians);
        let net = growth(spec.id, &dir, width, height)
            .zip(nothing)
            .map(|(g, n)| ((g - n).max(0.0)) / pixels_for_scratch(&images, spec));
        let (scratch_text, scratch_verdict) = match net {
            Some(s) => (
                format!("{s:.3}"),
                verdict(s <= spec.target_scratch + SCRATCH_ROOM),
            ),
            None => ("-".to_owned(), "-"),
        };
        writeln!(
            table,
            "| {} | {} | {} | {m:.2} | {fastest:.2} to {slowest:.2} | {rounds_met} of {ROUNDS} | {} | {} | {scratch_text} | {scratch_verdict} |",
            spec.id,
            spec.what,
            spec.target_ms,
            verdict(m <= spec.target_ms),
            spec.target_scratch
        )?;
    }
    println!("{table}");
    if let Some(n) = nothing {
        println!(
            "(a process that runs nothing grows by {:.0} KiB)\n",
            n / 1024.0
        );
    }

    let mut chain_table =
        String::from("| Step | Median, ms | Rounds' runs, fastest to slowest |\n|---|---|---|\n");
    let mut sum = 0.0;
    for (name, all) in names.iter().zip(steps) {
        let (fastest, slowest) = (
            all.iter().copied().fold(f64::INFINITY, f64::min),
            all.iter().copied().fold(0.0, f64::max),
        );
        let m = median(all);
        sum += m;
        writeln!(
            chain_table,
            "| {name} | {m:.1} | {fastest:.1} to {slowest:.1} |"
        )?;
    }
    writeln!(chain_table, "| sum of the medians | {sum:.1} | |")?;
    println!("{chain_table}");
    fs::remove_dir_all(&dir)?;
    Ok(())
}

fn megapixels_of(images: &Images, input: Input) -> f64 {
    let (w, h, _) = images.raw(input);
    f64::from(w) * f64::from(h) / 1e6
}

/// What a row's time is divided by: the megapixels of its input (of its output for row 03), or
/// nothing for the total of the chain.
fn time_basis(images: &Images, spec: &Spec) -> f64 {
    if spec.id == "B-imgproc-15" {
        1.0
    } else if spec.per_output {
        megapixels_of(images, Input::Page)
    } else {
        megapixels_of(images, spec.input)
    }
}

/// The pixels a row's scratch is counted per: those of its input (of its output for row 03; the whole
/// page for the chain).
fn pixels_for_scratch(images: &Images, spec: &Spec) -> f64 {
    if spec.per_output || spec.id == "B-imgproc-15" {
        f64::from(images.page.width()) * f64::from(images.page.height())
    } else {
        megapixels_of(images, spec.input) * 1e6
    }
}
