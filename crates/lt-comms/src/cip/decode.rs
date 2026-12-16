//! Decoding of tag values, tag listings and structure templates (pure).
//!
//! Formats:
//!
//! - Read Tag replies carry a CIP data type code before the value
//!   (1756-PM020, "Atomic data type codes"): BOOL 0xC1, SINT 0xC2, INT
//!   0xC3, DINT 0xC4, LINT 0xC5, USINT 0xC6, UINT 0xC7, UDINT 0xC8, ULINT
//!   0xC9, REAL 0xCA, LREAL 0xCB, DWORD 0xD3 (VERIFY CIP-17). libplctag keeps
//!   the type bytes apart from the value bytes.
//! - libplctag's `@tags` buffer is a list of entries: instance id (u32),
//!   symbol type (u16), element size (u16), three array dimensions (u32
//!   each), then the name as a 2-byte count and that many characters
//!   (libplctag 2.6.3 `list_tags_logix.c`; PM020 Symbol object attributes 1,
//!   2, 7 and 8; VERIFY CIP-18).
//! - In a symbol type, bit 15 marks a structure, bit 12 a system tag, bits
//!   13–14 the number of array dimensions and bits 0–11 the template
//!   instance id of a structure (PM020 "Symbol type"; VERIFY CIP-18).
//! - libplctag's `@udt/<id>` buffer starts with a 14-byte header (template
//!   id u16, definition size u32, instance size u32, member count u16,
//!   structure handle u16), then 8 bytes per member, then the template name,
//!   which ends at the first `;` (VERIFY CIP-19).

use lt_core::config::LoopKind;

/// Decodes one value from a Read Tag reply. `bit` selects a bit of an
/// integer (for tags such as `Word.5`).
pub fn value(type_bytes: &[u8], bytes: &[u8], bit: Option<u8>) -> Result<f64, String> {
    let code = *type_bytes.first().ok_or("no data type in the reply")?;
    let need = |n: usize| -> Result<&[u8], String> {
        bytes.get(..n).ok_or_else(|| {
            format!(
                "value of type 0x{code:02X} needs {n} bytes, got {}",
                bytes.len()
            )
        })
    };
    let raw: f64 = match code {
        // BOOL: the second type byte may give the bit position within the
        // byte (PM020 p. 12, "0x0nC1"); a plain 0x00C1 reply carries the value
        // in bit 0 (0x01 or 0xFF for true).
        0xC1 => {
            let n = type_bytes.get(1).copied().unwrap_or(0) & 0x07;
            f64::from((need(1)?[0] >> n) & 1)
        }
        0xC2 => f64::from(need(1)?[0] as i8),
        0xC3 => {
            let b = need(2)?;
            f64::from(i16::from_le_bytes([b[0], b[1]]))
        }
        0xC4 => {
            let b = need(4)?;
            f64::from(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        }
        0xC5 => {
            let b = need(8)?;
            i64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]) as f64
        }
        0xC6 => f64::from(need(1)?[0]),
        0xC7 => {
            let b = need(2)?;
            f64::from(u16::from_le_bytes([b[0], b[1]]))
        }
        0xC8 | 0xD3 => {
            let b = need(4)?;
            f64::from(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        }
        0xC9 => {
            let b = need(8)?;
            u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]) as f64
        }
        0xCA => {
            let b = need(4)?;
            f64::from(f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        }
        0xCB => {
            let b = need(8)?;
            f64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
        }
        0xA0 | 0xA2 => return Err("the tag is a structure; read one of its members".into()),
        other => return Err(format!("unsupported data type 0x{other:02X}")),
    };
    match bit {
        None => Ok(raw),
        Some(b) => {
            if !matches!(code, 0xC2..=0xC9 | 0xD3) || b >= 64 {
                return Err("bit access needs an integer tag".into());
            }
            let n = raw as i64 as u64;
            Ok(((n >> b) & 1) as f64)
        }
    }
}

/// The bit number of a tag name such as `Word.5`, if it has one.
pub fn bit_of(name: &str) -> Option<u8> {
    let last = name.rsplit('.').next()?;
    if name.contains('.') && !last.is_empty() && last.chars().all(|c| c.is_ascii_digit()) {
        last.parse().ok()
    } else {
        None
    }
}

/// One entry of a tag listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagEntry {
    /// Symbol instance id.
    pub instance: u32,
    /// Symbol type word.
    pub type_code: u16,
    /// Element size in bytes.
    pub elem_size: u16,
    /// Array dimensions (0 where unused).
    pub dims: [u32; 3],
    /// Tag name (for program tags, without the `Program:<name>.` prefix).
    pub name: String,
}

impl TagEntry {
    /// `true` if the tag's type is a structure.
    pub fn is_struct(&self) -> bool {
        self.type_code & 0x8000 != 0
    }

    /// `true` for system tags.
    pub fn is_system(&self) -> bool {
        self.type_code & 0x1000 != 0 || self.name.starts_with("__")
    }

    /// Number of array dimensions (0 for a scalar).
    pub fn array_dims(&self) -> u16 {
        (self.type_code & 0x6000) >> 13
    }

    /// Template instance id of a structure type.
    pub fn template_id(&self) -> Option<u16> {
        self.is_struct().then_some(self.type_code & 0x0FFF)
    }

    /// `true` for the `Program:<name>` entries of a controller listing.
    pub fn is_program(&self) -> bool {
        self.name.starts_with("Program:")
    }
}

/// Parses libplctag's `@tags` buffer.
pub fn tag_list(buf: &[u8]) -> Result<Vec<TagEntry>, String> {
    let mut out = Vec::new();
    let mut p = 0usize;
    let rd = |p: usize, n: usize| -> Result<&[u8], String> {
        buf.get(p..p + n)
            .ok_or_else(|| format!("tag listing truncated at byte {p}"))
    };
    while p < buf.len() {
        let b = rd(p, 22)?;
        let instance = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        let type_code = u16::from_le_bytes([b[4], b[5]]);
        let elem_size = u16::from_le_bytes([b[6], b[7]]);
        let dim = |i: usize| {
            u32::from_le_bytes([b[8 + 4 * i], b[9 + 4 * i], b[10 + 4 * i], b[11 + 4 * i]])
        };
        let dims = [dim(0), dim(1), dim(2)];
        let len = u16::from_le_bytes([b[20], b[21]]) as usize;
        let name_bytes = rd(p + 22, len)?;
        let name = String::from_utf8_lossy(name_bytes).into_owned();
        out.push(TagEntry {
            instance,
            type_code,
            elem_size,
            dims,
            name,
        });
        p += 22 + len;
    }
    Ok(out)
}

/// The name of a structure template from libplctag's `@udt/<id>` buffer.
pub fn template_name(buf: &[u8]) -> Result<String, String> {
    let h = buf
        .get(..14)
        .ok_or("template buffer shorter than its header")?;
    let members = u16::from_le_bytes([h[10], h[11]]) as usize;
    let start = 14 + 8 * members;
    let rest = buf
        .get(start..)
        .ok_or("template buffer shorter than its member table")?;
    let end = rest
        .iter()
        .position(|&c| c == b';' || c == 0)
        .unwrap_or(rest.len());
    let name = String::from_utf8_lossy(&rest[..end]).into_owned();
    if name.is_empty() {
        return Err("template has no name".into());
    }
    Ok(name)
}

/// The loop kind for a structure type name, if it is an instruction this
/// application reads. `p_pide_types` lists the AOI names to treat as
/// P_PIDE.
pub fn kind_of_type(type_name: &str, p_pide_types: &[String]) -> Option<LoopKind> {
    match type_name {
        // RM018 p. 651 operand table (VERIFY PID-18).
        "PID" => Some(LoopKind::Pid),
        // RM006 p. 67 (PIDE-01).
        "PID_ENHANCED" => Some(LoopKind::Pide),
        // RM215 p. 672 (PPID-02).
        "P_PID" => Some(LoopKind::Ppid),
        t if p_pide_types.iter().any(|p| p.eq_ignore_ascii_case(t)) => Some(LoopKind::PPide),
        _ => None,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Builds one `@tags` entry.
    pub(crate) fn entry(instance: u32, type_code: u16, name: &str) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(&instance.to_le_bytes());
        v.extend_from_slice(&type_code.to_le_bytes());
        v.extend_from_slice(&4u16.to_le_bytes());
        v.extend_from_slice(&[0; 12]);
        v.extend_from_slice(&(name.len() as u16).to_le_bytes());
        v.extend_from_slice(name.as_bytes());
        v
    }

    /// Builds an `@udt/<id>` buffer with `members` member entries.
    pub(crate) fn template(id: u16, name: &str, members: u16) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(&id.to_le_bytes());
        v.extend_from_slice(&10u32.to_le_bytes());
        v.extend_from_slice(&120u32.to_le_bytes());
        v.extend_from_slice(&members.to_le_bytes());
        v.extend_from_slice(&0x1234u16.to_le_bytes());
        for i in 0..members {
            v.extend_from_slice(&0u16.to_le_bytes());
            v.extend_from_slice(&0xCAu16.to_le_bytes());
            v.extend_from_slice(&(u32::from(i) * 4).to_le_bytes());
        }
        v.extend_from_slice(name.as_bytes());
        v.extend_from_slice(b";n\0");
        for i in 0..members {
            v.extend_from_slice(format!("M{i}\0").as_bytes());
        }
        v
    }

    #[test]
    fn atomic_values() {
        assert_eq!(value(&[0xCA, 0], &1.5f32.to_le_bytes(), None).unwrap(), 1.5);
        assert_eq!(
            value(&[0xCB, 0], &(-2.25f64).to_le_bytes(), None).unwrap(),
            -2.25
        );
        assert_eq!(
            value(&[0xC4, 0], &(-7i32).to_le_bytes(), None).unwrap(),
            -7.0
        );
        assert_eq!(
            value(&[0xC3, 0], &300i16.to_le_bytes(), None).unwrap(),
            300.0
        );
        assert_eq!(value(&[0xC2, 0], &[0xFF], None).unwrap(), -1.0);
        // BOOL: bit 0, or bit n when the type word is 0x0nC1.
        assert_eq!(value(&[0xC1, 0], &[0xFF], None).unwrap(), 1.0);
        assert_eq!(value(&[0xC1, 0], &[0x01], None).unwrap(), 1.0);
        assert_eq!(value(&[0xC1, 3], &[0x08], None).unwrap(), 1.0);
        assert_eq!(value(&[0xC1, 3], &[0x07], None).unwrap(), 0.0);
        assert_eq!(value(&[0xC1, 0], &[0x00], None).unwrap(), 0.0);
        assert_eq!(
            value(&[0xC4, 0], &0x20u32.to_le_bytes(), Some(5)).unwrap(),
            1.0
        );
        assert_eq!(
            value(&[0xC4, 0], &0x20u32.to_le_bytes(), Some(4)).unwrap(),
            0.0
        );
        assert!(value(&[0xCA, 0], &[0, 0], None).is_err());
        assert!(value(&[0xA0, 0x02, 0x34, 0x12], &[0; 8], None).is_err());
        assert!(value(&[], &[0; 4], None).is_err());
        assert!(value(&[0xCA, 0], &[0; 4], Some(1)).is_err());
    }

    #[test]
    fn bit_numbers() {
        assert_eq!(bit_of("Word.5"), Some(5));
        assert_eq!(bit_of("Prog.Tag.31"), Some(31));
        assert_eq!(bit_of("FIC101.PV"), None);
        assert_eq!(bit_of("Arr[3]"), None);
    }

    #[test]
    fn tag_listing_entries() {
        let mut buf = entry(1, 0xCA, "PV");
        buf.extend(entry(2, 0x8000 | 0x0123, "FIC101"));
        buf.extend(entry(3, 0x1000 | 0xC4, "__System"));
        buf.extend(entry(4, 0x2000 | 0x8000 | 0x0123, "Loops"));
        buf.extend(entry(5, 0x1068, "Program:MainProgram"));
        let list = tag_list(&buf).unwrap();
        assert_eq!(list.len(), 5);
        assert_eq!(list[1].template_id(), Some(0x123));
        assert!(list[2].is_system());
        assert_eq!(list[3].array_dims(), 1);
        assert!(list[4].is_program());
        assert!(tag_list(&buf[..buf.len() - 1]).is_err());
    }

    #[test]
    fn template_names() {
        assert_eq!(
            template_name(&template(0x123, "P_PID", 3)).unwrap(),
            "P_PID"
        );
        assert_eq!(
            template_name(&template(1, "PID_ENHANCED", 0)).unwrap(),
            "PID_ENHANCED"
        );
        assert!(template_name(&[0; 10]).is_err());
    }

    #[test]
    fn instruction_kinds() {
        let p = vec!["P_PIDE".to_owned()];
        assert_eq!(kind_of_type("PID", &p), Some(LoopKind::Pid));
        assert_eq!(kind_of_type("PID_ENHANCED", &p), Some(LoopKind::Pide));
        assert_eq!(kind_of_type("P_PID", &p), Some(LoopKind::Ppid));
        assert_eq!(kind_of_type("p_pide", &p), Some(LoopKind::PPide));
        assert_eq!(kind_of_type("TIMER", &p), None);
    }
}
