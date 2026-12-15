//! Error type for `lt-sim`.

use thiserror::Error;

/// Errors raised when building a model or controller.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum SimError {
    /// A parameter was out of range.
    #[error("invalid parameter {name} = {value}: {reason}")]
    InvalidParameter {
        /// Parameter name.
        name: &'static str,
        /// Value given.
        value: f64,
        /// Why it is invalid.
        reason: &'static str,
    },
    /// The requested combination is not supported by the emulators.
    #[error("not supported: {0}")]
    Unsupported(&'static str),
}

pub(crate) fn require(
    ok: bool,
    name: &'static str,
    value: f64,
    reason: &'static str,
) -> Result<(), SimError> {
    if ok {
        Ok(())
    } else {
        Err(SimError::InvalidParameter {
            name,
            value,
            reason,
        })
    }
}
