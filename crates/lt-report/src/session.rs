//! Writes session files in the format that `lt-comms::ReplaySource` reads
//! (SPEC §6.4, `lt_core::session`): a CSV with `t_s`, `utc` and one
//! `<loop>.<signal>` column per signal, plus a `.meta.json` file.
//!
//! Used for the continuous spool of a running source and for exporting a
//! selected trend window. Numbers are written with Rust's shortest
//! round-trip formatting, so a replay reads back exactly what was written.
//! NaN (a gap) is written as an empty cell.

use lt_core::config::SignalId;
use lt_core::session::{SessionMeta, header, meta_file_name};
use lt_core::time::format_utc;
use lt_core::units::Seconds;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use thiserror::Error;

/// Errors from writing report and session files.
#[derive(Debug, Error)]
pub enum ReportError {
    /// A file could not be created or written.
    #[error("cannot write {path}: {source}")]
    Io {
        /// File path.
        path: String,
        /// Underlying error.
        #[source]
        source: std::io::Error,
    },
    /// The data did not match the file layout.
    #[error("invalid data for {path}: {detail}")]
    InvalidData {
        /// File path.
        path: String,
        /// What was wrong.
        detail: String,
    },
}

fn io(path: &Path, source: std::io::Error) -> ReportError {
    ReportError::Io {
        path: path.display().to_string(),
        source,
    }
}

/// An open session being written row by row.
#[derive(Debug)]
pub struct SessionWriter {
    path: PathBuf,
    out: BufWriter<File>,
    columns: usize,
    rows: u64,
    line: String,
}

impl SessionWriter {
    /// Creates `<csv_path>` and the matching `.meta.json`, and writes the
    /// header row. Existing files are replaced.
    pub fn create(
        csv_path: &Path,
        meta: &SessionMeta,
        columns: &[SignalId],
    ) -> Result<Self, ReportError> {
        let stem = csv_path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .ok_or_else(|| ReportError::InvalidData {
                path: csv_path.display().to_string(),
                detail: "the session path has no file name".into(),
            })?;
        let meta_path = csv_path.with_file_name(meta_file_name(&stem));
        let json = serde_json::to_string_pretty(meta).map_err(|e| ReportError::InvalidData {
            path: meta_path.display().to_string(),
            detail: e.to_string(),
        })?;
        std::fs::write(&meta_path, json).map_err(|e| io(&meta_path, e))?;

        let file = File::create(csv_path).map_err(|e| io(csv_path, e))?;
        let mut out = BufWriter::with_capacity(1 << 16, file);
        let mut line = String::new();
        for (i, h) in header(columns).iter().enumerate() {
            if i > 0 {
                line.push(',');
            }
            push_field(&mut line, h);
        }
        line.push('\n');
        out.write_all(line.as_bytes())
            .map_err(|e| io(csv_path, e))?;
        Ok(Self {
            path: csv_path.to_path_buf(),
            out,
            columns: columns.len(),
            rows: 0,
            line,
        })
    }

    /// Appends one row. `values` must have one entry per column.
    pub fn append(
        &mut self,
        t: Seconds,
        utc: SystemTime,
        values: &[f64],
    ) -> Result<(), ReportError> {
        if values.len() != self.columns {
            return Err(ReportError::InvalidData {
                path: self.path.display().to_string(),
                detail: format!("{} values for {} columns", values.len(), self.columns),
            });
        }
        use std::fmt::Write as _;
        self.line.clear();
        let _ = write!(self.line, "{},{}", t.get(), format_utc(utc));
        for v in values {
            self.line.push(',');
            if v.is_finite() {
                let _ = write!(self.line, "{v}");
            }
        }
        self.line.push('\n');
        self.out
            .write_all(self.line.as_bytes())
            .map_err(|e| io(&self.path, e))?;
        self.rows += 1;
        Ok(())
    }

    /// Writes buffered rows to disk.
    pub fn flush(&mut self) -> Result<(), ReportError> {
        self.out.flush().map_err(|e| io(&self.path, e))
    }

    /// Number of data rows written.
    pub fn rows(&self) -> u64 {
        self.rows
    }

    /// Path of the CSV file.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Quotes a header field if it contains a comma, quote or line break
/// (RFC 4180).
fn push_field(line: &mut String, field: &str) {
    if field.contains([',', '"', '\n', '\r']) {
        line.push('"');
        line.push_str(&field.replace('"', "\"\""));
        line.push('"');
    } else {
        line.push_str(field);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lt_comms::{ReadOnlySource, ReplaySource, SimScenario, SimSource};
    use lt_core::config::{ControllerIdentity, LoopId, SignalKind};
    use std::time::UNIX_EPOCH;

    fn temp_dir(name: &str) -> PathBuf {
        let d =
            std::env::temp_dir().join(format!("loopadvisor-test-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn spool_round_trips_through_replay() {
        let sc = SimScenario::by_name("cascade").unwrap();
        let mut sim = SimSource::deterministic(sc).unwrap();
        let columns = sim.all_signals();
        let loops: Vec<_> = sim
            .list_loops()
            .unwrap()
            .iter()
            .map(|l| sim.read_loop_config(&l.id).unwrap())
            .collect();
        let meta = SessionMeta {
            app_version: "test".into(),
            controller: sim.identity().unwrap(),
            poll_period_s: 0.25,
            loops: loops.clone(),
        };
        let dir = temp_dir("spool");
        let path = dir.join("session1.csv");
        let mut w = SessionWriter::create(&path, &meta, &columns).unwrap();
        let mut written = Vec::new();
        for _ in 0..500 {
            let s = sim.read_samples(&columns).unwrap();
            let values: Vec<f64> = s.values.iter().map(|(_, v)| *v).collect();
            w.append(s.t, s.utc, &values).unwrap();
            written.push(s);
        }
        w.flush().unwrap();
        assert_eq!(w.rows(), 500);
        drop(w);

        let mut replay = ReplaySource::open_session(&path).unwrap();
        assert_eq!(replay.columns(), columns.as_slice());
        assert_eq!(replay.meta().unwrap().loops, loops);
        for want in &written {
            let got = replay.read_samples(&columns).unwrap();
            assert_eq!(got.t, want.t);
            assert_eq!(got.values, want.values);
            // UTC is written with millisecond resolution.
            let dt = got.utc.duration_since(UNIX_EPOCH).unwrap().as_secs_f64()
                - want.utc.duration_since(UNIX_EPOCH).unwrap().as_secs_f64();
            assert!(dt.abs() < 1e-3);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn gaps_are_empty_cells_and_wrong_widths_fail() {
        let id = LoopId("A".into());
        let cols = [
            SignalId::new(&id, SignalKind::Pv),
            SignalId::new(&id, SignalKind::Cv),
        ];
        let meta = SessionMeta {
            app_version: "test".into(),
            controller: ControllerIdentity {
                name: "x".into(),
                catalog: "y".into(),
                firmware: String::new(),
            },
            poll_period_s: 1.0,
            loops: Vec::new(),
        };
        let dir = temp_dir("gaps");
        let path = dir.join("g.csv");
        let mut w = SessionWriter::create(&path, &meta, &cols).unwrap();
        w.append(Seconds::new(0.0), UNIX_EPOCH, &[1.5, f64::NAN])
            .unwrap();
        assert!(w.append(Seconds::new(1.0), UNIX_EPOCH, &[1.0]).is_err());
        w.flush().unwrap();
        drop(w);
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text, "t_s,utc,A.pv,A.cv\n0,1970-01-01T00:00:00.000Z,1.5,\n");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
