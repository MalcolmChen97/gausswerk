//! Sets `cfg(wcmp)` when plugins run on wcmp: always on the web, and
//! natively with the `wcmp` feature (for testing the web's host code). The
//! code says `#[cfg(wcmp)]` rather than repeating the condition.

fn main() {
    println!("cargo::rustc-check-cfg=cfg(wcmp)");
    // The threaded web build (the `atomics` target feature on): formats and
    // jobs run on a worker apart of the plugin's own (`lane.rs`).
    println!("cargo::rustc-check-cfg=cfg(web_threads)");
    // Formats' and jobs' calls are encoded as bytes (`wire.rs`): for a
    // worker apart, and natively on wcmp, where the tests run every call
    // through the encoding. Not in the single-threaded web build.
    println!("cargo::rustc-check-cfg=cfg(wire)");
    let atomics = std::env::var("CARGO_CFG_TARGET_FEATURE")
        .is_ok_and(|features| features.split(',').any(|f| f == "atomics"));
    let web = std::env::var("CARGO_CFG_TARGET_ARCH").is_ok_and(|arch| arch == "wasm32");
    if web || std::env::var_os("CARGO_FEATURE_WCMP").is_some() {
        println!("cargo::rustc-cfg=wcmp");
    }
    if web && atomics {
        println!("cargo::rustc-cfg=web_threads");
    }
    if web && atomics || !web && std::env::var_os("CARGO_FEATURE_WCMP").is_some() {
        println!("cargo::rustc-cfg=wire");
    }
}
