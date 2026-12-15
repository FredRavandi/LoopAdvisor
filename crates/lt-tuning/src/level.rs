//! Averaging level control (SPEC §13.2).
//!
//! The engineer gives the largest allowed level deviation ΔL (% of level
//! span) and the expected flow step ΔF at the process input (% of CV span).
//! The tool finds the slowest Lambda integrating PI (largest λ) whose peak
//! level deviation after the input step does not exceed ΔL, by closed-loop
//! simulation and bisection on λ. Slow tuning lets the level absorb flow
//! changes so the manipulated flow moves smoothly.
//!
//! Analytic check: for Ki·e^(−θs)/s with θ = 0, Lambda integrating PI
//! (Kc = 2/(Ki·λ), Ti = 2λ) gives y(s)/d(s) = Ki·s/(s + 1/λ)², so a load
//! step ΔF produces y(t) = Ki·ΔF·t·e^(−t/λ), with peak Ki·ΔF·λ/e at t = λ.
//! Hence λ = e·ΔL/(Ki·ΔF).

use crate::error::{TuningError, require};
use crate::ideal::IdealGains;
use crate::rules::{Rule, tune};
use lt_core::units::{Percent, Seconds};
use lt_sim::closed_loop::{Scenario, simulate};
use lt_sim::controller::{IdealPid, IdealPidConfig};
use lt_sim::process::ProcessModel;

/// Result of the averaging-level design.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AveragingDesign {
    /// Closed-loop time constant.
    pub lambda: Seconds,
    /// Gains.
    pub gains: IdealGains,
    /// Peak level deviation achieved.
    pub peak: Percent,
    /// `false` if even λ = 1.5θ (the Fast preset) exceeds ΔL; `lambda`
    /// then holds that fastest value.
    pub feasible: bool,
}

/// Peak |PV deviation| for an input step `df` under Lambda integrating PI
/// with closed-loop time constant `l`. CV limits are wide so the result is
/// linear.
fn peak_deviation(
    model: &ProcessModel,
    l: f64,
    df: f64,
    h: f64,
) -> Result<(f64, IdealGains), TuningError> {
    let gains = tune(Rule::LambdaIntegratingPi, model, Some(Seconds::new(l)))?;
    let mut cfg = IdealPidConfig::new(gains, crate::rules::required_action(model));
    cfg.cv_lo = Percent::new(-1e9);
    cfg.cv_hi = Percent::new(1e9);
    let mut c = IdealPid::new(cfg, Seconds::new(h), 50.0)?;
    let duration = 12.0 * l + 4.0 * model.theta().get() + 20.0 * h;
    let sc = Scenario::load_step(
        Seconds::new(duration),
        Percent::new(50.0),
        Percent::new(50.0),
        Seconds::new(h),
        Percent::new(df),
    );
    let run = simulate(model, &mut c, &sc)?;
    let peak = run.y.iter().map(|y| (y - 50.0).abs()).fold(0.0, f64::max);
    Ok((peak, gains))
}

/// Designs averaging level control for an integrating `model`.
/// `max_dev` is ΔL, `flow_step` ΔF, `sample` the update period.
pub fn averaging_level(
    model: &ProcessModel,
    max_dev: Percent,
    flow_step: Percent,
    sample: Seconds,
) -> Result<AveragingDesign, TuningError> {
    if !model.is_integrating() {
        return Err(TuningError::NotApplicable {
            rule: "averaging level",
            reason: "needs an integrating model",
        });
    }
    let (dl, df, h) = (max_dev.get(), flow_step.get().abs(), sample.get());
    require(dl.is_finite() && dl > 0.0, "max_dev", dl, "must be > 0")?;
    require(
        df.is_finite() && df > 0.0,
        "flow_step",
        df,
        "must be non-zero",
    )?;
    require(h.is_finite() && h > 0.0, "sample", h, "must be > 0")?;
    let theta = model.theta().get();
    let base = if theta > 0.0 { theta } else { h };
    let l_min = 1.5 * base;
    let (p_min, g_min) = peak_deviation(model, l_min, df, h)?;
    if p_min > dl {
        return Ok(AveragingDesign {
            lambda: Seconds::new(l_min),
            gains: g_min,
            peak: Percent::new(p_min),
            feasible: false,
        });
    }
    // Grow the bracket until the peak exceeds ΔL.
    let mut lo = l_min;
    let mut hi = l_min * 2.0;
    let mut guard = 0;
    while peak_deviation(model, hi, df, h)?.0 <= dl {
        lo = hi;
        hi *= 2.0;
        guard += 1;
        if guard > 60 {
            return Err(TuningError::InvalidParameter {
                name: "max_dev",
                value: dl,
                reason: "no λ reaches this deviation",
            });
        }
    }
    for _ in 0..50 {
        let mid = 0.5 * (lo + hi);
        if peak_deviation(model, mid, df, h)?.0 <= dl {
            lo = mid;
        } else {
            hi = mid;
        }
        if hi - lo <= 1e-6 * hi {
            break;
        }
    }
    let (peak, gains) = peak_deviation(model, lo, df, h)?;
    Ok(AveragingDesign {
        lambda: Seconds::new(lo),
        gains,
        peak: Percent::new(peak),
        feasible: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use approx::assert_relative_eq;
    use lt_core::units::IntegratingGain;

    #[test]
    fn matches_analytic_lambda_without_delay() {
        // Ki = 0.01 %/s per %, ΔF = 10 %, ΔL = 5 %: λ = e·5/(0.01·10) = 135.9 s.
        let m = ProcessModel::Ipdt {
            ki: IntegratingGain::new(0.01),
            theta: Seconds::new(0.0),
        };
        let d =
            averaging_level(&m, Percent::new(5.0), Percent::new(10.0), Seconds::new(0.1)).unwrap();
        assert!(d.feasible);
        let want = std::f64::consts::E * 5.0 / (0.01 * 10.0);
        assert_relative_eq!(d.lambda.get(), want, max_relative = 0.01);
        assert!(d.peak.get() <= 5.0 + 1e-9);
    }

    #[test]
    fn infeasible_when_deviation_too_small() {
        let m = ProcessModel::Ipdt {
            ki: IntegratingGain::new(0.05),
            theta: Seconds::new(20.0),
        };
        let d =
            averaging_level(&m, Percent::new(0.1), Percent::new(10.0), Seconds::new(1.0)).unwrap();
        assert!(!d.feasible);
        assert_relative_eq!(d.lambda.get(), 30.0);
    }
}
