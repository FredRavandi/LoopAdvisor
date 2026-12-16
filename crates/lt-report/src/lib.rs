//! Session files (M2), the append-only audit log (minimal from M3, full in
//! M5), and later HTML, CSV and XLSX reports.

pub mod audit;
pub mod session;

pub use audit::AuditLog;
pub use session::{ReportError, SessionWriter};
