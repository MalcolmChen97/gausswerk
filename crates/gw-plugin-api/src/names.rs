//! Icons, keys and shortcuts by name, as commands
//! ([`crate::CommandAbout`]) and sandboxed plugins give them.

use crate::{ClipboardCommand, egui, icons};

/// The keys plugins can ask for, by name. Escape (the app's, to leave a
/// tool), Tab (egui's, to move the keyboard between widgets) and D (held,
/// the app's, to edit the selection's axes) aren't offered.
pub const KEYS: &[(&str, egui::Key)] = {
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

/// The keys held with a shortcut's, by name.
pub const MODIFIERS: [(&str, egui::Modifiers); 3] = [
    // Cmd on a Mac.
    ("ctrl", egui::Modifiers::COMMAND),
    ("shift", egui::Modifiers::SHIFT),
    ("alt", egui::Modifiers::ALT),
];

/// The key named `name` in [`KEYS`] (in any case), and its name there.
pub fn key_named(name: &str) -> Option<(egui::Key, &'static str)> {
    let name = name.to_ascii_lowercase();
    KEYS.iter()
        .find(|(n, _)| *n == name)
        .map(|&(name, key)| (key, name))
}

/// The shortcut `keys` names, as "ctrl+shift+home" (a key of [`KEYS`], after
/// the [`MODIFIERS`] held with it), or why it names none.
pub fn shortcut_named(keys: &str) -> Result<egui::KeyboardShortcut, String> {
    let none = || format!("no shortcut {keys:?}");
    let mut parts = keys.rsplit('+');
    let (key, _) = parts.next().and_then(key_named).ok_or_else(none)?;
    let mut modifiers = egui::Modifiers::NONE;
    for held in parts {
        let found = MODIFIERS.iter().find(|(name, _)| *name == held);
        modifiers |= found.ok_or_else(none)?.1;
    }
    let shortcut = egui::KeyboardShortcut::new(modifiers, key);
    use ClipboardCommand::{Copy, Cut, Paste};
    // The platform sends these as events, never as key presses.
    if [Copy, Cut, Paste].iter().any(|c| c.shortcut() == shortcut) {
        return Err(format!(
            "{keys} is the clipboard's, which a menu item takes as its clipboard command"
        ));
    }
    Ok(shortcut)
}

/// The glyph of Phosphor icon `name` ("arrows-out" is `ARROWS_OUT`), if
/// the app has it.
pub fn icon_named(name: &str) -> Option<&'static str> {
    let wanted = name.to_uppercase().replace('-', "_");
    icons::ICONS
        .iter()
        .find(|(n, _)| *n == wanted)
        .map(|&(_, glyph)| glyph)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_are_looked_up_by_name() {
        assert_eq!(icon_named("eraser"), Some(icons::ERASER));
        assert_eq!(icon_named("arrows-out"), Some(icons::ARROWS_OUT));
        assert_eq!(icon_named("no such icon"), None);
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
            "ctrl+v is the clipboard's, which a menu item takes as its clipboard command"
        );
        assert!(shortcut_named("ctrl+shift+v").is_ok());
    }

    #[test]
    fn keys_are_looked_up_by_name() {
        assert_eq!(key_named("enter"), Some((egui::Key::Enter, "enter")));
        assert_eq!(key_named("Page-Up"), Some((egui::Key::PageUp, "page-up")));
        assert_eq!(key_named("]"), Some((egui::Key::CloseBracket, "]")));
        // egui's names aren't these.
        assert_eq!(key_named("PageUp"), None);
        // The app's.
        for kept in ["escape", "tab", "d", "f1"] {
            assert_eq!(key_named(kept), None, "{kept}");
        }
    }
}
