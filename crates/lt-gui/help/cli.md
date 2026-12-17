# Command-line tool

Two programs are delivered. `loopadvisor.exe` is the window. `loopadvisor-cli.exe` has no window: it prints data and writes reports from a shell, and it is how you check a connection or run an analysis in a batch. Both are read-only. Each is one file: copy only the `.exe` files.

## The window: loopadvisor.exe

Run `loopadvisor.exe --help` to list the options. The window program has no console, so the list opens in a message box.

| Option | Effect |
|---|---|
| `--scenario NAME` | Open a built-in simulation scenario |
| `--replay PATH` | Open a recorded session file |
| `--connect IP` | Connect to a controller, read-only. Add `:PORT` if it is not 44818. Without `--tags` or `--map`, the Connect window opens filled in |
| `--cip-path PATH` | The CIP path for `--connect`. The default is `1,0` |
| `--tags KIND:TAG,...` | The loops for `--connect`: for example `PPID:LIC300,PIDE:FIC101`. The kind is PID, PIDE, PPID or P_PIDE |
| `--map FILE.toml` | A tag-map file for `--connect` |
| `--no-packing` | One tag per request for `--connect` |
| `--demo` | Open a scenario, run ahead, fit a model and tune it. See below |
| `--tab NAME` | Start on this tab: trend, model, tune, health, test, verify, report, feedforward or help |
| `--software-render` | Draw with the CPU instead of the GPU, for virtual machines and remote desktops. Lines are drawn without smoothing |
| `--version` | Print the version |

`--connect` cannot be combined with `--scenario`, `--replay` or `--demo`.

### The demo

`--demo` shows the program working without a controller. It opens `fopdt-basic` (or the scenario you name with `--scenario`), runs 150 seconds ahead, fits a model and tunes it. With some tabs it does more:

| Command | What it shows |
|---|---|
| `--demo --tab health` or `--tab test` | Runs 2 hours ahead and shows the diagnostics, without a model |
| `--demo --tab feedforward` | Opens `ff-disturbance`, fits the loop before the disturbance moves and shows the feedforward design |
| `--demo --tab verify` | Opens `retune`, tunes, records the proposal, runs past a gain change at 40 minutes and a setpoint step at 50 minutes, and shows the verification |
| `--demo --tab report` | The same, and writes the report |

## The tool: loopadvisor-cli.exe

Run `loopadvisor-cli --help` to list every option. The tool prints samples as CSV on standard output.

| Command | Use |
|---|---|
| `loopadvisor-cli scenarios` | List the built-in scenarios |
| `loopadvisor-cli stream --source sim --scenario NAME --seconds 60` | Print a simulated loop. `--scenario-file FILE.toml` uses your own scenario |
| `loopadvisor-cli stream --source replay --file SESSION.csv` | Print a recorded session |
| `loopadvisor-cli discover --address IP --path 1,0` | Check that the controller answers. It prints the identity, the loops found and the proxy counters |
| `loopadvisor-cli stream --source cip --address IP --path 1,0 --tags ppid:LIC300 --seconds 60` | Read loops from a controller. Use `--map FILE.toml` or `--discover` in place of `--tags` |
| `loopadvisor-cli diagnose --scenario NAME --seconds 3600` | Run the Health checks on a simulation or a recording, worst loop first. `--json` gives a machine-readable result. The stiction and interaction scenarios need `--seconds 7200` |
| `loopadvisor-cli report --scenario retune --seconds 4800 --out DIR` | Write a report of one loop, as the Report tab does: HTML, CSV and, with `--xlsx`, a workbook |
| `loopadvisor-cli check-emulator --session SESSION.csv` | Compare the recorded CV with the emulation of the instruction |

The connection options of `stream` and `discover`:

| Option | Meaning |
|---|---|
| `--path 1,0` | The CIP path from the Ethernet port to the CPU |
| `--family controllogix` | Or `compactlogix` |
| `--poll-ms 250` | The poll period, at least 50 ms |
| `--rate 20` | The request cap per second, at most 20 |
| `--p-pide TYPE` | An AOI type to treat as P_PIDE (can be repeated) |
| `--no-packing` | No packed reads: use it if a controller or emulator rejects them |
| `--capture FILE` | Write every CIP frame between the program and the controller to a file, as hex, with the proxy counters, for diagnosis |

`report` records one loop (the first, unless you give `--loop`), fits a model from the data before any gain change, tunes, detects the gain change from the configuration reads, checks the response to the first setpoint step after it, and writes `ID-report.html`, `ID-report.csv` and, with `--xlsx`, `ID-report.xlsx`. A scenario without a gain change gives a report without verification. If the source has a measured disturbance for the loop (try `--scenario ff-disturbance --seconds 3700`), the report also holds a feedforward design.

## Checking a controller step by step

1. `loopadvisor-cli discover --address IP --path 1,0 --capture discover.txt`. It prints what it found, and writes the traffic to `discover.txt`.
2. `loopadvisor-cli stream --source cip --address IP --path 1,0 --tags ppid:LIC300 --seconds 60 --capture stream.txt` and keep the CSV it prints. If there is no reply, add `--no-packing`.
3. Open `loopadvisor.exe` and connect the same way.
4. Watch the Trend tab while a setpoint changes, a loop goes to Manual, or a gain changes in Studio 5000. Each shows as an event within one poll period. A gain change shows within 5 seconds.
