//! Tuning rules, robustness analysis and Logix gain conversion.
//!
//! Every rule outputs the ideal (ISA) form of [`ideal::IdealGains`] with Kc
//! in %/% and times in seconds (SPEC §12.1). Conversion to instruction
//! units happens only in [`logix`]. This crate is pure: no I/O, no threads,
//! no global state.

pub mod envelope;
pub mod error;
pub mod feedforward;
pub mod ideal;
pub mod level;
pub mod logix;
pub mod presets;
pub mod robust;
pub mod rules;
pub mod whatif;

pub use error::TuningError;
