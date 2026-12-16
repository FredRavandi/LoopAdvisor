//! The read-only source trait.

use lt_core::config::{
    ConnectionStatus, ControllerIdentity, LoopConfig, LoopId, LoopSummary, Sample, SignalId,
};
use lt_core::units::Seconds;
use thiserror::Error;

/// Errors from a data source.
#[derive(Debug, Error)]
pub enum SourceError {
    /// A replay or simulation has no more data.
    #[error("end of data")]
    EndOfData,
    /// The requested loop does not exist in this source.
    #[error("unknown loop: {0}")]
    UnknownLoop(LoopId),
    /// The requested signal does not exist in this source.
    #[error("unknown signal: {0}")]
    UnknownSignal(SignalId),
    /// The source cannot provide this information.
    #[error("not available from this source: {0}")]
    NotAvailable(&'static str),
    /// A file could not be read.
    #[error("cannot read {path}: {source}")]
    Io {
        /// File path.
        path: String,
        /// Underlying error.
        #[source]
        source: std::io::Error,
    },
    /// A file had invalid content.
    #[error("invalid data in {path}: {detail}")]
    InvalidData {
        /// File path.
        path: String,
        /// What was wrong, with the row or field where possible.
        detail: String,
    },
    /// A configuration or model was invalid.
    #[error("invalid configuration: {0}")]
    InvalidConfig(String),
    /// Communication with the controller failed; the source backs off and
    /// retries.
    #[error("communication: {0}")]
    Comms(String),
    /// The CIP allowlist proxy refused a request and closed the session.
    /// The source stays closed.
    #[error("CIP proxy alarm: {}", .0.reason)]
    ProxyAlarm(Box<lt_core::events::ProxyAlarm>),
}

/// A source of loop data that can only be read.
///
/// No method takes a value to send to a controller, and implementations must
/// not offer any such method elsewhere in their public API.
pub trait ReadOnlySource: Send {
    /// Identity of the controller or source.
    fn identity(&mut self) -> Result<ControllerIdentity, SourceError>;

    /// The loops this source can provide.
    fn list_loops(&mut self) -> Result<Vec<LoopSummary>, SourceError>;

    /// Configuration of one loop (spans, form, action, update period).
    fn read_loop_config(&mut self, id: &LoopId) -> Result<LoopConfig, SourceError>;

    /// Reads one time-aligned sample of the given signals.
    fn read_samples(&mut self, signals: &[SignalId]) -> Result<Sample, SourceError>;

    /// Current connection status.
    fn status(&self) -> ConnectionStatus;

    /// Local statistics of a live source (request rate, round-trip time,
    /// tags that failed). Reading them sends nothing. Other sources return
    /// `None`.
    fn diagnostics(&self) -> Option<lt_core::config::SourceDiagnostics> {
        None
    }

    /// First and last sample time of a recorded source, for a seek bar.
    /// Live and simulated sources have no fixed range and return `None`.
    fn time_range(&self) -> Option<(Seconds, Seconds)> {
        None
    }

    /// Moves the read position of a recorded source so that the next sample
    /// is the first one at or after `t`. This only changes where a local
    /// file is read; it sends nothing anywhere. Sources that cannot seek
    /// return `NotAvailable`.
    fn seek(&mut self, t: Seconds) -> Result<(), SourceError> {
        let _ = t;
        Err(SourceError::NotAvailable("seeking"))
    }
}
