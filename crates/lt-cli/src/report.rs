//! `loopadvisor-cli report`: the headless version of the GUI workflow on a
//! simulation scenario or a recorded session (SPEC §16, §17): record the
//! loop, identify a model from the data before any gain change, tune,
//! detect a gain change from the configuration reads, verify the response
//! to the first setpoint step after it, and write the MOC report. If the
//! source has a measured disturbance for the loop (the signal `dv`, in % of
//! its span), the feedforward advisor runs too.

use anyhow::{Context, Result, anyhow, bail};
use lt_comms::sim::DV_SIGNAL;
use lt_comms::{ReadOnlySource, SourceError};
use lt_core::config::{ControllerIdentity, InstructionGains, LoopConfig, SignalId, SignalKind};
use lt_core::span::EuSpan;
use lt_core::units::{Eu, Percent};
use lt_diag::input::{DiagThresholds, LoopData};
use lt_diag::verify::VerifyThresholds;
use lt_report::analysis::{
    IdentJob, Method, Structure, TuneChoice, TuneJob, describe_model, run_identify, run_tune,
};
use lt_report::feedforward::{FeedforwardJob, FeedforwardResult, first_move, run_feedforward};
use lt_report::fmt::{duration, num};
use lt_report::report::build::{Parts, build, rules_considered, utc_text, windows_user};
use lt_report::report::{Meta, ReportData, Row, write_report};
use lt_report::sha256::file_sha256_hex;
use lt_report::verify::{AppliedRecord, BeforeRecord, HowApplied, VerifyJob, Window, run_verify};
use lt_tuning::envelope::ModelErrors;
use lt_tuning::feedforward::FeedforwardOptions;
use lt_tuning::presets::Speed;
use std::path::PathBuf;
use std::time::SystemTime;

/// Command-line options of `report`.
#[derive(Debug, Clone, PartialEq)]
pub struct Options {
    /// Where the data comes from, described for the report.
    pub source_text: String,
    /// Seconds of data to record.
    pub seconds: f64,
    /// Loop to report on (the first one if `None`).
    pub loop_id: Option<String>,
    /// Output folder.
    pub out: PathBuf,
    /// Engineer's name (the Windows user if `None`).
    pub engineer: Option<String>,
    /// Also write the XLSX workbook.
    pub xlsx: bool,
}

/// One loop recorded from a source, split at the first gain change.
struct Recording {
    cfg: LoopConfig,
    identity: ControllerIdentity,
    before: Window,
    after: Window,
    /// The gains found after the change and when, if the config changed.
    change: Option<(f64, InstructionGains)>,
    /// The measured disturbance of the whole record (before and after), in
    /// its own units, if the source has one for this loop.
    dv: Option<Vec<f64>>,
}

fn record(
    mut src: Box<dyn ReadOnlySource>,
    loop_id: Option<&str>,
    seconds: f64,
) -> Result<Recording> {
    let loops = src.list_loops()?;
    let id = match loop_id {
        Some(want) => loops
            .iter()
            .find(|l| l.id.0 == want)
            .ok_or_else(|| anyhow!("no loop '{want}' in the source"))?
            .id
            .clone(),
        None => loops
            .first()
            .ok_or_else(|| anyhow!("the source has no loops"))?
            .id
            .clone(),
    };
    let cfg = src.read_loop_config(&id)?;
    let identity = src.identity()?;
    let base: Vec<SignalId> = [SignalKind::Pv, SignalKind::Sp, SignalKind::Cv]
        .into_iter()
        .map(|k| SignalId::new(&id, k))
        .collect();
    let mode_sig = SignalId::new(&id, SignalKind::Mode);
    let dv_sig = SignalId::new(&id, SignalKind::Extra(DV_SIGNAL.into()));
    let with = |extra: &[&SignalId]| -> Vec<SignalId> {
        base.iter().chain(extra.iter().copied()).cloned().collect()
    };
    // Ask for the optional signals first; a source without them says so and
    // the next, shorter list is tried (a refusal does not advance a source).
    let mut chosen = None;
    for candidate in [
        with(&[&mode_sig, &dv_sig]),
        with(&[&mode_sig]),
        with(&[&dv_sig]),
        with(&[]),
    ] {
        match src.read_samples(&candidate) {
            Ok(s) => {
                chosen = Some((candidate, s));
                break;
            }
            Err(SourceError::UnknownSignal(_)) => continue,
            Err(e) => return Err(e.into()),
        }
    }
    let (signals, first) =
        chosen.ok_or_else(|| anyhow!("the source has no PV, SP and CV for loop '{id}'"))?;
    let has_mode = signals.contains(&mode_sig);
    let i_dv = signals.iter().position(|s| *s == dv_sig);
    let mut dv_all: Vec<f64> = Vec::new();
    let g0 = cfg.controller.map(|c| c.gains);
    let mut change: Option<(f64, InstructionGains)> = None;
    let mut before = Window {
        mode: has_mode.then(Vec::new),
        ..Window::default()
    };
    let mut after = before.clone();
    let push = |w: &mut Window, s: &lt_core::config::Sample| {
        w.t.push(s.t.get());
        w.pv.push(cfg.pv_span.to_percent(Eu::new(s.values[0].1)).get());
        w.sp.push(cfg.pv_span.to_percent(Eu::new(s.values[1].1)).get());
        w.cv.push(cfg.cv_span.to_percent(Eu::new(s.values[2].1)).get());
        if let Some(m) = &mut w.mode {
            m.push(s.values[3].1);
        }
    };
    let mut k = 0u64;
    let mut sample = Some(first);
    while let Some(s) = sample.take() {
        if s.t.get() > seconds {
            break;
        }
        // The configuration is read every 10 samples, the way a live source
        // reads it on a slow cycle.
        if change.is_none() && k.is_multiple_of(10) {
            let now = src.read_loop_config(&id)?;
            if let (Some(g), Some(c)) = (g0, now.controller)
                && g != c.gains
            {
                change = Some((s.t.get(), c.gains));
            }
        }
        push(
            if change.is_some() {
                &mut after
            } else {
                &mut before
            },
            &s,
        );
        if let Some(i) = i_dv {
            dv_all.push(s.values[i].1);
        }
        k += 1;
        sample = match src.read_samples(&signals) {
            Ok(s) => Some(s),
            Err(SourceError::EndOfData) => None,
            Err(e) => return Err(e.into()),
        };
    }
    Ok(Recording {
        cfg,
        identity,
        before,
        after,
        change,
        dv: i_dv.map(|_| dv_all),
    })
}

/// Runs the workflow and writes the report. Returns the text printed to the
/// user.
pub fn run(src: Box<dyn ReadOnlySource>, o: &Options) -> Result<String> {
    let rec = record(src, o.loop_id.as_deref(), o.seconds)?;
    let cfg = &rec.cfg;
    let b = &rec.before;
    if b.t.len() < 100 {
        bail!(
            "only {} samples before any gain change; record more",
            b.t.len()
        );
    }

    // With a measured disturbance, the model is identified from the data
    // before its first move, so that the disturbance does not bias the fit.
    let full_t: Vec<f64> = b.t.iter().chain(&rec.after.t).copied().collect();
    let dv_move = rec.dv.as_deref().and_then(|dv| first_move(&full_t, dv));
    let mut n_id = b.t.len();
    let mut ff_note: Option<String> = None;
    if let Some(t) = dv_move {
        let n = b.t.iter().take_while(|&&x| x < t - 10.0).count();
        if n >= 100 {
            n_id = n;
        } else {
            // The model comes from all the data before the gain change, and
            // the feedforward is left out instead of the whole report.
            ff_note = Some(format!(
                "only {n} samples before the disturbance first moved, too few to identify the process model"
            ));
        }
    }
    let head = |x: &[f64]| x[..n_id].to_vec();

    // Model from the data before the change.
    let ident = run_identify(&IdentJob {
        id: 1,
        config: cfg.clone(),
        t: head(&b.t),
        sp: head(&b.sp),
        pv: head(&b.pv),
        cv: head(&b.cv),
        mode: b.mode.as_deref().map(head),
        method: Method::Auto,
        structure: Structure::Auto,
    })
    .map_err(|e| anyhow!("identification failed: {e}"))?;
    let fit = ident
        .fits
        .get(ident.best)
        .ok_or_else(|| anyhow!("identification gave no model"))?;

    // Tuning proposal at the last operating point before the change.
    let tail =
        |x: &[f64]| x[x.len().saturating_sub(10)..].iter().sum::<f64>() / x.len().min(10) as f64;
    let (y0, u0) = (tail(&b.sp[..n_id]), tail(&b.cv[..n_id]));
    let job = TuneJob {
        id: 2,
        config: cfg.clone(),
        model: fit.model,
        choice: TuneChoice::Preset(Speed::Medium),
        y0: Percent::new(y0),
        u0: Percent::new(u0),
        errors: ModelErrors::default(),
        band: 0.02,
    };
    let tune = run_tune(&job).map_err(|e| anyhow!("tuning failed: {e}"))?;
    let rules = rules_considered(&job, tune.rule);

    // Health of the loop before the change.
    let th = DiagThresholds::default();
    let data = LoopData {
        config: cfg,
        t: &b.t,
        pv: &b.pv,
        sp: &b.sp,
        cv: &b.cv,
        mode: b.mode.as_deref(),
        model: Some(&fit.model),
        gains: None,
    };
    let health = lt_diag::diagnose(&[data], &th);
    let loop_health = health
        .loops
        .first()
        .ok_or_else(|| anyhow!("the data cannot be analysed: {:?}", health.skipped))?;

    // Verify, if the gains changed.
    let t_end = b.t.last().copied().unwrap_or(0.0);
    let (before_rec, applied, vout) = match rec.change {
        Some((at, gains)) => {
            let before_rec = BeforeRecord {
                loop_id: cfg.id.0.clone(),
                at: t_end,
                model: fit.model,
                model_text: describe_model(&fit.model),
                choice_text: "medium preset (recorded by the command-line run)".into(),
                current: cfg.controller.map(|c| c.gains),
                proposed: tune_gains(&tune, cfg),
                window: (b.t[0], t_end),
            };
            let applied = AppliedRecord {
                how: HowApplied::Detected,
                at,
                gains,
            };
            let out = run_verify(&VerifyJob {
                id: 3,
                config: cfg.clone(),
                model: fit.model,
                applied: gains,
                before: rec.before.clone(),
                after: rec.after.clone(),
                min_step_pct: 1.0,
                diag: th.clone(),
                verify: VerifyThresholds::default(),
            })
            .map_err(|e| anyhow!("verification failed: {e}"))?;
            (Some(before_rec), Some(applied), Some(out))
        }
        None => (None, None, None),
    };

    // Feedforward from the measured disturbance, if the source has one.
    let ff: Option<FeedforwardResult> = match (&rec.dv, dv_move) {
        (Some(_), Some(_)) if ff_note.is_some() => None,
        (Some(dv), Some(_)) => {
            let join = |a: &[f64], c: &[f64]| -> Vec<f64> { a.iter().chain(c).copied().collect() };
            match run_feedforward(&FeedforwardJob {
                id: 4,
                config: cfg.clone(),
                model: fit.model,
                t: full_t.clone(),
                pv: join(&b.pv, &rec.after.pv),
                cv: join(&b.cv, &rec.after.cv),
                dv: dv.clone(),
                dv_name: format!("{}.{DV_SIGNAL}", cfg.id),
                dv_span: EuSpan::percent(),
                dv_unit: Some("%".into()),
                y0: Percent::new(y0),
                u0: Percent::new(u0),
                options: FeedforwardOptions::default(),
                blocked: loop_health
                    .gate()
                    .iter()
                    .map(|g| g.label().to_owned())
                    .collect(),
                model_window: Some((b.t[0], b.t[n_id - 1])),
            }) {
                Ok(r) => Some(r),
                Err(e) => {
                    ff_note = Some(e);
                    None
                }
            }
        }
        (Some(_), None) => {
            ff_note = Some("the measured disturbance never moved".into());
            None
        }
        (None, _) => None,
    };

    let exe = std::env::current_exe()
        .ok()
        .and_then(|p| file_sha256_hex(&p).ok());
    let meta = Meta {
        title: format!("Loop tuning report: {}", cfg.id),
        engineer: o.engineer.clone().unwrap_or_else(windows_user),
        generated: utc_text(SystemTime::now()),
        app_version: env!("CARGO_PKG_VERSION").into(),
        exe_sha256: exe,
        source: o.source_text.clone(),
    };
    let input = build(&Parts {
        meta,
        identity: Some(&rec.identity),
        config: cfg,
        health: Some((
            loop_health,
            format!("{:.0} s to {:.0} s, before any gain change", b.t[0], t_end),
        )),
        test: vec![
            Row::new("Window", format!("{:.0} s to {:.0} s", b.t[0], t_end)),
            Row::new("Samples", b.t.len().to_string()),
        ],
        model: Some((&ident, ident.best)),
        tune: Some(&tune),
        rules,
        before: before_rec.as_ref(),
        applied: applied.as_ref(),
        verify: vout.as_ref(),
        feedforward: ff.as_ref(),
        notes: String::new(),
    });
    let data = ReportData {
        t: b.t.clone(),
        sp: b.sp.clone(),
        pv: b.pv.clone(),
        cv: b.cv.clone(),
        mode: b.mode.clone(),
    };
    let base = format!("{}-report", cfg.id);
    let out = write_report(&o.out, &base, &input, &data, o.xlsx)
        .with_context(|| format!("cannot write the report to {}", o.out.display()))?;
    let mut text = String::from("Advisory only. Verify and apply under site MOC.\n");
    text.push_str(&format!(
        "Loop {}: model {}\n",
        cfg.id,
        describe_model(&fit.model)
    ));
    if let Some(r) = vout.as_ref().and_then(|v| v.result.as_ref()) {
        text.push_str(&format!(
            "Verification: {} ({})\n",
            r.verdict.label(),
            r.summary
        ));
    } else if rec.change.is_some() {
        text.push_str("Verification: no setpoint step after the gain change\n");
    } else {
        text.push_str("Verification: no gain change detected\n");
    }
    if let Some(r) = &ff {
        text.push_str(&format!(
            "Feedforward: gain {} {} per {}, lead {}, lag {}, dead time {} (confidence {})\n",
            num(r.gain_eu),
            r.cv_unit,
            r.dv_unit,
            duration(r.design.lead.get()),
            duration(r.design.lag.get()),
            duration(r.design.delay.get()),
            r.confidence.label()
        ));
    } else if let Some(n) = &ff_note {
        text.push_str(&format!("Feedforward: not available ({n})\n"));
    }
    for f in out.files() {
        text.push_str(&format!("Wrote {}\n", f.display()));
    }
    text.push_str(&format!("HTML SHA-256 {}\n", out.html_sha256));
    Ok(text)
}

/// The instruction gains of the proposal (for the record).
fn tune_gains(t: &lt_report::analysis::TuneResult, cfg: &LoopConfig) -> InstructionGains {
    lt_report::analysis::instruction_gains(cfg, &t.proposed.gains).unwrap_or_else(|_| {
        cfg.controller.map_or_else(
            || InstructionGains::PidDependent {
                kc: lt_core::units::PercentPerPercent::new(0.0),
                ti: lt_core::units::Minutes::new(0.0),
                td: lt_core::units::Minutes::new(0.0),
            },
            |c| c.gains,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use lt_comms::{SimScenario, SimSource};

    fn options(dir: &std::path::Path, seconds: f64) -> Options {
        Options {
            source_text: "test".into(),
            seconds,
            loop_id: None,
            out: dir.to_path_buf(),
            engineer: Some("Test <Engineer>".into()),
            xlsx: true,
        }
    }

    fn temp(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("lt-cli-report-{}-{name}", std::process::id()))
    }

    #[test]
    fn retune_scenario_gives_a_verified_report() {
        let dir = temp("retune");
        let src =
            Box::new(SimSource::deterministic(SimScenario::by_name("retune").unwrap()).unwrap());
        let text = run(src, &options(&dir, 4800.0)).unwrap();
        assert!(text.starts_with("Advisory only. Verify and apply under site MOC."));
        assert!(text.contains("Verification: As predicted"), "{text}");
        let html = std::fs::read_to_string(dir.join("FIC112-report.html")).unwrap();
        assert!(html.contains("Applied gains") && html.contains("detected from the controller"));
        assert!(html.contains("Test &lt;Engineer&gt;") && !html.contains("<Engineer>"));
        assert!(dir.join("FIC112-report.csv").exists() && dir.join("FIC112-report.xlsx").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_measured_disturbance_gives_a_feedforward_section() {
        let dir = temp("ff");
        let src = Box::new(
            SimSource::deterministic(SimScenario::by_name("ff-disturbance").unwrap()).unwrap(),
        );
        let text = run(src, &options(&dir, 3300.0)).unwrap();
        assert!(text.contains("Feedforward: gain -0."), "{text}");
        let html = std::fs::read_to_string(dir.join("FIC210-report.html")).unwrap();
        assert!(
            html.contains("id=\"feedforward\"") && html.contains("Inp_FF"),
            "no section"
        );
        assert!(html.contains("Advisory only. Verify and apply under site MOC."));
        assert!(html.contains("Disturbance model on the recorded data"));
        assert!(dir.join("FIC210-report.xlsx").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_report_without_a_disturbance_has_no_feedforward_section() {
        let dir = temp("noff");
        let src = Box::new(
            SimSource::deterministic(SimScenario::by_name("clean-flow").unwrap()).unwrap(),
        );
        let text = run(src, &options(&dir, 3000.0)).unwrap();
        assert!(!text.contains("Feedforward"), "{text}");
        let html = std::fs::read_to_string(dir.join("FIC110-report.html")).unwrap();
        assert!(!html.contains("id=\"feedforward\""));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scenario_without_a_gain_change_reports_without_verification() {
        let dir = temp("nochange");
        let src = Box::new(
            SimSource::deterministic(SimScenario::by_name("clean-flow").unwrap()).unwrap(),
        );
        let text = run(src, &options(&dir, 3000.0)).unwrap();
        assert!(text.contains("no gain change detected"), "{text}");
        let html = std::fs::read_to_string(dir.join("FIC110-report.html")).unwrap();
        assert!(!html.contains("id=\"verify\"") && !html.contains("id=\"applied\""));
        assert!(html.contains("id=\"recommendation\""));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unknown_loop_and_short_data_are_errors() {
        let dir = temp("err");
        let src =
            || Box::new(SimSource::deterministic(SimScenario::by_name("retune").unwrap()).unwrap());
        let mut o = options(&dir, 4800.0);
        o.loop_id = Some("NOPE".into());
        assert!(run(src(), &o).unwrap_err().to_string().contains("NOPE"));
        let e = run(src(), &options(&dir, 10.0)).unwrap_err().to_string();
        assert!(e.contains("samples before any gain change"), "{e}");
    }
}
