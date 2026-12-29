//! The pictures people have added, with a folder for layouts and another one for stickers.
//!
//! Pictures are copied there, so they keep working after the original is moved or deleted.
//! Everything slow happens on other threads, because the game must not stutter.

use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::{fs, io, thread};

use image::{DynamicImage, ImageDecoder, ImageResult, RgbaImage};
use windows::Win32::Foundation::{E_ABORT, HWND};
use windows::Win32::System::Com::{
    CLSCTX_ALL, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree,
};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FOF_ALLOWUNDO, FOF_NO_UI, FOFX_RECYCLEONDELETE, FileOpenDialog, FileOperation, IFileOpenDialog,
    IFileOperation, IShellItem, SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
use windows::core::{HSTRING, w};

const KINDS: [&str; 4] = ["png", "jpg", "jpeg", "webp"];
/// Pictures larger than this in either direction do not fit in every graphics card.
const LARGEST: u32 = 8192;

pub enum Event<T> {
    /// A picture was added to the folder under this name.
    Added(PathBuf),
    Opened(PathBuf, Result<T, String>),
    /// This picture is no longer in the folder.
    Deleted(PathBuf),
    /// A picture could not be added or deleted, with the reason in words.
    Failed(String),
}

/// Turns a file into what it is used as.
type Load<T> = fn(&Path) -> ImageResult<T>;

pub struct Library<T> {
    folder: PathBuf,
    /// The title of the window for choosing a picture.
    title: &'static str,
    load: Load<T>,
    events: Arc<Mutex<Vec<Event<T>>>>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl<T: Send + 'static> Library<T> {
    pub fn new(
        folder: PathBuf,
        title: &'static str,
        load: Load<T>,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self { folder, title, load, events: Arc::default(), wake: Arc::new(wake) }
    }

    /// The file names of all pictures, in alphabetical order.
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
    pub fn events(&self) -> Vec<Event<T>> {
        std::mem::take(&mut self.events.lock().unwrap())
    }

    /// Reads a picture. It arrives as [`Event::Opened`].
    pub fn open(&self, name: PathBuf) {
        let (path, load) = (self.folder.join(&name), self.load);
        self.run(move || Some(Event::Opened(name, load(&path).map_err(explain))));
    }

    /// Lets the person choose a picture and copies it into the folder.
    pub fn add(&self) {
        // The dialog belongs to the window that was just clicked, so it opens in front of it.
        let owner = unsafe { GetForegroundWindow() }.0 as isize;
        let (folder, title, load) = (self.folder.clone(), self.title, self.load);
        self.run(move || {
            let chosen = choose_file(HWND(owner as *mut _), title)?;
            // Checked first, so the folder only gets pictures that work.
            Some(match load(&chosen) {
                Err(error) => Event::Failed(explain(error)),
                Ok(_) => match copy_into(&folder, &chosen) {
                    Ok(name) => Event::Added(name),
                    Err(error) => Event::Failed(format!("The picture can't be copied: {error}")),
                },
            })
        });
    }

    /// Moves a picture to the Recycle Bin. The file it was once copied from stays where it is.
    pub fn delete(&self, name: PathBuf) {
        let path = self.folder.join(&name);
        self.run(move || {
            // It may have been removed in Explorer already.
            let result = if path.exists() { recycle(&path) } else { Ok(()) };
            Some(match result {
                Ok(()) => Event::Deleted(name),
                Err(error) => {
                    let problem = error.message();
                    Event::Failed(format!("{} can't be deleted: {problem}", name.display()))
                }
            })
        });
    }

    /// Shows the folder in Explorer, where pictures can be renamed.
    pub fn show_folder(&self) {
        let _ = fs::create_dir_all(&self.folder);
        let _ = std::process::Command::new("explorer.exe").arg(&self.folder).spawn();
    }

    fn run(&self, work: impl FnOnce() -> Option<Event<T>> + Send + 'static) {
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

/// Reads a picture file, the right way up.
pub fn read_picture(path: &Path) -> ImageResult<RgbaImage> {
    let mut reader = image::ImageReader::open(path)?.with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(LARGEST);
    limits.max_image_height = Some(LARGEST);
    reader.limits(limits);
    let mut decoder = reader.into_decoder()?;
    // Phones save photos lying on their side, with a note on how to turn them.
    let orientation = decoder.orientation()?;
    let mut picture = DynamicImage::from_decoder(decoder)?;
    picture.apply_orientation(orientation);
    Ok(picture.into_rgba8())
}

/// Multiplies the colours by alpha, which is how pictures are drawn.
pub fn multiply_alpha(pixels: &mut [u8]) {
    for pixel in pixels.as_chunks_mut::<4>().0 {
        let alpha = u16::from(pixel[3]);
        for color in &mut pixel[..3] {
            *color = ((u16::from(*color) * alpha + 127) / 255) as u8;
        }
    }
}

fn explain(error: image::ImageError) -> String {
    match error {
        image::ImageError::IoError(error) if error.kind() == io::ErrorKind::NotFound => {
            "That picture is no longer in its folder.".into()
        }
        image::ImageError::Limits(_) => "That picture is too large. 1920 × 1080 is ideal.".into(),
        _ => "That file can't be used. Choose a PNG, JPG or WebP picture.".into(),
    }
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

/// Puts a file in the Recycle Bin, from which it can be restored.
fn recycle(file: &Path) -> windows::core::Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let work: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        // Without a Recycle Bin the last flag makes this fail, rather than lose the file for good.
        work.SetOperationFlags(FOF_NO_UI | FOF_ALLOWUNDO | FOFX_RECYCLEONDELETE)?;
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(file), None)?;
        work.DeleteItem(&item, None)?;
        work.PerformOperations()?;
        if work.GetAnyOperationsAborted()?.as_bool() { Err(E_ABORT.into()) } else { Ok(()) }
    }
}

/// Shows Windows' own dialog. Returns nothing if it was cancelled.
fn choose_file(owner: HWND, title: &str) -> Option<PathBuf> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        dialog.SetTitle(&HSTRING::from(title)).ok()?;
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
    use crate::layout::Picture;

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
    fn copies_never_replace_another_picture() {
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

    fn next<T: Send + 'static>(library: &Library<T>) -> Event<T> {
        let start = Instant::now();
        loop {
            if let Some(event) = library.events().pop() {
                return event;
            }
            assert!(start.elapsed() < Duration::from_secs(10), "nothing happened");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_picture_that_is_gone_already_counts_as_deleted() {
        let folder = Folder::new("gone");
        let library = Library::new(folder.0.clone(), "", Picture::load, || ());
        library.delete("gone.png".into());
        assert!(matches!(next(&library), Event::Deleted(name) if name == Path::new("gone.png")));
    }

    #[test]
    #[ignore = "leaves a file in the Recycle Bin"]
    fn deleted_pictures_go_to_the_recycle_bin() {
        let folder = Folder::new("recycle");
        for name in ["Arisuviewer test 1.png", "Arisuviewer test 2.png"] {
            fs::write(folder.0.join(name), b"test").unwrap();
        }
        let library = Library::new(folder.0.clone(), "", Picture::load, || ());
        library.delete("Arisuviewer test 1.png".into());
        assert!(matches!(next(&library), Event::Deleted(_)));
        assert_eq!(library.names(), [PathBuf::from("Arisuviewer test 2.png")]);
        // One that is in use stays, and the reason is told.
        let path = folder.0.join("Arisuviewer test 2.png");
        use std::os::windows::fs::OpenOptionsExt;
        let in_use = fs::OpenOptions::new().read(true).share_mode(0).open(&path).unwrap();
        library.delete("Arisuviewer test 2.png".into());
        let Event::Failed(problem) = next(&library) else { panic!("it was deleted") };
        println!("{problem}");
        drop(in_use);
        assert!(path.exists());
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

        let library = Library::new(folder.0.clone(), "", Picture::load, || ());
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
