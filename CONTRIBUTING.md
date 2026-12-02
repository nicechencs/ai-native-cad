# Contributing to AI-Native CAD / 参与贡献指南

Thank you for your interest in AI-Native CAD! / 感谢你对 AI-Native CAD 的关注与支持！

---

## Reporting Issues / 提交问题反馈

When opening a GitHub Issue, please include / 提交 Issue 时请尽量附上：

1. **Environment / 运行环境**: OS, Rust version (`rustc --version`), Node/pnpm version, Python version, and whether `--features occt-ffi` (OpenCASCADE) is enabled.
2. **Minimal Reproduction / 最小复现用例**: A small `.kcl` file, `.aicad` directory, or `SemanticCommand` JSON batch that reproduces the problem.
3. **Command & Output / 命令与输出**: The exact `cad-cli ... --json` command, exit code, and diagnostic codes (e.g. `E201_AMBIGUOUS_TOPOLOGY` or L0–L4 layer statuses).
4. **Expected vs. Actual Behavior / 预期与实际结果**: Especially for geometry accuracy, tolerances, STEP/DXF/3MF exports, or UI actions.

## Pull Requests & Code Conventions / 代码规范

- **Rust**: Run `cargo check --workspace --locked` with zero warnings. Keep crate layering one-way (lower-layer crates such as `cad-topo` and `cad-stdlib` must not depend on higher-layer crates).
- **Frontend (`apps/studio-ui`, `apps/desktop`)**: Use **pnpm 9+** with Node 22+ (never generate `package-lock.json`). Verify with `pnpm typecheck && pnpm build`.
- **Single Source of Truth**: Material presets live in `schemas/materials.json` and shared constants live in `schemas/contracts-ssot.json` (synced via `python scripts/codegen/sync_schema_constants.py`).
- **License Hygiene**: AI-Native CAD is licensed under `LGPL-2.1-or-later` (aligned with OpenCASCADE). Keep new core dependencies `LGPL-2.1-or-later` compatible (MIT / Apache-2.0 / BSD / MPL-2.0 / LGPL-2.1+), do not add GPL-only / strong-copyleft dependencies to core code, and keep OpenCASCADE isolated behind the dynamic C ABI bridge (`cpp/occt-bridge`). See [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
- **Commit Messages**: Use Conventional Commits (`feat:`, `fix:`, `docs:`, `chore:`, etc.).

## Localization Contributions / 本地化贡献

`locales/` is the single source of truth for message catalogs and CAD terminology. Edit the JSON catalogs, preserve the English source keys and ICU placeholders across languages, and keep localized material names in `schemas/materials.json`. In a source checkout with the localization tooling, regenerate derived files and check them from the repository root.

`locales/` 是界面消息与 CAD 术语的唯一维护来源。修改 JSON 目录时，各语言应保持与英语源目录相同的消息键和 ICU 占位符。材料名称的翻译统一维护在 `schemas/materials.json`。请在包含本地化工具的源码工作区根目录重新生成并检查派生文件。

```sh
python scripts/codegen/sync_i18n_catalog.py --write
python scripts/ci/check_i18n.py
```

For the full workflow, including adding a language and checking text overflow in Studio, see the localization guide. 添加语言与检查 Studio 文本溢出的步骤见多语言指南。[English](docs/en/i18n-and-drawing-standards.md) · [简体中文](docs/zh/i18n-and-drawing-standards.md)
