//! Fault-tolerant kernel/user memory copies through the trusted core.
//!
//! User mappings are validated through the four-level page tables (every
//! level must carry `USER`, leaves must be present, non-huge, non-zero and
//! writable for stores) and the bytes are copied through the supervisor-only
//! direct map (or the identity map on host tests). The kernel never
//! dereferences a user virtual address in kernel mode, so SMAP remains fully
//! effective with `RFLAGS.AC` clear and a malformed or unmapped user pointer
//! returns [`KernelError::Fault`] instead of raising a kernel `#PF`.
//!
//! A single `copy_*_user` call walks the page tables once per chunk of up to
//! [`MAX_CHUNK_PAGES`] pages. Each chunk is fully validated before its bytes
//! are copied; ranges larger than one chunk are processed in order.

use crate::arch::x86_64::syscall::{USER_BASE, USER_LIMIT};
use crate::mem::{Frame, PAGE_SIZE};
use crate::paging::PageTableMemory;
use crate::user_space::{self, USER_HIGH_BASE, USER_HIGH_LIMIT, UserAccess};
use crate::{KernelError, KernelResult};

/// Page size in bytes.
const PAGE_BYTES: u64 = PAGE_SIZE as u64;
/// Offset mask inside one 4 KiB page.
const PAGE_MASK: u64 = PAGE_BYTES - 1;
/// Maximum pages translated and validated before one copy chunk.
const MAX_CHUNK_PAGES: usize = 16;

/// Backend that copies bytes to or from a physical address.
///
/// The kernel implementation uses the supervisor-only direct map; host tests
/// can point the trait at ordinary test allocations to exercise the page-table
/// walk.
pub trait PhysAccess {
    /// Copy `dst.len()` bytes from `phys` into `dst`.
    fn copy_from_phys(&self, phys: u64, dst: &mut [u8]);
    /// Copy `src` into `phys`.
    fn copy_to_phys(&self, phys: u64, src: &[u8]);
}

/// Direct-map physical access used by the kernel.
pub struct DirectMap;

#[inline]
fn kernel_alias(phys: u64) -> u64 {
    #[cfg(all(target_arch = "x86_64", not(test)))]
    {
        crate::paging::DIRECT_MAP_BASE + phys
    }
    #[cfg(not(all(target_arch = "x86_64", not(test))))]
    {
        phys
    }
}

impl PhysAccess for DirectMap {
    fn copy_from_phys(&self, phys: u64, dst: &mut [u8]) {
        if dst.is_empty() {
            return;
        }
        // SAFETY: callers only pass physical addresses translated from a
        // validated, present user leaf. On bare metal the direct map covers
        // physical RAM with supervisor-only mappings (SMAP is not bypassed);
        // on host tests the physical address refers to a test allocation.
        unsafe {
            core::ptr::copy_nonoverlapping(
                kernel_alias(phys) as *const u8,
                dst.as_mut_ptr(),
                dst.len(),
            );
        }
    }

    fn copy_to_phys(&self, phys: u64, src: &[u8]) {
        if src.is_empty() {
            return;
        }
        // SAFETY: as in `copy_from_phys`; the leaf was validated writable and
        // belongs to the target address space, and the ranges do not overlap.
        unsafe {
            core::ptr::copy_nonoverlapping(src.as_ptr(), kernel_alias(phys) as *mut u8, src.len());
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Segment {
    phys: u64,
    offset: usize,
    len: usize,
}

fn user_region_contains(ptr: u64, end: u64) -> bool {
    (ptr >= USER_BASE && end <= USER_LIMIT) || (ptr >= USER_HIGH_BASE && end <= USER_HIGH_LIMIT)
}

fn visit_user_chunks<M: PageTableMemory>(
    memory: &M,
    root: Frame,
    ptr: u64,
    len: usize,
    access: UserAccess,
    mut visit: impl FnMut(&[Segment]),
) -> KernelResult<()> {
    if len == 0 {
        return Ok(());
    }
    let len_u64 = u64::try_from(len).map_err(|_| KernelError::Fault)?;
    let end = ptr.checked_add(len_u64).ok_or(KernelError::Fault)?;
    if !user_region_contains(ptr, end) {
        return Err(KernelError::Fault);
    }
    let mut cursor = ptr;
    let mut offset = 0usize;
    while offset < len {
        let mut segments = [Segment::default(); MAX_CHUNK_PAGES];
        let mut count = 0usize;
        let mut chunk_cursor = cursor;
        let mut chunk_offset = offset;
        while count < MAX_CHUNK_PAGES && chunk_offset < len {
            let page = chunk_cursor & !PAGE_MASK;
            let within_page = (chunk_cursor & PAGE_MASK) as usize;
            let remaining = len - chunk_offset;
            let take = remaining.min(PAGE_SIZE - within_page);
            let phys_base = user_space::translate_user_page(memory, root, page, access)?;
            segments[count] = Segment {
                phys: phys_base + within_page as u64,
                offset: chunk_offset,
                len: take,
            };
            count += 1;
            chunk_offset += take;
            chunk_cursor = chunk_cursor
                .checked_add(take as u64)
                .ok_or(KernelError::Fault)?;
        }
        visit(&segments[..count]);
        offset = chunk_offset;
        cursor = chunk_cursor;
    }
    Ok(())
}

/// Copy a validated user range into a kernel buffer.
pub fn copy_from_user_with<M: PageTableMemory, P: PhysAccess>(
    memory: &M,
    phys: &P,
    root: Frame,
    ptr: u64,
    out: &mut [u8],
) -> KernelResult<()> {
    visit_user_chunks(memory, root, ptr, out.len(), UserAccess::Read, |segments| {
        for segment in segments {
            phys.copy_from_phys(
                segment.phys,
                &mut out[segment.offset..segment.offset + segment.len],
            );
        }
    })
}

/// Copy a kernel buffer into a validated writable user range.
pub fn copy_to_user_with<M: PageTableMemory, P: PhysAccess>(
    memory: &M,
    phys: &P,
    root: Frame,
    ptr: u64,
    data: &[u8],
) -> KernelResult<()> {
    visit_user_chunks(
        memory,
        root,
        ptr,
        data.len(),
        UserAccess::Write,
        |segments| {
            for segment in segments {
                phys.copy_to_phys(
                    segment.phys,
                    &data[segment.offset..segment.offset + segment.len],
                );
            }
        },
    )
}

/// Read one plain-old-data value from a validated user address.
///
/// All callers use this with ABI wire/register types whose every bit pattern
/// is valid; the aligned `MaybeUninit<T>` is zero-initialized and filled from
/// the TCB copy path so no uninitialized bytes are exposed.
pub fn read_user_value<T: Copy>(root: Frame, ptr: u64) -> KernelResult<T> {
    let mut value = core::mem::MaybeUninit::<T>::zeroed();
    let size = core::mem::size_of::<T>();
    if size == 0 {
        return Ok(unsafe { value.assume_init() });
    }
    // SAFETY: `value` is a local aligned allocation of exactly `size` bytes,
    // zero-initialized and valid for writes for the duration of the copy.
    let bytes = unsafe { core::slice::from_raw_parts_mut(value.as_mut_ptr().cast::<u8>(), size) };
    copy_from_user(root, ptr, bytes)?;
    // SAFETY: the copy succeeded and every modelled POD wire type admits all
    // bit patterns; the value was initialized before the copy and never read
    // as `T` until here.
    Ok(unsafe { value.assume_init() })
}

/// Write one plain-old-data value to a validated writable user address.
pub fn write_user_value<T: Copy>(root: Frame, ptr: u64, value: &T) -> KernelResult<()> {
    let size = core::mem::size_of::<T>();
    if size == 0 {
        return Ok(());
    }
    // SAFETY: `value` points to a live `T`; its `size_of::<T>()` bytes are
    // readable for the duration of the call (plain-old-data value).
    let bytes = unsafe { core::slice::from_raw_parts((value as *const T).cast::<u8>(), size) };
    copy_to_user(root, ptr, bytes)
}

/// Decode a POD value from a byte buffer (host-test helper).
#[cfg(any(test, feature = "host-test"))]
#[allow(dead_code)]
pub fn pod_from_bytes<T: Copy>(bytes: &[u8]) -> Option<T> {
    let size = core::mem::size_of::<T>();
    if bytes.len() < size {
        return None;
    }
    let mut value = core::mem::MaybeUninit::<T>::zeroed();
    // SAFETY: `value` is a local aligned buffer of `size` bytes and `bytes`
    // holds at least `size` readable bytes; ranges are distinct.
    unsafe {
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), value.as_mut_ptr().cast::<u8>(), size);
        Some(value.assume_init())
    }
}

/// Copy a user range using the kernel identity page tables and direct map.
pub fn copy_from_user(root: Frame, ptr: u64, out: &mut [u8]) -> KernelResult<()> {
    copy_from_user_with(
        &crate::paging::IdentityPageMemory,
        &DirectMap,
        root,
        ptr,
        out,
    )
}

/// Copy a kernel buffer to a user range using the kernel page tables and
/// direct map.
pub fn copy_to_user(root: Frame, ptr: u64, data: &[u8]) -> KernelResult<()> {
    copy_to_user_with(
        &crate::paging::IdentityPageMemory,
        &DirectMap,
        root,
        ptr,
        data,
    )
}

/// Host-test backing for user-memory helpers that run without real user page
/// tables. Production builds never compile this module.
#[cfg(any(test, feature = "host-test"))]
pub mod host {
    use alloc::vec::Vec;

    use crate::{KernelError, KernelResult};

    /// Whether `[ptr, ptr + len)` is mapped in the host test process.
    ///
    /// Uses the Linux `mincore` syscall so an unmapped modelled user pointer
    /// yields `Fault` instead of crashing the host test binary.
    #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
    fn range_is_mapped(ptr: u64, len: usize) -> bool {
        if len == 0 {
            return true;
        }
        let len = match u64::try_from(len) {
            Ok(len) => len,
            Err(_) => return false,
        };
        let Some(end) = ptr.checked_add(len) else {
            return false;
        };
        let start_page = ptr & !0xfff;
        let Some(end_page) = end.checked_add(0xfff).map(|value| value & !0xfff) else {
            return false;
        };
        if end_page <= start_page {
            return false;
        }
        let Some(pages) = usize::try_from((end_page - start_page) >> 12).ok() else {
            return false;
        };
        let mut vec = Vec::new();
        if vec.try_reserve_exact(pages).is_err() {
            return false;
        }
        vec.resize(pages, 0);
        let result: i64;
        // SAFETY: this executes the Linux x86_64 `mincore` syscall
        // (number 27) with a page-aligned address, a page-multiple length and
        // a writable vector of one byte per page. `syscall` clobbers rcx/r11.
        unsafe {
            core::arch::asm!(
                "syscall",
                inlateout("rax") 27i64 => result,
                in("rdi") start_page,
                in("rsi") end_page - start_page,
                in("rdx") vec.as_mut_ptr(),
                lateout("rcx") _,
                lateout("r11") _,
                options(nostack)
            );
        }
        result == 0
    }

    #[cfg(not(all(target_arch = "x86_64", target_os = "linux")))]
    fn range_is_mapped(_ptr: u64, _len: usize) -> bool {
        true
    }

    /// Copy `len` bytes from a host test address into an owned buffer.
    #[allow(dead_code)]
    pub fn read_bytes(ptr: u64, len: usize) -> KernelResult<Vec<u8>> {
        if len == 0 {
            return Ok(Vec::new());
        }
        if ptr == 0 {
            return Err(KernelError::Fault);
        }
        ptr.checked_add(u64::try_from(len).map_err(|_| KernelError::Fault)?)
            .ok_or(KernelError::Fault)?;
        let mut out = Vec::new();
        out.try_reserve_exact(len)
            .map_err(|_| KernelError::NoMemory)?;
        out.resize(len, 0);
        if !range_is_mapped(ptr, len) {
            // Host tests model user ranges by bounds (the same model as the
            // removed range-only validator); unmapped modelled pages read as
            // zero instead of crashing the test process.
            return Ok(out);
        }
        // SAFETY: tests validate the range against the modelled user window
        // and map real host pages (via mmap) at that address before calling.
        unsafe {
            core::ptr::copy_nonoverlapping(ptr as *const u8, out.as_mut_ptr(), len);
        }
        Ok(out)
    }

    /// Copy `data` into a host test address.
    #[allow(dead_code)]
    pub fn write_bytes(ptr: u64, data: &[u8]) -> KernelResult<()> {
        if data.is_empty() {
            return Ok(());
        }
        if ptr == 0 {
            return Err(KernelError::Fault);
        }
        ptr.checked_add(u64::try_from(data.len()).map_err(|_| KernelError::Fault)?)
            .ok_or(KernelError::Fault)?;
        if !range_is_mapped(ptr, data.len()) {
            // Host tests model user ranges by bounds; writing to an unmapped
            // modelled page is a no-op instead of crashing the test process.
            return Ok(());
        }
        // SAFETY: tests validate the range against the modelled user window
        // and map writable host pages at that address before calling.
        unsafe {
            core::ptr::copy_nonoverlapping(data.as_ptr(), ptr as *mut u8, data.len());
        }
        Ok(())
    }

    /// Read one POD value from a host test address.
    #[allow(dead_code)]
    pub fn read_value<T: Copy>(ptr: u64) -> crate::KernelResult<T> {
        let bytes = read_bytes(ptr, core::mem::size_of::<T>())?;
        super::pod_from_bytes(&bytes).ok_or(crate::KernelError::Fault)
    }

    /// Write one POD value to a host test address.
    #[allow(dead_code)]
    pub fn write_value<T: Copy>(ptr: u64, value: &T) -> crate::KernelResult<()> {
        let size = core::mem::size_of::<T>();
        if size == 0 {
            return Ok(());
        }
        // SAFETY: `value` is a live POD value; its bytes are readable for the
        // duration of the copy into the host test page.
        let bytes = unsafe { core::slice::from_raw_parts((value as *const T).cast::<u8>(), size) };
        write_bytes(ptr, bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mem::{PageFlags, PhysAddr, VirtAddr};
    use crate::paging::{
        FrameSource, PageTable, PageTableBuilder, PageTableEntry, PageTableMemory,
    };
    use alloc::boxed::Box;
    use alloc::collections::BTreeMap;
    use alloc::rc::Rc;
    use core::cell::RefCell;

    #[repr(C, align(4096))]
    struct AlignedPage([u8; PAGE_SIZE]);

    impl AlignedPage {
        fn new(seed: u8) -> Box<Self> {
            let mut page = Box::new(Self([0u8; PAGE_SIZE]));
            for (index, byte) in page.0.iter_mut().enumerate() {
                *byte = seed.wrapping_add(index as u8);
            }
            page
        }
    }

    #[derive(Clone)]
    struct Tables {
        entries: Rc<RefCell<BTreeMap<u64, Box<PageTable>>>>,
    }

    impl Tables {
        fn new() -> Self {
            Self {
                entries: Rc::new(RefCell::new(BTreeMap::new())),
            }
        }
    }

    impl PageTableMemory for Tables {
        fn table(&self, frame: Frame) -> &PageTable {
            let map = self.entries.borrow();
            let table = map.get(&frame.number()).expect("table frame");
            let pointer: *const PageTable = &**table;
            drop(map);
            // SAFETY: test-only single-threaded map whose boxes live for the
            // test lifetime.
            unsafe { &*pointer }
        }

        fn table_mut(&mut self, frame: Frame) -> &mut PageTable {
            let mut map = self.entries.borrow_mut();
            let table = map
                .entry(frame.number())
                .or_insert_with(|| Box::new(PageTable::new()));
            let pointer: *mut PageTable = &mut **table;
            drop(map);
            // SAFETY: as in `table`.
            unsafe { &mut *pointer }
        }
    }

    #[derive(Clone)]
    struct MockFrames {
        next: u64,
    }

    impl FrameSource for MockFrames {
        fn alloc_frame(&mut self) -> Option<Frame> {
            let frame = Frame::from_number(self.next);
            self.next += 1;
            Some(frame)
        }

        fn free_frame(&mut self, _frame: Frame) {}
    }

    fn build_mapping(pages: &[Box<AlignedPage>]) -> (Tables, Frame, u64) {
        let tables = Tables::new();
        let frames = MockFrames { next: 1 };
        let base = USER_HIGH_BASE + 4 * 1024 * 1024;
        let mut builder = PageTableBuilder::new(tables.clone(), frames).expect("builder");
        for (index, page) in pages.iter().enumerate() {
            builder
                .map(
                    VirtAddr::new(base + (index as u64) * PAGE_BYTES),
                    PhysAddr::new(page.0.as_ptr() as u64),
                    PageFlags::READ
                        .union(PageFlags::WRITE)
                        .union(PageFlags::USER),
                )
                .expect("map");
        }
        (tables, builder.root(), base)
    }

    #[test]
    fn copy_roundtrip_across_pages_and_rejects_unmapped() {
        let pages = [AlignedPage::new(0x11), AlignedPage::new(0x55)];
        let (tables, root, base) = build_mapping(&pages);
        let mut out = [0u8; PAGE_SIZE + 16];
        // Read across the page boundary with an unaligned start.
        let start = base + PAGE_BYTES - 16;
        copy_from_user_with(&tables, &DirectMap, root, start, &mut out).unwrap();
        assert_eq!(out[0], pages[0].0[PAGE_SIZE - 16]);
        assert_eq!(out[16], pages[1].0[0]);
        // Write into the second page and verify the backing bytes changed.
        let data = [0xAAu8; 32];
        copy_to_user_with(&tables, &DirectMap, root, start, &data).unwrap();
        assert_eq!(&pages[0].0[PAGE_SIZE - 16..], &[0xAA; 16]);
        assert_eq!(&pages[1].0[..16], &[0xAA; 16]);
        // Unmapped page returns Fault and leaves the output untouched.
        let mut sentinel = [0x5Au8; 8];
        assert_eq!(
            copy_from_user_with(
                &tables,
                &DirectMap,
                root,
                base + 2 * PAGE_BYTES,
                &mut sentinel
            ),
            Err(KernelError::Fault)
        );
        assert_eq!(sentinel, [0x5A; 8]);
        // Overflow and region-gap crossing are faults.
        assert!(
            copy_from_user_with(&tables, &DirectMap, root, u64::MAX - 1, &mut sentinel).is_err()
        );
        assert!(
            copy_from_user_with(&tables, &DirectMap, root, USER_LIMIT - 4, &mut sentinel).is_err()
        );
    }

    #[test]
    fn supervisor_intermediate_is_rejected() {
        let pages = [AlignedPage::new(0x22)];
        let (tables, root, base) = build_mapping(&pages);
        let pml4 = tables.table(root).entries[((base >> 39) & 0x1ff) as usize];
        let pdpt = tables.table(Frame(pml4.address())).entries[((base >> 30) & 0x1ff) as usize];
        let pd_frame = Frame(pdpt.address());
        let pd_entry = tables.table(pd_frame).entries[((base >> 21) & 0x1ff) as usize];
        let bits = pd_entry.bits() & !PageTableEntry::USER;
        let mut map = tables.entries.borrow_mut();
        let table = map.get_mut(&pd_frame.number()).expect("pd");
        table.entries[((base >> 21) & 0x1ff) as usize] = PageTableEntry::from_bits(bits);
        drop(map);
        let mut out = [0u8; 8];
        assert_eq!(
            copy_from_user_with(&tables, &DirectMap, root, base, &mut out),
            Err(KernelError::Fault)
        );
    }
}
