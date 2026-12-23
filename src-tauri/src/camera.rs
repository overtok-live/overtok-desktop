//! The camera window (ADR 0070): the dashboard's camera page (`/o/<token>/camera`) in a window of
//! the app's own, which draws the streamer's webcam with its effects. OBS or LIVE Studio captures
//! this window in place of the webcam, so it is a normal, visible window named "Overtok Camera",
//! it may use the camera without asking each time, and it keeps drawing while another window
//! covers it. Closing it lets the camera go. Minimised it would stop drawing (OBS would show the
//! picture frozen), so minimising sends it behind every other window instead, still drawing.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use tauri::utils::config::BackgroundThrottlingPolicy;
use tauri::webview::{PermissionKind, PermissionResponse};
use tauri::{
    AppHandle, Manager, Runtime, State, Url, WebviewUrl, WebviewWindowBuilder, Window, WindowEvent,
};

use crate::channel::Channel;

pub const LABEL: &str = "camera";

/// WebView2 stops drawing a window another one covers; OBS and LIVE Studio capture this window
/// exactly then. The first switch is wry's own default, which setting any argument replaces.
pub(crate) const KEEP_DRAWING: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,CalculateNativeWinOcclusion --disable-backgrounding-occluded-windows --disable-renderer-backgrounding --disable-background-timer-throttling";

/// When the window was last sent behind the others, while it stays there.
static TUCKED: Mutex<Option<Instant>> = Mutex::new(None);

/// Restoring a minimised window brings it to the front for a moment: focus that soon after it was
/// sent back is that, not the streamer asking for it.
const SETTLING: Duration = Duration::from_millis(800);

/// Whether focus on the window brings it back to the front: the streamer clicked it in the taskbar
/// (or switched to it) a while after it was sent behind the others.
fn comes_forward(tucked: Option<Instant>, now: Instant) -> bool {
    tucked.is_some_and(|at| now.saturating_duration_since(at) >= SETTLING)
}

/// Sends the window behind every other window, where OBS and LIVE Studio still capture it.
fn tuck<R: Runtime>(window: &Window<R>) {
    if let Ok(mut tucked) = TUCKED.lock() {
        *tucked = Some(Instant::now());
    }
    let _ = window.set_always_on_bottom(true);
    let _ = window.unminimize();
}

/// Lets the window come to the front again, if it was sent behind the others.
fn untuck<R: Runtime>(window: &Window<R>) {
    let was = TUCKED.lock().ok().and_then(|mut tucked| tucked.take());
    if was.is_some() {
        let _ = window.set_always_on_bottom(false);
    }
}

/// The camera window's events: minimising sends it behind the others instead (minimised, WebView2
/// stops drawing and OBS freezes on its last picture); clicking it later brings it back.
pub fn on_window_event<R: Runtime>(window: &Window<R>, event: &WindowEvent) {
    match event {
        WindowEvent::Resized(_) if window.is_minimized().unwrap_or(false) => tuck(window),
        WindowEvent::Focused(true) => {
            let tucked = TUCKED.lock().ok().and_then(|tucked| *tucked);
            if comes_forward(tucked, Instant::now()) {
                untuck(window);
            }
        }
        WindowEvent::Destroyed => {
            if let Ok(mut tucked) = TUCKED.lock() {
                *tucked = None;
            }
        }
        _ => {}
    }
}

/// The camera page the app will show: the dashboard's `/o/<token>/camera`, with nothing after it.
pub fn camera_url(channel: &Channel, page: &str) -> Option<Url> {
    let url = Url::parse(page).ok()?;
    if url.origin().ascii_serialization() != channel.app_origin() {
        return None;
    }
    let parts: Vec<&str> = url.path().trim_matches('/').split('/').collect();
    let token_ok = |t: &str| {
        !t.is_empty()
            && t.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    };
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

/// Size the picture in logical pixels, leaving room for the frame and title bar.
/// Keep the same limits as the browser popup in camera-window.ts.
fn camera_size(width: f64, height: f64) -> (f64, f64) {
    let unit = ((width - 32.0) / 9.0)
        .min((height - 96.0) / 16.0)
        .floor()
        .clamp(20.0, 80.0);
    (9.0 * unit, 16.0 * unit)
}

/// Opens the camera window on the dashboard's camera page, or brings the open one forward (on
/// that page). Async on purpose: building a window in a synchronous command deadlocks on Windows
/// (WebView2).
#[tauri::command]
pub async fn camera_window(
    app: AppHandle,
    channel: State<'_, Channel>,
    page: String,
) -> Result<(), String> {
    let url = camera_url(&channel, &page).ok_or("not the camera page")?;
    if let Some(window) = app.get_webview_window(LABEL) {
        if window.url().ok().as_ref() != Some(&url) {
            window.navigate(url).map_err(|err| err.to_string())?;
        }
        untuck(&window.as_ref().window());
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        return Ok(());
    }
    let (width, height) = app
        .get_webview_window("main")
        .and_then(|main| main.current_monitor().ok().flatten())
        .map(|monitor| {
            let size = monitor
                .work_area()
                .size
                .to_logical::<f64>(monitor.scale_factor());
            camera_size(size.width, size.height)
        })
        .unwrap_or((405.0, 720.0));
    let gate = channel.inner().clone();
    let stays = gate.clone();
    let mut builder = WebviewWindowBuilder::new(&app, LABEL, WebviewUrl::External(url))
        .title("Overtok Camera")
        .inner_size(width, height)
        .min_inner_size(180.0, 320.0)
        .background_color(tauri::window::Color(0, 0, 0, 255))
        // macOS says nothing when a window is minimised, so there it can't be sent behind instead:
        // no minimise there; other windows can sit over it.
        .minimizable(!cfg!(target_os = "macos"))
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
        let data = app
            .path()
            .app_local_data_dir()
            .map_err(|err| err.to_string())?
            .join("camera");
        builder = builder
            .additional_browser_args(KEEP_DRAWING)
            .data_directory(data);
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
    fn opens_in_portrait_with_room_for_the_window_frame() {
        assert_eq!(camera_size(2560.0, 1440.0), (720.0, 1280.0));
        assert_eq!(camera_size(1366.0, 768.0), (378.0, 672.0));
        assert_eq!(camera_size(392.0, 900.0), (360.0, 640.0));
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
    fn comes_forward_on_a_click_not_on_the_restore_that_sent_it_back() {
        let at = Instant::now();
        assert!(!comes_forward(None, at + Duration::from_secs(5)));
        assert!(!comes_forward(Some(at), at + Duration::from_millis(100)));
        assert!(comes_forward(Some(at), at + Duration::from_secs(2)));
    }

    #[test]
    fn gives_the_camera_to_the_camera_page_alone() {
        let page = |url: &str| Url::parse(url).unwrap();
        assert!(may_use_camera(
            &prod(),
            &page("https://app.overtok.live/o/abc/camera")
        ));
        // The dashboard itself, the sound window and other sites never get it from this window.
        assert!(!may_use_camera(
            &prod(),
            &page("https://app.overtok.live/live")
        ));
        assert!(!may_use_camera(
            &prod(),
            &page("https://app.overtok.live/o/abc/sound")
        ));
        assert!(!may_use_camera(
            &prod(),
            &page("https://evil.example/o/abc/camera")
        ));
    }
}
