//! Reads the controller's Identity object (class 0x01, instance 1, Get
//! Attributes All 0x01) through the allowlist proxy.
//!
//! libplctag has no call for this, so this module builds the few frames it
//! needs itself: RegisterSession, one SendRRData and UnRegisterSession. It
//! connects to the proxy like libplctag does, so the same policy checks
//! every byte. The request is routed to the CPU with an Unconnected Send
//! over the configured CIP path; ListIdentity is not used because over a
//! 1756-EN2T it would describe the Ethernet module, not the controller.
//!
//! Reply layout (ODVA Vol. 1, Identity object, Get Attributes All; VERIFY
//! CIP-20): vendor id (u16), device type (u16), product code (u16),
//! revision major (u8), minor (u8), status (u16), serial number (u32),
//! product name (SHORT_STRING: u8 length and characters).

use super::attrs::CipPath;
use super::wire::{
    CpfPacket, ENCAP_HEADER_LEN, EncapHeader, Reply, WireError, build, item, service,
};
use lt_core::config::ControllerIdentity;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

/// The fields of the Identity object this application shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    /// Vendor id (1 = Rockwell Automation).
    pub vendor: u16,
    /// Product code.
    pub product_code: u16,
    /// Firmware major revision.
    pub major: u8,
    /// Firmware minor revision.
    pub minor: u8,
    /// Serial number.
    pub serial: u32,
    /// Product name, for example `1756-L85E/B`.
    pub product_name: String,
}

impl Identity {
    /// As the identity shown in the UI. `name` is the user's name for the
    /// controller (the project name is not in the Identity object).
    pub fn to_controller(&self, name: &str) -> ControllerIdentity {
        ControllerIdentity {
            name: name.to_owned(),
            catalog: self.product_name.clone(),
            firmware: format!("{}.{:03}", self.major, self.minor),
        }
    }
}

/// Parses the data of a successful Get Attributes All reply.
pub fn parse(data: &[u8]) -> Result<Identity, WireError> {
    let mut r = super::wire::Reader::new(data);
    let vendor = r.u16("vendor id")?;
    r.u16("device type")?;
    let product_code = r.u16("product code")?;
    let major = r.u8("major revision")?;
    let minor = r.u8("minor revision")?;
    r.u16("status")?;
    let serial = r.u32("serial number")?;
    let len = r.u8("product name length")? as usize;
    let name = r.take(len, "product name")?;
    Ok(Identity {
        vendor,
        product_code,
        major,
        minor,
        serial,
        product_name: String::from_utf8_lossy(name).trim().to_owned(),
    })
}

fn read_frame(s: &mut TcpStream) -> Result<Vec<u8>, String> {
    let mut h = [0u8; ENCAP_HEADER_LEN];
    s.read_exact(&mut h).map_err(|e| e.to_string())?;
    let len = u16::from_le_bytes([h[2], h[3]]) as usize;
    let mut f = h.to_vec();
    f.resize(ENCAP_HEADER_LEN + len, 0);
    s.read_exact(&mut f[ENCAP_HEADER_LEN..])
        .map_err(|e| e.to_string())?;
    Ok(f)
}

/// The Get Attributes All request, routed over `path` when it is not empty.
pub fn request(path: &CipPath) -> Vec<u8> {
    let get = build::request(service::GET_ATTRIBUTES_ALL, &[0x20, 0x01, 0x24, 0x01], &[]);
    let route = path.port_segments();
    if route.is_empty() {
        get
    } else {
        build::unconnected_send(&get, &route)
    }
}

/// Reads the identity through the proxy at `127.0.0.1:port`.
pub fn read(port: u16, path: &CipPath, timeout: Duration) -> Result<Identity, String> {
    let mut s = TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), timeout)
        .map_err(|e| format!("cannot reach the proxy: {e}"))?;
    s.set_read_timeout(Some(timeout))
        .map_err(|e| e.to_string())?;
    s.set_nodelay(true).map_err(|e| e.to_string())?;
    s.write_all(&build::register_session())
        .map_err(|e| e.to_string())?;
    let reg = read_frame(&mut s)?;
    let h = EncapHeader::parse(&reg[..ENCAP_HEADER_LEN]).map_err(|e| e.0)?;
    if h.status != 0 {
        return Err(format!(
            "RegisterSession failed with status 0x{:X}",
            h.status
        ));
    }
    let session = h.session;
    let ctx = *b"LA-ident";
    s.write_all(&build::send_rr_data(session, ctx, &request(path)))
        .map_err(|e| e.to_string())?;
    let reply = read_frame(&mut s)?;
    let _ = s.write_all(&build::unregister_session(session));
    let rh = EncapHeader::parse(&reply[..ENCAP_HEADER_LEN]).map_err(|e| e.0)?;
    if rh.status != 0 {
        return Err(format!("SendRRData failed with status 0x{:X}", rh.status));
    }
    let cpf = CpfPacket::parse(&reply[ENCAP_HEADER_LEN..]).map_err(|e| e.0)?;
    let data = cpf
        .items
        .iter()
        .find(|i| i.type_id == item::UNCONNECTED_DATA)
        .ok_or("no unconnected data in the identity reply")?;
    let r = Reply::parse(data.data).map_err(|e| e.0)?;
    if r.service != service::GET_ATTRIBUTES_ALL | service::REPLY {
        return Err(format!("unexpected reply service 0x{:02X}", r.service));
    }
    if r.status != 0 {
        return Err(format!(
            "Identity read failed with CIP status 0x{:02X}",
            r.status
        ));
    }
    parse(r.data).map_err(|e| e.0)
}

#[cfg(test)]
mod tests {
    use super::super::policy::{Connections, check_frame};
    use super::*;

    pub(crate) fn sample_reply() -> Vec<u8> {
        let mut d = Vec::new();
        d.extend_from_slice(&1u16.to_le_bytes());
        d.extend_from_slice(&0x0Eu16.to_le_bytes());
        d.extend_from_slice(&166u16.to_le_bytes());
        d.push(37);
        d.push(11);
        d.extend_from_slice(&0x3160u16.to_le_bytes());
        d.extend_from_slice(&0x00C0_FFEEu32.to_le_bytes());
        let name = b"1756-L85EP/B";
        d.push(name.len() as u8);
        d.extend_from_slice(name);
        d
    }

    #[test]
    fn parses_identity_and_formats_firmware() {
        let id = parse(&sample_reply()).unwrap();
        assert_eq!(id.product_name, "1756-L85EP/B");
        assert_eq!(id.vendor, 1);
        let c = id.to_controller("Plant A");
        assert_eq!(c.firmware, "37.011");
        assert_eq!(c.catalog, "1756-L85EP/B");
        assert!(parse(&sample_reply()[..10]).is_err());
    }

    #[test]
    fn identity_request_passes_the_allowlist() {
        let c = Connections::default();
        for path in ["1,0", ""] {
            let req = request(&CipPath::parse(path).unwrap());
            let frame = build::send_rr_data(1, [0; 8], &req);
            let a = check_frame(&frame, &c).unwrap();
            assert!(a.requests.contains(&(Some(0x01), 0x01)));
        }
    }
}
