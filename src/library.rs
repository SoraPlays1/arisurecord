//! The layout pictures people have added, kept in a folder of their own.
//!
//! Pictures are copied there, so a layout keeps working after its original is moved or deleted.
//! Everything slow happens on other threads, because the game must not stutter.

use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::{fs, io, thread};

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH};
use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
use windows::core::w;

use crate::layout::Picture;

const KINDS: [&str; 4] = ["png", "jpg", "jpeg", "webp"];

pub enum Event {
    /// A layout was added to the folder under this name.
    Added(PathBuf),
    Opened(PathBuf, Result<Picture, String>),
    NotAdded(String),
}

pub struct Library {
    folder: PathBuf,
    events: Arc<Mutex<Vec<Event>>>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl Library {
    pub fn new(folder: PathBuf, wake: impl Fn() + Send + Sync + 'static) -> Self {
        Self { folder, events: Arc::default(), wake: Arc::new(wake) }
    }

    /// The file names of all layouts, in alphabetical order.
    pub fn names(&self) -> Vec<PathBuf> {
        let Ok(files) = fs::read_dir(&self.folder) else { return Vec::new() };
        let mut names: Vec<PathBuf> = files
            .flatten()
            .map(|file| PathBuf::from(file.file_name()))
            .filter(|name| is_picture(name))
            .collect();
        names.sort_by_key(|name| name.to_string_lossy().to_lowercase());
        names
    }

    /// What has finished since the last call.
    pub fn events(&self) -> Vec<Event> {
        std::mem::take(&mut self.events.lock().unwrap())
    }

    /// Reads a layout. It arrives as [`Event::Opened`].
    pub fn open(&self, name: PathBuf) {
        let path = self.folder.join(&name);
        self.run(move || Some(Event::Opened(name, load(&path))));
    }

    /// Lets the person choose a picture and copies it into the folder.
    pub fn add(&self) {
        // The dialog belongs to the window that was just clicked, so it opens in front of it.
        let owner = unsafe { GetForegroundWindow() }.0 as isize;
        let folder = self.folder.clone();
        self.run(move || {
            let chosen = choose_file(HWND(owner as *mut _))?;
            // Checked first, so the folder only gets pictures that work.
            Some(match load(&chosen) {
                Err(problem) => Event::NotAdded(problem),
                Ok(_) => match copy_into(&folder, &chosen) {
                    Ok(name) => Event::Added(name),
                    Err(error) => Event::NotAdded(format!("The picture can't be copied: {error}")),
                },
            })
        });
    }

    /// Shows the folder in Explorer, where layouts can be renamed or removed.
    pub fn show_folder(&self) {
        let _ = fs::create_dir_all(&self.folder);
        let _ = std::process::Command::new("explorer.exe").arg(&self.folder).spawn();
    }

    fn run(&self, work: impl FnOnce() -> Option<Event> + Send + 'static) {
        let (events, wake) = (self.events.clone(), self.wake.clone());
        thread::spawn(move || {
            if let Some(event) = work() {
                events.lock().unwrap().push(event);
                wake();
            }
        });
    }
}

fn is_picture(name: &Path) -> bool {
    let kind = name.extension().unwrap_or_default().to_string_lossy().to_lowercase();
    KINDS.contains(&kind.as_str())
}

fn load(path: &Path) -> Result<Picture, String> {
    Picture::load(path).map_err(|error| match error {
        image::ImageError::IoError(error) if error.kind() == io::ErrorKind::NotFound => {
            "That picture is no longer in the layouts folder.".into()
        }
        image::ImageError::Limits(_) => "That picture is too large. 1920 × 1080 is ideal.".into(),
        _ => "That file can't be used. Choose a PNG, JPG or WebP picture.".into(),
    })
}

/// Copies a file into the folder without replacing another one, and returns its name there.
fn copy_into(folder: &Path, file: &Path) -> io::Result<PathBuf> {
    fs::create_dir_all(folder)?;
    let content = fs::read(file)?;
    let text =
        |part: Option<&std::ffi::OsStr>| part.unwrap_or_default().to_string_lossy().into_owned();
    let (stem, kind) = (text(file.file_stem()), text(file.extension()));
    for number in 1.. {
        let name = match number {
            1 => format!("{stem}.{kind}"),
            _ => format!("{stem} ({number}).{kind}"),
        };
        let path = folder.join(&name);
        match fs::read(&path) {
            Ok(existing) if existing == content => return Ok(name.into()),
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                fs::write(&path, &content)?;
                return Ok(name.into());
            }
            Err(error) => return Err(error),
        }
    }
    unreachable!("there is always a free number")
}

/// Shows Windows' own dialog. Returns nothing if it was cancelled.
fn choose_file(owner: HWND) -> Option<PathBuf> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        dialog.SetTitle(w!("Choose a layout picture")).ok()?;
        let kinds =
            COMDLG_FILTERSPEC { pszName: w!("Pictures"), pszSpec: w!("*.png;*.jpg;*.jpeg;*.webp") };
        dialog.SetFileTypes(&[kinds]).ok()?;
        dialog.Show(Some(owner)).ok()?;
        let path = dialog.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let chosen = OsString::from_wide(path.as_wide());
        CoTaskMemFree(Some(path.0.cast()));
        Some(chosen.into())
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    /// A folder that is removed again after the test.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("arisuviewer-{name}-{}", std::process::id()));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn copies_never_replace_another_layout() {
        let (from, library) = (Folder::new("from"), Folder::new("library"));
        let file = from.0.join("My layout.png");
        fs::write(&file, b"first").unwrap();
        assert_eq!(copy_into(&library.0, &file).unwrap(), Path::new("My layout.png"));
        // The same picture again is not a second layout.
        assert_eq!(copy_into(&library.0, &file).unwrap(), Path::new("My layout.png"));
        fs::write(&file, b"second").unwrap();
        assert_eq!(copy_into(&library.0, &file).unwrap(), Path::new("My layout (2).png"));
        assert_eq!(fs::read(library.0.join("My layout.png")).unwrap(), b"first");
        // A picture that is already in the folder stays where it is.
        let inside = library.0.join("My layout (2).png");
        assert_eq!(copy_into(&library.0, &inside).unwrap(), Path::new("My layout (2).png"));
    }

    #[test]
    fn lists_and_opens_layouts() {
        let folder = Folder::new("open");
        for name in ["b.PNG", "a.webp", "notes.txt"] {
            fs::write(folder.0.join(name), b"not a picture").unwrap();
        }
        let frame = image::RgbaImage::from_fn(64, 36, |x, _| {
            image::Rgba([255, 0, 0, if x < 40 { 0 } else { 255 }])
        });
        frame.save(folder.0.join("Frame.png")).unwrap();

        let library = Library::new(folder.0.clone(), || ());
        let names = library.names();
        assert_eq!(names, ["a.webp", "b.PNG", "Frame.png"].map(PathBuf::from));

        let open = |name: &str| {
            library.open(name.into());
            let start = Instant::now();
            loop {
                if let Some(Event::Opened(opened, picture)) = library.events().pop() {
                    assert_eq!(opened, Path::new(name));
                    return picture;
                }
                assert!(start.elapsed() < Duration::from_secs(5), "{name} never opened");
                thread::sleep(Duration::from_millis(5));
            }
        };
        assert_eq!(open("Frame.png").unwrap().openings.len(), 1);
        assert!(open("b.PNG").unwrap_err().contains("can't be used"));
        assert!(open("gone.png").unwrap_err().contains("no longer"));
    }
}
