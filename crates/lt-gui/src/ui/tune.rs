//! Tune tab: proposed gains in the instruction's own members, robustness,
//! what-if responses against the current controller and the robustness
//! envelope. Every view here carries the advisory disclaimer.

use super::trend::x_fmt;
use super::{ALT, BAD, CV, DISCLAIMER, GOOD, PV, SP, WARN, kind_label};
use crate::analysis::{self, Candidate, TuneResult, describe_gains, describe_model};
use crate::app::{App, ChoiceKind, ModelChoice};
use crate::plot::{duration, num};
use egui::{Color32, RichText};
use egui_plot::{FilledArea, Legend, Line, LineStyle, Plot};
use lt_core::config::LoopConfig;
use lt_core::units::{IntegratingGain, PercentPerPercent, Seconds};
use lt_sim::process::ProcessModel;
use lt_tuning::robust::{MAX_MS, MIN_GM, MIN_PM_DEG, Robustness};
use lt_tuning::rules::Rule;

/// The disclaimer banner.
pub fn banner(ui: &mut egui::Ui) {
    egui::Frame::new()
        .fill(Color32::from_rgba_unmultiplied(230, 160, 30, 40))
        .stroke(egui::Stroke::new(1.0, WARN))
        .corner_radius(4)
        .inner_margin(egui::Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(DISCLAIMER).strong().color(WARN).size(15.0));
        });
}

/// Draws the tab.
pub fn show(app: &mut App, ui: &mut egui::Ui) {
    banner(ui);
    super::help::show(ui, super::help::Topic::Tune);
    let Some(cfg) = app.selected_config().cloned() else {
        ui.label("Open a source and select a loop first.");
        return;
    };
    // The gate needs the diagnostics: run them on the first visit.
    if app.health.last_run.is_none() && !app.store.is_empty() {
        app.request_health();
    }
    health_status(app, ui, &cfg);
    cascade_notice(app, ui, &cfg);
    // Gate: a failed stiction, saturation or data-quality check means the
    // tuning below is not recommended (SPEC §9).
    let gated = app
        .health
        .loop_health(&cfg.id)
        .is_some_and(|h| super::health::gate_banner(ui, h));
    let mut changed = false;
    let dvs = app.dv_candidates(&cfg);
    let Some(st) = app.selected_state() else {
        return;
    };

    // Model.
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("Model").strong());
        match &st.model {
            Some(m) => {
                ui.label(describe_model(&m.model));
                ui.label(RichText::new(format!("({})", m.source)).weak());
            }
            None => {
                ui.label(
                    RichText::new("none: identify one on the Model tab or enter one below").weak(),
                );
            }
        }
    });
    egui::CollapsingHeader::new("Enter or edit the model")
        .default_open(st.model.is_none())
        .show(ui, |ui| {
            if model_editor(ui, &mut st.model) {
                changed = true;
            }
        });
    if st.model.is_none() {
        return;
    }

    // A measured disturbance in the data adds the feedforward view.
    if dvs.is_empty() {
        st.ff_view = false;
    } else {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut st.ff_view, false, "Feedback gains");
            ui.selectable_value(&mut st.ff_view, true, "Feedforward");
        });
        if st.ff_view {
            super::feedforward::show(app, ui, &dvs, gated);
            return;
        }
    }

    // Operating point and choice.
    ui.horizontal_wrapped(|ui| {
        ui.label("Operating point PV");
        changed |= ui
            .add(
                egui::DragValue::new(&mut st.y0)
                    .range(0.0..=100.0)
                    .speed(0.2)
                    .suffix(" %"),
            )
            .changed();
        ui.label("CV");
        changed |= ui
            .add(
                egui::DragValue::new(&mut st.u0)
                    .range(0.0..=100.0)
                    .speed(0.2)
                    .suffix(" %"),
            )
            .changed();
        ui.separator();
        let has_current = cfg.controller.is_some();
        for (k, name, tip) in [
            (ChoiceKind::Slow, "Slow", "Lambda, robust: λ = max(3τ, 3θ)"),
            (
                ChoiceKind::Medium,
                "Medium",
                "Lambda, default: λ = max(τ, 2θ)",
            ),
            (ChoiceKind::Fast, "Fast", "Lambda, fast: λ = max(τ/3, θ)"),
            (ChoiceKind::Rule, "Rule…", "Any rule in the library"),
            (
                ChoiceKind::Current,
                "Current",
                "Evaluate the controller's present gains",
            ),
            (ChoiceKind::Manual, "Manual", "Evaluate gains you type in"),
        ] {
            let enabled = k != ChoiceKind::Current || has_current;
            let r = ui
                .add_enabled(enabled, egui::Button::selectable(st.choice == k, name))
                .on_hover_text(tip);
            if r.clicked() && st.choice != k {
                st.choice = k;
                changed = true;
            }
        }
    });
    let integrating = st.model.as_ref().is_some_and(|m| m.model.is_integrating());
    match st.choice {
        ChoiceKind::Rule => {
            ui.horizontal_wrapped(|ui| {
                ui.label("Rule");
                egui::ComboBox::from_id_salt("rule")
                    .width(220.0)
                    .selected_text(st.rule.info().name)
                    .show_ui(ui, |ui| {
                        for r in Rule::ALL {
                            let info = r.info();
                            if info.integrating != integrating
                                && !matches!(
                                    r,
                                    Rule::ZieglerNicholsUltimatePi
                                        | Rule::ZieglerNicholsUltimatePid
                                        | Rule::TyreusLuybenPi
                                        | Rule::TyreusLuybenPid
                                )
                            {
                                continue;
                            }
                            let mut text = info.name.to_owned();
                            if info.aggressive {
                                text.push_str("  (aggressive)");
                            }
                            if ui.selectable_label(st.rule == r, text).clicked() && st.rule != r {
                                st.rule = r;
                                changed = true;
                            }
                        }
                    });
                if st.rule.info().tunable {
                    let mut auto = st.lambda.is_none();
                    if ui.checkbox(&mut auto, "λ auto").changed() {
                        st.lambda = if auto {
                            None
                        } else {
                            st.tune
                                .as_ref()
                                .and_then(|t| t.lambda)
                                .map(|l| l.get())
                                .or(Some(10.0))
                        };
                        changed = true;
                    }
                    if let Some(l) = st.lambda.as_mut() {
                        let speed = 0.01 * l.abs().max(0.1);
                        ui.label("λ");
                        changed |= ui
                            .add(
                                egui::DragValue::new(l)
                                    .range(0.01..=1.0e6)
                                    .speed(speed)
                                    .suffix(" s"),
                            )
                            .changed();
                    }
                }
            });
        }
        ChoiceKind::Manual => {
            ui.horizontal_wrapped(|ui| {
                ui.label("Kc");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut st.manual[0])
                            .range(0.0..=1000.0)
                            .speed(0.01)
                            .suffix(" %/%"),
                    )
                    .changed();
                ui.label("Ti");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut st.manual[1])
                            .range(0.0..=1.0e6)
                            .speed(0.1)
                            .suffix(" s"),
                    )
                    .on_hover_text("0 = no integral action")
                    .changed();
                ui.label("Td");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut st.manual[2])
                            .range(0.0..=1.0e5)
                            .speed(0.05)
                            .suffix(" s"),
                    )
                    .changed();
                ui.label(RichText::new("ideal (ISA) form, seconds").weak());
            });
        }
        _ => {}
    }
    let need_first = st.tune.is_none() && st.tune_pending.is_none() && st.tune_error.is_none();
    let pending = st.tune_pending.is_some();
    if let Some(e) = &st.tune_error {
        ui.colored_label(BAD, e);
    }
    ui.separator();
    let result = st.tune.clone();
    let recorded_at = st.before.as_ref().map(|b| b.at);
    if changed || need_first {
        app.request_tune();
    }
    let mut record = false;
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(
                result.is_some() && !pending,
                egui::Button::new("Record before change"),
            )
            .on_hover_text(
                "Store the model, this proposal, the controller's current gains and the data so \
                 far. After you apply gains in Studio 5000, the Verify tab compares the real \
                 response with the prediction.",
            )
            .clicked()
        {
            record = true;
        }
        if let Some(t) = recorded_at {
            ui.label(
                RichText::new(format!(
                    "Recorded at {}: see the Verify tab.",
                    crate::plot::hms(t)
                ))
                .weak(),
            );
        }
    });
    if record {
        app.record_before();
    }
    let Some(r) = result else {
        if pending {
            ui.spinner();
        }
        return;
    };
    let width = (ui.available_width() * 0.42).clamp(340.0, 520.0);
    egui::Panel::left("tune_numbers")
        .resizable(true)
        .default_size(width)
        .show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| numbers(ui, &cfg, &r, pending, gated));
        });
    egui::CentralPanel::default().show(ui, |ui| plots(ui, &r));
}

/// Edits a model in place. Returns `true` on change.
fn model_editor(ui: &mut egui::Ui, model: &mut Option<ModelChoice>) -> bool {
    let mut m = model.as_ref().map_or(
        ProcessModel::Fopdt {
            k: PercentPerPercent::new(1.0),
            tau: Seconds::new(30.0),
            theta: Seconds::new(5.0),
        },
        |m| m.model,
    );
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        let names = ["FOPDT", "SOPDT", "IPDT", "IPDT + lag"];
        let idx = match m {
            ProcessModel::Fopdt { .. } => 0,
            ProcessModel::Sopdt { .. } => 1,
            ProcessModel::Ipdt { .. } => 2,
            ProcessModel::IpdtLag { .. } => 3,
        };
        let mut sel = idx;
        egui::ComboBox::from_id_salt("model_kind")
            .selected_text(names[idx])
            .show_ui(ui, |ui| {
                for (i, n) in names.iter().enumerate() {
                    ui.selectable_value(&mut sel, i, *n);
                }
            });
        if sel != idx {
            let theta = m.theta();
            let (k, tau) = match m {
                ProcessModel::Fopdt { k, tau, .. } => (k.get(), tau.get()),
                ProcessModel::Sopdt { k, tau1, .. } => (k.get(), tau1.get()),
                ProcessModel::Ipdt { ki, .. } => (ki.get() * 30.0, 30.0),
                ProcessModel::IpdtLag { ki, tau, .. } => (ki.get() * 30.0, tau.get()),
            };
            m = match sel {
                0 => ProcessModel::Fopdt {
                    k: PercentPerPercent::new(k),
                    tau: Seconds::new(tau),
                    theta,
                },
                1 => ProcessModel::Sopdt {
                    k: PercentPerPercent::new(k),
                    tau1: Seconds::new(tau),
                    tau2: Seconds::new(tau / 4.0),
                    tau_lead: Seconds::new(0.0),
                    theta,
                },
                2 => ProcessModel::Ipdt {
                    ki: IntegratingGain::new(k / tau.max(1e-3)),
                    theta,
                },
                _ => ProcessModel::IpdtLag {
                    ki: IntegratingGain::new(k / tau.max(1e-3)),
                    tau: Seconds::new(tau / 4.0),
                    theta,
                },
            };
            changed = true;
        }
        let mut num_field = |ui: &mut egui::Ui, label: &str, v: f64, unit: &str, lo: f64| -> f64 {
            ui.label(label);
            let mut x = v;
            if ui
                .add(
                    egui::DragValue::new(&mut x)
                        .range(lo..=1.0e6)
                        .speed(0.005 * v.abs().max(0.01))
                        .suffix(unit),
                )
                .changed()
            {
                changed = true;
            }
            x
        };
        m = match m {
            ProcessModel::Fopdt { k, tau, theta } => ProcessModel::Fopdt {
                k: PercentPerPercent::new(num_field(ui, "K", k.get(), " %/%", -1.0e6)),
                tau: Seconds::new(num_field(ui, "τ", tau.get(), " s", 0.001)),
                theta: Seconds::new(num_field(ui, "θ", theta.get(), " s", 0.0)),
            },
            ProcessModel::Sopdt {
                k,
                tau1,
                tau2,
                tau_lead,
                theta,
            } => ProcessModel::Sopdt {
                k: PercentPerPercent::new(num_field(ui, "K", k.get(), " %/%", -1.0e6)),
                tau1: Seconds::new(num_field(ui, "τ1", tau1.get(), " s", 0.001)),
                tau2: Seconds::new(num_field(ui, "τ2", tau2.get(), " s", 0.001)),
                tau_lead,
                theta: Seconds::new(num_field(ui, "θ", theta.get(), " s", 0.0)),
            },
            ProcessModel::Ipdt { ki, theta } => ProcessModel::Ipdt {
                ki: IntegratingGain::new(num_field(ui, "Ki", ki.get(), " %/s per %", -1.0e6)),
                theta: Seconds::new(num_field(ui, "θ", theta.get(), " s", 0.0)),
            },
            ProcessModel::IpdtLag { ki, tau, theta } => ProcessModel::IpdtLag {
                ki: IntegratingGain::new(num_field(ui, "Ki", ki.get(), " %/s per %", -1.0e6)),
                tau: Seconds::new(num_field(ui, "τ", tau.get(), " s", 0.001)),
                theta: Seconds::new(num_field(ui, "θ", theta.get(), " s", 0.0)),
            },
        };
        if model.is_none() && ui.button("Use this model").clicked() {
            changed = true;
        }
    });
    if changed {
        *model = Some(ModelChoice {
            model: m,
            source: "entered by hand".into(),
            window: None,
        });
    }
    changed
}

/// One line on whether the loop-health gate has been evaluated.
fn health_status(app: &App, ui: &mut egui::Ui, cfg: &LoopConfig) {
    let h = &app.health;
    let (text, color) = if h.pending.is_some() && h.result.is_none() {
        ("Loop health: checking…".to_owned(), WARN)
    } else if let Some(e) = &h.error {
        (
            format!("Loop health could not be checked ({e}): the gate has not been evaluated."),
            WARN,
        )
    } else if let Some(r) = &h.result {
        if r.report.loops.iter().any(|l| l.id == cfg.id) {
            (
                format!(
                    "Loop health checked over {} (Health tab).",
                    duration(r.range.1 - r.range.0)
                ),
                GOOD,
            )
        } else {
            (
                "Loop health was not analysed for this loop (Health tab): the gate has not been \
                 evaluated."
                    .to_owned(),
                WARN,
            )
        }
    } else {
        ("Loop health: not checked yet.".to_owned(), WARN)
    };
    ui.label(RichText::new(text).color(color).small());
}

/// A cascade's outer loop should be tuned after its inner loop has a model.
fn cascade_notice(app: &App, ui: &mut egui::Ui, cfg: &LoopConfig) {
    let Some(info) = app.info() else { return };
    for inner in info
        .loops
        .iter()
        .filter(|l| l.cascade_outer() == Some(&cfg.id))
    {
        if app.loops.get(&inner.id).is_none_or(|s| s.model.is_none()) {
            ui.colored_label(
                WARN,
                format!(
                    "{} is the outer loop of the cascade with {}. Tune the inner loop first: it \
                     has no model yet, and the outer loop's process includes the inner loop's \
                     closed-loop response.",
                    cfg.id, inner.id
                ),
            );
        }
    }
}

fn check(ui: &mut egui::Ui, ok: bool, text: String) {
    ui.colored_label(if ok { GOOD } else { BAD }, text);
}

/// A robustness row: label and how to show one value (text, within policy).
type RobustRow = (&'static str, fn(&Robustness) -> (String, bool));

fn numbers(ui: &mut egui::Ui, cfg: &LoopConfig, r: &TuneResult, pending: bool, gated: bool) {
    ui.horizontal(|ui| {
        if r.recommended && gated {
            super::badge(ui, "NOT RECOMMENDED", BAD).on_hover_text(
                "A loop-health check that blocks tuning has failed. See the banner above.",
            );
        } else if r.recommended {
            super::badge(ui, "RECOMMENDED", GOOD).on_hover_text(
                "Meets the robustness policy, the conversion is verified and the loop \
                 configuration is verified.",
            );
        } else {
            super::badge(ui, "NOT RECOMMENDED", BAD).on_hover_text("See the warnings below.");
        }
        if let Some(rule) = r.rule {
            ui.label(RichText::new(rule.info().name).strong());
        }
        if let Some(l) = r.lambda {
            ui.label(format!("λ = {}", duration(l.get())));
        }
        if pending {
            ui.spinner();
        }
    });
    ui.add_space(4.0);

    // Gains to enter.
    ui.label(
        RichText::new(format!(
            "Gains for the {}",
            analysis::instruction_name(cfg.kind)
        ))
        .strong(),
    );
    let current = cfg
        .controller
        .map(|s| analysis::members(cfg.kind, &s.gains));
    egui::Grid::new("gains")
        .striped(true)
        .num_columns(3)
        .show(ui, |ui| {
            ui.label(RichText::new("Member").weak());
            ui.label(RichText::new("Proposed").weak());
            ui.label(RichText::new("Current").weak());
            ui.end_row();
            for (i, m) in r.members.iter().enumerate() {
                ui.label(format!(
                    "{} {}",
                    m.member,
                    if m.unit.is_empty() {
                        String::new()
                    } else {
                        format!("[{}]", m.unit)
                    }
                ));
                ui.label(
                    RichText::new(format!("{:.4}", m.value))
                        .strong()
                        .monospace(),
                );
                let cur = current
                    .as_ref()
                    .and_then(|c| c.get(i))
                    .map_or("—".into(), |c| format!("{:.4}", c.value));
                ui.label(RichText::new(cur).monospace());
                ui.end_row();
            }
            ui.label("Ideal form");
            ui.label(describe_gains(&r.proposed.gains));
            ui.label(
                r.current
                    .as_ref()
                    .map_or("—".into(), |c| describe_gains(&c.gains)),
            );
            ui.end_row();
        });
    if let Some(n) = &r.conversion_note {
        ui.colored_label(WARN, n);
    }
    ui.label(
        RichText::new(format!(
            "{} · {:?} form · update period {}",
            kind_label(cfg.kind),
            cfg.form,
            duration(r.sample.get())
        ))
        .weak(),
    );
    ui.add_space(6.0);

    // Robustness.
    ui.label(RichText::new("Robustness (with the update period)").strong());
    let cur_rb = r.current.as_ref().and_then(|c| c.robustness);
    egui::Grid::new("robust")
        .striped(true)
        .num_columns(3)
        .show(ui, |ui| {
            ui.label("");
            ui.label(RichText::new("Proposed").weak());
            ui.label(RichText::new("Current").weak());
            ui.end_row();
            let rows: [RobustRow; 5] = [
                ("Ms (≤ 2.0)", |r| (num(r.ms), r.ms <= MAX_MS)),
                ("Gain margin (≥ 2.0)", |r| {
                    (
                        r.gm.map_or("∞".into(), num),
                        r.gm.is_none_or(|g| g >= MIN_GM),
                    )
                }),
                ("Phase margin (≥ 30°)", |r| {
                    (
                        r.pm_deg.map_or("∞".into(), |p| format!("{p:.1}°")),
                        r.pm_deg.is_none_or(|p| p >= MIN_PM_DEG),
                    )
                }),
                ("Mt", |r| (num(r.mt), true)),
                ("Bandwidth", |r| {
                    (
                        r.bandwidth
                            .map_or("—".into(), |w| format!("{} rad/s", num(w.get()))),
                        true,
                    )
                }),
            ];
            for (name, f) in rows {
                ui.label(name);
                for rb in [r.proposed.robustness.as_ref(), cur_rb.as_ref()] {
                    match rb {
                        Some(rb) => {
                            let (t, ok) = f(rb);
                            check(ui, ok, t);
                        }
                        None => {
                            ui.label("—");
                        }
                    }
                }
                ui.end_row();
            }
        });
    ui.add_space(6.0);

    // What-if metrics.
    ui.label(RichText::new("What-if").strong());
    metrics(ui, &r.proposed, r.current.as_ref());
    ui.add_space(6.0);

    if !r.warnings.is_empty() {
        ui.label(RichText::new("Warnings").strong());
        for w in &r.warnings {
            ui.colored_label(WARN, format!("• {w}"));
        }
        ui.add_space(6.0);
    }
    egui::CollapsingHeader::new("Why?")
        .default_open(false)
        .show(ui, |ui| {
            ui.label(&r.why);
        });
    ui.label(
        RichText::new(format!(
            "computed in {:.0} ms",
            r.elapsed.as_secs_f64() * 1000.0
        ))
        .weak(),
    );
}

fn metrics(ui: &mut egui::Ui, p: &Candidate, c: Option<&Candidate>) {
    type Row = (&'static str, fn(&lt_tuning::whatif::WhatIf) -> String);
    let rows: [Row; 10] = [
        ("SP rise time", |w| {
            w.sp.step
                .rise_time
                .map_or("—".into(), |s| duration(s.get()))
        }),
        ("SP overshoot", |w| {
            format!("{:.1} %", w.sp.step.overshoot.get())
        }),
        ("SP settling", |w| {
            w.sp.step
                .settling_time
                .map_or("not settled".into(), |s| duration(s.get()))
        }),
        ("SP IAE", |w| format!("{} %·s", num(w.sp.iae))),
        ("SP largest CV move", |w| {
            format!("{:.2} %", w.sp.max_cv_move.get())
        }),
        ("SP CV travel", |w| format!("{:.1} %", w.sp.cv_travel.get())),
        ("Load peak deviation", |w| {
            format!("{:.2} %", w.load.peak_deviation.get())
        }),
        ("Load recovery", |w| {
            w.load
                .recovery_time
                .map_or("not recovered".into(), |s| duration(s.get()))
        }),
        ("Load IAE", |w| format!("{} %·s", num(w.load.iae))),
        ("Load CV travel", |w| {
            format!("{:.1} %", w.load.cv_travel.get())
        }),
    ];
    egui::Grid::new("metrics")
        .striped(true)
        .num_columns(3)
        .show(ui, |ui| {
            ui.label("");
            ui.label(RichText::new("Proposed").weak());
            ui.label(RichText::new("Current").weak());
            ui.end_row();
            for (name, f) in rows {
                ui.label(name);
                ui.label(p.whatif.as_ref().map_or("—".into(), f));
                ui.label(c.and_then(|c| c.whatif.as_ref()).map_or("—".into(), f));
                ui.end_row();
            }
        });
}

pub(super) fn line(name: &str, color: Color32, dt: f64, v: &[f64], dashed: bool) -> Line<'static> {
    let pts: Vec<[f64; 2]> = v
        .iter()
        .enumerate()
        .map(|(i, y)| [i as f64 * dt, *y])
        .collect();
    let l = Line::new(name.to_owned(), pts).color(color).width(1.5);
    if dashed {
        l.style(LineStyle::dashed_dense())
    } else {
        l
    }
}

fn plots(ui: &mut egui::Ui, r: &TuneResult) {
    let Some(w) = r.proposed.whatif.as_ref() else {
        ui.label("No what-if simulation.");
        return;
    };
    let cur = r.current.as_ref().and_then(|c| c.whatif.as_ref());
    let dt = w.sp_run.dt.get();
    let h = ((ui.available_height() - 60.0) / 4.0).max(90.0);
    let plot = |id: &str, height: f32| {
        Plot::new(id.to_owned())
            .height(height)
            .legend(
                Legend::default()
                    .position(egui_plot::Corner::RightBottom)
                    .background_alpha(0.6),
            )
            .x_axis_formatter(x_fmt)
            .link_axis(egui::Id::unique("tune_x"), [true, false])
            .allow_zoom([true, false])
            .allow_drag([true, false])
            .allow_scroll([true, false])
            .allow_boxed_zoom(false)
            .y_axis_min_width(48.0)
    };
    ui.label(RichText::new("Setpoint step: PV % (band: model errors)").strong());
    plot("wi_sp_pv", h).show(ui, |p| {
        if let Some(env) = &r.envelope {
            let xs: Vec<f64> = (0..env.pv_min.len()).map(|i| i as f64 * dt).collect();
            p.add(
                FilledArea::new("envelope", &xs, &env.pv_min, &env.pv_max)
                    .fill_color(Color32::from_rgba_unmultiplied(70, 150, 255, 40)),
            );
        }
        p.line(line("SP", SP, dt, &w.sp_run.sp, true));
        if let Some(c) = cur {
            p.line(line("PV current", ALT, dt, &c.sp_run.pv, true));
        }
        p.line(line("PV proposed", PV, dt, &w.sp_run.pv, false));
    });
    plot("wi_sp_cv", h * 0.8).show(ui, |p| {
        if let Some(c) = cur {
            p.line(line("CV current", ALT, dt, &c.sp_run.cv, true));
        }
        p.line(line("CV proposed", CV, dt, &w.sp_run.cv, false));
    });
    ui.label(RichText::new("Input load step: PV %").strong());
    plot("wi_ld_pv", h).show(ui, |p| {
        p.line(line("SP", SP, dt, &w.load_run.sp, true));
        if let Some(c) = cur {
            p.line(line("PV current", ALT, dt, &c.load_run.pv, true));
        }
        p.line(line("PV proposed", PV, dt, &w.load_run.pv, false));
    });
    plot("wi_ld_cv", h * 0.8).show(ui, |p| {
        if let Some(c) = cur {
            p.line(line("CV current", ALT, dt, &c.load_run.cv, true));
        }
        p.line(line("CV proposed", CV, dt, &w.load_run.cv, false));
    });
}
