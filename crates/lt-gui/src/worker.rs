//! The source worker: one thread per open source, owning a
//! `Box<dyn ReadOnlySource>` and calling only its trait methods
//! (`CLAUDE.md` §3). It paces recorded and simulated data in source time
//! (speed, pause, seek, fast-forward), sends rows to the UI in batches over a
//! bounded channel and, for simulated sources, to the I/O worker's spool.
//!
//! Sim and replay sources never lose data: when the UI channel is full the
//! worker waits (back-pressure) instead of dropping, while still obeying
//! Stop. A live controller source ([`crate::live`]) polls on its own clock
//! and drops and counts rows the UI cannot take; the spool still gets them.

use crate::io::IoCmd;
use crossbeam_channel::{Receiver, RecvTimeoutError, SendTimeoutError, Sender, bounded};
use lt_comms::{ReadOnlySource, ReplaySource, SimScenario, SimSource, SourceError};
use lt_core::config::{
    ControlAction, ControllerIdentity, EquationForm, LoopConfig, LoopId, LoopKind, Provenance,
    SignalId,
};
use lt_core::session::SessionMeta;
use lt_core::span::EuSpan;
use lt_core::time::format_utc;
use lt_core::units::Seconds;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

/// Wakes the UI after the worker has sent something.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// What to open.
#[derive(Debug, Clone, PartialEq)]
pub enum SourceSpec {
    /// A built-in simulation scenario.
    Scenario(String),
    /// A scenario TOML file.
    ScenarioFile(PathBuf),
    /// A session CSV (with an optional `.meta.json`).
    Session(PathBuf),
    /// A simple `time, pv, sp, cv` CSV with a user-entered configuration.
    Simple {
        /// File.
        path: PathBuf,
        /// Configuration entered by the user.
        config: Box<LoopConfig>,
    },
    /// A live controller, read through the CIP allowlist proxy.
    Controller(crate::live::LiveSpec),
}

impl SourceSpec {
    /// Short label for status messages.
    pub fn label(&self) -> String {
        match self {
            SourceSpec::Scenario(n) => format!("scenario '{n}'"),
            SourceSpec::ScenarioFile(p) | SourceSpec::Session(p) => p.display().to_string(),
            SourceSpec::Simple { path, .. } => path.display().to_string(),
            SourceSpec::Controller(c) => c.label(),
        }
    }
}

/// Replay or simulation speed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Speed {
    /// Multiple of real time.
    Times(f64),
    /// As fast as the UI accepts the data.
    Max,
}

/// Commands from the UI. None of them reaches a controller.
#[derive(Debug, Clone, PartialEq)]
pub enum WorkerCmd {
    /// Start or resume.
    Play,
    /// Pause (data stops; buffers stay).
    Pause,
    /// Change speed.
    Speed(Speed),
    /// Replay only: continue from source time `t`. The UI clears its buffers.
    Seek(Seconds),
    /// Run as fast as possible for this much source time, then continue at
    /// the previous speed.
    FastForward(Seconds),
    /// Stop the thread.
    Stop,
}

/// One time-aligned row of every column.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    /// Source time.
    pub t: Seconds,
    /// Wall-clock time.
    pub utc: SystemTime,
    /// One value per column, NaN for a gap.
    pub values: Vec<f64>,
}

/// Kind of source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    /// Simulation scenario.
    Sim,
    /// Recorded session or historian CSV.
    Replay,
    /// Live controller.
    Live,
}

/// Everything the UI needs to know about an opened source.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceInfo {
    /// Sim or replay.
    pub kind: SourceKind,
    /// Display name.
    pub name: String,
    /// Scenario or file description.
    pub description: String,
    /// Controller identity.
    pub identity: ControllerIdentity,
    /// Loop configurations, in browser order.
    pub loops: Vec<LoopConfig>,
    /// Columns of every row.
    pub columns: Vec<SignalId>,
    /// Nominal sample period.
    pub period: Seconds,
    /// Start and end of a recording.
    pub time_range: Option<(Seconds, Seconds)>,
    /// Problems the user must know about (missing metadata, historian data).
    pub warnings: Vec<String>,
    /// The data came from a historian export (compression distorts
    /// identification, SPEC §6.4).
    pub historian: bool,
    /// Spool file, if one is being written.
    pub spool: Option<PathBuf>,
    /// Id of that spool at the I/O worker.
    pub spool_id: Option<u64>,
}

/// Playback state reported to the UI.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayState {
    /// Data is flowing.
    pub playing: bool,
    /// Current speed.
    pub speed: Speed,
    /// Fast-forward target, if one is running.
    pub fast_forward_to: Option<Seconds>,
}

/// Messages to the UI.
#[derive(Debug, Clone, PartialEq)]
pub enum WorkerEvent {
    /// The source is open.
    Opened(Box<SourceInfo>),
    /// New rows, in time order.
    Rows(Vec<Row>),
    /// A seek happened: drop buffered data.
    Reset,
    /// Playback state changed.
    State(PlayState),
    /// A recording has ended.
    Finished,
    /// The source failed; the worker has stopped.
    Failed(String),
    /// Live source: connection state and counters.
    Live(Box<crate::live::LiveStatus>),
    /// Live source: the CIP proxy refused a request. The connection is
    /// closed and does not reopen by itself.
    Alarm(Box<lt_core::events::ProxyAlarm>),
    /// Live source: detected events, per loop.
    Markers(Vec<(LoopId, lt_diag::Event)>),
    /// A loop's configuration changed (gains, spans, form), seen at source
    /// time `at`. Rows before `at` have already been sent.
    Config {
        /// The new configuration.
        config: Box<LoopConfig>,
        /// Source time of the change, to the re-read period.
        at: Seconds,
    },
}

/// The UI's side of a worker.
#[derive(Debug)]
pub struct WorkerHandle {
    /// Commands to the worker.
    pub cmd: Sender<WorkerCmd>,
    /// Events from the worker.
    pub events: Receiver<WorkerEvent>,
    thread: Option<JoinHandle<()>>,
}

impl WorkerHandle {
    /// A handle over channels the caller controls (tests).
    #[cfg(test)]
    pub fn for_test(cmd: Sender<WorkerCmd>, events: Receiver<WorkerEvent>) -> Self {
        Self {
            cmd,
            events,
            thread: None,
        }
    }

    /// Asks the worker to stop and detaches it; the thread ends on its own
    /// within one wait period. Never blocks.
    pub fn stop(mut self) {
        let _ = self.cmd.try_send(WorkerCmd::Stop);
        drop(self.thread.take());
    }
}

/// UI channel capacity, in batches.
const UI_CHANNEL: usize = 64;
/// Most rows in one batch.
const MAX_BATCH: usize = 2000;
/// Longest a worker produces rows before sending what it has.
const BATCH_TIME: Duration = Duration::from_millis(20);
/// Longest wait between command checks.
const MAX_WAIT: Duration = Duration::from_millis(250);
/// How often a simulated source's loop configurations are re-read, in source
/// seconds. A gain change is dated to this precision.
const CONFIG_EVERY: f64 = 2.0;

/// Starts a worker thread for `spec`. `spool_dir`, if given, receives a
/// session spool of a simulated or live source through `io`. A live source
/// appends to the audit log at `audit`.
pub fn spawn(
    spec: SourceSpec,
    io: Sender<IoCmd>,
    spool_dir: Option<PathBuf>,
    audit: Option<PathBuf>,
    wake: Wake,
) -> Result<WorkerHandle, String> {
    let (cmd_tx, cmd_rx) = bounded::<WorkerCmd>(256);
    let (ev_tx, ev_rx) = bounded::<WorkerEvent>(UI_CHANNEL);
    let thread = std::thread::Builder::new()
        .name("source-worker".into())
        .spawn(move || {
            let mut w = Worker {
                cmd: cmd_rx,
                ev: ev_tx,
                io,
                wake,
                spool: None,
            };
            let result = match spec {
                SourceSpec::Controller(live) => w.run_live(live, spool_dir, audit),
                other => w.run(other, spool_dir),
            };
            if let Some(id) = w.spool {
                let _ = w.io.send(IoCmd::SpoolStop(id));
            }
            if let Err(e) = result {
                tracing::warn!("source worker stopped: {e}");
                let _ =
                    w.ev.send_timeout(WorkerEvent::Failed(e), Duration::from_secs(1));
                (w.wake)();
            }
        })
        .map_err(|e| format!("cannot start the source worker: {e}"))?;
    Ok(WorkerHandle {
        cmd: cmd_tx,
        events: ev_rx,
        thread: Some(thread),
    })
}

/// Paces source time against wall time.
///
/// While playing at speed s, source time advances as
/// `virtual = base_virtual + s·(wall − base_wall)`. Every change of speed,
/// play state or position re-bases, so the mapping stays continuous.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pacer {
    playing: bool,
    speed: Speed,
    base_wall: f64,
    base_virtual: f64,
}

impl Pacer {
    /// A paused pacer at source time `t`.
    pub fn new(t: f64) -> Self {
        Self {
            playing: false,
            speed: Speed::Times(1.0),
            base_wall: 0.0,
            base_virtual: t,
        }
    }

    /// Source time that is due at wall time `wall`.
    pub fn virtual_now(&self, wall: f64) -> f64 {
        match (self.playing, self.speed) {
            (false, _) => self.base_virtual,
            (true, Speed::Max) => f64::INFINITY,
            (true, Speed::Times(s)) => self.base_virtual + s * (wall - self.base_wall),
        }
    }

    /// Re-bases at wall time `wall`, with source time `t` due now.
    pub fn rebase(&mut self, wall: f64, t: f64) {
        self.base_wall = wall;
        self.base_virtual = t;
    }

    /// Plays or pauses; `last` is the last emitted source time.
    pub fn set_playing(&mut self, wall: f64, playing: bool, last: f64) {
        let now = self.virtual_now(wall).min(last.max(self.base_virtual));
        self.playing = playing;
        self.rebase(wall, if now.is_finite() { now } else { last });
    }

    /// Changes speed; `last` is the last emitted source time.
    pub fn set_speed(&mut self, wall: f64, speed: Speed, last: f64) {
        let now = self.virtual_now(wall);
        let now = if now.is_finite() {
            now.min(last.max(self.base_virtual))
        } else {
            last
        };
        self.speed = speed;
        self.rebase(wall, now);
    }

    /// Wall seconds until source time `t` is due (0 if due now).
    pub fn wait_for(&self, wall: f64, t: f64) -> Option<f64> {
        match (self.playing, self.speed) {
            (false, _) => None,
            (true, Speed::Max) => Some(0.0),
            (true, Speed::Times(s)) => Some(((t - self.virtual_now(wall)) / s).max(0.0)),
        }
    }

    /// Playing?
    pub fn playing(&self) -> bool {
        self.playing
    }

    /// Current speed.
    pub fn speed(&self) -> Speed {
        self.speed
    }
}

pub(crate) struct Worker {
    pub(crate) cmd: Receiver<WorkerCmd>,
    pub(crate) ev: Sender<WorkerEvent>,
    pub(crate) io: Sender<IoCmd>,
    pub(crate) wake: Wake,
    pub(crate) spool: Option<u64>,
}

pub(crate) enum Flow {
    Continue,
    Stop,
}

pub(crate) fn default_config(id: &LoopId, period: Seconds) -> LoopConfig {
    LoopConfig {
        id: id.clone(),
        kind: LoopKind::Custom,
        pv_span: EuSpan::percent(),
        cv_span: EuSpan::percent(),
        form: EquationForm::Dependent,
        action: ControlAction::Reverse,
        update_period: period,
        pv_unit: None,
        cv_unit: Some("%".into()),
        provenance: Provenance {
            verified: false,
            source: "no metadata: spans assumed 0–100 %, instruction unknown".into(),
        },
        controller: None,
        links: Vec::new(),
        task_period: None,
    }
}

fn median_period(src: &mut dyn ReadOnlySource, columns: &[SignalId]) -> Seconds {
    // Sample the first rows to find the nominal period, then rewind.
    let mut times = Vec::new();
    for _ in 0..200 {
        match src.read_samples(columns) {
            Ok(s) => times.push(s.t.get()),
            Err(_) => break,
        }
    }
    if let Some(first) = times.first() {
        let _ = src.seek(Seconds::new(*first));
    }
    let mut d: Vec<f64> = times.windows(2).map(|w| w[1] - w[0]).collect();
    d.sort_by(f64::total_cmp);
    Seconds::new(d.get(d.len() / 2).copied().unwrap_or(1.0))
}

/// Re-reads each loop's configuration and returns the ones that differ from
/// `known`, which is updated. A failed read leaves the loop as it was.
fn changed_configs(known: &mut [LoopConfig], src: &mut dyn ReadOnlySource) -> Vec<LoopConfig> {
    let mut changed = Vec::new();
    for k in known.iter_mut() {
        if let Ok(new) = src.read_loop_config(&k.id)
            && new != *k
        {
            *k = new.clone();
            changed.push(new);
        }
    }
    changed
}

impl Worker {
    /// Sends the batched rows to the spool and the UI. Empty batches send
    /// nothing.
    fn flush(&self, batch: &mut Vec<Row>) -> Flow {
        if batch.is_empty() {
            return Flow::Continue;
        }
        let rows = std::mem::take(batch);
        if let Some(id) = self.spool {
            let _ = self.io.send(IoCmd::SpoolRows {
                id,
                rows: rows.clone(),
            });
        }
        self.send(WorkerEvent::Rows(rows))
    }

    pub(crate) fn send(&self, e: WorkerEvent) -> Flow {
        let mut e = e;
        loop {
            match self.ev.send_timeout(e, Duration::from_millis(50)) {
                Ok(()) => {
                    (self.wake)();
                    return Flow::Continue;
                }
                Err(SendTimeoutError::Disconnected(_)) => return Flow::Stop,
                Err(SendTimeoutError::Timeout(back)) => {
                    // The UI is behind; keep it awake and watch for Stop.
                    (self.wake)();
                    if self.cmd.try_iter().any(|c| c == WorkerCmd::Stop) {
                        return Flow::Stop;
                    }
                    e = back;
                }
            }
        }
    }

    fn open(
        &mut self,
        spec: SourceSpec,
        spool_dir: Option<PathBuf>,
    ) -> Result<(Box<dyn ReadOnlySource>, SourceInfo), String> {
        let err = |e: SourceError| e.to_string();
        let file_name = |p: &PathBuf| {
            p.file_name().map_or_else(
                || p.display().to_string(),
                |s| s.to_string_lossy().into_owned(),
            )
        };
        let scenario = match &spec {
            SourceSpec::Scenario(n) => Some(SimScenario::by_name(n).map_err(err)?),
            SourceSpec::ScenarioFile(p) => {
                let text = std::fs::read_to_string(p)
                    .map_err(|e| format!("cannot read {}: {e}", p.display()))?;
                let stem = p
                    .file_stem()
                    .map_or_else(|| "scenario".into(), |s| s.to_string_lossy().into_owned());
                Some(SimScenario::from_toml(&text, &p.display().to_string(), &stem).map_err(err)?)
            }
            _ => None,
        };
        // Columns: every signal a simulation offers, or every column of a
        // recording.
        #[allow(clippy::type_complexity)]
        let (mut src, columns, kind, name, description, historian): (
            Box<dyn ReadOnlySource>,
            Vec<SignalId>,
            SourceKind,
            String,
            String,
            bool,
        ) = match (scenario, &spec) {
            (Some(sc), _) => {
                let (name, desc) = (sc.title.clone(), sc.description.clone());
                let src = SimSource::new(sc, SystemTime::now()).map_err(err)?;
                let cols = src.all_signals();
                (Box::new(src), cols, SourceKind::Sim, name, desc, false)
            }
            (None, SourceSpec::Session(p)) => {
                let src = ReplaySource::open_session(p).map_err(err)?;
                let cols = src.columns().to_vec();
                let desc = p.display().to_string();
                (
                    Box::new(src),
                    cols,
                    SourceKind::Replay,
                    file_name(p),
                    desc,
                    false,
                )
            }
            (None, SourceSpec::Simple { path, config }) => {
                let src = ReplaySource::open_simple(path, (**config).clone()).map_err(err)?;
                let cols = src.columns().to_vec();
                let desc = path.display().to_string();
                (
                    Box::new(src),
                    cols,
                    SourceKind::Replay,
                    file_name(path),
                    desc,
                    true,
                )
            }
            (None, _) => return Err("internal: unknown source".into()),
        };
        let identity = src.identity().map_err(err)?;
        let summaries = src.list_loops().map_err(err)?;
        let time_range = src.time_range();

        let period = match kind {
            SourceKind::Sim => summaries
                .first()
                .and_then(|s| src.read_loop_config(&s.id).ok())
                .map_or(Seconds::new(1.0), |c| c.update_period),
            SourceKind::Replay | SourceKind::Live => median_period(src.as_mut(), &columns),
        };
        let mut warnings = Vec::new();
        let mut loops = Vec::new();
        for s in &summaries {
            match src.read_loop_config(&s.id) {
                Ok(c) => loops.push(c),
                Err(e) => {
                    warnings.push(format!(
                        "{}: {e}. Spans are assumed to be 0–100 % and the instruction is unknown; \
                         set them under Loop settings before you identify or tune.",
                        s.id
                    ));
                    loops.push(default_config(&s.id, period));
                }
            }
        }
        if historian {
            warnings.push(
                "Historian export: compression and interpolation distort the data and bias \
                 identification. Prefer a raw-rate recording."
                    .into(),
            );
        }
        let mut spool = None;
        if let (SourceKind::Sim, Some(dir)) = (kind, spool_dir) {
            let stamp = format_utc(SystemTime::now())
                .replace([':', '-'], "")
                .replace('.', "_");
            let safe: String = name
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                .collect();
            let path = dir.join("sessions").join(format!("{stamp}_{safe}.csv"));
            let meta = SessionMeta {
                app_version: env!("CARGO_PKG_VERSION").into(),
                controller: identity.clone(),
                poll_period_s: period.get(),
                loops: loops.clone(),
            };
            let id = crate::io::next_spool_id();
            self.spool = Some(id);
            let _ = self.io.send(IoCmd::SpoolStart {
                id,
                path: path.clone(),
                meta: Box::new(meta),
                columns: columns.clone(),
            });
            spool = Some(path);
        }
        let info = SourceInfo {
            kind,
            name,
            description,
            identity,
            loops,
            columns,
            period,
            time_range,
            warnings,
            historian,
            spool,
            spool_id: self.spool,
        };
        Ok((src, info))
    }

    fn run(&mut self, spec: SourceSpec, spool_dir: Option<PathBuf>) -> Result<(), String> {
        let (mut src, info) = self.open(spec, spool_dir)?;
        let columns = info.columns.clone();
        let kind = info.kind;
        let start_t = info.time_range.map_or(0.0, |(a, _)| a.get());
        let mut known: Vec<LoopConfig> = info.loops.clone();
        let mut next_cfg = start_t + CONFIG_EVERY;
        if let Flow::Stop = self.send(WorkerEvent::Opened(Box::new(info))) {
            return Ok(());
        }
        let clock = Instant::now();
        let wall = || clock.elapsed().as_secs_f64();
        let mut pacer = Pacer::new(start_t);
        pacer.set_playing(wall(), true, start_t);
        let mut last_t = start_t;
        let mut pending: Option<Row> = None;
        let mut ff_until: Option<f64> = None;
        let mut finished = false;
        let mut batch: Vec<Row> = Vec::new();
        let state = |p: &Pacer, ff: Option<f64>| {
            WorkerEvent::State(PlayState {
                playing: p.playing(),
                speed: p.speed(),
                fast_forward_to: ff.map(Seconds::new),
            })
        };
        if let Flow::Stop = self.send(state(&pacer, ff_until)) {
            return Ok(());
        }

        loop {
            // Wait for a command or until the pending row is due.
            let wait = if finished || (!pacer.playing() && ff_until.is_none()) {
                MAX_WAIT
            } else if ff_until.is_some() {
                Duration::ZERO
            } else {
                match &pending {
                    Some(r) => pacer
                        .wait_for(wall(), r.t.get())
                        .map_or(MAX_WAIT, |s| Duration::from_secs_f64(s.min(0.25))),
                    None => Duration::ZERO,
                }
            };
            let first = if wait.is_zero() {
                self.cmd.try_recv().ok()
            } else {
                match self.cmd.recv_timeout(wait) {
                    Ok(c) => Some(c),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return Ok(()),
                }
            };
            let mut changed = false;
            for c in first.into_iter().chain(self.cmd.try_iter()) {
                let now = wall();
                match c {
                    WorkerCmd::Stop => return Ok(()),
                    WorkerCmd::Play => {
                        pacer.set_playing(now, true, last_t);
                        changed = true;
                    }
                    WorkerCmd::Pause => {
                        pacer.set_playing(now, false, last_t);
                        changed = true;
                    }
                    WorkerCmd::Speed(s) => {
                        pacer.set_speed(now, s, last_t);
                        changed = true;
                    }
                    WorkerCmd::Seek(t) => {
                        if kind == SourceKind::Replay && src.seek(t).is_ok() {
                            pending = None;
                            batch.clear();
                            finished = false;
                            last_t = t.get();
                            pacer.rebase(now, t.get());
                            if let Flow::Stop = self.send(WorkerEvent::Reset) {
                                return Ok(());
                            }
                            changed = true;
                        }
                    }
                    WorkerCmd::FastForward(d) => {
                        if !finished && d.get() > 0.0 {
                            ff_until = Some(last_t + d.get());
                            changed = true;
                        }
                    }
                }
            }
            if changed && let Flow::Stop = self.send(state(&pacer, ff_until)) {
                return Ok(());
            }
            if finished || (!pacer.playing() && ff_until.is_none()) {
                continue;
            }

            // Produce every row that is due, in batches.
            let started = Instant::now();
            loop {
                if pending.is_none() {
                    match src.read_samples(&columns) {
                        Ok(s) => {
                            let t = s.t;
                            pending = Some(Row {
                                t,
                                utc: s.utc,
                                values: s.values.into_iter().map(|(_, v)| v).collect(),
                            });
                            if kind == SourceKind::Sim && t.get() >= next_cfg {
                                next_cfg = t.get() + CONFIG_EVERY;
                                let changed = changed_configs(&mut known, src.as_mut());
                                if !changed.is_empty() {
                                    // Rows before the change go first.
                                    if let Flow::Stop = self.flush(&mut batch) {
                                        return Ok(());
                                    }
                                    for config in changed {
                                        let ev = WorkerEvent::Config {
                                            config: Box::new(config),
                                            at: t,
                                        };
                                        if let Flow::Stop = self.send(ev) {
                                            return Ok(());
                                        }
                                    }
                                }
                            }
                        }
                        Err(SourceError::EndOfData) => {
                            finished = true;
                            break;
                        }
                        Err(e) => return Err(e.to_string()),
                    }
                }
                let Some(row) = pending.as_ref() else { break };
                let t = row.t.get();
                let due = match ff_until {
                    Some(_) => true,
                    None => t <= pacer.virtual_now(wall()) + 1e-9,
                };
                if !due {
                    break;
                }
                if let Some(target) = ff_until
                    && t >= target
                {
                    ff_until = None;
                    pacer.rebase(wall(), t);
                    if let Flow::Stop = self.send(state(&pacer, None)) {
                        return Ok(());
                    }
                }
                last_t = t;
                if let Some(r) = pending.take() {
                    batch.push(r);
                }
                if batch.len() >= MAX_BATCH || started.elapsed() > BATCH_TIME {
                    break;
                }
            }
            if let Flow::Stop = self.flush(&mut batch) {
                return Ok(());
            }
            if finished {
                pacer.set_playing(wall(), false, last_t);
                ff_until = None;
                if let Some(id) = self.spool {
                    let _ = self.io.send(IoCmd::SpoolFlush(id));
                }
                if let Flow::Stop = self.send(WorkerEvent::Finished) {
                    return Ok(());
                }
                if let Flow::Stop = self.send(state(&pacer, None)) {
                    return Ok(());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pacer_follows_speed_pause_and_rebase() {
        let mut p = Pacer::new(10.0);
        assert_eq!(p.virtual_now(5.0), 10.0);
        assert_eq!(p.wait_for(5.0, 11.0), None);
        p.set_playing(0.0, true, 10.0);
        assert_eq!(p.virtual_now(2.0), 12.0);
        assert_eq!(p.wait_for(2.0, 13.0), Some(1.0));
        // Speed 4× from wall 2 s (source 12 s).
        p.set_speed(2.0, Speed::Times(4.0), 12.0);
        assert_eq!(p.virtual_now(3.0), 16.0);
        assert_eq!(p.wait_for(3.0, 18.0), Some(0.5));
        // Pause at wall 3 s: source time stops at the last emitted row.
        p.set_playing(3.0, false, 15.5);
        assert_eq!(p.virtual_now(100.0), 15.5);
        p.set_playing(100.0, true, 15.5);
        assert_eq!(p.virtual_now(101.0), 19.5);
        p.set_speed(101.0, Speed::Max, 19.0);
        assert_eq!(p.wait_for(101.0, 1e9), Some(0.0));
        p.set_speed(102.0, Speed::Times(1.0), 30.0);
        assert_eq!(p.virtual_now(103.0), 31.0);
    }

    fn collect(
        h: &WorkerHandle,
        until: impl Fn(Option<&SourceInfo>, &[Row]) -> bool,
    ) -> (Option<SourceInfo>, Vec<Row>, usize) {
        let (mut info, mut rows, mut resets) = (None, Vec::new(), 0);
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline && !until(info.as_ref(), &rows) {
            match h.events.recv_timeout(Duration::from_millis(100)) {
                Ok(WorkerEvent::Opened(i)) => info = Some(*i),
                Ok(WorkerEvent::Rows(r)) => rows.extend(r),
                Ok(WorkerEvent::Reset) => {
                    resets += 1;
                    rows.clear();
                }
                Ok(WorkerEvent::Failed(e)) => panic!("worker failed: {e}"),
                _ => {}
            }
        }
        (info, rows, resets)
    }

    fn noop() -> Wake {
        Arc::new(|| {})
    }

    #[test]
    fn fast_forward_delivers_every_sample_in_order() {
        let (io_tx, _io_rx) = crossbeam_channel::unbounded();
        let h = spawn(
            SourceSpec::Scenario("cascade".into()),
            io_tx,
            None,
            None,
            noop(),
        )
        .unwrap();
        h.cmd
            .send(WorkerCmd::FastForward(Seconds::new(600.0)))
            .unwrap();
        let (info, rows, _) = collect(&h, |_, r| r.len() >= 2400);
        let info = info.unwrap();
        assert_eq!(info.kind, SourceKind::Sim);
        assert_eq!(info.loops.len(), 2);
        assert!(info.columns.len() >= 8);
        assert!(rows.len() >= 2400);
        for (k, r) in rows.iter().take(2400).enumerate() {
            assert!(
                (r.t.get() - 0.25 * k as f64).abs() < 1e-9,
                "row {k} at {}",
                r.t.get()
            );
            assert_eq!(r.values.len(), info.columns.len());
        }
        h.stop();
    }

    #[test]
    fn a_simulated_gain_change_is_reported_with_its_time_after_the_earlier_rows() {
        let (io_tx, _io_rx) = crossbeam_channel::unbounded();
        let h = spawn(
            SourceSpec::Scenario("retune".into()),
            io_tx,
            None,
            None,
            noop(),
        )
        .unwrap();
        h.cmd
            .send(WorkerCmd::FastForward(Seconds::new(2500.0)))
            .unwrap();
        let (mut last_row, mut change) = (-1.0_f64, None);
        let deadline = Instant::now() + Duration::from_secs(30);
        while change.is_none() && Instant::now() < deadline {
            match h.events.recv_timeout(Duration::from_millis(100)) {
                Ok(WorkerEvent::Rows(r)) => {
                    last_row = r.last().map_or(last_row, |x| x.t.get());
                }
                Ok(WorkerEvent::Config { config, at }) => change = Some((config, at, last_row)),
                Ok(WorkerEvent::Failed(e)) => panic!("worker failed: {e}"),
                _ => {}
            }
        }
        let (config, at, rows_before) = change.expect("no Config event");
        assert_eq!(config.id.0, "FIC112");
        // Gains change at 2400 s; the re-read is every 2 s of source time.
        assert!((2399.0..2403.0).contains(&at.get()), "at {}", at.get());
        // Every row sent before the event is earlier than it.
        assert!(rows_before < at.get(), "{rows_before} vs {}", at.get());
        h.stop();
    }

    #[test]
    fn replay_seek_resets_and_restarts_at_the_seek_time() {
        let path =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata/replay/basic.csv");
        let (io_tx, _io_rx) = crossbeam_channel::unbounded();
        let h = spawn(SourceSpec::Session(path), io_tx, None, None, noop()).unwrap();
        h.cmd.send(WorkerCmd::Pause).unwrap();
        let (info, _, _) = collect(&h, |i, _| i.is_some());
        let info = info.unwrap();
        let (t0, t1) = info.time_range.unwrap();
        let mid = Seconds::new((t0.get() + t1.get()) / 2.0);
        h.cmd.send(WorkerCmd::Seek(mid)).unwrap();
        h.cmd.send(WorkerCmd::Speed(Speed::Max)).unwrap();
        h.cmd.send(WorkerCmd::Play).unwrap();
        let (_, rows, resets) = collect(&h, |_, r| r.last().is_some_and(|x| x.t >= t1));
        assert_eq!(resets, 1);
        assert!(rows.first().unwrap().t.get() >= mid.get() - 1e-9);
        assert_eq!(rows.last().unwrap().t, t1);
        h.stop();
    }
}
