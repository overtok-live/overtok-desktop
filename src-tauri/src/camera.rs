//! The camera window (ADR 0070): the dashboard's camera page (`/o/<token>/camera`) in a window of
//! the app's own, which draws the streamer's webcam with its effects. OBS or LIVE Studio captures
//! this window in place of the webcam, so it is a normal, visible window named "Overtok Camera",
//! it may use the camera without asking each time, and it keeps drawing while another window
//! covers it. Closing it lets the camera go.

use tauri::utils::config::BackgroundThrottlingPolicy;
use tauri::webview::{PermissionKind, PermissionResponse};
use tauri::{AppHandle, Manager, State, Url, WebviewUrl, WebviewWindowBuilder};

use crate::channel::Channel;

pub const LABEL: &str = "camera";

/// WebView2 stops drawing a window another one covers; OBS and LIVE Studio capture this window
/// exactly then. The first switch is wry's own default, which setting any argument replaces.
const KEEP_DRAWING: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,CalculateNativeWinOcclusion --disable-backgrounding-occluded-windows --disable-renderer-backgrounding";

/// The camera page the app will show: the dashboard's `/o/<token>/camera`, with nothing after it.
pub fn camera_url(channel: &Channel, page: &str) -> Option<Url> {
    let url = Url::parse(page).ok()?;
    if url.origin().ascii_serialization() != channel.app_origin() {
        return None;
    }
    let parts: Vec<&str> = url.path().trim_matches('/').split('/').collect();
    let token_ok = |t: &str| !t.is_empty() && t.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if parts.len() != 3 || parts[0] != "o" || !token_ok(parts[1]) || parts[2] != "camera" {
        return None;
    }
    let mut clean = Url::parse(&channel.app_origin()).ok()?;
    clean.set_path(url.path());
    Some(clean)
}

/// Whether a page may use the camera: the dashboard's own camera page only.
pub fn may_use_camera(channel: &Channel, url: &Url) -> bool {
    camera_url(channel, url.as_str()).is_some()
}

/// Opens the camera window on the dashboard's camera page, or brings the open one forward (on
/// that page). Async on purpose: building a window in a synchronous command deadlocks on Windows
/// (WebView2).
#[tauri::command]
pub async fn camera_window(app: AppHandle, channel: State<'_, Channel>, page: String) -> Result<(), String> {
    let url = camera_url(&channel, &page).ok_or("not the camera page")?;
    if let Some(window) = app.get_webview_window(LABEL) {
        if window.url().ok().as_ref() != Some(&url) {
            window.navigate(url).map_err(|err| err.to_string())?;
        }
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        return Ok(());
    }
    let gate = channel.inner().clone();
    let stays = gate.clone();
    let mut builder = WebviewWindowBuilder::new(&app, LABEL, WebviewUrl::External(url))
        .title("Overtok Camera")
        .inner_size(1280.0, 720.0)
        .min_inner_size(320.0, 180.0)
        .background_color(tauri::window::Color(0, 0, 0, 255))
        // macOS 14 and later; Windows takes the switches below.
        .background_throttling(BackgroundThrottlingPolicy::Disabled)
        // The camera for the camera page alone; the rest is the webview's default.
        .on_permission_request(move |webview, kind| match kind {
            PermissionKind::Camera => {
                if webview.url().is_ok_and(|url| may_use_camera(&gate, &url)) {
                    PermissionResponse::Allow
                } else {
                    PermissionResponse::Deny
                }
            }
            _ => PermissionResponse::Default,
        })
        .on_navigation(move |url| may_use_camera(&stays, url));
    if cfg!(windows) {
        // WebView2 takes its switches per data folder, so this window has one of its own (it
        // needs no sign-in: the page's address carries its token).
        let data = app.path().app_local_data_dir().map_err(|err| err.to_string())?.join("camera");
        builder = builder.additional_browser_args(KEEP_DRAWING).data_directory(data);
    }
    builder.build().map_err(|err| err.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prod() -> Channel {
        Channel::for_identifier("live.overtok.desktop", None)
    }

    #[test]
    fn shows_only_the_dashboards_camera_page() {
        let ok = camera_url(&prod(), "https://app.overtok.live/o/abc_D-1/camera?x=1#y").unwrap();
        assert_eq!(ok.as_str(), "https://app.overtok.live/o/abc_D-1/camera");
        assert!(camera_url(&prod(), "https://evil.example/o/abc/camera").is_none());
        assert!(camera_url(&prod(), "https://app.overtok.live/o/abc").is_none());
        assert!(camera_url(&prod(), "https://app.overtok.live/o/abc/sound").is_none());
        assert!(camera_url(&prod(), "https://app.overtok.live/o/a%2Fb/camera").is_none());
        assert!(camera_url(&prod(), "https://app.overtok.live/o/abc/camera/more").is_none());
        assert!(camera_url(&prod(), "http://app.overtok.live/o/abc/camera").is_none());
    }

    #[test]
    fn gives_the_camera_to_the_camera_page_alone() {
        let page = |url: &str| Url::parse(url).unwrap();
        assert!(may_use_camera(&prod(), &page("https://app.overtok.live/o/abc/camera")));
        // The dashboard itself, the sound window and other sites never get it from this window.
        assert!(!may_use_camera(&prod(), &page("https://app.overtok.live/live")));
        assert!(!may_use_camera(&prod(), &page("https://app.overtok.live/o/abc/sound")));
        assert!(!may_use_camera(&prod(), &page("https://evil.example/o/abc/camera")));
    }
}
