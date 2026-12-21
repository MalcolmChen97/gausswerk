//! `window.gausswerk`: a JavaScript API to drive the web app from the
//! browser's console or a script (feature `automation`, see
//! docs/notes/testing.md). It reads the UI through egui's AccessKit tree, as
//! the egui_kittest tests do (eframe's web runner doesn't use the tree
//! itself), and acts by queueing input events for the coming frames.
//!
//! The web app runs on one thread: the egui plugin's hooks and the API's
//! functions share their state through a `thread_local`.

use std::cell::RefCell;
use std::collections::VecDeque;

use eframe::egui::{self, Event, Modifiers, PointerButton, Pos2, accesskit};
use eframe::wasm_bindgen::JsValue;
use eframe::wasm_bindgen::closure::Closure;
use kittest::{AccessKitNode, NodeT, Queryable};
use serde::Deserialize;
use serde_json::json;

#[derive(Default)]
struct Bridge {
    ctx: Option<egui::Context>,
    /// The last frame's AccessKit tree.
    tree: Option<kittest::State>,
    /// Input for the coming frames, one batch per frame.
    input: VecDeque<Vec<Event>>,
    /// Promises waiting for frames: how many are left, and their `resolve`.
    waiting: Vec<(u32, js_sys::Function)>,
}

thread_local! {
    static BRIDGE: RefCell<Bridge> = RefCell::default();
}

/// Turns on the AccessKit tree, hooks into `ctx`'s frames and puts the API on
/// `window.gausswerk`. Call once at start-up.
pub(crate) fn install(ctx: &egui::Context) {
    ctx.enable_accesskit();
    ctx.add_plugin(Hooks);
    BRIDGE.with_borrow_mut(|bridge| bridge.ctx = Some(ctx.clone()));

    let api = js_sys::Object::new();
    method(&api, "nodes", |filter, _| nodes(filter));
    method(&api, "click", |target, options| {
        let options = Options::from_js(options)?;
        let at = position(&from_js(target)?)?;
        let press = |pressed| Event::PointerButton {
            pos: at,
            button: options.button,
            pressed,
            modifiers: options.modifiers,
        };
        // Moved there first: some widgets react to hovering.
        Ok(act(vec![
            vec![Event::PointerMoved(at)],
            vec![press(true), press(false)],
        ]))
    });
    method(&api, "drag", |targets, options| {
        let options = Options::from_js(options)?;
        let [from, to]: [Target; 2] = from_js(targets)?;
        let (from, to) = (position(&from)?, position(&to)?);
        let press = |pos, pressed| Event::PointerButton {
            pos,
            button: options.button,
            pressed,
            modifiers: options.modifiers,
        };
        let mut frames = vec![vec![Event::PointerMoved(from)], vec![press(from, true)]];
        // A move per frame, as a hand would: the viewport turns per-frame
        // movement into camera motion.
        const STEPS: usize = 10;
        frames.extend(
            (1..=STEPS).map(|i| vec![Event::PointerMoved(from.lerp(to, i as f32 / STEPS as f32))]),
        );
        frames.push(vec![press(to, false)]);
        Ok(act(frames))
    });
    method(&api, "key", |name, options| {
        let options = Options::from_js(options)?;
        let name: String = from_js(name)?;
        let key = egui::Key::from_name(&name).ok_or_else(|| error(&format!("no key {name:?}")))?;
        let press = |pressed| Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: options.modifiers,
        };
        Ok(act(vec![vec![press(true), press(false)]]))
    });
    method(&api, "type", |text, _| {
        Ok(act(vec![vec![Event::Text(from_js(text)?)]]))
    });
    method(&api, "events", |events, _| Ok(act(vec![from_js(events)?])));
    method(&api, "frames", |count, _| {
        let count = if count.is_undefined() {
            1
        } else {
            from_js(count)?
        };
        Ok(frames(count).into())
    });
    let installed = web_sys::window()
        .ok_or(JsValue::NULL)
        .and_then(|window| js_sys::Reflect::set(&window, &"gausswerk".into(), &api));
    if installed.is_err() {
        log::error!("can't put the automation API on window.gausswerk");
    }
}

/// Adds `f` to `api` as `name(a, b)`, where an `Err` throws.
fn method(
    api: &js_sys::Object,
    name: &str,
    f: impl Fn(JsValue, JsValue) -> Result<JsValue, JsValue> + 'static,
) {
    let f = Closure::<dyn Fn(JsValue, JsValue) -> Result<JsValue, JsValue>>::new(f);
    let _ = js_sys::Reflect::set(api, &name.into(), &f.into_js_value());
}

struct Hooks;

impl egui::Plugin for Hooks {
    fn debug_name(&self) -> &'static str {
        "automation"
    }

    fn input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        BRIDGE.with_borrow_mut(|bridge| {
            if let Some(events) = bridge.input.pop_front() {
                input.events.extend(events);
            }
            if !bridge.input.is_empty() || !bridge.waiting.is_empty() {
                ctx.request_repaint();
            }
        });
    }

    fn output_hook(&mut self, _ctx: &egui::Context, output: &mut egui::FullOutput) {
        let resolved = BRIDGE.with_borrow_mut(|bridge| {
            if let Some(update) = &output.platform_output.accesskit_update {
                match &mut bridge.tree {
                    Some(tree) => tree.update(update.clone()),
                    None => bridge.tree = Some(kittest::State::new(update.clone())),
                }
            }
            for (left, _) in &mut bridge.waiting {
                *left = left.saturating_sub(1);
            }
            let (done, waiting) = std::mem::take(&mut bridge.waiting)
                .into_iter()
                .partition(|(left, _)| *left == 0);
            bridge.waiting = waiting;
            done
        });
        // Outside the borrow: the promises' callbacks may call the API.
        for (_, resolve) in resolved {
            let _ = resolve.call0(&JsValue::NULL);
        }
    }
}

/// A promise that resolves after `count` frames.
fn frames(count: u32) -> js_sys::Promise {
    js_sys::Promise::new(&mut |resolve, _| {
        BRIDGE.with_borrow_mut(|bridge| {
            bridge.waiting.push((count, resolve));
            if let Some(ctx) = &bridge.ctx {
                ctx.request_repaint();
            }
        });
    })
}

/// Queues `input`, a batch of events per frame. The promise resolves once
/// the UI has shown the result: two frames after the last batch (a menu's
/// first frame only sizes it).
fn act(input: Vec<Vec<Event>>) -> JsValue {
    let count = input.len() as u32 + 2;
    BRIDGE.with_borrow_mut(|bridge| bridge.input.extend(input));
    frames(count).into()
}

/// A node of the tree, for kittest's queries.
#[derive(Clone, Copy, Debug)]
struct Node<'tree>(AccessKitNode<'tree>);

impl<'tree> NodeT<'tree> for Node<'tree> {
    fn accesskit_node(&self) -> AccessKitNode<'tree> {
        self.0
    }

    fn new_related(&self, node: AccessKitNode<'tree>) -> Self {
        Node(node)
    }
}

// `'node: 'tree`: the tree's nodes borrow from the state, so they can't
// outlive it.
impl<'tree, 'node> Queryable<'tree, 'node, Node<'tree>> for kittest::State
where
    'node: 'tree,
{
    fn queryable_node(&'node self) -> Node<'tree> {
        Node(self.root())
    }
}

/// Which nodes: all the fields given must match. `label` and `contains`
/// match a label's text too.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Filter {
    label: Option<String>,
    contains: Option<String>,
    role: Option<accesskit::Role>,
    value: Option<String>,
}

/// Where to act: on the node with a label, the one node matching a filter,
/// or at a point (`[x, y]`, in points).
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Target {
    Label(String),
    At([f32; 2]),
    Filter(Filter),
}

/// Calls `f` with the nodes matching `filter` in the last frame's tree.
fn with_nodes<R>(filter: &Filter, f: impl FnOnce(&[Node<'_>]) -> R) -> Result<R, JsValue> {
    BRIDGE.with_borrow(|bridge| {
        let tree = bridge
            .tree
            .as_ref()
            .ok_or_else(|| error("no frame yet: await gausswerk.frames()"))?;
        let mut by = kittest::by();
        if let Some(label) = &filter.label {
            by = by.label(label);
        }
        if let Some(text) = &filter.contains {
            by = by.label_contains(text);
        }
        if let Some(role) = filter.role {
            by = by.role(role);
        }
        if let Some(value) = &filter.value {
            by = by.value(value);
        }
        let found: Vec<_> = tree.query_all(by).collect();
        Ok(f(&found))
    })
}

/// The nodes matching `filter` (all of them without one): their role, label,
/// value, rect (in points, as events take them) and state.
fn nodes(filter: JsValue) -> Result<JsValue, JsValue> {
    let filter: Filter = if filter.is_undefined() {
        Filter::default()
    } else {
        from_js(filter)?
    };
    let ppp = pixels_per_point();
    let found = with_nodes(&filter, |nodes| {
        let described: Vec<_> = nodes
            .iter()
            .map(|Node(node)| {
                let rect = node.bounding_box().map(|r| {
                    let [x0, y0, x1, y1] = [r.x0, r.y0, r.x1, r.y1].map(|v| v as f32 / ppp);
                    json!({ "x": x0, "y": y0, "width": x1 - x0, "height": y1 - y0 })
                });
                json!({
                    "role": node.role(),
                    "label": node.label(),
                    "value": node.value(),
                    "rect": rect,
                    "disabled": node.is_disabled(),
                    "focused": node.is_focused(),
                    "toggled": node.toggled(),
                    "selected": node.is_selected(),
                })
            })
            .collect();
        serde_json::Value::from(described)
    })?;
    to_js(&found)
}

/// Where `target` is, in points: the centre of its node's rect.
fn position(target: &Target) -> Result<Pos2, JsValue> {
    let filter = match target {
        Target::At([x, y]) => return Ok(egui::pos2(*x, *y)),
        Target::Label(label) => &Filter {
            label: Some(label.clone()),
            ..Filter::default()
        },
        Target::Filter(filter) => filter,
    };
    let ppp = pixels_per_point();
    with_nodes(filter, |nodes| match nodes {
        [Node(node)] => node
            .bounding_box()
            .map(|r| egui::pos2((r.x0 + r.x1) as f32 / 2.0, (r.y0 + r.y1) as f32 / 2.0) / ppp)
            .ok_or_else(|| error(&format!("{filter:?} has no rect"))),
        [] => Err(error(&format!("no node matches {filter:?}"))),
        _ => Err(error(&format!(
            "{} nodes match {filter:?}: add a role or use a longer label",
            nodes.len()
        ))),
    })?
}

/// The tree's rects are in physical pixels, events in points.
fn pixels_per_point() -> f32 {
    BRIDGE.with_borrow(|bridge| {
        bridge
            .ctx
            .as_ref()
            .map_or(1.0, egui::Context::pixels_per_point)
    })
}

/// Options of `click`, `drag` and `key`, as JavaScript gives them.
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct OptionsJs {
    /// "primary" (the default), "secondary" or "middle".
    button: Option<String>,
    /// Any of "alt", "ctrl", "shift" and "command".
    #[serde(default)]
    modifiers: Vec<String>,
}

struct Options {
    button: PointerButton,
    modifiers: Modifiers,
}

impl Options {
    fn from_js(options: JsValue) -> Result<Self, JsValue> {
        let options: OptionsJs = if options.is_undefined() {
            OptionsJs::default()
        } else {
            from_js(options)?
        };
        let button = match options.button.as_deref() {
            None | Some("primary") => PointerButton::Primary,
            Some("secondary") => PointerButton::Secondary,
            Some("middle") => PointerButton::Middle,
            Some(other) => return Err(error(&format!("no button {other:?}"))),
        };
        let mut modifiers = Modifiers::NONE;
        for name in &options.modifiers {
            match name.as_str() {
                "alt" => modifiers.alt = true,
                // As eframe reports Ctrl off macOS: `command` too.
                "ctrl" => (modifiers.ctrl, modifiers.command) = (true, true),
                "shift" => modifiers.shift = true,
                "command" => (modifiers.mac_cmd, modifiers.command) = (true, true),
                _ => return Err(error(&format!("no modifier {name:?}"))),
            }
        }
        Ok(Self { button, modifiers })
    }
}

/// A JavaScript value as a Rust one, through JSON.
fn from_js<T: serde::de::DeserializeOwned>(value: JsValue) -> Result<T, JsValue> {
    let json: String = js_sys::JSON::stringify(&value)?.into();
    serde_json::from_str(&json).map_err(|e| error(&format!("{e} in {json}")))
}

fn to_js(value: &serde_json::Value) -> Result<JsValue, JsValue> {
    js_sys::JSON::parse(&value.to_string())
}

fn error(message: &str) -> JsValue {
    js_sys::Error::new(message).into()
}
