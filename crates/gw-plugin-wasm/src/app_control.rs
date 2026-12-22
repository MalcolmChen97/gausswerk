//! What a plugin asks of the app that isn't an edit of the document (the
//! `app-control` interface: a notice, another tool, the active layer, a
//! camera move), and `editing`'s `commit-transform`, which the app's
//! editor context makes rather than an edit of the plugin's. Kept in the
//! store while a call runs, and done once it returns, after its edits and
//! actions ([`apply`]).

use gw_plugin_api::glam::Mat4;
use gw_plugin_api::{ActiveObject, CameraMove, EditorContext, Message, Notice, StandardView};

use crate::bindings::gausswerk::plugin::app_control::Host;
use crate::bindings::gausswerk::plugin::types::ObjectRef;
use crate::engine::{Resource, Store};
use crate::host::{State, with_document};
use crate::{Action, Shader, engine};

/// The most one call may ask for.
const MAX_REQUESTS: usize = 64;
/// The longest notice, in characters.
pub(crate) const MAX_NOTICE: usize = 1000;
/// The longest details of a notice, in characters.
pub(crate) const MAX_DETAILS: usize = 10_000;

const NOT_NOW: &str = concat!(
    "notices, tools, layers, camera moves and transforms can only be asked for during ",
    crate::asking_calls!(),
    ", ",
    crate::tool_calls!(),
    " and `hits` (not in a job)"
);

/// The kinds of notice by name (see `app-control.notify`).
pub(crate) const NOTICES: [(&str, Notice); 4] = [
    ("done", Notice::Done),
    ("info", Notice::Info),
    ("warning", Notice::Warning),
    ("error", Notice::Error),
];

/// Something asked of the app, checked.
#[derive(Debug, PartialEq)]
pub(crate) enum Request {
    Notify(Notice, Message),
    SetTool(Option<String>),
    SetActiveLayer(usize),
    SetActiveObject(ActiveObject),
    MoveCamera(CameraMove),
    CommitTransform(Mat4, String),
}

/// A store's part in requests.
#[derive(Default)]
pub(crate) struct AppState {
    /// A call that may ask is running.
    open: bool,
    asked: Vec<Request>,
}

impl AppState {
    /// Keeps `request`, if a call that may ask is running.
    pub(crate) fn push(&mut self, request: Request) -> Result<(), String> {
        if !self.open {
            return Err(NOT_NOW.into());
        }
        if self.asked.len() >= MAX_REQUESTS {
            return Err(format!("more than {MAX_REQUESTS} requests in one call"));
        }
        self.asked.push(request);
        Ok(())
    }
}

impl Host for State {
    fn notify(&mut self, kind: String, message: String) -> engine::Result<Result<(), String>> {
        let Some(&(_, notice)) = NOTICES.iter().find(|(name, _)| *name == kind) else {
            return Ok(Err(format!("no kind of notice {kind:?}")));
        };
        if message.chars().count() > MAX_NOTICE {
            return Ok(Err(format!("a notice over {MAX_NOTICE} characters")));
        }
        Ok(self.app.push(Request::Notify(notice, message.into())))
    }

    fn notify_with_details(
        &mut self,
        kind: String,
        message: String,
        details: String,
    ) -> engine::Result<Result<(), String>> {
        if details.chars().count() > MAX_DETAILS {
            return Ok(Err(format!(
                "a notice's details over {MAX_DETAILS} characters"
            )));
        }
        let asked = self.notify(kind, message)?;
        if asked.is_ok()
            && let Some(Request::Notify(_, message)) = self.app.asked.last_mut()
        {
            message.details = Some(details);
        }
        Ok(asked)
    }

    fn status(&mut self, message: String) -> engine::Result<Result<(), String>> {
        if message.chars().count() > MAX_NOTICE {
            return Ok(Err(format!("a message over {MAX_NOTICE} characters")));
        }
        let bytes = message.len();
        Ok(self.edit.push_action(Action::Status(message), bytes))
    }

    fn show_splat_colors(
        &mut self,
        shader: Resource<Shader>,
    ) -> engine::Result<Result<(), String>> {
        let shader = self.table.get(&shader)?.clone();
        let bytes = shader.source.len();
        Ok(self
            .edit
            .push_action(Action::SetSplatColors(Some(shader)), bytes))
    }

    fn clear_splat_colors(&mut self) -> engine::Result<Result<(), String>> {
        Ok(self.edit.push_action(Action::SetSplatColors(None), 0))
    }

    fn set_tool(&mut self, id: Option<String>) -> engine::Result<Result<(), String>> {
        // One of its own tools' ids has no slash (`check_item_id`).
        let id = id.map(|id| if id.contains('/') { id } else { self.own(&id) });
        Ok(self.app.push(Request::SetTool(id)))
    }

    fn set_active_layer(&mut self, layer: u32) -> engine::Result<Result<(), String>> {
        let layer = live_layer(layer)?;
        Ok(layer.and_then(|layer| self.app.push(Request::SetActiveLayer(layer))))
    }

    fn set_active_object(&mut self, object: ObjectRef) -> engine::Result<Result<(), String>> {
        let object = crate::object::from_wit(&object);
        Ok(object.and_then(|object| self.app.push(Request::SetActiveObject(object))))
    }

    fn move_camera(&mut self, camera_move: String) -> engine::Result<Result<(), String>> {
        let request = camera_move_named(&camera_move)
            .ok_or_else(|| format!("no camera move {camera_move:?}"))
            .map(Request::MoveCamera);
        Ok(request.and_then(|request| self.app.push(request)))
    }
}

/// `editing.commit-transform`: kept with the requests, as the app makes it.
pub(crate) fn commit_transform(
    state: &mut State,
    delta: &[f32],
    label: String,
) -> Result<(), String> {
    let finite = delta.iter().all(|v| v.is_finite());
    if delta.len() != 16 || !finite {
        return Err("a transform that isn't 16 finite numbers".into());
    }
    let delta = Mat4::from_cols_slice(delta);
    state.app.push(Request::CommitTransform(delta, label))
}

/// Layer `layer` of the lent document, or why it can't be used.
pub(crate) fn live_layer(layer: u32) -> engine::Result<Result<usize, String>> {
    with_document(|doc| match doc.layer_facts().get(layer as usize) {
        Some(facts) if !facts.removed => Ok(layer as usize),
        Some(_) => Err(format!("layer {layer} was removed")),
        None => Err(format!("no layer {layer}")),
    })
}

/// The camera moves by name (see `move-camera` in the WIT file).
pub(crate) const CAMERA_MOVES: [(&str, CameraMove); 9] = [
    ("frame-scene", CameraMove::FrameScene),
    ("frame-selection", CameraMove::FrameSelection),
    ("toggle-projection", CameraMove::ToggleProjection),
    ("look-front", CameraMove::Look(StandardView::Front)),
    ("look-back", CameraMove::Look(StandardView::Back)),
    ("look-left", CameraMove::Look(StandardView::Left)),
    ("look-right", CameraMove::Look(StandardView::Right)),
    ("look-top", CameraMove::Look(StandardView::Top)),
    ("look-bottom", CameraMove::Look(StandardView::Bottom)),
];

/// The camera move `name` names.
fn camera_move_named(name: &str) -> Option<CameraMove> {
    CAMERA_MOVES
        .iter()
        .find(|(n, _)| *n == name)
        .map(|&(_, camera_move)| camera_move)
}

/// Calls `f` with requests allowed. They're kept in the store for
/// [`take`], unless the call fails.
pub(crate) fn allowing<R>(
    store: &mut Store<State>,
    f: impl FnOnce(&mut Store<State>) -> engine::Result<Result<R, String>>,
) -> engine::Result<Result<R, String>> {
    let state = &mut store.data_mut().app;
    state.open = true;
    state.asked.clear();
    let result = f(store);
    let state = &mut store.data_mut().app;
    state.open = false;
    if !matches!(result, Ok(Ok(_))) {
        state.asked.clear();
    }
    result
}

/// What the last call asked for.
pub(crate) fn take(store: &mut Store<State>) -> Vec<Request> {
    std::mem::take(&mut store.data_mut().app.asked)
}

/// Does what `request` asks, as a compiled-in plugin would.
pub(crate) fn apply(request: Request, ctx: &mut EditorContext<'_>) {
    match request {
        Request::Notify(notice, message) => ctx.notify(notice, message),
        Request::SetTool(id) => ctx.set_tool(id.as_deref()),
        Request::SetActiveLayer(layer) => ctx.set_active_layer(layer),
        Request::SetActiveObject(object) => ctx.set_active_object(object),
        Request::MoveCamera(camera_move) => ctx.move_camera(camera_move),
        Request::CommitTransform(delta, label) => ctx.commit_transform(delta, label),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instance::new_state;

    #[test]
    fn a_tool_is_the_plugins_own_unless_its_id_names_another_plugin() {
        let mut state = new_state("trees.wasm", "you.trees", Default::default(), false);
        state.app.open = true;
        for id in [Some("find"), Some("gausswerk.paint/paint"), None] {
            state.set_tool(id.map(str::to_owned)).unwrap().unwrap();
        }
        let tool = |id: &str| Request::SetTool(Some(id.into()));
        assert_eq!(
            state.app.asked,
            [
                tool("you.trees/find"),
                tool("gausswerk.paint/paint"),
                Request::SetTool(None)
            ]
        );
    }
}
