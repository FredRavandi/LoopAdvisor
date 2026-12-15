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
    /// Start on this tab.
    pub tab: StartTab,
    /// Save a screenshot (BMP) and exit.
    pub screenshot: Option<PathBuf>,
    /// Seconds after start for the screenshot.
    pub screenshot_after: f64,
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
  --tab trend|model|tune start on this tab
  --software-render      draw with the CPU adapter (WARP) instead of the GPU
  --bench SECONDS        run the frame-time benchmark, write the result, exit
  --screenshot PATH      save a BMP screenshot and exit
  --screenshot-after S   seconds before the screenshot (default 3)
  --version              print the version
  --help                 print this help
";

/// Parses `args` (without the program name).
pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Args, String> {
    let mut out = Args {
        screenshot_after: 3.0,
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
                    other => return Err(format!("--tab: unknown tab '{other}'")),
                }
            }
            other => return Err(format!("unknown option '{other}' (try --help)")),
        }
    }
    if out.scenario.is_some() && out.replay.is_some() {
        return Err("give --scenario or --replay, not both".into());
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
                    ..Args::default()
                }
        );
    }

    #[test]
    fn rejects_bad_options() {
        assert!(p("--bench").is_err());
        assert!(p("--bench -1").is_err());
        assert!(p("--tab health").is_err());
        assert!(p("--frobnicate").is_err());
        assert!(p("--scenario a --replay b.csv").is_err());
    }
}
