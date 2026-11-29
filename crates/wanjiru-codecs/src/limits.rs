//! Resource limits and the budget that enforces them.
//!
//! Untrusted files declare their own sizes, so every decoder asks a [`Budget`] before it allocates, and
//! the budget refuses with a typed error instead of the decoder running out of memory or time. A limit is
//! a number the caller chooses; the defaults of [`Limits::default`] are conservative for a desktop.
//!
//! What is limited:
//!
//! - **pixels** of one image, checked when the header has been read and before any buffer exists;
//! - **memory**: the bytes the decoder holds at once (inputs it copies, working buffers, the image);
//! - **frames**: pages or images in one file;
//! - **ratio**: bytes produced for the bytes read. A file that is small and expands to a huge image is a
//!   decompression bomb. Output below [`Limits::ratio_free_bytes`] is never refused on ratio, because a
//!   blank page really does compress a thousandfold;
//! - **structure**: chunks, markers, tags, tables, nesting;
//! - **time**: an optional deadline, checked often enough that a decoder cannot run far past it.

use std::time::{Duration, Instant};

use wanjiru_types::{ErrorKind, Result, WnjError, codes};

/// The limits of one decode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Most pixels in one image.
    pub max_pixels: u64,
    /// Most bytes held at once.
    pub max_memory: u64,
    /// Most frames or pages in one file.
    pub max_frames: u32,
    /// Most bytes produced per byte of input, once more than [`ratio_free_bytes`](Self::ratio_free_bytes)
    /// have been produced.
    pub max_ratio: u64,
    /// Output up to this many bytes is never refused on ratio.
    pub ratio_free_bytes: u64,
    /// Most structural objects (chunks, markers, tags, tables) in one file.
    pub max_structure: u32,
    /// Time allowed for the decode, if any.
    pub deadline: Option<Duration>,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_pixels: 1 << 26, // 67 megapixels: 8192 x 8192
            max_memory: 1 << 30, // 1 GiB
            max_frames: 256,
            max_ratio: 1 << 16,
            ratio_free_bytes: 32 << 20,
            max_structure: 1 << 20,
            deadline: None,
        }
    }
}

impl Limits {
    /// Limits for tests and tools that want a small, quick failure: 4 megapixels, 64 MiB, 16 frames.
    #[must_use]
    pub fn small() -> Self {
        Self {
            max_pixels: 1 << 22,
            max_memory: 64 << 20,
            max_frames: 16,
            max_ratio: 1 << 16,
            ratio_free_bytes: 8 << 20,
            max_structure: 1 << 16,
            deadline: None,
        }
    }
}

/// What one decode has used so far, and the limits it must stay within.
#[derive(Debug)]
pub struct Budget {
    limits: Limits,
    input_len: u64,
    started: Instant,
    memory: u64,
    peak_memory: u64,
    produced: u64,
    structure: u64,
}

impl Budget {
    /// A fresh budget for an input of `input_len` bytes.
    #[must_use]
    pub fn new(limits: &Limits, input_len: usize) -> Self {
        Self {
            limits: limits.clone(),
            input_len: input_len as u64,
            started: Instant::now(),
            memory: 0,
            peak_memory: 0,
            produced: 0,
            structure: 0,
        }
    }

    /// The limits in force.
    #[must_use]
    pub const fn limits(&self) -> &Limits {
        &self.limits
    }

    /// The most bytes held at once so far.
    #[must_use]
    pub const fn peak_memory(&self) -> u64 {
        self.peak_memory
    }

    /// Check the declared size of an image: both sides at least 1, and no more pixels than allowed.
    pub fn check_image(&self, width: u64, height: u64) -> Result<()> {
        if width == 0 || height == 0 {
            return Err(WnjError::new(
                codes::CORRUPT,
                ErrorKind::Corrupt,
                format!("the image declares a size of {width} x {height}"),
            ));
        }
        let pixels = width.saturating_mul(height);
        // An image buffer cannot hold more than MAX_PIXELS whatever the caller allows.
        let limit = self.limits.max_pixels.min(wanjiru_imgproc::MAX_PIXELS);
        if pixels > limit {
            return Err(WnjError::new(
                codes::LIMIT_PIXELS,
                ErrorKind::ResourceLimit,
                format!(
                    "the image declares {width} x {height} = {pixels} pixels; the limit is {limit}"
                ),
            ));
        }
        Ok(())
    }

    /// Account for `bytes` more held at once.
    pub fn reserve(&mut self, bytes: u64) -> Result<()> {
        let next = self.memory.saturating_add(bytes);
        if next > self.limits.max_memory {
            return Err(WnjError::new(
                codes::LIMIT_MEMORY,
                ErrorKind::ResourceLimit,
                format!(
                    "decoding needs {next} bytes at once; the limit is {}",
                    self.limits.max_memory
                ),
            ));
        }
        self.memory = next;
        self.peak_memory = self.peak_memory.max(next);
        Ok(())
    }

    /// Account for `bytes` no longer held.
    pub fn release(&mut self, bytes: u64) {
        self.memory = self.memory.saturating_sub(bytes);
    }

    /// The bytes accounted as held now; pass it to [`rewind_to`](Self::rewind_to) to forget what a
    /// discarded attempt reserved.
    #[must_use]
    pub const fn mark(&self) -> u64 {
        self.memory
    }

    /// Forget everything reserved since `mark` was taken.
    pub fn rewind_to(&mut self, mark: u64) {
        self.memory = self.memory.min(mark);
    }

    /// Reserve `len` bytes and allocate them (zeroed), failing cleanly if the memory is not there.
    pub fn alloc(&mut self, len: usize) -> Result<Vec<u8>> {
        self.reserve(len as u64)?;
        let mut v: Vec<u8> = Vec::new();
        v.try_reserve_exact(len).map_err(|_| {
            WnjError::new(
                codes::LIMIT_MEMORY,
                ErrorKind::ResourceLimit,
                format!("cannot allocate {len} bytes"),
            )
        })?;
        v.resize(len, 0);
        Ok(v)
    }

    /// Account for `bytes` of output produced from the input, and refuse a bomb: more than
    /// [`Limits::ratio_free_bytes`] produced and more than `max_ratio` times the input.
    pub fn produce(&mut self, bytes: u64) -> Result<()> {
        self.produced = self.produced.saturating_add(bytes);
        if self.produced > self.limits.ratio_free_bytes
            && self.produced > self.input_len.max(1).saturating_mul(self.limits.max_ratio)
        {
            return Err(WnjError::new(
                codes::LIMIT_RATIO,
                ErrorKind::ResourceLimit,
                format!(
                    "{} bytes produced from {} bytes of input exceeds the ratio of {}",
                    self.produced, self.input_len, self.limits.max_ratio
                ),
            ));
        }
        Ok(())
    }

    /// Count `n` more structural objects.
    pub fn structure(&mut self, n: u64) -> Result<()> {
        self.structure = self.structure.saturating_add(n);
        if self.structure > u64::from(self.limits.max_structure) {
            return Err(WnjError::new(
                codes::LIMIT_STRUCTURE,
                ErrorKind::ResourceLimit,
                format!("more than {} structural objects", self.limits.max_structure),
            ));
        }
        Ok(())
    }

    /// Check a frame count against the limit.
    pub fn check_frames(&self, frames: u64) -> Result<()> {
        if frames > u64::from(self.limits.max_frames) {
            return Err(WnjError::new(
                codes::LIMIT_FRAMES,
                ErrorKind::ResourceLimit,
                format!(
                    "the file declares {frames} frames; the limit is {}",
                    self.limits.max_frames
                ),
            ));
        }
        Ok(())
    }

    /// Fail if the deadline has passed. Cheap; call it at least once per row or block.
    pub fn tick(&self) -> Result<()> {
        // No `if let ... && ...` here: let chains need Rust 1.88 and the declared minimum is 1.85.
        match self.limits.deadline {
            Some(limit) if self.started.elapsed() > limit => Err(WnjError::new(
                codes::DEADLINE,
                ErrorKind::ResourceLimit,
                format!("decoding took longer than {limit:?}"),
            )),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(r: Result<()>) -> Option<wanjiru_types::ErrorCode> {
        r.err().map(|e| e.code())
    }

    #[test]
    fn image_sizes_are_checked_against_the_pixel_limit() {
        let b = Budget::new(&Limits::small(), 10);
        assert_eq!(code(b.check_image(2048, 2048)), None); // exactly 2^22
        assert_eq!(code(b.check_image(2048, 2049)), Some(codes::LIMIT_PIXELS));
        assert_eq!(code(b.check_image(0, 5)), Some(codes::CORRUPT));
        assert_eq!(code(b.check_image(5, 0)), Some(codes::CORRUPT));
        // Products that overflow 64 bits are over the limit, not wrapped.
        assert_eq!(
            code(b.check_image(u64::MAX, u64::MAX)),
            Some(codes::LIMIT_PIXELS)
        );
    }

    #[test]
    fn memory_is_counted_released_and_limited() {
        let mut limits = Limits::small();
        limits.max_memory = 100;
        let mut b = Budget::new(&limits, 0);
        assert_eq!(code(b.reserve(60)), None);
        assert_eq!(code(b.reserve(41)), Some(codes::LIMIT_MEMORY));
        assert_eq!(code(b.reserve(40)), None); // 100 exactly
        b.release(70);
        assert_eq!(code(b.reserve(70)), None);
        assert_eq!(b.peak_memory(), 100);
        // Releasing more than is held does not wrap.
        b.release(1000);
        assert_eq!(code(b.reserve(100)), None);
    }

    #[test]
    fn the_image_buffer_limit_applies_even_when_the_caller_allows_more() {
        let limits = Limits {
            max_pixels: u64::MAX,
            ..Limits::default()
        };
        let b = Budget::new(&limits, 0);
        assert_eq!(code(b.check_image(1 << 14, 1 << 14)), None);
        assert_eq!(
            code(b.check_image((1 << 14) + 1, 1 << 14)),
            Some(codes::LIMIT_PIXELS)
        );
    }

    #[test]
    fn a_discarded_attempt_can_be_forgotten() {
        let mut limits = Limits::small();
        limits.max_memory = 100;
        let mut b = Budget::new(&limits, 0);
        b.reserve(30).expect("fits");
        let mark = b.mark();
        b.reserve(60).expect("fits");
        b.rewind_to(mark);
        assert_eq!(code(b.reserve(70)), None);
        // Rewinding to a mark above the current level changes nothing.
        b.rewind_to(1000);
        assert_eq!(code(b.reserve(1)), Some(codes::LIMIT_MEMORY));
    }

    #[test]
    fn alloc_reserves_and_returns_zeroed_bytes() {
        let mut limits = Limits::small();
        limits.max_memory = 16;
        let mut b = Budget::new(&limits, 0);
        assert_eq!(b.alloc(10).expect("fits"), vec![0; 10]);
        assert_eq!(b.alloc(7).expect_err("over").code(), codes::LIMIT_MEMORY);
        assert!(b.alloc(6).is_ok());
    }

    #[test]
    fn the_ratio_rule_applies_only_above_the_free_allowance() {
        let mut limits = Limits::small();
        limits.ratio_free_bytes = 500;
        limits.max_ratio = 4;
        let mut b = Budget::new(&limits, 100); // up to 400 bytes by ratio
        assert_eq!(code(b.produce(450)), None); // over the ratio but under the allowance
        assert_eq!(code(b.produce(51)), Some(codes::LIMIT_RATIO)); // 501: over both
        let mut b = Budget::new(&limits, 200); // up to 800 bytes by ratio
        assert_eq!(code(b.produce(800)), None);
        assert_eq!(code(b.produce(1)), Some(codes::LIMIT_RATIO));
        // Empty input still has an allowance of ratio * 1.
        let mut b = Budget::new(&limits, 0);
        assert_eq!(code(b.produce(500)), None);
        assert_eq!(code(b.produce(1)), Some(codes::LIMIT_RATIO));
    }

    #[test]
    fn structure_and_frames_are_limited() {
        let mut limits = Limits::small();
        limits.max_structure = 5;
        limits.max_frames = 2;
        let mut b = Budget::new(&limits, 0);
        assert_eq!(code(b.structure(5)), None);
        assert_eq!(code(b.structure(1)), Some(codes::LIMIT_STRUCTURE));
        assert_eq!(code(b.check_frames(2)), None);
        assert_eq!(code(b.check_frames(3)), Some(codes::LIMIT_FRAMES));
        assert_eq!(code(b.structure(u64::MAX)), Some(codes::LIMIT_STRUCTURE));
    }

    #[test]
    fn the_deadline_is_checked_only_when_one_is_set() {
        let mut limits = Limits::small();
        let b = Budget::new(&limits, 0);
        assert_eq!(code(b.tick()), None);
        limits.deadline = Some(Duration::from_millis(1));
        let b = Budget::new(&limits, 0);
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(code(b.tick()), Some(codes::DEADLINE));
        limits.deadline = Some(Duration::from_secs(3600));
        assert_eq!(code(Budget::new(&limits, 0).tick()), None);
    }

    #[test]
    fn the_defaults_are_conservative_and_small_is_smaller() {
        let d = Limits::default();
        let s = Limits::small();
        assert!(s.max_pixels < d.max_pixels && s.max_memory < d.max_memory);
        assert!(d.max_pixels <= wanjiru_imgproc::MAX_PIXELS);
        assert_eq!(d.deadline, None);
    }
}
