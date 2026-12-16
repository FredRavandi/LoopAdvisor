//! Automatic event markers for the live trend (`SPEC.md` §8): setpoint
//! step, CV step in Manual, mode change, configuration change and comms
//! gap.
//!
//! The detector is a small state machine fed one sample at a time. It is
//! pure: no I/O, no clock, no threads.
//!
//! Definitions (thresholds are fields of [`EventThresholds`]):
//!
//! - **SP step:** |SP(k) − SP(k−1)| ≥ `sp_step` × PV span between two
//!   consecutive valid samples. A slow ramp is not a step.
//! - **CV step in Manual:** |CV(k) − CV(k−1)| ≥ `cv_step` × CV span while
//!   the mode is Manual in both samples. These are the open-loop steps that
//!   identification (M4) can use.
//! - **Mode change:** the mode differs from the previous known mode.
//!   Changes to or from `Unknown` are ignored, so a missing read does not
//!   create two events.
//! - **Configuration change:** a re-read [`LoopConfig`] differs from the
//!   previous one in spans, form, action, update period, units or tuning.
//!   The provenance text is not compared.
//! - **Comms gap:** t(k) − t(k−1) > `gap_factor` × the poll period.
//!
//! A sample value that is not finite (a failed read) is skipped for SP and
//! CV, and the previous valid value is kept.

use lt_core::config::{LoopConfig, LoopMode};
use lt_core::units::Seconds;

/// Thresholds for event detection.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EventThresholds {
    /// Smallest SP change counted as a step, as a fraction of the PV span.
    pub sp_step: f64,
    /// Smallest CV change in Manual counted as a step, as a fraction of the
    /// CV span.
    pub cv_step: f64,
    /// A sample interval longer than this many poll periods is a gap.
    pub gap_factor: f64,
}

impl Default for EventThresholds {
    /// 0.5 % of span for steps; a gap is more than 3 poll periods.
    fn default() -> Self {
        Self {
            sp_step: 0.005,
            cv_step: 0.005,
            gap_factor: 3.0,
        }
    }
}

/// What happened.
#[derive(Debug, Clone, PartialEq)]
pub enum EventKind {
    /// Setpoint step, engineering units.
    SpStep {
        /// SP before.
        from: f64,
        /// SP after.
        to: f64,
    },
    /// CV step while in Manual, engineering units.
    CvStepManual {
        /// CV before.
        from: f64,
        /// CV after.
        to: f64,
    },
    /// Mode change.
    ModeChange {
        /// Mode before.
        from: LoopMode,
        /// Mode after.
        to: LoopMode,
    },
    /// The configuration changed.
    ConfigChange {
        /// Which parts changed, for example `["tuning"]`.
        what: Vec<&'static str>,
    },
    /// No sample for longer than the gap threshold.
    CommsGap {
        /// The interval between the two samples around the gap.
        duration: Seconds,
    },
}

impl EventKind {
    /// Short label for a trend marker.
    pub fn label(&self) -> String {
        match self {
            EventKind::SpStep { from, to } => format!("SP step {from:.4} → {to:.4}"),
            EventKind::CvStepManual { from, to } => {
                format!("CV step in Manual {from:.4} → {to:.4}")
            }
            EventKind::ModeChange { from, to } => format!("mode {from:?} → {to:?}"),
            EventKind::ConfigChange { what } => {
                format!("configuration changed: {}", what.join(", "))
            }
            EventKind::CommsGap { duration } => format!("comms gap {:.2} s", duration.get()),
        }
    }
}

/// An event at a sample time.
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    /// Time of the sample at which the event was seen.
    pub t: Seconds,
    /// What happened.
    pub kind: EventKind,
}

/// The fast signals of one loop at one sample.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoopPoint {
    /// Sample time.
    pub t: Seconds,
    /// Setpoint, engineering units (NaN if not read).
    pub sp: f64,
    /// Controller output, engineering units (NaN if not read).
    pub cv: f64,
    /// Mode.
    pub mode: LoopMode,
}

/// Event detector for one loop.
#[derive(Debug, Clone)]
pub struct EventDetector {
    thresholds: EventThresholds,
    pv_span: f64,
    cv_span: f64,
    poll_period: Seconds,
    last_t: Option<Seconds>,
    last_sp: Option<f64>,
    last_cv: Option<(f64, LoopMode)>,
    last_mode: Option<LoopMode>,
    last_config: Option<LoopConfig>,
}

impl EventDetector {
    /// A detector for a loop with the given configuration, polled every
    /// `poll_period`.
    pub fn new(thresholds: EventThresholds, config: &LoopConfig, poll_period: Seconds) -> Self {
        Self {
            thresholds,
            pv_span: config.pv_span.width().get().abs(),
            cv_span: config.cv_span.width().get().abs(),
            poll_period,
            last_t: None,
            last_sp: None,
            last_cv: None,
            last_mode: None,
            last_config: Some(config.clone()),
        }
    }

    /// Feeds one sample and returns the events it shows.
    pub fn push(&mut self, p: LoopPoint) -> Vec<Event> {
        let mut out = Vec::new();
        let mut emit = |kind| out.push(Event { t: p.t, kind });
        if let Some(t0) = self.last_t {
            let dt = p.t.get() - t0.get();
            if dt > self.thresholds.gap_factor * self.poll_period.get() {
                emit(EventKind::CommsGap {
                    duration: Seconds::new(dt),
                });
            }
        }
        self.last_t = Some(p.t);

        if p.sp.is_finite() {
            if let Some(sp0) = self.last_sp
                && (p.sp - sp0).abs() >= self.thresholds.sp_step * self.pv_span
                && p.sp != sp0
            {
                emit(EventKind::SpStep {
                    from: sp0,
                    to: p.sp,
                });
            }
            self.last_sp = Some(p.sp);
        }

        if p.cv.is_finite() {
            if let Some((cv0, mode0)) = self.last_cv
                && mode0 == LoopMode::Manual
                && p.mode == LoopMode::Manual
                && (p.cv - cv0).abs() >= self.thresholds.cv_step * self.cv_span
                && p.cv != cv0
            {
                emit(EventKind::CvStepManual {
                    from: cv0,
                    to: p.cv,
                });
            }
            self.last_cv = Some((p.cv, p.mode));
        }

        if p.mode != LoopMode::Unknown {
            if let Some(m0) = self.last_mode
                && m0 != p.mode
            {
                emit(EventKind::ModeChange {
                    from: m0,
                    to: p.mode,
                });
            }
            self.last_mode = Some(p.mode);
        }
        out
    }

    /// Feeds a re-read configuration. Returns an event if it changed, and
    /// takes the new spans for later step thresholds.
    pub fn config(&mut self, t: Seconds, config: &LoopConfig) -> Option<Event> {
        let what = match &self.last_config {
            Some(old) => config_diff(old, config),
            None => Vec::new(),
        };
        self.pv_span = config.pv_span.width().get().abs();
        self.cv_span = config.cv_span.width().get().abs();
        self.last_config = Some(config.clone());
        (!what.is_empty()).then_some(Event {
            t,
            kind: EventKind::ConfigChange { what },
        })
    }
}

/// The parts of a loop configuration that differ.
pub fn config_diff(a: &LoopConfig, b: &LoopConfig) -> Vec<&'static str> {
    let mut what = Vec::new();
    if a.pv_span != b.pv_span {
        what.push("PV span");
    }
    if a.cv_span != b.cv_span {
        what.push("CV span");
    }
    if a.form != b.form {
        what.push("equation form");
    }
    if a.action != b.action {
        what.push("control action");
    }
    if a.update_period != b.update_period {
        what.push("update period");
    }
    if a.pv_unit != b.pv_unit || a.cv_unit != b.cv_unit {
        what.push("units");
    }
    if a.controller != b.controller {
        what.push("tuning");
    }
    what
}

#[cfg(test)]
mod tests {
    use super::*;
    use lt_core::config::{ControlAction, EquationForm, LoopId, LoopKind, Provenance};
    use lt_core::span::EuSpan;
    use lt_core::units::Eu;

    fn config() -> LoopConfig {
        LoopConfig {
            id: LoopId("FIC101".into()),
            kind: LoopKind::Pide,
            pv_span: EuSpan::new(Eu::new(0.0), Eu::new(200.0)).unwrap(),
            cv_span: EuSpan::new(Eu::new(0.0), Eu::new(100.0)).unwrap(),
            form: EquationForm::Dependent,
            action: ControlAction::Reverse,
            update_period: Seconds::new(0.1),
            pv_unit: None,
            cv_unit: None,
            provenance: Provenance {
                source: "test".into(),
                verified: true,
            },
            controller: None,
            links: Vec::new(),
            task_period: None,
        }
    }

    fn pt(t: f64, sp: f64, cv: f64, mode: LoopMode) -> LoopPoint {
        LoopPoint {
            t: Seconds::new(t),
            sp,
            cv,
            mode,
        }
    }

    fn kinds(d: &mut EventDetector, pts: &[LoopPoint]) -> Vec<EventKind> {
        pts.iter()
            .flat_map(|p| d.push(*p))
            .map(|e| e.kind)
            .collect()
    }

    fn detector() -> EventDetector {
        EventDetector::new(EventThresholds::default(), &config(), Seconds::new(0.25))
    }

    #[test]
    fn sp_steps_but_not_ramps_or_noise() {
        let mut d = detector();
        // PV span 200: the step threshold is 1.0 EU.
        let ev = kinds(
            &mut d,
            &[
                pt(0.0, 50.0, 30.0, LoopMode::Auto),
                pt(0.25, 50.5, 30.0, LoopMode::Auto),
                pt(0.5, 51.0, 30.0, LoopMode::Auto),
                pt(0.75, 60.0, 30.0, LoopMode::Auto),
                pt(1.0, f64::NAN, 30.0, LoopMode::Auto),
                pt(1.25, 60.0, 30.0, LoopMode::Auto),
            ],
        );
        assert_eq!(
            ev,
            vec![EventKind::SpStep {
                from: 51.0,
                to: 60.0
            }]
        );
    }

    #[test]
    fn cv_steps_only_in_manual() {
        let mut d = detector();
        let ev = kinds(
            &mut d,
            &[
                pt(0.0, 50.0, 30.0, LoopMode::Auto),
                pt(0.25, 50.0, 40.0, LoopMode::Auto),
                pt(0.5, 50.0, 40.0, LoopMode::Manual),
                pt(0.75, 50.0, 45.0, LoopMode::Manual),
                pt(1.0, 50.0, 45.2, LoopMode::Manual),
            ],
        );
        assert_eq!(
            ev,
            vec![
                EventKind::ModeChange {
                    from: LoopMode::Auto,
                    to: LoopMode::Manual
                },
                EventKind::CvStepManual {
                    from: 40.0,
                    to: 45.0
                },
            ]
        );
    }

    #[test]
    fn unknown_mode_is_not_a_change() {
        let mut d = detector();
        let ev = kinds(
            &mut d,
            &[
                pt(0.0, 50.0, 30.0, LoopMode::Auto),
                pt(0.25, 50.0, 30.0, LoopMode::Unknown),
                pt(0.5, 50.0, 30.0, LoopMode::Auto),
                pt(0.75, 50.0, 30.0, LoopMode::Cascade),
            ],
        );
        assert_eq!(
            ev,
            vec![EventKind::ModeChange {
                from: LoopMode::Auto,
                to: LoopMode::Cascade
            }]
        );
    }

    #[test]
    fn gaps_longer_than_three_periods() {
        let mut d = detector();
        let ev = kinds(
            &mut d,
            &[
                pt(0.0, 50.0, 30.0, LoopMode::Auto),
                pt(0.7, 50.0, 30.0, LoopMode::Auto),
                pt(2.7, 50.0, 30.0, LoopMode::Auto),
            ],
        );
        assert_eq!(ev.len(), 1);
        match &ev[0] {
            EventKind::CommsGap { duration } => assert!((duration.get() - 2.0).abs() < 1e-12),
            e => panic!("{e:?}"),
        }
    }

    #[test]
    fn configuration_changes() {
        let mut d = detector();
        let mut c = config();
        assert_eq!(d.config(Seconds::new(1.0), &c), None);
        c.provenance.source = "re-read".into();
        assert_eq!(d.config(Seconds::new(2.0), &c), None);
        c.action = ControlAction::Direct;
        c.update_period = Seconds::new(0.2);
        let e = d.config(Seconds::new(3.0), &c).unwrap();
        assert_eq!(e.t, Seconds::new(3.0));
        assert_eq!(
            e.kind,
            EventKind::ConfigChange {
                what: vec!["control action", "update period"]
            }
        );
        // The new PV span sets the step threshold: 0.5 % of 20 EU is 0.1 EU.
        c.pv_span = EuSpan::new(Eu::new(0.0), Eu::new(20.0)).unwrap();
        assert!(d.config(Seconds::new(4.0), &c).is_some());
        let ev = kinds(
            &mut d,
            &[
                pt(5.0, 10.0, 30.0, LoopMode::Auto),
                pt(5.25, 10.2, 30.0, LoopMode::Auto),
            ],
        );
        assert_eq!(ev.len(), 1);
    }

    #[test]
    fn labels() {
        let l = EventKind::ConfigChange {
            what: vec!["tuning"],
        }
        .label();
        assert_eq!(l, "configuration changed: tuning");
        assert!(
            EventKind::CommsGap {
                duration: Seconds::new(1.5)
            }
            .label()
            .contains("1.50 s")
        );
    }
}
