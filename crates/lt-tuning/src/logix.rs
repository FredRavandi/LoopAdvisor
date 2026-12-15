//! Conversion between the ideal form and Logix instruction gains.
//!
//! The only place where seconds become minutes (CLAUDE.md §5). Facts are in
//! `docs/VERIFY.md`.
//!
//! PIDE and PPID (CONV-03; PIDE-07/08, PPID-05), Ti and Td in seconds:
//!
//! ```text
//! independent: PGain = Kc,  IGain = 60·Kc/Ti [1/min],  DGain = Kc·Td/60 [min]
//! dependent:   PGain = Kc,  IGain = Ti/60 [min],        DGain = Td/60 [min]
//! ```
//!
//! PID (CONV-04; PID-02/03):
//!
//! ```text
//! independent: KP = Kc,  KI = Kc/Ti [1/s],  KD = Kc·Td [s]
//! dependent:   KP = Kc,  KI = Ti/60 [min],  KD = Td/60 [min]
//! ```
//!
//! No integral action maps to IGain = 0 / KI = 0. In the dependent forms
//! that relies on the assumption that IGain = 0 disables the integral
//! (PPID-25, PIDE-23, to verify); [`conversion_status`] reports it.
//!
//! The PID conversion is exact in form but depends on PID-20 (whether the
//! instruction works in % of span), so its status is "unverified". P_PIDE
//! has no verified member map and is refused.

use crate::error::TuningError;
use crate::ideal::IdealGains;
use lt_core::units::{Minutes, PerMinute, PerSecond, PercentPerPercent, Seconds};
use lt_sim::logix::VelocityGains;
use lt_sim::logix::pid::PidGains;

/// Supported instructions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Instruction {
    /// PID (1756-RM018).
    Pid,
    /// PIDE (1756-RM006).
    Pide,
    /// PlantPAx PPID (PROCES-RM215).
    Ppid,
    /// PlantPAx P_PIDE (library version not known).
    PPide,
}

/// Equation form.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Form {
    /// Independent gains.
    Independent,
    /// Dependent gains.
    Dependent,
}

/// How far a conversion can be trusted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConversionStatus {
    /// Units and equation verified against the manual.
    Verified,
    /// The conversion depends on an unverified fact.
    Unverified(&'static str),
}

/// Status of the conversion for an instruction, form and controller. A
/// recommendation must show anything other than `Verified`.
pub fn conversion_status(
    instruction: Instruction,
    form: Form,
    gains: &IdealGains,
) -> Result<ConversionStatus, TuningError> {
    let no_integral = gains.ti.is_none();
    Ok(match (instruction, form) {
        (Instruction::PPide, _) => {
            return Err(TuningError::NotVerified(
                "P_PIDE member map (library version unknown, VERIFY PPIDE-01)",
            ));
        }
        (Instruction::Pid, _) => ConversionStatus::Unverified(
            "PID error scaling not printed in RM018 (VERIFY PID-20, CONV-06)",
        ),
        (Instruction::Pide | Instruction::Ppid, Form::Dependent) if no_integral => {
            ConversionStatus::Unverified(
                "IGain = 0 assumed to disable the integral in dependent form",
            )
        }
        _ => ConversionStatus::Verified,
    })
}

fn check(g: &IdealGains) -> Result<(), TuningError> {
    g.validate()?;
    if g.kc.get() < 0.0 {
        return Err(TuningError::InvalidParameter {
            name: "kc",
            value: g.kc.get(),
            reason: "Logix gains are ≥ 0; set the control action instead",
        });
    }
    Ok(())
}

/// Ideal gains to PIDE or PPID gains.
pub fn to_velocity(g: &IdealGains, form: Form) -> Result<VelocityGains, TuningError> {
    check(g)?;
    let kc = g.kc.get();
    let td = g.td.get();
    Ok(match form {
        Form::Independent => VelocityGains::Independent {
            p_gain: PercentPerPercent::new(kc),
            i_gain: PerMinute::new(g.ti.map_or(0.0, |ti| 60.0 * kc / ti.get())),
            d_gain: Minutes::new(kc * td / 60.0),
        },
        Form::Dependent => VelocityGains::Dependent {
            kc: PercentPerPercent::new(kc),
            ti: g.ti.map_or(Minutes::new(0.0), Minutes::from),
            td: Minutes::from(Seconds::new(td)),
        },
    })
}

/// PIDE or PPID gains to ideal gains. Fails for an independent form with
/// PGain = 0 and IGain or DGain > 0 (no ideal equivalent).
pub fn from_velocity(v: &VelocityGains) -> Result<IdealGains, TuningError> {
    v.validate()?;
    let g = match *v {
        VelocityGains::Independent {
            p_gain,
            i_gain,
            d_gain,
        } => {
            let kc = p_gain.get();
            if kc == 0.0 && (i_gain.get() > 0.0 || d_gain.get() > 0.0) {
                return Err(TuningError::NotApplicable {
                    rule: "ideal form",
                    reason: "PGain = 0 with integral or derivative has no ideal equivalent",
                });
            }
            IdealGains {
                kc: p_gain,
                ti: (i_gain.get() > 0.0).then(|| Seconds::new(60.0 * kc / i_gain.get())),
                td: Seconds::new(if kc > 0.0 {
                    60.0 * d_gain.get() / kc
                } else {
                    0.0
                }),
            }
        }
        VelocityGains::Dependent { kc, ti, td } => IdealGains {
            kc,
            ti: (ti.get() > 0.0).then(|| Seconds::from(ti)),
            td: Seconds::from(td),
        },
    };
    Ok(g)
}

/// Ideal gains to PID instruction gains.
pub fn to_pid(g: &IdealGains, form: Form) -> Result<PidGains, TuningError> {
    check(g)?;
    let kc = g.kc.get();
    let td = g.td.get();
    Ok(match form {
        Form::Independent => PidGains::Independent {
            kp: PercentPerPercent::new(kc),
            ki: PerSecond::new(g.ti.map_or(0.0, |ti| kc / ti.get())),
            kd: Seconds::new(kc * td),
        },
        Form::Dependent => PidGains::Dependent {
            kc: PercentPerPercent::new(kc),
            ti: g.ti.map_or(Minutes::new(0.0), Minutes::from),
            td: Minutes::from(Seconds::new(td)),
        },
    })
}

/// PID instruction gains to ideal gains.
pub fn from_pid(p: &PidGains) -> Result<IdealGains, TuningError> {
    Ok(match *p {
        PidGains::Independent { kp, ki, kd } => {
            let kc = kp.get();
            if kc <= 0.0 && (ki.get() > 0.0 || kd.get() > 0.0) {
                return Err(TuningError::NotApplicable {
                    rule: "ideal form",
                    reason: "KP = 0 with integral or derivative has no ideal equivalent",
                });
            }
            IdealGains {
                kc: kp,
                ti: (ki.get() > 0.0).then(|| Seconds::new(kc / ki.get())),
                td: Seconds::new(if kc > 0.0 { kd.get() / kc } else { 0.0 }),
            }
        }
        PidGains::Dependent { kc, ti, td } => IdealGains {
            kc,
            ti: (ti.get() > 0.0).then(|| Seconds::from(ti)),
            td: Seconds::from(td),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use approx::assert_relative_eq;
    use proptest::prelude::*;

    fn gains(kc: f64, ti: f64, td: f64) -> IdealGains {
        IdealGains::pid(
            PercentPerPercent::new(kc),
            Seconds::new(ti),
            Seconds::new(td),
        )
    }

    #[test]
    fn worked_example() {
        // Kc = 0.85, Ti = 21.25 s, Td = 3 s.
        let g = gains(0.85, 21.25, 3.0);
        let VelocityGains::Independent {
            p_gain,
            i_gain,
            d_gain,
        } = to_velocity(&g, Form::Independent).unwrap()
        else {
            panic!("form")
        };
        assert_relative_eq!(p_gain.get(), 0.85);
        assert_relative_eq!(i_gain.get(), 2.4, max_relative = 1e-12);
        assert_relative_eq!(d_gain.get(), 0.0425, max_relative = 1e-12);
        let PidGains::Independent { ki, kd, .. } = to_pid(&g, Form::Independent).unwrap() else {
            panic!("form")
        };
        // CONV-05: KI(PID) = IGain(PIDE)/60.
        assert_relative_eq!(ki.get(), 2.4 / 60.0, max_relative = 1e-12);
        assert_relative_eq!(kd.get(), 2.55, max_relative = 1e-12);
        let VelocityGains::Dependent { ti, td, .. } = to_velocity(&g, Form::Dependent).unwrap()
        else {
            panic!("form")
        };
        assert_relative_eq!(ti.get(), 21.25 / 60.0, max_relative = 1e-12);
        assert_relative_eq!(td.get(), 0.05, max_relative = 1e-12);
    }

    #[test]
    fn statuses() {
        let g = gains(1.0, 10.0, 0.0);
        assert_eq!(
            conversion_status(Instruction::Ppid, Form::Independent, &g).unwrap(),
            ConversionStatus::Verified
        );
        assert!(matches!(
            conversion_status(Instruction::Pid, Form::Independent, &g).unwrap(),
            ConversionStatus::Unverified(_)
        ));
        assert!(conversion_status(Instruction::PPide, Form::Independent, &g).is_err());
        let p_only = IdealGains { ti: None, ..g };
        assert!(matches!(
            conversion_status(Instruction::Pide, Form::Dependent, &p_only).unwrap(),
            ConversionStatus::Unverified(_)
        ));
        assert!(to_velocity(&gains(-1.0, 10.0, 0.0), Form::Independent).is_err());
    }

    fn close(a: &IdealGains, b: &IdealGains) -> bool {
        let rel = |x: f64, y: f64| (x - y).abs() <= 1e-9 * (1.0 + x.abs().max(y.abs()));
        rel(a.kc.get(), b.kc.get())
            && rel(a.td.get(), b.td.get())
            && match (a.ti, b.ti) {
                (Some(x), Some(y)) => rel(x.get(), y.get()),
                (None, None) => true,
                _ => false,
            }
    }

    proptest! {
        #[test]
        fn velocity_round_trip(
            kc in 1e-3f64..100.0, ti in 0.1f64..1e5, td in 0.0f64..1e3, dep: bool, pi_only: bool
        ) {
            let mut g = gains(kc, ti, td);
            if pi_only { g.td = Seconds::new(0.0); }
            let form = if dep { Form::Dependent } else { Form::Independent };
            let back = from_velocity(&to_velocity(&g, form).unwrap()).unwrap();
            prop_assert!(close(&g, &back), "{g:?} → {back:?}");
        }

        #[test]
        fn pid_round_trip(kc in 1e-3f64..100.0, ti in 0.1f64..1e5, td in 0.0f64..1e3, dep: bool) {
            let g = gains(kc, ti, td);
            let form = if dep { Form::Dependent } else { Form::Independent };
            let back = from_pid(&to_pid(&g, form).unwrap()).unwrap();
            prop_assert!(close(&g, &back), "{g:?} → {back:?}");
        }

        #[test]
        fn p_only_round_trip(kc in 1e-3f64..100.0, dep: bool) {
            let g = IdealGains { kc: PercentPerPercent::new(kc), ti: None, td: Seconds::new(0.0) };
            let form = if dep { Form::Dependent } else { Form::Independent };
            prop_assert!(close(&g, &from_velocity(&to_velocity(&g, form).unwrap()).unwrap()));
            prop_assert!(close(&g, &from_pid(&to_pid(&g, form).unwrap()).unwrap()));
        }
    }
}
