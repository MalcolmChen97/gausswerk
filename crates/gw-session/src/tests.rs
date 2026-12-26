use glam::{Mat4, Quat, Vec3};
use gw_core::{Edit, SelectionMode, SplatCloud, Splats};
use gw_plugin_api::{ActiveObject, JobOutcome, JobOutput, StepKey};

use super::*;

/// A session with a document of `n` splats in a row open.
fn session(n: usize) -> Session {
    let mut session = Session::default();
    session.open("row.ply".into(), row(n));
    session
}

fn row(n: usize) -> Document {
    let mut cloud = SplatCloud::with_capacity(n, 0);
    for i in 0..n {
        cloud.positions.push([i as f32, 0.0, 0.0]);
        cloud.scales.push([0.0; 3]);
        cloud.rotations.push([1.0, 0.0, 0.0, 0.0]);
        cloud.opacities.push(0.0);
        cloud.sh_dc.push([0.0; 3]);
    }
    Document::new(cloud, "row")
}

fn select_all_edit() -> Edit {
    Edit::Select {
        splats: Splats::All,
        mode: SelectionMode::Set,
    }
}

/// Every splat selected, made against the document open.
fn select_all(session: &Session) -> Named {
    Named::new("Select All", select_all_edit(), session.document().unwrap())
}

#[test]
fn edits_are_undone_and_told() {
    let mut session = session(4);
    let named = select_all(&session);
    assert_eq!(session.apply(named), Ok(true));
    assert_eq!(session.document().unwrap().selected_count(), 4);
    assert!(session.undo());
    assert_eq!(session.document().unwrap().selected_count(), 0);
    assert!(session.redo());
    assert!(!session.redo(), "nothing left to redo");
    let name = || "Select All".to_owned();
    assert_eq!(
        session.events,
        [
            AppEvent::Opened {
                name: "row.ply".into()
            },
            AppEvent::Edited { name: name() },
            AppEvent::Undone { name: name() },
            AppEvent::Redone { name: name() },
        ]
    );
}

/// An edit in answer to another joins its step: it's told as no event, and a
/// step made again with its key takes back both.
#[test]
fn an_edit_that_joins_a_step_is_replaced_with_it_and_not_told() {
    let mut session = session(4);
    session.events.clear();
    let key = StepKey::new();
    let answer = |session: &Session| Named {
        joins: true,
        ..Named::new(
            "Answer",
            Edit::SetUnits {
                per_meter: Some(2.0),
            },
            session.document().unwrap(),
        )
    };
    for _ in 0..2 {
        let named = select_all(&session);
        assert_eq!(session.replace(key, named), Ok(true));
        assert_eq!(session.history().done_names().count(), 1);
        let named = answer(&session);
        assert_eq!(session.apply(named), Ok(true));
    }
    // Nor is what's replaced told as undone, which only the user's undo is.
    let name = || "Select All".to_owned();
    let edited = || AppEvent::Edited { name: name() };
    let told = [edited(), AppEvent::Replaced { name: name() }, edited()];
    assert_eq!(session.events, told);
    assert!(session.undo());
    let doc = session.document().unwrap();
    assert_eq!((doc.selected_count(), doc.units_per_meter()), (0, None));
}

#[test]
fn nothing_changes_while_the_document_is_shared() {
    let mut session = session(4);
    let named = select_all(&session);
    assert_eq!(session.apply(named), Ok(true));
    let share = session.share();
    assert!(session.is_saving() && session.document_mut().is_none());
    let named = select_all(&session);
    assert_eq!(session.apply(named), Ok(false));
    assert!(!session.undo());
    drop(share);
    assert!(!session.is_saving() && session.undo());
}

#[test]
fn a_save_counts_only_for_the_document_it_was_of() {
    let mut session = session(4);
    assert!(!session.has_unsaved_changes());
    let named = select_all(&session);
    session.apply(named).unwrap();
    assert!(session.has_unsaved_changes());

    let base = Base::of(session.document().unwrap());
    assert!(session.saved_as(base, "a.gwproj".into()));
    assert!(!session.has_unsaved_changes());

    session.open("other.ply".into(), row(2));
    session.events.clear();
    assert!(!session.saved_as(base, "a.gwproj".into()));
    assert!(session.events.is_empty() && !session.has_unsaved_changes());
}

#[test]
fn closing_leaves_nothing_to_undo() {
    let mut session = session(4);
    let named = select_all(&session);
    session.apply(named).unwrap();
    session.close();
    assert!(session.document().is_none() && !session.undo());
    assert!(!session.has_unsaved_changes());
    assert_eq!(session.events.last(), Some(&AppEvent::Closed));
}

/// Waiting for a job, as edits do.
fn busy() -> Busy {
    Busy {
        job: Some("Decimate".into()),
        ..Busy::default()
    }
}

/// [`session`] with a copy of its layer above it, the active one.
fn two_layers(n: usize) -> Session {
    let mut session = session(n);
    let copied = session.edit("Duplicate Layer", Edit::DuplicateLayer { layer: 0 });
    assert_eq!(copied, Ok(true));
    let free = Busy::default();
    assert_eq!(session.set_active_layer(1, &free), Ok(true));
    session
}

#[test]
fn a_selection_stays_in_the_active_layer() {
    let mut session = two_layers(4);
    let named = select_all(&session);
    session.apply(named).unwrap();

    // Leaving its layer clears it, unless edits wait: then nothing changes.
    assert_eq!(session.set_active_layer(0, &busy()), Err(Refused));
    assert_eq!(session.document().unwrap().active_layer(), 1);
    assert_eq!(session.set_active_layer(0, &Busy::default()), Ok(true));
    assert_eq!(session.document().unwrap().selected_count(), 0);

    // Undo brings it back, with its layer.
    assert!(session.undo());
    let doc = session.document().unwrap();
    assert_eq!((doc.selected_count(), doc.active_layer()), (4, 1));

    // With nothing selected, no edit is needed, so none has to wait.
    assert!(session.undo());
    assert_eq!(session.set_active_layer(0, &busy()), Ok(true));
    assert_eq!(session.set_active_layer(7, &Busy::default()), Ok(false));
}

#[test]
fn the_active_object_and_the_selection_take_turns() {
    let mut session = two_layers(4);
    let named = select_all(&session);
    session.apply(named).unwrap();
    let scene = ActiveObject::Scene;
    assert_eq!(session.set_active_object(scene, &busy()), Err(Refused));
    assert_eq!(session.active_object(), Some(ActiveObject::Layer(1)));

    // Picking the scene clears the selection, and selecting lets go of it.
    assert_eq!(session.set_active_object(scene, &Busy::default()), Ok(true));
    assert_eq!(session.active_object(), Some(scene));
    assert_eq!(session.document().unwrap().selected_count(), 0);
    let named = select_all(&session);
    session.apply(named).unwrap();
    assert_eq!(session.active_object(), Some(ActiveObject::Layer(1)));
}

#[test]
fn a_moved_selection_keeps_its_axes() {
    let mut session = session(4);
    let named = select_all(&session);
    session.apply(named).unwrap();
    let before = session.transform_target(Quat::IDENTITY).unwrap();
    assert!((before.pivot - Vec3::new(1.5, 0.0, 0.0)).length() < 1e-5);

    let turn = Quat::from_rotation_z(0.5);
    let delta = Mat4::from_quat(turn);
    let turned = session.commit_transform("Rotate", delta, Quat::IDENTITY);
    assert_eq!(turned, Ok(true));
    let after = session.transform_target(Quat::IDENTITY).unwrap();
    assert!(after.orientation.angle_between(turn * before.orientation) < 1e-3);

    // The axes set by hand last until they're given up.
    let by_hand = Quat::from_rotation_x(1.0);
    session.set_local_axes(Some(by_hand));
    let target = session.transform_target(Quat::IDENTITY).unwrap();
    assert_eq!(target.orientation, by_hand);
    assert!(session.undo() && session.redo());
    let target = session.transform_target(Quat::IDENTITY).unwrap();
    assert_eq!(target.orientation, by_hand);
}

#[test]
fn what_a_plugin_asks_of_the_document_is_done() {
    let mut session = two_layers(4);
    let left = session.run(|ctx| {
        ctx.edit("Select All", select_all_edit());
        ctx.commit_transform(Mat4::from_translation(Vec3::Y), "Move");
        ctx.say("Moved.");
    });
    assert!(matches!(&left[..], [ToolAction::Say(m)] if m == "Moved."));
    let doc = session.document().unwrap();
    assert_eq!(doc.selected_count(), 4);
    assert!(
        session
            .history()
            .done_names()
            .eq(["Duplicate Layer", "Select All", "Move"])
    );

    // The next context has it counted, and what's active follows.
    let left = session.run(|ctx| {
        assert_eq!((ctx.counts().selected, ctx.target().selected), (4, 4));
        ctx.set_active_layer(0);
    });
    assert!(left.is_empty());
    let doc = session.document().unwrap();
    assert_eq!((doc.active_layer(), doc.selected_count()), (0, 0));
}

/// What a plugin is told after an undo or a redo is counted on the document as
/// it is then, without waiting for the next frame.
#[test]
fn undo_and_redo_count_the_selection_again() {
    let mut session = session(4);
    session.run(|ctx| ctx.edit("Select All", select_all_edit()));
    let counted = |session: &Session| session.shared.counts.selected;
    assert_eq!(counted(&session), 4);
    assert!(session.undo());
    assert_eq!(counted(&session), 0);
    assert!(session.redo());
    assert_eq!(counted(&session), 4);
}

/// Splat `i` added to the selection, as step "Select" made with `key`.
fn add_splat(session: &mut Session, key: StepKey, i: u32) -> Vec<ToolAction> {
    session.run(|ctx| {
        let (splats, mode) = (Splats::Indices(vec![i]), SelectionMode::Add);
        let select = Edit::Select { splats, mode };
        ctx.replace_edit(key, Named::new("Select", select, ctx.document()));
    })
}

#[test]
fn an_edit_replaces_the_last_with_its_key_unless_something_changed() {
    let mut session = session(4);
    let selected = |session: &Session| session.document().unwrap().selected_indices();
    let key = StepKey::new();
    for i in 0..3 {
        assert!(add_splat(&mut session, key, i).is_empty());
        assert_eq!(selected(&session), [i], "on what was there before");
    }
    assert_eq!(session.history().done_names().count(), 1);

    // Another key's, then the first's again: neither replaces the other.
    let other = StepKey::new();
    add_splat(&mut session, other, 0);
    assert_eq!(selected(&session), [0, 2]);
    add_splat(&mut session, key, 1);
    assert_eq!(selected(&session), [0, 1, 2]);
    assert_eq!(session.history().done_names().count(), 3);

    // Undone, it's no longer there to replace.
    assert!(session.undo());
    add_splat(&mut session, key, 3);
    assert_eq!(selected(&session), [0, 2, 3]);
    assert_eq!(session.history().done_names().count(), 3);
}

#[test]
fn a_step_is_still_its_keys_after_undo_and_redo() {
    let mut session = session(4);
    let selected = |session: &Session| session.document().unwrap().selected_indices();
    let steps = |session: &Session| session.history().done_names().count();
    let key = StepKey::new();
    add_splat(&mut session, key, 0);
    assert!(session.undo() && session.redo());
    add_splat(&mut session, key, 1);
    assert_eq!((selected(&session), steps(&session)), (vec![1], 1));

    // A later step undone leaves it the last again, whoever made that.
    session.edit("Select All", select_all_edit()).unwrap();
    assert!(session.undo());
    add_splat(&mut session, key, 2);
    assert_eq!((selected(&session), steps(&session)), (vec![2], 1));
    add_splat(&mut session, StepKey::new(), 0);
    assert!(session.undo());
    add_splat(&mut session, key, 3);
    assert_eq!((selected(&session), steps(&session)), (vec![3], 1));

    // One that isn't undone stays, and so does the step under it.
    session.edit("Select All", select_all_edit()).unwrap();
    add_splat(&mut session, key, 0);
    assert_eq!((selected(&session).len(), steps(&session)), (4, 2));
}

#[test]
fn a_step_stays_when_what_would_replace_it_doesnt_fit() {
    let mut session = session(4);
    let key = StepKey::new();
    add_splat(&mut session, key, 1);
    let gone = Edit::RemoveLayer { layer: 7 };
    let named = Named::new("Remove", gone, session.document().unwrap());
    assert!(session.replace(key, named).is_err());
    assert_eq!(session.document().unwrap().selected_count(), 1);
    // And is still the one to replace; an edit of nothing takes it back.
    let nothing = Edit::Batch(Vec::new());
    let named = Named::new("Nothing", nothing, session.document().unwrap());
    assert_eq!(session.replace(key, named), Ok(true));
    assert_eq!(session.document().unwrap().selected_count(), 0);
    assert_eq!(session.history().done_names().count(), 0);
}

#[test]
fn a_plugins_job_runs_to_its_end() {
    let mut session = session(4);
    let mut handles = Vec::new();
    let left = session.run(|ctx| {
        handles.push(ctx.run_job("Select", |_| {
            Ok(JobOutput {
                message: "Selected.".into(),
                ..JobOutput::edit("Select All", select_all_edit())
            })
        }));
        handles.push(ctx.run_job("Fail", |_| Err("No.".into())));
    });
    assert!(left.is_empty());
    let ended: Vec<_> = handles.iter().filter_map(|h| h.outcome()).collect();
    let (done, failed) = ("Selected.".into(), "No.".into());
    assert_eq!(ended, [JobOutcome::Done(done), JobOutcome::Failed(failed)]);
    assert_eq!(session.document().unwrap().selected_count(), 4);
    assert!(session.undo() && !session.undo());
}
