//! Which of a view's events its plugin is told, and when.

use super::Event;

/// What the plugin behind a view was told last, and what it's yet to be told.
#[derive(Default)]
pub(crate) struct Hearing {
    last: Option<Event>,
    /// A move (an event that isn't `done`) that waits for the call before it.
    held: Option<Event>,
}

impl Hearing {
    /// What to tell the plugin now, in order, once the user did `events`. While
    /// it's `busy` with the last one, a move waits, and a newer one of the same
    /// widget takes its place: a plugin slower than the frames would otherwise be
    /// told of a whole drag one call after the other, long after the pointer
    /// stopped. What the user is done with is told at once, after what came
    /// before it.
    ///
    /// A move that says what the last did is left out. A histogram sends its range
    /// in every frame it's held, moved or not: as each event has the plugin asked
    /// for its view again, which draws another frame, that would go on for as long
    /// as it's held.
    pub(crate) fn next(&mut self, events: Vec<Event>, busy: bool) -> Vec<Event> {
        let mut now = Vec::new();
        for event in events {
            if !event.done && self.last.as_ref() == Some(&event) {
                continue;
            }
            self.last = Some(event.clone());
            now.extend(self.held.take().filter(|held| !replaces(&event, held)));
            match event.done {
                true => now.push(event),
                false => self.held = Some(event),
            }
        }
        if !busy {
            now.extend(self.held.take());
        }
        now
    }

    /// The move held back, to be told before something else is asked of the
    /// plugin.
    pub(crate) fn held(&mut self) -> Option<Event> {
        self.held.take()
    }
}

/// Whether `newer` says all that `held` does: the same widget's value, later.
fn replaces(newer: &Event, held: &Event) -> bool {
    let kind = |event: &Event| std::mem::discriminant(&event.value);
    newer.id == held.id && kind(newer) == kind(held)
}

#[cfg(test)]
mod tests {
    use gw_plugin_api::egui;

    use super::super::Value;
    use super::*;

    fn moved(id: &str, to: f64) -> Event {
        Event {
            id: id.into(),
            value: Value::Number(to),
            done: false,
            held: egui::Modifiers::NONE,
        }
    }

    fn done(event: Event) -> Event {
        Event {
            done: true,
            ..event
        }
    }

    #[test]
    fn a_busy_plugin_is_told_the_last_move_only() {
        let mut hearing = Hearing::default();
        let mut next = |events: &[Event], busy| hearing.next(events.to_vec(), busy);
        assert_eq!(next(&[moved("a", 1.0)], false), [moved("a", 1.0)]);
        for to in [2.0, 3.0, 4.0] {
            assert_eq!(next(&[moved("a", to)], true), []);
        }
        assert_eq!(next(&[], true), []);
        assert_eq!(next(&[], false), [moved("a", 4.0)]);
        assert_eq!(next(&[], false), [], "told once");
        // Held still.
        assert_eq!(next(&[moved("a", 4.0)], false), []);
    }

    #[test]
    fn what_the_user_is_done_with_is_told_at_once_and_in_order() {
        let mut hearing = Hearing::default();
        let mut next = |events: &[Event], busy| hearing.next(events.to_vec(), busy);
        // Let go: it says what the move held back did, and more.
        assert_eq!(next(&[moved("a", 1.0)], true), []);
        assert_eq!(
            next(&[done(moved("a", 2.0))], true),
            [done(moved("a", 2.0))]
        );
        assert_eq!(next(&[], false), []);
        // Another widget's doesn't: the move is told first.
        let clicked = Event {
            value: Value::Clicked,
            ..done(moved("b", 0.0))
        };
        assert_eq!(next(&[moved("a", 3.0)], true), []);
        let both = [moved("a", 3.0), clicked.clone()];
        assert_eq!(next(&[clicked], true), both);
    }
}
