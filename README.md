# LoopAdvisor

A read-only PID loop tuning advisor for Rockwell Logix controllers (ControlLogix and CompactLogix: PID, PIDE and PPID instructions).

LoopAdvisor reads loop data, trends it, diagnoses loop problems, identifies a process model and recommends tuning in the exact units of the Logix instruction in use. The engineer decides on and applies every change in Studio 5000. **The application never writes to a controller.**

> Advisory only. Verify and apply under site MOC.

## Status

Early development. In place:

- M0: scaffold, unit types, simulated and replay data sources, read-only guards.
- M1: process models, Logix PID, PIDE and PPID emulation, model identification, tuning rules, robustness analysis and Logix gain conversion.
- M2: the desktop application on simulations and recorded data, with Trend, Model and Tune screens.
- M3: live read-only connection to one controller through the CIP allowlist proxy, loop discovery, tag maps, live trends with event markers, and a minimal audit log.
- M4: loop-health diagnostics (data quality, mode, saturation, oscillation and its source, stiction, noise, performance, valve travel, configuration, cascade, interaction), a health score and ranking, the Health and Test tabs, and `loopadvisor-cli diagnose`.
- M5: verification after a change (the real response against the prediction, and loop KPIs before and after), MOC reports as one self-contained HTML file with the data as CSV and an optional XLSX workbook, an append-only audit log with the SHA-256 of the program and of every file written, analysis files that reopen with a session, short built-in help on every tab, `loopadvisor-cli report` and `cargo xtask release` (unsigned; the SHA-256 is published beside the download).

The live connection has been tested against libplctag's test server only; testing against Logix Echo and real controllers is in progress.

## Read-only guarantee

Read-only access is enforced in five layers:

1. **Crate boundary.** Only `lt-comms` may depend on libplctag. `cargo deny` enforces this, and `cargo xtask deny-fixture` proves that the rule fires.
2. **Type boundary.** Data sources implement `ReadOnlySource`, which has read methods only.
3. **Source check.** `cargo xtask check-readonly` fails the build if write functions are named in `lt-comms`, or if any other crate mentions libplctag.
4. **CIP allowlist proxy.** All controller traffic passes through an in-process proxy on 127.0.0.1 that forwards only allowlisted read services, including those inside Multiple Service Packets and Unconnected Sends. Anything else is dropped, the connection is closed, and an alarm is raised in the UI and the audit log.
5. **Integration tests.** Every read path runs through the proxy against libplctag's test server with zero denials; hand-built write requests in every wrapping are dropped before they reach the server; recorded traffic is replayed through the policy; the parsers and the policy are fuzzed.

`cargo xtask check-unsafe` also keeps all `unsafe` code inside the single libplctag binding module.

## Build

Requires Rust (the version is pinned in `rust-toolchain.toml`), `cargo-deny`, `cargo-audit`, CMake and LLVM (libclang), because libplctag is built from source. On Windows, the MSVC build tools are also needed; install CMake and LLVM with `winget install Kitware.CMake LLVM.LLVM` and set `LIBCLANG_PATH` to LLVM's `bin` folder if bindgen cannot find it. `cargo xtask ab-server` builds libplctag's test server (bound to 127.0.0.1) for the integration tests; `cargo xtask ci` does this first.

```
cargo xtask ci                                         # every check
cargo run -p lt-gui --release                          # desktop application
cargo run -p lt-gui --release -- --demo --tab tune     # identify and tune a simulated loop
cargo run -p lt-cli -- stream --source sim --seconds 10
cargo run -p lt-cli -- discover --address 192.168.1.10 --path 1,0 --capture capture.txt
cargo run -p lt-cli -- stream --source cip --address 192.168.1.10 --tags ppid:LIC300 --seconds 60
cargo run -p lt-cli -- check-emulator --session session.csv
cargo build --release -p lt-gui --target x86_64-pc-windows-msvc
```

On virtual machines or remote desktops without a usable GPU, add `--software-render`. `cargo run -p lt-gui --release -- --help` lists every option.

## Layout

| Path | Contents |
|---|---|
| `crates/lt-core` | Unit newtypes, time series, loop configuration model |
| `crates/lt-comms` | `ReadOnlySource`, simulated, replay and live CIP sources, the CIP allowlist proxy |
| `crates/lt-sim` | Process models and controller emulation |
| `crates/lt-ident`, `lt-tuning` | Identification and tuning |
| `crates/lt-diag`, `lt-report` | Diagnostics, step-test helpers, event markers and the emulator check; session files and the audit log (reports in M5) |
| `crates/lt-gui`, `crates/lt-cli` | Desktop application and headless tool |
| `xtask` | Guard and build tasks |
| `testdata` | Golden data files and recorded CIP traffic |
