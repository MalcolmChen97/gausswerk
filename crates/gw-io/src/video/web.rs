//! The browser's video encoder (WebCodecs), AV1 where it has one, else
//! H.264. It encodes away from the page's thread, and hands back what it
//! made through callbacks, which run on the thread that made it once that
//! thread is back in its event loop: so [`Browser`] is made, fed and
//! finished on the UI thread, a frame at a time, never waiting.
//!
//! The JavaScript objects aren't `Send`, so they're kept here, on the
//! thread that made them, by an id the `Send` handle holds.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU64, Ordering};

use js_sys::{Object, Promise, Reflect, Uint8Array};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;

use super::mp4::{Codec, Mp4Track, av1_config};
use super::{VideoError, VideoSettings, codecs};

#[wasm_bindgen]
extern "C" {
    type VideoEncoder;

    #[wasm_bindgen(constructor, catch)]
    fn new(init: &Object) -> Result<VideoEncoder, JsValue>;

    #[wasm_bindgen(method, catch)]
    fn configure(this: &VideoEncoder, config: &Object) -> Result<(), JsValue>;

    #[wasm_bindgen(method, catch)]
    fn encode(this: &VideoEncoder, frame: &VideoFrame, options: &Object) -> Result<(), JsValue>;

    #[wasm_bindgen(method, catch)]
    fn flush(this: &VideoEncoder) -> Result<Promise, JsValue>;

    #[wasm_bindgen(method, catch)]
    fn close(this: &VideoEncoder) -> Result<(), JsValue>;

    #[wasm_bindgen(method, getter, js_name = encodeQueueSize)]
    fn encode_queue_size(this: &VideoEncoder) -> u32;

    #[wasm_bindgen(static_method_of = VideoEncoder, js_name = isConfigSupported, catch)]
    fn is_config_supported(config: &Object) -> Result<Promise, JsValue>;
}

#[wasm_bindgen]
extern "C" {
    type VideoFrame;

    #[wasm_bindgen(constructor, catch)]
    fn new(data: &Uint8Array, init: &Object) -> Result<VideoFrame, JsValue>;

    #[wasm_bindgen(method)]
    fn close(this: &VideoFrame);
}

#[wasm_bindgen]
extern "C" {
    type EncodedVideoChunk;

    #[wasm_bindgen(method, getter, js_name = byteLength)]
    fn byte_length(this: &EncodedVideoChunk) -> u32;

    #[wasm_bindgen(method, getter, js_name = "type")]
    fn kind(this: &EncodedVideoChunk) -> String;

    #[wasm_bindgen(method, catch, js_name = copyTo)]
    fn copy_to(this: &EncodedVideoChunk, destination: &Uint8Array) -> Result<(), JsValue>;
}

/// Whether the browser has an encoder (only on secure pages, in browsers
/// with WebCodecs).
pub(crate) fn available() -> bool {
    Reflect::has(&js_sys::global(), &"VideoEncoder".into()).unwrap_or(false)
}

/// How many frames may wait in the browser's encoder before more wait.
const QUEUED: u32 = 3;

thread_local! {
    /// The encoders made on this thread, by id.
    static ENCODERS: RefCell<HashMap<u64, Rc<RefCell<State>>>> = RefCell::default();
}

/// The ids of encoders, unique to each.
static NEXT_ID: AtomicU64 = AtomicU64::new(0);

/// An encoder of the browser's, by the id it's kept under.
pub(crate) struct Browser {
    id: u64,
    frames: u32,
}

struct State {
    settings: VideoSettings,
    encoder: Option<VideoEncoder>,
    /// The codec the browser takes and its level, once it has said.
    codec: Option<(Codec, u8)>,
    /// Frames made before that, by number.
    waiting: Vec<(VideoFrame, u32)>,
    track: Option<Mp4Track>,
    error: Option<String>,
    flush_asked: bool,
    flushed: bool,
    /// The callbacks the encoder calls, kept while it may.
    output: Option<Closure<dyn FnMut(JsValue, JsValue)>>,
    failed: Option<Closure<dyn FnMut(JsValue)>>,
}

impl Drop for State {
    fn drop(&mut self) {
        // Before its callbacks go: a closed encoder calls none.
        if let Some(encoder) = &self.encoder {
            let _ = encoder.close();
        }
        for (frame, _) in self.waiting.drain(..) {
            frame.close();
        }
    }
}

/// `what` with `value`'s message.
fn failed(what: &str, value: &JsValue) -> String {
    let message = Reflect::get(value, &"message".into())
        .ok()
        .and_then(|m| m.as_string())
        .or_else(|| value.as_string())
        .unwrap_or_else(|| format!("{value:?}"));
    format!("{what}: {message}")
}

/// An object of `fields`.
fn object(fields: &[(&str, JsValue)]) -> Object {
    let object = Object::new();
    for (key, value) in fields {
        let _ = Reflect::set(&object, &(*key).into(), value);
    }
    object
}

/// The encoder's settings for `codec` at `level`.
fn config(settings: &VideoSettings, codec: Codec, level: u8) -> Object {
    let name = match codec {
        Codec::Av1 => codecs::av1_codec(level),
        Codec::Avc => codecs::avc_codec(level),
    };
    let config = object(&[
        ("codec", name.into()),
        ("width", settings.width.into()),
        ("height", settings.height.into()),
        ("bitrate", codecs::bitrate(settings).into()),
        ("framerate", settings.fps.into()),
        ("latencyMode", "quality".into()),
    ]);
    if codec == Codec::Avc {
        // Each NAL unit after its length, as MP4 holds them, with the
        // configuration record handed back for the `avcC` box.
        let avc = object(&[("format", "avc".into())]);
        let _ = Reflect::set(&config, &"avc".into(), &avc);
    }
    config
}

impl Browser {
    pub(crate) fn new(settings: VideoSettings) -> Result<Self, VideoError> {
        if !available() {
            return Err(VideoError("this browser has no video encoder".into()));
        }
        let state = Rc::new(RefCell::new(State {
            settings,
            encoder: None,
            codec: None,
            waiting: Vec::new(),
            track: None,
            error: None,
            flush_asked: false,
            flushed: false,
            output: None,
            failed: None,
        }));
        // `Weak`: the state holds the callbacks, which mustn't hold it.
        let weak = Rc::downgrade(&state);
        let on_output = Closure::<dyn FnMut(JsValue, JsValue)>::new({
            let weak = weak.clone();
            move |chunk: JsValue, metadata: JsValue| {
                if let Some(state) = weak.upgrade() {
                    let mut state = state.borrow_mut();
                    if let Err(e) = state.output(chunk.unchecked_into(), &metadata) {
                        state.error.get_or_insert(e);
                    }
                }
            }
        });
        let on_error = Closure::<dyn FnMut(JsValue)>::new({
            let weak = weak.clone();
            move |error: JsValue| {
                if let Some(state) = weak.upgrade() {
                    let message = failed("the browser's encoder failed", &error);
                    state.borrow_mut().error.get_or_insert(message);
                }
            }
        });
        let init = object(&[
            ("output", on_output.as_ref().clone()),
            ("error", on_error.as_ref().clone()),
        ]);
        let encoder = VideoEncoder::new(&init)
            .map_err(|e| VideoError(failed("the browser's encoder can't start", &e)))?;
        {
            let mut s = state.borrow_mut();
            s.encoder = Some(encoder);
            s.output = Some(on_output);
            s.failed = Some(on_error);
        }
        wasm_bindgen_futures::spawn_local(choose_codec(weak, settings));
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        ENCODERS.with(|e| e.borrow_mut().insert(id, state));
        Ok(Self { id, frames: 0 })
    }

    /// Its state, on the thread that made it.
    fn state(&self) -> Result<Rc<RefCell<State>>, VideoError> {
        ENCODERS
            .with(|e| e.borrow().get(&self.id).cloned())
            .ok_or_else(|| VideoError("the browser's encoder is on another thread".into()))
    }

    /// Hands the browser the next frame, `rgba` as big as the video.
    pub(crate) fn push(&mut self, rgba: &[u8]) -> Result<(), VideoError> {
        let state = self.state()?;
        let mut state = state.borrow_mut();
        state.check()?;
        let VideoSettings {
            width, height, fps, ..
        } = state.settings;
        // A copy of the frame's own, apart from this module's memory (which
        // the threaded build shares between threads).
        let data = Uint8Array::new_with_length(rgba.len() as u32);
        data.copy_from(rgba);
        let tick = 1.0e6 / f64::from(fps);
        let init = object(&[
            ("format", "RGBA".into()),
            ("codedWidth", width.into()),
            ("codedHeight", height.into()),
            ("timestamp", (f64::from(self.frames) * tick).round().into()),
            ("duration", tick.round().into()),
        ]);
        let frame = VideoFrame::new(&data, &init)
            .map_err(|e| VideoError(failed("a frame couldn't be made", &e)))?;
        let number = self.frames;
        self.frames += 1;
        if state.codec.is_some() {
            state.encode(frame, number);
        } else {
            state.waiting.push((frame, number));
        }
        state.check()
    }

    /// Whether frames wait: for the browser to choose its codec, or to
    /// encode those it has.
    pub(crate) fn is_busy(&self) -> bool {
        let Ok(state) = self.state() else {
            return false;
        };
        let state = state.borrow();
        if state.error.is_some() {
            return false;
        }
        match (&state.codec, &state.encoder) {
            (Some(_), Some(encoder)) => encoder.encode_queue_size() >= QUEUED,
            _ => true,
        }
    }

    /// Asks the browser to finish encoding what it has.
    pub(crate) fn flush(&mut self) -> Result<(), VideoError> {
        let state = self.state()?;
        {
            let mut s = state.borrow_mut();
            s.check()?;
            if std::mem::replace(&mut s.flush_asked, true) || s.codec.is_none() {
                // Asked already, or asked once the codec is chosen.
                return Ok(());
            }
        }
        start_flush(&state);
        Ok(())
    }

    /// Whether every frame is encoded, once [`Browser::flush`] was called.
    pub(crate) fn is_done(&self) -> Result<bool, VideoError> {
        let state = self.state()?;
        let state = state.borrow();
        state.check()?;
        Ok(state.flushed)
    }

    /// The track the browser's frames made.
    pub(crate) fn take_track(&mut self) -> Result<Mp4Track, VideoError> {
        let state = self.state()?;
        let mut state = state.borrow_mut();
        state.check()?;
        state
            .track
            .take()
            .ok_or_else(|| VideoError("the browser's encoder made no frames".into()))
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        // `try_with`: nothing to do once the thread's keeping is gone.
        let _ = ENCODERS.try_with(|e| e.borrow_mut().remove(&self.id));
    }
}

impl State {
    fn check(&self) -> Result<(), VideoError> {
        match &self.error {
            Some(e) => Err(VideoError(e.clone())),
            None => Ok(()),
        }
    }

    /// Encodes frame `number`: a key frame every two seconds, to seek to.
    fn encode(&mut self, frame: VideoFrame, number: u32) {
        let key = number.is_multiple_of((self.settings.fps * 2).max(1));
        let options = object(&[("keyFrame", key.into())]);
        if let Some(encoder) = &self.encoder
            && let Err(e) = encoder.encode(&frame, &options)
        {
            self.error
                .get_or_insert_with(|| failed("a frame couldn't be encoded", &e));
        }
        frame.close();
    }

    /// The codec chosen: sets the encoder up and encodes the frames that
    /// waited for it.
    fn configured(&mut self, codec: Codec, level: u8) {
        let Some(encoder) = &self.encoder else {
            return;
        };
        if let Err(e) = encoder.configure(&config(&self.settings, codec, level)) {
            self.error
                .get_or_insert_with(|| failed("the browser's encoder refused its settings", &e));
            return;
        }
        self.codec = Some((codec, level));
        for (frame, number) in std::mem::take(&mut self.waiting) {
            self.encode(frame, number);
        }
    }

    /// A chunk the encoder made, with what it says of its codec.
    fn output(&mut self, chunk: EncodedVideoChunk, metadata: &JsValue) -> Result<(), String> {
        let data = Uint8Array::new_with_length(chunk.byte_length());
        chunk
            .copy_to(&data)
            .map_err(|e| failed("a frame couldn't be read", &e))?;
        let data = data.to_vec();
        let key = chunk.kind() == "key";
        if self.track.is_none() {
            self.track = Some(self.track_for(&data, metadata)?);
        }
        if let Some(track) = &mut self.track {
            track.add(&data, key);
        }
        Ok(())
    }

    /// The track, from the first chunk and the configuration that comes
    /// with it.
    fn track_for(&self, first: &[u8], metadata: &JsValue) -> Result<Mp4Track, String> {
        let (codec, level) = self
            .codec
            .ok_or("a frame came before the codec was chosen")?;
        let decoder = Reflect::get(metadata, &"decoderConfig".into()).unwrap_or_default();
        let config = match codec {
            Codec::Av1 => av1_config(level, first),
            Codec::Avc => {
                let description = Reflect::get(&decoder, &"description".into())
                    .ok()
                    .filter(|d| !d.is_undefined() && !d.is_null())
                    .ok_or("the browser's H.264 encoder gave no configuration")?;
                Uint8Array::new(&description).to_vec()
            }
        };
        let colors = Reflect::get(&decoder, &"colorSpace".into())
            .ok()
            .filter(|c| c.is_object())
            .and_then(|space| {
                let field = |name: &str| Reflect::get(&space, &name.into()).ok();
                let name = |name: &str| field(name).and_then(|v| v.as_string());
                codecs::colors(
                    &name("primaries")?,
                    &name("transfer")?,
                    &name("matrix")?,
                    field("fullRange")?.as_bool()?,
                )
            });
        let settings = &self.settings;
        Ok(Mp4Track::new(
            [settings.width, settings.height],
            settings.fps,
            (codec, config),
            colors,
        ))
    }
}

/// Asks the browser which codec it takes, AV1 first, then sets the encoder
/// up with it (and flushes it if that was asked for meanwhile).
async fn choose_codec(state: Weak<RefCell<State>>, settings: VideoSettings) {
    let candidates = [
        (Codec::Av1, codecs::av1_level(&settings)),
        (Codec::Avc, codecs::avc_level(&settings)),
    ];
    for (codec, level) in candidates {
        let Ok(asked) = VideoEncoder::is_config_supported(&config(&settings, codec, level)) else {
            continue;
        };
        let supported = JsFuture::from(asked)
            .await
            .ok()
            .and_then(|support| Reflect::get(&support, &"supported".into()).ok())
            .and_then(|s| s.as_bool())
            .unwrap_or(false);
        if !supported {
            continue;
        }
        let Some(state) = state.upgrade() else {
            return;
        };
        let flush = {
            let mut s = state.borrow_mut();
            s.configured(codec, level);
            s.flush_asked && s.error.is_none()
        };
        if flush {
            start_flush(&state);
        }
        return;
    }
    if let Some(state) = state.upgrade() {
        let mut state = state.borrow_mut();
        state
            .error
            .get_or_insert_with(|| "this browser can't encode AV1 or H.264 video".into());
    }
}

/// Starts the encoder's flush, which marks `state` flushed once done.
fn start_flush(state: &Rc<RefCell<State>>) {
    let promise = {
        let mut s = state.borrow_mut();
        let Some(encoder) = &s.encoder else {
            return;
        };
        match encoder.flush() {
            Ok(promise) => promise,
            Err(e) => {
                let message = failed("the browser's encoder couldn't finish", &e);
                s.error.get_or_insert(message);
                return;
            }
        }
    };
    let weak = Rc::downgrade(state);
    wasm_bindgen_futures::spawn_local(async move {
        let done = JsFuture::from(promise).await;
        let Some(state) = weak.upgrade() else {
            return;
        };
        let mut state = state.borrow_mut();
        match done {
            Ok(_) => state.flushed = true,
            Err(e) => {
                let message = failed("the browser's encoder couldn't finish", &e);
                state.error.get_or_insert(message);
            }
        }
    });
}
