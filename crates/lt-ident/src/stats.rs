//! Fit statistics and a Student-t quantile.

/// Two-sided 95 % standard normal quantile z(0.975).
pub const Z_975: f64 = 1.959_963_984_540_054;

/// Arithmetic mean. NaN for an empty slice.
pub fn mean(x: &[f64]) -> f64 {
    x.iter().sum::<f64>() / x.len() as f64
}

/// Student-t quantile from the normal quantile `z` for `dof` degrees of
/// freedom, by the Cornish–Fisher expansion
///
/// ```text
/// t ≈ z + (z³ + z)/(4ν) + (5z⁵ + 16z³ + 3z)/(96ν²)
///       + (3z⁷ + 19z⁵ + 17z³ − 15z)/(384ν³)
///       + (79z⁹ + 776z⁷ + 1482z⁵ − 1920z³ − 945z)/(92160ν⁴)
/// ```
///
/// Reference: M. Abramowitz and I. A. Stegun, *Handbook of Mathematical
/// Functions*, 1964, eq. 26.7.5. Accurate to about 1e-3 for ν ≥ 5 at the
/// 97.5 % point; ν < 1 is treated as 1.
pub fn t_quantile(z: f64, dof: f64) -> f64 {
    let v = dof.max(1.0);
    let z2 = z * z;
    let z3 = z2 * z;
    let z5 = z3 * z2;
    let z7 = z5 * z2;
    let z9 = z7 * z2;
    z + (z3 + z) / (4.0 * v)
        + (5.0 * z5 + 16.0 * z3 + 3.0 * z) / (96.0 * v * v)
        + (3.0 * z7 + 19.0 * z5 + 17.0 * z3 - 15.0 * z) / (384.0 * v.powi(3))
        + (79.0 * z9 + 776.0 * z7 + 1482.0 * z5 - 1920.0 * z3 - 945.0 * z) / (92160.0 * v.powi(4))
}

/// How well a model output matches the data.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FitQuality {
    /// Number of samples.
    pub n: usize,
    /// Number of fitted parameters.
    pub params: usize,
    /// Sum of squared residuals, (% of span)².
    pub sse: f64,
    /// Root mean square residual, % of span.
    pub rmse: f64,
    /// RMSE divided by the range of the data (max − min).
    pub nrmse: f64,
    /// Coefficient of determination 1 − SSE/SST.
    pub r2: f64,
    /// Bayesian information criterion N·ln(SSE/N) + p·ln N
    /// (G. Schwarz, "Estimating the dimension of a model", Ann. Statist.
    /// 6(2), 1978, for Gaussian residuals).
    pub bic: f64,
}

/// Computes [`FitQuality`] for data `y`, model output `yhat` and `params`
/// fitted parameters.
pub fn quality(y: &[f64], yhat: &[f64], params: usize) -> FitQuality {
    let n = y.len().min(yhat.len());
    let nf = n as f64;
    let sse: f64 = y.iter().zip(yhat).map(|(a, b)| (a - b).powi(2)).sum();
    let m = mean(&y[..n]);
    let sst: f64 = y[..n].iter().map(|a| (a - m).powi(2)).sum();
    let (lo, hi) = y[..n]
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), &v| {
            (l.min(v), h.max(v))
        });
    let rmse = (sse / nf).sqrt();
    let range = hi - lo;
    // A floor keeps the BIC finite for a perfect fit.
    let floor = 1e-300;
    FitQuality {
        n,
        params,
        sse,
        rmse,
        nrmse: if range > 0.0 {
            rmse / range
        } else {
            f64::INFINITY
        },
        r2: if sst > 0.0 { 1.0 - sse / sst } else { 0.0 },
        bic: nf * (sse / nf).max(floor).ln() + params as f64 * nf.ln(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use approx::assert_relative_eq;

    #[test]
    fn t_quantiles_match_tables() {
        // Abramowitz and Stegun Table 26.10, two-sided 95 %.
        assert_relative_eq!(t_quantile(Z_975, 5.0), 2.571, epsilon = 2e-3);
        assert_relative_eq!(t_quantile(Z_975, 10.0), 2.228, epsilon = 1e-3);
        assert_relative_eq!(t_quantile(Z_975, 30.0), 2.042, epsilon = 1e-3);
        assert_relative_eq!(t_quantile(Z_975, 1e9), Z_975, epsilon = 1e-6);
    }

    #[test]
    fn quality_of_known_residuals() {
        let y = [0.0, 1.0, 2.0, 3.0];
        let yhat = [0.0, 1.0, 2.0, 2.0];
        let q = quality(&y, &yhat, 2);
        assert_relative_eq!(q.sse, 1.0);
        assert_relative_eq!(q.rmse, 0.5);
        assert_relative_eq!(q.nrmse, 0.5 / 3.0);
        assert_relative_eq!(q.r2, 1.0 - 1.0 / 5.0);
        assert_relative_eq!(q.bic, 4.0 * (0.25f64).ln() + 2.0 * 4f64.ln());
    }
}
