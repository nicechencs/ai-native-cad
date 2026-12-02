//! Structured failures for semantic command compilation and read APIs.
//!
//! A batch that fails leaves the caller's [`cad_ir::CanonicalGraph`] unchanged.
//! `command_index` is the zero-based position inside that batch when the
//! failure is tied to one command.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use cad_ir::IrError;

/// Machine-readable failure codes for the semantic CAD API.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SemanticErrorCode {
    /// A literal, parameter, or formula mixes incompatible physical dimensions.
    #[serde(rename = "E102_UNIT_MISMATCH")]
    E102UnitMismatch,
    /// The command names a node, parameter, or other id that is not in the graph.
    #[serde(rename = "E404_NODE_NOT_FOUND")]
    E404NodeNotFound,
    /// The command is incomplete, contradictory, or uses an unknown catalog key.
    #[serde(rename = "E400_INVALID_COMMAND")]
    E400InvalidCommand,
    /// The compiled patch does not satisfy graph, formula-DAG, or reference rules.
    #[serde(rename = "E422_VALIDATION_FAILED")]
    E422ValidationFailed,
}

impl SemanticErrorCode {
    /// Stable code string, for example `E404_NODE_NOT_FOUND`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::E102UnitMismatch => "E102_UNIT_MISMATCH",
            Self::E404NodeNotFound => "E404_NODE_NOT_FOUND",
            Self::E400InvalidCommand => "E400_INVALID_COMMAND",
            Self::E422ValidationFailed => "E422_VALIDATION_FAILED",
        }
    }

    /// Catalog key to use when the template arguments are available.
    pub const fn default_message_key(self) -> &'static str {
        match self {
            Self::E102UnitMismatch => "diag.e102.unit_mismatch",
            Self::E404NodeNotFound => "diag.e404.node_not_found",
            Self::E400InvalidCommand => "diag.e400.invalid_command",
            Self::E422ValidationFailed => "diag.e422.validation_failed",
        }
    }
}

impl std::fmt::Display for SemanticErrorCode {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// One semantic API failure. The original graph is never partially updated.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SemanticApiError {
    pub code: SemanticErrorCode,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_index: Option<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recovery_hints: Vec<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_key: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub message_args: BTreeMap<String, String>,
}

impl std::fmt::Display for SemanticApiError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.code, self.message)?;
        if let Some(index) = self.command_index {
            write!(formatter, " (command {index})")?;
        }
        Ok(())
    }
}

impl std::error::Error for SemanticApiError {}

impl SemanticApiError {
    pub fn new(code: SemanticErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            command_index: None,
            recovery_hints: Vec::new(),
            message_key: None,
            message_args: BTreeMap::new(),
        }
    }

    pub fn with_message_key(
        mut self,
        key: impl Into<String>,
        args: BTreeMap<String, String>,
    ) -> Self {
        self.message_key = Some(key.into());
        self.message_args = args;
        self
    }

    pub fn with_recovery_hints(mut self, hints: Vec<serde_json::Value>) -> Self {
        self.recovery_hints = hints;
        self
    }

    pub(crate) fn invalid(message: impl Into<String>) -> Self {
        Self::with_default_i18n(SemanticErrorCode::E400InvalidCommand, message)
    }

    pub(crate) fn not_found(message: impl Into<String>) -> Self {
        Self::with_default_i18n(SemanticErrorCode::E404NodeNotFound, message)
    }

    pub(crate) fn unit_mismatch(message: impl Into<String>) -> Self {
        Self::with_default_i18n(SemanticErrorCode::E102UnitMismatch, message)
    }

    pub(crate) fn validation(message: impl Into<String>) -> Self {
        Self::with_default_i18n(SemanticErrorCode::E422ValidationFailed, message)
    }

    pub(crate) fn at(mut self, index: usize) -> Self {
        self.command_index = Some(index);
        self
    }

    fn with_default_i18n(code: SemanticErrorCode, message: impl Into<String>) -> Self {
        let message = message.into();
        let args = default_message_args(code, &message);
        Self::new(code, message).with_message_key(code.default_message_key(), args)
    }

    /// Map a kernel-independent IR error onto a semantic API code.
    pub fn from_ir(err: IrError) -> Self {
        let code = match &err {
            IrError::UnitMismatch | IrError::FormulaDimensionMismatch { .. } => {
                SemanticErrorCode::E102UnitMismatch
            }
            IrError::InvalidFeatureSpec { message, .. } if is_dimension_conflict(message) => {
                SemanticErrorCode::E102UnitMismatch
            }
            IrError::DanglingNode(_) | IrError::DanglingParameter(_) => {
                SemanticErrorCode::E404NodeNotFound
            }
            IrError::DuplicateId { .. }
            | IrError::EmptyId { .. }
            | IrError::NonFiniteNumber
            | IrError::FormulaParseError { .. }
            | IrError::NonLiteralParameter(_)
            | IrError::InvalidFeatureSpec { .. }
            | IrError::DivisionByZero => SemanticErrorCode::E400InvalidCommand,
            _ => SemanticErrorCode::E422ValidationFailed,
        };
        let message = err.to_string();
        match &err {
            IrError::DanglingNode(id) => Self::new(code, message).with_message_key(
                code.default_message_key(),
                BTreeMap::from([("nodeId".to_owned(), id.0.clone())]),
            ),
            IrError::DanglingParameter(id) => Self::new(code, message).with_message_key(
                code.default_message_key(),
                BTreeMap::from([("nodeId".to_owned(), id.0.clone())]),
            ),
            _ => Self::with_default_i18n(code, message),
        }
    }
}

fn default_message_args(code: SemanticErrorCode, message: &str) -> BTreeMap<String, String> {
    let mut args = BTreeMap::new();
    match code {
        SemanticErrorCode::E102UnitMismatch => {
            let (expected, actual) = extract_expected_actual_units(message);
            args.insert("expectedUnit".to_owned(), expected);
            args.insert("actualUnit".to_owned(), actual);
        }
        SemanticErrorCode::E404NodeNotFound => {
            let node_id = extract_backticked(message).unwrap_or(message);
            args.insert("nodeId".to_owned(), node_id.to_owned());
        }
        SemanticErrorCode::E400InvalidCommand => {
            args.insert("command".to_owned(), "semantic_command".to_owned());
            args.insert("reason".to_owned(), message.to_owned());
        }
        SemanticErrorCode::E422ValidationFailed => {
            args.insert("reason".to_owned(), message.to_owned());
        }
    }
    args
}

fn extract_backticked(message: &str) -> Option<&str> {
    let start = message.find('`')? + 1;
    let end = message[start..].find('`')? + start;
    let inner = message[start..end].trim();
    (!inner.is_empty()).then_some(inner)
}

fn extract_expected_actual_units(message: &str) -> (String, String) {
    if let Some((_, after_expects)) = message.split_once("expects ") {
        if let Some((expected, actual)) = after_expects.split_once(", got ") {
            return (
                expected.trim().to_owned(),
                actual.trim().trim_end_matches('.').to_owned(),
            );
        }
        if let Some((expected, rest)) = after_expects.split_once(", but ")
            && let Some((_, actual)) = rest.split_once(" is ")
        {
            return (
                expected.trim().to_owned(),
                actual.trim().trim_end_matches('.').to_owned(),
            );
        }
    }
    if let Some((_, after_is)) = message.split_once("` is ")
        && let Some((expected, actual)) = after_is.split_once("; refusing to change it to ")
    {
        return (
            expected.trim().to_owned(),
            actual.trim().trim_end_matches('.').to_owned(),
        );
    }
    ("compatible unit".to_owned(), message.to_owned())
}

fn is_dimension_conflict(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("expects") && lower.contains("got")
}
