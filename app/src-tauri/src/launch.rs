//! Opening web pages in the user's browser.
//!
//! Asks the XDG desktop portal first, so the desktop session starts the browser
//! in its own environment. Starting it as our child breaks inside the AppImage:
//! the AppImage runtime points `LD_LIBRARY_PATH`, `PATH` and friends into the
//! bundle, so the browser loads the bundled libraries instead of the system's
//! and dies on startup (Brave: "version `NSS_3.126' not found"). `xdg-open`
//! still exits 0, so nothing reports the failure.
//!
//! Where no portal answers, falls back to `xdg-open` run in the environment
//! Cirrust was started with, minus the AppImage's bundle paths and minus the
//! toolkit overrides `lib.rs` sets for our own window.

use crate::error::{AppError, AppResult};
use ashpd::desktop::open_uri::OpenFileRequest;
use ashpd::desktop::ResponseError;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use tauri::WebviewWindow;
use url::Url;

/// The environment as Cirrust received it, before `lib.rs` adds its overrides.
static STARTUP_ENV: OnceLock<Vec<(OsString, OsString)>> = OnceLock::new();

/// How long to wait for `xdg-open` to report a missing handler. Some of its
/// fallbacks run the browser in the foreground, so it may never return.
const XDG_OPEN_GRACE: Duration = Duration::from_secs(3);

/// Record the environment for the programs we launch. Call before `lib.rs`
/// changes any variable.
pub fn remember_startup_env() {
    let _ = STARTUP_ENV.set(std::env::vars_os().collect());
}

/// `vars` with every path that points into the AppImage's mount (`APPDIR`)
/// removed from `:`-separated values. A variable left with no paths is
/// dropped. Outside an AppImage, `vars` is returned unchanged.
fn without_bundle_paths(vars: Vec<(OsString, OsString)>) -> Vec<(OsString, OsString)> {
    let in_appimage = vars.iter().any(|(k, _)| k == "APPIMAGE");
    let bundle = vars
        .iter()
        .find(|(k, _)| k == "APPDIR")
        .map(|(_, v)| Path::new(v).to_path_buf())
        .filter(|dir| in_appimage && dir.is_absolute() && dir.parent().is_some());
    let Some(bundle) = bundle else { return vars };
    let in_bundle = |part: &&[u8]| Path::new(OsStr::from_bytes(part)).starts_with(&bundle);

    vars.into_iter()
        .filter_map(|(key, value)| {
            let parts: Vec<&[u8]> = value.as_bytes().split(|&b| b == b':').collect();
            if !parts.iter().any(in_bundle) {
                return Some((key, value));
            }
            let kept: Vec<&[u8]> = parts.into_iter().filter(|p| !in_bundle(p)).collect();
            if kept.iter().all(|p| p.is_empty()) {
                return None;
            }
            Some((key, OsString::from_vec(kept.join(&b':'))))
        })
        .collect()
}

/// The environment for a program that should run as if the desktop started it.
fn launch_env() -> Vec<(OsString, OsString)> {
    let startup = STARTUP_ENV
        .get()
        .cloned()
        .unwrap_or_else(|| std::env::vars_os().collect());
    without_bundle_paths(startup)
}

async fn open_via_portal(window: &WebviewWindow, url: &Url) -> Result<(), ashpd::Error> {
    OpenFileRequest::default()
        .identifier(crate::picker::portal_parent(window))
        .send_uri(url)
        .await?
        .response()
}

async fn open_via_xdg_open(url: &Url) -> AppResult<()> {
    let mut command = Command::new("xdg-open");
    command
        .arg(url.as_str())
        .env_clear()
        .envs(launch_env())
        .stdin(Stdio::null());

    tokio::task::spawn_blocking(move || {
        let mut child = command
            .spawn()
            .map_err(|e| AppError::msg(format!("couldn't run xdg-open: {e}")))?;
        let deadline = Instant::now() + XDG_OPEN_GRACE;
        while Instant::now() < deadline {
            let exited = child
                .try_wait()
                .map_err(|e| AppError::msg(format!("couldn't wait for xdg-open: {e}")))?;
            if let Some(status) = exited {
                return if status.success() {
                    Ok(())
                } else {
                    Err(AppError::msg(format!("xdg-open failed ({status})")))
                };
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        // Still running: reap it whenever it ends.
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    })
    .await
    .map_err(|e| AppError::msg(format!("xdg-open task failed: {e}")))?
}

/// Open an http(s) URL in the user's default browser.
#[tauri::command]
pub async fn open_in_browser(window: WebviewWindow, url: String) -> AppResult<()> {
    let url = Url::parse(&url)?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(AppError::msg(format!(
            "refusing to open a {} link in the browser",
            url.scheme()
        )));
    }
    match open_via_portal(&window, &url).await {
        Ok(()) => Ok(()),
        Err(ashpd::Error::Response(ResponseError::Cancelled)) => {
            Err(AppError::msg("no browser was chosen"))
        }
        Err(e) => {
            log::warn!("browser portal unavailable, using xdg-open: {e}");
            open_via_xdg_open(&url).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::without_bundle_paths;
    use std::ffi::OsString;

    fn env(pairs: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
        pairs.iter().map(|(k, v)| ((*k).into(), (*v).into())).collect()
    }

    fn get<'a>(vars: &'a [(OsString, OsString)], key: &str) -> Option<&'a str> {
        vars.iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.to_str().unwrap())
    }

    #[test]
    fn scrubs_the_appimage_bundle() {
        let m = "/tmp/.mount_cirrusAb12";
        let vars = without_bundle_paths(env(&[
            ("APPIMAGE", "/home/me/.local/bin/cirrust"),
            ("APPDIR", m),
            ("HOME", "/home/me"),
            ("PATH", &format!("{m}/usr/bin/:{m}/usr/sbin/:/usr/local/bin:/usr/bin")),
            ("LD_LIBRARY_PATH", &format!("{m}/usr/lib/:{m}/usr/lib/x86_64-linux-gnu/")),
            ("XDG_DATA_DIRS", &format!("{m}/usr/share/:{m}/usr/share:/usr/share:/usr/local/share")),
            ("GTK_PATH", &format!("{m}//usr/lib/gtk-3.0")),
            ("GST_PLUGIN_SYSTEM_PATH_1_0", &format!("{m}/usr/lib/gstreamer-1.0:")),
            // A sibling mount whose name merely starts like ours is not ours.
            ("OTHER", &format!("{m}X/usr/lib")),
        ]));

        assert_eq!(get(&vars, "PATH"), Some("/usr/local/bin:/usr/bin"));
        assert_eq!(get(&vars, "XDG_DATA_DIRS"), Some("/usr/share:/usr/local/share"));
        assert_eq!(get(&vars, "LD_LIBRARY_PATH"), None);
        assert_eq!(get(&vars, "GTK_PATH"), None);
        assert_eq!(get(&vars, "GST_PLUGIN_SYSTEM_PATH_1_0"), None);
        assert_eq!(get(&vars, "APPDIR"), None);
        assert_eq!(get(&vars, "HOME"), Some("/home/me"));
        assert_eq!(get(&vars, "OTHER"), Some("/tmp/.mount_cirrusAb12X/usr/lib"));
    }

    #[test]
    fn leaves_other_installs_alone() {
        // Without APPIMAGE this is a deb/Flatpak/dev run: APPDIR means nothing.
        let original = env(&[("APPDIR", "/usr"), ("PATH", "/usr/bin:/bin")]);
        assert_eq!(without_bundle_paths(original.clone()), original);
    }
}
