//! Loop-health diagnostic results (SPEC §9).
//!
//! Every check returns one [`DiagResult`]. The types live here, not in
//! `lt-diag`, so that reports and the GUI can use them without depending on
//! the analysis code.

use serde::{Deserialize, Serialize};
use std::fmt;

/// Outcome of one check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagStatus {
    /// Nothing wrong found.
    Ok,
    /// Something to look at.
    Warn,
    /// A problem that needs action.
    Fail,
    /// The check could not run (not enough data, member not read, and so on).
    Unknown,
}

impl DiagStatus {
    /// Short label.
    pub fn label(self) -> &'static str {
        match self {
            DiagStatus::Ok => "OK",
            DiagStatus::Warn => "Warn",
            DiagStatus::Fail => "Fail",
            DiagStatus::Unknown => "Unknown",
        }
    }

    /// The worse of two statuses (Fail > Warn > Ok; Unknown loses to any
    /// known status).
    pub fn worst(self, other: Self) -> Self {
        fn rank(s: DiagStatus) -> u8 {
            match s {
                DiagStatus::Unknown => 0,
                DiagStatus::Ok => 1,
                DiagStatus::Warn => 2,
                DiagStatus::Fail => 3,
            }
        }
        if rank(other) > rank(self) {
            other
        } else {
            self
        }
    }
}

/// Which check produced a result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagId {
    /// Sample period, jitter, gaps, flatlines, quantisation.
    DataQuality,
    /// Time in each mode.
    ModeUsage,
    /// CV at its limits and integral windup.
    Saturation,
    /// Sustained oscillation.
    Oscillation,
    /// Whether an oscillation comes from inside or outside the loop.
    OscillationSource,
    /// Valve stiction or other nonlinearity.
    Stiction,
    /// Measurement noise.
    Noise,
    /// Control performance.
    Performance,
    /// Valve travel and reversals.
    ValveTravel,
    /// Instruction configuration.
    Configuration,
    /// Cascade structure.
    Cascade,
    /// Interaction with other loops.
    Interaction,
}

impl DiagId {
    /// Every check, in display order.
    pub const ALL: [DiagId; 12] = [
        DiagId::DataQuality,
        DiagId::ModeUsage,
        DiagId::Saturation,
        DiagId::Oscillation,
        DiagId::OscillationSource,
        DiagId::Stiction,
        DiagId::Noise,
        DiagId::Performance,
        DiagId::ValveTravel,
        DiagId::Configuration,
        DiagId::Cascade,
        DiagId::Interaction,
    ];

    /// Display name.
    pub fn label(self) -> &'static str {
        match self {
            DiagId::DataQuality => "Data quality",
            DiagId::ModeUsage => "Mode usage",
            DiagId::Saturation => "CV saturation and windup",
            DiagId::Oscillation => "Oscillation",
            DiagId::OscillationSource => "Oscillation source",
            DiagId::Stiction => "Valve stiction",
            DiagId::Noise => "Noise",
            DiagId::Performance => "Performance",
            DiagId::ValveTravel => "Valve travel",
            DiagId::Configuration => "Configuration",
            DiagId::Cascade => "Cascade",
            DiagId::Interaction => "Interaction",
        }
    }
}

impl fmt::Display for DiagId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// One measured quantity behind a result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Metric {
    /// Name, for example "time at CV limits".
    pub name: String,
    /// Value. NaN is never stored; a metric that cannot be computed is left
    /// out.
    pub value: f64,
    /// Unit, for example "%", "s", "1/h"; empty for a plain number.
    pub unit: String,
}

/// The literature behind a check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reference {
    /// Citation, for example "Horch, A. (1999). Control Engineering Practice
    /// 7(10), 1221–1231".
    pub citation: String,
    /// `true` only once the method has been checked against the original
    /// publication.
    pub checked: bool,
}

/// The result of one check on one loop.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiagResult {
    /// Which check.
    pub id: DiagId,
    /// Outcome.
    pub status: DiagStatus,
    /// The numbers behind the outcome.
    pub metrics: Vec<Metric>,
    /// Confidence in the outcome, 0 to 1.
    pub confidence: f64,
    /// Plain-English explanation with the evidence.
    pub explanation: String,
    /// What the engineer should do, if anything.
    pub recommended_action: Option<String>,
    /// Literature, if the method has any.
    pub reference: Option<Reference>,
}

impl DiagResult {
    /// A result with no metrics, action or reference.
    pub fn new(id: DiagId, status: DiagStatus, explanation: impl Into<String>) -> Self {
        Self {
            id,
            status,
            metrics: Vec::new(),
            confidence: if status == DiagStatus::Unknown {
                0.0
            } else {
                1.0
            },
            explanation: explanation.into(),
            recommended_action: None,
            reference: None,
        }
    }

    /// "Not enough data" and similar.
    pub fn unknown(id: DiagId, why: impl Into<String>) -> Self {
        Self::new(id, DiagStatus::Unknown, why)
    }

    /// Adds a metric. Non-finite values are dropped.
    pub fn metric(mut self, name: &str, value: f64, unit: &str) -> Self {
        if value.is_finite() {
            self.metrics.push(Metric {
                name: name.to_owned(),
                value,
                unit: unit.to_owned(),
            });
        }
        self
    }

    /// Sets the recommended action.
    pub fn action(mut self, text: impl Into<String>) -> Self {
        self.recommended_action = Some(text.into());
        self
    }

    /// Sets the confidence, clamped to 0–1.
    pub fn confidence(mut self, c: f64) -> Self {
        self.confidence = if c.is_finite() {
            c.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self
    }

    /// Sets the reference.
    pub fn reference(mut self, citation: &str, checked: bool) -> Self {
        self.reference = Some(Reference {
            citation: citation.to_owned(),
            checked,
        });
        self
    }

    /// The value of a metric by name.
    pub fn get(&self, name: &str) -> Option<f64> {
        self.metrics
            .iter()
            .find(|m| m.name == name)
            .map(|m| m.value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worst_status_ignores_unknown() {
        use DiagStatus::*;
        assert_eq!(Ok.worst(Warn), Warn);
        assert_eq!(Fail.worst(Warn), Fail);
        assert_eq!(Unknown.worst(Ok), Ok);
        assert_eq!(Warn.worst(Unknown), Warn);
    }

    #[test]
    fn builder_drops_non_finite_metrics() {
        let r = DiagResult::new(DiagId::Noise, DiagStatus::Ok, "fine")
            .metric("a", 1.0, "%")
            .metric("b", f64::NAN, "%")
            .confidence(3.0);
        assert_eq!(r.metrics.len(), 1);
        assert_eq!(r.get("a"), Some(1.0));
        assert_eq!(r.confidence, 1.0);
        let j = serde_json::to_string(&r).unwrap();
        assert!(j.contains("\"noise\""), "{j}");
    }
}
