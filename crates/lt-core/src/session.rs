//! The session file format shared by the replay reader (`lt-comms`) and the
//! spool writer (`lt-report`). SPEC §6.4.
//!
//! A session is two files:
//!
//! - `<session>.csv` with columns `t_s` (seconds from session start), `utc`
//!   (ISO 8601), then one `<loop>.<signal>` column per signal. An empty cell
//!   is a gap.
//! - `<session>.meta.json` with [`SessionMeta`].

use crate::config::{ControllerIdentity, LoopConfig, SignalId};
use serde::{Deserialize, Serialize};

/// Name of the time column (seconds from session start).
pub const TIME_COLUMN: &str = "t_s";
/// Name of the wall-clock column (ISO 8601, UTC).
pub const UTC_COLUMN: &str = "utc";

/// Contents of `<session>.meta.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionMeta {
    /// Version of LoopAdvisor that wrote the session.
    pub app_version: String,
    /// Controller identity.
    pub controller: ControllerIdentity,
    /// Poll period in seconds.
    pub poll_period_s: f64,
    /// Loop configuration snapshots.
    pub loops: Vec<LoopConfig>,
}

/// The header row of a session CSV for the given signal columns.
pub fn header(columns: &[SignalId]) -> Vec<String> {
    let mut h = Vec::with_capacity(columns.len() + 2);
    h.push(TIME_COLUMN.to_string());
    h.push(UTC_COLUMN.to_string());
    h.extend(columns.iter().map(|c| c.to_string()));
    h
}

/// The file name of the metadata file that belongs to a session CSV stem.
pub fn meta_file_name(stem: &str) -> String {
    format!("{stem}.meta.json")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{LoopId, SignalKind};

    #[test]
    fn header_lists_time_utc_then_signals() {
        let id = LoopId("FIC1".into());
        let cols = [
            SignalId::new(&id, SignalKind::Pv),
            SignalId::new(&id, SignalKind::Extra("load".into())),
        ];
        assert_eq!(header(&cols), ["t_s", "utc", "FIC1.pv", "FIC1.load"]);
        assert_eq!(meta_file_name("s1"), "s1.meta.json");
    }
}
