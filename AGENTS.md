# Daypress

Daily vector botanical wallpapers for Wayland (built-in `zwlr-layer-shell-v1` daemon with optional `apply_cmd` fallback) with OKLCH palette grading, a native gradient-filtered CIELAB + sRGB/linear-RGB de-matting tracer, a 12-month themed almanac, Switchyard scheduling, and an optional Waybar lamp + GTK4 layer-shell drawer (`daypress-board`).

## Crates

- `daypress-core`: config, XDG paths, 12-month almanac & category weights, selection state, OKLCH grader, SVG species card compositor + `resvg` rasterizer, native de-matting tracer, Waybar lamp + bar layout reader. No Wayland/GTK4.
- `daypress`: single CLI, built-in Wayland wallpaper daemon, and Waybar module (`daemon`, `bar`, `toggle`, `show`, `apply`, `next`, `pin`, `ban`, `unban`, `pick`, `unpick`, `bias`, `theme`, `card`, `render`, `trace`, `status`, `list`, `calendar`, `stock-check`, `hide`, `restart`, `doctor`).
- `daypress-board`: Linux GTK4 + `gtk4-layer-shell` drawer anchored via `bar-anchor`, with headless Broadway screenshot support (`GDK_BACKEND=broadway daypress-board --shot out.png [today|calendar|catalog]`).

## Build and test

Check `free -g` has at least 16 GB available, then run under `lowprio`:

- `lowprio cargo fmt --all -- --check`
- `lowprio cargo test --workspace --locked`
- `lowprio cargo clippy --workspace --all-targets --locked -- -D warnings`
- `lowprio cargo build --workspace --release --locked`

## Isolation

Set all of these to test without touching the live desktop setup:

- `DAYPRESS_CONFIG_DIR`, `DAYPRESS_STATE_DIR`, `DAYPRESS_CACHE_DIR` (`current.png` lands here), `DAYPRESS_PLATES_DIR`
- `DAYPRESS_RUNTIME_DIR`: keep the path short (it holds a socket). While it is set the board leaves other apps' drawers alone.
- `BAR_ANCHOR_STATE_DIR`: where the suite's `theme.json` is; the default theme `lamproom` follows it
- `DAYPRESS_APPLY_CMD=true`: overrides `apply_cmd` and selects command mode, so the daemon and external tools never run

`crates/daypress/tests/cli.rs` drives the CLI this way and `tools/board-shots.sh <bin dir> [out dir]` draws the drawer.

## State

- `State::update` is the only way to change `state.json`: it locks, reloads, changes and saves. Nothing slow belongs inside it.
- A command that renders and applies holds a `Desk` (the apply lock) throughout, and records the plate only after `apply_cmd` succeeded.
- `swaps` are for one `YYYY-MM-DD` (`next`, `ban`, `apply --plate`); `day_overrides` repeat every `MM-DD` (`pick`).

## Release

Set `version` in `Cargo.toml`, run `cargo update --workspace`, write the release notes in `docs/releases/X.Y.Z.md` (plain words, what a user notices), commit as `chore(release): X.Y.Z` and push, then run `lamproom-release` (`~/Sites/bar-anchor/tools/release.sh`), which reads `release.toml`, tests locally, builds Linux `x86_64` in Ubuntu 24.04 Docker, publishes the GitHub release, updates `lamproom-pkgbuilds`, and installs locally. There is no GitHub Actions CI.

## The installed copy

This desk runs the released package, `lamproom-daypress-bin` from
[Lamproom/pkgbuilds](https://github.com/Lamproom/pkgbuilds), in `/usr/bin`.
`lamproom-release` (`~/Sites/bar-anchor/tools/release.sh`) updates the package
and installs it here. By hand:

```sh
paru -Sy --pkgbuilds && paru -S lamproom-daypress-bin
```

Never copy a build into `~/.local/bin`: a shell would find that one and the
bar the other. Test a build from `target/`, isolated as above.
The plates come with it, in `/usr/share/daypress/plates`.

## Notes

- Commits are conventional, atomic, with no `Co-Authored-By` trailer and never reference AI assistance.
- Never use em dashes or en dashes anywhere in prose, docs, or comments.
- Update `docs/assets/hero.py` + run `python3 docs/assets/hero.py` whenever the drawer UI changes so `docs/assets/hero.svg` and `dot-files` README checks stay in sync.

## Platforms

The suite targets Linux, Windows and macOS. `platforms` in
`docs/assets/suite.toml` lists where this app builds today, and `planned`
what a port still owes; the pre-push hook and dot-files' nightly platform
sweep hold it to `platforms`.

- Turn the hook on once per clone: `git config core.hooksPath .githooks`.
  `.githooks/pre-push` is a verbatim copy of bar-anchor's `tools/pre-push`
  (change it there and copy it back). Before a push it runs rustfmt, then
  clippy for every platform listed: the host natively, the others with
  `--target` (`rustup target add x86_64-pc-windows-gnu aarch64-apple-darwin`
  and, for crates with C code, `mingw-w64-gcc`; a platform without its
  target is skipped). A failure there is a broken build on that platform:
  fix it, don't push past it with `--no-verify`.
- Code for one platform goes behind `#[cfg(...)]`, helpers included: a
  function only Linux calls is dead code on Windows, and `-D warnings` fails
  the build there.
- A test that needs something one platform has (a Linux-only binary, Unix
  socket behavior, a POSIX shell, a path layout) is gated with `#[cfg(...)]`
  or skips elsewhere.
