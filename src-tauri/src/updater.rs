//! Updates: check on start and every hour, download quietly, and install only when the streamer
//! isn't LIVE (unknown counts as LIVE). Always the newest version, however many were missed: one
//! that waits to be installed gives way to a newer one, looked for again as they press Restart. A
//! `minimum` version in the manifest makes an update required: it installs as soon as it may.

use serde::Serialize;
use std::sync::Mutex;
use std::time::{Duration, SystemTime};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_updater::UpdaterExt;

const CHECK_EVERY: Duration = Duration::from_secs(60 * 60);
/// How often the clock is looked at: a computer that slept past the hour checks soon after it wakes.
const LOOK_EVERY: Duration = Duration::from_secs(5 * 60);
/// How long the manifest gets to answer, and a newer version to download once they pressed Restart;
/// then the one already here goes in.
const ANSWER: Duration = Duration::from_secs(8);
const HURRY: Duration = Duration::from_secs(60);

/// Whether an update may install now: only when the dashboard said the streamer isn't LIVE.
pub fn may_install(live: Option<bool>) -> bool {
    live == Some(false)
}

/// Whether the running version is below the manifest's `minimum` (a broken release).
pub fn is_required(current: &str, minimum: Option<&str>) -> bool {
    let (Ok(current), Some(Ok(minimum))) = (
        semver::Version::parse(current),
        minimum.map(semver::Version::parse),
    ) else {
        return false;
    };
    current < minimum
}

/// Whether the version on offer has to be downloaded: the one waiting may be that one already.
pub fn is_news(offered: &str, waiting: Option<&str>) -> bool {
    waiting != Some(offered)
}

#[derive(Clone, Serialize, Default, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UpdateState {
    /// "idle", "downloading", "ready" or "error".
    pub status: &'static str,
    pub version: Option<String>,
    pub notes: Option<String>,
    pub required: bool,
}

#[derive(Default)]
pub struct Updates {
    pub state: Mutex<UpdateState>,
    pub live: Mutex<Option<bool>>,
    pending: Mutex<Option<(tauri_plugin_updater::Update, Vec<u8>)>>,
    /// One check at a time.
    checking: tauri::async_runtime::Mutex<()>,
}

impl Updates {
    pub fn snapshot(&self) -> UpdateState {
        let state = self.state.lock().unwrap().clone();
        if state.status.is_empty() {
            UpdateState {
                status: "idle",
                ..state
            }
        } else {
            state
        }
    }
}

fn publish(app: &AppHandle, state: UpdateState) {
    *app.state::<Updates>().state.lock().unwrap() = state.clone();
    let _ = app.emit("update-state", state);
    crate::tray::refresh(app);
}

/// Checks for a new version and downloads it; installs at once only when required and allowed.
pub async fn check(app: &AppHandle) {
    let required = look(app, None).await;
    let live = *app.state::<Updates>().live.lock().unwrap();
    if required && may_install(live) {
        let _ = install(app);
    }
}

/// Downloads the newest version unless it's here already, for as long as `within`. An older one
/// waiting stays on offer meanwhile, and if this fails. Whether the one waiting now is required.
async fn look(app: &AppHandle, within: Option<Duration>) -> bool {
    let updates = app.state::<Updates>();
    let Ok(_turn) = updates.checking.try_lock() else {
        return false;
    };
    let waiting = || {
        let pending = updates.pending.lock().unwrap();
        pending.as_ref().map(|(update, _)| update.version.clone())
    };
    let Ok(updater) = app.updater_builder().timeout(ANSWER).build() else {
        return false;
    };
    let Ok(Some(mut update)) = updater.check().await else {
        return false;
    };
    let current = app.package_info().version.to_string();
    let minimum = update
        .raw_json
        .get("minimum")
        .and_then(|value| value.as_str())
        .map(str::to_string);
    let required = is_required(&current, minimum.as_deref());
    let state = |status, notes| UpdateState {
        status,
        version: Some(update.version.clone()),
        notes,
        required,
    };
    let ready = state("ready", update.body.clone());
    if !is_news(&update.version, waiting().as_deref()) {
        // The same one, maybe required since.
        if updates.snapshot() != ready {
            publish(app, ready);
        }
        return required;
    }
    let (downloading, failed) = (
        state("downloading", update.body.clone()),
        state("error", None),
    );
    if waiting().is_none() {
        publish(app, downloading);
    }
    update.timeout = within;
    match update.download(|_, _| {}, || {}).await {
        Ok(bytes) => {
            *updates.pending.lock().unwrap() = Some((update, bytes));
            publish(app, ready);
            required
        }
        Err(_) => {
            if waiting().is_none() {
                publish(app, failed);
            }
            false
        }
    }
}

/// They pressed Restart: the newest version goes in, even one that came out since the last check.
pub async fn install_newest(app: &AppHandle) -> Result<(), String> {
    let live = *app.state::<Updates>().live.lock().unwrap();
    if !may_install(live) {
        return Err("live".into());
    }
    look(app, Some(HURRY)).await;
    install(app)
}

/// Installs the downloaded update and restarts, unless the streamer is LIVE.
fn install(app: &AppHandle) -> Result<(), String> {
    let live = *app.state::<Updates>().live.lock().unwrap();
    if !may_install(live) {
        return Err("live".into());
    }
    let pending = app.state::<Updates>().pending.lock().unwrap().take();
    let Some((update, bytes)) = pending else {
        return Err("nothing to install".into());
    };
    // The app's copy running as administrator can't be replaced while it waits on LIVE Studio.
    crate::live_studio::stop_filling();
    update.install(bytes).map_err(|err| err.to_string())?;
    app.restart();
}

/// The dashboard says whether the streamer is LIVE; a required update waiting goes in right after.
pub fn set_live(app: &AppHandle, live: bool) {
    *app.state::<Updates>().live.lock().unwrap() = Some(live);
    let state = app.state::<Updates>().snapshot();
    let required_ready = state.status == "ready" && state.required;
    if !live && required_ready {
        let _ = install(app);
    }
}

pub fn start(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            check(&app).await;
            // By the clock on the wall: a wait stands still while the computer sleeps.
            let checked = SystemTime::now();
            while checked.elapsed().is_ok_and(|since| since < CHECK_EVERY) {
                tokio_sleep(LOOK_EVERY).await;
            }
        }
    });
}

async fn tokio_sleep(duration: Duration) {
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        std::thread::sleep(duration);
        let _ = tx.send(());
    });
    let _ = tauri::async_runtime::spawn_blocking(move || rx.recv()).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downloads_only_a_version_that_isnt_waiting_already() {
        assert!(is_news("0.1.17", None));
        // Missed a few: the newest takes the place of the one waiting.
        assert!(is_news("0.1.17", Some("0.1.15")));
        assert!(!is_news("0.1.17", Some("0.1.17")));
    }

    #[test]
    fn never_installs_while_live_or_unknown() {
        assert!(!may_install(None));
        assert!(!may_install(Some(true)));
        assert!(may_install(Some(false)));
    }

    #[test]
    fn requires_an_update_below_the_minimum() {
        assert!(is_required("0.1.0", Some("0.2.0")));
        assert!(!is_required("0.2.0", Some("0.2.0")));
        assert!(!is_required("0.3.0", Some("0.2.0")));
        assert!(!is_required("0.1.0", None));
        assert!(!is_required("0.1.0", Some("not a version")));
    }
}
