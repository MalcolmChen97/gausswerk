//! The words a menu item, panel or tool is found by in the command palette.

/// The most words an item can have, and the most characters of each.
const MAX: usize = 50;
const MAX_LENGTH: usize = 100;

/// An item's keywords.
#[derive(Clone, Debug, Default)]
pub(crate) struct Keywords {
    words: Vec<String>,
    /// `words` for as long as the app runs, once the plugin has registered.
    kept: Vec<&'static str>,
}

impl Keywords {
    /// Sets them, or says why they can't be.
    pub(super) fn set(&mut self, words: Vec<String>) -> Result<(), String> {
        if words.len() > MAX {
            return Err(format!("{} keywords (at most {MAX})", words.len()));
        }
        if let Some(long) = words.iter().find(|w| w.chars().count() > MAX_LENGTH) {
            return Err(format!("a keyword over {MAX_LENGTH} characters: {long:?}"));
        }
        self.words = words;
        Ok(())
    }

    /// Leaks them, for [`Self::kept`]: the API's `about()` lends a slice of
    /// `&str`s, which an item can't make from `String`s of its own without a
    /// place to keep it. Once per load of the plugin, after `register`, so a
    /// plugin setting them over and over leaks nothing more.
    pub(super) fn keep(&mut self) {
        let words = std::mem::take(&mut self.words).into_iter();
        self.kept = words.map(|word| &*word.leak()).collect();
    }

    pub(crate) fn kept(&self) -> &[&'static str] {
        &self.kept
    }
}
