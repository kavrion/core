//! Validated physical-memory access inside the kernel trusted core.
//!
//! The kernel keeps the low physical range identity-mapped and also installs a
//! higher-half direct map. Services obtain physical addresses from firmware
//! tables, frame allocations or page-cache buffers; they must never
//! dereference those addresses themselves, so the raw pointer operations live
//! here behind safe helpers.
//!
//! Every helper validates that the physical base is non-zero, the length is
//! non-zero and fits in 64 bits, and `base + len` does not overflow before
//! touching memory. Callers only pass ranges backed by the named mapping for
//! the lifetime of the access; `slice_identity` and `slice_direct` additionally
//! require read-only firmware or frame memory that stays immutable for the
//! kernel lifetime. Host tests model physical frames as fixed host mappings,
//! so the identity helpers use `phys` directly there just like
//! `IdentityPageMemory`.

use crate::{KernelError, KernelResult};

/// Validate `phys..phys + len` and return the checked length as `u64`.
fn checked_len(phys: u64, len: usize) -> KernelResult<u64> {
    if phys == 0 || len == 0 {
        return Err(KernelError::InvalidArgument);
    }
    let len = u64::try_from(len).map_err(|_| KernelError::InvalidArgument)?;
    phys.checked_add(len).ok_or(KernelError::InvalidArgument)?;
    Ok(len)
}

/// Resolve a validated physical range through the kernel direct map.
#[cfg(all(target_arch = "x86_64", any(target_os = "none", target_os = "uefi")))]
fn direct_address(phys: u64, len: u64) -> KernelResult<u64> {
    let alias = crate::paging::DIRECT_MAP_BASE
        .checked_add(phys)
        .ok_or(KernelError::InvalidArgument)?;
    alias.checked_add(len).ok_or(KernelError::InvalidArgument)?;
    Ok(alias)
}

/// Host builds and tests use their identity mapping for direct-map helpers.
#[cfg(not(all(target_arch = "x86_64", any(target_os = "none", target_os = "uefi"))))]
fn direct_address(phys: u64, _len: u64) -> KernelResult<u64> {
    Ok(phys)
}

/// Copy `out.len()` bytes from identity-mapped physical memory at `phys`.
pub fn read_identity(phys: u64, out: &mut [u8]) -> KernelResult<()> {
    checked_len(phys, out.len())?;
    // SAFETY: `checked_len` rejected a zero address, a zero or oversized
    // length and 64-bit overflow, and callers only pass ranges backed by the
    // kernel identity map. `out` is a distinct caller-owned buffer and `copy`
    // tolerates overlap if a caller ever passes an aliased buffer.
    unsafe {
        core::ptr::copy(phys as *const u8, out.as_mut_ptr(), out.len());
    }
    Ok(())
}

/// Copy `data` into identity-mapped physical memory at `phys`.
pub fn write_identity(phys: u64, data: &[u8]) -> KernelResult<()> {
    checked_len(phys, data.len())?;
    // SAFETY: as in `read_identity`; the validated identity-mapped range is
    // writable kernel memory and `data` is a valid source slice. `copy`
    // tolerates overlap with a caller-owned source buffer.
    unsafe {
        core::ptr::copy(data.as_ptr(), phys as *mut u8, data.len());
    }
    Ok(())
}

/// Zero `len` bytes of identity-mapped physical memory at `phys`.
pub fn zero_identity(phys: u64, len: usize) -> KernelResult<()> {
    checked_len(phys, len)?;
    // SAFETY: as in `write_identity`; the validated physical range is backed
    // by writable identity-mapped kernel memory.
    unsafe {
        core::ptr::write_bytes(phys as *mut u8, 0, len);
    }
    Ok(())
}

/// Borrow a read-only identity-mapped physical range for the kernel lifetime.
///
/// Intended for firmware tables and read-only frame views. Callers must keep
/// the range bounded and immutable for the whole kernel lifetime.
pub fn slice_identity(phys: u64, len: usize) -> KernelResult<&'static [u8]> {
    checked_len(phys, len)?;
    // SAFETY: the validated range is identity-mapped firmware or frame memory
    // that the caller documents as read-only and valid for the kernel
    // lifetime, so a shared static slice cannot alias a live mutation.
    Ok(unsafe { core::slice::from_raw_parts(phys as *const u8, len) })
}

/// Copy `out.len()` bytes from direct-mapped physical memory at `phys`.
pub fn read_direct(phys: u64, out: &mut [u8]) -> KernelResult<()> {
    let len = checked_len(phys, out.len())?;
    let alias = direct_address(phys, len)?;
    // SAFETY: `checked_len` validated the physical range and `direct_address`
    // mapped it through the kernel direct map without overflow. `out` is a
    // distinct caller-owned buffer and `copy` tolerates overlap.
    unsafe {
        core::ptr::copy(alias as *const u8, out.as_mut_ptr(), out.len());
    }
    Ok(())
}

/// Copy `data` into direct-mapped physical memory at `phys`.
pub fn write_direct(phys: u64, data: &[u8]) -> KernelResult<()> {
    let len = checked_len(phys, data.len())?;
    let alias = direct_address(phys, len)?;
    // SAFETY: as in `read_direct`; the validated range is writable through
    // the direct map and `data` is a valid source slice.
    unsafe {
        core::ptr::copy(data.as_ptr(), alias as *mut u8, data.len());
    }
    Ok(())
}

/// Zero `len` bytes of direct-mapped physical memory at `phys`.
pub fn zero_direct(phys: u64, len: usize) -> KernelResult<()> {
    let checked = checked_len(phys, len)?;
    let alias = direct_address(phys, checked)?;
    // SAFETY: as in `write_direct`; the validated direct-mapped range is
    // writable kernel memory.
    unsafe {
        core::ptr::write_bytes(alias as *mut u8, 0, len);
    }
    Ok(())
}

/// Borrow a read-only direct-mapped physical range for the kernel lifetime.
///
/// Intended for firmware tables and read-only frame views. Callers must keep
/// the range bounded and immutable for the whole kernel lifetime.
pub fn slice_direct(phys: u64, len: usize) -> KernelResult<&'static [u8]> {
    let checked = checked_len(phys, len)?;
    let alias = direct_address(phys, checked)?;
    // SAFETY: the validated range is direct-mapped firmware or frame memory
    // that the caller documents as read-only and valid for the kernel
    // lifetime, so a shared static slice cannot alias a live mutation.
    Ok(unsafe { core::slice::from_raw_parts(alias as *const u8, len) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_zero_length_and_overflowing_ranges() {
        let mut buffer = [0u8; 16];
        let base = buffer.as_mut_ptr() as u64;

        assert_eq!(
            read_identity(0, &mut buffer),
            Err(KernelError::InvalidArgument)
        );
        assert_eq!(
            write_identity(0, &buffer),
            Err(KernelError::InvalidArgument)
        );
        assert_eq!(zero_identity(0, 4), Err(KernelError::InvalidArgument));
        assert_eq!(
            slice_identity(0, 4).err(),
            Some(KernelError::InvalidArgument)
        );
        assert_eq!(
            read_identity(base, &mut []),
            Err(KernelError::InvalidArgument)
        );
        assert_eq!(write_identity(base, &[]), Err(KernelError::InvalidArgument));
        assert_eq!(zero_identity(base, 0), Err(KernelError::InvalidArgument));
        assert_eq!(
            slice_identity(base, 0).err(),
            Some(KernelError::InvalidArgument)
        );
        assert_eq!(
            write_identity(u64::MAX - 3, &buffer),
            Err(KernelError::InvalidArgument)
        );
        assert_eq!(
            zero_identity(u64::MAX, 1),
            Err(KernelError::InvalidArgument)
        );
        assert_eq!(
            slice_identity(u64::MAX - 7, 8).err(),
            Some(KernelError::InvalidArgument)
        );

        assert_eq!(
            read_direct(0, &mut buffer),
            Err(KernelError::InvalidArgument)
        );
        assert_eq!(write_direct(0, &buffer), Err(KernelError::InvalidArgument));
        assert_eq!(zero_direct(0, 4), Err(KernelError::InvalidArgument));
        assert_eq!(slice_direct(0, 4).err(), Some(KernelError::InvalidArgument));
        assert_eq!(
            read_direct(base, &mut []),
            Err(KernelError::InvalidArgument)
        );
        assert_eq!(write_direct(base, &[]), Err(KernelError::InvalidArgument));
        assert_eq!(zero_direct(base, 0), Err(KernelError::InvalidArgument));
        assert_eq!(
            slice_direct(base, 0).err(),
            Some(KernelError::InvalidArgument)
        );
        assert_eq!(
            write_direct(u64::MAX - 3, &buffer),
            Err(KernelError::InvalidArgument)
        );
        assert_eq!(zero_direct(u64::MAX, 1), Err(KernelError::InvalidArgument));
        assert_eq!(
            slice_direct(u64::MAX - 7, 8).err(),
            Some(KernelError::InvalidArgument)
        );
    }

    #[test]
    fn identity_and_direct_helpers_copy_zero_and_slice() {
        let mut buffer = [0u8; 32];
        let base = buffer.as_mut_ptr() as u64;

        write_identity(base + 4, b"kavrion").unwrap();
        assert_eq!(&buffer[4..11], b"kavrion");
        let mut copied = [0u8; 7];
        read_identity(base + 4, &mut copied).unwrap();
        assert_eq!(&copied, b"kavrion");
        {
            let view = slice_identity(base + 4, 7).unwrap();
            assert_eq!(view, b"kavrion");
        }
        zero_identity(base + 4, 7).unwrap();
        assert_eq!(&buffer[4..11], &[0u8; 7][..]);

        write_direct(base + 16, b"init").unwrap();
        assert_eq!(&buffer[16..20], b"init");
        let mut direct_copy = [0u8; 4];
        read_direct(base + 16, &mut direct_copy).unwrap();
        assert_eq!(&direct_copy, b"init");
        {
            let view = slice_direct(base + 16, 4).unwrap();
            assert_eq!(view, b"init");
        }
        zero_direct(base + 16, 4).unwrap();
        assert_eq!(&buffer[16..20], &[0u8; 4][..]);
    }
}
