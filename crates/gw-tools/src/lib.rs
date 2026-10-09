//! Built-in Gausswerk tools.

use gw_plugin_api::{Plugin, Registry};

pub fn register_all(registry: &mut Registry) {
    registry.register(Placeholder);
}

struct Placeholder;

impl Plugin for Placeholder {
    fn name(&self) -> &str {
        "(no tools yet)"
    }
}
