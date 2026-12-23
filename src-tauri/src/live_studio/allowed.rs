//! LIVE Studio closed and opened again on one Yes (Windows). It runs as administrator there, so the
//! app can't ask it to close; by hand the streamer has to click its ✕, confirm, and say Yes to
//! Windows when it opens again. So the app starts itself once more as administrator, which is what
//! Windows asks the streamer about, and that copy does those two things and nothing else: no window,
//! no file. LIVE Studio opened by it needs no question of its own. A No leaves it all to the streamer.

use super::win::{self, Signal};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

/// What the copy is started with, before the signals' key and the app's process id.
const FLAG: &str = "--restart-live-studio";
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
}

fn names(key: &str) -> [String; 2] {
    ["open", "done"].map(|what| format!("Local\\overtok-live-studio-{key}-{what}"))
}

/// Asks Windows to ask the streamer; none when they said no. The copy closes LIVE Studio at once.
pub fn ask() -> Option<Helper> {
    let key = super::new_id();
    let [open, done] = names(&key);
    let helper = Helper {
        open: Signal::new(&open)?,
        done: Signal::new(&done)?,
    };
    let app = std::env::current_exe().ok()?;
    let with = format!("{FLAG} {key} {}", std::process::id());
    win::run_as_administrator(app.to_str()?, &with).then_some(helper)
}

impl Helper {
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
        restart(&key, app);
    }
    true
}

fn restart(key: &str, app: u32) {
    let [open, done] = names(key);
    let (Some(open), Some(done)) = (Signal::existing(&open), Signal::existing(&done)) else {
        return;
    };
    // Where it runs from is only told while it runs.
    let Some(studio) = win::processes().into_iter().find_map(win::path_of) else {
        return;
    };
    // Asked again while it's there: starting up, it doesn't hear the first one.
    for _ in 0..ASKS {
        let _ = close();
        if win::first_of(&[&done], app, ASK_AGAIN).is_some() {
            return;
        }
        if win::processes().is_empty() {
            break;
        }
    }
    if win::first_of(&[&open, &done], app, LONGEST) == Some(0) {
        win::open(&studio);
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
        let [open, done] = names(&super::super::new_id());
        assert!(Signal::existing(&open).is_none());
        let helper = Helper {
            open: Signal::new(&open).unwrap(),
            done: Signal::new(&done).unwrap(),
        };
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
