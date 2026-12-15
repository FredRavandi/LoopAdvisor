//! Levenberg–Marquardt non-linear least squares with a finite-difference
//! Jacobian.
//!
//! Minimises S(p) = Σ rᵢ(p)². Each iteration solves
//!
//! ```text
//! (JᵀJ + μ·diag(JᵀJ))·δ = −Jᵀr
//! ```
//!
//! accepts p + δ if S decreases (μ ← μ/3) and otherwise raises μ (μ ← 4μ).
//! J is computed by central differences with per-parameter steps.
//!
//! References: D. W. Marquardt, "An algorithm for least-squares estimation
//! of nonlinear parameters", J. SIAM 11(2), 1963, pp. 431–441;
//! K. Madsen, H. B. Nielsen and O. Tingleff, *Methods for Non-Linear Least
//! Squares Problems*, 2nd ed., DTU, 2004, §3.2.
//!
//! The parameter covariance at the optimum is s²·(JᵀJ)⁻¹ with
//! s² = S/(N − p) (Gauss–Newton approximation; G. A. F. Seber and
//! C. J. Wild, *Nonlinear Regression*, Wiley, 1989, §2.1). It assumes white
//! residuals, so it is optimistic for coloured noise.

use lt_sim::linalg::Mat;

/// Result of a fit.
#[derive(Debug, Clone, PartialEq)]
pub struct LmResult {
    /// Fitted parameters.
    pub p: Vec<f64>,
    /// Residuals at `p`.
    pub r: Vec<f64>,
    /// Sum of squared residuals at `p`.
    pub sse: f64,
    /// Parameter covariance s²·(JᵀJ)⁻¹, if JᵀJ is invertible and N > p.
    pub covariance: Option<Mat>,
    /// Iterations used.
    pub iterations: usize,
}

fn sse(r: &[f64]) -> f64 {
    r.iter().map(|v| v * v).sum()
}

/// Central-difference Jacobian of `f` at `p`. `None` if any evaluation
/// fails.
fn jacobian<F: FnMut(&[f64]) -> Option<Vec<f64>>>(
    f: &mut F,
    p: &[f64],
    h: &[f64],
    m: usize,
) -> Option<Mat> {
    let n = p.len();
    let mut j = Mat::zeros(m, n);
    let mut q = p.to_vec();
    for k in 0..n {
        q[k] = p[k] + h[k];
        let rp = f(&q)?;
        q[k] = p[k] - h[k];
        let rm = f(&q)?;
        q[k] = p[k];
        for i in 0..m {
            j.set(i, k, (rp[i] - rm[i]) / (2.0 * h[k]));
        }
    }
    Some(j)
}

fn normal_equations(j: &Mat, r: &[f64]) -> (Mat, Vec<f64>) {
    let (m, n) = (j.rows(), j.cols());
    let mut jtj = Mat::zeros(n, n);
    for a in 0..n {
        for b in a..n {
            let s: f64 = (0..m).map(|i| j.get(i, a) * j.get(i, b)).sum();
            jtj.set(a, b, s);
            jtj.set(b, a, s);
        }
    }
    let jtr = (0..n)
        .map(|a| r.iter().enumerate().map(|(i, ri)| j.get(i, a) * ri).sum())
        .collect();
    (jtj, jtr)
}

/// Fits `f` (returning the residual vector, or `None` where the model is
/// undefined) from `p0`, with finite-difference steps `h`. Returns `None`
/// if `f` fails at `p0`.
pub fn levenberg_marquardt<F: FnMut(&[f64]) -> Option<Vec<f64>>>(
    mut f: F,
    p0: &[f64],
    h: &[f64],
    max_iter: usize,
) -> Option<LmResult> {
    let n = p0.len();
    let mut p = p0.to_vec();
    let mut r = f(&p)?;
    let m = r.len();
    let mut s = sse(&r);
    let mut mu = -1.0;
    let mut iterations = 0;
    let mut j = jacobian(&mut f, &p, h, m)?;
    let (mut jtj, mut jtr) = normal_equations(&j, &r);
    while iterations < max_iter {
        iterations += 1;
        if mu < 0.0 {
            let dmax = (0..n).map(|k| jtj.get(k, k)).fold(0.0, f64::max);
            mu = 1e-3 * dmax.max(1e-300);
        }
        let mut a = jtj.clone();
        for k in 0..n {
            let d = jtj.get(k, k).max(1e-12 * (1.0 + jtj.get(k, k)));
            a.set(k, k, jtj.get(k, k) + mu * d);
        }
        let neg: Vec<f64> = jtr.iter().map(|v| -v).collect();
        let Some(delta) = a.solve(&neg) else {
            mu *= 4.0;
            continue;
        };
        let trial: Vec<f64> = p.iter().zip(&delta).map(|(a, b)| a + b).collect();
        let accepted = match f(&trial) {
            Some(rt) => {
                let st = sse(&rt);
                if st < s {
                    let rel = (s - st) / s.max(1e-300);
                    p = trial;
                    r = rt;
                    s = st;
                    mu /= 3.0;
                    let small_step = delta
                        .iter()
                        .zip(&p)
                        .all(|(d, x)| d.abs() <= 1e-10 * (x.abs() + 1e-10));
                    j = jacobian(&mut f, &p, h, m)?;
                    (jtj, jtr) = normal_equations(&j, &r);
                    if rel < 1e-12 || small_step {
                        break;
                    }
                    true
                } else {
                    false
                }
            }
            None => false,
        };
        if !accepted {
            mu *= 4.0;
            if mu > 1e16 {
                break;
            }
        }
    }
    let covariance = if m > n {
        jtj.inverse().map(|inv| inv.scale(s / (m - n) as f64))
    } else {
        None
    };
    Some(LmResult {
        p,
        r,
        sse: s,
        covariance,
        iterations,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use approx::assert_relative_eq;

    #[test]
    fn exponential_decay_exact_data() {
        let t: Vec<f64> = (0..50).map(|k| k as f64 * 0.2).collect();
        let y: Vec<f64> = t.iter().map(|&t| 3.0 * (-0.7 * t).exp() + 0.5).collect();
        let res = levenberg_marquardt(
            |p| {
                Some(
                    t.iter()
                        .zip(&y)
                        .map(|(&t, &y)| y - (p[0] * (-p[1] * t).exp() + p[2]))
                        .collect(),
                )
            },
            &[1.0, 0.2, 0.0],
            &[1e-6, 1e-6, 1e-6],
            200,
        )
        .unwrap();
        assert_relative_eq!(res.p[0], 3.0, epsilon = 1e-7);
        assert_relative_eq!(res.p[1], 0.7, epsilon = 1e-7);
        assert_relative_eq!(res.p[2], 0.5, epsilon = 1e-7);
    }

    #[test]
    fn rosenbrock_residuals() {
        let res = levenberg_marquardt(
            |p| Some(vec![10.0 * (p[1] - p[0] * p[0]), 1.0 - p[0]]),
            &[-1.2, 1.0],
            &[1e-7, 1e-7],
            500,
        )
        .unwrap();
        assert_relative_eq!(res.p[0], 1.0, epsilon = 1e-6);
        assert_relative_eq!(res.p[1], 1.0, epsilon = 1e-6);
    }

    #[test]
    fn straight_line_covariance_matches_ols() {
        // For a linear model the LM covariance equals the OLS formula:
        // var(slope) = s²/Σ(x − x̄)².
        let x: Vec<f64> = (0..10).map(|k| k as f64).collect();
        let y = [0.1, 1.2, 1.9, 3.2, 3.9, 5.1, 6.0, 6.8, 8.1, 9.0];
        let res = levenberg_marquardt(
            |p| {
                Some(
                    x.iter()
                        .zip(&y)
                        .map(|(&x, &y)| y - (p[0] + p[1] * x))
                        .collect(),
                )
            },
            &[0.0, 0.0],
            &[1e-4, 1e-4],
            100,
        )
        .unwrap();
        let s2 = res.sse / 8.0;
        let sxx: f64 = x.iter().map(|v| (v - 4.5).powi(2)).sum();
        let cov = res.covariance.unwrap();
        assert_relative_eq!(cov.get(1, 1), s2 / sxx, max_relative = 1e-6);
    }
}
