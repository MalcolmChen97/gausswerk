//! That the code that names an enum's kinds to sandboxed plugins has them all.

use super::sources::*;

/// Sandboxed plugins get every kind of object, of event and of job's end by its
/// name, and a gizmo along every orientation. The host matches these enums with
/// a `_` arm, as they're `#[non_exhaustive]`: a kind it leaves out compiles, and
/// plugins get the object as `other`, never hear of the event, hear of a
/// failure, and have the gizmo along the scene's axes.
#[test]
fn the_sandbox_host_names_every_kind() {
    // An enum of the plugin API, and the host's functions with all its kinds.
    let named: [(&str, &str, &str, &[&str]); 4] = [
        (
            "ActiveObject",
            "panel.rs",
            "object.rs",
            &["to_wit", "from_wit", "one_of_each"],
        ),
        (
            "AppEvent",
            "lib.rs",
            "instance/event_calls.rs",
            &["app_event", "event_kinds"],
        ),
        (
            "JobOutcome",
            "job.rs",
            "requests.rs",
            &["job_end_kind", "job_end_kinds"],
        ),
        ("Orientation", "settings.rs", "gizmo.rs", &["axes"]),
    ];
    let crates = root().join("crates");
    let mut missing = Vec::new();
    for (name, api, host, functions) in named {
        let api = code(&crates.join("gw-plugin-api/src").join(api));
        let kinds = kinds(&api, name).unwrap_or_else(|| panic!("the API has no `enum {name}`"));
        assert!(!kinds.is_empty(), "`{name}` has no kinds as written");
        let code = code(&crates.join("gw-plugin-wasm/src").join(host));
        for function in functions {
            let (_, body) = code
                .split_once(&format!("fn {function}("))
                .unwrap_or_else(|| panic!("{host} has no `{function}`"));
            let body = body.split_once("\n}").map_or(body, |(body, _)| body);
            let left_out = kinds.iter().filter(|kind| !has_word(body, kind));
            missing.extend(left_out.map(|kind| format!("{name}::{kind}: {host}, `{function}`")));
        }
    }
    assert!(
        missing.is_empty(),
        "kinds the sandbox host (gw-plugin-wasm) doesn't name:\n{}",
        missing.join("\n")
    );
}
