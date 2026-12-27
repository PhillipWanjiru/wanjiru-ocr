//! CCITT bilevel coding in TIFF: modified Huffman runs (Compression 2), Group 3 (T.4, Compression 3,
//! one-dimensional or with two-dimensional lines) and Group 4 (T.6, Compression 4).
//!
//! The output is a row of bits with a 1 for each black pixel and a 0 for each white one, most
//! significant bit first. Rows are described by their changing elements: the positions where the
//! colour changes, starting from a white pixel before the row. A one-dimensional row is a list of
//! run lengths, white first; a two-dimensional row is coded against the row above (the reference
//! row) with the pass, horizontal and vertical modes of T.4 section 4.2. The first reference row of a
//! strip is white.
//!
//! What is strict: a bit pattern that is no code, a run that goes past the end of the row, a row with
//! more runs than pixels (runs of length 0 repeated), a vertical code that does not move forward and a
//! missing end-of-line code in Group 3 are errors (`WNJ-E2005`); libtiff goes on after such damage, fills the row and looks for the next end-of-line
//! code, and this decoder does not, because what follows is not in the file. Data that ends before the
//! last row is `WNJ-E2004`: the data runs out in the middle of a code, or nothing but zero bits is
//! left (the padding of the last byte, which no code is made of), or an end-of-block code comes before
//! the last row. The extension codes of the two-dimensional modes (uncompressed mode) are refused
//! (`WNJ-E2003`).
//!
//! The code tables are in [`ccitt_tables`](super::ccitt_tables).

use std::sync::OnceLock;

use wanjiru_types::{ErrorKind, Result, WnjError, codes};

use super::ccitt_tables::{BLACK, WHITE};
use super::plan::Compression;
use super::{corrupt, truncated, unsupported};
use crate::limits::Budget;

/// Longest code, in bits.
const MAX_CODE: u32 = 13;
const TABLE_SIZE: usize = 1 << MAX_CODE;

/// What a window of 13 bits means as a run-length code.
#[derive(Copy, Clone, Default)]
struct Code {
    run: u16,
    /// Length of the code in bits; 0 if the window starts no code.
    len: u8,
}

struct Tables {
    white: Vec<Code>,
    black: Vec<Code>,
}

fn tables() -> &'static Tables {
    static TABLES: OnceLock<Tables> = OnceLock::new();
    TABLES.get_or_init(|| {
        let build = |list: &[(u16, u8, u16)]| {
            let mut table = vec![Code::default(); TABLE_SIZE];
            for &(run, len, code) in list {
                let first = usize::from(code) << (MAX_CODE - u32::from(len));
                let count = 1_usize << (MAX_CODE - u32::from(len));
                for slot in &mut table[first..first + count] {
                    *slot = Code { run, len };
                }
            }
            table
        };
        Tables {
            white: build(&WHITE),
            black: build(&BLACK),
        }
    })
}

/// A reader of bits, most significant first.
struct Bits<'a> {
    data: &'a [u8],
    /// Position in bits.
    pos: usize,
}

impl<'a> Bits<'a> {
    const fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    /// The next `n` bits (at most 24), zeros past the end.
    #[inline]
    fn peek(&self, n: u32) -> u32 {
        let byte = self.pos >> 3;
        let shift = (self.pos & 7) as u32;
        let mut word: u32 = 0;
        for i in 0..4 {
            word = (word << 8) | u32::from(self.data.get(byte + i).copied().unwrap_or(0));
        }
        (word << shift) >> (32 - n)
    }

    /// Consume `n` bits; the data must have them.
    #[inline]
    fn skip(&mut self, n: u32) -> Result<()> {
        let next = self.pos + n as usize;
        if next > self.data.len() * 8 {
            return Err(truncated("CCITT data ends inside a code"));
        }
        self.pos = next;
        Ok(())
    }

    /// Go to the next byte boundary.
    fn align(&mut self) {
        self.pos = (self.pos + 7) & !7;
    }

    /// True when every bit from here to the end of the data is zero, or there are none. What is left can
    /// only be the padding of the last byte (no code is made of zeros alone), so a code that cannot be
    /// read here is missing, not wrong.
    fn only_zeros_left(&self) -> bool {
        let byte = self.pos >> 3;
        let Some(&first) = self.data.get(byte) else {
            return true;
        };
        // Shifting left drops the bits of this byte that are already read.
        first << (self.pos & 7) == 0 && self.data[byte + 1..].iter().all(|&b| b == 0)
    }

    /// The error for a window that starts no code: the data ran out, or it is damaged.
    fn no_code(&self, what: &str) -> WnjError {
        if self.only_zeros_left() {
            truncated("CCITT data ends before the last row")
        } else {
            corrupt(what)
        }
    }
}

/// One mode of a two-dimensional row.
enum Mode {
    Pass,
    Horizontal,
    Vertical(i64),
}

/// Read a mode code. `at_start` is true before the first code of a row.
fn mode(bits: &mut Bits<'_>, at_start: bool) -> Result<Mode> {
    let p = bits.peek(7);
    let (mode, len) = if p & 0x40 != 0 {
        (Mode::Vertical(0), 1)
    } else if p >> 4 == 0b011 {
        (Mode::Vertical(1), 3)
    } else if p >> 4 == 0b010 {
        (Mode::Vertical(-1), 3)
    } else if p >> 4 == 0b001 {
        (Mode::Horizontal, 3)
    } else if p >> 3 == 0b0001 {
        (Mode::Pass, 4)
    } else if p >> 1 == 0b00_0011 {
        (Mode::Vertical(2), 6)
    } else if p >> 1 == 0b00_0010 {
        (Mode::Vertical(-2), 6)
    } else if p == 0b000_0011 {
        (Mode::Vertical(3), 7)
    } else if p == 0b000_0010 {
        (Mode::Vertical(-3), 7)
    } else if p == 0b000_0001 {
        return Err(unsupported(
            "CCITT extension codes (uncompressed mode) are not decoded",
        ));
    } else if bits.peek(12) == 1 {
        return Err(if at_start {
            truncated("CCITT data ends with an end-of-block code before the last row")
        } else {
            corrupt("an end-of-line code inside a CCITT row")
        });
    } else {
        return Err(bits.no_code("a bit pattern that is no CCITT mode code"));
    };
    bits.skip(len)?;
    Ok(mode)
}

/// A run of one colour: make-up codes then a terminating code.
fn run(bits: &mut Bits<'_>, black: bool, width: u32) -> Result<u32> {
    let t = tables();
    let table = if black { &t.black } else { &t.white };
    let mut total: u32 = 0;
    loop {
        let code = table[bits.peek(MAX_CODE) as usize];
        if code.len == 0 {
            return Err(if bits.peek(12) == 1 {
                corrupt("an end-of-line code inside a CCITT row")
            } else {
                bits.no_code("a bit pattern that is no CCITT run-length code")
            });
        }
        bits.skip(u32::from(code.len))?;
        total += u32::from(code.run);
        if total > width {
            return Err(corrupt("a CCITT run goes past the end of its row"));
        }
        if code.run < 64 {
            return Ok(total);
        }
    }
}

/// Most changing elements a row can hold: one per pixel, one more for the white run of 0 that opens a row
/// that starts black, and two for the pair of 0-length runs that may close a row in horizontal mode.
const fn row_capacity(width: u32) -> usize {
    width as usize + 3
}

/// Add a changing element. A row with more than [`row_capacity`] is not a picture but runs of length 0
/// repeated until the data ends; refusing it keeps the lists at the size that was accounted for.
fn push(cur: &mut Vec<u32>, width: u32, at: u32) -> Result<()> {
    if cur.len() >= row_capacity(width) {
        return Err(corrupt("a CCITT row has more runs than it has pixels"));
    }
    cur.push(at);
    Ok(())
}

/// A one-dimensional row: runs alternate white, black, … until the row is full.
fn row_1d(bits: &mut Bits<'_>, cur: &mut Vec<u32>, width: u32) -> Result<()> {
    cur.clear();
    let mut x: u32 = 0;
    let mut black = false;
    while x < width {
        x += run(bits, black, width - x)?;
        push(cur, width, x)?;
        black = !black;
    }
    Ok(())
}

/// A two-dimensional row, coded against `reference`.
fn row_2d(bits: &mut Bits<'_>, reference: &[u32], cur: &mut Vec<u32>, width: u32) -> Result<()> {
    cur.clear();
    let w = i64::from(width);
    let mut a0: i64 = -1;
    let mut black = false;
    // The first element of the reference row to the right of a0.
    let mut ri = 0_usize;
    while a0 < w {
        while ri < reference.len() && i64::from(reference[ri]) <= a0 {
            ri += 1;
        }
        // b1 is the first changing element to the right of a0 that changes to the other colour:
        // even positions in the list change to black, odd ones to white.
        let j = if (ri & 1) == usize::from(black) {
            ri
        } else {
            ri + 1
        };
        let b1 = reference.get(j).map_or(w, |&v| i64::from(v));
        let b2 = reference.get(j + 1).map_or(w, |&v| i64::from(v));
        match mode(bits, a0 < 0)? {
            Mode::Pass => a0 = b2,
            Mode::Horizontal => {
                let first = i64::from(run(bits, black, width)?);
                let second = i64::from(run(bits, !black, width)?);
                let a1 = a0.max(0) + first;
                let a2 = a1 + second;
                if a2 > w {
                    return Err(corrupt("a CCITT run goes past the end of its row"));
                }
                push(cur, width, a1 as u32)?;
                push(cur, width, a2 as u32)?;
                a0 = a2;
            }
            Mode::Vertical(delta) => {
                let a1 = b1 + delta;
                if a1 <= a0 || a1 > w {
                    return Err(corrupt(
                        "a CCITT vertical code leaves its row or moves backwards",
                    ));
                }
                push(cur, width, a1 as u32)?;
                black = !black;
                a0 = a1;
            }
        }
    }
    Ok(())
}

/// Set the bits `from..to` of a row.
fn set_bits(row: &mut [u8], from: usize, to: usize) {
    if from >= to {
        return;
    }
    let (first, last) = (from / 8, (to - 1) / 8);
    let head = 0xFF_u8 >> (from % 8);
    let tail = 0xFF_u8 << (7 - (to - 1) % 8);
    if first == last {
        row[first] |= head & tail;
    } else {
        row[first] |= head;
        row[first + 1..last].fill(0xFF);
        row[last] |= tail;
    }
}

/// Write the black runs of a row from its changing elements.
fn paint(row: &mut [u8], changes: &[u32], width: u32) {
    for pair in changes.chunks(2) {
        let end = pair.get(1).copied().unwrap_or(width);
        set_bits(row, pair[0] as usize, end as usize);
    }
}

/// An end-of-line code: any number of zero bits, at least eleven, and a one.
fn end_of_line(bits: &mut Bits<'_>) -> Result<()> {
    let mut zeros = 0_u32;
    while bits.peek(1) == 0 {
        bits.skip(1)?;
        zeros += 1;
    }
    bits.skip(1)?;
    if zeros < 11 {
        return Err(corrupt(
            "a CCITT row does not start with an end-of-line code",
        ));
    }
    Ok(())
}

/// Decode `rows` rows of `width` pixels from `input` into `out`, which is zeroed and holds
/// `row_bytes` per row.
pub(super) fn decode(
    input: &[u8],
    kind: Compression,
    width: u32,
    rows: usize,
    row_bytes: usize,
    out: &mut [u8],
    budget: &mut Budget,
) -> Result<()> {
    // The two lists of changing elements, at the most a row can hold.
    let capacity = row_capacity(width);
    budget.reserve(2 * 4 * capacity as u64)?;
    let list = || -> Result<Vec<u32>> {
        let mut v: Vec<u32> = Vec::new();
        v.try_reserve_exact(capacity).map_err(|_| {
            WnjError::new(
                codes::LIMIT_MEMORY,
                ErrorKind::ResourceLimit,
                "tiff: cannot allocate the CCITT row lists",
            )
        })?;
        Ok(v)
    };
    let mut reference = list()?;
    let mut cur = list()?;
    let mut bits = Bits::new(input);
    for row in 0..rows {
        budget.tick()?;
        match kind {
            Compression::Rle => {
                row_1d(&mut bits, &mut cur, width)?;
                bits.align();
            }
            Compression::Group3 { two_dimensional } => {
                end_of_line(&mut bits)?;
                let one_dimensional = if two_dimensional {
                    let tag = bits.peek(1);
                    bits.skip(1)?;
                    tag == 1
                } else {
                    true
                };
                if one_dimensional {
                    row_1d(&mut bits, &mut cur, width)?;
                } else {
                    row_2d(&mut bits, &reference, &mut cur, width)?;
                }
            }
            _ => row_2d(&mut bits, &reference, &mut cur, width)?,
        }
        paint(
            &mut out[row * row_bytes..(row + 1) * row_bytes],
            &cur,
            width,
        );
        std::mem::swap(&mut reference, &mut cur);
    }
    Ok(())
}

/// How the CCITT data of a PDF image is coded: the entries of the filter's `/DecodeParms`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Fax {
    /// `/K`: negative is Group 4, zero is Group 3 in one dimension, positive is Group 3 with rows coded in two
    /// dimensions between rows coded in one.
    pub k: i32,
    /// `/Columns`: pixels in a row.
    pub columns: u32,
    /// The rows to read: `/Rows`, or the height of the image when `/Rows` is absent.
    pub rows: u32,
    /// `/EndOfLine`: the data has end-of-line codes. They are accepted where they are, whether this is set or not.
    pub end_of_line: bool,
    /// `/EncodedByteAlign`: every row starts on a byte boundary.
    pub byte_align: bool,
    /// `/BlackIs1`: a black pixel is a 1 bit in the result, not a 0 bit.
    pub black_is_1: bool,
}

/// What [`fax`](crate::embedded::fax) read.
#[derive(Debug)]
pub struct FaxPage {
    /// The samples of a PDF image of one bit a pixel: rows padded to whole bytes, a black pixel a 0 unless
    /// [`Fax::black_is_1`] is set. The rows that were not read are white.
    pub data: Vec<u8>,
    /// How many rows were read.
    pub rows: u32,
    /// What stopped the reading before the last row, if anything did: damage in the data, the end of the data, or
    /// an end-of-block code that came early.
    pub stopped: Option<WnjError>,
}

/// The length in bits of an end-of-line code at the read position, fill bits included: at least eleven zeros and
/// a one. `None` if the data holds no such code here.
fn eol_ahead(bits: &Bits<'_>) -> Option<u32> {
    let total = bits.data.len() * 8;
    let mut pos = bits.pos;
    while pos < total {
        if pos.trailing_zeros() >= 3 && bits.data[pos >> 3] == 0 {
            pos += 8;
            continue;
        }
        if bits.data[pos >> 3] & (0x80 >> (pos & 7)) != 0 {
            let zeros = pos - bits.pos;
            return if zeros >= 11 {
                u32::try_from(zeros + 1).ok()
            } else {
                None
            };
        }
        pos += 1;
    }
    None
}

/// Read what comes before a row and the row. `Ok(false)` is an end-of-block code where a row should be.
fn fax_row(bits: &mut Bits<'_>, fax: &Fax, reference: &[u32], cur: &mut Vec<u32>) -> Result<bool> {
    let width = fax.columns;
    // Without end-of-line codes the padding comes right after the row, and the next row starts on a byte.
    if fax.byte_align && (fax.k < 0 || !fax.end_of_line) {
        bits.align();
    }
    let mut one_dimensional = fax.k == 0;
    let mut tagged = false;
    let mut eols = 0_u32;
    if fax.k >= 0 {
        while let Some(n) = eol_ahead(bits) {
            bits.skip(n)?;
            eols += 1;
            if eols > 1 {
                return Ok(false);
            }
            if fax.k > 0 {
                one_dimensional = bits.peek(1) == 1;
                bits.skip(1)?;
                tagged = true;
            }
        }
        if eols == 0 && fax.byte_align {
            bits.align();
        }
        if fax.k > 0 && !tagged {
            one_dimensional = bits.peek(1) == 1;
            bits.skip(1)?;
        }
    }
    if fax.k < 0 || !one_dimensional {
        row_2d(bits, reference, cur, width)?;
    } else {
        row_1d(bits, cur, width)?;
    }
    Ok(true)
}

/// Decode the CCITT data of a PDF image. Damage after the first rows is not an error: the rows read are kept,
/// the others are white and [`FaxPage::stopped`] says what happened. Only the limits of the caller fail the call.
pub fn decode_fax(input: &[u8], fax: &Fax, budget: &mut Budget) -> Result<FaxPage> {
    let (width, rows) = (fax.columns, fax.rows);
    budget.check_image(u64::from(width), u64::from(rows))?;
    let row_bytes = (width as usize).div_ceil(8);
    let total = row_bytes * rows as usize;
    budget.produce(total as u64)?;
    let mut out = budget.alloc(total)?;
    let capacity = row_capacity(width);
    budget.reserve(2 * 4 * capacity as u64)?;
    let list = || -> Result<Vec<u32>> {
        let mut v: Vec<u32> = Vec::new();
        v.try_reserve_exact(capacity).map_err(|_| {
            WnjError::new(
                codes::LIMIT_MEMORY,
                ErrorKind::ResourceLimit,
                "pdf: cannot allocate the CCITT row lists",
            )
        })?;
        Ok(v)
    };
    let mut reference = list()?;
    let mut cur = list()?;
    let mut bits = Bits::new(input);
    let mut done = 0_u32;
    let mut stopped = None;
    for row in 0..rows as usize {
        budget.tick()?;
        match fax_row(&mut bits, fax, &reference, &mut cur) {
            Ok(true) => {
                paint(
                    &mut out[row * row_bytes..(row + 1) * row_bytes],
                    &cur,
                    width,
                );
                std::mem::swap(&mut reference, &mut cur);
                done += 1;
            }
            Ok(false) => {
                stopped = Some(truncated(
                    "the CCITT data ends with an end-of-block code before the last row",
                ));
                break;
            }
            Err(e) if e.kind() == ErrorKind::ResourceLimit => return Err(e),
            Err(e) => {
                stopped = Some(e);
                break;
            }
        }
    }
    if !fax.black_is_1 {
        for byte in &mut out {
            *byte = !*byte;
        }
    }
    Ok(FaxPage {
        data: out,
        rows: done,
        stopped,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::time::Duration;

    use crate::limits::Limits;

    fn at(data: &[u8], pos: usize) -> Bits<'_> {
        Bits { data, pos }
    }

    /// The bytes of a string of `0` and `1`, padded with zero bits.
    fn bits(text: &str) -> Vec<u8> {
        let mut out = vec![0_u8; text.len().div_ceil(8)];
        for (i, c) in text.bytes().enumerate() {
            if c == b'1' {
                out[i / 8] |= 0x80 >> (i % 8);
            }
        }
        out
    }

    const WHITE_0: &str = "00110101";
    const BLACK_0: &str = "0000110111";
    const WHITE_3: &str = "1000";
    const WHITE_5: &str = "1100";
    const WHITE_16: &str = "101010";
    const BLACK_1: &str = "010";
    const BLACK_5: &str = "0011";
    const BLACK_8: &str = "000101";
    const BLACK_16: &str = "0000010111";
    const HORIZONTAL: &str = "001";
    const PASS: &str = "0001";
    const VERTICAL_0: &str = "1";
    const VERTICAL_LEFT_1: &str = "010";
    const END_OF_LINE: &str = "000000000001";

    fn decode_rows(data: &[u8], kind: Compression, width: u32, rows: usize) -> Result<Vec<u8>> {
        let mut budget = Budget::new(&Limits::small(), data.len());
        let row_bytes = (width as usize).div_ceil(8);
        let mut out = vec![0; row_bytes * rows];
        decode(data, kind, width, rows, row_bytes, &mut out, &mut budget).map(|()| out)
    }

    #[test]
    fn nothing_but_zeros_left_is_the_end_of_the_data() {
        assert!(at(&[], 0).only_zeros_left());
        assert!(at(&[0xFF], 8).only_zeros_left());
        assert!(at(&[0xFF], 9).only_zeros_left());
        assert!(at(&[0, 0, 0], 0).only_zeros_left());
        // The padding of the last byte, after the bits of the code before it.
        assert!(at(&[0b1111_0000], 4).only_zeros_left());
        assert!(!at(&[0b1111_0000], 3).only_zeros_left());
        // A one anywhere after the position is something that may be a code.
        assert!(!at(&[0b0000_0001], 0).only_zeros_left());
        assert!(!at(&[0, 0, 0b0000_0001], 0).only_zeros_left());
        assert!(!at(&[0b0000_0001], 7).only_zeros_left());
        assert!(at(&[0b0000_0001], 8).only_zeros_left());
        // A one before the position was read already.
        assert!(at(&[0b1000_0000], 1).only_zeros_left());
        assert!(at(&[0b0000_0001, 0], 8).only_zeros_left());
        assert!(!at(&[0, 0b1000_0000], 8).only_zeros_left());
        assert!(at(&[0, 0b1000_0000], 9).only_zeros_left());
        // A one in the very next byte, with nothing after it.
        assert!(!at(&[0, 0b0000_0001], 0).only_zeros_left());
        assert!(!at(&[0, 0b1000_0000], 0).only_zeros_left());
        assert!(!at(&[0, 0b1000_0000], 7).only_zeros_left());
        assert!(!at(&[0b1000_0000, 0b1000_0000], 1).only_zeros_left());
    }

    #[test]
    fn the_bits_past_the_end_of_the_data_are_zeros() {
        assert_eq!(at(&[], 0).peek(24), 0);
        assert_eq!(at(&[0xFF], 0).peek(16), 0xFF00);
        assert_eq!(at(&[0xFF], 5).peek(8), 0xE0);
        assert_eq!(at(&[0xFF, 0xFF, 0xFF], 7).peek(24), 0xFF_FF80);
        assert_eq!(at(&[0xFF; 4], 7).peek(24), 0xFF_FFFF);
        assert_eq!(at(&[0xFF], 9).peek(4), 0);
        assert_eq!(at(&[0xA5, 0x5A], 4).peek(8), 0x55);
        assert_eq!(at(&[0xA5, 0x5A], 4).peek(1), 0);
        assert_eq!(at(&[0xA5, 0x5A], 8).peek(3), 0b010);
    }

    #[test]
    fn a_code_cannot_be_read_past_the_end_of_the_data() {
        let skip = |data: &[u8], pos: usize, n: u32| match at(data, pos).skip(n) {
            Ok(()) => "ok".to_string(),
            Err(e) => e.code().to_string(),
        };
        // Up to the last bit is fine; one bit more is not.
        assert_eq!(skip(&[0xFF], 0, 8), "ok");
        assert_eq!(skip(&[0xFF], 0, 9), "WNJ-E2004");
        assert_eq!(skip(&[0xFF], 0, 16), "WNJ-E2004");
        assert_eq!(skip(&[0xFF, 0xFF], 0, 16), "ok");
        assert_eq!(skip(&[0xFF, 0xFF], 0, 17), "WNJ-E2004");
        assert_eq!(skip(&[0xFF], 5, 3), "ok");
        assert_eq!(skip(&[0xFF], 5, 4), "WNJ-E2004");
        assert_eq!(skip(&[], 0, 0), "ok");
        assert_eq!(skip(&[], 0, 1), "WNJ-E2004");
        let mut inside = at(&[0xFF, 0xFF], 3);
        inside.skip(10).expect("inside the data");
        assert_eq!(inside.pos, 13);
    }

    #[test]
    fn a_window_that_starts_no_code_is_missing_data_or_damage() {
        let code = |data: &[u8], pos: usize| at(data, pos).no_code("damage").code().to_string();
        // Only padding is left: the stream is cut off.
        assert_eq!(code(&[0b1111_0000], 4), "WNJ-E2004");
        assert_eq!(code(&[], 0), "WNJ-E2004");
        // A one is left somewhere: what is there is not a code, and that is damage.
        assert_eq!(code(&[0, 0, 0b0000_0001], 0), "WNJ-E2005");
        assert_eq!(code(&[0b0000_0001], 0), "WNJ-E2005");
    }

    #[test]
    fn an_end_of_line_inside_a_row_is_damage_and_at_the_start_of_one_it_is_the_end_of_the_data() {
        let refused = |text: &str, rows: usize| {
            let e = decode_rows(&bits(text), Compression::Group4, 16, rows).expect_err("refused");
            e.code().to_string()
        };
        // After a horizontal mode that put a0 at 4, and after one made of two runs of length 0, which
        // leaves a0 at 0: the row is not finished, so the code is in the wrong place.
        let two = "01111";
        assert_eq!(
            refused(&format!("{HORIZONTAL}{two}{END_OF_LINE}"), 1),
            "WNJ-E2005"
        );
        assert_eq!(
            refused(&format!("{HORIZONTAL}{WHITE_0}{BLACK_0}{END_OF_LINE}"), 1),
            "WNJ-E2005"
        );
        // After a vertical code that left the row unfinished.
        assert_eq!(
            refused(
                &format!("{VERTICAL_0}{HORIZONTAL}{WHITE_0}{BLACK_0}{END_OF_LINE}"),
                2
            ),
            "WNJ-E2005"
        );
        // Before the first code of a row it is the end-of-block code, and the data has ended.
        assert_eq!(refused(END_OF_LINE, 1), "WNJ-E2004");
        assert_eq!(
            refused(&format!("{VERTICAL_0}{END_OF_LINE}"), 2),
            "WNJ-E2004"
        );
        assert_eq!(
            refused(&format!("{VERTICAL_0}{END_OF_LINE}{END_OF_LINE}"), 2),
            "WNJ-E2004"
        );
    }

    #[test]
    fn a_pass_code_with_nothing_to_pass_ends_the_row() {
        // The reference row has no changing element for b2, so b2 is the end of the row: after the pass
        // code the row is done, and the next code belongs to the next row.
        let rows = |text: &str, n: usize| decode_rows(&bits(text), Compression::Group4, 8, n);
        assert_eq!(
            rows(&format!("{PASS}{VERTICAL_0}"), 2).expect("white, white"),
            [0, 0]
        );
        // Under a white row (whose only changing element is the end of the row) too.
        assert_eq!(
            rows(&format!("{VERTICAL_0}{PASS}{VERTICAL_0}"), 3).expect("white, white, white"),
            [0, 0, 0]
        );
    }

    #[test]
    fn a_vertical_code_cannot_put_the_first_changing_element_before_the_row() {
        // Row 1 is black from its first pixel. In row 2 the first changing element of the row above is
        // at 0, so the code that moves one pixel to the left of it would put a1 at -1.
        let text = format!("{HORIZONTAL}{WHITE_0}{BLACK_8}{VERTICAL_LEFT_1}");
        let e = decode_rows(&bits(&text), Compression::Group4, 8, 2).expect_err("before the row");
        assert_eq!(e.code().to_string(), "WNJ-E2005");
        // Following the row above (changing elements 0 and 8) with the two codes that fit it is fine.
        let text = format!("{HORIZONTAL}{WHITE_0}{BLACK_8}{VERTICAL_0}{VERTICAL_0}");
        assert_eq!(
            decode_rows(&bits(&text), Compression::Group4, 8, 2).expect("black, then black"),
            [0xFF, 0xFF]
        );
    }

    #[test]
    fn a_row_that_ends_black_with_no_closing_element_is_black_to_its_end() {
        // VL3 under a white row (b1 is 8) puts a1 at 5. The pass code after it has no b2 and ends the row,
        // so the changing elements are 5 alone: black from there to the end of the row.
        let one = format!("0000010{PASS}");
        assert_eq!(
            decode_rows(&bits(&one), Compression::Group4, 8, 1).expect("black"),
            [0x07]
        );
        // The row below has the same colours, with the changing elements 5 and 8.
        let two = format!("{one}{VERTICAL_0}{VERTICAL_0}");
        assert_eq!(
            decode_rows(&bits(&two), Compression::Group4, 8, 2).expect("black"),
            [0x07, 0x07]
        );
    }

    #[test]
    fn an_end_of_line_is_eleven_zeros_or_more_and_a_one() {
        let eol = |text: &str| {
            let data = bits(text);
            let mut reader = Bits::new(&data);
            match end_of_line(&mut reader) {
                Ok(()) => format!("ok at {}", reader.pos),
                Err(e) => e.code().to_string(),
            }
        };
        assert_eq!(eol(END_OF_LINE), "ok at 12");
        // Fill bits: any number of zeros more.
        assert_eq!(eol(&format!("0{END_OF_LINE}")), "ok at 13");
        assert_eq!(eol(&format!("{}1", "0".repeat(18))), "ok at 19");
        // Ten zeros, six, one, none: not an end-of-line code.
        assert_eq!(eol(&format!("{}1", "0".repeat(10))), "WNJ-E2005");
        assert_eq!(eol(&format!("{}1", "0".repeat(6))), "WNJ-E2005");
        assert_eq!(eol(&format!("{}1", "0".repeat(5))), "WNJ-E2005");
        assert_eq!(eol("01"), "WNJ-E2005");
        assert_eq!(eol("1"), "WNJ-E2005");
        assert_eq!(eol("11"), "WNJ-E2005");
        // Zeros to the end of the data: it has ended before the one.
        assert_eq!(eol(&"0".repeat(16)), "WNJ-E2004");
        assert_eq!(eol(&"0".repeat(8)), "WNJ-E2004");
    }

    #[test]
    fn a_vertical_code_must_move_forward_and_stay_inside_the_row() {
        let rows = |text: &str, n: usize| decode_rows(&bits(text), Compression::Group4, 8, n);
        let code = |text: &str, n: usize| rows(text, n).expect_err("refused").code().to_string();
        // One pixel past the end of the row, and further: b1 is 8 under a white row.
        assert_eq!(code("011", 1), "WNJ-E2005");
        assert_eq!(code("000011", 1), "WNJ-E2005");
        assert_eq!(code("0000011", 1), "WNJ-E2005");
        assert_eq!(rows(VERTICAL_0, 1).expect("up to the end is the row"), [0]);
        // Row 1 has one black pixel, at 3: its changing elements are 3, 4 and 8. In row 2 the first V0
        // puts a1 at 3, and the element to its right in the row above is at 4, so the codes that move
        // three, two and one pixel to the left of it land on 1, 2 and 3: not forward of a0 = 3.
        let first = format!("{HORIZONTAL}{WHITE_3}{BLACK_1}{VERTICAL_0}{VERTICAL_0}");
        for backwards in [VERTICAL_LEFT_1, "000010", "0000010"] {
            assert_eq!(
                code(&format!("{first}{backwards}"), 2),
                "WNJ-E2005",
                "{backwards}"
            );
        }
        // The codes that move forward are fine: V0 to 4, then V0 to the end of the row.
        assert_eq!(
            rows(&format!("{first}{VERTICAL_0}{VERTICAL_0}"), 2).expect("forward"),
            [0x10, 0x10]
        );
        // And VR1 from 4 to 5 and then to the end.
        assert_eq!(
            rows(&format!("{first}011{VERTICAL_0}"), 2).expect("forward by one more"),
            [0x10, 0x18]
        );
    }

    #[test]
    fn a_horizontal_mode_that_overflows_the_row_is_damage_whichever_run_does_it() {
        let code = |text: &str| {
            let e = decode_rows(&bits(text), Compression::Group4, 8, 1).expect_err("refused");
            e.code().to_string()
        };
        // The first run alone is longer than the row, and the data ends after it.
        assert_eq!(code(&format!("{HORIZONTAL}{WHITE_16}")), "WNJ-E2005");
        // The second one is.
        assert_eq!(
            code(&format!("{HORIZONTAL}{WHITE_0}{BLACK_16}")),
            "WNJ-E2005"
        );
        // Each run fits in the row and the two together do not: 5 + 5 > 8.
        assert_eq!(
            code(&format!("{HORIZONTAL}{WHITE_5}{BLACK_5}")),
            "WNJ-E2005"
        );
    }

    #[test]
    fn a_row_of_zero_length_runs_is_refused_where_the_lists_would_outgrow_their_room() {
        // A row of 16 pixels has room for 19 changing elements. Runs of length 0 add elements and no
        // pixels, so a row of them could go on until the data ends; it is an error instead.
        let one_dimensional = |pairs: usize| {
            bits(&format!(
                "{}{WHITE_16}",
                format!("{WHITE_0}{BLACK_0}").repeat(pairs)
            ))
        };
        assert_eq!(
            decode_rows(&one_dimensional(9), Compression::Rle, 16, 1).expect("19 elements fit"),
            [0, 0]
        );
        let e = decode_rows(&one_dimensional(10), Compression::Rle, 16, 1).expect_err("21");
        assert_eq!(e.code().to_string(), "WNJ-E2005");
        // The same in horizontal mode, which adds two elements at a time.
        let horizontal = |pairs: usize| {
            bits(&format!(
                "{}{HORIZONTAL}{WHITE_16}{BLACK_0}",
                format!("{HORIZONTAL}{WHITE_0}{BLACK_0}").repeat(pairs)
            ))
        };
        assert_eq!(
            decode_rows(&horizontal(8), Compression::Group4, 16, 1).expect("18 elements fit"),
            [0, 0]
        );
        let e = decode_rows(&horizontal(9), Compression::Group4, 16, 1).expect_err("20");
        assert_eq!(e.code().to_string(), "WNJ-E2005");
        // And with nothing but zero-length runs for as long as the data lasts.
        let endless = bits(&format!("{WHITE_0}{BLACK_0}").repeat(10_000));
        let e = decode_rows(&endless, Compression::Rle, 16, 1).expect_err("endless");
        assert_eq!(e.code().to_string(), "WNJ-E2005");
    }

    #[test]
    fn the_two_lists_of_changing_elements_are_what_the_budget_is_charged() {
        let data = bits(&"1".repeat(4));
        let mut budget = Budget::new(&Limits::small(), data.len());
        let mut out = vec![0; 4 * 2];
        decode(&data, Compression::Group4, 16, 4, 2, &mut out, &mut budget).expect("white");
        // Two lists of `row_capacity` entries of 4 bytes.
        assert_eq!(budget.peak_memory(), 2 * 4 * 19);
        let mut limits = Limits::small();
        limits.max_memory = 2 * 4 * 19 - 1;
        let mut budget = Budget::new(&limits, data.len());
        let e = decode(&data, Compression::Group4, 16, 4, 2, &mut out, &mut budget)
            .expect_err("one short");
        assert_eq!(e.code().to_string(), "WNJ-E2007");
    }

    #[test]
    fn the_clock_is_read_for_each_row() {
        let data = bits(&"1".repeat(4));
        let limits = Limits {
            deadline: Some(Duration::ZERO),
            ..Limits::small()
        };
        let mut budget = Budget::new(&limits, data.len());
        std::thread::sleep(Duration::from_millis(2));
        let mut out = vec![0; 4 * 2];
        let e =
            decode(&data, Compression::Group4, 16, 4, 2, &mut out, &mut budget).expect_err("late");
        assert_eq!(e.code().to_string(), "WNJ-E2011");
    }

    fn fax(k: i32, columns: u32, rows: u32) -> Fax {
        Fax {
            k,
            columns,
            rows,
            end_of_line: false,
            byte_align: false,
            black_is_1: true,
        }
    }

    fn read_fax(text: &str, params: &Fax) -> FaxPage {
        let data = bits(text);
        let mut budget = Budget::new(&Limits::small(), data.len());
        decode_fax(&data, params, &mut budget).expect("within the limits")
    }

    /// Runs of white 5, black 8 and white 3 in a row of 16 pixels.
    fn run_row() -> String {
        format!("{WHITE_5}{BLACK_8}{WHITE_3}")
    }

    #[test]
    fn a_pdf_group_4_image_reads_as_the_tiff_one_does() {
        let row0 = format!("{HORIZONTAL}{WHITE_3}{BLACK_5}{VERTICAL_0}");
        let text = format!("{row0}{VERTICAL_0}{VERTICAL_0}{VERTICAL_0}");
        let page = read_fax(&text, &fax(-1, 16, 2));
        assert!(page.stopped.is_none());
        assert_eq!(
            (page.rows, page.data.as_slice()),
            (2, &[0x1F, 0, 0x1F, 0][..])
        );
        let tiff = decode_rows(&bits(&text), Compression::Group4, 16, 2).expect("decodes");
        assert_eq!(tiff, page.data);
        // The default of a PDF image: a black pixel is a 0.
        let plain = Fax {
            black_is_1: false,
            ..fax(-1, 16, 2)
        };
        assert_eq!(read_fax(&text, &plain).data, [0xE0, 0xFF, 0xE0, 0xFF]);
    }

    #[test]
    fn group_3_rows_may_follow_one_another_without_codes_between_them() {
        let text = format!("{}{}", run_row(), run_row());
        let page = read_fax(&text, &fax(0, 16, 2));
        assert!(page.stopped.is_none());
        assert_eq!(page.data, [0x07, 0xF8, 0x07, 0xF8]);
    }

    #[test]
    fn rows_aligned_to_bytes_need_their_padding_skipped_without_taking_it_for_a_code() {
        // 14 bits and two bits of padding, twice; the padding and the zeros that start the next code must not be
        // taken together for an end-of-line code.
        let text = format!("{}00{}00", run_row(), run_row());
        let aligned = Fax {
            byte_align: true,
            ..fax(0, 16, 2)
        };
        let page = read_fax(&text, &aligned);
        assert!(page.stopped.is_none());
        assert_eq!(page.data, [0x07, 0xF8, 0x07, 0xF8]);
    }

    #[test]
    fn end_of_line_codes_fill_bits_and_the_closing_block_are_read() {
        let eol = END_OF_LINE;
        let text = format!(
            "{eol}{}0000{eol}{}{eol}{eol}{eol}{eol}{eol}{eol}",
            run_row(),
            run_row()
        );
        let page = read_fax(&text, &fax(0, 16, 2));
        assert!(page.stopped.is_none());
        assert_eq!(page.data, [0x07, 0xF8, 0x07, 0xF8]);
        // The same asked for three rows: the block closes after two.
        let page = read_fax(&text, &fax(0, 16, 3));
        assert_eq!(page.rows, 2);
        assert_eq!(
            page.stopped.as_ref().map(WnjError::code),
            Some(codes::TRUNCATED)
        );
        assert_eq!(&page.data[4..], [0, 0]);
    }

    #[test]
    fn group_3_in_two_dimensions_tags_every_row() {
        let eol = END_OF_LINE;
        // A row in one dimension (tag 1), then the same row against it (tag 0): three vertical codes.
        let text = format!(
            "{eol}1{}{eol}0{VERTICAL_0}{VERTICAL_0}{VERTICAL_0}",
            run_row()
        );
        let page = read_fax(&text, &fax(4, 16, 2));
        assert!(page.stopped.is_none());
        assert_eq!(page.data, [0x07, 0xF8, 0x07, 0xF8]);
        // Without end-of-line codes the tag bits are still there.
        let text = format!("1{}0{VERTICAL_0}{VERTICAL_0}{VERTICAL_0}", run_row());
        assert_eq!(
            read_fax(&text, &fax(4, 16, 2)).data,
            [0x07, 0xF8, 0x07, 0xF8]
        );
    }

    #[test]
    fn damage_keeps_the_rows_before_it_and_whitens_the_rest() {
        let row0 = format!("{HORIZONTAL}{WHITE_3}{BLACK_5}{VERTICAL_0}");
        // A second row that starts with a bit pattern that is no mode code.
        let text = format!("{row0}00000010");
        let page = read_fax(
            &text,
            &Fax {
                black_is_1: false,
                ..fax(-1, 16, 3)
            },
        );
        assert_eq!(page.rows, 1);
        assert!(page.stopped.is_some());
        assert_eq!(page.data, [0xE0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
        // An end-of-block code before the last row is the end of the data, not damage.
        let text = format!("{row0}{END_OF_LINE}{END_OF_LINE}");
        let page = read_fax(&text, &fax(-1, 16, 3));
        assert_eq!(page.rows, 1);
        assert_eq!(page.stopped.map(|e| e.code()), Some(codes::TRUNCATED));
    }

    #[test]
    fn the_limits_of_the_caller_still_fail_the_call() {
        let data = bits(VERTICAL_0);
        let mut budget = Budget::new(&Limits::small(), data.len());
        let huge = fax(-1, 1 << 20, 1 << 20);
        let e = decode_fax(&data, &huge, &mut budget).expect_err("too many pixels");
        assert_eq!(e.code(), codes::LIMIT_PIXELS);
        let mut limits = Limits::small();
        limits.deadline = Some(Duration::ZERO);
        let mut budget = Budget::new(&limits, data.len());
        std::thread::sleep(Duration::from_millis(2));
        let e = decode_fax(&data, &fax(-1, 16, 1), &mut budget).expect_err("late");
        assert_eq!(e.code(), codes::DEADLINE);
    }
}
