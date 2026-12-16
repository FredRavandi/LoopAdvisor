//! Append-only audit log (`CLAUDE.md` §5, `SPEC.md` §16): one JSON object
//! per line.
//!
//! The file is opened in append mode, so existing lines are never
//! rewritten, and every line is flushed to the operating system as soon as
//! it is written. M3 logs connect, disconnect, discovery and proxy alarms;
//! the full audit log of SPEC §16 follows in M5.

use crate::session::ReportError;
use lt_core::events::AuditEvent;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

/// An open audit log.
#[derive(Debug)]
pub struct AuditLog {
    path: PathBuf,
    file: File,
}

impl AuditLog {
    /// Opens `path` for appending, creating it (and its folder) if needed.
    pub fn open(path: &Path) -> Result<Self, ReportError> {
        let io = |source| ReportError::Io {
            path: path.display().to_string(),
            source,
        };
        if let Some(dir) = path.parent()
            && !dir.as_os_str().is_empty()
        {
            std::fs::create_dir_all(dir).map_err(io)?;
        }
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .map_err(io)?;
        Ok(Self {
            path: path.to_path_buf(),
            file,
        })
    }

    /// The file path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Appends one event as a JSON line and flushes it.
    pub fn append(&mut self, event: &AuditEvent) -> Result<(), ReportError> {
        let mut line = serde_json::to_string(event).map_err(|e| ReportError::InvalidData {
            path: self.path.display().to_string(),
            detail: e.to_string(),
        })?;
        line.push('\n');
        // One write call per line, so that a line is never split between
        // two writers in append mode.
        self.file
            .write_all(line.as_bytes())
            .and_then(|()| self.file.flush())
            .map_err(|source| ReportError::Io {
                path: self.path.display().to_string(),
                source,
            })
    }
}

/// Reads every event of an audit log, for tests and the M5 report.
pub fn read_all(path: &Path) -> Result<Vec<AuditEvent>, ReportError> {
    let io = |source| ReportError::Io {
        path: path.display().to_string(),
        source,
    };
    let reader = BufReader::new(File::open(path).map_err(io)?);
    let mut out = Vec::new();
    for (i, line) in reader.lines().enumerate() {
        let line = line.map_err(io)?;
        if line.trim().is_empty() {
            continue;
        }
        out.push(
            serde_json::from_str(&line).map_err(|e| ReportError::InvalidData {
                path: path.display().to_string(),
                detail: format!("line {}: {e}", i + 1),
            })?,
        );
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lt_core::events::{DenyReason, ProxyAlarm};
    use std::time::SystemTime;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lt-audit-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("logs").join("audit.jsonl")
    }

    #[test]
    fn lines_written_before_m5_still_read() {
        let t = r#"{"secs_since_epoch":0,"nanos_since_epoch":0}"#;
        let start =
            format!(r#"{{"event":"session_start","time":{t},"user":"u","app_version":"0.1.0"}}"#);
        let connect =
            format!(r#"{{"event":"connect","time":{t},"controller":"c","poll_period_s":0.25}}"#);
        let export = format!(r#"{{"event":"export","time":{t},"path":"p"}}"#);
        for line in [start, connect, export] {
            let e: AuditEvent = serde_json::from_str(&line).unwrap();
            match e {
                AuditEvent::SessionStart { exe_sha256, .. } => assert!(exe_sha256.is_none()),
                AuditEvent::Connect {
                    max_requests_per_s, ..
                } => {
                    assert!(max_requests_per_s.is_none());
                }
                AuditEvent::Export { sha256, .. } => assert!(sha256.is_none()),
                other => panic!("unexpected {other:?}"),
            }
        }
    }

    #[test]
    fn appends_and_never_rewrites() {
        let path = temp("append");
        let t = SystemTime::UNIX_EPOCH;
        let connect = AuditEvent::Connect {
            time: t,
            controller: "10.0.0.5 path 1,0".into(),
            poll_period_s: 0.25,
            max_requests_per_s: Some(20.0),
        };
        let alarm = AuditEvent::ProxyAlarm(ProxyAlarm {
            time: t,
            controller: "10.0.0.5 path 1,0".into(),
            reason: DenyReason::CipService {
                class: None,
                service: 0x4D,
            },
            frame_hex_prefix: "6F00".into(),
        });
        {
            let mut log = AuditLog::open(&path).unwrap();
            log.append(&connect).unwrap();
        }
        {
            let mut log = AuditLog::open(&path).unwrap();
            log.append(&alarm).unwrap();
            log.append(&AuditEvent::Disconnect {
                time: t,
                controller: "10.0.0.5 path 1,0".into(),
                reason: "proxy alarm".into(),
            })
            .unwrap();
        }
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.lines().count(), 3);
        assert!(
            text.lines()
                .next()
                .unwrap()
                .contains("\"event\":\"connect\"")
        );
        let events = read_all(&path).unwrap();
        assert_eq!(events[0], connect);
        assert_eq!(events[1], alarm);
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }
}
