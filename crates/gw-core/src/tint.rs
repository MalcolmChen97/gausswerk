//! Baking a color matrix and opacity (a layer's [`crate::ColorAdjust`], a
//! node's tint) into copies of meshes, for file formats that can't express
//! them.
//!
//! The base color is `factor ∘ texture ∘ vertex color` (component-wise), and
//! a matrix doesn't distribute over that product, so the matrix is applied
//! to the most detailed of them with the factor folded in: the texture if
//! there is one, else the vertex colors, else the factor. That's exact unless
//! a primitive has both a texture and colored vertex colors. Emissive colors
//! get the matrix on their texture, else on their factor.

use std::collections::HashMap;
use std::sync::Arc;

use glam::{Mat3, Vec3};

use crate::mesh::{AlphaMode, Id, Material, Mesh, Primitive, Texture};

/// A tint and opacity, as bits, for use as a cache key.
type TintKey = [u32; 10];

fn key(tint: Mat3, opacity: f32) -> TintKey {
    let mut k = [0; 10];
    for (k, v) in k.iter_mut().zip(tint.to_cols_array()) {
        *k = v.to_bits();
    }
    k[9] = opacity.to_bits();
    k
}

/// Makes tinted copies of meshes, materials and textures, each once per
/// tint (so shared ones stay shared).
#[derive(Default)]
pub struct TintBaker {
    meshes: HashMap<(Id, TintKey), Arc<Mesh>>,
    /// By material, tint and whether the base color texture or the vertex
    /// colors carry the base color factor.
    materials: HashMap<(Id, TintKey, BaseTarget), Arc<Material>>,
    textures: HashMap<(Id, TintKey), Arc<Texture>>,
}

/// Where the base color factor and tint get baked.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum BaseTarget {
    Texture,
    VertexColors,
    Factor,
}

impl TintBaker {
    /// `mesh` with `tint` applied to its colors and its opacity multiplied
    /// by `opacity` (`mesh` itself if both are neutral).
    pub fn mesh(&mut self, mesh: &Arc<Mesh>, tint: Mat3, opacity: f32) -> Arc<Mesh> {
        if tint == Mat3::IDENTITY && opacity == 1.0 {
            return mesh.clone();
        }
        let k = (mesh.id, key(tint, opacity));
        if let Some(m) = self.meshes.get(&k) {
            return m.clone();
        }
        let primitives = mesh
            .primitives
            .iter()
            .map(|p| self.primitive(p, tint, opacity))
            .collect();
        let out = Arc::new(Mesh::new(mesh.name.clone(), primitives));
        self.meshes.insert(k, out.clone());
        out
    }

    fn primitive(&mut self, p: &Primitive, tint: Mat3, opacity: f32) -> Primitive {
        let target = if p.material.base_color_texture.is_some() {
            BaseTarget::Texture
        } else if p.colors.is_some() {
            BaseTarget::VertexColors
        } else {
            BaseTarget::Factor
        };
        let mut out = p.clone();
        out.id = Id::new();
        if target == BaseTarget::VertexColors
            && let Some(colors) = &mut out.colors
        {
            let factor = Vec3::from_slice(&p.material.base_color);
            for c in colors {
                let rgb = tint * (Vec3::new(c[0], c[1], c[2]) * factor);
                let rgb = rgb.clamp(Vec3::ZERO, Vec3::ONE);
                *c = [rgb.x, rgb.y, rgb.z, c[3]];
            }
        }
        out.material = self.material(&p.material, tint, opacity, target);
        out
    }

    fn material(
        &mut self,
        m: &Arc<Material>,
        tint: Mat3,
        opacity: f32,
        target: BaseTarget,
    ) -> Arc<Material> {
        let k = (m.id, key(tint, opacity), target);
        if let Some(m) = self.materials.get(&k) {
            return m.clone();
        }
        let mut out = Material::clone(m);
        out.id = Id::new();
        let factor = Vec3::from_slice(&m.base_color);
        let rgb = match target {
            BaseTarget::Texture => {
                if let Some(t) = &mut out.base_color_texture {
                    t.texture = self.texture(&t.texture, tint, factor);
                }
                Vec3::ONE
            }
            BaseTarget::VertexColors => Vec3::ONE,
            BaseTarget::Factor => (tint * factor).clamp(Vec3::ZERO, Vec3::ONE),
        };
        out.base_color = [rgb.x, rgb.y, rgb.z, m.base_color[3] * opacity];
        if opacity < 1.0 && out.alpha_mode == AlphaMode::Opaque {
            out.alpha_mode = AlphaMode::Blend;
        }
        match &mut out.emissive_texture {
            Some(t) => t.texture = self.texture(&t.texture, tint, Vec3::ONE),
            None => out.emissive = (tint * Vec3::from(m.emissive)).max(Vec3::ZERO).into(),
        }
        let out = Arc::new(out);
        self.materials.insert(k, out.clone());
        out
    }

    /// An sRGB texture with each pixel's linear color multiplied by
    /// `factor`, then by `tint`.
    fn texture(&mut self, t: &Arc<Texture>, tint: Mat3, factor: Vec3) -> Arc<Texture> {
        let tint = tint * Mat3::from_diagonal(factor);
        if tint == Mat3::IDENTITY {
            return t.clone();
        }
        let k = (t.id, key(tint, 1.0));
        if let Some(t) = self.textures.get(&k) {
            return t.clone();
        }
        let decode: Vec<f32> = (0..=255)
            .map(|v| srgb_to_linear(v as f32 / 255.0))
            .collect();
        let mut pixels = t.pixels.clone();
        for p in pixels.as_chunks_mut::<4>().0 {
            let c = tint
                * Vec3::new(
                    decode[p[0] as usize],
                    decode[p[1] as usize],
                    decode[p[2] as usize],
                );
            p[0] = linear_to_srgb8(c.x);
            p[1] = linear_to_srgb8(c.y);
            p[2] = linear_to_srgb8(c.z);
        }
        let out = Arc::new(Texture::new(t.name.clone(), t.width, t.height, pixels));
        self.textures.insert(k, out.clone());
        out
    }
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb8(c: f32) -> u8 {
    let c = c.clamp(0.0, 1.0);
    let s = if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round() as u8
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::TextureRef;

    fn triangle(material: Material, colors: Option<[f32; 4]>) -> Arc<Mesh> {
        let mut p = Primitive::new(vec![[0.0; 3]; 3], None, vec![0, 1, 2], Arc::new(material));
        p.colors = colors.map(|c| vec![c; 3]);
        Arc::new(Mesh::new("m", vec![p]))
    }

    const SWAP_RG: Mat3 = Mat3::from_cols_array(&[0.0, 1.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0]);

    #[test]
    fn neutral_tint_keeps_the_mesh() {
        let mesh = triangle(Material::default(), None);
        let out = TintBaker::default().mesh(&mesh, Mat3::IDENTITY, 1.0);
        assert!(Arc::ptr_eq(&mesh, &out));
    }

    #[test]
    fn tint_goes_where_the_color_is() {
        let mut baker = TintBaker::default();
        let red = Material {
            base_color: [1.0, 0.0, 0.0, 1.0],
            ..Default::default()
        };
        // Factor only: the factor turns green, and opacity makes it blend.
        let out = baker.mesh(&triangle(red.clone(), None), SWAP_RG, 0.5);
        let m = &out.primitives[0].material;
        assert_eq!(m.base_color, [0.0, 1.0, 0.0, 0.5]);
        assert_eq!(m.alpha_mode, AlphaMode::Blend);

        // Vertex colors: the factor is folded into them.
        let out = baker.mesh(&triangle(red, Some([1.0, 1.0, 0.0, 1.0])), SWAP_RG, 1.0);
        let p = &out.primitives[0];
        assert_eq!(p.colors.as_ref().unwrap()[0], [0.0, 1.0, 0.0, 1.0]);
        assert_eq!(p.material.base_color, [1.0, 1.0, 1.0, 1.0]);

        // Texture: the factor and the tint go into the pixels.
        let texture = Arc::new(Texture::new("t", 1, 1, vec![255, 255, 255, 200]));
        let textured = Material {
            base_color: [1.0, 0.0, 0.0, 1.0],
            base_color_texture: Some(TextureRef::new(texture)),
            ..Default::default()
        };
        let mesh = triangle(textured, None);
        let out = baker.mesh(&mesh, SWAP_RG, 1.0);
        let m = &out.primitives[0].material;
        let pixels = &m.base_color_texture.as_ref().unwrap().texture.pixels;
        assert_eq!(pixels, &[0, 255, 0, 200]);
        assert_eq!(m.base_color, [1.0; 4]);
        // The same mesh and tint again: the same copy.
        assert!(Arc::ptr_eq(&out, &baker.mesh(&mesh, SWAP_RG, 1.0)));
    }
}
