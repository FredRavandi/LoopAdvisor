# First steps

This page takes you from a fresh start to your first recommendation without a controller. It uses a built-in simulation, so nothing is connected and nothing can be changed.

## 1. Open a simulation

When the program starts it shows the **Open a source** window. Press **Open** next to **FOPDT basic**. The simulation starts at once and runs in real time.

![The Open a source window with the list of simulation scenarios](open-dialog)

If the window is closed, press **Open…** in the top bar, or press Ctrl+O. [Opening data and connecting](help:data) describes the other sources.

## 2. Let it run ahead

The bottom bar has fast-forward buttons. Press **+1 min** twice. The Trend tab now shows a loop with two setpoint steps.

## 3. Fit a model

1. On the **Trend** tab, press **Identify visible**. The data on the screen goes to the **Model** tab and the fit starts.
2. When the fit is done, the table lists the models that were tried. The best one is marked.
3. Check the fitted curve against the measured data, then press **Use for tuning**.

## 4. Read the recommendation

The **Tune** tab opens with the model and a Medium tuning. Read these in order:

1. The banner: **Advisory only. Verify and apply under site MOC.**
2. The gains, in the members of the loop's own instruction, next to the gains the controller holds now.
3. The robustness numbers and the verdict, RECOMMENDED or NOT RECOMMENDED.
4. The predicted response to a setpoint step and to a load step.

Nothing has been changed anywhere. A recommendation is advice: you apply it yourself in Studio 5000, under your site's management-of-change procedure.

## The same in one step

Start the program with the option `--demo`. It opens the simulation, runs ahead, fits a model and shows the Tune tab. See [Command line](help:cli).

## Where to go next

- Look at a real recording or a live controller: [Opening data and connecting](help:data).
- Find loops that need repair before any tuning: [Health tab](help:health).
- Learn what each tab shows: start with the [overview](help:overview).
- Something does not work: [Troubleshooting](help:troubleshooting).
