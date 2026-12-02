# Languages, Drawing Standards & PDF Fonts

[简体中文](../zh/i18n-and-drawing-standards.md) | **English** | [Docs Index](../README.md)

## Interface language and number formats

Open **Settings → Appearance & Fonts → Language & Regional Format** (`Ctrl + ,`). Set **Interface language** to English (`en`), Simplified Chinese (`zh-CN`), Japanese (`ja`), German (`de`), or **Use system language**. Studio reads the browser or desktop webview's language preferences in order and uses English if none match.

Use BCP 47 language tags, such as `zh-CN` and `de-DE`. Regional tags can resolve to the supported catalog for their language, so `en-US` resolves to `en`, `ja-JP` to `ja`, `de-DE` to `de`, and `zh` to `zh-CN`. Case differences and underscore forms such as `de_DE` are accepted. An unsupported language such as `fr` falls back to English with the current catalogs.

The default decimal display is **Dot (12.5)** in every language. Choose **Use regional format** to see `12,5` in German. Studio inputs that use the engineering number parser accept `12.5`, `12,5`, and full-width input such as `１２．５`. Unicode NFKC normalization converts the full-width digits and punctuation before parsing. Use `.` and ASCII digits for decimal numbers in `.kcl`, graph IR, STEP, DXF, JSON, `cad-cli` arguments, and MCP tool inputs. The display preference applies at the UI boundary.

## Engineering drawing standards

In **Settings → Appearance & Fonts**, set the **Default drawing standard**. With **Use language default**, Studio uses the standard associated with the active language. In the **2D Drawing** panel, use **Drawing standard** before selecting **Generate dimensions** to choose the standard for that draft.

| Standard | Studio language default | Default projection | Default CLI paper |
| :--- | :--- | :--- | :--- |
| GB/T | Simplified Chinese (`zh-CN`) | First-angle | `A3` |
| DIN/ISO | German (`de`) | First-angle | `A3` |
| JIS | Japanese (`ja`) | Third-angle | `A3` |
| ASME | English (`en`) | Third-angle | `ANSI-B` |

The four-view layout aligns the top view vertically with the front view and the right view horizontally with it. In first-angle projection, the top view goes below the front view, the right view goes to its left, and the isometric view occupies the lower-left cell. In third-angle projection, the top view goes above the front view, the right view goes to its right, and the isometric view occupies the upper-right cell. A combined sheet-metal drawing can use the isometric cell for the flat pattern.

The CLI accepts ISO `A0`, `A1`, `A2`, `A3`, `A4` and `ANSI-A`, `ANSI-B`, `ANSI-C`, `ANSI-D`, `ANSI-E`. Use the drawing standard to choose the sheet conventions and the drawing locale to choose generated labels in title blocks, bills of materials (BOMs), and bend tables. Saved sheets retain their drafting settings. Drawing DXF exports use UTF-8 and font references for the text styles. Latin text uses Arial styles, Japanese CJK styles reference Meiryo, and the default CJK styles reference Microsoft YaHei. The receiving CAD application needs a suitable installed font or substitute.

## PDF fonts and export modes

Set **PDF font mode** in **Settings → Appearance & Fonts** in both Web and Desktop Studio. In the **Desktop app** (Tauri runtime), the **Export Deliverables** modal also exposes the **Export 2D drawing PDF** button and an inline **PDF font mode** override updating the same preference; Web Studio exports PDFs directly from the **2D Drawing** panel using the preference configured in Settings. The optional bundled pack in `assets/fonts/manifest.json` includes three SIL Open Font License 1.1 (`OFL-1.1`) pure TrueType (`glyf`) fonts: `NotoSans-Regular.ttf` (`en`, `de`), `BIZUDGothic-Regular.ttf` (`ja`), and `ZCOOLXiaoWei-Regular.ttf` (`zh-CN`). The manifest pins the font files, source revisions, licenses, and SHA-256 checksums. [Font manifest](../../assets/fonts/manifest.json) · [Third-party notices](../../THIRD_PARTY_NOTICES.md)

For a source build, run `python scripts/fetch-pdf-fonts.py` to fetch the pack into `runtime/pdf-fonts`. Set `CAD_PDF_FONT_DIR` to that directory or to the directory selected with `--out-dir`. The renderer searches that directory before the bundled and system font locations. Use `python scripts/fetch-pdf-fonts.py --verify-only` to verify the local pack without downloading. [Font fetcher](../../scripts/fetch-pdf-fonts.py)

| Mode | Size | Copy and search | Portability |
| :--- | :--- | :--- | :--- |
| **Embed glyph subset** (`embed_subset`, default) | Size grows with the subset of CJK and engineering glyphs used by the drawing. Common Latin text uses standard PDF fonts. | Embedded glyphs retain Unicode mappings for copy and search. | Embedded glyphs travel with the file. Missing glyphs may still depend on the viewer's fallback fonts. |
| **Reference fonts only** (`reference_only`) | Usually smallest because it omits embedded font subsets. | Text remains in the PDF. Extraction depends on the reader and font mapping. | Best for a controlled environment with known viewer fonts. Substitutions can change appearance or spacing. |
| **Convert text to paths** (`outline_paths`) | Can grow on text-heavy sheets because glyphs are drawn as vectors. | Converted text cannot be copied or searched. | Outlined glyphs keep their shape across viewers. Glyphs without available outlines can fall back to text. |

## CLI, editor and AI agent

The global `--lang` option takes precedence over `AICAD_LOCALE`. The CLI uses English by default for human-readable diagnostics and editor help. `drawing auto-draft` defaults to GB/T when `--standard` is omitted. Set `--lang` to choose the draft language explicitly and `--projection` to override the selected standard's projection. Add `--out-pdf` to apply `--pdf-font-mode` while drafting, or pass the mode to `drawing render --out-pdf` for a saved draft. [CLI reference](cli-reference.md)

```sh
cad-cli --lang en drawing auto-draft bracket.kcl --out bracket.drawing.json \
  --standard asme --projection third-angle --paper ANSI-B \
  --out-pdf bracket.pdf --pdf-font-mode embed-subset
cad-cli --lang ja lsp --stdio
```

The stdio language server uses the CLI language as its initial locale. Editors can send a locale in the LSP `initialize` request for localized diagnostics and hover help. Machine-readable CLI output keeps stable fields and diagnostic codes.

For the built-in agent, `cad-agent --locale de-DE` selects German for user-facing progress and messages and takes precedence over `AICAD_LOCALE`. The agent can normalize terms such as `Verrundung`, `フィレット`, and `圆角` to the same canonical fillet concept. The planning system prompt stays in canonical English, and semantic commands, parameter names, units, and IDs use their stable machine-readable forms. [AI Ecosystem, MCP & Python SDK](agent-and-mcp-guide.md)

## How to Add a New Language

Use `fr` as an example. The same process applies to `ko`, `es`, or a right-to-left language such as `ar`.

1. Add the BCP 47 tag to `supported_locales` in `locales/manifest.json`. Set the native and English names, `dir`, default drawing standard, decimal symbols, and font stack hint. For `fr`, use `dir: "ltr"`, `default_drawing_standard: "din_iso"`, `default_decimal_separator: "dot"`, and `locale_decimal_separator: ","`. Use `dir: "rtl"` for Arabic. [Locale manifest](../../locales/manifest.json)
2. Create `locales/fr/` using `locales/en/` as the template. Translate `common`, `workbench`, `commands`, `modeling`, `drawing`, `diagnostics`, `desktop`, and `ai`. Keep the same JSON keys and ICU placeholder names, including placeholders inside plural and select branches. Translate labels while keeping diagnostic codes and command IDs intact.
3. Add `fr` preferred terms and aliases to the existing concepts in `locales/terminology.json`. Add French `display_names` to `schemas/materials.json`. Keep the existing concept and material IDs, numeric properties, and units. [Terminology](../../locales/terminology.json) · [Materials](../../schemas/materials.json)
4. From the repository root, run `python scripts/codegen/sync_i18n_catalog.py --write` in a source checkout that includes the localization tooling. `locales/manifest.json` is the single source of truth that generates `SUPPORTED_LOCALE_CODES` and `LOCALE_MANIFEST_META` in `packages/workbench-shared/src/i18n/generatedKeys.ts`, which directly drives `packages/workbench-shared/src/i18n/locale.ts`, `packages/workbench-shared/src/i18n/format.ts`, and `apps/studio-ui/src/core/layout/fontPrefs.ts`, and is validated by `scripts/ci/check_i18n.py`. In addition, wire the new message bundle imports in `apps/studio-ui/src/core/i18n/catalog.ts` and add the code to `workbenchPrefsStore.ts`. `apps/studio-ui/src/utils/promptSupport.ts` and `services/cad-agent/src/cad_agent/prompt_support.py` gracefully fall back to `en` if the new locale is not yet translated there.
5. For a new script or full renderer/LSP coverage, register a matching OFL-1.1 TrueType font in `assets/fonts/manifest.json` with a pinned source, license, filename, supported locales, and SHA-256, and update `crates/cad-render/src/drawing_sheet/pdf_ttf.rs` (PDF font discovery), `crates/cad-render/src/drawing_sheet/dxf_sheet.rs` (DXF text styles), and `crates/cad-lsp/src/builtins.rs` (localized LSP hover/completion docs). For a right-to-left language, check text direction in Studio and verify shaping and mixed-direction text in drawings and PDF exports.
6. Run `python scripts/ci/check_i18n.py` to check catalog parity, placeholders, and generated files. Open Web Studio with `/?pseudo=1` to see expanded, accented English strings and check menus, panels, and dialogs for clipping at narrow widths. Then reopen Studio without the query parameter, select the new language, and check persistence, diagnostics, decimal input, and drawing labels with a real export.
