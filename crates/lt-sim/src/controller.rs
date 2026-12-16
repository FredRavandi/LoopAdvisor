//! The controller interface and a reference ideal-form PID controller.
//!
//! All controllers in this crate work in % of span: SP and PV in % of the PV
//! span, CV in % of the CV span. Conversion from engineering units happens
//! before a value reaches a controller.

use crate::error::{SimError, require};
use lt_core::config::ControlAction;
use lt_core::units::{Percent, PercentPerPercent, Seconds};
use serde::{Deserialize, Serialize};

/// A discrete-time feedback controller executed once per period.
pub trait Controller {
    /// Executes one scan. `sp` and `pv` are in % of PV span; the return
    /// value is the CV in % of CV span after all limits.
    fn update(&mut self, sp: f64, pv: f64) -> f64;

    /// Sets the internal state for a bumpless start at steady state, as if
    /// SP and PV had been at the given values and the CV at `cv` for a long
    /// time.
    fn initialise(&mut self, sp: f64, pv: f64, cv: f64);

    /// Execution period.
    fn period(&self) -> Seconds;
}

/// Tuning of an ideal (ISA, non-interacting) PID controller in time units of
/// seconds.
///
/// ```text
/// u = Kc·( e + (1/Ti)·∫e dt + Td·de/dt )
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct IdealGains {
    /// Controller gain, % of CV span per % of PV span.
    pub kc: PercentPerPercent,
    /// Integral time. `None` means no integral action.
    pub ti: Option<Seconds>,
    /// Derivative time. Zero means no derivative action.
    pub td: Seconds,
}

impl IdealGains {
    /// A PI controller.
    pub fn pi(kc: PercentPerPercent, ti: Seconds) -> Self {
        Self {
            kc,
            ti: Some(ti),
            td: Seconds::new(0.0),
        }
    }

    /// A PID controller.
    pub fn pid(kc: PercentPerPercent, ti: Seconds, td: Seconds) -> Self {
        Self {
            kc,
            ti: Some(ti),
            td,
        }
    }

    /// Checks that Kc is finite, Ti > 0 when present and Td ≥ 0.
    pub fn validate(&self) -> Result<(), SimError> {
        let kc = self.kc.get();
        require(kc.is_finite(), "kc", kc, "must be finite")?;
        if let Some(ti) = self.ti {
            let ti = ti.get();
            require(ti.is_finite() && ti > 0.0, "ti", ti, "must be > 0")?;
        }
        let td = self.td.get();
        require(td.is_finite() && td >= 0.0, "td", td, "must be >= 0")
    }
}

/// Configuration of the reference [`IdealPid`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IdealPidConfig {
    /// Gains.
    pub gains: IdealGains,
    /// Control action.
    pub action: ControlAction,
    /// Setpoint weight on the proportional term (b). 1 = error, 0 = PV only.
    pub b: f64,
    /// Setpoint weight on the derivative term (c). 0 = derivative on PV.
    pub c: f64,
    /// Derivative filter factor N: the filter time constant is Td/N.
    pub n: f64,
    /// Output low limit.
    pub cv_lo: Percent,
    /// Output high limit.
    pub cv_hi: Percent,
}

impl IdealPidConfig {
    /// Defaults: b = 1, c = 0, N = 10, limits 0–100 %.
    pub fn new(gains: IdealGains, action: ControlAction) -> Self {
        Self {
            gains,
            action,
            b: 1.0,
            c: 0.0,
            n: 10.0,
            cv_lo: Percent::new(0.0),
            cv_hi: Percent::new(100.0),
        }
    }
}

/// Reference ideal-form PID with setpoint weighting, a filtered derivative
/// and conditional-integration anti-windup. Positional form.
///
/// ```text
/// P(k) = Kc·(b·r(k) − y(k))
/// I(k) = I(k−1) + (Kc·h/Ti)·e(k),                       e = r − y
/// D(k) = Tf/(Tf + h)·D(k−1) + Kc·Td/(Tf + h)·(ed(k) − ed(k−1)),
///        ed = c·r − y, Tf = Td/N
/// u(k) = clamp(u0 + P + I + D)
/// ```
///
/// Signs: all errors are multiplied by the action sign (+1 reverse, −1
/// direct). The integral uses forward Euler and the derivative backward
/// differences. The integral is frozen in a scan whose unclamped output
/// lies beyond a limit in the direction the error pushes it.
///
/// Reference: K. J. Åström and T. Hägglund, *Advanced PID Control*, ISA,
/// 2006, §3.4 (setpoint weighting), §3.3 (derivative filter) and §3.5
/// (windup); discretisation per K. J. Åström and B. Wittenmark,
/// *Computer-Controlled Systems*, 3rd ed., 1997, §8.6.
///
/// This controller is the yardstick for tuning rules. It is not a Logix
/// instruction; see [`crate::logix`] for those.
#[derive(Debug, Clone)]
pub struct IdealPid {
    cfg: IdealPidConfig,
    h: f64,
    integral: f64,
    d_state: f64,
    ed_prev: f64,
    bias: f64,
}

impl IdealPid {
    /// Creates the controller. Its first output equals `cv0` when SP = PV.
    pub fn new(cfg: IdealPidConfig, period: Seconds, cv0: f64) -> Result<Self, SimError> {
        cfg.gains.validate()?;
        let h = period.get();
        require(h.is_finite() && h > 0.0, "period", h, "must be > 0")?;
        require(cfg.n.is_finite() && cfg.n > 0.0, "n", cfg.n, "must be > 0")?;
        require(cfg.b.is_finite(), "b", cfg.b, "must be finite")?;
        require(cfg.c.is_finite(), "c", cfg.c, "must be finite")?;
        require(
            cfg.cv_lo.get() < cfg.cv_hi.get(),
            "cv_lo",
            cfg.cv_lo.get(),
            "must be below cv_hi",
        )?;
        let mut c = Self {
            cfg,
            h,
            integral: 0.0,
            d_state: 0.0,
            ed_prev: 0.0,
            bias: 0.0,
        };
        c.initialise(0.0, 0.0, cv0);
        Ok(c)
    }

    fn sign(&self) -> f64 {
        self.cfg.action.sign()
    }
}

impl Controller for IdealPid {
    fn update(&mut self, sp: f64, pv: f64) -> f64 {
        let s = self.sign();
        let g = self.cfg.gains;
        let kc = g.kc.get();
        let (lo, hi) = (self.cfg.cv_lo.get(), self.cfg.cv_hi.get());

        let e = s * (sp - pv);
        let p = kc * s * (self.cfg.b * sp - pv);

        let td = g.td.get();
        let ed = s * (self.cfg.c * sp - pv);
        if td > 0.0 {
            let tf = td / self.cfg.n;
            self.d_state =
                tf / (tf + self.h) * self.d_state + kc * td / (tf + self.h) * (ed - self.ed_prev);
        }
        self.ed_prev = ed;

        let candidate = match g.ti {
            Some(ti) => self.integral + kc * self.h / ti.get() * e,
            None => self.integral,
        };
        let u_try = self.bias + p + candidate + self.d_state;
        let push = kc * e;
        let blocked = (u_try > hi && push > 0.0) || (u_try < lo && push < 0.0);
        if !blocked {
            self.integral = candidate;
        }
        (self.bias + p + self.integral + self.d_state).clamp(lo, hi)
    }

    fn initialise(&mut self, sp: f64, pv: f64, cv: f64) {
        let s = self.sign();
        let kc = self.cfg.gains.kc.get();
        let p = kc * s * (self.cfg.b * sp - pv);
        self.d_state = 0.0;
        self.ed_prev = s * (self.cfg.c * sp - pv);
        if self.cfg.gains.ti.is_some() {
            // The integral absorbs the operating point.
            self.bias = 0.0;
            self.integral = cv - p;
        } else {
            self.bias = cv - p;
            self.integral = 0.0;
        }
    }

    fn period(&self) -> Seconds {
        Seconds::new(self.h)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use approx::assert_relative_eq;

    fn cfg(kc: f64, ti: f64, td: f64) -> IdealPidConfig {
        IdealPidConfig::new(
            IdealGains::pid(
                PercentPerPercent::new(kc),
                Seconds::new(ti),
                Seconds::new(td),
            ),
            ControlAction::Reverse,
        )
    }

    #[test]
    fn pi_ramp_matches_hand_calculation() {
        // Kc = 2, Ti = 10 s, h = 1 s, e = 1: u(k) = 50 + 2 + 0.2·k.
        let mut c = IdealPid::new(cfg(2.0, 10.0, 0.0), Seconds::new(1.0), 50.0).unwrap();
        for k in 1..=20 {
            let u = c.update(51.0, 50.0);
            assert_relative_eq!(u, 50.0 + 2.0 + 0.2 * k as f64, epsilon = 1e-12);
        }
    }

    #[test]
    fn filtered_derivative_of_ramp_converges_to_kc_td_rate() {
        // PV ramps down at r %/s with c = 0 and no integral: the derivative
        // term converges to Kc·Td·r.
        let mut c0 = cfg(1.5, 1.0, 4.0);
        c0.gains.ti = None;
        c0.cv_lo = Percent::new(-1e9);
        c0.cv_hi = Percent::new(1e9);
        let h = 0.1;
        let mut c = IdealPid::new(c0, Seconds::new(h), 0.0).unwrap();
        let r = 0.5;
        let mut u = 0.0;
        let mut pv = 0.0;
        for _ in 0..2000 {
            pv -= r * h;
            u = c.update(0.0, pv);
        }
        // u = Kc·(0 − pv) + D
        assert_relative_eq!(u - 1.5 * (-pv), 1.5 * 4.0 * r, max_relative = 1e-9);
    }

    #[test]
    fn direct_action_and_windup() {
        let mut d = cfg(1.0, 5.0, 0.0);
        d.action = ControlAction::Direct;
        let mut c = IdealPid::new(d, Seconds::new(1.0), 50.0).unwrap();
        assert!(c.update(50.0, 55.0) > 50.0);
        let mut c = IdealPid::new(cfg(1.0, 5.0, 0.0), Seconds::new(1.0), 50.0).unwrap();
        for _ in 0..1000 {
            assert!(c.update(200.0, 0.0) <= 100.0);
        }
        assert!(c.update(0.0, 10.0) < 100.0);
    }

    #[test]
    fn initialise_is_bumpless() {
        let mut c = IdealPid::new(cfg(3.0, 20.0, 2.0), Seconds::new(0.5), 0.0).unwrap();
        c.initialise(40.0, 40.0, 63.0);
        for _ in 0..10 {
            assert_relative_eq!(c.update(40.0, 40.0), 63.0, epsilon = 1e-12);
        }
    }

    #[test]
    fn rejects_bad_gains() {
        let bad = cfg(1.0, 0.0, 0.0);
        assert!(IdealPid::new(bad, Seconds::new(1.0), 0.0).is_err());
        let bad = cfg(1.0, 1.0, -1.0);
        assert!(IdealPid::new(bad, Seconds::new(1.0), 0.0).is_err());
    }
}
