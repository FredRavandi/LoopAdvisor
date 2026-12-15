//! Emulations of the Rockwell Logix PID-type instructions.
//!
//! Each emulator implements [`crate::controller::Controller`] and works in
//! % of span, as the instructions do internally. Gains use the units of the
//! instruction's own members, so a tag value can be passed in unchanged.
//!
//! Only automatic mode with a local setpoint is emulated. Each module lists
//! the options it does not support. Every equation is recorded in
//! `docs/VERIFY.md` with its source and status.

pub mod pid;
pub mod pide;
pub mod ppid;
pub mod snapshot;

use crate::error::{SimError, require};
use lt_core::units::{Minutes, PerMinute, PercentPerPercent};

/// Gains of the PIDE and PPID instructions, in the units of their members
/// (RM006 PIDE parameter table; RM215 P_PID structure; VERIFY PIDE-07/08,
/// PPID-05).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum VelocityGains {
    /// Independent gains (`DependIndepend` = 0 / `Cfg_Dependent` = 0).
    Independent {
        /// Proportional gain (`PGain` / `Cfg_PGain`), unitless.
        p_gain: PercentPerPercent,
        /// Integral gain (`IGain` / `Cfg_IGain`), 1/min.
        i_gain: PerMinute,
        /// Derivative gain (`DGain` / `Cfg_DGain`), min.
        d_gain: Minutes,
    },
    /// Dependent gains (`DependIndepend` = 1 / `Cfg_Dependent` = 1).
    Dependent {
        /// Controller gain Kc (`PGain` / `Cfg_PGain`), unitless.
        kc: PercentPerPercent,
        /// Reset time Ti (`IGain` / `Cfg_IGain`), min per repeat. Zero
        /// disables the integral (assumption, see module docs).
        ti: Minutes,
        /// Rate time Td (`DGain` / `Cfg_DGain`), min.
        td: Minutes,
    },
}

impl VelocityGains {
    /// Checks that every gain is finite and ≥ 0 (RM215: "All ≥ 0").
    pub fn validate(&self) -> Result<(), SimError> {
        let (p, i, d) = self.raw();
        require(p.is_finite() && p >= 0.0, "p_gain", p, "must be >= 0")?;
        require(i.is_finite() && i >= 0.0, "i_gain", i, "must be >= 0")?;
        require(d.is_finite() && d >= 0.0, "d_gain", d, "must be >= 0")
    }

    /// The three member values (PGain, IGain, DGain) as stored in the tag.
    pub fn raw(&self) -> (f64, f64, f64) {
        match *self {
            VelocityGains::Independent {
                p_gain,
                i_gain,
                d_gain,
            } => (p_gain.get(), i_gain.get(), d_gain.get()),
            VelocityGains::Dependent { kc, ti, td } => (kc.get(), ti.get(), td.get()),
        }
    }

    /// `true` for the dependent form.
    pub fn is_dependent(&self) -> bool {
        matches!(self, VelocityGains::Dependent { .. })
    }

    /// The integral gain in 1/min that multiplies the error:
    /// IGain (independent) or PGain/IGain (dependent; 0 if IGain = 0).
    pub(crate) fn integral_per_minute(&self) -> f64 {
        match *self {
            VelocityGains::Independent { i_gain, .. } => i_gain.get(),
            VelocityGains::Dependent { kc, ti, .. } => {
                if ti.get() > 0.0 {
                    kc.get() / ti.get()
                } else {
                    0.0
                }
            }
        }
    }

    /// The derivative gain in minutes that multiplies the error change:
    /// DGain (independent) or PGain·DGain (dependent).
    pub(crate) fn derivative_minutes(&self) -> f64 {
        match *self {
            VelocityGains::Independent { d_gain, .. } => d_gain.get(),
            VelocityGains::Dependent { kc, td, .. } => kc.get() * td.get(),
        }
    }

    /// The proportional gain.
    pub(crate) fn proportional(&self) -> f64 {
        self.raw().0
    }
}

/// Clamps a PV in % of span to 0–100 %, as PPID does on input
/// (RM215 p. 730; VERIFY PPID-08).
pub(crate) fn clamp_percent(v: f64) -> f64 {
    v.clamp(0.0, 100.0)
}
