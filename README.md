<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/Lamproom/brand/main/lockups/daypress-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="https://raw.githubusercontent.com/Lamproom/brand/main/lockups/daypress-light.svg">
    <img alt="Daypress" src="https://raw.githubusercontent.com/Lamproom/brand/main/lockups/daypress-dark.svg" height="64">
  </picture>
</p>

<p align="center">
  <img src="docs/assets/hero.svg" width="100%" alt="A dark desktop under a floating Gantry bar of frosted pills. The arrow in the bar slides out the quiet lamps, and a click on the dim leaf among them opens the Daypress drawer on Today: a preview of the day's plate, Mycena leaiana, with its Species Info Card, the specimen's identification and field note, and Next, Pin, Card On and Flag. Calendar shows twelve themed months, showing November's dated plates; a click on Dec shows December's dated plates with Dec 1's English yew, and Apply Today fades the desktop from its plain gradient to the yew plate. Back on Today, Pin brings the leaf out into the bar, amber with the word pin. The drawer closes and the view rises to the plate's card on the desktop.">
</p>

<!-- docs -->
<p align="center"><a href="https://lamproom.github.io/daypress/"><b>Docs</b></a>: setup, every command and every config key, on one page.</p>
<!-- /docs -->

<p align="center">
  <b>Daily vector botanical wallpapers for Wayland, with a bar lamp and a drawer.</b>
</p>

<p align="center">
  <a href="https://github.com/Lamproom/daypress/releases/latest"><img src="https://img.shields.io/github/v/release/Lamproom/daypress?color=88c0d0&amp;label=release" alt="Latest release"></a>
  <img src="https://img.shields.io/badge/status-pre--1.0-ebcb8b" alt="Pre-1.0">
  <img src="https://img.shields.io/badge/Arch%20%2B%20Hyprland%20first-Linux%20%C2%B7%20Wayland-a3be8c" alt="Arch and Hyprland first; Linux with Wayland">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-b48ead" alt="MIT license"></a>
</p>

Daypress turns flat botanical specimen plates into resolution-independent SVG artwork and renders them at any display resolution and shape with OKLCH palette harmonization, subtle vignette matting, and an optional left-side Species Info Card. It includes a native vector tracer, a scriptable CLI, a Waybar status lamp (`custom/daypress`), a GTK4 Layer-Shell drawer (`daypress-board`), and a 365-plate curated botanical almanac covering every day of the year.

---

## Gallery

### Desktop Renders

| Nord (`Amanita muscaria`) | Nord (`Taxus baccata`) |
|---|---|
| ![Amanita muscaria on Nord](docs/assets/examples/hero-amanita-nord.png) | ![Taxus baccata on Nord](docs/assets/examples/hero-taxus-nord.png) |

| Gruvbox (`Polystichum acrostichoides`) | Warm Paper (`Opuntia engelmannii`) |
|---|---|
| ![Polystichum acrostichoides on Gruvbox](docs/assets/examples/hero-polystichum-gruvbox.png) | ![Opuntia engelmannii on Warm Paper](docs/assets/examples/hero-opuntia-paper.png) |

### OKLCH palette grading

Every plate stores its traced fills as semantic CSS tokens (`--bg`, `--c0..--c11`). Daypress shifts lightness, caps chroma in OKLCH space, and nudges shadows toward the active theme ground so bold specimen inks integrate calmly behind open windows while keeping biological fidelity.

By default the plate follows the suite: `lamproom theme gruvbox` regrades the wallpaper together with every drawer. `daypress theme <name>` picks one for the wallpaper alone (`nord`, `nord0`, `gruvbox`, `catppuccin`, `tokyo-night`, `rose-pine`, `kanagawa`, `warm-paper`, `latte`, `raw` or a `"#rrggbb"` ground), and `daypress theme lamproom` goes back to following.

![Theme comparison strip](docs/assets/examples/theme-strip.png)

### Botanical Almanac (365 Curated Plates, December Sample)

![December specimen gallery](docs/assets/examples/december-gallery.png)

### Drawer (`daypress-board`)

Clicking the leaf lamp (`󰌪`) in Gantry or Waybar opens the GTK4 Layer-Shell drawer anchored beneath the clicked monitor via `bar-anchor`:

| Today | Calendar (12 Themed Months) | Catalog & Categories |
|---|---|---|
| ![Today tab](docs/assets/examples/board-today.png) | ![Calendar tab](docs/assets/examples/board-calendar.png) | ![Catalog tab](docs/assets/examples/board-catalog.png) |

Its keys are the ones every drawer in the suite shares: `Tab`, `Shift+Tab` or `1`-`3` switch tabs and `Esc` closes it. Its own letters are `n` (next plate), `p` (pin), `f` (flag, pressed twice, as the Flag button is) and `c` (species card on or off); they never fire with Ctrl, Alt or Super held, and holding one acts once.

---

## Architecture

The workspace has three crates:

- **`crates/daypress-core`**: configuration (`config.toml`), XDG paths, 12-month botanical calendar (`Conifer`, `Fern`, `Fungi`, `Cactus`, `Berry`, `Leaf`), atomic JSON rotation state, OKLCH palette grader, `resvg` PNG/RGBA compositor, native de-matting SVG vector tracer (`trace.rs`), Waybar JSON formatter, and Waybar JSONC reader (where the bar and the lamp are).
- **`crates/daypress`**: fast CLI and built-in Wayland wallpaper daemon (`daemon`, `apply`, `next`, `pin`, `ban`, `unban`, `pick`, `unpick`, `bias`, `theme`, `card`, `render`, `trace`, `status`, `list`, `calendar`, `stock-check`, `doctor`, `bar`, `toggle`, `show`, `hide`, `restart`).
- **`crates/daypress-board`**: optional GTK4 + `gtk4-layer-shell` Wayland drawer in the look every drawer in the suite shares (bar-anchor's palette, stylesheet and card kit), with headless Broadway screenshot support (with `gtk4-broadwayd :5` running: `GDK_BACKEND=broadway BROADWAY_DISPLAY=:5 daypress-board --shot out.png`).

---

## Installation

**On Arch**, add [Lamproom/pkgbuilds](https://github.com/Lamproom/pkgbuilds#install) to your paru config once, then:

```sh
paru -Sy --pkgbuilds && paru -S lamproom-daypress-bin
daypress doctor
```

To build it instead, the runtime dependencies are `gtk4`, `gtk4-layer-shell`, and a font for the species card (`ttf-liberation` is what it was drawn with; any installed font works). `potrace` (only for `daypress trace`) and `awww` (only if using `backend = "command"`) are optional.

```bash
sudo pacman -S --needed gtk4 gtk4-layer-shell ttf-liberation
git clone https://github.com/Lamproom/daypress.git ~/Sites/daypress
cd ~/Sites/daypress
cargo build --release --locked
install -Dm755 target/release/daypress target/release/daypress-board -t ~/.local/bin/
mkdir -p ~/.config/systemd/user
sed 's|^ExecStart=.*|ExecStart=%h/.local/bin/daypress daemon|' packaging/systemd/daypress.service \
  > ~/.config/systemd/user/daypress.service
mkdir -p ~/.local/share/daypress/plates
install -Dm644 plates/* -t ~/.local/share/daypress/plates/
systemctl --user enable --now daypress.service
daypress doctor
```

Prebuilt Linux binaries for x86_64, with the plates, are on the [releases page](https://github.com/Lamproom/daypress/releases). On aarch64 Linux, build from source.

---

## CLI Usage

```bash
daypress apply                   # Resolve today's plate, render PNG, apply via built-in daemon
daypress daemon                  # Run the built-in Wayland wallpaper daemon (zwlr-layer-shell-v1)
daypress apply --plate <id>      # Show this plate for the rest of today
daypress apply --dry-run         # Only render, to the cache's dry-run.png
daypress next                    # Swap immediately to the next in-season plate
daypress pin [id|off]            # Pin current (or named) plate, or release active pin
daypress ban [id] --reason "..." # Flag a plate out of rotation and swap away (or `flag`)
daypress unban <id>              # Clear a flag on a plate (or `unflag`)
daypress pick <id> --day MM-DD   # Assign a specimen to a day, every year (applies if it is today)
daypress unpick [MM-DD]          # Clear that day's pick and any swap
daypress bias <cat> <0|1|2>      # Turn a category off (0) or on (1); 2 only counts on days without a plate
daypress theme <name>            # Grade in one theme, or `lamproom` to follow the suite
daypress card <on|off>           # Toggle the left-side Species Info Card
daypress render <id> --out out.png [--theme nord] [--width 2560] [--height 1440]
daypress trace input.jpg --out plates/my-plate.svg [--max-k 12] [--json|--toml]
daypress list [--cat fern]       # List cataloged plates
daypress calendar [--month 12]   # Inspect themed monthly calendar slots
daypress stock-check             # Exit non-zero when plates run low
daypress status [--json]         # What is on the desktop, the lamp and the stock
daypress restart                 # Restart the wallpaper daemon
daypress doctor                  # Check the setup; exits non-zero when something is broken
daypress toggle                  # Open or close daypress-board under the bar lamp
daypress hide                    # Close it
```

---

## Tracing New Plates

`daypress trace` converts clean botanical illustrations into variable-tokenized SVG plates:

1. Suppresses high-gradient edge transition pixels when sampling foreground seeds.
2. Picks palette colors by farthest-point seeding in CIELAB, then merges any pair closer than 8.5 Delta-E, up to `--max-k` (2 to 16) colors. `--k` fixes the count instead.
3. Strips anti-aliased edge bleed around foreground silhouettes in linear RGB (`sRGB -> linear` de-matting) so trace paths never leave dark/light fringe artifacts or isolated 1 px flecks.
4. Traces smooth multi-layer Bézier masks through `potrace` and writes `<style>:root { --bg: ...; --c0: ...; }</style>` variables for zero-retrace live re-theming.

Artwork with transparency is traced on a plain ground it stands out from. The same image always gives the same trace.

Use `--toml` to print the traced `bg_hex` and `colors` ready to paste into `~/.local/share/daypress/plates/almanac.toml`, or `--json` for the full report.

---

## Bar, daemon and Switchyard wiring

### Wallpaper daemon (`daypress.service`)

On Linux Wayland, Daypress runs its own lightweight `zwlr-layer-shell-v1` wallpaper daemon with smooth linear crossfades (started automatically by `daypress apply` if needed, or managed by systemd):

```bash
systemctl --user enable --now daypress.service
```

A second daemon stops at once with exit code 75, so the unit never fights one you started by hand.

### The lamp

[Gantry](https://github.com/Lamproom/gantry) knows `custom/daypress` already. The leaf is dim while all is well, amber while pinned or when plates run low, orange from noon if the wallpaper is still an earlier day's, and red when something failed or the daemon is gone.

For Waybar, in `config.jsonc`:

```jsonc
"custom/daypress": {
  "exec": "daypress bar",
  "return-type": "json",
  "on-click": "daypress toggle",
  "on-click-right": "daypress next",
  "on-click-middle": "daypress pin",
  "tooltip": true
}
```

### Switchyard (`~/.config/switchyard/tasks.d/daypress.toml`)

Rotation and stock monitoring belong to your scheduler, while `daypress.service` holds the background layer surface:

```toml
[task.daypress-apply]
label = "daily botanical wallpaper"
schedule = "05:00"
command = "daypress apply"

[task.daypress-stock]
label = "daypress plate stock check"
schedule = "sun 09:00"
command = "daypress stock-check"
```

---

## Configuration

Optional settings live in `~/.config/daypress/config.toml`:

```toml
theme = "lamproom"      # follow `lamproom theme`, or: nord, nord0, gruvbox, catppuccin, tokyo-night, rose-pine,
                        # kanagawa, warm-paper, latte, raw, custom or a "#rrggbb"
# custom_bg = "#1d222b" # the ground for theme = "custom"
nord_embrace = 0.90
show_card = true
show_matte = true
width = 2560
height = 1440
min_stock_days = 7
cycle = "almanac" # every date its plate; "annual" also counts plates already seen as stock
backend = "auto"        # auto (builtin daemon on Linux Wayland, else command), builtin, or command
apply_cmd = "awww img {path} --transition-type fade --transition-duration 2" # used when backend = "command"
# plates_dir = "~/plates"  # default: ~/.local/share/daypress/plates, then the
                           # package's /usr/share/daypress/plates

[bar]
namespace = "waybar"    # the bar's layer-shell namespace, to find its edge
drawer_width = 404      # the drawer's width in pixels
```

`DAYPRESS_PLATES_DIR` in the environment wins over `plates_dir`. `daypress doctor` and the drawer point out keys they don't know.

`apply_cmd` runs through `sh` and is stopped after 60 seconds. Every command that changes the desktop waits for the one before it, and a plate is only recorded as shown once `apply_cmd` succeeds. If it fails, `current.png` stays the image that is on the desktop.

The drawer has the same colors as every other drawer in the suite (bar-anchor's palette), whatever Waybar's theme is. To set its font:

```toml
[theme_sync]
font = "Iosevka"
```

GTK4 CSS in `~/.config/bar-anchor/style.css` restyles every drawer at once (redefine an `@define-color ba_*` token to recolor them all), and `~/.config/daypress/style.css` this one alone. An edit to either applies at once, with the drawer open.

## License

MIT
