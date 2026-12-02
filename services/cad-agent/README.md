# `cad-agent` — L4 Multi-Agent CAD Orchestration Service

[Documentation / 文档](../../docs/en/agent-and-mcp-guide.md) | [中文指南](../../docs/zh/agent-and-mcp-guide.md)

Independent Python 3.12+ service implementing the **Semantic CAD Runtime** orchestration and **Best-of-N / GRPO** candidate branch exploration for AI-Native CAD:

1. **`LLMSemanticPlanner` + `stdlib_digest`**: Translates a `DesignContract` and Point-and-Prompt viewport selections into validated `SemanticCommand` batches with on-demand fastener, bearing, ISO 286, and `schemas/materials.json` digests.
2. **`EngineeringSemanticAgent` + `RuntimeToolClient`**: Drives `cad-cli session / api / query / verify` on isolated SQLite preview branches (`agent/...`), enforces local edit boundaries (`editable_node_ids` & `allowed_parameters`), supports `--context-asset` external mating via `v2_context_adapter.py`, and records zero-trust L0–L4 tri-state verdicts (`PASS` / `FAIL` / `UNKNOWN`).
3. **`BranchPatchExplorer` + `grpo_dataset_pipeline`**: Runs Best-of-N candidate rollouts on lightweight SQLite branches (`ai/<session_label>/cand-...` in CLI, defaulting to `ai/session/cand-...`, or `ai/cand-...` in `SemanticRolloutConfig`), scores every candidate against real L0–L4 verification reports, activates the best passing branch (or rolls back cleanly to `main`), and exports group-relative JSONL datasets.
4. **`SpecParserAgent` & `VisualGeometricCritic`**: Structured contract parsing with bounded repair and deterministic L0–L3 geometry gates plus advisory offscreen VLM semantic masks.

> LLM generation and editing require a configured LLM provider (`OPENAI_API_KEY` or `GEMINI_API_KEY`), or `--provider deterministic` for offline runs.

## Zero-Dependency Core & Optional `[pdf]` Extra

All core production modules (`semantic_agent.py`, `llm_semantic_planner.py`, `branch_explorer.py`, `grpo_dataset_pipeline.py`, `runtime_client.py`, `daemon_client.py`, `llm.py`) use the **Python 3.12+ standard library only**. 2D PDF drawing ingestion (`drawing_pdf.py`, `multiview_drawing.py`) and multi-view silhouette verification (`multiview_verify.py`) use the optional `[pdf]` extra (`pymupdf>=1.24.0`, `pillow>=10.0.0`, install via `pip install -e "services/cad-agent[pdf]"`).

## Quick Start

Build `cad-cli` from the repository root, then install and run `cad-agent` (uses the persistent `cad-cli daemon` pool by default; set `AICAD_NO_DAEMON=1` or `CAD_AGENT_DISABLE_DAEMON=1` to opt out):

```sh
cargo build -p cad-cli --locked
python -m pip install -e services/cad-agent

# Run semantic planning against an .aicad project (requires OPENAI_API_KEY or GEMINI_API_KEY; pass --candidates >1 for Best-of-N rollouts)
python -m cad_agent.cli \
  --semantic-v2 \
  --locale de-DE \
  --project part.aicad \
  --workspace-root . \
  --candidates 3 \
  --prompt "80 x 60 x 10 mm aluminum mounting plate with 4 M6 counterbored corner holes" \
  --json
```

Pass repeatable `--image <path>` flags (PNG, JPEG, WebP, or 2D PDF drawings, up to 4 attachments / 10 MiB each) for multimodal cross-section or multi-view drawing modeling. Pass `--locale <TAG>` (or set `AICAD_LOCALE`, supporting `en`, `zh-CN`, `ja`, and `de`) to localize progress and diagnostic messages; 4-language CAD terms, decimal commas, units, and `--mode edit` local edits are normalized through `i18n_lexicon.py` and `_i18n_terminology.py`. If `cad-cli` is located elsewhere (for example an OCCT-enabled build), point `CAD_CLI_BIN` to that executable.

## Module Layout

- `src/cad_agent/i18n_lexicon.py` & `src/cad_agent/_i18n_terminology.py` — 4-language (`en`, `zh-CN`, `ja`, `de`) locale resolution (`--locale` / `AICAD_LOCALE`), generated terminology alias index, decimal-comma/unit normalization, and localized progress/error message formatting.

- `src/cad_agent/reference_images.py` — Validated PNG/JPEG/WebP/PDF attachment loader (`--image`, max 4 attachments / 10 MiB each).
- `src/cad_agent/pdf_vector_extract.py`, `geometry_audit.py`, & `bom_resolver.py` — Layered PDF vector & stroked-circle extractor, 2D HLR-to-PDF Chamfer/Hausdorff diff & STEP B-Rep bbox/cylinder metrology, and BOM parser / electromechanical stdlib matcher / Note-2 placeholder command builder.
- `src/cad_agent/drawing_pdf.py`, `multiview_drawing.py`, & `multiview_verify.py` — 2D PDF rasterization, vector segment & border/title-block/BOM audit, multi-view ROI segmentation, under-constrained assembly gate, silhouette check, and `audit_part_dimensions`.
- `src/cad_agent/llm_semantic_planner.py` & `stdlib_digest.py` — `LLMSemanticPlanner` and on-demand standard-parts, materials, extrusion-profiles, and sheet-metal digest injection.
- `src/cad_agent/semantic_agent.py`, `runtime_client.py`, & `daemon_client.py` — `EngineeringSemanticAgent` parametric part creation, `--target` local edit, preview branch isolation, and persistent `cad-cli daemon` / CLI runtime bridge.
- `src/cad_agent/dfm_digest_tools.py` — Compact DFM / interference digest helpers for planning and repair loops.
- `src/cad_agent/v2_context_adapter.py` — External reference asset (`--context-asset`) mating extraction with untrusted label isolation and interference verification.
- `src/cad_agent/branch_explorer.py` — Best-of-N multi-branch rollout explorer (`explore` and `explore_semantic_candidates`).
- `src/cad_agent/grpo_dataset_pipeline.py` — Zero-trust L0–L4 reward mapping, group advantage normalization, and atomic JSONL export.
- `src/cad_agent/contracts.py` & `critic.py` — `DesignContract`, tri-state `VerificationReport`, and L0–L4 verification contracts.
- `src/cad_agent/cli.py` — `python -m cad_agent.cli` JSON & `--progress-stderr` CLI entry point.
