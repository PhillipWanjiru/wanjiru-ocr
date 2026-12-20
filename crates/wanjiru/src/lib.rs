//! `wanjiru`: the facade: the stable public Rust API of the Wanjiru System (L5 Surfaces).
//!
//! Version 0, growing one phase at a time. Nothing in this crate is frozen before Phase 8; the
//! contract is in `CONTRACT.md`. What it offers so far:
//!
//! - [`ingest`]: from the bytes of an image file to an upright, flat, quality-scored page and the map
//!   that carries a point on the page back to the file (Phase 2). A file that cannot be read is a typed
//!   `WNJ-E2xxx` error.
//!
//! ```
//! use wanjiru::ingest::{IngestOptions, ingest};
//!
//! // Bytes that are not an image are refused with a code, never with a panic.
//! let error = ingest(b"not an image", &IngestOptions::default()).expect_err("not an image");
//! assert_eq!(error.code().to_string(), "WNJ-E2001");
//! ```
//!
//! Internal crates are not re-exported wholesale: each name below is chosen, documented and tested.

#![forbid(unsafe_code)]

/// Ingest: from the bytes of an image file to a page the recogniser can read (Phase 2).
///
/// See [`ingest::ingest`] for the steps and their order, [`IngestOptions`](ingest::IngestOptions) for what
/// can be asked, and [`Ingested`](ingest::Ingested) for what comes back: the page, the map from the file's
/// pixels to the page's, and an [`IngestReport`](ingest::IngestReport) of what was found and done.
pub mod ingest {
    pub use wanjiru_engine::ingest::{
        Density, Flags, FlattenMode, Format, Grey, Image, IngestOptions, IngestReport, Ingested,
        Limits, Orientation, Quality, SCHEMA_ID, Shape, Skew, Stage, Warning, ingest,
    };
}
