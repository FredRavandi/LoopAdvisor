//! Report tab (SPEC §16): the engineer's name and notes, which parts the
//! report will contain, and the files written. Writing happens on the I/O
//! worker; the tab only asks for it.

use super::help::{self, Topic};
use super::tune::banner;
use super::{BAD, GOOD, WARN};
use crate::app::App;
use egui::RichText;

/// Draws the tab.
pub fn show(app: &mut App, ui: &mut egui::Ui) {
    banner(ui);
    help::show(ui, Topic::Report);
    let Some(cfg) = app.selected_config().cloned() else {
        ui.label("Open a source and select a loop first.");
        return;
    };
    let health = app.health.loop_health(&cfg.id).is_some();
    let folder = app.settings.effective_data_dir().map(|d| d.join("reports"));
    let analysis_path = app.analysis_path();
    let mut write = false;
    let (mut save, mut load, mut settings_changed) = (false, false, false);
    let has_data = !app.store.is_empty();
    let Some(st) = app.selected_state() else {
        return;
    };
    let mut notes = st.notes.clone();
    let parts = [
        ("Loop and controller", true),
        ("Loop health", health),
        ("Model fit", st.ident.is_some()),
        ("Recommendation", st.tune.is_some()),
        ("Feedforward", st.ff_fresh().is_some()),
        ("Gains applied", st.applied.is_some()),
        (
            "Verification",
            st.verify.as_ref().is_some_and(|v| v.result.is_some()),
        ),
    ];

    egui::ScrollArea::vertical().show(ui, |ui| {
        ui.label(RichText::new(format!("Report for {}", cfg.id)).strong());
        ui.horizontal_wrapped(|ui| {
            ui.label("Engineer");
            let r = ui.add(
                egui::TextEdit::singleline(&mut app.settings.engineer)
                    .hint_text("Windows user name")
                    .desired_width(220.0),
            );
            if r.lost_focus() {
                settings_changed = true;
            }
        });
        ui.label(RichText::new("The report contains").strong());
        for (name, present) in parts {
            if present {
                ui.colored_label(GOOD, format!("Included: {name}"));
            } else {
                ui.label(RichText::new(format!("Left out: {name} (not available yet)")).weak());
            }
        }
        ui.label(
            RichText::new(
                "Parts that are missing are left out and the report says so. Run the Health \
                 checks, identify a model and tune first for a complete report.",
            )
            .weak(),
        );
        ui.add_space(4.0);
        ui.label(RichText::new("Notes").strong());
        ui.add(
            egui::TextEdit::multiline(&mut notes)
                .hint_text("Operator agreement, MOC number, observations…")
                .desired_rows(4)
                .desired_width(f32::INFINITY),
        );
        ui.add_space(4.0);
        ui.checkbox(
            &mut app.report.xlsx,
            "Also write a spreadsheet workbook (.xlsx)",
        );
        ui.horizontal(|ui| {
            let enabled = has_data && folder.is_some() && !app.report.pending;
            if ui
                .add_enabled(enabled, egui::Button::new("Write report"))
                .on_hover_text("HTML report, data as CSV and, if ticked, a workbook")
                .clicked()
            {
                write = true;
            }
            if app.report.pending {
                ui.spinner();
            }
        });
        match &folder {
            Some(f) => {
                ui.label(RichText::new(format!("Folder: {}", f.display())).weak());
            }
            None => {
                ui.colored_label(WARN, "No data folder: set one in Settings.");
            }
        }
        if let Some(e) = &app.report.error {
            ui.colored_label(BAD, e);
        }
        if let Some(out) = &app.report.last {
            ui.separator();
            ui.label(RichText::new("Last report").strong());
            for f in out.files() {
                ui.label(RichText::new(f.display().to_string()).monospace());
            }
            ui.label(
                RichText::new(format!("HTML SHA-256 {}", out.html_sha256))
                    .monospace()
                    .weak(),
            );
        }
        ui.separator();
        ui.label(RichText::new("Analysis file").strong());
        match &analysis_path {
            Some(p) => {
                ui.label(RichText::new(p.display().to_string()).monospace().weak());
                ui.horizontal(|ui| {
                    save = ui
                        .button("Save analysis")
                        .on_hover_text("Windows, models, tuning choices, records and notes")
                        .clicked();
                    load = ui
                        .button("Load analysis")
                        .on_hover_text("Replaces the choices on every loop of this source")
                        .clicked();
                });
            }
            None => {
                ui.label(
                    RichText::new(
                        "This source has no session file. Turn on session spooling in \
                         Settings, or open a recorded session.",
                    )
                    .weak(),
                );
            }
        }
    });

    if let Some(st) = app.selected_state() {
        st.notes = notes;
    }
    if settings_changed {
        app.save_settings();
    }
    if write {
        app.request_report();
    }
    if save {
        app.save_analysis();
    }
    if load {
        app.load_analysis();
    }
}
