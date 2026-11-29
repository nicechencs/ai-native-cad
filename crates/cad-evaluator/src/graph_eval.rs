//! Incremental evaluation of Canonical Graph solids, implicit lattices, and SubD meshes.
//!
//! Bare coordinates use millimetres. Standard-library hole origins mark the
//! entry surface, with the drill extending toward negative Z. Geometry
//! assertions connect a `solid` and can supply enclosing `bbox_min` and
//! `bbox_max` coordinates alongside the optional boolean `condition`.

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, HashMap},
    fmt,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Instant,
};

use cad_assembly_solver::{
    AssemblyComponent, AssemblyMate, AssemblyMateKind, AssemblySystem, MateAnchor, RigidPose,
    SolveConfig, SolveReport,
};
#[cfg(feature = "container")]
use cad_container::{
    AicadProject, ContainerError, SqliteContainer, StorageKind, detect_storage_kind,
};
use cad_hir::{Diagnostic, Severity};
use cad_math::CoordFrame3D;
#[cfg(feature = "implicit")]
use cad_implicit::{
    BoxSdf, ConstantField, CylinderSdf, FieldRamp, ImplicitMesh, LatticeInfillSdf, ScalarField,
    StressDrivenThicknessField, TpmsField, TpmsSheetField, decode_voxel_field_blob,
};
#[cfg(feature = "implicit")]
use cad_ir::TpmsFamily;
use cad_ir::{
    BlobKind, BlobManifestEntry, CanonicalGraph, DatumRefSpec, ExternalRefId, FeatureBodyOp,
    FeatureSpec, GdtCharacteristic, IrError, IrNode, IrType, IrValue, KernelFingerprint,
    MateKindSpec, NodeErrorDetail, NodeId, NodeKind, NodeState, PayloadPolicy, PmiAnchor3D,
    PmiAnnotation3D, PmiDimKind, PmiDocument, PmiPayload, RoughnessSpec, ToleranceSpec, WeldSpec,
    compute_node_merkle_hashes,
};
use cad_kcl_bridge::eval_bridge::PmiOperation;
#[cfg(feature = "implicit")]
use cad_kernel_occt::CsgNode;
use cad_kernel_occt::{
    BBox3, CheckReport, CurveType, GeometryKernel, InterferenceViolation, KernelError,
    KernelOperationError, KernelPayload, PmiRecord, SolidShape, SurfaceType,
};
#[cfg(feature = "subd")]
use cad_kernel_occt::QuadGridSurfaceSpec;
use cad_mesh_io::LengthUnit;
pub use cad_scene_mesh::build_scene_mesh_with_pmi;
#[cfg(feature = "subd")]
use cad_subd::{SubDCage, SubDMesh, decode_subd_blob, subdivide, to_triangle_mesh};
use cad_syntax::Span;
use cad_topo::evolution::{KernelHistoryMapping, ParentEntityRef, propagate_lineage_with_history};
use cad_topo::{
    EvolutionOptions, EvolutionTolerances, FreshSlotStyle, LineageParent, MatchTolerances,
    RecoveryHint, ResolveResult, TopoRef, TopoSnapshot, resolve_topo_ref,
};
use sha2::{Digest, Sha256};

use crate::{
    asset_resolver::{AssetResolveError, AssetResolver, NoopAssetResolver},
    eval_diagnostics::{DFM_MAX_BLOCKED_AREA_RATIO, DfmAccessibility, dfm_tool_accessibility},
    extref_eval::{
        DeferredComponentSummary, ExternalRefContext, ProjectEvalInput, ResolvedExtRefPayload,
        evaluate_external_ref_component, transform_bbox,
    },
    graph_eval_output::source_node_span,
    graph_eval_topo::{
        BOOLEAN_BASE_PORTS, BOOLEAN_TOOL_PORTS, SOLID_PORTS, edge_samples, face_samples,
        primary_node_value,
    },
    import_geometry::{
        ImportFormat, ImportOptions, evaluate_import_for_family, evaluate_import_with_kernel,
        operation_diagnostic,
    },
    instanced_pattern::{EvaluatedDatumArray, EvaluatedInstancedPattern},
    merkle_cache::MerkleEvalCache,
    placement,
    scene_graph::{
        EvaluatedInstance, EvaluatedPrototype, EvaluatedScene, PrototypeHash, fingerprint,
    },
};

#[path = "graph_mech_features.rs"]
mod graph_mech_features;
#[path = "graph_sheet_metal.rs"]
mod graph_sheet_metal;
#[path = "graph_sketch_form.rs"]
mod graph_sketch_form;
#[path = "graph_spatial.rs"]
mod graph_spatial;

pub use crate::graph_eval_output::graph_report_to_evaluation_output;
pub use crate::graph_eval_topo::{
    collect_consumed_node_ids, consumed_solid_ids, select_terminal_solid_and_pattern_ids,
    select_terminal_solid_ids, snapshot_topology_from_solid, terminal_descendant_solid_ids,
};
pub use graph_sheet_metal::{
    FlangeWallFrame3D, RecordedFlangeHole, RecordedSheetMetalBend, SheetMetalBodyState,
};
pub use graph_sketch_form::SketchEvalSummary;
pub use graph_spatial::EvaluatedCurve3D;

/// Graph validation and serialization errors. Feature failures go in the report.
pub type GraphEvalError = IrError;

#[derive(Debug, Clone)]
pub struct NodeSnapshot {
    pub input_hash: String,
    pub state: NodeState,
    /// Geometry available to downstream nodes, including rollback geometry.
    pub solid: Option<SolidShape>,
    pub topo_snapshot: Option<TopoSnapshot>,
    pub sheet_metal: Option<SheetMetalBodyState>,
    pub diagnostic: Option<String>,
    /// Native diagnostic from this node, not from its rollback geometry.
    pub detail: Option<NodeErrorDetail>,
    /// Non-fatal warnings emitted by this node (e.g. DFM undercuts, unverified physics, preview open shell).
    pub warnings: Vec<NodeErrorDetail>,
    /// Actionable next step when this node failed. Absent on success and cache hits.
    pub recovery_hint: Option<RecoveryHint>,
}

#[derive(Default)]
pub struct GraphEvalCache {
    snapshots: BTreeMap<NodeId, NodeSnapshot>,
    outputs: BTreeMap<NodeId, CachedOutput>,
}

impl fmt::Debug for GraphEvalCache {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("GraphEvalCache")
            .field("snapshots", &self.snapshots)
            .finish()
    }
}

impl GraphEvalCache {
    pub fn get(&self, id: &NodeId) -> Option<&NodeSnapshot> {
        self.snapshots.get(id)
    }
}

/// `RecoveryHint` stores millimetre limits as `f64`, so this report is `PartialEq` only.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct NodeEvalReport {
    pub status: NodeState,
    pub from_cache: bool,
    pub failed_topo_refs: Vec<String>,
    pub error: Option<String>,
    /// Kept alongside `status` so existing `NodeState` constructors and snapshots are unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<NodeErrorDetail>,
    /// Present when a failure has a machine-readable next step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_hint: Option<RecoveryHint>,
}

#[derive(Debug, Default)]
pub struct GraphEvalReport {
    pub node_reports: BTreeMap<NodeId, NodeEvalReport>,
    pub output_solids: BTreeMap<NodeId, SolidShape>,
    /// L1 `CheckReport` computed once per evaluated solid output node.
    pub output_checks: BTreeMap<NodeId, CheckReport>,
    /// Placed world-space solids for evaluated `AssemblyComponent` nodes (local and eager `ExternalRef`).
    pub component_solids: BTreeMap<NodeId, SolidShape>,
    /// Part-local unplaced solids for evaluated `AssemblyComponent` nodes.
    pub local_component_solids: BTreeMap<NodeId, SolidShape>,
    /// Resolved `(origin_mm, rotation_deg)` placement per evaluated `AssemblyComponent` node.
    pub component_poses: BTreeMap<NodeId, ([f64; 3], [f64; 3])>,
    /// Part name per evaluated `AssemblyComponent` node.
    pub component_part_names: BTreeMap<NodeId, String>,
    /// Lightweight proxy bounds and metadata for `DeferredPayload` `ExternalRef` components.
    pub deferred_components: BTreeMap<NodeId, DeferredComponentSummary>,
    /// PMI annotations collected during graph evaluation.
    pub pmi_records: Vec<PmiRecord>,
    /// Typed annotations from the extended PMI operators, including their topology selectors.
    pub pmi_3d: Vec<PmiAnnotation3D>,
    /// Non-fatal warnings emitted per node (e.g. `W_DFM_UNDERCUT_FACES`, `W_PHYSICS_UNVERIFIED`).
    pub warnings: BTreeMap<NodeId, Vec<NodeErrorDetail>>,
    #[cfg(feature = "implicit")]
    pub output_implicit_meshes: BTreeMap<NodeId, ImplicitEvalOutput>,
    #[cfg(feature = "subd")]
    pub output_subd_meshes: BTreeMap<NodeId, SubDMesh>,
    pub output_instanced_patterns: BTreeMap<NodeId, EvaluatedInstancedPattern>,
    pub output_datum_arrays: BTreeMap<NodeId, EvaluatedDatumArray>,
    /// Deterministic 64-char hex Merkle hashes computed for every node in topological order.
    pub node_merkle_hashes: BTreeMap<NodeId, String>,
    /// Assembly poses and mate diagnostics keyed by node ID.
    pub assembly_solve_report: Option<SolveReport>,
    pub cache_hits: usize,
    pub cache_misses: usize,
    /// Number of cache misses, including suppressed nodes and failed operations.
    pub recomputed_nodes: usize,
    /// Sketch solve status for every evaluated `Sketch2D` node, including failures.
    pub sketch_reports: BTreeMap<NodeId, SketchEvalSummary>,
    /// Evaluated datum geometry in world coordinates.
    pub datum_points: BTreeMap<NodeId, [f64; 3]>,
    pub datum_frames: BTreeMap<NodeId, CoordFrame3D>,
    pub datum_planes: BTreeMap<NodeId, CoordFrame3D>,
    pub curves_3d: BTreeMap<NodeId, EvaluatedCurve3D>,
    /// Sheet-metal body states keyed by evaluated node ID (including downstream modifying features).
    pub sheet_metal_states: BTreeMap<NodeId, SheetMetalBodyState>,
}

impl GraphEvalReport {
    /// Return unconsumed terminal solid IDs and instanced-pattern IDs together
    /// so instanced patterns properly suppress their consumed seed solids and
    /// intermediate chained patterns.
    pub fn terminal_solid_and_pattern_ids(&self, graph: &CanonicalGraph) -> (Vec<NodeId>, Vec<NodeId>) {
        let pattern_ids: BTreeSet<NodeId> =
            self.output_instanced_patterns.keys().cloned().collect();
        select_terminal_solid_and_pattern_ids(graph, &self.output_solids, &pattern_ids)
    }

    /// Build an instanced scene from local solids and solved placements.
    pub fn to_evaluated_scene(
        &self,
        graph: &CanonicalGraph,
        kernel: &dyn GeometryKernel,
    ) -> EvaluatedScene {
        self.to_evaluated_scene_with_instance_limit(graph, kernel, 1_000_000)
    }

    /// Build an instanced scene from local solids, instanced patterns, and solved placements,
    /// enforcing an upper bound of `max_instances` total instances.
    /// When an output exceeds `max_instances`, it is omitted and a `W_SCENE_INSTANCE_LIMIT`
    /// warning is recorded in [`EvaluatedScene::diagnostics`].
    pub fn to_evaluated_scene_with_instance_limit(
        &self,
        graph: &CanonicalGraph,
        kernel: &dyn GeometryKernel,
        max_instances: usize,
    ) -> EvaluatedScene {
        let (terminal_solid_vec, terminal_pattern_vec) =
            self.terminal_solid_and_pattern_ids(graph);
        let terminal_solids: BTreeSet<NodeId> = terminal_solid_vec.into_iter().collect();
        let terminal_patterns: BTreeSet<NodeId> = terminal_pattern_vec.into_iter().collect();

        let mut scene = EvaluatedScene {
            part_name: graph.graph_id.clone(),
            is_assembly: false,
            prototypes: BTreeMap::new(),
            instances: Vec::with_capacity(graph.outputs.len()),
            total_bbox_mm: BBox3::empty(),
            diagnostics: Vec::new(),
        };
        for id in &graph.outputs {
            if let Some(pat) = self.output_instanced_patterns.get(id) {
                if !terminal_patterns.contains(id) {
                    continue;
                }
                let remaining = max_instances.saturating_sub(scene.instances.len());
                match pat.expand_into_evaluated_scene(remaining) {
                    Ok(expanded) => {
                        scene.is_assembly |= expanded.is_assembly;
                        for (hash, proto) in expanded.prototypes {
                            scene.prototypes.entry(hash).or_insert(proto);
                        }
                        scene.instances.extend(expanded.instances);
                        scene.total_bbox_mm = scene.total_bbox_mm.union(expanded.total_bbox_mm);
                    }
                    Err(reason) => {
                        tracing::warn!(
                            component = "cad-evaluator",
                            operation = "to_evaluated_scene",
                            node_id = %id.0,
                            max_instances,
                            total_instances = pat.total_instances,
                            "{reason}"
                        );
                        scene.diagnostics.push(Diagnostic {
                            code: "W_SCENE_INSTANCE_LIMIT".to_owned(),
                            severity: Severity::Warning,
                            message: format!(
                                "node `{}` ({} instances) omitted: {reason}",
                                id.0, pat.total_instances
                            ),
                            span: graph
                                .nodes
                                .get(&id.0)
                                .and_then(source_node_span)
                                .unwrap_or_default(),
                        });
                    }
                }
                continue;
            }
            let is_component = graph
                .nodes
                .get(&id.0)
                .is_some_and(|node| node.kind == NodeKind::AssemblyComponent);
            let (solid, origin, rotation, check) = if is_component {
                if let Some(report) = self.node_reports.get(id)
                    && matches!(report.status, NodeState::FailedWithRollback { .. })
                {
                    continue;
                }
                let Some(solid) = self.local_component_solids.get(id) else {
                    continue;
                };
                let (origin, rotation) = self.component_poses.get(id).copied().unwrap_or_default();
                (solid, origin, rotation, None)
            } else {
                if !terminal_solids.contains(id) {
                    continue;
                }
                let Some(solid) = self.output_solids.get(id) else {
                    continue;
                };
                (solid, [0.0; 3], [0.0; 3], self.output_checks.get(id))
            };
            if scene.instances.len() >= max_instances {
                tracing::warn!(
                    component = "cad-evaluator",
                    operation = "to_evaluated_scene",
                    node_id = %id.0,
                    max_instances,
                    "scene instance limit reached; omitting output node"
                );
                scene.diagnostics.push(Diagnostic {
                    code: "W_SCENE_INSTANCE_LIMIT".to_owned(),
                    severity: Severity::Warning,
                    message: format!(
                        "node `{}` omitted: scene instance limit ({max_instances}) reached",
                        id.0
                    ),
                    span: graph
                        .nodes
                        .get(&id.0)
                        .and_then(source_node_span)
                        .unwrap_or_default(),
                });
                continue;
            }
            scene.is_assembly |= is_component;
            let part_name = self
                .component_part_names
                .get(id)
                .map(String::as_str)
                .filter(|name| !name.is_empty())
                .or_else(|| (!solid.part_name.is_empty()).then_some(solid.part_name.as_str()))
                .unwrap_or(id.0.as_str());
            let mut hash = if part_name == solid.part_name {
                compute_prototype_hash(solid)
            } else {
                fingerprint(solid, part_name)
            };
            // Native shapes without tessellation may expose identical metrics.
            if solid.faces.is_empty()
                && let KernelPayload::Occt(local) = &solid.payload
            {
                while let Some(existing) = scene.prototypes.get(&hash) {
                    if matches!(&existing.solid.payload, KernelPayload::Occt(native) if Arc::ptr_eq(native, local))
                    {
                        break;
                    }
                    hash.0 = hash.0.wrapping_add(1);
                }
            }
            let prototype = scene.prototypes.entry(hash).or_insert_with(|| {
                let check = check.cloned().unwrap_or_else(|| kernel.check_solid(solid));
                let mut local = solid.clone();
                local.part_name = part_name.to_owned();
                Arc::new(EvaluatedPrototype {
                    hash,
                    part_name: part_name.to_owned(),
                    solid: Arc::new(local),
                    local_bbox_mm: check.bbox_mm,
                    check,
                })
            });
            let world_bbox_mm =
                transform_bbox(prototype.local_bbox_mm, placement(origin, rotation));
            scene.total_bbox_mm = scene.total_bbox_mm.union(world_bbox_mm);
            scene.instances.push(EvaluatedInstance {
                instance_id: id.0.clone(),
                component_id: is_component.then(|| id.0.clone()),
                part_name: part_name.to_owned(),
                prototype_hash: hash,
                origin_mm: origin,
                rotation_deg: rotation,
                world_bbox_mm,
            });
        }
        scene
    }

    /// Build an instanced scene up to `max_instances`, returning `Err` if any
    /// output exceeded the limit instead of emitting a truncated scene.
    pub fn try_to_evaluated_scene_with_instance_limit(
        &self,
        graph: &CanonicalGraph,
        kernel: &dyn GeometryKernel,
        max_instances: usize,
    ) -> Result<EvaluatedScene, String> {
        let scene = self.to_evaluated_scene_with_instance_limit(graph, kernel, max_instances);
        if let Some(diag) = scene
            .diagnostics
            .iter()
            .find(|diag| diag.code == "W_SCENE_INSTANCE_LIMIT")
        {
            return Err(diag.message.clone());
        }
        Ok(scene)
    }

    /// Returns `true` when any experimental track (implicit field or SubD) produced outputs.
    pub fn has_experimental_outputs(&self) -> bool {
        #[cfg(feature = "implicit")]
        if !self.output_implicit_meshes.is_empty() {
            return true;
        }
        #[cfg(feature = "subd")]
        if !self.output_subd_meshes.is_empty() {
            return true;
        }
        false
    }

    /// Summarize implicit outputs `(count, total_estimated_volume_mm3, bbox_mm)`
    /// across both materialized and lazy TPMS fields, independent of feature flags
    /// on downstream crates.
    pub fn implicit_output_summary(&self) -> (usize, f64, BBox3) {
        #[cfg(feature = "implicit")]
        {
            let mut count = 0usize;
            let mut volume = 0.0;
            let mut bbox = BBox3::empty();
            for imp in self.output_implicit_meshes.values() {
                count += 1;
                volume += imp.estimated_volume_mm3;
                let imp_bbox = imp.clamped_bbox_mm();
                if imp_bbox.is_valid() {
                    bbox = bbox.union(imp_bbox);
                }
            }
            (count, volume, bbox)
        }
        #[cfg(not(feature = "implicit"))]
        {
            (0, 0.0, BBox3::empty())
        }
    }
}

#[cfg(feature = "implicit")]
#[derive(Debug, Clone)]
pub struct ImplicitEvalOutput {
    pub mesh: ImplicitMesh,
    pub estimated_volume_mm3: f64,
    /// Estimated material volume divided by the volume of the clipping domain.
    pub relative_density: f64,
    pub lazy_spec: Option<cad_implicit::TpmsArraySpec>,
    pub domain_bbox_mm: BBox3,
    pub cell_counts: [u64; 3],
    pub total_cells: u64,
    pub materialized: bool,
}

#[cfg(feature = "implicit")]
impl ImplicitEvalOutput {
    /// Returns the TPMS lattice bounding box clamped to the clipping domain's bounds.
    pub fn clamped_bbox_mm(&self) -> BBox3 {
        let domain = self.domain_bbox_mm;
        if let Some(spec) = &self.lazy_spec {
            let (min, max) = spec.bbox_mm();
            let spec_bbox = BBox3 { min, max };
            if domain.is_valid() {
                let intersected = BBox3 {
                    min: std::array::from_fn(|i| spec_bbox.min[i].max(domain.min[i])),
                    max: std::array::from_fn(|i| spec_bbox.max[i].min(domain.max[i])),
                };
                if intersected.is_valid() {
                    return intersected;
                }
                return domain;
            }
            return spec_bbox;
        }
        domain
    }
}

#[derive(Debug, Clone)]
struct PlacementMateCheck {
    id: String,
    mate_kind: String,
    comp_a: String,
    comp_b: String,
    axis: Option<[f64; 3]>,
    offset_mm: f64,
}

enum CachedOutput {
    Point3([f64; 3]),
    Frame(CoordFrame3D),
    Plane(CoordFrame3D),
    Curve3D(Box<EvaluatedCurve3D>),
    InstancedPattern(EvaluatedInstancedPattern),
    DatumArray(EvaluatedDatumArray),
    #[cfg(feature = "implicit")]
    Scalar(Arc<dyn ScalarField>),
    #[cfg(feature = "implicit")]
    Tpms {
        base: TpmsField,
        thickness: Option<Arc<dyn ScalarField>>,
    },
    #[cfg(feature = "subd")]
    SubD {
        mesh: SubDMesh,
        cage: SubDCage,
    },
    #[cfg(feature = "implicit")]
    Implicit(ImplicitEvalOutput),
    AssemblyComponent {
        component: AssemblyComponent,
        part_name: String,
        local_solid: Option<SolidShape>,
        extref_payload: Option<ResolvedExtRefPayload>,
    },
    AssemblyMate(AssemblyMate),
    PlacementMate(PlacementMateCheck),
    Sketch(Box<graph_sketch_form::SolvedSketch>),
    Pmi {
        target_solid: Option<NodeId>,
        record: PmiRecord,
        annotations: Vec<PmiAnnotation3D>,
    },
}

#[cfg(feature = "implicit")]
struct HalfField(Arc<dyn ScalarField>);

#[cfg(feature = "implicit")]
impl ScalarField for HalfField {
    fn eval(&self, p: [f64; 3]) -> f64 {
        0.5 * self.0.eval(p)
    }
}

/// Fingerprint the local geometry, topology and part name of a solid.
pub fn compute_prototype_hash(solid: &SolidShape) -> PrototypeHash {
    fingerprint(solid, &solid.part_name)
}

pub struct GraphEvaluator<'kernel> {
    kernel: &'kernel dyn GeometryKernel,
    resolver: &'kernel dyn AssetResolver,
    next_import_instance: AtomicUsize,
    cache: GraphEvalCache,
    merkle_cache: MerkleEvalCache,
    explicit_kernel_fingerprint: Option<KernelFingerprint>,
    ext_ref_ctx: ExternalRefContext,
    brep_only_intermediates: bool,
    kernel_identity: Option<(&'static str, usize)>,
}

impl<'kernel> GraphEvaluator<'kernel> {
    pub fn new(kernel: &'kernel dyn GeometryKernel) -> Self {
        Self::with_resolver(kernel, &NoopAssetResolver)
    }

    /// Construct a `GraphEvaluator` with an explicit workspace `AssetResolver` for filesystem imports.
    pub fn with_resolver(
        kernel: &'kernel dyn GeometryKernel,
        resolver: &'kernel dyn AssetResolver,
    ) -> Self {
        Self {
            kernel,
            resolver,
            next_import_instance: AtomicUsize::new(0),
            cache: GraphEvalCache::default(),
            merkle_cache: MerkleEvalCache::new(),
            explicit_kernel_fingerprint: None,
            ext_ref_ctx: ExternalRefContext::default(),
            brep_only_intermediates: false,
            kernel_identity: None,
        }
    }

    /// Construct a `GraphEvaluator` seeded with an existing node-level `MerkleEvalCache`.
    pub fn with_merkle_cache(
        kernel: &'kernel dyn GeometryKernel,
        merkle_cache: MerkleEvalCache,
    ) -> Self {
        Self {
            kernel,
            resolver: &NoopAssetResolver,
            next_import_instance: AtomicUsize::new(0),
            cache: GraphEvalCache::default(),
            merkle_cache,
            explicit_kernel_fingerprint: None,
            ext_ref_ctx: ExternalRefContext::default(),
            brep_only_intermediates: false,
            kernel_identity: None,
        }
    }

    /// Skip preview tessellation for exact imports used as intermediates.
    pub fn with_brep_only_intermediates(mut self, brep_only: bool) -> Self {
        self.brep_only_intermediates = brep_only;
        self
    }

    /// Replace the `AssetResolver` used for filesystem `ImportAsset` nodes.
    pub fn set_resolver(&mut self, resolver: &'kernel dyn AssetResolver) {
        self.resolver = resolver;
    }

    pub fn cache(&self) -> &GraphEvalCache {
        &self.cache
    }

    /// Access the node-level Merkle geometry snapshot cache and its hit/miss telemetry.
    pub fn merkle_cache(&self) -> &MerkleEvalCache {
        &self.merkle_cache
    }

    /// Mutably access the node-level Merkle geometry snapshot cache.
    pub fn merkle_cache_mut(&mut self) -> &mut MerkleEvalCache {
        &mut self.merkle_cache
    }

    /// Override the `(kernel_id, kernel_version)` fingerprint used for Merkle cache keys.
    pub fn set_kernel_fingerprint(&mut self, fingerprint: KernelFingerprint) {
        self.explicit_kernel_fingerprint = Some(fingerprint);
    }

    /// Resolve the active `KernelFingerprint` for `kernel`.
    pub fn effective_kernel_fingerprint(&self, kernel: &dyn GeometryKernel) -> KernelFingerprint {
        self.explicit_kernel_fingerprint.clone().unwrap_or_else(|| {
            KernelFingerprint::new(kernel.backend_name(), env!("CARGO_PKG_VERSION"))
        })
    }

    /// Configure parent container and optional workspace sandbox root for resolving `ExternalRef` paths.
    pub fn set_external_ref_roots(
        &mut self,
        parent_container: Option<PathBuf>,
        workspace_root: Option<PathBuf>,
    ) {
        self.ext_ref_ctx.parent_container = parent_container.clone();
        self.ext_ref_ctx.workspace_root = workspace_root;
        self.ext_ref_ctx.active_chain.clear();
        if let Some(parent) = parent_container
            && let Ok(canon) = std::fs::canonicalize(parent)
        {
            self.ext_ref_ctx
                .active_chain
                .push(format!("path:{}", canon.display()));
        }
    }

    /// Pre-register an in-memory `AicadProject` for `ExternalRef` resolution (by `ref_id` or `container_path`).
    #[cfg(feature = "container")]
    pub fn register_external_project(&mut self, key: impl Into<String>, project: AicadProject) {
        self.ext_ref_ctx
            .registered_projects
            .insert(key.into(), std::sync::Arc::new(project.into()));
    }

    pub(crate) fn set_external_ref_context(&mut self, ctx: ExternalRefContext) {
        self.ext_ref_ctx = ctx;
    }

    /// Evaluate a project using its supplied blobs, paths and preloaded external references.
    pub fn evaluate_project_input(
        &mut self,
        input: &ProjectEvalInput<'_>,
    ) -> Result<GraphEvalReport, GraphEvalError> {
        let previous = self.ext_ref_ctx.clone();
        self.set_external_ref_roots(
            input.parent_container.map(Path::to_path_buf),
            input.workspace_root.map(Path::to_path_buf),
        );
        self.ext_ref_ctx.preloaded = input.external_refs.cloned().unwrap_or_default();
        let result = self.evaluate_graph_with_blobs(input.graph, input.blobs, self.kernel);
        self.ext_ref_ctx = previous;
        result
    }

    /// Evaluate the active branch, synchronizing the persistent BRep cache.
    #[cfg(feature = "container")]
    pub fn evaluate_sqlite_container(
        &mut self,
        container: &mut SqliteContainer,
    ) -> Result<GraphEvalReport, ContainerError> {
        self.evaluate_sqlite_branch(container, None)
    }

    /// Evaluate a named (or active) SQLite branch, synchronizing the persistent BRep cache.
    #[cfg(feature = "container")]
    pub fn evaluate_sqlite_branch(
        &mut self,
        container: &mut SqliteContainer,
        branch_opt: Option<&str>,
    ) -> Result<GraphEvalReport, ContainerError> {
        let workspace_root = self.ext_ref_ctx.workspace_root.clone();
        self.evaluate_sqlite_branch_in_workspace(container, branch_opt, workspace_root.as_deref())
    }

    #[cfg(feature = "container")]
    fn evaluate_sqlite_branch_in_workspace(
        &mut self,
        container: &mut SqliteContainer,
        branch_opt: Option<&str>,
        workspace_root: Option<&Path>,
    ) -> Result<GraphEvalReport, ContainerError> {
        let graph = match branch_opt {
            Some(branch) => container.load_branch_graph(branch)?,
            None => container.load_active_graph()?,
        };
        let blobs = container.load_graph_blobs(&graph)?;
        let ext_refs = crate::PreloadedExternalRefs::preload_from_sqlite(container, &graph)?;
        let input = ProjectEvalInput {
            graph: &graph,
            blobs: &blobs,
            parent_container: Some(container.path()),
            workspace_root,
            external_refs: Some(&ext_refs),
        };
        let kernel_fp = self.effective_kernel_fingerprint(self.kernel);
        let hashes = compute_node_merkle_hashes(&graph)?;
        self.merkle_cache
            .load_hashes_from_persistent_cache(container, &hashes, &kernel_fp)?;
        let report = self.evaluate_project_input(&input)?;

        let mut nominal_persistable_hashes = BTreeMap::new();
        for (node_id, hash) in &hashes {
            if report
                .node_reports
                .get(node_id)
                .is_some_and(|nr| nr.status == NodeState::Valid)
            {
                nominal_persistable_hashes.insert(node_id.clone(), hash.clone());
            }
        }
        let pinned_outputs: BTreeSet<&NodeId> = graph.outputs.iter().collect();
        self.merkle_cache.flush_hashes_to_persistent_cache(
            container,
            &nominal_persistable_hashes,
            &pinned_outputs,
            &kernel_fp,
        )?;

        Ok(report)
    }

    /// Evaluate an SQLite or unpacked `.aicad` project at `container_path`.
    #[cfg(feature = "container")]
    pub fn evaluate_project_at_path(
        &mut self,
        container_path: &Path,
        workspace_root: Option<&Path>,
    ) -> Result<GraphEvalReport, ContainerError> {
        let configured_workspace = self.ext_ref_ctx.workspace_root.clone();
        let workspace_root = workspace_root.or(configured_workspace.as_deref());
        match detect_storage_kind(container_path)? {
            StorageKind::SqliteContainer => {
                let mut sqlite = SqliteContainer::open(container_path)?;
                self.evaluate_sqlite_branch_in_workspace(&mut sqlite, None, workspace_root)
            }
            _ => {
                let project = AicadProject::load_any(container_path)?;
                let input = ProjectEvalInput {
                    graph: &project.graph,
                    blobs: &project.blobs,
                    parent_container: Some(container_path),
                    workspace_root,
                    external_refs: None,
                };
                Ok(self.evaluate_project_input(&input)?)
            }
        }
    }

    /// Validate the graph, then evaluate every branch in dependency order.
    /// A feature failure is represented in its node report.
    pub fn evaluate(&mut self, graph: &CanonicalGraph) -> Result<GraphEvalReport, IrError> {
        self.evaluate_graph_with_blobs(graph, &BTreeMap::new(), self.kernel)
    }

    /// Evaluate a scene without placing assembly meshes in world space.
    pub fn evaluate_scene(&mut self, graph: &CanonicalGraph) -> Result<EvaluatedScene, IrError> {
        let report = self.evaluate_graph_with_blobs_inner(
            graph,
            &BTreeMap::new(),
            self.kernel,
            None,
            false,
        )?;
        Ok(report.to_evaluated_scene(graph, self.kernel))
    }

    /// Evaluate with an explicit kernel and an empty blob map.
    pub fn evaluate_graph(
        &mut self,
        graph: &CanonicalGraph,
        kernel: &dyn GeometryKernel,
    ) -> Result<GraphEvalReport, GraphEvalError> {
        self.evaluate_graph_with_blobs(graph, &BTreeMap::new(), kernel)
    }

    /// Evaluate with in-memory blob payloads, looking up the manifest path before the handle.
    pub fn evaluate_graph_with_blobs(
        &mut self,
        graph: &CanonicalGraph,
        blobs: &BTreeMap<String, Vec<u8>>,
        kernel: &dyn GeometryKernel,
    ) -> Result<GraphEvalReport, GraphEvalError> {
        self.evaluate_graph_with_blobs_inner(graph, blobs, kernel, None, true)
    }

    pub(crate) fn evaluate_graph_with_blobs_and_shared_merkle(
        &mut self,
        graph: &CanonicalGraph,
        blobs: &BTreeMap<String, Vec<u8>>,
        kernel: &dyn GeometryKernel,
        shared_merkle: &MerkleEvalCache,
    ) -> Result<GraphEvalReport, GraphEvalError> {
        self.evaluate_graph_with_blobs_inner(graph, blobs, kernel, Some(shared_merkle), true)
    }

    fn evaluate_graph_with_blobs_inner(
        &mut self,
        graph: &CanonicalGraph,
        blobs: &BTreeMap<String, Vec<u8>>,
        kernel: &dyn GeometryKernel,
        shared_merkle: Option<&MerkleEvalCache>,
        place_component_meshes: bool,
    ) -> Result<GraphEvalReport, GraphEvalError> {
        let eval_t0 = Instant::now();
        let graph_span = tracing::info_span!(
            "evaluate_graph",
            component = "cad-evaluator",
            operation = "evaluate_graph"
        );
        let _entered = graph_span.enter();

        // Formula values are written on a clone so `DimInput::Param` and sketch
        // dimensions read the current result. Cycle and dimension errors abort
        // the whole evaluation instead of keeping a stale literal.
        let mut resolved = graph.clone();
        if let Err(err) = resolved.evaluate_formulas() {
            tracing::error!(
                component = "cad-evaluator",
                operation = "evaluate_graph",
                duration_ms = eval_t0.elapsed().as_secs_f64() * 1000.0,
                error_type = "GraphEvalError",
                "{}",
                cad_observe::sanitize_message(&err.to_string())
            );
            return Err(err);
        }
        let graph = &resolved;

        let order = match execution_order(graph) {
            Ok(order) => order,
            Err(err) => {
                tracing::error!(
                    component = "cad-evaluator",
                    operation = "evaluate_graph",
                    duration_ms = eval_t0.elapsed().as_secs_f64() * 1000.0,
                    error_type = "GraphEvalError",
                    "{}",
                    cad_observe::sanitize_message(&err.to_string())
                );
                return Err(err);
            }
        };
        let identity = (
            kernel.backend_name(),
            std::ptr::from_ref(kernel).cast::<()>().addr(),
        );
        if self.kernel_identity.is_some_and(|old| old != identity) {
            self.cache = GraphEvalCache::default();
            if shared_merkle.is_none() && self.explicit_kernel_fingerprint.is_none() {
                self.merkle_cache = MerkleEvalCache::new();
            }
        }
        self.kernel_identity = Some(identity);

        let kernel_fp = self.effective_kernel_fingerprint(kernel);
        let merkle_hashes = compute_merkle_hashes_for_eval(graph, &order)?;
        let active_merkle = shared_merkle.unwrap_or(&self.merkle_cache);
        let mut nominal_clean = BTreeSet::<NodeId>::new();

        let mut report = GraphEvalReport {
            node_merkle_hashes: merkle_hashes.clone(),
            ..GraphEvalReport::default()
        };

        let wavefronts = partition_wavefronts(graph, &order);
        let max_workers = std::thread::available_parallelism()
            .map(usize::from)
            .unwrap_or(4)
            .max(1);

        enum WaveItemState {
            DirectHit { duration_ms: f64 },
            MerkleHit { duration_ms: f64 },
            Scheduled { task_idx: usize },
            Deferred {
                id: NodeId,
                input_hash: String,
                merkle_brep_eligible: bool,
                node_t0: Instant,
            },
        }

        struct WaveTask {
            id: NodeId,
            input_hash: String,
            merkle_brep_eligible: bool,
            needs_import_slot: bool,
            import_instance_override: Option<usize>,
            node_t0: Instant,
        }

        struct LevelPrepared {
            id: NodeId,
            upstream_nominal: bool,
            state: WaveItemState,
        }

        for level in wavefronts {
            let mut prepared = Vec::with_capacity(level.len());
            let mut tasks = Vec::<WaveTask>::new();
            let mut planned_merkle_misses = BTreeSet::<String>::new();
            let mut planned_ext_refs = BTreeSet::<ExternalRefId>::new();

            for id in level {
                let node_t0 = Instant::now();
                let node = &graph.nodes[&id.0];
                let upstream_nominal = all_upstream_nominal_clean(graph, node, &nominal_clean);
                let merkle_brep_eligible = !self.brep_only_intermediates
                    && node.state != NodeState::Suppressed
                    && upstream_nominal
                    && is_brep_merkle_cacheable_kind(&node.kind)
                    && !has_upstream_sheet_metal(graph, node, &self.cache)
                    && !(node.kind == NodeKind::ImportAsset && !node.inputs.contains_key("blob"));

                let input_hash = {
                    let mut inputs = NodeInputs {
                        graph,
                        node,
                        cache: &self.cache,
                        blobs,
                        blob: None,
                        resolver: self.resolver,
                        next_import_instance: &self.next_import_instance,
                        brep_only_intermediates: self.brep_only_intermediates,
                        import_instance_override: None,
                    };
                    inputs.blob = inputs.resolve_blob();
                    inputs.input_hash(&self.ext_ref_ctx)?
                };

                let direct_cache_hit = self
                    .cache
                    .get(&id)
                    .is_some_and(|snapshot| snapshot.input_hash == input_hash);

                if direct_cache_hit {
                    if merkle_brep_eligible
                        && self
                            .cache
                            .get(&id)
                            .is_some_and(|snap| snap.state == NodeState::Valid && snap.solid.is_some())
                    {
                        active_merkle.record_hit_shared();
                    }
                    report.cache_hits += 1;
                    prepared.push(LevelPrepared {
                        id,
                        upstream_nominal,
                        state: WaveItemState::DirectHit {
                            duration_ms: node_t0.elapsed().as_secs_f64() * 1000.0,
                        },
                    });
                    continue;
                }

                let merkle_hash = merkle_hashes.get(&id);
                let merkle_already_planned = merkle_brep_eligible
                    && merkle_hash.is_some_and(|mh| planned_merkle_misses.contains(mh));

                if !merkle_already_planned
                    && merkle_brep_eligible
                    && let Some(merkle_hash) = merkle_hash
                    && let Some((solid, topo_snapshot)) = active_merkle.get_shared(
                        merkle_hash,
                        &kernel_fp,
                        &id,
                        node.kind == NodeKind::TagFaces,
                    )
                {
                    self.cache.snapshots.insert(
                        id.clone(),
                        NodeSnapshot {
                            input_hash,
                            state: NodeState::Valid,
                            solid: Some(solid),
                            topo_snapshot: Some(topo_snapshot),
                            sheet_metal: None,
                            diagnostic: None,
                            detail: None,
                            warnings: Vec::new(),
                            recovery_hint: None,
                        },
                    );
                    self.cache.outputs.remove(&id);
                    report.cache_hits += 1;
                    prepared.push(LevelPrepared {
                        id,
                        upstream_nominal,
                        state: WaveItemState::MerkleHit {
                            duration_ms: node_t0.elapsed().as_secs_f64() * 1000.0,
                        },
                    });
                    continue;
                }

                let ext_ref_duplicate = if node.kind == NodeKind::AssemblyComponent
                    && node.state != NodeState::Suppressed
                    && let Some(IrValue::ExternalRef(ref_id)) = node.inputs.get("external_ref")
                    && graph
                        .external_refs
                        .get(&ref_id.0)
                        .is_some_and(|def| def.payload_policy == PayloadPolicy::Eager)
                {
                    !planned_ext_refs.insert(ref_id.clone())
                } else {
                    false
                };

                if merkle_already_planned || ext_ref_duplicate {
                    prepared.push(LevelPrepared {
                        id: id.clone(),
                        upstream_nominal,
                        state: WaveItemState::Deferred {
                            id,
                            input_hash,
                            merkle_brep_eligible,
                            node_t0,
                        },
                    });
                    continue;
                }

                if merkle_brep_eligible && let Some(mh) = merkle_hash {
                    planned_merkle_misses.insert(mh.clone());
                }

                let needs_import_slot = node.kind == NodeKind::ImportAsset
                    && node.state != NodeState::Suppressed
                    && !node.inputs.contains_key("blob");
                let task_idx = tasks.len();
                tasks.push(WaveTask {
                    id: id.clone(),
                    input_hash,
                    merkle_brep_eligible,
                    needs_import_slot,
                    import_instance_override: None,
                    node_t0,
                });
                prepared.push(LevelPrepared {
                    id,
                    upstream_nominal,
                    state: WaveItemState::Scheduled { task_idx },
                });
            }

            let mut computed: Vec<Option<(NodeSnapshot, Option<CachedOutput>, f64)>> =
                (0..tasks.len()).map(|_| None).collect();

            if !tasks.is_empty() {
                if tasks.len() >= 2
                    && let (Some(sync_kernel), Some(sync_resolver)) =
                        (kernel.as_sync_kernel(), self.resolver.as_sync_resolver())
                {
                    for task in &mut tasks {
                        if task.needs_import_slot {
                            task.import_instance_override =
                                Some(self.next_import_instance.fetch_add(1, Ordering::Relaxed));
                        }
                    }
                    let worker_count = tasks.len().min(max_workers);
                    let next_idx = AtomicUsize::new(0);
                    let dispatch = tracing::dispatcher::get_default(|d| d.clone());
                    let worker_outputs = std::thread::scope(|scope| {
                        let mut handles = Vec::with_capacity(worker_count);
                        for _ in 0..worker_count {
                            handles.push(scope.spawn(|| {
                                tracing::dispatcher::with_default(&dispatch, || {
                                    let mut local = Vec::new();
                                    loop {
                                        let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                                        if idx >= tasks.len() {
                                            break;
                                        }
                                        let task = &tasks[idx];
                                        let node = &graph.nodes[&task.id.0];
                                        let mut inputs = NodeInputs {
                                            graph,
                                            node,
                                            cache: &self.cache,
                                            blobs,
                                            blob: None,
                                            resolver: sync_resolver,
                                            next_import_instance: &self.next_import_instance,
                                            brep_only_intermediates: self.brep_only_intermediates,
                                            import_instance_override: task.import_instance_override,
                                        };
                                        inputs.blob = inputs.resolve_blob();
                                        let (snapshot, output) = inputs.evaluate(
                                            sync_kernel,
                                            task.input_hash.clone(),
                                            &self.ext_ref_ctx,
                                            active_merkle,
                                        );
                                        let elapsed_ms =
                                            task.node_t0.elapsed().as_secs_f64() * 1000.0;
                                        local.push((idx, (snapshot, output, elapsed_ms)));
                                    }
                                    local
                                })
                            }));
                        }
                        let mut all = Vec::with_capacity(tasks.len());
                        for handle in handles {
                            if let Ok(chunk) = handle.join() {
                                all.extend(chunk);
                            }
                        }
                        all
                    });
                    for (idx, result) in worker_outputs {
                        computed[idx] = Some(result);
                    }
                } else {
                    for (idx, task) in tasks.iter().enumerate() {
                        let node = &graph.nodes[&task.id.0];
                        let mut inputs = NodeInputs {
                            graph,
                            node,
                            cache: &self.cache,
                            blobs,
                            blob: None,
                            resolver: self.resolver,
                            next_import_instance: &self.next_import_instance,
                            brep_only_intermediates: self.brep_only_intermediates,
                            import_instance_override: None,
                        };
                        inputs.blob = inputs.resolve_blob();
                        let (snapshot, output) = inputs.evaluate(
                            kernel,
                            task.input_hash.clone(),
                            &self.ext_ref_ctx,
                            active_merkle,
                        );
                        let elapsed_ms = task.node_t0.elapsed().as_secs_f64() * 1000.0;
                        computed[idx] = Some((snapshot, output, elapsed_ms));
                    }
                }
            }

            for item in prepared {
                let id = item.id;
                let upstream_nominal = item.upstream_nominal;
                let (from_cache, node_duration_ms) = match item.state {
                    WaveItemState::DirectHit { duration_ms }
                    | WaveItemState::MerkleHit { duration_ms } => (true, duration_ms),
                    WaveItemState::Scheduled { task_idx } => {
                        let task = &tasks[task_idx];
                        let (snapshot, output, duration_ms) =
                            computed[task_idx].take().expect("scheduled task completed");
                        if task.merkle_brep_eligible
                            && snapshot.state == NodeState::Valid
                            && let (Some(merkle_hash), Some(solid), Some(topo)) = (
                                merkle_hashes.get(&id),
                                snapshot.solid.as_ref(),
                                snapshot.topo_snapshot.as_ref(),
                            )
                        {
                            active_merkle.insert_shared(
                                merkle_hash.clone(),
                                &kernel_fp,
                                &id,
                                solid.clone(),
                                topo.clone(),
                            );
                        }
                        self.cache.snapshots.insert(id.clone(), snapshot);
                        if let Some(output) = output {
                            self.cache.outputs.insert(id.clone(), output);
                        } else {
                            self.cache.outputs.remove(&id);
                        }
                        report.recomputed_nodes += 1;
                        report.cache_misses += 1;
                        (false, duration_ms)
                    }
                    WaveItemState::Deferred {
                        id: def_id,
                        input_hash,
                        merkle_brep_eligible,
                        node_t0,
                    } => {
                        let node = &graph.nodes[&def_id.0];
                        if merkle_brep_eligible
                            && let Some(merkle_hash) = merkle_hashes.get(&def_id)
                            && let Some((solid, topo_snapshot)) = active_merkle.get_shared(
                                merkle_hash,
                                &kernel_fp,
                                &def_id,
                                node.kind == NodeKind::TagFaces,
                            )
                        {
                            self.cache.snapshots.insert(
                                def_id.clone(),
                                NodeSnapshot {
                                    input_hash,
                                    state: NodeState::Valid,
                                    solid: Some(solid),
                                    topo_snapshot: Some(topo_snapshot),
                                    sheet_metal: None,
                                    diagnostic: None,
                                    detail: None,
                                    warnings: Vec::new(),
                                    recovery_hint: None,
                                },
                            );
                            self.cache.outputs.remove(&def_id);
                            report.cache_hits += 1;
                            (true, node_t0.elapsed().as_secs_f64() * 1000.0)
                        } else {
                            let mut inputs = NodeInputs {
                                graph,
                                node,
                                cache: &self.cache,
                                blobs,
                                blob: None,
                                resolver: self.resolver,
                                next_import_instance: &self.next_import_instance,
                                brep_only_intermediates: self.brep_only_intermediates,
                                import_instance_override: None,
                            };
                            inputs.blob = inputs.resolve_blob();
                            let (snapshot, output) = inputs.evaluate(
                                kernel,
                                input_hash,
                                &self.ext_ref_ctx,
                                active_merkle,
                            );
                            if merkle_brep_eligible
                                && snapshot.state == NodeState::Valid
                                && let (Some(merkle_hash), Some(solid), Some(topo)) = (
                                    merkle_hashes.get(&def_id),
                                    snapshot.solid.as_ref(),
                                    snapshot.topo_snapshot.as_ref(),
                                )
                            {
                                active_merkle.insert_shared(
                                    merkle_hash.clone(),
                                    &kernel_fp,
                                    &def_id,
                                    solid.clone(),
                                    topo.clone(),
                                );
                            }
                            self.cache.snapshots.insert(def_id.clone(), snapshot);
                            if let Some(output) = output {
                                self.cache.outputs.insert(def_id.clone(), output);
                            } else {
                                self.cache.outputs.remove(&def_id);
                            }
                            report.recomputed_nodes += 1;
                            report.cache_misses += 1;
                            (false, node_t0.elapsed().as_secs_f64() * 1000.0)
                        }
                    }
                };

                let snapshot = &self.cache.snapshots[&id];
                if upstream_nominal && snapshot.state == NodeState::Valid {
                    nominal_clean.insert(id.clone());
                }

                match &snapshot.state {
                    NodeState::Valid => {
                        tracing::debug!(
                            component = "cad-evaluator",
                            operation = "evaluate_node",
                            node_id = %id.0,
                            duration_ms = node_duration_ms,
                            from_cache,
                            "node evaluated"
                        );
                    }
                    NodeState::FailedWithRollback { reason, .. } => {
                        if let Some(detail) = snapshot.detail.as_ref() {
                            let msg = cad_observe::sanitize_message(&detail.message);
                            tracing::error!(
                                component = "cad-evaluator",
                                operation = detail.operation.as_deref().unwrap_or("evaluate_node"),
                                node_id = %id.0,
                                code = detail.code.as_str(),
                                native_status = detail.native_status,
                                duration_ms = node_duration_ms,
                                "{msg}"
                            );
                        } else {
                            let msg = cad_observe::sanitize_message(reason);
                            tracing::error!(
                                component = "cad-evaluator",
                                operation = "evaluate_node",
                                node_id = %id.0,
                                error_type = "NodeRollback",
                                duration_ms = node_duration_ms,
                                "{msg}"
                            );
                        }
                    }
                    NodeState::Suppressed | NodeState::Stale => {}
                }

                if !snapshot.warnings.is_empty() {
                    report.warnings.insert(id.clone(), snapshot.warnings.clone());
                }

                let failed_topo_refs = match &snapshot.state {
                    NodeState::FailedWithRollback {
                        failed_topo_refs, ..
                    } => failed_topo_refs.clone(),
                    _ => Vec::new(),
                };
                report.node_reports.insert(
                    id,
                    NodeEvalReport {
                        status: snapshot.state.clone(),
                        from_cache,
                        failed_topo_refs,
                        error: snapshot.diagnostic.clone(),
                        detail: snapshot.detail.clone(),
                        recovery_hint: snapshot.recovery_hint.clone(),
                    },
                );
            }
        }
        self.cache
            .snapshots
            .retain(|id, _| graph.nodes.contains_key(&id.0));
        self.cache
            .outputs
            .retain(|id, _| graph.nodes.contains_key(&id.0));

        if graph
            .nodes
            .values()
            .any(|node| node.kind == NodeKind::AssemblyMate && node.state != NodeState::Suppressed)
        {
            self.solve_assembly(&mut report);
        }
        self.populate_component_payloads(graph, kernel, &mut report, place_component_meshes);

        for (id, output) in &self.cache.outputs {
            match output {
                CachedOutput::Sketch(solved) => {
                    report
                        .sketch_reports
                        .insert(id.clone(), solved.summary.clone());
                }
                CachedOutput::Point3(point) => {
                    report.datum_points.insert(id.clone(), *point);
                }
                CachedOutput::Frame(frame) => {
                    report.datum_frames.insert(id.clone(), *frame);
                }
                CachedOutput::Plane(plane) => {
                    report.datum_planes.insert(id.clone(), *plane);
                }
                CachedOutput::Curve3D(curve) => {
                    report.curves_3d.insert(id.clone(), (**curve).clone());
                }
                _ => {}
            }
        }
        for id in &order {
            if let Some(snap) = self.cache.snapshots.get(id)
                && matches!(snap.state, NodeState::Valid | NodeState::Suppressed)
                && let Some(sm) = snap.sheet_metal.as_ref()
            {
                report.sheet_metal_states.insert(id.clone(), sm.clone());
            }
        }

        let is_assembly = graph.outputs.iter().any(|id| {
            graph
                .nodes
                .get(&id.0)
                .is_some_and(|node| node.kind == NodeKind::AssemblyComponent)
        });
        let occurrences = pmi_occurrences(graph, &report, place_component_meshes);
        let mut pmi_entries: Vec<(Option<NodeId>, PmiRecord)> = Vec::new();
        for id in &order {
            if let Some(CachedOutput::Pmi {
                target_solid,
                record,
                annotations,
            }) = self.cache.outputs.get(id)
            {
                pmi_entries.push((target_solid.clone(), record.clone()));
                let part_owner = graph.nodes[&id.0]
                    .metadata
                    .get("dsl.pmi_owner")
                    .map(|id| NodeId(id.clone()));
                if let Some(target) = target_solid
                    .as_ref()
                    .or(part_owner.as_ref())
                    .filter(|_| is_assembly)
                {
                    for occurrence in occurrences_of_pmi_target(graph, &occurrences, target) {
                        for annotation in annotations {
                            let mut placed = annotation.clone();
                            placed.id = format!("{}::{}", occurrence.id, annotation.id);
                            placed.anchor.component_id = Some(occurrence.id.clone());
                            transform_pmi_anchor(&mut placed.anchor, occurrence.transform);
                            report.pmi_3d.push(placed);
                        }
                    }
                } else {
                    report.pmi_3d.extend(annotations.iter().cloned());
                }
            }
        }
        merge_pmi_document_blob(graph, blobs, &mut report);
        // Also collect thread PMI from evaluated solid nodes (e.g. standalone tapped-hole tools)
        // so thread annotations survive downstream boolean subtractions.
        let mut thread_pmi_records: Vec<PmiRecord> = Vec::new();
        for id in &order {
            if let Some(snap) = self.cache.snapshots.get(id)
                && snap.state == NodeState::Valid
                && let Some(solid) = snap.solid.as_ref()
            {
                for rec in &solid.pmi {
                    if !pmi_contains(&thread_pmi_records, rec) {
                        thread_pmi_records.push(rec.clone());
                    }
                }
            }
        }
        for (_, rec) in &pmi_entries {
            if !pmi_contains(&report.pmi_records, rec) {
                report.pmi_records.push(rec.clone());
            }
        }
        for rec in &thread_pmi_records {
            if !pmi_contains(&report.pmi_records, rec) {
                report.pmi_records.push(rec.clone());
            }
        }

        let mut prepared_solids: Vec<(usize, NodeId, SolidShape)> = Vec::new();
        for (out_idx, id) in graph.outputs.iter().enumerate() {
            if let Some(solid) = self.cache.snapshots[id].solid.as_ref() {
                let mut out_solid = solid.clone();
                if graph.outputs.len() == 1 {
                    for rec in &report.pmi_records {
                        if !pmi_contains(&out_solid.pmi, rec) {
                            out_solid.pmi.push(rec.clone());
                        }
                    }
                } else {
                    for (_, rec) in &pmi_entries {
                        if !pmi_contains(&out_solid.pmi, rec) {
                            out_solid.pmi.push(rec.clone());
                        }
                    }
                }
                prepared_solids.push((out_idx, id.clone(), out_solid));
            } else if let Some(placed) = report.component_solids.get(id) {
                report.output_solids.insert(id.clone(), placed.clone());
            }
            match self.cache.outputs.get(id) {
                Some(CachedOutput::InstancedPattern(pattern)) => {
                    report
                        .output_instanced_patterns
                        .insert(id.clone(), pattern.clone());
                }
                Some(CachedOutput::DatumArray(array)) => {
                    report.output_datum_arrays.insert(id.clone(), array.clone());
                }
                #[cfg(feature = "implicit")]
                Some(CachedOutput::Implicit(output)) => {
                    report
                        .output_implicit_meshes
                        .insert(id.clone(), output.clone());
                }
                #[cfg(feature = "subd")]
                Some(CachedOutput::SubD { mesh, .. }) => {
                    report.output_subd_meshes.insert(id.clone(), mesh.clone());
                }
                _ => {}
            }
        }

        let mut checks: Vec<Option<CheckReport>> = (0..prepared_solids.len()).map(|_| None).collect();
        if prepared_solids.len() >= 2
            && let Some(sync_kernel) = kernel.as_sync_kernel()
        {
            let worker_count = prepared_solids.len().min(max_workers);
            let next_idx = AtomicUsize::new(0);
            let dispatch = tracing::dispatcher::get_default(|d| d.clone());
            let results = std::thread::scope(|scope| {
                let mut handles = Vec::with_capacity(worker_count);
                for _ in 0..worker_count {
                    handles.push(scope.spawn(|| {
                        tracing::dispatcher::with_default(&dispatch, || {
                            let mut local = Vec::new();
                            loop {
                                let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                                if idx >= prepared_solids.len() {
                                    break;
                                }
                                let (_, _, ref solid) = prepared_solids[idx];
                                local.push((idx, sync_kernel.check_solid(solid)));
                            }
                            local
                        })
                    }));
                }
                let mut all = Vec::with_capacity(prepared_solids.len());
                for handle in handles {
                    if let Ok(chunk) = handle.join() {
                        all.extend(chunk);
                    }
                }
                all
            });
            for (idx, chk) in results {
                checks[idx] = Some(chk);
            }
        } else {
            for (idx, (_, _, solid)) in prepared_solids.iter().enumerate() {
                checks[idx] = Some(kernel.check_solid(solid));
            }
        }

        for (idx, (_, id, out_solid)) in prepared_solids.into_iter().enumerate() {
            let check = checks[idx].take().expect("output check evaluated");
            let node = &graph.nodes[&id.0];
            let allow_open_shell = node.kind == NodeKind::ImportAsset
                && node
                    .inputs
                    .get("allow_open_shell")
                    .and_then(|value| match value {
                        IrValue::Bool(flag) => Some(*flag),
                        _ => None,
                    })
                    .unwrap_or(false);
            if !allow_open_shell
                && !crate::is_imported_preview(&out_solid)
                && let Err(reason) = validate_l1_report(&out_solid, &check)
                && let Some(node_report) = report.node_reports.get_mut(&id)
                && node_report.status == NodeState::Valid
            {
                node_report.status = NodeState::FailedWithRollback {
                    reason: reason.clone(),
                    failed_topo_refs: Vec::new(),
                };
                node_report.error = Some(reason.clone());
                node_report.detail = Some(NodeErrorDetail {
                    code: "E301_NON_WATERTIGHT".to_owned(),
                    operation: Some("l1_watertight_gate".to_owned()),
                    native_status: None,
                    message: reason,
                });
            }
            report.output_checks.insert(id.clone(), check);
            report.output_solids.insert(id, out_solid);
        }
        let total_nodes = report.node_reports.len();
        let failed_nodes = report
            .node_reports
            .values()
            .filter(|nr| matches!(nr.status, NodeState::FailedWithRollback { .. }))
            .count();
        let duration_ms = eval_t0.elapsed().as_secs_f64() * 1000.0;
        tracing::info!(
            component = "cad-evaluator",
            operation = "evaluate_graph",
            duration_ms,
            total_nodes,
            failed_nodes,
            "evaluate_graph finished: total_nodes={total_nodes} failed_nodes={failed_nodes}"
        );
        Ok(report)
    }

    fn populate_component_payloads(
        &self,
        graph: &CanonicalGraph,
        kernel: &dyn GeometryKernel,
        report: &mut GraphEvalReport,
        place_component_meshes: bool,
    ) {
        for (id, output) in &self.cache.outputs {
            let CachedOutput::AssemblyComponent {
                component,
                part_name,
                local_solid,
                extref_payload,
            } = output
            else {
                continue;
            };
            if graph
                .nodes
                .get(&id.0)
                .is_none_or(|n| n.state == NodeState::Suppressed)
            {
                continue;
            }
            let (origin, rotation) = report
                .assembly_solve_report
                .as_ref()
                .and_then(|solve| solve.solved_poses.get(&id.0))
                .map_or(
                    (component.pose.translation_mm, component.pose.rotation_deg),
                    |pose| (pose.translation_mm, pose.rotation_deg),
                );
            report.component_poses.insert(id.clone(), (origin, rotation));
            report
                .component_part_names
                .insert(id.clone(), part_name.clone());
            let world_mat = placement(origin, rotation);
            let source = match extref_payload {
                Some(ResolvedExtRefPayload::EagerSolid(solid)) => solid.as_ref(),
                Some(ResolvedExtRefPayload::DeferredProxy(summary)) => {
                    let mut placed_summary = (**summary).clone();
                    placed_summary.proxy_bbox_mm = transform_bbox(summary.proxy_bbox_mm, world_mat);
                    report.deferred_components.insert(id.clone(), placed_summary);
                    continue;
                }
                None => {
                    let Some(solid) = local_solid else { continue };
                    solid
                }
            };
            let mut local = source.clone();
            if !part_name.is_empty() {
                local.part_name = part_name.clone();
            }
            if !place_component_meshes {
                report.local_component_solids.insert(id.clone(), local);
                continue;
            }
            let placed = if origin == [0.0; 3] && rotation == [0.0; 3] {
                Ok(local.clone())
            } else {
                kernel.transform(&local, world_mat)
            };
            report.local_component_solids.insert(id.clone(), local);
            match placed {
                Ok(mut placed) => {
                    for face in &mut placed.faces {
                        face.component_id.get_or_insert_with(|| id.0.clone());
                    }
                    for edge in &mut placed.edges {
                        edge.component_id.get_or_insert_with(|| id.0.clone());
                    }
                    report.component_solids.insert(id.clone(), placed);
                }
                Err(err) => {
                    if let Some(nr) = report.node_reports.get_mut(id) {
                        let diagnostic = operation_diagnostic(err, Span::default());
                        let reason = diagnostic.message;
                        nr.status = NodeState::FailedWithRollback {
                            reason: reason.clone(),
                            failed_topo_refs: Vec::new(),
                        };
                        nr.error = Some(reason.clone());
                        nr.detail = Some(NodeErrorDetail {
                            code: diagnostic.code,
                            operation: Some("assembly_placement".to_owned()),
                            native_status: None,
                            message: reason,
                        });
                    }
                }
            }
        }
    }

    fn solve_assembly(&self, report: &mut GraphEvalReport) {
        let mut components = Vec::new();
        let mut comp_lookup: BTreeMap<String, (&AssemblyComponent, Option<&SolidShape>)> =
            BTreeMap::new();
        let mut solver_mates = Vec::new();
        let mut placement_mates = Vec::new();
        for output in self.cache.outputs.values() {
            match output {
                CachedOutput::AssemblyComponent {
                    component,
                    local_solid,
                    extref_payload,
                    ..
                } => {
                    components.push(component.clone());
                    let solid = local_solid.as_ref().or_else(|| match extref_payload {
                        Some(ResolvedExtRefPayload::EagerSolid(s)) => Some(s.as_ref()),
                        _ => None,
                    });
                    comp_lookup.insert(component.id.clone(), (component, solid));
                }
                CachedOutput::AssemblyMate(mate) => solver_mates.push(mate.clone()),
                CachedOutput::PlacementMate(mate) => placement_mates.push(mate.clone()),
                _ => {}
            }
        }

        // Conflicts depend on the entire mate set. Keep them out of cached node results.
        let mut fail_mate = |id: &str, code: Option<&str>, reason: String| {
            let node_report = report
                .node_reports
                .get_mut(&NodeId::from(id))
                .expect("every registered mate has a node report");
            node_report.status = NodeState::FailedWithRollback {
                reason: reason.clone(),
                failed_topo_refs: Vec::new(),
            };
            node_report.error = Some(reason.clone());
            if let Some(code) = code {
                node_report.detail = Some(NodeErrorDetail {
                    code: code.to_owned(),
                    operation: Some("assembly_mate".to_owned()),
                    native_status: None,
                    message: reason,
                });
            }
        };

        if !solver_mates.is_empty() {
            // The cache is ordered by node ID, so the fallback is stable across evaluations.
            if !components.iter().any(|component| component.grounded)
                && let Some(first) = components.first_mut()
            {
                first.grounded = true;
            }
            let system = AssemblySystem::new(components.clone(), solver_mates);
            match system.solve(&SolveConfig::default()) {
                Ok(solve_report) => {
                    if !solve_report.converged {
                        for id in &solve_report.conflicting_mates {
                            let residual = solve_report.mate_residuals[id];
                            fail_mate(
                                id,
                                None,
                                format!("assembly mate did not converge (residual {residual})"),
                            );
                        }
                    }
                    report.assembly_solve_report = Some(solve_report);
                }
                Err(error) => {
                    for mate in &system.mates {
                        fail_mate(&mate.id, None, error.to_string());
                    }
                }
            }
        }

        if !placement_mates.is_empty() {
            let mut mate_residuals = BTreeMap::new();
            let mut conflicting_mates = Vec::new();
            for mate in &placement_mates {
                match verify_placement_mate(mate, &comp_lookup) {
                    Ok(()) => {
                        mate_residuals.insert(mate.id.clone(), 0.0);
                    }
                    Err(message) => {
                        mate_residuals.insert(mate.id.clone(), 1.0);
                        conflicting_mates.push(mate.id.clone());
                        fail_mate(&mate.id, Some("E208_INVALID_ASSEMBLY_MATE"), message.to_owned());
                    }
                }
            }
            if report.assembly_solve_report.is_none() {
                let solved_poses = components
                    .iter()
                    .map(|c| (c.id.clone(), c.pose.clone()))
                    .collect();
                let final_residual = mate_residuals.values().copied().fold(0.0_f64, f64::max);
                report.assembly_solve_report = Some(SolveReport {
                    converged: conflicting_mates.is_empty(),
                    iterations: 0,
                    final_residual,
                    solved_poses,
                    mate_residuals,
                    conflicting_mates,
                    free_dof: 0,
                });
            }
        }
    }
}

fn verify_placement_mate(
    mate: &PlacementMateCheck,
    comp_lookup: &BTreeMap<String, (&AssemblyComponent, Option<&SolidShape>)>,
) -> Result<(), &'static str> {
    let (Some((ca, sa_opt)), Some((cb, sb_opt))) =
        (comp_lookup.get(&mate.comp_a), comp_lookup.get(&mate.comp_b))
    else {
        return Err("mate requires two component instances");
    };
    let oa = ca.pose.translation_mm;
    let ra = ca.pose.rotation_deg;
    let ob = cb.pose.translation_mm;
    let rb = cb.pose.rotation_deg;
    let ma = placement(oa, ra);
    let mb = placement(ob, rb);
    const DIST_TOL: f64 = 1e-4;
    const ANG_TOL: f64 = 1e-8;
    let dot = |u: [f64; 3], v: [f64; 3]| u[0] * v[0] + u[1] * v[1] + u[2] * v[2];
    let sub = |u: [f64; 3], v: [f64; 3]| [u[0] - v[0], u[1] - v[1], u[2] - v[2]];

    if mate.mate_kind == "coaxial" {
        let direction = mate.axis.unwrap_or([0.0, 0.0, 1.0]);
        let norm = dot(direction, direction).sqrt();
        if !norm.is_finite() || norm < 1e-9 {
            return Err("coaxial mate axis must be nonzero");
        }
        let unit = direction.map(|x| x / norm);
        let da = ma.transform_dir(unit);
        let db = mb.transform_dir(unit);
        let d = sub(ob, oa);
        let axial = dot(d, da);
        let radial = sub(d, da.map(|x| x * axial));
        if dot(da, db).abs() >= 1.0 - ANG_TOL && dot(radial, radial) <= DIST_TOL.powi(2) {
            return Ok(());
        }
        return Err("component placement axes are not coaxial");
    }

    if mate.mate_kind == "coincident" {
        let (Some(sa), Some(sb)) = (sa_opt, sb_opt) else {
            return Err("mate requires two component instances with geometry");
        };
        let offset = mate.offset_mm;
        for fa in sa
            .faces
            .iter()
            .filter(|f| f.surface_type == SurfaceType::Plane)
        {
            let na = ma.transform_dir(fa.normal_hint);
            let ca_pt = ma.transform_point(fa.center_hint);
            for fb in sb
                .faces
                .iter()
                .filter(|f| f.surface_type == SurfaceType::Plane)
            {
                let nb = mb.transform_dir(fb.normal_hint);
                if dot(na, nb) <= -1.0 + ANG_TOL
                    && (dot(na, sub(mb.transform_point(fb.center_hint), ca_pt)) - offset).abs()
                        <= DIST_TOL
                {
                    return Ok(());
                }
            }
        }
        return Err("no opposing planar face pair satisfies the coincident mate offset");
    }

    Ok(())
}

fn mate_topology_geometry(
    topology: &TopoSnapshot,
    solid: &SolidShape,
    reference: &str,
) -> FeatureResult<([f64; 3], [f64; 3])> {
    let reference = reference.trim();
    if reference.is_empty() {
        return Err("mate topology reference is empty".into());
    }
    let index = if reference.starts_with('{') {
        let topo_ref = serde_json::from_str::<TopoRef>(reference)
            .map_err(|error| format!("invalid mate topology reference `{reference}`: {error}"))?;
        let entity = match resolve_topo_ref(&topo_ref, topology, &MatchTolerances::default()) {
            Ok(ResolveResult::Unique(entity)) => entity,
            Ok(ResolveResult::Multiple(_)) => {
                return Err(format!(
                    "mate topology reference `{reference}` is ambiguous"
                ));
            }
            Err(error) => return Err(format!("mate topology reference `{reference}`: {error}")),
        };
        topology
            .candidates
            .iter()
            .position(|candidate| candidate.entity_id == entity)
            .ok_or_else(|| format!("no match for mate topology reference `{reference}`"))?
    } else {
        let mut matches = solid
            .faces
            .iter()
            .map(|face| (&face.face_id, &face.provenance_tags))
            .chain(
                solid
                    .edges
                    .iter()
                    .map(|edge| (&edge.edge_id, &edge.provenance_tags)),
            )
            .enumerate()
            .filter(|(index, (id, tags))| {
                id.as_str() == reference
                    || tags.iter().any(|tag| tag == reference)
                    || topology.candidates.get(*index).is_some_and(|candidate| {
                        candidate.entity_id.0 == reference
                            || candidate.local_output_slot == reference
                    })
            });
        let first = matches.next().map(|(index, _)| index);
        if matches.next().is_some() {
            return Err(format!(
                "mate topology reference `{reference}` is ambiguous"
            ));
        }
        let Some(index) = first else {
            return Ok(mate_alias_geometry(solid, reference).unwrap_or(([0.0; 3], Z_AXIS)));
        };
        index
    };

    let geometry = if let Some(face) = solid.faces.get(index) {
        match face.surface_type {
            SurfaceType::Plane | SurfaceType::Torus => Some((face.center_hint, face.normal_hint)),
            SurfaceType::Cylinder | SurfaceType::Cone => match &solid.payload {
                KernelPayload::Occt(_) => Some((face.center_hint, face.normal_hint)),
                _ => mate_circle_geometry(&face.outer_loop).map(|(origin, mut axis)| {
                    // The analytic face normal can be radial. Orient the rim axis
                    // toward the other rim when the face has two boundaries.
                    if let Some(other) = face.top_loop.as_ref().and_then(|rim| rim.first())
                        && mate_dot(mate_sub(*other, origin), axis) < 0.0
                    {
                        axis = axis.map(|value| -value);
                    }
                    (origin, axis)
                }),
            },
            _ => None,
        }
    } else {
        solid.edges.get(index - solid.faces.len()).and_then(|edge| {
            let points = edge.polyline.as_chunks::<3>().0;
            match edge.curve_type {
                CurveType::Line => points.first().zip(points.last()).map(|(&start, &end)| {
                    let midpoint = std::array::from_fn(|i| 0.5 * start[i] + 0.5 * end[i]);
                    (midpoint, mate_sub(end, start))
                }),
                CurveType::Circle | CurveType::Arc => mate_circle_geometry(points),
                _ => None,
            }
        })
    };
    let (origin, axis) = geometry.ok_or_else(|| {
        format!("mate topology reference `{reference}` has no supported point and axis")
    })?;
    let axis_length = mate_dot(axis, axis).sqrt();
    if !origin.into_iter().all(f64::is_finite) || !axis_length.is_finite() || axis_length < 1e-12 {
        return Err(format!(
            "mate topology reference `{reference}` has invalid anchor geometry"
        ));
    }
    Ok((origin, axis))
}

fn mate_alias_geometry(solid: &SolidShape, reference: &str) -> Option<([f64; 3], [f64; 3])> {
    let reference = reference.to_ascii_lowercase();
    let name = reference.strip_prefix("face:").unwrap_or(&reference);
    let (coordinate, sign) = match name {
        "right" | "+x" => (0, 1.0),
        "left" | "-x" => (0, -1.0),
        "back" | "+y" => (1, 1.0),
        "front" | "-y" => (1, -1.0),
        "top" | "+z" => (2, 1.0),
        "bottom" | "-z" => (2, -1.0),
        _ => return None,
    };
    let mut axis = [0.0; 3];
    axis[coordinate] = sign;
    if let Some(face) = solid
        .faces
        .iter()
        .filter(|face| {
            face.surface_type == SurfaceType::Plane
                && face.center_hint.into_iter().all(f64::is_finite)
                && mate_dot(face.normal_hint, axis) >= 1.0 - 1e-8
        })
        .max_by(|a, b| {
            (sign * a.center_hint[coordinate]).total_cmp(&(sign * b.center_hint[coordinate]))
        })
    {
        return Some((face.center_hint, face.normal_hint));
    }
    let bbox = solid.csg.bbox();
    if !valid_bbox(bbox) {
        return None;
    }
    let mut origin = std::array::from_fn(|i| 0.5 * bbox.min[i] + 0.5 * bbox.max[i]);
    origin[coordinate] = if sign > 0.0 {
        bbox.max[coordinate]
    } else {
        bbox.min[coordinate]
    };
    Some((origin, axis))
}

fn mate_circle_geometry(points: &[[f64; 3]]) -> Option<([f64; 3], [f64; 3])> {
    if points.len() < 3 {
        return None;
    }
    let cross = |a: [f64; 3], b: [f64; 3]| {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    };
    let first = points[0];
    let u = mate_sub(points[points.len() / 3], first);
    let v = mate_sub(points[2 * points.len() / 3], first);
    let normal = cross(u, v);
    let normal_squared = mate_dot(normal, normal);
    let u_squared = mate_dot(u, u);
    let v_squared = mate_dot(v, v);
    if !normal_squared.is_finite() || normal_squared <= f64::EPSILON * u_squared * v_squared {
        return None;
    }
    // The circumcenter stays on the circle axis even when the samples cover only an arc.
    let v_cross_normal = cross(v, normal);
    let normal_cross_u = cross(normal, u);
    let origin = std::array::from_fn(|i| {
        first[i]
            + (u_squared * v_cross_normal[i] + v_squared * normal_cross_u[i])
                / (2.0 * normal_squared)
    });
    Some((origin, normal.map(|value| value / normal_squared.sqrt())))
}

fn mate_dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn mate_sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

struct PmiOccurrence {
    id: String,
    transform: cad_kernel_occt::Mat4,
}

fn pmi_occurrences(
    graph: &CanonicalGraph,
    report: &GraphEvalReport,
    place_component_meshes: bool,
) -> BTreeMap<NodeId, Vec<PmiOccurrence>> {
    let mut by_target = BTreeMap::<NodeId, Vec<PmiOccurrence>>::new();
    for (index, output) in graph.outputs.iter().enumerate() {
        let (Some(solid), Some(&(origin, rotation))) = (
            report.local_component_solids.get(output),
            report.component_poses.get(output),
        ) else {
            continue;
        };
        if place_component_meshes && !report.component_solids.contains_key(output) {
            continue;
        }
        let part_name = report
            .component_part_names
            .get(output)
            .map(String::as_str)
            .filter(|name| !name.is_empty())
            .or_else(|| (!solid.part_name.is_empty()).then_some(solid.part_name.as_str()))
            .unwrap_or(&output.0);
        // Match the occurrence identifier assigned to the scene component.
        let id = format!("comp_{index}_{part_name}");
        let transform = placement(origin, rotation);
        let mut pending = BTreeSet::from([output.clone()]);
        let mut visited = BTreeSet::new();
        while let Some(target) = pending.pop_first() {
            if visited.insert(target.clone()) {
                collect_consumed_node_ids(&graph.nodes[&target.0], &mut pending);
                by_target.entry(target).or_default().push(PmiOccurrence {
                    id: id.clone(),
                    transform,
                });
            }
        }
    }
    by_target
}

fn occurrences_of_pmi_target<'a>(
    graph: &'a CanonicalGraph,
    occurrences: &'a BTreeMap<NodeId, Vec<PmiOccurrence>>,
    mut target: &'a NodeId,
) -> &'a [PmiOccurrence] {
    loop {
        if let Some(owners) = occurrences.get(target) {
            return owners;
        }
        // `faces() |> tag::faces(...)` lowers to a tag-only side branch.
        // It selects unchanged geometry, even if the part returns the untagged solid.
        let Some(node) = graph
            .nodes
            .get(&target.0)
            .filter(|node| node.kind == NodeKind::TagFaces)
        else {
            return &[];
        };
        let Some(IrValue::NodeRef { node_id, .. }) = crate::graph_eval_topo::primary_node_value(node) else {
            return &[];
        };
        target = node_id;
    }
}

/// Convert an assembly occurrence's world coordinates back to its part coordinates.
pub fn component_world_to_local(
    component: &cad_kernel_occt::ComponentMeta,
) -> cad_kernel_occt::Mat4 {
    placement(component.origin_mm, component.rotation_deg).inverse_rigid()
}

/// Transform annotation placement between coordinate systems.
/// The topology reference stays in the source part's topology snapshot.
pub fn transform_pmi_anchor(anchor: &mut PmiAnchor3D, transform: cad_kernel_occt::Mat4) {
    let transform = cad_math::Mat4::from(transform);
    anchor.point_mm = transform.transform_point(anchor.point_mm);
    anchor.secondary_point_mm = anchor
        .secondary_point_mm
        .map(|point| transform.transform_point(point));
    anchor.normal = transform.transform_vector(anchor.normal);
    anchor.display_plane_x = transform.transform_vector(anchor.display_plane_x);
    anchor.display_plane_y = transform.transform_vector(anchor.display_plane_y);
    anchor.text_offset_mm = transform.transform_vector(anchor.text_offset_mm);
}

fn legacy_roughness(text: &str) -> PmiPayload {
    let text = text.trim();
    let parsed = ["Ra", "Rz", "Rt", "Rq"].into_iter().find_map(|parameter| {
        let value = text.strip_prefix(parameter)?.trim().parse::<f64>().ok()?;
        (value.is_finite() && value >= 0.0).then_some((parameter, value))
    });
    PmiPayload::Roughness(RoughnessSpec {
        process: cad_ir::RoughnessProcess::Machined,
        parameter: parsed.map_or("Ra", |(parameter, _)| parameter).to_owned(),
        value_um: parsed.map(|(_, value)| value),
        extra_note: parsed.is_none().then(|| text.to_owned()),
    })
}

fn pmi_query(map: &BTreeMap<String, IrValue>) -> Option<(&NodeId, &String)> {
    let query = match map.get("dsl_topo_query")? {
        IrValue::Bool(true) => map,
        IrValue::Map(query) => query,
        _ => return None,
    };
    match (query.get("root")?, query.get("expr")?) {
        (IrValue::NodeRef { node_id, .. }, IrValue::TopoRefExpr(expr) | IrValue::String(expr)) => {
            Some((node_id, expr))
        }
        _ => None,
    }
}

fn pmi_number(key: &str, value: &IrValue, ty: IrType, quantity_scale: f64) -> FeatureResult<f64> {
    let number = match value {
        IrValue::Quantity(quantity) if quantity.ir_type() == ty => {
            quantity.canonical_value() * quantity_scale
        }
        IrValue::Scalar(value) => *value,
        IrValue::Int(value) => *value as f64,
        _ => return Err(format!("`{key}`: expected a {ty:?} value")),
    };
    if !number.is_finite() || number < 0.0 {
        return Err(format!("`{key}` must be finite and nonnegative"));
    }
    Ok(number)
}

fn pmi_enum<T: serde::de::DeserializeOwned>(key: &str, value: &str) -> FeatureResult<T> {
    serde_json::from_value(serde_json::Value::String(value.to_owned()))
        .map_err(|error| format!("`{key}`: {error}"))
}

fn pmi_contains(records: &[PmiRecord], candidate: &PmiRecord) -> bool {
    records.iter().any(|existing| {
        existing.kind == candidate.kind
            && existing.label == candidate.label
            && existing.tolerance_mm.map(f64::to_bits) == candidate.tolerance_mm.map(f64::to_bits)
            && existing.datum == candidate.datum
            && existing.target_tags == candidate.target_tags
    })
}

const PMI_DOCUMENT_BLOB_HANDLE: &str = "pmi:document";

fn merge_pmi_annotations_by_id(
    base: &mut Vec<PmiAnnotation3D>,
    incoming: impl IntoIterator<Item = PmiAnnotation3D>,
) {
    let mut index: HashMap<String, usize> = base
        .iter()
        .enumerate()
        .map(|(i, annotation)| (annotation.id.clone(), i))
        .collect();
    for annotation in incoming {
        if let Some(&position) = index.get(&annotation.id) {
            base[position] = annotation;
        } else {
            index.insert(annotation.id.clone(), base.len());
            base.push(annotation);
        }
    }
}

fn merge_pmi_document_blob(
    graph: &CanonicalGraph,
    blobs: &BTreeMap<String, Vec<u8>>,
    report: &mut GraphEvalReport,
) {
    let Some(entry) = graph.blobs.get(PMI_DOCUMENT_BLOB_HANDLE).or_else(|| {
        graph
            .blobs
            .values()
            .find(|entry| entry.handle.0 == PMI_DOCUMENT_BLOB_HANDLE)
    }) else {
        return;
    };
    let Some(bytes) = blobs
        .get(&entry.relative_path)
        .or_else(|| blobs.get(&entry.handle.0))
        .or_else(|| blobs.get(&entry.sha256))
    else {
        return;
    };
    match serde_json::from_slice::<PmiDocument>(bytes) {
        Ok(document) => merge_pmi_annotations_by_id(&mut report.pmi_3d, document.annotations),
        Err(err) => {
            let message = format!("failed to parse `{PMI_DOCUMENT_BLOB_HANDLE}` blob: {err}");
            tracing::warn!(
                component = "cad-evaluator",
                operation = "evaluate_graph",
                blob = PMI_DOCUMENT_BLOB_HANDLE,
                "{}",
                cad_observe::sanitize_message(&message)
            );
            report
                .warnings
                .entry(NodeId::from(PMI_DOCUMENT_BLOB_HANDLE))
                .or_default()
                .push(NodeErrorDetail {
                    code: "W_PMI_DOCUMENT_INVALID".to_owned(),
                    operation: Some("pmi_document".to_owned()),
                    native_status: None,
                    message,
                });
        }
    }
}

fn is_brep_merkle_cacheable_kind(kind: &NodeKind) -> bool {
    !matches!(
        kind,
        NodeKind::ParameterRef { .. }
            | NodeKind::Sketch2D
            | NodeKind::DatumPoint
            | NodeKind::DatumFrame
            | NodeKind::DatumPlane
            | NodeKind::Curve3D
            | NodeKind::SubDFromBlob
            | NodeKind::SubDToNurbs
            | NodeKind::FieldSdf
            | NodeKind::FieldTpms { .. }
            | NodeKind::FieldRamp
            | NodeKind::FieldFromFeaBlob
            | NodeKind::ImplicitLatticeInfill
            | NodeKind::AssemblyComponent
            | NodeKind::AssemblyMate
            | NodeKind::AssertGate
            | NodeKind::StdLibCall
            | NodeKind::SheetMetalBaseFlange
            | NodeKind::SheetMetalEdgeFlange
            | NodeKind::SheetMetalCurl
    )
}

fn has_upstream_sheet_metal(
    graph: &CanonicalGraph,
    node: &IrNode,
    cache: &GraphEvalCache,
) -> bool {
    let mut found = false;
    for input in node.inputs.values() {
        visit_values_with_ext_refs(graph, input, &mut |value| {
            if let IrValue::NodeRef { node_id, .. } = value
                && cache.get(node_id).is_some_and(|snap| snap.sheet_metal.is_some())
            {
                found = true;
            }
        });
    }
    found
}

fn all_upstream_nominal_clean(
    graph: &CanonicalGraph,
    node: &IrNode,
    nominal_clean: &BTreeSet<NodeId>,
) -> bool {
    let mut clean = true;
    for input in node.inputs.values() {
        visit_values_with_ext_refs(graph, input, &mut |value| {
            if let IrValue::NodeRef { node_id, .. } = value
                && !nominal_clean.contains(node_id)
            {
                clean = false;
            }
        });
    }
    clean
}

fn compute_merkle_hashes_for_eval(
    graph: &CanonicalGraph,
    order: &[NodeId],
) -> Result<BTreeMap<NodeId, String>, IrError> {
    if let Ok(hashes) = compute_node_merkle_hashes(graph) {
        return Ok(hashes);
    }
    let mut hashes = BTreeMap::new();
    for node_id in order {
        let node = &graph.nodes[&node_id.0];
        let parameter = match &node.kind {
            NodeKind::ParameterRef { param_id } => graph.parameters.get(&param_id.0),
            _ => None,
        };
        let mut upstream = BTreeMap::new();
        for value in node.inputs.values() {
            visit_values(value, &mut |inner| {
                if let IrValue::NodeRef { node_id: up_id, .. } = inner
                    && let Some(up_hash) = hashes.get(up_id)
                {
                    upstream.insert(&up_id.0, up_hash);
                }
            });
        }
        let bytes = serde_json::to_vec(&(
            "cad-ir:node-merkle:eval-fallback:v1",
            &graph.units,
            &node.kind,
            node.output_type,
            &node.kernel_op_version,
            parameter,
            &node.inputs,
            upstream,
        ))?;
        hashes.insert(node_id.clone(), format!("{:x}", Sha256::digest(&bytes)));
    }
    Ok(hashes)
}

// Validate the existing IR contracts first, then restore the evaluator's
// additional connections as dynamic call ports for the final dependency order.
fn execution_order(graph: &CanonicalGraph) -> Result<Vec<NodeId>, IrError> {
    let connections: Vec<_> = graph
        .nodes
        .iter()
        .flat_map(|(key, node)| {
            node.inputs.iter().filter_map(move |(port, value)| {
                let IrValue::NodeRef { node_id, .. } = value else {
                    return None;
                };
                let expected = extra_input_types(&node.kind, port)?;
                Some((key, port.as_str(), value, node_id, expected))
            })
        })
        .collect();
    if connections.is_empty() {
        return cad_ir::validate_graph(graph);
    }

    let mut validation_graph = graph.clone();
    for &(key, port, value, _, _) in &connections {
        let node = validation_graph.nodes.get_mut(key).unwrap();
        node.inputs.remove(port);
        if port == "domain" && !SOLID_PORTS.iter().any(|p| node.inputs.contains_key(*p)) {
            node.inputs.insert("solid".into(), value.clone());
        }
    }
    cad_ir::validate_graph(&validation_graph)?;

    for (key, port, value, upstream, expected) in connections {
        let actual = graph
            .nodes
            .get(&upstream.0)
            .ok_or_else(|| IrError::DanglingNode(upstream.clone()))?
            .output_type;
        if !expected.contains(&actual) {
            return Err(IrError::TypeMismatch {
                location: format!("node `{key}` input `{port}`"),
                expected: expected.to_vec(),
                actual: Some(actual),
            });
        }

        let node = validation_graph.nodes.get_mut(key).unwrap();
        node.kind = NodeKind::StdLibCall;
        node.inputs.insert(port.into(), value.clone());
    }
    cad_ir::validate_graph(&validation_graph)
}

fn partition_wavefronts(graph: &CanonicalGraph, order: &[NodeId]) -> Vec<Vec<NodeId>> {
    if order.is_empty() {
        return Vec::new();
    }
    let mut node_level: HashMap<&str, usize> = HashMap::with_capacity(order.len());
    let mut levels: Vec<Vec<NodeId>> = Vec::new();
    for id in order {
        let mut depth = 0usize;
        if let Some(node) = graph.nodes.get(&id.0) {
            for input in node.inputs.values() {
                visit_values_with_ext_refs(graph, input, &mut |value| {
                    if let IrValue::NodeRef { node_id, .. } = value
                        && let Some(&pred_depth) = node_level.get(node_id.0.as_str())
                    {
                        depth = depth.max(pred_depth + 1);
                    }
                });
            }
            if node.kind == NodeKind::AssertGate
                && let Some(IrValue::String(raw_spec)) = node.inputs.get(cad_ir::FEATURE_SPEC_PORT)
                && let Ok(cad_ir::FeatureSpec::DesignAssertion {
                    target: Some(ref_node),
                    ..
                }) = serde_json::from_str::<cad_ir::FeatureSpec>(raw_spec)
                && let Some(&pred_depth) = node_level.get(ref_node.0.as_str())
            {
                depth = depth.max(pred_depth + 1);
            }
        }
        node_level.insert(id.0.as_str(), depth);
        if depth >= levels.len() {
            levels.resize_with(depth + 1, Vec::new);
        }
        levels[depth].push(id.clone());
    }
    levels.retain(|level| !level.is_empty());
    levels
}

fn extra_input_types(kind: &NodeKind, port: &str) -> Option<&'static [IrType]> {
    use IrType::{
        Angle, Bool, Component, Int, Length, Scalar, ScalarField, Solid, String, Vec3Dir,
        Vec3Length,
    };
    use NodeKind::{
        AssemblyComponent, AssemblyMate, AssertGate, FieldFromFeaBlob, FieldRamp, FieldTpms,
        ImplicitLatticeInfill, SubDFromBlob, SubDToNurbs,
    };

    Some(match (kind, port) {
        (AssertGate, "solid") | (ImplicitLatticeInfill, "domain") => &[Solid],
        (AssertGate, "material") => &[String],
        (AssertGate, "min_safety_factor") => &[Scalar, Int],
        (
            FieldRamp,
            "start_mm" | "start" | "end_mm" | "end" | "min_val" | "min_value" | "min" | "max_val"
            | "max_value" | "max",
        )
        | (ImplicitLatticeInfill, "skin_thickness_mm") => &[Length, Scalar, Int],
        (FieldTpms { .. }, "period_mm") => &[Length, Scalar, Int, Vec3Length, Vec3Dir],
        (FieldTpms { .. }, "thickness_mm" | "thickness") => &[Length, Scalar, Int, ScalarField],
        (FieldTpms { .. }, "thickness_field") => &[ScalarField],
        (ImplicitLatticeInfill, "resolution") | (SubDFromBlob, "levels") => &[Int, Scalar],
        (FieldFromFeaBlob, "min_stress_mpa" | "max_stress_mpa") => &[Scalar, Int],
        (FieldFromFeaBlob, "min_thickness_mm" | "max_thickness_mm") => &[Length, Scalar, Int],
        (SubDToNurbs, "thickness_mm" | "thickness") => &[Length, Scalar, Int],
        (AssemblyComponent, "origin" | "rotation") => &[Vec3Length, Vec3Dir],
        (AssemblyComponent, "grounded") => &[Bool],
        (AssemblyMate, "a" | "b") => &[Component],
        (AssemblyMate, "origin_a" | "origin_b") => &[Vec3Length, Vec3Dir],
        (AssemblyMate, "axis_a" | "axis_b") => &[Vec3Dir, Vec3Length],
        (AssemblyMate, "offset" | "target") => &[Angle, Length, Scalar, Int],
        (AssemblyMate, "anti_aligned") => &[Bool],
        (AssemblyMate, "weight") => &[Scalar, Int],
        (AssemblyMate, "mate_kind") => &[String],
        _ => return None,
    })
}

#[cfg(feature = "implicit")]
const TPMS_THICKNESS_PORTS: &[&str] = &["thickness_mm", "thickness_field", "thickness"];
const Z_AXIS: [f64; 3] = [0.0, 0.0, 1.0];
// Bound the size of the intermediate geometry built during extraction and subdivision.
#[cfg(feature = "implicit")]
const MAX_LATTICE_CELLS: usize = 128 * 128 * 128;
#[cfg(feature = "subd")]
const MAX_SUBD_REFINED_FACES: usize = 1_000_000;

#[cfg(not(all(feature = "implicit", feature = "subd")))]
fn feature_disabled_error(node_kind: &str, feature: &str) -> FeatureError {
    let message = format!(
        "node kind `{node_kind}` requires optional `cad-evaluator` feature `{feature}` (or `experimental`) to be enabled"
    );
    FeatureError {
        reason: message.clone(),
        detail: Some(NodeErrorDetail {
            code: "E_FEATURE_DISABLED".into(),
            operation: Some(node_kind.to_owned()),
            native_status: None,
            message,
        }),
        sketch: None,
        recovery_hint: None,
    }
}

type FeatureResult<T> = Result<T, String>;

struct FeatureError {
    reason: String,
    detail: Option<NodeErrorDetail>,
    /// Present when a sketch was solved (or failed to solve) before the node failed.
    sketch: Option<Box<graph_sketch_form::SolvedSketch>>,
    recovery_hint: Option<RecoveryHint>,
}

impl From<String> for FeatureError {
    fn from(reason: String) -> Self {
        Self {
            reason,
            detail: None,
            sketch: None,
            recovery_hint: None,
        }
    }
}

impl From<&str> for FeatureError {
    fn from(reason: &str) -> Self {
        reason.to_owned().into()
    }
}

impl From<KernelOperationError> for FeatureError {
    fn from(error: KernelOperationError) -> Self {
        let reason = error.to_string();
        let detail = match error {
            KernelOperationError::Native(native) => Some(NodeErrorDetail {
                code: "R012_KERNEL_NATIVE".into(),
                operation: Some(native.operation),
                native_status: Some(native.status_code),
                message: native.message,
            }),
            KernelOperationError::Kernel(KernelError::UnsupportedMixedBoolean) => {
                Some(NodeErrorDetail {
                    code: "E507_UNSUPPORTED_MIXED_BOOLEAN".into(),
                    operation: Some("boolean".into()),
                    native_status: None,
                    message: reason.clone(),
                })
            }
            KernelOperationError::Kernel(_) | KernelOperationError::Unsupported(_) => None,
        };
        Self {
            reason,
            detail,
            sketch: None,
            recovery_hint: None,
        }
    }
}

struct ResolvedBlob<'a> {
    entry: &'a BlobManifestEntry,
    payload: Option<(&'a [u8], String)>,
}

pub(super) struct NodeInputs<'a> {
    pub(super) graph: &'a CanonicalGraph,
    pub(super) node: &'a IrNode,
    pub(super) cache: &'a GraphEvalCache,
    blobs: &'a BTreeMap<String, Vec<u8>>,
    blob: Option<ResolvedBlob<'a>>,
    resolver: &'a dyn AssetResolver,
    next_import_instance: &'a AtomicUsize,
    brep_only_intermediates: bool,
    import_instance_override: Option<usize>,
}

impl<'a> NodeInputs<'a> {
    fn resolve_blob(&self) -> Option<ResolvedBlob<'a>> {
        if !matches!(
            self.node.kind,
            NodeKind::SubDFromBlob | NodeKind::FieldFromFeaBlob | NodeKind::ImportAsset
        ) {
            return None;
        }
        let IrValue::BlobRef(handle) = self.input(&["blob"])? else {
            return None;
        };
        let entry = self.graph.blobs.get(&handle.0)?;
        let payload = self
            .blobs
            .get(&entry.relative_path)
            .or_else(|| self.blobs.get(&handle.0))
            .map(|bytes| (bytes.as_slice(), format!("{:x}", Sha256::digest(bytes))));
        Some(ResolvedBlob { entry, payload })
    }

    fn skip_import_tessellation(&self) -> bool {
        self.brep_only_intermediates
            && !self.graph.outputs.contains(&self.node.id)
            && !self.graph.nodes.values().any(|node| {
                node.kind == NodeKind::AssemblyComponent
                    && matches!(node.inputs.get("geometry"), Some(IrValue::NodeRef { node_id, .. }) if node_id == &self.node.id)
            })
    }

    fn input_hash(&self, ext_ref_ctx: &ExternalRefContext) -> Result<String, IrError> {
        let mut upstream = BTreeMap::new();
        let mut ext_refs_used = BTreeMap::new();
        for input in self.node.inputs.values() {
            visit_values_with_ext_refs(self.graph, input, &mut |value| match value {
                IrValue::NodeRef { node_id, .. } => {
                    if let Some(snap) = self.cache.snapshots.get(node_id) {
                        upstream.insert(node_id, &snap.input_hash);
                    }
                }
                IrValue::ExternalRef(ref_id) => {
                    if let Some(def) = self.graph.external_refs.get(&ref_id.0) {
                        ext_refs_used.insert(&ref_id.0, def);
                    }
                }
                _ => {}
            });
        }
        let parameter = match &self.node.kind {
            NodeKind::ParameterRef { param_id } => Some(&self.graph.parameters[&param_id.0].value),
            _ => None,
        };
        let (bound_parameters, sketch_blobs) = self.feature_binding_hash();
        let ext_env_stamp = (!ext_refs_used.is_empty()).then(|| {
            (
                &ext_ref_ctx.parent_container,
                &ext_ref_ctx.workspace_root,
                ext_ref_ctx.registered_projects.keys().collect::<Vec<_>>(),
                ext_ref_ctx
                    .preloaded
                    .bundled_refs
                    .iter()
                    .map(|(k, v)| (k, &v.container_sha256, v.project.is_some()))
                    .collect::<Vec<_>>(),
            )
        });
        let serialized = serde_json::to_vec(&(
            &self.graph.graph_id,
            &self.node.kind,
            &self.node.inputs,
            self.node.output_type,
            &self.node.name,
            &self.node.kernel_op_version,
            self.node.state == NodeState::Suppressed,
            parameter,
            upstream,
            ext_refs_used,
            ext_env_stamp,
            bound_parameters,
            sketch_blobs,
        ))?;
        let mut hash = Sha256::new();
        hash.update(serialized);
        if self.node.kind == NodeKind::ImportAsset && self.skip_import_tessellation() {
            hash.update(b"brep-only import");
        }
        if let Some(dependencies) = crate::physics_assert::cache_dependencies(self) {
            hash.update(serde_json::to_vec(&dependencies)?);
        }
        if let Some(blob) = &self.blob {
            let digest = blob.payload.as_ref().map(|(_, digest)| digest);
            hash.update(serde_json::to_vec(&(blob.entry, digest))?);
        }
        Ok(format!("{:x}", hash.finalize()))
    }

    fn evaluate(
        &self,
        kernel: &dyn GeometryKernel,
        input_hash: String,
        ext_ref_ctx: &ExternalRefContext,
        merkle_cache: &MerkleEvalCache,
    ) -> (NodeSnapshot, Option<CachedOutput>) {
        let mut snapshot = NodeSnapshot {
            input_hash,
            state: NodeState::Valid,
            solid: None,
            topo_snapshot: None,
            sheet_metal: None,
            diagnostic: None,
            detail: None,
            warnings: Vec::new(),
            recovery_hint: None,
        };

        let pass_through = |state, diagnostic, snapshot: &mut NodeSnapshot| {
            snapshot.state = state;
            snapshot.diagnostic = diagnostic;
            if let Some(upstream) = self.primary().filter(|upstream| upstream.solid.is_some()) {
                snapshot.solid.clone_from(&upstream.solid);
                snapshot.topo_snapshot.clone_from(&upstream.topo_snapshot);
                snapshot.sheet_metal.clone_from(&upstream.sheet_metal);
            }
        };
        let pass_through_track = |snapshot: &NodeSnapshot| -> Option<CachedOutput> {
            if snapshot.solid.is_some() {
                return None;
            }
            let Some(IrValue::NodeRef { node_id, .. }) =
                super::graph_eval_topo::primary_node_value(self.node)
            else {
                return None;
            };
            self.cache.outputs.get(node_id).and_then(|out| match out {
                CachedOutput::InstancedPattern(pat) => {
                    Some(CachedOutput::InstancedPattern(pat.clone()))
                }
                CachedOutput::DatumArray(arr) => Some(CachedOutput::DatumArray(arr.clone())),
                CachedOutput::Point3(pt) => Some(CachedOutput::Point3(*pt)),
                CachedOutput::Frame(fr) => Some(CachedOutput::Frame(*fr)),
                CachedOutput::Plane(pl) => Some(CachedOutput::Plane(*pl)),
                CachedOutput::Curve3D(c) => Some(CachedOutput::Curve3D(c.clone())),
                #[cfg(feature = "implicit")]
                CachedOutput::Implicit(imp) => Some(CachedOutput::Implicit(imp.clone())),
                #[cfg(feature = "subd")]
                CachedOutput::SubD { mesh, cage } => Some(CachedOutput::SubD {
                    mesh: mesh.clone(),
                    cage: cage.clone(),
                }),
                _ => None,
            })
        };

        if self.node.state == NodeState::Suppressed {
            pass_through(NodeState::Suppressed, None, &mut snapshot);
            let forwarded = pass_through_track(&snapshot);
            return (snapshot, forwarded);
        }

        let eval_result = self.execute(kernel, ext_ref_ctx, merkle_cache);

        match eval_result {
            Ok(Evaluated::PassThrough) => {
                pass_through(NodeState::Valid, None, &mut snapshot);
                let forwarded = pass_through_track(&snapshot);
                return (snapshot, forwarded);
            }
            Ok(Evaluated::PassThroughWithWarnings(warnings)) => {
                pass_through(NodeState::Valid, None, &mut snapshot);
                snapshot.warnings = warnings;
                let forwarded = pass_through_track(&snapshot);
                return (snapshot, forwarded);
            }
            Ok(Evaluated::Solid(solid, topo_snapshot)) => {
                self.finalize_solid_snapshot(
                    kernel,
                    solid,
                    topo_snapshot,
                    None,
                    Vec::new(),
                    &mut snapshot,
                );
            }
            Ok(Evaluated::SolidWithWarnings(solid, topo_snapshot, warnings)) => {
                self.finalize_solid_snapshot(
                    kernel,
                    solid,
                    topo_snapshot,
                    None,
                    warnings,
                    &mut snapshot,
                );
            }
            Ok(Evaluated::SheetMetal(solid, topo_snapshot, state)) => {
                self.finalize_solid_snapshot(
                    kernel,
                    solid,
                    topo_snapshot,
                    Some(state),
                    Vec::new(),
                    &mut snapshot,
                );
            }
            Ok(Evaluated::Track(output)) => return (snapshot, Some(output)),
            Err(FeatureError {
                reason,
                detail,
                sketch,
                recovery_hint,
            }) => {
                pass_through(
                    NodeState::FailedWithRollback {
                        reason: reason.clone(),
                        failed_topo_refs: self.failed_topo_refs(),
                    },
                    Some(reason),
                    &mut snapshot,
                );
                snapshot.detail = detail;
                snapshot.recovery_hint = recovery_hint;
                let output = sketch
                    .map(CachedOutput::Sketch)
                    .or_else(|| pass_through_track(&snapshot));
                return (snapshot, output);
            }
        }
        (snapshot, None)
    }

    fn finalize_solid_snapshot(
        &self,
        kernel: &dyn GeometryKernel,
        mut solid: SolidShape,
        topo_snapshot: Option<TopoSnapshot>,
        explicit_sheet_metal: Option<SheetMetalBodyState>,
        warnings: Vec<NodeErrorDetail>,
        snapshot: &mut NodeSnapshot,
    ) {
        if let Some(tag) = self.node.metadata.get("dsl.thread_tag") {
            let clean_spec = tag.strip_prefix("tapped_hole:").unwrap_or(tag).trim();
            if !clean_spec.is_empty()
                && !solid
                    .pmi
                    .iter()
                    .any(|p| p.kind == "pmi::thread" && p.label == clean_spec)
            {
                for face in &mut solid.faces {
                    if face.surface_type == SurfaceType::Cylinder
                        && !face.provenance_tags.iter().any(|t| t == tag)
                    {
                        face.provenance_tags.push(tag.clone());
                    }
                }
                solid.pmi.push(PmiRecord {
                    kind: "pmi::thread".to_owned(),
                    label: clean_spec.to_owned(),
                    tolerance_mm: None,
                    datum: None,
                    target_tags: vec![tag.clone()],
                    span: Span::default(),
                });
            }
        }
        snapshot.topo_snapshot =
            Some(topo_snapshot.unwrap_or_else(|| self.propagate_output_topology(kernel, &solid)));
        snapshot.sheet_metal = explicit_sheet_metal.or_else(|| self.propagate_sheet_metal_state());
        snapshot.solid = Some(solid);
        snapshot.warnings = warnings;
    }

    fn propagate_sheet_metal_state(&self) -> Option<SheetMetalBodyState> {
        let mut state = self.primary()?.sheet_metal.clone()?;
        match self.node.kind {
            NodeKind::TagFaces | NodeKind::Fillet | NodeKind::Chamfer => Some(state),
            NodeKind::BooleanUnion | NodeKind::BooleanSubtract => {
                if let Ok(cad_ir::FeatureSpec::Boolean { op, .. }) = self.node.try_feature_spec()
                    && !matches!(
                        op,
                        cad_ir::BooleanOpKind::Union | cad_ir::BooleanOpKind::Subtract
                    )
                {
                    return None;
                }
                Some(state)
            }
            NodeKind::Hole => {
                if let Ok(cad_ir::FeatureSpec::Hole {
                    origin_mm,
                    axis,
                    diameter,
                    ..
                }) = self.node.try_feature_spec()
                    && let Ok(dia_mm) =
                        graph_sketch_form::resolve_dim(self, &diameter, IrType::Length)
                    && dia_mm.is_finite()
                    && dia_mm > 0.0
                {
                    graph_sheet_metal::try_record_base_hole(
                        &mut state,
                        &self.node.id.0,
                        origin_mm,
                        axis,
                        dia_mm,
                    );
                }
                Some(state)
            }
            NodeKind::StdLibCall => {
                if let Ok(cad_ir::FeatureSpec::StdFastenerHole {
                    origin_mm,
                    axis,
                    standard,
                    designation,
                    clearance_class,
                    ..
                }) = self.node.try_feature_spec()
                    && let Some(dia_mm) = std_fastener_through_diameter(
                        &standard,
                        &designation,
                        clearance_class.as_deref(),
                    )
                {
                    graph_sheet_metal::try_record_base_hole(
                        &mut state,
                        &self.node.id.0,
                        origin_mm,
                        axis,
                        dia_mm,
                    );
                }
                Some(state)
            }
            _ => None,
        }
    }

    /// Parameter values named by a feature spec, plus sketch blob bytes.
    ///
    /// Legacy nodes have no `feature_spec` port, so both collections stay empty
    /// and an unchanged graph still cache-hits.
    fn feature_binding_hash(&self) -> (BTreeMap<String, IrValue>, Vec<(String, String)>) {
        let Some(IrValue::String(_)) = self.node.inputs.get(cad_ir::FEATURE_SPEC_PORT) else {
            return (BTreeMap::new(), Vec::new());
        };
        let Ok(spec) = self.node.try_feature_spec() else {
            return (BTreeMap::new(), Vec::new());
        };
        let bound_parameters = spec
            .referenced_params()
            .into_iter()
            .filter_map(|id| {
                self.graph
                    .parameters
                    .get(&id.0)
                    .map(|def| (id.0, def.value.clone()))
            })
            .collect();
        let mut sketch_blobs = Vec::new();
        if let cad_ir::FeatureSpec::Sketch2D(sketch) = spec {
            for handle in sketch.referenced_blobs() {
                let digest = self
                    .blob_payload(&handle)
                    .map(|bytes| format!("{:x}", Sha256::digest(bytes)))
                    .or_else(|| {
                        self.graph
                            .blobs
                            .get(&handle.0)
                            .map(|entry| entry.sha256.clone())
                    })
                    .unwrap_or_default();
                sketch_blobs.push((handle.0, digest));
            }
        }
        (bound_parameters, sketch_blobs)
    }

    fn blob_payload(&self, handle: &cad_ir::BlobHandle) -> Option<&'a [u8]> {
        let entry = self.graph.blobs.get(&handle.0)?;
        self.blobs
            .get(&entry.relative_path)
            .or_else(|| self.blobs.get(&handle.0))
            .map(|bytes| bytes.as_slice())
    }

    fn execute(
        &self,
        kernel: &dyn GeometryKernel,
        ext_ref_ctx: &ExternalRefContext,
        merkle_cache: &MerkleEvalCache,
    ) -> Result<Evaluated, FeatureError> {
        let span = Span::default();
        if self.raw(&[cad_ir::FEATURE_SPEC_PORT]).is_some()
            && let Some(result) = self.execute_typed_feature(kernel)
        {
            return result;
        }
        match self.node.kind {
            NodeKind::ParameterRef { .. } => Ok(Evaluated::PassThrough),
            NodeKind::AssemblyComponent => self
                .assembly_component(kernel, ext_ref_ctx, merkle_cache)
                .map_err(Into::into),
            NodeKind::AssemblyMate => self.assembly_mate().map_err(Into::into),
            NodeKind::AssertGate => {
                let warnings = self.assert_gate(kernel)?;
                if warnings.is_empty() {
                    Ok(Evaluated::PassThrough)
                } else {
                    Ok(Evaluated::PassThroughWithWarnings(warnings))
                }
            }
            NodeKind::StdLibCall => self.eval_stdlib_call(),
            NodeKind::TagFaces => self.tag_faces(),
            NodeKind::PrimitiveBox => graph_sketch_form::eval_spec_box(self, kernel),
            NodeKind::PrimitiveCylinder => graph_sketch_form::eval_spec_cylinder(self, kernel),
            NodeKind::DatumPoint => graph_spatial::eval_datum_point(self),
            NodeKind::DatumFrame => graph_spatial::eval_datum_frame(self),
            NodeKind::DatumPlane => graph_spatial::eval_datum_plane(self),
            NodeKind::Curve3D => graph_spatial::eval_curve_3d(self),
            NodeKind::Transform => graph_spatial::eval_transform(self, kernel),
            NodeKind::Sketch2D => graph_sketch_form::eval_sketch(self),
            NodeKind::Extrude => graph_sketch_form::eval_extrude(self, kernel),
            NodeKind::Revolve => graph_sketch_form::eval_revolve(self, kernel),
            NodeKind::Sweep => graph_sketch_form::eval_sweep(self, kernel),
            NodeKind::LoftGuided => graph_sketch_form::eval_loft(self, kernel),
            NodeKind::BooleanUnion | NodeKind::BooleanSubtract | NodeKind::BooleanIntersect => {
                graph_mech_features::eval_boolean(self, kernel)
            }
            NodeKind::ImplicitSmoothBlend => self.eval_smooth_blend(kernel),
            NodeKind::Fillet => graph_mech_features::eval_fillet(self, kernel),
            NodeKind::Chamfer => graph_mech_features::eval_chamfer(self, kernel),
            NodeKind::Shell => graph_mech_features::eval_shell(self, kernel),
            NodeKind::Hole => graph_mech_features::eval_hole(self, kernel),
            NodeKind::PatternLinear => graph_mech_features::eval_linear_pattern(self, kernel),
            NodeKind::PatternPolar => graph_mech_features::eval_polar_pattern(self, kernel),
            NodeKind::Mirror => graph_mech_features::eval_mirror(self, kernel),
            NodeKind::Draft => graph_mech_features::eval_draft(self, kernel),
            NodeKind::DirectFaceEdit => graph_mech_features::eval_direct_face_edit(self, kernel),
            NodeKind::SheetMetalBaseFlange => {
                graph_sheet_metal::eval_sheet_metal_base_flange(self, kernel)
            }
            NodeKind::SheetMetalEdgeFlange => {
                graph_sheet_metal::eval_sheet_metal_edge_flange(self, kernel)
            }
            NodeKind::SheetMetalCurl => graph_sheet_metal::eval_sheet_metal_curl(self, kernel),
            NodeKind::FieldRamp => {
                #[cfg(feature = "implicit")]
                return self.field_ramp().map_err(Into::into);
                #[cfg(not(feature = "implicit"))]
                return Err(feature_disabled_error("FieldRamp", "implicit"));
            }
            NodeKind::FieldTpms { family } => {
                #[cfg(feature = "implicit")]
                return self.field_tpms(family).map_err(Into::into);
                #[cfg(not(feature = "implicit"))]
                {
                    let _ = family;
                    return Err(feature_disabled_error("FieldTpms", "implicit"));
                }
            }
            NodeKind::FieldFromFeaBlob => {
                #[cfg(feature = "implicit")]
                return self.field_from_fea_blob().map_err(Into::into);
                #[cfg(not(feature = "implicit"))]
                return Err(feature_disabled_error("FieldFromFeaBlob", "implicit"));
            }
            NodeKind::ImplicitLatticeInfill => {
                #[cfg(feature = "implicit")]
                return self.implicit_lattice().map_err(Into::into);
                #[cfg(not(feature = "implicit"))]
                return Err(feature_disabled_error("ImplicitLatticeInfill", "implicit"));
            }
            NodeKind::SubDFromBlob => {
                #[cfg(feature = "subd")]
                return self.subd_from_blob().map_err(Into::into);
                #[cfg(not(feature = "subd"))]
                return Err(feature_disabled_error("SubDFromBlob", "subd"));
            }
            NodeKind::SubDToNurbs => {
                #[cfg(feature = "subd")]
                return self.subd_to_nurbs(kernel, span).map_err(Into::into);
                #[cfg(not(feature = "subd"))]
                return Err(feature_disabled_error("SubDToNurbs", "subd"));
            }
            NodeKind::ImportAsset => self.import_asset(kernel, span),
            ref kind => Err(format!("unsupported graph node kind: {kind:?}").into()),
        }
    }

    fn eval_smooth_blend(&self, kernel: &dyn GeometryKernel) -> Result<Evaluated, FeatureError> {
        let values = self.boolean_operand_values();
        if values.is_empty() {
            return Err("smooth blend requires solid operands".into());
        }
        let solids: Vec<SolidShape> = values
            .into_iter()
            .map(|value| {
                self.upstream(value)
                    .and_then(|snapshot| snapshot.solid.clone())
                    .ok_or_else(|| FeatureError::from("smooth blend operand has no effective solid"))
            })
            .collect::<Result<_, _>>()?;
        let solid = kernel.try_boolean_union_detailed(solids, &self.node.name)?;
        if solid.faces.is_empty() || !valid_bbox(solid.csg.bbox()) {
            return Err("kernel returned an empty solid or invalid bounding box".into());
        }
        Ok(Evaluated::Solid(solid, None))
    }

    fn execute_typed_feature(
        &self,
        kernel: &dyn GeometryKernel,
    ) -> Option<Result<Evaluated, FeatureError>> {
        Some(match self.node.kind {
            NodeKind::PrimitiveBox => graph_sketch_form::eval_spec_box(self, kernel),
            NodeKind::PrimitiveCylinder => graph_sketch_form::eval_spec_cylinder(self, kernel),
            NodeKind::DatumPoint => graph_spatial::eval_datum_point(self),
            NodeKind::DatumFrame => graph_spatial::eval_datum_frame(self),
            NodeKind::DatumPlane => graph_spatial::eval_datum_plane(self),
            NodeKind::Curve3D => graph_spatial::eval_curve_3d(self),
            NodeKind::Transform => graph_spatial::eval_transform(self, kernel),
            NodeKind::Sketch2D => graph_sketch_form::eval_sketch(self),
            NodeKind::Extrude => graph_sketch_form::eval_extrude(self, kernel),
            NodeKind::Revolve => graph_sketch_form::eval_revolve(self, kernel),
            NodeKind::Sweep => graph_sketch_form::eval_sweep(self, kernel),
            NodeKind::LoftGuided => graph_sketch_form::eval_loft(self, kernel),
            NodeKind::BooleanUnion | NodeKind::BooleanSubtract | NodeKind::BooleanIntersect => {
                graph_mech_features::eval_boolean(self, kernel)
            }
            NodeKind::Fillet => graph_mech_features::eval_fillet(self, kernel),
            NodeKind::Chamfer => graph_mech_features::eval_chamfer(self, kernel),
            NodeKind::Shell => graph_mech_features::eval_shell(self, kernel),
            NodeKind::Hole => graph_mech_features::eval_hole(self, kernel),
            NodeKind::PatternLinear => graph_mech_features::eval_linear_pattern(self, kernel),
            NodeKind::PatternPolar => graph_mech_features::eval_polar_pattern(self, kernel),
            NodeKind::Mirror => graph_mech_features::eval_mirror(self, kernel),
            NodeKind::Draft => graph_mech_features::eval_draft(self, kernel),
            NodeKind::DirectFaceEdit => graph_mech_features::eval_direct_face_edit(self, kernel),
            NodeKind::SheetMetalBaseFlange => {
                graph_sheet_metal::eval_sheet_metal_base_flange(self, kernel)
            }
            NodeKind::SheetMetalEdgeFlange => {
                graph_sheet_metal::eval_sheet_metal_edge_flange(self, kernel)
            }
            NodeKind::SheetMetalCurl => graph_sheet_metal::eval_sheet_metal_curl(self, kernel),
            NodeKind::StdLibCall => graph_mech_features::eval_std_fastener_hole(self, kernel),
            NodeKind::AssemblyMate => return self.eval_typed_assembly_mate(),
            _ => return None,
        })
    }

    fn assembly_component(
        &self,
        kernel: &dyn GeometryKernel,
        ext_ref_ctx: &ExternalRefContext,
        merkle_cache: &MerkleEvalCache,
    ) -> FeatureResult<Evaluated> {
        let ext_ref_val = self.input(&["external_ref"]);
        let spec_pose = self
            .node
            .try_feature_spec()
            .ok()
            .and_then(|spec| match spec {
                cad_ir::FeatureSpec::ComponentInstance {
                    translation_mm,
                    rotation_deg,
                    grounded,
                    ..
                } => Some((translation_mm, rotation_deg, grounded)),
                _ => None,
            });
        let translation_mm = match self.input(&["origin"]) {
            Some(origin) => vector(origin)?,
            None if spec_pose.is_some() => spec_pose.unwrap().0,
            None if ext_ref_val.is_some() => [0.0; 3],
            None => return Err("missing `origin`".into()),
        };
        let rotation_deg = match self.input(&["rotation"]) {
            Some(rot) => vector(rot)?,
            None if spec_pose.is_some() => spec_pose.unwrap().1,
            None => [0.0; 3],
        };
        let grounded = if self.input(&["grounded"]).is_some() {
            self.optional_bool("grounded")?
        } else {
            spec_pose.map_or(false, |(_, _, g)| g)
        };

        let mut part_name = self
            .node
            .metadata
            .get("dsl.part_name")
            .cloned()
            .unwrap_or_default();
        let local_solid = match self.raw(&["geometry"]) {
            Some(IrValue::NodeRef { node_id, .. }) => {
                if part_name.is_empty()
                    && let Some(geom_node) = self.graph.nodes.get(&node_id.0)
                {
                    part_name = geom_node
                        .metadata
                        .get("dsl.part_name")
                        .cloned()
                        .unwrap_or_else(|| geom_node.name.clone());
                }
                self.cache.get(node_id).and_then(|snap| snap.solid.clone())
            }
            _ => None,
        };
        if part_name.is_empty() {
            part_name = local_solid
                .as_ref()
                .map(|s| s.part_name.clone())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| self.node.name.clone());
        }

        let extref_payload = match ext_ref_val {
            Some(IrValue::ExternalRef(ref_id)) => {
                let def = self
                    .graph
                    .external_refs
                    .get(&ref_id.0)
                    .ok_or_else(|| format!("unknown external reference `{ref_id}`"))?;
                Some(evaluate_external_ref_component(
                    self.graph,
                    &self.node.id,
                    &self.node.metadata,
                    self.cache,
                    def,
                    ext_ref_ctx,
                    merkle_cache,
                    kernel,
                )?)
            }
            Some(_) => return Err("`external_ref`: expected an ExternalRef value".into()),
            None => None,
        };

        Ok(Evaluated::Track(CachedOutput::AssemblyComponent {
            component: AssemblyComponent {
                id: self.node.id.0.clone(),
                pose: RigidPose {
                    translation_mm,
                    rotation_deg,
                },
                grounded,
            },
            part_name,
            local_solid,
            extref_payload,
        }))
    }

    fn eval_typed_assembly_mate(&self) -> Option<Result<Evaluated, FeatureError>> {
        if self.is_placement_mate() {
            return None;
        }
        let FeatureSpec::MateConstraint {
            left,
            right,
            left_ref,
            right_ref,
            mate_kind,
            flip,
        } = self.node.try_feature_spec().ok()?
        else {
            return None;
        };
        Some(self.build_typed_mate(&left, &right, &left_ref, &right_ref, mate_kind, flip))
    }

    fn build_typed_mate(
        &self,
        left: &NodeId,
        right: &NodeId,
        left_ref: &str,
        right_ref: &str,
        mate_kind: MateKindSpec,
        flip: bool,
    ) -> Result<Evaluated, FeatureError> {
        const GEAR_ERROR: &str = "gear mate kind is not supported by static mate solver";
        if matches!(mate_kind, MateKindSpec::Gear { .. }) {
            return Err(GEAR_ERROR.into());
        }
        if left == right {
            return Err("mate endpoints must be different components".into());
        }

        let a = self.typed_mate_anchor(left, left_ref, "left")?;
        let mut b = self.typed_mate_anchor(right, right_ref, "right")?;
        if flip && matches!(mate_kind, MateKindSpec::Concentric | MateKindSpec::Parallel) {
            b.axis_local = b.axis_local.map(|value| -value);
        }
        let kind = match mate_kind {
            MateKindSpec::Coincident => AssemblyMateKind::Coincident {
                a,
                b,
                offset_mm: 0.0,
                anti_aligned: !flip,
            },
            MateKindSpec::Concentric => AssemblyMateKind::Coaxial { a, b },
            MateKindSpec::Distance { value } => {
                let target_mm = graph_sketch_form::resolve_dim(self, &value, IrType::Length)?;
                AssemblyMateKind::Distance { a, b, target_mm }
            }
            MateKindSpec::Angle { value } => {
                let target_deg = graph_sketch_form::resolve_dim(self, &value, IrType::Angle)?;
                AssemblyMateKind::Angle { a, b, target_deg }
            }
            MateKindSpec::Parallel => AssemblyMateKind::Parallel { a, b },
            MateKindSpec::Perpendicular => AssemblyMateKind::Angle {
                a,
                b,
                target_deg: 90.0,
            },
            MateKindSpec::Gear { .. } => return Err(GEAR_ERROR.into()),
        };
        Ok(self.solver_mate(kind, 1.0))
    }

    fn typed_mate_anchor(
        &self,
        id: &NodeId,
        reference: &str,
        side: &str,
    ) -> FeatureResult<MateAnchor> {
        let Some(CachedOutput::AssemblyComponent {
            local_solid,
            extref_payload,
            ..
        }) = self.cache.outputs.get(id)
        else {
            return Err(format!(
                "`{side}` requires an available assembly component `{id}`"
            ));
        };
        let (solid, source_topology) = match extref_payload {
            Some(ResolvedExtRefPayload::EagerSolid(solid)) => (solid.as_ref(), None),
            Some(ResolvedExtRefPayload::DeferredProxy(_)) => {
                return Err(format!(
                    "`{side}` assembly component `{id}` has deferred geometry"
                ));
            }
            None => {
                let solid = local_solid.as_ref().ok_or_else(|| {
                    format!("`{side}` assembly component `{id}` has no local solid")
                })?;
                let topology = self
                    .graph
                    .nodes
                    .get(&id.0)
                    .and_then(|node| node.inputs.get("geometry"))
                    .and_then(|value| self.upstream(value))
                    .and_then(|snapshot| snapshot.topo_snapshot.as_ref());
                (solid, topology)
            }
        };
        let topology = source_topology.map_or_else(
            || {
                Cow::Owned(crate::graph_eval_topo::snapshot_topology_from_solid(
                    id, solid,
                ))
            },
            Cow::Borrowed,
        );
        let (origin_local_mm, axis_local) = mate_topology_geometry(&topology, solid, reference)
            .map_err(|error| format!("`{side}` assembly component `{id}`: {error}"))?;
        Ok(MateAnchor {
            component_id: id.0.clone(),
            origin_local_mm,
            axis_local,
        })
    }

    fn is_placement_mate(&self) -> bool {
        self.node
            .metadata
            .get("dsl.placement_mate")
            .map(String::as_str)
            == Some("true")
    }

    fn assembly_mate(&self) -> FeatureResult<Evaluated> {
        if self.is_placement_mate() {
            let mate_kind = self.string(&["mate_kind", "mate"])?;
            let comp_a = self.component_id(&["a", "left"])?;
            let comp_b = self.component_id(&["b", "right"])?;
            let axis = self
                .input(&["axis", "axis_a"])
                .map(vector)
                .transpose()?;
            let offset_mm = self.optional_number(&["offset", "target"], IrType::Length, 0.0)?;
            return Ok(Evaluated::Track(CachedOutput::PlacementMate(
                PlacementMateCheck {
                    id: self.node.id.0.clone(),
                    mate_kind: mate_kind.to_owned(),
                    comp_a,
                    comp_b,
                    axis,
                    offset_mm,
                },
            )));
        }
        let mate_kind = self.string(&["mate_kind"])?;
        let a = self.mate_anchor(&["a", "left"], "origin_a", "axis_a")?;
        let b = self.mate_anchor(&["b", "right"], "origin_b", "axis_b")?;
        let kind = match mate_kind {
            "coaxial" => AssemblyMateKind::Coaxial { a, b },
            "coincident" => AssemblyMateKind::Coincident {
                a,
                b,
                offset_mm: self.optional_number(&["offset", "target"], IrType::Length, 0.0)?,
                anti_aligned: self.optional_bool("anti_aligned")?,
            },
            "distance" => AssemblyMateKind::Distance {
                a,
                b,
                target_mm: self.optional_number(&["target", "offset"], IrType::Length, 0.0)?,
            },
            "parallel" => AssemblyMateKind::Parallel { a, b },
            "angle" => AssemblyMateKind::Angle {
                a,
                b,
                target_deg: self.optional_number(&["target", "offset"], IrType::Angle, 0.0)?,
            },
            other => return Err(format!("unsupported assembly mate kind `{other}`")),
        };
        Ok(self.solver_mate(
            kind,
            self.optional_number(&["weight"], IrType::Scalar, 1.0)?,
        ))
    }

    fn solver_mate(&self, kind: AssemblyMateKind, weight: f64) -> Evaluated {
        Evaluated::Track(CachedOutput::AssemblyMate(AssemblyMate {
            id: self.node.id.0.clone(),
            kind,
            weight,
        }))
    }

    fn eval_stdlib_call(&self) -> Result<Evaluated, FeatureError> {
        if let Some(func) = self.optional_string(&["function"])? {
            return match func {
                "force::distributed" | "field::stress_driven" => Ok(Evaluated::PassThrough),
                _ => match PmiOperation::parse(func) {
                    Some(operation) => self.eval_pmi_call(func, operation),
                    None => Err(format!("unsupported StdLibCall `{func}`").into()),
                },
            };
        }
        Err("unsupported StdLibCall".into())
    }

    fn eval_pmi_call(
        &self,
        func: &str,
        operation: PmiOperation,
    ) -> Result<Evaluated, FeatureError> {
        let args = match self.raw(&["arguments"]) {
            Some(IrValue::Map(map)) => Some(map),
            _ => None,
        };
        use GdtCharacteristic::*;

        // Older canonical graphs stored legacy positional arguments under numeric keys.
        let get = |key: &str| {
            let args = args?;
            let positional = match (func, key) {
                ("pmi::datum" | "pmi::tolerance", "label")
                | ("pmi::flatness", "tol")
                | ("pmi::perpendicularity", "datum")
                | ("pmi::thread", "spec") => "0",
                ("pmi::datum", "flatness")
                | ("pmi::perpendicularity", "tol")
                | ("pmi::tolerance", "roughness") => "1",
                _ => "",
            };
            args.get(key)
                .or_else(|| args.get(positional))
                .map(|value| self.literal(value))
        };
        let text = |key| {
            get(key)
                .map(|value| string(value).map_err(|error| format!("`{key}`: {error}")))
                .transpose()
        };
        let required_text = |key| text(key)?.ok_or_else(|| format!("missing `{key}`"));
        let number = |keys: &[&str], ty, quantity_scale| {
            keys.iter()
                .find_map(|key| get(*key).map(|value| (*key, value)))
                .map(|(key, value)| pmi_number(key, value, ty, quantity_scale))
                .transpose()
        };
        let flag = |key, default| match get(key) {
            Some(IrValue::Bool(value)) => Ok(*value),
            None => Ok(default),
            _ => Err(format!("`{key}`: expected a boolean")),
        };
        let operation = match func {
            "pmi::flatness" => PmiOperation::Gdt(Flatness),
            "pmi::perpendicularity" => PmiOperation::Gdt(Perpendicularity),
            _ => operation,
        };
        let mut extra_payload = None;
        let (payload, label, tolerance_mm, datum) = match operation {
            PmiOperation::Legacy => match func {
                "pmi::datum" => {
                    let label = required_text("label")?.to_owned();
                    let flatness_mm =
                        number(&["flatness", "tol", "tolerance"], IrType::Length, 1.0)?;
                    (
                        PmiPayload::Datum {
                            label: label.clone(),
                            flatness_mm,
                        },
                        label,
                        flatness_mm,
                        None,
                    )
                }
                "pmi::tolerance" => {
                    let label = required_text("label")?.to_owned();
                    extra_payload = text("roughness")?.map(legacy_roughness);
                    let payload = PmiPayload::Dimension {
                        dim_kind: PmiDimKind::Linear,
                        nominal: 0.0,
                        unit: "mm".to_owned(),
                        prefix: None,
                        suffix: None,
                        tolerance: ToleranceSpec::IsoFit {
                            code: label.clone(),
                            upper_mm: None,
                            lower_mm: None,
                        },
                        display_text: Some(String::new()),
                    };
                    (
                        payload,
                        label,
                        number(&["tol", "tolerance"], IrType::Length, 1.0)?,
                        None,
                    )
                }
                "pmi::thread" => {
                    let label = required_text("spec")?.to_owned();
                    let payload = PmiPayload::Dimension {
                        dim_kind: PmiDimKind::Thread,
                        nominal: 0.0,
                        unit: "mm".to_owned(),
                        prefix: None,
                        suffix: None,
                        tolerance: ToleranceSpec::None,
                        display_text: Some(label.clone()),
                    };
                    (payload, label, None, None)
                }
                _ => unreachable!("unknown legacy PMI operation"),
            },
            PmiOperation::Roughness => {
                let parameter = text("parameter")?.unwrap_or("Ra").to_owned();
                // Length quantities are canonicalised in mm. Bare roughness values are in µm.
                let value_um = number(&["value"], IrType::Length, 1000.0)?;
                let label = value_um.map_or_else(
                    || parameter.clone(),
                    |value| format!("{parameter} {value} um"),
                );
                let spec = RoughnessSpec {
                    process: pmi_enum("process", text("process")?.unwrap_or("machined"))?,
                    parameter,
                    value_um,
                    extra_note: text("extra_note")?.map(str::to_owned),
                };
                (PmiPayload::Roughness(spec), label, None, None)
            }
            PmiOperation::Weld => {
                let weld_type = required_text("weld_type")?;
                let spec = WeldSpec {
                    weld_type: pmi_enum("weld_type", weld_type)?,
                    leg_size_mm: number(&["leg_size"], IrType::Length, 1.0)?,
                    pitch_mm: number(&["pitch"], IrType::Length, 1.0)?,
                    angle_deg: number(&["angle"], IrType::Angle, 1.0)?,
                    root_gap_mm: number(&["root_gap"], IrType::Length, 1.0)?,
                    arrow_side: flag("arrow_side", true)?,
                    both_sides: flag("both_sides", false)?,
                    all_around: flag("all_around", false)?,
                    field_weld: flag("field_weld", false)?,
                    tail_note: text("tail_note")?.map(str::to_owned),
                };
                let label = spec.leg_size_mm.map_or_else(
                    || weld_type.to_owned(),
                    |size| format!("{weld_type} {size} mm"),
                );
                (PmiPayload::Weld(spec), label, None, None)
            }
            PmiOperation::Note => {
                let label = required_text("text")?.to_owned();
                (
                    PmiPayload::Note {
                        text: label.clone(),
                    },
                    label,
                    None,
                    None,
                )
            }
            PmiOperation::Gdt(_) | PmiOperation::Runout | PmiOperation::Profile => {
                let characteristic = match operation {
                    PmiOperation::Gdt(characteristic) => characteristic,
                    PmiOperation::Runout => match text("kind")?.unwrap_or("circular") {
                        "circular" => CircularRunout,
                        "total" => TotalRunout,
                        _ => return Err("`kind`: expected circular or total runout".into()),
                    },
                    PmiOperation::Profile => match text("kind")?.unwrap_or("surface") {
                        "surface" => ProfileOfSurface,
                        "line" => ProfileOfLine,
                        _ => return Err("`kind`: expected surface or line profile".into()),
                    },
                    _ => unreachable!(),
                };
                let tolerance_mm =
                    number(&["tol", "tolerance"], IrType::Length, 1.0)?.ok_or("missing `tol`")?;
                let mut labels = Vec::new();
                if let Some(label) = text("datum")? {
                    labels.push(label);
                }
                if let Some(value) = get("datums") {
                    if !labels.is_empty() {
                        return Err("use either `datum` or `datums`".into());
                    }
                    let IrValue::List(values) = value else {
                        return Err("`datums`: expected a list of strings".into());
                    };
                    for value in values {
                        labels.push(string(self.literal(value))?);
                    }
                }
                let datum = (!labels.is_empty()).then(|| labels.join("|"));
                let payload = PmiPayload::Gdt {
                    characteristic,
                    tolerance_mm,
                    diameter_zone: flag("diameter_zone", false)?,
                    modifier: text("modifier")?
                        .map(|value| pmi_enum("modifier", value))
                        .transpose()?,
                    datums: labels
                        .into_iter()
                        .map(|label| DatumRefSpec {
                            label: label.to_owned(),
                            modifier: None,
                        })
                        .collect(),
                };
                (
                    payload,
                    if characteristic == Perpendicularity {
                        datum
                            .clone()
                            .unwrap_or_else(|| characteristic.code().to_owned())
                    } else {
                        characteristic.code().to_owned()
                    },
                    Some(tolerance_mm),
                    datum,
                )
            }
        };

        let (target_solid, anchor) = self.pmi_anchor(
            args.and_then(|args| args.get("receiver")),
            func == "pmi::datum",
        )?;
        let record = PmiRecord {
            kind: func.to_owned(),
            label,
            tolerance_mm,
            datum,
            target_tags: anchor.target_tags.clone(),
            span: self.node_span(),
        };
        let mut annotations = vec![PmiAnnotation3D {
            id: self.node.id.0.clone(),
            view_capture: None,
            anchor: anchor.clone(),
            payload,
        }];
        if let Some(payload) = extra_payload {
            annotations.push(PmiAnnotation3D {
                id: format!("{}::roughness", self.node.id.0),
                view_capture: None,
                anchor,
                payload,
            });
        }
        Ok(Evaluated::Track(CachedOutput::Pmi {
            target_solid,
            record,
            annotations,
        }))
    }

    fn pmi_anchor(
        &self,
        receiver: Option<&IrValue>,
        single_face: bool,
    ) -> Result<(Option<NodeId>, PmiAnchor3D), FeatureError> {
        let mut anchor = PmiAnchor3D::default();
        let Some(receiver) = receiver else {
            return Ok((None, anchor));
        };
        if let IrValue::NodeRef { node_id, .. } = receiver {
            return Ok((Some(node_id.clone()), anchor));
        }
        let (node_id, expr) = match receiver {
            IrValue::Map(map) => pmi_query(map),
            _ => None,
        }
        .ok_or("PMI receiver must be a solid or a topology selection")?;
        let reference: TopoRef = serde_json::from_str(expr)
            .map_err(|error| format!("invalid PMI topology selection: {error}"))?;
        let topo = self
            .cache
            .get(node_id)
            .and_then(|snapshot| snapshot.topo_snapshot.as_ref())
            .ok_or_else(|| format!("PMI target `{node_id}` has no topology"))?;
        let resolved = resolve_topo_ref(&reference, topo, &MatchTolerances::default());
        let ambiguous_datum = || {
            let message =
                "pmi::datum requires a disambiguated single face (use .max_by/.min_by)".to_owned();
            FeatureError {
                reason: message.clone(),
                detail: Some(NodeErrorDetail {
                    code: "E201_AMBIGUOUS_TOPOLOGY".to_owned(),
                    operation: Some("pmi::datum".to_owned()),
                    native_status: None,
                    message,
                }),
                sketch: None,
                recovery_hint: None,
            }
        };
        let disambiguated = match &reference {
            TopoRef::Query(query) => !query.tie_breakers.is_empty() || query.require_unique,
            _ => true,
        };
        let ids = match resolved {
            Ok(ResolveResult::Unique(id)) => vec![id],
            Ok(ResolveResult::Multiple(ids))
            | Err(cad_topo::TopoError::AmbiguousMatch {
                candidates: ids, ..
            }) => {
                if single_face && ids.len() > 1 && !disambiguated {
                    return Err(ambiguous_datum());
                }
                ids
            }
            Err(error) => return Err(format!("PMI topology selection: {error}").into()),
        };
        let mut tags = BTreeSet::new();
        let mut centroid_sum = [0.0_f64; 3];
        let mut centroid_count = 0_usize;
        for candidate in &topo.candidates {
            if ids.contains(&candidate.entity_id) {
                tags.extend(candidate.provenance_tags.iter().cloned());
                for (acc, value) in centroid_sum.iter_mut().zip(candidate.fingerprint.centroid_mm) {
                    *acc += value;
                }
                centroid_count += 1;
            }
        }
        if centroid_count > 0 {
            let inv = 1.0 / centroid_count as f64;
            anchor.point_mm = [
                centroid_sum[0] * inv,
                centroid_sum[1] * inv,
                centroid_sum[2] * inv,
            ];
        }
        anchor.topo_ref = Some(reference);
        anchor.target_tags = tags.into_iter().collect();
        Ok((Some(node_id.clone()), anchor))
    }

    fn mate_anchor(
        &self,
        component_ports: &[&str],
        origin_port: &str,
        axis_port: &str,
    ) -> FeatureResult<MateAnchor> {
        let component_id = self.component_id(component_ports)?;
        let origin_local_mm = self
            .input(&[origin_port])
            .map(vector)
            .transpose()?
            .unwrap_or([0.0; 3]);
        let axis_local = self
            .input(&[axis_port])
            .map(vector)
            .transpose()?
            .unwrap_or(Z_AXIS);
        // Match the solver's minimum axis length before registering the mate.
        let axis_length_squared: f64 = axis_local.into_iter().map(|value| value * value).sum();
        if !axis_length_squared.is_finite() || axis_length_squared < 1e-24 {
            return Err(format!(
                "`{axis_port}` must have a finite, nonzero direction"
            ));
        }
        Ok(MateAnchor {
            component_id,
            origin_local_mm,
            axis_local,
        })
    }

    fn component_id(&self, ports: &[&str]) -> FeatureResult<String> {
        let value = self
            .raw(ports)
            .ok_or_else(|| format!("missing `{}`", ports[0]))?;
        let IrValue::NodeRef { node_id, .. } = value else {
            return Err(format!(
                "`{}` must reference an assembly component",
                ports[0]
            ));
        };
        if !matches!(
            self.cache.outputs.get(node_id),
            Some(CachedOutput::AssemblyComponent { .. })
        ) {
            return Err(format!(
                "`{}` requires an available assembly component `{node_id}`",
                ports[0]
            ));
        }
        Ok(node_id.0.clone())
    }

    fn optional_bool(&self, port: &str) -> FeatureResult<bool> {
        match self.input(&[port]) {
            Some(IrValue::Bool(value)) => Ok(*value),
            Some(_) => Err(format!("`{port}`: expected a boolean")),
            None => Ok(false),
        }
    }

    fn optional_string(&self, ports: &[&str]) -> FeatureResult<Option<&str>> {
        match self.input(ports) {
            Some(IrValue::String(value)) => Ok(Some(value.as_str())),
            Some(_) => Err(format!("`{}`: expected a string", ports[0])),
            None => Ok(None),
        }
    }

    fn import_asset(
        &self,
        kernel: &dyn GeometryKernel,
        span: Span,
    ) -> Result<Evaluated, FeatureError> {
        if let Some(blob) = self.blob.as_ref() {
            let entry = blob.entry;
            if entry.kind != BlobKind::Import {
                return Err(format!(
                    "blob `{}` has a non-Import manifest kind",
                    entry.handle
                )
                .into());
            }
            let (bytes, digest) = blob
                .payload
                .as_ref()
                .ok_or_else(|| format!("missing import asset blob `{}`", entry.relative_path))?;
            if bytes.len() as u64 != entry.byte_len || *digest != entry.sha256 {
                return Err(format!(
                    "import asset blob `{}` does not match its manifest length or SHA-256",
                    entry.relative_path
                )
                .into());
            }

            let explicit_format = self
                .optional_string(&["format"])?
                .or_else(|| self.node.metadata.get("format").map(String::as_str));
            let source_name = self
                .optional_string(&["source_file", "path"])?
                .or_else(|| self.node.metadata.get("source_file").map(String::as_str))
                .or_else(|| self.node.metadata.get("path").map(String::as_str));
            let format = resolve_import_asset_format(explicit_format, source_name, bytes)?;

            let default_ext = match format {
                ImportFormat::Step => "step",
                ImportFormat::Brep => "brep",
                ImportFormat::Iges => "iges",
                ImportFormat::Stl => "stl",
                ImportFormat::ThreeMf => "3mf",
                ImportFormat::Obj => "obj",
                ImportFormat::Gltf => "glb",
            };
            let virtual_path = source_name
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("{}.{default_ext}", self.node.id.0));
            let deflection_mm =
                self.optional_number(&["deflection_mm", "deflection"], IrType::Length, 0.05)?;
            if !deflection_mm.is_finite() || deflection_mm <= 0.0 {
                return Err("`deflection_mm`: expected a positive finite length".into());
            }
            let options = ImportOptions {
                format: Some(format),
                sha256: Some(entry.sha256.clone()),
                deflection_mm,
                component: self.optional_string(&["component"])?.map(ToOwned::to_owned),
                allow_open_shell: self.optional_bool("allow_open_shell")?,
                heal: self.optional_bool("heal")?,
                skip_tessellation: self.skip_import_tessellation(),
                ..ImportOptions::default()
            };

            struct BlobAssetResolver<'a> {
                bytes: &'a [u8],
            }
            impl AssetResolver for BlobAssetResolver<'_> {
                fn resolve(&self, _path: &str) -> Result<Vec<u8>, AssetResolveError> {
                    Ok(self.bytes.to_vec())
                }
            }

            let resolver = BlobAssetResolver { bytes };
            let evaluated =
                evaluate_import_with_kernel(&resolver, &virtual_path, &options, span, kernel)
                    .map_err(|diag| FeatureError {
                        reason: format!("[{}] {}", diag.code, diag.message),
                        detail: Some(NodeErrorDetail {
                            code: diag.code,
                            operation: Some("import_asset".to_owned()),
                            native_status: None,
                            message: diag.message,
                        }),
                        sketch: None,
                        recovery_hint: None,
                    })?;
            let solid = evaluated.solid;
            if !import_has_faces(&solid, kernel, options.skip_tessellation)
                || !valid_bbox(solid.csg.bbox())
            {
                return Err("kernel returned an empty solid or invalid bounding box".into());
            }
            return Ok(Evaluated::Solid(solid, None));
        }

        let Some(path) = self
            .optional_string(&["path", "source_file"])?
            .map(str::trim)
            .filter(|p| !p.is_empty())
        else {
            return Err("missing import asset blob reference or `path`".into());
        };
        let raw_format = self
            .optional_string(&["format"])?
            .or_else(|| self.node.metadata.get("format").map(String::as_str));
        let mesh_family = match raw_format {
            Some("mesh") => Some(true),
            Some("step") => Some(false),
            _ => None,
        };
        let explicit_format = match raw_format {
            None | Some("mesh" | "step") => None,
            Some(other) => Some(resolve_import_asset_format(Some(other), Some(path), &[])?),
        };
        let source_unit = match self.optional_string(&["source_unit"])? {
            Some(raw_unit) => match raw_unit.parse::<LengthUnit>() {
                Ok(unit) => Some(unit),
                Err(err) => {
                    let msg = err.to_string();
                    return Err(FeatureError {
                        reason: msg.clone(),
                        detail: Some(NodeErrorDetail {
                            code: "E504_UNSUPPORTED_IMPORT_FORMAT".to_owned(),
                            operation: Some("import_asset".to_owned()),
                            native_status: None,
                            message: msg,
                        }),
                        sketch: None,
                        recovery_hint: None,
                    });
                }
            },
            None => None,
        };
        let deflection_mm =
            self.optional_number(&["deflection", "deflection_mm"], IrType::Length, 0.05)?;
        let cluster_analytic_faces = !matches!(
            self.input(&["cluster_analytic_faces"]),
            Some(IrValue::Bool(false))
        );
        let sewing_tol_mm = if self.raw(&["sewing_tol", "sewing_tol_mm"]).is_some() {
            Some(self.optional_number(&["sewing_tol", "sewing_tol_mm"], IrType::Length, 0.001)?)
        } else {
            None
        };
        let options = ImportOptions {
            format: explicit_format,
            sha256: self.optional_string(&["sha256"])?.map(ToOwned::to_owned),
            source_unit,
            deflection_mm,
            component: self.optional_string(&["component"])?.map(ToOwned::to_owned),
            cluster_analytic_faces,
            allow_open_shell: self.optional_bool("allow_open_shell")?,
            heal: self.optional_bool("heal")?,
            sewing_tol_mm,
            skip_tessellation: self.skip_import_tessellation(),
        };
        let import_span = if span.end_byte > span.start_byte {
            span
        } else {
            self.node_span()
        };
        let mut imported = evaluate_import_for_family(
            self.resolver,
            path,
            &options,
            mesh_family,
            import_span,
            kernel,
        )
                .map_err(|diag| FeatureError {
                    reason: diag.message.clone(),
                    detail: Some(NodeErrorDetail {
                        code: diag.code,
                        operation: Some("import_asset".to_owned()),
                        native_status: None,
                        message: diag.message,
                    }),
                    sketch: None,
                    recovery_hint: None,
                })?;

        let index = self
            .import_instance_override
            .unwrap_or_else(|| self.next_import_instance.fetch_add(1, Ordering::Relaxed));
        let prefix = if imported.diagnostics.is_empty() {
            "import"
        } else {
            "import_preview"
        };
        for face in &mut imported.solid.faces {
            face.face_id = format!("{prefix}_{index}_{}", face.face_id);
        }
        for edge in &mut imported.solid.edges {
            edge.edge_id = format!("{prefix}_{index}_{}", edge.edge_id);
        }
        kernel.scope_import_instance(&mut imported.solid);
        let warnings: Vec<NodeErrorDetail> = imported
            .diagnostics
            .into_iter()
            .filter(|d| d.severity == Severity::Warning)
            .map(|d| NodeErrorDetail {
                code: d.code,
                operation: Some("import_asset".to_owned()),
                native_status: None,
                message: d.message,
            })
            .collect();
        let bbox = imported.solid.csg.bbox();
        let bbox_ok = if options.allow_open_shell {
            bbox.min
                .into_iter()
                .zip(bbox.max)
                .all(|(min, max)| min.is_finite() && max.is_finite() && max >= min)
        } else {
            valid_bbox(bbox)
        };
        if !import_has_faces(&imported.solid, kernel, options.skip_tessellation) || !bbox_ok {
            return Err("kernel returned an empty solid or invalid bounding box".into());
        }
        if warnings.is_empty() {
            Ok(Evaluated::Solid(imported.solid, None))
        } else {
            Ok(Evaluated::SolidWithWarnings(imported.solid, None, warnings))
        }
    }

    fn optional_number(
        &self,
        ports: &[&str],
        value_type: IrType,
        default: f64,
    ) -> FeatureResult<f64> {
        match self.input(ports) {
            Some(IrValue::Quantity(quantity)) if quantity.ir_type() == value_type => {
                Ok(quantity.canonical_value())
            }
            Some(IrValue::Scalar(value)) => Ok(*value),
            Some(IrValue::Int(value)) => Ok(*value as f64),
            None => Ok(default),
            _ => Err(format!("`{}`: expected a {value_type:?} value", ports[0])),
        }
    }

    #[cfg(feature = "implicit")]
    fn field_ramp(&self) -> FeatureResult<Evaluated> {
        let direction = self
            .input(&["direction"])
            .map(vector)
            .transpose()?
            .unwrap_or([1.0, 0.0, 0.0]);
        let start = self.length(&["start_mm", "start"])?;
        let end = self.length(&["end_mm", "end"])?;
        let min = self.length(&["min_val", "min_value", "min"])?;
        let max = self.length(&["max_val", "max_value", "max"])?;
        let span = end - start;
        if !direction.into_iter().all(f64::is_finite)
            || direction == [0.0; 3]
            || !span.is_finite()
            || span == 0.0
            || !min.is_finite()
            || !max.is_finite()
        {
            return Err(
                "field ramp requires a finite nonzero direction and span, and finite values".into(),
            );
        }
        let ramp = FieldRamp::linear(direction, start, end, min, max);
        Ok(Evaluated::Track(CachedOutput::Scalar(Arc::new(ramp))))
    }

    #[cfg(feature = "implicit")]
    fn field_tpms(&self, family: TpmsFamily) -> FeatureResult<Evaluated> {
        let period = self
            .input(&["period_mm", "period", "cell_size"])
            .ok_or("missing `period_mm`")?;
        let period_mm = match period {
            IrValue::Vec3(_) | IrValue::List(_) => vector(period)?,
            _ => [length(period)?; 3],
        };
        for period in period_mm {
            positive(period, "TPMS period")?;
            if !(std::f64::consts::TAU / period).is_finite() {
                return Err("TPMS period is too small".into());
            }
        }
        let thickness: Option<Arc<dyn ScalarField>> = match self.input(TPMS_THICKNESS_PORTS) {
            None => None,
            Some(IrValue::NodeRef { node_id, .. }) => match self.cache.outputs.get(node_id) {
                Some(CachedOutput::Scalar(field)) => Some(Arc::clone(field)),
                _ => return Err("TPMS thickness requires an available scalar field".into()),
            },
            Some(value) => Some(Arc::new(ConstantField(positive(
                length(value)?,
                "TPMS thickness",
            )?))),
        };
        Ok(Evaluated::Track(CachedOutput::Tpms {
            base: TpmsField::new(family, period_mm),
            thickness,
        }))
    }

    #[cfg(feature = "implicit")]
    fn field_from_fea_blob(&self) -> FeatureResult<Evaluated> {
        if self.node.output_type == IrType::VectorField {
            return Err("FEA field blob codec produces a scalar field, not a vector field".into());
        }
        let blob = self
            .blob
            .as_ref()
            .ok_or("missing FEA field blob reference")?;
        if blob.entry.kind != BlobKind::Field {
            return Err(format!(
                "blob {} has a non-field manifest kind",
                blob.entry.handle
            ));
        }
        let (bytes, digest) = blob
            .payload
            .as_ref()
            .ok_or_else(|| format!("missing FEA field blob {}", blob.entry.relative_path))?;
        if bytes.len() as u64 != blob.entry.byte_len || *digest != blob.entry.sha256 {
            return Err(format!(
                "FEA field blob {} does not match its manifest length or SHA-256",
                blob.entry.relative_path
            ));
        }

        let field = decode_voxel_field_blob(bytes).map_err(|error| error.to_string())?;
        let mapping_ports = [
            "min_stress_mpa",
            "max_stress_mpa",
            "min_thickness_mm",
            "max_thickness_mm",
        ];
        let present = mapping_ports
            .iter()
            .filter(|port| self.raw(&[port]).is_some())
            .count();
        let field: Arc<dyn ScalarField> = match present {
            0 => Arc::new(field),
            4 => Arc::new(
                StressDrivenThicknessField::try_new(
                    Arc::new(field),
                    self.optional_number(&["min_stress_mpa"], IrType::Scalar, 0.0)?,
                    self.optional_number(&["max_stress_mpa"], IrType::Scalar, 0.0)?,
                    self.optional_number(&["min_thickness_mm"], IrType::Length, 0.0)?,
                    self.optional_number(&["max_thickness_mm"], IrType::Length, 0.0)?,
                )
                .map_err(|error| error.to_string())?,
            ),
            _ => {
                return Err(
                    "FEA field thickness mapping requires all four stress/thickness limits".into(),
                );
            }
        };
        Ok(Evaluated::Track(CachedOutput::Scalar(field)))
    }

    #[cfg(feature = "implicit")]
    fn implicit_lattice(&self) -> FeatureResult<Evaluated> {
        let domain = self.primary_solid()?;
        let Some(IrValue::NodeRef { node_id, .. }) = self.raw(&["field", "lattice"]) else {
            return Err("implicit lattice requires a TPMS field connection".into());
        };
        let Some(CachedOutput::Tpms { base, thickness }) = self.cache.outputs.get(node_id) else {
            return Err("implicit lattice requires an available TPMS field".into());
        };

        let bbox = domain.csg.bbox();
        if !valid_bbox(bbox) {
            return Err("implicit lattice domain has an invalid bounding box".into());
        }
        let half_extents = std::array::from_fn(|axis| (bbox.max[axis] - bbox.min[axis]) * 0.5);
        let center = std::array::from_fn(|axis| bbox.min[axis] + half_extents[axis]);
        let (domain_field, domain_volume, domain_kind): (
            Box<dyn ScalarField>,
            f64,
            cad_implicit::TpmsDomainKind,
        ) = match &domain.csg {
            CsgNode::Cylinder {
                axis,
                radius,
                height,
                ..
            } if axis[0] == 0.0 && axis[1] == 0.0 && axis[2].abs() == 1.0 => (
                Box::new(CylinderSdf::new(center, *radius, height * 0.5)),
                std::f64::consts::PI * radius * radius * height,
                cad_implicit::TpmsDomainKind::CylinderZ,
            ),
            // Other solids use their axis-aligned bounding box as the clipping domain.
            _ => (
                Box::new(BoxSdf::new(center, half_extents)),
                bbox.min
                    .into_iter()
                    .zip(bbox.max)
                    .map(|(min, max)| max - min)
                    .product(),
                cad_implicit::TpmsDomainKind::Box,
            ),
        };
        let domain_volume = positive(domain_volume, "implicit lattice domain volume")?;
        let wall_thickness = match self.input(&["wall_thickness"]) {
            Some(value) => Some(positive(length(value)?, "TPMS wall thickness")?),
            None => None,
        };
        let explicit_skin = match self.input(&["skin_thickness_mm"]) {
            Some(value) => {
                let skin = length(value)?;
                if !skin.is_finite() || skin < 0.0 {
                    return Err("skin thickness must be finite and nonnegative".into());
                }
                Some(skin)
            }
            None => None,
        };
        let has_field_thickness = thickness.is_some();
        let sheet_thickness: Arc<dyn ScalarField> = match thickness {
            Some(field_thickness) => Arc::clone(field_thickness),
            None => Arc::new(ConstantField(wall_thickness.unwrap_or(0.5))),
        };
        let skin_mm = explicit_skin
            .or_else(|| has_field_thickness.then_some(wall_thickness).flatten())
            .unwrap_or(0.0);
        let sheet = TpmsSheetField::new(*base, Box::new(HalfField(Arc::clone(&sheet_thickness))));
        let mut lattice = LatticeInfillSdf::new(domain_field, sheet);
        if skin_mm > 0.0 {
            lattice = lattice.with_skin(skin_mm);
        }

        let cell_counts = base.cell_counts_in_bbox(bbox.min, bbox.max);
        let total_cells = base.total_cells_in_bbox(bbox.min, bbox.max);
        let wall_thickness_estimate = sheet_thickness.eval(center);
        let lazy_spec = cad_implicit::TpmsArraySpec::from_bbox_and_period(
            base.family(),
            bbox.min,
            bbox.max,
            base.period_mm(),
            wall_thickness_estimate,
            skin_mm,
            domain_kind,
        )
        .ok();

        let (has_explicit_res, resolution, has_zero, exceeds_max) =
            self.parse_lattice_resolution()?;
        let enter_lazy = has_zero || (total_cells > 1_000 && (!has_explicit_res || exceeds_max));
        if !enter_lazy && exceeds_max {
            return Err(format!(
                "implicit lattice resolution exceeds {MAX_LATTICE_CELLS} cells"
            ));
        }

        if enter_lazy {
            let (estimated_volume_mm3, _) = cad_implicit::estimate_volume_parallel_mc(
                &lattice,
                bbox.min,
                bbox.max,
                65_536,
                0x5450_4d53,
            );
            if !estimated_volume_mm3.is_finite() {
                return Err("implicit lattice volume estimate is non-finite".into());
            }
            return Ok(Evaluated::Track(CachedOutput::Implicit(
                ImplicitEvalOutput {
                    mesh: ImplicitMesh::default(),
                    estimated_volume_mm3,
                    relative_density: (estimated_volume_mm3 / domain_volume).clamp(0.0, 1.0),
                    lazy_spec,
                    domain_bbox_mm: bbox,
                    cell_counts,
                    total_cells,
                    materialized: false,
                },
            )));
        }

        let mesh = cad_implicit::extract_isosurface(&lattice, bbox.min, bbox.max, resolution);
        if mesh.indices.is_empty() {
            return Err(
                "implicit lattice produced no isosurface at the requested resolution".into(),
            );
        }
        let estimated_volume_mm3 =
            cad_implicit::estimate_volume_mm3(&lattice, bbox.min, bbox.max, resolution);
        if !estimated_volume_mm3.is_finite() {
            return Err("implicit lattice volume estimate is non-finite".into());
        }
        Ok(Evaluated::Track(CachedOutput::Implicit(
            ImplicitEvalOutput {
                mesh,
                estimated_volume_mm3,
                relative_density: (estimated_volume_mm3 / domain_volume).clamp(0.0, 1.0),
                lazy_spec,
                domain_bbox_mm: bbox,
                cell_counts,
                total_cells,
                materialized: true,
            },
        )))
    }

    #[cfg(feature = "subd")]
    fn subd_from_blob(&self) -> FeatureResult<Evaluated> {
        let blob = self.blob.as_ref().ok_or("missing SubD blob reference")?;
        let entry = blob.entry;
        if entry.kind != BlobKind::SubD {
            return Err(format!(
                "blob `{}` has a non-SubD manifest kind",
                entry.handle
            ));
        }
        let (bytes, digest) = blob
            .payload
            .as_ref()
            .ok_or_else(|| format!("missing SubD blob `{}`", entry.relative_path))?;
        if bytes.len() as u64 != entry.byte_len || *digest != entry.sha256 {
            return Err(format!(
                "SubD blob `{}` does not match its manifest length or SHA-256",
                entry.relative_path
            ));
        }

        let levels = match self.input(&["levels"]) {
            Some(value) => {
                whole_number(value).ok_or("SubD levels must be a nonnegative integer")?
            }
            None => 1,
        };
        let cage = decode_subd_blob(bytes).map_err(|error| error.to_string())?;
        if levels > 0 {
            // The first step creates one quad per input corner. Each later step quadruples that count.
            let quads = cage.faces.iter().map(Vec::len).sum::<usize>();
            let output_faces = 4_usize
                .checked_pow(levels - 1)
                .and_then(|factor| quads.checked_mul(factor));
            if !output_faces.is_some_and(|faces| faces <= MAX_SUBD_REFINED_FACES) {
                return Err(format!(
                    "SubD subdivision exceeds {MAX_SUBD_REFINED_FACES} output faces"
                ));
            }
        }
        let cage = subdivide(&cage, levels).map_err(|error| error.to_string())?;
        let mesh = to_triangle_mesh(&cage);
        Ok(Evaluated::Track(CachedOutput::SubD { mesh, cage }))
    }

    #[cfg(feature = "subd")]
    fn subd_to_nurbs(&self, kernel: &dyn GeometryKernel, span: Span) -> FeatureResult<Evaluated> {
        let IrValue::NodeRef { node_id, .. } = self.raw(&["subd"]).ok_or("missing SubD input")?
        else {
            return Err("SubD input must reference a node".into());
        };
        let Some(CachedOutput::SubD { mesh, cage }) = self.cache.outputs.get(node_id) else {
            return Err("SubD input has no available mesh".into());
        };
        let make_solid = match self.node.output_type {
            IrType::Solid => true,
            IrType::Surface => false,
            _ => return Err("SubD-to-NURBS output must be a surface or solid".into()),
        };
        let thickness_ports = &["thickness_mm", "thickness"];
        let thickness = self.optional_number(thickness_ports, IrType::Length, 0.0)?;
        if !thickness.is_finite() || thickness < 0.0 {
            return Err("SubD-to-NURBS thickness must be finite and nonnegative".into());
        }
        if !make_solid && thickness > 0.0 {
            return Err("surface SubD-to-NURBS output requires zero thickness".into());
        }

        let patch_set = cad_subd::to_nurbs_patch_set_with_options(cage, Default::default());
        let grid = quad_grid_surface_spec(mesh, &cage.faces, thickness);
        let closed = patch_set
            .as_ref()
            .is_ok_and(|patches| patches.is_closed_shell);
        let explicit_thickness = self.raw(thickness_ports).is_some();
        let extrude_grid = make_solid && !closed && (thickness > 0.0 || !explicit_thickness);
        let solid = match (grid, patch_set) {
            (Ok(mut spec), _) if extrude_grid => {
                // Preserve the one-millimetre default for an open rectangular grid.
                spec.thickness_mm = if explicit_thickness { thickness } else { 1.0 };
                kernel
                    .try_quad_grid_to_bspline(&spec, span)
                    .map_err(|error| error.to_string())
            }
            (Ok(spec), _) if !make_solid && !closed => kernel
                .try_quad_grid_to_bspline(&spec, span)
                .map_err(|error| error.to_string()),
            (_, Ok(patches)) => {
                if thickness > 0.0 {
                    return Err("SubD-to-NURBS thickness requires an open single grid".into());
                }
                let tolerances = cad_subd::ContinuityTolerances::default();
                let continuity = cad_subd::verify_patch_set_continuity(&patches, tolerances);
                if make_solid && !continuity.watertight {
                    return Err("SubD-to-NURBS solid requires a watertight patch set or a single grid with positive thickness".into());
                }
                if continuity.max_g0_gap_mm > tolerances.max_g0_gap_mm {
                    return Err("SubD-to-NURBS patch boundaries do not meet".into());
                }
                // Sample each bicubic patch on the same parameter grid so shared edges agree.
                let specs: Vec<_> = patches
                    .to_quad_grids(4)
                    .into_iter()
                    .map(|grid| QuadGridSurfaceSpec {
                        nu: grid.nu,
                        nv: grid.nv,
                        xyz_grid: grid.points,
                        thickness_mm: 0.0,
                    })
                    .collect();
                kernel
                    .try_sew_bspline_patches(&specs, 0.01, make_solid, span)
                    .map_err(|error| error.to_string())
            }
            (_, Err(error)) => Err(error.to_string()),
        }?;
        if solid.faces.is_empty() {
            return Err("NURBS conversion returned an empty shape".into());
        }
        Ok(Evaluated::Solid(solid, None))
    }

    fn assert_gate(
        &self,
        kernel: &dyn GeometryKernel,
    ) -> Result<Vec<NodeErrorDetail>, FeatureError> {
        let coded_err = |code: &str, op: &str, message: String| FeatureError {
            reason: message.clone(),
            detail: Some(NodeErrorDetail {
                code: code.to_owned(),
                operation: Some(op.to_owned()),
                native_status: None,
                message,
            }),
            sketch: None,
            recovery_hint: None,
        };

        if let Some(IrValue::String(raw_spec)) = self.raw(&[cad_ir::FEATURE_SPEC_PORT])
            && let Ok(cad_ir::FeatureSpec::DesignAssertion { target, kind, .. }) =
                serde_json::from_str::<cad_ir::FeatureSpec>(raw_spec)
        {
            if let cad_ir::DesignAssertionKind::Custom {
                ref expression,
                ref params,
            } = kind
            {
                match expression.as_str() {
                    "assert::bbox" => {
                        let solid = self.assertion_target_solid(target.as_ref())?;
                        let sz = solid.csg.bbox().size();
                        let max_sz = if let Some(val) = self.input(&["max_size"]) {
                            Some(vector(val)?)
                        } else if let Some(raw) = params.get("max_size_mm") {
                            serde_json::from_str::<[f64; 3]>(raw).ok()
                        } else {
                            None
                        };
                        if let Some(max_sz) = max_sz
                            && (sz[0] > max_sz[0] + 1e-3
                                || sz[1] > max_sz[1] + 1e-3
                                || sz[2] > max_sz[2] + 1e-3)
                        {
                            return Err(coded_err(
                                "E303_BBOX_ASSERTION_FAILED",
                                "assert::bbox",
                                format!(
                                    "bounding box [{:.2}, {:.2}, {:.2}] mm exceeds max_size [{:.2}, {:.2}, {:.2}] mm",
                                    sz[0], sz[1], sz[2], max_sz[0], max_sz[1], max_sz[2]
                                ),
                            ));
                        }
                        return Ok(Vec::new());
                    }
                    "assert::dfm_accessible" => {
                        let solid = self.assertion_target_solid(target.as_ref())?;
                        let axes: Vec<[f64; 3]> = if let Some(axes_val) = self.input(&["axes"]) {
                            match axes_val {
                                IrValue::List(items) => items
                                    .iter()
                                    .filter_map(|item| vector(self.literal(item)).ok())
                                    .collect(),
                                single => vector(single).into_iter().collect(),
                            }
                        } else if let Some(raw) = params.get("axes") {
                            serde_json::from_str::<Vec<[f64; 3]>>(raw).unwrap_or_default()
                        } else {
                            Vec::new()
                        };
                        let chk = kernel.check_solid(solid);
                        if !chk.watertight {
                            return Err(coded_err(
                                "E301_NON_WATERTIGHT",
                                "assert::dfm_accessible",
                                "DFM accessibility check failed on non-watertight solid".to_owned(),
                            ));
                        }
                        return match dfm_tool_accessibility(solid, &axes) {
                            DfmAccessibility::Accessible => Ok(Vec::new()),
                            DfmAccessibility::Inaccessible { faces, area_ratio } => {
                                let shown: Vec<&str> =
                                    faces.iter().take(8).map(String::as_str).collect();
                                let more = faces.len().saturating_sub(shown.len());
                                let message = format!(
                                    "{} face(s) ({:.1}% of surface area) are occluded from every declared tool axis: {}{}",
                                    faces.len(),
                                    area_ratio * 100.0,
                                    shown.join(", "),
                                    if more > 0 {
                                        format!(" (+{more} more)")
                                    } else {
                                        String::new()
                                    }
                                );
                                if area_ratio > DFM_MAX_BLOCKED_AREA_RATIO {
                                    Err(coded_err(
                                        "E304_DFM_INACCESSIBLE",
                                        "assert::dfm_accessible",
                                        message,
                                    ))
                                } else {
                                    Ok(vec![NodeErrorDetail {
                                        code: "W_DFM_UNDERCUT_FACES".to_owned(),
                                        operation: Some("assert::dfm_accessible".to_owned()),
                                        native_status: None,
                                        message,
                                    }])
                                }
                            }
                            DfmAccessibility::Skipped(reason) => Ok(vec![NodeErrorDetail {
                                code: "W_DFM_ACCESSIBILITY_SKIPPED".to_owned(),
                                operation: Some("assert::dfm_accessible".to_owned()),
                                native_status: None,
                                message: format!(
                                    "DFM tool-axis accessibility was not verified: {reason}"
                                ),
                            }]),
                        };
                    }
                    "assert::no_interference" => {
                        let min_clearance_mm = self
                            .input(&["min_clearance"])
                            .and_then(|v| length(v).ok())
                            .or_else(|| {
                                params
                                    .get("min_clearance_mm")
                                    .and_then(|s| s.parse::<f64>().ok())
                            })
                            .filter(|v| v.is_finite() && *v >= 0.0);
                        let Some(min_clearance_mm) = min_clearance_mm else {
                            return Err(coded_err(
                                "E103_INVALID_VALUE",
                                "assert::no_interference",
                                "`min_clearance` must be a finite, nonnegative length".to_owned(),
                            ));
                        };
                        let result = (|| {
                            let a = self.interference_operand(kernel, "a")?;
                            let b = self.interference_operand(kernel, "b")?;
                            kernel.check_interference(&a, &b, min_clearance_mm)
                        })();
                        return match result {
                            Ok(None) => Ok(Vec::new()),
                            Ok(Some(violation)) => {
                                let message = match violation {
                                    InterferenceViolation::Overlap { volume_mm3 } => format!(
                                        "common volume {volume_mm3:.9e} mm³ exceeds 1e-4 mm³"
                                    ),
                                    InterferenceViolation::Clearance { distance_mm } => format!(
                                        "minimum distance {distance_mm:.9e} mm is below the required {min_clearance_mm:.9e} mm (tolerance: 1e-4 mm)"
                                    ),
                                };
                                Err(coded_err(
                                    "E506_INTERFERENCE_DETECTED",
                                    "assert::no_interference",
                                    message,
                                ))
                            }
                            Err(KernelError::UnsupportedMixedBoolean) => Err(coded_err(
                                "E507_UNSUPPORTED_MIXED_BOOLEAN",
                                "assert::no_interference",
                                "`assert::no_interference` requires exact solids; meshes and unliftable analytic features are unsupported".to_owned(),
                            )),
                            Err(KernelError::BackendUnavailable) => Err(coded_err(
                                "E504_UNSUPPORTED_IMPORT_FORMAT",
                                "assert::no_interference",
                                "`assert::no_interference` requires an OCCT-enabled build"
                                    .to_owned(),
                            )),
                            Err(err) => {
                                let diag = operation_diagnostic(err, Span::default());
                                Err(coded_err(
                                    &diag.code,
                                    "assert::no_interference",
                                    diag.message,
                                ))
                            }
                        };
                    }
                    "assert::physics" => {
                        return crate::physics_assert::evaluate_physics_assertion(
                            self,
                            kernel,
                            target.as_ref(),
                            params,
                        )
                        .map_err(|detail| {
                            coded_err(&detail.code, "assert::physics", detail.message)
                        });
                    }
                    _ => {}
                }
            }

            // Metadata/contract assertions without a solid target (e.g. `__design_contract`)
            // and declarative L2/L3 design assertions are checked by `cad-runtime`'s verification
            // layer rather than legacy bounding-box ports.
            if target.is_none()
                && self.raw(&["solid", "bbox_min", "bbox_max", "condition"]).is_none()
            {
                let _ = kind;
                return Ok(Vec::new());
            }
            if let Some(target_id) = target {
                let target_snap = self
                    .cache
                    .snapshots
                    .get(&target_id)
                    .ok_or_else(|| format!("missing target node `{target_id}`"))?;
                let solid = target_snap
                    .solid
                    .as_ref()
                    .ok_or("missing effective upstream solid")?;
                let check = check_watertight(kernel, solid)?;
                if let cad_ir::DesignAssertionKind::VolumeBounds { min_mm3, max_mm3 } = kind {
                    if let Some(min) = min_mm3
                        && check.volume_mm3 + 1e-6 < min
                    {
                        return Err(format!(
                            "solid volume {:.3} mm^3 is below minimum {:.3} mm^3",
                            check.volume_mm3, min
                        )
                        .into());
                    }
                    if let Some(max) = max_mm3
                        && check.volume_mm3 - 1e-6 > max
                    {
                        return Err(format!(
                            "solid volume {:.3} mm^3 exceeds maximum {:.3} mm^3",
                            check.volume_mm3, max
                        )
                        .into());
                    }
                }
                return Ok(Vec::new());
            }
        }
        let condition = self.raw(&["condition"]);
        if let Some(condition) = condition {
            let met = match self.literal(condition) {
                IrValue::Bool(value) => *value,
                IrValue::NodeRef { node_id, .. }
                    if self.graph.nodes[&node_id.0].kind == NodeKind::AssertGate =>
                {
                    self.cache.snapshots[node_id].state == NodeState::Valid
                }
                _ => return Err("assert gate requires a boolean condition".into()),
            };
            if !met {
                return Err("assert gate condition is false".into());
            }
        }
        if self.raw(&["solid"]).is_none() && condition.is_some() {
            if self.raw(&["bbox_min", "bbox_max"]).is_none() {
                return Ok(Vec::new());
            }
            return Err("assert gate bounding-box bounds require a solid".into());
        }

        let check = check_watertight(kernel, self.primary_solid()?)?;
        let bounds = (check.bbox_mm.min, check.bbox_mm.max);
        for (port, direction, coordinates) in
            [("bbox_min", 1.0, bounds.0), ("bbox_max", -1.0, bounds.1)]
        {
            if let Some(limit) = self.input(&[port]) {
                let limit = vector(limit)?;
                if coordinates
                    .into_iter()
                    .zip(limit)
                    .any(|(actual, limit)| direction * (actual - limit) < -1e-6)
                {
                    return Err(format!("solid bounding box exceeds `{port}`").into());
                }
            }
        }
        Ok(Vec::new())
    }

    fn assertion_target_solid(&self, target: Option<&NodeId>) -> FeatureResult<&'a SolidShape> {
        if let Some(target_id) = target
            && let Some(snap) = self.cache.snapshots.get(target_id)
            && let Some(solid) = snap.solid.as_ref()
        {
            return Ok(solid);
        }
        self.primary_solid()
    }

    fn interference_operand(
        &self,
        kernel: &dyn GeometryKernel,
        port: &str,
    ) -> Result<Cow<'a, SolidShape>, KernelError> {
        let Some(IrValue::NodeRef { node_id, .. }) = self.raw(&[port]) else {
            return Err(KernelError::OperationFailed(format!(
                "`assert::no_interference` operand `{port}` did not evaluate to a Solid or Component"
            )));
        };
        if let Some(snap) = self.cache.snapshots.get(node_id)
            && let Some(solid) = snap.solid.as_ref()
        {
            return Ok(Cow::Borrowed(solid));
        }
        if let Some(CachedOutput::AssemblyComponent {
            component,
            local_solid,
            extref_payload,
            ..
        }) = self.cache.outputs.get(node_id)
        {
            let solid = local_solid
                .as_ref()
                .or_else(|| match extref_payload {
                    Some(ResolvedExtRefPayload::EagerSolid(s)) => Some(s.as_ref()),
                    _ => None,
                })
                .ok_or_else(|| {
                    KernelError::OperationFailed(format!(
                        "`assert::no_interference` operand `{port}` has no solid geometry"
                    ))
                })?;
            let origin = component.pose.translation_mm;
            let rotation = component.pose.rotation_deg;
            if !origin.iter().chain(rotation.iter()).all(|v| v.is_finite()) {
                return Err(KernelError::OperationFailed(format!(
                    "`assert::no_interference` operand `{port}` has a non-finite placement"
                )));
            }
            return kernel
                .transform(solid, placement(origin, rotation))
                .map(Cow::Owned);
        }
        Err(KernelError::OperationFailed(format!(
            "`assert::no_interference` operand `{port}` did not evaluate to a Solid or Component"
        )))
    }

    fn tag_faces(&self) -> Result<Evaluated, FeatureError> {
        let primary = self
            .primary()
            .ok_or("tag faces requires upstream geometry")?;
        let solid = self.primary_solid()?;
        let mut tagged = solid.clone();
        let mut topology = primary
            .topo_snapshot
            .clone()
            .ok_or("missing upstream topology")?;
        let mut tags = Vec::new();
        match self.input(&["tags", "tag"]) {
            Some(IrValue::List(values)) => {
                for value in values {
                    tags.push(string(self.literal(value))?);
                }
            }
            Some(value) => tags.push(string(value)?),
            None => return Err("missing face tag".into()),
        }
        if tags.is_empty() || tags.iter().any(|tag| tag.trim().is_empty()) {
            return Err("face tags must be nonempty".into());
        }
        let indices = if self.raw(&["faces"]).is_some() {
            self.face_indices("faces", solid)?
        } else {
            (0..solid.faces.len()).collect()
        };
        for index in indices {
            let face_tags = &mut tagged.faces[index].provenance_tags;
            for &tag in &tags {
                if !face_tags.iter().any(|existing| existing == tag) {
                    face_tags.push(tag.to_owned());
                }
            }
            topology.candidates[index]
                .provenance_tags
                .clone_from(face_tags);
        }
        Ok(Evaluated::Solid(tagged, Some(topology)))
    }

    pub(super) fn physics_face_indices(
        &self,
        snapshot: &TopoSnapshot,
        solid: &SolidShape,
        expr: &str,
    ) -> Result<BTreeSet<usize>, String> {
        graph_mech_features::face_indices_for(snapshot, solid, &[expr.to_owned()], false)
            .map_err(|error| error.reason)
    }

    fn face_indices(
        &self,
        port: &str,
        solid: &SolidShape,
    ) -> Result<BTreeSet<usize>, FeatureError> {
        let Some(IrValue::List(selectors)) = self.raw(&[port]) else {
            return Ok(BTreeSet::new());
        };
        let snapshot = self
            .primary()
            .and_then(|upstream| upstream.topo_snapshot.as_ref())
            .ok_or_else(|| FeatureError::from("missing upstream topology"))?;
        let mut exprs = Vec::with_capacity(selectors.len());
        for selector in selectors {
            let IrValue::TopoRefExpr(expr) = self.literal(selector) else {
                let message = format!("unavailable topology reference in `{port}`");
                return Err(FeatureError {
                    reason: message.clone(),
                    detail: Some(NodeErrorDetail {
                        code: "E202_EMPTY_SELECTOR".to_owned(),
                        operation: Some("tag::faces".to_owned()),
                        native_status: None,
                        message,
                    }),
                    sketch: None,
                    recovery_hint: None,
                });
            };
            if expr == "__foreign_solid_selector__" {
                let message =
                    "topology selector does not belong to its target solid".to_owned();
                return Err(FeatureError {
                    reason: message.clone(),
                    detail: Some(NodeErrorDetail {
                        code: "E202_EMPTY_SELECTOR".to_owned(),
                        operation: Some("tag::faces".to_owned()),
                        native_status: None,
                        message,
                    }),
                    sketch: None,
                    recovery_hint: None,
                });
            }
            exprs.push(expr.clone());
        }
        graph_mech_features::face_indices_for(snapshot, solid, &exprs, false)
    }

    fn failed_topo_refs(&self) -> Vec<String> {
        let mut refs = BTreeSet::new();
        for input in self.node.inputs.values() {
            visit_values(input, &mut |value| {
                if let IrValue::TopoRefExpr(reference) = self.literal(value) {
                    refs.insert(reference.clone());
                }
            });
        }
        refs.into_iter().collect()
    }

    pub(super) fn raw(&self, ports: &[&str]) -> Option<&'a IrValue> {
        ports.iter().find_map(|port| self.node.inputs.get(*port))
    }

    pub(super) fn literal(&self, value: &'a IrValue) -> &'a IrValue {
        if let IrValue::NodeRef { node_id, .. } = value {
            let node = &self.graph.nodes[&node_id.0];
            if let NodeKind::ParameterRef { param_id } = &node.kind
                && self.cache.snapshots[node_id].state == NodeState::Valid
            {
                return &self.graph.parameters[&param_id.0].value;
            }
        }
        value
    }

    pub(super) fn input(&self, ports: &[&str]) -> Option<&'a IrValue> {
        self.raw(ports).map(|value| self.literal(value))
    }

    pub(super) fn length(&self, ports: &[&str]) -> FeatureResult<f64> {
        let value = self
            .input(ports)
            .ok_or_else(|| format!("missing `{}`", ports[0]))?;
        length(value).map_err(|error| format!("`{}`: {error}", ports[0]))
    }

    #[cfg(feature = "implicit")]
    fn parse_lattice_resolution(&self) -> FeatureResult<(bool, [usize; 3], bool, bool)> {
        let Some(value) = self.input(&["resolution"]) else {
            return Ok((false, [24; 3], false, false));
        };
        let invalid =
            || "resolution must be a positive integer or three positive integers".to_owned();
        let resolution = match value {
            IrValue::List(values) => {
                let [x, y, z] = values.as_slice() else {
                    return Err(invalid());
                };
                [
                    whole_number(x).ok_or_else(invalid)? as usize,
                    whole_number(y).ok_or_else(invalid)? as usize,
                    whole_number(z).ok_or_else(invalid)? as usize,
                ]
            }
            value => [whole_number(value).ok_or_else(invalid)? as usize; 3],
        };
        let has_zero = resolution.contains(&0);
        let exceeds_max = resolution
            .into_iter()
            .try_fold(1_usize, usize::checked_mul)
            .is_none_or(|cells| cells > MAX_LATTICE_CELLS);
        Ok((true, resolution, has_zero, exceeds_max))
    }

    fn string(&self, ports: &[&str]) -> FeatureResult<&'a str> {
        let value = self
            .input(ports)
            .ok_or_else(|| format!("missing `{}`", ports[0]))?;
        string(value).map_err(|error| format!("`{}`: {error}", ports[0]))
    }

    pub(super) fn node_span(&self) -> Span {
        source_node_span(self.node).unwrap_or_default()
    }

    pub(super) fn origin(&self) -> FeatureResult<[f64; 3]> {
        match self.input(&["origin"]) {
            None => Ok([0.0; 3]),
            Some(IrValue::Vec3(v)) => Ok(*v),
            Some(IrValue::List(values)) => match values.as_slice() {
                [x, y, z] => Ok([
                    length(self.literal(x))?,
                    length(self.literal(y))?,
                    length(self.literal(z))?,
                ]),
                _ => Err("expected three coordinates".into()),
            },
            Some(_) => Err("expected three coordinates".into()),
        }
    }

    fn upstream(&self, value: &IrValue) -> Option<&'a NodeSnapshot> {
        match value {
            IrValue::NodeRef { node_id, .. } => self.cache.get(node_id),
            _ => None,
        }
    }

    fn primary(&self) -> Option<&'a NodeSnapshot> {
        primary_node_value(self.node).and_then(|value| self.upstream(value))
    }

    fn boolean_operand_values(&self) -> Vec<&'a IrValue> {
        let mut values = Vec::new();
        if let Some(base) = self.raw(BOOLEAN_BASE_PORTS) {
            values.push(base);
        }
        for port in ["solids", "tools"] {
            if let Some(IrValue::List(items)) = self.raw(&[port]) {
                values.extend(items);
            }
        }
        if let Some(tool) = self.raw(BOOLEAN_TOOL_PORTS) {
            values.push(tool);
        }
        values
    }

    /// Parents whose faces may survive. A subtract tool is omitted so the bore
    /// wall is created by this step instead of inheriting the drill.
    fn lineage_parents(&self) -> Vec<LineageParent> {
        match self.node.kind {
            NodeKind::BooleanUnion
            | NodeKind::BooleanIntersect
            | NodeKind::ImplicitSmoothBlend => self
                .boolean_operand_values()
                .into_iter()
                .filter_map(|value| self.lineage_parent(value))
                .collect(),
            NodeKind::Extrude | NodeKind::Revolve => self
                .sketch_body_target()
                .and_then(|id| self.lineage_parent_for_node(&id))
                .into_iter()
                .collect(),
            NodeKind::BooleanSubtract
            | NodeKind::Transform
            | NodeKind::Fillet
            | NodeKind::Chamfer
            | NodeKind::Shell
            | NodeKind::Hole
            | NodeKind::PatternLinear
            | NodeKind::PatternPolar
            | NodeKind::Mirror
            | NodeKind::Draft
            | NodeKind::DirectFaceEdit
            | NodeKind::StdLibCall
            | NodeKind::SheetMetalEdgeFlange
            | NodeKind::SheetMetalCurl => self.primary_lineage_parent().into_iter().collect(),
            _ => Vec::new(),
        }
    }

    fn sketch_body_target(&self) -> Option<NodeId> {
        let (operation, target) = match self.node.try_feature_spec().ok()? {
            FeatureSpec::Extrude { operation, target, .. }
            | FeatureSpec::Revolve { operation, target, .. } => (operation, target),
            _ => return None,
        };
        match operation {
            FeatureBodyOp::Join | FeatureBodyOp::Cut | FeatureBodyOp::Intersect => target,
            FeatureBodyOp::NewBody => None,
        }
    }

    fn primary_lineage_parent(&self) -> Option<LineageParent> {
        primary_node_value(self.node).and_then(|value| self.lineage_parent(value))
    }

    fn lineage_parent(&self, value: &IrValue) -> Option<LineageParent> {
        let IrValue::NodeRef { node_id, .. } = value else {
            return None;
        };
        self.lineage_parent_for_node(node_id)
    }

    fn lineage_parent_for_node(&self, node_id: &NodeId) -> Option<LineageParent> {
        let snap = self.cache.get(node_id)?;
        let solid = snap.solid.as_ref()?;
        let snapshot = snap
            .topo_snapshot
            .clone()
            .unwrap_or_else(|| snapshot_topology_from_solid(node_id, solid));
        Some(LineageParent {
            snapshot,
            faces: face_samples(&solid.faces),
            edges: edge_samples(&solid.edges),
        })
    }

    fn propagate_output_topology(
        &self,
        kernel: &dyn GeometryKernel,
        solid: &SolidShape,
    ) -> TopoSnapshot {
        let parents = self.lineage_parents();
        let fresh_slots = if parents.is_empty() {
            FreshSlotStyle::KernelOrder
        } else {
            FreshSlotStyle::Geometric
        };
        let history = self.output_face_history(kernel, solid, &parents);
        propagate_lineage_with_history(
            &self.node.id.0,
            &parents,
            &face_samples(&solid.faces),
            &edge_samples(&solid.edges),
            &EvolutionOptions {
                tolerances: EvolutionTolerances::default(),
                fresh_slots,
            },
            history.as_ref(),
        )
    }

    fn output_face_history(
        &self,
        kernel: &dyn GeometryKernel,
        solid: &SolidShape,
        parents: &[LineageParent],
    ) -> Option<KernelHistoryMapping> {
        // Folded Boolean operations can report history for an intermediate accumulator.
        if matches!(
            self.node.kind,
            NodeKind::BooleanUnion | NodeKind::BooleanIntersect | NodeKind::ImplicitSmoothBlend
        ) && parents.len() != 2
        {
            return None;
        }
        let base_count = parents.first()?.faces.len();
        let base = match self.node.kind {
            NodeKind::Extrude | NodeKind::Revolve => self.cache.get(&self.sketch_body_target()?),
            _ => self.primary(),
        }?
        .solid
        .as_ref()?;
        if let (KernelPayload::Occt(base), KernelPayload::Occt(output)) =
            (&base.payload, &solid.payload)
            && std::sync::Arc::ptr_eq(base, output)
        {
            // A no-op can return the input shape and its earlier history unchanged.
            return None;
        }
        let raw = kernel.last_operation_history(solid)?;
        if raw.parent_face_count != base_count || raw.child_face_count != solid.faces.len() {
            return None;
        }
        // The bridge reports only the first operand. Tool faces never enter this map.
        let parent = |entity_index| {
            (entity_index < base_count).then_some(ParentEntityRef {
                parent_index: 0,
                entity_index,
            })
        };
        let descendants = |links: Vec<(usize, Vec<usize>)>| {
            links
                .into_iter()
                .filter_map(|(from, mut children)| {
                    children.retain(|&child| child < raw.child_face_count);
                    Some((parent(from)?, children)).filter(|(_, children)| !children.is_empty())
                })
                .collect()
        };
        Some(KernelHistoryMapping {
            parent_face_counts: parents.iter().map(|parent| parent.faces.len()).collect(),
            child_face_count: raw.child_face_count,
            survived: raw
                .survived
                .into_iter()
                .filter_map(|(from, to)| (to < raw.child_face_count).then_some((parent(from)?, to)))
                .collect(),
            modified: descendants(raw.modified),
            generated: descendants(raw.generated),
            deleted: raw.deleted.into_iter().filter_map(parent).collect(),
        })
    }

    fn primary_solid(&self) -> FeatureResult<&'a SolidShape> {
        self.primary()
            .and_then(|snapshot| snapshot.solid.as_ref())
            .ok_or_else(|| "missing effective upstream solid".into())
    }
}

#[allow(clippy::large_enum_variant)]
enum Evaluated {
    PassThrough,
    PassThroughWithWarnings(Vec<NodeErrorDetail>),
    Solid(SolidShape, Option<TopoSnapshot>),
    SolidWithWarnings(SolidShape, Option<TopoSnapshot>, Vec<NodeErrorDetail>),
    SheetMetal(SolidShape, Option<TopoSnapshot>, SheetMetalBodyState),
    Track(CachedOutput),
}

fn std_fastener_through_diameter(
    standard: &cad_ir::FastenerHoleStandard,
    designation: &str,
    clearance_class: Option<&str>,
) -> Option<f64> {
    let class = match clearance_class
        .unwrap_or("normal")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "" | "normal" | "medium" | "h13" => cad_stdlib::ClearanceClass::Normal,
        "close" | "fine" | "h12" => cad_stdlib::ClearanceClass::Close,
        "loose" | "coarse" | "h14" => cad_stdlib::ClearanceClass::Loose,
        _ => return None,
    };
    match standard {
        cad_ir::FastenerHoleStandard::Iso4762Counterbore
        | cad_ir::FastenerHoleStandard::MetricClearance => cad_stdlib::lookup_iso4762_cbore(designation)
            .ok()
            .map(|row| row.clearance_mm(class)),
        cad_ir::FastenerHoleStandard::Iso10642Countersink => {
            if clearance_class.is_some() {
                cad_stdlib::lookup_iso4762_cbore(designation)
                    .ok()
                    .map(|row| row.clearance_mm(class))
            } else {
                cad_stdlib::lookup_iso10642_csink(designation)
                    .ok()
                    .map(|row| row.clearance_normal_mm)
            }
        }
        cad_ir::FastenerHoleStandard::MetricTapDrill => {
            cad_stdlib::lookup_metric_tap_drill(designation).ok()
        }
    }
}

#[cfg(any(feature = "implicit", feature = "subd"))]
fn whole_number(value: &IrValue) -> Option<u32> {
    match value {
        IrValue::Int(value) => u32::try_from(*value).ok(),
        IrValue::Scalar(value)
            if (0.0..=f64::from(u32::MAX)).contains(value) && value.fract() == 0.0 =>
        {
            Some(*value as u32)
        }
        _ => None,
    }
}

#[cfg(feature = "subd")]
fn quad_grid_surface_spec(
    mesh: &SubDMesh,
    faces: &[Vec<u32>],
    thickness_mm: f64,
) -> FeatureResult<QuadGridSurfaceSpec> {
    if faces.is_empty() {
        return Err("SubD mesh contains no faces".into());
    }
    if faces.iter().any(|face| face.len() != 4) {
        return Err("SubD-to-NURBS requires an all-quad mesh".into());
    }

    let mut edges = BTreeMap::<(u32, u32), Vec<(usize, usize)>>::new();
    for (face_index, face) in faces.iter().enumerate() {
        for edge_index in 0..4 {
            let a = face[edge_index];
            let b = face[(edge_index + 1) % 4];
            edges
                .entry((a.min(b), a.max(b)))
                .or_default()
                .push((face_index, edge_index));
        }
    }
    if edges.values().any(|incidences| incidences.len() > 2) {
        return Err("SubD mesh contains a non-manifold edge".into());
    }

    type Coord = (i32, i32);
    let mut face_coords = vec![None::<[Coord; 4]>; faces.len()];
    let mut vertex_coords = BTreeMap::<u32, Coord>::new();
    let mut pending = vec![0usize];
    face_coords[0] = Some([(0, 0), (1, 0), (1, 1), (0, 1)]);

    while let Some(face_index) = pending.pop() {
        let coords = face_coords[face_index].expect("assigned face coordinate");
        let face = &faces[face_index];
        for corner in 0..4 {
            let vertex = face[corner];
            if (vertex as usize) >= mesh.vertices.len() {
                return Err("SubD face references a vertex outside the mesh".into());
            }
            if let Some(previous) = vertex_coords.insert(vertex, coords[corner])
                && previous != coords[corner]
            {
                return Err("SubD mesh cannot be embedded in a regular quad grid".into());
            }
        }

        for edge_index in 0..4 {
            let a = face[edge_index];
            let b = face[(edge_index + 1) % 4];
            let Some(incidences) = edges.get(&(a.min(b), a.max(b))) else {
                continue;
            };
            let Some(&(neighbor_index, _neighbor_edge)) =
                incidences.iter().find(|&&(index, _)| index != face_index)
            else {
                continue;
            };
            if face_coords[neighbor_index].is_some() {
                continue;
            }

            let mut neighbor = [(0, 0); 4];
            let neighbor_face = &faces[neighbor_index];
            let Some(a_slot) = neighbor_face.iter().position(|vertex| *vertex == a) else {
                return Err("SubD edge connectivity is inconsistent".into());
            };
            let Some(b_slot) = neighbor_face.iter().position(|vertex| *vertex == b) else {
                return Err("SubD edge connectivity is inconsistent".into());
            };
            let source_a = coords[edge_index];
            let source_b = coords[(edge_index + 1) % 4];
            let delta = (source_b.0 - source_a.0, source_b.1 - source_a.1);
            let outward = (delta.1, -delta.0);
            let next = |slot: usize| (slot + 1) % 4;
            let previous = |slot: usize| (slot + 3) % 4;

            neighbor[a_slot] = source_a;
            neighbor[b_slot] = source_b;
            if next(a_slot) == b_slot {
                let offset = (-outward.0, -outward.1);
                neighbor[next(b_slot)] = (source_b.0 + offset.0, source_b.1 + offset.1);
                neighbor[previous(a_slot)] = (source_a.0 + offset.0, source_a.1 + offset.1);
            } else if next(b_slot) == a_slot {
                let offset = outward;
                neighbor[next(a_slot)] = (source_a.0 + offset.0, source_a.1 + offset.1);
                neighbor[previous(b_slot)] = (source_b.0 + offset.0, source_b.1 + offset.1);
            } else {
                return Err("SubD adjacent faces do not share a complete edge".into());
            }
            face_coords[neighbor_index] = Some(neighbor);
            pending.push(neighbor_index);
        }
    }

    if face_coords.iter().any(Option::is_none) {
        return Err("SubD quad faces are disconnected".into());
    }
    let mut grid_vertices = BTreeMap::<Coord, u32>::new();
    let mut grid_cells = BTreeSet::<Coord>::new();
    for (face, coords) in faces.iter().zip(face_coords) {
        let coords = coords.expect("checked above");
        let min_face_u = coords.iter().map(|coord| coord.0).min().unwrap_or(0);
        let max_face_u = coords.iter().map(|coord| coord.0).max().unwrap_or(0);
        let min_face_v = coords.iter().map(|coord| coord.1).min().unwrap_or(0);
        let max_face_v = coords.iter().map(|coord| coord.1).max().unwrap_or(0);
        if max_face_u - min_face_u != 1 || max_face_v - min_face_v != 1 {
            return Err("SubD face is not a regular unit quad".into());
        }
        if !grid_cells.insert((min_face_u, min_face_v)) {
            return Err("SubD faces overlap in the regular quad grid".into());
        }
        for corner in 0..4 {
            if let Some(previous) = grid_vertices.insert(coords[corner], face[corner])
                && previous != face[corner]
            {
                return Err("SubD faces overlap in the regular quad grid".into());
            }
        }
    }
    let min_u = grid_vertices.keys().map(|coord| coord.0).min().unwrap_or(0);
    let max_u = grid_vertices.keys().map(|coord| coord.0).max().unwrap_or(0);
    let min_v = grid_vertices.keys().map(|coord| coord.1).min().unwrap_or(0);
    let max_v = grid_vertices.keys().map(|coord| coord.1).max().unwrap_or(0);
    let nu = usize::try_from(max_u - min_u + 1).map_err(|_| "invalid grid width")?;
    let nv = usize::try_from(max_v - min_v + 1).map_err(|_| "invalid grid height")?;
    let expected_vertices = nu.checked_mul(nv).ok_or("grid dimensions overflow")?;
    if expected_vertices != grid_vertices.len() {
        return Err("SubD faces do not form a complete regular grid".into());
    }
    let expected_cells = (nu - 1)
        .checked_mul(nv - 1)
        .ok_or("grid cell count overflow")?;
    if expected_cells != grid_cells.len() {
        return Err("SubD faces do not form a complete regular grid".into());
    }
    let mut xyz_grid = Vec::with_capacity(expected_vertices);
    for u in min_u..=max_u {
        for v in min_v..=max_v {
            let vertex = grid_vertices
                .get(&(u, v))
                .ok_or("SubD faces do not form a complete regular grid")?;
            xyz_grid.push(mesh.vertices[*vertex as usize]);
        }
    }
    Ok(QuadGridSurfaceSpec {
        nu,
        nv,
        xyz_grid,
        thickness_mm,
    })
}

fn visit_values<'a>(value: &'a IrValue, visit: &mut impl FnMut(&'a IrValue)) {
    visit(value);
    match value {
        IrValue::List(values) => values.iter().for_each(|value| visit_values(value, visit)),
        IrValue::Map(values) => values.values().for_each(|value| visit_values(value, visit)),
        _ => {}
    }
}

fn visit_values_with_ext_refs<'a>(
    graph: &'a CanonicalGraph,
    value: &'a IrValue,
    visit: &mut impl FnMut(&'a IrValue),
) {
    let mut visited_ext = BTreeSet::new();
    fn walk<'a>(
        graph: &'a CanonicalGraph,
        value: &'a IrValue,
        visited_ext: &mut BTreeSet<&'a str>,
        visit: &mut impl FnMut(&'a IrValue),
    ) {
        visit(value);
        match value {
            IrValue::ExternalRef(ref_id) => {
                if visited_ext.insert(ref_id.0.as_str())
                    && let Some(def) = graph.external_refs.get(&ref_id.0)
                {
                    for ov in def.overrides.values() {
                        walk(graph, ov, visited_ext, visit);
                    }
                }
            }
            IrValue::List(values) => {
                for item in values {
                    walk(graph, item, visited_ext, visit);
                }
            }
            IrValue::Map(values) => {
                for item in values.values() {
                    walk(graph, item, visited_ext, visit);
                }
            }
            _ => {}
        }
    }
    walk(graph, value, &mut visited_ext, visit);
}

fn length(value: &IrValue) -> FeatureResult<f64> {
    match value {
        IrValue::Quantity(quantity) if quantity.ir_type() == IrType::Length => {
            Ok(quantity.canonical_value())
        }
        IrValue::Scalar(value) => Ok(*value),
        IrValue::Int(value) => Ok(*value as f64),
        _ => Err("expected a length".into()),
    }
}

fn vector(value: &IrValue) -> FeatureResult<[f64; 3]> {
    match value {
        IrValue::Vec3(value) => Ok(*value),
        IrValue::List(values) => match values.as_slice() {
            [x, y, z] => Ok([length(x)?, length(y)?, length(z)?]),
            _ => Err("expected three coordinates".into()),
        },
        _ => Err("expected three coordinates".into()),
    }
}

fn string(value: &IrValue) -> FeatureResult<&str> {
    match value {
        IrValue::String(value) => Ok(value),
        _ => Err("expected a string".into()),
    }
}

fn positive(value: f64, label: &str) -> FeatureResult<f64> {
    if value.is_finite() && value > 0.0 {
        Ok(value)
    } else {
        Err(format!("{label} must be finite and positive"))
    }
}

fn import_has_faces(
    solid: &SolidShape,
    kernel: &dyn GeometryKernel,
    skip_tessellation: bool,
) -> bool {
    !solid.faces.is_empty()
        || (skip_tessellation
            && matches!(solid.payload, KernelPayload::Occt(_))
            && kernel.check_solid(solid).face_count != 0)
}

fn valid_bbox(bounds: BBox3) -> bool {
    bounds.min.into_iter().zip(bounds.max).all(|(min, max)| {
        min.is_finite() && max.is_finite() && (max - min).is_finite() && max > min
    })
}

fn validate_l1_report(solid: &SolidShape, check: &CheckReport) -> Result<(), String> {
    if solid.faces.is_empty()
        && !(matches!(solid.payload, KernelPayload::Occt(_)) && check.face_count > 0)
    {
        return Err("solid has zero B-Rep faces".to_owned());
    }
    if !valid_bbox(check.bbox_mm) {
        return Err("solid has an invalid bounding box".to_owned());
    }
    if !check.watertight || check.open_edge_count > 0 {
        let detail = if check.issues.is_empty() {
            format!(
                "watertight={} open_edges={}",
                check.watertight, check.open_edge_count
            )
        } else {
            check.issues.join("; ")
        };
        return Err(format!("solid is not watertight: {detail}"));
    }
    Ok(())
}

pub(super) fn check_watertight(
    kernel: &dyn GeometryKernel,
    solid: &SolidShape,
) -> FeatureResult<CheckReport> {
    let check = kernel.check_solid(solid);
    validate_l1_report(solid, &check)?;
    Ok(check)
}

fn resolve_import_asset_format(
    explicit_format: Option<&str>,
    source_name: Option<&str>,
    bytes: &[u8],
) -> FeatureResult<ImportFormat> {
    if let Some(raw) = explicit_format {
        return match raw.trim().to_ascii_lowercase().as_str() {
            "step" | "stp" => Ok(ImportFormat::Step),
            "brep" => Ok(ImportFormat::Brep),
            "iges" | "igs" => Ok(ImportFormat::Iges),
            "stl" => Ok(ImportFormat::Stl),
            "3mf" => Ok(ImportFormat::ThreeMf),
            "obj" => Ok(ImportFormat::Obj),
            "gltf" | "glb" => Ok(ImportFormat::Gltf),
            other => Err(format!("unsupported import asset format `{other}`")),
        };
    }
    if let Some(name) = source_name
        && let Some(fmt) = ImportFormat::from_path(name)
    {
        return Ok(fmt);
    }
    if bytes.starts_with(b"ISO-10303-21;") {
        return Ok(ImportFormat::Step);
    }
    if bytes.starts_with(b"glTF") {
        return Ok(ImportFormat::Gltf);
    }
    if bytes.starts_with(b"PK\x03\x04") {
        return Ok(ImportFormat::ThreeMf);
    }
    Err("cannot determine import asset format; specify `format` or `source_file`".into())
}
