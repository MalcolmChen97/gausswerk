//! Which faces a selection stroke hits, and its previews.

use super::*;
use crate::faces::stroke::triangle_meets_box;

#[test]
fn strokes_hit_by_centroid_or_by_what_is_seen() {
    // Two grids, one in front of the other, seen from the front.
    let doc = doc(vec![grid(8, 0.0), grid(8, 1.0)]);
    let [back, front] = [0, 1].map(|i| doc.placed_primitives()[i].key);
    let left_half = SelectionShape::Rect {
        min: [0.0, 0.0],
        max: [50.0, 100.0],
    };

    // Off: both grids' left halves.
    let mut s = stroke(&doc);
    s.step(&doc, &left_half, DepthLimit::Off, true);
    let hits = s.hits();
    assert_eq!(count(&hits), 2 * 64);
    assert_eq!(hits[&back].iter().map(|w| w.count_ones()).sum::<u32>(), 64);

    // Range: the front one only (at 4 from the camera; the back one at 5).
    s.step(
        &doc,
        &left_half,
        DepthLimit::Range {
            near: 3.5,
            far: 4.5,
        },
        true,
    );
    let hits = s.hits();
    assert_eq!((count(&hits), hits.contains_key(&front)), (64, true));

    // Surface: the front grid, nearer and so bigger on screen, hides
    // the back one.
    s.step(&doc, &left_half, DepthLimit::SURFACE, true);
    let hits = s.hits();
    assert!(hits.contains_key(&front) && !hits.contains_key(&back));

    // A click: the face under it.
    let click = SelectionShape::Rect {
        min: [50.5, 50.5],
        max: [50.5, 50.5],
    };
    s.step(&doc, &click, DepthLimit::Off, true);
    let hits = s.hits();
    assert_eq!((count(&hits), hits.contains_key(&front)), (1, true));
    // Seen there at the front grid's depth, 4.
    let words = &hits[&front];
    let (w, bits) = words.iter().enumerate().find(|(_, b)| **b != 0).unwrap();
    let triangle = w * 32 + bits.trailing_zeros() as usize;
    let depth = s.depth_at(&doc, &front, triangle, [50.5, 50.5]).unwrap();
    assert!((depth - 4.0).abs() < 1e-3, "{depth}");

    // A brush adds up over steps.
    let dab = |x: f32| SelectionShape::Capsule {
        a: [x, 50.0],
        b: [x, 50.0],
        radius: 2.0,
    };
    s.step(&doc, &dab(30.0), DepthLimit::SURFACE, true);
    let one = count(&s.hits());
    s.step(&doc, &dab(70.0), DepthLimit::SURFACE, false);
    assert!(one > 0 && count(&s.hits()) > one);

    // A lasso around everything.
    let lasso = SelectionShape::Lasso(Arc::from(
        [[0.0, 0.0], [100.0, 0.0], [100.0, 100.0], [0.0, 100.0]].as_slice(),
    ));
    s.step(&doc, &lasso, DepthLimit::Off, true);
    assert_eq!(count(&s.hits()), 2 * 128);
}

#[test]
fn whole_faces_are_hit_where_the_shape_touches_them() {
    // The 6 of the 8 triangles that meet at the middle vertex, which
    // is at the viewport's center; no centroid is near it.
    let doc = doc(vec![grid(2, 0.0)]);
    let (view, proj, size) = camera();
    let mut whole = FaceStroke::new(&doc, view, proj, size, true);
    let mut centers = stroke(&doc);
    let shapes = [
        SelectionShape::Rect {
            min: [49.0, 49.0],
            max: [51.0, 51.0],
        },
        SelectionShape::Capsule {
            a: [50.0, 50.0],
            b: [50.0, 50.0],
            radius: 1.0,
        },
        SelectionShape::Lasso(Arc::from(
            [[49.0, 49.0], [51.0, 49.0], [51.0, 51.0], [49.0, 51.0]].as_slice(),
        )),
    ];
    for shape in &shapes {
        whole.step(&doc, shape, DepthLimit::Off, true);
        centers.step(&doc, shape, DepthLimit::Off, true);
        assert_eq!(count(&whole.hits()), 6, "{shape:?}");
        assert_eq!(count(&centers.hits()), 0, "{shape:?}");
    }
    // Away from every triangle: nothing.
    let outside = SelectionShape::Rect {
        min: [0.0, 0.0],
        max: [5.0, 5.0],
    };
    whole.step(&doc, &outside, DepthLimit::Off, true);
    assert_eq!(count(&whole.hits()), 0);
}

#[test]
fn touching_tests() {
    let t = [Vec2::ZERO, Vec2::new(4.0, 0.0), Vec2::new(0.0, 4.0)];
    // A box past the hypotenuse, inside the triangle's bounds: apart.
    assert!(!triangle_meets_box(
        t,
        Vec2::new(3.0, 3.0),
        Vec2::new(4.0, 4.0)
    ));
    assert!(triangle_meets_box(
        t,
        Vec2::new(1.5, 1.5),
        Vec2::new(4.0, 4.0)
    ));
    // A box inside the triangle, and one holding it.
    assert!(triangle_meets_box(t, Vec2::splat(0.5), Vec2::splat(1.0)));
    assert!(triangle_meets_box(t, Vec2::splat(-1.0), Vec2::splat(9.0)));
    // A segment crossing the triangle, and one a bit away from it.
    assert_eq!(
        triangle_distance(t, Vec2::new(-1.0, 1.0), Vec2::new(5.0, 1.0)),
        0.0
    );
    let d = triangle_distance(t, Vec2::new(3.0, 3.0), Vec2::new(3.0, 3.0));
    assert!((d - 2f32.sqrt()).abs() < 1e-5, "{d}");
    // A face collapsed to a point or a line is as far as its edges.
    let point = [Vec2::splat(1.0); 3];
    let far = triangle_distance(point, Vec2::new(4.0, 5.0), Vec2::new(4.0, 5.0));
    assert_eq!(far, 5.0);
    let line = [Vec2::ZERO, Vec2::new(1.0, 0.0), Vec2::new(2.0, 0.0)];
    let beyond = triangle_distance(line, Vec2::new(5.0, 0.0), Vec2::new(5.0, 0.0));
    assert_eq!(beyond, 3.0);
}

#[test]
fn strokes_are_reused_while_nothing_they_depend_on_changes() {
    let mut doc = doc(vec![grid(4, 0.0)]);
    let (view, proj, size) = camera();
    let mut s = FaceStroke::new(&doc, view, proj, size, false);
    assert!(s.reusable(&doc, view, proj, size, false));
    // Selecting changes nothing it depends on.
    let key = doc.placed_primitives()[0].key;
    let hits = FaceHits::from([(key, vec![0b1])]);
    let h = &mut History::default();
    apply(h, &mut doc, |d| {
        FaceChange::from_hits("t", d, &hits, SelectionMode::Set)
    });
    assert!(s.reusable(&doc, view, proj, size, false));
    // Another camera, whole faces, or hidden faces do.
    let moved = Mat4::from_translation(Vec3::X) * view;
    assert!(!s.reusable(&doc, moved, proj, size, false));
    assert!(!s.reusable(&doc, view, proj, size, true));
    apply(h, &mut doc, hide_selected_faces);
    assert!(!s.reusable(&doc, view, proj, size, false));
    // Reset, it starts with no hits.
    s.step(
        &doc,
        &SelectionShape::Rect {
            min: [0.0; 2],
            max: [100.0; 2],
        },
        DepthLimit::Off,
        true,
    );
    s.reset();
    assert!(s.hits().is_empty());
}

/// Times the steps of selecting faces of a heavy mesh (2M triangles):
/// `cargo test --release -p gw-core -- --ignored face_selection_timing --nocapture`.
#[test]
#[ignore]
fn face_selection_timing() {
    use std::time::Instant;
    let mut doc = doc(vec![grid(1000, 0.0)]);
    let (view, proj, _) = camera();
    let size = [1600.0, 1000.0];
    let half = SelectionShape::Rect {
        min: [0.0, 0.0],
        max: [800.0, 1000.0],
    };
    let lasso = SelectionShape::Lasso(Arc::from(
        [[0.0, 0.0], [800.0, 0.0], [800.0, 1000.0], [0.0, 1000.0]].as_slice(),
    ));
    let time = |label: &str, f: &mut dyn FnMut()| {
        let start = Instant::now();
        f();
        eprintln!("{label}: {:.1} ms", start.elapsed().as_secs_f64() * 1e3);
    };
    let mut s = None;
    time("stroke new", &mut || {
        s = Some(FaceStroke::new(&doc, view, proj, size, false))
    });
    let mut s = s.unwrap();
    time("step box (Off)", &mut || {
        s.step(&doc, &half, DepthLimit::Off, true)
    });
    time("step lasso (Off)", &mut || {
        s.step(&doc, &lasso, DepthLimit::Off, true)
    });
    time("step box (Surface, first)", &mut || {
        s.step(&doc, &half, DepthLimit::SURFACE, true)
    });
    time("step box (Surface, again)", &mut || {
        s.step(&doc, &half, DepthLimit::SURFACE, true)
    });
    let mut w = None;
    time("stroke new (whole)", &mut || {
        w = Some(FaceStroke::new(&doc, view, proj, size, true))
    });
    let mut w = w.unwrap();
    time("step box (whole)", &mut || {
        w.step(&doc, &half, DepthLimit::Off, true)
    });
    time("step lasso (whole)", &mut || {
        w.step(&doc, &lasso, DepthLimit::Off, true)
    });
    s.step(&doc, &half, DepthLimit::Off, true);
    let mut preview = Vec::new();
    time("preview", &mut || {
        preview = s.preview(&doc, SelectionMode::Set)
    });
    let mut indices = Vec::new();
    time("marked indices", &mut || {
        indices = marked_indices(doc.placed_primitives()[0].primitive, &preview[0].1)
    });
    let mut change = None;
    time("change from hits", &mut || {
        change = FaceChange::from_hits("t", &doc, &s.hits(), SelectionMode::Set)
    });
    History::default().execute(&mut doc, Box::new(change.unwrap()));
    time("counts", &mut || {
        std::hint::black_box(doc.face_counts());
    });
    time("target stats", &mut || {
        std::hint::black_box(doc.target_stats());
    });
    eprintln!("{} faces selected", doc.selected_face_count());
}

#[test]
fn previews_show_the_selection_a_stroke_makes() {
    let doc = doc(vec![grid(2, 0.0)]);
    let mut s = stroke(&doc);
    let all = SelectionShape::Rect {
        min: [0.0, 0.0],
        max: [100.0, 100.0],
    };
    s.step(&doc, &all, DepthLimit::Off, true);
    let preview = s.preview(&doc, SelectionMode::Set);
    assert_eq!(preview.len(), 1);
    assert_eq!(preview[0].1, [0xff]);
    assert!(s.preview(&doc, SelectionMode::Subtract).is_empty());
    let indices = marked_indices(doc.placed_primitives()[0].primitive, &[0b10]);
    assert_eq!(indices.len(), 3);
}
