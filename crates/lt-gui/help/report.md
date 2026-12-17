# Report tab and the analysis file

The Report tab writes the report of the selected loop, for the MOC package.

> **Advisory only. Verify and apply under site MOC.** Every report says so at the top and in a fixed foot.

![The Report tab with the engineer's name, the notes and the parts of the report](report)

## Writing a report

1. Type your name in **Engineer**. It defaults to the Windows user name. Add **Notes**, for example the operator agreement, the MOC number and your observations. The notes are saved with the analysis file.
2. Check the list **The report contains**. A part that does not exist is left out, and the report's caveats say so. For a complete report, run the [Health checks](help:health), fit a model, tune, and [verify](help:verify) first.
3. Press **Write report**.

The program writes these files into `reports` in the data folder:

| File | Content |
|---|---|
| `loop_time.html` | The report: one self-contained page with its plots inline, no scripts and no external references |
| `loop_time.csv` | The data window |
| `loop_time.xlsx` | If ticked: a workbook with the sheets Summary, Diagnostics, Recommendation, Feedforward (if a design exists), Verify and Data, with at most 100 000 data rows |

The data window runs from the start of the data stored with the before-change record to now, if there is one. Otherwise it is the A–B selection, the model window or the whole buffer.

## What the report holds

- The loop and controller: identity, catalogue number and firmware.
- The configuration snapshot.
- The health checks, the test data and the model fit.
- The rules considered, and the recommendation in the instruction's own members.
- The gains applied (detected or entered by hand), and the verification.
- The engineer, the time in UTC, the program version and the SHA-256 of the program.

Open the HTML file in a browser, or print it to PDF, for the MOC package.

## The analysis file

**Save analysis** writes `session.analysis.json` next to the session file. For a simulated or live source that is next to its spool file, so session spooling must be on. The file holds the windows, models, tuning choices, Test tab state, the before-change record, the applied gains and the notes. Open the session again and they are restored. **Load analysis** does the same by hand, and replaces the choices of every loop of the source. Fits and diagnostics are calculated again from the data.

## The audit log

Each CSV export and each report file is logged in `audit.jsonl` in the data folder, with its SHA-256. The log also records the start and the end of each session (the Windows user, the program version and the SHA-256 of the program), connections, discovery and proxy alarms. It is append-only and holds no credentials. Keep it, and the report files, with the MOC record.
