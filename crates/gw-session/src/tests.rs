use gw_core::{Edit, SelectionMode, SplatCloud, Splats};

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

/// Every splat selected, made against the document open.
fn select_all(session: &Session) -> Named {
    let edit = Edit::Select {
        splats: Splats::All,
        mode: SelectionMode::Set,
    };
    Named::new("Select All", edit, session.document().unwrap())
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
