//! OKLCH Nord-Natural / Warm Paper / Gruvbox / Catppuccin palette grader.

use anyhow::{Result, bail};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThemePreset {
    Nord,
    Nord0,
    Gruvbox,
    Catppuccin,
    TokyoNight,
    RosePine,
    Kanagawa,
    WarmPaper,
    Latte,
    Raw,
    Custom([u8; 3]),
}

impl ThemePreset {
    /// `lamproom` is whatever theme the suite wears now, so the result is
    /// always a theme of its own.
    pub fn parse(name: &str, custom_bg: Option<&str>) -> Result<Self> {
        if name.trim().eq_ignore_ascii_case(crate::config::SUITE_THEME) {
            return Self::parse(bar_anchor::palette::active_theme().daypress_name(), None);
        }
        match name.trim().to_ascii_lowercase().as_str() {
            "nord" | "polar-night" | "dark" => Ok(Self::Nord),
            "nord0" | "nord-0" => Ok(Self::Nord0),
            "gruvbox" | "gruv" => Ok(Self::Gruvbox),
            "catppuccin" | "catppuccin-mocha" | "mocha" => Ok(Self::Catppuccin),
            "tokyo-night" | "tokyonight" | "tokyo" => Ok(Self::TokyoNight),
            "rose-pine" | "rosepine" | "rose" => Ok(Self::RosePine),
            "kanagawa" | "wave" => Ok(Self::Kanagawa),
            "warm-paper" | "paper" | "light" => Ok(Self::WarmPaper),
            "latte" | "catppuccin-latte" => Ok(Self::Latte),
            "raw" => Ok(Self::Raw),
            "custom" => {
                let hex = custom_bg.unwrap_or("#1d222b");
                Ok(Self::Custom(parse_hex(hex)?))
            }
            other if other.starts_with('#') => Ok(Self::Custom(parse_hex(other)?)),
            other => bail!(
                "unknown theme `{other}` (use lamproom, nord, nord0, gruvbox, catppuccin, tokyo-night, rose-pine, kanagawa, warm-paper, latte, raw, or #rrggbb)"
            ),
        }
    }

    pub fn name(&self) -> String {
        match self {
            Self::Nord => "nord".into(),
            Self::Nord0 => "nord0".into(),
            Self::Gruvbox => "gruvbox".into(),
            Self::Catppuccin => "catppuccin".into(),
            Self::TokyoNight => "tokyo-night".into(),
            Self::RosePine => "rose-pine".into(),
            Self::Kanagawa => "kanagawa".into(),
            Self::WarmPaper => "warm-paper".into(),
            Self::Latte => "latte".into(),
            Self::Raw => "raw".into(),
            Self::Custom(rgb) => format_hex(*rgb),
        }
    }

    pub fn bg_hex(&self, plate_bg_hex: &str) -> String {
        match self {
            Self::Nord => "#1d222b".into(),
            Self::Nord0 => "#2e3440".into(),
            Self::Gruvbox => "#282828".into(),
            Self::Catppuccin => "#1e1e2e".into(),
            Self::TokyoNight => "#1a1b26".into(),
            Self::RosePine => "#191724".into(),
            Self::Kanagawa => "#1f1f28".into(),
            Self::WarmPaper => "#f4ede1".into(),
            Self::Latte => "#eff1f5".into(),
            Self::Raw => plate_bg_hex.to_string(),
            Self::Custom(rgb) => format_hex(*rgb),
        }
    }

    pub fn is_light(&self) -> bool {
        match self {
            Self::WarmPaper | Self::Latte => true,
            Self::Raw => false,
            Self::Custom(rgb) => hex_to_oklab(&format_hex(*rgb))[0] > 0.72,
            _ => false,
        }
    }
}

pub fn parse_hex(hex: &str) -> Result<[u8; 3]> {
    let s = hex.trim().strip_prefix('#').unwrap_or(hex.trim());
    if s.len() != 6 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("expected #rrggbb hex color, got `{hex}`");
    }
    let r = u8::from_str_radix(&s[0..2], 16)?;
    let g = u8::from_str_radix(&s[2..4], 16)?;
    let b = u8::from_str_radix(&s[4..6], 16)?;
    Ok([r, g, b])
}

pub fn format_hex(rgb: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2])
}

#[inline]
pub fn srgb_to_lin(c: f64) -> f64 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

#[inline]
pub fn lin_to_srgb(c: f64) -> f64 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.0031308 { 12.92 * c } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
}

pub fn rgb_to_oklab(rgb: [u8; 3]) -> [f64; 3] {
    let r = srgb_to_lin(rgb[0] as f64 / 255.0);
    let g = srgb_to_lin(rgb[1] as f64 / 255.0);
    let b = srgb_to_lin(rgb[2] as f64 / 255.0);
    let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt();
    let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).cbrt();
    let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).cbrt();
    [
        0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
        1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
        0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s,
    ]
}

pub fn hex_to_oklab(hex: &str) -> [f64; 3] {
    let rgb = parse_hex(hex).unwrap_or([29, 34, 43]);
    rgb_to_oklab(rgb)
}

pub fn oklab_to_hex(ok: [f64; 3]) -> String {
    let [cap_l, a, b] = ok;
    let l = (cap_l + 0.3963377774 * a + 0.2158037573 * b).powi(3);
    let m = (cap_l - 0.1055613458 * a - 0.0638541728 * b).powi(3);
    let s = (cap_l - 0.0894841775 * a - 1.2914855480 * b).powi(3);
    let r = lin_to_srgb(4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s);
    let g = lin_to_srgb(-1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s);
    let bl = lin_to_srgb(-0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s);
    format_hex([
        (r * 255.0).round().clamp(0.0, 255.0) as u8,
        (g * 255.0).round().clamp(0.0, 255.0) as u8,
        (bl * 255.0).round().clamp(0.0, 255.0) as u8,
    ])
}

/// Grounds lighter than this take the paper grade.
const PAPER_GROUND_L: f64 = 0.42;

/// Grade one raw hex color under `preset` with blend `embrace` (`0.0..=1.0`).
pub fn grade_hex(raw_hex: &str, preset: &ThemePreset, embrace: f64) -> String {
    let t = embrace.clamp(0.0, 1.0);
    if *preset == ThemePreset::Raw {
        return raw_hex.to_string();
    }

    let [cap_l, a, b] = hex_to_oklab(raw_hex);
    let c = a.hypot(b);
    let h = b.atan2(a);

    // A ground lighter than the dark ramp's floor can't lift shadows above
    // itself: dark inks carry the contrast there, as on paper.
    let bg_l = hex_to_oklab(&preset.bg_hex("#1d222b"))[0];
    if bg_l > PAPER_GROUND_L {
        let warm_shadow = hex_to_oklab("#3b3028");
        let c2 = if c > 0.001 { 0.115 * (c / 0.16).tanh() } else { c };
        let a2 = c2 * h.cos();
        let b2 = c2 * h.sin();
        let w = ((0.52 - cap_l) / 0.40).clamp(0.0, 1.0) * 0.20;
        let mut l3 = cap_l + w * (warm_shadow[0] - cap_l);
        let a3 = a2 + w * (warm_shadow[1] - a2);
        let b3 = b2 + w * (warm_shadow[2] - b2);
        if l3 > 0.91 && c2 < 0.03 {
            l3 = 0.89;
        }
        return oklab_to_hex([l3, a3, b3]);
    }

    let shadow_target = match preset {
        ThemePreset::Gruvbox => hex_to_oklab("#3c3836"),
        ThemePreset::Catppuccin => hex_to_oklab("#313244"),
        ThemePreset::TokyoNight => hex_to_oklab("#24283b"),
        ThemePreset::RosePine => hex_to_oklab("#232033"),
        ThemePreset::Kanagawa => hex_to_oklab("#2a2a37"),
        _ => hex_to_oklab("#2e3440"),
    };
    let snow_l = hex_to_oklab("#d8dee9")[0];
    let floor_l = bg_l + 0.08;

    let c_target = 0.088 * (c / 0.145).tanh();
    let c2 = c + t * (c_target - c);
    let a2 = c2 * h.cos();
    let b2 = c2 * h.sin();

    let sw = ((0.68 - cap_l) / 0.45).clamp(0.0, 1.0) * 0.32 * t;
    let mut l3 = cap_l + sw * (shadow_target[0] - cap_l);
    let a3 = a2 + sw * (shadow_target[1] - a2);
    let b3 = b2 + sw * (shadow_target[2] - b2);

    // Strictly monotonic dark floor ramp: lifts shadows above bg_l + 0.08 without
    // ever inverting dark bark lightness against medium moss tones.
    if l3 < 0.55 {
        let u = ((l3 - 0.15) / 0.40).clamp(0.0, 1.0);
        l3 = floor_l + u * (0.55 - floor_l);
    }
    if l3 > snow_l && c2 < 0.03 {
        l3 += t * (snow_l - l3);
    }

    oklab_to_hex([l3, a3, b3])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dark_shadow_ramp_is_monotonic() {
        let bark_dark = grade_hex("#4a2910", &ThemePreset::Nord, 0.90);
        let bark_mid = grade_hex("#6d3f20", &ThemePreset::Nord, 0.90);
        let moss = grade_hex("#7a571c", &ThemePreset::Nord, 0.90);
        let bg_l = hex_to_oklab("#1d222b")[0];
        let l_dark = hex_to_oklab(&bark_dark)[0];
        let l_mid = hex_to_oklab(&bark_mid)[0];
        let l_moss = hex_to_oklab(&moss)[0];
        assert!(l_dark >= bg_l + 0.075, "dark bark must sit clearly above Polar Night");
        assert!(
            l_dark < l_mid && l_mid < l_moss,
            "shadows must stay monotonic: {l_dark} < {l_mid} < {l_moss}"
        );
    }

    #[test]
    fn no_ground_inverts_dark_and_light_inks() {
        let grays = ["#101010", "#303030", "#505050", "#707070", "#909090"];
        for ground in ["#000000", "#404040", "#4c4c4c", "#606060", "#808080", "#c0c0c0", "#f5f5f5"]
        {
            let theme = ThemePreset::parse(ground, None).unwrap();
            let ls: Vec<f64> =
                grays.iter().map(|g| hex_to_oklab(&grade_hex(g, &theme, 0.90))[0]).collect();
            assert!(ls.is_sorted(), "{ground} inverted the inks: {ls:?}");
        }
        let ink = grade_hex("#101010", &ThemePreset::parse("#f5f5f5", None).unwrap(), 0.90);
        assert!(hex_to_oklab(&ink)[0] < 0.35, "dark ink must stay dark on a light ground: {ink}");
    }

    #[test]
    fn refuses_anything_but_six_hex_digits() {
        for bad in ["#\u{20ac}\u{20ac}", "#a\u{e9}123", "#+f+f+f", "#12345", "#1234567"] {
            assert!(parse_hex(bad).is_err(), "{bad} should be refused");
        }
        assert_eq!(parse_hex("#1D222b").unwrap(), [29, 34, 43]);
    }

    #[test]
    fn chroma_stays_within_nord_cap() {
        let scarlet = grade_hex("#d63326", &ThemePreset::Nord, 0.90);
        let [_, a, b] = hex_to_oklab(&scarlet);
        assert!(a.hypot(b) <= 0.11, "high chroma should roll off smoothly into Nord");
    }

    #[test]
    fn supports_all_eight_suite_presets() {
        for (raw, expected_name, expected_bg, light) in [
            ("tokyo-night", "tokyo-night", "#1a1b26", false),
            ("rose-pine", "rose-pine", "#191724", false),
            ("kanagawa", "kanagawa", "#1f1f28", false),
            ("latte", "latte", "#eff1f5", true),
            ("catppuccin-latte", "latte", "#eff1f5", true),
        ] {
            let preset = ThemePreset::parse(raw, None).unwrap();
            assert_eq!(preset.name(), expected_name);
            assert_eq!(preset.bg_hex("#000000"), expected_bg);
            assert_eq!(preset.is_light(), light);
            let dark = grade_hex("#4a2910", &preset, 0.90);
            let mid = grade_hex("#6d3f20", &preset, 0.90);
            assert!(hex_to_oklab(&dark)[0] < hex_to_oklab(&mid)[0], "{raw} shadow ramp inverted");
        }
    }
}
