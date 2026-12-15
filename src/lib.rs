// Linux-only test fixtures go unused where their tests are compiled out.
#![cfg_attr(all(test, not(target_os = "linux")), allow(dead_code, unused_imports))]
mod abs_pointer;
mod accessibility_guard;
mod agent_seat;
mod apps;
#[cfg(target_os = "linux")]
#[path = "atspi_tree.rs"]
mod atspi_tree_impl;
mod background_input;
mod cli;
mod command_runner;
#[cfg_attr(target_os = "macos", allow(dead_code))]
mod cosmic_helper;
mod devtools;
mod diagnostics_cache;
// On macOS only its shared types are used; the report is `macos::diagnostics`.
#[cfg_attr(target_os = "macos", allow(dead_code))]
#[path = "diagnostics.rs"]
mod diagnostics_impl;
mod ei_input;
mod gnome_extension;
mod http_listen;
mod hyprland_input;
mod identity;
pub mod indicator;
mod keyboard_keymap;
#[cfg(target_os = "macos")]
mod macos;
mod niri_clipboard;
mod pixelflux;
mod pointer_path;
mod remote_desktop;
mod repl;
mod screenshot_file;
#[path = "screenshot.rs"]
mod screenshot_impl;
mod server;
mod terminal;
#[cfg(test)]
mod test_sockets;
mod tree_encoding;
mod tree_spill;
mod virtual_pen;
mod windowing;
mod windows;
mod wlr_outputs;
mod x11_display;
mod ydotool;

// macOS: the AX tree stands in for AT-SPI under the name the server uses.
#[cfg(target_os = "macos")]
use macos::ax_tree as atspi_tree_impl;

pub mod atspi_tree {
    pub(crate) use crate::atspi_tree_impl::{
        accessibility_chrome_context, element_role_states_actions, focus_element,
        focused_element_summary_in_app, insert_text_at_focus, insert_text_into_element,
        is_window_role, list_accessible_apps, object_ref_application_pid, object_ref_owner_pid,
        perform_action, perform_named_action, probe_focused_element, set_element_value,
        snapshot_accessibility_tree, snapshot_limits, AccessibleAppSummary, EditableTextSetOutcome,
        FocusProbe, FocusedElementSummary, FocusedTextInsert, ValueSetInvocation, UNKNOWN_ROLE,
    };
    pub use crate::atspi_tree_impl::{
        snapshot_tree, AccessibilityAction, AccessibilityNode, AccessibilityText,
        AccessibilityTextSelection, AccessibilityValue, Bounds,
    };
}

#[cfg(target_os = "linux")]
pub mod diagnostics {
    pub use crate::diagnostics_impl::{
        doctor_report, hydrate_session_bus_env, AccessibilityReport, CapabilityMap, Check,
        DoctorReport, InputReport, LastScreenshotCapture, PlatformReport, PortalReport,
        PreferredBackends, ReadinessReport, ScreenshotCaptureStatus, WindowingReport,
    };
    pub(crate) use crate::diagnostics_impl::{
        setup_accessibility_report, wtype_compatible_wayland_desktop, SetupReport,
    };
}

#[cfg(target_os = "macos")]
pub mod diagnostics {
    pub(crate) use crate::diagnostics_impl::wtype_compatible_wayland_desktop;
    pub use crate::diagnostics_impl::{
        hydrate_session_bus_env, Check, LastScreenshotCapture, ScreenshotCaptureStatus,
    };
    pub use crate::macos::diagnostics::{
        doctor_report, setup_accessibility_report, DoctorReport, PermissionReport, PlatformReport,
        ReadinessReport, SetupReport, WindowingReport,
    };
}

pub mod screenshot {
    pub(crate) use crate::screenshot_impl::{
        capture_screenshot, prepare_screenshot_payload, ScreenshotCapture, ScreenshotOutputFormat,
        ScreenshotPayloadOptions, PORTAL_SOURCE,
    };
    pub use crate::screenshot_impl::{capture_screenshot_raw, RawScreenshotCapture};
}

#[doc(hidden)]
pub async fn run_cli_from_env() -> anyhow::Result<()> {
    cli::run_from_env().await
}
