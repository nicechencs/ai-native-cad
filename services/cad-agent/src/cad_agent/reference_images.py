"""Validated loader for user-supplied multimodal reference images and 2D PDF drawings."""

from __future__ import annotations

import base64
import hashlib
import struct
from collections.abc import Sequence
from dataclasses import dataclass
from pathlib import Path

from .drawing_pdf import DrawingSheetAnalysis, is_pdf_bytes, rasterize_pdf_drawing

MAX_REFERENCE_IMAGES = 4
MAX_REFERENCE_IMAGE_BYTES = 10 * 1024 * 1024  # 10 MiB

ALLOWED_IMAGE_MIME_TYPES = frozenset({"image/png", "image/jpeg", "image/webp"})
ALLOWED_ATTACHMENT_MIME_TYPES = ALLOWED_IMAGE_MIME_TYPES | frozenset({"application/pdf"})


@dataclass(frozen=True)
class ReferenceImage:
    """Validated reference image payload compatible with ``llm.complete_multimodal``."""

    path: Path
    mime_type: str
    data_bytes: bytes
    data_base64: str
    sha256: str
    width: int | None = None
    height: int | None = None
    source_kind: str = "image"
    source_path: Path | None = None
    page_index: int | None = None
    sheet_analysis: DrawingSheetAnalysis | None = None


def _detect_mime_and_size(raw: bytes) -> tuple[str, int | None, int | None]:
    if len(raw) >= 24 and raw[:8] == b"\x89PNG\r\n\x1a\n" and raw[12:16] == b"IHDR":
        w, h = struct.unpack(">II", raw[16:24])
        return "image/png", w, h
    if len(raw) >= 8 and raw[:8] == b"\x89PNG\r\n\x1a\n":
        return "image/png", None, None
    if len(raw) >= 3 and raw[:3] == b"\xff\xd8\xff":
        return "image/jpeg", None, None
    if len(raw) >= 12 and raw[:4] == b"RIFF" and raw[8:12] == b"WEBP":
        return "image/webp", None, None
    if is_pdf_bytes(raw):
        return "application/pdf", None, None
    raise ValueError(
        "Unsupported reference image format: only valid PNG, JPEG, WebP, and PDF are accepted"
    )


def load_reference_images(paths: Sequence[str | Path]) -> tuple[ReferenceImage, ...]:
    """Validate and load up to 4 reference images or 2D PDF engineering drawings from disk."""
    items = [Path(p) for p in paths if str(p).strip()]
    if not items:
        return ()
    if len(items) > MAX_REFERENCE_IMAGES:
        raise ValueError(
            f"At most {MAX_REFERENCE_IMAGES} reference images are allowed (got {len(items)})"
        )
    loaded: list[ReferenceImage] = []
    for path in items:
        if not path.is_file():
            raise ValueError(f"Reference image file not found: {path}")
        raw = path.read_bytes()
        if not raw:
            raise ValueError(f"Reference image file is empty: {path}")
        if len(raw) > MAX_REFERENCE_IMAGE_BYTES:
            raise ValueError(
                f"Reference image `{path.name}` exceeds 10 MiB limit ({len(raw)} bytes)"
            )
        mime_type, width, height = _detect_mime_and_size(raw)
        if mime_type == "application/pdf":
            pages = rasterize_pdf_drawing(raw, dpi=250, max_pages=1)
            page = pages[0]
            loaded.append(
                ReferenceImage(
                    path=path,
                    mime_type="image/png",
                    data_bytes=page.png_bytes,
                    data_base64=base64.b64encode(page.png_bytes).decode("ascii"),
                    sha256=hashlib.sha256(page.png_bytes).hexdigest(),
                    width=page.width,
                    height=page.height,
                    source_kind="pdf_page",
                    source_path=path,
                    page_index=page.page_index,
                    sheet_analysis=page.analysis,
                )
            )
            continue

        loaded.append(
            ReferenceImage(
                path=path,
                mime_type=mime_type,
                data_bytes=raw,
                data_base64=base64.b64encode(raw).decode("ascii"),
                sha256=hashlib.sha256(raw).hexdigest(),
                width=width,
                height=height,
                source_kind="image",
                source_path=path,
            )
        )
    return tuple(loaded)
