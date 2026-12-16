//! `loopadvisor-cli diagnose`: batch loop-health diagnostics on a simulation
//! scenario or a recorded session (SPEC §9, §17).

use anyhow::{Result, bail};
use lt_comms::{ReadOnlySource, ReplaySource, SimScenario, SimSource, SourceError};
use lt_core::config::{LoopConfig, SignalId, SignalKind};
use lt_core::units::Eu;
use lt_diag::health::{HealthReport, diagnose};
use lt_diag::{CurrentGains, DiagThresholds, LoopData};
use lt_sim::logix::snapshot::{pid_gains, velocity_gains};
use lt_sim::process::ProcessModel;
use lt_tuning::logix;

/// One loop's signals in % of span.
#[derive(Debug, Clone)]
pub struct Series {
    /// Configuration.
    pub config: LoopConfig,
    /// PV, % of PV span.
    pub pv: Vec<f64>,
    /// SP, % of PV span.
    pub sp: Vec<f64>,
    /// CV, % of CV span.
    pub cv: Vec<f64>,
    /// Mode codes, if recorded.
    pub mode: Option<Vec<f64>>,
    /// Process model, if known.
    pub model: Option<ProcessModel>,
}

/// Everything read from a source.
#[derive(Debug, Clone)]
pub struct Collected {
    /// Sample times, seconds.
    pub t: Vec<f64>,
    /// Loops.
    pub loops: Vec<Series>,
}

/// Runs a scenario for `seconds` of simulated time. The scenario's true
/// process models are used as the identified models.
pub fn collect_sim(sc: SimScenario, seconds: f64) -> Result<Collected> {
    let models: Vec<ProcessModel> = sc.loops.iter().map(|l| l.process).collect();
    let n = (seconds / sc.dt.get()).ceil() as u64;
    let src = SimSource::deterministic(sc)?.with_limit(n);
    collect(Box::new(src), Some(models))
}

/// Reads a whole session file.
pub fn collect_session(file: &str) -> Result<Collected> {
    let src = ReplaySource::open_session(file)?;
    collect(Box::new(src), None)
}

fn collect(
    mut src: Box<dyn ReadOnlySource>,
    models: Option<Vec<ProcessModel>>,
) -> Result<Collected> {
    let loops = src.list_loops()?;
    let mut signals: Vec<SignalId> = Vec::new();
    for l in &loops {
        for k in [
            SignalKind::Pv,
            SignalKind::Sp,
            SignalKind::Cv,
            SignalKind::Mode,
        ] {
            signals.push(SignalId::new(&l.id, k));
        }
    }
    // Replay sources may lack some columns: keep only those they have.
    let probe = src.read_samples(&signals);
    let (signals, first) = match probe {
        Ok(s) => (signals, s),
        Err(SourceError::UnknownSignal(_)) => {
            let have: Vec<SignalId> = signals
                .into_iter()
                .filter(|s| s.kind != SignalKind::Mode)
                .collect();
            let s = src.read_samples(&have)?;
            (have, s)
        }
        Err(e) => return Err(e.into()),
    };
    let mut t = vec![first.t.get()];
    let mut rows = vec![first.values.iter().map(|(_, v)| *v).collect::<Vec<f64>>()];
    loop {
        match src.read_samples(&signals) {
            Ok(s) => {
                t.push(s.t.get());
                rows.push(s.values.iter().map(|(_, v)| *v).collect());
            }
            Err(SourceError::EndOfData) => break,
            Err(e) => return Err(e.into()),
        }
    }
    let mut out = Vec::new();
    for (i, l) in loops.iter().enumerate() {
        let config = src.read_loop_config(&l.id)?;
        let col = |k: SignalKind| {
            signals
                .iter()
                .position(|s| s.loop_id == l.id && s.kind == k)
        };
        let (Some(pv), Some(sp), Some(cv)) = (
            col(SignalKind::Pv),
            col(SignalKind::Sp),
            col(SignalKind::Cv),
        ) else {
            continue;
        };
        let pvs = config.pv_span;
        let cvs = config.cv_span;
        out.push(Series {
            pv: rows
                .iter()
                .map(|r| pvs.to_percent(Eu::new(r[pv])).get())
                .collect(),
            sp: rows
                .iter()
                .map(|r| pvs.to_percent(Eu::new(r[sp])).get())
                .collect(),
            cv: rows
                .iter()
                .map(|r| cvs.to_percent(Eu::new(r[cv])).get())
                .collect(),
            mode: col(SignalKind::Mode).map(|m| rows.iter().map(|r| r[m]).collect()),
            model: models.as_ref().and_then(|m| m.get(i).copied()),
            config,
        });
    }
    if out.is_empty() {
        bail!("no loop has PV, SP and CV recorded");
    }
    Ok(Collected { t, loops: out })
}

/// The ideal-form gains of a loop's current tuning, if known.
pub fn gains(c: &LoopConfig) -> Option<CurrentGains> {
    let snap = c.controller.as_ref()?;
    if let Some(v) = velocity_gains(&snap.gains) {
        logix::from_velocity(&v).ok()
    } else {
        pid_gains(&snap.gains).and_then(|p| logix::from_pid(&p).ok())
    }
}

/// Diagnoses every loop.
pub fn run(c: &Collected, th: &DiagThresholds) -> HealthReport {
    let data: Vec<LoopData> = c
        .loops
        .iter()
        .map(|s| LoopData {
            config: &s.config,
            t: &c.t,
            pv: &s.pv,
            sp: &s.sp,
            cv: &s.cv,
            mode: s.mode.as_deref(),
            model: s.model.as_ref(),
            gains: gains(&s.config),
        })
        .collect();
    diagnose(&data, th)
}

/// Prints the report as text.
pub fn print(rep: &HealthReport, only: Option<&str>) {
    println!("Advisory only. Verify and apply under site MOC.\n");
    for (rank, l) in rep.loops.iter().enumerate() {
        if only.is_some_and(|o| o != l.id.0) {
            continue;
        }
        println!(
            "#{} {}  health {:.0}/100 (confidence {:.0} %){}",
            rank + 1,
            l.id,
            l.score,
            100.0 * l.confidence,
            if l.gate().is_empty() {
                String::new()
            } else {
                "  FIX THIS FIRST".into()
            }
        );
        for r in &l.results {
            println!(
                "  {:<26} {:<7} {}",
                r.id.label(),
                r.status.label(),
                r.explanation
            );
            if let Some(a) = &r.recommended_action
                && r.status != lt_core::diag::DiagStatus::Ok
            {
                println!("  {:<26} {:<7} → {a}", "", "");
            }
        }
        println!();
    }
    for g in &rep.groups {
        println!(
            "Common oscillation {:.1} s: {} (likely source {}: {}).",
            g.period_s,
            g.members
                .iter()
                .map(|m| m.0.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            g.members[0],
            g.reason
        );
    }
    for s in &rep.skipped {
        println!("{}: skipped ({})", s.id, s.reason);
    }
}

/// The report as JSON: loops in rank order with their results.
pub fn to_json(rep: &HealthReport) -> serde_json::Value {
    serde_json::json!({
        "advisory": "Advisory only. Verify and apply under site MOC.",
        "loops": rep.loops.iter().map(|l| serde_json::json!({
            "id": l.id,
            "score": l.score,
            "confidence": l.confidence,
            "gate": l.gate(),
            "results": l.results,
        })).collect::<Vec<_>>(),
        "groups": rep.groups.iter().map(|g| serde_json::json!({
            "period_s": g.period_s,
            "members": g.members,
            "reason": g.reason,
        })).collect::<Vec<_>>(),
        "skipped": rep.skipped.iter().map(|s| serde_json::json!({
            "id": s.id, "reason": s.reason,
        })).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use lt_core::diag::{DiagId, DiagStatus};
    use serde_json::Value;

    /// The M4 acceptance matrix in `testdata/diag/expected.json`: every
    /// single-fault scenario fires its target checks (at least Warn), the
    /// clean scenario fires none, the injected causes show in the metrics, and
    /// no result claims its reference was checked. Each scenario runs with
    /// several seeds; the cross-fire matrix of the first seed and the hit
    /// counts are printed (run with `--nocapture`).
    #[test]
    fn acceptance_matrix() {
        let spec: Value =
            serde_json::from_str(include_str!("../../../testdata/diag/expected.json")).unwrap();
        let seeds = spec["seeds"].as_u64().unwrap();
        let cases = spec["scenarios"].as_array().unwrap();
        let reports: Vec<Vec<HealthReport>> = std::thread::scope(|s| {
            let handles: Vec<_> = cases
                .iter()
                .map(|c| {
                    s.spawn(move || {
                        let name = c["scenario"].as_str().unwrap();
                        let seconds = c["seconds"].as_f64().unwrap();
                        (0..seeds)
                            .map(|k| {
                                let mut sc = SimScenario::by_name(name).unwrap();
                                sc.seed += k;
                                run(
                                    &collect_sim(sc, seconds).unwrap(),
                                    &DiagThresholds::default(),
                                )
                            })
                            .collect()
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });

        let mut failures = Vec::new();
        println!("Cross-fire matrix, seed 0 (W = Warn, F = Fail, ? = Unknown, . = OK):");
        let head: Vec<String> = DiagId::ALL
            .iter()
            .map(|id| format!("{id:?}").chars().take(4).collect())
            .collect();
        println!("{:<22}{:<8}{}", "scenario", "loop", head.join(" "));
        let fired = |l: &lt_diag::LoopHealth, id: DiagId| {
            matches!(
                l.get(id).map(|r| r.status),
                Some(DiagStatus::Warn | DiagStatus::Fail)
            )
        };
        for (c, reps) in cases.iter().zip(&reports) {
            let name = c["scenario"].as_str().unwrap();
            for l in &reps[0].loops {
                let cells: Vec<String> = l
                    .results
                    .iter()
                    .map(|r| {
                        let m = match r.status {
                            DiagStatus::Ok => ".",
                            DiagStatus::Warn => "W",
                            DiagStatus::Fail => "F",
                            DiagStatus::Unknown => "?",
                        };
                        format!("{m:<4}")
                    })
                    .collect();
                println!("{:<22}{:<8}{}", name, l.id.0, cells.join(" "));
            }
            let mut hits = 0;
            let mut expected = 0;
            for (k, rep) in reps.iter().enumerate() {
                // References are not checked against the originals yet.
                for l in &rep.loops {
                    for r in &l.results {
                        if r.reference.as_ref().is_some_and(|x| x.checked) {
                            failures.push(format!(
                                "{name}/{}: {:?} claims a checked reference",
                                l.id, r.id
                            ));
                        }
                    }
                }
                if c["quiet"].as_bool() == Some(true) {
                    for l in &rep.loops {
                        for id in DiagId::ALL {
                            if fired(l, id) {
                                failures.push(format!(
                                    "{name}/{} seed {k}: {id:?} fires on a clean loop",
                                    l.id
                                ));
                            }
                        }
                    }
                }
                for e in c["expect"].as_array().into_iter().flatten() {
                    let id = e["loop"].as_str().unwrap();
                    let Some(l) = rep.loops.iter().find(|l| l.id.0 == id) else {
                        failures.push(format!("{name}: loop {id} missing"));
                        continue;
                    };
                    for check in e["checks"].as_array().unwrap() {
                        let want: DiagId = serde_json::from_value(check.clone()).unwrap();
                        expected += 1;
                        if fired(l, want) {
                            hits += 1;
                        } else {
                            failures.push(format!(
                                "{name}/{id} seed {k}: {want:?} is {:?}, want Warn or Fail",
                                l.get(want).map(|r| r.status)
                            ));
                        }
                    }
                }
                // The injected cause must show in the measured values.
                for m in c["metrics"].as_array().into_iter().flatten() {
                    let (id, check, metric) = (
                        m["loop"].as_str().unwrap(),
                        m["check"].as_str().unwrap(),
                        m["name"].as_str().unwrap(),
                    );
                    let check: DiagId = serde_json::from_value(check.into()).unwrap();
                    let v = rep
                        .loops
                        .iter()
                        .find(|l| l.id.0 == id)
                        .and_then(|l| l.get(check))
                        .and_then(|r| r.get(metric));
                    let (lo, hi) = (m["min"].as_f64().unwrap(), m["max"].as_f64().unwrap());
                    if !v.is_some_and(|v| (lo..=hi).contains(&v)) {
                        failures.push(format!(
                            "{name}/{id} seed {k}: {metric} is {v:?}, want {lo} to {hi}"
                        ));
                    }
                }
                if let Some(src) = c["group_source"].as_str() {
                    let first = rep.groups.first().and_then(|g| g.members.first());
                    if first.map(|f| f.0.as_str()) != Some(src) {
                        failures.push(format!(
                            "{name} seed {k}: group source is {first:?}, want {src}"
                        ));
                    }
                }
            }
            println!("{name}: {hits} of {expected} expected findings over {seeds} seeds");
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }
}
