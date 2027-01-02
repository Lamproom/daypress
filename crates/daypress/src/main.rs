//! `daypress`: daily botanical wallpaper runner, tracer, renderer, and Waybar module.

mod args;
mod bar_watch;
mod wallpaper;

use anyhow::{Context, Result, anyhow, bail};
use args::Args;
use chrono::{Datelike, Local, NaiveDate};
use daypress_core::almanac::{Almanac, Category, is_mm_dd, month_theme};
use daypress_core::config::{Config, SUITE_THEME, WallpaperBackend};
use daypress_core::desk;
use daypress_core::fsutil::{FileLock, write_atomic, write_atomic_nosync};
use daypress_core::lamp::{Loaded, LoadedCache, Moment};
use daypress_core::oklch::ThemePreset;
use daypress_core::paths;
use daypress_core::render::{self, options_from_config};
use daypress_core::state::{State, mm_dd_key};
use daypress_core::trace::{TraceOptions, TracePreset, trace_file};
use serde_json::json;
use std::io::Write;
#[cfg(unix)]
use std::io::{BufRead, BufReader};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, UNIX_EPOCH};

/// How long the apply command may take before it is stopped.
const APPLY_TIMEOUT: Duration = Duration::from_secs(60);

const USAGE: &str = "\
daypress: daily botanical vector wallpapers for Wayland

Usage:
  daypress bar                    Waybar custom module (prints JSON lines on changes)
  daypress daemon                 Run the built-in Wayland layer-shell wallpaper daemon
  daypress toggle [--center]      Open or close the daypress-board drawer
  daypress show [--center]        Open the daypress-board drawer
  daypress hide                   Close the daypress-board drawer
  daypress apply [opts]           Render and apply today's wallpaper (builtin daemon or apply_cmd)
                                  (--plate keeps it for the day; --dry-run only renders)
     [--date YYYY-MM-DD] [--plate <id>] [--theme <name>] [--no-card] [--dry-run]
  daypress next                   Swap today to the next in-season plate and apply
  daypress pin [<id>|off]         Pin today (or <id>), or release an active pin
  daypress ban [<id>] [--reason <text>]
                                  Flag a defective plate and swap away immediately (or `flag`)
  daypress unban <id>             Clear a flag on a plate (or `unflag`)
  daypress pick <id> [--day MM-DD]
                                  Assign a plate to today (or MM-DD) every year
  daypress unpick [MM-DD]         Clear today's (or that day's) pick and swap
  daypress bias <cat> <0|1|2>     Turn a category off (0) or on (1); 2 doubles its odds on days
                                  without a plate of their own (conifer|fern|fungi|cactus|berry|leaf)
  daypress theme <name>           Set theme (lamproom, nord, nord0, gruvbox, catppuccin, tokyo-night, rose-pine, kanagawa, warm-paper, latte, raw, #rrggbb, default)
  daypress card <on|off>          Toggle the left-side Species Info Card on desktop renders
  daypress render <id> --out <png> [--theme <name>] [--width W] [--height H] [--no-card] [--no-matte]
  daypress trace <raster> --out <svg> [--preset sharp|lacy|organic] [--max-k 12] [--k N]
                                  [--alphamax F] [--opttolerance F] [--min-area N] [--min-de F]
                                  [--turdsize N] [--no-demat] [--no-overlap] [--json|--toml]
                                  (--toml prints the almanac.toml colors)
  daypress status [--json]        Print active wallpaper and pool summary
  daypress list [--cat <cat>]     List cataloged plates
  daypress calendar [--month N]   Show themed calendar slots (1..12)
  daypress stock-check [--min-days N]
                                  Exit non-zero with error line when plates run low
  daypress restart                Restart the built-in wallpaper daemon
  daypress doctor                 Verify config, plates, wallpaper backend and drawer
  daypress --version
";

/// `println!` that ends quietly when the reader is gone (`daypress list | head`).
macro_rules! out {
    ($($arg:tt)*) => {
        put(&format!($($arg)*))
    };
}

fn put(line: &str) {
    if let Err(e) = writeln!(std::io::stdout(), "{line}") {
        if e.kind() == std::io::ErrorKind::BrokenPipe {
            std::process::exit(0);
        }
        eprintln!("error: writing output: {e}");
        std::process::exit(1);
    }
}

fn main() {
    let args: Result<Vec<String>> = std::env::args_os()
        .skip(1)
        .map(|a| a.into_string().map_err(|a| anyhow!("argument {a:?} is not valid UTF-8")))
        .collect();
    let code = match args.and_then(|a| run(&a)) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e:#}");
            1
        }
    };
    std::process::exit(code);
}

fn load_ctx() -> Result<(Config, Almanac, State)> {
    let cfg = Config::load(&paths::config_file())?;
    let pdir = paths::resolve_plates_dir(&cfg);
    let almanac = Almanac::load(&pdir)?;
    let state = State::load(&paths::state_file())?;
    Ok((cfg, almanac, state))
}

/// Everything a command that changes the desktop needs. Holding it keeps other
/// such commands waiting, so each one starts from what the last one left.
struct Desk {
    cfg: Config,
    almanac: Almanac,
    state: State,
    _turn: FileLock,
}

impl Desk {
    fn take_turn() -> Result<Self> {
        let turn = FileLock::acquire(&paths::apply_lock())?;
        let (cfg, almanac, state) = load_ctx()?;
        Ok(Self { cfg, almanac, state, _turn: turn })
    }
}

fn active_theme(cfg: &Config, state: &State, override_name: Option<&str>) -> Result<ThemePreset> {
    let name = override_name.or(state.theme_override.as_deref()).unwrap_or(&cfg.theme);
    ThemePreset::parse(name, cfg.custom_bg.as_deref())
}

fn active_show_card(cfg: &Config, state: &State, no_card_flag: bool) -> bool {
    if no_card_flag {
        return false;
    }
    state.show_card_override.unwrap_or(cfg.show_card)
}

fn run_apply_command(apply_cmd: &str, png_path: &Path, timeout: Duration) -> Result<()> {
    #[cfg(unix)]
    let (cmd_str, mut child) = {
        let quoted = format!("'{}'", png_path.to_string_lossy().replace('\'', "'\\''"));
        let cmd_str = apply_cmd.replace("{path}", &quoted);
        let child = Command::new("sh")
            .args(["-c", &cmd_str])
            .stdin(Stdio::null())
            .process_group(0)
            .spawn()
            .with_context(|| format!("running `{cmd_str}`"))?;
        (cmd_str, child)
    };
    #[cfg(windows)]
    let (cmd_str, mut child) = {
        let quoted = format!("\"{}\"", png_path.to_string_lossy());
        let cmd_str = apply_cmd.replace("{path}", &quoted);
        let child = Command::new("cmd")
            .args(["/C", &cmd_str])
            .stdin(Stdio::null())
            .spawn()
            .with_context(|| format!("running `{cmd_str}`"))?;
        (cmd_str, child)
    };
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if started.elapsed() > timeout {
            #[cfg(unix)]
            if let Ok(pid) = libc::pid_t::try_from(child.id()) {
                // SAFETY: the child leads its own group and has not been reaped.
                unsafe { libc::kill(-pid, libc::SIGKILL) };
            }
            #[cfg(not(unix))]
            let _ = child.kill();
            let _ = child.wait();
            bail!("apply command took over {}s: `{cmd_str}`", timeout.as_secs());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    if !status.success() {
        bail!("apply command exited with {status}: `{cmd_str}`");
    }
    Ok(())
}

fn notify_board_refresh() {
    #[cfg(unix)]
    if let Ok(mut s) = UnixStream::connect(paths::board_socket()) {
        let _ = writeln!(s, "{{\"cmd\":\"refresh\"}}");
    }
}

/// Change the saved state and tell the board.
fn update<T>(change: impl FnOnce(&mut State) -> Result<T>) -> Result<T> {
    let (_, out) = State::update(change)?;
    notify_board_refresh();
    Ok(out)
}

struct ApplyOpts<'a> {
    date: NaiveDate,
    theme: Option<&'a str>,
    show_card: Option<bool>,
    dry_run: bool,
    /// Take an `apply_cmd`'s last success as still showing. Off for `apply`,
    /// which is how to put a lost wallpaper back.
    trust_command: bool,
}

impl ApplyOpts<'_> {
    fn on(date: NaiveDate) -> Self {
        Self { date, theme: None, show_card: None, dry_run: false, trust_command: false }
    }
}

/// Render `plate_id`, put it on the desktop and save `change`. Nothing about
/// the plate is saved unless it was applied; a failure is saved as `last_error`.
/// What the desktop already shows is only saved.
fn apply_plate(
    desk: &Desk,
    plate_id: &str,
    opts: &ApplyOpts<'_>,
    change: impl FnOnce(&mut State),
) -> Result<()> {
    if !opts.dry_run
        && let Some(plate) = desk.almanac.get(plate_id)
    {
        let theme = active_theme(&desk.cfg, &desk.state, opts.theme)?;
        let card =
            opts.show_card.unwrap_or_else(|| active_show_card(&desk.cfg, &desk.state, false));
        if already_shown(desk, plate, opts.date, &theme, card, opts.trust_command) {
            update(|st| {
                change(st);
                Ok(())
            })?;
            out!("{} ({}) is already on the desktop", plate.latin, plate.id);
            return Ok(());
        }
    }
    let out = match put_on_desktop(desk, plate_id, opts) {
        Ok(out) => out,
        Err(e) if opts.dry_run => return Err(e),
        Err(e) => {
            let msg = format!("{e:#}");
            let _ = update(|st| {
                st.last_error = Some(msg);
                Ok(())
            });
            return Err(e);
        }
    };
    let plate = desk.almanac.get(plate_id).ok_or_else(|| anyhow!("unknown plate `{plate_id}`"))?;
    if opts.dry_run {
        out!("dry run: would apply {} ({}), see {}", plate.latin, plate.id, out.display());
        return Ok(());
    }
    update(|st| {
        change(st);
        st.last_error = None;
        Ok(())
    })?;
    out!("applied {} ({}) -> {}", plate.latin, plate.id, out.display());
    Ok(())
}

fn date_label_for(plate: &daypress_core::almanac::Plate, date: NaiveDate) -> String {
    format!(
        "{} {:02} - NO. {:03}",
        date.format("%b").to_string().to_uppercase(),
        date.day(),
        plate.number
    )
}

fn file_sig(path: &Path) -> String {
    match std::fs::metadata(path) {
        Ok(m) => {
            let (secs, nanos) = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or((0, 0), |d| (d.as_secs(), d.subsec_nanos()));
            format!("{secs}:{nanos}:{}", m.len())
        }
        Err(_) => "missing".into(),
    }
}

fn render_stamp(
    desk: &Desk,
    plate: &daypress_core::almanac::Plate,
    date_label: &str,
    theme: &ThemePreset,
    show_card: bool,
) -> String {
    format!(
        "v1\n{}\n{}\n{}\n{}\n{}\n{}\n{}x{}\n{}\n{}\n",
        plate.id,
        date_label,
        theme.name(),
        show_card,
        desk.cfg.show_matte,
        desk.cfg.nord_embrace.to_bits(),
        desk.cfg.width,
        desk.cfg.height,
        file_sig(&desk.almanac.dir.join("almanac.toml")),
        file_sig(&desk.almanac.svg_path(&plate.id)),
    )
}

fn is_current_render_fresh(
    desk: &Desk,
    plate: &daypress_core::almanac::Plate,
    date: NaiveDate,
    theme: &ThemePreset,
    show_card: bool,
) -> bool {
    if desk.state.last_error.is_some() || !paths::last_render_png().is_file() {
        return false;
    }
    let Ok(saved) = std::fs::read_to_string(paths::last_render_stamp()) else {
        return false;
    };
    let date_label = date_label_for(plate, date);
    saved == render_stamp(desk, plate, &date_label, theme, show_card)
}

/// Whether the desktop already shows this render. The built-in daemon says
/// what it shows; a command's program can't, so its last success counts only
/// where `trust_command` allows.
fn already_shown(
    desk: &Desk,
    plate: &daypress_core::almanac::Plate,
    date: NaiveDate,
    theme: &ThemePreset,
    show_card: bool,
    trust_command: bool,
) -> bool {
    if !is_current_render_fresh(desk, plate, date, theme, show_card) {
        return false;
    }
    if desk::backend(&desk.cfg) != WallpaperBackend::Builtin {
        return trust_command;
    }
    if cfg!(target_os = "linux") {
        let stamp = render_stamp(desk, plate, &date_label_for(plate, date), theme, show_card);
        wallpaper::shown_stamp().is_some_and(|s| s == stamp)
    } else {
        trust_command
    }
}

/// Run `replace`, which writes and applies `png`, and put the old image back
/// when it fails: the daemon and the lock screen read it at their next start.
fn keep_on_failure(png: &Path, replace: impl FnOnce() -> Result<()>) -> Result<()> {
    let previous = paths::previous_render_png();
    let _ = std::fs::remove_file(&previous);
    let kept = std::fs::hard_link(png, &previous).is_ok()
        || (png.is_file() && std::fs::copy(png, &previous).is_ok());
    let done = replace();
    if done.is_err() {
        if kept {
            let _ = std::fs::rename(&previous, png);
        } else {
            let _ = std::fs::remove_file(png);
        }
    }
    // Renaming a link over its own file leaves both, so this always runs.
    let _ = std::fs::remove_file(&previous);
    done
}

fn put_on_desktop(desk: &Desk, plate_id: &str, opts: &ApplyOpts<'_>) -> Result<PathBuf> {
    let Desk { cfg, almanac, state, .. } = desk;
    let plate = almanac.get(plate_id).ok_or_else(|| anyhow!("unknown plate `{plate_id}`"))?;
    let raw_svg = almanac.read_svg(&plate.id)?;
    let theme = active_theme(cfg, state, opts.theme)?;
    let show_card = opts.show_card.unwrap_or_else(|| active_show_card(cfg, state, false));
    let date_label = date_label_for(plate, opts.date);
    let r_opts =
        options_from_config(cfg, &theme, cfg.width, cfg.height, show_card, Some(&date_label));
    let out = if opts.dry_run { paths::dry_run_png() } else { paths::last_render_png() };
    if opts.dry_run {
        render::render_to_cache_file(&raw_svg, plate, &r_opts, &out)?;
        return Ok(out);
    }
    let stamp = render_stamp(desk, plate, &date_label, &theme, show_card);
    keep_on_failure(&out, || {
        render::render_to_cache_file(&raw_svg, plate, &r_opts, &out)?;
        match desk::backend(cfg) {
            WallpaperBackend::Builtin => {
                wallpaper::apply_builtin(&out, wallpaper::DEFAULT_FADE_MS, &stamp)
            }
            WallpaperBackend::Command | WallpaperBackend::Auto => {
                let env = desk::env_apply_cmd();
                run_apply_command(env.as_deref().unwrap_or(&cfg.apply_cmd), &out, APPLY_TIMEOUT)
            }
        }
    })?;
    let _ = write_atomic_nosync(&paths::last_render_stamp(), stamp.as_bytes());
    Ok(out)
}

/// Show the current plate again after a look changed, keeping the day it was
/// shown for; without one, only save.
fn redraw_current(
    desk: &Desk,
    theme: Option<&str>,
    show_card: Option<bool>,
    change: impl FnOnce(&mut State),
) -> Result<()> {
    let current = desk.state.current_plate.as_deref().filter(|id| desk.almanac.get(id).is_some());
    let Some(id) = current else {
        return update(|st| {
            change(st);
            Ok(())
        });
    };
    let shown = desk.state.current_date.as_deref().and_then(|d| d.parse().ok());
    let date = shown.unwrap_or_else(today);
    apply_plate(desk, id, &ApplyOpts { theme, show_card, ..ApplyOpts::on(date) }, change)
}

fn today() -> NaiveDate {
    Local::now().date_naive()
}

fn run(argv: &[String]) -> Result<i32> {
    let Some(cmd) = argv.first() else {
        put(USAGE.trim_end());
        return Ok(0);
    };
    let args = Args::new(cmd, &argv[1..]);
    match cmd.as_str() {
        "bar" => cmd_bar(args),
        "daemon" => {
            args.finish()?;
            wallpaper::run_daemon()
        }
        "toggle" | "show" => cmd_toggle(args),
        "hide" => cmd_hide(args),
        "restart" => {
            args.finish()?;
            wallpaper::restart_daemon()?;
            out!("wallpaper daemon restarted");
            Ok(0)
        }
        "apply" => cmd_apply(args),
        "next" => cmd_next(args),
        "pin" => cmd_pin(args),
        "ban" | "flag" => cmd_ban(args),
        "unban" | "unflag" => cmd_unban(args),
        "pick" => cmd_pick(args),
        "unpick" => cmd_unpick(args),
        "bias" => cmd_bias(args),
        "theme" => cmd_theme(args),
        "card" => cmd_card(args),
        "render" => cmd_render(args),
        "trace" => cmd_trace(args),
        "status" => cmd_status(args),
        "list" => cmd_list(args),
        "calendar" => cmd_calendar(args),
        "stock-check" => cmd_stock_check(args),
        "doctor" => cmd_doctor(args),
        "-V" | "--version" | "version" => {
            out!("daypress {}", env!("CARGO_PKG_VERSION"));
            Ok(0)
        }
        "-h" | "--help" | "help" => {
            put(USAGE.trim_end());
            Ok(0)
        }
        other => bail!("unknown subcommand `{other}` (`daypress --help` lists them)"),
    }
}

fn write_bar_line(out: &mut impl Write, line: &str) -> Result<bool> {
    match writeln!(out, "{line}").and_then(|()| out.flush()) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(false),
        Err(e) => Err(e.into()),
    }
}

#[cfg(target_os = "linux")]
fn bar_watch_targets(plates_dir: &Path) -> Vec<PathBuf> {
    let mut files = vec![paths::state_file(), paths::config_file(), paths::daemon_socket()];
    if !plates_dir.as_os_str().is_empty() {
        files.push(plates_dir.join("almanac.toml"));
    }
    files
}

/// How long the wallpaper daemon may be gone before the lamp says so: a
/// restart, or a login where the bar came first, is no news.
const DAEMON_GRACE: Duration = Duration::from_secs(5);
/// How often `bar` looks again without inotify, and for how long before it
/// tries inotify once more.
const POLL_EVERY: Duration = Duration::from_secs(1);
#[cfg(target_os = "linux")]
const POLL_FOR: Duration = Duration::from_secs(60);

/// What `bar` keeps between readings.
struct Bar<W: Write> {
    out: W,
    cache: LoadedCache,
    last_line: String,
    plates_dir: PathBuf,
    /// Since when the daemon has been missing.
    down_since: Option<Instant>,
    /// Readings in a row without an almanac.
    failures: u32,
}

impl<W: Write> Bar<W> {
    fn new(out: W) -> Self {
        Self {
            out,
            cache: LoadedCache::new(),
            last_line: String::new(),
            plates_dir: PathBuf::new(),
            down_since: None,
            failures: 0,
        }
    }

    /// Read everything and print the lamp if it changed. `Ok(None)` when the
    /// reader is gone, otherwise how soon to look again, if a problem may
    /// clear without a file changing.
    fn show(&mut self) -> Result<Option<Option<Duration>>> {
        let loaded = self.cache.read();
        self.plates_dir.clone_from(&loaded.plates_dir);
        let mut now = Moment::now(&loaded.cfg);
        let mut again = None;
        if now.daemon_down {
            let missing = self.down_since.get_or_insert_with(Instant::now).elapsed();
            if missing < DAEMON_GRACE {
                now.daemon_down = false;
                again = Some(DAEMON_GRACE - missing);
            }
        } else {
            self.down_since = None;
        }
        // An upgrade writes the almanac before most of its plates.
        if loaded.almanac.is_none() {
            self.failures = self.failures.saturating_add(1);
            again = Some(Duration::from_secs(if self.failures <= 15 { 2 } else { 60 }));
        } else {
            self.failures = 0;
        }
        let line = loaded.lamp(now).with_pango_tooltip().to_json_line();
        if line != self.last_line {
            if !write_bar_line(&mut self.out, &line)? {
                return Ok(None);
            }
            self.last_line = line;
        }
        Ok(Some(again))
    }

    /// Look every second, for `limit` or for good. `false` when the reader is gone.
    fn poll(&mut self, limit: Option<Duration>) -> Result<bool> {
        let started = Instant::now();
        while limit.is_none_or(|l| started.elapsed() < l) {
            if self.show()?.is_none() {
                return Ok(false);
            }
            std::thread::sleep(POLL_EVERY);
        }
        Ok(true)
    }
}

#[cfg(target_os = "linux")]
fn cmd_bar(args: Args) -> Result<i32> {
    use std::os::fd::AsRawFd;
    args.finish()?;
    let mut bar = Bar::new(std::io::stdout().lock());
    let mut daemon: Option<UnixStream> = None;
    let mut watched = PathBuf::new();
    let mut watcher = bar_watch::InotifyWatcher::new(&bar_watch_targets(&watched));
    loop {
        let Some(w) = &watcher else {
            if !bar.poll(Some(POLL_FOR))? {
                return Ok(0);
            }
            watched.clone_from(&bar.plates_dir);
            watcher = bar_watch::InotifyWatcher::new(&bar_watch_targets(&watched));
            continue;
        };
        if daemon.is_none() {
            daemon = wallpaper::watch_daemon();
        }
        let Some(again) = bar.show()? else { return Ok(0) };
        if watched != bar.plates_dir {
            // Read again once the new almanac is watched, so a change made
            // meanwhile is not missed.
            watched.clone_from(&bar.plates_dir);
            watcher = bar_watch::InotifyWatcher::new(&bar_watch_targets(&watched));
            continue;
        }
        let quiet = bar_watch::ms_until_next_check();
        let wait = again.map_or(quiet, |d| quiet.min(d.as_millis() as i32 + 1));
        match w.wait(wait, daemon.as_ref().map(|d| d.as_raw_fd())) {
            bar_watch::WaitEvent::StdoutClosed => return Ok(0),
            bar_watch::WaitEvent::Timeout => {}
            bar_watch::WaitEvent::DaemonGone => daemon = None,
            bar_watch::WaitEvent::Changed { rewatch } => {
                if rewatch {
                    watcher = bar_watch::InotifyWatcher::new(&bar_watch_targets(&watched));
                }
            }
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn cmd_bar(args: Args) -> Result<i32> {
    args.finish()?;
    Bar::new(std::io::stdout().lock()).poll(None)?;
    Ok(0)
}

#[cfg(unix)]
fn cmd_toggle(mut args: Args) -> Result<i32> {
    let center = args.flag("--center");
    let cmd_name = args.command.clone();
    args.finish()?;
    let cfg = Config::load(&paths::config_file()).unwrap_or_default();
    let hint = daypress_core::waybar::load_layout().unwrap_or_default().hint();
    let anchor = bar_anchor::anchor(&cfg.bar.namespace, hint, center);
    let msg = json!({ "cmd": cmd_name, "anchor": anchor });

    if let Ok(mut sock) = UnixStream::connect(paths::board_socket()) {
        writeln!(sock, "{msg}")?;
        sock.set_read_timeout(Some(Duration::from_secs(2)))?;
        let mut resp = String::new();
        let _ = BufReader::new(sock).read_line(&mut resp);
        return Ok(0);
    }

    let exe = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("daypress-board")))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from("daypress-board"));

    let mut command = Command::new(&exe);
    if let Some(a) = &anchor {
        command.arg("--anchor").arg(serde_json::to_string(a)?);
    }
    // The board outlives this command, so it must not hold the caller's pipes
    // or take the caller's signals.
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0);
    command.spawn().with_context(|| format!("spawning `{}`", exe.display()))?;
    Ok(0)
}

#[cfg(not(unix))]
fn cmd_toggle(mut args: Args) -> Result<i32> {
    let _ = args.flag("--center");
    args.finish()?;
    bail!("daypress-board drawer is only supported on Linux Wayland");
}

#[cfg(unix)]
fn cmd_hide(args: Args) -> Result<i32> {
    args.finish()?;
    // Without a board there is no drawer to close.
    if let Ok(mut sock) = UnixStream::connect(paths::board_socket()) {
        writeln!(sock, "{}", json!({ "cmd": "hide" }))?;
    }
    Ok(0)
}

#[cfg(not(unix))]
fn cmd_hide(args: Args) -> Result<i32> {
    args.finish()?;
    bail!("daypress-board drawer is only supported on Linux Wayland");
}

fn cmd_apply(mut args: Args) -> Result<i32> {
    let date = match args.value("--date")? {
        Some(s) => NaiveDate::parse_from_str(&s, "%Y-%m-%d")
            .with_context(|| format!("--date `{s}` is not YYYY-MM-DD"))?,
        None => today(),
    };
    let plate_ovr = args.value("--plate")?;
    let theme_ovr = args.value("--theme")?;
    let show_card = args.flag("--no-card").then_some(false);
    let dry_run = args.flag("--dry-run");
    args.finish()?;

    let desk = Desk::take_turn()?;
    if let Some(name) = &theme_ovr {
        ThemePreset::parse(name, desk.cfg.custom_bg.as_deref())?;
    }
    let opts = ApplyOpts { theme: theme_ovr.as_deref(), show_card, dry_run, ..ApplyOpts::on(date) };
    if let Some(id) = plate_ovr {
        if desk.almanac.get(&id).is_none() {
            bail!("unknown plate `{id}`");
        }
        desk.state.ensure_unflagged(&id)?;
        apply_plate(&desk, &id, &opts, |st| {
            st.record_swap(&id, date);
            st.record_applied(&id, date);
        })?;
        return Ok(0);
    }

    let Some(choice) = desk.state.resolve_plate(&desk.almanac, date, desk.cfg.cycle) else {
        let msg = "no usable unflagged botanical plates found";
        if !dry_run {
            update(|st| {
                st.last_error = Some(msg.into());
                Ok(())
            })?;
        }
        bail!("{msg}");
    };
    let id = choice.plate.id.clone();
    apply_plate(&desk, &id, &opts, |st| st.record_applied(&id, date))?;
    Ok(0)
}

/// Swap the desktop to the next plate for today, or `None` without another one.
fn swap_to_next(desk: &Desk) -> Result<Option<String>> {
    let date = today();
    let Some(id) = desk.state.next_plate(&desk.almanac, date) else { return Ok(None) };
    let swapped = apply_plate(desk, &id, &ApplyOpts::on(date), |st| {
        st.record_swap(&id, date);
        st.record_applied(&id, date);
    });
    swapped.map(|()| Some(id))
}

fn cmd_next(args: Args) -> Result<i32> {
    args.finish()?;
    let desk = Desk::take_turn()?;
    swap_to_next(&desk)?.ok_or_else(|| anyhow!("no alternative unflagged plate to swap to"))?;
    Ok(0)
}

fn cmd_pin(mut args: Args) -> Result<i32> {
    let off = args.flag("--off");
    let id = args.positional();
    args.finish()?;
    if off || id.as_deref() == Some("off") {
        update(|st| {
            st.pinned_plate = None;
            Ok(())
        })?;
        out!("pin released");
        return Ok(0);
    }
    let desk = Desk::take_turn()?;
    if let Some(id) = id {
        if desk.almanac.get(&id).is_none() {
            bail!("unknown plate `{id}`");
        }
        desk.state.ensure_unflagged(&id)?;
        let date = today();
        let opts = ApplyOpts { trust_command: true, ..ApplyOpts::on(date) };
        apply_plate(&desk, &id, &opts, |st| {
            st.pinned_plate = Some(id.clone());
            st.record_applied(&id, date);
        })?;
        return Ok(0);
    }
    let fallback = desk
        .state
        .resolve_plate(&desk.almanac, today(), desk.cfg.cycle)
        .map(|c| c.plate.id.clone());
    let message = update(|st| {
        let target = st
            .current_plate
            .clone()
            .or(fallback)
            .ok_or_else(|| anyhow!("no active plate to pin"))?;
        if st.pinned_plate.as_deref() == Some(target.as_str()) {
            st.pinned_plate = None;
            return Ok(format!("unpinned {target}"));
        }
        st.ensure_unflagged(&target)?;
        st.pinned_plate = Some(target.clone());
        Ok(format!("pinned {target}"))
    })?;
    out!("{message}");
    Ok(0)
}

fn cmd_ban(mut args: Args) -> Result<i32> {
    let reason = args.value("--reason")?.unwrap_or_else(|| "Flagged by user".to_string());
    let id = args.positional();
    args.finish()?;

    let mut desk = Desk::take_turn()?;
    let target = id
        .or_else(|| desk.state.current_plate.clone())
        .ok_or_else(|| anyhow!("specify a plate id or apply one first"))?;
    if desk.almanac.get(&target).is_none() {
        bail!("unknown plate `{target}`");
    }
    // The flag is saved first: it must hold even if the swap below fails.
    let (state, ()) = State::update(|st| {
        st.flagged.insert(target.clone(), reason.clone());
        if st.pinned_plate.as_deref() == Some(target.as_str()) {
            st.pinned_plate = None;
        }
        Ok(())
    })?;
    notify_board_refresh();
    desk.state = state;

    if desk.state.current_plate.as_deref() != Some(target.as_str()) {
        out!("flagged {target} ({reason})");
        return Ok(0);
    }
    match swap_to_next(&desk)
        .with_context(|| format!("flagged {target}, but could not swap away from it"))?
    {
        Some(next) => out!("flagged {target} ({reason}) and swapped to {next}"),
        None => out!("flagged {target} ({reason}); there is no other plate to swap to"),
    }
    Ok(0)
}

fn cmd_unban(mut args: Args) -> Result<i32> {
    let id = args.positional().ok_or_else(|| anyhow!("usage: daypress unban <id>"))?;
    args.finish()?;
    if update(|st| Ok(st.flagged.remove(&id)))?.is_some() {
        out!("cleared flag on {id}");
    } else {
        out!("{id} was not flagged");
    }
    Ok(0)
}

fn parse_slot(raw: &str) -> Result<String> {
    if !is_mm_dd(raw) {
        bail!("`{raw}` is not a day like 12-25 (MM-DD)");
    }
    Ok(raw.to_string())
}

fn cmd_pick(mut args: Args) -> Result<i32> {
    let day = args.value("--day")?;
    let id = args.positional().ok_or_else(|| anyhow!("usage: daypress pick <id> [--day MM-DD]"))?;
    args.finish()?;
    let date = today();
    let slot = day.as_deref().map(parse_slot).transpose()?.unwrap_or_else(|| mm_dd_key(date));

    let desk = Desk::take_turn()?;
    if desk.almanac.get(&id).is_none() {
        bail!("unknown plate `{id}`");
    }
    desk.state.ensure_unflagged(&id)?;
    if slot == mm_dd_key(date) {
        apply_plate(&desk, &id, &ApplyOpts::on(date), |st| {
            st.record_pick(&id, &slot);
            st.pinned_plate = None;
            st.record_applied(&id, date);
        })?;
        return Ok(0);
    }
    update(|st| {
        st.record_pick(&id, &slot);
        Ok(())
    })?;
    out!("scheduled {id} for {slot}");
    Ok(0)
}

fn cmd_unpick(mut args: Args) -> Result<i32> {
    let day = args.positional();
    args.finish()?;
    let slot = day.as_deref().map(parse_slot).transpose()?.unwrap_or_else(|| mm_dd_key(today()));
    let cleared = update(|st| {
        let before = st.swaps.len();
        st.swaps.retain(|date, _| !date.ends_with(&slot));
        Ok(st.day_overrides.remove(&slot).is_some() || st.swaps.len() != before)
    })?;
    if cleared {
        out!("cleared {slot}; `daypress apply` shows its usual plate");
    } else {
        out!("nothing was assigned to {slot}");
    }
    Ok(0)
}

fn cmd_bias(mut args: Args) -> Result<i32> {
    let (Some(cat), Some(weight)) = (args.positional(), args.positional()) else {
        bail!("usage: daypress bias <conifer|fern|fungi|cactus|berry|leaf> <0|1|2>");
    };
    args.finish()?;
    let cat = Category::from_str_ci(&cat).ok_or_else(|| anyhow!("unknown category `{cat}`"))?;
    let w: u8 = weight.parse().context("weight must be 0, 1, or 2")?;
    if w > 2 {
        bail!("weight must be 0, 1, or 2");
    }
    update(|st| {
        st.weights.insert(cat, w);
        Ok(())
    })?;
    out!("weight {} = {w}x", cat.slug());
    if w == 2 {
        out!("(2x counts only on days without a plate of their own)");
    }
    Ok(0)
}

fn apply_look_override(
    desk: &Desk,
    theme: &ThemePreset,
    show_card: bool,
    same_override: bool,
    already_msg: &str,
    set_msg: &str,
    change: impl FnOnce(&mut State),
) -> Result<()> {
    let current = desk.state.current_plate.as_deref().and_then(|id| desk.almanac.get(id));
    let up_to_date = match current {
        Some(plate) => {
            let date = desk
                .state
                .current_date
                .as_deref()
                .and_then(|d| d.parse().ok())
                .unwrap_or_else(today);
            already_shown(desk, plate, date, theme, show_card, true)
        }
        None => desk.state.last_error.is_none(),
    };
    if same_override && up_to_date {
        out!("{already_msg}");
        return Ok(());
    }
    if up_to_date {
        update(|st| {
            change(st);
            Ok(())
        })?;
        out!("{set_msg}");
        return Ok(());
    }
    let shown = theme.name();
    redraw_current(desk, Some(&shown), Some(show_card), change)
}

fn cmd_theme(mut args: Args) -> Result<i32> {
    let raw = args.positional().ok_or_else(|| anyhow!("usage: daypress theme <name|default>"))?;
    args.finish()?;
    let desk = Desk::take_turn()?;
    let chosen = match raw.as_str() {
        "default" => None,
        // Kept by name, so it goes on following the suite.
        name if name.eq_ignore_ascii_case(SUITE_THEME) => Some(SUITE_THEME.to_string()),
        name => Some(ThemePreset::parse(name, desk.cfg.custom_bg.as_deref())?.name()),
    };
    let shown = chosen.clone().unwrap_or_else(|| desk.cfg.theme.clone());
    let theme = ThemePreset::parse(&shown, desk.cfg.custom_bg.as_deref())?;
    let show_card = active_show_card(&desk.cfg, &desk.state, false);
    let same = desk.state.theme_override == chosen;
    apply_look_override(
        &desk,
        &theme,
        show_card,
        same,
        &format!("theme already {shown}"),
        &format!("theme set to {shown}"),
        |st| st.theme_override = chosen,
    )?;
    Ok(0)
}

fn cmd_card(mut args: Args) -> Result<i32> {
    let show = match args.positional().as_deref() {
        Some("on" | "true") => true,
        Some("off" | "false") => false,
        _ => bail!("usage: daypress card <on|off>"),
    };
    args.finish()?;
    let desk = Desk::take_turn()?;
    let theme = active_theme(&desk.cfg, &desk.state, None)?;
    let same = desk.state.show_card_override == Some(show);
    let label = if show { "on" } else { "off" };
    apply_look_override(
        &desk,
        &theme,
        show,
        same,
        &format!("card already {label}"),
        &format!("card set to {label}"),
        |st| st.show_card_override = Some(show),
    )?;
    Ok(0)
}

fn cmd_render(mut args: Args) -> Result<i32> {
    let out_png = args.value("--out")?.map(PathBuf::from);
    let theme_name = args.value("--theme")?;
    let width: Option<u32> = args.number("--width")?;
    let height: Option<u32> = args.number("--height")?;
    let no_card = args.flag("--no-card");
    let no_matte = args.flag("--no-matte");
    let id = args.positional().ok_or_else(|| anyhow!("usage: daypress render <id> --out <png>"))?;
    args.finish()?;

    let (cfg, almanac, state) = load_ctx()?;
    let plate = almanac.get(&id).ok_or_else(|| anyhow!("unknown plate `{id}`"))?;
    let raw_svg = almanac.read_svg(&id)?;
    let (width, height) = (width.unwrap_or(cfg.width), height.unwrap_or(cfg.height));
    let out_png = out_png.ok_or_else(|| anyhow!("--out <png> is required"))?;
    let theme = active_theme(&cfg, &state, theme_name.as_deref())?;
    let date_label = format!("DAYPRESS - NO. {:03}", plate.number);
    let mut opts = options_from_config(&cfg, &theme, width, height, !no_card, Some(&date_label));
    opts.show_matte = cfg.show_matte && !no_matte;
    render::render_to_file(&raw_svg, plate, &opts, &out_png)?;
    out!("rendered {} ({width}x{height}, {}) -> {}", plate.id, theme.name(), out_png.display());
    Ok(0)
}

fn cmd_trace(mut args: Args) -> Result<i32> {
    let mut opts = TraceOptions::default();
    let out_svg = args.value("--out")?.map(PathBuf::from);
    if let Some(raw_preset) = args.value("--preset")? {
        opts.apply_preset(TracePreset::parse(&raw_preset)?);
    }
    if let Some(k) = args.number("--max-k")? {
        opts.max_k = k;
    }
    opts.fixed_k = args.number("--k")?;
    opts.turdsize = args.number("--turdsize")?;
    opts.apply_demat = !args.flag("--no-demat");
    if let Some(v) = args.float("--alphamax")? {
        opts.alphamax = v;
    }
    if let Some(v) = args.float("--opttolerance")? {
        opts.opttolerance = v;
    }
    if let Some(v) = args.number("--min-area")? {
        opts.min_area = Some(v);
    }
    if let Some(v) = args.float("--min-de")? {
        opts.min_de = v;
    }
    if args.flag("--no-overlap") {
        opts.overlap = false;
    }
    let json_out = args.flag("--json");
    let toml_out = args.flag("--toml");
    let src =
        args.positional().ok_or_else(|| anyhow!("usage: daypress trace <raster> --out <svg>"))?;
    args.finish()?;

    let out_svg = out_svg.ok_or_else(|| anyhow!("--out <svg> is required"))?;
    let res = trace_file(Path::new(&src), &opts)?;
    write_atomic(&out_svg, res.svg.as_bytes())?;

    if toml_out {
        out!("bg_hex = \"{}\"\ncolors = [", res.bg_hex);
        for c in &res.colors {
            out!("  {{ slot = \"{}\", hex = \"{}\" }},", c.slot, c.hex);
        }
        out!("]");
    } else if json_out {
        out!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "width": res.width,
                "height": res.height,
                "bg_hex": res.bg_hex,
                "k_selected": res.k_selected,
                "contours": res.contours,
                "svg_bytes": res.svg_bytes,
                "fg_mean_de": res.fg_mean_de,
                "reassigned_to_bg": res.reassigned_to_bg,
                "reassigned_to_fg": res.reassigned_to_fg,
                "colors": res.colors,
            }))?
        );
    } else {
        out!(
            "traced {} ({}x{}) -> {} (k={}, {} contours, {:.1} KB, mean dE {:.2}, bg {})",
            src,
            res.width,
            res.height,
            out_svg.display(),
            res.k_selected,
            res.contours,
            res.svg_bytes as f64 / 1024.0,
            res.fg_mean_de,
            res.bg_hex
        );
    }
    Ok(0)
}

fn cmd_status(mut args: Args) -> Result<i32> {
    let json_out = args.flag("--json");
    args.finish()?;
    if json_out {
        return status_json();
    }
    let (cfg, almanac, state) = load_ctx()?;
    let stock = state.stock(&almanac);
    let loaded = Loaded::read();
    out!("{}", loaded.lamp(Moment::now(&cfg)).tooltip);
    out!(
        "theme: {} | card: {} | plates_dir: {} | flagged: {} | seen: {}/{} | ready: {stock}",
        active_theme(&cfg, &state, None)?.name(),
        active_show_card(&cfg, &state, false),
        almanac.dir.display(),
        state.flagged.len(),
        state.seen.len(),
        almanac.plates.len()
    );
    Ok(0)
}

/// Everything `status` knows, for scripts and the rest of the suite. A setup
/// that can't be read is reported in `errors`, with exit code 1.
fn status_json() -> Result<i32> {
    let loaded = Loaded::read();
    let Loaded { cfg, state, errors, .. } = &loaded;
    let now = Moment::now(cfg);
    let lamp = loaded.lamp(now);
    let almanac = loaded.almanac.as_deref();
    let plate = almanac.and_then(|a| a.get(state.current_plate.as_deref()?));
    let backend = match desk::backend(cfg) {
        WallpaperBackend::Builtin => "builtin",
        _ => "command",
    };
    let status = json!({
        "version": env!("CARGO_PKG_VERSION"),
        "lamp": { "class": lamp.class, "text": lamp.text, "tooltip": lamp.tooltip },
        "plate": plate.map(|p| json!({
            "id": p.id,
            "number": p.number,
            "latin": p.latin,
            "common": p.common,
            "family": p.family,
            "category": p.category.slug(),
        })),
        "date": state.current_date,
        "stale": state.stale_since(now.today, now.late).is_some(),
        "pinned": state.pinned_plate,
        "theme": state.theme_name(cfg),
        "card": active_show_card(cfg, state, false),
        "wallpaper": {
            "backend": backend,
            "daemon": desk::daemon_listening(),
            "image": paths::last_render_png(),
        },
        "plates": {
            "dir": loaded.plates_dir,
            "total": almanac.map(|a| a.plates.len()),
            "ready": almanac.map(|a| state.stock(a)),
            "seen": state.seen.len(),
            "flagged": state.flagged.keys().collect::<Vec<_>>(),
        },
        "last_error": state.last_error,
        "errors": errors,
        "warnings": cfg.warnings,
    });
    out!("{}", serde_json::to_string_pretty(&status)?);
    Ok(i32::from(!errors.is_empty()))
}

fn cmd_list(mut args: Args) -> Result<i32> {
    let cat_filter = match args.value("--cat")? {
        Some(raw) => {
            Some(Category::from_str_ci(&raw).ok_or_else(|| anyhow!("unknown category `{raw}`"))?)
        }
        None => None,
    };
    args.finish()?;
    let (_, almanac, state) = load_ctx()?;
    for p in &almanac.plates {
        if cat_filter.is_some_and(|c| c != p.category) {
            continue;
        }
        let slot = p.day_slot.as_deref().unwrap_or("--");
        let flag = if state.is_flagged(&p.id) { " [FLAGGED]" } else { "" };
        out!(
            "{:03} {:<24} {:<8} {:<10} {} ({}){flag}",
            p.number,
            p.id,
            slot,
            p.category.slug(),
            p.latin,
            p.common
        );
    }
    Ok(0)
}

fn cmd_calendar(mut args: Args) -> Result<i32> {
    let today = today();
    let month = args.number("--month")?.unwrap_or_else(|| today.month());
    args.finish()?;
    if !(1..=12).contains(&month) {
        bail!("month must be 1..12");
    }
    let (_, almanac, state) = load_ctx()?;
    let mt = month_theme(month);
    let pool = almanac.for_month(month);
    out!("{} ({}) - {} plates", mt.name, mt.focus, pool.len());

    let row = |slot: &str, p: &daypress_core::almanac::Plate, note: &str| {
        let flag = if state.is_flagged(&p.id) { " [FLAGGED]" } else { "" };
        out!(
            "  {slot:<5}  {} {:<10} {} - {}{note}{flag}",
            p.category.symbol(),
            p.category.label(),
            p.latin,
            p.common
        );
    };
    // Days with a plate of their own, as `apply` will see them this year.
    let mut placed = Vec::new();
    let days = (1..=31).filter_map(|d| NaiveDate::from_ymd_opt(today.year(), month, d));
    for date in days {
        if let Some(choice) = state.assigned(&almanac, date) {
            use daypress_core::state::SelectionReason as Why;
            let note = match choice.reason {
                Why::Swapped => " (swapped)",
                Why::Override => " (picked)",
                _ => "",
            };
            row(&mm_dd_key(date), choice.plate, note);
            placed.push(choice.plate.id.as_str());
        }
    }
    for p in pool {
        if !placed.contains(&p.id.as_str()) {
            row("pool", p, "");
        }
    }
    Ok(0)
}

fn cmd_stock_check(mut args: Args) -> Result<i32> {
    let min_days: Option<usize> = args.number("--min-days")?;
    args.finish()?;
    let (cfg, almanac, state) = load_ctx()?;
    let min_days = min_days.unwrap_or(cfg.min_stock_days);
    state.stock_check(&almanac, min_days, cfg.cycle).map_err(|reason| anyhow!(reason))?;
    out!("ok: {} plates ready (minimum: {min_days})", state.stock(&almanac));
    Ok(0)
}

fn cmd_doctor(args: Args) -> Result<i32> {
    args.finish()?;
    let loaded = Loaded::read();
    let on_path = |exe: &str| {
        if exe.is_empty() {
            return false;
        }
        let is_exec = |p: &Path| {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                p.is_file()
                    && std::fs::metadata(p).is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
            }
            #[cfg(not(unix))]
            {
                p.is_file()
            }
        };
        if exe.contains('/') {
            return is_exec(Path::new(exe));
        }
        std::env::var_os("PATH")
            .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| is_exec(&dir.join(exe))))
    };
    let cfg = &loaded.cfg;
    let backend = desk::backend(cfg);
    let mut failed = false;
    // `lamproom doctor` reads the first word of each line.
    let mut check = |ok: bool, name: &str, good: &str, bad: &str| {
        failed |= !ok;
        if ok {
            out!("ok   {name}: {good}");
        } else {
            out!("fail {name}: {bad}");
        }
    };

    for e in &loaded.errors {
        check(false, "setup", "", e);
    }
    match &loaded.almanac {
        Some(a) => check(true, "almanac", &format!("{} plates", a.plates.len()), ""),
        None => check(false, "almanac", "", "could not be read"),
    }
    if backend == WallpaperBackend::Builtin {
        #[cfg(target_os = "linux")]
        check(
            wallpaper::daemon_alive(),
            "wallpaper",
            "built-in daemon running",
            "built-in daemon not running; systemctl --user enable --now daypress.service",
        );
        #[cfg(target_os = "windows")]
        check(true, "wallpaper", "native Windows SystemParametersInfoW backend", "");
        #[cfg(target_os = "macos")]
        check(
            on_path("osascript"),
            "wallpaper",
            "native macOS osascript backend",
            "osascript not found",
        );
        #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
        check(false, "wallpaper", "", "no native backend on this platform");
    } else {
        let apply_cmd = desk::env_apply_cmd().unwrap_or_else(|| cfg.apply_cmd.clone());
        let exe = apply_cmd.split_whitespace().next().unwrap_or_default();
        let found = exe == "true" || on_path(exe);
        check(found, "wallpaper", &format!("apply_cmd runs {exe}"), &format!("{exe} not found"));
    }
    if let Some(e) = &loaded.state.last_error {
        check(false, "last apply", "", &e.replace('\n', " "));
    }
    let now = Moment::now(cfg);
    if let Some(shown) = loaded.state.stale_since(now.today, now.late) {
        let bad = format!("still the plate of {shown}; schedule `daypress apply` daily");
        check(false, "today's plate", "", &bad);
    }
    check(render::has_fonts(), "fonts", "found", "none found for the species card");
    let has_board = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("daypress-board")))
        .is_some_and(|p| p.is_file());
    check(has_board, "drawer", "daypress-board installed", "daypress-board not found");
    for w in &cfg.warnings {
        out!("warn config: {w}");
    }
    out!("ok   version: {}", env!("CARGO_PKG_VERSION"));
    out!("info config: {}", paths::config_file().display());
    out!("info state: {}", paths::state_file().display());
    out!("info plates: {}", loaded.plates_dir.display());
    match bar_anchor::compositor() {
        Some(name) => out!("info compositor: {name}"),
        None => out!("info compositor: unknown; the drawer opens centered"),
    }
    if !on_path("potrace") {
        out!("info potrace: not installed (only `daypress trace` needs it)");
    }
    Ok(i32::from(failed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn the_apply_command_reports_failure_and_never_hangs() {
        let png = Path::new("/tmp/it's here.png");
        let wait = Duration::from_secs(5);
        assert!(run_apply_command("test {path} = \"/tmp/it's here.png\"", png, wait).is_ok());
        let err = run_apply_command("exit 3", png, wait).unwrap_err().to_string();
        assert!(err.contains("exit status: 3"), "{err}");
        let started = Instant::now();
        let slow = run_apply_command("sleep 30; true", png, Duration::from_millis(200));
        assert!(slow.unwrap_err().to_string().contains("took over"));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn slots_are_real_days() {
        assert_eq!(parse_slot("12-25").unwrap(), "12-25");
        for bad in ["13-99", "12-5", "--day=12-25"] {
            assert!(parse_slot(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn help_names_every_subcommand() {
        for cmd in [
            "bar",
            "daemon",
            "toggle",
            "show",
            "hide",
            "restart",
            "apply",
            "next",
            "pin",
            "ban",
            "unban",
            "pick",
            "unpick",
            "bias",
            "theme",
            "card",
            "render",
            "trace",
            "status",
            "list",
            "calendar",
            "stock-check",
            "doctor",
        ] {
            assert!(USAGE.contains(&format!("\n  daypress {cmd}")), "{cmd}");
        }
    }
}
