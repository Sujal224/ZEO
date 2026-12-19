//! Deny-by-default tool authorization policy.
//!
//! No model-facing tool may modify permissions, delete documents, run shell
//! commands, fetch arbitrary URLs, or choose filesystem paths (Agent.md Section 11).

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

/// Allowlisted model-facing tool capabilities.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolPermission {
    SearchSources,
    InspectSchema,
    Analyze,
    RenderChart,
    GenerateImage,
}

/// Immutable per-run tool allowlist enforcing deny-by-default execution.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ToolPolicy {
    allowed: BTreeSet<ToolPermission>,
}

impl ToolPolicy {
    /// Construct a policy that denies every tool.
    #[must_use]
    pub fn deny_all() -> Self {
        Self {
            allowed: BTreeSet::new(),
        }
    }

    /// Construct a policy allowing only the explicitly listed tools.
    #[must_use]
    pub fn allow_only(permissions: impl IntoIterator<Item = ToolPermission>) -> Self {
        Self {
            allowed: permissions.into_iter().collect(),
        }
    }

    /// Check whether a tool capability is explicitly permitted.
    #[must_use]
    pub fn is_allowed(&self, permission: ToolPermission) -> bool {
        self.allowed.contains(&permission)
    }

    /// Return the count of granted tool capabilities.
    #[must_use]
    pub fn len(&self) -> usize {
        self.allowed.len()
    }

    /// Return whether zero tool capabilities are permitted.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.allowed.is_empty()
    }
}
