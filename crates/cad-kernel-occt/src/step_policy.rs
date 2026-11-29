use crate::{GeometryKernel, KernelPayload, SolidShape};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepExportPolicy {
    RequireAuthoritative,
    AllowNonAuthoritativePreview,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepExportOutcome {
    pub step_text: String,
    pub authoritative: bool,
    pub kernel_backend: String,
    pub pmi_entity_count: usize,
    pub message: String,
}

pub const NON_AUTHORITATIVE_STEP_REJECT_MESSAGE: &str =
    "当前为解析预览内核，不能将结果作为权威 STEP AP242 导出。若仅需非权威预览 STEP，请在界面确认后再导出。";

pub fn is_authoritative_step_solid(kernel: &dyn GeometryKernel, solid: &SolidShape) -> bool {
    if !kernel.supports_authoritative_delivery()
        || !solid.exact_brep
        || matches!(solid.payload, KernelPayload::TriMesh)
    {
        return false;
    }
    #[cfg(feature = "occt-ffi")]
    if kernel.kernel_metadata().provider == crate::KernelProviderKind::Occt {
        return match &solid.payload {
            KernelPayload::Occt(handle) => handle.is_watertight(),
            KernelPayload::Analytic => {
                crate::occt_ffi::is_native_group(&solid.csg) && kernel.check_solid(solid).watertight
            }
            KernelPayload::TriMesh => false,
        };
    }
    true
}

pub fn check_step_export_policy(
    kernel: &dyn GeometryKernel,
    solid: &SolidShape,
    policy: StepExportPolicy,
) -> Result<bool, String> {
    let authoritative = is_authoritative_step_solid(kernel, solid);
    if policy == StepExportPolicy::RequireAuthoritative && !authoritative {
        return Err(NON_AUTHORITATIVE_STEP_REJECT_MESSAGE.to_owned());
    }
    Ok(authoritative)
}

pub fn export_step_with_policy(
    kernel: &dyn GeometryKernel,
    solid: &SolidShape,
    part_name: &str,
    include_pmi: bool,
    policy: StepExportPolicy,
) -> Result<StepExportOutcome, String> {
    let authoritative = check_step_export_policy(kernel, solid, policy)?;
    let stripped_solid;
    let export_solid = if include_pmi {
        solid
    } else {
        stripped_solid = {
            let mut cloned = solid.clone();
            cloned.pmi.clear();
            cloned
        };
        &stripped_solid
    };
    let step_text = kernel.export_step(export_solid)?;
    let pmi_entity_count = if kernel.kernel_metadata().provider == crate::KernelProviderKind::Occt
    {
        count_emitted_occt_pmi_entities(&step_text)
    } else {
        export_solid.pmi.len()
    };
    let message = if authoritative {
        format!(
            "Exported STEP AP242 for {part_name} ({} bytes, {pmi_entity_count} PMI entities)",
            step_text.len()
        )
    } else {
        format!(
            "已导出非权威预览 STEP（{part_name}，{} 字节）。该文件不是精确 OCCT B-Rep。",
            step_text.len()
        )
    };
    Ok(StepExportOutcome {
        step_text,
        authoritative,
        kernel_backend: kernel.backend_name().to_owned(),
        pmi_entity_count,
        message,
    })
}

fn has_step_entity(rhs: &str, entity: &str) -> bool {
    let mut rest = rhs;
    while let Some(pos) = rest.find(entity) {
        let before = pos
            .checked_sub(1)
            .and_then(|idx| rest.as_bytes().get(idx).copied());
        let after = rest.as_bytes().get(pos + entity.len()).copied();
        let boundary_before = before.is_none_or(|b| !b.is_ascii_alphanumeric() && b != b'_');
        let boundary_after = after == Some(b'(') || after == Some(b' ') || after == Some(b'\t');
        if boundary_before && boundary_after {
            return true;
        }
        rest = &rest[pos + entity.len()..];
    }
    false
}

fn has_semantic_tolerance_entity(rhs: &str) -> bool {
    const TOLERANCE_ENTITIES: &[&str] = &[
        "GEOMETRIC_TOLERANCE",
        "FLATNESS_TOLERANCE",
        "PERPENDICULARITY_TOLERANCE",
        "PARALLELISM_TOLERANCE",
        "CYLINDRICITY_TOLERANCE",
        "ROUNDNESS_TOLERANCE",
        "STRAIGHTNESS_TOLERANCE",
        "POSITION_TOLERANCE",
        "CONCENTRICITY_TOLERANCE",
        "COAXIALITY_TOLERANCE",
        "ANGULARITY_TOLERANCE",
        "CIRCULAR_RUNOUT_TOLERANCE",
        "TOTAL_RUNOUT_TOLERANCE",
        "SURFACE_PROFILE_TOLERANCE",
        "LINE_PROFILE_TOLERANCE",
        "SYMMETRY_TOLERANCE",
    ];
    TOLERANCE_ENTITIES
        .iter()
        .any(|entity| has_step_entity(rhs, entity))
}

fn count_emitted_occt_pmi_entities(step_text: &str) -> usize {
    if !step_text.contains("TOLERANCE")
        && !step_text.contains("DATUM")
        && !step_text.contains("DIMENSIONAL_SIZE")
        && !step_text.contains("DIMENSIONAL_LOCATION")
    {
        return 0;
    }
    step_text
        .lines()
        .filter(|line| {
            let trimmed = line.trim_start();
            if !trimmed.starts_with('#') {
                return false;
            }
            let Some((_, rhs)) = trimmed.split_once('=') else {
                return false;
            };
            has_semantic_tolerance_entity(rhs)
                || has_step_entity(rhs, "DATUM")
                || has_step_entity(rhs, "DIMENSIONAL_SIZE")
                || has_step_entity(rhs, "DIMENSIONAL_LOCATION")
        })
        .count()
}
