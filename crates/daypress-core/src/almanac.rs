//! Botanical categories, 12-month themed almanac metadata, and plate loading.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::oklch::parse_hex;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Category {
    Conifer,
    Fern,
    Fungi,
    Cactus,
    Berry,
    Leaf,
}

impl Category {
    pub const ALL: [Category; 6] = [
        Category::Conifer,
        Category::Fern,
        Category::Fungi,
        Category::Cactus,
        Category::Berry,
        Category::Leaf,
    ];

    pub fn slug(self) -> &'static str {
        match self {
            Self::Conifer => "conifer",
            Self::Fern => "fern",
            Self::Fungi => "fungi",
            Self::Cactus => "cactus",
            Self::Berry => "berry",
            Self::Leaf => "leaf",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Conifer => "Conifer",
            Self::Fern => "Fern",
            Self::Fungi => "Fungi",
            Self::Cactus => "Cactus",
            Self::Berry => "Berry",
            Self::Leaf => "Bloom/Leaf",
        }
    }

    /// Compact Nerd Font / symbol badge for CLI output and tooltips.
    pub fn symbol(self) -> &'static str {
        match self {
            Self::Conifer => "\u{f0405}", // nf-md-pine_tree
            Self::Fern => "\u{f0e66}",    // nf-md-sprout
            Self::Fungi => "\u{f07e4}",   // nf-md-mushroom
            Self::Cactus => "\u{f0db5}",  // nf-md-cactus
            Self::Berry => "\u{f0206}",   // nf-md-flower_tulip
            Self::Leaf => "\u{f032a}",    // nf-md-leaf
        }
    }

    pub fn from_str_ci(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "conifer" | "conifers" => Some(Self::Conifer),
            "fern" | "ferns" => Some(Self::Fern),
            "fungi" | "mushroom" | "mushrooms" => Some(Self::Fungi),
            "cactus" | "cacti" | "succulent" | "succulents" => Some(Self::Cactus),
            "berry" | "berries" | "shrub" => Some(Self::Berry),
            "leaf" | "leaves" | "bloom" | "blooms" | "wildflower" | "wildflowers" | "tree"
            | "trees" => Some(Self::Leaf),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct MonthTheme {
    pub month: u32,
    pub short: &'static str,
    pub name: &'static str,
    pub focus: &'static str,
    pub categories: &'static [Category],
}

pub const MONTH_THEMES: [MonthTheme; 12] = [
    MonthTheme {
        month: 1,
        short: "Jan",
        name: "January",
        focus: "Frost, Bark & Lichens",
        categories: &[Category::Conifer, Category::Fungi, Category::Fern],
    },
    MonthTheme {
        month: 2,
        short: "Feb",
        name: "February",
        focus: "Snowdrops & Roots",
        categories: &[Category::Leaf, Category::Fern, Category::Fungi],
    },
    MonthTheme {
        month: 3,
        short: "Mar",
        name: "March",
        focus: "Fern Unfurling",
        categories: &[Category::Fern, Category::Leaf, Category::Berry],
    },
    MonthTheme {
        month: 4,
        short: "Apr",
        name: "April",
        focus: "Spring Ephemerals",
        categories: &[Category::Leaf, Category::Fern, Category::Conifer],
    },
    MonthTheme {
        month: 5,
        short: "May",
        name: "May",
        focus: "Pollinator Blooms",
        categories: &[Category::Leaf, Category::Berry, Category::Fern],
    },
    MonthTheme {
        month: 6,
        short: "Jun",
        name: "June",
        focus: "Meadow Wildflowers",
        categories: &[Category::Leaf, Category::Cactus, Category::Fern],
    },
    MonthTheme {
        month: 7,
        short: "Jul",
        name: "July",
        focus: "Desert & Cacti",
        categories: &[Category::Cactus, Category::Leaf, Category::Fern],
    },
    MonthTheme {
        month: 8,
        short: "Aug",
        name: "August",
        focus: "Prairie & Thistles",
        categories: &[Category::Leaf, Category::Cactus, Category::Berry],
    },
    MonthTheme {
        month: 9,
        short: "Sep",
        name: "September",
        focus: "Seed Pods & Grain",
        categories: &[Category::Berry, Category::Leaf, Category::Fungi],
    },
    MonthTheme {
        month: 10,
        short: "Oct",
        name: "October",
        focus: "Fungi & Canopy",
        categories: &[Category::Fungi, Category::Leaf, Category::Fern],
    },
    MonthTheme {
        month: 11,
        short: "Nov",
        name: "November",
        focus: "Late Ginkgo & Moss",
        categories: &[Category::Leaf, Category::Fungi, Category::Fern],
    },
    MonthTheme {
        month: 12,
        short: "Dec",
        name: "December",
        focus: "Evergreens & Solstice",
        categories: &[
            Category::Conifer,
            Category::Fern,
            Category::Fungi,
            Category::Berry,
            Category::Cactus,
        ],
    },
];

pub fn month_theme(month: u32) -> &'static MonthTheme {
    let idx = usize::try_from(month.clamp(1, 12) - 1).unwrap_or(0);
    &MONTH_THEMES[idx]
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlateColor {
    pub slot: String,
    pub hex: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plate {
    pub id: String,
    pub number: u32,
    pub latin: String,
    pub common: String,
    pub family: String,
    pub category: Category,
    #[serde(default)]
    pub months: Vec<u32>,
    #[serde(default)]
    pub day_slot: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    pub id_key: String,
    pub note: String,
    pub bg_hex: String,
    pub colors: Vec<PlateColor>,
}

/// Whether `raw` is a real `MM-DD` day (`02-29` included).
pub fn is_mm_dd(raw: &str) -> bool {
    raw.len() == 5 && chrono::NaiveDate::parse_from_str(&format!("2024-{raw}"), "%Y-%m-%d").is_ok()
}

fn is_token(raw: &str) -> bool {
    !raw.is_empty()
        && raw.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        && !raw.starts_with('-')
}

impl Plate {
    /// The plate's fixed day when it falls in `month`.
    pub fn slot_in(&self, month: u32) -> Option<&str> {
        self.day_slot.as_deref().filter(|s| s.starts_with(&format!("{month:02}-")))
    }

    /// Ids name files and flow into command lines, and slots and colors are
    /// substituted into SVG text, so nothing unexpected gets past loading.
    fn validate(&self) -> Result<()> {
        if !is_token(&self.id) {
            bail!("plate id {:?} must be letters, digits, `-` or `_`", self.id);
        }
        if let Some(m) = self.months.iter().find(|m| !(1..=12).contains(*m)) {
            bail!("plate `{}` lists month {m}", self.id);
        }
        if let Some(slot) = &self.day_slot
            && !is_mm_dd(slot)
        {
            bail!("plate `{}` has day_slot {slot:?}, expected MM-DD", self.id);
        }
        parse_hex(&self.bg_hex).with_context(|| format!("plate `{}` bg_hex", self.id))?;
        for c in &self.colors {
            if !is_token(&c.slot) {
                bail!("plate `{}` has color slot {:?}", self.id, c.slot);
            }
            parse_hex(&c.hex).with_context(|| format!("plate `{}` {}", self.id, c.slot))?;
        }
        Ok(())
    }
}

#[derive(Debug, Deserialize)]
struct AlmanacFile {
    #[serde(default)]
    plate: Vec<Plate>,
}

#[derive(Debug, Clone)]
pub struct Almanac {
    pub dir: PathBuf,
    pub plates: Vec<Plate>,
    by_id: HashMap<String, usize>,
}

impl Almanac {
    /// Load `almanac.toml` from `dir` and verify each plate has its `<id>.svg` file.
    pub fn load(dir: &Path) -> Result<Self> {
        let manifest_path = dir.join("almanac.toml");
        let raw = std::fs::read_to_string(&manifest_path)
            .with_context(|| format!("reading {}", manifest_path.display()))?;
        let parsed: AlmanacFile =
            toml::from_str(&raw).with_context(|| format!("parsing {}", manifest_path.display()))?;
        let mut by_id = HashMap::with_capacity(parsed.plate.len());
        let mut slots = HashSet::new();
        for (idx, plate) in parsed.plate.iter().enumerate() {
            plate.validate().with_context(|| format!("in {}", manifest_path.display()))?;
            if let Some(slot) = &plate.day_slot
                && !slots.insert(slot.clone())
            {
                bail!("two plates claim day_slot {slot} in {}", manifest_path.display());
            }
            let svg_path = dir.join(format!("{}.svg", plate.id));
            if !svg_path.is_file() {
                bail!("missing SVG for plate `{}` at {}", plate.id, svg_path.display());
            }
            if by_id.insert(plate.id.clone(), idx).is_some() {
                bail!("duplicate plate id `{}` in {}", plate.id, manifest_path.display());
            }
        }
        Ok(Self { dir: dir.to_path_buf(), plates: parsed.plate, by_id })
    }

    pub fn get(&self, id: &str) -> Option<&Plate> {
        self.by_id.get(id).map(|&idx| &self.plates[idx])
    }

    pub fn svg_path(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.svg"))
    }

    pub fn read_svg(&self, id: &str) -> Result<String> {
        let path = self.svg_path(id);
        std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))
    }

    /// Plates curated for `month`: its fixed days in order, then the rest by `number`.
    pub fn for_month(&self, month: u32) -> Vec<&Plate> {
        let mut out: Vec<&Plate> =
            self.plates.iter().filter(|p| p.months.contains(&month)).collect();
        out.sort_by_key(|p| {
            let slot = p.slot_in(month);
            (slot.is_none(), slot.map(str::to_string), p.number)
        });
        out
    }

    pub fn for_slot(&self, mm_dd: &str) -> Option<&Plate> {
        self.plates.iter().find(|p| p.day_slot.as_deref() == Some(mm_dd))
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;
    use crate::fsutil::TestDir;

    pub(crate) fn plate(id: &str, number: u32, cat: Category, slot: Option<&str>) -> Plate {
        Plate {
            id: id.into(),
            number,
            latin: format!("Species {id}"),
            common: id.into(),
            family: "Testaceae".into(),
            category: cat,
            months: vec![12],
            day_slot: slot.map(str::to_string),
            tags: vec![],
            id_key: "key".into(),
            note: "note".into(),
            bg_hex: "#1d222b".into(),
            colors: vec![PlateColor { slot: "c0".into(), hex: "#487a42".into() }],
        }
    }

    #[derive(Serialize)]
    struct Out<'a> {
        plate: &'a [Plate],
    }

    pub(crate) fn write(dir: &TestDir, plates: &[Plate]) {
        for p in plates {
            std::fs::write(dir.0.join(format!("{}.svg", p.id)), "<svg/>").unwrap();
        }
        let raw = toml::to_string(&Out { plate: plates }).unwrap();
        std::fs::write(dir.0.join("almanac.toml"), raw).unwrap();
    }

    pub(crate) fn load(plates: &[Plate]) -> (TestDir, Almanac) {
        let dir = TestDir::new("almanac");
        write(&dir, plates);
        let alm = Almanac::load(&dir.0).unwrap();
        (dir, alm)
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{load, plate, write};
    use super::*;
    use crate::fsutil::TestDir;

    #[test]
    fn loads_and_orders_a_month() {
        let mut other = plate("z", 1, Category::Leaf, Some("11-02"));
        other.months = vec![11, 12];
        let (_dir, alm) = load(&[
            other,
            plate("b", 3, Category::Fern, Some("12-04")),
            plate("a", 9, Category::Fern, Some("12-03")),
        ]);
        assert_eq!(alm.for_slot("12-03").unwrap().id, "a");
        let ids: Vec<&str> = alm.for_month(12).iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["a", "b", "z"], "a slot in another month is only pool here");
    }

    #[test]
    fn rejects_a_missing_svg() {
        let dir = TestDir::new("almanac-missing");
        write(&dir, &[plate("a", 1, Category::Fern, None)]);
        std::fs::remove_file(dir.0.join("a.svg")).unwrap();
        let err = Almanac::load(&dir.0).unwrap_err().to_string();
        assert!(err.contains("missing SVG"), "{err}");
    }

    #[test]
    fn rejects_entries_that_would_break_later() {
        let ok = plate("a", 1, Category::Fern, Some("12-01"));
        let bad = [
            Plate { id: "../x".into(), ..ok.clone() },
            Plate { id: "--reason".into(), ..ok.clone() },
            Plate { months: vec![13], ..ok.clone() },
            Plate { day_slot: Some("13-99".into()), ..ok.clone() },
            Plate { bg_hex: "red\"/>".into(), ..ok.clone() },
        ];
        for p in bad {
            assert!(p.validate().is_err(), "{p:?}");
        }
        let dir = TestDir::new("almanac-dup");
        write(&dir, &[ok.clone(), Plate { id: "b".into(), ..ok }]);
        assert!(Almanac::load(&dir.0).unwrap_err().to_string().contains("12-01"));
    }

    #[test]
    fn shipped_plates_load_and_cover_full_year() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plates");
        let alm = Almanac::load(&dir).unwrap();
        assert_eq!(alm.plates.len(), 365);

        let days_in_month = [31u32, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
        let mut seen_slots = HashSet::new();
        for (idx, &days) in days_in_month.iter().enumerate() {
            let month = idx as u32 + 1;
            for day in 1..=days {
                let slot = format!("{month:02}-{day:02}");
                let plate = alm.for_slot(&slot).unwrap_or_else(|| panic!("{slot} is empty"));
                assert!(
                    plate.months.contains(&month),
                    "plate `{}` at {slot} missing month {month}",
                    plate.id
                );
                assert!(seen_slots.insert(slot.clone()), "duplicate slot {slot}");
            }
        }
        assert_eq!(seen_slots.len(), 365);

        let mut numbers: Vec<u32> = alm.plates.iter().map(|p| p.number).collect();
        numbers.sort_unstable();
        assert_eq!(numbers, (1..=365).collect::<Vec<u32>>());

        let cats: HashSet<Category> = alm.plates.iter().map(|p| p.category).collect();
        for cat in Category::ALL {
            assert!(cats.contains(&cat), "missing category {cat:?}");
        }

        for p in &alm.plates {
            for field in [&p.latin, &p.common, &p.family, &p.id_key, &p.note] {
                assert!(
                    !field.contains('\u{2014}') && !field.contains('\u{2013}'),
                    "plate `{}` contains em/en dash: {field}",
                    p.id
                );
            }
        }
    }

    #[test]
    fn month_days_are_real_dates() {
        for ok in ["01-01", "02-29", "12-31"] {
            assert!(is_mm_dd(ok), "{ok}");
        }
        for bad in ["13-99", "12-5", "02-30", "1225", "", "-1-01"] {
            assert!(!is_mm_dd(bad), "{bad}");
        }
    }
}
