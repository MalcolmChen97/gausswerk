//! A test helper for edits: [`assert_edit_undoes`] checks that undoing the
//! commands an edit makes really brings back the document, that redoing them
//! gives the same result, and that both mark what they change as dirty for
//! the renderer.
//!
//! The app can't check this while it runs (it would mean copying the document
//! around every edit), and a mistake is easy to miss by hand: an undo that
//! leaves one splat's color changed, or a redo that reuses state cached by the
//! first apply. Every kind of edit should have a test that runs it through
//! here:
//!
//! ```
//! use gw_core::{Document, Edit, SelectionMode, SplatCloud, Splats, assert_edit_undoes};
//! # let mut cloud = SplatCloud::with_capacity(1, 0);
//! # cloud.positions.push([0.0; 3]);
//! # cloud.scales.push([0.0; 3]);
//! # cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
//! # cloud.opacities.push(0.0);
//! # cloud.sh_dc.push([0.0; 3]);
//! let mut doc = Document::new(cloud, "scan");
//! let select = Edit::Select {
//!     splats: Splats::All,
//!     mode: SelectionMode::Set,
//! };
//! assert_eq!(assert_edit_undoes(&mut doc, select), Ok(true));
//! ```

use std::collections::HashMap;
use std::fmt::Debug;

use crate::faces::{FaceFlag, PlacedPrimitive};
use crate::plugin_data::PluginData;
use crate::{Command, Dirty, Document, Edit, EditError, Layer, SplatCloud, SplatState};

/// Applies `command` to `doc`, then undoes and redoes it twice, and panics
/// with what differs if:
///
/// - an undo doesn't bring back the document as it was before the apply,
/// - a redo doesn't give the same document as the first apply,
/// - any of those steps changes a splat without marking it in
///   [`Document::dirty`] (data in `dirty.splats`; state flags and layer ids in
///   `dirty.state`), so the renderer would keep showing the old one.
///
/// Splat data compares with a small tolerance (a transform is undone by
/// applying its inverse, which rounds; a rotation `q` and `-q` count as the
/// same); everything else compares exactly. `dirty`, `revision` and `id` are
/// left out. `doc` is left as after the last redo, as the undo history would
/// leave it.
///
/// Meant for tests: it copies the whole document a few times.
#[track_caller] // a panic reports the caller's line, not this function's
#[cfg(test)]
pub fn assert_undoes(doc: &mut Document, mut command: impl Command) {
    let before = Snapshot::of(doc);
    doc.take_dirty();
    command.apply(doc);
    undoes(doc, &mut command, &before);
}

/// Applies `edit` as [`History::apply`](crate::History::apply) does, then
/// undoes and redoes the commands it makes twice, and panics with what
/// differs if:
///
/// - an undo doesn't bring back the document as it was before the apply,
/// - a redo doesn't give the same document as the first apply,
/// - any of those steps changes a splat without marking it in
///   [`Document::dirty`] (data in `dirty.splats`; state flags and layer ids in
///   `dirty.state`), so the renderer would keep showing the old one.
///
/// Splat data compares with a small tolerance (a transform is undone by
/// applying its inverse, which rounds; a rotation `q` and `-q` count as the
/// same); everything else compares exactly. `dirty`, `revision` and `id` are
/// left out. `doc` is left as after the last redo, as the undo history would
/// leave it.
///
/// Meant for tests: it copies the whole document a few times. Returns `Ok(true)` if they change
/// something, `Ok(false)` if there are none, and the error if `edit` can't
/// be applied; in those last two cases it checks that `doc` is as it was.
#[track_caller]
pub fn assert_edit_undoes(doc: &mut Document, edit: Edit) -> Result<bool, EditError> {
    let before = Snapshot::of(doc);
    let shown = format!("{edit:?}");
    doc.take_dirty();
    match crate::edit::apply(doc, "Edit", edit) {
        Ok(Some(mut command)) => {
            undoes(doc, &mut *command, &before);
            Ok(true)
        }
        made => {
            if let Err(e) = before.compare(&Snapshot::of(doc)) {
                let shown: String = shown.chars().take(300).collect();
                panic!("edit {shown}: made nothing, yet changed the document: {e}");
            }
            made.map(|_| false)
        }
    }
}

/// Checks `command`, just applied to `doc`, which was `before` then.
#[track_caller]
fn undoes(doc: &mut Document, command: &mut dyn Command, before: &Snapshot) {
    let name = command.name().to_owned();
    let fail = |step: &str, problem: String| -> ! {
        panic!("command \"{name}\": {step}: {problem}");
    };
    let after = Snapshot::of(doc);
    if let Err(e) = unmarked(before, &after, doc.dirty()) {
        fail("apply", e);
    }
    for round in ["first", "second"] {
        doc.take_dirty();
        command.revert(doc);
        let reverted = Snapshot::of(doc);
        if let Err(e) = before.compare(&reverted) {
            fail(
                &format!("{round} undo"),
                format!("{e} (before apply → after undo)"),
            );
        }
        if let Err(e) = unmarked(&after, &reverted, doc.dirty()) {
            fail(&format!("{round} undo"), e);
        }

        doc.take_dirty();
        command.apply(doc);
        let redone = Snapshot::of(doc);
        if let Err(e) = after.compare(&redone) {
            fail(
                &format!("{round} redo"),
                format!("{e} (after apply → after redo)"),
            );
        }
        if let Err(e) = unmarked(&reverted, &redone, doc.dirty()) {
            fail(&format!("{round} redo"), e);
        }
    }
}

/// The parts of a document a command may change.
struct Snapshot {
    splats: SplatCloud,
    state: Vec<SplatState>,
    layer_of: Vec<u16>,
    layers: Vec<Layer>,
    layer_order: Vec<usize>,
    /// Each placed primitive's flagged triangles, by flag, without trailing
    /// zero words: a set with no triangles is the same as none.
    faces: HashMap<(PlacedPrimitive, usize), Vec<u32>>,
    active_layer: usize,
    units_per_meter: Option<f32>,
    plugin_data: PluginData,
    measurements: Vec<crate::measure::Measurement>,
    views: Vec<crate::saved_view::SavedView>,
    paths: Vec<crate::camera_path::CameraPath>,
    lighting: crate::lighting::LightingSettings,
    environment: Option<crate::mesh::Id>,
}

impl Snapshot {
    fn of(doc: &Document) -> Self {
        let mut faces = HashMap::new();
        for (index, flag) in [FaceFlag::Selected, FaceFlag::Hidden, FaceFlag::Locked]
            .into_iter()
            .enumerate()
        {
            for (key, bits) in doc.faces().get(flag).iter() {
                let mut words = bits.words.clone();
                while words.last() == Some(&0) {
                    words.pop();
                }
                if !words.is_empty() {
                    faces.insert((*key, index), words);
                }
            }
        }
        Self {
            splats: doc.splats().clone(),
            state: doc.states().to_vec(),
            layer_of: doc.layer_of().to_vec(),
            layers: doc.layers().to_vec(),
            layer_order: doc.layer_order().to_vec(),
            faces,
            active_layer: doc.active_layer(),
            units_per_meter: doc.units_per_meter(),
            plugin_data: doc.plugin_data().clone(),
            measurements: doc.measurements().to_vec(),
            views: doc.views().to_vec(),
            paths: doc.paths().to_vec(),
            lighting: doc.lighting().clone(),
            environment: doc.environment().map(|e| e.id),
        }
    }

    /// `Err` with the first difference found.
    fn compare(&self, other: &Self) -> Result<(), String> {
        let (a, b) = (&self.splats, &other.splats);
        if a.sh_rest_count != b.sh_rest_count {
            return Err(format!(
                "SH floats per splat differ: {} vs {}",
                a.sh_rest_count, b.sh_rest_count
            ));
        }
        slices("positions", &a.positions, &b.positions, |x, y| {
            close_all(x, y)
        })?;
        slices("scales", &a.scales, &b.scales, close_all)?;
        slices("rotations", &a.rotations, &b.rotations, |x, y| {
            close_all(x, y) || close_all(x, &y.map(|v| -v))
        })?;
        slices("opacities", &a.opacities, &b.opacities, |x, y| {
            close(*x, *y)
        })?;
        slices("SH DC", &a.sh_dc, &b.sh_dc, close_all)?;
        slices("SH rest", &a.sh_rest, &b.sh_rest, |x, y| close(*x, *y))?;
        match (&a.filter_3d, &b.filter_3d) {
            (Some(x), Some(y)) => slices("3D filter", x, y, |x, y| close(*x, *y))?,
            (None, None) => {}
            (x, y) => {
                return Err(format!(
                    "3D filter differs: {} vs {}",
                    presence(x.is_some()),
                    presence(y.is_some())
                ));
            }
        }
        slices("state", &self.state, &other.state, |x, y| x == y)?;
        slices("layer ids", &self.layer_of, &other.layer_of, |x, y| x == y)?;
        slices("layers", &self.layers, &other.layers, |x, y| x == y)?;
        same("layer order", &self.layer_order, &other.layer_order)?;
        same("active layer", &self.active_layer, &other.active_layer)?;
        same(
            "units per meter",
            &self.units_per_meter,
            &other.units_per_meter,
        )?;
        same("plugin data", &self.plugin_data, &other.plugin_data)?;
        same("measurements", &self.measurements, &other.measurements)?;
        same("views", &self.views, &other.views)?;
        same("paths", &self.paths, &other.paths)?;
        same("lighting", &self.lighting, &other.lighting)?;
        same("environment", &self.environment, &other.environment)?;
        if self.faces != other.faces {
            let key = self
                .faces
                .iter()
                .find(|(k, v)| other.faces.get(*k) != Some(*v))
                .or_else(|| {
                    other
                        .faces
                        .iter()
                        .find(|(k, _)| !self.faces.contains_key(*k))
                })
                .map(|(k, _)| k);
            return Err(format!("mesh face flags differ (at {key:?})"));
        }
        Ok(())
    }
}

fn presence(some: bool) -> &'static str {
    if some { "present" } else { "absent" }
}

/// Equal up to rounding: relative to the values, or absolute below 1.
fn close(a: f32, b: f32) -> bool {
    a == b || (a.is_nan() && b.is_nan()) || (a - b).abs() <= 1e-4 * a.abs().max(b.abs()).max(1.0)
}

fn close_all<const N: usize>(a: &[f32; N], b: &[f32; N]) -> bool {
    a.iter().zip(b).all(|(&x, &y)| close(x, y))
}

fn same<T: PartialEq + Debug>(what: &str, a: &T, b: &T) -> Result<(), String> {
    if a == b {
        Ok(())
    } else {
        Err(format!("{what} differs: {a:?} vs {b:?}"))
    }
}

fn slices<T: Debug>(
    what: &str,
    a: &[T],
    b: &[T],
    eq: impl Fn(&T, &T) -> bool,
) -> Result<(), String> {
    if a.len() != b.len() {
        return Err(format!("{what}: {} entries vs {}", a.len(), b.len()));
    }
    match a.iter().zip(b).position(|(x, y)| !eq(x, y)) {
        None => Ok(()),
        Some(i) => Err(format!("{what}[{i}] differs: {:?} vs {:?}", a[i], b[i])),
    }
}

/// `Err` naming the first splat that changed from `old` to `new` without
/// being marked in `dirty`. Splats added since `old` must be marked too.
fn unmarked(old: &Snapshot, new: &Snapshot, dirty: &Dirty) -> Result<(), String> {
    let (a, b) = (&old.splats, &new.splats);
    let n = b.len();
    // A changed SH layout changes every splat's SH.
    let sh_layout_changed = a.sh_rest_count != b.sh_rest_count;
    for i in 0..n {
        let added = i >= a.len();
        let data_changed = added
            || sh_layout_changed
            || bits(&a.positions[i]) != bits(&b.positions[i])
            || bits(&a.scales[i]) != bits(&b.scales[i])
            || bits(&a.rotations[i]) != bits(&b.rotations[i])
            || a.opacities[i].to_bits() != b.opacities[i].to_bits()
            || bits(&a.sh_dc[i]) != bits(&b.sh_dc[i])
            || {
                let k = b.sh_rest_count;
                bits(&a.sh_rest[i * k..(i + 1) * k]) != bits(&b.sh_rest[i * k..(i + 1) * k])
            }
            // A missing Mip-Splatting filter is the same as a zero one.
            || {
                let filter = |c: &SplatCloud| c.filter_3d.as_ref().map_or(0.0, |f| f[i]);
                filter(a).to_bits() != filter(b).to_bits()
            };
        if data_changed && !dirty.splats.contains(i) {
            return Err(format!(
                "splat {i}'s data changed but it isn't marked in dirty.splats"
            ));
        }
        let state_changed =
            added || old.state[i] != new.state[i] || old.layer_of[i] != new.layer_of[i];
        if state_changed && !dirty.state.contains(i) {
            return Err(format!(
                "splat {i}'s state or layer changed but it isn't marked in dirty.state"
            ));
        }
    }
    Ok(())
}

/// The bytes of some floats, so NaNs compare equal to themselves.
fn bits(floats: &[f32]) -> &[u8] {
    bytemuck::cast_slice(floats)
}

#[cfg(test)]
mod tests {
    use glam::{Mat4, Quat, Vec3};

    use super::*;
    use crate::plugin_data::{DataOwner, SetPluginData};
    use crate::scene_setup::SetUnits;
    use crate::{AddLayer, MergeLayer, RemoveLayer, Touch};
    use crate::{SelectionChange, transform_command};

    fn cloud(n: usize) -> SplatCloud {
        let mut c = SplatCloud::with_capacity(n, 9);
        for i in 0..n {
            let f = i as f32;
            c.positions.push([f, 0.5 * f, -f]);
            c.scales.push([0.1f32.ln(), 0.2f32.ln(), 0.05f32.ln()]);
            c.rotations.push([1.0, 0.0, 0.0, 0.0]);
            c.opacities.push(1.0);
            c.sh_dc.push([0.3, -0.2, 0.5]);
            c.sh_rest.extend((0..9).map(|k| k as f32 * 0.1));
        }
        c
    }

    /// 3000 splats (three dirty chunks), half of them selected.
    fn doc() -> Document {
        let mut doc = Document::new(cloud(3000), "scan");
        for (i, s) in doc.edit_states(Touch::All).iter_mut().enumerate() {
            s.set(SplatState::SELECTED, i % 2 == 0);
        }
        doc
    }

    /// Runs `setup` on a fresh [`doc`], then checks the command `make` builds
    /// from it. (Building it first matters: `assert_undoes(&mut d, make(&d))`
    /// doesn't compile, as the `&mut d` borrow starts before `make(&d)` runs.)
    fn check<C: Command>(setup: impl FnOnce(&mut Document), make: impl FnOnce(&Document) -> C) {
        let mut d = doc();
        setup(&mut d);
        let command = make(&d);
        assert_undoes(&mut d, command);
    }

    fn apply(mut command: impl Command) -> impl FnOnce(&mut Document) {
        move |d| command.apply(d)
    }

    #[test]
    fn built_in_commands_undo_cleanly() {
        let none = |_: &mut Document| {};
        check(none, |d| SelectionChange::invert(d).unwrap());

        let move_rotate_scale = Mat4::from_scale_rotation_translation(
            Vec3::new(2.0, 2.0, 2.0),
            Quat::from_rotation_y(0.7),
            Vec3::new(1.0, -3.0, 0.5),
        );
        // The selection's splats, then (nothing selected) the active layer.
        check(none, |d| {
            transform_command(d, move_rotate_scale, "Move").unwrap()
        });
        check(
            |d| SelectionChange::select_none(d).unwrap().apply(d),
            |d| transform_command(d, move_rotate_scale, "Move").unwrap(),
        );

        let more = |n| AddLayer::new("more", cloud(n), Layer::new("more"), false);
        check(none, |_| {
            AddLayer::new("more", cloud(1500), Layer::new("more"), true)
        });
        check(apply(more(1500)), |d| MergeLayer::new(d, 1, 0).unwrap());
        check(apply(more(10)), |_| RemoveLayer::new(1));

        check(none, |_| SetUnits {
            old: None,
            new: Some(2.5),
        });
        check(none, |d| {
            SetPluginData::new("Note", d, DataOwner::Document, "note", Some("hi".into())).unwrap()
        });
    }

    /// A command whose undo forgets one splat.
    struct LeakyTint;

    impl Command for LeakyTint {
        fn name(&self) -> &str {
            "Leaky Tint"
        }
        fn apply(&mut self, doc: &mut Document) {
            for c in doc.edit_splats(Touch::All).splats.sh_dc.iter_mut() {
                c[0] += 1.0;
            }
        }
        fn revert(&mut self, doc: &mut Document) {
            for c in doc.edit_splats(Touch::All).splats.sh_dc.iter_mut().skip(1) {
                c[0] -= 1.0;
            }
        }
    }

    #[test]
    #[should_panic(expected = "first undo: SH DC[0] differs")]
    fn an_incomplete_undo_is_caught() {
        assert_undoes(&mut doc(), LeakyTint);
    }

    /// A command that changes other splats than those it says it does (no
    /// command can forget to say, but it can say the wrong ones).
    struct Unmarked;

    impl Command for Unmarked {
        fn name(&self) -> &str {
            "Unmarked"
        }
        fn apply(&mut self, doc: &mut Document) {
            doc.edit_splats(&[0]).splats.opacities[2500] += 1.0;
        }
        fn revert(&mut self, doc: &mut Document) {
            doc.edit_splats(&[0]).splats.opacities[2500] -= 1.0;
        }
    }

    #[test]
    #[should_panic(expected = "apply: splat 2500's data changed but it isn't marked")]
    fn an_unmarked_change_is_caught() {
        assert_undoes(&mut doc(), Unmarked);
    }

    /// A command that caches what it changed on first apply, then gets
    /// redo wrong by caching again from the already-changed document.
    struct BadRedo {
        old: Option<Vec<SplatState>>,
    }

    impl Command for BadRedo {
        fn name(&self) -> &str {
            "Bad Redo"
        }
        fn apply(&mut self, doc: &mut Document) {
            // Wrong: on redo `old` is already set, and it selects nothing more.
            if self.old.is_none() {
                self.old = Some(doc.states().to_vec());
                for s in doc.edit_states(Touch::All) {
                    s.set(SplatState::SELECTED, true);
                }
            }
        }
        fn revert(&mut self, doc: &mut Document) {
            doc.edit_states(Touch::All)
                .copy_from_slice(self.old.as_ref().unwrap());
        }
    }

    #[test]
    #[should_panic(expected = "first redo: state[1] differs")]
    fn a_wrong_redo_is_caught() {
        assert_undoes(&mut doc(), BadRedo { old: None });
    }
}
