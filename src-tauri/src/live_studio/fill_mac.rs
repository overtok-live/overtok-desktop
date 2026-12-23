//! Fill screen picked in LIVE Studio on a Mac (`fill.rs` says why it has to be pressed). macOS lets an
//! app press another's buttons once the person allows it under Accessibility, which it asks about;
//! then the app opens LIVE Studio's settings from its menu bar (there on every screen, unlike the ⚙)
//! and picks the second choice of the Portrait tab. LIVE Studio stays where it is, behind the others.

use super::fill::{CHOICE, PICKED};
use objc2_core_foundation::{CFArray, CFBoolean, CFDictionary, CFRetained, CFString, CFType};
use std::process::Command;
use std::ptr::NonNull;
use std::time::{Duration, Instant};

/// How long LIVE Studio gets to start and show its first screen, right after a setup opened it.
const START: Duration = Duration::from_secs(60);
/// How long its settings get to open, and each press in them to show.
const SHOW: Duration = Duration::from_secs(8);
const LOOK_AGAIN: Duration = Duration::from_millis(250);
/// The settings are asked for again if they don't show: LIVE Studio may still be starting.
const TRIES: usize = 3;
/// No page of LIVE Studio is this deep: a tree that loops ends here.
const DEEPEST: usize = 60;
/// How long LIVE Studio gets to answer each question.
const ANSWER: f32 = 2.0;
/// How long it may all take: a LIVE Studio that hangs isn't waited for at every element.
const LONGEST: Duration = Duration::from_secs(100);

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    static kAXTrustedCheckOptionPrompt: &'static CFString;
    fn AXIsProcessTrustedWithOptions(options: Option<&CFDictionary>) -> u8;
    fn AXUIElementCreateApplication(pid: i32) -> Option<NonNull<CFType>>;
    fn AXUIElementCreateSystemWide() -> Option<NonNull<CFType>>;
    fn AXUIElementSetMessagingTimeout(element: &CFType, seconds: f32) -> i32;
    fn AXUIElementCopyAttributeValue(
        element: &CFType,
        name: &CFString,
        value: *mut *mut CFType,
    ) -> i32;
    fn AXUIElementSetAttributeValue(element: &CFType, name: &CFString, value: &CFType) -> i32;
    fn AXUIElementPerformAction(element: &CFType, action: &CFString) -> i32;
}

/// Whether the person allowed Overtok under Accessibility.
pub fn allowed() -> bool {
    // SAFETY: no options: it only answers.
    unsafe { AXIsProcessTrustedWithOptions(None) != 0 }
}

/// Has macOS ask them, with its button to the setting. `identifier` is this app's: an update leaves
/// the permission of the version before it on in the list yet worth nothing (the app has no paid
/// signature), so what's there is taken out first.
pub fn ask(identifier: &str) {
    let _ = Command::new("/usr/bin/tccutil")
        .args(["reset", "Accessibility", identifier])
        .output();
    // SAFETY: the option's own name and a boolean, as it wants them.
    unsafe {
        let options =
            CFDictionary::from_slices(&[kAXTrustedCheckOptionPrompt], &[CFBoolean::new(true)]);
        AXIsProcessTrustedWithOptions(Some(options.as_opaque()));
    }
}

/// Something on LIVE Studio's screen, or LIVE Studio itself.
struct Element(CFRetained<CFType>);

impl Element {
    fn app(pid: i32) -> Option<Self> {
        // SAFETY: a new reference, released by `CFRetained`.
        unsafe {
            // Set on the whole system's element, it counts for every element this program asks.
            let all = CFRetained::from_raw(AXUIElementCreateSystemWide()?);
            AXUIElementSetMessagingTimeout(&all, ANSWER);
            Some(Self(CFRetained::from_raw(AXUIElementCreateApplication(
                pid,
            )?)))
        }
    }

    fn get(&self, name: &str) -> Option<CFRetained<CFType>> {
        let mut value = std::ptr::null_mut();
        // SAFETY: the value is a new reference on success, released by `CFRetained`.
        unsafe {
            let error =
                AXUIElementCopyAttributeValue(&self.0, &CFString::from_str(name), &raw mut value);
            (error == 0)
                .then(|| NonNull::new(value).map(|value| CFRetained::from_raw(value)))
                .flatten()
        }
    }

    fn text(&self, name: &str) -> String {
        self.get(name)
            .and_then(|value| value.downcast_ref::<CFString>().map(ToString::to_string))
            .unwrap_or_default()
    }

    fn list(&self, name: &str) -> Vec<CFRetained<CFType>> {
        let Some(value) = self.get(name) else {
            return Vec::new();
        };
        let Some(array) = value.downcast_ref::<CFArray>() else {
            return Vec::new();
        };
        // SAFETY: an array of Core Foundation values, as every list Accessibility gives.
        unsafe { array.cast_unchecked::<CFType>() }.iter().collect()
    }

    fn children(&self) -> Vec<Self> {
        self.list("AXChildren").into_iter().map(Self).collect()
    }

    /// Whether one of its classes on LIVE Studio's page starts so.
    fn has_class(&self, start: &str) -> bool {
        self.list("AXDOMClassList").iter().any(|class| {
            class
                .downcast_ref::<CFString>()
                .is_some_and(|class| class.to_string().starts_with(start))
        })
    }

    fn press(&self) -> bool {
        // SAFETY: an action by its name, on an element this holds.
        unsafe { AXUIElementPerformAction(&self.0, &CFString::from_static_str("AXPress")) == 0 }
    }

    /// Everything in it that's `wanted`, in the page's order, looked for while it's `still` to do.
    fn all(&self, still: &dyn Fn() -> bool, wanted: &dyn Fn(&Self) -> bool) -> Vec<Self> {
        let mut found = Vec::new();
        self.collect(still, wanted, 0, &mut found);
        found
    }

    fn collect(
        &self,
        still: &dyn Fn() -> bool,
        wanted: &dyn Fn(&Self) -> bool,
        depth: usize,
        found: &mut Vec<Self>,
    ) {
        if depth >= DEEPEST {
            return;
        }
        for child in self.children() {
            if !still() {
                return;
            }
            let mut inside = Vec::new();
            child.collect(still, wanted, depth + 1, &mut inside);
            if wanted(&child) {
                found.push(child);
            }
            found.append(&mut inside);
        }
    }
}

/// LIVE Studio, describing its pages for as long as this lives: it does so only when asked to, and
/// goes back to not doing it after.
struct Studio<'a> {
    app: Element,
    /// Whether this is still to do: nobody called it off, and it hasn't taken too long.
    still: &'a dyn Fn() -> bool,
}

impl<'a> Studio<'a> {
    fn new(pid: i32, still: &'a dyn Fn() -> bool) -> Option<Self> {
        let studio = Self {
            app: Element::app(pid)?,
            still,
        };
        studio.describe(true);
        Some(studio)
    }

    fn describe(&self, on: bool) {
        let name = CFString::from_static_str("AXManualAccessibility");
        // SAFETY: Electron's own switch, a boolean.
        unsafe { AXUIElementSetAttributeValue(&self.app.0, &name, CFBoolean::new(on)) };
    }

    fn windows(&self) -> Vec<Element> {
        self.app
            .list("AXWindows")
            .into_iter()
            .map(Element)
            .collect()
    }

    fn all(&self, window: &Element, wanted: &dyn Fn(&Element) -> bool) -> Vec<Element> {
        window.all(self.still, wanted)
    }

    /// Whether a page of its own shows: until then its menu opens nothing.
    fn started(&self) -> bool {
        self.windows().iter().any(|window| {
            !self
                .all(window, &|element| element.has_class("tt-live-"))
                .is_empty()
        })
    }

    /// The settings' window, told by the choices in it, and those.
    fn settings(&self) -> Option<(Element, Vec<Element>)> {
        self.windows().into_iter().find_map(|window| {
            let choices = self.all(&window, &|element| element.has_class(CHOICE));
            (!choices.is_empty()).then_some((window, choices))
        })
    }

    /// "Settings" in its menu: the first after About and the line under it, in every language.
    fn settings_item(&self) -> Option<Element> {
        let bar = Element(self.app.get("AXMenuBar")?);
        // The Apple menu is the first.
        let own = bar.children().into_iter().nth(1)?;
        let items = own.children().into_iter().next()?.children();
        let kinds: Vec<Item> = items
            .iter()
            .map(|item| {
                if item.text("AXTitle").is_empty() {
                    Item::Line
                } else if item.children().is_empty() {
                    Item::Button
                } else {
                    Item::Menu
                }
            })
            .collect();
        items.into_iter().nth(settings_at(&kinds)?)
    }

    fn wait<T>(&self, within: Duration, mut look: impl FnMut() -> Option<T>) -> Option<T> {
        let from = Instant::now();
        while (self.still)() {
            if let Some(found) = look() {
                return Some(found);
            }
            if from.elapsed() > within {
                break;
            }
            std::thread::sleep(LOOK_AGAIN);
        }
        None
    }
}

impl Drop for Studio<'_> {
    fn drop(&mut self) {
        self.describe(false);
    }
}

/// What a menu has: something to press, a line, or a menu of its own.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Item {
    Button,
    Line,
    Menu,
}

/// Where "Settings" is in LIVE Studio's own menu: About, a line, Settings, Control access, a line.
/// While it starts it shows Electron's menu, where Services is in that place: nothing to press yet.
fn settings_at(menu: &[Item]) -> Option<usize> {
    use Item::{Button, Line};
    menu.starts_with(&[Button, Line, Button, Button, Line])
        .then_some(2)
}

/// Picks Fill screen in the LIVE Studio of this process, while it's `still` wanted; whether it's the
/// one picked now, which LIVE Studio only shows once TikTok has it. `may`: whether its settings may
/// open, asked right before they do.
pub fn press(pid: i32, still: &dyn Fn() -> bool, may: &dyn Fn() -> bool) -> bool {
    let from = Instant::now();
    let still = || still() && from.elapsed() < LONGEST;
    Studio::new(pid, &still).is_some_and(|studio| pick(&studio, may).unwrap_or(false))
}

fn pick(studio: &Studio, may: &dyn Fn() -> bool) -> Option<bool> {
    studio.wait(START, || studio.started().then_some(()))?;
    let mut window = None;
    for _ in 0..TRIES {
        let item = studio.wait(SHOW, || studio.settings_item())?;
        if !may() {
            return None;
        }
        item.press();
        window = studio.wait(SHOW, || studio.settings());
        if window.is_some() {
            break;
        }
    }
    let (window, _) = window?;
    let done = fill(studio, &window);
    // Its ✕, the first button there.
    if let Some(close) = studio
        .all(&window, &|element| element.has_class("tt-live-ButtonV4"))
        .first()
    {
        close.press();
    }
    done
}

/// In the settings: the Portrait tab, then the second of its two choices.
fn fill(studio: &Studio, window: &Element) -> Option<bool> {
    let tabs = studio.all(window, &|element| {
        element.text("AXSubrole") == "AXTabButton"
    });
    let [_, portrait] = &tabs[..] else {
        return None;
    };
    portrait.press();
    // Landscape has three choices, Portrait two.
    let second = || {
        let (_, choices) = studio.settings()?;
        (choices.len() == 2).then(|| choices.into_iter().nth(1))?
    };
    let choice = studio.wait(SHOW, second)?;
    if !choice.has_class(PICKED) {
        choice.press();
    }
    studio
        .wait(SHOW, || second().filter(|choice| choice.has_class(PICKED)))
        .map(|_| true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_settings_in_the_menu_by_its_place() {
        use Item::{Button, Line, Menu};
        let own = [Button, Line, Button, Button, Line, Menu, Line, Button];
        assert_eq!(settings_at(&own), Some(2));
        // Electron's, until LIVE Studio's own is there, and any other: nothing is pressed.
        assert_eq!(settings_at(&[Button, Line, Menu, Line, Button]), None);
        assert_eq!(settings_at(&[Button, Button, Line]), None);
        assert_eq!(settings_at(&[]), None);
    }

    /// By hand, with LIVE Studio open and this terminal allowed under Accessibility
    /// (`cargo test -- --ignored picks_fill_screen_on_this_mac`).
    #[test]
    #[ignore = "needs LIVE Studio open, and changes its setting"]
    fn picks_fill_screen_on_this_mac() {
        assert!(allowed());
        let pid = crate::live_studio::mac_process().expect("LIVE Studio is open");
        // Called off, it presses nothing; not allowed to, neither.
        assert!(!press(pid, &|| false, &|| true));
        assert!(!press(pid, &|| true, &|| false));
        assert!(press(pid, &|| true, &|| true));
    }
}
