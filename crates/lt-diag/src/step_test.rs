//! Guided step test helpers (SPEC §10): the pre-test checklist, the
//! suggested step, and the comparison of models from several tests.
//!
//! LoopAdvisor never changes the mode, the setpoint or the CV. These
//! functions only tell the engineer what to do in Studio 5000 or on the
//! HMI; the test itself is detected from the data (see [`crate::events`])
//! and identified by `lt-ident`.

use lt_sim::process::ProcessModel;

/// Items the engineer must tick before a test (SPEC §10).
pub const CHECKLIST: [&str; 5] = [
    "Operators are informed and agree to the test.",
    "A permit or work authorisation is in place where the site requires one.",
    "Interlocks, trips and alarm limits have been checked for the planned move.",
    "The process is steady (no other tests, upsets or grade changes under way).",
    "The safe CV range for the test is confirmed.",
];

/// Kind of test.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestKind {
    /// Loop in manual; the engineer steps the CV.
    OpenLoop,
    /// Loop in automatic; the engineer steps the setpoint.
    ClosedLoop,
}

/// What to move, by how much and for how long.
#[derive(Debug, Clone, PartialEq)]
pub struct StepSuggestion {
    /// Kind of test.
    pub kind: TestKind,
    /// Step size: % of CV span (open loop) or % of PV span (closed loop).
    pub size_pct: f64,
    /// +1 to step up, −1 to step down.
    pub direction: f64,
    /// The value to move to (CV % or SP %).
    pub target_pct: f64,
    /// Expected time to wait after the step, seconds, if a model is known.
    pub wait_s: Option<f64>,
    /// Whether to step back afterwards (a doublet), which checks linearity
    /// and stiction.
    pub doublet: bool,
    /// Plain-English notes (limits hit, noise, missing model).
    pub notes: Vec<String>,
}

/// Inputs for a suggestion. Values in % of span.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StepInputs<'a> {
    /// Kind of test.
    pub kind: TestKind,
    /// Current CV (open loop) or SP (closed loop), %.
    pub now_pct: f64,
    /// Lowest safe value, %.
    pub lo_pct: f64,
    /// Highest safe value, %.
    pub hi_pct: f64,
    /// PV noise σ, % of PV span (see [`crate::basic::noise_sigma`]).
    pub noise_sigma: f64,
    /// Process model from an earlier test, if any.
    pub model: Option<&'a ProcessModel>,
}

/// Suggests a step.
///
/// Open loop: 3–10 % of CV span, and large enough that the PV moves at
/// least 5 noise bands (noise band = 6σ peak to peak), which needs
/// |K|·Δu ≥ 30σ. Closed loop: 2–10 % of PV span with the same noise rule on
/// the SP step. The direction is towards the side with more room. Wait:
/// Integrating models use 5 % (there is no static gain for the noise
/// rule). θ + 4τ for a first-order model (98 % of the final value), θ + 4(τ1 + τ2)
/// for second order, and for integrating models θ + 4τ plus the time for
/// the ramp to cover 5 noise bands.
pub fn suggest(i: &StepInputs) -> StepSuggestion {
    let mut notes = Vec::new();
    let band = 6.0 * i.noise_sigma.max(0.0);
    let (min, max) = match i.kind {
        TestKind::OpenLoop => (3.0, 10.0),
        TestKind::ClosedLoop => (2.0, 10.0),
    };
    let gain = match (i.kind, i.model) {
        (TestKind::OpenLoop, Some(m)) => m.static_gain().map(f64::abs),
        (TestKind::ClosedLoop, _) => Some(1.0),
        _ => None,
    };
    let mut size = match gain {
        Some(k) if k > 0.0 => (5.0 * band / k).max(min),
        _ => {
            if i.kind == TestKind::OpenLoop {
                if i.model.is_none() {
                    notes.push("No model yet: a 5 % step is a reasonable start.".into());
                }
                5.0_f64.max(min)
            } else {
                min
            }
        }
    };
    if size > max {
        notes.push(format!(
            "The noise would need a {size:.1} % step to stand out; the step is capped at {max:.0} %. Repeat the test or use a doublet to average."
        ));
        size = max;
    }
    let room_up = i.hi_pct - i.now_pct;
    let room_down = i.now_pct - i.lo_pct;
    let direction = if room_up >= room_down { 1.0 } else { -1.0 };
    let room = room_up.max(room_down);
    if room < size {
        notes.push(format!(
            "Only {room:.1} % of room inside the safe range; the step is reduced to fit."
        ));
        size = room.max(0.0);
    }
    let wait_s = i.model.map(|m| match *m {
        ProcessModel::Fopdt { tau, theta, .. } => theta.get() + 4.0 * tau.get(),
        ProcessModel::Sopdt {
            tau1, tau2, theta, ..
        } => theta.get() + 4.0 * (tau1.get() + tau2.get()),
        ProcessModel::Ipdt { ki, theta } => {
            theta.get() + 5.0 * band / (ki.get().abs() * size).max(1e-9)
        }
        ProcessModel::IpdtLag { ki, tau, theta } => {
            theta.get() + 4.0 * tau.get() + 5.0 * band / (ki.get().abs() * size).max(1e-9)
        }
    });
    if i.model.is_some_and(|m| m.is_integrating()) && i.kind == TestKind::OpenLoop {
        notes.push(
            "The PV keeps ramping while the step is in: step back before it reaches a limit."
                .into(),
        );
    }
    StepSuggestion {
        kind: i.kind,
        size_pct: size,
        direction,
        target_pct: i.now_pct + direction * size,
        wait_s,
        doublet: i.kind == TestKind::OpenLoop,
        notes,
    }
}

/// The spread of process gains between tests.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GainSpread {
    /// Smallest gain (%/% or %/s/% for integrating models).
    pub min: f64,
    /// Largest gain.
    pub max: f64,
    /// Largest deviation from the mean, % of the mean.
    pub deviation_pct: f64,
    /// Whether the deviation exceeds the threshold.
    pub nonlinear: bool,
}

/// Compares the gains of models from several tests (SPEC §10): if any
/// differs from the mean by more than `threshold_pct` (default 25 %), the
/// process is nonlinear over the range tested; tune for the worst case or
/// consider gain scheduling. `None` with fewer than two models or mixed
/// self-regulating and integrating models.
pub fn gain_spread(models: &[ProcessModel], threshold_pct: f64) -> Option<GainSpread> {
    if models.len() < 2 {
        return None;
    }
    let integrating = models[0].is_integrating();
    if models.iter().any(|m| m.is_integrating() != integrating) {
        return None;
    }
    let gains: Vec<f64> = models
        .iter()
        .map(|m| match *m {
            ProcessModel::Fopdt { k, .. } | ProcessModel::Sopdt { k, .. } => k.get(),
            ProcessModel::Ipdt { ki, .. } | ProcessModel::IpdtLag { ki, .. } => ki.get(),
        })
        .collect();
    let mean = gains.iter().sum::<f64>() / gains.len() as f64;
    if mean == 0.0 {
        return None;
    }
    let dev = gains
        .iter()
        .map(|g| ((g - mean) / mean).abs())
        .fold(0.0_f64, f64::max)
        * 100.0;
    Some(GainSpread {
        min: gains.iter().copied().fold(f64::INFINITY, f64::min),
        max: gains.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        deviation_pct: dev,
        nonlinear: dev > threshold_pct,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use approx::assert_abs_diff_eq;
    use lt_core::units::{IntegratingGain, PercentPerPercent, Seconds};

    fn fopdt(k: f64) -> ProcessModel {
        ProcessModel::Fopdt {
            k: PercentPerPercent::new(k),
            tau: Seconds::new(20.0),
            theta: Seconds::new(3.0),
        }
    }

    #[test]
    fn step_size_follows_the_noise_rule() {
        // σ = 0.2 % → band 1.2 %; K = 1.5 → Δu = 5·1.2/1.5 = 4 %.
        let m = fopdt(1.5);
        let s = suggest(&StepInputs {
            kind: TestKind::OpenLoop,
            now_pct: 70.0,
            lo_pct: 10.0,
            hi_pct: 90.0,
            noise_sigma: 0.2,
            model: Some(&m),
        });
        assert_abs_diff_eq!(s.size_pct, 4.0, epsilon = 1e-9);
        assert_eq!(s.direction, -1.0); // more room below
        assert_abs_diff_eq!(s.target_pct, 66.0, epsilon = 1e-9);
        assert_abs_diff_eq!(s.wait_s.unwrap(), 83.0, epsilon = 1e-9);
        assert!(s.doublet);
        // Very noisy: capped at 10 % with a note.
        let s = suggest(&StepInputs {
            noise_sigma: 2.0,
            ..StepInputs {
                kind: TestKind::OpenLoop,
                now_pct: 50.0,
                lo_pct: 0.0,
                hi_pct: 100.0,
                noise_sigma: 0.0,
                model: Some(&m),
            }
        });
        assert_eq!(s.size_pct, 10.0);
        assert!(!s.notes.is_empty());
    }

    #[test]
    fn integrating_wait_covers_the_ramp() {
        // ki = 0.01 %/s per %, 5 % step, band 1.2 %: 6 %/0.05 = 120 s, + θ 2.
        let m = ProcessModel::Ipdt {
            ki: IntegratingGain::new(0.01),
            theta: Seconds::new(2.0),
        };
        let s = suggest(&StepInputs {
            kind: TestKind::OpenLoop,
            now_pct: 50.0,
            lo_pct: 0.0,
            hi_pct: 100.0,
            noise_sigma: 0.2,
            model: Some(&m),
        });
        assert_abs_diff_eq!(s.size_pct, 5.0); // integrating: the default 5 %
        assert_abs_diff_eq!(s.wait_s.unwrap(), 2.0 + 6.0 / 0.05, epsilon = 1e-6);
    }

    #[test]
    fn gain_spread_flags_nonlinearity() {
        let s = gain_spread(&[fopdt(1.0), fopdt(1.1), fopdt(1.6)], 25.0).unwrap();
        // Mean 1.2333: 1.6 is 29.7 % above.
        assert!(s.nonlinear);
        assert_abs_diff_eq!(s.deviation_pct, 29.73, epsilon = 0.01);
        assert!(
            !gain_spread(&[fopdt(1.0), fopdt(1.1)], 25.0)
                .unwrap()
                .nonlinear
        );
        assert!(gain_spread(&[fopdt(1.0)], 25.0).is_none());
    }
}
