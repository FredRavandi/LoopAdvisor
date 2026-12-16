//! Test tab: the guided step test (SPEC §10). The app never moves the
//! mode, the setpoint or the CV. It lists what the engineer must confirm,
//! suggests a step, shows whether the process is steady, detects the step
//! once the engineer has made it, and hands the data to the Model tab.

use super::{BAD, GOOD, WARN};
use crate::app::{App, ModelChoice};
use crate::plot::{duration, hms, num};
use egui::RichText;
use lt_core::config::LoopMode;
use lt_diag::step_test::{CHECKLIST, StepInputs, StepSuggestion, TestKind, gain_spread, suggest};
use lt_ident::steady::{SteadyParams, is_steady, r_statistic};

/// Seconds of recent data judged for steady state.
const STEADY_WINDOW_S: f64 = 300.0;
/// Seconds of data kept before the detected step as the baseline.
const BASELINE_S: f64 = 120.0;
/// A change of at least this much (% of span) between samples is a step.
const STEP_PCT: f64 = 0.5;

/// Draws the tab.
pub fn show(app: &mut App, ui: &mut egui::Ui) {
    super::tune::banner(ui);
    super::help::show(ui, super::help::Topic::Test);
    let Some(cfg) = app.selected_config().cloned() else {
        ui.label("Open a source and select a loop first.");
        return;
    };
    let Some((_, t_end)) = app.store.span() else {
        ui.label("Waiting for data.");
        return;
    };
    let recent = app.loop_window(&cfg, t_end - STEADY_WINDOW_S, t_end);
    // The step is searched from the moment watching started to the end of the
    // buffer, so a step made while another tab was showing is still found.
    let armed_at = app.loops.get(&cfg.id).and_then(|s| s.armed_at);
    let after_arm = armed_at.and_then(|a| app.loop_window(&cfg, a, t_end));
    let Some(w) = recent else {
        ui.label("This loop has no PV and CV data.");
        return;
    };
    let mode = w
        .mode
        .as_ref()
        .and_then(|m| m.last())
        .map_or(LoopMode::Unknown, |c| LoopMode::from_code(*c));
    let Some(st) = app.selected_state() else {
        return;
    };
    ui.label(
        RichText::new(
            "LoopAdvisor does not move anything. Make the step yourself in Studio 5000 or on the \
             HMI; this tab suggests it and watches the data.",
        )
        .weak(),
    );
    ui.add_space(4.0);

    // 1. Checklist.
    ui.label(RichText::new("1. Before the test").strong());
    for (tick, text) in st.checklist.iter_mut().zip(CHECKLIST) {
        ui.checkbox(tick, text);
    }
    let ready = st.checklist.iter().all(|t| *t);
    if !ready {
        ui.colored_label(WARN, "Tick every item before you start.");
    }
    ui.separator();

    // 2. Kind and suggestion.
    let kind = st.test_kind.unwrap_or(match mode {
        LoopMode::Manual | LoopMode::Hand => TestKind::OpenLoop,
        _ => TestKind::ClosedLoop,
    });
    ui.horizontal(|ui| {
        ui.label(RichText::new("2. The step").strong());
        for (k, name) in [
            (TestKind::OpenLoop, "Open loop (step the CV in Manual)"),
            (TestKind::ClosedLoop, "Closed loop (step the SP in Auto)"),
        ] {
            if ui.selectable_label(kind == k, name).clicked() {
                st.test_kind = Some(k);
            }
        }
        ui.label(RichText::new(format!("loop is in {}", super::mode_label(mode))).weak());
    });
    ui.horizontal(|ui| {
        ui.label("Safe range for the move");
        ui.add(
            egui::DragValue::new(&mut st.safe[0])
                .range(0.0..=100.0)
                .suffix(" %"),
        );
        ui.label("to");
        ui.add(
            egui::DragValue::new(&mut st.safe[1])
                .range(0.0..=100.0)
                .suffix(" %"),
        );
        ui.label(RichText::new("of the CV (open loop) or PV (closed loop) span").weak());
    });
    if st.safe[0] >= st.safe[1] {
        st.safe = [0.0, 100.0];
    }
    let now_pct = match kind {
        TestKind::OpenLoop => w.cv.last().copied(),
        TestKind::ClosedLoop => w.sp.last().copied(),
    }
    .filter(|v| v.is_finite());
    let sigma = lt_diag::basic::noise_sigma(&w.pv);
    let model = st.model.as_ref().map(|m| m.model);
    let sugg: Option<StepSuggestion> = now_pct.map(|n| {
        suggest(&StepInputs {
            kind,
            now_pct: n,
            lo_pct: st.safe[0],
            hi_pct: st.safe[1],
            noise_sigma: sigma,
            model: model.as_ref(),
        })
    });
    match (&sugg, now_pct) {
        (Some(s), Some(n)) => {
            let what = match kind {
                TestKind::OpenLoop => "CV",
                TestKind::ClosedLoop => "SP",
            };
            ui.label(format!(
                "Step the {what} from {} % to {} % ({}{} %).{}",
                num(n),
                num(s.target_pct),
                if s.direction > 0.0 { "+" } else { "−" },
                num(s.size_pct),
                s.wait_s.map_or(String::new(), |t| format!(
                    " Wait about {} for the response.",
                    duration(t)
                ))
            ));
            if s.doublet {
                ui.label(
                    "Then step back to the start (a doublet). It shows whether the process is \
                     linear and whether the valve sticks.",
                );
            }
            for n in &s.notes {
                ui.colored_label(WARN, n);
            }
        }
        _ => {
            ui.label("No current value yet.");
        }
    }
    ui.label(
        RichText::new(format!(
            "PV noise σ {} % of span; the suggestion keeps the response at least 5 noise bands.",
            num(sigma)
        ))
        .weak(),
    );
    ui.separator();

    // 3. Steady state.
    ui.label(RichText::new("3. Is the process steady?").strong());
    let p = SteadyParams::default();
    let r = r_statistic(&w.pv, p).last().copied();
    let steady = is_steady(&w.pv, p, 3.0 * sigma.max(0.05));
    ui.horizontal(|ui| {
        if steady {
            ui.colored_label(GOOD, "Steady");
        } else {
            ui.colored_label(BAD, "Not steady: wait before stepping");
        }
        if let Some(r) = r {
            ui.label(
                RichText::new(format!(
                    "R = {} (steady when at most {}; Cao and Rhinehart 1995)",
                    num(r),
                    num(p.r_crit)
                ))
                .weak(),
            );
        }
    });
    ui.separator();

    // 4. Detection.
    ui.label(RichText::new("4. Detect the step").strong());
    let armed = st.armed_at;
    ui.horizontal(|ui| {
        if ui
            .add_enabled(ready && steady, egui::Button::new("Start watching"))
            .on_disabled_hover_text("Tick the checklist and wait for a steady process")
            .clicked()
        {
            st.armed_at = Some(t_end);
            st.step_at = None;
        }
        if armed.is_some() && ui.button("Stop watching").clicked() {
            st.armed_at = None;
            st.step_at = None;
        }
        match (armed, &st.step_at) {
            (None, _) => {
                ui.label(RichText::new("not watching").weak());
            }
            (Some(a), None) => {
                ui.spinner();
                ui.label(format!("watching since {}", hms(a)));
            }
            (Some(_), Some((t, d))) => {
                ui.colored_label(GOOD, format!("step seen at {}: {d}", hms(*t)));
            }
        }
    });
    let mut step_found = None;
    if st.step_at.is_none()
        && let Some(after) = &after_arm
    {
        step_found = find_step(after, kind);
    }
    // Written back below, after the borrow of `st` ends.
    ui.separator();
    ui.label(RichText::new("5. Identify and compare").strong());
    let step_at = st.step_at.as_ref().map(|(t, _)| *t);
    let mut do_identify = None;
    let mut keep = false;
    let mut clear = false;
    ui.horizontal(|ui| {
        let can = step_at.is_some() || st.armed_at.is_some();
        if ui
            .add_enabled(can, egui::Button::new("Use this test on the Model tab"))
            .on_disabled_hover_text("Detect a step first")
            .on_hover_text("Selects the data from the baseline before the step to now")
            .clicked()
        {
            do_identify = step_at.or(st.armed_at);
        }
        if ui
            .add_enabled(
                st.model.is_some(),
                egui::Button::new("Keep the model as a test"),
            )
            .on_hover_text("Adds the model chosen on the Model tab to the comparison below")
            .clicked()
        {
            keep = true;
        }
        if !st.tests.is_empty() && ui.button("Clear tests").clicked() {
            clear = true;
        }
    });
    if st.tests.is_empty() {
        ui.label(RichText::new("No tests kept yet.").weak());
    }
    for (name, m) in &st.tests {
        ui.label(format!("{name}: {}", crate::analysis::describe_model(m)));
    }
    let models: Vec<_> = st.tests.iter().map(|(_, m)| *m).collect();
    let threshold = app.settings.diagnostics.nonlinearity_pct;
    if let Some(g) = gain_spread(&models, threshold) {
        if g.nonlinear {
            ui.colored_label(
                WARN,
                format!(
                    "The process gain differs by up to {:.0} % between tests (limit {:.0} %): the \
                     process is nonlinear over this range. Tune for the worst case or consider gain \
                     scheduling.",
                    g.deviation_pct, threshold
                ),
            );
        } else {
            ui.colored_label(
                GOOD,
                format!(
                    "The process gain agrees within {:.0} % between tests.",
                    g.deviation_pct
                ),
            );
        }
    }

    // Apply what the buttons asked for.
    let Some(st) = app.selected_state() else {
        return;
    };
    if let Some((t, d)) = step_found {
        st.step_at = Some((t, d));
    }
    if clear {
        st.tests.clear();
    }
    let label = st.model.as_ref().map(|m: &ModelChoice| m.source.clone());
    if keep && let (Some(m), Some(l)) = (st.model.as_ref().map(|m| m.model), label) {
        let n = st.tests.len() + 1;
        st.tests.push((format!("Test {n} ({l})"), m));
    }
    if let Some(t) = do_identify {
        st.window = Some(((t - BASELINE_S).max(0.0), t_end));
        app.trend.cursor_a = Some((t - BASELINE_S).max(0.0));
        app.trend.cursor_b = Some(t_end);
        app.tab = crate::app::Tab::Model;
    }
}

/// The first SP step (closed loop) or CV step in Manual (open loop). For an
/// open-loop test the mode recorded at both samples must be Manual or Hand,
/// so the CV moving by itself in Auto is not taken for a test.
fn find_step(w: &crate::app::WindowData, kind: TestKind) -> Option<(f64, String)> {
    let (x, name) = match kind {
        TestKind::ClosedLoop => (&w.sp, "setpoint"),
        TestKind::OpenLoop => (&w.cv, "CV"),
    };
    let manual = |i: usize| {
        w.mode
            .as_ref()
            .and_then(|m| m.get(i))
            .is_some_and(|c| matches!(LoopMode::from_code(*c), LoopMode::Manual | LoopMode::Hand))
    };
    x.windows(2).enumerate().find_map(|(i, p)| {
        let d = p[1] - p[0];
        let allowed = kind == TestKind::ClosedLoop || (manual(i) && manual(i + 1));
        (allowed && d.abs() >= STEP_PCT).then(|| {
            (
                w.t[i + 1],
                format!("{name} {} % to {} %", num(p[0]), num(p[1])),
            )
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::WindowData;

    fn window(sp: Vec<f64>, cv: Vec<f64>, mode: Option<Vec<f64>>) -> WindowData {
        let n = sp.len();
        WindowData {
            t: (0..n).map(|i| i as f64).collect(),
            pv: vec![50.0; n],
            sp,
            cv,
            mode,
        }
    }

    #[test]
    fn closed_loop_finds_the_first_sp_step_only() {
        let mut sp = vec![50.0; 10];
        sp[4..].iter_mut().for_each(|v| *v = 55.0);
        sp[8..].iter_mut().for_each(|v| *v = 52.0);
        let w = window(sp, vec![50.0; 10], None);
        let (t, text) = find_step(&w, TestKind::ClosedLoop).unwrap();
        assert_eq!(t, 4.0);
        assert!(text.contains("setpoint"), "{text}");
        // A drift of 0.1 % per sample is not a step.
        let ramp: Vec<f64> = (0..10).map(|i| 50.0 + 0.1 * i as f64).collect();
        assert!(find_step(&window(ramp, vec![50.0; 10], None), TestKind::ClosedLoop).is_none());
    }

    #[test]
    fn open_loop_needs_manual_mode_at_the_step() {
        let mut cv = vec![40.0; 10];
        cv[5..].iter_mut().for_each(|v| *v = 46.0);
        let manual = LoopMode::Manual.code();
        let auto = LoopMode::Auto.code();
        // CV moves while in Auto (the controller at work): not a test.
        let in_auto = window(vec![50.0; 10], cv.clone(), Some(vec![auto; 10]));
        assert!(find_step(&in_auto, TestKind::OpenLoop).is_none());
        // Without a recorded mode nothing can be confirmed either.
        let unknown = window(vec![50.0; 10], cv.clone(), None);
        assert!(find_step(&unknown, TestKind::OpenLoop).is_none());
        // In Manual it is a test, found whatever the mode is now.
        let mut modes = vec![manual; 10];
        modes[9] = auto;
        let in_manual = window(vec![50.0; 10], cv, Some(modes));
        assert_eq!(find_step(&in_manual, TestKind::OpenLoop).unwrap().0, 5.0);
    }
}
