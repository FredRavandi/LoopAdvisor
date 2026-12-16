//! `CipSource`: the live Logix source (`SPEC.md` §6.2, §6.7, §7).
//!
//! Nothing reaches the network until the first trait call. Then, in this
//! order: the allowlist proxy starts on loopback; the controller identity is
//! read through it; the loops are found (discovery) or taken from the
//! selection; and libplctag tags are created, all with the proxy as their
//! gateway. Every read goes through [`ReadOnlySource`] methods.

use super::attrs::{AttrError, CipPath, PlcFamily, TagAttrs, TagName};
use super::decode;
use super::ffi::{self, ReadTag, Status};
use super::identity;
use super::proxy::{CapturedFrame, Proxy, ProxyConfig};
use super::tagmap::{self, Cfg, Fast, LoopPlan, TagMapFile};
use crate::source::{ReadOnlySource, SourceError};
use lt_core::config::{
    ConnectionStatus, ControllerIdentity, LoopConfig, LoopId, LoopKind, LoopSummary, Sample,
    SignalId, SignalKind, SourceDiagnostics,
};
use lt_core::events::ProxyAlarm;
use lt_core::units::Seconds;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::net::{Ipv4Addr, SocketAddr};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

/// Hard minimum poll period (`CLAUDE.md` §1.3).
pub const MIN_POLL_S: f64 = 0.05;
/// Default poll period.
pub const DEFAULT_POLL_S: f64 = 0.25;
/// Default and highest request-rate cap, requests per second per
/// controller (`CLAUDE.md` §1.3: configurable down only).
pub const MAX_REQUESTS_PER_S: f64 = 20.0;
/// Pause between reads during discovery (at most 5 tag reads per second).
const DISCOVERY_PACE: Duration = Duration::from_millis(200);
/// A tag that failed while others succeeded is not read again for this long.
const BAD_TAG_RETRY: Duration = Duration::from_secs(30);
/// Longest back-off between retries after communication failures.
const MAX_BACKOFF: Duration = Duration::from_secs(30);
/// Most programs and structure types looked at during discovery.
const MAX_PROGRAMS: usize = 500;
const MAX_TEMPLATES: usize = 400;

/// Which loops to read.
#[derive(Debug, Clone)]
pub enum LoopSelection {
    /// Find PID, PIDE, PPID and P_PIDE tags in the controller.
    Discover {
        /// AOI type names to treat as P_PIDE.
        p_pide_types: Vec<String>,
    },
    /// These instruction tags, read through the built-in maps.
    Tags(Vec<(LoopKind, String)>),
    /// The loops of a tag-map file.
    Map(TagMapFile),
}

/// How to reach one controller.
#[derive(Debug, Clone)]
pub struct ConnectSpec {
    /// IPv4 address, optionally with `:port` (default 44818).
    pub address: String,
    /// CIP path from the Ethernet port to the CPU, for example `1,0`.
    pub path: CipPath,
    /// Controller family.
    pub family: PlcFamily,
    /// Poll period for PV, SP, CV and mode (at least 50 ms).
    pub poll_period: Seconds,
    /// Request-rate cap (at most 20 per second).
    pub max_requests_per_s: f64,
    /// Loops to read.
    pub loops: LoopSelection,
    /// Name to show for the controller (the project name is not readable
    /// through the Identity object).
    pub name: String,
    /// Keep a copy of the CIP traffic in memory for a diagnostic export.
    pub capture: bool,
    /// Let libplctag pack reads into Multiple Service Packets. Leave on;
    /// only test servers that lack the service need it off.
    pub packing: bool,
}

impl ConnectSpec {
    /// A spec with the default poll period, rate cap and packing.
    pub fn new(address: &str, path: CipPath, family: PlcFamily, loops: LoopSelection) -> Self {
        Self {
            address: address.trim().to_owned(),
            path,
            family,
            poll_period: Seconds::new(DEFAULT_POLL_S),
            max_requests_per_s: MAX_REQUESTS_PER_S,
            loops,
            name: address.trim().to_owned(),
            capture: false,
            packing: true,
        }
    }

    /// Checks the limits and returns the controller's socket address.
    pub fn validate(&self) -> Result<SocketAddr, SourceError> {
        let bad = |s: String| SourceError::InvalidConfig(s);
        let poll = self.poll_period.get();
        if poll.is_nan() || poll < MIN_POLL_S {
            return Err(bad(format!(
                "poll period {} s is below the minimum of {MIN_POLL_S} s",
                self.poll_period.get()
            )));
        }
        if !(self.max_requests_per_s > 0.0 && self.max_requests_per_s <= MAX_REQUESTS_PER_S) {
            return Err(bad(format!(
                "request cap must be above 0 and at most {MAX_REQUESTS_PER_S} per second"
            )));
        }
        let (host, port) = match self.address.split_once(':') {
            Some((h, p)) => (
                h,
                p.parse::<u16>()
                    .map_err(|_| bad(format!("invalid port in '{}'", self.address)))?,
            ),
            None => (self.address.as_str(), 44818),
        };
        let ip: Ipv4Addr = host
            .parse()
            .map_err(|_| bad(format!("'{host}' is not an IPv4 address")))?;
        if ip.is_unspecified() || ip.is_broadcast() || ip.is_multicast() {
            return Err(bad(format!("'{host}' is not a controller address")));
        }
        Ok(SocketAddr::from((ip, port)))
    }
}

/// One libplctag tag and its health.
#[derive(Debug, Default)]
struct Slot {
    tag: Option<ReadTag>,
    /// The tag failed while other tags read; skip it until this time.
    bad_until: Option<Instant>,
    error: Option<String>,
}

/// The result of reading one tag.
type ReadResult = Result<(Vec<u8>, Vec<u8>), String>;

/// The live Logix source.
#[derive(Debug)]
pub struct CipSource {
    spec: ConnectSpec,
    addr: SocketAddr,
    // Tags are declared before the proxy so that they are destroyed first.
    tags: HashMap<String, Slot>,
    proxy: Option<Proxy>,
    identity: Option<ControllerIdentity>,
    plans: Option<Vec<LoopPlan>>,
    notes: Vec<String>,
    epoch: Instant,
    utc0: SystemTime,
    failures: u32,
    retry_at: Option<Instant>,
    connected: bool,
    last_rtt: Option<f64>,
    rate: VecDeque<(Instant, u64)>,
    alarm: Option<ProxyAlarm>,
}

impl CipSource {
    /// Creates the source. Nothing is sent until the first trait call.
    pub fn new(spec: ConnectSpec) -> Result<Self, SourceError> {
        let addr = spec.validate()?;
        Ok(Self {
            spec,
            addr,
            tags: HashMap::new(),
            proxy: None,
            identity: None,
            plans: None,
            notes: Vec::new(),
            epoch: Instant::now(),
            utc0: SystemTime::now(),
            failures: 0,
            retry_at: None,
            connected: false,
            last_rtt: None,
            rate: VecDeque::new(),
            alarm: None,
        })
    }

    /// Notes from discovery (skipped arrays, unknown types).
    pub fn notes(&self) -> &[String] {
        &self.notes
    }

    /// The CIP traffic captured so far (empty unless `capture` was set).
    pub fn captured(&self) -> Vec<CapturedFrame> {
        self.proxy.as_ref().map(Proxy::capture).unwrap_or_default()
    }

    /// Proxy counters, if the proxy has started.
    pub fn proxy_stats(&self) -> Option<super::proxy::ProxyStats> {
        self.proxy.as_ref().map(Proxy::stats)
    }

    fn label(&self) -> String {
        format!("{} path {}", self.spec.address, self.spec.path)
    }

    fn proxy(&mut self) -> Result<u16, SourceError> {
        if let Some(p) = &self.proxy {
            return Ok(p.port());
        }
        let p = Proxy::start(ProxyConfig {
            controller: self.addr,
            label: self.label(),
            max_requests_per_s: self.spec.max_requests_per_s,
            capture: self.spec.capture,
        })
        .map_err(|e| SourceError::Comms(format!("cannot start the CIP proxy: {e}")))?;
        let port = p.port();
        self.proxy = Some(p);
        Ok(port)
    }

    /// Fails if the proxy has raised an alarm; then closes every tag.
    fn check_alarm(&mut self) -> Result<(), SourceError> {
        if self.alarm.is_none()
            && let Some(a) = self.proxy.as_ref().and_then(Proxy::alarm)
        {
            self.alarm = Some(a);
            self.tags.clear();
        }
        match &self.alarm {
            Some(a) => Err(SourceError::ProxyAlarm(Box::new(a.clone()))),
            None => Ok(()),
        }
    }

    fn ensure_identity(&mut self) -> Result<(), SourceError> {
        if self.identity.is_some() {
            return Ok(());
        }
        let port = self.proxy()?;
        let id = match identity::read(port, &self.spec.path, Duration::from_secs(3)) {
            Ok(id) => id.to_controller(&self.spec.name),
            Err(e) => {
                self.notes
                    .push(format!("controller identity not read: {e}"));
                ControllerIdentity {
                    name: self.spec.name.clone(),
                    catalog: "unknown".into(),
                    firmware: "unknown".into(),
                }
            }
        };
        self.check_alarm()?;
        // The proxy serves one client at a time; let the identity session
        // close before libplctag connects.
        let t0 = Instant::now();
        while self.proxy.as_ref().is_some_and(|p| !p.idle())
            && t0.elapsed() < Duration::from_secs(1)
        {
            thread::sleep(Duration::from_millis(5));
        }
        self.identity = Some(id);
        Ok(())
    }

    fn attrs(&self, name: TagName, port: u16) -> TagAttrs {
        TagAttrs {
            proxy_port: port,
            path: self.spec.path.clone(),
            family: self.spec.family,
            name,
            elem_count: 1,
            packing: self.spec.packing,
        }
    }

    /// Reads a set of tags at the same time, so that libplctag can pack them.
    /// Returns one result per name, and the send and receive instants.
    fn read_batch(
        &mut self,
        names: &[TagName],
        timeout: Duration,
    ) -> Result<(Vec<ReadResult>, Instant, Instant), SourceError> {
        let port = self.proxy()?;
        let now = Instant::now();
        let mut results: Vec<Option<ReadResult>> = vec![None; names.len()];
        let mut active: Vec<usize> = Vec::new();
        for (i, n) in names.iter().enumerate() {
            let attrs = self.attrs(n.clone(), port);
            let slot = self.tags.entry(n.as_str().to_owned()).or_default();
            if let Some(until) = slot.bad_until {
                if now < until {
                    results[i] = Some(Err(slot.error.clone().unwrap_or_default()));
                    continue;
                }
                slot.bad_until = None;
            }
            match &slot.tag {
                Some(t) => {
                    if t.status() != Status::Pending {
                        t.start_read();
                    }
                }
                None => match ReadTag::create(&attrs) {
                    // A new tag reads once by itself.
                    Ok(t) => slot.tag = Some(t),
                    Err(e) => {
                        results[i] = Some(Err(e));
                        continue;
                    }
                },
            }
            active.push(i);
        }
        let sent = Instant::now();
        let deadline = sent + timeout;
        loop {
            self.check_alarm()?;
            let pending = active.iter().any(|&i| {
                self.tags
                    .get(names[i].as_str())
                    .and_then(|s| s.tag.as_ref())
                    .is_some_and(|t| t.status() == Status::Pending)
            });
            if !pending || Instant::now() >= deadline {
                break;
            }
            thread::sleep(Duration::from_millis(1));
        }
        let received = Instant::now();
        for &i in &active {
            let Some(slot) = self.tags.get_mut(names[i].as_str()) else {
                continue;
            };
            let Some(t) = &slot.tag else { continue };
            results[i] = Some(match t.status() {
                Status::Ok => t.bytes().map(|b| (t.type_bytes(), b)),
                Status::Pending => {
                    t.abort();
                    Err(ffi::describe(ffi::ERR_TIMEOUT))
                }
                Status::Error(code) => Err(ffi::describe(code)),
            });
        }
        let results: Vec<ReadResult> = results
            .into_iter()
            .map(|r| r.unwrap_or_else(|| Err("not read".into())))
            .collect();
        let any_ok = results.iter().any(Result::is_ok);
        if any_ok {
            // Tags that failed while others read are probably wrong names:
            // stop asking for them for a while.
            for (i, r) in results.iter().enumerate() {
                if let Err(e) = r
                    && let Some(slot) = self.tags.get_mut(names[i].as_str())
                    && slot.bad_until.is_none()
                {
                    slot.tag = None;
                    slot.bad_until = Some(received + BAD_TAG_RETRY);
                    slot.error = Some(e.clone());
                }
            }
        }
        Ok((results, sent, received))
    }

    fn note_success(&mut self, rtt: f64) {
        self.failures = 0;
        self.retry_at = None;
        self.connected = true;
        self.last_rtt = Some(rtt);
    }

    fn note_failure(&mut self, why: &str) -> SourceError {
        self.failures = self.failures.saturating_add(1);
        self.connected = false;
        // Recreate every tag at the next attempt.
        self.tags.clear();
        let poll = self.spec.poll_period.get();
        let wait = (poll * 2f64.powi(self.failures.min(16) as i32)).min(MAX_BACKOFF.as_secs_f64());
        self.retry_at = Some(Instant::now() + Duration::from_secs_f64(wait));
        SourceError::Comms(format!("{why}; retrying in {wait:.1} s"))
    }

    fn check_backoff(&self) -> Result<(), SourceError> {
        match self.retry_at {
            Some(t) if Instant::now() < t => Err(SourceError::Comms(format!(
                "no reply from {}; retrying in {:.1} s",
                self.spec.address,
                (t - Instant::now()).as_secs_f64()
            ))),
            _ => Ok(()),
        }
    }

    /// Reads one tag, for discovery. Special listing tags need an explicit
    /// read after creation; data tags read once by themselves.
    fn read_once(&mut self, name: &str) -> ReadResult {
        let port = self.proxy().map_err(|e| e.to_string())?;
        let tag_name = TagName::parse(name).map_err(|e: AttrError| e.0)?;
        let special = name.contains('@');
        let tag = ReadTag::create(&self.attrs(tag_name, port))?;
        let wait = |t: &ReadTag| -> Result<(), String> {
            let t0 = Instant::now();
            loop {
                match t.status() {
                    Status::Ok => return Ok(()),
                    Status::Error(c) => return Err(ffi::describe(c)),
                    Status::Pending if t0.elapsed() > Duration::from_secs(10) => {
                        t.abort();
                        return Err(ffi::describe(ffi::ERR_TIMEOUT));
                    }
                    Status::Pending => thread::sleep(Duration::from_millis(2)),
                }
            }
        };
        wait(&tag)?;
        if special {
            tag.start_read();
            wait(&tag)?;
        }
        Ok((tag.type_bytes(), tag.bytes()?))
    }

    fn discover(&mut self, p_pide_types: &[String]) -> Result<Vec<LoopPlan>, SourceError> {
        let mut notes = Vec::new();
        let mut first = true;
        let result = discover_with(
            &mut |name: &str| {
                if !first {
                    thread::sleep(DISCOVERY_PACE);
                }
                first = false;
                let r = self.read_once(name);
                self.check_alarm()?;
                Ok(r)
            },
            p_pide_types,
            &mut notes,
        );
        self.notes.extend(notes);
        result
    }

    fn ensure_plans(&mut self) -> Result<(), SourceError> {
        if self.plans.is_some() {
            return Ok(());
        }
        self.ensure_identity()?;
        let plans = match self.spec.loops.clone() {
            LoopSelection::Discover { p_pide_types } => self.discover(&p_pide_types)?,
            LoopSelection::Tags(list) => list
                .iter()
                .map(|(k, t)| tagmap::builtin_plan(*k, t))
                .collect::<Result<_, _>>()
                .map_err(SourceError::InvalidConfig)?,
            LoopSelection::Map(map) => map.plans().map_err(SourceError::InvalidConfig)?,
        };
        self.plans = Some(plans);
        Ok(())
    }

    fn plan(&self, id: &LoopId) -> Result<&LoopPlan, SourceError> {
        self.plans
            .as_ref()
            .and_then(|p| p.iter().find(|p| &p.id == id))
            .ok_or_else(|| SourceError::UnknownLoop(id.clone()))
    }
}

/// Finds loop instruction tags. `read` reads one tag (paced, and failing
/// with the proxy alarm when there is one); notes collect what was skipped.
///
/// Steps: list controller tags and each program's tags (`@tags`); read
/// the template of every structure type in use (`@udt/<id>`) and match its
/// name; for a type whose template cannot be read, probe one example tag
/// for a member that only one instruction has. Arrays are skipped.
fn discover_with(
    read: &mut dyn FnMut(&str) -> Result<ReadResult, SourceError>,
    p_pide_types: &[String],
    notes: &mut Vec<String>,
) -> Result<Vec<LoopPlan>, SourceError> {
    let fail = |what: &str, e: String| SourceError::Comms(format!("discovery: {what}: {e}"));
    let (_, buf) = read("@tags")?.map_err(|e| fail("controller tags", e))?;
    let controller = decode::tag_list(&buf).map_err(|e| fail("controller tags", e))?;
    // (full tag name, entry)
    let mut tags: Vec<(String, decode::TagEntry)> = Vec::new();
    let programs: Vec<String> = controller
        .iter()
        .filter(|e| e.is_program())
        .map(|e| e.name.clone())
        .collect();
    if programs.len() > MAX_PROGRAMS {
        notes.push(format!(
            "{} programs found; only the first {MAX_PROGRAMS} were searched",
            programs.len()
        ));
    }
    for e in controller {
        if !e.is_program() && !e.is_system() && !e.name.contains(':') {
            tags.push((e.name.clone(), e));
        }
    }
    for prog in programs.into_iter().take(MAX_PROGRAMS) {
        match read(&format!("{prog}.@tags"))? {
            Ok((_, buf)) => match decode::tag_list(&buf) {
                Ok(list) => {
                    for e in list {
                        if !e.is_system() && !e.name.contains(':') {
                            tags.push((format!("{prog}.{}", e.name), e));
                        }
                    }
                }
                Err(e) => notes.push(format!("{prog}: {e}")),
            },
            Err(e) => notes.push(format!("{prog}: tag list not read: {e}")),
        }
    }
    // Structure types in use, with one example tag each (a scalar tag if
    // there is one, so that the member probe has a plain name).
    let mut types: BTreeMap<u16, String> = BTreeMap::new();
    for (name, e) in &tags {
        if let Some(id) = e.template_id()
            && e.array_dims() == 0
        {
            types.entry(id).or_insert_with(|| name.clone());
        }
    }
    if types.len() > MAX_TEMPLATES {
        notes.push(format!(
            "{} structure types found; only the first {MAX_TEMPLATES} were checked",
            types.len()
        ));
    }
    let mut kinds: HashMap<u16, LoopKind> = HashMap::new();
    for (&id, example) in types.iter().take(MAX_TEMPLATES) {
        let kind = match read(&format!("@udt/{id}"))? {
            Ok((_, buf)) => decode::template_name(&buf)
                .ok()
                .and_then(|n| decode::kind_of_type(&n, p_pide_types)),
            Err(_) => {
                // Predefined types may not expose their template
                // (1756-PM020 p. 58). Probe for a member that only that
                // instruction has.
                let mut found = None;
                for (member, kind) in [
                    ("Val_ExecTime", LoopKind::Ppid),
                    ("DeltaT", LoopKind::Pide),
                    ("UPD", LoopKind::Pid),
                ] {
                    if read(&format!("{example}.{member}"))?.is_ok() {
                        notes.push(format!(
                            "structure type 0x{id:03X}: template not readable; taken as {} because it has .{member}",
                            tagmap::kind_name(kind)
                        ));
                        found = Some(kind);
                        break;
                    }
                }
                found
            }
        };
        if let Some(k) = kind {
            kinds.insert(id, k);
        }
    }
    let mut plans = Vec::new();
    let mut arrays = 0;
    for (name, e) in &tags {
        let Some(kind) = e.template_id().and_then(|id| kinds.get(&id)) else {
            continue;
        };
        if e.array_dims() > 0 {
            arrays += 1;
            continue;
        }
        match tagmap::builtin_plan(*kind, name) {
            Ok(p) => plans.push(p),
            Err(err) => notes.push(format!("{name}: {err}")),
        }
    }
    if arrays > 0 {
        notes.push(format!(
            "{arrays} array(s) of loop instructions skipped; add their elements with a tag map"
        ));
    }
    plans.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(plans)
}

impl ReadOnlySource for CipSource {
    fn identity(&mut self) -> Result<ControllerIdentity, SourceError> {
        self.check_alarm()?;
        self.ensure_identity()?;
        Ok(self.identity.clone().unwrap_or_else(|| ControllerIdentity {
            name: self.spec.name.clone(),
            catalog: "unknown".into(),
            firmware: "unknown".into(),
        }))
    }

    fn list_loops(&mut self) -> Result<Vec<LoopSummary>, SourceError> {
        self.check_alarm()?;
        self.ensure_plans()?;
        Ok(self
            .plans
            .iter()
            .flatten()
            .map(|p| LoopSummary {
                id: p.id.clone(),
                kind: p.kind,
            })
            .collect())
    }

    fn read_loop_config(&mut self, id: &LoopId) -> Result<LoopConfig, SourceError> {
        self.check_alarm()?;
        self.ensure_plans()?;
        self.check_backoff()?;
        let plan = self.plan(id)?.clone();
        let names: Vec<TagName> = plan.config.iter().map(|(_, t)| t.clone()).collect();
        let mut values: HashMap<Cfg, f64> = HashMap::new();
        let mut failed: Vec<String> = Vec::new();
        if !names.is_empty() {
            let (results, sent, received) = self.read_batch(&names, Duration::from_secs(3))?;
            if results.iter().all(Result::is_err) {
                let why = results
                    .iter()
                    .find_map(|r| r.as_ref().err().cloned())
                    .unwrap_or_default();
                return Err(self.note_failure(&format!("{id}: configuration not read ({why})")));
            }
            self.note_success((received - sent).as_secs_f64());
            for ((cfg, tag), r) in plan.config.iter().zip(results) {
                match r.and_then(|(ty, b)| decode::value(&ty, &b, decode::bit_of(tag.as_str()))) {
                    Ok(v) => {
                        values.insert(*cfg, v);
                    }
                    Err(e) => failed.push(format!("{tag}: {e}")),
                }
            }
        }
        let mut config = tagmap::assemble(&plan, &values, self.spec.poll_period)
            .map_err(SourceError::InvalidConfig)?;
        if !failed.is_empty() {
            config.provenance.verified = false;
            config.provenance.source = format!(
                "{}; not read: {}",
                config.provenance.source,
                failed.join(", ")
            );
        }
        Ok(config)
    }

    fn read_samples(&mut self, signals: &[SignalId]) -> Result<Sample, SourceError> {
        self.check_alarm()?;
        self.ensure_plans()?;
        self.check_backoff()?;
        // Which tags each signal needs.
        let mut names: Vec<TagName> = Vec::new();
        let mut index: HashMap<String, usize> = HashMap::new();
        let mut want: Vec<(LoopKind, Vec<(Fast, usize)>)> = Vec::with_capacity(signals.len());
        for s in signals {
            let plan = self.plan(&s.loop_id)?;
            let fast: Vec<&(Fast, TagName)> = match &s.kind {
                SignalKind::Pv => plan.fast.iter().filter(|(f, _)| *f == Fast::Pv).collect(),
                SignalKind::Sp => plan.fast.iter().filter(|(f, _)| *f == Fast::Sp).collect(),
                SignalKind::Cv => plan.fast.iter().filter(|(f, _)| *f == Fast::Cv).collect(),
                SignalKind::Mode => plan
                    .fast
                    .iter()
                    .filter(|(f, _)| matches!(f, Fast::Mode(_) | Fast::PidCtl))
                    .collect(),
                SignalKind::Extra(_) => return Err(SourceError::UnknownSignal(s.clone())),
            };
            let kind = plan.kind;
            let mut slots = Vec::new();
            for (f, t) in fast {
                let i = *index.entry(t.as_str().to_owned()).or_insert_with(|| {
                    names.push(t.clone());
                    names.len() - 1
                });
                slots.push((*f, i));
            }
            want.push((kind, slots));
        }
        let timeout = Duration::from_secs_f64((self.spec.poll_period.get() * 4.0).max(1.0));
        let (results, sent, received) = self.read_batch(&names, timeout)?;
        if !names.is_empty() && results.iter().all(Result::is_err) {
            let why = results
                .iter()
                .find_map(|r| r.as_ref().err().cloned())
                .unwrap_or_default();
            return Err(self.note_failure(&format!("no tag could be read ({why})")));
        }
        let rtt = (received - sent).as_secs_f64();
        self.note_success(rtt);
        let decoded: Vec<f64> = names
            .iter()
            .zip(&results)
            .map(|(n, r)| match r {
                Ok((ty, b)) => decode::value(ty, b, decode::bit_of(n.as_str())).unwrap_or(f64::NAN),
                Err(_) => f64::NAN,
            })
            .collect();
        let mut values = Vec::with_capacity(signals.len());
        for (s, (kind, slots)) in signals.iter().zip(want) {
            let v = match s.kind {
                SignalKind::Mode => {
                    let fast: HashMap<Fast, f64> =
                        slots.iter().map(|(f, i)| (*f, decoded[*i])).collect();
                    tagmap::mode_of(kind, &fast).code()
                }
                _ => slots.first().map_or(f64::NAN, |(_, i)| decoded[*i]),
            };
            values.push((s.clone(), v));
        }
        // SPEC §6.7: the sample time is the midpoint of request and reply.
        let mid = sent + (received - sent) / 2;
        let t = mid.saturating_duration_since(self.epoch);
        let now = Instant::now();
        if let Some(st) = self.proxy.as_ref().map(Proxy::stats) {
            self.rate.push_back((now, st.frames_allowed));
            while self
                .rate
                .front()
                .is_some_and(|(t0, _)| now.duration_since(*t0) > Duration::from_secs(5))
            {
                self.rate.pop_front();
            }
        }
        Ok(Sample {
            t: Seconds::new(t.as_secs_f64()),
            utc: self.utc0 + t,
            rtt: Some(Seconds::new(rtt)),
            values,
        })
    }

    fn status(&self) -> ConnectionStatus {
        if let Some(a) = self
            .alarm
            .clone()
            .or_else(|| self.proxy.as_ref().and_then(Proxy::alarm))
        {
            return ConnectionStatus::Alarm(a);
        }
        if self.failures > 0 {
            return ConnectionStatus::Backoff {
                failures: self.failures,
            };
        }
        if self.connected {
            ConnectionStatus::Connected
        } else {
            ConnectionStatus::Disconnected
        }
    }

    fn diagnostics(&self) -> Option<SourceDiagnostics> {
        let st = self.proxy.as_ref().map(Proxy::stats).unwrap_or_default();
        let rps = match (self.rate.front(), self.rate.back()) {
            (Some((t0, n0)), Some((t1, n1))) if t1 > t0 => {
                (n1 - n0) as f64 / t1.duration_since(*t0).as_secs_f64()
            }
            _ => 0.0,
        };
        let mut bad: Vec<(String, String)> = self
            .tags
            .iter()
            .filter(|(_, s)| s.bad_until.is_some())
            .map(|(n, s)| (n.clone(), s.error.clone().unwrap_or_default()))
            .collect();
        bad.sort();
        Some(SourceDiagnostics {
            requests_per_s: rps,
            request_cap_per_s: self.spec.max_requests_per_s,
            requests_allowed: st.frames_allowed,
            requests_denied: st.denied,
            rtt_s: self.last_rtt,
            throttled_s: st.throttled_ms as f64 / 1000.0,
            bad_tags: bad,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::decode::tests::{entry, template};
    use super::*;

    /// The names a fake discovery reader was asked for.
    type Asked = std::rc::Rc<std::cell::RefCell<Vec<String>>>;

    /// Answers discovery reads from a fixed table; records every name.
    fn fake(
        table: Vec<(&'static str, Vec<u8>)>,
    ) -> (impl FnMut(&str) -> Result<ReadResult, SourceError>, Asked) {
        let asked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let log = std::rc::Rc::clone(&asked);
        let f = move |name: &str| {
            log.borrow_mut().push(name.to_owned());
            Ok(table
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, b)| (vec![0xA0, 0x02], b.clone()))
                .ok_or_else(|| "tag not found".to_owned()))
        };
        (f, asked)
    }

    #[test]
    fn discovery_finds_instructions_by_template_name_and_probe() {
        let mut controller = entry(1, 0xCA, "Ambient");
        controller.extend(entry(2, 0x8000 | 0x101, "FIC101"));
        controller.extend(entry(3, 0x8000 | 0x102, "Recipe"));
        controller.extend(entry(4, 0x2000 | 0x8000 | 0x101, "Spares"));
        controller.extend(entry(5, 0x1000 | 0x8000 | 0x103, "__Hidden"));
        controller.extend(entry(6, 0x1068, "Program:Area1"));
        let mut area1 = entry(10, 0x8000 | 0x104, "LIC300");
        area1.extend(entry(11, 0x8000 | 0x105, "TIC200"));
        area1.extend(entry(12, 0x8000 | 0x106, "PIC5"));
        let (mut read, asked) = fake(vec![
            ("@tags", controller),
            ("Program:Area1.@tags", area1),
            ("@udt/257", template(0x101, "PID_ENHANCED", 4)),
            ("@udt/258", template(0x102, "RECIPE_UDT", 2)),
            ("@udt/260", template(0x104, "P_PID", 6)),
            ("@udt/261", template(0x105, "Site_PIDE", 6)),
            // Type 0x106 has no readable template; it has .UPD.
            ("Program:Area1.PIC5.UPD", 0.5f32.to_le_bytes().to_vec()),
        ]);
        let mut notes = Vec::new();
        let plans = discover_with(&mut read, &["Site_PIDE".to_owned()], &mut notes).unwrap();
        let found: Vec<(String, LoopKind)> =
            plans.iter().map(|p| (p.id.0.clone(), p.kind)).collect();
        assert_eq!(
            found,
            vec![
                ("FIC101".to_owned(), LoopKind::Pide),
                ("Program:Area1.LIC300".to_owned(), LoopKind::Ppid),
                ("Program:Area1.PIC5".to_owned(), LoopKind::Pid),
                ("Program:Area1.TIC200".to_owned(), LoopKind::PPide),
            ]
        );
        assert!(notes.iter().any(|n| n.contains("array")), "{notes:?}");
        assert!(
            notes.iter().any(|n| n.contains("because it has .UPD")),
            "{notes:?}"
        );
        let asked = asked.borrow();
        // The system tag's type is never read; probes stop at the first hit.
        assert!(!asked.iter().any(|n| n == "@udt/259"));
        assert!(asked.contains(&"Program:Area1.PIC5.Val_ExecTime".to_owned()));
        assert!(!asked.iter().any(|n| n.ends_with("Recipe.UPD")));
    }

    #[test]
    fn discovery_stops_on_an_alarm_and_reports_a_bad_listing() {
        let mut read = |_: &str| -> Result<ReadResult, SourceError> {
            Err(SourceError::Comms("alarm".into()))
        };
        assert!(discover_with(&mut read, &[], &mut Vec::new()).is_err());
        let (mut read, _) = fake(vec![("@tags", vec![1, 2, 3])]);
        let e = discover_with(&mut read, &[], &mut Vec::new()).unwrap_err();
        assert!(e.to_string().contains("controller tags"), "{e}");
    }

    #[test]
    fn spec_limits() {
        let mk = |addr: &str| {
            ConnectSpec::new(
                addr,
                CipPath::parse("1,0").unwrap(),
                PlcFamily::ControlLogix,
                LoopSelection::Tags(Vec::new()),
            )
        };
        assert_eq!(mk("10.1.2.3").validate().unwrap().port(), 44818);
        assert_eq!(mk("10.1.2.3:2222").validate().unwrap().port(), 2222);
        assert!(mk("plc.local").validate().is_err());
        assert!(mk("0.0.0.0").validate().is_err());
        assert!(mk("255.255.255.255").validate().is_err());
        assert!(mk("10.1.2.3:x").validate().is_err());
        let mut s = mk("10.1.2.3");
        s.poll_period = Seconds::new(0.049);
        assert!(s.validate().is_err());
        s.poll_period = Seconds::new(f64::NAN);
        assert!(s.validate().is_err());
        let mut s = mk("10.1.2.3");
        s.max_requests_per_s = 20.5;
        assert!(s.validate().is_err());
        s.max_requests_per_s = 0.0;
        assert!(s.validate().is_err());
        s.max_requests_per_s = 5.0;
        assert!(s.validate().is_ok());
    }
}
