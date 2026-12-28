//! A plugin's requests of the app (the `requests` interface of
//! `wit/gausswerk.wit`) and their answers (`answering`).
//!
//! GPU work asked for during a call is kept in the store with the id the
//! plugin is given, and goes with the call's reply to the plugin's frame
//! hook ([`crate::Instance::hook_asks`]), which asks the app for it and
//! hears the answer ([`gw_plugin_api::FrameHook::answered`]): a menu item
//! gets no answers, a tool none once it's left, and a panel none while it
//! isn't shown, but the hook's frame comes every frame. It calls the
//! plugin's `answered` with the answer lent to the store for the call
//! ([`answering`]).
//!
//! A job's end (`job.ask-ended`) goes with the job the call started, and
//! the frame hook asks for it once the job has: every job is the
//! plugin's, whoever started it, so its answer comes to the hook too.
//!
//! Views (`ask-views`) are asked for as GPU work is, but the app draws them
//! as a job, so the hook starts one and hears its end (see `views.rs`).
//!
//! The file dialogs (`ask-files`, `ask-folder`, `ask-save`) are asked for as
//! GPU work is, but only in the calls the user makes ([`by_the_user`]), once
//! in each: a plugin that could ask in `answered` could show another whenever
//! one is cancelled, and a browser shows one only shortly after a click.
use gw_plugin_api::glam::Vec3;
use gw_plugin_api::gw_core::{ShaderFilter, ShaderValues};
use gw_plugin_api::{FileTarget, JobOutcome, PickedFiles, Request, Values};

use crate::app_control::live_layer;
use crate::bindings::gausswerk::plugin::requests::{Host, HostJobEnd};
use crate::engine::{HostResult, Resource, Store};
use crate::files::Saving;
use crate::host::{State, span};
use crate::views::{DrawnViews, ViewAsk, ViewDraft};
use crate::{Shader, engine};

/// The most requests one call may make.
const MAX_ASKS: usize = 16;

const NOT_THE_USERS: &str = "a file dialog can only be shown from `run-menu-item`, `update`, a \
                             command's `run-action` and a tool's `command` or `set-option`, \
                             once per call";

const NOT_NOW: &str = concat!(
    "GPU work can only be asked for during ",
    crate::asking_calls!(),
    " and ",
    crate::tool_calls!()
);

/// The most characters of a dialog's title, description or file name.
const MAX_TEXT: usize = 200;

/// The most extensions an open dialog lists.
const MAX_EXTENSIONS: usize = 64;

/// What a call asked the app for.
pub(crate) enum Ask {
    App(Request),
    Views(ViewAsk),
}

/// The host's side of a `job-end` handle.
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct EndedJob(JobOutcome);

/// `outcome`'s name (see `job-end.kind` in the WIT file).
fn job_end_kind(outcome: &JobOutcome) -> &'static str {
    match outcome {
        JobOutcome::Done(_) => "done",
        JobOutcome::Failed(_) => "failed",
        JobOutcome::Cancelled => "cancelled",
        // `JobOutcome` is `#[non_exhaustive]`: the app's
        // `conventions/enums.rs` finds a kind missing here.
        _ => "failed",
    }
}

/// The names [`job_end_kind`] gives, for `wit/names.txt`'s `[job-end]` set.
#[cfg(test)]
pub(crate) fn job_end_kinds() -> Vec<String> {
    let ends = [
        JobOutcome::Done(String::new()),
        JobOutcome::Failed(gw_plugin_api::Message::default()),
        JobOutcome::Cancelled,
    ];
    ends.iter().map(|e| job_end_kind(e).to_owned()).collect()
}

/// An answer, as the plugin reads it.
#[derive(Debug)]
pub(crate) enum Answered {
    /// The splats kept, in order.
    Hits(Vec<u32>),
    Values(Values),
    /// The color seen; `None` if nothing is.
    Color(Option<Vec3>),
    /// How a job ended, and what it handed back.
    Job(JobOutcome, Vec<u8>),
    /// How the job that drew the views ended, and the views if it's done.
    Views(JobOutcome, Option<DrawnViews>),
    /// What the user picked to read; `None` if they cancelled.
    Picked(Option<PickedFiles>),
    /// The file to save, until the plugin takes it; `None` if the user
    /// cancelled.
    Save(Option<FileTarget>),
    /// [`Self::Save`]'s, taken.
    Taken,
}

impl Answered {
    /// The answer the app gave, if it's one the plugin can read.
    pub(crate) fn of(answer: gw_plugin_api::Answer) -> Option<Self> {
        if let Some(values) = answer.clone().into_values() {
            return Some(Self::Values(values));
        }
        if let Some(color) = answer.color() {
            return Some(Self::Color(color));
        }
        if let Some(picked) = answer.clone().into_picked() {
            return Some(Self::Picked(picked));
        }
        if let Some(target) = answer.clone().into_file() {
            return Some(Self::Save(target));
        }
        answer.into_hits().map(|mask| Self::Hits(indices(&mask)))
    }
}

/// The splats whose bits are set in `mask` (bit `i % 32` of word `i / 32`).
fn indices(mask: &[u32]) -> Vec<u32> {
    let mut indices = Vec::new();
    for (w, &word) in mask.iter().enumerate() {
        let mut bits = word;
        while bits != 0 {
            indices.push(w as u32 * 32 + bits.trailing_zeros());
            bits &= bits - 1;
        }
    }
    indices
}

/// A store's part in requests.
#[derive(Default)]
pub(crate) struct RequestState {
    /// The plugin exports `answering`, so what it asks can be answered.
    pub answering: bool,
    /// A call that may ask for GPU work is running.
    open: bool,
    /// A call the user made is running, and hasn't asked for a dialog.
    may_show: bool,
    /// The id the next request gets.
    next: u64,
    asked: Vec<(u64, Ask)>,
    /// The answer lent to `answered`, and its request's id.
    answer: Option<(u64, Answered)>,
}

impl RequestState {
    fn push(&mut self, ask: Ask) -> Result<u64, String> {
        if !self.open {
            return Err(NOT_NOW.into());
        }
        if self.asked.len() >= MAX_ASKS {
            return Err(format!("more than {MAX_ASKS} requests in one call"));
        }
        let id = self.new_id();
        self.asked.push((id, ask));
        Ok(id)
    }

    /// Asks for a file dialog.
    fn show(&mut self, dialog: Request) -> Result<u64, String> {
        if !self.answering {
            return Err("the plugin doesn't export `answering`".into());
        }
        if !self.may_show {
            return Err(NOT_THE_USERS.into());
        }
        let id = self.push(Ask::App(dialog))?;
        self.may_show = false;
        Ok(id)
    }

    /// The id the next request gets.
    pub(crate) fn new_id(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    /// The answer lent for request `id`.
    fn answer(&self, id: u64) -> Result<&Answered, String> {
        match &self.answer {
            Some((answered, answer)) if *answered == id => Ok(answer),
            _ => Err(format!("no answer to request {id} in this call")),
        }
    }
}

impl Host for State {
    fn ask_hits(&mut self, filter: Resource<Shader>) -> HostResult<u64> {
        let (source, params) = crate::shader_parts(self.table.get(&filter)?.clone());
        Ok(self
            .requests
            .push(Ask::App(Request::Hits(ShaderFilter { source, params }))))
    }

    fn ask_values(&mut self, shader: Resource<Shader>) -> HostResult<u64> {
        let (source, params) = crate::shader_parts(self.table.get(&shader)?.clone());
        Ok(self
            .requests
            .push(Ask::App(Request::Values(ShaderValues { source, params }))))
    }

    fn ask_color(&mut self, at: (f32, f32), radius: f32, lit: bool) -> HostResult<u64> {
        let at = [at.0, at.1];
        if !(at.iter().all(|v| v.is_finite()) && radius.is_finite() && radius >= 0.0) {
            return Ok(Err(format!("no circle of radius {radius} around {at:?}")));
        }
        let request = Request::Color { at, radius, lit };
        Ok(self.requests.push(Ask::App(request)))
    }

    fn color(&mut self, id: u64) -> HostResult<Option<(f32, f32, f32)>> {
        Ok(match self.requests.answer(id) {
            Ok(Answered::Color(color)) => Ok(color.map(Into::into)),
            Ok(other) => Err(other.not_for(id, "a color")),
            Err(e) => Err(e),
        })
    }

    fn hits(&mut self, id: u64, start: u32, count: u32) -> HostResult<Vec<u32>> {
        Ok(match self.requests.answer(id) {
            Ok(Answered::Hits(hits)) => Ok(hits[span(start, count, hits.len())].to_vec()),
            Ok(other) => Err(other.not_for(id, "hits")),
            Err(e) => Err(e),
        })
    }

    fn values(&mut self, id: u64, start: u32, count: u32) -> HostResult<Vec<f32>> {
        Ok(match self.requests.answer(id) {
            Ok(Answered::Values(Ok(values))) => {
                Ok(values[span(start, count, values.len())].to_vec())
            }
            Ok(Answered::Values(Err(e))) => Err(e.clone()),
            Ok(other) => Err(other.not_for(id, "values")),
            Err(e) => Err(e),
        })
    }

    fn job_ended(&mut self, id: u64) -> HostResult<Resource<EndedJob>> {
        let ended = match self.requests.answer(id) {
            Ok(Answered::Job(outcome, _)) => EndedJob(outcome.clone()),
            Ok(other) => return Ok(Err(other.not_for(id, "a job's end"))),
            Err(e) => return Ok(Err(e)),
        };
        Ok(Ok(self.table.push(ended)?))
    }

    fn job_result(&mut self, id: u64, start: u32, count: u32) -> HostResult<Vec<u8>> {
        Ok(match self.requests.answer(id) {
            Ok(Answered::Job(_, result)) => Ok(result[span(start, count, result.len())].to_vec()),
            Ok(other) => Err(other.not_for(id, "a job's end")),
            Err(e) => Err(e),
        })
    }

    fn ask_views(
        &mut self,
        name: String,
        output: String,
        request: Resource<ViewDraft>,
    ) -> HostResult<u64> {
        let request = self.table.get(&request)?.clone();
        for &layer in request.layers() {
            if let Err(why) = live_layer(layer as u32)? {
                return Ok(Err(why));
            }
        }
        let room = self.builders.share();
        let ask = shown("name", name).and_then(|name| request.ask(name, &output, room));
        Ok(ask.and_then(|ask| self.requests.push(Ask::Views(ask))))
    }

    fn views(&mut self, id: u64) -> HostResult<Option<Resource<DrawnViews>>> {
        let views = match self.requests.answer(id) {
            Ok(Answered::Views(_, Some(views))) => views.clone(),
            Ok(Answered::Views(JobOutcome::Cancelled, None)) => return Ok(Ok(None)),
            Ok(Answered::Views(outcome, None)) => return Ok(Err(outcome.message().to_owned())),
            Ok(other) => return Ok(Err(other.not_for(id, "views"))),
            Err(e) => return Ok(Err(e)),
        };
        Ok(Ok(Some(self.table.push(views)?)))
    }

    fn ask_files(
        &mut self,
        description: String,
        extensions: Vec<String>,
        several: bool,
    ) -> HostResult<u64> {
        let dialog = open_dialog(description, extensions, several);
        Ok(dialog.and_then(|dialog| self.requests.show(dialog)))
    }

    fn ask_folder(&mut self, title: String) -> HostResult<u64> {
        let dialog = shown("title", title).map(|title| Request::OpenFolder { title });
        Ok(dialog.and_then(|dialog| self.requests.show(dialog)))
    }

    fn ask_save(
        &mut self,
        name: String,
        description: String,
        extension: String,
    ) -> HostResult<u64> {
        let dialog = save_dialog(name, description, extension);
        Ok(dialog.and_then(|dialog| self.requests.show(dialog)))
    }

    fn picked(&mut self, id: u64) -> HostResult<Option<Resource<PickedFiles>>> {
        let picked = match self.requests.answer(id) {
            Ok(Answered::Picked(picked)) => picked.clone(),
            Ok(other) => return Ok(Err(other.not_for(id, "files to read"))),
            Err(e) => return Ok(Err(e)),
        };
        let handle = picked.map(|picked| self.table.push(picked)).transpose()?;
        Ok(Ok(handle))
    }

    fn save_to(&mut self, id: u64) -> HostResult<Option<Resource<Saving>>> {
        let target = match self.requests.answer(id) {
            Ok(Answered::Save(target)) => target.clone(),
            Ok(other) => return Ok(Err(other.not_for(id, "a file to save"))),
            Err(e) => return Ok(Err(e)),
        };
        // Once: two handles would each hold a part of the file.
        self.requests.answer = Some((id, Answered::Taken));
        let saving = target.map(|target| Saving::new(target, &self.builders));
        let handle = saving.map(|saving| self.table.push(saving)).transpose()?;
        Ok(Ok(handle))
    }
}

impl HostJobEnd for State {
    fn kind(&mut self, end: Resource<EndedJob>) -> engine::Result<String> {
        Ok(job_end_kind(&self.table.get(&end)?.0).to_owned())
    }

    fn message(&mut self, end: Resource<EndedJob>) -> engine::Result<String> {
        Ok(self.table.get(&end)?.0.message().to_owned())
    }

    fn details(&mut self, end: Resource<EndedJob>) -> engine::Result<Option<String>> {
        Ok(match &self.table.get(&end)?.0 {
            JobOutcome::Failed(message) => message.details.clone(),
            _ => None,
        })
    }

    fn drop(&mut self, end: Resource<EndedJob>) -> engine::Result<()> {
        self.table.delete(end)?;
        Ok(())
    }
}

/// `text` as a dialog may show it.
fn shown(what: &str, text: String) -> Result<String, String> {
    if text.chars().count() > MAX_TEXT {
        Err(format!("a {what} over {MAX_TEXT} characters"))
    } else if text.chars().any(char::is_control) {
        Err(format!("a {what} with control characters"))
    } else {
        Ok(text)
    }
}

/// An extension a dialog lists, if it's one: without its dot.
fn extension(text: String) -> Result<String, String> {
    let named = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
    match !text.is_empty() && text.len() <= 32 && !text.starts_with('.') && text.chars().all(named)
    {
        true => Ok(text),
        false => Err(format!("{text:?} isn't an extension (as \"ply\")")),
    }
}

/// The dialog `ask-save` asks for.
fn save_dialog(name: String, description: String, listed: String) -> Result<Request, String> {
    // Only a name: with folders in it, it could suggest a place.
    if name.is_empty() || name.contains(['/', '\\', ':']) {
        return Err(format!("{name:?} isn't a file's name"));
    }
    Ok(Request::SaveFile {
        name: shown("file name", name)?,
        description: shown("description", description)?,
        extension: extension(listed)?,
    })
}

/// The dialog `ask-files` asks for.
fn open_dialog(
    description: String,
    extensions: Vec<String>,
    several: bool,
) -> Result<Request, String> {
    if extensions.len() > MAX_EXTENSIONS {
        return Err(format!("more than {MAX_EXTENSIONS} extensions"));
    }
    Ok(Request::OpenFiles {
        description: shown("description", description)?,
        extensions: extensions
            .into_iter()
            .map(extension)
            .collect::<Result<_, _>>()?,
        several,
    })
}

impl Answered {
    /// Why request `id`'s answer, this one, can't be read as `what`.
    fn not_for(&self, id: u64, what: &str) -> String {
        let is = match self {
            Self::Hits(_) => "hits",
            Self::Values(_) => "values",
            Self::Color(_) => "a color",
            Self::Job(..) => "a job's end",
            Self::Views(..) => "views",
            Self::Picked(_) => "files to read",
            Self::Save(_) => "a file to save",
            Self::Taken => return format!("request {id}'s file to save was taken already"),
        };
        format!("request {id} is for {is}, not {what}")
    }
}

/// Calls `f` with requests allowed. They're kept in the store for
/// [`take`], unless the call fails.
pub(crate) fn allowing<R>(
    store: &mut Store<State>,
    f: impl FnOnce(&mut Store<State>) -> HostResult<R>,
) -> HostResult<R> {
    let state = &mut store.data_mut().requests;
    state.open = true;
    state.asked.clear();
    let result = f(store);
    let state = &mut store.data_mut().requests;
    state.open = false;
    if !matches!(result, Ok(Ok(_))) {
        state.asked.clear();
    }
    result
}

/// Calls `f`, a call the user made (a click, a change to an option), with a
/// file dialog allowed.
pub(crate) fn by_the_user<R>(
    store: &mut Store<State>,
    f: impl FnOnce(&mut Store<State>) -> R,
) -> R {
    store.data_mut().requests.may_show = true;
    let result = f(store);
    store.data_mut().requests.may_show = false;
    result
}

/// Calls `f` (`answered` for request `id`) with `answer` lent to it.
pub(crate) fn answering<R>(
    store: &mut Store<State>,
    id: u64,
    answer: Answered,
    f: impl FnOnce(&mut Store<State>) -> engine::Result<R>,
) -> engine::Result<R> {
    store.data_mut().requests.answer = Some((id, answer));
    let result = f(store);
    store.data_mut().requests.answer = None;
    result
}

/// What the last call asked for, with the ids the plugin was given.
pub(crate) fn take(store: &mut Store<State>) -> Vec<(u64, Ask)> {
    std::mem::take(&mut store.data_mut().requests.asked)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dialogs_suggest_a_name_and_no_place() {
        let save = |name: &str, extension: &str| {
            save_dialog(name.into(), "Points".into(), extension.into()).map(drop)
        };
        assert_eq!(save("points of the house.xyz", "xyz"), Ok(()));
        for name in ["", "../points.xyz", "a\\b.xyz", "C:x", "a\nb.xyz"] {
            assert!(save(name, "xyz").is_err(), "{name:?}");
        }
        for listed in ["", ".xyz", "*", "a;*.exe", "x y"] {
            assert!(save("points.xyz", listed).is_err(), "{listed:?}");
        }
        assert!(open_dialog("Any".into(), Vec::new(), true).is_ok());
        assert!(open_dialog("x".repeat(201), Vec::new(), true).is_err());
    }

    #[test]
    fn a_mask_becomes_the_indices_of_its_bits() {
        assert_eq!(indices(&[0b1001, 0, 1 << 31]), vec![0, 3, 95]);
        assert!(indices(&[0, 0]).is_empty());
    }
}
