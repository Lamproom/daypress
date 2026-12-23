//! Pure-Rust SVG composition (OKLCH theme grading, optional matte grain/vignette,
//! left-side Species Info Card) and `resvg` rasterization to PNG or RGBA pixels.

use anyhow::{Context, Result, anyhow, bail};
use resvg::{tiny_skia, usvg};
use std::path::Path;
use std::sync::{Arc, OnceLock};

use crate::almanac::Plate;
use crate::config::Config;
use crate::fsutil::write_atomic;
use crate::oklch::{ThemePreset, grade_hex, parse_hex};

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

/// Point the CSS generic families at fonts this system has, so text never
/// renders blank for want of one particular family.
fn choose_generic_families(db: &mut usvg::fontdb::Database) {
    let have = |name: &str| {
        db.faces().any(|f| f.families.iter().any(|(n, _)| n.eq_ignore_ascii_case(name)))
    };
    let any = |mono: bool| {
        db.faces()
            .filter(|f| !mono || f.monospaced)
            .find_map(|f| f.families.first().map(|(n, _)| n.clone()))
    };
    let pick = |names: &[&str]| names.iter().find(|n| have(n)).map(|n| n.to_string());
    let sans = pick(&SANS).or_else(|| any(false));
    let serif = pick(&SERIF).or_else(|| sans.clone());
    let mono = pick(&MONO).or_else(|| any(true)).or_else(|| sans.clone());
    if let Some(f) = sans {
        db.set_sans_serif_family(f);
    }
    if let Some(f) = serif {
        db.set_serif_family(f);
    }
    if let Some(f) = mono {
        db.set_monospace_family(f);
    }
}

fn shared_fontdb() -> Arc<usvg::fontdb::Database> {
    static FONT_DB: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    FONT_DB
        .get_or_init(|| {
            let mut db = usvg::fontdb::Database::new();
            db.load_system_fonts();
            choose_generic_families(&mut db);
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
struct Art {
    min_x: f64,
    min_y: f64,
    w: f64,
    h: f64,
    /// Namespaces and presentation attributes the root carried.
    attrs: String,
    inner: String,
}

fn parse_length(raw: &str) -> Option<f64> {
    raw.trim().trim_end_matches("px").parse().ok().filter(|n: &f64| n.is_finite() && *n > 0.0)
}

fn parse_art(svg: &str) -> Result<Art> {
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
            attrs.push_str(&format!(" xmlns:{name}=\"{}\"", xml_escape(ns.uri())));
        }
    }
    let placing = ["viewBox", "width", "height", "x", "y", "preserveAspectRatio", "version"];
    for a in root.attributes() {
        if a.namespace().is_none() && !placing.contains(&a.name()) {
            attrs.push_str(&format!(" {}=\"{}\"", a.name(), xml_escape(a.value())));
        }
    }
    let inner = match (root.first_child(), root.last_child()) {
        (Some(a), Some(b)) => svg[a.range().start..b.range().end].to_string(),
        _ => String::new(),
    };
    Ok(Art { min_x, min_y, w, h, attrs, inner })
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
    let bg_hex = opts.theme.bg_hex(&plate.bg_hex);
    let mut graded_svg = raw_plate_svg.replace("var(--bg)", &bg_hex);
    for col in &plate.colors {
        let graded = grade_hex(&col.hex, opts.theme, opts.embrace);
        graded_svg = graded_svg.replace(&format!("var(--{})", col.slot), &graded);
    }
    for extra in 0..crate::trace::MAX_K {
        graded_svg = graded_svg.replace(&format!("var(--c{extra})"), &bg_hex);
    }

    let art = parse_art(&graded_svg)?;
    let canvas = Canvas::for_output(opts.width, opts.height);
    let (cw, ch) = (canvas.w, canvas.h);
    let is_light = opts.theme.is_light();
    let suite_pal = bar_anchor::palette::ThemeId::parse(&opts.theme.name())
        .map(bar_anchor::palette::Palette::for_theme);

    let matte_layer = if opts.show_matte {
        let (border_col, tick_col) = match &suite_pal {
            Some(p) => (bar_anchor::palette::hex(p.border), bar_anchor::palette::hex(p.accent)),
            None if is_light => ("#c4a381".to_string(), "#c95d3e".to_string()),
            None => ("#4c566a".to_string(), "#88c0d0".to_string()),
        };
        format!(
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
        )
    } else {
        String::new()
    };

    let card_layer = if opts.show_card {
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
        format!(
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
        )
    } else {
        String::new()
    };

    let Art { min_x, min_y, w: vb_w, h: vb_h, attrs, inner } = art;
    let fit = canvas.fit;
    Ok(format!(
        r#"<svg width="{w}" height="{h}" viewBox="0 0 {cw} {ch}" xmlns="http://www.w3.org/2000/svg">
  <rect width="{cw}" height="{ch}" fill="{bg_hex}"/>
  <svg x="0" y="0" width="{cw}" height="{ch}" viewBox="{min_x} {min_y} {vb_w} {vb_h}" preserveAspectRatio="{fit}">
<g{attrs}>
{inner}
</g>
  </svg>
{matte_layer}{card_layer}</svg>
"#,
        w = opts.width,
        h = opts.height,
    ))
}

/// Rasterize a composed SVG to an opaque `width x height` pixmap over `bg_hex`.
fn rasterize_svg(
    svg_str: &str,
    bg_hex: &str,
    width: u32,
    height: u32,
) -> Result<tiny_skia::Pixmap> {
    check_size(width, height)?;
    let mut opt = usvg::Options { fontdb: shared_fontdb(), ..usvg::Options::default() };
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
    rasterize_svg(&svg, &opts.theme.bg_hex(&plate.bg_hex), opts.width, opts.height)
        .with_context(|| format!("rendering plate `{}`", plate.id))
}

pub fn render_to_png_bytes(
    raw_plate_svg: &str,
    plate: &Plate,
    opts: &RenderOptions<'_>,
) -> Result<Vec<u8>> {
    render_pixmap(raw_plate_svg, plate, opts)?.encode_png().context("encoding PNG")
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
}
