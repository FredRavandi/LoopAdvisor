//! Process model identification (FOPDT, SOPDT, IPDT, IPDT with lag).
//!
//! The main entry points are [`fit::fit_model`] for one model structure and
//! [`fit::identify`] for model selection. [`graphical`] holds the classic
//! hand methods, used as cross-checks. This crate is pure: no I/O, no
//! threads, no global state.

pub mod closed_loop;
pub mod disturbance;
pub mod error;
pub mod fit;
pub mod graphical;
pub mod lm;
pub mod nm;
pub mod stats;
pub mod steady;

pub use error::IdentError;
