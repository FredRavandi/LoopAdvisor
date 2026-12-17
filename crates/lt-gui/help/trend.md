# Trend tab

The Trend tab shows the recorded or live data of the selected loop. Everything else starts here: you choose the window of data that holds a clear change and send it to the Model tab.

![The Trend tab with PV and SP, CV and mode](trend)

## The three panes

Three panes share one time axis:

- **PV and SP**, in engineering units, or in % of span when **PV in %** is selected.
- **CV**, in %.
- **Mode**: automatic, manual and the other modes of the instruction.

## Moving around

- **Follow** keeps the newest data in view. The window menu next to it sets how much time is shown.
- Dragging a plot, or zooming it with Ctrl and the mouse wheel, stops following. Double-click a plot to follow again.
- **All** shows the whole buffer.
- **Space** pauses and starts the source. The bottom bar has the speed menu, the fast-forward buttons (+1 min, +10 min, +1 h) and, for a recording, a position slider.
- The keys for these actions are listed under [Settings and keyboard shortcuts](help:settings).

## Cursors

Click a plot to set **cursor A**. Shift+click sets **cursor B**. The readout shows PV, SP and CV at each cursor, and the differences between them. **Clear cursors** removes both.

## Sending data to the Model tab

- **Identify A–B** sends the part between the cursors. If there are no cursors, the button reads **Identify visible** and sends what is on the screen.
- A good window holds one clear change: a setpoint step if the loop was in automatic, or an output bump if it was in manual. Leave a little steady data before the change.

## Exporting

**Export CSV** saves the A–B selection, or the visible range, as a session file with its `.meta.json`, under `exports` in the data folder.

## Events

On a live source the Trend tab marks events in the data: a setpoint change, a CV step in manual, a mode change, a configuration change and a gap in the data. The list **Events in view** names them.

## The loop browser

The list on the left shows each loop with its instruction, mode and latest PV. Type in the filter box to narrow it. Once the diagnostics have run, each loop also shows its health score.

Tick **Overview of all loops** (or press O) to see every loop at once. A source with several loops opens on the overview. Click a loop to see it alone.

## The buffer

The buffer keeps 8 hours of data by default. You can raise it, to at most 72 hours, in [Settings](help:settings). Older data leaves the view but stays in the spool file, so a recording of a live source can be opened again later.
