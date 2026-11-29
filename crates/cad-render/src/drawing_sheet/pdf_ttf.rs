//! Minimal pure-Rust TrueType / TTC glyph outline extractor for PDF Type3 font subsetting.

use std::{collections::HashMap, fmt::Write, fs, path::Path};

const MAX_COMPOSITE_DEPTH: usize = 8;

/// Extracted glyph outline normalized into 1000-unit EM space.
pub(super) struct GlyphOutline {
    pub advance_width: u16,
    pub bbox: [i32; 4],
    pub proc_stream: String,
}

#[derive(Clone, Copy)]
struct ContourPoint {
    x: f64,
    y: f64,
    on_curve: bool,
}

enum CmapSubtable {
    Format4 { offset: usize, length: usize },
    Format12 { offset: usize, length: usize },
}

/// Parsed TrueType font (or first face of a TTC collection) holding slices into the font file.
pub(super) struct EmbeddedTtfFont {
    data: Vec<u8>,
    units_per_em: u16,
    index_to_loc_format: i16,
    num_glyphs: u16,
    num_hmetrics: u16,
    loca_range: (usize, usize),
    hmtx_range: (usize, usize),
    glyf_range: (usize, usize),
    cmap_subtable: CmapSubtable,
}

impl EmbeddedTtfFont {
    /// Discover and load a system CJK TrueType font unless disabled via `CAD_PDF_CJK_FONT`.
    pub(super) fn discover() -> Option<Self> {
        if let Some(env_path) = std::env::var_os("CAD_PDF_CJK_FONT") {
            let text = env_path.to_string_lossy();
            let trimmed = text.trim();
            if trimmed.is_empty()
                || trimmed.eq_ignore_ascii_case("none")
                || trimmed.eq_ignore_ascii_case("disabled")
            {
                return None;
            }
            return Self::from_path(Path::new(&env_path));
        }
        for path in candidate_font_paths() {
            if let Some(font) = Self::from_path(Path::new(path)) {
                return Some(font);
            }
        }
        None
    }

    fn from_path(path: &Path) -> Option<Self> {
        let data = fs::read(path).ok()?;
        Self::from_bytes(data)
    }

    pub(super) fn from_bytes(data: Vec<u8>) -> Option<Self> {
        let face_offset = if data.get(0..4) == Some(b"ttcf") {
            let num_fonts = read_u32(&data, 8)?;
            if num_fonts == 0 {
                return None;
            }
            read_u32(&data, 12)? as usize
        } else {
            0
        };

        let sfnt_version = read_u32(&data, face_offset)?;
        if sfnt_version != 0x0001_0000 && sfnt_version != 0x7472_7565 {
            return None;
        }
        let num_tables = read_u16(&data, face_offset.checked_add(4)?)? as usize;
        let records_start = face_offset.checked_add(12)?;
        let records_end = records_start.checked_add(num_tables.checked_mul(16)?)?;
        if records_end > data.len() {
            return None;
        }

        let mut tables: HashMap<[u8; 4], (usize, usize)> = HashMap::with_capacity(num_tables);
        for i in 0..num_tables {
            let rec = records_start + i * 16;
            let tag: [u8; 4] = data[rec..rec + 4].try_into().ok()?;
            let offset = read_u32(&data, rec + 8)? as usize;
            let length = read_u32(&data, rec + 12)? as usize;
            let end = offset.checked_add(length)?;
            if end <= data.len() {
                tables.insert(tag, (offset, end));
            }
        }

        let head = slice_of(&data, *tables.get(b"head")?)?;
        if head.len() < 54 {
            return None;
        }
        let units_per_em = read_u16(head, 18)?;
        if units_per_em == 0 {
            return None;
        }
        let index_to_loc_format = read_i16(head, 50)?;
        if index_to_loc_format != 0 && index_to_loc_format != 1 {
            return None;
        }

        let maxp = slice_of(&data, *tables.get(b"maxp")?)?;
        if maxp.len() < 6 {
            return None;
        }
        let num_glyphs = read_u16(maxp, 4)?;
        if num_glyphs == 0 {
            return None;
        }

        let hhea = slice_of(&data, *tables.get(b"hhea")?)?;
        if hhea.len() < 36 {
            return None;
        }
        let num_hmetrics = read_u16(hhea, 34)?;

        let loca_range = *tables.get(b"loca")?;
        let min_loca = (num_glyphs as usize + 1) * if index_to_loc_format == 0 { 2 } else { 4 };
        if loca_range.1 - loca_range.0 < min_loca {
            return None;
        }

        let hmtx_range = *tables.get(b"hmtx")?;
        let glyf_range = *tables.get(b"glyf")?;
        let cmap_range = *tables.get(b"cmap")?;
        let cmap_subtable = select_cmap_subtable(&data, cmap_range)?;

        Some(Self {
            data,
            units_per_em,
            index_to_loc_format,
            num_glyphs,
            num_hmetrics,
            loca_range,
            hmtx_range,
            glyf_range,
            cmap_subtable,
        })
    }

    /// Look up and convert a character's glyph outline into a PDF Type3 CharProc stream.
    pub(super) fn glyph_for_char(&self, ch: char) -> Option<GlyphOutline> {
        let gid = self.cmap_glyph_id(u32::from(ch))?;
        let raw_advance = self.advance_width(gid);
        let scale = 1000.0 / f64::from(self.units_per_em);
        let advance_width = (f64::from(raw_advance) * scale).round().clamp(0.0, 65535.0) as u16;

        let contours = self.decode_glyph_contours(gid, 0)?;
        if contours.is_empty() {
            let mut proc_stream = String::new();
            let _ = writeln!(proc_stream, "{advance_width} 0 0 0 0 0 d1");
            return Some(GlyphOutline {
                advance_width,
                bbox: [0, 0, 0, 0],
                proc_stream,
            });
        }

        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        let scaled_contours: Vec<Vec<ContourPoint>> = contours
            .into_iter()
            .filter(|c| c.len() >= 2)
            .map(|contour| {
                contour
                    .into_iter()
                    .map(|pt| {
                        let x = pt.x * scale;
                        let y = pt.y * scale;
                        min_x = min_x.min(x);
                        min_y = min_y.min(y);
                        max_x = max_x.max(x);
                        max_y = max_y.max(y);
                        ContourPoint {
                            x,
                            y,
                            on_curve: pt.on_curve,
                        }
                    })
                    .collect()
            })
            .collect();

        if scaled_contours.is_empty() || !min_x.is_finite() {
            let mut proc_stream = String::new();
            let _ = writeln!(proc_stream, "{advance_width} 0 0 0 0 0 d1");
            return Some(GlyphOutline {
                advance_width,
                bbox: [0, 0, 0, 0],
                proc_stream,
            });
        }

        let bbox = [
            min_x.floor() as i32,
            min_y.floor() as i32,
            max_x.ceil() as i32,
            max_y.ceil() as i32,
        ];
        let mut proc_stream = String::with_capacity(512);
        let _ = writeln!(
            proc_stream,
            "{advance_width} 0 {} {} {} {} d1",
            bbox[0], bbox[1], bbox[2], bbox[3]
        );
        for contour in &scaled_contours {
            emit_quadratic_contour(&mut proc_stream, contour);
        }
        proc_stream.push_str("f\n");

        Some(GlyphOutline {
            advance_width,
            bbox,
            proc_stream,
        })
    }

    fn cmap_glyph_id(&self, cp: u32) -> Option<u16> {
        match self.cmap_subtable {
            CmapSubtable::Format4 { offset, length } => {
                let code = u16::try_from(cp).ok()?;
                let sub = self.data.get(offset..offset + length)?;
                let seg_count = (read_u16(sub, 6)? as usize) / 2;
                let end_off = 14;
                let start_off = 16 + seg_count * 2;
                let delta_off = 16 + seg_count * 4;
                let range_off = 16 + seg_count * 6;
                if range_off + seg_count * 2 > sub.len() {
                    return None;
                }
                let idx = (0..seg_count).find(|&i| {
                    read_u16(sub, end_off + i * 2).is_some_and(|end| end >= code)
                })?;
                let start_code = read_u16(sub, start_off + idx * 2)?;
                if code < start_code {
                    return None;
                }
                let delta = read_i16(sub, delta_off + idx * 2)? as u16;
                let range_offset = read_u16(sub, range_off + idx * 2)? as usize;
                let gid = if range_offset == 0 {
                    code.wrapping_add(delta)
                } else {
                    let entry_pos = range_off + idx * 2;
                    let glyph_pos = entry_pos + range_offset + usize::from(code - start_code) * 2;
                    let raw = read_u16(sub, glyph_pos)?;
                    if raw == 0 {
                        return None;
                    }
                    raw.wrapping_add(delta)
                };
                if gid == 0 || gid >= self.num_glyphs {
                    None
                } else {
                    Some(gid)
                }
            }
            CmapSubtable::Format12 { offset, length } => {
                let sub = self.data.get(offset..offset + length)?;
                let num_groups = read_u32(sub, 12)? as usize;
                if 16 + num_groups.checked_mul(12)? > sub.len() {
                    return None;
                }
                let mut lo = 0;
                let mut hi = num_groups;
                while lo < hi {
                    let mid = lo + (hi - lo) / 2;
                    let base = 16 + mid * 12;
                    let start = read_u32(sub, base)?;
                    let end = read_u32(sub, base + 4)?;
                    if cp < start {
                        hi = mid;
                    } else if cp > end {
                        lo = mid + 1;
                    } else {
                        let start_gid = read_u32(sub, base + 8)?;
                        let gid = start_gid.checked_add(cp - start)?;
                        return u16::try_from(gid)
                            .ok()
                            .filter(|&id| id != 0 && id < self.num_glyphs);
                    }
                }
                None
            }
        }
    }

    fn advance_width(&self, gid: u16) -> u16 {
        let hmtx = &self.data[self.hmtx_range.0..self.hmtx_range.1];
        if self.num_hmetrics == 0 {
            return self.units_per_em;
        }
        let metric_idx = usize::from(gid.min(self.num_hmetrics - 1));
        read_u16(hmtx, metric_idx * 4).unwrap_or(self.units_per_em)
    }

    fn glyph_slice(&self, gid: u16) -> Option<&[u8]> {
        if gid >= self.num_glyphs {
            return None;
        }
        let loca = &self.data[self.loca_range.0..self.loca_range.1];
        let idx = usize::from(gid);
        let (start, end) = if self.index_to_loc_format == 0 {
            let s = usize::from(read_u16(loca, idx * 2)?) * 2;
            let e = usize::from(read_u16(loca, (idx + 1) * 2)?) * 2;
            (s, e)
        } else {
            let s = read_u32(loca, idx * 4)? as usize;
            let e = read_u32(loca, (idx + 1) * 4)? as usize;
            (s, e)
        };
        if start > end {
            return None;
        }
        let glyf = &self.data[self.glyf_range.0..self.glyf_range.1];
        glyf.get(start..end)
    }

    fn decode_glyph_contours(&self, gid: u16, depth: usize) -> Option<Vec<Vec<ContourPoint>>> {
        if depth > MAX_COMPOSITE_DEPTH {
            return None;
        }
        let g = self.glyph_slice(gid)?;
        if g.is_empty() {
            return Some(Vec::new());
        }
        if g.len() < 10 {
            return None;
        }
        let num_contours = read_i16(g, 0)?;
        if num_contours == 0 {
            return Some(Vec::new());
        }
        if num_contours > 0 {
            decode_simple_glyph(g, num_contours as usize)
        } else {
            self.decode_composite_glyph(g, depth)
        }
    }

    fn decode_composite_glyph(&self, g: &[u8], depth: usize) -> Option<Vec<Vec<ContourPoint>>> {
        const ARG_1_AND_2_ARE_WORDS: u16 = 0x0001;
        const ARGS_ARE_XY_VALUES: u16 = 0x0002;
        const WE_HAVE_A_SCALE: u16 = 0x0008;
        const WE_HAVE_MORE_COMPONENTS: u16 = 0x0020;
        const WE_HAVE_AN_X_AND_Y_SCALE: u16 = 0x0040;
        const WE_HAVE_A_TWO_BY_TWO: u16 = 0x0080;
        const SCALED_COMPONENT_OFFSET: u16 = 0x0800;
        const UNSCALED_COMPONENT_OFFSET: u16 = 0x0400;

        let mut cursor = 10usize;
        let mut out_contours = Vec::new();
        loop {
            let flags = read_u16(g, cursor)?;
            let comp_gid = read_u16(g, cursor + 2)?;
            cursor += 4;

            let (arg1, arg2) = if flags & ARG_1_AND_2_ARE_WORDS != 0 {
                let a = f64::from(read_i16(g, cursor)?);
                let b = f64::from(read_i16(g, cursor + 2)?);
                cursor += 4;
                (a, b)
            } else {
                let a = f64::from(*g.get(cursor)? as i8);
                let b = f64::from(*g.get(cursor + 1)? as i8);
                cursor += 2;
                (a, b)
            };

            let (a, b, c, d) = if flags & WE_HAVE_A_SCALE != 0 {
                let s = read_f2dot14(g, cursor)?;
                cursor += 2;
                (s, 0.0, 0.0, s)
            } else if flags & WE_HAVE_AN_X_AND_Y_SCALE != 0 {
                let sx = read_f2dot14(g, cursor)?;
                let sy = read_f2dot14(g, cursor + 2)?;
                cursor += 4;
                (sx, 0.0, 0.0, sy)
            } else if flags & WE_HAVE_A_TWO_BY_TWO != 0 {
                let m00 = read_f2dot14(g, cursor)?;
                let m01 = read_f2dot14(g, cursor + 2)?;
                let m10 = read_f2dot14(g, cursor + 4)?;
                let m11 = read_f2dot14(g, cursor + 6)?;
                cursor += 8;
                (m00, m01, m10, m11)
            } else {
                (1.0, 0.0, 0.0, 1.0)
            };

            let (tx, ty) = if flags & ARGS_ARE_XY_VALUES != 0 {
                if (flags & SCALED_COMPONENT_OFFSET != 0)
                    && (flags & UNSCALED_COMPONENT_OFFSET == 0)
                {
                    (a * arg1 + c * arg2, b * arg1 + d * arg2)
                } else {
                    (arg1, arg2)
                }
            } else {
                (0.0, 0.0)
            };

            let child = self.decode_glyph_contours(comp_gid, depth + 1)?;
            for contour in child {
                let transformed = contour
                    .into_iter()
                    .map(|pt| ContourPoint {
                        x: a * pt.x + c * pt.y + tx,
                        y: b * pt.x + d * pt.y + ty,
                        on_curve: pt.on_curve,
                    })
                    .collect();
                out_contours.push(transformed);
            }

            if flags & WE_HAVE_MORE_COMPONENTS == 0 {
                break;
            }
        }
        Some(out_contours)
    }
}

fn candidate_font_paths() -> &'static [&'static str] {
    #[cfg(target_os = "windows")]
    {
        &[
            r"C:\Windows\Fonts\simhei.ttf",
            r"C:\Windows\Fonts\STSONG.TTF",
            r"C:\Windows\Fonts\simfang.ttf",
            r"C:\Windows\Fonts\msyh.ttc",
            r"C:\Windows\Fonts\simsun.ttc",
        ]
    }
    #[cfg(target_os = "macos")]
    {
        &[
            "/System/Library/Fonts/STHeiti Light.ttc",
            "/System/Library/Fonts/PingFang.ttc",
            "/Library/Fonts/Arial Unicode.ttf",
        ]
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        &[
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
            "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
        ]
    }
}

fn select_cmap_subtable(data: &[u8], cmap_range: (usize, usize)) -> Option<CmapSubtable> {
    let cmap = slice_of(data, cmap_range)?;
    if cmap.len() < 4 {
        return None;
    }
    let num_tables = read_u16(cmap, 2)? as usize;
    if 4 + num_tables.checked_mul(8)? > cmap.len() {
        return None;
    }

    let priority = [(3u16, 10u16), (3, 1), (0, 4), (0, 3)];
    let mut best: Option<(usize, CmapSubtable)> = None;
    for i in 0..num_tables {
        let rec = 4 + i * 8;
        let platform = read_u16(cmap, rec)?;
        let encoding = read_u16(cmap, rec + 2)?;
        let Some(rank) = priority.iter().position(|&pair| pair == (platform, encoding)) else {
            continue;
        };
        let rel_off = read_u32(cmap, rec + 4)? as usize;
        if rel_off >= cmap.len() {
            continue;
        }
        let sub = &cmap[rel_off..];
        let format = read_u16(sub, 0)?;
        let parsed = match format {
            4 => {
                let len = usize::from(read_u16(sub, 2)?);
                if len < 16 || len > sub.len() {
                    continue;
                }
                CmapSubtable::Format4 {
                    offset: cmap_range.0 + rel_off,
                    length: len,
                }
            }
            12 => {
                let len = read_u32(sub, 4)? as usize;
                if len < 16 || len > sub.len() {
                    continue;
                }
                CmapSubtable::Format12 {
                    offset: cmap_range.0 + rel_off,
                    length: len,
                }
            }
            _ => continue,
        };
        if best.as_ref().is_none_or(|(best_rank, _)| rank < *best_rank) {
            best = Some((rank, parsed));
        }
    }
    best.map(|(_, sub)| sub)
}

fn decode_simple_glyph(g: &[u8], num_contours: usize) -> Option<Vec<Vec<ContourPoint>>> {
    let mut cursor = 10usize;
    let mut end_pts = Vec::with_capacity(num_contours);
    for _ in 0..num_contours {
        let end_pt = read_u16(g, cursor)?;
        if let Some(&prev) = end_pts.last()
            && end_pt <= prev
        {
            return None;
        }
        end_pts.push(end_pt);
        cursor += 2;
    }
    let num_points = usize::from(*end_pts.last()?) + 1;
    let inst_len = usize::from(read_u16(g, cursor)?);
    cursor = cursor.checked_add(2)?.checked_add(inst_len)?;
    if cursor > g.len() {
        return None;
    }

    let mut flags = Vec::with_capacity(num_points);
    while flags.len() < num_points {
        let flag = *g.get(cursor)?;
        cursor += 1;
        flags.push(flag);
        if flag & 0x08 != 0 {
            let repeat = usize::from(*g.get(cursor)?);
            cursor += 1;
            if flags.len() + repeat > num_points {
                return None;
            }
            flags.extend(std::iter::repeat_n(flag, repeat));
        }
    }

    let xs = decode_coords(g, &mut cursor, &flags, 0x02, 0x10)?;
    let ys = decode_coords(g, &mut cursor, &flags, 0x04, 0x20)?;

    let mut contours = Vec::with_capacity(num_contours);
    let mut start = 0usize;
    for end_pt in end_pts {
        let end = usize::from(end_pt);
        let mut contour = Vec::with_capacity(end - start + 1);
        for i in start..=end {
            contour.push(ContourPoint {
                x: xs[i],
                y: ys[i],
                on_curve: flags[i] & 0x01 != 0,
            });
        }
        contours.push(contour);
        start = end + 1;
    }
    Some(contours)
}

fn decode_coords(
    g: &[u8],
    cursor: &mut usize,
    flags: &[u8],
    short_bit: u8,
    same_or_pos_bit: u8,
) -> Option<Vec<f64>> {
    let mut coord = 0i32;
    let mut out = Vec::with_capacity(flags.len());
    for &flag in flags {
        let short = flag & short_bit != 0;
        let same_or_pos = flag & same_or_pos_bit != 0;
        let delta = if short {
            let v = i32::from(*g.get(*cursor)?);
            *cursor += 1;
            if same_or_pos { v } else { -v }
        } else if same_or_pos {
            0
        } else {
            let v = i32::from(read_i16(g, *cursor)?);
            *cursor += 2;
            v
        };
        coord += delta;
        out.push(f64::from(coord));
    }
    Some(out)
}

fn emit_quadratic_contour(out: &mut String, pts: &[ContourPoint]) {
    if pts.len() < 2 {
        return;
    }
    let mut expanded = Vec::with_capacity(pts.len() * 2);
    for i in 0..pts.len() {
        let curr = pts[i];
        let next = pts[(i + 1) % pts.len()];
        expanded.push(curr);
        if !curr.on_curve && !next.on_curve {
            expanded.push(ContourPoint {
                x: 0.5 * (curr.x + next.x),
                y: 0.5 * (curr.y + next.y),
                on_curve: true,
            });
        }
    }
    let Some(first_on) = expanded.iter().position(|pt| pt.on_curve) else {
        return;
    };

    let start = expanded[first_on];
    write_num(out, start.x);
    out.push(' ');
    write_num(out, start.y);
    out.push_str(" m\n");

    let mut cur = start;
    let mut step = 1usize;
    let len = expanded.len();
    while step <= len {
        let pt = expanded[(first_on + step) % len];
        if pt.on_curve {
            if step < len {
                write_num(out, pt.x);
                out.push(' ');
                write_num(out, pt.y);
                out.push_str(" l\n");
            }
            cur = pt;
            step += 1;
        } else {
            let end = expanded[(first_on + step + 1) % len];
            let c1x = cur.x + (2.0 / 3.0) * (pt.x - cur.x);
            let c1y = cur.y + (2.0 / 3.0) * (pt.y - cur.y);
            let c2x = end.x + (2.0 / 3.0) * (pt.x - end.x);
            let c2y = end.y + (2.0 / 3.0) * (pt.y - end.y);
            write_num(out, c1x);
            out.push(' ');
            write_num(out, c1y);
            out.push(' ');
            write_num(out, c2x);
            out.push(' ');
            write_num(out, c2y);
            out.push(' ');
            write_num(out, end.x);
            out.push(' ');
            write_num(out, end.y);
            out.push_str(" c\n");
            cur = end;
            step += 2;
        }
    }
    out.push_str("h\n");
}

fn write_num(out: &mut String, value: f64) {
    let rounded = (value * 100.0).round() / 100.0;
    let normalized = if rounded == 0.0 { 0.0 } else { rounded };
    if (normalized - normalized.round()).abs() < 1e-6 {
        let _ = write!(out, "{}", normalized.round() as i64);
    } else {
        let _ = write!(out, "{normalized:.2}");
    }
}

fn slice_of(data: &[u8], (start, end): (usize, usize)) -> Option<&[u8]> {
    data.get(start..end)
}

fn read_u16(data: &[u8], off: usize) -> Option<u16> {
    let bytes: [u8; 2] = data.get(off..off.checked_add(2)?)?.try_into().ok()?;
    Some(u16::from_be_bytes(bytes))
}

fn read_i16(data: &[u8], off: usize) -> Option<i16> {
    let bytes: [u8; 2] = data.get(off..off.checked_add(2)?)?.try_into().ok()?;
    Some(i16::from_be_bytes(bytes))
}

fn read_u32(data: &[u8], off: usize) -> Option<u32> {
    let bytes: [u8; 4] = data.get(off..off.checked_add(4)?)?.try_into().ok()?;
    Some(u32::from_be_bytes(bytes))
}

fn read_f2dot14(data: &[u8], off: usize) -> Option<f64> {
    Some(f64::from(read_i16(data, off)?) / 16384.0)
}
