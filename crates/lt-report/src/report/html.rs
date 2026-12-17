//! The HTML report: one self-contained file, no scripts, no external
//! resources. Layout is plain tables and sections that print well; the
//! advisory line is fixed to the foot of every printed page.

use super::svg::{esc, svg};
use super::{
    ADVISORY, AppliedSection, FeedforwardSection, HealthSection, MemberRow, ModelSection, Plot,
    Recommendation, ReportInput, Row, RuleRow, VerifySection,
};
use crate::fmt::{duration, num};
use lt_core::diag::DiagStatus;
use lt_diag::verify::Verdict;

const CSS: &str = "\
body{font-family:Segoe UI,Arial,sans-serif;font-size:13px;color:#1b1b1b;margin:0 auto;max-width:980px;padding:16px 20px 60px}\
h1{font-size:22px;margin:8px 0 4px}h2{font-size:16px;border-bottom:2px solid #1f5fa8;padding-bottom:3px;margin-top:26px}\
h3{font-size:13px;margin:14px 0 4px}\
table{border-collapse:collapse;margin:6px 0 10px;width:100%}\
th,td{border:1px solid #c9c9c9;padding:3px 7px;text-align:left;vertical-align:top}\
th{background:#eef2f7}td.n{text-align:right;font-variant-numeric:tabular-nums}\
.kv td:first-child{width:32%;background:#f6f8fb;font-weight:600}\
.advisory{background:#fff3cd;border:1px solid #d4a900;padding:6px 10px;font-weight:600}\
.foot{position:fixed;left:0;right:0;bottom:0;background:#fff3cd;border-top:1px solid #d4a900;padding:4px 20px;font-weight:600;font-size:12px}\
.ok{color:#1b6e2d;font-weight:600}.warn{color:#8a5a00;font-weight:600}.fail{color:#a31616;font-weight:600}.unk{color:#555}\
.note{color:#444}.caveat li{margin:2px 0}pre{white-space:pre-wrap;background:#f6f8fb;padding:8px;border:1px solid #d6dce5}\
svg{max-width:100%;height:auto;border:1px solid #d6dce5;margin:4px 0}\
@page{margin:16mm 14mm 22mm}@media print{body{padding-bottom:0}h2{break-after:avoid}table,svg{break-inside:avoid}}";

fn class(s: DiagStatus) -> &'static str {
    match s {
        DiagStatus::Ok => "ok",
        DiagStatus::Warn => "warn",
        DiagStatus::Fail => "fail",
        DiagStatus::Unknown => "unk",
    }
}

fn kv(rows: &[Row]) -> String {
    if rows.is_empty() {
        return "<p class=\"note\">Not available.</p>".into();
    }
    let mut o = String::from("<table class=\"kv\">");
    for r in rows {
        o.push_str(&format!(
            "<tr><td>{}</td><td>{}</td></tr>",
            esc(&r.label),
            esc(&r.value)
        ));
    }
    o.push_str("</table>");
    o
}

fn list(items: &[String]) -> String {
    if items.is_empty() {
        return String::new();
    }
    let mut o = String::from("<ul>");
    for i in items {
        o.push_str(&format!("<li>{}</li>", esc(i)));
    }
    o.push_str("</ul>");
    o
}

fn plot(p: &Option<Plot>) -> String {
    p.as_ref().map(svg).unwrap_or_default()
}

fn opt(v: Option<f64>) -> String {
    v.map_or("—".into(), num)
}

fn members(rows: &[MemberRow], current: &str, value: &str) -> String {
    let mut o = format!(
        "<table><tr><th>Member</th><th>{}</th><th>{}</th><th>Unit</th></tr>",
        esc(current),
        esc(value)
    );
    for m in rows {
        o.push_str(&format!(
            "<tr><td>{}</td><td class=\"n\">{}</td><td class=\"n\">{}</td><td>{}</td></tr>",
            esc(&m.member),
            opt(m.current),
            num(m.value),
            esc(&m.unit)
        ));
    }
    o.push_str("</table>");
    o
}

fn health(h: &HealthSection) -> String {
    let mut o = format!(
        "<h2 id=\"health\">Diagnostics</h2><p>Health score <b>{:.0}</b> of 100 (confidence {:.0} %). Data: {}.</p>",
        h.score,
        100.0 * h.confidence,
        esc(&h.window)
    );
    if !h.gate.is_empty() {
        o.push_str(&format!(
            "<p class=\"fail\">Tuning is not recommended until these are resolved: {}.</p>",
            esc(&h.gate.join(", "))
        ));
    }
    o.push_str("<table><tr><th>Check</th><th>Status</th><th>Finding</th><th>Action</th></tr>");
    for r in &h.results {
        let mut finding = esc(&r.explanation);
        if !r.metrics.is_empty() {
            let m: Vec<String> = r
                .metrics
                .iter()
                .map(|m| format!("{} {} {}", esc(&m.name), num(m.value), esc(&m.unit)))
                .collect();
            finding.push_str(&format!("<br><span class=\"note\">{}</span>", m.join("; ")));
        }
        if let Some(rf) = &r.reference {
            finding.push_str(&format!(
                "<br><span class=\"note\">Reference: {}{}</span>",
                esc(&rf.citation),
                if rf.checked {
                    ""
                } else {
                    " (not yet checked against the original)"
                }
            ));
        }
        o.push_str(&format!(
            "<tr><td>{}</td><td class=\"{}\">{}</td><td>{}</td><td>{}</td></tr>",
            esc(r.id.label()),
            class(r.status),
            r.status.label(),
            finding,
            esc(r.recommended_action.as_deref().unwrap_or(""))
        ));
    }
    o.push_str("</table>");
    o
}

fn model(m: &ModelSection) -> String {
    let mut o = String::from("<h2 id=\"model\">Model fit</h2>");
    o.push_str(&list(&m.notes));
    o.push_str(&kv(&m.rows));
    o.push_str("<h3>Fits tried</h3><table><tr><th>Model</th><th>NRMSE</th><th>R²</th><th>BIC</th><th>Warnings</th></tr>");
    for f in &m.fits {
        o.push_str(&format!(
            "<tr><td>{}{}</td><td class=\"n\">{}</td><td class=\"n\">{}</td><td class=\"n\">{}</td><td>{}</td></tr>",
            esc(&f.model),
            if f.selected { " <b>(used)</b>" } else { "" },
            num(f.nrmse),
            num(f.r2),
            num(f.bic),
            esc(&f.warnings.join("; "))
        ));
    }
    o.push_str("</table>");
    o.push_str(&plot(&m.plot));
    o
}

fn rules(rows: &[RuleRow]) -> String {
    let mut o = String::from(
        "<h2 id=\"rules\">Tuning rules considered</h2><table><tr><th>Rule</th><th>Ideal-form gains</th><th>Ms</th><th>SP overshoot</th><th>SP settling</th><th>Reference</th></tr>",
    );
    for r in rows {
        o.push_str(&format!(
            "<tr><td>{}{}{}</td><td>{}</td><td class=\"n\">{}</td><td class=\"n\">{}</td><td class=\"n\">{}</td><td>{}{}</td></tr>",
            esc(&r.rule),
            if r.aggressive { " (aggressive)" } else { "" },
            if r.chosen { " <b>(chosen)</b>" } else { "" },
            esc(&r.gains),
            opt(r.ms),
            r.overshoot.map_or("—".into(), |v| format!("{} %", num(v))),
            r.settling.map_or("—".into(), duration),
            esc(&r.reference),
            if r.reference_checked {
                ""
            } else {
                " (not yet checked against the original)"
            }
        ));
    }
    o.push_str("</table>");
    o
}

fn recommendation(r: &Recommendation) -> String {
    let mut o = format!(
        "<h2 id=\"recommendation\">Recommendation</h2><p>{}: {}</p>",
        esc(&r.choice),
        if r.recommended {
            "<b>recommended</b> (stable, margins within policy)."
        } else {
            "<span class=\"warn\">shown for comparison, not recommended.</span>"
        }
    );
    o.push_str(&list(&r.warnings));
    o.push_str("<h3>Values to enter in Studio 5000</h3>");
    o.push_str(&members(&r.members, "Current", "Proposed"));
    if let Some(n) = &r.conversion_note {
        o.push_str(&format!("<p class=\"warn\">{}</p>", esc(n)));
    }
    o.push_str("<h3>Predicted performance</h3>");
    o.push_str(&kv(&r.metrics));
    o.push_str("<h3>Robustness</h3>");
    o.push_str(&kv(&r.robustness));
    o.push_str(&plot(&r.sp_plot));
    o.push_str(&plot(&r.load_plot));
    o.push_str(&format!("<h3>Why</h3><pre>{}</pre>", esc(&r.why)));
    o
}

fn feedforward(f: &FeedforwardSection) -> String {
    let mut o = format!(
        "<h2 id=\"feedforward\">Feedforward</h2><p>Measured disturbance: {} (confidence {}).</p>",
        esc(&f.dv),
        esc(&f.confidence)
    );
    o.push_str(&list(&f.warnings));
    o.push_str("<h3>Disturbance model</h3>");
    o.push_str(&kv(&f.model));
    o.push_str(&plot(&f.fit_plot));
    o.push_str("<h3>Feedforward to build</h3>");
    o.push_str(&kv(&f.design));
    o.push_str("<ol>");
    for s in &f.steps {
        o.push_str(&format!("<li>{}</li>", esc(s)));
    }
    o.push_str("</ol><h3>Simulated step in the disturbance</h3>");
    o.push_str(&kv(&f.what_if));
    o.push_str(&plot(&f.plot));
    o
}

fn applied(a: &AppliedSection) -> String {
    format!(
        "<h2 id=\"applied\">Applied gains</h2><p>{} ({}).</p>{}",
        esc(&a.how),
        esc(&a.at),
        members(&a.members, "Before", "Applied")
    )
}

fn verdict_class(v: Verdict) -> &'static str {
    match v {
        Verdict::AsPredicted => "ok",
        Verdict::Faster | Verdict::Slower | Verdict::Inconclusive => "warn",
        Verdict::ModelMismatch => "fail",
    }
}

fn verify(v: &VerifySection) -> String {
    let mut o = String::from("<h2 id=\"verify\">Verification</h2>");
    o.push_str(&kv(&v.step));
    match &v.result {
        Some(r) => {
            o.push_str(&format!(
                "<p class=\"{}\" style=\"font-size:15px\">{} (confidence {})</p><p>{}</p><p>{}</p>",
                verdict_class(r.verdict),
                r.verdict.label(),
                r.confidence.label(),
                esc(&r.summary),
                esc(r.verdict.advice())
            ));
            o.push_str(&kv(&[
                Row::new("NRMSE (noise removed)", format!("{:.3} of the step", r.nrmse)),
                Row::new("Best time scale", format!("{:.2} (above 1: slower than predicted)", r.time_scale)),
                Row::new("Step size / noise σ", format!("{:.1}", r.step_to_noise)),
                Row::new(
                    "Overshoot, recorded / predicted",
                    format!("{:.1} % / {:.1} %", r.overshoot_recorded, r.overshoot_predicted),
                ),
                Row::new(
                    "Settling, recorded / predicted",
                    format!(
                        "{} / {}",
                        r.settling_recorded.map_or("not settled".into(), duration),
                        r.settling_predicted.map_or("not settled".into(), duration)
                    ),
                ),
            ]));
        }
        None => o.push_str("<p class=\"warn\">No setpoint step was captured after the change, so the prediction could not be checked.</p>"),
    }
    o.push_str(&plot(&v.plot));
    o.push_str(&list(&v.notes));
    if !v.kpis.is_empty() {
        o.push_str("<h3>KPIs before and after</h3><table><tr><th>KPI</th><th>Before</th><th>After</th><th>Unit</th><th>Change</th></tr>");
        for k in &v.kpis {
            let (text, cls) = match k.improved() {
                Some(true) => ("better", "ok"),
                Some(false) => ("worse", "fail"),
                None => ("about the same", "unk"),
            };
            o.push_str(&format!(
                "<tr><td>{}</td><td class=\"n\">{}</td><td class=\"n\">{}</td><td>{}</td><td class=\"{cls}\">{text}</td></tr>",
                esc(&k.label),
                opt(k.before),
                opt(k.after),
                esc(&k.unit)
            ));
        }
        o.push_str("</table>");
    }
    o
}

/// The report as one HTML document.
pub fn render(r: &ReportInput) -> String {
    let m = &r.meta;
    let mut o = String::with_capacity(32 * 1024);
    o.push_str("<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\">");
    o.push_str(&format!("<title>{}</title>", esc(&m.title)));
    o.push_str(&format!("<style>{CSS}</style></head><body>"));
    o.push_str(&format!("<div class=\"advisory\">{}</div>", esc(ADVISORY)));
    o.push_str(&format!("<h1>{}</h1>", esc(&m.title)));
    o.push_str(&kv(&[
        Row::new("Engineer", m.engineer.as_str()),
        Row::new("Generated (UTC)", m.generated.as_str()),
        Row::new("Source", m.source.as_str()),
        Row::new("LoopAdvisor version", m.app_version.as_str()),
        Row::new(
            "Executable SHA-256",
            m.exe_sha256.as_deref().unwrap_or("not available"),
        ),
    ]));
    o.push_str("<h2 id=\"controller\">Controller and loop</h2>");
    o.push_str(&kv(&r.controller));
    o.push_str(&kv(&r.loop_info));
    o.push_str("<h3>Configuration snapshot</h3>");
    o.push_str(&kv(&r.snapshot));
    if let Some(h) = &r.health {
        o.push_str(&health(h));
    }
    if !r.test.is_empty() {
        o.push_str("<h2 id=\"test\">Test data</h2>");
        o.push_str(&kv(&r.test));
    }
    if let Some(mo) = &r.model {
        o.push_str(&model(mo));
    }
    if !r.rules.is_empty() {
        o.push_str(&rules(&r.rules));
    }
    if let Some(rec) = &r.recommendation {
        o.push_str(&recommendation(rec));
    }
    if let Some(f) = &r.feedforward {
        o.push_str(&feedforward(f));
    }
    if let Some(a) = &r.applied {
        o.push_str(&applied(a));
    }
    if let Some(v) = &r.verify {
        o.push_str(&verify(v));
    }
    o.push_str("<h2 id=\"caveats\">What is not verified</h2>");
    if r.caveats.is_empty() {
        o.push_str("<p>Nothing was flagged.</p>");
    } else {
        o.push_str("<ul class=\"caveat\">");
        for c in &r.caveats {
            o.push_str(&format!("<li>{}</li>", esc(c)));
        }
        o.push_str("</ul>");
    }
    if !r.notes.trim().is_empty() {
        o.push_str(&format!(
            "<h2 id=\"notes\">Engineer's notes</h2><pre>{}</pre>",
            esc(&r.notes)
        ));
    }
    o.push_str(&format!("<div class=\"foot\">{}</div>", esc(ADVISORY)));
    o.push_str("</body></html>");
    o
}
