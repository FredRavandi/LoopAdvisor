//! Model tab: identify a process model from a window of data, compare the
//! fitted structures and choose one for tuning.

use super::trend::{PaneSpec, Series, pane};
use super::{ALT, BAD, CV, GOOD, PV, WARN};
use crate::analysis::{self, KINDS, Method, Structure, ident_warning, kind_name};
use crate::app::{App, Tab};
use crate::plot::{duration, hms, num};
use egui::RichText;
use lt_core::span::gain_to_eu;
use lt_core::units::PercentPerPercent;
use lt_ident::fit::{GainInterval, ModelFit};
use lt_sim::process::ProcessModel;

/// Draws the tab.
pub fn show(app: &mut App, ui: &mut egui::Ui) {
    super::help::show(ui, super::help::Topic::Model);
    let Some(cfg) = app.selected_config().cloned() else {
        ui.label("Open a source and select a loop first.");
        return;
    };
    let sel = app.trend.selection();
    let visible = app.trend.visible;
    let mut run = false;
    let mut use_fit = None;
    let Some(st) = app.selected_state() else {
        return;
    };

    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("Window").strong());
        match st.window {
            Some((a, b)) => {
                ui.label(format!("{} – {} ({})", hms(a), hms(b), duration(b - a)));
            }
            None => {
                ui.label(RichText::new("none: set cursors A and B on the Trend tab").weak());
            }
        }
        if ui
            .add_enabled(sel.is_some(), egui::Button::new("Use A–B"))
            .clicked()
        {
            st.window = sel;
        }
        if ui
            .add_enabled(visible.is_some(), egui::Button::new("Use visible"))
            .clicked()
        {
            st.window = visible;
        }
        ui.separator();
        ui.label("Method");
        egui::ComboBox::from_id_salt("method")
            .selected_text(match st.method {
                Method::Auto => "Auto",
                Method::OpenLoop => "Open loop",
                Method::ClosedLoop => "Closed loop",
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut st.method, Method::Auto, "Auto")
                    .on_hover_text("Closed loop if the loop was in automatic with known gains");
                ui.selectable_value(&mut st.method, Method::OpenLoop, "Open loop")
                    .on_hover_text("Fit PV to CV (bump test in manual)");
                ui.selectable_value(&mut st.method, Method::ClosedLoop, "Closed loop")
                    .on_hover_text("Fit PV and CV to the SP with the controller emulated");
            });
        ui.label("Model");
        egui::ComboBox::from_id_salt("structure")
            .selected_text(match st.structure {
                Structure::Auto => "Auto (BIC)",
                Structure::Kind(k) => kind_name(k),
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut st.structure, Structure::Auto, "Auto (BIC)");
                for k in KINDS {
                    ui.selectable_value(&mut st.structure, Structure::Kind(k), kind_name(k));
                }
            });
        let busy = st.ident_pending.is_some();
        if ui
            .add_enabled(
                st.window.is_some(),
                egui::Button::new(if busy { "Restart" } else { "Identify" }),
            )
            .clicked()
        {
            run = true;
        }
        if let Some((_, t)) = st.ident_pending {
            ui.spinner();
            ui.label(format!("fitting… {:.0} s", t.elapsed().as_secs_f64()));
        }
    });
    if let Some(e) = &st.ident_error {
        ui.colored_label(BAD, e);
    }
    ui.separator();

    match st.ident.as_deref() {
        None => {
            ui.label(
                "Select a window with a clear SP step (closed loop) or CV bump (manual), then \
                 press Identify.",
            );
        }
        Some(r) => {
            for n in &r.notes {
                ui.label(RichText::new(n).weak());
            }
            ui.label(
                RichText::new(format!(
                    "{} samples at {} · {} · {:.1} s",
                    r.pv.len(),
                    duration(r.dt.get()),
                    if r.closed_loop {
                        "closed loop"
                    } else {
                        "open loop"
                    },
                    r.elapsed.as_secs_f64()
                ))
                .weak(),
            );
            egui::Grid::new("fits")
                .striped(true)
                .num_columns(7)
                .show(ui, |ui| {
                    for h in ["", "Model", "Parameters", "NRMSE", "R²", "BIC", "Checks"] {
                        ui.label(RichText::new(h).strong());
                    }
                    ui.end_row();
                    for (i, f) in r.fits.iter().enumerate() {
                        let best = i == r.best;
                        if ui.radio(st.fit == i, "").clicked() {
                            st.fit = i;
                        }
                        if best {
                            ui.label(
                                RichText::new(format!("{} (best)", kind_name(f.kind))).strong(),
                            )
                            .on_hover_text("Selected by BIC");
                        } else {
                            ui.label(kind_name(f.kind));
                        }
                        ui.label(analysis::describe_model(&f.model));
                        ui.label(format!("{:.3}", f.quality.nrmse));
                        ui.label(format!("{:.3}", f.quality.r2));
                        ui.label(format!("{:.1}", f.quality.bic));
                        if f.warnings.is_empty() {
                            ui.colored_label(GOOD, "ok");
                        } else {
                            let text: Vec<&str> =
                                f.warnings.iter().map(|w| ident_warning(*w)).collect();
                            ui.colored_label(
                                if f.recommendable() { WARN } else { BAD },
                                format!(
                                    "{} warning{}",
                                    f.warnings.len(),
                                    if f.warnings.len() == 1 { "" } else { "s" }
                                ),
                            )
                            .on_hover_text(text.join("\n"));
                        }
                        ui.end_row();
                    }
                });
            if let Some(f) = r.fits.get(st.fit) {
                details(ui, f, &cfg);
                ui.horizontal(|ui| {
                    let ok = f.recommendable();
                    let b = ui.add(egui::Button::new(RichText::new("Use for tuning").strong()));
                    if !ok {
                        ui.colored_label(
                            BAD,
                            "Not recommended for tuning (poor fit or insufficient excitation).",
                        );
                    }
                    if b.clicked() {
                        use_fit = Some(st.fit);
                    }
                });
                fit_plot(ui, r, f);
            }
        }
    }
    if run {
        app.identify();
    }
    if let Some(i) = use_fit {
        app.use_fit(&cfg.id, i);
        app.tab = Tab::Tune;
    }
}

fn details(ui: &mut egui::Ui, f: &ModelFit, cfg: &lt_core::config::LoopConfig) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(analysis::describe_model(&f.model)).strong());
        if let Some(iv) = &f.intervals {
            let gain = match iv.gain {
                GainInterval::Gain(g) => format!("K {}…{}", num(g.lo.get()), num(g.hi.get())),
                GainInterval::Integrating(g) => {
                    format!("Ki {}…{}", num(g.lo.get()), num(g.hi.get()))
                }
            };
            let mut t = format!(
                "95 % CI: {gain}, θ {}…{}",
                duration(iv.theta.lo.get()),
                duration(iv.theta.hi.get())
            );
            if let Some(tau) = iv.tau {
                t.push_str(&format!(
                    ", τ {}…{}",
                    duration(tau.lo.get()),
                    duration(tau.hi.get())
                ));
            }
            if let Some(tau) = iv.tau2 {
                t.push_str(&format!(
                    ", τ2 {}…{}",
                    duration(tau.lo.get()),
                    duration(tau.hi.get())
                ));
            }
            ui.label(RichText::new(t).weak());
        }
    });
    if let ProcessModel::Fopdt { k, .. } | ProcessModel::Sopdt { k, .. } = f.model {
        let eu = gain_to_eu(PercentPerPercent::new(k.get()), cfg.pv_span, cfg.cv_span);
        ui.label(
            RichText::new(format!(
                "Gain in engineering units: {} {} per {}",
                num(eu.get()),
                cfg.pv_unit.clone().unwrap_or_else(|| "PV unit".into()),
                cfg.cv_unit.clone().unwrap_or_else(|| "CV unit".into())
            ))
            .weak(),
        );
    }
    for w in &f.warnings {
        ui.colored_label(WARN, ident_warning(*w));
    }
}

fn fit_plot(ui: &mut egui::Ui, r: &analysis::ModelResult, f: &ModelFit) {
    let dt = r.dt.get();
    let t = |i: usize| r.t0 + i as f64 * dt;
    let pts =
        |v: &[f64]| -> Vec<[f64; 2]> { v.iter().enumerate().map(|(i, y)| [t(i), *y]).collect() };
    let h = (ui.available_height() - 20.0).max(200.0);
    // Ids include the result so each new fit starts fitted to its data.
    let (pv_id, cv_id, link) = (
        format!("model_pv_{}", r.id),
        format!("model_cv_{}", r.id),
        format!("model_x_{}", r.id),
    );
    let spec = |id, height, x_axis| PaneSpec {
        id,
        height,
        force_x: None,
        cursors: (None, None),
        mode_axis: false,
        x_axis,
        link: Some(&link),
        interactive: true,
        auto_x: true,
        legend: true,
        markers: Vec::new(),
    };
    pane(
        ui,
        &spec(&pv_id, h * 0.62, false),
        vec![
            Series {
                name: "PV measured %".into(),
                color: PV,
                points: pts(&r.pv),
                dashed: false,
            },
            Series {
                name: format!("PV {} %", kind_name(f.kind)),
                color: ALT,
                points: pts(&f.fitted),
                dashed: true,
            },
        ],
    );
    pane(
        ui,
        &spec(&cv_id, h * 0.38 - 8.0, true),
        vec![Series {
            name: "CV %".into(),
            color: CV,
            points: pts(&r.cv),
            dashed: false,
        }],
    );
}
