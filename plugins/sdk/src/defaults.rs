//! `Default`s for the records with many fields, so that a plugin names the
//! ones it sets: `Vertices { positions, ..Vertices::default() }`.

use crate::mesh_io::Vertices;
use crate::splat_io::Splats;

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
