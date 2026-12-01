//! Kernel-independent CAD graph, dimensional values, formula DAG, structured
//! sketches, strongly-typed feature specs, tri-state verification, and atomic graph edits.

#![forbid(unsafe_code)]

pub mod drawing;
pub mod feature_spec;
pub mod formula;
pub mod graph;
pub mod merkle;
pub mod patch;
pub mod pmi;
pub mod sheet_metal;
pub mod sketch;
pub mod slice;
pub mod tolerances;
pub mod types;
pub mod units;
pub mod validation;
pub mod verification;

#[path = "ports.rs"]
mod builtin_ports;
mod wire;

mod ports {
    pub(crate) use super::builtin_ports::{InputType, output_types, required_inputs};
    use super::{IrType, NodeKind, builtin_ports};

    pub(crate) fn input_type(kind: &NodeKind, port: &str) -> Option<InputType> {
        match (kind, port) {
            (NodeKind::Sketch2D, "pattern_counts") => Some(InputType::List(&[IrType::Int])),
            (NodeKind::Extrude, "depth_distance") | (NodeKind::Fillet, "end_radius") => {
                Some(InputType::Value(&[IrType::Length]))
            }
            _ => builtin_ports::input_type(kind, port),
        }
    }
}

pub use cad_math::{
    CoordFrame3D, Line3D, LineClosestPoints, Mat3, Mat4, Plane3D, Quat, RigidFitResult,
    SpatialError,
};
pub use drawing::*;
pub use feature_spec::*;
pub use formula::*;
pub use graph::*;
pub use merkle::{compute_dirty_node_merkle_hashes, compute_node_merkle_hashes};
pub use patch::{GraphPatch, PatchOp};
pub use pmi::*;
pub use sheet_metal::*;
pub use sketch::*;
pub use slice::{ContextSliceOptions, extract_context_slice};
pub use types::{IrType, KernelFingerprint};
pub use units::*;
pub use validation::validate_graph;
pub use verification::*;

/// Arithmetic, graph validation, and persistence errors.
#[derive(Debug, thiserror::Error)]
pub enum IrError {
    #[error("quantity dimensions do not match")]
    UnitMismatch,
    #[error("IR numbers must be finite")]
    NonFiniteNumber,
    #[error("division by zero")]
    DivisionByZero,
    #[error("the graph contains a dependency cycle")]
    CycleDetected,
    #[error("empty {entity} identifier")]
    EmptyId { entity: &'static str },
    #[error("duplicate {entity} identifier `{id}`")]
    DuplicateId { entity: &'static str, id: String },
    #[error("{entity} map key `{key}` does not match identifier `{id}`")]
    IdMismatch {
        entity: &'static str,
        key: String,
        id: String,
    },
    #[error("unknown node `{0}`")]
    DanglingNode(NodeId),
    #[error("unknown blob `{0}`")]
    DanglingBlob(BlobHandle),
    #[error("unknown parameter `{0}`")]
    DanglingParameter(ParamId),
    #[error("unknown external reference `{0}`")]
    DanglingExternalRef(ExternalRefId),
    #[error("invalid SHA-256 hex digest `{sha256}` on {entity} `{id}`")]
    InvalidSha256 {
        entity: &'static str,
        id: String,
        sha256: String,
    },
    #[error("node `{node_id}` has no output port `{port}`")]
    UnknownOutputPort { node_id: NodeId, port: String },
    #[error("node `{node_id}` has no typed input port `{port}`")]
    UnknownInputPort { node_id: NodeId, port: String },
    #[error("node `{node_id}` is missing input `{port}`")]
    MissingInput { node_id: NodeId, port: &'static str },
    #[error("{location} expects {expected:?}, got {actual:?}")]
    TypeMismatch {
        location: String,
        expected: Vec<IrType>,
        actual: Option<IrType>,
    },
    #[error("parameter `{0}` requires a literal value")]
    NonLiteralParameter(ParamId),
    #[error("invalid formula on parameter `{param}`: {message}")]
    FormulaParseError { param: ParamId, message: String },
    #[error("dimensional mismatch in formula on parameter `{param}`: {message}")]
    FormulaDimensionMismatch { param: ParamId, message: String },
    #[error("formula evaluation error on parameter `{param}`: {message}")]
    FormulaEvalError { param: ParamId, message: String },
    #[error("{operation}() domain error: {message}")]
    FormulaDomainError {
        operation: &'static str,
        message: &'static str,
    },
    #[error("parameter formula cycle detected involving {params:?}")]
    ParameterCycle { params: Vec<ParamId> },
    #[error("invalid feature_spec on node `{node_id}`: {message}")]
    InvalidFeatureSpec { node_id: NodeId, message: String },
    #[error("invalid graph JSON: {0}")]
    Json(#[from] serde_json::Error),
}
