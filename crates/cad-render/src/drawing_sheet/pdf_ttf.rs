//! TrueType outline extraction for PDF Type3 subsets and page paths.

use std::{
    cell::OnceCell,
    collections::{HashMap, HashSet},
    env,
    ffi::OsStr,
    fmt::Write,
    fs,
    path::PathBuf,
    sync::{Arc, OnceLock, RwLock},
};

static BUNDLED_FONT_DIR: OnceLock<PathBuf> = OnceLock::new();
static FONT_CACHE: OnceLock<RwLock<HashMap<PathBuf, Arc<Option<EmbeddedTtfFont>>>>> =
    OnceLock::new();

fn font_cache() -> &'static RwLock<HashMap<PathBuf, Arc<Option<EmbeddedTtfFont>>>> {
    FONT_CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

/// Register the application's bundled PDF font directory. The first registration wins.
pub fn register_bundled_font_dir(dir: PathBuf) {
    let _ = BUNDLED_FONT_DIR.set(dir);
}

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

/// A TrueType file with one or more usable faces.
pub(super) struct EmbeddedTtfFont {
    data: Vec<u8>,
    faces: Vec<TrueTypeFace>,
}

// Table offsets in a TTC are relative to the shared file, just as in a TTF.
struct TrueTypeFace {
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
    pub(super) fn from_bytes(data: Vec<u8>) -> Option<Self> {
        let faces: Vec<_> = face_offsets(&data)
            .filter_map(|offset| TrueTypeFace::parse(&data, offset))
            .collect();
        (!faces.is_empty()).then_some(Self { data, faces })
    }

    /// Look up and convert a character's glyph outline into a PDF Type3 CharProc stream.
    pub(super) fn glyph_for_char(&self, ch: char) -> Option<GlyphOutline> {
        let (advance_width, bbox, path) = self.glyph_path(ch)?;
        let [min_x, min_y, max_x, max_y] = bbox;
        let proc_stream = format!("{advance_width} 0 {min_x} {min_y} {max_x} {max_y} d1\n{path}");
        Some(GlyphOutline {
            advance_width,
            bbox,
            proc_stream,
        })
    }

    /// Return the advance and bare PDF path operators in 1000-unit EM space.
    pub(super) fn outline_path_ops(&self, ch: char) -> Option<(u16, String)> {
        let (advance_width, _, path) = self.glyph_path(ch)?;
        Some((advance_width, path))
    }

    fn glyph_path(&self, ch: char) -> Option<(u16, [i32; 4], String)> {
        self.faces
            .iter()
            .filter_map(|face| face.glyph_path(&self.data, ch))
            .find(|(_, _, path)| !path.is_empty() || ch.is_whitespace())
    }
}

impl TrueTypeFace {
    fn parse(data: &[u8], face_offset: usize) -> Option<Self> {
        let sfnt_version = read_u32(data, face_offset)?;
        if sfnt_version != 0x0001_0000 && sfnt_version != 0x7472_7565 {
            return None;
        }
        let num_tables = read_u16(data, face_offset.checked_add(4)?)? as usize;
        let records_start = face_offset.checked_add(12)?;
        let records_end = records_start.checked_add(num_tables.checked_mul(16)?)?;
        if records_end > data.len() {
            return None;
        }

        let mut tables: HashMap<[u8; 4], (usize, usize)> = HashMap::with_capacity(num_tables);
        for i in 0..num_tables {
            let rec = records_start + i * 16;
            let tag: [u8; 4] = data[rec..rec + 4].try_into().ok()?;
            let offset = read_u32(data, rec + 8)? as usize;
            let length = read_u32(data, rec + 12)? as usize;
            let end = offset.checked_add(length)?;
            if end <= data.len() {
                tables.insert(tag, (offset, end));
            }
        }

        let head = slice_of(data, *tables.get(b"head")?)?;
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

        let maxp = slice_of(data, *tables.get(b"maxp")?)?;
        if maxp.len() < 6 {
            return None;
        }
        let num_glyphs = read_u16(maxp, 4)?;
        if num_glyphs == 0 {
            return None;
        }

        let hhea = slice_of(data, *tables.get(b"hhea")?)?;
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
        let cmap_subtable = select_cmap_subtable(data, cmap_range)?;

        Some(Self {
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

    fn glyph_path(&self, data: &[u8], ch: char) -> Option<(u16, [i32; 4], String)> {
        let gid = self.cmap_glyph_id(data, u32::from(ch))?;
        let scale = 1000.0 / f64::from(self.units_per_em);
        let advance_width = (f64::from(self.advance_width(data, gid)) * scale).round() as u16;
        let mut path = String::new();
        let (mut min_x, mut min_y) = (f64::INFINITY, f64::INFINITY);
        let (mut max_x, mut max_y) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
        for mut contour in self.decode_glyph_contours(data, gid, 0)? {
            if contour.len() < 2 {
                continue;
            }
            for pt in &mut contour {
                pt.x *= scale;
                pt.y *= scale;
                min_x = min_x.min(pt.x);
                min_y = min_y.min(pt.y);
                max_x = max_x.max(pt.x);
                max_y = max_y.max(pt.y);
            }
            emit_quadratic_contour(&mut path, &contour);
        }
        if path.is_empty() {
            // A mapped glyph such as a space can have an advance without ink.
            return Some((advance_width, [0; 4], path));
        }
        path.push_str("f\n");
        let bbox = [
            min_x.floor() as i32,
            min_y.floor() as i32,
            max_x.ceil() as i32,
            max_y.ceil() as i32,
        ];
        Some((advance_width, bbox, path))
    }

    fn cmap_glyph_id(&self, data: &[u8], cp: u32) -> Option<u16> {
        match self.cmap_subtable {
            CmapSubtable::Format4 { offset, length } => {
                let code = u16::try_from(cp).ok()?;
                let sub = data.get(offset..offset + length)?;
                let seg_count = (read_u16(sub, 6)? as usize) / 2;
                let end_off = 14;
                let start_off = 16 + seg_count * 2;
                let delta_off = 16 + seg_count * 4;
                let range_off = 16 + seg_count * 6;
                if range_off + seg_count * 2 > sub.len() {
                    return None;
                }
                let idx = (0..seg_count)
                    .find(|&i| read_u16(sub, end_off + i * 2).is_some_and(|end| end >= code))?;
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
                let sub = data.get(offset..offset + length)?;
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

    fn advance_width(&self, data: &[u8], gid: u16) -> u16 {
        let hmtx = &data[self.hmtx_range.0..self.hmtx_range.1];
        if self.num_hmetrics == 0 {
            return self.units_per_em;
        }
        let metric_idx = usize::from(gid.min(self.num_hmetrics - 1));
        read_u16(hmtx, metric_idx * 4).unwrap_or(self.units_per_em)
    }

    fn glyph_slice<'a>(&self, data: &'a [u8], gid: u16) -> Option<&'a [u8]> {
        if gid >= self.num_glyphs {
            return None;
        }
        let loca = &data[self.loca_range.0..self.loca_range.1];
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
        let glyf = &data[self.glyf_range.0..self.glyf_range.1];
        glyf.get(start..end)
    }

    fn decode_glyph_contours(
        &self,
        data: &[u8],
        gid: u16,
        depth: usize,
    ) -> Option<Vec<Vec<ContourPoint>>> {
        if depth > MAX_COMPOSITE_DEPTH {
            return None;
        }
        let g = self.glyph_slice(data, gid)?;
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
            self.decode_composite_glyph(data, g, depth)
        }
    }

    fn decode_composite_glyph(
        &self,
        data: &[u8],
        g: &[u8],
        depth: usize,
    ) -> Option<Vec<Vec<ContourPoint>>> {
        const ARG_1_AND_2_ARE_WORDS: u16 = 0x0001;
        const ARGS_ARE_XY_VALUES: u16 = 0x0002;
        const WE_HAVE_A_SCALE: u16 = 0x0008;
        const WE_HAVE_MORE_COMPONENTS: u16 = 0x0020;
        const WE_HAVE_AN_X_AND_Y_SCALE: u16 = 0x0040;
        const WE_HAVE_A_TWO_BY_TWO: u16 = 0x0080;
        const SCALED_COMPONENT_OFFSET: u16 = 0x0800;
        const UNSCALED_COMPONENT_OFFSET: u16 = 0x0400;

        enum CompositeArgs {
            Xy(f64, f64),
            Points(usize, usize),
        }

        let mut cursor = 10usize;
        let mut out_contours: Vec<Vec<ContourPoint>> = Vec::new();
        loop {
            let flags = read_u16(g, cursor)?;
            let comp_gid = read_u16(g, cursor + 2)?;
            cursor += 4;

            let args = if flags & ARGS_ARE_XY_VALUES != 0 {
                if flags & ARG_1_AND_2_ARE_WORDS != 0 {
                    let a = f64::from(read_i16(g, cursor)?);
                    let b = f64::from(read_i16(g, cursor + 2)?);
                    cursor += 4;
                    CompositeArgs::Xy(a, b)
                } else {
                    let a = f64::from(*g.get(cursor)? as i8);
                    let b = f64::from(*g.get(cursor + 1)? as i8);
                    cursor += 2;
                    CompositeArgs::Xy(a, b)
                }
            } else if flags & ARG_1_AND_2_ARE_WORDS != 0 {
                let a = usize::from(read_u16(g, cursor)?);
                let b = usize::from(read_u16(g, cursor + 2)?);
                cursor += 4;
                CompositeArgs::Points(a, b)
            } else {
                let a = usize::from(*g.get(cursor)?);
                let b = usize::from(*g.get(cursor + 1)?);
                cursor += 2;
                CompositeArgs::Points(a, b)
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

            let child = self.decode_glyph_contours(data, comp_gid, depth + 1)?;
            let (tx, ty) = match args {
                CompositeArgs::Xy(arg1, arg2) => {
                    if (flags & SCALED_COMPONENT_OFFSET != 0)
                        && (flags & UNSCALED_COMPONENT_OFFSET == 0)
                    {
                        (a * arg1 + c * arg2, b * arg1 + d * arg2)
                    } else {
                        (arg1, arg2)
                    }
                }
                CompositeArgs::Points(parent_idx, child_idx) => {
                    let parent_pt = out_contours.iter().flatten().nth(parent_idx)?;
                    let child_pt = child.iter().flatten().nth(child_idx)?;
                    (
                        parent_pt.x - (a * child_pt.x + c * child_pt.y),
                        parent_pt.y - (b * child_pt.x + d * child_pt.y),
                    )
                }
            };

            let mirrored = a * d - b * c < 0.0;
            for contour in child {
                let mut transformed: Vec<ContourPoint> = contour
                    .into_iter()
                    .map(|pt| ContourPoint {
                        x: a * pt.x + c * pt.y + tx,
                        y: b * pt.x + d * pt.y + ty,
                        on_curve: pt.on_curve,
                    })
                    .collect();
                if mirrored {
                    transformed.reverse();
                }
                out_contours.push(transformed);
            }

            if flags & WE_HAVE_MORE_COMPONENTS == 0 {
                break;
            }
        }
        Some(out_contours)
    }
}

fn face_offsets(data: &[u8]) -> impl Iterator<Item = usize> + '_ {
    let is_collection = data.starts_with(b"ttcf");
    let offsets = data.get(12..).unwrap_or_default().chunks_exact(4);
    let count = if is_collection {
        (read_u32(data, 8).unwrap_or(0) as usize).min(offsets.len())
    } else {
        0
    };
    (!is_collection).then_some(0).into_iter().chain(
        offsets
            .take(count)
            .map(|offset| u32::from_be_bytes(offset.try_into().unwrap()) as usize),
    )
}

struct FontCandidate {
    path: PathBuf,
    font: OnceCell<Arc<Option<EmbeddedTtfFont>>>,
}

impl FontCandidate {
    fn load(&self) -> Option<&EmbeddedTtfFont> {
        // Open each candidate only if earlier fonts could not supply a glyph,
        // reusing parsed multi-MB fonts across renders via the process cache.
        self.font
            .get_or_init(|| {
                let cache = font_cache();
                if let Some(cached) = cache
                    .read()
                    .ok()
                    .and_then(|map| map.get(&self.path).cloned())
                {
                    return cached;
                }
                let loaded = Arc::new(
                    fs::read(&self.path)
                        .ok()
                        .and_then(EmbeddedTtfFont::from_bytes),
                );
                if let Ok(mut map) = cache.write() {
                    return map
                        .entry(self.path.clone())
                        .or_insert_with(|| Arc::clone(&loaded))
                        .clone();
                }
                loaded
            })
            .as_ref()
            .as_ref()
    }
}

pub(super) struct FontFallbackChain {
    candidates: Vec<FontCandidate>,
}

impl FontFallbackChain {
    fn from_paths(paths: Vec<PathBuf>) -> Self {
        let mut seen = HashSet::new();
        let candidates = paths
            .into_iter()
            .filter(|path| seen.insert(path.clone()))
            .map(|path| FontCandidate {
                path,
                font: OnceCell::new(),
            })
            .collect();
        Self { candidates }
    }

    pub(super) fn discover_latin_only() -> Self {
        let mut paths = Vec::new();
        let mut search_defaults = true;
        for key in ["CAD_PDF_FONT_PATH", "CAD_PDF_CJK_FONT"] {
            if let Some(path) = env::var_os(key) {
                if discovery_disabled(&path) {
                    search_defaults = false;
                    break;
                }
                paths.push(PathBuf::from(path));
            }
        }
        if search_defaults {
            for dir in bundled_font_dirs() {
                paths.push(dir.join("NotoSans-Regular.ttf"));
            }
            paths.extend(system_latin_font_paths().iter().map(PathBuf::from));
        }
        Self::from_paths(paths)
    }

    pub(super) fn discover_for_locale(locale: Option<&str>, include_latin: bool) -> Self {
        let mut paths = Vec::new();
        let mut search_defaults = true;
        for key in ["CAD_PDF_FONT_PATH", "CAD_PDF_CJK_FONT"] {
            if let Some(path) = env::var_os(key) {
                if discovery_disabled(&path) {
                    search_defaults = false;
                    break;
                }
                paths.push(PathBuf::from(path));
            }
        }
        if search_defaults {
            let japanese = is_japanese_locale(locale);
            let names: &[&str] = if japanese {
                &[
                    "BIZUDGothic-Regular.ttf",
                    "NotoSansJP-Regular.ttf",
                    "NotoSansSC-Regular.ttf",
                    "LXGWNeoXiHei.ttf",
                    "ZCOOLXiaoWei-Regular.ttf",
                    "NotoSans-Regular.ttf",
                ]
            } else if locale.is_none_or(|value| locale_starts_with(value, "zh")) {
                &[
                    "NotoSansSC-Regular.ttf",
                    "LXGWNeoXiHei.ttf",
                    "ZCOOLXiaoWei-Regular.ttf",
                    "BIZUDGothic-Regular.ttf",
                    "NotoSansJP-Regular.ttf",
                    "NotoSans-Regular.ttf",
                ]
            } else {
                &[
                    "NotoSans-Regular.ttf",
                    "NotoSansSC-Regular.ttf",
                    "LXGWNeoXiHei.ttf",
                    "ZCOOLXiaoWei-Regular.ttf",
                    "BIZUDGothic-Regular.ttf",
                ]
            };
            for dir in bundled_font_dirs() {
                paths.extend(names.iter().map(|name| dir.join(name)));
            }
            paths.extend(system_font_paths(japanese, include_latin));
        }
        Self::from_paths(paths)
    }

    pub(super) fn glyph_for_char(&self, ch: char) -> Option<GlyphOutline> {
        self.fonts().find_map(|font| font.glyph_for_char(ch))
    }

    pub(super) fn outline_path_ops(&self, ch: char) -> Option<(u16, String)> {
        self.fonts().find_map(|font| font.outline_path_ops(ch))
    }

    fn fonts(&self) -> impl Iterator<Item = &EmbeddedTtfFont> {
        self.candidates.iter().filter_map(FontCandidate::load)
    }
}

fn discovery_disabled(path: &OsStr) -> bool {
    let text = path.to_string_lossy();
    let value = text.trim();
    value.is_empty() || value.eq_ignore_ascii_case("none") || value.eq_ignore_ascii_case("disabled")
}

pub(super) fn locale_starts_with(locale: &str, language: &str) -> bool {
    locale
        .get(..language.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(language))
}

pub(super) fn is_japanese_locale(locale: Option<&str>) -> bool {
    locale.is_some_and(|value| locale_starts_with(value, "ja"))
}

pub(super) fn is_kana(ch: char) -> bool {
    matches!(ch, '\u{3041}'..='\u{309f}' | '\u{30a1}'..='\u{30fa}' | '\u{30fd}'..='\u{30ff}'
        | '\u{31f0}'..='\u{31ff}' | '\u{ff66}'..='\u{ff9f}')
}

fn bundled_font_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    dirs.extend(
        env::var_os("CAD_PDF_FONT_DIR")
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from),
    );
    dirs.extend(BUNDLED_FONT_DIR.get().cloned());
    if let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        dirs.push(dir.join("fonts"));
        dirs.push(dir.join("resources/fonts"));
        if let Some(parent) = dir.parent() {
            dirs.push(parent.join("Resources/fonts"));
        }
    }
    dirs
}

fn system_latin_font_paths() -> &'static [&'static str] {
    #[cfg(target_os = "windows")]
    {
        &[
            r"C:\Windows\Fonts\arial.ttf",
            r"C:\Windows\Fonts\segoeui.ttf",
        ]
    }
    #[cfg(target_os = "macos")]
    {
        &["/System/Library/Fonts/Supplemental/Arial.ttf"]
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        &[
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/truetype/liberation2/LiberationSans-Regular.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
        ]
    }
}

fn system_font_paths(japanese: bool, include_latin: bool) -> impl Iterator<Item = PathBuf> {
    #[cfg(target_os = "windows")]
    let (ja, zh): (&[&str], &[&str]) = (
        &[
            r"C:\Windows\Fonts\meiryo.ttc",
            r"C:\Windows\Fonts\YuGothM.ttc",
            r"C:\Windows\Fonts\YuGothR.ttc",
            r"C:\Windows\Fonts\msgothic.ttc",
        ],
        &[
            r"C:\Windows\Fonts\simhei.ttf",
            r"C:\Windows\Fonts\STSONG.TTF",
            r"C:\Windows\Fonts\simfang.ttf",
            r"C:\Windows\Fonts\msyh.ttc",
            r"C:\Windows\Fonts\simsun.ttc",
        ],
    );
    #[cfg(target_os = "macos")]
    let (ja, zh): (&[&str], &[&str]) = (
        &[
            "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
            "/Library/Fonts/Arial Unicode.ttf",
        ],
        &[
            "/System/Library/Fonts/STHeiti Light.ttc",
            "/System/Library/Fonts/PingFang.ttc",
            "/System/Library/Fonts/Supplemental/PingFang.ttc",
        ],
    );
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let (ja, zh): (&[&str], &[&str]) = (
        &["/usr/share/fonts/truetype/noto/NotoSansCJKjp-Regular.ttf"],
        &[
            "/usr/share/fonts/truetype/noto/NotoSansCJKsc-Regular.ttf",
            "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
        ],
    );
    let (first, second) = if japanese { (ja, zh) } else { (zh, ja) };
    let latin: &[&str] = if include_latin {
        system_latin_font_paths()
    } else {
        &[]
    };
    first.iter().chain(second).chain(latin).map(PathBuf::from)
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

    let priority = [(3u16, 10u16), (0, 4), (3, 1), (0, 3)];
    let mut best: Option<(usize, CmapSubtable)> = None;
    for i in 0..num_tables {
        let rec = 4 + i * 8;
        let platform = read_u16(cmap, rec)?;
        let encoding = read_u16(cmap, rec + 2)?;
        let Some(rank) = priority
            .iter()
            .position(|&pair| pair == (platform, encoding))
        else {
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
