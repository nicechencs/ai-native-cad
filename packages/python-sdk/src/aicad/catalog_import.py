"""Excel profile catalog extraction and raster cross-section vectorization."""

from __future__ import annotations

import io
import math
import re
import struct
import xml.etree.ElementTree as ET
import zipfile
import zlib
from collections import deque
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from aicad.primitive_fitting import (
    fit_hole_circle_2d,
    fit_loop_primitives,
    has_self_intersection as _has_self_intersection,
    point_in_poly as _point_in_poly,
    poly_min_clearance as _poly_min_clearance,
    pt_seg_dist as _pt_seg_dist,
    signed_area as _signed_area,
)
from aicad.profiles import _parameterize_profile_commands
from aicad.semantic import circle_entity, line_entity, profile_loop


@dataclass(frozen=True)
class CatalogProfileRow:
    """One cross-section row extracted from an `.xlsx` profile catalog."""

    row_index: int
    seq: str
    standard_name: str
    code: str
    supplier: str
    surface: str
    remark: str
    sheet_name: str
    media_path: str
    image_bytes: bytes
    width_px: int
    height_px: int
    image_path: str | None = None


@dataclass(frozen=True)
class VectorizedLoop:
    """Closed 2D loop recovered from a raster cross-section image."""

    loop_id: str
    is_outer: bool
    is_circle: bool
    points_mm: tuple[tuple[float, float], ...]
    circle_center_mm: tuple[float, float] | None = None
    circle_radius_mm: float | None = None
    area_mm2: float = 0.0
    segments: tuple[dict[str, Any], ...] = ()


@dataclass(frozen=True)
class VectorizedProfile:
    """Complete vectorized 2D cross section scaled to physical millimetres."""

    width_mm: float
    height_mm: float
    style: str
    loops: tuple[VectorizedLoop, ...]

    @property
    def outer_loop_count(self) -> int:
        return sum(1 for lp in self.loops if lp.is_outer)

    @property
    def hole_loop_count(self) -> int:
        return sum(1 for lp in self.loops if not lp.is_outer)

    def to_svg(self, *, margin_mm: float = 1.0) -> str:
        return cross_section_image_to_svg(self, margin_mm=margin_mm)

    def to_commands(
        self,
        *,
        extrude_mm: float | None = None,
        plane: str = "xy",
        sketch_id: str = "image_profile_sk",
        sketch_name: str = "Image Profile",
        body_id: str | None = None,
        symmetric: bool = False,
        parametric: bool = False,
        length_param: str = "extrude_length",
        bore_param_prefix: str = "bore_diameter",
    ) -> list[dict[str, Any]]:
        entities: list[dict[str, Any]] = []
        profiles: list[dict[str, Any]] = []
        for idx, lp in enumerate(self.loops):
            if lp.is_circle and lp.circle_center_mm is not None and lp.circle_radius_mm is not None:
                eid = f"{lp.loop_id}_c"
                entities.append(
                    circle_entity(
                        eid,
                        [round(lp.circle_center_mm[0], 6), round(lp.circle_center_mm[1], 6)],
                        round(lp.circle_radius_mm, 6),
                    )
                )
                profiles.append(profile_loop(lp.loop_id, [eid], is_outer=lp.is_outer))
            elif lp.segments:
                eids: list[str] = []
                for k, seg in enumerate(lp.segments):
                    kind = seg.get("kind")
                    if kind == "arc":
                        eid = f"{lp.loop_id}_a_{k}"
                        c = seg["center_mm"]
                        s = seg["start_mm"]
                        e = seg["end_mm"]
                        entities.append(
                            {
                                "kind": "arc",
                                "id": eid,
                                "center_mm": [round(float(c[0]), 6), round(float(c[1]), 6)],
                                "start_mm": [round(float(s[0]), 6), round(float(s[1]), 6)],
                                "end_mm": [round(float(e[0]), 6), round(float(e[1]), 6)],
                                "ccw": bool(seg.get("ccw", True)),
                                "construction": False,
                            }
                        )
                        eids.append(eid)
                    else:
                        s = seg["start_mm"]
                        e = seg["end_mm"]
                        if math.hypot(float(e[0]) - float(s[0]), float(e[1]) - float(s[1])) <= 1e-6:
                            continue
                        eid = f"{lp.loop_id}_l_{k}"
                        eids.append(eid)
                        entities.append(
                            line_entity(
                                eid,
                                [round(float(s[0]), 6), round(float(s[1]), 6)],
                                [round(float(e[0]), 6), round(float(e[1]), 6)],
                            )
                        )
                if len(eids) >= 2:
                    profiles.append(profile_loop(lp.loop_id, eids, is_outer=lp.is_outer))
            else:
                pts = lp.points_mm
                eids = []
                for k in range(len(pts)):
                    p0 = pts[k]
                    p1 = pts[(k + 1) % len(pts)]
                    if math.hypot(p1[0] - p0[0], p1[1] - p0[1]) <= 1e-6:
                        continue
                    eid = f"{lp.loop_id}_l_{k}"
                    eids.append(eid)
                    entities.append(line_entity(eid, [round(p0[0], 6), round(p0[1], 6)], [round(p1[0], 6), round(p1[1], 6)]))
                if len(eids) >= 3:
                    profiles.append(profile_loop(lp.loop_id, eids, is_outer=lp.is_outer))

        cmds: list[dict[str, Any]] = [
            {
                "command": "create_sketch",
                "args": {
                    "node_id": sketch_id,
                    "name": sketch_name,
                    "plane": {"kind": "datum", "plane": plane.lower()},
                    "entities": entities,
                    "profiles": profiles,
                },
            }
        ]
        if extrude_mm is not None:
            if extrude_mm <= 0.0:
                raise ValueError("extrude_mm must be positive")
            cmds.append(
                {
                    "command": "extrude_sketch",
                    "args": {
                        "node_id": body_id or f"{sketch_id}_body",
                        "name": f"{sketch_name} Extrude",
                        "sketch": sketch_id,
                        "distance": {
                            "source": "literal",
                            "dimension": "length",
                            "value": float(extrude_mm),
                            "unit": "mm",
                        },
                        "symmetric": bool(symmetric),
                        "operation": "new_body",
                    },
                }
            )
        if parametric:
            return _parameterize_profile_commands(
                cmds,
                length_param=length_param,
                bore_param_prefix=bore_param_prefix,
            )
        return cmds


def _png_dimensions(data: bytes) -> tuple[int, int]:
    if data[:8] == b"\x89PNG\r\n\x1a\n" and len(data) >= 24:
        return struct.unpack(">II", data[16:24])
    return 0, 0


def _decode_png_stdlib(data: bytes) -> tuple[int, int, list[tuple[int, int, int]]]:
    """Minimal pure-stdlib PNG decoder (8-bit RGB/RGBA/Grayscale/GrayAlpha/Indexed)."""
    if data[:8] != b"\x89PNG\r\n\x1a\n":
        raise ValueError("Not a valid PNG signature")
    pos = 8
    width = height = bit_depth = color_type = 0
    palette: list[tuple[int, int, int]] = []
    idat_chunks: list[bytes] = []
    while pos + 8 <= len(data):
        length = struct.unpack(">I", data[pos : pos + 4])[0]
        ctype = data[pos + 4 : pos + 8]
        payload = data[pos + 8 : pos + 8 + length]
        pos += 12 + length
        if ctype == b"IHDR":
            width, height, bit_depth, color_type, _comp, _flt, interlace = struct.unpack(">IIBBBBB", payload)
            if bit_depth != 8 or interlace != 0:
                raise ValueError(f"Unsupported PNG format depth={bit_depth} interlace={interlace}")
        elif ctype == b"PLTE":
            palette = [(payload[i], payload[i + 1], payload[i + 2]) for i in range(0, len(payload) - 2, 3)]
        elif ctype == b"IDAT":
            idat_chunks.append(payload)
        elif ctype == b"IEND":
            break

    bpp_map = {0: 1, 2: 3, 3: 1, 4: 2, 6: 4}
    if color_type not in bpp_map:
        raise ValueError(f"Unsupported PNG color_type={color_type}")
    bpp = bpp_map[color_type]
    raw = zlib.decompress(b"".join(idat_chunks))
    stride = width * bpp
    recon = bytearray(height * stride)
    src = 0
    for y in range(height):
        flt = raw[src]
        src += 1
        row_off = y * stride
        prev_off = (y - 1) * stride
        for x in range(stride):
            v = raw[src + x]
            a = recon[row_off + x - bpp] if x >= bpp else 0
            b = recon[prev_off + x] if y > 0 else 0
            c = recon[prev_off + x - bpp] if (y > 0 and x >= bpp) else 0
            if flt == 0:
                p = 0
            elif flt == 1:
                p = a
            elif flt == 2:
                p = b
            elif flt == 3:
                p = (a + b) >> 1
            elif flt == 4:
                pa, pb, pc = abs(b - c), abs(a - c), abs(a + b - 2 * c)
                p = a if (pa <= pb and pa <= pc) else (b if pb <= pc else c)
            else:
                raise ValueError(f"Unsupported PNG filter {flt}")
            recon[row_off + x] = (v + p) & 0xFF
        src += stride

    pixels: list[tuple[int, int, int]] = []
    if color_type == 2:
        for i in range(0, len(recon), 3):
            pixels.append((recon[i], recon[i + 1], recon[i + 2]))
    elif color_type == 6:
        for i in range(0, len(recon), 4):
            alpha = recon[i + 3] / 255.0
            r = int(recon[i] * alpha + 255.0 * (1.0 - alpha))
            g = int(recon[i + 1] * alpha + 255.0 * (1.0 - alpha))
            b = int(recon[i + 2] * alpha + 255.0 * (1.0 - alpha))
            pixels.append((r, g, b))
    elif color_type == 0:
        for v in recon:
            pixels.append((v, v, v))
    elif color_type == 4:
        for i in range(0, len(recon), 2):
            alpha = recon[i + 1] / 255.0
            v = int(recon[i] * alpha + 255.0 * (1.0 - alpha))
            pixels.append((v, v, v))
    elif color_type == 3:
        for idx in recon:
            pixels.append(palette[idx] if idx < len(palette) else (255, 255, 255))
    return width, height, pixels


def _decode_rgb_image(image_source: str | Path | bytes) -> tuple[int, int, list[tuple[int, int, int]]]:
    data = Path(image_source).read_bytes() if isinstance(image_source, (str, Path)) else bytes(image_source)
    try:
        from PIL import Image  # type: ignore

        with Image.open(io.BytesIO(data)) as im:
            rgba = im.convert("RGBA")
            w, h = rgba.size
            bg = Image.new("RGBA", (w, h), (255, 255, 255, 255))
            comp = Image.alpha_composite(bg, rgba).convert("RGB")
            return w, h, list(comp.getdata())
    except ImportError:
        return _decode_png_stdlib(data)


def _resolve_zip_target(base_dir: str, target: str) -> str:
    clean = target.replace("\\", "/").lstrip("/")
    if clean.startswith("xl/"):
        return clean
    parts = [p for p in f"{base_dir}/{clean}".split("/") if p and p != "."]
    norm: list[str] = []
    for p in parts:
        if p == "..":
            if norm:
                norm.pop()
        else:
            norm.append(p)
    return "/".join(norm)


def extract_xlsx_profile_catalog(
    xlsx_path: str | Path,
    *,
    output_image_dir: str | Path | None = None,
    sheet_name: str | None = None,
) -> list[CatalogProfileRow]:
    """Extract metadata rows and embedded cross-section images from an `.xlsx` catalog.

    Supports both WPS `=DISPIMG("ID_...", 1)` (`xl/cellimages.xml`) and standard
    OOXML sheet drawings (`xl/drawings/drawing*.xml`).
    """
    path = Path(xlsx_path)
    out_dir = Path(output_image_dir) if output_image_dir is not None else None
    if out_dir is not None:
        out_dir.mkdir(parents=True, exist_ok=True)

    with zipfile.ZipFile(path, "r") as z:
        names = set(z.namelist())
        shared_strings: list[str] = []
        if "xl/sharedStrings.xml" in names:
            ss_root = ET.fromstring(z.read("xl/sharedStrings.xml"))
            for si in ss_root:
                if si.tag.endswith("si"):
                    shared_strings.append("".join(t.text or "" for t in si.iter() if t.tag.endswith("t")))

        # 1. WPS cellimages mapping (DISPIMG id -> zip media path)
        dispimg_map: dict[str, str] = {}
        if "xl/cellimages.xml" in names and "xl/_rels/cellimages.xml.rels" in names:
            ci_rels = ET.fromstring(z.read("xl/_rels/cellimages.xml.rels"))
            rid_map = {r.attrib["Id"]: r.attrib["Target"] for r in ci_rels}
            ci_root = ET.fromstring(z.read("xl/cellimages.xml"))
            for pic in ci_root.iter():
                if not pic.tag.endswith("pic"):
                    continue
                img_name = None
                rid = None
                for el in pic.iter():
                    if el.tag.endswith("cNvPr"):
                        img_name = el.attrib.get("name")
                    elif el.tag.endswith("blip"):
                        for k, v in el.attrib.items():
                            if k.endswith("embed"):
                                rid = v
                if img_name and rid and rid in rid_map:
                    dispimg_map[img_name] = _resolve_zip_target("xl", rid_map[rid])

        # 2. Workbook sheets
        wb_sheets: list[tuple[str, str]] = []
        if "xl/workbook.xml" in names and "xl/_rels/workbook.xml.rels" in names:
            wb_rels = {
                r.attrib["Id"]: r.attrib["Target"]
                for r in ET.fromstring(z.read("xl/_rels/workbook.xml.rels"))
            }
            wb_root = ET.fromstring(z.read("xl/workbook.xml"))
            for el in wb_root.iter():
                if el.tag.endswith("sheet"):
                    sname = el.attrib.get("name", "")
                    rid = next((v for k, v in el.attrib.items() if k.endswith("id")), None)
                    if rid and rid in wb_rels:
                        wb_sheets.append((sname, _resolve_zip_target("xl", wb_rels[rid])))
        if not wb_sheets:
            wb_sheets = [
                (Path(n).stem, n)
                for n in sorted(names)
                if n.startswith("xl/worksheets/sheet") and n.endswith(".xml")
            ]

        rows_out: list[CatalogProfileRow] = []
        for cur_sheet_name, sheet_xml_path in wb_sheets:
            if sheet_name is not None and cur_sheet_name != sheet_name:
                continue
            if sheet_xml_path not in names:
                continue

            # Optional standard OOXML anchored drawings per sheet (0-based row -> media path)
            drawing_row_media: dict[int, str] = {}
            sheet_file = Path(sheet_xml_path).name
            sheet_rels_path = f"xl/worksheets/_rels/{sheet_file}.rels"
            if sheet_rels_path in names:
                s_rels = ET.fromstring(z.read(sheet_rels_path))
                for rel in s_rels:
                    if rel.attrib.get("Type", "").endswith("/drawing"):
                        drawing_path = _resolve_zip_target("xl/worksheets", rel.attrib["Target"])
                        if drawing_path in names:
                            d_file = Path(drawing_path).name
                            d_rels_path = f"xl/drawings/_rels/{d_file}.rels"
                            d_rid_map: dict[str, str] = {}
                            if d_rels_path in names:
                                for drel in ET.fromstring(z.read(d_rels_path)):
                                    d_rid_map[drel.attrib["Id"]] = _resolve_zip_target(
                                        "xl/drawings", drel.attrib["Target"]
                                    )
                            d_root = ET.fromstring(z.read(drawing_path))
                            for anchor in d_root:
                                if not (anchor.tag.endswith("twoCellAnchor") or anchor.tag.endswith("oneCellAnchor")):
                                    continue
                                row0: int | None = None
                                rid = None
                                for ch in anchor:
                                    if ch.tag.endswith("from"):
                                        for fc in ch:
                                            if fc.tag.endswith("row") and fc.text and fc.text.strip().isdigit():
                                                row0 = int(fc.text.strip())
                                    elif ch.tag.endswith("pic"):
                                        for el in ch.iter():
                                            if el.tag.endswith("blip"):
                                                for k, v in el.attrib.items():
                                                    if k.endswith("embed"):
                                                        rid = v
                                if row0 is not None and rid and rid in d_rid_map:
                                    drawing_row_media[row0 + 1] = d_rid_map[rid]

            s_root = ET.fromstring(z.read(sheet_xml_path))
            parsed_rows: list[tuple[int, dict[str, tuple[str, str]]]] = []
            for row_el in s_root.iter():
                if not row_el.tag.endswith("row"):
                    continue
                rnum = int(row_el.attrib.get("r", "0") or "0")
                cells: dict[str, tuple[str, str]] = {}
                for c in row_el:
                    if not c.tag.endswith("c"):
                        continue
                    col = "".join(ch for ch in c.attrib.get("r", "") if ch.isalpha())
                    ctype = c.attrib.get("t", "")
                    val = ""
                    formula = ""
                    for ch in c:
                        if ch.tag.endswith("v") and ch.text is not None:
                            val = ch.text
                        elif ch.tag.endswith("f") and ch.text is not None:
                            formula = ch.text
                        elif ch.tag.endswith("is"):
                            val = "".join(t.text or "" for t in ch.iter() if t.tag.endswith("t"))
                    if ctype == "s" and val.isdigit() and int(val) < len(shared_strings):
                        val = shared_strings[int(val)]
                    if val or formula:
                        cells[col] = (val.strip(), formula.strip())
                if cells:
                    parsed_rows.append((rnum, cells))

            # Detect header row by choosing the row in parsed_rows[:12] with the most column matches (>= 2)
            header_row_idx = 0
            best_header_score = 0
            col_seq, col_std, col_code, col_sup, col_surf, col_img, col_rem = (
                "A", "B", "C", "D", "E", "F", "G"
            )
            for rnum, cells in parsed_rows[:12]:
                texts = {col: val for col, (val, _) in cells.items()}
                cand = {
                    "seq": None,
                    "std": None,
                    "code": None,
                    "sup": None,
                    "surf": None,
                    "img": None,
                    "rem": None,
                }
                for col, txt in texts.items():
                    tl = txt.lower().strip()
                    if not tl:
                        continue
                    if ("序号" in tl or tl in {"no", "id"}) and cand["seq"] is None:
                        cand["seq"] = col
                    elif ("标准" in tl or "standard" in tl or "规格" in tl) and cand["std"] is None:
                        cand["std"] = col
                    elif ("编号" in tl or "code" in tl or "型号" in tl) and cand["code"] is None:
                        cand["code"] = col
                    elif ("供货" in tl or "supplier" in tl) and cand["sup"] is None:
                        cand["sup"] = col
                    elif ("表面" in tl or "surface" in tl) and cand["surf"] is None:
                        cand["surf"] = col
                    elif ("截面" in tl or "图" in tl or "image" in tl) and cand["img"] is None:
                        cand["img"] = col
                    elif ("备注" in tl or "remark" in tl or "note" in tl) and cand["rem"] is None:
                        cand["rem"] = col
                score = sum(1 for v in cand.values() if v is not None)
                if score > best_header_score and score >= 2:
                    best_header_score = score
                    header_row_idx = rnum
                    col_seq = cand["seq"] or col_seq
                    col_std = cand["std"] or col_std
                    col_code = cand["code"] or col_code
                    col_sup = cand["sup"] or col_sup
                    col_surf = cand["surf"] or col_surf
                    col_img = cand["img"] or col_img
                    col_rem = cand["rem"] or col_rem

            for rnum, cells in parsed_rows:
                if rnum <= header_row_idx:
                    continue
                seq = cells.get(col_seq, ("", ""))[0]
                std = cells.get(col_std, ("", ""))[0]
                code = cells.get(col_code, ("", ""))[0]
                supplier = cells.get(col_sup, ("", ""))[0]
                surface = cells.get(col_surf, ("", ""))[0]
                remark = cells.get(col_rem, ("", ""))[0]
                img_cell = cells.get(col_img, ("", ""))
                disp_text = f"{img_cell[1]} {img_cell[0]}"
                media_path = ""
                m_disp = re.search(r'(ID_[A-Za-z0-9]+)', disp_text)
                if m_disp and m_disp.group(1) in dispimg_map:
                    media_path = dispimg_map[m_disp.group(1)]
                elif rnum in drawing_row_media:
                    media_path = drawing_row_media[rnum]

                if not code and not media_path:
                    continue

                img_bytes = z.read(media_path) if media_path and media_path in names else b""
                w_px, h_px = _png_dimensions(img_bytes)
                saved_path: str | None = None
                if out_dir is not None and img_bytes:
                    safe_code = re.sub(r"[^A-Za-z0-9_-]+", "_", code or f"row_{rnum}").strip("_")
                    prefix = f"{int(seq):03d}_" if seq.isdigit() else f"r{rnum:03d}_"
                    ext = Path(media_path).suffix or ".png"
                    target_file = out_dir / f"{prefix}{safe_code}{ext}"
                    target_file.write_bytes(img_bytes)
                    saved_path = str(target_file)

                rows_out.append(
                    CatalogProfileRow(
                        row_index=rnum,
                        seq=seq or str(rnum),
                        standard_name=std,
                        code=code or std or f"ROW_{rnum}",
                        supplier=supplier,
                        surface=surface,
                        remark=remark,
                        sheet_name=cur_sheet_name,
                        media_path=media_path,
                        image_bytes=img_bytes,
                        width_px=w_px,
                        height_px=h_px,
                        image_path=saved_path,
                    )
                )

        return rows_out


def _connected_components(mask: list[bytearray], w: int, h: int) -> list[tuple[int, int, int, int, list[tuple[int, int]]]]:
    seen = [bytearray(w) for _ in range(h)]
    comps: list[tuple[int, int, int, int, list[tuple[int, int]]]] = []
    for y0 in range(h):
        for x0 in range(w):
            if not mask[y0][x0] or seen[y0][x0]:
                continue
            q = deque([(x0, y0)])
            seen[y0][x0] = 1
            pts: list[tuple[int, int]] = []
            x_min = x_max = x0
            y_min = y_max = y0
            while q:
                cx, cy = q.popleft()
                pts.append((cx, cy))
                if cx < x_min:
                    x_min = cx
                if cx > x_max:
                    x_max = cx
                if cy < y_min:
                    y_min = cy
                if cy > y_max:
                    y_max = cy
                for dy in (-1, 0, 1):
                    ny = cy + dy
                    if 0 <= ny < h:
                        row_m = mask[ny]
                        row_s = seen[ny]
                        for dx in (-1, 0, 1):
                            if dx == 0 and dy == 0:
                                continue
                            nx = cx + dx
                            if 0 <= nx < w and row_m[nx] and not row_s[nx]:
                                row_s[nx] = 1
                                q.append((nx, ny))
            comps.append((x_min, y_min, x_max, y_max, pts))
    return comps


def _extract_style_b_mask(
    rgb: list[tuple[int, int, int]], w: int, h: int, *, allow_multi_body: bool = False
) -> tuple[list[bytearray], bool]:
    """Detect uniform flat-gray metal fill (Style B) and bridge hairline centerlines."""
    lums = [0] * (w * h)
    chromas = [0] * (w * h)
    for i, (r, g, b) in enumerate(rgb):
        lums[i] = (r + g + b) // 3
        chromas[i] = max(r, g, b) - min(r, g, b)

    flat_seeds: list[tuple[int, int, int]] = []
    hist: dict[int, int] = {}
    for y in range(1, h - 1):
        row = y * w
        for x in range(1, w - 1):
            idx = row + x
            lum = lums[idx]
            if chromas[idx] > 14 or not (185 <= lum <= 246):
                continue
            if (
                abs(lum - lums[idx - 1]) <= 6
                and abs(lum - lums[idx + 1]) <= 6
                and abs(lum - lums[idx - w]) <= 6
                and abs(lum - lums[idx + w]) <= 6
            ):
                flat_seeds.append((x, y, lum))
                hist[lum] = hist.get(lum, 0) + 1

    if len(flat_seeds) < 40:
        return [bytearray(w) for _ in range(h)], False

    modal_lum = max(hist.items(), key=lambda kv: kv[1])[0]
    gray_seed = [bytearray(w) for _ in range(h)]
    q: deque[tuple[int, int]] = deque()
    for sx, sy, lum in flat_seeds:
        if abs(lum - modal_lum) <= 14:
            gray_seed[sy][sx] = 1
            q.append((sx, sy))

    while q:
        cx, cy = q.popleft()
        for dy in (-1, 0, 1):
            ny = cy + dy
            if not (0 <= ny < h):
                continue
            nrow = ny * w
            for dx in (-1, 0, 1):
                if dx == 0 and dy == 0:
                    continue
                nx = cx + dx
                if not (0 <= nx < w) or gray_seed[ny][nx]:
                    continue
                idx = nrow + nx
                if chromas[idx] <= 20 and abs(lums[idx] - modal_lum) <= 15:
                    gray_seed[ny][nx] = 1
                    q.append((nx, ny))

    # Bridge dark outline & dashed centerline gaps up to 4px wide inside gray-bounded walls.
    filled = [bytearray(row) for row in gray_seed]
    for y in range(h):
        row = y * w
        for x in range(w):
            if gray_seed[y][x]:
                continue
            idx = row + x
            if chromas[idx] > 28 or lums[idx] >= 246:
                continue
            has_l = any(0 <= x - k and gray_seed[y][x - k] for k in range(1, 5))
            has_r = any(x + k < w and gray_seed[y][x + k] for k in range(1, 5))
            has_u = any(0 <= y - k and gray_seed[y - k][x] for k in range(1, 5))
            has_d = any(y + k < h and gray_seed[y + k][x] for k in range(1, 5))
            if (has_l and has_r) or (has_u and has_d):
                filled[y][x] = 1

    # Absorb single-pixel dark border directly 4-adjacent to gray metal fill.
    final_mask = [bytearray(row) for row in filled]
    for y in range(1, h - 1):
        row = y * w
        for x in range(1, w - 1):
            if filled[y][x]:
                continue
            idx = row + x
            if chromas[idx] > 24 or lums[idx] >= 190:
                continue
            if filled[y - 1][x] or filled[y + 1][x] or filled[y][x - 1] or filled[y][x + 1]:
                adj_gray = sum(
                    1
                    for dy in (-1, 0, 1)
                    for dx in (-1, 0, 1)
                    if (dx or dy) and gray_seed[y + dy][x + dx]
                )
                if adj_gray >= 2:
                    final_mask[y][x] = 1

    # Filter connected components: keep primary structural body (excluding top/bottom banners)
    comps = _connected_components(final_mask, w, h)
    if not comps:
        return final_mask, False
    comps.sort(key=lambda c: len(c[4]), reverse=True)
    best_idx = 0
    for idx, (x0, y0, x1, y1, pts) in enumerate(comps):
        bw = x1 - x0 + 1
        bh = y1 - y0 + 1
        area_ratio = len(pts) / float(max(1, bw * bh))
        is_banner = (y1 < 0.25 * h or y0 > 0.78 * h) and bh < 0.14 * h and bw > 0.45 * w and area_ratio > 0.82
        if not is_banner:
            best_idx = idx
            break
    main_x0, main_y0, main_x1, main_y1, main_pts = comps[best_idx]
    out = [bytearray(w) for _ in range(h)]
    for x, y in main_pts:
        out[y][x] = 1
    if allow_multi_body:
        pad_x = max(8, int(0.08 * (main_x1 - main_x0 + 1)))
        pad_y = max(8, int(0.08 * (main_y1 - main_y0 + 1)))
        min_keep = max(25, int(0.04 * len(main_pts)))
        for x0, y0, x1, y1, pts in comps:
            if len(pts) < min_keep:
                continue
            if (
                x0 >= main_x0 - pad_x
                and x1 <= main_x1 + pad_x
                and y0 >= main_y0 - pad_y
                and y1 <= main_y1 + pad_y
            ):
                for x, y in pts:
                    out[y][x] = 1
    return out, True


def _extract_thin_wall_mask(
    rgb: list[tuple[int, int, int]], w: int, h: int, *, allow_multi_body: bool = False
) -> tuple[list[bytearray], bool]:
    """Recover thin-wall C/U/hat-channel metal fills bounded by dark outlines and white background."""
    if w < 8 or h < 8:
        return [bytearray(w) for _ in range(h)], False

    lums = [(r + g + b) // 3 for r, g, b in rgb]
    chromas = [max(r, g, b) - min(r, g, b) for r, g, b in rgb]

    seed = [bytearray(w) for _ in range(h)]
    seed_count = 0
    for y in range(2, h - 2):
        row = y * w
        for x in range(2, w - 2):
            idx = row + x
            lum = lums[idx]
            if chromas[idx] > 18 or not (172 <= lum <= 226):
                continue
            lu, ld, ll, lr = lums[idx - w], lums[idx + w], lums[idx - 1], lums[idx + 1]
            lu2, ld2, ll2, lr2 = lums[idx - 2 * w], lums[idx + 2 * w], lums[idx - 2], lums[idx + 2]
            flat4 = max(abs(lum - lu), abs(lum - ld), abs(lum - ll), abs(lum - lr)) <= 10
            thin_v = (
                (abs(lum - lu) <= 18 or abs(lum - ld) <= 18)
                and ll < 198
                and lr < 198
                and ll2 >= 225
                and lr2 >= 225
            )
            thin_h = (
                (abs(lum - ll) <= 18 or abs(lum - lr) <= 18)
                and lu < 198
                and ld < 198
                and lu2 >= 225
                and ld2 >= 225
            )
            if flat4 or thin_v or thin_h:
                seed[y][x] = 1
                seed_count += 1

    if seed_count < 16:
        return [bytearray(w) for _ in range(h)], False

    # Bounded 3-step BFS bridges thin-wall bend corners where 2px outer white guard doesn't hold.
    q: deque[tuple[int, int, int]] = deque(
        (x, y, 0) for y in range(h) for x in range(w) if seed[y][x]
    )
    while q:
        cx, cy, depth = q.popleft()
        if depth >= 3:
            continue
        for dy in (-1, 0, 1):
            ny = cy + dy
            if not (1 <= ny < h - 1):
                continue
            nrow = ny * w
            for dx in (-1, 0, 1):
                nx = cx + dx
                if not (1 <= nx < w - 1) or seed[ny][nx]:
                    continue
                idx = nrow + nx
                if chromas[idx] <= 18 and 172 <= lums[idx] <= 226:
                    seed[ny][nx] = 1
                    q.append((nx, ny, depth + 1))

    # Bridge 1-4px centerline/outline crossings inside gray-bounded walls.
    filled = [bytearray(row) for row in seed]
    for y in range(1, h - 1):
        row = y * w
        for x in range(1, w - 1):
            if seed[y][x]:
                continue
            idx = row + x
            if chromas[idx] > 28 or lums[idx] >= 242:
                continue
            has_l = any(0 <= x - k and seed[y][x - k] for k in range(1, 5))
            has_r = any(x + k < w and seed[y][x + k] for k in range(1, 5))
            has_u = any(0 <= y - k and seed[y - k][x] for k in range(1, 5))
            has_d = any(y + k < h and seed[y + k][x] for k in range(1, 5))
            has_diag = (seed[y - 1][x - 1] and seed[y + 1][x + 1]) or (
                seed[y - 1][x + 1] and seed[y + 1][x - 1]
            )
            if (has_l and has_r) or (has_u and has_d) or has_diag:
                filled[y][x] = 1

    # Absorb 1px dark border 4-adjacent to filled wall.
    mask = [bytearray(row) for row in filled]
    for y in range(1, h - 1):
        row = y * w
        for x in range(1, w - 1):
            if filled[y][x]:
                continue
            idx = row + x
            if chromas[idx] <= 24 and lums[idx] < 195:
                if filled[y - 1][x] or filled[y + 1][x] or filled[y][x - 1] or filled[y][x + 1]:
                    adj = sum(
                        1
                        for dy in (-1, 0, 1)
                        for dx in (-1, 0, 1)
                        if (dx or dy) and filled[y + dy][x + dx]
                    )
                    if adj >= 2:
                        mask[y][x] = 1

    comps = _connected_components(mask, w, h)
    if not comps:
        return [bytearray(w) for _ in range(h)], False
    comps.sort(key=lambda c: len(c[4]), reverse=True)
    best_idx = 0
    for idx, (x0, y0, x1, y1, pts) in enumerate(comps):
        bw = x1 - x0 + 1
        bh = y1 - y0 + 1
        area_ratio = len(pts) / float(max(1, bw * bh))
        is_banner = (y1 < 0.25 * h or y0 > 0.78 * h) and bh < 0.14 * h and bw > 0.45 * w and area_ratio > 0.82
        if not is_banner:
            best_idx = idx
            break
    main_x0, main_y0, main_x1, main_y1, main_pts = comps[best_idx]
    if len(main_pts) < 25:
        return [bytearray(w) for _ in range(h)], False

    out = [bytearray(w) for _ in range(h)]
    for x, y in main_pts:
        out[y][x] = 1
    if allow_multi_body:
        pad_x = max(8, int(0.08 * (main_x1 - main_x0 + 1)))
        pad_y = max(8, int(0.08 * (main_y1 - main_y0 + 1)))
        min_keep = max(25, int(0.04 * len(main_pts)))
        for x0, y0, x1, y1, pts in comps:
            if len(pts) < min_keep:
                continue
            if (
                x0 >= main_x0 - pad_x
                and x1 <= main_x1 + pad_x
                and y0 >= main_y0 - pad_y
                and y1 <= main_y1 + pad_y
            ):
                for x, y in pts:
                    out[y][x] = 1
    return out, True


def _detect_cross_section_roi_rgb(
    w: int, h: int, rgb: list[tuple[int, int, int]]
) -> tuple[int, int, int, int] | None:
    """Locate the cross-section sub-diagram on a composite multi-view engineering sheet."""
    if w < 48 or h < 32:
        return None

    fg = [bytearray(w) for _ in range(h)]
    gray = [bytearray(w) for _ in range(h)]
    for y in range(h):
        row = y * w
        row_fg = fg[y]
        row_gr = gray[y]
        for x in range(w):
            r, g, b = rgb[row + x]
            lum = (r + g + b) // 3
            ch = max(r, g, b) - min(r, g, b)
            if lum < 238 or ch > 22:
                row_fg[x] = 1
            if ch <= 20 and 180 <= lum <= 246:
                row_gr[x] = 1

    # Skip upper title/table band if separated by a clean horizontal whitespace gap
    row_cnt = [sum(fg[y]) for y in range(h)]
    band_y0 = 0
    quiet_row_thresh = max(2, int(0.01 * w))
    for y in range(int(0.15 * h), int(0.42 * h)):
        if row_cnt[y] <= quiet_row_thresh and sum(row_cnt[:y]) > 20:
            if all(row_cnt[yy] <= quiet_row_thresh for yy in range(y, min(h, y + 4))):
                band_y0 = y + 4
                break

    col_cnt = [sum(fg[y][x] for y in range(band_y0, h)) for x in range(w)]
    gap_thresh = max(6, int(0.012 * w))
    runs: list[tuple[int, int]] = []
    cur_s: int | None = None
    quiet = 0
    for x in range(w):
        if col_cnt[x] > 1:
            if cur_s is None:
                cur_s = x
            quiet = 0
        else:
            if cur_s is not None:
                quiet += 1
                if quiet >= gap_thresh:
                    runs.append((cur_s, x - quiet))
                    cur_s = None
                    quiet = 0
    if cur_s is not None:
        runs.append((cur_s, w - 1 - quiet))

    candidates: list[tuple[int, int, int, int, float, int]] = []
    min_vw = max(16, int(0.05 * w))
    min_vh = max(20, int(0.20 * h))
    for rx0, rx1 in runs:
        if rx1 - rx0 + 1 < min_vw:
            continue
        ys = [y for y in range(band_y0, h) if any(fg[y][x] for x in range(rx0, rx1 + 1))]
        if not ys:
            continue
        ry0, ry1 = min(ys), max(ys)
        if ry1 - ry0 + 1 < min_vh:
            continue
        if ry0 > 0.72 * h and (rx0 > 0.72 * w or rx1 < 0.28 * w):
            continue

        # Measure primary structural body aspect inside this view
        sub_gray = [bytearray(rx1 - rx0 + 1) for _ in range(ry1 - ry0 + 1)]
        for yy in range(ry0, ry1 + 1):
            src_g = gray[yy]
            dst_g = sub_gray[yy - ry0]
            for xx in range(rx0, rx1 + 1):
                dst_g[xx - rx0] = src_g[xx]
        g_comps = _connected_components(sub_gray, rx1 - rx0 + 1, ry1 - ry0 + 1)
        if g_comps:
            gx0, gy0, gx1, gy1, g_pts = max(g_comps, key=lambda c: len(c[4]))
            comp_asp = (gx1 - gx0 + 1) / float(max(1, gy1 - gy0 + 1))
            comp_area = len(g_pts)
        else:
            comp_asp = (rx1 - rx0 + 1) / float(max(1, ry1 - ry0 + 1))
            comp_area = sum(fg[yy][xx] for yy in range(ry0, ry1 + 1) for xx in range(rx0, rx1 + 1))
        candidates.append((rx0, ry0, rx1, ry1, comp_asp, comp_area))

    if len(candidates) < 2:
        return None

    def _view_score(item: tuple[int, int, int, int, float, int]) -> tuple[int, float, int]:
        rx0, ry0, rx1, ry1, comp_asp, comp_area = item
        vw = rx1 - rx0 + 1
        vh = ry1 - ry0 + 1
        view_asp = vw / float(max(1, vh))
        is_wide_side_view = (comp_asp >= 2.5) or (view_asp >= 2.5 and vw > 0.35 * w)
        is_compact = 0.20 <= view_asp <= 2.20
        return (
            0 if is_wide_side_view else (2 if is_compact else 1),
            -abs(view_asp - 1.0),
            comp_area,
        )

    best = max(candidates, key=_view_score)
    bx0, by0, bx1, by1, _, _ = best
    return (max(0, bx0 - 4), max(0, by0 - 4), min(w, bx1 + 5), min(h, by1 + 5))


def detect_cross_section_roi(image_source: str | Path | bytes) -> tuple[int, int, int, int] | None:
    """Detect the cross-section sub-diagram ROI `(x0, y0, x1, y1)` on a composite sheet."""
    w, h, rgb = _decode_rgb_image(image_source)
    return _detect_cross_section_roi_rgb(w, h, rgb)


def _extract_style_a_mask(rgb: list[tuple[int, int, int]], w: int, h: int) -> list[bytearray]:
    """Extract solid region via parity flood-fill on closed dark outlines (Style A)."""
    ink = [bytearray(w) for _ in range(h)]
    colored = [bytearray(w) for _ in range(h)]
    for y in range(h):
        base = y * w
        for x in range(w):
            r, g, b = rgb[base + x]
            chroma = max(r, g, b) - min(r, g, b)
            lum = (r + g + b) // 3
            if chroma > 28:
                colored[y][x] = 1
            elif lum < 185:
                ink[y][x] = 1

    # Heal 1-2px crossings (H/V/diag) where colored dimension lines erased a black outline pixel
    ink_healed = [bytearray(row) for row in ink]
    for y in range(1, h - 1):
        for x in range(1, w - 1):
            if ink[y][x] or not colored[y][x]:
                continue
            if (
                (ink[y][x - 1] and ink[y][x + 1])
                or (ink[y - 1][x] and ink[y + 1][x])
                or (ink[y - 1][x - 1] and ink[y + 1][x + 1])
                or (ink[y - 1][x + 1] and ink[y + 1][x - 1])
            ):
                ink_healed[y][x] = 1
    ink = ink_healed

    # Keep primary structural outline + inner closed features strictly inside main bbox
    comps = _connected_components(ink, w, h)
    if not comps:
        return [bytearray(w) for _ in range(h)]
    comps.sort(key=lambda c: len(c[4]), reverse=True)
    main_idx = 0
    for idx, (x0, y0, x1, y1, pts) in enumerate(comps):
        bw = x1 - x0 + 1
        bh = y1 - y0 + 1
        full_border = x0 <= 4 and y0 <= 4 and x1 >= w - 5 and y1 >= h - 5 and len(pts) < 0.08 * bw * bh
        if not full_border:
            main_idx = idx
            break
    largest_x0, largest_y0, largest_x1, largest_y1, largest_pts = comps[main_idx]

    wall = [bytearray(w) for _ in range(h)]
    for x, y in largest_pts:
        wall[y][x] = 1
    for idx, (x0, y0, x1, y1, pts) in enumerate(comps):
        if idx == main_idx or len(pts) < 10:
            continue
        inside_main = (
            x0 >= largest_x0 + 2
            and x1 <= largest_x1 - 2
            and y0 >= largest_y0 + 2
            and y1 <= largest_y1 - 2
        )
        if inside_main:
            for x, y in pts:
                wall[y][x] = 1

    # Close tiny 1px outline pinholes
    closed_wall = [bytearray(row) for row in wall]
    for y in range(1, h - 1):
        for x in range(1, w - 1):
            if not wall[y][x]:
                if (
                    (wall[y][x - 1] and wall[y][x + 1])
                    or (wall[y - 1][x] and wall[y + 1][x])
                    or (wall[y - 1][x - 1] and wall[y + 1][x + 1])
                    or (wall[y - 1][x + 1] and wall[y + 1][x - 1])
                ):
                    closed_wall[y][x] = 1

    # Region BFS by parity layers separated by closed_wall:
    # layer 0 = exterior from border; layer 1 = inside outer contour (solid); layer 2 = hole ...
    region_layer = [[-1] * w for _ in range(h)]
    q0: deque[tuple[int, int]] = deque()
    for x in range(w):
        for y in (0, h - 1):
            if not closed_wall[y][x] and region_layer[y][x] == -1:
                region_layer[y][x] = 0
                q0.append((x, y))
    for y in range(h):
        for x in (0, w - 1):
            if not closed_wall[y][x] and region_layer[y][x] == -1:
                region_layer[y][x] = 0
                q0.append((x, y))

    frontier = q0
    cur_layer = 0
    while frontier:
        next_layer_seeds: deque[tuple[int, int]] = deque()
        while frontier:
            cx, cy = frontier.popleft()
            for dx, dy in ((1, 0), (-1, 0), (0, 1), (0, -1)):
                nx, ny = cx + dx, cy + dy
                if 0 <= nx < w and 0 <= ny < h and region_layer[ny][nx] == -1:
                    if closed_wall[ny][nx]:
                        region_layer[ny][nx] = -2
                        # Look just across 1-2px wall thickness
                        for step in (1, 2, 3):
                            tx, ty = nx + dx * step, ny + dy * step
                            if 0 <= tx < w and 0 <= ty < h and not closed_wall[ty][tx] and region_layer[ty][tx] == -1:
                                region_layer[ty][tx] = cur_layer + 1
                                next_layer_seeds.append((tx, ty))
                                break
                    else:
                        region_layer[ny][nx] = cur_layer
                        frontier.append((nx, ny))
        cur_layer += 1
        frontier = next_layer_seeds

    solid = [bytearray(w) for _ in range(h)]
    for y in range(h):
        for x in range(w):
            if closed_wall[y][x] or (region_layer[y][x] > 0 and region_layer[y][x] % 2 == 1):
                solid[y][x] = 1
    return solid


def _remove_isolated_specks(mask: list[bytearray], w: int, h: int, min_px: int = 12) -> list[bytearray]:
    comps = _connected_components(mask, w, h)
    if not comps:
        return mask
    comps.sort(key=lambda c: len(c[4]), reverse=True)
    keep = max(min_px, int(0.02 * len(comps[0][4])))
    out = [bytearray(w) for _ in range(h)]
    for _, _, _, _, pts in comps:
        if len(pts) >= keep:
            for x, y in pts:
                out[y][x] = 1
    return out


def _trace_contours_marching_squares(mask: list[bytearray], w: int, h: int) -> list[list[tuple[float, float]]]:
    """Trace exact non-self-intersecting closed contours via directed boundary edges."""
    # Padded grid (w+2) x (h+2) so shape never touches edge
    def inside(gx: int, gy: int) -> bool:
        ix, iy = gx - 1, gy - 1
        if 0 <= ix < w and 0 <= iy < h:
            return bool(mask[iy][ix])
        return False

    pw, ph = w + 2, h + 2
    edges: dict[tuple[int, int], list[tuple[int, int]]] = {}

    def add_edge(a: tuple[int, int], b: tuple[int, int]) -> None:
        edges.setdefault(a, []).append(b)

    # Emit CW cell-corner edges around foreground pixels in image coords (x right, y down) ->
    # after Y flip this becomes CCW outer boundaries and CW inner holes.
    for gy in range(ph):
        for gx in range(pw):
            if not inside(gx, gy):
                continue
            if not inside(gx, gy - 1):  # top edge: left -> right
                add_edge((gx, gy), (gx + 1, gy))
            if not inside(gx + 1, gy):  # right edge: top -> bottom
                add_edge((gx + 1, gy), (gx + 1, gy + 1))
            if not inside(gx, gy + 1):  # bottom edge: right -> left
                add_edge((gx + 1, gy + 1), (gx, gy + 1))
            if not inside(gx - 1, gy):  # left edge: bottom -> top
                add_edge((gx, gy + 1), (gx, gy))

    loops: list[list[tuple[float, float]]] = []
    while edges:
        start = next(iter(edges))
        nxt_list = edges[start]
        nxt = nxt_list.pop()
        if not nxt_list:
            edges.pop(start)
        ring = [start]
        prev = start
        cur = nxt
        while cur != start:
            ring.append(cur)
            cand = edges.get(cur)
            if not cand:
                break
            # Prefer turning left to resolve figure-8 corners cleanly without crossing
            dx, dy = cur[0] - prev[0], cur[1] - prev[1]
            if len(cand) > 1:
                # Choose outgoing direction with highest right-hand-rule turn around interior
                def turn_rank(p_out: tuple[int, int]) -> int:
                    ox, oy = p_out[0] - cur[0], p_out[1] - cur[1]
                    cross = dx * oy - dy * ox
                    dot = dx * ox + dy * oy
                    if cross < 0:
                        return 0
                    if dot > 0:
                        return 1
                    return 2

                cand.sort(key=turn_rank)
            chosen = cand.pop(0)
            if not cand:
                edges.pop(cur)
            prev, cur = cur, chosen
        # Split any figure-8 pinch where a checkerboard corner is visited twice into simple cycles
        stack: list[tuple[int, int]] = []
        pos_map: dict[tuple[int, int], int] = {}
        for pt in ring:
            if pt in pos_map:
                idx_start = pos_map[pt]
                sub = stack[idx_start:]
                for old_p in sub:
                    pos_map.pop(old_p, None)
                del stack[idx_start:]
                if len(sub) >= 4:
                    loops.append([(float(x - 1), float(y - 1)) for x, y in sub])
            pos_map[pt] = len(stack)
            stack.append(pt)
        if len(stack) >= 4:
            loops.append([(float(x - 1), float(y - 1)) for x, y in stack])
    return loops


def _rdp_open(pts: list[tuple[float, float]], eps: float) -> list[tuple[float, float]]:
    if len(pts) <= 2:
        return list(pts)
    ax, ay = pts[0]
    bx, by = pts[-1]
    abx, aby = bx - ax, by - ay
    ab_len = math.hypot(abx, aby)
    max_d = -1.0
    max_i = 0
    for i in range(1, len(pts) - 1):
        px, py = pts[i]
        if ab_len <= 1e-12:
            d = math.hypot(px - ax, py - ay)
        else:
            d = abs(abx * (py - ay) - aby * (px - ax)) / ab_len
        if d > max_d:
            max_d = d
            max_i = i
    if max_d > eps:
        left = _rdp_open(pts[: max_i + 1], eps)
        right = _rdp_open(pts[max_i:], eps)
        return left[:-1] + right
    return [pts[0], pts[-1]]


def _regularize_ring_for_brep(poly: list[tuple[float, float]]) -> list[tuple[float, float]]:
    """Collapse micro staircase glitches and chamfer acute <75deg knife-edges in mm."""
    work = list(poly)
    # Pass 1: iteratively prune micro-edges and sharp spike tips
    changed = True
    while changed and len(work) > 3:
        changed = False
        m = len(work)
        for i in range(m):
            prev_p = work[(i - 1) % m]
            cur_p = work[i]
            next_p = work[(i + 1) % m]
            ux, uy = cur_p[0] - prev_p[0], cur_p[1] - prev_p[1]
            vx, vy = next_p[0] - cur_p[0], next_p[1] - cur_p[1]
            lu, lv = math.hypot(ux, uy), math.hypot(vx, vy)
            if lu <= 1e-9 or lv <= 1e-9:
                cand = work[:i] + work[i + 1 :]
                work = cand
                changed = True
                break
            dot = (ux * vx + uy * vy) / (lu * lv)
            if min(lu, lv) < 0.22 or (dot < -0.58 and min(lu, lv) < 1.8):
                cand = work[:i] + work[i + 1 :]
                if not _has_self_intersection(cand) and abs(_signed_area(cand)) > 1e-3:
                    work = cand
                    changed = True
                    break

    # Pass 2: chamfer remaining acute knife-edge corners so DFM ray-beams never hit <0.05mm wedges
    beveled: list[tuple[float, float]] = []
    m = len(work)
    for i in range(m):
        prev_p = work[(i - 1) % m]
        cur_p = work[i]
        next_p = work[(i + 1) % m]
        ux, uy = cur_p[0] - prev_p[0], cur_p[1] - prev_p[1]
        vx, vy = next_p[0] - cur_p[0], next_p[1] - cur_p[1]
        lu, lv = math.hypot(ux, uy), math.hypot(vx, vy)
        if lu > 0.45 and lv > 0.45:
            dot = (ux * vx + uy * vy) / (lu * lv)
            if dot < -0.25:
                t = min(0.35, 0.28 * min(lu, lv))
                p_in = (cur_p[0] - t * (ux / lu), cur_p[1] - t * (uy / lu))
                p_out = (cur_p[0] + t * (vx / lv), cur_p[1] + t * (vy / lv))
                beveled.extend([p_in, p_out])
                continue
        beveled.append(cur_p)
    if len(beveled) >= 3 and not _has_self_intersection(beveled) and abs(_signed_area(beveled)) > 1e-3:
        return beveled
    return work


def _simplify_closed_ring(ring: list[tuple[float, float]], eps: float) -> list[tuple[float, float]]:
    if len(ring) < 4:
        return ring
    # First drop strictly collinear grid staircase intermediates -> corner midpoints collapse cleanly
    # Rotate ring so index 0 is extreme corner
    idx0 = max(range(len(ring)), key=lambda i: (ring[i][0] * ring[i][0] + ring[i][1] * ring[i][1]))
    rotated = ring[idx0:] + ring[:idx0]
    n = len(rotated)
    split = n // 2
    a = _rdp_open(rotated[: split + 1], eps)
    b = _rdp_open(rotated[split:] + [rotated[0]], eps)
    merged = a[:-1] + b[:-1]
    # Remove near-duplicate & nearly collinear vertices
    cleaned: list[tuple[float, float]] = []
    for p in merged:
        if not cleaned or math.hypot(p[0] - cleaned[-1][0], p[1] - cleaned[-1][1]) > 1e-6:
            cleaned.append(p)
    while len(cleaned) >= 3 and math.hypot(cleaned[0][0] - cleaned[-1][0], cleaned[0][1] - cleaned[-1][1]) <= 1e-6:
        cleaned.pop()
    pruned: list[tuple[float, float]] = []
    m = len(cleaned)
    for i in range(m):
        prev_p = cleaned[(i - 1) % m]
        cur_p = cleaned[i]
        next_p = cleaned[(i + 1) % m]
        ux, uy = cur_p[0] - prev_p[0], cur_p[1] - prev_p[1]
        vx, vy = next_p[0] - cur_p[0], next_p[1] - cur_p[1]
        lu, lv = math.hypot(ux, uy), math.hypot(vx, vy)
        if lu > 1e-9 and lv > 1e-9:
            cross = abs(ux * vy - uy * vx) / (lu * lv)
            if cross < 0.02 and (ux * vx + uy * vy) > 0:
                continue
        pruned.append(cur_p)
    base = pruned if len(pruned) >= 3 else cleaned
    return _regularize_ring_for_brep(base)


def _probe_point(poly: list[tuple[float, float]]) -> tuple[float, float]:
    ys = [p[1] for p in poly]
    vmin, vmax = min(ys), max(ys)
    for ratio in (0.5, 0.37, 0.63, 0.27, 0.73):
        scan_y = vmin + (vmax - vmin) * ratio
        xs: list[float] = []
        for i in range(len(poly)):
            ax, ay = poly[i]
            bx, by = poly[(i + 1) % len(poly)]
            if (ay <= scan_y < by) or (by <= scan_y < ay):
                t = (scan_y - ay) / (by - ay)
                xs.append(ax + t * (bx - ax))
        xs.sort()
        for k in range(0, len(xs) - 1, 2):
            cand = (0.5 * (xs[k] + xs[k + 1]), scan_y)
            if _point_in_poly(cand, poly):
                return cand
    return (sum(p[0] for p in poly) / len(poly), sum(p[1] for p in poly) / len(poly))


def vectorize_cross_section_image(
    image_source: str | Path | bytes,
    *,
    width_mm: float,
    height_mm: float,
    min_loop_area_mm2: float = 0.8,
    detect_circles: bool = True,
    simplify_tolerance_px: float = 1.25,
    crop_box: tuple[int, int, int, int] | None = None,
    auto_crop_sheet: bool = False,
    prefer_style: str = "auto",
    allow_multi_body: bool = False,
    fit_primitives: bool = True,
) -> VectorizedProfile:
    """Vectorize a cross-section PNG/JPEG image into scaled closed outer & hole loops."""
    if width_mm <= 0.0 or height_mm <= 0.0:
        raise ValueError("width_mm and height_mm must be positive")
    w, h, rgb = _decode_rgb_image(image_source)
    eff_crop = crop_box
    if eff_crop is None and (auto_crop_sheet or w > 2.2 * h):
        eff_crop = _detect_cross_section_roi_rgb(w, h, rgb)
    if eff_crop is not None:
        x0, y0, x1, y1 = eff_crop
        x0, y0 = max(0, x0), max(0, y0)
        x1, y1 = min(w, x1), min(h, y1)
        rgb = [rgb[yy * w + xx] for yy in range(y0, y1) for xx in range(x0, x1)]
        w, h = x1 - x0, y1 - y0
    if w < 8 or h < 8:
        raise ValueError("cross-section image is too small to vectorize")

    style_used = prefer_style
    mask: list[bytearray]
    if prefer_style == "style_a":
        mask = _extract_style_a_mask(rgb, w, h)
    else:
        mask_b, is_b = _extract_style_b_mask(rgb, w, h, allow_multi_body=allow_multi_body)
        if is_b:
            mask = mask_b
            style_used = "style_b"
        else:
            mask_thin, is_thin = _extract_thin_wall_mask(rgb, w, h, allow_multi_body=allow_multi_body)
            if is_thin or prefer_style == "style_b":
                mask = mask_thin
                style_used = "style_b"
            else:
                mask = _extract_style_a_mask(rgb, w, h)
                style_used = "style_a"

    mask = _remove_isolated_specks(mask, w, h)
    raw_rings = _trace_contours_marching_squares(mask, w, h)
    if not raw_rings:
        raise ValueError("failed to extract any closed cross-section contour from image")

    # Compute overall solid bounding box from largest outer ring(s)
    # Note: raw_rings have image Y downward; invert Y before physical scaling
    y_up_rings = [[(x, float(h) - y) for (x, y) in ring] for ring in raw_rings]
    ring_areas = [abs(_signed_area(r)) for r in y_up_rings]
    outer_idx = max(range(len(y_up_rings)), key=lambda i: ring_areas[i])
    outer_ring = y_up_rings[outer_idx]
    ox_min = min(p[0] for p in outer_ring)
    ox_max = max(p[0] for p in outer_ring)
    oy_min = min(p[1] for p in outer_ring)
    oy_max = max(p[1] for p in outer_ring)
    span_x = ox_max - ox_min
    span_y = oy_max - oy_min
    if span_x <= 2.0 or span_y <= 2.0:
        raise ValueError("detected cross-section bounding box is degenerate")

    cx_px = 0.5 * (ox_min + ox_max)
    cy_px = 0.5 * (oy_min + oy_max)
    sx = width_mm / span_x
    sy = height_mm / span_y

    scaled_raw: list[list[tuple[float, float]]] = []
    for r in y_up_rings:
        pts_mm = [((x - cx_px) * sx, (y - cy_px) * sy) for x, y in r]
        if abs(_signed_area(pts_mm)) >= min_loop_area_mm2:
            scaled_raw.append(pts_mm)

    if not scaled_raw:
        raise ValueError("no cross-section loops remained above min_loop_area_mm2")

    areas_mm = [abs(_signed_area(r)) for r in scaled_raw]
    eps_mm = simplify_tolerance_px * max(sx, sy)

    def _safe_simplify(ring_mm: list[tuple[float, float]]) -> list[tuple[float, float]]:
        for scale in (1.0, 0.5, 0.2, 0.05):
            cand = _simplify_closed_ring(ring_mm, eps_mm * scale)
            if len(cand) >= 3 and not _has_self_intersection(cand):
                return cand
        return ring_mm

    depths = []
    for idx, raw_mm in enumerate(scaled_raw):
        probe = _probe_point(raw_mm)
        depth = sum(
            1
            for j, other in enumerate(scaled_raw)
            if j != idx and areas_mm[j] > areas_mm[idx] + 1e-5 and _point_in_poly(probe, other)
        )
        depths.append(depth)

    main_outer_idx = max(
        (i for i, d in enumerate(depths) if d % 2 == 0),
        key=lambda i: areas_mm[i],
        default=0,
    )
    main_outer_raw = scaled_raw[main_outer_idx]
    main_outer_simp = _safe_simplify(main_outer_raw)

    accepted_candidates: list[
        tuple[bool, list[tuple[float, float]], tuple[tuple[float, float], float] | None, list[tuple[float, float]]]
    ] = []
    accepted_hole_polys: list[list[tuple[float, float]]] = []
    for idx, raw_mm in enumerate(scaled_raw):
        is_outer = (depths[idx] % 2) == 0
        if not allow_multi_body:
            if is_outer and idx != main_outer_idx:
                continue
            if not is_outer:
                if depths[idx] != 1 or not _point_in_poly(_probe_point(raw_mm), main_outer_raw):
                    continue
        simp = main_outer_simp if idx == main_outer_idx else _safe_simplify(raw_mm)
        if abs(_signed_area(simp)) < min_loop_area_mm2 or _has_self_intersection(simp):
            continue
        circle_fit = fit_hole_circle_2d(simp, raw_mm) if (detect_circles and not is_outer) else None
        if not allow_multi_body and not is_outer:
            if circle_fit is not None:
                cc, cr = circle_fit
                if not _point_in_poly(cc, main_outer_simp):
                    continue
                min_d = min(
                    _pt_seg_dist(cc, main_outer_simp[k], main_outer_simp[(k + 1) % len(main_outer_simp)])
                    for k in range(len(main_outer_simp))
                )
                if min_d < cr + 0.10:
                    continue
                hole_check_poly = [
                    (
                        cc[0] + cr * math.cos(2.0 * math.pi * k / 16.0),
                        cc[1] + cr * math.sin(2.0 * math.pi * k / 16.0),
                    )
                    for k in range(16)
                ]
            else:
                if not all(_point_in_poly(pt, main_outer_simp) for pt in simp):
                    continue
                if _poly_min_clearance(simp, main_outer_simp) < 0.12:
                    continue
                hole_check_poly = simp
            if any(_poly_min_clearance(hole_check_poly, prev_h) < 0.10 for prev_h in accepted_hole_polys):
                continue
            accepted_hole_polys.append(hole_check_poly)
        else:
            hole_check_poly = (
                [
                    (
                        circle_fit[0][0] + circle_fit[1] * math.cos(2.0 * math.pi * k / 16.0),
                        circle_fit[0][1] + circle_fit[1] * math.sin(2.0 * math.pi * k / 16.0),
                    )
                    for k in range(16)
                ]
                if circle_fit is not None
                else simp
            )
        accepted_candidates.append((is_outer, simp, circle_fit, hole_check_poly))

    loops_out: list[VectorizedLoop] = []
    outer_check_polys = [chk for is_o, _, _, chk in accepted_candidates if is_o]
    for idx, (is_outer, simp, circle_fit, _) in enumerate(accepted_candidates):
        loop_id = f"loop_{len(loops_out)}"
        if circle_fit is not None:
            cc, cr = circle_fit
            loops_out.append(
                VectorizedLoop(
                    loop_id=loop_id,
                    is_outer=is_outer,
                    is_circle=True,
                    points_mm=tuple((round(px, 4), round(py, 4)) for px, py in simp),
                    circle_center_mm=(round(cc[0], 4), round(cc[1], 4)),
                    circle_radius_mm=round(cr, 4),
                    area_mm2=round(math.pi * cr * cr, 4),
                )
            )
        else:
            if fit_primitives:
                other_loops = accepted_hole_polys if is_outer else outer_check_polys
                fitted_pts, fitted_segs = fit_loop_primitives(
                    simp,
                    loop_id=loop_id,
                    is_outer=is_outer,
                    other_loops=other_loops if not allow_multi_body else (),
                    min_clearance_mm=0.12,
                )
                area_val = abs(_signed_area(list(fitted_pts))) if len(fitted_pts) >= 3 else abs(_signed_area(simp))
            else:
                fitted_pts = tuple((round(px, 4), round(py, 4)) for px, py in simp)
                fitted_segs = ()
                area_val = abs(_signed_area(simp))
            loops_out.append(
                VectorizedLoop(
                    loop_id=loop_id,
                    is_outer=is_outer,
                    is_circle=False,
                    points_mm=fitted_pts,
                    area_mm2=round(area_val, 4),
                    segments=fitted_segs,
                )
            )

    loops_out.sort(key=lambda lp: (not lp.is_outer, -lp.area_mm2))
    return VectorizedProfile(
        width_mm=float(width_mm),
        height_mm=float(height_mm),
        style=style_used,
        loops=tuple(loops_out),
    )


def cross_section_image_to_svg(
    profile: VectorizedProfile,
    *,
    margin_mm: float = 1.0,
) -> str:
    """Serialize a `VectorizedProfile` into clean Y-down SVG ready for `import-profile`."""
    hw = 0.5 * profile.width_mm + margin_mm
    hh = 0.5 * profile.height_mm + margin_mm
    vb_w = profile.width_mm + 2.0 * margin_mm
    vb_h = profile.height_mm + 2.0 * margin_mm

    lines = [
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{vb_w:.4f}mm" height="{vb_h:.4f}mm" viewBox="{-hw:.4f} {-hh:.4f} {vb_w:.4f} {vb_h:.4f}">'
    ]
    for lp in profile.loops:
        if lp.is_circle and lp.circle_center_mm is not None and lp.circle_radius_mm is not None:
            cx, cy = lp.circle_center_mm
            lines.append(
                f'  <circle id="{lp.loop_id}" cx="{cx:.4f}" cy="{-cy:.4f}" r="{lp.circle_radius_mm:.4f}" fill="none" stroke="black" stroke-width="0.2"/>'
            )
        elif lp.segments:
            s0 = lp.segments[0]["start_mm"]
            d_parts = [f"M {float(s0[0]):.4f} {-float(s0[1]):.4f}"]
            for seg in lp.segments:
                if seg.get("kind") == "arc":
                    c = seg["center_mm"]
                    s = seg["start_mm"]
                    e = seg["end_mm"]
                    ccw = bool(seg.get("ccw", True))
                    cx, cy = float(c[0]), float(c[1])
                    sx, sy = float(s[0]), float(s[1])
                    ex, ey = float(e[0]), float(e[1])
                    r = math.hypot(sx - cx, sy - cy)
                    a1 = math.atan2(sy - cy, sx - cx)
                    a2 = math.atan2(ey - cy, ex - cx)
                    raw = (a2 - a1) % (2.0 * math.pi)
                    dtheta = (raw if raw > 1e-9 else 2.0 * math.pi) if ccw else ((raw - 2.0 * math.pi) if raw > 1e-9 else -2.0 * math.pi)
                    large_arc = 1 if abs(dtheta) > math.pi else 0
                    sweep = 0 if ccw else 1
                    d_parts.append(f"A {r:.4f} {r:.4f} 0 {large_arc} {sweep} {ex:.4f} {-ey:.4f}")
                else:
                    e = seg["end_mm"]
                    d_parts.append(f"L {float(e[0]):.4f} {-float(e[1]):.4f}")
            d_parts.append("Z")
            lines.append(
                f'  <path id="{lp.loop_id}" d="{" ".join(d_parts)}" fill="none" stroke="black" stroke-width="0.2"/>'
            )
        elif lp.points_mm:
            d_parts = [f"M {lp.points_mm[0][0]:.4f} {-lp.points_mm[0][1]:.4f}"]
            for px, py in lp.points_mm[1:]:
                d_parts.append(f"L {px:.4f} {-py:.4f}")
            d_parts.append("Z")
            lines.append(
                f'  <path id="{lp.loop_id}" d="{" ".join(d_parts)}" fill="none" stroke="black" stroke-width="0.2"/>'
            )
    lines.append("</svg>")
    return "\n".join(lines)


def load_image_profile_commands(
    image_source: str | Path | bytes,
    *,
    width_mm: float,
    height_mm: float,
    extrude_mm: float | None = 100.0,
    plane: str = "xy",
    sketch_id: str = "image_profile_sk",
    sketch_name: str = "Image Profile",
    body_id: str | None = None,
    symmetric: bool = False,
    min_loop_area_mm2: float = 0.8,
    crop_box: tuple[int, int, int, int] | None = None,
    auto_crop_sheet: bool = False,
    parametric: bool = False,
    length_param: str = "extrude_length",
    bore_param_prefix: str = "bore_diameter",
) -> list[dict[str, Any]]:
    """Vectorize an extruded profile cross-section image directly into SemanticCommands."""
    vec = vectorize_cross_section_image(
        image_source,
        width_mm=width_mm,
        height_mm=height_mm,
        min_loop_area_mm2=min_loop_area_mm2,
        crop_box=crop_box,
        auto_crop_sheet=auto_crop_sheet,
    )
    return vec.to_commands(
        extrude_mm=extrude_mm,
        plane=plane,
        sketch_id=sketch_id,
        sketch_name=sketch_name,
        body_id=body_id,
        symmetric=symmetric,
        parametric=parametric,
        length_param=length_param,
        bore_param_prefix=bore_param_prefix,
    )
