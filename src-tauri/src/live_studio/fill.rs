//! LIVE Studio's Screen adaptation set to Fill screen (Windows here, the Mac in `fill_mac.rs`). Left alone, TikTok shows a Gaming
//! LIVE whole, black above and below, and the overlays look far from the edge. LIVE Studio keeps the
//! choice in the streamer's TikTok account and reads it back at each start, so writing its file does
//! nothing: the button has to be pressed. The app's copy running as administrator (`allowed.rs`)
//! presses it before it closes LIVE Studio, as a screen reader does (UI Automation): no mouse, no
//! coordinates, and by LIVE Studio's class names, the same in every language. Anything it doesn't
//! recognise leaves the setting alone; the dashboard then tells the streamer where it is. LIVE Studio
//! may start on a home screen with no settings button: the copy then waits for the studio to open.

/// LIVE Studio's class names: a choice of Screen adaptation, and the one picked. A build's suffix
/// follows (`crop-option-Me02tK`); the rest is the same in every language.
#[cfg(any(windows, target_os = "macos"))]
pub const CHOICE: &str = "crop-option-";
#[cfg(any(windows, target_os = "macos"))]
pub const PICKED: &str = "selected-";

/// A button in LIVE Studio's window, in pixels from the window's top left.
#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug)]
struct Button {
    x: i32,
    y: i32,
    w: i32,
    named: bool,
    /// Only LIVE Studio's plain button: the bell, the assistant and others have a class of their own.
    plain: bool,
}

/// Which of these buttons is the ⚙ that opens the settings. It has no name, so it's told by the end
/// of the title bar: help, ⚙, the account, then the window's own three, wider and touching. None when
/// it doesn't look like that, as on the home screen (the bell, help, the account), so no other button
/// is ever pressed.
#[cfg(any(windows, test))]
fn gear(buttons: &[Button], scale: f64) -> Option<usize> {
    let bar = f64::from(50) * scale;
    let mut top: Vec<(usize, Button)> = buttons
        .iter()
        .copied()
        .enumerate()
        .filter(|(_, button)| button.y >= 0 && f64::from(button.y) < bar && button.w > 0)
        .collect();
    top.sort_by_key(|(_, button)| -button.x);
    let [(_, close), (_, larger), (_, smaller), (_, account), (at, gear), (_, help), ..] = top[..]
    else {
        return None;
    };
    let near = |a: i32, b: i32| f64::from((a - b).abs()) <= 3.0 * scale;
    let windows_own = near(close.w, larger.w)
        && near(larger.w, smaller.w)
        && near(larger.x + larger.w, close.x)
        && near(smaller.x + smaller.w, larger.x);
    let small = gear.w < smaller.w
        && [help, gear, account]
            .iter()
            .all(|button| near(button.w, gear.w) && !button.named && button.plain);
    (windows_own && small).then_some(at)
}

#[cfg(windows)]
pub use press::{press, press_once_open};

#[cfg(windows)]
mod press {
    use super::{gear, Button, CHOICE, PICKED};
    use crate::live_studio::socket;
    use crate::live_studio::win::{self, Signal};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};
    use windows::core::Result;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
    };
    use windows::Win32::UI::Accessibility::{
        CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationInvokePattern,
        IUIAutomationSelectionItemPattern, TreeScope_Descendants, UIA_ButtonControlTypeId,
        UIA_InvokePatternId, UIA_SelectionItemPatternId, UIA_TabItemControlTypeId,
        UIA_CONTROLTYPE_ID,
    };

    /// How long it may take in all (about four seconds here): LIVE Studio then closes as it is.
    const LONGEST: Duration = Duration::from_secs(10);
    /// How long its title bar gets to show up (under a second here).
    const TITLE_BAR: Duration = Duration::from_secs(4);
    const LOOK_AGAIN: Duration = Duration::from_millis(200);
    /// How long the streamer gets to open the studio from LIVE Studio's home screen, and how often
    /// that's looked at.
    const STUDIO_WAIT: Duration = Duration::from_secs(180);
    const STUDIO_LOOK: Duration = Duration::from_secs(1);
    /// Every button's class, and the whole class of one that is nothing else.
    const BUTTON: &str = "tt-live-ButtonV4";

    /// Picks Fill screen; whether it's the one picked now, which LIVE Studio only shows once TikTok
    /// has it.
    pub fn press() -> bool {
        on_its_own(TITLE_BAR, LOOK_AGAIN, || true, || true)
    }

    /// The same as soon as the studio is open: LIVE Studio may be on its home screen, where the
    /// streamer presses Go LIVE → (which starts no LIVE) as the setup tells them. Not a second
    /// longer than the app wants it (`done`) or runs: this program would be in an update's way. Only
    /// once LIVE Studio says it isn't LIVE.
    pub fn press_once_open(app: u32, done: Signal) -> bool {
        on_its_own(
            STUDIO_WAIT,
            STUDIO_LOOK,
            move || !done.is_up() && !win::ended(app),
            || socket::is_live() == Some(false),
        )
    }

    /// On a thread of its own: a window that doesn't answer never keeps LIVE Studio from closing.
    fn on_its_own(
        title_bar: Duration,
        every: Duration,
        still: impl Fn() -> bool + Send + 'static,
        may: impl Fn() -> bool + Send + 'static,
    ) -> bool {
        let (tell, told) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tell.send(pick(title_bar, every, &still, &may).unwrap_or(false));
        });
        told.recv_timeout(title_bar + LONGEST).unwrap_or(false)
    }

    /// `still`: whether it's wanted, asked at every look; `may`: whether it may be pressed now.
    fn pick(
        title_bar: Duration,
        every: Duration,
        still: &dyn Fn() -> bool,
        may: &dyn Fn() -> bool,
    ) -> Result<bool> {
        // Before any window: its place and its buttons' are then in the same, real pixels.
        win::see_real_pixels();
        // SAFETY: this thread's own COM, for as long as it lives.
        let ui: IUIAutomation = unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?
        };
        if let Some(main) = win::main_window() {
            win::bring_back(main);
        }
        // LIVE Studio describes its window only once asked to, a moment later; and starting, it
        // shows others before the studio's.
        let from = Instant::now();
        let gear = loop {
            if from.elapsed() > title_bar || !still() {
                return Ok(false);
            }
            if let Some(gear) = win::main_window().and_then(|main| settings_button(&ui, main)) {
                if may() {
                    break gear;
                }
            }
            std::thread::sleep(every);
        };
        let until = Instant::now() + LONGEST;
        invoke(&gear)?;
        let opened = || {
            win::windows()
                .into_iter()
                .find(|window| choices(&ui, *window).is_some_and(|all| !all.is_empty()))
        };
        let Some(settings) = wait(until, opened) else {
            return Ok(false);
        };
        let done = fill(&ui, settings, until);
        // Its ✕, the first button there.
        if let Some(close) = of_type(&ui, settings, UIA_ButtonControlTypeId)?.first() {
            let _ = invoke(close);
        }
        done
    }

    /// In the settings: the Portrait tab, then the second of its two choices.
    fn fill(ui: &IUIAutomation, settings: HWND, until: Instant) -> Result<bool> {
        let tabs = of_type(ui, settings, UIA_TabItemControlTypeId)?;
        let [_, portrait] = &tabs[..] else {
            return Ok(false);
        };
        // SAFETY: a call on an element this thread holds, as everywhere below.
        unsafe {
            portrait
                .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(
                    UIA_SelectionItemPatternId,
                )?
                .Select()?;
        }
        // Landscape has three choices, Portrait two.
        let two = || choices(ui, settings).filter(|all| all.len() == 2);
        let Some(all) = wait(until, two) else {
            return Ok(false);
        };
        if !picked(&all[1]) {
            invoke(&all[1])?;
        }
        Ok(wait(until, || two().filter(|all| picked(&all[1]))).is_some())
    }

    fn wait<T>(until: Instant, mut look: impl FnMut() -> Option<T>) -> Option<T> {
        while Instant::now() < until {
            if let Some(found) = look() {
                return Some(found);
            }
            std::thread::sleep(LOOK_AGAIN);
        }
        None
    }

    fn settings_button(ui: &IUIAutomation, main: HWND) -> Option<IUIAutomationElement> {
        // SAFETY: as above.
        let window = unsafe { ui.ElementFromHandle(main).ok()?.CurrentBoundingRectangle() }.ok()?;
        let (left, top, scale) = (window.left, window.top, win::scale(main));
        let all = of_type(ui, main, UIA_ButtonControlTypeId).ok()?;
        let buttons: Vec<Button> = all
            .iter()
            .map(|button| {
                // SAFETY: as above.
                let (at, name) =
                    unsafe { (button.CurrentBoundingRectangle(), button.CurrentName()) };
                let at = at.unwrap_or_default();
                Button {
                    x: at.left - left,
                    y: at.top - top,
                    w: at.right - at.left,
                    named: name.is_ok_and(|name| !name.is_empty()),
                    // SAFETY: as above.
                    plain: unsafe { button.CurrentClassName() }.is_ok_and(|class| class == BUTTON),
                }
            })
            .collect();
        gear(&buttons, scale).map(|at| all[at].clone())
    }

    fn elements(ui: &IUIAutomation, window: HWND) -> Result<Vec<IUIAutomationElement>> {
        // SAFETY: as above.
        unsafe {
            let all = ui
                .ElementFromHandle(window)?
                .FindAll(TreeScope_Descendants, &ui.CreateTrueCondition()?)?;
            (0..all.Length()?).map(|at| all.GetElement(at)).collect()
        }
    }

    fn of_type(
        ui: &IUIAutomation,
        window: HWND,
        kind: UIA_CONTROLTYPE_ID,
    ) -> Result<Vec<IUIAutomationElement>> {
        let mut all = elements(ui, window)?;
        // SAFETY: as above.
        all.retain(|element| unsafe { element.CurrentControlType() }.is_ok_and(|its| its == kind));
        Ok(all)
    }

    fn choices(ui: &IUIAutomation, window: HWND) -> Option<Vec<IUIAutomationElement>> {
        let mut all = elements(ui, window).ok()?;
        all.retain(|element| has_class(element, CHOICE));
        Some(all)
    }

    fn picked(choice: &IUIAutomationElement) -> bool {
        has_class(choice, PICKED)
    }

    /// Whether one of its classes starts so: a build's suffix follows (`crop-option-Me02tK`).
    fn has_class(element: &IUIAutomationElement, start: &str) -> bool {
        // SAFETY: as above.
        unsafe { element.CurrentClassName() }.is_ok_and(|classes| {
            classes
                .to_string()
                .split_whitespace()
                .any(|class| class.starts_with(start))
        })
    }

    fn invoke(element: &IUIAutomationElement) -> Result<()> {
        // SAFETY: as above.
        unsafe {
            element
                .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)?
                .Invoke()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn button(x: i32, y: i32, w: i32, named: bool, plain: bool) -> Button {
        Button {
            x,
            y,
            w,
            named,
            plain,
        }
    }

    /// LIVE Studio 1.42.4's title bar on a Windows 11 PC, with a button from below it.
    const BAR: [Button; 10] = [
        button(990, 9, 135, true, false),
        button(1132, 9, 33, false, false),
        button(1172, 9, 33, false, false),
        button(1212, 9, 33, false, true),
        button(1252, 9, 33, false, true),
        button(1294, 9, 33, false, true),
        button(1423, 9, 49, false, true),
        button(1471, 9, 49, false, true),
        button(1519, 9, 49, false, true),
        button(1110, 825, 95, true, false),
    ];

    #[test]
    fn finds_the_settings_button_by_the_end_of_the_title_bar() {
        assert_eq!(gear(&BAR, 1.0), Some(4));
        // At 150 %.
        let scaled = BAR.map(|b| button(b.x * 3 / 2, b.y * 3 / 2, b.w * 3 / 2, b.named, b.plain));
        assert_eq!(gear(&scaled, 1.5), Some(4));
    }

    #[test]
    fn presses_nothing_in_a_title_bar_it_doesnt_know() {
        // Another button between the ⚙ and the window's own.
        let mut more = BAR.to_vec();
        more.push(button(1380, 9, 60, true, false));
        assert_eq!(gear(&more, 1.0), None);
        // Mirrored, as in a language read from right to left.
        let mirrored = BAR.map(|b| button(1580 - b.x - b.w, b.y, b.w, b.named, b.plain));
        assert_eq!(gear(&mirrored, 1.0), None);
        assert_eq!(gear(&BAR[6..9], 1.0), None);
        assert_eq!(gear(&[], 1.0), None);
    }
    /// The home screen has the bell, help and the account, and no ⚙: help isn't taken for it.
    #[test]
    fn waits_on_the_home_screen() {
        let mut home = BAR[1..].to_vec();
        home.remove(3);
        home.remove(1);
        assert_eq!(home.len(), 7);
        assert_eq!(gear(&home, 1.0), None);
    }
}
