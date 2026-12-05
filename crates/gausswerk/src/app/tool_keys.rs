//! The active tool's keys (`Tool::keys`): taking those it claims ahead of
//! the app's shortcuts, and naming them in the status bar, the tool strip's
//! tooltip and the Controls window, so that no tool's hint has to.

use eframe::egui::{self, Event, Key, KeyboardShortcut, Modifiers};
use gw_plugin_api::{Tool, ToolKey};

/// Runs the tool's `claim_keys`, then gives the key events it took that its
/// `keys` don't list as claimed back to the app's shortcuts: a key the
/// Controls window doesn't show as the tool's stays the app's.
pub(super) fn claim(ctx: &egui::Context, tool: &mut dyn Tool) {
    let before = ctx.input(|i| i.events.clone());
    tool.claim_keys(ctx);
    let keys = tool.keys();
    let given_back = ctx.input_mut(|i| {
        let after = std::mem::take(&mut i.events);
        let (events, given_back) = give_back(before, after, &keys);
        i.events = events;
        given_back
    });
    for key in given_back {
        log::warn!(
            "{} took {key:?} without listing it as claimed in its keys(): it's the app's",
            tool.name()
        );
    }
}

/// `after` (the events left once the tool took its keys out of `before`)
/// with the key events it took but doesn't claim put back where they were,
/// and those keys.
fn give_back(before: Vec<Event>, after: Vec<Event>, keys: &[ToolKey]) -> (Vec<Event>, Vec<Key>) {
    let claims = |key: Key, modifiers: Modifiers| {
        keys.iter().any(|k| k.claimed && k.matches(key, modifiers))
    };
    let mut events = Vec::with_capacity(before.len());
    let mut given_back = Vec::new();
    let mut after = after.into_iter().peekable();
    for event in before {
        if let Some(kept) = after.next_if_eq(&event) {
            events.push(kept);
        } else if let Event::Key { key, modifiers, .. } = event
            && !claims(key, modifiers)
        {
            given_back.push(key);
            events.push(event);
        }
    }
    // Any the tool added.
    events.extend(after);
    (events, given_back)
}

/// How a key's keys are named: `[ / ]`, `Ctrl+Z`, `Esc`.
pub(super) fn label(ctx: &egui::Context, key: &ToolKey) -> String {
    key.shortcuts
        .iter()
        .map(|s| {
            // egui spells keys out by name (`OpenBracket`) where it doesn't
            // use the modifiers' symbols: the modifiers as egui writes them,
            // then the key's symbol.
            let key = s.logical_key;
            let full = ctx.format_shortcut(s);
            let modifiers = full
                .strip_suffix(key.name())
                .or_else(|| full.strip_suffix(key.symbol_or_name()))
                .unwrap_or_default();
            let name = match key {
                // As the app's own help names it.
                Key::Escape => "Esc",
                _ => key.symbol_or_name(),
            };
            format!("{modifiers}{name}")
        })
        .collect::<Vec<_>>()
        .join(" / ")
}

/// How to use the tool, as the parts of one line: its hint, then its keys
/// (`[ / ]: radius`). Keys that don't say what they do are left out.
pub(super) fn usage(ctx: &egui::Context, tool: &dyn Tool) -> Vec<String> {
    let keys = tool
        .keys()
        .into_iter()
        .filter(|k| !k.action.is_empty())
        .map(|k| format!("{}: {}", label(ctx, &k), k.action));
    tool.hint().into_iter().chain(keys).collect()
}

/// The tool's keys for the Controls window: (keys, what they do). A claimed
/// key also names the commands of `app` (the app's keys, and what they do)
/// it takes the place of while the tool is active.
pub(super) fn rows(
    ctx: &egui::Context,
    keys: &[ToolKey],
    app: &[(KeyboardShortcut, String)],
) -> Vec<(String, String)> {
    keys.iter()
        .map(|k| {
            let action = if k.action.is_empty() {
                "The plugin's (it doesn't say what for)".to_owned()
            } else {
                capitalized(&k.action)
            };
            let mut taken: Vec<&str> = Vec::new();
            for (shortcut, name) in app {
                if k.claimed
                    && k.matches(shortcut.logical_key, shortcut.modifiers)
                    && !taken.contains(&name.as_str())
                {
                    taken.push(name);
                }
            }
            let action = match taken.as_slice() {
                [] => action,
                names => format!("{action}, instead of {}", names.join(", ")),
            };
            (label(ctx, k), action)
        })
        .collect()
}

/// The Controls window's rows start with a capital letter.
fn capitalized(s: &str) -> String {
    let mut chars = s.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// The app's own keys that a tool may claim, and what they do, besides the
/// menu items' and the tools' (`GausswerkApp::handle_shortcuts` and the
/// axes editor).
pub(super) fn app_keys() -> Vec<(KeyboardShortcut, String)> {
    let s = KeyboardShortcut::new;
    let mut keys = vec![
        (s(Modifiers::COMMAND, Key::Z), "Undo"),
        (s(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z), "Redo"),
        (s(Modifiers::COMMAND, Key::Y), "Redo"),
        (super::SAVE_PROJECT, "Save Project"),
        (super::SAVE_PROJECT_AS, "Save Project As"),
        (super::OPEN, "Open"),
        (super::HIDE_PANELS, "Hide Panels"),
        (super::dialogs::REPEAT, "Repeat the last command"),
        (s(Modifiers::NONE, Key::F1), "Controls"),
        (s(Modifiers::NONE, Key::Escape), "Cancel"),
        (s(Modifiers::NONE, Key::D), "Edit the local axes (held)"),
        (s(Modifiers::COMMAND, Key::PageDown), "Next workspace"),
        (s(Modifiers::COMMAND, Key::PageUp), "Previous workspace"),
    ];
    if let Some(close) = super::close_shortcut() {
        keys.push((close, "Close"));
    }
    keys.into_iter().map(|(s, n)| (s, n.to_owned())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Graphics drivers' overlays (Radeon Software, the GeForce overlay)
    /// register these keys system-wide: the app never gets them.
    #[test]
    fn app_keys_leave_the_overlays_keys_alone() {
        let alt = |key| KeyboardShortcut::new(Modifiers::ALT, key);
        let taken = [
            alt(Key::R),
            alt(Key::Z),
            alt(Key::F1),
            alt(Key::F9),
            alt(Key::F10),
            KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::SHIFT, Key::O),
        ];
        for (shortcut, name) in app_keys() {
            assert!(
                !taken.contains(&shortcut),
                "{name} is on a key the drivers' overlays take"
            );
        }
    }

    fn press(key: Key, modifiers: Modifiers) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    /// A key the tool took is put back unless its keys claim it; what it
    /// took and claims, and the other events, stay as they are.
    #[test]
    fn keys_taken_without_a_claim_are_given_back() {
        let backspace = press(Key::Backspace, Modifiers::NONE);
        let delete = press(Key::Delete, Modifiers::NONE);
        let text = Event::Text("x".into());
        let before = vec![backspace.clone(), text.clone(), delete.clone()];
        let after = vec![text.clone()];
        let keys = [ToolKey::new(Key::Backspace, "remove").claimed()];
        let (events, given_back) = give_back(before, after, &keys);
        assert_eq!(events, vec![text, delete]);
        assert_eq!(given_back, vec![Key::Delete]);
    }

    /// Claims match as egui's `consume_key` does: extra Shift is the
    /// tool's too, Ctrl isn't.
    #[test]
    fn claims_ignore_shift_but_not_ctrl() {
        let shifted = press(Key::H, Modifiers::SHIFT);
        let ctrl = press(Key::H, Modifiers::COMMAND);
        let keys = [ToolKey::new(Key::H, "hop").claimed()];
        let (events, given_back) = give_back(vec![shifted, ctrl.clone()], Vec::new(), &keys);
        assert_eq!(events, vec![ctrl]);
        assert_eq!(given_back, vec![Key::H]);
    }

    /// A key read in `update` (not claimed) doesn't let `claim_keys` take it.
    #[test]
    fn listing_a_key_is_not_claiming_it() {
        let enter = press(Key::Enter, Modifiers::NONE);
        let keys = [ToolKey::new(Key::Enter, "apply")];
        let (events, _) = give_back(vec![enter.clone()], Vec::new(), &keys);
        assert_eq!(events, vec![enter]);
    }

    /// The Controls window says which of the app's commands a claimed key
    /// stands in for, and only for claimed keys.
    #[test]
    fn rows_name_the_commands_a_claimed_key_takes() {
        let ctx = egui::Context::default();
        let app = vec![
            (
                KeyboardShortcut::new(Modifiers::NONE, Key::Backspace),
                "Delete Selected".to_owned(),
            ),
            (
                KeyboardShortcut::new(Modifiers::NONE, Key::Enter),
                "Something".to_owned(),
            ),
        ];
        let keys = [
            ToolKey::new(Key::Backspace, "remove the pair").claimed(),
            ToolKey::new(Key::Enter, "apply"),
            ToolKey::new(Key::OpenBracket, "radius").or(Key::CloseBracket),
        ];
        let rows = rows(&ctx, &keys, &app);
        assert_eq!(
            rows,
            vec![
                (
                    "Backspace".to_owned(),
                    "Remove the pair, instead of Delete Selected".to_owned()
                ),
                ("Enter".to_owned(), "Apply".to_owned()),
                ("[ / ]".to_owned(), "Radius".to_owned()),
            ]
        );
    }
}
