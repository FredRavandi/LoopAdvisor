//! Health tab: the diagnostics of every loop, ranked worst first, with the
//! evidence for the selected loop (results table, PV–CV phase plot, error
//! spectrum and autocorrelation). Every recommended action here is
//! advisory, so the tab carries the disclaimer.

use super::{BAD, GOOD, WARN};
use crate::app::App;
use crate::plot::{duration, hms, num};
use crate::worker::SourceKind;
use egui::{Color32, RichText};
use egui_plot::{Line, Plot, Points};
use lt_core::diag::{DiagResult, DiagStatus};
use lt_diag::LoopHealth;

/// Colour of a status.
pub fn status_color(s: DiagStatus, ui: &egui::Ui) -> Color32 {
    match s {
        DiagStatus::Ok => GOOD,
        DiagStatus::Warn => WARN,
        DiagStatus::Fail => BAD,
        DiagStatus::Unknown => ui.visuals().weak_text_color(),
    }
}

/// Colour of a health score.
pub fn score_color(score: f64) -> Color32 {
    if score >= 80.0 {
        GOOD
    } else if score >= 50.0 {
        WARN
    } else {
        BAD
    }
}

/// The worst status of a loop's results.
fn worst(h: &LoopHealth) -> DiagStatus {
    h.results
        .iter()
        .map(|r| r.status)
        .fold(DiagStatus::Ok, DiagStatus::worst)
}

/// The "Fix this first" banner for a loop whose gate checks failed.
pub fn gate_banner(ui: &mut egui::Ui, h: &LoopHealth) -> bool {
    let gate = h.gate();
    if gate.is_empty() {
        return false;
    }
    let names: Vec<&str> = gate.iter().map(|g| g.label()).collect();
    egui::Frame::new()
        .fill(Color32::from_rgba_unmultiplied(225, 70, 60, 40))
        .stroke(egui::Stroke::new(1.0, BAD))
        .corner_radius(4)
        .inner_margin(egui::Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(format!(
                    "Fix this first: {} failed on the Health tab. Tuning is not recommended \
                     until this is resolved.",
                    names.join(", ")
                ))
                .strong()
                .color(BAD),
            );
        });
    true
}

/// Draws the tab.
pub fn show(app: &mut App, ui: &mut egui::Ui) {
    super::tune::banner(ui);
    super::help::show(ui, super::help::Topic::Health);
    if app.info().is_none() {
        ui.label("Open a source first.");
        return;
    }
    // First visit: run once there is some data.
    let h = &app.health;
    if h.result.is_none() && h.pending.is_none() && h.error.is_none() && !app.store.is_empty() {
        app.request_health();
    }
    toolbar(app, ui);
    if let Some(e) = &app.health.error {
        ui.colored_label(BAD, format!("Diagnostics failed: {e}"));
    }
    let Some(res) = app.health.result.clone() else {
        if app.health.pending.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Analysing…");
            });
        }
        return;
    };
    let rep = &res.report;
    ui.add_space(4.0);
    if let Some(i) = ranking(app, ui, rep) {
        app.selected = Some(i);
        app.trend.overview = false;
    }
    ui.separator();
    let Some(cfg) = app.selected_config().cloned() else {
        return;
    };
    let Some(lh) = rep.loops.iter().find(|l| l.id == cfg.id) else {
        let why = rep
            .skipped
            .iter()
            .find(|s| s.id == cfg.id)
            .map_or("it was not in the analysed data", |s| s.reason.as_str());
        ui.label(format!("{} was not analysed: {why}.", cfg.id));
        return;
    };
    details(ui, lh);
}

fn toolbar(app: &mut App, ui: &mut egui::Ui) {
    ui.horizontal_wrapped(|ui| {
        let pending = app.health.pending.is_some();
        if ui
            .add_enabled(!pending, egui::Button::new("Run diagnostics"))
            .on_hover_text(format!(
                "Analyse every loop over the last {} of the buffer, or the A–B selection",
                duration(crate::app::HEALTH_MAX_S)
            ))
            .clicked()
        {
            app.request_health();
        }
        if pending {
            ui.spinner();
        }
        let has_sel = app.trend.selection().is_some();
        ui.add_enabled(
            has_sel,
            egui::Checkbox::new(&mut app.health.selection_only, "A–B selection only"),
        )
        .on_disabled_hover_text("Set cursors A and B on the Trend tab first");
        if app.kind() == Some(SourceKind::Live)
            && ui
                .checkbox(&mut app.settings.health_auto_refresh, "Refresh every 60 s")
                .changed()
        {
            app.save_settings();
        }
        if let Some(r) = &app.health.result {
            ui.label(
                RichText::new(format!(
                    "Analysed {}–{} ({}) in {} ms",
                    hms(r.range.0),
                    hms(r.range.1),
                    duration(r.range.1 - r.range.0),
                    r.elapsed.as_millis()
                ))
                .weak(),
            );
        }
    });
}

/// The ranked loop list and the common-oscillation groups. Returns the
/// index (in the source's loop list) of a loop the user clicked.
fn ranking(app: &App, ui: &mut egui::Ui, rep: &lt_diag::HealthReport) -> Option<usize> {
    let info = app.info()?;
    let mut clicked = None;
    egui::CollapsingHeader::new(RichText::new("Loops, worst first").strong())
        .default_open(true)
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("health_rank")
                .max_height(170.0)
                .show(ui, |ui| {
                    egui::Grid::new("health_rank_grid")
                        .striped(true)
                        .num_columns(5)
                        .show(ui, |ui| {
                            for (rank, h) in rep.loops.iter().enumerate() {
                                let idx = info.loops.iter().position(|c| c.id == h.id);
                                ui.label(format!("#{}", rank + 1));
                                let sel = idx.is_some() && idx == app.selected;
                                if ui
                                    .selectable_label(sel, RichText::new(h.id.to_string()).strong())
                                    .clicked()
                                {
                                    clicked = idx;
                                }
                                ui.label(
                                    RichText::new(format!("{:.0}", h.score))
                                        .strong()
                                        .color(score_color(h.score)),
                                )
                                .on_hover_text(format!(
                                    "Health score out of 100; confidence {:.0} %",
                                    h.confidence * 100.0
                                ));
                                let bad: Vec<String> = h
                                    .results
                                    .iter()
                                    .filter(|r| {
                                        matches!(r.status, DiagStatus::Warn | DiagStatus::Fail)
                                    })
                                    .map(|r| format!("{} {}", r.id.label(), r.status.label()))
                                    .collect();
                                ui.label(if bad.is_empty() {
                                    "no findings".to_owned()
                                } else {
                                    bad.join(" · ")
                                });
                                if h.gate().is_empty() {
                                    ui.label("");
                                } else {
                                    ui.label(RichText::new("FIX THIS FIRST").strong().color(BAD));
                                }
                                ui.end_row();
                            }
                        });
                });
            for g in &rep.groups {
                let names: Vec<String> = g.members.iter().map(|m| m.to_string()).collect();
                ui.label(
                    RichText::new(format!(
                        "Common oscillation {}: {} ({})",
                        duration(g.period_s),
                        names.join(", "),
                        g.reason
                    ))
                    .color(WARN),
                );
            }
            // Cascade pairs are read together: the outer loop's result depends on
            // the inner loop.
            for inner in info.loops.iter().filter(|l| l.cascade_outer().is_some()) {
                let Some(outer) = inner.cascade_outer() else {
                    continue;
                };
                let find = |id: &lt_core::config::LoopId| rep.loops.iter().find(|l| &l.id == id);
                if let (Some(o), Some(i)) = (find(outer), find(&inner.id)) {
                    ui.label(
                        RichText::new(format!(
                            "Cascade pair: {outer} (outer, score {:.0}) over {} (inner, score {:.0}). Tune the inner loop first.",
                            o.score, inner.id, i.score
                        ))
                        .weak(),
                    );
                }
            }
            for s in &rep.skipped {
                ui.label(RichText::new(format!("{} not analysed: {}", s.id, s.reason)).weak());
            }
        });
    clicked
}

fn details(ui: &mut egui::Ui, h: &LoopHealth) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(h.id.to_string()).strong().size(15.0));
        ui.label(
            RichText::new(format!("health {:.0}/100", h.score))
                .strong()
                .color(score_color(h.score)),
        );
        ui.label(RichText::new(format!("confidence {:.0} %", h.confidence * 100.0)).weak());
        let w = worst(h);
        ui.label(RichText::new(w.label()).color(status_color(w, ui)));
    });
    gate_banner(ui, h);
    let plot_h = 190.0;
    let table_h = (ui.available_height() - plot_h - 40.0).max(120.0);
    egui::ScrollArea::vertical()
        .id_salt("health_results")
        .max_height(table_h)
        .show(ui, |ui| {
            for r in &h.results {
                result_row(ui, r);
            }
        });
    ui.separator();
    plots(ui, h, plot_h);
}

fn result_row(ui: &mut egui::Ui, r: &DiagResult) {
    ui.horizontal_top(|ui| {
        let c = status_color(r.status, ui);
        ui.add_sized(
            [64.0, 18.0],
            egui::Label::new(RichText::new(r.status.label()).strong().color(c)),
        );
        let name = ui.add_sized(
            [170.0, 18.0],
            egui::Label::new(RichText::new(r.id.label()).strong()),
        );
        let mut hover: Vec<String> = r
            .metrics
            .iter()
            .map(|m| format!("{} = {} {}", m.name, num(m.value), m.unit))
            .collect();
        hover.push(format!("Confidence {:.0} %", r.confidence * 100.0));
        if let Some(rf) = &r.reference {
            hover.push(format!(
                "Reference: {}{}",
                rf.citation,
                if rf.checked {
                    ""
                } else {
                    " (not yet checked against the original)"
                }
            ));
        }
        name.on_hover_text(hover.join("\n"));
        ui.vertical(|ui| {
            ui.add(egui::Label::new(&r.explanation).wrap());
            if let Some(a) = &r.recommended_action {
                ui.add(egui::Label::new(RichText::new(format!("Next: {a}")).weak()).wrap());
            }
        });
    });
    ui.add_space(2.0);
}

fn plots(ui: &mut egui::Ui, h: &LoopHealth, height: f32) {
    let p = &h.plots;
    ui.columns(3, |cols| {
        cols[0].label(RichText::new("PV against CV (automatic)").strong());
        Plot::new("health_phase")
            .height(height)
            .x_axis_label("CV %")
            .y_axis_label("PV %")
            .allow_scroll(false)
            .show(&mut cols[0], |pl| {
                pl.points(Points::new("PV–CV", p.phase.clone()).radius(1.2));
            })
            .response
            .on_hover_text(
                "A parallelogram or a rectangle with sharp corners suggests a sticking valve; \
                 an ellipse is typical of a linear oscillation. Shown, not classified.",
            );

        cols[1].label(RichText::new("Error spectrum (log10 power)").strong());
        let spec: Vec<[f64; 2]> = p
            .spectrum
            .iter()
            .filter(|v| v[1] > 0.0)
            .map(|v| [v[0], v[1].log10()])
            .collect();
        Plot::new("health_spectrum")
            .height(height)
            .x_axis_label("Hz")
            .allow_scroll(false)
            .show(&mut cols[1], |pl| {
                pl.line(Line::new("spectrum", spec));
            })
            .response
            .on_hover_text(match h.oscillation {
                Some((period, amp)) => format!(
                    "Main oscillation: period {}, amplitude ±{} % (frequency {} Hz)",
                    duration(period),
                    num(amp),
                    num(1.0 / period)
                ),
                None => "No regular oscillation".into(),
            });

        cols[2].label(RichText::new("Error autocorrelation").strong());
        let acf: Vec<[f64; 2]> = p
            .acf
            .iter()
            .enumerate()
            .map(|(k, v)| [k as f64 * p.dt, *v])
            .collect();
        Plot::new("health_acf")
            .height(height)
            .x_axis_label("lag s")
            .include_y(-1.0)
            .include_y(1.0)
            .allow_scroll(false)
            .show(&mut cols[2], |pl| {
                pl.line(Line::new("ACF", acf));
            })
            .response
            .on_hover_text(
                "Regular zero crossings mean a regular oscillation (Thornhill, Huang and Zhang \
                 2003).",
            );
    });
}
