//! Windows' own dialogs for choosing files and folders, Explorer, and the Recycle Bin.

use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{E_ABORT, HWND};
use windows::Win32::System::Com::{
    CLSCTX_ALL, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree,
};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FOF_ALLOWUNDO, FOF_NO_UI, FOFX_RECYCLEONDELETE, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS,
    FileOpenDialog, FileOperation, IFileOpenDialog, IFileOperation, IShellItem,
    SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
};
use windows::core::{HSTRING, PCWSTR, Result, w};

/// What kind of file someone may choose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Picture,
    Video,
    Sound,
}

impl Kind {
    /// What the dialog calls it, and which files it shows.
    fn filter(self) -> (PCWSTR, PCWSTR) {
        match self {
            Self::Picture => (w!("Pictures"), w!("*.png;*.jpg;*.jpeg;*.webp")),
            Self::Video => (w!("Videos"), w!("*.mp4;*.mkv;*.mov;*.m4v;*.avi;*.wmv")),
            Self::Sound => {
                (w!("Music and sounds"), w!("*.mp3;*.wav;*.m4a;*.aac;*.flac;*.wma;*.ogg;*.mp4"))
            }
        }
    }
}

/// Lets the person choose a file, in front of the window `owner`. Returns nothing if they cancel.
/// This takes as long as they do, so it needs a thread of its own.
pub fn choose(owner: isize, title: &str, kind: Kind) -> Option<PathBuf> {
    let (name, files) = kind.filter();
    ask(owner, title, |dialog| unsafe {
        dialog.SetFileTypes(&[COMDLG_FILTERSPEC { pszName: name, pszSpec: files }])
    })
    .ok()
}

/// Shows a dialog that `prepare` has made ready.
fn ask(
    owner: isize,
    title: &str,
    prepare: impl FnOnce(&IFileOpenDialog) -> Result<()>,
) -> Result<PathBuf> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetTitle(&HSTRING::from(title))?;
        prepare(&dialog)?;
        dialog.Show(Some(HWND(owner as *mut _)))?;
        let path = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let chosen = path.to_hstring().to_os_string();
        CoTaskMemFree(Some(path.0.cast()));
        Ok(chosen.into())
    }
}

/// Lets the person choose a folder in a dialog that begins at `start`, in front of the window
/// `owner`. Nothing happens if they cancel.
pub fn choose_folder(
    owner: isize,
    start: PathBuf,
    title: &'static str,
    done: impl FnOnce(PathBuf) + Send + 'static,
) {
    std::thread::spawn(move || {
        // Made now, so that the dialog can begin inside it.
        let _ = std::fs::create_dir_all(&start);
        let chosen = ask(owner, title, |dialog| unsafe {
            dialog.SetOptions(dialog.GetOptions()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)?;
            let from =
                SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(&*start), None);
            if let Ok(from) = from {
                dialog.SetFolder(&from)?;
            }
            Ok(())
        });
        if let Ok(chosen) = chosen {
            done(chosen);
        }
    });
}

/// Opens the folder of a file with the file marked.
pub fn show(file: &Path) {
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("explorer.exe")
        .raw_arg(format!("/select,\"{}\"", file.display()))
        .spawn();
}

/// Opens a folder, which is made if it is not there yet.
pub fn show_folder(folder: &Path) {
    let _ = std::fs::create_dir_all(folder);
    let _ = std::process::Command::new("explorer.exe").arg(folder).spawn();
}

/// Puts a file in the Recycle Bin, from which it can be restored.
pub fn recycle(file: &Path) -> Result<()> {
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
