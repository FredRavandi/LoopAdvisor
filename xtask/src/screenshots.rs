//! `cargo xtask screenshots`: makes the pictures of the Help pages.
//!
//! The release GUI runs once per picture with `--screenshot NAME.png`. The
//! program waits until its demo has finished (or its data has arrived), so
//! the picture shows the final screen, and it exits with an error if that
//! takes too long. Each run gets a neutral home: `APPDATA`, `LOCALAPPDATA`,
//! `USERNAME` and the working folder point at a folder that holds no user
//! name, so that no picture shows the name of the person who made it or a
//! profile path. The folder name is checked against the real user name, and
//! the pictures must still be looked at before they are committed.
//!
//! The pictures are not made by `ci`: they differ in a few pixels on every
//! run (the status bar shows the time), so a check would never settle. Make
//! them again, and commit them, only when the screens change. Then build
//! the program again: the pictures are compiled into it.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// A picture: its name (the file is `<name>.png`) and the program options
/// that bring the screen up.
pub struct Shot {
    /// File name without the extension; also the name used in the pages.
    pub name: &'static str,
    /// Options for the program, before `--screenshot`.
    pub args: &'static [&'static str],
}

/// Every picture of the Help pages.
pub const SHOTS: [Shot; 12] = [
    Shot {
        name: "open-dialog",
        args: &["--dialog", "open"],
    },
    Shot {
        name: "connect-dialog",
        args: &["--dialog", "connect"],
    },
    Shot {
        name: "settings-dialog",
        args: &["--dialog", "settings"],
    },
    Shot {
        name: "overview",
        args: &["--demo", "--scenario", "ten-loops", "--tab", "trend"],
    },
    Shot {
        name: "trend",
        args: &["--demo", "--tab", "trend"],
    },
    Shot {
        name: "model",
        args: &["--demo", "--tab", "model"],
    },
    Shot {
        name: "tune",
        args: &["--demo", "--tab", "tune"],
    },
    Shot {
        name: "feedforward",
        args: &["--demo", "--tab", "feedforward"],
    },
    Shot {
        name: "health",
        args: &["--demo", "--scenario", "sticky-valve", "--tab", "health"],
    },
    Shot {
        name: "test",
        args: &["--demo", "--tab", "test"],
    },
    Shot {
        name: "verify",
        args: &["--demo", "--tab", "verify"],
    },
    Shot {
        name: "report",
        args: &["--demo", "--tab", "report"],
    },
];

/// The user name the program sees.
const NEUTRAL_USER: &str = "engineer";

/// Seconds the program may wait for its demo before it gives up.
const PROGRAM_TIMEOUT: u32 = 240;

/// Smallest picture accepted, in pixels.
const MIN_SIZE: (u32, u32) = (640, 400);

/// Width and height of a PNG file, read from its header, or `None` if the
/// bytes are not a PNG.
pub fn png_size(bytes: &[u8]) -> Option<(u32, u32)> {
    const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    if bytes.len() < 24 || bytes[..8] != SIGNATURE || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let be =
        |at: usize| u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
    Some((be(16), be(20)))
}

/// Whether `folder` contains `user` as a path component, ignoring case.
pub fn names_user(folder: &Path, user: &str) -> bool {
    let user = user.trim();
    !user.is_empty()
        && folder
            .components()
            .any(|c| c.as_os_str().to_string_lossy().eq_ignore_ascii_case(user))
}

/// The folder that holds the neutral home of the program.
fn work_dir() -> PathBuf {
    if let Some(v) = std::env::var_os("LOOPADVISOR_SHOTS_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(v);
    }
    if cfg!(windows) {
        PathBuf::from(r"C:\LoopAdvisorShots")
    } else {
        PathBuf::from("/tmp/loopadvisor-shots")
    }
}

fn build(root: &Path) -> Result<PathBuf, String> {
    println!(
        "==> cargo build --release --target {} -p lt-gui",
        super::release::TARGET
    );
    let status = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
        .args([
            "build",
            "--release",
            "--target",
            super::release::TARGET,
            "-p",
            "lt-gui",
        ])
        .current_dir(root)
        .status()
        .map_err(|e| format!("screenshots: cannot start cargo: {e}"))?;
    if !status.success() {
        return Err(format!("screenshots: the build failed ({status})"));
    }
    let name = if cfg!(windows) {
        "loopadvisor.exe"
    } else {
        "loopadvisor"
    };
    Ok(super::release::target_dir(root)
        .join(super::release::TARGET)
        .join("release")
        .join(name))
}

/// Runs the program for one picture and returns the PNG bytes.
fn take(exe: &Path, work: &Path, shot: &Shot) -> Result<Vec<u8>, String> {
    let home = work.join("home");
    let roaming = home.join("AppData").join("Roaming");
    let local = home.join("AppData").join("Local");
    for d in [&roaming, &local] {
        std::fs::create_dir_all(d)
            .map_err(|e| format!("screenshots: cannot create {}: {e}", d.display()))?;
    }
    // Every picture starts from the default settings.
    let settings = roaming.join("LoopAdvisor").join("settings.toml");
    if settings.exists() {
        std::fs::remove_file(&settings)
            .map_err(|e| format!("screenshots: cannot remove {}: {e}", settings.display()))?;
    }
    let out = work.join(format!("{}.png", shot.name));
    if out.exists() {
        std::fs::remove_file(&out)
            .map_err(|e| format!("screenshots: cannot remove {}: {e}", out.display()))?;
    }
    let log = work.join(format!("{}.log", shot.name));
    let log_file = std::fs::File::create(&log)
        .map_err(|e| format!("screenshots: cannot create {}: {e}", log.display()))?;
    let log_err = log_file
        .try_clone()
        .map_err(|e| format!("screenshots: cannot share {}: {e}", log.display()))?;

    println!("==> {}", shot.name);
    let mut child = Command::new(exe)
        .args(shot.args)
        .arg("--screenshot")
        .arg(&out)
        .args(["--screenshot-timeout", &PROGRAM_TIMEOUT.to_string()])
        .current_dir(work)
        .env("APPDATA", &roaming)
        .env("LOCALAPPDATA", &local)
        .env("USERPROFILE", &home)
        .env("HOME", &home)
        .env("USERNAME", NEUTRAL_USER)
        .env("USER", NEUTRAL_USER)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log_file))
        .stderr(Stdio::from(log_err))
        .spawn()
        .map_err(|e| format!("screenshots: cannot start {}: {e}", exe.display()))?;

    // The program has its own timeout; this one only catches a hung window.
    let deadline = Instant::now() + Duration::from_secs(u64::from(PROGRAM_TIMEOUT) + 60);
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(250)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "screenshots: {} did not exit in time (log: {})",
                    shot.name,
                    log.display()
                ));
            }
            Err(e) => return Err(format!("screenshots: cannot wait for the program: {e}")),
        }
    };
    if !status.success() {
        let tail = std::fs::read_to_string(&log).unwrap_or_default();
        let tail: Vec<&str> = tail.lines().rev().take(8).collect();
        return Err(format!(
            "screenshots: {} failed ({status}); last log lines:\n{}",
            shot.name,
            tail.into_iter().rev().collect::<Vec<_>>().join("\n")
        ));
    }
    let bytes = std::fs::read(&out)
        .map_err(|e| format!("screenshots: {} wrote no picture: {e}", shot.name))?;
    match png_size(&bytes) {
        Some((w, h)) if w >= MIN_SIZE.0 && h >= MIN_SIZE.1 => {
            println!("    {w} x {h} pixels, {} bytes", bytes.len());
            Ok(bytes)
        }
        Some((w, h)) => Err(format!(
            "screenshots: {} is only {w} x {h} pixels",
            shot.name
        )),
        None => Err(format!("screenshots: {} is not a PNG file", shot.name)),
    }
}

/// Makes the pictures named in `only` (all of them if it is empty).
pub fn run(root: &Path, only: &[String]) -> Result<(), String> {
    for name in only {
        if !SHOTS.iter().any(|s| s.name == name) {
            return Err(format!("screenshots: there is no picture named '{name}'"));
        }
    }
    let work = work_dir();
    for var in ["USERNAME", "USER"] {
        if let Ok(user) = std::env::var(var)
            && names_user(&work, &user)
        {
            return Err(format!(
                "screenshots: the folder {} contains the user name '{user}'. Set \
                 LOOPADVISOR_SHOTS_DIR to a folder without it.",
                work.display()
            ));
        }
    }
    let exe = build(root)?;
    std::fs::create_dir_all(&work)
        .map_err(|e| format!("screenshots: cannot create {}: {e}", work.display()))?;
    let img = root.join("crates/lt-gui/help/img");
    std::fs::create_dir_all(&img)
        .map_err(|e| format!("screenshots: cannot create {}: {e}", img.display()))?;
    let mut made = 0;
    for shot in &SHOTS {
        if !only.is_empty() && !only.iter().any(|n| n == shot.name) {
            continue;
        }
        let bytes = take(&exe, &work, shot)?;
        let to = img.join(format!("{}.png", shot.name));
        std::fs::write(&to, bytes)
            .map_err(|e| format!("screenshots: cannot write {}: {e}", to.display()))?;
        made += 1;
    }
    println!(
        "screenshots: {made} picture(s) written to {}.\n\
         Look at each one: no user name, no profile path. Then build the program again, \
         because the pictures are compiled into it.",
        img.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_size_comes_from_the_png_header() {
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        png.extend([0, 0, 0, 13]);
        png.extend(b"IHDR");
        png.extend(1280u32.to_be_bytes());
        png.extend(800u32.to_be_bytes());
        assert_eq!(png_size(&png), Some((1280, 800)));
        assert_eq!(png_size(b"BM not a png at all......"), None);
        assert_eq!(png_size(&png[..10]), None);
    }

    #[test]
    fn a_folder_with_the_user_name_is_refused() {
        assert!(names_user(Path::new(r"C:\Users\Alice\x"), "alice"));
        assert!(names_user(Path::new("/home/alice/x"), "Alice"));
        assert!(!names_user(Path::new(r"C:\LoopAdvisorShots"), "Alice"));
        assert!(!names_user(Path::new(r"C:\Alicia"), "Alice"));
        assert!(!names_user(Path::new("/tmp/x"), ""));
    }

    #[test]
    fn the_pictures_are_the_files_in_the_help_folder() {
        let dir = super::super::workspace_root().join("crates/lt-gui/help/img");
        let mut files: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter_map(|e| {
                e.file_name()
                    .to_string_lossy()
                    .strip_suffix(".png")
                    .map(str::to_owned)
            })
            .collect();
        files.sort();
        let mut names: Vec<String> = SHOTS.iter().map(|s| s.name.to_owned()).collect();
        names.sort();
        assert_eq!(files, names, "xtask SHOTS and help/img differ");
    }

    #[test]
    fn the_names_are_unique_and_every_shot_asks_for_something() {
        let mut names: Vec<&str> = SHOTS.iter().map(|s| s.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), SHOTS.len());
        assert!(SHOTS.iter().all(|s| !s.args.is_empty()));
        assert!(
            SHOTS
                .iter()
                .all(|s| !s.args.contains(&"--screenshot") && !s.args.contains(&"--connect")),
            "a picture never connects to a controller"
        );
    }
}
