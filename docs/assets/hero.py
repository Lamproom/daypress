#!/usr/bin/env python3
"""Writes docs/assets/hero.svg: the README's animated hero.

A 19 second loop on the suite's desk, the same Tuesday afternoon every
Lamproom hero shows (Tue Nov 10, 14:32), under the real waybar. A click on
the leaf opens the Daypress drawer on Today, which previews the day's pick;
Calendar opens on November, showing November's dated plates;
a click on Dec shows the dated December almanac with Dec 1's plate, and
Apply Today puts it on the desk: the wallpaper fades from the desk's own
gradient to the yew, as awww fades it. Back on Today, Paper regrades the
plate in OKLCH to Warm Paper, and Pin holds it, so the leaf reads "pin" in
amber. The drawer closes and the camera rises to the plate's Species Info
Card on the desk.

The bar, the drawer's look and the desk come from dot-files' herokit
(docs/bar/herokit, beside this checkout; DOT_FILES=<dir> points elsewhere):
the bar is drawn from the real waybar config, the drawer's sizes and colors
from bar-anchor's look.css and palette.rs and from this repo's
crates/daypress-board/src/style.css. The drawer below is built widget for
widget the way crates/daypress-board/src/drawer.rs builds it, and every
plate (the drawer's previews and the wallpaper) is composed the way
daypress-core's render.rs composes it, from the plates in plates/, so the
hero and the app change together. dot-files' desktop tour runs the part
above the panel mark to show this drawer in its own hero.

Daypress makes the wallpaper, so this is the one hero whose wallpaper
changes: it starts as the canonical desk's gradient and fades to the plate
Apply Today renders.

Pure CSS animation inside the SVG, so GitHub plays it in an <img>. With
reduced motion it is a still of the open drawer on Today with the plate on
the desk.

    python3 docs/assets/hero.py
"""

import datetime
import math
import os
import re
import sys
import tomllib
from pathlib import Path

sys.dont_write_bytecode = True  # leave no __pycache__ in dot-files
if "herokit" not in sys.modules:  # dot-files' build.py has it loaded already
    sys.path[:0] = [p for p in [os.environ.get("HEROKIT") or os.path.expanduser("~/Sites/herokit"), os.path.join(os.environ.get("DOT_FILES", os.path.expanduser("~/Sites/dot-files")), "docs/bar")] if os.path.isdir(p)]
import herokit as kit  # noqa: E402
from herokit import ui  # noqa: E402
from svgkit import Font, esc, subset_font  # noqa: E402

APP = Path(__file__).resolve().parents[2]
PLATES = APP / "plates"

# ---------------------------------------------------------------- the plates
# daypress-core's render.rs and oklch.rs: a plate's traced fills are CSS
# slots (--bg, --c0..), graded per theme in OKLCH, over the theme's ground,
# with the matte and the Species Info Card on top.

ALMANAC = {p["id"]: p for p in tomllib.loads((PLATES / "almanac.toml").read_text(encoding="utf-8"))["plate"]}
ORDER = list(ALMANAC)  # the catalog's order
BY_SLOT = {p["day_slot"]: p for p in ALMANAC.values() if p.get("day_slot")}
MAX_K = 16  # trace.rs

THEME_BGS = {"nord": "#1d222b", "nord0": "#2e3440", "gruvbox": "#282828", "catppuccin": "#1e1e2e",
             "warm-paper": "#f4ede1"}
PAPER_GROUND_L = 0.72  # oklch.rs: a ground lighter than this is a paper


def _lin(c):
    return c / 12.92 if c <= 0.04045 else ((c + 0.055) / 1.055) ** 2.4


def _gam(c):
    c = max(0.0, min(1.0, c))
    return 12.92 * c if c <= 0.0031308 else 1.055 * c ** (1 / 2.4) - 0.055


def oklab(hex_str):
    s = hex_str.lstrip("#")
    r, g, b = (_lin(int(s[i:i + 2], 16) / 255) for i in (0, 2, 4))
    lc = math.cbrt(0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b)
    mc = math.cbrt(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b)
    sc = math.cbrt(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b)
    return (0.2104542553 * lc + 0.7936177850 * mc - 0.0040720468 * sc,
            1.9779984951 * lc - 2.4285922050 * mc + 0.4505937099 * sc,
            0.0259040371 * lc + 0.7827717662 * mc - 0.8086757660 * sc)


def oklab_hex(lab):
    cl, a, b = lab
    lc = (cl + 0.3963377774 * a + 0.2158037573 * b) ** 3
    mc = (cl - 0.1055613458 * a - 0.0638541728 * b) ** 3
    sc = (cl - 0.0894841775 * a - 1.2914855480 * b) ** 3
    rgb = (4.0767416621 * lc - 3.3077115913 * mc + 0.2309699292 * sc,
           -1.2684380046 * lc + 2.6097574011 * mc - 0.3413193965 * sc,
           -0.0041960863 * lc - 0.7034186147 * mc + 1.7076147010 * sc)
    return "#" + "".join(f"{max(0, min(255, round(_gam(c) * 255))):02x}" for c in rgb)


def grade(raw, theme, embrace=0.90):
    """oklch.rs grade_hex."""
    t = max(0.0, min(1.0, embrace))
    if theme == "raw":
        return raw
    cl, a, b = oklab(raw)
    c, h = math.hypot(a, b), math.atan2(b, a)
    bg_l = oklab(THEME_BGS.get(theme, "#1d222b"))[0]
    if bg_l > PAPER_GROUND_L:
        ws = oklab("#3b3028")
        c2 = 0.115 * math.tanh(c / 0.16) if c > 0.001 else c
        a2, b2 = c2 * math.cos(h), c2 * math.sin(h)
        w = max(0.0, min(1.0, (0.52 - cl) / 0.40)) * 0.20
        l3 = cl + w * (ws[0] - cl)
        if l3 > 0.91 and c2 < 0.03:
            l3 = 0.89
        return oklab_hex((l3, a2 + w * (ws[1] - a2), b2 + w * (ws[2] - b2)))
    st = oklab({"gruvbox": "#3c3836", "catppuccin": "#313244"}.get(theme, "#2e3440"))
    snow_l = oklab("#d8dee9")[0]
    floor_l = bg_l + 0.08
    c2 = c + t * (0.088 * math.tanh(c / 0.145) - c)
    a2, b2 = c2 * math.cos(h), c2 * math.sin(h)
    sw = max(0.0, min(1.0, (0.68 - cl) / 0.45)) * 0.32 * t
    l3 = cl + sw * (st[0] - cl)
    a3, b3 = a2 + sw * (st[1] - a2), b2 + sw * (st[2] - b2)
    if l3 < 0.55:
        u = max(0.0, min(1.0, (l3 - 0.15) / 0.40))
        l3 = floor_l + u * (0.55 - floor_l)
    if l3 > snow_l and c2 < 0.03:
        l3 += t * (snow_l - l3)
    return oklab_hex((l3, a3, b3))


def _art(pid):
    """A plate's drawing as one <g>, its fills left as the CSS slots it
    names, so each use of it grades it with custom properties."""
    raw = (PLATES / f"{pid}.svg").read_text(encoding="utf-8")
    vb = [float(v) for v in re.search(r'viewBox="([^"]+)"', raw).group(1).replace(",", " ").split()]
    inner = raw[raw.find(">", raw.find("<svg")) + 1: raw.rfind("</svg>")]
    inner = re.sub(r"<style>.*?</style>", "", inner, flags=re.S)

    def tag(m):
        attrs = m.group(2)
        style = [f"{p}:var(--{v})" for p, v in re.findall(r'\b(fill|stroke)="var\(--(\w+)\)"', attrs)]
        attrs = re.sub(r'\s*\b(fill|stroke)="var\(--\w+\)"', "", attrs)
        return f"<{m.group(1)}{attrs}" + (f' style="{";".join(style)}"' if style else "") + m.group(3)

    inner = re.sub(r"<(\w+)([^>]*?)(/?>)", tag, inner)
    inner = re.sub(r"\.000000\b", "", inner)
    inner = re.sub(r"\s+", " ", inner).replace("> <", "><").strip()
    return vb, f'<g id="dp-{pid}">{inner}</g>'


ARTS = {}


def art(pid):
    if pid not in ARTS:
        ARTS[pid] = _art(pid)
    return ARTS[pid]


def slots(pid, theme):
    """The custom properties that grade a plate for a theme."""
    p = ALMANAC[pid]
    bg = THEME_BGS.get(theme, p["bg_hex"])
    v = {f"c{k}": bg for k in range(MAX_K)}
    v.update({c["slot"]: grade(c["hex"], theme) for c in p["colors"]})
    v["bg"] = bg
    return ";".join(f"--{k}:{c}" for k, c in v.items())


# The card's faces: render.rs asks for "Liberation Serif" and "Liberation
# Sans" (embedded here) and PragmataPro, which can't be embedded, so its
# monospace lines take the kit's JetBrains Mono, as the bar does.
FONTS = {
    "dpserif": Font(Path("/usr/share/fonts/liberation/LiberationSerif-BoldItalic.ttf")),
    "dpsans": Font(Path("/usr/share/fonts/liberation/LiberationSans-Regular.ttf")),
    "dpsansb": Font(Path("/usr/share/fonts/liberation/LiberationSans-Bold.ttf")),
    # The drawer's `.species-latin` is `font-family: serif` in bold italic:
    # fontconfig gives Noto Serif.
    "dpnoto": Font(Path("/usr/share/fonts/noto/NotoSerif-BoldItalic.ttf")),
}
USED = {k: set() for k in FONTS}


def ftext(x, y, s, fam, size, fill, extra=""):
    USED[fam].update(s)
    return f'<text x="{x:g}" y="{y:g}" font-family="{fam}" font-size="{size:g}" fill="{fill}"{extra}>{esc(s)}</text>'


def font_faces(used=None) -> str:
    used = used or USED
    return "".join(f'@font-face {{ font-family: "{fam}"; src: url(data:font/woff;base64,'
                   f'{subset_font(FONTS[fam], chars | {" "})}) format("woff"); }}'
                   for fam, chars in used.items() if chars)


def _wrap2(text, n):
    """render.rs wrap_two_lines."""
    words = text.split()
    line1, split = "", len(words)
    for i, w in enumerate(words):
        nxt = len(w) if not line1 else len(line1) + 1 + len(w)
        if nxt > n and line1:
            split = i
            break
        line1 = f"{line1} {w}" if line1 else w
    line2 = " ".join(words[split:])
    if len(line2) > n + 4:
        line2 = line2[:n] + "..."
    return line1, line2


def plate(pid, theme, x, y, w, h, card=True, label=None, matte=True):
    """render.rs compose_svg at (x, y, w, h): the plate on its ground, the
    matte, and the Species Info Card."""
    p = ALMANAC[pid]
    vb, _ = art(pid)
    aspect = w / max(h, 1)
    if aspect > 1.9:
        cw, ch, fit = 562.0 * aspect, 562.0, "xMaxYMid meet"
    elif aspect < 1.2:
        cw, ch, fit = 1000.0, 1000.0 / aspect, "xMidYMid meet"
    elif aspect >= 1000.0 / 562.0:
        cw, ch, fit = 562.0 * aspect, 562.0, "xMaxYMid slice"
    else:
        cw, ch, fit = 1000.0, 1000.0 / aspect, "xMaxYMid slice"
    bg = THEME_BGS.get(theme, p["bg_hex"])
    light = theme == "warm-paper"
    o = [f'<svg x="{x:.2f}" y="{y:.2f}" width="{w:.2f}" height="{h:.2f}" viewBox="0 0 {cw:g} {ch:g}" '
         f'preserveAspectRatio="none" overflow="hidden">',
         f'<rect width="{cw:g}" height="{ch:g}" fill="{bg}"/>',
         f'<svg width="{cw:g}" height="{ch:g}" viewBox="{" ".join(f"{v:g}" for v in vb)}" preserveAspectRatio="{fit}">'
         f'<use href="#dp-{pid}" style="{slots(pid, theme)}"/></svg>']
    if matte:
        border, tick = ("#c4a381", "#c95d3e") if light else ("#4c566a", "#88c0d0")
        r, r2, b, b2 = cw - 14, cw - 34, ch - 14, ch - 34
        o.append(f'<rect width="{cw:g}" height="{ch:g}" fill="url(#dpVignette)"/>'
                 f'<rect x="14" y="14" width="{cw - 28:g}" height="{ch - 28:g}" rx="4" fill="none" stroke="{border}" '
                 f'stroke-opacity="0.45" stroke-width="1"/>'
                 f'<path d="M14 34 L14 14 L34 14 M{r2:g} 14 L{r:g} 14 L{r:g} 34 M14 {b2:g} L14 {b:g} L34 {b:g} '
                 f'M{r2:g} {b:g} L{r:g} {b:g} L{r:g} {b2:g}" fill="none" stroke="{tick}" stroke-opacity="0.55" '
                 f'stroke-width="1.3"/>')
    if card:
        cbg, cst, kick, title, sub, lbl, note, body, foot = (
            ("#f4ede1", "#c4a381", "#c95d3e", "#2e241f", "#7d5a44", "#7d5a44", "#c95d3e", "#2e241f", "#7d5a44")
            if light else
            ("#2e3440", "#4c566a", "#88c0d0", "#eceff4", "#a3be8c", "#88c0d0", "#ebcb8b", "#d8dee9", "#81a1c1"))
        id1, id2 = _wrap2(p["id_key"], 38)
        n1, n2 = _wrap2(p["note"], 42)
        # resvg collapses the double spaces render.rs writes here.
        foot_s = f'cat: {p["category"]} | theme: {theme} | no. {p["number"]:03d}'
        o.append(
            f'<rect x="28" y="48" width="328" height="252" rx="8" fill="{cbg}" fill-opacity="0.90" stroke="{cst}" '
            f'stroke-width="1.2"/>'
            + ui.svg_text(44, 72, label or "DAILY BOTANICAL", 10.5, kit.Color.parse_hex(kick), True, 1.1)
            + ftext(44, 101, p["latin"], "dpserif", 23, title)
            + ftext(44, 122, f'{p["common"]} - {p["family"]}', "dpsansb", 11.5, sub)
            + f'<line x1="44" y1="135" x2="340" y2="135" stroke="{cst}" stroke-width="1"/>'
            + ftext(44, 156, "ID:", "dpsansb", 11, lbl)
            + ftext(68, 156, id1, "dpsans", 11, body) + ftext(68, 172, id2, "dpsans", 11, body)
            + ftext(44, 198, "Field note:", "dpsansb", 11, note)
            + ftext(44, 216, n1, "dpsans", 11, body) + ftext(44, 232, n2, "dpsans", 11, body)
            + f'<line x1="44" y1="252" x2="340" y2="252" stroke="{cst}" stroke-opacity="0.55" stroke-width="1"/>'
            + ui.svg_text(44, 274, foot_s, 10, kit.Color.parse_hex(foot)))
    o.append("</svg>")
    return "".join(o)


VIGNETTE = ('<radialGradient id="dpVignette" cx="68%" cy="48%" r="76%">'
            '<stop offset="0%" stop-color="#ffffff" stop-opacity="0.035"/>'
            '<stop offset="55%" stop-color="#000000" stop-opacity="0"/>'
            '<stop offset="100%" stop-color="#000000" stop-opacity="0.22"/></radialGradient>')


def plate_defs(pids, icons="") -> str:
    return "<defs>" + VIGNETTE + icons + "".join(art(pid)[1] for pid in sorted(pids)) + "</defs>"


# ---------------------------------------------------------------- the drawer
# crates/daypress-board/src/drawer.rs, widget for widget. The look is
# bar-anchor's with Daypress's own stylesheet on top, as the drawer loads it.

LOOK = kit.Look(app_css=APP / "crates/daypress-board/src/style.css")
DRAWER_W = 404  # the config's bar.drawer_width, at least 404
MAX_H = 0.80 * 1080  # DRAWER_MAX_HEIGHT of the desk
LEAF = "\U000f032a"  # daypress-core lamp.rs
YEAR = 2026
TODAY = (11, 10)  # the canonical desk's Tue Nov 10
TABS = ["Today", "Calendar", "Catalog"]
HINTS = [("1-3", "tabs"), ("n", "next"), ("p", "pin"), ("f", "flag"), ("c", "card"), ("Esc", "close")]
THEMES = [("nord", "Nord"), ("nord0", "Nord 0"), ("gruvbox", "Gruvbox"), ("catppuccin", "Mocha"),
          ("warm-paper", "Paper"), ("raw", "Raw")]
CATS = ["conifer", "fern", "fungi", "cactus", "berry", "leaf"]  # Category::ALL
CAT_LABEL = {"conifer": "Conifer", "fern": "Fern", "fungi": "Fungi", "cactus": "Cactus", "berry": "Berry",
             "leaf": "Bloom/Leaf"}
# almanac.rs MONTH_THEMES: short, name, focus, categories.
MONTHS = [
    ("Jan", "January", "Frost, Bark & Lichens", ["conifer", "fungi", "fern"]),
    ("Feb", "February", "Snowdrops & Roots", ["leaf", "fern", "fungi"]),
    ("Mar", "March", "Fern Unfurling", ["fern", "leaf", "berry"]),
    ("Apr", "April", "Spring Ephemerals", ["leaf", "fern", "conifer"]),
    ("May", "May", "Pollinator Blooms", ["leaf", "berry", "fern"]),
    ("Jun", "June", "Meadow Wildflowers", ["leaf", "cactus", "fern"]),
    ("Jul", "July", "Desert & Cacti", ["cactus", "leaf", "fern"]),
    ("Aug", "August", "Prairie & Thistles", ["leaf", "cactus", "berry"]),
    ("Sep", "September", "Seed Pods & Grain", ["berry", "leaf", "fungi"]),
    ("Oct", "October", "Fungi & Canopy", ["fungi", "leaf", "fern"]),
    ("Nov", "November", "Late Ginkgo & Moss", ["leaf", "fungi", "fern"]),
    ("Dec", "December", "Evergreens & Solstice", ["conifer", "fern", "fungi", "berry"]),
]
PANEL_PATH = ("window.drawer.daypress", "box.panel")

# icons.rs, in its 16 px square: (fill paths, stroke paths) per category,
# each as (d, alpha, line width).
ICONS = {
    "conifer": [("f", "M8 1.5L11.6 6.2H9.6L13.2 11.4H2.8L6.4 6.2H4.4Z", 1, 0), ("f", "M7.1 11.3h1.8v3.3h-1.8z", 1, 0)],
    "fern": [("s", "M4.2 14.2C4.6 9.2 7.6 4.4 12.2 2", 1, 1.3)] + [
        ("s", f"M{px} {py}L{px + a} {py + b}M{px} {py}L{px + c} {py + d}", 1, 1.3)
        for px, py, a, b, c, d in [(5.0, 11.6, -2.5, -1.0, 2.8, -0.4), (6.0, 9.0, -2.8, -1.2, 3.0, -0.5),
                                   (7.4, 6.5, -2.6, -1.2, 2.8, -0.5), (9.2, 4.3, -2.0, -1.0, 2.1, -0.4)]],
    "fungi": [("f", "M2.2 8.2C2.2 3.2 13.8 3.2 13.8 8.2Z", 1, 0),
              ("f", "M6.6 8.4L9.4 8.4L9.8 14.3C8 14.8 8 14.8 6.2 14.3Z", 0.85, 0)],
    "cactus": [("s", "M8 14.2L8 2.6", 1, 2.2), ("s", "M8 9.5L4.2 9.5L4.2 5.4M8 7.2L11.8 7.2L11.8 3.9", 1, 1.7)],
    "berry": [("s", "M3 13C6 10.5 9.5 6.5 12.8 2.8", 1, 1.3), ("f", "M6 10.3C4 7.5 5.8 4.8 8.6 6.8Z", 0.72, 0)] + [
        ("f", f"M{bx - r} {by}a{r} {r} 0 1 0 {2 * r} 0a{r} {r} 0 1 0 {-2 * r} 0Z", 1, 0)
        for bx, by, r in [(11.8, 5.0, 1.7), (9.6, 9.8, 1.75), (6.5, 12.8, 1.5)]],
    "leaf": [("f", "M3.4 12.6C2.8 6.4 7.4 2.4 13.4 2.4C13.4 8.6 9.4 13 3.4 12.6Z", 1, 0),
             ("s", "M2 14L4.5 11.5", 1, 1.4)],
}


class Icon(ui.Widget):
    """icons.rs category_icon: a `size` px drawing area in its category's
    color (`.cat-fern`)."""
    node = "drawingarea"

    def __init__(self, cat, size=13, **kw):
        super().__init__([f"cat-{cat}"], size=(size, size), **kw)
        self.cat, self.px = cat, size

    def draw_content(self, ctx, path, x, y, w, h):
        c = ctx.look.style(*path).color.hex
        side = min(w, h)
        ctx.out.append(f'<use href="#dpi-{self.cat}" x="{x + (w - side) / 2:.2f}" y="{y + (h - side) / 2:.2f}" '
                       f'width="{side:g}" height="{side:g}" color="{c}"/>')


def icon_defs() -> str:
    """Each category's icon once, in currentColor, for the Icons to use."""
    out = []
    for cat, parts in ICONS.items():
        body = []
        for kind, d, a, lw in parts:
            op = f' opacity="{a:g}"' if a < 1 else ""
            body.append(f'<path d="{d}" fill="currentColor"{op}/>' if kind == "f" else
                        f'<path d="{d}" fill="none" stroke="currentColor" stroke-width="{lw:g}"{op}/>')
        out.append(f'<symbol id="dpi-{cat}" viewBox="0 0 16 16" overflow="visible" stroke-linecap="round" '
                   f'stroke-linejoin="round">{"".join(body)}</symbol>')
    return "".join(out)


class Dot(ui.Widget):
    """icons.rs category_dot: a 7 px dot in its category's color."""
    node = "drawingarea"

    def __init__(self, cat, **kw):
        super().__init__([f"cat-{cat}"], size=(7, 7), halign="center", **kw)

    def draw_content(self, ctx, path, x, y, w, h):
        c = ctx.look.style(*path).color.hex
        ctx.out.append(f'<circle cx="{x + w / 2:.2f}" cy="{y + h / 2:.2f}" r="{min(w, h) / 2:g}" fill="{c}"/>')


class Picture(ui.Widget):
    """A plate's preview: drawer.rs renders the plate to a texture
    (`tex_w` px wide, 16:9) and shows it in a GtkPicture that keeps its
    aspect; here the same composition is drawn in vectors."""
    node = "picture"

    def __init__(self, pid, theme, tex_w, card=False, label=None, in_grid=False, **kw):
        super().__init__(**kw)
        self.pid, self.theme, self.card, self.label, self.in_grid = pid, theme, card, label, in_grid
        self.tex = (tex_w, round(tex_w * 9 / 16))

    def content_nat(self, ctx, path):
        return self.tex[0]

    def content_min(self, ctx, path):
        return 0.0

    def content_h(self, ctx, path, w):
        # GtkPicture's height for a width, keeping the texture's aspect. In
        # a GtkGrid it is measured at its minimum (its size request): the
        # catalog's 156 px wide previews stand 88 px tall in wider cards.
        if self.in_grid:
            w = self.size[0]
        return math.ceil(w * self.tex[1] / self.tex[0] - 1e-6)

    def draw_content(self, ctx, path, x, y, w, h):
        if y > getattr(ctx, "clip_bottom", math.inf):
            return  # scrolled out of sight
        # ContentFit::Contain, centered.
        k = min(w / self.tex[0], h / self.tex[1])
        pw, ph = self.tex[0] * k, self.tex[1] * k
        ctx.out.append(plate(self.pid, self.theme, x + (w - pw) / 2, y + (h - ph) / 2, pw, ph, self.card, self.label))
        DRAWN_PLATES.add(self.pid)


class Serif(ui.Label):
    """`.species-latin`: a label in the serif face (Noto Serif Bold Italic
    here, as fontconfig gives it), ellipsized."""

    FAM = "dpnoto"

    def _w(self, s, size):
        return FONTS[self.FAM].width(s, size)

    def content_nat(self, ctx, path):
        return self._w(self.text, self._font(ctx, path)[0])

    def content_min(self, ctx, path):
        return self._w(ui.ELLIPSIS, self._font(ctx, path)[0])

    def content_h(self, ctx, path, w):
        f = FONTS[self.FAM]
        return math.ceil(self._font(ctx, path)[0] * (f.ascent + f.descent))

    def draw_content(self, ctx, path, x, y, w, h):
        st = ctx.look.style(*path)
        size, f = st.font_size, FONTS[self.FAM]
        s = self.text
        while s and self._w(s, size) > w + 0.01:
            s = s[:-2] + ui.ELLIPSIS if len(s) > 1 else ""
        lh = size * (f.ascent + f.descent)
        base = y + (h - math.ceil(lh)) / 2 + f.ascent * size
        ctx.out.append(ftext(round(x, 1), round(base, 1), s, self.FAM, size, st.color.hex))


class Ring(ui.Button):
    """A `.tile.selected` button: look.css rings it with `box-shadow: 0 0 0
    1px @ba_accent` outside its border, which herokit's widgets don't draw."""

    def draw(self, ctx, path, x, y, w, h):
        st = self.style(ctx, path)
        for dx, dy, blur, spread, c in st.shadows:
            if not blur and spread and not dx and not dy:
                rx = min(st.radius, h / 2) + spread / 2
                ctx.out.append(f'<rect x="{x - spread / 2:.1f}" y="{y - spread / 2:.1f}" width="{w + spread:.1f}" '
                               f'height="{h + spread:.1f}" rx="{rx:g}" fill="none" {c.paint("stroke")} '
                               f'stroke-width="{spread:g}"/>')
        super().draw(ctx, path, x, y, w, h)


def button(child, cls=(), **kw):
    cls = cls.split() if isinstance(cls, str) else list(cls)
    return (Ring if "selected" in cls else kit.Button)(child, cls, **kw)


class Scroll(ui.Widget):
    """The drawer's GtkScrolledWindow: its content, cut at `max_h` (the
    panel may be at most 80% of the screen tall)."""
    node = "scrolledwindow"

    def __init__(self, child, **kw):
        super().__init__(**kw)
        self.child, self.max_h = child, math.inf

    def content_nat(self, ctx, path):
        return self.child.nat_w(ctx, path)

    def content_min(self, ctx, path):
        return 0.0

    def content_h(self, ctx, path, w):
        return min(self.child.height(ctx, path, w), self.max_h)

    def draw_content(self, ctx, path, x, y, w, h):
        full = self.child.height(ctx, path, w)
        if full <= h + 0.5:
            self.child.draw(ctx, path, x, y, w, full)
            return
        ui._ids += 1
        cid = f"dpscroll{ui._ids}"
        ctx.out.append(f'<clipPath id="{cid}"><rect x="{x:.1f}" y="{y:.1f}" width="{w:.1f}" height="{h:.1f}"/></clipPath>'
                       f'<g clip-path="url(#{cid})">')
        ctx.clip_bottom = y + h
        self.child.draw(ctx, path, x, y, w, full)
        ctx.clip_bottom = math.inf
        ctx.out.append("</g>")


def grid(cells, cols, col_spacing, row_spacing):
    """A GtkGrid with homogeneous columns, filled row by row (None leaves a
    cell empty)."""
    rows = [cells[i:i + cols] for i in range(0, len(cells), cols)]
    rows[-1] = rows[-1] + [None] * (cols - len(rows[-1]))
    return kit.VBox([kit.HBox([c if c is not None else kit.Space() for c in r], col_spacing, homogeneous=True)
                     for r in rows], row_spacing)


class Flow(ui.Box):
    """A GtkFlowBox: as many children to a line as fit (at most
    `per_line`), in aligned columns, the extra width shared out."""

    def __init__(self, children, per_line, col_spacing, row_spacing, **kw):
        kids = [kit.VBox([c], 0, node="flowboxchild") for c in children]
        super().__init__("v", kids, row_spacing, node="flowbox", **kw)
        self.kids, self.per_line, self.cs = kids, per_line, col_spacing

    def _lines(self, ctx, path, w):
        nat = [k.nat_w(ctx, path) for k in self.kids]
        for n in range(min(self.per_line, len(self.kids)), 0, -1):
            cols = [max(nat[i] for i in range(c, len(nat), n)) for c in range(n)]
            if sum(cols) + self.cs * (n - 1) <= w + 0.01 or n == 1:
                extra = (w - sum(cols) - self.cs * (n - 1)) / n
                return n, [c + extra for c in cols]

    def content_nat(self, ctx, path):
        return sum(k.nat_w(ctx, path) for k in self.kids) + self.cs * (len(self.kids) - 1)

    def content_h(self, ctx, path, w):
        n, cols = self._lines(ctx, path, w)
        hs = [max(k.height(ctx, path, cols[j]) for j, k in enumerate(self.kids[i:i + n]))
              for i in range(0, len(self.kids), n)]
        return sum(hs) + self.spacing * (len(hs) - 1)

    def draw_content(self, ctx, path, x, y, w, h):
        n, cols = self._lines(ctx, path, w)
        cy = y
        for i in range(0, len(self.kids), n):
            line = self.kids[i:i + n]
            lh = max(k.height(ctx, path, cols[j]) for j, k in enumerate(line))
            cx = x
            for j, k in enumerate(line):
                k.draw(ctx, path, cx, cy, cols[j], lh)
                cx += cols[j] + self.cs
            cy += lh + self.spacing


def label(text, cls=(), **kw):
    """bar_anchor::widgets::label."""
    return kit.Label(text, cls, **kw)


def wrapped(text, cls=()):
    return kit.Label(text, cls, wrap=True)


def ellipsized(text, cls=(), **kw):
    return kit.Label(text, cls, ellipsize=True, **kw)


class Desk:
    """What the drawer shows: the active plate, the theme, the card, the
    pin, which plate is on the desktop, and the calendar's month and day."""

    def __init__(self, plate, theme="nord", current=None, pinned=False, card=True, month=11, day=10):
        self.plate, self.theme, self.current, self.pinned = plate, theme, current, pinned
        self.card, self.month, self.day = card, month, day


def header(d: Desk):
    """Board::update_header: the leaf lamp, the plate and theme, the chip."""
    tone, chip = ("caution", "pinned") if d.pinned else ("go", "active")
    who = kit.VBox([label("DAYPRESS", "brand"),
                    ellipsized(f'{ALMANAC[d.plate]["latin"]} ({d.theme})', "sub")], 0, hexpand=True, valign="center")
    return kit.HBox([label(LEAF, ["lamp", tone], valign="center"), who,
                     label(chip, ["chip", tone], valign="center")], 10, "header")


def today(d: Desk):
    """Board::render_today."""
    p = ALMANAC[d.plate]
    frame = kit.VBox([Picture(d.plate, d.theme, 384, card=d.card, label=f'DAYPRESS - NO. {p["number"]:03d}',
                              size=(362, 204))], 0, "preview-frame")
    titles = kit.VBox([Serif(p["latin"], "species-latin", ellipsize=True),
                       ellipsized(f'{p["common"]} - {p["family"]}', "species-common")], 1, hexpand=True)
    badge = kit.HBox([Icon(p["category"]), label(CAT_LABEL[p["category"]])], 4, "badge", valign="start")
    card = kit.VBox([kit.HBox([titles, badge], 8),
                     label("IDENTIFICATION", "key-tag"), wrapped(p["id_key"], "species-meta"),
                     label("FIELD NOTE", "key-tag"), wrapped(p["note"], "species-meta")], 6, "card")
    acts = kit.HBox([
        kit.Button("Next", spot="today:next"),
        kit.Button("Unpin" if d.pinned else "Pin", ["active"] if d.pinned else [], spot="today:pin"),
        kit.Button("Card On" if d.card else "Card Off", ["active"] if d.card else [], spot="today:card"),
        kit.Button("Flag", "stop", spot="today:flag"),
    ], 6, "actions", homogeneous=True)
    themes = kit.HBox([kit.Button(name, ["pill"] + (["active"] if slug == d.theme else []), spot=f"today:theme:{slug}")
                       for slug, name in THEMES], 4, homogeneous=True)
    return [frame, card, acts, label("THEME PRESET", "section"), themes]


def calendar(d: Desk):
    """Board::render_calendar, on d.month with d.day selected."""
    months = []
    for m, (short, _, _, cats) in enumerate(MONTHS, 1):
        count = sum(m in p["months"] for p in ALMANAC.values())
        inner = kit.VBox([kit.HBox([label(short, "month-short", hexpand=True), label(str(count), "month-count")], 4),
                          kit.HBox([Icon(c) for c in cats[:4]], 3)], 4)
        months.append(button(inner, ["tile", "month-tile"] + (["selected"] if m == d.month else []),
                             spot=f"month:{short.lower()}"))
    short, name, focus, _ = MONTHS[d.month - 1]
    days = [label(h, "cal-head", xalign=0.5) for h in "SMTWTFS"]
    first = (datetime.date(YEAR, d.month, 1).weekday() + 1) % 7  # from Sunday
    ndays = (datetime.date(YEAR + d.month // 12, d.month % 12 + 1, 1) - datetime.date(YEAR, d.month, 1)).days
    days += [None] * first
    for day in range(1, ndays + 1):
        p = BY_SLOT.get(f"{d.month:02d}-{day:02d}")
        cls = ["tile", "day-tile"]
        if (d.month, day) == TODAY:
            cls.append("go")
        if day == d.day:
            cls.append("selected")
        if p is None:
            cls.append("empty-day")
        mark = Dot(p["category"]) if p else label("-", "dim")
        num = label(str(day), "day-num", xalign=0.5)
        days.append(button(kit.VBox([num, mark], 1, halign="center"), cls, spot=f"day:{day}"))
    p = BY_SLOT.get(f"{d.month:02d}-{d.day:02d}")
    if p:
        frame = kit.VBox([Picture(p["id"], d.theme, 144, size=(132, 74))], 0, "preview-frame")
        info = kit.VBox([
            label(f'{short} {d.day:02d} - Plate #{p["number"]:03d}', "key-tag"),
            ellipsized(p["latin"], "species-common"), ellipsized(p["common"], "species-meta"),
            kit.HBox([kit.Button("Apply Today", spot="calendar:apply"), kit.Button("Pin", spot="calendar:pin")],
                     6, "actions"),
        ], 3, hexpand=True)
        detail = kit.HBox([frame, info], 10, "card")
    else:
        n = sum(d.month in q["months"] for q in ALMANAC.values())
        detail = kit.HBox([wrapped(f'{short} {d.day:02d}: no fixed plate assigned yet ({n} curated '
                                   f'{"plate matches" if n == 1 else "plates match"} {name}). '
                                   "Seasonal picks rotate dynamically here.", "species-meta")], 10, "card")
    return [grid(months, 4, 6, 6), label(f"{name.upper()} {YEAR} - {focus}", "section"), grid(days, 7, 4, 4), detail]


def catalog(d: Desk):
    """Board::render_catalog, on All, page one."""
    bias = []
    for cat in CATS:
        segs = [kit.Button(f"{w}x", ["bias-seg"] + (["active"] if w == 1 else [])) for w in range(3)]
        bias.append(kit.HBox([Icon(cat), label("Leaf" if cat == "leaf" else CAT_LABEL[cat], "small", hexpand=True),
                              *segs], 4, "well bias-row"))
    filters = Flow([kit.Button(f, ["pill"] + (["active"] if f == "All" else []))
                    for f in ["All"] + [CAT_LABEL[c] for c in CATS] + ["Flagged"]], 6, 4, 4)
    shown = ORDER[:16]
    head = kit.HBox([label(f"PLATES (1-{len(shown)} OF {len(ORDER)})", "section", hexpand=True),
                     # Page one: there is nothing earlier.
                     kit.Button("\u2039", ["pill", ":disabled"]), kit.Button("\u203a", "pill")], 6)
    cards = []
    for pid in shown:
        p = ALMANAC[pid]
        meta = kit.HBox([Icon(p["category"], 12),
                         ellipsized(f'#{p["number"]:03d} {p["common"]}', "species-meta", max_chars=16, hexpand=True)], 4)
        body = kit.VBox([Picture(pid, d.theme, 160, size=(156, 88), in_grid=True),
                         ellipsized(p["latin"], "species-common", max_chars=18), meta], 4)
        cards.append(kit.Button(body, ["tile", "plate-card"] + (["go"] if pid == d.current else []),
                                spot=f"plate:{pid}"))
    return [label("REPRESENTATION BIAS", "section"), grid(bias, 2, 6, 6), filters, head, grid(cards, 2, 8, 8)]


def panel(d: Desk, tab: str) -> kit.Drawn:
    body = {"Today": today, "Calendar": calendar, "Catalog": catalog}[tab](d)
    scroll = Scroll(kit.VBox(body, 10))
    kids = [header(d), kit.tabs(TABS, tab), scroll, kit.footer(hints=HINTS)]
    # The drawer is as wide as its widest minimum: the six theme pills, as
    # wide as the widest of them, make Today 412 px (stage.rs).
    w = DRAWER_W
    if tab == "Today":
        ctx, path = ui.Ctx(LOOK), PANEL_PATH + ("scrolledwindow", "box", "box")
        # GTK sizes a label in whole pixels.
        pill = max(math.ceil(kit.Button(n, "pill").nat_w(ctx, path)) for _, n in THEMES)
        st = LOOK.style(*PANEL_PATH)
        w = max(w, 6 * pill + 5 * 4 + st.padding[1] + st.padding[3] + 2 * st.border[0])
    p = kit.Panel(LOOK, "daypress", w, kids, spacing=10)
    h = p.box.height(ui.Ctx(LOOK), (PANEL_PATH[0],), w)
    if h > MAX_H:
        scroll.max_h = scroll.child.height(ui.Ctx(LOOK), PANEL_PATH + ("scrolledwindow",),
                                           w - sum(p.box.frame(p.box.style(ui.Ctx(LOOK), (PANEL_PATH[0],)))[1::2])) \
            - (h - MAX_H)
    # The plates a look draws, for its defs.
    DRAWN_PLATES.clear()
    drawn = p.draw()
    drawn.plates = set(DRAWN_PLATES)
    return drawn


DRAWN_PLATES: set = set()
look = panel


# The story's moments. Nov 10 resolves to its dated plate (Mycena leaiana),
# and nothing is applied yet; Dec 1 is the yew's dated slot.
NOV10 = BY_SLOT["11-10"]["id"] if "11-10" in BY_SLOT else "cedrus-libani"
FRESH = Desk(NOV10)
DECEMBER = Desk(NOV10, month=12, day=1)
APPLIED = Desk("taxus-baccata", current="taxus-baccata", month=12, day=1)
PAPER = Desk("taxus-baccata", "warm-paper", current="taxus-baccata", month=12, day=1)
PINNED = Desk("taxus-baccata", "warm-paper", current="taxus-baccata", pinned=True, month=12, day=1)

def standalone(d: Desk, tab: str) -> kit.Drawn:
    """A look that carries its own plates and faces, for dot-files' tour
    and `preview.py --panel`."""
    for k in USED:
        USED[k].clear()
    out = look(d, tab)
    out.svg = f"<style>{font_faces()}</style>" + plate_defs(out.plates, icon_defs()) + out.svg
    return out


# Each look by name, for `preview.py --panel daypress today` in dot-files.
PANELS = {
    "today": lambda: standalone(FRESH, "Today"),
    "calendar": lambda: standalone(FRESH, "Calendar"),
    "december": lambda: standalone(DECEMBER, "Calendar"),
    "catalog": lambda: standalone(FRESH, "Catalog"),
    "applied": lambda: standalone(APPLIED, "Today"),
    "paper": lambda: standalone(PAPER, "Today"),
    "pinned": lambda: standalone(PINNED, "Today"),
}


def drawn(tab: str) -> kit.Drawn:
    """One look for dot-files' tour: "Today", "Calendar" or "Catalog" as the
    drawer first opens on the desk."""
    return standalone(FRESH, tab)


def draw_drawer(tab: str):
    """(svg, height, spots) of drawn(tab), spots as (x, y, w, h) in the
    drawer's own coordinates: tab:<name>, today:<next|pin|card|flag>,
    today:theme:<slug>, month:<mon>, day:<n>, calendar:<apply|pin>."""
    d = drawn(tab)
    return d.svg, d.h, d.spots


def center(spot):
    x, y, w, h = spot
    return x + w / 2, y + h / 2


# ---- end of the panel ----
# dot-files' bar hero (docs/bar/apps.py) runs everything above this line
# to draw the panel in its own tour, so keep the panel's code above it and
# the story below it.

from bar import H as DESK_H, W as DESK_W  # noqa: E402
from svgkit import at  # noqa: E402

T = 19.0  # loop seconds
HOVER = 0.5  # the arrow slides the desk drawer out, where a quiet leaf waits
CLICK_LAMP, OPEN = 1.3, 1.38
CLICK_CAL = 2.8
CLICK_DEC = 4.4
CLICK_APPLY = 6.0
CLICK_TODAY = 8.0
CLICK_PAPER = 9.6
CLICK_PIN = 11.4
CLICK_OUT = 13.0
LAG = 0.25  # a click runs a `daypress` command, which renders the plate
FADE = 2.0  # awww's fade (the default apply_cmd)
RISE = 13.5  # the camera rises to the card on the desk
BACK = 16.6  # and comes back down
UNPIN_AT = 15.0  # the loop's seam, out of sight: the pin and the plate go
CLEAR = 17.8
STILL = 9.0  # reduced motion: Today with the yew on the desk

ALT = (
    "A dark desktop under a floating Gantry bar of frosted pills. The arrow in the bar slides out the quiet "
    "lamps, and a click on the dim leaf among them opens the Daypress drawer on Today: a preview of the day's plate, Mycena leaiana, with its Species Info "
    "Card, the specimen's identification and field note, Next, Pin, Card On and Flag, and six theme presets. "
    "Calendar shows twelve themed months, showing November's dated plates; a "
    "click on Dec shows December's dated plates with Dec 1's English yew, and Apply Today fades the desktop "
    "from its plain gradient to the yew plate. Back on Today, Paper regrades the plate to warm paper on the "
    "drawer and the desktop alike, and Pin brings the leaf out into the bar, amber with the word pin. The drawer closes and the "
    "view rises to the plate's card on the desktop."
)

hero = kit.Hero(T, STILL, ALT, changes={
    # `daypress bar` prints "<leaf> pin" in the pinned class while pinned.
    "custom/tannoy": [(0.0, "stopped")],
    "custom/daypress": [(CLICK_PIN + LAG, "pin"), (UNPIN_AT, "armed")],
    "group/desk-drawer": [(HOVER, "open"), (CLICK_CAL, "closed")],
})
# The camera: the lamps, the drawer above them and the plate's branch, a
# faithful crop of the 1920x1080 desk; then up to the card.
VIEW = kit.View(720, DESK_H - 1200 * kit.CANVAS_H / kit.CANVAS_W, 1200)
CARD = kit.View(16, 52, 1200)
hero.view(VIEW)
hero.view(CARD, RISE)
hero.view(VIEW, BACK)

# The wallpaper: the desk's gradient until Apply Today, then the plate as
# `daypress apply` renders it at the desk's size, with the day on its card.
DATE = "NOV 10 - NO. 001"
APPLY = CLICK_APPLY + LAG
REGRADE = CLICK_PAPER + LAG


def wallpaper(theme, spans):
    name = hero.svg.keyframes("opacity", fade_points(spans))
    hero.svg.add(f'<g class="a" style="animation-name:{name}" opacity="{1 if at(spans, STILL) else 0}">')
    hero.svg.add(plate("taxus-baccata", theme, 0, 0, DESK_W, DESK_H, True, DATE))
    hero.svg.add("</g>")


def fade_points(spans):
    pts = [(0.0, "0")]
    for a, b in spans:
        pts += [(a, "0"), (a + FADE, "1"), (b, "1"), (b + 0.6, "0")]
    return pts


# The drawer (computed first so plate_defs includes every rendered specimen).
fresh, cal, dec = look(FRESH, "Today"), look(FRESH, "Calendar"), look(DECEMBER, "Calendar")
dec_applied, applied = look(APPLIED, "Calendar"), look(APPLIED, "Today")
paper, pinned = look(PAPER, "Today"), look(PINNED, "Today")
all_plates = (
    {"taxus-baccata"}
    | fresh.plates
    | cal.plates
    | dec.plates
    | dec_applied.plates
    | applied.plates
    | paper.plates
    | pinned.plates
)
hero.svg.add(plate_defs(all_plates, icon_defs()))
wallpaper("nord", [(APPLY, REGRADE + FADE)])
wallpaper("warm-paper", [(REGRADE, CLEAR)])
drawer = hero.panel("custom/daypress", [
    (0.0, fresh), (CLICK_CAL + 0.05, cal), (CLICK_DEC + 0.05, dec), (APPLY, dec_applied),
    (CLICK_TODAY + 0.05, applied), (REGRADE, paper), (CLICK_PIN + LAG, pinned)], OPEN, CLICK_OUT + 0.05)
hero.hover(HOVER, "custom/desk-handle")
hero.click(CLICK_LAMP, "custom/daypress")
for t, spot in [(CLICK_CAL, "tab:calendar"), (CLICK_DEC, "month:dec"), (CLICK_APPLY, "calendar:apply"),
                (CLICK_TODAY, "tab:today"), (CLICK_PAPER, "today:theme:warm-paper"), (CLICK_PIN, "today:pin")]:
    hero.click(t, drawer.point(spot, t))
    hero.press(drawer, spot, t)
hero.click(CLICK_OUT, (820, 640))
# The cursor steps off the card while the camera is up.
hero.hover(RISE + 0.8, (CARD.x + 1130, CARD.y + 640))
hero.rest = hero.to_canvas((900, 760), 0)

out = hero.render()
# The faces the plates' cards and the drawer's latin names use.
out = out.replace("<style>\n", f"<style>\n{font_faces()}\n", 1)
Path(__file__).with_name("hero.svg").write_text(out, encoding="utf-8")
print(f"wrote hero.svg ({len(out) // 1024} KB); drawer {fresh.w:.0f}x{fresh.h:.0f}, calendar {cal.h:.0f}, "
      f"december {dec.h:.0f}, applied {applied.h:.0f}")
