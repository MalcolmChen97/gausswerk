//! Sets `cfg(wcmp)` when plugins run on wcmp: always on the web, and
//! natively with the `wcmp` feature (for testing the web's host code). The
//! code says `#[cfg(wcmp)]` rather than repeating the condition.

fn main() {
    println!("cargo::rustc-check-cfg=cfg(wcmp)");
    let web = std::env::var("CARGO_CFG_TARGET_ARCH").is_ok_and(|arch| arch == "wasm32");
    if web || std::env::var_os("CARGO_FEATURE_WCMP").is_some() {
        println!("cargo::rustc-cfg=wcmp");
    }
}
