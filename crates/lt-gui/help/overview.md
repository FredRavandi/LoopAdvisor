# What LoopAdvisor does

LoopAdvisor reads the data of PID loops in Rockwell Logix controllers, finds out how each loop behaves, and recommends better tuning. It runs on an engineering PC, next to Studio 5000.

> **Read-only.** LoopAdvisor never writes to a controller: no tag values, gains, setpoints, modes, outputs, configuration or programs. You apply every change yourself in Studio 5000, under your site's management-of-change (MOC) procedure. Every recommendation is marked: Advisory only. Verify and apply under site MOC.

## What you can do with it

- Watch loops live, or replay a recording, on the [Trend tab](help:trend).
- Check the health of every loop and find the ones that need fixing first, on the [Health tab](help:health).
- Run a guided step test on a loop, on the [Test tab](help:test).
- Fit a process model to the data, on the [Model tab](help:model).
- Get tuning for the loop in the instruction's own gain members, with predicted responses, on the [Tune tab](help:tune).
- Design a feedforward from a measured disturbance, in the [Feedforward view](help:feedforward).
- After you change the gains, check that the loop behaves as predicted, on the [Verify tab](help:verify).
- Write a report for the MOC package, on the [Report tab](help:report).

## The order of work

1. Open a recording or a simulation, or connect to a controller: [Opening data and connecting](help:data).
2. Look at the loop on the Trend tab. Run the Health checks and fix what they ask you to fix first.
3. Make a step test if the data holds no clear change, then identify a model.
4. Choose the tuning on the Tune tab and press Record before change.
5. Apply the new gains in Studio 5000 under site MOC. Make a small setpoint step. Check the result on the Verify tab.
6. Write the report.

## The screen

![The program window with the loop browser, the tabs and the bottom bar](overview)

- **Top bar:** the READ-ONLY badge, Open… and Connect…, the open source, the connection state, Settings and About.
- **Left:** the loop browser, with a filter box. Each row shows the instruction, the mode and the latest PV.
- **Tabs:** Trend, Model, Tune, Health, Test, Verify, Report and Help. The small **? Help on this tab** button at the right end of the tab row opens the Help page of the tab you are on. F1 does the same, and pressing it again returns you.
- **Bottom:** play and pause, speed, fast-forward, buffer use, the sample interval, the latest message and the advisory line.

Start with [First steps](help:first-steps) if this is your first time.
