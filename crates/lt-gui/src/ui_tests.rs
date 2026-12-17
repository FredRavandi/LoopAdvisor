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
    let (io, _thread) = io::spawn(None, None, None, io::no_wake()).unwrap();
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
    // The status bar carries the disclaimer on every tab. The tabs that
    // show or lead to a recommendation also carry the banner, so the text
    // appears twice there. `contains` alone would pass on the status bar.
    for tab in Tab::ALL.map(|(t, _, _)| t) {
        app.tab = tab;
        let text = frame(&ctx, &mut app);
        assert!(text.contains(READ_ONLY), "{tab:?}: no read-only badge");
        if tab == Tab::Help {
            // Help recommends nothing, so it has no banner. The status bar
            // still carries the sentence (and the overview page repeats it).
            assert!(
                text.contains(DISCLAIMER),
                "Help: the status bar lost the disclaimer"
            );
            continue;
        }
        let banner = !matches!(tab, Tab::Trend | Tab::Model);
        assert_eq!(
            text.matches(DISCLAIMER).count(),
            if banner { 2 } else { 1 },
            "{tab:?}: disclaimer count"
        );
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
            window: None,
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
            window: None,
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
        window: None,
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
    const SOURCES: [&str; 18] = [
        include_str!("analysis.rs"),
        include_str!("saved.rs"),
        include_str!("ui/connect.rs"),
        include_str!("ui/health.rs"),
        include_str!("ui/help.rs"),
        include_str!("ui/report.rs"),
        include_str!("ui/test.rs"),
        include_str!("ui/verify.rs"),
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
    // The Help pages are prose, not code: every character counts, and the
    // pages are drawn in both fonts (body text and code spans).
    chars.extend(
        crate::help_doc::PAGE_SOURCES
            .iter()
            .flat_map(|(_, src)| src.chars())
            .filter(|c| !c.is_ascii()),
    );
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
fn the_help_tab_opens_the_page_of_the_tab_it_was_opened_from() {
    let ctx = egui::Context::default();
    let mut app = app();
    app.open(SourceSpec::Scenario("fopdt-basic".into()));
    until(&ctx, &mut app, "data", |a| a.store.len() > 5);
    // Every working tab offers the button; Help offers the way back.
    for (tab, _, _) in Tab::ALL {
        app.tab = tab;
        let text = frame(&ctx, &mut app);
        let want = if tab == Tab::Help {
            "Back"
        } else {
            "? Help on this tab"
        };
        assert!(text.contains(want), "{tab:?}: no '{want}' button");
    }
    // F1 and the button go to the page that explains the tab, and back.
    for (tab, _, _) in Tab::ALL {
        if tab == Tab::Help {
            continue;
        }
        app.tab = tab;
        app.toggle_help();
        assert_eq!(app.tab, Tab::Help);
        assert_eq!(app.help.pages[app.help.page].id, tab.help_page());
        let text = frame(&ctx, &mut app);
        assert!(text.contains("Contents"), "{tab:?}: no contents list");
        app.toggle_help();
        assert_eq!(app.tab, tab, "{tab:?}: Back did not return");
    }
    // Every working tab's page exists.
    for (tab, _, _) in Tab::ALL {
        assert!(
            app.help.index_of(tab.help_page()).is_some(),
            "{tab:?}: no Help page '{}'",
            tab.help_page()
        );
    }
}

#[test]
fn the_working_tabs_carry_no_help_text_but_keep_their_safety_lines() {
    let ctx = egui::Context::default();
    let mut app = app();
    app.open(SourceSpec::Scenario("fopdt-basic".into()));
    until(&ctx, &mut app, "data", |a| a.store.len() > 5);
    // Sentences of the old collapsed help sections, and their headings.
    const GONE: [&str; 10] = [
        "Help: choosing and reading a model",
        "Help: reading a recommendation",
        "Help: loop health checks",
        "Help: running a step test",
        "Help: verifying a change",
        "Help: the report and the analysis file",
        "Four model shapes are tried",
        "Slow, Medium and Fast are lambda tunings",
        "Wait until the PV has settled",
        "Reports and exports are logged in the audit log",
    ];
    for (tab, _, _) in Tab::ALL {
        if tab == Tab::Help {
            continue;
        }
        app.tab = tab;
        let text = frame(&ctx, &mut app);
        for gone in GONE {
            assert!(!text.contains(gone), "{tab:?} still shows '{gone}'");
        }
        // The safety statements of CLAUDE.md section 1.3 stay on the screen.
        assert!(text.contains(READ_ONLY), "{tab:?}: no read-only badge");
        assert!(text.contains(DISCLAIMER), "{tab:?}: no advisory line");
    }
    app.tab = Tab::Test;
    let text = frame(&ctx, &mut app);
    assert!(
        text.contains("does not move anything"),
        "the Test tab lost its statement that it moves nothing"
    );
    // The working tabs are not the place for help: no tab paints more than
    // a screenful of explanation outside its data.
    for (tab, _, _) in Tab::ALL {
        if tab == Tab::Help {
            continue;
        }
        app.tab = tab;
        let text = frame(&ctx, &mut app);
        let longest = text.lines().map(str::len).max().unwrap_or(0);
        assert!(longest < 260, "{tab:?}: a line of {longest} characters");
    }
}

#[test]
fn every_help_page_draws_and_its_title_is_painted() {
    let ctx = egui::Context::default();
    let mut app = app();
    app.tab = Tab::Help;
    for i in 0..app.help.pages.len() {
        app.help.page = i;
        app.request_help_images();
        let text = frame(&ctx, &mut app);
        let title = app.help.pages[i].title;
        assert!(text.contains(title), "page '{title}' did not draw");
        assert!(
            !text.contains("not written yet") || app.help.pages[i].id != "overview",
            "overview is a stub"
        );
    }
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

fn temp_dir(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("loopadvisor-gui-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn a_gain_change_is_detected_verified_and_reported() {
    let ctx = egui::Context::default();
    let dir = temp_dir("verify");
    let mut app = app();
    app.settings.data_dir = Some(dir.clone());
    app.open(SourceSpec::Scenario("retune".into()));
    until(&ctx, &mut app, "data", |a| a.store.len() > 5);
    app.command(crate::worker::WorkerCmd::FastForward(Seconds::new(2300.0)));
    until(&ctx, &mut app, "the first part", |a| {
        a.store.span().is_some_and(|(_, y)| y >= 2290.0)
    });
    // The model the scenario was built with, so the verdict is about the
    // gains and not about identification.
    if let Some(st) = app.selected_state() {
        st.model = Some(ModelChoice {
            model: ProcessModel::Fopdt {
                k: PercentPerPercent::new(1.0),
                tau: Seconds::new(10.0),
                theta: Seconds::new(2.0),
            },
            source: "test".into(),
            window: None,
        });
        st.y0 = 50.0;
        st.u0 = 50.0;
    }
    app.tab = Tab::Tune;
    app.request_tune();
    until(&ctx, &mut app, "tuning", |a| {
        a.loops.values().any(|s| s.tune.is_some())
    });

    // Before the record, the Verify tab says what to do.
    app.tab = Tab::Verify;
    let text = frame(&ctx, &mut app);
    assert!(text.contains("Nothing recorded"), "{text}");
    assert_eq!(text.matches(DISCLAIMER).count(), 2, "banner and status bar");

    app.record_before();
    assert!(app.selected_state().unwrap().before.is_some());
    let text = frame(&ctx, &mut app);
    assert!(
        text.contains("Waiting for the simulated controller"),
        "{text}"
    );

    // Run past the gain change at 2400 s and the setpoint step at 3000 s.
    app.command(crate::worker::WorkerCmd::FastForward(Seconds::new(1700.0)));
    until(&ctx, &mut app, "the gain change", |a| {
        a.loops.values().any(|s| s.applied.is_some())
    });
    let applied = app.selected_state().unwrap().applied.unwrap();
    assert_eq!(applied.how, lt_report::verify::HowApplied::Detected);
    assert!(
        (2399.0..2406.0).contains(&applied.at),
        "detected at {}",
        applied.at
    );
    until(&ctx, &mut app, "the later setpoint steps", |a| {
        a.store.span().is_some_and(|(_, y)| y >= 3500.0)
    });
    // The tab runs a check by itself as soon as the gains are known, which
    // may be before the later steps have been read. Ask again now that the
    // whole response is in the buffer, so the result does not depend on how
    // many rows one frame drains.
    if let Some(st) = app.selected_state() {
        st.verify = None;
        st.verify_error = None;
    }
    app.request_verify();
    until(&ctx, &mut app, "verification", |a| {
        a.loops.values().any(|s| s.verify.is_some())
    });
    let text = frame(&ctx, &mut app);
    assert!(text.contains("As predicted"), "{text}");
    assert!(text.contains("detected from the controller"), "{text}");
    assert_eq!(text.matches(DISCLAIMER).count(), 2, "banner and status bar");
    // The KPI table is below the first screen: check the data behind it.
    let v = app.loops.values().find_map(|s| s.verify.clone()).unwrap();
    assert!(v.rows.len() >= 8, "{:?}", v.rows);
    let both = v
        .rows
        .iter()
        .filter(|r| r.before.is_some() && r.after.is_some())
        .count();
    assert!(both >= 5, "{:?}", v.rows);

    // The report.
    app.tab = Tab::Report;
    let text = frame(&ctx, &mut app);
    assert!(text.contains("Verification"), "{text}");
    assert_eq!(text.matches(DISCLAIMER).count(), 2, "banner and status bar");
    app.report.xlsx = true;
    app.request_report();
    until(&ctx, &mut app, "the report", |a| a.report.last.is_some());
    let out = app.report.last.clone().unwrap();
    let html = std::fs::read_to_string(&out.html).unwrap();
    assert!(html.contains(DISCLAIMER));
    assert!(html.contains("As predicted"));
    assert!(out.csv.exists());
    assert!(out.xlsx.as_ref().is_some_and(|p| p.exists()));
    let exe = std::fs::read_to_string(dir.join("audit.jsonl")).unwrap();
    assert_eq!(
        exe.lines().filter(|l| l.contains("\"export\"")).count(),
        3,
        "{exe}"
    );
    assert!(exe.contains(&out.html_sha256), "{exe}");
    app.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_analysis_file_is_saved_next_to_the_session_and_restored_on_open() {
    let ctx = egui::Context::default();
    let dir = temp_dir("analysis");
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/replay");
    for f in ["basic.csv", "basic.meta.json"] {
        std::fs::copy(src.join(f), dir.join(f)).unwrap();
    }
    let session = dir.join("basic.csv");
    let mut app = app();
    app.open(SourceSpec::Session(session.clone()));
    until(&ctx, &mut app, "data", |a| a.store.len() >= 5);
    assert_eq!(
        app.analysis_path(),
        Some(dir.join("basic.analysis.json")),
        "next to the session"
    );
    if let Some(st) = app.selected_state() {
        st.notes = "checked with the operator <b>".into();
        st.choice = ChoiceKind::Fast;
        st.manual = [3.0, 20.0, 0.0];
    }
    app.save_analysis();
    let path = dir.join("basic.analysis.json");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !path.exists() {
        assert!(Instant::now() < deadline, "analysis file not written");
        frame(&ctx, &mut app);
        std::thread::sleep(Duration::from_millis(10));
    }
    // Wait for the write to finish before reading it back.
    std::thread::sleep(Duration::from_millis(200));
    app.close_source();
    assert!(app.loops.is_empty());

    app.open(SourceSpec::Session(session));
    until(&ctx, &mut app, "the restored analysis", |a| {
        a.loops.values().any(|s| s.notes.contains("operator"))
    });
    let st = app.loops.values().next().unwrap();
    assert_eq!(st.notes, "checked with the operator <b>");
    assert_eq!(st.choice, ChoiceKind::Fast);
    assert_eq!(st.manual, [3.0, 20.0, 0.0]);
    app.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_feedforward_view_needs_a_measured_disturbance_and_gives_a_design() {
    let ctx = egui::Context::default();
    let model = || ProcessModel::Fopdt {
        k: PercentPerPercent::new(1.0),
        tau: Seconds::new(10.0),
        theta: Seconds::new(2.0),
    };

    // No disturbance in the data: no feedforward choice on the Tune tab.
    let mut app = self::app();
    let text = tune_screen(&ctx, &mut app, "clean-flow", 3600.0, model());
    assert!(!text.contains("Feedback gains"), "{text}");
    app.shutdown();

    // With one, the view appears; the design needs a choice of signal.
    let mut app = self::app();
    let text = tune_screen(&ctx, &mut app, "ff-disturbance", 3700.0, model());
    assert!(text.contains("Feedback gains") && text.contains("Feedforward"));
    let cfg = app.selected_config().cloned().unwrap();
    let cands = app.dv_candidates(&cfg);
    assert_eq!(cands.len(), 1, "{cands:?}");
    assert_eq!(cands[0].id.to_string(), "FIC210.dv");
    app.request_feedforward();
    assert!(
        app.selected_state().unwrap().ff_error.is_some(),
        "no disturbance chosen yet"
    );
    app.set_dv(&cands[0]);
    app.selected_state().unwrap().ff_view = true;
    app.request_feedforward();
    until(&ctx, &mut app, "the feedforward design", |a| {
        a.loops
            .values()
            .any(|s| s.ff.is_some() || s.ff_error.is_some())
    });
    let st = app.selected_state().unwrap();
    assert!(st.ff_error.is_none(), "{:?}", st.ff_error);
    let g = st.ff.as_ref().unwrap().design.gain.get();
    assert!((g + 0.8).abs() < 0.2, "gain {g}");
    let st = app.selected_state().unwrap();
    assert!(
        st.ff
            .as_ref()
            .unwrap()
            .steps
            .iter()
            .any(|s| s.contains("Inp_FF"))
    );
    let text = frame(&ctx, &mut app);
    for needle in ["Gain Kff", "Lead", "Lag", "What to build", "CONFIDENCE"] {
        assert!(text.contains(needle), "missing '{needle}':\n{text}");
    }
    // The Tune tab banner and the status bar, nothing more.
    assert_eq!(text.matches(DISCLAIMER).count(), 2);

    // A design is for the model it was made with: another model hides it and
    // keeps it out of the report; the same model brings it back.
    let original = app.selected_state().unwrap().model.clone();
    app.selected_state().unwrap().model = Some(ModelChoice {
        model: ProcessModel::Fopdt {
            k: PercentPerPercent::new(1.0),
            tau: Seconds::new(20.0),
            theta: Seconds::new(2.0),
        },
        source: "changed".into(),
        window: None,
    });
    assert!(app.selected_state().unwrap().ff_fresh().is_none());
    let text = frame(&ctx, &mut app);
    assert!(text.contains("Design again"), "{text}");
    assert!(!text.contains("Gain Kff"), "{text}");
    app.selected_state().unwrap().model = original;
    assert!(app.selected_state().unwrap().ff_fresh().is_some());
    app.shutdown();
}
