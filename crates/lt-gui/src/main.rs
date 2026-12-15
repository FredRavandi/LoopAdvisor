//! LoopAdvisor desktop application. The GUI is built in M2; this stub only
//! prints the version so that the release build and packaging can be tested.

fn main() {
    println!(
        "LoopAdvisor {} (GUI not built yet). Advisory only. Verify and apply under site MOC.",
        env!("CARGO_PKG_VERSION")
    );
}
