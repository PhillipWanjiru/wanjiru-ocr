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
use wanjiru_codecs::{Limits, Pixels, decode, decode_frame, probe};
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
        // No limit on pixels (the ceiling of an image buffer still stands).
        "unbounded" => Limits {
            max_pixels: u64::MAX,
            ..Limits::default()
        },
        // 40 bytes of output are free of the ratio rule, and nothing is allowed beyond them.
        "free-40" => Limits {
            ratio_free_bytes: 40,
            max_ratio: 0,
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
    assert!(count >= 700, "{count}");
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
fn probe_refuses_compressed_data_with_no_byte_counts_as_decode_does() {
    // The directory is checked as a whole before any strip is read, so the answer that probe gives, which
    // reads nothing else, is the answer of decode. Raw data needs no counts: its size is in its rows.
    for scheme in [
        "lzw",
        "packbits",
        "deflate",
        "ccitt-g4",
        "ccitt-g3",
        "ccitt-rle",
        "jpeg",
    ] {
        let bytes = fs::read(corpus("evil").join(format!("tiff-{scheme}-missing-byte-counts.bin")))
            .expect("file");
        let error = probe(&bytes, &Limits::default()).expect_err(scheme);
        assert_eq!(error.code(), codes::CORRUPT, "{scheme}: {error}");
    }
    let raw = fs::read(
        corpus("evil").join("tiff-missing-strip-byte-counts-is-not-needed-for-raw-data.bin"),
    )
    .expect("file");
    probe(&raw, &Limits::default()).expect("raw data needs no byte counts");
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

/// Every hostile TIFF, in every frame it may have: a picture or a typed error and never a panic, and `probe` says
/// what `decode` found whenever `decode` finds a picture.
#[test]
fn every_hostile_tiff_answers_in_every_frame_and_probe_agrees_with_decode() {
    let manifest = fs::read_to_string(corpus("evil").join("manifest.tsv")).expect("manifest");
    let mut checked = 0;
    for line in manifest.lines().filter(|l| l.starts_with("tiff-")) {
        let cols: Vec<&str> = line.split('\t').collect();
        let (name, limits) = (cols[0], profile(cols[1]));
        let bytes = fs::read(corpus("evil").join(format!("{name}.bin"))).expect("file");
        if let Ok(d) = decode(&bytes, &limits) {
            let info = probe(&bytes, &limits)
                .unwrap_or_else(|e| panic!("{name}: decodes, but probe says: {e}"));
            assert_eq!(
                (info.width, info.height),
                (d.pixels.width(), d.pixels.height()),
                "{name}"
            );
            assert_eq!(info.frames, d.frames, "{name}");
        }
        for frame in 0..4 {
            match decode_frame(&bytes, &limits, frame) {
                Ok(d) => {
                    assert_eq!(d.frame, frame, "{name}");
                    assert_eq!(
                        d.pixels.as_raw().len(),
                        d.pixels.width() as usize
                            * d.pixels.height() as usize
                            * d.pixels.channels(),
                        "{name} frame {frame}"
                    );
                }
                Err(e) => assert!(
                    (1..=2).contains(&e.code().layer().digit()),
                    "{name} frame {frame}: {e}"
                ),
            }
        }
        checked += 1;
    }
    assert!(checked >= 500, "{checked}");
}

/// The first directory of a TIFF written by the corpus tools: (big endian, offset, entry count).
fn first_directory(bytes: &[u8]) -> Option<(bool, usize, usize)> {
    let big = match bytes.get(..4)? {
        b"II*\0" => false,
        b"MM\0*" => true,
        _ => return None,
    };
    let b = bytes.get(4..8)?;
    let dir = (if big {
        u32::from_be_bytes([b[0], b[1], b[2], b[3]])
    } else {
        u32::from_le_bytes([b[0], b[1], b[2], b[3]])
    }) as usize;
    let c = bytes.get(dir..dir + 2)?;
    let count = usize::from(if big {
        u16::from_be_bytes([c[0], c[1]])
    } else {
        u16::from_le_bytes([c[0], c[1]])
    });
    (count > 0 && dir + 2 + 12 * count + 4 <= bytes.len()).then_some((big, dir, count))
}

/// Write `value` in `size` bytes (2 or 4) at `at`, in the byte order of the file.
fn put(bytes: &mut [u8], big: bool, at: usize, size: usize, value: u32) {
    if size == 2 {
        let v = value as u16;
        bytes[at..at + 2].copy_from_slice(&if big {
            v.to_be_bytes()
        } else {
            v.to_le_bytes()
        });
    } else {
        bytes[at..at + 4].copy_from_slice(&if big {
            value.to_be_bytes()
        } else {
            value.to_le_bytes()
        });
    }
}

/// Damage the first directory of a TIFF: types, counts, values, offsets, tags, the link, the entry count. The
/// directory stays a directory, so that the damage gets past the parser and into the code that trusts it.
fn damage_directory(bytes: &mut [u8], rng: &mut Rng) {
    const COUNTS: [u32; 8] = [0, 1, 2, 3, 255, 65535, 0xFFFF_FFFF, 1 << 24];
    const TAGS: [u32; 22] = [
        256, 257, 258, 259, 262, 266, 273, 277, 278, 279, 284, 292, 293, 317, 320, 322, 323, 324,
        325, 338, 339, 347,
    ];
    let Some((big, dir, count)) = first_directory(bytes) else {
        return;
    };
    let len = bytes.len() as u64;
    for _ in 0..=(rng.next() % 3) {
        let entry = dir + 2 + 12 * (rng.next() % count as u64) as usize;
        match rng.next() % 9 {
            0 => put(bytes, big, entry + 2, 2, (rng.next() % 16) as u32),
            1 => put(bytes, big, entry + 4, 4, COUNTS[(rng.next() % 8) as usize]),
            2 => put(bytes, big, entry + 8, 4, rng.next() as u32),
            3 => put(
                bytes,
                big,
                entry + 8,
                4,
                (rng.next() % (2 * len + 1)) as u32,
            ),
            4 => put(bytes, big, entry, 2, TAGS[(rng.next() % 22) as usize]),
            5 => {
                let other = dir + 2 + 12 * (rng.next() % count as u64) as usize;
                for k in 2..12 {
                    bytes.swap(entry + k, other + k);
                }
            }
            6 => {
                let links = [
                    0,
                    4,
                    8,
                    dir as u32,
                    len as u32,
                    len as u32 + 2,
                    rng.next() as u32,
                ];
                put(
                    bytes,
                    big,
                    dir + 2 + 12 * count,
                    4,
                    links[(rng.next() % 7) as usize],
                );
            }
            7 => {
                let counts = [0, count as u32 - 1, count as u32 + 1, 65535];
                put(bytes, big, dir, 2, counts[(rng.next() % 4) as usize]);
            }
            _ => {
                let at = dir + (rng.next() % (2 + 12 * count as u64)) as usize;
                bytes[at] ^= 1 << (rng.next() % 8);
            }
        }
    }
}

/// The TIFF corpus with its directories damaged thousands of ways: whatever the entries now say, the answer is a
/// picture or a typed error, quickly, and never a panic.
#[test]
fn tiff_files_with_damaged_directories_never_panic_or_hang() {
    let limits = Limits {
        deadline: Some(Duration::from_secs(5)),
        ..Limits::small()
    };
    let mut names: Vec<_> = fs::read_dir(corpus("tiff"))
        .expect("corpus")
        .map(|e| e.expect("entry").path())
        .filter(|p| p.extension().is_some_and(|x| x == "tif"))
        .collect();
    names.sort();
    let (mut decoded, mut refused) = (0_u32, 0_u32);
    let mut histogram = std::collections::BTreeMap::new();
    let started = Instant::now();
    for (index, path) in names.iter().enumerate() {
        let original = fs::read(path).expect("file");
        if original.len() > 4096 {
            continue; // the large ones are cut and flipped in tiff_corpus.rs
        }
        for seed in 0..24_u64 {
            let mut rng = Rng(index as u64 * 1000 + seed);
            let mut damaged = original.clone();
            damage_directory(&mut damaged, &mut rng);
            for frame in 0..2 {
                let one = Instant::now();
                match decode_frame(&damaged, &limits, frame) {
                    Ok(d) => {
                        decoded += 1;
                        assert_eq!(
                            d.pixels.as_raw().len(),
                            d.pixels.width() as usize
                                * d.pixels.height() as usize
                                * d.pixels.channels(),
                            "{path:?} seed {seed}"
                        );
                    }
                    Err(e) => {
                        refused += 1;
                        *histogram.entry(e.code().to_string()).or_insert(0_u32) += 1;
                        assert!(
                            (1..=2).contains(&e.code().layer().digit()),
                            "{path:?} seed {seed}: {e}"
                        );
                    }
                }
                assert!(
                    one.elapsed() < Duration::from_secs(3),
                    "{path:?} seed {seed} took {:?}",
                    one.elapsed()
                );
            }
            let _ = probe(&damaged, &limits);
        }
    }
    assert!(
        decoded > 1000 && refused > 2000,
        "decoded {decoded}, refused {refused}"
    );
    // The damage must reach different parts of the decoder, not one early check.
    assert!(histogram.len() >= 5, "{histogram:?}");
    assert!(started.elapsed() < Duration::from_secs(120));
}

#[test]
fn random_bytes_after_a_valid_tiff_header_are_refused_cleanly() {
    let mut rng = Rng(11);
    for round in 0..4000_u32 {
        let len = (rng.next() % 300) as usize;
        let big = rng.next() % 2 == 0;
        let first = [8_u32, 8, 8, 12, 16, (rng.next() % 300) as u32][(rng.next() % 6) as usize];
        let mut bytes = if big {
            b"MM\0*".to_vec()
        } else {
            b"II*\0".to_vec()
        };
        bytes.extend_from_slice(&if big {
            first.to_be_bytes()
        } else {
            first.to_le_bytes()
        });
        bytes.extend((0..len).map(|_| rng.next() as u8));
        if let Ok(d) = decode(&bytes, &Limits::small()) {
            assert_eq!(
                d.pixels.as_raw().len(),
                d.pixels.width() as usize * d.pixels.height() as usize * d.pixels.channels(),
                "{round}"
            );
        }
        let _ = probe(&bytes, &Limits::small());
    }
}
