//! The prior files that didn't read, for whoever reads a capture or adds
//! its priors to say so: the views they're of just go without.

use std::collections::BTreeMap;

use crate::IoError;

/// At most this many files are listed in the details.
const MAX_LISTED: usize = 100;

/// Prior files that didn't read, each once however often it was tried.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Unread {
    /// Why, by file (relative to the dataset's folder).
    files: BTreeMap<String, String>,
}

impl Unread {
    /// Notes that `file` didn't read.
    pub fn add(&mut self, file: &str, error: &IoError) {
        let why = match error {
            // `read_prior`'s, which names the file.
            IoError::Invalid(why) => why.clone(),
            other => format!("{file}: {other}"),
        };
        self.files.insert(file.to_owned(), why);
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    pub fn len(&self) -> usize {
        self.files.len()
    }

    /// How many didn't read and what that means, for the user.
    pub fn headline(&self) -> String {
        match self.len() {
            1 => "1 depth or normal map didn't read: its view goes without.".into(),
            n => format!("{n} depth or normal maps didn't read: their views go without."),
        }
    }

    /// The files and why they didn't read, a line each.
    pub fn details(&self) -> String {
        let mut lines: Vec<&str> = self.files.values().map(String::as_str).collect();
        let more = lines.len().saturating_sub(MAX_LISTED);
        lines.truncate(MAX_LISTED);
        let listed = lines.join("\n");
        if more == 0 {
            listed
        } else {
            format!("{listed}\nand {more} more")
        }
    }
}

impl Extend<(String, IoError)> for Unread {
    fn extend<T: IntoIterator<Item = (String, IoError)>>(&mut self, files: T) {
        for (file, error) in files {
            self.add(&file, &error);
        }
    }
}
