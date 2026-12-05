//! Huffman tables and the bit reader for JPEG entropy-coded data (ITU-T T.81, Annexes C and F.2.2).
//!
//! A table is built from the counts and symbols of a DHT segment with the checks libjpeg makes: the
//! lengths must form a prefix code (the all-ones code of any length is never assigned), there are at
//! most 256 symbols, and a DC table's symbols are at most 15. Decoding takes the first
//! [`LOOKAHEAD`] bits through one table look-up and the rare longer codes through the canonical
//! `maxcode`/`valoffset` walk of Figure F.16.
//!
//! The bit reader undoes byte stuffing (`FF 00` is the data byte `FF`) and stops at a marker. Past the
//! end of the data it supplies zero bits so that a look-ahead never reads out of bounds, but *using*
//! one of those bits is an error: a scan that needs more bits than the file holds is truncated.

use wanjiru_types::Result;

use super::{corrupt, truncated};

/// Codes of at most this many bits are decoded with one look-up.
const LOOKAHEAD: u32 = 9;

/// A Huffman table as a DHT segment defines it.
#[derive(Clone, Debug)]
pub(super) struct RawTable {
    /// How many codes there are of each length 1 to 16; index 0 is unused.
    pub counts: [u8; 17],
    /// The symbols, in order of code.
    pub symbols: [u8; 256],
    /// How many symbols the table defines.
    pub len: usize,
}

/// A table ready for decoding.
#[derive(Clone, Debug)]
pub(super) struct Decoder {
    /// By the next `LOOKAHEAD` bits: `(length << 8) | symbol` if a code of at most that length
    /// matches, else 0.
    lookup: [u16; 1 << LOOKAHEAD],
    /// The largest code of each length, or -1 if there is none.
    max_code: [i32; 17],
    /// The index of the first symbol of each length, minus its first code.
    offset: [i32; 17],
    symbols: [u8; 256],
}

impl Decoder {
    /// Check the table and build its decoder. `is_dc` tables may only hold the symbols 0 to 15.
    pub(super) fn build(raw: &RawTable, is_dc: bool) -> Result<Self> {
        // Figure C.1: the length of each code, in order.
        let mut sizes = [0_u8; 256];
        let mut n = 0_usize;
        for length in 1..=16_u8 {
            for _ in 0..raw.counts[usize::from(length)] {
                let Some(slot) = sizes.get_mut(n) else {
                    return Err(corrupt("a Huffman table with more than 256 codes"));
                };
                *slot = length;
                n += 1;
            }
        }
        if n != raw.len {
            return Err(corrupt(
                "a Huffman table whose symbol count does not match its lengths",
            ));
        }
        // Figure C.2: the codes. They must form a prefix code with the all-ones code unused.
        let mut codes = [0_u32; 256];
        let mut code = 0_u32;
        let mut size = if n > 0 { u32::from(sizes[0]) } else { 0 };
        let mut p = 0_usize;
        while p < n {
            while p < n && u32::from(sizes[p]) == size {
                codes[p] = code;
                code += 1;
                p += 1;
            }
            if code >= (1 << size) {
                return Err(corrupt(
                    "a Huffman table whose code lengths are not a prefix code",
                ));
            }
            code <<= 1;
            size += 1;
        }
        if is_dc && raw.symbols[..n].iter().any(|&s| s > 15) {
            return Err(corrupt("a DC Huffman table with a symbol above 15"));
        }
        let mut lookup = [0_u16; 1 << LOOKAHEAD];
        for p in 0..n {
            let length = u32::from(sizes[p]);
            if length <= LOOKAHEAD {
                let low = (codes[p] << (LOOKAHEAD - length)) as usize;
                let high = ((codes[p] + 1) << (LOOKAHEAD - length)) as usize;
                let entry = ((length as u16) << 8) | u16::from(raw.symbols[p]);
                if let Some(slots) = lookup.get_mut(low..high) {
                    slots.fill(entry);
                }
            }
        }
        let mut max_code = [-1_i32; 17];
        let mut offset = [0_i32; 17];
        let mut first = 0_usize;
        for length in 1..=16_usize {
            let count = usize::from(raw.counts[length]);
            if count > 0 {
                offset[length] = first as i32 - codes[first] as i32;
                first += count;
                max_code[length] = codes[first - 1] as i32;
            }
        }
        Ok(Self {
            lookup,
            max_code,
            offset,
            symbols: raw.symbols,
        })
    }

    /// Decode one symbol. The reader must hold at least 16 bits: call [`BitReader::ensure`] first.
    #[inline]
    pub(super) fn decode(&self, reader: &mut BitReader<'_>) -> Result<u8> {
        let peek = reader.peek16();
        // `peek` is at most 0xFFFF, so the index is below 2^LOOKAHEAD.
        let entry = self.lookup[(peek >> (16 - LOOKAHEAD)) as usize];
        if entry != 0 {
            reader.consume(u32::from(entry >> 8))?;
            return Ok(entry as u8);
        }
        self.decode_long(reader, peek)
    }

    /// Codes longer than `LOOKAHEAD` bits: Figure F.16.
    fn decode_long(&self, reader: &mut BitReader<'_>, peek: u32) -> Result<u8> {
        for length in (LOOKAHEAD + 1)..=16 {
            let code = (peek >> (16 - length)) as i32;
            if code <= self.max_code[length as usize] {
                let index = code + self.offset[length as usize];
                reader.consume(length)?;
                return usize::try_from(index)
                    .ok()
                    .and_then(|i| self.symbols.get(i))
                    .copied()
                    .ok_or_else(|| corrupt("a Huffman code that names no symbol"));
            }
        }
        // Ones are what pads the last byte of an entropy-coded segment, and no code is all ones: when only
        // such bits are left, the scan has simply run out of data.
        Err(if reader.only_padding_left() {
            truncated("the scan needs more data than the file holds")
        } else {
            corrupt("a bit pattern that is not a Huffman code")
        })
    }
}

/// F.2.2.1, EXTEND: the signed value of the `size` bits `value`.
#[inline]
pub(super) fn extend(value: u32, size: u32) -> i32 {
    let v = value as i32;
    if v < (1 << (size - 1)) {
        v - (1 << size) + 1
    } else {
        v
    }
}

/// Reads entropy-coded data bit by bit.
#[derive(Debug)]
pub(super) struct BitReader<'a> {
    data: &'a [u8],
    /// The next byte of `data` to read.
    pos: usize,
    /// The bits read ahead, the next bit being bit 63. Bits past the data are zeros.
    acc: u64,
    /// How many bits `acc` holds, the zeros past the end included.
    count: u32,
    /// How many of those bits are zeros made up past the end of the data. They are at the bottom.
    fake: u32,
    /// A marker or the end of the file has been reached: no more real bytes.
    ended: bool,
}

impl<'a> BitReader<'a> {
    /// A reader of the entropy-coded data that starts at `pos`.
    pub(super) const fn new(data: &'a [u8], pos: usize) -> Self {
        Self {
            data,
            pos,
            acc: 0,
            count: 0,
            fake: 0,
            ended: false,
        }
    }

    /// Make sure that at least 32 bits (real or made up) can be looked at.
    #[inline]
    pub(super) fn ensure(&mut self) {
        if self.count < 32 {
            self.fill();
        }
    }

    fn fill(&mut self) {
        while self.count <= 56 {
            if self.ended {
                self.fake += 8;
                self.count += 8;
                continue;
            }
            match self.data.get(self.pos) {
                None => self.ended = true,
                Some(&byte) if byte != 0xFF => {
                    self.acc |= u64::from(byte) << (56 - self.count);
                    self.count += 8;
                    self.pos += 1;
                }
                Some(_) => {
                    // FF: a stuffed zero (the data byte FF) or the start of a marker. Several FF in
                    // a row before the zero are accepted as libjpeg does.
                    let mut next = self.pos + 1;
                    while self.data.get(next) == Some(&0xFF) {
                        next += 1;
                    }
                    if self.data.get(next) == Some(&0) {
                        self.acc |= 0xFF_u64 << (56 - self.count);
                        self.count += 8;
                        self.pos = next + 1;
                    } else {
                        self.ended = true;
                    }
                }
            }
        }
    }

    /// The next 16 bits, without using them.
    #[inline]
    pub(super) const fn peek16(&self) -> u32 {
        (self.acc >> 48) as u32
    }

    /// Use `n` bits. An error if some of them were made up: the data has run out.
    #[inline]
    pub(super) fn consume(&mut self, n: u32) -> Result<()> {
        self.acc <<= n;
        self.count = self.count.saturating_sub(n);
        if self.count < self.fake {
            return Err(truncated("the scan needs more data than the file holds"));
        }
        Ok(())
    }

    /// The next `n` bits (`n` at most 16) as a number. The caller has made sure they are there.
    #[inline]
    pub(super) fn take(&mut self, n: u32) -> Result<u32> {
        if n == 0 {
            return Ok(0);
        }
        let value = (self.acc >> (64 - n)) as u32;
        self.consume(n)?;
        Ok(value)
    }

    /// Make sure of the bits and take `n` of them.
    #[inline]
    pub(super) fn bits(&mut self, n: u32) -> Result<u32> {
        self.ensure();
        self.take(n)
    }

    /// Throw away what is left of the current byte and everything read ahead. Returns how many whole
    /// bytes of data were read ahead and not used: bytes the encoder should not have written.
    pub(super) fn finish(&mut self) -> u64 {
        let real = self.count.saturating_sub(self.fake);
        self.acc = 0;
        self.count = 0;
        self.fake = 0;
        u64::from(real / 8)
    }

    /// Whether the data has ended and what is left could be the padding of its last byte: fewer than
    /// eight real bits, all ones.
    pub(super) fn only_padding_left(&self) -> bool {
        let real = self.count.saturating_sub(self.fake);
        self.ended && real < 8 && (real == 0 || (self.acc >> (64 - real)) == (1_u64 << real) - 1)
    }

    /// Where the next unread byte is: at a marker, once the reader has reached one.
    pub(super) const fn position(&self) -> usize {
        self.pos
    }

    /// Start again at `pos`, after a restart marker.
    pub(super) fn restart_at(&mut self, pos: usize) {
        self.pos = pos;
        self.acc = 0;
        self.count = 0;
        self.fake = 0;
        self.ended = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(counts: &[(usize, u8)], symbols: &[u8]) -> RawTable {
        let mut c = [0_u8; 17];
        for &(length, n) in counts {
            c[length] = n;
        }
        let mut s = [0_u8; 256];
        s[..symbols.len()].copy_from_slice(symbols);
        RawTable {
            counts: c,
            symbols: s,
            len: symbols.len(),
        }
    }

    fn decode_all(table: &Decoder, data: &[u8], n: usize) -> Result<Vec<u8>> {
        let mut reader = BitReader::new(data, 0);
        let mut out = Vec::new();
        for _ in 0..n {
            reader.ensure();
            out.push(table.decode(&mut reader)?);
        }
        Ok(out)
    }

    #[test]
    fn short_and_long_codes_decode() {
        // Lengths 1, 2, 3, 12, 12: the codes are 0, 10, 110, 1110 0000 0000, 1110 0000 0001.
        let t = Decoder::build(
            &raw(&[(1, 1), (2, 1), (3, 1), (12, 2)], &[10, 20, 30, 40, 50]),
            false,
        )
        .expect("valid");
        // Bits: 0 | 10 | 110 | 111000000000 | 111000000001 | then two bits of padding.
        let data = [0b0101_1011, 0b1000_0000, 0b0011_1000, 0b0000_0111];
        assert_eq!(
            decode_all(&t, &data, 5).expect("decodes"),
            vec![10, 20, 30, 40, 50]
        );
    }

    #[test]
    fn padding_ones_at_the_end_of_the_data_are_a_truncation_not_a_bad_code() {
        // One code, `0`. Data that is `0` then padding: asking for a second code finds only ones.
        let t = Decoder::build(&raw(&[(1, 1)], &[7]), false).expect("valid");
        let mut reader = BitReader::new(&[0b0111_1111], 0);
        reader.ensure();
        assert_eq!(t.decode(&mut reader).expect("the first code"), 7);
        reader.ensure();
        assert_eq!(
            t.decode(&mut reader).expect_err("padding").code(),
            wanjiru_types::codes::TRUNCATED
        );
        // A one in the middle of the data, with more data behind it, is a code that does not exist.
        let mut reader = BitReader::new(&[0b0111_1111, 0b0000_0000, 0b0000_0000], 0);
        reader.ensure();
        assert_eq!(t.decode(&mut reader).expect("the first code"), 7);
        reader.ensure();
        assert_eq!(
            t.decode(&mut reader).expect_err("real data").code(),
            wanjiru_types::codes::CORRUPT
        );
        // Padding that is followed by a marker is still padding.
        let mut reader = BitReader::new(&[0b0111_1111, 0xFF, 0xD9], 0);
        reader.ensure();
        assert_eq!(t.decode(&mut reader).expect("the first code"), 7);
        reader.ensure();
        assert_eq!(
            t.decode(&mut reader).expect_err("padding").code(),
            wanjiru_types::codes::TRUNCATED
        );
    }

    #[test]
    fn fifteen_ones_at_the_end_are_not_padding() {
        // Padding is fewer than eight bits. The data `0111 1111 | FF 00` is the code `0` and then fifteen
        // ones: more than the last byte can have added, so it is a bit pattern that is no code.
        let t = Decoder::build(&raw(&[(1, 1)], &[7]), false).expect("valid");
        let mut reader = BitReader::new(&[0b0111_1111, 0xFF, 0x00], 0);
        reader.ensure();
        assert_eq!(t.decode(&mut reader).expect("the first code"), 7);
        reader.ensure();
        assert_eq!(
            t.decode(&mut reader).expect_err("ones").code(),
            wanjiru_types::codes::CORRUPT
        );
    }

    #[test]
    fn fill_bytes_before_a_stuffed_zero_are_skipped() {
        // `FF FF 00` is the data byte FF behind a fill byte, as libjpeg reads it.
        let mut r = BitReader::new(&[0xFF, 0xFF, 0x00, 0xA5, 0xFF, 0xFF, 0xD9], 0);
        assert_eq!(r.bits(8).expect("the byte FF"), 0xFF);
        assert_eq!(r.bits(8).expect("the byte after it"), 0xA5);
        // Fill bytes before a marker are not data: the reader stops where they start.
        assert_eq!(
            r.bits(1).expect_err("a marker").code(),
            wanjiru_types::codes::TRUNCATED
        );
        assert_eq!(r.position(), 4);
    }

    #[test]
    fn a_table_with_no_codes_over_no_data_has_simply_run_out() {
        // Not one real bit is left and no code could match the made-up ones: the data ended, and that is a
        // truncation, not a bit pattern that is no code.
        let empty = Decoder::build(&raw(&[], &[]), false).expect("empty is fine");
        let mut reader = BitReader::new(&[], 0);
        reader.ensure();
        let e = empty.decode(&mut reader).expect_err("no data");
        assert_eq!(e.code(), wanjiru_types::codes::TRUNCATED);
    }

    #[test]
    fn using_no_bits_reads_nothing() {
        let mut reader = BitReader::new(&[0xAB], 0);
        reader.ensure();
        assert_eq!(reader.take(0).expect("nothing"), 0);
        assert_eq!(reader.take(8).expect("the byte"), 0xAB);
    }

    #[test]
    fn a_table_whose_symbol_count_disagrees_with_its_lengths_is_refused() {
        let mut table = raw(&[(1, 1)], &[7]);
        table.len = 2;
        assert!(Decoder::build(&table, false).is_err());
        table.len = 0;
        assert!(Decoder::build(&table, false).is_err());
    }

    #[test]
    fn a_table_that_is_not_a_prefix_code_is_refused() {
        // Two codes of length 1 would need the code 1, which is all ones.
        assert!(Decoder::build(&raw(&[(1, 2)], &[1, 2]), false).is_err());
        // Three codes of length 2 are fine (00, 01, 10); four are not (11 is all ones).
        assert!(Decoder::build(&raw(&[(2, 3)], &[1, 2, 3]), false).is_ok());
        assert!(Decoder::build(&raw(&[(2, 4)], &[1, 2, 3, 4]), false).is_err());
        // An empty table is allowed; using it is not.
        let empty = Decoder::build(&raw(&[], &[]), false).expect("empty is fine");
        assert!(decode_all(&empty, &[0xAA; 8], 1).is_err());
    }

    #[test]
    fn dc_tables_are_limited_to_the_symbols_zero_to_fifteen() {
        assert!(Decoder::build(&raw(&[(1, 1)], &[15]), true).is_ok());
        assert!(Decoder::build(&raw(&[(1, 1)], &[16]), true).is_err());
        assert!(Decoder::build(&raw(&[(1, 1)], &[16]), false).is_ok());
    }

    #[test]
    fn extend_is_the_signed_reading_of_the_bits() {
        assert_eq!(extend(0, 1), -1);
        assert_eq!(extend(1, 1), 1);
        assert_eq!(extend(0b00, 2), -3);
        assert_eq!(extend(0b01, 2), -2);
        assert_eq!(extend(0b10, 2), 2);
        assert_eq!(extend(0b11, 2), 3);
        assert_eq!(extend(0, 15), -32767);
        assert_eq!(extend(0x7FFF, 15), 32767);
    }

    #[test]
    fn stuffed_zeros_are_removed_and_markers_stop_the_data() {
        // FF 00 is one data byte FF; FF D9 is a marker, after which there is nothing real.
        let data = [0xFF, 0x00, 0xAB, 0xFF, 0xD9];
        let mut r = BitReader::new(&data, 0);
        assert_eq!(r.bits(8).expect("real"), 0xFF);
        assert_eq!(r.bits(8).expect("real"), 0xAB);
        // The next bits are made up, and using them is a truncation.
        assert_eq!(
            r.bits(1).expect_err("past the end").code(),
            wanjiru_types::codes::TRUNCATED
        );
        assert_eq!(r.position(), 3, "the reader stays at the marker");
    }

    #[test]
    fn leftover_bytes_are_counted() {
        let data = [0x12, 0x34, 0x56, 0x78, 0xFF, 0xD9];
        let mut r = BitReader::new(&data, 0);
        r.ensure();
        r.take(4).expect("real");
        // 4 bits of the first byte are used; 3 whole bytes and 4 bits remain, so 3 whole bytes.
        assert_eq!(r.finish(), 3);
    }
}
