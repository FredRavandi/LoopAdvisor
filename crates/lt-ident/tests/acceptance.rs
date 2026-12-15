//! SPEC §11 identification acceptance tests.
//!
//! FOPDT: 100 seeded cases with K ∈ [0.2, 5], τ ∈ [5, 300] s,
//! θ ∈ [1, 60] s (uniform), Δt = min(θ/4, τ/10). The input is a doublet of
//! amplitude a ∈ [3, 10] % with each half lasting θ + 5τ, followed by the
//! same time at the base value. Measurement noise is white Gaussian with
//! σ = 2 % of |K·a| (decision D-011). Pass: K within ±5 %, τ within ±10 %,
//! θ within ±1 sample, in at least 95 of 100 cases.
//!
//! IPDT: the same with Ki ∈ [0.001, 0.05] %/s per %, θ ∈ [1, 60] s,
//! Δt = θ/4, each doublet half lasting 5θ + 40·Δt, σ = 2 % of the peak PV
//! excursion |Ki·a·half|. Pass: Ki within ±5 %, θ within ±1 sample, in at
//! least 95 of 100 cases.

#![allow(clippy::expect_used)] // Test helpers outside #[test] functions.

use lt_core::rng::Rng;
use lt_core::units::{IntegratingGain, PercentPerPercent, Seconds};
use lt_ident::fit::{FitOptions, IdentData, ModelKind, fit_model};
use lt_sim::process::{ProcessModel, simulate};

fn doublet(n_pre: usize, n_half: usize, n_post: usize, base: f64, a: f64) -> Vec<f64> {
    let mut u = vec![base; n_pre];
    u.extend(std::iter::repeat_n(base + a, n_half));
    u.extend(std::iter::repeat_n(base - a, n_half));
    u.extend(std::iter::repeat_n(base, n_post));
    u
}

fn measured(model: &ProcessModel, dt: f64, u: &[f64], y0: f64, sd: f64, rng: &mut Rng) -> Vec<f64> {
    let du: Vec<f64> = u.iter().map(|v| v - u[0]).collect();
    let x = simulate(model, Seconds::new(dt), &du).expect("valid model");
    let mut y = vec![y0];
    y.extend(x[..u.len() - 1].iter().map(|v| y0 + v));
    y.into_iter().map(|v| v + sd * rng.normal()).collect()
}

#[test]
fn fopdt_acceptance_100_cases() {
    let mut rng = Rng::seeded(0x5EED_F0D7);
    let mut pass = 0;
    let mut failures = Vec::new();
    for case in 0..100 {
        let k = rng.uniform_range(0.2, 5.0);
        let tau = rng.uniform_range(5.0, 300.0);
        let theta = rng.uniform_range(1.0, 60.0);
        let a = rng.uniform_range(3.0, 10.0);
        let dt = (theta / 4.0).min(tau / 10.0);
        let half = ((theta + 5.0 * tau) / dt).ceil() as usize;
        let u = doublet(10, half, half, 50.0, a);
        let model = ProcessModel::Fopdt {
            k: PercentPerPercent::new(k),
            tau: Seconds::new(tau),
            theta: Seconds::new(theta),
        };
        let y = measured(&model, dt, &u, 40.0, 0.02 * (k * a).abs(), &mut rng);
        let data = IdentData {
            dt: Seconds::new(dt),
            u: &u,
            y: &y,
        };
        let ok = match fit_model(&data, ModelKind::Fopdt, &FitOptions::default()) {
            Ok(f) => match f.model {
                ProcessModel::Fopdt {
                    k: kh,
                    tau: th,
                    theta: dh,
                } => {
                    let ek = (kh.get() - k).abs() / k;
                    let et = (th.get() - tau).abs() / tau;
                    let ed = (dh.get() - theta).abs() / dt;
                    let ok = ek <= 0.05 && et <= 0.10 && ed <= 1.0;
                    if !ok {
                        failures.push(format!(
                            "case {case}: K {k:.3}→{:.3} τ {tau:.1}→{:.1} θ {theta:.2}→{:.2} (Δt {dt:.3})",
                            kh.get(),
                            th.get(),
                            dh.get()
                        ));
                    }
                    ok
                }
                _ => false,
            },
            Err(e) => {
                failures.push(format!("case {case}: {e}"));
                false
            }
        };
        if ok {
            pass += 1;
        }
    }
    println!("FOPDT acceptance: {pass}/100 pass");
    for f in &failures {
        println!("  {f}");
    }
    assert!(
        pass >= 95,
        "only {pass}/100 cases pass:\n{}",
        failures.join("\n")
    );
}

#[test]
fn ipdt_acceptance_100_cases() {
    let mut rng = Rng::seeded(0x5EED_1BD7);
    let mut pass = 0;
    let mut failures = Vec::new();
    for case in 0..100 {
        let ki = rng.uniform_range(0.001, 0.05);
        let theta = rng.uniform_range(1.0, 60.0);
        let a = rng.uniform_range(3.0, 10.0);
        let dt = theta / 4.0;
        let half_t = 5.0 * theta + 40.0 * dt;
        let half = (half_t / dt).ceil() as usize;
        let u = doublet(10, half, half, 50.0, a);
        let model = ProcessModel::Ipdt {
            ki: IntegratingGain::new(ki),
            theta: Seconds::new(theta),
        };
        let sd = 0.02 * (ki * a * half_t).abs();
        let y = measured(&model, dt, &u, 40.0, sd, &mut rng);
        let data = IdentData {
            dt: Seconds::new(dt),
            u: &u,
            y: &y,
        };
        let ok = match fit_model(&data, ModelKind::Ipdt, &FitOptions::default()) {
            Ok(f) => match f.model {
                ProcessModel::Ipdt { ki: kh, theta: dh } => {
                    let ek = (kh.get() - ki).abs() / ki;
                    let ed = (dh.get() - theta).abs() / dt;
                    let ok = ek <= 0.05 && ed <= 1.0;
                    if !ok {
                        failures.push(format!(
                            "case {case}: Ki {ki:.4}→{:.4} θ {theta:.2}→{:.2} (Δt {dt:.3})",
                            kh.get(),
                            dh.get()
                        ));
                    }
                    ok
                }
                _ => false,
            },
            Err(e) => {
                failures.push(format!("case {case}: {e}"));
                false
            }
        };
        if ok {
            pass += 1;
        }
    }
    println!("IPDT acceptance: {pass}/100 pass");
    for f in &failures {
        println!("  {f}");
    }
    assert!(
        pass >= 95,
        "only {pass}/100 cases pass:\n{}",
        failures.join("\n")
    );
}
