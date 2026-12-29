//! Offline lookup and plain-text rendering of local Stata help.

mod catalog;
mod smcl;

pub use self::catalog::HelpCatalog;
use std::{error::Error, fmt, io};

/// Why a local help lookup could not produce a document.
#[derive(Debug)]
pub enum HelpError {
    /// The query cannot be used as a Stata help topic.
    InvalidTopic,
    /// The topic was absent from the help search path.
    NotFound {
        topic: String,
        suggestions: Vec<String>,
    },
    /// A configuration or help file could not be read.
    Io(io::Error),
}

impl fmt::Display for HelpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidTopic => write!(
                f,
                "Expected a Stata command or help topic, not a file path."
            ),
            Self::NotFound { topic, suggestions } => {
                write!(f, "Stata help for {topic:?} not found.")?;
                if !suggestions.is_empty() {
                    write!(f, "\nDid you mean: {}?", suggestions.join(", "))?;
                }
                Ok(())
            }
            Self::Io(err) => err.fmt(f),
        }
    }
}

impl Error for HelpError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        if let Self::Io(err) = self {
            Some(err)
        } else {
            None
        }
    }
}

impl From<io::Error> for HelpError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

/// Fetch a help topic using the local Stata installation and ado search path.
pub fn lookup(topic: &str) -> Result<String, HelpError> {
    let key = catalog::topic_key(topic).ok_or(HelpError::InvalidTopic)?;
    HelpCatalog::discover()?.lookup_key(topic, &key)
}

impl HelpCatalog {
    /// Resolve aliases and includes and return the rendered plain-text document.
    pub fn lookup(&self, topic: &str) -> Result<String, HelpError> {
        let key = catalog::topic_key(topic).ok_or(HelpError::InvalidTopic)?;
        self.lookup_key(topic, &key)
    }

    fn lookup_key(&self, topic: &str, key: &str) -> Result<String, HelpError> {
        let source = self.document(key)?.ok_or_else(|| HelpError::NotFound {
            topic: topic.to_owned(),
            suggestions: self.suggestions(key),
        })?;
        Ok(smcl::render(&source, self))
    }
}
