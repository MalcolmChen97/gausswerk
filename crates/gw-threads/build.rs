//! Sets `cfg(threads)`: there are threads besides the calling one. Always
//! natively; on the web only in the threaded build, which turns on the
//! `atomics` target feature (`crates/gausswerk/trunk-threads.sh`).

fn main() {
    println!("cargo:rustc-check-cfg=cfg(threads)");
    let wasm = std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("wasm32");
    let atomics = std::env::var("CARGO_CFG_TARGET_FEATURE")
        .is_ok_and(|features| features.split(',').any(|f| f == "atomics"));
    if !wasm || atomics {
        println!("cargo:rustc-cfg=threads");
    }
}
