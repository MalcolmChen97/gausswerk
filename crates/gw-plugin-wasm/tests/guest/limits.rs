//! The limits a plugin runs within: time, memory, panics.

use super::*;

/// On wcmp too: the component's memories are given the limit as their
/// maximum before it's compiled (`memory.rs`).
#[test]
fn a_plugin_that_panics_or_grabs_too_much_memory_is_switched_off() {
    let limits = Limits {
        memory: 256 << 20,
        ..limits()
    };
    for item in ["panic", "hog"] {
        let Some(plugin) = load(limits) else {
            return;
        };
        let err = plugin.run_menu_item(item, &document()).unwrap_err();
        assert!(matches!(err, CallError::Trapped(_)), "{item}: {err}");
        assert!(plugin.broken().is_some());
    }
}

/// A call over its time limit switches the plugin off: stopped there
/// natively, and on wcmp, which can't stop it, once it returns.
#[test]
fn a_call_over_its_time_limit_switches_the_plugin_off() {
    let limits = Limits {
        view_time: Duration::ZERO,
        ..limits()
    };
    let Some(plugin) = load(limits) else {
        return;
    };
    let err = plugin.view("filter", &document()).unwrap_err();
    assert!(matches!(err, CallError::Trapped(_)), "{err}");
    let why = plugin.broken().expect("switched off");
    if cfg!(wcmp) {
        assert!(why.starts_with("it ran for "), "{why}");
        assert!(why.ends_with(" ms, over its time limit of 0 ms"), "{why}");
    } else {
        assert!(why.contains("interrupt"), "{why}");
    }
}
