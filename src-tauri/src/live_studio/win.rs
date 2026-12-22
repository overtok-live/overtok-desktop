//! LIVE Studio's processes on Windows. It runs as administrator there and Overtok doesn't, so it
//! can't be asked to close or to size its windows; what Windows still answers about it at normal
//! rights is whether it runs and where its program is, enough to open it again as the streamer does
//! (Windows then shows LIVE Studio's own permission prompt).

use std::path::Path;
use windows::core::{w, HSTRING, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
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
    let folder = Path::new(exe).parent().map(HSTRING::from);
    // SAFETY: every string lives through the call. A value over 32 is success.
    let answer = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &HSTRING::from(exe),
            None,
            folder.as_ref().unwrap_or(&HSTRING::new()),
            SW_SHOWNORMAL,
        )
    };
    answer.0 as isize > 32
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
