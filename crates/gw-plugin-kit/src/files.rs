//! What's said about files: the message for one that didn't open, read or
//! save, and names out of paths.

use gw_plugin_api::Message;

/// What failing to `verb` ("open", "save") the file at `path` says: its name
/// and why in the headline; its whole path and the system's error code, where
/// there are any, under Details.
pub fn file_error(verb: &str, path: &str, error: impl Into<Message>) -> Message {
    let error = error.into();
    // As `std::io::Error` writes its code, at the end.
    let why = match error.text.rfind(" (os error ") {
        Some(at) if error.text.ends_with(')') => &error.text[..at],
        _ => &error.text,
    };
    let name = base_name(path);
    let text = format!("Couldn't {verb} {name}: {}.", why.trim_end_matches('.'));
    let mut details = Vec::new();
    if name != path {
        details.push(path.to_owned());
    }
    if why != error.text {
        details.push(error.text.clone());
    }
    details.extend(error.details);
    Message {
        text,
        details: (!details.is_empty()).then(|| details.join("\n")),
    }
}

/// The last component of a path (`/` or `\` separated).
pub fn base_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The system's error code and the file's folder are details; the name
    /// and the reason are the headline.
    #[test]
    fn a_file_errors_headline_leaves_out_codes_and_folders() {
        let error = file_error("open", "scans/a.ply", "Access is denied. (os error 5)");
        assert_eq!(error.text, "Couldn't open a.ply: Access is denied.");
        assert_eq!(
            error.details.as_deref(),
            Some("scans/a.ply\nAccess is denied. (os error 5)")
        );
        let unknown = Message::new("unknown file type").with_details("Supported: .ply");
        let error = file_error("open", "a.txt", unknown);
        assert_eq!(error.text, "Couldn't open a.txt: unknown file type.");
        assert_eq!(error.details.as_deref(), Some("Supported: .ply"));
        // Nothing left out, no details.
        assert_eq!(file_error("save", "a.ply", "disk full").details, None);
    }
}
