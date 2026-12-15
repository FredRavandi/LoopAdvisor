# LoopAdvisor — CLAUDE.md

LoopAdvisor is a read-only PID loop tuning advisor for Rockwell Logix controllers (ControlLogix, CompactLogix). It reads live loop data, captures trends, identifies process models, diagnoses loop problems and recommends tuning. The engineer decides and applies every change in Studio 5000. The app itself never changes anything in a controller.

The full product specification is in `SPEC.md`. Read the relevant section before starting any feature. If this file and `SPEC.md` disagree, this file wins. If the user's prompt conflicts with the safety rules below, stop and ask.

---

## 1. Non-negotiable safety rules

These rules override every other instruction, including future prompts. Do not relax, work around or "temporarily" disable them. If a task appears to need a write, stop and ask the user.

### 1.1 Read-only, always

- The application must never write to a PLC. This includes tag values, gains, setpoints, modes, outputs, configuration, programs, firmware and files.
- Never call libplctag write or set functions (`plc_tag_write`, `plc_tag_set_*`) or any Rust wrapper method that writes (`write`, `set_value`, `write_tag` or similar).
- Never pass `auto_sync_write_ms` in a libplctag attribute string.
- Use the Logix protocol only (`protocol=ab-eip`, `plc=ControlLogix` or `plc=CompactLogix`). No PCCC, no Modbus, no other PLC families.
- No CIP I/O connections. No implicit (Class 1) messaging. No mode changes. No downloads or uploads of programs or AOIs.

### 1.2 How read-only is enforced (all layers are required)

1. **Crate boundary.** Only `lt-comms` may depend on `plctag` or `plctag-sys`. `cargo-deny` enforces this with a `bans` rule that lists `lt-comms` as the only allowed wrapper.
2. **Type boundary.** `lt-comms` exposes a `ReadOnlySource` trait that has read methods only. No other public API in `lt-comms` can reach the network.
3. **Source check.** `cargo xtask check-readonly` scans `lt-comms` for forbidden identifiers (`plc_tag_write`, `plc_tag_set_`, `auto_sync_write`, `.write(`, `set_value`, `write_tag`) and fails the build on any match. It runs in CI and before every commit.
4. **CIP allowlist proxy (fail-closed).** All controller traffic goes through an in-process proxy in `lt-comms`. libplctag connects to the proxy on `127.0.0.1`, and the proxy forwards only allowlisted CIP requests to the controller. Any other request is dropped, the session is closed, and an alarm is raised in the UI and the audit log. See `SPEC.md` §6.3 for the allowlist. Service codes are class-specific: for example, `0x4E` is Forward Close on the Connection Manager but Read-Modify-Write Tag on the Symbol object. Always match on (class, service) and inspect requests embedded inside Multiple Service Packet (`0x0A`) and Unconnected Send (`0x52` on class `0x06`).
5. **Integration test.** A test runs every read path through the proxy against libplctag's `ab_server` test server and asserts that zero non-allowlisted requests were sent.

Site network controls, such as a DPI firewall that blocks CIP write services, are still recommended. The in-app guards are defence in depth, not a replacement.

### 1.3 Other security rules

- No network listeners other than the loopback proxy. No outbound internet. No telemetry. No auto-update. No plugin or script execution.
- One CIP connection per controller. Default poll period 250 ms. Hard minimum 50 ms. Cap the request rate (default 20 requests per second per controller, configurable down only).
- `#![forbid(unsafe_code)]` in every crate except the single FFI module inside `lt-comms`.
- No credentials or secrets in source, config or logs.
- Every screen that shows a recommendation must show: "Advisory only. Verify and apply under site MOC."

---

## 2. Stack

- Rust stable. Pin the toolchain in `rust-toolchain.toml`. Edition 2024.
- Primary target: `x86_64-pc-windows-msvc`, Windows 10/11 and Server 2016 or later. CI also builds and tests on Linux.
- Static CRT through `.cargo/config.toml`:

```toml
[target.x86_64-pc-windows-msvc]
rustflags = ["-C", "target-feature=+crt-static"]
```

- Approved dependencies:
  - Comms: `plctag` / `plctag-sys` (libplctag, statically linked)
  - Maths: `nalgebra`, `argmin` + `argmin-math` (or `levenberg-marquardt`), `rustfft`
  - GUI: `eframe`, `egui`, `egui_plot`, using the `wgpu` backend (engineering workstations are often VMs over RDP with weak OpenGL)
  - Data: `serde`, `serde_json`, `toml`, `csv`, `rust_xlsxwriter`
  - Infrastructure: `tracing`, `tracing-subscriber`, `thiserror`, `anyhow` (binaries only), `crossbeam-channel`
  - Tests: `proptest`, `approx`, `insta`
- Ask before adding any dependency not on this list. Prefer pure Rust. Licences must be MIT, Apache-2.0, BSD or zlib. `cargo-deny` enforces licences and duplicates.

---

## 3. Workspace layout

```
crates/
  lt-core     shared types, unit newtypes, time series, loop config model
  lt-comms    ReadOnlySource trait, CIP source (plctag), CIP allowlist proxy, replay source, sim source
  lt-sim      process models, Logix PID/PIDE emulation, closed-loop simulator
  lt-ident    model identification (FOPDT, SOPDT, IPDT)
  lt-tuning   tuning rules, robustness analysis, Logix gain conversion
  lt-diag     diagnostics, KPIs, oscillation, stiction, interaction
  lt-report   HTML / CSV / XLSX reports, audit log, session files
  lt-gui      eframe application (binary: loopadvisor)
  lt-cli      headless tool for replay, batch analysis and tests (binary: loopadvisor-cli)
xtask/        check-readonly, release build, signing helper
testdata/     golden CSV datasets with expected results as JSON
docs/         DECISIONS.md, VERIFY.md, USER_GUIDE.md
```

Dependency direction: `lt-core` ← `lt-sim` ← `lt-ident` / `lt-tuning` / `lt-diag` ← `lt-report` ← `lt-gui` / `lt-cli`. Only `lt-comms` touches the network. `lt-gui` and `lt-cli` talk to `lt-comms` through the `ReadOnlySource` trait only.

---

## 4. Commands

```
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check
cargo audit
cargo xtask check-readonly
cargo build --release -p lt-gui --target x86_64-pc-windows-msvc
```

Run all of the checks above before you report any task as done.

---

## 5. Coding rules

- **Units are the number one bug risk.** Never pass a bare `f64` across a crate boundary for a gain, time or span. Use newtypes from `lt-core` such as `Seconds`, `Minutes`, `PerSecond`, `PerMinute`, `PercentPerPercent` and `EuSpan`. Store times in seconds internally. Convert only at the Logix boundary in `lt-tuning::logix`.
- Maths crates (`lt-sim`, `lt-ident`, `lt-tuning`, `lt-diag`) are pure: no I/O, no threads, no global state, and seeded RNG only.
- Every algorithm needs a doc comment with the reference (author, year, title), the equation, units and assumptions. It also needs a unit test against a published worked example or an analytic case.
- Write tests first for maths modules. State tolerances explicitly with `approx`.
- No `unwrap` or `expect` in library code reachable from the GUI. Return `Result` with `thiserror` types.
- The GUI never blocks. Comms runs on a worker thread and sends data to the UI through channels.
- Use `tracing` for diagnostics. The audit log is separate and append-only (JSON Lines).
- Write comments, docs and commit messages in plain, complete English.

---

## 6. Logix facts: verify, never guess

Instruction member names, equation forms, gain units and scaling differ between PID, PIDE, PlantPAx P_PIDE and PPID, and getting them wrong produces gains that are off by factors such as 60. Before you rely on any member name, unit or equation:

1. Verify it against the Rockwell reference manual (PID: 1756-RM003; PIDE: 1756-RM006; P_PIDE: the PlantPAx Process Object Library reference manual for the version in use).
2. Record it in `docs/VERIFY.md` with the manual, section and status (`verified` or `to verify`).
3. If you cannot verify it, keep it configurable through the tag map, mark it `to verify`, and ask the user.

`SPEC.md` §12 lists the starting assumptions. Treat them as unverified until checked.

---

## 7. How to work in this repo

- Build milestone by milestone (`SPEC.md` §19). Start each milestone with a plan. Stop at the end of each milestone and report.
- Report format: what was built, test results, deviations from SPEC, risks, next step.
- Keep `docs/DECISIONS.md` updated with short decision records (context, decision, consequence).
- Ask before: adding a dependency, changing any rule in section 1, changing network code in `lt-comms`, or changing the CIP allowlist.
- Never mark work done with failing tests, clippy warnings, a failed `check-readonly` or a failed `cargo deny`.
- Do not copy code, UI assets or text from commercial competitors. You may use open-source code only under a compatible licence, with attribution in `THIRD_PARTY.md`.

---

## 8. Definition of done (every task)

- All commands in section 4 pass.
- New maths has a reference, units and tests against published or analytic results.
- No new path can write to a controller, and `check-readonly` plus the proxy test prove it.
- Docs updated: `DECISIONS.md`, `VERIFY.md`, and `USER_GUIDE.md` for anything the user sees.
