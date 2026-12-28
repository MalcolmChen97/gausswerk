//! Stands in for a built-in plugin.

pub struct Paint;
pub use std::string::String as Reexported;

pub fn plugin() -> Paint {
    Paint
}
