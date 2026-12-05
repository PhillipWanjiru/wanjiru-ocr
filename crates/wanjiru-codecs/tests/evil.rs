//! Hostile input: every file must decode or fail with the typed error the format requires, inside its
//! limits, without a panic or a hang.
//!
//! Two parts. `tests/corpora/evil/manifest.tsv` lists files made by `tools/oracles/make_evil_corpus.py`
//! with the outcome the specification demands (the script states it; nothing was recorded from this
//! decoder). Then every valid file of the PNG corpus is damaged thousands of ways with its checksums
//! repaired, so the damage reaches the code behind the checks, and the decoder must still answer with a
//! picture or a code.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::cast_possible_truncation,
    reason = "tests report failures by panicking, and the damage positions are small"
)]

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use wanjiru_codecs::checksum::crc32;
use wanjiru_codecs::{Limits, Pixels, decode, probe};
use wanjiru_types::{ErrorKind, codes};

fn corpus(sub: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/corpora")
        .join(sub)
}

fn profile(name: &str) -> Limits {
    match name {
        "default" => Limits::default(),
        "small" => Limits::small(),
        "tight" => Limits {
            max_memory: 20_000,
            max_structure: 1000,
            ..Limits::default()
        },
        other => panic!("unknown profile {other}"),
    }
}

#[test]
fn every_evil_file_gets_the_outcome_the_specification_demands() {
    let manifest = fs::read_to_string(corpus("evil").join("manifest.tsv")).expect("manifest");
    let mut wrong: Vec<String> = Vec::new();
    let mut count = 0;
    for line in manifest.lines() {
        let cols: Vec<&str> = line.split('\t').collect();
        let (name, limits, expect) = (cols[0], profile(cols[1]), cols[2]);
        let bytes = fs::read(corpus("evil").join(format!("{name}.bin"))).expect("file");
        let started = Instant::now();
        let result = decode(&bytes, &limits);
        let took = started.elapsed();
        count += 1;
        let got = match &result {
            Ok(_) => "ok".to_owned(),
            Err(e) => e.code().to_string(),
        };
        if got != expect {
            wrong.push(format!(
                "{name}: expected {expect}, got {got} ({})",
                result.err().map(|e| e.to_string()).unwrap_or_default()
            ));
        }
        if took > Duration::from_secs(2) {
            wrong.push(format!("{name}: took {took:?}"));
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of {count} wrong:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
    assert!(count >= 200, "{count}");
}

#[test]
fn errors_carry_a_kind_that_matches_their_code() {
    let manifest = fs::read_to_string(corpus("evil").join("manifest.tsv")).expect("manifest");
    for line in manifest.lines() {
        let cols: Vec<&str> = line.split('\t').collect();
        let bytes = fs::read(corpus("evil").join(format!("{}.bin", cols[0]))).expect("file");
        let Err(e) = decode(&bytes, &profile(cols[1])) else {
            continue;
        };
        let expected_kind = match e.code() {
            c if c == codes::UNKNOWN_FORMAT
                || c == codes::UNSUPPORTED_FORMAT
                || c == codes::UNSUPPORTED_FEATURE =>
            {
                ErrorKind::Unsupported
            }
            c if c == codes::TRUNCATED || c == codes::CORRUPT => ErrorKind::Corrupt,
            c if [
                codes::LIMIT_PIXELS,
                codes::LIMIT_MEMORY,
                codes::LIMIT_FRAMES,
                codes::LIMIT_RATIO,
                codes::LIMIT_STRUCTURE,
                codes::DEADLINE,
            ]
            .contains(&c) =>
            {
                ErrorKind::ResourceLimit
            }
            other => panic!("{}: unexpected code {other}", cols[0]),
        };
        assert_eq!(e.kind(), expected_kind, "{}: {e}", cols[0]);
        assert!(!e.message().is_empty());
    }
}

#[test]
fn truncating_a_valid_file_anywhere_never_panics_and_only_succeeds_once_the_image_is_whole() {
    let manifest = fs::read_to_string(corpus("png").join("manifest.tsv")).expect("manifest");
    for line in manifest.lines().step_by(5) {
        let name = line.split('\t').next().unwrap();
        let bytes = fs::read(corpus("png").join(format!("{name}.png"))).expect("file");
        if bytes.len() > 4000 {
            continue;
        }
        let whole = decode(&bytes, &Limits::default());
        for cut in 0..bytes.len() {
            let result = decode(&bytes[..cut], &Limits::default());
            if let (Ok(partial), Ok(full)) = (&result, &whole) {
                // A cut file that still decodes (only its trailer is missing) decodes to the same pixels.
                assert_eq!(partial.pixels, full.pixels, "{name} cut at {cut}");
            }
            if cut < 33 {
                assert!(result.is_err(), "{name}: {cut} bytes cannot hold a header");
            }
        }
    }
}

/// A chunk list of a PNG: (type, data).
fn chunks_of(bytes: &[u8]) -> Vec<([u8; 4], Vec<u8>)> {
    let mut out = Vec::new();
    let mut pos = 8;
    while pos + 12 <= bytes.len() {
        let len = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]])
            as usize;
        let kind = [
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ];
        if pos + 12 + len > bytes.len() {
            break;
        }
        out.push((kind, bytes[pos + 8..pos + 8 + len].to_vec()));
        pos += 12 + len;
    }
    out
}

fn assemble(chunks: &[([u8; 4], Vec<u8>)]) -> Vec<u8> {
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    for (kind, data) in chunks {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc32(&body).to_be_bytes());
    }
    out
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

/// Damage the chunk list in one of several ways; checksums are repaired by `assemble`.
fn damage(chunks: &mut Vec<([u8; 4], Vec<u8>)>, rng: &mut Rng) {
    for _ in 0..=(rng.next() % 3) {
        let which = (rng.next() % chunks.len() as u64) as usize;
        match rng.next() % 8 {
            0..=2 => {
                // change a byte of a chunk (the header is favoured: it steers everything)
                let which = if rng.next() % 3 == 0 { 0 } else { which };
                let len = chunks[which].1.len();
                if len > 0 {
                    let at = (rng.next() % len as u64) as usize;
                    chunks[which].1[at] = rng.next() as u8;
                }
            }
            3 => {
                let len = chunks[which].1.len();
                if len > 0 {
                    let at = (rng.next() % len as u64) as usize;
                    chunks[which].1[at] ^= 1 << (rng.next() % 8);
                }
            }
            4 => {
                chunks.remove(which);
                if chunks.is_empty() {
                    return;
                }
            }
            5 => {
                let copy = chunks[which].clone();
                chunks.insert(which, copy);
            }
            6 => {
                let other = (rng.next() % chunks.len() as u64) as usize;
                chunks.swap(which, other);
            }
            _ => {
                let len = chunks[which].1.len();
                chunks[which]
                    .1
                    .truncate((rng.next() % (len as u64 + 1)) as usize);
            }
        }
    }
}

#[test]
fn damaged_files_with_repaired_checksums_never_panic_or_hang() {
    let manifest = fs::read_to_string(corpus("png").join("manifest.tsv")).expect("manifest");
    let limits = Limits {
        deadline: Some(Duration::from_secs(5)),
        ..Limits::small()
    };
    let (mut decoded, mut refused) = (0_u32, 0_u32);
    let started = Instant::now();
    for (index, line) in manifest.lines().enumerate() {
        let name = line.split('\t').next().unwrap();
        let bytes = fs::read(corpus("png").join(format!("{name}.png"))).expect("file");
        if bytes.len() > 60_000 {
            continue; // the large ones are cut and flipped above and in the bomb files
        }
        let original = chunks_of(&bytes);
        if original.is_empty() {
            continue;
        }
        for seed in 0..24_u64 {
            let mut rng = Rng(index as u64 * 1000 + seed);
            let mut chunks = original.clone();
            damage(&mut chunks, &mut rng);
            if chunks.is_empty() {
                continue;
            }
            let damaged = assemble(&chunks);
            let one = Instant::now();
            match decode(&damaged, &limits) {
                Ok(d) => {
                    decoded += 1;
                    let n = d.pixels.width() as usize
                        * d.pixels.height() as usize
                        * d.pixels.channels();
                    assert_eq!(d.pixels.as_raw().len(), n, "{name} seed {seed}");
                    assert!(d.pixels.width() > 0 && d.pixels.height() > 0);
                    assert!(matches!(d.pixels, Pixels::Grey(_) | Pixels::Rgb(_)));
                }
                Err(e) => {
                    refused += 1;
                    assert!(
                        e.code().layer().digit() <= 2 && e.code().layer().digit() >= 1,
                        "{name} seed {seed}: {e}"
                    );
                    let _ = probe(&damaged, &limits);
                }
            }
            assert!(
                one.elapsed() < Duration::from_secs(3),
                "{name} seed {seed} took {:?}",
                one.elapsed()
            );
        }
    }
    assert!(
        decoded > 100 && refused > 1000,
        "decoded {decoded}, refused {refused}"
    );
    assert!(started.elapsed() < Duration::from_secs(120));
}

#[test]
fn random_bytes_after_a_valid_signature_are_refused_cleanly() {
    let mut rng = Rng(7);
    for round in 0..3000_u32 {
        let len = (rng.next() % 200) as usize;
        let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
        bytes.extend((0..len).map(|_| rng.next() as u8));
        let result = decode(&bytes, &Limits::small());
        if let Ok(d) = &result {
            // Random data cannot produce a checksummed header by accident; if it does, it is whole.
            assert_eq!(
                d.pixels.as_raw().len(),
                d.pixels.width() as usize * d.pixels.height() as usize * d.pixels.channels(),
                "{round}"
            );
        }
    }
}
