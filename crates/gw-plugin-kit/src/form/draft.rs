//! A value the user is still at, dragging or typing: shown as they have it,
//! and not yet what the panel's code has.

use std::collections::HashSet;

use gw_plugin_api::egui;

use super::{Event, Form, Value, Widget};

/// What a [`Form::draft`]'s widgets made of a value.
#[derive(Clone, Copy, Debug, PartialEq)]
#[must_use]
pub enum Draft<T> {
    /// Nothing: it's as it was.
    Same,
    /// This, but the user is still at it: to be shown, not made an edit yet.
    /// Told once in each frame that's drawn.
    Held(T),
    /// This, and the user is done with it.
    Made(T),
}

impl Form {
    /// Writes `widgets` for a copy of `value`, which they change, and says what
    /// they made of it: for a value that shows while it's dragged, but
    /// changes only as it's let go, such as one of the document's (a preview,
    /// then one undo step). It needn't be kept meanwhile: until the user is done
    /// with a widget, it has what they made it whenever it's written, whatever it
    /// was given.
    ///
    /// ```ignore
    /// let hue = form.draft(&layer.adjust.hue_deg, |form, hue| {
    ///     form.slider("Hue", (hue, 0.0), -180.0..=180.0).unit("°");
    /// });
    /// match hue {
    ///     Draft::Same => {}
    ///     Draft::Held(hue) => ctx.preview(hue_edit(hue)),
    ///     Draft::Made(hue) => ctx.edit("Change Hue", hue_edit(hue)),
    /// }
    /// ```
    pub fn draft<T: Clone + PartialEq>(
        &mut self,
        value: &T,
        widgets: impl FnOnce(&mut Self, &mut T),
    ) -> Draft<T> {
        let outer = std::mem::take(&mut self.at_it);
        let mut draft = value.clone();
        widgets(self, &mut draft);
        let at_it = std::mem::replace(&mut self.at_it, outer);
        self.at_it |= at_it;
        if self.unanswered || draft == *value {
            Draft::Same
        } else if at_it {
            Draft::Held(draft)
        } else {
            Draft::Made(draft)
        }
    }
}

/// Whether what `event` says stands until the user is done: a value they have
/// their hands on. What a pointer does on a picture is over at once.
fn stands(event: &Event) -> bool {
    !event.done && !matches!(event.value, Value::Pointed(_))
}

/// The events of `held` that stand after a frame in which `widgets` were drawn
/// and `new` happened: those of a widget that's still there and that the user
/// could still be at.
pub(super) fn still_held(
    ctx: &egui::Context,
    held: Vec<Event>,
    widgets: &[Widget],
    new: &[Event],
) -> Vec<Event> {
    // A drag that was called off may have no last event.
    let at_it = ctx.dragged_id().is_some()
        || ctx.text_edit_focused()
        || ctx.input(|i| i.pointer.any_down());
    if held.is_empty() || !at_it {
        return Vec::new();
    }
    let told: HashSet<&str> = new.iter().map(|event| event.id.as_str()).collect();
    let there: HashSet<&str> = widgets.iter().map(|w| w.id.as_str()).collect();
    let stays = |event: &Event| {
        let id = event.id.as_str();
        there.contains(id) && !told.contains(id)
    };
    held.into_iter().filter(stays).collect()
}

/// What of `events` is to be held on to.
pub(super) fn to_hold(events: &[Event]) -> Vec<Event> {
    events
        .iter()
        .filter(|event| stands(event))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use gw_plugin_api::egui::{Event as Input, Modifiers, PointerButton, pos2};

    use super::*;
    use crate::form::show;

    /// A drag of a slider's track that ends as `shown` says: with the pointer let
    /// go, or with the slider greyed out or gone. What each frame made of it.
    #[expect(
        clippy::excessive_nesting,
        reason = "a drag in one place, down to what each frame of it draws"
    )]
    fn dragged(ends: impl Fn(&mut Form, &mut f32)) -> Vec<Draft<f32>> {
        let ctx = egui::Context::default();
        let mut told = Vec::new();
        let mut frame = |events: Vec<Input>, ended: bool| {
            let input = egui::RawInput {
                events,
                screen_rect: Some(egui::Rect::from_min_size(
                    pos2(0.0, 0.0),
                    [400.0, 200.0].into(),
                )),
                ..Default::default()
            };
            let mut draft = Draft::Same;
            let mut output = ctx.run_ui(input, |ui| {
                draft = Draft::Same;
                show(ui, |form| {
                    let now = form.draft(&1.0, |form, value| {
                        if ended {
                            ends(form, value);
                        } else {
                            form.slider("Share", value, 0.0..=10.0);
                        }
                    });
                    if now != Draft::Same {
                        assert_eq!(draft, Draft::Same, "told twice in a frame");
                        draft = now;
                    }
                });
            });
            output.textures_delta.clear();
            told.push(draft);
        };
        let press = |pos, pressed| Input::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let at = |x| pos2(x, 18.0);
        frame(Vec::new(), false);
        frame(vec![Input::PointerMoved(at(130.0))], false);
        frame(vec![press(at(130.0), true)], false);
        frame(vec![Input::PointerMoved(at(150.0))], false);
        frame(Vec::new(), false);
        frame(Vec::new(), true);
        frame(vec![press(at(150.0), false)], true);
        frame(Vec::new(), false);
        told
    }

    #[test]
    fn what_is_held_is_told_once_a_frame_until_its_let_go() {
        let told = dragged(|form, value| {
            form.slider("Share", value, 0.0..=10.0);
        });
        let Draft::Held(value) = told[4] else {
            panic!("not held: {told:?}");
        };
        assert_eq!(told[3..6], [Draft::Held(value); 3]);
        assert_eq!(told[6..], [Draft::Made(value), Draft::Same]);
    }

    #[test]
    fn greyed_out_the_user_is_done_with_it() {
        let told = dragged(|form, value| {
            form.slider("Share", value, 0.0..=10.0).enabled(false);
        });
        let Draft::Held(value) = told[4] else {
            panic!("not held: {told:?}");
        };
        assert_eq!(told[5..], [Draft::Made(value), Draft::Same, Draft::Same]);
    }

    #[test]
    fn gone_it_is_let_be() {
        let told = dragged(|_, _| {});
        assert!(matches!(told[4], Draft::Held(_)), "{told:?}");
        assert_eq!(told[5..], [Draft::Same; 3]);
    }
}
