//! DEFLATE (RFC 1951) and zlib (RFC 1950) decompression, in safe Rust.
//!
//! PNG, TIFF (Deflate), PDF (`FlateDecode`) and ICC profiles in PNG all use it, and all hand it bytes
//! from untrusted files. Three rules shape the code:
//!
//! - **The caller bounds the output.** `max_out` is the most bytes the stream may produce; one byte more
//!   fails with the error code the caller names (a PNG whose data is longer than its header says is
//!   corrupt; an ICC profile longer than the cap is a limit). The output buffer is grown through the
//!   [`Budget`], never by an unchecked push, so a stream cannot allocate its way past the memory limit.
//! - **It accepts what zlib accepts.** Over-subscribed or incomplete code sets, a missing end-of-block
//!   code, a distance beyond the output so far, a bad stored-block length, a block type of 3, a
//!   preset dictionary and a bad check value are all errors; an incomplete code is allowed only as the
//!   single one-bit code zlib allows. The differential tests compare every verdict with Python's zlib on
//!   thousands of damaged streams.
//! - **Time is checked.** The deadline of the budget is tested at every block and every 4096 symbols.
//!
//! Decoding uses a ten-bit lookup table for short codes and the canonical-code walk of `puff.c` for the
//! rest.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    reason = "bit counts, code lengths and table indices are bounded by the format (at most 16 bits, 15-bit codes, 288 symbols) and every length that comes from the data is checked before it is used"
)]

use wanjiru_types::{ErrorCode, ErrorKind, Result, WnjError, codes};

use crate::checksum::adler32;
use crate::limits::Budget;

/// Bits resolved by one table lookup.
const FAST_BITS: u32 = 10;
const FAST_SIZE: usize = 1 << FAST_BITS;
/// Longest code length DEFLATE allows.
const MAX_CODE_BITS: usize = 15;

/// Base lengths of length symbols 257..=285.
const LENGTH_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
/// Extra bits of length symbols 257..=285.
const LENGTH_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
/// Base distances of distance symbols 0..=29.
const DISTANCE_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
/// Extra bits of distance symbols 0..=29.
const DISTANCE_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];
/// The order in which the code-length code lengths are stored.
const CODE_LENGTH_ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

/// What a decompression returned.
#[derive(Debug)]
pub struct Inflated {
    /// The decompressed bytes.
    pub data: Vec<u8>,
    /// Bytes of the input the stream occupied, including the zlib header and check value.
    pub consumed: usize,
}

fn corrupt(message: &str) -> WnjError {
    WnjError::new(
        codes::CORRUPT,
        ErrorKind::Corrupt,
        format!("deflate: {message}"),
    )
}

fn truncated() -> WnjError {
    WnjError::new(
        codes::TRUNCATED,
        ErrorKind::Corrupt,
        "deflate: the compressed data ends before the stream does",
    )
}

/// Decompress a zlib stream (a two-byte header, DEFLATE data, an Adler-32 check value).
///
/// `size_hint` is the expected output size, used to allocate once; `max_out` is the most the stream may
/// produce, and exceeding it fails with `overflow`. Bytes after the stream are not looked at.
pub fn zlib(
    input: &[u8],
    size_hint: usize,
    max_out: usize,
    overflow: ErrorCode,
    budget: &mut Budget,
) -> Result<Inflated> {
    if input.len() < 2 {
        return Err(truncated());
    }
    let (cmf, flg) = (input[0], input[1]);
    if cmf & 0x0F != 8 {
        return Err(corrupt(
            "the zlib header names a compression method other than deflate",
        ));
    }
    if cmf >> 4 > 7 {
        return Err(corrupt(
            "the zlib header declares a window larger than 32 KiB",
        ));
    }
    if (u32::from(cmf) * 256 + u32::from(flg)) % 31 != 0 {
        return Err(corrupt("the zlib header check fails"));
    }
    if flg & 0x20 != 0 {
        return Err(corrupt("the zlib stream needs a preset dictionary"));
    }
    let inner = deflate(&input[2..], size_hint, max_out, overflow, budget)?;
    let end = 2 + inner.consumed;
    let Some(check) = input.get(end..end + 4) else {
        return Err(truncated());
    };
    let expected = u32::from_be_bytes([check[0], check[1], check[2], check[3]]);
    if adler32(&inner.data) != expected {
        return Err(corrupt("the Adler-32 check value does not match"));
    }
    Ok(Inflated {
        data: inner.data,
        consumed: end + 4,
    })
}

/// Decompress a raw DEFLATE stream (no header, no check value). See [`zlib`] for the arguments.
pub fn deflate(
    input: &[u8],
    size_hint: usize,
    max_out: usize,
    overflow: ErrorCode,
    budget: &mut Budget,
) -> Result<Inflated> {
    let mut decoder = Decoder {
        bits: Bits::new(input),
        out: Vec::new(),
        end: 0,
        max_out,
        overflow,
        budget,
        symbols_seen: 0,
    };
    decoder.ensure(size_hint.min(max_out))?;
    decoder.run()?;
    let consumed = decoder.bits.consumed();
    Ok(Inflated {
        data: decoder.out,
        consumed,
    })
}

/// A little-endian bit reader over a byte slice. Reads past the end return zero bits; [`Bits::consume`]
/// is what notices that they were not real.
struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
    acc: u64,
    n: u32,
}

impl<'a> Bits<'a> {
    const fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            acc: 0,
            n: 0,
        }
    }

    /// Top the accumulator up to at least 56 bits, or to everything that is left.
    #[inline]
    fn refill(&mut self) {
        if let Some(chunk) = self.data.get(self.pos..self.pos + 8) {
            let word = u64::from_le_bytes([
                chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
            ]);
            self.acc |= word << self.n;
            let taken = (63 - self.n) >> 3;
            self.pos += taken as usize;
            self.n += taken << 3;
        } else {
            while self.n < 56 && self.pos < self.data.len() {
                self.acc |= u64::from(self.data[self.pos]) << self.n;
                self.pos += 1;
                self.n += 8;
            }
        }
    }

    #[inline]
    const fn peek15(&self) -> u32 {
        (self.acc & 0x7FFF) as u32
    }

    #[inline]
    fn consume(&mut self, count: u32) -> Result<()> {
        if count > self.n {
            return Err(truncated());
        }
        self.acc >>= count;
        self.n -= count;
        Ok(())
    }

    /// `count` bits (at most 16), least significant first.
    #[inline]
    fn take(&mut self, count: u32) -> Result<u32> {
        if count > self.n {
            return Err(truncated());
        }
        let value = (self.acc & ((1_u64 << count) - 1)) as u32;
        self.acc >>= count;
        self.n -= count;
        Ok(value)
    }

    /// Give back the whole bytes the accumulator holds and drop the partial one: the reader is then at
    /// the next byte boundary of the stream.
    fn align(&mut self) {
        self.pos -= (self.n / 8) as usize;
        self.n = 0;
        self.acc = 0;
    }

    /// Bytes of the input used so far, counting a partly read byte as used.
    const fn consumed(&self) -> usize {
        self.pos - (self.n / 8) as usize
    }
}

/// How strict to be about a code that does not use up all of its code space.
#[derive(Copy, Clone, PartialEq, Eq)]
enum Completeness {
    /// The code-length code: must be complete.
    Complete,
    /// Literal/length and distance codes: complete, or a single one-bit code (zlib's rule).
    AllowSingle,
}

/// A canonical Huffman code: a lookup table for the short codes, counts for the rest.
struct Huffman {
    /// `(symbol << 4) | length` for codes of at most [`FAST_BITS`] bits, indexed by the next bits of
    /// the stream; zero where the code is longer or unused.
    fast: [u16; FAST_SIZE],
    /// Number of codes of each length.
    count: [u16; MAX_CODE_BITS + 1],
    /// Symbols ordered by code length, then by symbol.
    symbols: [u16; 288],
}

impl Huffman {
    /// Build the code for `lengths` (one per symbol; zero means unused).
    fn build(
        lengths: &[u8],
        completeness: Completeness,
    ) -> core::result::Result<Box<Self>, &'static str> {
        let mut count = [0_u16; MAX_CODE_BITS + 1];
        for &length in lengths {
            count[usize::from(length)] += 1;
        }
        let used = lengths.len() - usize::from(count[0]);
        count[0] = 0;
        let mut table = Box::new(Self {
            fast: [0; FAST_SIZE],
            count,
            symbols: [0; 288],
        });
        if used == 0 {
            // No symbols at all: allowed (a block of literals has no distances); any use is an error.
            return Ok(table);
        }
        let max = (1..=MAX_CODE_BITS)
            .rev()
            .find(|&l| count[l] != 0)
            .unwrap_or(0);
        let mut left: i32 = 1;
        for &c in &count[1..] {
            left = (left << 1) - i32::from(c);
            if left < 0 {
                return Err("an over-subscribed set of codes");
            }
        }
        if left > 0 && (completeness == Completeness::Complete || max != 1) {
            return Err("an incomplete set of codes");
        }
        let mut offsets = [0_u16; MAX_CODE_BITS + 2];
        for len in 1..=MAX_CODE_BITS {
            offsets[len + 1] = offsets[len] + count[len];
        }
        // First code of each length, and the symbols in canonical order.
        let mut next_code = [0_u32; MAX_CODE_BITS + 2];
        let mut code = 0_u32;
        for len in 1..=MAX_CODE_BITS {
            code = (code + u32::from(count[len - 1])) << 1;
            next_code[len] = code;
        }
        // `count[0]` was zeroed above, which is what the recurrence needs for length 1.
        for (symbol, &length) in lengths.iter().enumerate() {
            let length = usize::from(length);
            if length == 0 {
                continue;
            }
            let slot = usize::from(offsets[length]);
            offsets[length] += 1;
            table.symbols[slot] = symbol as u16;
            let assigned = next_code[length];
            next_code[length] += 1;
            if length <= FAST_BITS as usize {
                // The stream delivers a code most significant bit first, so the table is indexed by
                // the bit-reversed code, repeated for every value of the bits above the code.
                let reversed = (assigned.reverse_bits() >> (32 - length)) as usize;
                let entry = ((symbol as u16) << 4) | length as u16;
                let mut index = reversed;
                while index < FAST_SIZE {
                    table.fast[index] = entry;
                    index += 1 << length;
                }
            }
        }
        Ok(table)
    }

    /// Decode one symbol.
    #[inline]
    fn decode(&self, bits: &mut Bits<'_>) -> Result<u16> {
        let peek = bits.peek15();
        let entry = self.fast[(peek as usize) & (FAST_SIZE - 1)];
        if entry != 0 {
            bits.consume(u32::from(entry & 15))?;
            return Ok(entry >> 4);
        }
        self.decode_slow(peek, bits)
    }

    /// The canonical-code walk, for codes longer than the table and for invalid ones.
    #[cold]
    fn decode_slow(&self, peek: u32, bits: &mut Bits<'_>) -> Result<u16> {
        let (mut code, mut first, mut index) = (0_i32, 0_i32, 0_i32);
        for len in 1..=MAX_CODE_BITS {
            code |= ((peek >> (len - 1)) & 1) as i32;
            let count = i32::from(self.count[len]);
            if code - count < first {
                bits.consume(len as u32)?;
                return Ok(self.symbols[(index + (code - first)) as usize]);
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        // Nothing matched: distinguish "the stream ended" from "this is not a code".
        if bits.n < MAX_CODE_BITS as u32 {
            Err(truncated())
        } else {
            Err(corrupt("an invalid Huffman code"))
        }
    }
}

struct Decoder<'a, 'b> {
    bits: Bits<'a>,
    out: Vec<u8>,
    /// `min(capacity, max_out)`: how far `out` may grow without asking.
    end: usize,
    max_out: usize,
    overflow: ErrorCode,
    budget: &'b mut Budget,
    symbols_seen: u32,
}

impl Decoder<'_, '_> {
    fn overflow_error(&self) -> WnjError {
        let kind = if self.overflow == codes::CORRUPT {
            ErrorKind::Corrupt
        } else {
            ErrorKind::ResourceLimit
        };
        WnjError::new(
            self.overflow,
            kind,
            format!(
                "deflate: the stream produces more than the {} bytes allowed",
                self.max_out
            ),
        )
    }

    /// Make room for `additional` more bytes, through the budget.
    fn ensure(&mut self, additional: usize) -> Result<()> {
        let len = self.out.len();
        let Some(need) = len.checked_add(additional) else {
            return Err(self.overflow_error());
        };
        if need > self.max_out {
            return Err(self.overflow_error());
        }
        let capacity = self.out.capacity();
        if need > capacity {
            let target = need
                .max(capacity.saturating_mul(2))
                .max(4096)
                .min(self.max_out);
            self.budget.reserve((target - capacity) as u64)?;
            self.out.try_reserve_exact(target - len).map_err(|_| {
                WnjError::new(
                    codes::LIMIT_MEMORY,
                    ErrorKind::ResourceLimit,
                    format!("deflate: cannot allocate {target} bytes"),
                )
            })?;
        }
        self.end = self.out.capacity().min(self.max_out);
        Ok(())
    }

    fn run(&mut self) -> Result<()> {
        let mut fixed: Option<(Box<Huffman>, Box<Huffman>)> = None;
        loop {
            self.budget.tick()?;
            self.bits.refill();
            let header = self.bits.take(3)?;
            match header >> 1 {
                0 => self.stored()?,
                1 => {
                    if fixed.is_none() {
                        fixed = Some(fixed_codes()?);
                    }
                    if let Some((literals, distances)) = &fixed {
                        self.compressed(literals, distances)?;
                    }
                }
                2 => {
                    let (literals, distances) = self.dynamic_codes()?;
                    self.compressed(&literals, &distances)?;
                }
                _ => return Err(corrupt("a block of the reserved type 3")),
            }
            if header & 1 == 1 {
                return Ok(());
            }
        }
    }

    fn stored(&mut self) -> Result<()> {
        self.bits.align();
        let Some(header) = self.bits.data.get(self.bits.pos..self.bits.pos + 4) else {
            return Err(truncated());
        };
        let len = usize::from(u16::from_le_bytes([header[0], header[1]]));
        let complement = u16::from_le_bytes([header[2], header[3]]);
        if complement != !(len as u16) {
            return Err(corrupt(
                "a stored block whose length and its complement disagree",
            ));
        }
        let start = self.bits.pos + 4;
        let Some(payload) = self.bits.data.get(start..start + len) else {
            return Err(truncated());
        };
        self.ensure(len)?;
        self.out.extend_from_slice(payload);
        self.bits.pos = start + len;
        Ok(())
    }

    fn dynamic_codes(&mut self) -> Result<(Box<Huffman>, Box<Huffman>)> {
        self.bits.refill();
        let literal_count = self.bits.take(5)? as usize + 257;
        let distance_count = self.bits.take(5)? as usize + 1;
        let length_code_count = self.bits.take(4)? as usize + 4;
        if literal_count > 286 || distance_count > 30 {
            return Err(corrupt("too many length or distance symbols"));
        }
        let mut code_lengths = [0_u8; 19];
        for &slot in &CODE_LENGTH_ORDER[..length_code_count] {
            self.bits.refill();
            code_lengths[slot] = self.bits.take(3)? as u8;
        }
        let length_code = Huffman::build(&code_lengths, Completeness::Complete)
            .map_err(|why| corrupt(&format!("the code-length code is {why}")))?;
        let total = literal_count + distance_count;
        let mut lengths = [0_u8; 286 + 30];
        let mut at = 0;
        while at < total {
            self.bits.refill();
            let symbol = length_code.decode(&mut self.bits)?;
            if symbol < 16 {
                lengths[at] = symbol as u8;
                at += 1;
                continue;
            }
            let (value, repeat) = match symbol {
                16 => {
                    if at == 0 {
                        return Err(corrupt(
                            "a repeat of the previous length with no previous length",
                        ));
                    }
                    (lengths[at - 1], 3 + self.bits.take(2)? as usize)
                }
                17 => (0, 3 + self.bits.take(3)? as usize),
                _ => (0, 11 + self.bits.take(7)? as usize),
            };
            if at + repeat > total {
                return Err(corrupt(
                    "a run of code lengths that goes past the last symbol",
                ));
            }
            lengths[at..at + repeat].fill(value);
            at += repeat;
        }
        if lengths[256] == 0 {
            return Err(corrupt("a block with no end-of-block code"));
        }
        let literals = Huffman::build(&lengths[..literal_count], Completeness::AllowSingle)
            .map_err(|why| corrupt(&format!("the literal/length code is {why}")))?;
        let distances = Huffman::build(&lengths[literal_count..total], Completeness::AllowSingle)
            .map_err(|why| corrupt(&format!("the distance code is {why}")))?;
        Ok((literals, distances))
    }

    fn compressed(&mut self, literals: &Huffman, distances: &Huffman) -> Result<()> {
        loop {
            self.symbols_seen = self.symbols_seen.wrapping_add(1);
            if self.symbols_seen % 4096 == 0 {
                self.budget.tick()?;
            }
            // 15 + 5 + 15 + 13 = 48 bits is the most one symbol with its distance needs.
            self.bits.refill();
            let symbol = literals.decode(&mut self.bits)?;
            if symbol < 256 {
                if self.out.len() == self.end {
                    self.ensure(1)?;
                }
                self.out.push(symbol as u8);
                continue;
            }
            if symbol == 256 {
                return Ok(());
            }
            let index = usize::from(symbol) - 257;
            if index >= LENGTH_BASE.len() {
                return Err(corrupt("a length symbol that does not exist"));
            }
            let length = usize::from(LENGTH_BASE[index])
                + self.bits.take(u32::from(LENGTH_EXTRA[index]))? as usize;
            let distance_symbol = usize::from(distances.decode(&mut self.bits)?);
            if distance_symbol >= DISTANCE_BASE.len() {
                return Err(corrupt("a distance symbol that does not exist"));
            }
            let distance = usize::from(DISTANCE_BASE[distance_symbol])
                + self.bits.take(u32::from(DISTANCE_EXTRA[distance_symbol]))? as usize;
            if distance > self.out.len() {
                return Err(corrupt(
                    "a distance that reaches before the start of the output",
                ));
            }
            if self.out.len() + length > self.end {
                self.ensure(length)?;
            }
            self.copy_match(distance, length);
        }
    }

    /// Append `length` bytes copied from `distance` bytes back. `distance <= out.len()` and the room
    /// has been made.
    #[inline]
    fn copy_match(&mut self, distance: usize, length: usize) {
        let start = self.out.len() - distance;
        if distance >= length {
            self.out.extend_from_within(start..start + length);
        } else if distance == 1 {
            let byte = self.out[start];
            let len = self.out.len();
            self.out.resize(len + length, byte);
        } else {
            // The source overlaps the bytes being written. Everything from `start` on is periodic with
            // period `distance`, so each round may copy a whole number of periods: the amount copied
            // doubles, and the last round copies what is left.
            let mut remaining = length;
            while remaining > 0 {
                let chunk = remaining.min(self.out.len() - start);
                self.out.extend_from_within(start..start + chunk);
                remaining -= chunk;
            }
        }
    }
}

/// The fixed codes of block type 1.
fn fixed_codes() -> Result<(Box<Huffman>, Box<Huffman>)> {
    let mut lengths = [8_u8; 288];
    lengths[144..256].fill(9);
    lengths[256..280].fill(7);
    let literals = Huffman::build(&lengths, Completeness::Complete)
        .map_err(|why| corrupt(&format!("internal: the fixed literal code is {why}")))?;
    // Thirty-two five-bit codes fill the code space; symbols 30 and 31 are refused when they are used.
    let distances = Huffman::build(&[5_u8; 32], Completeness::Complete)
        .map_err(|why| corrupt(&format!("internal: the fixed distance code is {why}")))?;
    Ok((literals, distances))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::limits::Limits;

    fn run(input: &[u8], max_out: usize) -> Result<Inflated> {
        let mut budget = Budget::new(&Limits::default(), input.len());
        zlib(input, 0, max_out, codes::CORRUPT, &mut budget)
    }

    /// `zlib.compress(b"hello")`.
    const HELLO: [u8; 13] = [
        0x78, 0x9C, 0xCB, 0x48, 0xCD, 0xC9, 0xC9, 0x07, 0x00, 0x06, 0x2C, 0x02, 0x15,
    ];

    #[test]
    fn a_known_stream_decodes_and_reports_what_it_used() {
        let done = run(&HELLO, 100).expect("valid");
        assert_eq!(done.data, b"hello");
        assert_eq!(done.consumed, HELLO.len());
        // Bytes after the stream are left alone.
        let mut longer = HELLO.to_vec();
        longer.extend_from_slice(b"trailing");
        assert_eq!(run(&longer, 100).expect("valid").consumed, HELLO.len());
    }

    #[test]
    fn a_stored_block_is_copied() {
        // zlib level 0 of "abc": header, a final stored block of length 3, the Adler-32.
        let stream = [
            0x78, 0x01, 0x01, 0x03, 0x00, 0xFC, 0xFF, b'a', b'b', b'c', 0x02, 0x4D, 0x01, 0x27,
        ];
        assert_eq!(run(&stream, 10).expect("valid").data, b"abc");
    }

    #[test]
    fn the_header_is_checked() {
        let with = |cmf: u8, flg: u8| {
            let mut s = HELLO;
            s[0] = cmf;
            s[1] = flg;
            run(&s, 100).expect_err("bad header").code()
        };
        assert_eq!(with(0x79, 0x9C), codes::CORRUPT); // method 9
        assert_eq!(with(0x88, 0x1C), codes::CORRUPT); // 64 KiB window
        assert_eq!(with(0x78, 0x9D), codes::CORRUPT); // FCHECK fails
        assert_eq!(with(0x78, 0xBB), codes::CORRUPT); // preset dictionary (FCHECK holds)
    }

    #[test]
    fn every_truncation_is_an_error_and_the_error_is_truncated_for_whole_missing_tails() {
        for len in 0..HELLO.len() {
            let error = run(&HELLO[..len], 100).expect_err("incomplete");
            assert!(
                error.code() == codes::TRUNCATED || error.code() == codes::CORRUPT,
                "{len}: {error}"
            );
        }
        assert_eq!(
            run(&HELLO[..HELLO.len() - 1], 100)
                .expect_err("no last byte")
                .code(),
            codes::TRUNCATED
        );
    }

    #[test]
    fn a_bad_checksum_is_corrupt() {
        let mut s = HELLO;
        s[12] ^= 1;
        assert_eq!(
            run(&s, 100).expect_err("bad Adler-32").code(),
            codes::CORRUPT
        );
    }

    #[test]
    fn the_output_bound_is_exact() {
        assert!(run(&HELLO, 5).is_ok());
        assert_eq!(
            run(&HELLO, 4).expect_err("one byte too many").code(),
            codes::CORRUPT
        );
        assert_eq!(
            run(&HELLO, 0).expect_err("nothing allowed").code(),
            codes::CORRUPT
        );
    }

    #[test]
    fn overlapping_matches_repeat_the_period() {
        // zlib.compress(b"abcabcabcabcabcabc") codes "abc" then one match of length 15, distance 3.
        let stream = [
            0x78, 0x9C, 0x4B, 0x4C, 0x4A, 0x4E, 0x44, 0x45, 0x00, 0x41, 0x7C, 0x06, 0xE5,
        ];
        let done = run(&stream, 100).expect("valid");
        assert_eq!(done.data, b"abcabcabcabcabcabc");
    }
}
