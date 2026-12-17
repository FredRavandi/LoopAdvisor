//! Command-line options. All are optional; with none the app opens empty.

use std::path::PathBuf;

/// Start-up tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StartTab {
    /// Trend.
    #[default]
    Trend,
    /// Model.
    Model,
    /// Tune.
    Tune,
    /// Health.
    Health,
    /// Test.
    Test,
    /// Verify.
    Verify,
    /// Report.
    Report,
    /// The feedforward view of the Tune tab.
    Feedforward,
    /// Help.
    Help,
}

/// A dialog to open at start-up (for screenshots).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartDialog {
    /// The Open dialog.
    Open,
    /// The Connect dialog.
    Connect,
    /// The Settings dialog.
    Settings,
}

/// Parsed options.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Args {
    /// Run the frame-time benchmark for this many seconds, write the result
    /// and exit.
    pub bench: Option<f64>,
    /// Use the CPU (WARP on Windows) adapter instead of the GPU.
    pub software_render: bool,
    /// Open a built-in scenario.
    pub scenario: Option<String>,
    /// Open a session CSV.
    pub replay: Option<PathBuf>,
    /// Run the demo: open a scenario, fast-forward, identify and tune.
    pub demo: bool,
    /// Controller address for a live connection (`IP[:PORT]`).
    pub connect: Option<String>,
    /// CIP path for `--connect`, for example `1,0`.
    pub cip_path: Option<String>,
    /// Loops for `--connect`: `KIND:TAG,...`.
    pub tags: Option<String>,
    /// Tag-map file for `--connect`.
    pub map: Option<PathBuf>,
    /// Turn off Multiple Service Packet packing for `--connect`.
    pub no_packing: bool,
    /// Start on this tab.
    pub tab: StartTab,
    /// Save a screenshot and exit: PNG if the name ends in `.png`, otherwise BMP.
    pub screenshot: Option<PathBuf>,
    /// Least seconds after start before the screenshot.
    pub screenshot_after: f64,
    /// Seconds after which a screenshot that is still waiting for the
    /// demo or the data gives up and the program exits with an error.
    pub screenshot_timeout: f64,
    /// Open this dialog at start-up.
    pub dialog: Option<StartDialog>,
    /// With `--tab help`, the page to open (a page id).
    pub help_page: Option<String>,
    /// Print help and exit.
    pub help: bool,
    /// Print the version and exit.
    pub version: bool,
}

/// Help text.
pub const HELP: &str = "\
LoopAdvisor: read-only PID loop tuning advisor for Rockwell Logix controllers.
Advisory only. Verify and apply under site MOC.

Usage: loopadvisor [options]

  --scenario NAME        open a built-in simulation scenario
  --replay PATH          open a recorded session CSV
  --demo                 open a scenario, fast-forward, identify and tune
  --connect IP[:PORT]    connect to a controller (read-only); without --tags
                         or --map, open the Connect dialog filled in
  --cip-path PATH        CIP path for --connect (default 1,0)
  --tags KIND:TAG,...    loops for --connect (KIND is PID, PIDE, PPID, P_PIDE)
  --map FILE.toml        tag-map file for --connect
  --no-packing           one tag per request for --connect
  --tab trend|model|tune|health|test|verify|report|feedforward|help
                         start on this tab
  --software-render      draw with the CPU adapter (WARP) instead of the GPU
  --bench SECONDS        run the frame-time benchmark, write the result, exit
  --screenshot PATH      save a screenshot (PNG if the name ends in .png, else BMP)
                         once the demo has finished or the data has arrived, and
                         exit; it exits with an error if that takes too long
  --dialog open|connect|settings   open this dialog at start-up
  --help-page ID         with --tab help, open this page (for example verify)
  --screenshot-after S   least seconds before the screenshot (default 3)
  --screenshot-timeout S give up after S seconds (default 120)
  --version              print the version
  --help                 print this help
";

/// Parses `args` (without the program name).
pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Args, String> {
    let mut out = Args {
        screenshot_after: 3.0,
        screenshot_timeout: 120.0,
        ..Args::default()
    };
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        let mut value = |name: &str| it.next().ok_or_else(|| format!("{name} needs a value"));
        match a.as_str() {
            "--help" | "-h" => out.help = true,
            "--version" | "-V" => out.version = true,
            "--software-render" => out.software_render = true,
            "--demo" => out.demo = true,
            "--scenario" => out.scenario = Some(value("--scenario")?),
            "--replay" => out.replay = Some(PathBuf::from(value("--replay")?)),
            "--connect" => out.connect = Some(value("--connect")?),
            "--cip-path" => out.cip_path = Some(value("--cip-path")?),
            "--tags" => out.tags = Some(value("--tags")?),
            "--map" => out.map = Some(PathBuf::from(value("--map")?)),
            "--no-packing" => out.no_packing = true,
            "--screenshot" => out.screenshot = Some(PathBuf::from(value("--screenshot")?)),
            "--bench" => {
                let v = value("--bench")?;
                let s: f64 = v
                    .parse()
                    .map_err(|_| format!("--bench: '{v}' is not a number of seconds"))?;
                if !(s.is_finite() && s > 0.0 && s <= 3600.0) {
                    return Err("--bench: give 1 to 3600 seconds".into());
                }
                out.bench = Some(s);
            }
            "--screenshot-timeout" => {
                let v = value("--screenshot-timeout")?;
                out.screenshot_timeout = v
                    .parse::<f64>()
                    .ok()
                    .filter(|s| s.is_finite() && *s > 0.0)
                    .ok_or_else(|| {
                        format!("--screenshot-timeout: '{v}' is not a number of seconds")
                    })?;
            }
            "--help-page" => out.help_page = Some(value("--help-page")?),
            "--dialog" => {
                out.dialog = Some(match value("--dialog")?.as_str() {
                    "open" => StartDialog::Open,
                    "connect" => StartDialog::Connect,
                    "settings" => StartDialog::Settings,
                    other => return Err(format!("--dialog: unknown dialog '{other}'")),
                });
            }
            "--screenshot-after" => {
                let v = value("--screenshot-after")?;
                out.screenshot_after = v
                    .parse::<f64>()
                    .ok()
                    .filter(|s| s.is_finite() && *s >= 0.0)
                    .ok_or_else(|| {
                        format!("--screenshot-after: '{v}' is not a number of seconds")
                    })?;
            }
            "--tab" => {
                out.tab = match value("--tab")?.as_str() {
                    "trend" => StartTab::Trend,
                    "model" => StartTab::Model,
                    "tune" => StartTab::Tune,
                    "health" => StartTab::Health,
                    "test" => StartTab::Test,
                    "verify" => StartTab::Verify,
                    "report" => StartTab::Report,
                    "feedforward" => StartTab::Feedforward,
                    "help" => StartTab::Help,
                    other => return Err(format!("--tab: unknown tab '{other}'")),
                }
            }
            other => return Err(format!("unknown option '{other}' (try --help)")),
        }
    }
    if out.scenario.is_some() && out.replay.is_some() {
        return Err("give --scenario or --replay, not both".into());
    }
    if out.connect.is_some() && (out.scenario.is_some() || out.replay.is_some() || out.demo) {
        return Err("--connect cannot be combined with --scenario, --replay or --demo".into());
    }
    if out.connect.is_none()
        && (out.cip_path.is_some() || out.tags.is_some() || out.map.is_some() || out.no_packing)
    {
        return Err("--cip-path, --tags, --map and --no-packing need --connect".into());
    }
    if out.tags.is_some() && out.map.is_some() {
        return Err("give --tags or --map, not both".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Result<Args, String> {
        parse(s.split_whitespace().map(String::from))
    }

    #[test]
    fn parses_connect_options() {
        let a = p("--connect 10.1.2.3 --cip-path 1,2 --tags PPID:LIC300,PIDE:FIC101").unwrap();
        assert_eq!(a.connect.as_deref(), Some("10.1.2.3"));
        assert_eq!(a.cip_path.as_deref(), Some("1,2"));
        assert_eq!(a.tags.as_deref(), Some("PPID:LIC300,PIDE:FIC101"));
        assert!(p("--tags PID:X").is_err());
        assert!(p("--connect 10.1.2.3 --demo").is_err());
        assert!(p("--connect 10.1.2.3 --tags PID:X --map m.toml").is_err());
    }

    #[test]
    fn parses_options() {
        let a = p("--bench 60 --software-render --scenario cascade --tab tune").unwrap();
        assert_eq!(a.bench, Some(60.0));
        assert!(a.software_render);
        assert_eq!(a.scenario.as_deref(), Some("cascade"));
        assert_eq!(a.tab, StartTab::Tune);
        assert_eq!(a.screenshot_after, 3.0);
        assert!(
            p("").unwrap()
                == Args {
                    screenshot_after: 3.0,
                    screenshot_timeout: 120.0,
                    ..Args::default()
                }
        );
    }

    #[test]
    fn rejects_bad_options() {
        assert!(p("--bench").is_err());
        assert!(p("--bench -1").is_err());
        assert!(p("--tab nonsense").is_err());
        assert_eq!(p("--tab verify").unwrap().tab, StartTab::Verify);
        assert_eq!(p("--tab report").unwrap().tab, StartTab::Report);
        assert_eq!(p("--tab feedforward").unwrap().tab, StartTab::Feedforward);
        assert_eq!(p("--tab help").unwrap().tab, StartTab::Help);
        assert_eq!(
            p("--dialog connect").unwrap().dialog,
            Some(StartDialog::Connect)
        );
        assert!(p("--dialog nonsense").is_err());
        assert_eq!(
            p("--tab help --help-page verify")
                .unwrap()
                .help_page
                .as_deref(),
            Some("verify")
        );
        assert!(p("--screenshot-timeout 0").is_err());
        assert_eq!(
            p("--screenshot-timeout 30").unwrap().screenshot_timeout,
            30.0
        );
        assert!(p("--frobnicate").is_err());
        assert!(p("--scenario a --replay b.csv").is_err());
    }
}
