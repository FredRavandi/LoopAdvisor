//! First-order plus dead time (FOPDT) process, exact discretisation.
//!
//! Model (continuous time, deviation variables, % of span):
//!
//! ```text
//! τ · dy/dt = −y + K · u(t − θ)
//! ```
//!
//! with process gain K (%/%), time constant τ (s) and dead time θ (s).
//!
//! The input is held constant between samples (zero-order hold, ZOH), as a
//! controller output is. For a ZOH input the discretisation is exact. Write
//! θ = (d + f)·Δt with integer d ≥ 0 and fraction 0 ≤ f < 1, and a = e^(−Δt/τ).
//! Within one sample interval the delayed input equals u[n−d−1] for the first
//! f·Δt and u[n−d] for the rest, which gives
//!
//! ```text
//! y[n+1] = a·y[n] + K·(a^(1−f) − a)·u[n−d−1] + K·(1 − a^(1−f))·u[n−d]
//! ```
//!
//! Reference: K. J. Åström and B. Wittenmark, *Computer-Controlled Systems*,
//! 3rd ed., Prentice Hall, 1997, §2.3 (sampling of systems with time delay).
//! With f = 0 this reduces to the familiar y[n+1] = a·y[n] + K(1 − a)·u[n−d].
//!
//! Assumptions: Δt is constant; the output is read at sample instants.

use crate::error::SimError;
use crate::process::{DiscreteProcess, ProcessModel};
use lt_core::units::{PercentPerPercent, Seconds};

/// Parameters of a FOPDT process.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FopdtParams {
    /// Process gain, % of PV span per % of CV span.
    pub k: PercentPerPercent,
    /// Time constant.
    pub tau: Seconds,
    /// Dead time.
    pub theta: Seconds,
}

impl From<FopdtParams> for ProcessModel {
    fn from(p: FopdtParams) -> Self {
        ProcessModel::Fopdt {
            k: p.k,
            tau: p.tau,
            theta: p.theta,
        }
    }
}

/// A FOPDT process simulated at a fixed sample period. A thin wrapper around
/// [`DiscreteProcess`], kept for readability where only FOPDT is meant.
#[derive(Debug, Clone)]
pub struct Fopdt {
    inner: DiscreteProcess,
}

impl Fopdt {
    /// Creates the process at steady state with output `y0` and input `u0`
    /// (both in % of span). The model works on deviations from (u0, y0).
    pub fn new(params: FopdtParams, dt: Seconds, y0: f64, u0: f64) -> Result<Self, SimError> {
        Ok(Self {
            inner: DiscreteProcess::new(&params.into(), dt, y0, u0)?,
        })
    }

    /// Current output y[n] in % of span.
    pub fn output(&self) -> f64 {
        self.inner.output()
    }

    /// Applies input u[n] (% of span) for one sample period and returns
    /// y[n+1].
    pub fn step(&mut self, u: f64) -> f64 {
        self.inner.step(u)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use approx::assert_relative_eq;
    use proptest::prelude::*;

    fn params(k: f64, tau: f64, theta: f64) -> FopdtParams {
        FopdtParams {
            k: PercentPerPercent::new(k),
            tau: Seconds::new(tau),
            theta: Seconds::new(theta),
        }
    }

    /// Analytic unit-step response of a FOPDT process, step applied at t = 0.
    fn analytic(k: f64, tau: f64, theta: f64, t: f64) -> f64 {
        if t <= theta {
            0.0
        } else {
            k * (1.0 - (-(t - theta) / tau).exp())
        }
    }

    fn check_step(k: f64, tau: f64, theta: f64, dt: f64) {
        let mut p = Fopdt::new(params(k, tau, theta), Seconds::new(dt), 0.0, 0.0).unwrap();
        for n in 0..400 {
            let y = p.step(1.0); // y at t = (n + 1)·dt
            let t = (n + 1) as f64 * dt;
            assert_relative_eq!(y, analytic(k, tau, theta, t), epsilon = 1e-9);
        }
    }

    #[test]
    fn step_matches_analytic_integer_dead_time() {
        check_step(2.0, 10.0, 3.0, 0.5);
        check_step(-0.7, 3.0, 0.0, 0.25);
    }

    #[test]
    fn step_matches_analytic_fractional_dead_time() {
        check_step(1.5, 8.0, 1.3, 0.5);
        check_step(0.4, 20.0, 0.1, 1.0);
    }

    #[test]
    fn offsets_are_respected() {
        let mut p = Fopdt::new(params(2.0, 5.0, 1.0), Seconds::new(1.0), 40.0, 30.0).unwrap();
        for _ in 0..50 {
            assert_relative_eq!(p.step(30.0), 40.0);
        }
    }

    #[test]
    fn rejects_bad_parameters() {
        assert!(Fopdt::new(params(1.0, 0.0, 1.0), Seconds::new(1.0), 0.0, 0.0).is_err());
        assert!(Fopdt::new(params(1.0, 1.0, -1.0), Seconds::new(1.0), 0.0, 0.0).is_err());
        assert!(Fopdt::new(params(1.0, 1.0, 1.0), Seconds::new(0.0), 0.0, 0.0).is_err());
        assert!(Fopdt::new(params(f64::NAN, 1.0, 1.0), Seconds::new(1.0), 0.0, 0.0).is_err());
    }

    proptest! {
        #[test]
        fn step_matches_analytic_random(
            k in -5.0f64..5.0,
            tau in 0.5f64..200.0,
            theta in 0.0f64..30.0,
            dt in 0.05f64..2.0,
        ) {
            let mut p = Fopdt::new(params(k, tau, theta), Seconds::new(dt), 0.0, 0.0).unwrap();
            for n in 0..200 {
                let y = p.step(1.0);
                let t = (n + 1) as f64 * dt;
                prop_assert!((y - analytic(k, tau, theta, t)).abs() < 1e-9 * (1.0 + k.abs()));
            }
        }
    }
}
