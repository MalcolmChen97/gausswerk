//! Materials as plugins read and build them (`mesh-io`'s `material` and
//! `texture-ref`): copies of the app's own, so that one read and handed back
//! keeps what the contract has no method for.

use std::sync::Arc;

use gw_plugin_api::gw_core::mesh::{
    AlphaMode, Filter, Id, Material, Sampler, Texture, TextureRef, Wrap,
};

use crate::bindings::gausswerk::plugin::mesh_io::{self as wit, HostMaterial, HostTextureRef};
use crate::engine::{self, HostResult, Resource};
use crate::host::State;

/// Where a [`Material`] keeps one of its textures.
type Slot = fn(&mut Material) -> &mut Option<TextureRef>;

/// What a material uses textures for, by name (see `material.texture` in the
/// WIT file).
pub(crate) const SLOTS: [(&str, Slot); 5] = [
    ("base-color", |m| &mut m.base_color_texture),
    ("metallic-roughness", |m| &mut m.metallic_roughness_texture),
    ("normal", |m| &mut m.normal_texture),
    ("occlusion", |m| &mut m.occlusion_texture),
    ("emissive", |m| &mut m.emissive_texture),
];

/// The number of slot `what` in [`SLOTS`].
fn slot(what: &str) -> Result<usize, String> {
    SLOTS
        .iter()
        .position(|(name, _)| *name == what)
        .ok_or_else(|| format!("a material has no texture `{what}`"))
}

/// The host's side of a `texture-ref` handle: a [`TextureRef`] whose texture
/// is a number.
#[derive(Clone, Copy, Debug, PartialEq)]
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct TextureUse {
    texture: u32,
    sampler: Sampler,
    uv_set: u32,
    transform: [[f32; 2]; 3],
}

impl TextureUse {
    fn new(texture: u32) -> Self {
        Self {
            texture,
            sampler: Sampler::default(),
            uv_set: 0,
            transform: TextureRef::IDENTITY_TRANSFORM,
        }
    }

    fn set_uv_set(&mut self, uv_set: u32) -> Result<(), String> {
        if uv_set > 1 {
            return Err(format!("texture coordinates {uv_set} (0 or 1 expected)"));
        }
        self.uv_set = uv_set;
        Ok(())
    }

    fn set_nearest(&mut self, on: bool) {
        let filter = if on { Filter::Nearest } else { Filter::Linear };
        self.sampler.mag = filter;
        self.sampler.min = filter;
    }

    fn set_transform(&mut self, transform: &[f32]) -> Result<(), String> {
        let (&[x, y, offset], []) = transform.as_chunks::<2>() else {
            return Err(format!(
                "a texture's transform of {} numbers (6 expected)",
                transform.len()
            ));
        };
        for column in [x, y, offset] {
            finite("a texture's transform", column)?;
        }
        self.transform = [x, y, offset];
        Ok(())
    }
}

/// A material whose textures are numbers.
#[derive(Clone)]
struct Draft {
    /// Without its textures.
    material: Material,
    /// The textures it uses, in the order of [`SLOTS`].
    textures: [Option<TextureUse>; SLOTS.len()],
}

/// The host's side of a `material` handle: the plugin's copy of one, shared
/// until it's changed, so that reading a scene's materials again and again
/// copies none.
#[derive(Clone)]
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct MaterialCopy(Arc<Draft>);

impl MaterialCopy {
    /// `material` with its textures numbered by `number`.
    pub(super) fn read(material: &Material, mut number: impl FnMut(&Arc<Texture>) -> u32) -> Self {
        let mut material = material.clone();
        let textures = SLOTS.map(|(_, slot)| {
            let TextureRef {
                texture,
                sampler,
                uv_set,
                transform,
            } = slot(&mut material).take()?;
            Some(TextureUse {
                texture: number(&texture),
                sampler,
                uv_set,
                transform,
            })
        });
        Self(Arc::new(Draft { material, textures }))
    }

    /// The app's material, using `textures` by their numbers, or why it can't.
    pub(super) fn build(&self, textures: &[Arc<Texture>]) -> Result<Material, String> {
        let mut material = Material {
            id: Id::new(),
            ..self.0.material.clone()
        };
        for ((_, slot), used) in SLOTS.iter().zip(self.0.textures) {
            let Some(used) = used else {
                continue;
            };
            let texture = textures.get(used.texture as usize).ok_or_else(|| {
                format!("material {}: no texture {}", material.name, used.texture)
            })?;
            *slot(&mut material) = Some(TextureRef {
                texture: Arc::clone(texture),
                sampler: used.sampler,
                uv_set: used.uv_set,
                transform: used.transform,
            });
        }
        Ok(material)
    }

    /// The copy to change: this handle's own from here on
    /// ([`Arc::make_mut`] clones what others share).
    fn change(&mut self) -> &mut Draft {
        Arc::make_mut(&mut self.0)
    }
}

/// `values`, or an error naming `what` if one isn't a number.
fn finite<const N: usize>(what: &str, values: [f32; N]) -> Result<[f32; N], String> {
    match values.iter().all(|v| v.is_finite()) {
        true => Ok(values),
        false => Err(format!("{what}: a number that isn't one")),
    }
}

/// `value` clamped to 0 to 1, or an error as [`finite`]'s.
fn unit(what: &str, value: f32) -> Result<f32, String> {
    finite(what, [value]).map(|[v]| v.clamp(0.0, 1.0))
}

impl From<Wrap> for wit::Wrap {
    fn from(wrap: Wrap) -> Self {
        match wrap {
            Wrap::Repeat => Self::Repeat,
            Wrap::MirroredRepeat => Self::MirroredRepeat,
            Wrap::ClampToEdge => Self::ClampToEdge,
        }
    }
}

impl From<wit::Wrap> for Wrap {
    fn from(wrap: wit::Wrap) -> Self {
        match wrap {
            wit::Wrap::Repeat => Self::Repeat,
            wit::Wrap::MirroredRepeat => Self::MirroredRepeat,
            wit::Wrap::ClampToEdge => Self::ClampToEdge,
        }
    }
}

impl HostTextureRef for State {
    fn new(&mut self, texture: u32) -> engine::Result<Resource<TextureUse>> {
        Ok(self.table.push(TextureUse::new(texture))?)
    }

    fn texture(&mut self, used: Resource<TextureUse>) -> engine::Result<u32> {
        Ok(self.table.get(&used)?.texture)
    }

    fn uv_set(&mut self, used: Resource<TextureUse>) -> engine::Result<u32> {
        Ok(self.table.get(&used)?.uv_set)
    }

    fn wrap_u(&mut self, used: Resource<TextureUse>) -> engine::Result<wit::Wrap> {
        Ok(self.table.get(&used)?.sampler.wrap_u.into())
    }

    fn wrap_v(&mut self, used: Resource<TextureUse>) -> engine::Result<wit::Wrap> {
        Ok(self.table.get(&used)?.sampler.wrap_v.into())
    }

    fn nearest(&mut self, used: Resource<TextureUse>) -> engine::Result<bool> {
        Ok(self.table.get(&used)?.sampler.mag == Filter::Nearest)
    }

    fn transform(&mut self, used: Resource<TextureUse>) -> engine::Result<Vec<f32>> {
        Ok(self.table.get(&used)?.transform.as_flattened().to_vec())
    }

    fn set_texture(&mut self, used: Resource<TextureUse>, texture: u32) -> engine::Result<()> {
        self.table.get_mut(&used)?.texture = texture;
        Ok(())
    }

    fn set_uv_set(&mut self, used: Resource<TextureUse>, uv_set: u32) -> HostResult {
        Ok(self.table.get_mut(&used)?.set_uv_set(uv_set))
    }

    fn set_wrap(
        &mut self,
        used: Resource<TextureUse>,
        u: wit::Wrap,
        v: wit::Wrap,
    ) -> engine::Result<()> {
        let sampler = &mut self.table.get_mut(&used)?.sampler;
        sampler.wrap_u = u.into();
        sampler.wrap_v = v.into();
        Ok(())
    }

    fn set_nearest(&mut self, used: Resource<TextureUse>, on: bool) -> engine::Result<()> {
        self.table.get_mut(&used)?.set_nearest(on);
        Ok(())
    }

    fn set_transform(&mut self, used: Resource<TextureUse>, transform: Vec<f32>) -> HostResult {
        Ok(self.table.get_mut(&used)?.set_transform(&transform))
    }

    fn drop(&mut self, used: Resource<TextureUse>) -> engine::Result<()> {
        self.table.delete(used)?;
        Ok(())
    }
}

impl State {
    fn draft(&self, material: &Resource<MaterialCopy>) -> engine::Result<&Draft> {
        Ok(&self.table.get(material)?.0)
    }

    fn draft_mut(&mut self, material: &Resource<MaterialCopy>) -> engine::Result<&mut Draft> {
        Ok(self.table.get_mut(material)?.change())
    }
}

impl HostMaterial for State {
    fn new(&mut self, name: String) -> engine::Result<Resource<MaterialCopy>> {
        let draft = Draft {
            material: Material {
                name,
                ..Material::default()
            },
            textures: [None; SLOTS.len()],
        };
        Ok(self.table.push(MaterialCopy(Arc::new(draft)))?)
    }

    fn name(&mut self, m: Resource<MaterialCopy>) -> engine::Result<String> {
        Ok(self.draft(&m)?.material.name.clone())
    }

    fn base_color(&mut self, m: Resource<MaterialCopy>) -> engine::Result<(f32, f32, f32, f32)> {
        Ok(self.draft(&m)?.material.base_color.into())
    }

    fn metallic(&mut self, m: Resource<MaterialCopy>) -> engine::Result<f32> {
        Ok(self.draft(&m)?.material.metallic)
    }

    fn roughness(&mut self, m: Resource<MaterialCopy>) -> engine::Result<f32> {
        Ok(self.draft(&m)?.material.roughness)
    }

    fn normal_scale(&mut self, m: Resource<MaterialCopy>) -> engine::Result<f32> {
        Ok(self.draft(&m)?.material.normal_scale)
    }

    fn occlusion_strength(&mut self, m: Resource<MaterialCopy>) -> engine::Result<f32> {
        Ok(self.draft(&m)?.material.occlusion_strength)
    }

    fn emissive(&mut self, m: Resource<MaterialCopy>) -> engine::Result<(f32, f32, f32)> {
        Ok(self.draft(&m)?.material.emissive.into())
    }

    fn alpha_mode(&mut self, m: Resource<MaterialCopy>) -> engine::Result<wit::AlphaMode> {
        Ok(match self.draft(&m)?.material.alpha_mode {
            AlphaMode::Opaque => wit::AlphaMode::Opaque,
            AlphaMode::Mask(cutoff) => wit::AlphaMode::Mask(cutoff),
            AlphaMode::Blend => wit::AlphaMode::Blend,
        })
    }

    fn double_sided(&mut self, m: Resource<MaterialCopy>) -> engine::Result<bool> {
        Ok(self.draft(&m)?.material.double_sided)
    }

    fn unlit(&mut self, m: Resource<MaterialCopy>) -> engine::Result<bool> {
        Ok(self.draft(&m)?.material.unlit)
    }

    fn texture(
        &mut self,
        m: Resource<MaterialCopy>,
        what: String,
    ) -> engine::Result<Option<Resource<TextureUse>>> {
        let textures = self.draft(&m)?.textures;
        let used = slot(&what).ok().and_then(|k| textures[k]);
        Ok(used.map(|used| self.table.push(used)).transpose()?)
    }

    fn set_name(&mut self, m: Resource<MaterialCopy>, name: String) -> engine::Result<()> {
        self.draft_mut(&m)?.material.name = name;
        Ok(())
    }

    fn set_base_color(
        &mut self,
        m: Resource<MaterialCopy>,
        color: (f32, f32, f32, f32),
    ) -> HostResult {
        let material = &mut self.draft_mut(&m)?.material;
        Ok(finite("base color", color.into())
            .map(|color| material.base_color = color.map(|v| v.clamp(0.0, 1.0))))
    }

    fn set_metallic(&mut self, m: Resource<MaterialCopy>, metallic: f32) -> HostResult {
        let material = &mut self.draft_mut(&m)?.material;
        Ok(unit("metallic", metallic).map(|v| material.metallic = v))
    }

    fn set_roughness(&mut self, m: Resource<MaterialCopy>, roughness: f32) -> HostResult {
        let material = &mut self.draft_mut(&m)?.material;
        Ok(unit("roughness", roughness).map(|v| material.roughness = v))
    }

    fn set_normal_scale(&mut self, m: Resource<MaterialCopy>, scale: f32) -> HostResult {
        let material = &mut self.draft_mut(&m)?.material;
        Ok(finite("normal scale", [scale]).map(|[v]| material.normal_scale = v))
    }

    fn set_occlusion_strength(&mut self, m: Resource<MaterialCopy>, strength: f32) -> HostResult {
        let material = &mut self.draft_mut(&m)?.material;
        Ok(unit("occlusion strength", strength).map(|v| material.occlusion_strength = v))
    }

    fn set_emissive(&mut self, m: Resource<MaterialCopy>, color: (f32, f32, f32)) -> HostResult {
        let material = &mut self.draft_mut(&m)?.material;
        Ok(finite("emissive", color.into())
            .map(|color| material.emissive = color.map(|v| v.max(0.0))))
    }

    fn set_alpha_mode(&mut self, m: Resource<MaterialCopy>, mode: wit::AlphaMode) -> HostResult {
        let material = &mut self.draft_mut(&m)?.material;
        let mode = match mode {
            wit::AlphaMode::Opaque => Ok(AlphaMode::Opaque),
            wit::AlphaMode::Mask(cutoff) => unit("alpha cutoff", cutoff).map(AlphaMode::Mask),
            wit::AlphaMode::Blend => Ok(AlphaMode::Blend),
        };
        Ok(mode.map(|mode| material.alpha_mode = mode))
    }

    fn set_double_sided(&mut self, m: Resource<MaterialCopy>, on: bool) -> engine::Result<()> {
        self.draft_mut(&m)?.material.double_sided = on;
        Ok(())
    }

    fn set_unlit(&mut self, m: Resource<MaterialCopy>, on: bool) -> engine::Result<()> {
        self.draft_mut(&m)?.material.unlit = on;
        Ok(())
    }

    fn set_texture(
        &mut self,
        m: Resource<MaterialCopy>,
        what: String,
        texture: Resource<TextureUse>,
    ) -> HostResult {
        let used = *self.table.get(&texture)?;
        let draft = self.draft_mut(&m)?;
        Ok(slot(&what).map(|k| draft.textures[k] = Some(used)))
    }

    fn clear_texture(&mut self, m: Resource<MaterialCopy>, what: String) -> HostResult {
        let draft = self.draft_mut(&m)?;
        Ok(slot(&what).map(|k| draft.textures[k] = None))
    }

    fn drop(&mut self, m: Resource<MaterialCopy>) -> engine::Result<()> {
        self.table.delete(m)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_material_read_and_built_is_the_same() {
        let texture = Arc::new(Texture::new("wood", 1, 1, vec![255; 4]));
        let mut used = TextureRef::new(Arc::clone(&texture));
        used.sampler.mip = Filter::Nearest;
        used.uv_set = 1;
        used.transform = [[2.0, 0.0], [0.0, 3.0], [0.25, 0.5]];
        for (what, slot) in SLOTS {
            let mut material = Material {
                name: "m".into(),
                metallic: 0.25,
                ..Material::default()
            };
            *slot(&mut material) = Some(used.clone());
            let copy = MaterialCopy::read(&material, |_| 0);
            let mut built = copy.build(&[Arc::clone(&texture)]).unwrap();
            assert_ne!(built.id, material.id, "{what}");
            assert_eq!((built.name.as_str(), built.metallic), ("m", 0.25));
            let back = slot(&mut built).take().expect(what);
            assert!(Arc::ptr_eq(&back.texture, &texture), "{what}");
            assert_eq!(back.sampler, used.sampler, "{what}");
            assert_eq!((back.uv_set, back.transform), (1, used.transform), "{what}");
            assert_eq!(built.textures().count(), 0, "{what} alone");
            let error = copy.build(&[]).unwrap_err();
            assert_eq!(error, "material m: no texture 0");
        }
    }

    #[test]
    fn a_change_to_a_copy_leaves_the_others() {
        let one = MaterialCopy::read(&Material::default(), |_| 0);
        let mut two = one.clone();
        two.change().material.metallic = 1.0;
        assert_eq!(
            (one.0.material.metallic, two.0.material.metallic),
            (0.0, 1.0)
        );
    }

    #[test]
    fn what_cant_be_set_is_refused_and_changes_nothing() {
        let mut used = TextureUse::new(3);
        assert!(used.set_uv_set(2).is_err());
        assert!(used.set_transform(&[1.0; 5]).is_err());
        assert!(used.set_transform(&[1.0; 8]).is_err());
        assert!(used.set_transform(&[f32::NAN; 6]).is_err());
        assert_eq!(used, TextureUse::new(3));
        assert_eq!(unit("metallic", 2.0), Ok(1.0));
        assert_eq!(
            unit("metallic", f32::NAN).unwrap_err(),
            "metallic: a number that isn't one"
        );
        assert_eq!(
            slot("shine").unwrap_err(),
            "a material has no texture `shine`"
        );
    }
}
