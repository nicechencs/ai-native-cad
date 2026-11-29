//! Node-level deterministic Merkle hashing for geometry cache keys and branch reuse.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::{
    BlobKind, CanonicalGraph, ExternalRefDef, ExternalRefId, FEATURE_SPEC_PORT, IrError, IrNode,
    IrType, IrValue, NodeId, NodeKind, PayloadPolicy, Quantity, UnitSystem,
    formula::collect_formula_dependencies, validate_graph, wire,
};

const NODE_MERKLE_DOMAIN: &str = "cad-ir:node-merkle:v1";

/// Compute deterministic 64-character lowercase hex SHA-256 Merkle hashes for every node
/// in topological execution order.
pub fn compute_node_merkle_hashes(
    graph: &CanonicalGraph,
) -> Result<BTreeMap<NodeId, String>, IrError> {
    let order = validate_graph(graph)?;
    let mut hashes = BTreeMap::new();

    for node_id in order {
        let hash = compute_node_hash(graph, &graph.nodes[&node_id.0], &hashes)?;
        hashes.insert(node_id, hash);
    }
    Ok(hashes)
}

/// Reuse previous hashes for clean nodes and recompute the downstream closure of
/// dirty seeds and nodes with missing hashes. Seeds may name nodes, parameters,
/// blob handles, or external references. A seeded parameter-ref node also marks
/// its parameter dirty so formula and feature consumers are reached.
///
/// The caller must seed all changed inputs. Evaluate parameter formulas before
/// calling if the graph should use updated formula values, just as for full hashing.
pub fn compute_dirty_node_merkle_hashes(
    graph: &CanonicalGraph,
    previous_hashes: &BTreeMap<NodeId, String>,
    dirty_seeds: &BTreeSet<NodeId>,
) -> Result<(BTreeMap<NodeId, String>, BTreeSet<NodeId>), IrError> {
    use Dependency::{Blob, External, Node, Parameter};

    let order = validate_graph(graph)?;
    let mut downstream = BTreeMap::<Dependency<'_>, Vec<Dependency<'_>>>::new();
    let mut pending = Vec::new();
    for seed in dirty_seeds {
        let id = seed.0.as_str();
        pending.extend([Node(id), Parameter(id), Blob(id), External(id)]);
        if let Some(node) = graph.nodes.get(id)
            && let NodeKind::ParameterRef { param_id } = &node.kind
        {
            pending.push(Parameter(&param_id.0));
        }
    }

    for def in graph.external_refs.values() {
        for value in def.overrides.values() {
            add_value_edges(&mut downstream, value, External(&def.ref_id.0));
        }
    }
    for def in graph.parameters.values() {
        let consumer = Parameter(&def.name.0);
        add_value_edges(&mut downstream, &def.value, consumer);
        if let Some(formula) = &def.formula {
            for dep in collect_formula_dependencies(&def.name, formula)? {
                let name = &graph.parameters[&dep.0].name.0;
                downstream
                    .entry(Parameter(name))
                    .or_default()
                    .push(consumer);
            }
        }
    }
    for node in graph.nodes.values() {
        let consumer = Node(&node.id.0);
        if !previous_hashes.contains_key(&node.id) {
            pending.push(consumer);
        }
        if let NodeKind::ParameterRef { param_id } = &node.kind {
            downstream
                .entry(Parameter(&param_id.0))
                .or_default()
                .push(consumer);
        }
        for value in node.inputs.values() {
            add_value_edges(&mut downstream, value, consumer);
        }
        if node.inputs.contains_key(FEATURE_SPEC_PORT) {
            let spec = node.try_feature_spec()?;
            for id in spec.referenced_params() {
                let name = &graph.parameters[&id.0].name.0;
                downstream
                    .entry(Parameter(name))
                    .or_default()
                    .push(consumer);
            }
            // Typed specs can retain references even when their canonical ports were edited.
            let canonical = IrNode::from_feature_spec(node.id.clone(), &node.name, spec)?;
            for value in canonical.inputs.values() {
                add_spec_edges(graph, &mut downstream, value, consumer);
            }
        }
    }

    let mut dirty = BTreeSet::new();
    while let Some(dependency) = pending.pop() {
        if dirty.insert(dependency)
            && let Some(consumers) = downstream.get(&dependency)
        {
            pending.extend(consumers.iter().copied());
        }
    }

    let mut hashes = BTreeMap::new();
    let mut recomputed = BTreeSet::new();
    for id in order {
        let hash = if dirty.contains(&Node(&id.0)) {
            let hash = compute_node_hash(graph, &graph.nodes[&id.0], &hashes)?;
            recomputed.insert(id.clone());
            hash
        } else {
            previous_hashes[&id].clone()
        };
        hashes.insert(id, hash);
    }
    Ok((hashes, recomputed))
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Dependency<'a> {
    Node(&'a str),
    Parameter(&'a str),
    Blob(&'a str),
    External(&'a str),
}

fn visit_value_dependencies<'a>(value: &'a IrValue, visit: &mut impl FnMut(Dependency<'a>)) {
    match value {
        IrValue::NodeRef { node_id, .. } => visit(Dependency::Node(&node_id.0)),
        IrValue::BlobRef(handle) => visit(Dependency::Blob(&handle.0)),
        IrValue::ExternalRef(id) => visit(Dependency::External(&id.0)),
        IrValue::List(items) => {
            for item in items {
                visit_value_dependencies(item, visit);
            }
        }
        IrValue::Map(entries) => {
            for item in entries.values() {
                visit_value_dependencies(item, visit);
            }
        }
        _ => {}
    }
}

fn add_value_edges<'a>(
    downstream: &mut BTreeMap<Dependency<'a>, Vec<Dependency<'a>>>,
    value: &'a IrValue,
    consumer: Dependency<'a>,
) {
    visit_value_dependencies(value, &mut |dep| {
        downstream.entry(dep).or_default().push(consumer)
    });
}

fn add_spec_edges<'a>(
    graph: &'a CanonicalGraph,
    downstream: &mut BTreeMap<Dependency<'a>, Vec<Dependency<'a>>>,
    value: &IrValue,
    consumer: Dependency<'a>,
) {
    visit_value_dependencies(value, &mut |dep| {
        let source = match dep {
            Dependency::Node(id) => graph
                .nodes
                .get_key_value(id)
                .map(|(key, _)| Dependency::Node(key)),
            Dependency::Blob(id) => graph
                .blobs
                .get_key_value(id)
                .map(|(key, _)| Dependency::Blob(key)),
            Dependency::External(id) => graph
                .external_refs
                .get_key_value(id)
                .map(|(key, _)| Dependency::External(key)),
            Dependency::Parameter(_) => {
                unreachable!("IR values do not contain parameter references")
            }
        };
        if let Some(source) = source {
            downstream.entry(source).or_default().push(consumer);
        }
    });
}

fn compute_node_hash(
    graph: &CanonicalGraph,
    node: &IrNode,
    hashes: &BTreeMap<NodeId, String>,
) -> Result<String, IrError> {
    let parameter = match &node.kind {
        NodeKind::ParameterRef { param_id } => {
            let def = &graph.parameters[&param_id.0];
            Some(ParameterMerklePayload {
                ir_type: def.ir_type,
                value: MerkleValue::from_ir_value(graph, &def.value, hashes),
                formula: def.formula.as_deref(),
            })
        }
        _ => None,
    };

    let mut bound_parameters = BTreeMap::new();
    if node.inputs.contains_key(FEATURE_SPEC_PORT) {
        let spec = node.try_feature_spec()?;
        for param_id in spec.referenced_params() {
            if let Some(def) = graph.parameters.get(&param_id.0) {
                bound_parameters.insert(
                    param_id.0,
                    ParameterMerklePayload {
                        ir_type: def.ir_type,
                        value: MerkleValue::from_ir_value(graph, &def.value, hashes),
                        formula: def.formula.as_deref(),
                    },
                );
            }
        }
    }

    let inputs: BTreeMap<&str, MerkleValue<'_>> = node
        .inputs
        .iter()
        .map(|(port, value)| {
            (
                port.as_str(),
                MerkleValue::from_ir_value(graph, value, hashes),
            )
        })
        .collect();

    let payload = NodeMerklePayload {
        domain: NODE_MERKLE_DOMAIN,
        units: &graph.units,
        kind: &node.kind,
        output_type: node.output_type,
        kernel_op_version: &node.kernel_op_version,
        parameter,
        bound_parameters,
        inputs,
    };

    let bytes = serde_json::to_vec(&payload)?;
    let digest = Sha256::digest(&bytes);
    let mut hex = String::with_capacity(64);
    for byte in digest {
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok(hex)
}

#[derive(Serialize)]
struct NodeMerklePayload<'a> {
    domain: &'static str,
    units: &'a UnitSystem,
    kind: &'a NodeKind,
    output_type: IrType,
    kernel_op_version: &'a Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    parameter: Option<ParameterMerklePayload<'a>>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    bound_parameters: BTreeMap<String, ParameterMerklePayload<'a>>,
    inputs: BTreeMap<&'a str, MerkleValue<'a>>,
}

#[derive(Serialize)]
struct ParameterMerklePayload<'a> {
    ir_type: IrType,
    value: MerkleValue<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    formula: Option<&'a str>,
}

#[derive(Serialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
enum MerkleValue<'a> {
    Quantity(&'a Quantity),
    Scalar(#[serde(serialize_with = "wire::number")] f64),
    Int(i64),
    Bool(bool),
    String(&'a str),
    Vec3(#[serde(serialize_with = "wire::vec3")] [f64; 3]),
    NodeRef {
        upstream_merkle: &'a str,
        port: &'a str,
    },
    BlobRef {
        kind: BlobKind,
        sha256: &'a str,
    },
    ExternalRef(ExternalRefMerklePayload<'a>),
    TopoRefExpr(&'a str),
    List(Vec<MerkleValue<'a>>),
    Map(BTreeMap<&'a str, MerkleValue<'a>>),
}

#[derive(Serialize)]
struct ExternalRefMerklePayload<'a> {
    ref_id: &'a ExternalRefId,
    container_path: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    expected_sha256: &'a Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    target_graph_id: &'a Option<String>,
    payload_policy: PayloadPolicy,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    overrides: BTreeMap<&'a str, MerkleValue<'a>>,
}

impl<'a> MerkleValue<'a> {
    fn from_ir_value(
        graph: &'a CanonicalGraph,
        value: &'a IrValue,
        hashes: &'a BTreeMap<NodeId, String>,
    ) -> Self {
        match value {
            IrValue::Quantity(quantity) => Self::Quantity(quantity),
            IrValue::Scalar(number) => Self::Scalar(*number),
            IrValue::Int(number) => Self::Int(*number),
            IrValue::Bool(flag) => Self::Bool(*flag),
            IrValue::String(text) => Self::String(text.as_str()),
            IrValue::Vec3(coords) => Self::Vec3(*coords),
            IrValue::NodeRef { node_id, port } => Self::NodeRef {
                upstream_merkle: hashes
                    .get(node_id)
                    .expect("validated topological order computes upstream hashes first")
                    .as_str(),
                port: port.as_str(),
            },
            IrValue::BlobRef(handle) => {
                let entry = &graph.blobs[&handle.0];
                Self::BlobRef {
                    kind: entry.kind,
                    sha256: entry.sha256.as_str(),
                }
            }
            IrValue::ExternalRef(ref_id) => {
                let def = &graph.external_refs[&ref_id.0];
                Self::ExternalRef(ExternalRefMerklePayload::from_def(graph, def, hashes))
            }
            IrValue::TopoRefExpr(expr) => Self::TopoRefExpr(expr.as_str()),
            IrValue::List(items) => Self::List(
                items
                    .iter()
                    .map(|item| Self::from_ir_value(graph, item, hashes))
                    .collect(),
            ),
            IrValue::Map(entries) => Self::Map(
                entries
                    .iter()
                    .map(|(key, item)| (key.as_str(), Self::from_ir_value(graph, item, hashes)))
                    .collect(),
            ),
        }
    }
}

impl<'a> ExternalRefMerklePayload<'a> {
    fn from_def(
        graph: &'a CanonicalGraph,
        def: &'a ExternalRefDef,
        hashes: &'a BTreeMap<NodeId, String>,
    ) -> Self {
        let overrides = def
            .overrides
            .iter()
            .map(|(key, value)| {
                (
                    key.as_str(),
                    MerkleValue::from_ir_value(graph, value, hashes),
                )
            })
            .collect();
        Self {
            ref_id: &def.ref_id,
            container_path: def.container_path.as_str(),
            expected_sha256: &def.expected_sha256,
            target_graph_id: &def.target_graph_id,
            payload_policy: def.payload_policy,
            overrides,
        }
    }
}
