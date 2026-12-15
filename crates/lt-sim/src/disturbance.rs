//! Load disturbances, added to the process input (% of CV span).
//!
//! An input load disturbance is the standard test of a feedback loop's
//! regulation (S. Skogestad, "Simple analytic rules for model reduction and
//! PID controller tuning", J. Process Control 13 (2003) 291–309, §5).

use lt_core::units::{Percent, PercentPerSecond, Seconds};

/// One load disturbance. The total disturbance is the sum of all present.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Disturbance {
    /// A step of `size` from time `at` on.
    Step {
        /// Start time.
        at: Seconds,
        /// Step size.
        size: Percent,
    },
    /// A ramp at `rate` from `at` until `until`, then held.
    Ramp {
        /// Start time.
        at: Seconds,
        /// End time.
        until: Seconds,
        /// Ramp rate.
        rate: PercentPerSecond,
    },
    /// A sine wave of `amplitude` and `period` from time 0.
    Sine {
        /// Amplitude.
        amplitude: Percent,
        /// Period.
        period: Seconds,
    },
}

impl Disturbance {
    /// Value at time `t`.
    pub fn value(&self, t: Seconds) -> f64 {
        let t = t.get();
        match *self {
            Disturbance::Step { at, size } => {
                if t >= at.get() {
                    size.get()
                } else {
                    0.0
                }
            }
            Disturbance::Ramp { at, until, rate } => {
                let span = (t.min(until.get()) - at.get()).max(0.0);
                rate.get() * span
            }
            Disturbance::Sine { amplitude, period } => {
                let p = period.get();
                if p > 0.0 {
                    amplitude.get() * (std::f64::consts::TAU * t / p).sin()
                } else {
                    0.0
                }
            }
        }
    }
}

/// Sum of all disturbances at time `t`.
pub fn total(ds: &[Disturbance], t: Seconds) -> f64 {
    ds.iter().map(|d| d.value(t)).sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use approx::assert_relative_eq;

    #[test]
    fn shapes() {
        let s = Disturbance::Step {
            at: Seconds::new(5.0),
            size: Percent::new(3.0),
        };
        let r = Disturbance::Ramp {
            at: Seconds::new(2.0),
            until: Seconds::new(4.0),
            rate: PercentPerSecond::new(0.5),
        };
        let w = Disturbance::Sine {
            amplitude: Percent::new(2.0),
            period: Seconds::new(8.0),
        };
        assert_eq!(s.value(Seconds::new(4.9)), 0.0);
        assert_eq!(s.value(Seconds::new(5.0)), 3.0);
        assert_relative_eq!(r.value(Seconds::new(3.0)), 0.5);
        assert_relative_eq!(r.value(Seconds::new(10.0)), 1.0);
        assert_relative_eq!(w.value(Seconds::new(2.0)), 2.0, epsilon = 1e-12);
        assert_relative_eq!(total(&[s, r], Seconds::new(6.0)), 4.0);
    }
}
