//! Tag maps: which controller tags hold a loop's signals and configuration
//! (`SPEC.md` §7).
//!
//! Built-in maps exist for the PID, PIDE and PPID instructions. Every
//! member name in them is a `verified` row of `docs/VERIFY.md` (cited next
//! to each entry), so loops read through them get a verified
//! configuration. The P_PIDE map follows PlantPAx naming but is **not**
//! verified (PPIDE-02); loops read through it, through member overrides or
//! through a custom map are always marked unverified.
//!
//! A user TOML file can add loops, override PV/SP/CV member paths, and
//! define custom loops from arbitrary tags.

use super::attrs::TagName;
use lt_core::config::{
    ControlAction, ControllerSnapshot, EquationForm, InstructionGains, LoopConfig, LoopId,
    LoopKind, LoopLink, LoopMode, Provenance,
};
use lt_core::span::EuSpan;
use lt_core::units::{
    Eu, Minutes, PerMinute, PerSecond, Percent, PercentPerPercent, PercentPerSecond, Seconds,
};
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap};

/// A fast signal, read every poll period.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Fast {
    /// Process variable in EU.
    Pv,
    /// Setpoint in PV EU.
    Sp,
    /// Control variable in CV EU.
    Cv,
    /// Mode status bit (BOOL).
    Mode(ModeBit),
    /// PID `.CTL` word (DINT), which holds the mode bits.
    PidCtl,
}

/// One BOOL that reports a loop mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModeBit {
    /// Cascade (or cascade/ratio).
    Cascade,
    /// Automatic.
    Auto,
    /// Manual.
    Manual,
    /// Override.
    Override,
    /// Hand.
    Hand,
}

/// A configuration value, read on the slow cycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[allow(missing_docs)]
pub enum Cfg {
    PvMin,
    PvMax,
    /// PID only: unscaled PV range, used when `.MAXS` ≤ `.MINS`.
    PvRawMin,
    PvRawMax,
    CvMin,
    CvMax,
    PGain,
    IGain,
    DGain,
    Dependent,
    Direct,
    Update,
    /// PPID: configured period, used when `Val_ExecTime` is 0.
    UpdateConfigured,
    /// CV limits, in % (PID, PIDE) or CV EU (PPID).
    CvLo,
    CvHi,
    /// CV rate limits, in %/s (PIDE) or CV EU/s (PPID).
    RocIncr,
    RocDecr,
    PSpWeight,
    DSpWeight,
    DSmoothing,
    PvProportional,
    PvDerivative,
    /// PID `.CTL` word (form, action and DOE bits).
    PidCtl,
}

/// Everything needed to read one loop.
#[derive(Debug, Clone, PartialEq)]
pub struct LoopPlan {
    /// Loop id (the instruction tag or the map key).
    pub id: LoopId,
    /// Instruction kind.
    pub kind: LoopKind,
    /// Fast reads.
    pub fast: Vec<(Fast, TagName)>,
    /// Configuration reads.
    pub config: Vec<(Cfg, TagName)>,
    /// Fixed values from a custom map.
    pub fixed: Fixed,
    /// `true` only if every member path comes from a verified built-in map.
    pub verified: bool,
    /// Where the map came from, for the provenance text.
    pub source: String,
}

/// Values given in a custom map instead of read from tags.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Fixed {
    /// PV span in EU.
    pub pv_span: Option<[f64; 2]>,
    /// CV span in EU.
    pub cv_span: Option<[f64; 2]>,
    /// Equation form.
    pub form: Option<EquationForm>,
    /// Control action.
    pub action: Option<ControlAction>,
    /// Update period, seconds.
    pub update_s: Option<f64>,
    /// PV unit label.
    pub pv_unit: Option<String>,
    /// CV unit label.
    pub cv_unit: Option<String>,
    /// Links to other loops.
    pub links: Vec<LoopLink>,
    /// Task period, seconds, if given.
    pub task_period_s: Option<f64>,
}

/// One entry of the built-in maps: (signal, member, VERIFY row).
type Member<T> = (T, &'static str, &'static str);

/// PID instruction (1756-RM018).
const PID_FAST: &[Member<Fast>] = &[
    (Fast::Pv, "PV", "PID-22"),
    (Fast::Sp, "SP", "PID-22"),
    // `.OUT` is the output in %; the CV span is 0–100 %.
    (Fast::Cv, "OUT", "PID-17"),
    (Fast::PidCtl, "CTL", "PID-05, PID-08"),
];
const PID_CFG: &[Member<Cfg>] = &[
    (Cfg::PvMin, "MINS", "PID-09"),
    (Cfg::PvMax, "MAXS", "PID-09"),
    (Cfg::PvRawMin, "MINI", "PID-09"),
    (Cfg::PvRawMax, "MAXI", "PID-09"),
    (Cfg::PGain, "KP", "PID-01"),
    (Cfg::IGain, "KI", "PID-01"),
    (Cfg::DGain, "KD", "PID-01"),
    (Cfg::PidCtl, "CTL", "PID-04, PID-06, PID-07"),
    (Cfg::Update, "UPD", "PID-11"),
    (Cfg::CvLo, "MINO", "PID-10"),
    (Cfg::CvHi, "MAXO", "PID-10"),
];

/// PIDE instruction, `PID_ENHANCED` (1756-RM006).
const PIDE_FAST: &[Member<Fast>] = &[
    (Fast::Pv, "PV", "PIDE-02"),
    (Fast::Sp, "SP", "PIDE-02"),
    (Fast::Cv, "CVEU", "PIDE-03"),
    (Fast::Mode(ModeBit::Cascade), "CasRat", "PIDE-14"),
    (Fast::Mode(ModeBit::Auto), "Auto", "PIDE-14"),
    (Fast::Mode(ModeBit::Manual), "Manual", "PIDE-14"),
    (Fast::Mode(ModeBit::Override), "Override", "PIDE-14"),
    (Fast::Mode(ModeBit::Hand), "Hand", "PIDE-14"),
];
const PIDE_CFG: &[Member<Cfg>] = &[
    (Cfg::PvMin, "PVEUMin", "PIDE-04"),
    (Cfg::PvMax, "PVEUMax", "PIDE-04"),
    (Cfg::CvMin, "CVEUMin", "PIDE-04"),
    (Cfg::CvMax, "CVEUMax", "PIDE-04"),
    (Cfg::PGain, "PGain", "PIDE-05"),
    (Cfg::IGain, "IGain", "PIDE-05"),
    (Cfg::DGain, "DGain", "PIDE-05"),
    (Cfg::Dependent, "DependIndepend", "PIDE-06"),
    (Cfg::Direct, "ControlAction", "PIDE-09"),
    (Cfg::Update, "DeltaT", "PIDE-13"),
    (Cfg::CvLo, "CVLLimit", "PIDE-11"),
    (Cfg::CvHi, "CVHLimit", "PIDE-11"),
    (Cfg::RocIncr, "CVROCLimit", "PIDE-11"),
    (Cfg::PvProportional, "PVEProportional", "PIDE-10"),
    (Cfg::PvDerivative, "PVEDerivative", "PIDE-10"),
];

/// PPID instruction, `P_PID` (PROCES-RM215).
const PPID_FAST: &[Member<Fast>] = &[
    (Fast::Pv, "Val_PV", "PPID-03"),
    (Fast::Sp, "Val_SP", "PPID-03"),
    (Fast::Cv, "Val_CVOut", "PPID-01"),
    (Fast::Mode(ModeBit::Cascade), "Sts_Casc", "PPID-21"),
    (Fast::Mode(ModeBit::Auto), "Sts_Auto", "PPID-21"),
    (Fast::Mode(ModeBit::Manual), "Sts_Man", "PPID-21"),
    (Fast::Mode(ModeBit::Override), "Sts_Ovrd", "PPID-21"),
    (Fast::Mode(ModeBit::Hand), "Sts_Hand", "PPID-21"),
];
const PPID_CFG: &[Member<Cfg>] = &[
    (Cfg::PvMin, "Cfg_PVEUMin", "PPID-08"),
    (Cfg::PvMax, "Cfg_PVEUMax", "PPID-08"),
    (Cfg::CvMin, "Cfg_CVEUMin", "PPID-08"),
    (Cfg::CvMax, "Cfg_CVEUMax", "PPID-08"),
    (Cfg::PGain, "Cfg_PGain", "PPID-05"),
    (Cfg::IGain, "Cfg_IGain", "PPID-05"),
    (Cfg::DGain, "Cfg_DGain", "PPID-05"),
    (Cfg::Dependent, "Cfg_Dependent", "PPID-06"),
    (Cfg::Direct, "Cfg_CtrlAction", "PPID-07"),
    (Cfg::Update, "Val_ExecTime", "PPID-10"),
    (Cfg::UpdateConfigured, "Cfg_ExecTime", "PPID-10"),
    (Cfg::CvLo, "Cfg_CVLoLim", "PPID-09"),
    (Cfg::CvHi, "Cfg_CVHiLim", "PPID-09"),
    (Cfg::RocIncr, "Cfg_CVRoCIncrLim", "PPID-09"),
    (Cfg::RocDecr, "Cfg_CVRoCDecrLim", "PPID-09"),
    (Cfg::PSpWeight, "Cfg_PSPWeight", "PPID-12"),
    (Cfg::DSpWeight, "Cfg_DSPWeight", "PPID-12"),
    (Cfg::DSmoothing, "Cfg_UseDSmoothing", "PPID-15"),
];

/// PlantPAx P_PIDE. NOT VERIFIED (PPIDE-02): names follow the PlantPAx
/// `Val_` / `Cfg_` / `Sts_` convention and must be checked against the
/// Process Object Library reference for the version on site (5.30).
const P_PIDE_FAST: &[Member<Fast>] = &[
    (Fast::Pv, "Val_PV", "PPIDE-02"),
    (Fast::Sp, "Val_SP", "PPIDE-02"),
    (Fast::Cv, "Val_CVEU", "PPIDE-02"),
    (Fast::Mode(ModeBit::Cascade), "Sts_Casc", "PPIDE-02"),
    (Fast::Mode(ModeBit::Auto), "Sts_Auto", "PPIDE-02"),
    (Fast::Mode(ModeBit::Manual), "Sts_Man", "PPIDE-02"),
];
const P_PIDE_CFG: &[Member<Cfg>] = &[
    (Cfg::PvMin, "Cfg_PVEUMin", "PPIDE-02"),
    (Cfg::PvMax, "Cfg_PVEUMax", "PPIDE-02"),
    (Cfg::CvMin, "Cfg_CVEUMin", "PPIDE-02"),
    (Cfg::CvMax, "Cfg_CVEUMax", "PPIDE-02"),
    (Cfg::PGain, "Cfg_PGain", "PPIDE-02"),
    (Cfg::IGain, "Cfg_IGain", "PPIDE-02"),
    (Cfg::DGain, "Cfg_DGain", "PPIDE-02"),
    (Cfg::Dependent, "Cfg_Dependent", "PPIDE-02"),
    (Cfg::Direct, "Cfg_CtrlAction", "PPIDE-02"),
];

fn member_tag(tag: &str, member: &str) -> Result<TagName, String> {
    TagName::parse(&format!("{tag}.{member}")).map_err(|e| e.0)
}

/// The kinds a built-in map exists for.
/// A built-in map: fast members, configuration members, verified.
type BuiltinMap = (&'static [Member<Fast>], &'static [Member<Cfg>], bool);

fn builtin(kind: LoopKind) -> Option<BuiltinMap> {
    match kind {
        LoopKind::Pid => Some((PID_FAST, PID_CFG, true)),
        LoopKind::Pide => Some((PIDE_FAST, PIDE_CFG, true)),
        LoopKind::Ppid => Some((PPID_FAST, PPID_CFG, true)),
        LoopKind::PPide => Some((P_PIDE_FAST, P_PIDE_CFG, false)),
        _ => None,
    }
}

/// The plan for an instruction tag read through a built-in map.
pub fn builtin_plan(kind: LoopKind, tag: &str) -> Result<LoopPlan, String> {
    let (fast, cfg, verified) =
        builtin(kind).ok_or_else(|| format!("no built-in map for {kind:?}"))?;
    let mut rows: Vec<&str> = Vec::new();
    let mut plan = LoopPlan {
        id: LoopId(tag.to_owned()),
        kind,
        fast: Vec::new(),
        config: Vec::new(),
        fixed: Fixed::default(),
        verified,
        source: String::new(),
    };
    for (f, m, row) in fast {
        plan.fast.push((*f, member_tag(tag, m)?));
        rows.push(row);
    }
    for (c, m, row) in cfg {
        plan.config.push((*c, member_tag(tag, m)?));
        rows.push(row);
    }
    rows.sort_unstable();
    rows.dedup();
    plan.source = format!(
        "built-in {} map ({}): {}",
        kind_name(kind),
        if verified { "verified" } else { "NOT verified" },
        rows.join(", ")
    );
    if kind == LoopKind::Pid {
        plan.fixed.cv_span = Some([0.0, 100.0]);
        plan.fixed.cv_unit = Some("%".into());
    }
    Ok(plan)
}

/// Short name of a kind for messages and files.
pub fn kind_name(kind: LoopKind) -> &'static str {
    match kind {
        LoopKind::Pid => "PID",
        LoopKind::Pide => "PIDE",
        LoopKind::Ppid => "PPID",
        LoopKind::PPide => "P_PIDE",
        LoopKind::Custom => "custom",
        LoopKind::Simulated => "simulated",
    }
}

// ---------------------------------------------------------------- TOML --

/// A user tag-map file.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TagMapFile {
    /// Discovery options.
    #[serde(default)]
    pub discovery: DiscoveryOptions,
    /// Loops by id.
    #[serde(default)]
    pub loops: BTreeMap<String, LoopEntry>,
}

/// Discovery options in a tag-map file.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiscoveryOptions {
    /// AOI type names to classify as P_PIDE.
    #[serde(default = "default_p_pide_types")]
    pub p_pide_types: Vec<String>,
}

fn default_p_pide_types() -> Vec<String> {
    vec!["P_PIDE".into()]
}

impl Default for DiscoveryOptions {
    fn default() -> Self {
        Self {
            p_pide_types: default_p_pide_types(),
        }
    }
}

/// Loop kind as written in a tag map.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MapKind {
    /// PID instruction.
    Pid,
    /// PIDE instruction.
    Pide,
    /// PPID instruction.
    Ppid,
    /// PlantPAx P_PIDE.
    PPide,
    /// Arbitrary tags.
    Custom,
}

impl MapKind {
    fn loop_kind(self) -> LoopKind {
        match self {
            MapKind::Pid => LoopKind::Pid,
            MapKind::Pide => LoopKind::Pide,
            MapKind::Ppid => LoopKind::Ppid,
            MapKind::PPide => LoopKind::PPide,
            MapKind::Custom => LoopKind::Custom,
        }
    }
}

/// Mode tags of a custom loop (BOOL tags).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModeTags {
    /// True in Cascade.
    pub cascade: Option<String>,
    /// True in Auto.
    pub auto: Option<String>,
    /// True in Manual.
    pub manual: Option<String>,
}

/// Gain tags of a custom loop. Use either the dependent set (`kc`,
/// `ti_min`, `td_min`) or the independent set (`kp`, `ki_per_min`,
/// `kd_min`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GainTags {
    /// Controller gain (dependent).
    pub kc: Option<String>,
    /// Reset time, minutes per repeat (dependent).
    pub ti_min: Option<String>,
    /// Rate time, minutes (dependent).
    pub td_min: Option<String>,
    /// Proportional gain (independent).
    pub kp: Option<String>,
    /// Integral gain, 1/min (independent).
    pub ki_per_min: Option<String>,
    /// Derivative gain, minutes (independent).
    pub kd_min: Option<String>,
}

/// One loop in a tag-map file.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoopEntry {
    /// Kind.
    pub kind: MapKind,
    /// Instruction tag (PID, PIDE, PPID, P_PIDE).
    pub tag: Option<String>,
    /// PV tag (custom) or PV member override.
    pub pv: Option<String>,
    /// SP tag (custom) or SP member override.
    pub sp: Option<String>,
    /// CV tag (custom) or CV member override, in CV EU.
    pub cv: Option<String>,
    /// Mode tags (custom).
    #[serde(default)]
    pub mode: ModeTags,
    /// Gain tags (custom).
    #[serde(default)]
    pub gains: GainTags,
    /// PV span in EU (custom).
    pub pv_span: Option<[f64; 2]>,
    /// CV span in EU (custom).
    pub cv_span: Option<[f64; 2]>,
    /// `"dependent"` or `"independent"` (custom).
    pub form: Option<EquationForm>,
    /// `"reverse"` or `"direct"` (custom).
    pub action: Option<ControlAction>,
    /// Update period in seconds (custom).
    pub update_s: Option<f64>,
    /// PV unit label.
    pub pv_unit: Option<String>,
    /// CV unit label.
    pub cv_unit: Option<String>,
    /// Links to other loops, for example
    /// `[{ kind = "cascade_outer", loop = "TIC100" }]`.
    #[serde(default)]
    pub links: Vec<LoopLink>,
    /// Period of the task that runs the instruction, seconds. Not read from
    /// the controller.
    pub task_period_s: Option<f64>,
}

fn tag(s: &str) -> Result<TagName, String> {
    TagName::parse(s).map_err(|e| e.0)
}

impl LoopEntry {
    /// Resolves the entry into a read plan.
    pub fn plan(&self, id: &str) -> Result<LoopPlan, String> {
        let kind = self.kind.loop_kind();
        let fixed = Fixed {
            pv_span: self.pv_span,
            cv_span: self.cv_span,
            form: self.form,
            action: self.action,
            update_s: self.update_s,
            pv_unit: self.pv_unit.clone(),
            cv_unit: self.cv_unit.clone(),
            links: self.links.clone(),
            task_period_s: self.task_period_s,
        };
        if let Some(p) = self.task_period_s
            && !(p.is_finite() && p > 0.0 && p <= 3600.0)
        {
            return Err(format!("loop {id}: task_period_s must be 0 to 3600 s"));
        }
        if kind == LoopKind::Custom {
            let need = |v: &Option<String>, what: &str| -> Result<TagName, String> {
                tag(v
                    .as_deref()
                    .ok_or_else(|| format!("loop {id}: custom loop needs `{what}`"))?)
            };
            let mut plan = LoopPlan {
                id: LoopId(id.to_owned()),
                kind,
                fast: vec![
                    (Fast::Pv, need(&self.pv, "pv")?),
                    (Fast::Cv, need(&self.cv, "cv")?),
                ],
                config: Vec::new(),
                fixed,
                verified: false,
                source: format!("custom tag map entry '{id}' (user-defined, not verified)"),
            };
            if let Some(sp) = &self.sp {
                plan.fast.push((Fast::Sp, tag(sp)?));
            }
            for (bit, t) in [
                (ModeBit::Cascade, &self.mode.cascade),
                (ModeBit::Auto, &self.mode.auto),
                (ModeBit::Manual, &self.mode.manual),
            ] {
                if let Some(t) = t {
                    plan.fast.push((Fast::Mode(bit), tag(t)?));
                }
            }
            let g = &self.gains;
            let dependent = [&g.kc, &g.ti_min, &g.td_min];
            let independent = [&g.kp, &g.ki_per_min, &g.kd_min];
            let dep_any = dependent.iter().any(|t| t.is_some());
            let ind_any = independent.iter().any(|t| t.is_some());
            if dep_any && ind_any {
                return Err(format!(
                    "loop {id}: give either kc/ti_min/td_min or kp/ki_per_min/kd_min, not both"
                ));
            }
            let set = if dep_any { dependent } else { independent };
            for (c, t) in [Cfg::PGain, Cfg::IGain, Cfg::DGain].into_iter().zip(set) {
                if let Some(t) = t {
                    plan.config.push((c, tag(t)?));
                }
            }
            if dep_any {
                plan.fixed.form = Some(EquationForm::Dependent);
            } else if ind_any {
                plan.fixed.form = Some(EquationForm::Independent);
            }
            if plan.fixed.pv_span.is_none() || plan.fixed.cv_span.is_none() {
                return Err(format!(
                    "loop {id}: custom loop needs `pv_span` and `cv_span`"
                ));
            }
            return Ok(plan);
        }
        let base = self
            .tag
            .as_deref()
            .ok_or_else(|| format!("loop {id}: `tag` (the instruction tag) is required"))?;
        let mut plan = builtin_plan(kind, base)?;
        plan.id = LoopId(id.to_owned());
        let mut overridden = Vec::new();
        for (f, v) in [
            (Fast::Pv, &self.pv),
            (Fast::Sp, &self.sp),
            (Fast::Cv, &self.cv),
        ] {
            if let Some(v) = v {
                let t = tag(v)?;
                for e in plan.fast.iter_mut().filter(|(k, _)| *k == f) {
                    e.1 = t.clone();
                }
                overridden.push(format!("{f:?}"));
            }
        }
        if !overridden.is_empty() {
            plan.verified = false;
            plan.source = format!(
                "{}; {} overridden by the tag map (not verified)",
                plan.source,
                overridden.join(", ")
            );
        }
        if self.pv_unit.is_some() {
            plan.fixed.pv_unit = self.pv_unit.clone();
        }
        if self.cv_unit.is_some() {
            plan.fixed.cv_unit = self.cv_unit.clone();
        }
        Ok(plan)
    }
}

impl TagMapFile {
    /// Parses a tag-map file.
    pub fn parse(text: &str) -> Result<Self, String> {
        toml::from_str(text).map_err(|e| e.to_string())
    }

    /// Every loop as a read plan.
    pub fn plans(&self) -> Result<Vec<LoopPlan>, String> {
        self.loops.iter().map(|(id, e)| e.plan(id)).collect()
    }
}

// ------------------------------------------------------- interpretation --

/// The loop mode from the fast values (`NaN` where a value is missing).
pub fn mode_of(kind: LoopKind, fast: &HashMap<Fast, f64>) -> LoopMode {
    if kind == LoopKind::Pid {
        let Some(ctl) = fast.get(&Fast::PidCtl).filter(|v| v.is_finite()) else {
            return LoopMode::Unknown;
        };
        let ctl = *ctl as i64 as u32;
        // PID-08: MO (bit 24) manual; SWM (bit 26) software manual.
        return if ctl & (1 << 24) != 0 || ctl & (1 << 26) != 0 {
            LoopMode::Manual
        } else {
            LoopMode::Auto
        };
    }
    let on = |b: ModeBit| {
        fast.get(&Fast::Mode(b))
            .is_some_and(|v| *v != 0.0 && v.is_finite())
    };
    if on(ModeBit::Hand) {
        LoopMode::Hand
    } else if on(ModeBit::Override) {
        LoopMode::Override
    } else if on(ModeBit::Manual) {
        LoopMode::Manual
    } else if on(ModeBit::Cascade) {
        LoopMode::Cascade
    } else if on(ModeBit::Auto) {
        LoopMode::Auto
    } else {
        LoopMode::Unknown
    }
}

/// Builds the loop configuration from the values read on the slow cycle.
/// `poll_period` is used as the update period when the instruction does not
/// report one (the configuration is then unverified).
pub fn assemble(
    plan: &LoopPlan,
    values: &HashMap<Cfg, f64>,
    poll_period: Seconds,
) -> Result<LoopConfig, String> {
    let get = |c: Cfg| values.get(&c).copied().filter(|v| v.is_finite());
    let flag = |c: Cfg| get(c).map(|v| v != 0.0);
    let mut verified = plan.verified;
    let mut notes: Vec<String> = Vec::new();
    let span = |lo: Option<f64>, hi: Option<f64>, what: &str| -> Result<EuSpan, String> {
        match (lo, hi) {
            (Some(lo), Some(hi)) => EuSpan::new(Eu::new(lo), Eu::new(hi))
                .map_err(|_| format!("{}: invalid {what} span {lo} to {hi}", plan.id)),
            _ => Err(format!("{}: {what} span not read", plan.id)),
        }
    };

    // Spans.
    let pv_span = match plan.fixed.pv_span {
        Some([lo, hi]) => span(Some(lo), Some(hi), "PV")?,
        None => match span(get(Cfg::PvMin), get(Cfg::PvMax), "PV") {
            Ok(s) => s,
            Err(e) if plan.kind == LoopKind::Pid => {
                // PID without EU scaling: fall back to the unscaled range.
                verified = false;
                notes.push("PV span from .MINI/.MAXI because .MAXS ≤ .MINS".into());
                span(get(Cfg::PvRawMin), get(Cfg::PvRawMax), "PV").map_err(|_| e)?
            }
            Err(e) => return Err(e),
        },
    };
    let cv_span = match plan.fixed.cv_span {
        Some([lo, hi]) => span(Some(lo), Some(hi), "CV")?,
        None => span(get(Cfg::CvMin), get(Cfg::CvMax), "CV")?,
    };

    // Form and action.
    let pid_ctl = get(Cfg::PidCtl).map(|v| v as i64 as u32);
    let form = if let Some(f) = plan.fixed.form {
        f
    } else if plan.kind == LoopKind::Pid {
        // PID-04: PE bit 23, 1 = dependent.
        match pid_ctl {
            Some(c) if c & (1 << 23) != 0 => EquationForm::Dependent,
            Some(_) => EquationForm::Independent,
            None => return Err(format!("{}: .CTL not read", plan.id)),
        }
    } else {
        match flag(Cfg::Dependent) {
            Some(true) => EquationForm::Dependent,
            Some(false) => EquationForm::Independent,
            // A custom loop without gains: the form does not matter until
            // gains are known (custom loops are never verified).
            None if plan.kind == LoopKind::Custom => {
                verified = false;
                notes.push("equation form not given; dependent assumed".into());
                EquationForm::Dependent
            }
            None => return Err(format!("{}: equation form not read", plan.id)),
        }
    };
    let action = if let Some(a) = plan.fixed.action {
        a
    } else if plan.kind == LoopKind::Pid {
        // PID-06: CA bit 25, 1 = direct.
        match pid_ctl {
            Some(c) if c & (1 << 25) != 0 => ControlAction::Direct,
            Some(_) => ControlAction::Reverse,
            None => return Err(format!("{}: .CTL not read", plan.id)),
        }
    } else {
        match flag(Cfg::Direct) {
            Some(true) => ControlAction::Direct,
            Some(false) => ControlAction::Reverse,
            None => {
                if plan.kind == LoopKind::Custom {
                    verified = false;
                    notes.push("action not given; reverse assumed".into());
                    ControlAction::Reverse
                } else {
                    return Err(format!("{}: control action not read", plan.id));
                }
            }
        }
    };

    // Update period.
    let update = match (
        plan.fixed.update_s,
        get(Cfg::Update),
        get(Cfg::UpdateConfigured),
    ) {
        (Some(s), _, _) if s > 0.0 => s,
        (_, Some(s), _) if s > 0.0 => s,
        (_, _, Some(s)) if s > 0.0 => s,
        _ => {
            verified = false;
            notes.push("update period unknown; poll period used".into());
            poll_period.get()
        }
    };

    // Gains.
    let gains = match (get(Cfg::PGain), get(Cfg::IGain), get(Cfg::DGain)) {
        (Some(p), i, d) => {
            let i = i.unwrap_or(0.0);
            let d = d.unwrap_or(0.0);
            Some(match (plan.kind, form) {
                (LoopKind::Pid, EquationForm::Independent) => InstructionGains::PidIndependent {
                    kp: PercentPerPercent::new(p),
                    ki: PerSecond::new(i),
                    kd: Seconds::new(d),
                },
                (LoopKind::Pid, EquationForm::Dependent) => InstructionGains::PidDependent {
                    kc: PercentPerPercent::new(p),
                    ti: Minutes::new(i),
                    td: Minutes::new(d),
                },
                (_, EquationForm::Independent) => InstructionGains::VelocityIndependent {
                    p_gain: PercentPerPercent::new(p),
                    i_gain: PerMinute::new(i),
                    d_gain: Minutes::new(d),
                },
                (_, EquationForm::Dependent) => InstructionGains::VelocityDependent {
                    kc: PercentPerPercent::new(p),
                    ti: Minutes::new(i),
                    td: Minutes::new(d),
                },
            })
        }
        _ => None,
    };

    let controller = gains.map(|g| {
        let mut s = ControllerSnapshot::new(g);
        let cv_w = cv_span.width().get();
        // CV limits: % for PID and PIDE, CV EU for PPID (PPID-09).
        let lim = |v: f64| {
            if plan.kind == LoopKind::Ppid {
                (v - cv_span.lo().get()) / cv_w * 100.0
            } else {
                v
            }
        };
        if let Some(v) = get(Cfg::CvLo) {
            s.cv_lo = Percent::new(lim(v));
        }
        if let Some(v) = get(Cfg::CvHi) {
            s.cv_hi = Percent::new(lim(v));
        }
        let rate = |v: f64| {
            if plan.kind == LoopKind::Ppid {
                v / cv_w * 100.0
            } else {
                v
            }
        };
        if let Some(v) = get(Cfg::RocIncr) {
            s.cv_roc_incr = PercentPerSecond::new(rate(v));
            // PIDE has one limit for both directions (PIDE-11).
            if plan.kind != LoopKind::Ppid {
                s.cv_roc_decr = PercentPerSecond::new(rate(v));
            }
        }
        if let Some(v) = get(Cfg::RocDecr) {
            s.cv_roc_decr = PercentPerSecond::new(rate(v));
        }
        if let Some(v) = get(Cfg::PSpWeight) {
            s.p_sp_weight = v;
        }
        if let Some(v) = get(Cfg::DSpWeight) {
            s.d_sp_weight = v;
        }
        if let Some(v) = flag(Cfg::DSmoothing) {
            s.d_smoothing = v;
        }
        if let Some(v) = flag(Cfg::PvProportional) {
            s.pv_proportional = v;
        }
        if let Some(v) = flag(Cfg::PvDerivative) {
            s.pv_derivative = v;
        }
        if let Some(c) = pid_ctl {
            // PID-07: DOE bit 27.
            s.derivative_of_error = c & (1 << 27) != 0;
        }
        s
    });
    if controller.is_none() {
        notes.push("gains not read".into());
    }

    let mut source = plan.source.clone();
    if !notes.is_empty() {
        source = format!("{source}; {}", notes.join("; "));
    }
    Ok(LoopConfig {
        id: plan.id.clone(),
        kind: plan.kind,
        pv_span,
        cv_span,
        form,
        action,
        update_period: Seconds::new(update),
        pv_unit: plan.fixed.pv_unit.clone(),
        cv_unit: plan.fixed.cv_unit.clone(),
        provenance: Provenance { verified, source },
        controller,
        links: plan.fixed.links.clone(),
        task_period: plan.fixed.task_period_s.map(Seconds::new),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use approx::assert_relative_eq;

    fn names(plan: &LoopPlan) -> Vec<String> {
        plan.fast
            .iter()
            .map(|(_, t)| t.to_string())
            .chain(plan.config.iter().map(|(_, t)| t.to_string()))
            .collect()
    }

    #[test]
    fn builtin_maps_build_member_paths() {
        let p = builtin_plan(LoopKind::Ppid, "Program:Area1.LIC300").unwrap();
        assert!(p.verified);
        let n = names(&p);
        assert!(n.contains(&"Program:Area1.LIC300.Val_PV".to_owned()));
        assert!(n.contains(&"Program:Area1.LIC300.Cfg_PGain".to_owned()));
        assert!(p.source.contains("PPID-05"));
        let p = builtin_plan(LoopKind::PPide, "FIC1").unwrap();
        assert!(!p.verified);
        assert!(p.source.contains("NOT verified"));
        assert!(builtin_plan(LoopKind::Custom, "X").is_err());
    }

    fn ppid_values() -> HashMap<Cfg, f64> {
        HashMap::from([
            (Cfg::PvMin, 0.0),
            (Cfg::PvMax, 200.0),
            (Cfg::CvMin, 0.0),
            (Cfg::CvMax, 50.0),
            (Cfg::PGain, 1.5),
            (Cfg::IGain, 2.0),
            (Cfg::DGain, 0.1),
            (Cfg::Dependent, 1.0),
            (Cfg::Direct, 0.0),
            (Cfg::Update, 0.25),
            (Cfg::UpdateConfigured, 0.5),
            (Cfg::CvLo, 5.0),
            (Cfg::CvHi, 45.0),
            (Cfg::RocIncr, 1.0),
            (Cfg::RocDecr, 0.0),
            (Cfg::PSpWeight, 0.8),
            (Cfg::DSpWeight, 0.0),
            (Cfg::DSmoothing, 1.0),
        ])
    }

    #[test]
    fn ppid_config_converts_cv_limits_to_percent() {
        let plan = builtin_plan(LoopKind::Ppid, "LIC300").unwrap();
        let c = assemble(&plan, &ppid_values(), Seconds::new(0.25)).unwrap();
        assert!(c.provenance.verified);
        assert_eq!(c.form, EquationForm::Dependent);
        assert_eq!(c.action, ControlAction::Reverse);
        assert_relative_eq!(c.update_period.get(), 0.25);
        assert_relative_eq!(c.pv_span.hi().get(), 200.0);
        let s = c.controller.unwrap();
        assert_eq!(
            s.gains,
            InstructionGains::VelocityDependent {
                kc: PercentPerPercent::new(1.5),
                ti: Minutes::new(2.0),
                td: Minutes::new(0.1)
            }
        );
        // 5 and 45 CVEU of a 0–50 span are 10 % and 90 %; 1 CVEU/s is 2 %/s.
        assert_relative_eq!(s.cv_lo.get(), 10.0);
        assert_relative_eq!(s.cv_hi.get(), 90.0);
        assert_relative_eq!(s.cv_roc_incr.get(), 2.0);
        assert_relative_eq!(s.cv_roc_decr.get(), 0.0);
        assert_relative_eq!(s.p_sp_weight, 0.8);
        assert!(s.d_smoothing);
    }

    #[test]
    fn ppid_falls_back_to_the_configured_period() {
        let plan = builtin_plan(LoopKind::Ppid, "LIC300").unwrap();
        let mut v = ppid_values();
        v.insert(Cfg::Update, 0.0);
        let c = assemble(&plan, &v, Seconds::new(0.25)).unwrap();
        assert_relative_eq!(c.update_period.get(), 0.5);
        assert!(c.provenance.verified);
        v.insert(Cfg::UpdateConfigured, 0.0);
        let c = assemble(&plan, &v, Seconds::new(0.25)).unwrap();
        assert_relative_eq!(c.update_period.get(), 0.25);
        assert!(!c.provenance.verified);
    }

    #[test]
    fn pid_reads_form_action_and_mode_from_ctl() {
        let plan = builtin_plan(LoopKind::Pid, "TIC1").unwrap();
        let ctl = ((1u32 << 23) | (1 << 25) | (1 << 27)) as f64;
        let v = HashMap::from([
            (Cfg::PvMin, 0.0),
            (Cfg::PvMax, 150.0),
            (Cfg::PGain, 2.0),
            (Cfg::IGain, 5.0),
            (Cfg::DGain, 0.0),
            (Cfg::PidCtl, ctl),
            (Cfg::Update, 1.0),
            (Cfg::CvLo, 0.0),
            (Cfg::CvHi, 100.0),
        ]);
        let c = assemble(&plan, &v, Seconds::new(0.25)).unwrap();
        assert_eq!(c.form, EquationForm::Dependent);
        assert_eq!(c.action, ControlAction::Direct);
        assert_relative_eq!(c.cv_span.hi().get(), 100.0);
        let s = c.controller.unwrap();
        assert!(s.derivative_of_error);
        assert_eq!(
            s.gains,
            InstructionGains::PidDependent {
                kc: PercentPerPercent::new(2.0),
                ti: Minutes::new(5.0),
                td: Minutes::new(0.0)
            }
        );
        let manual = HashMap::from([(Fast::PidCtl, (1u32 << 24) as f64)]);
        assert_eq!(mode_of(LoopKind::Pid, &manual), LoopMode::Manual);
        let auto = HashMap::from([(Fast::PidCtl, 0.0)]);
        assert_eq!(mode_of(LoopKind::Pid, &auto), LoopMode::Auto);
    }

    #[test]
    fn pid_without_scaling_uses_the_raw_range_and_is_unverified() {
        let plan = builtin_plan(LoopKind::Pid, "TIC1").unwrap();
        let v = HashMap::from([
            (Cfg::PvMin, 0.0),
            (Cfg::PvMax, 0.0),
            (Cfg::PvRawMin, 0.0),
            (Cfg::PvRawMax, 4095.0),
            (Cfg::PGain, 1.0),
            (Cfg::PidCtl, 0.0),
            (Cfg::Update, 0.5),
        ]);
        let c = assemble(&plan, &v, Seconds::new(0.25)).unwrap();
        assert_relative_eq!(c.pv_span.hi().get(), 4095.0);
        assert!(!c.provenance.verified);
    }

    #[test]
    fn pide_modes() {
        let m = |bits: &[(ModeBit, f64)]| {
            let f: HashMap<Fast, f64> = bits.iter().map(|(b, v)| (Fast::Mode(*b), *v)).collect();
            mode_of(LoopKind::Pide, &f)
        };
        assert_eq!(m(&[(ModeBit::Auto, 1.0)]), LoopMode::Auto);
        assert_eq!(
            m(&[(ModeBit::Cascade, 1.0), (ModeBit::Auto, 0.0)]),
            LoopMode::Cascade
        );
        assert_eq!(m(&[(ModeBit::Manual, 1.0)]), LoopMode::Manual);
        assert_eq!(
            m(&[(ModeBit::Hand, 1.0), (ModeBit::Manual, 1.0)]),
            LoopMode::Hand
        );
        assert_eq!(m(&[]), LoopMode::Unknown);
    }

    #[test]
    fn toml_custom_and_override_entries() {
        let text = r#"
            [discovery]
            p_pide_types = ["P_PIDE", "Site_PIDE"]

            [loops.FIC101]
            kind = "pide"
            tag = "FIC101"

            [loops.LIC300]
            kind = "ppid"
            tag = "Program:Area1.LIC300_AOI.PID"
            pv = "Program:Area1.LIC300_AOI.PV_Filtered"

            [loops.LIC200]
            kind = "custom"
            pv = "Program:Tank.LT200_Scaled"
            sp = "Program:Tank.LIC200_SP"
            cv = "Program:Tank.LIC200_Out"
            mode = { auto = "Program:Tank.LIC200_Auto" }
            pv_span = [0.0, 100.0]
            cv_span = [0.0, 100.0]
            action = "direct"
            gains = { kc = "Program:Tank.LIC200_Kc", ti_min = "Program:Tank.LIC200_Ti" }
            update_s = 0.5
        "#;
        let f = TagMapFile::parse(text).unwrap();
        assert_eq!(f.discovery.p_pide_types.len(), 2);
        let plans = f.plans().unwrap();
        assert_eq!(plans.len(), 3);
        let fic = plans.iter().find(|p| p.id.0 == "FIC101").unwrap();
        assert!(fic.verified);
        let lic300 = plans.iter().find(|p| p.id.0 == "LIC300").unwrap();
        assert!(!lic300.verified);
        assert_eq!(
            lic300
                .fast
                .iter()
                .find(|(f, _)| *f == Fast::Pv)
                .unwrap()
                .1
                .as_str(),
            "Program:Area1.LIC300_AOI.PV_Filtered"
        );
        let custom = plans.iter().find(|p| p.id.0 == "LIC200").unwrap();
        assert_eq!(custom.kind, LoopKind::Custom);
        assert_eq!(custom.fixed.form, Some(EquationForm::Dependent));
        let vals = HashMap::from([(Cfg::PGain, 0.7), (Cfg::IGain, 3.0)]);
        let c = assemble(custom, &vals, Seconds::new(0.25)).unwrap();
        assert_eq!(c.action, ControlAction::Direct);
        assert!(!c.provenance.verified);
        assert_relative_eq!(c.update_period.get(), 0.5);
    }

    #[test]
    fn toml_errors_are_reported() {
        assert!(TagMapFile::parse("[loops.X]\nkind = \"pid\"\nbogus = 1\n").is_err());
        let f = TagMapFile::parse("[loops.X]\nkind = \"custom\"\npv = \"A\"\n").unwrap();
        assert!(f.plans().is_err());
        let f = TagMapFile::parse("[loops.X]\nkind = \"pide\"\n").unwrap();
        assert!(f.plans().is_err());
        let f = TagMapFile::parse("[loops.X]\nkind = \"pide\"\ntag = \"A&b=c\"\n").unwrap();
        assert!(f.plans().is_err());
    }
}
