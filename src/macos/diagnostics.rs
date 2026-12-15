//! macOS `doctor`: the TCC grants this binary holds (Accessibility for the
//! AX tree and input, Screen Recording for screenshots and window titles),
//! the window server and displays. `readiness` carries the fields the server
//! reads on Linux too, plus `ready`.

use crate::diagnostics_impl::{Check, LastScreenshotCapture, ScreenshotCaptureStatus};
use crate::windowing::backends::mac::{desktop_size, displays};
use crate::windowing::registry::probe_backends;
use schemars::JsonSchema;
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct DoctorReport {
    pub platform: PlatformReport,
    pub permissions: PermissionReport,
    pub windowing: WindowingReport,
    pub readiness: ReadinessReport,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct PlatformReport {
    pub os: String,
    pub os_version: Option<String>,
    pub arch: String,
    /// The binary TCC grants belong to when this process is its own
    /// responsible process (started by launchd, not by a terminal or app).
    pub executable: Option<String>,
    /// Active displays as `[x, y, width, height]` in points.
    pub displays: Vec<(i32, i32, u32, u32)>,
    /// The coordinate space screenshots and clicks share, from (0, 0).
    pub desktop_points: (u32, u32),
    pub screencapture: Check,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct PermissionReport {
    pub accessibility: Check,
    pub screen_recording: Check,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct WindowingReport {
    /// Window backend probes by id (on macOS only the window server).
    pub backends: BTreeMap<String, Check>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ReadinessReport {
    pub ready: bool,
    pub can_build_accessibility_tree: bool,
    pub can_query_windows: bool,
    pub can_focus_windows: bool,
    pub can_send_input: bool,
    pub can_capture_screenshots: bool,
    pub screenshot_capture_status: ScreenshotCaptureStatus,
    /// The most recent raw screenshot this server process attempted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_screenshot_capture: Option<LastScreenshotCapture>,
    pub recommended_next_step: String,
    pub blockers: Vec<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct SetupReport {
    pub before: DoctorReport,
    pub accessibility_command: Check,
    pub after: DoctorReport,
    pub changed_accessibility: bool,
    pub requires_target_app_restart: bool,
    pub message: String,
}

const SCREENSHOT_FAILED: &str =
    "Screenshot capture failed; screenshot_error has screencapture's answer.";
const READY_NEXT_STEP: &str =
    "Ready: Accessibility, Screen Recording, window targeting and CGEvent input are available.";

impl ReadinessReport {
    pub(crate) fn record_screenshot_result(&mut self, succeeded: bool) {
        self.can_capture_screenshots = succeeded;
        self.screenshot_capture_status = if succeeded {
            ScreenshotCaptureStatus::Verified
        } else {
            ScreenshotCaptureStatus::Failed
        };
        self.blockers.retain(|blocker| blocker != SCREENSHOT_FAILED);
        if !succeeded {
            self.blockers.push(SCREENSHOT_FAILED.to_string());
        }
        self.settle();
    }

    /// Nothing to note: macOS screenshots need no consent per capture.
    pub(crate) fn record_screenshot_skipped(&mut self) {}

    fn settle(&mut self) {
        self.ready = self.blockers.is_empty();
        self.recommended_next_step = self
            .blockers
            .first()
            .cloned()
            .unwrap_or_else(|| READY_NEXT_STEP.to_string());
    }
}

pub fn doctor_report() -> DoctorReport {
    let executable = std::env::current_exe()
        .ok()
        .map(|path| path.display().to_string());
    // SAFETY: a plain query of this process's TCC state.
    let trusted = unsafe { objc2_application_services::AXIsProcessTrusted() };
    let capture = objc2_core_graphics::CGPreflightScreenCaptureAccess();
    let windows = probe_backends();
    let grant = |pane: &str| {
        format!(
            "Grant {pane} to {} in System Settings → Privacy & Security → {pane}, and run it from launchd (scripts/macos-launchagent.sh) so the grant is its own; then restart the server.",
            executable.as_deref().unwrap_or("this binary")
        )
    };
    let mut blockers = Vec::new();
    if !trusted {
        blockers.push(grant("Accessibility"));
    }
    if !capture {
        blockers.push(grant("Screen Recording"));
    }
    let mut readiness = ReadinessReport {
        ready: false,
        can_build_accessibility_tree: trusted,
        can_query_windows: windows.iter().any(|probe| probe.can_list_windows),
        can_focus_windows: trusted && windows.iter().any(|probe| probe.can_focus_windows),
        can_send_input: trusted,
        can_capture_screenshots: capture,
        screenshot_capture_status: if capture {
            ScreenshotCaptureStatus::Unverified
        } else {
            ScreenshotCaptureStatus::Unavailable
        },
        last_screenshot_capture: None,
        recommended_next_step: String::new(),
        blockers,
    };
    readiness.settle();
    DoctorReport {
        platform: PlatformReport {
            os: std::env::consts::OS.to_string(),
            os_version: std::process::Command::new("/usr/bin/sw_vers")
                .arg("-productVersion")
                .output()
                .ok()
                .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string()),
            arch: std::env::consts::ARCH.to_string(),
            executable,
            displays: displays(),
            desktop_points: desktop_size(),
            screencapture: Check {
                ok: std::path::Path::new("/usr/sbin/screencapture").exists(),
                detail: "/usr/sbin/screencapture".to_string(),
            },
        },
        permissions: PermissionReport {
            accessibility: Check {
                ok: trusted,
                detail: format!("AXIsProcessTrusted={trusted}"),
            },
            screen_recording: Check {
                ok: capture,
                detail: format!("CGPreflightScreenCaptureAccess={capture}"),
            },
        },
        windowing: WindowingReport {
            backends: windows
                .into_iter()
                .map(|probe| {
                    (
                        probe.id.to_string(),
                        Check {
                            ok: probe.ok,
                            detail: probe.detail,
                        },
                    )
                })
                .collect(),
        },
        readiness,
    }
}

/// macOS has no switch to turn accessibility on: the grant is the user's,
/// in System Settings. This reports where it stands.
pub fn setup_accessibility_report() -> SetupReport {
    let before = doctor_report();
    let trusted = before.permissions.accessibility.ok;
    SetupReport {
        after: before.clone(),
        accessibility_command: Check {
            ok: trusted,
            detail: "macOS grants Accessibility only in System Settings → Privacy & Security → Accessibility".into(),
        },
        changed_accessibility: false,
        requires_target_app_restart: false,
        message: if trusted {
            "Accessibility is already granted to this binary.".into()
        } else {
            before
                .readiness
                .blockers
                .first()
                .cloned()
                .unwrap_or_default()
        },
        before,
    }
}
