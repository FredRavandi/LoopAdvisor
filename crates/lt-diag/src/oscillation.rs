//! Oscillation detection, the oscillation source hint, and valve stiction.

use crate::input::{DiagThresholds, LoopData, Prepared, longest};
use crate::signal::{
    Spectrum, acf, acf_regularity, bandpass, bicoherence, ccf, detrend, kurtosis, std_dev, welch,
};
use lt_core::config::LoopMode;
use lt_core::diag::{DiagId, DiagResult, DiagStatus};

/// Hägglund (1995).
pub const REF_HAGGLUND: &str = "Hägglund, T. (1995). A control-loop performance monitor. Control Engineering Practice 3(11), 1543–1551";
/// Thornhill, Huang and Zhang (2003).
pub const REF_THORNHILL: &str = "Thornhill, N. F., Huang, B. and Zhang, H. (2003). Detection of multiple oscillations in control loops. Journal of Process Control 13, 91–100";
/// Horch (1999).
pub const REF_HORCH: &str = "Horch, A. (1999). A simple method for detection of stiction in control valves. Control Engineering Practice 7(10), 1221–1231";
/// Horch (2000), integrating processes.
pub const REF_HORCH_INT: &str = "Horch, A. (2000). Condition monitoring of control loops. PhD thesis, Royal Institute of Technology (KTH), Stockholm";
/// Choudhury, Shah and Thornhill (2004).
pub const REF_BICOHERENCE: &str = "Choudhury, M. A. A. S., Shah, S. L. and Thornhill, N. F. (2004). Diagnosis of poor control-loop performance using higher-order statistics. Automatica 40, 1719–1728";

/// Fewest bicoherence segments trusted.
pub const MIN_BIC_SEGMENTS: usize = 24;

/// One detected oscillation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Oscillation {
    /// Period, seconds.
    pub period_s: f64,
    /// Amplitude of the control error at this frequency, % of PV span
    /// (√2 × the standard deviation of the band-passed error).
    pub amplitude: f64,
    /// Regularity factor r (Thornhill, Huang and Zhang 2003).
    pub regularity: f64,
    /// Spectral peak frequency, cycles per sample.
    pub freq: f64,
}

/// Oscillation check output, also used by the stiction, source, interaction
/// and health checks.
#[derive(Debug, Clone)]
pub struct OscillationReport {
    /// The check result.
    pub result: DiagResult,
    /// Regular oscillations above the warning amplitude, largest first.
    pub found: Vec<Oscillation>,
    /// The Hägglund detector's peak count of load disturbances in its
    /// supervision time, if it could run.
    pub hagglund: Option<f64>,
    /// ACF of the control error (automatic stretch), for plotting.
    pub acf: Vec<f64>,
    /// Welch spectrum of the control error, for plotting.
    pub spectrum: Spectrum,
}

/// Oscillation detection on the control error over the longest automatic
/// stretch.
///
/// Two methods run:
/// 1. **Regularity** (Thornhill, Huang and Zhang 2003): every spectral peak
///    at least `peak_ratio` times the median spectral level (up to 3 peaks,
///    5 or more cycles in the record, period at least 4 samples) is
///    band-pass filtered (f/1.5 to 1.5 f) and the zero crossings of its ACF
///    give the period and the regularity r = T̄p / (3 σ_Tp). r > 1 is a
///    regular oscillation.
/// 2. **Load-disturbance IAE** (Hägglund 1995): the IAE between successive
///    zero crossings of the error is compared with IAE_lim = 2a/ωu, with ωu
///    replaced by 2π/Ti as the paper suggests when the ultimate frequency is
///    unknown, so IAE_lim = a·Ti/π. Each exceedance is a load disturbance;
///    the count decays with the supervision time T_sup = 50 Ti, and a count
///    above n_lim = 10 means the loop oscillates. Needs Ti.
///
/// Status: Fail for a regular oscillation of at least `osc_fail_pct`, Warn
/// for one of at least `osc_warn_pct` or for a Hägglund alarm alone.
/// References not yet checked against the originals.
pub fn oscillation(d: &LoopData, p: &Prepared, th: &DiagThresholds) -> OscillationReport {
    let e = p.auto_error();
    let n = e.len();
    let empty = |why: &str| OscillationReport {
        result: DiagResult::unknown(DiagId::Oscillation, why),
        found: Vec::new(),
        hagglund: None,
        acf: Vec::new(),
        spectrum: Spectrum {
            freq: Vec::new(),
            power: Vec::new(),
        },
    };
    if n < 200 {
        return empty("Fewer than 200 samples in automatic.");
    }
    let ed = detrend(e);
    let seg = (n / 4).next_power_of_two().clamp(64, 2048).min(n);
    let spectrum = welch(&ed, seg);
    let mut sorted = spectrum.power.clone();
    sorted.sort_by(f64::total_cmp);
    let median = sorted[sorted.len() / 2].max(1e-30);
    let f_min = (5.0 / n as f64).max(1.5 / seg as f64);
    let mut found = Vec::new();
    for (f, power) in spectrum.peaks(f_min, 3, 0.05) {
        if power < th.peak_ratio * median || f > 0.25 {
            continue;
        }
        let y = bandpass(&ed, f / 1.5, f * 1.5);
        let max_lag = ((6.0 / f).ceil() as usize).min(n - 1);
        let Some(reg) = acf_regularity(&acf(&y, max_lag), 0.1) else {
            continue;
        };
        let amplitude = std::f64::consts::SQRT_2 * std_dev(&y);
        let consistent = (reg.period * f - 1.0).abs() < 0.4;
        if reg.r > th.regularity && consistent && amplitude >= th.osc_warn_pct {
            found.push(Oscillation {
                period_s: reg.period * p.dt,
                amplitude,
                regularity: reg.r,
                freq: f,
            });
        }
    }
    found.sort_by(|a, b| b.amplitude.total_cmp(&a.amplitude));
    // Two spectral peaks can lead to the same oscillation (a harmonic band
    // that still contains the fundamental): keep the larger one.
    let mut kept: Vec<Oscillation> = Vec::new();
    for o in found {
        if kept
            .iter()
            .all(|k| (k.period_s / o.period_s - 1.0).abs() > 0.2)
        {
            kept.push(o);
        }
    }
    let found = kept;

    let hagglund = d
        .gains
        .and_then(|g| g.ti)
        .map(|ti| hagglund_count(e, p.dt, th.hagglund_a_pct, ti.get()));
    let alarm = hagglund.is_some_and(|c| c >= th.hagglund_n);

    let (status, explanation) = match found.first() {
        Some(o) => (
            if o.amplitude >= th.osc_fail_pct {
                DiagStatus::Fail
            } else {
                DiagStatus::Warn
            },
            format!(
                "Regular oscillation: period {:.1} s, amplitude ±{:.2} % of span, regularity {:.1}{}{}.",
                o.period_s,
                o.amplitude,
                o.regularity,
                if found.len() > 1 {
                    format!(
                        "; also at {}",
                        found[1..]
                            .iter()
                            .map(|x| format!("{:.1} s", x.period_s))
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                } else {
                    String::new()
                },
                if alarm {
                    "; the load-disturbance detector agrees"
                } else {
                    ""
                }
            ),
        ),
        None if alarm => (
            DiagStatus::Warn,
            "No regular oscillation, but large error excursions keep recurring (load-disturbance detector).".into(),
        ),
        None => (DiagStatus::Ok, "No sustained oscillation in automatic.".into()),
    };
    let mut result = DiagResult::new(DiagId::Oscillation, status, explanation)
        .reference(&format!("{REF_THORNHILL}; {REF_HAGGLUND}"), false)
        .confidence(if n >= 1000 { 0.9 } else { 0.6 });
    if let Some(o) = found.first() {
        result = result
            .metric("period", o.period_s, "s")
            .metric("amplitude", o.amplitude, "%")
            .metric("regularity", o.regularity, "");
    }
    if let Some(c) = hagglund {
        result = result.metric("load disturbances (Hägglund)", c, "");
    }
    if status != DiagStatus::Ok {
        result = result.action(
            "Find the source before retuning: see the oscillation source and stiction checks. Retune only if the oscillation is caused by the tuning.",
        );
    }
    let acf_plot = acf(&ed, (n / 4).min(5000));
    OscillationReport {
        result,
        found,
        hagglund,
        acf: acf_plot,
        spectrum,
    }
}

/// Hägglund (1995) load-disturbance count: the IAE between successive zero
/// crossings of the error is compared with IAE_lim = a·Ti/π; detections are
/// counted with exponential forgetting over T_sup = 50 Ti. Returns the
/// largest count reached.
pub fn hagglund_count(e: &[f64], dt: f64, a: f64, ti: f64) -> f64 {
    if ti <= 0.0 || !ti.is_finite() {
        return 0.0;
    }
    let lim = a * ti / std::f64::consts::PI;
    let t_sup = 50.0 * ti;
    let mut iae = 0.0;
    let mut x: f64 = 0.0;
    let mut peak: f64 = 0.0;
    let mut last_cross = 0.0;
    for i in 1..e.len() {
        iae += e[i].abs() * dt;
        if (e[i - 1] < 0.0) != (e[i] < 0.0) {
            let t = i as f64 * dt;
            x *= (-(t - last_cross) / t_sup).exp();
            if iae > lim {
                x += 1.0;
            }
            peak = peak.max(x);
            iae = 0.0;
            last_cross = t;
        }
    }
    peak
}

/// Whether the oscillation persists in manual (an external source) or stops
/// (the loop itself). Needs a manual period of at least three oscillation
/// periods.
pub fn oscillation_source(
    p: &Prepared,
    osc: &OscillationReport,
    th: &DiagThresholds,
) -> DiagResult {
    let Some(o) = osc.found.first() else {
        return DiagResult::new(
            DiagId::OscillationSource,
            DiagStatus::Ok,
            "No oscillation to trace.",
        );
    };
    let manual = longest(&p.mode, |m| m == LoopMode::Manual);
    let need = (3.0 * o.period_s / p.dt).ceil() as usize;
    if !p.has_mode || manual.len() < need.max(50) {
        return DiagResult::unknown(
            DiagId::OscillationSource,
            format!(
                "No manual period of at least {:.0} s (three oscillation periods) was recorded, so the source cannot be told.",
                3.0 * o.period_s
            ),
        )
        .action(format!(
            "If it is safe, put the loop in manual for {:.0} s with the CV fixed. If the PV keeps oscillating, the source is outside the loop.",
            3.0 * o.period_s
        ));
    }
    let band = |x: &[f64]| {
        let y = bandpass(&detrend(x), o.freq / 1.5, o.freq * 1.5);
        std::f64::consts::SQRT_2 * std_dev(&y)
    };
    let a_manual = band(&p.pv[manual]);
    let a_auto = band(&p.pv[p.auto.clone()]);
    let ratio = if a_auto > 0.0 { a_manual / a_auto } else { 0.0 };
    let external = ratio >= th.external_ratio;
    let (explanation, action) = if external {
        (
            format!(
                "The oscillation continues in manual (amplitude {:.0} % of that in automatic): the source is outside this loop.",
                100.0 * ratio
            ),
            "Look upstream: another loop, a cycling utility or a process disturbance. Retuning this loop will not remove it; see the interaction check.",
        )
    } else {
        (
            format!(
                "The oscillation stops in manual (amplitude {:.0} % of that in automatic): the loop itself causes it (tuning or valve).",
                100.0 * ratio
            ),
            "Check the stiction result first; if the valve is fine, the tuning is too aggressive.",
        )
    };
    DiagResult::new(DiagId::OscillationSource, DiagStatus::Warn, explanation)
        .metric("manual / automatic amplitude", ratio, "")
        .action(action)
}

/// Valve stiction (SPEC §9): Horch's cross-correlation test for
/// self-regulating loops, Horch's second-derivative test for integrating
/// loops, and the bicoherence nonlinearity test.
///
/// - Self-regulating (Horch 1999): the cross-correlation of CV and PV over
///   lags within half a period is odd (r(0) ≈ 0) for a stiction limit cycle
///   and even (|r(0)| the largest) for a linear oscillation. The test
///   statistic is ρ = |r(0)| / max |r(τ)|.
/// - Integrating (Horch 2000): with stiction the PV is close to triangular,
///   so its second difference is spiky (high kurtosis); for a linear
///   oscillation it is a sinusoid (kurtosis 1.5).
/// - Bicoherence (Choudhury, Shah and Thornhill 2004): NGI and NLI of the
///   error.
///
/// Fail when the Horch test indicates stiction and the bicoherence shows a
/// nonlinearity; Warn when only one does. The signals are band-pass
/// filtered from half to five times the oscillation frequency, which keeps
/// the harmonics that carry the shape. References not yet checked against
/// the originals.
pub fn stiction(
    d: &LoopData,
    p: &Prepared,
    osc: &OscillationReport,
    th: &DiagThresholds,
) -> DiagResult {
    let Some(o) = osc.found.first() else {
        return DiagResult::new(
            DiagId::Stiction,
            DiagStatus::Ok,
            "No oscillation, so stiction does not show in this data.",
        )
        .confidence(0.4);
    };
    let auto = p.auto.clone();
    let f = o.freq;
    let hi = (5.0 * f).min(0.5);
    let pv = bandpass(&detrend(&p.pv[auto.clone()]), f / 2.0, hi);
    let cv = bandpass(&detrend(&p.cv[auto.clone()]), f / 2.0, hi);
    let integrating = d.model.is_some_and(|m| m.is_integrating());
    let period = (1.0 / f).round() as usize;

    // Horch.
    let (horch, horch_metric, horch_name, horch_ref) = if integrating {
        let d2: Vec<f64> = pv.windows(3).map(|w| w[2] - 2.0 * w[1] + w[0]).collect();
        let k = kurtosis(&d2);
        let s = if k.is_nan() {
            None
        } else {
            Some(k > th.horch_kurtosis)
        };
        (s, k, "PV second-difference kurtosis", REF_HORCH_INT)
    } else {
        let c = ccf(&cv, &pv, (period / 2).max(2));
        if c.is_empty() {
            (None, f64::NAN, "CV–PV correlation ratio", REF_HORCH)
        } else {
            let mid = c.len() / 2;
            let peak = c.iter().fold(0.0_f64, |m, v| m.max(v.abs()));
            let rho = if peak > 0.0 {
                c[mid].abs() / peak
            } else {
                f64::NAN
            };
            let s = if rho < th.horch_odd {
                Some(true)
            } else if rho > th.horch_even {
                Some(false)
            } else {
                None
            };
            (s, rho, "CV–PV correlation ratio", REF_HORCH)
        }
    };

    // Bicoherence of the error, decimated (block means) to about 16
    // samples per period so that 128-sample segments put the fundamental at
    // bin 8, above the guard of 6 bins. Fewer than 24 segments (about 100
    // periods) give too much scatter in the estimate to trust.
    let e = detrend(p.auto_error());
    let dec = (period / 16).max(1);
    let ed: Vec<f64> = e
        .chunks_exact(dec)
        .map(|c| c.iter().sum::<f64>() / dec as f64)
        .collect();
    let bic = bicoherence(&ed, 128, 6).filter(|b| b.segments >= MIN_BIC_SEGMENTS);
    // NLI compares the peak with the spread of the other values, so it stays
    // small when the coupling is high everywhere; a strongly non-Gaussian
    // error (NGI above `ngi_strong`) counts as nonlinear on its own, since a
    // linear loop driven by Gaussian noise has a Gaussian error.
    let nonlinear = bic.map(|b| b.ngi > th.ngi && (b.nli > th.nli || b.ngi > th.ngi_strong));

    let (status, verdict) = match (horch, nonlinear) {
        (Some(true), Some(true)) => (
            DiagStatus::Fail,
            "both the shape test and the nonlinearity test point to valve stiction",
        ),
        (Some(true), Some(false)) | (Some(true), None) => (
            DiagStatus::Warn,
            "the shape test points to stiction but the nonlinearity test does not confirm it",
        ),
        (Some(false) | None, Some(true)) => (
            DiagStatus::Warn,
            "the loop is nonlinear, but the shape test does not point to the valve",
        ),
        (Some(false), Some(false) | None) => (
            DiagStatus::Ok,
            "the oscillation looks linear (tuning or an external source), not stiction",
        ),
        (None, Some(false) | None) => (DiagStatus::Unknown, "the tests are inconclusive"),
    };
    let explanation = format!(
        "For the {:.1} s oscillation, {verdict} ({horch_name} {:.2}{}).",
        o.period_s,
        horch_metric,
        match bic {
            Some(b) => format!(", NGI {:.3}, NLI {:.3}", b.ngi, b.nli),
            None => format!(
                ", too little data for the bicoherence (about {:.0} s needed)",
                100.0 * o.period_s
            ),
        }
    );
    let mut r = DiagResult::new(DiagId::Stiction, status, explanation)
        .metric(horch_name, horch_metric, "")
        .reference(&format!("{horch_ref}; {REF_BICOHERENCE}"), false)
        .confidence(match (horch, nonlinear) {
            (Some(a), Some(b)) if a == b => 0.8,
            (Some(_), Some(_)) => 0.5,
            _ => 0.4,
        });
    if let Some(b) = bic {
        r = r.metric("NGI", b.ngi, "").metric("NLI", b.nli, "");
    }
    if status >= DiagStatus::Warn && status != DiagStatus::Unknown {
        r = r.action(
            "Confirm with a valve test: in manual, move the CV in small steps (0.5–1 %) up and then down and watch the PV or valve position. A valve that only moves after several steps, then jumps, is sticking. Fix the valve before tuning.",
        );
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::testutil::Owned;
    use approx::assert_abs_diff_eq;
    use lt_core::rng::Rng;
    use std::f64::consts::PI;

    #[test]
    fn hagglund_iae_of_a_square_wave() {
        // Analytic: a square wave of amplitude A and half-period h has
        // IAE = A·h between crossings. With A = 2, h = 50 s, IAE = 100.
        // a = 1, Ti = 200 s: IAE_lim = 200/π ≈ 63.7 < 100, so every
        // half-period is a detection; T_sup = 10 000 s.
        let e: Vec<f64> = (0..20_000)
            .map(|i| if (i / 50) % 2 == 0 { 2.0 } else { -2.0 })
            .collect();
        let c = hagglund_count(&e, 1.0, 1.0, 200.0);
        // Steady state of x = x·exp(−50/10000) + 1 is 1/(1 − e^−0.005) ≈ 200.5,
        // approached as 1 − exp(−t/T_sup); after 20 000 s about 87 %.
        assert!(c > 150.0 && c < 201.0, "{c}");
        // Half the amplitude: IAE = 50 < 63.7, no detections.
        let small: Vec<f64> = e.iter().map(|v| v / 2.0).collect();
        assert_abs_diff_eq!(hagglund_count(&small, 1.0, 1.0, 200.0), 0.0);
    }

    fn osc_data(pv: Vec<f64>, cv: Vec<f64>) -> Owned {
        Owned::new(pv, cv)
    }

    #[test]
    fn finds_a_sine_and_ignores_noise() {
        let th = DiagThresholds::default();
        let mut r = Rng::seeded(9);
        let n = 3000;
        let pv: Vec<f64> = (0..n)
            .map(|i| 50.0 + 3.0 * (2.0 * PI * i as f64 / 60.0).sin() + 0.2 * r.normal())
            .collect();
        let o = osc_data(pv, vec![50.0; n]);
        let p = Prepared::new(&o.data()).unwrap();
        let rep = oscillation(&o.data(), &p, &th);
        assert_eq!(rep.result.status, DiagStatus::Fail, "{:?}", rep.result);
        let f = rep.found[0];
        assert_abs_diff_eq!(f.period_s, 60.0, epsilon = 1.5);
        assert_abs_diff_eq!(f.amplitude, 3.0, epsilon = 0.3);

        let pv: Vec<f64> = (0..n).map(|_| 50.0 + 0.5 * r.normal()).collect();
        let o = osc_data(pv, vec![50.0; n]);
        let p = Prepared::new(&o.data()).unwrap();
        let rep = oscillation(&o.data(), &p, &th);
        assert_eq!(rep.result.status, DiagStatus::Ok, "{:?}", rep.result);
    }

    #[test]
    fn horch_separates_quadrature_from_antiphase() {
        let th = DiagThresholds::default();
        let n = 4000;
        let mut r = Rng::seeded(4);
        // Stiction-like: CV triangular, PV square, 90° apart.
        let tri = |i: usize| {
            let x = (i % 80) as f64 / 80.0;
            if x < 0.5 {
                4.0 * x - 1.0
            } else {
                3.0 - 4.0 * x
            }
        };
        // With a reverse-acting PI controller the CV falls while the PV
        // sits above the setpoint, so the PV is high while the CV ramps down.
        let sq = |i: usize| if (i % 80) < 40 { -1.0 } else { 1.0 };
        let pv: Vec<f64> = (0..n)
            .map(|i| 50.0 + 3.0 * sq(i) + 0.1 * r.normal())
            .collect();
        let cv: Vec<f64> = (0..n).map(|i| 50.0 + 5.0 * tri(i)).collect();
        let o = osc_data(pv, cv);
        let p = Prepared::new(&o.data()).unwrap();
        let rep = oscillation(&o.data(), &p, &th);
        let s = stiction(&o.data(), &p, &rep, &th);
        let rho = s.get("CV–PV correlation ratio").unwrap();
        assert!(rho < th.horch_odd, "{s:?}");
        assert!(s.status >= DiagStatus::Warn, "{s:?}");

        // Linear: CV and PV sinusoids in antiphase.
        let pv: Vec<f64> = (0..n)
            .map(|i| 50.0 + 3.0 * (2.0 * PI * i as f64 / 80.0).sin() + 0.1 * r.normal())
            .collect();
        let cv: Vec<f64> = (0..n)
            .map(|i| 50.0 - 5.0 * (2.0 * PI * i as f64 / 80.0).sin())
            .collect();
        let o = osc_data(pv, cv);
        let p = Prepared::new(&o.data()).unwrap();
        let rep = oscillation(&o.data(), &p, &th);
        let s = stiction(&o.data(), &p, &rep, &th);
        assert!(
            s.get("CV–PV correlation ratio").unwrap() > th.horch_even,
            "{s:?}"
        );
        assert_eq!(s.status, DiagStatus::Ok, "{s:?}");
    }
}
