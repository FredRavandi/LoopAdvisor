//! Verify after a change (SPEC §15), the part that needs the controller
//! emulator: it predicts the response to the setpoint step the engineer
//! made, using the identified model and the gains now in the controller,
//! and hands prediction and recording to [`lt_diag::verify`].
//!
//! The records ([`BeforeRecord`], [`AppliedRecord`]) are what the engineer
//! stored before the change and what was applied; both are saved in the
//! analysis file ([`crate::analysis_file`]).

use crate::analysis::{current_gains, factory};
use lt_core::config::{ControllerSnapshot, InstructionGains, LoopConfig};
use lt_core::units::{Percent, Seconds};
use lt_diag::input::{DiagThresholds, LoopData};
use lt_diag::verify::{
    KpiRow, Kpis, Predicted, Recorded, VerifyResult, VerifyThresholds, compare, find_sp_step, kpis,
    response_end, rows,
};
use lt_sim::process::ProcessModel;
use lt_tuning::whatif::{MAX_SAMPLES, WhatIfSpec, horizon, what_if};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

/// What the engineer stored when pressing "Record before change".
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BeforeRecord {
    /// Loop.
    pub loop_id: String,
    /// Source time of the record, seconds.
    pub at: f64,
    /// The identified model the proposal rests on.
    pub model: ProcessModel,
    /// The model in words.
    pub model_text: String,
    /// What was proposed, for example "SIMC PI, medium".
    pub choice_text: String,
    /// The controller's gains at the time, if known.
    pub current: Option<InstructionGains>,
    /// The gains the engineer was shown.
    pub proposed: InstructionGains,
    /// Source time range of the data before the change, seconds.
    pub window: (f64, f64),
}

/// How the applied gains became known.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HowApplied {
    /// Seen in the controller's configuration read.
    Detected,
    /// Typed in by the engineer; not checked against the controller.
    ByHand,
}

impl HowApplied {
    /// Text for screens and reports.
    pub fn label(self) -> &'static str {
        match self {
            HowApplied::Detected => "detected from the controller's configuration read",
            HowApplied::ByHand => "entered by hand, not detected",
        }
    }
}

/// The gains now in the controller.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AppliedRecord {
    /// How they became known.
    pub how: HowApplied,
    /// Source time from which they apply, seconds.
    pub at: f64,
    /// The gains.
    pub gains: InstructionGains,
}

/// Recorded signals of one window, % of span.
#[derive(Debug, Clone, Default)]
pub struct Window {
    /// Times, seconds.
    pub t: Vec<f64>,
    /// Setpoint.
    pub sp: Vec<f64>,
    /// PV.
    pub pv: Vec<f64>,
    /// CV.
    pub cv: Vec<f64>,
    /// Mode codes, if recorded.
    pub mode: Option<Vec<f64>>,
}

impl Window {
    fn data<'a>(&'a self, cfg: &'a LoopConfig, model: &'a ProcessModel) -> LoopData<'a> {
        LoopData {
            config: cfg,
            t: &self.t,
            pv: &self.pv,
            sp: &self.sp,
            cv: &self.cv,
            mode: self.mode.as_deref(),
            model: Some(model),
            gains: cfg.controller.as_ref().and_then(|s| current_gains(s).ok()),
        }
    }
}

/// A verification request.
#[derive(Debug, Clone)]
pub struct VerifyJob {
    /// Job id.
    pub id: u64,
    /// Loop configuration. Its controller snapshot supplies the options
    /// (limits, weights); the gains come from `applied`.
    pub config: LoopConfig,
    /// The model the proposal was made from.
    pub model: ProcessModel,
    /// The gains now in the controller.
    pub applied: InstructionGains,
    /// Data before the change.
    pub before: Window,
    /// Data from the change to now.
    pub after: Window,
    /// Smallest setpoint step that counts, % of span.
    pub min_step_pct: f64,
    /// Diagnostic thresholds (for the KPIs).
    pub diag: DiagThresholds,
    /// Verdict thresholds.
    pub verify: VerifyThresholds,
}

/// The step that was compared.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StepInfo {
    /// Time of the first sample with the new setpoint, seconds.
    pub t: f64,
    /// Size, % of PV span.
    pub size: f64,
    /// Operating point before the step: setpoint, % of PV span.
    pub y0: f64,
    /// Operating point before the step: CV, % of CV span.
    pub u0: f64,
}

/// Recorded and predicted response, normalised by the step (0 before the
/// step, 1 at the new setpoint), for plotting.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ResponsePlot {
    /// Time from the step, seconds (negative before it).
    pub tau: Vec<f64>,
    /// Recorded PV.
    pub recorded: Vec<f64>,
    /// Predicted PV.
    pub predicted: Vec<f64>,
}

/// What a verification found.
#[derive(Debug, Clone)]
pub struct VerifyOutput {
    /// Job id.
    pub id: u64,
    /// The step compared, if one was found.
    pub step: Option<StepInfo>,
    /// The comparison, if a step was found.
    pub result: Option<VerifyResult>,
    /// Plot data.
    pub plot: Option<ResponsePlot>,
    /// KPIs of the window before.
    pub kpis_before: Option<Kpis>,
    /// KPIs of the window after.
    pub kpis_after: Option<Kpis>,
    /// Before-and-after table (empty unless both windows gave KPIs).
    pub rows: Vec<KpiRow>,
    /// Notes: why something is missing, and caveats.
    pub notes: Vec<String>,
    /// Time taken.
    pub elapsed: Duration,
}

const BASELINE: usize = 10;
const PRE_WINDOW: usize = 120;
const PLOT_POINTS: usize = 400;

fn tail_mean(x: &[f64]) -> f64 {
    let n = x.len().min(BASELINE);
    if n == 0 {
        return 0.0;
    }
    x[x.len() - n..].iter().sum::<f64>() / n as f64
}

/// Runs the verification: KPIs of both windows, the first setpoint step
/// after the change, the predicted response with the applied gains and the
/// comparison.
pub fn run_verify(job: &VerifyJob) -> Result<VerifyOutput, String> {
    let started = Instant::now();
    let cfg = &job.config;
    job.model.validate().map_err(|e| e.to_string())?;
    let mut notes = Vec::new();
    let mut out = VerifyOutput {
        id: job.id,
        step: None,
        result: None,
        plot: None,
        kpis_before: None,
        kpis_after: None,
        rows: Vec::new(),
        notes: Vec::new(),
        elapsed: Duration::ZERO,
    };

    // KPIs before and after.
    match kpis(&job.before.data(cfg, &job.model), &job.diag) {
        Ok(k) => out.kpis_before = Some(k),
        Err(e) => notes.push(format!("No KPIs for the window before the change: {e}.")),
    }
    match kpis(&job.after.data(cfg, &job.model), &job.diag) {
        Ok(k) => out.kpis_after = Some(k),
        Err(e) => notes.push(format!("No KPIs for the window after the change: {e}.")),
    }
    if let (Some(b), Some(a)) = (&out.kpis_before, &out.kpis_after) {
        out.rows = rows(b, a);
    }

    // The step to compare.
    let a = &job.after;
    let Some(at) = find_sp_step(&a.t, &a.sp, job.min_step_pct) else {
        notes.push(format!(
            "No setpoint step of at least {:.1} % after the change. Make a small setpoint step in the controller and capture it here; the app never moves the setpoint itself.",
            job.min_step_pct
        ));
        out.notes = notes;
        out.elapsed = started.elapsed();
        return Ok(out);
    };
    let end = response_end(&a.sp, &at);
    let first = at.index.saturating_sub(PRE_WINDOW);
    let t = &a.t[first..end];
    let pv = &a.pv[first..end];
    let y0 = tail_mean(&a.sp[first..at.index]);
    let u0 = tail_mean(&a.cv[first..at.index]);
    let step = StepInfo {
        t: at.t,
        size: at.size,
        y0,
        u0,
    };
    out.step = Some(step);

    // The prediction with the applied gains.
    let sample = if cfg.update_period.get() > 0.0 {
        cfg.update_period
    } else {
        Seconds::new(1.0)
    };
    let snap = ControllerSnapshot {
        gains: job.applied,
        ..cfg
            .controller
            .unwrap_or(ControllerSnapshot::new(job.applied))
    };
    let ideal = current_gains(&snap)?;
    let (make, note) = factory(cfg, Some(snap), ideal, cfg.action, sample, Percent::new(u0))?;
    notes.extend(note);
    let window_s = t[t.len() - 1] - at.t;
    let mut spec = WhatIfSpec::for_model(&job.model, sample, Percent::new(y0), Percent::new(u0));
    spec.sp_step = Percent::new(at.size);
    let need = (window_s + 2.0 * sample.get()) / 0.97;
    spec.duration = Seconds::new(
        horizon(&job.model, sample)
            .get()
            .max(need)
            .min(MAX_SAMPLES as f64 * sample.get()),
    );
    let w = what_if(&job.model, &make, &spec).map_err(|e| e.to_string())?;
    let k0 = ((w.t_step.get() / sample.get()).ceil() as usize).min(w.sp_run.pv.len() - 1);
    let predicted = &w.sp_run.pv[k0..];
    let result = compare(
        &Recorded {
            t,
            pv,
            t_step: at.t,
            size: at.size,
        },
        &Predicted {
            dt: sample.get(),
            pv: predicted,
        },
        &job.verify,
    );

    // Plot data: both responses normalised by the step.
    let pre = &pv[..at.index - first];
    let base = tail_mean(pre);
    let p0 = predicted[0];
    let stride = (t.len() / PLOT_POINTS).max(1);
    let mut plot = ResponsePlot::default();
    for i in (0..t.len()).step_by(stride) {
        let tau = t[i] - at.t;
        plot.tau.push(tau);
        plot.recorded.push((pv[i] - base) / at.size);
        let zp = if tau < 0.0 {
            0.0
        } else {
            let x = tau / sample.get();
            let k = (x.floor() as usize).min(predicted.len() - 1);
            let next = (k + 1).min(predicted.len() - 1);
            let f = x - k as f64;
            let v = predicted[k] * (1.0 - f) + predicted[next] * f;
            (v - p0) / at.size
        };
        plot.predicted.push(zp);
    }
    out.plot = Some(plot);
    out.result = Some(result);
    out.notes = notes;
    out.elapsed = started.elapsed();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lt_comms::scenario::SimScenario;
    use lt_comms::sim::SimSource;
    use lt_comms::source::ReadOnlySource;
    use lt_core::config::{LoopMode, SignalId, SignalKind};
    use lt_diag::verify::Verdict;

    /// The `retune` scenario: aggressive gains until 2400 s, SIMC-style
    /// gains from then on, setpoint steps at 600, 1500, 3000 and 3900 s.
    fn retune_job(applied: InstructionGains) -> VerifyJob {
        let sc = SimScenario::by_name("retune").unwrap();
        let spec = sc.loops[0].clone();
        let id = spec.id.clone();
        let mut src = SimSource::deterministic(sc.clone()).unwrap();
        let cfg = src.read_loop_config(&id).unwrap();
        let sig: Vec<SignalId> = [
            SignalKind::Pv,
            SignalKind::Sp,
            SignalKind::Cv,
            SignalKind::Mode,
        ]
        .into_iter()
        .map(|k| SignalId::new(&id, k))
        .collect();
        let n = (4800.0 / sc.dt.get()) as usize;
        let mut before = Window {
            mode: Some(Vec::new()),
            ..Window::default()
        };
        let mut after = before.clone();
        for _ in 0..n {
            let s = src.read_samples(&sig).unwrap();
            let t = s.t.get();
            let w = if t < 2400.0 { &mut before } else { &mut after };
            w.t.push(t);
            w.pv.push(
                spec.pv_span
                    .to_percent(lt_core::units::Eu::new(s.values[0].1))
                    .get(),
            );
            w.sp.push(
                spec.pv_span
                    .to_percent(lt_core::units::Eu::new(s.values[1].1))
                    .get(),
            );
            w.cv.push(s.values[2].1);
            if let Some(m) = &mut w.mode {
                m.push(s.values[3].1);
            }
        }
        assert!(
            before
                .mode
                .as_ref()
                .unwrap()
                .iter()
                .all(|m| *m == LoopMode::Auto.code())
        );
        VerifyJob {
            id: 1,
            config: cfg,
            model: spec.process,
            applied,
            before,
            after,
            min_step_pct: 1.0,
            diag: DiagThresholds::default(),
            verify: VerifyThresholds::default(),
        }
    }

    fn gains_after() -> InstructionGains {
        let sc = SimScenario::by_name("retune").unwrap();
        sc.loops[0]
            .events
            .iter()
            .find_map(|e| match e {
                lt_comms::scenario::SimEvent::Gains { gains, .. } => Some(*gains),
                _ => None,
            })
            .unwrap()
    }

    #[test]
    fn applied_gains_match_the_recorded_response() {
        let out = run_verify(&retune_job(gains_after())).unwrap();
        let step = out.step.unwrap();
        assert!((step.t - 3000.0).abs() < 1.0 && (step.size - 5.0).abs() < 0.1);
        let r = out.result.unwrap();
        assert_eq!(r.verdict, Verdict::AsPredicted, "{r:?}");
        assert!(r.nrmse < 0.15, "{}", r.nrmse);
        let plot = out.plot.unwrap();
        assert_eq!(plot.tau.len(), plot.recorded.len());
        assert_eq!(plot.tau.len(), plot.predicted.len());
        // The recorded response ends near 1 (the new setpoint).
        let last = plot.recorded[plot.recorded.len() - 1];
        assert!((last - 1.0).abs() < 0.2, "{last}");
    }

    #[test]
    fn wrong_applied_gains_are_not_as_predicted() {
        // The engineer says the old, aggressive gains are in the controller,
        // but the recorded response is the gentle one.
        let sc = SimScenario::by_name("retune").unwrap();
        let old = sc.loops[0].controller.gains;
        let out = run_verify(&retune_job(old)).unwrap();
        let r = out.result.unwrap();
        assert_ne!(r.verdict, Verdict::AsPredicted, "{r:?}");
    }

    #[test]
    fn retuning_improves_overshoot_and_the_table_says_so() {
        let out = run_verify(&retune_job(gains_after())).unwrap();
        let (b, a) = (out.kpis_before.unwrap(), out.kpis_after.unwrap());
        assert!(
            b.overshoot_pct.unwrap() > a.overshoot_pct.unwrap() + 10.0,
            "{b:?} {a:?}"
        );
        let row = out.rows.iter().find(|r| r.label == "Overshoot").unwrap();
        assert_eq!(row.improved(), Some(true));
    }

    #[test]
    fn no_step_after_the_change_gives_a_note_not_an_error() {
        let mut job = retune_job(gains_after());
        // Keep only the quiet start of the after window.
        let n = (400.0 / 0.5) as usize;
        let w = &mut job.after;
        w.t.truncate(n);
        w.sp.truncate(n);
        w.pv.truncate(n);
        w.cv.truncate(n);
        if let Some(m) = &mut w.mode {
            m.truncate(n);
        }
        let out = run_verify(&job).unwrap();
        assert!(out.step.is_none() && out.result.is_none());
        assert!(out.notes.iter().any(|n| n.contains("No setpoint step")));
    }
}
