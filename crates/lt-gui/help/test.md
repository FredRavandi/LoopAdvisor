# Test tab

The Test tab guides a step test: you move one value once, and the program records how the process answers. A clear step gives a model that you can trust. The Test tab never moves anything itself.

> **LoopAdvisor does not move anything.** You make the step in Studio 5000 or on the HMI. The tab detects it in the data. Advisory only. Verify and apply under site MOC.

![The Test tab with the checklist, the suggested step and the steady-process check](test)

## Steps

1. **Before the test.** Tick every item of the checklist: the operators know, the permit is in place, the interlocks are healthy, the process is steady and the safe range is known.
2. **The step.** An **open-loop** test puts the loop in Manual and steps the CV. A **closed-loop** test keeps the loop in Auto and steps the SP. The tab follows the loop's present mode unless you choose. Enter the safe range; the tab suggests the size, the direction and how long to wait.
3. **Is the process steady?** The tab computes the R-statistic of the last five minutes of PV (Cao and Rhinehart, 1995). Start only when it says steady.
4. **Detect the step.** Press **Start watching**, make the step, and the tab notes when it sees it.
5. **Identify and compare.** **Use this test on the Model tab** selects the data from two minutes before the step and opens the [Model tab](help:model). **Keep the model as a test** stores the model you chose, for the comparison of several tests (below).

## Choosing the size

The suggested size is 3 to 10 % of the CV span, or 2 to 10 % of the PV span in a closed-loop test. It is also large enough for the PV to move at least five noise bands, so that the step stands out of the noise. The tab shows the PV noise it measured.

An open-loop test should end with a step back to the start (a doublet). It shows whether the process is linear and whether the valve sticks.

## Good practice

- Wait until the PV has settled before the step, and again after it.
- A disturbance during the test, or a step that is lost in the noise, gives a poor model.
- A sticking valve or a saturated output gives a poor model. Check the loop on the [Health tab](help:health) first.
- Keep the step small enough for the process to stay inside its safe range.

## Several tests

With two or more tests kept, the tab compares the process gains. If they differ by more than 25 %, the process is nonlinear over that range. Tune for the worst case, or consider gain scheduling.
