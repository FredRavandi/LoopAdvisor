//! End-to-end check of the Logix conversions (CONV-03, CONV-04): ideal PID
//! gains converted to each instruction's members and run in that
//! instruction's emulator must reproduce the closed-loop response of the
//! reference ideal controller. A factor-of-60 error in any conversion
//! changes the response by far more than the tolerance.

#![allow(clippy::expect_used)] // Test helpers outside #[test] functions.

use lt_core::config::ControlAction;
use lt_core::units::{Percent, PercentPerPercent, Seconds};
use lt_sim::closed_loop::{Scenario, simulate};
use lt_sim::controller::{Controller, IdealPid, IdealPidConfig};
use lt_sim::logix::pid::{Pid, PidConfig};
use lt_sim::logix::pide::{Pide, PideConfig};
use lt_sim::logix::ppid::{Ppid, PpidConfig};
use lt_sim::process::ProcessModel;
use lt_tuning::ideal::IdealGains;
use lt_tuning::logix::{Form, to_pid, to_velocity};

fn run(model: &ProcessModel, c: &mut dyn Controller) -> Vec<f64> {
    let sc = Scenario::setpoint_step(
        Seconds::new(600.0),
        Percent::new(50.0),
        Percent::new(40.0),
        Seconds::new(10.0),
        Percent::new(5.0),
    );
    let mut sc = sc;
    sc.disturbances
        .push(lt_sim::disturbance::Disturbance::Step {
            at: Seconds::new(300.0),
            size: Percent::new(-4.0),
        });
    simulate(model, c, &sc).expect("simulation").y
}

fn max_diff(a: &[f64], b: &[f64]) -> f64 {
    a.iter()
        .zip(b)
        .map(|(x, y)| (x - y).abs())
        .fold(0.0, f64::max)
}

#[test]
fn every_instruction_reproduces_the_ideal_controller() {
    let model = ProcessModel::Fopdt {
        k: PercentPerPercent::new(1.2),
        tau: Seconds::new(40.0),
        theta: Seconds::new(6.0),
    };
    let dt = Seconds::new(0.05);
    for gains in [
        IdealGains::pi(PercentPerPercent::new(1.5), Seconds::new(40.0)),
        IdealGains::pid(
            PercentPerPercent::new(2.0),
            Seconds::new(40.0),
            Seconds::new(4.0),
        ),
    ] {
        let mut cfg = IdealPidConfig::new(gains, ControlAction::Reverse);
        cfg.n = 1e6; // effectively unfiltered, like the emulators
        let reference = run(&model, &mut IdealPid::new(cfg, dt, 40.0).expect("ideal"));
        for form in [Form::Independent, Form::Dependent] {
            let v = to_velocity(&gains, form).expect("velocity gains");
            let mut ppid =
                Ppid::new(PpidConfig::new(v, ControlAction::Reverse), dt, 40.0).expect("ppid");
            let mut pide =
                Pide::new(PideConfig::new(v, ControlAction::Reverse), dt, 40.0).expect("pide");
            let p = to_pid(&gains, form).expect("pid gains");
            let mut pid =
                Pid::new(PidConfig::new(p, ControlAction::Reverse), dt, 40.0).expect("pid");
            for (name, c) in [
                ("PPID", &mut ppid as &mut dyn Controller),
                ("PIDE", &mut pide),
                ("PID", &mut pid),
            ] {
                let d = max_diff(&reference, &run(&model, c));
                assert!(
                    d < 0.02,
                    "{name} {form:?} {gains:?}: max PV difference {d} %"
                );
            }
        }
    }
}
