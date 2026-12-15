//! Error type for `lt-core`.

use thiserror::Error;

/// Errors raised by the shared types.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum CoreError {
    /// A span was created with `hi <= lo` or a non-finite bound.
    #[error("invalid span: lo = {lo}, hi = {hi} (need finite values with hi > lo)")]
    InvalidSpan {
        /// Lower bound that was given.
        lo: f64,
        /// Upper bound that was given.
        hi: f64,
    },
    /// A sample period was zero, negative or not finite.
    #[error("invalid sample period: {0} s (must be finite and > 0)")]
    InvalidPeriod(f64),
    /// A series operation needed at least one sample and got none.
    #[error("series is empty")]
    EmptySeries,
    /// Sample times were not strictly increasing.
    #[error("sample times must be strictly increasing (problem at index {index})")]
    NonMonotonicTime {
        /// Index of the first offending sample.
        index: usize,
    },
    /// A ring buffer was created with zero capacity.
    #[error("ring buffer capacity must be at least 1")]
    ZeroCapacity,
}
