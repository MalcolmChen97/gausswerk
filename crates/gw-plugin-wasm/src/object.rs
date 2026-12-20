//! Objects of the scene as plugins name them (`object-ref`): a kind by
//! name and the indices that find it, so a kind can be added without a new
//! record.

use gw_plugin_api::ActiveObject;

use crate::bindings::gausswerk::plugin::types::ObjectRef;

/// The kinds, as `wit/names.txt`'s `[object]` set lists them.
#[cfg(test)]
const KINDS: [&str; 7] = [
    "scene",
    "layer",
    "mesh-node",
    "crop-volume",
    "measurement",
    "view",
    "path",
];

/// `object` as the WIT has it.
pub(crate) fn to_wit(object: ActiveObject) -> ObjectRef {
    let at = |indices: &[usize]| indices.iter().map(|&i| i as u32).collect();
    let (kind, at) = match object {
        ActiveObject::Scene => ("scene", Vec::new()),
        ActiveObject::Layer(layer) => ("layer", at(&[layer])),
        ActiveObject::Node { layer, node } => ("mesh-node", at(&[layer, node])),
        ActiveObject::CropVolume { layer, volume } => ("crop-volume", at(&[layer, volume])),
        ActiveObject::Measurement(i) => ("measurement", at(&[i])),
        ActiveObject::View(i) => ("view", at(&[i])),
        ActiveObject::Path(i) => ("path", at(&[i])),
        // A kind this host doesn't name yet: plugins skip kinds they don't
        // know, as the WIT file says.
        _ => ("other", Vec::new()),
    };
    ObjectRef {
        kind: kind.into(),
        at,
    }
}

/// The object `object` names, or why it names none.
pub(crate) fn from_wit(object: &ObjectRef) -> Result<ActiveObject, String> {
    let takes = |count: usize| match object.at.len() == count {
        true => Ok(()),
        false => Err(format!(
            "a {} takes {count} indices, not {}",
            object.kind,
            object.at.len()
        )),
    };
    let at = |k: usize| object.at[k] as usize;
    Ok(match object.kind.as_str() {
        "scene" => takes(0).map(|()| ActiveObject::Scene)?,
        "layer" => takes(1).map(|()| ActiveObject::Layer(at(0)))?,
        "mesh-node" => takes(2).map(|()| ActiveObject::Node {
            layer: at(0),
            node: at(1),
        })?,
        "crop-volume" => takes(2).map(|()| ActiveObject::CropVolume {
            layer: at(0),
            volume: at(1),
        })?,
        "measurement" => takes(1).map(|()| ActiveObject::Measurement(at(0)))?,
        "view" => takes(1).map(|()| ActiveObject::View(at(0)))?,
        "path" => takes(1).map(|()| ActiveObject::Path(at(0)))?,
        kind => return Err(format!("no kind of object {kind:?}")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_kinds_are_names_txt_s() {
        assert_eq!(
            KINDS.into_iter().collect::<std::collections::BTreeSet<_>>(),
            crate::names::set("object")
        );
    }

    #[test]
    fn objects_go_there_and_back() {
        let objects = [
            ActiveObject::Scene,
            ActiveObject::Layer(2),
            ActiveObject::Node { layer: 1, node: 3 },
            ActiveObject::CropVolume {
                layer: 0,
                volume: 4,
            },
            ActiveObject::Measurement(5),
            ActiveObject::View(6),
            ActiveObject::Path(7),
        ];
        for object in objects {
            let named = to_wit(object);
            assert!(KINDS.contains(&named.kind.as_str()), "{named:?}");
            assert_eq!(from_wit(&named), Ok(object));
        }
        let two = ObjectRef {
            kind: "measurement".into(),
            at: vec![1, 2],
        };
        assert_eq!(
            from_wit(&two),
            Err("a measurement takes 1 indices, not 2".into())
        );
        let tree = ObjectRef {
            kind: "tree".into(),
            at: Vec::new(),
        };
        assert!(from_wit(&tree).is_err());
    }
}
