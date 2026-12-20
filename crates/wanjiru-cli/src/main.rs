//! The `wanjiru` command.
//!
//! Everything it prints goes through [`app::run`], which returns text and an exit code and never
//! touches the terminal itself; this file only connects it to the file system and the process.

#![forbid(unsafe_code)]

mod app;
mod args;
mod cmd_docir;
mod cmd_errors;
mod cmd_eval;
mod cmd_ingest;
#[cfg(test)]
mod testing_docs;

use std::io::{Read as _, Write as _};
use std::process::ExitCode;

/// The most bytes of an input file the command reads. It matches the default memory limit of the
/// decoders (1 GiB): a larger file could not be decoded anyway, and reading it first would only
/// fill the memory the decoders are meant to guard (or never end, for a device such as `/dev/zero`).
const MAX_INPUT_BYTES: u64 = 1 << 30;

/// Read a whole file, refusing one longer than `limit` bytes without reading past it.
fn read_limited(path: &str, limit: u64) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(limit + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("the file is larger than {limit} bytes"),
        ));
    }
    Ok(bytes)
}

fn main() -> ExitCode {
    let mut args = Vec::new();
    for argument in std::env::args_os().skip(1) {
        let Ok(text) = argument.into_string() else {
            let _ = writeln!(
                std::io::stderr(),
                "error[WNJ-E5001]: an argument is not valid UTF-8"
            );
            return ExitCode::from(2);
        };
        args.push(text);
    }
    let read = |path: &str| std::fs::read_to_string(path);
    let write = |path: &str, text: &str| std::fs::write(path, text);
    let read_bytes = |path: &str| read_limited(path, MAX_INPUT_BYTES);
    let write_bytes = |path: &str, bytes: &[u8]| std::fs::write(path, bytes);
    let outcome = app::run(
        &args,
        &app::Environment {
            read: &read,
            write: &write,
            read_bytes: &read_bytes,
            write_bytes: &write_bytes,
        },
    );
    // A closed pipe (`wanjiru eval ... | head`) is not an error worth a message.
    let _ = std::io::stdout().write_all(outcome.stdout.as_bytes());
    let _ = std::io::stderr().write_all(outcome.stderr.as_bytes());
    ExitCode::from(outcome.code)
}

#[cfg(test)]
mod tests {
    use super::read_limited;

    #[test]
    fn a_file_longer_than_the_limit_is_refused_and_one_of_exactly_the_limit_is_read() {
        let path =
            std::env::temp_dir().join(format!("wanjiru-read-limited-{}", std::process::id()));
        std::fs::write(&path, b"0123456789").expect("write the file");
        let name = path.to_str().expect("a UTF-8 path");
        assert_eq!(
            read_limited(name, 10).expect("exactly the limit"),
            b"0123456789"
        );
        assert_eq!(read_limited(name, 100).expect("under the limit").len(), 10);
        let error = read_limited(name, 9).expect_err("over the limit");
        assert_eq!(error.to_string(), "the file is larger than 9 bytes");
        assert!(read_limited("no-such-file-here", 10).is_err());
        let _ = std::fs::remove_file(&path);
    }

    /// A device that never ends is cut off at the limit rather than read until the memory is gone.
    #[cfg(unix)]
    #[test]
    fn an_endless_file_is_cut_off_at_the_limit() {
        let error = read_limited("/dev/zero", 1000).expect_err("endless");
        assert_eq!(error.to_string(), "the file is larger than 1000 bytes");
    }
}
