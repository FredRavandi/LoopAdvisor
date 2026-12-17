# Opening data and connecting

LoopAdvisor works on one source at a time: a simulation, a recorded session, an imported file, or one live controller. Press **Open…** in the top bar (or Ctrl+O) to choose.

![The Open a source window](open-dialog)

## Simulation scenarios

The Open window lists the built-in scenarios, from a single flow loop to a cascade and ten loops. It also lists single-fault scenarios for the Health tab: a sticking valve, aggressive tuning, a saturated valve, bad data, a loop left in manual, noise, configuration faults, interacting loops, a slow inner loop and an oscillation from outside the loop. Hover over a name to read what it contains.

A simulation runs in real time from the moment it opens. Use the speed menu or the fast-forward buttons in the bottom bar to move faster. Each simulation is also written to a session file under `sessions` in the data folder (see [Settings](help:settings), Spool simulations).

## Files

- **Session CSV…** opens a recorded session: a file with the columns `t_s`, `utc`, then `loop.signal` (for example `FIC101.pv`). A `.meta.json` file with the same name gives the controller identity and the loop configuration. Without it, the spans are taken as 0 to 100 % and the instruction is unknown, and a warning says so.
- **Import CSV (time, pv, sp, cv)…** reads a historian export. A form asks for the loop name, the instruction, the gain form, the action, the PV and CV spans, the update period and, if you know them, the current gains. These values are not verified against a controller, so tuning for an imported loop is never marked RECOMMENDED. A historian that compresses or interpolates the data distorts the fit: prefer raw data at the controller's update rate.
- **Scenario file…** opens a scenario file in the same format as the built-in ones.

You can also type a path into the box and press **Open path**, or drop a `.csv` or `.toml` file on the window. Recent files are listed in the window.

An empty cell in a session file means that the value was missing at that time.

## Connecting to a controller

LoopAdvisor reads one controller at a time, read-only. Every request goes through an allowlist proxy inside the program, on 127.0.0.1, which forwards read requests only. If anything else is ever attempted, the proxy drops it, closes the connection, shows a red alarm banner and writes the event to the audit log. The connection does not reopen by itself.

Press **Connect…** in the top bar, or **Connect to a controller…** in the Open window.

![The Connect window](connect-dialog)

| Field | Meaning |
|---|---|
| Address | The IPv4 address of the controller's Ethernet port, optionally followed by a colon and a port (the default is 44818) |
| CIP path | The route from that port to the CPU: `1,` and the slot. For a CompactLogix it is usually `1,0` |
| Family | ControlLogix or CompactLogix |
| Poll period | PV, SP, CV and mode are read this often. The default is 250 ms and the least is 50 ms |
| Request cap | At most 20 requests per second to the controller. Only a lower value is allowed |
| Pack reads | Reads several tags in one request. Leave it on. Turn it off only if the controller or an emulator rejects packed reads. With it off, each tag is one request, so the request cap can make polls slower than the poll period |

Then choose the loops in one of three ways:

- **Discover** lists the controller's PID, PIDE, PPID and P_PIDE tags, in controller scope and in program scope. Tick the loops to read. Discovery reads the tag lists at most 5 times per second, so a large project can take a minute. Arrays of instructions are skipped: add their elements by typing them.
- **Type tags**: one instruction tag per line, for example `FIC101` or `PIDE Program:Area1.TIC200`. A line without a kind uses the kind chosen above the box.
- **Tag-map file**: a file for loops that the built-in maps do not cover (below).

Press **Connect**. The top bar shows Live, the connection state and the proxy counters, for example "proxy 120 allowed · 0 denied". Hover over them for the request rate, the round-trip time and any tags that could not be read. Live data is written to `sessions` in the data folder, so every live capture can be replayed and identified later.

Only the member names of PID, PIDE and PPID that have been checked against the manuals are built in. The P_PIDE map is not verified: loops read through it show **config not verified**, and their tuning is never marked RECOMMENDED until you check the members by hand.

## Tag-map files

A tag-map file is a text file in TOML format. This one shows the three ways to describe a loop:

```
[discovery]
p_pide_types = ["P_PIDE", "Site_PIDE"]

[loops.FIC101]            # a built-in map
kind = "pide"
tag = "FIC101"

[loops.LIC300]            # a built-in map with one member replaced
kind = "ppid"
tag = "Program:Area1.LIC300_AOI.PID"
pv = "Program:Area1.LIC300_AOI.PV_Filtered"

[loops.LIC200]            # a loop built from separate tags
kind = "custom"
pv = "Program:Tank.LT200_Scaled"
sp = "Program:Tank.LIC200_SP"
cv = "Program:Tank.LIC200_Out"
mode = { auto = "Program:Tank.LIC200_Auto", manual = "Program:Tank.LIC200_Man" }
pv_span = [0.0, 100.0]
cv_span = [0.0, 100.0]
action = "reverse"
gains = { kc = "Program:Tank.LIC200_Kc", ti_min = "Program:Tank.LIC200_Ti" }
update_s = 0.5
```

The kind is `pid`, `pide`, `ppid`, `p_pide` or `custom`. Replacing a member, or using `custom`, marks the loop's configuration as not verified.

## The proxy alarm

A red banner names the controller, the refused request and the first bytes of the frame. The request was not sent. Press **Acknowledge** to hide the banner. Connect stays disabled until you acknowledge, and the PROXY ALARM badge stays in the top bar until the program is closed.

Report the event: it means that a request outside the read-only allowlist was attempted. The audit log `audit.jsonl` in the data folder has the details.

## Before the first connection to a controller

1. Run the program as a standard user. No administrator rights are needed.
2. Check that the PC reaches the controller on TCP port 44818. A firewall that blocks CIP write services stays in place.
3. Keep the defaults: poll period 250 ms, at most 20 requests per second.
4. After connecting, check the top bar: READ-ONLY is green, the proxy counters rise and "denied" stays at zero.
5. Check each loop's configuration on the Trend and Tune tabs: the instruction, the gain form, the spans and the action. A loop marked **config not verified** must be checked by hand before you trust its gains.
6. Apply every change yourself in Studio 5000, under site MOC.
