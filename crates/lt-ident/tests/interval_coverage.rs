//! The 95 % confidence intervals must cover the true parameters in about
//! 95 % of noisy repeats. 200 seeded repeats of a FOPDT step test with
//! white noise; accept coverage ≥ 90 % for each parameter (the binomial
//! 1st percentile at p = 0.95, n = 200 is about 90.5 %).

use lt_core::rng::Rng;
use lt_core::units::{PercentPerPercent, Seconds};
use lt_ident::fit::{FitOptions, GainInterval, IdentData, ModelKind, fit_model};
use lt_sim::process::{ProcessModel, simulate};

#[test]
fn fopdt_interval_coverage() {
    let m = ProcessModel::Fopdt {
        k: PercentPerPercent::new(1.0),
        tau: Seconds::new(20.0),
        theta: Seconds::new(3.0),
    };
    let u: Vec<f64> = (0..300)
        .map(|k| if k >= 20 { 60.0 } else { 50.0 })
        .collect();
    let du: Vec<f64> = u.iter().map(|v| v - 50.0).collect();
    let x = simulate(&m, Seconds::new(1.0), &du).expect("valid model");
    let n = 200;
    let (mut ck, mut ct, mut cd) = (0, 0, 0);
    for seed in 0..n {
        let mut rng = Rng::seeded(seed);
        let mut y = vec![50.0];
        y.extend(x[..299].iter().map(|v| 50.0 + v));
        let y: Vec<f64> = y.into_iter().map(|v| v + 0.5 * rng.normal()).collect();
        let data = IdentData {
            dt: Seconds::new(1.0),
            u: &u,
            y: &y,
        };
        let f = fit_model(&data, ModelKind::Fopdt, &FitOptions::default()).expect("fit");
        let iv = f.intervals.expect("intervals");
        if let GainInterval::Gain(g) = iv.gain
            && g.lo.get() <= 1.0
            && 1.0 <= g.hi.get()
        {
            ck += 1;
        }
        let t = iv.tau.expect("tau interval");
        if t.lo.get() <= 20.0 && 20.0 <= t.hi.get() {
            ct += 1;
        }
        if iv.theta.lo.get() <= 3.0 && 3.0 <= iv.theta.hi.get() {
            cd += 1;
        }
    }
    println!("coverage K {ck}/{n}, tau {ct}/{n}, theta {cd}/{n}");
    let min = (0.90 * n as f64) as u64;
    assert!(
        ck >= min && ct >= min && cd >= min,
        "coverage K {ck} tau {ct} theta {cd} of {n}"
    );
}
