//! Indirect closed-loop identification (SPEC §11.3) with the PPID emulator
//! as the known controller. FOPDT under PPID PI control, three setpoint
//! steps, white PV noise σ = 0.3 %. Pass: K ±5 %, τ ±10 %, θ ±1 sample.

use lt_core::config::ControlAction;
use lt_core::units::{Minutes, PerMinute, Percent, PercentPerPercent, Seconds};
use lt_ident::closed_loop::{ClosedLoopData, fit_closed_loop};
use lt_ident::fit::{FitOptions, ModelKind};
use lt_sim::closed_loop::{Scenario, simulate};
use lt_sim::controller::Controller;
use lt_sim::logix::VelocityGains;
use lt_sim::logix::ppid::{Ppid, PpidConfig};
use lt_sim::measurement::MeasurementConfig;
use lt_sim::process::ProcessModel;

#[test]
fn fopdt_under_ppid_recovered() {
    let (k, tau, theta, dt) = (1.4, 60.0, 8.0, 1.0);
    let model = ProcessModel::Fopdt {
        k: PercentPerPercent::new(k),
        tau: Seconds::new(tau),
        theta: Seconds::new(theta),
    };
    // PPID independent gains for Kc = 2.0, Ti = 60 s: IGain = 60·Kc/Ti.
    let cfg = PpidConfig::new(
        VelocityGains::Independent {
            p_gain: PercentPerPercent::new(2.0),
            i_gain: PerMinute::new(2.0),
            d_gain: Minutes::new(0.0),
        },
        ControlAction::Reverse,
    );
    let make = move || -> Result<Box<dyn Controller>, lt_sim::SimError> {
        Ok(Box::new(Ppid::new(cfg, Seconds::new(dt), 40.0)?))
    };
    let mut c = make().expect("controller");
    let scenario = Scenario {
        duration: Seconds::new(1500.0),
        y0: Percent::new(50.0),
        u0: Percent::new(40.0),
        sp_changes: vec![
            (Seconds::new(50.0), Percent::new(56.0)),
            (Seconds::new(550.0), Percent::new(46.0)),
            (Seconds::new(1050.0), Percent::new(50.0)),
        ],
        disturbances: Vec::new(),
        measurement: MeasurementConfig::white(Percent::new(0.3), 99),
    };
    let run = simulate(&model, c.as_mut(), &scenario).expect("simulation");
    let data = ClosedLoopData {
        dt: Seconds::new(dt),
        sp: &run.sp,
        pv: &run.pv,
        cv: &run.cv,
    };
    let f = fit_closed_loop(&data, ModelKind::Fopdt, make, &FitOptions::default()).expect("fit");
    let ProcessModel::Fopdt {
        k: kh,
        tau: th,
        theta: dh,
    } = f.model
    else {
        panic!("wrong kind")
    };
    println!(
        "K {k}→{:.3}, τ {tau}→{:.2}, θ {theta}→{:.2}",
        kh.get(),
        th.get(),
        dh.get()
    );
    assert!((kh.get() - k).abs() / k <= 0.05);
    assert!((th.get() - tau).abs() / tau <= 0.10);
    assert!((dh.get() - theta).abs() <= dt);
    assert!(f.intervals.is_some());
}
