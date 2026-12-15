//! The `app` tool: launch an app by name, switch to its window, or move and
//! resize it. Nothing goes through a shell: names are passed as arguments.

use crate::windowing::registry;
use crate::windows::{focus_window_target, list_windows, resolve_window_target, WindowTarget};
use anyhow::{bail, Context, Result};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
pub(crate) struct AppParams {
    /// launch, switch or resize.
    pub mode: String,
    /// App name (Safari, Firefox); a bundle id on macOS, a desktop entry or
    /// program on Linux. Needed by launch and switch.
    #[serde(default)]
    pub name: Option<String>,
    /// Window to resize (list_windows); default: name's window, else the
    /// focused window.
    #[serde(default)]
    pub window_id: Option<u64>,
    /// New left edge (resize), in screen pixels (points on macOS).
    #[serde(default)]
    pub x: Option<i32>,
    /// New top edge (resize).
    #[serde(default)]
    pub y: Option<i32>,
    /// New width (resize).
    #[serde(default)]
    pub width: Option<i32>,
    /// New height (resize).
    #[serde(default)]
    pub height: Option<i32>,
}

pub(crate) async fn app_action(params: &AppParams) -> std::result::Result<String, String> {
    let name = params
        .name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty());
    match params.mode.trim().to_ascii_lowercase().as_str() {
        "launch" => {
            let name = name.ok_or("mode=launch needs name")?;
            launch_app(name).await.map_err(|error| format!("{error:#}"))
        }
        "switch" => {
            let name = name.ok_or("mode=switch needs name")?;
            let mut last_error = String::new();
            for target in app_window_targets(name) {
                match focus_window_target(&target).await {
                    Ok(focus) => {
                        let window = focus
                            .focused_window
                            .as_ref()
                            .unwrap_or(&focus.requested_window);
                        return Ok(format!(
                            "switched to {} window {} \"{}\" ({})",
                            window.wm_class.as_deref().unwrap_or(name),
                            window.window_id,
                            window.title.as_deref().unwrap_or_default(),
                            focus.note
                        ));
                    }
                    Err(error) => last_error = format!("{error:#}"),
                }
            }
            Err(format!("no window of {name}: {last_error}"))
        }
        "resize" => {
            let position = params.x.zip(params.y);
            let size = params.width.zip(params.height);
            if position.is_none() && size.is_none() {
                return Err("mode=resize needs x and y, width and height, or both".to_string());
            }
            let windows = list_windows().await.map_err(|error| format!("{error:#}"))?;
            let window = match (params.window_id, name) {
                (Some(id), _) => windows.iter().find(|window| window.window_id == id),
                (None, Some(name)) => app_window_targets(name)
                    .iter()
                    .find_map(|target| resolve_window_target(&windows, target).ok()),
                (None, None) => windows.iter().find(|window| window.focused),
            }
            .ok_or("no such window; check list_windows")?;
            let mut done = Vec::new();
            if let Some((x, y)) = position {
                done.push(
                    registry::move_window(window, x, y)
                        .await
                        .map_err(|error| format!("{error:#}"))?,
                );
            }
            if let Some((width, height)) = size {
                done.push(
                    registry::resize_window(window, width, height)
                        .await
                        .map_err(|error| format!("{error:#}"))?,
                );
            }
            Ok(done.join(" "))
        }
        other => Err(format!(
            "unknown mode {other:?}: use launch, switch or resize"
        )),
    }
}

/// Window targets that may name an app: its pid (macOS), its class or app
/// name, its app id, then its title.
fn app_window_targets(name: &str) -> Vec<WindowTarget> {
    #[cfg(target_os = "macos")]
    let by_pid = crate::macos::ax_tree::match_app(name).map(|pid| WindowTarget {
        pid: Some(pid),
        ..WindowTarget::default()
    });
    #[cfg(not(target_os = "macos"))]
    let by_pid = None;
    by_pid
        .into_iter()
        .chain([
            WindowTarget {
                wm_class: Some(name.to_string()),
                ..WindowTarget::default()
            },
            WindowTarget {
                app_id: Some(name.to_string()),
                ..WindowTarget::default()
            },
            WindowTarget {
                title: Some(name.to_string()),
                ..WindowTarget::default()
            },
        ])
        .collect()
}

/// Launches an app by name (or bundle id on macOS, desktop id or program on
/// Linux). On macOS it opens in the background (`open -g`) and becomes the
/// agent's target app; the user's frontmost app keeps focus.
async fn launch_app(name: &str) -> Result<String> {
    if name.contains('\0') {
        bail!("pass the app's name");
    }
    launch(name).await
}

#[cfg(target_os = "macos")]
async fn launch(name: &str) -> Result<String> {
    use crate::macos::ax_tree::{has_windows, match_app, running_apps, set_target};
    let bundle_like =
        name.contains('.') && !name.contains(char::is_whitespace) && !name.contains('/');
    let flag = if bundle_like { "-b" } else { "-a" };
    let output = tokio::process::Command::new("/usr/bin/open")
        .args(["-g", flag, name])
        .output()
        .await
        .context("could not run open")?;
    if !output.status.success() {
        bail!(
            "could not open {name}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let started = std::time::Instant::now();
    while started.elapsed() < std::time::Duration::from_secs(10) {
        let found =
            match_app(name).and_then(|pid| running_apps().into_iter().find(|app| app.pid == pid));
        // Running is not ready: wait for a window AX can read, so the next
        // get_app_state finds the app instead of failing.
        if let Some(app) = found.filter(|app| has_windows(app.pid)) {
            set_target(app.pid);
            return Ok(format!(
                "opened {} (pid {}) in the background; it is now the agent's app",
                app.name, app.pid
            ));
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    Ok(format!(
        "asked macOS to open {name}; it has not shown up as a running app yet, check list_apps"
    ))
}

#[cfg(not(target_os = "macos"))]
async fn launch(name: &str) -> Result<String> {
    use std::process::Stdio;
    // A desktop entry first (gtk-launch firefox), else the program itself.
    let desktop = !name.contains('/')
        && tokio::process::Command::new("gtk-launch")
            .arg(name)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await
            .is_ok_and(|status| status.success());
    if desktop {
        return Ok(format!("launched desktop entry {name}"));
    }
    if name.contains(char::is_whitespace) {
        bail!("{name:?} is not a desktop entry; pass a program name without arguments");
    }
    let child = tokio::process::Command::new(name)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .with_context(|| format!("could not start {name}"))?;
    Ok(format!(
        "started {name} (pid {})",
        child.id().unwrap_or_default()
    ))
}
