//! Error type for `lt-ident`.

use lt_sim::SimError;
use thiserror::Error;

/// Errors raised by identification.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum IdentError {
    /// The input data cannot be used.
    #[error("invalid data: {0}")]
    InvalidData(&'static str),
    /// The input never moves, so nothing can be identified.
    #[error("the input (CV) does not move")]
    NoExcitation,
    /// The measured disturbance never moves, so its path cannot be fitted.
    #[error("the disturbance (DV) does not move")]
    NoDisturbance,
    /// The optimiser did not find a usable model.
    #[error("identification did not converge")]
    NoConvergence,
    /// A model could not be simulated.
    #[error(transparent)]
    Sim(#[from] SimError),
}
