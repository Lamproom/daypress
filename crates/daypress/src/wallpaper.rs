//! Native wallpaper backends: built-in Wayland layer-shell daemon
//! (`daypress daemon`) on Linux, `SystemParametersInfoW` on Windows, and
//! `osascript` (System Events) on macOS.

#[cfg(target_os = "linux")]
use anyhow::Context;
use anyhow::{Result, anyhow};
#[cfg(target_os = "linux")]
use daypress_core::paths;
#[cfg(target_os = "linux")]
use serde_json::{Value, json};
#[cfg(target_os = "linux")]
use std::io::{BufRead, BufReader, Write};
#[cfg(target_os = "linux")]
use std::os::unix::net::UnixStream;
use std::path::Path;
#[cfg(target_os = "linux")]
use std::process::{Command, Stdio};
#[cfg(target_os = "linux")]
use std::time::Duration;

/// Default crossfade duration in milliseconds.
pub const DEFAULT_FADE_MS: u64 = 2000;

/// The exit code of a daemon that found another one running (EX_TEMPFAIL).
/// `packaging/systemd/daypress.service` names it in `RestartPreventExitStatus`.
#[cfg(target_os = "linux")]
pub const ALREADY_RUNNING: i32 = 75;

/// Strips a Windows verbatim prefix (`\\?\UNC\` or `\\?\`) so
/// `SystemParametersInfoW` accepts the path.
#[cfg(any(target_os = "windows", test))]
pub(crate) fn strip_verbatim_prefix(path: &str) -> String {
    if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = path.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        path.to_owned()
    }
}

/// Deterministic stamped wallpaper filename so macOS `WallpaperAgent` sees a
/// fresh path on every plate change.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn macos_stamped_filename(stamp: &str, bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let src = if stamp.is_empty() { bytes } else { stamp.as_bytes() };
    for &b in src {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("wallpaper-{hash:016x}.png")
}

/// Removes older `wallpaper-*.png` siblings in `dir`, keeping `keep`.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn cleanup_old_macos_wallpapers(dir: &Path, keep: &str) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(s) = name.to_str() else { continue };
        if s != keep && s.starts_with("wallpaper-") && s.ends_with(".png") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Applies `png_path` using the platform's native wallpaper backend.
pub fn apply_builtin(png_path: &Path, duration_ms: u64, stamp: &str) -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        apply_via_daemon(png_path, duration_ms, stamp)
    }
    #[cfg(target_os = "windows")]
    {
        let _ = (duration_ms, stamp);
        apply_windows(png_path)
    }
    #[cfg(target_os = "macos")]
    {
        let _ = duration_ms;
        apply_macos(png_path, stamp)
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        let _ = (png_path, duration_ms, stamp);
        Err(anyhow!("no native wallpaper backend on this platform; set `apply_cmd` in config.toml"))
    }
}

#[cfg(target_os = "windows")]
fn apply_windows(png_path: &Path) -> Result<()> {
    use anyhow::Context;
    use std::os::windows::ffi::OsStrExt;

    const SPI_SETDESKWALLPAPER: u32 = 0x0014;
    const SPIF_UPDATEINIFILE: u32 = 0x0001;
    const SPIF_SENDCHANGE: u32 = 0x0002;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn SystemParametersInfoW(
            ui_action: u32,
            ui_param: u32,
            pv_param: *mut u16,
            f_win_ini: u32,
        ) -> i32;
    }

    let abs = std::path::absolute(png_path)
        .with_context(|| format!("resolving {}", png_path.display()))?;
    let clean = strip_verbatim_prefix(&abs.to_string_lossy());
    let mut wide: Vec<u16> = std::ffi::OsStr::new(&clean).encode_wide().collect();
    wide.push(0);
    // SAFETY: `wide` is a valid NUL-terminated UTF-16 path kept alive across the call.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_SETDESKWALLPAPER,
            0,
            wide.as_mut_ptr(),
            SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
        )
    };
    if ok == 0 {
        return Err(anyhow!(
            "SystemParametersInfoW failed for `{clean}`: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn apply_macos(png_path: &Path, stamp: &str) -> Result<()> {
    use anyhow::Context;
    use std::process::Command;

    let abs = std::path::absolute(png_path)
        .with_context(|| format!("resolving {}", png_path.display()))?;
    let dir = abs.parent().ok_or_else(|| anyhow!("wallpaper path has no parent directory"))?;
    let bytes = if stamp.is_empty() {
        std::fs::read(&abs).with_context(|| format!("reading {}", abs.display()))?
    } else {
        Vec::new()
    };
    let name = macos_stamped_filename(stamp, &bytes);
    let stamped = dir.join(&name);
    if abs != stamped {
        std::fs::copy(&abs, &stamped)
            .with_context(|| format!("copying {} to {}", abs.display(), stamped.display()))?;
    }
    let out = Command::new("osascript")
        .args([
            "-e",
            "on run argv",
            "-e",
            "set imgPath to POSIX file (item 1 of argv)",
            "-e",
            "tell application \"System Events\" to tell every desktop to set picture to imgPath",
            "-e",
            "end run",
            "--",
        ])
        .arg(&stamped)
        .output()
        .context("running osascript to set macOS wallpaper")?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(anyhow!("osascript failed ({}): {}", out.status, stderr.trim()));
    }
    cleanup_old_macos_wallpapers(dir, &name);
    Ok(())
}

/// The least time between two frames of a fade on a `w` x `h` output. Every
/// frame blends the whole output on one thread, so one larger than 1440p gets
/// half the frames rather than uneven ones.
#[cfg(any(target_os = "linux", test))]
fn frame_interval(w: u32, h: u32) -> std::time::Duration {
    let large = u64::from(w) * u64::from(h) > 2560 * 1440;
    std::time::Duration::from_millis(if large { 30 } else { 13 })
}

/// Scale-cover `src` RGBA pixels into a `dst_w x dst_h` XRGB8888 (little-endian BGRX) buffer.
#[cfg(any(target_os = "linux", test))]
pub fn scale_cover_bgrx(src: &[u8], src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> Vec<u8> {
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let mut out = vec![0u8; dw * dh * 4];
    if src_w == 0 || src_h == 0 || dw == 0 || dh == 0 {
        return out;
    }
    let sw = src_w as f64;
    let sh = src_h as f64;
    let fw = dst_w as f64;
    let fh = dst_h as f64;
    let scale = (fw / sw).max(fh / sh);
    let vis_w = fw / scale;
    let vis_h = fh / scale;
    let off_x = (sw - vis_w) * 0.5;
    let off_y = (sh - vis_h) * 0.5;
    let max_x = (src_w - 1) as i32;
    let max_y = (src_h - 1) as i32;

    // Precompute horizontal sample indices and weights once.
    let mut xs = Vec::with_capacity(dw);
    for x in 0..dw {
        let sx = (off_x + (x as f64 + 0.5) / scale - 0.5).clamp(0.0, max_x as f64);
        let x0 = sx.floor() as i32;
        let x1 = (x0 + 1).min(max_x);
        let tx = (sx - x0 as f64) as f32;
        xs.push((x0 as usize, x1 as usize, tx));
    }

    for y in 0..dh {
        let sy = (off_y + (y as f64 + 0.5) / scale - 0.5).clamp(0.0, max_y as f64);
        let y0 = sy.floor() as i32;
        let y1 = (y0 + 1).min(max_y);
        let ty = (sy - y0 as f64) as f32;
        let ity = 1.0 - ty;
        let row0 = y0 as usize * src_w as usize * 4;
        let row1 = y1 as usize * src_w as usize * 4;
        let dst_row = y * dw * 4;

        for (x, &(x0, x1, tx)) in xs.iter().enumerate() {
            let itx = 1.0 - tx;
            let i00 = row0 + x0 * 4;
            let i10 = row0 + x1 * 4;
            let i01 = row1 + x0 * 4;
            let i11 = row1 + x1 * 4;
            let w00 = itx * ity;
            let w10 = tx * ity;
            let w01 = itx * ty;
            let w11 = tx * ty;

            let r = src[i00] as f32 * w00
                + src[i10] as f32 * w10
                + src[i01] as f32 * w01
                + src[i11] as f32 * w11;
            let g = src[i00 + 1] as f32 * w00
                + src[i10 + 1] as f32 * w10
                + src[i01 + 1] as f32 * w01
                + src[i11 + 1] as f32 * w11;
            let b = src[i00 + 2] as f32 * w00
                + src[i10 + 2] as f32 * w10
                + src[i01 + 2] as f32 * w01
                + src[i11 + 2] as f32 * w11;

            let di = dst_row + x * 4;
            out[di] = b.round().clamp(0.0, 255.0) as u8;
            out[di + 1] = g.round().clamp(0.0, 255.0) as u8;
            out[di + 2] = r.round().clamp(0.0, 255.0) as u8;
            out[di + 3] = 255;
        }
    }
    out
}

/// Blend `prev` -> `curr` BGRX buffers at `alpha_q8` (0..=256) into `dst`.
#[cfg(any(target_os = "linux", test))]
pub fn blend_bgrx(prev: &[u8], curr: &[u8], dst: &mut [u8], alpha_q8: u32) {
    let a = alpha_q8.min(256);
    if a >= 256 {
        let len = dst.len().min(curr.len());
        dst[..len].copy_from_slice(&curr[..len]);
        return;
    }
    if a == 0 {
        let len = dst.len().min(prev.len());
        dst[..len].copy_from_slice(&prev[..len]);
        return;
    }
    let inv = 256 - a;
    for ((d, &p), &c) in dst.iter_mut().zip(prev.iter()).zip(curr.iter()) {
        *d = ((u32::from(p) * inv + u32::from(c) * a + 128) >> 8) as u8;
    }
}

/// Smoothstep easing on `t` in `0.0..=1.0`.
#[cfg(target_os = "linux")]
pub fn smoothstep(t: f32) -> f32 {
    let c = t.clamp(0.0, 1.0);
    c * c * (3.0 - 2.0 * c)
}

/// Send one JSON request line to `daypress daemon` and return the decoded reply.
#[cfg(target_os = "linux")]
pub fn request(msg: &Value, timeout: Duration) -> Result<Value> {
    let mut sock = UnixStream::connect(paths::daemon_socket())
        .with_context(|| format!("connecting to {}", paths::daemon_socket().display()))?;
    sock.set_read_timeout(Some(timeout))?;
    sock.set_write_timeout(Some(timeout))?;
    let mut line = serde_json::to_string(msg)?;
    line.push('\n');
    sock.write_all(line.as_bytes())?;
    let mut reply = String::new();
    BufReader::new(sock).read_line(&mut reply)?;
    serde_json::from_str(&reply).with_context(|| format!("invalid daemon reply: {reply:?}"))
}

/// Check whether `daypress daemon` answers `ping`.
#[cfg(target_os = "linux")]
pub fn daemon_alive() -> bool {
    request(&json!({ "cmd": "ping" }), Duration::from_millis(500))
        .is_ok_and(|v| v["ok"].as_bool() == Some(true))
}

/// What the daemon says it has on the desktop: the stamp of the last image it
/// was given. `None` without a daemon, or from one too old to say.
#[cfg(target_os = "linux")]
pub fn shown_stamp() -> Option<String> {
    let status = request(&json!({ "cmd": "status" }), Duration::from_secs(2)).ok()?;
    status["stamp"].as_str().map(str::to_owned)
}

#[cfg(not(target_os = "linux"))]
pub fn shown_stamp() -> Option<String> {
    None
}

/// A connection the daemon keeps open for as long as it lives, so its end is
/// an event rather than something to poll for. `None` without a daemon, or
/// from one too old to know the request.
#[cfg(target_os = "linux")]
pub fn watch_daemon() -> Option<UnixStream> {
    let mut sock = UnixStream::connect(paths::daemon_socket()).ok()?;
    sock.set_read_timeout(Some(Duration::from_millis(500))).ok()?;
    sock.write_all(b"{\"cmd\":\"watch\"}\n").ok()?;
    let mut reply = String::new();
    BufReader::new(&sock).read_line(&mut reply).ok()?;
    let reply: Value = serde_json::from_str(&reply).ok()?;
    (reply["ok"].as_bool() == Some(true)).then_some(sock)
}

#[cfg(target_os = "linux")]
fn systemctl(args: &[&str]) -> bool {
    Command::new("systemctl")
        .arg("--user")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Replace the running daemon, through its unit when systemd runs it.
#[cfg(target_os = "linux")]
pub fn restart_daemon() -> Result<()> {
    if !paths::is_isolated() && systemctl(&["is-active", "--quiet", "daypress.service"]) {
        if !systemctl(&["restart", "daypress.service"]) {
            return Err(anyhow!("systemctl --user restart daypress.service failed"));
        }
        return wait_for_daemon();
    }
    if daemon_alive() {
        let _ = request(&json!({ "cmd": "quit" }), Duration::from_secs(3));
        let gone = (0..60).any(|_| {
            std::thread::sleep(Duration::from_millis(50));
            !daypress_core::desk::daemon_listening()
        });
        if !gone {
            return Err(anyhow!("the running daemon did not quit"));
        }
    }
    ensure_daemon()
}

#[cfg(not(target_os = "linux"))]
pub fn restart_daemon() -> Result<()> {
    Err(anyhow!("daypress daemon is only supported on Linux Wayland"))
}

#[cfg(target_os = "linux")]
fn wait_for_daemon() -> Result<()> {
    for _ in 0..60 {
        if daemon_alive() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err(anyhow!("daypress daemon did not answer on {}", paths::daemon_socket().display()))
}

/// Start `daypress daemon` when not running (preferring `daypress.service`
/// outside isolated test runs), and wait until its socket answers.
#[cfg(target_os = "linux")]
pub fn ensure_daemon() -> Result<()> {
    if daemon_alive() {
        return Ok(());
    }
    let started_unit = !paths::is_isolated() && systemctl(&["start", "daypress.service"]);
    if !started_unit {
        use std::os::unix::process::CommandExt;
        let exe = std::env::current_exe().unwrap_or_else(|_| "daypress".into());
        // Spawn in a transient systemd user unit so callers running inside a
        // KillMode=control-group unit (such as Switchyard tasks) do not tear
        // down the wallpaper daemon when the apply command exits.
        let started_transient = !paths::is_isolated() && {
            let mut cmd = Command::new("systemd-run");
            cmd.args(["--user", "--collect", "--unit=daypress-daemon"]);
            for key in [
                "WAYLAND_DISPLAY",
                "XDG_RUNTIME_DIR",
                "XDG_CONFIG_HOME",
                "XDG_CACHE_HOME",
                "XDG_DATA_HOME",
                "XDG_STATE_HOME",
            ] {
                if let Some(val) = std::env::var_os(key) {
                    let mut arg = std::ffi::OsString::from("--setenv=");
                    arg.push(key);
                    arg.push("=");
                    arg.push(val);
                    cmd.arg(arg);
                }
            }
            cmd.arg("--")
                .arg(&exe)
                .arg("daemon")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        };
        if !started_transient {
            Command::new(exe)
                .arg("daemon")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .process_group(0)
                .spawn()
                .context("spawning daypress daemon")?;
        }
    }
    wait_for_daemon()
}

/// Apply `png_path` via the built-in daemon, starting it if needed. `stamp`
/// says what the image was drawn from, for [`shown_stamp`].
#[cfg(target_os = "linux")]
pub fn apply_via_daemon(png_path: &Path, duration_ms: u64, stamp: &str) -> Result<()> {
    ensure_daemon()?;
    let reply = request(
        &json!({
            "cmd": "apply",
            "path": png_path.to_string_lossy(),
            "duration_ms": duration_ms,
            "stamp": stamp,
        }),
        Duration::from_secs(15),
    )?;
    if reply["ok"].as_bool() == Some(true) {
        Ok(())
    } else {
        let msg = reply["error"].as_str().unwrap_or("unknown daemon error");
        Err(anyhow!("daypress daemon apply failed: {msg}"))
    }
}

#[cfg(target_os = "linux")]
pub fn run_daemon() -> Result<i32> {
    linux::run()
}

#[cfg(not(target_os = "linux"))]
pub fn run_daemon() -> Result<i32> {
    Err(anyhow!("daypress daemon is only supported on Linux Wayland"))
}

#[cfg(target_os = "linux")]
mod linux {
    use super::{blend_bgrx, frame_interval, scale_cover_bgrx, smoothstep};
    use anyhow::{Context, Result, anyhow};
    use daypress_core::fsutil::FileLock;
    use daypress_core::paths;
    use image::RgbaImage;
    use serde_json::{Value, json};
    use smithay_client_toolkit::{
        compositor::{CompositorHandler, CompositorState, FrameCallbackData},
        delegate_registry,
        output::{OutputHandler, OutputState},
        reexports::{
            calloop::{
                EventLoop,
                channel::{self, Event as ChannelEvent},
            },
            calloop_wayland_source::WaylandSource,
        },
        registry::{ProvidesRegistryState, RegistryState},
        registry_handlers,
        shell::{
            WaylandSurface,
            wlr_layer::{
                Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
                LayerSurfaceConfigure,
            },
        },
        shm::{Shm, ShmHandler, slot::SlotPool},
    };
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use wayland_client::{
        Connection, QueueHandle,
        globals::registry_queue_init,
        protocol::{wl_output, wl_shm, wl_surface},
    };

    enum Cmd {
        Apply {
            path: PathBuf,
            stamp: String,
            duration_ms: u64,
            reply: std::sync::mpsc::Sender<Result<()>>,
        },
        Status {
            reply: std::sync::mpsc::Sender<Value>,
        },
        Quit {
            reply: std::sync::mpsc::Sender<()>,
        },
    }

    struct OutputSurface {
        output: wl_output::WlOutput,
        layer: LayerSurface,
        pool: Option<SlotPool>,
        logical: (u32, u32),
        scale: i32,
        configured: bool,
        prev_scaled: Option<Vec<u8>>,
        curr_scaled: Option<Vec<u8>>,
        fade_start: Option<Instant>,
        fade_dur: Duration,
        frame_pending: bool,
        needs_draw: bool,
        last_path: Option<PathBuf>,
        last_frame: Option<Instant>,
    }

    impl OutputSurface {
        fn phys_size(&self) -> (u32, u32) {
            let s = self.scale.max(1) as u32;
            (self.logical.0.saturating_mul(s), self.logical.1.saturating_mul(s))
        }

        fn ensure_pool(&mut self, shm: &Shm) -> Result<&mut SlotPool> {
            let (pw, ph) = self.phys_size();
            let needed = (pw as usize).saturating_mul(ph as usize).saturating_mul(4).max(4096);
            if self.pool.is_none() {
                self.pool = Some(SlotPool::new(needed * 2, shm)?);
            }
            Ok(self.pool.as_mut().expect("pool initialized"))
        }

        fn set_image(&mut self, img: &RgbaImage, path: &Path, duration: Duration, now: Instant) {
            let (pw, ph) = self.phys_size();
            if pw == 0 || ph == 0 {
                return;
            }
            let next = scale_cover_bgrx(img.as_raw(), img.width(), img.height(), pw, ph);
            if duration.is_zero() || self.curr_scaled.is_none() {
                self.prev_scaled = None;
                self.curr_scaled = Some(next);
                self.fade_start = None;
                self.fade_dur = Duration::ZERO;
            } else {
                // If a fade was mid-flight, freeze the current blended look as prev.
                let start_buf = if let (Some(prev), Some(curr), Some(t0)) =
                    (&self.prev_scaled, &self.curr_scaled, self.fade_start)
                {
                    let elapsed = now.saturating_duration_since(t0).as_secs_f32();
                    let frac = smoothstep(elapsed / self.fade_dur.as_secs_f32().max(0.001));
                    let a = (frac * 256.0).round() as u32;
                    let mut mid = vec![0u8; curr.len()];
                    blend_bgrx(prev, curr, &mut mid, a);
                    mid
                } else {
                    self.curr_scaled.take().unwrap_or_default()
                };
                self.prev_scaled = Some(start_buf);
                self.curr_scaled = Some(next);
                self.fade_start = Some(now);
                self.fade_dur = duration;
            }
            self.last_path = Some(path.to_path_buf());
            self.needs_draw = true;
        }

        /// Whether a fade's next frame is not due yet.
        fn too_soon(&self, now: Instant) -> bool {
            let (w, h) = self.phys_size();
            self.fade_start.is_some()
                && self
                    .last_frame
                    .is_some_and(|t| now.saturating_duration_since(t) < frame_interval(w, h))
        }

        /// Ask for the next frame without drawing this one.
        fn skip_frame(&mut self, qh: &QueueHandle<App>) {
            let surface = self.layer.wl_surface();
            surface.frame(qh, FrameCallbackData(surface.clone()));
            self.frame_pending = true;
            surface.commit();
        }

        fn draw(&mut self, shm: &Shm, qh: &QueueHandle<App>, now: Instant) -> Result<()> {
            if !self.configured {
                return Ok(());
            }
            let (pw, ph) = self.phys_size();
            if pw == 0 || ph == 0 {
                return Ok(());
            }
            let Some(curr) = self.curr_scaled.as_ref() else {
                return Ok(());
            };
            let stride = (pw * 4) as i32;
            let expected = (pw as usize) * (ph as usize) * 4;
            if curr.len() != expected {
                return Ok(());
            }

            let alpha_q8 = match (self.prev_scaled.as_ref(), self.fade_start) {
                (Some(_), Some(t0)) if !self.fade_dur.is_zero() => {
                    let elapsed = now.saturating_duration_since(t0).as_secs_f32();
                    let frac = (elapsed / self.fade_dur.as_secs_f32()).clamp(0.0, 1.0);
                    (smoothstep(frac) * 256.0).round() as u32
                }
                _ => 256,
            };

            self.ensure_pool(shm)?;
            let prev_opt = self.prev_scaled.as_ref();
            let curr_ref = self.curr_scaled.as_ref().expect("curr exists");
            let pool = self.pool.as_mut().expect("pool initialized");
            let (buf, canvas) =
                pool.create_buffer(pw as i32, ph as i32, stride, wl_shm::Format::Xrgb8888)?;
            if let Some(prev) = prev_opt
                && alpha_q8 < 256
                && prev.len() == expected
            {
                blend_bgrx(prev, curr_ref, &mut canvas[..expected], alpha_q8);
            } else {
                canvas[..expected].copy_from_slice(curr_ref);
            }

            let surface = self.layer.wl_surface();
            surface.set_buffer_scale(self.scale.max(1));
            buf.attach_to(surface).map_err(|e| anyhow!("attaching shm buffer: {e}"))?;
            surface.damage_buffer(0, 0, pw as i32, ph as i32);

            if alpha_q8 < 256 {
                surface.frame(qh, FrameCallbackData(surface.clone()));
                self.frame_pending = true;
            } else {
                self.prev_scaled = None;
                self.fade_start = None;
                self.frame_pending = false;
            }
            self.needs_draw = false;
            self.last_frame = Some(now);
            surface.commit();
            Ok(())
        }
    }

    struct App {
        registry: RegistryState,
        outputs_state: OutputState,
        compositor: CompositorState,
        layer_shell: LayerShell,
        shm: Shm,
        outs: Vec<OutputSurface>,
        /// The image on the desktop, and what it was drawn from.
        current_path: Option<PathBuf>,
        stamp: String,
        /// The image decoded, only while an output still needs it scaled.
        decoded: Option<Arc<RgbaImage>>,
        /// Whether pixels were allocated since the last [`App::tidy`].
        untidy: bool,
        should_quit: bool,
    }

    impl App {
        fn add_output(&mut self, output: wl_output::WlOutput, qh: &QueueHandle<Self>) {
            if self.outs.iter().any(|o| o.output == output) {
                return;
            }
            let info = self.outputs_state.info(&output);
            let scale = info.as_ref().map_or(1, |i| i.scale_factor.max(1));
            let logical = info
                .as_ref()
                .and_then(|i| i.logical_size)
                .map_or((0, 0), |(w, h)| (w.max(0) as u32, h.max(0) as u32));
            let surface = self.compositor.create_surface(qh);
            let layer = self.layer_shell.create_layer_surface(
                qh,
                surface,
                Layer::Background,
                Some("daypress-wallpaper"),
                Some(&output),
            );
            layer.set_anchor(Anchor::all());
            layer.set_exclusive_zone(-1);
            layer.set_keyboard_interactivity(KeyboardInteractivity::None);
            layer.set_size(0, 0);
            layer.commit();
            self.outs.push(OutputSurface {
                output,
                layer,
                pool: None,
                logical,
                scale,
                configured: false,
                prev_scaled: None,
                curr_scaled: None,
                fade_start: None,
                fade_dur: Duration::ZERO,
                frame_pending: false,
                needs_draw: false,
                last_path: None,
                last_frame: None,
            });
        }

        fn remove_output(&mut self, output: &wl_output::WlOutput) {
            self.outs.retain(|o| &o.output != output);
        }

        fn apply_image(
            &mut self,
            path: PathBuf,
            stamp: String,
            duration: Duration,
            qh: &QueueHandle<Self>,
        ) -> Result<()> {
            let img = decode(&path)?;
            let now = Instant::now();
            self.current_path = Some(path.clone());
            self.stamp = stamp;
            self.decoded = Some(img.clone());
            self.untidy = true;
            for out in &mut self.outs {
                out.set_image(&img, &path, duration, now);
                if out.configured && !out.frame_pending {
                    let _ = out.draw(&self.shm, qh, now);
                }
            }
            Ok(())
        }

        /// The image on the desktop, decoded again when it was let go.
        fn current_image(&mut self) -> Option<(PathBuf, Arc<RgbaImage>)> {
            let path = self.current_path.clone()?;
            if self.decoded.is_none() {
                match decode(&path) {
                    Ok(img) => self.decoded = Some(img),
                    Err(e) => {
                        eprintln!("daypress daemon: {e:#}");
                        return None;
                    }
                }
            }
            self.untidy = true;
            self.decoded.clone().map(|img| (path, img))
        }

        /// Scale the image to an output whose size changed, without a fade.
        fn refit(&mut self, idx: usize, qh: &QueueHandle<Self>) {
            let Some((path, img)) = self.current_image() else { return };
            let now = Instant::now();
            let out = &mut self.outs[idx];
            out.set_image(&img, &path, Duration::ZERO, now);
            if out.configured && !out.frame_pending {
                let _ = out.draw(&self.shm, qh, now);
            }
        }

        /// Once every output shows the image, let the decoded copy go and give
        /// the freed frames back: glibc would keep them for the next fade,
        /// which is a day away.
        fn tidy(&mut self) {
            let busy = |o: &OutputSurface| {
                !o.configured || o.curr_scaled.is_none() || o.fade_start.is_some()
            };
            if !self.untidy || self.outs.iter().any(busy) {
                return;
            }
            self.untidy = false;
            self.decoded = None;
            #[cfg(target_env = "gnu")]
            // SAFETY: malloc_trim only returns free heap memory to the system.
            unsafe {
                libc::malloc_trim(0);
            }
        }
    }

    fn decode(path: &Path) -> Result<Arc<RgbaImage>> {
        let img = image::open(path).with_context(|| format!("decoding {}", path.display()))?;
        Ok(Arc::new(img.into_rgba8()))
    }

    impl CompositorHandler for App {
        fn scale_factor_changed(
            &mut self,
            _: &Connection,
            qh: &QueueHandle<Self>,
            surface: &wl_surface::WlSurface,
            new_factor: i32,
        ) {
            let Some(idx) = self.outs.iter().position(|o| o.layer.wl_surface() == surface) else {
                return;
            };
            let out = &mut self.outs[idx];
            let s = new_factor.max(1);
            if out.scale != s {
                out.scale = s;
                out.pool = None;
                self.refit(idx, qh);
            }
        }

        fn transform_changed(
            &mut self,
            _: &Connection,
            _: &QueueHandle<Self>,
            _: &wl_surface::WlSurface,
            _: wl_output::Transform,
        ) {
        }

        fn frame(
            &mut self,
            _: &Connection,
            qh: &QueueHandle<Self>,
            surface: &wl_surface::WlSurface,
            _: u32,
        ) {
            let Some(out) = self.outs.iter_mut().find(|o| o.layer.wl_surface() == surface) else {
                return;
            };
            out.frame_pending = false;
            let now = Instant::now();
            if out.too_soon(now) {
                out.skip_frame(qh);
            } else if out.fade_start.is_some() || out.needs_draw {
                let _ = out.draw(&self.shm, qh, now);
            }
        }

        fn surface_enter(
            &mut self,
            _: &Connection,
            _: &QueueHandle<Self>,
            _: &wl_surface::WlSurface,
            _: &wl_output::WlOutput,
        ) {
        }

        fn surface_leave(
            &mut self,
            _: &Connection,
            _: &QueueHandle<Self>,
            _: &wl_surface::WlSurface,
            _: &wl_output::WlOutput,
        ) {
        }
    }

    impl OutputHandler for App {
        fn output_state(&mut self) -> &mut OutputState {
            &mut self.outputs_state
        }

        fn new_output(
            &mut self,
            _: &Connection,
            qh: &QueueHandle<Self>,
            output: wl_output::WlOutput,
        ) {
            self.add_output(output, qh);
        }

        fn update_output(
            &mut self,
            _: &Connection,
            qh: &QueueHandle<Self>,
            output: wl_output::WlOutput,
        ) {
            let info = self.outputs_state.info(&output);
            let Some(idx) = self.outs.iter().position(|o| o.output == output) else {
                return;
            };
            if let Some(i) = info {
                let out = &mut self.outs[idx];
                let new_scale = i.scale_factor.max(1);
                if new_scale != out.scale {
                    out.scale = new_scale;
                    out.pool = None;
                    self.refit(idx, qh);
                }
            }
        }

        fn output_destroyed(
            &mut self,
            _: &Connection,
            _: &QueueHandle<Self>,
            output: wl_output::WlOutput,
        ) {
            self.remove_output(&output);
        }
    }

    impl LayerShellHandler for App {
        fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
            self.outs.retain(|o| &o.layer != layer);
        }

        fn configure(
            &mut self,
            _: &Connection,
            qh: &QueueHandle<Self>,
            layer: &LayerSurface,
            configure: LayerSurfaceConfigure,
            _: u32,
        ) {
            let Some(idx) = self.outs.iter().position(|o| &o.layer == layer) else {
                return;
            };
            let out = &mut self.outs[idx];
            let (w, h) = configure.new_size;
            let resized = w > 0 && h > 0 && (w, h) != out.logical;
            if w > 0 && h > 0 {
                out.logical = (w, h);
            }
            if resized {
                out.pool = None;
            }
            out.configured = true;
            if resized || out.curr_scaled.is_none() || out.last_path != self.current_path {
                self.refit(idx, qh);
            } else if !out.frame_pending {
                let _ = out.draw(&self.shm, qh, Instant::now());
            }
        }
    }

    impl ShmHandler for App {
        fn shm_state(&mut self) -> &mut Shm {
            &mut self.shm
        }
    }

    impl ProvidesRegistryState for App {
        fn registry(&mut self) -> &mut RegistryState {
            &mut self.registry
        }
        registry_handlers![OutputState];
    }

    delegate_registry!(App);
    smithay_client_toolkit::delegate_dispatch2!(App);

    fn spawn_socket_server(sock_path: PathBuf, tx: channel::Sender<Cmd>) -> Result<()> {
        if let Some(parent) = sock_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let _ = std::fs::remove_file(&sock_path);
        let listener = UnixListener::bind(&sock_path)
            .with_context(|| format!("binding {}", sock_path.display()))?;
        std::thread::Builder::new().name("daypress-sock".into()).spawn(move || {
            for stream in listener.incoming() {
                let stream = match stream {
                    Ok(s) => s,
                    Err(e) => {
                        eprintln!("daypress daemon: accept failed: {e}");
                        std::thread::sleep(Duration::from_millis(50));
                        continue;
                    }
                };
                let tx = tx.clone();
                std::thread::spawn(move || {
                    handle_client(stream, tx);
                });
            }
        })?;
        Ok(())
    }

    fn handle_client(mut stream: UnixStream, tx: channel::Sender<Cmd>) {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
        let Ok(cloned) = stream.try_clone() else { return };
        let mut line = String::new();
        if BufReader::new(cloned).read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        let parsed: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(e) => {
                let _ = writeln!(stream, "{}", json!({ "ok": false, "error": e.to_string() }));
                return;
            }
        };
        let reply = match parsed["cmd"].as_str() {
            Some("ping") => json!({ "ok": true }),
            Some("watch") => {
                // Held open until the client leaves or this process ends.
                let _ = writeln!(stream, "{}", json!({ "ok": true }));
                let _ = stream.set_read_timeout(None);
                let _ = std::io::copy(&mut stream, &mut std::io::sink());
                return;
            }
            Some("status") => {
                let (rtx, rrx) = std::sync::mpsc::channel();
                if tx.send(Cmd::Status { reply: rtx }).is_ok() {
                    rrx.recv_timeout(Duration::from_secs(5))
                        .unwrap_or_else(|_| json!({ "ok": false, "error": "timeout" }))
                } else {
                    json!({ "ok": false, "error": "daemon stopped" })
                }
            }
            Some("apply") => {
                let Some(path) = parsed["path"].as_str().map(PathBuf::from) else {
                    let _ = writeln!(stream, "{}", json!({ "ok": false, "error": "missing path" }));
                    return;
                };
                let duration_ms = parsed["duration_ms"].as_u64().unwrap_or(super::DEFAULT_FADE_MS);
                let stamp = parsed["stamp"].as_str().unwrap_or_default().to_string();
                let (rtx, rrx) = std::sync::mpsc::channel();
                if tx.send(Cmd::Apply { path, stamp, duration_ms, reply: rtx }).is_ok() {
                    match rrx.recv_timeout(Duration::from_secs(15)) {
                        Ok(Ok(())) => json!({ "ok": true }),
                        Ok(Err(e)) => json!({ "ok": false, "error": format!("{e:#}") }),
                        Err(_) => json!({ "ok": false, "error": "timeout" }),
                    }
                } else {
                    json!({ "ok": false, "error": "daemon stopped" })
                }
            }
            Some("quit") => {
                let (rtx, rrx) = std::sync::mpsc::channel();
                let _ = tx.send(Cmd::Quit { reply: rtx });
                let _ = rrx.recv_timeout(Duration::from_secs(2));
                json!({ "ok": true })
            }
            other => json!({ "ok": false, "error": format!("unknown cmd {other:?}") }),
        };
        let _ = writeln!(stream, "{reply}");
    }

    pub fn run() -> Result<i32> {
        let _lock = match FileLock::try_acquire(&paths::daemon_lock()) {
            Ok(Some(lock)) => lock,
            Ok(None) => {
                eprintln!("daypress daemon: another one is already running");
                return Ok(super::ALREADY_RUNNING);
            }
            Err(e) => return Err(e),
        };
        let sock_path = paths::daemon_socket();
        let conn = Connection::connect_to_env().context("connecting to Wayland display")?;
        let (globals, mut event_queue) = registry_queue_init::<App>(&conn)?;
        let qh = event_queue.handle();

        let compositor =
            CompositorState::bind(&globals, &qh).context("compositor missing wl_compositor")?;
        let layer_shell =
            LayerShell::bind(&globals, &qh).context("compositor missing zwlr_layer_shell_v1")?;
        let shm = Shm::bind(&globals, &qh).context("compositor missing wl_shm")?;
        let outputs_state = OutputState::new(&globals, &qh);
        let registry = RegistryState::new(&globals);

        let mut app = App {
            registry,
            outputs_state,
            compositor,
            layer_shell,
            shm,
            outs: Vec::new(),
            current_path: None,
            stamp: String::new(),
            decoded: None,
            untidy: false,
            should_quit: false,
        };

        event_queue.roundtrip(&mut app).context("initial Wayland output roundtrip")?;
        for output in app.outputs_state.outputs() {
            app.add_output(output, &qh);
        }

        let last_png = paths::last_render_png();
        let last_stamp = std::fs::read_to_string(paths::last_render_stamp()).unwrap_or_default();
        if last_png.is_file()
            && let Err(e) = app.apply_image(last_png, last_stamp, Duration::ZERO, &qh)
        {
            eprintln!("daypress daemon: initial image failed: {e:#}");
        }

        let (tx, rx) = channel::channel::<Cmd>();
        spawn_socket_server(sock_path.clone(), tx)?;

        let mut event_loop: EventLoop<'_, App> = EventLoop::try_new()?;
        let loop_handle = event_loop.handle();
        WaylandSource::new(conn.clone(), event_queue)
            .insert(loop_handle.clone())
            .map_err(|e| anyhow!("inserting Wayland source: {e}"))?;
        loop_handle
            .insert_source(rx, move |event, _, state| {
                if let ChannelEvent::Msg(cmd) = event {
                    match cmd {
                        Cmd::Apply { path, stamp, duration_ms, reply } => {
                            let res = state.apply_image(
                                path,
                                stamp,
                                Duration::from_millis(duration_ms.min(10_000)),
                                &qh,
                            );
                            let _ = reply.send(res);
                        }
                        Cmd::Status { reply } => {
                            let outputs: Vec<Value> = state
                                .outs
                                .iter()
                                .map(|o| {
                                    json!({
                                        "width": o.logical.0,
                                        "height": o.logical.1,
                                        "scale": o.scale,
                                        "configured": o.configured,
                                        "fading": o.fade_start.is_some(),
                                    })
                                })
                                .collect();
                            let _ = reply.send(json!({
                                "ok": true,
                                "outputs": outputs,
                                "image": state.current_path.as_ref().map(|p| p.display().to_string()),
                                "stamp": state.stamp,
                            }));
                        }
                        Cmd::Quit { reply } => {
                            state.should_quit = true;
                            let _ = reply.send(());
                        }
                    }
                }
            })
            .map_err(|e| anyhow!("inserting command channel: {e}"))?;

        while !app.should_quit {
            app.tidy();
            event_loop.dispatch(None, &mut app)?;
            let _ = conn.flush();
        }
        let _ = std::fs::remove_file(&sock_path);
        Ok(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scale_cover_preserves_solid_color_and_output_size() {
        // 4x2 solid red RGBA image -> 2x4 BGRX output.
        let src: Vec<u8> = [200u8, 50, 25, 255].repeat(8);
        let out = scale_cover_bgrx(&src, 4, 2, 2, 4);
        assert_eq!(out.len(), 2 * 4 * 4);
        for px in out.as_chunks::<4>().0 {
            assert_eq!(*px, [25, 50, 200, 255]);
        }
    }

    #[test]
    fn blend_interpolates_endpoints_and_midpoint() {
        let prev = [0u8, 0, 0, 255];
        let curr = [200u8, 100, 50, 255];
        let mut dst = [0u8; 4];

        blend_bgrx(&prev, &curr, &mut dst, 0);
        assert_eq!(dst, prev);

        blend_bgrx(&prev, &curr, &mut dst, 128);
        assert_eq!(dst, [100, 50, 25, 255]);

        blend_bgrx(&prev, &curr, &mut dst, 256);
        assert_eq!(dst, curr);
    }

    #[test]
    fn large_outputs_fade_at_half_the_rate() {
        assert!(
            frame_interval(2560, 1440) < std::time::Duration::from_millis(16),
            "every frame at 60 Hz"
        );
        let uhd = frame_interval(3840, 2160);
        assert!(
            uhd > std::time::Duration::from_millis(17)
                && uhd < std::time::Duration::from_millis(33)
        );
    }

    #[test]
    fn strips_windows_verbatim_prefixes() {
        assert_eq!(strip_verbatim_prefix(r"\\?\C:\Users\n\bg.png"), r"C:\Users\n\bg.png");
        assert_eq!(strip_verbatim_prefix(r"\\?\UNC\server\share\bg.png"), r"\\server\share\bg.png");
        assert_eq!(strip_verbatim_prefix(r"C:\bg.png"), r"C:\bg.png");
    }

    #[test]
    fn macos_stamped_names_and_cleanup() {
        let a = macos_stamped_filename("stamp-a", b"");
        let b = macos_stamped_filename("stamp-b", b"");
        assert!(a.starts_with("wallpaper-") && a.ends_with(".png"));
        assert_ne!(a, b);
        assert_eq!(a, macos_stamped_filename("stamp-a", b""));
        let dir = std::env::temp_dir().join(format!("daypress-macos-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(&a), b"old").unwrap();
        std::fs::write(dir.join(&b), b"new").unwrap();
        std::fs::write(dir.join("other.png"), b"keep").unwrap();
        cleanup_old_macos_wallpapers(&dir, &b);
        assert!(!dir.join(&a).exists());
        assert!(dir.join(&b).exists());
        assert!(dir.join("other.png").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
