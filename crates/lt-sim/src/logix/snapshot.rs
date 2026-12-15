//! Builds a Logix instruction emulator from a [`ControllerSnapshot`].
//!
//! The snapshot holds the instruction's gains in the units of its own members
//! (`lt_core::config::InstructionGains`) plus the options each emulator uses.
//! This module maps the snapshot onto [`PpidConfig`], [`PideConfig`] or
//! [`PidConfig`] without any unit conversion: the member units are the same
//! on both sides.

use super::VelocityGains;
use super::pid::{Pid, PidConfig, PidGains};
use super::pide::{Pide, PideConfig};
use super::ppid::{Ppid, PpidConfig};
use crate::controller::Controller;
use crate::error::SimError;
use lt_core::config::{ControlAction, ControllerSnapshot, InstructionGains, LoopKind};
use lt_core::units::{Percent, PercentPerSecond, Seconds};

impl From<VelocityGains> for InstructionGains {
    fn from(g: VelocityGains) -> Self {
        match g {
            VelocityGains::Independent {
                p_gain,
                i_gain,
                d_gain,
            } => InstructionGains::VelocityIndependent {
                p_gain,
                i_gain,
                d_gain,
            },
            VelocityGains::Dependent { kc, ti, td } => {
                InstructionGains::VelocityDependent { kc, ti, td }
            }
        }
    }
}

impl From<PidGains> for InstructionGains {
    fn from(g: PidGains) -> Self {
        match g {
            PidGains::Independent { kp, ki, kd } => InstructionGains::PidIndependent { kp, ki, kd },
            PidGains::Dependent { kc, ti, td } => InstructionGains::PidDependent { kc, ti, td },
        }
    }
}

/// The PIDE/PPID gains in a snapshot, or `None` for PID instruction gains.
pub fn velocity_gains(g: &InstructionGains) -> Option<VelocityGains> {
    match *g {
        InstructionGains::VelocityIndependent {
            p_gain,
            i_gain,
            d_gain,
        } => Some(VelocityGains::Independent {
            p_gain,
            i_gain,
            d_gain,
        }),
        InstructionGains::VelocityDependent { kc, ti, td } => {
            Some(VelocityGains::Dependent { kc, ti, td })
        }
        _ => None,
    }
}

/// The PID instruction gains in a snapshot, or `None` for PIDE/PPID gains.
pub fn pid_gains(g: &InstructionGains) -> Option<PidGains> {
    match *g {
        InstructionGains::PidIndependent { kp, ki, kd } => {
            Some(PidGains::Independent { kp, ki, kd })
        }
        InstructionGains::PidDependent { kc, ti, td } => Some(PidGains::Dependent { kc, ti, td }),
        _ => None,
    }
}

/// Builds the emulator of `instruction` (PID, PIDE or PPID) configured from
/// `snap`, running every `period`, initialised at CV = `cv0` (% of span).
///
/// Fails if the gains do not belong to the instruction (PID gains on a PPID,
/// for example), for P_PIDE (member map unverified, VERIFY PPIDE-01) and for
/// loop kinds that are not an instruction.
pub fn emulator(
    instruction: LoopKind,
    snap: &ControllerSnapshot,
    action: ControlAction,
    period: Seconds,
    cv0: Percent,
) -> Result<Box<dyn Controller + Send>, SimError> {
    match instruction {
        LoopKind::Ppid => {
            let gains = velocity_gains(&snap.gains).ok_or(SimError::Unsupported(
                "PID instruction gains on a PPID loop",
            ))?;
            let mut cfg = PpidConfig::new(gains, action);
            cfg.p_sp_weight = snap.p_sp_weight;
            cfg.d_sp_weight = snap.d_sp_weight;
            cfg.use_d_smoothing = snap.d_smoothing;
            cfg.cv_lo = snap.cv_lo;
            cfg.cv_hi = snap.cv_hi;
            cfg.roc_incr = snap.cv_roc_incr;
            cfg.roc_decr = snap.cv_roc_decr;
            Ok(Box::new(Ppid::new(cfg, period, cv0.get())?))
        }
        LoopKind::Pide => {
            let gains = velocity_gains(&snap.gains).ok_or(SimError::Unsupported(
                "PID instruction gains on a PIDE loop",
            ))?;
            let mut cfg = PideConfig::new(gains, action);
            cfg.pv_proportional = snap.pv_proportional;
            cfg.pv_derivative = snap.pv_derivative;
            cfg.cv_lo = snap.cv_lo;
            cfg.cv_hi = snap.cv_hi;
            // PIDE has one symmetric limit (CVROCLimit); use the tighter one.
            cfg.cv_roc = match (snap.cv_roc_incr.get(), snap.cv_roc_decr.get()) {
                (a, b) if a > 0.0 && b > 0.0 => PercentPerSecond::new(a.min(b)),
                (a, _) if a > 0.0 => snap.cv_roc_incr,
                _ => snap.cv_roc_decr,
            };
            Ok(Box::new(Pide::new(cfg, period, cv0.get())?))
        }
        LoopKind::Pid => {
            let gains = pid_gains(&snap.gains)
                .ok_or(SimError::Unsupported("PIDE/PPID gains on a PID loop"))?;
            let mut cfg = PidConfig::new(gains, action);
            cfg.derivative_of_error = snap.derivative_of_error;
            cfg.cv_lo = snap.cv_lo;
            cfg.cv_hi = snap.cv_hi;
            Ok(Box::new(Pid::new(cfg, period, cv0.get())?))
        }
        LoopKind::PPide => Err(SimError::Unsupported(
            "P_PIDE emulation (member map unverified, VERIFY PPIDE-01)",
        )),
        LoopKind::Custom | LoopKind::Simulated => Err(SimError::Unsupported(
            "loop kind is not a Logix instruction; choose PID, PIDE or PPID",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lt_core::units::{Minutes, PerMinute, PercentPerPercent};

    fn ppid_snap() -> ControllerSnapshot {
        ControllerSnapshot::new(InstructionGains::VelocityIndependent {
            p_gain: PercentPerPercent::new(2.0),
            i_gain: PerMinute::new(3.0),
            d_gain: Minutes::new(0.0),
        })
    }

    #[test]
    fn snapshot_emulator_matches_direct_construction() {
        let snap = ppid_snap();
        let dt = Seconds::new(0.5);
        let mut a = emulator(
            LoopKind::Ppid,
            &snap,
            ControlAction::Reverse,
            dt,
            Percent::new(40.0),
        )
        .unwrap();
        let gains = velocity_gains(&snap.gains).unwrap();
        let mut b = Ppid::new(PpidConfig::new(gains, ControlAction::Reverse), dt, 40.0).unwrap();
        a.initialise(50.0, 50.0, 40.0);
        b.initialise(50.0, 50.0, 40.0);
        for k in 0..50 {
            let pv = 50.0 - 0.1 * k as f64;
            assert_eq!(a.update(55.0, pv), b.update(55.0, pv));
        }
    }

    #[test]
    fn gains_round_trip_through_snapshot_types() {
        let v = VelocityGains::Dependent {
            kc: PercentPerPercent::new(1.5),
            ti: Minutes::new(0.4),
            td: Minutes::new(0.05),
        };
        assert_eq!(velocity_gains(&InstructionGains::from(v)), Some(v));
        assert_eq!(pid_gains(&InstructionGains::from(v)), None);
    }

    #[test]
    fn mismatched_gains_and_p_pide_are_rejected() {
        let snap = ppid_snap();
        let r = emulator(
            LoopKind::Pid,
            &snap,
            ControlAction::Reverse,
            Seconds::new(1.0),
            Percent::new(0.0),
        );
        assert!(matches!(r, Err(SimError::Unsupported(_))));
        let r = emulator(
            LoopKind::PPide,
            &snap,
            ControlAction::Reverse,
            Seconds::new(1.0),
            Percent::new(0.0),
        );
        assert!(r.is_err());
    }
}
