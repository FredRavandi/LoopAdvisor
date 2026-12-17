//! The MOC report (SPEC §16): a self-contained HTML file with embedded SVG
//! plots, a CSV of the data used and an optional XLSX workbook.
//!
//! [`ReportInput`] is the only input: plain presentational data (text,
//! numbers and plot series), so a report can be rebuilt from a saved
//! analysis, and so the rendering code has no dependency on the analysis
//! code. [`build`] fills it from analysis results; [`html::render`],
//! [`csv`] and [`xlsx`] turn it into files; [`write_report`] does all three.
//!
//! Rules every output follows:
//!
//! - The line "Advisory only. Verify and apply under site MOC." appears at
//!   the top and, fixed to the page foot, on every printed page.
//! - Nothing is loaded from outside the file: no scripts, no links, no
//!   fonts, no images from elsewhere.
//! - Every text the engineer or the controller supplied (loop names, notes,
//!   tag descriptions) is escaped, so none can act as markup.
//! - The report lists what is not verified: diagnostic and tuning
//!   references not yet checked against the original, and gain conversions
//!   not verified against the Rockwell manual.

pub mod build;
pub mod html;
pub mod svg;
pub mod xlsx;

use crate::session::ReportError;
use crate::sha256::sha256_hex;
use lt_core::diag::DiagResult;
use lt_diag::verify::{KpiRow, VerifyResult};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub use svg::{Plot, Series};

/// The advisory line (CLAUDE.md §1.3).
pub const ADVISORY: &str = "Advisory only. Verify and apply under site MOC.";

/// A label and its value.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Row {
    /// Label.
    pub label: String,
    /// Value, already formatted with its unit.
    pub value: String,
}

impl Row {
    /// A row.
    pub fn new(label: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            value: value.into(),
        }
    }
}

/// Who made the report, when, and with what.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Meta {
    /// Report title.
    pub title: String,
    /// Engineer's name.
    pub engineer: String,
    /// When it was made, UTC, `YYYY-MM-DD HH:MM:SS`.
    pub generated: String,
    /// Application version.
    pub app_version: String,
    /// SHA-256 of the running executable, if it could be read.
    pub exe_sha256: Option<String>,
    /// Where the data came from.
    pub source: String,
}

/// Loop health.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HealthSection {
    /// Score, 0 to 100.
    pub score: f64,
    /// Mean confidence, 0 to 1.
    pub confidence: f64,
    /// The data window the checks ran on.
    pub window: String,
    /// Gate checks that failed (tuning is not recommended until fixed).
    pub gate: Vec<String>,
    /// One result per check.
    pub results: Vec<DiagResult>,
}

/// One fit of the model selector.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FitRow {
    /// Structure, with its parameters.
    pub model: String,
    /// NRMSE of the fit, fraction of the data range.
    pub nrmse: f64,
    /// R².
    pub r2: f64,
    /// BIC.
    pub bic: f64,
    /// Warnings.
    pub warnings: Vec<String>,
    /// The model used for tuning.
    pub selected: bool,
}

/// The identified model.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelSection {
    /// Method and data notes.
    pub notes: Vec<String>,
    /// Parameters of the model used, with confidence intervals.
    pub rows: Vec<Row>,
    /// Every fit tried.
    pub fits: Vec<FitRow>,
    /// Measured and modelled PV.
    pub plot: Option<Plot>,
}

/// One tuning rule evaluated on the model.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RuleRow {
    /// Rule name.
    pub rule: String,
    /// Citation.
    pub reference: String,
    /// The formula was checked against the source.
    pub reference_checked: bool,
    /// The rule is labelled aggressive.
    pub aggressive: bool,
    /// Gains in ideal form.
    pub gains: String,
    /// Maximum sensitivity Ms, if computed.
    pub ms: Option<f64>,
    /// Setpoint overshoot, % of the step.
    pub overshoot: Option<f64>,
    /// Setpoint settling time, seconds.
    pub settling: Option<f64>,
    /// This rule gave the recommendation.
    pub chosen: bool,
}

/// A controller member with its current and proposed value.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MemberRow {
    /// Member name, exactly as in Studio 5000.
    pub member: String,
    /// Unit.
    pub unit: String,
    /// Value in the controller before.
    pub current: Option<f64>,
    /// Value to enter (or the value applied).
    pub value: f64,
}

/// The chosen recommendation.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Recommendation {
    /// What was evaluated, for example "SIMC PI, medium".
    pub choice: String,
    /// May carry a "recommended" label.
    pub recommended: bool,
    /// Members to enter.
    pub members: Vec<MemberRow>,
    /// Predicted performance (current against proposed).
    pub metrics: Vec<Row>,
    /// Robustness figures.
    pub robustness: Vec<Row>,
    /// Warnings shown with the proposal.
    pub warnings: Vec<String>,
    /// Gain conversion status, if not verified.
    pub conversion_note: Option<String>,
    /// The "Why?" text.
    pub why: String,
    /// Simulated setpoint-step response.
    pub sp_plot: Option<Plot>,
    /// Simulated load-step response.
    pub load_plot: Option<Plot>,
}

/// The gains that were applied.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AppliedSection {
    /// How they became known ("detected" or "entered by hand").
    pub how: String,
    /// When (source time or clock time).
    pub at: String,
    /// Members before and after.
    pub members: Vec<MemberRow>,
}

/// The verification.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct VerifySection {
    /// The step compared.
    pub step: Vec<Row>,
    /// Verdict and numbers, if a step was found.
    pub result: Option<VerifyResult>,
    /// KPIs before and after.
    pub kpis: Vec<KpiRow>,
    /// Predicted against recorded response.
    pub plot: Option<Plot>,
    /// Notes.
    pub notes: Vec<String>,
}

/// The feedforward recommendation.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FeedforwardSection {
    /// The measured disturbance and its span.
    pub dv: String,
    /// Confidence in the recommendation.
    pub confidence: String,
    /// The disturbance model and its fit.
    pub model: Vec<Row>,
    /// The designed feedforward.
    pub design: Vec<Row>,
    /// Warnings.
    pub warnings: Vec<String>,
    /// What to build, step by step.
    pub steps: Vec<String>,
    /// The simulated disturbance step with and without feedforward.
    pub what_if: Vec<Row>,
    /// PV with and without feedforward.
    pub plot: Option<Plot>,
    /// The PV the CV does not explain, with the fitted disturbance model.
    pub fit_plot: Option<Plot>,
}

/// Everything a report says.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ReportInput {
    /// Header facts.
    pub meta: Meta,
    /// Controller identity and firmware.
    pub controller: Vec<Row>,
    /// Loop identity and configuration.
    pub loop_info: Vec<Row>,
    /// Configuration snapshot: gains and instruction options as read.
    pub snapshot: Vec<Row>,
    /// Diagnostics.
    pub health: Option<HealthSection>,
    /// The test data used for the model.
    pub test: Vec<Row>,
    /// The model.
    pub model: Option<ModelSection>,
    /// Rules considered.
    pub rules: Vec<RuleRow>,
    /// The recommendation.
    pub recommendation: Option<Recommendation>,
    /// Gains as applied.
    pub applied: Option<AppliedSection>,
    /// Verification.
    pub verify: Option<VerifySection>,
    /// Feedforward from a measured disturbance.
    #[serde(default)]
    pub feedforward: Option<FeedforwardSection>,
    /// What is not verified.
    pub caveats: Vec<String>,
    /// The engineer's notes.
    pub notes: String,
}

/// The data window behind the report, for the CSV and the workbook.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ReportData {
    /// Times, seconds.
    pub t: Vec<f64>,
    /// Setpoint, % of PV span.
    pub sp: Vec<f64>,
    /// PV, % of PV span.
    pub pv: Vec<f64>,
    /// CV, % of CV span.
    pub cv: Vec<f64>,
    /// Mode codes, if recorded.
    pub mode: Option<Vec<f64>>,
}

impl ReportData {
    /// Number of rows (the shortest signal).
    pub fn len(&self) -> usize {
        let n = self.t.len().min(self.sp.len()).min(self.pv.len());
        let n = n.min(self.cv.len());
        self.mode.as_ref().map_or(n, |m| n.min(m.len()))
    }

    /// Whether there are no rows.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// The data as CSV: `time_s,sp_pct,pv_pct,cv_pct[,mode]`, one row per
/// sample, numbers only.
pub fn csv(d: &ReportData) -> String {
    let mut out = String::from("time_s,sp_pct,pv_pct,cv_pct");
    if d.mode.is_some() {
        out.push_str(",mode");
    }
    out.push('\n');
    for i in 0..d.len() {
        out.push_str(&format!("{},{},{},{}", d.t[i], d.sp[i], d.pv[i], d.cv[i]));
        if let Some(m) = &d.mode {
            out.push_str(&format!(",{}", m[i]));
        }
        out.push('\n');
    }
    out
}

/// Files written by [`write_report`].
#[derive(Debug, Clone, PartialEq)]
pub struct Outputs {
    /// The HTML report.
    pub html: PathBuf,
    /// SHA-256 of the HTML file.
    pub html_sha256: String,
    /// The data.
    pub csv: PathBuf,
    /// The workbook, if asked for.
    pub xlsx: Option<PathBuf>,
}

impl Outputs {
    /// Every file written.
    pub fn files(&self) -> Vec<&Path> {
        let mut v = vec![self.html.as_path(), self.csv.as_path()];
        v.extend(self.xlsx.as_deref());
        v
    }
}

/// A file-name-safe version of `name`: letters, digits, `-` and `_` only.
pub fn safe_name(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if s.is_empty() { "report".into() } else { s }
}

/// Writes `<base>.html`, `<base>.csv` and, if `xlsx`, `<base>.xlsx` into
/// `dir` (created if needed). Existing files of the same name are replaced.
pub fn write_report(
    dir: &Path,
    base: &str,
    input: &ReportInput,
    data: &ReportData,
    xlsx: bool,
) -> Result<Outputs, ReportError> {
    let base = safe_name(base);
    let io = |p: &Path| {
        let path = p.display().to_string();
        move |source| ReportError::Io { path, source }
    };
    std::fs::create_dir_all(dir).map_err(io(dir))?;
    let html_path = dir.join(format!("{base}.html"));
    let text = html::render(input);
    std::fs::write(&html_path, text.as_bytes()).map_err(io(&html_path))?;
    let csv_path = dir.join(format!("{base}.csv"));
    std::fs::write(&csv_path, csv(data)).map_err(io(&csv_path))?;
    let xlsx_path = if xlsx {
        let p = dir.join(format!("{base}.xlsx"));
        xlsx::write(&p, input, data)?;
        Some(p)
    } else {
        None
    };
    Ok(Outputs {
        html: html_path,
        html_sha256: sha256_hex(text.as_bytes()),
        csv: csv_path,
        xlsx: xlsx_path,
    })
}
