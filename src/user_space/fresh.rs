//! Fresh empty user address space for `execve` image replacement.

use super::*;

/// Create a fresh empty user address space sharing the kernel mappings of
/// `parent_root`.
///
/// This is the `execve` address-space replacement: the new root keeps every
/// kernel PML4 entry and the low supervisor identity leaves (shared by
/// address) but contains no private or shared user pages from the parent. The
/// low-window page tables are rebuilt with only the supervisor leaves, and the
/// high user region starts empty. The parent is never modified. If any
/// allocation fails, every frame allocated by this call is released through
/// [`FrameSource::free_frame`] before returning.
pub fn fresh_user_space<M, F>(
    memory: &mut M,
    frames: &mut F,
    parent_root: Frame,
) -> KernelResult<Frame>
where
    M: PageTableMemory,
    F: FrameSource,
{
    check_frame(parent_root)?;
    let mut owned: Vec<Frame> = Vec::new();
    match build_fresh_space(memory, frames, parent_root, &mut owned) {
        Ok(root) => Ok(root),
        Err(error) => {
            for frame in owned.iter().rev() {
                frames.free_frame(*frame);
            }
            Err(error)
        }
    }
}

fn build_fresh_space<M, F>(
    memory: &mut M,
    frames: &mut F,
    parent_root: Frame,
    owned: &mut Vec<Frame>,
) -> KernelResult<Frame>
where
    M: PageTableMemory,
    F: FrameSource,
{
    let parent_pml4 = memory.table(parent_root).entries[PML4_SLOT];
    if !parent_pml4.is_present() {
        return Err(KernelError::NotFound);
    }
    if parent_pml4.is_huge() {
        return Err(KernelError::NotSupported);
    }
    let parent_pdpt = Frame(parent_pml4.address());
    check_frame(parent_pdpt)?;
    let parent_low = memory.table(parent_pdpt).entries[LOW_PDPT_SLOT];
    if !parent_low.is_present() {
        return Err(KernelError::NotFound);
    }
    if parent_low.is_huge() {
        return Err(KernelError::NotSupported);
    }
    let parent_low_pd = Frame(parent_low.address());
    check_frame(parent_low_pd)?;

    let new_root = alloc_tracked(frames, owned)?;
    copy_table(memory, parent_root, new_root);
    let new_pdpt = alloc_tracked(frames, owned)?;
    copy_table(memory, parent_pdpt, new_pdpt);
    let new_low_pd = alloc_tracked(frames, owned)?;
    zero_table(memory, new_low_pd);

    // Low PD entries outside the user window are kernel-only; share them.
    for index in 0..512usize {
        if !(LOW_FIRST_PD..=LOW_LAST_PD).contains(&index) {
            memory.table_mut(new_low_pd).entries[index] =
                memory.table(parent_low_pd).entries[index];
        }
    }

    for index in LOW_FIRST_PD..=LOW_LAST_PD {
        let pd_entry = memory.table(parent_low_pd).entries[index];
        if !pd_entry.is_present() {
            continue;
        }
        if pd_entry.is_huge() {
            return Err(KernelError::NotSupported);
        }
        let parent_pt = Frame(pd_entry.address());
        check_frame(parent_pt)?;
        let new_pt = alloc_tracked(frames, owned)?;
        zero_table(memory, new_pt);
        for slot in 0..512usize {
            let leaf = memory.table(parent_pt).entries[slot];
            if leaf.is_present() && !leaf.is_user() && !leaf.is_shared() {
                memory.table_mut(new_pt).entries[slot] = leaf;
            }
        }
        memory.table_mut(new_low_pd).entries[index] = repoint(pd_entry, new_pt);
    }

    for slot in HIGH_FIRST_PDPT..=HIGH_LAST_PDPT {
        memory.table_mut(new_pdpt).entries[slot] = PageTableEntry::new();
    }
    memory.table_mut(new_pdpt).entries[LOW_PDPT_SLOT] = repoint(parent_low, new_low_pd);
    memory.table_mut(new_root).entries[PML4_SLOT] = repoint(parent_pml4, new_pdpt);
    Ok(new_root)
}

fn zero_table<M: PageTableMemory>(memory: &mut M, frame: Frame) {
    memory.table_mut(frame).entries.fill(PageTableEntry::new());
}
