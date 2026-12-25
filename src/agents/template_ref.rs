//! [`AgentTemplateRef`]: a template's ID with the version it names (D-084).

use serde::{Deserialize, Serialize};
use std::fmt;

/// A template and which version of it: `reviewer@v2`, pinned, or
/// `reviewer@latest`, which follows every new version, all but its
/// [environment](crate::agents#a-templates-environment).
///
/// It is the [`template`](super::Agent::template) an agent is made from,
/// and the [`id`](super::AgentTemplate::id) of a template the API returns,
/// which names that template's version. [`id`](Self::id) and
/// [`version`](Self::version) read the parts.
///
/// There is no conversion from a string, because a bare ID means `@latest`
/// to the API: write [`pinned`](Self::pinned) or [`latest`](Self::latest),
/// so an agent never follows a template by accident.
///
/// ```
/// use genai_rs::AgentTemplateRef;
///
/// let pinned = AgentTemplateRef::pinned("reviewer", 2);
/// assert_eq!(pinned.id(), "reviewer");
/// assert_eq!(pinned.version(), Some(2));
/// assert_eq!(pinned.to_string(), "reviewer@v2");
///
/// let latest = AgentTemplateRef::latest("reviewer");
/// assert!(latest.is_latest());
/// assert_eq!(latest.version(), None);
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
#[non_exhaustive]
pub struct AgentTemplateRef(
    /// The reference as the wire has it, kept whole so a suffix the crate
    /// does not know is written back unchanged.
    String,
);

/// The ID before a version suffix. An ID cannot hold an `@`: the API refuses
/// to create a template with one.
fn bare(id: &str) -> &str {
    id.split_once('@').map_or(id, |(id, _)| id)
}

impl AgentTemplateRef {
    /// One version of a template, whatever versions are made after it.
    ///
    /// `template_id` is the bare ID; a version suffix on it is replaced.
    /// Versions count from 1.
    #[must_use]
    pub fn pinned(template_id: impl AsRef<str>, version: u32) -> Self {
        Self(format!("{}@v{version}", bare(template_id.as_ref())))
    }

    /// The newest version of a template, including versions made later.
    ///
    /// `template_id` is the bare ID; a version suffix on it is replaced.
    #[must_use]
    pub fn latest(template_id: impl AsRef<str>) -> Self {
        Self(format!("{}@latest", bare(template_id.as_ref())))
    }

    /// The template's bare ID, without a version: what
    /// [`AgentTemplates`](super::AgentTemplates)' methods take.
    #[must_use]
    pub fn id(&self) -> &str {
        bare(&self.0)
    }

    /// The version this names, or `None` when it follows the newest (or has
    /// a suffix the crate does not know).
    #[must_use]
    pub fn version(&self) -> Option<u32> {
        let (_, suffix) = self.0.split_once('@')?;
        suffix.strip_prefix('v')?.parse().ok()
    }

    /// Whether this follows the newest version.
    #[must_use]
    pub fn is_latest(&self) -> bool {
        self.0
            .split_once('@')
            .is_none_or(|(_, suffix)| suffix == "latest")
    }

    /// The reference as the API writes it, such as `reviewer@v2`.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for AgentTemplateRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The reference as the API writes it, for
/// [`ListAgents::with_template`](super::ListAgents::with_template).
impl From<AgentTemplateRef> for String {
    fn from(template: AgentTemplateRef) -> Self {
        template.0
    }
}

#[cfg(test)]
#[path = "template_ref_tests.rs"]
mod tests;
