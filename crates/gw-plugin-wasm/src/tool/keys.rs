//! The keys a tool has claimed, and those a shortcut's letter names.

use gw_plugin_api::egui;

/// A key event taken for the tool before the app's shortcuts, to send at
/// its next `update`.
pub(super) struct Claimed {
    /// Its name in [`gw_plugin_api::names::KEYS`].
    pub(super) name: &'static str,
    pub(super) pressed: bool,
    pub(super) repeat: bool,
    pub(super) modifiers: egui::Modifiers,
}

/// The key of a shortcut `letter`, A to Z.
pub(crate) fn letter_key(letter: &str) -> Option<egui::Key> {
    let mut chars = letter.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) if c.is_ascii_alphabetic() => {
            egui::Key::from_name(&c.to_ascii_uppercase().to_string())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_are_looked_up() {
        assert_eq!(letter_key("x"), Some(egui::Key::X));
        assert_eq!(letter_key("X"), Some(egui::Key::X));
        assert_eq!(letter_key("XY"), None);
        assert_eq!(letter_key("1"), None);
        assert_eq!(letter_key(""), None);
    }
}
