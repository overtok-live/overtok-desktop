//! What the app saw while it set up LIVE Studio, for Overtok's logs (ADR 0017): the dashboard asks
//! for it after a setup or an undo and sends it with the result. Never a path (a folder can hold
//! the person's name), a link or anything from LIVE Studio's file.

use super::cameras::Turn;
use serde::Serialize;
use std::cell::RefCell;
use std::process::Output;
use std::sync::Mutex;

/// The longest answer kept from the system: one line per LIVE Studio process.
const SAID_MAX: usize = 800;

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Facts {
    pub studio_version: Option<String>,
    /// LIVE Studio's processes before it was asked to close.
    pub processes: Option<usize>,
    /// Whether Windows told where LIVE Studio runs from, to open it again.
    pub exe_found: Option<bool>,
    /// LIVE on Overtok's word, and on LIVE Studio's own.
    pub overtok_live: Option<bool>,
    pub studio_live: Option<bool>,
    /// What the system answered when asked to close LIVE Studio.
    pub quit_code: Option<i32>,
    pub quit_said: Option<String>,
    pub quit_wait_ms: Option<u64>,
    /// Windows asked the streamer whether the app may close it, and their answer.
    pub allowed: Option<bool>,
    /// The streamer was asked to close it: the app couldn't.
    pub asked_streamer: Option<bool>,
    /// The processes still there when the app gave up waiting.
    pub processes_left: Option<usize>,
    pub reopened: Option<bool>,
    /// Fill screen was picked in LIVE Studio once it closed.
    pub fills_screen: Option<bool>,
    /// The room the monitor gives LIVE Studio's Links (`fit.rs`).
    pub room: Option<(f64, f64)>,
    /// OBS as LIVE Studio's camera: how many such sources, and how each one flipped or turned was
    /// before it was set straight (`cameras.rs`); on an undo, how many went back.
    pub obs_cameras: Option<usize>,
    pub obs_cameras_fixed: Vec<Turn>,
    pub obs_cameras_restored: Option<usize>,
    /// Why a file couldn't be read or written.
    pub io: Option<String>,
}

thread_local! {
    /// The run on this thread: a setup runs whole on one.
    static NOW: RefCell<Facts> = RefCell::default();
}
/// The last run's, until the dashboard takes it.
static LAST: Mutex<Option<Facts>> = Mutex::new(None);

/// Adds to what this run saw.
pub fn note(change: impl FnOnce(&mut Facts)) {
    NOW.with_borrow_mut(change);
}

/// Runs something and gives what it noted.
pub fn noted<T>(run: impl FnOnce() -> T) -> (T, Facts) {
    NOW.take();
    let result = run();
    (result, NOW.take())
}

/// Runs a setup or an undo and keeps what it saw for the next report.
pub fn kept<T>(run: impl FnOnce() -> T) -> T {
    let (result, facts) = noted(run);
    if let Ok(mut last) = LAST.lock() {
        *last = Some(facts);
    }
    result
}

/// Drops a run nobody asked about, as a new one starts: one refused early must not report it.
pub fn forget() {
    if let Ok(mut last) = LAST.lock() {
        *last = None;
    }
}

/// Notes why a file failed and answers with the error's code.
pub fn io(code: &'static str) -> impl Fn(std::io::Error) -> String {
    move |error| {
        note(|facts| facts.io = Some(format!("{:?}", error.kind())));
        code.into()
    }
}

/// Notes what the system answered when asked to close LIVE Studio.
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub fn quit_answer(answer: &std::io::Result<Output>) {
    match answer {
        Ok(out) => {
            let text = [&out.stdout, &out.stderr]
                .map(|bytes| String::from_utf8_lossy(bytes).trim().to_string())
                .join("\n");
            note(|facts| {
                facts.quit_code = out.status.code();
                facts.quit_said = Some(text.trim().chars().take(SAID_MAX).collect());
            });
        }
        Err(error) => note(|facts| facts.io = Some(format!("{:?}", error.kind()))),
    }
}

/// The version in LIVE Studio's path on Windows (it runs from a folder per version), read only
/// from the folder it's in: any other could be a person's name.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn version_in(path: &str) -> Option<String> {
    let folder = path.rsplit(['\\', '/']).nth(1)?;
    let version = folder.contains('.') && folder.chars().all(|c| c.is_ascii_digit() || c == '.');
    version.then(|| folder.to_string())
}

/// What the last setup or undo saw, once; null when there's nothing new.
#[tauri::command]
pub fn live_studio_report() -> Option<Facts> {
    LAST.lock().ok()?.take()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gives_what_the_last_run_saw_once() {
        let result: Result<(), String> = kept(|| {
            note(|facts| facts.processes = Some(6));
            Err(io("write")(std::io::ErrorKind::PermissionDenied.into()))
        });
        assert_eq!(result, Err("write".into()));
        let facts = live_studio_report().unwrap();
        assert_eq!(facts.processes, Some(6));
        assert_eq!(facts.io.as_deref(), Some("PermissionDenied"));
        assert_eq!(live_studio_report(), None);
        // The next run starts clean.
        kept(|| ());
        forget();
        assert_eq!(live_studio_report(), None);
    }

    #[cfg(unix)]
    #[test]
    fn keeps_what_the_system_answered_short() {
        use std::os::unix::process::ExitStatusExt;
        quit_answer(&Ok(Output {
            status: std::process::ExitStatus::from_raw(1 << 8),
            stdout: b"SUCCESS: Sent termination signal\r\n".to_vec(),
            stderr: [b"Acesso negado: n\x83o ".to_vec(), vec![b'x'; 2000]].concat(),
        }));
        let facts = NOW.take();
        let said = facts.quit_said.unwrap();
        assert_eq!(facts.quit_code, Some(1));
        assert!(said.starts_with("SUCCESS: Sent termination signal\nAcesso negado"));
        assert_eq!(said.chars().count(), SAID_MAX);
    }

    #[test]
    fn takes_only_the_version_from_the_path() {
        let path = r"C:\Users\José\AppData\Local\TikTok LIVE Studio\1.42.4\TikTok LIVE Studio.exe";
        assert_eq!(version_in(path).as_deref(), Some("1.42.4"));
        assert_eq!(
            version_in(r"C:\Users\12.34\TikTok LIVE Studio\TikTok LIVE Studio.exe"),
            None
        );
        assert_eq!(version_in(r"D:\Studio\TikTok LIVE Studio.exe"), None);
    }
}
