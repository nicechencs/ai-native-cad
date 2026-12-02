#!/usr/bin/env python3
"""Check localization catalogs, generated outputs, and Studio source text."""

from __future__ import annotations

import importlib.util
import re
import sys
from pathlib import Path

_SCRIPT = Path(__file__).resolve()
_STUDIO_SRC = Path("apps/studio-ui/src")
_LOCALIZED_TSX_DIRS = (
    "components",
    "ui/chrome",
    "features/ai-assistant",
    "features/assembly-tree",
    "features/asset-import",
    "features/drawing",
    "features/export",
    "features/feature-tree",
    "features/modeling",
    "features/profile-import",
    "features/sketch",
    "features/validation",
    "features/viewport",
)
_LOCALIZED_TSX_FILES = ("App.tsx",)
_LOCALIZED_TS_DIRS = (
    "hooks",
    "sync",
)
# These lines match legacy inputs before looking up their localized display text.
_CJK_COMPATIBILITY_LINES = {
    "sync/workbenchBackend.ts": {
        '&& !result.message.includes("非权威预览")',
    },
    "ui/chrome/CommandStatusBar.tsx": {
        '"/ai 加 4 个 M4 螺纹孔": "aiEdit",',
        '"/ai new 铝合金传感器支架": "aiGenerate",',
        'case "离线演示": return t("workbench.runtime.demo");',
        'case "离线 STEP": return t("workbench.runtime.offlineStep");',
        'case "本地编译服务": return t("workbench.runtime.localService");',
    },
    "ui/chrome/DockPanel.tsx": {
        'return item.id === "ai" && item.badge === "预览" ? t("workbench.dock.preview") : item.badge;',
        'const railLabel = ariaLabel === "左侧资源导航栏" ? text.t("workbench.dock.leftRail")',
        ': ariaLabel === "右侧工具轨" ? text.t("workbench.dock.rightRail")',
    },
    "ui/chrome/FileBackstage.tsx": {
        'case "找不到当前 .aicad 工程。":',
        'case "请先打开或保存要连接的 .aicad 工程。":',
        'case "文档已切换或关闭，已取消启动实时连接。":',
    },
}
# Match quoted strings first so URL and comment markers inside labels stay visible,
# while avoiding apostrophes inside JSX prose and scheme `://` URL prefixes.
_TSX_STRINGS_OR_COMMENTS = re.compile(
    r'''"(?:[^"\\\n]|\\[\s\S])*"|(?<![\w>])'(?:[^'\\\n]|\\[\s\S])*'|`(?:[^`\\]|\\[\s\S])*`'''
    r"|(\{\s*/\*[\s\S]*?\*/\s*\}|(?<!:)//[^\n]*|/\*[\s\S]*?\*/)"
)
_CJK = re.compile(r"[\u3400-\u9fff\u3040-\u30ff]")


def check_no_hardcoded_ui_cjk(repo_root: Path) -> list[str]:
    """Report hardcoded CJK in localized Studio components with source line numbers."""
    studio_src = repo_root / _STUDIO_SRC
    paths = {studio_src / relative for relative in _LOCALIZED_TSX_FILES if (studio_src / relative).is_file()}
    for directory in _LOCALIZED_TSX_DIRS:
        paths.update((studio_src / directory).rglob("*.tsx"))
    for directory in _LOCALIZED_TS_DIRS:
        paths.update(
            path
            for path in (studio_src / directory).rglob("*.ts")
            if not path.name.endswith(".test.ts")
        )

    errors = []
    for path in sorted(paths):
        allowed_lines = _CJK_COMPATIBILITY_LINES.get(path.relative_to(studio_src).as_posix(), set())
        source = path.read_text(encoding="utf-8")
        source = _TSX_STRINGS_OR_COMMENTS.sub(
            lambda match: " " + "\n" * match[0].count("\n") if match[1] else match[0], source
        )
        for line_number, line in enumerate(source.splitlines(), 1):
            if _CJK.search(line) and line.strip() not in allowed_lines:
                errors.append(f"{path.relative_to(repo_root).as_posix()}:{line_number}: hardcoded UI CJK; use a locale key")
    return errors


def run_i18n_checks(repo_root: Path) -> list[str]:
    """Run the same validation as code generation, followed by drift checks."""
    sync_path = _SCRIPT.parents[1] / "codegen" / "sync_i18n_catalog.py"
    spec = importlib.util.spec_from_file_location("sync_i18n_catalog", sync_path)
    if spec is None or spec.loader is None or not sync_path.is_file():
        return ["cannot load scripts/codegen/sync_i18n_catalog.py"]
    sync_i18n_catalog = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(sync_i18n_catalog)
    return sync_i18n_catalog.check_synced(repo_root) + check_no_hardcoded_ui_cjk(repo_root)


def main() -> int:
    errors = run_i18n_checks(_SCRIPT.parents[2])
    if errors:
        for error in errors:
            print(error, file=sys.stderr)
        return 1
    print("Localization catalogs and generated outputs passed validation.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
