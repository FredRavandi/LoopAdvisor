//! Loop diagnostics (SPEC §9): data quality, mode usage, saturation,
//! oscillation and its source, valve stiction, noise, performance, valve
//! travel, configuration, cascade and interaction, combined into a health
//! score and a ranked list ([`health::diagnose`]). Also the guided step-test
//! helpers ([`step_test`]), the live-trend event markers ([`events`]) and
//! the emulator-versus-recorded-CV check ([`emulator_check`]) and the
//! verify-after-change comparison and KPIs ([`verify`]).
//!
//! Pure maths: no I/O, no threads, no global state.

pub mod basic;
pub mod emulator_check;
pub mod events;
pub mod health;
pub mod input;
pub mod oscillation;
pub mod performance;
pub mod signal;
pub mod step_test;
pub mod verify;

pub use events::{Event, EventDetector, EventKind, EventThresholds, LoopPoint};
pub use health::{HealthReport, LoopHealth, diagnose};
pub use input::{CurrentGains, DiagThresholds, LoopData};
