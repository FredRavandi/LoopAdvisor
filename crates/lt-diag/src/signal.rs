//! Signal-processing helpers for the diagnostics: moments, detrending,
//! auto- and cross-correlation, Welch spectra, FFT band-pass filtering,
//! autoregressive fits and the squared bicoherence.
//!
//! All functions work on equally spaced samples and use "per sample" units
//! (frequency in cycles per sample, lag and period in samples). Callers
//! convert to seconds with the sample period. Nothing here allocates more
//! than a few copies of the input, and nothing panics on short or constant
//! input: such cases return `None` or an empty result.

use rustfft::FftPlanner;
use rustfft::num_complex::Complex;

/// Arithmetic mean; NaN for an empty slice.
pub fn mean(x: &[f64]) -> f64 {
    if x.is_empty() {
        return f64::NAN;
    }
    x.iter().sum::<f64>() / x.len() as f64
}

/// Population variance (divide by N); NaN for an empty slice.
pub fn variance(x: &[f64]) -> f64 {
    let m = mean(x);
    if !m.is_finite() {
        return f64::NAN;
    }
    x.iter().map(|v| (v - m) * (v - m)).sum::<f64>() / x.len() as f64
}

/// Population standard deviation.
pub fn std_dev(x: &[f64]) -> f64 {
    variance(x).sqrt()
}

/// Kurtosis m4 / m2² (not excess: 3 for a Gaussian, 1.5 for a sine).
/// NaN for constant or empty input.
pub fn kurtosis(x: &[f64]) -> f64 {
    let m = mean(x);
    let n = x.len() as f64;
    let m2 = x.iter().map(|v| (v - m).powi(2)).sum::<f64>() / n;
    let m4 = x.iter().map(|v| (v - m).powi(4)).sum::<f64>() / n;
    if m2 > 0.0 { m4 / (m2 * m2) } else { f64::NAN }
}

/// Removes the least-squares straight line.
pub fn detrend(x: &[f64]) -> Vec<f64> {
    let n = x.len();
    if n < 2 {
        return x.iter().map(|_| 0.0).collect();
    }
    let tm = (n as f64 - 1.0) / 2.0;
    let xm = mean(x);
    let mut sxy = 0.0;
    let mut sxx = 0.0;
    for (i, v) in x.iter().enumerate() {
        let d = i as f64 - tm;
        sxy += d * (v - xm);
        sxx += d * d;
    }
    let b = sxy / sxx;
    x.iter()
        .enumerate()
        .map(|(i, v)| v - xm - b * (i as f64 - tm))
        .collect()
}

/// Mean-removed copy.
pub fn demean(x: &[f64]) -> Vec<f64> {
    let m = mean(x);
    x.iter().map(|v| v - m).collect()
}

fn fft_forward(buf: &mut [Complex<f64>]) {
    let mut planner = FftPlanner::new();
    planner.plan_fft_forward(buf.len()).process(buf);
}

fn fft_inverse(buf: &mut [Complex<f64>]) {
    let mut planner = FftPlanner::new();
    planner.plan_fft_inverse(buf.len()).process(buf);
}

/// Normalised autocorrelation of the mean-removed signal, lags 0 to
/// `max_lag` (biased estimator, r(0) = 1). Empty for constant input.
///
/// r(k) = Σₙ x̃ₙ x̃ₙ₊ₖ / Σₙ x̃ₙ², computed by FFT with zero padding.
pub fn acf(x: &[f64], max_lag: usize) -> Vec<f64> {
    let n = x.len();
    if n < 2 {
        return Vec::new();
    }
    let d = demean(x);
    let size = (2 * n).next_power_of_two();
    let mut buf: Vec<Complex<f64>> = d
        .iter()
        .map(|v| Complex::new(*v, 0.0))
        .chain(std::iter::repeat_n(Complex::new(0.0, 0.0), size - n))
        .collect();
    fft_forward(&mut buf);
    for c in buf.iter_mut() {
        *c = Complex::new(c.norm_sqr(), 0.0);
    }
    fft_inverse(&mut buf);
    let r0 = buf[0].re;
    if r0 <= 0.0 || !r0.is_finite() {
        return Vec::new();
    }
    (0..=max_lag.min(n - 1)).map(|k| buf[k].re / r0).collect()
}

/// Normalised cross-correlation r_xy(k) = Σₙ x̃ₙ ỹₙ₊ₖ / (N σx σy) for lags
/// −`max_lag` to +`max_lag`. Index `max_lag` is lag 0. Empty for constant
/// input or unequal lengths.
pub fn ccf(x: &[f64], y: &[f64], max_lag: usize) -> Vec<f64> {
    let n = x.len();
    if n < 2 || y.len() != n {
        return Vec::new();
    }
    let xd = demean(x);
    let yd = demean(y);
    let sx = std_dev(&xd);
    let sy = std_dev(&yd);
    if !(sx > 0.0 && sy > 0.0) {
        return Vec::new();
    }
    let m = max_lag.min(n - 1) as isize;
    let norm = n as f64 * sx * sy;
    (-m..=m)
        .map(|k| {
            let mut s = 0.0;
            for i in 0..n as isize {
                let j = i + k;
                if j >= 0 && j < n as isize {
                    s += xd[i as usize] * yd[j as usize];
                }
            }
            s / norm
        })
        .collect()
}

/// Positions (fractional sample indices, linear interpolation) where the
/// signal changes sign. Exact zeros count once.
pub fn zero_crossings(x: &[f64]) -> Vec<f64> {
    let mut out = Vec::new();
    for i in 1..x.len() {
        let (a, b) = (x[i - 1], x[i]);
        if (a < 0.0 && b >= 0.0) || (a > 0.0 && b <= 0.0) {
            out.push(i as f64 - 1.0 + a / (a - b));
        }
    }
    out
}

/// Oscillation period and regularity from the zero crossings of an ACF
/// (Thornhill, Huang and Zhang 2003).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Regularity {
    /// Mean period, samples.
    pub period: f64,
    /// Standard deviation of the period estimates, samples.
    pub period_sd: f64,
    /// Regularity factor r = T̄p / (3 σ_Tp). r > 1 means a regular
    /// oscillation. Capped at 1e6 when σ is zero.
    pub r: f64,
    /// Number of period estimates used.
    pub count: usize,
}

/// Regularity of an oscillation from its ACF.
///
/// Reference: Thornhill, N. F., Huang, B. and Zhang, H. (2003). Detection of
/// multiple oscillations in control loops. Journal of Process Control 13,
/// 91–100. Each period estimate is the interval between alternate zero
/// crossings of the ACF, Tp,i = 2 (z_{i+1} − z_i) averaged over pairs; here
/// Tp,i = z_{i+2} − z_i, which is the same quantity without assuming the
/// half-periods are equal. The first crossing is skipped, as in the paper,
/// and at most 10 crossings are used. Needs at least 5 crossings (3
/// estimates); otherwise `None`.
///
/// Two guards keep noise from looking like an oscillation (the paper
/// applies the method to band-pass filtered data, where they hold): the ACF
/// must reach at least `min_amp` in magnitude between the first and third
/// crossings, and the mean period must be at least 4 samples.
pub fn acf_regularity(acf: &[f64], min_amp: f64) -> Option<Regularity> {
    let z: Vec<f64> = zero_crossings(acf).into_iter().take(11).collect();
    if z.len() < 5 {
        return None;
    }
    let lo = z[0].ceil() as usize;
    let hi = (z[2].floor() as usize).min(acf.len() - 1);
    let amp = acf[lo.min(hi)..=hi]
        .iter()
        .fold(0.0_f64, |m, v| m.max(v.abs()));
    if amp < min_amp {
        return None;
    }
    let periods: Vec<f64> = (1..z.len() - 2).map(|i| z[i + 2] - z[i]).collect();
    if periods.len() < 2 {
        return None;
    }
    let period = mean(&periods);
    if period < 4.0 {
        return None;
    }
    let sd = std_dev(&periods);
    let r = if sd > 0.0 {
        (period / (3.0 * sd)).min(1e6)
    } else {
        1e6
    };
    Some(Regularity {
        period,
        period_sd: sd,
        r,
        count: periods.len(),
    })
}

/// A one-sided power spectrum.
#[derive(Debug, Clone, PartialEq)]
pub struct Spectrum {
    /// Frequencies, cycles per sample (0 to 0.5).
    pub freq: Vec<f64>,
    /// Power per bin (variance per bin; sums to about the signal variance).
    pub power: Vec<f64>,
}

impl Spectrum {
    /// The frequency of the largest bin above `f_min`.
    pub fn peak(&self, f_min: f64) -> Option<(f64, f64)> {
        self.freq
            .iter()
            .zip(&self.power)
            .filter(|(f, _)| **f > f_min)
            .max_by(|a, b| a.1.total_cmp(b.1))
            .map(|(f, p)| (*f, *p))
    }

    /// Up to `max_n` local maxima above `f_min`, each at least `min_share`
    /// of the largest one and separated by a factor of 1.4 in frequency,
    /// largest first.
    pub fn peaks(&self, f_min: f64, max_n: usize, min_share: f64) -> Vec<(f64, f64)> {
        let mut cand: Vec<(f64, f64)> = Vec::new();
        for i in 1..self.power.len().saturating_sub(1) {
            let p = self.power[i];
            if self.freq[i] > f_min && p >= self.power[i - 1] && p >= self.power[i + 1] {
                cand.push((self.freq[i], p));
            }
        }
        cand.sort_by(|a, b| b.1.total_cmp(&a.1));
        let Some(top) = cand.first().map(|c| c.1) else {
            return Vec::new();
        };
        let mut out: Vec<(f64, f64)> = Vec::new();
        for (f, p) in cand {
            if p < min_share * top || out.len() >= max_n {
                break;
            }
            if out.iter().all(|(g, _)| f / g > 1.4 || g / f > 1.4) {
                out.push((f, p));
            }
        }
        out
    }
}

/// Welch power spectrum: Hann-windowed segments of `seg_len` samples (a
/// power of two is fastest) with 50 % overlap, each detrended. `seg_len` is
/// reduced to the signal length if needed. Empty for fewer than 8 samples.
pub fn welch(x: &[f64], seg_len: usize) -> Spectrum {
    let n = x.len();
    if n < 8 {
        return Spectrum {
            freq: Vec::new(),
            power: Vec::new(),
        };
    }
    let l = seg_len.clamp(8, n);
    let step = (l / 2).max(1);
    let w: Vec<f64> = (0..l)
        .map(|i| 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / l as f64).cos())
        .collect();
    let wss: f64 = w.iter().map(|v| v * v).sum();
    let nb = l / 2 + 1;
    let mut acc = vec![0.0; nb];
    let mut count = 0usize;
    let mut planner = FftPlanner::new();
    let fft = planner.plan_fft_forward(l);
    let mut start = 0;
    while start + l <= n {
        let seg = detrend(&x[start..start + l]);
        let mut buf: Vec<Complex<f64>> = seg
            .iter()
            .zip(&w)
            .map(|(v, wi)| Complex::new(v * wi, 0.0))
            .collect();
        fft.process(&mut buf);
        for (k, a) in acc.iter_mut().enumerate() {
            // One-sided: double every bin except DC and Nyquist.
            let two = if k == 0 || (l.is_multiple_of(2) && k == l / 2) {
                1.0
            } else {
                2.0
            };
            *a += two * buf[k].norm_sqr() / (wss * l as f64);
        }
        count += 1;
        start += step;
    }
    let freq = (0..nb).map(|k| k as f64 / l as f64).collect();
    let power = acc.iter().map(|a| a / count.max(1) as f64).collect();
    Spectrum { freq, power }
}

/// Keeps only the frequencies between `f_lo` and `f_hi` (cycles per sample)
/// by zeroing the other FFT bins of the mean-removed signal. A brick-wall
/// filter: adequate for picking one oscillation out of several, as in
/// Thornhill, Huang and Zhang (2003), which also filters in the frequency
/// domain.
pub fn bandpass(x: &[f64], f_lo: f64, f_hi: f64) -> Vec<f64> {
    let n = x.len();
    if n < 4 {
        return vec![0.0; n];
    }
    let mut buf: Vec<Complex<f64>> = demean(x).iter().map(|v| Complex::new(*v, 0.0)).collect();
    fft_forward(&mut buf);
    for (k, c) in buf.iter_mut().enumerate() {
        let f = k.min(n - k) as f64 / n as f64;
        if f < f_lo || f > f_hi {
            *c = Complex::new(0.0, 0.0);
        }
    }
    fft_inverse(&mut buf);
    buf.iter().map(|c| c.re / n as f64).collect()
}

/// An autoregressive model xₙ = Σₖ aₖ xₙ₋ₖ + eₙ of the mean-removed signal.
#[derive(Debug, Clone, PartialEq)]
pub struct ArModel {
    /// Coefficients a₁ … a_p.
    pub a: Vec<f64>,
    /// Residual variance σₑ².
    pub sigma2: f64,
}

impl ArModel {
    /// The first `n` impulse-response coefficients ψ of 1 / (1 − Σ aₖ q⁻ᵏ):
    /// ψ₀ = 1, ψⱼ = Σₖ aₖ ψⱼ₋ₖ.
    pub fn impulse(&self, n: usize) -> Vec<f64> {
        let mut psi = Vec::with_capacity(n);
        for j in 0..n {
            if j == 0 {
                psi.push(1.0);
                continue;
            }
            let mut s = 0.0;
            for (k, ak) in self.a.iter().enumerate() {
                if k < j {
                    s += ak * psi[j - k - 1];
                }
            }
            psi.push(s);
        }
        psi
    }
}

/// Least-squares AR fit of order `order` (normal equations). `None` if
/// there are fewer than 10 samples per coefficient or the equations are
/// singular.
pub fn ar_fit(x: &[f64], order: usize) -> Option<ArModel> {
    let n = x.len();
    if order == 0 || n < 10 * order {
        return None;
    }
    let d = demean(x);
    let mut ata = lt_sim::linalg::Mat::zeros(order, order);
    let mut atb = vec![0.0; order];
    for t in order..n {
        for i in 0..order {
            let xi = d[t - 1 - i];
            atb[i] += xi * d[t];
            for j in 0..order {
                ata.set(i, j, ata.get(i, j) + xi * d[t - 1 - j]);
            }
        }
    }
    let a = ata.solve(&atb)?;
    let mut ss = 0.0;
    for t in order..n {
        let pred: f64 = (0..order).map(|i| a[i] * d[t - 1 - i]).sum();
        ss += (d[t] - pred).powi(2);
    }
    let sigma2 = ss / (n - order) as f64;
    a.iter()
        .all(|v| v.is_finite())
        .then_some(ArModel { a, sigma2 })
}

/// Squared-bicoherence summary.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bicoherence {
    /// Non-Gaussianity index.
    pub ngi: f64,
    /// Nonlinearity index.
    pub nli: f64,
    /// Largest squared bicoherence.
    pub max: f64,
    /// Where the largest value is, cycles per sample (f1, f2).
    pub at: (f64, f64),
    /// Segments averaged.
    pub segments: usize,
    /// Significance threshold χ²(2, α = 0.05) / (2 K) = 5.99 / (2 K).
    pub critical: f64,
}

/// Squared bicoherence and the NGI and NLI indices.
///
/// Reference: Choudhury, M. A. A. S., Shah, S. L. and Thornhill, N. F.
/// (2004). Diagnosis of poor control-loop performance using higher-order
/// statistics. Automatica 40, 1719–1728; and the 2008 book by the same
/// authors. The squared bicoherence is
/// bic²(f1, f2) = |E[X(f1) X(f2) X*(f1+f2)]|² / (E[|X(f1) X(f2)|²] E[|X(f1+f2)|²]),
/// estimated over K Hann-windowed, 50 %-overlapped segments of `seg_len`
/// samples, in the principal domain 0 < f2 ≤ f1, f1 + f2 < 1/2, leaving
/// out bins below `guard` for both frequencies. The guard is not in the
/// paper: a deterministic sinusoid leaks into the neighbouring bins of a
/// Hann window with locked phases, which reads as phase coupling at pairs
/// with a small f2. Callers place the fundamental above the guard (about 8
/// bins per segment) and use a guard of 6.
/// A value is significant if it exceeds χ²α(2) / (2K) with α = 0.05.
/// NGI = mean of the significant values − the threshold (0 if none);
/// NLI = |max − (robust mean + 2 robust σ)|, the robust statistics leaving
/// out the top and bottom 10 % of values. NGI > 0 suggests a non-Gaussian
/// signal and NLI > 0 a nonlinear one; the decision thresholds are set by
/// the caller.
///
/// Status: written from secondary descriptions; not yet checked against the
/// 2004 paper (VERIFY DIAG-05). Needs at least 8 segments; returns
/// `None` otherwise or for a constant signal.
pub fn bicoherence(x: &[f64], seg_len: usize, guard: usize) -> Option<Bicoherence> {
    let l = seg_len.max(16);
    let step = l / 2;
    if x.len() < l {
        return None;
    }
    let k_seg = (x.len() - l) / step + 1;
    if k_seg < 8 {
        return None;
    }
    let w: Vec<f64> = (0..l)
        .map(|i| 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / l as f64).cos())
        .collect();
    let mut planner = FftPlanner::new();
    let fft = planner.plan_fft_forward(l);
    let half = l / 2;
    // Principal-domain index pairs.
    let mut pairs = Vec::new();
    for f1 in guard.max(1)..half {
        for f2 in guard.max(1)..=f1 {
            if f1 + f2 < half {
                pairs.push((f1, f2));
            }
        }
    }
    if pairs.is_empty() {
        return None;
    }
    let mut num = vec![Complex::new(0.0, 0.0); pairs.len()];
    let mut d1 = vec![0.0; pairs.len()];
    let mut d2 = vec![0.0; pairs.len()];
    for s in 0..k_seg {
        let seg = demean(&x[s * step..s * step + l]);
        let mut buf: Vec<Complex<f64>> = seg
            .iter()
            .zip(&w)
            .map(|(v, wi)| Complex::new(v * wi, 0.0))
            .collect();
        fft.process(&mut buf);
        for (p, (f1, f2)) in pairs.iter().enumerate() {
            let a = buf[*f1] * buf[*f2];
            let c = buf[f1 + f2];
            num[p] += a * c.conj();
            d1[p] += a.norm_sqr();
            d2[p] += c.norm_sqr();
        }
    }
    let kf = k_seg as f64;
    let bic: Vec<f64> = (0..pairs.len())
        .map(|p| {
            let den = (d1[p] / kf) * (d2[p] / kf);
            if den > 0.0 {
                (num[p] / kf).norm_sqr() / den
            } else {
                0.0
            }
        })
        .collect();
    if bic.iter().all(|b| *b == 0.0) {
        return None;
    }
    let critical = 5.99 / (2.0 * kf);
    let sig: Vec<f64> = bic.iter().copied().filter(|b| *b > critical).collect();
    let ngi = if sig.is_empty() {
        0.0
    } else {
        mean(&sig) - critical
    };
    let (imax, max) = bic
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .map(|(i, v)| (i, *v))
        .unwrap_or((0, 0.0));
    let mut sorted = bic.clone();
    sorted.sort_by(f64::total_cmp);
    let cut = sorted.len() / 10;
    let robust = &sorted[cut..sorted.len() - cut];
    let nli = (max - (mean(robust) + 2.0 * std_dev(robust))).abs();
    let (f1, f2) = pairs[imax];
    Some(Bicoherence {
        ngi,
        nli,
        max,
        at: (f1 as f64 / l as f64, f2 as f64 / l as f64),
        segments: k_seg,
        critical,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use approx::assert_abs_diff_eq;
    use lt_core::rng::Rng;
    use std::f64::consts::PI;

    fn sine(n: usize, period: f64, phase: f64) -> Vec<f64> {
        (0..n)
            .map(|i| (2.0 * PI * i as f64 / period + phase).sin())
            .collect()
    }

    fn noise(n: usize, seed: u64) -> Vec<f64> {
        let mut r = Rng::seeded(seed);
        (0..n).map(|_| r.normal()).collect()
    }

    #[test]
    fn moments_of_a_sine() {
        // Analytic: a sine has variance 1/2 and kurtosis 3/2.
        let x = sine(10_000, 50.0, 0.3);
        assert_abs_diff_eq!(variance(&x), 0.5, epsilon = 1e-3);
        assert_abs_diff_eq!(kurtosis(&x), 1.5, epsilon = 1e-3);
        assert_abs_diff_eq!(kurtosis(&noise(200_000, 1)), 3.0, epsilon = 0.05);
    }

    #[test]
    fn detrend_removes_a_line() {
        let x: Vec<f64> = (0..100).map(|i| 3.0 + 0.5 * i as f64).collect();
        assert!(detrend(&x).iter().all(|v| v.abs() < 1e-9));
    }

    #[test]
    fn acf_of_a_sine_is_a_cosine() {
        // Analytic: the (biased) ACF of a sine of period P is
        // cos(2πk/P)·(1 − k/N).
        let n = 4000;
        let r = acf(&sine(n, 40.0, 0.0), 200);
        for (k, v) in r.iter().enumerate() {
            let want = (2.0 * PI * k as f64 / 40.0).cos() * (1.0 - k as f64 / n as f64);
            assert_abs_diff_eq!(*v, want, epsilon = 0.01);
        }
    }

    #[test]
    fn regularity_separates_a_sine_from_noise() {
        let reg = acf_regularity(&acf(&sine(4000, 40.0, 0.0), 500), 0.1).unwrap();
        assert_abs_diff_eq!(reg.period, 40.0, epsilon = 0.2);
        assert!(reg.r > 10.0, "{reg:?}");
        let noisy = acf(&noise(4000, 7), 500);
        if let Some(r) = acf_regularity(&noisy, 0.1) {
            assert!(r.r < 1.0, "{r:?}");
        }
    }

    #[test]
    fn ccf_is_odd_for_quadrature_and_even_for_antiphase() {
        let u = sine(2000, 50.0, 0.0);
        let y_quad = sine(2000, 50.0, PI / 2.0);
        let y_anti: Vec<f64> = u.iter().map(|v| -v).collect();
        let c = ccf(&u, &y_quad, 25);
        assert!(c[25].abs() < 0.02, "r(0) = {}", c[25]);
        let c = ccf(&u, &y_anti, 25);
        assert_abs_diff_eq!(c[25], -1.0, epsilon = 0.01);
    }

    #[test]
    fn welch_finds_the_sine_and_its_power() {
        let x = sine(8192, 32.0, 0.0);
        let s = welch(&x, 256);
        let (f, _) = s.peak(0.0).unwrap();
        assert_abs_diff_eq!(f, 1.0 / 32.0, epsilon = 1.0 / 256.0);
        // Parseval: the bins sum to the variance (1/2).
        assert_abs_diff_eq!(s.power.iter().sum::<f64>(), 0.5, epsilon = 0.02);
    }

    #[test]
    fn bandpass_keeps_one_of_two_oscillations() {
        let a = sine(4096, 16.0, 0.0);
        let b = sine(4096, 256.0, 1.0);
        let x: Vec<f64> = a.iter().zip(&b).map(|(p, q)| p + q).collect();
        let y = bandpass(&x, 1.0 / 32.0, 1.0 / 8.0);
        let err: f64 = y.iter().zip(&a).map(|(p, q)| (p - q).powi(2)).sum::<f64>() / 4096.0;
        assert!(err < 1e-3, "{err}");
    }

    #[test]
    fn ar1_fit_and_minimum_variance_ratio() {
        // Analytic: for xₙ = a xₙ₋₁ + eₙ, var(x) = σ²/(1 − a²) and the
        // b-step minimum variance is σ²(1 − a^{2b})/(1 − a²), so the Harris
        // ratio is 1 − a^{2b}.
        let a = 0.8;
        let e = noise(40_000, 3);
        let mut x = vec![0.0; e.len()];
        for i in 1..e.len() {
            x[i] = a * x[i - 1] + e[i];
        }
        let m = ar_fit(&x, 1).unwrap();
        assert_abs_diff_eq!(m.a[0], a, epsilon = 0.01);
        assert_abs_diff_eq!(m.sigma2, 1.0, epsilon = 0.03);
        let psi = m.impulse(3);
        assert_abs_diff_eq!(psi[2], a * a, epsilon = 0.02);
        let mv: f64 = m.sigma2 * psi.iter().map(|p| p * p).sum::<f64>();
        assert_abs_diff_eq!(mv / variance(&x), 1.0 - a.powi(6), epsilon = 0.02);
    }

    #[test]
    fn bicoherence_is_high_for_phase_coupling_and_low_for_noise() {
        // A sawtooth has every harmonic with locked phases, so the
        // bicoherence at harmonic pairs is close to 1. Gaussian noise has
        // none: NGI stays near zero.
        let n = 8192;
        let mut r = Rng::seeded(11);
        let saw: Vec<f64> = (0..n)
            .map(|i| ((i % 16) as f64 / 16.0 - 0.5) + 0.05 * r.normal())
            .collect();
        let b = bicoherence(&saw, 128, 6).unwrap();
        assert!(b.max > 0.8 && b.ngi > 0.05, "{b:?}");
        let g = bicoherence(&noise(n, 5), 128, 6).unwrap();
        assert!(g.ngi < 0.01 && g.max < 0.3, "{g:?}");
        // A sine with a little noise is linear: no coupling outside the
        // guard.
        let sn: Vec<f64> = sine(n, 16.0, 0.4)
            .iter()
            .zip(noise(n, 6))
            .map(|(a, b)| 3.0 * a + 0.1 * b)
            .collect();
        let g = bicoherence(&sn, 128, 6).unwrap();
        assert!(g.ngi < 0.01 && g.max < 0.3, "{g:?}");
        assert!(bicoherence(&noise(100, 5), 128, 6).is_none());
    }

    #[test]
    fn degenerate_input_never_panics() {
        for x in [vec![], vec![1.0], vec![2.0; 50]] {
            let _ = acf(&x, 10);
            let _ = ccf(&x, &x, 10);
            let _ = welch(&x, 16);
            let _ = bandpass(&x, 0.1, 0.2);
            let _ = ar_fit(&x, 2);
            let _ = bicoherence(&x, 16, 2);
            let _ = acf_regularity(&x, 0.1);
            let _ = detrend(&x);
        }
        assert!(acf(&[2.0; 50], 10).is_empty());
    }
}
