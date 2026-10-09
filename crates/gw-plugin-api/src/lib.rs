//! The extension surface of Gausswerk. Every feature, built-in or third-party,
//! registers itself here instead of being wired into the app directly.

pub trait Plugin {
    /// Human-readable name shown in the UI.
    fn name(&self) -> &str;
}

#[derive(Default)]
pub struct Registry {
    plugins: Vec<Box<dyn Plugin>>,
}

impl Registry {
    pub fn register(&mut self, plugin: impl Plugin + 'static) {
        self.plugins.push(Box::new(plugin));
    }

    pub fn plugins(&self) -> impl Iterator<Item = &dyn Plugin> {
        self.plugins.iter().map(|p| p.as_ref())
    }
}
