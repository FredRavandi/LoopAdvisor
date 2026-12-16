//! `check-readonly`: the source-level tripwire of the read-only guarantee
//! (`CLAUDE.md` §1.2, layer 3).
//!
//! Two rules:
//!
//! 1. No file in `crates/lt-comms` may contain any of [`FORBIDDEN_IN_COMMS`].
//!    The scan is deliberately strict: it also matches comments and string
//!    literals, so a forbidden name cannot appear in `lt-comms` at all.
//! 2. No file in any other crate under `crates/` (sources and manifests) may
//!    mention libplctag at all ([`FORBIDDEN_OUTSIDE_COMMS`]). Only `lt-comms`
//!    may talk to a controller.
//!
//! This is a tripwire, not a proof: a determined author could hide a call
//! behind a macro. The CIP allowlist proxy and its integration test (M3) are
//! the proof. `xtask/` itself is not scanned because it contains the
//! forbidden names as patterns.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Identifiers that must never appear in `lt-comms`.
pub const FORBIDDEN_IN_COMMS: &[&str] = &[
    "plc_tag_write",
    "plc_tag_set_",
    "auto_sync_write",
    ".write(",
    "set_value",
    "write_tag",
    // libplctag's raw CIP pseudo-tag sends whatever request the caller builds.
    "@raw",
];

/// Identifiers that must not appear in any crate other than `lt-comms`.
pub const FORBIDDEN_OUTSIDE_COMMS: &[&str] = &["plctag", "plc_tag_"];

/// One match of a forbidden token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation {
    /// File containing the match.
    pub path: PathBuf,
    /// 1-based line number.
    pub line: usize,
    /// The token that matched.
    pub token: &'static str,
}

impl std::fmt::Display for Violation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}:{}: forbidden '{}'",
            self.path.display(),
            self.line,
            self.token
        )
    }
}

/// Scans every file under `dir` whose extension is in `extensions` for any
/// of `tokens` (case-insensitive).
pub fn scan_dir(
    dir: &Path,
    tokens: &[&'static str],
    extensions: &[&str],
) -> io::Result<Vec<Violation>> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let mut entries: Vec<_> = fs::read_dir(&d)?.collect::<Result<_, _>>()?;
        entries.sort_by_key(|e| e.path());
        for entry in entries {
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                stack.push(path);
                continue;
            }
            let matches_ext = path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| extensions.contains(&e))
                || path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| extensions.contains(&n));
            if !matches_ext {
                continue;
            }
            let text = fs::read_to_string(&path)?;
            for (i, line) in text.lines().enumerate() {
                let lower = line.to_ascii_lowercase();
                for &token in tokens {
                    if lower.contains(token) {
                        out.push(Violation {
                            path: path.clone(),
                            line: i + 1,
                            token,
                        });
                    }
                }
            }
        }
    }
    Ok(out)
}

/// Runs both rules over the workspace at `root`.
pub fn check_workspace(root: &Path) -> io::Result<Vec<Violation>> {
    let crates = root.join("crates");
    let comms = crates.join("lt-comms");
    if !comms.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("{} not found", comms.display()),
        ));
    }
    let mut out = scan_dir(&comms, FORBIDDEN_IN_COMMS, &["rs"])?;
    for entry in fs::read_dir(&crates)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() && path != comms {
            out.extend(scan_dir(&path, FORBIDDEN_OUTSIDE_COMMS, &["rs", "toml"])?);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixtures() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/readonly")
    }

    #[test]
    fn catches_planted_forbidden_call() {
        let v = scan_dir(&fixtures().join("planted"), FORBIDDEN_IN_COMMS, &["rs"]).unwrap();
        assert_eq!(v.len(), 1, "{v:?}");
        assert_eq!(v[0].token, "plc_tag_write");
        assert_eq!(v[0].line, 3);
    }

    #[test]
    fn passes_clean_fixture() {
        let v = scan_dir(&fixtures().join("clean"), FORBIDDEN_IN_COMMS, &["rs"]).unwrap();
        assert!(v.is_empty(), "{v:?}");
    }

    #[test]
    fn real_workspace_is_clean() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
        let v = check_workspace(&root).unwrap();
        assert!(
            v.is_empty(),
            "{}",
            v.iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n")
        );
    }
}
