//! Line plots as inline SVG, written by hand (no plotting dependency).
//!
//! One [`Plot`] gives one `<svg>` element with axes, tick labels, a legend
//! and a text title. Series differ by colour and by dash pattern, so a
//! greyscale print still tells them apart. All text is escaped.

use serde::{Deserialize, Serialize};

/// One line.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Series {
    /// Legend text.
    pub name: String,
    /// Points (x, y); points that are not finite are skipped.
    pub points: Vec<[f64; 2]>,
}

impl Series {
    /// A series from x and y slices (the shorter length counts).
    pub fn new(name: impl Into<String>, x: &[f64], y: &[f64]) -> Self {
        Self {
            name: name.into(),
            points: x.iter().zip(y).map(|(a, b)| [*a, *b]).collect(),
        }
    }
}

/// A plot with a title, axis labels and up to four series.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Plot {
    /// Title.
    pub title: String,
    /// x axis label.
    pub x_label: String,
    /// y axis label.
    pub y_label: String,
    /// Lines.
    pub series: Vec<Series>,
}

const W: f64 = 640.0;
const H: f64 = 300.0;
const LEFT: f64 = 58.0;
const RIGHT: f64 = 14.0;
const TOP: f64 = 30.0;
const BOTTOM: f64 = 44.0;
const MAX_POINTS: usize = 800;
const COLOURS: [&str; 4] = ["#1f5fa8", "#c0392b", "#2e7d32", "#555555"];
const DASHES: [&str; 4] = ["", "6 3", "2 2", "9 3 2 3"];

/// Escapes text for HTML and SVG.
pub fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#39;"),
            c => o.push(c),
        }
    }
    o
}

/// Tick positions: about `n` values with a step of 1, 2 or 5 times a power
/// of ten, covering `lo..=hi`.
pub fn nice_ticks(lo: f64, hi: f64, n: usize) -> Vec<f64> {
    let span = hi - lo;
    if !(span.is_finite() && span > 0.0) || n == 0 {
        return vec![lo];
    }
    let raw = span / n as f64;
    let mag = 10f64.powf(raw.log10().floor());
    let norm = raw / mag;
    let step = mag
        * if norm < 1.5 {
            1.0
        } else if norm < 3.0 {
            2.0
        } else if norm < 7.0 {
            5.0
        } else {
            10.0
        };
    let first = (lo / step).ceil();
    let last = (hi / step).floor();
    (first as i64..=last as i64)
        .map(|k| k as f64 * step)
        .collect()
}

fn tick_text(v: f64) -> String {
    let a = v.abs();
    if a != 0.0 && !(1e-3..1e6).contains(&a) {
        format!("{v:.2e}")
    } else {
        let s = format!("{v:.4}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

/// Keeps at most `MAX_POINTS` points by stride, always keeping the last.
fn thin(points: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let good: Vec<[f64; 2]> = points
        .iter()
        .copied()
        .filter(|p| p[0].is_finite() && p[1].is_finite())
        .collect();
    if good.len() <= MAX_POINTS {
        return good;
    }
    let stride = good.len().div_ceil(MAX_POINTS);
    let mut out: Vec<[f64; 2]> = good.iter().copied().step_by(stride).collect();
    if let (Some(last), Some(l)) = (good.last(), out.last())
        && last != l
    {
        out.push(*last);
    }
    out
}

/// The plot as an `<svg>` element (no XML namespace, so it is valid inside
/// an HTML document and carries no URL).
pub fn svg(plot: &Plot) -> String {
    let lines: Vec<(usize, &Series, Vec<[f64; 2]>)> = plot
        .series
        .iter()
        .take(COLOURS.len())
        .enumerate()
        .map(|(i, s)| (i, s, thin(&s.points)))
        .collect();
    let all = || lines.iter().flat_map(|(_, _, p)| p.iter());
    let mut o = format!(
        "<svg viewBox=\"0 0 {W} {H}\" width=\"{W}\" height=\"{H}\" role=\"img\" aria-label=\"{}\" font-family=\"sans-serif\" font-size=\"11\">",
        esc(&plot.title)
    );
    o.push_str(&format!("<title>{}</title>", esc(&plot.title)));
    o.push_str(&format!(
        "<rect x=\"0\" y=\"0\" width=\"{W}\" height=\"{H}\" fill=\"#ffffff\"/>"
    ));
    o.push_str(&format!(
        "<text x=\"{LEFT}\" y=\"16\" font-size=\"13\" font-weight=\"bold\">{}</text>",
        esc(&plot.title)
    ));
    if all().next().is_none() {
        o.push_str(&format!(
            "<text x=\"{}\" y=\"{}\" text-anchor=\"middle\" fill=\"#666666\">No data</text></svg>",
            W / 2.0,
            H / 2.0
        ));
        return o;
    }
    let (mut x0, mut x1, mut y0, mut y1) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
    for p in all() {
        x0 = x0.min(p[0]);
        x1 = x1.max(p[0]);
        y0 = y0.min(p[1]);
        y1 = y1.max(p[1]);
    }
    if x1 <= x0 {
        x0 -= 1.0;
        x1 += 1.0;
    }
    if y1 <= y0 {
        y0 -= 1.0;
        y1 += 1.0;
    }
    let pad = 0.05 * (y1 - y0);
    let (y0, y1) = (y0 - pad, y1 + pad);
    let px = |x: f64| LEFT + (x - x0) / (x1 - x0) * (W - LEFT - RIGHT);
    let py = |y: f64| H - BOTTOM - (y - y0) / (y1 - y0) * (H - TOP - BOTTOM);
    // Grid, ticks and labels.
    for t in nice_ticks(x0, x1, 6) {
        let x = px(t);
        o.push_str(&format!(
            "<line x1=\"{x:.1}\" y1=\"{TOP}\" x2=\"{x:.1}\" y2=\"{}\" stroke=\"#e2e2e2\"/><text x=\"{x:.1}\" y=\"{}\" text-anchor=\"middle\">{}</text>",
            H - BOTTOM,
            H - BOTTOM + 14.0,
            esc(&tick_text(t))
        ));
    }
    for t in nice_ticks(y0, y1, 5) {
        let y = py(t);
        o.push_str(&format!(
            "<line x1=\"{LEFT}\" y1=\"{y:.1}\" x2=\"{}\" y2=\"{y:.1}\" stroke=\"#e2e2e2\"/><text x=\"{}\" y=\"{:.1}\" text-anchor=\"end\">{}</text>",
            W - RIGHT,
            LEFT - 5.0,
            y + 4.0,
            esc(&tick_text(t))
        ));
    }
    o.push_str(&format!(
        "<rect x=\"{LEFT}\" y=\"{TOP}\" width=\"{}\" height=\"{}\" fill=\"none\" stroke=\"#444444\"/>",
        W - LEFT - RIGHT,
        H - TOP - BOTTOM
    ));
    o.push_str(&format!(
        "<text x=\"{:.1}\" y=\"{}\" text-anchor=\"middle\">{}</text>",
        (LEFT + W - RIGHT) / 2.0,
        H - 6.0,
        esc(&plot.x_label)
    ));
    o.push_str(&format!(
        "<text transform=\"translate(13 {:.1}) rotate(-90)\" text-anchor=\"middle\">{}</text>",
        (TOP + H - BOTTOM) / 2.0,
        esc(&plot.y_label)
    ));
    // Lines. The axis ranges cover every point, so nothing needs clipping.
    for (i, _, pts) in &lines {
        if pts.is_empty() {
            continue;
        }
        let d: String = pts
            .iter()
            .enumerate()
            .map(|(k, p)| {
                format!(
                    "{}{:.1} {:.1}",
                    if k == 0 { "M" } else { "L" },
                    px(p[0]),
                    py(p[1])
                )
            })
            .collect::<Vec<_>>()
            .join(" ");
        let dash = if DASHES[*i].is_empty() {
            String::new()
        } else {
            format!(" stroke-dasharray=\"{}\"", DASHES[*i])
        };
        o.push_str(&format!(
            "<path d=\"{d}\" fill=\"none\" stroke=\"{}\" stroke-width=\"1.5\"{dash}/>",
            COLOURS[*i]
        ));
    }
    // Legend, inside the frame at the top right.
    for (row, (i, s, _)) in lines.iter().enumerate() {
        let y = TOP + 14.0 + row as f64 * 15.0;
        let x = W - RIGHT - 170.0;
        let dash = if DASHES[*i].is_empty() {
            String::new()
        } else {
            format!(" stroke-dasharray=\"{}\"", DASHES[*i])
        };
        o.push_str(&format!(
            "<line x1=\"{x:.1}\" y1=\"{:.1}\" x2=\"{:.1}\" y2=\"{:.1}\" stroke=\"{}\" stroke-width=\"2\"{dash}/><text x=\"{:.1}\" y=\"{y:.1}\">{}</text>",
            y - 4.0,
            x + 24.0,
            y - 4.0,
            COLOURS[*i],
            x + 29.0,
            esc(&s.name)
        ));
    }
    o.push_str("</svg>");
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_markup() {
        assert_eq!(
            esc("<a href=\"x\">&'</a>"),
            "&lt;a href=&quot;x&quot;&gt;&amp;&#39;&lt;/a&gt;"
        );
    }

    #[test]
    fn ticks_are_round_and_inside_the_range() {
        let t = nice_ticks(0.0, 100.0, 5);
        assert_eq!(t, vec![0.0, 20.0, 40.0, 60.0, 80.0, 100.0]);
        let t = nice_ticks(0.13, 0.87, 5);
        assert!(t.iter().all(|v| (0.13..=0.87).contains(v)), "{t:?}");
        assert!(t.len() >= 3);
        assert_eq!(nice_ticks(5.0, 5.0, 5), vec![5.0]);
        assert_eq!(nice_ticks(f64::NAN, 1.0, 5).len(), 1);
    }

    #[test]
    fn plot_has_axes_series_legend_and_no_url() {
        let x: Vec<f64> = (0..50).map(f64::from).collect();
        let y: Vec<f64> = x.iter().map(|v| (v / 5.0).sin()).collect();
        let z: Vec<f64> = x.iter().map(|v| (v / 5.0).cos()).collect();
        let s = svg(&Plot {
            title: "Trend <test>".into(),
            x_label: "t (s)".into(),
            y_label: "PV (%)".into(),
            series: vec![Series::new("PV", &x, &y), Series::new("SP & co", &x, &z)],
        });
        assert!(s.starts_with("<svg ") && s.ends_with("</svg>"));
        assert_eq!(s.matches("<path ").count(), 2);
        assert!(s.contains("Trend &lt;test&gt;") && s.contains("SP &amp; co"));
        assert!(!s.contains("<test>") && !s.contains("http"));
        assert!(s.contains("stroke-dasharray"));
    }

    #[test]
    fn empty_and_non_finite_data_do_not_break_the_plot() {
        let s = svg(&Plot {
            title: "Empty".into(),
            ..Plot::default()
        });
        assert!(s.contains("No data"));
        let s = svg(&Plot {
            title: "Bad".into(),
            series: vec![Series {
                name: "x".into(),
                points: vec![[0.0, f64::NAN], [1.0, 2.0], [f64::INFINITY, 1.0]],
            }],
            ..Plot::default()
        });
        assert!(!s.contains("NaN") && !s.contains("inf"), "{s}");
        assert_eq!(s.matches("<path ").count(), 1);
    }

    #[test]
    fn long_series_are_thinned_but_keep_the_last_point() {
        let pts: Vec<[f64; 2]> = (0..10_000)
            .map(|i| [f64::from(i), f64::from(i % 7)])
            .collect();
        let t = thin(&pts);
        assert!(t.len() <= MAX_POINTS + 1, "{}", t.len());
        assert_eq!(t.last(), pts.last());
    }
}
