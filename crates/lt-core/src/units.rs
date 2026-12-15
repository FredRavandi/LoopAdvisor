//! Unit newtypes.
//!
//! Units are the number one bug risk in a tuning tool: the Logix PID
//! instruction takes its integral gain per second, while PIDE and PPID take
//! it per minute. Every gain, time and span that crosses a crate boundary is
//! therefore wrapped in a newtype. Internally all times are stored in seconds.
//! Conversion to Logix units happens only in `lt-tuning::logix`.
//!
//! The newtypes deliberately do not implement `Deref<Target = f64>`. Reading
//! the raw number needs an explicit `.get()`, which makes unit changes visible
//! in review.
//!
//! Mixing units does not compile:
//!
//! ```compile_fail
//! use lt_core::units::{Minutes, Seconds};
//! let _ = Seconds::new(1.0) + Minutes::new(1.0);
//! ```
//!
//! A bare `f64` is not accepted where a unit is expected:
//!
//! ```compile_fail
//! use lt_core::units::Seconds;
//! fn wait(_: Seconds) {}
//! wait(1.0);
//! ```

use serde::{Deserialize, Serialize};
use std::ops::{Add, AddAssign, Div, Mul, Neg, Sub, SubAssign};

macro_rules! unit_newtype {
    ($(#[$meta:meta])* $name:ident, $unit:literal) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, PartialOrd, Default, Serialize, Deserialize)]
        #[serde(transparent)]
        #[repr(transparent)]
        pub struct $name(f64);

        impl $name {
            #[doc = concat!("Creates a value in ", $unit, ".")]
            pub const fn new(value: f64) -> Self {
                Self(value)
            }

            #[doc = concat!("Returns the raw number, in ", $unit, ".")]
            pub const fn get(self) -> f64 {
                self.0
            }

            /// Returns `true` if the value is neither infinite nor NaN.
            pub fn is_finite(self) -> bool {
                self.0.is_finite()
            }

            /// Absolute value, in the same unit.
            pub fn abs(self) -> Self {
                Self(self.0.abs())
            }
        }

        impl Add for $name {
            type Output = Self;
            fn add(self, rhs: Self) -> Self {
                Self(self.0 + rhs.0)
            }
        }

        impl AddAssign for $name {
            fn add_assign(&mut self, rhs: Self) {
                self.0 += rhs.0;
            }
        }

        impl Sub for $name {
            type Output = Self;
            fn sub(self, rhs: Self) -> Self {
                Self(self.0 - rhs.0)
            }
        }

        impl SubAssign for $name {
            fn sub_assign(&mut self, rhs: Self) {
                self.0 -= rhs.0;
            }
        }

        impl Neg for $name {
            type Output = Self;
            fn neg(self) -> Self {
                Self(-self.0)
            }
        }

        /// Scaling by a dimensionless factor keeps the unit.
        impl Mul<f64> for $name {
            type Output = Self;
            fn mul(self, rhs: f64) -> Self {
                Self(self.0 * rhs)
            }
        }

        /// Dividing by a dimensionless factor keeps the unit.
        impl Div<f64> for $name {
            type Output = Self;
            fn div(self, rhs: f64) -> Self {
                Self(self.0 / rhs)
            }
        }

        /// The ratio of two values in the same unit is dimensionless.
        impl Div for $name {
            type Output = f64;
            fn div(self, rhs: Self) -> f64 {
                self.0 / rhs.0
            }
        }
    };
}

unit_newtype!(
    /// A duration in seconds. This is the internal time unit everywhere.
    Seconds,
    "seconds"
);
unit_newtype!(
    /// A duration in minutes. Used only at the Logix boundary.
    Minutes,
    "minutes"
);
unit_newtype!(
    /// A rate or gain per second (1/s), for example the PID instruction's
    /// independent integral gain `.KI`.
    PerSecond,
    "1/s"
);
unit_newtype!(
    /// A rate or gain per minute (1/min), for example the PIDE and PPID
    /// independent integral gain `IGain`.
    PerMinute,
    "1/min"
);
unit_newtype!(
    /// A span-normalised gain in % of output span per % of input span, for
    /// example the controller gain Kc or a process gain K_%.
    PercentPerPercent,
    "%/%"
);
unit_newtype!(
    /// A process gain in engineering units of PV per engineering unit of CV.
    EuPerEu,
    "EU/EU"
);
unit_newtype!(
    /// A value in percent of span (0 to 100 inside the span).
    Percent,
    "% of span"
);
unit_newtype!(
    /// A value in engineering units.
    Eu,
    "engineering units"
);
unit_newtype!(
    /// The gain of an integrating process, in % of PV span per second per %
    /// of CV span.
    IntegratingGain,
    "%/s per %"
);

unit_newtype!(
    /// A rate of change in % of span per second, for example a CV rate
    /// limit.
    PercentPerSecond,
    "% of span per second"
);

const SECONDS_PER_MINUTE: f64 = 60.0;

impl From<Minutes> for Seconds {
    fn from(m: Minutes) -> Self {
        Seconds(m.0 * SECONDS_PER_MINUTE)
    }
}

impl From<Seconds> for Minutes {
    fn from(s: Seconds) -> Self {
        Minutes(s.0 / SECONDS_PER_MINUTE)
    }
}

impl From<PerMinute> for PerSecond {
    fn from(r: PerMinute) -> Self {
        PerSecond(r.0 / SECONDS_PER_MINUTE)
    }
}

impl From<PerSecond> for PerMinute {
    fn from(r: PerSecond) -> Self {
        PerMinute(r.0 * SECONDS_PER_MINUTE)
    }
}

/// A rate multiplied by a duration is dimensionless.
impl Mul<Seconds> for PerSecond {
    type Output = f64;
    fn mul(self, rhs: Seconds) -> f64 {
        self.0 * rhs.0
    }
}

impl Seconds {
    /// The reciprocal of a duration, as a rate per second.
    pub fn recip(self) -> PerSecond {
        PerSecond(1.0 / self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use approx::assert_relative_eq;

    #[test]
    fn one_minute_is_sixty_seconds() {
        let s: Seconds = Minutes::new(1.0).into();
        assert_eq!(s, Seconds::new(60.0));
        let m: Minutes = Seconds::new(90.0).into();
        assert_relative_eq!(m.get(), 1.5, max_relative = 1e-15);
    }

    #[test]
    fn per_minute_to_per_second() {
        let r: PerSecond = PerMinute::new(6.0).into();
        assert_relative_eq!(r.get(), 0.1, max_relative = 1e-15);
        let back: PerMinute = r.into();
        assert_relative_eq!(back.get(), 6.0, max_relative = 1e-15);
    }

    #[test]
    fn same_unit_arithmetic() {
        let a = Seconds::new(2.0) + Seconds::new(3.0);
        assert_eq!(a, Seconds::new(5.0));
        assert_eq!(a * 2.0, Seconds::new(10.0));
        assert_relative_eq!(a / Seconds::new(2.5), 2.0);
        assert_relative_eq!(Seconds::new(4.0).recip() * Seconds::new(2.0), 0.5);
    }

    #[test]
    fn serde_is_transparent() {
        let json = serde_json::to_string(&Seconds::new(1.25)).unwrap();
        assert_eq!(json, "1.25");
        let back: Seconds = serde_json::from_str(&json).unwrap();
        assert_eq!(back, Seconds::new(1.25));
    }

    proptest::proptest! {
        #[test]
        fn minutes_round_trip(x in -1.0e9f64..1.0e9) {
            let back: Minutes = Seconds::from(Minutes::new(x)).into();
            approx::assert_relative_eq!(back.get(), x, max_relative = 1e-12, epsilon = 1e-12);
        }
    }
}
