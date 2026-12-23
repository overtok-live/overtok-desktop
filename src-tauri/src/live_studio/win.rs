//! LIVE Studio's processes on Windows. It runs as administrator there and Overtok doesn't, so it
//! can't be asked to close or to size its windows (`allowed.rs` asks the streamer first); what Windows
//! still answers about it at normal rights is whether it runs and where its program is, enough to
//! open it again as the streamer does (Windows then shows LIVE Studio's own permission prompt). And
//! what the app and its copy running as administrator tell each other with.

use std::path::Path;
use std::time::Duration;
use windows::core::{w, BOOL, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, RECT, WAIT_OBJECT_0};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
use windows::Win32::System::Threading::{
    CreateEventW, OpenEventW, OpenProcess, QueryFullProcessImageNameW, SetEvent,
    WaitForMultipleObjects, WaitForSingleObject, EVENT_MODIFY_STATE, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, SYNCHRONIZATION_SYNCHRONIZE,
};
use windows::Win32::UI::HiDpi::{
    GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindowVisible, ShowWindow,
    SW_RESTORE, SW_SHOWNORMAL,
};

pub const EXE: &str = "TikTok LIVE Studio.exe";
/// What its shortcuts open: it starts the newest version, each in a folder of its own.
const LAUNCHER: &str = "TikTok LIVE Studio Launcher.exe";
/// Where its installer wrote down its folder: the computer's own part of the registry, which only an
/// administrator changes, so the copy running as one opens nothing else.
const INSTALLED: PCWSTR =
    w!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\tiktoklivestudio");

/// Closes a handle once it's done with, whatever happens in between.
struct Held(HANDLE);

impl Drop for Held {
    fn drop(&mut self) {
        // SAFETY: opened by this file and closed only here.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// The ids of LIVE Studio's processes (it runs several).
pub fn processes() -> Vec<u32> {
    named(EXE)
}

fn named(exe: &str) -> Vec<u32> {
    let mut found = Vec::new();
    let mut entry = PROCESSENTRY32W {
        dwSize: u32::try_from(size_of::<PROCESSENTRY32W>()).unwrap_or(0),
        ..Default::default()
    };
    // SAFETY: the entry lives through the calls, with its size set.
    unsafe {
        let Ok(list) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).map(Held) else {
            return found;
        };
        let mut more = Process32FirstW(list.0, &raw mut entry);
        while more.is_ok() {
            let end = entry.szExeFile.iter().position(|unit| *unit == 0);
            let name = String::from_utf16_lossy(&entry.szExeFile[..end.unwrap_or(0)]);
            if name.eq_ignore_ascii_case(exe) {
                found.push(entry.th32ProcessID);
            }
            more = Process32NextW(list.0, &raw mut entry);
        }
    }
    found
}

/// LIVE Studio's program where it's installed, running or not.
pub fn installed() -> Option<String> {
    let mut folder = [0u16; 1024];
    let mut size = u32::try_from(size_of_val(&folder)).ok()?;
    // SAFETY: the folder is written within its size, and ends in a zero.
    unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            INSTALLED,
            w!("InstallLocation"),
            RRF_RT_REG_SZ,
            None,
            Some(folder.as_mut_ptr().cast()),
            Some(&raw mut size),
        )
    }
    .ok()
    .ok()?;
    let end = folder.iter().position(|unit| *unit == 0)?;
    let program = Path::new(&String::from_utf16_lossy(&folder[..end])).join(LAUNCHER);
    (program.is_absolute() && program.is_file()).then(|| program.to_string_lossy().into_owned())
}

/// Where a process's program is.
pub fn path_of(process: u32) -> Option<String> {
    let mut path = [0u16; 1024];
    let mut length = 1024;
    // SAFETY: the path is written within its length.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process)
            .map(Held)
            .ok()?;
        QueryFullProcessImageNameW(
            process.0,
            PROCESS_NAME_WIN32,
            PWSTR(path.as_mut_ptr()),
            &raw mut length,
        )
        .ok()?;
    }
    Some(String::from_utf16_lossy(&path[..length as usize]))
}

/// Opens a program as a double click does, asking for administrator if it wants that; false when it
/// couldn't, or the person said no.
pub fn open(exe: &str) -> bool {
    shell(w!("open"), exe, "")
}

/// Runs a program as administrator, which Windows asks the person about; waits for their answer,
/// false for a no.
pub fn run_as_administrator(exe: &str, with: &str) -> bool {
    shell(w!("runas"), exe, with)
}

fn shell(verb: PCWSTR, exe: &str, with: &str) -> bool {
    let folder = Path::new(exe).parent().map(HSTRING::from);
    // SAFETY: every string lives through the call. A value over 32 is success.
    let answer = unsafe {
        ShellExecuteW(
            None,
            verb,
            &HSTRING::from(exe),
            &HSTRING::from(with),
            folder.as_ref().unwrap_or(&HSTRING::new()),
            SW_SHOWNORMAL,
        )
    };
    answer.0 as isize > 32
}

/// Whether a process has ended.
pub fn ended(process: u32) -> bool {
    // SAFETY: opened to be waited for, closed by `Held` after it.
    unsafe {
        OpenProcess(PROCESS_SYNCHRONIZE, false, process)
            .map(Held)
            .map_or(true, |held| WaitForSingleObject(held.0, 0) == WAIT_OBJECT_0)
    }
}

/// LIVE Studio's windows on screen or in the taskbar.
pub fn windows() -> Vec<HWND> {
    unsafe extern "system" fn add(window: HWND, all: LPARAM) -> BOOL {
        // SAFETY: the list `windows` gives below, alive through the call.
        unsafe { &mut *(all.0 as *mut Vec<HWND>) }.push(window);
        true.into()
    }
    let mut all: Vec<HWND> = Vec::new();
    // SAFETY: the list lives through the call, which ends before it returns.
    let _ = unsafe { EnumWindows(Some(add), LPARAM(&raw mut all as isize)) };
    let studio = processes();
    all.retain(|window| {
        let mut process = 0;
        // SAFETY: a window that's gone by now answers with nothing.
        unsafe {
            GetWindowThreadProcessId(*window, Some(&raw mut process));
            IsWindowVisible(*window).as_bool() && studio.contains(&process)
        }
    });
    all
}

/// Its main window: the largest one, or the one it was put away in the taskbar with.
pub fn main_window() -> Option<HWND> {
    let area = |window: &HWND| {
        // SAFETY: as above.
        if unsafe { IsIconic(*window) }.as_bool() {
            return i64::MAX;
        }
        rect(*window).map_or(0, |r| {
            i64::from(r.right - r.left) * i64::from(r.bottom - r.top)
        })
    };
    windows().into_iter().max_by_key(area)
}

/// Brings a window back from the taskbar: put away, its buttons have no place.
pub fn bring_back(window: HWND) {
    // SAFETY: as above.
    unsafe {
        if IsIconic(window).as_bool() {
            let _ = ShowWindow(window, SW_RESTORE);
        }
    }
}

/// Has Windows tell this program windows' places in real pixels. Without it, one started before its
/// own windows gets them shrunk by the monitor's scaling, while UI Automation's stay real.
pub fn see_real_pixels() {
    // SAFETY: a setting of this process; refused (and left as it is) once it was made.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

/// A window's monitor scaling (1 at 100 %).
pub fn scale(window: HWND) -> f64 {
    // SAFETY: as above.
    let dpi = unsafe { GetDpiForWindow(window) };
    f64::from(dpi.max(96)) / 96.0
}

fn rect(window: HWND) -> Option<RECT> {
    let mut at = RECT::default();
    // SAFETY: the rectangle lives through the call.
    unsafe { GetWindowRect(window, &raw mut at) }.ok()?;
    Some(at)
}

/// Something one process tells another, once: a named event that stays up.
pub struct Signal(Held);

// SAFETY: an event's handle is the process's, good on any thread, and Windows takes the calls on it
// from all of them at once.
unsafe impl Send for Signal {}

impl Signal {
    pub fn new(name: &str) -> Option<Self> {
        // SAFETY: the name lives through the call; the handle is closed by `Held`.
        let event = unsafe { CreateEventW(None, true, false, &HSTRING::from(name)) };
        event.ok().map(|handle| Self(Held(handle)))
    }

    /// Another process's, to wait for or to set.
    pub fn existing(name: &str) -> Option<Self> {
        let access = SYNCHRONIZATION_SYNCHRONIZE | EVENT_MODIFY_STATE;
        // SAFETY: as above.
        let event = unsafe { OpenEventW(access, false, &HSTRING::from(name)) };
        event.ok().map(|handle| Self(Held(handle)))
    }

    pub fn set(&self) -> bool {
        // SAFETY: the handle is open as long as `self`.
        unsafe { SetEvent(self.0 .0) }.is_ok()
    }

    pub fn is_up(&self) -> bool {
        // SAFETY: as above.
        unsafe { WaitForSingleObject(self.0 .0, 0) == WAIT_OBJECT_0 }
    }
}

/// Waits for the first of these signals to be up: its place among them, or none when the process
/// ended or it took too long.
pub fn first_of(signals: &[&Signal], process: u32, within: Duration) -> Option<usize> {
    // SAFETY: opened to be waited for, closed by `Held` after the wait.
    let process = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, process) }
        .map(Held)
        .ok()?;
    let mut all: Vec<HANDLE> = signals.iter().map(|signal| signal.0 .0).collect();
    all.push(process.0);
    let within = u32::try_from(within.as_millis()).unwrap_or(u32::MAX);
    // SAFETY: every handle is open through the wait.
    let first = unsafe { WaitForMultipleObjects(&all, false, within) }.0;
    let at = usize::try_from(first.checked_sub(WAIT_OBJECT_0.0)?).ok()?;
    (at < signals.len()).then_some(at)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_a_running_program_and_where_it_is() {
        let this = std::env::current_exe().unwrap();
        let found = named(this.file_name().unwrap().to_str().unwrap());
        assert!(found.contains(&std::process::id()), "{found:?}");
        let path = path_of(std::process::id()).unwrap();
        assert_eq!(Path::new(&path).file_name(), this.file_name());
        assert!(named("no such program.exe").is_empty());
        assert!(!open(r"C:\no such folder\no such program.exe"));
    }

    /// By hand, at normal rights, with LIVE Studio (or a stand-in) running as administrator
    /// (`cargo test -- --ignored finds_a_live_studio_running_as_administrator`).
    #[test]
    #[ignore = "needs LIVE Studio running on this computer"]
    fn finds_a_live_studio_running_as_administrator() {
        let path = processes().into_iter().find_map(path_of).expect("its path");
        assert!(path.ends_with(EXE), "{path}");
        assert!(installed().expect("its launcher").ends_with(LAUNCHER));
    }
}
