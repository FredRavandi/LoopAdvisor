//! Robustness envelope (SPEC §14): the closed-loop response repeated over
//! model errors.
//!
//! The model is perturbed to every corner of the box K·(1 ± ΔK),
//! τ·(1 ± Δτ), θ·(1 ± Δθ) (defaults ±25 %, ±25 %, ±50 %). For SOPDT both
//! time constants scale together; for integrating models K is Ki. Each
//! corner is simulated with a fresh controller and the same scenario, and
//! the envelope is the sample-wise minimum and maximum PV over all runs
//! including the nominal one.

use crate::error::{TuningError, require};
use lt_core::units::{IntegratingGain, PercentPerPercent, Seconds};
use lt_sim::SimError;
use lt_sim::closed_loop::{ClosedLoopRun, Scenario, simulate};
use lt_sim::controller::Controller;
use lt_sim::process::ProcessModel;

/// Relative model errors.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModelErrors {
    /// Gain error, fraction.
    pub gain: f64,
    /// Time-constant error, fraction.
    pub tau: f64,
    /// Dead-time error, fraction.
    pub theta: f64,
}

impl Default for ModelErrors {
    fn default() -> Self {
        Self {
            gain: 0.25,
            tau: 0.25,
            theta: 0.5,
        }
    }
}

/// `model` with gain, time constants and dead time scaled.
fn scaled(model: &ProcessModel, fk: f64, ft: f64, fd: f64) -> ProcessModel {
    let s = |t: Seconds, f: f64| Seconds::new(t.get() * f);
    match *model {
        ProcessModel::Fopdt { k, tau, theta } => ProcessModel::Fopdt {
            k: PercentPerPercent::new(k.get() * fk),
            tau: s(tau, ft),
            theta: s(theta, fd),
        },
        ProcessModel::Sopdt {
            k,
            tau1,
            tau2,
            tau_lead,
            theta,
        } => ProcessModel::Sopdt {
            k: PercentPerPercent::new(k.get() * fk),
            tau1: s(tau1, ft),
            tau2: s(tau2, ft),
            tau_lead: s(tau_lead, ft),
            theta: s(theta, fd),
        },
        ProcessModel::Ipdt { ki, theta } => ProcessModel::Ipdt {
            ki: IntegratingGain::new(ki.get() * fk),
            theta: s(theta, fd),
        },
        ProcessModel::IpdtLag { ki, tau, theta } => ProcessModel::IpdtLag {
            ki: IntegratingGain::new(ki.get() * fk),
            tau: s(tau, ft),
            theta: s(theta, fd),
        },
    }
}

/// The nominal model followed by the 8 corner models.
pub fn corner_models(
    model: &ProcessModel,
    e: ModelErrors,
) -> Result<Vec<ProcessModel>, TuningError> {
    for (name, v) in [("gain", e.gain), ("tau", e.tau), ("theta", e.theta)] {
        require((0.0..1.0).contains(&v), name, v, "must be in [0, 1)")?;
    }
    let mut out = vec![*model];
    for fk in [1.0 - e.gain, 1.0 + e.gain] {
        for ft in [1.0 - e.tau, 1.0 + e.tau] {
            for fd in [1.0 - e.theta, 1.0 + e.theta] {
                out.push(scaled(model, fk, ft, fd));
            }
        }
    }
    Ok(out)
}

/// The simulated runs and their PV envelope.
#[derive(Debug, Clone, PartialEq)]
pub struct Envelope {
    /// Models simulated (nominal first).
    pub models: Vec<ProcessModel>,
    /// One run per model.
    pub runs: Vec<ClosedLoopRun>,
    /// Sample-wise minimum PV.
    pub pv_min: Vec<f64>,
    /// Sample-wise maximum PV.
    pub pv_max: Vec<f64>,
}

/// Simulates `scenario` for the nominal and corner models.
pub fn envelope<F>(
    model: &ProcessModel,
    errors: ModelErrors,
    make_controller: F,
    scenario: &Scenario,
) -> Result<Envelope, TuningError>
where
    F: Fn() -> Result<Box<dyn Controller>, SimError>,
{
    let models = corner_models(model, errors)?;
    let mut runs = Vec::with_capacity(models.len());
    for m in &models {
        let mut c = make_controller()?;
        runs.push(simulate(m, c.as_mut(), scenario)?);
    }
    let n = runs.first().map_or(0, |r| r.pv.len());
    let pv_min = (0..n)
        .map(|i| runs.iter().map(|r| r.pv[i]).fold(f64::INFINITY, f64::min))
        .collect();
    let pv_max = (0..n)
        .map(|i| {
            runs.iter()
                .map(|r| r.pv[i])
                .fold(f64::NEG_INFINITY, f64::max)
        })
        .collect();
    Ok(Envelope {
        models,
        runs,
        pv_min,
        pv_max,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::presets::{Speed, propose};
    use lt_core::units::Percent;
    use lt_sim::controller::{IdealPid, IdealPidConfig};

    #[test]
    fn medium_lambda_pi_settles_at_every_corner() {
        let model = ProcessModel::Fopdt {
            k: PercentPerPercent::new(1.5),
            tau: Seconds::new(40.0),
            theta: Seconds::new(8.0),
        };
        let h = Seconds::new(1.0);
        let p = propose(&model, Speed::Medium, h).unwrap();
        let cfg = IdealPidConfig::new(p.gains, crate::rules::required_action(&model));
        let make = move || -> Result<Box<dyn Controller>, SimError> {
            Ok(Box::new(IdealPid::new(cfg, h, 40.0)?))
        };
        let sc = Scenario::setpoint_step(
            Seconds::new(1200.0),
            Percent::new(50.0),
            Percent::new(40.0),
            Seconds::new(10.0),
            Percent::new(5.0),
        );
        let env = envelope(&model, ModelErrors::default(), make, &sc).unwrap();
        assert_eq!(env.models.len(), 9);
        for (m, r) in env.models.iter().zip(&env.runs) {
            let last = r.pv.last().copied().unwrap();
            assert!((last - 55.0).abs() < 0.05, "{m:?} ends at {last}");
        }
        for i in 0..env.pv_min.len() {
            assert!(env.pv_min[i] <= env.runs[0].pv[i] && env.runs[0].pv[i] <= env.pv_max[i]);
        }
    }

    #[test]
    fn rejects_bad_errors() {
        let m = ProcessModel::Ipdt {
            ki: IntegratingGain::new(0.1),
            theta: Seconds::new(1.0),
        };
        let e = ModelErrors {
            theta: 1.0,
            ..ModelErrors::default()
        };
        assert!(corner_models(&m, e).is_err());
    }
}
