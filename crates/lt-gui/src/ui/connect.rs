//! The Connect dialog: controller address, CIP path, family, poll period
//! and request cap, then the loops to read, found by Discover, typed as tag
//! names, or taken from a tag-map file.
//!
//! Discover runs on its own short-lived thread ([`crate::live`]); this
//! dialog only polls its channel. Nothing here sends anything to a
//! controller itself.

use super::{BAD, WARN, kind_label};
use crate::app::App;
use crate::live::{Discovered, LiveSpec, spawn_discovery};
use crate::settings::RecentController;
use crate::worker::{SourceKind, SourceSpec};
use crossbeam_channel::Receiver;
use egui::RichText;
use lt_comms::cip::{CipPath, MAX_REQUESTS_PER_S, MIN_POLL_S, PlcFamily};
use lt_comms::{ConnectSpec, LoopSelection};
use lt_core::config::LoopKind;
use lt_core::units::Seconds;
use std::path::PathBuf;
use std::sync::Arc;

/// How the loops are chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopsBy {
    /// Tick loops found by Discover.
    Discover,
    /// Type instruction tag names.
    Tags,
    /// A tag-map TOML file.
    MapFile,
}

/// The Connect dialog's state.
#[derive(Debug, Clone)]
pub struct ConnectForm {
    /// IPv4 address, optionally `:port`.
    pub address: String,
    /// CIP path, for example `1,0`.
    pub path: String,
    /// Controller family.
    pub family: PlcFamily,
    /// Poll period, ms.
    pub poll_ms: f64,
    /// Request cap, per second.
    pub rate: f64,
    /// Read several tags per request (Multiple Service Packet).
    pub packing: bool,
    /// How the loops are chosen.
    pub by: LoopsBy,
    /// Typed tag names, one per line, optionally `kind tag`.
    pub tags: String,
    /// Instruction kind for lines without one.
    pub tag_kind: LoopKind,
    /// Tag-map file path.
    pub map_path: String,
    /// Discovery in progress.
    pub running: Option<Receiver<Result<Discovered, String>>>,
    /// Discovery result and the ticks.
    pub found: Option<(Discovered, Vec<bool>)>,
    /// The last error.
    pub error: Option<String>,
}

impl ConnectForm {
    /// A form filled from the most recent controller, if any.
    pub fn new(recent: Option<&RecentController>) -> Self {
        let r = recent.cloned().unwrap_or_default();
        Self {
            address: r.address,
            path: r.path,
            family: if r.family == "CompactLogix" {
                PlcFamily::CompactLogix
            } else {
                PlcFamily::ControlLogix
            },
            poll_ms: r.poll_ms,
            rate: r.max_requests_per_s,
            packing: r.packing,
            by: LoopsBy::Discover,
            tags: String::new(),
            tag_kind: LoopKind::Ppid,
            map_path: String::new(),
            running: None,
            found: None,
            error: None,
        }
    }

    fn recent(&self) -> RecentController {
        RecentController {
            address: self.address.trim().to_owned(),
            path: self.path.trim().to_owned(),
            family: match self.family {
                PlcFamily::ControlLogix => "ControlLogix".into(),
                PlcFamily::CompactLogix => "CompactLogix".into(),
            },
            poll_ms: self.poll_ms,
            max_requests_per_s: self.rate,
            packing: self.packing,
        }
    }

    /// The connection with the given loop selection, checked.
    pub fn spec(&self, loops: LoopSelection) -> Result<ConnectSpec, String> {
        let path = CipPath::parse(self.path.trim()).map_err(|e| e.0)?;
        let mut s = ConnectSpec::new(&self.address, path, self.family, loops);
        s.poll_period = Seconds::new(self.poll_ms / 1000.0);
        s.max_requests_per_s = self.rate;
        s.packing = self.packing;
        s.validate().map_err(|e| e.to_string())?;
        Ok(s)
    }

    /// The loop selection for Connect.
    pub fn selection(&self) -> Result<(LoopSelection, Option<PathBuf>), String> {
        match self.by {
            LoopsBy::Discover => {
                let Some((d, ticks)) = &self.found else {
                    return Err("Run Discover first, or type the loop tags.".into());
                };
                let list: Vec<(LoopKind, String)> = d
                    .loops
                    .iter()
                    .zip(ticks)
                    .filter(|(_, t)| **t)
                    .map(|(l, _)| (l.kind, l.id.to_string()))
                    .collect();
                if list.is_empty() {
                    return Err("Tick at least one loop.".into());
                }
                Ok((LoopSelection::Tags(list), None))
            }
            LoopsBy::Tags => {
                let list = parse_tags(&self.tags, self.tag_kind)?;
                if list.is_empty() {
                    return Err("Type at least one loop tag.".into());
                }
                Ok((LoopSelection::Tags(list), None))
            }
            LoopsBy::MapFile => {
                let p = self.map_path.trim().trim_matches('"');
                if p.is_empty() {
                    return Err("Give the tag-map file.".into());
                }
                // The worker reads and checks the file.
                Ok((LoopSelection::Tags(Vec::new()), Some(PathBuf::from(p))))
            }
        }
    }
}

const KINDS: [LoopKind; 4] = [
    LoopKind::Pid,
    LoopKind::Pide,
    LoopKind::Ppid,
    LoopKind::PPide,
];

fn kind_from(word: &str) -> Option<LoopKind> {
    KINDS
        .into_iter()
        .find(|k| kind_label(*k).eq_ignore_ascii_case(word))
}

/// Parses typed tags: one per line, `TAG` or `KIND TAG` (KIND is PID, PIDE,
/// PPID or P_PIDE). Tag names are checked by the source.
pub fn parse_tags(text: &str, default: LoopKind) -> Result<Vec<(LoopKind, String)>, String> {
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let words: Vec<&str> = line.split_whitespace().collect();
        match words.as_slice() {
            [] => {}
            [tag] => out.push((default, (*tag).to_owned())),
            [kind, tag] => match kind_from(kind) {
                Some(k) => out.push((k, (*tag).to_owned())),
                None => {
                    return Err(format!(
                        "line {}: '{kind}' is not PID, PIDE, PPID or P_PIDE",
                        i + 1
                    ));
                }
            },
            _ => return Err(format!("line {}: write one tag per line", i + 1)),
        }
    }
    Ok(out)
}

/// Handles `--connect`: with loops (`--tags` or `--map`) the live source is
/// opened at once; without, the Connect dialog opens filled in. The same
/// checks as the dialog apply.
pub fn from_args(app: &mut App, args: &crate::args::Args) {
    let Some(address) = &args.connect else {
        return;
    };
    let mut f = ConnectForm::new(None);
    f.address = address.clone();
    if let Some(p) = &args.cip_path {
        f.path = p.clone();
    }
    f.packing = !args.no_packing;
    if let Some(t) = &args.tags {
        f.by = LoopsBy::Tags;
        f.tags = t
            .split(',')
            .map(|i| i.replacen(':', " ", 1))
            .collect::<Vec<_>>()
            .join("\n");
    } else if let Some(m) = &args.map {
        f.by = LoopsBy::MapFile;
        f.map_path = m.display().to_string();
    } else {
        app.dialogs.connect = Some(f);
        return;
    }
    let built = f
        .selection()
        .and_then(|(sel, map)| f.spec(sel).map(|s| (s, map)));
    match built {
        Ok((spec, map_path)) => app.open(SourceSpec::Controller(LiveSpec {
            connect: Arc::new(spec),
            map_path,
        })),
        Err(e) => {
            f.error = Some(e);
            app.dialogs.connect = Some(f);
        }
    }
}

/// Draws the dialog.
pub fn show(app: &mut App, ctx: &egui::Context) {
    let Some(mut f) = app.dialogs.connect.take() else {
        return;
    };
    // Discovery result, if it has arrived.
    if let Some(rx) = &f.running
        && let Ok(r) = rx.try_recv()
    {
        f.running = None;
        match r {
            Ok(d) => {
                let n = d.loops.len();
                f.error = None;
                f.found = Some((d, vec![true; n]));
            }
            Err(e) => f.error = Some(e),
        }
    }
    let live_open = app.kind() == Some(SourceKind::Live)
        || matches!(
            app.active.as_ref().map(|a| &a.spec),
            Some(SourceSpec::Controller(_))
        );
    let alarm = app.alarm.as_ref().is_some_and(|a| !a.acknowledged);
    let mut open = true;
    let mut discover = false;
    let mut connect = false;
    let mut pick_map = false;
    egui::Window::new("Connect to a controller")
        .open(&mut open)
        .collapsible(false)
        .default_width(560.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.label(
                RichText::new(
                    "Read-only. Every request passes the CIP allowlist proxy; anything that is \
                     not a read is blocked, the connection closes and an alarm is raised.",
                )
                .weak(),
            );
            if !app.settings.recent_controllers.is_empty() {
                ui.horizontal(|ui| {
                    ui.label("Recent:");
                    for r in app.settings.recent_controllers.clone() {
                        if ui
                            .small_button(format!("{} ({})", r.address, r.path))
                            .clicked()
                        {
                            let keep = (f.by, f.tags.clone(), f.map_path.clone());
                            f = ConnectForm::new(Some(&r));
                            (f.by, f.tags, f.map_path) = keep;
                        }
                    }
                });
            }
            egui::Grid::new("connect_grid")
                .num_columns(2)
                .show(ui, |ui| {
                    ui.label("Address");
                    ui.add(
                        egui::TextEdit::singleline(&mut f.address)
                            .hint_text("192.168.1.10 or 192.168.1.10:44818"),
                    );
                    ui.end_row();
                    ui.label("CIP path");
                    ui.add(egui::TextEdit::singleline(&mut f.path).hint_text("1,0"))
                        .on_hover_text(
                            "From the Ethernet module to the CPU: backplane port 1, slot of \
                             the CPU. For a CompactLogix or Logix Echo this is usually 1,0.",
                        );
                    ui.end_row();
                    ui.label("Family");
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut f.family, PlcFamily::ControlLogix, "ControlLogix");
                        ui.radio_value(&mut f.family, PlcFamily::CompactLogix, "CompactLogix");
                    });
                    ui.end_row();
                    ui.label("Poll period, ms");
                    ui.add(
                        egui::DragValue::new(&mut f.poll_ms)
                            .range(MIN_POLL_S * 1000.0..=10_000.0)
                            .speed(10.0),
                    );
                    ui.end_row();
                    ui.label("Request cap, per s");
                    ui.add(
                        egui::DragValue::new(&mut f.rate)
                            .range(1.0..=MAX_REQUESTS_PER_S)
                            .speed(0.5),
                    )
                    .on_hover_text("At most 20 requests per second per controller.");
                    ui.end_row();
                    ui.label("Pack reads");
                    ui.checkbox(&mut f.packing, "several tags per request")
                        .on_hover_text(
                            "Reads several tags in one Multiple Service Packet, which \
                             cuts the request count. Turn off only if the controller or \
                             emulator rejects packed reads.",
                        );
                    ui.end_row();
                });
            ui.separator();
            ui.horizontal(|ui| {
                ui.label(RichText::new("Loops").strong());
                ui.radio_value(&mut f.by, LoopsBy::Discover, "Discover");
                ui.radio_value(&mut f.by, LoopsBy::Tags, "Type tags");
                ui.radio_value(&mut f.by, LoopsBy::MapFile, "Tag-map file");
            });
            match f.by {
                LoopsBy::Discover => {
                    ui.horizontal(|ui| {
                        let can = f.running.is_none() && !live_open;
                        let r = ui.add_enabled(can, egui::Button::new("Discover"));
                        let r = if live_open {
                            r.on_disabled_hover_text(
                                "Close the live connection first: one connection per controller.",
                            )
                        } else {
                            r.on_hover_text(
                                "Lists the controller's PID, PIDE, PPID and P_PIDE tags. Reads \
                                 the tag lists at most 5 times per second.",
                            )
                        };
                        discover = r.clicked();
                        if f.running.is_some() {
                            ui.spinner();
                            ui.label("Reading tag lists…");
                        }
                    });
                    if let Some((d, ticks)) = f.found.as_mut() {
                        ui.label(format!(
                            "{} · {} · firmware {} · {} loop{}",
                            d.identity.name,
                            d.identity.catalog,
                            d.identity.firmware,
                            d.loops.len(),
                            if d.loops.len() == 1 { "" } else { "s" }
                        ));
                        egui::ScrollArea::vertical()
                            .max_height(220.0)
                            .show(ui, |ui| {
                                for (l, t) in d.loops.iter().zip(ticks.iter_mut()) {
                                    ui.checkbox(t, format!("{}  ({})", l.id, kind_label(l.kind)));
                                }
                            });
                        for n in &d.notes {
                            ui.label(RichText::new(n).color(WARN));
                        }
                    }
                }
                LoopsBy::Tags => {
                    ui.horizontal(|ui| {
                        ui.label("Kind for lines without one:");
                        for k in KINDS {
                            ui.radio_value(&mut f.tag_kind, k, kind_label(k));
                        }
                    });
                    ui.add(
                        egui::TextEdit::multiline(&mut f.tags)
                            .hint_text("FIC101\nPIDE Program:Area1.TIC200\nPPID LIC300")
                            .desired_rows(5)
                            .desired_width(f32::INFINITY),
                    );
                }
                LoopsBy::MapFile => {
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut f.map_path)
                                .hint_text("Path to a tag-map .toml file")
                                .desired_width(400.0),
                        );
                        if crate::files::HAS_DIALOG && ui.button("Browse…").clicked() {
                            pick_map = true;
                        }
                    });
                    ui.label(
                        RichText::new(
                            "Loops from a tag map are marked \"config not verified\" when they \
                             override built-in member names.",
                        )
                        .weak(),
                    );
                }
            }
            if let Some(e) = &f.error {
                ui.label(RichText::new(e).color(BAD));
            }
            ui.separator();
            ui.horizontal(|ui| {
                let r = ui.add_enabled(!alarm, egui::Button::new("Connect"));
                let r = r.on_disabled_hover_text("Acknowledge the proxy alarm first.");
                connect = r.clicked();
                if live_open {
                    ui.label(RichText::new("Connect closes the open source.").weak());
                }
            });
        });
    if discover {
        let loops = LoopSelection::Discover {
            p_pide_types: app.settings.p_pide_types.clone(),
        };
        match f.spec(loops) {
            Ok(spec) => {
                f.error = None;
                f.found = None;
                f.running = Some(spawn_discovery(spec, app.wake.clone()));
            }
            Err(e) => f.error = Some(e),
        }
    }
    if pick_map {
        app.pick(crate::files::Pick::TagMap);
    }
    if connect {
        let built = f
            .selection()
            .and_then(|(sel, map)| f.spec(sel).map(|s| (s, map)));
        match built {
            Ok((spec, map_path)) => {
                app.settings.add_recent_controller(f.recent());
                app.save_settings();
                app.open(SourceSpec::Controller(LiveSpec {
                    connect: Arc::new(spec),
                    map_path,
                }));
                return;
            }
            Err(e) => f.error = Some(e),
        }
    }
    if open {
        app.dialogs.connect = Some(f);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_tags() {
        let t = parse_tags(
            "FIC101\n  pide Program:A.TIC2 \n\nP_PIDE X\n",
            LoopKind::Ppid,
        )
        .unwrap();
        assert_eq!(
            t,
            vec![
                (LoopKind::Ppid, "FIC101".into()),
                (LoopKind::Pide, "Program:A.TIC2".into()),
                (LoopKind::PPide, "X".into()),
            ]
        );
        assert!(parse_tags("TIMER T1", LoopKind::Pid).is_err());
        assert!(parse_tags("a b c", LoopKind::Pid).is_err());
    }

    #[test]
    fn form_checks_limits() {
        let mut f = ConnectForm::new(None);
        f.address = "10.0.0.5".into();
        assert!(f.spec(LoopSelection::Tags(Vec::new())).is_ok());
        f.poll_ms = 40.0;
        assert!(f.spec(LoopSelection::Tags(Vec::new())).is_err());
        f.poll_ms = 250.0;
        f.rate = 25.0;
        assert!(f.spec(LoopSelection::Tags(Vec::new())).is_err());
        f.rate = 20.0;
        f.path = "1,x".into();
        assert!(f.spec(LoopSelection::Tags(Vec::new())).is_err());
        f.path = "1,0".into();
        f.by = LoopsBy::Discover;
        assert!(f.selection().is_err());
        f.by = LoopsBy::Tags;
        f.tags = "FIC101".into();
        assert!(f.selection().is_ok());
    }
}
