"""Modular 2D engineering drawing PDF ingestion and sheet layout analyzer.

Keeps PDF rendering, sheet-border / title-block / BOM-table detection, and
multi-view ROI segmentation decoupled from ``semantic_agent`` and VLM planners
so renderer backends and sheet heuristics can be swapped independently.
"""

from __future__ import annotations

import io
import re
import unicodedata
from collections import deque
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Protocol


class DrawingPdfError(ValueError):
    """Raised when a PDF engineering drawing cannot be parsed or rasterized."""


@dataclass(frozen=True, slots=True)
class DrawingViewRegion:
    """Segmented 2D view candidate region inside an engineering drawing sheet."""

    view_id: str
    label: str
    bbox_norm: tuple[float, float, float, float]
    bbox_px: tuple[int, int, int, int]
    area_ratio: float

    def to_dict(self) -> dict[str, Any]:
        return {
            "view_id": self.view_id,
            "label": self.label,
            "bbox_norm": [round(v, 4) for v in self.bbox_norm],
            "bbox_px": list(self.bbox_px),
            "area_ratio": round(self.area_ratio, 4),
        }


@dataclass(frozen=True, slots=True)
class DrawingSheetAnalysis:
    """Structural classification and segmented regions for a 2D drawing page."""

    page_index: int
    page_width_mm: float | None
    page_height_mm: float | None
    paper_format: str | None
    orientation: str
    render_dpi: int | None
    vector_segment_count: int
    text_char_count: int
    is_stroked_vector_cad: bool
    has_sheet_border: bool
    has_title_block: bool
    has_bom_table: bool
    drawing_kind: str
    view_regions: tuple[DrawingViewRegion, ...]
    extracted_text: str = ""

    def to_dict(self) -> dict[str, Any]:
        return {
            "page_index": self.page_index,
            "page_width_mm": round(self.page_width_mm, 2) if self.page_width_mm is not None else None,
            "page_height_mm": round(self.page_height_mm, 2) if self.page_height_mm is not None else None,
            "paper_format": self.paper_format,
            "orientation": self.orientation,
            "render_dpi": self.render_dpi,
            "vector_segment_count": self.vector_segment_count,
            "text_char_count": self.text_char_count,
            "is_stroked_vector_cad": self.is_stroked_vector_cad,
            "has_sheet_border": self.has_sheet_border,
            "has_title_block": self.has_title_block,
            "has_bom_table": self.has_bom_table,
            "drawing_kind": self.drawing_kind,
            "view_regions": [region.to_dict() for region in self.view_regions],
        }


@dataclass(frozen=True, slots=True)
class PdfRenderedPageData:
    """Raw output produced by a ``PdfRendererBackend`` before layout analysis."""

    page_index: int
    png_bytes: bytes
    width: int
    height: int
    page_width_mm: float | None
    page_height_mm: float | None
    vector_segment_count: int
    extracted_text: str


@dataclass(frozen=True, slots=True)
class RenderedDrawingPage:
    """Rasterized engineering drawing page bundled with its layout analysis."""

    page_index: int
    png_bytes: bytes
    width: int
    height: int
    analysis: DrawingSheetAnalysis


class PdfRendererBackend(Protocol):
    """Swappable backend interface for PDF rasterization and vector/text inspection."""

    def render(
        self,
        source: Path | bytes,
        *,
        dpi: int = 250,
        max_pages: int = 1,
    ) -> list[PdfRenderedPageData]:
        """Render up to ``max_pages`` from ``source`` into PNG bytes + metadata."""


_ISO_PAPER_SIZES_MM: tuple[tuple[str, float, float], ...] = (
    ("A4", 210.0, 297.0),
    ("A3", 297.0, 420.0),
    ("A2", 420.0, 594.0),
    ("A1", 594.0, 841.0),
    ("A0", 841.0, 1189.0),
)

_ASSEMBLY_TEXT_RE = re.compile(
    r"(?:总成|装配图|明细表|物料编码|assembly|bill\s*of\s*materials|\bBOM\b|"
    r"組立図|部品表|Zusammenbau(?:zeichnung)?|Stückliste|"
    r"未注尺寸按照三维数据执行|未注尺寸按三维)",
    re.IGNORECASE,
)
_TITLE_TEXT_RE = re.compile(
    r"(?:比例|材料|质量|图号|图名|第\s*\d+\s*页|scale|material|weight|mass|drawing|"
    r"尺度|材質|図番|Maßstab|Werkstoff|Zeichnungsnummer)",
    re.IGNORECASE,
)


def is_pdf_bytes(raw: bytes) -> bool:
    """Return True if ``raw`` begins with a PDF header within the first 1 KiB."""
    if len(raw) < 5:
        return False
    return b"%PDF-" in raw[:1024]


def _infer_paper_format(width_mm: float | None, height_mm: float | None) -> str | None:
    if width_mm is None or height_mm is None or width_mm <= 0.0 or height_mm <= 0.0:
        return None
    short_side = min(width_mm, height_mm)
    long_side = max(width_mm, height_mm)
    for name, exp_short, exp_long in _ISO_PAPER_SIZES_MM:
        if abs(short_side - exp_short) <= 14.0 and abs(long_side - exp_long) <= 14.0:
            return name
    return None


class PyMuPdfBackend:
    """Default PDF backend backed by PyMuPDF (``fitz``)."""

    def render(
        self,
        source: Path | bytes,
        *,
        dpi: int = 250,
        max_pages: int = 1,
    ) -> list[PdfRenderedPageData]:
        try:
            import fitz  # type: ignore[import-not-found]
        except ImportError as exc:
            raise DrawingPdfError(
                "PyMuPDF (`fitz`) is required to ingest PDF engineering drawings. "
                "Install `cad-agent[pdf]` or `pip install pymupdf pillow`."
            ) from exc

        if dpi <= 0:
            raise DrawingPdfError(f"PDF render DPI must be positive (got {dpi})")
        if max_pages <= 0:
            raise DrawingPdfError(f"max_pages must be positive (got {max_pages})")

        # Keep C-level MuPDF syntax warnings off stdout so `--json` CLI output stays valid JSON.
        tools = getattr(fitz, "TOOLS", None)
        if tools is not None:
            for setter_name in ("mupdf_display_errors", "mupdf_display_warnings"):
                setter = getattr(tools, setter_name, None)
                if callable(setter):
                    try:
                        setter(False)
                    except Exception:
                        pass

        try:
            doc = (
                fitz.open(stream=source, filetype="pdf")
                if isinstance(source, (bytes, bytearray))
                else fitz.open(str(source))
            )
        except Exception as exc:
            raise DrawingPdfError(f"Failed to open PDF document: {exc}") from exc

        try:
            if len(doc) == 0:
                raise DrawingPdfError("PDF document has 0 pages")
            scale = float(dpi) / 72.0
            matrix = fitz.Matrix(scale, scale)
            rendered: list[PdfRenderedPageData] = []
            for idx in range(min(len(doc), max_pages)):
                page = doc[idx]
                rect = page.rect
                width_mm = float(rect.width) * 25.4 / 72.0
                height_mm = float(rect.height) * 25.4 / 72.0
                drawings = page.get_drawings() or ()
                vector_segments = sum(max(1, len(item.get("items") or ())) for item in drawings)
                extracted_text = str(page.get_text("text") or "").strip()
                pix = page.get_pixmap(matrix=matrix, alpha=False)
                png_bytes = pix.tobytes("png")
                rendered.append(
                    PdfRenderedPageData(
                        page_index=idx,
                        png_bytes=png_bytes,
                        width=int(pix.width),
                        height=int(pix.height),
                        page_width_mm=width_mm,
                        page_height_mm=height_mm,
                        vector_segment_count=int(vector_segments),
                        extracted_text=extracted_text,
                    )
                )
            return rendered
        finally:
            doc.close()


def _detect_thin_border(ink: list[bytearray], w: int, h: int) -> bool:
    """Detect whether the sheet carries thin continuous outer drawing frame lines."""
    if w < 80 or h < 80:
        return False

    def has_h_line(y_start: int, y_end: int) -> bool:
        for y in range(y_start, y_end):
            row = ink[y]
            cov = sum(row) / float(w)
            if cov >= 0.58:
                # Guard against solid filled silhouettes touching a band: adjacent interior rows
                # around a drafting frame line should be noticeably sparser.
                prev_cov = sum(ink[max(0, y - 3)]) / float(w)
                next_cov = sum(ink[min(h - 1, y + 3)]) / float(w)
                if min(prev_cov, next_cov) < cov * 0.65:
                    return True
        return False

    def has_v_line(x_start: int, x_end: int) -> bool:
        for x in range(x_start, x_end):
            hits = sum(ink[y][x] for y in range(h))
            cov = hits / float(h)
            if cov >= 0.58:
                prev_cov = sum(ink[y][max(0, x - 3)] for y in range(h)) / float(h)
                next_cov = sum(ink[y][min(w - 1, x + 3)] for y in range(h)) / float(h)
                if min(prev_cov, next_cov) < cov * 0.65:
                    return True
        return False

    top_band = (max(1, int(h * 0.005)), max(3, int(h * 0.10)))
    bot_band = (min(h - 3, int(h * 0.90)), min(h - 1, int(h * 0.995)))
    left_band = (max(1, int(w * 0.005)), max(3, int(w * 0.10)))
    right_band = (min(w - 3, int(w * 0.90)), min(w - 1, int(w * 0.995)))

    sides = sum(
        1
        for flag in (
            has_h_line(*top_band),
            has_h_line(*bot_band),
            has_v_line(*left_band),
            has_v_line(*right_band),
        )
        if flag
    )
    return sides >= 3


def _count_ruling_peaks(
    ink: list[bytearray],
    x0: int,
    y0: int,
    x1: int,
    y1: int,
    *,
    horizontal: bool,
    min_coverage: float,
) -> int:
    span_w = max(1, x1 - x0)
    span_h = max(1, y1 - y0)
    peaks = 0
    in_peak = False
    if horizontal:
        for y in range(y0, y1):
            cov = sum(ink[y][x0:x1]) / float(span_w)
            if cov >= min_coverage:
                if not in_peak:
                    peaks += 1
                    in_peak = True
            else:
                in_peak = False
    else:
        for x in range(x0, x1):
            cov = sum(ink[y][x] for y in range(y0, y1)) / float(span_h)
            if cov >= min_coverage:
                if not in_peak:
                    peaks += 1
                    in_peak = True
            else:
                in_peak = False
    return peaks


def _segment_view_regions(
    ink: list[bytearray],
    w: int,
    h: int,
    orig_w: int,
    orig_h: int,
    *,
    has_border: bool,
    has_title_block: bool,
    has_bom_table: bool,
) -> tuple[DrawingViewRegion, ...]:
    margin_x = int(w * 0.055) if has_border else max(1, int(w * 0.015))
    margin_y = int(h * 0.055) if has_border else max(1, int(h * 0.015))
    ix0, iy0 = margin_x, margin_y
    ix1, iy1 = max(ix0 + 10, w - margin_x), max(iy0 + 10, h - margin_y)

    # Mask out standard bottom-right title block and upper-right BOM table so connected
    # components represent projection views rather than title metadata.
    tb_x0 = int(w * 0.56)
    tb_y0 = int(h * 0.72)
    bom_x0 = int(w * 0.56)
    bom_y1 = int(h * 0.72)

    gw = min(160, w)
    gh = max(40, int(round(gw * (h / float(max(1, w))))))
    grid = [bytearray(gw) for _ in range(gh)]

    for y in range(iy0, iy1):
        row = ink[y]
        gy = min(gh - 1, (y * gh) // h)
        for x in range(ix0, ix1):
            if not row[x]:
                continue
            if has_title_block and x >= tb_x0 and y >= tb_y0:
                continue
            if has_bom_table and x >= bom_x0 and y < bom_y1:
                continue
            gx = min(gw - 1, (x * gw) // w)
            grid[gy][gx] = 1

    # 2 passes of 3x3 dilation bridge dimension lines, centerlines, and hidden edges
    # into cohesive per-view islands.
    for _ in range(2):
        nxt = [bytearray(gw) for _ in range(gh)]
        for gy in range(gh):
            y_lo = max(0, gy - 1)
            y_hi = min(gh - 1, gy + 1)
            for gx in range(gw):
                if grid[gy][gx]:
                    nxt[gy][gx] = 1
                    continue
                x_lo = max(0, gx - 1)
                x_hi = min(gw - 1, gx + 1)
                hit = False
                for yy in range(y_lo, y_hi + 1):
                    if any(grid[yy][xx] for xx in range(x_lo, x_hi + 1)):
                        hit = True
                        break
                if hit:
                    nxt[gy][gx] = 1
        grid = nxt

    visited = [bytearray(gw) for _ in range(gh)]
    total_interior_cells = max(1, gw * gh)
    raw_boxes: list[tuple[int, int, int, int, int]] = []

    for sy in range(gh):
        for sx in range(gw):
            if not grid[sy][sx] or visited[sy][sx]:
                continue
            q: deque[tuple[int, int]] = deque([(sx, sy)])
            visited[sy][sx] = 1
            min_x = max_x = sx
            min_y = max_y = sy
            cell_count = 0
            while q:
                cx, cy = q.popleft()
                cell_count += 1
                min_x = min(min_x, cx)
                max_x = max(max_x, cx)
                min_y = min(min_y, cy)
                max_y = max(max_y, cy)
                for ny in range(max(0, cy - 1), min(gh, cy + 2)):
                    for nx in range(max(0, cx - 1), min(gw, cx + 2)):
                        if grid[ny][nx] and not visited[ny][nx]:
                            visited[ny][nx] = 1
                            q.append((nx, ny))
            box_area = (max_x - min_x + 1) * (max_y - min_y + 1)
            if cell_count >= max(8, int(total_interior_cells * 0.008)) and box_area >= max(16, int(total_interior_cells * 0.014)):
                raw_boxes.append((min_x, min_y, max_x + 1, max_y + 1, cell_count))

    raw_boxes.sort(key=lambda b: (b[1] // max(1, gh // 4), b[0]))
    regions: list[DrawingViewRegion] = []
    for idx, (gx0, gy0, gx1, gy1, _cells) in enumerate(raw_boxes):
        nx0 = max(0.0, gx0 / float(gw))
        ny0 = max(0.0, gy0 / float(gh))
        nx1 = min(1.0, gx1 / float(gw))
        ny1 = min(1.0, gy1 / float(gh))
        area_ratio = max(0.0, (nx1 - nx0) * (ny1 - ny0))
        px0 = int(round(nx0 * orig_w))
        py0 = int(round(ny0 * orig_h))
        px1 = max(px0 + 1, int(round(nx1 * orig_w)))
        py1 = max(py0 + 1, int(round(ny1 * orig_h)))
        regions.append(
            DrawingViewRegion(
                view_id=f"view_{idx}",
                label=f"View ROI {idx + 1}",
                bbox_norm=(nx0, ny0, nx1, ny1),
                bbox_px=(px0, py0, px1, py1),
                area_ratio=area_ratio,
            )
        )
    return tuple(regions)


def analyze_drawing_sheet_image(
    raw_image_bytes: bytes,
    *,
    page_width_mm: float | None = None,
    page_height_mm: float | None = None,
    vector_segment_count: int = 0,
    extracted_text: str = "",
    render_dpi: int | None = None,
    page_index: int = 0,
) -> DrawingSheetAnalysis:
    """Analyze a rasterized drawing sheet to distinguish single sections vs multi-view CAD sheets."""
    paper_format = _infer_paper_format(page_width_mm, page_height_mm)
    orientation = (
        "landscape"
        if (page_width_mm is not None and page_height_mm is not None and page_width_mm >= page_height_mm)
        else "portrait"
    )
    text_clean = extracted_text.strip()
    text_nfkc = unicodedata.normalize("NFKC", text_clean)
    is_stroked_vector_cad = (
        (vector_segment_count >= 5000 and len(text_clean) <= 40)
        or vector_segment_count >= 1500
    )

    has_border = False
    has_title_block = False
    has_bom_table = False
    view_regions: tuple[DrawingViewRegion, ...] = ()

    try:
        from PIL import Image  # type: ignore[import-not-found]
    except ImportError:
        Image = None  # type: ignore[assignment]

    if Image is not None and raw_image_bytes:
        try:
            with Image.open(io.BytesIO(raw_image_bytes)) as img:
                orig_w, orig_h = img.size
                if orig_w >= 64 and orig_h >= 64:
                    orientation = "landscape" if orig_w >= orig_h else "portrait"
                    long_edge = max(orig_w, orig_h)
                    scale = min(1.0, 560.0 / float(long_edge))
                    work_w = max(64, int(round(orig_w * scale)))
                    work_h = max(64, int(round(orig_h * scale)))
                    gray = img.convert("L").resize((work_w, work_h), Image.Resampling.BILINEAR)
                    px = list(gray.getdata())
                    sample = sorted(px[:: max(1, len(px) // 512)])
                    bg_val = sample[len(sample) // 2] if sample else 255
                    dark_bg = bg_val < 128
                    ink: list[bytearray] = []
                    for y in range(work_h):
                        row = bytearray(work_w)
                        off = y * work_w
                        if dark_bg:
                            for x in range(work_w):
                                if px[off + x] > 72:
                                    row[x] = 1
                        else:
                            for x in range(work_w):
                                if px[off + x] < 215:
                                    row[x] = 1
                        ink.append(row)

                    has_border = _detect_thin_border(ink, work_w, work_h)
                    if has_border or paper_format is not None:
                        h_peaks = _count_ruling_peaks(
                            ink,
                            int(work_w * 0.55),
                            int(work_h * 0.70),
                            int(work_w * 0.96),
                            int(work_h * 0.96),
                            horizontal=True,
                            min_coverage=0.45,
                        )
                        v_peaks = _count_ruling_peaks(
                            ink,
                            int(work_w * 0.55),
                            int(work_h * 0.70),
                            int(work_w * 0.96),
                            int(work_h * 0.96),
                            horizontal=False,
                            min_coverage=0.40,
                        )
                        has_title_block = (h_peaks >= 2 and v_peaks >= 2) or bool(_TITLE_TEXT_RE.search(text_nfkc))
                        bom_rows = _count_ruling_peaks(
                            ink,
                            int(work_w * 0.52),
                            int(work_h * 0.05),
                            int(work_w * 0.96),
                            int(work_h * 0.68),
                            horizontal=True,
                            min_coverage=0.50,
                        )
                        bom_cols = _count_ruling_peaks(
                            ink,
                            int(work_w * 0.52),
                            int(work_h * 0.05),
                            int(work_w * 0.96),
                            int(work_h * 0.68),
                            horizontal=False,
                            min_coverage=0.35,
                        )
                        has_bom_table = (bom_rows >= 5 and bom_cols >= 2) or bool(_ASSEMBLY_TEXT_RE.search(text_nfkc))
                    elif _ASSEMBLY_TEXT_RE.search(text_nfkc):
                        has_bom_table = True

                    view_regions = _segment_view_regions(
                        ink,
                        work_w,
                        work_h,
                        orig_w,
                        orig_h,
                        has_border=has_border,
                        has_title_block=has_title_block,
                        has_bom_table=has_bom_table,
                    )
        except Exception:
            pass

    if not has_bom_table and _ASSEMBLY_TEXT_RE.search(text_nfkc):
        has_bom_table = True

    if has_bom_table or (has_border and vector_segment_count >= 150_000):
        drawing_kind = "assembly_drawing"
    elif (has_border and (has_title_block or len(view_regions) >= 2 or is_stroked_vector_cad)) or (
        paper_format is not None and (has_title_block or len(view_regions) >= 2 or is_stroked_vector_cad)
    ):
        drawing_kind = "multiview_part_drawing"
    else:
        drawing_kind = "single_cross_section"

    return DrawingSheetAnalysis(
        page_index=page_index,
        page_width_mm=page_width_mm,
        page_height_mm=page_height_mm,
        paper_format=paper_format,
        orientation=orientation,
        render_dpi=render_dpi,
        vector_segment_count=vector_segment_count,
        text_char_count=len(text_clean),
        is_stroked_vector_cad=is_stroked_vector_cad,
        has_sheet_border=has_border,
        has_title_block=has_title_block,
        has_bom_table=has_bom_table,
        drawing_kind=drawing_kind,
        view_regions=view_regions,
        extracted_text=text_clean,
    )


def rasterize_pdf_drawing(
    source: str | Path | bytes,
    *,
    dpi: int = 250,
    max_pages: int = 1,
    backend: PdfRendererBackend | None = None,
) -> list[RenderedDrawingPage]:
    """Rasterize PDF pages and attach structural drawing-sheet layout analysis."""
    src_obj: Path | bytes = bytes(source) if isinstance(source, (bytes, bytearray)) else Path(source)
    active_backend = backend or PyMuPdfBackend()
    raw_pages = active_backend.render(src_obj, dpi=dpi, max_pages=max_pages)
    results: list[RenderedDrawingPage] = []
    for page in raw_pages:
        analysis = analyze_drawing_sheet_image(
            page.png_bytes,
            page_width_mm=page.page_width_mm,
            page_height_mm=page.page_height_mm,
            vector_segment_count=page.vector_segment_count,
            extracted_text=page.extracted_text,
            render_dpi=dpi,
            page_index=page.page_index,
        )
        results.append(
            RenderedDrawingPage(
                page_index=page.page_index,
                png_bytes=page.png_bytes,
                width=page.width,
                height=page.height,
                analysis=analysis,
            )
        )
    return results


def crop_view_regions(
    png_bytes: bytes,
    analysis: DrawingSheetAnalysis,
    *,
    max_crops: int = 2,
    pad_ratio: float = 0.03,
) -> list[tuple[str, bytes, int, int]]:
    """Crop up to ``max_crops`` largest segmented view ROIs as high-res PNG bytes."""
    if not analysis.view_regions or max_crops <= 0:
        return []
    try:
        from PIL import Image  # type: ignore[import-not-found]
    except ImportError:
        return []

    ranked = sorted(analysis.view_regions, key=lambda r: r.area_ratio, reverse=True)[:max_crops]
    crops: list[tuple[str, bytes, int, int]] = []
    with Image.open(io.BytesIO(png_bytes)) as img:
        img_w, img_h = img.size
        pad_x = int(round(img_w * pad_ratio))
        pad_y = int(round(img_h * pad_ratio))
        for region in ranked:
            px0, py0, px1, py1 = region.bbox_px
            cx0 = max(0, px0 - pad_x)
            cy0 = max(0, py0 - pad_y)
            cx1 = min(img_w, px1 + pad_x)
            cy1 = min(img_h, py1 + pad_y)
            if cx1 <= cx0 or cy1 <= cy0:
                continue
            buf = io.BytesIO()
            img.crop((cx0, cy0, cx1, cy1)).save(buf, format="PNG")
            crops.append((region.view_id, buf.getvalue(), cx1 - cx0, cy1 - cy0))
    return crops


@dataclass(frozen=True)
class PdfVectorSummary:
    """Quantitative summary of 2D vector paths extracted from a CAD PDF drawing."""

    page_width_mm: float
    page_height_mm: float
    stroke_widths_pt: tuple[float, ...]
    line_count: int
    curve_count: int
    overall_bbox_mm: tuple[float, float, float, float] | None


def extract_pdf_vector_geometry(
    pdf_path: Path,
    *,
    page_index: int = 0,
    drawing_scale: float = 1.0,
) -> PdfVectorSummary | None:
    """Extract millimeter vector bounds and segment counts from a vector PDF page via PyMuPDF.

    Delegates raw PDF vector parsing to ``cad_agent.pdf_vector_extract`` so all
    PyMuPDF extraction logic has a single source of truth.
    """
    from .pdf_vector_extract import extract_raw_pdf_vector_summary

    summary = extract_raw_pdf_vector_summary(
        pdf_path,
        page_index=page_index,
        drawing_scale=drawing_scale,
    )
    if summary is None:
        return None
    return PdfVectorSummary(
        page_width_mm=summary.page_width_mm,
        page_height_mm=summary.page_height_mm,
        stroke_widths_pt=summary.stroke_widths_pt,
        line_count=summary.line_count,
        curve_count=summary.curve_count,
        overall_bbox_mm=summary.overall_bbox_mm,
    )
