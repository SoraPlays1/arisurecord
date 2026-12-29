//! Small pictures of clips, and how long those are. All of it is read on another thread, because a
//! clip can take a moment to open.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};

use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};

use crate::clock::SECOND;
use crate::encoder::MediaFoundation;
use crate::footage::{self, Facts, PictureReader, shrink};

/// More pictures than anyone sees at once. The ones that were not needed for longest go first.
const MOST: usize = 500;
/// So many clips stay open while there is something to read.
const OPEN: usize = 3;

/// Which picture: of which clip, from when, and how wide it is at most.
type Key = (PathBuf, i64, usize);

pub struct Thumbnails {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
    /// None in place of the picture means that there is none to be had.
    pictures: HashMap<Key, (u64, Option<TextureHandle>)>,
    facts: HashMap<PathBuf, Option<Facts>>,
    /// What was asked for since the last turn, and is not there yet.
    missing: Vec<Wish>,
    turn: u64,
}

struct Shared {
    wishes: Mutex<Wishes>,
    changed: Condvar,
    done: Mutex<Vec<Done>>,
    wake: Box<dyn Fn() + Send + Sync>,
}

#[derive(Default)]
struct Wishes {
    open: Vec<Wish>,
    quit: bool,
}

#[derive(Clone, Debug, PartialEq)]
enum Wish {
    Facts(PathBuf),
    Picture(Key),
}

enum Done {
    Facts(PathBuf, Option<Facts>),
    Picture(Key, Option<ColorImage>),
}

impl Thumbnails {
    /// `wake` is called whenever something new is there.
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Self {
        let shared = Arc::new(Shared {
            wishes: Mutex::default(),
            changed: Condvar::new(),
            done: Mutex::default(),
            wake: Box::new(wake),
        });
        let work = shared.clone();
        let thread = thread::spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            let _media = MediaFoundation::start();
            read(&work);
        });
        Self {
            shared,
            thread: Some(thread),
            pictures: HashMap::new(),
            facts: HashMap::new(),
            missing: Vec::new(),
            turn: 0,
        }
    }

    /// Has to be called before each drawing. Only what was asked for during the last one is read.
    pub fn refresh(&mut self, ctx: &egui::Context) {
        self.turn += 1;
        for done in std::mem::take(&mut *self.shared.done.lock().unwrap()) {
            match done {
                Done::Facts(file, facts) => {
                    self.facts.insert(file, facts);
                }
                Done::Picture(key, picture) => {
                    let load = |picture| ctx.load_texture("clip", picture, TextureOptions::LINEAR);
                    self.pictures.insert(key, (self.turn, picture.map(load)));
                }
            }
        }
        if self.pictures.len() > MOST {
            let mut turns: Vec<u64> = self.pictures.values().map(|(turn, _)| *turn).collect();
            turns.sort_unstable();
            let oldest = turns[turns.len() - MOST];
            self.pictures.retain(|_, (turn, _)| *turn >= oldest);
        }
        let mut missing = std::mem::take(&mut self.missing);
        // Lengths come first, because nothing can be done with a clip without them.
        missing.sort_by_key(|wish| matches!(wish, Wish::Picture(_)));
        let mut wishes = self.shared.wishes.lock().unwrap();
        if wishes.open != missing {
            wishes.open = missing;
            self.shared.changed.notify_all();
        }
    }

    /// The picture that `file` shows at `time`, or nothing as long as it is not there.
    pub fn picture(&mut self, file: &Path, time: i64, width: usize) -> Option<&TextureHandle> {
        let key = (file.to_path_buf(), time, width);
        if !self.pictures.contains_key(&key) {
            self.wish(Wish::Picture(key));
            return None;
        }
        let (turn, picture) = self.pictures.get_mut(&key)?;
        *turn = self.turn;
        picture.as_ref()
    }

    /// What there is to know about a file. The outer nothing means that it is not known yet, and the
    /// inner one that the file cannot be read.
    pub fn facts(&mut self, file: &Path) -> Option<Option<Facts>> {
        let facts = self.facts.get(file).copied();
        if facts.is_none() {
            self.wish(Wish::Facts(file.into()));
        }
        facts
    }

    fn wish(&mut self, wish: Wish) {
        if !self.missing.contains(&wish) {
            self.missing.push(wish);
        }
    }

    /// Whether something that was asked for is not there yet.
    pub fn is_waiting(&self) -> bool {
        !self.missing.is_empty()
    }

    /// Reads everything about a file again, because it has changed.
    pub fn forget(&mut self, file: &Path) {
        self.facts.remove(file);
        self.pictures.retain(|(known, _, _), _| known != file);
    }
}

impl Drop for Thumbnails {
    fn drop(&mut self) {
        self.shared.wishes.lock().unwrap().quit = true;
        self.shared.changed.notify_all();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Fulfils one wish after the other.
fn read(shared: &Shared) {
    let mut open: Vec<(PathBuf, PictureReader)> = Vec::new();
    loop {
        let mut wishes = shared.wishes.lock().unwrap();
        while wishes.open.is_empty() && !wishes.quit {
            // An open clip could not be deleted.
            open.clear();
            wishes = shared.changed.wait(wishes).unwrap();
        }
        if wishes.quit {
            return;
        }
        let wish = wishes.open.remove(0);
        drop(wishes);
        let done = match wish {
            Wish::Facts(file) => {
                let facts = footage::facts(&file).ok().filter(|facts| facts.length > 0);
                Done::Facts(file, facts)
            }
            Wish::Picture(key) => {
                let picture = picture(&mut open, &key);
                Done::Picture(key, picture)
            }
        };
        shared.done.lock().unwrap().push(done);
        (shared.wake)();
    }
}

fn picture(open: &mut Vec<(PathBuf, PictureReader)>, key: &Key) -> Option<ColorImage> {
    let (file, time, width) = key;
    let at = open.iter().position(|(known, _)| known == file);
    let mut clip = match at {
        Some(at) => open.remove(at),
        None => (file.clone(), PictureReader::open(file).ok()?),
    };
    // Between those that stand alone, a picture takes much longer.
    let found = if time % (2 * SECOND) == 0 {
        clip.1.go_near(*time)
    } else {
        clip.1.go_to(*time).map(drop)
    };
    let picture = found.ok().and_then(|()| clip.1.picture());
    open.insert(0, clip);
    open.truncate(OPEN);
    picture.map(|picture| shrink(&picture, *width))
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::clips::VideoType;
    use crate::footage::tests::{Folder, SIZE, clip};

    #[test]
    fn pictures_come_when_they_are_asked_for() {
        let _media = MediaFoundation::start().unwrap();
        let folder = Folder::new("thumbnails");
        let (path, broken) = (folder.0.join("a.mkv"), folder.0.join("b.mp4"));
        clip(&path, VideoType::Mkv, 3, SIZE);
        std::fs::write(&broken, b"not a clip").unwrap();
        let ctx = egui::Context::default();
        let mut thumbnails = Thumbnails::new(|| ());
        let start = Instant::now();
        loop {
            thumbnails.refresh(&ctx);
            let facts = thumbnails.facts(&path);
            let none = thumbnails.facts(&broken);
            let _ = thumbnails.picture(&broken, 0, 160);
            let sizes: Vec<_> = [0, SECOND, 2 * SECOND]
                .into_iter()
                .filter_map(|time| Some(thumbnails.picture(&path, time, 160)?.resolution()))
                .collect();
            if sizes.len() == 3 {
                assert_eq!(sizes, [[160, 90]; 3]);
                let facts = facts.unwrap().unwrap();
                assert_eq!((facts.size, facts.has_sound), (Some(SIZE), true));
                assert!((facts.length - 3 * SECOND).abs() < SECOND / 25);
                assert_eq!(none, Some(None));
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(10), "they never came");
            thread::sleep(Duration::from_millis(5));
        }
        // When nothing is missing, nothing is open.
        thumbnails.refresh(&ctx);
        thumbnails.refresh(&ctx);
        thread::sleep(Duration::from_millis(100));
        std::fs::remove_file(&path).unwrap();
        thumbnails.forget(&path);
        assert_eq!(thumbnails.facts(&path), None);
    }
}
