# Glossary

| Term | Meaning |
|---|---|
| Advisory only | LoopAdvisor recommends and never changes a controller. You verify and apply every change under site MOC |
| A–B selection | The part of the data between cursor A and cursor B on the Trend tab |
| Action | Reverse or direct: whether the CV rises or falls when the PV rises |
| Audit log | `audit.jsonl` in the data folder: an append-only record of sessions, connections, exports, reports and proxy alarms |
| Auto, Manual | Controller modes. In Auto the instruction moves the CV; in Manual you move it |
| BIC | A score for choosing between models of different size. The lower score wins, and a more complex model must be clearly better to win |
| Bump test | A step in the CV with the loop in Manual |
| Cascade | An outer loop that sets the setpoint of an inner loop |
| CIP | The protocol that Logix controllers use over Ethernet |
| CIP path | The route from the Ethernet port to the CPU, for example `1,0` |
| Config not verified | The loop's member map or gain form has not been checked against the manual, so its tuning is never marked RECOMMENDED |
| Confidence | How far a result can be trusted. It is not a probability |
| CV | Control variable: the controller's output to the valve or drive, in % |
| Dead time (θ) | The delay between a change of the CV and the first response of the PV |
| Doublet | A step followed by a step back to the start |
| Engineering units | The units of the measurement, for example kPa or m3/h, as against % of span |
| Fix this first | The banner that appears when stiction, saturation or bad data blocks tuning |
| FOPDT | First order plus dead time: a gain K, a time constant τ and a dead time θ |
| Gain margin, phase margin | How much extra gain or phase lag the loop can take before it becomes unstable. The policy is in the [Tune tab](help:tune) |
| Ideal form | The textbook PID form with a gain Kc, an integral time Ti and a derivative time Td, in seconds |
| IPDT | Integrator plus dead time: a process that ramps, for example a tank level |
| Instruction | A PID, PIDE, PPID or P_PIDE in the controller |
| Lambda (λ) | The closed-loop time constant that lambda tuning aims for. A larger value gives a slower and more robust loop |
| MOC | Management of change: your site's procedure for approving a change to a control system |
| Model mismatch | The verdict that the real loop's shape differs from the model's |
| Ms | The peak of the sensitivity function. A lower value is more robust |
| NRMSE | The misfit of a model as a fraction of the data range |
| PPID | The Rockwell process PID instruction (`P_PID`) |
| Proxy | The program inside LoopAdvisor, on 127.0.0.1, that passes read requests to the controller and nothing else |
| PV, SP | Process variable and setpoint |
| Read-only | The program never writes a tag value, a gain, a setpoint, a mode, an output, a configuration or a program to a controller |
| Request cap | The most requests per second the program sends to a controller. The default and the largest value is 20 |
| Session | A recording of data, as a CSV with a `.meta.json` file |
| Spool | The session file that a live or simulated source writes while it runs |
| SOPDT | Second order plus dead time |
| Stiction | A valve that sticks and then jumps, which makes a loop cycle |
| Windup | The integral term growing while the output is held at a limit |
