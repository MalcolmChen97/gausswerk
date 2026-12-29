//! What a plugin says about itself, read without running it: a custom
//! section named `gausswerk:manifest` holding JSON (see `docs/plugins/sharing.md`,
//! "Manifest"). Its id names the plugin across file names, updates and
//! (later) catalogs; its reasons tell the user why it wants each right.
//! The rights themselves still come from its imports (see `rights.rs`):
//! the manifest only explains them.
//!
//! A plugin without the section, or whose section isn't right, isn't
//! loaded: its settings and its data in projects are kept by the id, so
//! one without (known by its file name, say) would lose them to a rename.

use std::collections::BTreeMap;

use serde::Deserialize;
use wasmparser::{Parser, Payload};

use crate::rights::Right;

/// The custom section's name.
pub(crate) const SECTION: &str = "gausswerk:manifest";

/// The most bytes a manifest may have.
pub(crate) const MAX_BYTES: usize = 16 * 1024;

/// A plugin's manifest, checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    /// Who made it and what it is, as `author.plugin` (lowercase letters,
    /// digits, `-` and `_`, in two or more parts joined by dots): the
    /// same for every version of the plugin, and no other's.
    pub id: String,
    /// Its version, as its author numbers them (semver, say).
    pub version: String,
    /// Its name, as the app shows it.
    pub name: String,
    /// What it does, in a sentence or two.
    pub description: Option<String>,
    /// Where to read more about it: an `https://` or `http://` URL.
    pub homepage: Option<String>,
    /// Why it wants each right (some or all of them), in its words.
    pub reasons: BTreeMap<Right, String>,
}

/// The JSON, before it's checked. Fields it doesn't know are skipped, so
/// a later version of the app can add some.
#[derive(Deserialize)]
struct Raw {
    id: String,
    version: String,
    name: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    homepage: Option<String>,
    /// Right keys ([`Right::key`]) to reasons.
    #[serde(default)]
    rights: BTreeMap<String, String>,
}

/// The manifest in `component` (a component's bytes), if it has one.
pub(crate) fn read(component: &[u8]) -> Result<Option<Manifest>, String> {
    // `parse_all` goes into the core modules inside the component too: a
    // section a Rust plugin adds (`#[link_section]`) lands in its module.
    let mut found = None;
    for payload in Parser::new(0).parse_all(component) {
        let payload = payload.map_err(|e| e.to_string())?;
        if let Payload::CustomSection(section) = payload
            && section.name() == SECTION
        {
            if found.is_some() {
                return Err(format!("more than one `{SECTION}` section"));
            }
            found = Some(section.data());
        }
    }
    found.map(parse).transpose()
}

/// A manifest from its section's bytes, checked.
pub(crate) fn parse(bytes: &[u8]) -> Result<Manifest, String> {
    if bytes.len() > MAX_BYTES {
        return Err(format!("larger than {} kB", MAX_BYTES / 1024));
    }
    let raw: Raw = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    let id = raw.id;
    check_id(&id)?;
    line("version", &raw.version, 32)?;
    if !raw
        .version
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'))
    {
        return Err(format!(
            "version {:?}: only letters, digits, `.`, `-` and `+`",
            raw.version
        ));
    }
    line("name", &raw.name, 64)?;
    if let Some(description) = &raw.description {
        text("description", description, 500)?;
    }
    if let Some(homepage) = &raw.homepage {
        line("homepage", homepage, 200)?;
        let web = homepage.starts_with("https://") || homepage.starts_with("http://");
        if !web || homepage.contains(char::is_whitespace) {
            return Err(format!("homepage {homepage:?} isn't an http(s) URL"));
        }
    }
    let mut reasons = BTreeMap::new();
    for (key, reason) in raw.rights {
        let right = Right::from_key(&key).ok_or_else(|| {
            let known: Vec<_> = Right::ALL.iter().map(|r| r.key()).collect();
            format!("no right {key:?} (there are {})", known.join(", "))
        })?;
        text(&format!("the reason for {key:?}"), &reason, 300)?;
        reasons.insert(right, reason);
    }
    Ok(Manifest {
        id,
        version: raw.version,
        name: raw.name,
        description: raw.description,
        homepage: raw.homepage,
        reasons,
    })
}

/// Fails unless `id` can name what a plugin registers: lowercase letters,
/// digits, `-` and `_`, 64 characters at most. The host puts the plugin's id
/// and a slash before it, and saves settings under both.
pub(crate) fn check_item_id(id: &str) -> Result<(), String> {
    let fits = |c: char| matches!(c, 'a'..='z' | '0'..='9' | '-' | '_');
    if (1..=64).contains(&id.len()) && id.chars().all(fits) {
        Ok(())
    } else {
        Err(format!(
            "id {id:?} isn't 1 to 64 lowercase letters, digits, `-` and `_`"
        ))
    }
}

/// `author.plugin`: two or more parts of lowercase letters, digits, `-`
/// and `_`, joined by dots, 64 characters at most.
fn check_id(id: &str) -> Result<(), String> {
    let part = |p: &str| {
        !p.is_empty()
            && p.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    };
    if id.len() <= 64 && id.split('.').count() >= 2 && id.split('.').all(part) {
        Ok(())
    } else {
        Err(format!(
            "id {id:?} isn't `author.plugin` (lowercase letters, digits, `-` and `_`, in two \
             or more parts joined by dots, 64 characters at most)"
        ))
    }
}

/// A one-line field: not empty, no control characters, `max` characters at
/// most.
fn line(field: &str, value: &str, max: usize) -> Result<(), String> {
    text(field, value, max)?;
    if value.contains('\n') {
        return Err(format!("{field} has more than one line"));
    }
    Ok(())
}

/// A text field: not empty (or only spaces), no control characters but
/// line breaks, `max` characters at most.
fn text(field: &str, value: &str, max: usize) -> Result<(), String> {
    if value.trim().is_empty() {
        Err(format!("{field} is empty"))
    } else if value.chars().count() > max {
        Err(format!("{field} is longer than {max} characters"))
    } else if value.chars().any(|c| c.is_control() && c != '\n') {
        Err(format!("{field} has control characters"))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_manifest_is_read_with_what_it_leaves_out_empty() {
        let full = br#"{
            "id": "someone.trees",
            "version": "1.2.0-beta+3",
            "name": "Trees",
            "description": "Finds trees.\nAnd counts them.",
            "homepage": "https://example.com/trees",
            "rights": { "edit": "Deletes the trees it finds.", "jobs": "Counts in the background." },
            "later": "a field from a later version"
        }"#;
        let manifest = parse(full).unwrap();
        assert_eq!(manifest.id, "someone.trees");
        assert_eq!(manifest.version, "1.2.0-beta+3");
        assert_eq!(manifest.name, "Trees");
        assert_eq!(
            manifest.homepage.as_deref(),
            Some("https://example.com/trees")
        );
        assert_eq!(
            manifest.reasons.keys().copied().collect::<Vec<_>>(),
            [Right::Edit, Right::Jobs]
        );

        let least = parse(br#"{"id": "a.b", "version": "1", "name": "B"}"#).unwrap();
        assert_eq!((least.description, least.homepage), (None, None));
        assert!(least.reasons.is_empty());
    }

    #[test]
    fn an_items_id_is_one_part_without_the_plugins() {
        for id in ["faint", "box-select", "a_2", &"x".repeat(64)] {
            assert_eq!(check_item_id(id), Ok(()), "{id}");
        }
        for id in [
            "",
            "Faint",
            "you.trees/faint",
            "a b",
            "a.b",
            "é",
            &"x".repeat(65),
        ] {
            assert!(check_item_id(id).is_err(), "{id}");
        }
    }

    #[test]
    fn a_manifest_that_isnt_right_says_why() {
        let error = |json: &str| parse(json.as_bytes()).unwrap_err();
        assert!(error("{").contains("EOF"));
        assert!(error(r#"{"version": "1", "name": "B"}"#).contains("missing field `id`"));
        assert!(error(r#"{"id": "a.b", "version": "1"}"#).contains("missing field `name`"));
        for id in [
            "trees",
            "Someone.trees",
            "someone..trees",
            "some one.trees",
            ".a.b",
        ] {
            let e = error(&format!(r#"{{"id": "{id}", "version": "1", "name": "B"}}"#));
            assert!(e.contains("isn't `author.plugin`"), "{id}: {e}");
        }
        assert!(error(r#"{"id": "a.b", "version": "", "name": "B"}"#).contains("version is empty"));
        assert!(error(r#"{"id": "a.b", "version": "1 2", "name": "B"}"#).contains("only letters"));
        assert!(error(r#"{"id": "a.b", "version": "1", "name": "A\nB"}"#).contains("one line"));
        let homepage =
            error(r#"{"id": "a.b", "version": "1", "name": "B", "homepage": "file:///etc"}"#);
        assert!(homepage.contains("isn't an http(s) URL"), "{homepage}");
        let right = error(r#"{"id": "a.b", "version": "1", "name": "B", "rights": {"edti": "x"}}"#);
        assert!(right.contains(r#"no right "edti" (there are scene, edit, jobs, files, dialogs)"#));
        let long = "x".repeat(301);
        let reason = error(&format!(
            r#"{{"id": "a.b", "version": "1", "name": "B", "rights": {{"edit": "{long}"}}}}"#
        ));
        assert!(reason.contains("longer than 300"), "{reason}");
        let control =
            error(r#"{"id": "a.b", "version": "1", "name": "B", "description": "a\u0007b"}"#);
        assert!(control.contains("control characters"));
        let big = format!(
            r#"{{"id": "a.b", "version": "1", "name": "B", "x": "{}"}}"#,
            "x".repeat(MAX_BYTES)
        );
        assert!(error(&big).contains("larger than 16 kB"));
    }
}
