//! Plot helpers: min/max decimation and axis formatting.
//!
//! A trend can hold far more samples than the plot has pixels. Drawing every
//! sample wastes time, and plain subsampling hides spikes. Min/max
//! decimation splits the visible range into one bucket per pixel column and
//! keeps the first, smallest, largest and last sample of each bucket, in time
//! order, so every peak and the line's shape at pixel resolution are kept
//! while the work per frame is bounded by the plot width.
//!
//! The trend uses [`crate::store::Store::decimate`], which makes the same
//! selection from per-block extremes. The row-by-row version here is the
//! reference its tests compare against.

#[cfg(test)]
use std::ops::Range;

/// Decimates `range` of the series given by `t(i)` and `y(i)` to at most
/// about four points per bucket. NaN values (gaps) are skipped. Series with
/// fewer than `4 × buckets` points are returned whole.
#[cfg(test)]
pub fn decimate(
    t: impl Fn(usize) -> f64,
    y: impl Fn(usize) -> f64,
    range: Range<usize>,
    buckets: usize,
) -> Vec<[f64; 2]> {
    let n = range.len();
    let buckets = buckets.max(1);
    if n <= 4 * buckets {
        return range
            .filter_map(|i| {
                let v = y(i);
                v.is_finite().then(|| [t(i), v])
            })
            .collect();
    }
    let mut out = Vec::with_capacity(4 * buckets);
    let start = range.start;
    for b in 0..buckets {
        let a = start + b * n / buckets;
        let e = start + (b + 1) * n / buckets;
        let mut first: Option<usize> = None;
        let mut last = 0usize;
        let (mut lo, mut hi) = (0usize, 0usize);
        let (mut vlo, mut vhi) = (f64::INFINITY, f64::NEG_INFINITY);
        for i in a..e {
            let v = y(i);
            if !v.is_finite() {
                continue;
            }
            if first.is_none() {
                first = Some(i);
            }
            last = i;
            if v < vlo {
                vlo = v;
                lo = i;
            }
            if v > vhi {
                vhi = v;
                hi = i;
            }
        }
        let Some(f) = first else { continue };
        let mut idx = [f, lo, hi, last];
        idx.sort_unstable();
        let mut prev = usize::MAX;
        for i in idx {
            if i != prev {
                out.push([t(i), y(i)]);
                prev = i;
            }
        }
    }
    out
}

/// Formats seconds as `h:mm:ss`, `m:ss` or with decimals for short spans.
pub fn hms(t: f64) -> String {
    if !t.is_finite() {
        return String::new();
    }
    let neg = t < 0.0;
    let a = t.abs();
    let whole = a.floor();
    let frac = a - whole;
    let s = whole as u64;
    let (h, m, sec) = (s / 3600, (s / 60) % 60, s % 60);
    let sign = if neg { "-" } else { "" };
    let base = if h > 0 {
        format!("{sign}{h}:{m:02}:{sec:02}")
    } else {
        format!("{sign}{m}:{sec:02}")
    };
    if frac > 1e-6 {
        let tenths = ((frac * 10.0).round() as u64).min(9);
        format!("{base}.{tenths}")
    } else {
        base
    }
}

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
    fn short_series_is_returned_whole_without_gaps() {
        let y = [1.0, f64::NAN, 3.0];
        let p = decimate(|i| i as f64, |i| y[i], 0..3, 10);
        assert_eq!(p, vec![[0.0, 1.0], [2.0, 3.0]]);
    }

    #[test]
    fn decimation_keeps_every_extreme_in_time_order() {
        let n = 100_000;
        let y: Vec<f64> = (0..n)
            .map(|i| match i {
                31_337 => 50.0,
                77_777 => -40.0,
                _ => (i as f64 * 0.001).sin(),
            })
            .collect();
        let p = decimate(|i| i as f64, |i| y[i], 0..n, 500);
        assert!(p.len() <= 4 * 500);
        assert!(p.contains(&[31_337.0, 50.0]));
        assert!(p.contains(&[77_777.0, -40.0]));
        assert!(p.windows(2).all(|w| w[0][0] < w[1][0]));
        // First and last samples are kept.
        assert_eq!(p[0][0], 0.0);
        assert_eq!(p[p.len() - 1][0], (n - 1) as f64);
        // A sub-range only returns points from that range.
        let q = decimate(|i| i as f64, |i| y[i], 40_000..60_000, 100);
        assert!(q.iter().all(|v| (40_000.0..60_000.0).contains(&v[0])));
    }

    #[test]
    fn formatting() {
        assert_eq!(hms(0.0), "0:00");
        assert_eq!(hms(75.0), "1:15");
        assert_eq!(hms(3725.0), "1:02:05");
        assert_eq!(hms(1.25), "0:01.3");
        assert_eq!(hms(-61.0), "-1:01");
        assert_eq!(duration(0.25), "250 ms");
        assert_eq!(duration(12.5), "12.5 s");
        assert_eq!(duration(30.0), "30 s");
        assert_eq!(duration(600.0), "10.0 min");
        assert_eq!(num(1234.6), "1235");
        assert_eq!(num(0.5), "0.5000");
    }
}
