//! Feedforward view of the Tune tab: choose a measured disturbance, design
//! a feedforward from the model on the Tune tab, and see what it would do
//! to the loop on the model. The banner above it is the Tune tab's
//! "Advisory only" banner.

use super::trend::x_fmt;
use super::tune::line;
use super::{ALT, BAD, CV, GOOD, PV, WARN};
use crate::analysis::{FeedforwardResult, describe_model};
use crate::app::{App, DvCandidate};
use crate::plot::{duration, num};
use egui::{Color32, RichText};
use egui_plot::{Legend, Plot};
use lt_report::feedforward::Confidence;

/// What the user asked for this frame.
#[derive(Default)]
struct Actions {
    pick: Option<DvCandidate>,
    design: bool,
}

/// Draws the view.
pub fn show(app: &mut App, ui: &mut egui::Ui, dvs: &[DvCandidate], gated: bool) {
    let has_selection = app.trend.selection().is_some();
    let mut act = Actions::default();
    let result = {
        let Some(st) = app.selected_state() else {
            return;
        };
        let width = (ui.available_width() * 0.42).clamp(340.0, 520.0);
        egui::Panel::left("ff_numbers")
            .resizable(true)
            .default_size(width)
            .show(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    controls(ui, st, dvs, has_selection, &mut act);
                    if let Some(f) = st.ff_fresh() {
                        numbers(ui, f, gated);
                    } else if st.ff.is_some() {
                        ui.colored_label(
                            WARN,
                            "The model or the operating point changed since this design. \
                             Design again.",
                        );
                    }
                });
            });
        st.ff_fresh().cloned()
    };
    egui::CentralPanel::default().show(ui, |ui| match &result {
        Some(f) => plots(ui, f),
        None => {
            ui.label(
                RichText::new(
                    "Choose the disturbance and press Design. The plots show the recorded data \
                     and a simulated step in the disturbance, with and without feedforward.",
                )
                .weak(),
            );
        }
    });
    if let Some(c) = act.pick {
        app.set_dv(&c);
    }
    if act.design {
        app.request_feedforward();
    }
}

fn controls(
    ui: &mut egui::Ui,
    st: &mut crate::app::LoopState,
    dvs: &[DvCandidate],
    has_selection: bool,
    act: &mut Actions,
) {
    ui.label(RichText::new("Measured disturbance").strong());
    let current = st
        .ff_dv
        .as_ref()
        .map_or_else(|| "choose a signal".to_owned(), ToString::to_string);
    egui::ComboBox::from_id_salt("ff_dv")
        .width(260.0)
        .selected_text(current)
        .show_ui(ui, |ui| {
            for c in dvs {
                let on = st.ff_dv.as_ref() == Some(&c.id);
                if ui.selectable_label(on, c.id.to_string()).clicked() && !on {
                    act.pick = Some(c.clone());
                }
            }
        });
    let mut span_changed = false;
    ui.horizontal_wrapped(|ui| {
        ui.label("Span");
        span_changed |= ui
            .add(egui::DragValue::new(&mut st.ff_span[0]).speed(0.1))
            .changed();
        ui.label("to");
        span_changed |= ui
            .add(egui::DragValue::new(&mut st.ff_span[1]).speed(0.1))
            .changed();
        ui.label("Unit");
        span_changed |= ui
            .add(egui::TextEdit::singleline(&mut st.ff_unit).desired_width(60.0))
            .changed();
    });
    if span_changed {
        st.ff = None;
    }
    ui.horizontal_wrapped(|ui| {
        ui.add_enabled(
            has_selection,
            egui::Checkbox::new(&mut st.ff_selection_only, "A–B selection only"),
        );
        let ready = st.ff_dv.is_some() && st.model.is_some() && st.ff_pending.is_none();
        if ui
            .add_enabled(ready, egui::Button::new("Design feedforward"))
            .on_hover_text(
                "Fit the disturbance path from the recorded data and the model on this tab, \
                 then design the feedforward.",
            )
            .clicked()
        {
            act.design = true;
        }
        if st.ff_pending.is_some() {
            ui.spinner();
        }
    });
    if let Some(e) = &st.ff_error {
        ui.colored_label(BAD, e);
    }
    ui.separator();
}

fn confidence_color(c: Confidence) -> Color32 {
    match c {
        Confidence::High => GOOD,
        Confidence::Medium => WARN,
    }
}

fn numbers(ui: &mut egui::Ui, f: &FeedforwardResult, gated: bool) {
    ui.horizontal(|ui| {
        if gated {
            super::badge(ui, "NOT RECOMMENDED", BAD).on_hover_text(
                "A loop-health check that blocks tuning has failed. See the banner above: the \
                 disturbance fit is not reliable on this data.",
            );
        } else {
            super::badge(
                ui,
                &format!("CONFIDENCE {}", f.confidence.label().to_uppercase()),
                confidence_color(f.confidence),
            )
            .on_hover_text(
                "Covers the fit, the design, the loop configuration and the data. It cannot \
                 measure an error in the process model: see the first warning.",
            );
        }
        ui.label(RichText::new(&f.dv_name).strong());
    });
    for w in &f.warnings {
        ui.colored_label(WARN, format!("• {w}"));
    }
    ui.add_space(4.0);
    ui.label(RichText::new("Disturbance model").strong());
    ui.label(describe_model(&f.gd.model));
    ui.label(
        RichText::new(format!(
            "fit error {} % of the data range",
            num(100.0 * f.gd.fit.quality.nrmse)
        ))
        .weak(),
    );
    ui.add_space(4.0);
    ui.label(RichText::new("Feedforward to build").strong());
    egui::Grid::new("ff_design")
        .striped(true)
        .num_columns(2)
        .show(ui, |ui| {
            let d = &f.design;
            let row = |ui: &mut egui::Ui, name: &str, value: String| {
                ui.label(name);
                ui.label(RichText::new(value).strong().monospace());
                ui.end_row();
            };
            row(
                ui,
                "Gain Kff",
                format!("{} {} per {}", num(f.gain_eu), f.cv_unit, f.dv_unit),
            );
            row(
                ui,
                "Gain to start with",
                format!("{} (a fraction of Kff)", num(f.start_gain_eu)),
            );
            row(ui, "Lead", duration(d.lead.get()));
            row(ui, "Lag", duration(d.lag.get()));
            row(
                ui,
                "Dead time",
                if d.delay.get() > 0.0 {
                    duration(d.delay.get())
                } else {
                    "none".into()
                },
            );
        });
    ui.add_space(4.0);
    ui.label(RichText::new("Simulated step in the disturbance").strong());
    egui::Grid::new("ff_whatif")
        .striped(true)
        .num_columns(4)
        .show(ui, |ui| {
            for h in ["", "Peak PV error %", "IAE %·s", "Valve travel %"] {
                ui.label(RichText::new(h).weak());
            }
            ui.end_row();
            for c in &f.what_if.cases {
                ui.label(if c.fraction == 0.0 {
                    "No feedforward".to_owned()
                } else {
                    format!("{:.0} % of Kff", 100.0 * c.fraction)
                });
                ui.label(num(c.peak_deviation.get()));
                ui.label(num(c.iae));
                ui.label(num(c.input_travel.get()));
                ui.end_row();
            }
        });
    ui.add_space(4.0);
    ui.label(RichText::new("What to build").strong());
    for (i, s) in f.steps.iter().enumerate() {
        ui.label(format!("{}. {s}", i + 1));
    }
}

fn plots(ui: &mut egui::Ui, f: &FeedforwardResult) {
    let h = ((ui.available_height() - 60.0) / 3.0).max(90.0);
    let plot = |id: &str| {
        Plot::new(id.to_owned())
            .height(h)
            .legend(
                Legend::default()
                    .position(egui_plot::Corner::RightBottom)
                    .background_alpha(0.6),
            )
            .x_axis_formatter(x_fmt)
            .allow_zoom([true, false])
            .allow_drag([true, false])
            .allow_scroll([true, false])
            .allow_boxed_zoom(false)
            .y_axis_min_width(48.0)
    };
    ui.label(RichText::new("Recorded data: PV the CV does not explain, with the fit (%)").strong());
    let dt = f.dt.get();
    plot("ff_fit").show(ui, |p| {
        p.line(line(
            "PV not explained by the CV",
            PV,
            dt,
            &f.gd.residual,
            false,
        ));
        p.line(line("Disturbance model", ALT, dt, &f.gd.fit.fitted, true));
    });
    let Some(off) = f.what_if.off() else {
        return;
    };
    let dt = off.run.run.dt.get();
    let colors = [ALT, GOOD, PV, WARN];
    ui.label(RichText::new("Simulated step in the disturbance: PV (%)").strong());
    plot("ff_pv").show(ui, |p| {
        for (i, c) in f.what_if.cases.iter().enumerate() {
            let name = if c.fraction == 0.0 {
                "no feedforward".to_owned()
            } else {
                format!("feedforward {:.0} %", 100.0 * c.fraction)
            };
            p.line(line(
                &name,
                colors[i % colors.len()],
                dt,
                &c.run.run.pv,
                c.fraction == 0.0,
            ));
        }
    });
    ui.label(RichText::new("Valve: controller output plus feedforward (%)").strong());
    plot("ff_cv").show(ui, |p| {
        for (i, c) in f.what_if.cases.iter().enumerate() {
            let total: Vec<f64> = c
                .run
                .run
                .cv
                .iter()
                .zip(&c.run.ff)
                .map(|(u, ff)| u + ff)
                .collect();
            let name = if c.fraction == 0.0 {
                "no feedforward".to_owned()
            } else {
                format!("feedforward {:.0} %", 100.0 * c.fraction)
            };
            p.line(line(
                &name,
                if c.fraction == 0.0 {
                    CV
                } else {
                    colors[i % colors.len()]
                },
                dt,
                &total,
                c.fraction == 0.0,
            ));
        }
    });
}
