//! Deny-by-default AI tool and data-egress authorization policies.
//!
//! Security invariants (`Agent.md` §10–11 & `ExcelIntelligence.md`):
//! - No model-facing tool may modify permissions, delete documents, run shell commands,
//!   fetch arbitrary URLs, or choose filesystem paths.
//! - Schema-only AI planning calls may inspect column/sheet schemas only — never raw
//!   spreadsheet cells, raw formula expressions, saved caches, secrets, or blob paths.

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

/// Categories of private data that may cross or be blocked at an AI provider boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelDataClass {
    /// Authorized text passage chunks with citation IDs (permitted for grounded RAG).
    AuthorizedDocumentChunks,
    /// Sanitized sheet/column schema metadata without row values (permitted for schema-only planning).
    SanitizedWorkbookSchema,
    /// Raw spreadsheet cell values or rows (NEVER sent to AI providers).
    RawSpreadsheetCells,
    /// Private formula text or Excel cached values (NEVER sent to AI providers).
    RawFormulaMetadata,
    /// Filesystem paths, opaque storage keys, or database URLs (NEVER sent to AI providers).
    StorageLocations,
    /// API keys, session tokens, CSRF tokens, or edge secrets (NEVER sent to AI providers).
    CredentialsAndSecrets,
}

/// Enforce ZEO's AI provider data-egress boundary in one auditable predicate.
#[must_use]
pub const fn is_permitted_for_model_egress(class: ModelDataClass) -> bool {
    matches!(
        class,
        ModelDataClass::AuthorizedDocumentChunks | ModelDataClass::SanitizedWorkbookSchema
    )
}
