//! Pure-Rust SVG composition (OKLCH theme grading, optional matte grain/vignette,
//! left-side Species Info Card) and `resvg` rasterization to PNG or RGBA pixels.

use anyhow::{Context, Result, anyhow, bail};
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{ExtendedColorType, ImageEncoder};
use resvg::{tiny_skia, usvg};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::UNIX_EPOCH;

use crate::almanac::Plate;
use crate::config::Config;
use crate::fsutil::{write_atomic, write_atomic_nosync};
use crate::oklch::{ThemePreset, grade_hex, parse_hex};
use crate::paths;

/// The longest side and the most pixels a render may have.
const MAX_SIDE: u32 = 16_384;
const MAX_PIXELS: u64 = 100_000_000;

/// The card and matte are drawn in these units, whatever the output size.
const BASE_W: f64 = 1000.0;
const BASE_H: f64 = 562.0;

const SERIF: [&str; 6] = [
    "Liberation Serif",
    "Noto Serif",
    "DejaVu Serif",
    "Adwaita Serif",
    "Georgia",
    "Times New Roman",
];
const SANS: [&str; 6] =
    ["Liberation Sans", "Noto Sans", "Adwaita Sans", "DejaVu Sans", "Cantarell", "Arial"];
const MONO: [&str; 6] = [
    "Liberation Mono",
    "Noto Sans Mono",
    "Adwaita Mono",
    "DejaVu Sans Mono",
    "Fira Code",
    "Courier New",
];

const CARD_EXPLICIT_FAMILIES: [&str; 5] =
    ["PragmataPro Liga", "Liberation Mono", "Liberation Serif", "Georgia", "Liberation Sans"];

const FONT_CACHE_VERSION: u32 = 2;
const FONT_DIR_MAX_DEPTH: usize = 6;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct FontCache {
    version: u32,
    dirs: Vec<(PathBuf, u64, u32)>,
    sans: Option<String>,
    serif: Option<String>,
    mono: Option<String>,
    paths: Vec<PathBuf>,
}

fn dir_mtime_key(path: &Path) -> Option<(u64, u32)> {
    let m = std::fs::metadata(path).ok()?.modified().ok()?;
    let d = m.duration_since(UNIX_EPOCH).unwrap_or_default();
    Some((d.as_secs(), d.subsec_nanos()))
}

fn walk_font_dirs(dir: &Path, depth: usize, out: &mut Vec<(PathBuf, u64, u32)>) {
    let Some((secs, nanos)) = dir_mtime_key(dir) else {
        return;
    };
    out.push((dir.to_path_buf(), secs, nanos));
    if depth == 0 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_type().is_ok_and(|ft| ft.is_dir()) {
            walk_font_dirs(&entry.path(), depth - 1, out);
        }
    }
}

fn collect_font_dir_mtimes(roots: &[PathBuf]) -> Vec<(PathBuf, u64, u32)> {
    let mut out = Vec::new();
    for root in roots {
        if root.is_dir() {
            walk_font_dirs(root, FONT_DIR_MAX_DEPTH, &mut out);
        }
    }
    out.sort();
    out.dedup();
    out
}

fn system_font_dirs() -> Vec<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        vec![
            PathBuf::from("/System/Library/Fonts"),
            PathBuf::from("/Library/Fonts"),
            paths::home_dir().join("Library/Fonts"),
        ]
    }
    #[cfg(target_os = "windows")]
    {
        let mut dirs = Vec::new();
        if let Some(win) = std::env::var_os("WINDIR") {
            dirs.push(PathBuf::from(win).join("Fonts"));
        } else {
            dirs.push(PathBuf::from(r"C:\Windows\Fonts"));
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            dirs.push(PathBuf::from(local).join(r"Microsoft\Windows\Fonts"));
        }
        dirs
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        vec![
            PathBuf::from("/usr/share/fonts"),
            PathBuf::from("/usr/local/share/fonts"),
            paths::data_home().join("fonts"),
            paths::home_dir().join(".fonts"),
        ]
    }
}

fn has_family(db: &usvg::fontdb::Database, name: &str) -> bool {
    db.faces().any(|f| f.families.iter().any(|(n, _)| n.eq_ignore_ascii_case(name)))
}

/// Point the CSS generic families at fonts this system has, so text never
/// renders blank for want of one particular family.
fn choose_generic_families(
    db: &mut usvg::fontdb::Database,
) -> (Option<String>, Option<String>, Option<String>) {
    let any = |mono: bool| {
        db.faces()
            .filter(|f| !mono || f.monospaced)
            .find_map(|f| f.families.first().map(|(n, _)| n.clone()))
    };
    let pick = |names: &[&str]| names.iter().find(|n| has_family(db, n)).map(|n| n.to_string());
    let sans = pick(&SANS).or_else(|| any(false));
    let serif = pick(&SERIF).or_else(|| sans.clone());
    let mono = pick(&MONO).or_else(|| any(true)).or_else(|| sans.clone());
    if let Some(f) = &sans {
        db.set_sans_serif_family(f.clone());
    }
    if let Some(f) = &serif {
        db.set_serif_family(f.clone());
    }
    if let Some(f) = &mono {
        db.set_monospace_family(f.clone());
    }
    (sans, serif, mono)
}

fn face_source_path(source: &usvg::fontdb::Source) -> Option<&Path> {
    match source {
        usvg::fontdb::Source::File(p) | usvg::fontdb::Source::SharedFile(p, _) => Some(p.as_path()),
        usvg::fontdb::Source::Binary(_) => None,
    }
}

fn collect_family_paths(
    db: &usvg::fontdb::Database,
    sans: Option<&str>,
    serif: Option<&str>,
    mono: Option<&str>,
) -> Vec<PathBuf> {
    let mut wanted: Vec<&str> = [sans, serif, mono].into_iter().flatten().collect();
    wanted.extend_from_slice(&CARD_EXPLICIT_FAMILIES);
    let mut paths = Vec::new();
    for face in db.faces() {
        let matches =
            face.families.iter().any(|(n, _)| wanted.iter().any(|w| n.eq_ignore_ascii_case(w)));
        if matches && let Some(p) = face_source_path(&face.source) {
            paths.push(p.to_path_buf());
        }
    }
    paths.sort();
    paths.dedup();
    paths
}

fn load_fontdb_from_cache(cache: &FontCache) -> Option<usvg::fontdb::Database> {
    if cache.paths.is_empty() {
        return None;
    }
    let mut db = usvg::fontdb::Database::new();
    for path in &cache.paths {
        db.load_font_file(path).ok()?;
    }
    if db.is_empty() {
        return None;
    }
    for fam in [&cache.sans, &cache.serif, &cache.mono].into_iter().flatten() {
        if !has_family(&db, fam) {
            return None;
        }
    }
    if let Some(f) = &cache.sans {
        db.set_sans_serif_family(f.clone());
    }
    if let Some(f) = &cache.serif {
        db.set_serif_family(f.clone());
    }
    if let Some(f) = &cache.mono {
        db.set_monospace_family(f.clone());
    }
    Some(db)
}

fn load_fontdb_with_cache(
    cache_path: &Path,
    font_dirs: &[PathBuf],
    scan_system: impl FnOnce(&mut usvg::fontdb::Database),
) -> (usvg::fontdb::Database, bool) {
    let dirs = collect_font_dir_mtimes(font_dirs);
    if !dirs.is_empty()
        && let Ok(raw) = std::fs::read_to_string(cache_path)
        && let Ok(cache) = serde_json::from_str::<FontCache>(&raw)
        && cache.version == FONT_CACHE_VERSION
        && cache.dirs == dirs
        && let Some(db) = load_fontdb_from_cache(&cache)
    {
        return (db, true);
    }

    let mut db = usvg::fontdb::Database::new();
    scan_system(&mut db);
    let (sans, serif, mono) = choose_generic_families(&mut db);
    if !dirs.is_empty() {
        let paths = collect_family_paths(&db, sans.as_deref(), serif.as_deref(), mono.as_deref());
        if !paths.is_empty() {
            let cache = FontCache { version: FONT_CACHE_VERSION, dirs, sans, serif, mono, paths };
            if let Ok(raw) = serde_json::to_vec(&cache) {
                let _ = write_atomic_nosync(cache_path, &raw);
            }
        }
    }
    (db, false)
}

fn empty_fontdb() -> Arc<usvg::fontdb::Database> {
    static EMPTY_DB: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    EMPTY_DB.get_or_init(|| Arc::new(usvg::fontdb::Database::new())).clone()
}

fn shared_fontdb() -> Arc<usvg::fontdb::Database> {
    static FONT_DB: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    FONT_DB
        .get_or_init(|| {
            let (db, _) = load_fontdb_with_cache(
                &paths::font_cache_file(),
                &system_font_dirs(),
                usvg::fontdb::Database::load_system_fonts,
            );
            Arc::new(db)
        })
        .clone()
}

/// Whether any font is installed to draw the species card with.
pub fn has_fonts() -> bool {
    !shared_fontdb().is_empty()
}

/// Refuse output sizes that are empty or would exhaust memory.
pub fn check_size(width: u32, height: u32) -> Result<()> {
    if width == 0 || height == 0 {
        bail!("width and height must be at least 1 (got {width}x{height})");
    }
    if width.max(height) > MAX_SIDE || u64::from(width) * u64::from(height) > MAX_PIXELS {
        bail!(
            "{width}x{height} is too large (at most {MAX_SIDE} on a side and {} megapixels)",
            MAX_PIXELS / 1_000_000
        );
    }
    Ok(())
}

pub struct RenderOptions<'a> {
    pub theme: &'a ThemePreset,
    pub embrace: f64,
    pub show_card: bool,
    pub show_matte: bool,
    pub width: u32,
    pub height: u32,
    pub date_label: Option<&'a str>,
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn wrap_two_lines(text: &str, max_chars: usize) -> (String, String) {
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.is_empty() {
        return (String::new(), String::new());
    }
    let mut line1 = String::new();
    let mut split_idx = words.len();
    for (idx, word) in words.iter().enumerate() {
        let len = |s: &str| s.chars().count();
        let next_len = if line1.is_empty() { len(word) } else { len(&line1) + 1 + len(word) };
        if next_len > max_chars && !line1.is_empty() {
            split_idx = idx;
            break;
        }
        if !line1.is_empty() {
            line1.push(' ');
        }
        line1.push_str(word);
    }
    let mut line2 = words[split_idx..].join(" ");
    if line2.chars().count() > max_chars + 4 {
        line2 = line2.chars().take(max_chars).collect();
        line2.push_str("...");
    }
    (line1, line2)
}

/// A plate's drawing, lifted out of its own root `<svg>`.
struct ArtRef<'a> {
    min_x: f64,
    min_y: f64,
    w: f64,
    h: f64,
    /// Namespaces and presentation attributes the root carried.
    attrs: String,
    inner: &'a str,
}

fn parse_length(raw: &str) -> Option<f64> {
    raw.trim().trim_end_matches("px").parse().ok().filter(|n: &f64| n.is_finite() && *n > 0.0)
}

fn parse_art(svg: &str) -> Result<ArtRef<'_>> {
    let popts = usvg::roxmltree::ParsingOptions { allow_dtd: true, ..Default::default() };
    let doc = usvg::roxmltree::Document::parse_with_options(svg, popts).context("parsing SVG")?;
    let root = doc.root_element();
    if root.tag_name().name() != "svg" {
        bail!("root element is <{}>, not <svg>", root.tag_name().name());
    }

    let view: Vec<f64> = root
        .attribute("viewBox")
        .unwrap_or_default()
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|p| !p.is_empty())
        .map_while(|p| p.parse().ok())
        .collect();
    let (min_x, min_y, w, h) = match view[..] {
        [x, y, w, h] if w > 0.0 && h > 0.0 => (x, y, w, h),
        _ => (
            0.0,
            0.0,
            root.attribute("width").and_then(parse_length).unwrap_or(1376.0),
            root.attribute("height").and_then(parse_length).unwrap_or(768.0),
        ),
    };
    if ![min_x, min_y, w, h].iter().all(|n| n.is_finite()) {
        bail!("viewBox is not finite");
    }

    let mut attrs = String::new();
    for ns in root.namespaces() {
        if let Some(name) = ns.name().filter(|n| *n != "xml") {
            let _ = write!(attrs, " xmlns:{name}=\"{}\"", xml_escape(ns.uri()));
        }
    }
    let placing = ["viewBox", "width", "height", "x", "y", "preserveAspectRatio", "version"];
    for a in root.attributes() {
        if a.namespace().is_none() && !placing.contains(&a.name()) {
            let _ = write!(attrs, " {}=\"{}\"", a.name(), xml_escape(a.value()));
        }
    }
    let inner = match (root.first_child(), root.last_child()) {
        (Some(a), Some(b)) => &svg[a.range().start..b.range().end],
        _ => "",
    };
    Ok(ArtRef { min_x, min_y, w, h, attrs, inner })
}

fn is_extra_slot(name: &str) -> bool {
    let Some(digits) = name.strip_prefix('c') else { return false };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    if digits.len() > 1 && digits.starts_with('0') {
        return false;
    }
    digits.parse::<usize>().is_ok_and(|idx| idx < crate::trace::MAX_K)
}

fn substitute_css_vars_into(
    out: &mut String,
    raw: &str,
    vars: &HashMap<&str, String>,
    bg_hex: &str,
) {
    const PREFIX: &str = "var(--";
    let mut rest = raw;
    while let Some(pos) = rest.find(PREFIX) {
        out.push_str(&rest[..pos]);
        let after_prefix = &rest[pos + PREFIX.len()..];
        if let Some(end) = after_prefix.find(')') {
            let name = &after_prefix[..end];
            if name == "bg" {
                out.push_str(bg_hex);
                rest = &after_prefix[end + 1..];
                continue;
            }
            if let Some(val) = vars.get(name) {
                out.push_str(val);
                rest = &after_prefix[end + 1..];
                continue;
            }
            if is_extra_slot(name) {
                out.push_str(bg_hex);
                rest = &after_prefix[end + 1..];
                continue;
            }
        }
        out.push_str(PREFIX);
        rest = after_prefix;
    }
    out.push_str(rest);
}

/// The drawing surface, in the matte's units, with the output's aspect ratio.
struct Canvas {
    w: f64,
    h: f64,
    fit: &'static str,
}

impl Canvas {
    fn for_output(width: u32, height: u32) -> Self {
        let aspect = f64::from(width) / f64::from(height).max(1.0);
        if aspect > 1.9 {
            // Ultrawide: whole plate at full height, on the right where its
            // subject sits, with the plate's own ground filling the left.
            Self { w: BASE_H * aspect, h: BASE_H, fit: "xMaxYMid meet" }
        } else if aspect < 1.2 {
            // Square or portrait: a filled frame would cut the subject off.
            Self { w: BASE_W, h: BASE_W / aspect, fit: "xMidYMid meet" }
        } else if aspect >= BASE_W / BASE_H {
            Self { w: BASE_H * aspect, h: BASE_H, fit: "xMaxYMid slice" }
        } else {
            Self { w: BASE_W, h: BASE_W / aspect, fit: "xMaxYMid slice" }
        }
    }
}

/// Apply OKLCH color variables and compose a unified self-contained SVG string.
pub fn compose_svg(raw_plate_svg: &str, plate: &Plate, opts: &RenderOptions<'_>) -> Result<String> {
    let art = parse_art(raw_plate_svg)?;
    let bg_hex = opts.theme.bg_hex(&plate.bg_hex);
    let mut vars: HashMap<&str, String> = HashMap::with_capacity(plate.colors.len());
    for col in &plate.colors {
        vars.entry(col.slot.as_str())
            .or_insert_with(|| grade_hex(&col.hex, opts.theme, opts.embrace));
    }

    let canvas = Canvas::for_output(opts.width, opts.height);
    let (cw, ch) = (canvas.w, canvas.h);
    let is_light = opts.theme.is_light();
    let suite_pal = bar_anchor::palette::ThemeId::parse(&opts.theme.name())
        .map(bar_anchor::palette::Palette::for_theme);

    let ArtRef { min_x, min_y, w: vb_w, h: vb_h, attrs, inner } = art;
    let fit = canvas.fit;
    let mut out = String::with_capacity(raw_plate_svg.len() + 2048);
    let _ = write!(
        out,
        r#"<svg width="{w}" height="{h}" viewBox="0 0 {cw} {ch}" xmlns="http://www.w3.org/2000/svg">
  <rect width="{cw}" height="{ch}" fill="{bg_hex}"/>
  <svg x="0" y="0" width="{cw}" height="{ch}" viewBox="{min_x} {min_y} {vb_w} {vb_h}" preserveAspectRatio="{fit}">
<g"#,
        w = opts.width,
        h = opts.height,
    );
    substitute_css_vars_into(&mut out, &attrs, &vars, &bg_hex);
    out.push_str(">\n");
    substitute_css_vars_into(&mut out, inner, &vars, &bg_hex);
    out.push_str("\n</g>\n  </svg>\n");

    if opts.show_matte {
        let (border_col, tick_col) = match &suite_pal {
            Some(p) => (bar_anchor::palette::hex(p.border), bar_anchor::palette::hex(p.accent)),
            None if is_light => ("#c4a381".to_string(), "#c95d3e".to_string()),
            None => ("#4c566a".to_string(), "#88c0d0".to_string()),
        };
        let _ = write!(
            out,
            r##"  <defs>
    <radialGradient id="daypressVignette" cx="68%" cy="48%" r="76%">
      <stop offset="0%" stop-color="#ffffff" stop-opacity="0.035"/>
      <stop offset="55%" stop-color="#000000" stop-opacity="0"/>
      <stop offset="100%" stop-color="#000000" stop-opacity="0.22"/>
    </radialGradient>
  </defs>
  <rect width="{cw}" height="{ch}" fill="url(#daypressVignette)"/>
  <rect x="14" y="14" width="{bw}" height="{bh}" rx="4" fill="none" stroke="{border_col}" stroke-opacity="0.45" stroke-width="1"/>
  <path d="M14 34 L14 14 L34 14 M{r2} 14 L{r} 14 L{r} 34 M14 {b2} L14 {b} L34 {b} M{r2} {b} L{r} {b} L{r} {b2}" fill="none" stroke="{tick_col}" stroke-opacity="0.55" stroke-width="1.3"/>
"##,
            bw = cw - 28.0,
            bh = ch - 28.0,
            r = cw - 14.0,
            r2 = cw - 34.0,
            b = ch - 14.0,
            b2 = ch - 34.0,
        );
    }

    if opts.show_card {
        let (
            card_bg,
            card_stroke,
            kicker_col,
            title_col,
            sub_col,
            lbl_col,
            note_lbl,
            body_col,
            foot_col,
        ) = match &suite_pal {
            Some(p) => (
                bar_anchor::palette::hex(p.panel),
                bar_anchor::palette::hex(p.border),
                bar_anchor::palette::hex(p.accent),
                bar_anchor::palette::hex(p.bright),
                bar_anchor::palette::hex(p.go),
                bar_anchor::palette::hex(p.accent),
                bar_anchor::palette::hex(p.caution),
                bar_anchor::palette::hex(p.fg),
                bar_anchor::palette::hex(p.dim),
            ),
            None if is_light => (
                "#f4ede1".into(),
                "#c4a381".into(),
                "#c95d3e".into(),
                "#2e241f".into(),
                "#7d5a44".into(),
                "#7d5a44".into(),
                "#c95d3e".into(),
                "#2e241f".into(),
                "#7d5a44".into(),
            ),
            None => (
                "#2e3440".into(),
                "#4c566a".into(),
                "#88c0d0".into(),
                "#eceff4".into(),
                "#a3be8c".into(),
                "#88c0d0".into(),
                "#ebcb8b".into(),
                "#d8dee9".into(),
                "#81a1c1".into(),
            ),
        };
        let (id1, id2) = wrap_two_lines(&plate.id_key, 38);
        let (n1, n2) = wrap_two_lines(&plate.note, 42);
        let date_str = opts.date_label.unwrap_or("DAILY BOTANICAL");
        let foot = format!(
            "cat: {}  |  theme: {}  |  no. {:03}",
            plate.category.slug(),
            opts.theme.name(),
            plate.number
        );
        let _ = write!(
            out,
            r##"  <g>
    <rect x="28" y="48" width="328" height="252" rx="8" fill="{card_bg}" fill-opacity="0.90" stroke="{card_stroke}" stroke-width="1.2"/>
    <text x="44" y="72" font-family="PragmataPro Liga, Liberation Mono, monospace" font-size="10.5" font-weight="700" letter-spacing="1.1" fill="{kicker_col}">{}</text>
    <text x="44" y="101" font-family="Liberation Serif, Georgia, serif" font-style="italic" font-size="23" font-weight="700" fill="{title_col}">{}</text>
    <text x="44" y="122" font-family="Liberation Sans, sans-serif" font-size="11.5" font-weight="600" fill="{sub_col}">{} - {}</text>
    <line x1="44" y1="135" x2="340" y2="135" stroke="{card_stroke}" stroke-width="1"/>
    <text x="44" y="156" font-family="Liberation Sans, sans-serif" font-size="11" font-weight="700" fill="{lbl_col}">ID:</text>
    <text x="68" y="156" font-family="Liberation Sans, sans-serif" font-size="11" fill="{body_col}">{}</text>
    <text x="68" y="172" font-family="Liberation Sans, sans-serif" font-size="11" fill="{body_col}">{}</text>
    <text x="44" y="198" font-family="Liberation Sans, sans-serif" font-size="11" font-weight="700" fill="{note_lbl}">Field note:</text>
    <text x="44" y="216" font-family="Liberation Sans, sans-serif" font-size="11" fill="{body_col}">{}</text>
    <text x="44" y="232" font-family="Liberation Sans, sans-serif" font-size="11" fill="{body_col}">{}</text>
    <line x1="44" y1="252" x2="340" y2="252" stroke="{card_stroke}" stroke-opacity="0.55" stroke-width="1"/>
    <text x="44" y="274" font-family="PragmataPro Liga, Liberation Mono, monospace" font-size="10" fill="{foot_col}">{}</text>
  </g>
"##,
            xml_escape(date_str),
            xml_escape(&plate.latin),
            xml_escape(&plate.common),
            xml_escape(&plate.family),
            xml_escape(&id1),
            xml_escape(&id2),
            xml_escape(&n1),
            xml_escape(&n2),
            xml_escape(&foot),
        );
    }

    out.push_str("</svg>\n");
    Ok(out)
}

/// Rasterize a composed SVG to an opaque `width x height` pixmap over `bg_hex`.
fn rasterize_svg(
    svg_str: &str,
    bg_hex: &str,
    width: u32,
    height: u32,
    need_fonts: bool,
) -> Result<tiny_skia::Pixmap> {
    check_size(width, height)?;
    let fontdb = if need_fonts { shared_fontdb() } else { empty_fontdb() };
    let mut opt = usvg::Options { fontdb, ..usvg::Options::default() };
    // A plate draws itself; it never reads other files.
    opt.image_href_resolver.resolve_string = Box::new(|_, _| None);

    let tree = usvg::Tree::from_data(svg_str.as_bytes(), &opt).context("parsing SVG in usvg")?;
    let mut pixmap = tiny_skia::Pixmap::new(width, height)
        .ok_or_else(|| anyhow!("invalid raster target {width}x{height}"))?;
    let [r, g, b] = parse_hex(bg_hex)?;
    pixmap.fill(tiny_skia::Color::from_rgba8(r, g, b, 255));

    let tree_size = tree.size();
    let sx = width as f32 / tree_size.width().max(1.0);
    let sy = height as f32 / tree_size.height().max(1.0);
    let transform = tiny_skia::Transform::from_scale(sx, sy);
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    Ok(pixmap)
}

fn render_pixmap(
    raw_plate_svg: &str,
    plate: &Plate,
    opts: &RenderOptions<'_>,
) -> Result<tiny_skia::Pixmap> {
    check_size(opts.width, opts.height)?;
    let svg = compose_svg(raw_plate_svg, plate, opts)
        .with_context(|| format!("reading the SVG of plate `{}`", plate.id))?;
    rasterize_svg(&svg, &opts.theme.bg_hex(&plate.bg_hex), opts.width, opts.height, opts.show_card)
        .with_context(|| format!("rendering plate `{}`", plate.id))
}

fn encode_png_fast(pixmap: &tiny_skia::Pixmap) -> Result<Vec<u8>> {
    // Pixmaps are filled opaque over `bg_hex`, so RGB8 matches RGBA8 without alpha overhead.
    let (pixels, _) = pixmap.data().as_chunks::<4>();
    let mut rgb = Vec::with_capacity(pixels.len() * 3);
    for p in pixels {
        rgb.extend_from_slice(&[p[0], p[1], p[2]]);
    }
    let mut out = Vec::new();
    let encoder = PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::Sub);
    encoder
        .write_image(&rgb, pixmap.width(), pixmap.height(), ExtendedColorType::Rgb8)
        .context("encoding PNG")?;
    Ok(out)
}

pub fn render_to_png_bytes(
    raw_plate_svg: &str,
    plate: &Plate,
    opts: &RenderOptions<'_>,
) -> Result<Vec<u8>> {
    encode_png_fast(&render_pixmap(raw_plate_svg, plate, opts)?)
}

/// Render a plate into opaque RGBA bytes (ready for GTK4 `MemoryTexture`).
pub fn render_to_rgba(
    raw_plate_svg: &str,
    plate: &Plate,
    opts: &RenderOptions<'_>,
) -> Result<Vec<u8>> {
    Ok(render_pixmap(raw_plate_svg, plate, opts)?.take())
}

pub fn render_to_file(
    raw_plate_svg: &str,
    plate: &Plate,
    opts: &RenderOptions<'_>,
    out_path: &Path,
) -> Result<()> {
    write_atomic(out_path, &render_to_png_bytes(raw_plate_svg, plate, opts)?)
}

/// Write a rendered PNG atomically without `sync_all` for regenerable cache outputs.
pub fn render_to_cache_file(
    raw_plate_svg: &str,
    plate: &Plate,
    opts: &RenderOptions<'_>,
    out_path: &Path,
) -> Result<()> {
    write_atomic_nosync(out_path, &render_to_png_bytes(raw_plate_svg, plate, opts)?)
}

/// Build `RenderOptions` using config + optional overrides cleanly.
pub fn options_from_config<'a>(
    cfg: &Config,
    theme: &'a ThemePreset,
    width: u32,
    height: u32,
    show_card: bool,
    date_label: Option<&'a str>,
) -> RenderOptions<'a> {
    RenderOptions {
        theme,
        embrace: cfg.nord_embrace,
        show_card,
        show_matte: cfg.show_matte,
        width,
        height,
        date_label,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::almanac::{Category, PlateColor};

    const RAW: &str = r#"<svg viewBox="0 0 800 450" xmlns="http://www.w3.org/2000/svg"><rect width="800" height="450" fill="var(--bg)"/><circle cx="580" cy="225" r="90" fill="var(--c0)"/></svg>"#;

    fn plate() -> Plate {
        Plate {
            id: "test-leaf".into(),
            number: 1,
            latin: "Ginkgo biloba".into(),
            common: "Maidenhair Tree".into(),
            family: "Ginkgoaceae".into(),
            category: Category::Leaf,
            months: vec![11, 12],
            day_slot: Some("12-06".into()),
            tags: vec!["trees".into()],
            id_key: "Bilobed fan leaves & dichotomous veins without a midrib".into(),
            note: "Living fossil holding bright yellow foliage into frost.".into(),
            bg_hex: "#f3f1e9".into(),
            colors: vec![PlateColor { slot: "c0".into(), hex: "#edbd15".into() }],
        }
    }

    fn opts(width: u32, height: u32, show_card: bool) -> RenderOptions<'static> {
        RenderOptions {
            theme: &ThemePreset::Nord,
            embrace: 0.90,
            show_card,
            show_matte: true,
            width,
            height,
            date_label: Some("DEC 06 - NO. 001"),
        }
    }

    fn pixel(rgba: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * width + x) * 4) as usize;
        rgba[i..i + 4].try_into().unwrap()
    }

    #[test]
    fn encodes_a_png_of_the_requested_size() {
        let bytes = render_to_png_bytes(RAW, &plate(), &opts(320, 180, true)).unwrap();
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
        let img = image::load_from_memory(&bytes).unwrap();
        assert_eq!((img.width(), img.height()), (320, 180));
    }

    #[test]
    fn the_card_draws_its_text() {
        if !has_fonts() {
            return;
        }
        let o = opts(1000, 562, true);
        let card = render_to_rgba(RAW, &plate(), &o).unwrap();
        // Title ink, brighter than the card's own ground and stroke.
        let mut lit = 0;
        for y in 80..110 {
            for x in 44..300 {
                let p = pixel(&card, 1000, x, y);
                lit += usize::from(p[0] > 180 && p[1] > 180 && p[2] > 180);
            }
        }
        assert!(lit > 100, "only {lit} title pixels");
    }

    #[test]
    fn every_aspect_ratio_is_opaque_to_its_edges() {
        for (w, h) in [(256, 144), (344, 144), (192, 120), (144, 256), (100, 100), (2560, 1440)] {
            let rgba = render_to_rgba(RAW, &plate(), &opts(w, h, true)).unwrap();
            let (px, _) = rgba.as_chunks::<4>();
            assert!(px.iter().all(|p| p[3] == 255), "{w}x{h} has see-through pixels");
            // The matte's corner keeps the theme's ground, darkened by the vignette.
            assert!(pixel(&rgba, w, 0, h - 1)[0] < 60, "{w}x{h} corner is not the ground");
        }
    }

    #[test]
    fn accepts_svgs_other_tools_write() {
        let wants = render_to_rgba(RAW, &plate(), &opts(160, 90, false)).unwrap();
        let variants = [
            RAW.replacen("<svg", "<?xml version=\"1.0\"?>\n<!-- made > elsewhere -->\n<svg", 1),
            RAW.replacen("<svg", "<svg xmlns:xlink=\"http://www.w3.org/1999/xlink\"", 1),
            RAW.replace("0 0 800 450", "0,0,800,450"),
            RAW.replace("viewBox=\"0 0 800 450\"", "width=\"800px\" height=\"450\""),
        ];
        for v in variants {
            let got = render_to_rgba(&v, &plate(), &opts(160, 90, false)).unwrap();
            assert!(got == wants, "{v}");
        }
        let used = RAW
            .replacen(
                "<svg",
                "<svg fill=\"var(--c0)\" xmlns:xlink=\"http://www.w3.org/1999/xlink\"",
                1,
            )
            .replace("r=\"90\" fill=\"var(--c0)\"", "r=\"90\"");
        assert!(render_to_rgba(&used, &plate(), &opts(160, 90, false)).unwrap() == wants);
        for bad in ["", "not xml", "<html/>", "<svg"] {
            assert!(render_to_rgba(bad, &plate(), &opts(16, 9, false)).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_plate_cannot_pull_in_local_files() {
        let dir = crate::fsutil::TestDir::new("href");
        let file = dir.0.join("red.png");
        image::RgbImage::from_pixel(8, 8, image::Rgb([255, 0, 0])).save(&file).unwrap();
        let raw = format!(
            r#"<svg viewBox="0 0 800 450" xmlns="http://www.w3.org/2000/svg"><image href="{}" width="800" height="450"/></svg>"#,
            file.display()
        );
        let rgba = render_to_rgba(&raw, &plate(), &opts(160, 90, false)).unwrap();
        assert!(pixel(&rgba, 160, 80, 45)[0] < 100);
    }

    #[test]
    fn refuses_sizes_that_would_exhaust_memory() {
        for (w, h) in [(0, 10), (10, 0), (100_000, 100_000), (16_000, 16_000)] {
            assert!(render_to_rgba(RAW, &plate(), &opts(w, h, false)).is_err(), "{w}x{h}");
        }
        assert!(check_size(7680, 4320).is_ok());
    }

    #[test]
    fn wraps_by_characters() {
        let (a, b) = wrap_two_lines(&"\u{e9}".repeat(38), 38);
        assert_eq!((a.chars().count(), b.as_str()), (38, ""));
        let (_, b) = wrap_two_lines(&format!("{} {}", "a".repeat(30), "\u{e9}".repeat(60)), 38);
        assert!(b.ends_with("...") && b.chars().count() == 41);
    }

    #[test]
    fn card_and_matte_follow_suite_palette() {
        let gruv = RenderOptions { theme: &ThemePreset::Gruvbox, ..opts(800, 450, true) };
        let gruv_svg = compose_svg(RAW, &plate(), &gruv).unwrap();
        assert!(gruv_svg.contains("#22201f"), "expected gruvbox panel fill");
        assert!(gruv_svg.contains("#8ab0a2"), "expected gruvbox accent");
        assert!(!gruv_svg.contains("#2e3440"), "must not fall back to nord card bg");

        let mocha = RenderOptions { theme: &ThemePreset::Catppuccin, ..opts(800, 450, true) };
        let mocha_svg = compose_svg(RAW, &plate(), &mocha).unwrap();
        assert!(mocha_svg.contains("#181825"), "expected mocha panel fill");
        assert!(mocha_svg.contains("#89dceb"), "expected mocha accent");
    }

    #[test]
    fn fast_rgb8_png_decodes_with_exact_pixels() {
        let o = opts(160, 90, false);
        let bytes = render_to_png_bytes(RAW, &plate(), &o).unwrap();
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
        let img = image::load_from_memory(&bytes).unwrap();
        assert_eq!(img.color(), image::ColorType::Rgb8);
        assert_eq!((img.width(), img.height()), (160, 90));
        let rgb = img.to_rgb8();
        let rgba = render_to_rgba(RAW, &plate(), &o).unwrap();
        let (px, _) = rgba.as_chunks::<4>();
        for (got, want) in rgb.as_raw().as_chunks::<3>().0.iter().zip(px.iter()) {
            assert_eq!(got, &[want[0], want[1], want[2]]);
        }
    }

    #[test]
    fn single_pass_compose_matches_multipass_substitution() {
        fn ref_subst(raw: &str, p: &Plate, o: &RenderOptions<'_>) -> String {
            let bg = o.theme.bg_hex(&p.bg_hex);
            let mut s = raw.replace("var(--bg)", &bg);
            for col in &p.colors {
                let graded = grade_hex(&col.hex, o.theme, o.embrace);
                s = s.replace(&format!("var(--{})", col.slot), &graded);
            }
            for extra in 0..crate::trace::MAX_K {
                s = s.replace(&format!("var(--c{extra})"), &bg);
            }
            s
        }

        let mut p = plate();
        p.colors.push(PlateColor { slot: "c0".into(), hex: "#112233".into() });
        p.colors.push(PlateColor { slot: "bg".into(), hex: "#445566".into() });
        let tricky = r#"<svg viewBox="0 0 800 450" fill="var(--c0)" stroke="var(--bg)" xmlns="http://www.w3.org/2000/svg"><rect width="800" height="450" fill="var(--bg)"/><circle cx="10" cy="10" r="5" fill="var(--c0)" stroke="var(--c15)"/><path d="M0 0" data-x="var(--c00) var(--unknown) var(--foo var(--c0)) var(--bg"/></svg>"#;
        let o = opts(800, 450, false);
        let got = compose_svg(tricky, &p, &o).unwrap();
        let ref_svg = ref_subst(tricky, &p, &o);
        let expected = compose_svg(&ref_svg, &p, &o).unwrap();
        assert_eq!(got, expected);

        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plates");
        let alm = crate::almanac::Almanac::load(&dir).unwrap();
        for sp in alm.plates.iter().take(3) {
            let raw = alm.read_svg(&sp.id).unwrap();
            let got = compose_svg(&raw, sp, &o).unwrap();
            let expected = compose_svg(&ref_subst(&raw, sp, &o), sp, &o).unwrap();
            assert_eq!(got, expected, "parity mismatch for {}", sp.id);
        }
    }

    #[test]
    fn font_cache_hits_and_invalidates_on_dir_mtime_or_missing_file() {
        let dir = crate::fsutil::TestDir::new("font-cache");
        let font_dir = dir.0.join("fonts");
        std::fs::create_dir_all(&font_dir).unwrap();
        let cache_path = dir.0.join("fonts.json");

        let mut sys = usvg::fontdb::Database::new();
        sys.load_system_fonts();
        let (sans, serif, mono) = choose_generic_families(&mut sys);
        let real_paths =
            collect_family_paths(&sys, sans.as_deref(), serif.as_deref(), mono.as_deref());
        let Some(sample_font) = real_paths.first() else {
            return;
        };
        let copied = font_dir.join(sample_font.file_name().unwrap());
        std::fs::copy(sample_font, &copied).unwrap();

        let (db1, hit1) =
            load_fontdb_with_cache(&cache_path, std::slice::from_ref(&font_dir), |db| {
                db.load_fonts_dir(&font_dir);
            });
        assert!(!hit1);
        assert!(!db1.is_empty());
        assert!(cache_path.is_file());

        // Same directory mtime: served from cache without calling scan_system.
        let mut scanned = false;
        let (db2, hit2) =
            load_fontdb_with_cache(&cache_path, std::slice::from_ref(&font_dir), |_| {
                scanned = true;
            });
        assert!(hit2);
        assert!(!scanned);
        assert_eq!(db2.faces().count(), db1.faces().count());

        // Bumping the font directory mtime invalidates the cache.
        let next_mtime = std::fs::metadata(&font_dir).unwrap().modified().unwrap()
            + std::time::Duration::from_secs(2);
        std::fs::File::open(&font_dir).unwrap().set_modified(next_mtime).unwrap();
        let mut rescanned = false;
        let (_db3, hit3) =
            load_fontdb_with_cache(&cache_path, std::slice::from_ref(&font_dir), |db| {
                rescanned = true;
                db.load_fonts_dir(&font_dir);
            });
        assert!(!hit3);
        assert!(rescanned);

        // Removing a cached font file falls back cleanly even if cache JSON claims it existed.
        let mut cache: FontCache =
            serde_json::from_slice(&std::fs::read(&cache_path).unwrap()).unwrap();
        assert_eq!(cache.version, FONT_CACHE_VERSION);
        let old_dirs = cache.dirs.clone();
        cache.paths.push(dir.0.join("deleted.ttf"));
        cache.dirs = old_dirs;
        std::fs::write(&cache_path, serde_json::to_vec(&cache).unwrap()).unwrap();
        let mut fallback = false;
        let (_db4, hit4) =
            load_fontdb_with_cache(&cache_path, std::slice::from_ref(&font_dir), |db| {
                fallback = true;
                db.load_fonts_dir(&font_dir);
            });
        assert!(!hit4);
        assert!(fallback);

        // Older cache versions miss and rebuild cleanly.
        let mut stale: FontCache =
            serde_json::from_slice(&std::fs::read(&cache_path).unwrap()).unwrap();
        stale.version = 1;
        std::fs::write(&cache_path, serde_json::to_vec(&stale).unwrap()).unwrap();
        let mut upgraded = false;
        let (_db5, hit5) =
            load_fontdb_with_cache(&cache_path, std::slice::from_ref(&font_dir), |db| {
                upgraded = true;
                db.load_fonts_dir(&font_dir);
            });
        assert!(!hit5);
        assert!(upgraded);
    }
}
