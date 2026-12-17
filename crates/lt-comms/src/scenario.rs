//! Simulation scenarios in TOML (SPEC §6.5).
//!
//! One file describes one simulated controller with one or more loops. Every
//! number in the file carries its unit in the key name (`tau_s`, `ti_min`,
//! `noise_sd_pct`) and is converted to a unit newtype here, at the parser.
//! Process gains are in % of PV span per % of CV span.
//!
//! ```toml
//! name = "Flow loop"
//! description = "Fast flow loop under PPID control"
//! period_s = 0.25
//! seed = 1
//!
//! [[loops]]
//! id = "FIC101"
//! instruction = "ppid"          # ppid | pide | pid
//! action = "reverse"            # reverse | direct
//! pv_span = [0.0, 120.0]
//! pv_unit = "m3/h"
//! process = { kind = "fopdt", k = 1.1, tau_s = 3.0, theta_s = 0.75 }
//! gains = { form = "independent", p = 0.4, i_per_min = 8.0, d_min = 0.0 }
//! initial = { sp = 60.0, cv = 45.0 }
//! events = [{ at_s = 30.0, sp = 75.0 }, { at_s = 120.0, mode = "manual" }]
//! ```
//!
//! An event can also change the controller's gains, as an engineer would in
//! Studio 5000: `{ at_s = 900.0, gains = { form = "independent", p = 0.8,
//! i_per_min = 5.0 } }` (same keys and form as the loop's `gains`).
//!
//! Optional per loop: `description`, `cv_span`, `cv_unit`, `options` (CV
//! limits and instruction options), `sp_from` (cascade: this loop's SP is the
//! named loop's CV mapped onto this loop's PV span; the named loop must come
//! earlier in the file), `input_from` (the process input is the named loop's
//! process output in %, instead of this loop's CV), `events`, `disturbances`,
//! `measurement`, `valve` (stiction: `{ stiction_pct = 4.0, slip_jump_pct =
//! 2.0 }`) and `freeze` (PV held, for example `[{ at_s = 100.0, duration_s =
//! 60.0 }]`) and `dv` (a measured disturbance, see below). A disturbance of `kind = "loop"` adds another loop's process
//! output (deviation from its start, %) times `gain` through a first-order
//! lag `lag_s`, for interaction studies. At scenario level, `dropouts` lists
//! periods in which no samples are returned (gaps in the data).
//!
//! A loop can have a measured disturbance that reaches the PV through its own
//! model, for feedforward studies: `dv = { operating_pct = 40.0, process = {
//! kind = "fopdt", k = 0.8, tau_s = 6.0, theta_s = 3.0 }, signal = [{ kind =
//! "step", at_s = 200.0, size_pct = 10.0 }], measurement = { noise_sd_pct =
//! 0.1 } }`. The simulation adds the output of `process` (PV % per DV %) to
//! the PV, and provides the measured DV as the signal `<loop>.dv`, in % of the
//! DV span (operating point plus the signal plus measurement noise).

use crate::source::SourceError;
use lt_core::config::{ControlAction, ControllerSnapshot, InstructionGains, LoopId, LoopKind};
use lt_core::span::EuSpan;
use lt_core::units::{
    Eu, IntegratingGain, Minutes, PerMinute, PerSecond, Percent, PercentPerPercent,
    PercentPerSecond, Seconds,
};
use lt_sim::disturbance::Disturbance;
use lt_sim::measurement::MeasurementConfig;
use lt_sim::process::ProcessModel;
use lt_sim::valve::ValveConfig;
use serde::Deserialize;

/// A scheduled change in a simulated loop.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SimEvent {
    /// The local setpoint changes to `sp` (PV engineering units).
    Setpoint {
        /// Time from the start of the run.
        at: Seconds,
        /// New setpoint.
        sp: Eu,
    },
    /// The loop goes to manual (`true`) or back to automatic (`false`).
    Manual {
        /// Time from the start of the run.
        at: Seconds,
        /// `true` for manual.
        manual: bool,
    },
    /// The manual output changes to `cv` (only acts while in manual).
    Output {
        /// Time from the start of the run.
        at: Seconds,
        /// New output, % of CV span.
        cv: Percent,
    },
    /// The engineer applies new gains (the instruction's own members). The
    /// controller restarts bumplessly from its current output, and the
    /// configuration read afterwards shows the new gains.
    Gains {
        /// Time from the start of the run.
        at: Seconds,
        /// New gains, in the same form as the loop's.
        gains: InstructionGains,
    },
}

impl SimEvent {
    /// When the event happens.
    pub fn at(&self) -> Seconds {
        match *self {
            SimEvent::Setpoint { at, .. }
            | SimEvent::Manual { at, .. }
            | SimEvent::Output { at, .. }
            | SimEvent::Gains { at, .. } => at,
        }
    }
}

/// One simulated loop, validated.
#[derive(Debug, Clone, PartialEq)]
pub struct SimLoopSpec {
    /// Loop tag.
    pub id: LoopId,
    /// Free text shown in the scenario picker.
    pub description: String,
    /// Emulated instruction (PID, PIDE or PPID).
    pub instruction: LoopKind,
    /// Control action.
    pub action: ControlAction,
    /// PV span.
    pub pv_span: EuSpan,
    /// CV span.
    pub cv_span: EuSpan,
    /// PV unit label.
    pub pv_unit: Option<String>,
    /// CV unit label.
    pub cv_unit: Option<String>,
    /// True process model, % of span.
    pub process: ProcessModel,
    /// Instruction gains and options.
    pub controller: ControllerSnapshot,
    /// Initial setpoint (PV engineering units). For a cascade inner loop it
    /// is derived from the outer loop's initial CV.
    pub sp0: Eu,
    /// Initial CV, % of CV span.
    pub cv0: Percent,
    /// Index of the outer loop whose CV is this loop's setpoint.
    pub sp_from: Option<usize>,
    /// Index of the loop whose process output drives this loop's process.
    pub input_from: Option<usize>,
    /// Scheduled changes, sorted by time.
    pub events: Vec<SimEvent>,
    /// Input load disturbances, % of CV span.
    pub disturbances: Vec<Disturbance>,
    /// Measurement model (noise, lag, quantisation), % of PV span.
    pub measurement: MeasurementConfig,
    /// Valve with stiction between the CV and the process, if any.
    pub valve: Option<ValveConfig>,
    /// Disturbances from other loops' process outputs.
    pub couplings: Vec<Coupling>,
    /// Periods in which the measured PV is held (flatline).
    pub freezes: Vec<Window>,
    /// A measured disturbance and its path to the PV, if any.
    pub dv: Option<DvSpec>,
}

/// A measured disturbance (DV) of a simulated loop.
#[derive(Debug, Clone, PartialEq)]
pub struct DvSpec {
    /// Gd: PV (% of PV span) per DV (% of DV span).
    pub process: ProcessModel,
    /// Operating point of the DV, % of the DV span.
    pub operating: Percent,
    /// The DV as a deviation from its operating point, % of DV span.
    pub signal: Vec<Disturbance>,
    /// How the DV is measured (noise, quantisation), % of DV span.
    pub measurement: MeasurementConfig,
}

/// A time window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Window {
    /// Start.
    pub at: Seconds,
    /// Length.
    pub duration: Seconds,
}

impl Window {
    /// Whether `t` falls in the window.
    pub fn contains(&self, t: Seconds) -> bool {
        t.get() >= self.at.get() && t.get() < self.at.get() + self.duration.get()
    }
}

/// Another loop's process output as a load on this loop.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Coupling {
    /// Index of the source loop.
    pub from: usize,
    /// Gain, % of this loop's CV span per % of the source's PV span.
    pub gain: f64,
    /// First-order lag.
    pub lag: Seconds,
}

/// A validated simulation scenario.
#[derive(Debug, Clone, PartialEq)]
pub struct SimScenario {
    /// Short name, also the built-in key.
    pub name: String,
    /// Title shown in the scenario picker.
    pub title: String,
    /// Free text shown in the scenario picker.
    pub description: String,
    /// Controller execution period, the same for every loop.
    pub dt: Seconds,
    /// Base random seed; loop i uses `seed + i`.
    pub seed: u64,
    /// The loops, in evaluation order.
    pub loops: Vec<SimLoopSpec>,
    /// Periods with no samples (gaps).
    pub dropouts: Vec<Window>,
}

/// The built-in scenarios: (name, TOML text).
const BUILT_IN: &[(&str, &str)] = &[
    ("flow-loop", include_str!("../scenarios/flow-loop.toml")),
    (
        "slow-temperature",
        include_str!("../scenarios/slow-temperature.toml"),
    ),
    ("level", include_str!("../scenarios/level.toml")),
    (
        "noisy-pressure",
        include_str!("../scenarios/noisy-pressure.toml"),
    ),
    ("cascade", include_str!("../scenarios/cascade.toml")),
    (
        "external-oscillation",
        include_str!("../scenarios/external-oscillation.toml"),
    ),
    ("ten-loops", include_str!("../scenarios/ten-loops.toml")),
    ("fopdt-basic", include_str!("../scenarios/fopdt-basic.toml")),
    // Diagnostics scenarios (M4): one fault each, plus a clean reference.
    ("clean-flow", include_str!("../scenarios/clean-flow.toml")),
    (
        "sticky-valve",
        include_str!("../scenarios/sticky-valve.toml"),
    ),
    (
        "sticky-valve-level",
        include_str!("../scenarios/sticky-valve-level.toml"),
    ),
    (
        "aggressive-tuning",
        include_str!("../scenarios/aggressive-tuning.toml"),
    ),
    ("saturated", include_str!("../scenarios/saturated.toml")),
    ("bad-data", include_str!("../scenarios/bad-data.toml")),
    ("coarse-pv", include_str!("../scenarios/coarse-pv.toml")),
    (
        "manual-heavy",
        include_str!("../scenarios/manual-heavy.toml"),
    ),
    (
        "noisy-derivative",
        include_str!("../scenarios/noisy-derivative.toml"),
    ),
    (
        "config-faults",
        include_str!("../scenarios/config-faults.toml"),
    ),
    (
        "interacting-loops",
        include_str!("../scenarios/interacting-loops.toml"),
    ),
    (
        "cascade-slow-inner",
        include_str!("../scenarios/cascade-slow-inner.toml"),
    ),
    (
        "external-manual",
        include_str!("../scenarios/external-manual.toml"),
    ),
    ("retune", include_str!("../scenarios/retune.toml")),
    // Feedforward (M6a): a measured disturbance with its own path to the PV.
    (
        "ff-disturbance",
        include_str!("../scenarios/ff-disturbance.toml"),
    ),
];

impl SimScenario {
    /// Names of the built-in scenarios, in picker order.
    pub fn built_in_names() -> Vec<&'static str> {
        BUILT_IN.iter().map(|(n, _)| *n).collect()
    }

    /// Looks up a built-in scenario by name.
    pub fn by_name(name: &str) -> Result<Self, SourceError> {
        let (key, text) = BUILT_IN.iter().find(|(n, _)| *n == name).ok_or_else(|| {
            SourceError::InvalidConfig(format!(
                "unknown scenario '{name}' (available: {})",
                Self::built_in_names().join(", ")
            ))
        })?;
        Self::from_toml(text, &format!("built-in scenario '{key}'"), key)
    }

    /// The M0 scenario: a FOPDT flow-like loop under PPID control.
    pub fn fopdt_basic() -> Result<Self, SourceError> {
        Self::by_name("fopdt-basic")
    }

    /// Parses and validates a scenario. `origin` names the file in error
    /// messages; `name` becomes the scenario's short name.
    pub fn from_toml(text: &str, origin: &str, name: &str) -> Result<Self, SourceError> {
        let file: ScenarioFile = toml::from_str(text).map_err(|e| SourceError::InvalidData {
            path: origin.to_string(),
            detail: e.to_string(),
        })?;
        file.validate(name)
            .map_err(|detail| SourceError::InvalidData {
                path: origin.to_string(),
                detail,
            })
    }
}

// --- File schema -----------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ScenarioFile {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: String,
    period_s: f64,
    #[serde(default)]
    seed: u64,
    #[serde(default)]
    dropouts: Vec<WindowFile>,
    loops: Vec<LoopFile>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
struct WindowFile {
    at_s: f64,
    duration_s: f64,
}

impl WindowFile {
    fn validate(self, what: &str) -> Result<Window, String> {
        Ok(Window {
            at: Seconds::new(non_negative(self.at_s, &format!("{what}.at_s"))?),
            duration: Seconds::new(positive(self.duration_s, &format!("{what}.duration_s"))?),
        })
    }
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
struct ValveFile {
    stiction_pct: f64,
    #[serde(default)]
    slip_jump_pct: f64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LoopFile {
    id: String,
    #[serde(default)]
    description: String,
    instruction: InstructionFile,
    #[serde(default)]
    action: ActionFile,
    pv_span: [f64; 2],
    #[serde(default = "percent_span")]
    cv_span: [f64; 2],
    #[serde(default)]
    pv_unit: Option<String>,
    #[serde(default)]
    cv_unit: Option<String>,
    process: ProcessFile,
    gains: GainsFile,
    #[serde(default)]
    options: OptionsFile,
    initial: InitialFile,
    #[serde(default)]
    sp_from: Option<String>,
    #[serde(default)]
    input_from: Option<String>,
    #[serde(default)]
    events: Vec<EventFile>,
    #[serde(default)]
    disturbances: Vec<DisturbanceFile>,
    #[serde(default)]
    measurement: MeasurementFile,
    #[serde(default)]
    valve: Option<ValveFile>,
    #[serde(default)]
    freeze: Vec<WindowFile>,
    #[serde(default)]
    dv: Option<DvFile>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DvFile {
    process: ProcessFile,
    #[serde(default = "default_dv_operating")]
    operating_pct: f64,
    #[serde(default)]
    signal: Vec<DisturbanceFile>,
    #[serde(default)]
    measurement: MeasurementFile,
}

fn default_dv_operating() -> f64 {
    40.0
}

fn percent_span() -> [f64; 2] {
    [0.0, 100.0]
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum InstructionFile {
    Pid,
    Pide,
    Ppid,
}

#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ActionFile {
    #[default]
    Reverse,
    Direct,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum ProcessFile {
    Fopdt {
        k: f64,
        tau_s: f64,
        theta_s: f64,
    },
    Sopdt {
        k: f64,
        tau1_s: f64,
        tau2_s: f64,
        #[serde(default)]
        tau_lead_s: f64,
        theta_s: f64,
    },
    Ipdt {
        ki_per_s: f64,
        theta_s: f64,
    },
    IpdtLag {
        ki_per_s: f64,
        tau_s: f64,
        theta_s: f64,
    },
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum FormFile {
    Dependent,
    Independent,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GainsFile {
    form: FormFile,
    // PIDE / PPID independent.
    #[serde(default)]
    p: Option<f64>,
    #[serde(default)]
    i_per_min: Option<f64>,
    #[serde(default)]
    d_min: Option<f64>,
    // PID independent.
    #[serde(default)]
    kp: Option<f64>,
    #[serde(default)]
    ki_per_s: Option<f64>,
    #[serde(default)]
    kd_s: Option<f64>,
    // Dependent form (all instructions).
    #[serde(default)]
    kc: Option<f64>,
    #[serde(default)]
    ti_min: Option<f64>,
    #[serde(default)]
    td_min: Option<f64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct OptionsFile {
    #[serde(default)]
    cv_lo_pct: f64,
    #[serde(default = "hundred")]
    cv_hi_pct: f64,
    #[serde(default = "one")]
    p_sp_weight: f64,
    #[serde(default)]
    d_sp_weight: f64,
    #[serde(default)]
    d_smoothing: bool,
    #[serde(default)]
    pv_proportional: bool,
    #[serde(default = "yes")]
    pv_derivative: bool,
    #[serde(default)]
    derivative_of_error: bool,
    #[serde(default)]
    cv_roc_incr_pct_per_s: f64,
    #[serde(default)]
    cv_roc_decr_pct_per_s: f64,
}

impl Default for OptionsFile {
    fn default() -> Self {
        Self {
            cv_lo_pct: 0.0,
            cv_hi_pct: 100.0,
            p_sp_weight: 1.0,
            d_sp_weight: 0.0,
            d_smoothing: false,
            pv_proportional: false,
            pv_derivative: true,
            derivative_of_error: false,
            cv_roc_incr_pct_per_s: 0.0,
            cv_roc_decr_pct_per_s: 0.0,
        }
    }
}

fn hundred() -> f64 {
    100.0
}
fn one() -> f64 {
    1.0
}
fn yes() -> bool {
    true
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct InitialFile {
    #[serde(default)]
    sp: Option<f64>,
    cv: f64,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ModeFile {
    Manual,
    Auto,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EventFile {
    at_s: f64,
    #[serde(default)]
    gains: Option<GainsFile>,
    #[serde(default)]
    sp: Option<f64>,
    #[serde(default)]
    mode: Option<ModeFile>,
    #[serde(default)]
    cv: Option<f64>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum DisturbanceFile {
    Step {
        at_s: f64,
        size_pct: f64,
    },
    Ramp {
        at_s: f64,
        until_s: f64,
        rate_pct_per_s: f64,
    },
    Sine {
        amplitude_pct: f64,
        period_s: f64,
    },
    Loop {
        from: String,
        gain: f64,
        #[serde(default)]
        lag_s: f64,
    },
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct MeasurementFile {
    #[serde(default)]
    noise_sd_pct: f64,
    #[serde(default)]
    noise_tau_s: f64,
    #[serde(default)]
    sensor_lag_s: f64,
    #[serde(default)]
    quantum_pct: f64,
}

impl MeasurementFile {
    fn to_config(&self, what: &str) -> Result<MeasurementConfig, String> {
        Ok(MeasurementConfig {
            noise_sd: Percent::new(non_negative(
                self.noise_sd_pct,
                &format!("{what}.noise_sd_pct"),
            )?),
            noise_tau: Seconds::new(non_negative(
                self.noise_tau_s,
                &format!("{what}.noise_tau_s"),
            )?),
            sensor_lag: Seconds::new(non_negative(
                self.sensor_lag_s,
                &format!("{what}.sensor_lag_s"),
            )?),
            quantum: Percent::new(non_negative(
                self.quantum_pct,
                &format!("{what}.quantum_pct"),
            )?),
            seed: 0,
        })
    }
}

impl DvFile {
    fn validate(&self) -> Result<DvSpec, String> {
        let operating = finite(self.operating_pct, "dv.operating_pct")?;
        if !(0.0..=100.0).contains(&operating) {
            return Err(format!("dv.operating_pct = {operating} must be 0 to 100"));
        }
        let mut signal = Vec::new();
        for (k, d) in self.signal.iter().enumerate() {
            signal.push(match *d {
                DisturbanceFile::Step { at_s, size_pct } => Disturbance::Step {
                    at: Seconds::new(non_negative(at_s, &format!("dv.signal[{k}].at_s"))?),
                    size: Percent::new(finite(size_pct, &format!("dv.signal[{k}].size_pct"))?),
                },
                DisturbanceFile::Ramp {
                    at_s,
                    until_s,
                    rate_pct_per_s,
                } => {
                    if until_s <= at_s {
                        return Err(format!("dv.signal[{k}]: until_s must be after at_s"));
                    }
                    Disturbance::Ramp {
                        at: Seconds::new(non_negative(at_s, &format!("dv.signal[{k}].at_s"))?),
                        until: Seconds::new(until_s),
                        rate: PercentPerSecond::new(finite(
                            rate_pct_per_s,
                            &format!("dv.signal[{k}].rate_pct_per_s"),
                        )?),
                    }
                }
                DisturbanceFile::Sine {
                    amplitude_pct,
                    period_s,
                } => Disturbance::Sine {
                    amplitude: Percent::new(finite(
                        amplitude_pct,
                        &format!("dv.signal[{k}].amplitude_pct"),
                    )?),
                    period: Seconds::new(positive(period_s, &format!("dv.signal[{k}].period_s"))?),
                },
                DisturbanceFile::Loop { .. } => {
                    return Err(format!(
                        "dv.signal[{k}]: a measured DV cannot be of kind loop"
                    ));
                }
            });
        }
        Ok(DvSpec {
            process: self
                .process
                .validate()
                .map_err(|e| format!("dv.process: {e}"))?,
            operating: Percent::new(operating),
            signal,
            measurement: self.measurement.to_config("dv.measurement")?,
        })
    }
}

// --- Validation -----------------------------------------------------------

fn finite(v: f64, what: &str) -> Result<f64, String> {
    if v.is_finite() {
        Ok(v)
    } else {
        Err(format!("{what} must be a finite number"))
    }
}

fn non_negative(v: f64, what: &str) -> Result<f64, String> {
    if v.is_finite() && v >= 0.0 {
        Ok(v)
    } else {
        Err(format!("{what} must be >= 0 (found {v})"))
    }
}

fn positive(v: f64, what: &str) -> Result<f64, String> {
    if v.is_finite() && v > 0.0 {
        Ok(v)
    } else {
        Err(format!("{what} must be > 0 (found {v})"))
    }
}

fn span(v: [f64; 2], what: &str) -> Result<EuSpan, String> {
    EuSpan::new(Eu::new(v[0]), Eu::new(v[1])).map_err(|e| format!("{what}: {e}"))
}

impl ScenarioFile {
    fn validate(self, name: &str) -> Result<SimScenario, String> {
        let dt = positive(self.period_s, "period_s")?;
        if self.loops.is_empty() {
            return Err("a scenario needs at least one [[loops]] entry".into());
        }
        let owned: Vec<String> = self.loops.iter().map(|l| l.id.clone()).collect();
        let ids: Vec<&str> = owned.iter().map(String::as_str).collect();
        for (i, id) in ids.iter().enumerate() {
            if id.is_empty() || id.contains('.') || id.contains(',') {
                return Err(format!(
                    "loop id '{id}' must be non-empty and contain no '.' or ','"
                ));
            }
            if ids[..i].contains(id) {
                return Err(format!("loop id '{id}' appears twice"));
            }
        }
        let mut loops: Vec<SimLoopSpec> = Vec::with_capacity(self.loops.len());
        for (i, lf) in self.loops.into_iter().enumerate() {
            let id = lf.id.clone();
            let spec = lf
                .validate(i, &ids, &loops, dt)
                .map_err(|e| format!("loop '{id}': {e}"))?;
            loops.push(spec);
        }
        let mut dropouts = Vec::new();
        for (k, w) in self.dropouts.iter().enumerate() {
            dropouts.push(w.validate(&format!("dropouts[{k}]"))?);
        }
        Ok(SimScenario {
            dropouts,
            name: self.name.unwrap_or_else(|| name.to_string()),
            title: self.title.unwrap_or_else(|| name.to_string()),
            description: self.description,
            dt: Seconds::new(dt),
            seed: self.seed,
            loops,
        })
    }
}

impl LoopFile {
    fn validate(
        self,
        index: usize,
        ids: &[&str],
        earlier: &[SimLoopSpec],
        dt: f64,
    ) -> Result<SimLoopSpec, String> {
        let pv_span = span(self.pv_span, "pv_span")?;
        let cv_span = span(self.cv_span, "cv_span")?;
        let process = self.process.validate()?;
        let instruction = match self.instruction {
            InstructionFile::Pid => LoopKind::Pid,
            InstructionFile::Pide => LoopKind::Pide,
            InstructionFile::Ppid => LoopKind::Ppid,
        };
        let action = match self.action {
            ActionFile::Reverse => ControlAction::Reverse,
            ActionFile::Direct => ControlAction::Direct,
        };
        // Negative feedback: reverse action for a positive process gain.
        let gain_sign = match process {
            ProcessModel::Fopdt { k, .. } | ProcessModel::Sopdt { k, .. } => k.get(),
            ProcessModel::Ipdt { ki, .. } | ProcessModel::IpdtLag { ki, .. } => ki.get(),
        };
        let needed = if gain_sign < 0.0 {
            ControlAction::Direct
        } else {
            ControlAction::Reverse
        };
        if action != needed {
            return Err(format!(
                "action '{action:?}' gives positive feedback with a process gain of sign {}; use '{needed:?}'",
                if gain_sign < 0.0 { "-" } else { "+" }
            ));
        }
        let gains = self.gains.validate(instruction)?;
        let o = &self.options;
        let cv_lo = finite(o.cv_lo_pct, "options.cv_lo_pct")?;
        let cv_hi = finite(o.cv_hi_pct, "options.cv_hi_pct")?;
        if cv_lo >= cv_hi {
            return Err("options.cv_lo_pct must be below options.cv_hi_pct".into());
        }
        let controller = ControllerSnapshot {
            gains,
            cv_lo: Percent::new(cv_lo),
            cv_hi: Percent::new(cv_hi),
            p_sp_weight: non_negative(o.p_sp_weight, "options.p_sp_weight")?,
            d_sp_weight: non_negative(o.d_sp_weight, "options.d_sp_weight")?,
            d_smoothing: o.d_smoothing,
            pv_proportional: o.pv_proportional,
            pv_derivative: o.pv_derivative,
            derivative_of_error: o.derivative_of_error,
            cv_roc_incr: PercentPerSecond::new(non_negative(
                o.cv_roc_incr_pct_per_s,
                "options.cv_roc_incr_pct_per_s",
            )?),
            cv_roc_decr: PercentPerSecond::new(non_negative(
                o.cv_roc_decr_pct_per_s,
                "options.cv_roc_decr_pct_per_s",
            )?),
        };
        let cv0 = finite(self.initial.cv, "initial.cv")?;
        if !(cv_lo..=cv_hi).contains(&cv0) {
            return Err(format!(
                "initial.cv = {cv0} % is outside the CV limits {cv_lo}–{cv_hi} %"
            ));
        }
        let find = |name: &str, key: &str| -> Result<usize, String> {
            ids.iter()
                .position(|i| *i == name)
                .ok_or_else(|| format!("{key} = '{name}' does not name a loop in this scenario"))
        };
        let sp_from = match &self.sp_from {
            Some(n) => {
                let j = find(n, "sp_from")?;
                if j >= index {
                    return Err(format!(
                        "sp_from = '{n}': the outer loop must be listed before this loop"
                    ));
                }
                Some(j)
            }
            None => None,
        };
        let input_from = match &self.input_from {
            Some(n) => {
                let j = find(n, "input_from")?;
                if j == index {
                    return Err("input_from cannot name the loop itself".into());
                }
                Some(j)
            }
            None => None,
        };
        let sp0 = match (sp_from, self.initial.sp) {
            (Some(j), _) => {
                let outer = &earlier[j];
                pv_span.from_percent(outer.cv0)
            }
            (None, Some(sp)) => Eu::new(finite(sp, "initial.sp")?),
            (None, None) => return Err("initial.sp is required (unless sp_from is set)".into()),
        };
        let controller_form = controller.gains.form();
        let mut events = Vec::new();
        for (k, e) in self.events.iter().enumerate() {
            let at = Seconds::new(non_negative(e.at_s, &format!("events[{k}].at_s"))?);
            let mut any = false;
            if let Some(sp) = e.sp {
                if sp_from.is_some() {
                    return Err(format!(
                        "events[{k}]: a cascade inner loop takes its setpoint from the outer loop"
                    ));
                }
                events.push(SimEvent::Setpoint {
                    at,
                    sp: Eu::new(finite(sp, &format!("events[{k}].sp"))?),
                });
                any = true;
            }
            if let Some(m) = e.mode {
                events.push(SimEvent::Manual {
                    at,
                    manual: matches!(m, ModeFile::Manual),
                });
                any = true;
            }
            if let Some(cv) = e.cv {
                events.push(SimEvent::Output {
                    at,
                    cv: Percent::new(finite(cv, &format!("events[{k}].cv"))?),
                });
                any = true;
            }
            if let Some(g) = &e.gains {
                let gains = g
                    .validate(instruction)
                    .map_err(|m| format!("events[{k}]: {m}"))?;
                if gains.form() != controller_form {
                    return Err(format!(
                        "events[{k}]: the new gains must be in the loop's form ({controller_form:?})"
                    ));
                }
                events.push(SimEvent::Gains { at, gains });
                any = true;
            }
            if !any {
                return Err(format!("events[{k}] needs sp, mode, cv or gains"));
            }
        }
        events.sort_by(|a, b| a.at().get().total_cmp(&b.at().get()));
        let mut disturbances = Vec::new();
        let mut couplings = Vec::new();
        for (k, d) in self.disturbances.iter().enumerate() {
            if let DisturbanceFile::Loop { from, gain, lag_s } = d {
                let j = find(from, &format!("disturbances[{k}].from"))?;
                if j == index {
                    return Err(format!("disturbances[{k}]: a loop cannot disturb itself"));
                }
                couplings.push(Coupling {
                    from: j,
                    gain: finite(*gain, &format!("disturbances[{k}].gain"))?,
                    lag: Seconds::new(non_negative(*lag_s, &format!("disturbances[{k}].lag_s"))?),
                });
                continue;
            }
            disturbances.push(match *d {
                DisturbanceFile::Step { at_s, size_pct } => Disturbance::Step {
                    at: Seconds::new(non_negative(at_s, &format!("disturbances[{k}].at_s"))?),
                    size: Percent::new(finite(size_pct, "size_pct")?),
                },
                DisturbanceFile::Ramp {
                    at_s,
                    until_s,
                    rate_pct_per_s,
                } => {
                    if until_s <= at_s {
                        return Err(format!("disturbances[{k}]: until_s must be after at_s"));
                    }
                    Disturbance::Ramp {
                        at: Seconds::new(non_negative(at_s, "at_s")?),
                        until: Seconds::new(finite(until_s, "until_s")?),
                        rate: PercentPerSecond::new(finite(rate_pct_per_s, "rate_pct_per_s")?),
                    }
                }
                DisturbanceFile::Sine {
                    amplitude_pct,
                    period_s,
                } => Disturbance::Sine {
                    amplitude: Percent::new(finite(amplitude_pct, "amplitude_pct")?),
                    period: Seconds::new(positive(period_s, "period_s")?),
                },
                DisturbanceFile::Loop { .. } => continue,
            });
        }
        let measurement = self.measurement.to_config("measurement")?;
        let dv = self.dv.as_ref().map(DvFile::validate).transpose()?;
        let _ = dt;
        let valve = match self.valve {
            Some(v) => {
                let cfg = ValveConfig {
                    stiction: Percent::new(v.stiction_pct),
                    slip_jump: Percent::new(v.slip_jump_pct),
                };
                cfg.validate().map_err(|e| format!("valve: {e}"))?;
                if input_from.is_some() {
                    return Err("valve cannot be combined with input_from".into());
                }
                Some(cfg)
            }
            None => None,
        };
        let mut freezes = Vec::new();
        for (k, w) in self.freeze.iter().enumerate() {
            freezes.push(w.validate(&format!("freeze[{k}]"))?);
        }
        Ok(SimLoopSpec {
            valve,
            couplings,
            freezes,
            id: LoopId(self.id),
            description: self.description,
            instruction,
            action,
            pv_span,
            cv_span,
            pv_unit: self.pv_unit,
            cv_unit: self.cv_unit.or_else(|| Some("%".into())),
            process,
            controller,
            sp0,
            cv0: Percent::new(cv0),
            sp_from,
            input_from,
            events,
            disturbances,
            measurement,
            dv,
        })
    }
}

impl ProcessFile {
    fn validate(&self) -> Result<ProcessModel, String> {
        let m = match *self {
            ProcessFile::Fopdt { k, tau_s, theta_s } => ProcessModel::Fopdt {
                k: PercentPerPercent::new(finite(k, "process.k")?),
                tau: Seconds::new(tau_s),
                theta: Seconds::new(theta_s),
            },
            ProcessFile::Sopdt {
                k,
                tau1_s,
                tau2_s,
                tau_lead_s,
                theta_s,
            } => ProcessModel::Sopdt {
                k: PercentPerPercent::new(finite(k, "process.k")?),
                tau1: Seconds::new(tau1_s),
                tau2: Seconds::new(tau2_s),
                tau_lead: Seconds::new(tau_lead_s),
                theta: Seconds::new(theta_s),
            },
            ProcessFile::Ipdt { ki_per_s, theta_s } => ProcessModel::Ipdt {
                ki: IntegratingGain::new(finite(ki_per_s, "process.ki_per_s")?),
                theta: Seconds::new(theta_s),
            },
            ProcessFile::IpdtLag {
                ki_per_s,
                tau_s,
                theta_s,
            } => ProcessModel::IpdtLag {
                ki: IntegratingGain::new(finite(ki_per_s, "process.ki_per_s")?),
                tau: Seconds::new(tau_s),
                theta: Seconds::new(theta_s),
            },
        };
        m.validate().map_err(|e| format!("process: {e}"))?;
        let zero_gain = match m {
            ProcessModel::Fopdt { k, .. } | ProcessModel::Sopdt { k, .. } => k.get() == 0.0,
            ProcessModel::Ipdt { ki, .. } | ProcessModel::IpdtLag { ki, .. } => ki.get() == 0.0,
        };
        if zero_gain {
            return Err("process gain must not be zero".into());
        }
        Ok(m)
    }
}

impl GainsFile {
    fn validate(&self, instruction: LoopKind) -> Result<InstructionGains, String> {
        let need = |v: Option<f64>, key: &str| -> Result<f64, String> {
            non_negative(
                v.ok_or_else(|| format!("gains.{key} is required for this instruction and form"))?,
                &format!("gains.{key}"),
            )
        };
        let unused = |vals: &[(Option<f64>, &str)]| -> Result<(), String> {
            match vals.iter().find(|(v, _)| v.is_some()) {
                Some((_, key)) => Err(format!(
                    "gains.{key} does not belong to this instruction and form"
                )),
                None => Ok(()),
            }
        };
        let is_pid = instruction == LoopKind::Pid;
        match (self.form, is_pid) {
            (FormFile::Dependent, _) => {
                unused(&[
                    (self.p, "p"),
                    (self.i_per_min, "i_per_min"),
                    (self.d_min, "d_min"),
                    (self.kp, "kp"),
                    (self.ki_per_s, "ki_per_s"),
                    (self.kd_s, "kd_s"),
                ])?;
                let kc = PercentPerPercent::new(need(self.kc, "kc")?);
                let ti = Minutes::new(need(self.ti_min, "ti_min")?);
                let td = Minutes::new(
                    self.td_min
                        .map_or(Ok(0.0), |v| non_negative(v, "gains.td_min"))?,
                );
                Ok(if is_pid {
                    InstructionGains::PidDependent { kc, ti, td }
                } else {
                    InstructionGains::VelocityDependent { kc, ti, td }
                })
            }
            (FormFile::Independent, false) => {
                unused(&[
                    (self.kp, "kp"),
                    (self.ki_per_s, "ki_per_s"),
                    (self.kd_s, "kd_s"),
                    (self.kc, "kc"),
                    (self.ti_min, "ti_min"),
                    (self.td_min, "td_min"),
                ])?;
                Ok(InstructionGains::VelocityIndependent {
                    p_gain: PercentPerPercent::new(need(self.p, "p")?),
                    i_gain: PerMinute::new(need(self.i_per_min, "i_per_min")?),
                    d_gain: Minutes::new(
                        self.d_min
                            .map_or(Ok(0.0), |v| non_negative(v, "gains.d_min"))?,
                    ),
                })
            }
            (FormFile::Independent, true) => {
                unused(&[
                    (self.p, "p"),
                    (self.i_per_min, "i_per_min"),
                    (self.d_min, "d_min"),
                    (self.kc, "kc"),
                    (self.ti_min, "ti_min"),
                    (self.td_min, "td_min"),
                ])?;
                Ok(InstructionGains::PidIndependent {
                    kp: PercentPerPercent::new(need(self.kp, "kp")?),
                    ki: PerSecond::new(need(self.ki_per_s, "ki_per_s")?),
                    kd: Seconds::new(
                        self.kd_s
                            .map_or(Ok(0.0), |v| non_negative(v, "gains.kd_s"))?,
                    ),
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_built_in_scenario_parses() {
        for name in SimScenario::built_in_names() {
            let sc = SimScenario::by_name(name).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert!(!sc.loops.is_empty(), "{name}");
            assert!(sc.dt.get() > 0.0);
        }
        assert_eq!(SimScenario::by_name("ten-loops").unwrap().loops.len(), 10);
    }

    #[test]
    fn units_land_in_the_right_newtypes() {
        let sc = SimScenario::by_name("slow-temperature").unwrap();
        let l = &sc.loops[0];
        assert_eq!(l.instruction, LoopKind::Pide);
        match l.controller.gains {
            InstructionGains::VelocityDependent { ti, .. } => assert_eq!(ti.get(), 4.0),
            g => panic!("unexpected gains {g:?}"),
        }
        assert!(matches!(l.process, ProcessModel::Sopdt { .. }));
    }

    #[test]
    fn cascade_inner_setpoint_comes_from_outer_cv() {
        let sc = SimScenario::by_name("cascade").unwrap();
        let inner = &sc.loops[1];
        assert_eq!(inner.sp_from, Some(0));
        let outer_cv = sc.loops[0].cv0;
        assert_eq!(inner.sp0, inner.pv_span.from_percent(outer_cv));
        assert_eq!(sc.loops[0].input_from, Some(1));
    }

    fn err(text: &str) -> String {
        SimScenario::from_toml(text, "test.toml", "t")
            .unwrap_err()
            .to_string()
    }

    const GOOD: &str = r#"
period_s = 1.0
[[loops]]
id = "A"
instruction = "ppid"
pv_span = [0.0, 100.0]
process = { kind = "fopdt", k = 1.0, tau_s = 10.0, theta_s = 1.0 }
gains = { form = "dependent", kc = 1.0, ti_min = 0.2 }
initial = { sp = 50.0, cv = 50.0 }
"#;

    #[test]
    fn gains_event_parses_and_must_keep_the_form() {
        let ok = format!(
            "{GOOD}events = [{{ at_s = 100.0, gains = {{ form = \"dependent\", kc = 2.0, ti_min = 0.5 }} }}]\n"
        );
        let sc = SimScenario::from_toml(&ok, "x", "t").unwrap();
        match sc.loops[0].events[0] {
            SimEvent::Gains { at, gains } => {
                assert_eq!(at.get(), 100.0);
                assert!(matches!(gains, InstructionGains::VelocityDependent { .. }));
            }
            ref e => panic!("unexpected event {e:?}"),
        }
        let wrong_form = format!(
            "{GOOD}events = [{{ at_s = 100.0, gains = {{ form = \"independent\", p = 2.0, i_per_min = 4.0, d_min = 0.0 }} }}]\n"
        );
        assert!(err(&wrong_form).contains("form"), "{}", err(&wrong_form));
    }

    #[test]
    fn a_measured_disturbance_is_parsed_and_checked() {
        let dv = r#"
[loops.dv]
operating_pct = 30.0
process = { kind = "fopdt", k = 0.5, tau_s = 4.0, theta_s = 1.0 }
signal = [{ kind = "step", at_s = 10.0, size_pct = 5.0 }]
measurement = { noise_sd_pct = 0.2 }
"#;
        let sc = SimScenario::from_toml(&format!("{GOOD}{dv}"), "x", "t").unwrap();
        let d = sc.loops[0].dv.as_ref().unwrap();
        assert_eq!(d.operating.get(), 30.0);
        assert_eq!(d.signal.len(), 1);
        assert_eq!(d.measurement.noise_sd.get(), 0.2);
        let e = err(&format!("{GOOD}{}", dv.replace("30.0", "130.0")));
        assert!(e.contains("operating_pct"), "{e}");
        let e = err(&format!(
            "{GOOD}{}",
            dv.replace(
                "{ kind = \"step\", at_s = 10.0, size_pct = 5.0 }",
                "{ kind = \"loop\", from = \"A\", gain = 1.0 }"
            )
        ));
        assert!(e.contains("dv.signal[0]"), "{e}");
        let e = err(&format!("{GOOD}{}", dv.replace("k = 0.5", "k = 0.0")));
        assert!(e.contains("dv.process"), "{e}");
        let built_in = SimScenario::by_name("ff-disturbance").unwrap();
        assert!(built_in.loops[0].dv.is_some());
    }

    #[test]
    fn malformed_files_report_file_and_field() {
        assert!(SimScenario::from_toml(GOOD, "x", "t").is_ok());
        let e = err(&GOOD.replace("period_s = 1.0", "period_s = -1.0"));
        assert!(e.contains("test.toml") && e.contains("period_s"), "{e}");
        let e = err(&GOOD.replace("tau_s = 10.0", "tau = 10.0"));
        assert!(e.contains("test.toml") && e.contains("tau"), "{e}");
        let e = err(&GOOD.replace("kc = 1.0, ", "p = 1.0, "));
        assert!(e.contains("gains.p"), "{e}");
        let e = err(&GOOD.replace("k = 1.0", "k = -1.0"));
        assert!(e.contains("positive feedback"), "{e}");
        let e = err(&GOOD.replace("cv = 50.0", "cv = 150.0"));
        assert!(e.contains("initial.cv"), "{e}");
        let e = err(&GOOD.replace(
            "instruction = \"ppid\"",
            "instruction = \"pid\"\nsp_from = \"B\"",
        ));
        assert!(e.contains("sp_from"), "{e}");
    }
}
