//! Session files (M2), and later HTML, CSV and XLSX reports and the audit
//! log (M5).

pub mod session;

pub use session::{ReportError, SessionWriter};
