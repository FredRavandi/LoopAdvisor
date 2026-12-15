//! Robustness of a loop: maximum sensitivity, margins and bandwidth.
//!
//! The loop transfer function is
//!
//! ```text
//! L(jω) = C(jω)·G(jω)·H(jω)·F(jω)
//! C(s)  = Kc·(1 + 1/(Ti·s) + Td·s/(1 + Td·s/N))      (ideal PID, filtered D)
//! H(s)  = (1 − e^(−s·h))/(s·h)                       (zero-order hold, period h)
//! F(s)  = 1/(τf·s + 1)                               (PV filter)
//! ```
//!
//! with G the process including dead time (sign removed: the controller
//! action is assumed to match the process gain sign). The hold is the
//! usual continuous approximation of a sampled loop, valid below the
//! Nyquist frequency (K. J. Åström and B. Wittenmark, *Computer-Controlled
//! Systems*, 3rd ed., 1997, §7.2).
//!
//! Definitions (S. Skogestad and I. Postlethwaite, *Multivariable Feedback
//! Control*, 2nd ed., Wiley, 2005, §2.4):
//! - Ms = max |S|, S = 1/(1 + L); Mt = max |T|, T = L/(1 + L);
//! - phase crossover ω180: the lowest ω with ∠L = −180°; GM = 1/|L(jω180)|;
//! - gain crossover ωc: the lowest ω where |L| falls through 1;
//!   PM = 180° + ∠L(jωc);
//! - bandwidth ωB: the lowest ω where |S| rises through 1/√2.
//!
//! Evaluation: a logarithmic grid of 400 points per decade over the
//! frequencies that matter for the model, then bisection for crossovers and
//! golden-section search for the peaks.
//!
//! Policy limits (SPEC §13.4): Ms ≤ 2.0, GM ≥ 2, PM ≥ 30°.

use crate::error::{TuningError, require};
use crate::ideal::IdealGains;
use lt_core::units::{PerSecond, Seconds};
use lt_sim::complex::Complex;
use lt_sim::process::ProcessModel;
use std::f64::consts::PI;

/// Maximum sensitivity allowed by policy.
pub const MAX_MS: f64 = 2.0;
/// Minimum gain margin allowed by policy.
pub const MIN_GM: f64 = 2.0;
/// Minimum phase margin allowed by policy, degrees.
pub const MIN_PM_DEG: f64 = 30.0;

/// The loop to analyse.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoopSpec {
    /// Process model.
    pub model: ProcessModel,
    /// Controller.
    pub gains: IdealGains,
    /// Derivative filter factor N (ignored without derivative action).
    pub n: f64,
    /// Controller update period for the hold. `None` for continuous.
    pub sample: Option<Seconds>,
    /// PV filter time constant. `None` for no filter.
    pub pv_filter: Option<Seconds>,
}

impl LoopSpec {
    /// A continuous loop with N = 10 and no PV filter.
    pub fn new(model: ProcessModel, gains: IdealGains) -> Self {
        Self {
            model,
            gains,
            n: 10.0,
            sample: None,
            pv_filter: None,
        }
    }

    fn controller(&self, w: f64) -> Complex {
        let g = self.gains;
        let kc = g.kc.get().abs();
        let jw = Complex::new(0.0, w);
        let mut c = Complex::real(1.0);
        if let Some(ti) = g.ti {
            c = c + (jw * ti.get()).recip();
        }
        let td = g.td.get();
        if td > 0.0 {
            c = c + jw * td / (Complex::real(1.0) + jw * (td / self.n));
        }
        c * kc
    }

    /// L(jω) and its unwrapped phase in radians.
    fn loop_at(&self, w: f64) -> (Complex, f64) {
        let gain = match self.model {
            ProcessModel::Fopdt { k, .. } | ProcessModel::Sopdt { k, .. } => k.get(),
            ProcessModel::Ipdt { ki, .. } | ProcessModel::IpdtLag { ki, .. } => ki.get(),
        };
        let sign = if gain < 0.0 { -1.0 } else { 1.0 };
        let g = self.model.freq_response(w) * sign;
        let c = self.controller(w);
        let mut l = c * g;
        let mut phase = self.model.phase(w) + c.arg();
        if let Some(h) = self.sample {
            let x = w * h.get();
            if x > 0.0 {
                let mag = ((x / 2.0).sin() / (x / 2.0)).abs();
                l = l * Complex::cis(-x / 2.0) * mag;
                phase -= x / 2.0;
            }
        }
        if let Some(tf) = self.pv_filter {
            let f = (Complex::real(1.0) + Complex::new(0.0, w * tf.get())).recip();
            l = l * f;
            phase += f.arg();
        }
        (l, phase)
    }
}

/// Robustness measures. Margins are `None` when the crossover does not
/// exist (infinite margin).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Robustness {
    /// Maximum sensitivity.
    pub ms: f64,
    /// Maximum complementary sensitivity.
    pub mt: f64,
    /// Gain margin (ratio).
    pub gm: Option<f64>,
    /// Phase margin, degrees.
    pub pm_deg: Option<f64>,
    /// Gain crossover frequency.
    pub wc: Option<PerSecond>,
    /// Phase crossover frequency.
    pub w180: Option<PerSecond>,
    /// Bandwidth (|S| = 1/√2).
    pub bandwidth: Option<PerSecond>,
}

impl Robustness {
    /// `true` if Ms, GM and PM meet the policy limits.
    pub fn meets_policy(&self) -> bool {
        self.ms <= MAX_MS
            && self.gm.is_none_or(|g| g >= MIN_GM)
            && self.pm_deg.is_none_or(|p| p >= MIN_PM_DEG)
    }

    /// `true` if the closed loop is stable by the Nyquist criterion for an
    /// open-loop-stable or integrating process (GM > 1 and PM > 0).
    pub fn stable(&self) -> bool {
        self.gm.is_none_or(|g| g > 1.0) && self.pm_deg.is_none_or(|p| p > 0.0)
    }
}

/// Characteristic time of the model, used to place the frequency grid.
fn time_scale(m: &ProcessModel) -> f64 {
    let s = match *m {
        ProcessModel::Fopdt { tau, theta, .. } => tau.get() + theta.get(),
        ProcessModel::Sopdt {
            tau1, tau2, theta, ..
        } => tau1.get() + tau2.get() + theta.get(),
        ProcessModel::Ipdt { theta, .. } => theta.get(),
        ProcessModel::IpdtLag { tau, theta, .. } => tau.get() + theta.get(),
    };
    if s > 0.0 { s } else { 1.0 }
}

fn bisect<F: Fn(f64) -> f64>(f: F, mut a: f64, mut b: f64) -> f64 {
    // Bisection on log ω.
    let mut fa = f(a);
    for _ in 0..80 {
        let m = (a * b).sqrt();
        let fm = f(m);
        if (fm < 0.0) == (fa < 0.0) {
            a = m;
            fa = fm;
        } else {
            b = m;
        }
    }
    (a * b).sqrt()
}

fn golden_max<F: Fn(f64) -> f64>(f: F, a: f64, b: f64) -> f64 {
    let (mut lo, mut hi) = (a.ln(), b.ln());
    let r = 0.618_033_988_749_894_9;
    let mut x1 = hi - r * (hi - lo);
    let mut x2 = lo + r * (hi - lo);
    let (mut f1, mut f2) = (f(x1.exp()), f(x2.exp()));
    for _ in 0..60 {
        if f1 < f2 {
            lo = x1;
            x1 = x2;
            f1 = f2;
            x2 = lo + r * (hi - lo);
            f2 = f(x2.exp());
        } else {
            hi = x2;
            x2 = x1;
            f2 = f1;
            x1 = hi - r * (hi - lo);
            f1 = f(x1.exp());
        }
    }
    f1.max(f2)
}

/// Analyses the loop.
pub fn analyse(spec: &LoopSpec) -> Result<Robustness, TuningError> {
    spec.model.validate()?;
    spec.gains.validate()?;
    require(
        spec.n.is_finite() && spec.n > 0.0,
        "n",
        spec.n,
        "must be > 0",
    )?;
    let ts = time_scale(&spec.model);
    let mut w_hi = 1e4 / ts;
    if let Some(h) = spec.sample {
        require(h.get() > 0.0, "sample", h.get(), "must be > 0")?;
        // Stop at the Nyquist frequency.
        w_hi = w_hi.min(PI / h.get());
    }
    let w_lo = 1e-5 / ts;
    let decades = (w_hi / w_lo).log10();
    let npts = (decades * 400.0).ceil() as usize + 1;
    let ws: Vec<f64> = (0..npts)
        .map(|i| w_lo * 10f64.powf(decades * i as f64 / (npts - 1) as f64))
        .collect();
    let evals: Vec<(Complex, f64)> = ws.iter().map(|&w| spec.loop_at(w)).collect();

    let s_mag = |w: f64| {
        let (l, _) = spec.loop_at(w);
        (Complex::real(1.0) + l).recip().abs()
    };
    let t_mag = |w: f64| {
        let (l, _) = spec.loop_at(w);
        (l / (Complex::real(1.0) + l)).abs()
    };
    let peak = |f: &dyn Fn(f64) -> f64| -> f64 {
        let vals: Vec<f64> = ws.iter().map(|&w| f(w)).collect();
        let (i, _) =
            vals.iter().enumerate().fold(
                (0, f64::NEG_INFINITY),
                |b, (i, &v)| if v > b.1 { (i, v) } else { b },
            );
        let a = ws[i.saturating_sub(1)];
        let b = ws[(i + 1).min(ws.len() - 1)];
        if a < b {
            golden_max(f, a, b).max(vals[i])
        } else {
            vals[i]
        }
    };
    let ms = peak(&s_mag);
    let mt = peak(&t_mag);

    let mut w180 = None;
    for i in 1..ws.len() {
        let (p0, p1) = (evals[i - 1].1 + PI, evals[i].1 + PI);
        if p0 > 0.0 && p1 <= 0.0 {
            w180 = Some(bisect(|w| spec.loop_at(w).1 + PI, ws[i - 1], ws[i]));
            break;
        }
    }
    let gm = w180.map(|w| 1.0 / spec.loop_at(w).0.abs());

    let mut wc = None;
    for i in 1..ws.len() {
        let (a0, a1) = (evals[i - 1].0.abs() - 1.0, evals[i].0.abs() - 1.0);
        if a0 > 0.0 && a1 <= 0.0 {
            wc = Some(bisect(|w| spec.loop_at(w).0.abs() - 1.0, ws[i - 1], ws[i]));
            break;
        }
    }
    let pm_deg = wc.map(|w| (PI + spec.loop_at(w).1).to_degrees());

    let target = std::f64::consts::FRAC_1_SQRT_2;
    let mut bandwidth = None;
    for i in 1..ws.len() {
        let (s0, s1) = (s_mag(ws[i - 1]) - target, s_mag(ws[i]) - target);
        if s0 < 0.0 && s1 >= 0.0 {
            bandwidth = Some(bisect(|w| s_mag(w) - target, ws[i - 1], ws[i]));
            break;
        }
    }

    Ok(Robustness {
        ms,
        mt,
        gm,
        pm_deg,
        wc: wc.map(PerSecond::new),
        w180: w180.map(PerSecond::new),
        bandwidth: bandwidth.map(PerSecond::new),
    })
}

/// Ultimate gain Ku (%/%) and period Pu of the process under P-only
/// control: Ku = 1/|G(jω180)|, Pu = 2π/ω180 (Ziegler and Nichols 1942).
/// `None` if the phase never reaches −180°.
pub fn ultimate(model: &ProcessModel) -> Option<(f64, Seconds)> {
    let p = IdealGains {
        kc: lt_core::units::PercentPerPercent::new(1.0),
        ti: None,
        td: Seconds::new(0.0),
    };
    let r = analyse(&LoopSpec::new(*model, p)).ok()?;
    let w = r.w180?.get();
    let ku = r.gm?;
    Some((ku, Seconds::new(2.0 * PI / w)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use approx::assert_relative_eq;
    use lt_core::units::{IntegratingGain, PercentPerPercent};

    fn fopdt(k: f64, tau: f64, theta: f64) -> ProcessModel {
        ProcessModel::Fopdt {
            k: PercentPerPercent::new(k),
            tau: Seconds::new(tau),
            theta: Seconds::new(theta),
        }
    }

    #[test]
    #[allow(clippy::approx_constant)] // 3.14 is the published table value.
    fn simc_table2_fopdt() {
        // Skogestad (2003) Table 2: Kc = 0.5·τ1/(kθ), τI = τ1 (τ1 ≤ 8θ):
        // GM 3.14, PM 61.4°, Ms 1.59, Mt 1.00, ω180·θ 1.57, ωc·θ 0.50.
        for tau in [1.0, 4.0, 8.0] {
            let g = IdealGains::pi(PercentPerPercent::new(0.5 * tau / 2.0), Seconds::new(tau));
            let r = analyse(&LoopSpec::new(fopdt(2.0, tau, 1.0), g)).unwrap();
            assert_relative_eq!(r.gm.unwrap(), 3.14, epsilon = 0.005);
            assert_relative_eq!(r.pm_deg.unwrap(), 61.4, epsilon = 0.05);
            assert_relative_eq!(r.ms, 1.59, epsilon = 0.005);
            assert_relative_eq!(r.mt, 1.00, epsilon = 0.005);
            assert_relative_eq!(r.w180.unwrap().get(), 1.57, epsilon = 0.005);
            assert_relative_eq!(r.wc.unwrap().get(), 0.50, epsilon = 0.005);
        }
    }

    #[test]
    fn simc_table2_integrating() {
        // k′e^(−θs)/s with Kc = 0.5/(k′θ), τI = 8θ: GM 2.96, PM 46.9°,
        // Ms 1.70, Mt 1.30, ω180·θ 1.49, ωc·θ 0.51.
        let m = ProcessModel::Ipdt {
            ki: IntegratingGain::new(0.1),
            theta: Seconds::new(2.0),
        };
        let g = IdealGains::pi(PercentPerPercent::new(0.5 / 0.2), Seconds::new(16.0));
        let r = analyse(&LoopSpec::new(m, g)).unwrap();
        assert_relative_eq!(r.gm.unwrap(), 2.96, epsilon = 0.005);
        assert_relative_eq!(r.pm_deg.unwrap(), 46.9, epsilon = 0.05);
        assert_relative_eq!(r.ms, 1.70, epsilon = 0.005);
        assert_relative_eq!(r.mt, 1.30, epsilon = 0.005);
        assert_relative_eq!(r.w180.unwrap().get() * 2.0, 1.49, epsilon = 0.005);
        assert_relative_eq!(r.wc.unwrap().get() * 2.0, 0.51, epsilon = 0.005);
    }

    #[test]
    fn simc_table4_e1_ms() {
        // E1: g0 = 1/((s + 1)(0.2s + 1)), SIMC PI Kc = 5.5, τI = 0.8: Ms 1.56.
        let m = ProcessModel::Sopdt {
            k: PercentPerPercent::new(1.0),
            tau1: Seconds::new(1.0),
            tau2: Seconds::new(0.2),
            tau_lead: Seconds::new(0.0),
            theta: Seconds::new(0.0),
        };
        let g = IdealGains::pi(PercentPerPercent::new(5.5), Seconds::new(0.8));
        let r = analyse(&LoopSpec::new(m, g)).unwrap();
        assert_relative_eq!(r.ms, 1.56, epsilon = 0.005);
    }

    #[test]
    fn p_control_of_integrator_with_delay() {
        // L = Kc·k·e^(−θs)/s: ω180 = π/(2θ), GM = π/(2·Kc·k·θ),
        // ωc = Kc·k, PM = 90° − Kc·k·θ (rad).
        let m = ProcessModel::Ipdt {
            ki: IntegratingGain::new(0.05),
            theta: Seconds::new(3.0),
        };
        let g = IdealGains {
            kc: PercentPerPercent::new(2.0),
            ti: None,
            td: Seconds::new(0.0),
        };
        let r = analyse(&LoopSpec::new(m, g)).unwrap();
        assert_relative_eq!(r.w180.unwrap().get(), PI / 6.0, max_relative = 1e-6);
        assert_relative_eq!(r.gm.unwrap(), PI / (2.0 * 0.1 * 3.0), max_relative = 1e-6);
        assert_relative_eq!(r.wc.unwrap().get(), 0.1, max_relative = 1e-6);
        assert_relative_eq!(
            r.pm_deg.unwrap(),
            90.0 - 0.3f64.to_degrees(),
            epsilon = 1e-4
        );
    }

    #[test]
    fn hold_and_filter_reduce_margins() {
        let g = IdealGains::pi(PercentPerPercent::new(2.5), Seconds::new(10.0));
        let base = LoopSpec::new(fopdt(1.0, 10.0, 2.0), g);
        let r0 = analyse(&base).unwrap();
        let mut sampled = base;
        sampled.sample = Some(Seconds::new(1.0));
        let r1 = analyse(&sampled).unwrap();
        // The hold adds about h/2 = 0.5 s of delay: PM drops by ≈ ωc·h/2.
        let drop = r0.wc.unwrap().get() * 0.5;
        assert_relative_eq!(
            r0.pm_deg.unwrap() - r1.pm_deg.unwrap(),
            drop.to_degrees(),
            epsilon = 1.0
        );
        let mut filtered = base;
        filtered.pv_filter = Some(Seconds::new(1.0));
        assert!(analyse(&filtered).unwrap().ms > r0.ms);
    }

    #[test]
    fn ultimate_of_fopdt() {
        // FOPDT 1/(10s + 1)·e^(−s): ω180 solves atan(10ω) + ω = π,
        // Ku = √(1 + 100ω²).
        let (ku, pu) = ultimate(&fopdt(1.0, 10.0, 1.0)).unwrap();
        let w = 2.0 * PI / pu.get();
        assert_relative_eq!((10.0 * w).atan() + w, PI, epsilon = 1e-9);
        assert_relative_eq!(ku, (1.0 + 100.0 * w * w).sqrt(), max_relative = 1e-6);
    }
}
