//! Verify tab (SPEC §15): after the engineer has applied the gains in
//! Studio 5000, compare the recorded response with the one predicted from
//! the model, and the loop's KPIs before and after.
//!
//! The tab never moves a setpoint or an output. Three steps: the record
//! made on the Tune tab, the gains now in the controller (detected, or
//! typed in), and a setpoint step made by the engineer in the controller.

use super::help::{self, Topic};
use super::tune::banner;
use super::{ALT, BAD, GOOD, PV, WARN};
use crate::analysis::members;
use crate::app::{App, Tab};
use crate::plot::{duration, hms, num};
use crate::worker::SourceKind;
use egui::{Color32, RichText};
use egui_plot::{Legend, Line, Plot};
use lt_core::config::{InstructionGains, LoopConfig};
use lt_diag::verify::Verdict;
use lt_report::verify::VerifyOutput;

/// Colour of a verdict.
pub fn verdict_color(v: Verdict, ui: &egui::Ui) -> Color32 {
    match v {
        Verdict::AsPredicted => GOOD,
        Verdict::Faster | Verdict::Slower => WARN,
        Verdict::ModelMismatch => BAD,
        Verdict::Inconclusive => ui.visuals().weak_text_color(),
    }
}

/// What the user asked for this frame.
#[derive(Default)]
struct Act {
    go_tune: bool,
    discard: bool,
    by_hand: bool,
    clear_applied: bool,
    run: bool,
}

/// A table of gain members: the value before and after (or proposed).
fn gain_table(
    ui: &mut egui::Ui,
    id: &str,
    cfg: &LoopConfig,
    columns: [&str; 2],
    a: Option<&InstructionGains>,
    b: &InstructionGains,
) {
    let new = members(cfg.kind, b);
    let old = a.map(|g| members(cfg.kind, g));
    egui::Grid::new(id)
        .striped(true)
        .num_columns(3)
        .show(ui, |ui| {
            ui.label(RichText::new("Member").weak());
            ui.label(RichText::new(columns[0]).weak());
            ui.label(RichText::new(columns[1]).weak());
            ui.end_row();
            for (i, m) in new.iter().enumerate() {
                ui.label(if m.unit.is_empty() {
                    m.member.to_owned()
                } else {
                    format!("{} [{}]", m.member, m.unit)
                });
                let before = old
                    .as_ref()
                    .and_then(|o| o.get(i))
                    .map_or("—".into(), |o| format!("{:.4}", o.value));
                ui.label(RichText::new(before).monospace());
                ui.label(
                    RichText::new(format!("{:.4}", m.value))
                        .strong()
                        .monospace(),
                );
                ui.end_row();
            }
        });
}

/// Draws the tab.
pub fn show(app: &mut App, ui: &mut egui::Ui) {
    banner(ui);
    help::show(ui, Topic::Verify);
    let Some(cfg) = app.selected_config().cloned() else {
        ui.label("Open a source and select a loop first.");
        return;
    };
    let kind = app.kind();
    let min_step = app.settings.verify_min_step_pct;
    let store_end = app.store.span().map(|s| s.1);
    let cursor_a = app.trend.cursor_a;
    let mut act = Act::default();
    let Some(st) = app.selected_state() else {
        return;
    };

    egui::ScrollArea::vertical().show(ui, |ui| {
        // Step 1: the record made on the Tune tab.
        ui.label(RichText::new("1. Before the change").strong());
        let Some(before) = st.before.clone() else {
            ui.label(
                "Nothing recorded. On the Tune tab, choose the gains you plan to apply and \
                 press Record before change.",
            );
            if ui.button("Go to the Tune tab").clicked() {
                act.go_tune = true;
            }
            return;
        };
        ui.horizontal_wrapped(|ui| {
            ui.label(format!(
                "Recorded at {} with the data from {} to {}.",
                hms(before.at),
                hms(before.window.0),
                hms(before.window.1)
            ));
            if ui.small_button("Discard the record").clicked() {
                act.discard = true;
            }
        });
        ui.label(
            RichText::new(format!(
                "Model: {}. Proposal: {}.",
                before.model_text, before.choice_text
            ))
            .weak(),
        );
        gain_table(
            ui,
            "verify_before",
            &cfg,
            ["Current", "Proposed"],
            before.current.as_ref(),
            &before.proposed,
        );
        ui.add_space(6.0);

        // Step 2: the gains now in the controller.
        ui.label(RichText::new("2. Gains applied").strong());
        match st.applied {
            Some(a) => {
                ui.horizontal_wrapped(|ui| {
                    ui.label(format!("Applied from {} ({}).", hms(a.at), a.how.label()));
                    if ui.small_button("Clear").clicked() {
                        act.clear_applied = true;
                    }
                });
                gain_table(
                    ui,
                    "verify_applied",
                    &cfg,
                    ["Proposed", "Applied"],
                    Some(&before.proposed),
                    &a.gains,
                );
            }
            None => {
                let hint = match kind {
                    Some(SourceKind::Live) => {
                        "Waiting for the controller's configuration to show new gains. The \
                         program reads it again every few seconds."
                    }
                    Some(SourceKind::Sim) => {
                        "Waiting for the simulated controller's gains to change."
                    }
                    _ => {
                        "A recording cannot show new gains. Enter the gains that were applied \
                         and the time from which they apply."
                    }
                };
                ui.label(RichText::new(hint).color(WARN));
            }
        }
        egui::CollapsingHeader::new("Enter the applied gains by hand")
            .default_open(st.applied.is_none() && kind == Some(SourceKind::Replay))
            .show(ui, |ui| {
                let names = members(cfg.kind, &before.proposed);
                ui.horizontal_wrapped(|ui| {
                    for (v, m) in st.applied_input.iter_mut().zip(&names) {
                        ui.label(if m.unit.is_empty() {
                            m.member.to_owned()
                        } else {
                            format!("{} [{}]", m.member, m.unit)
                        });
                        ui.add(egui::DragValue::new(v).speed(0.01).range(0.0..=1.0e6));
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    ui.label("Applied from t =");
                    ui.add(
                        egui::DragValue::new(&mut st.applied_at)
                            .speed(1.0)
                            .suffix(" s"),
                    );
                    if ui
                        .add_enabled(cursor_a.is_some(), egui::Button::new("Cursor A"))
                        .on_hover_text("Use cursor A of the Trend tab")
                        .clicked()
                        && let Some(a) = cursor_a
                    {
                        st.applied_at = a;
                    }
                    if ui
                        .add_enabled(store_end.is_some(), egui::Button::new("Latest data"))
                        .clicked()
                        && let Some(e) = store_end
                    {
                        st.applied_at = e;
                    }
                    if ui.button("Use these gains").clicked() {
                        act.by_hand = true;
                    }
                });
                ui.label(
                    RichText::new(
                        "Gains entered by hand are not checked against the controller; the \
                         report says so.",
                    )
                    .weak(),
                );
            });
        if st.applied.is_none() {
            return;
        }
        ui.add_space(6.0);

        // Step 3: the response.
        ui.label(RichText::new("3. Response to a setpoint step").strong());
        ui.label(
            RichText::new(format!(
                "Make a small setpoint step in the controller. The program looks for the first \
                 step of at least {min_step:.1} % after the change and never moves the \
                 setpoint itself."
            ))
            .weak(),
        );
        ui.horizontal(|ui| {
            let pending = st.verify_pending.is_some();
            if ui
                .add_enabled(!pending, egui::Button::new("Check now"))
                .clicked()
            {
                act.run = true;
            }
            if pending {
                ui.spinner();
            }
        });
        if st.verify.is_none() && st.verify_error.is_none() && st.verify_pending.is_none() {
            act.run = true;
        }
        if let Some(e) = &st.verify_error {
            ui.colored_label(BAD, e);
        }
        if let Some(v) = &st.verify {
            ui.separator();
            results(ui, &cfg, v);
        }
    });

    if act.go_tune {
        app.tab = Tab::Tune;
    }
    if act.discard
        && let Some(st) = app.selected_state()
    {
        st.before = None;
        st.applied = None;
        st.verify = None;
        st.verify_error = None;
    }
    if act.clear_applied
        && let Some(st) = app.selected_state()
    {
        st.applied = None;
        st.verify = None;
        st.verify_error = None;
    }
    if act.by_hand {
        app.set_applied_by_hand();
    }
    if act.run {
        app.request_verify();
    }
}

/// The verdict, the numbers, the plot and the KPI table.
fn results(ui: &mut egui::Ui, cfg: &LoopConfig, v: &VerifyOutput) {
    for n in &v.notes {
        ui.label(RichText::new(n).color(WARN));
    }
    if let (Some(step), Some(r)) = (&v.step, &v.result) {
        ui.horizontal_wrapped(|ui| {
            let color = verdict_color(r.verdict, ui);
            super::badge(ui, r.verdict.label(), color);
            ui.label(format!("confidence {}", r.confidence.label()));
            ui.label(
                RichText::new(format!(
                    "step of {} % at {} (from {} % setpoint)",
                    num(step.size),
                    hms(step.t),
                    num(step.y0)
                ))
                .weak(),
            );
        });
        ui.label(&r.summary);
        ui.label(r.verdict.advice());
        ui.add_space(4.0);
        ui.columns(2, |cols| {
            numbers(&mut cols[0], r);
            if let Some(p) = &v.plot {
                response_plot(&mut cols[1], p);
            }
        });
    }
    if !v.rows.is_empty() {
        ui.add_space(6.0);
        kpi_table(ui, cfg, v);
    }
}

fn numbers(ui: &mut egui::Ui, r: &lt_diag::verify::VerifyResult) {
    egui::Grid::new("verify_numbers")
        .striped(true)
        .num_columns(3)
        .show(ui, |ui| {
            ui.label("");
            ui.label(RichText::new("Recorded").weak());
            ui.label(RichText::new("Predicted").weak());
            ui.end_row();
            ui.label("Overshoot [% of the step]");
            ui.label(num(r.overshoot_recorded));
            ui.label(num(r.overshoot_predicted));
            ui.end_row();
            ui.label("Settling time");
            let settle = |s: Option<f64>| s.map_or("not settled".into(), duration);
            ui.label(settle(r.settling_recorded));
            ui.label(settle(r.settling_predicted));
            ui.end_row();
        });
    ui.label(
        RichText::new(format!(
            "Fit error {} of the step, noise removed. With the prediction's time scaled by {} \
             it is {}. The step is {}× the PV noise (σ {} %). Compared over {}.",
            num(r.nrmse),
            num(r.time_scale),
            num(r.nrmse_scaled),
            num(r.step_to_noise),
            num(r.noise_sigma),
            duration(r.horizon_s)
        ))
        .weak(),
    );
}

fn response_plot(ui: &mut egui::Ui, p: &lt_report::verify::ResponsePlot) {
    let series =
        |y: &[f64]| -> Vec<[f64; 2]> { p.tau.iter().zip(y).map(|(t, y)| [*t, *y]).collect() };
    Plot::new("verify_plot")
        .height(220.0)
        .legend(Legend::default())
        .x_axis_label("s from the setpoint step")
        .y_axis_label("PV, fraction of the step")
        .allow_scroll(false)
        .show(ui, |pl| {
            pl.line(
                Line::new("Recorded", series(&p.recorded))
                    .color(PV)
                    .width(1.6),
            );
            pl.line(
                Line::new("Predicted", series(&p.predicted))
                    .color(ALT)
                    .width(1.6),
            );
        });
}

fn kpi_table(ui: &mut egui::Ui, cfg: &LoopConfig, v: &VerifyOutput) {
    ui.label(RichText::new("Loop KPIs before and after").strong());
    egui::Grid::new("verify_kpis")
        .striped(true)
        .num_columns(4)
        .show(ui, |ui| {
            ui.label(RichText::new("KPI").weak());
            ui.label(RichText::new("Before").weak());
            ui.label(RichText::new("After").weak());
            ui.label(RichText::new("Change").weak());
            ui.end_row();
            for r in &v.rows {
                ui.label(if r.unit.is_empty() {
                    r.label.clone()
                } else {
                    format!("{} [{}]", r.label, r.unit)
                });
                let cell = |x: Option<f64>| x.map_or("—".into(), num);
                ui.label(RichText::new(cell(r.before)).monospace());
                ui.label(RichText::new(cell(r.after)).monospace());
                match r.improved() {
                    Some(true) => ui.colored_label(GOOD, "better"),
                    Some(false) => ui.colored_label(BAD, "worse"),
                    None => ui.label(RichText::new("no clear change").weak()),
                };
                ui.end_row();
            }
        });
    ui.label(
        RichText::new(format!(
            "A change under 5 % is not called. Loop {}, computed in {}.",
            cfg.id,
            duration(v.elapsed.as_secs_f64())
        ))
        .weak(),
    );
}
