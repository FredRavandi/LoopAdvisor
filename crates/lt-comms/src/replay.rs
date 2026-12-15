//! Replay of recorded sessions and simple historian CSV files (SPEC §6.4).
//!
//! Two input formats:
//!
//! - **Session**: `<session>.csv` with columns `t_s`, `utc`, then
//!   `<loop>.<signal>` columns, plus an optional `<session>.meta.json` with
//!   the controller identity and loop configurations.
//! - **Simple import**: a CSV with columns `time, pv, sp, cv` (time in
//!   seconds), for example a historian export. The caller supplies the loop
//!   configuration because the file has none. Historian compression distorts
//!   identification data; the UI must warn about that (M2).
//!
//! The whole file is read into memory. Pacing (speed, pause) is the
//! caller's job; [`ReadOnlySource::seek`] moves the read position.

use crate::source::{ReadOnlySource, SourceError};
use lt_core::config::{
    ConnectionStatus, ControllerIdentity, LoopConfig, LoopId, LoopSummary, Sample, SignalId,
    SignalKind,
};
use lt_core::time::parse_utc;
use lt_core::units::Seconds;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub use lt_core::session::SessionMeta;

/// A source that plays back a CSV file.
#[derive(Debug)]
pub struct ReplaySource {
    path: String,
    columns: Vec<SignalId>,
    times: Vec<Seconds>,
    utc: Vec<Option<SystemTime>>,
    rows: Vec<Vec<f64>>,
    next: usize,
    meta: Option<SessionMeta>,
    configs: BTreeMap<LoopId, LoopConfig>,
    /// Column indices of the last requested signal list, so that replaying
    /// many rows does not search the columns for every row.
    index_cache: Option<(Vec<SignalId>, Vec<usize>)>,
}

fn io_err(path: &Path, source: std::io::Error) -> SourceError {
    SourceError::Io {
        path: path.display().to_string(),
        source,
    }
}

fn data_err(path: &Path, detail: impl Into<String>) -> SourceError {
    SourceError::InvalidData {
        path: path.display().to_string(),
        detail: detail.into(),
    }
}

fn parse_value(path: &Path, row: usize, col: &str, text: &str) -> Result<f64, SourceError> {
    let text = text.trim();
    if text.is_empty() {
        // An empty cell is a gap in the data, not an error.
        return Ok(f64::NAN);
    }
    text.parse::<f64>().map_err(|_| {
        data_err(
            path,
            format!("row {row}, column '{col}': '{text}' is not a number"),
        )
    })
}

impl ReplaySource {
    /// Opens a session CSV (`t_s, utc, <loop>.<signal>…`). If a file with the
    /// same stem and extension `.meta.json` exists next to it, it is read too.
    pub fn open_session(path: impl AsRef<Path>) -> Result<Self, SourceError> {
        let path = path.as_ref();
        let mut reader = csv::ReaderBuilder::new()
            .trim(csv::Trim::All)
            .from_path(path)
            .map_err(|e| data_err(path, e.to_string()))?;
        let headers = reader
            .headers()
            .map_err(|e| data_err(path, e.to_string()))?
            .clone();
        if headers.get(0) != Some("t_s") || headers.get(1) != Some("utc") {
            return Err(data_err(
                path,
                "a session file must start with columns 't_s,utc'",
            ));
        }
        let mut columns = Vec::new();
        for h in headers.iter().skip(2) {
            let id = SignalId::parse(h).ok_or_else(|| {
                data_err(
                    path,
                    format!("column '{h}' is not of the form <loop>.<signal>"),
                )
            })?;
            columns.push(id);
        }

        let (mut times, mut utc, mut rows) = (Vec::new(), Vec::new(), Vec::new());
        for (i, rec) in reader.records().enumerate() {
            let row = i + 2; // 1-based, after the header
            let rec = rec.map_err(|e| data_err(path, format!("row {row}: {e}")))?;
            if rec.len() != headers.len() {
                return Err(data_err(
                    path,
                    format!(
                        "row {row}: {} fields, expected {}",
                        rec.len(),
                        headers.len()
                    ),
                ));
            }
            let t = parse_value(path, row, "t_s", &rec[0])?;
            if !t.is_finite() {
                return Err(data_err(path, format!("row {row}: t_s must be a number")));
            }
            if times.last().is_some_and(|last: &Seconds| t <= last.get()) {
                return Err(data_err(path, format!("row {row}: t_s is not increasing")));
            }
            times.push(Seconds::new(t));
            utc.push(parse_utc(&rec[1]));
            let mut values = Vec::with_capacity(columns.len());
            for (j, col) in columns.iter().enumerate() {
                values.push(parse_value(path, row, &col.to_string(), &rec[j + 2])?);
            }
            rows.push(values);
        }

        let meta_path = meta_path_for(path);
        let meta = match std::fs::read_to_string(&meta_path) {
            Ok(text) => Some(
                serde_json::from_str::<SessionMeta>(&text)
                    .map_err(|e| data_err(&meta_path, e.to_string()))?,
            ),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(io_err(&meta_path, e)),
        };
        let configs = meta
            .as_ref()
            .map(|m| m.loops.iter().map(|c| (c.id.clone(), c.clone())).collect())
            .unwrap_or_default();

        Ok(Self {
            path: path.display().to_string(),
            columns,
            times,
            utc,
            rows,
            next: 0,
            meta,
            configs,
            index_cache: None,
        })
    }

    /// Opens a simple `time, pv, sp, cv` CSV for one loop whose configuration
    /// the user supplies. Column names are matched without regard to case.
    pub fn open_simple(path: impl AsRef<Path>, config: LoopConfig) -> Result<Self, SourceError> {
        let path = path.as_ref();
        let mut reader = csv::ReaderBuilder::new()
            .trim(csv::Trim::All)
            .from_path(path)
            .map_err(|e| data_err(path, e.to_string()))?;
        let headers: Vec<String> = reader
            .headers()
            .map_err(|e| data_err(path, e.to_string()))?
            .iter()
            .map(|h| h.to_ascii_lowercase())
            .collect();
        if headers != ["time", "pv", "sp", "cv"] {
            return Err(data_err(
                path,
                format!(
                    "expected columns 'time,pv,sp,cv', found '{}'",
                    headers.join(",")
                ),
            ));
        }
        let columns: Vec<SignalId> = [SignalKind::Pv, SignalKind::Sp, SignalKind::Cv]
            .into_iter()
            .map(|k| SignalId::new(&config.id, k))
            .collect();
        let (mut times, mut rows) = (Vec::new(), Vec::new());
        for (i, rec) in reader.records().enumerate() {
            let row = i + 2;
            let rec = rec.map_err(|e| data_err(path, format!("row {row}: {e}")))?;
            if rec.len() != 4 {
                return Err(data_err(path, format!("row {row}: expected 4 fields")));
            }
            let t = parse_value(path, row, "time", &rec[0])?;
            if !t.is_finite() || times.last().is_some_and(|last: &Seconds| t <= last.get()) {
                return Err(data_err(
                    path,
                    format!("row {row}: time must be a number and increasing"),
                ));
            }
            times.push(Seconds::new(t));
            rows.push(vec![
                parse_value(path, row, "pv", &rec[1])?,
                parse_value(path, row, "sp", &rec[2])?,
                parse_value(path, row, "cv", &rec[3])?,
            ]);
        }
        let n = times.len();
        let mut configs = BTreeMap::new();
        configs.insert(config.id.clone(), config);
        Ok(Self {
            path: path.display().to_string(),
            columns,
            times,
            utc: vec![None; n],
            rows,
            next: 0,
            meta: None,
            configs,
            index_cache: None,
        })
    }

    /// The columns in the file, in order.
    pub fn columns(&self) -> &[SignalId] {
        &self.columns
    }

    /// Number of rows.
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// Returns `true` if the file had no data rows.
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Session metadata, if a `.meta.json` file was found.
    pub fn meta(&self) -> Option<&SessionMeta> {
        self.meta.as_ref()
    }
}

fn meta_path_for(csv_path: &Path) -> PathBuf {
    let stem = csv_path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    csv_path.with_file_name(format!("{stem}.meta.json"))
}

impl ReadOnlySource for ReplaySource {
    fn identity(&mut self) -> Result<ControllerIdentity, SourceError> {
        Ok(match &self.meta {
            Some(m) => m.controller.clone(),
            None => ControllerIdentity {
                name: format!("Replay of {}", self.path),
                catalog: "REPLAY".into(),
                firmware: String::new(),
            },
        })
    }

    fn list_loops(&mut self) -> Result<Vec<LoopSummary>, SourceError> {
        let mut ids: Vec<&LoopId> = self.columns.iter().map(|c| &c.loop_id).collect();
        ids.sort();
        ids.dedup();
        Ok(ids
            .into_iter()
            .map(|id| LoopSummary {
                id: id.clone(),
                kind: self
                    .configs
                    .get(id)
                    .map_or(lt_core::config::LoopKind::Custom, |c| c.kind),
            })
            .collect())
    }

    fn read_loop_config(&mut self, id: &LoopId) -> Result<LoopConfig, SourceError> {
        if let Some(c) = self.configs.get(id) {
            return Ok(c.clone());
        }
        if self.columns.iter().any(|c| &c.loop_id == id) {
            Err(SourceError::NotAvailable(
                "loop configuration (no .meta.json file next to the session CSV)",
            ))
        } else {
            Err(SourceError::UnknownLoop(id.clone()))
        }
    }

    fn read_samples(&mut self, signals: &[SignalId]) -> Result<Sample, SourceError> {
        let cached = self
            .index_cache
            .as_ref()
            .is_some_and(|(sig, _)| sig.as_slice() == signals);
        if !cached {
            let mut idx = Vec::with_capacity(signals.len());
            for s in signals {
                let j = self
                    .columns
                    .iter()
                    .position(|c| c == s)
                    .ok_or_else(|| SourceError::UnknownSignal(s.clone()))?;
                idx.push(j);
            }
            self.index_cache = Some((signals.to_vec(), idx));
        }
        let idx: &[usize] = self.index_cache.as_ref().map_or(&[], |(_, i)| i);
        let i = self.next;
        let row = self.rows.get(i).ok_or(SourceError::EndOfData)?;
        let values = signals
            .iter()
            .zip(idx)
            .map(|(s, &j)| (s.clone(), row[j]))
            .collect();
        let t = self.times[i];
        let utc = self.utc[i].unwrap_or(UNIX_EPOCH + Duration::from_secs_f64(t.get().max(0.0)));
        self.next += 1;
        Ok(Sample {
            t,
            utc,
            rtt: None,
            values,
        })
    }

    fn status(&self) -> ConnectionStatus {
        if self.next >= self.rows.len() {
            ConnectionStatus::Finished
        } else {
            ConnectionStatus::Connected
        }
    }

    fn time_range(&self) -> Option<(Seconds, Seconds)> {
        Some((*self.times.first()?, *self.times.last()?))
    }

    fn seek(&mut self, t: Seconds) -> Result<(), SourceError> {
        self.next = self.times.partition_point(|x| x.get() < t.get());
        Ok(())
    }
}
