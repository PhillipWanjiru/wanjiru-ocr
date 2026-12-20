//! `wanjiru ingest` as a person meets it: the real binary, real pages, real files written and read back.
//!
//! `src/cmd_ingest.rs` tests the command in process on a three-pixel-wide image. These tests start the
//! program the way a shell does on pages of the glyph and codec corpora of `wanjiru-codecs`
//! (`crates/wanjiru-codecs/tests/corpora`), so they fail if the report text changes without anyone
//! deciding that it should, if the page file stops being the page the report describes, or if a typed
//! error stops reaching the exit code.
//!
//! The text the command prints for six pages is stored in `tests/expected/ingest.txt`. The numbers behind
//! it are checked elsewhere (the pipeline's golden hashes in `wanjiru-engine`, its independent checks
//! against Pillow, NumPy and SciPy); a transcript only pins how they are shown. When a change of the text
//! is intended, regenerate it and read the diff:
//!
//! ```text
//! WANJIRU_BLESS=1 cargo test -p wanjiru-cli --test ingest
//! ```

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use wanjiru_docir::{Json, parse, to_canonical_string};

const CORPORA: &str = "crates/wanjiru-codecs/tests/corpora";

/// The root of the repository: the programs are started there, as the documentation tells people to.
fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn wanjiru(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_wanjiru"))
        .args(args)
        .current_dir(root())
        .output()
        .expect("the wanjiru binary starts")
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).expect("standard output is UTF-8")
}

fn stderr(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).expect("standard error is UTF-8")
}

fn code(output: &Output) -> i32 {
    output.status.code().expect("the program exits normally")
}

/// A directory of this test's own, empty, removed when the test ends.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("wanjiru-cli-ingest-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create the scratch directory");
        Self(dir)
    }

    fn path(&self, file: &str) -> String {
        self.0.join(file).to_str().expect("a UTF-8 path").to_owned()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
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

fn stage_hash(json: &Json, name: &str) -> String {
    let Json::Array(stages) = member(json, "stages") else {
        panic!("stages is not an array");
    };
    for stage in stages {
        if member(stage, "name") == &Json::string(name) {
            let Json::String(hash) = member(stage, "sha256") else {
                panic!("sha256 is not a string");
            };
            return hash.clone();
        }
    }
    panic!("no stage {name}");
}

/// The pages whose text report is pinned, with what each one shows.
const PAGES: [(&str, &str); 6] = [
    // Turned back by the skew the page was drawn with (+2.60 degrees).
    ("glyphs/skew-invoice-p2.60.png", "a skewed page"),
    // Nothing to do: the page comes back as it was.
    ("glyphs/base-letter.png", "a page that needs nothing"),
    // Uneven lighting, flattened.
    ("glyphs/q-letter-ramp-0.6.png", "a page lit from one side"),
    // No ink: no skew to find, and the quality flags say so.
    ("glyphs/q-blank-white.png", "a blank page"),
    // A PNG that says it must be turned a quarter turn.
    ("png/exif-orientation-6-be.png", "a PNG with an orientation"),
    // A JPEG with a resolution and an orientation in its EXIF.
    ("jpeg/meta-exif-dpi-and-orient.jpg", "a JPEG with EXIF"),
];

#[test]
fn the_text_report_for_six_pages_is_what_the_transcript_says() {
    let mut got = String::new();
    for (page, what) in PAGES {
        let file = format!("{CORPORA}/{page}");
        let output = wanjiru(&["ingest", &file]);
        assert_eq!(code(&output), 0, "{page}: {}", stderr(&output));
        assert_eq!(stderr(&output), "", "{page}: nothing on standard error");
        let _ = writeln!(
            got,
            "# {what}\n$ wanjiru ingest {file}\n# exit code 0\n\n{}",
            stdout(&output)
        );
    }
    let path = root().join("crates/wanjiru-cli/tests/expected/ingest.txt");
    if std::env::var_os("WANJIRU_BLESS").is_some() {
        fs::create_dir_all(path.parent().expect("a directory")).expect("create expected/");
        fs::write(&path, &got).expect("write the transcript");
        return;
    }
    let want = fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{}: {e} (WANJIRU_BLESS=1 writes it)", path.display()));
    assert_eq!(
        got, want,
        "the transcript changed; if that is intended, run with WANJIRU_BLESS=1 and read the diff"
    );
}

#[test]
fn the_page_file_is_the_page_the_report_describes() {
    let scratch = Scratch::new("page");
    let page = scratch.path("page.png");
    let file = format!("{CORPORA}/glyphs/skew-invoice-p2.60.png");
    let first = wanjiru(&[
        "ingest", &file, "--page", &page, "--stages", "--format", "json",
    ]);
    assert_eq!(code(&first), 0, "{}", stderr(&first));
    let first = parse(stdout(&first).trim_end()).expect("JSON");
    // The page was turned, so it differs from what was read...
    assert_ne!(stage_hash(&first, "decoded"), stage_hash(&first, "page"));
    // ...and the file written is, sample for sample, the page: reading it back decodes to its hash.
    let again = wanjiru(&["ingest", &page, "--stages", "--format", "json"]);
    assert_eq!(code(&again), 0, "{}", stderr(&again));
    let again = parse(stdout(&again).trim_end()).expect("JSON");
    assert_eq!(stage_hash(&again, "decoded"), stage_hash(&first, "page"));
    assert_eq!(member(&again, "stored"), member(&first, "page"));
}

#[test]
fn the_report_file_is_the_json_the_command_prints_and_is_canonical() {
    let scratch = Scratch::new("report");
    let report = scratch.path("report.json");
    let file = format!("{CORPORA}/png/exif-orientation-3-le.png");
    let printed = wanjiru(&["ingest", &file, "--format", "json", "--report", &report]);
    assert_eq!(code(&printed), 0, "{}", stderr(&printed));
    let written = fs::read_to_string(&report).expect("the report file exists");
    assert_eq!(written, stdout(&printed));
    let document = parse(written.trim_end()).expect("JSON");
    assert_eq!(
        to_canonical_string(&document).expect("canonical"),
        written.trim_end()
    );
    assert_eq!(
        member(&document, "schema"),
        &Json::string("wanjiru.ingest/0")
    );
    // The same file and options give the same bytes, run after run.
    let again = wanjiru(&["ingest", &file, "--format", "json"]);
    assert_eq!(stdout(&again), written);
}

#[test]
fn a_page_in_a_multi_page_file_is_chosen_with_frame() {
    let file = format!("{CORPORA}/tiff/frames-orientation-per-frame.tif");
    let mut hashes = Vec::new();
    for frame in 0_u32..2 {
        let asked = frame.to_string();
        let output = wanjiru(&[
            "ingest", &file, "--frame", &asked, "--stages", "--format", "json",
        ]);
        assert_eq!(code(&output), 0, "frame {frame}: {}", stderr(&output));
        let json = parse(stdout(&output).trim_end()).expect("JSON");
        let input = member(&json, "input");
        assert_eq!(member(input, "frame"), &Json::count(frame));
        assert_eq!(member(input, "frames"), &Json::count(3));
        hashes.push(stage_hash(&json, "page"));
    }
    assert_ne!(
        hashes[0], hashes[1],
        "the two frames are different pictures"
    );
    let past = wanjiru(&["ingest", &file, "--frame", "3"]);
    assert_eq!(code(&past), 2);
    assert!(
        stderr(&past).starts_with("error[WNJ-E2012]"),
        "{}",
        stderr(&past)
    );
    assert_eq!(stdout(&past), "");
}

#[test]
fn switches_change_what_is_done_and_the_report_says_so() {
    let file = format!("{CORPORA}/glyphs/skew-invoice-p2.60.png");
    let plain = stdout(&wanjiru(&["ingest", &file]));
    assert!(plain.contains("the page was turned by -2."), "{plain}");
    let off = stdout(&wanjiru(&["ingest", &file, "--no-deskew"]));
    assert!(off.contains("  skew         not estimated\n"), "{off}");
    let ramp = format!("{CORPORA}/glyphs/q-letter-ramp-0.6.png");
    assert!(stdout(&wanjiru(&["ingest", &ramp])).contains("flattened, in blocks of"));
    let never = stdout(&wanjiru(&["ingest", &ramp, "--flatten", "never"]));
    assert!(never.contains("  lighting     left as it is\n"), "{never}");
    let small = stdout(&wanjiru(&["ingest", &file, "--max-pixels", "500000"]));
    assert!(
        small.contains("  reduced      from 1000 x 720 grey to "),
        "{small}"
    );
}

#[test]
fn a_file_that_is_not_an_image_exits_with_2_and_its_code() {
    let scratch = Scratch::new("junk");
    let junk = scratch.path("junk.png");
    fs::write(&junk, b"this is a note, not a picture").expect("write the file");
    let output = wanjiru(&["ingest", &junk]);
    assert_eq!(code(&output), 2);
    assert_eq!(stdout(&output), "");
    assert!(
        stderr(&output).starts_with("error[WNJ-E2001]"),
        "{}",
        stderr(&output)
    );
    assert!(
        stderr(&output).ends_with(&format!("({junk})\n")),
        "{}",
        stderr(&output)
    );
    // A file that is not there, and a page file that cannot be written, are named too.
    let missing = wanjiru(&["ingest", &scratch.path("nowhere.png")]);
    assert_eq!(code(&missing), 2);
    assert!(
        stderr(&missing).starts_with("error[WNJ-E5002]: cannot read"),
        "{}",
        stderr(&missing)
    );
    let good = format!("{CORPORA}/glyphs/base-letter.png");
    let cannot = wanjiru(&[
        "ingest",
        &good,
        "--page",
        &scratch.path("no-such-dir/page.png"),
    ]);
    assert_eq!(code(&cannot), 2);
    assert!(
        stderr(&cannot).starts_with("error[WNJ-E5003]: cannot write"),
        "{}",
        stderr(&cannot)
    );
}

#[test]
fn the_input_file_is_never_overwritten_by_its_own_page() {
    let scratch = Scratch::new("overwrite");
    let copy = scratch.path("scan.png");
    fs::copy(
        root().join(format!("{CORPORA}/glyphs/base-letter.png")),
        &copy,
    )
    .expect("copy");
    let before = fs::read(&copy).expect("read");
    let output = wanjiru(&["ingest", &copy, "--page", &copy]);
    assert_eq!(code(&output), 2);
    assert!(
        stderr(&output).starts_with("error[WNJ-E5001]"),
        "{}",
        stderr(&output)
    );
    assert_eq!(fs::read(&copy).expect("read"), before);
}

#[test]
fn ingest_is_in_the_help() {
    let help = stdout(&wanjiru(&["help"]));
    assert!(help.contains("  wanjiru ingest FILE"), "{help}");
}
