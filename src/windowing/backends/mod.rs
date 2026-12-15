// Only the window server answers on macOS; the Linux backends stay compiled.
#![cfg_attr(target_os = "macos", allow(dead_code))]
pub mod cosmic;
pub mod gnome;
pub mod hyprland;
pub mod i3;
pub mod kwin;
pub mod labwc;
#[cfg(target_os = "macos")]
pub mod mac;
pub mod niri;
pub mod umbriel;
pub mod wlr_foreign_toplevel;
pub mod x11;
