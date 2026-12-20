//! `wanjiru-engine`: the pipeline: stages, budgets, cancellation and the cascade (L4 Orchestration).
//!
//! Working code so far: [`ingest`], the first stage (Phase 2): the bytes of an image file become a clean,
//! upright, quality-scored page and the map from the file's pixels to the page's. The stages that read the
//! page, and the budgets and cancellation that run them, come in Phase 3; the cascade and
//! compute-follows-ink in Phase 10. The contract is in `CONTRACT.md`; nothing in this crate is stable yet.
//!
//! ```
//! use wanjiru_engine::ingest::{ingest, IngestOptions};
//!
//! // Bytes that are not an image are refused with a stable code, not a panic.
//! let error = ingest(b"not an image", &IngestOptions::default()).unwrap_err();
//! assert_eq!(error.code().to_string(), "WNJ-E2001");
//! ```

#![forbid(unsafe_code)]

pub mod ingest;
