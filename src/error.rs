//! Neutral kernel error and result aliases.
//!
//! The semantic error type is defined once in `kavrion-abi` and shared by
//! the trusted core, services and ABI personalities. Linux `errno` mapping
//! lives exclusively in the optional `abi-linux` crate.

pub use kavrion_abi::error::{KvError as KernelError, KvResult as KernelResult};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neutral_errors_have_distinct_status_codes() {
        assert!(KernelError::NoMemory.as_status() < 0);
        assert_eq!(
            KernelError::from_status(KernelError::InvalidArgument.as_status()),
            Some(KernelError::InvalidArgument)
        );
        assert_eq!(
            KernelError::from_status(KernelError::NotFound.as_status()),
            Some(KernelError::NotFound)
        );
    }
}
