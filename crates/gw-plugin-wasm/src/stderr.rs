//! A plugin's stderr (`eprintln!`, a panic's message) goes to the log, a
//! whole line at a time, tagged with the plugin's file name (`wasi.rs`
//! writes it here). Inheriting the process's stderr instead would leave the
//! lines untagged, so nothing would say which plugin wrote them.

/// How much a write may hand over at once.
pub(crate) const WRITE_BUDGET: usize = 1 << 16;

/// What a plugin wrote to stderr since its last whole line. Rust's std
/// writes a line in pieces (a panic's location and its message, each of
/// `eprintln!`'s arguments), a write each, and the log should get whole
/// lines: they're logged as their ends come, and what's left when the
/// store goes (a plugin that stopped mid-line) then.
pub(crate) struct StderrLines {
    /// The plugin's file name, to tag its lines.
    name: String,
    line: Vec<u8>,
}

impl StderrLines {
    /// A line longer than this is logged in parts.
    const MAX: usize = 4096;

    pub(crate) fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            line: Vec::new(),
        }
    }

    /// Adds `contents`, returning the lines it ended.
    fn push(&mut self, contents: &[u8]) -> Vec<String> {
        self.line.extend_from_slice(contents);
        let mut lines = Vec::new();
        while let Some(end) = self.line.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.line.drain(..=end).collect();
            lines.push(text(&line));
        }
        if self.line.len() > Self::MAX {
            lines.push(text(&std::mem::take(&mut self.line)));
        }
        lines.retain(|line| !line.is_empty());
        lines
    }

    pub(crate) fn write(&mut self, contents: &[u8]) {
        for line in self.push(contents) {
            log::warn!("[{}] {line}", self.name);
        }
    }
}

impl Drop for StderrLines {
    fn drop(&mut self) {
        let rest = text(&self.line);
        if !rest.is_empty() {
            log::warn!("[{}] {rest}", self.name);
        }
    }
}

/// A line's text, without its end.
fn text(line: &[u8]) -> String {
    String::from_utf8_lossy(line).trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stderr_is_logged_a_whole_line_at_a_time() {
        let mut lines = StderrLines::new("p.wasm");
        assert!(lines.push(b"panicked at src/lib.rs:5:9").is_empty());
        assert_eq!(
            lines.push(
                b":
boom"
            ),
            ["panicked at src/lib.rs:5:9:"]
        );
        assert_eq!(
            lines.push(
                b"

note:
"
            ),
            ["boom", "note:"]
        );
        assert!(lines.line.is_empty());
        let long = vec![b'x'; StderrLines::MAX + 1];
        assert_eq!(lines.push(&long), [String::from_utf8(long).unwrap()]);
        assert!(lines.line.is_empty());
    }
}
