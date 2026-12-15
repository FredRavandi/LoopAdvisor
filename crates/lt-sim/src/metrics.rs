//! Performance metrics of a sampled response.
//!
//! Definitions follow K. J. Åström and T. Hägglund, *Advanced PID Control*,
//! ISA, 2006, §4.2 (step-response specifications):
//!
//! - rise time: time from 10 % to 90 % of the step, crossings interpolated
//!   linearly between samples;
//! - overshoot: largest excursion beyond the final value, in % of the step;
//! - settling time: time from the step until the response last leaves the
//!   band ±`band`·|step| around the final value (taken at the next sample);
//! - IAE: ∫|SP − PV| dt, rectangular sum, in %·s;
//! - CV moves: largest single-sample change and total travel Σ|Δcv|.

use lt_core::units::{Percent, Seconds};

/// Step-response metrics. `None` where the response never reaches the
/// level that defines the metric.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StepMetrics {
    /// 10–90 % rise time.
    pub rise_time: Option<Seconds>,
    /// Overshoot in % of the step size.
    pub overshoot: Percent,
    /// Settling time measured from the step.
    pub settling_time: Option<Seconds>,
}

/// Computes step metrics for `y` sampled every `dt` from t = 0, with the
/// step applied at `t_step`, moving the response from `y_start` towards
/// `y_final`. `band` is a fraction, for example 0.02.
pub fn step_metrics(
    dt: Seconds,
    t_step: Seconds,
    y: &[f64],
    y_start: f64,
    y_final: f64,
    band: f64,
) -> StepMetrics {
    let h = dt.get();
    let step = y_final - y_start;
    if step == 0.0 || !step.is_finite() || y.is_empty() || h <= 0.0 {
        return StepMetrics {
            rise_time: None,
            overshoot: Percent::new(0.0),
            settling_time: None,
        };
    }
    let k0 = ((t_step.get() / h).ceil().max(0.0)) as usize;
    let frac = |v: f64| (v - y_start) / step;
    let crossing = |level: f64| -> Option<f64> {
        for k in k0.max(1)..y.len() {
            let (a, b) = (frac(y[k - 1]), frac(y[k]));
            if a < level && b >= level {
                let w = (level - a) / (b - a);
                return Some((k as f64 - 1.0 + w) * h);
            }
        }
        None
    };
    let rise_time = match (crossing(0.1), crossing(0.9)) {
        (Some(a), Some(b)) => Some(Seconds::new(b - a)),
        _ => None,
    };
    let overshoot = y[k0.min(y.len())..]
        .iter()
        .map(|&v| (frac(v) - 1.0) * 100.0)
        .fold(0.0, f64::max);
    let tol = band * step.abs();
    let last_out = y
        .iter()
        .enumerate()
        .skip(k0)
        .rev()
        .find(|(_, v)| (*v - y_final).abs() > tol)
        .map(|(k, _)| k);
    let settling_time = match last_out {
        None => Some(Seconds::new(0.0)),
        Some(k) if k + 1 < y.len() => Some(Seconds::new((k + 1) as f64 * h - t_step.get())),
        Some(_) => None,
    };
    StepMetrics {
        rise_time,
        overshoot: Percent::new(overshoot),
        settling_time,
    }
}

/// Integral of absolute error ∫|SP − PV| dt in %·s.
pub fn iae(dt: Seconds, sp: &[f64], pv: &[f64]) -> f64 {
    sp.iter().zip(pv).map(|(s, p)| (s - p).abs()).sum::<f64>() * dt.get()
}

/// Largest single-sample CV change, % of span.
pub fn max_cv_move(cv: &[f64]) -> Percent {
    Percent::new(
        cv.windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f64::max),
    )
}

/// Total CV travel Σ|Δcv|, % of span.
pub fn cv_travel(cv: &[f64]) -> Percent {
    Percent::new(cv.windows(2).map(|w| (w[1] - w[0]).abs()).sum())
}

#[cfg(test)]
mod tests {
    use super::*;
    use approx::assert_relative_eq;

    #[test]
    fn first_order_step() {
        // y = 1 − e^(−t/τ): rise τ·ln 9, settling (2 %) τ·ln 50, no
        // overshoot, IAE = τ.
        let (tau, h) = (10.0, 0.001);
        let y: Vec<f64> = (0..200_000)
            .map(|k| 1.0 - (-(k as f64) * h / tau).exp())
            .collect();
        let m = step_metrics(Seconds::new(h), Seconds::new(0.0), &y, 0.0, 1.0, 0.02);
        assert_relative_eq!(m.rise_time.unwrap().get(), tau * 9f64.ln(), epsilon = 1e-4);
        assert_relative_eq!(
            m.settling_time.unwrap().get(),
            tau * 50f64.ln(),
            epsilon = 2.0 * h
        );
        assert_eq!(m.overshoot.get(), 0.0);
        let sp = vec![1.0; y.len()];
        assert_relative_eq!(iae(Seconds::new(h), &sp, &y), tau, epsilon = 1e-3);
    }

    #[test]
    fn second_order_overshoot() {
        // ζ = 0.3, ωn = 1: overshoot = exp(−πζ/√(1 − ζ²)) = 37.23 %.
        let (z, h) = (0.3f64, 0.001);
        let wd = (1.0 - z * z).sqrt();
        let y: Vec<f64> = (0..60_000)
            .map(|k| {
                let t = k as f64 * h;
                1.0 - (-z * t).exp() * ((wd * t).cos() + z / wd * (wd * t).sin())
            })
            .collect();
        let m = step_metrics(Seconds::new(h), Seconds::new(0.0), &y, 0.0, 1.0, 0.02);
        let want = 100.0 * (-std::f64::consts::PI * z / wd).exp();
        assert_relative_eq!(m.overshoot.get(), want, epsilon = 1e-3);
    }

    #[test]
    fn downward_steps_and_cv_moves() {
        let y = [10.0, 10.0, 8.0, 5.0, 4.0, 4.0, 4.0];
        let m = step_metrics(Seconds::new(1.0), Seconds::new(1.0), &y, 10.0, 4.0, 0.02);
        // 10 % level (9.4) crossed at t = 1.3; 90 % (4.6) at t = 3.4.
        assert_relative_eq!(m.rise_time.unwrap().get(), 2.1, epsilon = 1e-12);
        assert_relative_eq!(m.settling_time.unwrap().get(), 3.0);
        assert_relative_eq!(max_cv_move(&y).get(), 3.0);
        assert_relative_eq!(cv_travel(&y).get(), 6.0);
    }

    #[test]
    fn never_settles() {
        let y = [0.0, 0.5, 0.6, 0.7];
        let m = step_metrics(Seconds::new(1.0), Seconds::new(0.0), &y, 0.0, 1.0, 0.02);
        assert!(m.settling_time.is_none());
        assert!(m.rise_time.is_none());
    }
}
