//! The live controller source in the worker thread, and the one-off
//! discovery thread of the Connect dialog.
//!
//! Everything here talks to `lt-comms` only through [`ReadOnlySource`]
//! (`CLAUDE.md` §3). The connection runs through the CIP allowlist proxy
//! inside `CipSource`; this module never sees a socket.
//!
//! The live loop polls PV, SP, CV and mode of every loop once per poll
//! period, on its own clock. Rows go to the spool always and to the UI when
//! the UI channel has room (otherwise they are counted as dropped). Every
//! 5 s it re-reads each loop's configuration, reports the connection state
//! and counters, and flushes the spool. On a proxy alarm it stops reading,
//! keeps the data on screen and waits for the user to close the source.

use crate::io::IoCmd;
use crate::worker::{Flow, Row, SourceInfo, SourceKind, Wake, Worker, WorkerCmd, WorkerEvent};
use crossbeam_channel::{Receiver, RecvTimeoutError, TrySendError, unbounded};
use lt_comms::{CipSource, ConnectSpec, LoopSelection, ReadOnlySource, SourceError};
use lt_core::config::{
    ConnectionStatus, ControllerIdentity, LoopConfig, LoopId, LoopMode, LoopSummary, SignalId,
    SignalKind, SourceDiagnostics,
};
use lt_core::events::{AuditEvent, ProxyAlarm};
use lt_core::session::SessionMeta;
use lt_core::time::format_utc;
use lt_core::units::Seconds;
use lt_diag::{EventDetector, EventThresholds, LoopPoint};
use lt_report::AuditLog;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

/// How often the configuration is re-read and the status reported.
const SLOW_PERIOD: Duration = Duration::from_secs(5);

/// What to connect to. Compared by identity, not by value.
#[derive(Debug, Clone)]
pub struct LiveSpec {
    /// The connection.
    pub connect: Arc<ConnectSpec>,
    /// A tag-map file to read in the worker (it replaces the loop
    /// selection), so that the UI thread never reads a file.
    pub map_path: Option<PathBuf>,
}

impl PartialEq for LiveSpec {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.connect, &other.connect) && self.map_path == other.map_path
    }
}

impl LiveSpec {
    /// Short label: address and path.
    pub fn label(&self) -> String {
        format!(
            "controller {} path {}",
            self.connect.address, self.connect.path
        )
    }
}

/// Connection state and counters of a live source.
#[derive(Debug, Clone, PartialEq)]
pub struct LiveStatus {
    /// Connection state.
    pub status: ConnectionStatus,
    /// Proxy and timing counters.
    pub diagnostics: Option<SourceDiagnostics>,
    /// Rows the UI could not take (still spooled).
    pub dropped_rows: u64,
    /// The last communication error, if the last poll failed.
    pub last_error: Option<String>,
    /// Polls that took longer than the poll period.
    pub late_polls: u64,
}

fn columns_for(loops: &[LoopConfig]) -> Vec<SignalId> {
    let mut cols = Vec::with_capacity(loops.len() * 4);
    for c in loops {
        for kind in [
            SignalKind::Pv,
            SignalKind::Sp,
            SignalKind::Cv,
            SignalKind::Mode,
        ] {
            cols.push(SignalId {
                loop_id: c.id.clone(),
                kind,
            });
        }
    }
    cols
}

fn controller_label(spec: &ConnectSpec) -> String {
    format!("{} path {}", spec.address, spec.path)
}

/// Writes audit events; a failure to write is logged, never fatal.
struct Audit(Option<AuditLog>);

impl Audit {
    fn open(path: Option<PathBuf>) -> Self {
        Self(path.and_then(|p| match AuditLog::open(&p) {
            Ok(l) => Some(l),
            Err(e) => {
                tracing::warn!("audit log not written: {e}");
                None
            }
        }))
    }

    fn log(&mut self, e: &AuditEvent) {
        if let Some(l) = self.0.as_mut()
            && let Err(err) = l.append(e)
        {
            tracing::warn!("audit log: {err}");
        }
    }
}

impl Worker {
    /// Runs a live source until Stop.
    pub(crate) fn run_live(
        &mut self,
        spec: LiveSpec,
        spool_dir: Option<PathBuf>,
        audit_path: Option<PathBuf>,
    ) -> Result<(), String> {
        let mut audit = Audit::open(audit_path);
        let mut connect = (*spec.connect).clone();
        if let Some(p) = &spec.map_path {
            let text = std::fs::read_to_string(p)
                .map_err(|e| format!("cannot read the tag map {}: {e}", p.display()))?;
            let map = lt_comms::cip::TagMapFile::parse(&text)
                .map_err(|e| format!("tag map {}: {e}", p.display()))?;
            connect.loops = LoopSelection::Map(map);
        }
        let controller = controller_label(&connect);
        let poll = connect.poll_period;
        let max_rate = connect.max_requests_per_s;
        let discovering = matches!(connect.loops, LoopSelection::Discover { .. });
        let mut src = CipSource::new(connect).map_err(|e| e.to_string())?;

        // Open: identity, loops and configurations.
        let opened = (|| -> Result<(ControllerIdentity, Vec<LoopSummary>), SourceError> {
            Ok((src.identity()?, src.list_loops()?))
        })();
        let (identity, summaries) = match opened {
            Ok(x) => x,
            Err(e) => return Err(self.fail(&mut audit, &controller, e)),
        };
        audit.log(&AuditEvent::Connect {
            time: SystemTime::now(),
            controller: controller.clone(),
            poll_period_s: poll.get(),
            max_requests_per_s: Some(max_rate),
        });
        if discovering {
            audit.log(&AuditEvent::Discovery {
                time: SystemTime::now(),
                controller: controller.clone(),
                loops_found: summaries.len(),
                notes: src.notes().to_vec(),
            });
        }
        let mut warnings: Vec<String> = src.notes().to_vec();
        let mut loops = Vec::with_capacity(summaries.len());
        for s in &summaries {
            match src.read_loop_config(&s.id) {
                Ok(c) => loops.push(c),
                Err(SourceError::ProxyAlarm(a)) => {
                    return Err(self.fail(&mut audit, &controller, SourceError::ProxyAlarm(a)));
                }
                Err(e) => {
                    warnings.push(format!(
                        "{}: configuration not read ({e}). Spans are assumed to be 0–100 %; \
                         set them under Loop settings before you identify or tune.",
                        s.id
                    ));
                    let mut c = crate::worker::default_config(&s.id, poll);
                    c.kind = s.kind;
                    loops.push(c);
                }
            }
        }
        if loops.is_empty() {
            warnings.push("No loops to read.".into());
        }
        audit.log(&AuditEvent::TagsRead {
            time: SystemTime::now(),
            tags: loops.iter().map(|c| c.id.to_string()).collect(),
        });
        let columns = columns_for(&loops);
        let spool = self.start_spool(spool_dir, &identity, poll, &loops, &columns);
        let info = SourceInfo {
            kind: SourceKind::Live,
            name: identity.name.clone(),
            description: controller.clone(),
            identity,
            loops: loops.clone(),
            columns: columns.clone(),
            period: poll,
            time_range: None,
            warnings,
            historian: false,
            spool,
            spool_id: self.spool,
        };
        if let Flow::Stop = self.send(WorkerEvent::Opened(Box::new(info))) {
            return Ok(());
        }

        let mut detectors: Vec<EventDetector> = loops
            .iter()
            .map(|c| EventDetector::new(EventThresholds::default(), c, poll))
            .collect();
        let mut status = LiveStatus {
            status: src.status(),
            diagnostics: src.diagnostics(),
            dropped_rows: 0,
            last_error: None,
            late_polls: 0,
        };
        let period = Duration::from_secs_f64(poll.get());
        let mut next = Instant::now();
        let mut slow_at = Instant::now() + SLOW_PERIOD;
        let mut last_t = Seconds::new(0.0);
        let reason = loop {
            // Wait for the next poll, watching for Stop.
            let wait = next.saturating_duration_since(Instant::now());
            match self.cmd.recv_timeout(wait) {
                Ok(WorkerCmd::Stop) | Err(RecvTimeoutError::Disconnected) => {
                    break "closed by the user".to_owned();
                }
                // Play, pause, speed and seek do not apply to a live source.
                Ok(_) => continue,
                Err(RecvTimeoutError::Timeout) => {}
            }
            let now = Instant::now();
            next += period;
            if next < now {
                status.late_polls += 1;
                next = now + period;
            }

            match src.read_samples(&columns) {
                Ok(s) => {
                    last_t = s.t;
                    status.last_error = None;
                    let row = Row {
                        t: s.t,
                        utc: s.utc,
                        values: s.values.into_iter().map(|(_, v)| v).collect(),
                    };
                    let markers = detect(&mut detectors, &loops, &row);
                    if let Some(id) = self.spool {
                        let _ = self.io.send(IoCmd::SpoolRows {
                            id,
                            rows: vec![row.clone()],
                        });
                    }
                    match self.ev.try_send(WorkerEvent::Rows(vec![row])) {
                        Ok(()) => {}
                        Err(TrySendError::Full(_)) => status.dropped_rows += 1,
                        Err(TrySendError::Disconnected(_)) => break "closed".to_owned(),
                    }
                    if !markers.is_empty()
                        && let Flow::Stop = self.send(WorkerEvent::Markers(markers))
                    {
                        break "closed".to_owned();
                    }
                    (self.wake)();
                }
                Err(SourceError::ProxyAlarm(a)) => {
                    self.alarm(&mut audit, &controller, &a);
                    status.status = src.status();
                    status.diagnostics = src.diagnostics();
                    let _ = self.send(WorkerEvent::Live(Box::new(status.clone())));
                    // Keep the data on screen; never reconnect by itself.
                    loop {
                        match self.cmd.recv() {
                            Ok(WorkerCmd::Stop) | Err(_) => return Ok(()),
                            Ok(_) => {}
                        }
                    }
                }
                Err(e) => {
                    let text = e.to_string();
                    if status.last_error.as_deref() != Some(text.as_str()) {
                        tracing::warn!("{controller}: {text}");
                    }
                    status.last_error = Some(text);
                    // Report the state change at once.
                    slow_at = Instant::now();
                }
            }

            if Instant::now() >= slow_at {
                slow_at = Instant::now() + SLOW_PERIOD;
                if status.last_error.is_none() {
                    let mut markers = Vec::new();
                    for (i, c) in loops.iter_mut().enumerate() {
                        match src.read_loop_config(&c.id) {
                            Ok(new) => {
                                if let Some(e) = detectors[i].config(last_t, &new) {
                                    markers.push((c.id.clone(), e));
                                    *c = new.clone();
                                    if let Flow::Stop = self.send(WorkerEvent::Config {
                                        config: Box::new(new),
                                        at: last_t,
                                    }) {
                                        return Ok(());
                                    }
                                }
                            }
                            Err(SourceError::ProxyAlarm(_)) => break,
                            Err(_) => {}
                        }
                    }
                    if !markers.is_empty()
                        && let Flow::Stop = self.send(WorkerEvent::Markers(markers))
                    {
                        break "closed".to_owned();
                    }
                }
                status.status = src.status();
                status.diagnostics = src.diagnostics();
                if let Flow::Stop = self.send(WorkerEvent::Live(Box::new(status.clone()))) {
                    break "closed".to_owned();
                }
                if let Some(id) = self.spool {
                    let _ = self.io.send(IoCmd::SpoolFlush(id));
                }
            }
        };
        audit.log(&AuditEvent::Disconnect {
            time: SystemTime::now(),
            controller,
            reason,
        });
        Ok(())
    }

    /// Logs and reports an alarm.
    fn alarm(&mut self, audit: &mut Audit, controller: &str, a: &ProxyAlarm) {
        tracing::error!("CIP proxy alarm on {controller}: {}", a.reason);
        audit.log(&AuditEvent::ProxyAlarm(a.clone()));
        audit.log(&AuditEvent::Disconnect {
            time: SystemTime::now(),
            controller: controller.to_owned(),
            reason: format!("CIP proxy alarm: {}", a.reason),
        });
        let _ = self.send(WorkerEvent::Alarm(Box::new(a.clone())));
    }

    /// Handles a failure while opening; returns the message for `Failed`.
    fn fail(&mut self, audit: &mut Audit, controller: &str, e: SourceError) -> String {
        if let SourceError::ProxyAlarm(a) = &e {
            self.alarm(audit, controller, a);
        }
        e.to_string()
    }

    fn start_spool(
        &mut self,
        spool_dir: Option<PathBuf>,
        identity: &ControllerIdentity,
        poll: Seconds,
        loops: &[LoopConfig],
        columns: &[SignalId],
    ) -> Option<PathBuf> {
        let dir = spool_dir?;
        let stamp = format_utc(SystemTime::now())
            .replace([':', '-'], "")
            .replace('.', "_");
        let safe: String = identity
            .name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        let path = dir
            .join("sessions")
            .join(format!("{stamp}_live_{safe}.csv"));
        let id = crate::io::next_spool_id();
        self.spool = Some(id);
        let _ = self.io.send(IoCmd::SpoolStart {
            id,
            path: path.clone(),
            meta: Box::new(SessionMeta {
                app_version: env!("CARGO_PKG_VERSION").into(),
                controller: identity.clone(),
                poll_period_s: poll.get(),
                loops: loops.to_vec(),
            }),
            columns: columns.to_vec(),
        });
        Some(path)
    }
}

/// Runs the event detectors over one row (columns from [`columns_for`]).
fn detect(
    detectors: &mut [EventDetector],
    loops: &[LoopConfig],
    row: &Row,
) -> Vec<(LoopId, lt_diag::Event)> {
    let mut out = Vec::new();
    for (i, (d, c)) in detectors.iter_mut().zip(loops).enumerate() {
        let v = |k: usize| row.values.get(4 * i + k).copied().unwrap_or(f64::NAN);
        let mode = v(3);
        let p = LoopPoint {
            t: row.t,
            sp: v(1),
            cv: v(2),
            mode: if mode.is_finite() {
                LoopMode::from_code(mode)
            } else {
                LoopMode::Unknown
            },
        };
        out.extend(d.push(p).into_iter().map(|e| (c.id.clone(), e)));
    }
    out
}

/// The result of a discovery run for the Connect dialog.
#[derive(Debug, Clone)]
pub struct Discovered {
    /// Controller identity.
    pub identity: ControllerIdentity,
    /// Loops found.
    pub loops: Vec<LoopSummary>,
    /// Notes (skipped arrays, unreadable templates).
    pub notes: Vec<String>,
}

/// Runs discovery on its own thread and returns the result through a
/// channel the dialog polls. The connection closes when it is done.
pub fn spawn_discovery(spec: ConnectSpec, wake: Wake) -> Receiver<Result<Discovered, String>> {
    let (tx, rx) = unbounded();
    let spawned = std::thread::Builder::new()
        .name("discovery".into())
        .spawn(move || {
            let result = (|| {
                let mut src = CipSource::new(spec).map_err(|e| e.to_string())?;
                let identity = src.identity().map_err(|e| e.to_string())?;
                let loops = src.list_loops().map_err(|e| e.to_string())?;
                Ok(Discovered {
                    identity,
                    loops,
                    notes: src.notes().to_vec(),
                })
            })();
            let _ = tx.send(result);
            wake();
        });
    if let Err(e) = spawned {
        let (tx, rx) = unbounded();
        let _ = tx.send(Err(format!("cannot start discovery: {e}")));
        return rx;
    }
    rx
}

#[cfg(test)]
mod tests {
    use super::*;
    use lt_comms::cip::{CipPath, PlcFamily};

    #[test]
    fn live_specs_compare_by_identity() {
        let c = Arc::new(ConnectSpec::new(
            "10.0.0.5",
            CipPath::parse("1,0").unwrap(),
            PlcFamily::ControlLogix,
            LoopSelection::Tags(Vec::new()),
        ));
        let a = LiveSpec {
            connect: Arc::clone(&c),
            map_path: None,
        };
        assert_eq!(a, a.clone());
        let b = LiveSpec {
            connect: Arc::new((*c).clone()),
            map_path: None,
        };
        assert_ne!(a, b);
        assert_eq!(a.label(), "controller 10.0.0.5 path 1,0");
    }

    #[test]
    fn a_closed_port_fails_and_reports() {
        // Nothing listens on this port; opening must fail, not hang.
        let port = {
            let l = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
            l.local_addr().unwrap().port()
        };
        let mut c = ConnectSpec::new(
            &format!("127.0.0.1:{port}"),
            CipPath::parse("1,0").unwrap(),
            PlcFamily::ControlLogix,
            LoopSelection::Discover {
                p_pide_types: Vec::new(),
            },
        );
        c.poll_period = Seconds::new(0.05);
        let rx = spawn_discovery(c, Arc::new(|| {}));
        let r = rx.recv_timeout(Duration::from_secs(60)).unwrap();
        assert!(r.is_err());
    }
}

/// The live worker against the CIP library's `ab_server` test server (built by
/// `cargo xtask ab-server`).
#[cfg(test)]
mod ab_server {
    use super::*;
    use crate::worker::{SourceSpec, spawn};
    use lt_comms::cip::{CipPath, PlcFamily};
    use std::process::{Child, Command, Stdio};

    struct Server(Child, u16);

    impl Drop for Server {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn server() -> Server {
        let name = if cfg!(windows) {
            "ab_server.exe"
        } else {
            "ab_server"
        };
        let exe = std::env::var_os("LT_AB_SERVER")
            .map(PathBuf::from)
            .or_else(|| {
                let me = std::env::current_exe().ok()?;
                me.ancestors()
                    .map(|d| d.join("ab_server").join(name))
                    .find(|p| p.is_file())
            })
            .expect("ab_server not found: run `cargo xtask ab-server`");
        let port = std::net::TcpListener::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let mut cmd = Command::new(exe);
        cmd.args(["--plc=ControlLogix", "--path=1,0"])
            .arg(format!("--port={port}"))
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        for t in ["PV:REAL[1]", "SP:REAL[1]", "CV:REAL[1]", "Man:BOOL[1]"] {
            cmd.arg(format!("--tag={t}"));
        }
        let child = cmd.spawn().unwrap();
        let t0 = Instant::now();
        while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(t0.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(20));
        }
        Server(child, port)
    }

    #[test]
    fn live_worker_polls_spools_and_audits() {
        let srv = server();
        let dir = std::env::temp_dir().join(format!("lt-live-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let map = dir.join("map.toml");
        std::fs::write(
            &map,
            "[loops.TIC1]\nkind = \"custom\"\npv = \"PV\"\nsp = \"SP\"\ncv = \"CV\"\n\
             mode = { manual = \"Man\" }\npv_span = [0.0, 100.0]\ncv_span = [0.0, 100.0]\n",
        )
        .unwrap();
        let mut c = ConnectSpec::new(
            &format!("127.0.0.1:{}", srv.1),
            CipPath::parse("1,0").unwrap(),
            PlcFamily::ControlLogix,
            LoopSelection::Tags(Vec::new()),
        );
        c.poll_period = Seconds::new(0.1);
        c.packing = false;
        let spec = SourceSpec::Controller(LiveSpec {
            connect: Arc::new(c),
            map_path: Some(map),
        });
        let (io_tx, io_rx) = unbounded();
        let audit = dir.join("audit.jsonl");
        let h = spawn(
            spec,
            io_tx,
            Some(dir.clone()),
            Some(audit.clone()),
            Arc::new(|| {}),
        )
        .unwrap();
        let (mut opened, mut rows, mut live) = (None, 0, None);
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline && (rows < 10 || live.is_none()) {
            match h.events.recv_timeout(Duration::from_millis(100)) {
                Ok(WorkerEvent::Opened(i)) => opened = Some(*i),
                Ok(WorkerEvent::Rows(r)) => rows += r.len(),
                Ok(WorkerEvent::Live(s)) => live = Some(*s),
                Ok(WorkerEvent::Failed(e)) => panic!("{e}"),
                Ok(WorkerEvent::Alarm(a)) => panic!("alarm: {}", a.reason),
                _ => {}
            }
        }
        let info = opened.unwrap();
        assert_eq!(info.kind, SourceKind::Live);
        assert_eq!(info.loops.len(), 1);
        assert_eq!(info.columns.len(), 4);
        assert!(rows >= 10, "{rows} rows");
        let live = live.unwrap();
        assert_eq!(live.status, ConnectionStatus::Connected);
        assert_eq!(live.diagnostics.unwrap().requests_denied, 0);
        h.stop();
        // The spool was started and fed.
        let cmds: Vec<IoCmd> = io_rx.try_iter().collect();
        assert!(cmds.iter().any(|c| matches!(c, IoCmd::SpoolStart { .. })));
        assert!(cmds.iter().any(|c| matches!(c, IoCmd::SpoolRows { .. })));
        // Connect, tags read and (after Stop) disconnect are in the audit log.
        let t0 = Instant::now();
        loop {
            let events = lt_report::audit::read_all(&audit).unwrap_or_default();
            if events
                .iter()
                .any(|e| matches!(e, AuditEvent::Disconnect { .. }))
            {
                assert!(matches!(events[0], AuditEvent::Connect { .. }));
                break;
            }
            assert!(t0.elapsed() < Duration::from_secs(10), "{events:?}");
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
