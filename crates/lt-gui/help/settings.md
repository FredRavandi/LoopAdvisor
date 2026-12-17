# Settings and keyboard shortcuts

Press **Settings** in the top bar. The window changes how the program looks and where it keeps files. It does not change anything in a controller.

![The Settings window](settings-dialog)

## The window

| Setting | Meaning |
|---|---|
| Theme | Dark or Light |
| PV and SP shown in | Engineering units, or % of span |
| Trend buffer | How much data stays in the trend view: 8 hours by default, at most 72 hours. It applies to the next source you open |
| Default trend window | The width of the time axis when Follow starts |
| Spool simulations | Writes every simulated sample to a session file, so that it can be opened again and its analysis saved |
| Data folder | Where the program keeps its files. Leave it empty for the default |
| Settling band | The band around the final value, in %, that counts as settled in the predicted responses on the Tune tab. The default is 2 % |
| Envelope model errors | The model errors used for the band on the what-if plots: gain K, time constant τ and dead time θ, each ± a percentage. The defaults are 25 %, 25 % and 50 % |

**Save** keeps the changes. **Defaults** puts every setting back to its default.

## Keyboard shortcuts

| Key | Action |
|---|---|
| Space | Pause and start |
| F | Follow the newest data |
| O | Overview of all loops |
| 1 to 7 | Go to a tab |
| 8 | Go to Help |
| F1 | Help for this tab; press again to return |
| Up and Down | Select the previous or next loop |
| Ctrl+O | Open a source |
| Esc | Close a window |

## Where files are

Settings are stored in `%APPDATA%\LoopAdvisor\settings.toml`. Everything else goes to the data folder, by default `%LOCALAPPDATA%\LoopAdvisor`:

| Folder or file | Content |
|---|---|
| `sessions` | Session files: live captures and spooled simulations, each with its `.meta.json` and, once saved, its `.analysis.json` |
| `exports` | CSV exports from the Trend tab |
| `reports` | Reports from the Report tab |
| `logs` | The program's log, `loopadvisor.log`. Slow frames are logged too |
| `bench` | Results of the frame-time benchmark |
| `audit.jsonl` | The audit log: one line for each session start and end, connection, discovery, proxy alarm, export and report |

## Thresholds in settings.toml

Some values are not in the window. They are in `settings.toml`; delete a line to return to its default.

- `[diagnostics]` holds the thresholds of the [Health checks](help:health).
- `[verify]` holds the thresholds of the [Verify verdict](help:verify).
- `verify_min_step_pct` is the smallest setpoint step the Verify tab uses.
- `p_pide_types` lists the AOI type names that are treated as P_PIDE when the controller is searched. The default is `["P_PIDE"]`.

## About

**About** shows the program version, what the program does, how it reaches a controller and the licences of the parts that it is built from. The SHA-256 of the program file is written in every report and in the audit log.

## Safe defaults

The poll period (250 ms), its least value (50 ms) and the request cap (20 per second) belong to the connection, not to Settings. They are set in the [Connect window](help:data), and the cap can only be lowered.
