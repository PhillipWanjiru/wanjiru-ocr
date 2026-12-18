//! Helpers shared by the operations.

use wanjiru_types::{ErrorKind, WnjError, codes};

/// An out-of-range window, radius, angle, fill value or kernel: `WNJ-E1009`.
pub(crate) fn bad_argument(message: impl Into<String>) -> WnjError {
    WnjError::new(codes::IMAGE_ARGUMENT, ErrorKind::InvalidInput, message)
}
