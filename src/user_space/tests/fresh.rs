//! Host tests for `fresh_user_space` (execve address-space replacement).

use super::support::*;
use crate::arch::x86_64::syscall::USER_BASE;
use crate::error::KernelError;
use crate::mem::{Frame, PhysAddr, VirtAddr};
use crate::paging::{ENTRY_COUNT, PageTableBuilder};
use crate::user_space::{HIGH_PDPT_SLOT, USER_HIGH_BASE, UserAccess};
use alloc::collections::BTreeSet;

#[test]
fn fresh_space_keeps_kernel_leaves_and_drops_all_parent_user_pages() {
    let store = Mock::new(0x100);
    let fixture = build_parent(&store);
    let (tables_before, data_before) = store.snapshot();
    let parent_set = store.allocated_set();

    let fresh = fresh_root(&store, fixture.root).unwrap();
    assert_ne!(fresh, fixture.root);
    for index in 1..ENTRY_COUNT {
        assert_eq!(store.entry(fresh, index), store.entry(fixture.root, index));
    }

    assert!(!leaf(&store, fresh, USER_BASE).is_present());
    assert!(!leaf(&store, fresh, USER_BASE + LOW_PT_BYTES).is_present());
    let fresh_identity = path(&store, fresh, IDENTITY_VA);
    let parent_identity = path(&store, fixture.root, IDENTITY_VA);
    assert_eq!(fresh_identity[3], parent_identity[3]);
    assert_eq!(Frame(fresh_identity[3].address()), fixture.identity);
    let fresh_supervisor = leaf(&store, fresh, USER_BASE + PAGE_BYTES);
    let parent_supervisor = leaf(&store, fixture.root, USER_BASE + PAGE_BYTES);
    assert_eq!(fresh_supervisor, parent_supervisor);
    assert_eq!(Frame(fresh_supervisor.address()), fixture.low_supervisor);

    let fresh_pdpt = Frame(store.entry(fresh, 0).address());
    assert!(!store.entry(fresh_pdpt, HIGH_PDPT_SLOT).is_present());
    assert_snapshot_unchanged(&store, &tables_before, &data_before);

    let fresh_set: BTreeSet<u64> = store
        .allocated_set()
        .difference(&parent_set)
        .copied()
        .collect();
    assert_eq!(fresh_set.len(), 5);
    assert!(!fresh_set.contains(&fixture.low_rw.number()));
    assert!(!fresh_set.contains(&fixture.low_rx.number()));
    assert!(!fresh_set.contains(&fixture.high_a.number()));
    assert!(!fresh_set.contains(&fixture.high_b.number()));

    destroy_root(&store, fresh).unwrap();
    assert_eq!(store.allocated_set(), parent_set);
    assert_snapshot_unchanged(&store, &tables_before, &data_before);
    assert_valid(
        &store,
        fixture.root,
        USER_BASE,
        PAGE_BYTES,
        UserAccess::Write,
    );
}

#[test]
fn fresh_space_rolls_back_every_allocation_on_failure() {
    let store = Mock::new(0x100);
    let fixture = build_parent(&store);
    let parent_set = store.allocated_set();
    let (tables_before, data_before) = store.snapshot();

    // Root, PDPT, low PD and one PT for each present low-window PD entry
    // (indices 2 and 3 in the fixture) allocate five frames.
    for allowed in 0..5 {
        let before = store.freed_frames().len();
        store.set_fail_after(Some(allowed));
        assert_eq!(fresh_root(&store, fixture.root), Err(KernelError::NoMemory));
        assert_eq!(store.allocated_set(), parent_set);
        assert_eq!(store.freed_frames().len() - before, allowed);
        assert_snapshot_unchanged(&store, &tables_before, &data_before);
        store.set_fail_after(None);
    }

    store.set_fail_after(Some(5));
    let fresh = fresh_root(&store, fixture.root).unwrap();
    store.set_fail_after(None);
    assert_eq!(store.allocated_set().len(), parent_set.len() + 5);
    destroy_root(&store, fresh).unwrap();
    assert_eq!(store.allocated_set(), parent_set);
}

#[test]
fn fresh_space_rejects_missing_roots_and_huge_low_pages() {
    let store = Mock::new(0x100);
    let empty = PageTableBuilder::new(store.clone(), store.clone())
        .unwrap()
        .root();
    assert_eq!(fresh_root(&store, empty), Err(KernelError::NotFound));
    assert_eq!(
        fresh_root(&store, Frame(PhysAddr::new(0x1234))),
        Err(KernelError::InvalidArgument)
    );

    let mut builder = PageTableBuilder::new(store.clone(), store.clone()).unwrap();
    builder
        .map_huge(
            VirtAddr::new(USER_BASE),
            PhysAddr::new(0x20_0000),
            USER_READ,
        )
        .unwrap();
    let root = builder.root();
    let allocated = store.allocated_set();
    let freed_before = store.freed_frames().len();
    assert_eq!(fresh_root(&store, root), Err(KernelError::NotSupported));
    assert_eq!(store.allocated_set(), allocated);
    assert_eq!(store.freed_frames().len() - freed_before, 3);
}

#[test]
fn fresh_space_accepts_loaded_user_pages_and_destroys_cleanly() {
    let store = Mock::new(0x100);
    let fixture = build_parent(&store);
    let parent_set = store.allocated_set();
    let fresh = fresh_root(&store, fixture.root).unwrap();
    let low_data = store.alloc_data(0x80);
    let high_data = store.alloc_data(0x90);
    {
        let mut builder = PageTableBuilder::with_root(store.clone(), store.clone(), fresh).unwrap();
        builder
            .map(VirtAddr::new(USER_BASE), low_data.start(), USER_EXEC)
            .unwrap();
        builder
            .map(
                VirtAddr::new(USER_HIGH_BASE + PAGE_BYTES),
                high_data.start(),
                USER_WRITE,
            )
            .unwrap();
    }
    assert_eq!(Frame(leaf(&store, fresh, USER_BASE).address()), low_data);
    assert_eq!(
        Frame(leaf(&store, fresh, USER_HIGH_BASE + PAGE_BYTES).address()),
        high_data
    );
    assert_eq!(
        Frame(leaf(&store, fixture.root, USER_BASE).address()),
        fixture.low_rw
    );
    destroy_root(&store, fresh).unwrap();
    assert_eq!(store.allocated_set(), parent_set);
}
