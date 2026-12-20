//! Measures `B-ingest-01` to `B-ingest-04` and prints the tables of `docs/budgets.md`.
//!
//! ```text
//! python3 -I tools/oracles/make_ingest_inputs.py DIR
//! cargo run --release -p wanjiru-engine --example ingest_budgets -- DIR
//! ```
//!
//! The inputs are made by `tools/oracles/make_ingest_inputs.py` from the real-glyph A4 page of the corpus
//! (see there for what each file is). They are not in the repository.
//!
//! **Time** is the median of nine runs of `ingest` with its default options after two warm-ups, and the
//! whole set is measured in five rounds, one after the other, so that a quiet or a busy minute of the
//! machine does not decide a row. The tables show the median of the rounds, the fastest and slowest
//! round, and how many rounds met the target. The program checks first that every input makes the
//! pipeline do what its row says (turn the page, and flatten it where the row says so), and stops if not:
//! a row that does not exercise its steps measures something else.
//!
//! **Scratch** (`B-ingest-03`) is the memory `ingest` allocates beyond the file it reads and the page it
//! returns, at the peak, in bytes per pixel of the file. The row is run in a fresh process (this program
//! starts itself with `--scratch`): the process first ingests two small files, so that the code it needs
//! is resident and counted before the measurement, then reads the input file, and runs `ingest` on it.
//! The peak is the growth of the resident set (`VmHWM` of `/proc/self/status`, reset by
//! `/proc/self/clear_refs`) minus the page and minus what a process that runs nothing grows by. This
//! works on Linux only; elsewhere the scratch figure is left out.

#![forbid(unsafe_code)]
#![allow(
    clippy::print_stdout,
    clippy::print_stderr,
    clippy::cast_precision_loss,
    reason = "this program's job is to print what it measured; sizes are far below 2^52 pixels"
)]

use std::fmt::Write as _;
use std::fs;
use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use wanjiru_codecs::{Limits, decode, write};
use wanjiru_engine::ingest::{Grey, Image, IngestOptions, Orientation, ingest};

type Outcome<T> = Result<T, Box<dyn std::error::Error>>;

/// One row of the tables.
struct Row {
    id: &'static str,
    what: &'static str,
    file: &'static str,
    /// The target, in milliseconds, set before anything was measured.
    target_ms: f64,
    /// What the pipeline must do on this input for the row to measure what it says.
    flattened: bool,
}

const ROWS: [Row; 5] = [
    Row {
        id: "B-ingest-01",
        what: "grey PNG, skewed 2.3 degrees",
        file: "a4-grey.png",
        target_ms: 140.0,
        flattened: false,
    },
    Row {
        id: "B-ingest-01",
        what: "RGB JPEG 4:2:0, skewed 2.3 degrees",
        file: "a4-rgb.jpg",
        target_ms: 140.0,
        flattened: false,
    },
    Row {
        id: "B-ingest-01",
        what: "grey TIFF (LZW), skewed 2.3 degrees",
        file: "a4-grey-lzw.tif",
        target_ms: 140.0,
        flattened: false,
    },
    Row {
        id: "B-ingest-02",
        what: "grey PNG, skewed, lit by a ramp (flattened)",
        file: "a4-ramp.png",
        target_ms: 190.0,
        flattened: true,
    },
    Row {
        id: "B-ingest-04",
        what: "12 MP RGB JPEG, skewed, lit unevenly (flattened)",
        file: "photo-12mp.jpg",
        target_ms: 450.0,
        flattened: true,
    },
];

/// How many times the whole set is measured.
const ROUNDS: usize = 5;
/// The scratch target of `B-ingest-03`, in bytes per pixel.
const SCRATCH_TARGET: f64 = 8.0;
/// A scratch figure is judged with this much room (bytes per pixel): the resident set is read in
/// kilobytes, and the figure is net of a process that runs nothing.
const SCRATCH_ROOM: f64 = 0.01;

fn median(mut seconds: Vec<f64>) -> f64 {
    seconds.sort_by(f64::total_cmp);
    let n = seconds.len();
    if n % 2 == 1 {
        seconds[n / 2]
    } else {
        0.5 * (seconds[n / 2 - 1] + seconds[n / 2])
    }
}

/// Median seconds of `runs` runs after `warm_up` unmeasured ones.
fn time(warm_up: usize, runs: usize, mut work: impl FnMut() -> Outcome<()>) -> Outcome<f64> {
    for _ in 0..warm_up {
        work()?;
    }
    let mut seconds = Vec::with_capacity(runs);
    for _ in 0..runs {
        let start = Instant::now();
        work()?;
        seconds.push(start.elapsed().as_secs_f64());
    }
    Ok(median(seconds))
}

/// One ingest, its result kept from being optimised away.
fn run_ingest(bytes: &[u8], options: &IngestOptions) -> Outcome<()> {
    black_box(ingest(bytes, options)?);
    Ok(())
}

/// One decode of frame 0, the first step of an ingest.
fn run_decode(bytes: &[u8]) -> Outcome<()> {
    black_box(decode(bytes, &Limits::default())?);
    Ok(())
}

fn spread(values: &[f64]) -> (f64, f64) {
    (
        values.iter().copied().fold(f64::INFINITY, f64::min),
        values.iter().copied().fold(0.0, f64::max),
    )
}

/// A number of `/proc/self/status`, in KiB.
fn status_kib(field: &str) -> Option<usize> {
    let status = fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|l| l.starts_with(field))?;
    line.split_whitespace().nth(1)?.parse().ok()
}

/// A small page of text-like bars, as a PNG, for the warm-up.
fn small_png() -> Outcome<Vec<u8>> {
    let (width, height) = (256_u32, 256_u32);
    let mut data = vec![235_u8; (width * height) as usize];
    for y in (0..height).filter(|y| y % 16 < 6) {
        for x in 16..240 {
            data[(y * width + x) as usize] = 20;
        }
    }
    Ok(write::png(
        &Image::<Grey>::from_raw(width, height, data)?,
        Orientation::Normal,
    ))
}

/// Ingests two small files, so that the code a measured run needs has been loaded (the resident set
/// counts file-backed pages when they are first touched) before the baseline is read.
fn warm_up(dir: &Path) -> Outcome<()> {
    let options = IngestOptions::default();
    black_box(ingest(&small_png()?, &options)?);
    if let Ok(jpeg) = fs::read(dir.join("small-rgb.jpg")) {
        black_box(ingest(&jpeg, &options)?);
    }
    Ok(())
}

/// The child: warms up, reads its input, ingests it once, prints `baseline_kib peak_kib page_bytes`.
/// The file `null` does nothing, to measure what the process grows by when nothing is run.
fn child(args: &[String]) -> Outcome<()> {
    let [file, dir] = args else {
        return Err("usage: --scratch FILE DIR".into());
    };
    let dir = Path::new(dir);
    let bytes = if file == "null" {
        Vec::new()
    } else {
        warm_up(dir)?;
        fs::read(dir.join(file))?
    };
    let baseline = status_kib("VmRSS").ok_or("no /proc/self/status")?;
    // Writing 5 to clear_refs makes VmHWM the current resident size again (Linux 4.0 and later).
    let _ = fs::write("/proc/self/clear_refs", "5");
    let produced = if file == "null" {
        0
    } else {
        let done = ingest(&bytes, &IngestOptions::default())?;
        let page = done.page();
        let produced = page.width() as usize * page.height() as usize;
        black_box(&done);
        produced
    };
    let peak = status_kib("VmHWM").ok_or("no VmHWM")?;
    println!("{baseline} {peak} {produced}");
    Ok(())
}

/// Starts this program for one file and returns how far the resident set grew beyond the page, in bytes.
fn growth(file: &str, dir: &Path) -> Option<f64> {
    let out = Command::new(std::env::current_exe().ok()?)
        .args(["--scratch", file, &dir.to_string_lossy()])
        .output()
        .ok()?;
    if !out.status.success() {
        eprintln!(
            "{file}: scratch child failed: {}",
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

fn verdict(met: bool) -> &'static str {
    if met { "met" } else { "**missed**" }
}

/// Stops the program if an input does not make the pipeline do what its row says it does.
fn check(row: &Row, bytes: &[u8]) -> Outcome<String> {
    let done = ingest(bytes, &IngestOptions::default())?;
    let report = done.report();
    let skew = report.skew.ok_or("no skew estimate")?;
    let turned = report.rotated_degrees.is_some();
    let flattened = report.flattened_block.is_some();
    if !turned || flattened != row.flattened || (skew.angle_degrees.abs() - 2.3).abs() > 0.15 {
        return Err(format!(
            "{}: the input does not exercise what the row says (skew {:.2}, turned {turned}, flattened {flattened})",
            row.file, skew.angle_degrees
        )
        .into());
    }
    Ok(format!(
        "{}: {} x {}, {} bytes; skew {:+.2} (confidence {:.2}), turned {:+.2}, flattened {}",
        row.file,
        report.stored.width,
        report.stored.height,
        report.input_bytes,
        skew.angle_degrees,
        skew.confidence,
        report.rotated_degrees.unwrap_or(0.0),
        report
            .flattened_block
            .map_or_else(|| "no".to_owned(), |block| format!("yes, block {block}"))
    ))
}

fn main() -> Outcome<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--scratch") {
        return child(&args[2..]);
    }
    let Some(dir) = args.get(1).map(PathBuf::from) else {
        return Err(
            "usage: ingest_budgets DIR  (DIR is made by tools/oracles/make_ingest_inputs.py)"
                .into(),
        );
    };
    println!("machine: {}", machine());
    println!("{ROUNDS} rounds of nine runs after two warm-ups; stage hashes off\n");

    let mut inputs = Vec::new();
    for row in &ROWS {
        let bytes = fs::read(dir.join(row.file))?;
        println!("{}", check(row, &bytes)?);
        inputs.push(bytes);
    }
    println!();

    // Time: the median of nine runs for each row, in each round; the decode alone, for the split.
    let options = IngestOptions::default();
    let hashed = IngestOptions {
        hash_stages: true,
        ..IngestOptions::default()
    };
    let mut totals: Vec<Vec<f64>> = vec![Vec::new(); ROWS.len()];
    let mut decodes: Vec<Vec<f64>> = vec![Vec::new(); ROWS.len()];
    let mut hash_cost: Vec<f64> = Vec::new();
    for round in 0..ROUNDS {
        for (i, bytes) in inputs.iter().enumerate() {
            totals[i].push(1e3 * time(2, 9, || run_ingest(bytes, &options))?);
            decodes[i].push(1e3 * time(2, 9, || run_decode(bytes))?);
        }
        let with = time(2, 9, || run_ingest(&inputs[0], &hashed))?;
        let without = time(2, 9, || run_ingest(&inputs[0], &options))?;
        hash_cost.push(1e3 * (with - without));
        eprintln!("round {} of {ROUNDS} done", round + 1);
    }

    let mut table = String::from(
        "| ID | Input | Target, ms | Median of the rounds, ms | Rounds, fastest to slowest | Rounds that met it | Time | Decode alone, ms | The rest, ms |\n|---|---|---|---|---|---|---|---|---|\n",
    );
    for ((row, total), decode_ms) in ROWS.iter().zip(totals).zip(decodes) {
        let rounds_met = total.iter().filter(|&&m| m <= row.target_ms).count();
        let (fastest, slowest) = spread(&total);
        let (m, d) = (median(total), median(decode_ms));
        writeln!(
            table,
            "| {} | {} | {} | {m:.1} | {fastest:.1} to {slowest:.1} | {rounds_met} of {ROUNDS} | {} | {d:.1} | {:.1} |",
            row.id,
            row.what,
            row.target_ms,
            verdict(m <= row.target_ms),
            m - d
        )?;
    }
    println!("{table}");
    let (fastest, slowest) = spread(&hash_cost);
    println!(
        "Stage hashes (not a target): SHA-256 of the input and of every intermediate image of the grey PNG adds {:.1} ms, rounds {fastest:.1} to {slowest:.1}.\n",
        median(hash_cost)
    );

    // Scratch: one fresh process, net of a process that runs nothing.
    let nothing = growth("null", &dir);
    let mut scratch = String::from(
        "| ID | Input | Pixels | Scratch, bytes per pixel | Target | Scratch |\n|---|---|---|---|---|---|\n",
    );
    for (row, file, pixels) in [
        ("B-ingest-03", "a4-rgb.jpg", 1654.0 * 2339.0),
        ("B-ingest-03 (also)", "photo-12mp.jpg", 4000.0 * 3000.0),
    ] {
        let net = growth(file, &dir)
            .zip(nothing)
            .map(|(g, n)| (g - n).max(0.0) / pixels);
        let (text, v) = net.map_or_else(
            || ("-".to_owned(), "-"),
            |s| {
                (
                    format!("{s:.2}"),
                    verdict(s <= SCRATCH_TARGET + SCRATCH_ROOM),
                )
            },
        );
        writeln!(
            scratch,
            "| {row} | {file} | {pixels:.0} | {text} | {SCRATCH_TARGET} | {v} |"
        )?;
    }
    println!("{scratch}");
    if let Some(n) = nothing {
        println!(
            "(a process that runs nothing grows by {:.0} KiB)",
            n / 1024.0
        );
    }
    Ok(())
}
