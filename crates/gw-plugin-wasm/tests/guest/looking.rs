//! What the app says of the scene besides the document: where the camera
//! looks, what transforms act on, and the splats' colors as shown.

use gw_plugin_api::gw_core::encoding::{sh_dc_to_rgb, sigmoid};
use gw_plugin_api::gw_core::{ColorAdjust, Edit};

use super::*;

#[test]
fn a_plugin_turns_what_transforms_act_on_about_its_middle() {
    let looking = Looking {
        target: TransformTarget {
            pivot: Vec3::new(3.0, 1.0, 2.0),
            ..Looking::default().target
        },
        ..Looking::default()
    };
    let doc = document();
    let Some(actions) = run_looking("Turn a Quarter", &doc, &looking) else {
        return;
    };
    let [ToolAction::CommitTransform { delta, name }] = &actions[..] else {
        panic!("{} actions", actions.len());
    };
    assert_eq!(name, "Turn a Quarter");
    let pivot = looking.target.pivot;
    assert!(delta.transform_point3(pivot).abs_diff_eq(pivot, 1e-5));
    let up = doc.up_axis().direction();
    assert!(delta.transform_vector3(up).abs_diff_eq(up, 1e-5));
    let aside = up.any_orthonormal_vector();
    assert!(delta.transform_vector3(aside).dot(aside).abs() < 1e-5);
}

/// Run on tilted axes it stands them up and picks Local, and run again, on
/// upright ones with Local picked, goes back to those of the selection's shape.
#[test]
fn a_plugin_turns_the_local_axes_and_picks_them() {
    let Some(plugin) = load(limits()) else { return };
    let mut registry = Registry::default();
    registry.register(plugin);
    let doc = document();
    let up = doc.up_axis().direction();
    let mut looking = Looking {
        target: TransformTarget {
            orientation: Quat::from_rotation_z(0.3) * Quat::from_rotation_arc(Vec3::Y, up),
            selected: 3,
            ..Looking::default().target
        },
        ..Looking::default()
    };
    let mut run = |looking: &Looking| {
        let (mut actions, mut view) = (Vec::new(), ViewSettings::default());
        let mut picked = Vec::new();
        for run in [false, true, false] {
            with_view_context(&doc, looking.clone(), &mut view, &mut actions, |mut ctx| {
                if run {
                    menus::menu_item(&mut registry, "Level the Axes").run(&mut ctx);
                }
                frame_hooks_alone(&mut registry, &mut ctx);
                picked.push(ctx.transform().orientation);
            });
        }
        let [ToolAction::SetLocalAxes(axes)] = actions[..] else {
            panic!("{} actions", actions.len());
        };
        (axes, picked.contains(&Orientation::Local))
    };
    let (axes, picked) = run(&looking);
    let axes = axes.expect("axes of its own");
    assert!((axes * Vec3::Y).abs_diff_eq(up, 1e-5), "{axes}");
    assert!(picked);

    looking.orientation = Orientation::Local;
    looking.target.orientation = axes;
    assert_eq!(run(&looking).0, None);
}

#[test]
fn a_plugin_measures_from_the_camera_to_what_it_looks_at() {
    let camera = CameraFocus {
        eye: Vec3::new(0.0, 3.0, 4.0),
        distance: 5.0,
        ..CameraFocus::default()
    };
    let looking = Looking {
        camera,
        ..Looking::default()
    };
    let Some(actions) = run_looking("Measure from the Camera", &document(), &looking) else {
        return;
    };
    let named = the_edit(actions);
    let Edit::AddMeasurement { measurement } = &named.edit else {
        panic!("another edit");
    };
    let MeasureKind::Distance { points } = &measurement.kind else {
        panic!("another kind");
    };
    assert_eq!(points[..], [camera.eye, camera.target]);
}

/// The target's axes are those the user picked, and the colors and opacities
/// have the layer's adjustment.
#[test]
fn a_plugin_reads_the_targets_axes_and_the_colors_as_shown() {
    let mut doc = document();
    doc.layer_mut(0).adjust = ColorAdjust {
        brightness: 0.5,
        opacity: 0.5,
        ..ColorAdjust::IDENTITY
    };
    let cloud = doc.splats();
    let n = cloud.len() as f32;
    let color = cloud.sh_dc.iter().map(|&c| sh_dc_to_rgb(c)).sum::<Vec3>() * 0.5 / n;
    let opacity = cloud.opacities.iter().map(|&o| sigmoid(o)).sum::<f32>() * 0.5 / n;
    let shown = format!("on average {color:.2}, {:.0}% opaque", opacity * 100.0);

    let mut looking = Looking {
        target: TransformTarget {
            orientation: Quat::from_rotation_z(1.0),
            selected: 3,
            faces: 2,
            soft: Some(0.5),
            ..Looking::default().target
        },
        ..Looking::default()
    };
    for (orientation, axes) in [
        (Orientation::Global, "the scene's axes"),
        (Orientation::Local, "its own axes"),
    ] {
        looking.orientation = orientation;
        let Some(actions) = run_looking("Describe What's in View", &doc, &looking) else {
            return;
        };
        let [ToolAction::Say(said)] = &actions[..] else {
            panic!("{} actions", actions.len());
        };
        let expected = format!(
            "Transforms move 3 splats and 2 faces along {axes}, softly to 0.5; the camera is 1 \
             away and sees 57°; {shown}"
        );
        assert_eq!(*said, expected);
    }
}
