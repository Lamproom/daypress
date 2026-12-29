//! Configuration model stored in `~/.config/daypress/config.toml`.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CycleMode {
    /// Consumes unseen plates without repeating until stock runs out (`stock-check` warns < min_stock_days).
    #[default]
    Almanac,
    /// Loops over seasonal plates deterministically year after year (for curated 365-plate sets).
    Annual,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BarConfig {
    pub namespace: String,
    pub drawer_width: i32,
}

impl Default for BarConfig {
    fn default() -> Self {
        Self { namespace: "waybar".to_string(), drawer_width: 404 }
    }
}

/// The drawer's look. Its colors are bar-anchor's, shared by every drawer;
/// the keys `from` and `accent` that once followed Waybar's are ignored
/// (unknown keys are skipped).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeSyncConfig {
    /// The drawer's font family; unset keeps the shared look's.
    pub font: Option<String>,
}

pub const DEFAULT_APPLY_CMD: &str =
    "awww img {path} --transition-type fade --transition-duration 2";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WallpaperBackend {
    /// Use the built-in Wayland layer-shell daemon on Linux unless `apply_cmd`
    /// was customized or `DAYPRESS_APPLY_CMD` is set.
    #[default]
    Auto,
    /// Always apply via the built-in `daypress daemon` layer-shell surfaces.
    Builtin,
    /// Always run `apply_cmd`.
    Command,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub theme: String,
    pub custom_bg: Option<String>,
    pub nord_embrace: f64,
    pub show_card: bool,
    pub show_matte: bool,
    pub width: u32,
    pub height: u32,
    pub min_stock_days: usize,
    pub cycle: CycleMode,
    pub backend: WallpaperBackend,
    pub apply_cmd: String,
    pub plates_dir: Option<String>,
    pub bar: BarConfig,
    pub theme_sync: ThemeSyncConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            theme: "nord".to_string(),
            custom_bg: None,
            nord_embrace: 0.90,
            show_card: true,
            show_matte: true,
            width: 2560,
            height: 1440,
            min_stock_days: 7,
            cycle: CycleMode::Almanac,
            backend: WallpaperBackend::Auto,
            apply_cmd: DEFAULT_APPLY_CMD.to_string(),
            plates_dir: None,
            bar: BarConfig::default(),
            theme_sync: ThemeSyncConfig::default(),
        }
    }
}

impl Config {
    /// Pick the active wallpaper backend, honoring `DAYPRESS_APPLY_CMD` and
    /// customized `apply_cmd` when `backend` is `auto`.
    pub fn resolved_backend(
        &self,
        env_apply_cmd: Option<&str>,
        linux_wayland: bool,
    ) -> WallpaperBackend {
        match self.backend {
            WallpaperBackend::Builtin => WallpaperBackend::Builtin,
            WallpaperBackend::Command => WallpaperBackend::Command,
            WallpaperBackend::Auto => {
                let env_set = env_apply_cmd.is_some_and(|c| !c.trim().is_empty());
                let custom_cmd = self.apply_cmd.trim() != DEFAULT_APPLY_CMD;
                if !env_set && !custom_cmd && linux_wayland {
                    WallpaperBackend::Builtin
                } else {
                    WallpaperBackend::Command
                }
            }
        }
    }

    /// Load configuration from `path`, returning `Config::default()` if the file does not exist.
    pub fn load(path: &Path) -> Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(raw) => {
                let cfg: Self = toml::from_str(&raw)
                    .with_context(|| format!("invalid config at {}", path.display()))?;
                cfg.validate().with_context(|| format!("invalid config at {}", path.display()))?;
                Ok(cfg)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("reading config {}", path.display())),
        }
    }

    fn validate(&self) -> Result<()> {
        if !self.nord_embrace.is_finite() {
            bail!("nord_embrace must be a number from 0.0 to 1.0");
        }
        crate::render::check_size(self.width, self.height)?;
        if self.apply_cmd.trim().is_empty() {
            bail!("apply_cmd is empty (use \"true\" to render without applying)");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_config_uses_defaults() {
        let cfg = Config::load(Path::new("/tmp/nonexistent-daypress-cfg-4821.toml")).unwrap();
        assert_eq!(cfg.theme, "nord");
        assert_eq!(cfg.width, 2560);
        assert_eq!(cfg.height, 1440);
        assert_eq!(cfg.min_stock_days, 7);
        assert!(cfg.show_card);
        assert!(cfg.show_matte);
    }

    #[test]
    fn rejects_values_that_would_break_a_render() {
        let dir = crate::fsutil::TestDir::new("cfg-bad");
        let path = dir.0.join("config.toml");
        for bad in ["nord_embrace = nan", "width = 0", "height = 100000", "apply_cmd = ''"] {
            std::fs::write(&path, bad).unwrap();
            assert!(Config::load(&path).is_err(), "{bad} should be refused");
        }
    }

    #[test]
    fn partial_toml_keeps_defaults() {
        let dir = crate::fsutil::TestDir::new("cfg");
        let tmp = dir.0.join("config.toml");
        std::fs::write(&tmp, "theme = \"gruvbox\"\nshow_card = false\n").unwrap();
        let cfg = Config::load(&tmp).unwrap();
        assert_eq!(cfg.theme, "gruvbox");
        assert!(!cfg.show_card);
        assert_eq!(cfg.width, 2560);
        assert_eq!(cfg.bar.namespace, "waybar");
    }

    #[test]
    fn keys_that_followed_waybar_still_load() {
        let dir = crate::fsutil::TestDir::new("cfg-sync");
        let tmp = dir.0.join("config.toml");
        std::fs::write(
            &tmp,
            "[theme_sync]\nfrom = \"waybar\"\naccent = \"#88c0d0\"\nfont = \"Iosevka\"\n",
        )
        .unwrap();
        let cfg = Config::load(&tmp).unwrap();
        assert_eq!(cfg.theme_sync.font.as_deref(), Some("Iosevka"));
    }

    #[test]
    fn backend_selection_honors_auto_builtin_and_overrides() {
        let mut cfg = Config::default();
        assert_eq!(cfg.resolved_backend(None, true), WallpaperBackend::Builtin);
        assert_eq!(cfg.resolved_backend(None, false), WallpaperBackend::Command);
        assert_eq!(cfg.resolved_backend(Some("true"), true), WallpaperBackend::Command);

        cfg.apply_cmd = "swaybg -i {path}".into();
        assert_eq!(cfg.resolved_backend(None, true), WallpaperBackend::Command);

        cfg.backend = WallpaperBackend::Builtin;
        assert_eq!(cfg.resolved_backend(Some("true"), true), WallpaperBackend::Builtin);

        cfg.backend = WallpaperBackend::Command;
        cfg.apply_cmd = DEFAULT_APPLY_CMD.into();
        assert_eq!(cfg.resolved_backend(None, true), WallpaperBackend::Command);
    }
}
