//! Closed-loop simulation of a process model with any [`Controller`].
//!
//! Each sample n (t = n·Δt):
//!
//! ```text
//! y[n]  = process output            (true value)
//! pv[n] = measurement(y[n])         (lag, noise, quantisation)
//! cv[n] = controller(sp[n], pv[n])
//! u[n]  = cv[n] + d(t)              (input load disturbance)
//! process advances one period with u[n] held (ZOH)
//! ```
//!
//! The controller period must equal the simulation period. The process and
//! controller start at steady state at the operating point (u0, y0).

use crate::controller::Controller;
use crate::disturbance::{Disturbance, total};
use crate::error::{SimError, require};
use crate::measurement::{Measurement, MeasurementConfig};
use crate::process::{DiscreteProcess, ProcessModel};
use lt_core::units::{Percent, Seconds};

/// What to simulate besides the process and controller.
#[derive(Debug, Clone, PartialEq)]
pub struct Scenario {
    /// Simulated time.
    pub duration: Seconds,
    /// Initial process output and setpoint.
    pub y0: Percent,
    /// Initial controller output (the steady-state input for y0).
    pub u0: Percent,
    /// Setpoint changes: from each time on, SP takes the given value.
    pub sp_changes: Vec<(Seconds, Percent)>,
    /// Input load disturbances.
    pub disturbances: Vec<Disturbance>,
    /// Measurement model.
    pub measurement: MeasurementConfig,
}

impl Scenario {
    /// A setpoint step of `size` at time `at`, from the operating point.
    pub fn setpoint_step(
        duration: Seconds,
        y0: Percent,
        u0: Percent,
        at: Seconds,
        size: Percent,
    ) -> Self {
        Self {
            duration,
            y0,
            u0,
            sp_changes: vec![(at, Percent::new(y0.get() + size.get()))],
            disturbances: Vec::new(),
            measurement: MeasurementConfig::ideal(),
        }
    }

    /// An input load step of `size` at time `at`, setpoint held at y0.
    pub fn load_step(
        duration: Seconds,
        y0: Percent,
        u0: Percent,
        at: Seconds,
        size: Percent,
    ) -> Self {
        Self {
            duration,
            y0,
            u0,
            sp_changes: Vec::new(),
            disturbances: vec![Disturbance::Step { at, size }],
            measurement: MeasurementConfig::ideal(),
        }
    }

    pub(crate) fn sp_at(&self, t: f64) -> f64 {
        let mut sp = self.y0.get();
        for (at, v) in &self.sp_changes {
            if t >= at.get() {
                sp = v.get();
            }
        }
        sp
    }
}

/// Simulated trends, one entry per sample, starting at t = 0.
#[derive(Debug, Clone, PartialEq)]
pub struct ClosedLoopRun {
    /// Sample period.
    pub dt: Seconds,
    /// Setpoint, % of PV span.
    pub sp: Vec<f64>,
    /// Measured PV, % of PV span.
    pub pv: Vec<f64>,
    /// True process output, % of PV span.
    pub y: Vec<f64>,
    /// Controller output, % of CV span.
    pub cv: Vec<f64>,
    /// Load disturbance at the process input, % of CV span.
    pub load: Vec<f64>,
}

/// Runs the closed loop.
pub fn simulate<C: Controller + ?Sized>(
    model: &ProcessModel,
    controller: &mut C,
    scenario: &Scenario,
) -> Result<ClosedLoopRun, SimError> {
    let dt = controller.period();
    let h = dt.get();
    let dur = scenario.duration.get();
    require(dur.is_finite() && dur > 0.0, "duration", dur, "must be > 0")?;
    let n = (dur / h).round() as usize + 1;
    require(n <= 10_000_000, "duration", dur, "too many samples")?;
    let (y0, u0) = (scenario.y0.get(), scenario.u0.get());
    let mut process = DiscreteProcess::new(model, dt, y0, u0)?;
    let mut meas = Measurement::new(scenario.measurement, dt)?;
    controller.initialise(scenario.sp_at(0.0), y0, u0);
    let mut run = ClosedLoopRun {
        dt,
        sp: Vec::with_capacity(n),
        pv: Vec::with_capacity(n),
        y: Vec::with_capacity(n),
        cv: Vec::with_capacity(n),
        load: Vec::with_capacity(n),
    };
    for k in 0..n {
        let t = k as f64 * h;
        let y = process.output();
        let pv = meas.measure(y);
        let sp = scenario.sp_at(t);
        let cv = controller.update(sp, pv);
        let d = total(&scenario.disturbances, Seconds::new(t));
        process.step(cv + d);
        run.sp.push(sp);
        run.pv.push(pv);
        run.y.push(y);
        run.cv.push(cv);
        run.load.push(d);
    }
    Ok(run)
}

/// Simulates the closed loop driven by a recorded setpoint sequence (one
/// value per controller period), without noise or load. Used to fit a
/// process model to closed-loop data with a known controller
/// (SPEC §11.3). Returns the simulated PV and CV.
pub fn simulate_with_setpoint<C: Controller + ?Sized>(
    model: &ProcessModel,
    controller: &mut C,
    y0: Percent,
    u0: Percent,
    sp: &[f64],
) -> Result<(Vec<f64>, Vec<f64>), SimError> {
    let dt = controller.period();
    let mut process = DiscreteProcess::new(model, dt, y0.get(), u0.get())?;
    let first = sp.first().copied().unwrap_or(y0.get());
    controller.initialise(first, y0.get(), u0.get());
    let mut pv = Vec::with_capacity(sp.len());
    let mut cv = Vec::with_capacity(sp.len());
    for &r in sp {
        let y = process.output();
        let u = controller.update(r, y);
        process.step(u);
        pv.push(y);
        cv.push(u);
    }
    Ok((pv, cv))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controller::{IdealGains, IdealPid, IdealPidConfig};
    use crate::logix::VelocityGains;
    use crate::logix::ppid::{Ppid, PpidConfig};
    use approx::assert_relative_eq;
    use lt_core::config::ControlAction;
    use lt_core::units::{Minutes, PerMinute, PercentPerPercent};

    fn fopdt(k: f64, tau: f64, theta: f64) -> ProcessModel {
        ProcessModel::Fopdt {
            k: PercentPerPercent::new(k),
            tau: Seconds::new(tau),
            theta: Seconds::new(theta),
        }
    }

    #[test]
    fn p_only_offset_matches_final_value_theorem() {
        // y∞ − y0 = Kc·K/(1 + Kc·K)·Δr for a P controller on K/(τs + 1).
        let mut cfg = IdealPidConfig::new(
            IdealGains {
                kc: PercentPerPercent::new(1.5),
                ti: None,
                td: Seconds::new(0.0),
            },
            ControlAction::Reverse,
        );
        cfg.cv_lo = Percent::new(-1e6);
        cfg.cv_hi = Percent::new(1e6);
        let mut c = IdealPid::new(cfg, Seconds::new(0.1), 0.0).unwrap();
        let sc = Scenario::setpoint_step(
            Seconds::new(200.0),
            Percent::new(50.0),
            Percent::new(40.0),
            Seconds::new(1.0),
            Percent::new(10.0),
        );
        let run = simulate(&fopdt(2.0, 10.0, 0.0), &mut c, &sc).unwrap();
        let last = run.y.last().copied().unwrap();
        assert_relative_eq!(last - 50.0, 3.0 / 4.0 * 10.0, epsilon = 1e-6);
    }

    #[test]
    fn pi_removes_load_offset() {
        let mut c = IdealPid::new(
            IdealPidConfig::new(
                IdealGains::pi(PercentPerPercent::new(1.0), Seconds::new(10.0)),
                ControlAction::Reverse,
            ),
            Seconds::new(0.5),
            40.0,
        )
        .unwrap();
        let sc = Scenario::load_step(
            Seconds::new(600.0),
            Percent::new(50.0),
            Percent::new(40.0),
            Seconds::new(10.0),
            Percent::new(5.0),
        );
        let run = simulate(&fopdt(1.0, 10.0, 2.0), &mut c, &sc).unwrap();
        assert_relative_eq!(run.y.last().copied().unwrap(), 50.0, epsilon = 1e-6);
        assert_relative_eq!(run.cv.last().copied().unwrap(), 35.0, epsilon = 1e-6);
    }

    #[test]
    fn ppid_with_converted_gains_tracks_ideal_pi() {
        // Ideal Kc = 1.2, Ti = 30 s ⇒ PPID independent PGain = 1.2,
        // IGain = 60·Kc/Ti = 2.4 /min (CONV-03). At Δt ≪ Ti the two
        // discretisations (trapezoid vs forward Euler) agree closely.
        let model = fopdt(1.5, 40.0, 5.0);
        let sc = Scenario::setpoint_step(
            Seconds::new(400.0),
            Percent::new(50.0),
            Percent::new(30.0),
            Seconds::new(5.0),
            Percent::new(5.0),
        );
        let dt = Seconds::new(0.1);
        let mut ideal = IdealPid::new(
            IdealPidConfig::new(
                IdealGains::pi(PercentPerPercent::new(1.2), Seconds::new(30.0)),
                ControlAction::Reverse,
            ),
            dt,
            30.0,
        )
        .unwrap();
        let mut ppid = Ppid::new(
            PpidConfig::new(
                VelocityGains::Independent {
                    p_gain: PercentPerPercent::new(1.2),
                    i_gain: PerMinute::new(2.4),
                    d_gain: Minutes::new(0.0),
                },
                ControlAction::Reverse,
            ),
            dt,
            30.0,
        )
        .unwrap();
        let a = simulate(&model, &mut ideal, &sc).unwrap();
        let b = simulate(&model, &mut ppid, &sc).unwrap();
        let worst =
            a.y.iter()
                .zip(&b.y)
                .map(|(x, y)| (x - y).abs())
                .fold(0.0, f64::max);
        assert!(worst < 0.02, "max PV difference {worst} %");
    }

    #[test]
    fn recorded_setpoint_matches_scenario_run() {
        let model = fopdt(1.2, 20.0, 3.0);
        let mk = || {
            IdealPid::new(
                IdealPidConfig::new(
                    IdealGains::pi(PercentPerPercent::new(1.0), Seconds::new(20.0)),
                    ControlAction::Reverse,
                ),
                Seconds::new(0.5),
                30.0,
            )
            .unwrap()
        };
        let sc = Scenario::setpoint_step(
            Seconds::new(100.0),
            Percent::new(50.0),
            Percent::new(30.0),
            Seconds::new(10.0),
            Percent::new(4.0),
        );
        let a = simulate(&model, &mut mk(), &sc).unwrap();
        let (pv, cv) = simulate_with_setpoint(
            &model,
            &mut mk(),
            Percent::new(50.0),
            Percent::new(30.0),
            &a.sp,
        )
        .unwrap();
        assert_eq!(pv, a.pv);
        assert_eq!(cv, a.cv);
    }

    #[test]
    fn zero_duration_rejected() {
        let mut c = IdealPid::new(
            IdealPidConfig::new(
                IdealGains::pi(PercentPerPercent::new(1.0), Seconds::new(10.0)),
                ControlAction::Reverse,
            ),
            Seconds::new(0.5),
            0.0,
        )
        .unwrap();
        let mut sc = Scenario::load_step(
            Seconds::new(0.0),
            Percent::new(0.0),
            Percent::new(0.0),
            Seconds::new(0.0),
            Percent::new(0.0),
        );
        assert!(simulate(&fopdt(1.0, 1.0, 0.0), &mut c, &sc).is_err());
        sc.duration = Seconds::new(10.0);
        assert!(simulate(&fopdt(1.0, 1.0, 0.0), &mut c, &sc).is_ok());
    }
}
