# Error codes

Every failure the Wanjiru System reports carries a stable code: `WNJ-E`, the digit of the layer that
reports it, and three digits. A code is never renumbered and never reused; a retired code stays
retired. Messages may change between versions, codes may not.

This file is the output of `wanjiru errors`, and a test fails when the two differ. To change it, change
the registry in `crates/wanjiru-types/src/error.rs` and write the file again:
`cargo run -p wanjiru-cli -- errors > docs/errors.md`.

| Code | Layer | Title | When it is reported |
|---|---|---|---|
| `WNJ-E0001` | L0 foundation | invalid geometry | A polygon with fewer than three vertices, or a non-finite coordinate. |
| `WNJ-E0002` | L0 foundation | transform not invertible | A transform that cannot be inverted. |
| `WNJ-E1001` | L1 core | malformed JSON | JSON text is not well formed. |
| `WNJ-E1002` | L1 core | duplicate JSON key | A JSON object repeats a key. |
| `WNJ-E1003` | L1 core | DocIR schema violation | A JSON value does not satisfy the DocIR schema. |
| `WNJ-E1004` | L1 core | invalid transform chain | A transform chain is not connected, or a step is malformed. |
| `WNJ-E1005` | L1 core | invalid confidence | A confidence outside `[0, 1]`, or not a number. |
| `WNJ-E1006` | L1 core | unsupported DocIR schema version | A DocIR document declares a schema version this build does not read. |
| `WNJ-E1007` | L1 core | JSON number not representable | A JSON number that cannot be represented (NaN, infinity) was passed to the canonical writer. |
| `WNJ-E1008` | L1 core | invalid image size | An image with a zero side, more pixels than the buffer allows, or sample data whose length does not match its size. |
| `WNJ-E1009` | L1 core | invalid image-operation argument | A parameter of an image operation is out of range: a window, radius, angle, fill value or kernel. |
| `WNJ-E2001` | L2 I/O and runtime | unrecognised image format | The bytes start with no signature of any format this build knows. |
| `WNJ-E2002` | L2 I/O and runtime | unsupported image format | The format is recognised (GIF, BMP, JPEG 2000 and others) but this build does not decode it. |
| `WNJ-E2003` | L2 I/O and runtime | unsupported feature | The file uses a feature of a supported format that this build does not decode (for example arithmetic-coded JPEG). |
| `WNJ-E2004` | L2 I/O and runtime | truncated image data | The data ends before the image is complete. |
| `WNJ-E2005` | L2 I/O and runtime | corrupt image data | A structure is inconsistent, a code is invalid or a checksum fails. |
| `WNJ-E2006` | L2 I/O and runtime | pixel limit exceeded | The declared image has more pixels than the limit allows. |
| `WNJ-E2007` | L2 I/O and runtime | memory limit exceeded | Decoding would need more memory than the limit allows. |
| `WNJ-E2008` | L2 I/O and runtime | frame limit exceeded | The file holds more frames, pages or images than the limit allows. |
| `WNJ-E2009` | L2 I/O and runtime | decompression ratio exceeded | The decoded data is larger than the input by more than the limit allows (a decompression bomb). |
| `WNJ-E2010` | L2 I/O and runtime | structure limit exceeded | A structural count (tags, chunks, markers, tables or nesting) is larger than the limit allows. |
| `WNJ-E2011` | L2 I/O and runtime | time limit exceeded | Decoding did not finish within its time limit. |
| `WNJ-E2012` | L2 I/O and runtime | no such frame | The frame or page asked for is not in the file. |
| `WNJ-E2013` | L2 I/O and runtime | encrypted document | The document is encrypted, and this build does not decrypt. |
| `WNJ-E2014` | L2 I/O and runtime | page needs a renderer | The page is drawn with text or vector graphics, which this build does not render. |
| `WNJ-E4001` | L4 orchestration | contract parse error | A quality contract could not be parsed. |
| `WNJ-E4002` | L4 orchestration | contract invalid | A quality contract has a key or value the harness does not know. |
| `WNJ-E4003` | L4 orchestration | duplicate document id | Two documents in one corpus share an identifier. |
| `WNJ-E4004` | L4 orchestration | no documents of the contract's class | The corpus contains no document of the contract's class. |
| `WNJ-E4005` | L4 orchestration | invalid statistical argument | Invalid arguments to a statistical routine (empty sample, probability outside `[0, 1]`). |
| `WNJ-E4006` | L4 orchestration | invalid corpus record | A record of a ground-truth or baseline file is malformed, or a truth value breaks the syntax of its kind. |
| `WNJ-E4007` | L4 orchestration | prediction for an unknown document | A prediction names a document that is not in the ground truth. |
| `WNJ-E5001` | L5 surfaces | usage error | Command-line usage error. |
| `WNJ-E5002` | L5 surfaces | cannot read input | A file or directory could not be read. |
| `WNJ-E5003` | L5 surfaces | cannot write output | A file could not be written. |
