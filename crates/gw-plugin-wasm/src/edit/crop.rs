//! A layer's crop: the `crop-volume` resource that `layer.crop` gives and
//! `set-layer-crop` takes.

use gw_plugin_api::gw_core::Trs;
use gw_plugin_api::gw_core::crop::{CropShape, CropVolume};

use super::checks::{rotation_from, vector};
use crate::bindings::gausswerk::plugin::host::HostCropVolume;
use crate::bindings::gausswerk::plugin::types::{Quaternion, Vector};
use crate::engine::{self, HostResult, Resource};
use crate::host::State;
use crate::registry::named;

/// The shapes by name (see `crop-volume.shape` in the WIT file).
pub(crate) fn shapes() -> [(&'static str, CropShape); 2] {
    CropShape::ALL.map(|shape| (shape_name(shape), shape))
}

fn shape_name(shape: CropShape) -> &'static str {
    match shape {
        CropShape::Box => "box",
        CropShape::Sphere => "sphere",
    }
}

fn shape_named(name: &str) -> Result<CropShape, String> {
    named(&shapes(), name).ok_or_else(|| format!("no crop shape `{name}`"))
}

/// `volume` placed there, or why it can't be.
fn placed(
    volume: CropVolume,
    translation: Vector,
    rotation: Quaternion,
    scale: Vector,
) -> Result<CropVolume, String> {
    let volume = CropVolume {
        volume: Trs {
            translation: vector("translation", translation)?,
            rotation: rotation_from(rotation)?,
            scale: vector("scale", scale)?,
        },
        ..volume
    };
    match volume.is_valid() {
        true => Ok(volume),
        false => Err("a crop volume with a scale of zero".into()),
    }
}

/// The volume `make-crop-volume` makes, or why it can't.
pub(super) fn volume(
    shape: &str,
    translation: Vector,
    rotation: Quaternion,
    scale: Vector,
) -> Result<CropVolume, String> {
    let volume = CropVolume {
        shape: shape_named(shape)?,
        volume: Trs::IDENTITY,
        cut: false,
        enabled: true,
    };
    placed(volume, translation, rotation, scale)
}

/// The host's side of a `crop-volume` handle: the plugin's copy of one.
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct CropVolumeCopy(pub(crate) CropVolume);

impl State {
    fn crop_volume(
        &mut self,
        volume: &Resource<CropVolumeCopy>,
    ) -> engine::Result<&mut CropVolume> {
        Ok(&mut self.table.get_mut(volume)?.0)
    }
}

impl HostCropVolume for State {
    fn shape(&mut self, volume: Resource<CropVolumeCopy>) -> engine::Result<String> {
        Ok(shape_name(self.crop_volume(&volume)?.shape).into())
    }

    fn translation(&mut self, volume: Resource<CropVolumeCopy>) -> engine::Result<Vector> {
        Ok(self.crop_volume(&volume)?.volume.translation.into())
    }

    fn rotation(&mut self, volume: Resource<CropVolumeCopy>) -> engine::Result<Quaternion> {
        let q = self.crop_volume(&volume)?.volume.rotation;
        Ok((q.w, q.x, q.y, q.z))
    }

    fn scale(&mut self, volume: Resource<CropVolumeCopy>) -> engine::Result<Vector> {
        Ok(self.crop_volume(&volume)?.volume.scale.into())
    }

    fn cut(&mut self, volume: Resource<CropVolumeCopy>) -> engine::Result<bool> {
        Ok(self.crop_volume(&volume)?.cut)
    }

    fn enabled(&mut self, volume: Resource<CropVolumeCopy>) -> engine::Result<bool> {
        Ok(self.crop_volume(&volume)?.enabled)
    }

    fn set_shape(&mut self, volume: Resource<CropVolumeCopy>, shape: String) -> HostResult {
        let volume = self.crop_volume(&volume)?;
        Ok(shape_named(&shape).map(|shape| volume.shape = shape))
    }

    fn set_placement(
        &mut self,
        volume: Resource<CropVolumeCopy>,
        translation: Vector,
        rotation: Quaternion,
        scale: Vector,
    ) -> HostResult {
        let volume = self.crop_volume(&volume)?;
        Ok(placed(*volume, translation, rotation, scale).map(|placed| *volume = placed))
    }

    fn set_cut(&mut self, volume: Resource<CropVolumeCopy>, on: bool) -> engine::Result<()> {
        self.crop_volume(&volume)?.cut = on;
        Ok(())
    }

    fn set_enabled(&mut self, volume: Resource<CropVolumeCopy>, on: bool) -> engine::Result<()> {
        self.crop_volume(&volume)?.enabled = on;
        Ok(())
    }

    fn drop(&mut self, volume: Resource<CropVolumeCopy>) -> engine::Result<()> {
        self.table.delete(volume)?;
        Ok(())
    }
}
