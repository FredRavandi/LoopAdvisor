//! LoopAdvisor build and guard tasks.
//!
//! ```text
//! cargo xtask check-readonly        source tripwire for the read-only guarantee
//! cargo xtask check-unsafe          `unsafe` only in the lt-comms FFI module
//! cargo xtask deny-fixture          proves the cargo-deny plctag ban fires
//! cargo xtask check-ui-nonblocking  no blocking calls in UI-thread code
//! cargo xtask ab-server             builds the loopback-only ab_server test server
//! cargo xtask ci                    every check in CLAUDE.md §4, stops at the first failure
//! cargo xtask release               release build, dist/ with SHA-256 files, optional signing
//! cargo xtask screenshots [NAME..]  makes the pictures of the Help pages (release GUI, neutral home)
//! cargo xtask guide                 writes docs/USER_GUIDE.md from the Help pages
//! ```

mod abserver;
mod guide;
mod nonblocking;
mod readonly;
mod release;
mod screenshots;
mod unsafety;

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn cargo() -> Command {
    Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
}

fn check_readonly() -> Result<(), String> {
    let root = workspace_root();
    let violations = readonly::check_workspace(&root).map_err(|e| e.to_string())?;
    if violations.is_empty() {
        println!("check-readonly: OK (no forbidden identifiers)");
        Ok(())
    } else {
        for v in &violations {
            eprintln!("{v}");
        }
        Err(format!(
            "check-readonly: {} forbidden identifier(s) found",
            violations.len()
        ))
    }
}

fn check_unsafe() -> Result<(), String> {
    let problems = unsafety::check_workspace(&workspace_root()).map_err(|e| e.to_string())?;
    if problems.is_empty() {
        println!(
            "check-unsafe: OK (unsafe code only in {})",
            unsafety::FFI_MODULE
        );
        Ok(())
    } else {
        for p in &problems {
            eprintln!("{p}");
        }
        Err(format!("check-unsafe: {} problem(s)", problems.len()))
    }
}

fn ab_server() -> Result<(), String> {
    abserver::build(&workspace_root()).map(|p| println!("ab-server: built {}", p.display()))
}

fn check_ui_nonblocking() -> Result<(), String> {
    // The scanner must fire on the planted fixture before its silence on the
    // real code means anything.
    let planted = nonblocking::scan_file(&nonblocking::fixture()).map_err(|e| e.to_string())?;
    if planted.len() < 5 {
        return Err(format!(
            "check-ui-nonblocking: the scanner missed planted blocking calls ({} found)",
            planted.len()
        ));
    }
    let files = nonblocking::ui_files(&workspace_root()).map_err(|e| e.to_string())?;
    let violations = nonblocking::scan(&files).map_err(|e| e.to_string())?;
    if violations.is_empty() {
        println!(
            "check-ui-nonblocking: OK ({} UI files, no blocking calls)",
            files.len()
        );
        Ok(())
    } else {
        for v in &violations {
            eprintln!("{v}");
        }
        Err(format!(
            "check-ui-nonblocking: {} blocking call(s) in UI-thread code",
            violations.len()
        ))
    }
}

/// Runs `cargo deny check bans` on a fixture workspace and returns
/// (success, combined output).
fn deny_bans(fixture: &Path, config: &Path) -> Result<(bool, String), String> {
    let out = cargo()
        .arg("deny")
        .arg("--manifest-path")
        .arg(fixture.join("Cargo.toml"))
        .arg("--config")
        .arg(config)
        .args(["--offline", "check", "bans"])
        .output()
        .map_err(|e| format!("cannot run cargo deny: {e}"))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    Ok((out.status.success(), text))
}

fn deny_fixture() -> Result<(), String> {
    let root = workspace_root();
    let config = root.join("deny.toml");
    let base = root.join("xtask/fixtures/deny-ban");

    let (ok, text) = deny_bans(&base.join("good"), &config)?;
    if !ok {
        return Err(format!(
            "deny-fixture: plctag used only by lt-comms was rejected, but it must be allowed:\n{text}"
        ));
    }
    let (ok, text) = deny_bans(&base.join("bad"), &config)?;
    if ok {
        return Err(
            "deny-fixture: a crate other than lt-comms depends on plctag and cargo deny passed"
                .into(),
        );
    }
    if !text.contains("crate 'plctag") || !text.contains("banned") {
        return Err(format!(
            "deny-fixture: cargo deny failed, but not because of plctag:\n{text}"
        ));
    }
    println!("deny-fixture: OK (plctag allowed via lt-comms, rejected elsewhere)");
    Ok(())
}

fn run_step(name: &str, args: &[&str]) -> Result<(), String> {
    println!("==> cargo {}", args.join(" "));
    let status = cargo()
        .args(args)
        .current_dir(workspace_root())
        .status()
        .map_err(|e| format!("{name}: cannot start: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{name} failed ({status})"))
    }
}

fn ci() -> Result<(), String> {
    // The proxy integration tests need the test server (CLAUDE.md §1.2,
    // layer 5).
    println!("==> ab-server");
    ab_server()?;
    run_step("fmt", &["fmt", "--all", "--", "--check"])?;
    run_step(
        "clippy",
        &[
            "clippy",
            "--workspace",
            "--all-targets",
            "--",
            "-D",
            "warnings",
        ],
    )?;
    run_step("test", &["test", "--workspace"])?;
    run_step("deny", &["deny", "check"])?;
    run_step("audit", &["audit"])?;
    println!("==> check-readonly");
    check_readonly()?;
    println!("==> check-unsafe");
    check_unsafe()?;
    println!("==> deny-fixture");
    deny_fixture()?;
    println!("==> check-ui-nonblocking");
    check_ui_nonblocking()?;
    println!("ci: all checks passed");
    Ok(())
}

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let task = args.next().unwrap_or_default();
    let rest: Vec<String> = args.collect();
    let result = match task.as_str() {
        "check-readonly" => check_readonly(),
        "deny-fixture" => deny_fixture(),
        "check-ui-nonblocking" => check_ui_nonblocking(),
        "check-unsafe" => check_unsafe(),
        "ab-server" => ab_server(),
        "ci" => ci(),
        "screenshots" => screenshots::run(&workspace_root(), &rest),
        "guide" => guide::run(&workspace_root()),
        "release" => release::run(&workspace_root(), || {
            check_readonly()?;
            check_unsafe()
        }),
        _ => {
            eprintln!(
                "usage: cargo xtask <check-readonly | check-unsafe | deny-fixture | \
                 check-ui-nonblocking | ab-server | ci | release | screenshots | guide>"
            );
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
