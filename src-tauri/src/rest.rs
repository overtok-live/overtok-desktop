//! Rests the dashboard's page while its window is closed to the tray (Windows). WebView2 isn't told
//! that its window is hidden, and the main window's switches (`camera::KEEP_DRAWING`) turn off its own
//! guess, so the page kept drawing for nobody all day (the app starts with the computer, hidden).
//! Hidden, the page is told so: it draws nothing, while its connections, sounds and timers go on.
//! It keeps drawing whenever the dashboard says something needs it (a LIVE, the in-app camera, a
//! game), and until the dashboard says anything. A Mac's web view does this by itself.

use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{AppHandle, Manager, State, Webview};

pub struct Rest {
    /// Something draws from the page even in the tray.
    needed: AtomicBool,
    /// The window is closed to the tray.
    in_tray: AtomicBool,
}

impl Default for Rest {
    fn default() -> Self {
        Self {
            needed: AtomicBool::new(true),
            in_tray: AtomicBool::new(false),
        }
    }
}

impl Rest {
    fn draws(&self) -> bool {
        self.needed.load(Ordering::SeqCst) || !self.in_tray.load(Ordering::SeqCst)
    }
}

fn apply(app: &AppHandle) {
    if !cfg!(windows) {
        return;
    }
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let page: &Webview = window.as_ref();
    let _ = if app.state::<Rest>().draws() {
        page.show()
    } else {
        page.hide()
    };
}

/// The window went to the tray, or came back.
pub fn in_tray(app: &AppHandle, hidden: bool) {
    app.state::<Rest>().in_tray.store(hidden, Ordering::SeqCst);
    apply(app);
}

/// Another page loads: it draws until it says it needn't.
pub fn page_loads(app: &AppHandle) {
    app.state::<Rest>().needed.store(true, Ordering::SeqCst);
    apply(app);
}

/// Whether the page has to keep drawing in the tray.
#[tauri::command]
pub fn set_drawing(app: AppHandle, rest: State<Rest>, needed: bool) {
    rest.needed.store(needed, Ordering::SeqCst);
    apply(&app);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rests_only_in_the_tray_with_nothing_drawing_from_the_page() {
        let rest = Rest::default();
        assert!(rest.draws());
        rest.in_tray.store(true, Ordering::SeqCst);
        assert!(rest.draws(), "a dashboard that never said keeps drawing");
        rest.needed.store(false, Ordering::SeqCst);
        assert!(!rest.draws());
        rest.in_tray.store(false, Ordering::SeqCst);
        assert!(rest.draws());
    }
}
