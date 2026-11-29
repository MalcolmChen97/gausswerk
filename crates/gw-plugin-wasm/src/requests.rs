//! A plugin's requests of the app (the `requests` interface of
//! `wit/gausswerk.wit`) and their answers (`answering`).
//!
//! GPU work asked for during a call is kept in the store with the id the
//! plugin is given, and goes with the call's reply. A panel's goes to the
//! panel that asked ([`crate::Instance::asks`]), which asks the app for it
//! from its `ui`, where the app knows who is asking, and takes the answer
//! in [`gw_plugin_api::Panel::answered`]. A menu item gets no answers and a
//! tool none once it's left, so theirs, and those made while answering the
//! frame hook, go to the frame hook, which asks for them
//! ([`gw_plugin_api::FrameHook::answered`]). Either calls the plugin's
//! `answered` with the answer lent to the store for the call
//! ([`answering`]).
//!
//! A job's end (`ask-job-ended`) goes with the job the call started, and
//! the frame hook asks for it once the job has: every job is the
//! plugin's, whoever started it, so its answer comes to the hook too.
use gw_plugin_api::gw_core::{ShaderFilter, ShaderValues};
use gw_plugin_api::{JobOutcome, Request, Values};

use crate::bindings::gausswerk::plugin::requests::{Host, JobEnd};
use crate::bindings::gausswerk::plugin::types::Shader;
use crate::engine;
use crate::engine::Store;
use crate::host::{State, span};

/// The most requests one call may make.
const MAX_ASKS: usize = 16;

const NOT_NOW: &str = "GPU work can only be asked for during `run-menu-item`, `update`, `answered` \
                       and a tool's `input`, `key`, `picked` or `gizmo-moved`";

/// An answer, as the plugin reads it.
#[derive(Debug)]
pub(crate) enum Answered {
    /// The splats kept, in order.
    Hits(Vec<u32>),
    Values(Values),
    /// How a job ended, and what it handed back.
    Job(JobOutcome, Vec<u8>),
}

impl Answered {
    /// The answer the app gave, if it's one the plugin can read.
    pub fn of(answer: gw_plugin_api::Answer) -> Option<Self> {
        if let Some(values) = answer.clone().into_values() {
            return Some(Self::Values(values));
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
    /// The id the next request gets.
    next: u64,
    asked: Vec<(u64, Request)>,
    /// The answer lent to `answered`, and its request's id.
    answer: Option<(u64, Answered)>,
}

impl RequestState {
    fn push(&mut self, request: Request) -> Result<u64, String> {
        if !self.open {
            return Err(NOT_NOW.into());
        }
        if self.asked.len() >= MAX_ASKS {
            return Err(format!("more than {MAX_ASKS} requests in one call"));
        }
        let id = self.new_id();
        self.asked.push((id, request));
        Ok(id)
    }

    /// The id the next request gets.
    fn new_id(&mut self) -> u64 {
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
    fn ask_hits(&mut self, filter: Shader) -> engine::Result<Result<u64, String>> {
        let (source, params) = crate::shader_parts(filter);
        Ok(self
            .requests
            .push(Request::Hits(ShaderFilter { source, params })))
    }

    fn ask_values(&mut self, shader: Shader) -> engine::Result<Result<u64, String>> {
        let (source, params) = crate::shader_parts(shader);
        Ok(self
            .requests
            .push(Request::Values(ShaderValues { source, params })))
    }

    fn hits(
        &mut self,
        id: u64,
        start: u32,
        count: u32,
    ) -> engine::Result<Result<Vec<u32>, String>> {
        Ok(match self.requests.answer(id) {
            Ok(Answered::Hits(hits)) => Ok(hits[span(start, count, hits.len())].to_vec()),
            Ok(other) => Err(other.not_for(id, "hits")),
            Err(e) => Err(e),
        })
    }

    fn values(
        &mut self,
        id: u64,
        start: u32,
        count: u32,
    ) -> engine::Result<Result<Vec<f32>, String>> {
        Ok(match self.requests.answer(id) {
            Ok(Answered::Values(Ok(values))) => {
                Ok(values[span(start, count, values.len())].to_vec())
            }
            Ok(Answered::Values(Err(e))) => Err(e.clone()),
            Ok(other) => Err(other.not_for(id, "values")),
            Err(e) => Err(e),
        })
    }

    fn ask_job_ended(&mut self) -> engine::Result<Result<u64, String>> {
        if !self.requests.answering {
            return Ok(Err("the plugin doesn't export `answering`".into()));
        }
        let Some(job) = self.job.started() else {
            return Ok(Err(
                "no job was started in this call (`start-job` first)".into()
            ));
        };
        if job.ended.is_some() {
            return Ok(Err("its end was asked for already".into()));
        }
        let id = self.requests.new_id();
        job.ended = Some(id);
        Ok(Ok(id))
    }

    fn job_ended(&mut self, id: u64) -> engine::Result<Result<JobEnd, String>> {
        Ok(match self.requests.answer(id) {
            Ok(Answered::Job(outcome, _)) => Ok(match outcome {
                JobOutcome::Done(message) => JobEnd::Done(message.clone()),
                JobOutcome::Cancelled => JobEnd::Cancelled,
                // The app may come to end jobs in other ways: a failure,
                // with what it says.
                other => JobEnd::Failed(other.message().to_owned()),
            }),
            Ok(other) => Err(other.not_for(id, "a job's end")),
            Err(e) => Err(e),
        })
    }

    fn job_result(
        &mut self,
        id: u64,
        start: u32,
        count: u32,
    ) -> engine::Result<Result<Vec<u8>, String>> {
        Ok(match self.requests.answer(id) {
            Ok(Answered::Job(_, result)) => Ok(result[span(start, count, result.len())].to_vec()),
            Ok(other) => Err(other.not_for(id, "a job's end")),
            Err(e) => Err(e),
        })
    }
}

impl Answered {
    /// Why request `id`'s answer, this one, can't be read as `what`.
    fn not_for(&self, id: u64, what: &str) -> String {
        let is = match self {
            Self::Hits(_) => "hits",
            Self::Values(_) => "values",
            Self::Job(..) => "a job's end",
        };
        format!("request {id} is for {is}, not {what}")
    }
}

/// Calls `f` with requests allowed. They're kept in the store for
/// [`take`], unless the call fails.
pub(crate) fn allowing<R>(
    store: &mut Store<State>,
    f: impl FnOnce(&mut Store<State>) -> engine::Result<Result<R, String>>,
) -> engine::Result<Result<R, String>> {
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
pub(crate) fn take(store: &mut Store<State>) -> Vec<(u64, Request)> {
    std::mem::take(&mut store.data_mut().requests.asked)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mask_becomes_the_indices_of_its_bits() {
        assert_eq!(indices(&[0b1001, 0, 1 << 31]), vec![0, 3, 95]);
        assert!(indices(&[0, 0]).is_empty());
    }
}
