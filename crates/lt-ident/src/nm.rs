//! Nelder–Mead simplex minimisation.
//!
//! Reference: J. A. Nelder and R. Mead, "A simplex method for function
//! minimization", Computer Journal 7(4), 1965, pp. 308–313. Standard
//! coefficients: reflection 1, expansion 2, contraction 0.5, shrink 0.5, as
//! in J. C. Lagarias et al., "Convergence properties of the Nelder–Mead
//! simplex method in low dimensions", SIAM J. Optim. 9(1), 1998.
//!
//! Unconstrained; callers impose bounds with a penalty.

/// Result of a minimisation.
#[derive(Debug, Clone, PartialEq)]
pub struct NmResult {
    /// Best point found.
    pub x: Vec<f64>,
    /// Function value at `x`.
    pub f: f64,
    /// Function evaluations used.
    pub evals: usize,
}

/// Minimises `f` from `x0` with initial simplex steps `step`. Stops when
/// the spread of function values over the simplex falls below
/// `ftol·(|f_best| + 1e-30)` and the simplex is smaller than `xtol` in every
/// coordinate, or after `max_evals` evaluations.
pub fn minimise<F: FnMut(&[f64]) -> f64>(
    mut f: F,
    x0: &[f64],
    step: &[f64],
    ftol: f64,
    xtol: f64,
    max_evals: usize,
) -> NmResult {
    let n = x0.len();
    let mut pts: Vec<Vec<f64>> = Vec::with_capacity(n + 1);
    pts.push(x0.to_vec());
    for i in 0..n {
        let mut p = x0.to_vec();
        p[i] += step.get(i).copied().unwrap_or(1.0);
        pts.push(p);
    }
    let mut vals: Vec<f64> = pts.iter().map(|p| f(p)).collect();
    let mut evals = n + 1;
    let at = |c: &[f64], d: &[f64], t: f64| -> Vec<f64> {
        c.iter().zip(d).map(|(ci, di)| ci + t * (di - ci)).collect()
    };
    while evals < max_evals {
        let mut idx: Vec<usize> = (0..=n).collect();
        idx.sort_by(|&a, &b| vals[a].total_cmp(&vals[b]));
        pts = idx.iter().map(|&i| pts[i].clone()).collect();
        vals = idx.iter().map(|&i| vals[i]).collect();
        let spread = (vals[n] - vals[0]).abs();
        let size = (0..n)
            .map(|j| {
                pts.iter()
                    .map(|p| (p[j] - pts[0][j]).abs())
                    .fold(0.0, f64::max)
            })
            .fold(0.0, f64::max);
        if spread <= ftol * (vals[0].abs() + 1e-30) && size <= xtol {
            break;
        }
        let centroid: Vec<f64> = (0..n)
            .map(|j| pts[..n].iter().map(|p| p[j]).sum::<f64>() / n as f64)
            .collect();
        let worst = pts[n].clone();
        let xr = at(&centroid, &worst, -1.0);
        let fr = f(&xr);
        evals += 1;
        if fr < vals[0] {
            let xe = at(&centroid, &worst, -2.0);
            let fe = f(&xe);
            evals += 1;
            if fe < fr {
                pts[n] = xe;
                vals[n] = fe;
            } else {
                pts[n] = xr;
                vals[n] = fr;
            }
            continue;
        }
        if fr < vals[n - 1] {
            pts[n] = xr;
            vals[n] = fr;
            continue;
        }
        let (xc, fc) = if fr < vals[n] {
            let xc = at(&centroid, &worst, -0.5);
            let fc = f(&xc);
            (xc, fc)
        } else {
            let xc = at(&centroid, &worst, 0.5);
            let fc = f(&xc);
            (xc, fc)
        };
        evals += 1;
        if fc < vals[n].min(fr) {
            pts[n] = xc;
            vals[n] = fc;
            continue;
        }
        let best = pts[0].clone();
        for i in 1..=n {
            pts[i] = at(&best, &pts[i], 0.5);
            vals[i] = f(&pts[i]);
        }
        evals += n;
    }
    let (i, _) = vals.iter().enumerate().fold(
        (0, f64::INFINITY),
        |b, (i, &v)| if v < b.1 { (i, v) } else { b },
    );
    NmResult {
        x: pts[i].clone(),
        f: vals[i],
        evals,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use approx::assert_relative_eq;

    #[test]
    fn rosenbrock() {
        let r = minimise(
            |x| 100.0 * (x[1] - x[0] * x[0]).powi(2) + (1.0 - x[0]).powi(2),
            &[-1.2, 1.0],
            &[0.5, 0.5],
            1e-14,
            1e-9,
            10_000,
        );
        assert_relative_eq!(r.x[0], 1.0, epsilon = 1e-5);
        assert_relative_eq!(r.x[1], 1.0, epsilon = 1e-5);
    }

    #[test]
    fn quadratic_3d() {
        let r = minimise(
            |x| (x[0] - 1.0).powi(2) + 2.0 * (x[1] + 2.0).powi(2) + 3.0 * (x[2] - 0.5).powi(2),
            &[0.0, 0.0, 0.0],
            &[1.0, 1.0, 1.0],
            1e-15,
            1e-9,
            10_000,
        );
        for (a, b) in r.x.iter().zip([1.0, -2.0, 0.5]) {
            assert_relative_eq!(*a, b, epsilon = 1e-6);
        }
    }
}
