//! EtherNet/IP encapsulation, common packet format (CPF) and CIP request
//! layouts, as far as the allowlist proxy needs them.
//!
//! Every parser here is total: it either returns a fully parsed value that
//! accounts for every byte it was given, or an error. The proxy treats any
//! error as a denial (fail-closed, `SPEC.md` §6.3).
//!
//! Sources: ODVA CIP Networks Library Vol. 1 (CIP) and Vol. 2 (EtherNet/IP
//! adaptation), Rockwell 1756-PM020 (Logix 5000 Data Access), and the bytes
//! libplctag 2.6.3 sends (`docs/VERIFY.md` CIP-01 to CIP-15). All values are
//! little-endian.

use std::fmt;

/// Length of the encapsulation header in bytes (CIP-02).
pub const ENCAP_HEADER_LEN: usize = 24;

/// Largest request payload (after the header) the proxy accepts. A Large
/// Forward Open connection carries at most about 4000 bytes; anything
/// bigger from libplctag would be a fault.
pub const MAX_REQUEST_PAYLOAD: usize = 8192;

/// Encapsulation commands (CIP-01).
pub mod command {
    /// ListServices.
    pub const LIST_SERVICES: u16 = 0x0004;
    /// ListIdentity.
    pub const LIST_IDENTITY: u16 = 0x0063;
    /// RegisterSession.
    pub const REGISTER_SESSION: u16 = 0x0065;
    /// UnRegisterSession.
    pub const UNREGISTER_SESSION: u16 = 0x0066;
    /// SendRRData (unconnected, request/reply).
    pub const SEND_RR_DATA: u16 = 0x006F;
    /// SendUnitData (connected).
    pub const SEND_UNIT_DATA: u16 = 0x0070;
}

/// CPF item type ids (CIP-03).
pub mod item {
    /// Null address item.
    pub const NULL_ADDRESS: u16 = 0x0000;
    /// Connected address item (4-byte connection id).
    pub const CONNECTED_ADDRESS: u16 = 0x00A1;
    /// Connected data item (2-byte sequence count, then the CIP message).
    pub const CONNECTED_DATA: u16 = 0x00B1;
    /// Unconnected data item (the CIP message).
    pub const UNCONNECTED_DATA: u16 = 0x00B2;
}

/// CIP service codes. They mean different things on different classes, so
/// they are only ever matched together with the target (CIP-05 to CIP-12).
pub mod service {
    /// Identity: Get Attributes All.
    pub const GET_ATTRIBUTES_ALL: u8 = 0x01;
    /// Template: Get Attribute List.
    pub const GET_ATTRIBUTE_LIST: u8 = 0x03;
    /// Message Router: Multiple Service Packet.
    pub const MULTIPLE_SERVICE_PACKET: u8 = 0x0A;
    /// Identity: Get Attribute Single.
    pub const GET_ATTRIBUTE_SINGLE: u8 = 0x0E;
    /// Tag or Template: Read Tag / Read Template.
    pub const READ: u8 = 0x4C;
    /// Tag: Write Tag. Never allowed; named for the tests.
    #[cfg(test)]
    pub const TAG_WRITE: u8 = 0x4D;
    /// Connection Manager: Forward Close. On a tag: Read-Modify-Write.
    pub const FORWARD_CLOSE_OR_RMW: u8 = 0x4E;
    /// Connection Manager: Unconnected Send. On a tag: Read Tag Fragmented.
    pub const UNCONNECTED_SEND_OR_READ_FRAG: u8 = 0x52;
    /// Tag: Write Tag Fragmented. Never allowed; named for the tests.
    #[cfg(test)]
    pub const TAG_WRITE_FRAG: u8 = 0x53;
    /// Connection Manager: Forward Open.
    pub const FORWARD_OPEN: u8 = 0x54;
    /// Connection Manager: Large Forward Open.
    pub const LARGE_FORWARD_OPEN: u8 = 0x5B;
    /// Symbol: Get Instance Attribute List (tag listing).
    pub const GET_INSTANCE_ATTRIBUTE_LIST: u8 = 0x55;
    /// Bit set in every reply service code (CIP-05).
    pub const REPLY: u8 = 0x80;
}

/// CIP object classes used by the allowlist.
pub mod class {
    /// Identity object.
    pub const IDENTITY: u16 = 0x01;
    /// Message Router.
    pub const MESSAGE_ROUTER: u16 = 0x02;
    /// Connection Manager.
    pub const CONNECTION_MANAGER: u16 = 0x06;
    /// Logix Symbol object.
    pub const SYMBOL: u16 = 0x6B;
    /// Logix Template object.
    pub const TEMPLATE: u16 = 0x6C;
}

/// A parse failure. The text says where, for the alarm and the audit log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WireError(pub String);

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

fn err<T>(what: impl Into<String>) -> Result<T, WireError> {
    Err(WireError(what.into()))
}

/// A bounds-checked little-endian reader.
#[derive(Debug, Clone)]
pub struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    /// Reads from the start of `buf`.
    pub fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    /// Bytes not read yet.
    pub fn remaining(&self) -> usize {
        self.buf.len() - self.pos
    }

    /// Takes the next `n` bytes.
    pub fn take(&mut self, n: usize, what: &str) -> Result<&'a [u8], WireError> {
        if self.remaining() < n {
            return err(format!(
                "{what}: needs {n} bytes, {} left",
                self.remaining()
            ));
        }
        let out = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(out)
    }

    /// Takes everything that is left.
    pub fn rest(&mut self) -> &'a [u8] {
        let out = &self.buf[self.pos..];
        self.pos = self.buf.len();
        out
    }

    /// One byte.
    pub fn u8(&mut self, what: &str) -> Result<u8, WireError> {
        Ok(self.take(1, what)?[0])
    }

    /// A little-endian u16.
    pub fn u16(&mut self, what: &str) -> Result<u16, WireError> {
        let b = self.take(2, what)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    /// A little-endian u32.
    pub fn u32(&mut self, what: &str) -> Result<u32, WireError> {
        let b = self.take(4, what)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// Fails unless every byte has been read.
    pub fn finish(&self, what: &str) -> Result<(), WireError> {
        if self.remaining() == 0 {
            Ok(())
        } else {
            err(format!(
                "{what}: {} unexpected trailing bytes",
                self.remaining()
            ))
        }
    }
}

/// The 24-byte encapsulation header (CIP-02).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncapHeader {
    /// Command code.
    pub command: u16,
    /// Length of the data after the header.
    pub length: u16,
    /// Session handle.
    pub session: u32,
    /// Status (0 in requests).
    pub status: u32,
    /// Sender context, echoed by the target.
    pub context: [u8; 8],
    /// Options (0).
    pub options: u32,
}

impl EncapHeader {
    /// Parses a header from exactly 24 bytes.
    pub fn parse(b: &[u8]) -> Result<Self, WireError> {
        if b.len() != ENCAP_HEADER_LEN {
            return err("encapsulation header must be 24 bytes");
        }
        let mut r = Reader::new(b);
        let command = r.u16("command")?;
        let length = r.u16("length")?;
        let session = r.u32("session")?;
        let status = r.u32("status")?;
        let mut context = [0u8; 8];
        context.copy_from_slice(r.take(8, "sender context")?);
        let options = r.u32("options")?;
        Ok(Self {
            command,
            length,
            session,
            status,
            context,
            options,
        })
    }

    /// Serialises the header.
    pub fn to_bytes(self) -> [u8; ENCAP_HEADER_LEN] {
        let mut out = [0u8; ENCAP_HEADER_LEN];
        out[0..2].copy_from_slice(&self.command.to_le_bytes());
        out[2..4].copy_from_slice(&self.length.to_le_bytes());
        out[4..8].copy_from_slice(&self.session.to_le_bytes());
        out[8..12].copy_from_slice(&self.status.to_le_bytes());
        out[12..20].copy_from_slice(&self.context);
        out[20..24].copy_from_slice(&self.options.to_le_bytes());
        out
    }
}

/// One CPF item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CpfItem<'a> {
    /// Item type id.
    pub type_id: u16,
    /// Item data.
    pub data: &'a [u8],
}

/// The data of SendRRData and SendUnitData: interface handle, timeout and
/// the CPF items.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CpfPacket<'a> {
    /// Interface handle (0 for CIP).
    pub interface: u32,
    /// Timeout in seconds (unconnected) or 0 (connected).
    pub timeout: u16,
    /// The items, in order.
    pub items: Vec<CpfItem<'a>>,
}

impl<'a> CpfPacket<'a> {
    /// Parses the whole payload of SendRRData or SendUnitData.
    pub fn parse(b: &'a [u8]) -> Result<Self, WireError> {
        let mut r = Reader::new(b);
        let interface = r.u32("interface handle")?;
        let timeout = r.u16("timeout")?;
        let count = r.u16("item count")?;
        if count > 4 {
            return err(format!("{count} CPF items (at most 4 expected)"));
        }
        let mut items = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let type_id = r.u16("item type")?;
            let len = r.u16("item length")?;
            let data = r.take(len as usize, "item data")?;
            items.push(CpfItem { type_id, data });
        }
        r.finish("CPF packet")?;
        Ok(Self {
            interface,
            timeout,
            items,
        })
    }
}

/// A logical or symbolic segment of a CIP request path (CIP-13, CIP-13a).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Segment<'a> {
    /// ANSI extended symbolic segment (0x91): a tag or program name.
    Symbol(&'a [u8]),
    /// Logical class (0x20 / 0x21).
    Class(u16),
    /// Logical instance (0x24 / 0x25 / 0x26).
    Instance(u32),
    /// Logical member, which Logix uses for array elements (0x28 / 0x29 /
    /// 0x2A).
    Member(u32),
    /// Logical attribute (0x30 / 0x31).
    Attribute(u16),
}

/// Parses a request path made of logical and symbolic segments. Port,
/// network, data and key segments are not expected in a request path and
/// are rejected.
pub fn parse_path(b: &[u8]) -> Result<Vec<Segment<'_>>, WireError> {
    let mut r = Reader::new(b);
    let mut out = Vec::new();
    while r.remaining() > 0 {
        let kind = r.u8("segment type")?;
        let seg = match kind {
            0x91 => {
                let len = r.u8("symbol length")? as usize;
                if len == 0 {
                    return err("empty symbolic segment");
                }
                let name = r.take(len, "symbol")?;
                if len % 2 == 1 {
                    let pad = r.u8("symbol pad")?;
                    if pad != 0 {
                        return err("symbolic segment pad byte is not 0");
                    }
                }
                Segment::Symbol(name)
            }
            0x20 => Segment::Class(r.u8("class")? as u16),
            0x21 => {
                r.u8("class pad")?;
                Segment::Class(r.u16("class")?)
            }
            0x24 => Segment::Instance(r.u8("instance")? as u32),
            0x25 => {
                r.u8("instance pad")?;
                Segment::Instance(r.u16("instance")? as u32)
            }
            0x26 => {
                r.u8("instance pad")?;
                Segment::Instance(r.u32("instance")?)
            }
            0x28 => Segment::Member(r.u8("member")? as u32),
            0x29 => {
                r.u8("member pad")?;
                Segment::Member(r.u16("member")? as u32)
            }
            0x2A => {
                r.u8("member pad")?;
                Segment::Member(r.u32("member")?)
            }
            0x30 => Segment::Attribute(r.u8("attribute")? as u16),
            0x31 => {
                r.u8("attribute pad")?;
                Segment::Attribute(r.u16("attribute")?)
            }
            other => {
                return err(format!(
                    "segment type 0x{other:02X} not allowed in a request path"
                ));
            }
        };
        out.push(seg);
    }
    Ok(out)
}

/// What a request path addresses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// A tag by name (symbolic segments, optionally with elements).
    Tag,
    /// An object class (for example the Connection Manager), optionally
    /// scoped by a program name in front.
    Class(u16),
}

impl Target {
    /// The class, or `None` for a symbolic tag path.
    pub fn class(self) -> Option<u16> {
        match self {
            Target::Tag => None,
            Target::Class(c) => Some(c),
        }
    }
}

/// Decides what a path addresses, and rejects shapes that are not used by
/// a reading client.
///
/// Allowed shapes:
/// - one or more symbols, each optionally followed by member (element)
///   segments: a tag, for example `Program:Main.FIC101.PV` or `Arr[3]`;
/// - optional symbols (a program scope), then exactly one class, then
///   optionally one instance, then optionally attributes or members.
pub fn classify(path: &[Segment<'_>]) -> Result<Target, WireError> {
    let class_at = path.iter().position(|s| matches!(s, Segment::Class(_)));
    match class_at {
        None => {
            match path.first() {
                Some(Segment::Symbol(_)) => {}
                _ => return err("path neither starts with a symbol nor names a class"),
            }
            for s in path {
                match s {
                    Segment::Symbol(_) | Segment::Member(_) => {}
                    _ => return err("tag path contains a non-symbolic segment"),
                }
            }
            Ok(Target::Tag)
        }
        Some(i) => {
            if !path[..i].iter().all(|s| matches!(s, Segment::Symbol(_))) {
                return err("only symbols may come before a class segment");
            }
            let Segment::Class(c) = path[i] else {
                return err("internal: class position");
            };
            let mut seen_instance = false;
            for s in &path[i + 1..] {
                match s {
                    Segment::Instance(_) if !seen_instance => seen_instance = true,
                    Segment::Attribute(_) | Segment::Member(_) if seen_instance => {}
                    _ => return err("unexpected segment after the class segment"),
                }
            }
            Ok(Target::Class(c))
        }
    }
}

/// A CIP request: service, path and data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Request<'a> {
    /// Service code (bit 7 clear in a request).
    pub service: u8,
    /// The raw request path.
    pub path: &'a [u8],
    /// The service data after the path.
    pub data: &'a [u8],
}

impl<'a> Request<'a> {
    /// Parses a message router request.
    pub fn parse(b: &'a [u8]) -> Result<Self, WireError> {
        let mut r = Reader::new(b);
        let service = r.u8("service")?;
        let words = r.u8("path size")? as usize;
        let path = r.take(words * 2, "request path")?;
        let data = r.rest();
        Ok(Self {
            service,
            path,
            data,
        })
    }

    /// The path's segments and target.
    pub fn target(&self) -> Result<Target, WireError> {
        classify(&parse_path(self.path)?)
    }
}

/// Splits the data of a Multiple Service Packet into its embedded requests.
///
/// Layout: request count (u16), one u16 offset per request measured from
/// the start of the count, then the requests back to back. Offsets must be
/// in increasing order, inside the data and leave no unclaimed bytes.
pub fn split_multiple_service(data: &[u8]) -> Result<Vec<&[u8]>, WireError> {
    let mut r = Reader::new(data);
    let count = r.u16("request count")? as usize;
    if count == 0 {
        return err("Multiple Service Packet with no requests");
    }
    let mut offsets = Vec::with_capacity(count);
    for _ in 0..count {
        offsets.push(r.u16("request offset")? as usize);
    }
    let first = 2 + 2 * count;
    if offsets[0] != first {
        return err("first embedded request does not follow the offset table");
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let start = offsets[i];
        let end = if i + 1 < count {
            offsets[i + 1]
        } else {
            data.len()
        };
        if end <= start || end > data.len() {
            return err("embedded request offsets out of order or out of range");
        }
        out.push(&data[start..end]);
    }
    Ok(out)
}

/// The parts of an Unconnected Send (Connection Manager service 0x52) the
/// proxy checks: the embedded request and the route path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnconnectedSend<'a> {
    /// The embedded message router request.
    pub request: &'a [u8],
    /// The route path (port segments), not inspected beyond its length.
    pub route: &'a [u8],
}

impl<'a> UnconnectedSend<'a> {
    /// Parses the service data of an Unconnected Send.
    pub fn parse(data: &'a [u8]) -> Result<Self, WireError> {
        let mut r = Reader::new(data);
        r.u8("priority/time tick")?;
        r.u8("timeout ticks")?;
        let size = r.u16("embedded message size")? as usize;
        let request = r.take(size, "embedded message")?;
        if size % 2 == 1 {
            r.u8("embedded message pad")?;
        }
        let words = r.u8("route path size")? as usize;
        r.u8("reserved")?;
        let route = r.take(words * 2, "route path")?;
        r.finish("Unconnected Send")?;
        Ok(Self { request, route })
    }
}

/// The parts of a Forward Open or Large Forward Open the proxy checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForwardOpen<'a> {
    /// Connection serial number.
    pub serial: u16,
    /// Originator vendor id.
    pub vendor: u16,
    /// Originator serial number.
    pub originator_serial: u32,
    /// Transport class and trigger byte; the low nibble is the transport
    /// class (CIP-08).
    pub transport: u8,
    /// The connection path: route, then the target object.
    pub path: &'a [u8],
}

impl<'a> ForwardOpen<'a> {
    /// Parses the service data. `large` selects the 32-bit connection
    /// parameters of Large Forward Open (0x5B).
    pub fn parse(data: &'a [u8], large: bool) -> Result<Self, WireError> {
        let mut r = Reader::new(data);
        r.u8("priority/time tick")?;
        r.u8("timeout ticks")?;
        r.u32("O->T connection id")?;
        r.u32("T->O connection id")?;
        let serial = r.u16("connection serial")?;
        let vendor = r.u16("vendor id")?;
        let originator_serial = r.u32("originator serial")?;
        r.u8("timeout multiplier")?;
        r.take(3, "reserved")?;
        r.u32("O->T RPI")?;
        if large {
            r.u32("O->T parameters")?;
        } else {
            r.u16("O->T parameters")?;
        }
        r.u32("T->O RPI")?;
        if large {
            r.u32("T->O parameters")?;
        } else {
            r.u16("T->O parameters")?;
        }
        let transport = r.u8("transport class/trigger")?;
        let words = r.u8("connection path size")? as usize;
        let path = r.take(words * 2, "connection path")?;
        r.finish("Forward Open")?;
        Ok(Self {
            serial,
            vendor,
            originator_serial,
            transport,
            path,
        })
    }

    /// The transport class (low nibble of the transport byte).
    pub fn transport_class(&self) -> u8 {
        self.transport & 0x0F
    }

    /// `true` if the connection path ends at the Message Router, instance 1
    /// (`20 02 24 01`), which is where explicit messaging connections go.
    pub fn targets_message_router(&self) -> bool {
        self.path.ends_with(&[0x20, 0x02, 0x24, 0x01])
    }
}

/// The identifying fields of a Forward Close request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ForwardClose {
    /// Connection serial number.
    pub serial: u16,
    /// Originator vendor id.
    pub vendor: u16,
    /// Originator serial number.
    pub originator_serial: u32,
}

impl ForwardClose {
    /// Parses the service data of a Forward Close.
    pub fn parse(data: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader::new(data);
        r.u8("priority/time tick")?;
        r.u8("timeout ticks")?;
        let serial = r.u16("connection serial")?;
        let vendor = r.u16("vendor id")?;
        let originator_serial = r.u32("originator serial")?;
        let words = r.u8("connection path size")? as usize;
        r.u8("reserved")?;
        r.take(words * 2, "connection path")?;
        r.finish("Forward Close")?;
        Ok(Self {
            serial,
            vendor,
            originator_serial,
        })
    }
}

/// A CIP reply: service (with bit 7 set), general status and data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reply<'a> {
    /// Reply service code.
    pub service: u8,
    /// General status (0 = success).
    pub status: u8,
    /// Reply data after the extended status.
    pub data: &'a [u8],
}

impl<'a> Reply<'a> {
    /// Parses a message router reply.
    pub fn parse(b: &'a [u8]) -> Result<Self, WireError> {
        let mut r = Reader::new(b);
        let service = r.u8("reply service")?;
        r.u8("reserved")?;
        let status = r.u8("general status")?;
        let ext = r.u8("extended status size")? as usize;
        r.take(ext * 2, "extended status")?;
        let data = r.rest();
        Ok(Self {
            service,
            status,
            data,
        })
    }
}

/// Builds frames. Used by the identity reader and by tests; libplctag
/// builds its own.
pub mod build {
    use super::{EncapHeader, command, item};

    /// An encapsulation frame with the given command, session and payload.
    pub fn frame(command: u16, session: u32, context: [u8; 8], payload: &[u8]) -> Vec<u8> {
        let header = EncapHeader {
            command,
            length: payload.len() as u16,
            session,
            status: 0,
            context,
            options: 0,
        };
        let mut out = Vec::with_capacity(super::ENCAP_HEADER_LEN + payload.len());
        out.extend_from_slice(&header.to_bytes());
        out.extend_from_slice(payload);
        out
    }

    /// RegisterSession (protocol version 1, no options).
    pub fn register_session() -> Vec<u8> {
        frame(command::REGISTER_SESSION, 0, [0; 8], &[1, 0, 0, 0])
    }

    /// UnRegisterSession.
    pub fn unregister_session(session: u32) -> Vec<u8> {
        frame(command::UNREGISTER_SESSION, session, [0; 8], &[])
    }

    /// SendRRData carrying an unconnected CIP request.
    pub fn send_rr_data(session: u32, context: [u8; 8], request: &[u8]) -> Vec<u8> {
        let mut p = Vec::with_capacity(16 + request.len());
        p.extend_from_slice(&0u32.to_le_bytes());
        p.extend_from_slice(&5u16.to_le_bytes());
        p.extend_from_slice(&2u16.to_le_bytes());
        p.extend_from_slice(&item::NULL_ADDRESS.to_le_bytes());
        p.extend_from_slice(&0u16.to_le_bytes());
        p.extend_from_slice(&item::UNCONNECTED_DATA.to_le_bytes());
        p.extend_from_slice(&(request.len() as u16).to_le_bytes());
        p.extend_from_slice(request);
        frame(command::SEND_RR_DATA, session, context, &p)
    }

    /// SendUnitData carrying a connected CIP request.
    #[cfg(test)]
    pub fn send_unit_data(session: u32, connection: u32, sequence: u16, request: &[u8]) -> Vec<u8> {
        let mut p = Vec::with_capacity(24 + request.len());
        p.extend_from_slice(&0u32.to_le_bytes());
        p.extend_from_slice(&0u16.to_le_bytes());
        p.extend_from_slice(&2u16.to_le_bytes());
        p.extend_from_slice(&item::CONNECTED_ADDRESS.to_le_bytes());
        p.extend_from_slice(&4u16.to_le_bytes());
        p.extend_from_slice(&connection.to_le_bytes());
        p.extend_from_slice(&item::CONNECTED_DATA.to_le_bytes());
        p.extend_from_slice(&((request.len() + 2) as u16).to_le_bytes());
        p.extend_from_slice(&sequence.to_le_bytes());
        p.extend_from_slice(request);
        frame(command::SEND_UNIT_DATA, session, [0; 8], &p)
    }

    /// A request with a path of raw segment bytes (padded by the caller).
    pub fn request(service: u8, path: &[u8], data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(2 + path.len() + data.len());
        out.push(service);
        out.push((path.len() / 2) as u8);
        out.extend_from_slice(path);
        out.extend_from_slice(data);
        out
    }

    /// Symbolic path for a dotted tag name such as `Program:Main.Tag`.
    #[cfg(test)]
    pub fn symbolic_path(name: &str) -> Vec<u8> {
        let mut out = Vec::new();
        for part in split_tag_name(name) {
            out.push(0x91);
            out.push(part.len() as u8);
            out.extend_from_slice(part.as_bytes());
            if part.len() % 2 == 1 {
                out.push(0);
            }
        }
        out
    }

    /// Splits a tag name at dots, keeping `Program:Name` together.
    #[cfg(test)]
    fn split_tag_name(name: &str) -> Vec<&str> {
        name.split('.').filter(|p| !p.is_empty()).collect()
    }

    /// Unconnected Send wrapping `request`, routed by `route` (port
    /// segments, even length).
    pub fn unconnected_send(request: &[u8], route: &[u8]) -> Vec<u8> {
        let mut data = Vec::with_capacity(8 + request.len() + route.len());
        data.push(0x0A);
        data.push(0x0E);
        data.extend_from_slice(&(request.len() as u16).to_le_bytes());
        data.extend_from_slice(request);
        if request.len() % 2 == 1 {
            data.push(0);
        }
        data.push((route.len() / 2) as u8);
        data.push(0);
        data.extend_from_slice(route);
        self::request(0x52, &[0x20, 0x06, 0x24, 0x01], &data)
    }

    /// Multiple Service Packet to the Message Router.
    #[cfg(test)]
    pub fn multiple_service(requests: &[Vec<u8>]) -> Vec<u8> {
        let n = requests.len();
        let mut data = Vec::new();
        data.extend_from_slice(&(n as u16).to_le_bytes());
        let mut offset = 2 + 2 * n;
        for r in requests {
            data.extend_from_slice(&(offset as u16).to_le_bytes());
            offset += r.len();
        }
        for r in requests {
            data.extend_from_slice(r);
        }
        request(0x0A, &[0x20, 0x02, 0x24, 0x01], &data)
    }

    /// Forward Open (or Large Forward Open) with the given transport byte
    /// and connection path.
    #[cfg(test)]
    pub fn forward_open(large: bool, transport: u8, serial: u16, path: &[u8]) -> Vec<u8> {
        let mut d = Vec::new();
        d.push(0x0A);
        d.push(0x0E);
        d.extend_from_slice(&0u32.to_le_bytes());
        d.extend_from_slice(&0x1234_5678u32.to_le_bytes());
        d.extend_from_slice(&serial.to_le_bytes());
        d.extend_from_slice(&0xF33Du16.to_le_bytes());
        d.extend_from_slice(&0x0000_4321u32.to_le_bytes());
        d.push(1);
        d.extend_from_slice(&[0, 0, 0]);
        d.extend_from_slice(&2_000_000u32.to_le_bytes());
        if large {
            d.extend_from_slice(&0x4200_0FA2u32.to_le_bytes());
        } else {
            d.extend_from_slice(&0x43F8u16.to_le_bytes());
        }
        d.extend_from_slice(&2_000_000u32.to_le_bytes());
        if large {
            d.extend_from_slice(&0x4200_0FA2u32.to_le_bytes());
        } else {
            d.extend_from_slice(&0x43F8u16.to_le_bytes());
        }
        d.push(transport);
        d.push((path.len() / 2) as u8);
        d.extend_from_slice(path);
        request(
            if large { 0x5B } else { 0x54 },
            &[0x20, 0x06, 0x24, 0x01],
            &d,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_round_trip() {
        let h = EncapHeader {
            command: command::SEND_RR_DATA,
            length: 30,
            session: 0x1122_3344,
            status: 0,
            context: [1, 2, 3, 4, 5, 6, 7, 8],
            options: 0,
        };
        assert_eq!(EncapHeader::parse(&h.to_bytes()).unwrap(), h);
        assert!(EncapHeader::parse(&[0; 23]).is_err());
    }

    #[test]
    fn symbolic_path_pads_odd_names() {
        let p = build::symbolic_path("Program:Main.PV");
        assert_eq!(p[0], 0x91);
        assert_eq!(p[1], 12);
        assert_eq!(&p[2..14], b"Program:Main");
        assert_eq!(p[14], 0x91);
        assert_eq!(p[15], 2);
        let segs = parse_path(&p).unwrap();
        assert_eq!(
            segs,
            vec![Segment::Symbol(b"Program:Main"), Segment::Symbol(b"PV")]
        );
        assert_eq!(classify(&segs).unwrap(), Target::Tag);
        let odd = build::symbolic_path("Tag");
        assert_eq!(odd, vec![0x91, 3, b'T', b'a', b'g', 0]);
    }

    #[test]
    fn classifies_logical_paths() {
        let p = parse_path(&[0x20, 0x6B, 0x25, 0x00, 0x34, 0x12]).unwrap();
        assert_eq!(p, vec![Segment::Class(0x6B), Segment::Instance(0x1234)]);
        assert_eq!(classify(&p).unwrap(), Target::Class(0x6B));
        // Program-scoped tag listing: symbol, then class and instance.
        let mut scoped = build::symbolic_path("Program:Main");
        scoped.extend_from_slice(&[0x20, 0x6B, 0x25, 0x00, 0x00, 0x00]);
        assert_eq!(
            classify(&parse_path(&scoped).unwrap()).unwrap(),
            Target::Class(0x6B)
        );
        // Identity attribute.
        let p = parse_path(&[0x20, 0x01, 0x24, 0x01, 0x30, 0x07]).unwrap();
        assert_eq!(classify(&p).unwrap(), Target::Class(0x01));
    }

    #[test]
    fn rejects_odd_paths() {
        // Port segment in a request path.
        assert!(parse_path(&[0x01, 0x00]).is_err());
        // Truncated 16-bit instance.
        assert!(parse_path(&[0x25, 0x00, 0x01]).is_err());
        // Symbol pad byte not zero.
        assert!(parse_path(&[0x91, 1, b'A', 7]).is_err());
        // Instance before class.
        let p = parse_path(&[0x24, 0x01, 0x20, 0x02]).unwrap();
        assert!(classify(&p).is_err());
        // Two classes.
        let p = parse_path(&[0x20, 0x02, 0x20, 0x06]).unwrap();
        assert!(classify(&p).is_err());
        // Empty path.
        assert!(classify(&[]).is_err());
    }

    #[test]
    fn multiple_service_round_trip() {
        let a = build::request(0x4C, &build::symbolic_path("A"), &[1, 0]);
        let b = build::request(0x4C, &build::symbolic_path("BB"), &[1, 0]);
        let msp = build::multiple_service(&[a.clone(), b.clone()]);
        let req = Request::parse(&msp).unwrap();
        assert_eq!(req.target().unwrap(), Target::Class(class::MESSAGE_ROUTER));
        let parts = split_multiple_service(req.data).unwrap();
        assert_eq!(parts, vec![a.as_slice(), b.as_slice()]);
        // An offset that points past the end.
        let mut bad = req.data.to_vec();
        bad[4] = 0xFF;
        assert!(split_multiple_service(&bad).is_err());
    }

    #[test]
    fn unconnected_send_round_trip() {
        let inner = build::request(0x4C, &build::symbolic_path("Tag"), &[1, 0]);
        let us = build::unconnected_send(&inner, &[0x01, 0x00]);
        let req = Request::parse(&us).unwrap();
        let parsed = UnconnectedSend::parse(req.data).unwrap();
        assert_eq!(parsed.request, inner.as_slice());
        assert_eq!(parsed.route, &[0x01, 0x00]);
    }

    #[test]
    fn forward_open_fields() {
        let path = [0x01, 0x00, 0x20, 0x02, 0x24, 0x01];
        for large in [false, true] {
            let fo = build::forward_open(large, 0xA3, 7, &path);
            let req = Request::parse(&fo).unwrap();
            let parsed = ForwardOpen::parse(req.data, large).unwrap();
            assert_eq!(parsed.transport_class(), 3);
            assert_eq!(parsed.serial, 7);
            assert!(parsed.targets_message_router());
            // Parsing with the wrong layout fails.
            assert!(ForwardOpen::parse(req.data, !large).is_err());
        }
    }

    #[test]
    fn cpf_rejects_trailing_bytes() {
        let f = build::send_rr_data(1, [0; 8], &[0x4C, 0]);
        let mut payload = f[ENCAP_HEADER_LEN..].to_vec();
        assert!(CpfPacket::parse(&payload).is_ok());
        payload.push(0);
        assert!(CpfPacket::parse(&payload).is_err());
    }
}
