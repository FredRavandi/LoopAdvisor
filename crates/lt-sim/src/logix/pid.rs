//! Emulation of the Logix PID instruction. **Partly unverified.**
//!
//! Source: Rockwell Automation, *Logix 5000 Controllers General
//! Instructions*, 1756-RM018 (replaces 1756-RM003), PID chapter. Facts are
//! recorded in `docs/VERIFY.md` as PID-xx.
//!
//! The instruction uses a positional form (PID-14):
//!
//! ```text
//! independent: CV = KP·E + KI·∫E dt + KD·dE/dt + BIAS          (KI 1/s, KD s)
//! dependent:   CV = Kc·(E + 1/(60·Ti)·∫E dt + 60·Td·dE/dt) + BIAS (Ti, Td min)
//! ```
//!
//! RM018 does not print the discrete equations (PID-20: the equation cells
//! on p. 663 are empty). This emulator therefore assumes, with status
//! `to verify`:
//! - E is in % of span (PV scaled by `.MAXS`/`.MINS`), so KP is %/%
//!   (CONV-06).
//! - The integral is a rectangular sum of E·`.UPD`.
//! - The derivative is a backward difference over one `.UPD`, of −PV for
//!   reverse and +PV for direct action when `.DOE` = 0 (PID-07), or of E when
//!   `.DOE` = 1.
//!
//! Anti-windup (PID-19, verified): the integral stops while the CV is at
//! `.MAXO` or `.MINO` and resumes once it leaves the limit. Implemented as:
//! the integral is not updated in a scan whose unclamped CV lies beyond a
//! limit in the direction the error pushes it.
//!
//! Not emulated: derivative smoothing (`.NDF`, PID-16, filter undocumented);
//! deadband (`.DB`); manual and software manual; feedforward other than a
//! constant bias.

use crate::controller::Controller;
use crate::error::{SimError, require};
use lt_core::config::ControlAction;
use lt_core::units::{Minutes, PerSecond, Percent, PercentPerPercent, Seconds};

/// Gains of the PID instruction (`.KP`, `.KI`, `.KD`) in the units of the
/// selected form (PID-02, PID-03).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PidGains {
    /// `.CTL` PE = 0.
    Independent {
        /// `.KP`, unitless.
        kp: PercentPerPercent,
        /// `.KI`, 1/s.
        ki: PerSecond,
        /// `.KD`, s.
        kd: Seconds,
    },
    /// `.CTL` PE = 1.
    Dependent {
        /// `.KP` = Kc, unitless.
        kc: PercentPerPercent,
        /// `.KI` = Ti, min per repeat. 0 disables the integral (assumed).
        ti: Minutes,
        /// `.KD` = Td, min.
        td: Minutes,
    },
}

impl PidGains {
    /// Converts to (proportional, integral 1/s, derivative s) acting on E.
    fn per_second(&self) -> (f64, f64, f64) {
        match *self {
            PidGains::Independent { kp, ki, kd } => (kp.get(), ki.get(), kd.get()),
            PidGains::Dependent { kc, ti, td } => {
                let kc = kc.get();
                let ki = if ti.get() > 0.0 {
                    kc / (60.0 * ti.get())
                } else {
                    0.0
                };
                (kc, ki, kc * td.get() * 60.0)
            }
        }
    }
}

/// The PID parameters the emulator uses.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PidConfig {
    /// Gains and form.
    pub gains: PidGains,
    /// `.CTL` CA.
    pub action: ControlAction,
    /// `.CTL` DOE: derivative of error (true) or of PV (false, default).
    pub derivative_of_error: bool,
    /// `.MINO`, %.
    pub cv_lo: Percent,
    /// `.MAXO`, %.
    pub cv_hi: Percent,
}

impl PidConfig {
    /// Defaults: derivative of PV, limits 0–100 %.
    pub fn new(gains: PidGains, action: ControlAction) -> Self {
        Self {
            gains,
            action,
            derivative_of_error: false,
            cv_lo: Percent::new(0.0),
            cv_hi: Percent::new(100.0),
        }
    }
}

/// The PID emulator.
#[derive(Debug, Clone)]
pub struct Pid {
    cfg: PidConfig,
    upd: f64,
    bias: f64,
    integral: f64,
    xd1: f64,
}

impl Pid {
    /// Creates the emulator with update time `upd` (`.UPD`), at steady
    /// state with SP = PV = 0 and CV = `cv0` %.
    pub fn new(cfg: PidConfig, upd: Seconds, cv0: f64) -> Result<Self, SimError> {
        let (p, i, d) = cfg.gains.per_second();
        require(p.is_finite() && p >= 0.0, "kp", p, "must be >= 0")?;
        require(i.is_finite() && i >= 0.0, "ki", i, "must be >= 0")?;
        require(d.is_finite() && d >= 0.0, "kd", d, "must be >= 0")?;
        let t = upd.get();
        require(t.is_finite() && t > 0.0, "upd", t, "must be > 0")?;
        let (lo, hi) = (cfg.cv_lo.get(), cfg.cv_hi.get());
        require(lo < hi, "cv_lo", lo, "must be below cv_hi")?;
        let mut c = Self {
            cfg,
            upd: t,
            bias: 0.0,
            integral: 0.0,
            xd1: 0.0,
        };
        c.initialise(0.0, 0.0, cv0);
        Ok(c)
    }

    fn derivative_input(&self, sp: f64, pv: f64) -> f64 {
        let s = self.cfg.action.sign();
        if self.cfg.derivative_of_error {
            s * (sp - pv)
        } else {
            -s * pv
        }
    }
}

impl Controller for Pid {
    fn update(&mut self, sp: f64, pv: f64) -> f64 {
        let (kp, ki, kd) = self.cfg.gains.per_second();
        let (lo, hi) = (self.cfg.cv_lo.get(), self.cfg.cv_hi.get());
        let e = self.cfg.action.sign() * (sp - pv);
        let xd = self.derivative_input(sp, pv);
        let d = kd * (xd - self.xd1) / self.upd;
        self.xd1 = xd;
        let candidate = self.integral + ki * e * self.upd;
        let u_try = self.bias + kp * e + candidate + d;
        let push = e * (kp + ki);
        let blocked = (u_try > hi && push > 0.0) || (u_try < lo && push < 0.0);
        if !blocked {
            self.integral = candidate;
        }
        (self.bias + kp * e + self.integral + d).clamp(lo, hi)
    }

    fn initialise(&mut self, sp: f64, pv: f64, cv: f64) {
        let (kp, ki, _) = self.cfg.gains.per_second();
        let e = self.cfg.action.sign() * (sp - pv);
        self.xd1 = self.derivative_input(sp, pv);
        if ki > 0.0 {
            self.bias = 0.0;
            self.integral = cv - kp * e;
        } else {
            self.bias = cv - kp * e;
            self.integral = 0.0;
        }
    }

    fn period(&self) -> Seconds {
        Seconds::new(self.upd)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use approx::assert_relative_eq;

    #[test]
    fn dependent_and_independent_agree_with_rm018_conversion() {
        // RM018 p. 664: Ki = Kc/(60·Ti), Kd = Kc·Td·60.
        let dep = PidGains::Dependent {
            kc: PercentPerPercent::new(2.0),
            ti: Minutes::new(0.5),
            td: Minutes::new(0.1),
        };
        let ind = PidGains::Independent {
            kp: PercentPerPercent::new(2.0),
            ki: PerSecond::new(2.0 / 30.0),
            kd: Seconds::new(12.0),
        };
        let mk = |g| {
            let mut c = Pid::new(
                PidConfig::new(g, ControlAction::Reverse),
                Seconds::new(0.1),
                50.0,
            )
            .unwrap();
            c.initialise(50.0, 50.0, 50.0);
            c
        };
        let (mut a, mut b) = (mk(dep), mk(ind));
        for k in 0..300 {
            let pv = 50.0 + 0.5 * (k as f64 * 0.05).sin();
            assert_relative_eq!(a.update(51.0, pv), b.update(51.0, pv), epsilon = 1e-9);
        }
    }

    #[test]
    fn positional_pi_by_hand() {
        let g = PidGains::Independent {
            kp: PercentPerPercent::new(1.0),
            ki: PerSecond::new(0.1),
            kd: Seconds::new(0.0),
        };
        let mut c = Pid::new(
            PidConfig::new(g, ControlAction::Reverse),
            Seconds::new(1.0),
            20.0,
        )
        .unwrap();
        c.initialise(50.0, 50.0, 20.0);
        // E = 5: CV = 20 + 5 + 0.5·k.
        for k in 1..5 {
            assert_relative_eq!(c.update(55.0, 50.0), 25.0 + 0.5 * k as f64, epsilon = 1e-12);
        }
    }

    #[test]
    fn integral_stops_at_limit() {
        let g = PidGains::Independent {
            kp: PercentPerPercent::new(1.0),
            ki: PerSecond::new(1.0),
            kd: Seconds::new(0.0),
        };
        let mut c = Pid::new(
            PidConfig::new(g, ControlAction::Reverse),
            Seconds::new(1.0),
            50.0,
        )
        .unwrap();
        for _ in 0..100 {
            c.update(100.0, 0.0);
        }
        assert!(c.update(0.0, 5.0) < 100.0);
    }
}
