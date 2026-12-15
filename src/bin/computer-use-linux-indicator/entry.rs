//! The indicator draws on Wayland layer-shell surfaces, so it only exists on
//! Linux; elsewhere this binary just says so.
use std::process::ExitCode;

#[cfg(target_os = "linux")]
#[path = "main.rs"]
mod indicator;

#[cfg(target_os = "linux")]
fn main() -> ExitCode {
    indicator::main()
}

#[cfg(not(target_os = "linux"))]
fn main() -> ExitCode {
    eprintln!("computer-use-linux-indicator needs a Linux Wayland session");
    ExitCode::FAILURE
}
