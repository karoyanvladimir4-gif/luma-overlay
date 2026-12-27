//! System font loading, text measuring and crisp rasterisation into RGBA
//! pixmaps. Uses `fontdb` to discover installed fonts and `fontdue` to
//! rasterise glyph outlines. Shared (thread-safe) by overlay and export.
//!
//! Pragmatic text pipeline (no external shaping crate):
//! - Font caches are keyed by canonical `fontdb` face ID, so thousands of
//!   unknown family names from a crafted session share one loaded font and one
//!   glyph cache entry per glyph; negative results are cached and the family
//!   map is bounded.
//! - Missing glyphs (CJK, emoji, symbols, …) fall back per glyph to a chain of
//!   installed fallback faces. There is no GSUB/GPOS shaping or ligature
//!   substitution and colour emoji fonts are rasterised as monochrome outlines.
//! - Lines containing right-to-left scripts are laid out in visual order
//!   (RTL runs reversed, LTR runs kept intact, runs reversed for RTL
//!   paragraphs). This is a simplified bidi: no bracket mirroring or full
//!   UAX#9 weak/neutral resolution.
//! - Editing/navigation helpers operate on grapheme clusters (combining marks,
//!   ZWJ sequences, variation selectors, skin-tone modifiers, flags).

use super::cache::{CacheStats, WeightedLru};
use super::limits::MAX_FONT_FAMILY_LEN;
use crate::config::settings::TextAlign;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use tiny_skia::Pixmap;

/// Largest glyph size (in rasterised layer pixels) requested from fontdue.
/// Renderers that need larger output text lower the layer's internal
/// resolution and scale the blit up instead of silently shrinking glyphs
/// relative to bounds and the caret (see [`FontStore::prepare_text_layer`]).
pub const MAX_GLYPH_PX: f32 = 600.0;
/// Bounded caches: arbitrary session family names can never grow them without limit.
const MAX_FAMILY_ENTRIES: usize = 128;
const MAX_LOADED_FACES: usize = 48;
const MAX_GLYPH_ENTRIES: usize = 6000;
const MAX_GLYPH_CACHE_BYTES: usize = 16 * 1024 * 1024;
const MAX_LAYOUT_ENTRIES: usize = 128;
const MAX_LAYOUT_CACHE_BYTES: usize = 16 * 1024 * 1024;
const MAX_ROUTE_ENTRIES: usize = 8192;
/// Padding (in layer pixels of the internal resolution) around rendered text.
const TEXT_LAYER_PAD: f32 = 2.0;
const DEFAULT_FAMILY: &str = "Segoe UI";

/// Preferred fallback faces used per glyph when the requested font has no
/// glyph for a character. Ordered roughly by coverage on stock Windows.
const FALLBACK_FAMILIES: &[&str] = &[
    "Segoe UI Symbol",
    "Segoe UI Emoji",
    "Segoe UI Historic",
    "Microsoft YaHei UI",
    "Microsoft YaHei",
    "SimSun",
    "NSimSun",
    "SimHei",
    "Yu Gothic UI",
    "Yu Gothic",
    "Meiryo",
    "MS Gothic",
    "Malgun Gothic",
    "Microsoft JhengHei",
    "MingLiU",
    "Nirmala UI",
    "Leelawadee UI",
    "Leelawadee",
    "Ebrima",
    "Gadugi",
    "Mongolian Baiti",
    "Myanmar Text",
    "Khmer UI",
    "Lao UI",
    "Arabic Typesetting",
    "Sakkal Majalla",
    "Traditional Arabic",
    "Simplified Arabic",
    "Gisha",
    "David",
    "Miriam",
    "Cambria Math",
    "Arial",
    "Tahoma",
];

/// Canonicalise a requested family name for cache lookups. Empty, over-long
/// or control-character names fall back to the default family instead of
/// creating unbounded cache entries.
pub fn normalize_family(family: &str) -> String {
    let trimmed = family.trim();
    let valid = !trimmed.is_empty()
        && trimmed.len() <= MAX_FONT_FAMILY_LEN
        && !trimmed.chars().any(|c| c.is_control());
    if valid {
        trimmed.to_string()
    } else {
        DEFAULT_FAMILY.to_string()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct GlyphKey {
    font_id: fontdb::ID,
    px_bits: u32,
    ch: char,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct LayoutKey {
    text: String,
    family: String,
    px_bits: u32,
    bold: bool,
    align: u8,
}

fn align_code(align: TextAlign) -> u8 {
    match align {
        TextAlign::Left => 0,
        TextAlign::Center => 1,
        TextAlign::Right => 2,
    }
}

struct LoadedFont {
    font: fontdue::Font,
    id: fontdb::ID,
}

#[derive(Clone)]
pub struct GlyphBitmap {
    pub width: usize,
    pub height: usize,
    pub xmin: i32,
    pub ymin: i32,
    pub advance: f32,
    pub coverage: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LaidLine {
    /// `(character, pen x relative to the line's left edge)` in visual order.
    pub glyphs: Vec<(char, f32)>,
    pub width: f32,
    pub x_offset: f32,
    pub baseline_y: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextLayout {
    pub width: f32,
    pub height: f32,
    pub ascent: f32,
    pub descent: f32,
    pub line_height: f32,
    pub lines: Vec<LaidLine>,
}

impl TextLayout {
    pub fn empty() -> Self {
        Self {
            width: 0.0,
            height: 0.0,
            ascent: 0.0,
            descent: 0.0,
            line_height: 0.0,
            lines: Vec::new(),
        }
    }
}

/// A text layer ready to be rasterised at a fixed internal glyph size. The
/// renderer blits tiles of it so very wide/tall text never disappears.
pub struct TextLayer {
    loaded: Arc<LoadedFont>,
    pub layout: Arc<TextLayout>,
    px: f32,
    color: [u8; 3],
    alpha: f32,
    stretch: f32,
    pad: f32,
}

impl TextLayer {
    /// Width in layer pixels (including padding).
    pub fn width(&self) -> f32 {
        (self.layout.width * self.stretch).ceil().max(1.0) + self.pad * 2.0
    }
    /// Height in layer pixels (including padding).
    pub fn height(&self) -> f32 {
        self.layout.height.ceil().max(1.0) + self.pad * 2.0
    }
    pub fn pad(&self) -> f32 {
        self.pad
    }
}

/// Font database + family list built on first use (or by a background
/// preload thread at startup). Wrapped in `OnceLock` so `FontStore::new()` is
/// instant and never blocks application start-up.
struct FontDatabase {
    db: fontdb::Database,
    families: Vec<String>,
    fallbacks: Vec<fontdb::ID>,
}

impl FontDatabase {
    fn scan() -> Self {
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        // Make sure the Windows core fonts are present even if enumeration missed them.
        if db.faces().next().is_none() {
            if let Ok(root) = std::env::var("SYSTEMROOT") {
                let dir = std::path::Path::new(&root).join("Fonts");
                db.load_fonts_dir(dir);
            }
        }
        let mut set = std::collections::BTreeSet::new();
        for face in db.faces() {
            if let Some((family, _)) = face.families.first() {
                if !family.is_empty() && !family.starts_with('@') {
                    set.insert(family.clone());
                }
            }
        }
        let families: Vec<String> = set.into_iter().collect();
        let mut fallbacks = Vec::new();
        for name in FALLBACK_FAMILIES {
            if let Some(id) = db.query(&fontdb::Query {
                families: &[fontdb::Family::Name(name)],
                weight: fontdb::Weight(400),
                stretch: fontdb::Stretch::Normal,
                style: fontdb::Style::Normal,
            }) {
                if !fallbacks.contains(&id) {
                    fallbacks.push(id);
                }
            }
        }
        Self {
            db,
            families,
            fallbacks,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct LayerCacheKey {
    text: String,
    family: String,
    px_bits: u32,
    bold: bool,
    align: u8,
    color: [u8; 3],
    alpha_bits: u32,
    stretch_bits: u32,
}

/// Largest single-tile text pixmap kept in the rendered-layer cache.
const MAX_CACHED_LAYER_SIDE: f32 = 2048.0;
const MAX_LAYER_CACHE_ENTRIES: usize = 64;
const MAX_LAYER_CACHE_BYTES: usize = 48 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextCacheStats {
    pub glyphs: CacheStats,
    pub layouts: CacheStats,
    pub layers: CacheStats,
}

impl TextCacheStats {
    pub fn total_bytes(&self) -> usize {
        self.glyphs.bytes + self.layouts.bytes + self.layers.bytes
    }
}

pub struct FontStore {
    loaded: OnceLock<FontDatabase>,
    /// `(normalized family, bold)` → resolved face ID (including negative hits).
    family_ids: Mutex<HashMap<(String, bool), Option<fontdb::ID>>>,
    /// Loaded parsed faces keyed by canonical `fontdb::ID` (negative hits cached too).
    faces: Mutex<HashMap<fontdb::ID, Option<Arc<LoadedFont>>>>,
    /// Per-glyph fallback routing: `(primary face, char)` → fallback face (None = use primary).
    routes: Mutex<HashMap<(fontdb::ID, char), Option<fontdb::ID>>>,
    /// Weighted LRUs bounded in bytes + entries: rasterised glyphs, shaped
    /// layouts (metrics/line breaks) and rasterised text/sticky layer tiles.
    glyphs: Mutex<WeightedLru<GlyphKey, Arc<GlyphBitmap>>>,
    layouts: Mutex<WeightedLru<LayoutKey, Arc<TextLayout>>>,
    layers: Mutex<WeightedLru<LayerCacheKey, Arc<Pixmap>>>,
}

impl FontStore {
    /// Cheap constructor: system font discovery is deferred to the first use
    /// (or `preload()` on the background start-up worker).
    pub fn new() -> Self {
        Self {
            loaded: OnceLock::new(),
            family_ids: Mutex::new(HashMap::new()),
            faces: Mutex::new(HashMap::new()),
            routes: Mutex::new(HashMap::new()),
            glyphs: Mutex::new(WeightedLru::new(MAX_GLYPH_CACHE_BYTES, MAX_GLYPH_ENTRIES)),
            layouts: Mutex::new(WeightedLru::new(MAX_LAYOUT_CACHE_BYTES, MAX_LAYOUT_ENTRIES)),
            layers: Mutex::new(WeightedLru::new(
                MAX_LAYER_CACHE_BYTES,
                MAX_LAYER_CACHE_ENTRIES,
            )),
        }
    }

    /// Drop every derived glyph/layout/layer cache (OS memory pressure or
    /// `Engine::trim_caches`). System font metadata and loaded faces stay.
    pub fn trim_caches(&self) {
        self.glyphs.lock().clear();
        self.layouts.lock().clear();
        self.layers.lock().clear();
    }

    /// Snapshot of text cache memory/hit stats for diagnostics/tests.
    pub fn cache_stats(&self) -> TextCacheStats {
        TextCacheStats {
            glyphs: self.glyphs.lock().stats(),
            layouts: self.layouts.lock().stats(),
            layers: self.layers.lock().stats(),
        }
    }

    /// Warm the most common UI/toolbar text layouts and ASCII glyphs on a
    /// background worker so the first chart/tooltip does not pay shaping +
    /// rasterisation cost during activation.
    pub fn prewarm_hot_texts(&self) {
        // Touch the font database once (the expensive system scan).
        let _ = self.ensure_loaded();
        for size in [12.0f32, 13.0, 14.0, 16.0, 24.0] {
            let _ = self.layout_shared(
                "AaBbGg 0123456789",
                DEFAULT_FAMILY,
                size,
                false,
                TextAlign::Left,
            );
            let _ = self.layout_shared(
                "AaBbGg 0123456789",
                DEFAULT_FAMILY,
                size,
                true,
                TextAlign::Left,
            );
        }
        if let Some(face) = self.resolve_font(DEFAULT_FAMILY, false) {
            for ch in
                "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789 .,:;!?+-/()[]%×·—→"
                    .chars()
            {
                let _ = self.glyph(&face, 14.0, ch);
            }
        }
    }

    fn ensure_loaded(&self) -> &FontDatabase {
        self.loaded.get_or_init(FontDatabase::scan)
    }

    /// Force system font discovery to complete (blocking until finished).
    pub fn preload(&self) {
        let _ = self.ensure_loaded();
    }

    pub fn is_loaded(&self) -> bool {
        self.loaded.get().is_some()
    }

    /// Installed font families, sorted alphabetically (deduplicated).
    pub fn families(&self) -> &[String] {
        &self.ensure_loaded().families
    }

    /// Families only if discovery has already completed (never blocks).
    pub fn families_if_loaded(&self) -> Option<&[String]> {
        self.loaded.get().map(|db| db.families.as_slice())
    }

    pub fn has_any_font(&self) -> bool {
        !self.ensure_loaded().families.is_empty()
    }

    fn query_face(
        loaded: &FontDatabase,
        families: &[fontdb::Family<'_>],
        weight: fontdb::Weight,
    ) -> Option<fontdb::ID> {
        loaded.db.query(&fontdb::Query {
            families,
            weight,
            stretch: fontdb::Stretch::Normal,
            style: fontdb::Style::Normal,
        })
    }

    /// Resolve a requested family to a canonical face ID (bounded cache with
    /// negative caching). Unknown families resolve through the fallback chain.
    fn resolve_face_id(&self, family: &str, bold: bool) -> Option<fontdb::ID> {
        let norm = normalize_family(family);
        let key = (norm.clone(), bold);
        if let Some(hit) = self.family_ids.lock().get(&key) {
            return *hit;
        }
        let loaded = self.ensure_loaded();
        let weight = if bold {
            fontdb::Weight(700)
        } else {
            fontdb::Weight(400)
        };
        let fallback = [
            fontdb::Family::Name(DEFAULT_FAMILY),
            fontdb::Family::Name("Arial"),
            fontdb::Family::SansSerif,
        ];
        let mut id = Self::query_face(loaded, &[fontdb::Family::Name(&norm)], weight);
        if id.is_none() {
            // Graceful fallback chain for missing families / weights.
            id = Self::query_face(loaded, &fallback, weight);
        }
        if id.is_none() && bold {
            id = Self::query_face(loaded, &fallback, fontdb::Weight(400));
        }
        let mut cache = self.family_ids.lock();
        // Bounded: once full, new names are resolved without growing the map
        // (legitimate entries stay cached; session validation also caps the
        // number of distinct families).
        if cache.len() < MAX_FAMILY_ENTRIES {
            cache.insert(key, id);
        }
        id
    }

    /// Load (or fetch from cache) the parsed face for a canonical ID.
    fn load_face(&self, id: fontdb::ID) -> Option<Arc<LoadedFont>> {
        if let Some(hit) = self.faces.lock().get(&id) {
            return hit.clone();
        }
        let loaded = self.ensure_loaded();
        let entry = loaded
            .db
            .with_face_data(id, |data, index| {
                let settings = fontdue::FontSettings {
                    collection_index: index,
                    ..fontdue::FontSettings::default()
                };
                fontdue::Font::from_bytes(data, settings)
                    .ok()
                    .map(|font| Arc::new(LoadedFont { font, id }))
            })
            .flatten();
        let mut cache = self.faces.lock();
        if cache.len() < MAX_LOADED_FACES || cache.contains_key(&id) {
            cache.insert(id, entry.clone());
        }
        entry
    }

    fn resolve_font(&self, family: &str, bold: bool) -> Option<Arc<LoadedFont>> {
        let id = self.resolve_face_id(family, bold)?;
        self.load_face(id)
    }

    /// Face ID to use for `ch` when the primary face has no glyph for it.
    fn fallback_face_id(&self, primary: &LoadedFont, ch: char) -> Option<fontdb::ID> {
        if !needs_fallback(ch) || primary.font.lookup_glyph_index(ch) != 0 {
            return None;
        }
        let key = (primary.id, ch);
        if let Some(hit) = self.routes.lock().get(&key) {
            return *hit;
        }
        let loaded = self.ensure_loaded();
        let mut found = None;
        for &fid in &loaded.fallbacks {
            if fid == primary.id {
                continue;
            }
            if let Some(face) = self.load_face(fid) {
                if face.font.lookup_glyph_index(ch) != 0 {
                    found = Some(fid);
                    break;
                }
            }
        }
        let mut routes = self.routes.lock();
        if routes.len() >= MAX_ROUTE_ENTRIES {
            routes.clear();
        }
        routes.insert(key, found);
        found
    }

    /// Face that actually renders `ch`: the primary face, or a fallback face
    /// that contains the glyph.
    fn face_for(&self, primary: &Arc<LoadedFont>, ch: char) -> Arc<LoadedFont> {
        if let Some(fid) = self.fallback_face_id(primary, ch) {
            if let Some(face) = self.load_face(fid) {
                return face;
            }
        }
        primary.clone()
    }

    fn advance_for(&self, primary: &Arc<LoadedFont>, ch: char, px: f32) -> f32 {
        if ch == '\r' || ch == '\n' {
            return 0.0;
        }
        let face = self.face_for(primary, ch);
        face.font.metrics(ch, px).advance_width
    }

    fn glyph(&self, loaded: &Arc<LoadedFont>, px: f32, ch: char) -> Arc<GlyphBitmap> {
        // Callers never request more than MAX_GLYPH_PX (the renderer lowers the
        // layer resolution instead); the clamp here is only a hard safety net.
        let px = px.clamp(0.5, MAX_GLYPH_PX);
        let face = self.face_for(loaded, ch);
        let key = GlyphKey {
            font_id: face.id,
            px_bits: px.to_bits(),
            ch,
        };
        if let Some(g) = self.glyphs.lock().get(&key) {
            return g;
        }
        let (m, bitmap) = face.font.rasterize(ch, px);
        let weight = std::mem::size_of::<GlyphBitmap>() + bitmap.len();
        let glyph = Arc::new(GlyphBitmap {
            width: m.width,
            height: m.height,
            xmin: m.xmin,
            ymin: m.ymin,
            advance: m.advance_width,
            coverage: bitmap,
        });
        self.glyphs.lock().insert(key, glyph.clone(), weight);
        glyph
    }

    fn line_metrics(&self, loaded: &LoadedFont, px: f32) -> (f32, f32, f32) {
        if let Some(m) = loaded.font.horizontal_line_metrics(px) {
            let descent = m.descent; // negative
            let line_height = (m.ascent - descent + m.line_gap).max(px * 1.05);
            (m.ascent, descent, line_height)
        } else {
            let ascent = px * 0.82;
            let descent = -px * 0.22;
            (ascent, descent, px * 1.2)
        }
    }

    /// Measure text and compute per-line glyph positions. `stretch_x` is not
    /// applied here; multiply `width` by it for bounds. `px` is used exactly
    /// (no hidden clamp) so layout, bounds, caret and glyphs agree.
    pub fn layout(
        &self,
        text: &str,
        family: &str,
        px: f32,
        bold: bool,
        align: TextAlign,
    ) -> TextLayout {
        self.layout_shared(text, family, px, bold, align)
            .as_ref()
            .clone()
    }

    /// Cached variant of [`layout`](Self::layout). Cheap to call every frame
    /// for unchanged text; bounded by entry count and total glyph storage.
    pub fn layout_shared(
        &self,
        text: &str,
        family: &str,
        px: f32,
        bold: bool,
        align: TextAlign,
    ) -> Arc<TextLayout> {
        let px = if px.is_finite() && px > 0.0 { px } else { 1.0 };
        let norm = normalize_family(family);
        let key = LayoutKey {
            text: text.to_string(),
            family: norm.clone(),
            px_bits: px.to_bits(),
            bold,
            align: align_code(align),
        };
        if let Some(hit) = self.layouts.lock().get(&key) {
            return hit;
        }
        let layout = Arc::new(self.compute_layout(text, &norm, px, bold, align));
        let glyph_count: usize = layout.lines.iter().map(|l| l.glyphs.len()).sum();
        let weight = std::mem::size_of::<TextLayout>()
            .saturating_add(text.len())
            .saturating_add(norm.len())
            .saturating_add(glyph_count.saturating_mul(std::mem::size_of::<(char, f32)>() + 32));
        self.layouts.lock().insert(key, layout.clone(), weight);
        layout
    }

    fn compute_layout(
        &self,
        text: &str,
        family: &str,
        px: f32,
        bold: bool,
        align: TextAlign,
    ) -> TextLayout {
        let px = if px.is_finite() && px > 0.0 { px } else { 1.0 };
        let Some(loaded) = self.resolve_font(family, bold) else {
            // No fonts at all: rough monospace estimate so callers still get a usable box.
            let w = text.chars().count() as f32 * px * 0.55;
            let h = px * 1.25;
            return TextLayout {
                width: w,
                height: h,
                ascent: px * 0.9,
                descent: -px * 0.25,
                line_height: h,
                lines: vec![],
            };
        };
        let (ascent, descent, line_height) = self.line_metrics(&loaded, px);
        let raw_lines: Vec<&str> = text.split('\n').collect();
        let mut lines: Vec<LaidLine> = Vec::with_capacity(raw_lines.len());
        let mut max_width: f32 = 0.0;
        for (i, line_text) in raw_lines.iter().enumerate() {
            let (glyphs, width) = self.layout_line_glyphs(&loaded, px, line_text);
            max_width = max_width.max(width);
            let baseline_y = ascent + i as f32 * line_height;
            lines.push(LaidLine {
                glyphs,
                width,
                x_offset: 0.0,
                baseline_y,
            });
        }
        for line in &mut lines {
            line.x_offset = match align {
                TextAlign::Left => 0.0,
                TextAlign::Center => (max_width - line.width) / 2.0,
                TextAlign::Right => max_width - line.width,
            };
        }
        let height = ascent + (lines.len().saturating_sub(1)) as f32 * line_height - descent;
        TextLayout {
            width: max_width,
            height,
            ascent,
            descent,
            line_height,
            lines,
        }
    }

    /// Lay out one logical line in visual order with per-glyph font fallback
    /// and simplified bidi run reordering. Returns `(glyphs, width)`.
    fn layout_line_glyphs(
        &self,
        primary: &Arc<LoadedFont>,
        px: f32,
        line: &str,
    ) -> (Vec<(char, f32)>, f32) {
        let clusters = grapheme_clusters(line);
        // Base direction: first strong character decides the paragraph level.
        let mut rtl_base = false;
        'outer: for cluster in &clusters {
            for ch in cluster.chars() {
                if is_rtl_char(ch) {
                    rtl_base = true;
                    break 'outer;
                }
                if is_ltr_strong(ch) {
                    break 'outer;
                }
            }
        }
        // Split clusters into runs of RTL (right-to-left) vs other clusters.
        // Neutral whitespace is resolved the way UAX#9 rule N1/N2 would for our
        // simplified two-class model: inside an RTL paragraph, whitespace after
        // an RTL run stays in that run, otherwise it joins the next RTL run
        // (so a space between Hebrew and Latin lands between them visually).
        let mut runs: Vec<(bool, Vec<usize>)> = Vec::new();
        let mut pending: Vec<usize> = Vec::new();
        for (i, cluster) in clusters.iter().enumerate() {
            let rtl = cluster.chars().any(is_rtl_char);
            let neutral = cluster.chars().all(|c| c == ' ' || c == '\t');
            if rtl_base && neutral {
                match runs.last_mut() {
                    Some((true, idxs)) => idxs.push(i),
                    _ => pending.push(i),
                }
                continue;
            }
            match runs.last_mut() {
                Some((is_rtl, idxs)) if *is_rtl == rtl => {
                    if !pending.is_empty() {
                        idxs.append(&mut pending);
                    }
                    idxs.push(i);
                }
                _ => {
                    let mut idxs = std::mem::take(&mut pending);
                    idxs.push(i);
                    runs.push((rtl, idxs));
                }
            }
        }
        if !pending.is_empty() {
            match runs.last_mut() {
                Some((_, idxs)) => idxs.append(&mut pending),
                None => runs.push((false, pending)),
            }
        }
        let mut ordered: Vec<Vec<usize>> = runs
            .into_iter()
            .map(|(rtl, mut idxs)| {
                if rtl {
                    idxs.reverse();
                }
                idxs
            })
            .collect();
        if rtl_base {
            ordered.reverse();
        }
        let mut glyphs = Vec::with_capacity(line.chars().count());
        let mut pen = 0.0f32;
        for run in ordered {
            for idx in run {
                for ch in clusters[idx].chars() {
                    if ch == '\r' {
                        continue;
                    }
                    glyphs.push((ch, pen));
                    pen += self.advance_for(primary, ch, px);
                }
            }
        }
        (glyphs, pen)
    }

    /// Measured `[width, height]` in pixels for the engine's cached object
    /// bounds.
    pub fn measure(
        &self,
        text: &str,
        family: &str,
        px: f32,
        bold: bool,
        align: TextAlign,
    ) -> [f32; 2] {
        let l = self.layout_shared(text, family, px, bold, align);
        [l.width.max(1.0), l.height.max(1.0)]
    }

    /// Advance width of one character (after font fallback routing).
    pub fn advance(&self, ch: char, family: &str, px: f32, bold: bool) -> f32 {
        let px = if px.is_finite() && px > 0.0 { px } else { 1.0 };
        let Some(loaded) = self.resolve_font(family, bold) else {
            return px * 0.55;
        };
        self.advance_for(&loaded, ch, px)
    }

    /// Single-line width in pixels without allocating a full layout.
    pub fn str_width(&self, text: &str, family: &str, px: f32, bold: bool) -> f32 {
        let px = if px.is_finite() && px > 0.0 { px } else { 1.0 };
        let Some(loaded) = self.resolve_font(family, bold) else {
            return text.chars().count() as f32 * px * 0.55;
        };
        text.chars()
            .filter(|c| *c != '\r' && *c != '\n')
            .map(|c| self.advance_for(&loaded, c, px))
            .sum()
    }

    /// Prepare a text layer rendered at `px` layer pixels (clamped to
    /// [`MAX_GLYPH_PX`]). Returns `None` when there is nothing to draw.
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_text_layer(
        &self,
        text: &str,
        family: &str,
        px: f32,
        bold: bool,
        align: TextAlign,
        color: [u8; 3],
        alpha: f32,
        stretch_x: f32,
    ) -> Option<TextLayer> {
        if text.is_empty() || alpha <= 0.0 || !px.is_finite() || px < 0.5 {
            return None;
        }
        let loaded = self.resolve_font(family, bold)?;
        let px = px.clamp(0.5, MAX_GLYPH_PX);
        let layout = self.layout_shared(text, family, px, bold, align);
        let stretch = if stretch_x.is_finite() {
            stretch_x.clamp(0.1, 8.0)
        } else {
            1.0
        };
        Some(TextLayer {
            loaded,
            layout,
            px,
            color,
            alpha: alpha.clamp(0.0, 1.0),
            stretch,
            pad: TEXT_LAYER_PAD,
        })
    }

    /// Rasterise a text layer (or one tile of it) into `dst`. `dst`'s top-left
    /// corresponds to layer pixel `(offset_x, offset_y)`; glyphs are clipped to
    /// the target bounds by `blend_glyph`.
    pub fn draw_text_layer_tile(
        &self,
        dst: &mut Pixmap,
        layer: &TextLayer,
        offset_x: f32,
        offset_y: f32,
    ) -> bool {
        let (cr, cg, cb) = (
            layer.color[0] as f32,
            layer.color[1] as f32,
            layer.color[2] as f32,
        );
        let dw = dst.width() as f32;
        let dh = dst.height() as f32;
        let mut touched = false;
        for line in &layer.layout.lines {
            for (ch, pen_x) in &line.glyphs {
                if *ch == ' ' || *ch == '\t' || *ch == '\r' {
                    continue;
                }
                let glyph = self.glyph(&layer.loaded, layer.px, *ch);
                if glyph.width == 0 || glyph.height == 0 {
                    continue;
                }
                let gx = layer.pad + (line.x_offset + *pen_x + glyph.xmin as f32) * layer.stretch
                    - offset_x;
                let gy = layer.pad + line.baseline_y
                    - (glyph.ymin + glyph.height as i32) as f32
                    - offset_y;
                let gw = glyph.width as f32 * layer.stretch;
                let gh = glyph.height as f32;
                if gx + gw < 0.0 || gx > dw || gy + gh < 0.0 || gy > dh {
                    continue;
                }
                blend_glyph(dst, &glyph, gx, gy, layer.stretch, cr, cg, cb, layer.alpha);
                touched = true;
            }
        }
        touched
    }

    /// Render a single-tile text layer at `px` layer pixels through a bounded
    /// pixmap cache so static text is not re-rasterised every frame. Returns
    /// `None` when the layer is empty or would need more than one
    /// [`MAX_CACHED_LAYER_SIDE`] tile (the scene renderer then uses the tiled
    /// path). The returned pixmap includes the 2px layer padding.
    #[allow(clippy::too_many_arguments)]
    pub fn cached_text_pixmap(
        &self,
        text: &str,
        family: &str,
        px: f32,
        bold: bool,
        align: TextAlign,
        color: [u8; 3],
        alpha: f32,
        stretch_x: f32,
    ) -> Option<Arc<Pixmap>> {
        if !px.is_finite() || px < 0.5 {
            return None;
        }
        let px = px.min(MAX_GLYPH_PX);
        let layer =
            self.prepare_text_layer(text, family, px, bold, align, color, alpha, stretch_x)?;
        let wf = layer.width().ceil();
        let hf = layer.height().ceil();
        if !wf.is_finite()
            || !hf.is_finite()
            || wf < 1.0
            || hf < 1.0
            || wf > MAX_CACHED_LAYER_SIDE
            || hf > MAX_CACHED_LAYER_SIDE
        {
            return None;
        }
        let (w, h) = (wf as u32, hf as u32);
        let key = LayerCacheKey {
            text: text.to_string(),
            family: normalize_family(family),
            px_bits: px.to_bits(),
            bold,
            align: align_code(align),
            color,
            alpha_bits: layer.alpha.to_bits(),
            stretch_bits: layer.stretch.to_bits(),
        };
        if let Some(hit) = self.layers.lock().get(&key) {
            return Some(hit);
        }
        let mut pixmap = Pixmap::new(w, h)?;
        if !self.draw_text_layer_tile(&mut pixmap, &layer, 0.0, 0.0) {
            return None;
        }
        let pm = Arc::new(pixmap);
        let bytes = w as usize * h as usize * 4;
        self.layers.lock().insert(key, pm.clone(), bytes);
        Some(pm)
    }

    /// Render text to a fresh premultiplied RGBA pixmap (transparent
    /// background) with 2px padding. Returns `None` when there is nothing to
    /// draw or the single-layer size exceeds 8192 px; the scene renderer uses
    /// [`prepare_text_layer`](Self::prepare_text_layer) with tiling/downscaling
    /// so large text is never dropped.
    #[allow(clippy::too_many_arguments)]
    pub fn render_text_pixmap(
        &self,
        text: &str,
        family: &str,
        px: f32,
        bold: bool,
        align: TextAlign,
        color: [u8; 3],
        alpha: f32,
        stretch_x: f32,
    ) -> Option<Pixmap> {
        if text.is_empty() || alpha <= 0.0 || !px.is_finite() || px < 0.5 {
            return None;
        }
        let layer =
            self.prepare_text_layer(text, family, px, bold, align, color, alpha, stretch_x)?;
        let wf = layer.width().ceil();
        let hf = layer.height().ceil();
        if !wf.is_finite() || !hf.is_finite() || wf > 8192.0 || hf > 8192.0 {
            return None;
        }
        let (w, h) = (wf.max(1.0) as u32, hf.max(1.0) as u32);
        let mut pixmap = Pixmap::new(w, h)?;
        if !self.draw_text_layer_tile(&mut pixmap, &layer, 0.0, 0.0) {
            return None;
        }
        Some(pixmap)
    }

    /// Multi-line text rendered into an arbitrary output pixmap – used for
    /// labels (numbered markers, rulers, sticky notes). `px` is clamped to
    /// [`MAX_GLYPH_PX`]; callers scale the surrounding layout accordingly.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_text(
        &self,
        target: &mut Pixmap,
        text: &str,
        family: &str,
        px: f32,
        bold: bool,
        align: TextAlign,
        color: [u8; 3],
        alpha: f32,
        left: f32,
        top: f32,
        max_width: Option<f32>,
    ) -> bool {
        let Some(loaded) = self.resolve_font(family, bold) else {
            return false;
        };
        let px = px.clamp(0.5, MAX_GLYPH_PX);
        let layout = self.layout_shared(text, family, px, bold, align);
        let a_mul = alpha.clamp(0.0, 1.0);
        let (cr, cg, cb) = (color[0] as f32, color[1] as f32, color[2] as f32);
        let mut touched = false;
        for line in &layout.lines {
            let y_shift = top + line.baseline_y;
            for (ch, pen_x) in &line.glyphs {
                if *ch == ' ' || *ch == '\t' || *ch == '\r' {
                    continue;
                }
                let glyph = self.glyph(&loaded, px, *ch);
                if glyph.width == 0 || glyph.height == 0 {
                    continue;
                }
                let gx = left + line.x_offset + *pen_x + glyph.xmin as f32;
                if let Some(mw) = max_width {
                    if gx - left > mw {
                        continue;
                    }
                }
                let gy = y_shift - (glyph.ymin + glyph.height as i32) as f32;
                if gx > target.width() as f32 + 4.0
                    || gy > target.height() as f32 + 4.0
                    || (gx + glyph.width as f32) < -4.0
                    || (gy + glyph.height as f32) < -4.0
                {
                    continue;
                }
                blend_glyph(target, &glyph, gx, gy, 1.0, cr, cg, cb, a_mul);
                touched = true;
            }
        }
        touched
    }

    /// Convenience: width of a single line in pixels (for label backgrounds).
    pub fn line_width(&self, text: &str, family: &str, px: f32, bold: bool) -> f32 {
        self.layout_shared(text, family, px, bold, TextAlign::Left)
            .width
    }
}

impl Default for FontStore {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// Grapheme clusters, bidi classification
// ---------------------------------------------------------------------------

fn floor_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

fn is_regional_indicator(ch: char) -> bool {
    matches!(ch as u32, 0x1F1E6..=0x1F1FF)
}

/// Characters that attach to the preceding cluster (combining marks,
/// variation selectors, ZWJ, emoji modifiers, tag characters, keycap mark).
fn is_extend(ch: char) -> bool {
    matches!(
        ch as u32,
        0x0300..=0x036F
            | 0x0483..=0x0489
            | 0x0591..=0x05BD
            | 0x05BF
            | 0x05C1..=0x05C2
            | 0x05C4..=0x05C5
            | 0x05C7
            | 0x0610..=0x061A
            | 0x064B..=0x065F
            | 0x0670
            | 0x06D6..=0x06DC
            | 0x06DF..=0x06E4
            | 0x06E7..=0x06E8
            | 0x06EA..=0x06ED
            | 0x0711
            | 0x0730..=0x074A
            | 0x07A6..=0x07B0
            | 0x07EB..=0x07F3
            | 0x0816..=0x0819
            | 0x081B..=0x0823
            | 0x0825..=0x0827
            | 0x0829..=0x082D
            | 0x0859..=0x085B
            | 0x08D3..=0x0903
            | 0x093A..=0x094F
            | 0x0951..=0x0957
            | 0x0962..=0x0963
            | 0x0981..=0x0983
            | 0x09BC
            | 0x09BE..=0x09C4
            | 0x09C7..=0x09C8
            | 0x09CB..=0x09CD
            | 0x09D7
            | 0x09E2..=0x09E3
            | 0x0A01..=0x0A03
            | 0x0A3C
            | 0x0A3E..=0x0A42
            | 0x0A47..=0x0A48
            | 0x0A4B..=0x0A4D
            | 0x0E31
            | 0x0E34..=0x0E3A
            | 0x0E47..=0x0E4E
            | 0x0EB1
            | 0x0EB4..=0x0EBC
            | 0x0EC8..=0x0ECD
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x200C..=0x200D
            | 0x20D0..=0x20FF
            | 0xFE00..=0xFE0F
            | 0xFE20..=0xFE2F
            | 0x1F3FB..=0x1F3FF
            | 0xE0020..=0xE007F
            | 0xE0100..=0xE01EF
    )
}

/// Strong right-to-left script characters (Hebrew, Arabic, Syriac, Thaana,
/// NKo, Samaritan, Mandaic, Arabic extended, presentation forms).
pub fn is_rtl_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x0590..=0x05FF
            | 0x0600..=0x06FF
            | 0x0700..=0x074F
            | 0x0750..=0x077F
            | 0x0780..=0x07BF
            | 0x07C0..=0x07FF
            | 0x0800..=0x083F
            | 0x0840..=0x085F
            | 0x0860..=0x086F
            | 0x08A0..=0x08FF
            | 0xFB1D..=0xFDFF
            | 0xFE70..=0xFEFF
            | 0x10800..=0x10FFF
            | 0x1E800..=0x1EFFF
    )
}

/// Strong left-to-right characters (used to find the first strong character
/// for the base direction).
pub fn is_ltr_strong(ch: char) -> bool {
    let c = ch as u32;
    matches!(c,
        0x0041..=0x005A | 0x0061..=0x007A | 0x00C0..=0x02B8 | 0x0370..=0x058F
        | 0x0900..=0x1FFF | 0x2C00..=0xD7FF | 0xF900..=0xFB1C | 0xFF21..=0xFF3A
        | 0xFF41..=0xFF5A | 0x1F000..=0x1FAFF)
        && !is_rtl_char(ch)
}

fn needs_fallback(ch: char) -> bool {
    !ch.is_whitespace() && !ch.is_control()
}

/// Split `s` into user-perceived-ish grapheme clusters: a base character plus
/// following combining marks/variation selectors, ZWJ sequences, skin-tone
/// modifiers, tag sequences, keycaps and regional-indicator pairs.
pub fn grapheme_clusters(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut iter = s.char_indices().peekable();
    while let Some((start, ch)) = iter.next() {
        let mut end = start + ch.len_utf8();
        let mut prev = ch;
        if is_regional_indicator(ch) {
            if let Some(&(j, next)) = iter.peek() {
                if is_regional_indicator(next) {
                    iter.next();
                    end = j + next.len_utf8();
                    prev = next;
                }
            }
        }
        while let Some(&(j, next)) = iter.peek() {
            let joins = is_extend(next) || prev == '\u{200D}' || next == '\u{200D}';
            if !joins {
                break;
            }
            iter.next();
            end = j + next.len_utf8();
            prev = next;
        }
        out.push(&s[start..end]);
    }
    out
}

/// Byte index of the start of the grapheme cluster before `idx` (clamped to
/// char boundaries; returns 0 at the start of the string).
pub fn prev_grapheme_boundary(s: &str, idx: usize) -> usize {
    let idx = floor_char_boundary(s, idx);
    if idx == 0 {
        return 0;
    }
    match grapheme_clusters(&s[..idx]).last() {
        Some(last) => idx - last.len(),
        None => 0,
    }
}

/// Byte index just past the grapheme cluster starting at/after `idx`.
pub fn next_grapheme_boundary(s: &str, idx: usize) -> usize {
    let idx = floor_char_boundary(s, idx);
    if idx >= s.len() {
        return s.len();
    }
    match grapheme_clusters(&s[idx..]).first() {
        Some(first) => idx + first.len(),
        None => s.len(),
    }
}

/// Alpha-blend a rasterised glyph into a premultiplied RGBA pixmap using
/// "source over". `stretch` scales the glyph horizontally with bilinear
/// sampling when it differs from 1.
#[allow(clippy::too_many_arguments)]
fn blend_glyph(
    dst: &mut Pixmap,
    glyph: &GlyphBitmap,
    gx: f32,
    gy: f32,
    stretch: f32,
    cr: f32,
    cg: f32,
    cb: f32,
    alpha_mul: f32,
) {
    let dw = dst.width() as i32;
    let dh = dst.height() as i32;
    let data = dst.data_mut();
    let gw = glyph.width as i32;
    let gh = glyph.height as i32;
    let y0 = gy.round() as i32;

    let blend_pixel = |data: &mut [u8], x: i32, y: i32, cov: f32| {
        if x < 0 || y < 0 || x >= dw || y >= dh {
            return;
        }
        let a = (cov * alpha_mul).clamp(0.0, 1.0);
        if a <= 0.001 {
            return;
        }
        let idx = ((y * dw + x) * 4) as usize;
        let inv = 1.0 - a;
        let pr = cr * a;
        let pg = cg * a;
        let pb = cb * a;
        // Premultiplied source-over in 8-bit space.
        let dr = data[idx] as f32;
        let dg = data[idx + 1] as f32;
        let db = data[idx + 2] as f32;
        let da = data[idx + 3] as f32;
        data[idx] = (pr + dr * inv).round().clamp(0.0, 255.0) as u8;
        data[idx + 1] = (pg + dg * inv).round().clamp(0.0, 255.0) as u8;
        data[idx + 2] = (pb + db * inv).round().clamp(0.0, 255.0) as u8;
        data[idx + 3] = (255.0 * a + da * inv).round().clamp(0.0, 255.0) as u8;
    };

    if (stretch - 1.0).abs() < 0.01 {
        let x0 = gx.round() as i32;
        for row in 0..gh {
            for col in 0..gw {
                let cov = glyph.coverage[(row * gw + col) as usize] as f32 / 255.0;
                if cov > 0.0 {
                    blend_pixel(data, x0 + col, y0 + row, cov);
                }
            }
        }
    } else {
        let dw_scaled = ((gw as f32) * stretch).ceil().max(1.0) as i32;
        let inv_s = 1.0 / stretch;
        for row in 0..gh {
            for dcol in 0..dw_scaled {
                // Map destination column centre back to source column centre.
                let s = (dcol as f32 + 0.5) * inv_s - 0.5;
                let s0 = s.floor() as i32;
                let t = s - s0 as f32;
                let sample = |col: i32| -> f32 {
                    if col < 0 || col >= gw {
                        0.0
                    } else {
                        glyph.coverage[(row * gw + col) as usize] as f32 / 255.0
                    }
                };
                let cov = sample(s0) * (1.0 - t) + sample(s0 + 1) * t;
                if cov > 0.0 {
                    blend_pixel(data, gx.round() as i32 + dcol, y0 + row, cov);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_font_store_is_lazy_until_preloaded_or_used() {
        let store = FontStore::new();
        assert!(!store.is_loaded());
        assert!(store.families_if_loaded().is_none());
        store.preload();
        assert!(store.is_loaded());
        assert_eq!(store.families(), store.families_if_loaded().unwrap());
    }

    #[test]
    fn loads_system_fonts_and_measures_text() {
        let store = FontStore::new();
        assert!(
            store.has_any_font(),
            "Windows should expose installed fonts"
        );
        assert!(
            store
                .families()
                .iter()
                .any(|f| f == "Segoe UI" || f == "Arial" || f == "Tahoma"),
            "expected a core Windows font"
        );
        let a = store.measure("Hello", "Segoe UI", 32.0, false, TextAlign::Left);
        let b = store.measure(
            "Hello world, this is longer",
            "Segoe UI",
            32.0,
            false,
            TextAlign::Left,
        );
        assert!(a[0] > 30.0 && a[1] > 20.0, "unexpected metrics {a:?}");
        assert!(b[0] > a[0]);
        // Larger text measures larger.
        let c = store.measure("Hello", "Segoe UI", 64.0, false, TextAlign::Left);
        assert!(c[0] > a[0] * 1.7 && c[1] > a[1] * 1.7);
    }

    #[test]
    fn unknown_family_falls_back_gracefully() {
        let store = FontStore::new();
        let fallback = store.measure(
            "Fallback",
            "Definitely Not A Font 12345",
            24.0,
            false,
            TextAlign::Left,
        );
        assert!(fallback[0] > 10.0);
    }

    #[test]
    fn layout_px_is_not_silently_clamped() {
        // Font sizes above the old 600 px glyph cap must still measure at their
        // true height/width so bounds, caret and glyphs stay consistent.
        let store = FontStore::new();
        let small = store.layout("Hello", "Segoe UI", 100.0, false, TextAlign::Left);
        let big = store.layout("Hello", "Segoe UI", 1200.0, false, TextAlign::Left);
        let ratio = big.width / small.width;
        assert!(
            (ratio - 12.0).abs() < 0.6,
            "layout must scale linearly with px: {ratio}"
        );
        assert!(big.height > 1200.0, "height {} for 1200px", big.height);
        assert!(store.str_width("Hello", "Segoe UI", 1200.0, false) > small.width * 11.0);
    }

    #[test]
    fn large_glyph_requests_are_bounded_by_the_layer_api() {
        let store = FontStore::new();
        // The layer API caps its internal glyph size to MAX_GLYPH_PX; the
        // renderer compensates by lowering the layer scale.
        let layer = store
            .prepare_text_layer(
                "W",
                "Segoe UI",
                4000.0,
                false,
                TextAlign::Left,
                [255, 255, 255],
                1.0,
                1.0,
            )
            .unwrap();
        // 4000 px requested → glyph size capped at 600 layer px.
        assert!(
            layer.layout.height < 900.0,
            "layer glyph size must be capped: {}",
            layer.layout.height
        );
    }

    #[test]
    fn font_cache_is_canonicalised_and_bounded() {
        let store = FontStore::new();
        for i in 0..600 {
            let name = format!("No Such Font {i}");
            let w = store.measure("Cache", &name, 20.0, false, TextAlign::Left);
            assert!(w[0] > 5.0);
        }
        // Every unknown family resolved to the same fallback face: only a tiny
        // number of faces were loaded, and glyphs are not duplicated per name.
        let faces = store.faces.lock().len();
        assert!(faces <= 4, "loaded faces must stay bounded: {faces}");
        assert!(
            store.family_ids.lock().len() <= MAX_FAMILY_ENTRIES + 1,
            "family cache must stay bounded: {}",
            store.family_ids.lock().len()
        );
        let glyphs = store.glyphs.lock().len();
        // One entry per (face, px, char) — a handful, not one set per family.
        assert!(
            glyphs < 32,
            "glyph cache must not duplicate per family: {glyphs}"
        );
        // Negative cache hit: resolving the same unknown name again does not grow the map.
        let before = store.family_ids.lock().len();
        for i in 0..50 {
            let _ = store.measure(
                "Cache",
                &format!("No Such Font {i}"),
                20.0,
                false,
                TextAlign::Left,
            );
        }
        assert_eq!(store.family_ids.lock().len(), before);
    }

    #[test]
    fn overlong_font_family_names_fall_back_to_default() {
        assert_eq!(normalize_family(""), "Segoe UI");
        assert_eq!(normalize_family("   "), "Segoe UI");
        let long = "A".repeat(MAX_FONT_FAMILY_LEN + 50);
        assert_eq!(normalize_family(&long), "Segoe UI");
        assert_eq!(normalize_family("  Segoe UI  "), "Segoe UI");
        assert_eq!(normalize_family("Bad\u{0007}Name"), "Segoe UI");
    }

    #[test]
    fn layout_cache_returns_equivalent_layouts_and_is_bounded() {
        let store = FontStore::new();
        let a = store.layout("Cached text", "Segoe UI", 24.0, false, TextAlign::Left);
        let b = store.layout("Cached text", "Segoe UI", 24.0, false, TextAlign::Left);
        assert_eq!(a, b);
        assert_eq!(store.layouts.lock().len(), 1);
        for i in 0..(MAX_LAYOUT_ENTRIES + 40) {
            let _ = store.layout_shared(
                &format!("line {i}"),
                "Segoe UI",
                18.0,
                false,
                TextAlign::Left,
            );
        }
        assert!(store.layouts.lock().len() <= MAX_LAYOUT_ENTRIES);
    }

    #[test]
    fn multiline_layout_and_alignment() {
        let store = FontStore::new();
        let one = store.layout("Hello", "Segoe UI", 24.0, false, TextAlign::Left);
        let two = store.layout(
            "Hello\nWorld Wide",
            "Segoe UI",
            24.0,
            false,
            TextAlign::Left,
        );
        assert_eq!(two.lines.len(), 2);
        assert!(two.height > one.height * 1.6);
        assert!(two.width > one.width);
        let left = store.layout("A\nLonger line", "Segoe UI", 24.0, false, TextAlign::Left);
        let right = store.layout("A\nLonger line", "Segoe UI", 24.0, false, TextAlign::Right);
        let center = store.layout("A\nLonger line", "Segoe UI", 24.0, false, TextAlign::Center);
        assert_eq!(right.lines[0].x_offset, right.width - right.lines[0].width);
        assert!(
            center.lines[0].x_offset > 0.0 && center.lines[0].x_offset < right.lines[0].x_offset
        );
        assert_eq!(left.lines[0].x_offset, 0.0);
    }

    fn rendered_pixels(pm: &Pixmap) -> usize {
        pm.data().chunks_exact(4).filter(|p| p[3] > 40).count()
    }

    #[test]
    fn renders_visible_glyph_pixels() {
        let store = FontStore::new();
        let pm = store
            .render_text_pixmap(
                "Ag",
                "Segoe UI",
                48.0,
                true,
                TextAlign::Left,
                [255, 255, 255],
                1.0,
                1.0,
            )
            .unwrap();
        assert!(pm.width() > 30 && pm.height() > 30);
        let opaque = pm.data().chunks(4).filter(|p| p[3] > 128).count();
        assert!(opaque > 100, "expected visible glyph pixels, got {opaque}");
        // White text on transparent background is premultiplied: R==G==B==A for anti-aliased pixels.
        for px in pm.data().chunks(4) {
            assert_eq!(px[0], px[3]);
            assert_eq!(px[1], px[3]);
            assert_eq!(px[2], px[3]);
        }
        // Corners remain transparent (padding).
        assert_eq!(pm.data()[3], 0);
    }

    #[test]
    fn empty_text_renders_nothing() {
        let store = FontStore::new();
        assert!(store
            .render_text_pixmap(
                "",
                "Segoe UI",
                24.0,
                false,
                TextAlign::Left,
                [0, 0, 0],
                1.0,
                1.0
            )
            .is_none());
        assert!(store
            .render_text_pixmap(
                "   ",
                "Segoe UI",
                24.0,
                false,
                TextAlign::Left,
                [0, 0, 0],
                1.0,
                1.0
            )
            .is_none());
        assert!(store
            .render_text_pixmap(
                "x",
                "Segoe UI",
                24.0,
                false,
                TextAlign::Left,
                [0, 0, 0],
                0.0,
                1.0
            )
            .is_none());
    }

    #[test]
    fn stretched_text_is_wider() {
        let store = FontStore::new();
        let normal = store
            .render_text_pixmap(
                "Stretch",
                "Segoe UI",
                30.0,
                false,
                TextAlign::Left,
                [255, 255, 255],
                1.0,
                1.0,
            )
            .unwrap();
        let wide = store
            .render_text_pixmap(
                "Stretch",
                "Segoe UI",
                30.0,
                false,
                TextAlign::Left,
                [255, 255, 255],
                1.0,
                2.0,
            )
            .unwrap();
        assert!(wide.width() as f32 > normal.width() as f32 * 1.7);
        assert_eq!(wide.height(), normal.height());
    }

    #[test]
    fn tiled_layer_rendering_covers_the_whole_long_line() {
        let store = FontStore::new();
        let line = "W".repeat(220);
        let layer = store
            .prepare_text_layer(
                &line,
                "Segoe UI",
                60.0,
                false,
                TextAlign::Left,
                [255, 0, 0],
                1.0,
                1.0,
            )
            .unwrap();
        let (lw, lh) = (layer.width().ceil() as u32, layer.height().ceil() as u32);
        assert!(
            lw > 8192,
            "test line must exceed the old 8192 px layer cap: {lw}"
        );
        // Render the rightmost 512 px slice (layer offset lw - 512) as a tile.
        let tw = 512u32;
        let mut tile = Pixmap::new(tw, lh).unwrap();
        let off = (lw - tw) as f32;
        assert!(store.draw_text_layer_tile(&mut tile, &layer, off, 0.0));
        assert!(
            rendered_pixels(&tile) > 20,
            "the end of a very long line must still produce pixels"
        );
        // And the leftmost slice renders too.
        let mut head = Pixmap::new(tw, lh).unwrap();
        assert!(store.draw_text_layer_tile(&mut head, &layer, 0.0, 0.0));
        assert!(rendered_pixels(&head) > 20);
        // The single-pixmap convenience API refuses layers above 8192 px; the
        // tiled scene renderer (tested in renderer/export tests) does not.
        assert!(store
            .render_text_pixmap(
                &line,
                "Segoe UI",
                60.0,
                false,
                TextAlign::Left,
                [255, 0, 0],
                1.0,
                1.0
            )
            .is_none());
    }

    #[test]
    fn fallback_covers_cjk_emoji_and_mixed_scripts_without_dropping_glyphs() {
        let store = FontStore::new();
        for sample in [
            "日本語のテキスト",
            "中文测试",
            "한국어",
            "😀🚀",
            "Привет",
            "e\u{0301}\u{0327}",
        ] {
            let layout = store.layout(sample, "Segoe UI", 40.0, false, TextAlign::Left);
            assert!(
                layout.width > 10.0,
                "fallback text must have positive width for {sample:?}"
            );
            let pm = store
                .render_text_pixmap(
                    sample,
                    "Segoe UI",
                    40.0,
                    false,
                    TextAlign::Left,
                    [255, 255, 255],
                    1.0,
                    1.0,
                )
                .unwrap_or_else(|| panic!("expected a pixmap for {sample:?}"));
            assert!(
                rendered_pixels(&pm) > 20,
                "expected visible fallback pixels for {sample:?}"
            );
        }
        // Advance of a CJK character is non-zero even though Segoe UI lacks it.
        let cjk = store.advance('日', "Segoe UI", 40.0, false);
        assert!(cjk > 10.0, "routed advance for CJK glyph: {cjk}");
    }

    #[test]
    fn rtl_lines_are_reordered_for_display() {
        let store = FontStore::new();
        let logical = "שלום";
        let ltr = store.layout(logical, "Segoe UI", 40.0, false, TextAlign::Left);
        let glyph_order: Vec<char> = ltr.lines[0].glyphs.iter().map(|(c, _)| *c).collect();
        assert_eq!(
            glyph_order,
            vec!['ם', 'ו', 'ל', 'ש'],
            "a pure Hebrew line must be laid out right-to-left"
        );
        // Mixed RTL paragraph with a Latin run: runs are reversed, the Latin
        // run keeps its internal order.
        let mixed = store.layout("שלום abc", "Segoe UI", 40.0, false, TextAlign::Left);
        let order: String = mixed.lines[0].glyphs.iter().map(|(c, _)| *c).collect();
        assert_eq!(order, "abc םולש");
        // LTR paragraph containing a Hebrew word keeps the sentence order and
        // reverses only the Hebrew run.
        let ltr_mixed = store.layout("say שלום now", "Segoe UI", 40.0, false, TextAlign::Left);
        let order2: String = ltr_mixed.lines[0].glyphs.iter().map(|(c, _)| *c).collect();
        assert_eq!(order2, "say םולש now");
        // Arabic text with digits does not panic and renders.
        let ar = store
            .render_text_pixmap(
                "مرحبا 2026",
                "Segoe UI",
                36.0,
                false,
                TextAlign::Right,
                [255, 255, 255],
                1.0,
                1.0,
            )
            .unwrap();
        assert!(rendered_pixels(&ar) > 30);
    }

    #[test]
    fn grapheme_clusters_group_marks_zwj_and_flags() {
        assert_eq!(grapheme_clusters("abc"), vec!["a", "b", "c"]);
        assert_eq!(grapheme_clusters("e\u{0301}x"), vec!["e\u{0301}", "x"]);
        let family = "👨\u{200D}👩\u{200D}👧";
        assert_eq!(grapheme_clusters(family), vec![family]);
        let flag = "🇺🇸";
        assert_eq!(grapheme_clusters(flag), vec![flag]);
        assert_eq!(grapheme_clusters("👍🏽!"), vec!["👍🏽", "!"]);
        let s = "a\u{0301}b";
        assert_eq!(prev_grapheme_boundary(s, 4), 3);
        assert_eq!(prev_grapheme_boundary(s, 3), 0);
        assert_eq!(prev_grapheme_boundary(s, 1), 0);
        assert_eq!(next_grapheme_boundary(s, 0), 3);
        assert_eq!(next_grapheme_boundary(s, 3), 4);
        assert_eq!(next_grapheme_boundary(s, 4), 4);
        assert_eq!(prev_grapheme_boundary(s, 0), 0);
        assert_eq!(prev_grapheme_boundary("", 0), 0);
        // Mid-codepoint indices never panic or split a character.
        assert_eq!(prev_grapheme_boundary("日", 2), 0);
        assert_eq!(next_grapheme_boundary("日", 1), 3);
    }

    #[test]
    fn combining_marks_share_the_base_glyph_layout_without_panicking() {
        let store = FontStore::new();
        let plain = store.layout("e", "Segoe UI", 32.0, false, TextAlign::Left);
        let marked = store.layout("e\u{0301}", "Segoe UI", 32.0, false, TextAlign::Left);
        assert!(marked.width >= plain.width - 2.0);
        assert_eq!(marked.lines[0].glyphs.len(), 2);
        assert!((marked.lines[0].glyphs[0].1 - plain.lines[0].glyphs[0].1).abs() < 0.01);
    }
}

#[cfg(test)]
mod text_cache_lru_tests {
    use super::*;

    #[test]
    fn trim_caches_drops_layouts_glyphs_and_layers() {
        let store = FontStore::new();
        let _ = store.layout_shared("Cache me", "Segoe UI", 24.0, true, TextAlign::Left);
        let _ = store.cached_text_pixmap(
            "Cache me",
            "Segoe UI",
            24.0,
            true,
            TextAlign::Left,
            [0, 0, 0],
            1.0,
            1.0,
        );
        let stats = store.cache_stats();
        assert!(stats.layouts.bytes > 0, "layout cache populated: {stats:?}");
        assert!(stats.glyphs.bytes > 0, "glyph cache populated: {stats:?}");
        assert!(stats.layers.entries > 0, "layer cache populated: {stats:?}");
        store.trim_caches();
        let cleared = store.cache_stats();
        assert_eq!(
            cleared.total_bytes(),
            0,
            "trim must release all derived caches"
        );
        assert_eq!(cleared.layers.entries, 0);
    }
}
