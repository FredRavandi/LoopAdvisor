//! Error type for `lt-tuning`.

use lt_sim::SimError;
use thiserror::Error;

/// Errors raised by tuning.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum TuningError {
    /// The rule does not apply to this model structure.
    #[error("rule {rule} does not apply to this model: {reason}")]
    NotApplicable {
        /// Rule name.
        rule: &'static str,
        /// Why.
        reason: &'static str,
    },
    /// A parameter is out of range.
    #[error("invalid parameter {name} = {value}: {reason}")]
    InvalidParameter {
        /// Name.
        name: &'static str,
        /// Value.
        value: f64,
        /// Why.
        reason: &'static str,
    },
    /// The conversion depends on facts that are not verified.
    #[error("not verified: {0}")]
    NotVerified(&'static str),
    /// Simulation failed.
    #[error(transparent)]
    Sim(#[from] SimError),
}

pub(crate) fn require(
    ok: bool,
    name: &'static str,
    value: f64,
    reason: &'static str,
) -> Result<(), TuningError> {
    if ok {
        Ok(())
    } else {
        Err(TuningError::InvalidParameter {
            name,
            value,
            reason,
        })
    }
}
