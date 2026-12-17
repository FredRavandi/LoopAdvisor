//! The analysis file `<session>.analysis.json`: what the engineer chose and
//! recorded for each loop, so that an analysis reopens offline (SPEC §16).
//!
//! It holds settings, not data: windows, the model chosen for tuning, the
//! tuning choice, the Test tab state, the "before change" record, the
//! applied gains and the engineer's notes. The recorded signals stay in the
//! session CSV; identification fits and diagnostics are recomputed from them
//! when the analysis is reopened.

use crate::session::ReportError;
use crate::verify::{AppliedRecord, BeforeRecord};
use lt_sim::process::ProcessModel;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// File format version written by this release.
pub const VERSION: u32 = 1;

/// The analysis file of a session file `foo.csv` is `foo.analysis.json`.
pub fn path_for(session: &Path) -> PathBuf {
    session.with_extension("analysis.json")
}

/// A model with the text saying where it came from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedModel {
    /// The model.
    pub model: ProcessModel,
    /// Where it came from.
    pub source: String,
    /// The source-time window it was identified from, if it was identified.
    #[serde(default)]
    pub window: Option<(f64, f64)>,
}

/// Everything saved for one loop.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LoopAnalysis {
    /// Identification window, source seconds.
    pub window: Option<(f64, f64)>,
    /// Identification method: `auto`, `open` or `closed`.
    pub method: String,
    /// Identification structure: `auto`, `fopdt`, `sopdt`, `ipdt` or `ipdt_lag`.
    pub structure: String,
    /// Model used for tuning.
    pub model: Option<SavedModel>,
    /// Operating point PV, % of span.
    pub y0: f64,
    /// Operating point CV, % of span.
    pub u0: f64,
    /// Tuning choice: `slow`, `medium`, `fast`, `rule`, `current` or `manual`.
    pub choice: String,
    /// Rule name for `rule`.
    pub rule: Option<String>,
    /// λ for tunable rules, seconds.
    pub lambda: Option<f64>,
    /// Typed gains: Kc, Ti seconds (0 = off), Td seconds.
    pub manual: [f64; 3],
    /// Test tab: checklist ticks.
    pub checklist: [bool; 5],
    /// Test tab: kind chosen by hand (`open_loop` or `closed_loop`).
    pub test_kind: Option<String>,
    /// Test tab: safe range, % of span.
    pub safe: [f64; 2],
    /// Test tab: time the engineer armed start detection.
    pub armed_at: Option<f64>,
    /// Test tab: detected step and its description.
    pub step_at: Option<(f64, String)>,
    /// Test tab: models kept from earlier tests.
    pub tests: Vec<(String, ProcessModel)>,
    /// What was stored before the change.
    pub before: Option<BeforeRecord>,
    /// The gains applied.
    pub applied: Option<AppliedRecord>,
    /// Engineer's notes for the report.
    pub notes: String,
    /// Feedforward: the measured disturbance, as a column name
    /// (`<loop>.<signal>`).
    pub ff_dv: Option<String>,
    /// Feedforward: span of the disturbance, in its own units.
    pub ff_span: [f64; 2],
    /// Feedforward: unit label of the disturbance.
    pub ff_unit: String,
}

impl Default for LoopAnalysis {
    fn default() -> Self {
        Self {
            window: None,
            method: "auto".into(),
            structure: "auto".into(),
            model: None,
            y0: 50.0,
            u0: 50.0,
            choice: "medium".into(),
            rule: None,
            lambda: None,
            manual: [1.0, 60.0, 0.0],
            checklist: [false; 5],
            test_kind: None,
            safe: [0.0, 100.0],
            armed_at: None,
            step_at: None,
            tests: Vec::new(),
            before: None,
            applied: None,
            notes: String::new(),
            ff_dv: None,
            ff_span: [0.0, 100.0],
            ff_unit: "%".into(),
        }
    }
}

/// The file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnalysisFile {
    /// Format version.
    pub version: u32,
    /// When it was saved, UTC.
    pub saved: String,
    /// Application version that saved it.
    pub app_version: String,
    /// Engineer's name.
    pub engineer: String,
    /// Per loop, by loop id.
    pub loops: BTreeMap<String, LoopAnalysis>,
}

impl AnalysisFile {
    /// An empty file.
    pub fn new(saved: String, app_version: &str, engineer: &str) -> Self {
        Self {
            version: VERSION,
            saved,
            app_version: app_version.into(),
            engineer: engineer.into(),
            loops: BTreeMap::new(),
        }
    }

    /// Pretty JSON text.
    pub fn to_text(&self) -> Result<String, String> {
        serde_json::to_string_pretty(self).map_err(|e| e.to_string())
    }

    /// Parses the text. A file from a newer version is refused.
    pub fn from_text(text: &str) -> Result<Self, String> {
        let f: Self =
            serde_json::from_str(text).map_err(|e| format!("not an analysis file: {e}"))?;
        if f.version > VERSION {
            return Err(format!(
                "the analysis file is version {}, this program reads up to {VERSION}",
                f.version
            ));
        }
        Ok(f)
    }

    /// Reads and parses a file.
    pub fn read(path: &Path) -> Result<Self, ReportError> {
        let text = std::fs::read_to_string(path).map_err(|source| ReportError::Io {
            path: path.display().to_string(),
            source,
        })?;
        Self::from_text(&text).map_err(|detail| ReportError::InvalidData {
            path: path.display().to_string(),
            detail,
        })
    }

    /// Writes the file (the folder is created if needed).
    pub fn write(&self, path: &Path) -> Result<(), ReportError> {
        let io = |source| ReportError::Io {
            path: path.display().to_string(),
            source,
        };
        if let Some(dir) = path.parent()
            && !dir.as_os_str().is_empty()
        {
            std::fs::create_dir_all(dir).map_err(io)?;
        }
        let text = self.to_text().map_err(|detail| ReportError::InvalidData {
            path: path.display().to_string(),
            detail,
        })?;
        std::fs::write(path, text).map_err(io)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::verify::HowApplied;
    use lt_core::config::InstructionGains;
    use lt_core::units::{Minutes, PercentPerPercent, Seconds};

    fn model() -> ProcessModel {
        ProcessModel::Fopdt {
            k: PercentPerPercent::new(1.2),
            tau: Seconds::new(10.0),
            theta: Seconds::new(2.0),
        }
    }

    fn sample() -> AnalysisFile {
        let gains = InstructionGains::VelocityDependent {
            kc: PercentPerPercent::new(0.8),
            ti: Minutes::new(0.15),
            td: Minutes::new(0.0),
        };
        let mut f = AnalysisFile::new("2026-12-16 10:00:00".into(), "0.1.0", "F. Test");
        f.loops.insert(
            "FIC100".into(),
            LoopAnalysis {
                window: Some((100.0, 900.5)),
                model: Some(SavedModel {
                    model: model(),
                    source: "FOPDT identified in closed loop".into(),
                    window: Some((100.0, 900.5)),
                }),
                choice: "rule".into(),
                rule: Some("SIMC PI".into()),
                lambda: Some(7.5),
                tests: vec![("Test 1".into(), model())],
                step_at: Some((300.0, "setpoint 50 % to 55 %".into())),
                before: Some(BeforeRecord {
                    loop_id: "FIC100".into(),
                    at: 900.0,
                    model: model(),
                    model_text: "FOPDT".into(),
                    choice_text: "SIMC PI, medium".into(),
                    current: Some(gains),
                    proposed: gains,
                    window: (100.0, 900.0),
                }),
                applied: Some(AppliedRecord {
                    how: HowApplied::ByHand,
                    at: 950.0,
                    gains,
                }),
                notes: "Checked with the operator <ok>".into(),
                ..LoopAnalysis::default()
            },
        );
        f
    }

    #[test]
    fn text_round_trip_keeps_everything() {
        let f = sample();
        let back = AnalysisFile::from_text(&f.to_text().unwrap()).unwrap();
        // The default float parser may differ from the printed value in the
        // last digit, so compare through a second print.
        assert_eq!(back.to_text().unwrap(), f.to_text().unwrap());
        let l = &back.loops["FIC100"];
        assert_eq!(l.window, Some((100.0, 900.5)));
        assert_eq!(l.rule.as_deref(), Some("SIMC PI"));
        assert_eq!(l.applied.as_ref().unwrap().how, HowApplied::ByHand);
        assert_eq!(l.notes, "Checked with the operator <ok>");
        assert_eq!(l.model.as_ref().unwrap().model, model());
    }

    #[test]
    fn missing_fields_take_defaults_and_newer_files_are_refused() {
        let f = AnalysisFile::from_text(
            r#"{"version":1,"saved":"x","app_version":"0","engineer":"e","loops":{"A":{"choice":"fast"}}}"#,
        )
        .unwrap();
        let a = &f.loops["A"];
        assert_eq!(a.choice, "fast");
        assert_eq!(a.method, "auto");
        assert_eq!(a.safe, [0.0, 100.0]);
        let e = AnalysisFile::from_text(
            r#"{"version":99,"saved":"x","app_version":"0","engineer":"e","loops":{}}"#,
        )
        .unwrap_err();
        assert!(e.contains("version 99"), "{e}");
        assert!(
            AnalysisFile::from_text("{")
                .unwrap_err()
                .contains("not an analysis file")
        );
    }

    #[test]
    fn file_round_trip_and_path() {
        assert_eq!(
            path_for(Path::new("C:/data/run1.csv")),
            PathBuf::from("C:/data/run1.analysis.json")
        );
        let dir = std::env::temp_dir().join(format!("lt-analysis-{}", std::process::id()));
        let path = dir.join("sub").join("a.analysis.json");
        let f = sample();
        f.write(&path).unwrap();
        let back = AnalysisFile::read(&path).unwrap();
        assert_eq!(back.loops.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(AnalysisFile::read(&path).is_err());
    }
}
