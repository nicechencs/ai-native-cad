//! Read models and the result of an atomic semantic edit.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use cad_ir::{CanonicalGraph, GraphPatch, IrType, IrValue, NodeId, UnitSystem};

use crate::command::DesignContract;

// The crate root re-exports the DTO module but lists legacy inspect functions explicitly.
pub use crate::inspect::{
    inspect_document_summary_paged, read_design_contract, try_read_design_contract,
};

/// A body name, node ID, face ID, datum name, or explicitly scoped selector.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ContractTarget {
    Name(String),
    Selector(ContractSelector),
}

/// All supplied selectors must match. `axis` extracts a local axis of a datum frame.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContractSelector {
    #[serde(default, alias = "solid", skip_serializing_if = "Option::is_none")]
    pub node_id: Option<NodeId>,
    #[serde(default, alias = "component", skip_serializing_if = "Option::is_none")]
    pub component_id: Option<String>,
    #[serde(default, alias = "face", skip_serializing_if = "Option::is_none")]
    pub face_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub axis: Option<String>,
}

/// A symmetric deviation in millimetres. Existing contracts may use text such as `±0.05 mm`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ContractTolerance {
    Millimetres(f64),
    Text(String),
}

/// A signed axis token or a direction vector in the document coordinate system.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ContractDirection {
    Axis(String),
    Vector([f64; 3]),
}

/// One independently verified mechanical interface requirement.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct InterfacesCheck {
    #[serde(default, alias = "id")]
    pub interface_id: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<ContractTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub datum_ref: Option<ContractTarget>,
    #[serde(
        default,
        alias = "tolerance_mm",
        skip_serializing_if = "Option::is_none"
    )]
    pub tolerance: Option<ContractTolerance>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub angular_tolerance_deg: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nominal_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diameter_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pitch_circle_diameter_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<usize>,
    #[serde(default, alias = "axis", skip_serializing_if = "Option::is_none")]
    pub normal: Option<ContractDirection>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub preserve_exact_brep: bool,
    #[serde(flatten)]
    pub metadata: BTreeMap<String, serde_json::Value>,
}

/// One geometric condition on a pair of faces, datums, interface IDs, or solid bodies.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MatingSpec {
    #[serde(default, alias = "id", alias = "interface_id")]
    pub mate_id: String,
    pub kind: String,
    #[serde(
        default,
        alias = "a",
        alias = "left",
        skip_serializing_if = "Option::is_none"
    )]
    pub target: Option<ContractTarget>,
    #[serde(
        default,
        alias = "b",
        alias = "right",
        skip_serializing_if = "Option::is_none"
    )]
    pub datum_ref: Option<ContractTarget>,
    #[serde(
        default,
        alias = "tolerance_mm",
        skip_serializing_if = "Option::is_none"
    )]
    pub tolerance: Option<ContractTolerance>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub angular_tolerance_deg: Option<f64>,
    #[serde(
        default,
        alias = "distance_mm",
        alias = "clearance_mm",
        alias = "min_clearance_mm",
        skip_serializing_if = "Option::is_none"
    )]
    pub nominal_mm: Option<f64>,
    #[serde(flatten)]
    pub metadata: BTreeMap<String, serde_json::Value>,
}

/// Machine-readable recovery hint attached to a node during evaluation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeRecoveryHint {
    pub node_id: NodeId,
    pub hint: serde_json::Value,
}

/// Human-readable and machine-structured description of one semantic edit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StructuredChange {
    pub action: String,
    pub target: String,
    pub detail: String,
}

/// Summary returned with every successful [`crate::apply_commands`] call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChangeSummary {
    pub title: String,
    pub lines: Vec<String>,
    pub changes: Vec<StructuredChange>,
}

impl ChangeSummary {
    pub(crate) fn from_changes(title: impl Into<String>, changes: Vec<StructuredChange>) -> Self {
        let lines = changes
            .iter()
            .map(|change| format!("{} {}: {}", change.action, change.target, change.detail))
            .collect();
        Self {
            title: title.into(),
            lines,
            changes,
        }
    }
}

/// Graph produced by applying a semantic batch, plus the patch that built it.
///
/// `created_nodes`, `modified_nodes`, and `deleted_nodes` are the net node-id
/// effect of the batch. A node that is removed and re-added (the design
/// contract sentinel) is reported as modified.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApplyCommandsResult {
    pub graph: CanonicalGraph,
    pub patch: GraphPatch,
    pub created_nodes: Vec<NodeId>,
    pub modified_nodes: Vec<NodeId>,
    pub deleted_nodes: Vec<NodeId>,
    pub summary: ChangeSummary,
}

/// One parameter after formula evaluation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParameterSummary {
    pub name: String,
    pub ir_type: IrType,
    pub value: IrValue,
    pub formula: Option<String>,
}

/// One feature in tree order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FeatureOutlineEntry {
    pub node_id: NodeId,
    pub name: String,
    /// Semantic feature kind, for example `helical_gear` or `split_body`.
    pub feature: String,
    pub suppressed: bool,
    #[serde(default)]
    pub merkle_hash: String,
}

/// L0 structural check captured by [`crate::inspect_document_summary`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ValidationSummary {
    pub valid: bool,
    pub execution_order: Vec<NodeId>,
    pub message: Option<String>,
}

/// Read-only picture of a document: parameters, feature tree, parts, and contract.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DocumentSummary {
    pub graph_id: String,
    pub units: UnitSystem,
    pub parameters: Vec<ParameterSummary>,
    pub feature_outline: Vec<FeatureOutlineEntry>,
    pub components: Vec<FeatureOutlineEntry>,
    pub outputs: Vec<NodeId>,
    pub validation: ValidationSummary,
    pub design_contract: Option<DesignContract>,
    #[serde(default)]
    pub node_merkle: BTreeMap<String, String>,
}

/// Select a page for [`crate::inspect_document_summary_paged`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct InspectSummaryOptions {
    pub offset: usize,
    pub limit: usize,
    pub include_merkle: bool,
    pub include_execution_order: bool,
}

impl Default for InspectSummaryOptions {
    fn default() -> Self {
        Self {
            offset: 0,
            limit: 64,
            include_merkle: false,
            include_execution_order: false,
        }
    }
}

/// Bounded summary and its node-page metadata. The summary fields are flattened in JSON.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PagedDocumentSummary {
    #[serde(flatten)]
    pub summary: DocumentSummary,
    pub offset: usize,
    pub limit: usize,
    /// Count of all graph nodes, including those not shown in the feature outline.
    pub total_nodes: usize,
    /// Whether any paged collection has more entries after this page.
    pub truncated: bool,
    /// Offset to request next. May advance past `total_nodes` for parameters or outputs.
    pub next_offset: Option<usize>,
}

/// What [`crate::explain_entity`] should describe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "target", rename_all = "snake_case", deny_unknown_fields)]
pub enum ExplainTarget {
    Node { node_id: NodeId },
    Parameter { name: String },
}

/// One step in a parameter formula dependency chain. Dependencies come first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FormulaLink {
    pub name: String,
    pub ir_type: IrType,
    pub formula: Option<String>,
    pub value: IrValue,
    pub depends_on: Vec<String>,
}

/// Why a node or parameter exists, and which topology refs it carries.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EntityExplanation {
    pub id: String,
    pub display_name: String,
    pub feature_node: Option<NodeId>,
    pub parameter_chain: Vec<FormulaLink>,
    pub upstream_inputs: Vec<NodeId>,
    pub topo_refs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stdlib_resolution: Option<String>,
}

/// Focus and depth for [`crate::slice_document_context`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContextSliceRequest {
    pub focus_nodes: Vec<NodeId>,
    #[serde(default)]
    pub upstream_depth: usize,
    #[serde(default)]
    pub downstream_depth: usize,
    #[serde(default = "default_true")]
    pub ensure_valid_closure: bool,
}

const fn default_true() -> bool {
    true
}

/// Subgraph returned by [`crate::slice_document_context`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContextSliceResult {
    pub graph: CanonicalGraph,
    pub kept_nodes: Vec<NodeId>,
    pub kept_parameters: Vec<String>,
}
