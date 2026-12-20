# Performance budgets

What "fast enough" means for each part of the system, and what has been measured so far. Every contract
under `crates/*/CONTRACT.md` points here from its *Budget* section.

Status of this file: **Phase 2, in progress.** Eight entries are measured, in nine rows (the pieces that existed in
Phase 1: geometry, maths, DocIR, evaluation, the command line). Fifteen entries for the image operations and the page
chain, in sixteen rows, are measured too (*Phase 2: image operations*): their time targets are met, after one miss that
is told in full (rotation, 5 times too slow at first), and one memory target is missed by 0.1 % and stays missed
(*B-imgproc-07*). Four entries for the ingest pipeline, in five rows, are measured too (*Phase 2: the ingest pipeline*):
their targets, set before the pipeline was written, are all met, with room (the cost model was cautious). The rest are
defined and wait for their crate. Two budgets are missed and are reported as missed (see *B-docir-01* and
*B-imgproc-07*).

## Rules

1. **The target comes before the measurement.** An entry gets its number, and the reason for it, before
   the first run. A number chosen after seeing the result is a description, not a budget, and is labelled
   *recorded*.
2. **A miss stays a miss.** A target changes only by a dated line in the entry with the reason, and the
   earlier target and the miss stay in the history. Nothing is tightened or loosened to turn a red row
   green.
3. **Report a middle and a spread, never a single time.** Every figure here is the median of repeated runs
   of the work, with the fastest and slowest repetition, and each program run is repeated three times on
   its own (see *Measuring*).
4. **Say where it ran.** A timing without its machine line is not quoted anywhere. The machine line is
   printed by the program itself.
5. **Release builds only.** A debug build is never timed.
6. **A regression rule needs a quiet machine.** The contract for `wanjiru-math` says a regression of more
   than 5 % blocks a merge once the reference machine is fixed (Phase 10). Until then nothing blocks;
   a drop beyond 5 % on one machine in one session is looked at by hand. See *The 5 % rule and noise*.
7. **No budget is met by dropping work.** A faster result that skips a check, a validation or a
   verification does not count.

## Measuring

```sh
cargo build --release -p wanjiru-cli --bins --examples
./target/release/examples/budgets
```

`--bins` matters: `B-cli-01` starts the `wanjiru` binary that is already built, and without it the program
can time an out-of-date build without saying so. The program prints the machine line and one table. Run it
three times with nothing else running on the machine; do not run it next to `cargo`, a test run, the
mutation check (`tools/oracles/mutants.py`) or the coverage survey. Entries that exist only in a later
phase are measured by that phase's benchmark and added here with the same columns.

## Where the numbers come from, and where they do not

All figures below were measured in the development sandbox, **not** on the reference machine, which does not
exist yet:

```
Machine: Intel(R) Xeon(R) Processor @ 2.10GHz; 2 logical CPUs; linux x86_64
Build: release
```

The sandbox is a shared virtual machine. It reported a processor at 2.8 GHz earlier in the phase and 2.1 GHz
for this run, which is a reason to compare only numbers measured in the same session. They are good for
finding a change that costs a factor of two, and for ranking the parts of one pipeline. They are not
good for quoting a latency to anyone, and they must not appear in a datasheet, a release note or a claim
about the engine.

## Measured in Phase 1

Three separate runs of the program on an idle machine. *Median* is the median of the three runs' medians;
*spread* is the smallest and largest of those three medians. A spread wider than about 5 % of the median
means the machine was noisy and the digit after it means little.

| ID | What | Target | Median | Spread | Status |
|---|---|---|---|---|---|
| B-types-01 | `Affine::then`, per call | none set | 10.0 ns | 9.8 to 10.0 ns | recorded |
| B-types-01 | `Affine::apply`, per call (includes the two multiplications that keep the point bounded) | none set | 9.9 ns | 9.9 to 10.0 ns | recorded |
| B-math-01 | Myers edit distance, 5,000 x 5,000 symbols over 26 letters | none set | 2.02 ms | 2.01 to 2.46 ms | recorded |
| B-math-02 | Clopper-Pearson interval, k = 50,000 of n = 10^5, 95 % (the middle of the range, where the search is longest) | none set | 4.34 ms | 4.24 to 4.41 ms | recorded |
| B-math-03 | SHA-256 over 16 MiB (about 246 MB/s, no hardware acceleration, by design) | none set | 68.19 ms | 67.56 to 69.21 ms | recorded |
| B-math-04 | `exp`, one million arguments in [-30, 30] (about 86 million per second) | none set | 11.57 ms | 10.41 to 11.63 ms | recorded |
| B-docir-01 | parse, validate and canonicalise one document of 1,000,484 bytes | **below 20 ms** | **23.62 ms** | 23.32 to 23.94 ms | **missed**, by 3.6 ms (18 %) |
| B-eval-01 | `evaluate`, 360 invoices with a baseline, 2,000 resamples | **under 2 s** | 87.12 ms | 86.85 to 92.47 ms | met, with a margin of about 23 times |
| B-cli-01 | `wanjiru version`, process start to exit (p95 between 1.09 and 1.80 ms; 201 runs per program run) | none set | 1.22 ms | 0.93 to 1.38 ms | recorded |

"None set" means the contract names the entry and asks for it to be recorded, but gives no number. Those
rows are a baseline: they say what a later change is compared with, and they are the first numbers that the
Phase 10 regression rule will use.

### B-docir-01: a miss, and what is known about it

The target (below 20 ms for a 1 MB document) was written into the contract before anything was measured. The
measured median is 23.62 ms over three runs, 3.6 ms or 18 % too slow. The three stages, each timed alone on
the already parsed value where that applies:

| Stage | Median of three runs | Spread |
|---|---|---|
| strict parse | 9.06 ms | 8.73 to 12.56 ms |
| schema validation | 8.42 ms | 7.20 to 8.62 ms |
| canonical form (RFC 8785) | 5.64 ms | 5.40 to 5.76 ms |

The stages add up to about 23.1 ms, which agrees with the total of 23.6 ms. The whole pipeline therefore
runs at about 42 MB/s, strict parsing alone at about 110 MB/s.

Two things were done before this measurement and are in the code now: an integer shortcut in the number
formatter (checked against the general path by a test and, for the general path, against Node's `JSON.stringify`
as the independent oracle), and a validator that extends one shared path buffer instead of allocating a new string for every key and index.
Figures reported earlier in this phase (89 ms before those changes and 57 ms after) were taken while other jobs
were using the same two processors; they are not comparable with this table and are not used. The code from
before the changes was not measured again, so this file makes **no claim** about how much the changes gained.

What would close the gap, in order of expected effect, each to be measured before it is believed:

1. **Compile the validator.** Validation walks the schema as data on every call. Turning the schema into a
   tree of checks once would remove most of its 8.4 ms. If the cost halved, the total would be about 19.4 ms:
   this is arithmetic on the table, not a result.
2. **Reduce allocation in the parser.** Strings and object keys are copied; borrowing from the input would
   save allocation and memory traffic.
3. **Check the target against real documents.** One megabyte is a deliberately large DocIR. In Phase 3 the
   first real pages will show how large a page's DocIR is. If a page is a few tens of kilobytes, the
   meaningful budget is per page, and Phase 3 restates it per page with the measured size and the reason.
   This entry keeps its miss either way (rule 2).

Nothing about the miss is urgent: no code depends on this path being fast yet, and being wrong about
the shape of the data is more costly than being slow.

### B-eval-01: a target that was easy

The target of under 2 s was met by a factor of about 23, so it was too loose to catch a regression. It is
not tightened here (rule 2), because tightening it after seeing the result would be choosing the target by
the measurement. The baseline above is the number the regression rule will use. The timing is of the
machinery only: the verdict of that fixture run (fail) is a property of the synthetic fixture, which was
built to show each verdict, and is not evidence about any engine.

### The 5 % rule and noise

Across the three runs, the median of one entry moved by 2 % (`B-types-01`) up to 22 % (`B-math-01`, 2.01 to
2.46 ms) and 49 % (`B-cli-01`, which starts a process). A merge gate that fires at 5 % on a machine like this
would block on noise. So the rule is not a threshold on one number: in Phase 10 it becomes a comparison of
repeated runs on the fixed machine, blocking only when the lower end of a bootstrap interval for the ratio
of medians is above 1.05 (the same method the evaluation harness uses for paired relative changes). Until that
exists, rule 6 stands: nothing blocks, and a suspicious drop is looked at by hand.

## Phase 2: image operations (targets set on 2026-12-13, before any operation was written)

Every row has its number and its reason, written before any operation existed. The measurements came with the change
that added the operations, under the same IDs (*Measured in Phase 2*, below), and no target was edited after that
(rule 2).

**Where the page budget comes from.** The tightest of the quality contracts is the receipt's: 800 ms at the median per
page (`B-engine-01`). The plan for Phase 2 gives ingest and preprocessing 140 ms of it, 17.5 %. ADR-012 splits those
140 ms: 70 ms to decode a 3.87-megapixel page (A4 at 200 dpi, 1,654 x 2,339 = 3,868,706 pixels), which leaves
**70 ms** for the operations below and for the pipeline's own copying. `B-ingest-01` is the whole 140 ms, measured end
to end when the ingest pipeline exists (R5); `B-imgproc-15` is the 70 ms.

**Cost model.** One pass over the pixels costs about 1 ns per pixel: the decoders of this phase write a 3.87-megapixel
grey page by copying in 0.52 ms, an RGB page in 1.48 ms and expand a bilevel page in 3.52 ms, which is 0.13 to 0.9 ns
per pixel (`docs/lab/2026-12-12.md`, section 6). A multiply-accumulate that is not shared with a neighbour costs about
another nanosecond in safe scalar code, with no SIMD (the plan keeps a SIMD kernel only if it is at least twice as
fast). A target is the number of passes and taps of the intended algorithm times that, rounded up for borders and
set-up. Where the algorithm is the one the plan spends the 70 ms on, the row says so.

**Units.** "Per MP" is per megapixel of the input, except for the upscaling row, where it is per megapixel of the
output. "Scratch" is the memory allocated beyond the input and the output, in bytes per pixel of the same image, at the
peak. All images are 8-bit grey unless the row says RGB. Every row is timed on the real-glyph page of the corpus
(`tests/corpora/glyphs`, an A4 page at 200 dpi) or on a reduced copy of it, as the row says.

| ID | What | Target, ms per MP | Scratch, bytes per pixel | Reason |
|---|---|---|---|---|
| B-imgproc-01 | `to_grey`, RGB page | 1.5 | 0 | one pass, three multiply-accumulates |
| B-imgproc-02 | `resize`, Box, half the size on each axis | 3.0 | 0.5 | two taps on each axis, one intermediate of half the width |
| B-imgproc-03 | `resize`, Bilinear, twice the size on each axis (per MP of output) | 4.0 | 0.5 | two taps on each axis, the horizontal pass on the smaller image |
| B-imgproc-04 | `gaussian_blur`, sigma 2 | 25 | 2 | 9 folded taps on each axis, a 16-bit intermediate |
| B-imgproc-05 | `box_blur`, window 31 x 31 | 8 | 2 | running sums: constant work per pixel, a 16-bit intermediate |
| B-imgproc-06 | `erode` and `dilate`, window 31 x 31 | 12 | 1 | van Herk and Gil-Werman: three comparisons per pixel on each axis |
| B-imgproc-07 | `sauvola`, window 31 | 25 | 16 | two integral images of 8 bytes per pixel, eight look-ups and a square root per pixel |
| B-imgproc-08 | `otsu_threshold` and `threshold` | 2 | 0 | a histogram pass and a threshold pass |
| B-imgproc-09 | `label_components`, eight-connected, on a binarised text page | 10 | 2 | one pass with union-find, a relabelling pass |
| B-imgproc-10 | `distance_squared`, on a binarised text page | 20 | 4 | two passes of the exact method, an intermediate plane of 4 bytes |
| B-imgproc-11 | `rotate`, Bilinear, 3 degrees, same canvas | 7 | 0 | one pass, four loads and twelve bits of weight |
| B-imgproc-12 | `flatten_illumination` | 12 | 1.5 | reduce, estimate on the small grid, enlarge, one multiplication per pixel |
| B-imgproc-13 | `estimate_skew`, +-15 degrees, on the page at half size (0.97 MP) | 12 | 1 | the share of the 70 ms below |
| B-imgproc-14 | `assess` (quality measures), on the page at half size (0.97 MP) | 10 | 1 | the share of the 70 ms below |
| B-imgproc-15 | the chain below, on the full 3.87-megapixel page | 70 ms in all | 10 | the share of the page budget |

**The chain, `B-imgproc-15`.** The worst case, which is every page skewed: `to_grey` of the full page, `resize` by a
half, `estimate_skew` and `assess` on the half-size copy, `rotate` of the full page.

| Step | Image | Target | Time |
|---|---|---|---|
| `to_grey` | 3.87 MP | 1.5 ms per MP | 5.8 ms |
| `resize`, Box, by a half | 3.87 MP in | 3.0 ms per MP | 11.6 ms |
| `estimate_skew` | 0.97 MP | 12 ms per MP | 11.6 ms |
| `assess` | 0.97 MP | 10 ms per MP | 9.7 ms |
| `rotate`, Bilinear | 3.87 MP | 7 ms per MP | 27.1 ms |
| sum | | | 65.8 ms |
| left for orientation, allocation and the pipeline | | | 4.2 ms |

Rows 01 to 03 and 11 are the ones the chain leans on, and `rotate` is more than a third of it. If `rotate` misses, the
first thing tried is to run it only when the skew is above a threshold; that changes the typical page, not the worst
case, and the miss stays a miss (rule 7). The other rows are not on the page's critical path: they serve detection,
quality and the line segmentation of later phases, and their targets say what is acceptable for a page processed
once, not what the 70 ms allows.

**What is not promised.** The sandbox is not the reference machine. The page is rendered text, not a scan: real scans
carry noise that changes the number of ink pixels, which changes rows 07, 09, 10 and 13 most. Peak memory is measured as
the peak resident set of a run of the operation, not by counting allocations.

### Measured in Phase 2

```sh
cargo build --release -p wanjiru-codecs --example imgproc_budgets
./target/release/examples/imgproc_budgets        # about 20 seconds; prints the machine line and the tables
```

Nothing else may run on the machine meanwhile (see *Measuring*).

**How a row is measured.** *Time:* the work is run twice unmeasured and then nine times; the median of the nine is one
**round**. The whole set of rows is measured in five rounds, one after the other, so that a quiet or a busy minute of the
machine does not decide a row. The tables give the median of the five rounds, the fastest and the slowest round, and how
many rounds met the target. The chain runs eleven times in each round, the first two unmeasured, and its steps are timed
one by one. *Scratch:* each row is run in a fresh process (the program starts itself) that runs the row once on a small
synthetic page, so that the code it needs is resident, reads its input from a file, runs the row on it, and reports the
growth of the resident set at its peak (`VmHWM`, reset through `/proc/self/clear_refs`) beyond the baseline, minus the
bytes of the output, minus what a process that runs nothing grows by (4 KiB). A figure is judged with 0.01 byte per pixel
of room (about 39 KB for the page), because the resident set is read in kilobytes. Linux only.

**Machines.** The sandbox host changed between sessions. The first two measurements below were taken on
`Intel(R) Xeon(R) Processor @ 2.80GHz`, 2 cores, linux x86_64 (2026-12-17); the final one on
`Intel(R) Xeon(R) Processor @ 2.30GHz`, 2 cores, linux x86_64 (2026-12-18), which was faster for this work, by 1.2 to
1.7 times, in spite of its lower clock. Numbers from different hosts are compared only where a line says so, and
none of them is the reference machine (*Where the numbers come from*).

**Time, milliseconds per megapixel** (row 15: milliseconds in all). *First* is the first measurement of the finished
operations: one round of nine runs, before any work on speed. *Changed* is five rounds on the same host after the one
change described below, the rewrite of `rotate`. *Final* is five rounds on the other host, with its fastest and
slowest round and the number of rounds that met the target.

| ID | Target | First | Changed | Final | Final, rounds fastest to slowest | Rounds that met it |
|---|---|---|---|---|---|---|
| B-imgproc-01 `to_grey` | 1.5 | 1.25 | 1.14 | 0.95 | 0.94 to 1.45 | 5 of 5 |
| B-imgproc-02 `resize`, Box, half | 3 | 2.59 | 2.37 | 1.51 | 1.49 to 1.53 | 5 of 5 |
| B-imgproc-03 `resize`, Bilinear, twice (per MP out) | 4 | 3.84 | 3.71 | 2.27 | 2.25 to 2.32 | 5 of 5 |
| B-imgproc-04 `gaussian_blur`, sigma 2 | 25 | 20.06 | 18.59 | 10.98 | 10.83 to 11.33 | 5 of 5 |
| B-imgproc-05 `box_blur`, 31 x 31 | 8 | 5.42 | 4.80 | 3.19 | 2.97 to 3.91 | 5 of 5 |
| B-imgproc-06 `erode`, 31 x 31 | 12 | 0.68 | 0.69 | 0.58 | 0.45 to 0.68 | 5 of 5 |
| B-imgproc-06 `dilate`, 31 x 31 | 12 | 0.84 | 0.68 | 0.57 | 0.45 to 0.67 | 5 of 5 |
| B-imgproc-07 `sauvola`, window 31 | 25 | 22.39 | 16.34 | 12.59 | 10.86 to 13.51 | 5 of 5 |
| B-imgproc-08 `otsu_threshold`, `threshold` | 2 | 0.98 | 0.76 | 0.64 | 0.60 to 0.68 | 5 of 5 |
| B-imgproc-09 `label_components`, 8-connected | 10 | 4.06 | 3.84 | 2.77 | 2.61 to 3.02 | 5 of 5 |
| B-imgproc-10 `distance_squared` | 20 | 16.14 | 15.73 | 12.25 | 12.04 to 12.54 | 5 of 5 |
| B-imgproc-11 `rotate`, Bilinear, 3 degrees | 7 | **36.11, missed** | 6.28 | 3.63 | 3.59 to 3.77 | 5 of 5 |
| B-imgproc-12 `flatten_illumination`, block 32 | 12 | 3.35 | 3.45 | 2.54 | 2.44 to 2.61 | 5 of 5 |
| B-imgproc-13 `estimate_skew`, half-size page | 12 | 6.11 | 5.83 | 3.85 | 3.83 to 4.06 | 5 of 5 |
| B-imgproc-14 `assess`, half-size page | 10 | 4.42 | 4.23 | 3.14 | 3.13 to 3.23 | 5 of 5 |
| B-imgproc-15 the chain on the full page, ms | 70 | **150.13, missed** | 53.55 | 37.21 | 35.48 to 42.56 | 5 of 5 |

The first measurement was a single round, with a wider noise (row 07 ranged from 16.72 to 28.13 in it); only `rotate`
changed between it and the second, so the other differences between those two columns are the machine's noise. The
first run of the program on the final host, a minute before the one tabled, gave the same verdicts (row 03 met its
target in 4 of 5 rounds in it, one round at 4.02 against 4; row 15 at 38.07 ms).

**The miss, and what was done about it.** The first measurement showed two misses: `rotate` at 36.11 ms per megapixel
against 7 (5.2 times too slow) and, because it is most of the chain, the chain at 150 ms against 70 (the steps: 5.1 ms
for `to_grey`, 9.7 for `resize`, 7.0 for `estimate_skew`, 5.1 for `assess` and 129.2 for `rotate`). The target is
unchanged and the miss stays in this history (rule 2). A profile (callgrind) found about 154 instructions per output
pixel: a floating-point computation of the source point, saturating float-to-integer conversions, clamps, a call that
looks up a row, and overflow checks (the release profile keeps them), for every pixel. The loop was rewritten, and
nothing was dropped (rule 7): the source point of a pixel moves by the same step from one pixel to the next, so the loop
keeps it as a 30-bit fixed-point number that is increased by that step, and it takes a pixel from this number only when
the pixel is surely inside or surely outside the picture and the interpolation weights are more than 2^-10 of a weight
step away from the point where they would round the other way (the error of the loop is below 2^-14 of a step); the
other pixels, about four in a thousand, go through the original floating-point definition, which stays in the code as
the reference. The result is byte for byte the same: the 110 cases of the committed vectors (a NumPy reference of the definition,
checked against SciPy and OpenCV) and the digests of the determinism test pass unchanged, and a new test compares the
loop with the definition on 2,000 random pictures and angles, on the longest rows the loop takes (2^16 pixels, where
its steps add up the most) and on a page of 1,000 x 800 pixels; with the loop switched off by hand the oracle tests pass
on the definition alone. Nine deliberate breakages of the loop were tried: eight are caught by the tests (one of them
only after the long-row cases were added), and the ninth, rounding a step down instead of to nearest, is absorbed by
the safety margin, by design. The rewrite took `rotate` to 6.28 ms per megapixel
on the host of the first measurement (met, with a margin of 10 %) and to 3.6 on the final host.

**Scratch, bytes per pixel** (final host; the figure is net of the output). Row 03 and the chain are per pixel of the
output and of the full page.

| ID | Target | Measured | |
|---|---|---|---|
| B-imgproc-01 | 0 | 0.000 | met |
| B-imgproc-02 | 0.5 | 0.499 | met |
| B-imgproc-03 | 0.5 | 0.499 | met |
| B-imgproc-04 | 2 | 1.999 | met |
| B-imgproc-05 | 2 | 1.999 | met |
| B-imgproc-06 `erode`, `dilate` | 1 | 0.012 | met |
| B-imgproc-07 | 16 | 16.016 | **missed**, by 0.1 % |
| B-imgproc-08 | 0 | 0.000 | met |
| B-imgproc-09 | 2 | 0.000 | met |
| B-imgproc-10 | 4 | 0.000 | met |
| B-imgproc-11 | 0 | 0.000 | met |
| B-imgproc-12 | 1.5 | 0.000 | met |
| B-imgproc-13 (per pixel of the half-size page) | 1 | 0.119 | met |
| B-imgproc-14 (per pixel of the half-size page) | 1 | 0.000 | met |
| B-imgproc-15 (the chain) | 10 | 1.250 | met |

Rows 02 to 05 are what their algorithms hold by construction (a half-width intermediate, a 16-bit intermediate), and
they measure at that to three decimals; row 15 is the full-size grey page and the half-size copy kept alive beside the
output (1 + 0.25). Rows 09 and 10 hold nothing beyond their outputs (the labels and the squared distances).

*A flaw in the first scratch measurements, found and fixed.* The first two runs of the program (on the first host) showed
7 rows above their target, by 0.02 to 0.04 byte per pixel in the first run and 0.04 to 0.07 in the second, which
would have been seven small misses (rows 01 to 05, 07 and 08). The cause is in the method, not in the operations: the
resident set counts a page of program code when it is first touched, and the operation touched its code after the
baseline was read (an excess of 150 to 270 KB on the page). The program now runs the row once on a small synthetic
page before it reads the baseline, and the excess is gone. After that the rows whose figure is known by construction
(02 to 05) read at that figure to three decimals, which is the check that the fix did not hide a real allocation.

**B-imgproc-07: a miss that stays.** `sauvola` measures 16.016 bytes per pixel against a target of 16. The target was
two integral images of 8 bytes per pixel; each has one more row and one more column than the page, which is
(1,655 x 2,340) / (1,654 x 2,339) = 1.00103 times the memory, that is 16.0165 on this page, as measured. The time of
the row is twice inside its target, and nothing depends on the memory, so the row is not changed and is reported as
missed. Two ways to close it, to be measured before they are believed: handle the first row and column in the look-ups
without a border, or keep the sums in 32 bits while the page has fewer than 2^24 pixels, which would take the row to
12 bytes per pixel. Neither is done; the question returns with the benchmark pass in R8.

**The chain** (median of the 45 measured runs, in milliseconds; the target column is the share the target table above
allotted).

| Step | Image | Allotted | First (2.8 GHz) | Final | Final, fastest to slowest |
|---|---|---|---|---|---|
| `to_grey` | 3.87 MP | 5.8 | 5.1 | 6.1 | 4.5 to 9.1 |
| `resize`, Box, by a half | 3.87 MP in | 11.6 | 9.7 | 6.5 | 5.9 to 8.1 |
| `estimate_skew` | 0.97 MP | 11.6 | 7.0 | 4.0 | 3.6 to 4.4 |
| `assess` | 0.97 MP | 9.7 | 5.1 | 3.1 | 2.9 to 3.4 |
| `rotate`, Bilinear | 3.87 MP | 27.1 | 129.2 | 17.4 | 15.5 to 22.7 |
| sum of the medians | | 65.8 | 156.2 | 36.9 | |

In the chain `to_grey` takes 6.1 ms, a little above the 5.8 its share allotted, although the row on its own is at
0.95 ms per megapixel (3.7 ms). In the chain its output is a fresh allocation, which the row reuses from one run to the
next; the difference of 2.4 ms is most likely the first touch of 3.87 MB of new memory in a virtual machine, which was
not isolated. The step is not a separate budget, so it is not a miss; it is told here because the figure of the chain,
not of the row, is what a page pays. The chain as a whole is at 37.2 ms
against 70, leaving about 33 ms of the 70 for orientation, allocation and the pipeline's own copying.

**How much margin there is.** The final host is fast. On the first host `rotate` met its target by only 10 % (6.28 against 7)
and row 03 by 7 % (3.71 against 4); on a machine slower than that host these two are the first to miss, and the chain,
at 53.6 ms there, would still be inside its 70.

**What this does and does not show.** The page is rendered text (real glyph outlines, Liberation, DejaVu and Carlito,
drawn by FreeType), not a scan, so the figures say nothing about the cost on a noisy photograph, where there would be
more ink pixels and rows 07, 09, 10 and 13 would cost more. The ink (the pixels at or below Otsu's level, 144) is 11 % of
the page. Single runs of the same binary vary by 5 to 25 % on this machine, which is why each row is five rounds (one
earlier run measured `rotate` at 11.7 and `gaussian_blur` at 34 ms per megapixel in a busy minute, and is not used).

## Phase 2: the ingest pipeline (targets set on 2026-12-19, before the pipeline was written)

`B-ingest-01` has had its number since 2026-12-13: **140 ms** for ingest and preprocessing of the 3.87-megapixel page,
70 ms of decoding (ADR-012) and 70 ms for the chain (`B-imgproc-15`). The pipeline of R5 is not quite the chain of R4,
and the differences change the cost, so they are written down here, with the new estimate, before anything is
measured.

**What the pipeline does that the chain did not.**

1. *`assess` runs on the full page, not on the half-size copy.* The thresholds of `assess` are calibrated on the height
   of the text in pixels, so a page reduced by half can read as low resolution (the corpus test
   `text_height_falls_along_the_resolution_ladder` raises the flag from a reduction by 2 on the pages it uses). The
   quality that is reported has to be the quality of the page that is returned. `estimate_skew` still runs on a reduced copy, which is
   the point of the copy: the copy is the smallest whole-number reduction that brings the page to at most one megapixel
   (1 for a page of one megapixel or less, 2 for the A4 page, 4 for a 12-megapixel photograph).
2. *`assess` runs twice on a page that is changed.* Once on the grey page, to see whether the lighting is uneven (the
   only way the library offers to know), and once on the page that is returned, because flattening or turning the page
   changes what the measures say. A page that is neither flattened nor turned is measured once.
3. *Flattening is conditional.* `flatten_illumination` costs 12 ms per megapixel, 46 ms for the A4 page, and would break
   the 70 ms if it ran on every page; it runs when the first `assess` raises `UNEVEN_ILLUMINATION`.
4. *Orientation* (the EXIF value, applied once) costs one pass when it is not the identity, and nothing when it is.

**Cost model.** From the steps of the chain as measured on the final host (*Measured in Phase 2*): `resize` 6.5 ms,
`estimate_skew` 4.0 ms, `rotate` 17.4 ms, `to_grey` 6.1 ms, and `assess` 3.1 ms on 0.97 megapixel, which is 3.2 ms per
megapixel and 12.4 ms for the full 3.87-megapixel page if the cost follows the pixels (it mostly does: the histogram, the
block maxima and the run lengths visit every pixel; the two measures that sample visit every second row). A skewed
page from a grey file: 6.5 + 12.4 + 4.0 + 17.4 + 12.4 = **52.7 ms**. From a colour file add `to_grey`: 58.8 ms. A page that
also needs turning upright (EXIF) adds one pass, estimated at 4 to 6 ms: 64.8 ms. All of that is inside the 70 ms, with
about 5 ms to spare in the worst of the three.

| ID | What | Target | Reason |
|---|---|---|---|
| B-ingest-01 | `ingest` of the A4 page at 200 dpi (1,654 x 2,339), text skewed by 2.3 degrees, evenly lit, orientation normal, from each of three files made from the same pixels: grey PNG, RGB JPEG 4:2:0, grey TIFF (LZW); stage hashes off | **140 ms** median, for each of the three | 70 ms to decode (ADR-012) and 70 ms for the chain (52.7 to 64.8 ms estimated above) |
| B-ingest-02 | the same page from the grey PNG, with the paper lit by a ramp (full brightness on one side, 55 % on the other), so that the pipeline flattens it | **190 ms** median | B-ingest-01 plus `flatten_illumination` at its 12 ms per megapixel, 46 ms |
| B-ingest-03 | scratch memory of `ingest` from the RGB JPEG: bytes per pixel allocated beyond the file and the page returned, at the peak | **8** bytes per pixel | during the decode, 3 for the RGB samples and at most 3 for the decoder's working storage (progressive JPEG keeps 2 bytes for each of the 1.5 samples per pixel of 4:2:0); during the chain at most 4.25 (colour 3 and grey 1 together at the conversion; later grey 1, copy 0.25, `assess` scratch up to 1.5); the larger, 6, and a third more for what is not foreseen |
| B-ingest-04 | a 12-megapixel photograph (4,000 x 3,000, RGB JPEG 4:2:0), text skewed by 2.3 degrees and lit unevenly, so that it is converted, flattened, assessed twice and turned; stage hashes off | **450 ms** median | 3.1 times the A4 page. Decode: 102 ms (3.1 times the 33 ms of the early look at the JPEG decoder), plus the chain: `to_grey` 19, `resize` 20, two `assess` 77, `flatten_illumination` at its target 144, `estimate_skew` on 0.75 megapixel 3, `rotate` 54: 317 ms; 419 ms in all, rounded up to 450 |

**What the rows say, and what they do not.** B-ingest-04 is outside the 140 ms share on purpose: it is the case the
share was never meant to hold (a phone photograph of a receipt is the common input of this product, and its
megapixels are three times the page's). It is written down so that Phase 3 sees the cost of such an input before it
plans the stages, and so that the option that bounds it (`max_page_pixels`, which reduces the page before anything else
runs) can be argued from a number. Stage hashes are a diagnostic: SHA-256 of the 3.87-megapixel grey page is a cost of
its own, measured and reported, and not part of these rows. The files are made by `tools/oracles/make_ingest_inputs.py`
(Pillow, from the A4 page of the glyph corpus) and are not committed; the program that times them is
`crates/wanjiru-engine/examples/ingest_budgets.rs`. The page is rendered text, not a scan, and the figures say nothing
about a noisy photograph. The rule that a miss stays a miss (rule 2) applies to all four rows.

### Measured in Phase 2: the ingest pipeline

```sh
python3 -I tools/oracles/make_ingest_inputs.py /tmp/ingest-inputs
cargo build --release -p wanjiru-engine --example ingest_budgets
./target/release/examples/ingest_budgets /tmp/ingest-inputs      # about a minute; prints the machine line and the tables
```

Nothing else ran on the machine meanwhile. The program is the same in method as the one for the image operations (*How a
row is measured*, above): nine runs after two warm-ups make a round, five rounds make a run of the program, and the
program was run three times. Before it times anything it ingests each file once and stops if the pipeline did not do what
the row says (the page was not turned by 2.3 degrees, or was flattened where it should not be, or not flattened where it
should be): all five files passed, each estimated at -2.30 degrees (-2.29 for the photograph) with confidence 1.00. Scratch memory is measured as for
the image operations, in a fresh process that first ingests two small files so that its code is resident, reads the file,
and ingests it; the figure is the growth of the resident set at its peak, minus the page that is returned, minus what a
process that runs nothing grows by (4 KiB), per pixel of the file. The machine for all three runs:

```
Machine: Intel(R) Xeon(R) Processor @ 2.30GHz; 2 logical CPUs; linux x86_64
Build: release
```

This is the host of the *Final* column of the image operations, so the two can be compared.

| ID | What | Target | Median of the three runs | The three runs' medians | Slowest round of any run | Status |
|---|---|---|---|---|---|---|
| B-ingest-01 | grey PNG, skewed 2.3 degrees | 140 ms | 67.6 ms | 66.3 to 69.6 | 97.5 ms | met |
| B-ingest-01 | RGB JPEG 4:2:0, skewed 2.3 degrees | 140 ms | 94.5 ms | 90.8 to 95.5 | 125.3 ms | met |
| B-ingest-01 | grey TIFF (LZW), skewed 2.3 degrees | 140 ms | 60.5 ms | 60.2 to 60.8 | 88.6 ms | met |
| B-ingest-02 | grey PNG, skewed, lit by a ramp, flattened (block 58) | 190 ms | 83.4 ms | 81.9 to 86.4 | 123.5 ms | met |
| B-ingest-03 | scratch memory, RGB JPEG of the A4 page | 8 bytes per pixel | 3.51 | 3.51 to 3.51 | | met |
| B-ingest-04 | 12-megapixel RGB JPEG, skewed, lit unevenly, flattened (block 96) | 450 ms | 247.0 ms | 236.2 to 247.6 | 316.1 ms | met |

Every one of the 15 rounds of every time row met its target, including the slowest.

**Where the time goes.** The decode alone was timed on the same files (`decode`, frame 0, default limits); the rest is
the difference, which is everything after the decode (grey, orientation, the first `assess`, flattening, the skew
estimate on the reduced copy, the turn, the second `assess`, the chain and the report).

| Input | Total | Decode | The rest | Estimated before measuring: decode, rest |
|---|---|---|---|---|
| grey PNG | 67.6 ms | 22.8 | 44.8 | at most 70, 52.7 |
| RGB JPEG 4:2:0 | 94.5 ms | 43.3 | 50.5 | at most 70, 58.8 |
| grey TIFF (LZW) | 60.5 ms | 15.5 | 45.0 | at most 70, 52.7 |
| grey PNG, flattened | 83.4 ms | 25.4 | 58.0 | at most 70, 98.7 (52.7 + 46) |
| 12 MP JPEG, flattened | 247.0 ms | 78.6 | 165.2 | 102, 317 |

The 70 ms allowed for decoding was far more than any of the three formats needed (the JPEG decoder, the slowest, took 43
ms), and the chain came in at 85 % of its estimate. The estimate of the flattening was the target of B-imgproc-12 (12 ms
per megapixel, 46 ms for the page); what `flatten_illumination` measured in R4 was 2.54 ms per megapixel, and the ramp
page costs 13 ms more than the plain page after the decode, of which `flatten_illumination` at its measured rate is
9.8 ms. That is why the two rows with flattening have the most room. Nothing was removed from the pipeline to get
these numbers (rule 7): the checks, the second assessment and the report are all in the time.

**Stage hashes.** `hash_stages` (not a target) adds 36.5 ms to the grey PNG (the three runs gave 38.6, 36.5 and 35.6): the
SHA-256 of the input file and of the decoded page, the reduced analysis copy and the page. It is a diagnostic and stays
off by default.

**Scratch memory.** 3.51 bytes per pixel for the A4 JPEG and 3.50 for the 12-megapixel one, in all three runs: the same
figure at both sizes, as a cost per pixel should be. It reads as the 3 bytes of the RGB samples and half a byte of the
decoder's working storage for 4:2:0 chroma, which is an inference from the sizes, not a measurement of where the peak
falls. The page that is returned (one byte per pixel) is not counted, as the target says.

**What these figures say, and what they do not.** They say that the ingest share of the page budget holds, on this
machine, by a factor of 1.5 for a JPEG and 2.1 to 2.3 for the other two formats, that the flattened page and the 12-megapixel
photograph fit their own targets, and that the pipeline does not need the scratch memory it was allowed. They do not say
what a noisy photograph costs: the input here is rendered text, smooth between glyphs, and a real photograph has more
non-zero coefficients to decode, so its decode will take longer than the 78.6 ms measured for the 12-megapixel file
(that needs real photographs, which wait for the document source the owner has not chosen yet). The ingest share is 140 ms of the 800 ms page budget; the room left in it is not
lent to the stages that come after: a Phase 3 stage that needs time asks for it in its own entry.

## Defined, waiting for their crate

Each row names what will be measured, when, and where the target comes from. **No target is invented here.**
Where the contract already gives a number it is quoted. Every other entry gets its number, with its
derivation, in the first change that adds the benchmark, before the first measurement (rule 1).

| ID | Crate | What is measured | From | Target |
|---|---|---|---|---|
| B-simd-NN (one per kernel) | `wanjiru-simd` | scalar time, vector time, speed-up | Phase 2 | at least 2x faster than scalar on the reference machine, or the kernel is deleted (contract) |
| B-imgproc-01 to B-imgproc-15 | `wanjiru-imgproc` | milliseconds per megapixel; bytes of scratch memory per pixel | Phase 2 | set on 2026-12-13, before any operation was written, and measured (R4): see *Phase 2: image operations* |
| B-ingest-01 to B-ingest-04 | `wanjiru-engine` | `ingest` end to end: time per page from three formats, with uneven lighting, and for a 12-megapixel photograph; peak scratch memory | Phase 2 | set on 2026-12-19, before the pipeline was written, and measured (R5): see *Phase 2: the ingest pipeline* |
| B-codecs-01 | `wanjiru-codecs` | decode time and peak memory per format at 12 megapixels | Phase 2 | set before the first measurement; the memory limit is enforced by the worker, not assumed |
| B-pdf-01 | `wanjiru-pdf` | rasterisation time per page at 200 and 300 dpi; peak memory | Phase 2 | set before the first measurement |
| B-worker-01 | `wanjiru-worker` | start-up time; per-job round-trip overhead | Phase 2 | set before the first measurement |
| B-detect-01 | `wanjiru-detect` | detection latency per megapixel; post-processing share of the total | Phase 3 | set before the first measurement |
| B-recognize-01 | `wanjiru-recognize` | latency per line and per page; strip height and width limits | Phase 3 | set before the first measurement |
| B-decode-01 | `wanjiru-decode` | time per line for beam widths 1, 8 and 32; allocations per line | Phase 3 | set before the first measurement |
| B-models-01 | `wanjiru-models` | open and verify a 50 MB package | Phase 3 | set before the first measurement |
| B-runtime-01 | `wanjiru-runtime` | latency and peak memory per model; model load time | Phase 3 | set before the first measurement |
| B-emit-01 | `wanjiru-emit` | emission time per 1,000 lines for each format | Phase 3 | set before the first measurement |
| B-engine-01 | `wanjiru-engine` | latency per page by class at p50 and p95; peak memory per page | Phase 3 | the quality contracts: invoice p50 1,000 ms and p95 2,500 ms; receipt p50 800 ms and p95 2,000 ms; identity document p50 1,000 ms and p95 3,000 ms. The split among stages is written at the start of Phase 3 |
| B-fields-01 | `wanjiru-fields` | extraction time per page for the three schemas | Phase 5 | set before the first measurement |
| B-calibrate-01 | `wanjiru-calibrate` | calibration application cost per field | Phase 6 | set before the first measurement |
| B-barcode-01 | `wanjiru-barcode` | scan time per megapixel with and without a hint region | Phase 7 | set before the first measurement |
| B-layout-01 | `wanjiru-layout` | layout time per page by number of lines | Phase 7 | set before the first measurement |
| B-ffi-01 | `wanjiru-ffi` | call overhead per entry point | Phase 8 | set before the first measurement |
| B-py-01 | `wanjiru-py` | overhead of the binding over a direct call | Phase 8 | set before the first measurement |
| B-server-01 | `wanjiru-server` | overhead per request over a direct library call | Phase 8 | set before the first measurement |

The facade crate `wanjiru` has no entry: it has no code of its own and re-exports inline, so its overhead is
zero by construction. `B-engine-01` is the one that matters most to a person, because it is the latency they
feel. The quality contracts give it a ceiling, and the stage budgets of Phase 3 have to add up to
that ceiling, so each stage is a share of a number that already exists and is not a figure in isolation.

## The reference machine

The reference machine is an open decision of Phase 10: one named processor, memory, operating system and
power setting, with the fan and the clock behaviour recorded, used for every number that appears in a release
note. Until it is chosen:

- sandbox figures are labelled as such, as above;
- nothing in this file is promised to a user;
- the choice should be a machine the owner has access to for years (an open input: first operating system),
  because a regression rule is only worth having if the machine under it stays the same.
