//! A plain byte encoding for what crosses to a plugin's worker apart in the
//! threaded web build (`lane.rs`): that worker runs an instance of the app's
//! module on a memory of its own, so a call's data is copied there and its
//! result back, as bytes. Natively (the tests on wcmp) every format's and
//! job's call goes through it too, so the tests cover it.
//!
//! Each type that crosses implements [`Wire`]: `put` writes it, `get` reads
//! it back. Numbers are little-endian; lists of plain values (`Pod`: floats,
//! integers and arrays of them) are copied whole. Both sides are the same
//! build, so there are no versions: reading only checks that the bytes are
//! whole and the values agree, as data from another memory should be.

use std::collections::HashMap;
use std::sync::Arc;

use bytemuck::Pod;
use gw_plugin_api::glam::{Mat3, Mat4, Vec3};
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
    pub(crate) fn u8(&mut self, v: u8) {
        self.0.push(v);
    }

    pub(crate) fn bool(&mut self, v: bool) {
        self.u8(v.into());
    }

    pub(crate) fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }

    pub(crate) fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }

    pub(crate) fn f32(&mut self, v: f32) {
        self.u32(v.to_bits());
    }

    /// A count or length.
    pub(crate) fn len(&mut self, n: usize) {
        self.u64(n as u64);
    }

    /// Values of a known number: no length first.
    pub(crate) fn floats<const N: usize>(&mut self, v: &[f32; N]) {
        self.0.extend_from_slice(bytemuck::cast_slice(v));
    }

    /// A list of plain values, copied whole.
    pub(crate) fn pod<T: Pod>(&mut self, v: &[T]) {
        self.len(v.len());
        self.0.extend_from_slice(bytemuck::cast_slice(v));
    }

    pub(crate) fn str(&mut self, v: &str) {
        self.pod(v.as_bytes());
    }

    pub(crate) fn put<T: Wire>(&mut self, v: &T) {
        v.put(self);
    }

    pub(crate) fn some<T>(&mut self, v: Option<&T>, put: impl FnOnce(&mut Self, &T)) {
        self.bool(v.is_some());
        if let Some(v) = v {
            put(self, v);
        }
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

    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        Ok(self.take(N)?.try_into().expect("taken N bytes"))
    }

    pub(crate) fn u8(&mut self) -> Result<u8> {
        Ok(self.array::<1>()?[0])
    }

    pub(crate) fn bool(&mut self) -> Result<bool> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            n => Err(format!("{n} for a yes or no")),
        }
    }

    pub(crate) fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    pub(crate) fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.array()?))
    }

    pub(crate) fn f32(&mut self) -> Result<f32> {
        Ok(f32::from_bits(self.u32()?))
    }

    pub(crate) fn len(&mut self) -> Result<usize> {
        let n = self.u64()?;
        // No more than the bytes left could hold, even of one-byte items: a
        // bad length mustn't make room for more.
        match usize::try_from(n) {
            Ok(n) if n <= self.rest.len() => Ok(n),
            _ => Err(format!("a length of {n}, past the end")),
        }
    }

    pub(crate) fn floats<const N: usize>(&mut self) -> Result<[f32; N]> {
        let mut out = [0.0; N];
        for v in &mut out {
            *v = self.f32()?;
        }
        Ok(out)
    }

    pub(crate) fn pod<T: Pod>(&mut self) -> Result<Vec<T>> {
        let n = self.len()?;
        let bytes = n
            .checked_mul(size_of::<T>())
            .ok_or_else(|| format!("{n} items, too many"))?;
        // Copied out: the bytes needn't be aligned for `T`.
        Ok(bytemuck::pod_collect_to_vec(self.take(bytes)?))
    }

    pub(crate) fn str(&mut self) -> Result<String> {
        String::from_utf8(self.pod()?).map_err(|_| "text that isn't UTF-8".into())
    }

    pub(crate) fn get<T: Wire>(&mut self) -> Result<T> {
        T::get(self)
    }

    pub(crate) fn some<T>(
        &mut self,
        get: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<Option<T>> {
        Ok(match self.bool()? {
            true => Some(get(self)?),
            false => None,
        })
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

impl Wire for String {
    fn put(&self, out: &mut Out) {
        out.str(self);
    }

    fn get(input: &mut In<'_>) -> Result<Self> {
        input.str()
    }
}

impl Wire for bool {
    fn put(&self, out: &mut Out) {
        out.bool(*self);
    }

    fn get(input: &mut In<'_>) -> Result<Self> {
        input.bool()
    }
}

/// A result whose error is a message, as calls' are.
impl<T: Wire> Wire for std::result::Result<T, String> {
    fn put(&self, out: &mut Out) {
        out.bool(self.is_ok());
        match self {
            Ok(value) => value.put(out),
            Err(why) => out.str(why),
        }
    }

    fn get(input: &mut In<'_>) -> Result<Self> {
        Ok(match input.bool()? {
            true => Ok(T::get(input)?),
            false => Err(input.str()?),
        })
    }
}

impl<T: Wire> Wire for Vec<T> {
    fn put(&self, out: &mut Out) {
        out.len(self.len());
        for item in self {
            item.put(out);
        }
    }

    fn get(input: &mut In<'_>) -> Result<Self> {
        let n = input.len()?;
        (0..n).map(|_| T::get(input)).collect()
    }
}

/// A cloud; without `values`, the higher SH coefficients are left out but
/// their count kept (a job that didn't ask for them).
pub(crate) fn put_cloud(out: &mut Out, cloud: &SplatCloud, values: bool) {
    out.pod(&cloud.positions);
    out.pod(&cloud.scales);
    out.pod(&cloud.rotations);
    out.pod(&cloud.opacities);
    out.pod(&cloud.sh_dc);
    out.len(cloud.sh_rest_count);
    out.bool(values);
    if values {
        out.pod(&cloud.sh_rest);
    }
    out.some(cloud.filter_3d.as_ref(), |out, filter| out.pod(filter));
}

/// A cloud [`put_cloud`] wrote. One without its higher SH coefficients
/// ([`put_cloud`]'s `values`) is only taken if `partial`: it has fewer than
/// its count says, which everything else would trip on.
pub(crate) fn get_cloud(input: &mut In<'_>, partial: bool) -> Result<SplatCloud> {
    let cloud = SplatCloud {
        positions: input.pod()?,
        scales: input.pod()?,
        rotations: input.pod()?,
        opacities: input.pod()?,
        sh_dc: input.pod()?,
        sh_rest_count: input.len()?,
        sh_rest: match input.bool()? {
            true => input.pod()?,
            false if partial => Vec::new(),
            false => return Err("a cloud without its higher SH coefficients".into()),
        },
        filter_3d: input.some(In::pod)?,
    };
    let n = cloud.positions.len();
    let agree = cloud.scales.len() == n
        && cloud.rotations.len() == n
        && cloud.opacities.len() == n
        && cloud.sh_dc.len() == n
        && (cloud.sh_rest.len() == n * cloud.sh_rest_count || cloud.sh_rest.is_empty() && partial)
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

fn put_vec3(out: &mut Out, v: Vec3) {
    out.floats(&v.to_array());
}

fn get_vec3(input: &mut In<'_>) -> Result<Vec3> {
    Ok(Vec3::from_array(input.floats()?))
}

fn wrap(w: Wrap) -> u8 {
    match w {
        Wrap::Repeat => 0,
        Wrap::MirroredRepeat => 1,
        Wrap::ClampToEdge => 2,
    }
}

fn get_wrap(input: &mut In<'_>) -> Result<Wrap> {
    Ok(match input.u8()? {
        0 => Wrap::Repeat,
        1 => Wrap::MirroredRepeat,
        2 => Wrap::ClampToEdge,
        n => return Err(format!("wrap {n}")),
    })
}

fn filter(f: Filter) -> u8 {
    match f {
        Filter::Nearest => 0,
        Filter::Linear => 1,
    }
}

fn get_filter(input: &mut In<'_>) -> Result<Filter> {
    Ok(match input.u8()? {
        0 => Filter::Nearest,
        1 => Filter::Linear,
        n => return Err(format!("filter {n}")),
    })
}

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
        out.len(textures.len());
        for texture in &textures {
            out.str(&texture.name);
            out.u32(texture.width);
            out.u32(texture.height);
            out.pod(&texture.pixels);
        }
        let put_ref = |out: &mut Out, used: Option<&TextureRef>| {
            out.some(used, |out, used| {
                out.u32(texture_of[&Arc::as_ptr(&used.texture)]);
                let s = used.sampler;
                for v in [
                    wrap(s.wrap_u),
                    wrap(s.wrap_v),
                    filter(s.mag),
                    filter(s.min),
                    filter(s.mip),
                ] {
                    out.u8(v);
                }
                out.u32(used.uv_set);
                out.floats(bytemuck::cast_ref::<_, [f32; 6]>(&used.transform));
            });
        };
        out.len(materials.len());
        for m in &materials {
            out.str(&m.name);
            out.floats(&m.base_color);
            put_ref(out, m.base_color_texture.as_ref());
            out.f32(m.metallic);
            out.f32(m.roughness);
            put_ref(out, m.metallic_roughness_texture.as_ref());
            put_ref(out, m.normal_texture.as_ref());
            out.f32(m.normal_scale);
            put_ref(out, m.occlusion_texture.as_ref());
            out.f32(m.occlusion_strength);
            out.floats(&m.emissive);
            put_ref(out, m.emissive_texture.as_ref());
            match m.alpha_mode {
                AlphaMode::Opaque => out.u8(0),
                AlphaMode::Mask(cutoff) => {
                    out.u8(1);
                    out.f32(cutoff);
                }
                AlphaMode::Blend => out.u8(2),
            }
            out.bool(m.double_sided);
            out.bool(m.unlit);
        }
        out.len(meshes.len());
        for mesh in &meshes {
            out.str(&mesh.name);
            out.len(mesh.primitives.len());
            for p in &mesh.primitives {
                out.pod(&p.positions);
                out.pod(&p.normals);
                for uvs in &p.uvs {
                    out.some(uvs.as_ref(), |out, uvs| out.pod(uvs));
                }
                out.some(p.colors.as_ref(), |out, colors| out.pod(colors));
                out.some(p.tangents.as_ref(), |out, tangents| out.pod(tangents));
                out.pod(&p.indices);
                out.u32(material_of[&Arc::as_ptr(&p.material)]);
                put_vec3(out, p.min);
                put_vec3(out, p.max);
            }
        }
        out.len(self.nodes.len());
        for node in &self.nodes {
            out.str(&node.name);
            out.some(node.parent.as_ref(), |out, parent| out.len(*parent));
            out.floats(&node.local.to_cols_array());
            out.some(node.mesh.as_ref(), |out, mesh| {
                out.u32(mesh_of[&Arc::as_ptr(mesh)]);
            });
            out.bool(node.visible);
            out.floats(&node.tint.to_cols_array());
            out.f32(node.opacity);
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
            let (name, width, height) = (input.str()?, input.u32()?, input.u32()?);
            let pixels: Vec<u8> = input.pod()?;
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
            input.some(|input| {
                let texture = item(&textures, input.u32()?, "texture")?;
                let sampler = Sampler {
                    wrap_u: get_wrap(input)?,
                    wrap_v: get_wrap(input)?,
                    mag: get_filter(input)?,
                    min: get_filter(input)?,
                    mip: get_filter(input)?,
                };
                let uv_set = input.u32()?;
                let transform: [f32; 6] = input.floats()?;
                Ok(TextureRef {
                    texture,
                    sampler,
                    uv_set,
                    transform: bytemuck::cast(transform),
                })
            })
        };
        let n = input.len()?;
        let mut materials = Vec::with_capacity(n);
        for _ in 0..n {
            materials.push(Arc::new(Material {
                id: Id::new(),
                name: input.str()?,
                base_color: input.floats()?,
                base_color_texture: get_ref(input)?,
                metallic: input.f32()?,
                roughness: input.f32()?,
                metallic_roughness_texture: get_ref(input)?,
                normal_texture: get_ref(input)?,
                normal_scale: input.f32()?,
                occlusion_texture: get_ref(input)?,
                occlusion_strength: input.f32()?,
                emissive: input.floats()?,
                emissive_texture: get_ref(input)?,
                alpha_mode: match input.u8()? {
                    0 => AlphaMode::Opaque,
                    1 => AlphaMode::Mask(input.f32()?),
                    2 => AlphaMode::Blend,
                    n => return Err(format!("alpha mode {n}")),
                },
                double_sided: input.bool()?,
                unlit: input.bool()?,
            }));
        }
        let n = input.len()?;
        let mut meshes = Vec::with_capacity(n);
        for _ in 0..n {
            let name = input.str()?;
            let count = input.len()?;
            let mut primitives = Vec::with_capacity(count);
            for _ in 0..count {
                let positions: Vec<[f32; 3]> = input.pod()?;
                let vertices = positions.len();
                let primitive = Primitive {
                    id: Id::new(),
                    positions,
                    normals: input.pod()?,
                    uvs: [input.some(In::pod)?, input.some(In::pod)?],
                    colors: input.some(In::pod)?,
                    tangents: input.some(In::pod)?,
                    indices: input.pod()?,
                    material: item(&materials, input.u32()?, "material")?,
                    min: get_vec3(input)?,
                    max: get_vec3(input)?,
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
            let name = input.str()?;
            let parent = input.some(In::len)?;
            if parent.is_some_and(|parent| parent >= at) {
                return Err(format!("node {name}'s parent doesn't come before it"));
            }
            nodes.push(MeshNode {
                name,
                parent,
                local: Mat4::from_cols_array(&input.floats()?),
                mesh: input.some(|input| item(&meshes, input.u32()?, "mesh"))?,
                visible: input.bool()?,
                tint: Mat3::from_cols_array(&input.floats()?),
                opacity: input.f32()?,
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
