//! LIVE Studio closed and opened again on one Yes (Windows). It runs as administrator there, so the
//! app can't ask it to close; by hand the streamer has to click its ✕, confirm, and say Yes to
//! Windows when it opens again. So the app starts itself once more as administrator, which is what
//! Windows asks the streamer about, and that copy does those two things and nothing else: no window,
//! no file. (Before closing it, it presses Fill screen where that isn't picked yet: `fill.rs`.) LIVE
//! Studio opened by it needs no question of its own, and one that was closed is opened the same way
//! once it's set up. A No leaves it all to the streamer.

use super::fill;
use super::win::{self, Signal};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

/// What the copy is started with, before the signals' key and the app's process id.
const FLAG: &str = "--restart-live-studio";
/// What follows them when Fill screen isn't picked yet, and when picking it is all there is to do.
const FILL: &str = "fill";
const ONLY_FILL: &str = "only-fill";
/// How long the copy waits for the app to write LIVE Studio's file; it goes with the app too.
const LONGEST: Duration = Duration::from_secs(300);
/// How often LIVE Studio is asked to close, and how long it gets each time (it takes about two
/// seconds): as long together as the app waits before it asks the streamer.
const ASKS: usize = 5;
const ASK_AGAIN: Duration = Duration::from_secs(4);
/// How long LIVE Studio gets to start before the app opens it the usual way.
const START_WAIT: Duration = Duration::from_secs(15);

/// The copy running as administrator, as the app sees it.
pub struct Helper {
    open: Signal,
    done: Signal,
    /// The copy's, once it's through with Fill screen: `picked` first where it did pick it.
    picked: Signal,
    over: Signal,
}

fn names(key: &str) -> [String; 4] {
    ["open", "done", "picked", "over"]
        .map(|what| format!("Local\\overtok-live-studio-{key}-{what}"))
}

/// Asks Windows to ask the streamer; none when they said no. The copy closes LIVE Studio at once, or
/// once it picked Fill screen there (`fill`).
pub fn ask(fill: bool) -> Option<Helper> {
    start(if fill { FILL } else { "" })
}

/// Asks Windows the same for a copy that only picks Fill screen, in the LIVE Studio that's open.
pub fn ask_to_fill() -> Option<Helper> {
    start(ONLY_FILL)
}

fn start(task: &str) -> Option<Helper> {
    let key = super::new_id();
    let helper = Helper::new(&key)?;
    let app = std::env::current_exe().ok()?;
    let with = format!("{FLAG} {key} {} {task}", std::process::id());
    win::run_as_administrator(app.to_str()?, &with).then_some(helper)
}

impl Helper {
    fn new(key: &str) -> Option<Self> {
        let [open, done, picked, over] = names(key);
        Some(Self {
            open: Signal::new(&open)?,
            done: Signal::new(&done)?,
            picked: Signal::new(&picked)?,
            over: Signal::new(&over)?,
        })
    }

    /// Whether the copy picked Fill screen; none while it's still at it.
    pub fn picked(&self) -> Option<bool> {
        self.over.is_up().then(|| self.picked.is_up())
    }

    /// Has the copy open LIVE Studio; false when it didn't start.
    pub fn open_again(&self) -> bool {
        if !self.open.set() {
            return false;
        }
        let from = Instant::now();
        while from.elapsed() < START_WAIT {
            if !win::processes().is_empty() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        false
    }
}

impl Drop for Helper {
    /// The copy has nothing left to do: it goes, so an update can replace the program.
    fn drop(&mut self) {
        self.done.set();
    }
}

/// The copy's whole life, when this is it: false for the app itself.
pub fn is_the_copy() -> bool {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some(FLAG) {
        return false;
    }
    if let (Some(key), Some(Ok(app))) = (args.next(), args.next().map(|id| id.parse())) {
        match args.next().as_deref() {
            Some(ONLY_FILL) => fill_and_tell(&key, app),
            task => restart(&key, app, task == Some(FILL)),
        }
    }
    true
}

/// Picks Fill screen once the studio is open, and tells the app how it went.
fn fill_and_tell(key: &str, app: u32) {
    let [_, done, picked, over] = names(key).map(|name| Signal::existing(&name));
    let (Some(done), Some(picked), Some(over)) = (done, picked, over) else {
        return;
    };
    if fill::press_once_open(app, done) {
        picked.set();
    }
    over.set();
}

fn restart(key: &str, app: u32, fill: bool) {
    let [open, done, ..] = names(key);
    let (Some(open), Some(done)) = (Signal::existing(&open), Signal::existing(&done)) else {
        return;
    };
    let running = win::processes().into_iter().find_map(win::path_of);
    let filled = !fill || (running.is_some() && fill::press());
    let Some(studio) = running.or_else(win::installed) else {
        return;
    };
    // Asked again while it's there: starting up, it doesn't hear the first one.
    for _ in 0..ASKS {
        if win::processes().is_empty() {
            break;
        }
        let _ = close();
        if win::first_of(&[&done], app, ASK_AGAIN).is_some() {
            return;
        }
    }
    if win::first_of(&[&open, &done], app, LONGEST) == Some(0) && win::open(&studio) && !filled {
        fill_and_tell(key, app);
    }
}

/// Asks LIVE Studio to close, never forcing it: it saves first. Asked this way it closes without
/// its own "Close LIVE Studio?" question.
pub fn close() -> std::io::Result<Output> {
    let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    let taskkill = std::path::Path::new(&windows).join("System32\\taskkill.exe");
    super::quiet(Command::new(taskkill).args(["/IM", win::EXE])).output()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_copy_hears_the_app_and_goes_with_it() {
        let key = super::super::new_id();
        let [open, done, picked, over] = names(&key);
        assert!(Signal::existing(&open).is_none());
        let helper = Helper::new(&key).unwrap();
        // How Fill screen went is known once the copy is over with it.
        assert!(Signal::existing(&picked).unwrap().set());
        assert_eq!(helper.picked(), None);
        assert!(Signal::existing(&over).unwrap().set());
        assert_eq!(helper.picked(), Some(true));
        let heard = [
            Signal::existing(&open).unwrap(),
            Signal::existing(&done).unwrap(),
        ];
        let wait = |within| win::first_of(&[&heard[0], &heard[1]], std::process::id(), within);
        assert_eq!(wait(Duration::from_millis(20)), None);
        assert!(helper.open.set());
        assert_eq!(wait(Duration::from_millis(20)), Some(0));
        drop(helper);
        // Both are up: opening LIVE Studio comes first.
        assert_eq!(wait(Duration::from_millis(20)), Some(0));
        // No such app any more.
        assert_eq!(win::first_of(&[&heard[1]], 0, LONGEST), None);
    }

    #[test]
    fn the_app_itself_is_not_the_copy() {
        assert!(!is_the_copy());
    }
}
