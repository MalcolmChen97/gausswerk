//! Embeds the application icon (and version info) in the Windows executable,
//! so Explorer and the taskbar show it. Regenerate `assets/icon.ico` with
//! `cargo run -p gausswerk --example icon`.

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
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
