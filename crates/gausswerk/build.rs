//! Embeds the application icon (and version info) in the Windows executable,
//! so Explorer and the taskbar show it. Regenerate `assets/icon.ico` with
//! `cargo run -p gausswerk --example icon`.
//!
//! Also writes the list of plugins this build has, from its features.

use std::fmt::Write as _;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    plugins();

    // `cfg(threads)`: work can run on other threads (`src/threads.rs`).
    // Always natively; on the web only in the threaded build, which turns
    // on the `atomics` target feature (`trunk-threads.sh`).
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

/// Writes `$OUT_DIR/plugins.rs`, which `src/app/plugins.rs` includes: the
/// plugins whose features are on. A feature named `gw-plugin-<name>` is
/// either an optional dependency on that plugin crate, which exports
/// `plugin()`, or a sandboxed plugin built into the app: `plugins/<name>`
/// at the workspace's root, whose Cargo.toml says `built-in = true`,
/// embedded from `plugins/<name>.wasm` here, where `scripts/sync.sh` puts
/// it. (`gw-plugin-wasm`, the sandbox's host, is named only as `dep:`, so
/// it has no feature.)
fn plugins() {
    let var =
        |key: &str| std::env::var(key).unwrap_or_else(|_| panic!("{key} is set for build scripts"));
    let here = PathBuf::from(var("CARGO_MANIFEST_DIR"));
    // A plugin crate that becomes a sandboxed plugin keeps its feature's name, so
    // the features alone don't tell Cargo to run this again: the dependency
    // it loses here does.
    println!("cargo:rerun-if-changed=Cargo.toml");
    let mut names: Vec<String> = std::env::vars()
        .filter_map(|(key, _)| Some(key.strip_prefix("CARGO_FEATURE_GW_PLUGIN_")?.to_lowercase()))
        .collect();
    // The order they're registered in, which only the Plugins window shows.
    names.sort_unstable();
    let (mut crates, mut sandboxed) = (String::new(), String::new());
    for name in names {
        let dir = name.replace('_', "-");
        let guest = here.join("../../plugins").join(&dir).join("Cargo.toml");
        let built_in = std::fs::read_to_string(&guest).is_ok_and(|manifest| {
            manifest
                .lines()
                .any(|line| line.trim() == "built-in = true")
        });
        if built_in {
            // Only for a file that exists: Cargo reruns a script whose
            // listed file is missing at every build.
            println!("cargo:rerun-if-changed={}", guest.display());
            let path = format!("concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/plugins/{dir}.wasm\")");
            let file = format!("\"{dir}.wasm\"");
            writeln!(
                sandboxed,
                "    BuiltIn {{ file: {file}, bytes: include_bytes!({path}) }},"
            )
            .unwrap();
        } else {
            writeln!(crates, "    registry.register(gw_plugin_{name}::plugin());").unwrap();
        }
    }
    let param = if crates.is_empty() {
        "_registry"
    } else {
        "registry"
    };
    let code = format!(
        "// Written by build.rs from the features this build has on.\n\n\
         fn register_crates({param}: &mut Registry) {{\n{crates}}}\n\n\
         #[cfg(feature = \"wasm-plugins\")]\n\
         const SANDBOXED: &[BuiltIn] = &[\n{sandboxed}];\n"
    );
    let out = PathBuf::from(var("OUT_DIR")).join("plugins.rs");
    std::fs::write(&out, code).unwrap_or_else(|e| panic!("writing {}: {e}", out.display()));
}
