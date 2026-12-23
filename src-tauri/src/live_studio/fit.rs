//! Links that fit the monitor (2026-12-22). LIVE Studio opens each Link source in a hidden window of
//! the source's size, and Windows shrinks a new window to the monitor's work area, so a 1080 × 1920
//! page came out 1080 × 1032 on a 1080p monitor, cut at the bottom, again at every start. LIVE Studio
//! runs as administrator there, so another program can't size its windows. So the page is asked for
//! at a size that fits: lying on its left side (`?turn=left`, the dashboard's `turned-page.tsx`),
//! 1080 × 1920 is 1920 × 1080, and LIVE Studio turns the source upright. A monitor still a little
//! short of that (1080p less its taskbar) gets the same page a little smaller, drawn as big.
//!
//! A setup writes its Link that way. The ones already in LIVE Studio (0.1.13 and older, or pasted by
//! hand), or written for another monitor, are changed the same way while LIVE Studio is closed
//! (`start`), the only time its file can be.

use super::scene::{self, Link};
#[cfg(any(windows, test))]
use super::{keep_copy, read_doc, write_file};
use serde_json::{json, Value};

/// A page's or a room's sides, in LIVE Studio's window units (CSS pixels).
pub type Size = (f64, f64);

/// How far a source may be from a shape and still be it (rounding).
const NEAR: f64 = 0.01;

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() <= b.abs() * NEAR
}

/// What LIVE Studio is asked for: the window's size, and whether the page lies on its left side.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shape {
    pub cx: f64,
    pub cy: f64,
    pub turned: bool,
}

/// A page's place on LIVE Studio's canvas, as viewers see it, in the canvas's units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Shape {
    /// The biggest window a `page` can have in the `room` a monitor gives, upright when it's as big
    /// either way. No room to mind (a Mac): the page as it is.
    pub fn of(page: Size, room: Option<Size>) -> Shape {
        let (w, h) = page;
        let Some(room) = room else {
            return Shape {
                cx: w,
                cy: h,
                turned: false,
            };
        };
        let part = |(w, h): Size| (room.0 / w).min(room.1 / h).min(1.0);
        let turned = part((h, w)) > part((w, h));
        let (w, h) = if turned { (h, w) } else { (w, h) };
        let part = part((w, h));
        // Even sides: half a pixel is one that no scaling rounds past the room.
        let side = |side: f64| ((side * part / 2.0).floor() * 2.0).max(2.0);
        Shape {
            cx: side(w),
            cy: side(h),
            turned,
        }
    }

    /// LIVE Studio's transform for the page to fill `area`, centred in it. It turns a source about
    /// its centre and places it by the corner it has before the turn.
    pub fn place(self, area: Area, canvas: Size) -> Value {
        let (w, h) = self.upright((self.cx, self.cy));
        let scale = (area.w / w).min(area.h / h);
        json!({
            "translateX": area.x + (area.w - self.cx * scale) / 2.0,
            "translateY": area.y + (area.h - self.cy * scale) / 2.0,
            "rotateAngle": if self.turned { 90 } else { 0 },
            "scaleX": scale,
            "scaleY": scale,
            "flipH": false,
            "flipV": false,
            "size": { "cx": self.cx, "cy": self.cy },
            "preview_cx": canvas.0,
            "preview_cy": canvas.1,
            "fixed_edge": 1
        })
    }

    /// The window's sides as viewers see them.
    fn upright(self, (cx, cy): Size) -> Size {
        if self.turned {
            (cy, cx)
        } else {
            (cx, cy)
        }
    }
}

/// The query that turns a page (`turned-page.tsx`).
const TURN: &str = "turn=left";

/// An Overtok link lying down or upright, the rest of it (a query, the game link's secret) as it was.
pub fn turn_link(url: &str, turned: bool) -> String {
    let (page, hash) = url
        .split_once('#')
        .map_or((url, None), |(page, hash)| (page, Some(hash)));
    let (page, query) = page.split_once('?').unwrap_or((page, ""));
    let mut query: Vec<&str> = query
        .split('&')
        .filter(|part| !part.is_empty() && !part.starts_with("turn="))
        .collect();
    if turned {
        query.push(TURN);
    }
    let mut link = page.to_string();
    if !query.is_empty() {
        link += "?";
        link += &query.join("&");
    }
    if let Some(hash) = hash {
        link += "#";
        link += hash;
    }
    link
}

fn is_turned(url: &str) -> bool {
    url != turn_link(url, false)
}

/// Gives every Overtok scene and game Link the shape this room wants, where it is and as big as it
/// is. Only a whole page at its own shape: another size, a crop or a stretch is the streamer's.
/// A page left lying on its side by an edit in LIVE Studio (`broken`) fills the canvas again.
/// Returns how many changed.
pub fn refit(doc: &mut Value, room: Option<Size>) -> usize {
    let mut changed = 0;
    for (page, source) in scene::pages(doc) {
        if let Some(next) = refitted(source, page, room) {
            *source = next;
            changed += 1;
        }
    }
    changed
}

/// A Link this app laid down that somebody has half changed since: another link pasted over it, or
/// 1080 × 1920 typed in, or its turn put back to 0. Viewers see the overlays lying on their side,
/// which nobody wants, so it's no choice to keep. `lying` and `standing`: the shape its sides have.
fn broken(url: &str, angle: f64, (lying, standing): (bool, bool), locked: bool) -> bool {
    let on_side = (angle - 90.0).abs() < 0.5;
    if is_turned(url) {
        return !(lying && on_side);
    }
    // An upright page in a source on its side; one with its own shape only where it's locked, as a
    // setup leaves it (to turn a source by hand is to unlock it first).
    on_side && (lying || (standing && locked))
}

fn refitted(source: &Value, page: Size, room: Option<Size>) -> Option<Value> {
    let payload = source.get("payload")?;
    let transform = source.get("transform")?;
    let url = payload.get("url")?.as_str()?;
    Link::of(url)?;
    let number = |of: &Value, name: &str| of.get(name).and_then(Value::as_f64);
    let on = |of: &Value, name: &str| of.get(name).and_then(Value::as_bool) == Some(true);
    let (cx, cy) = (number(payload, "cx")?, number(payload, "cy")?);
    let angle = number(transform, "rotateAngle").unwrap_or(0.0);
    let (scale, scale_y) = (number(transform, "scaleX")?, number(transform, "scaleY")?);
    let cropped = source
        .get("clip")
        .and_then(Value::as_object)
        .is_some_and(|clip| clip.values().any(|side| side.as_f64() != Some(0.0)));
    let plain = on(payload, "enableCustomResolution")
        && scale > 0.0
        && near(scale, scale_y)
        && !on(transform, "flipH")
        && !on(transform, "flipV")
        && !cropped;
    if !plain {
        return None;
    }
    let canvas = (
        number(transform, "preview_cx").filter(|side| *side > 0.0)?,
        number(transform, "preview_cy").filter(|side| *side > 0.0)?,
    );
    let mut area = Area {
        x: 0.0,
        y: 0.0,
        w: canvas.0,
        h: canvas.1,
    };
    let want = Shape::of(page, room);
    let shapes = (
        near(cx * page.0, cy * page.1),
        near(cx * page.1, cy * page.0),
    );
    if !broken(url, angle, shapes, on(source, "lock")) {
        let now = Shape {
            cx,
            cy,
            turned: is_turned(url),
        };
        let (w, h) = now.upright((cx, cy));
        let ours = near(w * page.1, h * page.0)
            && (angle - if now.turned { 90.0 } else { 0.0 }).abs() < 0.5;
        if !ours || now == want {
            return None;
        }
        let (w, h) = (w * scale, h * scale);
        let at = Area {
            x: number(transform, "translateX")? + (cx * scale - w) / 2.0,
            y: number(transform, "translateY")? + (cy * scale - h) / 2.0,
            w,
            h,
        };
        // Over the whole canvas, give or take rounding: over the whole canvas.
        let aside = |at: f64, side: f64| at.abs() <= side * NEAR;
        if !(near(at.w, canvas.0)
            && near(at.h, canvas.1)
            && aside(at.x, canvas.0)
            && aside(at.y, canvas.1))
        {
            area = at;
        }
    }
    let mut next = source.clone();
    next["transform"] = want.place(area, canvas);
    let link = turn_link(url, want.turned);
    next["payload"]["url"] = json!(link);
    next["payload"]["cx"] = json!(want.cx);
    next["payload"]["cy"] = json!(want.cy);
    Some(next)
}

/// What the watch has looked at. A look that fails (LIVE Studio's file still held by something) is
/// tried again, but not for ever: each try reads and writes the whole file.
#[cfg(any(windows, test))]
struct Looks<Seen> {
    settled: Option<Seen>,
    /// The last look that failed, and how many did at the same file.
    failed: Option<(Seen, u8)>,
}

#[cfg(any(windows, test))]
impl<Seen: PartialEq + Copy> Looks<Seen> {
    const TRIES: u8 = 5;

    const fn new() -> Self {
        Looks {
            settled: None,
            failed: None,
        }
    }

    /// Whether there's anything new to look at.
    fn due(&self, now: Seen) -> bool {
        self.settled != Some(now)
    }

    /// How many looks at what's there now have failed.
    fn failures(&self, now: Seen) -> u8 {
        self.failed
            .map_or(0, |(at, times)| if at == now { times } else { 0 })
    }

    /// Nothing more to do until something changes.
    fn settle(&mut self, now: Option<Seen>) {
        *self = Looks {
            settled: now,
            failed: None,
        };
    }

    fn fail(&mut self, now: Seen) {
        let times = self.failures(now) + 1;
        if times < Self::TRIES {
            self.failed = Some((now, times));
        } else {
            self.settle(Some(now));
        }
    }
}

/// Fits the Links in LIVE Studio's `file`, a copy of it in `copies` first (none on a second try at
/// the same file). A file with nothing to fit isn't written.
#[cfg(any(windows, test))]
fn fit_file(
    file: &std::path::Path,
    copies: Option<&std::path::Path>,
    room: Option<Size>,
) -> Result<(), String> {
    let before = read_doc(file)?;
    let mut doc = before.clone();
    if !scene::known_shape(&doc) || refit(&mut doc, room) == 0 {
        return Ok(());
    }
    if let Some(copies) = copies {
        keep_copy(copies, &before)?;
    }
    write_file(file, &doc)
}

/// The room a window LIVE Studio opens has: the main monitor's work area on Windows, where windows
/// are held to it. None elsewhere: a Mac opens them at any size.
#[cfg(windows)]
pub use watch::{room, start};
#[cfg(not(windows))]
pub fn room() -> Option<Size> {
    None
}

#[cfg(windows)]
mod watch {
    use super::{fit_file, Looks, Size};
    use crate::live_studio::{backups_dir, data_file, one_at_a_time, running};
    use std::path::Path;
    use std::time::{Duration, SystemTime};
    use tauri::AppHandle;
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTOPRIMARY,
    };
    use windows::Win32::UI::HiDpi::{
        GetDpiForMonitor, SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        MDT_EFFECTIVE_DPI,
    };

    const EVERY: Duration = Duration::from_secs(2);
    /// Its helpers are gone and its file is closed by then, as after a setup's own quit.
    const SETTLE: Duration = Duration::from_millis(500);

    pub fn room() -> Option<Size> {
        let mut monitor = MONITORINFO {
            cbSize: u32::try_from(size_of::<MONITORINFO>()).ok()?,
            ..Default::default()
        };
        let (mut dpi, mut dpi_y) = (0, 0);
        // SAFETY: the structs live through the calls, the first with its size set; this thread's DPI
        // mode is put back.
        unsafe {
            let before = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let main = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
            let read = GetMonitorInfoW(main, &raw mut monitor).as_bool()
                && GetDpiForMonitor(main, MDT_EFFECTIVE_DPI, &raw mut dpi, &raw mut dpi_y).is_ok();
            SetThreadDpiAwarenessContext(before);
            if !read {
                return None;
            }
        }
        let work = monitor.rcWork;
        let units = |pixels: i32| (f64::from(pixels) * 96.0 / f64::from(dpi.max(96))).floor();
        let (w, h) = (units(work.right - work.left), units(work.bottom - work.top));
        // A room too small to be a monitor's: a session with no screen.
        (w >= 640.0 && h >= 400.0).then_some((w, h))
    }

    /// While the app runs, fits LIVE Studio's Overtok Links to the monitor whenever LIVE Studio is
    /// closed.
    pub fn start(app: AppHandle) {
        let _ = std::thread::Builder::new()
            .name("live-studio-fit".into())
            .spawn(move || {
                let mut looks = Looks::new();
                loop {
                    look(&app, &mut looks);
                    std::thread::sleep(EVERY);
                }
            });
    }

    /// The file and the room at a look: with neither changed, there's nothing to read again.
    type Seen = (SystemTime, Size);

    fn look(app: &AppHandle, looks: &mut Looks<Seen>) {
        let Some(file) = data_file() else { return };
        let seen = |file: &Path| {
            let written = std::fs::metadata(file).and_then(|of| of.modified()).ok()?;
            Some((written, room()?))
        };
        // The file first: listing every program on the PC costs far more, and most looks end here.
        if !seen(&file).is_some_and(|now| looks.due(now)) || running() {
            return;
        }
        std::thread::sleep(SETTLE);
        // Not under a setup, nor once LIVE Studio is open again: at the next look.
        let _ = one_at_a_time(|| {
            let Some(now) = seen(&file).filter(|_| !running()) else {
                return Ok(());
            };
            // Apart from the setups' copies, which these would push out.
            let copies = backups_dir(app).map(|dir| dir.join("fits"));
            let went = copies.and_then(|copies| {
                let first = looks.failures(now) == 0;
                fit_file(&file, first.then_some(copies.as_path()), Some(now.1))
            });
            match went {
                Ok(()) => looks.settle(seen(&file)),
                Err(_) => looks.fail(now),
            }
            Ok(())
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PORTRAIT: Size = (1080.0, 1920.0);
    const LANDSCAPE: Size = (1920.0, 1080.0);
    /// Main monitors less a 48 px taskbar, in CSS pixels at their scaling.
    const HD: Size = (1920.0, 1032.0);
    const HD_125: Size = (1536.0, 825.0);
    const QHD: Size = (2560.0, 1392.0);

    fn shape(page: Size, room: Size) -> (f64, f64, bool) {
        let Shape { cx, cy, turned } = Shape::of(page, Some(room));
        assert!(
            cx <= room.0 && cy <= room.1,
            "{cx} × {cy} is cut by {room:?}"
        );
        (cx, cy, turned)
    }

    #[test]
    fn lays_a_portrait_page_down_on_a_monitor_too_short_for_it() {
        assert_eq!(shape(PORTRAIT, QHD), (1920.0, 1080.0, true));
        assert_eq!(shape(PORTRAIT, HD), (1834.0, 1032.0, true));
        assert_eq!(shape(PORTRAIT, HD_125), (1466.0, 824.0, true));
    }

    #[test]
    fn leaves_a_page_upright_where_it_fits_or_is_no_smaller() {
        // 4K at 100 %, and a monitor standing on its side.
        assert_eq!(shape(PORTRAIT, (3840.0, 2112.0)), (1080.0, 1920.0, false));
        assert_eq!(shape(PORTRAIT, (1080.0, 1872.0)), (1052.0, 1872.0, false));
        // A landscape page only loses the taskbar's height.
        assert_eq!(shape(LANDSCAPE, HD), (1834.0, 1032.0, false));
        assert_eq!(shape(LANDSCAPE, QHD), (1920.0, 1080.0, false));
        assert_eq!(
            Shape::of(PORTRAIT, None),
            Shape {
                cx: 1080.0,
                cy: 1920.0,
                turned: false
            }
        );
    }

    #[test]
    fn turns_a_link_and_back_keeping_the_rest_of_it() {
        for (upright, turned) in [
            ("https://o.live/o/tok", "https://o.live/o/tok?turn=left"),
            (
                "https://o.live/o/tok?test=1",
                "https://o.live/o/tok?test=1&turn=left",
            ),
            (
                "https://o.live/o/game-link#a?b",
                "https://o.live/o/game-link?turn=left#a?b",
            ),
        ] {
            assert_eq!(turn_link(upright, true), turned);
            assert_eq!(turn_link(turned, true), turned);
            assert_eq!(turn_link(turned, false), upright);
            assert!(is_turned(turned) && !is_turned(upright));
        }
    }

    const LINK: &str = "https://app.overtok.live/o/token-1";

    /// A LIVE Studio file with one portrait scene (765 × 1360 units) holding `source`.
    fn studio(source: Value) -> Value {
        json!({ "SourceService": { "state": {
            "scenes": [{ "id": "v1", "orientation": "vertical" }],
            "currentScene": "v1",
            "sceneSource": { "v1": { "order": ["s1"], "data": { "s1": source } } }
        } } })
    }

    fn source(doc: &Value) -> &Value {
        &doc["SourceService"]["state"]["sceneSource"]["v1"]["data"]["s1"]
    }

    /// A Link as 0.1.13 wrote it: the whole canvas, upright.
    fn whole(url: &str) -> Value {
        let area = Area {
            x: 0.0,
            y: 0.0,
            w: 765.0,
            h: 1360.0,
        };
        json!({
            "id": "s1", "type": "browser", "name": "Overtok", "lock": true, "sourceId": "17",
            "clip": { "x": 0, "y": 0, "z": 0, "w": 0 },
            "transform": Shape::of(PORTRAIT, None).place(area, (765.0, 1360.0)),
            "payload": { "url": url, "enableCustomResolution": true, "cx": 1080, "cy": 1920, "enableAudio": true }
        })
    }

    /// Where viewers see a source: its box on the canvas after LIVE Studio turned it.
    fn seen(source: &Value) -> [f64; 4] {
        let of = |part: &str, name: &str| source[part][name].as_f64().unwrap();
        let scale = of("transform", "scaleX");
        let (w, h) = (of("payload", "cx") * scale, of("payload", "cy") * scale);
        let (x, y) = (
            of("transform", "translateX") + w / 2.0,
            of("transform", "translateY") + h / 2.0,
        );
        let (w, h) = if of("transform", "rotateAngle") == 90.0 {
            (h, w)
        } else {
            (w, h)
        };
        [x - w / 2.0, y - h / 2.0, w, h].map(|n| (n * 10.0).round() / 10.0)
    }

    #[test]
    fn fits_a_link_from_an_older_setup_and_only_once() {
        let mut doc = studio(whole(LINK));
        assert_eq!(refit(&mut doc, Some(HD)), 1);
        let now = source(&doc);
        assert_eq!(now["payload"]["url"], format!("{LINK}?turn=left"));
        assert_eq!(
            (&now["payload"]["cx"], &now["payload"]["cy"]),
            (&json!(1834.0), &json!(1032.0))
        );
        assert_eq!(now["transform"]["rotateAngle"], 90);
        assert_eq!(seen(now), [0.0, 0.2, 765.0, 1359.5]);
        assert_eq!(
            (&now["lock"], &now["sourceId"], &now["name"]),
            (&json!(true), &json!("17"), &json!("Overtok"))
        );
        assert_eq!(refit(&mut doc, Some(HD)), 0);
        // Another monitor, then one it fits upright.
        assert_eq!(refit(&mut doc, Some(QHD)), 1);
        assert_eq!(source(&doc)["payload"]["cx"], 1920.0);
        assert_eq!(refit(&mut doc, None), 1);
        assert_eq!(source(&doc)["payload"]["url"], LINK);
        assert_eq!(seen(source(&doc)), [0.0, 0.0, 765.0, 1360.0]);
    }

    #[test]
    fn keeps_a_link_where_the_streamer_put_it() {
        let mut mine = whole(LINK);
        mine["name"] = json!("My overlays");
        mine["lock"] = json!(false);
        mine["transform"]["scaleX"] = json!(0.25);
        mine["transform"]["scaleY"] = json!(0.25);
        mine["transform"]["translateX"] = json!(400.0);
        mine["transform"]["translateY"] = json!(-20.0);
        let mut doc = studio(mine);
        let before = seen(source(&doc));
        assert_eq!(before, [400.0, -20.0, 270.0, 480.0]);
        assert_eq!(refit(&mut doc, Some(QHD)), 1);
        assert_eq!(seen(source(&doc)), before);
        assert_eq!(source(&doc)["name"], "My overlays");
    }

    /// A Link a setup laid down on a 1080p monitor, then changed by hand in LIVE Studio.
    fn fitted(change: impl Fn(&mut Value)) -> Value {
        let mut doc = studio(whole(LINK));
        assert_eq!(refit(&mut doc, Some(HD)), 1);
        let mut source = source(&doc).clone();
        change(&mut source);
        studio(source)
    }

    #[test]
    fn stands_a_page_up_again_that_an_edit_left_on_its_side() {
        let new_link = "https://app.overtok.live/o/token-2";
        let typed = |source: &mut Value| {
            source["payload"]["cx"] = json!(1080);
            source["payload"]["cy"] = json!(1920);
        };
        for (mut doc, link) in [
            // Another link pasted over it, then the size the steps by hand ask for.
            (fitted(|s| s["payload"]["url"] = json!(new_link)), new_link),
            (fitted(typed), LINK),
            (
                fitted(|s| {
                    typed(s);
                    s["payload"]["url"] = json!(new_link);
                }),
                new_link,
            ),
            (fitted(|s| s["transform"]["rotateAngle"] = json!(0)), LINK),
        ] {
            let before = doc.clone();
            assert_eq!(refit(&mut doc, Some(HD)), 1, "{before}");
            let now = source(&doc);
            assert_eq!(now["payload"]["url"], format!("{link}?turn=left"));
            assert_eq!(now["payload"]["cx"], 1834.0);
            assert_eq!(seen(now), [0.0, 0.2, 765.0, 1359.5]);
            assert_eq!(refit(&mut doc, Some(HD)), 0);
        }
        let mut doc =
            fitted(|s| s["payload"]["url"] = json!("https://app.overtok.live/o/game-link#b"));
        assert_eq!(refit(&mut doc, None), 1);
        assert_eq!(
            source(&doc)["payload"]["url"],
            "https://app.overtok.live/o/game-link#b"
        );
        assert_eq!(seen(source(&doc)), [0.0, 0.0, 765.0, 1360.0]);
    }

    #[test]
    fn tries_a_file_again_a_few_times_then_waits_for_it_to_change() {
        let mut looks = Looks::new();
        for failed in 0..Looks::<u8>::TRIES {
            assert!(looks.due(1));
            assert_eq!(looks.failures(1), failed);
            looks.fail(1);
        }
        assert!(!looks.due(1) && looks.due(2));
        looks.fail(2);
        assert!(looks.due(2));
        // Changed since: its own first try, with its own copy.
        assert_eq!(looks.failures(3), 0);
        looks.settle(Some(3));
        assert!(!looks.due(3));
    }

    #[test]
    fn keeps_a_copy_of_a_file_it_changes_and_of_no_other() {
        let dir = std::env::temp_dir().join(format!("overtok-fit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (file, copies) = (dir.join("services.json"), dir.join("fits"));
        let copied = || std::fs::read_dir(&copies).map_or(0, Iterator::count);
        assert!(fit_file(&file, Some(&copies), Some(HD)).is_err());
        let doc = studio(whole(LINK));
        std::fs::write(&file, doc.to_string()).unwrap();
        // A second try keeps none: the first did.
        fit_file(&file, None, Some(QHD)).unwrap();
        assert_eq!(copied(), 0);
        fit_file(&file, Some(&copies), Some(HD)).unwrap();
        assert_eq!(copied(), 1);
        fit_file(&file, Some(&copies), Some(HD)).unwrap();
        assert_eq!(copied(), 1);
        assert_eq!(source(&read_doc(&file).unwrap())["payload"]["cx"], 1834.0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn leaves_what_isnt_a_whole_overtok_page_alone() {
        let alter = |part: &str, name: &str, value: Value| {
            let mut other = whole(LINK);
            other[part][name] = value;
            other
        };
        for other in [
            whole("https://example.com/o/token-1"),
            // One overlay's own link, which fits its overlay whatever its size, and the camera's.
            whole("https://app.overtok.live/o/token-1/chat"),
            whole("https://app.overtok.live/o/camera-link#x"),
            alter("payload", "enableCustomResolution", json!(false)),
            alter("payload", "cx", json!(800)),
            alter("transform", "scaleY", json!(0.5)),
            alter("transform", "rotateAngle", json!(180)),
            // Unlocked and turned by hand: a LIVE held sideways.
            {
                let mut turned = alter("transform", "rotateAngle", json!(90));
                turned["lock"] = json!(false);
                turned
            },
            alter("transform", "flipH", json!(true)),
            alter("clip", "y", json!(0.2)),
            json!({ "type": "camera" }),
        ] {
            let mut doc = studio(other);
            let before = doc.clone();
            assert_eq!(refit(&mut doc, Some(HD)), 0, "{before}");
            assert_eq!(doc, before);
        }
    }

    #[test]
    fn fits_the_game_link_and_a_landscape_scenes_link() {
        let mut doc = studio(whole("https://app.overtok.live/o/game-link#secret"));
        assert_eq!(refit(&mut doc, Some(HD)), 1);
        assert_eq!(
            source(&doc)["payload"]["url"],
            "https://app.overtok.live/o/game-link?turn=left#secret"
        );
        let mut wide = whole(LINK);
        let area = Area {
            x: 0.0,
            y: 0.0,
            w: 1360.0,
            h: 765.0,
        };
        wide["transform"] = Shape::of(LANDSCAPE, None).place(area, (1360.0, 765.0));
        wide["payload"]["cx"] = json!(1920);
        wide["payload"]["cy"] = json!(1080);
        let mut doc = studio(wide);
        doc["SourceService"]["state"]["scenes"][0]["orientation"] = json!("horizontal");
        assert_eq!(refit(&mut doc, Some(HD)), 1);
        assert_eq!(source(&doc)["payload"]["url"], LINK);
        assert_eq!(source(&doc)["payload"]["cy"], 1032.0);
        assert_eq!(source(&doc)["transform"]["rotateAngle"], 0);
    }
}

/// On Windows, by hand, with LIVE Studio closed (`cargo test -- --ignored fits_the_links_here`): the
/// real monitor and the real file, which it changes.
#[cfg(all(windows, test))]
mod real {
    use super::*;
    use crate::live_studio::{data_file, read_doc, write_file};

    #[test]
    #[ignore = "changes LIVE Studio's file on this computer"]
    fn fits_the_links_here() {
        let room = room();
        println!("room: {room:?}");
        let file = data_file().unwrap();
        let mut doc = read_doc(&file).unwrap();
        println!("fitted: {}", refit(&mut doc, room));
        write_file(&file, &doc).unwrap();
        assert_eq!(refit(&mut read_doc(&file).unwrap(), room), 0);
    }
}
