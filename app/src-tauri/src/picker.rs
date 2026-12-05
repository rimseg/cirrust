//! Native folder picker.
//!
//! Asks the XDG desktop portal first, which shows the desktop's own dialog as a
//! Wayland-native window (KDE's on Plasma, GNOME's on GNOME), even though the
//! app window itself runs on XWayland (see `lib.rs`). Falls back to the GTK
//! picker on systems without a working portal.
//!
//! This is a dedicated command rather than `tauri-plugin-dialog`'s `xdg-portal`
//! feature because that feature sends every message dialog through `zenity`:
//! where zenity isn't installed, each `ask()` silently answers "no".

use ashpd::desktop::file_chooser::OpenFileRequest;
use ashpd::desktop::ResponseError;
use ashpd::{Error, WindowIdentifier};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use tauri::WebviewWindow;
use tauri_plugin_dialog::DialogExt;
use tokio::sync::oneshot;
use url::Url;

/// The local path behind a portal result. `None` for anything the sync engine
/// couldn't use: a non-`file:` URI or a path that isn't valid UTF-8.
fn local_path(uri: &Url) -> Option<String> {
    uri.to_file_path().ok()?.into_os_string().into_string().ok()
}

/// The app window as a portal parent, so the dialog stacks above it. Only X11
/// windows can be named without extra Wayland plumbing; the app runs on
/// XWayland unless `GDK_BACKEND` is overridden, and no parent is merely less
/// tidy, not broken.
pub(crate) fn portal_parent(window: &WebviewWindow) -> Option<WindowIdentifier> {
    match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Xlib(handle) => Some(WindowIdentifier::from_xid(handle.window)),
        _ => None,
    }
}

/// `Ok(None)` means the user cancelled; `Err` means the portal itself failed.
async fn pick_via_portal(
    window: &WebviewWindow,
    title: Option<&str>,
) -> Result<Option<String>, Error> {
    let request = OpenFileRequest::default()
        .identifier(portal_parent(window))
        .directory(true)
        .multiple(false)
        .title(title)
        .send()
        .await?;
    match request.response() {
        Ok(selection) => Ok(selection.uris().first().and_then(local_path)),
        Err(Error::Response(ResponseError::Cancelled)) => Ok(None),
        Err(e) => Err(e),
    }
}

async fn pick_via_gtk(window: &WebviewWindow, title: Option<&str>) -> Option<String> {
    let mut dialog = window.dialog().file().set_parent(window);
    if let Some(title) = title {
        dialog = dialog.set_title(title);
    }
    let (tx, rx) = oneshot::channel();
    dialog.pick_folder(move |folder| {
        let _ = tx.send(folder);
    });
    rx.await
        .ok()??
        .into_path()
        .ok()?
        .into_os_string()
        .into_string()
        .ok()
}

/// Let the user choose a local folder. Returns `None` when they cancel.
#[tauri::command]
pub async fn pick_folder(window: WebviewWindow, title: Option<String>) -> Option<String> {
    let title = title.as_deref();
    match pick_via_portal(&window, title).await {
        Ok(folder) => folder,
        Err(e) => {
            log::warn!("folder portal unavailable, using the GTK picker: {e}");
            pick_via_gtk(&window, title).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::local_path;
    use url::Url;

    #[test]
    fn decodes_portal_uris() {
        let uri = Url::parse("file:///home/me/Meine%20Dateien/M%C3%BCsik").unwrap();
        assert_eq!(
            local_path(&uri).as_deref(),
            Some("/home/me/Meine Dateien/Müsik")
        );
    }

    #[test]
    fn refuses_remote_locations() {
        let uri = Url::parse("sftp://host/srv/share").unwrap();
        assert_eq!(local_path(&uri), None);
    }
}
