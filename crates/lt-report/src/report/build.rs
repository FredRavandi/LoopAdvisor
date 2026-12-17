//! Builds a [`ReportInput`] from analysis results. Every number shown is
//! formatted here, with its unit, so the renderers only lay text out.

use super::{
    AppliedSection, FeedforwardSection, FitRow, HealthSection, MemberRow, Meta, ModelSection, Plot,
    Recommendation, ReportInput, Row, RuleRow, Series, VerifySection,
};
use crate::analysis::{
    Candidate, ModelResult, TuneChoice, TuneJob, TuneResult, describe_gains, describe_model,
    ident_warning, kind_name, members, run_tune,
};
use crate::feedforward::FeedforwardResult;
use crate::fmt::{duration, num};
use crate::verify::{AppliedRecord, BeforeRecord, VerifyOutput};
use lt_core::config::{ControllerIdentity, LoopConfig, LoopLink, LoopMode};
use lt_diag::health::LoopHealth;
use lt_ident::fit::{GainInterval, ModelFit};
use lt_tuning::rules::Rule;
use std::time::{SystemTime, UNIX_EPOCH};

/// Everything the builder needs. All parts but the loop configuration are
/// optional; sections without their part are left out.
pub struct Parts<'a> {
    /// Header facts.
    pub meta: Meta,
    /// Controller identity.
    pub identity: Option<&'a ControllerIdentity>,
    /// Loop configuration.
    pub config: &'a LoopConfig,
    /// Health of the loop and the text describing its data window.
    pub health: Option<(&'a LoopHealth, String)>,
    /// Rows describing the test data.
    pub test: Vec<Row>,
    /// The identification result and the index of the fit in use.
    pub model: Option<(&'a ModelResult, usize)>,
    /// The tuning result shown to the engineer.
    pub tune: Option<&'a TuneResult>,
    /// Rules considered (see [`rules_considered`]).
    pub rules: Vec<RuleRow>,
    /// What was stored before the change.
    pub before: Option<&'a BeforeRecord>,
    /// The gains applied.
    pub applied: Option<&'a AppliedRecord>,
    /// The verification.
    pub verify: Option<&'a VerifyOutput>,
    /// The feedforward recommendation.
    pub feedforward: Option<&'a FeedforwardResult>,
    /// The engineer's notes.
    pub notes: String,
}

/// `YYYY-MM-DD HH:MM:SS` in UTC.
pub fn utc_text(t: SystemTime) -> String {
    let secs = t
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0));
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil date from days since 1970-01-01 (H. Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// The Windows user name (`USERNAME`), or `unknown`.
pub fn windows_user() -> String {
    std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "unknown".into())
}

fn member_rows(cfg: &LoopConfig, proposed: &[crate::analysis::MemberValue]) -> Vec<MemberRow> {
    let current = cfg
        .controller
        .map(|s| members(cfg.kind, &s.gains))
        .unwrap_or_default();
    proposed
        .iter()
        .map(|p| MemberRow {
            member: p.member.into(),
            unit: p.unit.into(),
            current: current
                .iter()
                .find(|c| c.member == p.member)
                .map(|c| c.value),
            value: p.value,
        })
        .collect()
}

fn loop_rows(cfg: &LoopConfig) -> Vec<Row> {
    let unit = |u: &Option<String>| u.as_deref().unwrap_or("").to_string();
    let span = |s: &lt_core::span::EuSpan, u: &Option<String>| {
        format!("{} to {} {}", num(s.lo().get()), num(s.hi().get()), unit(u))
            .trim_end()
            .to_string()
    };
    let mut rows = vec![
        Row::new("Loop", cfg.id.0.as_str()),
        Row::new("Instruction", crate::analysis::instruction_name(cfg.kind)),
        Row::new("Equation form", format!("{:?}", cfg.form)),
        Row::new("Action", format!("{:?}", cfg.action)),
        Row::new("PV span", span(&cfg.pv_span, &cfg.pv_unit)),
        Row::new("CV span", span(&cfg.cv_span, &cfg.cv_unit)),
        Row::new("Update period", duration(cfg.update_period.get())),
    ];
    if let Some(t) = cfg.task_period {
        rows.push(Row::new(
            "Task period (entered by the engineer)",
            duration(t.get()),
        ));
    }
    rows.push(Row::new(
        "Configuration provenance",
        format!(
            "{} ({})",
            cfg.provenance.source,
            if cfg.provenance.verified {
                "verified"
            } else {
                "not verified"
            }
        ),
    ));
    for l in &cfg.links {
        rows.push(Row::new("Link", link_text(l)));
    }
    rows
}

fn link_text(l: &LoopLink) -> String {
    format!("{:?} with {}", l.kind, l.other.0)
}

fn snapshot_rows(cfg: &LoopConfig) -> Vec<Row> {
    let Some(s) = cfg.controller else {
        return vec![Row::new("Controller settings", "not read")];
    };
    let mut rows: Vec<Row> = members(cfg.kind, &s.gains)
        .into_iter()
        .map(|m| {
            Row::new(
                m.member,
                format!("{} {}", num(m.value), m.unit)
                    .trim_end()
                    .to_string(),
            )
        })
        .collect();
    rows.push(Row::new(
        "CV limits",
        format!("{} % to {} %", num(s.cv_lo.get()), num(s.cv_hi.get())),
    ));
    rows.push(Row::new(
        "CV rate limits (up / down)",
        format!(
            "{} / {} %/s (0 = none)",
            num(s.cv_roc_incr.get()),
            num(s.cv_roc_decr.get())
        ),
    ));
    rows.push(Row::new(
        "Weights and options",
        format!(
            "P setpoint weight {}, D setpoint weight {}, D smoothing {}, PV proportional {}, PV derivative {}, derivative of error {}",
            num(s.p_sp_weight),
            num(s.d_sp_weight),
            s.d_smoothing,
            s.pv_proportional,
            s.pv_derivative,
            s.derivative_of_error
        ),
    ));
    rows
}

fn health_section(h: &LoopHealth, window: &str) -> HealthSection {
    HealthSection {
        score: h.score,
        confidence: h.confidence,
        window: window.into(),
        gate: h.gate().iter().map(|g| g.label().to_string()).collect(),
        results: h.results.clone(),
    }
}

fn interval_text(f: &ModelFit) -> Vec<Row> {
    let mut rows = vec![Row::new("Model", describe_model(&f.model))];
    if let Some(iv) = &f.intervals {
        let gain = match iv.gain {
            GainInterval::Gain(g) => format!("K: {} to {} %/%", num(g.lo.get()), num(g.hi.get())),
            GainInterval::Integrating(g) => {
                format!("Ki: {} to {} %/s per %", num(g.lo.get()), num(g.hi.get()))
            }
        };
        rows.push(Row::new("95 % interval, gain", gain));
        rows.push(Row::new(
            "95 % interval, dead time",
            format!(
                "{} to {}",
                duration(iv.theta.lo.get()),
                duration(iv.theta.hi.get())
            ),
        ));
        if let Some(t) = iv.tau {
            rows.push(Row::new(
                "95 % interval, τ",
                format!("{} to {}", duration(t.lo.get()), duration(t.hi.get())),
            ));
        }
        if let Some(t) = iv.tau2 {
            rows.push(Row::new(
                "95 % interval, τ2",
                format!("{} to {}", duration(t.lo.get()), duration(t.hi.get())),
            ));
        }
    } else {
        rows.push(Row::new("95 % intervals", "not available"));
    }
    rows.push(Row::new(
        "Fit",
        format!(
            "NRMSE {}, R² {}, RMSE {} % of span, {} samples",
            num(f.quality.nrmse),
            num(f.quality.r2),
            num(f.quality.rmse),
            f.quality.n
        ),
    ));
    rows
}

fn model_section(m: &ModelResult, used: usize) -> ModelSection {
    let used = used.min(m.fits.len().saturating_sub(1));
    let mut notes = m.notes.clone();
    notes.push(format!(
        "{} identification on {} samples at {}.",
        if m.closed_loop {
            "Closed-loop"
        } else {
            "Open-loop"
        },
        m.pv.len(),
        duration(m.dt.get())
    ));
    let rows = m.fits.get(used).map(interval_text).unwrap_or_default();
    let fits = m
        .fits
        .iter()
        .enumerate()
        .map(|(i, f)| FitRow {
            model: format!("{}: {}", kind_name(f.kind), describe_model(&f.model)),
            nrmse: f.quality.nrmse,
            r2: f.quality.r2,
            bic: f.quality.bic,
            warnings: f
                .warnings
                .iter()
                .map(|w| ident_warning(*w).to_string())
                .collect(),
            selected: i == used,
        })
        .collect();
    let dt = m.dt.get();
    let t: Vec<f64> = (0..m.pv.len()).map(|i| i as f64 * dt).collect();
    let mut series = vec![Series::new("Measured PV", &t, &m.pv)];
    if let Some(f) = m.fits.get(used) {
        series.push(Series::new("Model", &t, &f.fitted));
    }
    ModelSection {
        notes,
        rows,
        fits,
        plot: Some(Plot {
            title: "Measured and modelled PV".into(),
            x_label: "Time in the fitted window (s)".into(),
            y_label: "PV (% of span)".into(),
            series,
        }),
    }
}

fn pair(cur: Option<String>, new: Option<String>) -> String {
    match (cur, new) {
        (Some(c), Some(n)) => format!("{c} → {n}"),
        (None, Some(n)) => n,
        (Some(c), None) => format!("{c} → —"),
        (None, None) => "—".into(),
    }
}

fn metric_rows(prop: &Candidate, cur: Option<&Candidate>) -> Vec<Row> {
    let sp = |c: &Candidate| c.whatif.as_ref().map(|w| w.sp);
    let ld = |c: &Candidate| c.whatif.as_ref().map(|w| w.load);
    let both = |f: &dyn Fn(&Candidate) -> Option<String>| pair(cur.and_then(f), f(prop));
    vec![
        Row::new(
            "SP step: overshoot",
            both(&|c| sp(c).map(|s| format!("{} %", num(s.step.overshoot.get())))),
        ),
        Row::new(
            "SP step: rise time (10–90 %)",
            both(&|c| {
                sp(c)
                    .and_then(|s| s.step.rise_time)
                    .map(|t| duration(t.get()))
            }),
        ),
        Row::new(
            "SP step: settling time",
            both(&|c| {
                sp(c)
                    .and_then(|s| s.step.settling_time)
                    .map(|t| duration(t.get()))
            }),
        ),
        Row::new(
            "SP step: IAE",
            both(&|c| sp(c).map(|s| format!("{} %·s", num(s.iae)))),
        ),
        Row::new(
            "SP step: CV travel",
            both(&|c| sp(c).map(|s| format!("{} %", num(s.cv_travel.get())))),
        ),
        Row::new(
            "Load step: peak deviation",
            both(&|c| ld(c).map(|l| format!("{} %", num(l.peak_deviation.get())))),
        ),
        Row::new(
            "Load step: recovery time",
            both(&|c| {
                ld(c)
                    .and_then(|l| l.recovery_time)
                    .map(|t| duration(t.get()))
            }),
        ),
    ]
}

fn robustness_rows(prop: &Candidate, cur: Option<&Candidate>) -> Vec<Row> {
    let r = |c: &Candidate| c.robustness;
    let both = |f: &dyn Fn(&Candidate) -> Option<String>| pair(cur.and_then(f), f(prop));
    vec![
        Row::new("Ms (peak sensitivity)", both(&|c| r(c).map(|x| num(x.ms)))),
        Row::new(
            "Mt (peak complementary sensitivity)",
            both(&|c| r(c).map(|x| num(x.mt))),
        ),
        Row::new("Gain margin", both(&|c| r(c).and_then(|x| x.gm).map(num))),
        Row::new(
            "Phase margin",
            both(&|c| r(c).and_then(|x| x.pm_deg).map(|v| format!("{} °", num(v)))),
        ),
    ]
}

fn plots(prop: &Candidate, cur: Option<&Candidate>) -> (Option<Plot>, Option<Plot>) {
    let Some(w) = prop.whatif.as_ref() else {
        return (None, None);
    };
    let dt = w.sp_run.dt.get();
    let ts = w.t_step.get();
    let axis = |n: usize| -> Vec<f64> { (0..n).map(|i| i as f64 * dt - ts).collect() };
    let x = axis(w.sp_run.pv.len());
    let mut s = vec![
        Series::new("Setpoint", &x, &w.sp_run.sp),
        Series::new("PV, proposed", &x, &w.sp_run.pv),
    ];
    if let Some(c) = cur.and_then(|c| c.whatif.as_ref()) {
        s.push(Series::new(
            "PV, current",
            &axis(c.sp_run.pv.len()),
            &c.sp_run.pv,
        ));
    }
    let sp_plot = Plot {
        title: "Setpoint step on the model".into(),
        x_label: "Time from the step (s)".into(),
        y_label: "% of PV span".into(),
        series: s,
    };
    let xl = axis(w.load_run.pv.len());
    let mut l = vec![Series::new("PV, proposed", &xl, &w.load_run.pv)];
    if let Some(c) = cur.and_then(|c| c.whatif.as_ref()) {
        l.push(Series::new(
            "PV, current",
            &axis(c.load_run.pv.len()),
            &c.load_run.pv,
        ));
    }
    let load_plot = Plot {
        title: "Load step on the model".into(),
        x_label: "Time from the step (s)".into(),
        y_label: "% of PV span".into(),
        series: l,
    };
    (Some(sp_plot), Some(load_plot))
}

fn recommendation(cfg: &LoopConfig, t: &TuneResult, choice: String) -> Recommendation {
    let cur = t.current.as_ref();
    let (sp_plot, load_plot) = plots(&t.proposed, cur);
    Recommendation {
        choice,
        recommended: t.recommended,
        members: member_rows(cfg, &t.members),
        metrics: metric_rows(&t.proposed, cur),
        robustness: robustness_rows(&t.proposed, cur),
        warnings: t.warnings.clone(),
        conversion_note: t.conversion_note.clone(),
        why: t.why.clone(),
        sp_plot,
        load_plot,
    }
}

/// Evaluates every rule that applies to the model of `job` and tabulates
/// the result; `chosen` is marked. Rules that cannot be evaluated are left
/// out.
pub fn rules_considered(job: &TuneJob, chosen: Option<Rule>) -> Vec<RuleRow> {
    let integrating = job.model.is_integrating();
    let mut out = Vec::new();
    for rule in Rule::ALL {
        let info = rule.info();
        let ultimate = matches!(
            rule,
            Rule::ZieglerNicholsUltimatePi
                | Rule::ZieglerNicholsUltimatePid
                | Rule::TyreusLuybenPi
                | Rule::TyreusLuybenPid
        );
        if info.integrating != integrating && !ultimate {
            continue;
        }
        let j = TuneJob {
            choice: TuneChoice::Rule(rule, None),
            ..job.clone()
        };
        let Ok(r) = run_tune(&j) else { continue };
        let w = r.proposed.whatif.as_ref();
        out.push(RuleRow {
            rule: info.name.into(),
            reference: info.reference.into(),
            reference_checked: info.reference_checked,
            aggressive: info.aggressive,
            gains: describe_gains(&r.proposed.gains),
            ms: r.proposed.robustness.map(|x| x.ms),
            overshoot: w.map(|w| w.sp.step.overshoot.get()),
            settling: w.and_then(|w| w.sp.step.settling_time).map(|t| t.get()),
            chosen: chosen == Some(rule),
        });
    }
    out
}

fn verify_section(v: &VerifyOutput) -> VerifySection {
    let step = v
        .step
        .map(|s| {
            vec![
                Row::new(
                    "Setpoint step",
                    format!("{} % at t = {}", num(s.size), duration(s.t)),
                ),
                Row::new(
                    "Operating point before the step",
                    format!("SP {} %, CV {} %", num(s.y0), num(s.u0)),
                ),
            ]
        })
        .unwrap_or_default();
    let plot = v.plot.as_ref().map(|p| Plot {
        title: "Predicted and recorded response to the setpoint step".into(),
        x_label: "Time from the step (s)".into(),
        y_label: "Response (fraction of the step)".into(),
        series: vec![
            Series::new("Recorded", &p.tau, &p.recorded),
            Series::new("Predicted", &p.tau, &p.predicted),
        ],
    });
    VerifySection {
        step,
        result: v.result.clone(),
        kpis: v.rows.clone(),
        plot,
        notes: v.notes.clone(),
    }
}

fn feedforward_section(f: &FeedforwardResult) -> FeedforwardSection {
    let d = &f.design;
    let dt = f.what_if.cases.first().map_or(0.5, |c| c.run.run.dt.get());
    let ts = f.what_if.t_step.get();
    let axis = |n: usize| -> Vec<f64> { (0..n).map(|i| i as f64 * dt - ts).collect() };
    let mut series = Vec::new();
    for c in &f.what_if.cases {
        let name = if c.fraction == 0.0 {
            "PV, no feedforward".to_string()
        } else {
            format!("PV, feedforward at {:.0} % of the gain", 100.0 * c.fraction)
        };
        series.push(Series::new(name, &axis(c.run.run.pv.len()), &c.run.run.pv));
    }
    let plot = Plot {
        title: "Step in the measured disturbance, on the model".into(),
        x_label: "Time from the step (s)".into(),
        y_label: "% of PV span".into(),
        series,
    };
    let n = f.gd.residual.len();
    let x: Vec<f64> = (0..n).map(|i| i as f64 * f.dt.get()).collect();
    let fit_plot = Plot {
        title: "Disturbance model on the recorded data".into(),
        x_label: "Time from the start of the window (s)".into(),
        y_label: "% of PV span".into(),
        series: vec![
            Series::new("PV not explained by the CV", &x, &f.gd.residual),
            Series::new("Fitted disturbance model", &x, &f.gd.fit.fitted),
        ],
    };
    let mut model = interval_text(&f.gd.fit);
    if let Some(r) = model.first_mut() {
        r.label = "Disturbance model".into();
    }
    let design = vec![
        Row::new(
            "Gain Kff",
            format!(
                "{} % of CV span per % of DV span = {} {} per {}",
                num(d.gain.get()),
                num(f.gain_eu),
                f.cv_unit,
                f.dv_unit
            ),
        ),
        Row::new(
            "Gain to start with",
            format!(
                "{} {} per {} (a fraction of the computed gain; a judgement value)",
                num(f.start_gain_eu),
                f.cv_unit,
                f.dv_unit
            ),
        ),
        Row::new("Lead", duration(d.lead.get())),
        Row::new("Lag", duration(d.lag.get())),
        Row::new(
            "Dead time",
            if d.delay.get() > 0.0 {
                duration(d.delay.get())
            } else {
                "none".into()
            },
        ),
    ];
    let what_if = f
        .what_if
        .cases
        .iter()
        .map(|c| {
            let label = if c.fraction == 0.0 {
                "No feedforward".to_string()
            } else {
                format!("Feedforward at {:.0} % of the gain", 100.0 * c.fraction)
            };
            Row::new(
                label,
                format!(
                    "peak deviation {} % of span, IAE {} %·s, valve travel {} %",
                    num(c.peak_deviation.get()),
                    num(c.iae),
                    num(c.input_travel.get())
                ),
            )
        })
        .collect();
    FeedforwardSection {
        dv: f.dv_name.clone(),
        confidence: f.confidence.label().into(),
        model,
        design,
        warnings: f.warnings.clone(),
        steps: f.steps.clone(),
        what_if,
        plot: Some(plot),
        fit_plot: Some(fit_plot),
    }
}

fn caveats(p: &Parts, report: &ReportInput) -> Vec<String> {
    let mut c: Vec<String> = Vec::new();
    let mut add = |s: String| {
        if !c.contains(&s) {
            c.push(s);
        }
    };
    if let Some(h) = &report.health {
        for r in &h.results {
            if let Some(rf) = &r.reference
                && !rf.checked
            {
                add(format!(
                    "Diagnostic \"{}\": the reference ({}) has not yet been checked against the original.",
                    r.id.label(),
                    rf.citation
                ));
            }
        }
    }
    let unchecked: Vec<&RuleRow> = report
        .rules
        .iter()
        .filter(|r| !r.reference_checked)
        .collect();
    if !unchecked.is_empty() {
        add(format!(
            "{} of the {} tuning rules considered have formulas not yet checked against their sources (marked in the table).",
            unchecked.len(),
            report.rules.len()
        ));
    }
    if let Some(t) = p.tune
        && let Some(rule) = t.rule
        && !rule.info().reference_checked
    {
        add(format!(
            "The recommendation uses {}, whose formula has not yet been checked against its source.",
            rule.info().name
        ));
    }
    if let Some(r) = &report.recommendation
        && let Some(n) = &r.conversion_note
    {
        add(format!("Gain conversion: {n}"));
    }
    if !p.config.provenance.verified {
        add(format!(
            "The loop configuration is not verified ({}).",
            p.config.provenance.source
        ));
    }
    if let Some(a) = p.applied
        && a.how == crate::verify::HowApplied::ByHand
    {
        add(
            "The applied gains were entered by hand; they were not read from the controller."
                .into(),
        );
    }
    if p.applied.is_some() && p.verify.is_some_and(|v| v.result.is_none()) {
        add(
            "No setpoint step was captured after the change, so the prediction was not checked."
                .into(),
        );
    }
    if report.feedforward.is_some() {
        add(
            "Feedforward: the lead/lag limit and the starting fraction of the gain are judgement values, not from a reference, and the design formula has not been checked against a worked example from the book (docs/VERIFY.md)."
                .into(),
        );
        if p.config.kind == lt_core::config::LoopKind::Ppid {
            add(
                "Feedforward: how a PPID scales Inp_FF when the CV span does not start at 0 is not settled in the manual (VERIFY PPID-29)."
                    .into(),
            );
        }
    }
    add("Advisory only. The engineer decides and applies every change in Studio 5000; LoopAdvisor never writes to a controller.".into());
    c
}

/// Builds the report input.
pub fn build(p: &Parts) -> ReportInput {
    let cfg = p.config;
    let mut controller = Vec::new();
    if let Some(i) = p.identity {
        controller.push(Row::new("Controller", i.name.as_str()));
        controller.push(Row::new("Catalogue number", i.catalog.as_str()));
        controller.push(Row::new("Firmware", i.firmware.as_str()));
    } else {
        controller.push(Row::new("Controller", "not known"));
    }
    let mut r = ReportInput {
        meta: p.meta.clone(),
        controller,
        loop_info: loop_rows(cfg),
        snapshot: snapshot_rows(cfg),
        health: p.health.as_ref().map(|(h, w)| health_section(h, w)),
        test: p.test.clone(),
        model: p.model.map(|(m, i)| model_section(m, i)),
        rules: p.rules.clone(),
        recommendation: None,
        applied: None,
        verify: p.verify.map(verify_section),
        feedforward: p.feedforward.map(feedforward_section),
        caveats: Vec::new(),
        notes: p.notes.clone(),
    };
    if let Some(t) = p.tune {
        let choice = match (t.rule, t.lambda) {
            (Some(rule), Some(l)) => format!("{}, λ = {}", rule.info().name, duration(l.get())),
            (Some(rule), None) => rule.info().name.to_string(),
            (None, _) => "Gains typed in or the controller's current gains".to_string(),
        };
        let choice = p
            .before
            .map_or(choice.clone(), |b| format!("{choice} ({})", b.choice_text));
        r.recommendation = Some(recommendation(cfg, t, choice));
    }
    if let Some(a) = p.applied {
        let before = p
            .before
            .and_then(|b| b.current)
            .or_else(|| cfg.controller.map(|s| s.gains));
        let before_m = before.map(|g| members(cfg.kind, &g)).unwrap_or_default();
        let rows = members(cfg.kind, &a.gains)
            .into_iter()
            .map(|m| MemberRow {
                current: before_m
                    .iter()
                    .find(|b| b.member == m.member)
                    .map(|b| b.value),
                member: m.member.into(),
                unit: m.unit.into(),
                value: m.value,
            })
            .collect();
        r.applied = Some(AppliedSection {
            how: a.how.label().into(),
            at: format!("from t = {}", duration(a.at)),
            members: rows,
        });
    }
    r.caveats = caveats(p, &r);
    r
}

/// A report request with everything owned, so that it can be sent to a
/// worker thread: [`Job::run`] evaluates the rules considered, builds the
/// report and writes the files.
#[derive(Debug, Clone)]
pub struct Job {
    /// Output folder.
    pub dir: std::path::PathBuf,
    /// File name without extension (made file-name-safe).
    pub base: String,
    /// Also write the workbook.
    pub xlsx: bool,
    /// Header facts.
    pub meta: Meta,
    /// Controller identity.
    pub identity: Option<ControllerIdentity>,
    /// Loop configuration.
    pub config: LoopConfig,
    /// Health of the loop and the text describing its window.
    pub health: Option<(LoopHealth, String)>,
    /// Rows describing the test data.
    pub test: Vec<Row>,
    /// Identification result and the fit in use.
    pub model: Option<(ModelResult, usize)>,
    /// The tuning result shown.
    pub tune: Option<TuneResult>,
    /// The request behind `tune`, for the rules table.
    pub tune_job: Option<TuneJob>,
    /// Stored before the change.
    pub before: Option<BeforeRecord>,
    /// Gains applied.
    pub applied: Option<AppliedRecord>,
    /// Verification.
    pub verify: Option<VerifyOutput>,
    /// The feedforward recommendation.
    pub feedforward: Option<FeedforwardResult>,
    /// Engineer notes.
    pub notes: String,
    /// The data window for the CSV and workbook.
    pub data: super::ReportData,
}

impl Job {
    /// Builds and writes the report.
    pub fn run(&self) -> Result<super::Outputs, crate::session::ReportError> {
        let rules = self
            .tune_job
            .as_ref()
            .map(|j| rules_considered(j, self.tune.as_ref().and_then(|t| t.rule)))
            .unwrap_or_default();
        let input = build(&Parts {
            meta: self.meta.clone(),
            identity: self.identity.as_ref(),
            config: &self.config,
            health: self.health.as_ref().map(|(h, w)| (h, w.clone())),
            test: self.test.clone(),
            model: self.model.as_ref().map(|(m, i)| (m, *i)),
            tune: self.tune.as_ref(),
            rules,
            before: self.before.as_ref(),
            applied: self.applied.as_ref(),
            verify: self.verify.as_ref(),
            feedforward: self.feedforward.as_ref(),
            notes: self.notes.clone(),
        });
        super::write_report(&self.dir, &self.base, &input, &self.data, self.xlsx)
    }
}

/// Mode code text for the test rows.
pub fn mode_text(code: f64) -> &'static str {
    match LoopMode::from_code(code) {
        LoopMode::Auto => "Auto",
        LoopMode::Manual => "Manual",
        LoopMode::Cascade => "Cascade",
        LoopMode::Hand => "Hand",
        _ => "other",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_text_matches_known_instants() {
        let at = |s: u64| UNIX_EPOCH + std::time::Duration::from_secs(s);
        assert_eq!(utc_text(at(0)), "1970-01-01 00:00:00");
        assert_eq!(utc_text(at(951_782_400)), "2000-02-29 00:00:00");
        assert_eq!(utc_text(at(1_000_000_000)), "2001-09-09 01:46:40");
        assert_eq!(utc_text(at(1_709_164_800)), "2024-02-29 00:00:00");
        assert_eq!(utc_text(at(1_709_164_800 + 86_399)), "2024-02-29 23:59:59");
        assert_eq!(utc_text(at(1_798_761_599)), "2026-12-31 23:59:59");
    }
}
