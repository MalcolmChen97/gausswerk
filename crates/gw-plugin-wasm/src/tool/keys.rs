//! Keys and icons by the names the contract has for them, and the keys a
//! tool has claimed.

use gw_plugin_api::{egui, icons};

/// The keys a tool can ask for, by their names in the WIT file. Escape
/// (the app's, to leave a tool), Tab (egui's, to move the keyboard between
/// widgets) and D (held, the app's, to edit the selection's axes) aren't
/// offered.
pub(crate) const KEYS: &[(&str, egui::Key)] = {
    use egui::Key::*;
    &[
        ("enter", Enter),
        ("backspace", Backspace),
        ("delete", Delete),
        ("insert", Insert),
        ("space", Space),
        ("home", Home),
        ("end", End),
        ("page-up", PageUp),
        ("page-down", PageDown),
        ("arrow-up", ArrowUp),
        ("arrow-down", ArrowDown),
        ("arrow-left", ArrowLeft),
        ("arrow-right", ArrowRight),
        ("a", A),
        ("b", B),
        ("c", C),
        ("e", E),
        ("f", F),
        ("g", G),
        ("h", H),
        ("i", I),
        ("j", J),
        ("k", K),
        ("l", L),
        ("m", M),
        ("n", N),
        ("o", O),
        ("p", P),
        ("q", Q),
        ("r", R),
        ("s", S),
        ("t", T),
        ("u", U),
        ("v", V),
        ("w", W),
        ("x", X),
        ("y", Y),
        ("z", Z),
        ("0", Num0),
        ("1", Num1),
        ("2", Num2),
        ("3", Num3),
        ("4", Num4),
        ("5", Num5),
        ("6", Num6),
        ("7", Num7),
        ("8", Num8),
        ("9", Num9),
        ("[", OpenBracket),
        ("]", CloseBracket),
        ("-", Minus),
        ("=", Equals),
        (",", Comma),
        (".", Period),
        ("/", Slash),
        (";", Semicolon),
    ]
};

/// A key event taken for the tool before the app's shortcuts, to send at
/// its next `update`.
pub(super) struct Claimed {
    /// Its name in [`KEYS`].
    pub(super) name: &'static str,
    pub(super) pressed: bool,
    pub(super) repeat: bool,
    pub(super) modifiers: egui::Modifiers,
}

/// The glyph of Phosphor icon `name` ("arrows-out" is `ARROWS_OUT`), if
/// the app has it.
pub(crate) fn icon_named(name: &str) -> Option<&'static str> {
    let wanted = name.to_uppercase().replace('-', "_");
    icons::ICONS
        .iter()
        .find(|(n, _)| *n == wanted)
        .map(|&(_, glyph)| glyph)
}

/// The key named `name` in the WIT file (in any case), and its name there;
/// `None` for one a tool can't have.
pub(crate) fn tool_key(name: &str) -> Option<(egui::Key, &'static str)> {
    let name = name.to_ascii_lowercase();
    KEYS.iter()
        .find(|(n, _)| *n == name)
        .map(|&(name, key)| (key, name))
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
    fn icons_and_shortcuts_are_looked_up_by_name() {
        assert_eq!(icon_named("eraser"), Some(icons::ERASER));
        assert_eq!(icon_named("arrows-out"), Some(icons::ARROWS_OUT));
        assert_eq!(icon_named("no such icon"), None);
        assert_eq!(letter_key("x"), Some(egui::Key::X));
        assert_eq!(letter_key("X"), Some(egui::Key::X));
        assert_eq!(letter_key("XY"), None);
        assert_eq!(letter_key("1"), None);
        assert_eq!(letter_key(""), None);
    }

    #[test]
    fn tool_keys_are_looked_up_by_their_wit_names() {
        assert_eq!(tool_key("enter"), Some((egui::Key::Enter, "enter")));
        assert_eq!(tool_key("Page-Up"), Some((egui::Key::PageUp, "page-up")));
        assert_eq!(tool_key("]"), Some((egui::Key::CloseBracket, "]")));
        // egui's names aren't the WIT file's.
        assert_eq!(tool_key("PageUp"), None);
        // The app's.
        for kept in ["escape", "tab", "d", "f1"] {
            assert_eq!(tool_key(kept), None, "{kept}");
        }
    }
}
