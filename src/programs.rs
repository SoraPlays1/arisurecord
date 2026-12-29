//! Finds the programs that play sound.

use std::collections::HashMap;

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Media::Audio::{
    AudioSessionStateExpired, DEVICE_STATE_ACTIVE, IAudioSessionControl2, IAudioSessionManager2,
    IMMDeviceEnumerator, MMDeviceEnumerator, eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::core::{Interface, Result};

/// A process that is running now.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Process {
    id: u32,
    parent: u32,
    /// The name of its file, such as `Discord.exe`.
    file: String,
}

fn processes() -> Vec<Process> {
    let mut found = Vec::new();
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return found };
        let mut entry =
            PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
        while more {
            let length = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or_default();
            found.push(Process {
                id: entry.th32ProcessID,
                parent: entry.th32ParentProcessID,
                file: String::from_utf16_lossy(&entry.szExeFile[..length]),
            });
            more = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
    }
    found
}

/// The process that has started all others of the program with this file, if it is running.
///
/// Programs such as Discord consist of several processes, and any of them may play the sound.
pub fn find(file: &str) -> Option<u32> {
    first_of(file, &processes())
}

fn first_of(file: &str, processes: &[Process]) -> Option<u32> {
    let mut same = processes.iter().filter(|process| process.file.eq_ignore_ascii_case(file));
    let ids: Vec<u32> = same.clone().map(|process| process.id).collect();
    same.find(|process| !ids.contains(&process.parent) || process.parent == process.id)
        .map(|process| process.id)
}

/// The file of a running process.
pub fn file_of(id: u32) -> Option<String> {
    processes().into_iter().find(|process| process.id == id).map(|process| process.file)
}

/// The files of all processes that are running.
pub fn files() -> HashMap<u32, String> {
    processes().into_iter().map(|process| (process.id, process.file)).collect()
}

/// What to call the program with this file.
pub fn name(file: &str) -> String {
    let name = file.strip_suffix(".exe").or(file.strip_suffix(".EXE")).unwrap_or(file);
    let mut letters = name.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

/// The files of all programs that have sound open now, except this one.
pub fn playing() -> Vec<String> {
    let ids = unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        sessions().unwrap_or_default()
    };
    let own = std::process::id();
    let mut files: Vec<String> = processes()
        .into_iter()
        .filter(|process| process.id != own && process.id != 0 && ids.contains(&process.id))
        .map(|process| process.file)
        .collect();
    files.sort_by_key(|file| file.to_lowercase());
    files.dedup();
    files
}

/// The processes that play through any output.
unsafe fn sessions() -> Result<Vec<u32>> {
    let mut found = Vec::new();
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let outputs = devices.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        for i in 0..outputs.GetCount()? {
            // One output that does not answer must not hide the programs on the others.
            let _ = (|| {
                let manager: IAudioSessionManager2 = outputs.Item(i)?.Activate(CLSCTX_ALL, None)?;
                let sessions = manager.GetSessionEnumerator()?;
                for j in 0..sessions.GetCount()? {
                    let session: IAudioSessionControl2 = sessions.GetSession(j)?.cast()?;
                    if session.GetState()? != AudioSessionStateExpired {
                        found.extend(session.GetProcessId().ok());
                    }
                }
                Ok::<_, windows::core::Error>(())
            })();
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_are_found_by_their_first_process() {
        let process = |id, parent, file: &str| Process { id, parent, file: file.into() };
        let processes = [
            process(4, 0, "System"),
            process(30, 20, "Discord.exe"),
            process(20, 10, "Discord.exe"),
            process(10, 4, "explorer.exe"),
            process(31, 20, "Discord.exe"),
        ];
        assert_eq!(first_of("discord.exe", &processes), Some(20));
        assert_eq!(first_of("Spotify.exe", &processes), None);
    }

    #[test]
    fn programs_have_readable_names() {
        assert_eq!(["Discord.exe", "brave.exe", "game"].map(name), ["Discord", "Brave", "Game"]);
    }

    #[test]
    fn this_program_can_be_found() {
        let file = file_of(std::process::id()).unwrap();
        assert!(find(&file).is_some());
        assert!(!playing().contains(&file));
    }
}
