//! Emulation of the PlantPAx PPID instruction (data type `P_PID`).
//!
//! Source: Rockwell Automation, *Process Control Instructions*,
//! PROCES-RM215C-EN-P, September 2025, pp. 729–736. Facts are recorded in
//! `docs/VERIFY.md` as PPID-xx.
//!
//! All values inside the algorithm are in % of span (p. 730). With
//! s = +1 for reverse and −1 for direct action, Ts the scan period in
//! seconds, b = `Cfg_PSPWeight`, c = `Cfg_DSPWeight`:
//!
//! ```text
//! E(k)  = SP(k) − PV(k)          Ep(k) = b·SP(k) − PV(k)      Ec(k) = c·SP(k) − PV(k)
//! dP    = s·PGain·(Ep(k) − Ep(k−1))                                   (PPID-13)
//! dI    = s·((E(k) + E(k−1))/2)·Ts·G/60,  G = IGain or PGain/IGain     (PPID-14)
//! dD    = s·Kd·60/Ts·(ΔEc(k) − ΔEc(k−1)),  Kd = DGain or PGain·DGain   (PPID-16, assumed)
//! dD    = DCoef·s·(ΔEc(k) − ΔEc(k−1)) + DCoef/(N·PGain)·dD(k−1)        (PPID-15, smoothing)
//! CVpdf = CV(k−1) + dP + dD
//! ```
//!
//! with N = 16, DCoef = PGain·DGain·60/(Ts + DGain·60/N) (dependent) or
//! DGain·60/(Ts + DGain·60/(N·PGain)) (independent).
//!
//! Windup prevention (p. 735, image 200; PPID-18): the currently applied
//! limits are HiLimRoC = min(CVHiLim, CV(k−1) + RoCIncr·Ts) and
//! LoLimRoC = max(CVLoLim, CV(k−1) − RoCDecr·Ts), a rate limit of 0 meaning
//! unlimited. If (CVpdf > LoLimRoC and dI < 0) or (CVpdf < HiLimRoC and
//! dI > 0), CV = clamp(CVpdf + dI, LoLimRoC, HiLimRoC); otherwise the
//! integral is dropped and CV = CVpdf.
//!
//! Assumptions (status `to verify` in `docs/VERIFY.md`):
//! - The derivative term carries the action sign s, as P and I do (PPID-17).
//! - The unsmoothed derivative includes the factor 60/Ts that the manual
//!   omits (PPID-16).
//! - After windup prevention the CV is clamped to the currently applied
//!   limits (PPID-24). The diagram alone would let CVpdf pass unclamped when
//!   the integral is blocked.
//! - In the dependent form, `Cfg_IGain` = 0 disables the integral (PPID-25).
//!
//! Not emulated: Manual, Cascade, Ratio and Override modes; feedforward;
//! CV tracking; `Inp_CVPrev`; gain changes while running
//! (`Cfg_GainBumpless` is taken as 1); error squared (`Cfg_UseESquared`);
//! the position form (`Cfg_PositionBump`); deviation deadband
//! (`Cfg_DevDB`); external windup inputs; SP ramping and clamping.

use super::{VelocityGains, clamp_percent};
use crate::controller::Controller;
use crate::error::{SimError, require};
use lt_core::config::ControlAction;
use lt_core::units::{Percent, PercentPerSecond, Seconds};

/// Derivative smoothing factor fixed by the instruction (RM215 p. 733).
pub const PPID_DERIVATIVE_N: f64 = 16.0;

/// The PPID configuration members the emulator uses, in % of span.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PpidConfig {
    /// `Cfg_PGain`, `Cfg_IGain`, `Cfg_DGain` and `Cfg_Dependent`.
    pub gains: VelocityGains,
    /// `Cfg_CtrlAction` (1 = direct).
    pub action: ControlAction,
    /// `Cfg_PSPWeight` (b). Default 1.
    pub p_sp_weight: f64,
    /// `Cfg_DSPWeight` (c). Default 0, valid 0–1.5.
    pub d_sp_weight: f64,
    /// `Cfg_UseDSmoothing`.
    pub use_d_smoothing: bool,
    /// `Cfg_CVLoLim`, converted to % of CV span.
    pub cv_lo: Percent,
    /// `Cfg_CVHiLim`, converted to % of CV span.
    pub cv_hi: Percent,
    /// `Cfg_CVRoCIncrLim`, converted to % of CV span per second. 0 = none.
    pub roc_incr: PercentPerSecond,
    /// `Cfg_CVRoCDecrLim`, converted to % of CV span per second. 0 = none.
    pub roc_decr: PercentPerSecond,
}

impl PpidConfig {
    /// The instruction defaults for everything except the gains and action:
    /// b = 1, c = 0, no smoothing, limits 0–100 %, no rate limits.
    pub fn new(gains: VelocityGains, action: ControlAction) -> Self {
        Self {
            gains,
            action,
            p_sp_weight: 1.0,
            d_sp_weight: 0.0,
            use_d_smoothing: false,
            cv_lo: Percent::new(0.0),
            cv_hi: Percent::new(100.0),
            roc_incr: PercentPerSecond::new(0.0),
            roc_decr: PercentPerSecond::new(0.0),
        }
    }

    fn validate(&self) -> Result<(), SimError> {
        self.gains.validate()?;
        let b = self.p_sp_weight;
        require(b.is_finite(), "p_sp_weight", b, "must be finite")?;
        let c = self.d_sp_weight;
        require((0.0..=1.5).contains(&c), "d_sp_weight", c, "must be 0–1.5")?;
        let (lo, hi) = (self.cv_lo.get(), self.cv_hi.get());
        require(lo < hi, "cv_lo", lo, "must be below cv_hi")?;
        let (ri, rd) = (self.roc_incr.get(), self.roc_decr.get());
        require(ri.is_finite() && ri >= 0.0, "roc_incr", ri, "must be >= 0")?;
        require(rd.is_finite() && rd >= 0.0, "roc_decr", rd, "must be >= 0")
    }
}

/// The PPID emulator. See the module documentation for the equations.
#[derive(Debug, Clone)]
pub struct Ppid {
    cfg: PpidConfig,
    ts: f64,
    cv: f64,
    sp1: f64,
    pv1: f64,
    sp2: f64,
    pv2: f64,
    d_prev: f64,
}

impl Ppid {
    /// Creates the emulator with scan period `ts`, at steady state with
    /// SP = PV = 0 and CV = `cv0` (% of span).
    pub fn new(cfg: PpidConfig, ts: Seconds, cv0: f64) -> Result<Self, SimError> {
        cfg.validate()?;
        let t = ts.get();
        require(t.is_finite() && t > 0.0, "ts", t, "must be > 0")?;
        let mut p = Self {
            cfg,
            ts: t,
            cv: 0.0,
            sp1: 0.0,
            pv1: 0.0,
            sp2: 0.0,
            pv2: 0.0,
            d_prev: 0.0,
        };
        p.initialise(0.0, 0.0, cv0);
        Ok(p)
    }

    fn derivative(&self, dd_ec: f64, s: f64) -> f64 {
        let kd_min = self.cfg.gains.derivative_minutes();
        if kd_min <= 0.0 {
            return 0.0;
        }
        let ts = self.ts;
        if !self.cfg.use_d_smoothing {
            return s * kd_min * 60.0 / ts * dd_ec;
        }
        let n = PPID_DERIVATIVE_N;
        let pg = self.cfg.gains.proportional();
        if pg <= 0.0 {
            // Both DCoef forms tend to 0 as PGain → 0.
            return 0.0;
        }
        let (_, _, dg) = self.cfg.gains.raw();
        let dcoef = if self.cfg.gains.is_dependent() {
            pg * dg * 60.0 / (ts + dg * 60.0 / n)
        } else {
            dg * 60.0 / (ts + dg * 60.0 / (n * pg))
        };
        dcoef * s * dd_ec + dcoef / (n * pg) * self.d_prev
    }
}

impl Controller for Ppid {
    fn update(&mut self, sp: f64, pv: f64) -> f64 {
        let sp = clamp_percent(sp);
        let pv = clamp_percent(pv);
        let s = self.cfg.action.sign();
        let ts = self.ts;
        let (b, c) = (self.cfg.p_sp_weight, self.cfg.d_sp_weight);

        let ep = b * sp - pv;
        let ep1 = b * self.sp1 - self.pv1;
        let d_p = s * self.cfg.gains.proportional() * (ep - ep1);

        let e = sp - pv;
        let e1 = self.sp1 - self.pv1;
        let d_i = s * 0.5 * (e + e1) * ts * self.cfg.gains.integral_per_minute() / 60.0;

        // Weight c(k) applies to all three samples (RM215 p. 732).
        let ec = c * sp - pv;
        let ec1 = c * self.sp1 - self.pv1;
        let ec2 = c * self.sp2 - self.pv2;
        let dd_ec = (ec - ec1) - (ec1 - ec2);
        let d_d = self.derivative(dd_ec, s);

        let cv_pdf = self.cv + d_p + d_d;

        let incr = self.cfg.roc_incr.get();
        let decr = self.cfg.roc_decr.get();
        let hi_roc = if incr > 0.0 {
            self.cfg.cv_hi.get().min(self.cv + incr * ts)
        } else {
            self.cfg.cv_hi.get()
        };
        let lo_roc = if decr > 0.0 {
            self.cfg.cv_lo.get().max(self.cv - decr * ts)
        } else {
            self.cfg.cv_lo.get()
        };
        let integrate = (cv_pdf > lo_roc && d_i < 0.0) || (cv_pdf < hi_roc && d_i > 0.0);
        let cv = if integrate { cv_pdf + d_i } else { cv_pdf };
        let cv = cv.min(hi_roc).max(lo_roc);

        self.cv = cv;
        self.sp2 = self.sp1;
        self.pv2 = self.pv1;
        self.sp1 = sp;
        self.pv1 = pv;
        self.d_prev = d_d;
        cv
    }

    fn initialise(&mut self, sp: f64, pv: f64, cv: f64) {
        let (sp, pv) = (clamp_percent(sp), clamp_percent(pv));
        self.cv = cv.clamp(self.cfg.cv_lo.get(), self.cfg.cv_hi.get());
        self.sp1 = sp;
        self.sp2 = sp;
        self.pv1 = pv;
        self.pv2 = pv;
        self.d_prev = 0.0;
    }

    fn period(&self) -> Seconds {
        Seconds::new(self.ts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use approx::assert_relative_eq;
    use lt_core::units::{Minutes, PerMinute, PercentPerPercent};

    fn indep(p: f64, i: f64, d: f64) -> VelocityGains {
        VelocityGains::Independent {
            p_gain: PercentPerPercent::new(p),
            i_gain: PerMinute::new(i),
            d_gain: Minutes::new(d),
        }
    }

    fn dep(kc: f64, ti: f64, td: f64) -> VelocityGains {
        VelocityGains::Dependent {
            kc: PercentPerPercent::new(kc),
            ti: Minutes::new(ti),
            td: Minutes::new(td),
        }
    }

    fn ppid(g: VelocityGains, ts: f64) -> Ppid {
        let mut c = PpidConfig::new(g, ControlAction::Reverse);
        c.cv_lo = Percent::new(-1e6);
        c.cv_hi = Percent::new(1e6);
        let mut p = Ppid::new(c, Seconds::new(ts), 0.0).unwrap();
        p.initialise(50.0, 50.0, 0.0);
        p
    }

    #[test]
    fn proportional_step_is_pgain_times_error() {
        let mut p = ppid(indep(2.5, 0.0, 0.0), 1.0);
        assert_relative_eq!(p.update(54.0, 50.0), 10.0, epsilon = 1e-12);
        assert_relative_eq!(p.update(54.0, 50.0), 10.0, epsilon = 1e-12);
    }

    #[test]
    fn integral_is_trapezoidal_in_per_minute() {
        // IGain = 6 /min, E = 2 % from scan 1, Ts = 0.5 s. The first scan
        // averages E(0) = 0 and E(1) = 2.
        let mut p = ppid(indep(0.0, 6.0, 0.0), 0.5);
        let per_scan = 2.0 * 0.5 * 6.0 / 60.0;
        assert_relative_eq!(p.update(52.0, 50.0), per_scan / 2.0, epsilon = 1e-12);
        for k in 2..10 {
            let cv = p.update(52.0, 50.0);
            assert_relative_eq!(cv, per_scan * (k as f64 - 0.5), epsilon = 1e-12);
        }
    }

    #[test]
    fn dependent_equals_independent_with_converted_gains() {
        // Kc = 1.6, Ti = 2 min, Td = 0.25 min ⇔ P = 1.6, I = 0.8 /min,
        // D = 0.4 min (Ki = Kc/Ti, Kd = Kc·Td).
        for smoothing in [false, true] {
            let mut a = ppid(dep(1.6, 2.0, 0.25), 0.2);
            let mut b = ppid(indep(1.6, 0.8, 0.4), 0.2);
            a.cfg.use_d_smoothing = smoothing;
            b.cfg.use_d_smoothing = smoothing;
            for k in 0..300 {
                let pv = 50.0 + (k as f64 * 0.07).sin() * 3.0;
                let sp = if k < 100 { 50.0 } else { 55.0 };
                assert_relative_eq!(a.update(sp, pv), b.update(sp, pv), epsilon = 1e-9);
            }
        }
    }

    #[test]
    fn derivative_of_pv_ramp_gives_kc_td_rate() {
        // PV falling at r %/s, c = 0, reverse action: the derivative
        // contribution to CV per second of ramp settles at Kc·Td(s)·r, so CV
        // moves by P and D only. With P = 0 there is nothing else.
        let r = 0.3;
        for smoothing in [false, true] {
            let mut cfg = PpidConfig::new(dep(1.0, 0.0, 0.5), ControlAction::Reverse);
            cfg.use_d_smoothing = smoothing;
            cfg.cv_lo = Percent::new(-1e6);
            cfg.cv_hi = Percent::new(1e6);
            let mut p = Ppid::new(cfg, Seconds::new(0.5), 0.0).unwrap();
            p.initialise(50.0, 90.0, 0.0);
            let mut pv = 90.0;
            let mut cv = 0.0;
            let mut cv_prev = 0.0;
            for _ in 0..200 {
                pv -= r * 0.5;
                cv_prev = cv;
                cv = p.update(50.0, pv);
            }
            // CV = Kc·(−ΔPV accumulated) + D; per scan, CV rises by Kc·r·Ts
            // from P and D stays constant at Kc·Td·r.
            assert_relative_eq!(cv - cv_prev, 1.0 * r * 0.5, epsilon = 1e-9);
            let p_part = 1.0 * (90.0 - pv);
            assert_relative_eq!(cv - p_part, 1.0 * 30.0 * r, max_relative = 1e-6);
        }
    }

    #[test]
    fn direct_action_reverses_sign() {
        let mut c = PpidConfig::new(indep(1.0, 1.0, 0.0), ControlAction::Direct);
        c.cv_lo = Percent::new(-100.0);
        let mut p = Ppid::new(c, Seconds::new(1.0), 0.0).unwrap();
        p.initialise(50.0, 50.0, 0.0);
        assert!(p.update(50.0, 55.0) > 0.0);
    }

    #[test]
    fn windup_is_prevented_and_limits_hold() {
        let c = PpidConfig::new(indep(1.0, 30.0, 0.0), ControlAction::Reverse);
        let mut p = Ppid::new(c, Seconds::new(1.0), 50.0).unwrap();
        p.initialise(50.0, 50.0, 50.0);
        for _ in 0..500 {
            let cv = p.update(100.0, 0.0);
            assert!((0.0..=100.0).contains(&cv));
        }
        // Velocity form: the CV leaves the limit on the first scan that
        // reverses the error.
        assert!(p.update(0.0, 10.0) < 100.0);
    }

    #[test]
    fn rate_limit_caps_cv_moves() {
        let mut c = PpidConfig::new(indep(10.0, 0.0, 0.0), ControlAction::Reverse);
        c.roc_incr = PercentPerSecond::new(2.0);
        c.roc_decr = PercentPerSecond::new(4.0);
        let mut p = Ppid::new(c, Seconds::new(0.5), 50.0).unwrap();
        p.initialise(50.0, 50.0, 50.0);
        assert_relative_eq!(p.update(60.0, 50.0), 51.0, epsilon = 1e-12);
        assert_relative_eq!(p.update(40.0, 50.0), 49.0, epsilon = 1e-12);
    }

    #[test]
    fn pv_is_clamped_to_span() {
        let mut p = ppid(indep(1.0, 0.0, 0.0), 1.0);
        p.initialise(50.0, 100.0, 0.0);
        // PV of 130 % reads as 100 %: no change from the initial state.
        assert_relative_eq!(p.update(50.0, 130.0), 0.0, epsilon = 1e-12);
    }

    #[test]
    fn rejects_bad_config() {
        let mut c = PpidConfig::new(indep(-1.0, 0.0, 0.0), ControlAction::Reverse);
        assert!(Ppid::new(c, Seconds::new(1.0), 0.0).is_err());
        c.gains = indep(1.0, 0.0, 0.0);
        c.d_sp_weight = 2.0;
        assert!(Ppid::new(c, Seconds::new(1.0), 0.0).is_err());
    }
}
