use std::sync::Arc;

use gw_plugin_api::glam::{Quat, Vec3};
use gw_plugin_api::gw_core::mesh::{Mesh, MeshScene, Primitive};
use gw_plugin_api::gw_core::paint::Paint;
use gw_plugin_api::gw_core::{
    Document, SelectionMode, SplatCloud, SplatState, SplatValues, StateChange as Change,
    assert_edit_undoes,
};

use super::state::EDITS_OR_FILTER;
use super::*;

fn splats(n: usize) -> Splats {
    Splats {
        positions: vec![0.0; 3 * n],
        scales: vec![0.0; 3 * n],
        rotations: [2.0, 0.0, 0.0, 0.0].repeat(n),
        opacities: vec![0.0; n],
        colors: vec![0.0; 3 * n],
        sh_rest: Vec::new(),
    }
}

fn document(n: usize) -> Document {
    let mut cloud = SplatCloud::with_capacity(n, 0);
    for i in 0..n {
        cloud.positions.push([i as f32, 0.0, 0.0]);
        cloud.scales.push([0.0; 3]);
        cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
        cloud.opacities.push(0.0);
        cloud.sh_dc.push([0.0; 3]);
    }
    Document::new(cloud, "test")
}

/// A turned lattice around splats 0 to 9 of [`document`], a corner
/// moved.
fn bent_lattice() -> Lattice {
    let mut lattice = Lattice::around(
        Vec3::new(0.0, -1.0, -1.0),
        Vec3::new(9.0, 1.0, 1.0),
        Quat::from_rotation_z(0.25),
        [3, 2, 2],
        Interpolation::Linear,
    );
    lattice.points[0] += Vec3::Y;
    lattice
}

fn labeled(label: &str, edit: Edit) -> Labeled {
    Labeled {
        label: label.into(),
        edit,
        replaces: None,
        joins: false,
    }
}

#[test]
fn values_are_checked_and_rotations_normalized() {
    let values = checked(splats(2), 2, 0, true).unwrap();
    assert_eq!(values.rotations.unwrap()[1], [1.0, 0.0, 0.0, 0.0]);
    let nan = Splats {
        opacities: vec![0.0, f32::NAN],
        ..splats(2)
    };
    assert!(checked(nan, 2, 0, true).unwrap_err().contains("finite"));
    let zero = Splats {
        rotations: vec![0.0; 8],
        ..splats(2)
    };
    assert!(checked(zero, 2, 0, true).unwrap_err().contains("zero"));
    // Kept lists may be empty, unless every one must be there.
    let some = Splats {
        positions: Vec::new(),
        ..splats(2)
    };
    assert!(
        checked(some.clone(), 2, 0, false)
            .unwrap()
            .positions
            .is_none()
    );
    assert!(checked(some, 2, 0, true).is_err());
    let rest = Splats {
        sh_rest: vec![0.0; 9],
        ..splats(2)
    };
    assert!(checked(rest, 2, 9, false).unwrap_err().contains("(9 each)"));
}

#[test]
fn indices_past_the_end_are_left_out_with_their_values() {
    let values = SplatValues {
        opacities: Some(vec![1.0, 2.0, 3.0]),
        sh_rest: Some((0..27).map(|k| k as f32).collect()),
        sh_rest_count: 9,
        ..SplatValues::default()
    };
    let (indices, values) = rows_within(vec![4, 9, 2], values, 5);
    assert_eq!(indices, [4, 2]);
    assert_eq!(values.opacities.unwrap(), [1.0, 3.0]);
    let rest = values.sh_rest.unwrap();
    assert_eq!(rest.len(), 18);
    assert_eq!(rest[9], 18.0, "the third splat's row");
    assert_eq!(within(vec![0, 7, 3], 4), [0, 3]);
}

#[test]
fn an_edit_no_document_could_take_is_refused_when_its_asked_for() {
    let mut state = EditState::open_with(usize::MAX);
    let merge = |members: Vec<u32>| Edit::MergeSplats {
        splats: members,
        sizes: vec![2, 1],
        weights: vec![1.0; 3],
        merged: into_cloud(checked(splats(2), 2, 0, true).unwrap(), 2),
    };
    let twice = state.push("Merge".into(), merge(vec![0, 1, 0]));
    assert_eq!(twice, Err("a splat can be in one group only".into()));
    assert_eq!(state.push("Merge".into(), merge(vec![0, 1, 2])), Ok(()));
}

#[test]
fn edits_past_the_room_are_refused_and_a_cancelled_step_gives_its_back() {
    let select = || Edit::Select {
        splats: Which::Indices(vec![0; 10]),
        mode: SelectionMode::Set,
    };
    // Room for one: 10 indices of 4 bytes and the label.
    let mut state = EditState::open_with(50);
    let step = state.open_step("Step".into()).unwrap();
    assert_eq!(state.push("Select".into(), select()), Ok(()));
    assert!(state.push("Select".into(), select()).is_err());
    state.cancel_step(step).unwrap();
    assert_eq!(state.push("Select".into(), select()), Ok(()));
}

#[test]
fn a_calls_edits_are_one_step_named_by_its_one_edit_or_the_call() {
    let hide = || {
        labeled(
            "Hide",
            Edit::SetStates {
                splats: Which::Indices(vec![0]),
                change: Change::Hide,
            },
        )
    };
    let select = || {
        labeled(
            "Select",
            Edit::Select {
                splats: Which::Indices(vec![0, 1, 3]),
                mode: SelectionMode::Add,
            },
        )
    };
    let one = outcome("Tool", Vec::new(), vec![hide()]);
    assert_eq!(one.edit, Some(hide()));
    let both = outcome("Tool", Vec::new(), vec![hide(), select()])
        .edit
        .unwrap();
    assert_eq!(both.label, "Tool");
    assert_eq!(both.edit, Edit::Batch(vec![hide().edit, select().edit]));
}

/// The edits `editing` makes undo and redo cleanly, as every edit does.
#[test]
fn edits_undo_cleanly() {
    let doc = || {
        let mut doc = document(3000);
        doc.set_flags(&[1], SplatState::LOCKED, true);
        doc.set_flags(&[2500], SplatState::SELECTED, true);
        doc
    };
    let n = 3000;
    let set = Splats {
        positions: (0..3 * n).map(|k| k as f32 * 0.5).collect(),
        opacities: vec![2.0; n],
        ..splats(n)
    };
    let values = checked(set, n, 0, false).unwrap();
    let add = Splats {
        sh_rest: vec![0.5; 1200 * 9],
        ..splats(1200)
    };
    let edits = [
        Edit::SetStates {
            splats: Which::Indices((0..3000).collect()),
            change: Change::Hide,
        },
        Edit::SetSplats {
            splats: (0..3000).collect(),
            values,
        },
        Edit::AddLayer {
            name: "more".into(),
            content: NewLayer::Splats(into_cloud(checked(add, 1200, 9, true).unwrap(), 1200)),
            settings: Vec::new(),
            select: true,
        },
        Edit::ChangeLayer {
            layer: 0,
            change: LayerChange::Visible(false),
        },
        Edit::SetPluginData {
            key: "test/k".into(),
            layer: Some(0),
            value: Some("v".into()),
        },
        Edit::Paint {
            splats: (0..3000).collect(),
            weights: vec![0.5; 3000],
            paint: Paint::default(),
        },
        Edit::Deform {
            lattice: bent_lattice(),
        },
        Edit::Select {
            splats: Which::Unselected,
            mode: SelectionMode::Set,
        },
        Edit::SetStates {
            splats: Which::Mask(vec![u32::MAX; 3000 / 32]),
            change: Change::Delete,
        },
    ];
    for edit in edits {
        assert_eq!(assert_edit_undoes(&mut doc(), edit), Ok(true));
    }
}

/// A call's layer settings with one label in a row are one undo step, a
/// change per part and layer; another label, another edit between them and a
/// step's start begin a new one.
#[test]
fn layer_settings_in_a_row_are_one_step() {
    let relit = |layer, on| Edit::ChangeLayer {
        layer,
        change: LayerChange::Relit(on),
    };
    let baked = Edit::ChangeLayer {
        layer: 0,
        change: LayerChange::LightBaked(true),
    };
    let mut state = EditState::open_with(1 << 20);
    let set = |state: &mut EditState, label: &str, edit: &Edit| {
        let Edit::ChangeLayer { layer, change } = edit.clone() else {
            panic!("a layer's setting");
        };
        state.push_layer_setting(label.into(), layer, change)
    };
    set(&mut state, "Look", &relit(0, false)).unwrap();
    set(&mut state, "Look", &relit(0, true)).unwrap();
    assert_eq!(state.edits, [labeled("Look", relit(0, true))]);
    set(&mut state, "Look", &baked).unwrap();
    set(&mut state, "Look", &relit(1, true)).unwrap();
    set(&mut state, "Look", &relit(0, false)).unwrap();
    let look = Edit::Batch(vec![relit(0, false), baked.clone(), relit(1, true)]);
    assert_eq!(state.edits, [labeled("Look", look)]);

    set(&mut state, "Other", &baked).unwrap();
    state
        .push("Other".into(), Edit::RemoveLayer { layer: 1 })
        .unwrap();
    set(&mut state, "Other", &baked).unwrap();
    assert_eq!(state.edits.len(), 4);

    state.open_step("Step".into()).unwrap();
    set(&mut state, "Other", &relit(0, true)).unwrap();
    assert_eq!(state.edits.len(), 5);
    let too_dark = LayerChange::CapturedLight(0.0);
    let refused = state.push_layer_setting("Other".into(), 0, too_dark);
    assert!(refused.is_err());
    assert_eq!(state.edits.len(), 5);
}

/// A preview's edits aren't made, one that can't be shown is refused when
/// it's asked for, and cancelling it leaves the call's last.
#[test]
fn a_previews_edits_are_kept_apart_from_those_made() {
    let mut state = EditState::open_with(usize::MAX);
    assert!(state.open_preview(None).is_err(), "not in this call");
    state.may_preview = true;
    let hide = |layer| Edit::ChangeLayer {
        layer,
        change: LayerChange::Visible(false),
    };
    let doc = document(2);
    crate::host::DOCUMENT.set(&doc, || {
        state.push("Lock".into(), lock(0)).unwrap();
        state.open_preview(None).unwrap();
        assert!(state.open_step("Inside".into()).is_err());
        state.push("Hide".into(), hide(0)).unwrap();
        assert!(state.push("Lock".into(), lock(1)).is_err());
        assert!(state.push("Hide".into(), hide(1)).is_err(), "no such layer");
        assert!(state.check_made("commit-transform").is_err());
        state.close_step();
        assert_eq!(state.check_made("commit-transform"), Ok(()));
        let cancelled = state.open_preview(None).unwrap();
        state.cancel_step(cancelled).unwrap();
    });
    assert_eq!(state.edits, [labeled("Lock", lock(0))]);
    let shown = Shown {
        what: What::Edits(vec![hide(0)]),
        replaces: None,
    };
    assert_eq!(state.preview, Some(shown));
}

/// A `select-by-filter` asked for in a preview is that preview, which then
/// takes no edits, and isn't made.
#[test]
fn a_filter_in_a_preview_is_the_preview() {
    let filter = |state: &mut EditState| {
        let shader = Shader {
            source: "s".repeat(20),
            params: Vec::new(),
        };
        state.push_filter(shader, SelectionMode::Add, "Filter".into())
    };
    let doc = document(2);
    let hide = Edit::ChangeLayer {
        layer: 0,
        change: LayerChange::Visible(false),
    };
    crate::host::DOCUMENT.set(&doc, || {
        // Room for one filter and its label.
        let mut state = EditState::open_with(30);
        state.may_preview = true;
        let cancelled = state.open_preview(None).unwrap();
        filter(&mut state).unwrap();
        state.cancel_step(cancelled).unwrap();
        assert_eq!(state.preview, None);

        state.open_preview(Some(7)).unwrap();
        filter(&mut state).unwrap();
        let refused = Err(EDITS_OR_FILTER.to_owned());
        assert_eq!(filter(&mut state), refused);
        assert_eq!(state.push("Hide".into(), hide.clone()), refused);
        state.close_step();
        assert!(state.edits.is_empty() && state.actions().is_empty());
        let shown = state.preview.take().expect("a preview");
        assert_eq!(shown.replaces, Some(7));
        let What::Filter(shown) = shown.what else {
            panic!("a filter, not {shown:?}");
        };
        assert_eq!((shown.mode, &*shown.label), (SelectionMode::Add, "Filter"));

        let mut state = EditState::open_with(usize::MAX);
        state.may_preview = true;
        state.open_preview(None).unwrap();
        state.push("Hide".into(), hide.clone()).unwrap();
        assert_eq!(filter(&mut state), refused);
    });
}

/// A `replace-step` keeps its key, also when it has no edits (it takes back
/// the last one) or is made one with others.
#[test]
fn a_replaced_step_keeps_its_key() {
    let mut state = EditState::open_with(usize::MAX);
    state.replace_step(7, "Lock".into()).unwrap();
    assert!(state.open_step("Inside".into()).is_err());
    assert!(state.check_made("commit-transform").is_err());
    state.push("Part".into(), lock(0)).unwrap();
    state.close_step();
    state.replace_step(8, "Nothing".into()).unwrap();
    state.close_step();
    let cancelled = state.replace_step(9, "Cancelled".into()).unwrap();
    state.push("Part".into(), lock(1)).unwrap();
    state.cancel_step(cancelled).unwrap();
    let replacing = |label: &str, edit, key| Labeled {
        replaces: Some(key),
        ..labeled(label, edit)
    };
    let made = [
        replacing("Lock", lock(0), 7),
        replacing("Nothing", Edit::Batch(Vec::new()), 8),
    ];
    assert_eq!(state.edits, made);

    let one = together(
        "Both",
        vec![labeled("First", lock(1)), replacing("Lock", lock(0), 7)],
    );
    let both = Edit::Batch(vec![lock(1), lock(0)]);
    assert_eq!(one, Some(replacing("Both", both, 7)));
}

/// A `select-by-filter` asked for in a `replace-step` is that step, which
/// then takes no edits; cancelled, it isn't asked for.
#[test]
fn a_filter_in_a_replaced_step_is_the_step() {
    let filter = |state: &mut EditState| {
        let shader = Shader {
            source: "s".repeat(20),
            params: Vec::new(),
        };
        state.push_filter(shader, SelectionMode::Add, "Filter".into())
    };
    // Room for one filter and its label.
    let mut state = EditState::open_with(30);
    let cancelled = state.replace_step(7, "Step".into()).unwrap();
    filter(&mut state).unwrap();
    assert_eq!(filter(&mut state), Err(EDITS_OR_FILTER.into()));
    assert_eq!(
        state.push("Lock".into(), lock(0)),
        Err(EDITS_OR_FILTER.into())
    );
    state.cancel_step(cancelled).unwrap();
    assert!(state.actions().is_empty());

    state.replace_step(7, "Step".into()).unwrap();
    filter(&mut state).unwrap();
    state.close_step();
    assert!(state.edits.is_empty());
    let asked = state.actions();
    let [
        Action::SelectByFilter {
            label, replaces, ..
        },
    ] = asked
    else {
        panic!("one filter, not {asked:?}");
    };
    assert_eq!((label.as_str(), *replaces), ("Step", Some(7)));

    let mut state = EditState::open_with(usize::MAX);
    state.replace_step(7, "Step".into()).unwrap();
    state.push("Lock".into(), lock(0)).unwrap();
    assert_eq!(filter(&mut state), Err(EDITS_OR_FILTER.into()));
}

fn lock(splat: u32) -> Edit {
    Edit::SetStates {
        splats: Which::Indices(vec![splat]),
        change: Change::Lock,
    }
}

#[test]
fn a_crops_volumes_are_checked() {
    let (at, still, half) = ((0.0, 1.0, 0.0), (2.0, 0.0, 0.0, 0.0), (1.0, 2.0, 3.0));
    let volume = crop::volume("box", at, still, half).unwrap();
    assert_eq!(volume.volume.rotation, Quat::IDENTITY);
    assert!(volume.enabled && !volume.cut);
    let refused = |shape, half| crop::volume(shape, at, still, half).unwrap_err();
    assert_eq!(refused("cone", half), "no crop shape `cone`");
    assert!(refused("box", (1.0, 0.0, 1.0)).contains("scale of zero"));
    assert!(refused("box", (f32::NAN, 1.0, 1.0)).contains("finite"));
}

/// A scene of a triangle that two nodes show.
fn triangle_twice() -> MeshScene {
    let corners = vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
    let primitive = Primitive::new(corners, None, vec![0, 1, 2], Arc::default());
    let mut scene = MeshScene::single(Mesh::new("tri", vec![primitive]));
    scene.nodes.push(scene.nodes[0].clone());
    scene
}

/// What two nodes share counts once against the room, and the layer's crop
/// and name count too.
#[test]
fn a_new_layer_of_meshes_counts_what_it_holds() {
    let add = |scene| Edit::AddLayer {
        name: "mesh".into(),
        content: NewLayer::Mesh(scene),
        settings: Vec::new(),
        select: true,
    };
    // Three positions and normals, three indices, the name and the label.
    let held = 3 * 12 * 2 + 3 * 4 + 4 + 3;
    let push = |room| EditState::open_with(room).push("Add".into(), add(triangle_twice()));
    assert_eq!(push(held), Ok(()));
    assert!(push(held - 1).is_err());
    assert_eq!(
        assert_edit_undoes(&mut document(2), add(triangle_twice())),
        Ok(true)
    );
}
