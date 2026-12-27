//! Strict argument reading: everything given must be understood.

use anyhow::{Context, Result, bail};
use std::str::FromStr;

pub struct Args {
    pub command: String,
    rest: Vec<String>,
}

impl Args {
    pub fn new(command: &str, rest: &[String]) -> Self {
        Self { command: command.to_string(), rest: rest.to_vec() }
    }

    /// Whether `name` was given.
    pub fn flag(&mut self, name: &str) -> bool {
        let before = self.rest.len();
        self.rest.retain(|a| a != name);
        self.rest.len() != before
    }

    /// The value of `name`, as `--name value` or `--name=value`.
    pub fn value(&mut self, name: &str) -> Result<Option<String>> {
        let prefix = format!("{name}=");
        let Some(i) = self.rest.iter().position(|a| a == name || a.starts_with(&prefix)) else {
            return Ok(None);
        };
        let arg = self.rest.remove(i);
        if let Some(v) = arg.strip_prefix(&prefix) {
            return Ok(Some(v.to_string()));
        }
        if i >= self.rest.len() {
            bail!("missing value for {name}");
        }
        Ok(Some(self.rest.remove(i)))
    }

    pub fn number<T>(&mut self, name: &str) -> Result<Option<T>>
    where
        T: FromStr,
        T::Err: std::error::Error + Send + Sync + 'static,
    {
        self.value(name)?
            .map(|v| v.parse().with_context(|| format!("{name} `{v}` is not a whole number")))
            .transpose()
    }

    pub fn float(&mut self, name: &str) -> Result<Option<f64>> {
        self.value(name)?
            .map(|v| {
                let n: f64 =
                    v.parse().with_context(|| format!("{name} `{v}` is not a valid number"))?;
                if !n.is_finite() {
                    bail!("{name} `{v}` is not a finite number");
                }
                Ok(n)
            })
            .transpose()
    }

    /// The next argument that isn't a flag. Read flags and values first.
    pub fn positional(&mut self) -> Option<String> {
        let i = self.rest.iter().position(|a| !a.starts_with("--"))?;
        Some(self.rest.remove(i))
    }

    /// Refuse whatever is left.
    pub fn finish(self) -> Result<()> {
        if let Some(extra) = self.rest.first() {
            bail!("unexpected argument `{extra}` for `daypress {}`", self.command);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(raw: &[&str]) -> Args {
        Args::new("pick", &raw.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn reads_both_value_forms_in_any_order() {
        for raw in [["--day", "12-25", "yew"], ["yew", "--day", "12-25"]] {
            let mut a = args(&raw);
            assert_eq!(a.value("--day").unwrap().as_deref(), Some("12-25"));
            assert_eq!(a.positional().as_deref(), Some("yew"));
            a.finish().unwrap();
        }
        let mut a = args(&["yew", "--day=12-25"]);
        assert_eq!(a.value("--day").unwrap().as_deref(), Some("12-25"));
    }

    #[test]
    fn refuses_leftovers_and_missing_values() {
        assert!(args(&["--min", "9999"]).finish().is_err());
        assert!(args(&["--day"]).value("--day").is_err());
        assert!(args(&["--month", "x"]).number::<u32>("--month").is_err());
        assert!(args(&["--alphamax", "x"]).float("--alphamax").is_err());
        assert!(args(&["--alphamax", "NaN"]).float("--alphamax").is_err());
        assert_eq!(args(&["--alphamax", "0.55"]).float("--alphamax").unwrap(), Some(0.55));
        let mut a = args(&["yew", "extra"]);
        a.positional();
        assert!(a.finish().is_err());
    }
}
