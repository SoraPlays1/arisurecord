//! What the window shows: the capture card, a whole screen, or a window of another program.

use serde::{Deserialize, Serialize};

use crate::capture::{self, Subject, Window};
use crate::programs;

/// What the person wants to see.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Exhibit {
    #[default]
    Card,
    /// A whole screen, by the name Windows gives it.
    Screen(String),
    /// A window, by the file of its program and its title when it was chosen. Both are needed to find
    /// it again after it was closed, or after this app was.
    Window { file: String, window: Window },
}

impl Exhibit {
    /// None if the window has closed in the meantime.
    pub fn window(window: Window) -> Option<Self> {
        Some(Self::Window { file: programs::file_of(window.process())?, window })
    }

    /// What to call it.
    pub fn name(&self) -> String {
        match self {
            Self::Card => "Capture card".into(),
            Self::Screen(device) => {
                let screen = capture::screens().into_iter().find(|screen| screen.device == *device);
                screen.map_or("Screen".into(), |screen| screen.name)
            }
            Self::Window { file, .. } => programs::name(file),
        }
    }

    /// What has to be captured now, if it is there.
    pub fn find(&self) -> Option<Subject> {
        match self {
            Self::Card => None,
            Self::Screen(device) => {
                let there = capture::screens().iter().any(|screen| screen.device == *device);
                there.then(|| Subject::Screen(device.clone()))
            }
            Self::Window { file, window } => {
                let files = programs::files();
                let of_program = capture::windows()
                    .into_iter()
                    .filter(|open| files.get(&open.process()) == Some(file))
                    .collect();
                best_match(window, of_program).map(Subject::Window)
            }
        }
    }
}

/// The window itself, or one with the same title, or else the one that was used last.
fn best_match(wanted: &Window, open: Vec<Window>) -> Option<Window> {
    let same = |same: &dyn Fn(&Window) -> bool| open.iter().find(|window| same(window)).cloned();
    same(&|window| window.handle == wanted.handle)
        .or_else(|| same(&|window| window.title == wanted.title))
        .or_else(|| same(&|_| true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_are_found_again() {
        let window = |handle, title: &str| Window { handle, title: title.into() };
        let wanted = window(5, "Game");
        let open = || vec![window(8, "Launcher"), window(9, "Game"), window(5, "Game 2")];
        // Titles change all the time, so the window itself comes first.
        assert_eq!(best_match(&wanted, open()).unwrap().handle, 5);
        assert_eq!(best_match(&window(1, "Game"), open()).unwrap().handle, 9);
        assert_eq!(best_match(&window(1, "Other"), open()).unwrap().handle, 8);
        assert_eq!(best_match(&wanted, Vec::new()), None);
    }

    #[test]
    fn screens_and_missing_things_are_told_apart() {
        assert_eq!(Exhibit::Card.find(), None);
        let main = capture::screens().remove(0);
        let shown = Exhibit::Screen(main.device.clone());
        assert_eq!(shown.find(), Some(Subject::Screen(main.device)));
        assert_eq!(shown.name(), main.name);
        assert_eq!(Exhibit::Screen("gone".into()).find(), None);
    }
}
