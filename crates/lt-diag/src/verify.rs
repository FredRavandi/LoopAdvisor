//! Verify after a change (SPEC §15): compare the response recorded after
//! the engineer applied new gains with the response the tuning screen
//! predicted, and compare loop KPIs before and after.
//!
//! # Response comparison
//!
//! Inputs are the recorded PV around one setpoint step and the predicted PV
//! from a what-if run of the identified model with the *applied* gains, for
//! the same step size. Both are normalised by the step size, so that a
//! perfect response rises from 0 to 1:
//!
//! ```text
//! z_a(τ) = (PV(t_step + τ) − PV_before) / Δ        recorded
//! z_p(τ) = (PV_pred(τ) − PV_pred(0)) / Δ           predicted
//! ```
//!
//! where Δ is the setpoint step (% of span) and PV_before the mean of the 10
//! samples before the step. The error measure is the normalised RMS error
//! with the measurement noise removed:
//!
//! ```text
//! NRMSE = sqrt( max(0, mean_j (z_a(τ_j) − z_p(τ_j))² − (σ/Δ)²) )
//! ```
//!
//! The noise variance σ² is subtracted because the recorded PV carries noise
//! the noise-free prediction does not (E[(a − p)²] = bias² + σ²). σ is the
//! robust noise estimate of the PV before the step ([`noise_sigma`]).
//!
//! # Verdict
//!
//! To tell a loop that is merely faster or slower from one whose shape is
//! wrong, the prediction is also fitted with a single time scale s:
//! z_p(τ / s), searched on a logarithmic grid from 1/4 to 4. s > 1 means the
//! recorded response is slower than predicted. The rules, in order:
//!
//! 1. s outside [1/`speed_ratio`, `speed_ratio`] (and inside the search
//!    range), the scaled NRMSE below `nrmse_poor`, and the scaling removing
//!    at least half of `nrmse_good` from the error: **faster** or
//!    **slower** than predicted.
//! 2. NRMSE above `nrmse_good` and the overshoot differing from the
//!    prediction by `overshoot_diff_pct` points of the step or more: **model
//!    mismatch** (a different shape, as when the gains in the controller are
//!    not the ones assumed).
//! 3. NRMSE ≤ `nrmse_good`: **as predicted**.
//! 4. NRMSE < `nrmse_poor`: **as predicted**, with low confidence.
//! 5. Otherwise: **model mismatch**.
//!
//! Overshoot and settling time are taken from 5-point moving averages of both
//! responses. The recorded overshoot ignores what noise alone could produce
//! (twice σ/Δ/√5), so a noisy flat response does not show an overshoot.
//!
//! The comparison runs from the step to twice the time the prediction needs
//! to settle (±5 % of the step, or 3σ if larger), so that the long settled
//! tail, where every response agrees, does not dilute the error.
//!
//! If the step is smaller than `min_step_to_noise` times the noise σ, or
//! there is too little data, the verdict is **inconclusive**.
//!
//! The thresholds are engineering judgement, not literature values; they
//! have not been validated on field data (recorded in DECISIONS).
//!
//! # KPIs
//!
//! [`kpis`] summarises a window of one loop: mean absolute error and σ of
//! the control error and σ of the PV (% of span, over the longest automatic
//! stretch), σ and travel of the CV, overshoot and settling of the setpoint
//! steps in it, and the health score. [`rows`] lines two windows up for a
//! before-and-after table.
//!
//! Pure maths: no I/O, no threads, no global state.

use crate::basic::{noise_sigma, travel};
use crate::health::diagnose;
use crate::input::{DiagThresholds, LoopData, PrepareError, Prepared};
use crate::performance::step_responses;
use crate::signal::{mean, std_dev};
use serde::{Deserialize, Serialize};

/// Thresholds for the verdict (`[verify]` in `settings.toml`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VerifyThresholds {
    /// NRMSE up to this value counts as "as predicted" (fraction of the step).
    pub nrmse_good: f64,
    /// NRMSE from this value on counts as "model mismatch".
    pub nrmse_poor: f64,
    /// Time-scale factor beyond which the response is "faster" or "slower".
    pub speed_ratio: f64,
    /// Smallest step, in noise σ, that can verify anything.
    pub min_step_to_noise: f64,
    /// Difference in overshoot (percentage points of the step) that marks a
    /// different response shape even when the NRMSE is moderate.
    pub overshoot_diff_pct: f64,
}

impl Default for VerifyThresholds {
    fn default() -> Self {
        Self {
            nrmse_good: 0.15,
            nrmse_poor: 0.35,
            speed_ratio: 1.3,
            min_step_to_noise: 5.0,
            overshoot_diff_pct: 20.0,
        }
    }
}

impl VerifyThresholds {
    /// Replaces values a hand-edited settings file could make unusable with
    /// the defaults: every value must be finite and positive, `nrmse_good`
    /// must be below `nrmse_poor` and `speed_ratio` above 1.
    pub fn sanitised(self) -> Self {
        let d = Self::default();
        let ok = |v: f64| v.is_finite() && v > 0.0;
        let mut t = Self {
            nrmse_good: if ok(self.nrmse_good) {
                self.nrmse_good
            } else {
                d.nrmse_good
            },
            nrmse_poor: if ok(self.nrmse_poor) {
                self.nrmse_poor
            } else {
                d.nrmse_poor
            },
            speed_ratio: if ok(self.speed_ratio) && self.speed_ratio > 1.0 {
                self.speed_ratio
            } else {
                d.speed_ratio
            },
            min_step_to_noise: if ok(self.min_step_to_noise) {
                self.min_step_to_noise
            } else {
                d.min_step_to_noise
            },
            overshoot_diff_pct: if ok(self.overshoot_diff_pct) {
                self.overshoot_diff_pct
            } else {
                d.overshoot_diff_pct
            },
        };
        if t.nrmse_good >= t.nrmse_poor {
            t.nrmse_good = d.nrmse_good;
            t.nrmse_poor = d.nrmse_poor;
        }
        t
    }
}

/// The outcome of the comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Verdict {
    /// The recorded response matches the prediction.
    AsPredicted,
    /// Same shape, faster than predicted.
    Faster,
    /// Same shape, slower than predicted.
    Slower,
    /// The shape differs: the model does not describe the loop.
    ModelMismatch,
    /// The data cannot tell.
    Inconclusive,
}

impl Verdict {
    /// Short label for screens and reports.
    pub fn label(self) -> &'static str {
        match self {
            Verdict::AsPredicted => "As predicted",
            Verdict::Faster => "Faster than predicted",
            Verdict::Slower => "Slower than predicted",
            Verdict::ModelMismatch => "Model mismatch",
            Verdict::Inconclusive => "Inconclusive",
        }
    }

    /// What to do next.
    pub fn advice(self) -> &'static str {
        match self {
            Verdict::AsPredicted => {
                "The model describes this loop at this operating point. Keep the new tuning and check it again after a process change."
            }
            Verdict::Faster => {
                "The loop responds faster than the model predicted. Check that the gains entered here are the ones in the controller. If they are, the process may be faster or have more gain than the model says: repeat the step test at this operating point and re-identify before tuning further."
            }
            Verdict::Slower => {
                "The loop responds slower than the model predicted. Check that the gains entered here are the ones in the controller and that nothing limits the output (rate limit, clamp, manual mode). If they are right, the process may be slower or have less gain than the model says: repeat the step test and re-identify."
            }
            Verdict::ModelMismatch => {
                "The response has a different shape from the prediction, so the model is wrong for this loop (nonlinearity, a different operating point, valve problems or an interacting loop). Do not tune further from this model. Run the Health checks, then repeat the step test at this operating point."
            }
            Verdict::Inconclusive => {
                "The recorded step cannot confirm or reject the prediction. Make a larger setpoint step (at least the minimum shown) with a quiet process, and capture it again."
            }
        }
    }
}

/// How far the verdict can be trusted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Confidence {
    /// Large step, clear result.
    High,
    /// Moderate deviation or a modest step.
    Medium,
    /// Borderline.
    Low,
}

impl Confidence {
    /// Label for screens and reports.
    pub fn label(self) -> &'static str {
        match self {
            Confidence::High => "high",
            Confidence::Medium => "medium",
            Confidence::Low => "low",
        }
    }
}

/// A setpoint step found in a recording.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct StepAt {
    /// Index of the first sample with the new setpoint.
    pub index: usize,
    /// Time of that sample, seconds.
    pub t: f64,
    /// Step size, % of PV span (signed).
    pub size: f64,
}

/// The first setpoint change of at least `min_pct` (% of span) between two
/// consecutive samples. Changes of the setpoint over several samples (a
/// ramp) are not steps. `None` if there is none.
pub fn find_sp_step(t: &[f64], sp: &[f64], min_pct: f64) -> Option<StepAt> {
    sp.windows(2)
        .zip(t.iter().skip(1))
        .enumerate()
        .find_map(|(i, (w, t1))| {
            let d = w[1] - w[0];
            (d.abs() >= min_pct).then_some(StepAt {
                index: i + 1,
                t: *t1,
                size: d,
            })
        })
}

/// The end of the response window that starts at the step `at`: the first
/// later sample whose setpoint differs from the new setpoint by more than a
/// tenth of the step (a further setpoint change), or the end of the data.
pub fn response_end(sp: &[f64], at: &StepAt) -> usize {
    let target = sp[at.index.min(sp.len() - 1)];
    (at.index..sp.len())
        .find(|j| (sp[*j] - target).abs() > 0.1 * at.size.abs())
        .unwrap_or(sp.len())
}

/// The recorded response to one setpoint step.
#[derive(Debug, Clone, Copy)]
pub struct Recorded<'a> {
    /// Sample times, seconds, increasing. The window starts before the step
    /// and ends at the next setpoint change or the end of the data.
    pub t: &'a [f64],
    /// PV, % of PV span.
    pub pv: &'a [f64],
    /// Time of the first sample with the new setpoint, seconds.
    pub t_step: f64,
    /// Setpoint step, % of PV span (signed).
    pub size: f64,
}

/// The predicted response to the same step.
#[derive(Debug, Clone, Copy)]
pub struct Predicted<'a> {
    /// Sample period of the prediction, seconds.
    pub dt: f64,
    /// Predicted PV, % of PV span; index 0 is the first sample with the new
    /// setpoint.
    pub pv: &'a [f64],
}

/// Numbers and verdict of one comparison.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VerifyResult {
    /// The verdict.
    pub verdict: Verdict,
    /// Confidence in it.
    pub confidence: Confidence,
    /// Noise-corrected NRMSE as a fraction of the step (0 when it cannot be
    /// computed).
    pub nrmse: f64,
    /// Best time scale of the prediction (1 = no change; above 1 the
    /// recorded response is slower).
    pub time_scale: f64,
    /// NRMSE after the time-scale fit.
    pub nrmse_scaled: f64,
    /// Step size in noise σ.
    pub step_to_noise: f64,
    /// Noise σ of the PV before the step, % of span.
    pub noise_sigma: f64,
    /// Length of the compared window, seconds.
    pub horizon_s: f64,
    /// Overshoot of the recorded response, % of the step.
    pub overshoot_recorded: f64,
    /// Overshoot of the prediction, % of the step.
    pub overshoot_predicted: f64,
    /// Settling time of the recorded response (±5 % of the step or 3σ),
    /// seconds; `None` if it did not settle in the window.
    pub settling_recorded: Option<f64>,
    /// Settling time of the prediction, seconds.
    pub settling_predicted: Option<f64>,
    /// One-sentence summary with the numbers.
    pub summary: String,
}

impl VerifyResult {
    fn inconclusive(why: impl Into<String>) -> Self {
        Self {
            verdict: Verdict::Inconclusive,
            confidence: Confidence::Low,
            nrmse: 0.0,
            time_scale: 1.0,
            nrmse_scaled: 0.0,
            step_to_noise: 0.0,
            noise_sigma: 0.0,
            horizon_s: 0.0,
            overshoot_recorded: 0.0,
            overshoot_predicted: 0.0,
            settling_recorded: None,
            settling_predicted: None,
            summary: why.into(),
        }
    }
}

/// Fewest samples before the step (for the baseline and the noise).
pub const MIN_BEFORE: usize = 20;

/// Fewest compared points after the step.
pub const MIN_AFTER: usize = 10;

/// Linear interpolation of a series with period `dt` starting at 0, held at
/// the last value past the end and at the first before the start.
fn at(pv: &[f64], dt: f64, tau: f64) -> f64 {
    let x = tau / dt;
    if x <= 0.0 {
        return pv[0];
    }
    let k = x.floor() as usize;
    if k + 1 >= pv.len() {
        return pv[pv.len() - 1];
    }
    let f = x - k as f64;
    pv[k] * (1.0 - f) + pv[k + 1] * f
}

/// Centred moving average over up to 5 points (fewer at the ends). Used for
/// the overshoot and the settling time, which a single noisy sample would
/// otherwise decide; the NRMSE is noise-corrected and uses the raw data.
fn smooth5(z: &[f64]) -> Vec<f64> {
    (0..z.len())
        .map(|i| {
            let (a, b) = (i.saturating_sub(2), (i + 3).min(z.len()));
            z[a..b].iter().sum::<f64>() / (b - a) as f64
        })
        .collect()
}

/// Settling time of a normalised response z(τ) (target 1): the time after
/// which |z − 1| stays within `band`; `None` if it is still outside in the
/// last tenth of the window.
fn settling(tau: &[f64], z: &[f64], band: f64) -> Option<f64> {
    let last_out = z.iter().rposition(|v| (v - 1.0).abs() > band);
    match last_out {
        None => Some(0.0),
        Some(j) if j + 1 < z.len() && (j as f64) < 0.9 * z.len() as f64 => Some(tau[j + 1]),
        Some(_) => None,
    }
}

/// Compares the recorded response with the prediction. See the module
/// documentation for the measure and the verdict rules.
pub fn compare(rec: &Recorded, pred: &Predicted, th: &VerifyThresholds) -> VerifyResult {
    let th = th.sanitised();
    if rec.t.len() != rec.pv.len()
        || pred.pv.len() < 20
        || !(pred.dt.is_finite() && pred.dt > 0.0)
        || !(rec.size.is_finite() && rec.size.abs() > 0.0)
        || rec.pv.iter().chain(pred.pv).any(|v| !v.is_finite())
    {
        return VerifyResult::inconclusive("The recorded or predicted response is not usable.");
    }
    let i0 = rec.t.partition_point(|t| *t < rec.t_step - 1e-9);
    if i0 < MIN_BEFORE {
        return VerifyResult::inconclusive(format!(
            "Only {i0} samples before the step; at least {MIN_BEFORE} are needed for the baseline and the noise."
        ));
    }
    let before = &rec.pv[i0.saturating_sub(60)..i0];
    let base = mean(&before[before.len().saturating_sub(10)..]);
    let sigma = noise_sigma(before);
    let size = rec.size;
    let step_to_noise = size.abs() / sigma.max(1e-9);
    let p0 = pred.pv[0];
    let band = (0.05_f64).max(3.0 * sigma / size.abs());
    // Compared window: from the step to twice the time the prediction needs
    // to settle (so that the long settled tail does not dilute the error),
    // limited to the recorded data and the prediction.
    let t_last = rec.t[rec.t.len() - 1] - rec.t_step;
    let pred_len = (pred.pv.len() - 1) as f64 * pred.dt;
    let tau_p: Vec<f64> = (0..pred.pv.len()).map(|k| k as f64 * pred.dt).collect();
    let zp_full: Vec<f64> = pred.pv.iter().map(|v| (v - p0) / size).collect();
    let horizon = t_last.min(match settling(&tau_p, &zp_full, band) {
        Some(ts) => (2.0 * ts).max(30.0 * pred.dt).min(pred_len),
        None => pred_len,
    });
    let tau: Vec<f64> = rec.t[i0..]
        .iter()
        .map(|t| t - rec.t_step)
        .take_while(|t| *t <= horizon + 1e-9)
        .collect();
    if tau.len() < MIN_AFTER {
        return VerifyResult::inconclusive(format!(
            "Only {} samples after the step; at least {MIN_AFTER} are needed.",
            tau.len()
        ));
    }
    let za: Vec<f64> = rec.pv[i0..i0 + tau.len()]
        .iter()
        .map(|v| (v - base) / size)
        .collect();
    let zp_at = |x: f64| (at(pred.pv, pred.dt, x) - p0) / size;
    let noise_var = (sigma / size.abs()).powi(2);
    let nrmse_for = |s: f64| {
        let mse = tau
            .iter()
            .zip(&za)
            .map(|(t, a)| (a - zp_at(t / s)).powi(2))
            .sum::<f64>()
            / tau.len() as f64;
        (mse - noise_var).max(0.0).sqrt()
    };
    let nrmse = nrmse_for(1.0);
    // Time-scale search, 81 points from 1/4 to 4 (ratio 1.0175).
    let (mut best_s, mut best) = (1.0, nrmse);
    for k in 0..=80 {
        let s = 4.0_f64.powf((k as f64 - 40.0) / 40.0);
        let v = nrmse_for(s);
        if v < best - 1e-12 {
            best = v;
            best_s = s;
        }
    }
    let zp: Vec<f64> = tau.iter().map(|t| zp_at(*t)).collect();
    // Overshoot of the smoothed responses. The recorded one ignores the part
    // that noise alone can produce: twice the σ of the 5-point average.
    let over = |z: &[f64], dead: f64| 100.0 * z.iter().fold(0.0_f64, |m, v| m.max(v - 1.0 - dead));
    let (za_s, zp_s) = (smooth5(&za), smooth5(&zp));
    let dead = 2.0 * sigma / size.abs() / 5.0_f64.sqrt();
    let (overshoot_recorded, overshoot_predicted) = (over(&za_s, dead), over(&zp_s, 0.0));
    let (settling_recorded, settling_predicted) =
        (settling(&tau, &za_s, band), settling(&tau, &zp_s, band));

    // The time scale counts only if it is clearly off, not at the end of the
    // search range (no fit), and explains a real part of the error.
    let scale_off = (best_s >= th.speed_ratio || best_s <= 1.0 / th.speed_ratio)
        && best_s > 0.26
        && best_s < 3.9;
    let material = nrmse - best >= 0.5 * th.nrmse_good;
    let (verdict, confidence) = if step_to_noise < th.min_step_to_noise {
        (Verdict::Inconclusive, Confidence::Low)
    } else if scale_off && material && best < th.nrmse_poor {
        let c = if best <= th.nrmse_good {
            Confidence::Medium
        } else {
            Confidence::Low
        };
        (
            if best_s > 1.0 {
                Verdict::Slower
            } else {
                Verdict::Faster
            },
            c,
        )
    } else if nrmse > th.nrmse_good
        && (overshoot_recorded - overshoot_predicted).abs() >= th.overshoot_diff_pct
    {
        (Verdict::ModelMismatch, Confidence::Medium)
    } else if nrmse <= th.nrmse_good {
        let c = if step_to_noise >= 2.0 * th.min_step_to_noise {
            Confidence::High
        } else {
            Confidence::Medium
        };
        (Verdict::AsPredicted, c)
    } else if nrmse < th.nrmse_poor {
        (Verdict::AsPredicted, Confidence::Low)
    } else {
        (Verdict::ModelMismatch, Confidence::Medium)
    };
    let summary = match verdict {
        Verdict::Inconclusive => format!(
            "The step is {step_to_noise:.1} times the noise σ ({sigma:.3} %); at least {:.0} times is needed.",
            th.min_step_to_noise
        ),
        Verdict::AsPredicted => format!(
            "NRMSE {nrmse:.2} of the step over {horizon:.0} s (limit {:.2} for \"as predicted\").",
            th.nrmse_good
        ),
        Verdict::Faster | Verdict::Slower => format!(
            "NRMSE {nrmse:.2}; the prediction fits with a time scale of {best_s:.2} (NRMSE {best:.2}), so the recorded response is about {:.1} times {}.",
            if best_s > 1.0 { best_s } else { 1.0 / best_s },
            if best_s > 1.0 { "slower" } else { "faster" }
        ),
        Verdict::ModelMismatch => format!(
            "NRMSE {nrmse:.2} (limit {:.2}) and no time scale fixes it (best {best:.2} at {best_s:.2}).",
            th.nrmse_poor
        ),
    };
    VerifyResult {
        verdict,
        confidence,
        nrmse,
        time_scale: best_s,
        nrmse_scaled: best,
        step_to_noise,
        noise_sigma: sigma,
        horizon_s: horizon,
        overshoot_recorded,
        overshoot_predicted,
        settling_recorded,
        settling_predicted,
        summary,
    }
}

/// KPIs of one window of one loop.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Kpis {
    /// Length of the automatic stretch the values come from, seconds.
    pub duration_s: f64,
    /// Mean absolute control error, % of PV span.
    pub mean_abs_error: f64,
    /// σ of the control error, % of PV span.
    pub error_sigma: f64,
    /// σ of the PV, % of PV span (includes setpoint moves in the window).
    pub pv_sigma: f64,
    /// σ of the CV, % of CV span.
    pub cv_sigma: f64,
    /// CV travel per hour, % of CV span per hour (hysteresis band from
    /// `travel_band_pct`).
    pub cv_travel_pct_h: f64,
    /// CV direction reversals per hour.
    pub reversals_per_h: f64,
    /// Worst overshoot of the setpoint steps in the window, % of the step.
    pub overshoot_pct: Option<f64>,
    /// Longest settling time of the setpoint steps in the window, seconds;
    /// `None` if there is no step or one did not settle.
    pub settling_s: Option<f64>,
    /// Health score, 0 to 100.
    pub health: Option<f64>,
}

/// KPIs of one window. Fails if the data cannot be prepared or has fewer
/// than 20 samples in automatic.
pub fn kpis(d: &LoopData, th: &DiagThresholds) -> Result<Kpis, PrepareError> {
    let p = Prepared::new(d)?;
    let r = p.auto.clone();
    if r.len() < 20 {
        return Err(PrepareError::Invalid("fewer than 20 samples in automatic"));
    }
    let e = &p.e[r.clone()];
    let hours = r.len() as f64 * p.dt / 3600.0;
    let (trav, rev) = travel(&p.cv[r.clone()], th.travel_band_pct);
    let steps = step_responses(&p, None);
    let overshoot_pct = steps.iter().map(|s| s.overshoot_pct).reduce(f64::max);
    let settling_s = if steps.is_empty() || steps.iter().any(|s| s.settling_s.is_none()) {
        None
    } else {
        steps.iter().filter_map(|s| s.settling_s).reduce(f64::max)
    };
    let health = diagnose(&[*d], th).loops.first().map(|l| l.score);
    Ok(Kpis {
        duration_s: r.len() as f64 * p.dt,
        mean_abs_error: e.iter().map(|v| v.abs()).sum::<f64>() / e.len() as f64,
        error_sigma: std_dev(e),
        pv_sigma: std_dev(&p.pv[r.clone()]),
        cv_sigma: std_dev(&p.cv[r]),
        cv_travel_pct_h: trav / hours,
        reversals_per_h: rev as f64 / hours,
        overshoot_pct,
        settling_s,
        health,
    })
}

/// One row of the before-and-after table.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KpiRow {
    /// Name.
    pub label: String,
    /// Unit.
    pub unit: String,
    /// Value before the change.
    pub before: Option<f64>,
    /// Value after the change.
    pub after: Option<f64>,
    /// Whether a smaller value is better.
    pub lower_is_better: bool,
}

impl KpiRow {
    /// Whether the change is an improvement (`Some(true)`), a worsening
    /// (`Some(false)`) or too small to call (less than 5 % of the larger
    /// value, or a value missing).
    pub fn improved(&self) -> Option<bool> {
        let (b, a) = (self.before?, self.after?);
        let scale = b.abs().max(a.abs());
        if scale <= 0.0 || (a - b).abs() < 0.05 * scale {
            return None;
        }
        Some((a < b) == self.lower_is_better)
    }
}

/// The before-and-after table.
pub fn rows(before: &Kpis, after: &Kpis) -> Vec<KpiRow> {
    let row = |label: &str, unit: &str, b: Option<f64>, a: Option<f64>, lower_is_better| KpiRow {
        label: label.into(),
        unit: unit.into(),
        before: b,
        after: a,
        lower_is_better,
    };
    vec![
        row(
            "Mean absolute error",
            "%",
            Some(before.mean_abs_error),
            Some(after.mean_abs_error),
            true,
        ),
        row(
            "Error σ",
            "%",
            Some(before.error_sigma),
            Some(after.error_sigma),
            true,
        ),
        row(
            "PV variability (σ)",
            "%",
            Some(before.pv_sigma),
            Some(after.pv_sigma),
            true,
        ),
        row(
            "CV σ",
            "%",
            Some(before.cv_sigma),
            Some(after.cv_sigma),
            true,
        ),
        row(
            "CV travel",
            "% per h",
            Some(before.cv_travel_pct_h),
            Some(after.cv_travel_pct_h),
            true,
        ),
        row(
            "CV reversals",
            "per h",
            Some(before.reversals_per_h),
            Some(after.reversals_per_h),
            true,
        ),
        row(
            "Overshoot",
            "% of step",
            before.overshoot_pct,
            after.overshoot_pct,
            true,
        ),
        row(
            "Settling time",
            "s",
            before.settling_s,
            after.settling_s,
            true,
        ),
        row("Health score", "of 100", before.health, after.health, false),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::testutil::Owned;

    /// Seeded noise: xorshift64 mapped to a sum of 12 uniforms (σ ≈ 1).
    struct Noise(u64);
    impl Noise {
        fn next(&mut self) -> f64 {
            let mut s = 0.0;
            for _ in 0..12 {
                self.0 ^= self.0 << 13;
                self.0 ^= self.0 >> 7;
                self.0 ^= self.0 << 17;
                s += (self.0 >> 11) as f64 / (1u64 << 53) as f64;
            }
            s - 6.0
        }
    }

    const DT: f64 = 1.0;
    const STEP: f64 = 5.0;

    /// Recorded window: 60 samples at 50 %, then a step of 5 % at t = 60 s
    /// with response `z(τ)`, plus noise of σ.
    fn record(z: impl Fn(f64) -> f64, sigma: f64, seed: u64) -> (Vec<f64>, Vec<f64>) {
        let mut n = Noise(seed);
        let t: Vec<f64> = (0..360).map(|i| i as f64 * DT).collect();
        let pv = t
            .iter()
            .map(|t| {
                let base = if *t < 60.0 { 0.0 } else { z(t - 60.0) };
                50.0 + STEP * base + sigma * n.next()
            })
            .collect();
        (t, pv)
    }

    fn predict(z: impl Fn(f64) -> f64) -> Vec<f64> {
        (0..400).map(|k| 50.0 + STEP * z(k as f64 * DT)).collect()
    }

    fn first_order(t_c: f64) -> impl Fn(f64) -> f64 {
        move |tau| 1.0 - (-(tau / t_c)).exp()
    }

    fn run(z_actual: impl Fn(f64) -> f64, sigma: f64) -> VerifyResult {
        let (t, pv) = record(z_actual, sigma, 7);
        let pred = predict(first_order(20.0));
        compare(
            &Recorded {
                t: &t,
                pv: &pv,
                t_step: 60.0,
                size: STEP,
            },
            &Predicted { dt: DT, pv: &pred },
            &VerifyThresholds::default(),
        )
    }

    #[test]
    fn matching_response_is_as_predicted() {
        let r = run(first_order(20.0), 0.05);
        assert_eq!(r.verdict, Verdict::AsPredicted, "{r:?}");
        assert!(r.nrmse < 0.05, "{}", r.nrmse);
        assert!((r.time_scale - 1.0).abs() < 0.1, "{}", r.time_scale);
        assert_eq!(r.confidence, Confidence::High);
    }

    #[test]
    fn noise_alone_gives_neither_overshoot_nor_an_unsettled_response() {
        // First-order response, no overshoot, σ = 0.15 % on a 5 % step.
        for seed in 1..6 {
            let (t, pv) = record(first_order(20.0), 0.15, seed);
            let pred = predict(first_order(20.0));
            let r = compare(
                &Recorded {
                    t: &t,
                    pv: &pv,
                    t_step: 60.0,
                    size: STEP,
                },
                &Predicted { dt: DT, pv: &pred },
                &VerifyThresholds::default(),
            );
            assert!(
                r.overshoot_recorded < 2.0,
                "seed {seed}: {}",
                r.overshoot_recorded
            );
            assert!(r.settling_recorded.is_some(), "seed {seed}: {r:?}");
        }
    }

    #[test]
    fn noise_floor_is_not_counted_as_error() {
        // σ = 0.4 % on a 5 % step: the raw RMS difference is about 0.08 of
        // the step, the noise-corrected NRMSE must be close to zero.
        let r = run(first_order(20.0), 0.4);
        assert_eq!(r.verdict, Verdict::AsPredicted, "{r:?}");
        assert!(r.nrmse < 0.08, "{}", r.nrmse);
        assert!((r.noise_sigma - 0.4).abs() < 0.08, "{}", r.noise_sigma);
    }

    #[test]
    fn slower_response_gives_slower_with_the_time_scale() {
        let r = run(first_order(40.0), 0.05);
        assert_eq!(r.verdict, Verdict::Slower, "{r:?}");
        assert!((r.time_scale - 2.0).abs() < 0.15, "{}", r.time_scale);
        assert!(r.nrmse_scaled < 0.05);
    }

    #[test]
    fn finds_the_first_step_and_the_end_of_its_response() {
        let t: Vec<f64> = (0..30).map(f64::from).collect();
        let mut sp = vec![50.0; 30];
        sp[10..].iter_mut().for_each(|v| *v = 54.0);
        sp[25..].iter_mut().for_each(|v| *v = 49.0);
        let at = find_sp_step(&t, &sp, 1.0).unwrap();
        assert_eq!((at.index, at.t, at.size), (10, 10.0, 4.0));
        assert_eq!(response_end(&sp, &at), 25);
        // A ramp of 0.5 % per sample is no step at a 1 % threshold.
        let ramp: Vec<f64> = (0..30).map(|i| 50.0 + 0.5 * f64::from(i)).collect();
        assert!(find_sp_step(&t, &ramp, 1.0).is_none());
        assert_eq!(
            response_end(
                &ramp[..12],
                &StepAt {
                    index: 11,
                    t: 11.0,
                    size: 0.5
                }
            ),
            12
        );
    }

    #[test]
    fn small_timing_difference_is_accepted() {
        // 15 % slower is inside the speed ratio: as predicted.
        let r = run(first_order(23.0), 0.05);
        assert_eq!(r.verdict, Verdict::AsPredicted, "{r:?}");
    }

    #[test]
    fn faster_response_gives_faster() {
        let r = run(first_order(10.0), 0.05);
        assert_eq!(r.verdict, Verdict::Faster, "{r:?}");
        assert!((r.time_scale - 0.5).abs() < 0.05, "{}", r.time_scale);
    }

    #[test]
    fn wrong_shape_is_a_model_mismatch() {
        // A lightly damped oscillation around the target: no time scale of
        // a first-order rise fits it.
        let osc = |tau: f64| {
            1.0 - (-(tau / 60.0)).exp() * (tau * 2.0 * std::f64::consts::PI / 25.0).cos()
        };
        let r = run(osc, 0.05);
        assert_eq!(r.verdict, Verdict::ModelMismatch, "{r:?}");
        assert!(r.overshoot_recorded > r.overshoot_predicted + 20.0);
    }

    #[test]
    fn small_step_in_noise_is_inconclusive() {
        let r = run(first_order(20.0), 1.5);
        assert_eq!(r.verdict, Verdict::Inconclusive, "{r:?}");
        assert!(r.step_to_noise < 5.0);
    }

    #[test]
    fn too_little_data_is_inconclusive() {
        let (t, pv) = record(first_order(20.0), 0.05, 1);
        let pred = predict(first_order(20.0));
        let r = compare(
            &Recorded {
                t: &t[45..],
                pv: &pv[45..],
                t_step: 60.0,
                size: STEP,
            },
            &Predicted { dt: DT, pv: &pred },
            &VerifyThresholds::default(),
        );
        assert_eq!(r.verdict, Verdict::Inconclusive);
        assert!(r.summary.contains("before the step"), "{}", r.summary);
        // Not usable input.
        let r = compare(
            &Recorded {
                t: &t,
                pv: &pv,
                t_step: 60.0,
                size: 0.0,
            },
            &Predicted { dt: DT, pv: &pred },
            &VerifyThresholds::default(),
        );
        assert_eq!(r.verdict, Verdict::Inconclusive);
    }

    #[test]
    fn thresholds_are_sanitised() {
        let bad = VerifyThresholds {
            nrmse_good: f64::NAN,
            nrmse_poor: -1.0,
            speed_ratio: 0.5,
            min_step_to_noise: 0.0,
            overshoot_diff_pct: -3.0,
        };
        assert_eq!(bad.sanitised(), VerifyThresholds::default());
        let swapped = VerifyThresholds {
            nrmse_good: 0.5,
            nrmse_poor: 0.2,
            ..VerifyThresholds::default()
        };
        let s = swapped.sanitised();
        assert!(s.nrmse_good < s.nrmse_poor);
    }

    /// 1 s samples, SP 50 with a 5 % step at 600 s; the PV rings with the
    /// given relative amplitude of 8 % of span and period `period` s.
    fn window(ring: f64, period: f64, seed: u64) -> Owned {
        let mut n = Noise(seed);
        let len = 1800;
        let mut pv = Vec::new();
        let mut sp = Vec::new();
        let mut cv = Vec::new();
        for i in 0..len {
            let t = i as f64;
            let s = if t < 600.0 { 50.0 } else { 55.0 };
            let rise = if t < 600.0 {
                0.0
            } else {
                1.0 - (-(t - 600.0) / 15.0).exp()
            };
            let w = 2.0 * std::f64::consts::PI / period;
            pv.push(50.0 + 5.0 * rise + ring * (w * t).sin() + 0.1 * n.next());
            sp.push(s);
            cv.push(50.0 + 2.0 * rise + 0.5 * ring * (w * t + 0.5).sin());
        }
        let mut o = Owned::new(pv, cv);
        o.sp = sp;
        o
    }

    #[test]
    fn retuning_that_removes_an_oscillation_improves_the_kpis() {
        let th = DiagThresholds::default();
        let (b, a) = (window(4.0, 60.0, 3), window(0.0, 60.0, 4));
        let kb = kpis(&b.data(), &th).unwrap();
        let ka = kpis(&a.data(), &th).unwrap();
        assert!(ka.error_sigma < 0.5 * kb.error_sigma, "{ka:?} {kb:?}");
        assert!(ka.cv_travel_pct_h < kb.cv_travel_pct_h);
        assert!(ka.cv_sigma < kb.cv_sigma);
        assert!(ka.health.unwrap() >= kb.health.unwrap());
        let table = rows(&kb, &ka);
        let find = |l: &str| table.iter().find(|r| r.label == l).unwrap();
        assert_eq!(find("Error σ").improved(), Some(true));
        assert_eq!(find("CV travel").improved(), Some(true));
        assert_eq!(table.len(), 9);
    }

    #[test]
    fn kpi_row_ignores_changes_under_five_percent() {
        let r = KpiRow {
            label: "x".into(),
            unit: String::new(),
            before: Some(1.00),
            after: Some(1.03),
            lower_is_better: true,
        };
        assert_eq!(r.improved(), None);
        let worse = KpiRow {
            after: Some(1.5),
            ..r.clone()
        };
        assert_eq!(worse.improved(), Some(false));
        let hs = KpiRow {
            lower_is_better: false,
            ..worse
        };
        assert_eq!(hs.improved(), Some(true));
        let none = KpiRow { after: None, ..r };
        assert_eq!(none.improved(), None);
    }

    #[test]
    fn kpis_need_automatic_data() {
        let o = Owned::new(vec![50.0; 10], vec![50.0; 10]);
        assert!(kpis(&o.data(), &DiagThresholds::default()).is_err());
    }

    #[test]
    fn kpis_of_a_steady_loop_are_small() {
        let mut n = Noise(9);
        let pv: Vec<f64> = (0..600).map(|_| 50.0 + 0.1 * n.next()).collect();
        let cv: Vec<f64> = (0..600).map(|_| 50.0 + 0.05 * n.next()).collect();
        let o = Owned::new(pv, cv);
        let k = kpis(&o.data(), &DiagThresholds::default()).unwrap();
        assert!(k.error_sigma < 0.2 && k.pv_sigma < 0.2, "{k:?}");
        assert!((k.duration_s - 600.0).abs() < 2.0);
        assert!(k.overshoot_pct.is_none() && k.settling_s.is_none());
    }
}
