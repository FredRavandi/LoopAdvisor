//! `loopadvisor-cli`: headless access to LoopAdvisor data sources.
//!
//! M0 supports one command, `stream`, which prints samples from the simulator
//! or a replay file as CSV on standard output.

use anyhow::{Context, Result, anyhow, bail};
use lt_comms::{ReadOnlySource, ReplaySource, SimScenario, SimSource, SourceError};
use lt_core::config::{SignalId, SignalKind};
use lt_core::time::format_utc;
use std::io::{BufWriter, Write};
use std::time::SystemTime;

const USAGE: &str = "\
loopadvisor-cli - LoopAdvisor headless tool (read-only)

USAGE:
    loopadvisor-cli stream --source sim [--scenario NAME] [--seconds N]
    loopadvisor-cli stream --source replay --file SESSION.csv
    loopadvisor-cli --help | --version

Scenarios: fopdt-basic (default)
";

#[derive(Debug, PartialEq)]
enum Command {
    Help,
    Version,
    StreamSim { scenario: String, seconds: f64 },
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
        "stream" => {}
        other => bail!("unknown command '{other}'\n\n{USAGE}"),
    }
    let (mut source, mut scenario, mut seconds, mut file) = (None, None, None, None);
    while let Some(flag) = it.next() {
        let mut value = || {
            it.next()
                .cloned()
                .ok_or_else(|| anyhow!("{flag} needs a value"))
        };
        match flag.as_str() {
            "--source" => source = Some(value()?),
            "--scenario" => scenario = Some(value()?),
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
    match source.as_deref() {
        Some("sim") => Ok(Command::StreamSim {
            scenario: scenario.unwrap_or_else(|| "fopdt-basic".into()),
            seconds: seconds.unwrap_or(60.0),
        }),
        Some("replay") => Ok(Command::StreamReplay {
            file: file.ok_or_else(|| anyhow!("--source replay needs --file"))?,
        }),
        Some(other) => bail!("unknown source '{other}' (use sim or replay)"),
        None => bail!("stream needs --source\n\n{USAGE}"),
    }
}

fn stream(src: &mut dyn ReadOnlySource, max_samples: Option<u64>) -> Result<()> {
    let mut signals = Vec::new();
    for summary in src.list_loops()? {
        for kind in [
            SignalKind::Pv,
            SignalKind::Sp,
            SignalKind::Cv,
            SignalKind::Mode,
        ] {
            signals.push(SignalId::new(&summary.id, kind));
        }
    }
    stream_signals(src, &signals, max_samples)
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

/// Replay files may contain signals other than pv/sp/cv/mode, so replay
/// streams every column in the file.
fn stream_replay(file: &str) -> Result<()> {
    let mut src = ReplaySource::open_session(file)?;
    let signals = src.columns().to_vec();
    stream_signals(&mut src, &signals, None)
}

fn run(args: &[String]) -> Result<()> {
    match parse_args(args)? {
        Command::Help => print!("{USAGE}"),
        Command::Version => println!("loopadvisor-cli {}", env!("CARGO_PKG_VERSION")),
        Command::StreamSim { scenario, seconds } => {
            let sc = SimScenario::by_name(&scenario)?;
            let n = (seconds / sc.dt.get()).round() as u64;
            let mut src = SimSource::new(sc, SystemTime::now())?;
            stream(&mut src, Some(n))?;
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
            parse_args(&args("stream --source replay --file a.csv")).unwrap(),
            Command::StreamReplay {
                file: "a.csv".into()
            }
        );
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
        ] {
            assert!(parse_args(&args(bad)).is_err(), "{bad}");
        }
    }
}
