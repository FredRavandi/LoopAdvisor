//! What the diagnostics take in, and the common preparation every check
//! shares: a uniform time grid, the mode on that grid, the longest stretch
//! in automatic, and the control error.

use lt_core::config::{ControlAction, LoopConfig, LoopMode};
use lt_sim::process::ProcessModel;
use serde::{Deserialize, Serialize};
use std::ops::Range;

/// The controller's current tuning in ideal (ISA) form, filled in by the
/// caller from the instruction gains (the conversion lives in
/// `lt-tuning::logix`).
pub use lt_sim::controller::IdealGains as CurrentGains;

/// One loop's recorded data and what is known about it. Signals are in % of
/// span (PV and SP of the PV span, CV of the CV span) and all slices have
/// the same length.
#[derive(Debug, Clone, Copy)]
pub struct LoopData<'a> {
    /// Configuration (spans, action, limits, links).
    pub config: &'a LoopConfig,
    /// Sample times, seconds, increasing.
    pub t: &'a [f64],
    /// PV, % of PV span.
    pub pv: &'a [f64],
    /// SP, % of PV span.
    pub sp: &'a [f64],
    /// CV, % of CV span.
    pub cv: &'a [f64],
    /// Mode codes ([`LoopMode::code`]), if recorded.
    pub mode: Option<&'a [f64]>,
    /// Identified process model, % per %, if any.
    pub model: Option<&'a ProcessModel>,
    /// Current tuning, if known.
    pub gains: Option<CurrentGains>,
}

/// Why the data cannot be analysed at all.
#[derive(Debug, Clone, PartialEq)]
pub enum PrepareError {
    /// Fewer samples than the minimum.
    TooShort(usize),
    /// Slices of different lengths, non-finite or non-increasing times.
    Invalid(&'static str),
}

impl std::fmt::Display for PrepareError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PrepareError::TooShort(n) => write!(f, "only {n} samples; at least 50 are needed"),
            PrepareError::Invalid(w) => write!(f, "invalid data: {w}"),
        }
    }
}

/// Fewest samples any check runs on.
pub const MIN_SAMPLES: usize = 50;

/// Largest grid built; longer records are cut to their most recent part.
pub const MAX_GRID: usize = 200_000;

/// The data on a uniform grid.
#[derive(Debug, Clone)]
pub struct Prepared {
    /// Grid period: the median sample interval, seconds.
    pub dt: f64,
    /// Raw sample intervals, seconds (for jitter and gaps).
    pub intervals: Vec<f64>,
    /// PV on the grid (zero-order hold between samples).
    pub pv: Vec<f64>,
    /// SP on the grid.
    pub sp: Vec<f64>,
    /// CV on the grid.
    pub cv: Vec<f64>,
    /// Mode on the grid (`Auto` everywhere if no mode was recorded).
    pub mode: Vec<LoopMode>,
    /// Whether a mode signal was recorded.
    pub has_mode: bool,
    /// Grid indices of the longest stretch in Auto or Cascade.
    pub auto: Range<usize>,
    /// Control error SP − PV on the grid, % of PV span.
    pub e: Vec<f64>,
    /// +1 for reverse action (CV rises when PV is below SP), −1 for direct.
    pub action_sign: f64,
}

impl Prepared {
    /// Builds the grid. Times need not be uniform: each grid point takes the
    /// last sample at or before it.
    pub fn new(d: &LoopData) -> Result<Self, PrepareError> {
        let n = d.t.len();
        if d.pv.len() != n || d.sp.len() != n || d.cv.len() != n {
            return Err(PrepareError::Invalid("signals of different lengths"));
        }
        if d.mode.is_some_and(|m| m.len() != n) {
            return Err(PrepareError::Invalid("mode of a different length"));
        }
        if n < MIN_SAMPLES {
            return Err(PrepareError::TooShort(n));
        }
        let mut intervals = Vec::with_capacity(n - 1);
        for w in d.t.windows(2) {
            let dt = w[1] - w[0];
            if !dt.is_finite() || dt <= 0.0 {
                return Err(PrepareError::Invalid("times are not increasing"));
            }
            intervals.push(dt);
        }
        if d.pv.iter().chain(d.sp).chain(d.cv).any(|v| !v.is_finite()) {
            return Err(PrepareError::Invalid("non-finite values"));
        }
        let mut sorted = intervals.clone();
        sorted.sort_by(f64::total_cmp);
        let dt = sorted[sorted.len() / 2];
        let span = d.t[n - 1] - d.t[0];
        let mut m = (span / dt).floor() as usize + 1;
        let mut t0 = d.t[0];
        if m > MAX_GRID {
            t0 = d.t[n - 1] - (MAX_GRID - 1) as f64 * dt;
            m = MAX_GRID;
        }
        let mut pv = Vec::with_capacity(m);
        let mut sp = Vec::with_capacity(m);
        let mut cv = Vec::with_capacity(m);
        let mut mode = Vec::with_capacity(m);
        let mut j = 0;
        for k in 0..m {
            let tk = t0 + k as f64 * dt + 1e-9 * dt;
            while j + 1 < n && d.t[j + 1] <= tk {
                j += 1;
            }
            pv.push(d.pv[j]);
            sp.push(d.sp[j]);
            cv.push(d.cv[j]);
            mode.push(match d.mode {
                Some(md) => LoopMode::from_code(md[j]),
                None => LoopMode::Auto,
            });
        }
        let auto = longest(&mode, |m| matches!(m, LoopMode::Auto | LoopMode::Cascade));
        let e = sp.iter().zip(&pv).map(|(s, p)| s - p).collect();
        let action_sign = match d.config.action {
            ControlAction::Reverse => 1.0,
            ControlAction::Direct => -1.0,
        };
        Ok(Self {
            dt,
            intervals,
            pv,
            sp,
            cv,
            mode,
            has_mode: d.mode.is_some(),
            auto,
            e,
            action_sign,
        })
    }

    /// Grid length.
    pub fn len(&self) -> usize {
        self.pv.len()
    }

    /// Whether the grid is empty (never, after a successful `new`).
    pub fn is_empty(&self) -> bool {
        self.pv.is_empty()
    }

    /// Length of the grid in seconds.
    pub fn duration(&self) -> f64 {
        self.len() as f64 * self.dt
    }

    /// The error over the longest automatic stretch.
    pub fn auto_error(&self) -> &[f64] {
        &self.e[self.auto.clone()]
    }
}

/// The longest run of grid points for which `pred` holds.
pub fn longest(mode: &[LoopMode], pred: impl Fn(LoopMode) -> bool) -> Range<usize> {
    let mut best = 0..0;
    let mut start = None;
    for (i, m) in mode.iter().enumerate() {
        match (pred(*m), start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                if i - s > best.len() {
                    best = s..i;
                }
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start
        && mode.len() - s > best.len()
    {
        best = s..mode.len();
    }
    best
}

/// A characteristic time of a self-regulating process: τ + θ for first
/// order and τ1 + τ2 + θ for second order. `None` for integrating models,
/// whose speed depends on the tuning rather than on the process alone, so
/// the checks that compare against it do not run for them.
pub fn response_time(m: &ProcessModel) -> Option<f64> {
    let v = match *m {
        ProcessModel::Fopdt { tau, theta, .. } => tau.get() + theta.get(),
        ProcessModel::Sopdt {
            tau1, tau2, theta, ..
        } => tau1.get() + tau2.get() + theta.get(),
        ProcessModel::Ipdt { .. } | ProcessModel::IpdtLag { .. } => return None,
    };
    (v > 0.0 && v.is_finite()).then_some(v)
}

/// Every threshold the checks use. All are configurable (SPEC §9) through
/// `settings.toml` `[diagnostics]`; the defaults are engineering judgement
/// tuned on the simulation scenarios, not values from the literature unless
/// a check's documentation says so.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DiagThresholds {
    /// Data quality: interval standard deviation / median interval.
    pub jitter_warn: f64,
    /// Data quality: as above, fail.
    pub jitter_fail: f64,
    /// An interval longer than this many median intervals is a gap.
    pub gap_factor: f64,
    /// Share of time in gaps, % (warn).
    pub gap_warn_pct: f64,
    /// Share of time in gaps, % (fail).
    pub gap_fail_pct: f64,
    /// A flatline is the PV unchanged for at least this long, seconds.
    pub flat_min_s: f64,
    /// Share of time flat, % (warn).
    pub flat_warn_pct: f64,
    /// Share of time flat, % (fail).
    pub flat_fail_pct: f64,
    /// PV quantum / noise σ (warn).
    pub quantum_warn: f64,
    /// PV quantum / noise σ (fail).
    pub quantum_fail: f64,
    /// Sample period / response time (warn).
    pub sample_warn: f64,
    /// Sample period / response time (fail).
    pub sample_fail: f64,
    /// Mode usage: time in Auto or Cascade below this, % (warn).
    pub auto_warn_pct: f64,
    /// Mode usage: as above (fail).
    pub auto_fail_pct: f64,
    /// CV within this of a limit counts as at the limit, %.
    pub limit_band_pct: f64,
    /// Time at a CV limit in automatic, % (warn).
    pub saturation_warn_pct: f64,
    /// Time at a CV limit in automatic, % (fail).
    pub saturation_fail_pct: f64,
    /// A windup episode lasts at least this long, seconds.
    pub windup_min_s: f64,
    /// Oscillation: regularity factor r above which an oscillation is
    /// regular (Thornhill, Huang and Zhang 2003 use 1).
    pub regularity: f64,
    /// Oscillation: a spectral peak must be this many times the median
    /// spectral level to be considered.
    pub peak_ratio: f64,
    /// Oscillation amplitude, % of PV span (warn).
    pub osc_warn_pct: f64,
    /// Oscillation amplitude, % of PV span (fail).
    pub osc_fail_pct: f64,
    /// Hägglund detector: acceptable error amplitude a, % of span.
    pub hagglund_a_pct: f64,
    /// Hägglund detector: load detections in the supervision time that
    /// raise an alarm (Hägglund 1995 suggests 10).
    pub hagglund_n: f64,
    /// Oscillation source: Manual amplitude / Auto amplitude above which the
    /// oscillation is external.
    pub external_ratio: f64,
    /// Horch: |r(0)| / max |r| below which the CV–PV cross-correlation is
    /// odd (stiction).
    pub horch_odd: f64,
    /// Horch: as above, above which it is even (no stiction).
    pub horch_even: f64,
    /// Horch (integrating): kurtosis of the PV second difference above
    /// which stiction is indicated.
    pub horch_kurtosis: f64,
    /// Bicoherence: NGI above which the error is non-Gaussian.
    pub ngi: f64,
    /// Bicoherence: NLI above which the error is nonlinear.
    pub nli: f64,
    /// Bicoherence: NGI above which the error counts as nonlinear whatever
    /// the NLI.
    pub ngi_strong: f64,
    /// Noise σ, % of PV span (warn).
    pub noise_warn_pct: f64,
    /// Noise σ, % of PV span (fail).
    pub noise_fail_pct: f64,
    /// CV noise σ, % of CV span (warn).
    pub cv_noise_warn_pct: f64,
    /// Overshoot after an SP step, % of the step (warn).
    pub overshoot_warn_pct: f64,
    /// Overshoot, % of the step (fail).
    pub overshoot_fail_pct: f64,
    /// Harris index below which performance is poor (warn).
    pub harris_warn: f64,
    /// Harris index (fail).
    pub harris_fail: f64,
    /// Valve travel: moves smaller than this are ignored, % of span.
    pub travel_band_pct: f64,
    /// Valve travel, % of span per hour (warn).
    pub travel_warn_pct_h: f64,
    /// Valve travel, % of span per hour (fail).
    pub travel_fail_pct_h: f64,
    /// Valve reversals per hour (warn).
    pub reversals_warn_h: f64,
    /// Cascade: inner response time / outer response time above which the
    /// inner loop is too slow.
    pub cascade_ratio: f64,
    /// Guided test: gain change between tests that signals nonlinearity, %.
    pub nonlinearity_pct: f64,
}

impl Default for DiagThresholds {
    fn default() -> Self {
        Self {
            jitter_warn: 0.10,
            jitter_fail: 0.30,
            gap_factor: 3.0,
            gap_warn_pct: 1.0,
            gap_fail_pct: 5.0,
            flat_min_s: 30.0,
            flat_warn_pct: 5.0,
            flat_fail_pct: 20.0,
            quantum_warn: 0.5,
            quantum_fail: 2.0,
            sample_warn: 0.2,
            sample_fail: 0.5,
            auto_warn_pct: 90.0,
            auto_fail_pct: 50.0,
            limit_band_pct: 0.5,
            saturation_warn_pct: 5.0,
            saturation_fail_pct: 20.0,
            windup_min_s: 30.0,
            regularity: 1.0,
            peak_ratio: 8.0,
            osc_warn_pct: 0.5,
            osc_fail_pct: 2.0,
            hagglund_a_pct: 1.0,
            hagglund_n: 10.0,
            external_ratio: 0.5,
            horch_odd: 0.55,
            horch_even: 0.75,
            horch_kurtosis: 3.0,
            ngi: 0.01,
            nli: 0.05,
            ngi_strong: 0.1,
            noise_warn_pct: 0.5,
            noise_fail_pct: 2.0,
            cv_noise_warn_pct: 1.0,
            overshoot_warn_pct: 20.0,
            overshoot_fail_pct: 50.0,
            harris_warn: 0.2,
            harris_fail: 0.05,
            travel_band_pct: 0.5,
            travel_warn_pct_h: 500.0,
            travel_fail_pct_h: 2000.0,
            reversals_warn_h: 500.0,
            cascade_ratio: 0.33,
            nonlinearity_pct: 25.0,
        }
    }
}

impl DiagThresholds {
    /// Replaces values that a hand-edited settings file could make invalid
    /// (not finite, or negative) with the defaults. Every threshold is a
    /// non-negative number.
    pub fn sanitised(mut self) -> Self {
        let d = Self::default();
        macro_rules! fix {
            ($($f:ident,)*) => {
                $(
                    if !(self.$f.is_finite() && self.$f >= 0.0) {
                        self.$f = d.$f;
                    }
                )*
            };
        }
        fix!(
            jitter_warn,
            jitter_fail,
            gap_factor,
            gap_warn_pct,
            gap_fail_pct,
            flat_min_s,
            flat_warn_pct,
            flat_fail_pct,
            quantum_warn,
            quantum_fail,
            sample_warn,
            sample_fail,
            auto_warn_pct,
            auto_fail_pct,
            limit_band_pct,
            saturation_warn_pct,
            saturation_fail_pct,
            windup_min_s,
            regularity,
            peak_ratio,
            osc_warn_pct,
            osc_fail_pct,
            hagglund_a_pct,
            hagglund_n,
            external_ratio,
            horch_odd,
            horch_even,
            horch_kurtosis,
            ngi,
            nli,
            ngi_strong,
            noise_warn_pct,
            noise_fail_pct,
            cv_noise_warn_pct,
            overshoot_warn_pct,
            overshoot_fail_pct,
            harris_warn,
            harris_fail,
            travel_band_pct,
            travel_warn_pct_h,
            travel_fail_pct_h,
            reversals_warn_h,
            cascade_ratio,
            nonlinearity_pct,
        );
        self
    }
}

#[cfg(test)]
pub(crate) mod testutil {
    use super::*;
    use lt_core::config::{EquationForm, LoopId, LoopKind, Provenance};
    use lt_core::span::EuSpan;
    use lt_core::units::{Eu, Seconds};

    pub fn config() -> LoopConfig {
        LoopConfig {
            id: LoopId("L1".into()),
            kind: LoopKind::Ppid,
            pv_span: EuSpan::new(Eu::new(0.0), Eu::new(100.0)).unwrap(),
            cv_span: EuSpan::new(Eu::new(0.0), Eu::new(100.0)).unwrap(),
            form: EquationForm::Independent,
            action: ControlAction::Reverse,
            update_period: Seconds::new(1.0),
            pv_unit: None,
            cv_unit: None,
            provenance: Provenance {
                verified: true,
                source: "test".into(),
            },
            controller: None,
            links: Vec::new(),
            task_period: None,
        }
    }

    /// Owned signals for a `LoopData`.
    pub struct Owned {
        pub config: LoopConfig,
        pub t: Vec<f64>,
        pub pv: Vec<f64>,
        pub sp: Vec<f64>,
        pub cv: Vec<f64>,
        pub mode: Option<Vec<f64>>,
    }

    impl Owned {
        /// Uniform 1 s samples with SP 50 and the given PV and CV.
        pub fn new(pv: Vec<f64>, cv: Vec<f64>) -> Self {
            let n = pv.len();
            Self {
                config: config(),
                t: (0..n).map(|i| i as f64).collect(),
                sp: vec![50.0; n],
                pv,
                cv,
                mode: None,
            }
        }

        pub fn data(&self) -> LoopData<'_> {
            LoopData {
                config: &self.config,
                t: &self.t,
                pv: &self.pv,
                sp: &self.sp,
                cv: &self.cv,
                mode: self.mode.as_deref(),
                model: None,
                gains: None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testutil::Owned;
    use super::*;

    #[test]
    fn grid_holds_values_over_a_gap() {
        let mut o = Owned::new((0..60).map(f64::from).collect(), vec![50.0; 60]);
        // A 10 s gap after sample 29.
        for t in o.t.iter_mut().skip(30) {
            *t += 10.0;
        }
        let p = Prepared::new(&o.data()).unwrap();
        assert_eq!(p.dt, 1.0);
        assert_eq!(p.len(), 70);
        // Grid points 30..39 fall in the gap and hold sample 29.
        assert!(p.pv[30..40].iter().all(|v| *v == 29.0));
        assert_eq!(p.pv[40], 30.0);
    }

    #[test]
    fn longest_auto_stretch() {
        use LoopMode::*;
        let m = [Auto, Manual, Auto, Auto, Cascade, Manual, Auto];
        assert_eq!(longest(&m, |x| matches!(x, Auto | Cascade)), 2..5);
    }

    #[test]
    fn rejects_bad_input() {
        let o = Owned::new(vec![1.0; 10], vec![1.0; 10]);
        assert_eq!(
            Prepared::new(&o.data()).unwrap_err(),
            PrepareError::TooShort(10)
        );
        let mut o = Owned::new(vec![1.0; 60], vec![1.0; 60]);
        o.t[5] = o.t[4];
        assert!(matches!(
            Prepared::new(&o.data()),
            Err(PrepareError::Invalid(_))
        ));
    }
}
