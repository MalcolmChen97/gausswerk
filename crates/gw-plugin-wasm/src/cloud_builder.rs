//! A cloud a plugin builds a chunk at a time (`cloud-builder`): a splat format's
//! for the file it reads, or the plugin's own for a new layer.

use gw_plugin_api::SplatFile;
use gw_plugin_api::gw_core::SplatCloud;

use crate::bindings::gausswerk::plugin::splat_io::{HostCloudBuilder, Splats};
use crate::edit::checks::{check_sh, normalize};
use crate::engine::{self, HostResult, Resource};
use crate::host::State;
use crate::room::{Room, Share};

/// Values per splat besides the higher SH coefficients: position, scale,
/// rotation, opacity and DC color.
const BASE_VALUES: usize = 3 + 3 + 4 + 1 + 3;

/// The host's side of a `cloud-builder` handle: the splats added so far.
#[expect(unreachable_pub, reason = "`bindgen!` re-exports it with `pub use`")]
pub struct CloudBuilder {
    /// `None` before the first splats, which say how many SH coefficients
    /// each has.
    cloud: Option<SplatCloud>,
    antialiased: bool,
    /// For a file being read, whose splats the app's loader checks; the
    /// plugin's own are checked as they come.
    reading: bool,
    held: Share,
}

impl CloudBuilder {
    fn new(room: &Room) -> Self {
        Self {
            cloud: None,
            antialiased: false,
            reading: false,
            held: room.share(),
        }
    }

    /// One for a file being read.
    pub(crate) fn reading(room: &Room) -> Self {
        Self {
            reading: true,
            ..Self::new(room)
        }
    }

    fn add(&mut self, mut splats: Splats) -> Result<(), String> {
        let n = splats.opacities.len();
        if n == 0 {
            return Ok(());
        }
        let sh = splats.sh_rest.len() / n;
        let agree = splats.positions.len() == 3 * n
            && splats.scales.len() == 3 * n
            && splats.rotations.len() == 4 * n
            && splats.colors.len() == 3 * n
            && splats.sh_rest.len() == sh * n;
        if !agree {
            return Err("the splats' lists don't agree on how many there are".into());
        }
        check_sh(sh)?;
        if !self.reading {
            check(&mut splats)?;
        }
        let cloud = self
            .cloud
            .get_or_insert_with(|| SplatCloud::with_capacity(0, sh));
        if cloud.sh_rest_count() != sh {
            return Err(format!(
                "{sh} higher SH coefficients per splat, after {}",
                cloud.sh_rest_count()
            ));
        }
        self.held.take(n * (BASE_VALUES + sh) * size_of::<f32>())?;
        // `as_chunks` views a flat list as `[f32; N]` items (the rest, here
        // empty, is returned too), which is how `SplatCloud` stores them.
        cloud
            .positions
            .extend_from_slice(splats.positions.as_chunks().0);
        cloud.scales.extend_from_slice(splats.scales.as_chunks().0);
        cloud
            .rotations
            .extend_from_slice(splats.rotations.as_chunks().0);
        cloud.opacities.extend_from_slice(&splats.opacities);
        cloud.sh_dc.extend_from_slice(splats.colors.as_chunks().0);
        cloud.sh_rest.extend_from_slice(&splats.sh_rest);
        Ok(())
    }

    pub(crate) fn finish(self) -> SplatFile {
        SplatFile {
            cloud: (self.cloud).unwrap_or_else(|| SplatCloud::with_capacity(0, 0)),
            antialiased: self.antialiased,
        }
    }
}

/// Turns away values that aren't finite, and normalizes the rotations.
fn check(splats: &mut Splats) -> Result<(), String> {
    let lists = [
        ("positions", &splats.positions),
        ("scales", &splats.scales),
        ("rotations", &splats.rotations),
        ("opacities", &splats.opacities),
        ("colors", &splats.colors),
        ("sh-rest", &splats.sh_rest),
    ];
    for (name, list) in lists {
        if !list.iter().all(|v| v.is_finite()) {
            return Err(format!("`{name}` has values that aren't finite"));
        }
    }
    let rotations = splats.rotations.as_chunks_mut().0;
    rotations.iter_mut().try_for_each(normalize)
}

impl State {
    fn cloud_builder(
        &mut self,
        builder: &Resource<CloudBuilder>,
    ) -> engine::Result<&mut CloudBuilder> {
        Ok(self.table.get_mut(builder)?)
    }
}

impl HostCloudBuilder for State {
    fn new(&mut self) -> engine::Result<Resource<CloudBuilder>> {
        let builder = CloudBuilder::new(&self.builders);
        Ok(self.table.push(builder)?)
    }

    fn add(&mut self, builder: Resource<CloudBuilder>, splats: Splats) -> HostResult {
        Ok(self.cloud_builder(&builder)?.add(splats))
    }

    fn set_antialiased(&mut self, builder: Resource<CloudBuilder>, on: bool) -> engine::Result<()> {
        self.cloud_builder(&builder)?.antialiased = on;
        Ok(())
    }

    fn drop(&mut self, builder: Resource<CloudBuilder>) -> engine::Result<()> {
        self.table.delete(builder)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `n` splats alike, rotated by `q`.
    fn splats(n: usize, q: [f32; 4]) -> Splats {
        Splats {
            positions: vec![1.0; 3 * n],
            scales: vec![-3.0; 3 * n],
            rotations: q.repeat(n),
            opacities: vec![0.0; n],
            colors: vec![0.5; 3 * n],
            sh_rest: Vec::new(),
        }
    }

    #[test]
    fn a_layers_splats_are_checked_as_they_come_and_a_files_are_not() {
        let room = Room::new(1 << 20);
        let mut own = CloudBuilder::new(&room);
        assert_eq!(own.add(splats(2, [2.0, 0.0, 0.0, 0.0])), Ok(()));
        let nan = || Splats {
            opacities: vec![f32::NAN],
            ..splats(1, [1.0, 0.0, 0.0, 0.0])
        };
        assert!(own.add(nan()).unwrap_err().contains("`opacities`"));
        let zero = own.add(splats(1, [0.0; 4])).unwrap_err();
        assert!(zero.contains("zero length"), "{zero}");
        let cloud = own.finish().cloud;
        assert_eq!(cloud.rotations, [[1.0, 0.0, 0.0, 0.0]; 2]);
        assert_eq!(room.used(), 0, "given back");

        let mut file = CloudBuilder::reading(&room);
        assert_eq!(file.add(nan()), Ok(()));
        assert_eq!(file.finish().cloud.len(), 1);
    }

    #[test]
    fn chunks_share_the_plugins_room() {
        let one = BASE_VALUES * size_of::<f32>();
        let room = Room::new(2 * one);
        let (mut a, mut b) = (CloudBuilder::new(&room), CloudBuilder::new(&room));
        let splat = || splats(1, [1.0, 0.0, 0.0, 0.0]);
        assert_eq!((a.add(splat()), b.add(splat())), (Ok(()), Ok(())));
        assert!(a.add(splat()).unwrap_err().contains("larger than"));
        drop(b);
        assert_eq!(a.add(splat()), Ok(()));
    }
}
