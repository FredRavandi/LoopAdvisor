//! Graphical (hand) FOPDT estimates from one open-loop step, used to
//! cross-check the fitted model.
//!
//! All methods take the response normalised to f(t) = (y(t) − y0)/(y∞ − y0)
//! with t measured from the input step, crossings interpolated linearly
//! between samples, and K = (y∞ − y0)/Δu.
//!
//! - Two-point (C. L. Smith, *Digital Computer Process Control*, 1972):
//!   τ = 1.5·(t63.2 − t28.3), θ = t63.2 − τ.
//! - Sundaresan and Krishnaswamy (K. R. Sundaresan and P. R. Krishnaswamy,
//!   "Estimation of time delay time constant parameters in time, frequency,
//!   and Laplace domains", Can. J. Chem. Eng. 56, 1978): with t1 at 35.3 %
//!   and t2 at 85.3 %, τ = 0.67·(t2 − t1), θ = 1.3·t1 − 0.29·t2.
//! - Tangent (J. G. Ziegler and N. B. Nichols, "Optimum settings for
//!   automatic controllers", Trans. ASME 64, 1942): the tangent at the point
//!   of steepest slope meets y0 at t = θ and y∞ at t = θ + τ.
//!
//! For an exact FOPDT response the two-point and tangent methods are exact
//! in continuous time; Sundaresan–Krishnaswamy is within about 1 %.

use lt_core::units::{PercentPerPercent, Seconds};

/// A graphical FOPDT estimate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GraphicalEstimate {
    /// Gain.
    pub k: PercentPerPercent,
    /// Time constant.
    pub tau: Seconds,
    /// Dead time.
    pub theta: Seconds,
}

/// One recorded step response.
#[derive(Debug, Clone, Copy)]
pub struct StepRecord<'a> {
    /// Sample period.
    pub dt: Seconds,
    /// PV samples from t = 0, % of span.
    pub y: &'a [f64],
    /// Time of the input step.
    pub t_step: Seconds,
    /// Input step size, % of span.
    pub du: f64,
    /// PV before the step.
    pub y0: f64,
    /// Final PV.
    pub y_final: f64,
}

impl StepRecord<'_> {
    fn gain(&self) -> Option<f64> {
        let k = (self.y_final - self.y0) / self.du;
        (k.is_finite() && k != 0.0).then_some(k)
    }

    /// Time after the step at which the normalised response first reaches
    /// `level`.
    fn crossing(&self, level: f64) -> Option<f64> {
        let h = self.dt.get();
        let span = self.y_final - self.y0;
        let f = |v: f64| (v - self.y0) / span;
        let k0 = (self.t_step.get() / h).ceil() as usize;
        for k in (k0 + 1)..self.y.len() {
            let (a, b) = (f(self.y[k - 1]), f(self.y[k]));
            if a < level && b >= level {
                let w = (level - a) / (b - a);
                return Some((k as f64 - 1.0 + w) * h - self.t_step.get());
            }
        }
        None
    }

    fn estimate(&self, tau: f64, theta: f64) -> Option<GraphicalEstimate> {
        let k = self.gain()?;
        (tau > 0.0).then_some(GraphicalEstimate {
            k: PercentPerPercent::new(k),
            tau: Seconds::new(tau),
            theta: Seconds::new(theta.max(0.0)),
        })
    }
}

/// Smith's two-point method.
pub fn two_point(r: &StepRecord<'_>) -> Option<GraphicalEstimate> {
    let t28 = r.crossing(0.283)?;
    let t63 = r.crossing(0.632)?;
    let tau = 1.5 * (t63 - t28);
    r.estimate(tau, t63 - tau)
}

/// Sundaresan and Krishnaswamy's method.
pub fn sundaresan_krishnaswamy(r: &StepRecord<'_>) -> Option<GraphicalEstimate> {
    let t1 = r.crossing(0.353)?;
    let t2 = r.crossing(0.853)?;
    r.estimate(0.67 * (t2 - t1), 1.3 * t1 - 0.29 * t2)
}

/// Ziegler and Nichols's tangent method, using the steepest central
/// difference after the step.
pub fn tangent(r: &StepRecord<'_>) -> Option<GraphicalEstimate> {
    let h = r.dt.get();
    let span = r.y_final - r.y0;
    let k0 = (r.t_step.get() / h).ceil() as usize;
    let mut best: Option<(usize, f64)> = None;
    for k in (k0 + 1)..r.y.len().saturating_sub(1) {
        let slope = (r.y[k + 1] - r.y[k - 1]) / (2.0 * h) / span;
        if best.is_none_or(|(_, s)| slope > s) {
            best = Some((k, slope));
        }
    }
    let (k, slope) = best?;
    if slope <= 0.0 {
        return None;
    }
    let tk = k as f64 * h - r.t_step.get();
    let fk = (r.y[k] - r.y0) / span;
    let theta = tk - fk / slope;
    let tau = 1.0 / slope;
    r.estimate(tau, theta)
}

#[cfg(test)]
mod tests {
    use super::*;
    use approx::assert_relative_eq;

    fn fopdt_step(k: f64, tau: f64, theta: f64, h: f64, t_step: f64, n: usize) -> Vec<f64> {
        (0..n)
            .map(|i| {
                let t = i as f64 * h - t_step - theta;
                if t > 0.0 {
                    10.0 + k * 2.0 * (1.0 - (-t / tau).exp())
                } else {
                    10.0
                }
            })
            .collect()
    }

    fn record(y: &[f64]) -> StepRecord<'_> {
        StepRecord {
            dt: Seconds::new(0.01),
            y,
            t_step: Seconds::new(5.0),
            du: 2.0,
            y0: 10.0,
            y_final: 10.0 + 1.5 * 2.0,
        }
    }

    #[test]
    fn methods_recover_exact_fopdt() {
        let y = fopdt_step(1.5, 20.0, 4.0, 0.01, 5.0, 20_000);
        let r = record(&y);
        let tp = two_point(&r).unwrap();
        assert_relative_eq!(tp.k.get(), 1.5, epsilon = 1e-9);
        assert_relative_eq!(tp.tau.get(), 20.0, max_relative = 0.01);
        assert_relative_eq!(tp.theta.get(), 4.0, epsilon = 0.1);
        let sk = sundaresan_krishnaswamy(&r).unwrap();
        assert_relative_eq!(sk.tau.get(), 20.0, max_relative = 0.01);
        assert_relative_eq!(sk.theta.get(), 4.0, epsilon = 0.3);
        let tg = tangent(&r).unwrap();
        assert_relative_eq!(tg.tau.get(), 20.0, max_relative = 0.01);
        assert_relative_eq!(tg.theta.get(), 4.0, epsilon = 0.05);
    }

    #[test]
    fn no_response_gives_none() {
        let y = vec![10.0; 100];
        let r = StepRecord {
            y_final: 10.0,
            ..record(&y)
        };
        assert!(two_point(&r).is_none());
    }
}
