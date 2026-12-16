//! The fail-closed CIP allowlist proxy (`SPEC.md` §6.3, `CLAUDE.md` §1.2
//! layer 4).
//!
//! The proxy listens on `127.0.0.1` on a port chosen by the operating
//! system. libplctag (and the identity reader) connect to it instead of the
//! controller. For each client it opens one TCP connection to the
//! controller and relays whole encapsulation frames:
//!
//! - client to controller: every frame is parsed and checked by
//!   [`policy::check_frame`] before a single byte is forwarded. A denied
//!   frame is not forwarded; both connections are closed, the proxy trips
//!   (it refuses every later client) and the alarm is kept for the source
//!   to report.
//! - controller to client: frames are length-checked and forwarded; Forward
//!   Open and Forward Close replies update the open connection ids.
//!
//! The proxy also enforces the request-rate cap by delaying, never
//! dropping, CIP requests.

use super::policy::{self, Connections};
use super::wire::{ENCAP_HEADER_LEN, EncapHeader, MAX_REQUEST_PAYLOAD, command};
use lt_core::events::{DenyReason, ProxyAlarm};
use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

/// How long to wait for the controller to accept a TCP connection.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// How often the accept loop checks whether it should stop.
const ACCEPT_POLL: Duration = Duration::from_millis(20);
/// Frames kept for diagnosis and for the recorded-traffic tests.
const CAPTURE_LIMIT: usize = 20_000;

/// Proxy settings.
#[derive(Debug, Clone)]
pub struct ProxyConfig {
    /// The controller's EtherNet/IP address (TCP port 44818 normally).
    pub controller: SocketAddr,
    /// Label for alarms: controller address and path.
    pub label: String,
    /// Request-rate cap, CIP requests (SendRRData and SendUnitData frames)
    /// per second.
    pub max_requests_per_s: f64,
    /// Keep a copy of every frame in memory (bounded), for diagnosis.
    pub capture: bool,
}

/// Direction of a captured frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// From the client (libplctag) towards the controller.
    ToController,
    /// From the controller towards the client.
    FromController,
}

/// One captured frame.
#[derive(Debug, Clone)]
pub struct CapturedFrame {
    /// Seconds since the proxy started.
    pub t: f64,
    /// Direction.
    pub direction: Direction,
    /// `false` if the frame was denied (and so never forwarded).
    pub forwarded: bool,
    /// The complete frame.
    pub bytes: Vec<u8>,
}

impl CapturedFrame {
    /// One line of the capture text format: time in seconds, `>` (to the
    /// controller) or `<` (from it), `fwd` or `DENIED`, then the frame in
    /// hex.
    pub fn to_line(&self) -> String {
        let dir = match self.direction {
            Direction::ToController => '>',
            Direction::FromController => '<',
        };
        let state = if self.forwarded { "fwd" } else { "DENIED" };
        let mut hex = String::with_capacity(self.bytes.len() * 2);
        for b in &self.bytes {
            hex.push_str(&format!("{b:02X}"));
        }
        format!("{:.4} {dir} {state} {hex}", self.t)
    }

    /// Parses a line written by [`CapturedFrame::to_line`]. Blank lines
    /// and lines starting with `#` give `Ok(None)`.
    pub fn from_line(line: &str) -> Result<Option<Self>, String> {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            return Ok(None);
        }
        let mut parts = line.split_whitespace();
        let mut next = |what: &str| parts.next().ok_or_else(|| format!("missing {what}"));
        let t: f64 = next("time")?
            .parse()
            .map_err(|_| "invalid time".to_owned())?;
        let direction = match next("direction")? {
            ">" => Direction::ToController,
            "<" => Direction::FromController,
            d => return Err(format!("invalid direction '{d}'")),
        };
        let forwarded = match next("state")? {
            "fwd" => true,
            "DENIED" => false,
            s => return Err(format!("invalid state '{s}'")),
        };
        let hex = next("frame")?;
        if hex.len() % 2 != 0 {
            return Err("odd number of hex digits".into());
        }
        let bytes = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16))
            .collect::<Result<Vec<u8>, _>>()
            .map_err(|_| "invalid hex".to_owned())?;
        Ok(Some(Self {
            t,
            direction,
            forwarded,
            bytes,
        }))
    }
}

/// Counters, readable at any time.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProxyStats {
    /// Client frames forwarded.
    pub frames_allowed: u64,
    /// CIP requests forwarded, counting each embedded request.
    pub requests_allowed: u64,
    /// Frames denied (at most one per session; the session then closes).
    pub denied: u64,
    /// Every (class, service) pair forwarded, with counts. `None` as the
    /// class means a symbolic tag path.
    pub seen: BTreeMap<(Option<u16>, u8), u64>,
    /// Client TCP connections accepted.
    pub clients: u64,
    /// Client connections refused (non-loopback peer, a second client at
    /// the same time, or after an alarm).
    pub refused: u64,
    /// Total time requests were held back by the rate cap, ms.
    pub throttled_ms: u64,
}

#[derive(Debug, Default)]
struct Shared {
    stats: Mutex<ProxyStats>,
    alarm: Mutex<Option<ProxyAlarm>>,
    tripped: AtomicBool,
    busy: AtomicBool,
    stop: AtomicBool,
    streams: Mutex<Vec<(u64, TcpStream)>>,
    next_session: std::sync::atomic::AtomicU64,
    capture: Mutex<Vec<CapturedFrame>>,
}

/// Locks a mutex, recovering the data if another thread panicked while
/// holding it (the data are counters and lists, always consistent).
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A running proxy. Dropping it stops the listener and closes every
/// connection.
#[derive(Debug)]
pub struct Proxy {
    port: u16,
    shared: Arc<Shared>,
    accept: Option<JoinHandle<()>>,
}

impl Proxy {
    /// Binds `127.0.0.1:0` and starts accepting clients.
    pub fn start(config: ProxyConfig) -> io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let shared = Arc::new(Shared::default());
        let s = Arc::clone(&shared);
        let accept = thread::Builder::new()
            .name("cip-proxy-accept".into())
            .spawn(move || accept_loop(listener, config, s))?;
        Ok(Self {
            port,
            shared,
            accept: Some(accept),
        })
    }

    /// The loopback port libplctag must use as its gateway.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// The alarm, if the proxy has denied a request.
    pub fn alarm(&self) -> Option<ProxyAlarm> {
        lock(&self.shared.alarm).clone()
    }

    /// Current counters.
    pub fn stats(&self) -> ProxyStats {
        lock(&self.shared.stats).clone()
    }

    /// `true` when no client is connected.
    pub fn idle(&self) -> bool {
        !self.shared.busy.load(Ordering::SeqCst)
    }

    /// Captured frames so far (empty unless capture was enabled).
    pub fn capture(&self) -> Vec<CapturedFrame> {
        lock(&self.shared.capture).clone()
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        for (_, s) in lock(&self.shared.streams).drain(..) {
            let _ = s.shutdown(Shutdown::Both);
        }
        if let Some(h) = self.accept.take() {
            let _ = h.join();
        }
    }
}

fn accept_loop(listener: TcpListener, config: ProxyConfig, shared: Arc<Shared>) {
    let started = Instant::now();
    let mut workers: Vec<JoinHandle<()>> = Vec::new();
    while !shared.stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((client, peer)) => {
                // Accepted sockets inherit non-blocking mode on Windows.
                let blocking = client.set_nonblocking(false).is_ok();
                let refuse = !blocking
                    || !peer.ip().is_loopback()
                    || shared.tripped.load(Ordering::SeqCst)
                    || shared.busy.swap(true, Ordering::SeqCst);
                if refuse {
                    lock(&shared.stats).refused += 1;
                    let _ = client.shutdown(Shutdown::Both);
                    continue;
                }
                lock(&shared.stats).clients += 1;
                let s = Arc::clone(&shared);
                let cfg = config.clone();
                let spawned = thread::Builder::new()
                    .name("cip-proxy-session".into())
                    .spawn(move || {
                        session(client, &cfg, &s, started);
                        s.busy.store(false, Ordering::SeqCst);
                    });
                match spawned {
                    Ok(h) => workers.push(h),
                    Err(_) => shared.busy.store(false, Ordering::SeqCst),
                }
                workers.retain(|h| !h.is_finished());
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => thread::sleep(ACCEPT_POLL),
            Err(_) => thread::sleep(ACCEPT_POLL),
        }
    }
    for h in workers {
        let _ = h.join();
    }
}

/// Reads one encapsulation frame. Returns `Ok(None)` at a clean end of
/// stream before a header. `max_payload` bounds the length field.
pub(super) fn read_frame(
    stream: &mut TcpStream,
    max_payload: usize,
) -> io::Result<Option<Vec<u8>>> {
    let mut header = [0u8; ENCAP_HEADER_LEN];
    let mut got = 0;
    while got < ENCAP_HEADER_LEN {
        let n = stream.read(&mut header[got..])?;
        if n == 0 {
            return if got == 0 {
                Ok(None)
            } else {
                Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "truncated header",
                ))
            };
        }
        got += n;
    }
    let length = u16::from_le_bytes([header[2], header[3]]) as usize;
    if length > max_payload {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("frame length {length} exceeds {max_payload}"),
        ));
    }
    let mut frame = Vec::with_capacity(ENCAP_HEADER_LEN + length);
    frame.extend_from_slice(&header);
    frame.resize(ENCAP_HEADER_LEN + length, 0);
    stream.read_exact(&mut frame[ENCAP_HEADER_LEN..])?;
    Ok(Some(frame))
}

fn hex_prefix(bytes: &[u8], n: usize) -> String {
    bytes
        .iter()
        .take(n)
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Token bucket for the request-rate cap.
struct Bucket {
    rate: f64,
    capacity: f64,
    tokens: f64,
    last: Instant,
}

impl Bucket {
    fn new(rate: f64) -> Self {
        let rate = rate.max(0.1);
        let capacity = (rate * 0.25).max(1.0);
        Self {
            rate,
            capacity,
            tokens: capacity,
            last: Instant::now(),
        }
    }

    /// How long to wait before one more request may go.
    fn take(&mut self, now: Instant) -> Duration {
        let dt = now.saturating_duration_since(self.last).as_secs_f64();
        self.last = now;
        self.tokens = (self.tokens + dt * self.rate).min(self.capacity);
        self.tokens -= 1.0;
        if self.tokens >= 0.0 {
            Duration::ZERO
        } else {
            Duration::from_secs_f64(-self.tokens / self.rate)
        }
    }
}

fn capture(shared: &Shared, cfg: &ProxyConfig, frame: CapturedFrame) {
    if !cfg.capture {
        return;
    }
    let mut c = lock(&shared.capture);
    if c.len() < CAPTURE_LIMIT {
        c.push(frame);
    }
}

fn trip(shared: &Shared, cfg: &ProxyConfig, reason: DenyReason, frame: &[u8]) {
    let alarm = ProxyAlarm {
        time: SystemTime::now(),
        controller: cfg.label.clone(),
        reason,
        frame_hex_prefix: hex_prefix(frame, 64),
    };
    shared.tripped.store(true, Ordering::SeqCst);
    lock(&shared.stats).denied += 1;
    let mut a = lock(&shared.alarm);
    if a.is_none() {
        *a = Some(alarm);
    }
}

/// Relays one client session until either side closes or a frame is
/// denied.
fn session(mut client: TcpStream, cfg: &ProxyConfig, shared: &Arc<Shared>, started: Instant) {
    let Ok(mut upstream) = TcpStream::connect_timeout(&cfg.controller, CONNECT_TIMEOUT) else {
        let _ = client.shutdown(Shutdown::Both);
        return;
    };
    let _ = client.set_nodelay(true);
    let _ = upstream.set_nodelay(true);
    let (Ok(client2), Ok(upstream2)) = (client.try_clone(), upstream.try_clone()) else {
        let _ = client.shutdown(Shutdown::Both);
        let _ = upstream.shutdown(Shutdown::Both);
        return;
    };
    let id = shared.next_session.fetch_add(1, Ordering::SeqCst);
    {
        let mut streams = lock(&shared.streams);
        if let (Ok(a), Ok(b)) = (client.try_clone(), upstream.try_clone()) {
            streams.push((id, a));
            streams.push((id, b));
        }
    }
    let conns = Arc::new(Mutex::new(Connections::default()));

    // Controller to client.
    let back = {
        let shared = Arc::clone(shared);
        let cfg = cfg.clone();
        let conns = Arc::clone(&conns);
        let mut from = upstream2;
        let mut to = client2;
        thread::Builder::new()
            .name("cip-proxy-reply".into())
            .spawn(move || {
                while let Ok(Some(frame)) = read_frame(&mut from, u16::MAX as usize) {
                    if lock(&conns).observe_reply(&frame).is_err() {
                        break;
                    }
                    capture(
                        &shared,
                        &cfg,
                        CapturedFrame {
                            t: started.elapsed().as_secs_f64(),
                            direction: Direction::FromController,
                            forwarded: true,
                            bytes: frame.clone(),
                        },
                    );
                    if to.write_all(&frame).is_err() {
                        break;
                    }
                }
                let _ = from.shutdown(Shutdown::Both);
                let _ = to.shutdown(Shutdown::Both);
            })
    };

    // Client to controller, through the allowlist.
    let mut bucket = Bucket::new(cfg.max_requests_per_s);
    loop {
        let frame = match read_frame(&mut client, MAX_REQUEST_PAYLOAD) {
            Ok(Some(f)) => f,
            Ok(None) => break,
            Err(e) => {
                if e.kind() == io::ErrorKind::InvalidData {
                    trip(
                        shared,
                        cfg,
                        DenyReason::Unparseable {
                            detail: e.to_string(),
                        },
                        &[],
                    );
                }
                break;
            }
        };
        let verdict = policy::check_frame(&frame, &lock(&conns));
        match verdict {
            Err(reason) => {
                capture(
                    shared,
                    cfg,
                    CapturedFrame {
                        t: started.elapsed().as_secs_f64(),
                        direction: Direction::ToController,
                        forwarded: false,
                        bytes: frame.clone(),
                    },
                );
                trip(shared, cfg, reason, &frame);
                break;
            }
            Ok(allowed) => {
                let mut frame = frame;
                policy::normalise(&mut frame);
                let is_request = EncapHeader::parse(&frame[..ENCAP_HEADER_LEN])
                    .map(|h| {
                        h.command == command::SEND_RR_DATA || h.command == command::SEND_UNIT_DATA
                    })
                    .unwrap_or(false);
                if is_request {
                    let wait = bucket.take(Instant::now());
                    if !wait.is_zero() {
                        thread::sleep(wait);
                        lock(&shared.stats).throttled_ms += wait.as_millis() as u64;
                    }
                }
                {
                    let mut st = lock(&shared.stats);
                    st.frames_allowed += 1;
                    st.requests_allowed += allowed.requests.len() as u64;
                    for pair in &allowed.requests {
                        *st.seen.entry(*pair).or_insert(0) += 1;
                    }
                }
                capture(
                    shared,
                    cfg,
                    CapturedFrame {
                        t: started.elapsed().as_secs_f64(),
                        direction: Direction::ToController,
                        forwarded: true,
                        bytes: frame.clone(),
                    },
                );
                if upstream.write_all(&frame).is_err() {
                    break;
                }
            }
        }
    }
    let _ = client.shutdown(Shutdown::Both);
    let _ = upstream.shutdown(Shutdown::Both);
    if let Ok(h) = back {
        let _ = h.join();
    }
    // Forget the stream clones of this session.
    lock(&shared.streams).retain(|(sid, _)| *sid != id);
}

#[cfg(test)]
mod tests {
    use super::super::wire::build;
    use super::*;

    /// A fake controller that answers RegisterSession and echoes every
    /// other frame back, recording what it received.
    /// Frames the fake controller received.
    type Received = Arc<Mutex<Vec<Vec<u8>>>>;

    fn fake_controller() -> (SocketAddr, Received, JoinHandle<()>) {
        let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = l.local_addr().unwrap();
        let got = Arc::new(Mutex::new(Vec::new()));
        let g = Arc::clone(&got);
        let h = thread::spawn(move || {
            if let Ok((mut s, _)) = l.accept() {
                while let Ok(Some(f)) = read_frame(&mut s, u16::MAX as usize) {
                    g.lock().unwrap().push(f.clone());
                    if s.write_all(&f).is_err() {
                        break;
                    }
                }
            }
        });
        (addr, got, h)
    }

    fn config(addr: SocketAddr, rate: f64) -> ProxyConfig {
        ProxyConfig {
            controller: addr,
            label: "test".into(),
            max_requests_per_s: rate,
            capture: true,
        }
    }

    fn wait_for<F: Fn() -> bool>(f: F) {
        let t = Instant::now();
        while !f() && t.elapsed() < Duration::from_secs(5) {
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn relays_allowed_frames_and_trips_on_a_write() {
        let (addr, got, h) = fake_controller();
        let proxy = Proxy::start(config(addr, 1000.0)).unwrap();
        let mut c = TcpStream::connect(("127.0.0.1", proxy.port())).unwrap();
        let reg = build::register_session();
        c.write_all(&reg).unwrap();
        let echo = read_frame(&mut c, 65535).unwrap().unwrap();
        assert_eq!(echo, reg);
        let read = build::request(0x4C, &build::symbolic_path("PV"), &[1, 0]);
        c.write_all(&build::send_rr_data(1, [0; 8], &read)).unwrap();
        read_frame(&mut c, 65535).unwrap().unwrap();
        // A write: never forwarded, the session closes, the alarm is set.
        let write = build::request(
            0x4D,
            &build::symbolic_path("SP"),
            &[0xCA, 0, 1, 0, 0, 0, 0, 0],
        );
        c.write_all(&build::send_rr_data(1, [0; 8], &write))
            .unwrap();
        assert!(matches!(read_frame(&mut c, 65535), Ok(None) | Err(_)));
        wait_for(|| proxy.alarm().is_some());
        let alarm = proxy.alarm().unwrap();
        assert_eq!(
            alarm.reason,
            DenyReason::CipService {
                class: None,
                service: 0x4D
            }
        );
        h.join().unwrap();
        let got = got.lock().unwrap();
        assert_eq!(
            got.len(),
            2,
            "only the two allowed frames reached the controller"
        );
        let st = proxy.stats();
        assert_eq!((st.frames_allowed, st.denied), (2, 1));
        assert_eq!(st.seen.get(&(None, 0x4C)), Some(&1));
        // The proxy now refuses new clients.
        let mut c2 = TcpStream::connect(("127.0.0.1", proxy.port())).unwrap();
        let _ = c2.write_all(&build::register_session());
        assert!(matches!(read_frame(&mut c2, 65535), Ok(None) | Err(_)));
        wait_for(|| proxy.stats().refused == 1);
        assert_eq!(proxy.stats().refused, 1);
        let cap = proxy.capture();
        assert!(
            cap.iter()
                .any(|f| !f.forwarded && f.direction == Direction::ToController)
        );
    }

    #[test]
    fn oversized_length_trips_without_reading_the_body() {
        let (addr, got, h) = fake_controller();
        let proxy = Proxy::start(config(addr, 1000.0)).unwrap();
        let mut c = TcpStream::connect(("127.0.0.1", proxy.port())).unwrap();
        let mut f = build::register_session();
        f[2..4].copy_from_slice(&(MAX_REQUEST_PAYLOAD as u16 + 1).to_le_bytes());
        c.write_all(&f).unwrap();
        wait_for(|| proxy.alarm().is_some());
        assert!(matches!(
            proxy.alarm().unwrap().reason,
            DenyReason::Unparseable { .. }
        ));
        drop(proxy);
        h.join().unwrap();
        assert!(got.lock().unwrap().is_empty());
    }

    #[test]
    fn bucket_holds_the_average_rate() {
        let mut b = Bucket::new(20.0);
        let t0 = Instant::now();
        // Burst of 5 (capacity 20 * 0.25) passes at once.
        let mut waits = Vec::new();
        for _ in 0..7 {
            waits.push(b.take(t0));
        }
        assert!(waits[..5].iter().all(|w| w.is_zero()));
        assert!((waits[5].as_secs_f64() - 0.05).abs() < 1e-9);
        assert!((waits[6].as_secs_f64() - 0.10).abs() < 1e-9);
    }
}
