//! Failures returned by the document runtime.
//!
//! Post-commit refresh failures identify the durable change separately.

use cad_api::SemanticApiError;
use cad_container::ContainerError;
use cad_kcl_bridge::BridgeError;

/// Structured runtime failure. [`RuntimeError::code`] is the stable machine code.
#[derive(Debug, thiserror::Error)]
pub enum RuntimeError {
    /// `expected_revision` does not match the target branch. Nothing was written.
    #[error(
        "E409_REVISION_CONFLICT: expected revision {expected}, actual {actual}: {latest_summary}"
    )]
    RevisionConflict {
        expected: u64,
        actual: u64,
        latest_summary: String,
    },

    /// The path walks out of `workspace_root` or contains a `..` segment.
    #[error("E_PATH_ESCAPE: `{path}` escapes workspace `{workspace_root}`")]
    PathEscape {
        path: String,
        workspace_root: String,
    },

    /// The caller cancelled the command before it was committed.
    #[error("E_CANCELLED: operation cancelled before commit")]
    Cancelled,

    /// The active branch has no oplog entry to invert.
    #[error("E_NOTHING_TO_UNDO")]
    NothingToUndo,

    /// The branch has no persisted redo entry to re-apply.
    #[error("E_NOTHING_TO_REDO")]
    NothingToRedo,

    /// Caller lacks host authorization for the requested live-attached mutation.
    #[error("E403_UNAUTHORIZED: {0}")]
    Unauthorized(String),

    /// The branch name is not in the container.
    #[error("E_UNKNOWN_BRANCH: {0}")]
    UnknownBranch(String),

    /// A branch with this name already exists.
    #[error("E_BRANCH_EXISTS: {0}")]
    BranchExists(String),

    /// `main` cannot be discarded, and the active branch cannot be deleted in place.
    #[error("E_PROTECTED_BRANCH: {0}")]
    ProtectedBranch(String),

    /// `main` moved after the preview was forked, so commit would overwrite it.
    #[error(
        "E409_PREVIEW_DIVERGED: main revision {main_revision} moved past preview base {base_revision}"
    )]
    PreviewDiverged {
        main_revision: u64,
        base_revision: u64,
    },

    /// In-memory state does not match the SQLite head.
    #[error("E500_PERSIST_MISMATCH: in-memory session does not match the SQLite head")]
    PersistMismatch,

    /// SQLite committed the mutation, but the session could not refresh.
    #[error(
        "E500_PERSIST_MISMATCH: mutation on `{branch}` committed (new revision {revision:?}); session refresh failed: {source}"
    )]
    CommittedRefresh {
        branch: String,
        revision: Option<u64>,
        #[source]
        source: Box<RuntimeError>,
    },

    /// The caller passed an empty name or another rejected argument.
    #[error("E400_INVALID_ARGUMENT: {0}")]
    Invalid(String),

    /// The document or the requested solid cannot support this operation.
    #[error("E422_VALIDATION_FAILED: {0}")]
    ValidationFailed(String),

    /// Semantic CAD API rejected the batch. The document was not modified.
    #[error(transparent)]
    Semantic(#[from] SemanticApiError),

    /// `.kcl` text could not be parsed.
    #[error(transparent)]
    Kcl(#[from] BridgeError),

    /// SQLite container read or write failed.
    #[error(transparent)]
    Container(ContainerError),

    /// Graph evaluation failed before a durable result was recorded.
    #[error("E_EVAL: {0}")]
    Eval(String),

    /// `.aicad-runtime.json` could not be written or parsed.
    #[error("E_DISCOVERY: {0}")]
    Discovery(String),

    /// Filesystem failure outside the path sandbox.
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl RuntimeError {
    pub(crate) fn after_commit(self, branch: &str, revision: Option<u64>) -> Self {
        Self::CommittedRefresh {
            branch: branch.to_owned(),
            revision,
            source: Box::new(self),
        }
    }

    /// Stable code string, for example `E409_REVISION_CONFLICT`.
    pub fn code(&self) -> &'static str {
        match self {
            Self::RevisionConflict { .. } => "E409_REVISION_CONFLICT",
            Self::PathEscape { .. } => "E_PATH_ESCAPE",
            Self::Cancelled => "E_CANCELLED",
            Self::NothingToUndo => "E_NOTHING_TO_UNDO",
            Self::NothingToRedo => "E_NOTHING_TO_REDO",
            Self::Unauthorized(_) => "E403_UNAUTHORIZED",
            Self::UnknownBranch(_) => "E_UNKNOWN_BRANCH",
            Self::BranchExists(_) => "E_BRANCH_EXISTS",
            Self::ProtectedBranch(_) => "E_PROTECTED_BRANCH",
            Self::PreviewDiverged { .. } => "E409_PREVIEW_DIVERGED",
            Self::PersistMismatch | Self::CommittedRefresh { .. } => "E500_PERSIST_MISMATCH",
            Self::Invalid(_) => "E400_INVALID_ARGUMENT",
            Self::ValidationFailed(_) => "E422_VALIDATION_FAILED",
            Self::Semantic(err) => err.code.as_str(),
            Self::Kcl(_) => "E_KCL",
            Self::Container(_) => "E_CONTAINER",
            Self::Eval(_) => "E_EVAL",
            Self::Discovery(_) => "E_DISCOVERY",
            Self::Io(_) => "E_IO",
        }
    }
}

impl From<ContainerError> for RuntimeError {
    fn from(err: ContainerError) -> Self {
        match err {
            ContainerError::Cancelled => Self::Cancelled,
            ContainerError::UnknownBranch(name) => Self::UnknownBranch(name),
            ContainerError::DuplicateBranch(name) => Self::BranchExists(name),
            ContainerError::CannotDeleteActiveBranch(name) => Self::ProtectedBranch(name),
            ContainerError::RevisionConflict { expected, actual }
            | ContainerError::BranchRevisionConflict {
                expected, actual, ..
            } => Self::RevisionConflict {
                expected,
                actual,
                latest_summary: format!("revision {actual}"),
            },
            ContainerError::NothingToUndo(_) => Self::NothingToUndo,
            ContainerError::NothingToRedo(_) => Self::NothingToRedo,
            other => Self::Container(other),
        }
    }
}

pub(crate) fn log_runtime_error(
    component: &'static str,
    operation: &'static str,
    path: Option<&std::path::Path>,
    duration_ms: u64,
    err: &RuntimeError,
) {
    let diagnostic_code = err.code();
    let error_type = match err {
        RuntimeError::RevisionConflict { .. } => "RevisionConflict",
        RuntimeError::PathEscape { .. } => "PathEscape",
        RuntimeError::Cancelled => "Cancelled",
        RuntimeError::NothingToUndo => "NothingToUndo",
        RuntimeError::NothingToRedo => "NothingToRedo",
        RuntimeError::Unauthorized(_) => "Unauthorized",
        RuntimeError::UnknownBranch(_) => "UnknownBranch",
        RuntimeError::BranchExists(_) => "BranchExists",
        RuntimeError::ProtectedBranch(_) => "ProtectedBranch",
        RuntimeError::PreviewDiverged { .. } => "PreviewDiverged",
        RuntimeError::PersistMismatch => "PersistMismatch",
        RuntimeError::CommittedRefresh { .. } => "CommittedRefresh",
        RuntimeError::Invalid(_) => "InvalidArgument",
        RuntimeError::ValidationFailed(_) => "ValidationFailed",
        RuntimeError::Semantic(_) => "SemanticError",
        RuntimeError::Kcl(_) => "KclParseError",
        RuntimeError::Container(_) => "ContainerError",
        RuntimeError::Eval(_) => "EvalError",
        RuntimeError::Discovery(_) => "DiscoveryError",
        RuntimeError::Io(_) => "IoError",
    };
    let is_io = matches!(
        err,
        RuntimeError::Io(_)
            | RuntimeError::Discovery(_)
            | RuntimeError::Container(ContainerError::Io(_) | ContainerError::Sqlite(_))
    );
    let is_warn = matches!(
        err,
        RuntimeError::RevisionConflict { .. }
            | RuntimeError::PathEscape { .. }
            | RuntimeError::Cancelled
            | RuntimeError::NothingToUndo
            | RuntimeError::NothingToRedo
            | RuntimeError::Unauthorized(_)
            | RuntimeError::UnknownBranch(_)
            | RuntimeError::BranchExists(_)
            | RuntimeError::ProtectedBranch(_)
            | RuntimeError::PreviewDiverged { .. }
            | RuntimeError::Invalid(_)
            | RuntimeError::ValidationFailed(_)
            | RuntimeError::Semantic(_)
            | RuntimeError::Kcl(_)
    );
    let safe_msg = cad_observe::sanitize_message(&err.to_string());
    let safe_path = path
        .map(|p| p.display().to_string())
        .unwrap_or_default();

    match (is_warn, is_io, path.is_some()) {
        (true, _, true) => cad_observe::tracing::warn!(
            component,
            operation,
            diagnostic_code,
            error_type,
            path = %safe_path,
            duration_ms,
            "{safe_msg}"
        ),
        (true, _, false) => cad_observe::tracing::warn!(
            component,
            operation,
            diagnostic_code,
            error_type,
            duration_ms,
            "{safe_msg}"
        ),
        (false, true, true) => cad_observe::tracing::error!(
            component,
            operation,
            code = cad_observe::codes::R016_IO_ERROR,
            diagnostic_code,
            error_type,
            path = %safe_path,
            duration_ms,
            "{safe_msg}"
        ),
        (false, true, false) => cad_observe::tracing::error!(
            component,
            operation,
            code = cad_observe::codes::R016_IO_ERROR,
            diagnostic_code,
            error_type,
            duration_ms,
            "{safe_msg}"
        ),
        (false, false, true) => cad_observe::tracing::error!(
            component,
            operation,
            diagnostic_code,
            error_type,
            path = %safe_path,
            duration_ms,
            "{safe_msg}"
        ),
        (false, false, false) => cad_observe::tracing::error!(
            component,
            operation,
            diagnostic_code,
            error_type,
            duration_ms,
            "{safe_msg}"
        ),
    }
}
