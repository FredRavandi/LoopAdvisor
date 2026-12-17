//! Feedforward design from a process model and a disturbance model.
//!
//! The ideal feedforward controller cancels the disturbance at the PV:
//!
//! ```text
//! Gff(s) = −Gd(s)/Gp(s)
//! ```
//!
//! (D. E. Seborg, T. F. Edgar, D. A. Mellichamp and F. J. Doyle, *Process
//! Dynamics and Control*, 3rd ed., Wiley, 2011, the chapter on feedforward
//! and ratio control.) With first-order-plus-dead-time models
//! `Gp = Kp·e^(−θp·s)/(τp·s + 1)` and `Gd = Kd·e^(−θd·s)/(τd·s + 1)` this is
//!
//! ```text
//! Gff(s) = −(Kd/Kp) · (τp·s + 1)/(τd·s + 1) · e^(−(θd − θp)·s)
//! ```
//!
//! a static gain `Kff = −Kd/Kp` (% of CV span per % of DV span), a lead
//! `τp`, a lag `τd` and a dead time `θd − θp`. A second-order process is
//! reduced to first order by the half rule (S. Skogestad, "Simple analytic
//! rules for model reduction and PID controller tuning", J. Process Control
//! 13, 2003, §2.2): `τ = τ1 + τ2/2`, `θ = θ + τ2/2`.
//!
//! # Limits of the ideal design, and what this module does about them
//!
//! - **Dead time.** If `θd < θp` the feedforward would have to act before
//!   the disturbance is measured. The dead time is set to 0 and the deficit
//!   is reported; the disturbance is then only partly cancelled.
//! - **Noise.** The high-frequency gain of the filter is `Kff·τp/τd`. A fast
//!   disturbance path (small `τd`) makes it large and passes DV noise to the
//!   valve. The lag is raised so that `τp/τd` does not exceed
//!   [`FeedforwardOptions::max_lead_lag_ratio`] (a judgement value; no
//!   reference gives one) and the change is reported.
//! - **Model error.** A gain error of ±30 % leaves a residual disturbance.
//!   [`ff_what_if`] simulates the feedforward at several fractions of the
//!   computed gain so that the effect can be seen before anything is built.
//!
//! Only self-regulating processes (FOPDT, SOPDT without lead) and a FOPDT
//! disturbance path are supported. Integrating processes are not.
//!
//! Units: gains in % of span per % of span, times in seconds. Conversion to
//! engineering units ([`gain_to_eu`]) needs the spans of the DV and the CV.

use crate::error::{TuningError, require};
use crate::whatif::{MAX_SAMPLES, horizon};
use lt_core::span::EuSpan;
use lt_core::units::{EuPerEu, Percent, PercentPerPercent, Seconds};
use lt_sim::SimError;
use lt_sim::closed_loop::Scenario;
use lt_sim::controller::Controller;
use lt_sim::disturbance::Disturbance;
use lt_sim::feedforward::{DisturbancePath, DvRun, FeedforwardFilter, simulate_with_dv};
use lt_sim::measurement::MeasurementConfig;
use lt_sim::metrics::iae;
use lt_sim::process::ProcessModel;

/// Options of the design.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FeedforwardOptions {
    /// Largest lead/lag ratio. Judgement value, default 10.
    pub max_lead_lag_ratio: f64,
    /// Fraction of the computed gain to start with when it is built in the
    /// controller. Judgement value, default 0.7.
    pub start_fraction: f64,
}

impl Default for FeedforwardOptions {
    fn default() -> Self {
        Self {
            max_lead_lag_ratio: 10.0,
            start_fraction: 0.7,
        }
    }
}

/// Conditions the engineer must know about.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FeedforwardWarning {
    /// The process model was reduced to first order by the half rule.
    ProcessReduced,
    /// `θd < θp`: the feedforward cannot act early enough. The dead time was
    /// set to 0; the value is the deficit `θp − θd`.
    DelayDeficit(Seconds),
    /// The lag was raised from `wanted` to `used` to keep the lead/lag ratio
    /// at its limit.
    LagRaised {
        /// The disturbance time constant `τd`.
        wanted: Seconds,
        /// The lag used.
        used: Seconds,
    },
}

/// The designed feedforward.
#[derive(Debug, Clone, PartialEq)]
pub struct FeedforwardDesign {
    /// Kff, % of CV span per % of DV span.
    pub gain: PercentPerPercent,
    /// Lead time constant.
    pub lead: Seconds,
    /// Lag time constant.
    pub lag: Seconds,
    /// Dead time used (never negative).
    pub delay: Seconds,
    /// `θd − θp`, which may be negative.
    pub ideal_delay: Seconds,
    /// The gain to start with: `start_fraction × gain`.
    pub start_gain: PercentPerPercent,
    /// Warnings.
    pub warnings: Vec<FeedforwardWarning>,
}

impl FeedforwardDesign {
    /// The filter at the full computed gain.
    pub fn filter(&self) -> FeedforwardFilter {
        FeedforwardFilter {
            gain: self.gain,
            lead: self.lead,
            lag: self.lag,
            delay: self.delay,
        }
    }

    /// `true` if the lead-lag and the dead time change the result: a gain
    /// alone is not enough. A lead and a lag within 10 % of each other and
    /// no dead time act as a pure gain.
    pub fn dynamics_matter(&self) -> bool {
        let (a, b) = (self.lead.get(), self.lag.get());
        (a - b).abs() > 0.1 * a.max(b) || self.delay.get() > 0.0
    }
}

/// FOPDT parameters (K, τ, θ) with the sign of K kept; SOPDT by the half
/// rule. The flag says whether a reduction was made.
fn first_order(model: &ProcessModel) -> Result<((f64, f64, f64), bool), TuningError> {
    match *model {
        ProcessModel::Fopdt { k, tau, theta } => Ok(((k.get(), tau.get(), theta.get()), false)),
        ProcessModel::Sopdt {
            k,
            tau1,
            tau2,
            tau_lead,
            theta,
        } => {
            if tau_lead.get() != 0.0 {
                return Err(TuningError::NotApplicable {
                    rule: "feedforward",
                    reason: "SOPDT with lead is not supported",
                });
            }
            let (t1, t2) = if tau1.get() >= tau2.get() {
                (tau1.get(), tau2.get())
            } else {
                (tau2.get(), tau1.get())
            };
            Ok(((k.get(), t1 + t2 / 2.0, theta.get() + t2 / 2.0), true))
        }
        _ => Err(TuningError::NotApplicable {
            rule: "feedforward",
            reason: "integrating processes are not supported",
        }),
    }
}

/// Checks that `process` can be used for a feedforward design, so that a
/// caller can refuse an unsupported model before it fits anything.
pub fn check_process(process: &ProcessModel) -> Result<(), TuningError> {
    first_order(process).map(|_| ())
}

/// Designs the feedforward for `process` (Gp) and the disturbance path
/// `dist` (Gd, first order plus dead time).
pub fn design(
    process: &ProcessModel,
    dist: &ProcessModel,
    opts: &FeedforwardOptions,
) -> Result<FeedforwardDesign, TuningError> {
    require(
        opts.max_lead_lag_ratio.is_finite() && opts.max_lead_lag_ratio >= 1.0,
        "max_lead_lag_ratio",
        opts.max_lead_lag_ratio,
        "must be >= 1",
    )?;
    require(
        opts.start_fraction.is_finite() && opts.start_fraction > 0.0 && opts.start_fraction <= 1.0,
        "start_fraction",
        opts.start_fraction,
        "must be in (0, 1]",
    )?;
    let ((kp, taup, thp), reduced) = first_order(process)?;
    let ((kd, taud, thd), d_reduced) = first_order(dist)?;
    if d_reduced {
        return Err(TuningError::NotApplicable {
            rule: "feedforward",
            reason: "the disturbance path must be first order plus dead time",
        });
    }
    require(
        kp.is_finite() && kp.abs() > 1e-9,
        "process gain",
        kp,
        "must not be 0",
    )?;
    require(
        kd.is_finite() && taud >= 0.0 && thd >= 0.0 && taup > 0.0,
        "disturbance model",
        kd,
        "must be finite with non-negative times",
    )?;
    let mut warnings = Vec::new();
    if reduced {
        warnings.push(FeedforwardWarning::ProcessReduced);
    }
    let ideal_delay = thd - thp;
    let delay = ideal_delay.max(0.0);
    if ideal_delay < 0.0 {
        warnings.push(FeedforwardWarning::DelayDeficit(Seconds::new(-ideal_delay)));
    }
    let lead = taup;
    let min_lag = lead / opts.max_lead_lag_ratio;
    let lag = if taud >= min_lag {
        taud
    } else {
        warnings.push(FeedforwardWarning::LagRaised {
            wanted: Seconds::new(taud),
            used: Seconds::new(min_lag),
        });
        min_lag
    };
    let gain = PercentPerPercent::new(-kd / kp);
    Ok(FeedforwardDesign {
        gain,
        lead: Seconds::new(lead),
        lag: Seconds::new(lag),
        delay: Seconds::new(delay),
        ideal_delay: Seconds::new(ideal_delay),
        start_gain: PercentPerPercent::new(gain.get() * opts.start_fraction),
        warnings,
    })
}

/// The gain in engineering units: CV units per DV unit,
/// `K_EU = K_% × (CV span)/(DV span)`. The result has the shape of a process
/// gain (output EU per input EU), so [`EuPerEu`] is used for it.
pub fn gain_to_eu(k: PercentPerPercent, dv: EuSpan, cv: EuSpan) -> EuPerEu {
    EuPerEu::new(k.get() * cv.width().get() / dv.width().get())
}

/// Inverse of [`gain_to_eu`]: `K_% = K_EU × (DV span)/(CV span)`.
pub fn gain_to_percent(k: EuPerEu, dv: EuSpan, cv: EuSpan) -> PercentPerPercent {
    PercentPerPercent::new(k.get() * dv.width().get() / cv.width().get())
}

/// What to simulate: a step in the measured disturbance, with and without
/// feedforward.
#[derive(Debug, Clone, PartialEq)]
pub struct FeedforwardSpec {
    /// Controller update period (also the simulation step).
    pub sample: Seconds,
    /// Operating point: PV and SP, % of PV span.
    pub y0: Percent,
    /// Operating point: CV, % of CV span.
    pub u0: Percent,
    /// Size of the DV step, % of DV span.
    pub dv_step: Percent,
    /// Simulated time per run.
    pub duration: Seconds,
    /// Fractions of the computed gain to simulate besides "off". Default
    /// 0.7, 1.0 and 1.3: the computed gain and a ±30 % error.
    pub fractions: Vec<f64>,
}

impl FeedforwardSpec {
    /// A spec with the horizon from the two models, a 10 % DV step and the
    /// default fractions.
    pub fn for_models(
        process: &ProcessModel,
        dist: &ProcessModel,
        sample: Seconds,
        y0: Percent,
        u0: Percent,
    ) -> Self {
        let d = match *dist {
            ProcessModel::Fopdt { tau, theta, .. } => 6.0 * (tau.get() + theta.get()),
            _ => 0.0,
        };
        let h = sample.get().max(1e-6);
        let t = (horizon(process, sample).get() + d).min(MAX_SAMPLES as f64 * h);
        Self {
            sample,
            y0,
            u0,
            dv_step: Percent::new(10.0),
            duration: Seconds::new(t),
            fractions: vec![0.7, 1.0, 1.3],
        }
    }
}

/// One simulated case.
#[derive(Debug, Clone, PartialEq)]
pub struct FeedforwardCase {
    /// Fraction of the computed gain; 0 for no feedforward.
    pub fraction: f64,
    /// The run.
    pub run: DvRun,
    /// max |SP − PV| after the step, % of PV span.
    pub peak_deviation: Percent,
    /// IAE of the whole run, %·s.
    pub iae: f64,
    /// Total travel of the process input (controller output plus
    /// feedforward), % of CV span.
    pub input_travel: Percent,
}

/// The cases of a what-if run.
#[derive(Debug, Clone, PartialEq)]
pub struct FeedforwardWhatIf {
    /// Time of the DV step.
    pub t_step: Seconds,
    /// The case without feedforward, then one case per fraction.
    pub cases: Vec<FeedforwardCase>,
}

impl FeedforwardWhatIf {
    /// The case without feedforward.
    pub fn off(&self) -> Option<&FeedforwardCase> {
        self.cases.first()
    }

    /// The case nearest to `fraction`.
    pub fn at(&self, fraction: f64) -> Option<&FeedforwardCase> {
        self.cases.iter().skip(1).min_by(|a, b| {
            (a.fraction - fraction)
                .abs()
                .total_cmp(&(b.fraction - fraction).abs())
        })
    }
}

/// Simulates a DV step on the loop (`process`, `dist`, the controller from
/// `make_controller`) without feedforward and with `design` at each of the
/// fractions in `spec`.
pub fn ff_what_if<F>(
    process: &ProcessModel,
    dist: &ProcessModel,
    design: &FeedforwardDesign,
    make_controller: F,
    spec: &FeedforwardSpec,
) -> Result<FeedforwardWhatIf, TuningError>
where
    F: Fn() -> Result<Box<dyn Controller>, SimError>,
{
    let t_step = Seconds::new((spec.duration.get() * 0.02).max(spec.sample.get()));
    let scenario = Scenario {
        duration: spec.duration,
        y0: spec.y0,
        u0: spec.u0,
        sp_changes: Vec::new(),
        disturbances: Vec::new(),
        measurement: MeasurementConfig::ideal(),
    };
    let path = DisturbancePath {
        model: *dist,
        dv: vec![Disturbance::Step {
            at: t_step,
            size: spec.dv_step,
        }],
    };
    let dt = spec.sample;
    let k0 = ((t_step.get() / dt.get()).ceil() as usize).max(1);
    let base = design.filter();
    let mut fractions = vec![0.0];
    fractions.extend(&spec.fractions);
    let mut cases = Vec::with_capacity(fractions.len());
    for f in fractions {
        let mut c = make_controller()?;
        let ff = (f > 0.0).then(|| base.scaled(f));
        let run = simulate_with_dv(process, c.as_mut(), &scenario, &path, ff.as_ref())?;
        let peak = run
            .run
            .sp
            .iter()
            .zip(&run.run.pv)
            .skip(k0)
            .map(|(s, p)| (s - p).abs())
            .fold(0.0, f64::max);
        let travel: f64 = run
            .run
            .cv
            .iter()
            .zip(&run.ff)
            .map(|(c, f)| c + f)
            .collect::<Vec<_>>()
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .sum();
        cases.push(FeedforwardCase {
            fraction: f,
            peak_deviation: Percent::new(peak),
            iae: iae(dt, &run.run.sp, &run.run.pv),
            input_travel: Percent::new(travel),
            run,
        });
    }
    Ok(FeedforwardWhatIf { t_step, cases })
}

#[cfg(test)]
mod tests {
    use super::*;
    use approx::assert_relative_eq;
    use lt_core::config::ControlAction;
    use lt_core::units::{Eu, PercentPerPercent as Kp};
    use lt_sim::controller::{IdealGains, IdealPid, IdealPidConfig};

    fn fopdt(k: f64, tau: f64, theta: f64) -> ProcessModel {
        ProcessModel::Fopdt {
            k: Kp::new(k),
            tau: Seconds::new(tau),
            theta: Seconds::new(theta),
        }
    }

    fn design_of(gp: &ProcessModel, gd: &ProcessModel) -> FeedforwardDesign {
        design(gp, gd, &FeedforwardOptions::default()).unwrap()
    }

    #[test]
    fn the_ideal_feedforward_of_two_fopdt_models() {
        let d = design_of(&fopdt(1.0, 10.0, 2.0), &fopdt(0.8, 6.0, 3.0));
        assert_relative_eq!(d.gain.get(), -0.8, epsilon = 1e-12);
        assert_relative_eq!(d.lead.get(), 10.0, epsilon = 1e-12);
        assert_relative_eq!(d.lag.get(), 6.0, epsilon = 1e-12);
        assert_relative_eq!(d.delay.get(), 1.0, epsilon = 1e-12);
        assert_relative_eq!(d.start_gain.get(), -0.56, epsilon = 1e-12);
        assert!(d.warnings.is_empty());
        assert!(d.dynamics_matter());
    }

    #[test]
    fn the_sign_follows_the_signs_of_both_gains() {
        // A process with a negative gain (direct acting) and a disturbance
        // that raises the PV needs a positive feedforward.
        let d = design_of(&fopdt(-2.0, 10.0, 2.0), &fopdt(1.0, 6.0, 3.0));
        assert_relative_eq!(d.gain.get(), 0.5, epsilon = 1e-12);
        // Both negative: the same sign as a pair of positive gains.
        let d = design_of(&fopdt(-2.0, 10.0, 2.0), &fopdt(-1.0, 6.0, 3.0));
        assert_relative_eq!(d.gain.get(), -0.5, epsilon = 1e-12);
    }

    #[test]
    fn a_disturbance_that_arrives_before_the_process_can_react_is_reported() {
        let d = design_of(&fopdt(1.0, 10.0, 5.0), &fopdt(1.0, 6.0, 2.0));
        assert_eq!(d.delay.get(), 0.0);
        assert_relative_eq!(d.ideal_delay.get(), -3.0, epsilon = 1e-12);
        assert_eq!(
            d.warnings,
            vec![FeedforwardWarning::DelayDeficit(Seconds::new(3.0))]
        );
    }

    #[test]
    fn a_fast_disturbance_path_raises_the_lag() {
        let d = design_of(&fopdt(1.0, 10.0, 2.0), &fopdt(1.0, 0.5, 3.0));
        assert_relative_eq!(d.lag.get(), 1.0, epsilon = 1e-12);
        assert_eq!(
            d.warnings,
            vec![FeedforwardWarning::LagRaised {
                wanted: Seconds::new(0.5),
                used: Seconds::new(1.0)
            }]
        );
        // The limit can be changed.
        let d = design(
            &fopdt(1.0, 10.0, 2.0),
            &fopdt(1.0, 0.5, 3.0),
            &FeedforwardOptions {
                max_lead_lag_ratio: 40.0,
                ..FeedforwardOptions::default()
            },
        )
        .unwrap();
        assert_relative_eq!(d.lag.get(), 0.5, epsilon = 1e-12);
        assert!(d.warnings.is_empty());
    }

    #[test]
    fn a_second_order_process_is_reduced_by_the_half_rule() {
        // τ = 8 + 4/2 = 10, θ = 2 + 4/2 = 4, as in Skogestad (2003).
        let gp = ProcessModel::Sopdt {
            k: Kp::new(1.0),
            tau1: Seconds::new(4.0),
            tau2: Seconds::new(8.0),
            tau_lead: Seconds::new(0.0),
            theta: Seconds::new(2.0),
        };
        let d = design_of(&gp, &fopdt(0.8, 6.0, 5.0));
        assert_relative_eq!(d.lead.get(), 10.0, epsilon = 1e-12);
        assert_relative_eq!(d.ideal_delay.get(), 1.0, epsilon = 1e-12);
        assert_eq!(d.warnings, vec![FeedforwardWarning::ProcessReduced]);
    }

    #[test]
    fn unsupported_models_and_bad_options_are_refused() {
        let integrating = ProcessModel::Ipdt {
            ki: lt_core::units::IntegratingGain::new(0.1),
            theta: Seconds::new(1.0),
        };
        let o = FeedforwardOptions::default();
        assert!(matches!(
            design(&integrating, &fopdt(1.0, 5.0, 1.0), &o),
            Err(TuningError::NotApplicable { .. })
        ));
        assert!(matches!(
            design(&fopdt(1.0, 5.0, 1.0), &integrating, &o),
            Err(TuningError::NotApplicable { .. })
        ));
        assert!(design(&fopdt(0.0, 5.0, 1.0), &fopdt(1.0, 5.0, 1.0), &o).is_err());
        let bad = FeedforwardOptions {
            max_lead_lag_ratio: 0.5,
            ..o
        };
        assert!(design(&fopdt(1.0, 5.0, 1.0), &fopdt(1.0, 5.0, 1.0), &bad).is_err());
        let bad = FeedforwardOptions {
            start_fraction: 0.0,
            ..o
        };
        assert!(design(&fopdt(1.0, 5.0, 1.0), &fopdt(1.0, 5.0, 1.0), &bad).is_err());
    }

    #[test]
    fn equal_dynamics_need_only_a_gain() {
        let d = design_of(&fopdt(1.0, 10.0, 2.0), &fopdt(0.5, 10.0, 2.0));
        assert!(!d.dynamics_matter());
        assert_relative_eq!(d.gain.get(), -0.5, epsilon = 1e-12);
    }

    #[test]
    fn engineering_unit_gains_round_trip() {
        let dv = EuSpan::new(Eu::new(0.0), Eu::new(250.0)).unwrap();
        let cv = EuSpan::new(Eu::new(-10.0), Eu::new(90.0)).unwrap();
        let k = PercentPerPercent::new(-0.8);
        let eu = gain_to_eu(k, dv, cv);
        // 1 EU of DV is 0.4 % of its span; the CV must move 0.32 % of 100.
        assert_relative_eq!(eu.get(), -0.8 * 100.0 / 250.0, epsilon = 1e-12);
        assert_relative_eq!(gain_to_percent(eu, dv, cv).get(), k.get(), epsilon = 1e-9);
    }

    fn controller(dt: f64) -> impl Fn() -> Result<Box<dyn Controller>, SimError> {
        move || {
            let cfg = IdealPidConfig::new(
                IdealGains::pi(Kp::new(0.8), Seconds::new(12.0)),
                ControlAction::Reverse,
            );
            Ok(Box::new(IdealPid::new(cfg, Seconds::new(dt), 50.0)?))
        }
    }

    #[test]
    fn the_what_if_shows_the_cancellation_and_the_effect_of_a_gain_error() {
        let (gp, gd) = (fopdt(1.0, 10.0, 2.0), fopdt(0.8, 6.0, 3.0));
        let d = design_of(&gp, &gd);
        let spec = FeedforwardSpec {
            sample: Seconds::new(0.05),
            y0: Percent::new(50.0),
            u0: Percent::new(50.0),
            dv_step: Percent::new(10.0),
            duration: Seconds::new(150.0),
            fractions: vec![0.7, 1.0, 1.3],
        };
        let w = ff_what_if(&gp, &gd, &d, controller(0.05), &spec).unwrap();
        let off = w.off().unwrap();
        assert_eq!(off.fraction, 0.0);
        assert!(off.peak_deviation.get() > 2.0, "{:?}", off.peak_deviation);
        let full = w.at(1.0).unwrap();
        assert!(
            full.peak_deviation.get() < 0.02 * off.peak_deviation.get(),
            "full {:?} off {:?}",
            full.peak_deviation,
            off.peak_deviation
        );
        assert!(full.iae < 0.02 * off.iae);
        for f in [0.7, 1.3] {
            let c = w.at(f).unwrap();
            assert!(c.peak_deviation.get() < 0.6 * off.peak_deviation.get());
            assert!(c.peak_deviation.get() > full.peak_deviation.get());
        }
        // The valve moves more with feedforward than without.
        assert!(full.input_travel.get() > off.input_travel.get());
    }

    #[test]
    fn the_default_spec_has_a_horizon_that_covers_both_models() {
        let (gp, gd) = (fopdt(1.0, 10.0, 2.0), fopdt(0.8, 60.0, 30.0));
        let s = FeedforwardSpec::for_models(
            &gp,
            &gd,
            Seconds::new(0.5),
            Percent::new(50.0),
            Percent::new(50.0),
        );
        assert!(s.duration.get() >= 6.0 * 90.0);
        assert!(s.duration.get() <= MAX_SAMPLES as f64 * 0.5);
        assert_eq!(s.fractions, vec![0.7, 1.0, 1.3]);
    }
}
