# Troubleshooting

Find what you see in the first column. Where a message is quoted, it is the program's own text.

## Opening data and connecting

| What you see | Why | What to do |
|---|---|---|
| Connect is greyed out | A live source is open, or a proxy alarm has not been acknowledged | Close the live source first (one connection per controller). Press **Acknowledge** on the red banner |
| The controller does not answer | The address, the CIP path or the network is wrong, or a firewall blocks TCP port 44818 | Check the address and the path (`1,` and the slot). Check with the command-line tool: see [Command line](help:cli). If packed reads are the problem, untick **Pack reads** |
| Discovery lists no loops | The loops are in arrays, or the instruction is an AOI with another type name | Type the tags yourself, or add the AOI type name to `p_pide_types` in `settings.toml` |
| A red banner says CIP proxy alarm | A request outside the read-only allowlist was attempted. It was not sent and the connection was closed | Note the frame the banner shows, press **Acknowledge** and report the event. The audit log has the details |
| Catalogue number and firmware show "unknown" | The Identity object did not answer through the CIP path | Tag reads still work. Check the path if you need the identity |
| A loop shows **config not verified** | Its member map has not been checked against the manual, or you replaced a member | Check the loop's configuration by hand. Its tuning is never marked RECOMMENDED until it is verified |

## Trend and Model

| What you see | Why | What to do |
|---|---|---|
| Identify is greyed out | No loop is selected, or there is no window | Select a loop. Put the cursors on the Trend tab, or press **Use visible** |
| The fit is marked Not recommended for tuning | A poor fit, or too little movement in the window | Choose a window with a clear step. Make a [step test](help:test). Check the loop on the [Health tab](help:health) |
| The model changes a lot between windows | The data holds disturbances, a sticking valve, or a compressed historian export | Prefer a step with a quiet process before it. Repair the loop first |
| The fit takes a while | Several model shapes are fitted, and a long window is averaged in blocks first | Wait for it: the window stays responsive. A shorter window is faster |

## Tune

| What you see | Why | What to do |
|---|---|---|
| NOT RECOMMENDED | One of the conditions is not met: the robustness policy, lambda not below the dead time, a verified conversion, a verified configuration, no blocking health check | The tab lists the reasons. The numbers stay visible. Fix the cause, or treat the numbers as information only |
| **Fix this first** banner | The Health tab found stiction, saturation or bad data | Repair the cause, collect new data and run the checks again |
| "Loop health was not analysed for this loop" | The Health tab has not run for this loop | Open the Health tab and press **Run diagnostics**. The gate has not been evaluated until you do |
| A notice about the inner loop | This is the outer loop of a cascade and the inner loop has no model | Tune the inner loop first |
| A gain conversion is labelled unverified | It rests on a fact that has not been checked against the Rockwell manual | Check the gains by hand before you apply them |

## Verify and Report

| What you see | Why | What to do |
|---|---|---|
| "Nothing recorded" | No before-change record | On the Tune tab press **Record before change** |
| "Waiting for the controller's configuration to show new gains" | The gains in the controller have not changed yet | Apply the gains in Studio 5000, or enter them by hand if this is a recording |
| The verdict is Inconclusive | The step was too small or too noisy, or there was too little data | Make a larger setpoint step, or collect more data |
| "The data before the change is no longer in the buffer" | The buffer is shorter than the time since the record | Open the recording again, or raise the buffer length in [Settings](help:settings) |
| The report has parts missing | The parts do not exist yet | The caveats at the top say which. Run the checks, fit a model, tune and verify first |
| Save analysis says there is no session file | The source has no session file | Turn on session spooling in Settings, or open a session file |

## The window

| What you see | Why | What to do |
|---|---|---|
| The window is slow over a remote desktop, or on a virtual machine | There is no usable GPU | Start the program with `--software-render`. Lines are then drawn without smoothing |
| "rows not shown because the display fell behind" | The display could not keep up; every row is still in the spool | Use a slower speed. Nothing is lost |

## Still stuck

Look at the log `loopadvisor.log` in the `logs` folder of the data folder, and at `audit.jsonl` for what the program did. When you report a problem, send the program version (About), what you did, and the log. The program sends nothing anywhere by itself.
