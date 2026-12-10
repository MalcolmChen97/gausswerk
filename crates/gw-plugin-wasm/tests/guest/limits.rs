//! The limits a plugin runs within (time, memory, panics), and calls marked
//! while they run on wcmp.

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

/// On wcmp, each call into a plugin is marked while it runs, from what
/// it's asked as it starts, so one that never returns leaves its mark; a
/// call that traps doesn't.
#[cfg(wcmp)]
#[test]
fn calls_are_marked_while_they_run_on_wcmp() {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gw_plugin_wasm::CallMarks;

    #[derive(Default)]
    struct Log(RefCell<Vec<String>>);

    impl CallMarks for Log {
        fn begin(&self, id: &str) {
            self.0.borrow_mut().push(format!("begin {id}"));
        }

        fn end(&self, id: &str) {
            self.0.borrow_mut().push(format!("end {id}"));
        }
    }

    let Some(component) = component() else {
        return;
    };
    let log = Rc::new(Log::default());
    let host = PluginHost::new(limits())
        .unwrap()
        .with_call_marks(log.clone());
    let plugin = host.load(component).unwrap();
    let pairs = ["begin gausswerk.example", "end gausswerk.example"];
    assert_eq!(*log.0.borrow(), pairs, "asked what it adds, in one mark");
    log.0.borrow_mut().clear();
    plugin.run_menu_item("faint", &document()).unwrap();
    assert_eq!(*log.0.borrow(), pairs);
    log.0.borrow_mut().clear();
    plugin.run_menu_item("panic", &document()).unwrap_err();
    assert_eq!(*log.0.borrow(), pairs, "a trap ends its mark");
}
