//! Analysis workers: model identification, tuning and loop-health
//! diagnostics run off the UI thread.
//!
//! Three threads, one for identification (seconds), one for tuning
//! (milliseconds) and one for diagnostics (about a second), so a long job
//! never delays a tuning update. Each thread
//! keeps only the newest job when several are queued; the UI tags every job
//! with an id and ignores results whose id is no longer current, so there
//! is no need to cancel a running fit (decision D-022).

use crate::worker::Wake;
use crossbeam_channel::{Receiver, Sender, unbounded};
use lt_core::config::{
    ControlAction, ControllerSnapshot, EquationForm, InstructionGains, LoopConfig, LoopKind,
    LoopMode,
};
use lt_core::series::{Signal, resample_linear};
use lt_core::units::{Percent, Seconds};
use lt_ident::closed_loop::{ClosedLoopData, fit_closed_loop};
use lt_ident::fit::{FitOptions, IdentData, IdentWarning, ModelFit, ModelKind, identify};
use lt_sim::SimError;
use lt_sim::closed_loop::Scenario;
use lt_sim::controller::{Controller, IdealGains, IdealPid, IdealPidConfig};
use lt_sim::logix::snapshot::{emulator, pid_gains, velocity_gains};
use lt_sim::process::ProcessModel;
use lt_tuning::envelope::{Envelope, ModelErrors, envelope};
use lt_tuning::logix::{self, ConversionStatus, Form, Instruction};
use lt_tuning::presets::{self, Proposal, ProposalWarning};
use lt_tuning::robust::{self, LoopSpec, Robustness};
use lt_tuning::rules::{Rule, required_action};
use lt_tuning::whatif::{WhatIf, WhatIfSpec, what_if};
use std::panic::AssertUnwindSafe;
use std::time::{Duration, Instant};

/// Largest number of samples given to the identifier. Longer windows are
/// block-averaged (decision D-022: identification time grows with the
/// record length, about 1.4 s for 5 000 samples in a release build).
pub const IDENT_CAP: usize = 4000;

/// Which data relation to fit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    /// Closed loop if the loop was in automatic with a known controller,
    /// otherwise open loop.
    Auto,
    /// Fit PV to CV directly (bump test in manual).
    OpenLoop,
    /// Fit PV and CV to the recorded SP with the controller emulated.
    ClosedLoop,
}

/// Which model structure to fit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Structure {
    /// All four structures, selected by BIC.
    Auto,
    /// One structure.
    Kind(ModelKind),
}

/// Model structures in order of complexity (BIC selection keeps the
/// simpler one unless a later one is clearly better).
pub const KINDS: [ModelKind; 4] = [
    ModelKind::Ipdt,
    ModelKind::Fopdt,
    ModelKind::IpdtLag,
    ModelKind::Sopdt,
];

/// Short name of a structure.
pub fn kind_name(k: ModelKind) -> &'static str {
    match k {
        ModelKind::Fopdt => "FOPDT",
        ModelKind::Sopdt => "SOPDT",
        ModelKind::Ipdt => "IPDT",
        ModelKind::IpdtLag => "IPDT + lag",
    }
}

/// An identification request. Signals are in % of span.
#[derive(Debug, Clone)]
pub struct IdentJob {
    /// Job id.
    pub id: u64,
    /// Its configuration.
    pub config: LoopConfig,
    /// Source times, seconds.
    pub t: Vec<f64>,
    /// Setpoint, % of PV span.
    pub sp: Vec<f64>,
    /// PV, % of PV span.
    pub pv: Vec<f64>,
    /// CV, % of CV span.
    pub cv: Vec<f64>,
    /// Mode codes, if recorded.
    pub mode: Option<Vec<f64>>,
    /// Method.
    pub method: Method,
    /// Structure.
    pub structure: Structure,
}

/// An identification result.
#[derive(Debug, Clone)]
pub struct ModelResult {
    /// Job id.
    pub id: u64,
    /// Closed-loop (indirect) identification was used.
    pub closed_loop: bool,
    /// Sample period of the data fitted.
    pub dt: Seconds,
    /// Source time of the first sample.
    pub t0: f64,
    /// Every successful fit.
    pub fits: Vec<ModelFit>,
    /// Index of the fit selected by BIC.
    pub best: usize,
    /// The data fitted, % of span.
    pub pv: Vec<f64>,
    /// CV fitted, % of span.
    pub cv: Vec<f64>,
    /// Notes for the user (resampling, method, mode).
    pub notes: Vec<String>,
    /// Time taken.
    pub elapsed: Duration,
}

/// What to evaluate on the Tune screen.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TuneChoice {
    /// Lambda preset.
    Preset(presets::Speed),
    /// A rule, with λ or τc for tunable rules.
    Rule(Rule, Option<Seconds>),
    /// The controller's current gains.
    Current,
    /// Gains typed by the user (ideal form, seconds).
    Manual(IdealGains),
}

/// A tuning request.
#[derive(Debug, Clone)]
pub struct TuneJob {
    /// Job id.
    pub id: u64,
    /// Its configuration.
    pub config: LoopConfig,
    /// Model (% of span, seconds).
    pub model: ProcessModel,
    /// What to evaluate.
    pub choice: TuneChoice,
    /// Operating point PV, % of span.
    pub y0: Percent,
    /// Operating point CV, % of span.
    pub u0: Percent,
    /// Envelope model errors.
    pub errors: ModelErrors,
    /// Settling band, fraction.
    pub band: f64,
}

/// One controller evaluated on the model.
#[derive(Debug, Clone)]
pub struct Candidate {
    /// Ideal-form gains.
    pub gains: IdealGains,
    /// Robustness with the update period.
    pub robustness: Option<Robustness>,
    /// What-if runs.
    pub whatif: Option<WhatIf>,
    /// Why something is missing.
    pub error: Option<String>,
}

/// A Logix member and the value to enter.
#[derive(Debug, Clone, PartialEq)]
pub struct MemberValue {
    /// Member name.
    pub member: &'static str,
    /// Value.
    pub value: f64,
    /// Unit.
    pub unit: &'static str,
}

/// A tuning result.
#[derive(Debug, Clone)]
pub struct TuneResult {
    /// Job id.
    pub id: u64,
    /// Rule used, if any.
    pub rule: Option<Rule>,
    /// λ or τc used.
    pub lambda: Option<Seconds>,
    /// The evaluated controller.
    pub proposed: Candidate,
    /// The controller's current gains, evaluated the same way.
    pub current: Option<Candidate>,
    /// Warnings.
    pub warnings: Vec<String>,
    /// `false` if the proposal must not carry a "recommended" badge.
    pub recommended: bool,
    /// Instruction gains to enter.
    pub members: Vec<MemberValue>,
    /// Conversion status text; `None` when verified.
    pub conversion_note: Option<String>,
    /// PV envelope of the setpoint step over model errors.
    pub envelope: Option<Envelope>,
    /// "Why?" text.
    pub why: String,
    /// Controller update period used.
    pub sample: Seconds,
    /// Time taken.
    pub elapsed: Duration,
}

/// One loop's data for diagnostics. Signals in % of span.
#[derive(Debug, Clone)]
pub struct DiagLoop {
    /// Its configuration.
    pub config: LoopConfig,
    /// Setpoint, % of PV span.
    pub sp: Vec<f64>,
    /// PV, % of PV span.
    pub pv: Vec<f64>,
    /// CV, % of CV span.
    pub cv: Vec<f64>,
    /// Mode codes, if recorded.
    pub mode: Option<Vec<f64>>,
    /// Model chosen on the Model tab, if any.
    pub model: Option<ProcessModel>,
}

/// A diagnostics request over every loop of the source.
#[derive(Debug, Clone)]
pub struct DiagJob {
    /// Job id.
    pub id: u64,
    /// Source times, seconds (shared by all loops).
    pub t: Vec<f64>,
    /// Loops.
    pub loops: Vec<DiagLoop>,
    /// Thresholds.
    pub thresholds: lt_diag::DiagThresholds,
}

/// A diagnostics result.
#[derive(Debug, Clone)]
pub struct HealthResult {
    /// Job id.
    pub id: u64,
    /// Source time range analysed.
    pub range: (f64, f64),
    /// The report.
    pub report: lt_diag::HealthReport,
    /// Time taken.
    pub elapsed: Duration,
}

/// Results to the UI.
#[derive(Debug, Clone)]
pub enum AnalysisEvent {
    /// Identification finished.
    Model(Result<Box<ModelResult>, (u64, String)>),
    /// Tuning finished.
    Tune(Result<Box<TuneResult>, (u64, String)>),
    /// Diagnostics finished.
    Health(Result<Box<HealthResult>, (u64, String)>),
}

/// The UI's side of the analysis workers.
#[derive(Debug, Clone)]
pub struct Analysis {
    ident: Sender<IdentJob>,
    tune: Sender<TuneJob>,
    diag: Sender<DiagJob>,
    /// Results.
    pub rx: Receiver<AnalysisEvent>,
}

impl Analysis {
    /// Queues an identification (replacing any queued one).
    pub fn identify(&self, job: IdentJob) {
        let _ = self.ident.send(job);
    }

    /// Queues a tuning evaluation (replacing any queued one).
    pub fn tune(&self, job: TuneJob) {
        let _ = self.tune.send(job);
    }

    /// Queues a diagnostics run (replacing any queued one).
    pub fn diagnose(&self, job: DiagJob) {
        let _ = self.diag.send(job);
    }
}

fn worker<J: Send + 'static>(
    name: &str,
    rx: Receiver<J>,
    out: Sender<AnalysisEvent>,
    wake: Wake,
    run: impl Fn(J) -> AnalysisEvent + Send + 'static,
    id_of: impl Fn(&J) -> u64 + Send + 'static,
    fail: impl Fn(u64, String) -> AnalysisEvent + Send + 'static,
) -> Result<(), String> {
    std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            while let Ok(mut job) = rx.recv() {
                // Latest wins.
                while let Ok(newer) = rx.try_recv() {
                    job = newer;
                }
                let id = id_of(&job);
                let ev = std::panic::catch_unwind(AssertUnwindSafe(|| run(job)))
                    .unwrap_or_else(|_| fail(id, "internal error in the analysis".into()));
                if out.send(ev).is_err() {
                    break;
                }
                wake();
            }
        })
        .map(|_| ())
        .map_err(|e| format!("cannot start the analysis worker: {e}"))
}

/// Starts the workers.
pub fn spawn(wake: Wake) -> Result<Analysis, String> {
    let (ident_tx, ident_rx) = unbounded::<IdentJob>();
    let (tune_tx, tune_rx) = unbounded::<TuneJob>();
    let (diag_tx, diag_rx) = unbounded::<DiagJob>();
    let (out_tx, out_rx) = unbounded::<AnalysisEvent>();
    worker(
        "ident-worker",
        ident_rx,
        out_tx.clone(),
        wake.clone(),
        |j| AnalysisEvent::Model(run_identify(&j).map(Box::new).map_err(|e| (j.id, e))),
        |j| j.id,
        |id, e| AnalysisEvent::Model(Err((id, e))),
    )?;
    worker(
        "diag-worker",
        diag_rx,
        out_tx.clone(),
        wake.clone(),
        |j| AnalysisEvent::Health(run_diagnose(&j).map(Box::new).map_err(|e| (j.id, e))),
        |j| j.id,
        |id, e| AnalysisEvent::Health(Err((id, e))),
    )?;
    worker(
        "tune-worker",
        tune_rx,
        out_tx,
        wake,
        |j| AnalysisEvent::Tune(run_tune(&j).map(Box::new).map_err(|e| (j.id, e))),
        |j| j.id,
        |id, e| AnalysisEvent::Tune(Err((id, e))),
    )?;
    Ok(Analysis {
        ident: ident_tx,
        tune: tune_tx,
        diag: diag_tx,
        rx: out_rx,
    })
}

// ---------------------------------------------------------------- identify

fn median_dt(t: &[f64]) -> Option<f64> {
    let mut d: Vec<f64> = t
        .windows(2)
        .map(|w| w[1] - w[0])
        .filter(|d| *d > 0.0)
        .collect();
    d.sort_by(f64::total_cmp);
    d.get(d.len() / 2).copied()
}

fn block_average(x: &[f64], m: usize) -> Vec<f64> {
    x.chunks(m.max(1))
        .map(|c| c.iter().sum::<f64>() / c.len() as f64)
        .collect()
}

/// `true` for loop kinds the emulator supports.
pub fn emulated(kind: LoopKind) -> bool {
    matches!(kind, LoopKind::Pid | LoopKind::Pide | LoopKind::Ppid)
}

/// Runs an identification job.
pub fn run_identify(job: &IdentJob) -> Result<ModelResult, String> {
    let started = Instant::now();
    let mut notes = Vec::new();
    let n = job.t.len();
    if n < 20 || job.pv.len() != n || job.cv.len() != n || job.sp.len() != n {
        return Err("select at least 20 samples with PV, SP and CV".into());
    }
    // Drop rows with a gap in any signal.
    let keep: Vec<usize> = (0..n)
        .filter(|&i| job.pv[i].is_finite() && job.cv[i].is_finite() && job.sp[i].is_finite())
        .collect();
    if keep.len() < n {
        notes.push(format!(
            "{} samples with gaps were left out.",
            n - keep.len()
        ));
    }
    if keep.len() < 20 {
        return Err("too few samples without gaps".into());
    }
    let pick = |x: &[f64]| keep.iter().map(|&i| x[i]).collect::<Vec<f64>>();
    let times: Vec<Seconds> = keep.iter().map(|&i| Seconds::new(job.t[i])).collect();
    let raw_t: Vec<f64> = times.iter().map(|t| t.get()).collect();

    // Mode during the window.
    let modes: Vec<LoopMode> = job
        .mode
        .as_ref()
        .map(|m| keep.iter().map(|&i| LoopMode::from_code(m[i])).collect())
        .unwrap_or_default();
    let manual = modes.iter().filter(|m| **m == LoopMode::Manual).count();
    let automatic = modes
        .iter()
        .filter(|m| matches!(m, LoopMode::Auto | LoopMode::Cascade))
        .count();
    let all_auto = !modes.is_empty() && automatic == modes.len();
    let can_close = emulated(job.config.kind) && job.config.controller.is_some() && manual == 0;
    let closed = match job.method {
        Method::OpenLoop => false,
        Method::ClosedLoop => {
            if !emulated(job.config.kind) {
                return Err("closed-loop identification needs a PID, PIDE or PPID loop".into());
            }
            if job.config.controller.is_none() {
                return Err(
                    "closed-loop identification needs the controller's gains and options".into(),
                );
            }
            if manual > 0 {
                return Err("the loop was in manual during the window; use open loop".into());
            }
            true
        }
        Method::Auto => can_close && (all_auto || modes.is_empty()),
    };
    if !closed && automatic > 0 {
        notes.push(
            "The loop was in automatic: direct (open-loop) identification of closed-loop data \
             can be biased by feedback. Prefer a bump test in manual or closed-loop identification."
                .into(),
        );
    }
    if manual > 0 && automatic > 0 {
        notes.push("The mode changed during the window.".into());
    }

    // Resample onto a uniform grid at the controller period (closed loop) or
    // the median data period (open loop), then shorten long windows.
    let base_dt = if closed {
        job.config.update_period.get()
    } else {
        median_dt(&raw_t).unwrap_or(1.0)
    };
    if !(base_dt.is_finite() && base_dt > 0.0) {
        return Err("invalid sample period".into());
    }
    let res = |v: Vec<f64>| -> Result<Vec<f64>, String> {
        let s = Signal::new(times.clone(), v).map_err(|e| e.to_string())?;
        Ok(resample_linear(&s, Seconds::new(base_dt))
            .map_err(|e| e.to_string())?
            .values()
            .to_vec())
    };
    let (mut pv, mut cv, mut sp) = (
        res(pick(&job.pv))?,
        res(pick(&job.cv))?,
        res(pick(&job.sp))?,
    );
    let t0 = raw_t[0];
    let mut dt = base_dt;
    if let Some(d) = median_dt(&raw_t)
        && (d - base_dt).abs() > 1e-6 * base_dt
    {
        notes.push(format!(
            "Resampled from {} to {} by linear interpolation.",
            crate::plot::duration(d),
            crate::plot::duration(base_dt)
        ));
    }
    if pv.len() > IDENT_CAP {
        let m = pv.len().div_ceil(IDENT_CAP);
        pv = block_average(&pv, m);
        cv = block_average(&cv, m);
        sp = block_average(&sp, m);
        dt *= m as f64;
        notes.push(format!(
            "The window was averaged in blocks of {m} samples (period {}) to keep the fit fast.",
            crate::plot::duration(dt)
        ));
        if closed {
            notes.push(
                "The controller is emulated at the averaged period, an approximation that is \
                 good when the period is short compared with the loop's response."
                    .into(),
            );
        }
    }
    let kinds: Vec<ModelKind> = match job.structure {
        Structure::Auto => KINDS.to_vec(),
        Structure::Kind(k) => vec![k],
    };
    let opts = FitOptions::default();
    let (fits, best) = if closed {
        let snap = job.config.controller.ok_or("no controller")?;
        let kind = job.config.kind;
        let action = job.config.action;
        let period = Seconds::new(dt);
        let cv0 = Percent::new(cv[0]);
        let make = move || -> Result<Box<dyn Controller>, SimError> {
            Ok(emulator(kind, &snap, action, period, cv0)? as Box<dyn Controller>)
        };
        let data = ClosedLoopData {
            dt: period,
            sp: &sp,
            pv: &pv,
            cv: &cv,
        };
        let mut fits = Vec::new();
        let mut last_err = String::from("no structures given");
        for k in &kinds {
            match fit_closed_loop(&data, *k, make, &opts) {
                Ok(f) => fits.push(f),
                Err(e) => last_err = e.to_string(),
            }
        }
        if fits.is_empty() {
            return Err(format!("closed-loop identification failed: {last_err}"));
        }
        let mut best = 0;
        for i in 1..fits.len() {
            if fits[i].quality.bic < fits[best].quality.bic - opts.bic_margin {
                best = i;
            }
        }
        notes.push(format!(
            "Closed-loop identification with the {} emulated from its configuration.",
            instruction_name(kind)
        ));
        (fits, best)
    } else {
        let data = IdentData {
            dt: Seconds::new(dt),
            u: &cv,
            y: &pv,
        };
        let id =
            identify(&data, &kinds, &opts).map_err(|e| format!("identification failed: {e}"))?;
        (id.fits, id.best)
    };
    Ok(ModelResult {
        id: job.id,
        closed_loop: closed,
        dt: Seconds::new(dt),
        t0,
        fits,
        best,
        pv,
        cv,
        notes,
        elapsed: started.elapsed(),
    })
}

/// Text for an identification warning.
pub fn ident_warning(w: IdentWarning) -> &'static str {
    match w {
        IdentWarning::InsufficientExcitation => {
            "Insufficient excitation: the modelled response is small against the noise."
        }
        IdentWarning::NotSettledAtStart => "The PV was moving before the first CV change.",
        IdentWarning::NotSettledAtEnd => "The PV was still moving at the end of the window.",
        IdentWarning::CvSaturated => "The CV reached 0 % or 100 % during the window.",
        IdentWarning::DeadTimeBelowSample => "The dead time is below one sample period.",
        IdentWarning::PoorFit => "Poor fit (NRMSE > 0.10 or R² < 0.8).",
        IdentWarning::TimeConstantBeyondRecord => {
            "The time constant exceeds half the window; use a longer window."
        }
        IdentWarning::ParameterAtBound => "A parameter ended at the edge of its search range.",
    }
}

// --------------------------------------------------------------- diagnose

/// Runs the loop-health diagnostics. The controller's current gains come
/// from its configuration, the models from the Model tab.
pub fn run_diagnose(job: &DiagJob) -> Result<HealthResult, String> {
    let started = Instant::now();
    let (Some(&t0), Some(&t1)) = (job.t.first(), job.t.last()) else {
        return Err("no data to diagnose yet".into());
    };
    if job.loops.is_empty() {
        return Err("no loops to diagnose".into());
    }
    let gains: Vec<Option<IdealGains>> = job
        .loops
        .iter()
        .map(|l| l.config.controller.and_then(|s| current_gains(&s).ok()))
        .collect();
    let data: Vec<lt_diag::LoopData> = job
        .loops
        .iter()
        .zip(&gains)
        .map(|(l, g)| lt_diag::LoopData {
            config: &l.config,
            t: &job.t,
            pv: &l.pv,
            sp: &l.sp,
            cv: &l.cv,
            mode: l.mode.as_deref(),
            model: l.model.as_ref(),
            gains: *g,
        })
        .collect();
    let report = lt_diag::diagnose(&data, &job.thresholds);
    Ok(HealthResult {
        id: job.id,
        range: (t0, t1),
        report,
        elapsed: started.elapsed(),
    })
}

// -------------------------------------------------------------------- tune

/// Display name of an instruction.
pub fn instruction_name(kind: LoopKind) -> &'static str {
    match kind {
        LoopKind::Pid => "PID instruction",
        LoopKind::Pide => "PIDE instruction",
        LoopKind::Ppid => "PPID instruction",
        LoopKind::PPide => "P_PIDE object",
        LoopKind::Custom => "unknown controller",
        LoopKind::Simulated => "simulated controller",
    }
}

fn form_of(cfg: &LoopConfig) -> Form {
    match cfg.form {
        EquationForm::Dependent => Form::Dependent,
        EquationForm::Independent => Form::Independent,
    }
}

/// The instruction gains for `g` on this loop's instruction and form.
pub fn instruction_gains(cfg: &LoopConfig, g: &IdealGains) -> Result<InstructionGains, String> {
    let form = form_of(cfg);
    match cfg.kind {
        LoopKind::Pid => logix::to_pid(g, form)
            .map(InstructionGains::from)
            .map_err(|e| e.to_string()),
        LoopKind::Pide | LoopKind::Ppid => logix::to_velocity(g, form)
            .map(InstructionGains::from)
            .map_err(|e| e.to_string()),
        _ => Err(format!(
            "no gain conversion for a {}",
            instruction_name(cfg.kind)
        )),
    }
}

/// The ideal-form gains of the controller's current instruction gains.
pub fn current_gains(snap: &ControllerSnapshot) -> Result<IdealGains, String> {
    if let Some(v) = velocity_gains(&snap.gains) {
        logix::from_velocity(&v).map_err(|e| e.to_string())
    } else if let Some(p) = pid_gains(&snap.gains) {
        logix::from_pid(&p).map_err(|e| e.to_string())
    } else {
        Err("unknown gain form".into())
    }
}

/// Member names and values for instruction gains (VERIFY PIDE-07/08,
/// PPID-05, PID-02/03).
pub fn members(kind: LoopKind, g: &InstructionGains) -> Vec<MemberValue> {
    let m = |member, value, unit| MemberValue {
        member,
        value,
        unit,
    };
    let ppid = kind == LoopKind::Ppid;
    match *g {
        InstructionGains::VelocityIndependent {
            p_gain,
            i_gain,
            d_gain,
        } => vec![
            m(if ppid { "Cfg_PGain" } else { "PGain" }, p_gain.get(), ""),
            m(
                if ppid { "Cfg_IGain" } else { "IGain" },
                i_gain.get(),
                "1/min",
            ),
            m(
                if ppid { "Cfg_DGain" } else { "DGain" },
                d_gain.get(),
                "min",
            ),
        ],
        InstructionGains::VelocityDependent { kc, ti, td } => vec![
            m(if ppid { "Cfg_PGain" } else { "PGain" }, kc.get(), ""),
            m(
                if ppid { "Cfg_IGain" } else { "IGain" },
                ti.get(),
                "min/repeat",
            ),
            m(if ppid { "Cfg_DGain" } else { "DGain" }, td.get(), "min"),
        ],
        InstructionGains::PidIndependent { kp, ki, kd } => vec![
            m(".KP", kp.get(), ""),
            m(".KI", ki.get(), "1/s"),
            m(".KD", kd.get(), "s"),
        ],
        InstructionGains::PidDependent { kc, ti, td } => vec![
            m(".KP", kc.get(), ""),
            m(".KI", ti.get(), "min/repeat"),
            m(".KD", td.get(), "min"),
        ],
    }
}

/// A factory of fresh controllers for simulation.
type Factory = Box<dyn Fn() -> Result<Box<dyn Controller>, SimError> + Send>;

/// The loop's instruction emulator with `gains` (or with the snapshot
/// `snap` as it is), or an ideal PID when the instruction is not emulated.
/// Returns the factory and a note when an ideal PID stands in.
fn factory(
    cfg: &LoopConfig,
    snap: Option<ControllerSnapshot>,
    gains: IdealGains,
    action: ControlAction,
    sample: Seconds,
    u0: Percent,
) -> Result<(Factory, Option<String>), String> {
    let base = cfg.controller;
    if emulated(cfg.kind) {
        let snap = match snap {
            Some(s) => s,
            None => {
                let g = instruction_gains(cfg, &gains)?;
                match base {
                    Some(mut b) => {
                        b.gains = g;
                        b
                    }
                    None => ControllerSnapshot::new(g),
                }
            }
        };
        let kind = cfg.kind;
        Ok((
            Box::new(move || Ok(emulator(kind, &snap, action, sample, u0)? as Box<dyn Controller>)),
            None,
        ))
    } else {
        let (lo, hi) = base.map_or((Percent::new(0.0), Percent::new(100.0)), |b| {
            (b.cv_lo, b.cv_hi)
        });
        let mut pc = IdealPidConfig::new(gains, action);
        pc.cv_lo = lo;
        pc.cv_hi = hi;
        Ok((
            Box::new(move || {
                Ok(Box::new(IdealPid::new(pc, sample, u0.get())?) as Box<dyn Controller>)
            }),
            Some(format!(
                "The {} is simulated as an ideal PID (derivative on PV, filter N = 10).",
                instruction_name(cfg.kind)
            )),
        ))
    }
}

fn evaluate(
    model: &ProcessModel,
    gains: IdealGains,
    make: &Factory,
    spec: &WhatIfSpec,
    sample: Seconds,
) -> Candidate {
    let mut ls = LoopSpec::new(*model, gains);
    ls.sample = Some(sample);
    let robustness = robust::analyse(&ls).ok();
    let (whatif, error) = match what_if(model, make, spec) {
        Ok(w) => (Some(w), None),
        Err(e) => (None, Some(e.to_string())),
    };
    Candidate {
        gains,
        robustness,
        whatif,
        error,
    }
}

fn proposal_warning(w: ProposalWarning) -> &'static str {
    match w {
        ProposalWarning::LambdaBelowDeadTime => "λ is below the dead time.",
        ProposalWarning::RobustnessPolicy => {
            "Robustness outside policy (Ms ≤ 2.0, GM ≥ 2.0, PM ≥ 30°)."
        }
        ProposalWarning::Aggressive => "Aggressive rule: never the default.",
    }
}

/// Describes a model in words with units.
pub fn describe_model(m: &ProcessModel) -> String {
    use crate::plot::{duration, num};
    match *m {
        ProcessModel::Fopdt { k, tau, theta } => format!(
            "FOPDT: K = {} %/%, τ = {}, θ = {}",
            num(k.get()),
            duration(tau.get()),
            duration(theta.get())
        ),
        ProcessModel::Sopdt {
            k,
            tau1,
            tau2,
            tau_lead,
            theta,
        } => {
            let lead = if tau_lead.get() != 0.0 {
                format!(", τlead = {}", duration(tau_lead.get()))
            } else {
                String::new()
            };
            format!(
                "SOPDT: K = {} %/%, τ1 = {}, τ2 = {}{lead}, θ = {}",
                num(k.get()),
                duration(tau1.get()),
                duration(tau2.get()),
                duration(theta.get())
            )
        }
        ProcessModel::Ipdt { ki, theta } => format!(
            "IPDT: Ki = {} %/s per %, θ = {}",
            num(ki.get()),
            duration(theta.get())
        ),
        ProcessModel::IpdtLag { ki, tau, theta } => format!(
            "IPDT + lag: Ki = {} %/s per %, τ = {}, θ = {}",
            num(ki.get()),
            duration(tau.get()),
            duration(theta.get())
        ),
    }
}

/// Describes ideal gains.
pub fn describe_gains(g: &IdealGains) -> String {
    use crate::plot::{duration, num};
    let ti = g.ti.map_or("off".into(), |t| duration(t.get()));
    let td = if g.td.get() > 0.0 {
        duration(g.td.get())
    } else {
        "off".into()
    };
    format!("Kc = {} %/%, Ti = {ti}, Td = {td}", num(g.kc.get()))
}

/// Runs a tuning job.
pub fn run_tune(job: &TuneJob) -> Result<TuneResult, String> {
    let started = Instant::now();
    let cfg = &job.config;
    let model = &job.model;
    model.validate().map_err(|e| e.to_string())?;
    let sample = if cfg.update_period.get() > 0.0 {
        cfg.update_period
    } else {
        Seconds::new(1.0)
    };
    let mut warnings = Vec::new();
    let action = required_action(model);
    if action != cfg.action {
        warnings.push(format!(
            "The model's gain sign needs {} action, but the loop is configured for {} action. \
             Check the configuration or the model before using these results.",
            action_name(action),
            action_name(cfg.action)
        ));
    }

    // The controller to evaluate.
    let (gains, rule, lambda, proposal): (
        IdealGains,
        Option<Rule>,
        Option<Seconds>,
        Option<Proposal>,
    ) = match job.choice {
        TuneChoice::Preset(speed) => {
            let p = presets::propose(model, speed, sample).map_err(|e| e.to_string())?;
            (p.gains, Some(p.rule), p.speed, Some(p))
        }
        TuneChoice::Rule(rule, l) => {
            let l = if rule.info().tunable {
                l.or(Some(presets::lambda(model, presets::Speed::Medium, sample)))
            } else {
                None
            };
            let p = presets::evaluate(model, rule, l, sample).map_err(|e| e.to_string())?;
            (p.gains, Some(rule), p.speed, Some(p))
        }
        TuneChoice::Current => {
            let snap = cfg
                .controller
                .ok_or("the controller's current gains are not known")?;
            (current_gains(&snap)?, None, None, None)
        }
        TuneChoice::Manual(g) => {
            g.validate().map_err(|e| e.to_string())?;
            (g, None, None, None)
        }
    };
    let mut recommended = proposal.as_ref().is_some_and(Proposal::recommended);
    if let Some(p) = &proposal {
        for w in &p.warnings {
            warnings.push(proposal_warning(*w).into());
        }
    }

    // What-if: steps chosen so that the CV has room to move.
    let mut spec = WhatIfSpec::for_model(model, sample, job.y0, job.u0);
    spec.band = job.band;
    if job.y0.get() + spec.sp_step.get() > 100.0 {
        spec.sp_step = -spec.sp_step;
    }
    if job.u0.get() < 50.0 {
        spec.load_step = -spec.load_step;
    }
    let snap_current = match job.choice {
        TuneChoice::Current => cfg.controller,
        _ => None,
    };
    let (make, note) = factory(cfg, snap_current, gains, action, sample, job.u0)?;
    if let Some(n) = &note {
        warnings.push(n.clone());
    }
    let proposed = evaluate(model, gains, &make, &spec, sample);
    if let Some(e) = &proposed.error {
        warnings.push(format!("What-if simulation failed: {e}"));
    }
    if proposed.robustness.is_some_and(|r| !r.stable()) {
        warnings.push("The closed loop is unstable on this model.".into());
        recommended = false;
    }

    // The current controller on the same model, for comparison.
    let current = match (job.choice, cfg.controller) {
        (TuneChoice::Current, _) | (_, None) => None,
        (_, Some(snap)) => match current_gains(&snap) {
            Ok(g) => factory(cfg, Some(snap), g, action, sample, job.u0)
                .ok()
                .map(|(mk, _)| evaluate(model, g, &mk, &spec, sample)),
            Err(_) => None,
        },
    };

    // Envelope over model errors for the setpoint step.
    let env = proposed.whatif.as_ref().and_then(|w| {
        let scn = Scenario::setpoint_step(spec.duration, job.y0, job.u0, w.t_step, spec.sp_step);
        envelope(model, job.errors, &make, &scn).ok()
    });

    // Instruction gains.
    let (members_out, conversion_note) = match cfg.kind {
        LoopKind::Pid | LoopKind::Pide | LoopKind::Ppid => {
            let inst = match cfg.kind {
                LoopKind::Pid => Instruction::Pid,
                LoopKind::Pide => Instruction::Pide,
                _ => Instruction::Ppid,
            };
            let status = logix::conversion_status(inst, form_of(cfg), &gains);
            match (instruction_gains(cfg, &gains), status) {
                (Ok(ig), Ok(ConversionStatus::Verified)) => (members(cfg.kind, &ig), None),
                (Ok(ig), Ok(ConversionStatus::Unverified(why))) => (
                    members(cfg.kind, &ig),
                    Some(format!("Unverified conversion: {why}.")),
                ),
                (Err(e), _) => {
                    recommended = false;
                    (Vec::new(), Some(format!("No instruction gains: {e}.")))
                }
                (_, Err(e)) => {
                    recommended = false;
                    (Vec::new(), Some(format!("No instruction gains: {e}.")))
                }
            }
        }
        LoopKind::PPide => {
            recommended = false;
            (
                Vec::new(),
                Some(
                    "P_PIDE member map not verified for the library version in use \
                     (VERIFY PPIDE-01): only ideal-form gains are shown."
                        .into(),
                ),
            )
        }
        _ => (
            Vec::new(),
            Some("The instruction is not known: only ideal-form gains are shown.".into()),
        ),
    };
    if !cfg.provenance.verified {
        recommended = false;
    }

    let why = why_text(
        job,
        &gains,
        rule,
        lambda,
        proposal.as_ref(),
        sample,
        &proposed,
    );
    Ok(TuneResult {
        id: job.id,
        rule,
        lambda,
        proposed,
        current,
        warnings,
        recommended,
        members: members_out,
        conversion_note,
        envelope: env,
        why,
        sample,
        elapsed: started.elapsed(),
    })
}

fn action_name(a: ControlAction) -> &'static str {
    match a {
        ControlAction::Reverse => "reverse",
        ControlAction::Direct => "direct",
    }
}

fn why_text(
    job: &TuneJob,
    gains: &IdealGains,
    rule: Option<Rule>,
    lambda: Option<Seconds>,
    proposal: Option<&Proposal>,
    sample: Seconds,
    c: &Candidate,
) -> String {
    use crate::plot::{duration, num};
    use std::fmt::Write;
    let mut s = String::new();
    let _ = writeln!(s, "Model: {}.", describe_model(&job.model));
    match job.choice {
        TuneChoice::Current => {
            let _ = writeln!(s, "Evaluated: the controller's current gains.");
        }
        TuneChoice::Manual(_) => {
            let _ = writeln!(s, "Evaluated: gains entered by hand.");
        }
        _ => {}
    }
    if let Some(r) = rule {
        let info = r.info();
        let _ = writeln!(s, "Rule: {}.", info.name);
        let _ = writeln!(s, "Reference: {}.", info.reference);
        if !info.reference_checked {
            let _ = writeln!(
                s,
                "The formula is implemented as published but has not yet been checked against \
                 the original reference in this project."
            );
        }
        if let Some(l) = lambda {
            let _ = writeln!(
                s,
                "Closed-loop time constant λ = {} (the update period {} enters as h/2 of extra dead time).",
                duration(l.get()),
                duration(sample.get())
            );
        }
        if let TuneChoice::Preset(sp) = job.choice {
            let _ = writeln!(
                s,
                "Preset {:?}: λ = max(τ, 2θe) for Medium, max(3τ, 3θe) for Slow, max(τ/3, θe) for \
                 Fast (self-regulating); 3θe, 6θe and 2.5θe for integrating models; derivative off.",
                sp
            );
        }
    }
    let _ = writeln!(s, "Ideal-form gains: {}.", describe_gains(gains));
    if let Some(r) = c.robustness.or(proposal.map(|p| p.robustness)) {
        let _ = writeln!(
            s,
            "Robustness with the hold: Ms = {} (≤ {}), GM = {} (≥ {}), PM = {} (≥ {}°).",
            num(r.ms),
            robust::MAX_MS,
            r.gm.map_or("∞".into(), num),
            robust::MIN_GM,
            r.pm_deg.map_or("∞".into(), |p| format!("{p:.1}°")),
            robust::MIN_PM_DEG
        );
    }
    let _ = writeln!(
        s,
        "What-if: SP step and input load step at the operating point PV {} %, CV {} %, \
         simulated with the loop's instruction emulation; envelope over K ±{:.0} %, τ ±{:.0} %, θ ±{:.0} %.",
        num(job.y0.get()),
        num(job.u0.get()),
        job.errors.gain * 100.0,
        job.errors.tau * 100.0,
        job.errors.theta * 100.0
    );
    if !job.config.provenance.verified {
        let _ = writeln!(
            s,
            "Loop configuration not verified ({}): the result is not marked recommended.",
            job.config.provenance.source
        );
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use lt_core::config::LoopId;
    use lt_core::config::Provenance;
    use lt_core::span::EuSpan;
    use lt_core::units::{Minutes, PercentPerPercent};
    use lt_sim::process::DiscreteProcess;

    fn ppid_config(period: f64) -> LoopConfig {
        let snap = ControllerSnapshot::new(InstructionGains::VelocityDependent {
            kc: PercentPerPercent::new(0.8),
            ti: Minutes::new(0.15),
            td: Minutes::new(0.0),
        });
        LoopConfig {
            id: LoopId("L".into()),
            kind: LoopKind::Ppid,
            pv_span: EuSpan::percent(),
            cv_span: EuSpan::percent(),
            form: EquationForm::Dependent,
            action: ControlAction::Reverse,
            update_period: Seconds::new(period),
            pv_unit: None,
            cv_unit: None,
            provenance: Provenance {
                verified: true,
                source: "test".into(),
            },
            controller: Some(snap),
            links: Vec::new(),
            task_period: None,
        }
    }

    fn model() -> ProcessModel {
        ProcessModel::Fopdt {
            k: PercentPerPercent::new(1.5),
            tau: Seconds::new(10.0),
            theta: Seconds::new(2.0),
        }
    }

    #[test]
    fn open_loop_bump_is_identified() {
        // Manual bump: CV 40 → 50 % at 20 s, noise-free FOPDT.
        let dt = 0.5;
        let n = 400;
        let m = model();
        let mut p = DiscreteProcess::new(&m, Seconds::new(dt), 30.0, 40.0).unwrap();
        let (mut t, mut pv, mut cv) = (Vec::new(), Vec::new(), Vec::new());
        for k in 0..n {
            let u = if k as f64 * dt >= 20.0 { 50.0 } else { 40.0 };
            t.push(k as f64 * dt);
            pv.push(p.output());
            cv.push(u);
            p.step(u);
        }
        let job = IdentJob {
            id: 7,
            config: ppid_config(dt),
            sp: pv.clone(),
            t,
            pv,
            cv,
            mode: Some(vec![LoopMode::Manual.code(); n]),
            method: Method::Auto,
            structure: Structure::Auto,
        };
        let r = run_identify(&job).unwrap();
        assert!(!r.closed_loop);
        let f = &r.fits[r.best];
        assert_eq!(f.kind, ModelKind::Fopdt);
        match f.model {
            ProcessModel::Fopdt { k, tau, theta } => {
                assert!((k.get() - 1.5).abs() < 0.01, "K {}", k.get());
                assert!((tau.get() - 10.0).abs() < 0.2, "τ {}", tau.get());
                assert!((theta.get() - 2.0).abs() < 0.3, "θ {}", theta.get());
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn closed_loop_without_a_controller_is_refused() {
        let mut cfg = ppid_config(1.0);
        cfg.controller = None;
        let job = IdentJob {
            id: 1,
            config: cfg,
            t: (0..50).map(f64::from).collect(),
            sp: vec![50.0; 50],
            pv: vec![50.0; 50],
            cv: vec![50.0; 50],
            mode: None,
            method: Method::ClosedLoop,
            structure: Structure::Auto,
        };
        assert!(run_identify(&job).unwrap_err().contains("gains"));
    }

    #[test]
    fn medium_preset_is_converted_simulated_and_compared() {
        let job = TuneJob {
            id: 3,
            config: ppid_config(0.5),
            model: model(),
            choice: TuneChoice::Preset(presets::Speed::Medium),
            y0: Percent::new(40.0),
            u0: Percent::new(30.0),
            errors: ModelErrors::default(),
            band: 0.02,
        };
        let r = run_tune(&job).unwrap();
        assert!(r.recommended, "{:?}", r.warnings);
        assert_eq!(r.rule, Some(Rule::LambdaPi));
        // PPID dependent form: Cfg_PGain = Kc, Cfg_IGain = Ti in minutes.
        assert_eq!(r.members.len(), 3);
        assert_eq!(r.members[0].member, "Cfg_PGain");
        let ti = r.proposed.gains.ti.unwrap().get();
        assert!((r.members[1].value - ti / 60.0).abs() < 1e-12);
        assert!(r.conversion_note.is_none());
        let w = r.proposed.whatif.as_ref().unwrap();
        assert!(w.sp.step.settling_time.is_some());
        assert!(r.current.as_ref().unwrap().whatif.is_some());
        let env = r.envelope.unwrap();
        assert_eq!(env.runs.len(), 9);
        assert!(r.why.contains("Lambda PI"));
    }

    #[test]
    fn wrong_action_and_unknown_instruction_are_reported() {
        let mut cfg = ppid_config(0.5);
        cfg.kind = LoopKind::Custom;
        cfg.action = ControlAction::Direct;
        cfg.controller = None;
        let job = TuneJob {
            id: 4,
            config: cfg,
            model: model(),
            choice: TuneChoice::Preset(presets::Speed::Slow),
            y0: Percent::new(95.0),
            u0: Percent::new(70.0),
            errors: ModelErrors::default(),
            band: 0.02,
        };
        let r = run_tune(&job).unwrap();
        assert!(r.members.is_empty());
        assert!(r.conversion_note.is_some());
        assert!(r.warnings.iter().any(|w| w.contains("reverse action")));
        assert!(r.warnings.iter().any(|w| w.contains("ideal PID")));
        // SP step goes down from 95 %.
        let w = r.proposed.whatif.unwrap();
        assert!(w.sp_run.sp.last().unwrap() < &95.0);
    }
}
