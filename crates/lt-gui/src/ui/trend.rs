//! Trend tab: stacked PV/SP, CV and mode panes for one loop with linked
//! time axes, follow mode and A/B cursors, or an overview of every loop.

use super::{ALT, CV, PV, SP, WARN, mode_label};
use crate::app::{App, Tab};
use crate::plot::{duration, hms, num};
use crate::settings::Units;
use crate::store::Store;
use egui::{Color32, RichText};
use egui_plot::{
    AxisHints, GridInput, GridMark, HoverPosition, Legend, Line, LineStyle, Plot, PlotPoint, Span,
    Text, VLine,
};
use lt_core::config::{LoopConfig, LoopId, LoopMode, SignalKind};
use lt_core::units::Eu;
use lt_diag::EventKind;
use std::ops::RangeInclusive;

/// One series to draw.
pub struct Series {
    /// Legend name.
    pub name: String,
    /// Colour.
    pub color: Color32,
    /// Points.
    pub points: Vec<[f64; 2]>,
    /// Dashed.
    pub dashed: bool,
}

/// What a pane reports back.
#[derive(Default)]
pub struct PaneOut {
    /// Visible x range.
    pub bounds: Option<(f64, f64)>,
    /// Click position (x) and whether Shift was held.
    pub click: Option<(f64, bool)>,
    /// The user panned or zoomed.
    pub moved: bool,
    /// The user double-clicked (back to follow).
    pub reset: bool,
}

/// Formats the x axis as clock time from the start.
pub fn x_fmt(m: GridMark, _r: &RangeInclusive<f64>) -> String {
    hms(m.value)
}

fn label(pos: &HoverPosition<'_>) -> Option<String> {
    Some(match pos {
        HoverPosition::NearDataPoint {
            plot_name,
            position,
            ..
        } => format!("{plot_name}\n{}\n{}", hms(position.x), num(position.y)),
        HoverPosition::Elsewhere { position } => {
            format!("{}\n{}", hms(position.x), num(position.y))
        }
    })
}

/// Settings for one pane.
pub struct PaneSpec<'a> {
    /// Plot id.
    pub id: &'a str,
    /// Height.
    pub height: f32,
    /// x range to force (follow mode).
    pub force_x: Option<(f64, f64)>,
    /// Cursor positions.
    pub cursors: (Option<f64>, Option<f64>),
    /// Mode pane: y labels are modes.
    pub mode_axis: bool,
    /// Show the x axis labels.
    pub x_axis: bool,
    /// Link group.
    pub link: Option<&'a str>,
    /// Allow pan and zoom.
    pub interactive: bool,
    /// Fit the x axis to the data until the user pans or zooms
    /// (double-click fits again). Off for trends, which set x themselves.
    pub auto_x: bool,
    /// Show the legend (the overview cells explain the colours once instead).
    pub legend: bool,
    /// Event markers: time and short label.
    pub markers: Vec<(f64, &'static str)>,
}

/// Draws one pane.
pub fn pane(ui: &mut egui::Ui, spec: &PaneSpec<'_>, series: Vec<Series>) -> PaneOut {
    let mut plot = Plot::new(spec.id)
        .height(spec.height)
        .x_axis_formatter(x_fmt)
        .label_formatter(label)
        .show_axes([spec.x_axis, true])
        .allow_zoom([spec.interactive, false])
        .allow_drag([spec.interactive, false])
        .allow_scroll([spec.interactive, false])
        .allow_boxed_zoom(false)
        .allow_double_click_reset(spec.auto_x)
        .y_axis_min_width(48.0)
        .auto_bounds([spec.auto_x, true]);
    if spec.legend {
        plot = plot.legend(
            Legend::default()
                .position(egui_plot::Corner::LeftTop)
                .background_alpha(0.6),
        );
    }
    if let Some(l) = spec.link {
        let id = egui::Id::unique(l);
        plot = plot
            .link_axis(id, [true, false])
            .link_cursor(id, [true, false]);
    }
    if spec.mode_axis {
        // One labelled grid line per mode code. The default axis hides
        // labels closer than 20 px, which a short pane always is.
        let fmt = |m: GridMark, _r: &RangeInclusive<f64>| {
            let v = m.value;
            if (v - v.round()).abs() < 1e-6 && (1.0..=5.0).contains(&v) {
                mode_label(LoopMode::from_code(v)).to_owned()
            } else {
                String::new()
            }
        };
        plot = plot
            .include_y(0.5)
            .include_y(3.5)
            .custom_y_axes(vec![
                AxisHints::new_y()
                    .formatter(fmt)
                    .label_spacing(8.0..=12.0)
                    .min_thickness(48.0),
            ])
            .y_grid_spacer(|g: GridInput| {
                let (lo, hi) = g.bounds;
                (1..=5)
                    .map(f64::from)
                    .filter(|v| (lo..=hi).contains(v))
                    .map(|value| GridMark {
                        value,
                        step_size: 1.0,
                    })
                    .collect()
            });
    }
    let (a, b) = spec.cursors;
    let force = spec.force_x;
    let r = plot.show(ui, |p| {
        if let Some((x0, x1)) = force {
            p.set_plot_bounds_x(x0..=x1);
        }
        if let (Some(a), Some(b)) = (a, b) {
            p.span(
                Span::new("", a.min(b)..=a.max(b))
                    .fill(Color32::from_rgba_unmultiplied(120, 120, 120, 30))
                    .border_width(0.0),
            );
        }
        for s in series {
            let mut line = Line::new(s.name, s.points).color(s.color).width(1.5);
            if s.dashed {
                line = line.style(LineStyle::dashed_dense());
            }
            p.line(line);
        }
        if !spec.markers.is_empty() {
            let top = p.plot_bounds().max()[1];
            for (x, label) in &spec.markers {
                p.vline(
                    VLine::new("", *x)
                        .color(Color32::GRAY)
                        .width(1.0)
                        .style(LineStyle::dotted_dense()),
                );
                p.text(
                    Text::new("", PlotPoint::new(*x, top), RichText::new(*label).small())
                        .anchor(egui::Align2::LEFT_TOP)
                        .color(Color32::GRAY),
                );
            }
        }
        if let Some(a) = a {
            p.vline(VLine::new("", a).color(WARN).width(1.0));
        }
        if let Some(b) = b {
            p.vline(VLine::new("", b).color(ALT).width(1.0));
        }
        let bounds = p.plot_bounds();
        (
            (bounds.min()[0], bounds.max()[0]),
            p.pointer_coordinate().map(|c| c.x),
        )
    });
    let ((x0, x1), pointer) = r.inner;
    let resp = &r.response;
    let mut out = PaneOut {
        bounds: Some((x0, x1)),
        ..PaneOut::default()
    };
    if resp.clicked()
        && let Some(x) = pointer
    {
        out.click = Some((x, ui.input(|i| i.modifiers.shift)));
    }
    if resp.double_clicked() {
        out.reset = true;
    }
    let scrolled = resp.hovered()
        && ui.input(|i| i.smooth_scroll_delta != egui::Vec2::ZERO || i.zoom_delta() != 1.0);
    if spec.interactive && (resp.dragged() || scrolled) {
        out.moved = true;
    }
    out
}

fn pv_value(cfg: &LoopConfig, units: Units, v: f64) -> f64 {
    match units {
        Units::Eu => v,
        Units::Percent => cfg.pv_span.to_percent(Eu::new(v)).get(),
    }
}

/// Decimated points of a column in display units.
fn points(
    store: &Store,
    col: Option<usize>,
    range: (f64, f64),
    buckets: usize,
    f: impl Fn(f64) -> f64,
) -> Vec<[f64; 2]> {
    let Some(c) = col else { return Vec::new() };
    let r = store.range(range.0, range.1);
    // One sample either side so lines reach the plot edges.
    let r = r.start.saturating_sub(1)..(r.end + 1).min(store.len());
    store
        .decimate(c, r, buckets)
        .into_iter()
        .map(|i| [store.time(i), f(store.value(c, i))])
        .collect()
}

/// The x range to show.
fn view(app: &App) -> Option<(f64, f64)> {
    let (first, last) = app.store.span()?;
    if app.trend.follow {
        // A strip chart: until the buffer fills the window, the data grows
        // from the left edge; then the window scrolls with the newest row.
        let w = app.trend.window_s.max(1.0);
        let x0 = (last - w).max(first);
        Some((x0, x0 + w))
    } else {
        app.trend.visible.or(Some((first, last)))
    }
}

/// Draws the tab.
pub fn show(app: &mut App, ui: &mut egui::Ui) {
    if app.active.is_none() {
        ui.add_space(40.0);
        ui.vertical_centered(|ui| {
            ui.label(RichText::new("No source open.").size(18.0));
            ui.label("Open a simulation scenario or a recorded session to see trends.");
            if ui.button("Open…").clicked() {
                app.dialogs.source = true;
            }
        });
        return;
    }
    if app.store.is_empty() {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label("Waiting for data…");
        });
        return;
    }
    toolbar(app, ui);
    if app.trend.overview && app.info().is_some_and(|i| i.loops.len() > 1) {
        overview(app, ui);
    } else {
        single(app, ui);
    }
}

fn toolbar(app: &mut App, ui: &mut egui::Ui) {
    let mut identify = false;
    ui.horizontal_wrapped(|ui| {
        let follow = app.trend.follow;
        if ui
            .selectable_label(follow, "Follow")
            .on_hover_text("Keep the latest data in view (F). Drag or zoom a plot to stop.")
            .clicked()
        {
            app.trend.follow = !follow;
        }
        egui::ComboBox::from_id_salt("window")
            .width(70.0)
            .selected_text(duration(app.trend.window_s))
            .show_ui(ui, |ui| {
                for w in [
                    60.0,
                    300.0,
                    900.0,
                    1800.0,
                    3600.0,
                    4.0 * 3600.0,
                    8.0 * 3600.0,
                ] {
                    if ui
                        .selectable_label(app.trend.window_s == w, duration(w))
                        .clicked()
                    {
                        app.trend.window_s = w;
                        app.trend.follow = true;
                    }
                }
            });
        if ui
            .button("All")
            .on_hover_text("Show everything in the buffer")
            .clicked()
        {
            app.trend.follow = false;
            app.trend.visible = app.store.span();
            app.trend.force_all = true;
        }
        ui.separator();
        let pct = app.settings.units == Units::Percent;
        if ui
            .selectable_label(pct, "PV in %")
            .on_hover_text("Show PV and SP in % of span instead of engineering units")
            .clicked()
        {
            app.settings.units = if pct { Units::Eu } else { Units::Percent };
            app.save_settings();
        }
        ui.separator();
        ui.label(RichText::new("Click: cursor A · Shift+click: cursor B").weak());
        if (app.trend.cursor_a.is_some() || app.trend.cursor_b.is_some())
            && ui.small_button("Clear cursors").clicked()
        {
            app.trend.cursor_a = None;
            app.trend.cursor_b = None;
        }
        ui.separator();
        let sel = app.trend.selection();
        let target = sel.or(app.trend.visible);
        let label = if sel.is_some() {
            "Identify A–B"
        } else {
            "Identify visible"
        };
        if ui
            .add_enabled(
                target.is_some() && app.selected.is_some(),
                egui::Button::new(label),
            )
            .on_hover_text("Send this window of the selected loop to the Model tab and fit a model")
            .clicked()
        {
            if let Some(st) = app.selected_state() {
                st.window = target;
            }
            identify = true;
        }
        if ui
            .button("Export CSV")
            .on_hover_text("Save the A–B selection (or the visible range) as a session CSV")
            .clicked()
        {
            app.export();
        }
    });
    if identify {
        app.identify();
        app.tab = Tab::Model;
    }
    readout(app, ui);
    events_list(app, ui);
}

/// Short marker label for an event.
fn marker_label(k: &EventKind) -> &'static str {
    match k {
        EventKind::SpStep { .. } => "SP",
        EventKind::CvStepManual { .. } => "CV",
        EventKind::ModeChange { .. } => "mode",
        EventKind::ConfigChange { .. } => "config",
        EventKind::CommsGap { .. } => "gap",
    }
}

/// Markers of one loop between `t0` and `t1`, at most 200 (the newest).
fn markers_in(app: &App, id: &LoopId, (t0, t1): (f64, f64)) -> Vec<(f64, &'static str)> {
    let mut m: Vec<(f64, &'static str)> = app
        .markers
        .iter()
        .rev()
        .filter(|(l, e)| l == id && (t0..=t1).contains(&e.t.get()))
        .take(200)
        .map(|(_, e)| (e.t.get(), marker_label(&e.kind)))
        .collect();
    m.reverse();
    m
}

/// Lists the selected loop's events in the visible range.
fn events_list(app: &App, ui: &mut egui::Ui) {
    let (Some(cfg), Some((t0, t1))) = (app.selected_config(), app.trend.visible) else {
        return;
    };
    if app.trend.overview {
        return;
    }
    let events: Vec<String> = app
        .markers
        .iter()
        .filter(|(l, e)| *l == cfg.id && (t0..=t1).contains(&e.t.get()))
        .map(|(_, e)| format!("{}  {}", hms(e.t.get()), e.kind.label()))
        .collect();
    if events.is_empty() {
        return;
    }
    egui::CollapsingHeader::new(format!("Events in view ({})", events.len()))
        .id_salt("events_in_view")
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .max_height(120.0)
                .show(ui, |ui| {
                    for e in events.iter().rev().take(100) {
                        ui.label(RichText::new(e).monospace());
                    }
                });
        });
}

fn readout(app: &App, ui: &mut egui::Ui) {
    let (Some(cfg), true) = (app.selected_config(), !app.trend.overview) else {
        return;
    };
    let s = &app.store;
    let units = app.settings.units;
    let cols = [
        ("PV", s.signal(&cfg.id, SignalKind::Pv), true),
        ("SP", s.signal(&cfg.id, SignalKind::Sp), true),
        ("CV", s.signal(&cfg.id, SignalKind::Cv), false),
    ];
    let at = |t: f64| -> Option<(f64, Vec<f64>)> {
        let i = s.nearest(t)?;
        let vals = cols
            .iter()
            .map(|(_, c, is_pv)| {
                let v = c.map_or(f64::NAN, |c| s.value(c, i));
                if *is_pv {
                    pv_value(cfg, units, v)
                } else {
                    cfg.cv_span.to_percent(Eu::new(v)).get()
                }
            })
            .collect();
        Some((s.time(i), vals))
    };
    let a = app.trend.cursor_a.and_then(at);
    let b = app.trend.cursor_b.and_then(at);
    if a.is_none() && b.is_none() {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        let fmt = |name: &str, x: &(f64, Vec<f64>)| {
            let mut t = format!("{name} {}", hms(x.0));
            for ((n, _, _), v) in cols.iter().zip(&x.1) {
                t.push_str(&format!("  {n} {}", num(*v)));
            }
            t
        };
        if let Some(a) = &a {
            ui.label(RichText::new(fmt("A", a)).color(WARN).monospace());
        }
        if let Some(b) = &b {
            ui.label(RichText::new(fmt("B", b)).color(ALT).monospace());
        }
        if let (Some(a), Some(b)) = (&a, &b) {
            let mut t = format!("Δt {}", duration(b.0 - a.0));
            for ((n, _, _), (va, vb)) in cols.iter().zip(a.1.iter().zip(&b.1)) {
                t.push_str(&format!("  Δ{n} {}", num(vb - va)));
            }
            ui.label(RichText::new(t).monospace());
        }
    });
}

fn apply(app: &mut App, out: &PaneOut, first: bool) {
    if let Some((x, shift)) = out.click {
        if shift {
            app.trend.cursor_b = Some(x);
        } else {
            app.trend.cursor_a = Some(x);
        }
    }
    if out.moved {
        app.trend.follow = false;
    }
    if out.reset {
        app.trend.follow = true;
    }
    if first && let Some(b) = out.bounds {
        app.trend.visible = Some(b);
    }
}

fn single(app: &mut App, ui: &mut egui::Ui) {
    let Some(cfg) = app.selected_config().cloned() else {
        ui.label("Select a loop on the left.");
        return;
    };
    let Some(view) = view(app) else { return };
    let force = if app.trend.follow || std::mem::take(&mut app.trend.force_all) {
        Some(view)
    } else {
        None
    };
    // Data a little wider than the view so panning shows lines at once.
    let w = view.1 - view.0;
    let data = (view.0 - 0.5 * w, view.1 + 0.5 * w);
    let buckets = (ui.available_width() as usize).max(100);
    let units = app.settings.units;
    let s = &app.store;
    let unit = match units {
        Units::Eu => cfg.pv_unit.clone().unwrap_or_default(),
        Units::Percent => "%".into(),
    };
    let pvf = |v: f64| pv_value(&cfg, units, v);
    let cvf = |v: f64| cfg.cv_span.to_percent(Eu::new(v)).get();
    let pv_series = vec![
        Series {
            name: format!("PV {unit}"),
            color: PV,
            points: points(s, s.signal(&cfg.id, SignalKind::Pv), data, buckets, pvf),
            dashed: false,
        },
        Series {
            name: format!("SP {unit}"),
            color: SP,
            points: points(s, s.signal(&cfg.id, SignalKind::Sp), data, buckets, pvf),
            dashed: true,
        },
    ];
    let cv_series = vec![Series {
        name: "CV %".into(),
        color: CV,
        points: points(s, s.signal(&cfg.id, SignalKind::Cv), data, buckets, cvf),
        dashed: false,
    }];
    let mode_col = s.signal(&cfg.id, SignalKind::Mode);
    let mode_series = mode_col.map(|c| {
        let p = points(s, Some(c), data, buckets, |v| v);
        let mut steps = Vec::with_capacity(2 * p.len());
        for (i, pt) in p.iter().enumerate() {
            if i > 0 {
                steps.push([pt[0], p[i - 1][1]]);
            }
            steps.push(*pt);
        }
        vec![Series {
            name: "Mode".into(),
            color: Color32::GRAY,
            points: steps,
            dashed: false,
        }]
    });
    let cursors = (app.trend.cursor_a, app.trend.cursor_b);
    let h = ui.available_height() - 8.0;
    let mode_h = if mode_series.is_some() { 80.0 } else { 0.0 };
    let main_h = ((h - mode_h) * 0.62).max(120.0);
    let cv_h = (h - mode_h - main_h - 8.0).max(90.0);
    let markers = markers_in(app, &cfg.id, data);
    let spec = |id, height, x_axis, mode_axis| PaneSpec {
        id,
        height,
        force_x: force,
        cursors,
        mode_axis,
        x_axis,
        link: Some("trend_x"),
        interactive: true,
        auto_x: false,
        legend: true,
        markers: Vec::new(),
    };
    let mut pv_spec = spec("pv_pane", main_h, false, false);
    pv_spec.markers = markers;
    let o1 = pane(ui, &pv_spec, pv_series);
    let o2 = pane(
        ui,
        &spec("cv_pane", cv_h, mode_series.is_none(), false),
        cv_series,
    );
    let o3 = mode_series.map(|m| pane(ui, &spec("mode_pane", mode_h, true, true), m));
    apply(app, &o1, true);
    apply(app, &o2, false);
    if let Some(o) = o3 {
        apply(app, &o, false);
    }
}

fn overview(app: &mut App, ui: &mut egui::Ui) {
    let Some(view) = view(app) else { return };
    let Some(loops) = app.info().map(|i| i.loops.clone()) else {
        return;
    };
    let cols = ((ui.available_width() / 380.0).floor() as usize).max(1);
    let cell_w = ui.available_width() / cols as f32 - 8.0;
    let buckets = (cell_w as usize).max(50);
    let mut pick = None;
    // One key for every cell (a legend per cell would hide the data).
    ui.horizontal(|ui| {
        ui.colored_label(PV, "PV %");
        ui.colored_label(SP, "SP % (dashed)");
        ui.colored_label(CV, "CV %");
        ui.label(RichText::new("· click a loop name to see it alone").weak());
    });
    egui::ScrollArea::vertical().show(ui, |ui| {
        egui::Grid::new("overview")
            .num_columns(cols)
            .spacing([8.0, 8.0])
            .show(ui, |ui| {
                for (i, cfg) in loops.iter().enumerate() {
                    ui.vertical(|ui| {
                        ui.set_width(cell_w);
                        let r = ui.add(
                            egui::Label::new(RichText::new(cfg.id.to_string()).strong())
                                .sense(egui::Sense::click()),
                        );
                        if r.on_hover_text("Open this loop's trend").clicked() {
                            pick = Some(i);
                        }
                        let s = &app.store;
                        let pvf = |v: f64| cfg.pv_span.to_percent(Eu::new(v)).get();
                        let cvf = |v: f64| cfg.cv_span.to_percent(Eu::new(v)).get();
                        let series = vec![
                            Series {
                                name: "PV %".into(),
                                color: PV,
                                points: points(
                                    s,
                                    s.signal(&cfg.id, SignalKind::Pv),
                                    view,
                                    buckets,
                                    pvf,
                                ),
                                dashed: false,
                            },
                            Series {
                                name: "SP %".into(),
                                color: SP,
                                points: points(
                                    s,
                                    s.signal(&cfg.id, SignalKind::Sp),
                                    view,
                                    buckets,
                                    pvf,
                                ),
                                dashed: true,
                            },
                            Series {
                                name: "CV %".into(),
                                color: CV,
                                points: points(
                                    s,
                                    s.signal(&cfg.id, SignalKind::Cv),
                                    view,
                                    buckets,
                                    cvf,
                                ),
                                dashed: false,
                            },
                        ];
                        let id = format!("ov_{i}");
                        pane(
                            ui,
                            &PaneSpec {
                                id: &id,
                                height: 120.0,
                                force_x: Some(view),
                                cursors: (None, None),
                                mode_axis: false,
                                x_axis: true,
                                link: None,
                                interactive: false,
                                auto_x: false,
                                legend: false,
                                markers: Vec::new(),
                            },
                            series,
                        );
                    });
                    if (i + 1) % cols == 0 {
                        ui.end_row();
                    }
                }
            });
    });
    if let Some(i) = pick {
        app.selected = Some(i);
        app.trend.overview = false;
    }
}
