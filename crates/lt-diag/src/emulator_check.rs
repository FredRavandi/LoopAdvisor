//! Emulator-versus-recorded-CV check (`SPEC.md` §19, M3 acceptance).
//!
//! Runs the recorded PV and SP of one loop through the instruction emulator
//! of `lt-sim`, configured from the recorded configuration snapshot, and
//! compares the emulated CV with the recorded CV. This tests the emulator's
//! equations and the member and unit mapping against a real controller.
//!
//! Method:
//!
//! - All values are converted to % of span (PV and SP with the PV span, CV
//!   with the CV span), as the instructions work internally.
//! - The emulator runs on its own grid of one instruction update period.
//!   Between recorded samples PV and SP are held (zero-order hold). A
//!   recorded sample is compared with the emulated CV of the last update at
//!   or before its time.
//! - Outside Auto and Cascade the emulator tracks the recorded CV: it is
//!   re-initialised at each such sample (bumpless start), and no comparison
//!   is made. The first `warmup` samples after a return to Auto are not
//!   compared either.
//! - Samples with a missing value are skipped.
//!
//! The result reports the root-mean-square, mean and largest difference in
//! % of CV span. Polling is not synchronised with the controller scan, so a
//! difference of a fraction of the CV change per update period is expected
//! even with a perfect emulator.

use lt_core::config::{LoopConfig, LoopMode};
use lt_core::units::{Eu, Percent};
use lt_sim::logix::snapshot::emulator;

/// Recorded signals of one loop, in engineering units, one entry per
/// sample. Mode is the session CSV mode code.
#[derive(Debug, Clone, Default)]
pub struct Recorded {
    /// Time, s.
    pub t: Vec<f64>,
    /// Process variable, EU.
    pub pv: Vec<f64>,
    /// Setpoint, EU.
    pub sp: Vec<f64>,
    /// Controller output, EU of the CV span.
    pub cv: Vec<f64>,
    /// Mode code ([`LoopMode::code`]).
    pub mode: Vec<f64>,
}

/// The outcome of a check.
#[derive(Debug, Clone, PartialEq)]
pub struct CheckResult {
    /// Samples in the recording.
    pub samples: usize,
    /// Samples compared (in Auto or Cascade, after warm-up, all values
    /// present).
    pub compared: usize,
    /// Root-mean-square difference, % of CV span.
    pub rms_pct: f64,
    /// Mean difference (emulated − recorded), % of CV span.
    pub mean_pct: f64,
    /// Largest absolute difference, % of CV span.
    pub max_abs_pct: f64,
    /// Time of the largest difference, s.
    pub max_at: f64,
    /// Median interval between samples, s.
    pub sample_period: f64,
}

fn in_auto(code: f64) -> bool {
    matches!(
        LoopMode::from_code(code),
        LoopMode::Auto | LoopMode::Cascade
    )
}

/// Runs the check. `warmup` is the number of samples not compared after a
/// return to Auto.
pub fn check(config: &LoopConfig, rec: &Recorded, warmup: usize) -> Result<CheckResult, String> {
    let n = rec.t.len();
    if [rec.pv.len(), rec.sp.len(), rec.cv.len(), rec.mode.len()]
        .iter()
        .any(|&l| l != n)
    {
        return Err("the recorded signals have different lengths".into());
    }
    if n < 2 {
        return Err("fewer than two samples".into());
    }
    let snap = config
        .controller
        .as_ref()
        .ok_or("the recording has no gains for this loop (configuration snapshot missing)")?;
    let period = config.update_period;
    if !(period.get().is_finite() && period.get() > 0.0) {
        return Err("invalid update period".into());
    }
    let pvp = |v: f64| config.pv_span.to_percent(Eu::new(v)).get();
    let cvp = |v: f64| config.cv_span.to_percent(Eu::new(v)).get();

    let mut dts: Vec<f64> = rec.t.windows(2).map(|w| w[1] - w[0]).collect();
    dts.sort_by(f64::total_cmp);
    let sample_period = dts[dts.len() / 2];

    // Start at the first complete sample.
    let first = (0..n)
        .find(|&i| rec.pv[i].is_finite() && rec.sp[i].is_finite() && rec.cv[i].is_finite())
        .ok_or("no complete sample")?;
    let mut ctrl = emulator(
        config.kind,
        snap,
        config.action,
        period,
        Percent::new(cvp(rec.cv[first])),
    )
    .map_err(|e| e.to_string())?;
    ctrl.initialise(pvp(rec.sp[first]), pvp(rec.pv[first]), cvp(rec.cv[first]));

    let mut t_next = rec.t[first] + period.get();
    let (mut held_sp, mut held_pv) = (pvp(rec.sp[first]), pvp(rec.pv[first]));
    let mut cv_emu = cvp(rec.cv[first]);
    let mut since_auto = 0usize;
    let (mut sum, mut sum_sq, mut max_abs, mut max_at, mut compared) = (0.0, 0.0, 0.0, 0.0, 0);
    for i in first + 1..n {
        let t = rec.t[i];
        let complete = rec.pv[i].is_finite() && rec.sp[i].is_finite() && rec.cv[i].is_finite();
        let auto = in_auto(rec.mode[i]);
        let now = complete.then(|| (pvp(rec.sp[i]), pvp(rec.pv[i])));
        // Updates due up to this sample: an update at the sample time uses
        // its values; earlier ones use the held values.
        while t_next <= t + 1e-9 {
            let (s, p) = match now {
                Some(v) if t_next >= t - 1e-9 => v,
                _ => (held_sp, held_pv),
            };
            if auto {
                cv_emu = ctrl.update(s, p);
            }
            t_next += period.get();
        }
        if !complete {
            continue;
        }
        let (sp, pv, cv) = (pvp(rec.sp[i]), pvp(rec.pv[i]), cvp(rec.cv[i]));
        if auto {
            if since_auto >= warmup {
                let d = cv_emu - cv;
                sum += d;
                sum_sq += d * d;
                compared += 1;
                if d.abs() > max_abs {
                    max_abs = d.abs();
                    max_at = t;
                }
            }
            since_auto += 1;
        } else {
            // The instruction tracks the CV outside Auto.
            since_auto = 0;
            ctrl.initialise(sp, pv, cv);
            cv_emu = cv;
        }
        held_sp = sp;
        held_pv = pv;
    }
    if compared == 0 {
        return Err("no samples in Auto or Cascade to compare".into());
    }
    let c = compared as f64;
    Ok(CheckResult {
        samples: n,
        compared,
        rms_pct: (sum_sq / c).sqrt(),
        mean_pct: sum / c,
        max_abs_pct: max_abs,
        max_at,
        sample_period,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use lt_core::config::{
        ControlAction, ControllerSnapshot, EquationForm, InstructionGains, LoopId, LoopKind,
        Provenance,
    };
    use lt_core::span::EuSpan;
    use lt_core::units::{Minutes, PercentPerPercent, Seconds};

    fn config() -> LoopConfig {
        let gains = InstructionGains::VelocityDependent {
            kc: PercentPerPercent::new(2.0),
            ti: Minutes::new(0.5),
            td: Minutes::new(0.0),
        };
        LoopConfig {
            id: LoopId("FIC1".into()),
            kind: LoopKind::Pide,
            pv_span: EuSpan::new(Eu::new(0.0), Eu::new(200.0)).unwrap(),
            cv_span: EuSpan::new(Eu::new(0.0), Eu::new(100.0)).unwrap(),
            form: EquationForm::Dependent,
            action: ControlAction::Reverse,
            update_period: Seconds::new(0.5),
            pv_unit: None,
            cv_unit: None,
            provenance: Provenance {
                verified: true,
                source: "test".into(),
            },
            controller: Some(ControllerSnapshot::new(gains)),
            links: Vec::new(),
            task_period: None,
        }
    }

    /// A recording made with the emulator itself must match exactly when
    /// sampled once per update.
    #[test]
    fn self_recording_matches() {
        let cfg = config();
        let snap = cfg.controller.unwrap();
        let mut c = emulator(
            cfg.kind,
            &snap,
            cfg.action,
            cfg.update_period,
            Percent::new(40.0),
        )
        .unwrap();
        let mut rec = Recorded::default();
        c.initialise(25.0, 25.0, 40.0);
        let mut cv = 40.0;
        for k in 0..200 {
            let t = 0.5 * k as f64;
            let sp = if k < 20 { 50.0 } else { 60.0 };
            let pv = 50.0 + 5.0 * (t / 7.0).sin();
            let mode = if (60..70).contains(&k) {
                LoopMode::Manual
            } else {
                LoopMode::Auto
            };
            if k > 0 {
                if mode == LoopMode::Auto {
                    cv = c.update(sp / 2.0, pv / 2.0);
                } else {
                    c.initialise(sp / 2.0, pv / 2.0, cv);
                }
            }
            rec.t.push(t);
            rec.pv.push(pv);
            rec.sp.push(sp);
            rec.cv.push(cv);
            rec.mode.push(mode.code());
        }
        let r = check(&cfg, &rec, 0).unwrap();
        assert!(r.compared > 150, "{r:?}");
        assert!(r.max_abs_pct < 1e-9, "{r:?}");
        assert!((r.sample_period - 0.5).abs() < 1e-12);
    }

    #[test]
    fn a_wrong_gain_is_seen() {
        let mut cfg = config();
        let snap = cfg.controller.unwrap();
        let mut c = emulator(
            cfg.kind,
            &snap,
            cfg.action,
            cfg.update_period,
            Percent::new(40.0),
        )
        .unwrap();
        let mut rec = Recorded::default();
        c.initialise(25.0, 25.0, 40.0);
        for k in 0..100 {
            let t = 0.5 * k as f64;
            let pv = 50.0 + 5.0 * (t / 5.0).sin();
            let cv = if k == 0 {
                40.0
            } else {
                c.update(25.0, pv / 2.0)
            };
            rec.t.push(t);
            rec.pv.push(pv);
            rec.sp.push(50.0);
            rec.cv.push(cv);
            rec.mode.push(LoopMode::Auto.code());
        }
        // Gains off by 60 (a minutes-versus-seconds mistake).
        cfg.controller = Some(ControllerSnapshot::new(
            InstructionGains::VelocityDependent {
                kc: PercentPerPercent::new(2.0),
                ti: Minutes::new(30.0),
                td: Minutes::new(0.0),
            },
        ));
        let r = check(&cfg, &rec, 0).unwrap();
        assert!(r.rms_pct > 1.0, "{r:?}");
    }

    #[test]
    fn errors() {
        let mut cfg = config();
        let rec = Recorded {
            t: vec![0.0, 1.0],
            pv: vec![1.0, 1.0],
            sp: vec![1.0, 1.0],
            cv: vec![1.0, 1.0],
            mode: vec![LoopMode::Manual.code(); 2],
        };
        assert!(check(&cfg, &rec, 0).is_err());
        cfg.controller = None;
        assert!(check(&cfg, &rec, 0).is_err());
    }
}
