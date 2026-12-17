//! End to end on the `retune` simulation scenario (M5 acceptance): record
//! a loop, identify a model, tune, let the "engineer" change the gains (the
//! scenario's `gains` event), detect the change from the configuration
//! read, step the setpoint, verify, and write the report in all formats.

#![allow(clippy::unwrap_used, clippy::expect_used)] // Test helpers outside #[test] functions.

use lt_comms::scenario::SimScenario;
use lt_comms::sim::SimSource;
use lt_comms::source::ReadOnlySource;
use lt_core::config::{LoopConfig, SignalId, SignalKind};
use lt_core::units::{Eu, Percent};
use lt_diag::input::{DiagThresholds, LoopData};
use lt_diag::verify::{Verdict, VerifyThresholds};
use lt_report::analysis::{
    IdentJob, Method, Structure, TuneChoice, TuneJob, run_identify, run_tune,
};
use lt_report::report::build::{Parts, build, rules_considered, utc_text, windows_user};
use lt_report::report::{ADVISORY, Meta, ReportData, Row, write_report};
use lt_report::sha256::sha256_hex;
use lt_report::verify::{AppliedRecord, BeforeRecord, HowApplied, VerifyJob, Window, run_verify};
use lt_tuning::envelope::ModelErrors;
use lt_tuning::presets::Speed;
use std::time::SystemTime;

struct Recorded {
    cfg_before: LoopConfig,
    cfg_after: LoopConfig,
    before: Window,
    after: Window,
    identity: lt_core::config::ControllerIdentity,
}

fn record() -> Recorded {
    let sc = SimScenario::by_name("retune").unwrap();
    let spec = sc.loops[0].clone();
    let id = spec.id.clone();
    let mut src = SimSource::deterministic(sc.clone()).unwrap();
    let cfg_before = src.read_loop_config(&id).unwrap();
    let sig: Vec<SignalId> = [
        SignalKind::Pv,
        SignalKind::Sp,
        SignalKind::Cv,
        SignalKind::Mode,
    ]
    .into_iter()
    .map(|k| SignalId::new(&id, k))
    .collect();
    let mut before = Window {
        mode: Some(Vec::new()),
        ..Window::default()
    };
    let mut after = before.clone();
    for _ in 0..(4800.0 / sc.dt.get()) as usize {
        let s = src.read_samples(&sig).unwrap();
        let t = s.t.get();
        let w = if t < 2400.0 { &mut before } else { &mut after };
        w.t.push(t);
        w.pv.push(spec.pv_span.to_percent(Eu::new(s.values[0].1)).get());
        w.sp.push(spec.pv_span.to_percent(Eu::new(s.values[1].1)).get());
        w.cv.push(s.values[2].1);
        if let Some(m) = &mut w.mode {
            m.push(s.values[3].1);
        }
    }
    let cfg_after = src.read_loop_config(&id).unwrap();
    Recorded {
        cfg_before,
        cfg_after,
        before,
        after,
        identity: src.identity().unwrap(),
    }
}

#[test]
fn record_identify_tune_change_verify_report() {
    let rec = record();
    let cfg = &rec.cfg_before;

    // The configuration read shows the change (detection on live sources).
    let g_before = cfg.controller.unwrap().gains;
    let g_after = rec.cfg_after.controller.unwrap().gains;
    assert_ne!(g_before, g_after, "the gains event must show in the config");

    // Identify from the window before the change (closed loop).
    let ident = run_identify(&IdentJob {
        id: 1,
        config: cfg.clone(),
        t: rec.before.t.clone(),
        sp: rec.before.sp.clone(),
        pv: rec.before.pv.clone(),
        cv: rec.before.cv.clone(),
        mode: rec.before.mode.clone(),
        method: Method::Auto,
        structure: Structure::Auto,
    })
    .unwrap();
    assert!(ident.closed_loop);
    let fit = &ident.fits[ident.best];
    assert!(fit.recommendable(), "{:?}", fit.warnings);

    // Tune with the medium preset.
    let job = TuneJob {
        id: 2,
        config: cfg.clone(),
        model: fit.model,
        choice: TuneChoice::Preset(Speed::Medium),
        y0: Percent::new(50.0),
        u0: Percent::new(50.0),
        errors: ModelErrors::default(),
        band: 0.02,
    };
    let tune = run_tune(&job).unwrap();
    assert!(tune.recommended, "{:?}", tune.warnings);
    let rules = rules_considered(&job, tune.rule);
    assert!(rules.len() >= 8, "{}", rules.len());
    assert_eq!(rules.iter().filter(|r| r.chosen).count(), 1);

    // Health of the loop before the change.
    let data = LoopData {
        config: cfg,
        t: &rec.before.t,
        pv: &rec.before.pv,
        sp: &rec.before.sp,
        cv: &rec.before.cv,
        mode: rec.before.mode.as_deref(),
        model: Some(&fit.model),
        gains: None,
    };
    let health = lt_diag::diagnose(&[data], &DiagThresholds::default());
    let loop_health = &health.loops[0];

    // Verify: the engineer applied the gains that the config read shows.
    let before = BeforeRecord {
        loop_id: cfg.id.0.clone(),
        at: 2000.0,
        model: fit.model,
        model_text: lt_report::analysis::describe_model(&fit.model),
        choice_text: "Lambda PI, medium".into(),
        current: Some(g_before),
        proposed: g_after,
        window: (0.0, 2400.0),
    };
    let applied = AppliedRecord {
        how: HowApplied::Detected,
        at: 2400.0,
        gains: g_after,
    };
    let vout = run_verify(&VerifyJob {
        id: 3,
        config: cfg.clone(),
        model: fit.model,
        applied: applied.gains,
        before: rec.before.clone(),
        after: rec.after.clone(),
        min_step_pct: 1.0,
        diag: DiagThresholds::default(),
        verify: VerifyThresholds::default(),
    })
    .unwrap();
    let result = vout.result.clone().unwrap();
    assert!(
        matches!(
            result.verdict,
            Verdict::AsPredicted | Verdict::Faster | Verdict::Slower
        ),
        "{result:?}"
    );
    assert!(!vout.rows.is_empty());

    // Report.
    let engineer = "<script>alert(1)</script> & Co";
    let meta = Meta {
        title: "Loop tuning report FIC112".into(),
        engineer: engineer.into(),
        generated: utc_text(SystemTime::now()),
        app_version: "test".into(),
        exe_sha256: Some(sha256_hex(b"test executable")),
        source: "simulation scenario 'retune'".into(),
    };
    let input = build(&Parts {
        meta,
        identity: Some(&rec.identity),
        config: cfg,
        health: Some((loop_health, "0 s to 2400 s, automatic".into())),
        test: vec![Row::new("Window", "0 s to 2400 s, 2 setpoint steps")],
        model: Some((&ident, ident.best)),
        tune: Some(&tune),
        rules,
        before: Some(&before),
        applied: Some(&applied),
        verify: Some(&vout),
        feedforward: None,
        notes: "Retuned after a <b>review</b>.".into(),
    });
    let n = rec.before.t.len();
    let report_data = ReportData {
        t: rec.before.t.clone(),
        sp: rec.before.sp.clone(),
        pv: rec.before.pv.clone(),
        cv: rec.before.cv.clone(),
        mode: rec.before.mode.clone(),
    };
    let dir = std::env::temp_dir().join(format!("lt-report-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let out = write_report(&dir, "FIC112 report", &input, &report_data, true).unwrap();
    let html = std::fs::read_to_string(&out.html).unwrap();

    // Every SPEC §16 field.
    for needle in [
        "FIC112",                     // loop id
        "Catalogue number",           // controller identity
        "Firmware",                   // firmware
        "Configuration snapshot",     // configuration snapshot
        "Diagnostics",                // diagnostics
        "Test data",                  // test data
        "Model fit",                  // model fit
        "Tuning rules considered",    // rules considered
        "Recommendation",             // chosen recommendation
        "Setpoint step on the model", // simulations
        "Load step on the model",
        "Applied gains",                // applied gains (as detected)
        "detected from the controller", // how
        "Verification",                 // verification result
        "KPIs before and after",
        "Engineer",            // engineer name
        "Generated (UTC)",     // timestamp
        "LoopAdvisor version", // app version
        "Executable SHA-256",  // exe hash
        "What is not verified",
    ] {
        assert!(html.contains(needle), "missing '{needle}'");
    }
    assert!(html.contains(&sha256_hex(b"test executable")));
    // Advisory line: top banner and the fixed foot.
    assert!(html.matches(ADVISORY).count() >= 2);
    // Self-contained: nothing is fetched from anywhere.
    for banned in [
        "http://", "https://", "<script", "<link", "@import", "url(", " src=",
    ] {
        assert!(!html.contains(banned), "found '{banned}'");
    }
    // Engineer-supplied text cannot act as markup.
    assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt; &amp; Co"));
    assert!(html.contains("&lt;b&gt;review&lt;/b&gt;"));
    assert!(html.contains("<svg ") && html.matches("<svg ").count() >= 4);

    // CSV: header plus one row per sample.
    let csv = std::fs::read_to_string(&out.csv).unwrap();
    assert_eq!(
        csv.lines().next().unwrap(),
        "time_s,sp_pct,pv_pct,cv_pct,mode"
    );
    assert_eq!(csv.lines().count(), n + 1);
    // XLSX is a zip file.
    let bytes = std::fs::read(out.xlsx.as_ref().unwrap()).unwrap();
    assert_eq!(&bytes[..2], b"PK");
    // The same input renders the same bytes.
    assert_eq!(lt_report::report::html::render(&input), html);
    assert_eq!(sha256_hex(html.as_bytes()), out.html_sha256);
    // The input round-trips through JSON (it is what an analysis file holds).
    let json = serde_json::to_string(&input).unwrap();
    let back: lt_report::report::ReportInput = serde_json::from_str(&json).unwrap();
    // serde_json's default float parser can differ from the printed value in
    // the last digit, so compare the parsed values, not the text.
    let again = serde_json::to_string(&back).unwrap();
    let a: serde_json::Value = serde_json::from_str(&json).unwrap();
    let b: serde_json::Value = serde_json::from_str(&again).unwrap();
    assert_eq!(a, b);
    assert_eq!(back.meta, input.meta);
    assert_eq!(back.caveats, input.caveats);
    let _ = std::fs::remove_dir_all(&dir);
    let _ = windows_user();
}
