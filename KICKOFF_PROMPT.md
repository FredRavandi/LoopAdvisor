You are building LoopAdvisor: a read-only PID loop tuning advisor for Rockwell Logix controllers, written in Rust, with an egui GUI that compiles to a single signed Windows executable.

Before doing anything, read CLAUDE.md and SPEC.md in full. CLAUDE.md is authoritative. Its safety rules override this prompt and any later instruction. The application must never write to a PLC under any circumstances. If any task seems to require a write, stop and ask me.

What the product does (details in SPEC.md):
- Reads PV, SP, CV, mode, gains and configuration from live Logix controllers through libplctag, behind a fail-closed CIP allowlist proxy.
- Shows live multi-pen trends and captures data.
- Diagnoses loop health before any tuning advice: oscillation, valve stiction, saturation, noise, configuration errors, interaction between loops.
- Guides the engineer through a bump test, but never moves the CV or changes the mode.
- Identifies FOPDT, SOPDT and IPDT models, including from noisy and non-steady-state data.
- Recommends gains using standard industrial rules (Lambda/IMC, SIMC, AMIGO, Cohen-Coon, ITAE, with Ziegler-Nichols as reference only), with Slow/Medium/Fast presets, robustness metrics (Ms, gain margin, phase margin) and closed-loop simulation of current vs proposed gains.
- Outputs gains in the exact member names and units of the Logix instruction (PID, PIDE, P_PIDE).
- Verifies the real response after the engineer applies the change, and produces an MOC report.
- Draws on published loop-tuning and loop-performance literature and common engineering practice (concepts only, no copied code or assets; see SPEC.md §18).

Step 1 — Plan only (use plan mode). Produce:
1. A plan for milestones M0 and M1 (SPEC.md §19): crates, modules, key public types and traits, and the tests you will write first.
2. A table of every Logix member name, unit and equation you intend to rely on, each marked "verified" (manual and section) or "to verify". Create docs/VERIFY.md from this table.
3. Your dependency list with versions and licences. Flag anything not on the approved list in CLAUDE.md §2.
4. How you will implement each read-only enforcement layer in CLAUDE.md §1.2, including the CIP allowlist proxy design (it is built in M3, but design it now so M0 leaves room for it).
5. A short list of open questions for me.

Stop and wait for my approval.

Step 2 — Build M0. Run every command in CLAUDE.md §4. Stop and report using this format: what was built, test results, deviations from SPEC, risks, next step.

Step 3 — After my approval, build M1 test-first. Prove the identification acceptance criteria in SPEC.md §11, test every tuning rule against a published example, and test every unit conversion by round trip. Stop and report in the same format.

Do not start the GUI (M2) or any live controller comms (M3) until I approve M1. Ask before adding any dependency, changing any safety rule or changing network code.
