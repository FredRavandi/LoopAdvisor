//! Linear process models with dead time, discretised exactly.
//!
//! All signals are deviations in % of span. Models (s = Laplace variable):
//!
//! | Model | Transfer function |
//! |---|---|
//! | FOPDT | K·e^(−θs) / (τs + 1) |
//! | SOPDT | K·(τa·s + 1)·e^(−θs) / ((τ1·s + 1)(τ2·s + 1)) (τa = 0: no lead) |
//! | IPDT | Ki·e^(−θs) / s |
//! | IPDT with lag | Ki·e^(−θs) / (s·(τs + 1)) |
//!
//! K is in %/%; Ki in %/s per %; times in seconds.
//!
//! **Discretisation.** Each model is written in state-space form
//! ẋ = A·x + B·v, y = C·x, where v(t) = u(t − θ). The input u is held
//! constant between samples (zero-order hold). With θ = (d + f)·Δt, d an
//! integer and 0 ≤ f < 1, the delayed input within one interval equals
//! u[n−d−1] for the first f·Δt and u[n−d] for the remaining h = (1 − f)·Δt.
//! With Φ(t) = e^(A·t) and Γ(t) = ∫₀ᵗ e^(A·s) ds · B:
//!
//! ```text
//! x[n+1] = Φ(Δt)·x[n] + (Γ(Δt) − Γ(h))·u[n−d−1] + Γ(h)·u[n−d]
//! ```
//!
//! This is exact for a ZOH input (K. J. Åström and B. Wittenmark,
//! *Computer-Controlled Systems*, 3rd ed., 1997, §2.3). Φ and Γ come from
//! the exponential of the augmented matrix [[A, B], [0, 0]] (C. Van Loan,
//! "Computing integrals involving the matrix exponential", IEEE TAC 23(3),
//! 1978).

use crate::complex::Complex;
use crate::error::{SimError, require};
use crate::linalg::Mat;
use lt_core::units::{IntegratingGain, PercentPerPercent, Seconds};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

/// A linear process model with dead time.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProcessModel {
    /// First order plus dead time.
    Fopdt {
        /// Process gain.
        k: PercentPerPercent,
        /// Time constant.
        tau: Seconds,
        /// Dead time.
        theta: Seconds,
    },
    /// Second order (overdamped) plus dead time, with optional lead.
    Sopdt {
        /// Process gain.
        k: PercentPerPercent,
        /// First time constant.
        tau1: Seconds,
        /// Second time constant.
        tau2: Seconds,
        /// Lead time constant (0 for none).
        tau_lead: Seconds,
        /// Dead time.
        theta: Seconds,
    },
    /// Integrator plus dead time.
    Ipdt {
        /// Integrating gain.
        ki: IntegratingGain,
        /// Dead time.
        theta: Seconds,
    },
    /// Integrator with first-order lag plus dead time.
    IpdtLag {
        /// Integrating gain.
        ki: IntegratingGain,
        /// Lag time constant.
        tau: Seconds,
        /// Dead time.
        theta: Seconds,
    },
}

/// State-space realisation (A, B, C) without the dead time.
#[derive(Debug, Clone)]
pub struct StateSpace {
    /// State matrix.
    pub a: Mat,
    /// Input vector.
    pub b: Vec<f64>,
    /// Output vector.
    pub c: Vec<f64>,
}

impl ProcessModel {
    /// Dead time.
    pub fn theta(&self) -> Seconds {
        match *self {
            ProcessModel::Fopdt { theta, .. }
            | ProcessModel::Sopdt { theta, .. }
            | ProcessModel::Ipdt { theta, .. }
            | ProcessModel::IpdtLag { theta, .. } => theta,
        }
    }

    /// `true` for integrating models.
    pub fn is_integrating(&self) -> bool {
        matches!(
            self,
            ProcessModel::Ipdt { .. } | ProcessModel::IpdtLag { .. }
        )
    }

    /// Checks parameter ranges.
    pub fn validate(&self) -> Result<(), SimError> {
        let pos = |name, v: f64| require(v.is_finite() && v > 0.0, name, v, "must be > 0");
        let nonneg = |name, v: f64| require(v.is_finite() && v >= 0.0, name, v, "must be >= 0");
        let finite = |name, v: f64| require(v.is_finite(), name, v, "must be finite");
        match *self {
            ProcessModel::Fopdt { k, tau, theta } => {
                finite("k", k.get())?;
                pos("tau", tau.get())?;
                nonneg("theta", theta.get())
            }
            ProcessModel::Sopdt {
                k,
                tau1,
                tau2,
                tau_lead,
                theta,
            } => {
                finite("k", k.get())?;
                pos("tau1", tau1.get())?;
                pos("tau2", tau2.get())?;
                nonneg("tau_lead", tau_lead.get())?;
                nonneg("theta", theta.get())
            }
            ProcessModel::Ipdt { ki, theta } => {
                finite("ki", ki.get())?;
                nonneg("theta", theta.get())
            }
            ProcessModel::IpdtLag { ki, tau, theta } => {
                finite("ki", ki.get())?;
                pos("tau", tau.get())?;
                nonneg("theta", theta.get())
            }
        }
    }

    /// State-space realisation of the delay-free part.
    pub fn state_space(&self) -> StateSpace {
        match *self {
            ProcessModel::Fopdt { k, tau, .. } => {
                let t = tau.get();
                StateSpace {
                    a: Mat::from_rows(&[&[-1.0 / t]]),
                    b: vec![k.get() / t],
                    c: vec![1.0],
                }
            }
            ProcessModel::Sopdt {
                k,
                tau1,
                tau2,
                tau_lead,
                ..
            } => {
                // Controllable canonical form of
                // K(τa s + 1) / (τ1 τ2 s² + (τ1 + τ2) s + 1).
                let (t1, t2, ta) = (tau1.get(), tau2.get(), tau_lead.get());
                let p = t1 * t2;
                StateSpace {
                    a: Mat::from_rows(&[&[0.0, 1.0], &[-1.0 / p, -(t1 + t2) / p]]),
                    b: vec![0.0, 1.0],
                    c: vec![k.get() / p, k.get() * ta / p],
                }
            }
            ProcessModel::Ipdt { ki, .. } => StateSpace {
                a: Mat::from_rows(&[&[0.0]]),
                b: vec![ki.get()],
                c: vec![1.0],
            },
            ProcessModel::IpdtLag { ki, tau, .. } => {
                // States: y and z = dy/dt; τ ż = −z + Ki·v.
                let t = tau.get();
                StateSpace {
                    a: Mat::from_rows(&[&[0.0, 1.0], &[0.0, -1.0 / t]]),
                    b: vec![0.0, ki.get() / t],
                    c: vec![1.0, 0.0],
                }
            }
        }
    }

    /// Frequency response G(jω), including the dead time.
    pub fn freq_response(&self, w: f64) -> Complex {
        let jw = Complex::new(0.0, w);
        let one = Complex::real(1.0);
        let lag = |t: f64| (one + jw * t).recip();
        let g = match *self {
            ProcessModel::Fopdt { k, tau, .. } => lag(tau.get()) * k.get(),
            ProcessModel::Sopdt {
                k,
                tau1,
                tau2,
                tau_lead,
                ..
            } => (one + jw * tau_lead.get()) * lag(tau1.get()) * lag(tau2.get()) * k.get(),
            ProcessModel::Ipdt { ki, .. } => jw.recip() * ki.get(),
            ProcessModel::IpdtLag { ki, tau, .. } => jw.recip() * lag(tau.get()) * ki.get(),
        };
        g * Complex::cis(-w * self.theta().get())
    }

    /// Continuous (unwrapped) phase of G(jω) in radians, including the dead
    /// time. Valid for K > 0 (or Ki > 0).
    pub fn phase(&self, w: f64) -> f64 {
        let lag = |t: f64| -(w * t).atan();
        let delay = -w * self.theta().get();
        delay
            + match *self {
                ProcessModel::Fopdt { tau, .. } => lag(tau.get()),
                ProcessModel::Sopdt {
                    tau1,
                    tau2,
                    tau_lead,
                    ..
                } => lag(tau1.get()) + lag(tau2.get()) + (w * tau_lead.get()).atan(),
                ProcessModel::Ipdt { .. } => -std::f64::consts::FRAC_PI_2,
                ProcessModel::IpdtLag { tau, .. } => -std::f64::consts::FRAC_PI_2 + lag(tau.get()),
            }
    }

    /// Steady-state gain in %/% (`None` for integrating models).
    pub fn static_gain(&self) -> Option<f64> {
        match *self {
            ProcessModel::Fopdt { k, .. } | ProcessModel::Sopdt { k, .. } => Some(k.get()),
            _ => None,
        }
    }
}

/// Φ(t) and Γ(t) = ∫₀ᵗ e^(A s) ds·B via the augmented-matrix exponential.
fn phi_gamma(ss: &StateSpace, t: f64) -> (Mat, Vec<f64>) {
    let n = ss.b.len();
    let mut m = Mat::zeros(n + 1, n + 1);
    for i in 0..n {
        for j in 0..n {
            m.set(i, j, ss.a.get(i, j) * t);
        }
        m.set(i, n, ss.b[i] * t);
    }
    let e = m.expm();
    let mut phi = Mat::zeros(n, n);
    for i in 0..n {
        for j in 0..n {
            phi.set(i, j, e.get(i, j));
        }
    }
    let gamma = (0..n).map(|i| e.get(i, n)).collect();
    (phi, gamma)
}

/// A process model simulated at a fixed sample period, in absolute units
/// (% of span) around an operating point (u0, y0).
#[derive(Debug, Clone)]
pub struct DiscreteProcess {
    phi: Mat,
    g_old: Vec<f64>,
    g_new: Vec<f64>,
    c: Vec<f64>,
    x: Vec<f64>,
    scratch: Vec<f64>,
    /// Input deviations u[n−d−1] … u[n], oldest first.
    history: VecDeque<f64>,
    y0: f64,
    u0: f64,
    dt: f64,
}

impl DiscreteProcess {
    /// Discretises `model` at period `dt`, starting at steady state with
    /// output `y0` and input `u0`.
    pub fn new(model: &ProcessModel, dt: Seconds, y0: f64, u0: f64) -> Result<Self, SimError> {
        model.validate()?;
        let dt_s = dt.get();
        require(dt_s.is_finite() && dt_s > 0.0, "dt", dt_s, "must be > 0")?;
        require(
            y0.is_finite() && u0.is_finite(),
            "y0/u0",
            y0 + u0,
            "must be finite",
        )?;
        let steps = model.theta().get() / dt_s;
        let rounded = steps.round();
        let steps = if (steps - rounded).abs() < 1e-9 {
            rounded
        } else {
            steps
        };
        let d = steps.floor() as usize;
        let f = steps - d as f64;
        let ss = model.state_space();
        let (phi, g_full) = phi_gamma(&ss, dt_s);
        let (_, g_new) = phi_gamma(&ss, (1.0 - f) * dt_s);
        let g_old = g_full.iter().zip(&g_new).map(|(a, b)| a - b).collect();
        let n = ss.b.len();
        Ok(Self {
            phi,
            g_old,
            g_new,
            c: ss.c,
            x: vec![0.0; n],
            scratch: vec![0.0; n],
            history: VecDeque::from(vec![0.0; d + 2]),
            y0,
            u0,
            dt: dt_s,
        })
    }

    /// Sample period in seconds.
    pub fn dt(&self) -> Seconds {
        Seconds::new(self.dt)
    }

    /// Number of states.
    pub fn order(&self) -> usize {
        self.x.len()
    }

    /// Sets the state deviation (for non-steady initial conditions).
    pub fn set_state(&mut self, x: &[f64]) {
        for (xi, v) in self.x.iter_mut().zip(x) {
            *xi = *v;
        }
    }

    /// Current output y[n] in % of span.
    pub fn output(&self) -> f64 {
        self.y0 + self.c.iter().zip(&self.x).map(|(c, x)| c * x).sum::<f64>()
    }

    /// Applies input u[n] (% of span) for one period and returns y[n+1].
    pub fn step(&mut self, u: f64) -> f64 {
        self.history.pop_front();
        self.history.push_back(u - self.u0);
        let u_old = self.history.front().copied().unwrap_or(0.0);
        let u_new = self.history.get(1).copied().unwrap_or(0.0);
        let n = self.x.len();
        for i in 0..n {
            let mut v = self.g_old[i] * u_old + self.g_new[i] * u_new;
            for j in 0..n {
                v += self.phi.get(i, j) * self.x[j];
            }
            self.scratch[i] = v;
        }
        std::mem::swap(&mut self.x, &mut self.scratch);
        self.output()
    }
}

/// Simulates the response y[1..=N] of `model` to the input sequence `u`
/// (deviations, % of span) from zero initial state. `out[n]` is the output
/// after applying `u[n]` for one period, i.e. y at time (n + 1)·Δt.
pub fn simulate(model: &ProcessModel, dt: Seconds, u: &[f64]) -> Result<Vec<f64>, SimError> {
    let mut p = DiscreteProcess::new(model, dt, 0.0, 0.0)?;
    Ok(u.iter().map(|&v| p.step(v)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use approx::assert_relative_eq;

    fn s(v: f64) -> Seconds {
        Seconds::new(v)
    }

    #[test]
    fn sopdt_step_matches_analytic() {
        // K = 2, τ1 = 5, τ2 = 2, θ = 1.3 (fractional), no lead:
        // y = K[1 − (τ1 e^(−t'/τ1) − τ2 e^(−t'/τ2)) / (τ1 − τ2)], t' = t − θ.
        let (k, t1, t2, th, dt) = (2.0, 5.0, 2.0, 1.3, 0.5);
        let m = ProcessModel::Sopdt {
            k: PercentPerPercent::new(k),
            tau1: s(t1),
            tau2: s(t2),
            tau_lead: s(0.0),
            theta: s(th),
        };
        let y = simulate(&m, s(dt), &[1.0; 200]).unwrap();
        for (n, yn) in y.iter().enumerate() {
            let tp = (n + 1) as f64 * dt - th;
            let want = if tp <= 0.0 {
                0.0
            } else {
                k * (1.0 - (t1 * (-tp / t1).exp() - t2 * (-tp / t2).exp()) / (t1 - t2))
            };
            assert_relative_eq!(*yn, want, epsilon = 1e-10);
        }
    }

    #[test]
    fn sopdt_with_lead_and_equal_time_constants() {
        // K(τa s + 1)/(τ s + 1)², step response:
        // y = K[1 − e^(−t/τ)(1 + t/τ − τa t/τ²)].
        let (k, t, ta, dt) = (1.5, 4.0, 2.0, 0.25);
        let m = ProcessModel::Sopdt {
            k: PercentPerPercent::new(k),
            tau1: s(t),
            tau2: s(t),
            tau_lead: s(ta),
            theta: s(0.0),
        };
        let y = simulate(&m, s(dt), &[1.0; 300]).unwrap();
        for (n, yn) in y.iter().enumerate() {
            let tt = (n + 1) as f64 * dt;
            let want = k * (1.0 - (-tt / t).exp() * (1.0 + tt / t - ta * tt / (t * t)));
            assert_relative_eq!(*yn, want, epsilon = 1e-10);
        }
    }

    #[test]
    fn ipdt_and_ipdt_lag_step_match_analytic() {
        let (ki, th, tau, dt) = (0.02, 2.5, 6.0, 0.5);
        let ip = ProcessModel::Ipdt {
            ki: IntegratingGain::new(ki),
            theta: s(th),
        };
        let il = ProcessModel::IpdtLag {
            ki: IntegratingGain::new(ki),
            tau: s(tau),
            theta: s(th),
        };
        let y1 = simulate(&ip, s(dt), &[1.0; 100]).unwrap();
        let y2 = simulate(&il, s(dt), &[1.0; 100]).unwrap();
        for n in 0..100 {
            let tp = ((n + 1) as f64 * dt - th).max(0.0);
            assert_relative_eq!(y1[n], ki * tp, epsilon = 1e-12);
            // Ki[t' − τ(1 − e^(−t'/τ))]
            let want = ki * (tp - tau * (1.0 - (-tp / tau).exp()));
            assert_relative_eq!(y2[n], want, epsilon = 1e-12);
        }
    }

    #[test]
    fn frequency_response_and_phase_agree() {
        let m = ProcessModel::Sopdt {
            k: PercentPerPercent::new(1.0),
            tau1: s(3.0),
            tau2: s(1.0),
            tau_lead: s(0.5),
            theta: s(0.2),
        };
        for w in [0.01, 0.3, 1.0, 2.0] {
            let g = m.freq_response(w);
            let wrapped = m.phase(w).sin().atan2(m.phase(w).cos());
            assert_relative_eq!(g.arg(), wrapped, epsilon = 1e-12);
        }
        assert_relative_eq!(m.freq_response(1e-9).abs(), 1.0, epsilon = 1e-6);
    }
}
