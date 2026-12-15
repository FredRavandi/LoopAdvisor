//! Loop configuration model and sample types shared by sources and maths.

use crate::span::EuSpan;
use crate::units::Seconds;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::time::SystemTime;

/// The kind of loop, which decides the tag map and the instruction emulation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoopKind {
    /// Logix PID instruction (ladder or structured text), 1756-RM018.
    Pid,
    /// Logix PIDE instruction (`PID_ENHANCED`), 1756-RM006.
    Pide,
    /// Logix PPID instruction (`P_PID`), PROCES-RM215.
    Ppid,
    /// PlantPAx P_PIDE, supported through the tag map only.
    PPide,
    /// A loop built from arbitrary tags by a user tag map.
    Custom,
    /// A simulated loop from the built-in simulator.
    Simulated,
}

/// How the instruction's gains are interpreted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EquationForm {
    /// Ideal (ISA) form: one controller gain applied to all terms.
    /// Logix calls this "dependent".
    Dependent,
    /// Parallel form: separate P, I and D gains. Logix calls this "independent".
    Independent,
}

/// Control action, defined by the sign of the error the instruction uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlAction {
    /// Reverse acting: E = SP − PV. CV rises when PV falls.
    Reverse,
    /// Direct acting: E = PV − SP. CV rises when PV rises.
    Direct,
}

impl ControlAction {
    /// The error for this action, in the same units as `sp` and `pv`.
    pub fn error(self, sp: f64, pv: f64) -> f64 {
        match self {
            ControlAction::Reverse => sp - pv,
            ControlAction::Direct => pv - sp,
        }
    }

    /// The sign that turns SP − PV into the error: +1 for reverse, −1 for
    /// direct action.
    pub fn sign(self) -> f64 {
        match self {
            ControlAction::Reverse => 1.0,
            ControlAction::Direct => -1.0,
        }
    }
}

/// Loop mode, reduced to what the analysis needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoopMode {
    /// Automatic with a local setpoint.
    Auto,
    /// Cascade or cascade/ratio (remote setpoint).
    Cascade,
    /// Manual (CV set by operator or program).
    Manual,
    /// Override.
    Override,
    /// Hand (CV follows hand feedback).
    Hand,
    /// Not known.
    Unknown,
}

impl LoopMode {
    /// Numeric code used in session CSV files.
    pub fn code(self) -> f64 {
        match self {
            LoopMode::Unknown => 0.0,
            LoopMode::Manual => 1.0,
            LoopMode::Auto => 2.0,
            LoopMode::Cascade => 3.0,
            LoopMode::Override => 4.0,
            LoopMode::Hand => 5.0,
        }
    }

    /// Inverse of [`LoopMode::code`]. Unknown codes map to `Unknown`.
    pub fn from_code(code: f64) -> Self {
        match code.round() as i64 {
            1 => LoopMode::Manual,
            2 => LoopMode::Auto,
            3 => LoopMode::Cascade,
            4 => LoopMode::Override,
            5 => LoopMode::Hand,
            _ => LoopMode::Unknown,
        }
    }
}

/// A loop identifier, usually the controller tag name (for example `FIC101`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct LoopId(pub String);

impl fmt::Display for LoopId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The logical signal within a loop.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignalKind {
    /// Process variable.
    Pv,
    /// Setpoint.
    Sp,
    /// Control variable (output).
    Cv,
    /// Loop mode as a [`LoopMode::code`].
    Mode,
    /// Any other tag or member, by name.
    Extra(String),
}

impl SignalKind {
    /// Column suffix used in session CSV files.
    pub fn suffix(&self) -> &str {
        match self {
            SignalKind::Pv => "pv",
            SignalKind::Sp => "sp",
            SignalKind::Cv => "cv",
            SignalKind::Mode => "mode",
            SignalKind::Extra(name) => name,
        }
    }

    /// Parses a column suffix.
    pub fn from_suffix(s: &str) -> Self {
        match s {
            "pv" => SignalKind::Pv,
            "sp" => SignalKind::Sp,
            "cv" => SignalKind::Cv,
            "mode" => SignalKind::Mode,
            other => SignalKind::Extra(other.to_owned()),
        }
    }
}

/// A signal of a loop, written `<loop>.<signal>` in session files.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SignalId {
    /// The loop.
    pub loop_id: LoopId,
    /// The signal within the loop.
    pub kind: SignalKind,
}

impl SignalId {
    /// Creates a signal id.
    pub fn new(loop_id: &LoopId, kind: SignalKind) -> Self {
        Self {
            loop_id: loop_id.clone(),
            kind,
        }
    }

    /// Parses `<loop>.<signal>`; the split is at the last dot so that loop
    /// names such as `Program:Tank.LIC200` keep their own dots.
    pub fn parse(column: &str) -> Option<Self> {
        let (loop_part, signal) = column.rsplit_once('.')?;
        if loop_part.is_empty() || signal.is_empty() {
            return None;
        }
        Some(Self {
            loop_id: LoopId(loop_part.to_owned()),
            kind: SignalKind::from_suffix(signal),
        })
    }
}

impl fmt::Display for SignalId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.loop_id, self.kind.suffix())
    }
}

/// Where a configuration value came from and whether it can be trusted for a
/// recommendation (see `docs/VERIFY.md`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Provenance {
    /// `true` only if every Logix fact behind the value is `verified`.
    pub verified: bool,
    /// Human-readable source, for example "PPID-05, RM215 P_PID structure".
    pub source: String,
}

/// Configuration of one loop as read from the controller or a session file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoopConfig {
    /// Loop identifier.
    pub id: LoopId,
    /// Instruction kind.
    pub kind: LoopKind,
    /// PV span in engineering units.
    pub pv_span: EuSpan,
    /// CV span in engineering units.
    pub cv_span: EuSpan,
    /// Equation form.
    pub form: EquationForm,
    /// Control action.
    pub action: ControlAction,
    /// Instruction execution period.
    pub update_period: Seconds,
    /// Engineering-unit label for PV, if known.
    #[serde(default)]
    pub pv_unit: Option<String>,
    /// Engineering-unit label for CV, if known.
    #[serde(default)]
    pub cv_unit: Option<String>,
    /// Provenance of the configuration.
    pub provenance: Provenance,
}

/// Summary of a loop for the loop browser.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoopSummary {
    /// Loop identifier.
    pub id: LoopId,
    /// Instruction kind.
    pub kind: LoopKind,
}

/// Controller identity (name, catalogue number, firmware).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControllerIdentity {
    /// Controller or source name.
    pub name: String,
    /// Catalogue number, for example `1756-L85EP`.
    pub catalog: String,
    /// Firmware revision, for example `37.011`.
    pub firmware: String,
}

/// One time-aligned read of several signals.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    /// Time since session start, from a monotonic clock. For live reads this
    /// is the midpoint between request and response (SPEC §6.7).
    pub t: Seconds,
    /// Wall-clock time of the sample.
    pub utc: SystemTime,
    /// Round-trip time of the read, if the source measures one.
    pub rtt: Option<Seconds>,
    /// The values, in the order requested.
    pub values: Vec<(SignalId, f64)>,
}

impl Sample {
    /// The value of a signal, if present in this sample.
    pub fn get(&self, id: &SignalId) -> Option<f64> {
        self.values.iter().find(|(s, _)| s == id).map(|(_, v)| *v)
    }
}

/// Connection state of a source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionStatus {
    /// Connected and reading.
    Connected,
    /// Not connected.
    Disconnected,
    /// A replay or simulation has no more data.
    Finished,
    /// Backing off after errors.
    Backoff {
        /// Number of consecutive failures.
        failures: u32,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signal_id_round_trip() {
        let id = SignalId::parse("Program:Tank.LIC200.pv").unwrap();
        assert_eq!(id.loop_id, LoopId("Program:Tank.LIC200".into()));
        assert_eq!(id.kind, SignalKind::Pv);
        assert_eq!(id.to_string(), "Program:Tank.LIC200.pv");
        assert!(SignalId::parse("nodot").is_none());
        assert!(SignalId::parse(".pv").is_none());
    }

    #[test]
    fn mode_codes_round_trip() {
        for m in [
            LoopMode::Unknown,
            LoopMode::Manual,
            LoopMode::Auto,
            LoopMode::Cascade,
            LoopMode::Override,
            LoopMode::Hand,
        ] {
            assert_eq!(LoopMode::from_code(m.code()), m);
        }
    }

    #[test]
    fn action_sets_error_sign() {
        assert_eq!(ControlAction::Reverse.error(10.0, 4.0), 6.0);
        assert_eq!(ControlAction::Direct.error(10.0, 4.0), -6.0);
    }
}
