//! Short help for each tab, shown as a collapsed section at the top of the
//! tab. The text is part of the program (it does not depend on any file
//! beside the executable) and says only what the program does; the full
//! description is in the user guide.

use egui::RichText;
use lt_tuning::robust::{MAX_MS, MIN_GM, MIN_PM_DEG};

/// Tabs that have help.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Topic {
    /// Model tab.
    Model,
    /// Tune tab.
    Tune,
    /// Health tab.
    Health,
    /// Test tab.
    Test,
    /// Verify tab.
    Verify,
    /// Report tab.
    Report,
}

impl Topic {
    /// Heading of the collapsed section.
    pub fn title(self) -> &'static str {
        match self {
            Topic::Model => "Help: choosing and reading a model",
            Topic::Tune => "Help: reading a recommendation",
            Topic::Health => "Help: loop health checks",
            Topic::Test => "Help: running a step test",
            Topic::Verify => "Help: verifying a change",
            Topic::Report => "Help: the report and the analysis file",
        }
    }

    /// The paragraphs.
    pub fn paragraphs(self) -> Vec<String> {
        let p = |s: &str| s.to_owned();
        match self {
            Topic::Model => vec![
                p(
                    "Select a window on the Trend tab (cursors A and B) that contains a clear change: a setpoint step if the loop was in automatic, or an output bump if it was in manual. Then press Identify.",
                ),
                p(
                    "Closed-loop fitting needs the controller's gains and a setpoint change in the window. Open-loop fitting needs the output to move while the loop was in manual. With Auto, the program picks closed loop only when the loop was in automatic and the gains are known.",
                ),
                p(
                    "Four model shapes are tried (first order, second order, integrator, integrator with a lag, each with dead time) and one is chosen by BIC, which keeps the simpler shape unless a more complex one is clearly better. The fit error (NRMSE) is the misfit as a fraction of the data range: lower is better. Check the fitted curve against the data before you use the model.",
                ),
                p(
                    "Data from a historian export is compressed or interpolated and biases the fit. Prefer a raw-rate recording.",
                ),
            ],
            Topic::Tune => vec![
                p(
                    "The proposal is a set of gains in the instruction's own members, with their units, computed from the model. The Current column shows what the controller holds now. A conversion marked unverified in the notes has not been checked against the Rockwell manual: check the gains by hand before you rely on them.",
                ),
                p(
                    "Slow, Medium and Fast are lambda tunings with λ = max(3τ, 3θ), max(τ, 2θ) and max(τ/3, θ). A larger λ gives a slower and more robust loop. Rule… offers the published rules in the library; the aggressive ones are marked.",
                ),
                p(
                    "The what-if plots show the predicted setpoint step and input load step with the proposed gains and with the current gains, on the identified model. The band shows the effect of the model errors set in Settings. The prediction is only as good as the model.",
                ),
                p(
                    "Record before change stores the model, the proposal, the current gains and the data so far, so that the Verify tab can check the result after you apply the gains in Studio 5000.",
                ),
            ],
            Topic::Health => vec![
                p(
                    "The checks run on the buffered data of every loop and are ranked worst first. A check that blocks tuning (for example stiction, saturation or poor data quality) shows a Fix this first banner on the Tune tab: tune after the cause is removed.",
                ),
                p(
                    "Some checks need a long record: the stiction and nonlinearity checks need about two hours of data. A check that cannot run says so instead of passing.",
                ),
                p(
                    "The checks report evidence and a confidence. They do not prove a cause. Some references behind the checks have not been checked against the originals; the report lists them.",
                ),
            ],
            Topic::Test => vec![
                p(
                    "A step test moves one value once and records how the process answers. In open loop the loop is in manual and the output steps. In closed loop the loop stays in automatic and the setpoint steps. The tab proposes a step size from the noise and the safe range you enter.",
                ),
                p(
                    "Work through the checklist with the operators first. LoopAdvisor never moves a setpoint or an output: you make the step in Studio 5000 or on the HMI, and the tab detects it in the data and fits a model.",
                ),
                p(
                    "Wait until the PV has settled before the step and again after it. A disturbance during the test, or a step that is lost in the noise, gives a poor model.",
                ),
            ],
            Topic::Verify => vec![
                p(
                    "Verification checks that the real loop behaves as the model predicted once the new gains are in the controller.",
                ),
                p(
                    "1. Record before change on the Tune tab. 2. Apply the gains in Studio 5000 under site MOC. On a live controller or a simulation, the program sees the new gains in the controller's configuration; on a recording, enter them by hand. 3. Make a small setpoint step in the controller. The program finds it, predicts the response with the applied gains and compares.",
                ),
                p(
                    "As predicted: keep the tuning. Faster or slower: the shape matches but the speed does not; check the applied gains and re-identify. Model mismatch: the model does not describe the loop; do not tune further from it. Inconclusive: the step was too small or too noisy. The confidence says how far to trust the verdict.",
                ),
                p(
                    "The thresholds behind the verdicts are judgement values (Settings, verify); they have not been checked on field data. A natural disturbance is a weaker test than a setpoint step.",
                ),
            ],
            Topic::Report => vec![
                p(
                    "The report is one HTML file with no external parts, plus the data as CSV and, if ticked, a spreadsheet workbook (.xlsx). It holds the loop and controller, the configuration, the health checks, the test data, the model fit, the rules considered, the recommendation, the gains applied, the verification, your name and notes, the time, the program version and the SHA-256 of the program.",
                ),
                p(
                    "Every report says that it is advisory. Open it in a browser or print it to PDF for the MOC package.",
                ),
                p(
                    "The analysis file saves your windows, models, tuning choices, test state, the before-change record, the applied gains and your notes next to the session file. Open the session again and it is restored. Fits and diagnostics are recomputed from the data.",
                ),
                p("Reports and exports are logged in the audit log with the SHA-256 of each file."),
            ],
        }
    }
}

/// The policy limits the robustness table is judged against.
pub fn robustness_policy() -> String {
    format!(
        "Gain margin at least {MIN_GM}, phase margin at least {MIN_PM_DEG}° and peak sensitivity Ms at most {MAX_MS}. A recommendation outside these limits is marked NOT RECOMMENDED."
    )
}

/// Draws the collapsed help section of `topic`.
pub fn show(ui: &mut egui::Ui, topic: Topic) {
    egui::CollapsingHeader::new(RichText::new(topic.title()).weak())
        .id_salt(("help", topic.title()))
        .default_open(false)
        .show(ui, |ui| {
            for p in topic.paragraphs() {
                ui.label(p);
                ui.add_space(2.0);
            }
            if topic == Topic::Tune {
                ui.label(robustness_policy());
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Topic; 6] = [
        Topic::Model,
        Topic::Tune,
        Topic::Health,
        Topic::Test,
        Topic::Verify,
        Topic::Report,
    ];

    #[test]
    fn every_topic_has_text() {
        for t in ALL {
            assert!(!t.title().is_empty());
            let p = t.paragraphs();
            assert!(p.len() >= 3, "{t:?}");
            assert!(p.iter().all(|s| s.len() > 40), "{t:?}");
        }
    }

    #[test]
    fn help_never_suggests_the_program_writes_to_a_controller() {
        for t in ALL {
            let text = t.paragraphs().join(" ").to_lowercase();
            assert!(!text.contains("writes to"), "{t:?}");
        }
        let test_help = Topic::Test.paragraphs().join(" ");
        assert!(test_help.contains("never moves"));
    }

    #[test]
    fn the_policy_text_uses_the_real_limits() {
        let t = robustness_policy();
        assert!(t.contains(&format!("{MIN_PM_DEG}")));
        assert!(t.contains(&format!("{MAX_MS}")));
    }
}
