//! libplctag attribute strings, built only from validated parts.
//!
//! The attribute string is libplctag's whole configuration interface, so it
//! is built here and nowhere else, from typed values:
//!
//! - `protocol=ab-eip` and `plc=ControlLogix` or `plc=CompactLogix` only
//!   (`CLAUDE.md` §1.1);
//! - `gateway` is always the loopback proxy;
//! - the tag name and CIP path are validated so that they cannot carry
//!   another attribute (`&`, `=`) into the string;
//! - no other keys. In particular no write-related key can be produced.

use std::fmt;

/// Controller family, as libplctag names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum PlcFamily {
    /// ControlLogix (1756) controllers.
    ControlLogix,
    /// CompactLogix (5370 / 5380 / 5480) controllers.
    CompactLogix,
}

impl PlcFamily {
    fn attr(self) -> &'static str {
        match self {
            PlcFamily::ControlLogix => "ControlLogix",
            PlcFamily::CompactLogix => "CompactLogix",
        }
    }
}

impl fmt::Display for PlcFamily {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.attr())
    }
}

/// An invalid tag name, path or address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttrError(pub String);

impl fmt::Display for AttrError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A CIP route from the Ethernet port to the CPU, for example `1,0`
/// (backplane port 1, slot 0). Parts are numbers 0 to 255 or IPv4
/// addresses (to route through another Ethernet module).
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct CipPath(String);

impl CipPath {
    /// Validates a path such as `1,0` or `1,2,2,192.168.1.10,1,0`. An
    /// empty path is allowed (CompactLogix built-in port).
    pub fn parse(s: &str) -> Result<Self, AttrError> {
        let s = s.trim();
        if s.is_empty() {
            return Ok(Self(String::new()));
        }
        let parts: Vec<&str> = s.split(',').map(str::trim).collect();
        if parts.len() > 16 {
            return Err(AttrError("CIP path has more than 16 parts".into()));
        }
        for p in &parts {
            let ok = p.parse::<u8>().is_ok() || p.parse::<std::net::Ipv4Addr>().is_ok();
            if !ok {
                return Err(AttrError(format!(
                    "CIP path part '{p}' is neither a number 0-255 nor an IPv4 address"
                )));
            }
        }
        Ok(Self(parts.join(",")))
    }

    /// The path as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The route as CIP port segments, for messages this crate builds
    /// itself (the identity read). Numbers alternate port, link; an IPv4
    /// link uses the extended link address form.
    pub fn port_segments(&self) -> Vec<u8> {
        let parts: Vec<&str> = if self.0.is_empty() {
            Vec::new()
        } else {
            self.0.split(',').collect()
        };
        let mut out = Vec::new();
        for pair in parts.chunks(2) {
            let port = pair[0].parse::<u8>().unwrap_or(1);
            let Some(link) = pair.get(1) else { break };
            if let Ok(n) = link.parse::<u8>() {
                out.push(port & 0x0F);
                out.push(n);
            } else {
                let text = link.as_bytes();
                out.push(0x10 | (port & 0x0F));
                out.push(text.len() as u8);
                out.extend_from_slice(text);
                if text.len() % 2 == 1 {
                    out.push(0);
                }
            }
        }
        out
    }
}

impl TryFrom<String> for CipPath {
    type Error = AttrError;
    fn try_from(s: String) -> Result<Self, AttrError> {
        CipPath::parse(&s)
    }
}

impl From<CipPath> for String {
    fn from(p: CipPath) -> String {
        p.0
    }
}

impl fmt::Display for CipPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A validated Logix tag name, or one of libplctag's listing names
/// (`@tags`, `Program:<name>.@tags`, `@udt/<id>`). The raw CIP pseudo-tag
/// (`@` followed by `raw`) is never valid.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TagName(String);

fn is_ident(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    s.len() <= 40 && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Checks `Name`, `Name[1]`, `Name[1,2]` or a bit number such as `5`.
fn is_part(p: &str) -> bool {
    if !p.is_empty() && p.len() <= 2 && p.chars().all(|c| c.is_ascii_digit()) {
        return true;
    }
    match p.find('[') {
        None => is_ident(p),
        Some(i) => {
            let (name, rest) = p.split_at(i);
            let Some(inner) = rest.strip_prefix('[').and_then(|r| r.strip_suffix(']')) else {
                return false;
            };
            is_ident(name)
                && !inner.is_empty()
                && inner.split(',').count() <= 3
                && inner
                    .split(',')
                    .all(|n| !n.is_empty() && n.len() <= 7 && n.chars().all(|c| c.is_ascii_digit()))
        }
    }
}

impl TagName {
    /// Validates a tag name such as `FIC101`, `FIC101.PV`,
    /// `Program:Main.LIC200.Cfg_PGain` or `Loops[3].PV`.
    pub fn parse(s: &str) -> Result<Self, AttrError> {
        let bad = || AttrError(format!("'{s}' is not a valid Logix tag name"));
        if s.is_empty() || s.len() > 200 {
            return Err(bad());
        }
        let (scope, rest) = match s.strip_prefix("Program:") {
            Some(r) => {
                let (prog, rest) = r.split_once('.').ok_or_else(bad)?;
                if !is_ident(prog) {
                    return Err(bad());
                }
                (Some(prog), rest)
            }
            None => (None, s),
        };
        if rest == "@tags" {
            return Ok(Self(s.to_owned()));
        }
        if scope.is_none()
            && let Some(id) = rest.strip_prefix("@udt/")
        {
            if !id.is_empty() && id.len() <= 5 && id.chars().all(|c| c.is_ascii_digit()) {
                return Ok(Self(s.to_owned()));
            }
            return Err(bad());
        }
        let parts: Vec<&str> = rest.split('.').collect();
        if !is_ident(parts[0].split('[').next().unwrap_or("")) || !parts.iter().all(|p| is_part(p))
        {
            return Err(bad());
        }
        Ok(Self(s.to_owned()))
    }

    /// The name as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for TagName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Everything needed to create one libplctag tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagAttrs {
    /// Loopback port of the proxy.
    pub proxy_port: u16,
    /// Route to the CPU.
    pub path: CipPath,
    /// Controller family.
    pub family: PlcFamily,
    /// Tag to read.
    pub name: TagName,
    /// Number of elements to read (1 for a scalar or a whole structure).
    pub elem_count: u16,
    /// Let libplctag pack concurrent reads into one Multiple Service
    /// Packet. Off only for test servers that do not support it.
    pub packing: bool,
}

impl TagAttrs {
    /// The libplctag attribute string.
    pub fn attribute_string(&self) -> String {
        let mut s = format!(
            "protocol=ab-eip&gateway=127.0.0.1:{}&plc={}&name={}",
            self.proxy_port,
            self.family.attr(),
            self.name.as_str()
        );
        if !self.path.as_str().is_empty() {
            s.push_str("&path=");
            s.push_str(self.path.as_str());
        }
        if self.elem_count > 1 {
            s.push_str(&format!("&elem_count={}", self.elem_count));
        }
        if !self.packing {
            s.push_str("&allow_packing=0");
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_tag_names() {
        for n in [
            "FIC101",
            "FIC101.PV",
            "Program:Main.LIC200.Cfg_PGain",
            "Loops[3].PV",
            "Arr[1,2,3]",
            "Word.5",
            "@tags",
            "Program:Main.@tags",
            "@udt/1234",
            "_x",
        ] {
            assert!(TagName::parse(n).is_ok(), "{n}");
        }
    }

    #[test]
    fn names_that_could_inject_attributes_are_rejected() {
        for n in [
            "",
            concat!("@", "raw"),
            "Tag&auto_sync_read_ms=10",
            "Tag&elem_count=10",
            "Tag=1",
            "Tag name",
            "1Tag",
            "Tag[]",
            "Tag[a]",
            "Tag..PV",
            "Program:.Tag",
            "Program:Main",
            "Program:Main.@udt/1",
            "@udt/",
            "@udt/12a",
            "Tag;drop",
            "Tag\0",
            "Tag/x",
        ] {
            assert!(TagName::parse(n).is_err(), "{n:?}");
        }
    }

    #[test]
    fn paths_are_numbers_or_addresses() {
        assert_eq!(CipPath::parse("1, 0").unwrap().as_str(), "1,0");
        assert!(CipPath::parse("").unwrap().as_str().is_empty());
        assert!(CipPath::parse("1,2,2,192.168.1.10,1,0").is_ok());
        assert!(CipPath::parse("1,256").is_err());
        assert!(CipPath::parse("1,0&plc=PLC5").is_err());
        assert_eq!(CipPath::parse("1,0").unwrap().port_segments(), vec![1, 0]);
        let routed = CipPath::parse("1,2,2,10.0.0.1").unwrap().port_segments();
        assert_eq!(&routed[..2], &[1, 2]);
        assert_eq!(routed[2], 0x12);
        assert_eq!(routed[3], 8);
        assert_eq!(&routed[4..12], b"10.0.0.1");
    }

    #[test]
    fn attribute_string_has_only_known_keys() {
        let a = TagAttrs {
            proxy_port: 50123,
            path: CipPath::parse("1,0").unwrap(),
            family: PlcFamily::ControlLogix,
            name: TagName::parse("FIC101.PV").unwrap(),
            elem_count: 1,
            packing: true,
        };
        let s = a.attribute_string();
        assert_eq!(
            s,
            "protocol=ab-eip&gateway=127.0.0.1:50123&plc=ControlLogix&name=FIC101.PV&path=1,0"
        );
        let keys: Vec<&str> = s
            .split('&')
            .map(|kv| kv.split('=').next().unwrap())
            .collect();
        assert_eq!(keys, vec!["protocol", "gateway", "plc", "name", "path"]);
    }
}
