//! `loopadvisor-cli`: headless access to LoopAdvisor data sources.
//!
//! `stream` prints samples from the simulator or a replay file as CSV on
//! standard output; `scenarios` lists the built-in simulation scenarios.

use anyhow::{Context, Result, anyhow, bail};
use lt_comms::{ReadOnlySource, ReplaySource, SimScenario, SimSource, SourceError};
use lt_core::config::SignalId;
use lt_core::time::format_utc;
use std::io::{BufWriter, Write};
use std::time::SystemTime;

const USAGE: &str = "\
loopadvisor-cli - LoopAdvisor headless tool (read-only)

USAGE:
    loopadvisor-cli stream --source sim [--scenario NAME | --scenario-file FILE.toml] [--seconds N]
    loopadvisor-cli stream --source replay --file SESSION.csv
    loopadvisor-cli scenarios
    loopadvisor-cli --help | --version

The default scenario is fopdt-basic.
";

#[derive(Debug, PartialEq)]
enum Command {
    Help,
    Version,
    Scenarios,
    StreamSim { scenario: String, seconds: f64 },
    StreamSimFile { file: String, seconds: f64 },
    StreamReplay { file: String },
}

fn parse_args(args: &[String]) -> Result<Command> {
    let mut it = args.iter();
    let Some(first) = it.next() else {
        return Ok(Command::Help);
    };
    match first.as_str() {
        "-h" | "--help" | "help" => return Ok(Command::Help),
        "-V" | "--version" => return Ok(Command::Version),
        "scenarios" => return Ok(Command::Scenarios),
        "stream" => {}
        other => bail!("unknown command '{other}'\n\n{USAGE}"),
    }
    let (mut source, mut scenario, mut scenario_file, mut seconds, mut file) =
        (None, None, None, None, None);
    while let Some(flag) = it.next() {
        let mut value = || {
            it.next()
                .cloned()
                .ok_or_else(|| anyhow!("{flag} needs a value"))
        };
        match flag.as_str() {
            "--source" => source = Some(value()?),
            "--scenario" => scenario = Some(value()?),
            "--scenario-file" => scenario_file = Some(value()?),
            "--seconds" => {
                let v = value()?;
                let s: f64 = v
                    .parse()
                    .with_context(|| format!("--seconds: '{v}' is not a number"))?;
                if !(s.is_finite() && s > 0.0) {
                    bail!("--seconds must be a positive number");
                }
                seconds = Some(s);
            }
            "--file" => file = Some(value()?),
            other => bail!("unknown option '{other}'\n\n{USAGE}"),
        }
    }
    let seconds = seconds.unwrap_or(60.0);
    match source.as_deref() {
        Some("sim") => match (scenario, scenario_file) {
            (Some(_), Some(_)) => bail!("use either --scenario or --scenario-file, not both"),
            (None, Some(file)) => Ok(Command::StreamSimFile { file, seconds }),
            (scenario, None) => Ok(Command::StreamSim {
                scenario: scenario.unwrap_or_else(|| "fopdt-basic".into()),
                seconds,
            }),
        },
        Some("replay") => Ok(Command::StreamReplay {
            file: file.ok_or_else(|| anyhow!("--source replay needs --file"))?,
        }),
        Some(other) => bail!("unknown source '{other}' (use sim or replay)"),
        None => bail!("stream needs --source\n\n{USAGE}"),
    }
}

fn stream_signals(
    src: &mut dyn ReadOnlySource,
    signals: &[SignalId],
    max_samples: Option<u64>,
) -> Result<()> {
    let stdout = std::io::stdout();
    let mut out = BufWriter::new(stdout.lock());
    write!(out, "t_s,utc")?;
    for s in signals {
        write!(out, ",{s}")?;
    }
    writeln!(out)?;
    let mut n = 0u64;
    loop {
        if max_samples.is_some_and(|m| n >= m) {
            break;
        }
        let sample = match src.read_samples(signals) {
            Ok(s) => s,
            Err(SourceError::EndOfData) => break,
            Err(e) => return Err(e.into()),
        };
        write!(out, "{:.3},{}", sample.t.get(), format_utc(sample.utc))?;
        for (_, v) in &sample.values {
            if v.is_nan() {
                write!(out, ",")?;
            } else {
                write!(out, ",{v}")?;
            }
        }
        writeln!(out)?;
        n += 1;
    }
    out.flush()?;
    Ok(())
}

fn stream_sim(sc: SimScenario, seconds: f64) -> Result<()> {
    let n = (seconds / sc.dt.get()).round() as u64;
    let mut src = SimSource::new(sc, SystemTime::now())?;
    let signals = src.all_signals();
    stream_signals(&mut src, &signals, Some(n))
}

/// Replay files may contain signals other than pv/sp/cv/mode, so replay
/// streams every column in the file.
fn stream_replay(file: &str) -> Result<()> {
    let mut src = ReplaySource::open_session(file)?;
    let signals = src.columns().to_vec();
    stream_signals(&mut src, &signals, None)
}

fn list_scenarios() -> Result<()> {
    for name in SimScenario::built_in_names() {
        let sc = SimScenario::by_name(name)?;
        let loops: Vec<String> = sc.loops.iter().map(|l| l.id.to_string()).collect();
        println!(
            "{name:22} {:.2} s  {:2} loop(s)  {}",
            sc.dt.get(),
            sc.loops.len(),
            loops.join(", ")
        );
    }
    Ok(())
}

fn run(args: &[String]) -> Result<()> {
    match parse_args(args)? {
        Command::Help => print!("{USAGE}"),
        Command::Version => println!("loopadvisor-cli {}", env!("CARGO_PKG_VERSION")),
        Command::Scenarios => list_scenarios()?,
        Command::StreamSim { scenario, seconds } => {
            stream_sim(SimScenario::by_name(&scenario)?, seconds)?;
        }
        Command::StreamSimFile { file, seconds } => {
            let text = std::fs::read_to_string(&file)
                .with_context(|| format!("cannot read scenario file {file}"))?;
            let name = std::path::Path::new(&file)
                .file_stem()
                .map_or_else(|| "scenario".into(), |s| s.to_string_lossy().into_owned());
            stream_sim(SimScenario::from_toml(&text, &file, &name)?, seconds)?;
        }
        Command::StreamReplay { file } => stream_replay(&file)?,
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(e) = run(&args) {
        eprintln!("error: {e:#}");
        std::process::exit(2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn parses_commands() {
        assert_eq!(parse_args(&[]).unwrap(), Command::Help);
        assert_eq!(
            parse_args(&args("stream --source sim --seconds 5")).unwrap(),
            Command::StreamSim {
                scenario: "fopdt-basic".into(),
                seconds: 5.0
            }
        );
        assert_eq!(
            parse_args(&args("stream --source sim --scenario-file a.toml")).unwrap(),
            Command::StreamSimFile {
                file: "a.toml".into(),
                seconds: 60.0
            }
        );
        assert_eq!(
            parse_args(&args("stream --source replay --file a.csv")).unwrap(),
            Command::StreamReplay {
                file: "a.csv".into()
            }
        );
        assert_eq!(parse_args(&args("scenarios")).unwrap(), Command::Scenarios);
    }

    #[test]
    fn rejects_bad_arguments() {
        for bad in [
            "frobnicate",
            "stream",
            "stream --source plc",
            "stream --source replay",
            "stream --source sim --seconds -1",
            "stream --source sim --seconds",
            "stream --source sim --write x",
            "stream --source sim --scenario a --scenario-file b",
        ] {
            assert!(parse_args(&args(bad)).is_err(), "{bad}");
        }
    }
}
