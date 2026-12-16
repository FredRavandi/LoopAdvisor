//! Replay source against the golden files in `testdata/replay`.

use lt_comms::{ReadOnlySource, ReplaySource, SourceError};
use lt_core::config::{
    ConnectionStatus, ControlAction, EquationForm, LoopConfig, LoopId, LoopKind, Provenance,
    SignalId, SignalKind,
};
use lt_core::span::EuSpan;
use lt_core::time::format_utc;
use lt_core::units::{Eu, Seconds};
use std::path::PathBuf;

fn testdata(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/replay")
        .join(name)
}

fn sig(loop_id: &str, kind: SignalKind) -> SignalId {
    SignalId::new(&LoopId(loop_id.into()), kind)
}

#[test]
fn reads_golden_session_with_meta() {
    let mut src = ReplaySource::open_session(testdata("basic.csv")).unwrap();
    assert_eq!(src.len(), 5);
    assert_eq!(src.identity().unwrap().catalog, "1756-L85E");
    let loops = src.list_loops().unwrap();
    assert_eq!(loops.len(), 1);
    assert_eq!(loops[0].kind, LoopKind::Pide);
    let cfg = src.read_loop_config(&LoopId("FIC101".into())).unwrap();
    assert_eq!(cfg.pv_span.hi(), Eu::new(250.0));

    let want = [sig("FIC101", SignalKind::Sp), sig("FIC101", SignalKind::Pv)];
    let s0 = src.read_samples(&want).unwrap();
    assert_eq!(s0.t, Seconds::new(0.0));
    assert_eq!(format_utc(s0.utc), "2026-12-15T09:30:00.000Z");
    assert_eq!(s0.values[0].1, 100.0);
    let _ = src.read_samples(&want).unwrap();
    let s2 = src.read_samples(&want).unwrap();
    assert_eq!(s2.get(&want[0]), Some(125.0));
    // Row 4 has an empty PV cell: a gap, read as NaN.
    let s3 = src.read_samples(&want).unwrap();
    assert!(s3.get(&want[1]).unwrap().is_nan());
    let _ = src.read_samples(&want).unwrap();
    assert!(matches!(
        src.read_samples(&want),
        Err(SourceError::EndOfData)
    ));
    assert_eq!(src.status(), ConnectionStatus::Finished);
}

#[test]
fn rejects_unknown_signal() {
    let mut src = ReplaySource::open_session(testdata("basic.csv")).unwrap();
    let err = src
        .read_samples(&[sig("FIC101", SignalKind::Extra("x".into()))])
        .unwrap_err();
    assert!(matches!(err, SourceError::UnknownSignal(_)));
}

#[test]
fn reads_simple_historian_import() {
    let cfg = LoopConfig {
        id: LoopId("LIC200".into()),
        kind: LoopKind::Custom,
        pv_span: EuSpan::new(Eu::new(0.0), Eu::new(100.0)).unwrap(),
        cv_span: EuSpan::percent(),
        form: EquationForm::Dependent,
        action: ControlAction::Direct,
        update_period: Seconds::new(1.0),
        pv_unit: Some("%".into()),
        cv_unit: Some("%".into()),
        provenance: Provenance {
            verified: false,
            source: "entered by user".into(),
        },
        controller: None,
        links: Vec::new(),
        task_period: None,
    };
    let mut src = ReplaySource::open_simple(testdata("historian_simple.csv"), cfg).unwrap();
    let want = [sig("LIC200", SignalKind::Cv)];
    let values: Vec<f64> = (0..3)
        .map(|_| src.read_samples(&want).unwrap().values[0].1)
        .collect();
    assert_eq!(values, vec![30.0, 30.0, 32.5]);
}

#[test]
fn rejects_malformed_files_with_typed_errors() {
    for name in [
        "bad_missing_utc.csv",
        "bad_not_increasing.csv",
        "bad_number.csv",
    ] {
        let err = ReplaySource::open_session(testdata(name)).unwrap_err();
        assert!(
            matches!(err, SourceError::InvalidData { .. }),
            "{name}: {err}"
        );
    }
    let err = ReplaySource::open_session(testdata("does_not_exist.csv")).unwrap_err();
    assert!(matches!(
        err,
        SourceError::InvalidData { .. } | SourceError::Io { .. }
    ));
}

#[test]
fn session_without_meta_has_no_config() {
    let mut src = ReplaySource::open_session(testdata("no_meta.csv")).unwrap();
    assert!(src.meta().is_none());
    assert!(matches!(
        src.read_loop_config(&LoopId("TIC300".into())),
        Err(SourceError::NotAvailable(_))
    ));
}
