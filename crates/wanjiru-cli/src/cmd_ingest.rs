//! `wanjiru ingest`: turn an image file into a page and say what was found on the way.

use std::fmt::Write as _;

use wanjiru::ingest::{FlattenMode, IngestOptions, IngestReport, Ingested, Shape, ingest};
use wanjiru_types::Result;

use crate::app::{Environment, Outcome};
use crate::args::{Parsed, Spec, parse, usage};

const SPEC: Spec = Spec {
    options: &[
        "frame",
        "page",
        "report",
        "format",
        "flatten",
        "max-skew",
        "max-pixels",
    ],
    switches: &["stages", "no-deskew"],
};

/// How the report is shown on standard output.
#[derive(Copy, Clone, PartialEq, Eq)]
enum Style {
    Text,
    Json,
}

fn style(parsed: &Parsed) -> Result<Style> {
    match parsed.option("format") {
        None | Some("text") => Ok(Style::Text),
        Some("json") => Ok(Style::Json),
        Some(other) => Err(usage(format!("--format: `{other}` is not text or json"))),
    }
}

fn options(parsed: &Parsed) -> Result<IngestOptions> {
    let defaults = IngestOptions::default();
    let flatten = match parsed.option("flatten") {
        None | Some("auto") => FlattenMode::Auto,
        Some("always") => FlattenMode::Always,
        Some("never") => FlattenMode::Never,
        Some(other) => {
            return Err(usage(format!(
                "--flatten: `{other}` is not auto, always or never"
            )));
        }
    };
    let max_page_pixels = match parsed.option("max-pixels") {
        None => None,
        Some(text) => Some(text.parse::<u64>().map_err(|_| {
            usage(format!(
                "--max-pixels: `{text}` is not a whole number of pixels"
            ))
        })?),
    };
    Ok(IngestOptions {
        frame: parsed.number("frame", defaults.frame)?,
        flatten,
        deskew: !parsed.switch("no-deskew"),
        max_skew_degrees: parsed.number("max-skew", defaults.max_skew_degrees)?,
        max_page_pixels,
        hash_stages: parsed.switch("stages"),
        ..defaults
    })
}

/// What an EXIF orientation value does to bring the image upright, in words.
const fn orientation_words(exif: u16) -> &'static str {
    match exif {
        2 => "mirrored left to right",
        3 => "turned half a turn",
        4 => "mirrored top to bottom",
        5 => "rows and columns exchanged",
        6 => "turned a quarter turn clockwise",
        7 => "rows and columns exchanged, then turned half a turn",
        8 => "turned a quarter turn counter-clockwise",
        _ => "upright as stored",
    }
}

fn shape_words(shape: Shape) -> String {
    let kind = if shape.channels == 1 {
        "grey"
    } else {
        "colour"
    };
    format!("{} x {} {kind}", shape.width, shape.height)
}

fn skew_words(report: &IngestReport) -> String {
    match (report.skew, report.rotated_degrees) {
        // The estimator answers "angle 0, confidence 0" for a page too small to measure or without ink.
        (Some(skew), None) if skew.confidence <= 0.0 => {
            "no lines of text found to measure".to_owned()
        }
        (Some(skew), Some(turn)) => format!(
            "estimated {:+.2} degrees (confidence {:.2}); the page was turned by {turn:+.2}",
            skew.angle_degrees, skew.confidence
        ),
        (Some(skew), None) => format!(
            "estimated {:+.2} degrees (confidence {:.2}); the page was left as it is",
            skew.angle_degrees, skew.confidence
        ),
        (None, _) => "not estimated".to_owned(),
    }
}

/// The report for a person: one line for each thing ingest found or did.
fn text(file: &str, done: &Ingested, written: &[(&str, &str)]) -> String {
    let report = done.report();
    let mut out = format!("ingest {file}\n");
    let mut line = |label: &str, value: &str| {
        let _ = writeln!(out, "  {label:<12} {value}");
    };
    let frames = if report.frames > 1 {
        format!(", frame {} of {}", report.frame + 1, report.frames)
    } else {
        String::new()
    };
    line(
        "file",
        &format!(
            "{}, {}, {} bytes{frames}",
            report.format.name(),
            shape_words(report.stored),
            report.input_bytes
        ),
    );
    let exif = report.orientation.exif_value();
    line(
        "orientation",
        &if exif == 1 {
            orientation_words(exif).to_owned()
        } else {
            format!(
                "{} to stand it upright (the file says {exif})",
                orientation_words(exif)
            )
        },
    );
    if let Some(density) = report.density {
        line(
            "resolution",
            &format!("{} x {} dpi", density.x.get(), density.y.get()),
        );
    }
    if let Some(bytes) = report.icc_bytes {
        line(
            "colour",
            &format!("a profile of {bytes} bytes, recorded and not applied"),
        );
    }
    if let Some(from) = report.reduced_from {
        line(
            "reduced",
            &format!("from {} to {}", shape_words(from), shape_words(report.page)),
        );
    }
    line(
        "lighting",
        &report.flattened_block.map_or_else(
            || "left as it is".to_owned(),
            |block| format!("flattened, in blocks of {block} pixels"),
        ),
    );
    line("skew", &skew_words(report));
    let flags = report.quality.flags.names();
    line(
        "quality",
        &format!(
            "score {:.2}; {}",
            report.quality.score,
            if flags.is_empty() {
                "no flags".to_owned()
            } else {
                format!("flags: {}", flags.join(", "))
            }
        ),
    );
    line("page", &shape_words(report.page));
    for warning in &report.warnings {
        line("warning", &format!("{}: {}", warning.code, warning.message));
    }
    if let Some(hash) = &report.input_sha256 {
        line("file sha256", hash);
    }
    for stage in &report.stages {
        line(
            "stage",
            &format!(
                "{:<9} {}  {}",
                stage.name,
                shape_words(stage.shape),
                stage.sha256
            ),
        );
    }
    for (label, path) in written {
        line(label, path);
    }
    out
}

pub fn run(args: &[String], env: &Environment<'_>) -> Result<Outcome> {
    let parsed = parse(args, &SPEC)?;
    let [file] = parsed.positionals.as_slice() else {
        return Err(usage("`ingest` needs exactly one file"));
    };
    let style = style(&parsed)?;
    let options = options(&parsed)?;
    let (page_file, report_file) = (parsed.option("page"), parsed.option("report"));
    for (name, target) in [("page", page_file), ("report", report_file)] {
        if target == Some(file.as_str()) {
            return Err(usage(format!(
                "--{name} names the input file itself; refusing to overwrite it"
            )));
        }
    }
    if page_file.is_some() && page_file == report_file {
        return Err(usage("--page and --report name the same file"));
    }

    let bytes = env.read_file_bytes(file)?;
    let done = ingest(&bytes, &options).map_err(|error| error.at(file.as_str()))?;
    let json = format!("{}\n", done.to_canonical_json()?);

    let mut written = Vec::new();
    if let Some(path) = page_file {
        env.write_file_bytes(path, &done.page_png())?;
        written.push(("page file", path));
    }
    if let Some(path) = report_file {
        env.write_file(path, &json)?;
        written.push(("report file", path));
    }
    Ok(Outcome::ok(match style {
        Style::Json => json,
        Style::Text => text(file, &done, &written),
    }))
}

#[cfg(test)]
mod tests {
    use wanjiru_docir::{Json, parse};

    use crate::app::testing::Files;

    /// A 3 x 2 grey PNG (written by an independent encoder; see `wanjiru-codecs`'s `write` tests).
    const PNG_3X2: &str = "89504e470d0a1a0a0000000d4948445200000003000000020800000000b81f39\
                           c600000013494441547801010800f7ff000040ff001080f008a302c08067969f\
                           0000000049454e44ae426082";

    fn bytes(hex: &str) -> Vec<u8> {
        hex.as_bytes()
            .chunks(2)
            .map(|pair| {
                u8::from_str_radix(std::str::from_utf8(pair).expect("ascii"), 16).expect("hex")
            })
            .collect()
    }

    fn files() -> Files {
        Files::with_bytes(&[
            ("in.png", &bytes(PNG_3X2)),
            ("junk.bin", b"not an image at all"),
        ])
    }

    fn member<'a>(json: &'a Json, name: &str) -> &'a Json {
        match json {
            Json::Object(members) => {
                &members
                    .iter()
                    .find(|(key, _)| key == name)
                    .unwrap_or_else(|| panic!("no member {name}"))
                    .1
            }
            other => panic!("not an object: {other:?}"),
        }
    }

    #[test]
    fn a_page_is_made_and_described() {
        let f = files();
        let out = f.run("ingest in.png --page out.png --report out.json");
        assert_eq!((out.code, out.stderr.as_str()), (0, ""), "{}", out.stdout);
        assert!(out.stdout.starts_with("ingest in.png\n"), "{}", out.stdout);
        let size = format!(
            "  file         png, 3 x 2 grey, {} bytes\n",
            bytes(PNG_3X2).len()
        );
        for wanted in [
            size.as_str(),
            "  orientation  upright as stored\n",
            "  lighting     left as it is\n",
            "  skew         no lines of text found to measure\n",
            "  page         3 x 2 grey\n",
            "  page file    out.png\n",
            "  report file  out.json\n",
        ] {
            assert!(
                out.stdout.contains(wanted),
                "{wanted:?} not in\n{}",
                out.stdout
            );
        }
        // The page is a PNG; the report is the canonical JSON that `--format json` prints.
        assert!(f.1.borrow()["out.png"].starts_with(b"\x89PNG\r\n\x1a\n"));
        let json = f.run("ingest in.png --format json");
        assert_eq!(json.code, 0);
        assert_eq!(json.stdout, f.0.borrow()["out.json"]);
    }

    #[test]
    fn the_json_is_canonical_and_says_what_it_is() {
        let out = files().run("ingest in.png --format json");
        assert_eq!(out.code, 0, "{}", out.stderr);
        assert!(out.stdout.ends_with("}\n"));
        let document = parse(out.stdout.trim_end()).expect("JSON");
        assert_eq!(
            wanjiru_docir::to_canonical_string(&document).expect("canonical"),
            out.stdout.trim_end()
        );
        assert_eq!(
            member(&document, "schema"),
            &Json::string("wanjiru.ingest/0")
        );
        for name in [
            "input",
            "stored",
            "orientation",
            "quality",
            "page",
            "warnings",
            "transform",
        ] {
            let _ = member(&document, name);
        }
    }

    #[test]
    fn stages_adds_the_hash_of_every_intermediate_image() {
        let out = files().run("ingest in.png --stages");
        assert_eq!(out.code, 0, "{}", out.stderr);
        let stages: Vec<&str> = out
            .stdout
            .lines()
            .filter(|line| line.starts_with("  stage "))
            .collect();
        assert_eq!(stages.len(), 2, "{}", out.stdout);
        assert!(stages[0].contains("decoded") && stages[1].contains("page"));
        for line in &stages {
            let digest = line.rsplit(' ').next().expect("a digest");
            assert_eq!(digest.len(), 64, "{line}");
            assert!(digest.bytes().all(|b| b.is_ascii_hexdigit()), "{line}");
        }
        assert!(out.stdout.contains("  file sha256  "), "{}", out.stdout);
        // Without the switch there are none.
        assert!(!files().run("ingest in.png").stdout.contains("  stage "));
    }

    #[test]
    fn mistakes_in_the_command_line_are_usage_errors() {
        for command in [
            "ingest",
            "ingest in.png another.png",
            "ingest in.png --format yaml",
            "ingest in.png --flatten sometimes",
            "ingest in.png --frame many",
            "ingest in.png --frame -1",
            "ingest in.png --max-skew steep",
            "ingest in.png --max-pixels lots",
            "ingest in.png --max-pixels -5",
            "ingest in.png --page in.png",
            "ingest in.png --report in.png",
            "ingest in.png --page same.out --report same.out",
            "ingest in.png --bogus",
        ] {
            let out = files().run(command);
            assert_eq!(out.code, 2, "{command}");
            assert!(out.stdout.is_empty(), "{command}");
            assert!(
                out.stderr.starts_with("error[WNJ-E5001]"),
                "{command}: {}",
                out.stderr
            );
        }
    }

    #[test]
    fn options_the_pipeline_refuses_say_so_with_their_own_code() {
        for command in [
            "ingest in.png --max-skew 0",
            "ingest in.png --max-skew 90",
            "ingest in.png --max-skew nan",
            "ingest in.png --max-pixels 0",
        ] {
            let out = files().run(command);
            assert_eq!(out.code, 2, "{command}");
            assert!(
                out.stderr.starts_with("error[WNJ-E1009]"),
                "{command}: {}",
                out.stderr
            );
        }
    }

    #[test]
    fn a_file_that_is_not_an_image_or_not_there_is_named_with_its_code() {
        let f = files();
        let junk = f.run("ingest junk.bin");
        assert_eq!(junk.code, 2);
        assert!(junk.stdout.is_empty());
        assert!(
            junk.stderr.starts_with("error[WNJ-E2001]"),
            "{}",
            junk.stderr
        );
        assert!(junk.stderr.contains("(junk.bin)"), "{}", junk.stderr);
        let missing = f.run("ingest nowhere.png");
        assert_eq!(missing.code, 2);
        assert!(
            missing
                .stderr
                .starts_with("error[WNJ-E5002]: cannot read nowhere.png"),
            "{}",
            missing.stderr
        );
        // Nothing is written when the file cannot be read.
        let none = f.run("ingest junk.bin --page page.png --report report.json");
        assert_eq!(none.code, 2);
        assert!(!f.1.borrow().contains_key("page.png"));
        assert!(!f.0.borrow().contains_key("report.json"));
    }

    #[test]
    fn a_frame_the_file_does_not_have_is_refused() {
        let out = files().run("ingest in.png --frame 1");
        assert_eq!(out.code, 2);
        assert!(out.stderr.starts_with("error[WNJ-E2012]"), "{}", out.stderr);
    }

    #[test]
    fn a_page_cannot_be_larger_than_what_was_allowed() {
        // 6 pixels in the file, 4 allowed: the page is reduced and the report says from what.
        let out = files().run("ingest in.png --max-pixels 4");
        assert_eq!(out.code, 0, "{}", out.stderr);
        assert!(
            out.stdout.contains("  reduced      from 3 x 2 grey to "),
            "{}",
            out.stdout
        );
    }
}
