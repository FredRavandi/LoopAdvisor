//! Speed presets and the default proposal (SPEC §13.3, §13.4).
//!
//! SPEC §13.3 defaults, with θ the dead time and τ the (half-rule) time
//! constant:
//!
//! | Process | Slow | Medium | Fast |
//! |---|---|---|---|
//! | self-regulating λ | 3τ | τ | max(θ, τ/3) |
//! | integrating λ | 6θ | 3θ | 1.5θ (changed to 2.5θe) |
//!
//! Validation against Ms ≤ 2, GM ≥ 2, PM ≥ 30° (see the tests) showed that
//! the self-regulating Slow and Medium values fall below θ for
//! delay-dominant processes (τ < θ/3), where Lambda PI loses its margins:
//! on FOPDT, Lambda PI gives L = e^(−θs)/((λ + θ)s) whatever τ, so
//! GM = π(λ + θ)/(2θ) < 2 once λ < 0.27θ. This module therefore applies
//! floors of 3θ (Slow), 2θ (Medium) and θ (Fast) to the self-regulating
//! presets, which keeps them distinct and ordered for delay-dominant
//! processes and leaves lag-dominant processes unchanged (decision D-013).
//! SPEC §13.3 already forbids λ < θ without a warning.
//!
//! For integrating processes the SPEC Fast value λ = 1.5θ gives Ms 2.34
//! (continuous) and 2.78 with an update period of θ/4, so Fast is raised to
//! 2.5θe (Ms ≈ 1.75–1.9). Slow and Medium keep the SPEC multiples (D-013).
//!
//! All floors and integrating multiples use θe = θ + h/2, where h is the
//! controller update period, so a slow update period slows the presets.

use crate::error::TuningError;
use crate::ideal::IdealGains;
use crate::robust::{LoopSpec, Robustness, analyse};
use crate::rules::{Rule, tune};
use lt_core::units::Seconds;
use lt_sim::process::ProcessModel;

/// Speed preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Speed {
    /// Robust, slow.
    Slow,
    /// Default.
    Medium,
    /// Fast.
    Fast,
}

/// (τ, θ) of a self-regulating model (half rule for SOPDT), or `None` for
/// an integrating model.
fn tau_theta(m: &ProcessModel) -> Option<(f64, f64)> {
    match *m {
        ProcessModel::Fopdt { tau, theta, .. } => Some((tau.get(), theta.get())),
        ProcessModel::Sopdt {
            tau1, tau2, theta, ..
        } => {
            let (a, b) = (tau1.get().max(tau2.get()), tau1.get().min(tau2.get()));
            Some((a + b / 2.0, theta.get() + b / 2.0))
        }
        _ => None,
    }
}

/// The closed-loop time constant λ for a preset, for a controller with
/// update period `sample`. The floors and the integrating multiples use the
/// effective dead time θe = θ + h/2, which includes the delay of the hold.
pub fn lambda(model: &ProcessModel, speed: Speed, sample: Seconds) -> Seconds {
    let half_h = sample.get().max(0.0) / 2.0;
    let l = match tau_theta(model) {
        Some((tau, theta)) => {
            let te = theta + half_h;
            match speed {
                Speed::Slow => (3.0 * tau).max(3.0 * te),
                Speed::Medium => tau.max(2.0 * te),
                Speed::Fast => (tau / 3.0).max(te),
            }
        }
        None => {
            let theta = match *model {
                ProcessModel::IpdtLag { tau, theta, .. } => theta.get() + tau.get(),
                _ => model.theta().get(),
            };
            let te = theta + half_h;
            te * match speed {
                Speed::Slow => 6.0,
                Speed::Medium => 3.0,
                Speed::Fast => 2.5,
            }
        }
    };
    Seconds::new(l)
}

/// `model` with `d` seconds added to its dead time.
pub fn with_extra_delay(model: &ProcessModel, d: f64) -> ProcessModel {
    let add = |t: Seconds| Seconds::new(t.get() + d.max(0.0));
    match *model {
        ProcessModel::Fopdt { k, tau, theta } => ProcessModel::Fopdt {
            k,
            tau,
            theta: add(theta),
        },
        ProcessModel::Sopdt {
            k,
            tau1,
            tau2,
            tau_lead,
            theta,
        } => ProcessModel::Sopdt {
            k,
            tau1,
            tau2,
            tau_lead,
            theta: add(theta),
        },
        ProcessModel::Ipdt { ki, theta } => ProcessModel::Ipdt {
            ki,
            theta: add(theta),
        },
        ProcessModel::IpdtLag { ki, tau, theta } => ProcessModel::IpdtLag {
            ki,
            tau,
            theta: add(theta),
        },
    }
}

/// Why a proposal is not recommended, or what to watch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProposalWarning {
    /// λ is below the dead time.
    LambdaBelowDeadTime,
    /// Ms, GM or PM breaks the policy limits.
    RobustnessPolicy,
    /// The rule is labelled aggressive.
    Aggressive,
}

/// A tuning proposal.
#[derive(Debug, Clone, PartialEq)]
pub struct Proposal {
    /// Rule used.
    pub rule: Rule,
    /// λ or τc used, if the rule is tunable.
    pub speed: Option<Seconds>,
    /// Gains.
    pub gains: IdealGains,
    /// Robustness including the update period.
    pub robustness: Robustness,
    /// Warnings.
    pub warnings: Vec<ProposalWarning>,
}

impl Proposal {
    /// Eligible for the "recommended" badge (SPEC §13.4).
    pub fn recommended(&self) -> bool {
        self.warnings.is_empty()
    }
}

/// Evaluates `rule` with speed `l` on `model`. The update period `sample`
/// enters the rule as h/2 of extra dead time (the usual approximation of a
/// zero-order hold; Åström and Wittenmark 1997, §7.2) and the robustness
/// analysis as the exact hold.
pub fn evaluate(
    model: &ProcessModel,
    rule: Rule,
    l: Option<Seconds>,
    sample: Seconds,
) -> Result<Proposal, TuningError> {
    // The rule sees the hold as h/2 of extra dead time; the robustness
    // analysis uses the true model with the exact hold.
    let gains = tune(rule, &with_extra_delay(model, sample.get() / 2.0), l)?;
    let mut spec = LoopSpec::new(*model, gains);
    spec.sample = Some(sample);
    let robustness = analyse(&spec)?;
    let mut warnings = Vec::new();
    let info = rule.info();
    if info.tunable && l.is_some_and(|l| l.get() < model.theta().get()) {
        warnings.push(ProposalWarning::LambdaBelowDeadTime);
    }
    if !robustness.meets_policy() {
        warnings.push(ProposalWarning::RobustnessPolicy);
    }
    if info.aggressive {
        warnings.push(ProposalWarning::Aggressive);
    }
    Ok(Proposal {
        rule,
        speed: info.tunable.then_some(l).flatten(),
        gains,
        robustness,
        warnings,
    })
}

/// The default proposal: Lambda PI (self-regulating) or Lambda integrating
/// PI at the given preset. Derivative is off by default (SPEC §13.4).
pub fn propose(
    model: &ProcessModel,
    speed: Speed,
    sample: Seconds,
) -> Result<Proposal, TuningError> {
    let rule = if model.is_integrating() {
        Rule::LambdaIntegratingPi
    } else {
        Rule::LambdaPi
    };
    evaluate(model, rule, Some(lambda(model, speed, sample)), sample)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lt_core::units::{IntegratingGain, PercentPerPercent};

    #[test]
    fn self_regulating_presets_meet_policy() {
        // θ/τ from 0.01 to 20, update period θ/4 (or τ/10 without delay).
        for r in [0.01, 0.05, 0.1, 0.3, 1.0, 3.0, 10.0, 20.0] {
            let tau = 50.0;
            let theta = r * tau;
            let m = ProcessModel::Fopdt {
                k: PercentPerPercent::new(1.3),
                tau: Seconds::new(tau),
                theta: Seconds::new(theta),
            };
            let h = Seconds::new((theta / 4.0).min(tau / 10.0));
            let mut last_ms = 0.0;
            for speed in [Speed::Slow, Speed::Medium, Speed::Fast] {
                let p = propose(&m, speed, h).unwrap();
                let rb = p.robustness;
                assert!(
                    p.recommended(),
                    "θ/τ = {r}, {speed:?}: Ms {:.2} GM {:?} PM {:?}",
                    rb.ms,
                    rb.gm,
                    rb.pm_deg
                );
                // Faster presets are never more robust.
                assert!(rb.ms >= last_ms - 1e-9);
                last_ms = rb.ms;
            }
        }
    }

    #[test]
    fn integrating_presets_meet_policy() {
        for theta in [0.0, 1.0, 10.0, 100.0] {
            let m = ProcessModel::Ipdt {
                ki: IntegratingGain::new(0.02),
                theta: Seconds::new(theta),
            };
            let h = Seconds::new(if theta > 0.0 { theta / 4.0 } else { 1.0 });
            for speed in [Speed::Slow, Speed::Medium, Speed::Fast] {
                let p = propose(&m, speed, h).unwrap();
                let rb = p.robustness;
                assert!(
                    p.recommended(),
                    "θ = {theta}, {speed:?}: Ms {:.2} GM {:?} PM {:?}",
                    rb.ms,
                    rb.gm,
                    rb.pm_deg
                );
            }
        }
    }

    #[test]
    fn aggressive_rules_are_never_recommended() {
        let m = ProcessModel::Fopdt {
            k: PercentPerPercent::new(1.0),
            tau: Seconds::new(20.0),
            theta: Seconds::new(4.0),
        };
        let p = evaluate(&m, Rule::ZieglerNicholsPi, None, Seconds::new(1.0)).unwrap();
        assert!(!p.recommended());
        assert!(p.warnings.contains(&ProposalWarning::Aggressive));
        let p = evaluate(
            &m,
            Rule::LambdaPi,
            Some(Seconds::new(1.0)),
            Seconds::new(1.0),
        )
        .unwrap();
        assert!(p.warnings.contains(&ProposalWarning::LambdaBelowDeadTime));
    }
}
