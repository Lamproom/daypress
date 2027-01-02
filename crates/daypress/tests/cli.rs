//! The `daypress` binary against its own directories, with a stand-in for `awww`.
#![cfg(unix)]

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

struct Desk {
    root: PathBuf,
    apply: String,
}

impl Desk {
    fn new() -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!(
            "daypress-cli-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        for d in ["config", "state", "run", "cache", "home"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        // Small renders keep the tests quick.
        std::fs::write(root.join("config/config.toml"), "width = 64\nheight = 36\n").unwrap();
        Self { root, apply: "true".into() }
    }

    fn cmd(&self, args: &[&str]) -> Command {
        let plates = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plates");
        let mut c = Command::new(env!("CARGO_BIN_EXE_daypress"));
        c.args(args)
            .env("DAYPRESS_CONFIG_DIR", self.root.join("config"))
            .env("DAYPRESS_STATE_DIR", self.root.join("state"))
            .env("DAYPRESS_RUNTIME_DIR", self.root.join("run"))
            .env("DAYPRESS_CACHE_DIR", self.root.join("cache"))
            .env("DAYPRESS_PLATES_DIR", plates)
            .env("DAYPRESS_APPLY_CMD", &self.apply)
            .env("HOME", self.root.join("home"))
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("BAR_ANCHOR_STATE_DIR")
            .env_remove("XDG_CACHE_HOME")
            .env_remove("XDG_STATE_HOME")
            .stdin(Stdio::null());
        c
    }

    fn run(&self, args: &[&str]) -> Output {
        self.cmd(args).output().unwrap()
    }

    #[track_caller]
    fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    }

    #[track_caller]
    fn fails(&self, args: &[&str]) -> String {
        let out = self.run(args);
        let err = String::from_utf8(out.stderr).unwrap();
        assert_eq!(out.status.code(), Some(1), "{args:?}: {err}");
        assert!(err.starts_with("error: "), "{err}");
        err
    }

    fn state(&self) -> Value {
        match std::fs::read(self.root.join("state/state.json")) {
            Ok(raw) => serde_json::from_slice(&raw).unwrap(),
            Err(_) => Value::Null,
        }
    }

    fn current(&self) -> String {
        self.state()["current_plate"].as_str().unwrap_or_default().to_string()
    }
}

impl Drop for Desk {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn a_dry_run_only_renders() {
    let d = Desk::new();
    d.ok(&["apply", "--date", "2026-12-02"]);
    let (state, png) = (d.state(), std::fs::read(d.root.join("cache/current.png")).unwrap());
    let said = d.ok(&["apply", "--dry-run", "--date", "2026-12-24"]);
    assert!(said.starts_with("dry run: "), "{said}");
    assert_eq!(d.state(), state);
    assert_eq!(std::fs::read(d.root.join("cache/current.png")).unwrap(), png);
    assert!(d.root.join("cache/dry-run.png").is_file());
    let home: Vec<_> = std::fs::read_dir(d.root.join("home")).unwrap().collect();
    assert!(home.is_empty(), "an isolated run wrote to the home directory: {home:?}");
}

#[test]
fn applying_again_keeps_the_days_plate() {
    let d = Desk::new();
    d.ok(&["apply", "--date", "2027-01-15"]);
    let first = d.state();
    for _ in 0..3 {
        d.ok(&["apply", "--date", "2027-01-15"]);
        assert_eq!(d.state(), first);
    }
    d.ok(&["apply", "--date", "2027-01-16"]);
    assert_ne!(d.current(), first["current_plate"]);
}

#[test]
fn a_chosen_plate_holds_for_its_day_only() {
    let d = Desk::new();
    d.ok(&["apply", "--date", "2026-12-02", "--plate", "ginkgo-biloba"]);
    d.ok(&["apply", "--date", "2026-12-02"]);
    assert_eq!(d.current(), "ginkgo-biloba");
    d.ok(&["apply", "--date", "2027-12-02"]);
    assert_eq!(d.current(), "amanita-muscaria");
}

#[test]
fn commands_during_a_slow_apply_all_land() {
    let mut d = Desk::new();
    d.ok(&["apply", "--date", "2026-12-02"]);
    d.apply = "sleep 1".into();
    let mut slow = d.cmd(&["theme", "gruvbox"]).stdout(Stdio::null()).spawn().unwrap();
    std::thread::sleep(Duration::from_millis(300));
    d.ok(&["bias", "fern", "0"]);
    d.ok(&["ban", "taxus-baccata"]);
    d.ok(&["card", "off"]);
    assert!(slow.wait().unwrap().success());
    let st = d.state();
    assert_eq!(st["theme_override"], "gruvbox");
    assert_eq!(st["weights"]["fern"], 0);
    assert!(st["flagged"]["taxus-baccata"].is_string());
    assert_eq!(st["show_card_override"], false);
    assert_eq!(st["current_date"], "2026-12-02", "a new look is not a new day");
}

#[test]
fn a_failed_swap_is_reported_and_changes_nothing_else() {
    let mut d = Desk::new();
    d.ok(&["apply"]);
    let before = d.state();
    d.apply = "false".into();
    let png = std::fs::read(d.root.join("cache/current.png")).unwrap();
    d.fails(&["next"]);
    assert_eq!(std::fs::read(d.root.join("cache/current.png")).unwrap(), png);
    assert!(!d.root.join("cache/previous.png").exists());
    let mut after = d.state();
    assert!(after["last_error"].as_str().unwrap().contains("exited with"));
    after["last_error"] = Value::Null;
    assert_eq!(after, before);

    let current = d.current();
    d.fails(&["ban"]);
    assert!(d.state()["flagged"][&current].is_string(), "the flag outlives a failed swap");
    assert_eq!(d.current(), current);

    d.apply = "true".into();
    d.ok(&["next"]);
    assert_ne!(d.current(), current);
    assert_eq!(d.state()["last_error"], Value::Null);
}

#[test]
fn flagged_plates_cannot_be_put_back_by_name() {
    let d = Desk::new();
    d.ok(&["ban", "ginkgo-biloba"]);
    for args in [
        &["pin", "ginkgo-biloba"][..],
        &["pick", "ginkgo-biloba", "--day", "12-25"],
        &["apply", "--plate", "ginkgo-biloba"],
    ] {
        assert!(d.fails(args).contains("flagged"), "{args:?}");
    }
    d.ok(&["unban", "ginkgo-biloba"]);
    d.ok(&["pin", "ginkgo-biloba"]);
    assert_eq!(d.state()["pinned_plate"], "ginkgo-biloba");
    let tomorrow =
        chrono::Local::now().date_naive().succ_opt().unwrap().format("%m-%d").to_string();
    d.ok(&["pick", "taxus-baccata", &format!("--day={tomorrow}")]);
    assert_eq!(d.state()["pinned_plate"], "ginkgo-biloba", "another day's pick leaves the pin");
}

#[test]
fn the_calendar_shows_picks_until_they_are_cleared() {
    let d = Desk::new();
    d.ok(&["pick", "agave-parryi", "--day", "12-03"]);
    let line = |d: &Desk| {
        let cal = d.ok(&["calendar", "--month", "12"]);
        cal.lines().find(|l| l.trim_start().starts_with("12-03")).unwrap().to_string()
    };
    assert!(line(&d).contains("Agave parryi") && line(&d).contains("(picked)"));
    d.ok(&["unpick", "12-03"]);
    assert!(line(&d).contains("Polystichum"));
    assert!(!d.ok(&["calendar", "--month", "2"]).contains("12-01"));
}

#[test]
fn a_broken_setup_shows_everywhere() {
    for (file, text) in [
        ("config/config.toml", "theme = "),
        ("config/config.toml", "theme = 'nrod'"),
        ("state/state.json", ""),
    ] {
        let d = Desk::new();
        std::fs::write(d.root.join(file), text).unwrap();
        d.fails(&["apply"]);
        let doctor = d.run(&["doctor"]);
        assert!(!doctor.status.success());
        assert!(
            String::from_utf8_lossy(&doctor.stdout).contains("\nfail ")
                || doctor.stdout.starts_with(b"fail "),
            "{file} {text}"
        );

        let mut bar = d.cmd(&["bar"]).stdout(Stdio::piped()).spawn().unwrap();
        let mut first = String::new();
        std::io::BufRead::read_line(
            &mut std::io::BufReader::new(bar.stdout.take().unwrap()),
            &mut first,
        )
        .unwrap();
        bar.kill().unwrap();
        bar.wait().unwrap();
        let lamp: Value = serde_json::from_str(&first).unwrap();
        assert_eq!(lamp["class"], "error", "{file} {text}");
    }
}

#[test]
fn bad_input_is_an_error_not_a_panic_or_a_shrug() {
    let d = Desk::new();
    for args in [
        &["theme", "#\u{20ac}\u{20ac}"][..],
        &["theme", "#+f+f+f"],
        &["pick", "ginkgo-biloba", "--day", "13-99"],
        &["pick", "ginkgo-biloba", "--day", "12-5"],
        &["stock-check", "--min", "9999"],
        &["stock-check", "--min-days", "9999"],
        &["calendar", "--month", "13"],
        &["render", "ginkgo-biloba", "--out", "/dev/null", "--width", "100000"],
        &["status", "extra"],
        &["apply", "--theme", "nope"],
    ] {
        d.fails(args);
    }
    assert_eq!(d.state()["last_error"], Value::Null, "a typo is not a broken wallpaper");

    use std::os::unix::ffi::OsStrExt;
    let odd = d.cmd(&["unban"]).arg(std::ffi::OsStr::from_bytes(b"\xff")).output().unwrap();
    assert_eq!(odd.status.code(), Some(1));

    let mut piped = d.cmd(&["list"]).stdout(Stdio::piped()).spawn().unwrap();
    drop(piped.stdout.take());
    assert!(piped.wait().unwrap().success(), "a closed reader ends the listing quietly");
}

#[test]
fn theme_and_card_short_circuit_when_up_to_date() {
    let mut d = Desk::new();
    let log = d.root.join("apply.log");
    d.apply = format!("echo x >> '{}'", log.display());
    let calls = || std::fs::read_to_string(&log).map(|s| s.lines().count()).unwrap_or(0);

    d.ok(&["apply", "--date", "2026-12-02"]);
    assert_eq!(calls(), 1);
    let png = d.root.join("cache/current.png");
    let png_mtime = std::fs::metadata(&png).unwrap().modified().unwrap();

    // Setting an override that already matches the rendered output updates state without re-running apply_cmd.
    d.ok(&["theme", "nord"]);
    assert_eq!(d.state()["theme_override"], "nord");
    assert_eq!(calls(), 1);
    assert_eq!(std::fs::metadata(&png).unwrap().modified().unwrap(), png_mtime);

    // Repeating the same theme is a full no-op (does not rewrite state.json either).
    let state_mtime =
        std::fs::metadata(d.root.join("state/state.json")).unwrap().modified().unwrap();
    d.ok(&["theme", "nord"]);
    assert_eq!(calls(), 1);
    assert_eq!(std::fs::metadata(&png).unwrap().modified().unwrap(), png_mtime);
    assert_eq!(
        std::fs::metadata(d.root.join("state/state.json")).unwrap().modified().unwrap(),
        state_mtime
    );

    // Changing theme renders and applies once; repeating it is a no-op.
    d.ok(&["theme", "gruvbox"]);
    assert_eq!(calls(), 2);
    d.ok(&["theme", "gruvbox"]);
    assert_eq!(calls(), 2);

    // Same for card on/off.
    d.ok(&["card", "off"]);
    assert_eq!(calls(), 3);
    d.ok(&["card", "off"]);
    assert_eq!(calls(), 3);

    // Ad-hoc `apply --theme` updates the stamp, so `theme gruvbox` detects the mismatch and re-applies.
    d.ok(&["apply", "--date", "2026-12-02", "--theme", "latte"]);
    assert_eq!(calls(), 4);
    d.ok(&["theme", "gruvbox"]);
    assert_eq!(calls(), 5);

    // Deleting current.png forces a re-render even when overrides match.
    std::fs::remove_file(&png).unwrap();
    d.ok(&["card", "off"]);
    assert_eq!(calls(), 6);
    assert!(png.is_file());
}

#[test]
fn pinning_what_is_shown_only_saves_the_pin() {
    let mut d = Desk::new();
    let log = d.root.join("apply.log");
    d.apply = format!("echo x >> '{}'", log.display());
    d.ok(&["apply"]);
    let id = d.current();
    assert!(d.ok(&["pin", &id]).contains("already on the desktop"));
    assert_eq!(d.state()["pinned_plate"], id);
    assert_eq!(std::fs::read_to_string(&log).unwrap().lines().count(), 1);
    d.ok(&["apply"]);
    assert_eq!(std::fs::read_to_string(&log).unwrap().lines().count(), 2, "apply repairs");
}

#[test]
fn new_plates_follow_the_suites_theme() {
    let d = Desk::new();
    let suite = d.root.join("home/.local/state/lamproom");
    std::fs::create_dir_all(&suite).unwrap();
    let theme = |d: &Desk| {
        let raw = d.ok(&["status", "--json"]);
        serde_json::from_str::<Value>(&raw).unwrap()["theme"].clone()
    };
    assert_eq!(theme(&d), "nord");
    std::fs::write(suite.join("theme.json"), r#"{"theme":"paper"}"#).unwrap();
    assert_eq!(theme(&d), "warm-paper");
    d.ok(&["theme", "gruvbox"]);
    assert_eq!(theme(&d), "gruvbox");
    d.ok(&["theme", "lamproom"]);
    assert_eq!(theme(&d), "warm-paper");
}

#[test]
fn a_plate_nobody_replaced_is_reported() {
    let d = Desk::new();
    d.ok(&["apply", "--date", "2020-01-01"]);
    let status: Value = serde_json::from_str(&d.ok(&["status", "--json"])).unwrap();
    assert_eq!((&status["lamp"]["class"], &status["stale"]), (&"stale".into(), &true.into()));
    let doctor = d.run(&["doctor"]);
    assert_eq!(doctor.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&doctor.stdout).contains("\nfail today's plate"));
}
