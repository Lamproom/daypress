//! Persistent rotation state, seasonal resolution, and stock alerts.

use anyhow::{Context, Result, bail};
use chrono::{Datelike, Days, NaiveDate};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use crate::almanac::{Almanac, Category, Plate};
use crate::config::{Config, CycleMode};
use crate::fsutil::{FileLock, write_atomic};
use crate::oklch::ThemePreset;
use crate::paths;

/// How many dated swaps to remember.
const SWAPS_KEPT: usize = 14;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub current_plate: Option<String>,
    pub current_date: Option<String>,
    pub pinned_plate: Option<String>,
    pub seen: Vec<String>,
    pub flagged: BTreeMap<String, String>,
    /// Plates assigned to an `MM-DD` every year (`pick`).
    pub day_overrides: BTreeMap<String, String>,
    /// Plates chosen for one `YYYY-MM-DD` (`next`, `ban`, `apply --plate`).
    pub swaps: BTreeMap<String, String>,
    pub weights: BTreeMap<Category, u8>,
    pub last_error: Option<String>,
    pub theme_override: Option<String>,
    pub show_card_override: Option<bool>,
}

impl Default for State {
    fn default() -> Self {
        let mut weights = BTreeMap::new();
        for c in Category::ALL {
            weights.insert(c, 1);
        }
        Self {
            current_plate: None,
            current_date: None,
            pinned_plate: None,
            seen: Vec::new(),
            flagged: BTreeMap::new(),
            day_overrides: BTreeMap::new(),
            swaps: BTreeMap::new(),
            weights,
            last_error: None,
            theme_override: None,
            show_card_override: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionReason {
    Pinned,
    Swapped,
    Override,
    ScheduledSlot,
    Current,
    WeightedSeason,
    FallbackPool,
}

#[derive(Debug, Clone)]
pub struct PlateChoice<'a> {
    pub plate: &'a Plate,
    pub reason: SelectionReason,
}

pub fn mm_dd_key(date: NaiveDate) -> String {
    format!("{:02}-{:02}", date.month(), date.day())
}

pub fn yyyy_mm_dd(date: NaiveDate) -> String {
    format!("{:04}-{:02}-{:02}", date.year(), date.month(), date.day())
}

/// `next` leaves alone the plates due in this many days, so a swap does not
/// use up tomorrow's.
const NEXT_SKIPS_DAYS: u64 = 7;

/// The first of `pool` after `cur`, wrapping around (`cur` itself excluded).
fn after<'a>(pool: &[&'a Plate], cur: Option<&str>) -> Option<&'a Plate> {
    let start = cur.and_then(|id| pool.iter().position(|p| p.id == id)).map_or(0, |i| i + 1);
    pool.iter().cycle().skip(start).take(pool.len()).find(|p| Some(p.id.as_str()) != cur).copied()
}

impl State {
    pub fn load(path: &Path) -> Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(raw) => {
                serde_json::from_str(&raw).with_context(|| format!("parsing {}", path.display()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    pub fn save_atomic(&self, path: &Path) -> Result<()> {
        let raw = serde_json::to_string_pretty(self)?;
        write_atomic(path, format!("{raw}\n").as_bytes())
    }

    /// Change the saved state under its lock: load, `change`, save. Nothing
    /// slow belongs in `change`; every other command waits for it.
    pub fn update<T>(change: impl FnOnce(&mut Self) -> Result<T>) -> Result<(Self, T)> {
        Self::update_at(&paths::state_file(), &paths::state_lock(), change)
    }

    fn update_at<T>(
        file: &Path,
        lock: &Path,
        change: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<(Self, T)> {
        let _lock = FileLock::acquire(lock)?;
        let mut state = Self::load(file)?;
        let out = change(&mut state)?;
        state.save_atomic(file)?;
        Ok((state, out))
    }

    pub fn weight(&self, cat: Category) -> u8 {
        (*self.weights.get(&cat).unwrap_or(&1)).min(2)
    }

    pub fn is_flagged(&self, id: &str) -> bool {
        self.flagged.contains_key(id)
    }

    fn usable(&self, p: &Plate) -> bool {
        !self.is_flagged(&p.id) && self.weight(p.category) > 0
    }

    /// Refuse a flagged plate where the user names one.
    pub fn ensure_unflagged(&self, id: &str) -> Result<()> {
        if let Some(reason) = self.flagged.get(id) {
            bail!("`{id}` is flagged ({reason}); run `daypress unban {id}` first");
        }
        Ok(())
    }

    fn seen_set(&self) -> HashSet<&str> {
        self.seen.iter().map(String::as_str).collect()
    }

    /// The theme plates are drawn in now, by its own name (`lamproom` resolved).
    pub fn theme_name(&self, cfg: &Config) -> String {
        let raw = self.theme_override.as_deref().unwrap_or(&cfg.theme);
        ThemePreset::parse(raw, cfg.custom_bg.as_deref())
            .map_or_else(|_| raw.to_string(), |t| t.name())
    }

    /// The day the desktop's plate is from, when it should have changed since:
    /// two days on, or from midday (`late`) the day after. A pin holds.
    pub fn stale_since(&self, today: NaiveDate, late: bool) -> Option<NaiveDate> {
        let shown: NaiveDate = self.current_date.as_deref()?.parse().ok()?;
        let behind = (today - shown).num_days();
        (self.pinned_plate.is_none() && (behind >= 2 || (behind == 1 && late))).then_some(shown)
    }

    /// Plates left to show: usable ones that are unseen, or that have a day of
    /// their own and so return every year.
    pub fn stock(&self, almanac: &Almanac) -> usize {
        let seen = self.seen_set();
        almanac
            .plates
            .iter()
            .filter(|p| self.usable(p) && (p.day_slot.is_some() || !seen.contains(p.id.as_str())))
            .count()
    }

    /// Unseen plates that could still be picked.
    pub fn unseen_count(&self, almanac: &Almanac) -> usize {
        let seen = self.seen_set();
        almanac.plates.iter().filter(|p| self.usable(p) && !seen.contains(p.id.as_str())).count()
    }

    /// The plate the user or the almanac has fixed to `date`, flagged or not:
    /// a swap for that date, a `pick`, or a curated slot.
    pub fn assigned<'a>(&self, almanac: &'a Almanac, date: NaiveDate) -> Option<PlateChoice<'a>> {
        let slot = mm_dd_key(date);
        if let Some(p) = self.swaps.get(&yyyy_mm_dd(date)).and_then(|id| almanac.get(id)) {
            return Some(PlateChoice { plate: p, reason: SelectionReason::Swapped });
        }
        if let Some(p) = self.day_overrides.get(&slot).and_then(|id| almanac.get(id)) {
            return Some(PlateChoice { plate: p, reason: SelectionReason::Override });
        }
        let p = almanac.for_slot(&slot)?;
        Some(PlateChoice { plate: p, reason: SelectionReason::ScheduledSlot })
    }

    /// Resolve which plate belongs on `date`. Asking again on the same day,
    /// after the answer was applied, gives the same plate.
    pub fn resolve_plate<'a>(
        &self,
        almanac: &'a Almanac,
        date: NaiveDate,
        cycle: CycleMode,
    ) -> Option<PlateChoice<'a>> {
        if let Some(pin_id) = &self.pinned_plate
            && let Some(p) = almanac.get(pin_id)
            && !self.is_flagged(&p.id)
        {
            return Some(PlateChoice { plate: p, reason: SelectionReason::Pinned });
        }

        let slot = mm_dd_key(date);
        let chosen = [
            (self.swaps.get(&yyyy_mm_dd(date)), SelectionReason::Swapped),
            (self.day_overrides.get(&slot), SelectionReason::Override),
        ];
        for (id, reason) in chosen {
            if let Some(p) = id.and_then(|id| almanac.get(id))
                && !self.is_flagged(&p.id)
            {
                return Some(PlateChoice { plate: p, reason });
            }
        }

        if let Some(p) = almanac.for_slot(&slot)
            && self.usable(p)
        {
            return Some(PlateChoice { plate: p, reason: SelectionReason::ScheduledSlot });
        }

        // Applying marks a plate seen, which changes the pools below.
        if self.current_date.as_deref() == Some(yyyy_mm_dd(date).as_str())
            && let Some(p) = self.current_plate.as_deref().and_then(|id| almanac.get(id))
            && self.usable(p)
        {
            return Some(PlateChoice { plate: p, reason: SelectionReason::Current });
        }

        let seed = date.ordinal() as usize;
        let month = self.narrow(almanac.for_month(date.month()), cycle);
        if let Some(plate) = self.pick_weighted(&month, seed) {
            return Some(PlateChoice { plate, reason: SelectionReason::WeightedSeason });
        }
        let any = self.narrow(almanac.plates.iter().collect(), cycle);
        if let Some(plate) = self.pick_weighted(&any, seed) {
            return Some(PlateChoice { plate, reason: SelectionReason::FallbackPool });
        }
        // Every category is off: an unflagged plate still beats none.
        let rest: Vec<&Plate> = almanac.plates.iter().filter(|p| !self.is_flagged(&p.id)).collect();
        let plate = *rest.get(seed % rest.len().max(1))?;
        Some(PlateChoice { plate, reason: SelectionReason::FallbackPool })
    }

    /// The usable plates of `pool`, only the unseen ones while any are left
    /// (an annual cycle repeats by design, so it keeps them all).
    fn narrow<'a>(&self, pool: Vec<&'a Plate>, cycle: CycleMode) -> Vec<&'a Plate> {
        let usable: Vec<&Plate> = pool.into_iter().filter(|p| self.usable(p)).collect();
        if cycle == CycleMode::Annual {
            return usable;
        }
        let seen = self.seen_set();
        let unseen: Vec<&Plate> =
            usable.iter().copied().filter(|p| !seen.contains(p.id.as_str())).collect();
        if unseen.is_empty() { usable } else { unseen }
    }

    fn pick_weighted<'a>(&self, pool: &[&'a Plate], seed: usize) -> Option<&'a Plate> {
        let weighted: Vec<&Plate> = pool
            .iter()
            .flat_map(|&p| std::iter::repeat_n(p, self.weight(p.category) as usize))
            .collect();
        weighted.get(seed % weighted.len().max(1)).copied()
    }

    /// Record `id` as shown for `date` and clear any earlier apply error.
    pub fn record_applied(&mut self, id: &str, date: NaiveDate) {
        self.current_plate = Some(id.to_string());
        self.current_date = Some(yyyy_mm_dd(date));
        if !self.seen.iter().any(|s| s == id) {
            self.seen.push(id.to_string());
        }
        self.last_error = None;
    }

    /// Make `id` the plate for this one `date`, over a pin.
    pub fn record_swap(&mut self, id: &str, date: NaiveDate) {
        self.pinned_plate = None;
        self.swaps.insert(yyyy_mm_dd(date), id.to_string());
        while self.swaps.len() > SWAPS_KEPT {
            self.swaps.pop_first();
        }
    }

    /// Assign `id` to `slot` (`MM-DD`) every year, over one-day swaps on it.
    pub fn record_pick(&mut self, id: &str, slot: &str) {
        self.day_overrides.insert(slot.to_string(), id.to_string());
        self.swaps.retain(|date, _| !date.ends_with(slot));
    }

    /// The plate to swap to from the current one: the month's unseen plates,
    /// then the rest of the month in turn, then the same over the almanac.
    /// Plates due in the next days come only when nothing else is left.
    pub fn next_plate(&self, almanac: &Almanac, date: NaiveDate) -> Option<String> {
        let cur = self.current_plate.as_deref();
        let seen = self.seen_set();
        let month = almanac.for_month(date.month());
        let all: Vec<&Plate> = almanac.plates.iter().collect();
        // `cur` stays in a pool as the place to continue from.
        let first = |pool: &[&Plate], keep: &dyn Fn(&Plate) -> bool| -> Option<String> {
            let kept: Vec<&Plate> =
                pool.iter().copied().filter(|p| keep(p) || Some(p.id.as_str()) == cur).collect();
            after(&kept, cur).map(|p| p.id.clone())
        };
        let soon: HashSet<&str> = (1..=NEXT_SKIPS_DAYS)
            .filter_map(|n| date.checked_add_days(Days::new(n)))
            .filter_map(|day| self.assigned(almanac, day))
            .map(|c| c.plate.id.as_str())
            .collect();
        let free = |p: &Plate| self.usable(p) && !soon.contains(p.id.as_str());
        let fresh = |p: &Plate| free(p) && !seen.contains(p.id.as_str());
        let usable = |p: &Plate| self.usable(p);
        let unseen = |p: &Plate| self.usable(p) && !seen.contains(p.id.as_str());
        first(&month, &fresh)
            .or_else(|| first(&month, &free))
            .or_else(|| first(&all, &fresh))
            .or_else(|| first(&all, &free))
            .or_else(|| first(&month, &unseen))
            .or_else(|| first(&month, &usable))
            .or_else(|| first(&all, &unseen))
            .or_else(|| first(&all, &usable))
            .or_else(|| first(&all, &|p| !self.is_flagged(&p.id)))
    }

    /// Validate whether at least `min_days` of plates remain: [`Self::stock`], or
    /// in an annual cycle, which repeats, any usable ones.
    pub fn stock_check(
        &self,
        almanac: &Almanac,
        min_days: usize,
        cycle: CycleMode,
    ) -> Result<(), String> {
        let usable = almanac.plates.iter().filter(|p| self.usable(p)).count();
        if usable == 0 {
            return Err("no usable plates: every one is flagged or its category is at 0x".into());
        }
        let (left, kind) = match cycle {
            CycleMode::Almanac => (self.stock(almanac), "ready"),
            CycleMode::Annual => (usable, "usable"),
        };
        if left < min_days {
            return Err(format!(
                "{left} {kind} plate{} left in daypress almanac (minimum: {min_days})",
                if left == 1 { "" } else { "s" }
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::almanac::testing::{load, plate};
    use crate::fsutil::TestDir;

    fn day(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    fn trio() -> (TestDir, Almanac) {
        load(&[
            plate("a", 1, Category::Conifer, Some("12-01")),
            plate("b", 2, Category::Fern, Some("12-02")),
            plate("c", 3, Category::Fungi, Some("12-03")),
        ])
    }

    fn pick(st: &State, alm: &Almanac, date: NaiveDate) -> String {
        st.resolve_plate(alm, date, CycleMode::Almanac).unwrap().plate.id.clone()
    }

    #[test]
    fn resolves_pin_then_swap_then_override_then_slot_and_skips_flags() {
        let (_dir, alm) = trio();
        let d = day(2026, 12, 2);
        let mut st = State::default();
        assert_eq!(pick(&st, &alm, d), "b");
        st.record_pick("c", "12-02");
        assert_eq!(pick(&st, &alm, d), "c");
        st.record_swap("a", d);
        assert_eq!(pick(&st, &alm, d), "a");
        st.pinned_plate = Some("b".into());
        assert_eq!(pick(&st, &alm, d), "b");
        st.flagged.insert("b".into(), "bad".into());
        assert_eq!(pick(&st, &alm, d), "a");
        st.flagged.insert("a".into(), "bad".into());
        assert_eq!(pick(&st, &alm, d), "c");
        assert!(st.ensure_unflagged("a").is_err() && st.ensure_unflagged("c").is_ok());
    }

    #[test]
    fn applying_twice_on_a_pool_day_keeps_the_plate() {
        let plates: Vec<_> = (0..9)
            .map(|n| {
                let mut p = plate(&format!("p{n}"), n, Category::Fern, None);
                p.months = vec![1];
                p
            })
            .collect();
        let (_dir, alm) = load(&plates);
        for d in 1..=20 {
            let date = day(2027, 1, d);
            let mut st = State::default();
            let first = pick(&st, &alm, date);
            for _ in 0..3 {
                st.record_applied(&first, date);
                assert_eq!(pick(&st, &alm, date), first);
            }
            assert_eq!(st.seen.len(), 1);
            assert_ne!(pick(&st, &alm, date.succ_opt().unwrap()), first);
        }
    }

    #[test]
    fn a_swap_lasts_one_date_and_a_pick_every_year() {
        let (_dir, alm) = trio();
        let mut st = State::default();
        st.record_swap("a", day(2026, 12, 2));
        assert_eq!(pick(&st, &alm, day(2026, 12, 2)), "a");
        assert_eq!(pick(&st, &alm, day(2027, 12, 2)), "b");
        st.record_pick("c", "12-02");
        assert_eq!(pick(&st, &alm, day(2026, 12, 2)), "c", "a pick replaces that day's swap");
        assert_eq!(pick(&st, &alm, day(2027, 12, 2)), "c");
        for n in 0..40 {
            st.record_swap("a", day(2027, 1, 1) + chrono::Days::new(n));
        }
        assert_eq!(st.swaps.len(), SWAPS_KEPT);
    }

    #[test]
    fn next_changes_nothing_and_walks_the_free_plates() {
        let (_dir, alm) = trio();
        let d = day(2026, 12, 2);
        let mut st = State::default();
        let before = st.clone();
        st.next_plate(&alm, d).unwrap();
        assert_eq!(st, before);

        let mut shown = Vec::new();
        for _ in 0..6 {
            let id = st.next_plate(&alm, d).unwrap();
            st.record_applied(&id, d);
            shown.push(id);
        }
        assert_eq!(shown, ["a", "b", "a", "b", "a", "b"], "c is tomorrow's");
        // With nothing else left, tomorrow's plate beats none.
        st.flagged.insert("a".into(), "bad".into());
        assert_eq!(st.next_plate(&alm, d).unwrap(), "c");
    }

    #[test]
    fn next_does_not_use_up_tomorrows_plate() {
        let plates: Vec<_> = (1..=31)
            .map(|n| plate(&format!("p{n}"), n, Category::Fern, Some(&format!("12-{n:02}"))))
            .collect();
        let (_dir, alm) = load(&plates);
        let today = day(2026, 12, 2);
        let mut st = State::default();
        st.record_applied("p2", today);
        let id = st.next_plate(&alm, today).unwrap();
        st.record_swap(&id, today);
        st.record_applied(&id, today);
        for n in 1..=NEXT_SKIPS_DAYS {
            assert_ne!(pick(&st, &alm, today + Days::new(n)), id, "{n} days on");
        }
    }

    #[test]
    fn next_outside_the_season_prefers_unseen_and_respects_weights() {
        let (_dir, alm) = trio();
        let mut st = State::default();
        st.weights.insert(Category::Fern, 0);
        st.record_applied("a", day(2027, 7, 1));
        assert_eq!(st.next_plate(&alm, day(2027, 7, 1)).unwrap(), "c");
        st.flagged.insert("c".into(), "bad".into());
        assert_eq!(st.next_plate(&alm, day(2027, 7, 1)).unwrap(), "b", "0x beats no plate");
        st.flagged.insert("b".into(), "bad".into());
        assert_eq!(st.next_plate(&alm, day(2027, 7, 1)), None);
    }

    #[test]
    fn a_category_at_zero_leaves_its_slots_and_the_stock() {
        let (_dir, alm) = trio();
        let mut st = State::default();
        st.weights.insert(Category::Fern, 0);
        assert_ne!(pick(&st, &alm, day(2026, 12, 2)), "b");
        assert_eq!(st.unseen_count(&alm), 2);
        assert!(st.stock_check(&alm, 2, CycleMode::Almanac).is_ok());
        assert!(st.stock_check(&alm, 3, CycleMode::Almanac).is_err());
        for c in Category::ALL {
            st.weights.insert(c, 0);
        }
        assert!(st.stock_check(&alm, 0, CycleMode::Almanac).is_err());
        assert!(st.resolve_plate(&alm, day(2026, 12, 2), CycleMode::Almanac).is_some());
    }

    #[test]
    fn plates_run_out_only_without_a_day_of_their_own() {
        let (_dir, alm) = trio();
        let mut st = State::default();
        for id in ["a", "b", "c"] {
            st.record_applied(id, day(2026, 12, 3));
        }
        assert!(st.stock_check(&alm, 3, CycleMode::Almanac).is_ok(), "each returns next year");
        let (_dir, alm) = load(&[
            plate("a", 1, Category::Conifer, None),
            plate("b", 2, Category::Fern, None),
            plate("c", 3, Category::Fungi, None),
        ]);
        let mut st = State::default();
        for id in ["a", "b", "c"] {
            st.record_applied(id, day(2026, 12, 3));
        }
        assert!(st.stock_check(&alm, 3, CycleMode::Annual).is_ok());
        assert!(st.stock_check(&alm, 1, CycleMode::Almanac).is_err());
    }

    #[test]
    fn concurrent_updates_all_land() {
        let dir = TestDir::new("state-update");
        let (file, lock) = (dir.0.join("state.json"), dir.0.join("state.lock"));
        std::thread::scope(|s| {
            for t in 0..6 {
                let (file, lock) = (&file, &lock);
                s.spawn(move || {
                    for n in 0..5 {
                        State::update_at(file, lock, |st| {
                            st.flagged.insert(format!("{t}-{n}"), "x".into());
                            Ok(())
                        })
                        .unwrap();
                    }
                });
            }
        });
        assert_eq!(State::load(&file).unwrap().flagged.len(), 30);
    }

    #[test]
    fn a_refused_update_or_a_corrupt_file_changes_nothing() {
        let dir = TestDir::new("state-refuse");
        let (file, lock) = (dir.0.join("state.json"), dir.0.join("state.lock"));
        let refused: Result<(State, ())> = State::update_at(&file, &lock, |st| {
            st.last_error = Some("x".into());
            bail!("no")
        });
        assert!(refused.is_err() && !file.exists());
        std::fs::write(&file, "").unwrap();
        assert!(State::update_at(&file, &lock, |_| Ok(())).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), b"");
    }

    #[test]
    fn reads_state_saved_before_swaps_existed() {
        let dir = TestDir::new("state-old");
        let file = dir.0.join("state.json");
        std::fs::write(&file, r#"{"current_plate":"a","seen":["a"],"weights":{"fern":2}}"#)
            .unwrap();
        let st = State::load(&file).unwrap();
        assert!(st.swaps.is_empty());
        assert_eq!((st.weight(Category::Fern), st.weight(Category::Leaf)), (2, 1));
    }
}
