# Health tab

The Health tab checks every loop in the source and ranks them, worst first. Tuning cannot repair a sticking valve, a saturated output or bad data, so check the health before you tune.

> **Advisory only. Verify and apply under site MOC.** The checks report evidence and a confidence. They do not prove a cause.

![The Health tab with the ranked loops, the results and the plots](health)

## When it runs

The tab analyses the last four hours of the buffer, or the A–B selection of the Trend tab. It runs once when you first open the tab; the Tune tab starts it too, because its gate needs the result. Press **Run diagnostics** to run it again. On a live source it runs again every 60 seconds; untick **Refresh every 60 s** to stop that.

Some checks need a long record. The stiction and nonlinearity checks need about two hours of data. A check that cannot run says so, and shows **Unknown**, instead of passing.

## Loops, worst first

The list ranks the loops by health score, from 0 to 100, with each loop's Warn and Fail findings. A red **FIX THIS FIRST** marks a loop where stiction, saturation or data quality failed. Click a loop to see its evidence. Loops that oscillate at the same period are grouped, with the likely source first. A cascade pair is shown with its two scores; tune the inner loop first.

The score is our own formula: each Fail costs the weight of the check and each Warn half of it. It puts the loops in order. It is not a grade.

## Results

One row for each check:

| Check | What it looks for |
|---|---|
| Data quality | The sample period against the process speed, jitter, gaps, flat lines (frozen values) and a coarsely quantised PV |
| Mode usage | The time in each mode, and the periods in manual |
| CV saturation and windup | The time the output spends at a limit in automatic, and windup: the output held at a limit while the error keeps pushing it further |
| Oscillation | A regular cycle in the control error |
| Oscillation source | Whether an oscillation persists in manual, which points outside the loop, or stops, which points to the loop itself. It needs a manual period of at least three cycles |
| Valve stiction | The shape of the PV and the control error, and signs of nonlinearity, that point to a sticking valve |
| Noise | The noise on the PV and the part of it that reaches the output |
| Performance | The size of the error, overshoot and settling after setpoint steps, and the Harris index when a model gives the dead time |
| Valve travel | How far the output moves, and how often it changes direction, per hour |
| Configuration | The update period against the process speed, derivative kick, a wrong action, no integral action and narrow CV limits |
| Cascade | For an inner loop: whether it runs in cascade, whether it is fast enough for its outer loop, and whether the outer loop winds up while the inner output is at a limit |
| Interaction | Loops whose main oscillations share a period, and the likely source of each group |

Each row shows its status (OK, Warn, Fail or Unknown), the evidence in words and what to do next. Hover over the name for the measured values, the confidence and the literature reference. Some of those references have not been checked against the originals; the report lists them.

## Plots

- **PV against CV** during automatic control. A parallelogram, or a rectangle with sharp corners, suggests a sticking valve. An ellipse is typical of a linear oscillation. The plot is shown, not classified.
- **The spectrum of the control error.** A clear peak marks an oscillation.
- **The autocorrelation.** Regular zero crossings mean a regular oscillation.

## The gate

A Fail of stiction, saturation or data quality blocks tuning: the Tune tab shows a **Fix this first** banner and does not mark the proposal RECOMMENDED. Repair the cause (the valve, the limits or the data), collect new data and run the checks again.

The thresholds are in `settings.toml`, under `[diagnostics]`. Delete a line to return to its default. See [Settings](help:settings).
