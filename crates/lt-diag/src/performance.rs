//! Control performance (IAE, error spread, setpoint responses, Harris index)
//! and configuration sanity.

use crate::basic::noise_sigma;
use crate::input::{DiagThresholds, LoopData, Prepared, response_time};
use crate::signal::{ar_fit, detrend, std_dev, variance};
use lt_core::config::{ControlAction, LoopKind};
use lt_core::diag::{DiagId, DiagResult, DiagStatus};

/// Harris (1989).
pub const REF_HARRIS: &str =
    "Harris, T. J. (1989). Assessment of control loop performance. Can. J. Chem. Eng. 67, 856–861";

/// One setpoint step and the response to it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StepResponse {
    /// Grid index of the step.
    pub at: usize,
    /// Step size, % of PV span.
    pub size: f64,
    /// Overshoot, % of the step (0 if none).
    pub overshoot_pct: f64,
    /// Time to stay within the settling band, seconds; `None` if it never
    /// settled before the next step or the end of the data.
    pub settling_s: Option<f64>,
}

/// Setpoint steps of at least 0.5 % of span in the automatic stretch, each
/// followed by at least 20 samples. A step counts only if the setpoint was
/// held for the 5 samples before it and for the 20 after it (within 10 % of
/// the step), so a setpoint that tracks another signal, such as the inner
/// loop of a cascade, gives no steps. Each response is judged up to the next
/// step, and at most `horizon_s` after the step (10 response times when a
/// model is known), so that later load disturbances do not count. Overshoot
/// is the largest excursion past the new setpoint as a share of the step.
/// The settling band is the larger of 5 % of the step and three noise σ.
pub fn step_responses(p: &Prepared, horizon_s: Option<f64>) -> Vec<StepResponse> {
    let r = p.auto.clone();
    let mut steps: Vec<usize> = Vec::new();
    for i in r.start + 1..r.end {
        let size = p.sp[i] - p.sp[i - 1];
        if size.abs() < 0.5 || i < r.start + 5 || i + 20 > r.end {
            continue;
        }
        let tol = 0.1 * size.abs();
        let held_before = p.sp[i - 5..i]
            .iter()
            .all(|v| (v - p.sp[i - 1]).abs() <= tol);
        let held_after = p.sp[i..i + 20].iter().all(|v| (v - p.sp[i]).abs() <= tol);
        if held_before && held_after {
            steps.push(i);
        }
    }
    let sigma = noise_sigma(&p.pv[r.clone()]);
    let mut out = Vec::new();
    for (k, &i) in steps.iter().enumerate() {
        let mut end = steps.get(k + 1).copied().unwrap_or(r.end);
        if let Some(h) = horizon_s {
            end = end.min(i + (h / p.dt).ceil() as usize);
        }
        if end - i < 20 {
            continue;
        }
        let size = p.sp[i] - p.sp[i - 1];
        let target = p.sp[i];
        let dir = size.signum();
        let over = (i..end)
            .map(|j| (p.pv[j] - target) * dir)
            .fold(0.0_f64, f64::max);
        let band = (0.05 * size.abs()).max(3.0 * sigma);
        let last_out = (i..end).rev().find(|j| (p.pv[*j] - target).abs() > band);
        let settling_s = match last_out {
            None => Some(0.0),
            Some(j) if j + 1 < end - 5 => Some((j + 1 - i) as f64 * p.dt),
            Some(_) => None,
        };
        out.push(StepResponse {
            at: i,
            size,
            overshoot_pct: 100.0 * over / size.abs(),
            settling_s,
        });
    }
    out
}

/// The Harris index η = σ²_mv / σ²_e of the control error, with the
/// minimum-variance σ²_mv from an AR fit of the error and the process dead
/// time b in samples.
///
/// Reference: Harris (1989). The error is modelled as eₙ = ψ(q⁻¹) aₙ with a
/// white innovation aₙ; under any feedback controller the first b terms of
/// ψ cannot be changed, so σ²_mv = σ²_a Σ_{i<b} ψᵢ² and η is between 0 and 1
/// (1 = minimum variance). Here ψ comes from a least-squares AR fit of
/// order min(30, N/50) (at least 5) and b = ⌊θ/Δt⌋ + 1, the dead time plus
/// the hold. Returns `None` without enough data. Not yet checked against
/// the original.
pub fn harris_index(e: &[f64], dt: f64, theta: f64) -> Option<f64> {
    let order = (e.len() / 50).clamp(5, 30);
    let ed = detrend(e);
    let m = ar_fit(&ed, order)?;
    let b = (theta / dt).floor() as usize + 1;
    let psi = m.impulse(b);
    let mv = m.sigma2 * psi.iter().map(|v| v * v).sum::<f64>();
    let var = variance(&ed);
    (var > 0.0).then(|| (mv / var).clamp(0.0, 1.0))
}

/// Performance: IAE, error σ and PV σ (PV variability, % of span, which
/// includes setpoint moves) in automatic, overshoot and settling after
/// setpoint steps, and the Harris index when a model gives the dead time.
pub fn performance(d: &LoopData, p: &Prepared, th: &DiagThresholds) -> DiagResult {
    let e = p.auto_error();
    if e.len() < 100 {
        return DiagResult::unknown(DiagId::Performance, "Fewer than 100 samples in automatic.");
    }
    let iae = e.iter().map(|v| v.abs()).sum::<f64>() / e.len() as f64;
    let sd = std_dev(e);
    let pv_sd = std_dev(&p.pv[p.auto.clone()]);
    let horizon = d.model.and_then(response_time).map(|rt| 10.0 * rt);
    let steps = step_responses(p, horizon);
    let theta = d.model.map(|m| m.theta().get());
    let harris = theta.and_then(|th_s| harris_index(e, p.dt, th_s));

    let mut status = DiagStatus::Ok;
    let mut notes = vec![format!(
        "mean absolute error {iae:.2} %, error σ {sd:.2} %, PV σ {pv_sd:.2} % in automatic"
    )];
    let worst_over = steps
        .iter()
        .map(|s| s.overshoot_pct)
        .fold(0.0_f64, f64::max);
    if !steps.is_empty() {
        let s = if worst_over >= th.overshoot_fail_pct {
            DiagStatus::Fail
        } else if worst_over >= th.overshoot_warn_pct {
            DiagStatus::Warn
        } else {
            DiagStatus::Ok
        };
        status = status.worst(s);
        let unsettled = steps.iter().filter(|s| s.settling_s.is_none()).count();
        let settle: Vec<f64> = steps.iter().filter_map(|s| s.settling_s).collect();
        notes.push(format!(
            "{} setpoint step(s): overshoot up to {worst_over:.0} %{}{}",
            steps.len(),
            if settle.is_empty() {
                String::new()
            } else {
                format!(
                    ", settling in {:.0} s at most",
                    settle.iter().fold(0.0_f64, |a, b| a.max(*b))
                )
            },
            if unsettled > 0 {
                format!(", {unsettled} did not settle")
            } else {
                String::new()
            }
        ));
    }
    if let Some(h) = harris {
        let s = if h < th.harris_fail {
            DiagStatus::Fail
        } else if h < th.harris_warn {
            DiagStatus::Warn
        } else {
            DiagStatus::Ok
        };
        status = status.worst(s);
        notes.push(format!(
            "Harris index {h:.2} (1 is minimum variance){}",
            if steps.is_empty() {
                ""
            } else {
                "; setpoint changes lower it"
            }
        ));
    }
    if steps.is_empty() && harris.is_none() {
        status = DiagStatus::Unknown;
        notes.push("no setpoint steps and no model, so the response cannot be judged".into());
    }
    let mut text = notes.join("; ");
    text.push('.');
    let mut r = DiagResult::new(DiagId::Performance, status, capitalise(&text))
        .metric("mean absolute error", iae, "%")
        .metric("error σ", sd, "%")
        .metric("PV σ", pv_sd, "%")
        .metric("setpoint steps", steps.len() as f64, "")
        .metric("worst overshoot", worst_over, "%");
    if let Some(h) = harris {
        r = r.metric("Harris index", h, "").reference(REF_HARRIS, false);
    }
    if status == DiagStatus::Unknown {
        r.confidence = 0.0;
    } else if harris.is_none() || steps.is_empty() {
        r = r.confidence(0.6);
    }
    if matches!(status, DiagStatus::Warn | DiagStatus::Fail) {
        r = r.action(
            "If the valve, measurement and saturation checks are clean, the tuning can be improved: identify a model and use the Tune tab.",
        );
    }
    r
}

/// Whether the derivative acts on the error (so an SP step kicks the CV).
fn derivative_on_error(d: &LoopData) -> Option<bool> {
    let c = d.config.controller.as_ref()?;
    Some(match d.config.kind {
        LoopKind::Pid => c.derivative_of_error,
        LoopKind::Pide => !c.pv_derivative,
        LoopKind::Ppid => c.d_sp_weight > 0.0,
        _ => return None,
    })
}

/// Configuration sanity: update period against the dynamics and the task,
/// derivative kick, wrong action, no integral action and narrow CV limits.
pub fn configuration(d: &LoopData, p: &Prepared, th: &DiagThresholds) -> DiagResult {
    let mut status = DiagStatus::Ok;
    let mut findings: Vec<String> = Vec::new();
    let mut actions: Vec<String> = Vec::new();
    let mut checked = 0;
    let update = d.config.update_period.get();

    if let Some(rt) = d.model.and_then(response_time) {
        checked += 1;
        let ratio = update / rt;
        let s = if ratio >= th.sample_fail {
            DiagStatus::Fail
        } else if ratio >= th.sample_warn {
            DiagStatus::Warn
        } else {
            DiagStatus::Ok
        };
        if s != DiagStatus::Ok {
            findings.push(format!(
                "the instruction runs every {update:.2} s, {:.0} % of the process response time {rt:.1} s",
                100.0 * ratio
            ));
            actions.push("Run the loop in a faster periodic task.".into());
        }
        status = status.worst(s);
    }
    if let Some(task) = d.config.task_period {
        checked += 1;
        let task = task.get();
        if d.config.kind == LoopKind::Pid && ((update - task) / task).abs() > 0.01 {
            status = status.worst(DiagStatus::Warn);
            findings.push(format!(
                "the PID update time {update:.3} s differs from the task period {task:.3} s"
            ));
            actions.push("Set the PID update time equal to the periodic task period (VERIFY PID-23, to verify).".into());
        }
    }
    let td = d.gains.map(|g| g.td.get()).unwrap_or(0.0);
    if let Some(on_error) = derivative_on_error(d) {
        checked += 1;
        let sp_steps = !step_responses(p, None).is_empty();
        if td > 0.0 && on_error && sp_steps {
            status = status.worst(DiagStatus::Warn);
            findings.push(
                "the derivative acts on the error, so each setpoint step kicks the CV".into(),
            );
            actions.push(
                "Put the derivative on the PV (or set the derivative setpoint weight to 0).".into(),
            );
        }
    }
    if let Some(m) = d.model {
        checked += 1;
        let k = match m.static_gain() {
            Some(k) => k,
            None => match *m {
                lt_sim::process::ProcessModel::Ipdt { ki, .. }
                | lt_sim::process::ProcessModel::IpdtLag { ki, .. } => ki.get(),
                _ => 0.0,
            },
        };
        let wrong = match d.config.action {
            ControlAction::Reverse => k < 0.0,
            ControlAction::Direct => k > 0.0,
        };
        if wrong {
            status = status.worst(DiagStatus::Fail);
            findings.push(format!(
                "the identified process gain is {} but the controller is {:?} acting, which gives positive feedback",
                if k < 0.0 { "negative" } else { "positive" },
                d.config.action
            ));
            actions.push(
                "Check the control action and the identification data before anything else.".into(),
            );
        }
    }
    if let Some(g) = d.gains {
        checked += 1;
        if g.ti.is_none() {
            let integrating = d.model.is_some_and(|m| m.is_integrating());
            if !integrating {
                status = status.worst(DiagStatus::Warn);
                findings.push(
                    "there is no integral action, so the PV settles away from the setpoint".into(),
                );
                actions.push("Add integral action unless the offset is intended.".into());
            }
        }
    }
    if let Some(c) = &d.config.controller {
        checked += 1;
        let width = c.cv_hi.get() - c.cv_lo.get();
        if width < 50.0 {
            status = status.worst(DiagStatus::Warn);
            findings.push(format!(
                "the CV limits leave only {width:.0} % of the CV range ({:.0}–{:.0} %)",
                c.cv_lo.get(),
                c.cv_hi.get()
            ));
            actions.push("Check that the CV limits are intended.".into());
        }
    }
    if checked == 0 {
        return DiagResult::unknown(
            DiagId::Configuration,
            "Neither the instruction configuration nor a model is available.",
        );
    }
    let explanation = if findings.is_empty() {
        format!("{checked} configuration check(s) passed.")
    } else {
        let mut s = findings.join("; ");
        s.push('.');
        capitalise(&s)
    };
    let mut r = DiagResult::new(DiagId::Configuration, status, explanation)
        .metric("checks run", checked as f64, "")
        .confidence(if d.model.is_some() && d.config.controller.is_some() {
            0.9
        } else {
            0.6
        });
    if !actions.is_empty() {
        r = r.action(actions.join(" "));
    }
    r
}

fn capitalise(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::CurrentGains;
    use crate::input::testutil::Owned;
    use approx::assert_abs_diff_eq;
    use lt_core::rng::Rng;
    use lt_core::units::{PercentPerPercent, Seconds};
    use lt_sim::process::ProcessModel;

    #[test]
    fn harris_index_of_ar1_with_known_delay() {
        // Analytic (see signal tests): η = 1 − a^{2b}. θ = 2 s at Δt = 1 s
        // gives b = 3.
        let a: f64 = 0.8;
        let mut r = Rng::seeded(21);
        let mut x = vec![0.0; 40_000];
        for i in 1..x.len() {
            x[i] = a * x[i - 1] + r.normal();
        }
        let h = harris_index(&x, 1.0, 2.0).unwrap();
        assert_abs_diff_eq!(h, 1.0 - a.powi(6), epsilon = 0.03);
        // White noise is already minimum variance.
        let w: Vec<f64> = (0..20_000).map(|_| r.normal()).collect();
        assert_abs_diff_eq!(harris_index(&w, 1.0, 2.0).unwrap(), 1.0, epsilon = 0.03);
    }

    #[test]
    fn overshoot_and_settling_of_a_known_response() {
        // SP 50 → 60 at t = 100; PV overshoots to 63 (30 %), then holds 60.
        let n = 400;
        let sp: Vec<f64> = (0..n).map(|i| if i < 100 { 50.0 } else { 60.0 }).collect();
        let pv: Vec<f64> = (0..n)
            .map(|i| match i {
                0..=99 => 50.0,
                100..=119 => 50.0 + 13.0 * (i - 100) as f64 / 20.0,
                120..=149 => 63.0 - 3.0 * (i - 120) as f64 / 30.0,
                _ => 60.0,
            })
            .collect();
        let mut o = Owned::new(pv, vec![50.0; n]);
        o.sp = sp;
        let p = Prepared::new(&o.data()).unwrap();
        let s = step_responses(&p, None);
        assert_eq!(s.len(), 1);
        assert_abs_diff_eq!(s[0].overshoot_pct, 30.0, epsilon = 1e-9);
        // Band 0.5 %: leaves it last at PV > 60.5, i.e. i = 144.
        assert_abs_diff_eq!(s[0].settling_s.unwrap(), 45.0, epsilon = 1.0);
        let r = performance(&o.data(), &p, &DiagThresholds::default());
        assert_eq!(r.status, DiagStatus::Warn);
    }

    #[test]
    fn a_tracking_setpoint_gives_no_steps() {
        // A cascade inner setpoint that moves 1 % every sample is not a step.
        let n = 400;
        let sp: Vec<f64> = (0..n)
            .map(|i| 50.0 + 10.0 * ((i as f64) * 0.3).sin())
            .collect();
        let mut o = Owned::new(sp.clone(), vec![50.0; n]);
        o.sp = sp;
        let p = Prepared::new(&o.data()).unwrap();
        assert!(step_responses(&p, None).is_empty());
    }

    #[test]
    fn configuration_finds_wrong_action_and_no_integral() {
        let mut o = Owned::new(vec![50.0; 200], vec![50.0; 200]);
        o.config.action = ControlAction::Direct;
        let model = ProcessModel::Fopdt {
            k: PercentPerPercent::new(1.0),
            tau: Seconds::new(20.0),
            theta: Seconds::new(2.0),
        };
        let mut d = o.data();
        d.model = Some(&model);
        d.gains = Some(CurrentGains {
            kc: PercentPerPercent::new(1.0),
            ti: None,
            td: Seconds::new(0.0),
        });
        let p = Prepared::new(&d).unwrap();
        let r = configuration(&d, &p, &DiagThresholds::default());
        assert_eq!(r.status, DiagStatus::Fail);
        assert!(
            r.explanation.contains("positive feedback"),
            "{}",
            r.explanation
        );
        assert!(r.explanation.contains("no integral"), "{}", r.explanation);
    }
}
