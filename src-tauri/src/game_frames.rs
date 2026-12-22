//! The game link from the app, without sharing a window: on a Mac the app snapshots the game's
//! box in its own window (WebKit's snapshot, which draws WebGL and the page over it alike), 30
//! times a second, and hands each picture to the dashboard as a JPEG, which sends them through the
//! game link to OBS or LIVE Studio. No picker and no Screen Recording permission: the app only
//! reads its own page. Elsewhere `game_frames_stop` answers false and the dashboard shares the
//! window as before.
//!
//! While it runs, the page keeps drawing under other windows: LIVE Studio or OBS over the whole
//! Overtok window would otherwise hide the page and freeze the game.

use serde::Deserialize;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::Webview;

/// The game's box in the page, in CSS pixels from the page's top left.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// The pictures' width in pixels at most: a 1080 × 1920 source shows them at full size.
const MAX_WIDTH: f64 = 1080.0;
/// One picture every 33 ms: 30 a second.
const FRAME: Duration = Duration::from_millis(33);
const QUALITY: f64 = 0.82;

/// The running capture's number: a new start or a stop ends the one before.
static RUN: AtomicU64 = AtomicU64::new(0);
/// Where the game is now: the dashboard sends it again when it moves (minimised, resized).
static BOX: Mutex<Option<Rect>> = Mutex::new(None);

/// Ends the running capture, if any (the page reloads, the round ends).
pub fn stop() {
    RUN.fetch_add(1, Ordering::SeqCst);
    *BOX.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// The size to ask for, in points: `MAX_WIDTH` pixels at most, never more than the box itself.
fn snapshot_points(rect: Rect, scale: f64) -> f64 {
    (MAX_WIDTH / scale.max(1.0)).min(rect.width).max(1.0)
}

fn usable(rect: &Rect) -> bool {
    [rect.x, rect.y, rect.width, rect.height]
        .iter()
        .all(|v| v.is_finite())
        && rect.width >= 1.0
        && rect.height >= 1.0
}

/// Starts sending the game's box as JPEG pictures through `frames`, replacing a running capture.
/// Errors: `unsupported` (not a Mac), `rect`.
#[tauri::command]
pub fn game_frames_start(
    webview: Webview,
    rect: Rect,
    frames: Channel<InvokeResponseBody>,
) -> Result<(), String> {
    if !cfg!(target_os = "macos") {
        return Err("unsupported".into());
    }
    if !usable(&rect) {
        return Err("rect".into());
    }
    let run = RUN.fetch_add(1, Ordering::SeqCst) + 1;
    *BOX.lock().unwrap_or_else(|e| e.into_inner()) = Some(rect);
    let _ = webview.with_webview(|page| draw_when_covered(page, true));
    std::thread::spawn(move || {
        let busy = Arc::new(AtomicBool::new(false));
        while RUN.load(Ordering::SeqCst) == run {
            let started = Instant::now();
            let rect = *BOX.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(rect) = rect {
                // One snapshot at a time: a slow one skips a beat instead of piling up.
                if !busy.swap(true, Ordering::SeqCst) {
                    let done = busy.clone();
                    let out = frames.clone();
                    let sent = webview.with_webview(move |page| {
                        snapshot(page, rect, move |jpeg| {
                            if let Some(jpeg) = jpeg {
                                if RUN.load(Ordering::SeqCst) == run {
                                    let _ = out.send(InvokeResponseBody::Raw(jpeg));
                                }
                            }
                            done.store(false, Ordering::SeqCst);
                        });
                    });
                    if sent.is_err() {
                        break;
                    }
                }
            }
            std::thread::sleep(FRAME.saturating_sub(started.elapsed()));
        }
        // Read on the main thread: a new round may have started meanwhile, and keeps it on.
        let _ = webview.with_webview(|page| {
            let playing = BOX.lock().unwrap_or_else(|e| e.into_inner()).is_some();
            draw_when_covered(page, playing);
        });
    });
    Ok(())
}

/// The game moved: the next pictures follow it.
#[tauri::command]
pub fn game_frames_box(rect: Rect) {
    if usable(&rect) {
        let mut current = BOX.lock().unwrap_or_else(|e| e.into_inner());
        if current.is_some() {
            *current = Some(rect);
        }
    }
}

/// Stops sending; answers whether this app can send the game itself (a Mac), so the dashboard
/// asks it once before a round and shares the window where it can't.
#[tauri::command]
pub fn game_frames_stop() -> bool {
    stop();
    cfg!(target_os = "macos")
}

/// Whether the page keeps drawing while other windows cover all of it. WebKit's own switch has no
/// public name, so a WebKit without it changes nothing: the game pauses while covered.
#[cfg(target_os = "macos")]
fn draw_when_covered(page: tauri::webview::PlatformWebview, on: bool) {
    use objc2::{msg_send, runtime::NSObjectProtocol, sel};
    use objc2_web_kit::WKWebView;

    // SAFETY: `with_webview` runs this on the main thread with the window's live WKWebView, which
    // is asked for the method first; it takes one BOOL and returns nothing.
    unsafe {
        let view: &WKWebView = &*(page.inner() as *const WKWebView);
        if view.respondsToSelector(sel!(_setWindowOcclusionDetectionEnabled:)) {
            let _: () = msg_send![view, _setWindowOcclusionDetectionEnabled: !on];
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn draw_when_covered(_page: tauri::webview::PlatformWebview, _on: bool) {}

#[cfg(target_os = "macos")]
fn snapshot(
    page: tauri::webview::PlatformWebview,
    rect: Rect,
    done: impl FnOnce(Option<Vec<u8>>) + 'static,
) {
    use block2::RcBlock;
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSImage;
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use objc2_foundation::{NSError, NSNumber};
    use objc2_web_kit::{WKSnapshotConfiguration, WKWebView};
    use std::cell::Cell;

    let Some(main) = MainThreadMarker::new() else {
        return done(None);
    };
    // SAFETY: `with_webview` runs this on the main thread with the window's live WKWebView.
    let view: &WKWebView = unsafe { &*(page.inner() as *const WKWebView) };
    let scale = view
        .window()
        .map_or(2.0, |window| window.backingScaleFactor());
    let config = unsafe { WKSnapshotConfiguration::new(main) };
    unsafe {
        config.setRect(CGRect::new(
            CGPoint::new(rect.x, rect.y),
            CGSize::new(rect.width, rect.height),
        ));
        config.setSnapshotWidth(Some(&NSNumber::new_f64(snapshot_points(rect, scale))));
        // What is on screen now: waiting for the next paint would halve the rate.
        config.setAfterScreenUpdates(false);
    }
    let done = Cell::new(Some(done));
    let handler = RcBlock::new(move |image: *mut NSImage, _error: *mut NSError| {
        // SAFETY: WebKit hands a valid image or null.
        let jpeg = unsafe { image.as_ref() }.and_then(to_jpeg);
        if let Some(done) = done.take() {
            done(jpeg);
        }
    });
    unsafe { view.takeSnapshotWithConfiguration_completionHandler(Some(&config), &handler) };
}

#[cfg(target_os = "macos")]
fn to_jpeg(image: &objc2_app_kit::NSImage) -> Option<Vec<u8>> {
    use objc2::runtime::AnyObject;
    use objc2::AnyThread;
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSImageCompressionFactor};
    use objc2_foundation::{NSDictionary, NSNumber};

    let picture =
        unsafe { image.CGImageForProposedRect_context_hints(std::ptr::null_mut(), None, None) }?;
    let bitmap = NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), &picture);
    let quality = NSNumber::new_f64(QUALITY);
    let value: &AnyObject = quality.as_ref();
    let options = NSDictionary::from_slices(&[unsafe { NSImageCompressionFactor }], &[value]);
    let data = unsafe {
        bitmap.representationUsingType_properties(NSBitmapImageFileType::JPEG, &options)
    }?;
    Some(data.to_vec())
}

#[cfg(not(target_os = "macos"))]
fn snapshot(
    _page: tauri::webview::PlatformWebview,
    _rect: Rect,
    done: impl FnOnce(Option<Vec<u8>>) + 'static,
) {
    done(None);
}

#[cfg(test)]
mod tests {
    use super::*;

    const GAME: Rect = Rect {
        x: 10.0,
        y: 20.0,
        width: 400.0,
        height: 711.0,
    };

    #[test]
    fn asks_for_full_hd_at_most_and_never_more_than_the_box() {
        assert_eq!(
            snapshot_points(
                Rect {
                    width: 900.0,
                    ..GAME
                },
                2.0
            ),
            540.0
        );
        assert_eq!(snapshot_points(GAME, 2.0), 400.0);
        assert_eq!(
            snapshot_points(
                Rect {
                    width: 1600.0,
                    ..GAME
                },
                1.0
            ),
            1080.0
        );
        assert_eq!(snapshot_points(GAME, 0.0), 400.0);
    }

    #[test]
    fn refuses_a_box_it_cant_draw() {
        assert!(usable(&GAME));
        assert!(!usable(&Rect { width: 0.0, ..GAME }));
        assert!(!usable(&Rect {
            x: f64::NAN,
            ..GAME
        }));
        assert!(!usable(&Rect {
            height: f64::INFINITY,
            ..GAME
        }));
    }

    #[test]
    fn a_stop_ends_the_running_capture_and_forgets_the_box() {
        let before = RUN.load(Ordering::SeqCst);
        *BOX.lock().unwrap() = Some(GAME);
        game_frames_box(Rect { x: 0.0, ..GAME });
        assert_eq!(BOX.lock().unwrap().unwrap().x, 0.0);
        assert_eq!(game_frames_stop(), cfg!(target_os = "macos"));
        assert!(RUN.load(Ordering::SeqCst) > before);
        assert!(BOX.lock().unwrap().is_none());
        // A box with no capture running is ignored.
        game_frames_box(GAME);
        assert!(BOX.lock().unwrap().is_none());
    }
}
