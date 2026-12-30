use std::fmt;
use std::sync::Arc;

/// Unified-diff text suitable for `DiffFile::parse`. Clones share the text, which
/// can be many megabytes, and comparing two clones does not read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Patch(Arc<str>);

impl Patch {
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into().into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Patch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for Patch {
    fn as_ref(&self) -> &str {
        &self.0
    }
}
