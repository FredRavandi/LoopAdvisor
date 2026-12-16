//! User settings, stored as TOML in the per-user configuration folder.
//!
//! Settings are read once in `main` before the window opens and written by
//! the I/O worker, never by the UI thread.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// How PV and SP are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Units {
    /// Engineering units.
    Eu,
    /// Percent of span.
    Percent,
}

/// Robustness envelope model errors, in percent.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EnvelopeSettings {
    /// Process gain error, ± %.
    pub gain_pct: f64,
    /// Time constant error, ± %.
    pub tau_pct: f64,
    /// Dead time error, ± %.
    pub theta_pct: f64,
}

impl Default for EnvelopeSettings {
    fn default() -> Self {
        // SPEC §14 defaults.
        Self {
            gain_pct: 25.0,
            tau_pct: 25.0,
            theta_pct: 50.0,
        }
    }
}

/// A controller the user connected to. Address, path and family only;
/// there are no credentials.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RecentController {
    /// IPv4 address, optionally with `:port`.
    pub address: String,
    /// CIP path, for example `1,0`.
    pub path: String,
    /// `ControlLogix` or `CompactLogix`.
    pub family: String,
    /// Poll period, ms.
    pub poll_ms: f64,
    /// Request-rate cap, requests per second.
    pub max_requests_per_s: f64,
    /// Read several tags per request (Multiple Service Packet).
    pub packing: bool,
}

impl Default for RecentController {
    fn default() -> Self {
        Self {
            address: String::new(),
            path: "1,0".into(),
            family: "ControlLogix".into(),
            poll_ms: 250.0,
            max_requests_per_s: 20.0,
            packing: true,
        }
    }
}

/// Everything the user can change that survives a restart.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Dark theme (true) or light theme.
    pub dark: bool,
    /// PV/SP display units.
    pub units: Units,
    /// In-memory trend buffer length, hours.
    pub buffer_hours: f64,
    /// Write a session spool for simulated sources.
    pub spool: bool,
    /// Spool and export folder; default under the local data folder.
    pub data_dir: Option<PathBuf>,
    /// Recently opened files, newest first.
    pub recent: Vec<PathBuf>,
    /// Default visible trend window, seconds.
    pub trend_window_s: f64,
    /// Settling band for the what-if metrics, % of the step.
    pub settle_band_pct: f64,
    /// Robustness envelope errors.
    pub envelope: EnvelopeSettings,
    /// Recently used controllers, newest first.
    pub recent_controllers: Vec<RecentController>,
    /// AOI type names that discovery treats as P_PIDE.
    pub p_pide_types: Vec<String>,
    /// Re-run the Health diagnostics every 60 s on a live source.
    pub health_auto_refresh: bool,
    /// Diagnostic thresholds (`[diagnostics]`).
    pub diagnostics: lt_diag::DiagThresholds,
    /// Verification thresholds (`[verify]`).
    pub verify: lt_diag::verify::VerifyThresholds,
    /// Engineer name for reports; empty means the Windows user.
    pub engineer: String,
    /// Smallest setpoint step that verification uses, % of span.
    pub verify_min_step_pct: f64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            dark: true,
            units: Units::Eu,
            buffer_hours: 8.0,
            spool: true,
            data_dir: None,
            recent: Vec::new(),
            trend_window_s: 300.0,
            settle_band_pct: 2.0,
            envelope: EnvelopeSettings::default(),
            recent_controllers: Vec::new(),
            p_pide_types: vec!["P_PIDE".into()],
            health_auto_refresh: true,
            diagnostics: lt_diag::DiagThresholds::default(),
            verify: lt_diag::verify::VerifyThresholds::default(),
            engineer: String::new(),
            verify_min_step_pct: 1.0,
        }
    }
}

/// Largest buffer the settings dialog allows, hours.
pub const MAX_BUFFER_HOURS: f64 = 72.0;

impl Settings {
    /// Clamps values that a hand-edited file could put out of range.
    pub fn sanitised(mut self) -> Self {
        if !(self.buffer_hours.is_finite() && self.buffer_hours >= 0.1) {
            self.buffer_hours = 8.0;
        }
        self.buffer_hours = self.buffer_hours.min(MAX_BUFFER_HOURS);
        if !(self.trend_window_s.is_finite() && self.trend_window_s >= 5.0) {
            self.trend_window_s = 300.0;
        }
        if !(self.settle_band_pct.is_finite() && self.settle_band_pct > 0.0) {
            self.settle_band_pct = 2.0;
        }
        let e = &mut self.envelope;
        for v in [&mut e.gain_pct, &mut e.tau_pct, &mut e.theta_pct] {
            if !(v.is_finite() && (0.0..=90.0).contains(v)) {
                *v = 25.0;
            }
        }
        self.recent.truncate(10);
        self.recent_controllers.truncate(10);
        self.diagnostics = self.diagnostics.sanitised();
        self.verify = self.verify.sanitised();
        if !(self.verify_min_step_pct.is_finite() && self.verify_min_step_pct > 0.0) {
            self.verify_min_step_pct = 1.0;
        }
        self.engineer = self.engineer.trim().chars().take(80).collect();
        self
    }

    /// Records a file as recently used.
    pub fn add_recent(&mut self, path: PathBuf) {
        self.recent.retain(|p| p != &path);
        self.recent.insert(0, path);
        self.recent.truncate(10);
    }

    /// Records a controller as recently used (same address and path
    /// replace the older entry).
    pub fn add_recent_controller(&mut self, c: RecentController) {
        self.recent_controllers
            .retain(|r| !(r.address == c.address && r.path == c.path));
        self.recent_controllers.insert(0, c);
        self.recent_controllers.truncate(10);
    }

    /// Folder for spools, exports and bench results.
    pub fn effective_data_dir(&self) -> Option<PathBuf> {
        self.data_dir.clone().or_else(default_data_dir)
    }
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// `%APPDATA%\LoopAdvisor\settings.toml` on Windows; elsewhere
/// `$XDG_CONFIG_HOME/loopadvisor/settings.toml` or `~/.config/...`.
pub fn settings_path() -> Option<PathBuf> {
    if cfg!(windows) {
        env_path("APPDATA").map(|p| p.join("LoopAdvisor").join("settings.toml"))
    } else {
        env_path("XDG_CONFIG_HOME")
            .or_else(|| env_path("HOME").map(|h| h.join(".config")))
            .map(|p| p.join("loopadvisor").join("settings.toml"))
    }
}

/// `%LOCALAPPDATA%\LoopAdvisor` on Windows; elsewhere
/// `$XDG_DATA_HOME/loopadvisor` or `~/.local/share/loopadvisor`.
pub fn default_data_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        env_path("LOCALAPPDATA").map(|p| p.join("LoopAdvisor"))
    } else {
        env_path("XDG_DATA_HOME")
            .or_else(|| env_path("HOME").map(|h| h.join(".local").join("share")))
            .map(|p| p.join("loopadvisor"))
    }
}

/// Parses settings text. Unknown or invalid values fall back to defaults.
pub fn parse(text: &str) -> Result<Settings, String> {
    toml::from_str::<Settings>(text)
        .map(Settings::sanitised)
        .map_err(|e| e.to_string())
}

/// Serialises settings to TOML.
pub fn to_text(s: &Settings) -> Result<String, String> {
    toml::to_string_pretty(s).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_defaults() {
        let mut s = Settings {
            dark: false,
            ..Settings::default()
        };
        s.add_recent(PathBuf::from("a.csv"));
        let text = to_text(&s).unwrap();
        assert_eq!(parse(&text).unwrap(), s);
        // Missing keys take defaults; bad values are clamped.
        let p = parse("buffer_hours = -3.0\n").unwrap();
        assert_eq!(p.buffer_hours, 8.0);
        assert!(p.dark);
        assert!(parse("dark = 3").is_err());
        // Diagnostic thresholds: partial tables take defaults for the rest,
        // and negative values are replaced.
        let p = parse("[diagnostics]\nosc_warn_pct = 1.0\nngi = -1.0\n").unwrap();
        assert_eq!(p.diagnostics.osc_warn_pct, 1.0);
        assert_eq!(p.diagnostics.ngi, lt_diag::DiagThresholds::default().ngi);
        assert_eq!(
            p.diagnostics.horch_odd,
            lt_diag::DiagThresholds::default().horch_odd
        );
        assert!(
            to_text(&Settings::default())
                .unwrap()
                .contains("[diagnostics]")
        );
        // Verification thresholds and the engineer name.
        let p = parse("engineer = \"  F. Test  \"\nverify_min_step_pct = -1.0\n[verify]\nnrmse_good = 0.2\nspeed_ratio = 0.5\n").unwrap();
        assert_eq!(p.engineer, "F. Test");
        assert_eq!(p.verify_min_step_pct, 1.0);
        assert_eq!(p.verify.nrmse_good, 0.2);
        assert_eq!(
            p.verify.speed_ratio,
            lt_diag::verify::VerifyThresholds::default().speed_ratio
        );
        assert!(to_text(&Settings::default()).unwrap().contains("[verify]"));
    }

    #[test]
    fn recent_list_is_unique_and_bounded() {
        let mut s = Settings::default();
        for i in 0..15 {
            s.add_recent(PathBuf::from(format!("{i}.csv")));
        }
        s.add_recent(PathBuf::from("3.csv"));
        assert_eq!(s.recent.len(), 10);
        assert_eq!(s.recent[0], PathBuf::from("3.csv"));
        assert_eq!(
            s.recent
                .iter()
                .filter(|p| p.as_path() == std::path::Path::new("3.csv"))
                .count(),
            1
        );
    }
}
