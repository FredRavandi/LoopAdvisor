//! Loop diagnostics: oscillation, stiction, saturation, noise and KPIs
//! (M4). From M3: automatic event markers for the live trend ([`events`])
//! and the emulator-versus-recorded-CV check ([`emulator_check`]).

pub mod emulator_check;
pub mod events;

pub use events::{Event, EventDetector, EventKind, EventThresholds, LoopPoint};
