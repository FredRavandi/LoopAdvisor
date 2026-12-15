//! Fitting process models to recorded CV and PV data.
//!
//! **Model.** The PV is modelled as
//!
//! ```text
//! ŷ[n] = K·x[n](q) + c [+ β·n·Δt] + Σ aᵢ·fᵢ[n](q)     (self-regulating: FOPDT, SOPDT)
//! ŷ[n] = Ki·x[n](q) + c + β·n·Δt + Σ aᵢ·fᵢ[n](q)       (integrating: IPDT, IPDT with lag)
//! ```
//!
//! where x(q) is the response of the unit-gain model with non-linear
//! parameters q (dead time θ and time constants τ) to the input deviation
//! u[n] − u[0], simulated exactly for a zero-order-hold input with
//! fractional dead time ([`lt_sim::process`]). c is the PV at the initial
//! steady state, β the drift of an integrating process whose initial input
//! is not its balance point (optional for self-regulating models, as a slow
//! unmeasured disturbance). fᵢ is the free response of state i of the
//! unit-gain model from a unit initial value (no input), normalised to a
//! peak of 1; the aᵢ absorb an initial state that is not at steady state
//! (SPEC §11.2). The integrator state of an integrating model has a constant
//! free response, which c already covers. Signals are in % of span; Δt is
//! the sample period in seconds.
//!
//! **Estimation** (least squares, minimising Σ(y − ŷ)²):
//! 1. Variable projection: for fixed q, the linear parameters (K or Ki, c,
//!    β) follow from linear least squares, so the search runs over q only
//!    (G. H. Golub and V. Pereyra, "The differentiation of pseudo-inverses
//!    and nonlinear least squares problems whose variables separate", SIAM
//!    J. Numer. Anal. 10(2), 1973).
//! 2. A coarse grid over θ ∈ [0, θ_max] and ln τ ∈ [ln(Δt/10), ln(10·T)]
//!    (T = record length; θ_max = T/3 unless given) avoids local minima.
//! 3. Nelder–Mead refines the best grid point ([`crate::nm`]).
//! 4. Levenberg–Marquardt over all parameters gives the final estimate and
//!    the covariance ([`crate::lm`]).
//!
//! **Confidence intervals** (95 %): K, Ki and θ use ±t·σ from the LM
//! covariance (θ clipped at 0); time constants are fitted as ln τ, so their
//! interval is exp(ln τ ± t·σ) (delta method on the log scale). t is the
//! Student quantile for N − p degrees of freedom. The covariance assumes
//! white residuals, so intervals are optimistic for coloured noise or
//! unmodelled disturbances.
//!
//! **Closed-loop data.** The same fit applies to data recorded in automatic
//! with the recorded CV as the input (the direct method; L. Ljung, *System
//! Identification*, 2nd ed., 1999, §13.4). It is consistent when the noise
//! is small relative to the SP or load excitation; with significant noise
//! the output-error model is biased, which the warnings cannot detect.
//!
//! Assumptions: the sample period is constant; the CV is held between
//! samples; the CV was constant at u[0] for at least θ before the record
//! starts (the initial-condition terms cover the process states, not the
//! dead-time pipeline).

use crate::error::IdentError;
use crate::lm::levenberg_marquardt;
use crate::nm::minimise;
use crate::stats::{FitQuality, Z_975, quality, t_quantile};
use crate::steady::{SteadyParams, is_steady};
use lt_core::units::{IntegratingGain, Percent, PercentPerPercent, PercentPerSecond, Seconds};
use lt_sim::linalg::Mat;
use lt_sim::process::{DiscreteProcess, ProcessModel};

/// Model structures that can be fitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModelKind {
    /// First order plus dead time.
    Fopdt,
    /// Second order (overdamped, no lead) plus dead time.
    Sopdt,
    /// Integrator plus dead time.
    Ipdt,
    /// Integrator with lag plus dead time.
    IpdtLag,
}

impl ModelKind {
    /// `true` for integrating structures.
    pub fn is_integrating(self) -> bool {
        matches!(self, ModelKind::Ipdt | ModelKind::IpdtLag)
    }

    fn n_nonlinear(self) -> usize {
        match self {
            ModelKind::Ipdt => 1,
            ModelKind::Fopdt | ModelKind::IpdtLag => 2,
            ModelKind::Sopdt => 3,
        }
    }

    /// States whose free response is a separate regressor.
    fn free_states(self) -> &'static [usize] {
        match self {
            ModelKind::Fopdt => &[0],
            ModelKind::Sopdt => &[0, 1],
            ModelKind::Ipdt => &[],
            ModelKind::IpdtLag => &[1],
        }
    }

    /// The unit-gain model for internal parameters z = [θ/Δt, ln τ, ln τ2].
    pub(crate) fn unit_model(self, z: &[f64], dt: f64) -> ProcessModel {
        let theta = Seconds::new(z[0] * dt);
        let tau = |i: usize| Seconds::new(z.get(i).copied().unwrap_or(0.0).exp());
        match self {
            ModelKind::Fopdt => ProcessModel::Fopdt {
                k: PercentPerPercent::new(1.0),
                tau: tau(1),
                theta,
            },
            ModelKind::Sopdt => ProcessModel::Sopdt {
                k: PercentPerPercent::new(1.0),
                tau1: tau(1),
                tau2: tau(2),
                tau_lead: Seconds::new(0.0),
                theta,
            },
            ModelKind::Ipdt => ProcessModel::Ipdt {
                ki: IntegratingGain::new(1.0),
                theta,
            },
            ModelKind::IpdtLag => ProcessModel::IpdtLag {
                ki: IntegratingGain::new(1.0),
                tau: tau(1),
                theta,
            },
        }
    }
}

/// Recorded data at a constant sample period.
#[derive(Debug, Clone, Copy)]
pub struct IdentData<'a> {
    /// Sample period.
    pub dt: Seconds,
    /// CV (process input), % of CV span.
    pub u: &'a [f64],
    /// PV (process output), % of PV span.
    pub y: &'a [f64],
}

/// Options for fitting.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FitOptions {
    /// Upper bound on the dead time. Default: a third of the record.
    pub max_dead_time: Option<Seconds>,
    /// BIC improvement a more complex model needs to be selected.
    pub bic_margin: f64,
    /// Grid points per non-linear parameter.
    pub grid: usize,
    /// Fit initial-condition terms (SPEC §11.2). Default true.
    pub initial_condition: bool,
    /// Fit a linear drift for self-regulating models. Integrating models
    /// always include it. Default false.
    pub drift: bool,
}

impl Default for FitOptions {
    fn default() -> Self {
        Self {
            max_dead_time: None,
            bic_margin: 10.0,
            grid: 24,
            initial_condition: true,
            drift: false,
        }
    }
}

/// A closed interval.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Interval<T> {
    /// Lower end.
    pub lo: T,
    /// Upper end.
    pub hi: T,
}

/// Confidence interval of the process gain.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GainInterval {
    /// Self-regulating gain.
    Gain(Interval<PercentPerPercent>),
    /// Integrating gain.
    Integrating(Interval<IntegratingGain>),
}

/// 95 % confidence intervals of the model parameters.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Intervals {
    /// Gain.
    pub gain: GainInterval,
    /// Dead time.
    pub theta: Interval<Seconds>,
    /// First (largest) time constant, if the model has one.
    pub tau: Option<Interval<Seconds>>,
    /// Second time constant (SOPDT).
    pub tau2: Option<Interval<Seconds>>,
}

/// Conditions that limit how far a fit can be trusted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IdentWarning {
    /// The modelled PV response is less than 4× the residual RMS.
    InsufficientExcitation,
    /// The PV was moving before the first CV change.
    NotSettledAtStart,
    /// The PV was still moving at the end of the record.
    NotSettledAtEnd,
    /// The CV reached 0 % or 100 % during the record.
    CvSaturated,
    /// The dead time is shorter than one sample and poorly resolved.
    DeadTimeBelowSample,
    /// NRMSE > 0.10 or R² < 0.8.
    PoorFit,
    /// The time constant exceeds half the record length.
    TimeConstantBeyondRecord,
    /// A parameter ended at the edge of its search range.
    ParameterAtBound,
}

/// NRMSE above which a fit is poor.
pub const MAX_NRMSE: f64 = 0.10;
/// R² below which a fit is poor.
pub const MIN_R2: f64 = 0.8;

/// The result of fitting one model structure.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelFit {
    /// Structure.
    pub kind: ModelKind,
    /// Fitted model.
    pub model: ProcessModel,
    /// PV at the initial steady state (c).
    pub offset: Percent,
    /// Drift of an integrating process at the initial CV (β).
    pub drift: Option<PercentPerSecond>,
    /// 95 % confidence intervals, if the covariance exists.
    pub intervals: Option<Intervals>,
    /// Fit statistics.
    pub quality: FitQuality,
    /// Warnings.
    pub warnings: Vec<IdentWarning>,
    /// Model output for each sample.
    pub fitted: Vec<f64>,
}

impl ModelFit {
    /// `false` if the fit must not be used for tuning recommendations
    /// (poor fit or insufficient excitation).
    pub fn recommendable(&self) -> bool {
        !self.warnings.iter().any(|w| {
            matches!(
                w,
                IdentWarning::PoorFit | IdentWarning::InsufficientExcitation
            )
        })
    }
}

/// The outcome of model selection.
#[derive(Debug, Clone, PartialEq)]
pub struct Identification {
    /// All successful fits, in the order tried.
    pub fits: Vec<ModelFit>,
    /// Index of the selected fit in `fits`.
    pub best: usize,
}

impl Identification {
    /// The selected fit.
    pub fn best_fit(&self) -> Option<&ModelFit> {
        self.fits.get(self.best)
    }
}

/// Internal problem description.
struct Problem<'a> {
    kind: ModelKind,
    drift: bool,
    free: &'static [usize],
    dt: f64,
    du: Vec<f64>,
    y: &'a [f64],
    lo: Vec<f64>,
    hi: Vec<f64>,
}

impl Problem<'_> {
    /// Unit response x[n] aligned with y[n] (x[0] = 0).
    fn response(&self, z: &[f64]) -> Option<Vec<f64>> {
        if !z.iter().all(|v| v.is_finite()) || z[0] < 0.0 {
            return None;
        }
        let model = self.kind.unit_model(z, self.dt);
        let mut p = DiscreteProcess::new(&model, Seconds::new(self.dt), 0.0, 0.0).ok()?;
        let n = self.y.len();
        let mut x = Vec::with_capacity(n);
        x.push(0.0);
        for &u in &self.du[..n - 1] {
            x.push(p.step(u));
        }
        Some(x)
    }

    /// Free response of `state` from a unit initial value, normalised to
    /// a peak magnitude of 1.
    fn free_response(&self, z: &[f64], state: usize) -> Option<Vec<f64>> {
        let model = self.kind.unit_model(z, self.dt);
        let mut p = DiscreteProcess::new(&model, Seconds::new(self.dt), 0.0, 0.0).ok()?;
        let mut x0 = vec![0.0; p.order()];
        *x0.get_mut(state)? = 1.0;
        p.set_state(&x0);
        let n = self.y.len();
        let mut f = Vec::with_capacity(n);
        f.push(p.output());
        for _ in 1..n {
            f.push(p.step(0.0));
        }
        let peak = f.iter().fold(0.0f64, |m, v| m.max(v.abs()));
        if !(peak > 0.0 && peak.is_finite()) {
            return None;
        }
        Some(f.into_iter().map(|v| v / peak).collect())
    }

    fn n_linear(&self) -> usize {
        2 + usize::from(self.drift) + self.free.len()
    }

    fn regressors(&self, z: &[f64]) -> Option<Vec<Vec<f64>>> {
        let x = self.response(z)?;
        let n = x.len();
        let mut regs = vec![x, vec![1.0; n]];
        if self.drift {
            regs.push((0..n).map(|k| k as f64 * self.dt).collect());
        }
        for &s in self.free {
            regs.push(self.free_response(z, s)?);
        }
        Some(regs)
    }

    /// Linear least squares for fixed z: returns (linear parameters, SSE).
    fn project(&self, z: &[f64]) -> Option<(Vec<f64>, f64)> {
        let regs = self.regressors(z)?;
        let m = regs.len();
        let mut g = Mat::zeros(m, m);
        let mut b = vec![0.0; m];
        for i in 0..m {
            for j in i..m {
                let s: f64 = regs[i].iter().zip(&regs[j]).map(|(a, c)| a * c).sum();
                g.set(i, j, s);
                g.set(j, i, s);
            }
            b[i] = regs[i].iter().zip(self.y).map(|(a, c)| a * c).sum();
        }
        let lin = g.solve(&b)?;
        let sse = self
            .y
            .iter()
            .enumerate()
            .map(|(k, yk)| {
                let yhat: f64 = lin.iter().zip(&regs).map(|(l, r)| l * r[k]).sum();
                (yk - yhat).powi(2)
            })
            .sum();
        Some((lin, sse))
    }

    fn clamp(&self, z: &[f64]) -> (Vec<f64>, f64) {
        let mut dist = 0.0;
        let c = z
            .iter()
            .zip(self.lo.iter().zip(&self.hi))
            .map(|(&v, (&l, &h))| {
                let cv = v.clamp(l, h);
                dist += (v - cv).powi(2);
                cv
            })
            .collect();
        (c, dist)
    }

    fn objective(&self, z: &[f64], penalty: f64) -> f64 {
        let (c, dist) = self.clamp(z);
        match self.project(&c) {
            Some((_, sse)) => sse + penalty * dist,
            None => f64::INFINITY,
        }
    }

    fn grid_points(&self, g: usize) -> Vec<Vec<f64>> {
        let lin = |lo: f64, hi: f64, n: usize| -> Vec<f64> {
            (0..n)
                .map(|i| lo + (hi - lo) * i as f64 / (n.max(2) - 1) as f64)
                .collect()
        };
        let thetas = lin(self.lo[0], self.hi[0], g);
        match self.kind {
            ModelKind::Ipdt => lin(self.lo[0], self.hi[0], 4 * g)
                .into_iter()
                .map(|t| vec![t])
                .collect(),
            ModelKind::Fopdt | ModelKind::IpdtLag => {
                let taus = lin(self.lo[1], self.hi[1], g);
                thetas
                    .iter()
                    .flat_map(|&t| taus.iter().map(move |&l| vec![t, l]))
                    .collect()
            }
            ModelKind::Sopdt => {
                let h = (g / 2).max(4);
                let thetas = lin(self.lo[0], self.hi[0], h);
                let taus = lin(self.lo[1], self.hi[1], h);
                let ratios = [0.05f64, 0.15, 0.3, 0.5, 0.75, 1.0];
                let mut pts = Vec::new();
                for &t in &thetas {
                    for &l in &taus {
                        for r in ratios {
                            pts.push(vec![t, l, (l + r.ln()).max(self.lo[2])]);
                        }
                    }
                }
                pts
            }
        }
    }
}

/// Builds the model and its confidence intervals from the internal
/// parameters: `gain` at covariance index 0, z = [θ/Δt, ln τ, …] at indices
/// `z_at`…. Returns the time constants sorted largest first, each with its
/// covariance index.
#[allow(clippy::type_complexity)]
pub(crate) fn report(
    kind: ModelKind,
    gain: f64,
    z: &[f64],
    z_at: usize,
    dt: f64,
    cov: Option<&Mat>,
    dof: f64,
) -> (ProcessModel, Option<Intervals>, Vec<(f64, usize)>) {
    let theta = z[0] * dt;
    let mut taus: Vec<(f64, usize)> = (1..z.len()).map(|i| (z[i].exp(), z_at + i)).collect();
    taus.sort_by(|a, b| b.0.total_cmp(&a.0));
    let tau_at = |i: usize| Seconds::new(taus.get(i).map_or(0.0, |t| t.0));
    let model = match kind {
        ModelKind::Fopdt => ProcessModel::Fopdt {
            k: PercentPerPercent::new(gain),
            tau: tau_at(0),
            theta: Seconds::new(theta),
        },
        ModelKind::Sopdt => ProcessModel::Sopdt {
            k: PercentPerPercent::new(gain),
            tau1: tau_at(0),
            tau2: tau_at(1),
            tau_lead: Seconds::new(0.0),
            theta: Seconds::new(theta),
        },
        ModelKind::Ipdt => ProcessModel::Ipdt {
            ki: IntegratingGain::new(gain),
            theta: Seconds::new(theta),
        },
        ModelKind::IpdtLag => ProcessModel::IpdtLag {
            ki: IntegratingGain::new(gain),
            tau: tau_at(0),
            theta: Seconds::new(theta),
        },
    };
    let intervals = cov.and_then(|cov| {
        let t = t_quantile(Z_975, dof);
        let sd = |i: usize| cov.get(i, i).max(0.0).sqrt();
        let half_gain = t * sd(0);
        if !half_gain.is_finite() {
            return None;
        }
        let gain_iv = if kind.is_integrating() {
            GainInterval::Integrating(Interval {
                lo: IntegratingGain::new(gain - half_gain),
                hi: IntegratingGain::new(gain + half_gain),
            })
        } else {
            GainInterval::Gain(Interval {
                lo: PercentPerPercent::new(gain - half_gain),
                hi: PercentPerPercent::new(gain + half_gain),
            })
        };
        let half_theta = t * sd(z_at) * dt;
        let tau_iv = |&(tau, idx): &(f64, usize)| Interval {
            lo: Seconds::new(tau * (-t * sd(idx)).exp()),
            hi: Seconds::new(tau * (t * sd(idx)).exp()),
        };
        Some(Intervals {
            gain: gain_iv,
            theta: Interval {
                lo: Seconds::new((theta - half_theta).max(0.0)),
                hi: Seconds::new(theta + half_theta),
            },
            tau: taus.first().map(tau_iv),
            tau2: taus.get(1).map(tau_iv),
        })
    });
    (model, intervals, taus)
}

/// The internal parameters (gain, z = [θ/Δt, ln τ, …]) of a model.
pub(crate) fn internal_params(model: &ProcessModel, dt: f64) -> (f64, Vec<f64>) {
    let th = model.theta().get() / dt;
    match *model {
        ProcessModel::Fopdt { k, tau, .. } => (k.get(), vec![th, tau.get().ln()]),
        ProcessModel::Sopdt { k, tau1, tau2, .. } => {
            (k.get(), vec![th, tau1.get().ln(), tau2.get().ln()])
        }
        ProcessModel::Ipdt { ki, .. } => (ki.get(), vec![th]),
        ProcessModel::IpdtLag { ki, tau, .. } => (ki.get(), vec![th, tau.get().ln()]),
    }
}

pub(crate) fn range(x: &[f64]) -> f64 {
    let (lo, hi) = x
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), &v| {
            (l.min(v), h.max(v))
        });
    hi - lo
}

/// Fits one model structure to the data.
pub fn fit_model(
    data: &IdentData<'_>,
    kind: ModelKind,
    opts: &FitOptions,
) -> Result<ModelFit, IdentError> {
    let dt = data.dt.get();
    let n = data.y.len();
    if !(dt.is_finite() && dt > 0.0) {
        return Err(IdentError::InvalidData("sample period must be > 0"));
    }
    if data.u.len() != n {
        return Err(IdentError::InvalidData("CV and PV lengths differ"));
    }
    if n < 20 {
        return Err(IdentError::InvalidData("fewer than 20 samples"));
    }
    if !data.u.iter().chain(data.y).all(|v| v.is_finite()) {
        return Err(IdentError::InvalidData("non-finite sample"));
    }
    let u0 = data.u[0];
    if range(data.u) <= 0.0 {
        return Err(IdentError::NoExcitation);
    }
    let record = n as f64 * dt;
    let theta_max = opts
        .max_dead_time
        .map_or(record / 3.0, |s| s.get().min(record / 2.0))
        / dt;
    let (tau_lo, tau_hi) = ((dt / 10.0).ln(), (10.0 * record).ln());
    let nz = kind.n_nonlinear();
    let mut lo = vec![0.0, tau_lo, tau_lo];
    let mut hi = vec![theta_max, tau_hi, tau_hi];
    lo.truncate(nz);
    hi.truncate(nz);
    let prob = Problem {
        kind,
        drift: kind.is_integrating() || opts.drift,
        free: if opts.initial_condition {
            kind.free_states()
        } else {
            &[]
        },
        dt,
        du: data.u.iter().map(|v| v - u0).collect(),
        y: data.y,
        lo,
        hi,
    };

    // Penalty scale: the total sum of squares about the mean.
    let ym = data.y.iter().sum::<f64>() / n as f64;
    let sst: f64 = data.y.iter().map(|v| (v - ym).powi(2)).sum();
    let penalty = 1e3 * (sst + 1.0);

    // 1–2. Grid search with variable projection.
    let g = opts.grid.max(4);
    let (z_grid, _) = prob
        .grid_points(g)
        .into_iter()
        .map(|z| {
            let f = prob.objective(&z, penalty);
            (z, f)
        })
        .fold((None, f64::INFINITY), |(bz, bf), (z, f)| {
            if f < bf { (Some(z), f) } else { (bz, bf) }
        });
    let z_grid = z_grid.ok_or(IdentError::NoConvergence)?;

    // 3. Nelder–Mead from the best grid point.
    let steps: Vec<f64> = prob
        .lo
        .iter()
        .zip(&prob.hi)
        .map(|(l, h)| (h - l) / g as f64)
        .collect();
    let nm = minimise(
        |z| prob.objective(z, penalty),
        &z_grid,
        &steps,
        1e-12,
        1e-5,
        400 * nz,
    );
    let (z_nm, _) = prob.clamp(&nm.x);
    let (lin_nm, _) = prob.project(&z_nm).ok_or(IdentError::NoConvergence)?;

    // 4. Levenberg–Marquardt over all parameters.
    let nl = prob.n_linear();
    let p0: Vec<f64> = lin_nm.iter().chain(&z_nm).copied().collect();
    let h: Vec<f64> = p0
        .iter()
        .enumerate()
        .map(|(i, v)| if i < nl { 1e-6 * (1.0 + v.abs()) } else { 1e-4 })
        .collect();
    let residual = |p: &[f64]| -> Option<Vec<f64>> {
        let regs = prob.regressors(&p[nl..])?;
        Some(
            data.y
                .iter()
                .enumerate()
                .map(|(k, yk)| yk - (0..nl).map(|i| p[i] * regs[i][k]).sum::<f64>())
                .collect(),
        )
    };
    let lm = levenberg_marquardt(residual, &p0, &h, 100).ok_or(IdentError::NoConvergence)?;
    let p = lm.p;
    let fitted: Vec<f64> = data.y.iter().zip(&lm.r).map(|(y, r)| y - r).collect();
    let n_params = nl + nz;
    let q = quality(data.y, &fitted, n_params);

    // Report.
    let z = &p[nl..];
    let gain = p[0];
    let theta = z[0] * dt;
    let dof = (n - n_params) as f64;
    let (model, intervals, taus) = report(kind, gain, z, nl, dt, lm.covariance.as_ref(), dof);

    // Warnings.
    let mut warnings = Vec::new();
    let dynamic: Vec<f64> = prob
        .response(z)
        .map(|x| x.iter().map(|v| v * gain).collect())
        .unwrap_or_default();
    let dyn_range = range(&dynamic);
    if dyn_range < 4.0 * q.rmse {
        warnings.push(IdentWarning::InsufficientExcitation);
    }
    let tol = 0.02 * dyn_range;
    let sp = SteadyParams::default();
    if !kind.is_integrating() {
        let first_move = data.u.iter().position(|&v| v != u0).unwrap_or(n);
        if first_move >= 10 && !is_steady(&data.y[..first_move], sp, tol) {
            warnings.push(IdentWarning::NotSettledAtStart);
        }
        let u_last = data.u[n - 1];
        let quiet = data.u.iter().rev().take_while(|&&v| v == u_last).count();
        let tail = (n / 10).max(10).min(quiet);
        if tail >= 10 && !is_steady(&data.y[n - tail..], sp, tol) {
            warnings.push(IdentWarning::NotSettledAtEnd);
        }
        if taus.first().is_some_and(|t| t.0 > record / 2.0) {
            warnings.push(IdentWarning::TimeConstantBeyondRecord);
        }
    }
    if data.u.iter().any(|&v| !(0.05..=99.95).contains(&v)) {
        warnings.push(IdentWarning::CvSaturated);
    }
    if theta < dt {
        warnings.push(IdentWarning::DeadTimeBelowSample);
    }
    if q.nrmse > MAX_NRMSE || q.r2 < MIN_R2 {
        warnings.push(IdentWarning::PoorFit);
    }
    let at_bound =
        z.iter()
            .zip(prob.lo.iter().zip(&prob.hi))
            .enumerate()
            .any(|(i, (&v, (&l, &h)))| {
                let edge = 1e-3 * (h - l);
                // θ = 0 is a legitimate answer; the other bounds are not.
                (i > 0 && v <= l + edge) || v >= h - edge
            });
    if at_bound {
        warnings.push(IdentWarning::ParameterAtBound);
    }

    Ok(ModelFit {
        kind,
        model,
        offset: Percent::new(p[1]),
        drift: prob.drift.then(|| PercentPerSecond::new(p[2])),
        intervals,
        quality: q,
        warnings,
        fitted,
    })
}

/// Fits each structure in `kinds`, in order of increasing complexity, and
/// selects one by BIC: a later structure replaces the current choice only
/// if its BIC is lower by more than `opts.bic_margin`.
pub fn identify(
    data: &IdentData<'_>,
    kinds: &[ModelKind],
    opts: &FitOptions,
) -> Result<Identification, IdentError> {
    let mut fits = Vec::new();
    let mut last_err = IdentError::InvalidData("no model structures given");
    for &k in kinds {
        match fit_model(data, k, opts) {
            Ok(f) => fits.push(f),
            Err(e) => last_err = e,
        }
    }
    if fits.is_empty() {
        return Err(last_err);
    }
    let mut best = 0;
    for i in 1..fits.len() {
        if fits[i].quality.bic < fits[best].quality.bic - opts.bic_margin {
            best = i;
        }
    }
    Ok(Identification { fits, best })
}

#[cfg(test)]
mod tests {
    use super::*;
    use approx::assert_relative_eq;
    use lt_core::rng::Rng;
    use lt_sim::process::simulate;

    fn step_input(n: usize, at: usize, size: f64) -> Vec<f64> {
        (0..n)
            .map(|k| if k >= at { 40.0 + size } else { 40.0 })
            .collect()
    }

    fn output(model: &ProcessModel, dt: f64, u: &[f64], y0: f64, sd: f64, seed: u64) -> Vec<f64> {
        let du: Vec<f64> = u.iter().map(|v| v - u[0]).collect();
        let x = simulate(model, Seconds::new(dt), &du).unwrap();
        let mut rng = Rng::seeded(seed);
        let mut y = vec![y0];
        y.extend(x[..u.len() - 1].iter().map(|v| y0 + v));
        y.iter().map(|v| v + sd * rng.normal()).collect()
    }

    #[test]
    fn fopdt_noise_free_is_exact() {
        let m = ProcessModel::Fopdt {
            k: PercentPerPercent::new(1.7),
            tau: Seconds::new(25.0),
            theta: Seconds::new(7.3),
        };
        let u = step_input(400, 20, 5.0);
        let y = output(&m, 1.0, &u, 30.0, 0.0, 0);
        let data = IdentData {
            dt: Seconds::new(1.0),
            u: &u,
            y: &y,
        };
        let f = fit_model(&data, ModelKind::Fopdt, &FitOptions::default()).unwrap();
        let ProcessModel::Fopdt { k, tau, theta } = f.model else {
            panic!("wrong kind")
        };
        assert_relative_eq!(k.get(), 1.7, max_relative = 1e-5);
        assert_relative_eq!(tau.get(), 25.0, max_relative = 1e-5);
        assert_relative_eq!(theta.get(), 7.3, epsilon = 1e-4);
        assert_relative_eq!(f.offset.get(), 30.0, epsilon = 1e-6);
        assert!(f.recommendable());
    }

    #[test]
    fn sopdt_is_selected_for_second_order_data() {
        let m = ProcessModel::Sopdt {
            k: PercentPerPercent::new(-0.8),
            tau1: Seconds::new(40.0),
            tau2: Seconds::new(15.0),
            tau_lead: Seconds::new(0.0),
            theta: Seconds::new(5.0),
        };
        let u = step_input(600, 30, 8.0);
        let y = output(&m, 1.0, &u, 60.0, 0.02, 3);
        let data = IdentData {
            dt: Seconds::new(1.0),
            u: &u,
            y: &y,
        };
        let id = identify(
            &data,
            &[ModelKind::Fopdt, ModelKind::Sopdt],
            &FitOptions::default(),
        )
        .unwrap();
        let best = id.best_fit().unwrap();
        assert_eq!(best.kind, ModelKind::Sopdt);
        let ProcessModel::Sopdt {
            k,
            tau1,
            tau2,
            theta,
            ..
        } = best.model
        else {
            panic!("wrong kind")
        };
        assert_relative_eq!(k.get(), -0.8, max_relative = 0.02);
        assert_relative_eq!(tau1.get(), 40.0, max_relative = 0.1);
        assert_relative_eq!(tau2.get(), 15.0, max_relative = 0.15);
        assert_relative_eq!(theta.get(), 5.0, epsilon = 1.0);
    }

    #[test]
    fn fopdt_is_kept_for_first_order_data() {
        let m = ProcessModel::Fopdt {
            k: PercentPerPercent::new(2.0),
            tau: Seconds::new(30.0),
            theta: Seconds::new(4.0),
        };
        let u = step_input(500, 30, 5.0);
        let y = output(&m, 1.0, &u, 20.0, 0.1, 4);
        let data = IdentData {
            dt: Seconds::new(1.0),
            u: &u,
            y: &y,
        };
        let id = identify(
            &data,
            &[ModelKind::Fopdt, ModelKind::Sopdt],
            &FitOptions::default(),
        )
        .unwrap();
        assert_eq!(id.best_fit().unwrap().kind, ModelKind::Fopdt);
    }

    #[test]
    fn intervals_shrink_with_less_noise() {
        let m = ProcessModel::Fopdt {
            k: PercentPerPercent::new(1.0),
            tau: Seconds::new(20.0),
            theta: Seconds::new(3.0),
        };
        let u = step_input(300, 20, 10.0);
        let width = |sd: f64| {
            let y = output(&m, 1.0, &u, 50.0, sd, 11);
            let data = IdentData {
                dt: Seconds::new(1.0),
                u: &u,
                y: &y,
            };
            let f = fit_model(&data, ModelKind::Fopdt, &FitOptions::default()).unwrap();
            let iv = f.intervals.unwrap();
            let GainInterval::Gain(g) = iv.gain else {
                panic!("wrong gain kind")
            };
            g.hi.get() - g.lo.get()
        };
        assert!(width(0.05) < width(0.5));
    }

    #[test]
    fn warnings_for_flat_cv_and_poor_fit() {
        let u = vec![50.0; 100];
        let y = vec![1.0; 100];
        let data = IdentData {
            dt: Seconds::new(1.0),
            u: &u,
            y: &y,
        };
        assert_eq!(
            fit_model(&data, ModelKind::Fopdt, &FitOptions::default()),
            Err(IdentError::NoExcitation)
        );
        // Pure noise with a CV step: nothing to explain.
        let u = step_input(300, 50, 5.0);
        let mut rng = Rng::seeded(5);
        let y: Vec<f64> = (0..300).map(|_| 50.0 + rng.normal()).collect();
        let data = IdentData {
            dt: Seconds::new(1.0),
            u: &u,
            y: &y,
        };
        let f = fit_model(&data, ModelKind::Fopdt, &FitOptions::default()).unwrap();
        assert!(!f.recommendable());
    }

    #[test]
    fn saturation_and_settling_warnings() {
        let m = ProcessModel::Fopdt {
            k: PercentPerPercent::new(1.0),
            tau: Seconds::new(200.0),
            theta: Seconds::new(2.0),
        };
        // Step to 100 % and a record far shorter than the settling time.
        let u: Vec<f64> = (0..150)
            .map(|k| if k >= 20 { 100.0 } else { 90.0 })
            .collect();
        let y = output(&m, 1.0, &u, 50.0, 0.0, 0);
        let data = IdentData {
            dt: Seconds::new(1.0),
            u: &u,
            y: &y,
        };
        let f = fit_model(&data, ModelKind::Fopdt, &FitOptions::default()).unwrap();
        assert!(f.warnings.contains(&IdentWarning::CvSaturated));
        assert!(f.warnings.contains(&IdentWarning::NotSettledAtEnd));
        assert!(f.warnings.contains(&IdentWarning::TimeConstantBeyondRecord));
    }

    #[test]
    fn non_steady_start_is_absorbed_by_initial_condition_terms() {
        // FOPDT that starts 8 % above its steady state and is still decaying
        // when the CV steps.
        let m = ProcessModel::Fopdt {
            k: PercentPerPercent::new(1.5),
            tau: Seconds::new(30.0),
            theta: Seconds::new(4.0),
        };
        let u = step_input(300, 15, 6.0);
        let mut p = DiscreteProcess::new(&m, Seconds::new(1.0), 50.0, 40.0).unwrap();
        p.set_state(&[8.0]);
        let mut rng = Rng::seeded(21);
        let mut y = vec![p.output()];
        for &v in &u[..u.len() - 1] {
            y.push(p.step(v));
        }
        let y: Vec<f64> = y.into_iter().map(|v| v + 0.05 * rng.normal()).collect();
        let data = IdentData {
            dt: Seconds::new(1.0),
            u: &u,
            y: &y,
        };
        let with = fit_model(&data, ModelKind::Fopdt, &FitOptions::default()).unwrap();
        let ProcessModel::Fopdt { k, tau, theta } = with.model else {
            panic!("wrong kind")
        };
        assert_relative_eq!(k.get(), 1.5, max_relative = 0.02);
        assert_relative_eq!(tau.get(), 30.0, max_relative = 0.05);
        assert_relative_eq!(theta.get(), 4.0, epsilon = 1.0);
        assert!(with.warnings.contains(&IdentWarning::NotSettledAtStart));
        let opts = FitOptions {
            initial_condition: false,
            ..FitOptions::default()
        };
        let without = fit_model(&data, ModelKind::Fopdt, &opts).unwrap();
        assert!(without.quality.sse > 10.0 * with.quality.sse);
    }

    #[test]
    fn rejects_bad_data() {
        let u = vec![1.0, 2.0];
        let y = vec![1.0];
        let data = IdentData {
            dt: Seconds::new(1.0),
            u: &u,
            y: &y,
        };
        assert!(fit_model(&data, ModelKind::Fopdt, &FitOptions::default()).is_err());
    }
}
