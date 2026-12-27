//! The text the user is typing, which a new view doesn't take from them.

use gw_plugin_api::egui;

use super::{Event, Value, Widget, WidgetKind, WidgetMenu};

/// The field being typed in, by its id, and what's in it, until it's left. The
/// plugin's view has the text as the plugin knows it: without what's typed, if it
/// keeps only what the user is done with, or behind it, if it was made while the
/// user typed on.
#[derive(Default)]
pub(crate) struct Typing(Option<(String, String)>);

impl Typing {
    /// Notes what the user typed, or that they left the field, in `events`.
    pub(crate) fn hear(&mut self, events: &[Event]) {
        for event in events {
            match &event.value {
                Value::Text(text) if !event.done => {
                    self.0 = Some((event.id.clone(), text.clone()));
                }
                _ => {
                    self.0.take_if(|(id, _)| *id == event.id);
                }
            }
        }
    }

    /// Puts what's typed in its field among `widgets`, a new view's.
    pub(crate) fn keep(&mut self, ctx: &egui::Context, widgets: &mut [Widget]) {
        // A field that's gone, with its panel closed say, isn't told as left.
        if !ctx.text_edit_focused() {
            self.0 = None;
        }
        if let Some((id, typed)) = &self.0
            && let Some(text) = text_of(widgets, id)
        {
            text.clone_from(typed);
        }
    }
}

/// The text of the field `id` among `widgets` and in their menus.
fn text_of<'w>(widgets: &'w mut [Widget], id: &str) -> Option<&'w mut String> {
    widgets.iter_mut().find_map(|widget| {
        if widget.id == id {
            return match &mut widget.kind {
                WidgetKind::TextInput(input) => Some(&mut input.text),
                WidgetKind::TextArea(area) => Some(&mut area.text),
                _ => None,
            };
        }
        match &mut widget.menu {
            WidgetMenu::Widgets(menu) => text_of(menu, id),
            _ => None,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::super::TextInput;
    use super::*;

    fn typed(text: &str, done: bool) -> Event {
        Event {
            id: "name".into(),
            value: Value::Text(text.into()),
            done,
            held: egui::Modifiers::NONE,
        }
    }

    /// What the field shows once a view that has it as `said` comes.
    fn shown(typing: &mut Typing, ctx: &egui::Context, said: &str) -> String {
        let input = TextInput {
            text: said.into(),
            ..TextInput::default()
        };
        let mut widgets = [Widget {
            id: "name".into(),
            label: String::new(),
            hint: None,
            enabled: true,
            reset: None,
            menu: WidgetMenu::None,
            kind: WidgetKind::TextInput(input),
        }];
        typing.keep(ctx, &mut widgets);
        text_of(&mut widgets, "name").unwrap().clone()
    }

    /// A context with a text field that has the keyboard, or hasn't.
    fn context(focused: bool) -> egui::Context {
        let ctx = egui::Context::default();
        for _ in 0..2 {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                let field = ui.text_edit_singleline(&mut String::new());
                if focused {
                    field.request_focus();
                }
            });
            output.textures_delta.clear();
        }
        assert_eq!(ctx.text_edit_focused(), focused);
        ctx
    }

    #[test]
    fn a_view_leaves_whats_typed_until_the_field_is_left() {
        let ctx = context(true);
        let mut typing = Typing::default();
        assert_eq!(shown(&mut typing, &ctx, "saved"), "saved");
        typing.hear(&[typed("a", false)]);
        typing.hear(&[typed("ab", false)]);
        // Made before the plugin heard of the second key.
        assert_eq!(shown(&mut typing, &ctx, "a"), "ab");
        assert_eq!(shown(&mut typing, &ctx, "saved"), "ab");
        typing.hear(&[typed("ab", true)]);
        assert_eq!(shown(&mut typing, &ctx, "AB"), "AB");
    }

    #[test]
    fn a_field_thats_gone_is_typed_in_no_more() {
        let mut typing = Typing::default();
        typing.hear(&[typed("a", false)]);
        assert_eq!(shown(&mut typing, &context(false), "saved"), "saved");
        assert_eq!(shown(&mut typing, &context(true), "saved"), "saved");
    }
}
