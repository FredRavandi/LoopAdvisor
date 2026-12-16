//! Dialogs: open a source, import a simple CSV, settings, about. The
//! Connect dialog is in `connect.rs`.

use super::{BAD, DISCLAIMER, GOOD, READ_ONLY, WARN, badge};
use crate::app::{App, ImportForm};
use crate::files::{self, Pick};
use crate::settings::{MAX_BUFFER_HOURS, Settings, Units};
use crate::worker::SourceSpec;
use egui::RichText;
use lt_comms::SimScenario;
use lt_core::config::{
    ControlAction, ControllerSnapshot, EquationForm, InstructionGains, LoopConfig, LoopId,
    LoopKind, Provenance,
};
use lt_core::span::EuSpan;
use lt_core::units::{Eu, Minutes, PerMinute, PerSecond, PercentPerPercent, Seconds};
use std::path::PathBuf;
use std::sync::OnceLock;

/// Shows whichever dialogs are open.
pub fn show(app: &mut App, ctx: &egui::Context) {
    if app.dialogs.source {
        source(app, ctx);
    }
    if app.dialogs.import.is_some() {
        import(app, ctx);
    }
    if app.dialogs.settings.is_some() {
        settings(app, ctx);
    }
    if app.dialogs.about {
        about(app, ctx);
    }
    if app.dialogs.connect.is_some() {
        super::connect::show(app, ctx);
    }
}

struct ScenarioRow {
    name: &'static str,
    title: String,
    description: String,
    loops: usize,
    dt: f64,
}

/// The built-in scenarios, parsed once (no file I/O: they are compiled in).
fn scenarios() -> &'static [ScenarioRow] {
    static ROWS: OnceLock<Vec<ScenarioRow>> = OnceLock::new();
    ROWS.get_or_init(|| {
        SimScenario::built_in_names()
            .into_iter()
            .filter_map(|n| {
                let s = SimScenario::by_name(n).ok()?;
                Some(ScenarioRow {
                    name: n,
                    title: s.title.clone(),
                    description: s.description.clone(),
                    loops: s.loops.len(),
                    dt: s.dt.get(),
                })
            })
            .collect()
    })
}

fn source(app: &mut App, ctx: &egui::Context) {
    let mut open = true;
    let mut action: Option<SourceSpec> = None;
    let mut pick: Option<Pick> = None;
    let mut path_to_open: Option<PathBuf> = None;
    let mut connect = false;
    egui::Window::new("Open a source")
        .open(&mut open)
        .collapsible(false)
        .default_width(620.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Live controller").strong());
                if ui.button("Connect to a controller…").clicked() {
                    connect = true;
                }
            });
            ui.separator();
            ui.label(RichText::new("Simulation scenarios").strong());
            egui::Grid::new("scenarios")
                .striped(true)
                .num_columns(4)
                .show(ui, |ui| {
                    for s in scenarios() {
                        if ui.button("Open").clicked() {
                            action = Some(SourceSpec::Scenario(s.name.into()));
                        }
                        ui.label(RichText::new(&s.title).strong())
                            .on_hover_text(&s.description);
                        ui.label(format!(
                            "{} loop{}",
                            s.loops,
                            if s.loops == 1 { "" } else { "s" }
                        ));
                        ui.label(
                            RichText::new(format!("every {}", crate::plot::duration(s.dt))).weak(),
                        );
                        ui.end_row();
                    }
                });
            ui.separator();
            ui.label(RichText::new("Files").strong());
            if files::HAS_DIALOG {
                ui.horizontal(|ui| {
                    if ui.button("Session CSV…").clicked() {
                        pick = Some(Pick::Session);
                    }
                    if ui.button("Import CSV (time, pv, sp, cv)…").clicked() {
                        pick = Some(Pick::Simple);
                    }
                    if ui.button("Scenario file…").clicked() {
                        pick = Some(Pick::Scenario);
                    }
                });
            }
            ui.horizontal(|ui| {
                let r = ui.add(
                    egui::TextEdit::singleline(&mut app.dialogs.path)
                        .hint_text("Path to a .csv or .toml file")
                        .desired_width(440.0),
                );
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if (ui.button("Open path").clicked() || enter)
                    && !app.dialogs.path.trim().is_empty()
                {
                    path_to_open = Some(PathBuf::from(app.dialogs.path.trim().trim_matches('"')));
                }
            });
            ui.label(RichText::new("You can also drop a file on the window.").weak());
            if !app.settings.recent.is_empty() {
                ui.separator();
                ui.label(RichText::new("Recent").strong());
                for p in app.settings.recent.clone() {
                    if ui.link(p.display().to_string()).clicked() {
                        path_to_open = Some(p);
                    }
                }
            }
        });
    if !open {
        app.dialogs.source = false;
    }
    if connect {
        app.dialogs.source = false;
        app.dialogs.connect = Some(super::ConnectForm::new(
            app.settings.recent_controllers.first(),
        ));
    }
    if let Some(s) = action {
        app.open(s);
    }
    if let Some(p) = pick {
        app.pick(p);
    }
    if let Some(p) = path_to_open {
        app.open_path(p);
    }
}

/// Builds the configuration from the import form.
pub fn import_config(f: &ImportForm) -> Result<LoopConfig, String> {
    let id = f.loop_id.trim();
    if id.is_empty() {
        return Err("give the loop a name".into());
    }
    let pv_span = EuSpan::new(Eu::new(f.pv_lo), Eu::new(f.pv_hi))
        .map_err(|_| "PV span: the high end must be above the low end".to_owned())?;
    let cv_span = EuSpan::new(Eu::new(f.cv_lo), Eu::new(f.cv_hi))
        .map_err(|_| "CV span: the high end must be above the low end".to_owned())?;
    if !(f.period.is_finite() && f.period >= 0.01) {
        return Err("the update period must be at least 0.01 s".into());
    }
    if f.gains.iter().any(|g| !g.is_finite() || *g < 0.0) {
        return Err("gains must be ≥ 0".into());
    }
    let [a, b, c] = f.gains;
    let gains = match (f.has_gains, f.kind, f.form) {
        (false, ..) => None,
        (true, LoopKind::Pid, EquationForm::Independent) => {
            Some(InstructionGains::PidIndependent {
                kp: PercentPerPercent::new(a),
                ki: PerSecond::new(b),
                kd: Seconds::new(c),
            })
        }
        (true, LoopKind::Pid, EquationForm::Dependent) => Some(InstructionGains::PidDependent {
            kc: PercentPerPercent::new(a),
            ti: Minutes::new(b),
            td: Minutes::new(c),
        }),
        (true, LoopKind::Pide | LoopKind::Ppid, EquationForm::Independent) => {
            Some(InstructionGains::VelocityIndependent {
                p_gain: PercentPerPercent::new(a),
                i_gain: PerMinute::new(b),
                d_gain: Minutes::new(c),
            })
        }
        (true, LoopKind::Pide | LoopKind::Ppid, EquationForm::Dependent) => {
            Some(InstructionGains::VelocityDependent {
                kc: PercentPerPercent::new(a),
                ti: Minutes::new(b),
                td: Minutes::new(c),
            })
        }
        (true, ..) => None,
    };
    Ok(LoopConfig {
        id: LoopId(id.to_owned()),
        kind: f.kind,
        pv_span,
        cv_span,
        form: f.form,
        action: f.action,
        update_period: Seconds::new(f.period),
        pv_unit: (!f.pv_unit.trim().is_empty()).then(|| f.pv_unit.trim().to_owned()),
        cv_unit: Some("%".into()),
        provenance: Provenance {
            verified: false,
            source: "entered by the user at CSV import".into(),
        },
        controller: gains.map(ControllerSnapshot::new),
        links: Vec::new(),
        task_period: None,
    })
}

fn gain_labels(kind: LoopKind, form: EquationForm) -> Option<[&'static str; 3]> {
    Some(match (kind, form) {
        (LoopKind::Pid, EquationForm::Independent) => [".KP", ".KI [1/s]", ".KD [s]"],
        (LoopKind::Pid, EquationForm::Dependent) => {
            [".KP (Kc)", ".KI (Ti) [min]", ".KD (Td) [min]"]
        }
        (LoopKind::Pide, EquationForm::Independent) => ["PGain", "IGain [1/min]", "DGain [min]"],
        (LoopKind::Pide, EquationForm::Dependent) => {
            ["PGain (Kc)", "IGain (Ti) [min]", "DGain (Td) [min]"]
        }
        (LoopKind::Ppid, EquationForm::Independent) => {
            ["Cfg_PGain", "Cfg_IGain [1/min]", "Cfg_DGain [min]"]
        }
        (LoopKind::Ppid, EquationForm::Dependent) => [
            "Cfg_PGain (Kc)",
            "Cfg_IGain (Ti) [min]",
            "Cfg_DGain (Td) [min]",
        ],
        _ => return None,
    })
}

fn import(app: &mut App, ctx: &egui::Context) {
    let Some(mut f) = app.dialogs.import.clone() else {
        return;
    };
    let mut open = true;
    let mut submit = false;
    egui::Window::new("Import CSV")
        .open(&mut open)
        .collapsible(false)
        .default_width(520.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.label(RichText::new(f.path.display().to_string()).weak());
            ui.label(format!("Columns: {}", f.header.join(", ")));
            let have = |n: &str| f.header.iter().any(|h| h.eq_ignore_ascii_case(n));
            let missing: Vec<&str> = ["time", "pv", "sp", "cv"]
                .into_iter()
                .filter(|n| !have(n))
                .collect();
            if !missing.is_empty() {
                ui.colored_label(BAD, format!("Missing columns: {}", missing.join(", ")));
            }
            ui.colored_label(
                WARN,
                "Historian exports are often compressed or interpolated, which distorts \
                 identification. Prefer raw data at the controller's update rate.",
            );
            ui.separator();
            egui::Grid::new("import").num_columns(2).show(ui, |ui| {
                ui.label("Loop name");
                ui.text_edit_singleline(&mut f.loop_id);
                ui.end_row();
                ui.label("Instruction");
                egui::ComboBox::from_id_salt("imp_kind")
                    .selected_text(super::kind_label(f.kind))
                    .show_ui(ui, |ui| {
                        for k in [
                            LoopKind::Ppid,
                            LoopKind::Pide,
                            LoopKind::Pid,
                            LoopKind::Custom,
                        ] {
                            ui.selectable_value(&mut f.kind, k, super::kind_label(k));
                        }
                    });
                ui.end_row();
                ui.label("Gain form");
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut f.form, EquationForm::Dependent, "Dependent");
                    ui.selectable_value(&mut f.form, EquationForm::Independent, "Independent");
                });
                ui.end_row();
                ui.label("Action");
                ui.horizontal(|ui| {
                    ui.selectable_value(
                        &mut f.action,
                        ControlAction::Reverse,
                        "Reverse (E = SP − PV)",
                    );
                    ui.selectable_value(
                        &mut f.action,
                        ControlAction::Direct,
                        "Direct (E = PV − SP)",
                    );
                });
                ui.end_row();
                ui.label("PV span");
                ui.horizontal(|ui| {
                    ui.add(egui::DragValue::new(&mut f.pv_lo).speed(0.1));
                    ui.label("to");
                    ui.add(egui::DragValue::new(&mut f.pv_hi).speed(0.1));
                    ui.add(
                        egui::TextEdit::singleline(&mut f.pv_unit)
                            .hint_text("unit")
                            .desired_width(60.0),
                    );
                });
                ui.end_row();
                ui.label("CV span");
                ui.horizontal(|ui| {
                    ui.add(egui::DragValue::new(&mut f.cv_lo).speed(0.1));
                    ui.label("to");
                    ui.add(egui::DragValue::new(&mut f.cv_hi).speed(0.1));
                });
                ui.end_row();
                ui.label("Update period");
                ui.add(
                    egui::DragValue::new(&mut f.period)
                        .range(0.01..=3600.0)
                        .speed(0.01)
                        .suffix(" s"),
                );
                ui.end_row();
                if let Some(labels) = gain_labels(f.kind, f.form) {
                    ui.label("Current gains");
                    ui.checkbox(
                        &mut f.has_gains,
                        "known (needed for closed-loop identification)",
                    );
                    ui.end_row();
                    if f.has_gains {
                        for (i, l) in labels.iter().enumerate() {
                            ui.label(*l);
                            ui.add(
                                egui::DragValue::new(&mut f.gains[i])
                                    .range(0.0..=1.0e6)
                                    .speed(0.01),
                            );
                            ui.end_row();
                        }
                    }
                }
            });
            ui.label(
                RichText::new(
                    "Values entered here are not verified against the controller, so tuning \
                     results will not be marked recommended.",
                )
                .weak(),
            );
            match import_config(&f) {
                Ok(_) => {
                    if ui
                        .add_enabled(missing.is_empty(), egui::Button::new("Import"))
                        .clicked()
                    {
                        submit = true;
                    }
                }
                Err(e) => {
                    ui.colored_label(BAD, e);
                }
            }
        });
    if submit && let Ok(cfg) = import_config(&f) {
        app.dialogs.import = None;
        app.open(SourceSpec::Simple {
            path: f.path.clone(),
            config: Box::new(cfg),
        });
        return;
    }
    app.dialogs.import = if open { Some(f) } else { None };
}

fn settings(app: &mut App, ctx: &egui::Context) {
    let Some(mut s) = app.dialogs.settings.clone() else {
        return;
    };
    let mut open = true;
    let mut save = false;
    let mut pick_dir = false;
    egui::Window::new("Settings")
        .open(&mut open)
        .collapsible(false)
        .default_width(460.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            egui::Grid::new("settings").num_columns(2).show(ui, |ui| {
                ui.label("Theme");
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut s.dark, true, "Dark");
                    ui.selectable_value(&mut s.dark, false, "Light");
                });
                ui.end_row();
                ui.label("PV and SP shown in");
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut s.units, Units::Eu, "Engineering units");
                    ui.selectable_value(&mut s.units, Units::Percent, "% of span");
                });
                ui.end_row();
                ui.label("Trend buffer");
                ui.add(
                    egui::DragValue::new(&mut s.buffer_hours)
                        .range(0.1..=MAX_BUFFER_HOURS)
                        .speed(0.1)
                        .suffix(" h"),
                )
                .on_hover_text("Applies to the next source you open.");
                ui.end_row();
                ui.label("Default trend window");
                ui.add(
                    egui::DragValue::new(&mut s.trend_window_s)
                        .range(5.0..=86_400.0)
                        .speed(1.0)
                        .suffix(" s"),
                );
                ui.end_row();
                ui.label("Spool simulations");
                ui.checkbox(
                    &mut s.spool,
                    "write every simulated sample to a session CSV",
                );
                ui.end_row();
                ui.label("Data folder");
                ui.horizontal(|ui| {
                    let mut text = s
                        .data_dir
                        .as_ref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default();
                    let hint = crate::settings::default_data_dir()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default();
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut text)
                                .hint_text(hint)
                                .desired_width(280.0),
                        )
                        .changed()
                    {
                        s.data_dir = (!text.trim().is_empty()).then(|| PathBuf::from(text.trim()));
                    }
                    if files::HAS_DIALOG && ui.button("…").clicked() {
                        pick_dir = true;
                    }
                });
                ui.end_row();
                ui.label("Settling band");
                ui.add(
                    egui::DragValue::new(&mut s.settle_band_pct)
                        .range(0.1..=20.0)
                        .speed(0.1)
                        .suffix(" %"),
                );
                ui.end_row();
                ui.label("Envelope model errors");
                ui.horizontal(|ui| {
                    ui.label("K ±");
                    ui.add(
                        egui::DragValue::new(&mut s.envelope.gain_pct)
                            .range(0.0..=90.0)
                            .suffix(" %"),
                    );
                    ui.label("τ ±");
                    ui.add(
                        egui::DragValue::new(&mut s.envelope.tau_pct)
                            .range(0.0..=90.0)
                            .suffix(" %"),
                    );
                    ui.label("θ ±");
                    ui.add(
                        egui::DragValue::new(&mut s.envelope.theta_pct)
                            .range(0.0..=90.0)
                            .suffix(" %"),
                    );
                });
                ui.end_row();
            });
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("Save").clicked() {
                    save = true;
                }
                if ui.button("Defaults").clicked() {
                    let recent = s.recent.clone();
                    s = Settings {
                        recent,
                        ..Settings::default()
                    };
                }
            });
        });
    if pick_dir {
        app.pick(Pick::DataDir);
    }
    if save {
        app.settings = s.sanitised();
        app.save_settings();
        app.dialogs.settings = None;
        app.note("Settings saved.", false);
        return;
    }
    app.dialogs.settings = if open { Some(s) } else { None };
}

const LICENCES: [(&str, &str); 6] = [
    (
        lt_comms::cip::COMMS_LIBRARY,
        lt_comms::cip::COMMS_LIBRARY_LICENCE,
    ),
    (
        "Ubuntu font (Ubuntu Font Licence 1.0)",
        include_str!("../../licenses/UFL.txt"),
    ),
    (
        "Noto Emoji (SIL Open Font Licence 1.1)",
        include_str!("../../licenses/OFL.txt"),
    ),
    (
        "Hack font (MIT and Bitstream Vera)",
        include_str!("../../licenses/Hack-Regular.txt"),
    ),
    (
        "emoji-icon-font (MIT)",
        include_str!("../../licenses/emoji-icon-font-mit-license.txt"),
    ),
    ("egui icons", include_str!("../../licenses/egui-icons.txt")),
];

fn about(app: &mut App, ctx: &egui::Context) {
    let mut open = true;
    egui::Window::new("About LoopAdvisor")
        .open(&mut open)
        .collapsible(false)
        .default_width(560.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("LoopAdvisor {}", env!("CARGO_PKG_VERSION")))
                        .strong()
                        .size(16.0),
                );
                badge(ui, READ_ONLY, GOOD);
            });
            ui.label(
                "A read-only PID loop tuning advisor for Rockwell Logix controllers. It reads \
                 data, identifies process models and proposes tuning. It never writes to a \
                 controller; the engineer decides and applies every change in Studio 5000.",
            );
            ui.colored_label(WARN, DISCLAIMER);
            ui.label(
                RichText::new(
                    "Live controllers are read through a CIP library and an in-process allowlist \
                     proxy on 127.0.0.1 that forwards read requests only. No other network \
                     listeners, no telemetry, no automatic updates.",
                )
                .weak(),
            );
            ui.separator();
            ui.label(RichText::new("Third-party licences").strong());
            ui.label(
                "LoopAdvisor is built with Rust crates under MIT, Apache-2.0, BSD, zlib and ISC \
                 licences (see THIRD_PARTY.md), links the CIP library below under MPL-2.0, and \
                 embeds the fonts below.",
            );
            egui::ScrollArea::vertical()
                .max_height(300.0)
                .show(ui, |ui| {
                    for (name, text) in LICENCES {
                        egui::CollapsingHeader::new(name).show(ui, |ui| {
                            ui.label(RichText::new(text).monospace().size(11.0));
                        });
                    }
                });
        });
    if !open {
        app.dialogs.about = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_form_builds_a_configuration() {
        let mut f = ImportForm::new(PathBuf::from("x/TIC5.csv"), vec!["time".into()]);
        assert_eq!(f.loop_id, "TIC5");
        f.has_gains = true;
        f.gains = [1.2, 4.0, 0.0];
        let c = import_config(&f).unwrap();
        assert!(!c.provenance.verified);
        assert!(matches!(
            c.controller.unwrap().gains,
            InstructionGains::VelocityDependent { .. }
        ));
        f.pv_hi = -1.0;
        assert!(import_config(&f).is_err());
        f.pv_hi = 100.0;
        f.kind = LoopKind::Custom;
        assert!(import_config(&f).unwrap().controller.is_none());
        assert!(scenarios().len() >= 8);
    }
}
