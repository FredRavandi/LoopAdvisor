//! Ideal-form PI controller (positional, clamping anti-windup).
//!
//! ```text
//! u = u_bias + Kc · ( e + (1/Ti) · ∫ e dt ),   e = SP − PV (reverse action)
//! ```
//!
//! with Kc in %/% and Ti in seconds, all signals in % of span. The integral is
//! a forward-Euler sum. Anti-windup by conditional integration (clamping):
//! the integral is not updated in a step whose unclamped output lies beyond a
//! limit in the direction the error pushes it.
//!
//! Reference: K. J. Åström and T. Hägglund, *Advanced PID Control*, ISA,
//! 2006, §3.5 (integrator windup, conditional integration).
//!
//! This is the generic controller used by the M0 simulator. It is not a
//! Logix instruction emulation; those come in M1.

use crate::error::{SimError, require};
use lt_core::config::ControlAction;
use lt_core::units::{PercentPerPercent, Seconds};

/// PI tuning and limits.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PiParams {
    /// Controller gain.
    pub kc: PercentPerPercent,
    /// Integral (reset) time. Must be > 0.
    pub ti: Seconds,
    /// Control action.
    pub action: ControlAction,
    /// Output low limit, % of span.
    pub cv_lo: f64,
    /// Output high limit, % of span.
    pub cv_hi: f64,
}

/// A positional PI controller with a fixed sample period.
#[derive(Debug, Clone)]
pub struct IdealPi {
    p: PiParams,
    dt: f64,
    /// Integral state, scaled so that the integral contribution is
    /// Kc · integral / Ti.
    integral: f64,
    bias: f64,
}

impl IdealPi {
    /// Creates the controller so that its first output equals `cv0` when the
    /// error is zero (bumpless start).
    pub fn new(params: PiParams, dt: Seconds, cv0: f64) -> Result<Self, SimError> {
        let (kc, ti, dt_s) = (params.kc.get(), params.ti.get(), dt.get());
        require(kc.is_finite(), "kc", kc, "must be finite")?;
        require(ti.is_finite() && ti > 0.0, "ti", ti, "must be > 0")?;
        require(dt_s.is_finite() && dt_s > 0.0, "dt", dt_s, "must be > 0")?;
        require(
            params.cv_lo < params.cv_hi,
            "cv_lo",
            params.cv_lo,
            "must be below cv_hi",
        )?;
        Ok(Self {
            p: params,
            dt: dt_s,
            integral: 0.0,
            bias: cv0.clamp(params.cv_lo, params.cv_hi),
        })
    }

    /// Computes the output for one sample from SP and PV (% of span).
    pub fn update(&mut self, sp: f64, pv: f64) -> f64 {
        let e = self.p.action.error(sp, pv);
        let kc = self.p.kc.get();
        let ti = self.p.ti.get();
        let candidate = self.integral + e * self.dt;
        let u_unclamped = self.bias + kc * (e + candidate / ti);
        let push = kc * e;
        let saturated = (u_unclamped > self.p.cv_hi && push > 0.0)
            || (u_unclamped < self.p.cv_lo && push < 0.0);
        if !saturated {
            self.integral = candidate;
        }
        let u = self.bias + kc * (e + self.integral / ti);
        u.clamp(self.p.cv_lo, self.p.cv_hi)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use approx::assert_relative_eq;

    fn params(kc: f64, ti: f64) -> PiParams {
        PiParams {
            kc: PercentPerPercent::new(kc),
            ti: Seconds::new(ti),
            action: ControlAction::Reverse,
            cv_lo: 0.0,
            cv_hi: 100.0,
        }
    }

    #[test]
    fn constant_error_ramps_by_kc_dt_over_ti() {
        // e = 1, Kc = 2, Ti = 10 s, dt = 1 s: u = 50 + 2·(1 + n/10).
        let mut c = IdealPi::new(params(2.0, 10.0), Seconds::new(1.0), 50.0).unwrap();
        for n in 1..=20 {
            let u = c.update(51.0, 50.0);
            assert_relative_eq!(u, 50.0 + 2.0 * (1.0 + n as f64 / 10.0), epsilon = 1e-12);
        }
    }

    #[test]
    fn direct_action_reverses_sign() {
        let mut p = params(1.0, 10.0);
        p.action = ControlAction::Direct;
        let mut c = IdealPi::new(p, Seconds::new(1.0), 50.0).unwrap();
        assert!(c.update(50.0, 55.0) > 50.0);
    }

    #[test]
    fn integral_does_not_wind_up() {
        let mut c = IdealPi::new(params(1.0, 5.0), Seconds::new(1.0), 50.0).unwrap();
        for _ in 0..1000 {
            assert!(c.update(200.0, 0.0) <= 100.0);
        }
        // Once the error reverses, the output must leave the limit at once
        // rather than after unwinding a huge integral.
        let u = c.update(0.0, 10.0);
        assert!(u < 100.0, "output stuck at limit: {u}");
    }
}
