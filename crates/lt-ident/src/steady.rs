//! Steady-state detection by the R-statistic of Cao and Rhinehart.
//!
//! Reference: S. Cao and R. R. Rhinehart, "An efficient method for on-line
//! identification of steady state", J. Process Control 5(6), 1995,
//! pp. 363–374. With filter factors λ1, λ2, λ3:
//!
//! ```text
//! x_f[i]  = λ1·x[i] + (1 − λ1)·x_f[i−1]
//! v²_f[i] = λ2·(x[i] − x_f[i−1])² + (1 − λ2)·v²_f[i−1]
//! δ²_f[i] = λ3·(x[i] − x[i−1])² + (1 − λ3)·δ²_f[i−1]
//! R[i]    = (2 − λ1)·v²_f[i] / δ²_f[i]
//! ```
//!
//! For white noise about a constant, E[R] ≈ 1; a trend makes R grow. The
//! signal is judged not steady when R exceeds R_crit. Defaults λ1 = 0.2,
//! λ2 = λ3 = 0.1, R_crit = 2 (within the range the paper recommends).
//!
//! Initialisation (this implementation): x_f = x[0]; δ²_f = mean of the
//! squared first differences over the first 10 samples; v²_f = δ²_f/(2 − λ1),
//! the steady-state expectations.

/// Parameters of the test.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SteadyParams {
    /// λ1.
    pub l1: f64,
    /// λ2.
    pub l2: f64,
    /// λ3.
    pub l3: f64,
    /// Critical R.
    pub r_crit: f64,
}

impl Default for SteadyParams {
    fn default() -> Self {
        Self {
            l1: 0.2,
            l2: 0.1,
            l3: 0.1,
            r_crit: 2.0,
        }
    }
}

/// The R statistic after each sample. Empty for fewer than 3 samples. A
/// signal with no variation at all gives R = 1.
pub fn r_statistic(x: &[f64], p: SteadyParams) -> Vec<f64> {
    if x.len() < 3 {
        return Vec::new();
    }
    let m = x.len().min(11);
    let d2: f64 = x[..m]
        .windows(2)
        .map(|w| (w[1] - w[0]).powi(2))
        .sum::<f64>()
        / (m - 1) as f64;
    let mut xf = x[0];
    let mut delta2 = d2;
    let mut v2 = d2 / (2.0 - p.l1);
    let mut out = Vec::with_capacity(x.len() - 1);
    for i in 1..x.len() {
        v2 = p.l2 * (x[i] - xf).powi(2) + (1.0 - p.l2) * v2;
        xf = p.l1 * x[i] + (1.0 - p.l1) * xf;
        delta2 = p.l3 * (x[i] - x[i - 1]).powi(2) + (1.0 - p.l3) * delta2;
        let r = if delta2 > 0.0 {
            (2.0 - p.l1) * v2 / delta2
        } else if v2 > 0.0 {
            f64::INFINITY
        } else {
            1.0
        };
        out.push(r);
    }
    out
}

/// `true` if the segment ends at steady state: the final R is at most
/// R_crit, or the segment's total range is at most `tolerance` (for
/// near-noise-free data where R is not informative).
pub fn is_steady(x: &[f64], p: SteadyParams, tolerance: f64) -> bool {
    let (lo, hi) = x
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), &v| {
            (l.min(v), h.max(v))
        });
    if hi - lo <= tolerance {
        return true;
    }
    match r_statistic(x, p).last() {
        Some(&r) => r <= p.r_crit,
        None => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lt_core::rng::Rng;

    #[test]
    fn white_noise_is_steady_and_r_is_near_one() {
        let mut rng = Rng::seeded(7);
        let x: Vec<f64> = (0..20_000).map(|_| 50.0 + rng.normal()).collect();
        let r = r_statistic(&x, SteadyParams::default());
        let mean = r[100..].iter().sum::<f64>() / (r.len() - 100) as f64;
        assert!((mean - 1.0).abs() < 0.1, "mean R = {mean}");
        let above = r[100..].iter().filter(|&&v| v > 2.0).count() as f64 / r.len() as f64;
        assert!(above < 0.05, "false alarm rate {above}");
    }

    #[test]
    fn ramp_in_noise_is_not_steady() {
        let mut rng = Rng::seeded(8);
        let x: Vec<f64> = (0..300)
            .map(|k| 0.2 * k as f64 + 0.3 * rng.normal())
            .collect();
        assert!(!is_steady(&x, SteadyParams::default(), 0.0));
        // The same ramp passes when the tolerance covers its range.
        assert!(is_steady(&x, SteadyParams::default(), 100.0));
    }

    #[test]
    fn constant_signal_is_steady() {
        assert!(is_steady(&[3.0; 50], SteadyParams::default(), 0.0));
    }
}
