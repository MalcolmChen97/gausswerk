//! The engine plugins run on, named in one place: wasmtime natively, and on
//! the web wcmp, whose API mirrors wasmtime's (see
//! `docs/design/sandboxed-plugins.md`, "The web's engine: wcmp"). The rest
//! of the host names the engine's types and macros through this module, so
//! most of it is the same code on both.

pub(crate) use wasmtime::component::{HasSelf, Linker, Resource, ResourceTable};
pub(crate) use wasmtime::{Result, Store, bail, format_err};
