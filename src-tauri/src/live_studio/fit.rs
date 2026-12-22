//! Links cut at the bottom (2026-12-22): LIVE Studio opens each Link source in a hidden window of
//! the source's size, and Windows shrinks a new window to the monitor it opens on, so a
//! 1080 × 1920 page comes out about 1080 × 1040 on a 1080p monitor, again at every start. LIVE
//! Studio only sizes the window again when its Custom resolution is switched off and on. So, on
//! Windows, the app watches for Overtok's Links open at a shrunk size and gives their windows the
//! size the source says. Nothing else is touched: a size the streamer typed stays theirs.
//!
//! The overlay pages take the name LIVE Studio gives their window (`?winName=browser_<source id>`)
//! as their title, and so does the window: that's how a window is matched to its source.

#![cfg_attr(not(windows), allow(dead_code))]

use super::scene;
use serde_json::Value;

/// The start of an Overtok page's title in LIVE Studio (the dashboard's `studio-window-title.tsx`).
const TITLE: &str = "Overtok browser_";
/// A pixel either way is rounding, from the monitor's scaling.
const ROUNDING: i32 = 2;

pub type Size = (i32, i32);

/// The LIVE Studio source an overlay page's window belongs to.
fn source_of(title: &str) -> Option<&str> {
    title.strip_prefix(TITLE).filter(|id| !id.is_empty())
}

/// Whether Windows shrank one side: shorter than the source says, and about as long as the monitor
/// (less its taskbar).
fn shrunk_side(now: i32, want: i32, monitor: i32) -> bool {
    now < want - ROUNDING && now <= monitor && now >= monitor - monitor * 15 / 100
}

/// Whether a window has the size Windows leaves it at when it opens taller or wider than the
/// monitor: the sides that didn't fit about as long as the monitor, the others as asked.
fn shrunk(now: Size, want: Size, monitor: Size) -> bool {
    let as_asked = |now: i32, want: i32| (now - want).abs() <= ROUNDING;
    let wide = shrunk_side(now.0, want.0, monitor.0);
    let tall = shrunk_side(now.1, want.1, monitor.1);
    (wide || tall) && (wide || as_asked(now.0, want.0)) && (tall || as_asked(now.1, want.1))
}

/// Whether a window could be a shrunk one, before LIVE Studio's file is read for its size. One as
/// long as the monitor because it was asked to be passes too (1920 × 1080 on a 1080p one).
fn suspect(now: Size, monitor: Size) -> bool {
    shrunk_side(now.0, i32::MAX, monitor.0) || shrunk_side(now.1, i32::MAX, monitor.1)
}

/// The size a source asks for, in this monitor's pixels (`dpi` 96 is 100 %).
fn wanted(doc: &Value, source: &str, dpi: u32) -> Option<Size> {
    let (w, h) = scene::link_size(doc, source)?;
    let scale = f64::from(dpi.max(96)) / 96.0;
    #[allow(clippy::cast_possible_truncation)]
    let pixels = |side: f64| (side * scale).round() as i32;
    Some((pixels(w), pixels(h)))
}

/// Times a window is resized before it's left alone (LIVE Studio runs as administrator, or something
/// keeps shrinking it).
const TRIES: u8 = 3;

/// A shrunk window: the size it asks for, and how many times it was given it.
type Shrunk = (Size, u8);

/// Whether to resize a window found shrunk from `want`, and what to remember of it. Only one that
/// was shrunk from the same size at the look before: LIVE Studio may be changing the source now.
fn decide(before: Option<Shrunk>, want: Size) -> (bool, Shrunk) {
    match before {
        Some((asked, tries)) if asked == want && tries < TRIES => (true, (want, tries + 1)),
        Some((asked, tries)) if asked == want => (false, (want, tries)),
        _ => (false, (want, 0)),
    }
}

#[cfg(windows)]
pub use watch::start;
#[cfg(all(windows, test))]
use watch::Watch;

#[cfg(windows)]
mod watch {
    use super::{decide, shrunk, source_of, suspect, wanted, Shrunk, Size};
    use crate::live_studio::{data_file, read_doc, EXE};
    use serde_json::Value;
    use std::collections::HashMap;
    use std::time::{Duration, SystemTime};
    use windows::core::{BOOL, PWSTR};
    use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT};
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::HiDpi::{
        GetDpiForWindow, SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClientRect, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId,
        SetWindowPos, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER,
        SWP_NOSENDCHANGING, SWP_NOZORDER,
    };

    const EVERY: Duration = Duration::from_secs(2);

    /// Watches LIVE Studio's Overtok windows for as long as the app runs.
    pub fn start() {
        let _ = std::thread::Builder::new()
            .name("live-studio-fit".into())
            .spawn(|| {
                let mut watch = Watch::default();
                loop {
                    watch.look();
                    std::thread::sleep(EVERY);
                }
            });
    }

    #[derive(Default)]
    pub struct Watch {
        /// The windows found shrunk at the last look.
        pub(super) seen: HashMap<isize, Shrunk>,
        /// LIVE Studio's file and when it was written, kept while a window could be a shrunk one:
        /// it's read again only once it changes.
        file: Option<(SystemTime, Value)>,
    }

    impl Watch {
        /// One look at every window. One found shrunk is resized at the next look (`decide`).
        pub fn look(&mut self) {
            // Real pixels, whatever each monitor's scaling.
            // SAFETY: sets this thread's own mode.
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
            let before = std::mem::take(&mut self.seen);
            let suspects: Vec<_> = overtok_windows()
                .into_iter()
                .filter_map(|(window, title)| Some((window, title, measure(window)?)))
                .filter(|(_, _, (now, monitor, _))| suspect(*now, *monitor))
                .collect();
            if suspects.is_empty() {
                self.file = None;
                return;
            }
            self.read();
            let Some((_, doc)) = &self.file else { return };
            for (window, title, (now, monitor, dpi)) in suspects {
                let key = window.0 as isize;
                let Some(want) = source_of(&title)
                    .and_then(|id| wanted(doc, id, dpi))
                    .filter(|want| shrunk(now, *want, monitor))
                else {
                    continue;
                };
                let (give, next) = decide(before.get(&key).copied(), want);
                if give {
                    resize(window, now, want);
                }
                self.seen.insert(key, next);
            }
        }

        /// LIVE Studio's file as it is now.
        fn read(&mut self) {
            let Some(path) = data_file() else {
                self.file = None;
                return;
            };
            let written = std::fs::metadata(&path).and_then(|of| of.modified()).ok();
            if written.is_some() && written == self.file.as_ref().map(|(at, _)| *at) {
                return;
            }
            self.file = written.zip(read_doc(&path).ok());
        }
    }

    /// LIVE Studio's windows showing an Overtok page, hidden ones too, with their titles.
    fn overtok_windows() -> Vec<(HWND, String)> {
        unsafe extern "system" fn each(window: HWND, found: LPARAM) -> BOOL {
            let mut text = [0u16; 128];
            // SAFETY: `found` is the vector below, alive while EnumWindows runs. Another process's
            // title is read from the system, never by asking its window (which could hang).
            let (found, length) = unsafe {
                (
                    &mut *(found.0 as *mut Vec<(HWND, String)>),
                    GetWindowTextW(window, &mut text),
                )
            };
            let title = String::from_utf16_lossy(&text[..usize::try_from(length).unwrap_or(0)]);
            if source_of(&title).is_some() {
                found.push((window, title));
            }
            true.into()
        }
        let mut found: Vec<(HWND, String)> = Vec::new();
        // SAFETY: `each` matches the callback's shape and only runs during the call.
        let _ = unsafe { EnumWindows(Some(each), LPARAM(&raw mut found as isize)) };
        found.retain(|(window, _)| is_live_studio(*window));
        found
    }

    fn is_live_studio(window: HWND) -> bool {
        let mut pid = 0;
        let mut path = [0u16; 1024];
        let mut length = 1024;
        // SAFETY: the handle is closed here, and the path is written within its length.
        let read = unsafe {
            GetWindowThreadProcessId(window, Some(&raw mut pid));
            let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
                return false;
            };
            let read = QueryFullProcessImageNameW(
                process,
                PROCESS_NAME_WIN32,
                PWSTR(path.as_mut_ptr()),
                &raw mut length,
            );
            let _ = CloseHandle(process);
            read
        };
        let path = String::from_utf16_lossy(&path[..length as usize]);
        read.is_ok() && path.rsplit('\\').next() == Some(EXE)
    }

    fn sides(rect: RECT) -> Size {
        (rect.right - rect.left, rect.bottom - rect.top)
    }

    /// The page's size in the window, its monitor's, and that monitor's scaling.
    fn measure(window: HWND) -> Option<(Size, Size, u32)> {
        let mut page = RECT::default();
        let mut monitor = MONITORINFO {
            cbSize: u32::try_from(size_of::<MONITORINFO>()).ok()?,
            ..Default::default()
        };
        // SAFETY: both structs live through the calls, the second with its size set.
        unsafe {
            GetClientRect(window, &raw mut page).ok()?;
            GetMonitorInfoW(
                MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST),
                &raw mut monitor,
            )
            .ok()
            .ok()?;
            Some((
                sides(page),
                sides(monitor.rcMonitor),
                GetDpiForWindow(window),
            ))
        }
    }

    /// Gives the window's page its size, in place, without bringing the window forward or waiting
    /// for LIVE Studio to answer. Without `SWP_NOSENDCHANGING` the window is asked first, and it
    /// holds a size from another program to the monitor again (seen on Windows, 2026-12-22).
    fn resize(window: HWND, now: Size, want: Size) {
        let mut outer = RECT::default();
        // SAFETY: plain calls on a window that may have closed by now, which they answer with an
        // error.
        unsafe {
            if GetWindowRect(window, &raw mut outer).is_err() {
                return;
            }
            // A frame, if the window has one, comes on top of the page's size.
            let (w, h) = sides(outer);
            let _ = SetWindowPos(
                window,
                None,
                0,
                0,
                want.0 + w - now.0,
                want.1 + h - now.1,
                SWP_NOMOVE
                    | SWP_NOZORDER
                    | SWP_NOOWNERZORDER
                    | SWP_NOACTIVATE
                    | SWP_NOSENDCHANGING
                    | SWP_ASYNCWINDOWPOS,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const HD: Size = (1920, 1080);

    #[test]
    fn reads_the_source_from_an_overtok_title() {
        assert_eq!(source_of("Overtok browser_ab-1"), Some("ab-1"));
        assert_eq!(source_of("Overtok browser_"), None);
        assert_eq!(source_of("Overtok"), None);
        assert_eq!(source_of("TikTok LIVE Studio"), None);
    }

    #[test]
    fn knows_the_size_windows_leaves_a_window_at() {
        // 1080p with its taskbar, and with the taskbar hidden.
        assert!(shrunk((1080, 1040), (1080, 1920), HD));
        assert!(shrunk((1080, 1080), (1080, 1920), HD));
        // 1440p, and a landscape scene on a 1080p monitor.
        assert!(shrunk((1080, 1392), (1080, 1920), (2560, 1440)));
        assert!(shrunk((1920, 1040), (1920, 1080), HD));
        // 1080p at 125 %: 1350 × 2400 real pixels asked for, a landscape one shrunk both ways.
        assert!(shrunk((1350, 1020), (1350, 2400), HD));
        assert!(shrunk((1920, 1020), (2400, 1350), HD));
    }

    #[test]
    fn leaves_every_other_size_alone() {
        // As asked.
        assert!(!shrunk((1080, 1920), (1080, 1920), (3840, 2160)));
        assert!(!shrunk((1080, 1919), (1080, 1920), (3840, 2160)));
        // LIVE Studio's own size without Custom resolution, and one the streamer just typed that
        // its file doesn't say yet.
        assert!(!shrunk((800, 600), (1080, 1920), HD));
        assert!(!shrunk((540, 960), (1080, 1920), HD));
        // Taller than the monitor: not shrunk by it.
        assert!(!shrunk((1080, 1600), (1080, 1920), HD));
    }

    #[test]
    fn reads_the_file_only_for_a_window_that_could_be_shrunk() {
        assert!(suspect((1080, 1040), HD));
        assert!(suspect((1920, 1020), HD));
        assert!(!suspect((1080, 1920), HD));
        assert!(!suspect((800, 600), HD));
        // As asked, and as long as the monitor: the file says it isn't shrunk.
        for (size, monitor) in [
            ((1920, 1080), HD),
            ((1080, 1920), (3840, 2160)),
            ((1080, 1920), (1080, 1920)),
        ] {
            assert!(suspect(size, monitor));
            assert!(!shrunk(size, size, monitor));
        }
    }

    #[test]
    fn resizes_at_the_second_look_three_times_at_most() {
        let want = (1080, 1920);
        let mut seen = None;
        let given: Vec<bool> = (0..6)
            .map(|_| {
                let (give, next) = decide(seen, want);
                seen = Some(next);
                give
            })
            .collect();
        assert_eq!(given, [false, true, true, true, false, false]);
        // Another size typed in LIVE Studio: from the start.
        let (give, next) = decide(seen, (1080, 1600));
        assert_eq!((give, next), (false, ((1080, 1600), 0)));
        assert!(decide(Some(next), (1080, 1600)).0);
    }

    #[test]
    fn wants_the_sources_size_in_the_monitors_pixels() {
        let doc = json!({ "SourceService": { "state": { "sceneSource": { "v1": { "data": { "s1": {
            "id": "s1", "type": "browser", "payload": {
                "url": "https://app.overtok.live/o/token-1?a=1",
                "enableCustomResolution": true, "cx": 1080, "cy": 1920
            }
        } } } } } } });
        assert_eq!(wanted(&doc, "s1", 96), Some((1080, 1920)));
        assert_eq!(wanted(&doc, "s1", 120), Some((1350, 2400)));
        assert_eq!(wanted(&doc, "other", 96), None);
    }
}

/// On Windows, by hand, with LIVE Studio (or a stand-in) showing an Overtok Link cut by the
/// monitor (`cargo test -- --ignored gives_a_shrunk_link_its_size`).
#[cfg(all(windows, test))]
mod real {
    use super::*;

    #[test]
    #[ignore = "needs a LIVE Studio window on this computer"]
    fn gives_a_shrunk_link_its_size() {
        let mut watch = Watch::default();
        watch.look();
        assert!(!watch.seen.is_empty(), "no Link is cut on this computer");
        for _ in 0..2 {
            std::thread::sleep(std::time::Duration::from_secs(1));
            watch.look();
        }
        assert!(watch.seen.is_empty(), "still cut: {:?}", watch.seen);
    }
}
