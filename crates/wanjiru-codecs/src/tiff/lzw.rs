//! LZW as TIFF 6.0 specifies it (Compression 5): codes of 9 to 12 bits packed most significant bit
//! first, `256` clears the table, `257` ends the data, and the code width grows one code early (when
//! the table holds 511, 1023 and 2047 strings, not 512, 1024 and 2048).
//!
//! The early files that packed codes least significant bit first (libtiff before version 5) are
//! recognised by their first two bytes and refused. A full table is not an error: the codes go on
//! being read, no strings are added, as in libtiff.

use std::cmp::Ordering;

use wanjiru_types::Result;

use super::{corrupt, unsupported};
use crate::limits::Budget;

const CLEAR: u16 = 256;
const END: u16 = 257;
const FIRST: usize = 258;
const TABLE: usize = 4096;
/// Codes between two looks at the clock.
const TICK_EVERY: u32 = 4096;

struct Table {
    prefix: [u16; TABLE],
    suffix: [u8; TABLE],
    /// The first byte of each string.
    first: [u8; TABLE],
    /// The length of each string.
    len: [u16; TABLE],
    next: usize,
}

impl Table {
    fn new() -> Box<Self> {
        let mut t = Box::new(Self {
            prefix: [0; TABLE],
            suffix: [0; TABLE],
            first: [0; TABLE],
            len: [0; TABLE],
            next: FIRST,
        });
        for c in 0..256_usize {
            t.suffix[c] = c as u8;
            t.first[c] = c as u8;
            t.len[c] = 1;
        }
        t
    }

    /// Add the string `previous` followed by `byte`, if there is room.
    fn add(&mut self, previous: u16, byte: u8) {
        if self.next < TABLE {
            let n = self.next;
            self.prefix[n] = previous;
            self.suffix[n] = byte;
            self.first[n] = self.first[usize::from(previous)];
            self.len[n] = self.len[usize::from(previous)] + 1;
            self.next += 1;
        }
    }

    /// Write the string of `code` at `out[at..]`, as much of it as fits; returns the bytes written.
    fn emit(&self, code: u16, out: &mut [u8], at: usize) -> usize {
        let length = usize::from(self.len[usize::from(code)]);
        let take = length.min(out.len() - at);
        // Walk back to the string that is the first `take` bytes of this one.
        let mut c = usize::from(code);
        for _ in 0..length - take {
            c = usize::from(self.prefix[c]);
        }
        let mut p = at + take;
        loop {
            p -= 1;
            out[p] = self.suffix[c];
            if self.len[c] == 1 {
                break;
            }
            c = usize::from(self.prefix[c]);
        }
        take
    }
}

/// Decode `input` into `out`; returns how many bytes of `out` were written. Fewer than `out.len()`
/// means the data ended first.
pub(super) fn decode(input: &[u8], out: &mut [u8], budget: &Budget) -> Result<usize> {
    if input.len() >= 2 && input[0] == 0 && input[1] & 1 == 1 {
        return Err(unsupported(
            "LZW data in the old least-significant-bit-first order is not decoded",
        ));
    }
    let mut table = Table::new();
    let mut width = 9_u32;
    let mut previous: Option<u16> = None;
    let mut acc: u32 = 0;
    let mut have: u32 = 0;
    let mut pos = 0;
    let mut o = 0;
    let mut codes = 0_u32;
    while o < out.len() {
        codes += 1;
        if codes % TICK_EVERY == 0 {
            budget.tick()?;
        }
        while have < width {
            let Some(&b) = input.get(pos) else {
                return Ok(o); // the data ends before the output is full
            };
            pos += 1;
            acc = (acc << 8) | u32::from(b);
            have += 8;
        }
        // The bits above the `have` unread ones are stale: the mask drops them and the shift loses them.
        let code = ((acc >> (have - width)) & ((1 << width) - 1)) as u16;
        have -= width;
        match code {
            END => return Ok(o),
            CLEAR => {
                table.next = FIRST;
                width = 9;
                previous = None;
                continue;
            }
            _ => {}
        }
        match previous {
            None => {
                if code >= CLEAR {
                    return Err(corrupt(
                        "LZW: a code that is not a byte value follows a clear code",
                    ));
                }
            }
            Some(prev) => match usize::from(code).cmp(&table.next) {
                Ordering::Less => {
                    let byte = table.first[usize::from(code)];
                    table.add(prev, byte);
                }
                Ordering::Equal => {
                    let byte = table.first[usize::from(prev)];
                    table.add(prev, byte);
                }
                Ordering::Greater => {
                    return Err(corrupt("LZW: a code that is not in the table yet"));
                }
            },
        }
        o += table.emit(code, out, o);
        previous = Some(code);
        if table.next + 1 >= (1 << width) && width < 12 {
            width += 1;
        }
    }
    Ok(o)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::time::Duration;

    use super::*;
    use crate::limits::Limits;

    /// A budget whose deadline has passed.
    fn late(len: usize) -> Budget {
        let limits = Limits {
            deadline: Some(Duration::ZERO),
            ..Limits::small()
        };
        let budget = Budget::new(&limits, len);
        std::thread::sleep(Duration::from_millis(2));
        budget
    }

    /// An LZW stream of the given codes, with widths chosen by the same rule the decoder uses, which
    /// is checked against libtiff by the corpus; here it only serves to build small examples.
    fn pack(codes: &[(u16, u32)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut acc: u32 = 0;
        let mut have = 0;
        for &(code, width) in codes {
            acc = (acc << width) | u32::from(code);
            have += width;
            while have >= 8 {
                out.push((acc >> (have - 8)) as u8);
                have -= 8;
                acc &= (1 << have) - 1;
            }
        }
        if have > 0 {
            out.push((acc << (8 - have)) as u8);
        }
        out
    }

    fn run(input: &[u8], size: usize) -> Result<(Vec<u8>, usize)> {
        let budget = Budget::new(&Limits::small(), input.len());
        let mut out = vec![0; size];
        decode(input, &mut out, &budget).map(|n| (out, n))
    }

    /// Compress `data` as a TIFF writer does, except that the table is never cleared: once it holds 4096
    /// strings no more are added and the codes stay 12 bits wide. Returns the stream and the codes in it.
    fn compress(data: &[u8]) -> (Vec<u8>, Vec<u16>) {
        let mut table: BTreeMap<(u16, u8), u16> = BTreeMap::new();
        let mut next = 258_u16;
        let mut width = 9_u32;
        let mut codes = vec![(256_u16, 9_u32)];
        let mut prefix = u16::from(data[0]);
        for &b in &data[1..] {
            if let Some(&code) = table.get(&(prefix, b)) {
                prefix = code;
                continue;
            }
            codes.push((prefix, width));
            if next < 4096 {
                table.insert((prefix, b), next);
                next += 1;
                if next >= (1 << width) && width < 12 {
                    width += 1;
                }
            }
            prefix = u16::from(b);
        }
        codes.push((prefix, width));
        codes.push((257, width));
        let written = codes.iter().map(|&(code, _)| code).collect();
        (pack(&codes), written)
    }

    /// `len` bytes of a small alphabet, so that the strings of a table get long and are used again.
    fn noise(len: usize, alphabet: u32, seed: u32) -> Vec<u8> {
        let mut x = seed;
        (0..len)
            .map(|_| {
                x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
                ((x >> 16) % alphabet) as u8
            })
            .collect()
    }

    #[test]
    fn a_table_that_is_full_stays_full_and_the_codes_stay_twelve_bits() {
        // 60 000 bytes of four values fill the table of 4096 strings about a third of the way in; the
        // repeat of a stretch after that is written with the strings that were added last.
        let mut data = noise(60_000, 4, 7);
        let again = data[30_000..40_000].to_vec();
        data.extend(again);
        let (stream, written) = compress(&data);
        assert!(
            written.contains(&4094) && written.contains(&4095),
            "the last strings are used"
        );
        let (out, n) = run(&stream, data.len()).expect("valid");
        assert_eq!(n, data.len());
        assert!(
            out == data,
            "the decoded bytes are the bytes that were compressed"
        );
    }

    #[test]
    fn a_string_cut_by_the_end_of_the_output_writes_its_start_and_no_more() {
        // At every size of output, so that every string of the stream is cut at every place.
        let data = noise(2500, 3, 99);
        let (stream, written) = compress(&data);
        assert!(written.len() < data.len() / 2, "the strings are long");
        for size in 0..=data.len() {
            let (out, n) = run(&stream, size).expect("valid");
            assert_eq!(n, size);
            assert!(out == data[..size], "output of {size} bytes");
        }
    }

    #[test]
    fn a_stream_may_start_without_a_clear_code() {
        // 'A', 'B' (adds 258 = "AB"), 258, end.
        let data = pack(&[(65, 9), (66, 9), (258, 9), (257, 9)]);
        let (out, n) = run(&data, 8).expect("valid");
        assert_eq!(&out[..n], b"ABAB");
    }

    #[test]
    fn a_small_stream_decodes_by_the_rules_of_the_table() {
        // Clear, 7, 7, 258, 8, 8, End. The second 7 adds 258 = "7 7"; the code 258 then writes two
        // bytes and adds 259 = "7 7"; each 8 is a literal that adds a string.
        let data = pack(&[(256, 9), (7, 9), (7, 9), (258, 9), (8, 9), (8, 9), (257, 9)]);
        let (out, n) = run(&data, 9).expect("valid");
        assert_eq!(n, 6);
        assert_eq!(&out[..n], &[7, 7, 7, 7, 8, 8]);
    }

    #[test]
    fn a_code_that_is_the_next_entry_is_the_previous_string_and_its_first_byte() {
        // Clear, 65, 66, 258 ("A B" was added as 258 by the second code), 260: the next free
        // entry, which is 258's string followed by its first byte.
        let data = pack(&[(256, 9), (65, 9), (66, 9), (258, 9), (260, 9), (257, 9)]);
        let (out, n) = run(&data, 16).expect("valid");
        assert_eq!(&out[..n], &[65, 66, 65, 66, 65, 66, 65]);
    }

    #[test]
    fn the_code_width_grows_one_code_early() {
        // Fill the table with 253 distinct pairs so that the next free entry is 511: after the code
        // that adds entry 510 the width is ten bits. 'A' 'B' 'A' ... never repeats a pair here
        // because each pair is a fresh (a, b) of byte values.
        let mut codes: Vec<(u16, u32)> = vec![(256, 9)];
        let mut expected: Vec<u8> = Vec::new();
        let mut width = 9;
        let mut next = 258_u32;
        for i in 0..400_u32 {
            let literal = (i * 7 % 251) as u16 + 1;
            codes.push((literal, width));
            expected.push(literal as u8);
            if i > 0 {
                next += 1;
                if next + 1 >= (1 << width) && width < 12 {
                    width += 1;
                }
            }
        }
        codes.push((257, width));
        let (out, n) = run(&pack(&codes), 400).expect("valid");
        assert_eq!(n, 400);
        assert_eq!(&out[..n], &expected[..]);
        assert!(width >= 10, "the stream really crossed 511 entries");
    }

    #[test]
    fn a_stream_that_ends_early_gives_a_short_result() {
        let data = pack(&[(256, 9), (65, 9), (66, 9)]);
        let (out, n) = run(&data, 10).expect("valid so far");
        assert_eq!((&out[..n], n), (&[65, 66][..], 2));
    }

    #[test]
    fn the_old_bit_order_is_recognised_and_refused() {
        let e = run(&[0, 1, 2, 3], 4).expect_err("refused");
        assert_eq!(e.code().to_string(), "WNJ-E2003");
        let e = run(&[0, 1], 4).expect_err("two bytes are enough");
        assert_eq!(e.code().to_string(), "WNJ-E2003");
        // The bit that marks it is the lowest of the second byte, whatever the others are.
        for second in [0x03, 0x05, 0x81, 0xFF] {
            let e = run(&[0, second, 3], 4).expect_err("refused");
            assert_eq!(e.code().to_string(), "WNJ-E2003", "{second}");
        }
        // A new-style stream that starts with a zero byte but not with that second byte is fine.
        assert!(run(&[0, 2, 3], 1).is_ok());
        assert!(run(&[0, 0xFE, 3], 1).is_ok());
        // Nor is a stream of one byte or none looked at as if it had two.
        assert_eq!(run(&[0], 4).expect("short").1, 0);
        assert_eq!(run(&[], 4).expect("empty").1, 0);
    }

    #[test]
    fn the_last_code_is_read_when_it_ends_with_the_data() {
        // Eight codes of nine bits are nine bytes, with no padding and no end code.
        let codes: Vec<(u16, u32)> = std::iter::once((256, 9))
            .chain((1..=7).map(|b| (b, 9)))
            .collect();
        let data = pack(&codes);
        assert_eq!(data.len(), 9);
        let (out, n) = run(&data, 10).expect("valid");
        assert_eq!(&out[..n], &[1, 2, 3, 4, 5, 6, 7]);
    }

    #[test]
    fn what_follows_a_full_output_is_not_looked_at_not_even_by_the_clock() {
        // Clear, 'A', and a code that is not in the table: the output of one byte is full after 'A'.
        let data = pack(&[(256, 9), (65, 9), (300, 9)]);
        let (out, n) = run(&data, 1).expect("the bad code is never read");
        assert_eq!((&out[..n], n), (&[65][..], 1));
        // Ten thousand more codes after a full output do not reach the clock.
        let mut codes = vec![(256, 9), (65, 9)];
        codes.extend((0..10_000).map(|_| (66, 9)));
        let data = pack(&codes);
        let mut out = vec![0; 1];
        assert_eq!(decode(&data, &mut out, &late(data.len())).expect("full"), 1);
    }

    #[test]
    fn the_clock_is_read_every_4096_codes() {
        // Blocks of a clear code and 200 literals: every code is nine bits wide, the table never
        // grows to 511 entries between two clears.
        let codes: Vec<(u16, u32)> = (0..5000_usize)
            .map(|k| {
                if k % 201 == 0 {
                    (256, 9)
                } else {
                    ((k % 200) as u16 + 1, 9)
                }
            })
            .collect();
        let data = pack(&codes);
        // The bytes written by the first `n` codes: every code but the clears writes one.
        let after = |n: usize| (0..n).filter(|k| k % 201 != 0).count();
        let mut out = vec![0; after(4095)];
        let n = decode(&data, &mut out, &late(data.len())).expect("4095 codes");
        assert_eq!(n, out.len());
        let mut out = vec![0; after(4096)];
        let e = decode(&data, &mut out, &late(data.len())).expect_err("the 4096th reads the clock");
        assert_eq!(e.code().to_string(), "WNJ-E2011");
    }

    #[test]
    fn a_code_beyond_the_table_is_corrupt() {
        let data = pack(&[(256, 9), (65, 9), (300, 9)]);
        let e = run(&data, 10).expect_err("corrupt");
        assert_eq!(e.code().to_string(), "WNJ-E2005");
        let data = pack(&[(256, 9), (300, 9)]);
        assert!(run(&data, 10).is_err());
    }
}
