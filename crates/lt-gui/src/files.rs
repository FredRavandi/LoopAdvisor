//! File dialogs and file-type detection on short-lived helper threads, so the
//! UI thread never waits for a dialog or the disk.

use crate::worker::Wake;
use crossbeam_channel::Sender;
use std::io::BufRead;
use std::path::{Path, PathBuf};

/// What the user wants to open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    /// A scenario TOML.
    Scenario,
    /// A session CSV.
    Session,
    /// A simple `time, pv, sp, cv` CSV.
    Simple,
    /// A folder for data.
    DataDir,
    /// A tag-map TOML for the Connect dialog.
    TagMap,
}

/// What a file turned out to be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Detected {
    /// Scenario TOML.
    Scenario(PathBuf),
    /// Session CSV (`t_s, utc, …` header).
    Session(PathBuf),
    /// Any other CSV: offer the simple import form. Holds the header names.
    Simple(PathBuf, Vec<String>),
    /// A folder chosen for data.
    DataDir(PathBuf),
    /// A tag-map file chosen in the Connect dialog.
    TagMap(PathBuf),
}

/// Replies to the UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileReply {
    /// A file to open.
    Detected(Detected),
    /// The user closed the dialog.
    Cancelled,
    /// The file cannot be used.
    Error(String),
}

/// Reads the CSV header line of `path`.
fn header(path: &Path) -> Result<Vec<String>, String> {
    let f =
        std::fs::File::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let mut line = String::new();
    std::io::BufReader::new(f)
        .read_line(&mut line)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    Ok(line
        .trim_start_matches('\u{feff}')
        .trim()
        .split(',')
        .map(|s| s.trim().trim_matches('"').to_owned())
        .collect())
}

/// Detects the type of `path` by extension and header.
pub fn detect(path: &Path) -> Result<Detected, String> {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "toml" => Ok(Detected::Scenario(path.to_path_buf())),
        "csv" | "txt" => {
            let h = header(path)?;
            if h.first()
                .is_some_and(|c| c == lt_core::session::TIME_COLUMN)
            {
                Ok(Detected::Session(path.to_path_buf()))
            } else {
                Ok(Detected::Simple(path.to_path_buf(), h))
            }
        }
        _ => Err(format!(
            "{}: open a scenario (.toml) or a CSV file",
            path.display()
        )),
    }
}

fn send(tx: &Sender<FileReply>, wake: &Wake, r: FileReply) {
    let _ = tx.send(r);
    wake();
}

/// Detects `path` on a helper thread.
pub fn detect_async(path: PathBuf, tx: Sender<FileReply>, wake: Wake) {
    let spawned = std::thread::Builder::new()
        .name("file-detect".into())
        .spawn(move || {
            let r = match detect(&path) {
                Ok(d) => FileReply::Detected(d),
                Err(e) => FileReply::Error(e),
            };
            send(&tx, &wake, r);
        });
    if spawned.is_err() {
        tracing::warn!("cannot start a file helper thread");
    }
}

/// `true` where a native file dialog is available.
pub const HAS_DIALOG: bool = cfg!(windows);

/// Shows a native dialog on a helper thread (Windows). Elsewhere replies
/// with an error; the UI offers a path box instead.
pub fn pick_async(what: Pick, start: Option<PathBuf>, tx: Sender<FileReply>, wake: Wake) {
    let spawned = std::thread::Builder::new()
        .name("file-dialog".into())
        .spawn(move || {
            let r = match dialog(what, start) {
                Ok(Some(p)) if what == Pick::DataDir => FileReply::Detected(Detected::DataDir(p)),
                Ok(Some(p)) if what == Pick::TagMap => FileReply::Detected(Detected::TagMap(p)),
                Ok(Some(p)) => match (what, detect(&p)) {
                    (Pick::Simple, Ok(Detected::Session(p) | Detected::Simple(p, _))) => {
                        let h = header(&p).unwrap_or_default();
                        FileReply::Detected(Detected::Simple(p, h))
                    }
                    (_, Ok(d)) => FileReply::Detected(d),
                    (_, Err(e)) => FileReply::Error(e),
                },
                Ok(None) => FileReply::Cancelled,
                Err(e) => FileReply::Error(e),
            };
            send(&tx, &wake, r);
        });
    if spawned.is_err() {
        tracing::warn!("cannot start a file dialog thread");
    }
}

#[cfg(windows)]
fn dialog(what: Pick, start: Option<PathBuf>) -> Result<Option<PathBuf>, String> {
    let mut d = rfd::FileDialog::new();
    if let Some(s) = start.filter(|s| s.is_dir()) {
        d = d.set_directory(s);
    }
    Ok(match what {
        Pick::Scenario => d
            .set_title("Open simulation scenario")
            .add_filter("Scenario (TOML)", &["toml"])
            .pick_file(),
        Pick::Session => d
            .set_title("Open recorded session")
            .add_filter("Session CSV", &["csv"])
            .pick_file(),
        Pick::Simple => d
            .set_title("Import CSV (time, pv, sp, cv)")
            .add_filter("CSV", &["csv", "txt"])
            .pick_file(),
        Pick::DataDir => d.set_title("Data folder").pick_folder(),
        Pick::TagMap => d
            .set_title("Tag-map file")
            .add_filter("Tag map (TOML)", &["toml"])
            .pick_file(),
    })
}

#[cfg(not(windows))]
fn dialog(_what: Pick, _start: Option<PathBuf>) -> Result<Option<PathBuf>, String> {
    Err("No file dialog on this platform: type the path or drop the file on the window.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn testdata(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../testdata/replay")
            .join(name)
    }

    #[test]
    fn detects_session_and_simple_files() {
        assert!(matches!(
            detect(&testdata("basic.csv")).unwrap(),
            Detected::Session(_)
        ));
        match detect(&testdata("historian_simple.csv")).unwrap() {
            Detected::Simple(_, h) => assert!(h.len() >= 4, "{h:?}"),
            other => panic!("unexpected {other:?}"),
        }
        assert!(matches!(
            detect(Path::new("x.toml")).unwrap(),
            Detected::Scenario(_)
        ));
        assert!(detect(Path::new("x.exe")).is_err());
        assert!(detect(&testdata("missing.csv")).is_err());
    }
}
