//! `check-ui-nonblocking`: a source tripwire for `CLAUDE.md` §5, "The GUI
//! never blocks".
//!
//! Code that runs on the UI thread (`crates/lt-gui/src/app.rs` and
//! everything under `crates/lt-gui/src/ui/`) must not contain blocking calls:
//! blocking channel receives, thread joins, sleeps, file-system access, lock
//! waits or blocking sends on the source worker's bounded command channel.
//! Workers, the I/O thread, file dialogs and `main` are outside the scan;
//! they are where blocking work belongs.
//!
//! Text after `//` on a line is ignored so that documentation can name the
//! calls. Like `check-readonly` this is a tripwire, not a proof; the
//! headless UI tests (a silent worker, a flood of rows) are the behavioural
//! check.

use crate::readonly::Violation;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Calls that block the calling thread.
pub const BLOCKING: &[&str] = &[
    ".recv()",
    ".recv_timeout(",
    ".send_timeout(",
    "cmd.send(",
    ".join()",
    "thread::sleep",
    "std::fs::",
    "fs::read",
    "fs::write",
    "file::open",
    "file::create",
    "openoptions",
    "read_to_string",
    ".lock()",
    ".wait(",
    "block_on",
];

/// Scans one file.
pub fn scan_file(path: &Path) -> io::Result<Vec<Violation>> {
    let text = fs::read_to_string(path)?;
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let code = line.split("//").next().unwrap_or("").to_ascii_lowercase();
        for &token in BLOCKING {
            if code.contains(token) {
                out.push(Violation {
                    path: path.to_path_buf(),
                    line: i + 1,
                    token,
                });
            }
        }
    }
    Ok(out)
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    let mut entries: Vec<_> = fs::read_dir(dir)?.collect::<Result<_, _>>()?;
    entries.sort_by_key(|e| e.path());
    for e in entries {
        let p = e.path();
        if e.file_type()?.is_dir() {
            rust_files(&p, out)?;
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
    Ok(())
}

/// The UI-thread files of the workspace at `root`.
pub fn ui_files(root: &Path) -> io::Result<Vec<PathBuf>> {
    let src = root.join("crates/lt-gui/src");
    let mut files = vec![src.join("app.rs")];
    rust_files(&src.join("ui"), &mut files)?;
    for f in &files {
        if !f.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("{} not found", f.display()),
            ));
        }
    }
    Ok(files)
}

/// Scans `files`.
pub fn scan(files: &[PathBuf]) -> io::Result<Vec<Violation>> {
    let mut out = Vec::new();
    for f in files {
        out.extend(scan_file(f)?);
    }
    Ok(out)
}

/// The planted fixture: the scanner must find every blocking call in it.
pub fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/ui-nonblocking/planted.rs")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catches_planted_blocking_calls() {
        let v = scan_file(&fixture()).unwrap();
        let tokens: Vec<&str> = v.iter().map(|v| v.token).collect();
        assert_eq!(
            tokens,
            vec![
                ".recv()",
                "thread::sleep",
                "std::fs::",
                "fs::read",
                "read_to_string",
                ".join()"
            ],
            "{v:?}"
        );
        // The commented-out call on the last line is not reported.
        assert!(v.iter().all(|x| x.line < 9), "{v:?}");
    }

    #[test]
    fn real_ui_code_is_clean() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
        let v = scan(&ui_files(&root).unwrap()).unwrap();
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
