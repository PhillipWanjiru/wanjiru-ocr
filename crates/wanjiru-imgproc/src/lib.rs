//! `wanjiru-imgproc`: image buffers and pure image computation (L1 Core).
//!
//! Every operation works under the pixel-centre convention of `wanjiru-types`, takes and returns
//! [`Image`] buffers whose sizes are checked once ([`buffer`]), and uses no unsafe code. The contract is
//! in `CONTRACT.md`.

#![forbid(unsafe_code)]

pub mod binarise;
pub mod blur;
pub mod buffer;
pub mod components;
pub mod distance;
pub mod grey;
pub mod illum;
pub mod morph;
pub mod orient;
pub mod quality;
pub mod resample;
pub mod rotate;
pub mod skew;
mod util;

pub use binarise::{otsu_threshold, sauvola, threshold};
pub use blur::{box_blur, gaussian_blur};
pub use buffer::{Grey, Image, MAX_PIXELS, PixelFormat, Rgb};
pub use components::{Component, Connectivity, Labelling, label_components};
pub use distance::{DistanceMap, distance_squared};
pub use grey::to_grey;
pub use illum::flatten_illumination;
pub use morph::{close, dilate, erode, open};
pub use orient::Orientation;
pub use quality::{Flags, Quality, assess};
pub use resample::{Filter, resize};
pub use rotate::{Canvas, Interpolation, rotate};
pub use skew::{Skew, estimate_skew};
