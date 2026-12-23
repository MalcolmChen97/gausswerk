//! A plain byte encoding for what crosses to a plugin's worker apart in the
//! threaded web build (`lane.rs`): that worker runs an instance of the app's
//! module on a memory of its own, so a call's data is copied there and its
//! result back, as bytes. Natively (the tests on wcmp) every format's and
//! job's call goes through it too, so the tests cover it.
//!
//! Each type that crosses implements [`Wire`]: `put` writes it, `get` reads
//! it back. [`wire!`] makes both from one list of a type's fields or
//! variants. Plain values (`Pod`: numbers, vectors and matrices) are copied
//! as they lie in memory, lists of them whole. Both sides are the same
//! build, so there are no versions: reading only checks that the bytes are
//! whole and the values agree, as data from another memory should be.

use std::collections::{BTreeMap, HashMap};
use std::hash::Hash;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gw_plugin_api::glam::{Mat3, Mat4, Quat, Vec3};
use gw_plugin_api::gw_core::SplatCloud;
use gw_plugin_api::gw_core::mesh::{
    AlphaMode, Filter, Id, Material, Mesh, MeshNode, MeshScene, Primitive, Sampler, Texture,
    TextureRef, Wrap,
};

pub(crate) type Result<T> = std::result::Result<T, String>;

/// What's being written.
#[derive(Default)]
pub(crate) struct Out(Vec<u8>);

impl Out {
    pub(crate) fn put<T: Wire>(&mut self, v: &T) {
        v.put(self);
    }

    pub(crate) fn list<T: Wire>(&mut self, list: &[T]) {
        self.put(&list.len());
        T::put_list(list, self);
    }
}

/// What's being read.
pub(crate) struct In<'a> {
    rest: &'a [u8],
}

impl<'a> In<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Self {
        Self { rest: data }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if n > self.rest.len() {
            return Err("it ended early".into());
        }
        let (taken, rest) = self.rest.split_at(n);
        self.rest = rest;
        Ok(taken)
    }

    pub(crate) fn get<T: Wire>(&mut self) -> Result<T> {
        T::get(self)
    }

    /// How many items a list has.
    fn len(&mut self) -> Result<usize> {
        // No more than the bytes left could hold, even of one-byte items: a
        // bad length mustn't make room for more.
        match self.get()? {
            n if n <= self.rest.len() => Ok(n),
            n => Err(format!("a length of {n}, past the end")),
        }
    }

    /// Fails unless everything was read.
    fn end(&self) -> Result<()> {
        match self.rest.len() {
            0 => Ok(()),
            n => Err(format!("{n} bytes left over")),
        }
    }
}

/// A type that crosses to a worker apart, as bytes.
pub(crate) trait Wire: Sized {
    fn put(&self, out: &mut Out);
    fn get(input: &mut In<'_>) -> Result<Self>;

    /// The items of a list: one by one, but plain values whole, as Rust
    /// can't choose an implementation of `Wire for Vec<T>` by what `T` is.
    fn put_list(list: &[Self], out: &mut Out) {
        for item in list {
            item.put(out);
        }
    }

    fn get_list(n: usize, input: &mut In<'_>) -> Result<Vec<Self>> {
        (0..n).map(|_| Self::get(input)).collect()
    }
}

/// `value` as bytes.
pub(crate) fn encode<T: Wire>(value: &T) -> Vec<u8> {
    let mut out = Out::default();
    value.put(&mut out);
    out.0
}

/// What [`encode`] made of a `T`, read back.
pub(crate) fn decode<T: Wire>(data: &[u8]) -> Result<T> {
    let mut input = In::new(data);
    let value = T::get(&mut input)?;
    input.end()?;
    Ok(value)
}

/// Implements [`Wire`] for a struct, from its fields, or an enum, from its
/// variants, each with the byte that names it and its fields. A struct's
/// field left out doesn't compile, nor an enum's variant, unless the list
/// ends with `else` and why the others never cross.
macro_rules! wire {
    (struct $type:ident { $($field:ident),* $(,)? }) => {
        impl $crate::wire::Wire for $type {
            fn put(&self, out: &mut $crate::wire::Out) {
                let Self { $($field),* } = self;
                $(out.put($field);)*
            }

            fn get(input: &mut $crate::wire::In<'_>) -> $crate::wire::Result<Self> {
                Ok(Self { $($field: input.get()?),* })
            }
        }
    };
    (enum $type:ident {
        $($tag:literal $variant:ident
            $({ $($field:ident),* $(,)? })?
            $(( $($item:ident),* ))?
        ),* $(,)?
        $(; else $why:literal)?
    }) => {
        impl $crate::wire::Wire for $type {
            fn put(&self, out: &mut $crate::wire::Out) {
                match self {
                    $(Self::$variant $({ $($field),* })? $(( $($item),* ))? => {
                        out.put::<u8>(&$tag);
                        $($(out.put($field);)*)?
                        $($(out.put($item);)*)?
                    })*
                    $(other => unreachable!("{}: {other:?}", $why),)?
                }
            }

            fn get(input: &mut $crate::wire::In<'_>) -> $crate::wire::Result<Self> {
                Ok(match input.get::<u8>()? {
                    $($tag => {
                        $($(let $item = input.get()?;)*)?
                        Self::$variant
                            $({ $($field: input.get()?),* })?
                            $(( $($item),* ))?
                    })*
                    n => return Err(format!("{} {n}", stringify!($type))),
                })
            }
        }
    };
}
pub(crate) use wire;

/// Plain values, as they lie in memory. (Not every `Pod`: Rust takes that
/// for a clash with the types below, which might become `Pod` one day.)
macro_rules! plain {
    ($($type:ty),* $(,)?) => {
        $(impl Wire for $type {
            fn put(&self, out: &mut Out) {
                out.0.extend_from_slice(bytemuck::bytes_of(self));
            }

            fn get(input: &mut In<'_>) -> Result<Self> {
                Ok(bytemuck::pod_read_unaligned(input.take(size_of::<Self>())?))
            }

            fn put_list(list: &[Self], out: &mut Out) {
                out.0.extend_from_slice(bytemuck::cast_slice(list));
            }

            fn get_list(n: usize, input: &mut In<'_>) -> Result<Vec<Self>> {
                let bytes = n
                    .checked_mul(size_of::<Self>())
                    .ok_or_else(|| format!("{n} items, too many"))?;
                // Copied out: the bytes needn't be aligned.
                Ok(bytemuck::pod_collect_to_vec(input.take(bytes)?))
            }
        })*
    };
}
plain!(
    u8,
    u16,
    u32,
    u64,
    f32,
    Vec3,
    Quat,
    Mat3,
    Mat4,
    [f32; 2],
    [f32; 3],
    [f32; 4],
    [[f32; 2]; 3],
);

impl Wire for usize {
    fn put(&self, out: &mut Out) {
        out.put(&(*self as u64));
    }

    fn get(input: &mut In<'_>) -> Result<Self> {
        let n: u64 = input.get()?;
        n.try_into().map_err(|_| format!("{n}, too large"))
    }
}

impl Wire for bool {
    fn put(&self, out: &mut Out) {
        out.put(&u8::from(*self));
    }

    fn get(input: &mut In<'_>) -> Result<Self> {
        match input.get::<u8>()? {
            0 => Ok(false),
            1 => Ok(true),
            n => Err(format!("{n} for a yes or no")),
        }
    }
}

impl Wire for String {
    fn put(&self, out: &mut Out) {
        out.list(self.as_bytes());
    }

    fn get(input: &mut In<'_>) -> Result<Self> {
        Self::from_utf8(input.get()?).map_err(|_| "text that isn't UTF-8".into())
    }
}

impl Wire for PathBuf {
    fn put(&self, out: &mut Out) {
        out.put(&self.to_string_lossy().into_owned());
    }

    fn get(input: &mut In<'_>) -> Result<Self> {
        Ok(input.get::<String>()?.into())
    }
}

impl Wire for Duration {
    fn put(&self, out: &mut Out) {
        out.put(&u64::try_from(self.as_nanos()).unwrap_or(u64::MAX));
    }

    fn get(input: &mut In<'_>) -> Result<Self> {
        Ok(Self::from_nanos(input.get()?))
    }
}

impl<T: Wire> Wire for Option<T> {
    fn put(&self, out: &mut Out) {
        out.put(&self.is_some());
        if let Some(value) = self {
            out.put(value);
        }
    }

    fn get(input: &mut In<'_>) -> Result<Self> {
        Ok(match input.get()? {
            true => Some(input.get()?),
            false => None,
        })
    }
}

/// A result whose error is a message, as calls' are.
impl<T: Wire> Wire for std::result::Result<T, String> {
    fn put(&self, out: &mut Out) {
        out.put(&self.is_ok());
        match self {
            Ok(value) => out.put(value),
            Err(why) => out.put(why),
        }
    }

    fn get(input: &mut In<'_>) -> Result<Self> {
        Ok(match input.get()? {
            true => Ok(input.get()?),
            false => Err(input.get()?),
        })
    }
}

impl<T: Wire> Wire for Vec<T> {
    fn put(&self, out: &mut Out) {
        out.list(self);
    }

    fn get(input: &mut In<'_>) -> Result<Self> {
        let n = input.len()?;
        T::get_list(n, input)
    }
}

/// Its value: what's shared is one per place it's used once read back.
impl<T: Wire> Wire for Arc<T> {
    fn put(&self, out: &mut Out) {
        out.put(&**self);
    }

    fn get(input: &mut In<'_>) -> Result<Self> {
        Ok(Self::new(input.get()?))
    }
}

impl<T: Wire> Wire for Box<T> {
    fn put(&self, out: &mut Out) {
        out.put(&**self);
    }

    fn get(input: &mut In<'_>) -> Result<Self> {
        Ok(Self::new(input.get()?))
    }
}

impl<A: Wire, B: Wire> Wire for (A, B) {
    fn put(&self, out: &mut Out) {
        out.put(&self.0);
        out.put(&self.1);
    }

    fn get(input: &mut In<'_>) -> Result<Self> {
        Ok((input.get()?, input.get()?))
    }
}

impl<K: Wire + Ord, V: Wire> Wire for BTreeMap<K, V> {
    fn put(&self, out: &mut Out) {
        out.put(&self.len());
        for (key, value) in self {
            out.put(key);
            out.put(value);
        }
    }

    fn get(input: &mut In<'_>) -> Result<Self> {
        Ok(input.get::<Vec<(K, V)>>()?.into_iter().collect())
    }
}

impl<K: Wire + Eq + Hash, V: Wire> Wire for HashMap<K, V> {
    fn put(&self, out: &mut Out) {
        out.put(&self.len());
        for (key, value) in self {
            out.put(key);
            out.put(value);
        }
    }

    fn get(input: &mut In<'_>) -> Result<Self> {
        Ok(input.get::<Vec<(K, V)>>()?.into_iter().collect())
    }
}

/// A cloud; without `values`, the higher SH coefficients are left out but
/// their count kept (a job that didn't ask for them).
pub(crate) fn put_cloud(out: &mut Out, cloud: &SplatCloud, values: bool) {
    let SplatCloud {
        positions,
        scales,
        rotations,
        opacities,
        sh_dc,
        sh_rest_count,
        sh_rest,
        filter_3d,
    } = cloud;
    out.put(positions);
    out.put(scales);
    out.put(rotations);
    out.put(opacities);
    out.put(sh_dc);
    out.put(sh_rest_count);
    out.put(&values);
    if values {
        out.put(sh_rest);
    }
    out.put(filter_3d);
}

/// A cloud [`put_cloud`] wrote. One without its higher SH coefficients
/// ([`put_cloud`]'s `values`) is only taken if `partial`: it has fewer than
/// its count says, which everything else would trip on.
pub(crate) fn get_cloud(input: &mut In<'_>, partial: bool) -> Result<SplatCloud> {
    let cloud = SplatCloud {
        positions: input.get()?,
        scales: input.get()?,
        rotations: input.get()?,
        opacities: input.get()?,
        sh_dc: input.get()?,
        sh_rest_count: input.get()?,
        sh_rest: match input.get()? {
            true => input.get()?,
            false if partial => Vec::new(),
            false => return Err("a cloud without its higher SH coefficients".into()),
        },
        filter_3d: input.get()?,
    };
    let n = cloud.positions.len();
    let agree = cloud.scales.len() == n
        && cloud.rotations.len() == n
        && cloud.opacities.len() == n
        && cloud.sh_dc.len() == n
        && (n.checked_mul(cloud.sh_rest_count) == Some(cloud.sh_rest.len())
            || cloud.sh_rest.is_empty() && partial)
        && cloud.filter_3d.as_ref().is_none_or(|f| f.len() == n);
    if !agree {
        return Err("a cloud whose lists don't agree on how many splats there are".into());
    }
    Ok(cloud)
}

impl Wire for SplatCloud {
    fn put(&self, out: &mut Out) {
        put_cloud(out, self, true);
    }

    fn get(input: &mut In<'_>) -> Result<Self> {
        get_cloud(input, false)
    }
}

wire!(enum Wrap { 0 Repeat, 1 MirroredRepeat, 2 ClampToEdge });
wire!(enum Filter { 0 Nearest, 1 Linear });
wire!(struct Sampler { wrap_u, wrap_v, mag, min, mip });
wire!(enum AlphaMode { 0 Opaque, 1 Mask(cutoff), 2 Blend });

/// A scene's textures, materials and meshes, each once however many use
/// it, numbered as first met; nodes and primitives name them by number.
/// Read back, each gets a new id: ids are unique per side (a counter of
/// each memory's own), and the app's must stay unique among its own.
impl Wire for MeshScene {
    fn put(&self, out: &mut Out) {
        // By address: an `Arc` shared is one item.
        let mut textures: Vec<&Arc<Texture>> = Vec::new();
        let mut materials: Vec<&Arc<Material>> = Vec::new();
        let mut meshes: Vec<&Arc<Mesh>> = Vec::new();
        let (mut texture_of, mut material_of, mut mesh_of) =
            (HashMap::new(), HashMap::new(), HashMap::new());
        for mesh in self.nodes.iter().filter_map(|node| node.mesh.as_ref()) {
            if mesh_of.contains_key(&Arc::as_ptr(mesh)) {
                continue;
            }
            mesh_of.insert(Arc::as_ptr(mesh), meshes.len() as u32);
            meshes.push(mesh);
            for material in mesh.primitives.iter().map(|p| &p.material) {
                if material_of.contains_key(&Arc::as_ptr(material)) {
                    continue;
                }
                material_of.insert(Arc::as_ptr(material), materials.len() as u32);
                materials.push(material);
                for (used, _) in material.textures() {
                    texture_of
                        .entry(Arc::as_ptr(&used.texture))
                        .or_insert_with(|| {
                            textures.push(&used.texture);
                            textures.len() as u32 - 1
                        });
                }
            }
        }
        out.put(&textures.len());
        for texture in &textures {
            out.put(&texture.name);
            out.put(&texture.width);
            out.put(&texture.height);
            out.put(&texture.pixels);
        }
        let put_ref = |out: &mut Out, used: Option<&TextureRef>| {
            out.put(&used.is_some());
            if let Some(used) = used {
                out.put(&texture_of[&Arc::as_ptr(&used.texture)]);
                out.put(&used.sampler);
                out.put(&used.uv_set);
                out.put(&used.transform);
            }
        };
        out.put(&materials.len());
        for m in &materials {
            out.put(&m.name);
            out.put(&m.base_color);
            put_ref(out, m.base_color_texture.as_ref());
            out.put(&m.metallic);
            out.put(&m.roughness);
            put_ref(out, m.metallic_roughness_texture.as_ref());
            put_ref(out, m.normal_texture.as_ref());
            out.put(&m.normal_scale);
            put_ref(out, m.occlusion_texture.as_ref());
            out.put(&m.occlusion_strength);
            out.put(&m.emissive);
            put_ref(out, m.emissive_texture.as_ref());
            out.put(&m.alpha_mode);
            out.put(&m.double_sided);
            out.put(&m.unlit);
        }
        out.put(&meshes.len());
        for mesh in &meshes {
            out.put(&mesh.name);
            out.put(&mesh.primitives.len());
            for p in &mesh.primitives {
                out.put(&p.positions);
                out.put(&p.normals);
                for uvs in &p.uvs {
                    out.put(uvs);
                }
                out.put(&p.colors);
                out.put(&p.tangents);
                out.put(&p.indices);
                out.put(&material_of[&Arc::as_ptr(&p.material)]);
                out.put(&p.min);
                out.put(&p.max);
            }
        }
        out.put(&self.nodes.len());
        for node in &self.nodes {
            out.put(&node.name);
            out.put(&node.parent);
            out.put(&node.local);
            let mesh = node.mesh.as_ref();
            out.put(&mesh.map(|mesh| mesh_of[&Arc::as_ptr(mesh)]));
            out.put(&node.visible);
            out.put(&node.tint);
            out.put(&node.opacity);
        }
    }

    fn get(input: &mut In<'_>) -> Result<Self> {
        fn item<T: Clone>(list: &[T], n: u32, what: &str) -> Result<T> {
            list.get(n as usize)
                .cloned()
                .ok_or_else(|| format!("no {what} {n}"))
        }
        let n = input.len()?;
        let mut textures = Vec::with_capacity(n);
        for _ in 0..n {
            let (name, width, height): (String, u32, u32) =
                (input.get()?, input.get()?, input.get()?);
            let pixels: Vec<u8> = input.get()?;
            if pixels.len() as u64 != u64::from(width) * u64::from(height) * 4 {
                return Err(format!("texture {name}'s pixels don't fit its size"));
            }
            textures.push(Arc::new(Texture {
                id: Id::new(),
                name,
                width,
                height,
                pixels,
            }));
        }
        let get_ref = |input: &mut In<'_>| -> Result<Option<TextureRef>> {
            Ok(match input.get()? {
                true => Some(TextureRef {
                    texture: item(&textures, input.get()?, "texture")?,
                    sampler: input.get()?,
                    uv_set: input.get()?,
                    transform: input.get()?,
                }),
                false => None,
            })
        };
        let n = input.len()?;
        let mut materials = Vec::with_capacity(n);
        for _ in 0..n {
            materials.push(Arc::new(Material {
                id: Id::new(),
                name: input.get()?,
                base_color: input.get()?,
                base_color_texture: get_ref(input)?,
                metallic: input.get()?,
                roughness: input.get()?,
                metallic_roughness_texture: get_ref(input)?,
                normal_texture: get_ref(input)?,
                normal_scale: input.get()?,
                occlusion_texture: get_ref(input)?,
                occlusion_strength: input.get()?,
                emissive: input.get()?,
                emissive_texture: get_ref(input)?,
                alpha_mode: input.get()?,
                double_sided: input.get()?,
                unlit: input.get()?,
            }));
        }
        let n = input.len()?;
        let mut meshes = Vec::with_capacity(n);
        for _ in 0..n {
            let name = input.get()?;
            let count = input.len()?;
            let mut primitives = Vec::with_capacity(count);
            for _ in 0..count {
                let positions: Vec<[f32; 3]> = input.get()?;
                let vertices = positions.len();
                let primitive = Primitive {
                    id: Id::new(),
                    positions,
                    normals: input.get()?,
                    uvs: [input.get()?, input.get()?],
                    colors: input.get()?,
                    tangents: input.get()?,
                    indices: input.get()?,
                    material: item(&materials, input.get()?, "material")?,
                    min: input.get()?,
                    max: input.get()?,
                };
                let fits = |len: Option<usize>| len.is_none_or(|len| len == vertices);
                let agree = primitive.normals.len() == vertices
                    && primitive
                        .uvs
                        .iter()
                        .all(|uvs| fits(uvs.as_ref().map(Vec::len)))
                    && fits(primitive.colors.as_ref().map(Vec::len))
                    && fits(primitive.tangents.as_ref().map(Vec::len))
                    && primitive.indices.iter().all(|&i| (i as usize) < vertices);
                if !agree {
                    return Err(format!("mesh {name}'s vertices don't agree"));
                }
                primitives.push(primitive);
            }
            meshes.push(Arc::new(Mesh {
                id: Id::new(),
                name,
                primitives,
            }));
        }
        let n = input.len()?;
        let mut nodes = Vec::with_capacity(n);
        for at in 0..n {
            let name = input.get()?;
            let parent: Option<usize> = input.get()?;
            if parent.is_some_and(|parent| parent >= at) {
                return Err(format!("node {name}'s parent doesn't come before it"));
            }
            nodes.push(MeshNode {
                name,
                parent,
                local: input.get()?,
                mesh: match input.get()? {
                    Some(mesh) => Some(item(&meshes, mesh, "mesh")?),
                    None => None,
                },
                visible: input.get()?,
                tint: input.get()?,
                opacity: input.get()?,
            });
        }
        Ok(Self { nodes })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cloud() -> SplatCloud {
        SplatCloud {
            positions: vec![[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]],
            scales: vec![[0.1; 3], [0.2; 3]],
            rotations: vec![[1.0, 0.0, 0.0, 0.0]; 2],
            opacities: vec![0.5, -1.0],
            sh_dc: vec![[0.3; 3], [0.4; 3]],
            sh_rest: (0..18).map(|i| i as f32).collect(),
            sh_rest_count: 9,
            filter_3d: Some(vec![0.01, 0.02]),
        }
    }

    #[test]
    fn a_cloud_comes_back_as_it_went() {
        let back: SplatCloud = decode(&encode(&cloud())).unwrap();
        let before = cloud();
        assert_eq!(back.positions, before.positions);
        assert_eq!(back.scales, before.scales);
        assert_eq!(back.rotations, before.rotations);
        assert_eq!(back.opacities, before.opacities);
        assert_eq!(back.sh_dc, before.sh_dc);
        assert_eq!(back.sh_rest, before.sh_rest);
        assert_eq!(back.sh_rest_count, 9);
        assert_eq!(back.filter_3d, before.filter_3d);
    }

    #[test]
    fn a_cloud_without_its_sh_values_is_only_taken_where_allowed() {
        let mut out = Out::default();
        put_cloud(&mut out, &cloud(), false);
        let bytes = out.0;
        assert!(get_cloud(&mut In::new(&bytes), false).is_err());
        let back = get_cloud(&mut In::new(&bytes), true).unwrap();
        assert_eq!((back.sh_rest_count, back.sh_rest.len()), (9, 0));
    }

    #[test]
    fn bad_bytes_fail_rather_than_panic() {
        let bytes = encode(&cloud());
        for end in [0, 1, 7, 8, 30, bytes.len() - 1] {
            assert!(decode::<SplatCloud>(&bytes[..end]).is_err(), "cut at {end}");
        }
        let mut longer = bytes.clone();
        longer.push(0);
        assert!(decode::<SplatCloud>(&longer).is_err());
        // A length far past the end.
        let mut huge = bytes;
        huge[..8].copy_from_slice(&u64::MAX.to_le_bytes());
        assert!(decode::<SplatCloud>(&huge).is_err());
    }

    #[test]
    fn a_scene_keeps_what_its_parts_share() {
        let texture = Arc::new(Texture::new("t", 1, 2, vec![7; 8]));
        let mut material = Material {
            name: "m".into(),
            alpha_mode: AlphaMode::Mask(0.25),
            ..Material::default()
        };
        material.base_color_texture = Some(TextureRef::new(Arc::clone(&texture)));
        let mut emissive = TextureRef::new(texture);
        emissive.sampler.wrap_u = Wrap::ClampToEdge;
        emissive.uv_set = 1;
        material.emissive_texture = Some(emissive);
        let material = Arc::new(material);
        let primitive = Primitive::new(
            vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            None,
            vec![0, 1, 2],
            material,
        );
        let mesh = Arc::new(Mesh::new("mesh", vec![primitive]));
        let mut a = MeshNode::new("a", None, Mat4::from_translation(Vec3::X));
        a.mesh = Some(Arc::clone(&mesh));
        let mut b = MeshNode::new("b", Some(0), Mat4::IDENTITY);
        b.mesh = Some(mesh);
        b.opacity = 0.5;
        let scene = MeshScene { nodes: vec![a, b] };

        let back: MeshScene = decode(&encode(&scene)).unwrap();
        let (a, b) = (&back.nodes[0], &back.nodes[1]);
        let (ma, mb) = (a.mesh.as_ref().unwrap(), b.mesh.as_ref().unwrap());
        assert!(Arc::ptr_eq(ma, mb), "one mesh, shared");
        assert_eq!(b.parent, Some(0));
        assert_eq!(a.local, Mat4::from_translation(Vec3::X));
        assert_eq!(b.opacity, 0.5);
        let p = &ma.primitives[0];
        assert_eq!(p.indices, [0, 1, 2]);
        assert_eq!(p.normals.len(), 3);
        let m = &p.material;
        assert_eq!(m.name, "m");
        assert_eq!(m.alpha_mode, AlphaMode::Mask(0.25));
        let (base, emissive) = (
            m.base_color_texture.as_ref().unwrap(),
            m.emissive_texture.as_ref().unwrap(),
        );
        assert!(Arc::ptr_eq(&base.texture, &emissive.texture), "one texture");
        assert_eq!(base.texture.pixels, [7; 8]);
        assert_eq!(emissive.sampler.wrap_u, Wrap::ClampToEdge);
        assert_eq!(emissive.uv_set, 1);
        // New ids, this side's own.
        assert_ne!(ma.id, scene.nodes[0].mesh.as_ref().unwrap().id);
    }
}
