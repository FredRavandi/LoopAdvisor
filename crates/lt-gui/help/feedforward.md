# Feedforward (Tune tab)

The Feedforward view of the Tune tab designs a feedforward for the loop from its process model and a measured disturbance. It reads the recorded data only; it never writes anything to a controller.

![The Feedforward view with the design, the confidence and the simulated disturbance step](feedforward)

It appears when the data holds a measured disturbance: an extra signal such as `FIC210.dv`, or the PV of another loop. Choose **Feedforward** in the switch at the top of the Tune tab.

## How to design one

1. **Fit the process model first, from data before the disturbance first moves.** On the [Model tab](help:model), use a window in which the disturbance was still. If the model window includes the first move, the result says so and its confidence drops.
2. **Choose the signal** under **Measured disturbance**. Type its **span** and **unit** if they are not 0 to 100 %: the gain is given in the disturbance's own units. The span of another loop's PV is filled in from that loop.
3. Press **Design feedforward**. The design uses the last four hours of the buffer, or the A–B selection if **A–B selection only** is ticked. The disturbance must have moved while the loop was in automatic or manual. A disturbance that never moved is refused.

## Reading the result

Read the **confidence** and the warnings first. The confidence is High only if the fit and the design raised no warning and the data and configuration can be trusted. It drops to Medium if any of these is true:

- A loop-health check failed.
- The loop configuration is not verified.
- The model window includes the first move of the disturbance.
- The CV span of a PPID does not start at 0.

If a loop-health check that blocks tuning has failed, the view shows NOT RECOMMENDED.

The confidence cannot measure an error in the process model. The disturbance path is fitted to the part of the PV that the controller output does not explain, so a model error passes into it. In tests, a 10 % error in the process gain left the feedforward gain unchanged but moved the lag by about 20 %. The first warning always says so.

The design is a **gain**, a **lead**, a **lag** and a **dead time**, plus a gain to start with: 0.7 of the computed gain. The table and the plots show a simulated 10 % step in the disturbance with no feedforward, and with feedforward at 70, 100 and 130 % of the gain. A larger share of the gain cancels more of the disturbance and moves the valve more.

A design belongs to the model and the operating point it was made with. If you change either, the view asks you to design again, and the report leaves the old design out.

## What to build

The list **What to build** gives the steps. A PPID has no feedforward dynamics: build the gain, lead, lag and dead time outside the instruction and wire the result to `Inp_FF`, a REAL in the CV's engineering units. A PIDE feedforward input is marked unverified. When the CV span does not start at 0, the advisor warns, because it is not clear from the manual how `Inp_FF` is scaled then.

## Limits

- Integrating processes are not supported.
- The lead and lag ratio limit of 10 and the starting fraction of 0.7 are judgement values.
- The result is not saved in the analysis file or in the session; the choice of signal, span and unit is.
- The report includes a Feedforward section, and a workbook sheet, when a design exists.

To see it without a controller, start the program with `--demo --tab feedforward`. It opens the `ff-disturbance` scenario, fits the loop from the data before the disturbance moves, and shows the design. See [Command line](help:cli).
