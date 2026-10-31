//! Embeds the application icon (and version info) in the Windows executable,
//! so Explorer and the taskbar show it. Regenerate `assets/icon.ico` with
//! `cargo run -p gausswerk --example icon`.

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");

    // `cfg(threads)`: work can run on other threads (`src/threads.rs`).
    // Always natively; on the web only in the threaded build, which turns
    // on the `atomics` target feature (see docs/notes/app.md).
    println!("cargo:rustc-check-cfg=cfg(threads)");
    let wasm = std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("wasm32");
    let atomics = std::env::var("CARGO_CFG_TARGET_FEATURE")
        .is_ok_and(|features| features.split(',').any(|f| f == "atomics"));
    if !wasm || atomics {
        println!("cargo:rustc-cfg=threads");
    }

    // Build scripts run on the host: check the target, not `cfg(windows)`, so
    // a web build on Windows doesn't try to embed a resource.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut resource = winresource::WindowsResource::new();
        resource.set_icon("assets/icon.ico");
        if let Err(e) = resource.compile() {
            // E.g. no resource compiler (Windows SDK) found: build without the icon.
            println!("cargo:warning=could not embed the application icon: {e}");
        }
    }
}
