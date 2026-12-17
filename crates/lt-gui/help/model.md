# Model tab

The Model tab fits a process model to a window of data: how the PV answers when the CV moves. The tuning on the Tune tab is calculated from this model, so it is only as good as the fit.

![The Model tab with the table of fitted models and the measured and modelled PV](model)

## How to fit a model

1. **Choose a window.** Press **Use A–B** (the part between the cursors on the Trend tab) or **Use visible**. Or press **Identify A–B** on the Trend tab, which does steps 1 and 4 at once.
2. **Choose the method** (below).
3. **Choose the model.** **Auto (BIC)** fits an integrator, a first-order model, an integrator with a lag and a second-order model, each with dead time, and keeps the simplest one unless a more complex one is clearly better. Or pick one shape yourself.
4. Press **Identify**. The fit runs in the background and the window stays responsive. A window of more than 4 000 samples is averaged in blocks first, and a note says so.

## The methods

| Method | Use |
|---|---|
| Auto | Closed-loop fitting if the loop was in automatic throughout and its gains are known, and open-loop fitting otherwise |
| Open loop | Fits the PV to the CV. Use it for a bump test made in manual. On data taken in automatic it can be biased by the feedback, and a note says so |
| Closed loop | Simulates the loop with the emulated instruction and the recorded setpoint, and fits the process so that PV and CV both match. It needs the gains and a setpoint change in the window |

## Reading the result

The table lists every fitted model with:

| Column | Meaning |
|---|---|
| NRMSE | The misfit as a fraction of the data range. Lower is better |
| R² | The share of the movement that the model explains |
| BIC | The score used to choose a shape. Lower is better |
| Warnings | Anything that limits trust in the fit |

The word **best** marks the model that BIC chose. The selected model shows its parameters with 95 % confidence intervals, and its gain in engineering units. The plot draws the measured PV and the modelled PV together. Drag or zoom it, and double-click to fit it to the data again.

Always compare the curves yourself before you go on. A fit with a small NRMSE can still be wrong if the window holds a disturbance.

## When the fit is poor

A poor fit, or too little movement in the data, is marked **Not recommended for tuning**. Then:

- Choose a window with a clear step and less disturbance.
- Make a step test: see the [Test tab](help:test).
- Check the loop with the [Health tab](help:health): a sticking valve or a saturated output makes a model unreliable.
- Do not use data from a historian that compresses or interpolates.

## Using the model

**Use for tuning** takes the model, and the operating point (the end of the window), to the [Tune tab](help:tune). For a feedforward, see [Feedforward view](help:feedforward).
