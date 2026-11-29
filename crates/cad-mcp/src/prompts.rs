//! Built-in workflows for external CAD agents.

use serde_json::{Value, json};

use crate::error::GatewayError;

struct Prompt {
    name: &'static str,
    description: &'static str,
    text: &'static str,
}

const PROMPTS: &[Prompt] = &[
    Prompt {
        name: "create_parametric_part",
        description: "Build and verify a parametric part from the user's requirements.",
        text: "Read cad_session_context for the current revision and design contract. \
            Confirm any missing dimensions, units, or material before modeling. Read \
            aicad://schema/semantic-commands and the relevant feature examples; use aicad://stdlib/ \
            resources for standard dimensions. Put editable dimensions into named parameters. \
            Use cad_apply_commands with the current expected_revision, an external_agent actor, \
            and branch_policy set to preview. Pass the returned branch in cad_verify_and_render's \
            branches list. Report PASS, FAIL, and UNKNOWN separately, and use cad_branch_control \
            to request review of that branch before committing.",
    },
    Prompt {
        name: "point_and_prompt_edit",
        description: "Make a focused edit on selected geometry without changing unrelated features.",
        text: "Read cad_session_context for the viewport selection and current revision. If the \
            target is missing or ambiguous, ask the user to clarify; do not guess. Use \
            cad_inspect_and_slice for a focused slice around the selected features and \
            cad_query_geometry to resolve or measure geometry. Read the relevant command example \
            under aicad://schema/feature/. Use cad_apply_commands on a preview branch. For a \
            literal feature input use set_feature_input; for a parameter-bound input use \
            upsert_parameter instead. Check the diff with cad_branch_control and verify the \
            returned branch with cad_verify_and_render before requesting review.",
    },
    Prompt {
        name: "verify_and_repair",
        description: "Diagnose a CAD verification failure and check a narrowly scoped repair.",
        text: "Read cad_session_context, then run cad_verify_and_render. Distinguish failed \
            checks from UNKNOWN checks that did not run or could not be established. Treat \
            rendered images as visual aids, not verification verdicts. Read \
            aicad://diagnostics/catalog and use cad_inspect_and_slice or cad_query_geometry to \
            localize the failure. If a repair is needed, apply the smallest supported change \
            using cad_apply_commands on a preview branch with the current expected_revision. \
            Run cad_verify_and_render on the returned branch with the same profile, compare \
            reports, and use cad_branch_control to request review. Report any remaining failure \
            or uncertainty.",
    },
];

pub fn list_prompts() -> Value {
    let prompts: Vec<_> = PROMPTS
        .iter()
        .map(|prompt| json!({ "name": prompt.name, "description": prompt.description }))
        .collect();
    json!({ "prompts": prompts })
}

pub fn get_prompt(params: &Value) -> Result<Value, GatewayError> {
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .ok_or_else(|| GatewayError::invalid("prompts/get requires name"))?;
    let prompt = PROMPTS
        .iter()
        .find(|prompt| prompt.name == name)
        .ok_or_else(|| GatewayError::invalid("unknown prompt; see prompts/list"))?;
    if let Some(arguments) = params.get("arguments")
        && !arguments
            .as_object()
            .is_some_and(|arguments| arguments.values().all(Value::is_string))
    {
        return Err(GatewayError::invalid(
            "prompt arguments must be an object with string values",
        ));
    }
    Ok(json!({
        "description": prompt.description,
        "messages": [{
            "role": "user",
            "content": { "type": "text", "text": prompt.text },
        }],
    }))
}
