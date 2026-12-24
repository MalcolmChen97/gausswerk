use super::*;

pub(super) const SHAPES: [Shape; 5] = [
    Shape::Plane {
        width: 2.0,
        depth: 1.0,
    },
    Shape::Disc { radius: 1.0 },
    Shape::Box {
        size: Vec3::new(1.0, 2.0, 0.5),
    },
    Shape::Sphere { radius: 1.0 },
    Shape::Cylinder {
        radius: 0.5,
        height: 2.0,
    },
];

/// Signed distance-like test: how far `p` is from the shape's surface.
pub(super) fn off_surface(shape: &Shape, p: Vec3) -> f32 {
    match *shape {
        Shape::Plane { .. } | Shape::Disc { .. } => p.y.abs(),
        Shape::Box { size } => {
            // On a box surface, at least one coordinate is at its face.
            let d = p.abs() - size * 0.5;
            d.max_element().abs()
        }
        Shape::Sphere { radius } => (p.length() - radius).abs(),
        Shape::Cylinder { radius, height } => {
            let side = (Vec2::new(p.x, p.z).length() - radius).abs();
            let cap = (p.y.abs() - height * 0.5).abs();
            side.min(cap)
        }
    }
}

#[test]
fn surfels_lie_on_the_surface_and_match_the_estimate() {
    let spacing = 0.05;
    for shape in SHAPES {
        for jitter in [0.0, 0.5] {
            let surfels = shape.surfels(spacing, jitter, 7);
            let estimate = shape.estimate_count(spacing) as f32;
            let n = surfels.len() as f32;
            assert!(
                (n - estimate).abs() < estimate * 0.15,
                "{shape:?}: {n} vs {estimate}"
            );
            for s in &surfels {
                assert!(off_surface(&shape, s.position) < 1e-4, "{shape:?} {s:?}");
                // Splats are spaced about as asked.
                assert!(s.spacing.min_element() > spacing * 0.7, "{shape:?} {s:?}");
                assert!(s.spacing.max_element() < spacing * 1.3, "{shape:?} {s:?}");
            }
        }
    }
}

#[test]
fn normals_point_outwards() {
    for shape in SHAPES {
        for s in shape.surfels(0.1, 0.0, 1) {
            let normal = s.rotation * Vec3::Z;
            let outward = match shape {
                Shape::Plane { .. } | Shape::Disc { .. } => Vec3::Y,
                _ => s.position,
            };
            assert!(normal.dot(outward) > 0.0, "{shape:?} {s:?}");
        }
    }
}

#[test]
fn a_plane_is_covered_evenly() {
    // Sum each splat's footprint at test points between the splats: with
    // the default size there are no gaps and no strong ripples.
    let shape = Shape::Plane {
        width: 1.0,
        depth: 1.0,
    };
    let style = SplatStyle::default();
    let surfels = shape.surfels(0.1, 0.0, 0);
    let mut values = Vec::new();
    for i in 0..20 {
        for j in 0..20 {
            // Keep away from the borders, which are softer by design.
            let p = Vec2::new(-0.3, -0.3) + Vec2::new(i as f32, j as f32) * 0.03;
            let mut transmittance = 1.0;
            for s in &surfels {
                let sigma = s.spacing * style.size;
                let d = (Vec2::new(s.position.x, s.position.z) - p) / sigma;
                transmittance *= 1.0 - style.opacity * (-0.5 * d.length_squared()).exp();
            }
            values.push(1.0 - transmittance);
        }
    }
    let min = values.iter().copied().fold(f32::INFINITY, f32::min);
    assert!(min > 0.97, "coverage {min}");
}

#[test]
fn palette_colors_vary_and_are_reproducible() {
    let palette = ColorSource::Palette(vec![Vec3::ZERO, Vec3::ONE]);
    let a = colors(&palette, 100, 0.0, 3);
    assert_eq!(a, colors(&palette, 100, 0.0, 3));
    assert!(a.contains(&Vec3::ZERO) && a.contains(&Vec3::ONE));
    let varied = colors(&ColorSource::Solid(Vec3::splat(0.5)), 100, 0.2, 3);
    assert!(varied.iter().all(|c| (c.x - 0.5).abs() <= 0.1 + 1e-6));
    assert!(varied.iter().any(|c| (c.x - 0.5).abs() > 0.05));
}
