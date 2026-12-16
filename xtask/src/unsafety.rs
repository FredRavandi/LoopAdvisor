//! `check-unsafe`: keeps `unsafe` code inside the single FFI module
//! (`CLAUDE.md` §1.3).
//!
//! Rules:
//!
//! 1. The workspace lints forbid `unsafe_code`.
//! 2. Every crate except `lt-comms` (and `xtask`) uses the workspace lints.
//! 3. `lt-comms` denies `unsafe_code` (a `forbid` cannot be lifted for one
//!    module).
//! 4. Outside [`FFI_MODULE`], no Rust source uses the `unsafe` keyword or
//!    lifts the `unsafe_code` lint. Comments are ignored.
//! 5. Inside [`FFI_MODULE`], every `unsafe` block has a `// SAFETY:`
//!    comment on one of the three lines above it.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The only file allowed to contain `unsafe` code, relative to the root.
pub const FFI_MODULE: &str = "crates/lt-comms/src/cip/ffi.rs";

/// Removes a `//` comment from a line, ignoring `//` inside a string
/// literal. Block comments are rare in this workspace and are not handled.
fn code_part(line: &str) -> String {
    let mut out = String::new();
    let mut in_str = false;
    let mut prev = '\0';
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '"' && prev != '\\' {
            in_str = !in_str;
        }
        if !in_str && c == '/' && chars.peek() == Some(&'/') {
            break;
        }
        // String contents cannot hold the keyword as code.
        if !in_str || c == '"' {
            out.push(c);
        }
        prev = c;
    }
    out
}

fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// `true` if `code` uses the `unsafe` keyword as a word.
fn has_unsafe_keyword(code: &str) -> bool {
    let mut start = 0;
    while let Some(i) = code[start..].find("unsafe") {
        let at = start + i;
        let before = code[..at].chars().next_back();
        let after = code[at + 6..].chars().next();
        if !before.is_some_and(is_word_char) && !after.is_some_and(is_word_char) {
            return true;
        }
        start = at + 6;
    }
    false
}

/// `true` if `code` lifts the `unsafe_code` lint.
fn lifts_unsafe_lint(code: &str) -> bool {
    let c: String = code.chars().filter(|c| !c.is_whitespace()).collect();
    ["allow(", "expect(", "warn("]
        .iter()
        .any(|a| c.contains(a) && c.contains("unsafe_code"))
}

/// Problems in one Rust source file.
pub fn scan_source(path: &str, text: &str, is_ffi: bool) -> Vec<String> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let code = code_part(line);
        if !is_ffi {
            if has_unsafe_keyword(&code) {
                out.push(format!("{path}:{}: `unsafe` outside {FFI_MODULE}", i + 1));
            }
            if lifts_unsafe_lint(&code) {
                out.push(format!(
                    "{path}:{}: the unsafe_code lint is lifted outside {FFI_MODULE}",
                    i + 1
                ));
            }
        } else if has_unsafe_keyword(&code) && code.contains('{') {
            let from = i.saturating_sub(3);
            let documented = lines[from..i].iter().any(|l| l.contains("SAFETY:"));
            if !documented {
                out.push(format!(
                    "{path}:{}: `unsafe` block without a `// SAFETY:` comment",
                    i + 1
                ));
            }
        }
    }
    out
}

/// Problems in the lint configuration of the workspace manifests.
pub fn scan_manifests(root: &Path) -> io::Result<Vec<String>> {
    let mut out = Vec::new();
    let workspace = fs::read_to_string(root.join("Cargo.toml"))?;
    if !compact(&workspace).contains("[workspace.lints.rust]unsafe_code=\"forbid\"") {
        out.push(
            "Cargo.toml: [workspace.lints.rust] must start with unsafe_code = \"forbid\"".into(),
        );
    }
    let mut manifests: Vec<PathBuf> = vec![root.join("xtask/Cargo.toml")];
    for entry in fs::read_dir(root.join("crates"))? {
        let p = entry?.path().join("Cargo.toml");
        if p.is_file() {
            manifests.push(p);
        }
    }
    manifests.sort();
    for m in manifests {
        let text = compact(&fs::read_to_string(&m)?);
        let name = m.strip_prefix(root).unwrap_or(&m).display().to_string();
        if name.replace('\\', "/") == "crates/lt-comms/Cargo.toml" {
            if !text.contains("[lints.rust]unsafe_code=\"deny\"") {
                out.push(format!(
                    "{name}: [lints.rust] must start with unsafe_code = \"deny\""
                ));
            }
        } else if !text.contains("[lints]workspace=true") {
            out.push(format!(
                "{name}: must use the workspace lints ([lints] workspace = true)"
            ));
        }
    }
    Ok(out)
}

/// The text without comments and whitespace, for simple matching.
fn compact(toml: &str) -> String {
    toml.lines()
        .map(|l| l.split('#').next().unwrap_or(""))
        .flat_map(|l| l.chars().filter(|c| !c.is_whitespace()))
        .collect()
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            if path
                .file_name()
                .is_some_and(|n| n == "target" || n == "fixtures")
            {
                continue;
            }
            rust_files(&path, out)?;
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
    Ok(())
}

/// Runs every rule over the workspace at `root`.
pub fn check_workspace(root: &Path) -> io::Result<Vec<String>> {
    let mut out = scan_manifests(root)?;
    let mut files = Vec::new();
    rust_files(&root.join("crates"), &mut files)?;
    rust_files(&root.join("xtask/src"), &mut files)?;
    files.sort();
    let ffi = root.join(FFI_MODULE);
    let mut saw_ffi = false;
    for f in files {
        let is_ffi = f == ffi;
        saw_ffi |= is_ffi;
        let name = f.strip_prefix(root).unwrap_or(&f).display().to_string();
        out.extend(scan_source(&name, &fs::read_to_string(&f)?, is_ffi));
    }
    if !saw_ffi {
        out.push(format!("{FFI_MODULE} not found"));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_keyword_in_code_only() {
        let src = "fn a() {}\n// unsafe in a comment\nlet s = \"unsafe\";\nlet x = unsafe { f() };\nunsafe fn g() {}\nlet unsafe_ish = 1;\n";
        let v = scan_source("a.rs", src, false);
        assert_eq!(v.len(), 2, "{v:?}");
        assert!(v[0].starts_with("a.rs:4:"));
        assert!(v[1].starts_with("a.rs:5:"));
    }

    #[test]
    fn finds_a_lifted_lint() {
        let v = scan_source(
            "a.rs",
            "#![allow(unsafe_code)]\n#[expect( unsafe_code )]\n",
            false,
        );
        assert_eq!(v.len(), 2, "{v:?}");
    }

    #[test]
    fn ffi_blocks_need_safety_comments() {
        let src = "#![allow(unsafe_code)]\n// SAFETY: fine.\nlet a = unsafe { f() };\n\n\n\n\nlet b = unsafe { g() };\n";
        let v = scan_source("ffi.rs", src, true);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].starts_with("ffi.rs:8:"));
    }

    #[test]
    fn real_workspace_is_clean() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
        let v = check_workspace(&root).unwrap();
        assert!(v.is_empty(), "{v:#?}");
    }
}
