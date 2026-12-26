//! `daypress-board`: optional Wayland GTK4 layer-shell drawer for `daypress`.

#[cfg(target_os = "linux")]
mod drawer;
#[cfg(target_os = "linux")]
mod icons;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
mod raster;
#[cfg(target_os = "linux")]
mod runner;

fn main() -> std::process::ExitCode {
    #[cfg(target_os = "linux")]
    {
        let code = linux::run();
        std::process::ExitCode::from(code.clamp(0, 255) as u8)
    }
    #[cfg(not(target_os = "linux"))]
    {
        eprintln!("daypress-board requires Linux Wayland with gtk4-layer-shell");
        std::process::ExitCode::from(1)
    }
}
