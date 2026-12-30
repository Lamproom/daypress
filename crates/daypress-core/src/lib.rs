//! Core logic for Daypress: configuration, XDG paths, 12-month botanical almanac,
//! deterministic daily selection, OKLCH grading, SVG rendering, de-matted vector
//! tracing, and Waybar integration.

pub mod almanac;
pub mod config;
pub mod desk;
pub mod fsutil;
pub mod lamp;
pub mod oklch;
pub mod paths;
pub mod render;
pub mod state;
pub mod trace;
pub mod waybar;
