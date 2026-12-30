//! Waybar lamp output (`one JSON object per line`).

use chrono::{Datelike, Local, NaiveDate, Timelike};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use crate::almanac::Almanac;
use crate::config::{Config, CycleMode};
use crate::oklch::ThemePreset;
use crate::paths;
use crate::state::State;

type FileSig = Option<(SystemTime, u64)>;

fn file_sig(path: &Path) -> FileSig {
    std::fs::metadata(path).ok().and_then(|m| Some((m.modified().ok()?, m.len())))
}

/// From this hour a plate still from yesterday counts as stale; before it,
/// the day's `apply` may simply not have run yet.
pub const STALE_FROM_HOUR: u32 = 12;

/// What the lamp depends on besides the files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Moment {
    pub today: NaiveDate,
    /// Whether [`STALE_FROM_HOUR`] has come.
    pub late: bool,
    /// The built-in wallpaper daemon should be running and is not.
    pub daemon_down: bool,
}

impl Moment {
    /// The start of `today`, with nothing wrong.
    pub fn on(today: NaiveDate) -> Self {
        Self { today, late: false, daemon_down: false }
    }

    pub fn now(cfg: &Config) -> Self {
        let now = Local::now();
        Self {
            today: now.date_naive(),
            late: now.hour() >= STALE_FROM_HOUR,
            daemon_down: crate::desk::daemon_down(cfg),
        }
    }
}

/// What Daypress reads from disk, each part with its own failure, so a broken
/// one shows as broken rather than as defaults.
pub struct Loaded {
    pub cfg: Config,
    pub plates_dir: PathBuf,
    pub almanac: Option<Arc<Almanac>>,
    pub state: State,
    pub errors: Vec<String>,
}

impl Loaded {
    pub fn read() -> Self {
        let mut errors = Vec::new();
        let cfg = Config::load(&paths::config_file()).unwrap_or_else(|e| {
            errors.push(format!("{e:#}"));
            Config::default()
        });
        let plates_dir = paths::resolve_plates_dir(&cfg);
        let almanac = Almanac::load(&plates_dir)
            .map_err(|e| errors.push(format!("{e:#}")))
            .ok()
            .map(Arc::new);
        let state = State::load(&paths::state_file()).unwrap_or_else(|e| {
            errors.push(format!("{e:#}"));
            State::default()
        });
        let theme = state.theme_override.as_deref().unwrap_or(&cfg.theme);
        if let Err(e) = ThemePreset::parse(theme, cfg.custom_bg.as_deref()) {
            errors.push(format!("{e:#}"));
        }
        Self { cfg, plates_dir, almanac, state, errors }
    }

    pub fn lamp(&self, now: Moment) -> Lamp {
        match self.errors.first() {
            Some(e) => Lamp::broken(e),
            None => Lamp::build(self.almanac.as_deref(), &self.state, &self.cfg, now),
        }
    }
}

/// Reuses parsed `Config`, `Almanac`, and `State` across calls while their
/// path, mtime, and file size remain unchanged. An almanac that failed to load
/// is read again every time: an upgrade may still be writing its plates.
#[derive(Default)]
pub struct LoadedCache {
    config_key: Option<(PathBuf, FileSig)>,
    config_entry: Option<(Config, Option<String>)>,
    almanac_key: Option<(PathBuf, FileSig)>,
    almanac_entry: Option<(Option<Arc<Almanac>>, Option<String>)>,
    state_key: Option<(PathBuf, FileSig)>,
    state_entry: Option<(State, Option<String>)>,
    last: Option<Loaded>,
    generation: u64,
    #[cfg(test)]
    loads: (usize, usize, usize),
}

impl LoadedCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Counts the reads that found something changed.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn read(&mut self) -> &Loaded {
        let cfg_path = paths::config_file();
        let state_path = paths::state_file();
        self.read_at(&cfg_path, &state_path, paths::resolve_plates_dir)
    }

    pub fn read_at(
        &mut self,
        config_path: &Path,
        state_path: &Path,
        resolve_plates: impl FnOnce(&Config) -> PathBuf,
    ) -> &Loaded {
        let cfg_key = (config_path.to_path_buf(), file_sig(config_path));
        let mut changed = self.last.is_none();
        if self.config_key.as_ref() != Some(&cfg_key) {
            let entry = match Config::load(config_path) {
                Ok(cfg) => (cfg, None),
                Err(e) => (Config::default(), Some(format!("{e:#}"))),
            };
            self.config_key = Some(cfg_key);
            self.config_entry = Some(entry);
            #[cfg(test)]
            {
                self.loads.0 += 1;
            }
            changed = true;
        }
        let (cfg, cfg_err) = self.config_entry.as_ref().expect("config cached");

        let plates_dir = resolve_plates(cfg);
        let manifest_path = plates_dir.join("almanac.toml");
        let alm_key = (plates_dir.clone(), file_sig(&manifest_path));
        let failed = self.almanac_entry.as_ref().is_some_and(|(_, e)| e.is_some());
        if self.almanac_key.as_ref() != Some(&alm_key) || failed {
            let entry = match Almanac::load(&plates_dir) {
                Ok(alm) => (Some(Arc::new(alm)), None),
                Err(e) => (None, Some(format!("{e:#}"))),
            };
            self.almanac_key = Some(alm_key);
            #[cfg(test)]
            {
                self.loads.1 += 1;
            }
            changed |=
                self.almanac_entry.as_ref().map(|(_, e)| e) != Some(&entry.1) || entry.0.is_some();
            self.almanac_entry = Some(entry);
        }
        let (almanac, alm_err) = self.almanac_entry.as_ref().expect("almanac cached");

        let st_key = (state_path.to_path_buf(), file_sig(state_path));
        if self.state_key.as_ref() != Some(&st_key) {
            let entry = match State::load(state_path) {
                Ok(st) => (st, None),
                Err(e) => (State::default(), Some(format!("{e:#}"))),
            };
            self.state_key = Some(st_key);
            self.state_entry = Some(entry);
            #[cfg(test)]
            {
                self.loads.2 += 1;
            }
            changed = true;
        }
        let (state, st_err) = self.state_entry.as_ref().expect("state cached");

        if changed {
            self.generation += 1;
            let mut errors = Vec::new();
            for err in [cfg_err, alm_err, st_err].into_iter().flatten() {
                errors.push(err.clone());
            }
            let theme = state.theme_override.as_deref().unwrap_or(&cfg.theme);
            if let Err(e) = ThemePreset::parse(theme, cfg.custom_bg.as_deref()) {
                errors.push(format!("{e:#}"));
            }
            self.last = Some(Loaded {
                cfg: cfg.clone(),
                plates_dir,
                almanac: almanac.clone(),
                state: state.clone(),
                errors,
            });
        }
        self.last.as_ref().expect("loaded populated")
    }
}

/// Nerd Font `nf-md-leaf` glyph (`U+F032A`).
pub const LEAF: &str = "\u{f032a}";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lamp {
    pub text: String,
    pub alt: String,
    pub class: String,
    pub tooltip: String,
}

impl Lamp {
    /// The lamp for a setup that can't be read.
    pub fn broken(error: &str) -> Self {
        Self {
            text: format!("{LEAF} !"),
            alt: "error".into(),
            class: "error".into(),
            tooltip: format!("Daypress needs attention\n{error}\nRun `daypress doctor`"),
        }
    }

    pub fn build(almanac: Option<&Almanac>, state: &State, cfg: &Config, now: Moment) -> Self {
        if let Some(err) = &state.last_error {
            return Self {
                text: format!("{LEAF} !"),
                alt: "error".into(),
                class: "error".into(),
                tooltip: format!("Daypress apply failed\n{err}"),
            };
        }

        if now.daemon_down && state.current_plate.is_some() {
            return Self {
                text: format!("{LEAF} !"),
                alt: "error".into(),
                class: "error".into(),
                tooltip: "Daypress wallpaper daemon is not running\nRun `daypress restart`".into(),
            };
        }

        let plate_info = almanac
            .and_then(|a| state.current_plate.as_deref().and_then(|id| a.get(id)).map(|p| (a, p)));

        let Some((alm, plate)) = plate_info else {
            let (class, tip) = match almanac {
                Some(a) => {
                    let unseen = state.stock(a);
                    if cfg.cycle == CycleMode::Almanac && unseen < cfg.min_stock_days {
                        (
                            "low",
                            format!(
                                "Daypress low pool ({unseen} unseen left)\nRun `daypress apply`"
                            ),
                        )
                    } else {
                        (
                            "armed",
                            format!(
                                "Daypress ready ({} plates)\nRun `daypress apply`",
                                a.plates.len()
                            ),
                        )
                    }
                }
                None => {
                    ("error", "Daypress plates directory missing\nRun `daypress doctor`".into())
                }
            };
            return Self {
                text: if class == "low" { format!("{LEAF} ?") } else { LEAF.to_string() },
                alt: class.into(),
                class: class.into(),
                tooltip: tip,
            };
        };

        let month_theme = crate::almanac::month_theme(now.today.month());
        let unseen = state.stock(alm);
        let low_stock = cfg.cycle == CycleMode::Almanac && unseen < cfg.min_stock_days;

        if state.pinned_plate.as_deref() == Some(plate.id.as_str()) {
            return Self {
                text: format!("{LEAF} pin"),
                alt: "pinned".into(),
                class: "pinned".into(),
                tooltip: format!(
                    "Pinned: {} ({})\n{} - {}\n{} plates ready",
                    plate.latin, plate.common, month_theme.short, month_theme.focus, unseen
                ),
            };
        }

        if let Some(shown) = state.stale_since(now.today, now.late) {
            return Self {
                text: format!("{LEAF} stale"),
                alt: "stale".into(),
                class: "stale".into(),
                tooltip: format!(
                    "Still showing the plate of {}\n{} ({})\nNothing has run `daypress apply` since",
                    shown.format("%b %-d"),
                    plate.latin,
                    plate.common
                ),
            };
        }

        if low_stock {
            return Self {
                text: format!("{LEAF} {unseen}"),
                alt: "low".into(),
                class: "low".into(),
                tooltip: format!(
                    "{} ({}) - {} plates left\nClick for board, right swaps, middle pins",
                    plate.latin, plate.common, unseen
                ),
            };
        }

        Self {
            text: LEAF.to_string(),
            alt: "armed".into(),
            class: "armed".into(),
            tooltip: format!(
                "{} ({})\n{} - {} | {}/{} plates ready",
                plate.latin,
                plate.common,
                month_theme.short,
                month_theme.focus,
                unseen,
                alm.plates.len()
            ),
        }
    }

    /// Waybar reads custom tooltips as Pango markup: escape XML entities and bold the first line.
    pub fn with_pango_tooltip(mut self) -> Self {
        let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
        let mut lines = self.tooltip.lines();
        let first = lines.next().map(|l| format!("<b>{}</b>", esc(l))).unwrap_or_default();
        let rest: Vec<String> = lines.map(esc).collect();
        self.tooltip = std::iter::once(first).chain(rest).collect::<Vec<_>>().join("\n");
        self
    }

    pub fn to_json_line(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::almanac::Category;
    use crate::almanac::testing::{load, plate};

    fn today() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 1).unwrap()
    }

    fn now() -> Moment {
        Moment::on(today())
    }

    #[test]
    fn a_wallpaper_that_stopped_changing_is_not_calm() {
        let (_dir, alm) = load(&[
            plate("a", 1, Category::Fern, Some("12-01")),
            plate("b", 2, Category::Fern, Some("12-02")),
        ]);
        let cfg = Config { min_stock_days: 0, ..Config::default() };
        let mut st = State::default();
        st.record_applied("a", today());
        let class = |st: &State, day: i64, late: bool, daemon_down: bool| {
            let now = Moment { today: today() + chrono::Duration::days(day), late, daemon_down };
            Lamp::build(Some(&alm), st, &cfg, now).class
        };
        assert_eq!(class(&st, 0, true, false), "armed");
        assert_eq!(class(&st, 1, false, false), "armed", "the morning's apply may be due");
        assert_eq!(class(&st, 1, true, false), "stale");
        assert_eq!(class(&st, 2, false, false), "stale");
        assert_eq!(class(&st, 0, false, true), "error");
        st.pinned_plate = Some("a".into());
        assert_eq!(class(&st, 9, true, false), "pinned", "a pinned plate stays on purpose");
    }

    #[test]
    fn classes_follow_the_state() {
        let (_dir, alm) =
            load(&[plate("a", 1, Category::Fern, None), plate("b", 2, Category::Fern, None)]);
        let mut cfg = Config { min_stock_days: 0, ..Config::default() };
        let mut st = State::default();
        assert_eq!(Lamp::build(Some(&alm), &st, &cfg, now()).class, "armed");
        st.record_applied("a", today());
        assert_eq!(Lamp::build(Some(&alm), &st, &cfg, now()).class, "armed");
        cfg.min_stock_days = 5;
        let low = Lamp::build(Some(&alm), &st, &cfg, now());
        assert_eq!((low.class.as_str(), low.text.as_str()), ("low", "\u{f032a} 1"));
        assert!(low.tooltip.contains("right swaps, middle pins"));
        st.pinned_plate = Some("a".into());
        assert_eq!(Lamp::build(Some(&alm), &st, &cfg, now()).class, "pinned");
        st.last_error = Some("boom".into());
        assert_eq!(Lamp::build(Some(&alm), &st, &cfg, now()).class, "error");
        assert_eq!(Lamp::build(None, &State::default(), &cfg, now()).class, "error");
    }

    #[test]
    fn a_broken_setup_is_one_escaped_json_line() {
        let line = Lamp::broken("bad <b>\n& \"quoted\"").with_pango_tooltip().to_json_line();
        assert!(!line.contains('\n'));
        let back: Lamp = serde_json::from_str(&line).unwrap();
        assert_eq!(back.class, "error");
        assert!(back.tooltip.starts_with("<b>Daypress needs attention</b>\nbad &lt;b&gt;\n&amp;"));
    }

    #[test]
    fn loaded_cache_reloads_only_changed_files() {
        use crate::almanac::testing::write;
        use crate::fsutil::TestDir;
        use std::time::Duration;

        let dir = TestDir::new("loaded-cache");
        let cfg_path = dir.0.join("config.toml");
        let state_path = dir.0.join("state.json");
        let plates_a = TestDir::new("loaded-cache-plates-a");
        let plates_b = TestDir::new("loaded-cache-plates-b");
        write(&plates_a, &[plate("a", 1, Category::Fern, Some("12-01"))]);
        write(&plates_b, &[plate("b", 2, Category::Conifer, Some("12-02"))]);

        let t0 = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let bump = |path: &Path, secs: u64| {
            std::fs::File::open(path)
                .unwrap()
                .set_modified(t0 + Duration::from_secs(secs))
                .unwrap();
        };

        std::fs::write(&cfg_path, "theme = \"nord\"\n").unwrap();
        bump(&cfg_path, 1);
        std::fs::write(&state_path, r#"{"current_plate":"a"}"#).unwrap();
        bump(&state_path, 1);
        bump(&plates_a.0.join("almanac.toml"), 1);
        bump(&plates_b.0.join("almanac.toml"), 1);

        let mut cache = LoadedCache::new();
        let p_a = plates_a.0.clone();
        let loaded = cache.read_at(&cfg_path, &state_path, |_| p_a.clone());
        assert!(loaded.errors.is_empty());
        assert_eq!(cache.loads, (1, 1, 1));

        // Unchanged signatures reuse all three cached entries.
        let loaded = cache.read_at(&cfg_path, &state_path, |_| p_a.clone());
        assert_eq!(loaded.state.current_plate.as_deref(), Some("a"));
        assert_eq!(cache.loads, (1, 1, 1));

        // Updating state.json reloads only state.
        std::fs::write(&state_path, r#"{"current_plate":"b"}"#).unwrap();
        bump(&state_path, 2);
        let loaded = cache.read_at(&cfg_path, &state_path, |_| p_a.clone());
        assert_eq!(loaded.state.current_plate.as_deref(), Some("b"));
        assert_eq!(cache.loads, (1, 1, 2));

        // Updating almanac.toml reloads only almanac.
        write(&plates_a, &[plate("a2", 1, Category::Fern, Some("12-01"))]);
        bump(&plates_a.0.join("almanac.toml"), 3);
        let loaded = cache.read_at(&cfg_path, &state_path, |_| p_a.clone());
        assert!(loaded.almanac.as_ref().unwrap().get("a2").is_some());
        assert_eq!(cache.loads, (1, 2, 2));

        // Changing config + plates_dir reloads config and almanac, not state.
        let p_b = plates_b.0.clone();
        std::fs::write(&cfg_path, "theme = \"gruvbox\"\n").unwrap();
        bump(&cfg_path, 4);
        let loaded = cache.read_at(&cfg_path, &state_path, |_| p_b.clone());
        assert_eq!(loaded.cfg.theme, "gruvbox");
        assert!(loaded.almanac.as_ref().unwrap().get("b").is_some());
        assert_eq!(cache.loads, (2, 3, 2));

        // Broken config caches its error until fixed.
        std::fs::write(&cfg_path, "theme = ").unwrap();
        bump(&cfg_path, 5);
        assert!(!cache.read_at(&cfg_path, &state_path, |_| p_b.clone()).errors.is_empty());
        assert_eq!(cache.loads, (3, 3, 2));
        assert!(!cache.read_at(&cfg_path, &state_path, |_| p_b.clone()).errors.is_empty());
        assert_eq!(cache.loads, (3, 3, 2));
        std::fs::write(&cfg_path, "theme = \"nord\"\n").unwrap();
        bump(&cfg_path, 6);
        assert!(cache.read_at(&cfg_path, &state_path, |_| p_b.clone()).errors.is_empty());
        assert_eq!(cache.loads, (4, 3, 2));
    }

    #[test]
    fn a_half_written_almanac_is_read_again() {
        use crate::almanac::testing::write;
        use crate::fsutil::TestDir;
        let dir = TestDir::new("loaded-retry");
        write(&dir, &[plate("a", 1, Category::Fern, Some("12-01"))]);
        let svg = dir.0.join("a.svg");
        let saved = std::fs::read(&svg).unwrap();
        std::fs::remove_file(&svg).unwrap();
        let (none, mut cache) = (dir.0.join("none"), LoadedCache::new());
        assert!(!cache.read_at(&none, &none, |_| dir.0.clone()).errors.is_empty());
        let before = cache.generation();
        cache.read_at(&none, &none, |_| dir.0.clone());
        assert_eq!(cache.generation(), before, "the same failure is no change");
        std::fs::write(&svg, saved).unwrap();
        assert!(cache.read_at(&none, &none, |_| dir.0.clone()).errors.is_empty());
        assert!(cache.generation() > before);
    }
}
