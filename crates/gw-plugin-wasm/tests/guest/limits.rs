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
        let Some(plugin) = load_tests(limits) else {
            return;
        };
        let err = plugin.run_menu_item(item, &document()).unwrap_err();
        assert!(matches!(err, CallError::Trapped(_)), "{item}: {err}");
        assert!(plugin.broken().is_some());
    }
}

/// On wcmp a call over its time limit can't be stopped, but switches the
/// plugin off once it returns. (Natively it's stopped:
/// `a_plugin_that_runs_too_long_is_stopped_and_switched_off`.)
#[test]
#[cfg(wcmp)]
fn a_call_over_its_time_limit_switches_the_plugin_off_on_wcmp() {
    let limits = Limits {
        time: Duration::ZERO,
        ..limits()
    };
    let Some(plugin) = load(limits) else {
        return;
    };
    let err = plugin.view("filter", &document()).unwrap_err();
    assert!(matches!(err, CallError::Trapped(_)), "{err}");
    let why = plugin.broken().expect("switched off");
    assert!(why.starts_with("it ran for "), "{why}");
    assert!(why.ends_with(" ms, over its time limit of 0 ms"), "{why}");
}
