//! LIVE Studio's processes on Windows. It runs as administrator there and Overtok doesn't, so it
//! can't be asked to close or to size its windows (`allowed.rs` asks the streamer first); what Windows
//! still answers about it at normal rights is whether it runs and where its program is, enough to
//! open it again as the streamer does (Windows then shows LIVE Studio's own permission prompt). And
//! what the app and its copy running as administrator tell each other with.

use std::path::Path;
use std::time::Duration;
use windows::core::{w, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    CreateEventW, OpenEventW, OpenProcess, QueryFullProcessImageNameW, SetEvent,
    WaitForMultipleObjects, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, SYNCHRONIZATION_SYNCHRONIZE,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

pub const EXE: &str = "TikTok LIVE Studio.exe";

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

/// Something one process tells another, once: a named event that stays up.
pub struct Signal(Held);

impl Signal {
    pub fn new(name: &str) -> Option<Self> {
        // SAFETY: the name lives through the call; the handle is closed by `Held`.
        let event = unsafe { CreateEventW(None, true, false, &HSTRING::from(name)) };
        event.ok().map(|handle| Self(Held(handle)))
    }

    /// Another process's, to wait for.
    pub fn existing(name: &str) -> Option<Self> {
        // SAFETY: as above.
        let event = unsafe { OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, false, &HSTRING::from(name)) };
        event.ok().map(|handle| Self(Held(handle)))
    }

    pub fn set(&self) -> bool {
        // SAFETY: the handle is open as long as `self`.
        unsafe { SetEvent(self.0 .0) }.is_ok()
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
    }
}
