//! `loopadvisor-cli`: headless access to LoopAdvisor data sources.
//!
//! `stream` prints samples from the simulator, a replay file or a live
//! controller as CSV on standard output; `discover` lists the loops of a
//! controller; `check-emulator` compares a recorded CV with the instruction
//! emulator; `diagnose` runs the loop-health checks on a scenario or a
//! session; `report` writes the MOC report for one loop; `scenarios` lists the built-in simulation scenarios. Live
//! access is read-only and goes through the CIP allowlist proxy.

mod diagnose;
mod report;

use anyhow::{Context, Result, anyhow, bail};
use lt_comms::cip::{CipPath, MAX_REQUESTS_PER_S, PlcFamily, TagMapFile};
use lt_comms::{
    CipSource, ConnectSpec, LoopSelection, ReadOnlySource, ReplaySource, SimScenario, SimSource,
    SourceError,
};
use lt_core::config::{LoopKind, SignalId, SignalKind};
use lt_core::time::format_utc;
use lt_core::units::Seconds;
use std::io::{BufWriter, Write};
use std::time::{Instant, SystemTime};

const USAGE: &str = "\
loopadvisor-cli - LoopAdvisor headless tool (read-only)

USAGE:
    loopadvisor-cli stream --source sim [--scenario NAME | --scenario-file FILE.toml] [--seconds N]
    loopadvisor-cli stream --source replay --file SESSION.csv
    loopadvisor-cli stream --source cip --address IP[:PORT] [CONNECTION] LOOPS [--seconds N]
    loopadvisor-cli discover --address IP[:PORT] [CONNECTION]
    loopadvisor-cli check-emulator --session SESSION.csv [--loop ID] [--tolerance PCT]
    loopadvisor-cli diagnose (--scenario NAME | --scenario-file FILE.toml | --session SESSION.csv)
                    [--seconds N] [--loop ID] [--json]
    loopadvisor-cli report (--scenario NAME | --scenario-file FILE.toml | --session SESSION.csv)
                    --out DIR [--seconds N] [--loop ID] [--engineer NAME] [--xlsx]
    loopadvisor-cli scenarios
    loopadvisor-cli --help | --version

CONNECTION (all optional):
    --path 1,0                CIP path from the Ethernet port to the CPU
    --family controllogix     or compactlogix
    --poll-ms 250             poll period, at least 50 ms
    --rate 20                 request cap per second, at most 20
    --p-pide TYPE             AOI type to treat as P_PIDE (repeatable)
    --no-packing              no Multiple Service Packets (test servers)
    --capture FILE            write the CIP traffic to FILE for diagnosis

LOOPS (stream --source cip; one of):
    --tags KIND:TAG,...       KIND is pid, pide, ppid or p_pide
    --map FILE.toml           a tag-map file
    --discover                every loop that discovery finds

report records one loop (the first unless --loop), identifies a model from the data
before any gain change, tunes, detects a gain change from the configuration
reads, verifies the response to the first setpoint step after it and writes
ID-report.html, ID-report.csv and, with --xlsx, ID-report.xlsx into DIR. Try
--scenario retune --seconds 4800.

diagnose runs a scenario for --seconds (default 3600) of simulated time and
uses its true process models; a session uses no model unless identified.
The default scenario is fopdt-basic. Live data and discovery only read; the
proxy blocks anything else and stops with an alarm.
";

/// A live connection from the command line.
#[derive(Debug, Clone, PartialEq, Default)]
struct Conn {
    address: Option<String>,
    path: Option<String>,
    family: Option<String>,
    poll_ms: Option<f64>,
    rate: Option<f64>,
    p_pide: Vec<String>,
    packing: bool,
    capture: Option<String>,
    tags: Option<String>,
    map: Option<String>,
    discover: bool,
}

impl Conn {
    /// Checks the options; `loops` says whether a loop selection is needed.
    fn check(&self, loops: bool) -> Result<()> {
        if self.address.is_none() {
            bail!("--address is required");
        }
        let n = [self.tags.is_some(), self.map.is_some(), self.discover]
            .iter()
            .filter(|b| **b)
            .count();
        if loops && n != 1 {
            bail!("give exactly one of --tags, --map or --discover");
        }
        if !loops && n != 0 {
            bail!("discover takes no --tags, --map or --discover");
        }
        Ok(())
    }

    fn spec(&self, loops: LoopSelection) -> Result<ConnectSpec> {
        let path = CipPath::parse(self.path.as_deref().unwrap_or("1,0"))
            .map_err(|e| anyhow!("--path: {}", e.0))?;
        let family = match self
            .family
            .as_deref()
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            None | Some("controllogix") => PlcFamily::ControlLogix,
            Some("compactlogix") => PlcFamily::CompactLogix,
            Some(o) => bail!("--family: '{o}' is not controllogix or compactlogix"),
        };
        let mut s = ConnectSpec::new(
            self.address.as_deref().unwrap_or_default(),
            path,
            family,
            loops,
        );
        if let Some(ms) = self.poll_ms {
            s.poll_period = Seconds::new(ms / 1000.0);
        }
        s.max_requests_per_s = self.rate.unwrap_or(MAX_REQUESTS_PER_S);
        s.packing = self.packing;
        s.capture = self.capture.is_some();
        s.validate()?;
        Ok(s)
    }

    fn p_pide_types(&self) -> Vec<String> {
        if self.p_pide.is_empty() {
            vec!["P_PIDE".into()]
        } else {
            self.p_pide.clone()
        }
    }

    fn selection(&self) -> Result<LoopSelection> {
        if let Some(t) = &self.tags {
            return Ok(LoopSelection::Tags(parse_tags(t)?));
        }
        if let Some(m) = &self.map {
            let text =
                std::fs::read_to_string(m).with_context(|| format!("cannot read tag map {m}"))?;
            let map = TagMapFile::parse(&text).map_err(|e| anyhow!("tag map {m}: {e}"))?;
            return Ok(LoopSelection::Map(map));
        }
        Ok(LoopSelection::Discover {
            p_pide_types: self.p_pide_types(),
        })
    }
}

/// Parses `KIND:TAG,KIND:TAG`.
fn parse_tags(text: &str) -> Result<Vec<(LoopKind, String)>> {
    let mut out = Vec::new();
    for item in text.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let (kind, tag) = item
            .split_once(':')
            .ok_or_else(|| anyhow!("--tags: '{item}' is not KIND:TAG"))?;
        let kind = match kind.to_ascii_lowercase().as_str() {
            "pid" => LoopKind::Pid,
            "pide" => LoopKind::Pide,
            "ppid" => LoopKind::Ppid,
            "p_pide" => LoopKind::PPide,
            o => bail!("--tags: '{o}' is not pid, pide, ppid or p_pide"),
        };
        out.push((kind, tag.to_owned()));
    }
    if out.is_empty() {
        bail!("--tags is empty");
    }
    Ok(out)
}

#[derive(Debug, PartialEq)]
enum Command {
    Help,
    Version,
    Scenarios,
    StreamSim {
        scenario: String,
        seconds: f64,
    },
    StreamSimFile {
        file: String,
        seconds: f64,
    },
    StreamReplay {
        file: String,
    },
    StreamCip {
        conn: Conn,
        seconds: f64,
    },
    Discover {
        conn: Conn,
    },
    CheckEmulator {
        file: String,
        loop_id: Option<String>,
        tolerance: f64,
    },
    Report {
        input: DiagInput,
        seconds: f64,
        loop_id: Option<String>,
        out: String,
        engineer: Option<String>,
        xlsx: bool,
    },
    Diagnose {
        input: DiagInput,
        seconds: f64,
        loop_id: Option<String>,
        json: bool,
    },
}

#[derive(Debug, PartialEq)]
enum DiagInput {
    Scenario(String),
    ScenarioFile(String),
    Session(String),
}

fn parse_args(args: &[String]) -> Result<Command> {
    let mut it = args.iter();
    let Some(first) = it.next() else {
        return Ok(Command::Help);
    };
    match first.as_str() {
        "-h" | "--help" | "help" => return Ok(Command::Help),
        "-V" | "--version" => return Ok(Command::Version),
        "scenarios" => return Ok(Command::Scenarios),
        "stream" | "discover" | "check-emulator" | "diagnose" | "report" => {}
        other => bail!("unknown command '{other}'\n\n{USAGE}"),
    }
    let (mut source, mut scenario, mut scenario_file, mut seconds, mut file) =
        (None, None, None, None, None);
    let mut conn = Conn {
        packing: true,
        ..Conn::default()
    };
    let (mut session, mut loop_id, mut tolerance, mut json) = (None, None, 1.0, false);
    let (mut out, mut engineer, mut xlsx) = (None, None, false);
    while let Some(flag) = it.next() {
        let mut value = || {
            it.next()
                .cloned()
                .ok_or_else(|| anyhow!("{flag} needs a value"))
        };
        match flag.as_str() {
            "--source" => source = Some(value()?),
            "--scenario" => scenario = Some(value()?),
            "--scenario-file" => scenario_file = Some(value()?),
            "--seconds" => {
                let v = value()?;
                let s: f64 = v
                    .parse()
                    .with_context(|| format!("--seconds: '{v}' is not a number"))?;
                if !(s.is_finite() && s > 0.0) {
                    bail!("--seconds must be a positive number");
                }
                seconds = Some(s);
            }
            "--file" => file = Some(value()?),
            "--address" => conn.address = Some(value()?),
            "--path" => conn.path = Some(value()?),
            "--family" => conn.family = Some(value()?),
            "--poll-ms" => {
                let v = value()?;
                conn.poll_ms = Some(
                    v.parse()
                        .with_context(|| format!("--poll-ms: '{v}' is not a number"))?,
                );
            }
            "--rate" => {
                let v = value()?;
                conn.rate = Some(
                    v.parse()
                        .with_context(|| format!("--rate: '{v}' is not a number"))?,
                );
            }
            "--p-pide" => conn.p_pide.push(value()?),
            "--no-packing" => conn.packing = false,
            "--capture" => conn.capture = Some(value()?),
            "--tags" => conn.tags = Some(value()?),
            "--map" => conn.map = Some(value()?),
            "--discover" => conn.discover = true,
            "--session" => session = Some(value()?),
            "--json" => json = true,
            "--out" => out = Some(value()?),
            "--engineer" => engineer = Some(value()?),
            "--xlsx" => xlsx = true,
            "--loop" => loop_id = Some(value()?),
            "--tolerance" => {
                let v = value()?;
                let t: f64 = v
                    .parse()
                    .with_context(|| format!("--tolerance: '{v}' is not a number"))?;
                if !(t.is_finite() && t > 0.0) {
                    bail!("--tolerance must be a positive number");
                }
                tolerance = t;
            }
            other => bail!("unknown option '{other}'\n\n{USAGE}"),
        }
    }
    if first == "report" {
        let input = match (scenario, scenario_file, session) {
            (Some(s), None, None) => DiagInput::Scenario(s),
            (None, Some(f), None) => DiagInput::ScenarioFile(f),
            (None, None, Some(f)) => DiagInput::Session(f),
            _ => bail!("report needs exactly one of --scenario, --scenario-file or --session"),
        };
        return Ok(Command::Report {
            input,
            seconds: seconds.unwrap_or(3600.0),
            loop_id,
            out: out.ok_or_else(|| anyhow!("report needs --out DIR"))?,
            engineer,
            xlsx,
        });
    }
    if first == "diagnose" {
        let input = match (scenario, scenario_file, session) {
            (Some(s), None, None) => DiagInput::Scenario(s),
            (None, Some(f), None) => DiagInput::ScenarioFile(f),
            (None, None, Some(f)) => DiagInput::Session(f),
            _ => bail!("diagnose needs exactly one of --scenario, --scenario-file or --session"),
        };
        return Ok(Command::Diagnose {
            input,
            seconds: seconds.unwrap_or(3600.0),
            loop_id,
            json,
        });
    }
    let seconds = seconds.unwrap_or(60.0);
    match first.as_str() {
        "discover" => {
            conn.check(false)?;
            return Ok(Command::Discover { conn });
        }
        "check-emulator" => {
            return Ok(Command::CheckEmulator {
                file: session.ok_or_else(|| anyhow!("check-emulator needs --session"))?,
                loop_id,
                tolerance,
            });
        }
        _ => {}
    }
    match source.as_deref() {
        Some("sim") => match (scenario, scenario_file) {
            (Some(_), Some(_)) => bail!("use either --scenario or --scenario-file, not both"),
            (None, Some(file)) => Ok(Command::StreamSimFile { file, seconds }),
            (scenario, None) => Ok(Command::StreamSim {
                scenario: scenario.unwrap_or_else(|| "fopdt-basic".into()),
                seconds,
            }),
        },
        Some("replay") => Ok(Command::StreamReplay {
            file: file.ok_or_else(|| anyhow!("--source replay needs --file"))?,
        }),
        Some("cip") => {
            conn.check(true)?;
            Ok(Command::StreamCip { conn, seconds })
        }
        Some(other) => bail!("unknown source '{other}' (use sim, replay or cip)"),
        None => bail!("stream needs --source\n\n{USAGE}"),
    }
}

fn stream_signals(
    src: &mut dyn ReadOnlySource,
    signals: &[SignalId],
    max_samples: Option<u64>,
) -> Result<()> {
    let stdout = std::io::stdout();
    let mut out = BufWriter::new(stdout.lock());
    write!(out, "t_s,utc")?;
    for s in signals {
        write!(out, ",{s}")?;
    }
    writeln!(out)?;
    let mut n = 0u64;
    loop {
        if max_samples.is_some_and(|m| n >= m) {
            break;
        }
        let sample = match src.read_samples(signals) {
            Ok(s) => s,
            Err(SourceError::EndOfData) => break,
            Err(e) => return Err(e.into()),
        };
        write!(out, "{:.3},{}", sample.t.get(), format_utc(sample.utc))?;
        for (_, v) in &sample.values {
            if v.is_nan() {
                write!(out, ",")?;
            } else {
                write!(out, ",{v}")?;
            }
        }
        writeln!(out)?;
        n += 1;
    }
    out.flush()?;
    Ok(())
}

fn stream_sim(sc: SimScenario, seconds: f64) -> Result<()> {
    let n = (seconds / sc.dt.get()).round() as u64;
    let mut src = SimSource::new(sc, SystemTime::now())?;
    let signals = src.all_signals();
    stream_signals(&mut src, &signals, Some(n))
}

/// Replay files may contain signals other than pv/sp/cv/mode, so replay
/// streams every column in the file.
fn stream_replay(file: &str) -> Result<()> {
    let mut src = ReplaySource::open_session(file)?;
    let signals = src.columns().to_vec();
    stream_signals(&mut src, &signals, None)
}

/// Writes the captured traffic and a summary for diagnosis.
fn write_capture(src: &CipSource, file: &str) -> Result<()> {
    let mut text = String::from(
        "# LoopAdvisor CIP capture: time s, > to controller / < from it, fwd or DENIED, frame hex\n",
    );
    if let Some(st) = src.proxy_stats() {
        text.push_str(&format!(
            "# frames allowed {}, requests allowed {}, denied {}, clients {}, refused {}, held back {} ms\n",
            st.frames_allowed, st.requests_allowed, st.denied, st.clients, st.refused, st.throttled_ms
        ));
        for ((class, service), n) in &st.seen {
            let target = class.map_or("tag".to_owned(), |c| format!("class 0x{c:02X}"));
            text.push_str(&format!("# {target} service 0x{service:02X}: {n}\n"));
        }
    }
    for n in src.notes() {
        text.push_str(&format!("# note: {n}\n"));
    }
    for f in src.captured() {
        text.push_str(&f.to_line());
        text.push('\n');
    }
    std::fs::write(file, text).with_context(|| format!("cannot write {file}"))?;
    eprintln!("capture written to {file}");
    Ok(())
}

fn report_diagnostics(src: &CipSource) {
    if let Some(d) = src.diagnostics() {
        eprintln!(
            "requests allowed {}, denied {}, rate {:.1}/s (cap {:.0}), round trip {}",
            d.requests_allowed,
            d.requests_denied,
            d.requests_per_s,
            d.request_cap_per_s,
            d.rtt_s
                .map_or("-".to_owned(), |r| format!("{:.1} ms", r * 1000.0))
        );
        for (tag, e) in &d.bad_tags {
            eprintln!("not read: {tag} ({e})");
        }
    }
}

fn discover(conn: &Conn) -> Result<()> {
    let spec = conn.spec(LoopSelection::Discover {
        p_pide_types: conn.p_pide_types(),
    })?;
    let mut src = CipSource::new(spec)?;
    let result = (|| -> Result<()> {
        let id = src.identity()?;
        println!(
            "controller {} · {} · firmware {}",
            id.name, id.catalog, id.firmware
        );
        let loops = src.list_loops()?;
        for l in &loops {
            println!("{:8} {}", format!("{:?}", l.kind).to_lowercase(), l.id);
        }
        println!("{} loop(s)", loops.len());
        for n in src.notes() {
            println!("note: {n}");
        }
        Ok(())
    })();
    report_diagnostics(&src);
    if let Some(f) = &conn.capture {
        write_capture(&src, f)?;
    }
    result
}

fn stream_cip(conn: &Conn, seconds: f64) -> Result<()> {
    let spec = conn.spec(conn.selection()?)?;
    let poll = spec.poll_period.get();
    let mut src = CipSource::new(spec)?;
    let result = (|| -> Result<()> {
        let id = src.identity()?;
        eprintln!(
            "controller {} · {} · firmware {}",
            id.name, id.catalog, id.firmware
        );
        let loops = src.list_loops()?;
        let mut signals = Vec::new();
        for l in &loops {
            match src.read_loop_config(&l.id) {
                Ok(c) => eprintln!(
                    "{}: {:?} {:?} {:?}, PV {:?}..{:?}, CV {:?}..{:?}, every {} s, {}",
                    l.id,
                    c.kind,
                    c.form,
                    c.action,
                    c.pv_span.lo().get(),
                    c.pv_span.hi().get(),
                    c.cv_span.lo().get(),
                    c.cv_span.hi().get(),
                    c.update_period.get(),
                    c.provenance.source
                ),
                Err(e) => eprintln!("{}: configuration not read: {e}", l.id),
            }
            for kind in [
                SignalKind::Pv,
                SignalKind::Sp,
                SignalKind::Cv,
                SignalKind::Mode,
            ] {
                signals.push(SignalId {
                    loop_id: l.id.clone(),
                    kind,
                });
            }
        }
        let stdout = std::io::stdout();
        let mut out = BufWriter::new(stdout.lock());
        write!(out, "t_s,utc")?;
        for s in &signals {
            write!(out, ",{s}")?;
        }
        writeln!(out)?;
        let start = Instant::now();
        let period = std::time::Duration::from_secs_f64(poll);
        let mut next = Instant::now();
        while start.elapsed().as_secs_f64() < seconds {
            let now = Instant::now();
            if next > now {
                std::thread::sleep(next - now);
            }
            next += period;
            match src.read_samples(&signals) {
                Ok(sample) => {
                    write!(out, "{:.3},{}", sample.t.get(), format_utc(sample.utc))?;
                    for (_, v) in &sample.values {
                        if v.is_nan() {
                            write!(out, ",")?;
                        } else {
                            write!(out, ",{v}")?;
                        }
                    }
                    writeln!(out)?;
                }
                Err(e @ SourceError::ProxyAlarm(_)) => return Err(e.into()),
                Err(e) => eprintln!("{e}"),
            }
        }
        out.flush()?;
        Ok(())
    })();
    report_diagnostics(&src);
    if let Some(f) = &conn.capture {
        write_capture(&src, f)?;
    }
    result
}

fn check_emulator(file: &str, only: Option<&str>, tolerance: f64) -> Result<()> {
    use lt_diag::emulator_check::{Recorded, check};
    let mut src = ReplaySource::open_session(file)?;
    let columns = src.columns().to_vec();
    let mut rows: Vec<(f64, Vec<f64>)> = Vec::new();
    loop {
        match src.read_samples(&columns) {
            Ok(s) => rows.push((s.t.get(), s.values.into_iter().map(|(_, v)| v).collect())),
            Err(SourceError::EndOfData) => break,
            Err(e) => return Err(e.into()),
        }
    }
    let mut failed = 0;
    let mut checked = 0;
    for l in src.list_loops()? {
        if only.is_some_and(|o| o != l.id.0) {
            continue;
        }
        let col = |k: SignalKind| {
            columns
                .iter()
                .position(|c| c.loop_id == l.id && c.kind == k)
        };
        let (Some(pv), Some(sp), Some(cv), Some(mode)) = (
            col(SignalKind::Pv),
            col(SignalKind::Sp),
            col(SignalKind::Cv),
            col(SignalKind::Mode),
        ) else {
            println!("{}: skipped (PV, SP, CV or mode not recorded)", l.id);
            continue;
        };
        let config = match src.read_loop_config(&l.id) {
            Ok(c) => c,
            Err(e) => {
                println!("{}: skipped ({e})", l.id);
                continue;
            }
        };
        let rec = Recorded {
            t: rows.iter().map(|r| r.0).collect(),
            pv: rows.iter().map(|r| r.1[pv]).collect(),
            sp: rows.iter().map(|r| r.1[sp]).collect(),
            cv: rows.iter().map(|r| r.1[cv]).collect(),
            mode: rows.iter().map(|r| r.1[mode]).collect(),
        };
        match check(&config, &rec, 2) {
            Ok(r) => {
                checked += 1;
                let ok = r.rms_pct <= tolerance;
                if !ok {
                    failed += 1;
                }
                println!(
                    "{}: {} · {} of {} samples compared · RMS {:.3} % · mean {:+.3} % · max {:.3} % at {:.1} s · sampled every {:.3} s, update {:.3} s · {}",
                    l.id,
                    if ok { "PASS" } else { "FAIL" },
                    r.compared,
                    r.samples,
                    r.rms_pct,
                    r.mean_pct,
                    r.max_abs_pct,
                    r.max_at,
                    r.sample_period,
                    config.update_period.get(),
                    config.provenance.source
                );
            }
            Err(e) => println!("{}: skipped ({e})", l.id),
        }
    }
    if checked == 0 {
        bail!("no loop could be checked");
    }
    if failed > 0 {
        bail!("{failed} loop(s) above the {tolerance} % RMS tolerance");
    }
    Ok(())
}

fn list_scenarios() -> Result<()> {
    for name in SimScenario::built_in_names() {
        let sc = SimScenario::by_name(name)?;
        let loops: Vec<String> = sc.loops.iter().map(|l| l.id.to_string()).collect();
        println!(
            "{name:22} {:.2} s  {:2} loop(s)  {}",
            sc.dt.get(),
            sc.loops.len(),
            loops.join(", ")
        );
    }
    Ok(())
}

fn run(args: &[String]) -> Result<()> {
    match parse_args(args)? {
        Command::Help => print!("{USAGE}"),
        Command::Version => println!("loopadvisor-cli {}", env!("CARGO_PKG_VERSION")),
        Command::Scenarios => list_scenarios()?,
        Command::StreamSim { scenario, seconds } => {
            stream_sim(SimScenario::by_name(&scenario)?, seconds)?;
        }
        Command::StreamSimFile { file, seconds } => {
            let text = std::fs::read_to_string(&file)
                .with_context(|| format!("cannot read scenario file {file}"))?;
            let name = std::path::Path::new(&file)
                .file_stem()
                .map_or_else(|| "scenario".into(), |s| s.to_string_lossy().into_owned());
            stream_sim(SimScenario::from_toml(&text, &file, &name)?, seconds)?;
        }
        Command::StreamReplay { file } => stream_replay(&file)?,
        Command::StreamCip { conn, seconds } => stream_cip(&conn, seconds)?,
        Command::Discover { conn } => discover(&conn)?,
        Command::Report {
            input,
            seconds,
            loop_id,
            out,
            engineer,
            xlsx,
        } => {
            let (src, text): (Box<dyn ReadOnlySource>, String) = match input {
                DiagInput::Scenario(n) => {
                    let sc = SimScenario::by_name(&n)?;
                    (
                        Box::new(SimSource::deterministic(sc)?),
                        format!("simulation scenario \x27{n}\x27"),
                    )
                }
                DiagInput::ScenarioFile(f) => {
                    let text = std::fs::read_to_string(&f)
                        .with_context(|| format!("cannot read scenario file {f}"))?;
                    let name = std::path::Path::new(&f)
                        .file_stem()
                        .map_or_else(|| "scenario".into(), |s| s.to_string_lossy().into_owned());
                    let sc = SimScenario::from_toml(&text, &f, &name)?;
                    (
                        Box::new(SimSource::deterministic(sc)?),
                        format!("simulation scenario file {f}"),
                    )
                }
                DiagInput::Session(f) => (
                    Box::new(ReplaySource::open_session(&f)?),
                    format!("recorded session {f}"),
                ),
            };
            let o = report::Options {
                source_text: text,
                seconds,
                loop_id,
                out: out.into(),
                engineer,
                xlsx,
            };
            print!("{}", report::run(src, &o)?);
        }
        Command::Diagnose {
            input,
            seconds,
            loop_id,
            json,
        } => {
            let collected = match input {
                DiagInput::Scenario(n) => {
                    diagnose::collect_sim(SimScenario::by_name(&n)?, seconds)?
                }
                DiagInput::ScenarioFile(f) => {
                    let text = std::fs::read_to_string(&f)
                        .with_context(|| format!("cannot read scenario file {f}"))?;
                    let name = std::path::Path::new(&f)
                        .file_stem()
                        .map_or_else(|| "scenario".into(), |s| s.to_string_lossy().into_owned());
                    diagnose::collect_sim(SimScenario::from_toml(&text, &f, &name)?, seconds)?
                }
                DiagInput::Session(f) => diagnose::collect_session(&f)?,
            };
            let rep = diagnose::run(&collected, &lt_diag::DiagThresholds::default());
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&diagnose::to_json(&rep))?
                );
            } else {
                diagnose::print(&rep, loop_id.as_deref());
            }
        }
        Command::CheckEmulator {
            file,
            loop_id,
            tolerance,
        } => check_emulator(&file, loop_id.as_deref(), tolerance)?,
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(e) = run(&args) {
        eprintln!("error: {e:#}");
        std::process::exit(2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn parses_report() {
        assert_eq!(
            parse_args(&args(
                "report --scenario retune --out o --xlsx --engineer Fred"
            ))
            .unwrap(),
            Command::Report {
                input: DiagInput::Scenario("retune".into()),
                seconds: 3600.0,
                loop_id: None,
                out: "o".into(),
                engineer: Some("Fred".into()),
                xlsx: true,
            }
        );
        assert!(parse_args(&args("report --scenario retune")).is_err());
        assert!(parse_args(&args("report --out o")).is_err());
    }

    #[test]
    fn parses_commands() {
        assert_eq!(parse_args(&[]).unwrap(), Command::Help);
        assert_eq!(
            parse_args(&args("stream --source sim --seconds 5")).unwrap(),
            Command::StreamSim {
                scenario: "fopdt-basic".into(),
                seconds: 5.0
            }
        );
        assert_eq!(
            parse_args(&args("stream --source sim --scenario-file a.toml")).unwrap(),
            Command::StreamSimFile {
                file: "a.toml".into(),
                seconds: 60.0
            }
        );
        assert_eq!(
            parse_args(&args("stream --source replay --file a.csv")).unwrap(),
            Command::StreamReplay {
                file: "a.csv".into()
            }
        );
        assert_eq!(parse_args(&args("scenarios")).unwrap(), Command::Scenarios);
    }

    #[test]
    fn parses_diagnose() {
        assert_eq!(
            parse_args(&args("diagnose --scenario sticky-valve")).unwrap(),
            Command::Diagnose {
                input: DiagInput::Scenario("sticky-valve".into()),
                seconds: 3600.0,
                loop_id: None,
                json: false
            }
        );
        assert_eq!(
            parse_args(&args("diagnose --session s.csv --loop FIC101 --json")).unwrap(),
            Command::Diagnose {
                input: DiagInput::Session("s.csv".into()),
                seconds: 3600.0,
                loop_id: Some("FIC101".into()),
                json: true
            }
        );
        assert_eq!(
            parse_args(&args("diagnose --scenario-file a.toml --seconds 600")).unwrap(),
            Command::Diagnose {
                input: DiagInput::ScenarioFile("a.toml".into()),
                seconds: 600.0,
                loop_id: None,
                json: false
            }
        );
        for bad in [
            "diagnose",
            "diagnose --scenario a --session b",
            "diagnose --scenario a --seconds 0",
        ] {
            assert!(parse_args(&args(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn rejects_bad_arguments() {
        for bad in [
            "frobnicate",
            "stream",
            "stream --source plc",
            "stream --source replay",
            "stream --source sim --seconds -1",
            "stream --source sim --seconds",
            "stream --source sim --write x",
            "stream --source sim --scenario a --scenario-file b",
        ] {
            assert!(parse_args(&args(bad)).is_err(), "{bad}");
        }
    }
    #[test]
    fn parses_live_commands() {
        match parse_args(&args(
            "stream --source cip --address 10.0.0.5 --path 1,2 --tags ppid:LIC300,pide:FIC101 --seconds 5",
        ))
        .unwrap()
        {
            Command::StreamCip { conn, seconds } => {
                assert_eq!(seconds, 5.0);
                assert!(conn.packing);
                let spec = conn.spec(conn.selection().unwrap()).unwrap();
                assert_eq!(spec.path.to_string(), "1,2");
                match spec.loops {
                    LoopSelection::Tags(t) => assert_eq!(t.len(), 2),
                    other => panic!("{other:?}"),
                }
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(
            parse_args(&args("discover --address 10.0.0.5 --capture c.txt")).unwrap(),
            Command::Discover { .. }
        ));
        assert_eq!(
            parse_args(&args("check-emulator --session s.csv --tolerance 2")).unwrap(),
            Command::CheckEmulator {
                file: "s.csv".into(),
                loop_id: None,
                tolerance: 2.0
            }
        );
        for bad in [
            "discover",
            "discover --address 10.0.0.5 --discover",
            "stream --source cip --address 10.0.0.5",
            "stream --source cip --address 10.0.0.5 --discover --map m.toml",
            "check-emulator",
            "check-emulator --session s.csv --tolerance 0",
        ] {
            assert!(parse_args(&args(bad)).is_err(), "{bad}");
        }
        let c = Conn {
            address: Some("10.0.0.5".into()),
            poll_ms: Some(20.0),
            ..Conn::default()
        };
        assert!(c.spec(LoopSelection::Tags(Vec::new())).is_err());
        let c = Conn {
            address: Some("10.0.0.5".into()),
            rate: Some(50.0),
            ..Conn::default()
        };
        assert!(c.spec(LoopSelection::Tags(Vec::new())).is_err());
        assert!(parse_tags("timer:T1").is_err());
        assert!(parse_tags("FIC101").is_err());
    }
    /// A simulated session (the simulator runs the same emulators) must
    /// pass the check; this proves the session plumbing, not the emulator.
    #[test]
    fn check_emulator_passes_on_a_simulated_session() {
        use lt_core::session::SessionMeta;
        let sc = SimScenario::by_name("fopdt-basic").unwrap();
        let mut sim = SimSource::deterministic(sc).unwrap();
        let columns = sim.all_signals();
        let loops: Vec<_> = sim
            .list_loops()
            .unwrap()
            .iter()
            .map(|l| sim.read_loop_config(&l.id).unwrap())
            .collect();
        let meta = SessionMeta {
            app_version: "test".into(),
            controller: sim.identity().unwrap(),
            poll_period_s: loops[0].update_period.get(),
            loops,
        };
        let dir = std::env::temp_dir().join(format!("lt-cli-emu-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sim.csv");
        let mut w = lt_report::SessionWriter::create(&path, &meta, &columns).unwrap();
        for _ in 0..2000 {
            let s = sim.read_samples(&columns).unwrap();
            let v: Vec<f64> = s.values.iter().map(|(_, v)| *v).collect();
            w.append(s.t, s.utc, &v).unwrap();
        }
        w.flush().unwrap();
        drop(w);
        check_emulator(path.to_str().unwrap(), None, 0.5).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
