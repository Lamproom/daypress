//! Forgiving reader for Waybar's `config.jsonc`: where the bar is and where
//! the lamp sits on it, so the drawer opens next to the lamp on compositors
//! that don't say where the cursor is.

use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct BarLayout {
    pub position: Option<String>,
    pub height: Option<u32>,
    pub along: Option<f64>,
}

impl BarLayout {
    pub fn hint(&self) -> bar_anchor::BarHint {
        let edge = self.position.as_deref().map(|p| match p {
            "bottom" => bar_anchor::Edge::Bottom,
            "left" => bar_anchor::Edge::Left,
            "right" => bar_anchor::Edge::Right,
            _ => bar_anchor::Edge::Top,
        });
        bar_anchor::BarHint { edge, size: self.height.map(f64::from), along: self.along }
    }
}

pub fn config_path() -> Option<PathBuf> {
    let dir = crate::paths::waybar_dir();
    ["config.jsonc", "config"].iter().map(|n| dir.join(n)).find(|p| p.exists())
}

pub fn load_layout() -> Option<BarLayout> {
    std::fs::read_to_string(config_path()?).ok().map(|t| parse_config(&t))
}

/// JSONC to JSON: comments and trailing commas removed, strings left alone.
fn strip_jsonc(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    let mut in_str = false;
    while let Some(c) = chars.next() {
        if in_str {
            out.push(c);
            match c {
                '\\' => out.extend(chars.next()),
                '"' => in_str = false,
                _ => {}
            }
            continue;
        }
        match c {
            '"' => {
                in_str = true;
                out.push(c);
            }
            '/' if chars.peek() == Some(&'/') => while chars.next_if(|c| *c != '\n').is_some() {},
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut prev = ' ';
                for c in chars.by_ref() {
                    if prev == '*' && c == '/' {
                        break;
                    }
                    prev = c;
                }
                out.push(' ');
            }
            '}' | ']' => {
                let end = out.trim_end().len();
                if out[..end].ends_with(',') {
                    out.truncate(end - 1);
                }
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

pub fn parse_config(raw: &str) -> BarLayout {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&strip_jsonc(raw)) else {
        return BarLayout::default();
    };
    let has_lamp = |bar: &serde_json::Value, key: &str| -> bool {
        bar.get(key)
            .and_then(|v| v.as_array())
            .is_some_and(|arr| arr.iter().any(|x| x.as_str() == Some("custom/daypress")))
    };
    let sides = ["modules-left", "modules-center", "modules-right"];
    let obj = match val.as_array() {
        Some(bars) => bars
            .iter()
            .find(|b| sides.iter().any(|s| has_lamp(b, s)))
            .or_else(|| bars.first())
            .unwrap_or(&val),
        None => &val,
    };
    let contains_daypress = |key: &str| has_lamp(obj, key);
    let position = obj.get("position").and_then(|v| v.as_str()).map(str::to_string);
    let height = obj.get("height").and_then(|v| v.as_u64()).and_then(|h| u32::try_from(h).ok());
    let along = if contains_daypress("modules-left") {
        Some(0.05)
    } else if contains_daypress("modules-center") {
        Some(0.5)
    } else if contains_daypress("modules-right") || obj.get("group/pill-lamps").is_some() {
        Some(0.86)
    } else {
        None
    };
    BarLayout { position, height, along }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_jsonc_with_block_comments_and_trailing_commas() {
        let l = parse_config(
            r#"/* bars */ [
              { "position": "left", "modules-left": ["clock",] },
              { "position": "bottom", // low
                "height": 40, /* "height": 9, */
                "format": "http://x /* not a comment */ ,]",
                "modules-right": ["custom/daypress",], },
            ]"#,
        );
        assert_eq!(l.position.as_deref(), Some("bottom"));
        assert_eq!(l.height, Some(40));
        assert_eq!(l.along, Some(0.86));
        assert_eq!(parse_config("nope"), BarLayout::default());
    }
}
