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
    /// An allowlisted service in a place where it is not allowed, for
    /// example a Multiple Service Packet inside another one, or a Forward
    /// Open sent over a connection.
    Misplaced {
        /// Target class, if a logical class segment was present.
        class: Option<u16>,
        /// The service code.
        service: u8,
        /// Where it was found.
        detail: String,
    },
    /// Connected data for a connection that this proxy did not see open.
    UnknownConnection {
        /// The connection id in the connected address item.
        connection_id: u32,
    },
}

impl std::fmt::Display for DenyReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        fn class_text(class: &Option<u16>) -> String {
            match class {
                Some(c) => format!("class 0x{c:02X}"),
                None => "a tag (symbolic path)".to_owned(),
            }
        }
        match self {
            DenyReason::EncapsulationCommand { command } => {
                write!(f, "EtherNet/IP command 0x{command:04X} is not allowed")
            }
            DenyReason::CipService { class, service } => write!(
                f,
                "CIP service 0x{service:02X} on {} is not allowed",
                class_text(class)
            ),
            DenyReason::ForwardOpenTransportClass { class } => write!(
                f,
                "Forward Open for transport class {class} (only class 3, explicit messaging, is allowed)"
            ),
            DenyReason::Unparseable { detail } => {
                write!(f, "request could not be parsed: {detail}")
            }
            DenyReason::Misplaced {
                class,
                service,
                detail,
            } => write!(
                f,
                "CIP service 0x{service:02X} on {} is not allowed {detail}",
                class_text(class)
            ),
            DenyReason::UnknownConnection { connection_id } => write!(
                f,
                "connected data on unknown connection 0x{connection_id:08X}"
            ),
        }
    }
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
        /// SHA-256 of the running executable, if it could be read.
        #[serde(default)]
        exe_sha256: Option<String>,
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
        /// Request cap per second.
        #[serde(default)]
        max_requests_per_s: Option<f64>,
    },
    /// Disconnected from a controller, by the user or after an error.
    Disconnect {
        /// Wall-clock time.
        time: SystemTime,
        /// Controller IP and path.
        controller: String,
        /// Why, for example "closed by user" or the last error.
        reason: String,
    },
    /// Loop discovery ran on a controller.
    Discovery {
        /// Wall-clock time.
        time: SystemTime,
        /// Controller IP and path.
        controller: String,
        /// Number of loops found.
        loops_found: usize,
        /// Notes, such as skipped arrays or unreadable templates.
        notes: Vec<String>,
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
        /// SHA-256 of the file, if it was computed (reports).
        #[serde(default)]
        sha256: Option<String>,
    },
    /// The proxy refused a request.
    ProxyAlarm(ProxyAlarm),
}
