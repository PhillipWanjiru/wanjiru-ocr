//! `wanjiru-imgproc`: image buffers and pure image computation (L1 Core).
//!
//! Every operation works under the pixel-centre convention of `wanjiru-types`, takes and returns
//! [`Image`] buffers whose sizes are checked once ([`buffer`]), and uses no unsafe code. The contract is
//! in `CONTRACT.md`.

#![forbid(unsafe_code)]

pub mod buffer;
pub mod orient;

pub use buffer::{Grey, Image, MAX_PIXELS, PixelFormat, Rgb};
pub use orient::Orientation;
