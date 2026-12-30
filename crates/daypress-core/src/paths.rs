//! XDG directories with environment overrides for isolated testing.

use std::env;
use std::path::{Path, PathBuf};

use crate::config::Config;

fn env_path(key: &str) -> Option<PathBuf> {
    env::var_os(key).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// `key` as an XDG base directory, which the spec says to ignore unless absolute.
fn xdg_path(key: &str) -> Option<PathBuf> {
    env_path(key).filter(|p| p.is_absolute())
}

/// The user's home (`$HOME`, else the account database). Without either, a
/// path that can't be created, so writes fail instead of landing in the
/// working directory.
pub fn home_dir() -> PathBuf {
    env::home_dir()
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| PathBuf::from("/nonexistent/daypress-home-is-not-set"))
}

/// Expand leading `~/` to `$HOME/`.
pub fn expand_tilde(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/") {
        home_dir().join(rest)
    } else if raw == "~" {
        home_dir()
    } else {
        PathBuf::from(raw)
    }
}

pub fn config_home() -> PathBuf {
    xdg_path("XDG_CONFIG_HOME").unwrap_or_else(|| home_dir().join(".config"))
}

pub fn state_home() -> PathBuf {
    xdg_path("XDG_STATE_HOME").unwrap_or_else(|| home_dir().join(".local/state"))
}

pub fn data_home() -> PathBuf {
    xdg_path("XDG_DATA_HOME").unwrap_or_else(|| home_dir().join(".local/share"))
}

pub fn cache_home() -> PathBuf {
    xdg_path("XDG_CACHE_HOME").unwrap_or_else(|| home_dir().join(".cache"))
}

/// Whether this process runs against its own directories (`DAYPRESS_RUNTIME_DIR`)
/// and must leave other apps' live drawers alone.
pub fn is_isolated() -> bool {
    env_path("DAYPRESS_RUNTIME_DIR").is_some()
}

pub fn config_dir() -> PathBuf {
    env_path("DAYPRESS_CONFIG_DIR").unwrap_or_else(|| config_home().join("daypress"))
}

pub fn state_dir() -> PathBuf {
    env_path("DAYPRESS_STATE_DIR").unwrap_or_else(|| state_home().join("daypress"))
}

pub fn runtime_dir() -> PathBuf {
    // Without a runtime dir, stay inside the user's own cache: a fixed name in
    // the shared temp dir could belong to someone else.
    env_path("DAYPRESS_RUNTIME_DIR").unwrap_or_else(|| {
        xdg_path("XDG_RUNTIME_DIR")
            .map(|d| d.join("daypress"))
            .unwrap_or_else(|| cache_home().join("daypress/run"))
    })
}

pub fn cache_dir() -> PathBuf {
    env_path("DAYPRESS_CACHE_DIR").unwrap_or_else(|| cache_home().join("daypress"))
}

pub fn config_file() -> PathBuf {
    config_dir().join("config.toml")
}

pub fn style_file() -> PathBuf {
    config_dir().join("style.css")
}

pub fn state_file() -> PathBuf {
    state_dir().join("state.json")
}

/// Held for each load, change and save of `state.json`.
pub fn state_lock() -> PathBuf {
    state_dir().join("state.lock")
}

/// Held while a command renders and applies, so desktop changes take turns.
pub fn apply_lock() -> PathBuf {
    state_dir().join("apply.lock")
}

pub fn last_render_png() -> PathBuf {
    cache_dir().join("current.png")
}

/// The render on the desktop while its replacement is tried, put back if that
/// fails.
pub fn previous_render_png() -> PathBuf {
    cache_dir().join("previous.png")
}

/// Input signature recorded alongside `current.png` after a successful apply.
pub fn last_render_stamp() -> PathBuf {
    cache_dir().join("current.stamp")
}

/// Cached font file paths for the three generic families used by the species card.
pub fn font_cache_file() -> PathBuf {
    cache_dir().join("fonts.json")
}

/// Where `apply --dry-run` renders.
pub fn dry_run_png() -> PathBuf {
    cache_dir().join("dry-run.png")
}

/// Held by the one running board for as long as it lives.
pub fn board_lock() -> PathBuf {
    runtime_dir().join("board.lock")
}

pub fn board_socket() -> PathBuf {
    runtime_dir().join("board.sock")
}

pub fn daemon_socket() -> PathBuf {
    runtime_dir().join("daemon.sock")
}

pub fn daemon_lock() -> PathBuf {
    runtime_dir().join("daemon.lock")
}

pub fn waybar_dir() -> PathBuf {
    config_home().join("waybar")
}

/// Where a package installs the plates: `daypress/plates` under each of
/// `XDG_DATA_DIRS`, which is `/usr/local/share:/usr/share` when unset.
fn system_plates(data_dirs: Option<&str>) -> Vec<PathBuf> {
    if cfg!(windows) {
        return Vec::new();
    }
    data_dirs
        .filter(|d| !d.is_empty())
        .unwrap_or("/usr/local/share:/usr/share")
        .split(':')
        .filter(|d| d.starts_with('/'))
        .map(|d| Path::new(d).join("daypress/plates"))
        .collect()
}

/// Resolve the active plates directory (`DAYPRESS_PLATES_DIR` -> `config.plates_dir`
/// -> `~/.local/share/daypress/plates` -> a package's `/usr/share/daypress/plates`
/// -> `./plates`).
pub fn resolve_plates_dir(cfg: &Config) -> PathBuf {
    if let Some(p) = env_path("DAYPRESS_PLATES_DIR") {
        return p;
    }
    if let Some(raw) = &cfg.plates_dir {
        return expand_tilde(raw);
    }
    let installed = data_home().join("daypress/plates");
    if installed.join("almanac.toml").is_file() {
        return installed;
    }
    let data_dirs = std::env::var("XDG_DATA_DIRS").ok();
    if let Some(dir) =
        system_plates(data_dirs.as_deref()).into_iter().find(|d| d.join("almanac.toml").is_file())
    {
        return dir;
    }
    let local = PathBuf::from("plates");
    if local.join("almanac.toml").is_file() {
        return local;
    }
    installed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_tilde_paths() {
        let home = home_dir();
        assert_eq!(expand_tilde("~/Sites/daypress"), home.join("Sites/daypress"));
        assert_eq!(expand_tilde("~"), home);
        assert_eq!(expand_tilde("/tmp/daypress"), PathBuf::from("/tmp/daypress"));
    }

    #[cfg(unix)]
    #[test]
    fn finds_a_packages_plates_in_the_data_dirs() {
        let usual =
            ["/usr/local/share/daypress/plates", "/usr/share/daypress/plates"].map(PathBuf::from);
        assert_eq!(system_plates(None), usual);
        assert_eq!(system_plates(Some("")), usual);
        assert_eq!(
            system_plates(Some("/opt/share:relative")),
            [PathBuf::from("/opt/share/daypress/plates")]
        );
    }
}
