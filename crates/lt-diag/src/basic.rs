//! The simpler checks: data quality, mode usage, CV saturation and windup,
//! noise, and valve travel. None of them has a literature reference; the
//! thresholds are in [`DiagThresholds`].

use crate::input::{DiagThresholds, LoopData, Prepared, response_time};
use lt_core::config::LoopMode;
use lt_core::diag::{DiagId, DiagResult, DiagStatus};

/// Robust noise standard deviation from first differences:
/// σ ≈ 1.4826 · MAD(Δx) / √2. For white noise on a slow signal the
/// differences are dominated by the noise, and the median absolute
/// deviation ignores steps and spikes. Returns 0 for a constant signal.
pub fn noise_sigma(x: &[f64]) -> f64 {
    if x.len() < 3 {
        return 0.0;
    }
    let mut d: Vec<f64> = x.windows(2).map(|w| w[1] - w[0]).collect();
    let med = median(&mut d);
    let mut dev: Vec<f64> = d.iter().map(|v| (v - med).abs()).collect();
    1.4826 * median(&mut dev) / std::f64::consts::SQRT_2
}

/// Median (sorts the slice). NaN for an empty slice.
pub fn median(x: &mut [f64]) -> f64 {
    if x.is_empty() {
        return f64::NAN;
    }
    x.sort_by(f64::total_cmp);
    let n = x.len();
    if n % 2 == 1 {
        x[n / 2]
    } else {
        0.5 * (x[n / 2 - 1] + x[n / 2])
    }
}

fn grade(v: f64, warn: f64, fail: f64) -> DiagStatus {
    if v >= fail {
        DiagStatus::Fail
    } else if v >= warn {
        DiagStatus::Warn
    } else {
        DiagStatus::Ok
    }
}

/// The smallest step between distinct PV values that occurs often: the
/// median of the gaps between neighbouring distinct values. 0 if the PV has
/// fewer than 3 distinct values.
pub fn pv_quantum(pv: &[f64]) -> f64 {
    let mut v: Vec<f64> = pv.to_vec();
    v.sort_by(f64::total_cmp);
    v.dedup_by(|a, b| (*a - *b).abs() < 1e-12);
    if v.len() < 3 {
        return 0.0;
    }
    let mut gaps: Vec<f64> = v.windows(2).map(|w| w[1] - w[0]).collect();
    median(&mut gaps)
}

/// Data quality: sample period against the process dynamics, jitter, gaps,
/// flatlines and PV quantisation.
pub fn data_quality(d: &LoopData, p: &Prepared, th: &DiagThresholds) -> DiagResult {
    let mut status = DiagStatus::Ok;
    let mut notes: Vec<String> = Vec::new();
    let mut actions: Vec<&str> = Vec::new();

    // Jitter: spread of the intervals that are not gaps.
    let gap_limit = th.gap_factor * p.dt;
    let normal: Vec<f64> = p
        .intervals
        .iter()
        .copied()
        .filter(|v| *v <= gap_limit)
        .collect();
    let jitter = crate::signal::std_dev(&normal) / p.dt;
    let s = grade(jitter, th.jitter_warn, th.jitter_fail);
    if s != DiagStatus::Ok {
        notes.push(format!(
            "sample intervals vary by {:.0} % of the median {:.3} s",
            100.0 * jitter,
            p.dt
        ));
        actions.push("check the network load and the poll period");
    }
    status = status.worst(s);

    // Gaps.
    let gap_time: f64 = p.intervals.iter().filter(|v| **v > gap_limit).sum();
    let gaps = p.intervals.iter().filter(|v| **v > gap_limit).count();
    let total = d.t[d.t.len() - 1] - d.t[0];
    let gap_pct = 100.0 * gap_time / total.max(p.dt);
    let s = grade(gap_pct, th.gap_warn_pct, th.gap_fail_pct);
    if gaps > 0 {
        notes.push(format!(
            "{gaps} gap(s) longer than {:.1} s, {gap_pct:.1} % of the record",
            gap_limit
        ));
        if s != DiagStatus::Ok {
            actions.push("find the cause of the missing data before relying on the analysis");
        }
    }
    status = status.worst(s);

    // Quantisation against the noise level (computed first: a coarse PV is
    // constant for long stretches, which is not a frozen transmitter).
    let q = pv_quantum(d.pv);
    let sigma = noise_sigma(d.pv);
    let q_ratio = if sigma > 0.0 {
        q / sigma
    } else if q > 0.0 {
        f64::INFINITY
    } else {
        0.0
    };
    let coarse = q > 0.0 && q_ratio >= th.quantum_warn;

    // Flatlines: runs of identical raw PV values lasting flat_min_s. They
    // are not counted when the PV is coarsely quantised, because then a
    // constant PV cannot be told from a quiet process; the quantisation
    // finding below covers it.
    let mut flat_time = 0.0;
    let mut run_start = 0;
    for i in 1..=d.pv.len() {
        let same = i < d.pv.len() && d.pv[i] == d.pv[run_start];
        if !same {
            let len = d.t[i - 1] - d.t[run_start];
            if !coarse && len >= th.flat_min_s && i - run_start >= 20 {
                flat_time += len;
            }
            run_start = i.min(d.pv.len() - 1);
        }
    }
    let flat_pct = 100.0 * flat_time / total.max(p.dt);
    let s = grade(flat_pct, th.flat_warn_pct, th.flat_fail_pct);
    if flat_time > 0.0 {
        notes.push(format!(
            "PV frozen for {flat_pct:.1} % of the record (runs of {} s or more)",
            th.flat_min_s
        ));
        if s != DiagStatus::Ok {
            actions.push("check the transmitter, the I/O and the tag being read");
        }
    }
    status = status.worst(s);

    let s = if q > 0.0 {
        grade(q_ratio, th.quantum_warn, th.quantum_fail)
    } else {
        DiagStatus::Ok
    };
    if s != DiagStatus::Ok {
        notes.push(format!(
            "PV moves in steps of {q:.3} % of span, {} the noise σ {sigma:.3} %",
            if q_ratio.is_finite() {
                format!("{q_ratio:.1} ×")
            } else {
                "with no noise between steps, against".into()
            }
        ));
        actions.push("read the PV in engineering units as a REAL, not a scaled integer");
    }
    status = status.worst(s);

    // Sample period against the dynamics.
    let mut sample_ratio = f64::NAN;
    if let Some(rt) = d.model.and_then(response_time) {
        sample_ratio = p.dt / rt;
        let s = grade(sample_ratio, th.sample_warn, th.sample_fail);
        if s != DiagStatus::Ok {
            notes.push(format!(
                "sample period {:.2} s is {:.0} % of the process response time {rt:.1} s",
                p.dt,
                100.0 * sample_ratio
            ));
            actions.push("lower the poll period (not below 50 ms)");
        }
        status = status.worst(s);
    }

    let explanation = if notes.is_empty() {
        format!(
            "Sampling is regular ({:.3} s median), with no long gaps, flatlines or coarse steps.",
            p.dt
        )
    } else {
        let mut s = notes.join("; ");
        s.push('.');
        capitalise(&s)
    };
    let mut r = DiagResult::new(DiagId::DataQuality, status, explanation)
        .metric("median sample period", p.dt, "s")
        .metric("jitter", 100.0 * jitter, "%")
        .metric("gaps", gaps as f64, "")
        .metric("time in gaps", gap_pct, "%")
        .metric("time flat", flat_pct, "%")
        .metric("PV quantum", q, "%")
        .metric("PV noise σ", sigma, "%")
        .metric("sample period / response time", sample_ratio, "")
        .confidence(if d.model.is_some() { 0.9 } else { 0.7 });
    if !actions.is_empty() {
        actions.dedup();
        r = r.action(capitalise(&actions.join("; ")) + ".");
    }
    r
}

/// Time in each mode and the manual periods.
pub fn mode_usage(p: &Prepared, th: &DiagThresholds) -> DiagResult {
    if !p.has_mode {
        return DiagResult::unknown(DiagId::ModeUsage, "No mode signal was recorded.");
    }
    let n = p.len() as f64;
    let count = |f: &dyn Fn(LoopMode) -> bool| p.mode.iter().filter(|m| f(**m)).count() as f64;
    let auto = 100.0 * count(&|m| matches!(m, LoopMode::Auto | LoopMode::Cascade)) / n;
    let manual = 100.0 * count(&|m| m == LoopMode::Manual) / n;
    let other = 100.0 - auto - manual;
    let mut periods = 0;
    let mut longest = 0usize;
    let mut run = 0usize;
    for m in &p.mode {
        if *m == LoopMode::Manual {
            if run == 0 {
                periods += 1;
            }
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    let status = if auto < th.auto_fail_pct {
        DiagStatus::Fail
    } else if auto < th.auto_warn_pct {
        DiagStatus::Warn
    } else {
        DiagStatus::Ok
    };
    let explanation = format!(
        "In automatic {auto:.0} % of the time, manual {manual:.0} %{}; {periods} manual period(s), the longest {:.0} s.",
        if other > 0.5 {
            format!(", other modes {other:.0} %")
        } else {
            String::new()
        },
        longest as f64 * p.dt
    );
    let mut r = DiagResult::new(DiagId::ModeUsage, status, explanation)
        .metric("time in automatic", auto, "%")
        .metric("time in manual", manual, "%")
        .metric("manual periods", periods as f64, "")
        .metric("longest manual period", longest as f64 * p.dt, "s");
    if status != DiagStatus::Ok {
        r = r.action(
            "Ask the operators why the loop is taken out of automatic; a loop that is not trusted in automatic usually has a tuning, valve or measurement problem.",
        );
    }
    r
}

/// Time at the CV limits in automatic, and windup episodes: the CV held at
/// a limit for at least `windup_min_s` while the error keeps pushing it
/// further into that limit.
pub fn saturation(d: &LoopData, p: &Prepared, th: &DiagThresholds) -> DiagResult {
    let (lo, hi) = match &d.config.controller {
        Some(c) => (c.cv_lo.get(), c.cv_hi.get()),
        None => (0.0, 100.0),
    };
    let band = th.limit_band_pct;
    let auto_idx: Vec<usize> = (0..p.len())
        .filter(|i| matches!(p.mode[*i], LoopMode::Auto | LoopMode::Cascade))
        .collect();
    if auto_idx.len() < 20 {
        return DiagResult::unknown(DiagId::Saturation, "Too little time in automatic.");
    }
    let at_hi = |i: usize| p.cv[i] >= hi - band;
    let at_lo = |i: usize| p.cv[i] <= lo + band;
    let n_hi = auto_idx.iter().filter(|i| at_hi(**i)).count();
    let n_lo = auto_idx.iter().filter(|i| at_lo(**i)).count();
    let pct = 100.0 * (n_hi + n_lo) as f64 / auto_idx.len() as f64;

    // Windup: consecutive automatic samples at one limit with the error
    // asking for more of the same.
    let min_len = (th.windup_min_s / p.dt).ceil() as usize;
    let mut episodes = 0;
    let mut longest = 0usize;
    let mut run = 0usize;
    for i in 0..p.len() {
        let auto = matches!(p.mode[i], LoopMode::Auto | LoopMode::Cascade);
        let push = p.action_sign * p.e[i];
        let wound = auto && ((at_hi(i) && push > 0.5) || (at_lo(i) && push < -0.5));
        if wound {
            run += 1;
            if run == min_len {
                episodes += 1;
            }
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    let mut status = grade(pct, th.saturation_warn_pct, th.saturation_fail_pct);
    if episodes > 0 {
        status = status.worst(DiagStatus::Warn);
    }
    let explanation = if pct < 0.05 && episodes == 0 {
        format!("The CV stayed inside its limits ({lo:.0}–{hi:.0} %) in automatic.")
    } else {
        format!(
            "In automatic the CV was at its low limit {:.1} % and at its high limit {:.1} % of the time; {episodes} windup episode(s), the longest {:.0} s.",
            100.0 * n_lo as f64 / auto_idx.len() as f64,
            100.0 * n_hi as f64 / auto_idx.len() as f64,
            longest as f64 * p.dt
        )
    };
    let mut r = DiagResult::new(DiagId::Saturation, status, explanation)
        .metric("time at CV limits", pct, "%")
        .metric("windup episodes", episodes as f64, "")
        .metric("longest windup", longest as f64 * p.dt, "s");
    if status != DiagStatus::Ok {
        r = r.action(
            "The loop cannot reach its setpoint with the CV available. Check the valve size, the CV limits and the operating point before tuning; tuning cannot fix saturation.",
        );
    }
    r
}

/// Measurement noise and the noise passed on to the CV.
pub fn noise(d: &LoopData, p: &Prepared, th: &DiagThresholds) -> DiagResult {
    let s_pv = noise_sigma(&p.pv);
    let s_cv = noise_sigma(&p.cv[p.auto.clone()]);
    let mut status = grade(s_pv, th.noise_warn_pct, th.noise_fail_pct);
    if s_cv >= th.cv_noise_warn_pct {
        status = status.worst(DiagStatus::Warn);
    }
    let td = d.gains.map(|g| g.td.get()).unwrap_or(0.0);
    let mut action = None;
    if status != DiagStatus::Ok {
        let mut a = String::new();
        if td > 0.0 {
            a.push_str("Derivative action amplifies the noise: reduce or remove the derivative, or filter the PV. ");
        }
        if let Some(rt) = d.model.and_then(response_time) {
            a.push_str(&format!(
                "A PV filter time constant up to about {:.1} s (5 % of the response time) removes noise without changing the control much.",
                0.05 * rt
            ));
        } else {
            a.push_str(
                "Consider a PV filter with a time constant well below the process dead time.",
            );
        }
        action = Some(a);
    }
    let explanation = format!(
        "PV noise σ is {s_pv:.2} % of span (band about ±{:.2} %); the CV moves with σ {s_cv:.2} % from sample to sample{}.",
        3.0 * s_pv,
        if td > 0.0 {
            " with derivative action on"
        } else {
            ""
        }
    );
    let mut r = DiagResult::new(DiagId::Noise, status, explanation)
        .metric("PV noise σ", s_pv, "%")
        .metric("CV noise σ", s_cv, "%");
    if let Some(a) = action {
        r = r.action(a);
    }
    r
}

/// Valve travel and direction changes per hour, ignoring moves smaller than
/// `travel_band_pct` (a hysteresis band, so noise inside the band is not
/// counted).
pub fn valve_travel(p: &Prepared, th: &DiagThresholds) -> DiagResult {
    let hours = p.duration() / 3600.0;
    if hours <= 0.0 {
        return DiagResult::unknown(DiagId::ValveTravel, "No data.");
    }
    let (travel, reversals) = travel(&p.cv, th.travel_band_pct);
    let per_h = travel / hours;
    let rev_h = reversals as f64 / hours;
    let mut status = grade(per_h, th.travel_warn_pct_h, th.travel_fail_pct_h);
    if rev_h >= th.reversals_warn_h {
        status = status.worst(DiagStatus::Warn);
    }
    let explanation = format!(
        "The CV travelled {per_h:.0} % of span per hour with {rev_h:.0} reversals per hour (moves under {:.2} % ignored).",
        th.travel_band_pct
    );
    let mut r = DiagResult::new(DiagId::ValveTravel, status, explanation)
        .metric("travel", per_h, "%/h")
        .metric("reversals", rev_h, "1/h")
        .confidence(if hours >= 0.25 { 0.9 } else { 0.5 });
    if status != DiagStatus::Ok {
        r = r.action(
            "High travel wears the valve and packing. Look for noise passed through the controller (gain, derivative, PV filter) or an oscillation.",
        );
    }
    r
}

/// Travel and reversals with a hysteresis band h: the tracked position moves
/// only when the CV leaves the band around it.
pub fn travel(cv: &[f64], h: f64) -> (f64, usize) {
    let Some(&first) = cv.first() else {
        return (0.0, 0);
    };
    let mut pos = first;
    let mut dir = 0i8;
    let mut total = 0.0;
    let mut rev = 0;
    for &v in cv {
        let d = v - pos;
        if d.abs() > h {
            let nd = if d > 0.0 { 1 } else { -1 };
            if dir != 0 && nd != dir {
                rev += 1;
            }
            dir = nd;
            let step = d - f64::from(nd) * h;
            total += step.abs();
            pos += step;
        }
    }
    (total, rev)
}

fn capitalise(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::testutil::Owned;
    use approx::assert_abs_diff_eq;
    use lt_core::rng::Rng;

    fn noisy(n: usize, sd: f64, seed: u64) -> Vec<f64> {
        let mut r = Rng::seeded(seed);
        (0..n).map(|_| 50.0 + sd * r.normal()).collect()
    }

    #[test]
    fn noise_sigma_of_white_noise_and_a_step() {
        let mut x = noisy(20_000, 0.4, 1);
        // A large step does not move the robust estimate.
        for v in x.iter_mut().skip(10_000) {
            *v += 20.0;
        }
        assert_abs_diff_eq!(noise_sigma(&x), 0.4, epsilon = 0.02);
    }

    #[test]
    fn travel_counts_moves_beyond_the_band() {
        // Square wave of ±2 around 50: each half-period moves 4 % in the
        // raw signal; with h = 0.5 the tracked position moves 3 %.
        let cv: Vec<f64> = (0..100)
            .map(|i| if (i / 10) % 2 == 0 { 48.0 } else { 52.0 })
            .collect();
        let (t, r) = travel(&cv, 0.5);
        // 9 transitions; the first moves 3.5 from the start of 48.
        assert_abs_diff_eq!(t, 3.5 + 8.0 * 3.0, epsilon = 1e-9);
        assert_eq!(r, 8);
        // Noise inside the band is not travel.
        let (t, r) = travel(&noisy(1000, 0.05, 2), 0.5);
        assert_eq!((t, r), (0.0, 0));
    }

    #[test]
    fn clean_data_passes_and_faults_are_found() {
        let th = DiagThresholds::default();
        let o = Owned::new(noisy(2000, 0.1, 3), noisy(2000, 0.1, 4));
        let d = o.data();
        let p = Prepared::new(&d).unwrap();
        assert_eq!(data_quality(&d, &p, &th).status, DiagStatus::Ok);
        assert_eq!(saturation(&d, &p, &th).status, DiagStatus::Ok);
        assert_eq!(noise(&d, &p, &th).status, DiagStatus::Ok);
        assert_eq!(mode_usage(&p, &th).status, DiagStatus::Unknown);

        // Flatline for 30 % of the time, and a coarse quantum.
        let mut pv = noisy(2000, 0.1, 3);
        for v in pv.iter_mut().skip(1000).take(600) {
            *v = 50.0;
        }
        let o = Owned::new(pv, noisy(2000, 0.1, 4));
        let p = Prepared::new(&o.data()).unwrap();
        let r = data_quality(&o.data(), &p, &th);
        assert_eq!(r.status, DiagStatus::Fail, "{r:?}");
        assert!(r.get("time flat").unwrap() > 25.0);

        let pv: Vec<f64> = noisy(2000, 0.1, 3)
            .iter()
            .map(|v| (v * 2.0).round() / 2.0)
            .collect();
        let o = Owned::new(pv, noisy(2000, 0.1, 4));
        let p = Prepared::new(&o.data()).unwrap();
        let r = data_quality(&o.data(), &p, &th);
        assert!(r.status >= DiagStatus::Warn, "{r:?}");
    }

    #[test]
    fn saturation_and_windup() {
        let th = DiagThresholds::default();
        // CV at 100 % with the PV 5 % below SP for the second half.
        let n = 400;
        let pv: Vec<f64> = (0..n).map(|i| if i < 200 { 50.0 } else { 45.0 }).collect();
        let cv: Vec<f64> = (0..n).map(|i| if i < 200 { 60.0 } else { 100.0 }).collect();
        let o = Owned::new(pv, cv);
        let p = Prepared::new(&o.data()).unwrap();
        let r = saturation(&o.data(), &p, &th);
        assert_eq!(r.status, DiagStatus::Fail);
        assert_eq!(r.get("windup episodes"), Some(1.0));
        assert_abs_diff_eq!(r.get("longest windup").unwrap(), 200.0);
    }

    #[test]
    fn mode_usage_counts_manual_periods() {
        let th = DiagThresholds::default();
        let mut o = Owned::new(vec![50.0; 100], vec![50.0; 100]);
        o.mode = Some(
            (0..100)
                .map(|i| {
                    if (20..40).contains(&i) || i >= 60 {
                        1.0
                    } else {
                        2.0
                    }
                })
                .collect(),
        );
        let p = Prepared::new(&o.data()).unwrap();
        let r = mode_usage(&p, &th);
        assert_eq!(r.status, DiagStatus::Fail);
        assert_eq!(r.get("manual periods"), Some(2.0));
        assert_abs_diff_eq!(r.get("time in automatic").unwrap(), 40.0);
    }
}
