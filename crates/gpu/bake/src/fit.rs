//! The maths of a bake's fit: the directions light is sampled in, and the
//! table that turns the samples into spherical harmonics by least squares.

/// Nodes of the quadrature rule: Gauss-Legendre in cos θ (half of them are
/// shaded, the other half mirrored) times uniform in φ. Exact for
/// polynomials up to degree min(2 · 12 - 1, 24 - 1) = 23.
pub(super) const THETA_NODES: usize = 12;

pub(super) const PHI_NODES: usize = 24;

/// Nodes and weights of Gauss-Legendre quadrature on -1..1 with `n` nodes.
fn gauss_legendre(n: usize) -> Vec<(f64, f64)> {
    (0..n)
        .map(|i| {
            // Newton's method on P_n from a good first guess.
            let mut x = (std::f64::consts::PI * (i as f64 + 0.75) / (n as f64 + 0.5)).cos();
            let mut derivative = 0.0;
            for _ in 0..100 {
                // P_n(x) and P_{n-1}(x) by the three-term recurrence.
                let (mut p, mut prev) = (1.0, 0.0);
                for k in 1..=n {
                    let k = k as f64;
                    (p, prev) = (((2.0 * k - 1.0) * x * p - (k - 1.0) * prev) / k, p);
                }
                derivative = n as f64 * (x * p - prev) / (x * x - 1.0);
                let step = p / derivative;
                x -= step;
                if step.abs() < 1e-15 {
                    break;
                }
            }
            (x, 2.0 / ((1.0 - x * x) * derivative * derivative))
        })
        .collect()
}

/// The shaded half of the quadrature rule: directions with z > 0 (in the
/// disc's frame) and weights for the whole sphere, as `bake.wgsl` reads them.
pub(crate) fn directions() -> Vec<[f32; 4]> {
    nodes().map(|n| n.map(|v| v as f32)).collect()
}

/// [`directions`] in full precision.
fn nodes() -> impl Iterator<Item = [f64; 4]> {
    gauss_legendre(THETA_NODES)
        .into_iter()
        .filter(|&(z, _)| z > 0.0)
        .flat_map(|(z, w)| {
            let r = (1.0 - z * z).sqrt();
            (0..PHI_NODES).map(move |j| {
                let phi = std::f64::consts::TAU * (j as f64 + 0.5) / PHI_NODES as f64;
                let weight = w * std::f64::consts::TAU / PHI_NODES as f64;
                [r * phi.cos(), r * phi.sin(), z, weight]
            })
        })
}

/// The table of `bake.wgsl`'s weighted fit (`fit`), for splats `thickness`
/// as thick as they're wide: per direction of [`directions`], then per side
/// (the direction, its mirror), the SH coefficients in the disc's frame
/// that a unit of color seen from there adds. Each direction weighs as
/// much as a splat shows from it, its ellipsoid's projected area:
/// √(z² + thickness² (1 - z²)) at height z over the disc. Round splats
/// (thickness 1) weigh the same from everywhere, and the fit is the plain
/// projection.
pub(crate) fn fit_table(thickness: f32) -> Vec<f32> {
    fit_table_sided(thickness, 1.0, 16)
}

/// [`fit_table`] with the mirrored side (z < 0) weighing `back` times as
/// much as the front, fitting only the first `coefficients` SH (1, 4, 9 or
/// 16: degree 0 to 3); the others' entries are 0.
pub(crate) fn fit_table_sided(thickness: f32, back: f64, coefficients: usize) -> Vec<f32> {
    let k = coefficients.clamp(1, 16);
    let t2 = f64::from(thickness.clamp(1e-3, 1.0)).powi(2);
    // Each node's weight and SH basis, at the direction from the eye.
    let rows: Vec<(f64, [f64; 16])> = nodes()
        .flat_map(|[x, y, z, w]| {
            [(z, 1.0), (-z, back)].map(|(z, side)| {
                let shown = (z * z + t2 * (1.0 - z * z)).sqrt();
                (w * shown * side, sh_basis([-x, -y, -z]))
            })
        })
        .collect();
    // The Gram matrix of the first `k` functions, with 1 on the diagonal
    // past them so that it stays invertible; their rows are dropped below.
    let mut gram = [[0.0f64; 16]; 16];
    for (w, b) in &rows {
        for (row, bi) in gram.iter_mut().zip(b).take(k) {
            for (g, bj) in row.iter_mut().zip(b).take(k) {
                *g += w * bi * bj;
            }
        }
    }
    for (i, row) in gram.iter_mut().enumerate().skip(k) {
        row[i] = 1.0;
    }
    let inverse = invert(gram);
    rows.iter()
        .flat_map(|(w, b)| {
            inverse.iter().enumerate().map(move |(i, row)| {
                if i >= k {
                    return 0.0;
                }
                (w * row.iter().zip(b).take(k).map(|(r, b)| r * b).sum::<f64>()) as f32
            })
        })
        .collect()
}

/// The SH basis exactly as `sh_basis` in `bake.wgsl` (and `eval_sh` in
/// `splat.wgsl`) evaluates it, at unit direction `d` from the eye.
fn sh_basis(d: [f64; 3]) -> [f64; 16] {
    let [x, y, z] = d;
    let (xx, yy, zz) = (x * x, y * y, z * z);
    let c1 = 0.4886025119029199;
    [
        0.28209479177387814,
        -c1 * y,
        c1 * z,
        -c1 * x,
        1.0925484305920792 * x * y,
        -1.0925484305920792 * y * z,
        0.31539156525252005 * (2.0 * zz - xx - yy),
        -1.0925484305920792 * x * z,
        0.5462742152960396 * (xx - yy),
        -0.5900435899266435 * y * (3.0 * xx - yy),
        2.890611442640554 * x * y * z,
        -0.4570457994644658 * y * (4.0 * zz - xx - yy),
        0.3731763325901154 * z * (2.0 * zz - 3.0 * xx - 3.0 * yy),
        -0.4570457994644658 * x * (4.0 * zz - xx - yy),
        1.445305721320277 * z * (xx - yy),
        -0.5900435899266435 * x * (xx - 3.0 * yy),
    ]
}

/// The inverse of `m`, which is positive definite (a Gram matrix), by
/// Gauss-Jordan elimination.
fn invert(mut m: [[f64; 16]; 16]) -> [[f64; 16]; 16] {
    let mut inverse = [[0.0; 16]; 16];
    for (i, row) in inverse.iter_mut().enumerate() {
        row[i] = 1.0;
    }
    for col in 0..16 {
        // Positive definite: every pivot is positive without swapping rows.
        let pivot = m[col][col];
        for j in 0..16 {
            m[col][j] /= pivot;
            inverse[col][j] /= pivot;
        }
        for row in 0..16 {
            let factor = m[row][col];
            if row == col || factor == 0.0 {
                continue;
            }
            for j in 0..16 {
                m[row][j] -= factor * m[col][j];
                inverse[row][j] -= factor * inverse[col][j];
            }
        }
    }
    inverse
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gauss_legendre_integrates_polynomials() {
        let rule = gauss_legendre(THETA_NODES);
        assert!((rule.iter().map(|r| r.1).sum::<f64>() - 2.0).abs() < 1e-12);
        // ∫ x^22 over -1..1 = 2 / 23.
        let integral: f64 = rule.iter().map(|(x, w)| w * x.powi(22)).sum();
        assert!((integral - 2.0 / 23.0).abs() < 1e-12);
    }

    /// The weighted fit gives back any function of degree 3 (in the disc's
    /// frame), and for round splats it's the plain projection.
    #[test]
    fn the_fit_table_fits_degree_3_exactly() {
        let wanted: [f64; 16] = std::array::from_fn(|i| ((i * 7 + 3) % 11) as f64 / 10.0 - 0.5);
        for thickness in [0.01, 0.1, 1.0] {
            let table = fit_table(thickness);
            let mut fitted = [0.0f64; 16];
            for (k, [x, y, z, _]) in nodes().enumerate() {
                for (side, z) in [z, -z].into_iter().enumerate() {
                    let b = sh_basis([-x, -y, -z]);
                    let color: f64 = b.iter().zip(&wanted).map(|(b, c)| b * c).sum();
                    let row = &table[(2 * k + side) * 16..][..16];
                    for (f, r) in fitted.iter_mut().zip(row) {
                        *f += color * f64::from(*r);
                    }
                }
            }
            for (f, w) in fitted.iter().zip(&wanted) {
                assert!((f - w).abs() < 1e-4, "thickness {thickness}: {f} vs {w}");
            }
        }
        let round = fit_table(1.0);
        for (k, [x, y, z, w]) in nodes().enumerate() {
            let b = sh_basis([-x, -y, -z]);
            for (i, b) in b.iter().enumerate() {
                assert!((f64::from(round[32 * k + i]) - w * b).abs() < 1e-5);
            }
        }
    }

    /// The rule, rotated anywhere, keeps the SH basis orthonormal: so
    /// projecting at world directions is the exact least-squares fit.
    #[test]
    fn rotated_rule_keeps_the_basis_orthonormal() {
        let rotation = glam::DQuat::from_euler(glam::EulerRot::YXZ, 0.7, -1.1, 0.4);
        let mut gram = [[0.0f64; 16]; 16];
        for d in directions() {
            let w = f64::from(d[3]);
            for z in [d[2], -d[2]] {
                let local = glam::DVec3::new(f64::from(d[0]), f64::from(d[1]), f64::from(z));
                let b = sh_basis((rotation * local).to_array());
                for (row, bi) in gram.iter_mut().zip(b) {
                    for (g, bj) in row.iter_mut().zip(b) {
                        *g += w * bi * bj;
                    }
                }
            }
        }
        for (i, row) in gram.iter().enumerate() {
            for (j, g) in row.iter().enumerate() {
                let expected = if i == j { 1.0 } else { 0.0 };
                assert!((g - expected).abs() < 1e-5, "{i} {j}: {g}");
            }
        }
    }
}
