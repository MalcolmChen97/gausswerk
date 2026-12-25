//! Sandboxed tools' gizmos: what `tool-control`'s `show-gizmo` asks for,
//! checked, and the gizmo [`WasmTool`](crate::tool::WasmTool) keeps
//! showing until the tool hides it. The host drives it as the app's own
//! gizmo tools do (`gw_plugin_kit::gizmo`), and tells the plugin where a
//! drag takes it (`tools.gizmo-moved`).

use gw_plugin_api::glam::{Quat, Vec3};
use gw_plugin_api::gw_core::Trs;
use gw_plugin_api::transform_gizmo_egui::config::GizmoModeKind;
use gw_plugin_api::transform_gizmo_egui::math::Transform;
use gw_plugin_api::transform_gizmo_egui::{
    EnumSet, Gizmo, GizmoConfig, GizmoInteraction, GizmoMode, GizmoOrientation, GizmoResult,
    GizmoVisuals, mint,
};
use gw_plugin_api::{Orientation, ToolContext};
use gw_plugin_kit::gizmo::{self, row_matrix};

use crate::bindings::gausswerk::plugin::tool_control::{GizmoTransform, HostGizmo, HostGizmoDrag};
use crate::engine::{self, HostResult, Resource, format_err};
use crate::host::State;
use crate::settings::shared::ORIENTATIONS;

/// The host's side of a `gizmo` handle: the gizmo the running call asked
/// to show.
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct GizmoHandle;

/// The host's side of a `gizmo-drag` handle (`ToolState::drag`).
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct LentDrag;

/// The smallest scale a gizmo may have along an axis: a flattened
/// transform can't be dragged back out.
const MIN_SCALE: f32 = 1e-6;

/// A gizmo a tool asked for, checked.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Spec {
    /// Its rotation normalized.
    pub transform: Trs,
    pub modes: EnumSet<GizmoMode>,
    pub orientation: Orientation,
    /// How each of [`HANDLES`] snaps, if it does.
    pub snaps: [Option<Snap>; HANDLES.len()],
}

/// The steps a kind of handle moves in (`gizmo.set-snap`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Snap {
    step: f32,
    /// Not only while Ctrl (Cmd) is held.
    always: bool,
}

/// The smallest step of a turn, in radians: a tick is drawn around the ring for
/// each while it turns.
const MIN_TURN: f32 = 1e-3;

/// What a tool asked for about its gizmo during one call.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Request {
    Show(Spec),
    Hide,
}

/// A gizmo at `transform` as the host shows it, with its first handles
/// (`translate`, global); an error for one it can't show.
pub(crate) fn check(transform: &GizmoTransform) -> Result<Spec, String> {
    let transform = trs(transform);
    let Trs {
        translation,
        rotation,
        scale,
    } = transform;
    if !(translation.is_finite() && rotation.is_finite() && scale.is_finite()) {
        return Err("a gizmo with a number that isn't one".into());
    }
    // Normalizing divides by the length, which mustn't be (nearly) zero,
    // nor overflow.
    let length = rotation.length();
    if length < 1e-6 || !length.is_finite() {
        return Err("a gizmo with a zero rotation (not a quaternion)".into());
    }
    if scale.abs().min_element() < MIN_SCALE {
        return Err("a gizmo scaled to zero".into());
    }
    Ok(Spec {
        transform: Trs {
            translation,
            rotation: rotation / length,
            scale,
        },
        modes: GizmoMode::all_from_kind(GizmoModeKind::Translate),
        orientation: Orientation::Global,
        snaps: [None; HANDLES.len()],
    })
}

/// The gizmo's handles by name (see `gizmo.set-handles` in the WIT file).
pub(crate) const HANDLES: [(&str, GizmoModeKind); 3] = [
    ("translate", GizmoModeKind::Translate),
    ("rotate", GizmoModeKind::Rotate),
    ("scale", GizmoModeKind::Scale),
];

/// The handles named `names`.
fn modes_named(names: &[String]) -> Result<EnumSet<GizmoMode>, String> {
    let mut modes = EnumSet::new();
    for name in names {
        let kind = crate::registry::named(&HANDLES, name)
            .ok_or_else(|| format!("no gizmo handles {name:?}"))?;
        modes |= GizmoMode::all_from_kind(kind);
    }
    match modes.is_empty() {
        true => Err("a gizmo with no handles".into()),
        false => Ok(modes),
    }
}

/// The orientation named `name`, as the shared setting's are.
fn orientation_named(name: &str) -> Result<Orientation, String> {
    let named = ORIENTATIONS.iter().position(|n| *n == name);
    named
        .map(|i| Orientation::ALL[i])
        .ok_or_else(|| format!("no orientation {name:?}"))
}

/// Which of [`HANDLES`] a drag that did `result` is of.
fn dragged_kind(result: &GizmoResult) -> usize {
    match result {
        GizmoResult::Translation { .. } => 0,
        GizmoResult::Rotation { .. } | GizmoResult::Arcball { .. } => 1,
        GizmoResult::Scale { .. } => 2,
    }
}

/// The handles `name` in steps of `step`: which of [`HANDLES`], and how they
/// snap.
fn snap_named(name: &str, step: f32, always: bool) -> Result<(usize, Snap), String> {
    let kind = (HANDLES.iter().position(|(n, _)| *n == name))
        .ok_or_else(|| format!("no gizmo handles {name:?}"))?;
    let turns = HANDLES[kind].1 == GizmoModeKind::Rotate;
    let least = if turns { MIN_TURN } else { f32::MIN_POSITIVE };
    match step.is_finite() && step >= least {
        true => Ok((kind, Snap { step, always })),
        false if turns => Err(format!("a step of {step} radians ({MIN_TURN} or more)")),
        false => Err(format!("a step of {step} (above 0 expected)")),
    }
}

/// The gizmo the running call asked to show.
fn asked(state: &mut State) -> HostResult<&mut Spec> {
    let asked = state.tool.asked_gizmo()?;
    Ok(match asked {
        Some(Request::Show(spec)) => Ok(spec),
        _ => Err("the gizmo was hidden since".into()),
    })
}

impl HostGizmo for State {
    fn set_handles(&mut self, _: Resource<GizmoHandle>, names: Vec<String>) -> HostResult {
        let modes = modes_named(&names);
        Ok(asked(self)?.and_then(|spec| modes.map(|modes| spec.modes = modes)))
    }

    fn set_orientation(&mut self, _: Resource<GizmoHandle>, orientation: String) -> HostResult {
        let named = orientation_named(&orientation);
        Ok(asked(self)?.and_then(|spec| named.map(|named| spec.orientation = named)))
    }

    fn set_snap(
        &mut self,
        _: Resource<GizmoHandle>,
        handles: String,
        step: f32,
        always: bool,
    ) -> HostResult {
        let snap = snap_named(&handles, step, always);
        Ok(asked(self)?.and_then(|spec| snap.map(|(kind, snap)| spec.snaps[kind] = Some(snap))))
    }

    fn drop(&mut self, _: Resource<GizmoHandle>) -> engine::Result<()> {
        Ok(())
    }
}

impl HostGizmoDrag for State {
    fn transform(&mut self, _: Resource<LentDrag>) -> engine::Result<GizmoTransform> {
        Ok(plugin_transform(&lent_drag(self)?.transform))
    }

    fn start(&mut self, _: Resource<LentDrag>) -> engine::Result<GizmoTransform> {
        Ok(plugin_transform(&lent_drag(self)?.start))
    }

    fn handles(&mut self, _: Resource<LentDrag>) -> engine::Result<Option<String>> {
        let kind = lent_drag(self)?.kind;
        Ok(kind.map(|kind| HANDLES[kind].0.to_owned()))
    }

    fn done(&mut self, _: Resource<LentDrag>) -> engine::Result<bool> {
        Ok(lent_drag(self)?.done)
    }

    fn drop(&mut self, _: Resource<LentDrag>) -> engine::Result<()> {
        Ok(())
    }
}

fn lent_drag(state: &State) -> engine::Result<&Moved> {
    state
        .tool
        .drag
        .as_ref()
        .ok_or_else(|| format_err!("a `gizmo-drag` is only lent during `gizmo-moved`"))
}

/// A transform from the WIT file (rotation w, x, y, z), as it came.
fn trs(t: &GizmoTransform) -> Trs {
    let (x, y, z) = t.translation;
    let (rw, rx, ry, rz) = t.rotation;
    let (sx, sy, sz) = t.scale;
    Trs {
        translation: Vec3::new(x, y, z),
        rotation: Quat::from_xyzw(rx, ry, rz, rw),
        scale: Vec3::new(sx, sy, sz),
    }
}

/// `t` as the WIT file has it.
pub(crate) fn plugin_transform(t: &Trs) -> GizmoTransform {
    let (p, r, s) = (t.translation, t.rotation, t.scale);
    GizmoTransform {
        translation: (p.x, p.y, p.z),
        rotation: (r.w, r.x, r.y, r.z),
        scale: (s.x, s.y, s.z),
    }
}

/// `t` as the gizmo crate's target (f64, `mint` types).
fn target(t: &Trs) -> Transform {
    let v = |v: Vec3| {
        let v = v.as_dvec3();
        mint::Vector3 {
            x: v.x,
            y: v.y,
            z: v.z,
        }
    };
    let r = t.rotation.as_dquat();
    Transform {
        scale: v(t.scale),
        rotation: mint::Quaternion {
            v: mint::Vector3 {
                x: r.x,
                y: r.y,
                z: r.z,
            },
            s: r.w,
        },
        translation: v(t.translation),
    }
}

/// A target the gizmo moved, back as a `Trs`; `None` if a drag scaled it
/// to (nearly) zero, or into numbers that aren't.
fn from_target(t: &Transform) -> Option<Trs> {
    let v = |v: mint::Vector3<f64>| Vec3::new(v.x as f32, v.y as f32, v.z as f32);
    let r = &t.rotation;
    let rotation = Quat::from_xyzw(r.v.x as f32, r.v.y as f32, r.v.z as f32, r.s as f32);
    let trs = Trs {
        translation: v(t.translation),
        rotation: rotation.normalize(),
        scale: v(t.scale),
    };
    let finite = trs.translation.is_finite() && trs.rotation.is_finite() && trs.scale.is_finite();
    (finite && trs.scale.abs().min_element() >= MIN_SCALE).then_some(trs)
}

/// The axes a gizmo's handles follow: the `shared` orientation's, if the
/// tool shows that option, else those it `asked` for.
fn axes(shared: Option<Orientation>, asked: Orientation) -> GizmoOrientation {
    match shared.unwrap_or(asked) {
        Orientation::Global => GizmoOrientation::Global,
        Orientation::Local => GizmoOrientation::Local,
        // `Orientation` is `#[non_exhaustive]`: the app's
        // `conventions/enums.rs` finds a kind missing here.
        _ => GizmoOrientation::Global,
    }
}

/// The gizmo a tool shows, and the drag of it under way.
pub(crate) struct Shown {
    spec: Spec,
    gizmo: Gizmo,
    /// Where the drag under way has taken it, as last told to the plugin;
    /// `None` while it isn't dragged.
    drag: Option<Trs>,
    /// Which of [`HANDLES`] the drag under way is of, once it has done
    /// something.
    kind: Option<usize>,
    /// It was updated with the pointer this frame, so it can be drawn as
    /// it is; a gizmo shown since is updated without the pointer first.
    updated: bool,
}

/// What a frame's pointer did to a gizmo, for the plugin to hear.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Moved {
    pub transform: Trs,
    /// Where it was when the drag began.
    start: Trs,
    /// Which of [`HANDLES`] is dragged; `None` if it was let go before it
    /// did anything.
    kind: Option<usize>,
    /// The drag is over.
    pub done: bool,
}

impl Shown {
    pub(crate) fn new(spec: Spec) -> Self {
        Self {
            spec,
            gizmo: Gizmo::default(),
            drag: None,
            kind: None,
            updated: false,
        }
    }

    /// Shows `spec` instead. The same again changes nothing, so a tool
    /// can show its gizmo at every call without it flickering (it'd be
    /// drawn unhovered for a frame).
    pub(crate) fn show(&mut self, spec: Spec) {
        if spec != self.spec {
            self.spec = spec;
            self.updated = false;
        }
    }

    /// The user is dragging it: until they let go the pointer is the
    /// gizmo's, not the tool's.
    pub(crate) fn dragged(&self) -> bool {
        self.drag.is_some()
    }

    /// Sets it up for this frame's view, along the axes `shared` says (the
    /// shared orientation, if the tool shows it), else those asked for.
    fn configure(&mut self, ctx: &ToolContext<'_>, shared: Option<Orientation>) {
        let held = ctx.ui().input(|i| i.modifiers.command);
        // Known from the drag's first frame on, in which it doesn't move yet.
        let snap =
            (self.kind.and_then(|kind| self.spec.snaps[kind])).filter(|snap| snap.always || held);
        // One step for all three: only the one of the kind dragged is read.
        let step = snap.map_or(1.0, |snap| snap.step);
        self.gizmo.update_config(GizmoConfig {
            snapping: snap.is_some(),
            snap_angle: step,
            snap_distance: step,
            snap_scale: step,
            view_matrix: row_matrix(ctx.view().view),
            projection_matrix: row_matrix(ctx.view().proj),
            viewport: ctx.response().rect,
            modes: self.spec.modes,
            orientation: axes(shared, self.spec.orientation),
            pixels_per_point: ctx.ui().ctx().pixels_per_point(),
            // The size of the app's Move, Rotate and Scale tools' gizmo.
            visuals: GizmoVisuals {
                gizmo_size: 90.0,
                ..Default::default()
            },
            ..Default::default()
        });
    }

    /// Where it is now: as shown, or where the drag has taken it.
    fn current(&self) -> Transform {
        target(&self.drag.unwrap_or(self.spec.transform))
    }

    /// Feeds it the pointer, as the app's gizmo tools do. A drag can only
    /// begin while its tool `hears` the pointer; one under way goes on,
    /// as a tool's own drag does. Returns where a drag took it, if it
    /// moved, or that it ended (then it stays there).
    pub(crate) fn update(
        &mut self,
        ctx: &ToolContext<'_>,
        shared: Option<Orientation>,
        hears: bool,
    ) -> Option<Moved> {
        self.configure(ctx, shared);
        self.updated = true;
        let targets = [self.current()];
        if !(hears || self.dragged()) {
            self.gizmo.update(GizmoInteraction::default(), &targets);
            return None;
        }
        let (pressed, down) = ctx.ui().input(|i| {
            let p = &i.pointer;
            (p.primary_pressed() && !i.modifiers.alt, p.primary_down())
        });
        let result = gizmo::update(&mut self.gizmo, ctx, &targets);
        // A press over a handle (the gizmo is "focused" when the pointer is
        // over one) starts a drag: the same test the gizmo makes.
        if pressed && self.gizmo.is_focused() && self.drag.is_none() {
            self.drag = Some(self.spec.transform);
            self.kind = None;
        }
        let from = self.drag?;
        if let Some((result, _)) = &result {
            self.kind = Some(dragged_kind(result));
        }
        let (start, kind) = (self.spec.transform, self.kind);
        match result.as_ref().and_then(|(_, new)| from_target(&new[0])) {
            Some(now) if now != from => {
                self.drag = Some(now);
                Some(Moved {
                    transform: now,
                    start,
                    kind,
                    done: false,
                })
            }
            // Held still, or moved where it can't be.
            _ if down => None,
            _ => {
                self.drag = None;
                self.kind = None;
                self.spec.transform = from;
                Some(Moved {
                    transform: from,
                    start,
                    kind,
                    done: true,
                })
            }
        }
    }

    /// Draws it, over what the tool drew.
    pub(crate) fn draw(&mut self, ctx: &ToolContext<'_>, shared: Option<Orientation>) {
        if !std::mem::take(&mut self.updated) {
            // Shown since this frame's update: placed, but not hovered.
            self.configure(ctx, shared);
            let targets = [self.current()];
            self.gizmo.update(GizmoInteraction::default(), &targets);
        }
        gizmo::draw(&self.gizmo, ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gizmo(
        translation: (f32, f32, f32),
        rotation: (f32, f32, f32, f32),
        scale: (f32, f32, f32),
    ) -> GizmoTransform {
        GizmoTransform {
            translation,
            rotation,
            scale,
        }
    }

    #[test]
    fn a_gizmo_is_checked_and_its_rotation_normalized() {
        let ok = gizmo((1.0, 2.0, 3.0), (2.0, 0.0, 0.0, 0.0), (1.0, -2.0, 0.5));
        let spec = check(&ok).unwrap();
        assert_eq!(spec.transform.rotation, Quat::IDENTITY);
        assert_eq!(spec.transform.scale, Vec3::new(1.0, -2.0, 0.5));
        assert!(spec.modes.contains(GizmoMode::TranslateX));
        assert!(!spec.modes.contains(GizmoMode::RotateX));
        // w, x, y, z: a half turn around x.
        let turned = gizmo((0.0, 0.0, 0.0), (0.0, 1.0, 0.0, 0.0), (1.0, 1.0, 1.0));
        let rotation = check(&turned).unwrap().transform.rotation;
        assert_eq!(rotation, Quat::from_xyzw(1.0, 0.0, 0.0, 0.0));

        let (zero, one) = ((0.0, 0.0, 0.0), (1.0, 1.0, 1.0));
        let cases = [
            (
                gizmo((f32::NAN, 0.0, 0.0), (1.0, 0.0, 0.0, 0.0), one),
                "isn't one",
            ),
            (
                gizmo(zero, (f32::INFINITY, 0.0, 0.0, 0.0), one),
                "isn't one",
            ),
            (gizmo(zero, (0.0, 0.0, 0.0, 0.0), one), "zero rotation"),
            (
                gizmo(zero, (1.0, 0.0, 0.0, 0.0), (1.0, 0.0, 1.0)),
                "scaled to zero",
            ),
        ];
        for (bad, why) in cases {
            let e = check(&bad).unwrap_err();
            assert!(e.contains(why), "{e}");
        }
    }

    #[test]
    fn a_gizmo_follows_the_shared_orientation_where_its_tool_shows_it() {
        use Orientation::{Global, Local};
        assert_eq!(axes(None, Local), GizmoOrientation::Local);
        assert_eq!(axes(Some(Global), Local), GizmoOrientation::Global);
        assert_eq!(axes(Some(Local), Global), GizmoOrientation::Local);
    }

    #[test]
    fn orientations_are_named() {
        assert_eq!(orientation_named("local"), Ok(Orientation::Local));
        let e = orientation_named("sideways").unwrap_err();
        assert_eq!(e, "no orientation \"sideways\"");
    }

    #[test]
    fn handles_are_named() {
        let names = |n: &[&str]| n.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let modes = modes_named(&names(&["translate", "scale"])).unwrap();
        assert!(modes.contains(GizmoMode::TranslateX));
        assert!(modes.contains(GizmoMode::ScaleUniform));
        assert!(!modes.contains(GizmoMode::RotateX));
        assert!(modes_named(&[]).unwrap_err().contains("no handles"));
        assert!(modes_named(&names(&["spin"])).is_err());
    }

    #[test]
    fn a_snap_is_checked() {
        let (kind, snap) = snap_named("rotate", 0.25, true).unwrap();
        assert_eq!(HANDLES[kind].0, "rotate");
        assert_eq!((snap.step, snap.always), (0.25, true));
        for (name, step, why) in [
            ("spin", 1.0, "no gizmo handles \"spin\""),
            ("translate", 0.0, "a step of 0 (above 0 expected)"),
            ("scale", f32::NAN, "a step of NaN (above 0 expected)"),
            ("rotate", 1e-6, "a step of 0.000001 radians (0.001 or more)"),
        ] {
            assert_eq!(snap_named(name, step, false).unwrap_err(), why);
        }
    }

    #[test]
    fn transforms_go_to_the_gizmo_and_back() {
        let t = Trs {
            translation: Vec3::new(1.0, -2.0, 3.0),
            rotation: Quat::from_rotation_y(0.7),
            scale: Vec3::new(0.5, 2.0, 3.0),
        };
        let back = from_target(&target(&t)).unwrap();
        assert!(back.translation.abs_diff_eq(t.translation, 1e-6));
        assert!(back.rotation.abs_diff_eq(t.rotation, 1e-6));
        assert!(back.scale.abs_diff_eq(t.scale, 1e-6));
        // A drag that flattened it is ignored.
        let flat = Trs {
            scale: Vec3::new(1.0, 0.0, 1.0),
            ..t
        };
        assert_eq!(from_target(&target(&flat)), None);
        assert_eq!(trs(&plugin_transform(&t)), t);
    }
}
