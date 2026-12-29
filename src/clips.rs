//! What people can choose about clips, and where their files go.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::Shell::{
    FOLDERID_Videos, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog,
    IShellItem, KF_FLAG_DEFAULT, SHCreateItemFromParsingName, SHGetKnownFolderPath,
    SIGDN_FILESYSPATH,
};
use windows::core::{HSTRING, w};

use crate::NAME;
use crate::capture::Subject;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Clips {
    pub subject: Subject,
    /// Whether the last moments are kept, so that they can be saved after something has happened.
    pub keep: bool,
    /// How many of the last seconds are kept.
    pub seconds: u32,
    /// The chosen folder, or none for the app's own one.
    pub folder: Option<PathBuf>,
}

impl Default for Clips {
    fn default() -> Self {
        Self { subject: Subject::Viewer, keep: false, seconds: 30, folder: None }
    }
}

impl Clips {
    pub const LENGTHS: [u32; 4] = [15, 30, 60, 120];

    /// Makes settings from an earlier run usable.
    pub fn loaded(mut self) -> Self {
        // A window is gone after a restart, and its number may belong to another one.
        if matches!(self.subject, Subject::Window(_)) {
            self.subject = Subject::Viewer;
        }
        if !Self::LENGTHS.contains(&self.seconds) {
            self.seconds = Self::default().seconds;
        }
        self
    }

    /// Where clips are saved.
    pub fn folder(&self) -> PathBuf {
        self.folder.clone().unwrap_or_else(own_folder)
    }
}

/// The app's folder among the person's videos.
pub fn own_folder() -> PathBuf {
    let videos = unsafe {
        SHGetKnownFolderPath(&FOLDERID_Videos, KF_FLAG_DEFAULT, None).ok().and_then(|path| {
            let folder = path.to_string().ok();
            CoTaskMemFree(Some(path.0.cast()));
            folder
        })
    };
    let home = || PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default()).join("Videos");
    videos.map_or_else(home, PathBuf::from).join(NAME)
}

/// What the files of this subject are called.
pub fn label(subject: &Subject) -> String {
    let name = match subject {
        Subject::Viewer => return NAME.into(),
        Subject::Screen(_) => return "Screen".into(),
        // Most programs end their title with their own name, after what they show.
        Subject::Window(window) => {
            [" - ", " — ", " | "].iter().fold(window.title.as_str(), |title, between| {
                title.rsplit(between).next().unwrap_or(title)
            })
        }
    };
    let allowed = |c: &char| !c.is_control() && !r#"<>:"/\|?*"#.contains(*c);
    let name: String = name.chars().filter(allowed).take(40).collect();
    // Windows does not allow a name to end with these.
    let name = name.trim().trim_end_matches('.').trim_end();
    if name.is_empty() { "Window".into() } else { name.into() }
}

/// A name for a new clip, from the date and the time.
pub fn free_name(folder: &Path, label: &str) -> PathBuf {
    let t = unsafe { GetLocalTime() };
    let time = format!(
        "{:04}-{:02}-{:02} {:02}-{:02}-{:02}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    );
    let name = |number| match number {
        1 => folder.join(format!("{label} {time}.mp4")),
        _ => folder.join(format!("{label} {time} ({number}).mp4")),
    };
    (1..).map(name).find(|path| !path.exists()).expect("there is always a free number")
}

/// Opens the folder of a clip with the clip marked.
pub fn show(clip: &Path) {
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("explorer.exe")
        .raw_arg(format!("/select,\"{}\"", clip.display()))
        .spawn();
}

/// Lets the person choose a folder in Windows' own dialog, which begins at `start` and opens in front
/// of the window `owner`. Nothing happens if they cancel.
pub fn choose_folder(owner: isize, start: PathBuf, done: impl FnOnce(PathBuf) + Send + 'static) {
    std::thread::spawn(move || {
        // Made now, so that the dialog can begin inside it.
        let _ = std::fs::create_dir_all(&start);
        let choose = || unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let dialog: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            dialog.SetTitle(w!("Choose where your clips are saved"))?;
            dialog.SetOptions(dialog.GetOptions()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)?;
            let from =
                SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(&*start), None);
            if let Ok(from) = from {
                dialog.SetFolder(&from)?;
            }
            dialog.Show(Some(HWND(owner as *mut _)))?;
            let path = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
            let chosen = path.to_hstring().to_os_string();
            CoTaskMemFree(Some(path.0.cast()));
            windows::core::Result::Ok(PathBuf::from(chosen))
        };
        if let Ok(chosen) = choose() {
            done(chosen);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::Window;

    #[test]
    fn files_are_named_after_the_program() {
        let name = |title: &str| label(&Subject::Window(Window { handle: 1, title: title.into() }));
        assert_eq!(name("Home / X - Brave"), "Brave");
        assert_eq!(name("general | My server - Discord"), "Discord");
        assert_eq!(name("Song - Artist | YTMDesktop"), "YTMDesktop");
        assert_eq!(name("Steam"), "Steam");
        assert_eq!(name("What? \"This\": 1/2..."), "What This 12");
        assert_eq!(name("???"), "Window");
        assert_eq!(name(&"é".repeat(300)).chars().count(), 40);
        assert_eq!(label(&Subject::Viewer), "Arisuviewer");
    }

    #[test]
    fn clips_never_replace_each_other() {
        let folder = std::env::temp_dir().join(format!("arisuviewer-names-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let mut names = Vec::new();
        for _ in 0..4 {
            let path = free_name(&folder, "Game");
            assert!(!path.exists());
            std::fs::write(&path, b"clip").unwrap();
            names.push(path);
        }
        names.dedup();
        assert_eq!(names.len(), 4);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_window_is_not_remembered() {
        let window = Window { handle: 1, title: "Bank - Brave".into() };
        let clips = Clips { subject: Subject::Window(window), seconds: 7, ..Clips::default() };
        assert_eq!(clips.loaded(), Clips::default());
        let screen = Clips { subject: Subject::Screen("x".into()), keep: true, ..Clips::default() };
        assert_eq!(screen.clone().loaded(), screen);
    }

    #[test]
    fn clips_go_among_the_videos() {
        let folder = own_folder();
        println!("{}", folder.display());
        assert!(folder.is_absolute() && folder.ends_with(NAME));
        let own = Clips { folder: Some("D:\\Clips".into()), ..Clips::default() };
        assert_eq!(own.folder(), Path::new("D:\\Clips"));
    }
}
