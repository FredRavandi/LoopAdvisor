//! Application state and the per-frame logic: draining worker channels
//! within a time budget, keyboard shortcuts, and the demo, benchmark and
//! screenshot automation. Drawing lives in [`crate::ui`].
//!
//! The UI thread never blocks: it only uses `try_recv` and unbounded or
//! non-blocking sends (`cargo xtask check-ui-nonblocking` checks this file
//! and `ui/`).

use crate::analysis::{
    self, Analysis, AnalysisEvent, DiagJob, DiagLoop, FeedforwardJob, FeedforwardResult,
    HealthResult, IdentJob, Method, ModelResult, Structure, TuneChoice, TuneJob, TuneResult,
    VerifyJob, VerifyOutput,
};
use crate::args::{Args, StartDialog, StartTab};
use crate::files::{self, Detected, FileReply, Pick};
use crate::help_doc;
use crate::io::{IoCmd, IoEvent, IoHandle};
use crate::settings::Settings;
use crate::store::Store;
use crate::worker::{
    self, PlayState, SourceInfo, SourceKind, SourceSpec, Wake, WorkerCmd, WorkerEvent, WorkerHandle,
};
use crossbeam_channel::{Receiver, Sender, unbounded};
use lt_core::config::{LoopConfig, LoopId, LoopKind, SignalId, SignalKind};
use lt_core::session::SessionMeta;
use lt_core::span::EuSpan;
use lt_core::time::format_utc;
use lt_core::units::{Eu, Percent, Seconds};
use lt_report::analysis_file::{self, AnalysisFile};
use lt_report::report::build::{Job as ReportJob, utc_text, windows_user};
use lt_report::report::{Meta, Outputs, ReportData, Row as ReportRow};
use lt_report::verify::{AppliedRecord, BeforeRecord, HowApplied, Window};
use lt_sim::controller::IdealGains;
use lt_sim::process::ProcessModel;
use lt_tuning::envelope::ModelErrors;
use lt_tuning::feedforward::FeedforwardOptions;
use lt_tuning::presets;
use lt_tuning::rules::Rule;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

/// Longest the UI spends draining channels in one frame.
pub const DRAIN_BUDGET: Duration = Duration::from_millis(4);

/// Frames longer than this are logged.
const SLOW_FRAME: Duration = Duration::from_millis(100);

/// Tabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    /// Trends.
    Trend,
    /// Model identification.
    Model,
    /// Tuning.
    Tune,
    /// Loop health.
    Health,
    /// Guided step tests.
    Test,
    /// Verification after a change.
    Verify,
    /// Reports.
    Report,
    /// Help pages.
    Help,
}

impl Tab {
    /// The Help page that explains this tab.
    pub fn help_page(self) -> &'static str {
        match self {
            Tab::Trend => "trend",
            Tab::Model => "model",
            Tab::Tune => "tune",
            Tab::Health => "health",
            Tab::Test => "test",
            Tab::Verify => "verify",
            Tab::Report => "report",
            Tab::Help => "overview",
        }
    }

    /// Tabs in display order with their availability note.
    pub const ALL: [(Tab, &'static str, Option<&'static str>); 8] = [
        (Tab::Trend, "Trend", None),
        (Tab::Model, "Model", None),
        (Tab::Tune, "Tune", None),
        (Tab::Health, "Health", None),
        (Tab::Test, "Test", None),
        (Tab::Verify, "Verify", None),
        (Tab::Report, "Report", None),
        (Tab::Help, "Help", None),
    ];
}

/// A picture of the Help pages.
#[derive(Clone)]
pub enum HelpImage {
    /// Being decoded by the I/O worker.
    Waiting,
    /// Decoded; the texture is made on the next frame.
    Decoded(egui::ColorImage),
    /// On the screen's texture memory.
    Ready(egui::TextureHandle),
    /// Why it cannot be shown.
    Failed(String),
}

/// Help tab state.
pub struct HelpState {
    /// The pages, parsed once.
    pub pages: Vec<help_doc::Page>,
    /// The page shown.
    pub page: usize,
    /// The tab the Help button or F1 was pressed on.
    pub came_from: Option<Tab>,
    /// Pictures by name, decoded as pages need them.
    pub images: HashMap<String, HelpImage>,
}

impl HelpState {
    fn new() -> Self {
        Self {
            pages: help_doc::load(),
            page: 0,
            came_from: None,
            images: HashMap::new(),
        }
    }

    /// The index of page `id`.
    pub fn index_of(&self, id: &str) -> Option<usize> {
        self.pages.iter().position(|p| p.id == id)
    }
}

/// When a screenshot is taken and whether it has been.
#[derive(Debug, Clone)]
struct ShotPlan {
    path: PathBuf,
    /// Least seconds since start.
    after: f64,
    /// Give up after this many seconds.
    timeout: f64,
    sent: bool,
    /// When the demo or the data first allowed the shot.
    ready_at: Option<Instant>,
}

/// Set when a screenshot gave up waiting; `main` then exits with an error.
pub static SCREENSHOT_TIMED_OUT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// How long the screen stays unchanged before a screenshot, so that plots
/// and tables have been drawn with the final data.
const SHOT_SETTLE: Duration = Duration::from_millis(1500);

/// The open source.
pub struct Active {
    /// What was opened.
    pub spec: SourceSpec,
    /// Worker.
    pub handle: WorkerHandle,
    /// Set once the worker reports it.
    pub info: Option<SourceInfo>,
    /// Playback state.
    pub play: Option<PlayState>,
    /// A recording reached its end.
    pub finished: bool,
    /// Rows received.
    pub rows: u64,
    /// Live source: connection state and counters.
    pub live: Option<crate::live::LiveStatus>,
}

/// A CIP proxy alarm and whether the user has acknowledged it.
#[derive(Debug, Clone)]
pub struct AlarmState {
    /// The alarm.
    pub alarm: lt_core::events::ProxyAlarm,
    /// The user pressed Acknowledge.
    pub acknowledged: bool,
}

/// Most event markers kept.
pub const MAX_MARKERS: usize = 5000;

/// Trend view state.
#[derive(Debug, Clone)]
pub struct TrendView {
    /// Keep the latest data in view.
    pub follow: bool,
    /// Width of the view while following, seconds.
    pub window_s: f64,
    /// Visible x range reported by the plot last frame.
    pub visible: Option<(f64, f64)>,
    /// Cursor A, source seconds.
    pub cursor_a: Option<f64>,
    /// Cursor B, source seconds.
    pub cursor_b: Option<f64>,
    /// Show every loop in a grid (in % of span).
    pub overview: bool,
    /// Set the view to `visible` once (the "All" button).
    pub force_all: bool,
    /// Replay position while the seek slider is dragged.
    pub seek: Option<f64>,
}

impl TrendView {
    fn new(window_s: f64) -> Self {
        Self {
            follow: true,
            window_s,
            visible: None,
            cursor_a: None,
            cursor_b: None,
            overview: false,
            force_all: false,
            seek: None,
        }
    }

    /// The A–B selection, ordered, if both cursors are set.
    pub fn selection(&self) -> Option<(f64, f64)> {
        match (self.cursor_a, self.cursor_b) {
            (Some(a), Some(b)) if (a - b).abs() > 0.0 => Some((a.min(b), a.max(b))),
            _ => None,
        }
    }
}

/// How the tuning target is chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChoiceKind {
    /// Slow preset.
    Slow,
    /// Medium preset.
    Medium,
    /// Fast preset.
    Fast,
    /// A named rule.
    Rule,
    /// Current gains.
    Current,
    /// Gains typed in.
    Manual,
}

/// The model used for tuning and where it came from.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelChoice {
    /// Model in % of span and seconds.
    pub model: ProcessModel,
    /// Where it came from.
    pub source: String,
    /// The source-time window it was identified from (`None` if typed in).
    pub window: Option<(f64, f64)>,
}

/// Per-loop analysis state.
#[derive(Debug, Clone)]
pub struct LoopState {
    /// Identification window, source seconds.
    pub window: Option<(f64, f64)>,
    /// Method.
    pub method: Method,
    /// Structure.
    pub structure: Structure,
    /// Running identification.
    pub ident_pending: Option<(u64, Instant)>,
    /// Last identification.
    pub ident: Option<Box<ModelResult>>,
    /// Last identification error.
    pub ident_error: Option<String>,
    /// Fit shown.
    pub fit: usize,
    /// Model for tuning.
    pub model: Option<ModelChoice>,
    /// Operating point PV, % of span.
    pub y0: f64,
    /// Operating point CV, % of span.
    pub u0: f64,
    /// Tuning choice.
    pub choice: ChoiceKind,
    /// Rule for [`ChoiceKind::Rule`].
    pub rule: Rule,
    /// λ for tunable rules, seconds (`None` = medium preset value).
    pub lambda: Option<f64>,
    /// Manual gains: Kc, Ti seconds (0 = off), Td seconds.
    pub manual: [f64; 3],
    /// Running tune.
    pub tune_pending: Option<u64>,
    /// Last tune.
    pub tune: Option<Box<TuneResult>>,
    /// Last tune error.
    pub tune_error: Option<String>,
    /// Test tab: checklist ticks ([`lt_diag::step_test::CHECKLIST`]).
    pub checklist: [bool; 5],
    /// Test tab: kind chosen by hand; `None` follows the loop's mode.
    pub test_kind: Option<lt_diag::step_test::TestKind>,
    /// Test tab: safe range for the moved value, % of span.
    pub safe: [f64; 2],
    /// Test tab: source time at which the engineer armed start detection.
    pub armed_at: Option<f64>,
    /// Test tab: the detected step (source time, description).
    pub step_at: Option<(f64, String)>,
    /// Test tab: models kept from earlier tests, with a label.
    pub tests: Vec<(String, ProcessModel)>,
    /// Verify tab: what was stored before the change.
    pub before: Option<BeforeRecord>,
    /// Verify tab: the gains applied.
    pub applied: Option<AppliedRecord>,
    /// Verify tab: gains typed in, in the instruction's member units.
    pub applied_input: [f64; 3],
    /// Verify tab: source time from which the typed gains apply.
    pub applied_at: f64,
    /// Verify tab: running verification.
    pub verify_pending: Option<(u64, Instant)>,
    /// Verify tab: last verification.
    pub verify: Option<Box<VerifyOutput>>,
    /// Verify tab: last error.
    pub verify_error: Option<String>,
    /// Report tab: the engineer's notes.
    pub notes: String,
    /// Tune tab: show the feedforward view instead of the feedback gains.
    pub ff_view: bool,
    /// Feedforward: the measured disturbance chosen.
    pub ff_dv: Option<SignalId>,
    /// Feedforward: span of the disturbance in its own units.
    pub ff_span: [f64; 2],
    /// Feedforward: unit label of the disturbance.
    pub ff_unit: String,
    /// Feedforward: use the A–B selection instead of the recent buffer.
    pub ff_selection_only: bool,
    /// Feedforward: running design.
    pub ff_pending: Option<(u64, Instant)>,
    /// Feedforward: last design.
    pub ff: Option<Box<FeedforwardResult>>,
    /// Feedforward: last error.
    pub ff_error: Option<String>,
}

/// A signal that can be the measured disturbance of a loop.
#[derive(Debug, Clone, PartialEq)]
pub struct DvCandidate {
    /// The signal.
    pub id: SignalId,
    /// Its span, in its own units: the PV span of another loop, or 0 to 100.
    pub span: [f64; 2],
    /// Its unit label.
    pub unit: String,
}

/// Longest stretch of the trend buffer given to the feedforward advisor,
/// seconds.
pub const FF_MAX_S: f64 = 4.0 * 3600.0;

impl LoopState {
    /// The feedforward design, if it was made for the model and operating
    /// point now in use. A design for another model is not shown and not
    /// reported.
    pub fn ff_fresh(&self) -> Option<&FeedforwardResult> {
        let f = self.ff.as_deref()?;
        let m = self.model.as_ref()?;
        (f.process == m.model && f.y0 == self.y0 && f.u0 == self.u0).then_some(f)
    }

    pub(crate) fn new(cfg: &LoopConfig) -> Self {
        let manual = cfg
            .controller
            .and_then(|s| analysis::current_gains(&s).ok())
            .map_or([1.0, 60.0, 0.0], |g| {
                [g.kc.get(), g.ti.map_or(0.0, |t| t.get()), g.td.get()]
            });
        Self {
            window: None,
            method: Method::Auto,
            structure: Structure::Auto,
            ident_pending: None,
            ident: None,
            ident_error: None,
            fit: 0,
            model: None,
            y0: 50.0,
            u0: 50.0,
            choice: ChoiceKind::Medium,
            rule: Rule::LambdaPi,
            lambda: None,
            manual,
            tune_pending: None,
            tune: None,
            tune_error: None,
            checklist: [false; 5],
            test_kind: None,
            safe: cfg
                .controller
                .map_or([0.0, 100.0], |c| [c.cv_lo.get(), c.cv_hi.get()]),
            armed_at: None,
            step_at: None,
            tests: Vec::new(),
            before: None,
            applied: None,
            applied_input: [0.0; 3],
            applied_at: 0.0,
            verify_pending: None,
            verify: None,
            verify_error: None,
            notes: String::new(),
            ff_view: false,
            ff_dv: None,
            ff_span: [0.0, 100.0],
            ff_unit: "%".into(),
            ff_selection_only: false,
            ff_pending: None,
            ff: None,
            ff_error: None,
        }
    }
}

/// Length of the data stored as "before" when no A–B selection is set,
/// seconds.
pub const BEFORE_DEFAULT_S: f64 = 3600.0;

/// Report tab state.
#[derive(Debug, Clone, Default)]
pub struct ReportState {
    /// Also write the workbook.
    pub xlsx: bool,
    /// A report is being written.
    pub pending: bool,
    /// The files of the last report.
    pub last: Option<Outputs>,
    /// Why the last report failed.
    pub error: Option<String>,
    /// The analysis file last saved or loaded.
    pub analysis_file: Option<PathBuf>,
}

/// Longest stretch of the trend buffer given to the diagnostics, seconds.
/// Four hours hold 100 periods of a 144 s oscillation, enough for the
/// bicoherence test, and keep the copy out of the buffer small.
pub const HEALTH_MAX_S: f64 = 4.0 * 3600.0;

/// How often the diagnostics re-run on a live source.
pub const HEALTH_REFRESH: Duration = Duration::from_secs(60);

/// Health tab state.
#[derive(Debug, Clone, Default)]
pub struct HealthState {
    /// Running job and when it started.
    pub pending: Option<(u64, Instant)>,
    /// Last result.
    pub result: Option<Box<HealthResult>>,
    /// Last error.
    pub error: Option<String>,
    /// When the last job was sent.
    pub last_run: Option<Instant>,
    /// Analyse the A–B selection instead of the whole buffer.
    pub selection_only: bool,
}

impl HealthState {
    /// The result for one loop, if it was analysed.
    pub fn loop_health(&self, id: &LoopId) -> Option<&lt_diag::LoopHealth> {
        self.result
            .as_ref()?
            .report
            .loops
            .iter()
            .find(|l| &l.id == id)
    }
}

/// A status message.
#[derive(Debug, Clone)]
pub struct Message {
    /// Text.
    pub text: String,
    /// It reports a failure.
    pub error: bool,
    /// When.
    pub at: Instant,
}

/// Dialog state.
#[derive(Debug, Clone, Default)]
pub struct Dialogs {
    /// Source dialog open.
    pub source: bool,
    /// Path typed in the source dialog.
    pub path: String,
    /// Simple CSV import form.
    pub import: Option<ImportForm>,
    /// Settings dialog open, with the values being edited.
    pub settings: Option<Settings>,
    /// About dialog open.
    pub about: bool,
    /// Connect dialog, with the values being edited.
    pub connect: Option<crate::ui::ConnectForm>,
}

/// The simple CSV import form.
#[derive(Debug, Clone, PartialEq)]
pub struct ImportForm {
    /// File.
    pub path: PathBuf,
    /// Header names.
    pub header: Vec<String>,
    /// Loop name.
    pub loop_id: String,
    /// Instruction.
    pub kind: LoopKind,
    /// Gain form.
    pub form: lt_core::config::EquationForm,
    /// Action.
    pub action: lt_core::config::ControlAction,
    /// PV span.
    pub pv_lo: f64,
    /// PV span.
    pub pv_hi: f64,
    /// PV unit.
    pub pv_unit: String,
    /// CV span.
    pub cv_lo: f64,
    /// CV span.
    pub cv_hi: f64,
    /// Update period, seconds.
    pub period: f64,
    /// Current gains are known.
    pub has_gains: bool,
    /// Gains in the instruction's members' units.
    pub gains: [f64; 3],
}

impl ImportForm {
    /// A form with defaults for `path`.
    pub fn new(path: PathBuf, header: Vec<String>) -> Self {
        let stem = path
            .file_stem()
            .map_or_else(|| "LOOP".into(), |s| s.to_string_lossy().into_owned());
        Self {
            path,
            header,
            loop_id: stem,
            kind: LoopKind::Ppid,
            form: lt_core::config::EquationForm::Dependent,
            action: lt_core::config::ControlAction::Reverse,
            pv_lo: 0.0,
            pv_hi: 100.0,
            pv_unit: String::new(),
            cv_lo: 0.0,
            cv_hi: 100.0,
            period: 1.0,
            has_gains: false,
            gains: [1.0, 1.0, 0.0],
        }
    }
}

/// Frame-time statistics (CPU time of `logic` + `ui`).
#[derive(Debug, Clone, Default)]
pub struct FrameStats {
    recent: VecDeque<f64>,
    /// Every frame of a benchmark, seconds.
    pub all: Vec<f64>,
    /// Record into `all`.
    pub recording: bool,
}

impl FrameStats {
    fn push(&mut self, s: f64) {
        if self.recent.len() >= 240 {
            self.recent.pop_front();
        }
        self.recent.push_back(s);
        if self.recording {
            self.all.push(s);
        }
    }

    /// 95th percentile of recent frames, seconds.
    pub fn p95(&self) -> f64 {
        percentile(self.recent.iter().copied().collect(), 0.95)
    }
}

/// The `q` quantile (nearest rank) of `v`.
pub fn percentile(mut v: Vec<f64>, q: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f64::total_cmp);
    let i = ((q * v.len() as f64).ceil() as usize).clamp(1, v.len()) - 1;
    v[i]
}

/// Steps of the `--demo` automation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DemoStep {
    WaitOpen,
    WaitData,
    WaitModel,
    WaitTune,
    /// Verify and Report tabs: running on until the gains change.
    WaitChange,
    /// Verify and Report tabs: waiting for the verification.
    WaitVerify,
    /// Feedforward view: waiting for the design.
    WaitFeedforward,
    Done,
}

/// Phases of the `--bench` run (plan M2 §7.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BenchPhase {
    /// Waiting for the source's first rows.
    Open,
    /// Fast-forwarding until the trend buffer holds its full span.
    Fill,
    /// Real time, all-loop overview, no forced repaints: the idle repaint
    /// rate and frame cost.
    Idle,
    /// Real time, repainting continuously and switching views every 2 s.
    Stress,
    /// Source paused; waiting for the spool row count.
    Finish,
}

/// Longest wait for the buffer to fill before measuring anyway.
const BENCH_FILL_LIMIT: Duration = Duration::from_secs(600);
/// Longest wait for the pause and the spool row count at the end.
const BENCH_FINISH_LIMIT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone)]
struct Bench {
    seconds: f64,
    renderer: &'static str,
    phase: BenchPhase,
    phase_start: Instant,
    first_t: Option<f64>,
    fill_s: f64,
    last_switch: Instant,
    step: usize,
    idle: Vec<f64>,
    idle_s: f64,
    stress: Vec<f64>,
    stress_s: f64,
    intervals: Vec<f64>,
    /// Frame intervals by the view drawn in the earlier frame.
    by_view: [Vec<f64>; 6],
    last_frame: Option<Instant>,
    query_sent: bool,
    spool_rows: Option<u64>,
    notes: Vec<String>,
}

impl Bench {
    fn new(seconds: f64, software: bool) -> Self {
        let now = Instant::now();
        Self {
            seconds: seconds.max(4.0),
            renderer: if software { "software (WARP)" } else { "GPU" },
            phase: BenchPhase::Open,
            phase_start: now,
            first_t: None,
            fill_s: 0.0,
            last_switch: now,
            step: 0,
            idle: Vec::new(),
            idle_s: 0.0,
            stress: Vec::new(),
            stress_s: 0.0,
            intervals: Vec::new(),
            by_view: Default::default(),
            last_frame: None,
            query_sent: false,
            spool_rows: None,
            notes: Vec::new(),
        }
    }

    fn enter(&mut self, phase: BenchPhase) {
        self.phase = phase;
        self.phase_start = Instant::now();
        self.last_switch = self.phase_start;
    }
}

/// Application state.
pub struct App {
    /// Settings in force.
    pub settings: Settings,
    /// I/O worker.
    pub io: IoHandle,
    /// Analysis workers.
    pub analysis: Analysis,
    /// Wakes the UI from other threads.
    pub wake: Wake,
    /// Open source.
    pub active: Option<Active>,
    /// Trend buffer.
    pub store: Store,
    /// Selected loop (index into the source's loops).
    pub selected: Option<usize>,
    /// Tab.
    pub tab: Tab,
    /// Trend view.
    pub trend: TrendView,
    /// Analysis state per loop.
    pub loops: HashMap<LoopId, LoopState>,
    /// Loop-health diagnostics.
    pub health: HealthState,
    /// Report tab.
    pub report: ReportState,
    /// Help tab state.
    pub help: HelpState,
    /// Dialogs.
    pub dialogs: Dialogs,
    /// The last CIP proxy alarm. It outlives the source it closed.
    pub alarm: Option<AlarmState>,
    /// Event markers of the live source, oldest first.
    pub markers: VecDeque<(LoopId, lt_diag::Event)>,
    /// Loop browser filter.
    pub search: String,
    /// Status messages, newest last.
    pub messages: VecDeque<Message>,
    /// Frame times.
    pub frames: FrameStats,
    files_tx: Sender<FileReply>,
    files_rx: Receiver<FileReply>,
    next_job: u64,
    demo: Option<DemoStep>,
    demo_ff: bool,
    start_tab: Tab,
    bench: Option<Bench>,
    screenshot: Option<ShotPlan>,
    started: Instant,
    frame_start: Option<Instant>,
    logic_end: Option<Instant>,
    theme_applied: Option<bool>,
}

impl App {
    /// Creates the app and opens whatever the arguments ask for.
    pub fn new(
        settings: Settings,
        io: IoHandle,
        analysis: Analysis,
        wake: Wake,
        args: &Args,
    ) -> Self {
        let (files_tx, files_rx) = unbounded();
        let start_tab = match args.tab {
            StartTab::Trend => Tab::Trend,
            StartTab::Model => Tab::Model,
            StartTab::Tune => Tab::Tune,
            StartTab::Health => Tab::Health,
            StartTab::Test => Tab::Test,
            StartTab::Verify => Tab::Verify,
            StartTab::Report => Tab::Report,
            StartTab::Feedforward => Tab::Tune,
            StartTab::Help => Tab::Help,
        };
        let window = settings.trend_window_s;
        let mut app = Self {
            settings,
            io,
            analysis,
            wake,
            active: None,
            store: Store::default(),
            selected: None,
            tab: if args.demo { Tab::Trend } else { start_tab },
            trend: TrendView::new(window),
            loops: HashMap::new(),
            health: HealthState::default(),
            report: ReportState::default(),
            help: HelpState::new(),
            dialogs: Dialogs::default(),
            alarm: None,
            markers: VecDeque::new(),
            search: String::new(),
            messages: VecDeque::new(),
            frames: FrameStats::default(),
            files_tx,
            files_rx,
            next_job: 1,
            demo: None,
            demo_ff: args.tab == StartTab::Feedforward,
            start_tab,
            bench: None,
            screenshot: args.screenshot.clone().map(|path| ShotPlan {
                path,
                after: args.screenshot_after,
                timeout: args.screenshot_timeout,
                sent: false,
                ready_at: None,
            }),
            started: Instant::now(),
            frame_start: None,
            logic_end: None,
            theme_applied: None,
        };
        if let Some(s) = args.bench {
            app.bench = Some(Bench::new(s, args.software_render));
            let name = args.scenario.clone().unwrap_or_else(|| "ten-loops".into());
            app.open(SourceSpec::Scenario(name));
        } else if args.demo {
            app.demo = Some(DemoStep::WaitOpen);
            // Verify and Report need a gain change: the `retune` scenario has one.
            let default = if app.demo_ff {
                "ff-disturbance"
            } else if matches!(start_tab, Tab::Verify | Tab::Report) {
                "retune"
            } else {
                "fopdt-basic"
            };
            let name = args.scenario.clone().unwrap_or_else(|| default.into());
            app.open(SourceSpec::Scenario(name));
        } else if let Some(s) = &args.scenario {
            app.open(SourceSpec::Scenario(s.clone()));
        } else if let Some(p) = &args.replay {
            app.open(SourceSpec::Session(p.clone()));
        } else if args.connect.is_some() {
            crate::ui::connect_from_args(&mut app, args);
        } else {
            // Starting on the Help tab is for reading: no window in front.
            app.dialogs.source = start_tab != Tab::Help;
        }
        match args.dialog {
            Some(StartDialog::Open) => app.dialogs.source = true,
            Some(StartDialog::Connect) => {
                app.dialogs.source = false;
                app.dialogs.connect = Some(crate::ui::ConnectForm::new(None));
            }
            Some(StartDialog::Settings) => {
                app.dialogs.source = false;
                app.dialogs.settings = Some(app.settings.clone());
            }
            None => {}
        }
        if app.tab == Tab::Help {
            if let Some(id) = &args.help_page {
                match app.help.index_of(id) {
                    Some(i) => app.help.page = i,
                    None => tracing::warn!("--help-page: there is no page '{id}'"),
                }
            }
            app.request_help_images();
        }
        app
    }

    /// Opens Help at page `id`, remembering the tab it was opened from.
    pub fn open_help(&mut self, id: &str) {
        if self.tab != Tab::Help {
            self.help.came_from = Some(self.tab);
        }
        if let Some(i) = self.help.index_of(id) {
            self.help.page = i;
        }
        self.tab = Tab::Help;
        self.request_help_images();
    }

    /// F1 and the Help button: from a working tab, open the page that
    /// explains it; from Help, go back to that tab.
    pub fn toggle_help(&mut self) {
        if self.tab == Tab::Help {
            self.tab = self.help.came_from.take().unwrap_or(Tab::Trend);
            return;
        }
        let feedforward = self.tab == Tab::Tune && self.selected_state().is_some_and(|s| s.ff_view);
        let id = if feedforward {
            "feedforward"
        } else {
            self.tab.help_page()
        };
        self.open_help(id);
    }

    /// Asks the I/O worker to decode the pictures of the page shown that
    /// have not been asked for yet.
    pub fn request_help_images(&mut self) {
        let Some(page) = self.help.pages.get(self.help.page) else {
            return;
        };
        let names: Vec<String> = help_doc::images_of(&page.blocks)
            .into_iter()
            .map(str::to_owned)
            .collect();
        for name in names {
            if self.help.images.contains_key(&name) {
                continue;
            }
            match help_doc::image_bytes(&name) {
                Some(bytes) => {
                    self.help.images.insert(name.clone(), HelpImage::Waiting);
                    let _ = self.io.tx.send(IoCmd::DecodePng { name, bytes });
                }
                None => {
                    self.help
                        .images
                        .insert(name, HelpImage::Failed("not in the program".into()));
                }
            }
        }
    }

    /// Adds a status message (also logged).
    pub fn note(&mut self, text: impl Into<String>, error: bool) {
        let text = text.into();
        if error {
            tracing::warn!("{text}");
        } else {
            tracing::info!("{text}");
        }
        if self.messages.len() >= 50 {
            self.messages.pop_front();
        }
        self.messages.push_back(Message {
            text,
            error,
            at: Instant::now(),
        });
    }

    fn job_id(&mut self) -> u64 {
        self.next_job += 1;
        self.next_job
    }

    /// Saves the settings through the I/O worker.
    pub fn save_settings(&self) {
        let _ = self
            .io
            .tx
            .send(IoCmd::SaveSettings(Box::new(self.settings.clone())));
    }

    /// Opens a source, closing the current one.
    pub fn open(&mut self, spec: SourceSpec) {
        self.close_source();
        let spool_dir = if self.settings.spool {
            self.settings.effective_data_dir()
        } else {
            None
        };
        let audit = self
            .settings
            .effective_data_dir()
            .map(|d| d.join("audit.jsonl"));
        match worker::spawn(
            spec.clone(),
            self.io.tx.clone(),
            spool_dir,
            audit,
            self.wake.clone(),
        ) {
            Ok(handle) => {
                self.note(format!("Opening {}", spec.label()), false);
                self.active = Some(Active {
                    spec: spec.clone(),
                    handle,
                    info: None,
                    play: None,
                    finished: false,
                    rows: 0,
                    live: None,
                });
                self.dialogs.source = false;
                self.dialogs.connect = None;
                let path = match &spec {
                    SourceSpec::ScenarioFile(p) | SourceSpec::Session(p) => Some(p.clone()),
                    SourceSpec::Simple { path, .. } => Some(path.clone()),
                    SourceSpec::Scenario(_) | SourceSpec::Controller(_) => None,
                };
                if let Some(p) = path {
                    self.settings.add_recent(p);
                    self.save_settings();
                }
            }
            Err(e) => self.note(e, true),
        }
    }

    /// Stops the worker and clears all data.
    pub fn close_source(&mut self) {
        if let Some(a) = self.active.take() {
            a.handle.stop();
        }
        self.store = Store::default();
        self.markers.clear();
        self.loops.clear();
        self.health = HealthState::default();
        self.report.pending = false;
        self.report.last = None;
        self.report.error = None;
        self.report.analysis_file = None;
        self.selected = None;
        self.trend = TrendView::new(self.settings.trend_window_s);
    }

    /// Sends a command to the source worker.
    pub fn command(&mut self, c: WorkerCmd) {
        let mut failed = false;
        if let Some(a) = &self.active {
            if c == WorkerCmd::Play && a.finished {
                // Replay from the start.
                if let Some((t0, _)) = a.info.as_ref().and_then(|i| i.time_range) {
                    let _ = a.handle.cmd.try_send(WorkerCmd::Seek(t0));
                }
            }
            failed = a.handle.cmd.try_send(c).is_err();
        }
        if failed {
            self.note("The source is not responding.", true);
        }
    }

    /// Info of the open source.
    pub fn info(&self) -> Option<&SourceInfo> {
        self.active.as_ref()?.info.as_ref()
    }

    /// Configuration of the selected loop.
    pub fn selected_config(&self) -> Option<&LoopConfig> {
        self.info()?.loops.get(self.selected?)
    }

    /// Analysis state of the selected loop.
    pub fn selected_state(&mut self) -> Option<&mut LoopState> {
        let cfg = self.selected_config()?.clone();
        Some(
            self.loops
                .entry(cfg.id.clone())
                .or_insert_with(|| LoopState::new(&cfg)),
        )
    }

    /// Asks for a file through the native dialog.
    pub fn pick(&mut self, what: Pick) {
        if files::HAS_DIALOG {
            let start = self
                .settings
                .recent
                .first()
                .and_then(|p| p.parent().map(PathBuf::from));
            files::pick_async(what, start, self.files_tx.clone(), self.wake.clone());
        } else {
            self.note(
                "No file dialog on this platform: type the path or drop the file on the window.",
                true,
            );
        }
    }

    /// Opens a file of any supported type (detected on a helper thread).
    pub fn open_path(&mut self, path: PathBuf) {
        files::detect_async(path, self.files_tx.clone(), self.wake.clone());
    }

    /// Extracts a loop's PV, SP, CV (% of span) and mode over a time range.
    pub fn loop_window(&self, cfg: &LoopConfig, t0: f64, t1: f64) -> Option<WindowData> {
        let s = &self.store;
        let pv = s.signal(&cfg.id, SignalKind::Pv)?;
        let cv = s.signal(&cfg.id, SignalKind::Cv)?;
        let sp = s.signal(&cfg.id, SignalKind::Sp);
        let mode = s.signal(&cfg.id, SignalKind::Mode);
        let r = s.range(t0, t1);
        let pvp = |v: f64| cfg.pv_span.to_percent(Eu::new(v)).get();
        let pv_v: Vec<f64> = s.slice(pv, r.clone()).into_iter().map(pvp).collect();
        let sp_v: Vec<f64> = match sp {
            Some(c) => s.slice(c, r.clone()).into_iter().map(pvp).collect(),
            None => pv_v.clone(),
        };
        Some(WindowData {
            t: s.times(r.clone()),
            pv: pv_v,
            sp: sp_v,
            cv: s
                .slice(cv, r.clone())
                .into_iter()
                .map(|v| cfg.cv_span.to_percent(Eu::new(v)).get())
                .collect(),
            mode: mode.map(|c| s.slice(c, r)),
        })
    }

    /// Starts identification of the selected loop over its window.
    pub fn identify(&mut self) {
        let Some(cfg) = self.selected_config().cloned() else {
            return;
        };
        let Some(st) = self.loops.get(&cfg.id) else {
            return;
        };
        let Some((t0, t1)) = st.window else {
            self.note(
                "Choose a window first (cursors A–B or the visible range).",
                true,
            );
            return;
        };
        let (method, structure) = (st.method, st.structure);
        let Some(w) = self.loop_window(&cfg, t0, t1) else {
            self.note("This loop has no PV and CV data.", true);
            return;
        };
        let id = self.job_id();
        self.analysis.identify(IdentJob {
            id,
            config: cfg.clone(),
            t: w.t,
            sp: w.sp,
            pv: w.pv,
            cv: w.cv,
            mode: w.mode,
            method,
            structure,
        });
        if let Some(st) = self.loops.get_mut(&cfg.id) {
            st.ident_pending = Some((id, Instant::now()));
            st.ident_error = None;
        }
    }

    /// Uses fit `i` of the last identification for tuning.
    pub fn use_fit(&mut self, loop_id: &LoopId, i: usize) {
        let Some(st) = self.loops.get_mut(loop_id) else {
            return;
        };
        let Some(r) = &st.ident else { return };
        let Some(f) = r.fits.get(i) else { return };
        // Operating point: the mean of the last tenth of the window.
        let tail = |x: &[f64]| {
            let n = (x.len() / 10).max(1);
            let s = &x[x.len().saturating_sub(n)..];
            s.iter().sum::<f64>() / s.len().max(1) as f64
        };
        st.y0 = tail(&r.pv).clamp(0.0, 100.0);
        st.u0 = tail(&r.cv).clamp(0.0, 100.0);
        st.model = Some(ModelChoice {
            model: f.model,
            source: format!(
                "{} identified {}",
                analysis::kind_name(f.kind),
                if r.closed_loop {
                    "in closed loop"
                } else {
                    "in open loop"
                }
            ),
            window: Some((
                r.t0,
                r.t0 + r.dt.get() * r.pv.len().saturating_sub(1) as f64,
            )),
        });
        st.fit = i;
        self.request_tune();
    }

    /// The tuning request for `cfg` from its loop state, if it has a model.
    fn tune_job(&self, cfg: &LoopConfig, id: u64) -> Option<TuneJob> {
        let errors = ModelErrors {
            gain: self.settings.envelope.gain_pct / 100.0,
            tau: self.settings.envelope.tau_pct / 100.0,
            theta: self.settings.envelope.theta_pct / 100.0,
        };
        let band = self.settings.settle_band_pct / 100.0;
        let st = self.loops.get(&cfg.id)?;
        let m = st.model.as_ref()?;
        let choice = match st.choice {
            ChoiceKind::Slow => TuneChoice::Preset(presets::Speed::Slow),
            ChoiceKind::Medium => TuneChoice::Preset(presets::Speed::Medium),
            ChoiceKind::Fast => TuneChoice::Preset(presets::Speed::Fast),
            ChoiceKind::Rule => TuneChoice::Rule(st.rule, st.lambda.map(Seconds::new)),
            ChoiceKind::Current => TuneChoice::Current,
            ChoiceKind::Manual => TuneChoice::Manual(IdealGains {
                kc: lt_core::units::PercentPerPercent::new(st.manual[0]),
                ti: (st.manual[1] > 0.0).then(|| Seconds::new(st.manual[1])),
                td: Seconds::new(st.manual[2].max(0.0)),
            }),
        };
        Some(TuneJob {
            id,
            config: cfg.clone(),
            model: m.model,
            choice,
            y0: Percent::new(st.y0),
            u0: Percent::new(st.u0),
            errors,
            band,
        })
    }

    /// Re-evaluates the selected loop's tuning.
    pub fn request_tune(&mut self) {
        let Some(cfg) = self.selected_config().cloned() else {
            return;
        };
        let id = self.job_id();
        let Some(job) = self.tune_job(&cfg, id) else {
            return;
        };
        self.analysis.tune(job);
        if let Some(st) = self.loops.get_mut(&cfg.id) {
            st.tune_pending = Some(id);
        }
    }

    /// Runs the diagnostics on every loop over the last [`HEALTH_MAX_S`] of
    /// the buffer, or over the A–B selection if chosen. Models chosen on the
    /// Model tab are passed in.
    pub fn request_health(&mut self) {
        let Some(info) = self.info().cloned() else {
            return;
        };
        let Some((a, b)) = self.store.span() else {
            self.health.error = Some("No data yet.".into());
            return;
        };
        let (t0, t1) = match (self.health.selection_only, self.trend.selection()) {
            (true, Some(sel)) => sel,
            _ => ((b - HEALTH_MAX_S).max(a), b),
        };
        let mut t = Vec::new();
        let mut loops = Vec::new();
        for cfg in &info.loops {
            let Some(w) = self.loop_window(cfg, t0, t1) else {
                continue;
            };
            t = w.t;
            loops.push(DiagLoop {
                config: cfg.clone(),
                sp: w.sp,
                pv: w.pv,
                cv: w.cv,
                mode: w.mode,
                model: self
                    .loops
                    .get(&cfg.id)
                    .and_then(|s| s.model.as_ref())
                    .map(|m| m.model),
            });
        }
        let id = self.job_id();
        self.analysis.diagnose(DiagJob {
            id,
            t,
            loops,
            thresholds: self.settings.diagnostics.clone(),
        });
        let now = Instant::now();
        self.health.pending = Some((id, now));
        self.health.last_run = Some(now);
    }

    /// Exports the A–B selection (or the visible range) as a session CSV.
    pub fn export(&mut self) {
        let Some(info) = self.info().cloned() else {
            return;
        };
        let range = self.trend.selection().or(self.trend.visible);
        let Some((t0, t1)) = range else {
            self.note("Nothing to export yet.", true);
            return;
        };
        let rows = self.store.rows(self.store.range(t0, t1));
        if rows.is_empty() {
            self.note("No data in the selected range.", true);
            return;
        }
        let Some(dir) = self.settings.effective_data_dir() else {
            self.note("No data folder: set one in Settings.", true);
            return;
        };
        let stamp = format_utc(SystemTime::now())
            .replace([':', '-'], "")
            .replace('.', "_");
        let safe: String = info
            .name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        let path = dir.join("exports").join(format!("{stamp}_{safe}.csv"));
        let meta = SessionMeta {
            app_version: env!("CARGO_PKG_VERSION").into(),
            controller: info.identity.clone(),
            poll_period_s: info.period.get(),
            loops: info.loops.clone(),
        };
        let _ = self.io.tx.send(IoCmd::Export {
            path,
            meta: Box::new(meta),
            columns: self.store.columns().to_vec(),
            rows,
            audit: Some(dir.join("audit.jsonl")),
        });
    }

    // ---------------------------------------------------- verify and report

    /// The name written into reports and the analysis file: the one in the
    /// settings, else the Windows user.
    pub fn engineer_name(&self) -> String {
        let e = self.settings.engineer.trim();
        if e.is_empty() {
            windows_user()
        } else {
            e.to_owned()
        }
    }

    /// The loop state of `cfg`, created if the loop has none yet.
    fn state_of(&mut self, cfg: &LoopConfig) -> &mut LoopState {
        self.loops
            .entry(cfg.id.clone())
            .or_insert_with(|| LoopState::new(cfg))
    }

    /// Stores the model, the proposal and the window of data before a
    /// change (SPEC §15). The Verify tab compares what happens after the
    /// change with this record.
    pub fn record_before(&mut self) {
        let Some(cfg) = self.selected_config().cloned() else {
            return;
        };
        let Some((a, b)) = self.store.span() else {
            self.note("No data yet.", true);
            return;
        };
        let window = self
            .trend
            .selection()
            .unwrap_or(((b - BEFORE_DEFAULT_S).max(a), b));
        let st = self.state_of(&cfg);
        let (Some(m), Some(t)) = (st.model.as_ref(), st.tune.as_ref()) else {
            self.note("Tune first: there is no proposal to record.", true);
            return;
        };
        let proposed = match analysis::instruction_gains(&cfg, &t.proposed.gains) {
            Ok(g) => g,
            Err(e) => {
                self.note(format!("Cannot record the proposal: {e}"), true);
                return;
            }
        };
        let current = cfg.controller.map(|s| s.gains);
        let choice_text = match st.choice {
            ChoiceKind::Slow => "slow preset",
            ChoiceKind::Medium => "medium preset",
            ChoiceKind::Fast => "fast preset",
            ChoiceKind::Rule => "rule chosen from the library",
            ChoiceKind::Current => "the controller's current gains",
            ChoiceKind::Manual => "gains typed in",
        };
        st.applied_input = analysis::members(cfg.kind, &proposed)
            .iter()
            .map(|m| m.value)
            .collect::<Vec<_>>()
            .try_into()
            .unwrap_or([0.0; 3]);
        st.applied_at = b;
        st.before = Some(BeforeRecord {
            loop_id: cfg.id.0.clone(),
            at: b,
            model: m.model,
            model_text: analysis::describe_model(&m.model),
            choice_text: choice_text.into(),
            current,
            proposed,
            window,
        });
        st.applied = None;
        st.verify = None;
        st.verify_error = None;
        st.verify_pending = None;
        self.note(
            format!(
                "Recorded the proposal for {} and the data from {} to {}. Verify tab: enter or wait for the new gains.",
                cfg.id,
                crate::plot::hms(window.0),
                crate::plot::hms(window.1)
            ),
            false,
        );
    }

    /// Takes the typed gains as the gains applied from `applied_at`.
    pub fn set_applied_by_hand(&mut self) {
        let Some(cfg) = self.selected_config().cloned() else {
            return;
        };
        let st = self.state_of(&cfg);
        let Some(before) = st.before.as_ref() else {
            return;
        };
        st.applied = Some(AppliedRecord {
            how: HowApplied::ByHand,
            at: st.applied_at,
            gains: analysis::with_members(&before.proposed, st.applied_input),
        });
        st.verify = None;
        st.verify_error = None;
    }

    /// A loop's configuration was read again and differs: keep it, and if a
    /// "before" record exists and the gains changed, record them as applied
    /// from `at`.
    fn on_config(&mut self, config: LoopConfig, at: Seconds) {
        if let Some(info) = self.active.as_mut().and_then(|a| a.info.as_mut())
            && let Some(slot) = info.loops.iter_mut().find(|l| l.id == config.id)
        {
            *slot = config.clone();
        }
        let Some(st) = self.loops.get_mut(&config.id) else {
            return;
        };
        let (Some(before), Some(snap)) = (st.before.as_ref(), config.controller) else {
            return;
        };
        let known = st.applied.map(|a| a.gains).or(before.current);
        if known == Some(snap.gains) {
            return;
        }
        st.applied = Some(AppliedRecord {
            how: HowApplied::Detected,
            at: at.get(),
            gains: snap.gains,
        });
        st.verify = None;
        st.verify_error = None;
        self.note(
            format!(
                "New gains detected on {} at {}. Make a small setpoint step in the controller, then check it on the Verify tab.",
                config.id,
                crate::plot::hms(at.get())
            ),
            false,
        );
    }

    /// The signals that can be taken as a measured disturbance of `cfg`:
    /// extra signals of the source and the PV of every other loop.
    pub fn dv_candidates(&self, cfg: &LoopConfig) -> Vec<DvCandidate> {
        let Some(info) = self.info() else {
            return Vec::new();
        };
        self.store
            .columns()
            .iter()
            .filter_map(|c| match &c.kind {
                SignalKind::Extra(_) => Some(DvCandidate {
                    id: c.clone(),
                    span: [0.0, 100.0],
                    unit: "%".into(),
                }),
                SignalKind::Pv if c.loop_id != cfg.id => {
                    let other = info.loops.iter().find(|l| l.id == c.loop_id)?;
                    Some(DvCandidate {
                        id: c.clone(),
                        span: [other.pv_span.lo().get(), other.pv_span.hi().get()],
                        unit: other.pv_unit.clone().unwrap_or_default(),
                    })
                }
                _ => None,
            })
            .collect()
    }

    /// Chooses the measured disturbance of the selected loop and takes its
    /// span and unit from the candidate.
    pub fn set_dv(&mut self, c: &DvCandidate) {
        if let Some(st) = self.selected_state() {
            st.ff_dv = Some(c.id.clone());
            st.ff_span = c.span;
            st.ff_unit = c.unit.clone();
            st.ff = None;
            st.ff_error = None;
        }
    }

    /// Designs a feedforward for the selected loop from its model and the
    /// chosen disturbance, over the last [`FF_MAX_S`] of the buffer or the
    /// A–B selection.
    pub fn request_feedforward(&mut self) {
        let Some(cfg) = self.selected_config().cloned() else {
            return;
        };
        let Some((a, b)) = self.store.span() else {
            self.set_ff_error(&cfg, "No data yet.");
            return;
        };
        let st = self.state_of(&cfg).clone();
        let (Some(model), Some(dv_id)) = (st.model.as_ref().map(|m| m.model), st.ff_dv.clone())
        else {
            self.set_ff_error(&cfg, "Choose a model and a measured disturbance first.");
            return;
        };
        let span = match EuSpan::new(Eu::new(st.ff_span[0]), Eu::new(st.ff_span[1])) {
            Ok(s) => s,
            Err(_) => {
                self.set_ff_error(
                    &cfg,
                    "The disturbance span must have its low below its high.",
                );
                return;
            }
        };
        let Some(col) = self.store.column(&dv_id) else {
            self.set_ff_error(&cfg, "The chosen disturbance is not in the data.");
            return;
        };
        let (t0, t1) = match (st.ff_selection_only, self.trend.selection()) {
            (true, Some(sel)) => sel,
            _ => ((b - FF_MAX_S).max(a), b),
        };
        let Some(w) = self.loop_window(&cfg, t0, t1) else {
            self.set_ff_error(&cfg, "This loop has no PV and CV data.");
            return;
        };
        let dv = self.store.slice(col, self.store.range(t0, t1));
        let id = self.job_id();
        self.analysis.feedforward(FeedforwardJob {
            id,
            config: cfg.clone(),
            model,
            t: w.t,
            pv: w.pv,
            cv: w.cv,
            dv,
            dv_name: dv_id.to_string(),
            dv_span: span,
            dv_unit: (!st.ff_unit.trim().is_empty()).then(|| st.ff_unit.trim().to_owned()),
            y0: Percent::new(st.y0),
            u0: Percent::new(st.u0),
            options: FeedforwardOptions::default(),
            blocked: self
                .health
                .loop_health(&cfg.id)
                .map(|h| h.gate().iter().map(|g| g.label().to_owned()).collect())
                .unwrap_or_default(),
            model_window: st.model.as_ref().and_then(|m| m.window),
        });
        if let Some(st) = self.loops.get_mut(&cfg.id) {
            st.ff_pending = Some((id, Instant::now()));
            st.ff_error = None;
        }
    }

    fn set_ff_error(&mut self, cfg: &LoopConfig, why: &str) {
        self.state_of(cfg).ff_error = Some(why.into());
    }

    /// Compares the response after the change with the prediction.
    pub fn request_verify(&mut self) {
        let Some(cfg) = self.selected_config().cloned() else {
            return;
        };
        let Some(st) = self.loops.get(&cfg.id) else {
            return;
        };
        let (Some(before), Some(applied)) = (st.before.clone(), st.applied) else {
            return;
        };
        let fail = |app: &mut Self, why: &str| {
            if let Some(st) = app.loops.get_mut(&cfg.id) {
                st.verify_error = Some(why.into());
            }
        };
        let Some((_, end)) = self.store.span() else {
            fail(self, "No data yet.");
            return;
        };
        let window = |w: WindowData| Window {
            t: w.t,
            sp: w.sp,
            pv: w.pv,
            cv: w.cv,
            mode: w.mode,
        };
        let b = self
            .loop_window(&cfg, before.window.0, before.window.1)
            .map(window);
        let a = self.loop_window(&cfg, applied.at, end).map(window);
        let (Some(b), Some(a)) = (b, a) else {
            fail(self, "This loop has no PV and CV data.");
            return;
        };
        if b.t.len() < 20 {
            fail(
                self,
                "The data before the change is no longer in the buffer. Open the recording again or raise the buffer length in Settings.",
            );
            return;
        }
        if a.t.len() < 20 {
            fail(self, "Too little data since the change: wait for more.");
            return;
        }
        let id = self.job_id();
        self.analysis.verify(VerifyJob {
            id,
            config: cfg.clone(),
            model: before.model,
            applied: applied.gains,
            before: b,
            after: a,
            min_step_pct: self.settings.verify_min_step_pct,
            diag: self.settings.diagnostics.clone(),
            verify: self.settings.verify,
        });
        if let Some(st) = self.loops.get_mut(&cfg.id) {
            st.verify_pending = Some((id, Instant::now()));
            st.verify_error = None;
        }
    }

    /// Where the analysis file of the open source lives: next to the session
    /// file, or next to the spool of a simulated or live source.
    pub fn analysis_path(&self) -> Option<PathBuf> {
        let a = self.active.as_ref()?;
        let session = match &a.spec {
            SourceSpec::Session(p) => p.clone(),
            SourceSpec::Simple { path, .. } => path.clone(),
            _ => a.info.as_ref()?.spool.clone()?,
        };
        Some(analysis_file::path_for(&session))
    }

    /// Saves every loop's choices and records through the I/O worker.
    pub fn save_analysis(&mut self) {
        let Some(path) = self.analysis_path() else {
            self.note(
                "There is no session file to save the analysis next to. Turn on session spooling in Settings or open a session file.",
                true,
            );
            return;
        };
        let mut file = AnalysisFile::new(
            utc_text(SystemTime::now()),
            env!("CARGO_PKG_VERSION"),
            &self.engineer_name(),
        );
        for (id, st) in &self.loops {
            file.loops.insert(id.0.clone(), crate::saved::save(st));
        }
        match file.to_text() {
            Ok(text) => {
                let _ = self.io.tx.send(IoCmd::WriteText {
                    path: path.clone(),
                    text,
                });
                self.report.analysis_file = Some(path);
            }
            Err(e) => self.note(format!("Cannot save the analysis: {e}"), true),
        }
    }

    /// Reads the analysis file of the open source ([`IoEvent::Analysis`]).
    pub fn load_analysis(&mut self) {
        match self.analysis_path() {
            Some(path) => {
                let _ = self.io.tx.send(IoCmd::ReadAnalysis {
                    path,
                    optional: false,
                });
            }
            None => self.note("There is no analysis file for this source.", true),
        }
    }

    /// Puts a loaded analysis file into the loop states.
    fn apply_analysis(&mut self, path: PathBuf, file: AnalysisFile) {
        let Some(loops) = self.info().map(|i| i.loops.clone()) else {
            return;
        };
        let mut n = 0;
        for (id, la) in &file.loops {
            if let Some(cfg) = loops.iter().find(|l| &l.id.0 == id) {
                crate::saved::restore(self.state_of(cfg), la);
                n += 1;
            }
        }
        self.report.analysis_file = Some(path.clone());
        self.note(
            format!(
                "Loaded the analysis of {n} loop{} from {}",
                if n == 1 { "" } else { "s" },
                path.display()
            ),
            false,
        );
    }

    /// Builds the report of the selected loop and has the I/O worker write
    /// it.
    pub fn request_report(&mut self) {
        let Some(info) = self.info().cloned() else {
            return;
        };
        let Some(cfg) = self.selected_config().cloned() else {
            self.note("Select a loop first.", true);
            return;
        };
        let Some(data_dir) = self.settings.effective_data_dir() else {
            self.note("No data folder: set one in Settings.", true);
            return;
        };
        let Some((a, b)) = self.store.span() else {
            self.note("No data yet.", true);
            return;
        };
        let meta = Meta {
            title: format!("Loop tuning report: {}", cfg.id),
            engineer: self.engineer_name(),
            generated: utc_text(SystemTime::now()),
            app_version: env!("CARGO_PKG_VERSION").into(),
            exe_sha256: None,
            source: format!(
                "{} ({})",
                info.name,
                match info.kind {
                    SourceKind::Sim => "simulation",
                    SourceKind::Replay => "recorded session",
                    SourceKind::Live => "live controller",
                }
            ),
        };
        let health = self.health.loop_health(&cfg.id).cloned().map(|h| {
            let window = self.health.result.as_ref().map_or_else(String::new, |r| {
                format!("{:.0} s to {:.0} s of source time", r.range.0, r.range.1)
            });
            (h, window)
        });
        let tune_job = self.tune_job(&cfg, 0);
        let selection = self.trend.selection();
        let xlsx = self.report.xlsx;
        let st = self.state_of(&cfg).clone();
        let (t0, t1) = match &st.before {
            Some(bf) => (bf.window.0.max(a), b),
            None => selection.or(st.window).unwrap_or((a, b)),
        };
        let Some(w) = self.loop_window(&cfg, t0, t1) else {
            self.note("This loop has no PV and CV data.", true);
            return;
        };
        let mut test = vec![
            ReportRow::new("Window", format!("{t0:.0} s to {t1:.0} s")),
            ReportRow::new("Samples", w.t.len().to_string()),
        ];
        if let Some((t, d)) = &st.step_at {
            test.push(ReportRow::new("Step test", format!("at {t:.0} s: {d}")));
        }
        let model = st
            .ident
            .as_ref()
            .map(|m| ((**m).clone(), st.fit.min(m.fits.len().saturating_sub(1))));
        let stamp = format_utc(SystemTime::now())
            .replace([':', '-'], "")
            .replace('.', "_");
        let feedforward = st.ff_fresh().cloned();
        let job = ReportJob {
            dir: data_dir.join("reports"),
            base: format!("{}_{stamp}", cfg.id),
            xlsx,
            meta,
            identity: Some(info.identity.clone()),
            config: cfg,
            health,
            test,
            model,
            tune: st.tune.map(|t| *t),
            tune_job,
            before: st.before,
            applied: st.applied,
            verify: st.verify.map(|v| *v),
            feedforward,
            notes: st.notes,
            data: ReportData {
                t: w.t,
                sp: w.sp,
                pv: w.pv,
                cv: w.cv,
                mode: w.mode,
            },
        };
        self.report.pending = true;
        self.report.error = None;
        let _ = self.io.tx.send(IoCmd::Report {
            job: Box::new(job),
            audit: Some(data_dir.join("audit.jsonl")),
        });
    }

    // ------------------------------------------------------------ per frame

    /// Everything that is not drawing. Called by eframe before `ui`.
    pub fn frame_logic(&mut self, ctx: &egui::Context) {
        self.frame_start = Some(Instant::now());
        if self.theme_applied != Some(self.settings.dark) {
            ctx.set_theme(if self.settings.dark {
                egui::Theme::Dark
            } else {
                egui::Theme::Light
            });
            self.theme_applied = Some(self.settings.dark);
        }
        let deadline = Instant::now() + DRAIN_BUDGET;
        if !self.drain(deadline) {
            ctx.request_repaint();
        }
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .filter(|p| !p.as_os_str().is_empty())
                .collect()
        });
        for p in dropped {
            self.open_path(p);
        }
        self.keys(ctx);
        self.automate(ctx);
        self.auto_health(ctx);
        self.logic_end = Some(Instant::now());
    }

    /// Re-runs the diagnostics every [`HEALTH_REFRESH`] on a live source,
    /// once a first run exists.
    fn auto_health(&mut self, ctx: &egui::Context) {
        if !self.settings.health_auto_refresh
            || self.kind() != Some(SourceKind::Live)
            || self.health.pending.is_some()
        {
            return;
        }
        let Some(last) = self.health.last_run else {
            return;
        };
        let since = last.elapsed();
        if since >= HEALTH_REFRESH {
            self.request_health();
        } else {
            ctx.request_repaint_after(HEALTH_REFRESH - since);
        }
    }

    /// Records the frame time. Called by eframe after `ui`. A frame over
    /// [`SLOW_FRAME`] is logged with the time spent in each phase (plan
    /// §7.2 frame watchdog).
    pub fn frame_end(&mut self) {
        let now = Instant::now();
        if let Some(s) = self.frame_start.take() {
            let total = now - s;
            self.frames.push(total.as_secs_f64());
            if total > SLOW_FRAME {
                let logic = self
                    .logic_end
                    .map_or(total, |l| l.saturating_duration_since(s));
                tracing::warn!(
                    "slow frame: {} ms (logic and channel drain {} ms, drawing {} ms) on the {:?} tab",
                    total.as_millis(),
                    logic.as_millis(),
                    total.saturating_sub(logic).as_millis(),
                    self.tab
                );
            }
        }
        self.logic_end = None;
    }

    /// Drains every channel until empty or `deadline`. Returns `false` if
    /// work was left for the next frame.
    pub fn drain(&mut self, deadline: Instant) -> bool {
        // Source worker.
        while let Some(Ok(e)) = self.active.as_ref().map(|a| a.handle.events.try_recv()) {
            self.on_worker(e);
            if Instant::now() > deadline {
                return false;
            }
        }
        while let Ok(e) = self.analysis.rx.try_recv() {
            self.on_analysis(e);
        }
        while let Ok(e) = self.io.rx.try_recv() {
            match e {
                IoEvent::Wrote(p) => self.note(format!("Saved {}", p.display()), false),
                IoEvent::Spooled { id, rows } => {
                    let ours = self.info().and_then(|i| i.spool_id) == Some(id);
                    if let Some(b) = self.bench.as_mut().filter(|_| ours) {
                        b.spool_rows = Some(rows);
                    }
                }
                IoEvent::Report(r) => {
                    self.report.pending = false;
                    match r {
                        Ok(out) => {
                            self.note(format!("Report written: {}", out.html.display()), false);
                            self.report.last = Some(*out);
                            self.report.error = None;
                        }
                        Err(e) => {
                            self.note(format!("Report failed: {e}"), true);
                            self.report.error = Some(e);
                        }
                    }
                }
                IoEvent::Analysis { path, file } => match file {
                    Ok(Some(f)) => self.apply_analysis(path, *f),
                    Ok(None) => {}
                    Err(e) => self.note(e, true),
                },
                IoEvent::Image { name, result } => {
                    let state = match result {
                        Ok(d) => HelpImage::Decoded(egui::ColorImage::from_rgba_unmultiplied(
                            [d.width, d.height],
                            &d.rgba,
                        )),
                        Err(e) => HelpImage::Failed(e),
                    };
                    self.help.images.insert(name, state);
                }
                IoEvent::Error(e) => self.note(e, true),
            }
        }
        while let Ok(r) = self.files_rx.try_recv() {
            self.on_file(r);
        }
        true
    }

    fn on_worker(&mut self, e: WorkerEvent) {
        let Some(a) = self.active.as_mut() else {
            return;
        };
        match e {
            WorkerEvent::Opened(info) => {
                let warnings = info.warnings.clone();
                let msg = format!(
                    "Opened {} ({} loop{}, period {})",
                    info.name,
                    info.loops.len(),
                    if info.loops.len() == 1 { "" } else { "s" },
                    crate::plot::duration(info.period.get())
                );
                let store = Store::new(
                    info.columns.clone(),
                    info.period.get(),
                    self.settings.buffer_hours,
                );
                let n = info.loops.len();
                // A recording may have an analysis file next to it.
                let sibling = match &a.spec {
                    SourceSpec::Session(p) | SourceSpec::Simple { path: p, .. } => {
                        Some(analysis_file::path_for(p))
                    }
                    _ => None,
                };
                a.info = Some(*info);
                if let Some(path) = sibling {
                    let _ = self.io.tx.send(IoCmd::ReadAnalysis {
                        path,
                        optional: true,
                    });
                }
                self.store = store;
                self.selected = (n > 0).then_some(0);
                // A source with several loops opens on the overview.
                self.trend.overview = n > 1;
                self.note(msg, false);
                for w in warnings {
                    self.note(w, true);
                }
            }
            WorkerEvent::Rows(rows) => {
                a.rows += rows.len() as u64;
                self.store.push(&rows);
            }
            WorkerEvent::Reset => {
                a.finished = false;
                self.store.clear();
            }
            WorkerEvent::State(s) => a.play = Some(s),
            WorkerEvent::Finished => {
                a.finished = true;
                self.note("End of recording.", false);
            }
            WorkerEvent::Failed(e) => {
                self.note(format!("Source stopped: {e}"), true);
                if let Some(a) = self.active.take() {
                    a.handle.stop();
                }
            }
            WorkerEvent::Live(s) => {
                if let Some(e) = &s.last_error
                    && a.live.as_ref().and_then(|l| l.last_error.as_ref()) != Some(e)
                {
                    let e = e.clone();
                    a.live = Some(*s);
                    self.note(e, true);
                } else {
                    a.live = Some(*s);
                }
            }
            WorkerEvent::Alarm(alarm) => {
                self.note(
                    format!(
                        "CIP proxy alarm: {}. The connection is closed.",
                        alarm.reason
                    ),
                    true,
                );
                self.alarm = Some(AlarmState {
                    alarm: *alarm,
                    acknowledged: false,
                });
            }
            WorkerEvent::Markers(m) => {
                for (id, e) in m {
                    if self.markers.len() >= MAX_MARKERS {
                        self.markers.pop_front();
                    }
                    self.markers.push_back((id, e));
                }
            }
            WorkerEvent::Config { config, at } => {
                self.on_config(*config, at);
            }
        }
    }

    fn on_analysis(&mut self, e: AnalysisEvent) {
        match e {
            AnalysisEvent::Model(r) => {
                let (id, res) = match r {
                    Ok(m) => (m.id, Ok(m)),
                    Err((id, e)) => (id, Err(e)),
                };
                let Some((lid, st)) = self
                    .loops
                    .iter_mut()
                    .find(|(_, s)| s.ident_pending.is_some_and(|(p, _)| p == id))
                else {
                    return;
                };
                let lid = lid.clone();
                st.ident_pending = None;
                match res {
                    Ok(m) => {
                        st.fit = m.best;
                        st.ident = Some(m);
                        st.ident_error = None;
                    }
                    Err(e) => st.ident_error = Some(e),
                }
                if self.demo == Some(DemoStep::WaitModel) {
                    let best = self
                        .loops
                        .get(&lid)
                        .and_then(|s| s.ident.as_ref())
                        .map(|m| m.best);
                    if let Some(b) = best {
                        self.use_fit(&lid, b);
                    }
                    self.demo = Some(DemoStep::WaitTune);
                }
            }
            AnalysisEvent::Health(r) => {
                let (id, res) = match r {
                    Ok(h) => (h.id, Ok(h)),
                    Err((id, e)) => (id, Err(e)),
                };
                if self.health.pending.map(|(p, _)| p) != Some(id) {
                    return;
                }
                self.health.pending = None;
                match res {
                    Ok(h) => {
                        self.health.result = Some(h);
                        self.health.error = None;
                    }
                    Err(e) => self.health.error = Some(e),
                }
            }
            AnalysisEvent::Verify(r) => {
                let (id, res) = match r {
                    Ok(v) => (v.id, Ok(v)),
                    Err((id, e)) => (id, Err(e)),
                };
                let Some(st) = self
                    .loops
                    .values_mut()
                    .find(|s| s.verify_pending.is_some_and(|(p, _)| p == id))
                else {
                    return;
                };
                st.verify_pending = None;
                match res {
                    Ok(v) => {
                        st.verify = Some(v);
                        st.verify_error = None;
                    }
                    Err(e) => st.verify_error = Some(e),
                }
                if self.demo == Some(DemoStep::WaitVerify) {
                    self.tab = self.start_tab;
                    self.demo = Some(DemoStep::Done);
                    if self.start_tab == Tab::Report {
                        self.request_report();
                    }
                }
            }
            AnalysisEvent::Feedforward(r) => {
                let (id, res) = match r {
                    Ok(f) => (f.id, Ok(f)),
                    Err((id, e)) => (id, Err(e)),
                };
                let Some(st) = self
                    .loops
                    .values_mut()
                    .find(|s| s.ff_pending.is_some_and(|(p, _)| p == id))
                else {
                    return;
                };
                st.ff_pending = None;
                match res {
                    Ok(f) => {
                        st.ff = Some(f);
                        st.ff_error = None;
                    }
                    Err(e) => st.ff_error = Some(e),
                }
                if self.demo == Some(DemoStep::WaitFeedforward) {
                    self.tab = Tab::Tune;
                    self.demo = Some(DemoStep::Done);
                }
            }
            AnalysisEvent::Tune(r) => {
                let (id, res) = match r {
                    Ok(t) => (t.id, Ok(t)),
                    Err((id, e)) => (id, Err(e)),
                };
                let Some(st) = self.loops.values_mut().find(|s| s.tune_pending == Some(id)) else {
                    return;
                };
                st.tune_pending = None;
                match res {
                    Ok(t) => {
                        st.tune = Some(t);
                        st.tune_error = None;
                    }
                    Err(e) => st.tune_error = Some(e),
                }
                if self.demo == Some(DemoStep::WaitTune) {
                    if self.demo_ff {
                        self.demo_feedforward();
                    } else if matches!(self.start_tab, Tab::Verify | Tab::Report) {
                        // Store the proposal, then run past the gain change and
                        // the second setpoint step.
                        self.record_before();
                        self.request_health();
                        self.command(WorkerCmd::FastForward(Seconds::new(1700.0)));
                        self.demo = Some(DemoStep::WaitChange);
                    } else {
                        self.tab = self.start_tab;
                        self.demo = Some(DemoStep::Done);
                    }
                }
            }
        }
    }

    fn on_file(&mut self, r: FileReply) {
        match r {
            FileReply::Detected(Detected::Scenario(p)) => self.open(SourceSpec::ScenarioFile(p)),
            FileReply::Detected(Detected::Session(p)) => self.open(SourceSpec::Session(p)),
            FileReply::Detected(Detected::Simple(p, h)) => {
                self.dialogs.import = Some(ImportForm::new(p, h));
            }
            FileReply::Detected(Detected::DataDir(p)) => {
                if let Some(s) = self.dialogs.settings.as_mut() {
                    s.data_dir = Some(p);
                }
            }
            FileReply::Detected(Detected::TagMap(p)) => {
                if let Some(f) = self.dialogs.connect.as_mut() {
                    f.map_path = p.display().to_string();
                }
            }
            FileReply::Cancelled => {}
            FileReply::Error(e) => self.note(e, true),
        }
    }

    fn keys(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        use egui::{Key, Modifiers};
        let pressed = |m: Modifiers, k: Key| ctx.input_mut(|i| i.consume_key(m, k));
        if pressed(Modifiers::COMMAND, Key::O) {
            self.dialogs.source = true;
        }
        if pressed(Modifiers::NONE, Key::Space) {
            let playing = self
                .active
                .as_ref()
                .and_then(|a| a.play)
                .is_some_and(|p| p.playing);
            self.command(if playing {
                WorkerCmd::Pause
            } else {
                WorkerCmd::Play
            });
        }
        if pressed(Modifiers::NONE, Key::F) {
            self.trend.follow = !self.trend.follow;
        }
        if pressed(Modifiers::NONE, Key::O) {
            self.trend.overview = !self.trend.overview;
        }
        for (k, t) in [
            (Key::Num1, Tab::Trend),
            (Key::Num2, Tab::Model),
            (Key::Num3, Tab::Tune),
            (Key::Num4, Tab::Health),
            (Key::Num5, Tab::Test),
            (Key::Num6, Tab::Verify),
            (Key::Num7, Tab::Report),
        ] {
            if pressed(Modifiers::NONE, k) {
                self.tab = t;
            }
        }
        if pressed(Modifiers::NONE, Key::F1)
            || (pressed(Modifiers::NONE, Key::Num8) && self.tab != Tab::Help)
        {
            self.toggle_help();
        }
        if pressed(Modifiers::NONE, Key::Escape) {
            self.dialogs.source = false;
            self.dialogs.about = false;
            self.dialogs.import = None;
            self.dialogs.settings = None;
        }
        let n = self.info().map_or(0, |i| i.loops.len());
        if n > 0 {
            if pressed(Modifiers::NONE, Key::ArrowDown) {
                self.selected = Some(self.selected.map_or(0, |s| (s + 1).min(n - 1)));
            }
            if pressed(Modifiers::NONE, Key::ArrowUp) {
                self.selected = Some(self.selected.map_or(0, |s| s.saturating_sub(1)));
            }
        }
    }

    /// Demo, benchmark and screenshot steps.
    fn automate(&mut self, ctx: &egui::Context) {
        if let Some(step) = self.demo {
            self.demo_step(step);
            if self.demo != Some(DemoStep::Done) {
                ctx.request_repaint_after(Duration::from_millis(100));
            }
        }
        if self.bench.is_some() {
            self.bench_step(ctx);
        }
        let ready = self.screenshot_ready();
        let elapsed = self.started.elapsed().as_secs_f64();
        if let Some(plan) = self.screenshot.as_mut()
            && !plan.sent
        {
            if ready && plan.ready_at.is_none() {
                plan.ready_at = Some(Instant::now());
            }
            let settled = plan.ready_at.is_some_and(|t| t.elapsed() >= SHOT_SETTLE);
            if settled && elapsed >= plan.after {
                plan.sent = true;
                let path = plan.path.clone();
                let io = self.io.tx.clone();
                let ctx2 = ctx.clone();
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(
                    egui::ScreenshotCallback::new(move |img| {
                        let rgba = img.as_raw().to_vec();
                        let [width, height] = img.resolution();
                        let png = path
                            .extension()
                            .is_some_and(|e| e.eq_ignore_ascii_case("png"));
                        let _ = io.send(if png {
                            IoCmd::WritePng {
                                path,
                                width,
                                height,
                                rgba,
                            }
                        } else {
                            IoCmd::WriteBmp {
                                path,
                                width,
                                height,
                                rgba,
                            }
                        });
                        ctx2.send_viewport_cmd(egui::ViewportCommand::Close);
                    }),
                ));
            } else if elapsed >= plan.timeout {
                plan.sent = true;
                tracing::error!(
                    "screenshot: the demo or the data was not ready after {:.0} s",
                    plan.timeout
                );
                SCREENSHOT_TIMED_OUT.store(true, std::sync::atomic::Ordering::SeqCst);
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }

    /// Whether what a screenshot is meant to show is on the screen: the
    /// demo has finished, or the source has delivered data, or there is no
    /// source to wait for.
    fn screenshot_ready(&self) -> bool {
        match self.demo {
            Some(DemoStep::Done) => true,
            Some(_) => false,
            None if self.active.is_some() => self.info().is_some() && self.store.len() >= 20,
            None => true,
        }
    }

    /// Feedforward demo: choose the loop's own disturbance signal and design.
    fn demo_feedforward(&mut self) {
        let Some(cfg) = self.selected_config().cloned() else {
            self.demo = Some(DemoStep::Done);
            return;
        };
        let Some(c) = self.dv_candidates(&cfg).into_iter().next() else {
            self.note("Demo: this scenario has no measured disturbance.", true);
            self.tab = Tab::Tune;
            self.demo = Some(DemoStep::Done);
            return;
        };
        self.set_dv(&c);
        if let Some(st) = self.selected_state() {
            st.ff_view = true;
        }
        self.request_feedforward();
        self.demo = Some(DemoStep::WaitFeedforward);
    }

    /// Simulated seconds the `--demo` fast-forwards: the stiction and
    /// bicoherence checks need about two hours.
    fn demo_seconds(&self) -> f64 {
        if self.demo_ff {
            // `ff-disturbance`: the last step of the disturbance is at 3600 s.
            3700.0
        } else if matches!(self.start_tab, Tab::Health | Tab::Test) {
            7200.0
        } else if matches!(self.start_tab, Tab::Verify | Tab::Report) {
            // The `retune` scenario: two setpoint steps before the change.
            2300.0
        } else {
            150.0
        }
    }

    fn demo_step(&mut self, step: DemoStep) {
        match step {
            DemoStep::WaitOpen => {
                if self.info().is_some() {
                    self.command(WorkerCmd::FastForward(Seconds::new(self.demo_seconds())));
                    self.demo = Some(DemoStep::WaitData);
                }
            }
            DemoStep::WaitData => {
                let ff_done = self
                    .active
                    .as_ref()
                    .and_then(|a| a.play)
                    .is_some_and(|p| p.fast_forward_to.is_none());
                let enough = self
                    .store
                    .span()
                    .is_some_and(|(a, b)| b - a >= self.demo_seconds() - 1.0);
                if ff_done && enough && matches!(self.start_tab, Tab::Health | Tab::Test) {
                    // Diagnostics need hours of data; show them without a model.
                    self.tab = self.start_tab;
                    self.request_health();
                    self.demo = Some(DemoStep::Done);
                } else if ff_done && enough {
                    let (a, b) = self.store.span().unwrap_or((0.0, 150.0));
                    // The model is identified from the data before the
                    // disturbance first moves (1200 s in `ff-disturbance`).
                    let b = if self.demo_ff { b.min(a + 1150.0) } else { b };
                    self.trend.cursor_a = Some(a + 5.0);
                    self.trend.cursor_b = Some(b);
                    if let Some(st) = self.selected_state() {
                        st.window = Some((a + 5.0, b));
                    }
                    self.tab = Tab::Model;
                    self.identify();
                    self.demo = Some(DemoStep::WaitModel);
                }
            }
            DemoStep::WaitChange => {
                // The run-on has reached its end: the play state alone is stale
                // for a frame after the command.
                let target = self
                    .selected_config()
                    .and_then(|c| self.loops.get(&c.id))
                    .and_then(|s| s.before.as_ref())
                    .map_or(f64::INFINITY, |b| b.at + 1690.0);
                let ff_done = self.store.span().is_some_and(|(_, b)| b >= target);
                let applied = self
                    .selected_config()
                    .and_then(|c| self.loops.get(&c.id))
                    .is_some_and(|s| s.applied.is_some());
                if applied && ff_done {
                    self.request_verify();
                    self.demo = Some(DemoStep::WaitVerify);
                } else if ff_done {
                    self.note("Demo: the gains did not change in this scenario.", true);
                    self.tab = self.start_tab;
                    self.demo = Some(DemoStep::Done);
                }
            }
            DemoStep::WaitModel
            | DemoStep::WaitTune
            | DemoStep::WaitVerify
            | DemoStep::WaitFeedforward
            | DemoStep::Done => {}
        }
    }

    /// One frame of the benchmark state machine ([`BenchPhase`]).
    fn bench_step(&mut self, ctx: &egui::Context) {
        let Some(phase) = self.bench.as_ref().map(|b| b.phase) else {
            return;
        };
        let rows = self.active.as_ref().map_or(0, |a| a.rows);
        let play = self.active.as_ref().and_then(|a| a.play);
        let (period, loops, spool_id) = self.info().map_or((0.25, 1, None), |i| {
            (i.period.get(), i.loops.len().max(1), i.spool_id)
        });
        let span_wanted = self.settings.buffer_hours * 3600.0;
        match phase {
            BenchPhase::Open => {
                ctx.request_repaint_after(Duration::from_millis(50));
                if self.info().is_some() && rows > 0 {
                    let first = self.store.span().map(|(a, _)| a);
                    self.command(WorkerCmd::FastForward(Seconds::new(span_wanted)));
                    if let Some(b) = self.bench.as_mut() {
                        b.first_t = first;
                        b.enter(BenchPhase::Fill);
                    }
                }
            }
            BenchPhase::Fill => {
                ctx.request_repaint_after(Duration::from_millis(50));
                let span = self.store.span().map_or(0.0, |(a, b)| b - a);
                let full = self.store.is_full() || span >= span_wanted - 2.0 * period;
                let running = play.is_some_and(|p| p.fast_forward_to.is_some());
                let Some(b) = self.bench.as_mut() else { return };
                let waited = b.phase_start.elapsed();
                let timed_out = waited > BENCH_FILL_LIMIT;
                if (full && !running) || timed_out {
                    if timed_out {
                        b.notes
                            .push("The buffer did not fill within 600 s; measured anyway.".into());
                    }
                    b.fill_s = waited.as_secs_f64();
                    b.enter(BenchPhase::Idle);
                    self.tab = Tab::Trend;
                    self.trend.overview = loops > 1;
                    self.trend.follow = true;
                    self.frames.all.clear();
                    self.frames.recording = true;
                }
            }
            BenchPhase::Idle => {
                // Only data arrivals repaint; this timer just keeps the bench
                // moving if data stops.
                ctx.request_repaint_after(Duration::from_secs(1));
                let Some(b) = self.bench.as_mut() else { return };
                let elapsed = b.phase_start.elapsed().as_secs_f64();
                if elapsed >= b.seconds / 2.0 {
                    b.idle = std::mem::take(&mut self.frames.all);
                    b.idle_s = elapsed;
                    b.enter(BenchPhase::Stress);
                    // Give the Model and Tune views something to draw: the
                    // demo steps identify the last 10 minutes and tune.
                    if let Some((_, t1)) = self.store.span() {
                        if let Some(st) = self.selected_state() {
                            st.window = Some((t1 - 600.0, t1));
                        }
                        self.identify();
                        self.demo = Some(DemoStep::WaitModel);
                    }
                }
            }
            BenchPhase::Stress => {
                ctx.request_repaint();
                let Some(b) = self.bench.as_mut() else { return };
                let now = Instant::now();
                if let Some(prev) = b.last_frame {
                    let d = (now - prev).as_secs_f64();
                    b.intervals.push(d);
                    if let Some(v) = b.by_view.get_mut(b.step % 6) {
                        v.push(d);
                    }
                }
                b.last_frame = Some(now);
                let elapsed = b.phase_start.elapsed().as_secs_f64();
                if elapsed >= b.seconds / 2.0 {
                    b.stress = std::mem::take(&mut self.frames.all);
                    b.stress_s = elapsed;
                    b.enter(BenchPhase::Finish);
                    self.frames.recording = false;
                    self.command(WorkerCmd::Pause);
                    return;
                }
                if b.last_switch.elapsed() < Duration::from_secs(2) {
                    return;
                }
                b.last_switch = now;
                b.step += 1;
                let step = b.step;
                let all = self.store.span();
                match step % 6 {
                    0 => {
                        self.tab = Tab::Trend;
                        self.trend.overview = loops > 1;
                        self.trend.follow = true;
                    }
                    1 => {
                        // Every loop over the whole buffer: the most points.
                        self.tab = Tab::Trend;
                        self.trend.overview = loops > 1;
                        self.trend.follow = false;
                        self.trend.visible = all;
                        self.trend.force_all = true;
                    }
                    2 => {
                        self.tab = Tab::Trend;
                        self.trend.overview = false;
                        self.trend.follow = true;
                        self.selected = Some((step / 6) % loops);
                    }
                    3 => {
                        self.tab = Tab::Trend;
                        self.trend.overview = false;
                        self.trend.follow = false;
                        self.trend.visible = all;
                        self.trend.force_all = true;
                    }
                    4 => self.tab = Tab::Model,
                    _ => self.tab = Tab::Tune,
                }
            }
            BenchPhase::Finish => {
                ctx.request_repaint_after(Duration::from_millis(100));
                let paused = play.is_some_and(|p| !p.playing);
                let Some(b) = self.bench.as_mut() else { return };
                let timed_out = b.phase_start.elapsed() > BENCH_FINISH_LIMIT;
                if paused && !b.query_sent {
                    // Every row the worker sent before pausing is now in the
                    // store and queued at the I/O worker ahead of this query.
                    if let Some(id) = spool_id {
                        let _ = self.io.tx.send(IoCmd::SpoolCount(id));
                    }
                    b.query_sent = true;
                }
                let answered = b.spool_rows.is_some() || spool_id.is_none();
                if !(timed_out || (b.query_sent && answered)) {
                    return;
                }
                if timed_out && !paused {
                    b.notes.push(
                        "The source did not confirm the pause; row counts may differ.".into(),
                    );
                }
                let report = self.bench_report(rows, period);
                println!("{report}");
                if let Some(dir) = self.settings.effective_data_dir() {
                    let stamp = format_utc(SystemTime::now())
                        .replace([':', '-'], "")
                        .replace('.', "_");
                    let _ = self.io.tx.send(IoCmd::WriteText {
                        path: dir.join("bench").join(format!("bench_{stamp}.txt")),
                        text: report,
                    });
                }
                self.bench = None;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }

    /// The benchmark result against the plan M2 §7.1 criteria.
    fn bench_report(&self, rows: u64, period: f64) -> String {
        let Some(b) = self.bench.as_ref() else {
            return String::new();
        };
        let ms = |s: f64| s * 1000.0;
        let max = |v: &[f64]| v.iter().copied().fold(0.0, f64::max);
        let stats = |v: &[f64]| {
            format!(
                "p50 {:.2} ms, p95 {:.2} ms, p99 {:.2} ms, max {:.2} ms",
                ms(percentile(v.to_vec(), 0.5)),
                ms(percentile(v.to_vec(), 0.95)),
                ms(percentile(v.to_vec(), 0.99)),
                ms(max(v)),
            )
        };
        let all: Vec<f64> = b.idle.iter().chain(&b.stress).copied().collect();
        let p95 = percentile(all.clone(), 0.95);
        let worst = max(&all);
        let idle_hz = b.idle.len() as f64 / b.idle_s.max(1e-9);
        let span = self.store.span();
        let expected = match (b.first_t, span) {
            (Some(first), Some((_, last))) => Some(((last - first) / period).round() as u64 + 1),
            _ => None,
        };
        let jitter = self.store.jitter();
        let mb = self.store.bytes() as f64 / (1024.0 * 1024.0);
        let spool_check = match (self.info().and_then(|i| i.spool_id), b.spool_rows) {
            (None, _) => (
                "spool rows = rows received: not checked (spooling is off)".to_owned(),
                None,
            ),
            (Some(_), None) => (
                "spool rows = rows received: no answer from the I/O worker".to_owned(),
                Some(false),
            ),
            (Some(_), Some(n)) => (
                format!("spool rows = rows received: {n} written"),
                Some(n == rows),
            ),
        };
        let mark = |ok: bool| if ok { "PASS" } else { "FAIL" };
        let checks: Vec<(String, Option<bool>)> = vec![
            (
                format!("frame CPU p95 <= 16 ms: {:.2} ms", ms(p95)),
                Some(p95 <= 0.016),
            ),
            (
                format!("frame CPU max <= 100 ms: {:.2} ms", ms(worst)),
                Some(worst <= 0.1),
            ),
            (
                format!("idle repaint rate <= 5 Hz: {idle_hz:.1} Hz"),
                Some(idle_hz <= 5.0),
            ),
            (
                format!(
                    "no rows lost: received {rows}, expected {} from the time span, \
                     largest sample interval {}",
                    expected.map_or("unknown".into(), |e| e.to_string()),
                    crate::plot::duration(jitter.max)
                ),
                expected.map(|e| e == rows && jitter.max <= 1.5 * period),
            ),
            spool_check,
            (
                format!("trend buffer memory <= 300 MB: {mb:.0} MB"),
                Some(mb <= 300.0),
            ),
        ];
        let pass = checks.iter().all(|(_, ok)| ok.unwrap_or(true));
        let mut out = format!(
            "LoopAdvisor {} frame-time benchmark (plan M2 section 7.1)\n\
             renderer: {}\n\
             source: {}, {} loops, {} columns, period {}\n\
             buffer: {} of {} rows, {} of data\n\
             fill: {:.1} s to fast-forward {}\n\
             idle (real time, all-loop overview, no input), {:.1} s: {} frames, {idle_hz:.1} Hz; frame CPU {}\n\
             stress (continuous repaint, view switched every 2 s), {:.1} s: {} frames, {:.1} fps; frame CPU {}; \
             frame interval (includes rendering) {}\n",
            env!("CARGO_PKG_VERSION"),
            b.renderer,
            self.info().map_or("none".into(), |i| i.name.clone()),
            self.info().map_or(0, |i| i.loops.len()),
            self.store.columns().len(),
            crate::plot::duration(period),
            self.store.len(),
            self.store.capacity(),
            crate::plot::duration(span.map_or(0.0, |(a, z)| z - a)),
            b.fill_s,
            crate::plot::duration(self.settings.buffer_hours * 3600.0),
            b.idle_s,
            b.idle.len(),
            stats(&b.idle),
            b.stress_s,
            b.stress.len(),
            b.stress.len() as f64 / b.stress_s.max(1e-9),
            stats(&b.stress),
            stats(&b.intervals),
        );
        const VIEWS: [&str; 6] = [
            "overview, following",
            "overview, whole buffer",
            "one loop, following",
            "one loop, whole buffer",
            "Model",
            "Tune",
        ];
        out.push_str("frame interval by view (stress):\n");
        for (name, v) in VIEWS.iter().zip(&b.by_view) {
            if !v.is_empty() {
                out.push_str(&format!(
                    "  {name}: p50 {:.1} ms, p95 {:.1} ms ({} frames)\n",
                    ms(percentile(v.clone(), 0.5)),
                    ms(percentile(v.clone(), 0.95)),
                    v.len()
                ));
            }
        }
        out.push_str("criteria:\n");
        for (text, ok) in &checks {
            out.push_str(&format!("  {} {text}\n", ok.map_or("----", |o| mark(o))));
        }
        for n in &b.notes {
            out.push_str(&format!("note: {n}\n"));
        }
        out.push_str(
            "Process memory is not measured here; check the private working set in Task Manager.\n",
        );
        out.push_str(&format!("result: {}\n", mark(pass)));
        out
    }

    /// Clean shutdown: stop the worker and the I/O thread.
    pub fn shutdown(&mut self) {
        if let Some(a) = self.active.take() {
            a.handle.stop();
        }
        let _ = self.io.tx.send(IoCmd::Shutdown);
    }

    /// Attaches a hand-made worker (tests).
    #[cfg(test)]
    pub fn attach_for_test(&mut self, handle: WorkerHandle) {
        self.active = Some(Active {
            spec: SourceSpec::Scenario("test".into()),
            handle,
            info: None,
            play: None,
            finished: false,
            rows: 0,
            live: None,
        });
    }

    /// The source kind, if a source is open.
    pub fn kind(&self) -> Option<SourceKind> {
        self.info().map(|i| i.kind)
    }
}

/// A loop's data over a window, % of span.
#[derive(Debug, Clone)]
pub struct WindowData {
    /// Times.
    pub t: Vec<f64>,
    /// PV.
    pub pv: Vec<f64>,
    /// SP.
    pub sp: Vec<f64>,
    /// CV.
    pub cv: Vec<f64>,
    /// Mode codes.
    pub mode: Option<Vec<f64>>,
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.frame_logic(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        crate::ui::draw(self, ui);
        self.frame_end();
    }

    fn on_exit(&mut self) {
        self.shutdown();
    }
}
