//! Identification from closed-loop data by the direct method: the recorded
//! CV is the model input. FOPDT under PI control with setpoint steps and
//! low measurement noise (σ = 0.05 %). Pass: K ±5 %, τ ±10 %, θ ±1 sample.

use lt_core::config::ControlAction;
use lt_core::units::{Percent, PercentPerPercent, Seconds};
use lt_ident::fit::{FitOptions, IdentData, ModelKind, fit_model};
use lt_sim::closed_loop::{Scenario, simulate};
use lt_sim::controller::{IdealGains, IdealPid, IdealPidConfig};
use lt_sim::measurement::MeasurementConfig;
use lt_sim::process::ProcessModel;

#[test]
fn fopdt_from_closed_loop_setpoint_steps() {
    let cases = [
        (1.5, 40.0, 6.0, 1.0),
        (0.6, 120.0, 20.0, 4.0),
        (3.0, 15.0, 2.0, 0.5),
    ];
    for (seed, &(k, tau, theta, dt)) in cases.iter().enumerate() {
        let model = ProcessModel::Fopdt {
            k: PercentPerPercent::new(k),
            tau: Seconds::new(tau),
            theta: Seconds::new(theta),
        };
        // Moderate SIMC-like PI: Kc = 0.5·τ/(K·θ)·0.5, Ti = τ.
        let kc = 0.25 * tau / (k * theta);
        let mut pi = IdealPid::new(
            IdealPidConfig::new(
                IdealGains::pi(PercentPerPercent::new(kc), Seconds::new(tau)),
                ControlAction::Reverse,
            ),
            Seconds::new(dt),
            40.0,
        )
        .expect("valid controller");
        let period = 6.0 * (tau + theta);
        let scenario = Scenario {
            duration: Seconds::new(3.0 * period),
            y0: Percent::new(50.0),
            u0: Percent::new(40.0),
            sp_changes: vec![
                (Seconds::new(0.1 * period), Percent::new(55.0)),
                (Seconds::new(1.1 * period), Percent::new(47.0)),
                (Seconds::new(2.1 * period), Percent::new(50.0)),
            ],
            disturbances: Vec::new(),
            measurement: MeasurementConfig::white(Percent::new(0.05), seed as u64 + 1),
        };
        let run = simulate(&model, &mut pi, &scenario).expect("simulation");
        let data = IdentData {
            dt: Seconds::new(dt),
            u: &run.cv,
            y: &run.pv,
        };
        let f = fit_model(&data, ModelKind::Fopdt, &FitOptions::default()).expect("fit");
        let ProcessModel::Fopdt {
            k: kh,
            tau: th,
            theta: dh,
        } = f.model
        else {
            panic!("wrong model kind")
        };
        assert!((kh.get() - k).abs() / k <= 0.05, "K {k} → {}", kh.get());
        assert!(
            (th.get() - tau).abs() / tau <= 0.10,
            "τ {tau} → {}",
            th.get()
        );
        assert!((dh.get() - theta).abs() <= dt, "θ {theta} → {}", dh.get());
    }
}
