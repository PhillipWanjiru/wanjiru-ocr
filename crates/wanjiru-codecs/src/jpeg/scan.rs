//! Scans: the order of the blocks, restart intervals, and the block decoders of sequential and
//! progressive Huffman coding (ITU-T T.81 Annex F.2 and G.1).
//!
//! The decoders are those of libjpeg (`jdhuff.c`, `jdphuff.c`) with one difference of policy: where
//! libjpeg warns and carries on with made-up data (a bad code, a run that leaves the block, a
//! missing restart marker, data that ends early), these return an error, because the pixels that
//! would follow are not in the file.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    reason = "coefficients are 16-bit values exactly as libjpeg's JCOEF holds them, so a DC sum or a shifted value is truncated to 16 bits as the reference decoder does; every other conversion is of a count bounded by the frame header"
)]

use wanjiru_types::Result;

use super::huffman::{BitReader, Decoder, extend};
use super::idct::idct;
use super::{NATURAL, corrupt, find_marker, truncated};
use crate::limits::Budget;

/// One component of a scan.
#[derive(Clone, Debug)]
pub(super) struct ScanComp {
    /// Index of the component in the frame.
    pub comp: usize,
    /// Blocks across and down in one MCU: the sampling factors in a scan of several components, 1
    /// and 1 in a scan of one.
    pub h: u32,
    pub v: u32,
    /// Blocks across and down that hold image data. Blocks past them, which an interleaved MCU can
    /// reach, are decoded and dropped.
    pub blocks_w: u32,
    pub blocks_h: u32,
    /// The DC table, if the scan uses one.
    pub dc: Option<Decoder>,
    /// The AC table, if the scan uses one.
    pub ac: Option<Decoder>,
}

impl ScanComp {
    fn tables(&self) -> Result<(&Decoder, &Decoder)> {
        match (&self.dc, &self.ac) {
            (Some(dc), Some(ac)) => Ok((dc, ac)),
            _ => Err(corrupt("a scan uses a Huffman table that was not defined")),
        }
    }

    fn dc_table(&self) -> Result<&Decoder> {
        self.dc
            .as_ref()
            .ok_or_else(|| corrupt("a scan uses a DC Huffman table that was not defined"))
    }

    fn ac_table(&self) -> Result<&Decoder> {
        self.ac
            .as_ref()
            .ok_or_else(|| corrupt("a scan uses an AC Huffman table that was not defined"))
    }

    /// Where the block (`bx`, `by`) is in this component's block array.
    fn index(&self, bx: u32, by: u32) -> usize {
        by as usize * self.blocks_w as usize + bx as usize
    }
}

/// What one scan is: which components, how the MCUs are laid out, and which coefficients it carries.
#[derive(Clone, Debug)]
pub(super) struct Scan {
    pub comps: Vec<ScanComp>,
    /// MCUs across and down.
    pub mcus_x: u32,
    pub mcus_y: u32,
    /// MCUs between restart markers; 0 for none.
    pub restart_interval: u32,
    /// First and last coefficient in zigzag order, and the successive-approximation bit positions.
    pub ss: usize,
    pub se: usize,
    pub ah: u32,
    pub al: u32,
}

/// The state of the entropy decoder across the scan.
#[derive(Debug)]
pub(super) struct Entropy<'a> {
    data: &'a [u8],
    pub br: BitReader<'a>,
    /// The DC predictor of each component in the scan.
    pub last_dc: [i32; 4],
    /// Blocks still to be skipped by an end-of-band run (progressive AC scans).
    pub eobrun: u32,
    to_go: u32,
    next_restart: u8,
    /// Bytes inside entropy-coded segments that were skipped or not needed.
    pub extraneous: u64,
}

impl<'a> Entropy<'a> {
    /// The decoder for the entropy-coded data that starts at `pos`.
    pub(super) const fn new(data: &'a [u8], pos: usize, restart_interval: u32) -> Self {
        Self {
            data,
            br: BitReader::new(data, pos),
            last_dc: [0; 4],
            eobrun: 0,
            to_go: restart_interval,
            next_restart: 0,
            extraneous: 0,
        }
    }

    /// Cross a restart marker: it must be the next one in the cycle. The predictors start again.
    fn restart(&mut self) -> Result<()> {
        self.extraneous += self.br.finish();
        match find_marker(self.data, self.br.position(), &mut self.extraneous) {
            None => Err(truncated(
                "the data ends where a restart marker was expected",
            )),
            Some((at, marker)) if marker == 0xD0 + self.next_restart => {
                self.br.restart_at(at + 1);
                self.next_restart = (self.next_restart + 1) & 7;
                self.last_dc = [0; 4];
                self.eobrun = 0;
                Ok(())
            }
            // Another restart marker: the sequence is broken.
            Some((_, marker)) if (0xD0..=0xD7).contains(&marker) => Err(corrupt(format!(
                "restart marker RST{} was expected, the data holds RST{}",
                self.next_restart,
                marker - 0xD0
            ))),
            // Any other marker ends the scan early: what is missing is at the end.
            Some((_, marker)) => Err(truncated(format!(
                "the scan ends at marker 0x{marker:02X} where restart marker RST{} was expected",
                self.next_restart
            ))),
        }
    }

    /// Where the entropy-coded data of the scan ended: the position to look for the next marker from.
    pub(super) fn end(&mut self) -> usize {
        self.extraneous += self.br.finish();
        self.br.position()
    }
}

/// Visit every block of the scan in order: `block(entropy, component in scan, bx, by, real)`.
/// `real` is false for the blocks an interleaved MCU has past the edge of the image.
fn walk<F>(scan: &Scan, ent: &mut Entropy<'_>, budget: &Budget, mut block: F) -> Result<()>
where
    F: FnMut(&mut Entropy<'_>, usize, u32, u32, bool) -> Result<()>,
{
    for mcu_y in 0..scan.mcus_y {
        budget.tick()?;
        for mcu_x in 0..scan.mcus_x {
            if scan.restart_interval != 0 {
                if ent.to_go == 0 {
                    ent.restart()?;
                    ent.to_go = scan.restart_interval;
                }
                ent.to_go -= 1;
            }
            for (si, sc) in scan.comps.iter().enumerate() {
                for dy in 0..sc.v {
                    for dx in 0..sc.h {
                        let bx = mcu_x * sc.h + dx;
                        let by = mcu_y * sc.v + dy;
                        let real = bx < sc.blocks_w && by < sc.blocks_h;
                        block(ent, si, bx, by, real)?;
                    }
                }
            }
        }
    }
    Ok(())
}

/// F.2.2: one block of sequential Huffman coding. `block` must be zero on entry.
fn sequential_block(
    ent: &mut Entropy<'_>,
    si: usize,
    dc: &Decoder,
    ac: &Decoder,
    block: &mut [i16; 64],
) -> Result<()> {
    ent.br.ensure();
    let size = u32::from(dc.decode(&mut ent.br)?);
    let diff = if size == 0 {
        0
    } else {
        extend(ent.br.take(size)?, size)
    };
    let last = ent.last_dc[si].wrapping_add(diff);
    ent.last_dc[si] = last;
    block[0] = last as i16;

    let mut k = 1_usize;
    while k < 64 {
        ent.br.ensure();
        let symbol = ac.decode(&mut ent.br)?;
        let run = usize::from(symbol >> 4);
        let size = u32::from(symbol & 15);
        if size != 0 {
            k += run;
            if k > 63 {
                return Err(corrupt(
                    "a run of zeros that goes beyond the end of the block",
                ));
            }
            block[NATURAL[k]] = extend(ent.br.take(size)?, size) as i16;
            k += 1;
        } else if run == 15 {
            k += 16; // ZRL: sixteen zeros
        } else {
            break; // EOB
        }
    }
    Ok(())
}

/// A sequential scan that holds every component: inverse-transform each block as it is decoded.
pub(super) fn sequential_to_planes(
    scan: &Scan,
    ent: &mut Entropy<'_>,
    budget: &Budget,
    planes: &mut [Vec<u8>],
    quant: &[[u16; 64]],
) -> Result<()> {
    walk(scan, ent, budget, |ent, si, bx, by, real| {
        let sc = &scan.comps[si];
        let (dc, ac) = sc.tables()?;
        let mut block = [0_i16; 64];
        sequential_block(ent, si, dc, ac, &mut block)?;
        if real {
            let stride = sc.blocks_w as usize * 8;
            let offset = by as usize * 8 * stride + bx as usize * 8;
            idct(
                &block,
                &quant[sc.comp],
                &mut planes[sc.comp][offset..],
                stride,
            );
        }
        Ok(())
    })
}

/// A sequential scan that holds some of the components: keep the coefficients for later.
pub(super) fn sequential_to_coefficients(
    scan: &Scan,
    ent: &mut Entropy<'_>,
    budget: &Budget,
    store: &mut [Vec<[i16; 64]>],
) -> Result<()> {
    walk(scan, ent, budget, |ent, si, bx, by, real| {
        let sc = &scan.comps[si];
        let (dc, ac) = sc.tables()?;
        if real {
            sequential_block(ent, si, dc, ac, &mut store[sc.comp][sc.index(bx, by)])
        } else {
            sequential_block(ent, si, dc, ac, &mut [0; 64])
        }
    })
}

/// A progressive scan (G.1.2): the coefficients are refined in `store`.
pub(super) fn progressive(
    scan: &Scan,
    ent: &mut Entropy<'_>,
    budget: &Budget,
    store: &mut [Vec<[i16; 64]>],
) -> Result<()> {
    let al = scan.al;
    if scan.ss == 0 {
        if scan.ah == 0 {
            // DC, first scan: the difference is coded as in a sequential scan, shifted up by `al`.
            walk(scan, ent, budget, |ent, si, bx, by, real| {
                let sc = &scan.comps[si];
                let dc = sc.dc_table()?;
                ent.br.ensure();
                let size = u32::from(dc.decode(&mut ent.br)?);
                let diff = if size == 0 {
                    0
                } else {
                    extend(ent.br.take(size)?, size)
                };
                let last = ent.last_dc[si].wrapping_add(diff);
                ent.last_dc[si] = last;
                if real {
                    store[sc.comp][sc.index(bx, by)][0] = ((last as u32) << al) as i16;
                }
                Ok(())
            })
        } else {
            // DC, refinement: one more bit of each coefficient.
            let bit = 1_i16 << al;
            walk(scan, ent, budget, |ent, si, bx, by, real| {
                let sc = &scan.comps[si];
                let one = ent.br.bits(1)?;
                if real && one != 0 {
                    store[sc.comp][sc.index(bx, by)][0] |= bit;
                }
                Ok(())
            })
        }
    } else {
        let Some(sc) = scan.comps.first() else {
            return Err(corrupt("an AC scan without a component"));
        };
        let ac = sc.ac_table()?;
        let (ss, se) = (scan.ss, scan.se);
        if scan.ah == 0 {
            walk(scan, ent, budget, |ent, _, bx, by, _| {
                ac_first(ent, ac, &mut store[sc.comp][sc.index(bx, by)], ss, se, al)
            })
        } else {
            walk(scan, ent, budget, |ent, _, bx, by, _| {
                ac_refine(ent, ac, &mut store[sc.comp][sc.index(bx, by)], ss, se, al)
            })
        }
    }
}

/// G.1.2.2: one block of the first scan of a band of AC coefficients.
fn ac_first(
    ent: &mut Entropy<'_>,
    ac: &Decoder,
    block: &mut [i16; 64],
    ss: usize,
    se: usize,
    al: u32,
) -> Result<()> {
    if ent.eobrun > 0 {
        ent.eobrun -= 1;
        return Ok(());
    }
    let mut k = ss;
    while k <= se {
        ent.br.ensure();
        let symbol = ac.decode(&mut ent.br)?;
        let run = u32::from(symbol >> 4);
        let size = u32::from(symbol & 15);
        if size != 0 {
            k += run as usize;
            if k > se {
                return Err(corrupt(
                    "a run of zeros that goes beyond the end of the band",
                ));
            }
            let value = extend(ent.br.take(size)?, size);
            block[NATURAL[k]] = ((value as u32) << al) as i16;
            k += 1;
        } else if run == 15 {
            k += 16;
        } else {
            // EOBn: this block and the next 2^n - 1 + (n further bits) have no more coefficients.
            let mut count = 1_u32 << run;
            if run != 0 {
                count += ent.br.take(run)?;
            }
            ent.eobrun = count - 1;
            break;
        }
    }
    Ok(())
}

/// Add the next bit of precision to a coefficient that is already non-zero.
#[inline]
fn correct(ent: &mut Entropy<'_>, coefficient: &mut i16, p1: i16, m1: i16) -> Result<()> {
    if ent.br.bits(1)? != 0 && (*coefficient & p1) == 0 {
        *coefficient = if *coefficient >= 0 {
            coefficient.wrapping_add(p1)
        } else {
            coefficient.wrapping_add(m1)
        };
    }
    Ok(())
}

/// G.1.2.3: one block of a refinement scan of a band of AC coefficients.
fn ac_refine(
    ent: &mut Entropy<'_>,
    ac: &Decoder,
    block: &mut [i16; 64],
    ss: usize,
    se: usize,
    al: u32,
) -> Result<()> {
    let p1 = 1_i16 << al;
    let m1 = (-1_i16) << al;
    let mut k = ss;
    if ent.eobrun == 0 {
        while k <= se {
            ent.br.ensure();
            let symbol = ac.decode(&mut ent.br)?;
            let run = u32::from(symbol >> 4);
            let size = u32::from(symbol & 15);
            let mut new_value = 0_i16;
            if size != 0 {
                if size != 1 {
                    return Err(corrupt(
                        "a refinement symbol that does not code a single bit",
                    ));
                }
                new_value = if ent.br.take(1)? != 0 { p1 } else { m1 };
            } else if run != 15 {
                // EOBn
                let mut count = 1_u32 << run;
                if run != 0 {
                    count += ent.br.take(run)?;
                }
                ent.eobrun = count;
                break;
            }
            // Step over the coefficients that are already non-zero (each takes a correction bit)
            // and over `run` that are still zero, to the one that becomes non-zero.
            let mut zeros_left = run;
            while k <= se {
                let coefficient = &mut block[NATURAL[k]];
                if *coefficient != 0 {
                    correct(ent, coefficient, p1, m1)?;
                } else if zeros_left == 0 {
                    break;
                } else {
                    zeros_left -= 1;
                }
                k += 1;
            }
            if new_value != 0 {
                if k > se {
                    return Err(corrupt("a new coefficient beyond the end of the band"));
                }
                block[NATURAL[k]] = new_value;
            }
            k += 1;
        }
    }
    if ent.eobrun > 0 {
        // The rest of the band, and the following blocks of the run, take correction bits only.
        while k <= se {
            let coefficient = &mut block[NATURAL[k]];
            if *coefficient != 0 {
                correct(ent, coefficient, p1, m1)?;
            }
            k += 1;
        }
        ent.eobrun -= 1;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use wanjiru_types::codes;

    fn restart_data(markers: &[u8]) -> Vec<u8> {
        markers.iter().flat_map(|&m| [0xFF, m]).collect()
    }

    #[test]
    fn a_restart_marker_in_sequence_is_crossed_and_the_state_starts_again() {
        let data = restart_data(&[0xD0]);
        let mut ent = Entropy::new(&data, 0, 1);
        ent.last_dc = [5, -7, 9, 11];
        ent.eobrun = 6;
        ent.restart().expect("RST0 comes first");
        assert_eq!(ent.last_dc, [0; 4]);
        assert_eq!(ent.eobrun, 0);
        assert_eq!(ent.br.position(), 2, "the data resumes after the marker");
        assert_eq!(ent.extraneous, 0);
    }

    #[test]
    fn the_restart_markers_cycle_through_eight() {
        let data = restart_data(&[0xD0, 0xD1, 0xD2, 0xD3, 0xD4, 0xD5, 0xD6, 0xD7, 0xD0, 0xD1]);
        let mut ent = Entropy::new(&data, 0, 1);
        for n in 0..10 {
            ent.restart().unwrap_or_else(|e| panic!("restart {n}: {e}"));
        }
        // The next in the cycle is RST2: RST1 again is out of sequence.
        let again = restart_data(&[0xD1]);
        let mut ent2 = Entropy::new(&again, 0, 1);
        ent2.next_restart = 2;
        assert_eq!(
            ent2.restart().expect_err("out of sequence").code(),
            codes::CORRUPT
        );
    }

    #[test]
    fn a_restart_marker_out_of_sequence_is_corrupt() {
        for found in [0xD1_u8, 0xD7] {
            let data = restart_data(&[found]);
            let mut ent = Entropy::new(&data, 0, 1);
            let e = ent.restart().expect_err("RST0 was expected");
            assert_eq!(
                e.code(),
                codes::CORRUPT,
                "RST{} where RST0 was expected",
                found - 0xD0
            );
        }
        let data = restart_data(&[0xD0]);
        let mut ent = Entropy::new(&data, 0, 1);
        ent.next_restart = 1;
        assert_eq!(
            ent.restart().expect_err("RST1 was expected").code(),
            codes::CORRUPT
        );
    }

    #[test]
    fn another_marker_where_a_restart_was_due_means_the_scan_ended_early() {
        // The markers on both sides of the restart range, EOI, and a segment marker.
        for found in [0xCF_u8, 0xD8, 0xD9, 0xDA, 0xC4, 0xFE] {
            let data = restart_data(&[found]);
            let mut ent = Entropy::new(&data, 0, 1);
            let e = ent.restart().expect_err("not a restart marker");
            assert_eq!(e.code(), codes::TRUNCATED, "marker {found:#04X}");
        }
        let mut ent = Entropy::new(&[1, 2, 3], 0, 1);
        assert_eq!(
            ent.restart().expect_err("no marker").code(),
            codes::TRUNCATED
        );
    }

    #[test]
    fn bytes_read_ahead_and_not_used_are_counted_at_a_restart_and_at_the_end() {
        // Two data bytes, read ahead as 16 bits and not used, then RST0.
        let data = [0xAA, 0xBB, 0xFF, 0xD0];
        let mut ent = Entropy::new(&data, 0, 1);
        ent.br.ensure();
        ent.restart().expect("RST0");
        assert_eq!(ent.extraneous, 2);
        // The same at the end of a scan: the position is that of the marker.
        let data = [0xAA, 0xFF, 0xD9];
        let mut ent = Entropy::new(&data, 0, 0);
        ent.br.ensure();
        assert_eq!(ent.end(), 1);
        assert_eq!(ent.extraneous, 1);
    }

    #[test]
    fn junk_between_the_data_and_a_restart_marker_is_counted() {
        let data = [0x12, 0x34, 0xFF, 0xD0];
        let mut ent = Entropy::new(&data, 0, 1);
        ent.restart().expect("RST0 after two bytes of junk");
        assert_eq!(ent.extraneous, 2);
    }

    /// A scan of one component, `h` by `v` blocks to the MCU, over a grid of `blocks_w` by `blocks_h`
    /// blocks, that refines the DC coefficients by the bit `al`.
    fn dc_refinement(h: u32, v: u32, blocks_w: u32, blocks_h: u32, al: u32) -> Scan {
        Scan {
            comps: vec![ScanComp {
                comp: 0,
                h,
                v,
                blocks_w,
                blocks_h,
                dc: None,
                ac: None,
            }],
            mcus_x: blocks_w.div_ceil(h),
            mcus_y: blocks_h.div_ceil(v),
            restart_interval: 0,
            ss: 0,
            se: 0,
            ah: al + 1,
            al,
        }
    }

    #[test]
    fn a_dc_refinement_ors_its_bit_into_the_coefficient() {
        let limits = crate::limits::Limits::default();
        let budget = Budget::new(&limits, 1);
        // (the bit being refined, the coefficient before, the bit in the data, the coefficient after):
        // a bit that is set stays set, as in libjpeg, which ORs it in.
        for (al, before, bit, after) in [
            (0_u32, 2_i16, 1_u8, 3_i16),
            (0, 3, 1, 3),
            (0, 3, 0, 3),
            (0, -4, 1, -3),
            (2, 8, 1, 12),
            (2, 12, 1, 12),
            (2, 8, 0, 8),
        ] {
            let scan = dc_refinement(1, 1, 1, 1, al);
            let data = [bit << 7];
            let mut ent = Entropy::new(&data, 0, 0);
            let mut store = vec![vec![[0_i16; 64]]];
            store[0][0][0] = before;
            progressive(&scan, &mut ent, &budget, &mut store).expect("one bit");
            assert_eq!(
                store[0][0][0], after,
                "bit {al}: {before} with the bit {bit}"
            );
        }
    }

    #[test]
    fn a_dc_refinement_reads_a_bit_for_the_blocks_past_the_edge_and_drops_it() {
        // Two blocks across in an MCU over an image one block wide: the second of each pair is padding,
        // and the data holds a bit for it all the same.
        let limits = crate::limits::Limits::default();
        let budget = Budget::new(&limits, 1);
        let scan = dc_refinement(2, 1, 1, 2, 0);
        let data = [0b1010_0000];
        let mut ent = Entropy::new(&data, 0, 0);
        let mut store = vec![vec![[0_i16; 64]; 2]];
        progressive(&scan, &mut ent, &budget, &mut store).expect("four bits");
        // The bits are 1, 0, 1, 0: the real blocks take the first and the third.
        assert_eq!((store[0][0][0], store[0][1][0]), (1, 1));
    }

    #[test]
    fn a_correction_bit_is_added_once_and_only_when_it_is_set() {
        // p1 is the bit being refined and m1 its negative. The data bits are 1 1 1 1 0.
        let data = [0b1111_0000];
        let mut ent = Entropy::new(&data, 0, 0);
        // A positive coefficient gains p1, a negative one gains m1 (its size grows)...
        let mut positive = 8_i16;
        correct(&mut ent, &mut positive, 2, -2).expect("a bit");
        assert_eq!(positive, 10);
        let mut negative = -8_i16;
        correct(&mut ent, &mut negative, 2, -2).expect("a bit");
        assert_eq!(negative, -10);
        // ...one that has the bit already is left alone, as libjpeg leaves it (it tests the two's
        // complement, so -6, which is ...11111010, has the bit 2)...
        let mut already = 10_i16;
        correct(&mut ent, &mut already, 2, -2).expect("a bit");
        assert_eq!(already, 10);
        let mut already_negative = -6_i16;
        correct(&mut ent, &mut already_negative, 2, -2).expect("a bit");
        assert_eq!(already_negative, -6);
        // ...and a bit that is not set changes nothing.
        let mut unchanged = 8_i16;
        correct(&mut ent, &mut unchanged, 2, -2).expect("a bit");
        assert_eq!(unchanged, 8);
    }
}
