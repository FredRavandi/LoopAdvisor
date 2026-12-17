# Verify tab

The Verify tab checks that the real loop behaves as the model predicted once the new gains are in the controller. It never moves a setpoint or an output.

> **Advisory only. Verify and apply under site MOC.** You apply the gains in Studio 5000. This tab only watches what happens afterwards.

![The Verify tab with the verdict, the recorded and predicted response and the before and after figures](verify)

## Three steps

1. **Before the change.** On the [Tune tab](help:tune), choose the gains you plan to apply and press **Record before change**. This stores the model, the proposal, the controller's current gains and the data before the change (the A–B selection of the Trend tab, otherwise the last hour). Pressing it again replaces the record.
2. **Gains applied.** After you apply the gains in Studio 5000, the program sees them in the controller's configuration, which it reads every few seconds on a live source and every 2 seconds of simulated time on a simulation. The tab then says **detected from the controller's configuration read**. A recording cannot show new gains. For a recording, open **Enter the applied gains by hand**, type the gains in the instruction's own members, set the time from which they apply (cursor A or the latest data) and press **Use these gains**. A report then says that the gains were entered by hand, not detected.
3. **Response.** Make a small setpoint step in the controller. The tab looks for the first setpoint step of at least 1 % after the change, predicts the response with the model and the applied gains, and compares the two. It runs by itself the first time; on a live source, press **Check now** after you make a step.

## The verdict

| Verdict | What it means | What to do |
|---|---|---|
| As predicted | The loop behaves as the model said | Keep the tuning |
| Faster than predicted, or Slower than predicted | The shape matches but the speed does not | Check that the gains entered are the ones in the controller and that nothing limits the output, then fit the model again |
| Model mismatch | The shape differs, so the model does not describe the loop | Do not tune further from this model. Run the [Health checks](help:health) and repeat the step test |
| Inconclusive | The step was too small or too noisy, or there was too little data | Make a larger step, or collect more data |

The verdict comes with a confidence. Next to it are the overshoot and settling time of the recorded and the predicted response, the fit error as a fraction of the step with the noise removed, the time scale that best matches, the step size against the PV noise, and a plot of the recorded and predicted PV as a fraction of the step.

Below that are the loop figures before and after: mean absolute error, error σ, PV σ, CV σ, CV travel, reversals per hour, overshoot, settling time and the health score. Each is marked better, worse or no clear change. A change of less than 5 % is not called.

## How the verdict is decided

The thresholds are judgement values that have not been checked on field data. They are in `settings.toml` under `[verify]`:

| Setting | Default | Use |
|---|---|---|
| `nrmse_good` | 0.15 | A fit error up to this is as predicted |
| `nrmse_poor` | 0.35 | A fit error between the two is as predicted but with low confidence. Above this it is a model mismatch |
| `speed_ratio` | 1.3 | If the best-matching time scale is outside the range from 1/1.3 to 1.3, and matching it fits well, the loop is faster or slower than predicted |
| `min_step_to_noise` | 5 | The step must be at least this many times the noise |
| `overshoot_diff_pct` | 20 | A difference in overshoot, in points of the step, that points to a model mismatch |
| `verify_min_step_pct` | 1 | The smallest setpoint step that is used, in % |

A natural disturbance is a weaker test than a setpoint step. The prediction uses the identified model, so a model error shows up as Faster, Slower or Model mismatch.

To see it work without a controller, start the program with `--demo --tab verify`. See [Command line](help:cli).
