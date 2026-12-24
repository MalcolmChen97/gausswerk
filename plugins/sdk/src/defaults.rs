//! `Default`s for the records with many fields, so that a plugin names the
//! ones it sets: `Material { roughness: 0.8, ..Material::default() }`.

use crate::mesh_io::{AlphaMode, Material, Vertices};
use crate::splat_io::Splats;

/// Plain white and matt, as the app's own.
impl Default for Material {
    fn default() -> Self {
        Self {
            name: String::new(),
            base_color: (1.0, 1.0, 1.0, 1.0),
            base_color_texture: None,
            metallic: 0.0,
            roughness: 0.5,
            metallic_roughness_texture: None,
            normal_texture: None,
            normal_scale: 1.0,
            occlusion_texture: None,
            occlusion_strength: 1.0,
            emissive: (0.0, 0.0, 0.0),
            emissive_texture: None,
            alpha_mode: AlphaMode::Opaque,
            double_sided: false,
            unlit: false,
        }
    }
}

/// None of anything.
impl Default for Vertices {
    fn default() -> Self {
        Self {
            positions: Vec::new(),
            normals: Vec::new(),
            uvs: Vec::new(),
            uvs2: Vec::new(),
            colors: Vec::new(),
        }
    }
}

/// None of anything.
impl Default for Splats {
    fn default() -> Self {
        Self {
            positions: Vec::new(),
            scales: Vec::new(),
            rotations: Vec::new(),
            opacities: Vec::new(),
            colors: Vec::new(),
            sh_rest: Vec::new(),
        }
    }
}
