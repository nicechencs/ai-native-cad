use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::urdf_archive::encode_urdf_archive;
use anyhow::{Context, Result, ensure};
use cad_container::{AicadProject, SqliteContainer, StorageKind, detect_storage_kind};
use cad_evaluator::{
    EvaluationOutput, FsAssetResolver, GraphEvaluator, PreloadedExternalRefs, ProjectEvalInput,
};
use cad_kernel_occt::{GeometryKernel, SolidShape};
use cad_mesh_io::{Mesh, SimJointKind, SimJointSpec, SimLinkSpec, SimRobotSpec};

pub(crate) fn evaluate_project(
    path: &Path,
    workspace: &Path,
    kernel: &dyn GeometryKernel,
) -> Result<EvaluationOutput> {
    let started = std::time::Instant::now();
    let (graph, blobs, external_refs) =
        if detect_storage_kind(path)? == StorageKind::SqliteContainer {
            let mut container = SqliteContainer::open(path)?;
            let snapshot = container.load_project_snapshot(None)?;
            let refs = PreloadedExternalRefs::preload_from_sqlite(&container, &snapshot.graph)?;
            (snapshot.graph, snapshot.blobs, Some(refs))
        } else {
            let project = AicadProject::load_any(path)?;
            (project.graph, project.blobs, None)
        };
    let resolver = FsAssetResolver::new(workspace.to_path_buf())?;
    let report = GraphEvaluator::with_resolver(kernel, &resolver).evaluate_project_input(
        &ProjectEvalInput {
            graph: &graph,
            blobs: &blobs,
            parent_container: Some(path),
            workspace_root: Some(workspace),
            external_refs: external_refs.as_ref(),
        },
    )?;
    Ok(cad_evaluator::graph_report_to_evaluation_output(
        &graph,
        report,
        kernel,
        started.elapsed().as_secs_f64() * 1000.0,
    ))
}

pub(crate) struct StageDir(pub(crate) PathBuf);

impl StageDir {
    pub(crate) fn in_directory(parent: &Path) -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        fs::create_dir_all(parent)?;
        loop {
            let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = parent.join(format!(
                ".aicad-cli-export-{}-{sequence}",
                std::process::id()
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(err),
            }
        }
    }
}

impl Drop for StageDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn publish(path: &Path, bytes: &[u8]) -> Result<u64> {
    cad_runtime::write_file_atomic(&std::path::absolute(path)?, bytes)?;
    Ok(bytes.len() as u64)
}

pub(crate) fn write_iges(
    kernel: &dyn GeometryKernel,
    solid: &SolidShape,
    path: &Path,
) -> Result<u64> {
    let stage = StageDir::in_directory(crate::file_parent(path))?;
    let staged = stage.0.join("artifact.igs");
    kernel.try_export_iges(solid, &staged)?;
    let bytes = fs::read(staged)?;
    ensure!(
        !bytes.is_empty(),
        "IGES exporter produced an empty artifact"
    );
    publish(path, &bytes)
}

pub(crate) fn simulation_robot(
    eval: &EvaluationOutput,
    kernel: &dyn GeometryKernel,
) -> Result<SimRobotSpec> {
    let density = cad_stdlib::lookup_material("Steel-45")?.density_kg_m3;
    let link = |name: String, solid: &SolidShape| -> Result<SimLinkSpec> {
        let mut mesh = Mesh::default();
        for (index, face) in solid.faces.iter().enumerate() {
            crate::project::append_face_mesh(&mut mesh, face, index)?;
        }
        mesh.weld_vertices(1e-6);
        mesh.strip_degenerate_triangles();
        Ok(SimLinkSpec {
            name,
            mesh,
            density_kg_m3: density,
            color_rgba: None,
            mesh_filename: None,
            inertial_override: None,
        })
    };
    let mut robot = SimRobotSpec {
        name: eval.part_name.clone(),
        links: Vec::new(),
        joints: Vec::new(),
    };
    if eval.is_assembly {
        for component in &eval.solid.components {
            let solid = eval.placed_component_with_kernel(component, kernel)?;
            robot
                .links
                .push(link(component.component_id.clone(), &solid)?);
        }
        if let Some(root) = robot.links.first() {
            // Component meshes are already world-placed. A fixed joint at the shared
            // origin preserves that placement in both simulation file formats.
            for (index, child) in robot.links.iter().enumerate().skip(1) {
                robot.joints.push(SimJointSpec {
                    name: format!("fixed_{index}"),
                    kind: SimJointKind::Fixed,
                    parent_link: root.name.clone(),
                    child_link: child.name.clone(),
                    origin_xyz_m: [0.0; 3],
                    origin_rpy_rad: [0.0; 3],
                });
            }
        }
    } else {
        robot.links.push(link(eval.part_name.clone(), &eval.solid)?);
    }
    Ok(robot)
}

pub(crate) type SimulationWriter = fn(&mut SimRobotSpec, &Path) -> Result<u64>;

pub(crate) fn write_usda(robot: &mut SimRobotSpec, path: &Path) -> Result<u64> {
    let stage = StageDir::in_directory(crate::file_parent(path))?;
    let staged = stage.0.join("artifact.usda");
    cad_mesh_io::write_usda_file(&staged, robot)?;
    publish(path, &fs::read(staged)?)
}

pub(crate) fn write_urdf_zip(robot: &mut SimRobotSpec, path: &Path) -> Result<u64> {
    let stage = StageDir::in_directory(crate::file_parent(path))?;
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .context("URDF ZIP output requires a UTF-8 filename")?;
    let stem = stem.strip_suffix(".urdf").unwrap_or(stem);
    let previous_name = std::mem::replace(&mut robot.name, stem.to_owned());
    let xml = cad_mesh_io::write_urdf_package(&stage.0, robot);
    robot.name = previous_name;
    let generated = xml?;
    let xml = stage.0.join(format!("{stem}.urdf"));
    if generated != xml {
        fs::rename(generated, &xml)?;
    }
    let mut meshes = fs::read_dir(stage.0.join("meshes"))?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<io::Result<Vec<_>>>()?;
    meshes.sort_unstable();
    let entries = std::iter::once(xml)
        .chain(meshes)
        .map(|source| {
            source
                .strip_prefix(&stage.0)
                .map(|name| name.to_string_lossy().replace('\\', "/"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    publish(
        path,
        &encode_urdf_archive(&stage.0, entries.iter().map(String::as_str))?,
    )
}
