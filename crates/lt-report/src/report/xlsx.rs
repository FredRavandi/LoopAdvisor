//! The XLSX workbook (`rust_xlsxwriter`): the same facts as the HTML report
//! as tables, and the data window. Text is always written as a string, so a
//! value that starts with `=` is never taken for a formula.

use super::{ReportData, ReportInput, Row};
use crate::session::ReportError;
use rust_xlsxwriter::{Format, Workbook, Worksheet, XlsxError};
use std::path::Path;

/// Longest string the .xlsx format allows in a cell is 32 767 characters.
const CELL_MAX: usize = 32_000;

/// Most data rows written (longer windows are thinned by stride).
const MAX_ROWS: usize = 100_000;

fn clip(s: &str) -> String {
    s.chars().take(CELL_MAX).collect()
}

fn put_rows(
    ws: &mut Worksheet,
    row: &mut u32,
    rows: &[Row],
    bold: &Format,
) -> Result<(), XlsxError> {
    for r in rows {
        ws.write_string_with_format(*row, 0, clip(&r.label), bold)?;
        ws.write_string(*row, 1, clip(&r.value))?;
        *row += 1;
    }
    Ok(())
}

fn build(input: &ReportInput, data: &ReportData) -> Result<Workbook, XlsxError> {
    let bold = Format::new().set_bold();
    let mut wb = Workbook::new();

    // Summary.
    let ws = wb.add_worksheet().set_name("Summary")?;
    ws.set_column_width(0, 34)?;
    ws.set_column_width(1, 80)?;
    let m = &input.meta;
    let mut row = 0;
    ws.write_string_with_format(row, 0, super::ADVISORY, &bold)?;
    row += 2;
    let head = [
        Row::new("Title", m.title.as_str()),
        Row::new("Engineer", m.engineer.as_str()),
        Row::new("Generated (UTC)", m.generated.as_str()),
        Row::new("Source", m.source.as_str()),
        Row::new("LoopAdvisor version", m.app_version.as_str()),
        Row::new(
            "Executable SHA-256",
            m.exe_sha256.as_deref().unwrap_or("not available"),
        ),
    ];
    put_rows(ws, &mut row, &head, &bold)?;
    row += 1;
    put_rows(ws, &mut row, &input.controller, &bold)?;
    put_rows(ws, &mut row, &input.loop_info, &bold)?;
    row += 1;
    ws.write_string_with_format(row, 0, "Configuration snapshot", &bold)?;
    row += 1;
    put_rows(ws, &mut row, &input.snapshot, &bold)?;
    row += 1;
    ws.write_string_with_format(row, 0, "Not verified", &bold)?;
    row += 1;
    for c in &input.caveats {
        ws.write_string(row, 1, clip(c))?;
        row += 1;
    }

    // Diagnostics.
    if let Some(h) = &input.health {
        let ws = wb.add_worksheet().set_name("Diagnostics")?;
        for (c, w) in [24.0, 10.0, 90.0, 60.0].iter().enumerate() {
            ws.set_column_width(c as u16, *w)?;
        }
        for (c, t) in ["Check", "Status", "Finding", "Action"].iter().enumerate() {
            ws.write_string_with_format(0, c as u16, *t, &bold)?;
        }
        for (i, r) in h.results.iter().enumerate() {
            let i = i as u32 + 1;
            ws.write_string(i, 0, r.id.label())?;
            ws.write_string(i, 1, r.status.label())?;
            ws.write_string(i, 2, clip(&r.explanation))?;
            ws.write_string(i, 3, clip(r.recommended_action.as_deref().unwrap_or("")))?;
        }
    }

    // Recommendation and rules.
    if input.recommendation.is_some() || !input.rules.is_empty() {
        let ws = wb.add_worksheet().set_name("Recommendation")?;
        ws.set_column_width(0, 34)?;
        for c in 1..6u16 {
            ws.set_column_width(c, 16)?;
        }
        let mut row = 0;
        if let Some(r) = &input.recommendation {
            ws.write_string_with_format(row, 0, clip(&r.choice), &bold)?;
            row += 1;
            for (c, t) in ["Member", "Current", "Proposed", "Unit"].iter().enumerate() {
                ws.write_string_with_format(row, c as u16, *t, &bold)?;
            }
            row += 1;
            for mr in &r.members {
                ws.write_string(row, 0, clip(&mr.member))?;
                if let Some(c) = mr.current {
                    ws.write_number(row, 1, c)?;
                }
                ws.write_number(row, 2, mr.value)?;
                ws.write_string(row, 3, clip(&mr.unit))?;
                row += 1;
            }
            row += 1;
            put_rows(ws, &mut row, &r.metrics, &bold)?;
            put_rows(ws, &mut row, &r.robustness, &bold)?;
            row += 1;
        }
        for (c, t) in [
            "Rule",
            "Gains",
            "Ms",
            "SP overshoot %",
            "SP settling s",
            "Chosen",
        ]
        .iter()
        .enumerate()
        {
            ws.write_string_with_format(row, c as u16, *t, &bold)?;
        }
        row += 1;
        for r in &input.rules {
            ws.write_string(row, 0, clip(&r.rule))?;
            ws.write_string(row, 1, clip(&r.gains))?;
            for (c, v) in [(2u16, r.ms), (3, r.overshoot), (4, r.settling)] {
                if let Some(v) = v {
                    ws.write_number(row, c, v)?;
                }
            }
            ws.write_string(row, 5, if r.chosen { "yes" } else { "" })?;
            row += 1;
        }
    }

    // Feedforward.
    if let Some(f) = &input.feedforward {
        let ws = wb.add_worksheet().set_name("Feedforward")?;
        ws.set_column_width(0, 34)?;
        ws.set_column_width(1, 100)?;
        let mut row = 0;
        let head = [
            Row::new("Measured disturbance", f.dv.as_str()),
            Row::new("Confidence", f.confidence.as_str()),
        ];
        put_rows(ws, &mut row, &head, &bold)?;
        row += 1;
        put_rows(ws, &mut row, &f.model, &bold)?;
        row += 1;
        put_rows(ws, &mut row, &f.design, &bold)?;
        row += 1;
        put_rows(ws, &mut row, &f.what_if, &bold)?;
        row += 1;
        for (i, s) in f.steps.iter().enumerate() {
            ws.write_string_with_format(row, 0, format!("Step {}", i + 1), &bold)?;
            ws.write_string(row, 1, clip(s))?;
            row += 1;
        }
        row += 1;
        for w in &f.warnings {
            ws.write_string_with_format(row, 0, "Warning", &bold)?;
            ws.write_string(row, 1, clip(w))?;
            row += 1;
        }
    }

    // Verification.
    if let Some(v) = &input.verify {
        let ws = wb.add_worksheet().set_name("Verify")?;
        ws.set_column_width(0, 34)?;
        for c in 1..5u16 {
            ws.set_column_width(c, 18)?;
        }
        let mut row = 0;
        if let Some(r) = &v.result {
            let rows = [
                Row::new("Verdict", r.verdict.label()),
                Row::new("Confidence", r.confidence.label()),
                Row::new("Summary", r.summary.as_str()),
                Row::new("NRMSE", format!("{:.3}", r.nrmse)),
                Row::new("Time scale", format!("{:.2}", r.time_scale)),
            ];
            put_rows(ws, &mut row, &rows, &bold)?;
            row += 1;
        }
        put_rows(ws, &mut row, &v.step, &bold)?;
        row += 1;
        for (c, t) in ["KPI", "Before", "After", "Unit"].iter().enumerate() {
            ws.write_string_with_format(row, c as u16, *t, &bold)?;
        }
        row += 1;
        for k in &v.kpis {
            ws.write_string(row, 0, clip(&k.label))?;
            if let Some(b) = k.before {
                ws.write_number(row, 1, b)?;
            }
            if let Some(a) = k.after {
                ws.write_number(row, 2, a)?;
            }
            ws.write_string(row, 3, clip(&k.unit))?;
            row += 1;
        }
    }

    // Data.
    let ws = wb.add_worksheet().set_name("Data")?;
    let mut heads = vec!["time_s", "sp_pct", "pv_pct", "cv_pct"];
    if data.mode.is_some() {
        heads.push("mode");
    }
    for (c, t) in heads.iter().enumerate() {
        ws.write_string_with_format(0, c as u16, *t, &bold)?;
    }
    let n = data.len();
    let stride = n.div_ceil(MAX_ROWS).max(1);
    for (r, i) in (0..n).step_by(stride).enumerate() {
        let r = r as u32 + 1;
        ws.write_number(r, 0, data.t[i])?;
        ws.write_number(r, 1, data.sp[i])?;
        ws.write_number(r, 2, data.pv[i])?;
        ws.write_number(r, 3, data.cv[i])?;
        if let Some(m) = &data.mode {
            ws.write_number(r, 4, m[i])?;
        }
    }
    Ok(wb)
}

/// Writes the workbook to `path`.
pub fn write(path: &Path, input: &ReportInput, data: &ReportData) -> Result<(), ReportError> {
    let invalid = |e: XlsxError| ReportError::InvalidData {
        path: path.display().to_string(),
        detail: e.to_string(),
    };
    let mut wb = build(input, data).map_err(invalid)?;
    wb.save(path).map_err(invalid)
}
