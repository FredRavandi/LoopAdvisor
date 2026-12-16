//! Headless UI tests: the whole window is drawn with `egui::Context::run_ui`
//! (no GPU) and the text it paints is checked.

use crate::app::{App, ChoiceKind, DRAIN_BUDGET, ModelChoice, Tab};
use crate::args::Args;
use crate::settings::Settings;
use crate::ui::{DISCLAIMER, READ_ONLY};
use crate::worker::{Row, SourceInfo, SourceKind, SourceSpec, WorkerEvent, WorkerHandle};
use crate::{analysis, io, ui};
use lt_core::config::{ControllerIdentity, LoopId, SignalId, SignalKind};
use lt_core::units::{PercentPerPercent, Seconds};
use lt_sim::process::ProcessModel;
use std::time::{Duration, Instant, UNIX_EPOCH};

fn app() -> App {
    let (io, _thread) = io::spawn(None, None, io::no_wake()).unwrap();
    let analysis = analysis::spawn(io::no_wake()).unwrap();
    let settings = Settings {
        spool: false,
        ..Settings::default()
    };
    let args = Args {
        screenshot_after: 3.0,
        ..Args::default()
    };
    let mut app = App::new(settings, io, analysis, io::no_wake(), &args);
    app.dialogs.source = false;
    app
}

fn collect(shape: &egui::Shape, out: &mut String) {
    match shape {
        egui::Shape::Text(t) => {
            out.push_str(t.galley.text());
            out.push('\n');
        }
        egui::Shape::Vec(v) => v.iter().for_each(|s| collect(s, out)),
        _ => {}
    }
}

/// Runs one frame and returns all painted text.
fn frame(ctx: &egui::Context, app: &mut App) -> String {
    app.frame_logic(ctx);
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1400.0, 900.0),
        )),
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| ui::draw(app, ui));
    // No renderer: drop the texture uploads on purpose.
    out.textures_delta.clear();
    app.frame_end();
    let mut text = String::new();
    for s in &out.shapes {
        collect(&s.shape, &mut text);
    }
    text
}

fn until(ctx: &egui::Context, app: &mut App, what: &str, done: impl Fn(&App) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !done(app) {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        frame(ctx, app);
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn badge_and_disclaimer_are_on_every_tab() {
    let ctx = egui::Context::default();
    let mut app = app();
    app.open(SourceSpec::Scenario("fopdt-basic".into()));
    until(&ctx, &mut app, "data", |a| a.store.len() > 5);
    for tab in [Tab::Trend, Tab::Model, Tab::Tune] {
        app.tab = tab;
        let text = frame(&ctx, &mut app);
        assert!(text.contains(READ_ONLY), "{tab:?}: no read-only badge");
        assert!(text.contains(DISCLAIMER), "{tab:?}: no disclaimer");
    }

    // A recommendation on the Tune tab shows the instruction's members and
    // the disclaimer banner.
    if let Some(st) = app.selected_state() {
        st.model = Some(ModelChoice {
            model: ProcessModel::Fopdt {
                k: PercentPerPercent::new(1.2),
                tau: Seconds::new(8.0),
                theta: Seconds::new(2.0),
            },
            source: "test".into(),
        });
        st.choice = ChoiceKind::Medium;
    }
    app.tab = Tab::Tune;
    app.request_tune();
    until(&ctx, &mut app, "tuning", |a| {
        a.loops.values().any(|s| s.tune.is_some())
    });
    let text = frame(&ctx, &mut app);
    assert!(
        text.contains("Cfg_PGain"),
        "no PPID members on the Tune tab"
    );
    assert_eq!(text.matches(DISCLAIMER).count(), 2, "banner and status bar");
    app.shutdown();
}

/// Opens `scenario`, fast-forwards `seconds`, gives the selected loop a model
/// and goes straight to the Tune tab (the Health tab is never visited).
fn tune_screen(
    ctx: &egui::Context,
    app: &mut App,
    scenario: &str,
    seconds: f64,
    model: ProcessModel,
) -> String {
    app.open(SourceSpec::Scenario(scenario.into()));
    until(ctx, app, "data", |a| a.store.len() > 5);
    app.command(crate::worker::WorkerCmd::FastForward(Seconds::new(seconds)));
    until(ctx, app, "fast-forward", |a| {
        a.store
            .span()
            .is_some_and(|(x, y)| y - x >= seconds - 100.0)
    });
    if let Some(st) = app.selected_state() {
        st.model = Some(ModelChoice {
            model,
            source: "test".into(),
        });
    }
    app.tab = Tab::Tune;
    app.request_tune();
    // The Tune tab starts the diagnostics itself on its first visit.
    until(ctx, app, "tuning and diagnostics", |a| {
        a.loops.values().any(|s| s.tune.is_some()) && a.health.result.is_some()
    });
    frame(ctx, app)
}

#[test]
fn tune_is_gated_by_health_even_if_health_was_never_opened() {
    let ctx = egui::Context::default();

    // A sticking valve: banner, and the proposal is not recommended.
    let mut app = app();
    let text = tune_screen(
        &ctx,
        &mut app,
        "sticky-valve",
        7200.0,
        ProcessModel::Fopdt {
            k: PercentPerPercent::new(1.0),
            tau: Seconds::new(3.0),
            theta: Seconds::new(1.0),
        },
    );
    assert!(text.contains("Fix this first"), "no gate banner:\n{text}");
    assert!(text.contains("NOT RECOMMENDED"), "{text}");
    app.shutdown();

    // A healthy loop: no banner and a plain RECOMMENDED, so the badge path
    // itself works and the absence above is the gate's doing.
    let mut app = self::app();
    let text = tune_screen(
        &ctx,
        &mut app,
        "clean-flow",
        3600.0,
        ProcessModel::Fopdt {
            k: PercentPerPercent::new(1.0),
            tau: Seconds::new(10.0),
            theta: Seconds::new(2.0),
        },
    );
    assert!(!text.contains("Fix this first"), "{text}");
    assert!(
        text.contains("RECOMMENDED") && !text.contains("NOT RECOMMENDED"),
        "{text}"
    );
    assert!(text.contains("Loop health checked"), "{text}");
    app.shutdown();
}

#[test]
fn tune_warns_when_the_outer_loop_is_tuned_before_the_inner_one() {
    let ctx = egui::Context::default();
    let mut app = app();
    app.open(SourceSpec::Scenario("cascade-slow-inner".into()));
    until(&ctx, &mut app, "data", |a| a.store.len() > 5);
    let outer = app
        .info()
        .and_then(|i| i.loops.iter().position(|l| l.id.0 == "TIC211"))
        .unwrap();
    app.selected = Some(outer);
    app.tab = Tab::Tune;
    let text = frame(&ctx, &mut app);
    assert!(text.contains("Tune the inner loop first"), "{text}");
    // Once the inner loop has a model the notice goes.
    let inner = LoopId("FIC212".into());
    let st = app.selected_state().unwrap().clone();
    app.loops.insert(inner, st);
    app.loops.get_mut(&LoopId("FIC212".into())).unwrap().model = Some(ModelChoice {
        model: ProcessModel::Fopdt {
            k: PercentPerPercent::new(1.0),
            tau: Seconds::new(20.0),
            theta: Seconds::new(3.0),
        },
        source: "test".into(),
    });
    let text = frame(&ctx, &mut app);
    assert!(!text.contains("Tune the inner loop first"), "{text}");
    app.shutdown();
}

#[test]
fn health_and_test_tabs_show_findings_and_the_checklist() {
    let ctx = egui::Context::default();
    let mut app = app();
    app.open(SourceSpec::Scenario("interacting-loops".into()));
    until(&ctx, &mut app, "data", |a| a.store.len() > 5);
    app.command(crate::worker::WorkerCmd::FastForward(Seconds::new(7200.0)));
    until(&ctx, &mut app, "fast-forward", |a| {
        a.store.span().is_some_and(|(x, y)| y - x >= 7000.0)
    });
    app.tab = Tab::Health;
    // The first visit runs the diagnostics.
    until(&ctx, &mut app, "diagnostics", |a| a.health.result.is_some());
    let text = frame(&ctx, &mut app);
    assert!(text.contains(DISCLAIMER), "no disclaimer on Health");
    assert!(text.contains("Valve stiction"), "{text}");
    assert!(text.contains("FIX THIS FIRST"), "{text}");
    assert!(text.contains("Common oscillation"), "{text}");

    // The Test tab lists the checklist and does not enable watching.
    app.tab = Tab::Test;
    let text = frame(&ctx, &mut app);
    assert!(text.contains("Operators are informed"), "{text}");
    assert!(text.contains(DISCLAIMER));
    app.shutdown();
}

fn info(columns: Vec<SignalId>) -> SourceInfo {
    SourceInfo {
        kind: SourceKind::Sim,
        name: "test".into(),
        description: String::new(),
        identity: ControllerIdentity {
            name: "t".into(),
            catalog: "t".into(),
            firmware: "t".into(),
        },
        loops: Vec::new(),
        columns,
        period: Seconds::new(0.25),
        time_range: None,
        warnings: Vec::new(),
        historian: false,
        spool: None,
        spool_id: None,
    }
}

#[test]
fn a_flood_of_rows_is_drained_within_the_budget() {
    let mut app = app();
    let cols: Vec<SignalId> = (0..40)
        .map(|i| SignalId::new(&LoopId(format!("L{i}")), SignalKind::Pv))
        .collect();
    let (cmd_tx, _cmd_rx) = crossbeam_channel::unbounded();
    let (ev_tx, ev_rx) = crossbeam_channel::unbounded();
    ev_tx
        .send(WorkerEvent::Opened(Box::new(info(cols.clone()))))
        .unwrap();
    let mut t = 0.0;
    for _ in 0..64 {
        let rows: Vec<Row> = (0..2000)
            .map(|_| {
                t += 0.25;
                Row {
                    t: Seconds::new(t),
                    utc: UNIX_EPOCH,
                    values: vec![1.0; cols.len()],
                }
            })
            .collect();
        ev_tx.send(WorkerEvent::Rows(rows)).unwrap();
    }
    app.attach_for_test(WorkerHandle::for_test(cmd_tx, ev_rx));
    let start = Instant::now();
    let done = app.drain(start + DRAIN_BUDGET);
    let took = start.elapsed();
    assert!(!done, "128 000 rows cannot all be drained in one budget");
    // One batch may overrun the budget; never the whole queue.
    assert!(
        took < DRAIN_BUDGET + Duration::from_millis(250),
        "drain took {took:?}"
    );
    assert!(app.store.len() < 128_000);
    // Later frames continue where this one stopped.
    while !app.drain(Instant::now() + DRAIN_BUDGET) {}
    assert_eq!(
        app.store.len().min(128_000) as u64 + app.store.dropped(),
        128_000
    );
}

#[test]
fn a_silent_worker_never_blocks_a_frame() {
    let ctx = egui::Context::default();
    let mut app = app();
    let (cmd_tx, _cmd_rx) = crossbeam_channel::bounded(1);
    let (_ev_tx, ev_rx) = crossbeam_channel::bounded(1);
    app.attach_for_test(WorkerHandle::for_test(cmd_tx, ev_rx));
    // Fill the command channel so that a blocking send would hang.
    app.command(crate::worker::WorkerCmd::Play);
    let start = Instant::now();
    for _ in 0..5 {
        app.command(crate::worker::WorkerCmd::Pause);
        frame(&ctx, &mut app);
    }
    assert!(start.elapsed() < Duration::from_secs(5));
}

/// egui's bundled fonts cover Latin, Greek and common symbols but not every
/// Unicode character; a missing one is drawn as an empty box. This checks
/// every non-ASCII character in the strings of the application's source.
#[test]
fn every_character_in_the_ui_has_a_glyph() {
    const SOURCES: [&str; 11] = [
        include_str!("analysis.rs"),
        include_str!("app.rs"),
        include_str!("files.rs"),
        include_str!("io.rs"),
        include_str!("plot.rs"),
        include_str!("worker.rs"),
        include_str!("ui/mod.rs"),
        include_str!("ui/trend.rs"),
        include_str!("ui/model.rs"),
        include_str!("ui/tune.rs"),
        include_str!("ui/dialogs.rs"),
    ];
    let ctx = egui::Context::default();
    let mut app = app();
    frame(&ctx, &mut app);
    let mut chars: Vec<char> = SOURCES
        .iter()
        .flat_map(|src| src.lines())
        .map(|line| line.split("//").next().unwrap_or(""))
        .flat_map(str::chars)
        .filter(|c| !c.is_ascii())
        .collect();
    chars.sort_unstable();
    chars.dedup();
    assert!(!chars.is_empty(), "the scan found no characters at all");
    let missing: Vec<char> = ctx.fonts_mut(|f| {
        chars
            .iter()
            .copied()
            .filter(|c| {
                !f.has_glyph(&egui::FontId::proportional(14.0), *c)
                    || !f.has_glyph(&egui::FontId::monospace(14.0), *c)
            })
            .collect()
    });
    assert!(missing.is_empty(), "no glyph for {missing:?}");
}

#[test]
fn live_status_and_alarm_banner() {
    use crate::live::LiveStatus;
    use lt_core::config::{ConnectionStatus, SourceDiagnostics};
    use lt_core::events::{DenyReason, ProxyAlarm};
    let ctx = egui::Context::default();
    let mut app = app();
    let (cmd_tx, _cmd_rx) = crossbeam_channel::unbounded();
    let (ev_tx, ev_rx) = crossbeam_channel::unbounded();
    app.attach_for_test(WorkerHandle::for_test(cmd_tx, ev_rx));
    let mut i = info(Vec::new());
    i.kind = SourceKind::Live;
    ev_tx.send(WorkerEvent::Opened(Box::new(i))).unwrap();
    ev_tx
        .send(WorkerEvent::Live(Box::new(LiveStatus {
            status: ConnectionStatus::Connected,
            diagnostics: Some(SourceDiagnostics {
                requests_allowed: 42,
                ..SourceDiagnostics::default()
            }),
            dropped_rows: 0,
            last_error: None,
            late_polls: 0,
        })))
        .unwrap();
    frame(&ctx, &mut app);
    let text = frame(&ctx, &mut app);
    assert!(text.contains("proxy 42 allowed · 0 denied"), "{text}");
    assert!(text.contains("Live"));

    let alarm = ProxyAlarm {
        time: UNIX_EPOCH,
        controller: "10.0.0.5 path 1,0".into(),
        reason: DenyReason::CipService {
            class: None,
            service: 0x4D,
        },
        frame_hex_prefix: "6F00".into(),
    };
    ev_tx.send(WorkerEvent::Alarm(Box::new(alarm))).unwrap();
    frame(&ctx, &mut app);
    let text = frame(&ctx, &mut app);
    assert!(text.contains("CIP proxy alarm on 10.0.0.5"), "{text}");
    assert!(text.contains("Acknowledge"));
    assert!(text.contains("PROXY ALARM"));
    app.alarm.as_mut().unwrap().acknowledged = true;
    let text = frame(&ctx, &mut app);
    assert!(!text.contains("Acknowledge"));
    // The badge stays until the next connection.
    assert!(text.contains("PROXY ALARM"));
    app.shutdown();
}
