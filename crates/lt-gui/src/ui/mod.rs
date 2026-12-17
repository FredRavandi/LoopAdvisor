//! Drawing. Every function here only reads and changes [`App`] state and
//! sends non-blocking commands; nothing waits on a thread or the disk.

mod connect;
mod dialogs;
mod feedforward;
mod health;
mod help;
mod model;
mod report;
mod test;
mod trend;
mod tune;
mod verify;

use crate::app::{App, Tab};
use crate::plot::{duration, num};
use crate::worker::{SourceKind, Speed, WorkerCmd};
use egui::{Color32, RichText};
use lt_core::config::{ConnectionStatus, LoopKind, LoopMode, SignalKind};
use lt_core::units::Seconds;

pub use connect::{ConnectForm, from_args as connect_from_args};

/// The disclaimer every screen with a recommendation shows (CLAUDE.md §1.3).
pub const DISCLAIMER: &str = "Advisory only. Verify and apply under site MOC.";

/// Text of the read-only badge.
pub const READ_ONLY: &str = "READ-ONLY";

/// PV colour.
pub const PV: Color32 = Color32::from_rgb(70, 150, 255);
/// SP colour.
pub const SP: Color32 = Color32::from_rgb(255, 165, 40);
/// CV colour.
pub const CV: Color32 = Color32::from_rgb(70, 190, 110);
/// Second-series colour (current controller, fitted model).
pub const ALT: Color32 = Color32::from_rgb(190, 120, 230);
/// Warning colour.
pub const WARN: Color32 = Color32::from_rgb(230, 160, 30);
/// Error colour.
pub const BAD: Color32 = Color32::from_rgb(225, 70, 60);
/// Good colour.
pub const GOOD: Color32 = Color32::from_rgb(40, 170, 80);

/// Short instruction label.
pub fn kind_label(k: LoopKind) -> &'static str {
    match k {
        LoopKind::Pid => "PID",
        LoopKind::Pide => "PIDE",
        LoopKind::Ppid => "PPID",
        LoopKind::PPide => "P_PIDE",
        LoopKind::Custom => "Custom",
        LoopKind::Simulated => "Sim",
    }
}

/// Short mode label.
pub fn mode_label(m: LoopMode) -> &'static str {
    match m {
        LoopMode::Auto => "Auto",
        LoopMode::Cascade => "Cas",
        LoopMode::Manual => "Man",
        LoopMode::Override => "Ovr",
        LoopMode::Hand => "Hand",
        LoopMode::Unknown => "?",
    }
}

/// Draws the whole window.
pub fn draw(app: &mut App, ui: &mut egui::Ui) {
    egui::Panel::top("top_bar").show(ui, |ui| top_bar(app, ui));
    if app.alarm.as_ref().is_some_and(|a| !a.acknowledged) {
        egui::Panel::top("alarm_banner").show(ui, |ui| alarm_banner(app, ui));
    }
    egui::Panel::bottom("status_bar").show(ui, |ui| status_bar(app, ui));
    if app.info().is_some_and(|i| !i.loops.is_empty()) {
        egui::Panel::left("loops")
            .resizable(true)
            .default_size(190.0)
            .min_size(140.0)
            .show(ui, |ui| loop_browser(app, ui));
    }
    egui::CentralPanel::default().show(ui, |ui| {
        tab_bar(app, ui);
        ui.separator();
        match app.tab {
            Tab::Trend => trend::show(app, ui),
            Tab::Model => model::show(app, ui),
            Tab::Tune => tune::show(app, ui),
            Tab::Health => health::show(app, ui),
            Tab::Test => test::show(app, ui),
            Tab::Verify => verify::show(app, ui),
            Tab::Report => report::show(app, ui),
            Tab::Help => help::show(app, ui),
        }
    });
    let ctx = ui.ctx().clone();
    dialogs::show(app, &ctx);
}

fn badge(ui: &mut egui::Ui, text: &str, fill: Color32) -> egui::Response {
    egui::Frame::new()
        .fill(fill)
        .corner_radius(4)
        .inner_margin(egui::Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(text).strong().color(Color32::WHITE))
        })
        .inner
}

fn top_bar(app: &mut App, ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("LoopAdvisor").strong().size(16.0));
        badge(ui, READ_ONLY, GOOD).on_hover_text(
            "This application never writes to a controller: no tag values, gains, setpoints, \
             modes, outputs or configuration.",
        );
        ui.separator();
        if ui
            .button("Open…")
            .on_hover_text("Open a scenario or a recording (Ctrl+O)")
            .clicked()
        {
            app.dialogs.source = true;
        }
        if ui
            .button("Connect…")
            .on_hover_text("Read a live controller through the CIP allowlist proxy")
            .clicked()
        {
            app.dialogs.connect = Some(ConnectForm::new(app.settings.recent_controllers.first()));
        }
        match app.active.as_ref() {
            Some(a) => {
                let label = a.info.as_ref().map_or_else(
                    || format!("{} (opening…)", a.spec.label()),
                    |i| i.name.clone(),
                );
                let kind = match app.kind() {
                    Some(SourceKind::Sim) => "Simulation",
                    Some(SourceKind::Replay) => "Replay",
                    Some(SourceKind::Live) => "Live",
                    None => "",
                };
                ui.label(RichText::new(kind).weak());
                // The controller identity is in the tooltip, so that the
                // bar never overflows into the buttons on the right.
                let r = ui.label(RichText::new(label).strong());
                if let Some(i) = &a.info {
                    r.on_hover_text(format!(
                        "Controller {} · {} · firmware {}",
                        i.identity.name, i.identity.catalog, i.identity.firmware
                    ));
                }
                if ui.small_button("Close").clicked() {
                    app.close_source();
                }
            }
            None => {
                ui.label(RichText::new("No source open").weak());
            }
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("About").clicked() {
                app.dialogs.about = true;
            }
            if ui.button("Settings").clicked() {
                app.dialogs.settings = Some(app.settings.clone());
            }
            proxy_status(app, ui);
        });
    });
}

/// The connection state and proxy counters in the top bar.
fn proxy_status(app: &App, ui: &mut egui::Ui) {
    if let Some(a) = &app.alarm {
        let r = badge(ui, "PROXY ALARM", BAD);
        r.on_hover_text(format!(
            "{} — {}\nRefused at {}. Frame starts {}",
            a.alarm.controller,
            a.alarm.reason,
            lt_core::time::format_utc(a.alarm.time),
            a.alarm.frame_hex_prefix
        ));
    }
    let Some(live) = app.active.as_ref().and_then(|a| a.live.as_ref()) else {
        let text = if app.kind() == Some(SourceKind::Live) {
            "proxy: starting"
        } else {
            "proxy: not connected"
        };
        ui.label(RichText::new(text).weak()).on_hover_text(
            "Live connections run through the CIP allowlist proxy, which forwards read \
             requests only.",
        );
        return;
    };
    let (state, color) = match &live.status {
        ConnectionStatus::Connected => ("connected".to_owned(), GOOD),
        ConnectionStatus::Backoff { failures } => (format!("retrying ({failures})"), WARN),
        ConnectionStatus::Alarm(_) => ("closed by alarm".to_owned(), BAD),
        ConnectionStatus::Disconnected | ConnectionStatus::Finished => {
            ("disconnected".to_owned(), WARN)
        }
    };
    let mut hover = Vec::new();
    let mut text = state;
    if let Some(d) = &live.diagnostics {
        text = format!(
            "{text} · proxy {} allowed · {} denied",
            d.requests_allowed, d.requests_denied
        );
        hover.push(format!(
            "Requests {:.1}/s (cap {:.0}/s); held back by the cap {:.1} s in total",
            d.requests_per_s, d.request_cap_per_s, d.throttled_s
        ));
        if let Some(rtt) = d.rtt_s {
            hover.push(format!("Round trip {}", duration(rtt)));
        }
        for (tag, e) in &d.bad_tags {
            hover.push(format!("Not read: {tag} ({e})"));
        }
    }
    if live.dropped_rows > 0 {
        hover.push(format!(
            "{} rows not shown because the display fell behind (all are in the spool)",
            live.dropped_rows
        ));
    }
    if live.late_polls > 0 {
        hover.push(format!("{} polls started late", live.late_polls));
    }
    if let Some(e) = &live.last_error {
        hover.push(format!("Last error: {e}"));
    }
    let r = ui.label(RichText::new(text).color(color));
    if !hover.is_empty() {
        r.on_hover_text(hover.join("\n"));
    }
}

/// The red banner shown until the user acknowledges a proxy alarm.
fn alarm_banner(app: &mut App, ui: &mut egui::Ui) {
    let Some(a) = app.alarm.as_mut() else { return };
    let mut ack = false;
    egui::Frame::new()
        .fill(BAD)
        .inner_margin(egui::Margin::symmetric(8, 6))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(format!(
                        "CIP proxy alarm on {}: {}. The request was not sent, the connection \
                         was closed and it will not reopen by itself. Frame starts {}.",
                        a.alarm.controller, a.alarm.reason, a.alarm.frame_hex_prefix
                    ))
                    .strong()
                    .color(Color32::WHITE),
                );
                ack = ui.button("Acknowledge").clicked();
            });
        });
    if ack {
        a.acknowledged = true;
    }
}

fn tab_bar(app: &mut App, ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        for (i, (tab, name, note)) in Tab::ALL.iter().enumerate() {
            let enabled = note.is_none();
            let text = if i < 8 {
                format!("{name}  {}", i + 1)
            } else {
                (*name).to_owned()
            };
            let r = ui.add_enabled(
                enabled,
                egui::Button::selectable(app.tab == *tab, RichText::new(text)),
            );
            let r = match note {
                Some(n) => r.on_disabled_hover_text(*n),
                None => r,
            };
            if r.clicked() {
                if *tab == Tab::Help {
                    // From a working tab, the page that explains it.
                    if app.tab != Tab::Help {
                        app.toggle_help();
                    }
                } else {
                    app.tab = *tab;
                }
            }
        }
        if let Some(cfg) = app.selected_config() {
            ui.separator();
            ui.label(RichText::new(cfg.id.to_string()).strong());
            ui.label(
                RichText::new(format!(
                    "{} · {:?} · {} action · every {}",
                    kind_label(cfg.kind),
                    cfg.form,
                    match cfg.action {
                        lt_core::config::ControlAction::Reverse => "reverse",
                        lt_core::config::ControlAction::Direct => "direct",
                    },
                    duration(cfg.update_period.get())
                ))
                .weak(),
            );
            if !cfg.provenance.verified {
                ui.label(RichText::new("config not verified").color(WARN))
                    .on_hover_text(cfg.provenance.source.clone());
            }
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let (text, tip) = if app.tab == Tab::Help {
                ("Back", "Return to the tab you came from (F1)")
            } else {
                ("? Help on this tab", "Open the Help page for this tab (F1)")
            };
            if ui.button(text).on_hover_text(tip).clicked() {
                app.toggle_help();
            }
        });
    });
}

fn loop_browser(app: &mut App, ui: &mut egui::Ui) {
    ui.add(
        egui::TextEdit::singleline(&mut app.search)
            .hint_text("Filter loops")
            .desired_width(f32::INFINITY),
    );
    let n = app.info().map_or(0, |i| i.loops.len());
    if n > 1 {
        ui.checkbox(&mut app.trend.overview, "Overview of all loops (O)");
    }
    ui.separator();
    let filter = app.search.to_lowercase();
    let mut clicked = None;
    egui::ScrollArea::vertical().show(ui, |ui| {
        let Some(info) = app.info() else { return };
        for (i, cfg) in info.loops.iter().enumerate() {
            let name = cfg.id.to_string();
            if !filter.is_empty() && !name.to_lowercase().contains(&filter) {
                continue;
            }
            let pv = app
                .store
                .signal(&cfg.id, SignalKind::Pv)
                .and_then(|c| app.store.last(c));
            let mode = app
                .store
                .signal(&cfg.id, SignalKind::Mode)
                .and_then(|c| app.store.last(c))
                .map(LoopMode::from_code);
            let selected = app.selected == Some(i) && !app.trend.overview;
            let r = ui.add(egui::Button::selectable(
                selected,
                RichText::new(format!("{name}\n")).strong(),
            ));
            if let Some(h) = app.health.loop_health(&cfg.id) {
                let pos = egui::pos2(ui.max_rect().right() - 8.0, r.rect.top() + 3.0);
                ui.painter().text(
                    pos,
                    egui::Align2::RIGHT_TOP,
                    format!("{:.0}", h.score),
                    egui::FontId::proportional(12.0),
                    health::score_color(h.score),
                );
            }
            let pos = r.rect.left_bottom() + egui::vec2(8.0, -16.0);
            ui.painter().text(
                pos,
                egui::Align2::LEFT_TOP,
                format!(
                    "{} · {} · {} {}",
                    kind_label(cfg.kind),
                    mode.map_or("—", mode_label),
                    pv.map_or("—".into(), num),
                    cfg.pv_unit.clone().unwrap_or_default()
                ),
                egui::FontId::proportional(11.0),
                ui.visuals().weak_text_color(),
            );
            if r.clicked() {
                clicked = Some(i);
            }
        }
    });
    if let Some(i) = clicked {
        app.selected = Some(i);
        app.trend.overview = false;
    }
}

fn status_bar(app: &mut App, ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        transport(app, ui);
        ui.separator();
        let s = &app.store;
        if !s.is_empty() {
            ui.label(format!(
                "{} rows ({:.0} % of buffer)",
                s.len(),
                100.0 * s.len() as f64 / s.capacity().max(1) as f64
            ))
            .on_hover_text(format!(
                "Buffer holds {} rows ({} h set in Settings); {} older rows dropped from view.",
                s.capacity(),
                app.settings.buffer_hours,
                s.dropped()
            ));
            let j = s.jitter();
            if j.count > 1 {
                ui.label(format!("Δt {} ± {}", duration(j.mean), duration(j.sd())))
                    .on_hover_text(format!(
                        "Sample interval: min {}, max {}",
                        duration(j.min),
                        duration(j.max)
                    ));
            }
        }
        if let Some(path) = app.info().and_then(|i| i.spool.clone()) {
            ui.label(RichText::new("spooling").weak())
                .on_hover_text(format!("Session written to {}", path.display()));
        }
        ui.label(RichText::new(format!("frame {:.1} ms p95", app.frames.p95() * 1000.0)).weak());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(RichText::new(DISCLAIMER).color(WARN));
            if let Some(m) = app.messages.back()
                && m.at.elapsed().as_secs() < 15
            {
                let color = if m.error {
                    BAD
                } else {
                    ui.visuals().text_color()
                };
                let recent: Vec<String> = app
                    .messages
                    .iter()
                    .rev()
                    .take(12)
                    .map(|m| m.text.clone())
                    .collect();
                // Truncated to the space left so it never overlaps the
                // statistics on the left; the full text is in the tooltip.
                ui.add(
                    egui::Label::new(RichText::new(&m.text).color(color))
                        .truncate()
                        .show_tooltip_when_elided(false),
                )
                .on_hover_text(recent.join("\n"));
            }
        });
    });
}

fn transport(app: &mut App, ui: &mut egui::Ui) {
    let Some(a) = app.active.as_ref() else {
        ui.label(RichText::new("—").weak());
        return;
    };
    let Some(info) = a.info.as_ref() else {
        ui.spinner();
        return;
    };
    let play = a.play;
    let finished = a.finished;
    let kind = info.kind;
    if kind == SourceKind::Live {
        ui.label(RichText::new("live").color(GOOD))
            .on_hover_text(format!("Polling every {}", duration(info.period.get())));
        return;
    }
    let range = info.time_range;
    let playing = play.is_some_and(|p| p.playing);
    let mut cmds = Vec::new();
    let label = if playing { "Pause" } else { "Play" };
    if ui.button(label).on_hover_text("Space").clicked() {
        cmds.push(if playing {
            WorkerCmd::Pause
        } else {
            WorkerCmd::Play
        });
    }
    let speed = play.map_or(Speed::Times(1.0), |p| p.speed);
    let speed_text = |s: Speed| match s {
        Speed::Times(x) => format!("{x}×"),
        Speed::Max => "Max".into(),
    };
    egui::ComboBox::from_id_salt("speed")
        .width(56.0)
        .selected_text(speed_text(speed))
        .show_ui(ui, |ui| {
            for s in [
                Speed::Times(0.5),
                Speed::Times(1.0),
                Speed::Times(2.0),
                Speed::Times(5.0),
                Speed::Times(10.0),
                Speed::Times(60.0),
                Speed::Max,
            ] {
                if ui.selectable_label(speed == s, speed_text(s)).clicked() {
                    cmds.push(WorkerCmd::Speed(s));
                }
            }
        });
    if let Some(p) = play
        && let Some(target) = p.fast_forward_to
    {
        ui.label(format!(
            "fast-forward to {}",
            crate::plot::hms(target.get())
        ));
    } else if !finished {
        for (label, s) in [("+1 min", 60.0), ("+10 min", 600.0), ("+1 h", 3600.0)] {
            if ui
                .small_button(label)
                .on_hover_text("Run ahead as fast as possible")
                .clicked()
            {
                cmds.push(WorkerCmd::FastForward(Seconds::new(s)));
            }
        }
    }
    if kind == SourceKind::Replay
        && let Some((t0, t1)) = range
    {
        let mut pos = app
            .trend
            .seek
            .unwrap_or_else(|| app.store.span().map_or(t0.get(), |(_, b)| b));
        let text = format!("{} / {}", crate::plot::hms(pos), crate::plot::hms(t1.get()));
        let r = ui
            .add(
                egui::Slider::new(&mut pos, t0.get()..=t1.get())
                    .show_value(false)
                    .text(text),
            )
            .on_hover_text("Drag to move through the recording");
        if r.dragged() {
            app.trend.seek = Some(pos);
        }
        if r.drag_stopped() || (r.changed() && !r.dragged()) {
            app.trend.seek = None;
            cmds.push(WorkerCmd::Seek(Seconds::new(pos)));
        }
    }
    if finished {
        ui.label(RichText::new("end of recording").weak());
    }
    for c in cmds {
        app.command(c);
    }
}
