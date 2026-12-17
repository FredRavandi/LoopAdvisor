//! Conversions between a loop's analysis state and the analysis file
//! (`<session>.analysis.json`, `lt-report::analysis_file`).
//!
//! The file stores plain names so that it stays readable and survives
//! renamed Rust types. A name this program does not know falls back to the
//! default instead of failing: an analysis file from a newer release still
//! opens, with what this release understands.

use crate::analysis::{Method, Structure};
use crate::app::{ChoiceKind, LoopState, ModelChoice};
use lt_core::config::SignalId;
use lt_diag::step_test::TestKind;
use lt_ident::fit::ModelKind;
use lt_report::analysis_file::{LoopAnalysis, SavedModel};
use lt_tuning::rules::Rule;

fn method_name(m: Method) -> &'static str {
    match m {
        Method::Auto => "auto",
        Method::OpenLoop => "open",
        Method::ClosedLoop => "closed",
    }
}

fn method_from(s: &str) -> Method {
    match s {
        "open" => Method::OpenLoop,
        "closed" => Method::ClosedLoop,
        _ => Method::Auto,
    }
}

fn structure_name(s: Structure) -> &'static str {
    match s {
        Structure::Auto => "auto",
        Structure::Kind(ModelKind::Fopdt) => "fopdt",
        Structure::Kind(ModelKind::Sopdt) => "sopdt",
        Structure::Kind(ModelKind::Ipdt) => "ipdt",
        Structure::Kind(ModelKind::IpdtLag) => "ipdt_lag",
    }
}

fn structure_from(s: &str) -> Structure {
    match s {
        "fopdt" => Structure::Kind(ModelKind::Fopdt),
        "sopdt" => Structure::Kind(ModelKind::Sopdt),
        "ipdt" => Structure::Kind(ModelKind::Ipdt),
        "ipdt_lag" => Structure::Kind(ModelKind::IpdtLag),
        _ => Structure::Auto,
    }
}

fn choice_name(c: ChoiceKind) -> &'static str {
    match c {
        ChoiceKind::Slow => "slow",
        ChoiceKind::Medium => "medium",
        ChoiceKind::Fast => "fast",
        ChoiceKind::Rule => "rule",
        ChoiceKind::Current => "current",
        ChoiceKind::Manual => "manual",
    }
}

fn choice_from(s: &str) -> ChoiceKind {
    match s {
        "slow" => ChoiceKind::Slow,
        "fast" => ChoiceKind::Fast,
        "rule" => ChoiceKind::Rule,
        "current" => ChoiceKind::Current,
        "manual" => ChoiceKind::Manual,
        _ => ChoiceKind::Medium,
    }
}

fn rule_from(name: &str) -> Option<Rule> {
    Rule::ALL.into_iter().find(|r| r.info().name == name)
}

fn test_kind_name(k: TestKind) -> &'static str {
    match k {
        TestKind::OpenLoop => "open_loop",
        TestKind::ClosedLoop => "closed_loop",
    }
}

fn test_kind_from(s: &str) -> Option<TestKind> {
    match s {
        "open_loop" => Some(TestKind::OpenLoop),
        "closed_loop" => Some(TestKind::ClosedLoop),
        _ => None,
    }
}

/// What to save for one loop.
pub fn save(st: &LoopState) -> LoopAnalysis {
    LoopAnalysis {
        window: st.window,
        method: method_name(st.method).into(),
        structure: structure_name(st.structure).into(),
        model: st.model.as_ref().map(|m| SavedModel {
            model: m.model,
            source: m.source.clone(),
            window: m.window,
        }),
        y0: st.y0,
        u0: st.u0,
        choice: choice_name(st.choice).into(),
        rule: Some(st.rule.info().name.into()),
        lambda: st.lambda,
        manual: st.manual,
        checklist: st.checklist,
        test_kind: st.test_kind.map(|k| test_kind_name(k).into()),
        safe: st.safe,
        armed_at: st.armed_at,
        step_at: st.step_at.clone(),
        tests: st.tests.clone(),
        before: st.before.clone(),
        applied: st.applied,
        notes: st.notes.clone(),
        ff_dv: st.ff_dv.as_ref().map(ToString::to_string),
        ff_span: st.ff_span,
        ff_unit: st.ff_unit.clone(),
    }
}

/// Puts saved choices into `st`. Results (fits, tuning, diagnostics,
/// verification) are not saved; they are recomputed when the tabs are shown.
pub fn restore(st: &mut LoopState, a: &LoopAnalysis) {
    st.window = a.window;
    st.method = method_from(&a.method);
    st.structure = structure_from(&a.structure);
    st.model = a.model.as_ref().map(|m| ModelChoice {
        model: m.model,
        source: m.source.clone(),
        window: m.window,
    });
    st.y0 = a.y0;
    st.u0 = a.u0;
    st.choice = choice_from(&a.choice);
    if let Some(r) = a.rule.as_deref().and_then(rule_from) {
        st.rule = r;
    }
    st.lambda = a.lambda;
    st.manual = a.manual;
    st.checklist = a.checklist;
    st.test_kind = a.test_kind.as_deref().and_then(test_kind_from);
    st.safe = a.safe;
    st.armed_at = a.armed_at;
    st.step_at = a.step_at.clone();
    st.tests = a.tests.clone();
    st.before = a.before.clone();
    st.applied = a.applied;
    st.notes = a.notes.clone();
    st.ff_dv = a.ff_dv.as_deref().and_then(SignalId::parse);
    st.ff_span = a.ff_span;
    st.ff_unit = a.ff_unit.clone();
    // Anything computed from the old state is stale.
    st.tune = None;
    st.tune_error = None;
    st.tune_pending = None;
    st.verify = None;
    st.verify_error = None;
    st.verify_pending = None;
    st.ff = None;
    st.ff_error = None;
    st.ff_pending = None;
}

#[cfg(test)]
mod tests {
    use super::*;
    use lt_core::config::{ControlAction, EquationForm, LoopConfig, LoopId, LoopKind, Provenance};
    use lt_core::span::EuSpan;
    use lt_core::units::{PercentPerPercent, Seconds};
    use lt_sim::process::ProcessModel;

    fn cfg() -> LoopConfig {
        LoopConfig {
            id: LoopId("FIC100".into()),
            kind: LoopKind::Ppid,
            pv_span: EuSpan::percent(),
            cv_span: EuSpan::percent(),
            form: EquationForm::Dependent,
            action: ControlAction::Reverse,
            update_period: Seconds::new(0.25),
            pv_unit: None,
            cv_unit: None,
            provenance: Provenance {
                verified: true,
                source: "test".into(),
            },
            controller: None,
            links: Vec::new(),
            task_period: None,
        }
    }

    #[test]
    fn every_choice_survives_a_save_and_restore() {
        let mut a = LoopState::new(&cfg());
        a.window = Some((10.0, 500.0));
        a.method = Method::ClosedLoop;
        a.structure = Structure::Kind(ModelKind::IpdtLag);
        a.model = Some(ModelChoice {
            model: ProcessModel::Fopdt {
                k: PercentPerPercent::new(1.5),
                tau: Seconds::new(12.0),
                theta: Seconds::new(3.0),
            },
            source: "FOPDT identified in closed loop".into(),
            window: Some((10.0, 500.0)),
        });
        a.choice = ChoiceKind::Rule;
        a.rule = Rule::SimcPi;
        a.lambda = Some(7.5);
        a.manual = [2.0, 30.0, 1.0];
        a.checklist = [true, false, true, false, true];
        a.test_kind = Some(TestKind::ClosedLoop);
        a.safe = [20.0, 80.0];
        a.armed_at = Some(33.0);
        a.step_at = Some((120.0, "setpoint step".into()));
        a.notes = "checked with the operator".into();
        a.ff_dv = SignalId::parse("FIC100.dv");
        a.ff_span = [10.0, 250.0];
        a.ff_unit = "m3/h".into();
        let saved = save(&a);
        let text = serde_json::to_string(&saved).unwrap();
        let back: LoopAnalysis = serde_json::from_str(&text).unwrap();
        let mut b = LoopState::new(&cfg());
        restore(&mut b, &back);
        assert_eq!(b.window, a.window);
        assert_eq!(b.method, a.method);
        assert_eq!(b.structure, a.structure);
        assert_eq!(b.model, a.model);
        assert_eq!(b.model.as_ref().unwrap().window, Some((10.0, 500.0)));
        assert_eq!(b.choice, ChoiceKind::Rule);
        assert_eq!(b.rule, Rule::SimcPi);
        assert_eq!(b.lambda, Some(7.5));
        assert_eq!(b.manual, a.manual);
        assert_eq!(b.checklist, a.checklist);
        assert_eq!(b.test_kind, Some(TestKind::ClosedLoop));
        assert_eq!(b.safe, a.safe);
        assert_eq!(b.step_at, a.step_at);
        assert_eq!(b.notes, a.notes);
        assert_eq!(b.ff_dv, a.ff_dv);
        assert_eq!(b.ff_span, [10.0, 250.0]);
        assert_eq!(b.ff_unit, "m3/h");
    }

    #[test]
    fn an_analysis_file_from_before_feedforward_still_loads() {
        // The file an M5 build wrote has no feedforward keys.
        let old = r#"{"window":[0.0,500.0],"method":"auto","structure":"auto","y0":40.0,"u0":45.0,"notes":"kept"}"#;
        let a: LoopAnalysis = serde_json::from_str(old).unwrap();
        let mut st = LoopState::new(&cfg());
        restore(&mut st, &a);
        assert_eq!(st.window, Some((0.0, 500.0)));
        assert_eq!(st.notes, "kept");
        assert_eq!(st.ff_dv, None);
        assert_eq!(st.ff_span, [0.0, 100.0]);
    }

    #[test]
    fn restoring_clears_a_stale_feedforward() {
        let mut st = LoopState::new(&cfg());
        st.ff_error = Some("old".into());
        restore(&mut st, &LoopAnalysis::default());
        assert!(st.ff.is_none() && st.ff_error.is_none() && st.ff_pending.is_none());
    }

    #[test]
    fn unknown_names_fall_back_to_defaults() {
        let a = LoopAnalysis {
            method: "from-the-future".into(),
            structure: "x".into(),
            choice: "y".into(),
            rule: Some("No such rule".into()),
            test_kind: Some("z".into()),
            ..LoopAnalysis::default()
        };
        let mut st = LoopState::new(&cfg());
        let rule = st.rule;
        restore(&mut st, &a);
        assert_eq!(st.method, Method::Auto);
        assert_eq!(st.structure, Structure::Auto);
        assert_eq!(st.choice, ChoiceKind::Medium);
        assert_eq!(st.rule, rule);
        assert_eq!(st.test_kind, None);
    }

    #[test]
    fn every_rule_name_is_found_again() {
        for r in Rule::ALL {
            assert_eq!(rule_from(r.info().name), Some(r));
        }
    }
}
