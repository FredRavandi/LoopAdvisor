//! The canonical ideal PID form and conversion from the series form.
//!
//! Ideal (ISA, non-interacting): C(s) = Kc·(1 + 1/(Ti·s) + Td·s).
//! Series (interacting): C(s) = Kc′·(1 + 1/(Ti′·s))·(1 + Td′·s).
//!
//! Series → ideal (SPEC §12.1; K. J. Åström and T. Hägglund, *Advanced PID
//! Control*, ISA, 2006, §3.2):
//!
//! ```text
//! Kc = Kc′·(1 + Td′/Ti′),  Ti = Ti′ + Td′,  Td = Ti′·Td′/(Ti′ + Td′)
//! ```
//!
//! Ideal → series exists only when Ti ≥ 4·Td:
//!
//! ```text
//! Kc′ = Kc/2·(1 + √(1 − 4Td/Ti)),  Ti′ = Ti/2·(1 + √(1 − 4Td/Ti)),
//! Td′ = Ti/2·(1 − √(1 − 4Td/Ti))
//! ```

pub use lt_sim::controller::IdealGains;

use lt_core::units::{PercentPerPercent, Seconds};

/// Series-form PID settings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SeriesGains {
    /// Kc′, %/%.
    pub kc: PercentPerPercent,
    /// Ti′.
    pub ti: Seconds,
    /// Td′.
    pub td: Seconds,
}

/// Converts series settings to the ideal form.
pub fn series_to_ideal(s: SeriesGains) -> IdealGains {
    let (kc, ti, td) = (s.kc.get(), s.ti.get(), s.td.get());
    IdealGains {
        kc: PercentPerPercent::new(kc * (1.0 + td / ti)),
        ti: Some(Seconds::new(ti + td)),
        td: Seconds::new(ti * td / (ti + td)),
    }
}

/// Converts ideal settings to the series form, or `None` if Ti < 4·Td or
/// there is no integral action.
pub fn ideal_to_series(g: IdealGains) -> Option<SeriesGains> {
    let ti = g.ti?.get();
    let td = g.td.get();
    let disc = 1.0 - 4.0 * td / ti;
    if disc < -1e-12 {
        return None;
    }
    let r = disc.max(0.0).sqrt();
    let ti_s = ti / 2.0 * (1.0 + r);
    // Ti′·Td′ = Ti·Td; this form avoids cancellation in 1 − r.
    Some(SeriesGains {
        kc: PercentPerPercent::new(g.kc.get() / 2.0 * (1.0 + r)),
        ti: Seconds::new(ti_s),
        td: Seconds::new(ti * td / ti_s),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use approx::assert_relative_eq;
    use proptest::prelude::*;

    #[test]
    fn simc_e2_pid_series_to_ideal() {
        // Skogestad (2003) Table 4, E2 PID: Kc′ = 1.30, τI′ = 2, τD′ = 1.2.
        let g = series_to_ideal(SeriesGains {
            kc: PercentPerPercent::new(1.30),
            ti: Seconds::new(2.0),
            td: Seconds::new(1.2),
        });
        assert_relative_eq!(g.kc.get(), 1.30 * 1.6, epsilon = 1e-12);
        assert_relative_eq!(g.ti.unwrap().get(), 3.2, epsilon = 1e-12);
        assert_relative_eq!(g.td.get(), 0.75, epsilon = 1e-12);
    }

    #[test]
    fn controllers_agree_in_frequency() {
        // Both forms must give the same C(jω).
        let s = SeriesGains {
            kc: PercentPerPercent::new(0.7),
            ti: Seconds::new(13.0),
            td: Seconds::new(2.5),
        };
        let g = series_to_ideal(s);
        for w in [0.01, 0.1, 1.0, 10.0] {
            // Series: Kc′(1 + 1/(jωTi′))(1 + jωTd′); ideal: Kc(1 + 1/(jωTi) + jωTd).
            let (a, b) = (1.0, -1.0 / (w * s.ti.get()));
            let (c, d) = (1.0, w * s.td.get());
            let ser = (s.kc.get() * (a * c - b * d), s.kc.get() * (a * d + b * c));
            let ti = g.ti.unwrap().get();
            let ide = (g.kc.get(), g.kc.get() * (w * g.td.get() - 1.0 / (w * ti)));
            assert_relative_eq!(ser.0, ide.0, max_relative = 1e-12);
            assert_relative_eq!(ser.1, ide.1, max_relative = 1e-12, epsilon = 1e-12);
        }
    }

    proptest! {
        #[test]
        fn round_trip(kc in 0.01f64..100.0, ti in 0.1f64..1e4, td in 0.0f64..1e3) {
            let s = SeriesGains {
                kc: PercentPerPercent::new(kc),
                ti: Seconds::new(ti),
                td: Seconds::new(td),
            };
            let back = ideal_to_series(series_to_ideal(s)).unwrap();
            // The pair (Ti′, Td′) comes back ordered with Ti′ ≥ Td′.
            let (big, small) = if ti >= td { (ti, td) } else { (td, ti) };
            prop_assert!((back.ti.get() - big).abs() <= 1e-9 * big);
            prop_assert!((back.td.get() - small).abs() <= 1e-9 * big);
            let kc_expected = kc * (1.0 + td / ti) / (1.0 + back.td.get() / back.ti.get());
            prop_assert!((back.kc.get() - kc_expected).abs() <= 1e-9 * kc_expected);
        }
    }
}
