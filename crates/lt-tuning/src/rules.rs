//! Tuning rules.
//!
//! Every rule returns the ideal form ([`IdealGains`]) with Kc ≥ 0 in %/% and
//! times in seconds. The process gain enters as |K| (or |Ki|); the
//! controller action that matches its sign is [`required_action`]. Notation:
//! K process gain (%/%), τ time constant, θ dead time, Ki integrating gain
//! (%/s per %), λ or τc the closed-loop time constant.
//!
//! A rule written for FOPDT applied to an SOPDT model uses Skogestad's half
//! rule: τ = τ1 + τ2/2, θ = θ + τ2/2 (Skogestad 2003, §3.1). A PI rule for
//! IPDT applied to IPDT with lag treats the lag as extra dead time
//! (θ + τ), a conservative simplification. A lead (τa > 0) is not
//! supported.
//!
//! Each rule carries [`RuleInfo::reference_checked`]: `true` only when its
//! formula and a test case were checked against a source held or read for
//! this project (see `docs/VERIFY.md`, TUNE-xx).

use crate::error::{TuningError, require};
use crate::ideal::{IdealGains, SeriesGains, series_to_ideal};
use crate::robust::ultimate;
use lt_core::config::ControlAction;
use lt_core::units::{PercentPerPercent, Seconds};
use lt_sim::process::ProcessModel;

/// The available rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Rule {
    /// Lambda (IMC) PI: Kc = τ/(K·(λ + θ)), Ti = τ.
    LambdaPi,
    /// IMC PID (Rivera, Morari and Skogestad 1986):
    /// Kc = (2τ + θ)/(K·(2λ + θ)), Ti = τ + θ/2, Td = τθ/(2τ + θ).
    ImcPid,
    /// SIMC PI (Skogestad 2003): Kc = τ1/(K·(τc + θ)),
    /// Ti = min(τ1, 4(τc + θ)).
    SimcPi,
    /// SIMC PID for SOPDT (Skogestad 2003): series form with the SIMC PI
    /// settings on τ1 and Td′ = τ2, converted to ideal.
    SimcPid,
    /// AMIGO PI (Åström and Hägglund 2006).
    AmigoPi,
    /// AMIGO PID (Åström and Hägglund 2006).
    AmigoPid,
    /// Cohen–Coon PI (1953).
    CohenCoonPi,
    /// Cohen–Coon PID (1953).
    CohenCoonPid,
    /// ITAE PI for load disturbances (Lopez et al. 1967).
    ItaeLoadPi,
    /// ITAE PID for load disturbances (Lopez et al. 1967).
    ItaeLoadPid,
    /// ITAE PI for setpoint changes (Rovira et al. 1969).
    ItaeSetpointPi,
    /// ITAE PID for setpoint changes (Rovira et al. 1969).
    ItaeSetpointPid,
    /// Ziegler–Nichols reaction-curve PI (1942). Aggressive.
    ZieglerNicholsPi,
    /// Ziegler–Nichols reaction-curve PID (1942). Aggressive.
    ZieglerNicholsPid,
    /// Ziegler–Nichols ultimate-gain PI from the model's Ku, Pu. Aggressive.
    ZieglerNicholsUltimatePi,
    /// Ziegler–Nichols ultimate-gain PID from the model's Ku, Pu. Aggressive.
    ZieglerNicholsUltimatePid,
    /// Tyreus–Luyben PI (1992) from the model's Ku, Pu.
    TyreusLuybenPi,
    /// Tyreus–Luyben PID (1992) from the model's Ku, Pu.
    TyreusLuybenPid,
    /// Lambda PI for integrating processes:
    /// Kc = (2λ + θ)/(Ki·(λ + θ)²), Ti = 2λ + θ.
    LambdaIntegratingPi,
    /// SIMC PI for integrating processes: Kc = 1/(Ki·(τc + θ)),
    /// Ti = 4(τc + θ).
    SimcIntegratingPi,
}

/// Facts about a rule, shown in the "Why?" panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuleInfo {
    /// Display name.
    pub name: &'static str,
    /// Citation.
    pub reference: &'static str,
    /// The formula and a test case were checked against a source.
    pub reference_checked: bool,
    /// Labelled "aggressive" in the UI and never the default (SPEC §13.1).
    pub aggressive: bool,
    /// Uses λ or τc.
    pub tunable: bool,
    /// For integrating processes.
    pub integrating: bool,
}

const SIMC_REF: &str = "S. Skogestad, \"Simple analytic rules for model reduction and PID controller tuning\", J. Process Control 13 (2003) 291–309";
const AMIGO_REF: &str = "K. J. Åström and T. Hägglund, Advanced PID Control, ISA, 2006, §7.6";
const CC_REF: &str = "G. H. Cohen and G. A. Coon, \"Theoretical consideration of retarded control\", Trans. ASME 75 (1953) 827–834; formulas as tabulated by T. B. Co, Michigan Tech CM416 notes";
const ITAE_LOAD_REF: &str = "A. M. Lopez, J. A. Miller, C. L. Smith and P. W. Murrill, \"Tuning controllers with error-integral criteria\", Instrumentation Technology 14 (1967); constants as in Seborg et al., Process Dynamics and Control, Table 11.3";
const ITAE_SP_REF: &str = "A. A. Rovira, P. W. Murrill and C. L. Smith, \"Tuning controllers for setpoint changes\", Instruments and Control Systems 42 (1969); constants as in Seborg et al., Process Dynamics and Control, Table 11.3";
const ZN_REF: &str = "J. G. Ziegler and N. B. Nichols, \"Optimum settings for automatic controllers\", Trans. ASME 64 (1942) 759–768";
const TL_REF: &str = "B. D. Tyreus and W. L. Luyben, \"Tuning PI controllers for integrator/dead time processes\", Ind. Eng. Chem. Res. 31 (1992) 2625–2628";
const IMC_REF: &str = "D. E. Rivera, M. Morari and S. Skogestad, \"Internal model control. 4. PID controller design\", Ind. Eng. Chem. Process Des. Dev. 25 (1986) 252–265";
const LAMBDA_REF: &str = "I.-L. Chien and P. S. Fruehauf, \"Consider IMC tuning to improve controller performance\", Chem. Eng. Progress 86(10) (1990) 33–41";

impl Rule {
    /// All rules.
    pub const ALL: [Rule; 20] = [
        Rule::LambdaPi,
        Rule::ImcPid,
        Rule::SimcPi,
        Rule::SimcPid,
        Rule::AmigoPi,
        Rule::AmigoPid,
        Rule::CohenCoonPi,
        Rule::CohenCoonPid,
        Rule::ItaeLoadPi,
        Rule::ItaeLoadPid,
        Rule::ItaeSetpointPi,
        Rule::ItaeSetpointPid,
        Rule::ZieglerNicholsPi,
        Rule::ZieglerNicholsPid,
        Rule::ZieglerNicholsUltimatePi,
        Rule::ZieglerNicholsUltimatePid,
        Rule::TyreusLuybenPi,
        Rule::TyreusLuybenPid,
        Rule::LambdaIntegratingPi,
        Rule::SimcIntegratingPi,
    ];

    /// Facts about the rule.
    pub fn info(self) -> RuleInfo {
        let r = |name, reference, reference_checked, aggressive, tunable, integrating| RuleInfo {
            name,
            reference,
            reference_checked,
            aggressive,
            tunable,
            integrating,
        };
        match self {
            Rule::LambdaPi => r("Lambda PI", LAMBDA_REF, false, false, true, false),
            Rule::ImcPid => r("IMC PID", IMC_REF, false, false, true, false),
            Rule::SimcPi => r("SIMC PI", SIMC_REF, true, false, true, false),
            Rule::SimcPid => r("SIMC PID", SIMC_REF, true, false, true, false),
            Rule::AmigoPi => r("AMIGO PI", AMIGO_REF, false, false, false, false),
            Rule::AmigoPid => r("AMIGO PID", AMIGO_REF, false, false, false, false),
            Rule::CohenCoonPi => r("Cohen–Coon PI", CC_REF, true, false, false, false),
            Rule::CohenCoonPid => r("Cohen–Coon PID", CC_REF, true, false, false, false),
            Rule::ItaeLoadPi => r("ITAE load PI", ITAE_LOAD_REF, true, false, false, false),
            Rule::ItaeLoadPid => r("ITAE load PID", ITAE_LOAD_REF, true, false, false, false),
            Rule::ItaeSetpointPi => r("ITAE setpoint PI", ITAE_SP_REF, true, false, false, false),
            Rule::ItaeSetpointPid => r("ITAE setpoint PID", ITAE_SP_REF, true, false, false, false),
            Rule::ZieglerNicholsPi => r("Ziegler–Nichols PI", ZN_REF, false, true, false, false),
            Rule::ZieglerNicholsPid => r("Ziegler–Nichols PID", ZN_REF, false, true, false, false),
            Rule::ZieglerNicholsUltimatePi => r(
                "Ziegler–Nichols ultimate PI",
                ZN_REF,
                true,
                true,
                false,
                false,
            ),
            Rule::ZieglerNicholsUltimatePid => r(
                "Ziegler–Nichols ultimate PID",
                ZN_REF,
                true,
                true,
                false,
                false,
            ),
            Rule::TyreusLuybenPi => r("Tyreus–Luyben PI", TL_REF, true, true, false, false),
            Rule::TyreusLuybenPid => r("Tyreus–Luyben PID", TL_REF, true, true, false, false),
            Rule::LambdaIntegratingPi => r(
                "Lambda integrating PI",
                LAMBDA_REF,
                false,
                false,
                true,
                true,
            ),
            Rule::SimcIntegratingPi => r("SIMC integrating PI", SIMC_REF, true, false, true, true),
        }
    }
}

/// The controller action that gives negative feedback for this model:
/// reverse for a positive process gain, direct for a negative one.
pub fn required_action(model: &ProcessModel) -> ControlAction {
    let g = match *model {
        ProcessModel::Fopdt { k, .. } | ProcessModel::Sopdt { k, .. } => k.get(),
        ProcessModel::Ipdt { ki, .. } | ProcessModel::IpdtLag { ki, .. } => ki.get(),
    };
    if g < 0.0 {
        ControlAction::Direct
    } else {
        ControlAction::Reverse
    }
}

/// FOPDT parameters (|K|, τ, θ) of a self-regulating model; SOPDT by the
/// half rule.
fn fopdt_params(rule: Rule, m: &ProcessModel) -> Result<(f64, f64, f64), TuningError> {
    let name = rule.info().name;
    match *m {
        ProcessModel::Fopdt { k, tau, theta } => Ok((k.get().abs(), tau.get(), theta.get())),
        ProcessModel::Sopdt {
            k,
            tau1,
            tau2,
            tau_lead,
            theta,
        } => {
            if tau_lead.get() != 0.0 {
                return Err(TuningError::NotApplicable {
                    rule: name,
                    reason: "SOPDT with lead is not supported",
                });
            }
            let (t1, t2) = if tau1.get() >= tau2.get() {
                (tau1.get(), tau2.get())
            } else {
                (tau2.get(), tau1.get())
            };
            Ok((k.get().abs(), t1 + t2 / 2.0, theta.get() + t2 / 2.0))
        }
        _ => Err(TuningError::NotApplicable {
            rule: name,
            reason: "rule is for self-regulating processes",
        }),
    }
}

/// (|Ki|, θ) of an integrating model; the lag of IPDT-lag is added to θ.
fn ipdt_params(rule: Rule, m: &ProcessModel) -> Result<(f64, f64), TuningError> {
    match *m {
        ProcessModel::Ipdt { ki, theta } => Ok((ki.get().abs(), theta.get())),
        ProcessModel::IpdtLag { ki, tau, theta } => Ok((ki.get().abs(), theta.get() + tau.get())),
        _ => Err(TuningError::NotApplicable {
            rule: rule.info().name,
            reason: "rule is for integrating processes",
        }),
    }
}

fn pi(kc: f64, ti: f64) -> IdealGains {
    IdealGains::pi(PercentPerPercent::new(kc), Seconds::new(ti))
}

fn pid(kc: f64, ti: f64, td: f64) -> IdealGains {
    IdealGains::pid(
        PercentPerPercent::new(kc),
        Seconds::new(ti),
        Seconds::new(td),
    )
}

fn need_delay(rule: Rule, theta: f64) -> Result<(), TuningError> {
    if theta > 0.0 {
        Ok(())
    } else {
        Err(TuningError::NotApplicable {
            rule: rule.info().name,
            reason: "rule needs a dead time θ > 0",
        })
    }
}

/// Applies `rule` to `model`. `speed` is λ (Lambda, IMC) or τc (SIMC);
/// `None` gives the default λ = τc = θ (for θ = 0: τ/3, or 1 s for an
/// integrating process without delay). Ignored by rules that are not
/// tunable.
pub fn tune(
    rule: Rule,
    model: &ProcessModel,
    speed: Option<Seconds>,
) -> Result<IdealGains, TuningError> {
    model.validate()?;
    if let Some(s) = speed {
        require(
            s.get().is_finite() && s.get() > 0.0,
            "speed",
            s.get(),
            "must be > 0",
        )?;
    }
    let gains = match rule {
        Rule::LambdaPi | Rule::ImcPid | Rule::SimcPi => {
            let (k, tau, theta) = fopdt_params(rule, model)?;
            let l = speed.map_or(if theta > 0.0 { theta } else { tau / 3.0 }, |s| s.get());
            match rule {
                Rule::LambdaPi => pi(tau / (k * (l + theta)), tau),
                Rule::ImcPid => pid(
                    (2.0 * tau + theta) / (k * (2.0 * l + theta)),
                    tau + theta / 2.0,
                    tau * theta / (2.0 * tau + theta),
                ),
                _ => pi(tau / (k * (l + theta)), tau.min(4.0 * (l + theta))),
            }
        }
        Rule::SimcPid => {
            let ProcessModel::Sopdt {
                k,
                tau1,
                tau2,
                tau_lead,
                theta,
            } = *model
            else {
                return Err(TuningError::NotApplicable {
                    rule: "SIMC PID",
                    reason: "rule needs an SOPDT model",
                });
            };
            if tau_lead.get() != 0.0 {
                return Err(TuningError::NotApplicable {
                    rule: "SIMC PID",
                    reason: "SOPDT with lead is not supported",
                });
            }
            let (t1, t2) = if tau1.get() >= tau2.get() {
                (tau1.get(), tau2.get())
            } else {
                (tau2.get(), tau1.get())
            };
            let theta = theta.get();
            let tc = speed.map_or(if theta > 0.0 { theta } else { t1 / 3.0 }, |s| s.get());
            let s = simc_series(k.get().abs(), t1, t2, theta, tc);
            series_to_ideal(s)
        }
        Rule::AmigoPi | Rule::AmigoPid => {
            let (k, tau, theta) = fopdt_params(rule, model)?;
            need_delay(rule, theta)?;
            if rule == Rule::AmigoPi {
                let kc =
                    0.15 / k + (0.35 - theta * tau / (theta + tau).powi(2)) * tau / (k * theta);
                let ti = 0.35 * theta
                    + 13.0 * theta * tau * tau
                        / (tau * tau + 12.0 * theta * tau + 7.0 * theta * theta);
                pi(kc, ti)
            } else {
                pid(
                    (0.2 + 0.45 * tau / theta) / k,
                    theta * (0.4 * theta + 0.8 * tau) / (theta + 0.1 * tau),
                    0.5 * theta * tau / (0.3 * theta + tau),
                )
            }
        }
        Rule::CohenCoonPi | Rule::CohenCoonPid => {
            let (k, tau, theta) = fopdt_params(rule, model)?;
            need_delay(rule, theta)?;
            let r = theta / tau;
            if rule == Rule::CohenCoonPi {
                pi(
                    (0.9 + r / 12.0) / (k * r),
                    theta * (30.0 + 3.0 * r) / (9.0 + 20.0 * r),
                )
            } else {
                pid(
                    (4.0 / 3.0 + r / 4.0) / (k * r),
                    theta * (32.0 + 6.0 * r) / (13.0 + 8.0 * r),
                    theta * 4.0 / (11.0 + 2.0 * r),
                )
            }
        }
        Rule::ItaeLoadPi | Rule::ItaeLoadPid | Rule::ItaeSetpointPi | Rule::ItaeSetpointPid => {
            let (k, tau, theta) = fopdt_params(rule, model)?;
            need_delay(rule, theta)?;
            itae(rule, k, tau, theta)
        }
        Rule::ZieglerNicholsPi | Rule::ZieglerNicholsPid => {
            let (k, tau, theta) = fopdt_params(rule, model)?;
            need_delay(rule, theta)?;
            if rule == Rule::ZieglerNicholsPi {
                pi(0.9 * tau / (k * theta), theta / 0.3)
            } else {
                pid(1.2 * tau / (k * theta), 2.0 * theta, 0.5 * theta)
            }
        }
        Rule::ZieglerNicholsUltimatePi
        | Rule::ZieglerNicholsUltimatePid
        | Rule::TyreusLuybenPi
        | Rule::TyreusLuybenPid => {
            let (ku, pu) = ultimate(model).ok_or(TuningError::NotApplicable {
                rule: rule.info().name,
                reason: "the model has no phase crossover (no ultimate gain)",
            })?;
            let pu = pu.get();
            match rule {
                Rule::ZieglerNicholsUltimatePi => pi(0.45 * ku, pu / 1.2),
                Rule::ZieglerNicholsUltimatePid => pid(0.6 * ku, pu / 2.0, pu / 8.0),
                Rule::TyreusLuybenPi => pi(ku / 3.2, 2.2 * pu),
                _ => pid(ku / 2.2, 2.2 * pu, pu / 6.3),
            }
        }
        Rule::LambdaIntegratingPi | Rule::SimcIntegratingPi => {
            let (ki, theta) = ipdt_params(rule, model)?;
            let l = speed.map_or(if theta > 0.0 { theta } else { 1.0 }, |s| s.get());
            if rule == Rule::LambdaIntegratingPi {
                pi(
                    (2.0 * l + theta) / (ki * (l + theta).powi(2)),
                    2.0 * l + theta,
                )
            } else {
                pi(1.0 / (ki * (l + theta)), 4.0 * (l + theta))
            }
        }
    };
    gains.validate()?;
    Ok(gains)
}

/// SIMC series PID settings for K·e^(−θs)/((τ1 s + 1)(τ2 s + 1)):
/// Kc′ = τ1/(K(τc + θ)), Ti′ = min(τ1, 4(τc + θ)), Td′ = τ2
/// (Skogestad 2003, eq. 23 and Table 1).
pub fn simc_series(k: f64, tau1: f64, tau2: f64, theta: f64, tc: f64) -> SeriesGains {
    SeriesGains {
        kc: PercentPerPercent::new(tau1 / (k * (tc + theta))),
        ti: Seconds::new(tau1.min(4.0 * (tc + theta))),
        td: Seconds::new(tau2),
    }
}

/// ITAE correlations (Seborg et al., Table 11.3, after Smith and Corripio):
/// K·Kc = A(θ/τ)^B; load: τ/Ti = A(θ/τ)^B; setpoint: τ/Ti = A + B(θ/τ);
/// Td/τ = A(θ/τ)^B.
fn itae(rule: Rule, k: f64, tau: f64, theta: f64) -> IdealGains {
    let r = theta / tau;
    let pw = |a: f64, b: f64| a * r.powf(b);
    match rule {
        Rule::ItaeLoadPi => pi(pw(0.859, -0.977) / k, tau / pw(0.674, -0.680)),
        Rule::ItaeLoadPid => pid(
            pw(1.357, -0.947) / k,
            tau / pw(0.842, -0.738),
            tau * pw(0.381, 0.995),
        ),
        Rule::ItaeSetpointPi => pi(pw(0.586, -0.916) / k, tau / (1.03 - 0.165 * r)),
        _ => pid(
            pw(0.965, -0.85) / k,
            tau / (0.796 - 0.1465 * r),
            tau * pw(0.308, 0.929),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::robust::{LoopSpec, analyse};
    use approx::assert_relative_eq;
    use lt_core::units::IntegratingGain;

    fn fopdt(k: f64, tau: f64, theta: f64) -> ProcessModel {
        ProcessModel::Fopdt {
            k: PercentPerPercent::new(k),
            tau: Seconds::new(tau),
            theta: Seconds::new(theta),
        }
    }

    fn sopdt(k: f64, t1: f64, t2: f64, theta: f64) -> ProcessModel {
        ProcessModel::Sopdt {
            k: PercentPerPercent::new(k),
            tau1: Seconds::new(t1),
            tau2: Seconds::new(t2),
            tau_lead: Seconds::new(0.0),
            theta: Seconds::new(theta),
        }
    }

    fn ti(g: &IdealGains) -> f64 {
        g.ti.map_or(f64::INFINITY, |t| t.get())
    }

    #[test]
    fn simc_table4_pi() {
        // Skogestad (2003) Table 4, PI rows (τc = θ): (k, θ, τ1) → (Kc, τI).
        for (k, theta, tau1, kc, t_i) in [
            (1.0, 0.1, 1.1, 5.5, 0.8),
            (1.0, 1.47, 2.5, 0.85, 2.5),
            (1.5, 0.15, 1.05, 2.33, 1.05),
            (1.0, 2.5, 1.5, 0.3, 1.5),
        ] {
            let g = tune(Rule::SimcPi, &fopdt(k, tau1, theta), None).unwrap();
            assert_relative_eq!(g.kc.get(), kc, epsilon = 0.005);
            assert_relative_eq!(ti(&g), t_i, epsilon = 0.005);
        }
    }

    #[test]
    fn simc_table4_pid() {
        // Table 4, PID rows (series form): (k, θ, τ1, τ2) → (Kc, τI, τD).
        for (k, theta, t1, t2, kc, t_i, t_d) in [
            (1.0, 0.77, 2.0, 1.2, 1.30, 2.0, 1.2),
            (1.5, 0.05, 1.0, 0.15, 6.67, 0.4, 0.15),
            (1.0, 1.5, 1.5, 1.0, 0.5, 1.5, 1.0),
        ] {
            let s = simc_series(k, t1, t2, theta, theta);
            assert_relative_eq!(s.kc.get(), kc, epsilon = 0.005);
            assert_relative_eq!(s.ti.get(), t_i, epsilon = 0.005);
            assert_relative_eq!(s.td.get(), t_d, epsilon = 0.005);
            // The rule returns the same controller in ideal form.
            let g = tune(Rule::SimcPid, &sopdt(k, t1, t2, theta), None).unwrap();
            let back = series_to_ideal(s);
            assert_relative_eq!(g.kc.get(), back.kc.get(), max_relative = 1e-12);
        }
    }

    #[test]
    fn simc_table4_ms() {
        // Ms of the SIMC settings on the FOPDT/SOPDT models of E1 (PI on
        // g0 itself): 1.56.
        let g = tune(Rule::SimcPi, &fopdt(1.0, 1.1, 0.1), None).unwrap();
        let r = analyse(&LoopSpec::new(sopdt(1.0, 1.0, 0.2, 0.0), g)).unwrap();
        assert_relative_eq!(r.ms, 1.56, epsilon = 0.005);
    }

    #[test]
    fn simc_integrating_gives_table2_margins() {
        let m = ProcessModel::Ipdt {
            ki: IntegratingGain::new(-0.02),
            theta: Seconds::new(5.0),
        };
        let g = tune(Rule::SimcIntegratingPi, &m, None).unwrap();
        assert_relative_eq!(g.kc.get(), 1.0 / (0.02 * 10.0), max_relative = 1e-12);
        assert_relative_eq!(ti(&g), 40.0, max_relative = 1e-12);
        let r = analyse(&LoopSpec::new(m, g)).unwrap();
        assert_relative_eq!(r.ms, 1.70, epsilon = 0.005);
        assert_eq!(required_action(&m), ControlAction::Direct);
    }

    #[test]
    fn itae_seborg_example_11_5() {
        // Seborg et al. Example 11.5 as computed by the tbcontrol package
        // documentation: K = 1.54, τ = 5.93, θ = 1.07, load PI →
        // Kc = 2.97193, τI = 2.74599.
        let g = tune(Rule::ItaeLoadPi, &fopdt(1.54, 5.93, 1.07), None).unwrap();
        assert_relative_eq!(g.kc.get(), 2.971_932_406_410_725, max_relative = 1e-9);
        assert_relative_eq!(ti(&g), 2.745_987_615_154_182, max_relative = 1e-9);
        // K = τ = θ = 1: Kc = 0.859, τI = 1/0.674.
        let g = tune(Rule::ItaeLoadPi, &fopdt(1.0, 1.0, 1.0), None).unwrap();
        assert_relative_eq!(g.kc.get(), 0.859, max_relative = 1e-12);
        assert_relative_eq!(ti(&g), 1.483_679_525_222_551_9, max_relative = 1e-12);
    }

    #[test]
    fn itae_table_constants_at_unit_ratio() {
        // At θ/τ = 1 every power law returns its A constant (Table 11.3).
        let m = fopdt(1.0, 1.0, 1.0);
        let g = tune(Rule::ItaeLoadPid, &m, None).unwrap();
        assert_relative_eq!(g.kc.get(), 1.357, max_relative = 1e-12);
        assert_relative_eq!(ti(&g), 1.0 / 0.842, max_relative = 1e-12);
        assert_relative_eq!(g.td.get(), 0.381, max_relative = 1e-12);
        let g = tune(Rule::ItaeSetpointPi, &m, None).unwrap();
        assert_relative_eq!(g.kc.get(), 0.586, max_relative = 1e-12);
        assert_relative_eq!(ti(&g), 1.0 / (1.03 - 0.165), max_relative = 1e-12);
        let g = tune(Rule::ItaeSetpointPid, &m, None).unwrap();
        assert_relative_eq!(g.kc.get(), 0.965, max_relative = 1e-12);
        assert_relative_eq!(ti(&g), 1.0 / (0.796 - 0.1465), max_relative = 1e-12);
        assert_relative_eq!(g.td.get(), 0.308, max_relative = 1e-12);
    }

    #[test]
    fn cohen_coon_by_hand() {
        // K = 2, τ = 10, θ = 2 (r = 0.2): PI Kc = (0.9 + 0.2/12)/(2·0.2),
        // τI = 2·(30 + 0.6)/(9 + 4); PID Kc = (4/3 + 0.05)/0.4,
        // τI = 2·(32 + 1.2)/(13 + 1.6), τD = 2·4/(11 + 0.4).
        let m = fopdt(2.0, 10.0, 2.0);
        let g = tune(Rule::CohenCoonPi, &m, None).unwrap();
        assert_relative_eq!(g.kc.get(), (0.9 + 0.2 / 12.0) / 0.4, max_relative = 1e-12);
        assert_relative_eq!(ti(&g), 2.0 * 30.6 / 13.0, max_relative = 1e-12);
        let g = tune(Rule::CohenCoonPid, &m, None).unwrap();
        assert_relative_eq!(g.kc.get(), (4.0 / 3.0 + 0.05) / 0.4, max_relative = 1e-12);
        assert_relative_eq!(ti(&g), 2.0 * 33.2 / 14.6, max_relative = 1e-12);
        assert_relative_eq!(g.td.get(), 8.0 / 11.4, max_relative = 1e-12);
    }

    #[test]
    fn lambda_pi_gives_first_order_closed_loop_without_delay() {
        // θ = 0: L = 1/(λs), so T(s) = 1/(λs + 1): ωc = 1/λ, PM = 90°.
        let g = tune(
            Rule::LambdaPi,
            &fopdt(2.0, 30.0, 0.0),
            Some(Seconds::new(5.0)),
        )
        .unwrap();
        let r = analyse(&LoopSpec::new(fopdt(2.0, 30.0, 0.0), g)).unwrap();
        assert_relative_eq!(r.wc.unwrap().get(), 0.2, max_relative = 1e-6);
        assert_relative_eq!(r.pm_deg.unwrap(), 90.0, epsilon = 1e-6);
        assert!(r.gm.is_none());
    }

    #[test]
    fn imc_pid_reduces_to_lambda_pi_without_delay() {
        let m = fopdt(1.5, 20.0, 0.0);
        let a = tune(Rule::ImcPid, &m, Some(Seconds::new(4.0))).unwrap();
        let b = tune(Rule::LambdaPi, &m, Some(Seconds::new(4.0))).unwrap();
        assert_relative_eq!(a.kc.get(), b.kc.get(), max_relative = 1e-12);
        assert_relative_eq!(ti(&a), ti(&b), max_relative = 1e-12);
        assert_eq!(a.td.get(), 0.0);
    }

    #[test]
    fn lambda_integrating_double_pole() {
        // θ = 0: characteristic polynomial s² + (2/λ)s + 1/λ² = (s + 1/λ)².
        let ki = 0.04;
        let l = 25.0;
        let m = ProcessModel::Ipdt {
            ki: IntegratingGain::new(ki),
            theta: Seconds::new(0.0),
        };
        let g = tune(Rule::LambdaIntegratingPi, &m, Some(Seconds::new(l))).unwrap();
        let (kc, t) = (g.kc.get(), ti(&g));
        assert_relative_eq!(kc * ki, 2.0 / l, max_relative = 1e-12);
        assert_relative_eq!(kc * ki / t, 1.0 / (l * l), max_relative = 1e-12);
    }

    #[test]
    fn amigo_targets_ms_near_1_4() {
        // AMIGO is designed for Ms ≈ 1.4 (Åström and Hägglund 2006, §7.6);
        // check the PI rule stays in 1.2–1.7 over a range of θ/τ.
        for r in [0.1, 0.3, 1.0, 3.0] {
            let m = fopdt(1.0, 10.0, 10.0 * r);
            let g = tune(Rule::AmigoPi, &m, None).unwrap();
            let ms = analyse(&LoopSpec::new(m, g)).unwrap().ms;
            assert!((1.2..=1.7).contains(&ms), "θ/τ = {r}: Ms = {ms}");
        }
    }

    #[test]
    fn ultimate_rules_by_definition() {
        let m = fopdt(1.0, 10.0, 1.0);
        let (ku, pu) = ultimate(&m).unwrap();
        let g = tune(Rule::ZieglerNicholsUltimatePid, &m, None).unwrap();
        assert_relative_eq!(g.kc.get(), 0.6 * ku, max_relative = 1e-12);
        assert_relative_eq!(ti(&g), pu.get() / 2.0, max_relative = 1e-12);
        assert_relative_eq!(g.td.get(), pu.get() / 8.0, max_relative = 1e-12);
        let g = tune(Rule::TyreusLuybenPi, &m, None).unwrap();
        assert_relative_eq!(g.kc.get(), ku / 3.2, max_relative = 1e-12);
        assert_relative_eq!(ti(&g), 2.2 * pu.get(), max_relative = 1e-12);
    }

    #[test]
    fn every_rule_gives_a_stable_loop_or_is_not_applicable() {
        let models = [
            fopdt(1.0, 20.0, 4.0),
            sopdt(-0.5, 30.0, 8.0, 3.0),
            ProcessModel::Ipdt {
                ki: IntegratingGain::new(0.01),
                theta: Seconds::new(6.0),
            },
        ];
        for m in &models {
            for rule in Rule::ALL {
                match tune(rule, m, None) {
                    Ok(g) => {
                        let r = analyse(&LoopSpec::new(*m, g)).unwrap();
                        assert!(r.stable(), "{:?} on {m:?} unstable: {r:?}", rule);
                    }
                    Err(TuningError::NotApplicable { .. }) => {}
                    Err(e) => panic!("{rule:?}: {e}"),
                }
            }
        }
    }

    #[test]
    fn half_rule_for_sopdt() {
        let g = tune(Rule::SimcPi, &sopdt(1.0, 10.0, 4.0, 1.0), None).unwrap();
        // τ = 12, θ = 3: Kc = 12/(1·6) = 2, τI = min(12, 24) = 12.
        assert_relative_eq!(g.kc.get(), 2.0, max_relative = 1e-12);
        assert_relative_eq!(ti(&g), 12.0, max_relative = 1e-12);
    }
}
