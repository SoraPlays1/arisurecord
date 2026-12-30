//! The keys for everything people do often. Each of them can be changed.

use std::collections::BTreeMap;
use std::fmt::{self, Display};

use eframe::egui::{self, Event, Key, Modifiers};
use serde::{Deserialize, Serialize};

/// Something that a key can do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Action {
    Record,
    SaveReplay,
    ReplayBuffer,
    Mute,
    Effects,
    FullScreen,
    Card,
    Swap,
    Library,
    Settings,
    Play,
    Split,
    Remove,
    Undo,
    Redo,
}

impl Action {
    /// These work wherever the person is in the app.
    pub const EVERYWHERE: [Self; 10] = [
        Self::Record,
        Self::SaveReplay,
        Self::ReplayBuffer,
        Self::Mute,
        Self::Effects,
        Self::FullScreen,
        Self::Card,
        Self::Swap,
        Self::Library,
        Self::Settings,
    ];
    /// These only mean something while a clip is being edited.
    pub const EDITING: [Self; 5] = [Self::Play, Self::Split, Self::Remove, Self::Undo, Self::Redo];

    fn all() -> impl Iterator<Item = Self> {
        Self::EVERYWHERE.into_iter().chain(Self::EDITING)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Record => "Start or stop recording",
            Self::SaveReplay => "Save the replay",
            Self::ReplayBuffer => "Replay buffer on or off",
            Self::Mute => "Mute the game",
            Self::Effects => "Effects on or off",
            Self::FullScreen => "Full screen",
            Self::Card => "Capture card on or off",
            Self::Swap => "Swap the two pictures",
            Self::Library => "Open the library",
            Self::Settings => "Open the settings",
            Self::Play => "Play or pause",
            Self::Split => "Split the clip here",
            Self::Remove => "Delete what is selected",
            Self::Undo => "Undo",
            Self::Redo => "Redo",
        }
    }

    /// Whether it can also have a key that works while another program is in front.
    pub fn works_anywhere(self) -> bool {
        matches!(
            self,
            Self::Record
                | Self::SaveReplay
                | Self::ReplayBuffer
                | Self::Mute
                | Self::Card
                | Self::Swap
        )
    }

    /// What it is called in the settings file, which must never change.
    fn id(self) -> &'static str {
        match self {
            Self::Record => "record",
            Self::SaveReplay => "save replay",
            Self::ReplayBuffer => "replay buffer",
            Self::Mute => "mute",
            Self::Effects => "effects",
            Self::FullScreen => "full screen",
            Self::Card => "capture card",
            Self::Swap => "swap pictures",
            Self::Library => "library",
            Self::Settings => "settings",
            Self::Play => "play",
            Self::Split => "split",
            Self::Remove => "remove",
            Self::Undo => "undo",
            Self::Redo => "redo",
        }
    }
}

/// A key, together with the ones that are held down with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shortcut {
    pub key: Key,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

impl Shortcut {
    const fn plain(key: Key) -> Self {
        Self { key, ctrl: false, shift: false, alt: false }
    }

    const fn ctrl(key: Key) -> Self {
        Self { ctrl: true, ..Self::plain(key) }
    }

    const fn ctrl_shift(key: Key) -> Self {
        Self { shift: true, ..Self::ctrl(key) }
    }

    fn new(key: Key, held: Modifiers) -> Self {
        Self { key, ctrl: held.ctrl, shift: held.shift, alt: held.alt }
    }

    /// Reads what [`Display`] has written.
    fn read(text: &str) -> Option<Self> {
        let (held, key) = text.rsplit_once('+').unwrap_or(("", text));
        let mut shortcut = Self::plain(Key::from_name(key)?);
        for held in held.split('+').filter(|held| !held.is_empty()) {
            match held {
                "Ctrl" => shortcut.ctrl = true,
                "Shift" => shortcut.shift = true,
                "Alt" => shortcut.alt = true,
                _ => return None,
            }
        }
        Some(shortcut)
    }

    /// Whether other programs can do without it. Nobody could write an R any more if it always
    /// started a recording.
    pub fn is_free_anywhere(self) -> bool {
        self.ctrl || self.alt || self.windows_key().is_some_and(|key| (0x70..=0x87).contains(&key))
    }

    /// The number that Windows has for the key.
    pub fn windows_key(self) -> Option<u32> {
        let name = self.key.name();
        let after = |first: &str| name.strip_prefix(first)?.parse::<u32>().ok();
        Some(match self.key {
            Key::ArrowLeft => 0x25,
            Key::ArrowUp => 0x26,
            Key::ArrowRight => 0x27,
            Key::ArrowDown => 0x28,
            Key::Tab => 0x09,
            Key::Backspace => 0x08,
            Key::Enter => 0x0D,
            Key::Space => 0x20,
            Key::Insert => 0x2D,
            Key::Delete => 0x2E,
            Key::Home => 0x24,
            Key::End => 0x23,
            Key::PageUp => 0x21,
            Key::PageDown => 0x22,
            _ => match name.as_bytes() {
                [letter @ (b'A'..=b'Z' | b'0'..=b'9')] => u32::from(*letter),
                _ => after("F").filter(|number| (1..=24).contains(number))? + 0x6F,
            },
        })
    }
}

impl Display for Shortcut {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (held, name) in [(self.ctrl, "Ctrl+"), (self.shift, "Shift+"), (self.alt, "Alt+")] {
            f.write_str(if held { name } else { "" })?;
        }
        f.write_str(self.key.name())
    }
}

/// One key that can be chosen: for an action inside the app, or for the same action from anywhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Slot {
    pub action: Action,
    pub anywhere: bool,
}

impl Slot {
    pub const fn here(action: Action) -> Self {
        Self { action, anywhere: false }
    }

    pub const fn anywhere(action: Action) -> Self {
        Self { action, anywhere: true }
    }

    fn all() -> impl Iterator<Item = Self> {
        let anywhere = Action::all().filter(|action| action.works_anywhere()).map(Self::anywhere);
        Action::all().map(Self::here).chain(anywhere)
    }

    /// What it is until somebody changes it.
    fn usual(self) -> Option<Shortcut> {
        Some(match (self.action, self.anywhere) {
            (Action::Record, false) => Shortcut::plain(Key::R),
            (Action::SaveReplay, false) => Shortcut::plain(Key::C),
            (Action::Mute, false) => Shortcut::plain(Key::M),
            (Action::Effects, false) => Shortcut::plain(Key::E),
            (Action::FullScreen, false) => Shortcut::plain(Key::F11),
            (Action::Card, false) => Shortcut::plain(Key::G),
            (Action::Swap, false) => Shortcut::plain(Key::X),
            (Action::Library, false) => Shortcut::plain(Key::L),
            (Action::Settings, false) => Shortcut::plain(Key::O),
            (Action::Play, false) => Shortcut::plain(Key::Space),
            (Action::Split, false) => Shortcut::plain(Key::S),
            (Action::Remove, false) => Shortcut::plain(Key::Delete),
            (Action::Undo, false) => Shortcut::ctrl(Key::Z),
            (Action::Redo, false) => Shortcut::ctrl(Key::Y),
            (Action::Record, true) => Shortcut::ctrl_shift(Key::F9),
            (Action::SaveReplay, true) => Shortcut::ctrl_shift(Key::F10),
            _ => return None,
        })
    }

    fn id(self) -> String {
        format!("{}{}", self.action.id(), if self.anywhere { " anywhere" } else { "" })
    }
}

/// Which key does what.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(from = "Written", into = "Written")]
pub struct Keys {
    /// Only what differs from the usual keys. None means that there is no key.
    changed: BTreeMap<Slot, Option<Shortcut>>,
}

/// The keys as words. A word that this version does not know must not cost people their settings.
type Written = BTreeMap<String, String>;

impl From<Written> for Keys {
    fn from(written: Written) -> Self {
        let read = |slot: Slot| {
            let text = written.get(&slot.id())?;
            let shortcut = Shortcut::read(text);
            (shortcut.is_some() || text.is_empty()).then_some((slot, shortcut))
        };
        Self { changed: Slot::all().filter_map(read).collect() }
    }
}

impl From<Keys> for Written {
    fn from(keys: Keys) -> Self {
        let write = |shortcut: Option<Shortcut>| shortcut.map_or(String::new(), |s| s.to_string());
        keys.changed.into_iter().map(|(slot, shortcut)| (slot.id(), write(shortcut))).collect()
    }
}

impl Keys {
    pub fn get(&self, slot: Slot) -> Option<Shortcut> {
        self.changed.get(&slot).copied().unwrap_or_else(|| slot.usual())
    }

    /// Gives an action another key, or none. If the key did something else until now, it no longer
    /// does, and that is returned.
    pub fn set(&mut self, slot: Slot, shortcut: Option<Shortcut>) -> Option<Slot> {
        let taken = |keys: &Self| {
            let mut others = Slot::all().filter(|&other| other != slot);
            others.find(|&other| shortcut.is_some() && keys.get(other) == shortcut)
        };
        let before = taken(self);
        if let Some(other) = before {
            self.put(other, None);
        }
        self.put(slot, shortcut);
        before
    }

    fn put(&mut self, slot: Slot, shortcut: Option<Shortcut>) {
        if slot.usual() == shortcut {
            self.changed.remove(&slot);
        } else {
            self.changed.insert(slot, shortcut);
        }
    }

    pub fn are_usual(&self) -> bool {
        self.changed.is_empty()
    }

    /// The keys that have to work in every program.
    pub fn anywhere(&self) -> Vec<(Action, Shortcut)> {
        let slots = Slot::all().filter(|slot| slot.anywhere);
        slots.filter_map(|slot| Some((slot.action, self.get(slot)?))).collect()
    }

    /// What the person has just asked for with keys in the window.
    pub fn pressed(&self, ctx: &egui::Context, editing: bool) -> Vec<Action> {
        if ctx.egui_wants_keyboard_input() {
            // They are writing something.
            return Vec::new();
        }
        let actions = Action::all().filter(|a| editing || !Action::EDITING.contains(a));
        let actions: Vec<(Action, Shortcut)> =
            actions.filter_map(|action| Some((action, self.get(Slot::here(action))?))).collect();
        ctx.input(|input| {
            let pressed = input.events.iter().filter_map(shortcut);
            let action = |pressed| actions.iter().find(|(_, s)| *s == pressed).map(|(a, _)| *a);
            pressed.filter_map(action).collect()
        })
    }

    /// The key as a hint for a button that does the same.
    pub fn hint(&self, action: Action) -> String {
        self.get(Slot::here(action)).map_or(String::new(), |shortcut| shortcut.to_string())
    }

    /// `text` with the key after it.
    pub fn with_hint(&self, text: &str, action: Action) -> String {
        match self.get(Slot::here(action)) {
            Some(shortcut) => format!("{text} ({shortcut})"),
            None => text.into(),
        }
    }
}

/// The key that this event is about, if one was pressed.
fn shortcut(event: &Event) -> Option<Shortcut> {
    match event {
        Event::Key { key, pressed: true, repeat: false, modifiers, .. } => {
            Some(Shortcut::new(*key, *modifiers))
        }
        _ => None,
    }
}

/// What a person pressed who was asked for a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Shortcut(Shortcut),
    /// They changed their mind.
    Cancel,
    /// No key at all.
    Nothing,
}

/// Waits for a key. It is not used for anything else.
pub fn ask(ctx: &egui::Context) -> Option<Answer> {
    ctx.input_mut(|input| {
        let answer = input.events.iter().find_map(shortcut).map(|pressed| match pressed.key {
            Key::Escape => Answer::Cancel,
            Key::Backspace => Answer::Nothing,
            _ => Answer::Shortcut(pressed),
        });
        input.events.retain(|event| !matches!(event, Event::Key { .. } | Event::Text(_)));
        answer
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(keys: &Keys, key: Key, modifiers: Modifiers, editing: bool) -> Vec<Action> {
        let ctx = egui::Context::default();
        let event = Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
        let input = egui::RawInput { events: vec![event], ..Default::default() };
        let mut pressed = Vec::new();
        ctx.run_ui(input, |ui| pressed = keys.pressed(ui.ctx(), editing)).textures_delta.clear();
        pressed
    }

    #[test]
    fn keys_do_what_they_did_before() {
        let keys = Keys::default();
        let none = Modifiers::NONE;
        for (key, action) in [
            (Key::R, Action::Record),
            (Key::C, Action::SaveReplay),
            (Key::M, Action::Mute),
            (Key::E, Action::Effects),
            (Key::F11, Action::FullScreen),
            (Key::G, Action::Card),
            (Key::X, Action::Swap),
        ] {
            assert_eq!(press(&keys, key, none, false), [action]);
            assert_eq!(press(&keys, key, Modifiers::CTRL, false), []);
        }
        let anywhere = keys.anywhere().into_iter().map(|(a, s)| (a, s.to_string()));
        let expected = [(Action::Record, "Ctrl+Shift+F9"), (Action::SaveReplay, "Ctrl+Shift+F10")];
        assert!(anywhere.eq(expected.map(|(action, keys)| (action, keys.to_owned()))));
        // Keys for editing leave the rest of the app alone.
        assert_eq!(press(&keys, Key::S, none, false), []);
        assert_eq!(press(&keys, Key::S, none, true), [Action::Split]);
        assert_eq!(press(&keys, Key::Z, Modifiers::CTRL, true), [Action::Undo]);
    }

    #[test]
    fn a_key_does_only_one_thing() {
        let mut keys = Keys::default();
        let m = Shortcut::plain(Key::M);
        assert_eq!(keys.set(Slot::here(Action::Record), Some(m)), Some(Slot::here(Action::Mute)));
        assert_eq!(press(&keys, Key::M, Modifiers::NONE, false), [Action::Record]);
        assert_eq!(press(&keys, Key::R, Modifiers::NONE, false), []);
        assert_eq!(keys.get(Slot::here(Action::Mute)), None);
        assert_eq!(keys.with_hint("Mute", Action::Mute), "Mute");
        assert_eq!(keys.with_hint("Record", Action::Record), "Record (M)");
        // Two actions without a key do not take it from each other.
        assert_eq!(keys.set(Slot::here(Action::Effects), None), None);
        assert!(!keys.are_usual());
        // Going back by hand is the same as never having changed anything.
        for action in [Action::Record, Action::Mute, Action::Effects] {
            assert_eq!(keys.set(Slot::here(action), Slot::here(action).usual()), None);
        }
        assert!(keys.are_usual());
    }

    #[test]
    fn no_two_usual_keys_are_the_same() {
        let all: Vec<Shortcut> = Slot::all().filter_map(Slot::usual).collect();
        for (i, one) in all.iter().enumerate() {
            assert!(!all[..i].contains(one), "{one}");
        }
    }

    #[test]
    fn keys_are_remembered() {
        let mut keys = Keys::default();
        keys.set(Slot::here(Action::Mute), None);
        keys.set(Slot::anywhere(Action::Record), Some(Shortcut::plain(Key::F9)));
        let alt = Shortcut { alt: true, ..Shortcut::ctrl_shift(Key::Num1) };
        keys.set(Slot::anywhere(Action::ReplayBuffer), Some(alt));
        let written = Written::from(keys.clone());
        assert_eq!(written["mute"], "");
        assert_eq!(written["record anywhere"], "F9");
        assert_eq!(written["replay buffer anywhere"], "Ctrl+Shift+Alt+1");
        assert_eq!(Keys::from(written.clone()), keys);
        // From a newer version, or written by hand.
        let mut strange = written;
        strange.insert("dance".into(), "D".into());
        strange.insert("effects".into(), "Hyper+Q".into());
        assert_eq!(Keys::from(strange), keys);
        for key in Key::ALL {
            let shortcut = Shortcut::ctrl(*key);
            assert_eq!(Shortcut::read(&shortcut.to_string()), Some(shortcut));
        }
    }

    #[test]
    fn windows_knows_the_keys() {
        let number = |key| Shortcut::plain(key).windows_key();
        assert_eq!(number(Key::A), Some(0x41));
        assert_eq!(number(Key::Num0), Some(0x30));
        assert_eq!(number(Key::F1), Some(0x70));
        assert_eq!(number(Key::F24), Some(0x87));
        assert_eq!(number(Key::F25), None);
        assert_eq!(number(Key::Delete), Some(0x2E));
        assert!(!Shortcut::plain(Key::R).is_free_anywhere());
        assert!(Shortcut::plain(Key::F8).is_free_anywhere());
        assert!(Shortcut::ctrl(Key::R).is_free_anywhere());
        assert!(!Shortcut { shift: true, ..Shortcut::plain(Key::R) }.is_free_anywhere());
    }

    #[test]
    fn asking_for_a_key_uses_it_up() {
        let answer = |key| {
            let ctx = egui::Context::default();
            let modifiers = Modifiers::NONE;
            let event =
                Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
            let input = egui::RawInput { events: vec![event], ..Default::default() };
            let mut answer = None;
            ctx.run_ui(input, |ui| {
                answer = ask(ui.ctx());
                assert_eq!(Keys::default().pressed(ui.ctx(), true), []);
            })
            .textures_delta
            .clear();
            answer
        };
        assert_eq!(answer(Key::R), Some(Answer::Shortcut(Shortcut::plain(Key::R))));
        assert_eq!(answer(Key::Escape), Some(Answer::Cancel));
        assert_eq!(answer(Key::Backspace), Some(Answer::Nothing));
    }
}
