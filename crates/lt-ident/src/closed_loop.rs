//! Identification from closed-loop data with a known controller
//! (SPEC §11.3, the indirect method).
//!
//! The loop is simulated with the candidate process model and an emulation
//! of the controller that was running (for example [`lt_sim::logix::ppid`]
//! with the gains read from the PLC), driven by the recorded setpoint. The
//! process parameters minimise
//!
//! ```text
//! Σ (pv[n] − p̂v[n])² + Σ (cv[n] − ĉv[n])²
//! ```
//!
//! over gain, the PV operating point c, θ and the time constants (both
//! signals in % of span, equally weighted). The loop starts at steady state
//! at (cv[0], c). The direct fit of [`crate::fit::fit_model`] on (CV, PV)
//! provides the starting point; Levenberg–Marquardt does the rest, and the
//! confidence intervals follow as in [`crate::fit`].
//!
//! Reference: L. Ljung, *System Identification: Theory for the User*, 2nd
//! ed., Prentice Hall, 1999, §13.5 (indirect identification). Unlike the
//! direct method, the simulated loop does not feed measurement noise back
//! into the input, so white PV noise does not bias the estimate. Unmeasured
//! load disturbances during the record do bias it.

use crate::error::IdentError;
use crate::fit::{
    FitOptions, IdentData, IdentWarning, MAX_NRMSE, MIN_R2, ModelFit, ModelKind, fit_model,
    internal_params, range, report,
};
use crate::lm::levenberg_marquardt;
use crate::stats::quality;
use lt_core::units::{Percent, Seconds};
use lt_sim::SimError;
use lt_sim::closed_loop::simulate_with_setpoint;
use lt_sim::controller::Controller;

/// Closed-loop record at a constant period equal to the controller's.
#[derive(Debug, Clone, Copy)]
pub struct ClosedLoopData<'a> {
    /// Sample period.
    pub dt: Seconds,
    /// Setpoint, % of PV span.
    pub sp: &'a [f64],
    /// PV, % of PV span.
    pub pv: &'a [f64],
    /// CV, % of CV span.
    pub cv: &'a [f64],
}

/// Fits `kind` to closed-loop data. `make_controller` must return a fresh
/// emulation of the controller that produced the record, with the record's
/// period.
pub fn fit_closed_loop<F>(
    data: &ClosedLoopData<'_>,
    kind: ModelKind,
    make_controller: F,
    opts: &FitOptions,
) -> Result<ModelFit, IdentError>
where
    F: Fn() -> Result<Box<dyn Controller>, SimError>,
{
    let n = data.pv.len();
    if data.sp.len() != n || data.cv.len() != n {
        return Err(IdentError::InvalidData("SP, PV and CV lengths differ"));
    }
    if range(data.sp) <= 0.0 {
        return Err(IdentError::NoExcitation);
    }
    let dt = data.dt.get();
    let probe = make_controller()?;
    if (probe.period().get() - dt).abs() > 1e-9 * dt {
        return Err(IdentError::InvalidData(
            "controller period differs from the sample period",
        ));
    }
    // Starting point: the direct fit without extra terms.
    let direct_opts = FitOptions {
        initial_condition: false,
        drift: false,
        ..*opts
    };
    let direct = fit_model(
        &IdentData {
            dt: data.dt,
            u: data.cv,
            y: data.pv,
        },
        kind,
        &direct_opts,
    )?;
    let (gain0, z0) = internal_params(&direct.model, dt);
    let mut p0 = vec![gain0, direct.offset.get()];
    p0.extend(&z0);
    let nl = 2;
    let u0 = Percent::new(data.cv[0]);

    let residual = |p: &[f64]| -> Option<Vec<f64>> {
        let z = &p[nl..];
        if z[0] < 0.0 || !p.iter().all(|v| v.is_finite()) {
            return None;
        }
        let unit = kind.unit_model(z, dt);
        let model = scale_gain(&unit, p[0]);
        let mut c = make_controller().ok()?;
        let (pv, cv) =
            simulate_with_setpoint(&model, c.as_mut(), Percent::new(p[1]), u0, data.sp).ok()?;
        let mut r: Vec<f64> = data.pv.iter().zip(&pv).map(|(a, b)| a - b).collect();
        r.extend(data.cv.iter().zip(&cv).map(|(a, b)| a - b));
        Some(r)
    };
    let h: Vec<f64> = p0
        .iter()
        .enumerate()
        .map(|(i, v)| if i < nl { 1e-6 * (1.0 + v.abs()) } else { 1e-4 })
        .collect();
    let lm = levenberg_marquardt(residual, &p0, &h, 100).ok_or(IdentError::NoConvergence)?;
    let p = lm.p;
    let fitted: Vec<f64> = data.pv.iter().zip(&lm.r[..n]).map(|(y, r)| y - r).collect();
    let n_params = p.len();
    let q = quality(data.pv, &fitted, n_params);
    let dof = (2 * n).saturating_sub(n_params) as f64;
    let (model, intervals, _) = report(kind, p[0], &p[nl..], nl, dt, lm.covariance.as_ref(), dof);

    let mut warnings = Vec::new();
    if range(&fitted) < 4.0 * q.rmse {
        warnings.push(IdentWarning::InsufficientExcitation);
    }
    if data.cv.iter().any(|&v| !(0.05..=99.95).contains(&v)) {
        warnings.push(IdentWarning::CvSaturated);
    }
    if model.theta().get() < dt {
        warnings.push(IdentWarning::DeadTimeBelowSample);
    }
    if q.nrmse > MAX_NRMSE || q.r2 < MIN_R2 {
        warnings.push(IdentWarning::PoorFit);
    }
    Ok(ModelFit {
        kind,
        model,
        offset: Percent::new(p[1]),
        drift: None,
        intervals,
        quality: q,
        warnings,
        fitted,
    })
}

/// The unit-gain model with gain `g`.
fn scale_gain(unit: &lt_sim::process::ProcessModel, g: f64) -> lt_sim::process::ProcessModel {
    use lt_core::units::{IntegratingGain, PercentPerPercent};
    use lt_sim::process::ProcessModel as M;
    match *unit {
        M::Fopdt { tau, theta, .. } => M::Fopdt {
            k: PercentPerPercent::new(g),
            tau,
            theta,
        },
        M::Sopdt {
            tau1,
            tau2,
            tau_lead,
            theta,
            ..
        } => M::Sopdt {
            k: PercentPerPercent::new(g),
            tau1,
            tau2,
            tau_lead,
            theta,
        },
        M::Ipdt { theta, .. } => M::Ipdt {
            ki: IntegratingGain::new(g),
            theta,
        },
        M::IpdtLag { tau, theta, .. } => M::IpdtLag {
            ki: IntegratingGain::new(g),
            tau,
            theta,
        },
    }
}
