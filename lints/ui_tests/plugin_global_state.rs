//! A plugin with globals.

use std::any::Any;
use std::cell::Cell;
use std::sync::atomic::AtomicU32;
use std::sync::{LazyLock, OnceLock};

// What can't change, and what each instance has for itself, are fine.
static TABLE: [u32; 2] = [1, 2];
struct Plugin {
    once: OnceLock<u32>,
}

static COUNTER: AtomicU32 = AtomicU32::new(0);
static CACHE: LazyLock<Vec<u32>> = LazyLock::new(Vec::new);
static mut CHANGED: u32 = 0;
thread_local! {
    static LOCAL: Cell<u32> = const { Cell::new(0) };
}

fn inside_a_function() {
    static NEXT: AtomicU32 = AtomicU32::new(0);
}

fn downcasts(it: &(dyn Any + Send)) -> bool {
    it.downcast_ref::<Plugin>().is_some()
}

fn says_why() {
    #[expect(plugin_global_state, reason = "a test of exceptions")]
    static NEXT: AtomicU32 = AtomicU32::new(0);
}

fn main() {}
