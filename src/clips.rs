//! What people can choose about clips, and where their files go.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::Shell::{FOLDERID_Videos, KF_FLAG_DEFAULT, SHGetKnownFolderPath};

use crate::NAME;
use crate::capture::Subject;
use crate::old_name::OLD_NAME;

/// The kind of file that a clip becomes. The video in it is always the same.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum VideoType {
    #[default]
    Mp4,
    Mkv,
    Mov,
}

impl VideoType {
    pub const ALL: [Self; 3] = [Self::Mp4, Self::Mkv, Self::Mov];

    pub fn name(self) -> &'static str {
        match self {
            Self::Mp4 => "MP4",
            Self::Mkv => "MKV",
            Self::Mov => "MOV",
        }
    }

    pub fn about(self) -> &'static str {
        match self {
            Self::Mp4 => "Plays everywhere: Discord, phones, YouTube and every video program.",
            Self::Mkv => {
                "Still plays if your PC crashes while recording. Discord does not play it in the \
                 chat, and some phones do not play it at all."
            }
            Self::Mov => "For video programs on a Mac. It plays in most other places too.",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Mkv => "mkv",
            Self::Mov => "mov",
        }
    }
}

/// How good a clip looks, and so how large its file is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Quality {
    Small,
    #[default]
    Normal,
    High,
    Best,
}

impl Quality {
    pub const ALL: [Self; 4] = [Self::Small, Self::Normal, Self::High, Self::Best];

    pub fn name(self) -> &'static str {
        match self {
            Self::Small => "Small files",
            Self::Normal => "Normal",
            Self::High => "High",
            Self::Best => "Best",
        }
    }

    /// Bits for each pixel. The normal one keeps fast games clean without making files huge.
    fn bits(self) -> f64 {
        match self {
            Self::Small => 0.05,
            Self::Normal => 0.12,
            Self::High => 0.2,
            Self::Best => 0.32,
        }
    }
}

/// How the video of a clip is made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Style {
    pub quality: Quality,
    /// The most pictures in a second.
    pub fps: u32,
}

impl Default for Style {
    fn default() -> Self {
        Self { quality: Quality::Normal, fps: 60 }
    }
}

impl Style {
    /// Bits in a second of video of this size.
    pub fn bitrate(self, (width, height): (u32, u32)) -> u32 {
        // Fewer pictures differ more from each other, so each of them needs a little more.
        let pictures = if self.fps < 60 { f64::from(self.fps) * 1.3 } else { f64::from(self.fps) };
        (f64::from(width * height) * pictures * self.quality.bits()) as u32
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Clips {
    pub subject: Subject,
    /// Whether the person knows that clips show the whole screen. Up to 0.13 they did not.
    pub told: bool,
    /// Whether the replay buffer is on, so that the last moments can be saved after something has
    /// happened.
    pub keep: bool,
    /// How many of the last seconds are kept.
    pub seconds: u32,
    /// The chosen folder, or none for the app's own one.
    pub folder: Option<PathBuf>,
    /// Another folder for replays, or none to put them with the other clips.
    pub replay_folder: Option<PathBuf>,
    pub video_type: VideoType,
    pub quality: Quality,
    pub fps: u32,
}

impl Default for Clips {
    fn default() -> Self {
        Self {
            subject: Subject::MainScreen,
            told: false,
            keep: false,
            seconds: 30,
            folder: None,
            replay_folder: None,
            video_type: VideoType::Mp4,
            quality: Quality::Normal,
            fps: 60,
        }
    }
}

impl Clips {
    pub const LENGTHS: [u32; 5] = [15, 30, 60, 120, 300];
    pub const SPEEDS: [u32; 2] = [30, 60];

    /// Makes settings from an earlier run usable.
    pub fn loaded(mut self) -> Self {
        // A window is gone after a restart, and its number may belong to another one.
        if matches!(self.subject, Subject::Window(_)) {
            self.subject = Subject::Viewer;
        }
        match &self.subject {
            // That was the usual choice, which hardly anybody made on purpose.
            Subject::Viewer if !self.told => self.subject = Subject::MainScreen,
            Subject::Screen(device) => self.subject = Subject::of_screen(device),
            _ => {}
        }
        if !Self::LENGTHS.contains(&self.seconds) {
            self.seconds = Self::default().seconds;
        }
        if !Self::SPEEDS.contains(&self.fps) {
            self.fps = Self::default().fps;
        }
        self
    }

    /// The same, but with the screen that is the main one now. Otherwise the replay buffer would stay
    /// with the old one.
    pub fn now(&self) -> Self {
        Self { subject: self.subject.now(), ..self.clone() }
    }

    /// Where clips are saved.
    pub fn folder(&self) -> PathBuf {
        self.folder.clone().unwrap_or_else(own_folder)
    }

    /// Where replays are saved.
    pub fn replay_folder(&self) -> PathBuf {
        self.replay_folder.clone().unwrap_or_else(|| self.folder())
    }

    pub fn style(&self) -> Style {
        Style { quality: self.quality, fps: self.fps }
    }

    /// Every folder that can have clips of this app in it.
    pub fn all_folders(&self) -> Vec<PathBuf> {
        let mut folders = vec![self.folder(), self.replay_folder(), own_folder()];
        // Where they went before the app got its new name.
        folders.push(own_folder().with_file_name(OLD_NAME));
        let mut seen = Vec::new();
        folders.retain(|folder| {
            let is_new = !seen.contains(folder);
            seen.push(folder.clone());
            is_new
        });
        folders
    }

    /// The most memory that the replay buffer takes for video of this size, in bytes.
    pub fn memory(&self, size: (u32, u32)) -> u64 {
        // Kept from the last picture that stands alone, which can be two seconds earlier.
        let seconds = u64::from(self.seconds) + 2;
        // Sound waits as it came, for what is shown and usually two voices.
        let sound = 3 * 4 * u64::from(crate::audio::RATE);
        seconds * (u64::from(self.style().bitrate(size)) / 8 + sound)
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
        Subject::MainScreen | Subject::Screen(_) => return "Screen".into(),
        // Most programs end their title with their own name, after what they show.
        Subject::Window(window) => {
            [" - ", " — ", " | "].iter().fold(window.title.as_str(), |title, between| {
                title.rsplit(between).next().unwrap_or(title)
            })
        }
    };
    let name = allowed_name(name, 40);
    if name.is_empty() { "Window".into() } else { name }
}

/// As much of a name as Windows allows. That can be nothing.
pub fn allowed_name(name: &str, longest: usize) -> String {
    let allowed = |c: &char| !c.is_control() && !r#"<>:"/\|?*"#.contains(*c);
    let name: String = name.chars().filter(allowed).take(longest).collect();
    // It must not end with these.
    name.trim().trim_end_matches('.').trim_end().into()
}

/// A name for a new clip, from the date and the time.
pub fn free_name(folder: &Path, label: &str, video_type: VideoType) -> PathBuf {
    let t = unsafe { GetLocalTime() };
    let time = format!(
        "{:04}-{:02}-{:02} {:02}-{:02}-{:02}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    );
    free(folder, &format!("{label} {time}"), video_type.extension())
}

/// A name that no file in the folder has yet, with a number after it if necessary.
pub fn free(folder: &Path, name: &str, extension: &str) -> PathBuf {
    let name = |number| match number {
        1 => folder.join(format!("{name}.{extension}")),
        _ => folder.join(format!("{name} ({number}).{extension}")),
    };
    (1..).map(name).find(|path| !path.exists()).expect("there is always a free number")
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
        assert_eq!(label(&Subject::Viewer), "Arisurecord");
    }

    #[test]
    fn clips_never_replace_each_other() {
        let folder = std::env::temp_dir().join(format!("arisurecord-names-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let mut names = Vec::new();
        for _ in 0..4 {
            let path = free_name(&folder, "Game", VideoType::Mkv);
            assert!(!path.exists());
            std::fs::write(&path, b"clip").unwrap();
            names.push(path);
        }
        names.dedup();
        assert_eq!(names.len(), 4);
        assert!(names.iter().all(|name| name.extension().unwrap() == "mkv"));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_window_is_not_remembered() {
        let window = Window { handle: 1, title: "Bank - Brave".into() };
        let usual = Clips { told: true, ..Clips::default() };
        let clips = Clips { subject: Subject::Window(window), seconds: 7, ..usual.clone() };
        // Somebody who wanted one window does not get the whole screen instead.
        assert_eq!(clips.loaded(), Clips { subject: Subject::Viewer, ..usual });
        let screen = Clips { subject: Subject::Screen("x".into()), keep: true, ..Clips::default() };
        assert_eq!(screen.clone().loaded(), screen);
    }

    #[test]
    fn clips_show_the_whole_screen_unless_somebody_wants_otherwise() {
        assert_eq!(Clips::default().subject, Subject::MainScreen);
        let old = Clips { subject: Subject::Viewer, ..Clips::default() };
        assert_eq!(old.clone().loaded(), Clips::default());
        let chosen = Clips { told: true, ..old };
        assert_eq!(chosen.clone().loaded(), chosen);
        // The main screen by its name is still the main screen when Windows gives it another one.
        let Subject::Screen(main) = Subject::MainScreen.now() else { panic!("no screen") };
        let by_name = Clips { subject: Subject::Screen(main), ..chosen };
        assert_eq!(by_name.loaded().subject, Subject::MainScreen);
    }

    #[test]
    fn better_video_is_larger() {
        let size = (1920, 1080);
        let rates = Quality::ALL.map(|quality| Style { quality, fps: 60 }.bitrate(size));
        assert!(rates.is_sorted());
        // What it was before people could choose.
        assert_eq!(rates[1], 14_929_920);
        let slow = Style { fps: 30, ..Style::default() }.bitrate(size);
        assert!(slow > rates[1] / 2 && slow < rates[1]);
        let clips = Clips { seconds: 300, ..Clips::default() };
        assert_eq!(clips.memory(size) / 1_000_000, 737);
    }

    #[test]
    fn clips_go_among_the_videos() {
        let folder = own_folder();
        println!("{}", folder.display());
        assert!(folder.is_absolute() && folder.ends_with(NAME));
        let own = Clips { folder: Some("D:\\Clips".into()), ..Clips::default() };
        assert_eq!(own.folder(), Path::new("D:\\Clips"));
        assert_eq!(own.replay_folder(), Path::new("D:\\Clips"));
        let old = folder.with_file_name(OLD_NAME);
        assert_eq!(own.all_folders(), ["D:\\Clips".into(), folder.clone(), old.clone()]);
        assert_eq!(Clips::default().all_folders(), [folder, old]);
    }
}
