//! Number and duration formatting shared by the screens and the report.

/// A short duration for labels: `850 ms`, `12.5 s`, `4.2 min`, `1.5 h`.
pub fn duration(t: f64) -> String {
    let a = t.abs();
    if !t.is_finite() {
        "—".into()
    } else if a < 1.0 {
        format!("{:.0} ms", t * 1000.0)
    } else if a < 120.0 {
        let s = format!("{t:.3}");
        format!("{} s", s.trim_end_matches('0').trim_end_matches('.'))
    } else if a < 7200.0 {
        format!("{:.1} min", t / 60.0)
    } else {
        format!("{:.2} h", t / 3600.0)
    }
}

/// A number with a sensible number of significant digits.
pub fn num(v: f64) -> String {
    if !v.is_finite() {
        return "—".into();
    }
    let a = v.abs();
    if a == 0.0 {
        "0".into()
    } else if a >= 1000.0 {
        format!("{v:.0}")
    } else if a >= 100.0 {
        format!("{v:.1}")
    } else if a >= 1.0 {
        format!("{v:.3}")
    } else if a >= 0.01 {
        format!("{v:.4}")
    } else {
        format!("{v:.3e}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_and_numbers() {
        assert_eq!(duration(0.25), "250 ms");
        assert_eq!(duration(12.5), "12.5 s");
        assert_eq!(duration(30.0), "30 s");
        assert_eq!(duration(600.0), "10.0 min");
        assert_eq!(duration(f64::NAN), "—");
        assert_eq!(num(1234.6), "1235");
        assert_eq!(num(0.5), "0.5000");
        assert_eq!(num(0.0), "0");
        assert_eq!(num(f64::INFINITY), "—");
    }
}
