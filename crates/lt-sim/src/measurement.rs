//! Measurement model: sensor lag, coloured noise and quantisation.
//!
//! Applied in this order to the true process output y (% of span):
//!
//! ```text
//! y_lag[n]  = a_s·y_lag[n−1] + (1 − a_s)·y[n],     a_s = e^(−Δt/τ_s)
//! w[n]      = a_n·w[n−1] + √(1 − a_n²)·σ·ε[n],      a_n = e^(−Δt/τ_n), ε ~ N(0, 1)
//! y_m[n]    = q·round((y_lag[n] + w[n]) / q)
//! ```
//!
//! The sensor lag is the exact ZOH discretisation of a first-order lag
//! (Åström and Wittenmark, *Computer-Controlled Systems*, 1997, §2.3). The
//! noise is a stationary first-order autoregressive process with standard
//! deviation σ whatever the filter time constant (G. E. P. Box and
//! G. M. Jenkins, *Time Series Analysis*, 1976, §3.2.4); τ_n = 0 gives white
//! noise. Quantisation models an analog input with resolution q; q = 0
//! disables it.

use crate::error::{SimError, require};
use lt_core::rng::Rng;
use lt_core::units::{Percent, Seconds};

/// Measurement model parameters.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeasurementConfig {
    /// Noise standard deviation σ (% of span). 0 for no noise.
    pub noise_sd: Percent,
    /// Noise filter time constant τ_n. 0 for white noise.
    pub noise_tau: Seconds,
    /// Sensor time constant τ_s. 0 for none.
    pub sensor_lag: Seconds,
    /// Quantisation step q (% of span). 0 for none.
    pub quantum: Percent,
    /// Random seed.
    pub seed: u64,
}

impl MeasurementConfig {
    /// A perfect measurement.
    pub fn ideal() -> Self {
        Self {
            noise_sd: Percent::new(0.0),
            noise_tau: Seconds::new(0.0),
            sensor_lag: Seconds::new(0.0),
            quantum: Percent::new(0.0),
            seed: 0,
        }
    }

    /// White noise only.
    pub fn white(noise_sd: Percent, seed: u64) -> Self {
        Self {
            noise_sd,
            seed,
            ..Self::ideal()
        }
    }
}

/// A running measurement model.
#[derive(Debug, Clone)]
pub struct Measurement {
    a_s: f64,
    a_n: f64,
    gain_n: f64,
    q: f64,
    y_lag: Option<f64>,
    w: f64,
    rng: Rng,
}

impl Measurement {
    /// Creates the model for sample period `dt`.
    pub fn new(cfg: MeasurementConfig, dt: Seconds) -> Result<Self, SimError> {
        let dt = dt.get();
        require(dt.is_finite() && dt > 0.0, "dt", dt, "must be > 0")?;
        let sd = cfg.noise_sd.get();
        require(sd.is_finite() && sd >= 0.0, "noise_sd", sd, "must be >= 0")?;
        let tn = cfg.noise_tau.get();
        require(tn.is_finite() && tn >= 0.0, "noise_tau", tn, "must be >= 0")?;
        let ts = cfg.sensor_lag.get();
        require(
            ts.is_finite() && ts >= 0.0,
            "sensor_lag",
            ts,
            "must be >= 0",
        )?;
        let q = cfg.quantum.get();
        require(q.is_finite() && q >= 0.0, "quantum", q, "must be >= 0")?;
        let a_s = if ts > 0.0 { (-dt / ts).exp() } else { 0.0 };
        let a_n = if tn > 0.0 { (-dt / tn).exp() } else { 0.0 };
        let mut rng = Rng::seeded(cfg.seed);
        // Start the noise in its stationary distribution.
        let w = sd * rng.normal();
        Ok(Self {
            a_s,
            a_n,
            gain_n: (1.0 - a_n * a_n).sqrt() * sd,
            q,
            y_lag: None,
            w: if sd > 0.0 { w } else { 0.0 },
            rng,
        })
    }

    /// Measures the true output `y` for one sample.
    pub fn measure(&mut self, y: f64) -> f64 {
        let lag = match self.y_lag {
            Some(prev) => self.a_s * prev + (1.0 - self.a_s) * y,
            None => y,
        };
        self.y_lag = Some(lag);
        if self.gain_n > 0.0 {
            self.w = self.a_n * self.w + self.gain_n * self.rng.normal();
        }
        let v = lag + self.w;
        if self.q > 0.0 {
            self.q * (v / self.q).round()
        } else {
            v
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use approx::assert_relative_eq;

    #[test]
    fn ideal_is_identity() {
        let mut m = Measurement::new(MeasurementConfig::ideal(), Seconds::new(1.0)).unwrap();
        for v in [0.0, 12.5, -3.0] {
            assert_eq!(m.measure(v), v);
        }
    }

    #[test]
    fn sensor_lag_step_is_exact() {
        let mut cfg = MeasurementConfig::ideal();
        cfg.sensor_lag = Seconds::new(4.0);
        let mut m = Measurement::new(cfg, Seconds::new(0.5)).unwrap();
        m.measure(0.0);
        for n in 1..40 {
            let t = n as f64 * 0.5;
            assert_relative_eq!(m.measure(1.0), 1.0 - (-t / 4.0).exp(), epsilon = 1e-12);
        }
    }

    #[test]
    fn coloured_noise_keeps_its_variance_and_correlation() {
        let mut cfg = MeasurementConfig::white(Percent::new(2.0), 42);
        cfg.noise_tau = Seconds::new(5.0);
        let mut m = Measurement::new(cfg, Seconds::new(1.0)).unwrap();
        let x: Vec<f64> = (0..200_000).map(|_| m.measure(0.0)).collect();
        let n = x.len() as f64;
        let mean = x.iter().sum::<f64>() / n;
        let var = x.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / n;
        let lag1 = x
            .windows(2)
            .map(|w| (w[0] - mean) * (w[1] - mean))
            .sum::<f64>()
            / n
            / var;
        assert_relative_eq!(var.sqrt(), 2.0, max_relative = 0.03);
        assert_relative_eq!(lag1, (-1.0f64 / 5.0).exp(), epsilon = 0.01);
    }

    #[test]
    fn quantisation_rounds_to_step() {
        let mut cfg = MeasurementConfig::ideal();
        cfg.quantum = Percent::new(0.25);
        let mut m = Measurement::new(cfg, Seconds::new(1.0)).unwrap();
        assert_relative_eq!(m.measure(10.13), 10.25);
        assert_relative_eq!(m.measure(10.12), 10.0);
    }
}
