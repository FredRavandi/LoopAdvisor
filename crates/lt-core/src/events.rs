//! Alarm and audit event types.
//!
//! These are defined here, before the CIP proxy exists (M3), so that the UI
//! and the report crate can depend on them from the start.

use serde::{Deserialize, Serialize};
use std::time::SystemTime;

/// Why the CIP allowlist proxy refused a request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DenyReason {
    /// Encapsulation command not in the allowlist.
    EncapsulationCommand {
        /// The command code.
        command: u16,
    },
    /// CIP (target, service) pair not in the allowlist.
    CipService {
        /// Target class, if a logical class segment was present.
        class: Option<u16>,
        /// The service code.
        service: u8,
    },
    /// Forward Open for anything other than a class 3 explicit connection.
    ForwardOpenTransportClass {
        /// The transport class requested.
        class: u8,
    },
    /// The frame could not be parsed completely (fail-closed).
    Unparseable {
        /// Short description of where parsing failed.
        detail: String,
    },
}

/// An alarm raised by the CIP proxy. Every alarm closes the session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyAlarm {
    /// When the request was refused.
    pub time: SystemTime,
    /// Controller address and path.
    pub controller: String,
    /// Why it was refused.
    pub reason: DenyReason,
    /// The first bytes of the refused frame, as hex, for diagnosis.
    pub frame_hex_prefix: String,
}

/// An entry in the append-only audit log (JSON Lines).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum AuditEvent {
    /// A session started.
    SessionStart {
        /// Wall-clock time.
        time: SystemTime,
        /// Windows user name.
        user: String,
        /// Application version.
        app_version: String,
    },
    /// A session ended.
    SessionEnd {
        /// Wall-clock time.
        time: SystemTime,
    },
    /// Connected to a controller.
    Connect {
        /// Wall-clock time.
        time: SystemTime,
        /// Controller IP and path.
        controller: String,
        /// Poll period in seconds.
        poll_period_s: f64,
    },
    /// A set of tags started being read.
    TagsRead {
        /// Wall-clock time.
        time: SystemTime,
        /// Tag names.
        tags: Vec<String>,
    },
    /// A file was exported.
    Export {
        /// Wall-clock time.
        time: SystemTime,
        /// Path written.
        path: String,
    },
    /// The proxy refused a request.
    ProxyAlarm(ProxyAlarm),
}
