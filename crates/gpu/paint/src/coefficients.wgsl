// What Blend's passes (blend.wgsl) and Stamp's (stamp.wgsl) share: a splat's or
// a cell's SH coefficients, and the color they give from a direction. The
// renderer's `preview.wgsl` is prepended to this file.

// Floats a Blend cell sums: the opacity, then three per coefficient.
fn width() -> u32 {
    return 1u + 3u * stage.splats.z;
}

// SH coefficient `k` of coefficients `c`, laid out as a Blend cell's sums:
// the opacity first, then three floats per coefficient.
fn coeff(c: ptr<function, array<f32, 49>>, k: u32) -> vec3<f32> {
    return vec3<f32>((*c)[1u + 3u * k], (*c)[2u + 3u * k], (*c)[3u + 3u * k]);
}

fn eval_coeffs(c: ptr<function, array<f32, 49>>, dir: vec3<f32>) -> vec3<f32> {
    var color = coeff(c, 0u);
    let coeffs = stage.splats.z;
    let degree = stage.splats.w;
    if degree < 1u || coeffs < 4u {
        return color;
    }
    let x = dir.x;
    let y = dir.y;
    let z = dir.z;
    let c1 = 0.4886025119029199;
    color += c1 * (-y * coeff(c, 1u) + z * coeff(c, 2u) - x * coeff(c, 3u));
    if degree < 2u || coeffs < 9u {
        return color;
    }
    let xx = x * x;
    let yy = y * y;
    let zz = z * z;
    color += 1.0925484305920792 * x * y * coeff(c, 4u)
        - 1.0925484305920792 * y * z * coeff(c, 5u)
        + 0.31539156525252005 * (2.0 * zz - xx - yy) * coeff(c, 6u)
        - 1.0925484305920792 * x * z * coeff(c, 7u)
        + 0.5462742152960396 * (xx - yy) * coeff(c, 8u);
    if degree < 3u || coeffs < 16u {
        return color;
    }
    color += -0.5900435899266435 * y * (3.0 * xx - yy) * coeff(c, 9u)
        + 2.890611442640554 * x * y * z * coeff(c, 10u)
        - 0.4570457994644658 * y * (4.0 * zz - xx - yy) * coeff(c, 11u)
        + 0.3731763325901154 * z * (2.0 * zz - 3.0 * xx - 3.0 * yy) * coeff(c, 12u)
        - 0.4570457994644658 * x * (4.0 * zz - xx - yy) * coeff(c, 13u)
        + 1.445305721320277 * z * (xx - yy) * coeff(c, 14u)
        - 0.5900435899266435 * x * (xx - 3.0 * yy) * coeff(c, 15u);
    return color;
}
