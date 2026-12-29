//! Brings along what people had under the app's earlier name.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// What the app was called up to version 0.10.
pub const OLD_NAME: &str = "Arisuviewer";

/// Copies the settings, layouts and pictures of the old app the first time the new one is opened.
/// The old ones stay, because the old app may still be there.
pub fn bring_settings() {
    if let Some(folder) = eframe::storage_dir(crate::NAME) {
        // Windows keeps the settings in a folder called data, next to the pictures.
        let (Some(new), Some(old)) = (folder.parent(), old_folder(&folder)) else { return };
        let _ = bring(&old, new);
    }
}

fn old_folder(settings: &Path) -> Option<PathBuf> {
    Some(settings.parent()?.with_file_name(OLD_NAME))
}

fn bring(old: &Path, new: &Path) -> io::Result<()> {
    if new.exists() || !old.is_dir() {
        return Ok(());
    }
    // Under another name first. Otherwise half of it would look finished if the PC was switched off.
    let unfinished = new.with_extension("unfinished");
    let _ = fs::remove_dir_all(&unfinished);
    copy(old, &unfinished)?;
    fs::rename(unfinished, new)
}

fn copy(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for file in fs::read_dir(from)? {
        let file = file?;
        let to = to.join(file.file_name());
        if file.path().is_dir() {
            copy(&file.path(), &to)?;
        } else {
            fs::copy(file.path(), &to)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_and_pictures_come_along_once() {
        let folder = std::env::temp_dir().join(format!("arisurecord-old-{}", std::process::id()));
        let (old, new) = (folder.join("Old"), folder.join("New"));
        // Somebody who never had the old app.
        bring(&old, &new).unwrap();
        assert!(!new.exists());
        fs::create_dir_all(old.join("data")).unwrap();
        fs::create_dir_all(old.join("pictures")).unwrap();
        fs::write(old.join("data/app.ron"), "settings").unwrap();
        fs::write(old.join("pictures/a.png"), "picture").unwrap();
        bring(&old, &new).unwrap();
        assert_eq!(fs::read(new.join("data/app.ron")).unwrap(), b"settings");
        assert_eq!(fs::read(new.join("pictures/a.png")).unwrap(), b"picture");
        assert!(old.join("data/app.ron").exists());
        // From now on the new ones count.
        fs::write(old.join("data/app.ron"), "older").unwrap();
        bring(&old, &new).unwrap();
        assert_eq!(fs::read(new.join("data/app.ron")).unwrap(), b"settings");
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 2);
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn the_old_folder_is_next_to_the_new_one() {
        let settings = Path::new("C:/Users/a/AppData/Roaming/Arisurecord/data");
        let old = old_folder(settings).unwrap();
        assert_eq!(old, Path::new("C:/Users/a/AppData/Roaming/Arisuviewer"));
    }
}
