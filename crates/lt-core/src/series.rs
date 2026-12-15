//! Time series.
//!
//! Live data arrives with jitter, so raw data is a [`Signal`] of
//! `(time, value)` pairs with possibly uneven spacing. The maths crates work
//! on a [`UniformSeries`] with a fixed period. [`resample_linear`] converts
//! one to the other and marks the result as resampled, so reports can say so
//! (SPEC §6.7).

use crate::CoreError;
use crate::units::Seconds;
use serde::{Deserialize, Serialize};

/// A raw signal: strictly increasing times with one value each.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Signal {
    times: Vec<Seconds>,
    values: Vec<f64>,
}

impl Signal {
    /// Creates a signal. Times must be finite and strictly increasing, and
    /// `times` and `values` must have the same length (the shorter length is
    /// an error reported as a non-monotonic index at the mismatch).
    pub fn new(times: Vec<Seconds>, values: Vec<f64>) -> Result<Self, CoreError> {
        if times.len() != values.len() {
            return Err(CoreError::NonMonotonicTime {
                index: times.len().min(values.len()),
            });
        }
        for (i, t) in times.iter().enumerate() {
            if !t.is_finite() || (i > 0 && t.get() <= times[i - 1].get()) {
                return Err(CoreError::NonMonotonicTime { index: i });
            }
        }
        Ok(Self { times, values })
    }

    /// Sample times.
    pub fn times(&self) -> &[Seconds] {
        &self.times
    }

    /// Sample values.
    pub fn values(&self) -> &[f64] {
        &self.values
    }

    /// Number of samples.
    pub fn len(&self) -> usize {
        self.times.len()
    }

    /// Returns `true` if the signal has no samples.
    pub fn is_empty(&self) -> bool {
        self.times.is_empty()
    }
}

/// A uniformly sampled series: value `i` is at time `t0 + i·dt`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UniformSeries {
    t0: Seconds,
    dt: Seconds,
    values: Vec<f64>,
    resampled: bool,
}

impl UniformSeries {
    /// Creates a series from values that were sampled uniformly at source.
    pub fn new(t0: Seconds, dt: Seconds, values: Vec<f64>) -> Result<Self, CoreError> {
        if !(dt.is_finite() && dt.get() > 0.0) {
            return Err(CoreError::InvalidPeriod(dt.get()));
        }
        Ok(Self {
            t0,
            dt,
            values,
            resampled: false,
        })
    }

    /// Start time.
    pub fn t0(&self) -> Seconds {
        self.t0
    }

    /// Sample period.
    pub fn dt(&self) -> Seconds {
        self.dt
    }

    /// Values.
    pub fn values(&self) -> &[f64] {
        &self.values
    }

    /// Number of samples.
    pub fn len(&self) -> usize {
        self.values.len()
    }

    /// Returns `true` if the series has no samples.
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// `true` if the series was produced by resampling uneven data.
    pub fn resampled(&self) -> bool {
        self.resampled
    }

    /// Time of sample `i`.
    pub fn time_at(&self, i: usize) -> Seconds {
        self.t0 + self.dt * i as f64
    }
}

/// Resamples a signal onto a uniform grid by linear interpolation.
///
/// The grid starts at the first sample time and ends at or before the last
/// sample time. The result is marked `resampled = true`.
pub fn resample_linear(signal: &Signal, dt: Seconds) -> Result<UniformSeries, CoreError> {
    if !(dt.is_finite() && dt.get() > 0.0) {
        return Err(CoreError::InvalidPeriod(dt.get()));
    }
    let (Some(&first), Some(&last)) = (signal.times.first(), signal.times.last()) else {
        return Err(CoreError::EmptySeries);
    };
    // Number of grid points that fit; a tiny tolerance avoids losing the last
    // point to rounding when the span is an exact multiple of dt.
    let n = ((last - first) / dt + 1e-9).floor() as usize + 1;
    let mut values = Vec::with_capacity(n);
    let mut j = 0usize;
    for i in 0..n {
        let t = first.get() + dt.get() * i as f64;
        while j + 1 < signal.times.len() && signal.times[j + 1].get() < t {
            j += 1;
        }
        let v = if j + 1 >= signal.times.len() {
            signal.values[j]
        } else {
            let (t_a, t_b) = (signal.times[j].get(), signal.times[j + 1].get());
            let (v_a, v_b) = (signal.values[j], signal.values[j + 1]);
            let w = ((t - t_a) / (t_b - t_a)).clamp(0.0, 1.0);
            v_a + w * (v_b - v_a)
        };
        values.push(v);
    }
    Ok(UniformSeries {
        t0: first,
        dt,
        values,
        resampled: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use approx::assert_relative_eq;

    fn s(v: f64) -> Seconds {
        Seconds::new(v)
    }

    #[test]
    fn rejects_non_monotonic_time() {
        let err = Signal::new(vec![s(0.0), s(1.0), s(1.0)], vec![0.0; 3]).unwrap_err();
        assert_eq!(err, CoreError::NonMonotonicTime { index: 2 });
    }

    #[test]
    fn resamples_a_ramp_exactly() {
        // Uneven sampling of v = 2t.
        let times = vec![s(0.0), s(0.3), s(1.1), s(1.6), s(3.0)];
        let values = times.iter().map(|t| 2.0 * t.get()).collect();
        let sig = Signal::new(times, values).unwrap();
        let u = resample_linear(&sig, s(0.5)).unwrap();
        assert!(u.resampled());
        assert_eq!(u.len(), 7);
        for i in 0..u.len() {
            assert_relative_eq!(u.values()[i], 2.0 * u.time_at(i).get(), epsilon = 1e-12);
        }
    }

    #[test]
    fn rejects_bad_period_and_empty() {
        let sig = Signal::new(vec![], vec![]).unwrap();
        assert_eq!(resample_linear(&sig, s(1.0)), Err(CoreError::EmptySeries));
        assert!(UniformSeries::new(s(0.0), s(0.0), vec![]).is_err());
    }
}
