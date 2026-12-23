//! The engine plugins run on, named in one place: wasmtime natively, and on
//! the web wcmp, whose API mirrors wasmtime's and which runs guests at the
//! browser's own speed. (wasmtime's Pulley interpreter is far slower at
//! per-splat loops and makes the bundle bigger; jco's JavaScript glue runs
//! with the page's rights and would be a second host.) The rest
//! of the host names the engine's types and macros through this module, so
//! most of it is the same code on both. `cfg(wcmp)` is set by `build.rs`:
//! on the web, and natively with the `wcmp` feature, which runs the tests on
//! the web's code (over wasmtime, wcmp's native backend).
//!
//! What differs beyond names: wcmp has no `InstancePre`, so exports are
//! found on an instance; compiling is `async` (the browser compiles in the
//! background), and so is each call into a component, though a call that
//! waits on nothing finishes when first polled ([`now`]); and wcmp has no
//! time or memory limits (the host limits a plugin's memories in its bytes,
//! `memory.rs`, and gives up calls over their time, `calls.rs`). Neither engine brings
//! WASI: `wasi.rs` links the parts Rust's std imports, on both.

/// What a call between the host and a plugin returns when it can fail, either
/// way round: the outer error stops the plugin, the inner one is the answer the
/// caller gets, a message unless `E` says otherwise.
pub(crate) type HostResult<T = (), E = String> = Result<std::result::Result<T, E>>;

/// What preparing or starting a plugin fails with: [`why`] says why.
#[cfg(not(wcmp))]
pub use wasmtime::Error;
/// A running instance of a component.
#[cfg(not(wcmp))]
pub(crate) use wasmtime::component::Instance as ComponentInstance;
/// Generates the bindings of a WIT world. wcmp's macro takes the same input
/// and generates the same names; its exports' calls are `async fn`s.
#[cfg(not(wcmp))]
pub(crate) use wasmtime::component::bindgen;
#[cfg(not(wcmp))]
pub(crate) use wasmtime::component::{HasSelf, Linker, Resource, ResourceTable};
#[cfg(not(wcmp))]
pub(crate) use wasmtime::{Result, Store, bail, format_err};
/// What preparing or starting a plugin fails with: [`why`] says why.
#[cfg(wcmp)]
pub use wcmp::Error;
/// A running instance of a component.
#[cfg(wcmp)]
pub(crate) use wcmp::Instance as ComponentInstance;
#[cfg(wcmp)]
pub(crate) use wcmp::{HasSelf, Linker, Resource, ResourceTable, Result, Store, bindgen};

/// An error made by the host, as `format!` would write it: wasmtime's macro
/// of that name natively.
#[cfg(wcmp)]
macro_rules! format_err {
    ($($message:tt)*) => {
        $crate::engine::Error::from(::anyhow::anyhow!($($message)*))
    };
}

/// Returns early with [`format_err!`]'s error.
#[cfg(wcmp)]
macro_rules! bail {
    ($($message:tt)*) => {
        return ::core::result::Result::Err($crate::engine::format_err!($($message)*))
    };
}

// Macros made with `macro_rules!` are named by path only once re-exported.
#[cfg(wcmp)]
pub(crate) use {bail, format_err};

/// A call's result: natively the call has been made already.
#[cfg(not(wcmp))]
pub(crate) fn now<T>(result: Result<T>) -> Result<T> {
    result
}

/// A call's result. Natively the call has been made already; with wcmp it's
/// a future, polled here once: a call that waits on nothing (none of the
/// host's functions do) finishes then. One that doesn't is an error rather
/// than a wait, so this is checked, not assumed.
#[cfg(wcmp)]
pub(crate) fn now<T>(call: impl Future<Output = Result<T>>) -> Result<T> {
    use std::task::{Context, Poll, Waker};
    let mut call = std::pin::pin!(call);
    match call.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(result) => result,
        Poll::Pending => bail!("the call waited for something, which a plugin's calls can't"),
    }
}

/// The engine, over its backend: wasmtime's, natively.
#[cfg(all(wcmp, not(target_arch = "wasm32")))]
pub(crate) fn engine() -> Result<wcmp::Engine> {
    let backend = wcmp_wasm_core_wasmtime::Wasmtime::new().map_err(|e| format_err!("{e}"))?;
    wcmp::Engine::with_backend(backend)
}

/// The engine, over its backend: the browser's own WebAssembly, made
/// without JavaScript Promise Integration (JSPI).
///
/// With JSPI, the backend makes each call through `WebAssembly.promising`,
/// so a guest may wait on the host. A call that returns does so at once,
/// but one that traps only rejects its promise, which is read on a later
/// microtask: polled once ([`now`]), a trap would look like a call that
/// waits, and why it trapped would be lost. The host's functions never wait, so
/// nothing needs JSPI; without it (as in browsers that don't have it) a
/// call is a plain one, and a trap fails it at once. The backend has no
/// option for that, and reads `WebAssembly.Suspending` once, when it's
/// made: it's hidden meanwhile.
#[cfg(target_arch = "wasm32")]
pub(crate) fn engine() -> Result<wcmp::Engine> {
    let backend = without_jspi(wcmp_wasm_core_web::Web::new);
    wcmp::Engine::with_backend(backend)
}

/// What `make` makes while `WebAssembly.Suspending` is hidden, which is
/// put back after.
#[cfg(target_arch = "wasm32")]
fn without_jspi<T>(make: impl FnOnce() -> T) -> T {
    use js_sys::Reflect;
    use js_sys::wasm_bindgen::JsCast as _;
    let webassembly = Reflect::get(&js_sys::global(), &"WebAssembly".into()).ok();
    let webassembly = webassembly.and_then(|w| w.dyn_into::<js_sys::Object>().ok());
    let key = "Suspending".into();
    let hidden = webassembly.as_ref().and_then(|webassembly| {
        let suspending = Reflect::get(webassembly, &key).ok()?;
        let deleted = Reflect::delete_property(webassembly, &key).ok()?;
        (deleted && !suspending.is_undefined()).then_some(suspending)
    });
    let made = make();
    if let (Some(webassembly), Some(suspending)) = (&webassembly, hidden) {
        let _ = Reflect::set(webassembly, &key, &suspending);
    }
    made
}

/// What a trap (or another error) says, with its causes, each after a
/// colon.
#[cfg(not(wcmp))]
pub fn why(error: &Error) -> String {
    format!("{error:#}")
}

/// What a trap (or another error) says, with its causes, each after a
/// colon (what wasmtime's `{:#}` writes).
#[cfg(wcmp)]
pub fn why(error: &Error) -> String {
    // The host's own errors, without the "host error: " wcmp puts first.
    if let Error::Host(error) = error {
        return format!("{error:#}");
    }
    let mut text = error.to_string();
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        let cause_text = cause.to_string();
        // Some errors repeat their source's message in their own.
        if !text.contains(&cause_text) {
            text.push_str(": ");
            text.push_str(&cause_text);
        }
        source = cause.source();
    }
    text
}
