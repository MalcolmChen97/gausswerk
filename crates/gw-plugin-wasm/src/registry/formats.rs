//! The file formats a plugin adds: checking them, and the setters of their
//! handles.

use super::{FormatHandle, FormatSpec, MESH, ONLY_IN_REGISTER, Registered};
use crate::bindings::gausswerk::plugin::registry::HostFormat;
use crate::engine::{self, HostResult, Resource, format_err};
use crate::host::State;

/// A format's spec, checked.
pub(super) fn format_spec(
    id: String,
    name: String,
    extensions: Vec<String>,
    reads: bool,
    writes: bool,
) -> Result<FormatSpec, String> {
    if extensions.is_empty() {
        return Err(format!("format {id}: no extensions"));
    }
    if let Some(bad) = extensions
        .iter()
        .find(|e| e.is_empty() || e.starts_with('.') || e.chars().any(char::is_uppercase))
    {
        return Err(format!(
            "format {id}: extension {bad:?} (lower case, without the dot)"
        ));
    }
    if !reads && !writes {
        return Err(format!("format {id}: neither reads nor writes"));
    }
    Ok(FormatSpec {
        id,
        name,
        extensions,
        magic: Vec::new(),
        sniffed: false,
        reads,
        writes,
        y_up: true,
    })
}

impl HostFormat for State {
    fn set_magic(&mut self, format: Resource<FormatHandle>, bytes: Vec<u8>) -> HostResult {
        if !self.registry.open {
            return Ok(Err(ONLY_IN_REGISTER.into()));
        }
        format_of(&mut self.registry.registered, &format)?.magic = bytes;
        Ok(Ok(()))
    }

    fn set_sniffed(&mut self, format: Resource<FormatHandle>) -> HostResult {
        if !self.registry.open {
            return Ok(Err(ONLY_IN_REGISTER.into()));
        }
        let format = format_of(&mut self.registry.registered, &format)?;
        if !format.reads {
            return Ok(Err(format!("format {}: doesn't read files", format.id)));
        }
        format.sniffed = true;
        Ok(Ok(()))
    }

    fn set_y_up(&mut self, format: Resource<FormatHandle>, on: bool) -> HostResult {
        if !self.registry.open {
            return Ok(Err(ONLY_IN_REGISTER.into()));
        }
        if format.rep() < MESH {
            return Ok(Err("only mesh formats are written Y up".into()));
        }
        format_of(&mut self.registry.registered, &format)?.y_up = on;
        Ok(Ok(()))
    }

    fn drop(&mut self, _: Resource<FormatHandle>) -> engine::Result<()> {
        Ok(())
    }
}

/// The format `handle` names.
fn format_of<'a>(
    registered: &'a mut Registered,
    handle: &Resource<FormatHandle>,
) -> engine::Result<&'a mut FormatSpec> {
    let rep = handle.rep();
    let found = match rep.checked_sub(MESH) {
        Some(i) => registered.mesh_formats.get_mut(i as usize),
        None => registered.formats.get_mut(rep as usize),
    };
    found.ok_or_else(|| format_err!("no format {rep}"))
}
