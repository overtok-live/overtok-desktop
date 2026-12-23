//! TikTok LIVE Studio set up by the app (ADR 0010, 2026-12-21): LIVE Studio has no remote control,
//! but it reads its scenes once when it starts from a plain JSON file (`TTStore/services.json` in
//! its data folder) and writes the whole file back as it runs. So, on the streamer's click and
//! never during a LIVE (nor when that can't be told), the app quits LIVE Studio, keeps a copy of the
//! file, adds Overtok's scene link as a locked Link source on top of a scene (`scene.rs`), and
//! opens LIVE Studio again. Undo takes that source out the same way, keeping every change made in
//! LIVE Studio since. On Windows, where LIVE Studio runs as administrator, closing it and opening it
//! again takes the streamer's yes (`allowed.rs`). A setup also sets OBS straight where it's a camera there (`cameras.rs`), and on
//! Windows, where LIVE Studio cuts a Link taller than the monitor, asks for a shape that fits
//! (`fit.rs`) and has LIVE Studio fill the phone's screen (`fill.rs`). Windows and macOS; LIVE Studio has no Linux build.

#[cfg(windows)]
mod allowed;
mod cameras;
mod fill;
#[cfg(target_os = "macos")]
mod fill_mac;
mod fit;
pub mod report;
mod scene;
mod socket;
#[cfg(windows)]
mod win;

use report::note;
use scene::{Canvas, Link};
use serde::Serialize;
use serde_json::Value;
use std::cell::RefCell;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager};

#[cfg(windows)]
pub use allowed::is_the_copy;
#[cfg(windows)]
pub use fit::start as fit_links;

/// How long LIVE Studio gets to quit (it saves first) before the streamer is asked to close it.
/// Windows also picks Fill screen first, fifteen seconds at most.
const QUIT_WAIT: Duration = Duration::from_secs(if cfg!(windows) { 35 } else { 20 });
/// How long the streamer gets to close it before the app gives up.
const CLOSE_WAIT: Duration = Duration::from_secs(180);
/// How long the streamer gets to read what Windows is about to ask: its question covers the app.
#[cfg(windows)]
const READ_FIRST: Duration = Duration::from_millis(1500);
/// Copies kept of LIVE Studio's file, newest last.
const BACKUPS_KEPT: usize = 5;

/// What the setup knows about LIVE Studio on this computer.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveStudioStatus {
    /// Its settings file exists: LIVE Studio is installed and was opened once.
    installed: bool,
    running: bool,
    /// LIVE now, on LIVE Studio's own word (false when it can't say: not in its editor).
    live: bool,
    /// The file has the shape the app knows how to add to.
    known: bool,
    /// The overlays' setup source is in LIVE Studio, so Undo has something to take out.
    can_undo: bool,
    /// The games' setup source is in LIVE Studio (0.1.11 and newer: the app can add the game link).
    game: bool,
    /// OBS cameras in it flipped or turned (0.1.13 and newer): a setup sets them straight.
    obs_cameras_turned: usize,
    /// Fill screen is picked in LIVE Studio (0.1.17 and newer; none when its file couldn't be read).
    fills_screen: Option<bool>,
    /// Why its file couldn't be read, when it's there and couldn't.
    unread: Option<String>,
    version: Option<String>,
}

fn data_file() -> Option<PathBuf> {
    let base = if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Application Support"))
    } else if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else {
        None
    };
    base.map(|b| {
        b.join("TikTok LIVE Studio")
            .join("TTStore")
            .join("services.json")
    })
}

fn backups_dir(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_local_data_dir()
        .map_err(|_| "write")?
        .join("live-studio-backups");
    std::fs::create_dir_all(&dir).map_err(report::io("write"))?;
    Ok(dir)
}

/// Where the app keeps how the cameras a setup set straight were.
fn cameras_file(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app.path().app_local_data_dir().map_err(|_| "write")?;
    Ok(dir.join("live-studio-cameras.json"))
}

fn backups(dir: &Path) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    all.sort();
    all
}

fn quiet(command: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // No console window flashing up behind the app.
        command.creation_flags(0x0800_0000);
    }
    command
}

fn running() -> bool {
    processes() > 0
}

/// The process of LIVE Studio's app on a Mac.
#[cfg(target_os = "macos")]
fn mac_process() -> Option<i32> {
    let out = quiet(
        Command::new("/usr/bin/pgrep").args(["-f", "TikTok LIVE Studio.app/Contents/MacOS/"]),
    )
    .output()
    .ok()?;
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()?
        .trim()
        .parse()
        .ok()
}

/// How many LIVE Studio processes there are (it runs several).
fn processes() -> usize {
    #[cfg(target_os = "macos")]
    {
        quiet(Command::new("/usr/bin/pgrep").args(["-f", "TikTok LIVE Studio.app/Contents/MacOS/"]))
            .output()
            .map_or(0, |out| {
                String::from_utf8_lossy(&out.stdout).lines().count()
            })
    }
    #[cfg(windows)]
    {
        win::processes().len()
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    0
}

/// LIVE Studio's version (macOS reads the app's Info.plist; Windows says none).
fn version() -> Option<String> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let plist = [
        "/Applications".into(),
        std::env::var("HOME").ok()? + "/Applications",
    ]
    .iter()
    .find_map(|dir: &String| {
        std::fs::read_to_string(format!("{dir}/TikTok LIVE Studio.app/Contents/Info.plist")).ok()
    })?;
    let after = plist
        .split("<key>CFBundleShortVersionString</key>")
        .nth(1)?;
    let value = after.split("<string>").nth(1)?.split("</string>").next()?;
    Some(value.trim().to_string())
}

/// LIVE Studio the program: whether it runs, quitting it, opening it again. Behind a trait so the
/// order of the steps is tested with files in a temporary folder.
trait Studio {
    fn running(&self) -> bool;
    /// Whether a setup may open it where it was closed: on a Mac always, on Windows once the streamer
    /// allowed it (`quit` asks).
    fn opens(&self) -> bool;
    /// Where the running LIVE Studio was started from (Windows: a folder per version).
    fn exe_path(&self) -> Option<String>;
    /// Asks it to quit as its own menu would (it saves its file first) and waits for it. Where the
    /// system won't let the app (LIVE Studio runs as administrator on Windows), the streamer is asked
    /// to allow it (step `allow`); after a no, or when LIVE Studio asks something first, it's theirs
    /// to close (step `close`), and it waits for that.
    fn quit(&self, step: &dyn Fn(&str)) -> Result<(), String>;
    /// Opens it; false when it couldn't.
    fn launch(&self, exe: Option<String>) -> bool;
}

/// The real LIVE Studio on this computer.
#[derive(Default)]
struct Installed {
    /// Fill screen isn't picked in LIVE Studio yet: the copy picks it before closing it. On a Mac it's
    /// picked once LIVE Studio is open again (`live_studio_fill`).
    #[cfg_attr(not(windows), allow(dead_code))]
    fill: bool,
    /// A setup's or a fit's, which opens LIVE Studio where it was closed; an undo leaves it closed.
    #[cfg(windows)]
    opens: bool,
    /// The app's copy running as administrator, once the streamer allowed it: it closed LIVE Studio
    /// and opens it again.
    #[cfg(windows)]
    helper: RefCell<Option<allowed::Helper>>,
}

impl Installed {
    /// For a setup or a fit, which also has a portrait LIVE fill the phone's screen.
    fn filling(file: &Path, canvas: Canvas) -> Self {
        let fill = canvas == Canvas::Portrait
            && read_doc(file).is_ok_and(|doc| !scene::fills_screen(&doc));
        Self {
            fill,
            #[cfg(windows)]
            opens: true,
            #[cfg(windows)]
            helper: RefCell::default(),
        }
    }

    /// Has Windows ask the streamer whether the app's copy may run as administrator (step `allow`).
    #[cfg(windows)]
    fn allow(&self, step: &dyn Fn(&str)) -> bool {
        step("allow");
        std::thread::sleep(READ_FIRST);
        let helper = allowed::ask(self.fill);
        let yes = helper.is_some();
        note(|facts| facts.allowed = Some(yes));
        if yes {
            // Their answer, even to a setup they had left by then: it goes on.
            CANCELLED.store(false, Ordering::SeqCst);
            step("closing");
        }
        self.helper.replace(helper);
        yes
    }
}

impl Studio for Installed {
    fn running(&self) -> bool {
        running()
    }

    fn opens(&self) -> bool {
        #[cfg(windows)]
        {
            self.helper.borrow().is_some()
        }
        #[cfg(not(windows))]
        cfg!(target_os = "macos")
    }

    fn exe_path(&self) -> Option<String> {
        #[cfg(windows)]
        {
            let path = win::processes().into_iter().find_map(win::path_of);
            note(|facts| {
                facts.exe_found = Some(path.is_some());
                facts.studio_version = path.as_deref().and_then(report::version_in);
            });
            path
        }
        #[cfg(not(windows))]
        {
            note(|facts| facts.studio_version = version());
            None
        }
    }

    fn quit(&self, step: &dyn Fn(&str)) -> Result<(), String> {
        let processes_now = processes();
        note(|facts| facts.processes = Some(processes_now));
        CANCELLED.store(false, Ordering::SeqCst);
        if processes_now == 0 {
            // Closed: the same one Yes, to open it once it's set up. After a No it's set up all the
            // same, and theirs to open; not when they left, or opened it meanwhile.
            #[cfg(windows)]
            if self.opens && win::installed().is_some() {
                let yes = self.allow(step);
                if CANCELLED.load(Ordering::SeqCst) || (!yes && running()) {
                    return Err("still_open".into());
                }
            }
            return Ok(());
        }
        #[cfg(target_os = "macos")]
        let answer = quiet(
            Command::new("/usr/bin/osascript")
                .args(["-e", "tell application \"TikTok LIVE Studio\" to quit"]),
        )
        .output();
        #[cfg(windows)]
        let answer = allowed::close();
        #[cfg(not(any(target_os = "macos", windows)))]
        let answer = Err(std::io::ErrorKind::Unsupported.into());
        report::quit_answer(&answer);
        let asked = answer.is_ok_and(|out| out.status.success());
        #[cfg(windows)]
        let asked = asked || self.allow(step);
        let asked_at = Instant::now();
        let gone = |wait: Duration| {
            let from = Instant::now();
            while from.elapsed() < wait && !CANCELLED.load(Ordering::SeqCst) {
                if !running() {
                    // Its helpers write nothing; a moment for the file to be closed.
                    std::thread::sleep(Duration::from_millis(500));
                    return true;
                }
                std::thread::sleep(Duration::from_millis(250));
            }
            false
        };
        let closed = (asked && gone(QUIT_WAIT)) || {
            note(|facts| facts.asked_streamer = Some(true));
            step("close");
            gone(CLOSE_WAIT)
        };
        note(|facts| {
            facts.quit_wait_ms = u64::try_from(asked_at.elapsed().as_millis()).ok();
            facts.processes_left = (!closed).then(processes);
        });
        if closed {
            Ok(())
        } else {
            Err("still_open".into())
        }
    }

    fn launch(&self, exe: Option<String>) -> bool {
        #[cfg(target_os = "macos")]
        {
            let _ = exe;
            quiet(Command::new("/usr/bin/open").args(["-a", "TikTok LIVE Studio"]))
                .spawn()
                .is_ok()
        }
        #[cfg(windows)]
        {
            // Opened by the copy, LIVE Studio needs no question of its own.
            let helper = self.helper.take();
            let opened = helper.as_ref().is_some_and(allowed::Helper::open_again);
            // On its home screen LIVE Studio had no settings to press: the copy waits for the studio.
            let waits = self.fill
                && opened
                && !data_file()
                    .is_some_and(|file| read_doc(&file).is_ok_and(|doc| scene::fills_screen(&doc)));
            if waits {
                *WAITING.lock().unwrap_or_else(|held| held.into_inner()) = helper;
            }
            opened || exe.is_some_and(|exe| win::open(&exe))
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            let _ = exe;
            false
        }
    }
}

/// Writes a file and waits for the disk to have it: people switch the computer off right after LIVE
/// Studio. None is left half written.
fn write_through(path: &Path, text: &str) -> std::io::Result<()> {
    let result = std::fs::File::create(path).and_then(|mut file| {
        file.write_all(text.as_bytes())?;
        file.sync_all()
    });
    if result.is_err() {
        let _ = std::fs::remove_file(path);
    }
    result
}

/// Writes the file whole: a copy beside it, read back, then renamed over it, so LIVE Studio's file
/// is either as it was or as written, never half. The copy goes on any failure.
fn write_file(path: &Path, doc: &Value) -> Result<(), String> {
    let text = serde_json::to_string(doc).map_err(|_| "write")?;
    let tmp = path.with_extension("json.overtok");
    let result = write_through(&tmp, &text)
        .and_then(|()| std::fs::read_to_string(&tmp))
        .map_err(report::io("write"))
        .and_then(|back| {
            serde_json::from_str::<Value>(&back)
                .map(|_| ())
                .map_err(|_| "write".to_string())
        })
        .and_then(|()| std::fs::rename(&tmp, path).map_err(report::io("write")));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

fn read_doc(path: &Path) -> Result<Value, String> {
    serde_json::from_str(&std::fs::read_to_string(path).map_err(report::io("shape"))?)
        .map_err(|_| "shape".into())
}

/// A copy of the file as LIVE Studio left it, kept in case a setup has to be put right by hand
/// (the newest few; undo doesn't need them).
fn keep_copy(dir: &Path, doc: &Value) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(report::io("write"))?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let text = serde_json::to_string(doc).map_err(|_| "write")?;
    write_through(&dir.join(format!("services-{stamp}.json")), &text)
        .map_err(report::io("write"))?;
    let all = backups(dir);
    for old in all.iter().take(all.len().saturating_sub(BACKUPS_KEPT)) {
        let _ = std::fs::remove_file(old);
    }
    Ok(())
}

/// Closes LIVE Studio, changes its file with `edit` and opens it again (whatever happened, once it
/// was closed). `edit` is tried on the file first, so what can't be done never costs a restart.
/// Returns whether LIVE Studio is open again.
fn with_studio_closed(
    studio: &impl Studio,
    file: &Path,
    copies: Option<&Path>,
    step: &dyn Fn(&str),
    edit: &dyn Fn(&mut Value) -> Result<(), String>,
) -> Result<bool, String> {
    let mut trial = read_doc(file)?;
    edit(&mut trial)?;
    let exe = studio.exe_path();
    let was_running = studio.running();
    step("closing");
    studio.quit(step)?;
    let result = (|| {
        step(if copies.is_some() {
            "adding"
        } else {
            "removing"
        });
        // What LIVE Studio saved as it quit.
        let before = read_doc(file)?;
        note(|facts| facts.fills_screen = Some(scene::fills_screen(&before)));
        let mut doc = before.clone();
        edit(&mut doc)?;
        if let Some(dir) = copies {
            keep_copy(dir, &before)?;
        }
        write_file(file, &doc)
    })();
    // A setup opens it even if it was closed; an undo only what was running.
    let reopen = was_running || (copies.is_some() && studio.opens());
    let open = reopen && {
        step("opening");
        studio.launch(exe)
    };
    note(|facts| facts.reopened = Some(open));
    result.map(|()| open)
}

/// A setup: the link added, and OBS as a camera set straight, so what's drawn in OBS isn't mirrored
/// on the LIVE. How the cameras were goes to `cameras_file`, for the undo.
fn set_up(
    studio: &impl Studio,
    file: &Path,
    copies: &Path,
    cameras_file: &Path,
    step: &dyn Fn(&str),
    (url, canvas): (&str, Canvas),
) -> Result<bool, String> {
    let link = Link::of(url).ok_or("link")?;
    let id = new_id();
    let room = fit::room();
    note(|facts| facts.room = room);
    let fixed = RefCell::new(Vec::new());
    let open = with_studio_closed(studio, file, Some(copies), step, &|doc| {
        scene::add_source(doc, url, canvas, &id, room)?;
        let cameras = cameras::count(doc);
        fixed.replace(cameras::straighten(doc));
        note(|facts| {
            facts.obs_cameras = Some(cameras);
            facts.obs_cameras_fixed = fixed.borrow().iter().map(|camera| camera.was).collect();
        });
        Ok(())
    })?;
    // LIVE Studio is set up by now: an undo that can't turn the cameras back is no reason to fail.
    let _ = cameras::keep(cameras_file, link, &fixed.borrow()).map_err(report::io("write"));
    Ok(open)
}

/// An undo: the link's source taken out, and the cameras its setup set straight as they were.
fn undo(
    studio: &impl Studio,
    file: &Path,
    cameras_file: &Path,
    step: &dyn Fn(&str),
    link: Link,
) -> Result<bool, String> {
    let cameras = cameras::kept(cameras_file, link);
    let open = with_studio_closed(studio, file, None, step, &|doc| {
        scene::remove_setup_source(doc, link)?;
        let restored = cameras::turn_back(doc, &cameras);
        note(|facts| facts.obs_cameras_restored = Some(restored));
        Ok(())
    })?;
    let _ = cameras::forget(cameras_file, link).map_err(report::io("write"));
    Ok(open)
}

/// The streamer left the setup while it waited for them to close LIVE Studio: closing it later on
/// is no yes to the setup.
static CANCELLED: AtomicBool = AtomicBool::new(false);

/// Stops the wait for the streamer to close LIVE Studio, if there's one; the setup or undo then
/// ends with `still_open`, nothing changed. Stops picking Fill screen too.
#[tauri::command]
pub fn live_studio_cancel() {
    CANCELLED.store(true, Ordering::SeqCst);
    stop_filling();
}

/// Whose turn it is to pick Fill screen: a run goes on while this is its own number, so a cancel, a
/// newer run or a setup ends it for good, whatever comes after.
static FILL_TURN: AtomicU64 = AtomicU64::new(0);

/// The administrator copy waiting for the studio to open after a setup, until nobody wants it.
#[cfg(windows)]
static WAITING: std::sync::Mutex<Option<allowed::Helper>> = std::sync::Mutex::new(None);

/// Ends any run picking Fill screen, the copy waiting to do it with it. Before another change to
/// LIVE Studio, and before an update: the copy is this program running.
pub fn stop_filling() -> u64 {
    #[cfg(windows)]
    drop(
        WAITING
            .lock()
            .unwrap_or_else(|held| held.into_inner())
            .take(),
    );
    FILL_TURN.fetch_add(1, Ordering::SeqCst) + 1
}

/// One setup or undo at a time: a second click while one runs gets `busy`.
static BUSY: AtomicBool = AtomicBool::new(false);

fn one_at_a_time<T>(run: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    if BUSY.swap(true, Ordering::SeqCst) {
        return Err("busy".into());
    }
    stop_filling();
    let result = run();
    BUSY.store(false, Ordering::SeqCst);
    result
}

/// Not while LIVE, and not when that can't be told: Overtok's word (from the dashboard) first,
/// then LIVE Studio's own socket. A closed LIVE Studio isn't LIVE.
fn refuse_if_live(app: &AppHandle) -> Result<(), String> {
    let overtok = app
        .state::<crate::updater::Updates>()
        .live
        .lock()
        .map(|live| *live)
        .unwrap_or(None);
    note(|facts| facts.overtok_live = overtok);
    if overtok == Some(true) {
        return Err("live".into());
    }
    if !running() {
        return Ok(());
    }
    let studio = socket::is_live();
    note(|facts| facts.studio_live = studio);
    match studio {
        Some(true) => Err("live".into()),
        Some(false) => Ok(()),
        None if overtok == Some(false) => Ok(()),
        None => Err("unsure".into()),
    }
}

/// Only Overtok's own scene links go into LIVE Studio.
pub fn check_link(url: &str) -> Result<(), String> {
    let parsed = tauri::Url::parse(url).map_err(|_| "link")?;
    let origin_ok = matches!(
        (parsed.scheme(), parsed.host_str(), parsed.port()),
        (
            "https",
            Some("app.overtok.live" | "app.dev.overtok.live"),
            None
        ) | ("http", Some("localhost"), Some(3000))
    );
    if !origin_ok || !parsed.path().starts_with("/o/") || parsed.path().len() <= 3 {
        return Err("link".into());
    }
    Ok(())
}

fn new_id() -> String {
    use rand::Rng;
    let bytes: [u8; 16] = rand::thread_rng().gen();
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    // A version-4 UUID, as LIVE Studio's own ids.
    format!(
        "{}-{}-4{}-{}{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[13..16],
        ["8", "9", "a", "b"][usize::from(bytes[8] & 3)],
        &hex[17..20],
        &hex[20..32]
    )
}

/// Where the setup is, for the dashboard's progress: `closing`, `allow` (Windows is asking the
/// streamer whether the app may close LIVE Studio), `close` (they have to), `adding` or `removing`,
/// `opening`; for Fill screen, `allowFill` and `fill`.
fn step(app: &AppHandle, name: &str) {
    let _ = app.emit("live-studio-step", name);
}

#[tauri::command]
pub async fn live_studio_status(app: AppHandle) -> LiveStudioStatus {
    tauri::async_runtime::spawn_blocking(move || {
        let file = data_file();
        let (doc, unread) = report::noted(|| file.as_deref().and_then(|path| read_doc(path).ok()));
        let running = running();
        let overtok_live = app
            .state::<crate::updater::Updates>()
            .live
            .lock()
            .is_ok_and(|live| *live == Some(true));
        LiveStudioStatus {
            installed: file.is_some_and(|path| path.exists()),
            running,
            live: overtok_live || (running && socket::is_live() == Some(true)),
            known: doc.as_ref().is_some_and(scene::known_shape),
            can_undo: doc
                .as_ref()
                .is_some_and(|doc| scene::has_setup_source(doc, Link::Scene)),
            game: doc
                .as_ref()
                .is_some_and(|doc| scene::has_setup_source(doc, Link::Game)),
            obs_cameras_turned: doc.as_ref().map_or(0, |doc| cameras::turned(doc).len()),
            fills_screen: doc.as_ref().map(scene::fills_screen),
            unread: unread.io.filter(|kind| kind != "NotFound"),
            version: version(),
        }
    })
    .await
    .unwrap_or(LiveStudioStatus {
        installed: false,
        running: false,
        live: false,
        known: false,
        can_undo: false,
        game: false,
        obs_cameras_turned: 0,
        fills_screen: None,
        unread: None,
        version: None,
    })
}

/// Adds the scene link (on top) or the game link (under the overlays) to LIVE Studio, and sets OBS
/// as a camera straight; answers whether LIVE Studio is open again. Errors: `link`, `not_installed`,
/// `busy`, `live`, `unsure`, `shape`, `no_scene`, `still_open`, `write`.
#[tauri::command]
pub async fn live_studio_set_up(
    app: AppHandle,
    url: String,
    canvas: Canvas,
) -> Result<bool, String> {
    report::forget();
    tauri::async_runtime::spawn_blocking(move || {
        check_link(&url)?;
        let file = data_file().filter(|p| p.exists()).ok_or("not_installed")?;
        one_at_a_time(|| {
            report::kept(|| {
                let copies = backups_dir(&app)?;
                refuse_if_live(&app)?;
                set_up(
                    &Installed::filling(&file, canvas),
                    &file,
                    &copies,
                    &cameras_file(&app)?,
                    &|name| step(&app, name),
                    (&url, canvas),
                )
            })
        })
    })
    .await
    .map_err(|_| "write".to_string())?
}

/// Gives the Overtok Links already in LIVE Studio the shape and turn this monitor wants, by closing
/// it and opening it again: what `fit.rs` does whenever it's closed, without waiting for that. For a
/// size typed over the app's, or a Link LIVE Studio cut. Answers and errors as a setup's.
#[tauri::command]
pub async fn live_studio_fit(app: AppHandle) -> Result<bool, String> {
    report::forget();
    tauri::async_runtime::spawn_blocking(move || {
        let file = data_file().filter(|p| p.exists()).ok_or("not_installed")?;
        one_at_a_time(|| {
            report::kept(|| {
                let copies = backups_dir(&app)?.join("fits");
                refuse_if_live(&app)?;
                with_studio_closed(
                    &Installed::filling(&file, Canvas::Portrait),
                    &file,
                    Some(&copies),
                    &|name| step(&app, name),
                    &|doc| {
                        if !scene::known_shape(doc) {
                            return Err("shape".into());
                        }
                        fit::refit(doc, fit::room());
                        Ok(())
                    },
                )
            })
        })
    })
    .await
    .map_err(|_| "write".to_string())?
}

/// Picks Fill screen in the LIVE Studio that's open, where a setup couldn't: on a Mac, and on Windows
/// when it wasn't running. The streamer allows it first (step `allowFill`: macOS' Accessibility, or
/// Windows' question), then it's pressed (step `fill`). Whether it's picked. Errors: `closed` (LIVE
/// Studio isn't open), `live`, `unsure`, `refused` (or called off), `busy`, `not_installed`. It takes
/// no turn from a setup or an undo: they go ahead, and end it.
#[tauri::command]
pub async fn live_studio_fill(app: AppHandle) -> Result<bool, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let file = data_file().filter(|p| p.exists()).ok_or("not_installed")?;
        if BUSY.load(Ordering::SeqCst) {
            return Err("busy".into());
        }
        if read_doc(&file).is_ok_and(|doc| scene::fills_screen(&doc)) {
            return Ok(true);
        }
        let turn = stop_filling();
        let still = || FILL_TURN.load(Ordering::SeqCst) == turn;
        let picked = pick_fill(&app, &|name| step(&app, name), &still);
        if still() {
            picked
        } else {
            Err("refused".into())
        }
    })
    .await
    .map_err(|_| "refused".to_string())?
}

/// TEST ONLY: `--probe-closed <log> <fill|as-is>`: a setup's run with nothing added.
#[cfg(windows)]
pub fn probe() -> bool {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) != Some("--probe-closed") {
        return false;
    }
    let from = Instant::now();
    let log = PathBuf::from(&args[2]);
    let say = |text: String| {
        let line = format!("{:>6} ms  {text}\n", from.elapsed().as_millis());
        let _ = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log)
            .and_then(|mut f| f.write_all(line.as_bytes()));
    };
    let file = data_file().unwrap();
    say(format!("installed: {:?}, running: {}", win::installed(), running()));
    let mut studio = Installed::filling(&file, Canvas::Portrait);
    say(format!("fill to pick: {}", studio.fill));
    if args[3] == "fill" {
        studio.fill = true;
    }
    let (open, facts) = report::noted(|| {
        with_studio_closed(
            &studio,
            &file,
            Some(&log.with_extension("copies")),
            &|name| say(format!("step {name}")),
            &|_| Ok(()),
        )
    });
    say(format!("open: {open:?}, running: {}, {facts:?}", running()));
    if args[3] == "fill" {
        // As `launch` does where Fill screen isn't picked: the file here says it is.
        let kept = WAITING.lock().unwrap().is_some();
        say(format!("copy kept waiting: {kept}"));
    }
    say("over".into());
    true
}

/// Has macOS ask the streamer to allow Overtok under Accessibility, unless they have.
#[cfg(target_os = "macos")]
fn wait_until_allowed(
    app: &AppHandle,
    step: &dyn Fn(&str),
    still: &dyn Fn() -> bool,
) -> Result<(), String> {
    if fill_mac::allowed() {
        return Ok(());
    }
    step("allowFill");
    fill_mac::ask(&app.config().identifier);
    let from = Instant::now();
    while !fill_mac::allowed() {
        if !still() || from.elapsed() > CLOSE_WAIT {
            return Err("refused".into());
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn pick_fill(
    app: &AppHandle,
    step: &dyn Fn(&str),
    still: &dyn Fn() -> bool,
) -> Result<bool, String> {
    /// A setup opened it a moment ago: its process takes a little to show.
    const OPENS: Duration = Duration::from_secs(10);
    let from = Instant::now();
    let studio = loop {
        if let Some(studio) = mac_process() {
            break studio;
        }
        if !still() || from.elapsed() > OPENS {
            return Err("closed".into());
        }
        std::thread::sleep(Duration::from_millis(250));
    };
    wait_until_allowed(app, step, still)?;
    step("fill");
    // Asked right before it's pressed: they may have gone LIVE meanwhile.
    let refused = RefCell::new(None);
    let picked = fill_mac::press(studio, still, &|| match refuse_if_live(app) {
        Ok(()) => true,
        Err(why) => {
            refused.replace(Some(why));
            false
        }
    });
    match refused.into_inner() {
        Some(why) if !picked => Err(why),
        _ => Ok(picked),
    }
}

#[cfg(windows)]
fn pick_fill(
    app: &AppHandle,
    step: &dyn Fn(&str),
    still: &dyn Fn() -> bool,
) -> Result<bool, String> {
    if !running() {
        return Err("closed".into());
    }
    refuse_if_live(app)?;
    step("allowFill");
    std::thread::sleep(READ_FIRST);
    let helper = allowed::ask_to_fill().ok_or("refused")?;
    step("fill");
    // The copy ends by itself before this does.
    let from = Instant::now();
    while still() && from.elapsed() < CLOSE_WAIT + QUIT_WAIT {
        if let Some(picked) = helper.picked() {
            return Ok(picked);
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Ok(false)
}

#[cfg(not(any(windows, target_os = "macos")))]
fn pick_fill(_: &AppHandle, _: &dyn Fn(&str), _: &dyn Fn() -> bool) -> Result<bool, String> {
    Err("closed".into())
}

/// Takes one setup's source out of LIVE Studio (the overlays' when `link` is missing, as 0.1.10's
/// dashboard asks), keeping every other change made since; answers whether LIVE Studio is open
/// again. Errors: `no_backup` (nothing to undo), `busy`, `live`, `unsure`, `shape`, `still_open`,
/// `write`.
#[tauri::command]
pub async fn live_studio_undo(app: AppHandle, link: Option<Link>) -> Result<bool, String> {
    report::forget();
    let link = link.unwrap_or_default();
    tauri::async_runtime::spawn_blocking(move || {
        let file = data_file().filter(|p| p.exists()).ok_or("no_backup")?;
        one_at_a_time(|| {
            report::kept(|| {
                refuse_if_live(&app)?;
                let cameras = cameras_file(&app)?;
                undo(
                    &Installed::default(),
                    &file,
                    &cameras,
                    &|name| step(&app, name),
                    link,
                )
            })
        })
    })
    .await
    .map_err(|_| "write".to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_must_be_an_overtok_scene_link() {
        assert!(check_link("https://app.overtok.live/o/abc").is_ok());
        assert!(check_link("https://app.dev.overtok.live/o/abc").is_ok());
        assert!(check_link("http://localhost:3000/o/abc").is_ok());
        assert!(check_link("https://app.overtok.live/o/").is_err());
        assert!(check_link("https://app.overtok.live/live").is_err());
        assert!(check_link("https://evil.example/o/abc").is_err());
        assert!(check_link("http://app.overtok.live/o/abc").is_err());
        assert!(check_link("https://app.overtok.live:8443/o/abc").is_err());
        assert!(check_link("file:///etc/passwd").is_err());
    }

    use std::cell::Cell;

    /// LIVE Studio as a test plays it: running or not, quitting or refusing, what it saves as it
    /// quits (`saves`), and what happened, in order.
    struct Fake {
        running: Cell<bool>,
        quits: bool,
        /// Windows won't let the app close it: the streamer does.
        by_hand: bool,
        /// It may be opened where it was closed.
        opens: bool,
        saves: Option<(PathBuf, Value)>,
        log: RefCell<Vec<String>>,
    }

    impl Fake {
        fn new(running: bool) -> Self {
            Fake {
                running: Cell::new(running),
                quits: true,
                by_hand: false,
                opens: false,
                saves: None,
                log: RefCell::default(),
            }
        }
        fn log(&self) -> Vec<String> {
            self.log.borrow().clone()
        }
    }

    impl Studio for Fake {
        fn running(&self) -> bool {
            self.running.get()
        }
        fn opens(&self) -> bool {
            self.opens
        }
        fn exe_path(&self) -> Option<String> {
            self.running.get().then(|| "studio.exe".into())
        }
        fn quit(&self, step: &dyn Fn(&str)) -> Result<(), String> {
            self.log.borrow_mut().push("quit".into());
            if self.by_hand {
                step("close");
            }
            if !self.quits {
                return Err("still_open".into());
            }
            if let Some((path, doc)) = &self.saves {
                std::fs::write(path, doc.to_string()).unwrap();
            }
            self.running.set(false);
            Ok(())
        }
        fn launch(&self, _exe: Option<String>) -> bool {
            self.log.borrow_mut().push("launch".into());
            self.running.set(true);
            true
        }
    }

    const LINK: &str = "https://app.overtok.live/o/token-1";

    fn studio_file() -> Value {
        serde_json::json!({ "SourceService": { "state": {
            "scenes": [{ "id": "v1", "orientation": "vertical" }],
            "currentScene": "v1",
            "lastScenes": [],
            "sceneSource": { "v1": { "order": ["cam"], "data": { "cam": { "type": "camera" } } } },
            "layerMap": {}
        } } })
    }

    /// A fresh folder with LIVE Studio's file in it.
    fn folder(name: &str, doc: &Value) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("overtok-ls-{name}-{}", new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("services.json");
        std::fs::write(&file, doc.to_string()).unwrap();
        (dir, file)
    }

    fn add(doc: &mut Value) -> Result<(), String> {
        scene::add_source(doc, LINK, Canvas::Portrait, "new-1", None)
    }

    fn order(file: &Path) -> Value {
        read_doc(file).unwrap()["SourceService"]["state"]["sceneSource"]["v1"]["order"].clone()
    }

    #[test]
    fn sets_up_on_what_live_studio_saved_as_it_quit_and_opens_it_again() {
        let (dir, file) = folder("setup", &studio_file());
        let mut fake = Fake::new(true);
        // As it quits, LIVE Studio saves a scene the streamer just added a source to.
        let mut saved = studio_file();
        saved["SourceService"]["state"]["sceneSource"]["v1"]["order"] =
            serde_json::json!(["cam", "img"]);
        saved["SourceService"]["state"]["sceneSource"]["v1"]["data"]["img"] =
            serde_json::json!({ "type": "image" });
        fake.saves = Some((file.clone(), saved));
        let copies = dir.join("copies");
        let steps = RefCell::new(Vec::new());
        let open = with_studio_closed(
            &fake,
            &file,
            Some(&copies),
            &|s| steps.borrow_mut().push(s.to_string()),
            &add,
        )
        .unwrap();
        assert!(open);
        assert_eq!(fake.log(), ["quit", "launch"]);
        assert_eq!(*steps.borrow(), ["closing", "adding", "opening"]);
        assert_eq!(order(&file), serde_json::json!(["cam", "img", "new-1"]));
        assert_eq!(backups(&copies).len(), 1);
        assert!(!file.with_extension("json.overtok").exists());
    }

    #[test]
    fn asks_the_streamer_to_close_a_live_studio_the_app_cant_and_carries_on() {
        let (dir, file) = folder("byhand", &studio_file());
        let mut fake = Fake::new(true);
        fake.by_hand = true;
        let steps = RefCell::new(Vec::new());
        let open = with_studio_closed(
            &fake,
            &file,
            Some(&dir.join("copies")),
            &|s| steps.borrow_mut().push(s.to_string()),
            &add,
        );
        assert_eq!(open, Ok(true));
        assert_eq!(*steps.borrow(), ["closing", "close", "adding", "opening"]);
        assert_eq!(order(&file), serde_json::json!(["cam", "new-1"]));
    }

    #[test]
    fn what_cant_be_done_never_closes_live_studio() {
        let mut doc = studio_file();
        doc["SourceService"]["state"]["scenes"][0]["orientation"] = serde_json::json!("horizontal");
        let (dir, file) = folder("noscene", &doc);
        let fake = Fake::new(true);
        let result = with_studio_closed(&fake, &file, Some(&dir.join("copies")), &|_| {}, &add);
        assert_eq!(result, Err("no_scene".into()));
        assert!(fake.log().is_empty());
        assert!(backups(&dir.join("copies")).is_empty());
    }

    #[test]
    fn a_live_studio_that_wont_quit_leaves_the_file_alone() {
        let (dir, file) = folder("stillopen", &studio_file());
        let before = std::fs::read_to_string(&file).unwrap();
        let mut fake = Fake::new(true);
        fake.quits = false;
        let result = with_studio_closed(&fake, &file, Some(&dir.join("copies")), &|_| {}, &add);
        assert_eq!(result, Err("still_open".into()));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
        assert_eq!(fake.log(), ["quit"]);
    }

    #[test]
    fn opens_live_studio_again_even_when_the_edit_fails_after_quitting() {
        let (dir, file) = folder("failafter", &studio_file());
        let mut fake = Fake::new(true);
        // LIVE Studio saves a file of a shape the edit doesn't know as it quits.
        fake.saves = Some((file.clone(), serde_json::json!({ "SourceService": {} })));
        let result = with_studio_closed(&fake, &file, Some(&dir.join("copies")), &|_| {}, &add);
        assert_eq!(result, Err("shape".into()));
        assert_eq!(fake.log(), ["quit", "launch"]);
        assert_eq!(
            read_doc(&file).unwrap(),
            serde_json::json!({ "SourceService": {} })
        );
    }

    #[test]
    fn a_setup_opens_a_live_studio_that_was_closed_where_it_may() {
        for opens in [true, false] {
            let (dir, file) = folder("closed", &studio_file());
            let mut fake = Fake::new(false);
            fake.opens = opens;
            let open = with_studio_closed(&fake, &file, Some(&dir.join("copies")), &|_| {}, &add);
            assert_eq!(open, Ok(opens));
            assert_eq!(fake.log().contains(&"launch".into()), opens);
            assert_eq!(order(&file), serde_json::json!(["cam", "new-1"]));
        }
    }

    #[test]
    fn undo_takes_out_the_setup_and_reopens_only_what_was_running() {
        let mut doc = studio_file();
        add(&mut doc).unwrap();
        let (_dir, file) = folder("undo", &doc);
        let mut fake = Fake::new(false);
        fake.opens = true;
        let steps = RefCell::new(Vec::new());
        let open = with_studio_closed(
            &fake,
            &file,
            None,
            &|s| steps.borrow_mut().push(s.to_string()),
            &|doc| scene::remove_setup_source(doc, Link::Scene),
        )
        .unwrap();
        assert!(!open);
        assert_eq!(order(&file), serde_json::json!(["cam"]));
        assert_eq!(*steps.borrow(), ["closing", "removing"]);
        assert_eq!(fake.log(), ["quit"]);
        // Nothing of the setup's left: nothing to undo, and LIVE Studio isn't touched.
        let again = with_studio_closed(&fake, &file, None, &|_| {}, &|doc| {
            scene::remove_setup_source(doc, Link::Scene)
        });
        assert_eq!(again, Err("no_backup".into()));
    }

    #[test]
    fn a_setup_sets_obs_straight_and_its_undo_puts_it_back() {
        let mut before = studio_file();
        before["SourceService"]["state"]["sceneSource"]["v1"]["data"] = serde_json::json!({
            "cam": { "type": "camera", "payload": { "name": "OBS Virtual Camera" },
                "transform": { "flipH": true, "flipV": false, "rotateAngle": 180.0 } },
        });
        let (dir, file) = folder("obs-camera", &before);
        let cameras = dir.join("cameras.json");
        let fake = Fake::new(true);
        let (open, facts) = report::noted(|| {
            let copies = dir.join("copies");
            set_up(
                &fake,
                &file,
                &copies,
                &cameras,
                &|_| {},
                (LINK, Canvas::Portrait),
            )
        });
        assert_eq!(open, Ok(true));
        assert_eq!(facts.obs_cameras, Some(1));
        assert_eq!(
            serde_json::to_value(&facts).unwrap()["obsCamerasFixed"],
            serde_json::json!([{ "flipH": true, "flipV": false, "rotateAngle": 180.0 }])
        );
        assert!(cameras::turned(&read_doc(&file).unwrap()).is_empty());
        // Set up again, then undone: as it was before the first.
        let copies = dir.join("copies");
        set_up(
            &fake,
            &file,
            &copies,
            &cameras,
            &|_| {},
            (LINK, Canvas::Portrait),
        )
        .unwrap();
        let (_, facts) = report::noted(|| undo(&fake, &file, &cameras, &|_| {}, Link::Scene));
        assert_eq!(facts.obs_cameras_restored, Some(1));
        assert_eq!(read_doc(&file).unwrap(), before);
        assert!(cameras::kept(&cameras, Link::Scene).is_empty());
    }

    #[test]
    fn keeps_the_newest_copies_only() {
        let (dir, _file) = folder("copies", &studio_file());
        for _ in 0..7 {
            keep_copy(&dir.join("copies"), &studio_file()).unwrap();
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(backups(&dir.join("copies")).len(), BACKUPS_KEPT);
    }

    #[test]
    fn runs_one_at_a_time() {
        let inner = one_at_a_time(|| Ok(one_at_a_time(|| Ok(()))));
        assert_eq!(inner, Ok(Err("busy".into())));
        assert_eq!(one_at_a_time(|| Ok(1)), Ok(1));
    }

    #[test]
    fn makes_version_4_ids() {
        let id = new_id();
        assert_eq!(id.len(), 36);
        assert_eq!(&id[14..15], "4");
        assert!(["8", "9", "a", "b"].contains(&&id[19..20]));
        assert_ne!(new_id(), id);
    }
}

/// On a computer with LIVE Studio, by hand (`cargo test -- --ignored live_studio_on_this_computer`):
/// the edit on a copy of the real file, and the LIVE check on the real socket. Writes nothing.
#[cfg(test)]
mod real {
    use super::*;

    #[test]
    #[ignore = "needs LIVE Studio on this computer"]
    fn live_studio_on_this_computer() {
        let path = data_file().expect("a data folder");
        let mut doc: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert!(scene::known_shape(&doc), "the file's shape changed");
        scene::add_source(
            &mut doc,
            "https://app.overtok.live/o/test",
            Canvas::Portrait,
            &new_id(),
            fit::room(),
        )
        .unwrap();
        println!(
            "running: {}, live: {:?}, version: {:?}",
            running(),
            socket::is_live(),
            version()
        );
    }
}
