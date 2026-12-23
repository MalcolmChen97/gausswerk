//! Keys, shortcuts and icons by the names the contract has for them, and the
//! keys a tool has claimed.

use gw_plugin_api::{ClipboardCommand, egui, icons};

use crate::registry::named;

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

/// The keys held with a shortcut's, by the names `menu-item.add-shortcut` takes.
pub(crate) const MODIFIERS: [(&str, egui::Modifiers); 3] = [
    // Cmd on a Mac.
    ("ctrl", egui::Modifiers::COMMAND),
    ("shift", egui::Modifiers::SHIFT),
    ("alt", egui::Modifiers::ALT),
];

/// The shortcut `keys` names, as "ctrl+shift+home" (a key of [`KEYS`], after
/// the [`MODIFIERS`] held with it), or why it names none.
pub(crate) fn shortcut_named(keys: &str) -> Result<egui::KeyboardShortcut, String> {
    let none = || format!("no shortcut {keys:?}");
    let mut parts = keys.rsplit('+');
    let (key, _) = parts.next().and_then(tool_key).ok_or_else(none)?;
    let mut modifiers = egui::Modifiers::NONE;
    for held in parts {
        modifiers |= named(&MODIFIERS, held).ok_or_else(none)?;
    }
    let shortcut = egui::KeyboardShortcut::new(modifiers, key);
    use ClipboardCommand::{Copy, Cut, Paste};
    // The platform sends these as events, never as key presses.
    if [Copy, Cut, Paste].iter().any(|c| c.shortcut() == shortcut) {
        return Err(format!("{keys} is the clipboard's: see `set-clipboard`"));
    }
    Ok(shortcut)
}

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
    fn shortcuts_are_a_key_after_the_modifiers_held() {
        use egui::{Key, KeyboardShortcut, Modifiers};
        let found = |keys| shortcut_named(keys).unwrap();
        assert_eq!(found("f"), KeyboardShortcut::new(Modifiers::NONE, Key::F));
        assert_eq!(
            found("shift+ctrl+home"),
            KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::SHIFT, Key::Home)
        );
        assert_eq!(
            found("alt+-"),
            KeyboardShortcut::new(Modifiers::ALT, Key::Minus)
        );
        for none in [
            "", "ctrl", "ctrl+", "f+ctrl", "cmd+f", "ctrl + f", "f1", "d",
        ] {
            assert_eq!(
                shortcut_named(none).unwrap_err(),
                format!("no shortcut {none:?}")
            );
        }
        assert_eq!(
            shortcut_named("ctrl+v").unwrap_err(),
            "ctrl+v is the clipboard's: see `set-clipboard`"
        );
        assert!(shortcut_named("ctrl+shift+v").is_ok());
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
