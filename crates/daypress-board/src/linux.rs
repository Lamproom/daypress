//! Linux startup: one board per runtime folder and its control socket, the
//! one-drawer-at-a-time group, config and state watches, and a clean exit
//! on SIGTERM and SIGINT.

use crate::drawer::{Board, Msg, Tab};
use bar_anchor::control::{self, Claim};
use bar_anchor::{Anchor, boot};
use daypress_core::config::Config;
use daypress_core::paths;
use gtk::prelude::*;
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::SystemTime;

/// One line on the control socket: `{"cmd":"toggle","anchor":...}`.
#[derive(Deserialize)]
struct ControlMsg {
    cmd: String,
    #[serde(default)]
    anchor: Option<Anchor>,
}

struct CliOpts {
    anchor: Option<Anchor>,
    shot: Option<(String, Tab)>,
}

/// `Err` is the exit code to stop with: the arguments asked for no drawer.
fn parse_args(args: &[String]) -> Result<CliOpts, i32> {
    let usage = |msg: &str| {
        eprintln!("daypress-board: {msg}");
        Err(2)
    };
    let mut opts = CliOpts { anchor: None, shot: None };
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                println!(
                    "daypress-board [--anchor <json>] [--shot <out.png> [today|calendar|catalog]]"
                );
                return Err(0);
            }
            "--anchor" => {
                i += 1;
                let Some(raw) = args.get(i) else { return usage("--anchor needs JSON") };
                match serde_json::from_str(raw) {
                    Ok(a) => opts.anchor = a,
                    Err(e) => return usage(&format!("--anchor: {e}")),
                }
            }
            "--shot" => {
                i += 1;
                let Some(out) = args.get(i).filter(|a| !a.starts_with('-')) else {
                    return usage("--shot needs an output file");
                };
                let tab = match args.get(i + 1).filter(|a| !a.starts_with('-')) {
                    Some(name) => {
                        i += 1;
                        match name.as_str() {
                            "today" => Tab::Today,
                            "calendar" | "cal" => Tab::Calendar,
                            "catalog" | "library" => Tab::Catalog,
                            other => return usage(&format!("unknown tab `{other}`")),
                        }
                    }
                    None => Tab::Today,
                };
                opts.shot = Some((out.clone(), tab));
            }
            other => return usage(&format!("unknown flag `{other}`")),
        }
        i += 1;
    }
    Ok(opts)
}

pub fn load_config() -> Config {
    Config::load(&paths::config_file()).unwrap_or_default()
}

/// What the drawer shows comes from these.
fn watched_files() -> Vec<PathBuf> {
    vec![
        paths::state_file(),
        paths::resolve_plates_dir(&load_config()).join("almanac.toml"),
        paths::config_file(),
    ]
}

/// Whether `out` was written since `t`: the screenshot was saved.
fn saved_since(out: &Path, t: SystemTime) -> bool {
    std::fs::metadata(out).and_then(|m| m.modified()).is_ok_and(|m| m >= t)
}

pub fn run() -> i32 {
    if boot::version_flag("daypress-board", env!("CARGO_PKG_VERSION")) {
        return 0;
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let CliOpts { anchor, shot } = match parse_args(&args) {
        Ok(o) => o,
        Err(code) => return code,
    };

    // One board per runtime dir; another one that starts hands its request
    // to it and stops.
    let server = if shot.is_some() {
        None
    } else {
        let sock = paths::board_socket();
        match control::claim(&sock, &paths::board_lock()) {
            Ok(Claim::Ours(server)) => Some(server),
            Ok(Claim::Taken) => {
                let show = serde_json::json!({ "cmd": "show", "anchor": anchor });
                return control::hand_over(&sock, &show);
            }
            Err(e) => {
                eprintln!("daypress-board: control socket: {e}");
                return 1;
            }
        }
    };

    let started = SystemTime::now();
    let shot_out = shot.as_ref().map(|(out, _)| PathBuf::from(out));
    let app = boot::application("io.github.nathanielinman.Daypress");
    let (tx, rx) = async_channel::unbounded::<Msg>();

    boot::on_activate_once(&app, move |app| {
        let board = Board::new(app, tx.clone(), shot.is_some());
        boot::on_terminate({
            let (board, app) = (board.clone(), app.clone());
            move || board.quit(&app)
        });
        if let Some((out, tab)) = shot {
            let b = board.clone();
            boot::run_loop(rx, (), move |msg| b.handle(msg));
            board.shoot(out.into(), tab, app.clone());
            return;
        }

        // An isolated run leaves the installed drawers alone.
        let drawers = (!paths::is_isolated())
            .then(|| {
                boot::join_drawers_when("daypress", board.open_flag(), &tx, || {
                    Msg::OtherDrawerOpened
                })
            })
            .flatten();
        board.enable_idle_exit(app, std::time::Duration::from_secs(600));
        if let Some(server) = server {
            let tx = tx.clone();
            server.serve(move |c: ControlMsg| {
                let msg = match c.cmd.as_str() {
                    "refresh" => Msg::Refresh,
                    _ => Msg::Control { cmd: c.cmd, anchor: c.anchor },
                };
                tx.send_blocking(msg).is_ok()
            });
        }
        let watches = boot::watch_files(watched_files(), {
            let board = Rc::downgrade(&board);
            move || {
                if let Some(b) = board.upgrade() {
                    b.handle(Msg::Refresh);
                }
            }
        });

        board.handle(Msg::Control { cmd: "show".into(), anchor });
        let b = board.clone();
        boot::run_loop(rx, (drawers, watches), move |msg| b.handle(msg));
    });

    let code: i32 = app.run_with_args::<&str>(&[]).into();
    // The screenshot says when it can't be saved, and this says it in the
    // exit code.
    match shot_out {
        Some(out) if !saved_since(&out, started) => code.max(1),
        _ => code,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(raw: &[&str]) -> Result<CliOpts, i32> {
        parse_args(&raw.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn reads_a_shot_and_its_tab() {
        let shot = |raw: &[&str]| parse(raw).ok().and_then(|o| o.shot);
        assert!(shot(&["--shot", "a.png"]) == Some(("a.png".into(), Tab::Today)));
        assert!(shot(&["--shot", "a.png", "catalog"]) == Some(("a.png".into(), Tab::Catalog)));
        assert!(shot(&[]).is_none() && parse(&[]).is_ok());
    }

    #[test]
    fn refuses_what_it_does_not_understand() {
        for raw in [
            &["--shot"][..],
            &["--shot", "--anchor", "x"],
            &["--shot", "a.png", "nope"],
            &["--anchor"],
            &["--anchor", "x"],
            &["extra"],
        ] {
            assert_eq!(parse(raw).err(), Some(2), "{raw:?}");
        }
    }
}
