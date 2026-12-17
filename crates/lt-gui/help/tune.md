# Tune tab

The Tune tab turns the model into gains, in the members of the loop's own instruction, and predicts how the loop will respond.

> **Advisory only. Verify and apply under site MOC.** The tab proposes; it never changes the controller. You apply the gains in Studio 5000.

![The Tune tab with the gains, the robustness numbers and the predicted responses](tune)

## What you choose

- **Model.** The model from the Model tab. To type one, open **Enter or edit the model**: first order, second order, integrator, or integrator with a lag. Gains are in % of span and times are in seconds.
- **Operating point.** The PV and CV, in %, from which the predicted steps start.
- **Choice.** Slow, Medium or Fast (lambda tuning), **Rule…** (any rule in the library; lambda is automatic or typed), **Current** (the controller's present gains) or **Manual** (ideal-form Kc, Ti and Td in seconds; Ti = 0 means no integral action).

Slow, Medium and Fast use lambda equal to the larger of 3 times the time constant and 3 times the dead time, the larger of the time constant and twice the dead time, and the larger of a third of the time constant and the dead time. A larger lambda gives a slower and more robust loop.

The results change as you change the inputs.

## What you get

- **Gains.** The proposal in the instruction's own members and units, next to the values the controller holds now, and the ideal form. A conversion that rests on something not yet verified against the Rockwell manual is labelled. Check those gains by hand.
- **Robustness**, with the controller's update period included. The policy is: gain margin at least 2.0, phase margin at least 30° and peak sensitivity Ms at most 2.0. A value outside the policy is red.
- **What-if.** A setpoint step and an input load step from the operating point, simulated with the loop's instruction, for the proposal and for the current gains. The band on the setpoint plot shows the effect of model errors: by default the gain and the time constant ±25 % and the dead time ±50 %. You can change these in [Settings](help:settings).
- **Why?** explains the rule, its reference, lambda, the robustness numbers and the assumptions.

## RECOMMENDED and NOT RECOMMENDED

A proposal is marked RECOMMENDED only if all of these are true:

- It meets the robustness policy.
- Lambda is not below the dead time, and the rule is not an aggressive one.
- The gain conversion is verified.
- The loop's configuration is verified.
- No health check that blocks tuning has failed.

Otherwise the tab says NOT RECOMMENDED and lists the reasons. The numbers stay visible.

## Fix this first

If the [Health tab](help:health) found stiction, saturation or bad data on this loop, a **Fix this first** banner appears and the proposal is not marked RECOMMENDED. Repair the cause, collect new data and run the checks again. A line at the top says whether the loop's health has been checked.

## Cascades

On the outer loop of a cascade, a notice asks you to tune the inner loop first. The outer loop's process includes the inner loop, so its model is only valid once the inner loop is tuned.

## Before you apply anything

Press **Record before change**. It stores the model, the proposal, the controller's current gains and the data so far. After you apply the gains in Studio 5000 under site MOC, the [Verify tab](help:verify) uses this record to check the result.

## Two views

When the data holds a measured disturbance (an extra signal such as `FIC210.dv`, or the PV of another loop), a switch at the top chooses between **Feedback gains** (this page) and **Feedforward**. See [Feedforward view](help:feedforward).
