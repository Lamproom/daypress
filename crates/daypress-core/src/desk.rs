//! How plates reach the desktop here: through the built-in daemon or a command.

use crate::config::{Config, WallpaperBackend};
use crate::paths;

/// Whether something accepts connections on the wallpaper daemon's socket. A
/// dead daemon's leftover socket refuses at once, so this never waits.
pub fn daemon_listening() -> bool {
    #[cfg(unix)]
    return std::os::unix::net::UnixStream::connect(paths::daemon_socket()).is_ok();
    #[cfg(not(unix))]
    false
}

/// `DAYPRESS_APPLY_CMD`, when set to something.
pub fn env_apply_cmd() -> Option<String> {
    std::env::var("DAYPRESS_APPLY_CMD").ok().filter(|c| !c.trim().is_empty())
}

/// The backend `apply` uses from here. A daemon that answers counts as
/// Wayland even when this shell (ssh, cron) has no `WAYLAND_DISPLAY`.
pub fn backend(cfg: &Config) -> WallpaperBackend {
    let wayland = cfg!(target_os = "linux")
        && (std::env::var_os("WAYLAND_DISPLAY").is_some() || daemon_listening());
    cfg.resolved_backend(env_apply_cmd().as_deref(), wayland)
}

/// Whether plates go through the built-in daemon and it is not there.
pub fn daemon_down(cfg: &Config) -> bool {
    backend(cfg) == WallpaperBackend::Builtin && !daemon_listening()
}
