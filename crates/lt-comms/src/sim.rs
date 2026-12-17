//! Built-in simulated controller: one or more loops from a TOML scenario
//! ([`crate::scenario`]), each a process model under an emulated Logix
//! instruction (SPEC §6.5, §12.4).
//!
//! Time is simulated, not taken from the wall clock, so the same scenario and
//! seed always produce the same samples. Each call to `read_samples` advances
//! the simulation by one period.
//!
//! Each period n (t = n·Δt), for every loop in file order:
//!
//! ```text
//! events at t apply (setpoint, manual/auto, manual output)
//! SP     = local SP, or the outer loop's CV mapped onto this PV span (cascade)
//! PV[n]  = measurement(y[n])                  noise, lag, quantisation
//! CV[n]  = instruction(SP, PV[n])             or the manual output
//! ```
//!
//! then every process advances one period with u = valve(CV[n]) plus load(t)
//! and the couplings, or with u = y[n] of the loop named by `input_from`
//! plus load(t). `valve` is the identity unless the loop has a stiction model
//! ([`lt_sim::valve`]); a coupling adds gain × (y_j[n] − y_j[0]) of another
//! loop through a first-order lag. While a loop's `freeze` window is open
//! its PV is held at the last value. Samples that fall in a scenario
//! `dropouts` window are skipped, which leaves a gap in the time stamps.
//!
//! A loop with a measured disturbance (`dv`) adds the output of its Gd model
//! to y[n] before the measurement, and the measured DV is the extra signal
//! `dv` (% of the DV span).

use crate::scenario::{SimEvent, SimScenario};
use crate::source::{ReadOnlySource, SourceError};
use lt_core::config::{
    ConnectionStatus, ControllerIdentity, ControllerSnapshot, EquationForm, LoopConfig, LoopId,
    LoopLink, LoopMode, LoopSummary, Provenance, Sample, SignalId, SignalKind,
};
use lt_core::units::{Eu, Percent, Seconds};
use lt_sim::controller::Controller;
use lt_sim::disturbance::total;
use lt_sim::logix::snapshot::emulator;
use lt_sim::measurement::Measurement;
use lt_sim::process::DiscreteProcess;
use lt_sim::valve::Valve;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Name of the extra signal that carries the load disturbance (% of CV span).
pub const LOAD_SIGNAL: &str = "load";

/// Name of the extra signal that carries the measured disturbance (% of the
/// DV span). A loop has it only if its scenario defines a `dv`.
pub const DV_SIGNAL: &str = "dv";

/// The running measured disturbance of one loop.
struct DvState {
    /// Gd, started at rest.
    process: DiscreteProcess,
    measurement: Measurement,
    /// The true deviation applied this period, % of DV span.
    deviation: f64,
    /// The measured DV this period, % of DV span.
    value: f64,
}

struct SimLoop {
    process: DiscreteProcess,
    controller: Box<dyn Controller + Send>,
    measurement: Measurement,
    next_event: usize,
    sp: Eu,
    manual: bool,
    manual_cv: f64,
    cv: f64,
    pv_eu: f64,
    load: f64,
    valve: Option<Valve>,
    dv: Option<DvState>,
    /// Lag state of each coupling.
    coupling: Vec<f64>,
    y0: f64,
    /// The controller's configuration as the engineer last left it.
    snapshot: ControllerSnapshot,
    /// The controller was rebuilt (new gains) and starts from the live
    /// signals at the next update.
    restart: bool,
}

/// The last requested signal list and, for each signal, (loop index, kind).
type IndexCache = Option<(Vec<SignalId>, Vec<(usize, SignalKind)>)>;

/// A simulated controller.
pub struct SimSource {
    scenario: SimScenario,
    loops: Vec<SimLoop>,
    n: u64,
    start: SystemTime,
    max_samples: Option<u64>,
    /// Index lookup of the last requested signal list.
    index_cache: IndexCache,
}

impl std::fmt::Debug for SimSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SimSource")
            .field("scenario", &self.scenario.name)
            .field("n", &self.n)
            .finish()
    }
}

impl SimSource {
    /// Creates the source at steady state. `start` is the wall-clock time
    /// reported for the first sample; tests pass a fixed value so output is
    /// fully deterministic.
    pub fn new(scenario: SimScenario, start: SystemTime) -> Result<Self, SourceError> {
        let invalid = |id: &LoopId, e: lt_sim::SimError| {
            SourceError::InvalidConfig(format!("loop '{id}': {e}"))
        };
        let dt = scenario.dt;
        let mut loops: Vec<SimLoop> = Vec::with_capacity(scenario.loops.len());
        for (i, spec) in scenario.loops.iter().enumerate() {
            let y0 = spec.pv_span.to_percent(spec.sp0).get();
            let u0 = match spec.input_from {
                // The driving loop starts at its own steady state.
                Some(j) => {
                    let src = &scenario.loops[j];
                    src.pv_span.to_percent(src.sp0).get()
                }
                None => spec.cv0.get(),
            };
            let process = DiscreteProcess::new(&spec.process, dt, y0, u0)
                .map_err(|e| invalid(&spec.id, e))?;
            let mut controller = emulator(
                spec.instruction,
                &spec.controller,
                spec.action,
                dt,
                spec.cv0,
            )
            .map_err(|e| invalid(&spec.id, e))?;
            controller.initialise(y0, y0, spec.cv0.get());
            let mut mcfg = spec.measurement;
            mcfg.seed = scenario.seed.wrapping_add(i as u64);
            let measurement = Measurement::new(mcfg, dt).map_err(|e| invalid(&spec.id, e))?;
            let valve = match spec.valve {
                Some(v) => Some(Valve::new(v, spec.cv0.get()).map_err(|e| invalid(&spec.id, e))?),
                None => None,
            };
            let dv = match &spec.dv {
                Some(d) => {
                    let mut mcfg = d.measurement;
                    mcfg.seed = scenario.seed.wrapping_add(1000 + i as u64);
                    Some(DvState {
                        process: DiscreteProcess::new(&d.process, dt, 0.0, 0.0)
                            .map_err(|e| invalid(&spec.id, e))?,
                        measurement: Measurement::new(mcfg, dt)
                            .map_err(|e| invalid(&spec.id, e))?,
                        deviation: 0.0,
                        value: d.operating.get(),
                    })
                }
                None => None,
            };
            loops.push(SimLoop {
                valve,
                dv,
                coupling: vec![0.0; spec.couplings.len()],
                y0,
                snapshot: spec.controller,
                restart: false,
                process,
                controller,
                measurement,
                next_event: 0,
                sp: spec.sp0,
                manual: false,
                manual_cv: spec.cv0.get(),
                cv: spec.cv0.get(),
                pv_eu: spec.sp0.get(),
                load: 0.0,
            });
        }
        Ok(Self {
            scenario,
            loops,
            n: 0,
            start,
            max_samples: None,
            index_cache: None,
        })
    }

    /// Creates the source with the wall-clock start at the Unix epoch.
    pub fn deterministic(scenario: SimScenario) -> Result<Self, SourceError> {
        Self::new(scenario, UNIX_EPOCH)
    }

    /// Stops the source after `n` samples (it then returns `EndOfData`).
    pub fn with_limit(mut self, n: u64) -> Self {
        self.max_samples = Some(n);
        self
    }

    /// The scenario this source runs.
    pub fn scenario(&self) -> &SimScenario {
        &self.scenario
    }

    /// Every signal this source provides, in a stable order: pv, sp, cv,
    /// mode (and `load` if the loop has disturbances) for each loop.
    pub fn all_signals(&self) -> Vec<SignalId> {
        let mut out = Vec::new();
        for spec in &self.scenario.loops {
            for kind in [
                SignalKind::Pv,
                SignalKind::Sp,
                SignalKind::Cv,
                SignalKind::Mode,
            ] {
                out.push(SignalId::new(&spec.id, kind));
            }
            if !spec.disturbances.is_empty() {
                out.push(SignalId::new(
                    &spec.id,
                    SignalKind::Extra(LOAD_SIGNAL.into()),
                ));
            }
            if spec.dv.is_some() {
                out.push(SignalId::new(&spec.id, SignalKind::Extra(DV_SIGNAL.into())));
            }
        }
        out
    }

    fn config(&self, i: usize) -> LoopConfig {
        let spec = &self.scenario.loops[i];
        LoopConfig {
            id: spec.id.clone(),
            kind: spec.instruction,
            pv_span: spec.pv_span,
            cv_span: spec.cv_span,
            form: match self.loops[i].snapshot.gains.form() {
                EquationForm::Dependent => EquationForm::Dependent,
                EquationForm::Independent => EquationForm::Independent,
            },
            action: spec.action,
            update_period: self.scenario.dt,
            pv_unit: spec.pv_unit.clone(),
            cv_unit: spec.cv_unit.clone(),
            provenance: Provenance {
                verified: true,
                source: format!("simulation scenario '{}'", self.scenario.name),
            },
            controller: Some(self.loops[i].snapshot),
            links: spec
                .sp_from
                .map(|j| vec![LoopLink::cascade_outer(self.scenario.loops[j].id.clone())])
                .unwrap_or_default(),
            task_period: None,
        }
    }

    fn mode(&self, i: usize) -> LoopMode {
        if self.loops[i].manual {
            LoopMode::Manual
        } else if self.scenario.loops[i].sp_from.is_some() {
            LoopMode::Cascade
        } else {
            LoopMode::Auto
        }
    }

    fn resolve(&self, signals: &[SignalId]) -> Result<Vec<(usize, SignalKind)>, SourceError> {
        let mut out = Vec::with_capacity(signals.len());
        for s in signals {
            let i = self
                .scenario
                .loops
                .iter()
                .position(|l| l.id == s.loop_id)
                .ok_or_else(|| SourceError::UnknownSignal(s.clone()))?;
            match &s.kind {
                SignalKind::Extra(name) => {
                    let spec = &self.scenario.loops[i];
                    let known = (name == LOAD_SIGNAL && !spec.disturbances.is_empty())
                        || (name == DV_SIGNAL && spec.dv.is_some());
                    if !known {
                        return Err(SourceError::UnknownSignal(s.clone()));
                    }
                    out.push((i, s.kind.clone()));
                }
                _ => out.push((i, s.kind.clone())),
            }
        }
        Ok(out)
    }

    /// Advances every loop by one period at time `t` (controllers and
    /// measurements first, then the processes).
    fn step(&mut self, t: Seconds) {
        let tol = 1e-9;
        for i in 0..self.loops.len() {
            let spec = &self.scenario.loops[i];
            // Events due at or before t.
            while let Some(ev) = spec.events.get(self.loops[i].next_event) {
                if ev.at().get() > t.get() + tol {
                    break;
                }
                let l = &mut self.loops[i];
                match *ev {
                    SimEvent::Setpoint { sp, .. } => l.sp = sp,
                    SimEvent::Manual { manual, .. } => {
                        if manual && !l.manual {
                            l.manual_cv = l.cv;
                        }
                        l.manual = manual;
                    }
                    SimEvent::Output { cv, .. } => l.manual_cv = cv.get(),
                    SimEvent::Gains { gains, .. } => {
                        l.snapshot.gains = gains;
                        // A snapshot that built before builds again; if it
                        // cannot, the old controller keeps running.
                        if let Ok(c) = emulator(
                            spec.instruction,
                            &l.snapshot,
                            spec.action,
                            self.scenario.dt,
                            Percent::new(l.cv),
                        ) {
                            l.controller = c;
                            l.restart = true;
                        }
                    }
                }
                l.next_event += 1;
            }
            let sp = match spec.sp_from {
                Some(j) => spec.pv_span.from_percent(Percent::new(self.loops[j].cv)),
                None => self.loops[i].sp,
            };
            let l = &mut self.loops[i];
            l.sp = sp;
            let mut y = l.process.output();
            if let (Some(d), Some(dv)) = (l.dv.as_mut(), spec.dv.as_ref()) {
                y += d.process.output();
                d.deviation = total(&dv.signal, t);
                d.value = d.measurement.measure(dv.operating.get() + d.deviation);
            }
            let measured = l.measurement.measure(y);
            let frozen = spec.freezes.iter().any(|w| w.contains(t));
            let pv_pct = if frozen {
                spec.pv_span.to_percent(Eu::new(l.pv_eu)).get()
            } else {
                measured
            };
            let sp_pct = spec.pv_span.to_percent(sp).get();
            if l.restart {
                l.controller.initialise(sp_pct, pv_pct, l.cv);
                l.restart = false;
            }
            l.cv = if l.manual {
                let cv = l
                    .manual_cv
                    .clamp(spec.controller.cv_lo.get(), spec.controller.cv_hi.get());
                l.controller.initialise(sp_pct, pv_pct, cv);
                cv
            } else {
                l.controller.update(sp_pct, pv_pct)
            };
            l.pv_eu = spec.pv_span.from_percent(Percent::new(pv_pct)).get();
            l.load = total(&spec.disturbances, t);
        }
        // Process inputs use this period's outputs before any process moves.
        let outputs: Vec<f64> = self.loops.iter().map(|l| l.process.output()).collect();
        let starts: Vec<f64> = self.loops.iter().map(|l| l.y0).collect();
        let dt = self.scenario.dt.get();
        for (i, l) in self.loops.iter_mut().enumerate() {
            let spec = &self.scenario.loops[i];
            let base = match spec.input_from {
                Some(j) => outputs[j],
                None => match l.valve.as_mut() {
                    Some(v) => v.step(l.cv),
                    None => l.cv,
                },
            };
            let mut coupled = 0.0;
            for (c, state) in spec.couplings.iter().zip(l.coupling.iter_mut()) {
                let target = c.gain * (outputs[c.from] - starts[c.from]);
                let tau = c.lag.get();
                // Exact discretisation of a first-order lag.
                let a = if tau > 0.0 { (-dt / tau).exp() } else { 0.0 };
                *state = a * *state + (1.0 - a) * target;
                coupled += *state;
            }
            l.process.step(base + l.load + coupled);
            if let Some(d) = l.dv.as_mut() {
                d.process.step(d.deviation);
            }
        }
    }

    fn value(&self, i: usize, kind: &SignalKind) -> f64 {
        let l = &self.loops[i];
        match kind {
            SignalKind::Pv => l.pv_eu,
            SignalKind::Sp => l.sp.get(),
            SignalKind::Cv => l.cv,
            SignalKind::Mode => self.mode(i).code(),
            SignalKind::Extra(name) if name == DV_SIGNAL => l.dv.as_ref().map_or(0.0, |d| d.value),
            SignalKind::Extra(_) => l.load,
        }
    }
}

impl ReadOnlySource for SimSource {
    fn identity(&mut self) -> Result<ControllerIdentity, SourceError> {
        Ok(ControllerIdentity {
            name: format!("Simulator: {}", self.scenario.title),
            catalog: "SIM".into(),
            firmware: env!("CARGO_PKG_VERSION").into(),
        })
    }

    fn list_loops(&mut self) -> Result<Vec<LoopSummary>, SourceError> {
        Ok(self
            .scenario
            .loops
            .iter()
            .map(|l| LoopSummary {
                id: l.id.clone(),
                kind: l.instruction,
            })
            .collect())
    }

    fn read_loop_config(&mut self, id: &LoopId) -> Result<LoopConfig, SourceError> {
        match self.scenario.loops.iter().position(|l| &l.id == id) {
            Some(i) => Ok(self.config(i)),
            None => Err(SourceError::UnknownLoop(id.clone())),
        }
    }

    fn read_samples(&mut self, signals: &[SignalId]) -> Result<Sample, SourceError> {
        if self.max_samples.is_some_and(|max| self.n >= max) {
            return Err(SourceError::EndOfData);
        }
        let cached = self
            .index_cache
            .as_ref()
            .is_some_and(|(sig, _)| sig.as_slice() == signals);
        if !cached {
            let idx = self.resolve(signals)?;
            self.index_cache = Some((signals.to_vec(), idx));
        }
        let mut t = self.scenario.dt * self.n as f64;
        self.step(t);
        // Inside a dropout window the simulation runs on but no sample is
        // returned.
        while self.scenario.dropouts.iter().any(|w| w.contains(t)) {
            self.n += 1;
            if self.max_samples.is_some_and(|max| self.n >= max) {
                return Err(SourceError::EndOfData);
            }
            t = self.scenario.dt * self.n as f64;
            self.step(t);
        }
        let mut values = Vec::with_capacity(signals.len());
        if let Some((_, idx)) = &self.index_cache {
            for (s, (i, kind)) in signals.iter().zip(idx) {
                values.push((s.clone(), self.value(*i, kind)));
            }
        }
        self.n += 1;
        Ok(Sample {
            t,
            utc: self.start + Duration::from_secs_f64(t.get()),
            rtt: None,
            values,
        })
    }

    fn status(&self) -> ConnectionStatus {
        if self.max_samples.is_some_and(|max| self.n >= max) {
            ConnectionStatus::Finished
        } else {
            ConnectionStatus::Connected
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lt_core::config::InstructionGains;
    use lt_core::units::PercentPerPercent;
    use lt_sim::closed_loop::{Scenario, simulate};
    use lt_sim::measurement::MeasurementConfig;

    fn signals(id: &LoopId) -> Vec<SignalId> {
        [
            SignalKind::Pv,
            SignalKind::Sp,
            SignalKind::Cv,
            SignalKind::Mode,
        ]
        .into_iter()
        .map(|k| SignalId::new(id, k))
        .collect()
    }

    fn run(name: &str, n: usize) -> (SimScenario, Vec<Sample>) {
        let sc = SimScenario::by_name(name).unwrap();
        let mut src = SimSource::deterministic(sc.clone()).unwrap();
        let sig = src.all_signals();
        let out = (0..n).map(|_| src.read_samples(&sig).unwrap()).collect();
        (sc, out)
    }

    fn series(samples: &[Sample], id: &str, kind: SignalKind) -> Vec<f64> {
        let sig = SignalId::new(&LoopId(id.into()), kind);
        samples.iter().map(|s| s.get(&sig).unwrap()).collect()
    }

    #[test]
    fn same_seed_gives_identical_samples() {
        assert_eq!(run("fopdt-basic", 500).1, run("fopdt-basic", 500).1);
        assert_eq!(run("cascade", 300).1, run("cascade", 300).1);
    }

    #[test]
    fn works_as_a_trait_object() {
        let sc = SimScenario::fopdt_basic().unwrap();
        let sig = signals(&sc.loops[0].id);
        let mut src: Box<dyn ReadOnlySource> =
            Box::new(SimSource::deterministic(sc).unwrap().with_limit(3));
        assert_eq!(src.list_loops().unwrap().len(), 1);
        for _ in 0..3 {
            src.read_samples(&sig).unwrap();
        }
        assert!(matches!(
            src.read_samples(&sig),
            Err(SourceError::EndOfData)
        ));
        assert_eq!(src.status(), ConnectionStatus::Finished);
        assert!(src.time_range().is_none());
        assert!(src.seek(Seconds::new(1.0)).is_err());
    }

    #[test]
    fn closed_loop_tracks_setpoint() {
        // After the SP step to 125 at t = 10 s, PV must settle near 125 well
        // before the next step at 60 s.
        let (_, samples) = run("fopdt-basic", 240);
        let pv = series(&samples, "SIM_FIC100", SignalKind::Pv);
        let mean = pv[200..240].iter().sum::<f64>() / 40.0;
        assert!((mean - 125.0).abs() < 1.0, "PV mean {mean}");
    }

    #[test]
    fn matches_the_m1_closed_loop_simulator() {
        // Without noise, events or disturbances, one simulated loop must give
        // exactly what lt-sim's closed-loop simulator gives for the same
        // model, instruction and gains.
        let mut sc = SimScenario::by_name("flow-loop").unwrap();
        let spec = &mut sc.loops[0];
        spec.events.clear();
        spec.disturbances.clear();
        spec.measurement = MeasurementConfig::ideal();
        spec.events.push(SimEvent::Setpoint {
            at: Seconds::new(5.0),
            sp: Eu::new(80.0),
        });
        let spec = sc.loops[0].clone();
        let n = 400;
        let mut src = SimSource::deterministic(sc.clone()).unwrap();
        let sig = signals(&spec.id);
        let samples: Vec<Sample> = (0..n).map(|_| src.read_samples(&sig).unwrap()).collect();
        let pv: Vec<f64> = series(&samples, "FIC101", SignalKind::Pv)
            .iter()
            .map(|v| spec.pv_span.to_percent(Eu::new(*v)).get())
            .collect();
        let cv = series(&samples, "FIC101", SignalKind::Cv);

        let y0 = spec.pv_span.to_percent(spec.sp0);
        let scenario = Scenario {
            duration: sc.dt * n as f64,
            y0,
            u0: spec.cv0,
            sp_changes: vec![(Seconds::new(5.0), spec.pv_span.to_percent(Eu::new(80.0)))],
            disturbances: Vec::new(),
            measurement: MeasurementConfig::ideal(),
        };
        let mut c = emulator(
            spec.instruction,
            &spec.controller,
            spec.action,
            sc.dt,
            spec.cv0,
        )
        .unwrap();
        c.initialise(y0.get(), y0.get(), spec.cv0.get());
        let run = simulate(&spec.process, c.as_mut(), &scenario).unwrap();
        for k in 0..n {
            assert!((run.pv[k] - pv[k]).abs() < 1e-9, "pv at {k}");
            assert!((run.cv[k] - cv[k]).abs() < 1e-9, "cv at {k}");
        }
        let _ = PercentPerPercent::new(0.0);
    }

    #[test]
    fn a_measured_disturbance_is_a_signal_and_matches_the_m6_closed_loop_simulator() {
        use lt_sim::feedforward::{DisturbancePath, simulate_with_dv};
        let mut sc = SimScenario::by_name("ff-disturbance").unwrap();
        sc.loops[0].measurement = MeasurementConfig::ideal();
        let dvspec = sc.loops[0].dv.as_mut().unwrap();
        dvspec.measurement = MeasurementConfig::ideal();
        let spec = sc.loops[0].clone();
        let dvspec = spec.dv.clone().unwrap();
        let id = spec.id.clone();
        let mut src = SimSource::deterministic(sc.clone()).unwrap();
        assert!(
            src.all_signals()
                .contains(&SignalId::new(&id, SignalKind::Extra(DV_SIGNAL.into())))
        );
        let sig = vec![
            SignalId::new(&id, SignalKind::Pv),
            SignalId::new(&id, SignalKind::Cv),
            SignalId::new(&id, SignalKind::Extra(DV_SIGNAL.into())),
        ];
        let n = 2800; // 1400 s: the first DV step at 1200 s and its response
        let samples: Vec<Sample> = (0..n).map(|_| src.read_samples(&sig).unwrap()).collect();
        let dv = series(&samples, "FIC210", SignalKind::Extra(DV_SIGNAL.into()));
        // The DV is its operating point (40 %), then 50 % from 1200 s on.
        assert_eq!(dv[100], 40.0);
        assert_eq!(dv[2399], 40.0);
        assert_eq!(dv[2400], 50.0);
        // Same model, controller and DV in the plain closed-loop simulator.
        let y0 = spec.pv_span.to_percent(spec.sp0);
        let scenario = Scenario {
            duration: sc.dt * (n - 1) as f64,
            y0,
            u0: spec.cv0,
            sp_changes: [(100.0, 55.0), (400.0, 50.0), (700.0, 55.0), (1000.0, 50.0)]
                .iter()
                .map(|&(t, v)| (Seconds::new(t), Percent::new(v)))
                .collect(),
            disturbances: Vec::new(),
            measurement: MeasurementConfig::ideal(),
        };
        let mut c = emulator(
            spec.instruction,
            &spec.controller,
            spec.action,
            sc.dt,
            spec.cv0,
        )
        .unwrap();
        c.initialise(y0.get(), y0.get(), spec.cv0.get());
        let path = DisturbancePath {
            model: dvspec.process,
            dv: dvspec.signal.clone(),
        };
        let run = simulate_with_dv(&spec.process, c.as_mut(), &scenario, &path, None).unwrap();
        let pv = series(&samples, "FIC210", SignalKind::Pv);
        let cv = series(&samples, "FIC210", SignalKind::Cv);
        for k in 0..n {
            assert!((run.run.pv[k] - pv[k]).abs() < 1e-9, "pv at {k}");
            assert!((run.run.cv[k] - cv[k]).abs() < 1e-9, "cv at {k}");
        }
        // The disturbance moved the PV.
        let peak = pv[2400..]
            .iter()
            .map(|v| (v - 50.0).abs())
            .fold(0.0, f64::max);
        assert!(peak > 1.0, "peak {peak}");
    }

    #[test]
    fn a_loop_without_a_measured_disturbance_has_no_dv_signal() {
        let sc = SimScenario::fopdt_basic().unwrap();
        let id = sc.loops[0].id.clone();
        let mut src = SimSource::deterministic(sc).unwrap();
        let sig = SignalId::new(&id, SignalKind::Extra(DV_SIGNAL.into()));
        assert!(matches!(
            src.read_samples(&[sig]),
            Err(SourceError::UnknownSignal(_))
        ));
    }

    #[test]
    fn the_measured_dv_carries_its_noise_but_not_into_the_pv() {
        let sc = SimScenario::by_name("ff-disturbance").unwrap();
        let id = sc.loops[0].id.clone();
        let mut src = SimSource::deterministic(sc).unwrap();
        let sig = vec![SignalId::new(&id, SignalKind::Extra(DV_SIGNAL.into()))];
        let v: Vec<f64> = (0..400)
            .map(|_| src.read_samples(&sig).unwrap().get(&sig[0]).unwrap())
            .collect();
        let mean = v.iter().sum::<f64>() / v.len() as f64;
        let sd = (v.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / v.len() as f64).sqrt();
        assert!((mean - 40.0).abs() < 0.05, "mean {mean}");
        assert!((sd - 0.1).abs() < 0.03, "sd {sd}");
    }

    #[test]
    fn gains_event_changes_the_config_and_restarts_bumplessly() {
        let mut sc = SimScenario::by_name("retune").unwrap();
        sc.loops[0].measurement = MeasurementConfig::ideal();
        let id = sc.loops[0].id.clone();
        let before = sc.loops[0].controller.gains;
        let mut src = SimSource::deterministic(sc.clone()).unwrap();
        let sig = signals(&id);
        // The step at 1500 s has settled by 2400 s; the event is at 2400 s.
        let k_event = (2400.0 / sc.dt.get()) as usize;
        assert_eq!(
            src.read_loop_config(&id).unwrap().controller.unwrap().gains,
            before
        );
        let samples: Vec<Sample> = (0..k_event + 200)
            .map(|_| src.read_samples(&sig).unwrap())
            .collect();
        let after = src.read_loop_config(&id).unwrap().controller.unwrap().gains;
        assert_ne!(after, before);
        match after {
            InstructionGains::PidIndependent { .. }
            | InstructionGains::VelocityIndependent { .. } => {}
            g => panic!("form changed: {g:?}"),
        }
        let cv = series(&samples, "FIC112", SignalKind::Cv);
        let worst = cv[k_event - 5..k_event + 20]
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f64::max);
        assert!(
            worst < 0.05,
            "output jumped by {worst} % at the gain change"
        );
    }

    #[test]
    fn manual_bump_holds_the_output() {
        let (_, samples) = run("flow-loop", 1000);
        let cv = series(&samples, "FIC101", SignalKind::Cv);
        let mode = series(&samples, "FIC101", SignalKind::Mode);
        // 95 s to 150 s at 0.25 s: CV held at 53 % in manual.
        assert_eq!(LoopMode::from_code(mode[500]), LoopMode::Manual);
        assert!((cv[500] - 53.0).abs() < 1e-12);
        assert_eq!(LoopMode::from_code(mode[100]), LoopMode::Auto);
    }

    #[test]
    fn cascade_inner_loop_follows_outer_output() {
        let (sc, samples) = run("cascade", 14400);
        let outer_cv = series(&samples, "LIC501", SignalKind::Cv);
        let inner_sp = series(&samples, "FIC502", SignalKind::Sp);
        let inner = &sc.loops[1];
        for k in [0, 500, 1500, 14399] {
            let want = inner.pv_span.from_percent(Percent::new(outer_cv[k])).get();
            assert!((inner_sp[k] - want).abs() < 1e-9);
        }
        let mode = series(&samples, "FIC502", SignalKind::Mode);
        assert_eq!(LoopMode::from_code(mode[10]), LoopMode::Cascade);
        // The level returns to its setpoint (55 %) after the outflow step at
        // 300 s; check the last 100 s of one hour.
        let level = series(&samples, "LIC501", SignalKind::Pv);
        let tail = &level[14000..14400];
        let mean = tail.iter().sum::<f64>() / tail.len() as f64;
        assert!((mean - 55.0).abs() < 1.0, "level mean {mean}");
    }

    #[test]
    fn external_oscillation_has_the_disturbance_period() {
        // 600 s at 0.5 s; count upward zero crossings of PV − SP in the last
        // 450 s: a 90 s sine gives 5 (±1).
        let (_, samples) = run("external-oscillation", 1200);
        let pv = series(&samples, "FIC601", SignalKind::Pv);
        let sp = series(&samples, "FIC601", SignalKind::Sp);
        let e: Vec<f64> = pv.iter().zip(&sp).map(|(p, s)| p - s).collect();
        let tail = &e[300..];
        let amp = tail.iter().fold(0.0f64, |m, v| m.max(v.abs()));
        assert!(amp > 1.0, "amplitude {amp}");
        // Count crossings with hysteresis of half the amplitude so that noise
        // near zero does not add crossings.
        let h = 0.5 * amp;
        let (mut below, mut crossings) = (false, 0);
        for &v in tail {
            if v < -h {
                below = true;
            } else if v > h && below {
                below = false;
                crossings += 1;
            }
        }
        assert!((4..=6).contains(&crossings), "{crossings} crossings");
    }

    #[test]
    fn every_scenario_stays_bounded_for_30_minutes() {
        for name in SimScenario::built_in_names() {
            let sc = SimScenario::by_name(name).unwrap();
            let n = (1800.0 / sc.dt.get()) as usize;
            let mut src = SimSource::deterministic(sc.clone()).unwrap();
            let sig = src.all_signals();
            for _ in 0..n {
                let s = src.read_samples(&sig).unwrap();
                for (id, v) in &s.values {
                    assert!(v.is_finite(), "{name}: {id} = {v}");
                    if id.kind == SignalKind::Cv {
                        assert!((-1e-9..=100.0 + 1e-9).contains(v), "{name}: {id} = {v}");
                    }
                }
            }
        }
    }

    #[test]
    fn rejects_unknown_loop_and_signal() {
        let sc = SimScenario::fopdt_basic().unwrap();
        let mut src = SimSource::deterministic(sc).unwrap();
        let other = LoopId("NOPE".into());
        assert!(src.read_loop_config(&other).is_err());
        assert!(
            src.read_samples(&[SignalId::new(&other, SignalKind::Pv)])
                .is_err()
        );
    }

    #[test]
    fn configuration_carries_the_controller_snapshot() {
        let sc = SimScenario::by_name("noisy-pressure").unwrap();
        let id = sc.loops[0].id.clone();
        let mut src = SimSource::deterministic(sc).unwrap();
        let cfg = src.read_loop_config(&id).unwrap();
        assert_eq!(cfg.kind, lt_core::config::LoopKind::Pid);
        assert!(cfg.controller.is_some());
        assert_eq!(cfg.action, lt_core::config::ControlAction::Direct);
    }
}
