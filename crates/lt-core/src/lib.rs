//! Shared types for LoopAdvisor.
//!
//! This crate is pure: it performs no I/O, starts no threads and holds no
//! global state. Every quantity that crosses a crate boundary and carries a
//! physical unit uses one of the newtypes in [`units`], so that a time in
//! minutes can never be passed where seconds are expected.

pub mod config;
pub mod diag;
pub mod error;
pub mod events;
pub mod ring;
pub mod rng;
pub mod series;
pub mod session;
pub mod span;
pub mod time;
pub mod units;

pub use error::CoreError;
