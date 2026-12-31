//! What the window shows: the capture card, a whole screen, or a window of another program.

use serde::{Deserialize, Serialize};

use crate::capture::{self, Subject, Window};
use crate::programs;

/// What the person wants to see.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Exhibit {
    #[default]
    Card,
    /// Only what lies on top, while the card is off.
    Nothing,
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
            Self::Nothing => "Nothing".into(),
            Self::Screen(device) => {
                let screen = capture::screens().into_iter().find(|screen| screen.device == *device);
                screen.map_or("Screen".into(), |screen| screen.name)
            }
            Self::Window { file, .. } => programs::name(file),
        }
    }

    /// Whether this is the same as `other`. A window has another title all the time, so `captured`,
    /// which is what was found for this, decides.
    pub fn is(&self, other: &Self, captured: Option<&Subject>) -> bool {
        match (self, other, captured) {
            (
                Self::Window { .. },
                Self::Window { window: other, .. },
                Some(Subject::Window(window)),
            ) => window.handle == other.handle,
            _ => self == other,
        }
    }

    /// What has to be captured now, if it is there.
    pub fn find(&self) -> Option<Subject> {
        match self {
            Self::Card | Self::Nothing => None,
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
    fn a_window_stays_the_same_with_another_title() {
        let window = |handle, title: &str| Window { handle, title: title.into() };
        let shown = |window| Exhibit::Window { file: "browser.exe".into(), window };
        let saved = shown(window(0, "News"));
        let found = Subject::Window(window(5, "News"));
        assert!(saved.is(&shown(window(5, "Weather")), Some(&found)));
        assert!(!saved.is(&shown(window(6, "News")), Some(&found)));
        assert!(!saved.is(&Exhibit::Card, Some(&found)));
        assert!(Exhibit::Card.is(&Exhibit::Card, None));
        assert!(!Exhibit::Screen("1".into()).is(&Exhibit::Screen("2".into()), None));
    }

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
