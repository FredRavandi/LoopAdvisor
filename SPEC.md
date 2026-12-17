# LoopAdvisor — Product Specification

Version 0.1. `CLAUDE.md` holds the non-negotiable rules and wins over this document on any conflict.

---

## 1. Purpose

LoopAdvisor helps control engineers tune PID loops on live Rockwell Logix controllers without ever writing to the controller. It:

- reads loop data (PV, SP, CV, mode, gains, configuration) at a controlled rate;
- trends and records it;
- diagnoses loop health (oscillation, valve stiction, saturation, noise, configuration errors);
- guides the engineer through a bump test;
- identifies a process model;
- recommends gains in the exact form and units of the Logix instruction in use;
- predicts the closed-loop response of the current and proposed gains;
- verifies the real response after the engineer applies the change;
- produces a report for management of change (MOC).

The engineer applies all changes in Studio 5000 or the HMI. LoopAdvisor is advisory only.

---

## 2. Users and workflow

Users are control engineers, instrument technicians and commissioning engineers.

The workflow is shown as tabs in the UI and is never automated past the "Recommend" step:

1. **Connect.** The user enters the controller IP and path. The app shows a persistent READ-ONLY badge.
2. **Discover.** The app lists the loops in the controller.
3. **Monitor.** Live trend, buffering and event markers.
4. **Diagnose.** Health checks. Mechanical and configuration problems are flagged before any tuning advice.
5. **Test.** Guided bump test. The app gives instructions, and the engineer performs the test.
6. **Model.** Fit, overlay and confidence.
7. **Recommend.** Gain options, simulated responses and robustness metrics.
8. **Apply.** The engineer types the gains into Studio 5000. The app does nothing in this step.
9. **Verify.** The app detects the gain change, captures the response and compares it with the prediction.
10. **Report.** HTML, CSV and XLSX output, plus the audit trail.

---

## 3. Constraints (summary)

- Read-only. See `CLAUDE.md` §1 for the rules and the five enforcement layers.
- A single signed Windows executable with no installer, no runtime dependencies and no admin rights.
- Works offline. No internet access.
- Conservative communication load on the controller.

---

## 4. Target environment

- Windows 10/11 x64 and Windows Server 2016 or later. Windows 7 is not supported, because current Rust toolchains require Windows 10 or later.
- The app often runs on an engineering workstation VM over RDP. Use the `wgpu` backend and test early on a VM with no GPU.
- Controllers: ControlLogix 5570/5580 and CompactLogix 5370/5380/5480.
- ControlLogix 5590 does not support PIDE and uses the PPID instruction instead.
- Site controller mix (stated by the user, 2026-12-15):
  - 1756-L8x (ControlLogix 5580), firmware v34 (most of the site): PID and PIDE.
  - 1756-L8xEP (ControlLogix 5580 Process, PlantPAx), firmware v37: PIDE and PPID.
  - 1756-L9x (ControlLogix 5590), firmware v39: PPID.
- **PPID on the PlantPAx process controllers is the primary tuning target.** PID and PIDE must still be fully supported. PPID is therefore moved from M6 into M1 (emulation and gain conversion) and M3 (discovery and live reads). See `plans/M0-M1-plan.md`.
- Loop types: PID (ladder and structured text), PIDE (function block and structured text), PPID, PlantPAx P_PIDE, and custom loops mapped by the user.

---

## 5. Architecture overview

- The **UI thread** (eframe) renders only. It never performs I/O.
- **Comms worker** threads (one per controller) poll through `ReadOnlySource` and push timestamped samples into a channel.
- The **data store** is an in-memory ring buffer per signal plus a continuous CSV spool to disk per session.
- An **analysis worker** runs identification, diagnostics and simulation off the UI thread and returns results through a channel.
- All maths lives in pure crates (`lt-sim`, `lt-ident`, `lt-tuning`, `lt-diag`), so the same code runs on live, replay and simulated data.

---

## 6. Data sources and communications

### 6.1 `ReadOnlySource` trait

The trait offers only these operations: list loops, read loop configuration, read samples for a set of signals, controller identity and connection status. It has no write methods. Implementations:

| Source | Milestone | Purpose |
|---|---|---|
| `CipSource` | M3 | Live Logix controller through libplctag and the allowlist proxy |
| `ReplaySource` | M0 | Recorded sessions or imported historian CSV |
| `SimSource` | M0 | Built-in simulated plant for demos, training and tests |
| `OpcUaSource` | M6 | An existing OPC UA server at the site |
| `PlcBufferSource` | M6 | Reads an optional PLC-side ring-buffer AOI for fast loops |

### 6.2 CIP source

- Uses libplctag with `protocol=ab-eip` and `plc=ControlLogix` or `plc=CompactLogix`, with the gateway pointed at the local proxy.
- Reads PV, SP, CV and mode for one loop in a single packed request where possible, so the signals are time-aligned.
- Reads gains and configuration on a slower cycle (default every 5 s) to detect changes.
- Uses one connection per controller, a configurable poll period (default 250 ms, minimum 50 ms) and a request-rate cap.
- Backs off on errors (exponential, capped). It never retries faster than the poll period.

### 6.3 CIP allowlist proxy (fail-closed)

The proxy runs inside `lt-comms` on `127.0.0.1` with a random port. libplctag connects to it, and the proxy forwards to the controller.

Allowed EtherNet/IP encapsulation commands: RegisterSession (`0x65`), UnRegisterSession (`0x66`), ListIdentity (`0x63`), ListServices (`0x04`), SendRRData (`0x6F`) and SendUnitData (`0x70`). Everything else is dropped.

Allowed CIP requests, matched on (target, service):

| Target | Service | Rule |
|---|---|---|
| Message Router (class `0x02`) | `0x0A` Multiple Service Packet | Allowed. Inspect every embedded request against this table. |
| Connection Manager (class `0x06`) | `0x52` Unconnected Send | Allowed. Inspect the embedded request against this table. |
| Connection Manager (class `0x06`) | `0x54` Forward Open, `0x5B` Large Forward Open | Allowed only for explicit messaging (transport class 3). Deny class 0 and class 1 I/O connections. |
| Connection Manager (class `0x06`) | `0x4E` Forward Close | Allowed. |
| Symbolic tag path (ANSI extended symbol segment `0x91`) or Symbol object (class `0x6B`) | `0x4C` Read Tag, `0x52` Read Tag Fragmented | Allowed. |
| Symbol object (class `0x6B`) | `0x55` Get Instance Attribute List | Allowed (tag listing). |
| Template object (class `0x6C`) | `0x03` Get Attribute List, `0x4C` Read Template | Allowed (UDT layout). |
| Identity object (class `0x01`) | `0x01` Get Attributes All, `0x0E` Get Attribute Single | Allowed. |
| Anything else | any | Drop the request, close the session, raise an alarm in the UI and the audit log. |

Notes:

- Service codes are class-specific. For example, `0x4E` is Forward Close on the Connection Manager but Read-Modify-Write Tag on Symbol objects, and `0x52` is Unconnected Send on the Connection Manager but Read Tag Fragmented on tags. Never match on the service code alone.
- Write Tag (`0x4D`), Read-Modify-Write Tag (`0x4E` on tags) and Write Tag Fragmented (`0x53`) must be rejected by the proxy test.
- Verify every code against the ODVA CIP specification, Rockwell publication 1756-PM020 (Logix 5000 Data Access) and libplctag's actual traffic. Record the results in `docs/VERIFY.md`.
- Unknown or unparseable traffic is denied (fail-closed).
- Tests: a recorded-traffic test from libplctag reads, an injected-write test that must be dropped and must raise the alarm, and fuzz tests on the parser.

### 6.4 Replay source and file format

A session is two files:

- `<session>.csv` has columns `t_s` (seconds from session start), `utc` (ISO 8601), then `<loop>.pv`, `<loop>.sp`, `<loop>.cv`, `<loop>.mode`, `<loop>.pgain` and so on, plus any extra tags.
- `<session>.meta.json` holds the app version and SHA, controller identity, loop configuration snapshots (spans, limits, form, units), the poll period and timing statistics.

Simple import: a CSV with `time, pv, sp, cv` columns (for example, a historian export). The user enters spans and the loop type. Warn the user that historian compression distorts identification data.

Replay supports variable speed, pause and seeking.

### 6.5 Simulation source

- Process models: FOPDT, SOPDT, IPDT and IPDT with lag.
- Non-idealities: measurement noise (white and filtered), valve stiction (data-driven two-parameter model of Choudhury, Thornhill and Shah), deadband, PV quantization, sensor lag, and load disturbances (step, ramp, sine).
- The controller is the emulated Logix instruction (§12.4), so simulated CV behaves like the real instruction.
- Scenarios are defined in TOML. Ship at least six: flow loop with stiction, slow temperature loop, level (integrating) loop, noisy pressure loop, cascade (flow inside level), and an oscillating loop caused by an external disturbance.

### 6.6 Later sources (M6)

- **OPC UA:** subscription at raw rate (no historian). It still uses the read-only trait.
- **PLC buffer AOI:** LoopAdvisor ships an `.L5X` AOI that the engineer imports and downloads themselves, under their own MOC. It samples PV, SP and CV into a double-buffered array at loop rate, with a sequence counter. LoopAdvisor only reads the buffer. This supports fast loops when CIP polling jitter is too high.

### 6.7 Sampling and timing

- Timestamp each sample at the midpoint between request send and response receipt, using a monotonic clock. Log the round-trip time.
- Show jitter statistics live: mean, p95 and maximum of dt.
- Once a model exists, warn if the sample period is too coarse. Default rule: dt ≤ θ/4 and dt ≤ τ/10 (configurable).
- Read PIDE `DeltaT` (to verify) to learn the actual execution period. For PID, read `.UPD`.
- For identification, resample to a uniform grid and record that resampling was done.

---

## 7. Loop discovery and configuration

- Read controller identity: name, catalogue number, firmware revision.
- List controller-scope and program-scope tags, and classify them:
  - `PID` → PID instruction loop
  - `PID_ENHANCED` → PIDE loop
  - P_PIDE AOI instances (AOI type name is configurable)
  - PPID (later)
  - Custom loops defined by a user tag map
- Discovery is a throttled, one-off operation. Cache the results in the session file.
- **Tag maps** (TOML) map logical signals (pv, sp, cv, cv_eu, mode bits, gains, form, action, spans, limits, update time) to member paths. Built-in maps exist for PID and PIDE. The P_PIDE map ships with every entry marked "to verify". Users can override any entry and can define custom loops built from arbitrary tags.

Example:

```toml
[loops.FIC101]
kind = "PIDE"
tag  = "FIC101"          # PIDE tag; member names from the built-in PIDE map

[loops.LIC200]
kind = "custom"
pv   = "Program:Tank.LT200_Scaled"
sp   = "Program:Tank.LIC200_SP"
cv   = "Program:Tank.LIC200_Out"
pv_span = [0.0, 100.0]   # %
cv_span = [0.0, 100.0]   # %
form    = "dependent"
gains   = { kc = "Program:Tank.LIC200_Kc", ti_min = "Program:Tank.LIC200_Ti", td_min = "Program:Tank.LIC200_Td" }
```

---

## 8. Live trend and capture

- Multi-pen trend of PV, SP and CV, with a toggle between engineering units and %. Separate axes, a mode strip, and up to 8 extra tags such as disturbance variables.
- In-memory buffer (default 8 hours, configurable) plus a continuous CSV spool.
- Pan, zoom, pause and resume, autoscale or manual scale, two cursors with Δt, ΔPV and ΔCV readouts, and annotations.
- Automatic event markers: CV step in Manual, SP step, mode change, gain or configuration change, comms gap.
- Select a time window and send it to Model, Diagnose or Export (CSV and PNG).
- Multi-loop view: stacked trends with linked time axes (for cascade pairs and interacting loops).
- Live statistics panel: current error, noise band, CV at limit, time in Auto.

---

## 9. Diagnostics (loop health)

Every check returns `DiagResult { id, status: Ok | Warn | Fail | Unknown, metrics, confidence, explanation, recommended_action, reference }`. All thresholds are configurable. Each explanation is written in plain English with the evidence behind it.

| Check | Method | Reference |
|---|---|---|
| Data quality | Sample period vs dynamics, jitter, gaps, flatlines, PV quantization | — |
| Mode usage | % of time in Auto/normal mode, manual periods | — |
| CV saturation and windup | % of time at limits, windup episodes | — |
| Oscillation detection | Load-disturbance IAE detector; ACF period and regularity index | Hägglund 1995; Thornhill, Huang and Zhang 2003 |
| Oscillation source hint | Guidance: if the oscillation persists in Manual, the source is external | — |
| Valve stiction / nonlinearity | Horch cross-correlation test (self-regulating loops) and its integrating-loop variant; PV–CV phase plot shape; bicoherence nonlinearity indices (M4+) | Horch 1999; Choudhury, Shah and Thornhill 2008 |
| Noise | Noise band and power spectrum, with PV filter and derivative advice | — |
| Performance | IAE, error standard deviation, overshoot and settling per SP change, Harris index (minimum-variance benchmark using the identified dead time) | Harris 1989 |
| Valve travel | Total CV travel and reversals per hour (wear indicator) | — |
| Configuration sanity | Update time vs task rate, derivative on error with SP steps (kick), wrong action, zero integral, CV limits, deadband, PV filter vs dynamics | — |
| Interaction | Cross-correlation and common-oscillation-frequency clustering across the trended loops, ranking likely sources | Thornhill and Horch 2007 |
| Health score | 0–100 per loop. A ranked list across loops, weighted by oscillation significance (variability × frequency of the problem) | — |

**Gate rule:** if stiction, saturation or data quality is `Fail`, the Recommend tab shows a "Fix this first" banner with the evidence. Tuning results stay visible but are marked "not recommended until resolved".

---

## 10. Guided step test

- Pre-test checklist that the engineer must tick: operators informed, permit in place, interlocks and limits checked, process steady, safe CV range confirmed. LoopAdvisor never changes the mode or the CV.
- **Open-loop test (Manual):** the app suggests the step size (default 3–10% of CV span, and large enough that the PV change is at least 5× the noise band), the direction and the expected wait time. It recommends an up-down doublet to check linearity and stiction.
- **Closed-loop test (Auto):** an SP step option for loops that cannot go to Manual. Identification then uses the known controller (§11).
- Auto-detects the test start from the CV or SP change. Captures a pre-step baseline. Detects steady state with the Cao–Rhinehart R-statistic and suggests when the test can end.
- Supports multiple tests per loop and compares the models. Warns of nonlinearity if the process gain differs by more than ±25% between tests or operating points (configurable), and suggests gain scheduling or tuning for the worst case.

---

## 11. Identification

Models: FOPDT, SOPDT (overdamped, with optional lead), IPDT, and IPDT with lag.

Methods:

1. **Primary: simulation-error fit.** Simulate the model driven by the actual recorded CV, not an ideal step, so ramps, multiple steps and imperfect tests work. Fit the parameters by nonlinear least squares (Levenberg–Marquardt). Handle dead time by a grid search over θ (with fractional-sample interpolation) wrapped around the continuous-parameter fit.
2. **Non-steady-state start.** Include initial-condition and linear-drift terms so the data does not need to start at steady state.
3. **Closed-loop data.** Simulate the loop with the emulated Logix controller (known gains read from the PLC) and the recorded SP, and fit the process parameters to the recorded PV and CV.
4. **Graphical cross-checks**, shown in the report: two-point (28.3% / 63.2%), Sundaresan–Krishnaswamy (35.3% / 85.3%) and the tangent method.

Outputs:

- Parameters with 95% confidence intervals from the Jacobian.
- Fit quality: NRMSE and R², plus a residual plot.
- Model choice by AIC or BIC, with a bias towards the simpler model.
- Warnings: insufficient excitation, PV not settled, CV saturated during the test, θ smaller than the sample period, poor fit. If the fit is poor, no tuning recommendation is produced.
- Process gain is reported in both EU/EU and %/% (span-normalised). Times are reported in seconds and minutes.
- The engineer can edit K, τ and θ manually with a live overlay.

**Acceptance (M1):** on 100 seeded simulated FOPDT cases with 2% noise, identification recovers K within ±5%, τ within ±10% and θ within ±1 sample in at least 95% of cases. There is an equivalent test for IPDT.

---

## 12. Logix instruction model and gain conversion

**Everything in §12.3 is a starting assumption and must be verified** (`CLAUDE.md` §6) before it is used for recommendations.

### 12.1 Canonical internal form

Internally, the controller is the ideal (ISA standard) form:

`u = Kc · [ e + (1/Ti)·∫e dt + Td · de/dt ]`

with an optional derivative filter. Kc is in %/% (span-normalised), and Ti and Td are in seconds. All tuning rules output this form. Series-form results (for example, SIMC PID) are converted to the ideal form:

`Kc' = Kc·(1 + Td/Ti)`, `Ti' = Ti + Td`, `Td' = Ti·Td/(Ti + Td)`

### 12.2 Span normalisation

Process gain in %/%:

`K_% = K_EU × (CV span in EU) / (PV span in EU)`

Use the instruction's own scaling members for the spans. Round-trip tests are required for every conversion.

### 12.3 Starting assumptions (TO VERIFY)

| Instruction | Assumption |
|---|---|
| PID | Gains in `.KP`, `.KI`, `.KD`. Control bits in `.CTL`, including the equation form (independent or dependent), control action, derivative of error vs PV, software manual and manual mode. Scaling in `.MAXS` / `.MINS`, output limits in `.MAXO` / `.MINO`, update time in `.UPD` (s), deadband in `.DB`. Units: independent form KP unitless, KI 1/s, KD s; dependent form KP = Kc unitless, KI = Ti in min, KD = Td in min. Positional vs velocity algorithm: to verify. Reference: 1756-RM003. |
| PIDE | `PV`, `SP`, `CV` (%), `CVEU`, `PVEUMax` / `PVEUMin`, `CVEUMax` / `CVEUMin`, `PGain`, `IGain`, `DGain`, `DependIndependent`, `ControlAction`, `PVEProportional`, `PVEDerivative`, `CVHLimit` / `CVLLimit`, `CVROCLimit`, `ZCDeadband`, `DeltaT`, and mode outputs (`Auto`, `Manual`, `CasRat`, `Override`, `Hand`, `ProgOper`). Velocity form. Independent form: PGain unitless (%/%), IGain 1/min, DGain min. The meaning of IGain and DGain in dependent form must be verified. Reference: 1756-RM006. |
| P_PIDE | PlantPAx wrapper around PIDE. Member names depend on the library version, so it is supported only through the tag map, with every entry marked "to verify". |
| PPID | Replacement for PIDE on ControlLogix 5590 and 5580 Process controllers. Primary site target (M1 emulation and conversion, M3 live). CV-side values are believed to be in CVEU rather than %. Everything to verify against 1756-RM100. |

### 12.4 Instruction emulation

Implement discrete emulations of PID and PIDE, including: equation form, control action, derivative source (PV or error), derivative smoothing, deadband and zero-crossing, CV limits and anti-windup behaviour, CV rate limit, span scaling, bias handling and execution period.

**Acceptance (M3/M4):** with recorded live PV, SP and mode and the known gains, the emulator must reproduce the recorded CV (NRMSE < 2%, configurable). This is the main proof that the conversions and emulation are right.

### 12.5 Output to the engineer

Show the exact assignments to type, with the old value, new value and units, for example:

```
FIC101.PGain  0.62  ->  0.85   (%/%)
FIC101.IGain  1.80  ->  2.40   (1/min)
FIC101.DGain  0.00  ->  0.00   (min)
```

A copy-to-clipboard button is allowed. It does not write anything to the controller.

---

## 13. Tuning rules

All rules are in `lt-tuning`. Each has a reference, units and a test against a published example. Formulas below use process gain K (%/%), time constant τ, dead time θ, integrating gain Ki (%PV per second per %CV), and closed-loop time constant λ or τc.

### 13.1 Self-regulating processes (FOPDT / SOPDT)

- **Lambda (IMC) PI:** `Kc = τ / (K·(λ + θ))`, `Ti = τ`
- **IMC PID** (Rivera, Morari and Skogestad 1986): `Kc = (2τ + θ) / (K·(2λ + θ))`, `Ti = τ + θ/2`, `Td = τθ / (2τ + θ)`
- **SIMC** (Skogestad 2003): PI `Kc = τ1 / (K·(τc + θ))`, `Ti = min(τ1, 4·(τc + θ))`. For SOPDT, PID in series form with `Td = τ2`. Default `τc = θ`.
- **AMIGO PI** (Åström and Hägglund 2006): `Kc = 0.15/K + (0.35 − θτ/(θ + τ)²)·τ/(K·θ)`, `Ti = 0.35θ + 13θτ² / (τ² + 12θτ + 7θ²)`
- **AMIGO PID** (Åström and Hägglund 2006): `Kc = (1/K)·(0.2 + 0.45·τ/θ)`, `Ti = θ·(0.4θ + 0.8τ) / (θ + 0.1τ)`, `Td = 0.5θτ / (0.3θ + τ)`
- **Cohen–Coon** PI and PID: implement from the cited source.
- **ITAE** (setpoint and disturbance variants): implement from the published correlation tables and test against those tables.
- **Ziegler–Nichols** (reaction curve) and **Tyreus–Luyben**: reference only, labelled "aggressive" in the UI and never the default.

### 13.2 Integrating processes (IPDT, e.g. level)

- **Lambda integrating PI:** `Kc = (2λ + θ) / (Ki·(λ + θ)²)`, `Ti = 2λ + θ`
- **SIMC integrating PI:** `Kc = 1 / (Ki·(τc + θ))`, `Ti = 4·(τc + θ)`
- **Averaging level mode:** the user enters the maximum allowed level deviation and the expected flow step. The tool solves for λ by closed-loop simulation.

### 13.3 Speed presets

The UI offers three presets, Slow, Medium and Fast (the usual convention for autotuner results), plus a continuous slider on λ or τc. Defaults, all configurable:

- Self-regulating Lambda: Slow λ = 3τ, Medium λ = τ, Fast λ = max(θ, τ/3). Never allow λ < θ without a warning.
- Integrating Lambda: Slow λ = 6θ, Medium λ = 3θ, Fast λ = 1.5θ.

Validate the defaults in M1 against simulation and the robustness limits in §13.4. Adjust them if the limits are not met, and record the change in `DECISIONS.md`.

### 13.4 Robustness and policy

- Compute the maximum sensitivity Ms, gain margin, phase margin and bandwidth for every proposal. The loop model must include the sample/update period (ZOH), dead time and PV filter.
- Defaults: warn if Ms > 2.0, GM < 2 or PM < 30°. A proposal that violates any limit cannot carry the "recommended" badge.
- Derivative is off by default (PI). Suggest PID only when θ/τ and the noise level justify it, and then always with a derivative filter.
- Noise: suggest a PV filter time constant that is small relative to θ and τ, and show its effect in the simulation.
- **Cascade:** tune the inner loop first. Identify the outer loop with the inner loop in Auto. Warn if the inner loop's closed-loop speed is less than 3–5× that of the outer loop.
- **Gain scheduling hint:** offered when models differ across operating points (§10).
- **Feedforward advisor:** static gain plus lead-lag plus dead time from a disturbance model (M6).

---

## 14. Simulation, what-if and robustness

- Closed-loop simulation of the identified model with the emulated Logix instruction: SP step and load step (input disturbance), with noise and CV limits.
- Overlay of current gains, each proposal and the engineer's manual what-if gains.
- Metrics: rise time, overshoot, settling time (±2% band, configurable), IAE for SP and load, maximum CV move, total CV travel, Ms, GM, PM and bandwidth.
- **Robustness envelope:** run the simulation across model errors (default K ±25%, τ ±25%, θ ±50%) and show the spread.

---

## 15. Verify after change

- Detect gain changes from the slow configuration read.
- Prompt the engineer to make a small SP step or wait for a natural disturbance. Capture the response.
- Compare the actual response with the prediction (NRMSE) and give a verdict: as predicted, faster or slower than predicted, or model mismatch with suggested next steps.
- Compare KPIs before and after the change.

---

## 16. Reports, audit log and sessions

- **Report:** a self-contained HTML file with embedded SVG plots, plus an optional XLSX (`rust_xlsxwriter`) and CSV data.
- **Report contents:** loop ID, controller identity and firmware, configuration snapshot, diagnostics, test data, model fit, rules considered, chosen recommendation, simulations, applied gains (as detected), verification result, engineer name, timestamps, app version and SHA-256 of the executable.
- **Audit log:** append-only JSON Lines recording session start and end, Windows user, controller IP and path, tags read, poll settings, exports and proxy alarms.
- **Session file:** saves everything needed to reopen the analysis offline.

---

## 17. GUI (eframe / egui, `wgpu` backend)

- **Top bar:** connection status, controller identity, a persistent green READ-ONLY badge, comms jitter, and the proxy alarm indicator.
- **Left panel:** loop browser with type, mode, health score and a search box.
- **Tabs:**
  - **Trend:** see §8.
  - **Health:** diagnostics table, PV–CV phase plot, spectrum, ACF, ranked loop list.
  - **Test:** checklist, live instructions, capture state, steady-state indicator.
  - **Model:** measured vs model overlay, residuals, parameters with confidence intervals, model selector, manual edit.
  - **Tune:** rule selector, Slow/Medium/Fast presets plus slider, current vs proposed table in exact Logix fields, simulated SP and load responses, metrics, robustness envelope, and a "Why?" panel with the formula and reference for each number.
  - **Verify:** predicted vs actual response and verdict.
  - **Report:** preview and export.
  - **Help (M7):** all help text, with screenshots and click paths. It replaces the explanatory text on the other tabs. It is an eighth tab, with a "? Help on this tab" button on each working tab and F1 (DECISIONS D-049).
- Dark and light themes, high-DPI support, keyboard shortcuts, and a toggle between EU and % units.
- The advisory disclaimer is visible on Tune, Verify and Report.
- `loopadvisor-cli` provides headless replay, batch diagnostics and report generation, for CI and offline studies.

---

## 18. Feature origins and differentiators

Concepts come from published literature and common engineering practice. Never copy code, UI assets, text or proprietary algorithms from any product.

| Feature | Milestone |
|---|---|
| Slow / medium / fast gain sets, model display (gain, time constant, dead time), accuracy estimate | M1/M2 |
| Network scan to find PID loops and read their controller-specific details | M3 |
| Modelling of noisy, oscillatory and non-steady-state data | M1 |
| Several loops at once (cascade and interacting loops) | M4 |
| Automatic session reports | M5 |
| Monitoring KPIs that separate mechanical, tuning and interaction issues, with root cause and corrective suggestions | M4 |
| Oscillation significance ranking across loops | M4 |
| Plant-wide disturbance and common-oscillation analysis | M4 |
| Harris index, stiction and nonlinearity diagnostics | M4 |
| Logger → tuner → simulator → process emulator flow | M2 |
| Rule library for self-regulating and integrating processes | M1 |

**Differentiators:**

1. A provable read-only guarantee (five layers, including the fail-closed CIP proxy).
2. Exact Logix gain conversion, validated by reproducing recorded CV.
3. The stiction and mechanical gate before any tuning advice.
4. Predicted-vs-actual verification after every change.
5. A single signed executable that is easy to approve under application whitelisting.

---

## 19. Milestones and acceptance criteria

Stop at the end of each milestone and report (`CLAUDE.md` §7).

**M0 — Scaffold and guards**
- Workspace, toolchain pin, CI (fmt, clippy, tests, deny, audit, check-readonly), and `.cargo/config.toml`.
- `lt-core` unit newtypes and time series.
- `ReadOnlySource` trait, `SimSource` with basic FOPDT and emulated PI, `ReplaySource`, and a CLI that streams samples.
- Acceptance: all checks green; `check-readonly` catches a planted forbidden call in a test fixture; a `cargo-deny` test shows that a crate other than `lt-comms` cannot depend on `plctag`.

**M1 — Core maths (no GUI)**
- Identification (§11), tuning rules (§13), PID and PIDE emulation and conversions (§12, using a configurable map where facts are unverified), closed-loop simulation and metrics (§14), Ms / GM / PM.
- Acceptance: the identification criteria in §11; every rule matches its published example within the stated tolerance; conversions round-trip within 1e-9; the simulator matches analytic first-order responses; `docs/VERIFY.md` lists every Logix assumption.

**M2 — GUI on simulation and replay**
- Trend, capture, Model, Tune, what-if and the robustness envelope. Scenario picker for the simulation.
- Acceptance: runs smoothly with 10 loops at 250 ms on a Windows VM over RDP with no GPU; the UI thread never blocks.

**M3 — Live read-only comms**
- CIP allowlist proxy, `CipSource`, discovery, configuration read, polling, jitter statistics, event detection.
- Acceptance: integration tests against libplctag `ab_server`; the injected-write test is dropped and raises an alarm; parser fuzz test; emulator-vs-recorded-CV check on one real dataset supplied by the user.

**M4 — Diagnostics and multi-loop**
- All of §9, the guided test (§10), the health ranking, interaction analysis and cascade support.
- Acceptance: each diagnostic detects its fault in the matching simulation scenario and stays quiet on the clean scenario.

**M5 — Verify, report, package**
- §15 and §16, user guide, release build, code signing via `cargo xtask release`, and a published SHA-256.
- Acceptance: end-to-end run on a simulation scenario produces a complete report; the signed executable runs as a standard user on a clean Windows VM.

**M6 — Later**
- OPC UA source, PLC buffer AOI (`.L5X`), verified P_PIDE maps, feedforward advisor. (PPID moved to M1/M3 on 2026-12-15.) These are independent items with different blockers: see `plans/M6-plan.md`.

**M7 — Help tab** (added 2026-12-17)
- A Help tab that anyone using the app can read: what the app does, the steps to follow, screenshots and click paths. All help text moves there and is removed from the other tabs. The safety statements that CLAUDE.md §1.3 requires on every screen stay where they are.
- One Markdown source feeds both the in-app Help and the user guide.
- Acceptance: every tab has a Help section reachable from the tab; screenshots are generated from the application by a `cargo xtask` step; no working tab carries more than a one-line prompt of explanatory text.

---

## 20. Out of scope

- Any write to a controller, including "just this once" modes.
- Relay or other autotuning that needs the tool to move the CV.
- Adaptive or continuous automatic retuning.
- Model predictive control.
- Cloud features, licence servers, telemetry, auto-update.
- Changing loop modes, downloading AOIs or programs.

---

## 21. Open questions for the user

1. Which controller families and firmware versions are on site?
2. What is the loop mix: PID, PIDE, P_PIDE (and which PlantPAx version), custom AOIs? Are there any 5590 controllers (PPID)?
3. What is the target PC: OS version, VM over RDP, GPU, application whitelisting product, standard user rights?
4. Is direct CIP from the engineering workstation allowed, or must data come through OPC UA?
5. What are the fastest loops (flow, pressure) and their task periods?
6. Is a code-signing certificate available?
7. What report format does site MOC require?

---

## 22. References (verify citations when implementing)

- Rockwell Automation, 1756-RM003, Logix 5000 Controllers General Instructions (PID).
- Rockwell Automation, 1756-RM006, Logix 5000 Controllers Process Control and Drives Instructions (PIDE).
- Rockwell Automation, 1756-PM020, Logix 5000 Controllers Data Access.
- Rockwell Automation, PlantPAx Process Object Library reference manual (version in use).
- ODVA, The CIP Networks Library, Volume 1 (CIP) and Volume 2 (EtherNet/IP).
- Åström, K. J. and Hägglund, T. (2006). Advanced PID Control. ISA.
- Skogestad, S. (2003). Simple analytic rules for model reduction and PID controller tuning. Journal of Process Control 13, 291–309.
- Rivera, D. E., Morari, M. and Skogestad, S. (1986). Internal model control. 4. PID controller design. Ind. Eng. Chem. Process Des. Dev. 25, 252–265.
- Cohen, G. H. and Coon, G. A. (1953). Theoretical consideration of retarded control. Trans. ASME 75, 827–834.
- Ziegler, J. G. and Nichols, N. B. (1942). Optimum settings for automatic controllers. Trans. ASME 64, 759–768.
- Harris, T. J. (1989). Assessment of control loop performance. Can. J. Chem. Eng. 67, 856–861.
- Hägglund, T. (1995). A control-loop performance monitor. Control Engineering Practice 3(11), 1543–1551.
- Horch, A. (1999). A simple method for detection of stiction in control valves. Control Engineering Practice 7(10), 1221–1231.
- Choudhury, M. A. A. S., Shah, S. L. and Thornhill, N. F. (2008). Diagnosis of Process Nonlinearities and Valve Stiction. Springer.
- Thornhill, N. F., Huang, B. and Zhang, H. (2003). Detection of multiple oscillations in control loops. Journal of Process Control 13, 91–100.
- Thornhill, N. F. and Horch, A. (2007). Advances and new directions in plant-wide disturbance detection and diagnosis. Control Engineering Practice 15, 1196–1206.
- Cao, S. and Rhinehart, R. R. (1995). An efficient method for on-line identification of steady state. Journal of Process Control 5(6), 363–374.
- Sundaresan, K. R. and Krishnaswamy, P. R. (1978). Estimation of time delay, time constant parameters in time, frequency, and Laplace domains. Can. J. Chem. Eng. 56, 257–262.
