//! Measurement noise.

use lt_core::rng::Rng;

/// White Gaussian measurement noise with a fixed standard deviation.
#[derive(Debug, Clone)]
pub struct WhiteNoise {
    std_dev: f64,
    rng: Rng,
}

impl WhiteNoise {
    /// Creates a noise source. A standard deviation of 0 gives no noise.
    /// Negative or non-finite values are treated as 0.
    pub fn new(std_dev: f64, seed: u64) -> Self {
        let std_dev = if std_dev.is_finite() && std_dev > 0.0 {
            std_dev
        } else {
            0.0
        };
        Self {
            std_dev,
            rng: Rng::seeded(seed),
        }
    }

    /// Next noise value.
    pub fn sample(&mut self) -> f64 {
        if self.std_dev == 0.0 {
            0.0
        } else {
            self.std_dev * self.rng.normal()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_std_is_silent_and_seed_repeats() {
        let mut z = WhiteNoise::new(0.0, 1);
        assert!((0..10).all(|_| z.sample() == 0.0));
        let mut a = WhiteNoise::new(0.5, 9);
        let mut b = WhiteNoise::new(0.5, 9);
        for _ in 0..100 {
            assert_eq!(a.sample(), b.sample());
        }
    }
}
