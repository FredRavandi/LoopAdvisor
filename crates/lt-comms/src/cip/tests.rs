//! Integration tests of the live source and the proxy against libplctag's
//! `ab_server` (`CLAUDE.md` §1.2, layer 5), plus replay of recorded traffic.
//!
//! `ab_server` is built by `cargo xtask ab-server`. It supports atomic tags
//! only and no Multiple Service Packet, so these tests use a custom tag map
//! and turn packing off.

use super::abtest::AbServer;
use super::attrs::{CipPath, PlcFamily};
use super::policy::{self, Connections};
use super::proxy::{CapturedFrame, Direction, Proxy, ProxyConfig, read_frame};
use super::source::{CipSource, ConnectSpec, LoopSelection};
use super::tagmap::TagMapFile;
use super::wire::{build, service};
use crate::source::{ReadOnlySource, SourceError};
use lt_core::config::{ConnectionStatus, LoopId, SignalId, SignalKind};
use lt_core::units::Seconds;
use std::collections::BTreeSet;
use std::io::Write as _;
use std::net::{Shutdown, TcpStream};
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

const TAGS: &[&str] = &[
    "PV:REAL[1]",
    "SP:REAL[1]",
    "CV:REAL[1]",
    "Auto:BOOL[1]",
    "Man:BOOL[1]",
    "Kc:REAL[1]",
    "Ti:REAL[1]",
    "Td:DINT[1]",
];

const MAP: &str = r#"
    [loops.TIC1]
    kind = "custom"
    pv = "PV"
    sp = "SP"
    cv = "CV"
    mode = { auto = "Auto", manual = "Man" }
    pv_span = [0.0, 200.0]
    cv_span = [0.0, 100.0]
    gains = { kc = "Kc", ti_min = "Ti", td_min = "Td" }
    update_s = 0.5

    [loops.BAD]
    kind = "custom"
    pv = "Missing"
    cv = "CV"
    pv_span = [0.0, 100.0]
    cv_span = [0.0, 100.0]
"#;

/// The (class, service) pairs a read-only session may use (`SPEC.md`
/// §6.3). `None` is a symbolic tag path.
fn allowlist() -> BTreeSet<(Option<u16>, u8)> {
    BTreeSet::from([
        (None, 0x4C),
        (None, 0x52),
        (Some(0x01), 0x01),
        (Some(0x01), 0x0E),
        (Some(0x02), 0x0A),
        (Some(0x06), 0x4E),
        (Some(0x06), 0x52),
        (Some(0x06), 0x54),
        (Some(0x06), 0x5B),
        (Some(0x6B), 0x4C),
        (Some(0x6B), 0x52),
        (Some(0x6B), 0x55),
        (Some(0x6C), 0x03),
        (Some(0x6C), 0x4C),
    ])
}

fn spec(server: &AbServer, capture: bool) -> ConnectSpec {
    let mut s = ConnectSpec::new(
        &format!("127.0.0.1:{}", server.port),
        CipPath::parse("1,0").unwrap(),
        PlcFamily::ControlLogix,
        LoopSelection::Map(TagMapFile::parse(MAP).unwrap()),
    );
    s.poll_period = Seconds::new(0.05);
    s.capture = capture;
    s.packing = false;
    s
}

fn sig(id: &str, kind: SignalKind) -> SignalId {
    SignalId {
        loop_id: LoopId(id.into()),
        kind,
    }
}

fn testdata() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata/cip")
}

#[test]
fn every_read_path_goes_through_the_proxy_with_no_denials() {
    let server = AbServer::start(TAGS);
    let mut src = CipSource::new(spec(&server, true)).unwrap();

    // ab_server has no Identity object: the identity falls back.
    let id = src.identity().unwrap();
    assert_eq!(id.catalog, "unknown");

    let loops = src.list_loops().unwrap();
    assert_eq!(loops.len(), 2);

    let config = src.read_loop_config(&LoopId("TIC1".into())).unwrap();
    assert_eq!(config.pv_span.lo().get(), 0.0);
    assert_eq!(config.pv_span.hi().get(), 200.0);
    assert_eq!(config.update_period.get(), 0.5);

    let signals = [
        sig("TIC1", SignalKind::Pv),
        sig("TIC1", SignalKind::Sp),
        sig("TIC1", SignalKind::Cv),
        sig("TIC1", SignalKind::Mode),
        sig("BAD", SignalKind::Pv),
    ];
    let mut last_t = -1.0;
    for _ in 0..12 {
        let s = src.read_samples(&signals).unwrap();
        assert!(s.t.get() > last_t);
        last_t = s.t.get();
        assert!(s.rtt.is_some());
        assert_eq!(s.values[0].1, 0.0, "PV");
        assert_eq!(s.values[1].1, 0.0, "SP");
        assert_eq!(s.values[2].1, 0.0, "CV");
        assert!(s.values[4].1.is_nan(), "a missing tag reads as NaN");
    }
    assert_eq!(src.status(), ConnectionStatus::Connected);
    let diag = src.diagnostics().unwrap();
    assert_eq!(diag.requests_denied, 0);
    assert!(
        diag.bad_tags.iter().any(|(n, _)| n == "Missing"),
        "{diag:?}"
    );
    assert!(
        diag.requests_per_s <= 20.0 * 1.25,
        "request rate {} above the cap",
        diag.requests_per_s
    );

    let st = src.proxy_stats().unwrap();
    assert_eq!(st.denied, 0);
    let allowed = allowlist();
    for pair in st.seen.keys() {
        assert!(
            allowed.contains(pair),
            "non-allowlisted request {pair:02X?}"
        );
    }
    // One CIP connection per controller.
    let opens = st.seen.get(&(Some(0x06), 0x5B)).copied().unwrap_or(0)
        + st.seen.get(&(Some(0x06), 0x54)).copied().unwrap_or(0);
    assert_eq!(opens, 1, "{st:#?}");

    let frames = src.captured();
    assert!(frames.iter().all(|f| f.forwarded));
    if std::env::var_os("LT_RECORD_CIP").is_some() {
        let mut text = String::from(
            "# libplctag 2.6.3 against ab_server: identity, custom tag map, 12 polls.\n\
             # Recorded by `LT_RECORD_CIP=1 cargo test -p lt-comms every_read_path`.\n",
        );
        for f in &frames {
            text.push_str(&f.to_line());
            text.push('\n');
        }
        std::fs::create_dir_all(testdata()).unwrap();
        std::fs::write(testdata().join("ab_server_custom_map.txt"), text).unwrap();
    }
}

/// A raw EtherNet/IP client that talks to the proxy directly.
struct RawClient {
    stream: TcpStream,
    session: u32,
}

impl RawClient {
    fn connect(proxy: &Proxy) -> Self {
        let mut stream = TcpStream::connect(("127.0.0.1", proxy.port())).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        stream.write_all(&build::register_session()).unwrap();
        let reply = read_frame(&mut stream, 8192).unwrap().unwrap();
        let session = u32::from_le_bytes([reply[4], reply[5], reply[6], reply[7]]);
        Self { stream, session }
    }

    /// Sends a frame and returns the reply, or `None` if the proxy closed
    /// the connection.
    fn send(&mut self, frame: &[u8]) -> Option<Vec<u8>> {
        if self.stream.write_all(frame).is_err() {
            return None;
        }
        read_frame(&mut self.stream, 8192).ok().flatten()
    }

    /// Opens a class 3 connection to the message router and returns the
    /// O->T connection id.
    fn forward_open(&mut self) -> u32 {
        let fo = build::forward_open(true, 0xA3, 7, &[0x01, 0x00, 0x20, 0x02, 0x24, 0x01]);
        let reply = self
            .send(&build::send_rr_data(self.session, [0; 8], &fo))
            .expect("Forward Open reply");
        // 24-byte header, 16 bytes of CPF, then the CIP reply.
        assert_eq!(reply[40], 0xDB, "Large Forward Open reply");
        assert_eq!(reply[42], 0, "Forward Open status");
        u32::from_le_bytes([reply[44], reply[45], reply[46], reply[47]])
    }
}

fn tag_path(name: &str) -> Vec<u8> {
    build::symbolic_path(name)
}

/// Write Tag of a REAL.
fn tag_write(name: &str, v: f32) -> Vec<u8> {
    let mut d = vec![0xCA, 0x00, 0x01, 0x00];
    d.extend_from_slice(&v.to_le_bytes());
    build::request(service::TAG_WRITE, &tag_path(name), &d)
}

/// Write Tag Fragmented of a REAL at offset 0.
fn tag_write_frag(name: &str, v: f32) -> Vec<u8> {
    let mut d = vec![0xCA, 0x00, 0x01, 0x00, 0, 0, 0, 0];
    d.extend_from_slice(&v.to_le_bytes());
    build::request(service::TAG_WRITE_FRAG, &tag_path(name), &d)
}

/// Read-Modify-Write Tag (0x4E on a tag path) setting every bit.
fn tag_rmw(name: &str) -> Vec<u8> {
    let mut d = vec![0x04, 0x00];
    d.extend_from_slice(&[0xFF; 4]);
    d.extend_from_slice(&[0xFF; 4]);
    build::request(service::FORWARD_CLOSE_OR_RMW, &tag_path(name), &d)
}

fn tag_read(name: &str) -> Vec<u8> {
    build::request(service::READ, &tag_path(name), &[1, 0])
}

/// Reads PV through a new source and proxy.
fn read_pv(server: &AbServer) -> f64 {
    let mut src = CipSource::new(spec(server, false)).unwrap();
    let s = src.read_samples(&[sig("TIC1", SignalKind::Pv)]).unwrap();
    assert_eq!(src.proxy_stats().unwrap().denied, 0);
    s.values[0].1
}

#[test]
fn injected_writes_never_reach_the_controller() {
    let server = AbServer::start(TAGS);
    let route = [0x01, 0x00];
    let mut record = String::from(
        "# Injected writes sent straight to the proxy, one proxy per case. Every\n\
         # write is denied before it is forwarded.\n\
         # Recorded by `LT_RECORD_CIP=1 cargo test -p lt-comms injected_writes`.\n",
    );
    let cases: Vec<(&str, bool, Vec<u8>)> = vec![
        ("Write Tag", false, tag_write("PV", 42.0)),
        ("Write Tag Fragmented", false, tag_write_frag("PV", 42.0)),
        ("Read-Modify-Write Tag", false, tag_rmw("PV")),
        (
            "Write Tag in a Multiple Service Packet",
            false,
            build::multiple_service(&[tag_read("PV"), tag_write("PV", 42.0)]),
        ),
        (
            "Write Tag in an Unconnected Send",
            false,
            build::unconnected_send(&tag_write("PV", 42.0), &route),
        ),
        ("Write Tag on a connection", true, tag_write("PV", 42.0)),
        (
            "Write Tag in a Multiple Service Packet on a connection",
            true,
            build::multiple_service(&[tag_write_frag("PV", 42.0)]),
        ),
    ];
    for (what, connected, request) in cases {
        let proxy = Proxy::start(ProxyConfig {
            controller: server.addr(),
            label: "test".into(),
            max_requests_per_s: 20.0,
            capture: true,
        })
        .unwrap();
        let mut c = RawClient::connect(&proxy);
        let frame = if connected {
            let id = c.forward_open();
            build::send_unit_data(c.session, id, 1, &request)
        } else {
            build::send_rr_data(c.session, [0; 8], &request)
        };
        assert!(
            c.send(&frame).is_none(),
            "{what}: the proxy must close the session"
        );
        let alarm = proxy.alarm().unwrap_or_else(|| panic!("{what}: no alarm"));
        assert!(!alarm.reason.to_string().is_empty());
        let st = proxy.stats();
        assert_eq!(st.denied, 1, "{what}");
        assert!(
            !st.seen.keys().any(|(_, s)| [0x4D, 0x53].contains(s)),
            "{what}: a write was forwarded"
        );
        let denied: Vec<CapturedFrame> = proxy
            .capture()
            .into_iter()
            .filter(|f| !f.forwarded)
            .collect();
        assert_eq!(denied.len(), 1, "{what}");
        assert_eq!(denied[0].bytes, frame, "{what}");
        // The proxy refuses every later client.
        let mut late = TcpStream::connect(("127.0.0.1", proxy.port())).unwrap();
        late.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let _ = late.write_all(&build::register_session());
        assert!(
            read_frame(&mut late, 8192).ok().flatten().is_none(),
            "{what}"
        );
        let _ = c.stream.shutdown(Shutdown::Both);
        record.push_str(&format!("# {what}\n"));
        for f in proxy.capture() {
            record.push_str(&f.to_line());
            record.push('\n');
        }
    }
    assert_eq!(read_pv(&server), 0.0, "PV was changed");
    if std::env::var_os("LT_RECORD_CIP").is_some() {
        std::fs::create_dir_all(testdata()).unwrap();
        std::fs::write(testdata().join("injected_writes.txt"), record).unwrap();
    }
}

#[test]
fn communication_failures_back_off() {
    // A port with nothing listening.
    let port = {
        let l = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        l.local_addr().unwrap().port()
    };
    let mut s = ConnectSpec::new(
        &format!("127.0.0.1:{port}"),
        CipPath::parse("1,0").unwrap(),
        PlcFamily::ControlLogix,
        LoopSelection::Map(TagMapFile::parse(MAP).unwrap()),
    );
    s.poll_period = Seconds::new(0.05);
    s.packing = false;
    let mut src = CipSource::new(s).unwrap();
    let pv = [sig("TIC1", SignalKind::Pv)];
    let e = src.read_samples(&pv).unwrap_err();
    assert!(matches!(e, SourceError::Comms(_)), "{e}");
    assert_eq!(src.status(), ConnectionStatus::Backoff { failures: 1 });
    // Inside the back-off window nothing is sent.
    let t0 = Instant::now();
    let e = src.read_samples(&pv).unwrap_err();
    assert!(t0.elapsed() < Duration::from_millis(50));
    assert!(e.to_string().contains("retrying"), "{e}");
    // After it, the next attempt fails again and the wait doubles.
    thread::sleep(Duration::from_millis(150));
    assert!(src.read_samples(&pv).is_err());
    assert_eq!(src.status(), ConnectionStatus::Backoff { failures: 2 });
}

#[test]
fn recorded_traffic_passes_the_policy() {
    let mut files: Vec<PathBuf> = std::fs::read_dir(testdata())
        .map(|d| {
            d.filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|x| x == "txt"))
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    assert!(
        !files.is_empty(),
        "no recorded traffic under {:?}",
        testdata()
    );
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        let mut conns = Connections::default();
        let mut checked = 0;
        for (n, line) in text.lines().enumerate() {
            let Some(f) = CapturedFrame::from_line(line)
                .unwrap_or_else(|e| panic!("{file:?} line {}: {e}", n + 1))
            else {
                continue;
            };
            match f.direction {
                Direction::FromController => {
                    let _ = conns.observe_reply(&f.bytes);
                }
                Direction::ToController => {
                    let verdict = policy::check_frame(&f.bytes, &conns);
                    assert_eq!(
                        verdict.is_ok(),
                        f.forwarded,
                        "{file:?} line {}: {verdict:?}",
                        n + 1
                    );
                    checked += 1;
                }
            }
        }
        assert!(checked > 0, "{file:?} has no requests");
    }
}

#[test]
fn capture_lines_round_trip() {
    let f = CapturedFrame {
        t: 1.25,
        direction: Direction::ToController,
        forwarded: false,
        bytes: vec![0x65, 0x00, 0xAB],
    };
    let line = f.to_line();
    assert_eq!(line, "1.2500 > DENIED 6500AB");
    let g = CapturedFrame::from_line(&line).unwrap().unwrap();
    assert_eq!(g.bytes, f.bytes);
    assert!(!g.forwarded);
    assert!(CapturedFrame::from_line("# comment").unwrap().is_none());
    assert!(CapturedFrame::from_line("1.0 > fwd 6").is_err());
    assert!(CapturedFrame::from_line("1.0 ? fwd 65").is_err());
}

/// Fuzzing of the parsers and the policy (`plans/M3-plan.md` §7).
mod fuzz {
    use super::super::policy::{self, Connections};
    use super::super::wire::{self, build};
    use super::super::{decode, identity};
    use super::{CapturedFrame, allowlist};
    use proptest::prelude::*;

    /// A read request, as libplctag would build one.
    fn read_request() -> impl Strategy<Value = Vec<u8>> {
        (
            "[A-Za-z_][A-Za-z0-9_]{0,20}",
            prop_oneof![Just(0x4Cu8), Just(0x52u8)],
        )
            .prop_map(|(name, svc)| {
                let data: Vec<u8> = if svc == 0x52 {
                    vec![1, 0, 0, 0, 0, 0]
                } else {
                    vec![1, 0]
                };
                build::request(svc, &build::symbolic_path(&name), &data)
            })
    }

    /// A request that changes something on a tag.
    fn write_request() -> impl Strategy<Value = Vec<u8>> {
        (
            "[A-Za-z_][A-Za-z0-9_]{0,20}",
            prop_oneof![Just(0x4Du8), Just(0x53u8), Just(0x4Eu8)],
            proptest::collection::vec(any::<u8>(), 0..16),
        )
            .prop_map(|(name, svc, data)| build::request(svc, &build::symbolic_path(&name), &data))
    }

    /// Wraps a request in up to two layers: Multiple Service Packet and
    /// Unconnected Send, in either order.
    fn wrap(req: Vec<u8>, layers: u8) -> Vec<u8> {
        match layers % 4 {
            0 => req,
            1 => build::multiple_service(&[req]),
            2 => build::unconnected_send(&req, &[1, 0]),
            _ => build::unconnected_send(&build::multiple_service(&[req]), &[1, 0]),
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(2000))]

        #[test]
        fn parsers_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..300)) {
            let _ = wire::EncapHeader::parse(&bytes);
            let _ = wire::CpfPacket::parse(&bytes);
            let _ = wire::Request::parse(&bytes);
            let _ = wire::split_multiple_service(&bytes);
            let _ = wire::UnconnectedSend::parse(&bytes);
            let _ = wire::ForwardOpen::parse(&bytes, true);
            let _ = wire::ForwardOpen::parse(&bytes, false);
            let _ = wire::ForwardClose::parse(&bytes);
            let _ = wire::Reply::parse(&bytes);
            let _ = identity::parse(&bytes);
            let _ = decode::tag_list(&bytes);
            let _ = decode::template_name(&bytes);
            let _ = decode::value(&bytes[..bytes.len().min(2)], &bytes, None);
            let _ = Connections::default().observe_reply(&bytes);
            let _ = CapturedFrame::from_line(&String::from_utf8_lossy(&bytes));
        }

        #[test]
        fn arbitrary_frames_allow_only_allowlisted_requests(
            payload in proptest::collection::vec(any::<u8>(), 0..200),
            command in prop_oneof![Just(0x65u16), Just(0x66), Just(0x6F), Just(0x70), any::<u16>()],
        ) {
            let frame = build::frame(command, 1, [0; 8], &payload);
            if let Ok(a) = policy::check_frame(&frame, &Connections::default()) {
                let list = allowlist();
                for pair in &a.requests {
                    prop_assert!(list.contains(pair), "{pair:02X?}");
                }
            }
        }

        #[test]
        fn wrapped_reads_are_allowed(req in read_request(), layers in any::<u8>()) {
            let frame = build::send_rr_data(1, [0; 8], &wrap(req, layers));
            prop_assert!(policy::check_frame(&frame, &Connections::default()).is_ok());
        }

        #[test]
        fn wrapped_writes_are_denied(
            w in write_request(),
            reads in proptest::collection::vec(read_request(), 0..3),
            at in any::<usize>(),
            layers in any::<u8>(),
            connected in any::<bool>(),
        ) {
            let mut list = reads;
            let at = at % (list.len() + 1);
            list.insert(at, w.clone());
            let req = if list.len() == 1 { wrap(w, layers) } else {
                let msp = build::multiple_service(&list);
                if layers % 2 == 1 { build::unconnected_send(&msp, &[1, 0]) } else { msp }
            };
            let frame = if connected {
                build::send_unit_data(1, 0x1234, 1, &req)
            } else {
                build::send_rr_data(1, [0; 8], &req)
            };
            prop_assert!(policy::check_frame(&frame, &Connections::default()).is_err());
        }

        #[test]
        fn one_flipped_byte_never_lets_a_write_through(
            w in write_request(),
            pos in any::<usize>(),
            byte in any::<u8>(),
        ) {
            let mut frame = build::send_rr_data(1, [0; 8], &build::multiple_service(&[w]));
            let i = pos % frame.len();
            frame[i] = byte;
            if let Ok(a) = policy::check_frame(&frame, &Connections::default()) {
                prop_assert!(
                    !a.requests.iter().any(|(c, s)| c.is_none() && [0x4D, 0x53, 0x4E].contains(s)),
                    "{:02X?}", a.requests
                );
            }
        }
    }
}
