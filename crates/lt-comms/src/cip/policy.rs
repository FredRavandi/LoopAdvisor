//! The CIP allowlist (`SPEC.md` §6.3, `CLAUDE.md` §1.2 layer 4).
//!
//! [`check_frame`] decides, for one encapsulation frame from the client
//! (libplctag), whether it may be forwarded to the controller. Anything it
//! does not positively recognise as an allowlisted read is denied.
//! [`Connections`] follows Forward Open and Forward Close replies so that
//! connected data is only accepted on connections this proxy saw open.
//!
//! Allowed:
//!
//! | Frame | Rule |
//! |---|---|
//! | RegisterSession, UnRegisterSession, ListIdentity, ListServices | Fixed, small payloads only. |
//! | SendRRData | Null address + unconnected data. The request may be a Connection Manager request (Forward Open for class 3 to the Message Router, Forward Close, Unconnected Send) or a read. |
//! | SendUnitData | Connected address on a known connection + connected data with a read or a Multiple Service Packet of reads. |
//!
//! A read is: Read Tag (0x4C) or Read Tag Fragmented (0x52) on a symbolic
//! path or the Symbol class; Get Instance Attribute List (0x55) on the
//! Symbol class; Get Attribute List (0x03) or Read Template (0x4C) on the
//! Template class; Get Attributes All (0x01) or Get Attribute Single (0x0E)
//! on the Identity class.
//!
//! The interface handle of SendRRData and SendUnitData is not checked:
//! libplctag 2.6.3 leaves it uninitialised in Forward Close. The proxy sets
//! it to 0 (CIP) before forwarding ([`normalise`]), so the controller only
//! ever sees CIP.

use super::wire::{
    CpfPacket, EncapHeader, ForwardClose, ForwardOpen, MAX_REQUEST_PAYLOAD, Reply, Request, Target,
    UnconnectedSend, WireError, class, command, item, service, split_multiple_service,
};
use lt_core::events::DenyReason;
use std::collections::HashMap;

/// What an allowed frame carried, for the proxy's counters and for the
/// integration test that asserts only allowlisted pairs were sent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Allowed {
    /// Every CIP (class, service) pair in the frame, including embedded
    /// requests; `None` as the class means a symbolic tag path.
    pub requests: Vec<(Option<u16>, u8)>,
    /// A Forward Open in this frame, so its reply can be matched.
    pub forward_open: Option<ConnectionKey>,
    /// A Forward Close in this frame.
    pub forward_close: Option<ConnectionKey>,
}

/// Identifies a connection the way Forward Open and Forward Close do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ConnectionKey {
    /// Connection serial number.
    pub serial: u16,
    /// Originator vendor id.
    pub vendor: u16,
    /// Originator serial number.
    pub originator_serial: u32,
}

/// Connections opened through this proxy, keyed by their Forward Open
/// identity, with the O->T connection id the client must use.
#[derive(Debug, Clone, Default)]
pub struct Connections {
    open: HashMap<ConnectionKey, u32>,
}

impl Connections {
    /// `true` if `id` is the O->T id of a connection opened through this
    /// proxy.
    pub fn contains(&self, id: u32) -> bool {
        self.open.values().any(|&v| v == id)
    }

    /// `true` if no connection is open.
    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.open.is_empty()
    }

    /// Records the outcome of a reply from the controller. `pending` is
    /// what the matching request opened or closed.
    pub fn observe_reply(&mut self, reply_frame: &[u8]) -> Result<(), WireError> {
        let Some(reply) = unconnected_reply(reply_frame)? else {
            return Ok(());
        };
        if reply.status != 0 {
            return Ok(());
        }
        let s = reply.service & !service::REPLY;
        if s == service::FORWARD_OPEN || s == service::LARGE_FORWARD_OPEN {
            let mut r = super::wire::Reader::new(reply.data);
            let o_t = r.u32("O->T connection id")?;
            r.u32("T->O connection id")?;
            let serial = r.u16("connection serial")?;
            let vendor = r.u16("vendor id")?;
            let originator_serial = r.u32("originator serial")?;
            self.open.insert(
                ConnectionKey {
                    serial,
                    vendor,
                    originator_serial,
                },
                o_t,
            );
        } else if s == service::FORWARD_CLOSE_OR_RMW {
            let mut r = super::wire::Reader::new(reply.data);
            let serial = r.u16("connection serial")?;
            let vendor = r.u16("vendor id")?;
            let originator_serial = r.u32("originator serial")?;
            self.open.remove(&ConnectionKey {
                serial,
                vendor,
                originator_serial,
            });
        }
        Ok(())
    }
}

/// The CIP reply inside a SendRRData reply frame, if it is one.
fn unconnected_reply(frame: &[u8]) -> Result<Option<Reply<'_>>, WireError> {
    if frame.len() < super::wire::ENCAP_HEADER_LEN {
        return Err(WireError("reply shorter than a header".into()));
    }
    let h = EncapHeader::parse(&frame[..super::wire::ENCAP_HEADER_LEN])?;
    if h.command != command::SEND_RR_DATA || h.status != 0 {
        return Ok(None);
    }
    let cpf = CpfPacket::parse(&frame[super::wire::ENCAP_HEADER_LEN..])?;
    let Some(data) = cpf
        .items
        .iter()
        .find(|i| i.type_id == item::UNCONNECTED_DATA)
    else {
        return Ok(None);
    };
    Ok(Some(Reply::parse(data.data)?))
}

fn unparseable(e: WireError) -> DenyReason {
    DenyReason::Unparseable { detail: e.0 }
}

/// Where a request was found, which limits what it may be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    /// Top level of SendRRData (unconnected).
    Unconnected,
    /// Top level of SendUnitData (on an open connection).
    Connected,
    /// Inside a Multiple Service Packet.
    InMultiple,
    /// Inside an Unconnected Send.
    InUnconnectedSend,
}

impl Place {
    fn describe(self) -> &'static str {
        match self {
            Place::Unconnected => "in an unconnected message",
            Place::Connected => "on a connection",
            Place::InMultiple => "inside a Multiple Service Packet",
            Place::InUnconnectedSend => "inside an Unconnected Send",
        }
    }
}

/// `true` for the read services of the allowlist on their own targets.
fn is_read(target: Target, svc: u8) -> bool {
    match target {
        Target::Tag => matches!(svc, service::READ | service::UNCONNECTED_SEND_OR_READ_FRAG),
        Target::Class(class::SYMBOL) => matches!(
            svc,
            service::READ
                | service::UNCONNECTED_SEND_OR_READ_FRAG
                | service::GET_INSTANCE_ATTRIBUTE_LIST
        ),
        Target::Class(class::TEMPLATE) => {
            matches!(svc, service::GET_ATTRIBUTE_LIST | service::READ)
        }
        Target::Class(class::IDENTITY) => matches!(
            svc,
            service::GET_ATTRIBUTES_ALL | service::GET_ATTRIBUTE_SINGLE
        ),
        Target::Class(_) => false,
    }
}

/// Checks one CIP request and everything embedded in it.
fn check_request(bytes: &[u8], place: Place, out: &mut Allowed) -> Result<(), DenyReason> {
    let req = Request::parse(bytes).map_err(unparseable)?;
    if req.service & service::REPLY != 0 {
        return Err(DenyReason::Unparseable {
            detail: format!("reply service 0x{:02X} sent as a request", req.service),
        });
    }
    let target = req.target().map_err(unparseable)?;
    let svc = req.service;
    out.requests.push((target.class(), svc));
    let misplaced = |what: &str| DenyReason::Misplaced {
        class: target.class(),
        service: svc,
        detail: format!("{} ({what})", place.describe()),
    };

    if is_read(target, svc) {
        return Ok(());
    }
    match (target, svc) {
        (Target::Class(class::MESSAGE_ROUTER), service::MULTIPLE_SERVICE_PACKET) => {
            if !matches!(
                place,
                Place::Unconnected | Place::Connected | Place::InUnconnectedSend
            ) {
                return Err(misplaced("nested Multiple Service Packet"));
            }
            let parts = split_multiple_service(req.data).map_err(unparseable)?;
            for p in parts {
                check_request(p, Place::InMultiple, out)?;
            }
            Ok(())
        }
        (Target::Class(class::CONNECTION_MANAGER), service::UNCONNECTED_SEND_OR_READ_FRAG) => {
            if place != Place::Unconnected {
                return Err(misplaced(
                    "Unconnected Send is only allowed at the top level of SendRRData",
                ));
            }
            let us = UnconnectedSend::parse(req.data).map_err(unparseable)?;
            check_request(us.request, Place::InUnconnectedSend, out)
        }
        (Target::Class(class::CONNECTION_MANAGER), s)
            if s == service::FORWARD_OPEN || s == service::LARGE_FORWARD_OPEN =>
        {
            if place != Place::Unconnected {
                return Err(misplaced(
                    "Forward Open is only allowed at the top level of SendRRData",
                ));
            }
            let fo = ForwardOpen::parse(req.data, s == service::LARGE_FORWARD_OPEN)
                .map_err(unparseable)?;
            if fo.transport_class() != 3 {
                return Err(DenyReason::ForwardOpenTransportClass {
                    class: fo.transport_class(),
                });
            }
            if !fo.targets_message_router() {
                return Err(DenyReason::Misplaced {
                    class: target.class(),
                    service: svc,
                    detail: "with a connection path that does not end at the Message Router".into(),
                });
            }
            out.forward_open = Some(ConnectionKey {
                serial: fo.serial,
                vendor: fo.vendor,
                originator_serial: fo.originator_serial,
            });
            Ok(())
        }
        (Target::Class(class::CONNECTION_MANAGER), service::FORWARD_CLOSE_OR_RMW) => {
            if place != Place::Unconnected {
                return Err(misplaced(
                    "Forward Close is only allowed at the top level of SendRRData",
                ));
            }
            let fc = ForwardClose::parse(req.data).map_err(unparseable)?;
            out.forward_close = Some(ConnectionKey {
                serial: fc.serial,
                vendor: fc.vendor,
                originator_serial: fc.originator_serial,
            });
            Ok(())
        }
        _ => Err(DenyReason::CipService {
            class: target.class(),
            service: svc,
        }),
    }
}

/// Decides whether one complete frame from the client may be forwarded.
///
/// `frame` is the 24-byte header and its payload. `conns` holds the
/// connections opened so far.
pub fn check_frame(frame: &[u8], conns: &Connections) -> Result<Allowed, DenyReason> {
    use super::wire::ENCAP_HEADER_LEN;
    if frame.len() < ENCAP_HEADER_LEN {
        return Err(DenyReason::Unparseable {
            detail: "frame shorter than the encapsulation header".into(),
        });
    }
    let h = EncapHeader::parse(&frame[..ENCAP_HEADER_LEN]).map_err(unparseable)?;
    let payload = &frame[ENCAP_HEADER_LEN..];
    if payload.len() != h.length as usize {
        return Err(DenyReason::Unparseable {
            detail: "encapsulation length does not match the frame".into(),
        });
    }
    if payload.len() > MAX_REQUEST_PAYLOAD {
        return Err(DenyReason::Unparseable {
            detail: format!("request of {} bytes is too large", payload.len()),
        });
    }
    if h.status != 0 || h.options != 0 {
        return Err(DenyReason::Unparseable {
            detail: "non-zero status or options in a request header".into(),
        });
    }
    let mut out = Allowed::default();
    match h.command {
        command::REGISTER_SESSION => {
            // Protocol version 1, options 0.
            if payload != [1, 0, 0, 0] {
                return Err(DenyReason::Unparseable {
                    detail: "unexpected RegisterSession data".into(),
                });
            }
        }
        command::UNREGISTER_SESSION | command::LIST_IDENTITY | command::LIST_SERVICES => {
            if !payload.is_empty() {
                return Err(DenyReason::Unparseable {
                    detail: format!("command 0x{:04X} carries unexpected data", h.command),
                });
            }
        }
        command::SEND_RR_DATA => {
            let cpf = CpfPacket::parse(payload).map_err(unparseable)?;
            match cpf.items.as_slice() {
                [a, d]
                    if a.type_id == item::NULL_ADDRESS
                        && a.data.is_empty()
                        && d.type_id == item::UNCONNECTED_DATA =>
                {
                    check_request(d.data, Place::Unconnected, &mut out)?;
                }
                _ => {
                    return Err(DenyReason::Unparseable {
                        detail: "SendRRData must carry exactly a null address and unconnected data"
                            .into(),
                    });
                }
            }
        }
        command::SEND_UNIT_DATA => {
            let cpf = CpfPacket::parse(payload).map_err(unparseable)?;
            match cpf.items.as_slice() {
                [a, d]
                    if a.type_id == item::CONNECTED_ADDRESS
                        && a.data.len() == 4
                        && d.type_id == item::CONNECTED_DATA
                        && d.data.len() >= 2 =>
                {
                    let id = u32::from_le_bytes([a.data[0], a.data[1], a.data[2], a.data[3]]);
                    if !conns.contains(id) {
                        return Err(DenyReason::UnknownConnection { connection_id: id });
                    }
                    check_request(&d.data[2..], Place::Connected, &mut out)?;
                }
                _ => {
                    return Err(DenyReason::Unparseable {
                        detail:
                            "SendUnitData must carry exactly a connected address and connected data"
                                .into(),
                    });
                }
            }
        }
        other => return Err(DenyReason::EncapsulationCommand { command: other }),
    }
    Ok(out)
}

/// Sets the interface handle of an allowed SendRRData or SendUnitData
/// frame to 0 (CIP). Other frames are unchanged. Call only on frames that
/// [`check_frame`] allowed.
pub fn normalise(frame: &mut [u8]) {
    use super::wire::ENCAP_HEADER_LEN;
    if frame.len() < ENCAP_HEADER_LEN + 4 {
        return;
    }
    let cmd = u16::from_le_bytes([frame[0], frame[1]]);
    if cmd == command::SEND_RR_DATA || cmd == command::SEND_UNIT_DATA {
        frame[ENCAP_HEADER_LEN..ENCAP_HEADER_LEN + 4].fill(0);
    }
}

#[cfg(test)]
mod tests {
    use super::super::wire::build;
    use super::*;

    const MR: [u8; 4] = [0x20, 0x02, 0x24, 0x01];
    const ROUTE: [u8; 2] = [0x01, 0x00];

    fn read(name: &str) -> Vec<u8> {
        build::request(service::READ, &build::symbolic_path(name), &[1, 0])
    }

    fn rr(req: &[u8]) -> Vec<u8> {
        build::send_rr_data(0x10, [0; 8], req)
    }

    fn unit(conn: u32, req: &[u8]) -> Vec<u8> {
        build::send_unit_data(0x10, conn, 1, req)
    }

    /// Connections with one open connection whose O->T id is `id`.
    fn open(id: u32) -> Connections {
        let mut c = Connections::default();
        c.open.insert(
            ConnectionKey {
                serial: 1,
                vendor: 2,
                originator_serial: 3,
            },
            id,
        );
        c
    }

    fn deny(frame: &[u8], conns: &Connections) -> DenyReason {
        match check_frame(frame, conns) {
            Ok(a) => panic!("allowed: {a:?}"),
            Err(r) => r,
        }
    }

    #[test]
    fn session_commands_are_allowed_with_fixed_payloads() {
        let c = Connections::default();
        assert!(check_frame(&build::register_session(), &c).is_ok());
        assert!(check_frame(&build::unregister_session(5), &c).is_ok());
        assert!(check_frame(&build::frame(command::LIST_IDENTITY, 0, [0; 8], &[]), &c).is_ok());
        assert!(check_frame(&build::frame(command::LIST_SERVICES, 0, [0; 8], &[]), &c).is_ok());
        // RegisterSession with other data.
        let bad = build::frame(command::REGISTER_SESSION, 0, [0; 8], &[2, 0, 0, 0]);
        assert!(matches!(deny(&bad, &c), DenyReason::Unparseable { .. }));
        // ListIdentity with data.
        let bad = build::frame(command::LIST_IDENTITY, 0, [0; 8], &[0]);
        assert!(matches!(deny(&bad, &c), DenyReason::Unparseable { .. }));
    }

    #[test]
    fn other_encapsulation_commands_are_denied() {
        let c = Connections::default();
        // ListInterfaces 0x64, IndicateStatus 0x72, Cancel 0x73, NOP 0x00.
        for cmd in [0x0000u16, 0x0064, 0x0072, 0x0073, 0x0001] {
            let f = build::frame(cmd, 0, [0; 8], &[]);
            assert_eq!(
                deny(&f, &c),
                DenyReason::EncapsulationCommand { command: cmd }
            );
        }
    }

    #[test]
    fn reads_are_allowed_unconnected_and_connected() {
        let c = open(77);
        let a = check_frame(&rr(&read("FIC101.PV")), &c).unwrap();
        assert_eq!(a.requests, vec![(None, service::READ)]);
        let frag = build::request(0x52, &build::symbolic_path("Big"), &[1, 0, 0, 0, 0, 0]);
        assert!(check_frame(&unit(77, &frag), &c).is_ok());
        // Tag listing, controller and program scope.
        let list = build::request(0x55, &[0x20, 0x6B, 0x25, 0, 0, 0], &[2, 0, 1, 0, 2, 0]);
        assert!(check_frame(&unit(77, &list), &c).is_ok());
        let mut scoped = build::symbolic_path("Program:Main");
        scoped.extend_from_slice(&[0x20, 0x6B, 0x25, 0, 0, 0]);
        let list = build::request(0x55, &scoped, &[2, 0, 1, 0, 2, 0]);
        assert!(check_frame(&unit(77, &list), &c).is_ok());
        // Template attributes and template read.
        let attrs = build::request(
            0x03,
            &[0x20, 0x6C, 0x25, 0, 0x34, 0x12],
            &[4, 0, 4, 0, 5, 0, 2, 0, 1, 0],
        );
        assert!(check_frame(&unit(77, &attrs), &c).is_ok());
        let tmpl = build::request(
            0x4C,
            &[0x20, 0x6C, 0x25, 0, 0x34, 0x12],
            &[0, 0, 0, 0, 0x10, 0],
        );
        assert!(check_frame(&unit(77, &tmpl), &c).is_ok());
        // Identity.
        let id = build::request(0x01, &[0x20, 0x01, 0x24, 0x01], &[]);
        assert!(check_frame(&rr(&id), &c).is_ok());
        let id1 = build::request(0x0E, &[0x20, 0x01, 0x24, 0x01, 0x30, 0x07], &[]);
        assert!(check_frame(&rr(&id1), &c).is_ok());
    }

    #[test]
    fn writes_are_denied_everywhere() {
        let c = open(77);
        let value = [0xCA, 0x00, 1, 0, 0, 0, 0x80, 0x3F];
        let path = build::symbolic_path("FIC101.SP");
        let write = build::request(service::TAG_WRITE, &path, &value);
        let write_frag = build::request(service::TAG_WRITE_FRAG, &path, &value);
        // Read-Modify-Write Tag: same code as Forward Close, on a tag.
        let rmw = build::request(service::FORWARD_CLOSE_OR_RMW, &path, &[4, 0, 0, 0, 0, 0]);
        for w in [&write, &write_frag, &rmw] {
            let svc = w[0];
            let expect = DenyReason::CipService {
                class: None,
                service: svc,
            };
            // Plain, connected and unconnected.
            assert_eq!(deny(&rr(w), &c), expect);
            assert_eq!(deny(&unit(77, w), &c), expect);
            // Inside a Multiple Service Packet, after an allowed read.
            let msp = build::multiple_service(&[read("A"), (*w).clone()]);
            assert_eq!(deny(&unit(77, &msp), &c), expect);
            assert_eq!(deny(&rr(&msp), &c), expect);
            // Inside an Unconnected Send.
            let us = build::unconnected_send(w, &ROUTE);
            assert_eq!(deny(&rr(&us), &c), expect);
            // Inside a Multiple Service Packet inside an Unconnected Send.
            let both = build::unconnected_send(&msp, &ROUTE);
            assert_eq!(deny(&rr(&both), &c), expect);
        }
        // Writes addressed through the Symbol class by instance.
        let by_instance = build::request(service::TAG_WRITE, &[0x20, 0x6B, 0x25, 0, 5, 0], &value);
        assert_eq!(
            deny(&unit(77, &by_instance), &c),
            DenyReason::CipService {
                class: Some(0x6B),
                service: service::TAG_WRITE
            }
        );
    }

    #[test]
    fn other_services_on_allowed_classes_are_denied() {
        let c = open(77);
        let cases: [(&[u8], u8); 6] = [
            // Set Attribute Single on Identity.
            (&[0x20, 0x01, 0x24, 0x01, 0x30, 0x01], 0x10),
            // Reset on Identity.
            (&[0x20, 0x01, 0x24, 0x01], 0x05),
            // Get Attribute List on Symbol (only 0x55 is allowed there).
            (&[0x20, 0x6B, 0x25, 0, 0, 0], 0x03),
            // Read Tag on the Connection Manager.
            (&[0x20, 0x06, 0x24, 0x01], 0x4C),
            // Get Attributes All on the Message Router.
            (&[0x20, 0x02, 0x24, 0x01], 0x01),
            // Any service on the Program object (0x64).
            (&[0x20, 0x64, 0x24, 0x01], 0x4C),
        ];
        for (path, svc) in cases {
            let req = build::request(svc, path, &[]);
            assert!(
                matches!(deny(&unit(77, &req), &c), DenyReason::CipService { .. }),
                "service 0x{svc:02X} on {path:02X?}"
            );
        }
    }

    #[test]
    fn forward_open_only_for_class_3_to_the_message_router() {
        let c = Connections::default();
        let mut path = ROUTE.to_vec();
        path.extend_from_slice(&MR);
        for large in [false, true] {
            let ok = build::forward_open(large, 0xA3, 9, &path);
            let a = check_frame(&rr(&ok), &c).unwrap();
            assert_eq!(
                a.forward_open,
                Some(ConnectionKey {
                    serial: 9,
                    vendor: 0xF33D,
                    originator_serial: 0x4321
                })
            );
            // Class 1 (I/O) and class 0.
            for transport in [0x01u8, 0x81, 0x00] {
                let io = build::forward_open(large, transport, 9, &path);
                assert_eq!(
                    deny(&rr(&io), &c),
                    DenyReason::ForwardOpenTransportClass {
                        class: transport & 0x0F
                    }
                );
            }
            // Class 3 to an assembly connection point instead of the router.
            let asm = build::forward_open(
                large,
                0xA3,
                9,
                &[0x01, 0x00, 0x20, 0x04, 0x24, 0x01, 0x2C, 0x64],
            );
            assert!(matches!(deny(&rr(&asm), &c), DenyReason::Misplaced { .. }));
            // Forward Open over a connection, inside an Unconnected Send or
            // inside a Multiple Service Packet.
            let c2 = open(77);
            assert!(matches!(
                deny(&unit(77, &ok), &c2),
                DenyReason::Misplaced { .. }
            ));
            let us = build::unconnected_send(&ok, &ROUTE);
            assert!(matches!(deny(&rr(&us), &c), DenyReason::Misplaced { .. }));
            let msp = build::multiple_service(std::slice::from_ref(&ok));
            assert!(matches!(deny(&rr(&msp), &c), DenyReason::Misplaced { .. }));
        }
    }

    #[test]
    fn nesting_is_limited() {
        let c = open(77);
        let msp = build::multiple_service(&[read("A")]);
        let nested = build::multiple_service(std::slice::from_ref(&msp));
        assert!(matches!(
            deny(&unit(77, &nested), &c),
            DenyReason::Misplaced { .. }
        ));
        let us = build::unconnected_send(&read("A"), &ROUTE);
        let us2 = build::unconnected_send(&us, &ROUTE);
        assert!(matches!(deny(&rr(&us2), &c), DenyReason::Misplaced { .. }));
        // Unconnected Send on a connection.
        assert!(matches!(
            deny(&unit(77, &us), &c),
            DenyReason::Misplaced { .. }
        ));
        // Allowed: MSP inside Unconnected Send.
        let ok = build::unconnected_send(&msp, &ROUTE);
        let a = check_frame(&rr(&ok), &c).unwrap();
        assert_eq!(
            a.requests,
            vec![
                (Some(class::CONNECTION_MANAGER), 0x52),
                (Some(class::MESSAGE_ROUTER), 0x0A),
                (None, 0x4C)
            ]
        );
    }

    #[test]
    fn connected_data_needs_a_known_connection() {
        let c = open(77);
        assert_eq!(
            deny(&unit(78, &read("A")), &c),
            DenyReason::UnknownConnection { connection_id: 78 }
        );
        assert_eq!(
            deny(&unit(77, &read("A")), &Connections::default()),
            DenyReason::UnknownConnection { connection_id: 77 }
        );
    }

    #[test]
    fn reply_tracking_opens_and_closes_connections() {
        let mut c = Connections::default();
        // Forward Open reply: O->T 0xAABBCCDD, T->O 1, serial 9, vendor
        // 0xF33D, originator 0x4321, then RPIs and sizes.
        let mut data = Vec::new();
        data.extend_from_slice(&0xAABB_CCDDu32.to_le_bytes());
        data.extend_from_slice(&1u32.to_le_bytes());
        data.extend_from_slice(&9u16.to_le_bytes());
        data.extend_from_slice(&0xF33Du16.to_le_bytes());
        data.extend_from_slice(&0x4321u32.to_le_bytes());
        data.extend_from_slice(&[0; 10]);
        let mut reply = vec![0xDB, 0, 0, 0];
        reply.extend_from_slice(&data);
        let frame = build::send_rr_data(1, [0; 8], &reply);
        c.observe_reply(&frame).unwrap();
        assert!(c.contains(0xAABB_CCDD));
        // A failed Forward Open opens nothing.
        let mut failed = vec![0xD4, 0, 0x01, 1, 0x00, 0x01];
        failed.extend_from_slice(&data);
        let mut c2 = Connections::default();
        c2.observe_reply(&build::send_rr_data(1, [0; 8], &failed))
            .unwrap();
        assert!(c2.is_empty());
        // Forward Close reply.
        let mut close = vec![0xCE, 0, 0, 0];
        close.extend_from_slice(&9u16.to_le_bytes());
        close.extend_from_slice(&0xF33Du16.to_le_bytes());
        close.extend_from_slice(&0x4321u32.to_le_bytes());
        close.extend_from_slice(&[0, 0]);
        c.observe_reply(&build::send_rr_data(1, [0; 8], &close))
            .unwrap();
        assert!(!c.contains(0xAABB_CCDD));
    }

    #[test]
    fn interface_handle_is_ignored_and_normalised() {
        // libplctag 2.6.3 sends Forward Close with a stale interface handle.
        let c = Connections::default();
        let close = build::request(
            0x4E,
            &[0x20, 0x06, 0x24, 0x01],
            &[
                0x0A, 0x05, 1, 0, 2, 0, 3, 0, 0, 0, 3, 0, 1, 0, 0x20, 0x02, 0x24, 0x01,
            ],
        );
        let mut f = rr(&close);
        f[24..28].copy_from_slice(&0x00A1_0002u32.to_le_bytes());
        assert!(check_frame(&f, &c).is_ok());
        normalise(&mut f);
        assert_eq!(&f[24..28], &[0, 0, 0, 0]);
        // Other commands are left alone.
        let mut reg = build::register_session();
        normalise(&mut reg);
        assert_eq!(reg, build::register_session());
    }

    #[test]
    fn malformed_frames_are_denied() {
        let c = open(77);
        let good = rr(&read("A"));
        // Truncated.
        assert!(matches!(
            deny(&good[..good.len() - 1], &c),
            DenyReason::Unparseable { .. }
        ));
        // Length field too large.
        let mut long = good.clone();
        long[2] = long[2].wrapping_add(1);
        assert!(matches!(deny(&long, &c), DenyReason::Unparseable { .. }));
        // Non-zero status in the header.
        let mut status = good.clone();
        status[8] = 1;
        assert!(matches!(deny(&status, &c), DenyReason::Unparseable { .. }));
        // A reply service code sent as a request.
        let reply_code = build::request(0xCC, &build::symbolic_path("A"), &[]);
        assert!(matches!(
            deny(&rr(&reply_code), &c),
            DenyReason::Unparseable { .. }
        ));
        // Extra CPF item (socket address info, used by I/O connections).
        let mut extra = good[24..].to_vec();
        extra[6] = 3;
        extra.extend_from_slice(&0x8000u16.to_le_bytes());
        extra.extend_from_slice(&0u16.to_le_bytes());
        let f = build::frame(command::SEND_RR_DATA, 0x10, [0; 8], &extra);
        assert!(matches!(deny(&f, &c), DenyReason::Unparseable { .. }));
        // Oversized payload.
        let big = build::request(
            0x4C,
            &build::symbolic_path("A"),
            &vec![0; MAX_REQUEST_PAYLOAD],
        );
        assert!(matches!(
            deny(&rr(&big), &c),
            DenyReason::Unparseable { .. }
        ));
    }
}
