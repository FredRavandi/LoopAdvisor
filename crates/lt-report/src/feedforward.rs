//! The feedforward analysis between recorded data and a recommendation:
//! identify the disturbance path from a measured DV, design the feedforward
//! and simulate it, as a plain function on a plain job (no threads, no I/O).
//! The GUI runs it on a worker thread; the command-line tool and the report
//! builder call it directly.
//!
//! The method and its limits are in `lt_ident::disturbance` and
//! `lt_tuning::feedforward`. This module prepares the data (gaps, uniform
//! sampling, block averaging), converts the result to engineering units and
//! says in words what to build and what to check.

use crate::analysis::{Factory, factory, ident_warning, instruction_name};
use crate::fmt::{duration, num};
use lt_core::config::{LoopConfig, LoopKind};
use lt_core::series::{Signal, resample_linear};
use lt_core::span::EuSpan;
use lt_core::units::{Eu, Percent, Seconds};
use lt_ident::disturbance::{DisturbanceData, DisturbanceFit, DisturbanceWarning, fit_disturbance};
use lt_ident::fit::{FitOptions, IdentWarning, ModelKind};
use lt_sim::process::ProcessModel;
use lt_tuning::feedforward::{
    FeedforwardDesign, FeedforwardOptions, FeedforwardSpec, FeedforwardWarning, FeedforwardWhatIf,
    design, ff_what_if, gain_to_eu,
};
use lt_tuning::rules::required_action;
use std::time::{Duration, Instant};

/// Largest number of samples given to the fit (as for identification).
pub const FF_CAP: usize = crate::analysis::IDENT_CAP;

/// How far a feedforward recommendation can be trusted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confidence {
    /// The fit and the design raised no warning of their own.
    High,
    /// The fit is usable but something limits it (see the warnings). An
    /// unusable fit gives no result at all, so there is no lower level.
    Medium,
}

impl Confidence {
    /// A word for the screen and the report.
    pub fn label(self) -> &'static str {
        match self {
            Confidence::High => "high",
            Confidence::Medium => "medium",
        }
    }
}

/// A feedforward request. Signals are as recorded: the DV in its own
/// engineering units, the PV and CV in % of their spans.
#[derive(Debug, Clone)]
pub struct FeedforwardJob {
    /// Job id.
    pub id: u64,
    /// The loop.
    pub config: LoopConfig,
    /// The process model Gp (% of span, seconds), from the Model tab.
    pub model: ProcessModel,
    /// Source times, seconds.
    pub t: Vec<f64>,
    /// PV, % of PV span.
    pub pv: Vec<f64>,
    /// CV, % of CV span.
    pub cv: Vec<f64>,
    /// The measured disturbance, in its engineering units.
    pub dv: Vec<f64>,
    /// What the DV is called (a signal name).
    pub dv_name: String,
    /// The DV span.
    pub dv_span: EuSpan,
    /// The DV unit label, if known.
    pub dv_unit: Option<String>,
    /// Operating point PV, % of span.
    pub y0: Percent,
    /// Operating point CV, % of span.
    pub u0: Percent,
    /// Design options.
    pub options: FeedforwardOptions,
    /// The loop-health checks that failed (their names), if any. A failed
    /// check caps the confidence: the disturbance fit assumes that the CV is
    /// the valve position and that the PV shows the process.
    pub blocked: Vec<String>,
    /// The source-time window the process model was identified from, if it
    /// was identified. A window that contains the first move of the
    /// disturbance biases the disturbance model.
    pub model_window: Option<(f64, f64)>,
}

/// A move of the measured disturbance of this size (% of its span) from its
/// starting value counts as its first move.
pub const DV_MOVE_PCT: f64 = 1.0;

/// Source time of the first move of the disturbance (`dv` in % of its span,
/// the starting value being the mean of the first 20 samples), or `None` if
/// it never moves.
pub fn first_move(t: &[f64], dv: &[f64]) -> Option<f64> {
    let n = dv.len().min(t.len());
    let head = &dv[..n.min(20)];
    if head.is_empty() {
        return None;
    }
    let base = head.iter().sum::<f64>() / head.len() as f64;
    (0..n)
        .find(|&i| (dv[i] - base).abs() > DV_MOVE_PCT)
        .map(|i| t[i])
}

/// A feedforward recommendation.
#[derive(Debug, Clone)]
pub struct FeedforwardResult {
    /// Job id.
    pub id: u64,
    /// The DV's name.
    pub dv_name: String,
    /// Source time of the first sample fitted.
    pub t0: f64,
    /// Sample period of the data fitted.
    pub dt: Seconds,
    /// The disturbance model and its fit.
    pub gd: DisturbanceFit,
    /// The process model used (after the job's model, in % of span).
    pub process: ProcessModel,
    /// The operating point the design was made for, PV and CV in % of span.
    pub y0: f64,
    /// See `y0`.
    pub u0: f64,
    /// The design.
    pub design: FeedforwardDesign,
    /// Simulated DV step with and without feedforward.
    pub what_if: FeedforwardWhatIf,
    /// Kff in CV units per DV unit.
    pub gain_eu: f64,
    /// The start gain in CV units per DV unit.
    pub start_gain_eu: f64,
    /// CV unit label.
    pub cv_unit: String,
    /// DV unit label.
    pub dv_unit: String,
    /// The DV at the start of the record, in its units.
    pub dv_start: f64,
    /// Confidence.
    pub confidence: Confidence,
    /// Everything the engineer must know before building it.
    pub warnings: Vec<String>,
    /// What to build, step by step.
    pub steps: Vec<String>,
    /// Time taken.
    pub elapsed: Duration,
}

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

fn disturbance_warning(w: DisturbanceWarning) -> String {
    match w {
        // The DV, not the CV, is the input of this fit.
        DisturbanceWarning::Fit(IdentWarning::CvSaturated) => {
            "The DV reached 0 % or 100 % of its span during the window: check the DV span.".into()
        }
        DisturbanceWarning::Fit(IdentWarning::NotSettledAtStart) => {
            "The PV was moving before the DV first changed.".into()
        }
        DisturbanceWarning::Fit(w) => ident_warning(w).into(),
    }
}

fn feedforward_warning(w: &FeedforwardWarning, max_ratio: f64) -> String {
    match *w {
        FeedforwardWarning::ProcessReduced => {
            "The process model has two time constants; it was reduced to first order by the \
             half rule."
                .into()
        }
        FeedforwardWarning::DelayDeficit(s) => format!(
            "The disturbance reaches the PV {} sooner than the CV does. Feedforward cannot act \
             before the disturbance is measured, so the dead time is set to 0 and the \
             disturbance is only partly cancelled.",
            duration(s.get())
        ),
        FeedforwardWarning::LagRaised { wanted, used } => format!(
            "The disturbance path is fast (lag {}). The lag was raised to {} so that the \
             lead/lag ratio stays within {} and DV noise is kept off the valve.",
            duration(wanted.get()),
            duration(used.get()),
            num(max_ratio)
        ),
    }
}

/// Runs the analysis.
pub fn run_feedforward(job: &FeedforwardJob) -> Result<FeedforwardResult, String> {
    let started = Instant::now();
    let cfg = &job.config;
    job.model.validate().map_err(|e| e.to_string())?;
    lt_tuning::feedforward::check_process(&job.model).map_err(|e| e.to_string())?;
    let n = job.t.len();
    if n < 20 || job.pv.len() != n || job.cv.len() != n || job.dv.len() != n {
        return Err("select at least 20 samples with PV, CV and the disturbance".into());
    }
    let keep: Vec<usize> = (0..n)
        .filter(|&i| job.pv[i].is_finite() && job.cv[i].is_finite() && job.dv[i].is_finite())
        .collect();
    if keep.len() < 20 {
        return Err("too few samples without gaps".into());
    }
    let mut warnings = Vec::new();
    if keep.len() < n {
        warnings.push(format!(
            "{} samples with gaps were left out.",
            n - keep.len()
        ));
    }
    let times: Vec<Seconds> = keep.iter().map(|&i| Seconds::new(job.t[i])).collect();
    let raw_t: Vec<f64> = times.iter().map(|t| t.get()).collect();
    let base_dt = median_dt(&raw_t).ok_or("the time stamps do not advance")?;
    if !(base_dt.is_finite() && base_dt > 0.0) {
        return Err("invalid sample period".into());
    }
    let pct = |v: f64| job.dv_span.to_percent(Eu::new(v)).get();
    let res = |v: Vec<f64>| -> Result<Vec<f64>, String> {
        let s = Signal::new(times.clone(), v).map_err(|e| e.to_string())?;
        Ok(resample_linear(&s, Seconds::new(base_dt))
            .map_err(|e| e.to_string())?
            .values()
            .to_vec())
    };
    let pick = |x: &[f64]| keep.iter().map(|&i| x[i]).collect::<Vec<f64>>();
    let dv_start = job.dv[keep[0]];
    let dv_pct_raw: Vec<f64> = keep.iter().map(|&i| pct(job.dv[i])).collect();
    let dv_first_move = first_move(&raw_t, &dv_pct_raw);
    let (mut pv, mut cv, mut dv) = (
        res(pick(&job.pv))?,
        res(pick(&job.cv))?,
        res(keep.iter().map(|&i| pct(job.dv[i])).collect())?,
    );
    let mut dt = base_dt;
    if pv.len() > FF_CAP {
        let m = pv.len().div_ceil(FF_CAP);
        pv = block_average(&pv, m);
        cv = block_average(&cv, m);
        dv = block_average(&dv, m);
        dt *= m as f64;
        warnings.push(format!(
            "The window was averaged in blocks of {m} samples (period {}) to keep the fit fast.",
            duration(dt)
        ));
    }

    let gd = fit_disturbance(
        &DisturbanceData {
            dt: Seconds::new(dt),
            cv: &cv,
            pv: &pv,
            dv: &dv,
        },
        &job.model,
        ModelKind::Fopdt,
        &FitOptions::default(),
    )
    .map_err(|e| format!("the disturbance could not be fitted: {e}"))?;
    if !gd.usable() {
        let why: Vec<String> = gd
            .warnings
            .iter()
            .map(|w| disturbance_warning(*w))
            .collect();
        return Err(format!(
            "The disturbance model is not usable ({}). Record a larger or cleaner move of the \
             disturbance.",
            why.join(" ")
        ));
    }
    warnings.extend(gd.warnings.iter().map(|w| disturbance_warning(*w)));

    let d = design(&job.model, &gd.model, &job.options).map_err(|e| e.to_string())?;
    warnings.extend(
        d.warnings
            .iter()
            .map(|w| feedforward_warning(w, job.options.max_lead_lag_ratio)),
    );

    // Engineering units.
    let gain_eu = gain_to_eu(d.gain, job.dv_span, cfg.cv_span).get();
    let start_gain_eu = gain_to_eu(d.start_gain, job.dv_span, cfg.cv_span).get();
    let cv_unit = cfg.cv_unit.clone().unwrap_or_else(|| "%".into());
    let dv_unit = job.dv_unit.clone().unwrap_or_else(|| "DV units".into());

    // Simulation with the loop's own controller.
    let sample = if cfg.update_period.get() > 0.0 {
        cfg.update_period
    } else {
        Seconds::new(1.0)
    };
    let snap = cfg
        .controller
        .ok_or("the controller's current gains are not known")?;
    let gains = crate::analysis::current_gains(&snap)?;
    let action = required_action(&job.model);
    let (make, note): (Factory, Option<String>) =
        factory(cfg, Some(snap), gains, action, sample, job.u0)?;
    if let Some(n) = note {
        warnings.push(n);
    }
    let mut spec = FeedforwardSpec::for_models(&job.model, &gd.model, sample, job.y0, job.u0);
    if (job.u0.get() > 50.0 && d.gain.get() > 0.0) || (job.u0.get() <= 50.0 && d.gain.get() < 0.0) {
        // Keep the valve away from the limit it is nearer to: when a rise in
        // the DV would push the feedforward toward that limit, step the DV
        // down instead.
        spec.dv_step = Percent::new(-spec.dv_step.get());
    }
    let what_if = ff_what_if(&job.model, &gd.model, &d, &make, &spec)
        .map_err(|e| format!("the feedforward simulation failed: {e}"))?;

    // What limits the trust in the result, besides the fit itself.
    let mut capped = false;
    if cfg.kind == LoopKind::Ppid && cfg.cv_span.lo().get() != 0.0 {
        warnings.push(format!(
            "The CV span starts at {} {cv_unit}, not 0. How the PPID scales Inp_FF then is not \
             settled in the manual (VERIFY PPID-29): check the gain with a small DV move before \
             relying on it.",
            num(cfg.cv_span.lo().get())
        ));
        capped = true;
    }
    if !job.blocked.is_empty() {
        warnings.push(format!(
            "Loop health: {} failed on the Health tab. The disturbance fit assumes that the CV \
             is the valve position and that the PV shows the process, so a design from this \
             data is for information only.",
            job.blocked.join(", ")
        ));
        capped = true;
    }
    if !cfg.provenance.verified {
        warnings.push(
            "The loop configuration is not verified (docs/VERIFY.md): check the instruction's \
             members and units before relying on the gain."
                .into(),
        );
        capped = true;
    }
    if let (Some((_, end)), Some(m)) = (job.model_window, dv_first_move)
        && m < end
    {
        warnings.push(format!(
            "The process model was identified from data that includes the first move of the \
             disturbance (at {m:.0} s; the model window ends at {end:.0} s). The model absorbs part of the \
             disturbance and passes it into the disturbance model. Identify the model from \
             data before the disturbance moves."
        ));
        capped = true;
    }
    // This one is a standing disclosure, not a measurement: it does not
    // change the confidence, which covers the fit, the design and the items
    // above.
    warnings.insert(
        0,
        "The disturbance path was identified with the loop in automatic, so an error in the \
         process model passes into it. In the tests a 10 % error in the process gain left the \
         feedforward gain unchanged but moved the lag by about 20 %."
            .into(),
    );

    let steps = build_steps(
        job,
        &d,
        gain_eu,
        start_gain_eu,
        &cv_unit,
        &dv_unit,
        dv_start,
    );
    let confidence = if gd.warnings.is_empty() && d.warnings.is_empty() && !capped {
        Confidence::High
    } else {
        Confidence::Medium
    };
    Ok(FeedforwardResult {
        id: job.id,
        dv_name: job.dv_name.clone(),
        t0: raw_t[0],
        dt: Seconds::new(dt),
        gd,
        process: job.model,
        y0: job.y0.get(),
        u0: job.u0.get(),
        design: d,
        what_if,
        gain_eu,
        start_gain_eu,
        cv_unit,
        dv_unit,
        dv_start,
        confidence,
        warnings,
        steps,
        elapsed: started.elapsed(),
    })
}

/// The chain to build, in words.
fn build_steps(
    job: &FeedforwardJob,
    d: &FeedforwardDesign,
    gain_eu: f64,
    start_gain_eu: f64,
    cv_unit: &str,
    dv_unit: &str,
    dv_start: f64,
) -> Vec<String> {
    let mut v = vec![
        format!(
            "Take the measured disturbance {} and subtract its normal value (the record \
             started at {} {dv_unit}), so that the feedforward is zero at the normal \
             operating point.",
            job.dv_name,
            num(dv_start)
        ),
        format!(
            "Multiply by the gain: start with {} {cv_unit} per {dv_unit} (70 % of the computed \
             {} {cv_unit} per {dv_unit}) and raise it toward the computed value while you \
             watch the PV.",
            num(start_gain_eu),
            num(gain_eu)
        ),
    ];
    if d.dynamics_matter() {
        v.push(format!(
            "Pass the result through a lead-lag with lead {} and lag {}.",
            duration(d.lead.get()),
            duration(d.lag.get())
        ));
    } else {
        v.push(
            "The lead and the lag are close to equal, so the gain alone is enough: no lead-lag \
             is needed."
                .into(),
        );
    }
    if d.delay.get() > 0.0 {
        v.push(format!(
            "Delay the result by {} (a dead-time block; omit it if the delay is shorter than \
             one scan).",
            duration(d.delay.get())
        ));
    }
    v.push(match job.config.kind {
        LoopKind::Ppid => "Wire the result to Inp_FF of the PPID (in the CV's engineering units; \
             valid between minus and plus the CV span; VERIFY PPID-28 to PPID-30)."
            .into(),
        LoopKind::Pide => format!(
            "Wire the result to the FF input of the {}. Its units are not verified yet \
             (VERIFY PIDE-20): check the manual before using it.",
            instruction_name(job.config.kind)
        ),
        _ => format!(
            "The feedforward input of the {} is not in the verified list (docs/VERIFY.md): \
             check the manual for the instruction before building this.",
            instruction_name(job.config.kind)
        ),
    });
    v.push(
        "Put the loop in manual or make a small DV move first, and watch the CV with the \
         feedforward connected. Apply under site MOC."
            .into(),
    );
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use lt_comms::scenario::SimScenario;
    use lt_comms::sim::{DV_SIGNAL, SimSource};
    use lt_comms::source::ReadOnlySource;
    use lt_core::config::{SignalId, SignalKind};
    use lt_core::units::PercentPerPercent;

    /// Runs the built-in scenario for `n` periods and collects the columns.
    fn record(n: usize) -> (LoopConfig, Vec<f64>, Vec<f64>, Vec<f64>, Vec<f64>) {
        let sc = SimScenario::by_name("ff-disturbance").unwrap();
        let id = sc.loops[0].id.clone();
        let mut src = SimSource::deterministic(sc).unwrap();
        let cfg = src.read_loop_config(&id).unwrap();
        let sig = vec![
            SignalId::new(&id, SignalKind::Pv),
            SignalId::new(&id, SignalKind::Cv),
            SignalId::new(&id, SignalKind::Extra(DV_SIGNAL.into())),
        ];
        let (mut t, mut pv, mut cv, mut dv) = (vec![], vec![], vec![], vec![]);
        for k in 0..n {
            let s = src.read_samples(&sig).unwrap();
            t.push(k as f64 * 0.5);
            pv.push(s.get(&sig[0]).unwrap());
            cv.push(s.get(&sig[1]).unwrap());
            dv.push(s.get(&sig[2]).unwrap());
        }
        (cfg, t, pv, cv, dv)
    }

    fn job(model: ProcessModel) -> FeedforwardJob {
        let (cfg, t, pv, cv, dv) = record(6400);
        FeedforwardJob {
            id: 1,
            config: cfg,
            model,
            t,
            pv,
            cv,
            dv,
            dv_name: "FIC210.dv".into(),
            dv_span: EuSpan::percent(),
            dv_unit: Some("%".into()),
            y0: Percent::new(50.0),
            u0: Percent::new(50.0),
            options: FeedforwardOptions::default(),
            blocked: Vec::new(),
            model_window: None,
        }
    }

    fn fopdt(k: f64, tau: f64, theta: f64) -> ProcessModel {
        ProcessModel::Fopdt {
            k: PercentPerPercent::new(k),
            tau: Seconds::new(tau),
            theta: Seconds::new(theta),
        }
    }

    #[test]
    fn the_scenario_gives_the_designed_feedforward() {
        // Scenario truth: Kp 1.0, taup 10, thp 2; Kd 0.8, taud 6, thd 3. The
        // ideal filter is gain -0.8, lead 10 s, lag 6 s, dead time 1 s.
        let r = run_feedforward(&job(fopdt(1.0, 10.0, 2.0))).unwrap();
        let g = r.design.gain.get();
        assert!((g + 0.8).abs() < 0.8 * 0.10, "gain {g}");
        assert!((r.design.lead.get() - 10.0).abs() < 1e-9);
        assert!(
            (r.design.lag.get() - 6.0).abs() < 6.0 * 0.25,
            "lag {:?}",
            r.design.lag
        );
        assert!(
            (r.design.delay.get() - 1.0).abs() < 1.5,
            "delay {:?}",
            r.design.delay
        );
        // Spans are 0 to 100 for both, so the unit gain equals the % gain.
        assert!((r.gain_eu - g).abs() < 1e-9);
        assert!((r.start_gain_eu - 0.7 * g).abs() < 1e-9);
        assert!((r.dv_start - 40.0).abs() < 0.5, "dv start {}", r.dv_start);
        assert_eq!(r.confidence, Confidence::High, "{:?}", r.warnings);
        // The simulation: feedforward at the computed gain cuts the peak.
        let off = r.what_if.off().unwrap().peak_deviation.get();
        let on = r.what_if.at(1.0).unwrap().peak_deviation.get();
        assert!(on < 0.4 * off, "peak {on} against {off}");
        assert!(r.steps.iter().any(|s| s.contains("Inp_FF")));
        assert!(r.warnings.iter().any(
            |w| w.contains("process model passes") || w.contains("error in the process model")
        ));
    }

    #[test]
    fn the_report_carries_the_feedforward_section() {
        use crate::report::build::{Parts, build};
        use crate::report::{Meta, ReportData, ReportInput, html, write_report};
        let j = job(fopdt(1.0, 10.0, 2.0));
        let cfg = j.config.clone();
        let r = run_feedforward(&j).unwrap();
        let input = build(&Parts {
            meta: Meta {
                title: "Loop tuning report: FIC210".into(),
                engineer: "Test".into(),
                generated: "2026-12-17 00:00:00".into(),
                app_version: "test".into(),
                exe_sha256: None,
                source: "simulation".into(),
            },
            identity: None,
            config: &cfg,
            health: None,
            test: Vec::new(),
            model: None,
            tune: None,
            rules: Vec::new(),
            before: None,
            applied: None,
            verify: None,
            feedforward: Some(&r),
            notes: String::new(),
        });
        let s = input.feedforward.as_ref().unwrap();
        assert!(s.design.iter().any(|d| d.label == "Gain Kff"));
        assert_eq!(s.what_if.len(), 4, "off and three fractions");
        assert!(s.steps.iter().any(|x| x.contains("Inp_FF")));
        let page = html::render(&input);
        assert!(page.contains("id=\"feedforward\""));
        assert!(page.matches("<svg ").count() >= 2);
        assert!(page.contains("Advisory only. Verify and apply under site MOC."));
        assert!(page.contains("judgement values"), "caveat missing");
        // The workbook is written with the extra sheet.
        let dir = std::env::temp_dir().join(format!("lt-report-ff-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let data = ReportData {
            t: vec![0.0, 1.0],
            sp: vec![50.0; 2],
            pv: vec![50.0; 2],
            cv: vec![50.0; 2],
            mode: None,
        };
        let out = write_report(&dir, "ff", &input, &data, true).unwrap();
        assert!(out.xlsx.is_some());
        let _ = std::fs::remove_dir_all(&dir);
        // A report input saved before the feedforward section existed still
        // loads, with no section.
        let mut v = serde_json::to_value(&input).unwrap();
        v.as_object_mut().unwrap().remove("feedforward");
        let old: ReportInput = serde_json::from_value(v).unwrap();
        assert!(old.feedforward.is_none());
    }

    #[test]
    fn confidence_falls_when_the_data_or_the_model_window_cannot_be_trusted() {
        let model = fopdt(1.0, 10.0, 2.0);
        // The scenario's disturbance first moves at 1200 s.
        let mut ok = job(model);
        ok.model_window = Some((0.0, 1150.0));
        let r = run_feedforward(&ok).unwrap();
        assert_eq!(r.confidence, Confidence::High, "{:?}", r.warnings);
        assert!(
            r.warnings[0].contains("passes into it"),
            "the standing disclosure comes first"
        );

        let mut late = job(model);
        late.model_window = Some((0.0, 3000.0));
        let r = run_feedforward(&late).unwrap();
        assert_eq!(r.confidence, Confidence::Medium);
        assert!(r.warnings.iter().any(|w| w.contains("first move")));

        let mut sick = job(model);
        sick.blocked = vec!["Valve stiction".into()];
        let r = run_feedforward(&sick).unwrap();
        assert_eq!(r.confidence, Confidence::Medium);
        assert!(r.warnings.iter().any(|w| w.contains("Valve stiction")));

        let mut unverified = job(model);
        unverified.config.provenance.verified = false;
        let r = run_feedforward(&unverified).unwrap();
        assert_eq!(r.confidence, Confidence::Medium);
        assert!(r.warnings.iter().any(|w| w.contains("not verified")));

        let mut ppid = job(model);
        ppid.config.cv_span = EuSpan::new(Eu::new(10.0), Eu::new(110.0)).unwrap();
        let r = run_feedforward(&ppid).unwrap();
        assert_eq!(r.confidence, Confidence::Medium);
        assert!(r.warnings.iter().any(|w| w.contains("PPID-29")));
    }

    #[test]
    fn the_first_move_of_the_disturbance_is_found() {
        let t: Vec<f64> = (0..100).map(f64::from).collect();
        let mut dv = vec![40.0; 100];
        assert_eq!(first_move(&t, &dv), None);
        dv[60..].fill(45.0);
        assert_eq!(first_move(&t, &dv), Some(60.0));
        dv = vec![40.0; 100];
        dv[30] = 40.9;
        assert_eq!(first_move(&t, &dv), None, "under 1 % of span is not a move");
    }

    #[test]
    fn a_disturbance_that_never_moved_is_refused() {
        let mut j = job(fopdt(1.0, 10.0, 2.0));
        j.dv = vec![40.0; j.t.len()];
        let e = run_feedforward(&j).unwrap_err();
        assert!(e.contains("disturbance"), "{e}");
    }

    #[test]
    fn short_or_gappy_data_is_refused() {
        let mut j = job(fopdt(1.0, 10.0, 2.0));
        j.t.truncate(10);
        assert!(run_feedforward(&j).is_err());
        let mut j = job(fopdt(1.0, 10.0, 2.0));
        for v in j.dv.iter_mut().skip(30) {
            *v = f64::NAN;
        }
        assert!(run_feedforward(&j).is_err());
    }

    #[test]
    fn an_integrating_process_is_refused_with_a_reason() {
        let m = ProcessModel::Ipdt {
            ki: lt_core::units::IntegratingGain::new(0.1),
            theta: Seconds::new(2.0),
        };
        let e = run_feedforward(&job(m)).unwrap_err();
        assert!(e.contains("integrating"), "{e}");
    }

    #[test]
    fn a_dv_in_engineering_units_gives_the_gain_in_those_units() {
        // The same record with the DV expressed on a 0 to 250 span: the gain
        // per DV unit shrinks by 250/100 and the percent gain is unchanged.
        let mut j = job(fopdt(1.0, 10.0, 2.0));
        j.dv = j.dv.iter().map(|v| v * 2.5).collect();
        j.dv_span = EuSpan::new(Eu::new(0.0), Eu::new(250.0)).unwrap();
        j.dv_unit = Some("m3/h".into());
        let r = run_feedforward(&j).unwrap();
        let g = r.design.gain.get();
        assert!((g + 0.8).abs() < 0.8 * 0.10, "gain {g}");
        assert!((r.gain_eu - g / 2.5).abs() < 1e-9, "{} {}", r.gain_eu, g);
        assert!(r.steps.iter().any(|s| s.contains("m3/h")));
    }
}
