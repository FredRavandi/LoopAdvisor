//! Loop configuration model and sample types shared by sources and maths.

use crate::span::EuSpan;
use crate::units::{
    Minutes, PerMinute, PerSecond, Percent, PercentPerPercent, PercentPerSecond, Seconds,
};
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

/// Gains as stored in the instruction, in the instruction's own units.
///
/// The member names and units are those recorded in `docs/VERIFY.md`
/// (PIDE: 1756-RM006; PPID: PROCES-RM215; PID: 1756-RM018). Conversion to
/// and from the ideal form lives in `lt-tuning::logix`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "form", rename_all = "snake_case")]
pub enum InstructionGains {
    /// PIDE or PPID, independent form (`PGain`, `IGain` 1/min, `DGain` min).
    VelocityIndependent {
        /// Proportional gain, unitless.
        p_gain: PercentPerPercent,
        /// Integral gain, 1/min.
        i_gain: PerMinute,
        /// Derivative gain, min.
        d_gain: Minutes,
    },
    /// PIDE or PPID, dependent form (`PGain` = Kc, `IGain` = Ti min,
    /// `DGain` = Td min).
    VelocityDependent {
        /// Controller gain Kc, unitless.
        kc: PercentPerPercent,
        /// Reset time Ti, min per repeat (0 disables the integral, assumed).
        ti: Minutes,
        /// Rate time Td, min.
        td: Minutes,
    },
    /// PID instruction, independent form (`.KP`, `.KI` 1/s, `.KD` s).
    PidIndependent {
        /// `.KP`, unitless.
        kp: PercentPerPercent,
        /// `.KI`, 1/s.
        ki: PerSecond,
        /// `.KD`, s.
        kd: Seconds,
    },
    /// PID instruction, dependent form (`.KP` = Kc, `.KI` = Ti min,
    /// `.KD` = Td min).
    PidDependent {
        /// `.KP` = Kc, unitless.
        kc: PercentPerPercent,
        /// `.KI` = Ti, min per repeat.
        ti: Minutes,
        /// `.KD` = Td, min.
        td: Minutes,
    },
}

impl InstructionGains {
    /// The equation form these gains use.
    pub fn form(&self) -> EquationForm {
        match self {
            InstructionGains::VelocityIndependent { .. }
            | InstructionGains::PidIndependent { .. } => EquationForm::Independent,
            InstructionGains::VelocityDependent { .. } | InstructionGains::PidDependent { .. } => {
                EquationForm::Dependent
            }
        }
    }

    /// `true` for the PID instruction's gains, `false` for PIDE/PPID.
    pub fn is_pid_instruction(&self) -> bool {
        matches!(
            self,
            InstructionGains::PidIndependent { .. } | InstructionGains::PidDependent { .. }
        )
    }
}

fn default_cv_hi() -> Percent {
    Percent::new(100.0)
}

fn default_one() -> f64 {
    1.0
}

fn default_true() -> bool {
    true
}

/// A snapshot of the controller's tuning-relevant configuration, in % of
/// span, so that the current tuning can be shown and simulated. Fields that
/// do not apply to an instruction are ignored by its emulator.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ControllerSnapshot {
    /// Current gains.
    pub gains: InstructionGains,
    /// CV low limit, % of CV span.
    #[serde(default)]
    pub cv_lo: Percent,
    /// CV high limit, % of CV span.
    #[serde(default = "default_cv_hi")]
    pub cv_hi: Percent,
    /// PPID `Cfg_PSPWeight` (b). Default 1.
    #[serde(default = "default_one")]
    pub p_sp_weight: f64,
    /// PPID `Cfg_DSPWeight` (c). Default 0.
    #[serde(default)]
    pub d_sp_weight: f64,
    /// PPID `Cfg_UseDSmoothing`. Default false.
    #[serde(default)]
    pub d_smoothing: bool,
    /// PIDE `PVEProportional`. Default false.
    #[serde(default)]
    pub pv_proportional: bool,
    /// PIDE `PVEDerivative`. Default true.
    #[serde(default = "default_true")]
    pub pv_derivative: bool,
    /// PID `.CTL` DOE (derivative of error). Default false.
    #[serde(default)]
    pub derivative_of_error: bool,
    /// CV rate-of-change limit when increasing, % per second. 0 = none.
    #[serde(default)]
    pub cv_roc_incr: PercentPerSecond,
    /// CV rate-of-change limit when decreasing, % per second. 0 = none.
    #[serde(default)]
    pub cv_roc_decr: PercentPerSecond,
}

impl ControllerSnapshot {
    /// A snapshot with the given gains and instruction defaults elsewhere.
    pub fn new(gains: InstructionGains) -> Self {
        Self {
            gains,
            cv_lo: Percent::new(0.0),
            cv_hi: default_cv_hi(),
            p_sp_weight: 1.0,
            d_sp_weight: 0.0,
            d_smoothing: false,
            pv_proportional: false,
            pv_derivative: true,
            derivative_of_error: false,
            cv_roc_incr: PercentPerSecond::new(0.0),
            cv_roc_decr: PercentPerSecond::new(0.0),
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
    /// Current tuning and instruction options, if known. Session files
    /// written before M2 have none.
    #[serde(default)]
    pub controller: Option<ControllerSnapshot>,
    /// Links to other loops (cascade, feedforward). Empty if none are known.
    #[serde(default)]
    pub links: Vec<LoopLink>,
    /// Period of the task that runs the instruction, if the engineer gave it.
    /// It is not read from the controller (the Task object is not on the CIP
    /// allowlist).
    #[serde(default)]
    pub task_period: Option<Seconds>,
}

/// How this loop is linked to another loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkKind {
    /// The other loop is this loop's cascade outer (primary) loop: its CV
    /// sets this loop's setpoint.
    CascadeOuter,
    /// The other loop's PV (or a measured disturbance it reads) feeds
    /// forward into this loop's CV.
    FeedforwardFrom,
}

/// A link from this loop to another loop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoopLink {
    /// Kind of link.
    pub kind: LinkKind,
    /// The other loop.
    #[serde(rename = "loop")]
    pub other: LoopId,
}

impl LoopLink {
    /// This loop's setpoint comes from `outer`'s CV.
    pub fn cascade_outer(outer: LoopId) -> Self {
        Self {
            kind: LinkKind::CascadeOuter,
            other: outer,
        }
    }
}

impl LoopConfig {
    /// The cascade outer loop, if this loop is a cascade inner loop.
    pub fn cascade_outer(&self) -> Option<&LoopId> {
        self.links
            .iter()
            .find(|l| l.kind == LinkKind::CascadeOuter)
            .map(|l| &l.other)
    }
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

/// Local statistics of a live source, for the status bar. Reading them
/// sends nothing anywhere.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SourceDiagnostics {
    /// CIP requests per second over the last few seconds.
    pub requests_per_s: f64,
    /// The configured request-rate cap.
    pub request_cap_per_s: f64,
    /// Requests forwarded by the proxy since the start.
    pub requests_allowed: u64,
    /// Requests denied by the proxy since the start.
    pub requests_denied: u64,
    /// Last read round-trip time, seconds.
    pub rtt_s: Option<f64>,
    /// Time requests were held back by the rate cap, seconds.
    pub throttled_s: f64,
    /// Tags that failed to read, with the reason.
    pub bad_tags: Vec<(String, String)>,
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
    /// The CIP allowlist proxy refused a request and closed the session.
    /// The source stays closed; the user must acknowledge and reconnect.
    Alarm(crate::events::ProxyAlarm),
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
