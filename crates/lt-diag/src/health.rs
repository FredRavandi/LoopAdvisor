//! Runs every check on a set of loops, adds the multi-loop checks (cascade
//! and interaction), and computes the health score and the ranking
//! (SPEC §9).
//!
//! **Health score** (our own design, DECISIONS D-032; there is no published
//! formula): 100 minus a penalty for each check, the check's weight for
//! Fail and half of it for Warn, clamped to 0–100. Unknown costs nothing
//! but lowers the confidence.
//!
//! **Ranking**: loops are sorted by (100 − score) × (1 + significance), where
//! significance = min(1, amplitude / 10 %) × min(1, response time / period)
//! for the largest oscillation (the second factor is 1 without a model). A
//! large, fast oscillation therefore ranks a loop higher than a small slow
//! one with the same score.

use crate::basic::{data_quality, mode_usage, noise, saturation, valve_travel};
use crate::input::{DiagThresholds, LoopData, PrepareError, Prepared, response_time};
use crate::oscillation::{OscillationReport, oscillation, oscillation_source, stiction};
use crate::performance::{configuration, performance};
use crate::signal::{bandpass, ccf, detrend};
use lt_core::config::{LoopId, LoopMode};
use lt_core::diag::{DiagId, DiagResult, DiagStatus};

/// Thornhill and Horch (2007).
pub const REF_INTERACTION: &str = "Thornhill, N. F. and Horch, A. (2007). Advances and new directions in plant-wide disturbance detection and diagnosis. Control Engineering Practice 15, 1196–1206";

/// Weight of a check in the health score.
pub fn weight(id: DiagId) -> f64 {
    match id {
        DiagId::Stiction => 30.0,
        DiagId::Oscillation => 25.0,
        DiagId::Saturation => 20.0,
        DiagId::DataQuality => 20.0,
        DiagId::Performance => 15.0,
        DiagId::Configuration => 10.0,
        DiagId::ModeUsage => 10.0,
        DiagId::Cascade => 10.0,
        DiagId::Interaction => 10.0,
        DiagId::Noise => 5.0,
        DiagId::ValveTravel => 5.0,
        DiagId::OscillationSource => 0.0,
    }
}

/// Checks whose Fail blocks a tuning recommendation (SPEC §9 gate rule).
pub const GATE: [DiagId; 3] = [DiagId::Stiction, DiagId::Saturation, DiagId::DataQuality];

/// Data for the Health tab plots.
#[derive(Debug, Clone, Default)]
pub struct Plots {
    /// Grid period, seconds.
    pub dt: f64,
    /// ACF of the control error, lag k·dt.
    pub acf: Vec<f64>,
    /// Spectrum of the control error: (frequency in Hz, power).
    pub spectrum: Vec<[f64; 2]>,
    /// CV (x) against PV (y), % of span, at most 2000 points of the
    /// automatic stretch.
    pub phase: Vec<[f64; 2]>,
}

/// Everything found for one loop.
#[derive(Debug, Clone)]
pub struct LoopHealth {
    /// Loop.
    pub id: LoopId,
    /// One result per check, in [`DiagId::ALL`] order.
    pub results: Vec<DiagResult>,
    /// Health score, 0–100.
    pub score: f64,
    /// Mean confidence of the known results, 0–1.
    pub confidence: f64,
    /// Ranking key (higher means look at it first).
    pub rank_key: f64,
    /// Main oscillation (period s, amplitude %), if any.
    pub oscillation: Option<(f64, f64)>,
    /// Plot data.
    pub plots: Plots,
}

impl LoopHealth {
    /// The result of one check.
    pub fn get(&self, id: DiagId) -> Option<&DiagResult> {
        self.results.iter().find(|r| r.id == id)
    }

    /// The gate checks that failed (SPEC §9): if any, tuning is "not
    /// recommended until resolved".
    pub fn gate(&self) -> Vec<DiagId> {
        GATE.iter()
            .copied()
            .filter(|id| self.get(*id).is_some_and(|r| r.status == DiagStatus::Fail))
            .collect()
    }
}

/// A loop that could not be analysed.
#[derive(Debug, Clone, PartialEq)]
pub struct Skipped {
    /// Loop.
    pub id: LoopId,
    /// Why.
    pub reason: String,
}

/// The result for a set of loops, ranked.
#[derive(Debug, Clone, Default)]
pub struct HealthReport {
    /// Loops, worst first.
    pub loops: Vec<LoopHealth>,
    /// Loops that could not be analysed.
    pub skipped: Vec<Skipped>,
    /// Groups of loops oscillating at a common period, with the likely
    /// source first.
    pub groups: Vec<OscGroup>,
}

/// Loops that oscillate together.
#[derive(Debug, Clone, PartialEq)]
pub struct OscGroup {
    /// Common period, seconds.
    pub period_s: f64,
    /// Members; the likely source first.
    pub members: Vec<LoopId>,
    /// Why the first member is the likely source.
    pub reason: String,
}

/// Health score from results.
pub fn score(results: &[DiagResult]) -> (f64, f64) {
    let mut penalty = 0.0;
    let mut conf = Vec::new();
    for r in results {
        penalty += match r.status {
            DiagStatus::Fail => weight(r.id),
            DiagStatus::Warn => 0.5 * weight(r.id),
            _ => 0.0,
        };
        if r.status != DiagStatus::Unknown && weight(r.id) > 0.0 {
            conf.push(r.confidence);
        }
    }
    let c = if conf.is_empty() {
        0.0
    } else {
        conf.iter().sum::<f64>() / conf.len() as f64
    };
    ((100.0 - penalty).clamp(0.0, 100.0), c)
}

struct Work<'a> {
    data: &'a LoopData<'a>,
    p: Prepared,
    osc: OscillationReport,
    results: Vec<DiagResult>,
}

/// Runs every check on every loop, then the cascade and interaction checks
/// across them, and ranks the loops.
pub fn diagnose(loops: &[LoopData], th: &DiagThresholds) -> HealthReport {
    let mut work: Vec<Work> = Vec::new();
    let mut skipped = Vec::new();
    for d in loops {
        match Prepared::new(d) {
            Ok(p) => {
                let osc = oscillation(d, &p, th);
                let results = vec![
                    data_quality(d, &p, th),
                    mode_usage(&p, th),
                    saturation(d, &p, th),
                    osc.result.clone(),
                    oscillation_source(&p, &osc, th),
                    stiction(d, &p, &osc, th),
                    noise(d, &p, th),
                    performance(d, &p, th),
                    valve_travel(&p, th),
                    configuration(d, &p, th),
                ];
                work.push(Work {
                    data: d,
                    p,
                    osc,
                    results,
                });
            }
            Err(e) => skipped.push(Skipped {
                id: d.config.id.clone(),
                reason: match e {
                    PrepareError::TooShort(_) | PrepareError::Invalid(_) => e.to_string(),
                },
            }),
        }
    }
    // Cascade.
    for i in 0..work.len() {
        let r = cascade(&work, i, th);
        work[i].results.push(r);
    }
    // Interaction.
    let (groups, inter) = interaction(&work);
    for (w, r) in work.iter_mut().zip(inter) {
        w.results.push(r);
    }
    let mut out: Vec<LoopHealth> = work
        .into_iter()
        .map(|w| {
            let mut results = w.results;
            results.sort_by_key(|r| DiagId::ALL.iter().position(|x| *x == r.id));
            let (score, confidence) = score(&results);
            let main = w.osc.found.first().copied();
            let significance = main.map_or(0.0, |o| {
                let speed = w
                    .data
                    .model
                    .and_then(response_time)
                    .map_or(1.0, |rt| (rt / o.period_s).min(1.0));
                (o.amplitude / 10.0).min(1.0) * speed
            });
            LoopHealth {
                id: w.data.config.id.clone(),
                results,
                score,
                confidence,
                rank_key: (100.0 - score) * (1.0 + significance),
                oscillation: main.map(|o| (o.period_s, o.amplitude)),
                plots: plots(&w.p, &w.osc),
            }
        })
        .collect();
    out.sort_by(|a, b| b.rank_key.total_cmp(&a.rank_key).then(a.id.cmp(&b.id)));
    HealthReport {
        loops: out,
        skipped,
        groups,
    }
}

fn plots(p: &Prepared, osc: &OscillationReport) -> Plots {
    let r = p.auto.clone();
    let step = (r.len() / 2000).max(1);
    Plots {
        dt: p.dt,
        acf: osc.acf.clone(),
        spectrum: osc
            .spectrum
            .freq
            .iter()
            .zip(&osc.spectrum.power)
            .skip(1)
            .map(|(f, pw)| [f / p.dt, *pw])
            .collect(),
        phase: r
            .clone()
            .step_by(step)
            .map(|i| [p.cv[i], p.pv[i]])
            .collect(),
    }
}

/// Cascade checks for loop `i`: as an inner loop, whether it runs in
/// cascade, whether it is fast enough for its outer loop, and whether the
/// outer loop winds up while the inner CV is at a limit.
fn cascade(work: &[Work], i: usize, th: &DiagThresholds) -> DiagResult {
    let w = &work[i];
    let me = &w.data.config.id;
    let Some(outer_id) = w.data.config.cascade_outer() else {
        let inner: Vec<&LoopId> = work
            .iter()
            .filter(|x| x.data.config.cascade_outer() == Some(me))
            .map(|x| &x.data.config.id)
            .collect();
        return if inner.is_empty() {
            DiagResult::new(DiagId::Cascade, DiagStatus::Ok, "Not part of a cascade.")
                .confidence(1.0)
        } else {
            DiagResult::new(
                DiagId::Cascade,
                DiagStatus::Ok,
                format!(
                    "Outer loop of {}; the cascade is checked on the inner loop.",
                    inner
                        .iter()
                        .map(|x| x.0.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            )
        };
    };
    let mut status = DiagStatus::Ok;
    let mut notes: Vec<String> = Vec::new();
    let mut actions: Vec<&str> = Vec::new();
    // Mode.
    if w.p.has_mode {
        let auto =
            w.p.mode
                .iter()
                .filter(|m| matches!(m, LoopMode::Auto | LoopMode::Cascade))
                .count();
        let cas = w.p.mode.iter().filter(|m| **m == LoopMode::Cascade).count();
        if auto > 0 && (cas as f64) < 0.5 * auto as f64 {
            status = status.worst(DiagStatus::Warn);
            notes.push(format!(
                "in automatic it is on its local setpoint {:.0} % of the time instead of in cascade",
                100.0 * (auto - cas) as f64 / auto as f64
            ));
            actions.push("Find out why operators break the cascade.");
        }
    }
    let outer = work.iter().find(|x| &x.data.config.id == outer_id);
    match outer {
        None => notes.push(format!("outer loop {outer_id} is not in this data")),
        Some(o) => {
            // Speed separation.
            match (
                w.data.model.and_then(response_time),
                o.data.model.and_then(response_time),
            ) {
                (Some(ri), Some(ro)) => {
                    let ratio = ri / ro;
                    if ratio > th.cascade_ratio {
                        status = status.worst(DiagStatus::Warn);
                        notes.push(format!(
                            "the inner process ({ri:.1} s) is not much faster than the outer one ({ro:.1} s): ratio {ratio:.2}, want under {:.2}",
                            th.cascade_ratio
                        ));
                        actions.push("A cascade helps only when the inner loop is several times faster; consider single-loop control or tune the outer loop for the combined response.");
                    } else {
                        notes.push(format!("speed ratio inner/outer {ratio:.2}"));
                    }
                }
                _ => {
                    let integrating = w.data.model.is_some_and(|m| m.is_integrating())
                        || o.data.model.is_some_and(|m| m.is_integrating());
                    notes.push(if integrating {
                        "speed separation is not checked for an integrating process".into()
                    } else {
                        "identify both loops to check their speed separation".into()
                    });
                }
            }
            // Outer windup while the inner CV is saturated.
            let (lo, hi) = match &w.data.config.controller {
                Some(c) => (c.cv_lo.get(), c.cv_hi.get()),
                None => (0.0, 100.0),
            };
            let n = w.p.len().min(o.p.len());
            if n > 10 && (w.p.dt - o.p.dt).abs() < 1e-9 {
                let mut sat = 0usize;
                let mut wound = 0usize;
                for k in 1..n {
                    let up = w.p.cv[k] >= hi - th.limit_band_pct;
                    let down = w.p.cv[k] <= lo + th.limit_band_pct;
                    if up || down {
                        sat += 1;
                        let d_outer = o.p.cv[k] - o.p.cv[k - 1];
                        // The outer CV is the inner SP: pushing the SP further
                        // in the saturated direction (reverse inner action:
                        // SP up asks for more CV).
                        let push = d_outer * w.p.action_sign;
                        if (up && push > 1e-6) || (down && push < -1e-6) {
                            wound += 1;
                        }
                    }
                }
                if sat > 0 && wound as f64 > 0.5 * sat as f64 && wound > 10 {
                    status = status.worst(DiagStatus::Warn);
                    notes.push(format!(
                        "the outer loop kept driving the inner setpoint while the inner CV was at a limit ({:.0} s)",
                        wound as f64 * w.p.dt
                    ));
                    actions.push("Connect the inner loop's windup status to the outer loop so the outer integral stops while the inner CV is limited.");
                }
            }
        }
    }
    let mut text = format!("Inner loop of {outer_id}: {}.", notes.join("; "));
    if notes.is_empty() {
        text = format!("Inner loop of {outer_id}.");
    }
    let mut r = DiagResult::new(DiagId::Cascade, status, text);
    if !actions.is_empty() {
        r = r.action(actions.join(" "));
    }
    r
}

/// Groups loops whose main oscillations share a period (within 10 %), picks
/// the likely source of each group, and gives every loop its interaction
/// result.
///
/// Following Thornhill and Horch (2007): loops in a plant-wide oscillation
/// share its frequency, and the source is most likely the loop with the
/// strongest nonlinearity (here: a stiction result of Warn or Fail, then
/// the largest NGI), then the loop whose oscillation does not persist in
/// manual (it is internal), then the one whose PV leads the others in the
/// cross-correlation. Not yet checked against the original.
fn interaction(work: &[Work]) -> (Vec<OscGroup>, Vec<DiagResult>) {
    let n = work.len();
    if n < 2 {
        return (
            Vec::new(),
            work.iter()
                .map(|_| DiagResult::unknown(DiagId::Interaction, "Only one loop in the data."))
                .collect(),
        );
    }
    let periods: Vec<Option<f64>> = work
        .iter()
        .map(|w| w.osc.found.first().map(|o| o.period_s))
        .collect();
    let mut group_of: Vec<Option<usize>> = vec![None; n];
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for i in 0..n {
        let Some(pi) = periods[i] else { continue };
        if group_of[i].is_some() {
            continue;
        }
        let members: Vec<usize> = (i..n)
            .filter(|j| {
                group_of[*j].is_none()
                    && periods[*j].is_some_and(|pj| (pj / pi - 1.0).abs() <= 0.10)
            })
            .collect();
        if members.len() >= 2 {
            for m in &members {
                group_of[*m] = Some(groups.len());
            }
            groups.push(members);
        }
    }
    let mut out_groups = Vec::new();
    let mut source_of: Vec<Option<(usize, String)>> = Vec::new();
    for g in &groups {
        let stiction_rank = |k: usize| {
            work[k]
                .results
                .iter()
                .find(|r| r.id == DiagId::Stiction)
                .map_or(0, |r| match r.status {
                    DiagStatus::Fail => 2,
                    DiagStatus::Warn => 1,
                    _ => 0,
                })
        };
        let ngi = |k: usize| {
            work[k]
                .results
                .iter()
                .find(|r| r.id == DiagId::Stiction)
                .and_then(|r| r.get("NGI"))
                .unwrap_or(0.0)
        };
        let internal = |k: usize| {
            work[k]
                .results
                .iter()
                .find(|r| r.id == DiagId::OscillationSource)
                .and_then(|r| r.get("manual / automatic amplitude"))
                .map_or(0, |v| i32::from(v < 0.5))
        };
        let lead = |k: usize| lead_score(work, g, k);
        let mut order = g.clone();
        order.sort_by(|a, b| {
            stiction_rank(*b)
                .cmp(&stiction_rank(*a))
                .then(ngi(*b).total_cmp(&ngi(*a)))
                .then(internal(*b).cmp(&internal(*a)))
                .then(lead(*b).total_cmp(&lead(*a)))
        });
        let s = order[0];
        let reason = if stiction_rank(s) > 0 && stiction_rank(s) > stiction_rank(order[1]) {
            "its valve shows signs of stiction".to_string()
        } else if ngi(s) > ngi(order[1]) && ngi(s) > 0.0 {
            "its oscillation is the most nonlinear".to_string()
        } else if internal(s) > internal(order[1]) {
            "its oscillation stops when it is in manual".to_string()
        } else {
            "its PV leads the others".to_string()
        };
        let period = g.iter().filter_map(|k| periods[*k]).sum::<f64>() / g.len() as f64;
        out_groups.push(OscGroup {
            period_s: period,
            members: order
                .iter()
                .map(|k| work[*k].data.config.id.clone())
                .collect(),
            reason: reason.clone(),
        });
        source_of.push(Some((s, reason)));
    }
    let others = n - 1;
    let results = (0..n)
        .map(|i| match group_of[i] {
            None => DiagResult::new(
                DiagId::Interaction,
                DiagStatus::Ok,
                format!("No oscillation shared with the other {others} loop(s) in the data."),
            )
            .reference(REF_INTERACTION, false),
            Some(gi) => {
                let g = &out_groups[gi];
                let (s, reason) = source_of[gi].clone().unwrap_or((i, String::new()));
                let names: Vec<&str> = g
                    .members
                    .iter()
                    .filter(|m| **m != work[i].data.config.id)
                    .map(|m| m.0.as_str())
                    .collect();
                let text = if s == i {
                    format!(
                        "Oscillates at {:.1} s together with {}. This loop is the likely source: {reason}.",
                        g.period_s,
                        names.join(", ")
                    )
                } else {
                    format!(
                        "Oscillates at {:.1} s together with {}. Likely source: {} ({reason}).",
                        g.period_s,
                        names.join(", "),
                        work[s].data.config.id
                    )
                };
                let r = DiagResult::new(DiagId::Interaction, DiagStatus::Warn, text)
                    .metric("common period", g.period_s, "s")
                    .metric("loops in group", g.members.len() as f64, "")
                    .reference(REF_INTERACTION, false)
                    .confidence(0.6);
                if s == i {
                    r.action("Fix this loop first; the others may settle once it does.")
                } else {
                    r.action(format!(
                        "Do not retune this loop for the oscillation; fix {} first.",
                        work[s].data.config.id
                    ))
                }
            }
        })
        .collect();
    (out_groups, results)
}

/// How much loop `k`'s PV leads the others in group `g`: the sum over the
/// others of the lag (in periods) at which the band-passed cross-correlation
/// peaks, positive when `k` leads. Loops on different grids count as 0.
fn lead_score(work: &[Work], g: &[usize], k: usize) -> f64 {
    let Some(o) = work[k].osc.found.first() else {
        return 0.0;
    };
    let f = o.freq;
    let period = (1.0 / f).round().max(2.0) as usize;
    let band = |w: &Work| bandpass(&detrend(&w.p.pv), f / 1.5, f * 1.5);
    let xk = band(&work[k]);
    let mut total = 0.0;
    for j in g {
        if *j == k || (work[*j].p.dt - work[k].p.dt).abs() > 1e-9 {
            continue;
        }
        let xj = band(&work[*j]);
        let m = xk.len().min(xj.len());
        let c = ccf(&xk[xk.len() - m..], &xj[xj.len() - m..], period / 2);
        if c.is_empty() {
            continue;
        }
        let mid = c.len() / 2;
        let (imax, _) = c
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
            .unwrap_or((mid, &0.0));
        // r_kj(τ) peaks at τ > 0 when j follows k.
        total += (imax as f64 - mid as f64) / period as f64;
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::testutil::Owned;
    use lt_core::rng::Rng;
    use std::f64::consts::PI;

    fn sine_loop(id: &str, period: f64, amp: f64, phase: f64, seed: u64) -> Owned {
        let mut r = Rng::seeded(seed);
        let n = 3000;
        let pv: Vec<f64> = (0..n)
            .map(|i| 50.0 + amp * (2.0 * PI * i as f64 / period + phase).sin() + 0.1 * r.normal())
            .collect();
        let mut o = Owned::new(pv, vec![50.0; n]);
        o.config.id = LoopId(id.into());
        o
    }

    #[test]
    fn score_weights() {
        let r = vec![
            DiagResult::new(DiagId::Stiction, DiagStatus::Fail, ""),
            DiagResult::new(DiagId::Noise, DiagStatus::Warn, ""),
            DiagResult::new(DiagId::Performance, DiagStatus::Unknown, ""),
        ];
        assert_eq!(score(&r).0, 100.0 - 30.0 - 2.5);
    }

    #[test]
    fn groups_common_oscillations_and_ranks() {
        let a = sine_loop("A", 60.0, 3.0, 0.0, 1);
        let b = sine_loop("B", 61.0, 1.0, 1.0, 2);
        let c = sine_loop("C", 25.0, 1.0, 0.0, 3);
        let quiet = {
            let mut r = Rng::seeded(4);
            let mut o = Owned::new(
                (0..3000).map(|_| 50.0 + 0.1 * r.normal()).collect(),
                vec![50.0; 3000],
            );
            o.config.id = LoopId("Q".into());
            o
        };
        let data = [a.data(), b.data(), c.data(), quiet.data()];
        let rep = diagnose(&data, &DiagThresholds::default());
        assert_eq!(rep.groups.len(), 1, "{:?}", rep.groups);
        let g = &rep.groups[0];
        assert_eq!(g.members.len(), 2);
        let inter = |id: &str| {
            rep.loops
                .iter()
                .find(|l| l.id.0 == id)
                .unwrap()
                .get(DiagId::Interaction)
                .unwrap()
                .status
        };
        assert_eq!(inter("A"), DiagStatus::Warn);
        assert_eq!(inter("C"), DiagStatus::Ok);
        // The quiet loop ranks last.
        assert_eq!(rep.loops.last().unwrap().id.0, "Q");
        assert!(
            rep.loops
                .iter()
                .all(|l| l.results.len() == DiagId::ALL.len())
        );
    }
}
