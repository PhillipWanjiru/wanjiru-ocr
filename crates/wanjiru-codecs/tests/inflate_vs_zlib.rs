//! DEFLATE and zlib decoding against the verdicts of Python's zlib (the C library).
//!
//! `tools/oracles/make_deflate_corpus.py` wrote `tests/corpora/deflate/`: real zlib output at several
//! levels and strategies, random structured streams (valid and invalid headers, valid and invalid
//! distances), and, for every real stream, 256 damaged copies whose damage is a function of the seed. For
//! each, zlib's verdict is either "error" or the SHA-256 of the output and the number of input bytes the
//! stream occupied. This decoder must agree on every one: accept exactly what zlib accepts, produce the
//! same bytes, stop at the same place.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::cast_possible_truncation,
    reason = "tests report failures by panicking, and the corpus offsets and damage positions are small"
)]

use std::fs;
use std::path::PathBuf;

use wanjiru_codecs::inflate::{deflate, zlib};
use wanjiru_codecs::{Budget, Limits};
use wanjiru_math::digest::sha256_hex;
use wanjiru_types::codes;

const MUTATIONS_PER_STREAM: u64 = 256;

fn corpus(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/corpora/deflate")
        .join(name)
}

struct SplitMix64(u64);

impl SplitMix64 {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

/// The damage of `make_deflate_corpus.py`, step for step.
fn mutate(data: &[u8], seed: u64) -> Vec<u8> {
    let mut rng = SplitMix64(seed);
    let mut data = data.to_vec();
    let n = data.len() as u64;
    if n == 0 {
        return data;
    }
    match rng.next() % 6 {
        0 => {
            let pos = (rng.next() % n) as usize;
            let bit = rng.next() % 8;
            data[pos] ^= 1 << bit;
        }
        1 => {
            let pos = (rng.next() % n) as usize;
            let val = (rng.next() % 256) as u8;
            data[pos] = val;
        }
        2 => {
            let cut = (rng.next() % n) as usize;
            data.truncate(cut);
        }
        3 => {
            let pos = (rng.next() % n) as usize;
            data.remove(pos);
        }
        4 => {
            let pos = (rng.next() % (n + 1)) as usize;
            let val = (rng.next() % 256) as u8;
            data.insert(pos, val);
        }
        _ => {
            let k = 1 + rng.next() % 4;
            for _ in 0..k {
                let pos = (rng.next() % n) as usize;
                let bit = rng.next() % 8;
                data[pos] ^= 1 << bit;
            }
        }
    }
    data
}

/// Our verdict in the corpus's terms: `None` for an error, else (SHA-256 of the output, bytes used).
fn ours(data: &[u8], raw: bool) -> Option<(String, usize)> {
    let limits = Limits {
        max_memory: 1 << 30,
        ratio_free_bytes: u64::MAX,
        ..Limits::default()
    };
    let mut budget = Budget::new(&limits, data.len());
    let max_out = 64 << 20;
    let result = if raw {
        deflate(data, 0, max_out, codes::CORRUPT, &mut budget)
    } else {
        zlib(data, 0, max_out, codes::CORRUPT, &mut budget)
    };
    result
        .ok()
        .map(|done| (sha256_hex(&done.data), done.consumed))
}

fn blob() -> Vec<u8> {
    fs::read(corpus("streams.bin")).expect("streams.bin")
}

#[test]
fn splitmix64_matches_the_python_generator() {
    // The first outputs for seed 0 (published reference values).
    let mut rng = SplitMix64(0);
    assert_eq!(rng.next(), 0xE220_A839_7B1D_CDAF);
    assert_eq!(rng.next(), 0x6E78_9E6A_A1B9_65F4);
}

#[test]
fn every_stream_gets_the_verdict_zlib_gave() {
    let blob = blob();
    let table = fs::read_to_string(corpus("streams.tsv")).expect("streams.tsv");
    let (mut checked, mut accepted) = (0, 0);
    let mut wrong: Vec<String> = Vec::new();
    for line in table.lines() {
        let cols: Vec<&str> = line.split('\t').collect();
        let (name, wrap, offset, length, outcome) = (
            cols[0],
            cols[1],
            cols[2].parse::<usize>().unwrap(),
            cols[3].parse::<usize>().unwrap(),
            cols[4],
        );
        let data = &blob[offset..offset + length];
        let got = ours(data, wrap == "raw");
        let expected = outcome.strip_prefix("ok:").map(|rest| {
            let (sha, used) = rest.split_once(':').unwrap();
            (sha.to_owned(), used.parse::<usize>().unwrap())
        });
        checked += 1;
        accepted += usize::from(expected.is_some());
        if got != expected {
            wrong.push(format!("{name}: zlib {expected:?}, ours {got:?}"));
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of {checked} streams disagree; first: {:#?}",
        wrong.len(),
        &wrong[..wrong.len().min(8)]
    );
    assert!(
        checked >= 1200 && accepted >= 300,
        "the corpus is thinner than expected: {checked} streams, {accepted} decode"
    );
}

#[test]
fn every_damaged_stream_gets_the_verdict_zlib_gave() {
    let blob = blob();
    let streams = fs::read_to_string(corpus("streams.tsv")).expect("streams.tsv");
    let mutations = fs::read_to_string(corpus("mutations.tsv")).expect("mutations.tsv");
    let mut checked = 0_u32;
    let mut still_decode = 0_u32;
    let mut wrong: Vec<String> = Vec::new();
    for line in mutations.lines() {
        let cols: Vec<&str> = line.split('\t').collect();
        let (name, wrap) = (cols[0], cols[1]);
        let cells: Vec<&str> = cols[2].split(' ').collect();
        assert_eq!(cells.len() as u64, MUTATIONS_PER_STREAM, "{name}");
        let entry = streams
            .lines()
            .find(|l| l.starts_with(&format!("{name}\t")))
            .expect("stream");
        let fields: Vec<&str> = entry.split('\t').collect();
        let (offset, length) = (
            fields[2].parse::<usize>().unwrap(),
            fields[3].parse::<usize>().unwrap(),
        );
        let base = &blob[offset..offset + length];
        for (seed, cell) in cells.iter().enumerate() {
            let damaged = mutate(base, seed as u64);
            let got =
                ours(&damaged, wrap == "raw").map(|(sha, used)| format!("{}:{used}", &sha[..8]));
            let expected = (*cell != "E").then(|| (*cell).to_owned());
            checked += 1;
            still_decode += u32::from(expected.is_some());
            if got != expected {
                wrong.push(format!(
                    "{name} seed {seed}: zlib {expected:?}, ours {got:?}"
                ));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of {checked} damaged streams disagree; first: {:#?}",
        wrong.len(),
        &wrong[..wrong.len().min(8)]
    );
    assert!(
        checked >= 8000 && still_decode >= 1000,
        "{checked} damaged streams, {still_decode} still decode"
    );
}

#[test]
fn the_output_bound_is_enforced_with_the_code_the_caller_names() {
    let blob = blob();
    let table = fs::read_to_string(corpus("streams.tsv")).unwrap();
    let line = table
        .lines()
        .find(|l| l.starts_with("base-zeros-64k\t"))
        .unwrap();
    let cols: Vec<&str> = line.split('\t').collect();
    let data = &blob[cols[2].parse::<usize>().unwrap()..][..cols[3].parse::<usize>().unwrap()];
    let limits = Limits::default();
    for (cap, code) in [
        (65_535_usize, codes::CORRUPT),
        (65_535, codes::LIMIT_MEMORY),
        (1, codes::LIMIT_RATIO),
        (0, codes::CORRUPT),
    ] {
        let mut budget = Budget::new(&limits, data.len());
        let error = zlib(data, 0, cap, code, &mut budget).expect_err("one byte over the bound");
        assert_eq!(error.code(), code, "cap {cap}");
    }
    // Exactly the right size passes, with the hint equal to it or not.
    for hint in [0, 1, 65_536, 1 << 30] {
        let mut budget = Budget::new(&limits, data.len());
        let done = zlib(data, hint, 65_536, codes::CORRUPT, &mut budget).expect("exact bound");
        assert_eq!(done.data.len(), 65_536);
        assert_eq!(done.consumed, data.len());
    }
}

#[test]
fn memory_is_taken_from_the_budget_before_it_is_allocated() {
    let blob = blob();
    let table = fs::read_to_string(corpus("streams.tsv")).unwrap();
    let line = table
        .lines()
        .find(|l| l.starts_with("base-zeros-64k\t"))
        .unwrap();
    let cols: Vec<&str> = line.split('\t').collect();
    let data = &blob[cols[2].parse::<usize>().unwrap()..][..cols[3].parse::<usize>().unwrap()];
    let limits = Limits {
        max_memory: 10_000,
        ..Limits::default()
    };
    let mut budget = Budget::new(&limits, data.len());
    let error = zlib(data, 65_536, 65_536, codes::CORRUPT, &mut budget)
        .expect_err("hint over the memory limit");
    assert_eq!(error.code(), codes::LIMIT_MEMORY);
    // The same stream with no hint grows its buffer through the budget and meets the limit as it grows.
    let mut budget = Budget::new(&limits, data.len());
    let error = zlib(data, 0, 65_536, codes::CORRUPT, &mut budget)
        .expect_err("growth over the memory limit");
    assert_eq!(error.code(), codes::LIMIT_MEMORY);
    assert!(budget.peak_memory() <= 10_000);
}

#[test]
fn a_deadline_stops_a_long_stream() {
    // 64 MiB of zeros from a few hundred bytes: the longest-running input a small file can make.
    let blob = blob();
    let table = fs::read_to_string(corpus("streams.tsv")).unwrap();
    let line = table
        .lines()
        .find(|l| l.starts_with("base-zeros-64k\t"))
        .unwrap();
    let cols: Vec<&str> = line.split('\t').collect();
    let data = &blob[cols[2].parse::<usize>().unwrap()..][..cols[3].parse::<usize>().unwrap()];
    let limits = Limits {
        deadline: Some(std::time::Duration::ZERO),
        ..Limits::default()
    };
    let mut budget = Budget::new(&limits, data.len());
    std::thread::sleep(std::time::Duration::from_millis(2));
    let error =
        zlib(data, 0, 1 << 20, codes::CORRUPT, &mut budget).expect_err("deadline already passed");
    assert_eq!(error.code(), codes::DEADLINE);
}
