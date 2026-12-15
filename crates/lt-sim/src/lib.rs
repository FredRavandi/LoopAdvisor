//! Process models, controller emulation and closed-loop simulation.
//!
//! This crate is pure: no I/O, no threads, no global state, and seeded random
//! numbers only. M0 provides a first-order-plus-dead-time process and an
//! ideal PI controller, enough for the simulated data source. The Logix PID,
//! PIDE and PPID emulations follow in M1.

pub mod error;
pub mod fopdt;
pub mod noise;
pub mod pi;

pub use error::SimError;
