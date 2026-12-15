//! Emulation of the Logix PIDE instruction (data type `PID_ENHANCED`).
//!
//! Source: Rockwell Automation, *Logix 5000 Controllers Advanced Process
//! Control and Drives Instructions*, 1756-RM006, pp. 66–92. Facts are
//! recorded in `docs/VERIFY.md` as PIDE-xx.
//!
//! Velocity form with E in % of span and Δt in seconds (PIDE-16; RM006
//! calls the equations "representative"):
//!
//! ```text
//! independent: CV(n) = CV(n−1) + Kp·ΔE + (Ki/60)·E·Δt + 60·Kd·(E(n) − 2E(n−1) + E(n−2))/Δt
//! dependent:   CV(n) = CV(n−1) + Kc·(ΔE + E·Δt/(60·Ti) + 60·Td·(E(n) − 2E(n−1) + E(n−2))/Δt)
//! ```
//!
//! `PVEProportional` and `PVEDerivative` (PIDE-10) select whether the P and
//! D terms use the change in E or the change in PV. With PV, the term uses
//! −PV for reverse action and +PV for direct action, so that it has the
//! same sign as the error-based term when SP is constant (derived, not
//! printed). Defaults: P on E, D on PV.
//!
//! The CV is clamped to `CVLLimit`…`CVHLimit` and rate limited by
//! `CVROCLimit` (%/s, 0 disables) (PIDE-11).
//!
//! Assumptions (`to verify`):
//! - CV(n−1) is the previous CV after limiting, which makes the velocity
//!   form free of windup (PIDE-22).
//! - In the dependent form, `IGain` = 0 disables the integral (PIDE-23).
//!
//! Not emulated: `DSmoothing` (the filter is not documented, PIDE-17);
//! zero-crossing deadband (`ZCDeadband`); feedforward; modes other than
//! Auto; SP limits and ramping; `TimingMode` other than periodic.

use super::VelocityGains;
use crate::controller::Controller;
use crate::error::{SimError, require};
use lt_core::config::ControlAction;
use lt_core::units::{Percent, PercentPerSecond, Seconds};

/// The PIDE parameters the emulator uses, in % of span.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PideConfig {
    /// `PGain`, `IGain`, `DGain` and `DependIndepend`.
    pub gains: VelocityGains,
    /// `ControlAction` (true = direct).
    pub action: ControlAction,
    /// `PVEProportional` (default false).
    pub pv_proportional: bool,
    /// `PVEDerivative` (default true).
    pub pv_derivative: bool,
    /// `CVLLimit`, %.
    pub cv_lo: Percent,
    /// `CVHLimit`, %.
    pub cv_hi: Percent,
    /// `CVROCLimit`, %/s. 0 disables.
    pub cv_roc: PercentPerSecond,
}

impl PideConfig {
    /// Instruction defaults apart from gains and action.
    pub fn new(gains: VelocityGains, action: ControlAction) -> Self {
        Self {
            gains,
            action,
            pv_proportional: false,
            pv_derivative: true,
            cv_lo: Percent::new(0.0),
            cv_hi: Percent::new(100.0),
            cv_roc: PercentPerSecond::new(0.0),
        }
    }
}

/// The PIDE emulator.
#[derive(Debug, Clone)]
pub struct Pide {
    cfg: PideConfig,
    dt: f64,
    cv: f64,
    sp1: f64,
    pv1: f64,
    sp2: f64,
    pv2: f64,
}

impl Pide {
    /// Creates the emulator with update period `dt` (`DeltaT`), at steady
    /// state with SP = PV = 0 and CV = `cv0` %.
    pub fn new(cfg: PideConfig, dt: Seconds, cv0: f64) -> Result<Self, SimError> {
        cfg.gains.validate()?;
        let t = dt.get();
        require(t.is_finite() && t > 0.0, "dt", t, "must be > 0")?;
        let (lo, hi) = (cfg.cv_lo.get(), cfg.cv_hi.get());
        require(lo < hi, "cv_lo", lo, "must be below cv_hi")?;
        let roc = cfg.cv_roc.get();
        require(roc.is_finite() && roc >= 0.0, "cv_roc", roc, "must be >= 0")?;
        let mut p = Self {
            cfg,
            dt: t,
            cv: 0.0,
            sp1: 0.0,
            pv1: 0.0,
            sp2: 0.0,
            pv2: 0.0,
        };
        p.initialise(0.0, 0.0, cv0);
        Ok(p)
    }
}

impl Controller for Pide {
    fn update(&mut self, sp: f64, pv: f64) -> f64 {
        let s = self.cfg.action.sign();
        let dt = self.dt;
        let g = self.cfg.gains;
        let e = s * (sp - pv);
        let e1 = s * (self.sp1 - self.pv1);
        let e2 = s * (self.sp2 - self.pv2);
        let (xp, xp1) = if self.cfg.pv_proportional {
            (-s * pv, -s * self.pv1)
        } else {
            (e, e1)
        };
        let (xd, xd1, xd2) = if self.cfg.pv_derivative {
            (-s * pv, -s * self.pv1, -s * self.pv2)
        } else {
            (e, e1, e2)
        };
        let dp = g.proportional() * (xp - xp1);
        let di = g.integral_per_minute() / 60.0 * e * dt;
        let dd = 60.0 * g.derivative_minutes() * (xd - 2.0 * xd1 + xd2) / dt;

        let mut cv = self.cv + dp + di + dd;
        let roc = self.cfg.cv_roc.get();
        if roc > 0.0 {
            cv = cv.clamp(self.cv - roc * dt, self.cv + roc * dt);
        }
        let cv = cv.clamp(self.cfg.cv_lo.get(), self.cfg.cv_hi.get());

        self.cv = cv;
        self.sp2 = self.sp1;
        self.pv2 = self.pv1;
        self.sp1 = sp;
        self.pv1 = pv;
        cv
    }

    fn initialise(&mut self, sp: f64, pv: f64, cv: f64) {
        self.cv = cv.clamp(self.cfg.cv_lo.get(), self.cfg.cv_hi.get());
        self.sp1 = sp;
        self.sp2 = sp;
        self.pv1 = pv;
        self.pv2 = pv;
    }

    fn period(&self) -> Seconds {
        Seconds::new(self.dt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use approx::assert_relative_eq;
    use lt_core::units::{Minutes, PerMinute, PercentPerPercent};

    fn pide(g: VelocityGains, dt: f64) -> Pide {
        let mut c = PideConfig::new(g, ControlAction::Reverse);
        c.cv_lo = Percent::new(-1e6);
        c.cv_hi = Percent::new(1e6);
        let mut p = Pide::new(c, Seconds::new(dt), 0.0).unwrap();
        p.initialise(50.0, 50.0, 0.0);
        p
    }

    fn indep(p: f64, i: f64, d: f64) -> VelocityGains {
        VelocityGains::Independent {
            p_gain: PercentPerPercent::new(p),
            i_gain: PerMinute::new(i),
            d_gain: Minutes::new(d),
        }
    }

    #[test]
    fn rm006_independent_equation_by_hand() {
        // Kp = 2, Ki = 3 /min, Δt = 0.5 s, E = 4 % from scan 1:
        // scan 1: 2·4 + (3/60)·4·0.5 = 8.1; each later scan adds 0.1.
        let mut p = pide(indep(2.0, 3.0, 0.0), 0.5);
        assert_relative_eq!(p.update(54.0, 50.0), 8.1, epsilon = 1e-12);
        assert_relative_eq!(p.update(54.0, 50.0), 8.2, epsilon = 1e-12);
    }

    #[test]
    fn dependent_matches_independent_after_conversion() {
        let mut a = pide(
            VelocityGains::Dependent {
                kc: PercentPerPercent::new(1.5),
                ti: Minutes::new(3.0),
                td: Minutes::new(0.2),
            },
            0.25,
        );
        let mut b = pide(indep(1.5, 0.5, 0.3), 0.25);
        for k in 0..200 {
            let pv = 50.0 + (k as f64 * 0.1).cos();
            assert_relative_eq!(a.update(52.0, pv), b.update(52.0, pv), epsilon = 1e-9);
        }
    }

    #[test]
    fn derivative_on_pv_ignores_setpoint_steps() {
        let mut p = pide(indep(0.0, 0.0, 1.0), 1.0);
        assert_relative_eq!(p.update(60.0, 50.0), 0.0, epsilon = 1e-12);
        let mut c = PideConfig::new(indep(0.0, 0.0, 1.0), ControlAction::Reverse);
        c.pv_derivative = false;
        c.cv_lo = Percent::new(-1e6);
        c.cv_hi = Percent::new(1e6);
        let mut q = Pide::new(c, Seconds::new(1.0), 0.0).unwrap();
        q.initialise(50.0, 50.0, 0.0);
        // Derivative kick: 60·1·10/1 = 600.
        assert_relative_eq!(q.update(60.0, 50.0), 600.0, epsilon = 1e-9);
    }

    #[test]
    fn limits_and_rate_limit() {
        let mut c = PideConfig::new(indep(10.0, 0.0, 0.0), ControlAction::Reverse);
        c.cv_roc = PercentPerSecond::new(1.0);
        let mut p = Pide::new(c, Seconds::new(2.0), 50.0).unwrap();
        p.initialise(50.0, 50.0, 50.0);
        assert_relative_eq!(p.update(60.0, 50.0), 52.0, epsilon = 1e-12);
        let c = PideConfig::new(indep(10.0, 0.0, 0.0), ControlAction::Direct);
        let mut p = Pide::new(c, Seconds::new(2.0), 50.0).unwrap();
        p.initialise(50.0, 50.0, 50.0);
        assert_relative_eq!(p.update(50.0, 60.0), 100.0, epsilon = 1e-12);
    }
}
