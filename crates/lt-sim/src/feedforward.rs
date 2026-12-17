//! A measured disturbance and a feedforward filter in the closed loop.
//!
//! The process output has two parts, one from the controller output and one
//! from a measured disturbance (DV):
//!
//! ```text
//! y(s) = Gp(s)·u(s) + Gd(s)·dv(s)        u = cv + load + ff
//! ff(s) = Gff(s)·dv(s)
//! ```
//!
//! Gp is the [`ProcessModel`] of the loop and Gd the model of the
//! [`DisturbancePath`]. The feedforward filter is a gain, a lead-lag and a
//! dead time:
//!
//! ```text
//! Gff(s) = Kff · (T_lead·s + 1)/(T_lag·s + 1) · e^(−θ_ff·s)
//! ```
//!
//! Reference: D. E. Seborg, T. F. Edgar, D. A. Mellichamp and F. J. Doyle,
//! *Process Dynamics and Control*, 3rd ed., Wiley, 2011, the chapter on
//! feedforward and ratio control (the ideal controller is `−Gd/Gp`).
//!
//! # Discretisation
//!
//! The DV is sampled and held for one period, like the controller output.
//! The lead-lag is split as `T_lead/T_lag + (1 − T_lead/T_lag)/(T_lag·s + 1)`
//! and the lag is discretised exactly for a held input (Åström and
//! Wittenmark, *Computer-Controlled Systems*, 1997, §2.3), so the filter
//! output at each sample equals the continuous output. The filter output is
//! then held for one period, which is the usual error of a sampled
//! controller and is of the order of Δt/T_lag. The dead time is rounded to a
//! whole number of periods (error at most Δt/2).
//!
//! # Units
//!
//! The DV is in % of the DV span, the filter gain is in % of CV span per %
//! of DV span, and Gd has its gain in % of PV span per % of DV span.

use crate::closed_loop::{ClosedLoopRun, Scenario};
use crate::controller::Controller;
use crate::disturbance::{Disturbance, total};
use crate::error::{SimError, require};
use crate::measurement::Measurement;
use crate::process::{DiscreteProcess, ProcessModel};
use lt_core::units::{PercentPerPercent, Seconds};
use std::collections::VecDeque;

/// A feedforward filter: gain, lead-lag and dead time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FeedforwardFilter {
    /// Static gain Kff, % of CV span per % of DV span. Negative when a rise
    /// in the DV raises the PV and the CV raises the PV.
    pub gain: PercentPerPercent,
    /// Lead time constant (0 for none).
    pub lead: Seconds,
    /// Lag time constant (0 for none; a lead needs a lag).
    pub lag: Seconds,
    /// Dead time (0 for none).
    pub delay: Seconds,
}

impl FeedforwardFilter {
    /// A static gain only.
    pub fn gain_only(gain: PercentPerPercent) -> Self {
        Self {
            gain,
            lead: Seconds::new(0.0),
            lag: Seconds::new(0.0),
            delay: Seconds::new(0.0),
        }
    }

    /// The same filter with the gain multiplied by `factor`.
    pub fn scaled(&self, factor: f64) -> Self {
        Self {
            gain: PercentPerPercent::new(self.gain.get() * factor),
            ..*self
        }
    }

    /// Checks the parameters.
    pub fn validate(&self) -> Result<(), SimError> {
        let (k, ld, lg, dl) = (
            self.gain.get(),
            self.lead.get(),
            self.lag.get(),
            self.delay.get(),
        );
        require(k.is_finite(), "ff gain", k, "must be finite")?;
        require(ld.is_finite() && ld >= 0.0, "ff lead", ld, "must be >= 0")?;
        require(lg.is_finite() && lg >= 0.0, "ff lag", lg, "must be >= 0")?;
        require(dl.is_finite() && dl >= 0.0, "ff delay", dl, "must be >= 0")?;
        require(
            lg > 0.0 || ld == 0.0,
            "ff lead",
            ld,
            "a lead needs a lag (a pure lead is not realisable)",
        )?;
        Ok(())
    }

    /// The running filter for sample period `dt`.
    pub fn discretise(&self, dt: Seconds) -> Result<RunningFilter, SimError> {
        self.validate()?;
        let h = dt.get();
        require(h.is_finite() && h > 0.0, "dt", h, "must be > 0")?;
        let (a, ratio) = if self.lag.get() > 0.0 {
            (
                (-h / self.lag.get()).exp(),
                self.lead.get() / self.lag.get(),
            )
        } else {
            (0.0, 1.0)
        };
        let n_delay = (self.delay.get() / h).round() as usize;
        Ok(RunningFilter {
            gain: self.gain.get(),
            a,
            ratio,
            lagged: self.lag.get() > 0.0,
            state: 0.0,
            delay: VecDeque::from(vec![0.0; n_delay]),
        })
    }
}

/// A [`FeedforwardFilter`] at a sample period, starting at rest (DV = 0).
#[derive(Debug, Clone)]
pub struct RunningFilter {
    gain: f64,
    a: f64,
    ratio: f64,
    lagged: bool,
    state: f64,
    delay: VecDeque<f64>,
}

impl RunningFilter {
    /// Feeds the DV sample (% of DV span, deviation from the operating
    /// point) and returns the filter output (% of CV span).
    pub fn step(&mut self, dv: f64) -> f64 {
        let shaped = if self.lagged {
            let out = self.ratio * dv + (1.0 - self.ratio) * self.state;
            self.state = self.a * self.state + (1.0 - self.a) * dv;
            out
        } else {
            dv
        };
        let delayed = if self.delay.is_empty() {
            shaped
        } else {
            self.delay.push_back(shaped);
            self.delay.pop_front().unwrap_or(0.0)
        };
        self.gain * delayed
    }
}

/// How the measured disturbance reaches the PV.
#[derive(Debug, Clone, PartialEq)]
pub struct DisturbancePath {
    /// Gd: PV (% of PV span) per DV (% of DV span).
    pub model: ProcessModel,
    /// The DV as a deviation from its operating point, % of DV span.
    pub dv: Vec<Disturbance>,
}

/// A closed-loop run with a measured disturbance.
#[derive(Debug, Clone, PartialEq)]
pub struct DvRun {
    /// The loop signals. `cv` is the controller output without feedforward;
    /// `y` and `pv` include the effect of the DV.
    pub run: ClosedLoopRun,
    /// The DV, % of DV span.
    pub dv: Vec<f64>,
    /// The feedforward contribution to the process input, % of CV span.
    pub ff: Vec<f64>,
}

/// Runs the closed loop with the measured disturbance `path` and, if given,
/// the feedforward filter `ff`. The feedforward output is added to the
/// controller output at the process input, as `Inp_FF` is in a PPID.
pub fn simulate_with_dv<C: Controller + ?Sized>(
    model: &ProcessModel,
    controller: &mut C,
    scenario: &Scenario,
    path: &DisturbancePath,
    ff: Option<&FeedforwardFilter>,
) -> Result<DvRun, SimError> {
    let dt = controller.period();
    let h = dt.get();
    let dur = scenario.duration.get();
    require(dur.is_finite() && dur > 0.0, "duration", dur, "must be > 0")?;
    let n = (dur / h).round() as usize + 1;
    require(n <= 10_000_000, "duration", dur, "too many samples")?;
    let (y0, u0) = (scenario.y0.get(), scenario.u0.get());
    let mut process = DiscreteProcess::new(model, dt, y0, u0)?;
    let mut dist = DiscreteProcess::new(&path.model, dt, 0.0, 0.0)?;
    let mut filter = ff.map(|f| f.discretise(dt)).transpose()?;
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
    let mut dvs = Vec::with_capacity(n);
    let mut ffs = Vec::with_capacity(n);
    for k in 0..n {
        let t = Seconds::new(k as f64 * h);
        let y = process.output() + dist.output();
        let pv = meas.measure(y);
        let sp = scenario.sp_at(t.get());
        let cv = controller.update(sp, pv);
        let load = total(&scenario.disturbances, t);
        let dv = total(&path.dv, t);
        let f = filter.as_mut().map_or(0.0, |f| f.step(dv));
        process.step(cv + load + f);
        dist.step(dv);
        run.sp.push(sp);
        run.pv.push(pv);
        run.y.push(y);
        run.cv.push(cv);
        run.load.push(load);
        dvs.push(dv);
        ffs.push(f);
    }
    Ok(DvRun {
        run,
        dv: dvs,
        ff: ffs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controller::{IdealGains, IdealPid, IdealPidConfig};
    use crate::measurement::MeasurementConfig;
    use approx::assert_relative_eq;
    use lt_core::config::ControlAction;
    use lt_core::units::{Percent, PercentPerPercent as Kp};

    fn fopdt(k: f64, tau: f64, theta: f64) -> ProcessModel {
        ProcessModel::Fopdt {
            k: Kp::new(k),
            tau: Seconds::new(tau),
            theta: Seconds::new(theta),
        }
    }

    fn pi_controller(dt: f64) -> IdealPid {
        let cfg = IdealPidConfig::new(
            IdealGains::pi(Kp::new(0.8), Seconds::new(10.0)),
            ControlAction::Reverse,
        );
        IdealPid::new(cfg, Seconds::new(dt), 50.0).unwrap()
    }

    fn scenario(duration: f64) -> Scenario {
        Scenario {
            duration: Seconds::new(duration),
            y0: Percent::new(50.0),
            u0: Percent::new(50.0),
            sp_changes: Vec::new(),
            disturbances: Vec::new(),
            measurement: MeasurementConfig::ideal(),
        }
    }

    fn dv_step(at: f64, size: f64) -> Vec<Disturbance> {
        vec![Disturbance::Step {
            at: Seconds::new(at),
            size: Percent::new(size),
        }]
    }

    #[test]
    fn a_lead_lag_matches_the_analytic_step_response() {
        // (Tl s + 1)/(Tg s + 1) on a unit step: y(t) = 1 + (Tl/Tg − 1)·e^(−t/Tg).
        let f = FeedforwardFilter {
            gain: Kp::new(2.0),
            lead: Seconds::new(8.0),
            lag: Seconds::new(4.0),
            delay: Seconds::new(0.0),
        };
        // The step is applied at sample 0, so the output at sample k is the
        // continuous output at t = k·Δt.
        let h = 0.1;
        let mut r = f.discretise(Seconds::new(h)).unwrap();
        for k in 0..200 {
            let y = r.step(1.0);
            let t = k as f64 * h;
            let want = 2.0 * (1.0 + (8.0 / 4.0 - 1.0) * (-t / 4.0_f64).exp());
            assert_relative_eq!(y, want, epsilon = 1e-9);
        }
    }

    #[test]
    fn the_dead_time_delays_the_output_by_whole_samples() {
        let f = FeedforwardFilter {
            gain: Kp::new(1.0),
            lead: Seconds::new(0.0),
            lag: Seconds::new(0.0),
            delay: Seconds::new(0.5),
        };
        let mut r = f.discretise(Seconds::new(0.1)).unwrap();
        let out: Vec<f64> = (0..8).map(|_| r.step(1.0)).collect();
        assert_eq!(&out[..5], &[0.0; 5]);
        assert_eq!(&out[5..], &[1.0; 3]);
    }

    #[test]
    fn a_pure_lead_and_a_negative_time_are_refused() {
        let lead = FeedforwardFilter {
            gain: Kp::new(1.0),
            lead: Seconds::new(1.0),
            lag: Seconds::new(0.0),
            delay: Seconds::new(0.0),
        };
        assert!(lead.validate().is_err());
        let neg = FeedforwardFilter {
            delay: Seconds::new(-1.0),
            ..FeedforwardFilter::gain_only(Kp::new(1.0))
        };
        assert!(neg.validate().is_err());
    }

    #[test]
    fn without_feedforward_the_dv_moves_the_pv_by_its_gain() {
        // P-less check: a very weak controller leaves the open-loop effect.
        let gp = fopdt(1.0, 10.0, 2.0);
        let gd = fopdt(0.5, 6.0, 1.0);
        let mut c = pi_controller(0.1);
        let path = DisturbancePath {
            model: gd,
            dv: dv_step(10.0, 10.0),
        };
        let run = simulate_with_dv(&gp, &mut c, &scenario(200.0), &path, None).unwrap();
        // The true process output rises by Kd·Δdv·(1 − e^(−(t − θ)/τ)) before
        // the controller reacts much: compare the first 3 s after the delay.
        let k = |t: f64| (t / 0.1).round() as usize;
        let t = 12.0;
        let want = 0.5 * 10.0 * (1.0 - (-(t - 10.0 - 1.0) / 6.0_f64).exp());
        // The controller responds to the PV with dead time 2 s, so up to
        // t = 10 + 1 + 2 the CV has not moved: the open-loop formula holds.
        let y = run.run.y[k(t)] - 50.0;
        assert_relative_eq!(y, want, epsilon = 0.02);
        assert!(run.ff.iter().all(|v| *v == 0.0));
    }

    #[test]
    fn exact_feedforward_cancels_the_disturbance() {
        // Gff = −Gd/Gp with exact models: Kff = −Kd/Kp, lead = τp, lag = τd,
        // delay = θd − θp. The PV stays within 2 % of the no-feedforward
        // peak (the remaining error is the hold of the filter output, of the
        // order of Δt/T_lag = 0.005).
        let (kp, taup, thp) = (1.0, 10.0, 2.0);
        let (kd, taud, thd) = (0.8, 6.0, 3.0);
        let gp = fopdt(kp, taup, thp);
        let gd = fopdt(kd, taud, thd);
        let dt = 0.05;
        let ff = FeedforwardFilter {
            gain: Kp::new(-kd / kp),
            lead: Seconds::new(taup),
            lag: Seconds::new(taud),
            delay: Seconds::new(thd - thp),
        };
        let path = DisturbancePath {
            model: gd,
            dv: dv_step(10.0, 10.0),
        };
        let off =
            simulate_with_dv(&gp, &mut pi_controller(dt), &scenario(120.0), &path, None).unwrap();
        let on = simulate_with_dv(
            &gp,
            &mut pi_controller(dt),
            &scenario(120.0),
            &path,
            Some(&ff),
        )
        .unwrap();
        let peak = |r: &DvRun| {
            r.run
                .pv
                .iter()
                .map(|v| (v - 50.0).abs())
                .fold(0.0, f64::max)
        };
        assert!(peak(&off) > 2.0, "no-feedforward peak {}", peak(&off));
        assert!(
            peak(&on) < 0.02 * peak(&off),
            "with feedforward {} against {}",
            peak(&on),
            peak(&off)
        );
        // The feedforward moved the valve against the disturbance.
        assert!(on.ff.iter().any(|v| *v < -1.0));
    }

    #[test]
    fn a_wrong_gain_leaves_a_proportional_residual() {
        let (gp, gd) = (fopdt(1.0, 10.0, 2.0), fopdt(0.8, 6.0, 3.0));
        let path = DisturbancePath {
            model: gd,
            dv: dv_step(10.0, 10.0),
        };
        let exact = FeedforwardFilter {
            gain: Kp::new(-0.8),
            lead: Seconds::new(10.0),
            lag: Seconds::new(6.0),
            delay: Seconds::new(1.0),
        };
        let peak = |f: Option<&FeedforwardFilter>| {
            let r = simulate_with_dv(&gp, &mut pi_controller(0.05), &scenario(120.0), &path, f)
                .unwrap();
            r.run
                .pv
                .iter()
                .map(|v| (v - 50.0).abs())
                .fold(0.0, f64::max)
        };
        let off = peak(None);
        let low = peak(Some(&exact.scaled(0.7)));
        let high = peak(Some(&exact.scaled(1.3)));
        // A 30 % gain error leaves a visible residual, smaller than the
        // uncompensated disturbance.
        assert!(low > 0.05 * off && low < 0.6 * off, "{low} {off}");
        assert!(high > 0.05 * off && high < 0.6 * off, "{high} {off}");
    }
}
