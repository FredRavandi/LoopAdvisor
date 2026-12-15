//! Built-in simulated plant: a FOPDT process under ideal PI control.
//!
//! Time is simulated, not taken from the wall clock, so the same scenario and
//! seed always produce the same samples. Each call to `read_samples` advances
//! the simulation by one period.

use crate::source::{ReadOnlySource, SourceError};
use lt_core::config::{
    ConnectionStatus, ControlAction, ControllerIdentity, EquationForm, LoopConfig, LoopId,
    LoopKind, LoopMode, LoopSummary, Provenance, Sample, SignalId, SignalKind,
};
use lt_core::span::EuSpan;
use lt_core::units::{Eu, Percent, PercentPerPercent, Seconds};
use lt_sim::fopdt::{Fopdt, FopdtParams};
use lt_sim::noise::WhiteNoise;
use lt_sim::pi::{IdealPi, PiParams};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// A setpoint change at a given time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpStep {
    /// When the change happens, from the start of the run.
    pub at: Seconds,
    /// New setpoint, in PV engineering units.
    pub sp: Eu,
}

/// A simulation scenario. M0 builds scenarios in code; TOML files come in M2.
#[derive(Debug, Clone, PartialEq)]
pub struct SimScenario {
    /// Scenario name.
    pub name: String,
    /// Loop name.
    pub loop_id: LoopId,
    /// Sample and controller period.
    pub dt: Seconds,
    /// Process model (gain in %/%).
    pub process: FopdtParams,
    /// Controller gain.
    pub kc: PercentPerPercent,
    /// Controller integral time.
    pub ti: Seconds,
    /// PV span.
    pub pv_span: EuSpan,
    /// CV span.
    pub cv_span: EuSpan,
    /// Initial steady-state setpoint and PV, in PV engineering units.
    pub sp0: Eu,
    /// Initial steady-state CV, in % of span.
    pub cv0: Percent,
    /// Setpoint changes.
    pub sp_steps: Vec<SpStep>,
    /// Measurement noise standard deviation, in PV engineering units.
    pub noise_std: Eu,
    /// Random seed.
    pub seed: u64,
}

impl SimScenario {
    /// A basic flow-like loop: K = 1.2 %/%, τ = 8 s, θ = 2 s, PI with
    /// Kc = 0.8, Ti = 8 s (closed-loop time constant about 6 s), at 250 ms,
    /// with SP steps at 10 s and 60 s.
    pub fn fopdt_basic() -> Result<Self, SourceError> {
        let span = |lo: f64, hi: f64| {
            EuSpan::new(Eu::new(lo), Eu::new(hi))
                .map_err(|e| SourceError::InvalidConfig(e.to_string()))
        };
        Ok(Self {
            name: "fopdt-basic".into(),
            loop_id: LoopId("SIM_FIC100".into()),
            dt: Seconds::new(0.25),
            process: FopdtParams {
                k: PercentPerPercent::new(1.2),
                tau: Seconds::new(8.0),
                theta: Seconds::new(2.0),
            },
            kc: PercentPerPercent::new(0.8),
            ti: Seconds::new(8.0),
            pv_span: span(0.0, 250.0)?,
            cv_span: span(0.0, 100.0)?,
            sp0: Eu::new(100.0),
            cv0: Percent::new(40.0),
            sp_steps: vec![
                SpStep {
                    at: Seconds::new(10.0),
                    sp: Eu::new(125.0),
                },
                SpStep {
                    at: Seconds::new(60.0),
                    sp: Eu::new(110.0),
                },
            ],
            noise_std: Eu::new(0.5),
            seed: 1,
        })
    }

    /// Looks up a built-in scenario by name.
    pub fn by_name(name: &str) -> Result<Self, SourceError> {
        match name {
            "fopdt-basic" => Self::fopdt_basic(),
            other => Err(SourceError::InvalidConfig(format!(
                "unknown scenario '{other}' (available: fopdt-basic)"
            ))),
        }
    }
}

/// A simulated controller with one loop.
#[derive(Debug)]
pub struct SimSource {
    scenario: SimScenario,
    plant: Fopdt,
    controller: IdealPi,
    noise: WhiteNoise,
    n: u64,
    sp: Eu,
    cv_pct: f64,
    pv_pct: f64,
    start: SystemTime,
    max_samples: Option<u64>,
}

impl SimSource {
    /// Creates the source at steady state. `start` is the wall-clock time
    /// reported for the first sample; tests pass a fixed value so output is
    /// fully deterministic.
    pub fn new(scenario: SimScenario, start: SystemTime) -> Result<Self, SourceError> {
        let invalid = |e: lt_sim::SimError| SourceError::InvalidConfig(e.to_string());
        let pv0_pct = scenario.pv_span.to_percent(scenario.sp0).get();
        let cv0 = scenario.cv0.get();
        let plant = Fopdt::new(scenario.process, scenario.dt, pv0_pct, cv0).map_err(invalid)?;
        let controller = IdealPi::new(
            PiParams {
                kc: scenario.kc,
                ti: scenario.ti,
                action: ControlAction::Reverse,
                cv_lo: 0.0,
                cv_hi: 100.0,
            },
            scenario.dt,
            cv0,
        )
        .map_err(invalid)?;
        let noise = WhiteNoise::new(scenario.noise_std.get(), scenario.seed);
        Ok(Self {
            sp: scenario.sp0,
            cv_pct: cv0,
            pv_pct: pv0_pct,
            plant,
            controller,
            noise,
            n: 0,
            start,
            max_samples: None,
            scenario,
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

    fn config(&self) -> LoopConfig {
        LoopConfig {
            id: self.scenario.loop_id.clone(),
            kind: LoopKind::Simulated,
            pv_span: self.scenario.pv_span,
            cv_span: self.scenario.cv_span,
            form: EquationForm::Dependent,
            action: ControlAction::Reverse,
            update_period: self.scenario.dt,
            pv_unit: None,
            cv_unit: Some("%".into()),
            provenance: Provenance {
                verified: true,
                source: format!("simulation scenario '{}'", self.scenario.name),
            },
        }
    }

    fn value_of(&self, kind: &SignalKind, measured_pv: f64) -> Option<f64> {
        match kind {
            SignalKind::Pv => Some(measured_pv),
            SignalKind::Sp => Some(self.sp.get()),
            SignalKind::Cv => Some(self.cv_pct),
            SignalKind::Mode => Some(LoopMode::Auto.code()),
            SignalKind::Extra(_) => None,
        }
    }
}

impl ReadOnlySource for SimSource {
    fn identity(&mut self) -> Result<ControllerIdentity, SourceError> {
        Ok(ControllerIdentity {
            name: format!("Simulator ({})", self.scenario.name),
            catalog: "SIM".into(),
            firmware: env!("CARGO_PKG_VERSION").into(),
        })
    }

    fn list_loops(&mut self) -> Result<Vec<LoopSummary>, SourceError> {
        Ok(vec![LoopSummary {
            id: self.scenario.loop_id.clone(),
            kind: LoopKind::Simulated,
        }])
    }

    fn read_loop_config(&mut self, id: &LoopId) -> Result<LoopConfig, SourceError> {
        if *id == self.scenario.loop_id {
            Ok(self.config())
        } else {
            Err(SourceError::UnknownLoop(id.clone()))
        }
    }

    fn read_samples(&mut self, signals: &[SignalId]) -> Result<Sample, SourceError> {
        if self.max_samples.is_some_and(|max| self.n >= max) {
            return Err(SourceError::EndOfData);
        }
        for s in signals {
            if s.loop_id != self.scenario.loop_id || matches!(s.kind, SignalKind::Extra(_)) {
                return Err(SourceError::UnknownSignal(s.clone()));
            }
        }
        let t = self.scenario.dt * self.n as f64;
        if let Some(step) = self
            .scenario
            .sp_steps
            .iter()
            .rev()
            .find(|s| s.at.get() <= t.get() + 1e-12)
        {
            self.sp = step.sp;
        }
        // Measure PV, then run the controller on it, then advance the plant
        // with the new CV held for one period.
        let measured_pv = self
            .scenario
            .pv_span
            .from_percent(Percent::new(self.pv_pct))
            .get()
            + self.noise.sample();
        let sp_pct = self.scenario.pv_span.to_percent(self.sp).get();
        let pv_meas_pct = self.scenario.pv_span.to_percent(Eu::new(measured_pv)).get();
        self.cv_pct = self.controller.update(sp_pct, pv_meas_pct);

        let mut values = Vec::with_capacity(signals.len());
        for s in signals {
            let v = self
                .value_of(&s.kind, measured_pv)
                .ok_or_else(|| SourceError::UnknownSignal(s.clone()))?;
            values.push((s.clone(), v));
        }
        self.pv_pct = self.plant.step(self.cv_pct);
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

    fn run(n: usize) -> Vec<Sample> {
        let sc = SimScenario::fopdt_basic().unwrap();
        let sig = signals(&sc.loop_id);
        let mut src = SimSource::deterministic(sc).unwrap();
        (0..n).map(|_| src.read_samples(&sig).unwrap()).collect()
    }

    #[test]
    fn same_seed_gives_identical_samples() {
        assert_eq!(run(500), run(500));
    }

    #[test]
    fn works_as_a_trait_object() {
        let sc = SimScenario::fopdt_basic().unwrap();
        let sig = signals(&sc.loop_id);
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
    }

    #[test]
    fn closed_loop_tracks_setpoint() {
        // After the SP step to 125 at t = 10 s, PV must settle near 125 well
        // before the next step at 60 s.
        let samples = run(240); // 60 s at 0.25 s
        let sc = SimScenario::fopdt_basic().unwrap();
        let pv_id = SignalId::new(&sc.loop_id, SignalKind::Pv);
        let tail: Vec<f64> = samples[200..240]
            .iter()
            .map(|s| s.get(&pv_id).unwrap())
            .collect();
        let mean = tail.iter().sum::<f64>() / tail.len() as f64;
        assert!((mean - 125.0).abs() < 1.0, "PV mean {mean}");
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
}
