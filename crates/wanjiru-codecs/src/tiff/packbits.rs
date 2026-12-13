//! `PackBits` (TIFF compression 32773), the run-length scheme of the Macintosh.
//!
//! A packet is a header byte `n` read as a signed number: 0 to 127 copies the next `n + 1` bytes,
//! -127 to -1 repeats the next byte `1 - n` times, -128 does nothing. There is no end marker, so the
//! reader stops when the output is full; what follows is not looked at. A run that would write past
//! the end of the output is cut off there, as libtiff does.

use wanjiru_types::Result;

use crate::limits::Budget;

/// Packets between two looks at the clock.
const TICK_EVERY: u32 = 4096;

/// Decode `input` into `out`; returns how many bytes of `out` were written. Fewer than `out.len()`
/// means the data ended first.
pub(super) fn decode(input: &[u8], out: &mut [u8], budget: &Budget) -> Result<usize> {
    let mut i = 0;
    let mut o = 0;
    let mut packets = 0_u32;
    while o < out.len() {
        packets += 1;
        if packets % TICK_EVERY == 0 {
            budget.tick()?;
        }
        let Some(&header) = input.get(i) else { break };
        i += 1;
        let n = header as i8;
        if n >= 0 {
            // A run cut short by the end of the output ends the loop; one cut short by the end of the
            // data leaves nothing to read, so the next turn ends it too.
            let take = (usize::from(header) + 1)
                .min(out.len() - o)
                .min(input.len() - i);
            out[o..o + take].copy_from_slice(&input[i..i + take]);
            o += take;
            i += take;
        } else if n != -128 {
            let len = 1 + usize::from(header.wrapping_neg());
            let Some(&byte) = input.get(i) else { break };
            i += 1;
            let take = len.min(out.len() - o);
            out[o..o + take].fill(byte);
            o += take;
        }
    }
    Ok(o)
}

#[cfg(test)]
mod tests {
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

    fn run(input: &[u8], size: usize) -> (Vec<u8>, usize) {
        let budget = Budget::new(&Limits::small(), input.len());
        let mut out = vec![0xEE; size];
        let n = decode(input, &mut out, &budget).expect("no deadline");
        (out, n)
    }

    #[test]
    fn literal_runs_and_repeat_runs_are_expanded() {
        // 3 literal bytes, then 'A' four times (header -3), then a no-op, then one literal.
        let packed = [2, 1, 2, 3, 0xFD, b'A', 0x80, 0, 9];
        let (out, n) = run(&packed, 8);
        assert_eq!(n, 8);
        assert_eq!(out, [1, 2, 3, b'A', b'A', b'A', b'A', 9]);
    }

    #[test]
    fn the_longest_packets_are_128_bytes() {
        let mut packed = vec![127];
        packed.extend((0..128_u8).collect::<Vec<_>>());
        packed.extend_from_slice(&[0x81, 7]); // -127: 128 copies
        let (out, n) = run(&packed, 256);
        assert_eq!(n, 256);
        assert_eq!(&out[..128], &(0..128_u8).collect::<Vec<_>>()[..]);
        assert!(out[128..].iter().all(|&b| b == 7));
    }

    #[test]
    fn a_run_past_the_end_of_the_output_is_cut_and_the_rest_ignored() {
        let (out, n) = run(&[0xFD, 5, 0, 99], 3); // four 5s into three bytes
        assert_eq!((n, out), (3, vec![5, 5, 5]));
        let (out, n) = run(&[3, 1, 2, 3, 4, 0xFF, 0xFF], 2); // a literal of four into two
        assert_eq!((n, out), (2, vec![1, 2]));
        // After some bytes are written: four 5s into the two that are left.
        let (out, n) = run(&[0, 1, 0xFD, 5], 3);
        assert_eq!((n, out), (3, vec![1, 5, 5]));
    }

    #[test]
    fn what_follows_a_full_output_is_not_looked_at_not_even_by_the_clock() {
        let mut packed = vec![3, 1, 2, 3, 4];
        packed.extend([0, 9].repeat(10_000));
        let mut out = vec![0; 4];
        assert_eq!(
            decode(&packed, &mut out, &late(packed.len())).expect("full"),
            4
        );
        assert_eq!(out, [1, 2, 3, 4]);
    }

    #[test]
    fn the_clock_is_read_every_4096_packets() {
        // One packet per byte: `[0, b]` is a literal of one.
        let packed: Vec<u8> = (0..5000_u32).flat_map(|i| [0, i as u8]).collect();
        let mut out = vec![0; 4095];
        let n = decode(&packed, &mut out, &late(packed.len())).expect("4095 packets");
        assert_eq!(n, 4095);
        let mut out = vec![0; 4096];
        let e =
            decode(&packed, &mut out, &late(packed.len())).expect_err("the 4096th reads the clock");
        assert_eq!(e.code().to_string(), "WNJ-E2011");
    }

    #[test]
    fn data_that_ends_early_gives_a_short_result() {
        assert_eq!(run(&[2, 1, 2], 10).1, 2); // a literal of three, two present
        assert_eq!(run(&[0xFD], 10).1, 0); // a repeat without its byte
        assert_eq!(run(&[0, 7, 0xFD], 10).1, 1); // after a byte that was written
        assert_eq!(run(&[], 10).1, 0);
        assert_eq!(run(&[0, 7], 1).1, 1);
    }
}
