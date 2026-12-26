//! What the app tells the user in words: a headline and, for whoever looks
//! closer, details.

/// What a notice says (`EditorContext::notify`). Text alone converts into
/// one; [`Self::with_details`] adds what the headline leaves out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Message {
    /// The headline: what happened, why, what to do.
    pub text: String,
    /// For whoever looks closer, under the notice's Details: an error's
    /// code, a file's path. May have several lines.
    pub details: Option<String>,
}

impl Message {
    /// `text`, without details.
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            details: None,
        }
    }

    /// With `details` too.
    pub fn with_details(self, details: impl Into<String>) -> Self {
        Self {
            details: Some(details.into()),
            ..self
        }
    }
}

impl From<String> for Message {
    fn from(text: String) -> Self {
        Self::new(text)
    }
}

impl From<&str> for Message {
    fn from(text: &str) -> Self {
        Self::new(text)
    }
}

/// The headline, then the details on lines of their own, as in a log.
impl std::fmt::Display for Message {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)?;
        match &self.details {
            Some(details) => write!(f, "\n{details}"),
            None => Ok(()),
        }
    }
}
