//! The clips that are in the folders of the app.

use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};

/// How often the folders are looked through.
const LOOK_EVERY: Duration = Duration::from_secs(2);
/// A file may only be touched this long after the app has begun to write it, unless it is known to be
/// finished.
const WRITING: Duration = Duration::from_secs(4);

#[derive(Clone, Debug, PartialEq)]
pub struct Clip {
    pub path: PathBuf,
    pub bytes: u64,
    /// When it was saved.
    pub saved: SystemTime,
    begun: SystemTime,
}

#[derive(Default)]
pub struct Shelf {
    clips: Vec<Clip>,
    coming: Arc<Mutex<Option<Vec<Clip>>>>,
    looked: Option<Instant>,
    /// Clips of which the app has said that they are finished.
    finished: HashSet<PathBuf>,
}

impl Shelf {
    /// Looks from time to time what there is. `recording` is how long a recording has been going on.
    /// Returns the clips that have changed or gone. `wake` is called when there is something new.
    pub fn refresh(
        &mut self,
        folders: impl FnOnce() -> Vec<PathBuf>,
        recording: Option<Duration>,
        wake: impl FnOnce() + Send + 'static,
    ) -> Vec<PathBuf> {
        if self.looked.is_none_or(|looked| looked.elapsed() > LOOK_EVERY) {
            self.looked = Some(Instant::now());
            let (folders, coming) = (folders(), self.coming.clone());
            thread::spawn(move || {
                *coming.lock().unwrap() = Some(look(&folders));
                wake();
            });
        }
        let Some(mut clips) = self.coming.lock().unwrap().take() else { return Vec::new() };
        let writing = SystemTime::now() - recording.unwrap_or_default() - WRITING;
        clips.retain(|clip| clip.begun < writing || self.finished.contains(&clip.path));
        let changed = self.clips.iter().filter(|clip| !clips.contains(clip));
        let changed = changed.map(|clip| clip.path.clone()).collect();
        self.clips = clips;
        changed
    }

    /// Looks again at once, because something has changed.
    pub fn look_again(&mut self) {
        self.looked = None;
    }

    /// Shows a clip from now on that the app has just finished.
    pub fn finished(&mut self, clip: PathBuf) {
        self.finished.insert(clip);
        self.look_again();
    }

    /// Whether the folders have been looked through at all.
    pub fn is_ready(&self) -> bool {
        self.looked.is_some_and(|looked| looked.elapsed() > LOOK_EVERY / 4)
            || !self.clips.is_empty()
    }

    /// The newest ones come first.
    pub fn clips(&self) -> &[Clip] {
        &self.clips
    }
}

fn look(folders: &[PathBuf]) -> Vec<Clip> {
    let mut clips = Vec::new();
    for file in folders.iter().filter_map(|folder| fs::read_dir(folder).ok()).flatten().flatten() {
        let path = file.path();
        let kind = path.extension().unwrap_or_default().to_ascii_lowercase();
        if !["mp4", "mkv", "mov"].iter().any(|known| kind == *known) {
            continue;
        }
        let Ok(facts) = file.metadata() else { continue };
        let Ok(saved) = facts.modified() else { continue };
        if facts.is_file() {
            let begun = facts.created().unwrap_or(saved);
            clips.push(Clip { path, bytes: facts.len(), saved, begun });
        }
    }
    clips.sort_by(|a, b| b.saved.cmp(&a.saved).then_with(|| a.path.cmp(&b.path)));
    clips
}

/// When something was, as people say it.
pub fn day_text(time: SystemTime) -> String {
    let Some(at) = local(time) else { return String::new() };
    let day = |t: &SYSTEMTIME| (t.wYear, t.wMonth, t.wDay);
    let clock = format!("{:02}:{:02}", at.wHour, at.wMinute);
    let now = unsafe { GetLocalTime() };
    let yesterday = local(SystemTime::now() - Duration::from_secs(24 * 3600));
    if day(&at) == day(&now) {
        return format!("Today {clock}");
    }
    if yesterday.is_some_and(|yesterday| day(&at) == day(&yesterday)) {
        return format!("Yesterday {clock}");
    }
    const MONTHS: [&str; 12] =
        ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let month = MONTHS.get(usize::from(at.wMonth).wrapping_sub(1)).copied().unwrap_or_default();
    format!("{} {month} {} {clock}", at.wDay, at.wYear)
}

/// The time on the clock of this PC.
fn local(time: SystemTime) -> Option<SYSTEMTIME> {
    // Windows counts from the year 1601.
    const BEFORE_1970: u64 = 11_644_473_600;
    let since = time.duration_since(SystemTime::UNIX_EPOCH).ok()?;
    let count = (since + Duration::from_secs(BEFORE_1970)).as_nanos() as u64 / 100;
    let time = FILETIME { dwLowDateTime: count as u32, dwHighDateTime: (count >> 32) as u32 };
    let (mut world, mut here) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        FileTimeToSystemTime(&time, &mut world).ok()?;
        SystemTimeToTzSpecificLocalTime(None, &world, &mut here).ok()?;
    }
    Some(here)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::footage::tests::Folder;

    fn refresh(shelf: &mut Shelf, folder: &Folder, recording: Option<Duration>) -> Vec<PathBuf> {
        shelf.look_again();
        let (send, done) = std::sync::mpsc::channel();
        let folders = || vec![folder.0.clone(), folder.0.join("not there")];
        let mut changed = shelf.refresh(folders, recording, move || send.send(()).unwrap());
        done.recv_timeout(Duration::from_secs(5)).unwrap();
        changed.extend(shelf.refresh(Vec::new, recording, || ()));
        changed
    }

    fn names(shelf: &Shelf) -> Vec<String> {
        let name = |clip: &Clip| clip.path.file_name().unwrap().to_string_lossy().into_owned();
        shelf.clips().iter().map(name).collect()
    }

    #[test]
    fn a_clip_that_is_being_written_is_left_alone() {
        let folder = Folder::new("shelf");
        let write = |name: &str| fs::write(folder.0.join(name), name).unwrap();
        ["a.mp4", "b.MKV", "c.txt", "d.unfinished"].iter().for_each(|name| write(name));
        let mut shelf = Shelf::default();
        refresh(&mut shelf, &folder, None);
        assert_eq!(names(&shelf), [""; 0], "they could still be written");
        shelf.finished(folder.0.join("a.mp4"));
        refresh(&mut shelf, &folder, Some(Duration::from_secs(60)));
        assert_eq!(names(&shelf), ["a.mp4"]);
        // Everything that is older.
        let old = SystemTime::now() - Duration::from_secs(60);
        for name in ["a.mp4", "b.MKV"] {
            let file = fs::File::options().write(true).open(folder.0.join(name)).unwrap();
            use std::os::windows::fs::FileTimesExt;
            let times = fs::FileTimes::new().set_created(old);
            file.set_times(times).unwrap();
        }
        refresh(&mut shelf, &folder, None);
        assert_eq!(names(&shelf).len(), 2);
        let changed = refresh(&mut shelf, &folder, Some(Duration::from_secs(90)));
        assert_eq!((names(&shelf), changed), (vec!["a.mp4".into()], vec![folder.0.join("b.MKV")]));
        assert_eq!(shelf.clips()[0].bytes, 5);
        fs::remove_file(folder.0.join("a.mp4")).unwrap();
        assert_eq!(refresh(&mut shelf, &folder, None), [folder.0.join("a.mp4")]);
    }

    #[test]
    fn days_are_easy_to_read() {
        let ago = |hours: u64| day_text(SystemTime::now() - Duration::from_secs(hours * 3600));
        assert!(ago(0).starts_with("Today "));
        assert!(ago(24).starts_with("Yesterday "));
        let old = day_text(SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000));
        assert!(old.contains(" Nov 2023 "), "{old}");
    }
}
