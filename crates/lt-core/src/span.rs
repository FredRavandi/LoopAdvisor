//! Engineering-unit spans and percent scaling.

use crate::CoreError;
use crate::units::{Eu, EuPerEu, Percent, PercentPerPercent};
use serde::{Deserialize, Serialize};

/// A validated engineering-unit range, `lo` = 0 % and `hi` = 100 %.
///
/// Logix instructions scale PV and CV between engineering units and percent of
/// span with a linear map (for PIDE: `CVEU = CV × (CVEUMax − CVEUMin)/100 +
/// CVEUMin`, 1756-RM006). This type implements that map. It does not clamp:
/// values outside the span map to percentages outside 0–100. Clamping, where
/// an instruction applies it, belongs to the instruction emulation.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "RawSpan", into = "RawSpan")]
pub struct EuSpan {
    lo: Eu,
    hi: Eu,
}

#[derive(Serialize, Deserialize)]
struct RawSpan {
    lo: f64,
    hi: f64,
}

impl TryFrom<RawSpan> for EuSpan {
    type Error = CoreError;
    fn try_from(r: RawSpan) -> Result<Self, CoreError> {
        EuSpan::new(Eu::new(r.lo), Eu::new(r.hi))
    }
}

impl From<EuSpan> for RawSpan {
    fn from(s: EuSpan) -> Self {
        RawSpan {
            lo: s.lo.get(),
            hi: s.hi.get(),
        }
    }
}

impl EuSpan {
    /// Creates a span. Both bounds must be finite and `hi > lo`.
    pub fn new(lo: Eu, hi: Eu) -> Result<Self, CoreError> {
        if lo.is_finite() && hi.is_finite() && hi.get() > lo.get() {
            Ok(Self { lo, hi })
        } else {
            Err(CoreError::InvalidSpan {
                lo: lo.get(),
                hi: hi.get(),
            })
        }
    }

    /// The 0–100 % span, used where a signal is already in percent.
    pub fn percent() -> Self {
        Self {
            lo: Eu::new(0.0),
            hi: Eu::new(100.0),
        }
    }

    /// Lower bound (0 %).
    pub fn lo(self) -> Eu {
        self.lo
    }

    /// Upper bound (100 %).
    pub fn hi(self) -> Eu {
        self.hi
    }

    /// Width of the span, `hi − lo`, in engineering units.
    pub fn width(self) -> Eu {
        self.hi - self.lo
    }

    /// Engineering units to percent of span, unclamped.
    pub fn to_percent(self, value: Eu) -> Percent {
        Percent::new((value - self.lo) / self.width() * 100.0)
    }

    /// Percent of span to engineering units, unclamped.
    pub fn from_percent(self, value: Percent) -> Eu {
        self.lo + self.width() * (value.get() / 100.0)
    }
}

/// Converts a process gain from engineering units to % of span:
/// K_% = K_EU × (CV span)/(PV span) (SPEC §12.2; VERIFY CONV-02). The same
/// factor converts an integrating gain in EU/s per EU to %/s per %.
pub fn gain_to_percent(k: EuPerEu, pv: EuSpan, cv: EuSpan) -> PercentPerPercent {
    PercentPerPercent::new(k.get() * cv.width().get() / pv.width().get())
}

/// Inverse of [`gain_to_percent`]: K_EU = K_% × (PV span)/(CV span).
pub fn gain_to_eu(k: PercentPerPercent, pv: EuSpan, cv: EuSpan) -> EuPerEu {
    EuPerEu::new(k.get() * pv.width().get() / cv.width().get())
}

#[cfg(test)]
mod tests {
    use super::*;
    use approx::assert_relative_eq;
    use proptest::prelude::*;

    #[test]
    fn rejects_bad_spans() {
        assert!(EuSpan::new(Eu::new(10.0), Eu::new(10.0)).is_err());
        assert!(EuSpan::new(Eu::new(10.0), Eu::new(0.0)).is_err());
        assert!(EuSpan::new(Eu::new(f64::NAN), Eu::new(1.0)).is_err());
        assert!(EuSpan::new(Eu::new(0.0), Eu::new(f64::INFINITY)).is_err());
    }

    #[test]
    fn scales_both_ways() {
        let span = EuSpan::new(Eu::new(-50.0), Eu::new(150.0)).unwrap();
        assert_relative_eq!(span.to_percent(Eu::new(50.0)).get(), 50.0);
        assert_relative_eq!(span.to_percent(Eu::new(-50.0)).get(), 0.0);
        assert_relative_eq!(span.from_percent(Percent::new(100.0)).get(), 150.0);
        // Not clamped.
        assert_relative_eq!(span.to_percent(Eu::new(250.0)).get(), 150.0);
    }

    #[test]
    fn deserialise_validates() {
        let bad: Result<EuSpan, _> = serde_json::from_str(r#"{"lo":5.0,"hi":1.0}"#);
        assert!(bad.is_err());
        let good: EuSpan = serde_json::from_str(r#"{"lo":0.0,"hi":250.0}"#).unwrap();
        assert_eq!(good.hi(), Eu::new(250.0));
    }

    proptest! {
        #[test]
        fn percent_round_trip(
            lo in -1.0e6f64..1.0e6,
            width in 1.0e-3f64..1.0e6,
            pct in -50.0f64..150.0,
        ) {
            let span = EuSpan::new(Eu::new(lo), Eu::new(lo + width)).unwrap();
            let back = span.to_percent(span.from_percent(Percent::new(pct)));
            prop_assert!((back.get() - pct).abs() <= 1e-9 * (1.0 + (lo.abs() / width)));
        }
    }

    #[test]
    fn gain_conversion_example() {
        // PV 0–200 °C, CV 0–50 m³/h, K = 2 °C per m³/h → 2·50/200 = 0.5 %/%.
        let pv = EuSpan::new(Eu::new(0.0), Eu::new(200.0)).unwrap();
        let cv = EuSpan::new(Eu::new(0.0), Eu::new(50.0)).unwrap();
        assert_relative_eq!(gain_to_percent(EuPerEu::new(2.0), pv, cv).get(), 0.5);
    }

    proptest! {
        #[test]
        fn gain_conversion_round_trip(
            k in -1e3f64..1e3,
            plo in -1e3f64..1e3, pw in 1e-3f64..1e4,
            clo in -1e3f64..1e3, cw in 1e-3f64..1e4,
        ) {
            let pv = EuSpan::new(Eu::new(plo), Eu::new(plo + pw)).unwrap();
            let cv = EuSpan::new(Eu::new(clo), Eu::new(clo + cw)).unwrap();
            let back = gain_to_eu(gain_to_percent(EuPerEu::new(k), pv, cv), pv, cv).get();
            prop_assert!((back - k).abs() <= 1e-9 * (1.0 + k.abs()));
        }
    }
}
