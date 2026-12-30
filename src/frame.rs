//! Physical frame allocator built from the UEFI memory map.
//!
//! This is the F0.1 allocator: a bitmap over 4 KiB frames with a rolling
//! next-fit hint. It is deliberately simple and audit-friendly; a buddy
//! allocator can replace it in F1 without changing the boot contract.

use kernel_boot::{MemoryKind, MemoryRegion};

use crate::mem::{Frame, PAGE_SIZE};
use crate::{KernelError, KernelResult};

/// Maximum physical frames tracked (16 GiB at 4 KiB).
pub const MAX_FRAMES: usize = 1 << 22;
const WORDS: usize = MAX_FRAMES / 64;
/// Keep the first 1 MiB reserved (IVT, BIOS, VGA, firmware).
const RESERVED_LOW_PAGES: usize = 256;

/// Bitmap-based physical frame allocator.
pub struct BitmapFrameAllocator {
    used: [u64; WORDS],
    free_frames: usize,
    hint: usize,
    initialized: bool,
    /// Frames handed out by successful allocation calls. One call to
    /// [`BitmapFrameAllocator::alloc_frame`] adds one; a successful
    /// [`BitmapFrameAllocator::alloc_contiguous`] adds `count`.
    allocated_frames: usize,
    /// Frames released by successful calls to
    /// [`BitmapFrameAllocator::free_frame`].
    freed_frames: usize,
    /// Calls to `free_frame` on an in-range frame whose bit was already clear.
    double_frees: usize,
    /// Calls to `free_frame` with an index outside [`MAX_FRAMES`].
    invalid_frees: usize,
}

impl BitmapFrameAllocator {
    pub const fn new() -> Self {
        Self {
            used: [u64::MAX; WORDS],
            free_frames: 0,
            hint: RESERVED_LOW_PAGES,
            initialized: false,
            allocated_frames: 0,
            freed_frames: 0,
            double_frees: 0,
            invalid_frees: 0,
        }
    }

    /// Initialize from the boot memory map. All regions except `Conventional`
    /// stay used; the low 1 MiB is always reserved. All accounting counters
    /// are reset to zero.
    pub fn init(&mut self, regions: &[MemoryRegion]) -> KernelResult<()> {
        self.used = [u64::MAX; WORDS];
        self.free_frames = 0;
        self.hint = RESERVED_LOW_PAGES;
        self.initialized = true;
        self.allocated_frames = 0;
        self.freed_frames = 0;
        self.double_frees = 0;
        self.invalid_frees = 0;

        for region in regions {
            if region.kind != MemoryKind::Conventional {
                continue;
            }
            let start = align_up(region.start);
            let end = region.start.saturating_add(region.len) & !(PAGE_SIZE as u64 - 1);
            if end <= start {
                continue;
            }
            let first = (start / PAGE_SIZE as u64) as usize;
            let last = (end / PAGE_SIZE as u64) as usize;
            let first = first.max(RESERVED_LOW_PAGES);
            let last = last.min(MAX_FRAMES);
            for frame in first..last {
                let mask = 1u64 << (frame % 64);
                let word = &mut self.used[frame / 64];
                if *word & mask != 0 {
                    *word &= !mask;
                    self.free_frames += 1;
                }
            }
        }

        if self.free_frames == 0 {
            return Err(KernelError::NoMemory);
        }
        Ok(())
    }

    /// Allocate one zeroed-by-contract physical frame.
    pub fn alloc_frame(&mut self) -> Option<Frame> {
        if !self.initialized || self.free_frames == 0 {
            return None;
        }
        let start = self.hint.min(MAX_FRAMES);
        let index = self
            .find_free_in_range(start, MAX_FRAMES)
            .or_else(|| self.find_free_in_range(RESERVED_LOW_PAGES, start))?;
        if self.take(index) {
            return Some(Frame::from_number(index as u64));
        }
        None
    }

    /// Allocate `count` physically contiguous frames.
    ///
    /// The search is first-fit above [`RESERVED_LOW_PAGES`] and may cross
    /// 64-frame bitmap words. Returns the first frame of the run, or `None`
    /// when `count` is zero, the allocator is not initialized, or no such run
    /// exists. On success the frames are marked used, `free_frames` drops by
    /// `count` and the hint is left after the run.
    pub fn alloc_contiguous(&mut self, count: usize) -> Option<Frame> {
        if !self.initialized || count == 0 || count > self.free_frames {
            return None;
        }
        let run_start = self.find_contiguous_free(count)?;
        self.take_run(run_start, count);
        Some(Frame::from_number(run_start as u64))
    }

    /// Free a frame. Releasing a mapped or aliased frame is a caller bug.
    ///
    /// A frame whose bit is already clear was either freed twice or never
    /// allocated; it is not freed again and `double_frees` is incremented.
    /// An index outside [`MAX_FRAMES`] increments `invalid_frees` instead.
    pub fn free_frame(&mut self, frame: Frame) {
        let index = frame.number() as usize;
        if index >= MAX_FRAMES {
            self.invalid_frees += 1;
            return;
        }
        let mask = 1u64 << (index % 64);
        let word = &mut self.used[index / 64];
        if *word & mask != 0 {
            *word &= !mask;
            self.free_frames += 1;
            self.freed_frames += 1;
            if index < self.hint {
                self.hint = index;
            }
        } else {
            self.double_frees += 1;
        }
    }

    /// Mark a physical range as used (for example the user virtual window,
    /// whose identity mapping is replaced by user pages).
    pub fn reserve_range(&mut self, start: u64, len: u64) {
        if !self.initialized || len == 0 {
            return;
        }
        let first = (start / PAGE_SIZE as u64) as usize;
        let last = start.saturating_add(len) / PAGE_SIZE as u64;
        let first = first.min(MAX_FRAMES);
        let last = (last as usize).min(MAX_FRAMES);
        for frame in first..last {
            let mask = 1u64 << (frame % 64);
            let word = &mut self.used[frame / 64];
            if *word & mask == 0 {
                *word |= mask;
                self.free_frames = self.free_frames.saturating_sub(1);
            }
        }
    }

    pub const fn free_frames(&self) -> usize {
        self.free_frames
    }

    /// Frames handed out by successful allocations since the last [`init`].
    ///
    /// [`init`]: BitmapFrameAllocator::init
    pub const fn allocated_frames(&self) -> usize {
        self.allocated_frames
    }

    /// Frames released by successful `free_frame` calls since the last
    /// [`init`].
    ///
    /// [`init`]: BitmapFrameAllocator::init
    pub const fn freed_frames(&self) -> usize {
        self.freed_frames
    }

    /// Calls that tried to free an in-range frame whose bit was already clear.
    pub const fn double_frees(&self) -> usize {
        self.double_frees
    }

    /// Calls that tried to free an index outside [`MAX_FRAMES`].
    pub const fn invalid_frees(&self) -> usize {
        self.invalid_frees
    }

    pub const fn usable_bytes(&self) -> u64 {
        (self.free_frames as u64) * (PAGE_SIZE as u64)
    }

    pub const fn is_initialized(&self) -> bool {
        self.initialized
    }

    /// Lowest free bit in `start..end` using word-at-a-time scans.
    fn find_free_in_range(&self, start: usize, end: usize) -> Option<usize> {
        let end = end.min(MAX_FRAMES);
        if start >= end {
            return None;
        }
        let mut word_index = start / 64;
        let last_word = (end - 1) / 64;
        while word_index <= last_word {
            let base = word_index * 64;
            let mut valid = u64::MAX;
            if base < start {
                valid &= u64::MAX << (start - base);
            }
            let word_end = base + 64;
            if word_end > end {
                valid &= (1u64 << (end - base)) - 1;
            }
            let free = !self.used[word_index] & valid;
            if free != 0 {
                return Some(base + free.trailing_zeros() as usize);
            }
            word_index += 1;
        }
        None
    }

    /// First-fit free run of at least `count` bits above reserved pages.
    fn find_contiguous_free(&self, count: usize) -> Option<usize> {
        let mut run_start = RESERVED_LOW_PAGES;
        let mut run_len = 0usize;
        let mut word_index = RESERVED_LOW_PAGES / 64;
        let last_word = MAX_FRAMES / 64;
        while word_index < last_word {
            let base = word_index * 64;
            let valid_start = RESERVED_LOW_PAGES.saturating_sub(base);
            let valid_end = core::cmp::min(64, MAX_FRAMES - base);
            let valid_mask = if valid_start == 0 && valid_end == 64 {
                u64::MAX
            } else {
                let low = if valid_start == 64 {
                    0
                } else {
                    u64::MAX << valid_start
                };
                let high = if valid_end == 64 {
                    u64::MAX
                } else {
                    (1u64 << valid_end) - 1
                };
                low & high
            };
            let mut bits = !self.used[word_index] & valid_mask;
            if bits == 0 {
                run_len = 0;
                word_index += 1;
                continue;
            }
            if bits & 1 == 0 {
                run_len = 0;
            }
            while bits != 0 {
                let lead = bits.trailing_zeros() as usize;
                let ones = (bits >> lead).trailing_ones() as usize;
                if run_len == 0 {
                    run_start = base + lead;
                }
                run_len += ones;
                if run_len >= count {
                    return Some(run_start);
                }
                let reached_word_end = valid_end == 64 && lead + ones == 64;
                if ones == 64 {
                    bits = 0;
                } else {
                    let run_mask = ((1u64 << ones) - 1) << lead;
                    bits &= !run_mask;
                }
                if !reached_word_end {
                    run_len = 0;
                }
            }
            word_index += 1;
        }
        None
    }

    /// Mark a proven-free contiguous run used and publish the new hint.
    fn take_run(&mut self, start: usize, count: usize) {
        let end = start + count;
        let mut index = start;
        while index < end {
            let word_index = index / 64;
            let base = word_index * 64;
            let from = index - base;
            let to = core::cmp::min(end, base + 64) - base;
            let low = if from == 0 {
                u64::MAX
            } else {
                u64::MAX << from
            };
            let high = if to == 64 { u64::MAX } else { (1u64 << to) - 1 };
            self.used[word_index] |= low & high;
            index = base + to;
        }
        self.free_frames -= count;
        self.allocated_frames += count;
        self.hint = if end >= MAX_FRAMES { 0 } else { end };
    }

    fn take(&mut self, index: usize) -> bool {
        let mask = 1u64 << (index % 64);
        let word = &mut self.used[index / 64];
        if *word & mask == 0 {
            *word |= mask;
            self.free_frames -= 1;
            self.allocated_frames += 1;
            self.hint = if index + 1 == MAX_FRAMES {
                0
            } else {
                index + 1
            };
            true
        } else {
            false
        }
    }
}

impl Default for BitmapFrameAllocator {
    fn default() -> Self {
        Self::new()
    }
}

fn align_up(value: u64) -> u64 {
    (value + PAGE_SIZE as u64 - 1) & !(PAGE_SIZE as u64 - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn region(start: u64, len: u64, kind: MemoryKind) -> MemoryRegion {
        MemoryRegion { start, len, kind }
    }

    #[test]
    fn frees_only_conventional_memory_above_1mib() {
        let regions = [
            region(0, 0x10_0000, MemoryKind::Conventional),
            region(0x10_0000, 0x40_0000, MemoryKind::Conventional),
            region(0x500_000, 0x10_0000, MemoryKind::Reserved),
            region(0x600_000, 0x20_0000, MemoryKind::LoaderData),
        ];
        let mut allocator = BitmapFrameAllocator::new();
        allocator.init(&regions).unwrap();
        assert_eq!(allocator.free_frames(), 0x400);
        assert_eq!(allocator.usable_bytes(), 0x400 * 4096);
        let frame = allocator.alloc_frame().unwrap();
        assert_eq!(frame.number(), 0x100);
        assert_eq!(allocator.free_frames(), 0x3ff);
    }

    #[test]
    fn reserved_regions_are_never_allocated() {
        let regions = [
            region(0x10_0000, 0x10_0000, MemoryKind::Conventional),
            region(0x20_0000, 0x10_0000, MemoryKind::Reserved),
        ];
        let mut allocator = BitmapFrameAllocator::new();
        allocator.init(&regions).unwrap();
        for _ in 0..0x100 {
            let frame = allocator.alloc_frame().unwrap();
            assert!(frame.number() < 0x200);
        }
        assert!(allocator.alloc_frame().is_none());
    }

    #[test]
    fn free_frame_makes_it_available_again() {
        let regions = [region(0x10_0000, 0x10_0000, MemoryKind::Conventional)];
        let mut allocator = BitmapFrameAllocator::new();
        allocator.init(&regions).unwrap();
        let frame = allocator.alloc_frame().unwrap();
        let free = allocator.free_frames();
        allocator.free_frame(frame);
        assert_eq!(allocator.free_frames(), free + 1);
        assert_eq!(allocator.alloc_frame().unwrap(), frame);
    }

    #[test]
    fn empty_map_is_an_error() {
        let mut allocator = BitmapFrameAllocator::new();
        assert_eq!(allocator.init(&[]), Err(KernelError::NoMemory));
    }

    #[test]
    fn unaligned_regions_are_aligned_up() {
        let regions = [region(0x10_0001, 0x2000, MemoryKind::Conventional)];
        let mut allocator = BitmapFrameAllocator::new();
        allocator.init(&regions).unwrap();
        let frame = allocator.alloc_frame().unwrap();
        assert_eq!(frame.number(), 0x101);
    }

    #[test]
    fn alloc_contiguous_returns_a_run() {
        let regions = [region(0x10_0000, 0x4000, MemoryKind::Conventional)];
        let mut allocator = BitmapFrameAllocator::new();
        allocator.init(&regions).unwrap();
        let free = allocator.free_frames();

        let frame = allocator.alloc_contiguous(3).unwrap();

        assert_eq!(frame.number(), 0x100);
        assert_eq!(allocator.free_frames(), free - 3);
        // The hint points past the run.
        assert_eq!(allocator.alloc_frame().unwrap().number(), 0x103);
    }

    #[test]
    fn alloc_contiguous_crosses_bitmap_words() {
        let regions = [region(0x10_0000, 0x10_0000, MemoryKind::Conventional)];
        let mut allocator = BitmapFrameAllocator::new();
        allocator.init(&regions).unwrap();
        // Leave only frames 0x13e..=0x142 free; the run crosses the 0x140
        // word boundary.
        allocator.reserve_range(0x10_0000, 0x3e000);
        allocator.reserve_range(0x143000, 0xbd000);
        assert_eq!(allocator.free_frames(), 5);
        assert_eq!(allocator.alloc_contiguous(6), None);
        assert_eq!(allocator.free_frames(), 5);

        let first = allocator.alloc_contiguous(3).unwrap();
        assert_eq!(first.number(), 0x13e);
        assert_eq!(allocator.free_frames(), 2);

        let second = allocator.alloc_contiguous(2).unwrap();
        assert_eq!(second.number(), 0x141);
        assert_eq!(allocator.free_frames(), 0);
        assert!(allocator.alloc_contiguous(1).is_none());
    }

    #[test]
    fn alloc_contiguous_rejects_zero_and_missing_space() {
        let regions = [region(0x10_0000, 0x2000, MemoryKind::Conventional)];
        let mut allocator = BitmapFrameAllocator::new();
        allocator.init(&regions).unwrap();
        assert_eq!(allocator.free_frames(), 2);

        assert_eq!(allocator.alloc_contiguous(0), None);
        assert_eq!(allocator.free_frames(), 2);
        assert_eq!(allocator.alloc_contiguous(3), None);
        assert_eq!(allocator.free_frames(), 2);
    }

    #[test]
    fn alloc_contiguous_never_uses_reserved_low_pages() {
        let regions = [region(0, 0x20_0000, MemoryKind::Conventional)];
        let mut allocator = BitmapFrameAllocator::new();
        allocator.init(&regions).unwrap();
        // The low 1 MiB is reserved even though the map calls it conventional.
        assert_eq!(allocator.free_frames(), 0x100);

        assert_eq!(allocator.alloc_contiguous(0x101), None);
        let frame = allocator.alloc_contiguous(0x100).unwrap();
        assert_eq!(frame.number(), RESERVED_LOW_PAGES as u64);
        assert_eq!(allocator.free_frames(), 0);
        assert_eq!(allocator.alloc_contiguous(1), None);
    }

    #[test]
    fn accounting_counts_allocations_and_frees() {
        let regions = [region(0x10_0000, 0x4000, MemoryKind::Conventional)];
        let mut allocator = BitmapFrameAllocator::new();
        allocator.init(&regions).unwrap();
        assert_eq!(allocator.allocated_frames(), 0);
        assert_eq!(allocator.freed_frames(), 0);
        assert_eq!(allocator.double_frees(), 0);
        assert_eq!(allocator.invalid_frees(), 0);

        let first = allocator.alloc_frame().unwrap();
        let second = allocator.alloc_frame().unwrap();
        assert_eq!(allocator.allocated_frames(), 2);

        let run = allocator.alloc_contiguous(2).unwrap();
        assert_eq!(allocator.allocated_frames(), 4);

        allocator.free_frame(first);
        allocator.free_frame(second);
        assert_eq!(allocator.freed_frames(), 2);
        assert_eq!(allocator.allocated_frames(), 4);
        assert_eq!(allocator.double_frees(), 0);
        assert_eq!(allocator.invalid_frees(), 0);

        // Contiguous allocations return their first frame; freeing all of the
        // run one by one must be accounted individually.
        for index in 0..2 {
            allocator.free_frame(Frame::from_number(run.number() + index));
        }
        assert_eq!(allocator.freed_frames(), 4);
        assert_eq!(allocator.free_frames(), 4);
    }

    #[test]
    fn free_frame_detects_double_and_invalid_frees() {
        let regions = [region(0x10_0000, 0x2000, MemoryKind::Conventional)];
        let mut allocator = BitmapFrameAllocator::new();
        allocator.init(&regions).unwrap();
        let frame = allocator.alloc_frame().unwrap();

        allocator.free_frame(frame);
        assert_eq!(allocator.freed_frames(), 1);
        allocator.free_frame(frame);
        assert_eq!(allocator.freed_frames(), 1);
        assert_eq!(allocator.double_frees(), 1);

        allocator.free_frame(Frame::from_number(MAX_FRAMES as u64));
        assert_eq!(allocator.invalid_frees(), 1);
        assert_eq!(allocator.freed_frames(), 1);
        assert_eq!(allocator.double_frees(), 1);
    }

    #[test]
    fn init_resets_accounting() {
        let regions = [region(0x10_0000, 0x2000, MemoryKind::Conventional)];
        let mut allocator = BitmapFrameAllocator::new();
        allocator.init(&regions).unwrap();
        let frame = allocator.alloc_frame().unwrap();
        allocator.free_frame(frame);
        allocator.free_frame(frame);
        allocator.free_frame(Frame::from_number(MAX_FRAMES as u64));
        assert_eq!(allocator.allocated_frames(), 1);
        assert_eq!(allocator.freed_frames(), 1);
        assert_eq!(allocator.double_frees(), 1);
        assert_eq!(allocator.invalid_frees(), 1);

        allocator.init(&regions).unwrap();
        assert_eq!(allocator.allocated_frames(), 0);
        assert_eq!(allocator.freed_frames(), 0);
        assert_eq!(allocator.double_frees(), 0);
        assert_eq!(allocator.invalid_frees(), 0);
        assert_eq!(allocator.free_frames(), 2);
    }
}

#[cfg(test)]
mod perf_tests {
    use super::*;
    use std::time::Instant;

    fn region(start: u64, len: u64, kind: MemoryKind) -> MemoryRegion {
        MemoryRegion { start, len, kind }
    }

    #[test]
    #[ignore = "manual performance benchmark"]
    fn perf_sparse_16gib_alloc_loop() {
        let high_frame = (MAX_FRAMES - 1024) as u64;
        let start = high_frame * PAGE_SIZE as u64;
        let regions = [region(
            start,
            1024 * PAGE_SIZE as u64,
            MemoryKind::Conventional,
        )];
        let mut allocator = BitmapFrameAllocator::new();
        allocator.init(&regions).unwrap();
        let mut samples = [0u128; 3];
        let mut checksum = 0u64;
        for sample in &mut samples {
            let start = Instant::now();
            for _ in 0..16 {
                let frame = allocator.alloc_contiguous(1).unwrap();
                checksum = checksum.wrapping_add(frame.number());
            }
            *sample = start.elapsed().as_nanos();
        }
        samples.sort_unstable();
        assert_ne!(checksum, 0);
        println!(
            "perf_sparse_16gib_alloc_loop_16 alloc_contiguous median_ns={} samples={:?}",
            samples[1], samples
        );
    }
}

#[cfg(test)]
mod word_scan_tests {
    use super::*;

    fn region(start: u64, len: u64, kind: MemoryKind) -> MemoryRegion {
        MemoryRegion { start, len, kind }
    }

    #[test]
    fn alloc_frame_walks_across_word_boundaries_in_order() {
        let regions = [region(0x10_0000, 0x4_2000, MemoryKind::Conventional)];
        let mut allocator = BitmapFrameAllocator::new();
        allocator.init(&regions).unwrap();
        assert_eq!(allocator.free_frames(), 0x42);
        for expected in 0x100..0x142u64 {
            assert_eq!(allocator.alloc_frame().unwrap().number(), expected);
        }
        assert!(allocator.alloc_frame().is_none());
        assert_eq!(allocator.allocated_frames(), 0x42);
    }

    #[test]
    fn alloc_contiguous_finds_unaligned_run_across_words() {
        let regions = [region(0x10_0000, 0x10_0000, MemoryKind::Conventional)];
        let mut allocator = BitmapFrameAllocator::new();
        allocator.init(&regions).unwrap();
        // Leave one 130-frame free run starting at frame 0x13b.
        allocator.reserve_range(0x10_0000, 0x3b000);
        allocator.reserve_range(0x1bd000, 0x43000);
        assert_eq!(allocator.free_frames(), 130);

        assert_eq!(allocator.alloc_contiguous(131), None);
        let first = allocator.alloc_contiguous(64).unwrap();
        assert_eq!(first.number(), 0x13b);
        assert_eq!(allocator.free_frames(), 66);

        let second = allocator.alloc_contiguous(66).unwrap();
        assert_eq!(second.number(), 0x17b);
        assert_eq!(allocator.free_frames(), 0);
        assert_eq!(allocator.allocated_frames(), 130);
        assert!(allocator.alloc_contiguous(1).is_none());
    }

    #[test]
    fn alloc_contiguous_returns_first_fit_run_start() {
        let regions = [region(0x10_0000, 0x10_0000, MemoryKind::Conventional)];
        let mut allocator = BitmapFrameAllocator::new();
        allocator.init(&regions).unwrap();
        let start = allocator.alloc_contiguous(3).unwrap();
        assert_eq!(start.number(), 0x100);
        assert_eq!(allocator.alloc_contiguous(64).unwrap().number(), 0x103);
        assert_eq!(allocator.free_frames(), 0x100 - 67);
    }

    #[test]
    fn alloc_frame_hint_wraps_and_skips_reserved_pages() {
        let regions = [
            region(0, 0x20_0000, MemoryKind::Conventional),
            region(0x100_0000, 0x1000, MemoryKind::Conventional),
        ];
        let mut allocator = BitmapFrameAllocator::new();
        allocator.init(&regions).unwrap();
        assert_eq!(allocator.free_frames(), 0x100 + 1);
        // Pretend the rolling hint is in the high region; it should find the
        // high frame first, then wrap to the reserved-adjacent low region.
        allocator.hint = 0x1000;
        let high = allocator.alloc_frame().unwrap();
        assert_eq!(high.number(), 0x1000);
        assert_eq!(allocator.hint, 0x1001);

        let low = allocator.alloc_frame().unwrap();
        assert_eq!(low.number(), RESERVED_LOW_PAGES as u64);
        assert_eq!(allocator.hint, RESERVED_LOW_PAGES + 1);
    }
}
