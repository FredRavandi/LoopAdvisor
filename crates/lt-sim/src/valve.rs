//! Control valve with stiction: the two-parameter data-driven model.
//!
//! Reference: Choudhury, M. A. A. S., Thornhill, N. F. and Shah, S. L.
//! (2005). Modelling valve stiction. Control Engineering Practice 13,
//! 641–658; also chapter 11 of Choudhury, Shah and Thornhill (2008),
//! *Diagnosis of Process Nonlinearities and Valve Stiction*, Springer.
//! Status: written from secondary descriptions; not yet checked against the
//! paper (the user will supply it).
//!
//! Parameters, both in % of CV span:
//! - S, the deadband plus stickband: after the controller output u reverses,
//!   the valve stays put until u has moved S away from the point where it
//!   stuck;
//! - J, the slip jump: when the valve breaks free it jumps by J.
//!
//! Behaviour, with I = sign(Δu) the direction of travel:
//!
//! ```text
//! moving:                    x = u − I (S − J) / 2
//! u reverses at u_s:         stuck until |u − u_s| > S
//! u stops (Δu = 0) at u_s:   stuck until |u − u_s| > J, in the same direction
//! breaking free:             x = u − I (S − J) / 2   (a jump of J)
//! ```
//!
//! From rest at u₀ it breaks free once |u − u₀| > (S + J)/2, so the first
//! move is also a jump of J. With S = J = 0 the valve follows u exactly. With J = 0 the model is pure
//! backlash (deadband S). Valve position is clamped to 0–100 %.

use crate::error::{SimError, require};
use lt_core::units::Percent;

/// Stiction parameters.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ValveConfig {
    /// Deadband plus stickband S, % of CV span.
    pub stiction: Percent,
    /// Slip jump J, % of CV span (J ≤ S).
    pub slip_jump: Percent,
}

impl ValveConfig {
    /// Checks 0 ≤ J ≤ S ≤ 50 %.
    pub fn validate(&self) -> Result<(), SimError> {
        let s = self.stiction.get();
        let j = self.slip_jump.get();
        require(
            s.is_finite() && (0.0..=50.0).contains(&s),
            "stiction",
            s,
            "must be 0 to 50 % of CV span",
        )?;
        require(
            j.is_finite() && (0.0..=s).contains(&j),
            "slip_jump",
            j,
            "must be 0 to the stiction band S",
        )
    }
}

/// A valve with stiction. Call [`Valve::step`] once per sample.
#[derive(Debug, Clone)]
pub struct Valve {
    s: f64,
    j: f64,
    x: f64,
    u_prev: f64,
    dir: i8,
    stuck: bool,
    u_s: f64,
    need: f64,
}

impl Valve {
    /// A valve at rest at input `u0` (position `u0`, stuck).
    pub fn new(cfg: ValveConfig, u0: f64) -> Result<Self, SimError> {
        cfg.validate()?;
        Ok(Self {
            s: cfg.stiction.get(),
            j: cfg.slip_jump.get(),
            x: u0.clamp(0.0, 100.0),
            u_prev: u0,
            dir: 0,
            stuck: true,
            u_s: u0,
            // From rest, breaking free at |u − u0| > (S + J)/2 makes the
            // first move a jump of J, as after any other stop.
            need: (cfg.stiction.get() + cfg.slip_jump.get()) / 2.0,
        })
    }

    /// Valve position, % of span.
    pub fn position(&self) -> f64 {
        self.x
    }

    /// Applies controller output `u` (% of CV span) and returns the valve
    /// position.
    pub fn step(&mut self, u: f64) -> f64 {
        let du = u - self.u_prev;
        let eps = 1e-12;
        let dir: i8 = if du > eps {
            1
        } else if du < -eps {
            -1
        } else {
            0
        };
        if dir == 0 {
            if !self.stuck {
                // Stopped: same-direction restart needs J.
                self.stuck = true;
                self.u_s = u;
                self.need = self.j;
            }
        } else {
            if !self.stuck && self.dir != 0 && dir != self.dir {
                // Reversed while moving: stuck at the turning point.
                self.stuck = true;
                self.u_s = self.u_prev;
                self.need = self.s;
            } else if self.stuck && self.dir != 0 && dir != self.dir && self.need < self.s {
                // Stopped, then reversed: the whole band applies.
                self.need = self.s;
            }
            self.dir = dir;
            if self.stuck {
                if (u - self.u_s).abs() > self.need {
                    self.stuck = false;
                    self.x = u - f64::from(dir) * (self.s - self.j) / 2.0;
                }
            } else {
                self.x = u - f64::from(dir) * (self.s - self.j) / 2.0;
            }
        }
        self.u_prev = u;
        self.x = self.x.clamp(0.0, 100.0);
        self.x
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use approx::assert_abs_diff_eq;

    fn valve(s: f64, j: f64, u0: f64) -> Valve {
        Valve::new(
            ValveConfig {
                stiction: Percent::new(s),
                slip_jump: Percent::new(j),
            },
            u0,
        )
        .unwrap()
    }

    #[test]
    fn no_stiction_follows_the_input() {
        let mut v = valve(0.0, 0.0, 50.0);
        for u in [50.0, 51.0, 52.5, 49.0, 49.0, 60.0] {
            assert_abs_diff_eq!(v.step(u), u, epsilon = 1e-12);
        }
    }

    #[test]
    fn reversal_needs_the_band_and_slips_by_j() {
        // S = 4, J = 2. Ramp up 0.5 %/sample until moving, then reverse.
        let mut v = valve(4.0, 2.0, 50.0);
        let mut u = 50.0;
        let mut moved_at = None;
        for k in 1..20 {
            u += 0.5;
            let x = v.step(u);
            if moved_at.is_none() && x != 50.0 {
                moved_at = Some(k);
                // From rest it breaks free once u − 50 > (S + J)/2 = 3, at
                // u = 53.5: x = u − (S − J)/2 = 52.5.
                assert_abs_diff_eq!(u, 53.5, epsilon = 1e-9);
                assert_abs_diff_eq!(x, 52.5, epsilon = 1e-9);
            }
        }
        assert!(moved_at.is_some());
        // Moving up: x lags u by (S − J)/2 = 1.
        assert_abs_diff_eq!(v.position(), u - 1.0, epsilon = 1e-9);
        let top = u;
        let x_top = v.position();
        // Reverse: stuck until u has fallen more than S = 4 below the top.
        loop {
            u -= 0.5;
            let x = v.step(u);
            if top - u <= 4.0 {
                assert_abs_diff_eq!(x, x_top, epsilon = 1e-12);
            } else {
                // Breaks free: x = u + 1, so the jump is
                // (top − 4.5 + 1) − (top − 1) = −2.5, i.e. J plus the
                // 0.5 % overshoot of the last input step.
                assert_abs_diff_eq!(x, u + 1.0, epsilon = 1e-9);
                assert_abs_diff_eq!(x_top - x, 2.0 + 0.5, epsilon = 1e-9);
                break;
            }
        }
    }

    #[test]
    fn stop_and_continue_needs_only_j() {
        let mut v = valve(4.0, 1.0, 50.0);
        let mut u = 50.0;
        for _ in 0..10 {
            u += 1.0;
            v.step(u);
        }
        let x_stop = v.step(u); // Δu = 0: sticks.
        u += 0.9;
        assert_abs_diff_eq!(v.step(u), x_stop, epsilon = 1e-12);
        u += 0.2; // now 1.1 beyond the stop point > J = 1
        let x = v.step(u);
        assert_abs_diff_eq!(x, u - 1.5, epsilon = 1e-9);
    }

    #[test]
    fn rejects_bad_parameters() {
        let bad = |s, j| {
            Valve::new(
                ValveConfig {
                    stiction: Percent::new(s),
                    slip_jump: Percent::new(j),
                },
                0.0,
            )
            .is_err()
        };
        assert!(bad(-1.0, 0.0));
        assert!(bad(2.0, 3.0));
        assert!(bad(f64::NAN, 0.0));
        assert!(!bad(4.0, 4.0));
    }
}
