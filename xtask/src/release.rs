//! `cargo xtask release`: the release build for Windows x64, copied to
//! `dist/` with a SHA-256 file next to each program.
//!
//! Steps, stopping at the first failure:
//!
//! 1. `check-readonly` and `check-unsafe` (the same checks as `ci`).
//! 2. `cargo build --release --target x86_64-pc-windows-msvc` of the GUI
//!    (`loopadvisor.exe`) and the command-line tool (`loopadvisor-cli.exe`).
//! 3. Refuse a program that imports `plctag.dll` (libplctag must be linked
//!    statically), then copy to `dist/`.
//! 4. Sign with `signtool`, only if `LOOPADVISOR_SIGN_THUMBPRINT` names a
//!    certificate in the Windows certificate store. The timestamp server comes
//!    from `LOOPADVISOR_SIGN_TIMESTAMP_URL` (no default: signing contacts it,
//!    so the site chooses). Nothing about a certificate is stored in the
//!    repository. Without a thumbprint the files stay unsigned and the run
//!    says so.
//! 5. Write `<name>.sha256` (`<hex>  <name>`, the format `sha256sum -c`
//!    reads) from the files as they are in `dist/`, after signing, so the
//!    published hash is the one of the file that is delivered. The hash is
//!    computed with the same SHA-256 the program uses for its own report
//!    line.

use lt_report::sha256::file_sha256_hex;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Rust target of the release.
pub const TARGET: &str = "x86_64-pc-windows-msvc";

/// Programs in the release: package and file name.
const PROGRAMS: [(&str, &str); 2] = [
    ("lt-gui", "loopadvisor.exe"),
    ("lt-cli", "loopadvisor-cli.exe"),
];

/// Environment variable naming the signing certificate (SHA-1 thumbprint).
pub const THUMBPRINT_VAR: &str = "LOOPADVISOR_SIGN_THUMBPRINT";
/// Environment variable naming the RFC 3161 timestamp server.
pub const TIMESTAMP_VAR: &str = "LOOPADVISOR_SIGN_TIMESTAMP_URL";

/// Where Cargo puts build output: `CARGO_TARGET_DIR`, else `<root>/target`.
pub(crate) fn target_dir(root: &Path) -> PathBuf {
    std::env::var_os("CARGO_TARGET_DIR")
        .filter(|v| !v.is_empty())
        .map_or_else(|| root.join("target"), PathBuf::from)
}

/// The `sha256sum` line for a file: `<hex>  <name>`.
pub fn hash_line(hex: &str, name: &str) -> String {
    format!("{hex}  {name}\n")
}

/// Whether a program file imports `plctag.dll`, which would mean libplctag
/// was not linked statically and the program does not start without the DLL.
pub fn imports_plctag_dll(program: &[u8]) -> bool {
    const NAME: &[u8] = b"plctag.dll";
    program
        .windows(NAME.len())
        .any(|w| w.eq_ignore_ascii_case(NAME))
}

/// Whether `thumbprint` looks like a SHA-1 thumbprint: 40 hex digits.
pub fn valid_thumbprint(thumbprint: &str) -> bool {
    thumbprint.len() == 40 && thumbprint.bytes().all(|b| b.is_ascii_hexdigit())
}

fn build(root: &Path) -> Result<(), String> {
    let mut cmd = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    cmd.args(["build", "--release", "--target", TARGET]);
    for (package, _) in PROGRAMS {
        cmd.args(["-p", package]);
    }
    println!("==> cargo build --release --target {TARGET}");
    let status = cmd
        .current_dir(root)
        .status()
        .map_err(|e| format!("release: cannot start cargo: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("release: the build failed ({status})"))
    }
}

/// Signs `file` if a certificate is configured. Returns whether it did.
fn sign(file: &Path) -> Result<bool, String> {
    let Some(thumb) = std::env::var(THUMBPRINT_VAR)
        .ok()
        .filter(|v| !v.trim().is_empty())
    else {
        return Ok(false);
    };
    let thumb = thumb.trim().replace(' ', "");
    if !valid_thumbprint(&thumb) {
        return Err(format!(
            "release: {THUMBPRINT_VAR} is not a 40-digit SHA-1 thumbprint"
        ));
    }
    let Some(url) = std::env::var(TIMESTAMP_VAR)
        .ok()
        .filter(|v| !v.trim().is_empty())
    else {
        return Err(format!(
            "release: {THUMBPRINT_VAR} is set but {TIMESTAMP_VAR} is not. An unstamped signature \
             stops being valid when the certificate expires; name the timestamp server."
        ));
    };
    println!("==> signtool sign {}", file.display());
    let status = Command::new("signtool")
        .args(["sign", "/sha1", &thumb, "/fd", "SHA256", "/tr", url.trim()])
        .args(["/td", "SHA256"])
        .arg(file)
        .status()
        .map_err(|e| format!("release: cannot start signtool: {e}"))?;
    if status.success() {
        Ok(true)
    } else {
        Err(format!("release: signtool failed ({status})"))
    }
}

/// Runs the release. `checks` runs the source checks first.
pub fn run(root: &Path, checks: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    checks()?;
    build(root)?;
    let built = target_dir(root).join(TARGET).join("release");
    let dist = root.join("dist");
    std::fs::create_dir_all(&dist)
        .map_err(|e| format!("release: cannot create {}: {e}", dist.display()))?;
    let mut signed_all = true;
    let mut lines = Vec::new();
    for (_, name) in PROGRAMS {
        let from = built.join(name);
        let to = dist.join(name);
        let bytes = std::fs::read(&from)
            .map_err(|e| format!("release: cannot read {}: {e}", from.display()))?;
        if imports_plctag_dll(&bytes) {
            return Err(format!(
                "release: {name} imports plctag.dll, so libplctag was not linked statically and \
                 the program would not start without the DLL. Check LIBPLCTAG_STATIC in \
                 .cargo/config.toml."
            ));
        }
        std::fs::copy(&from, &to)
            .map_err(|e| format!("release: cannot copy {}: {e}", from.display()))?;
        signed_all &= sign(&to)?;
        let hex = file_sha256_hex(&to).map_err(|e| format!("release: {e}"))?;
        let line = hash_line(&hex, name);
        std::fs::write(dist.join(format!("{name}.sha256")), &line)
            .map_err(|e| format!("release: cannot write the hash of {name}: {e}"))?;
        lines.push(format!("{name}  {hex}"));
    }
    println!("release: wrote {}", dist.display());
    for l in lines {
        println!("  SHA-256 {l}");
    }
    if signed_all {
        println!("release: signed");
    } else {
        println!(
            "release: UNSIGNED. No certificate was named in {THUMBPRINT_VAR}; publish the \
             SHA-256 beside the download so that the file can be checked."
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_line_is_the_sha256sum_format() {
        assert_eq!(
            hash_line("ab12", "loopadvisor.exe"),
            "ab12  loopadvisor.exe\n"
        );
    }

    #[test]
    fn a_dll_import_is_found_in_the_program_bytes() {
        assert!(imports_plctag_dll(
            b"MZ....KERNEL32.dll\0plctag.dll\0ws2_32.dll"
        ));
        assert!(imports_plctag_dll(b"..PLCTAG.DLL.."));
        assert!(!imports_plctag_dll(b"MZ....KERNEL32.dll\0WS2_32.dll\0"));
    }

    #[test]
    fn thumbprints_are_forty_hex_digits() {
        assert!(valid_thumbprint(&"0A".repeat(20)));
        assert!(!valid_thumbprint(&"0A".repeat(19)));
        assert!(!valid_thumbprint(&"0Z".repeat(20)));
        assert!(!valid_thumbprint(""));
    }

    #[test]
    fn the_hash_matches_a_published_vector() {
        // NIST FIPS 180-4 example: SHA-256("abc").
        let dir = std::env::temp_dir().join(format!("xtask-release-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("abc.txt");
        std::fs::write(&f, b"abc").unwrap();
        assert_eq!(
            file_sha256_hex(&f).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
