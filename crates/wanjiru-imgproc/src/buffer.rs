//! Image buffers.
//!
//! An [`Image`] owns 8-bit samples in row-major order with no padding between rows: row `y` starts at
//! byte `y * width * channels`. The pixel format is a type parameter ([`Grey`] or [`Rgb`]), so an
//! operation written for grey images cannot be handed a colour one. Pixel `(x, y)` covers
//! `[x, x + 1) x [y, y + 1)` and its centre is `(x + 0.5, y + 0.5)` (`wanjiru-types`).
//!
//! Sizes are checked once, here: both sides are at least one pixel, the pixel count is at most
//! [`MAX_PIXELS`] (2^28, so every index and every sum of a row fits in the integer types used by the
//! operations in this crate), and the sample data has exactly the length the size implies. Allocation
//! is fallible: a request that cannot be satisfied is an error, not an abort.

use core::fmt::Debug;
use core::marker::PhantomData;

use wanjiru_types::{ErrorKind, Result, WnjError, codes};

/// The most pixels an image may have: 2^28, about 268 megapixels.
pub const MAX_PIXELS: u64 = 1 << 28;

/// How many 8-bit samples make one pixel.
pub trait PixelFormat: Copy + Clone + Debug + Default + PartialEq + Eq + 'static {
    /// Samples per pixel.
    const CHANNELS: usize;
    /// Stable lower-case name.
    const NAME: &'static str;
}

/// One sample per pixel: luma, or the levels of a binary image (0 is ink, 255 is paper).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Grey;

/// Three samples per pixel: red, green, blue.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Rgb;

impl PixelFormat for Grey {
    const CHANNELS: usize = 1;
    const NAME: &'static str = "grey";
}

impl PixelFormat for Rgb {
    const CHANNELS: usize = 3;
    const NAME: &'static str = "rgb";
}

fn size_error(message: String) -> WnjError {
    WnjError::new(codes::IMAGE_SIZE, ErrorKind::InvalidInput, message)
}

/// The number of bytes of a `width x height` image of format `P`, after checking the size.
pub fn byte_len<P: PixelFormat>(width: u32, height: u32) -> Result<usize> {
    if width == 0 || height == 0 {
        return Err(size_error(format!(
            "an image of {width} x {height} pixels has a side of zero"
        )));
    }
    let pixels = u64::from(width) * u64::from(height);
    if pixels > MAX_PIXELS {
        return Err(size_error(format!(
            "an image of {width} x {height} pixels has more than the {MAX_PIXELS} allowed"
        )));
    }
    // At most 2^28 * 3 bytes: fits in usize on every supported target (64-bit).
    usize::try_from(pixels * P::CHANNELS as u64).map_err(|_| {
        size_error(format!(
            "an image of {width} x {height} pixels does not fit in memory"
        ))
    })
}

/// A vector of `len` copies of `value`, or an error if the memory cannot be had.
pub(crate) fn try_filled<T: Clone>(len: usize, value: T) -> Result<Vec<T>> {
    let mut v: Vec<T> = Vec::new();
    v.try_reserve_exact(len).map_err(|_| {
        WnjError::new(
            codes::IMAGE_SIZE,
            ErrorKind::ResourceLimit,
            format!("cannot allocate {len} elements"),
        )
    })?;
    v.resize(len, value);
    Ok(v)
}

/// An 8-bit image in pixel format `P`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image<P: PixelFormat> {
    width: u32,
    height: u32,
    data: Vec<u8>,
    format: PhantomData<P>,
}

impl<P: PixelFormat> Image<P> {
    /// An image of zeros (black, or ink).
    pub fn new(width: u32, height: u32) -> Result<Self> {
        let n = byte_len::<P>(width, height)?;
        Ok(Self {
            width,
            height,
            data: try_filled(n, 0_u8)?,
            format: PhantomData,
        })
    }

    /// An image with every sample equal to `value`.
    pub fn filled(width: u32, height: u32, value: u8) -> Result<Self> {
        let n = byte_len::<P>(width, height)?;
        Ok(Self {
            width,
            height,
            data: try_filled(n, value)?,
            format: PhantomData,
        })
    }

    /// An image over existing samples; their count must be `width * height * channels`.
    pub fn from_raw(width: u32, height: u32, data: Vec<u8>) -> Result<Self> {
        let n = byte_len::<P>(width, height)?;
        if data.len() != n {
            return Err(size_error(format!(
                "{} samples given for a {width} x {height} {} image, which has {n}",
                data.len(),
                P::NAME
            )));
        }
        Ok(Self {
            width,
            height,
            data,
            format: PhantomData,
        })
    }

    /// Width in pixels.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// Height in pixels.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// Number of pixels.
    #[must_use]
    pub const fn pixel_count(&self) -> u64 {
        self.width as u64 * self.height as u64
    }

    /// All samples, row after row.
    #[must_use]
    pub fn as_raw(&self) -> &[u8] {
        &self.data
    }

    /// All samples, mutable.
    pub fn as_raw_mut(&mut self) -> &mut [u8] {
        &mut self.data
    }

    /// Give up the buffer.
    #[must_use]
    pub fn into_raw(self) -> Vec<u8> {
        self.data
    }

    /// Bytes in one row.
    #[must_use]
    pub const fn row_len(&self) -> usize {
        self.width as usize * P::CHANNELS
    }

    /// Row `y`. Panics if `y` is outside the image.
    #[must_use]
    pub fn row(&self, y: u32) -> &[u8] {
        assert!(y < self.height, "row outside the image");
        let n = self.row_len();
        &self.data[y as usize * n..(y as usize + 1) * n]
    }

    /// Row `y`, mutable. Panics if `y` is outside the image.
    pub fn row_mut(&mut self, y: u32) -> &mut [u8] {
        assert!(y < self.height, "row outside the image");
        let n = self.row_len();
        &mut self.data[y as usize * n..(y as usize + 1) * n]
    }

    /// The samples of pixel `(x, y)`. Panics if it is outside the image.
    #[must_use]
    pub fn pixel(&self, x: u32, y: u32) -> &[u8] {
        assert!(x < self.width && y < self.height, "pixel outside the image");
        let i = (y as usize * self.width as usize + x as usize) * P::CHANNELS;
        &self.data[i..i + P::CHANNELS]
    }

    /// Set pixel `(x, y)`. Panics if it is outside the image or `value` has the wrong length.
    pub fn set_pixel(&mut self, x: u32, y: u32, value: &[u8]) {
        assert!(x < self.width && y < self.height, "pixel outside the image");
        assert_eq!(value.len(), P::CHANNELS, "wrong number of samples");
        let i = (y as usize * self.width as usize + x as usize) * P::CHANNELS;
        self.data[i..i + P::CHANNELS].copy_from_slice(value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_checked() {
        for (w, h) in [(0, 5), (5, 0), (0, 0)] {
            let e = Image::<Grey>::new(w, h).expect_err("zero side");
            assert_eq!(e.code(), codes::IMAGE_SIZE);
        }
        // 2^14 x 2^14 = 2^28 is allowed; one more pixel is not.
        assert_eq!(byte_len::<Grey>(1 << 14, 1 << 14).expect("limit"), 1 << 28);
        assert_eq!(byte_len::<Rgb>(1 << 14, 1 << 14).expect("limit"), 3 << 28);
        let e = byte_len::<Grey>((1 << 14) + 1, 1 << 14).expect_err("over the limit");
        assert_eq!(e.code(), codes::IMAGE_SIZE);
        assert_eq!(e.kind(), ErrorKind::InvalidInput);
        assert!(byte_len::<Grey>(u32::MAX, u32::MAX).is_err());
    }

    #[test]
    fn from_raw_needs_exactly_the_right_length() {
        assert!(Image::<Grey>::from_raw(3, 2, vec![0; 6]).is_ok());
        assert!(Image::<Grey>::from_raw(3, 2, vec![0; 5]).is_err());
        assert!(Image::<Grey>::from_raw(3, 2, vec![0; 7]).is_err());
        assert!(Image::<Rgb>::from_raw(3, 2, vec![0; 18]).is_ok());
        assert!(Image::<Rgb>::from_raw(3, 2, vec![0; 6]).is_err());
    }

    #[test]
    fn rows_and_pixels_index_row_major() {
        let data: Vec<u8> = (0..12).collect();
        let img = Image::<Rgb>::from_raw(2, 2, data).expect("image");
        assert_eq!(img.row(0), &[0, 1, 2, 3, 4, 5]);
        assert_eq!(img.row(1), &[6, 7, 8, 9, 10, 11]);
        assert_eq!(img.pixel(1, 0), &[3, 4, 5]);
        assert_eq!(img.pixel(0, 1), &[6, 7, 8]);
        assert_eq!(img.row_len(), 6);
        assert_eq!(img.pixel_count(), 4);
    }

    #[test]
    fn set_pixel_changes_only_that_pixel() {
        let mut img = Image::<Rgb>::new(2, 2).expect("image");
        img.set_pixel(1, 1, &[7, 8, 9]);
        assert_eq!(img.as_raw(), &[0, 0, 0, 0, 0, 0, 0, 0, 0, 7, 8, 9]);
        let mut g = Image::<Grey>::filled(3, 1, 9).expect("image");
        g.row_mut(0)[1] = 1;
        assert_eq!(g.as_raw(), &[9, 1, 9]);
        assert_eq!(g.into_raw(), vec![9, 1, 9]);
    }

    #[test]
    #[should_panic(expected = "pixel outside the image")]
    fn a_pixel_outside_the_image_panics() {
        let img = Image::<Grey>::new(2, 2).expect("image");
        let _ = img.pixel(2, 0);
    }

    #[test]
    #[should_panic(expected = "row outside the image")]
    fn a_row_outside_the_image_panics() {
        let img = Image::<Grey>::new(2, 2).expect("image");
        let _ = img.row(2);
    }

    #[test]
    fn try_filled_reports_what_cannot_be_allocated() {
        let e = try_filled(usize::MAX / 2, 0_u8).expect_err("too large");
        assert_eq!(e.kind(), ErrorKind::ResourceLimit);
        assert_eq!(try_filled(3, 7_u8).expect("small"), vec![7, 7, 7]);
    }
}
