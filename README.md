# LoopAdvisor

A read-only PID loop tuning advisor for Rockwell Logix controllers (ControlLogix and CompactLogix: PID, PIDE and PPID instructions).

LoopAdvisor reads loop data, trends it, diagnoses loop problems, identifies a process model and recommends tuning in the exact units of the Logix instruction in use. The engineer decides on and applies every change in Studio 5000. **The application never writes to a controller.**

> Advisory only. Verify and apply under site MOC.

## Status

Early development. In place:

- M0: scaffold, unit types, simulated and replay data sources, read-only guards.
- M1: process models, Logix PID, PIDE and PPID emulation, model identification, tuning rules, robustness analysis and Logix gain conversion.
- M2: the desktop application on simulations and recorded data, with Trend, Model and Tune screens.

Live controller communications (M3), diagnostics and reports do not exist yet.

## Read-only guarantee

Read-only access is enforced in five layers:

1. **Crate boundary.** Only `lt-comms` may depend on libplctag. `cargo deny` enforces this, and `cargo xtask deny-fixture` proves that the rule fires.
2. **Type boundary.** Data sources implement `ReadOnlySource`, which has read methods only.
3. **Source check.** `cargo xtask check-readonly` fails the build if write functions are named in `lt-comms`, or if any other crate mentions libplctag.
4. **CIP allowlist proxy** (planned, M3). All controller traffic passes through an in-process proxy that forwards only allowlisted read services and drops everything else.
5. **Integration test** (planned, M3). Every read path runs through the proxy against libplctag's test server, and the test asserts that no request outside the allowlist was sent.

## Build

Requires Rust (the version is pinned in `rust-toolchain.toml`), `cargo-deny` and `cargo-audit`. On Windows, the MSVC build tools are also needed.

```
cargo xtask ci                                         # every check
cargo run -p lt-gui --release                          # desktop application
cargo run -p lt-gui --release -- --demo --tab tune     # identify and tune a simulated loop
cargo run -p lt-cli -- stream --source sim --seconds 10
cargo build --release -p lt-gui --target x86_64-pc-windows-msvc
```

On virtual machines or remote desktops without a usable GPU, add `--software-render`. `cargo run -p lt-gui --release -- --help` lists every option.

## Layout

| Path | Contents |
|---|---|
| `crates/lt-core` | Unit newtypes, time series, loop configuration model |
| `crates/lt-comms` | `ReadOnlySource`, simulated and replay sources (live CIP source from M3) |
| `crates/lt-sim` | Process models and controller emulation |
| `crates/lt-ident`, `lt-tuning`, `lt-diag`, `lt-report` | Identification, tuning, diagnostics, reports (later milestones) |
| `crates/lt-gui`, `crates/lt-cli` | Desktop application and headless tool |
| `xtask` | Guard and build tasks |
| `testdata` | Golden data files |
