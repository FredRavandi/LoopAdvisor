//! What-if simulation of one controller on one model (SPEC §14): a setpoint
//! step and an input load step, each with the metrics the Tune screen shows.
//!
//! Both runs start at steady state at the operating point (u0, y0), apply
//! the step after a short lead-in, and use the controller exactly as given,
//! normally a Logix instruction emulator built from the proposed gains.
//!
//! Metric definitions (Åström and Hägglund, *Advanced PID Control*, 2006,
//! §4.2; see `lt_sim::metrics`):
//!
//! - SP step: rise time, overshoot and settling time (±`band` of the step),
//!   IAE, largest CV move and CV travel.
//! - Load step: peak deviation max|SP − PV| (% of PV span), recovery time
//!   (from the step until |SP − PV| last exceeds 10 % of the peak
//!   deviation), IAE, largest CV move and CV travel.
//!
//! The horizon is chosen from the model so that a reasonable loop settles:
//! T = 6·(τ_sum + θ) + 10·λ for a self-regulating model and 12·(θ + τ) +
//! 12·λ for an integrating one, where λ is the medium preset
//! ([`crate::presets::lambda`]). It is capped at 20 000 samples.

use crate::error::TuningError;
use crate::presets::{Speed, lambda};
use lt_core::units::{Percent, Seconds};
use lt_sim::SimError;
use lt_sim::closed_loop::{ClosedLoopRun, Scenario, simulate};
use lt_sim::controller::Controller;
use lt_sim::disturbance::Disturbance;
use lt_sim::measurement::MeasurementConfig;
use lt_sim::metrics::{StepMetrics, cv_travel, iae, max_cv_move, step_metrics};
use lt_sim::process::ProcessModel;

/// Largest number of samples in one what-if run.
pub const MAX_SAMPLES: usize = 20_000;

/// What to simulate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WhatIfSpec {
    /// Controller update period (also the simulation step).
    pub sample: Seconds,
    /// Operating point: PV and SP, % of PV span.
    pub y0: Percent,
    /// Operating point: CV, % of CV span.
    pub u0: Percent,
    /// Setpoint step size, % of PV span.
    pub sp_step: Percent,
    /// Input load step size, % of CV span.
    pub load_step: Percent,
    /// Simulated time per run.
    pub duration: Seconds,
    /// Settling band as a fraction of the step (for example 0.02).
    pub band: f64,
}

impl WhatIfSpec {
    /// A spec with the horizon chosen from `model` (see the module docs),
    /// a 10 % SP step, a 10 % load step and a 2 % band.
    pub fn for_model(model: &ProcessModel, sample: Seconds, y0: Percent, u0: Percent) -> Self {
        Self {
            sample,
            y0,
            u0,
            sp_step: Percent::new(10.0),
            load_step: Percent::new(10.0),
            duration: horizon(model, sample),
            band: 0.02,
        }
    }

    fn lead_in(&self) -> Seconds {
        Seconds::new((self.duration.get() * 0.02).max(self.sample.get()))
    }
}

/// The simulation horizon for `model` at update period `sample`.
pub fn horizon(model: &ProcessModel, sample: Seconds) -> Seconds {
    let l = lambda(model, Speed::Medium, sample).get();
    let t = match *model {
        ProcessModel::Fopdt { tau, theta, .. } => 6.0 * (tau.get() + theta.get()) + 10.0 * l,
        ProcessModel::Sopdt {
            tau1, tau2, theta, ..
        } => 6.0 * (tau1.get() + tau2.get() + theta.get()) + 10.0 * l,
        ProcessModel::Ipdt { theta, .. } => 12.0 * theta.get() + 12.0 * l,
        ProcessModel::IpdtLag { tau, theta, .. } => 12.0 * (theta.get() + tau.get()) + 12.0 * l,
    };
    let h = sample.get().max(1e-6);
    let t = t.max(50.0 * h).min(MAX_SAMPLES as f64 * h);
    Seconds::new(t)
}

/// Load-step metrics.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoadMetrics {
    /// max |SP − PV| after the step, % of PV span.
    pub peak_deviation: Percent,
    /// Time from the step until |SP − PV| last exceeds 10 % of the peak
    /// deviation. `None` if it never recovers within the horizon.
    pub recovery_time: Option<Seconds>,
    /// IAE, %·s.
    pub iae: f64,
    /// Largest single CV move, % of CV span.
    pub max_cv_move: Percent,
    /// Total CV travel, % of CV span.
    pub cv_travel: Percent,
}

/// Setpoint-step metrics.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SetpointMetrics {
    /// Rise time, overshoot and settling time.
    pub step: StepMetrics,
    /// IAE, %·s.
    pub iae: f64,
    /// Largest single CV move, % of CV span.
    pub max_cv_move: Percent,
    /// Total CV travel, % of CV span.
    pub cv_travel: Percent,
}

/// Both runs and their metrics.
#[derive(Debug, Clone, PartialEq)]
pub struct WhatIf {
    /// Setpoint-step run (% of span).
    pub sp_run: ClosedLoopRun,
    /// Load-step run (% of span).
    pub load_run: ClosedLoopRun,
    /// Setpoint-step metrics.
    pub sp: SetpointMetrics,
    /// Load-step metrics.
    pub load: LoadMetrics,
    /// Time of the step in both runs.
    pub t_step: Seconds,
}

/// Runs the setpoint and load steps. `make_controller` must return a fresh
/// controller with period `spec.sample`; it is initialised at the operating
/// point before each run.
pub fn what_if<F>(
    model: &ProcessModel,
    make_controller: F,
    spec: &WhatIfSpec,
) -> Result<WhatIf, TuningError>
where
    F: Fn() -> Result<Box<dyn Controller>, SimError>,
{
    let t_step = spec.lead_in();
    let base = Scenario {
        duration: spec.duration,
        y0: spec.y0,
        u0: spec.u0,
        sp_changes: Vec::new(),
        disturbances: Vec::new(),
        measurement: MeasurementConfig::ideal(),
    };
    let sp_target = Percent::new(spec.y0.get() + spec.sp_step.get());
    let sp_scn = Scenario {
        sp_changes: vec![(t_step, sp_target)],
        ..base.clone()
    };
    let load_scn = Scenario {
        disturbances: vec![Disturbance::Step {
            at: t_step,
            size: spec.load_step,
        }],
        ..base
    };
    let run = |scn: &Scenario| -> Result<ClosedLoopRun, TuningError> {
        let mut c = make_controller()?;
        c.initialise(spec.y0.get(), spec.y0.get(), spec.u0.get());
        Ok(simulate(model, c.as_mut(), scn)?)
    };
    let sp_run = run(&sp_scn)?;
    let load_run = run(&load_scn)?;
    let dt = spec.sample;
    let k0 = ((t_step.get() / dt.get()).ceil() as usize).min(sp_run.pv.len());

    let sp = SetpointMetrics {
        step: step_metrics(
            dt,
            t_step,
            &sp_run.pv,
            spec.y0.get(),
            sp_target.get(),
            spec.band,
        ),
        iae: iae(dt, &sp_run.sp, &sp_run.pv),
        max_cv_move: max_cv_move(&sp_run.cv[k0.saturating_sub(1)..]),
        cv_travel: cv_travel(&sp_run.cv),
    };

    let err: Vec<f64> = load_run
        .sp
        .iter()
        .zip(&load_run.pv)
        .map(|(s, p)| (s - p).abs())
        .collect();
    let peak = err[k0.min(err.len())..].iter().copied().fold(0.0, f64::max);
    let last_out = err
        .iter()
        .enumerate()
        .skip(k0)
        .rev()
        .find(|(_, e)| **e > 0.1 * peak)
        .map(|(k, _)| k);
    let recovery_time = match last_out {
        None => Some(Seconds::new(0.0)),
        Some(k) if k + 1 < err.len() => {
            Some(Seconds::new((k + 1) as f64 * dt.get() - t_step.get()))
        }
        Some(_) => None,
    };
    let load = LoadMetrics {
        peak_deviation: Percent::new(peak),
        recovery_time,
        iae: iae(dt, &load_run.sp, &load_run.pv),
        max_cv_move: max_cv_move(&load_run.cv[k0.saturating_sub(1)..]),
        cv_travel: cv_travel(&load_run.cv),
    };
    Ok(WhatIf {
        sp_run,
        load_run,
        sp,
        load,
        t_step,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ideal::IdealGains;
    use crate::rules::{Rule, tune};
    use approx::assert_relative_eq;
    use lt_core::config::ControlAction;
    use lt_core::units::{IntegratingGain, PercentPerPercent};
    use lt_sim::controller::{IdealPid, IdealPidConfig};

    fn fopdt() -> ProcessModel {
        ProcessModel::Fopdt {
            k: PercentPerPercent::new(2.0),
            tau: Seconds::new(20.0),
            theta: Seconds::new(4.0),
        }
    }

    fn controller(g: IdealGains, h: Seconds) -> Box<dyn Controller> {
        let mut cfg = IdealPidConfig::new(g, ControlAction::Reverse);
        cfg.cv_lo = Percent::new(-1e6);
        cfg.cv_hi = Percent::new(1e6);
        Box::new(IdealPid::new(cfg, h, 50.0).unwrap())
    }

    #[test]
    fn lambda_tuned_fopdt_meets_its_design() {
        // Lambda PI on a FOPDT gives a closed loop close to a first-order lag
        // λ plus the dead time θ for an SP step: no overshoot to speak of and
        // a 2 % settling time near θ + 4λ (Åström and Hägglund 2006, §7.6).
        let m = fopdt();
        let h = Seconds::new(0.1);
        let l = 20.0;
        let g = tune(Rule::LambdaPi, &m, Some(Seconds::new(l))).unwrap();
        let spec = WhatIfSpec::for_model(&m, h, Percent::new(50.0), Percent::new(50.0));
        let w = what_if(&m, || Ok(controller(g, h)), &spec).unwrap();
        assert!(w.sp.step.overshoot.get() < 1.0, "{:?}", w.sp.step);
        let ts = w.sp.step.settling_time.unwrap().get();
        assert!(
            (ts - (4.0 + 4.0 * l)).abs() < 0.15 * (4.0 + 4.0 * l),
            "settling {ts}"
        );
        // A 10 % load step on K = 2 moves PV at most 20 %.
        assert!(w.load.peak_deviation.get() > 0.0 && w.load.peak_deviation.get() < 20.0);
        assert!(w.load.recovery_time.is_some());
        // The controller removes the load: CV ends 10 % lower.
        let cv_end = *w.load_run.cv.last().unwrap();
        assert_relative_eq!(cv_end, 40.0, epsilon = 0.05);
    }

    #[test]
    fn horizon_scales_with_the_model_and_is_capped() {
        let h = Seconds::new(1.0);
        let short = horizon(&fopdt(), h).get();
        let slow = ProcessModel::Fopdt {
            k: PercentPerPercent::new(1.0),
            tau: Seconds::new(2000.0),
            theta: Seconds::new(100.0),
        };
        let long = horizon(&slow, h).get();
        assert!(long > short);
        assert!(long <= MAX_SAMPLES as f64);
        let ipdt = ProcessModel::Ipdt {
            ki: IntegratingGain::new(0.01),
            theta: Seconds::new(5.0),
        };
        assert!(horizon(&ipdt, h).get() > 12.0 * 5.0);
    }

    #[test]
    fn integrating_process_recovers_from_load() {
        let m = ProcessModel::Ipdt {
            ki: IntegratingGain::new(0.02),
            theta: Seconds::new(3.0),
        };
        let h = Seconds::new(0.5);
        let g = tune(Rule::LambdaIntegratingPi, &m, Some(Seconds::new(20.0))).unwrap();
        let spec = WhatIfSpec::for_model(&m, h, Percent::new(50.0), Percent::new(50.0));
        let w = what_if(&m, || Ok(controller(g, h)), &spec).unwrap();
        let e_end = (w.load_run.sp.last().unwrap() - w.load_run.pv.last().unwrap()).abs();
        assert!(
            e_end < 0.02 * w.load.peak_deviation.get() + 1e-6,
            "end error {e_end}"
        );
        assert!(w.sp.step.settling_time.is_some());
    }
}
