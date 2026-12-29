//! Configurable memory and execution policy hooks.
//!
//! The trusted core owns the page-table mechanism, not the compatibility
//! policy of a particular ABI personality. The active write/execute policy
//! defaults to [`WriteExecutePolicy::Strict`]: supervisor and user mappings
//! never carry write and execute together unless the kernel composition or an
//! ABI adapter explicitly installs [`WriteExecutePolicy::AllowUser`] and
//! enforces finer object-level rules in its own mapping layer.

use core::sync::atomic::{AtomicU8, Ordering};

use crate::error::{KernelError, KernelResult};
use crate::mem::PageFlags;

/// Policy applied to page-table mappings that request write and execute.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteExecutePolicy {
    /// Native strict W^X: write and execute never coexist in one leaf.
    Strict = 0,
    /// Compatibility mode: user leaves may carry write+execute; supervisor
    /// leaves remain strictly W^X.
    AllowUser = 1,
}

impl WriteExecutePolicy {
    const fn from_raw(raw: u8) -> Self {
        match raw {
            1 => Self::AllowUser,
            _ => Self::Strict,
        }
    }
}

/// Library-level default before the kernel composition selects a profile.
///
/// The native default is strict W^X; only a compatibility adapter that owns
/// its own object-level mapping rules may install [`WriteExecutePolicy::AllowUser`].
const DEFAULT_POLICY: WriteExecutePolicy = WriteExecutePolicy::Strict;

static ACTIVE_POLICY: AtomicU8 = AtomicU8::new(DEFAULT_POLICY as u8);

#[cfg(test)]
pub(crate) static POLICY_TEST_LOCK: crate::sync::SpinLock<()> = crate::sync::SpinLock::new(());

/// Install the active write/execute policy for subsequent page-table changes.
///
/// The kernel composition calls this during boot before any user task runs;
/// tests may switch and restore it. Thread-safe and allocation-free.
pub fn set_write_execute_policy(policy: WriteExecutePolicy) {
    ACTIVE_POLICY.store(policy as u8, Ordering::Release);
}

/// Active write/execute policy.
pub fn write_execute_policy() -> WriteExecutePolicy {
    WriteExecutePolicy::from_raw(ACTIVE_POLICY.load(Ordering::Acquire))
}

/// Whether `flags` may be installed under the active policy.
///
/// Non-user mappings never allow W+X. `AllowUser` only relaxes the check for
/// leaves carrying [`PageFlags::USER`]; adapters using it must still enforce
/// their own object-specific restrictions.
pub fn write_execute_allowed(flags: PageFlags) -> bool {
    if !flags.is_wx() {
        return true;
    }
    match write_execute_policy() {
        WriteExecutePolicy::Strict => false,
        WriteExecutePolicy::AllowUser => flags.contains(PageFlags::USER),
    }
}

/// Validate `flags` against the active write/execute policy.
pub fn check_write_execute(flags: PageFlags) -> KernelResult<()> {
    if write_execute_allowed(flags) {
        Ok(())
    } else {
        Err(KernelError::InvalidArgument)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn restore_previous(previous: WriteExecutePolicy) {
        set_write_execute_policy(previous);
    }

    #[test]
    fn library_default_policy_is_strict() {
        let _guard = POLICY_TEST_LOCK.lock();
        assert_eq!(DEFAULT_POLICY, WriteExecutePolicy::Strict);
        assert_eq!(write_execute_policy(), WriteExecutePolicy::Strict);
        let wx = PageFlags::READ
            .union(PageFlags::WRITE)
            .union(PageFlags::EXEC)
            .union(PageFlags::USER);
        assert_eq!(check_write_execute(wx), Err(KernelError::InvalidArgument));
    }

    #[test]
    fn strict_rejects_all_write_execute_mappings() {
        let _guard = POLICY_TEST_LOCK.lock();
        let previous = write_execute_policy();
        set_write_execute_policy(WriteExecutePolicy::Strict);
        let wx = PageFlags::READ
            .union(PageFlags::WRITE)
            .union(PageFlags::EXEC);
        assert!(!write_execute_allowed(wx));
        assert_eq!(
            check_write_execute(wx.union(PageFlags::USER)),
            Err(KernelError::InvalidArgument)
        );
        assert!(write_execute_allowed(
            PageFlags::READ.union(PageFlags::WRITE)
        ));
        assert!(write_execute_allowed(
            PageFlags::READ.union(PageFlags::EXEC)
        ));
        restore_previous(previous);
    }

    #[test]
    fn allow_user_relaxes_only_user_mappings() {
        let _guard = POLICY_TEST_LOCK.lock();
        let previous = write_execute_policy();
        set_write_execute_policy(WriteExecutePolicy::AllowUser);
        let wx = PageFlags::READ
            .union(PageFlags::WRITE)
            .union(PageFlags::EXEC);
        assert!(write_execute_allowed(wx.union(PageFlags::USER)));
        assert_eq!(check_write_execute(wx.union(PageFlags::USER)), Ok(()));
        assert!(!write_execute_allowed(wx));
        assert_eq!(check_write_execute(wx), Err(KernelError::InvalidArgument));
        restore_previous(previous);
    }

    #[test]
    fn policy_roundtrips_through_atomic_state() {
        let _guard = POLICY_TEST_LOCK.lock();
        let previous = write_execute_policy();
        set_write_execute_policy(WriteExecutePolicy::Strict);
        assert_eq!(write_execute_policy(), WriteExecutePolicy::Strict);
        set_write_execute_policy(WriteExecutePolicy::AllowUser);
        assert_eq!(write_execute_policy(), WriteExecutePolicy::AllowUser);
        restore_previous(previous);
    }
}
