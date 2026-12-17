//! Process models, controller emulation and closed-loop simulation.
//!
//! This crate is pure: no I/O, no threads, no global state, and seeded random
//! numbers only. Signals are in % of span throughout.

pub mod closed_loop;
pub mod complex;
pub mod controller;
pub mod disturbance;
pub mod error;
pub mod feedforward;
pub mod fopdt;
pub mod linalg;
pub mod logix;
pub mod measurement;
pub mod metrics;
pub mod noise;
pub mod pi;
pub mod process;
pub mod valve;

pub use error::SimError;
