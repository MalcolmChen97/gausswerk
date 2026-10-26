//! The built-in splat formats (3DGS PLY, SPZ, `.splat`, SOG), registered like
//! any plugin's: thin adapters over `gw_io`.

use gw_core::SplatCloud;
use gw_io::Format;
use gw_plugin_api::{Registry, SplatFile, SplatFormat};

struct IoFormat {
    format: Format,
    /// [`Format::extension`], as the slice [`SplatFormat::extensions`] returns.
    extension: [&'static str; 1],
}

impl SplatFormat for IoFormat {
    fn name(&self) -> &str {
        self.format.description()
    }

    fn extensions(&self) -> &[&str] {
        &self.extension
    }

    fn sniff(&self, data: &[u8]) -> bool {
        self.format.sniff(data)
    }

    fn can_read(&self) -> bool {
        true
    }

    fn can_write(&self) -> bool {
        true
    }

    fn read(&self, data: &[u8]) -> Result<SplatFile, String> {
        let imported = gw_io::read_format(self.format, data).map_err(|e| e.to_string())?;
        Ok(SplatFile {
            cloud: imported.cloud,
            antialiased: imported.antialiased,
        })
    }

    fn write(
        &self,
        cloud: &SplatCloud,
        antialiased: bool,
        mut out: &mut dyn std::io::Write,
    ) -> Result<(), String> {
        gw_io::write(self.format, cloud, antialiased, &mut out).map_err(|e| e.to_string())
    }
}

pub(crate) fn register(registry: &mut Registry) {
    for format in Format::ALL {
        registry.register_format(IoFormat {
            format,
            extension: [format.extension()],
        });
    }
}
