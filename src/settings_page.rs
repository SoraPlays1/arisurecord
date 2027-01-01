//! The settings: what clips show, what kind of files they become and where they go, the replay
//! buffer, the magic words, the keys, and the colours.

use eframe::egui::{
    self, Align, Button, Color32, Id, Key, Layout, Rect, RichText, Sense, TextEdit, UiBuilder, vec2,
};

use crate::clip_menu::{self, length_text};
use crate::clips::{Clips, Quality, VideoType};
use crate::colors::{Kind, Palette, Theme};
use crate::hotkeys::Hotkeys;
use crate::keys::{self, Action, Answer, Keys, Slot};
use crate::layout_menu::note;
use crate::magic_words::{self, Deed, Listening, Trial};
use crate::microphone;
use crate::mixer;
use crate::speech::{self, Care, spoken};
use crate::theme::{self, Suit};

const TABS: [(Suit, &str); 5] = [
    (Suit::Heart, "Clips"),
    (Suit::Diamond, "Replay"),
    (Suit::Heart, "Voice"),
    (Suit::Spade, "Keys"),
    (Suit::Club, "Theme"),
];
const VOICE: usize = 2;
const KEYS: usize = 3;
/// How wide and high the card is if there is room.
const SIZE: egui::Vec2 = vec2(640.0, 520.0);

#[derive(Default)]
pub struct SettingsPage {
    pub is_open: bool,
    tab: usize,
    /// The key that the person is choosing now.
    asking: Option<Slot>,
    /// What came of the last key they chose.
    told: Option<String>,
    /// Whether the person is writing something.
    writing: bool,
    /// The person's own colours, before they started again with others.
    replaced: Option<Palette>,
}

/// Something the page cannot do by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    ChooseFolder,
    ShowFolder,
    ChooseReplayFolder,
    ShowReplayFolder,
}

/// Everything that can be changed here.
pub struct Settings<'a> {
    pub clips: &'a mut Clips,
    pub magic_words: &'a mut magic_words::Settings,
    pub keys: &'a mut Keys,
    pub theme: &'a mut Theme,
}

pub struct Around<'a> {
    pub hotkeys: &'a Hotkeys,
    /// The size of the video, which decides how large files are.
    pub size: (u32, u32),
    /// What clips can show now, and whether one is being recorded.
    pub choices: &'a clip_menu::Choices,
    pub listening: Listening<'a>,
}

impl SettingsPage {
    /// Whether the next key is meant for this page, and so must not do anything else.
    pub fn is_asking(&self) -> bool {
        self.asking.is_some()
    }

    /// Whether the person is trying their magic words out.
    pub fn is_trying_words(&self) -> bool {
        self.is_open && self.tab == VOICE
    }

    pub fn toggle(&mut self) {
        *self = Self { is_open: !self.is_open, tab: self.tab, ..Self::default() };
    }

    /// Shows the page over everything else in the window.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        mut settings: Settings,
        around: &Around,
    ) -> Option<Request> {
        if !self.is_open {
            return None;
        }
        // Esc or a click next to it closes only the menu that was opened last.
        let has_menu = egui::Popup::is_any_open(ctx);
        if let Some(slot) = self.asking
            && let Some(answer) = keys::ask(ctx)
        {
            self.asking = None;
            self.told = answered(settings.keys, slot, answer);
        } else if !self.is_asking()
            && !has_menu
            && !self.writing
            && ctx.input(|input| input.key_pressed(Key::Escape))
        {
            self.toggle();
            return None;
        }
        let window = ctx.viewport_rect();
        let mut request = None;
        egui::Area::new(Id::unique("settings"))
            .fixed_pos(window.min)
            .constrain(false)
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                let around_card = ui.allocate_rect(window, Sense::click_and_drag());
                ui.painter().rect_filled(window, 0.0, theme::colors(ctx).shade);
                let size = SIZE.min(window.size() - vec2(24.0, 24.0));
                let card = Rect::from_center_size(window.center(), size);
                let clicked = around_card.clicked()
                    && !has_menu
                    && around_card.interact_pointer_pos().is_some_and(|at| !card.contains(at));
                let mut tab = self.tab;
                theme::stack(ui, card, &TABS, &mut tab, |ui, tab| {
                    request = self.contents(ui, tab, &mut settings, around);
                });
                if tab != self.tab {
                    (self.tab, self.asking, self.told) = (tab, None, None);
                    self.writing = false;
                }
                if clicked {
                    self.toggle();
                }
            });
        request
    }

    fn contents(
        &mut self,
        ui: &mut egui::Ui,
        tab: usize,
        settings: &mut Settings,
        around: &Around,
    ) -> Option<Request> {
        let Settings { clips, magic_words, keys, theme } = settings;
        let area = ui.max_rect().with_max_y(ui.max_rect().bottom() - 12.0);
        let bottom = area.with_min_y(area.bottom() - 28.0);
        ui.scope_builder(UiBuilder::new().max_rect(bottom), |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add(Button::new("Done").min_size(vec2(90.0, 26.0))).clicked() {
                    self.toggle();
                }
                if tab == KEYS && !keys.are_usual() {
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        if ui.button("Reset all keys").clicked() {
                            **keys = Keys::default();
                            (self.asking, self.told) = (None, None);
                        }
                    });
                }
            });
        });
        let main = area.with_max_y(bottom.top() - 6.0).shrink2(vec2(6.0, 0.0));
        ui.scope_builder(UiBuilder::new().max_rect(main), |ui| {
            egui::ScrollArea::vertical()
                .id_salt(tab)
                .auto_shrink(false)
                .show(ui, |ui| match tab {
                    0 => clips_tab(ui, clips, around),
                    1 => replay_tab(ui, clips, magic_words, keys, around),
                    VOICE => {
                        self.writing = voice_tab(ui, magic_words, clips, around);
                        None
                    }
                    KEYS => {
                        self.keys_tab(ui, keys, around.hotkeys);
                        None
                    }
                    _ => {
                        theme_tab(ui, theme, &mut self.replaced);
                        None
                    }
                })
                .inner
        })
        .inner
    }

    fn keys_tab(&mut self, ui: &mut egui::Ui, keys: &Keys, hotkeys: &Hotkeys) {
        ui.add_space(4.0);
        let help = match &self.told {
            Some(told) => told,
            None if self.is_asking() => {
                "Press the new key now. Esc leaves it as it is, and Backspace takes the key away."
            }
            None => "Click a key to change it.",
        };
        note(ui, help, self.told.is_some());
        let column = ((ui.available_width() - 200.0) / 2.0 - 12.0).clamp(110.0, 190.0);
        for (title, actions) in
            [("Keys", &Action::EVERYWHERE[..]), ("While editing a clip", &Action::EDITING[..])]
        {
            theme::heading(ui, title);
            egui::Grid::new(title).num_columns(3).min_col_width(column).show(ui, |ui| {
                if title == "Keys" {
                    ui.label("");
                    note(ui, "In this window", false);
                    note(ui, "In every program", false);
                    ui.end_row();
                }
                for &action in actions {
                    ui.label(action.name());
                    self.key(ui, keys, Slot::here(action), column, false);
                    if action.works_anywhere() {
                        let taken = hotkeys.is_taken(action) && !self.is_asking();
                        self.key(ui, keys, Slot::anywhere(action), column, taken);
                    }
                    ui.end_row();
                }
            });
        }
    }

    fn key(&mut self, ui: &mut egui::Ui, keys: &Keys, slot: Slot, width: f32, taken: bool) {
        let asked = self.asking == Some(slot);
        let text = match keys.get(slot) {
            _ if asked => "Press a key…".into(),
            Some(shortcut) => shortcut.to_string(),
            None => "None".into(),
        };
        let mut text = RichText::new(text);
        let inks = theme::colors(ui.ctx()).on_button;
        if keys.get(slot).is_none() && !asked {
            text = text.color(inks.faint);
        } else if taken {
            text = text.color(inks.warning);
        }
        let mut button = Button::new(text).min_size(vec2(width, 24.0));
        if asked {
            button = button.selected(true);
        }
        let mut button = ui.add(button);
        if taken {
            let help = "Another program uses this key, so it does nothing here. Choose another.";
            button = button.on_hover_text(help);
        }
        if button.clicked() {
            self.asking = (!asked).then_some(slot);
            self.told = None;
        }
    }
}

/// Changes a key as the person has answered. Returns what they should know about it.
fn answered(keys: &mut Keys, slot: Slot, answer: Answer) -> Option<String> {
    let shortcut = match answer {
        Answer::Cancel => return None,
        Answer::Nothing => None,
        Answer::Shortcut(shortcut) => Some(shortcut),
    };
    if let Some(shortcut) = shortcut.filter(|_| slot.anywhere) {
        if shortcut.windows_key().is_none() {
            return Some(format!("{shortcut} can't be used in every program. Try another key."));
        }
        if !shortcut.is_free_anywhere() {
            return Some(format!(
                "If {shortcut} worked in every program, you could not type it any more. Hold Ctrl \
                 or Alt with it, or use one of the F keys."
            ));
        }
    }
    let other = keys.set(slot, shortcut)?;
    Some(format!(
        "{} did “{}” before, which has no key now.",
        shortcut.map_or(String::new(), |shortcut| shortcut.to_string()),
        other.action.name(),
    ))
}

fn clips_tab(ui: &mut egui::Ui, clips: &mut Clips, around: &Around) -> Option<Request> {
    ui.add_space(4.0);
    theme::heading(ui, "What clips show");
    clip_menu::row(ui, &mut clips.subject, around.choices);

    ui.add_enabled_ui(!around.choices.recording, |ui| {
        theme::heading(ui, "Video type");
        ui.horizontal(|ui| {
            for video_type in VideoType::ALL {
                theme::choose(ui, &mut clips.video_type, video_type, video_type.name());
            }
        });
        note(ui, clips.video_type.about(), false);

        theme::heading(ui, "Quality");
        ui.horizontal(|ui| {
            for quality in Quality::ALL {
                theme::choose(ui, &mut clips.quality, quality, quality.name());
            }
        });
        let a_minute = f64::from(clips.style().bitrate(around.size)) * 60.0 / 8.0;
        note(ui, &format!("A minute takes up to about {}.", size_text(a_minute as u64)), false);

        theme::heading(ui, "Pictures per second");
        ui.horizontal(|ui| {
            for fps in Clips::SPEEDS {
                theme::choose(ui, &mut clips.fps, fps, fps.to_string());
            }
        });
        let help = match clips.fps {
            60 => "As smooth as the game.",
            _ => "Less smooth, with smaller files.",
        };
        note(ui, help, false);
    });
    if around.choices.recording {
        note(ui, "You can change these when the recording has ended.", true);
    }

    theme::heading(ui, "Where clips are saved");
    folder(ui, &clips.folder().to_string_lossy(), &mut clips.folder, "Use the usual folder")
        .map(|show| if show { Request::ShowFolder } else { Request::ChooseFolder })
}

fn replay_tab(
    ui: &mut egui::Ui,
    clips: &mut Clips,
    magic: &magic_words::Settings,
    keys: &Keys,
    around: &Around,
) -> Option<Request> {
    ui.add_space(4.0);
    theme::heading(ui, "Replay buffer");
    theme::tick(ui, &mut clips.keep, "Always keep the last moments ready");
    let help = "It records quietly all the time, but saves nothing until you say so. When \
                something great has happened, save the replay.";
    note(ui, help, false);

    theme::heading(ui, "How much it keeps");
    ui.horizontal_wrapped(|ui| {
        for seconds in Clips::LENGTHS {
            let text = if seconds == 60 { "1 minute".into() } else { length_text(seconds) };
            theme::choose(ui, &mut clips.seconds, seconds, text);
        }
    });
    let memory = size_text(clips.memory(around.size));
    note(ui, &format!("While it is on, it uses up to about {memory} of memory."), false);

    theme::heading(ui, "How to save a replay");
    let here = keys.get(Slot::here(Action::SaveReplay));
    let anywhere = keys.get(Slot::anywhere(Action::SaveReplay));
    let mut ways = vec!["Click “Save replay” in the controls".to_owned()];
    ways.extend(here.map(|key| format!("press {key} in this window")));
    ways.extend(anywhere.map(|key| format!("press {key} in any program")));
    if magic.on && magic.deed == Deed::SaveReplay {
        ways.push(format!("say “{}”", magic.words.trim()));
    }
    let text = match ways.as_slice() {
        [only] => format!("{only}."),
        [first @ .., last] => format!("{}, or {last}.", first.join(", ")),
        [] => String::new(),
    };
    ui.label(text);

    theme::heading(ui, "Where replays are saved");
    let path = match &clips.replay_folder {
        Some(folder) => folder.to_string_lossy().into_owned(),
        None => "Together with your other clips".into(),
    };
    folder(ui, &path, &mut clips.replay_folder, "Put them with the other clips")
        .map(|show| if show { Request::ShowReplayFolder } else { Request::ChooseReplayFolder })
}

/// Returns whether the person is writing the words now.
fn voice_tab(
    ui: &mut egui::Ui,
    magic: &mut magic_words::Settings,
    clips: &mut Clips,
    around: &Around,
) -> bool {
    ui.add_space(4.0);
    theme::heading(ui, "Take clips with your voice");
    if theme::tick(ui, &mut magic.on, "Listen for my magic words").changed() && magic.on {
        // Without it, there would be nothing to save.
        clips.keep |= magic.deed == Deed::SaveReplay;
    }
    let help = "Say them while you play, and Arisurecord takes a clip for you, even when it is \
                behind other windows. It listens only on this PC and sends nothing anywhere.";
    note(ui, help, false);

    theme::heading(ui, "My magic words");
    let width = ui.available_width().min(300.0);
    let text = TextEdit::singleline(&mut magic.words)
        .hint_text("Alice, clip that")
        .char_limit(60)
        .desired_width(width);
    let text = ui.add(text);
    let help = match spoken(&magic.words).split_whitespace().count() {
        0 => "Write what you want to say.",
        1 => "A single word is easily heard by mistake. Two or three words work better.",
        _ => "Choose something that you never say otherwise.",
    };
    note(ui, help, !text.has_focus() && spoken(&magic.words).is_empty());
    if magic.on && !spoken(&magic.words).is_empty() {
        heard(ui, &around.listening);
    }

    theme::heading(ui, "When I say them");
    ui.horizontal_wrapped(|ui| {
        theme::choose(ui, &mut magic.deed, Deed::SaveReplay, "Save what just happened");
        theme::choose(ui, &mut magic.deed, Deed::Record, "Start or stop recording");
    });
    let length = length_text(clips.seconds);
    match magic.deed {
        Deed::Record => note(ui, "Say them once to start, and again to stop.", false),
        Deed::SaveReplay if clips.keep => {
            let help = format!("You get a clip of the last {length}. Change that under Replay.");
            note(ui, &help, false);
        }
        Deed::SaveReplay => {
            note(ui, "The replay buffer is off, so there is nothing to save.", true);
            if ui.button("Turn it on").clicked() {
                clips.keep = true;
            }
        }
    }

    theme::heading(ui, "What clips show");
    clip_menu::row(ui, &mut clips.subject, around.choices);

    theme::heading(ui, "How well it has to hear me");
    ui.horizontal_wrapped(|ui| {
        for (care, name) in
            [(Care::Little, "Roughly"), (Care::Normal, "Normal"), (Care::Much, "Exactly")]
        {
            theme::choose(ui, &mut magic.care, care, name);
        }
    });
    let help = match magic.care {
        Care::Little => "It misses you less often, but sometimes takes a clip by mistake.",
        Care::Normal => "Right for most people.",
        Care::Much => "It hardly ever takes a clip by mistake, but you have to speak clearly.",
    };
    note(ui, help, false);

    theme::tick(ui, &mut magic.chime, "Play a short sound when it has heard me");

    theme::heading(ui, "Noise around me");
    let help = "To leave typing, fans and other people out of your clips, close these settings and \
                click Filter next to your microphone on the Sound card.";
    note(ui, help, false);

    if around.listening.languages.len() > 1 {
        theme::heading(ui, "Language");
        ui.horizontal_wrapped(|ui| {
            theme::choose(ui, &mut magic.language, None, "Automatic");
            for language in &around.listening.languages {
                theme::choose(ui, &mut magic.language, Some(language.id), &language.name);
            }
        });
    }
    text.has_focus()
}

/// Whether it hears the person, and what it made of that.
fn heard(ui: &mut egui::Ui, listening: &Listening) {
    use microphone::Problem;
    use speech::Status;
    let problem = match listening.status {
        Status::NoLanguage => Some(
            "Windows has no speech recognition on this PC yet. In the Windows settings, open Time \
             & language > Language & region, and add English with its speech pack.",
        ),
        Status::OddWords => Some("Windows does not know how to say these words. Try other ones."),
        Status::Broken => Some("The speech recognition of Windows isn't working. Restart your PC."),
        Status::Off | Status::Listening => match listening.microphone.problem {
            _ if listening.trial.is_some() => None,
            Some(Problem::NotFound) => {
                Some("No microphone was found. Plug it in, or choose it in the Sound card below.")
            }
            problem => problem.map(Problem::text),
        },
    };
    if listening.microphone.is_open {
        ui.scope(|ui| {
            ui.set_max_width(ui.available_width().min(300.0));
            mixer::meter(ui, listening.level, true);
        });
    }
    let input = listening.microphone.input.as_ref();
    match (problem, listening.trial, input) {
        (Some(problem), ..) => note(ui, problem, true),
        (None, Some(Trial::Heard), _) => {
            let text = "I heard you! When these settings are closed, that takes a clip.";
            let title = theme::colors(ui.ctx()).on_card.title;
            ui.label(RichText::new(text).color(title));
        }
        (None, Some(Trial::Almost), _) => {
            ui.label("That was close. Say them once more, a little clearer.");
        }
        (None, None, Some(input)) if listening.status == Status::Listening => {
            ui.label("Say them now to try them out.");
            note(ui, &format!("It listens with “{}”.", input.name), false);
        }
        (None, None, _) => note(ui, "Starting…", false),
    }
    if input.is_some_and(|input| input.bluetooth) {
        let help = "Your headset is connected by Bluetooth. While it listens, everything you hear \
                    may sound like a phone call.";
        note(ui, help, true);
    }
}

/// Light, dark, or the person's own colours.
fn theme_tab(ui: &mut egui::Ui, chosen: &mut Theme, replaced: &mut Option<Palette>) {
    ui.add_space(4.0);
    theme::heading(ui, "Theme");
    ui.horizontal(|ui| {
        for (kind, name) in
            [(Kind::Light, "Light"), (Kind::Dark, "Dark"), (Kind::Own, "My own colors")]
        {
            if theme::option(ui, chosen.kind == kind, name).clicked() {
                chosen.choose(kind);
            }
        }
    });
    let about = match chosen.kind {
        Kind::Light => "Bright playing cards, and buttons like Alice's dress.",
        Kind::Dark => "The same cards at night. They are easier on your eyes in a dark room.",
        Kind::Own => {
            "Click a color to change it. If some text would be hard to read, it gets lighter or \
             darker by itself."
        }
    };
    note(ui, about, false);
    if chosen.kind != Kind::Own {
        return;
    }
    let own = chosen.own.get_or_insert_default();

    theme::heading(ui, "Colors");
    egui::Grid::new("colors").num_columns(3).spacing(vec2(12.0, 4.0)).show(ui, |ui| {
        ui.spacing_mut().interact_size.x = 64.0;
        for (name, about, color) in own.parts() {
            ui.label(name);
            theme::color_button(ui, color);
            note(ui, about, false);
            ui.end_row();
        }
    });

    theme::heading(ui, "Start over");
    ui.horizontal_wrapped(|ui| {
        for (name, palette) in [("From light", Palette::LIGHT), ("From dark", Palette::DARK)] {
            if ui.add_enabled(*own != palette, Button::new(name)).clicked() {
                // Somebody may have taken a long time to choose the ones that go now.
                if ![Palette::LIGHT, Palette::DARK].contains(own) {
                    *replaced = Some(*own);
                }
                *own = palette;
            }
        }
        if let Some(mine) = replaced.filter(|mine| mine != own)
            && ui.button("Bring mine back").clicked()
        {
            *own = mine;
        }
    });
}

/// A folder with buttons. Returns true if it should be opened, and false if another should be chosen.
fn folder(
    ui: &mut egui::Ui,
    path: &str,
    chosen: &mut Option<std::path::PathBuf>,
    usual: &str,
) -> Option<bool> {
    ui.label(RichText::new(path).size(12.0));
    ui.horizontal_wrapped(|ui| {
        let choose = ui.button("Change folder…").clicked();
        let show = ui.button("Open folder").clicked();
        if chosen.is_some() && ui.button(usual).clicked() {
            *chosen = None;
        }
        (choose || show).then_some(show)
    })
    .inner
}

/// The size of a file in words.
pub fn size_text(bytes: u64) -> String {
    let megabytes = bytes as f64 / 1e6;
    match megabytes {
        1000.0.. => format!("{:.1} GB", megabytes / 1000.0),
        10.0.. => format!("{megabytes:.0} MB"),
        _ => format!("{megabytes:.1} MB"),
    }
}

/// A button in the Queen's red.
pub fn red(text: &str) -> Button<'_> {
    Button::new(RichText::new(text).color(Color32::WHITE)).fill(theme::QUEEN)
}

#[cfg(test)]
mod tests {
    use eframe::egui::{Event, Modifiers, PointerButton, Pos2, pos2};

    use super::*;

    struct Found {
        clips: Vec<Clips>,
        magic_words: Vec<magic_words::Settings>,
        themes: Vec<Theme>,
        requests: Vec<Request>,
        asked: Vec<Slot>,
        closed: bool,
    }

    /// Clicks everywhere on one of the tabs, one spot at a time.
    fn click_everywhere(tab: usize, start: &Clips, theme: Theme, recording: bool) -> Found {
        click_with(tab, start, &magic_words::Settings::default(), theme, recording)
    }

    fn click_with(
        tab: usize,
        start: &Clips,
        words: &magic_words::Settings,
        theme: Theme,
        recording: bool,
    ) -> Found {
        let hotkeys = Hotkeys::start(|| ());
        let mut found = Found {
            clips: vec![],
            magic_words: vec![],
            themes: vec![],
            requests: vec![],
            asked: vec![],
            closed: false,
        };
        let screens = crate::capture::screens();
        let choices = clip_menu::Choices { screens, recording, ..Default::default() };
        let level = mixer::Level::default();
        let ctx = egui::Context::default();
        let mut time = 0.0;
        for y in (30..530).step_by(9) {
            for x in (30..650).step_by(24) {
                let (mut clips, mut keys, mut chosen) = (start.clone(), Keys::default(), theme);
                let mut magic_words = words.clone();
                let mut page = SettingsPage { is_open: true, tab, ..Default::default() };
                let mut request = None;
                let mut frame = |events| {
                    let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(680.0, 560.0)));
                    // Slow enough that two clicks never count as a double-click.
                    time += 0.2;
                    let input = egui::RawInput {
                        screen_rect,
                        events,
                        time: Some(time),
                        ..Default::default()
                    };
                    let language = |id, name: &str| speech::Language { id, name: name.into() };
                    let around = Around {
                        hotkeys: &hotkeys,
                        size: (1920, 1080),
                        choices: &choices,
                        listening: Listening {
                            status: speech::Status::Listening,
                            languages: vec![language(0x409, "English"), language(0x407, "Deutsch")],
                            microphone: microphone::Status { is_open: true, ..Default::default() },
                            level: &level,
                            trial: None,
                        },
                    };
                    ctx.run_ui(input, |ui| {
                        let settings = Settings {
                            clips: &mut clips,
                            magic_words: &mut magic_words,
                            keys: &mut keys,
                            theme: &mut chosen,
                        };
                        let new = page.show(ui.ctx(), settings, &around);
                        request = new.or(request);
                    })
                    .textures_delta
                    .clear();
                };
                let pos = pos2(x as f32, y as f32);
                let button = |pressed| {
                    let modifiers = Modifiers::NONE;
                    Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers }
                };
                frame(vec![]);
                frame(vec![Event::PointerMoved(pos)]);
                frame(vec![button(true)]);
                frame(vec![button(false)]);
                if clips != *start && !found.clips.contains(&clips) {
                    found.clips.push(clips);
                }
                if magic_words != *words && !found.magic_words.contains(&magic_words) {
                    found.magic_words.push(magic_words);
                }
                if chosen != theme && !found.themes.contains(&chosen) {
                    found.themes.push(chosen);
                }
                egui::Popup::close_all(&ctx);
                found.requests.extend(request.filter(|r| !found.requests.contains(r)));
                found.asked.extend(page.asking.filter(|slot| !found.asked.contains(slot)));
                found.closed |= !page.is_open;
            }
        }
        found
    }

    #[test]
    fn everything_can_be_clicked() {
        let own = Some("D:\\Clips".into());
        let start =
            Clips { folder: own.clone(), replay_folder: own, keep: true, ..Clips::default() };
        let found = click_everywhere(0, &start, Theme::default(), false);
        let any = |found: &Found, test: &dyn Fn(&Clips) -> bool| found.clips.iter().any(test);
        for video_type in [VideoType::Mkv, VideoType::Mov] {
            assert!(any(&found, &|clips| clips.video_type == video_type));
        }
        for quality in [Quality::Small, Quality::High, Quality::Best] {
            assert!(any(&found, &|clips| clips.quality == quality));
        }
        assert!(any(&found, &|clips| clips.fps == 30));
        assert!(any(&found, &|clips| clips.subject == crate::capture::Subject::Viewer));
        assert!(any(&found, &|clips| clips.folder.is_none()));
        assert_eq!(found.requests, [Request::ChooseFolder, Request::ShowFolder]);
        assert!(found.closed);

        // Halfway through a recording only the folder for the next one can change.
        let found = click_everywhere(0, &start, Theme::default(), true);
        assert!(found.clips.iter().all(|clips| clips.folder.is_none()));

        let found = click_everywhere(1, &start, Theme::default(), true);
        assert!(any(&found, &|clips| !clips.keep));
        for seconds in [15, 60, 120, 300] {
            assert!(any(&found, &|clips| clips.seconds == seconds), "{seconds}");
        }
        assert!(any(&found, &|clips| clips.replay_folder.is_none()));
        assert_eq!(found.requests, [Request::ChooseReplayFolder, Request::ShowReplayFolder]);

        // The rest of the keys can be reached by scrolling.
        let found = click_everywhere(KEYS, &start, Theme::default(), false);
        for action in Action::EVERYWHERE {
            assert!(found.asked.contains(&Slot::here(action)), "{action:?}");
            assert_eq!(found.asked.contains(&Slot::anywhere(action)), action.works_anywhere());
        }
    }

    #[test]
    fn a_theme_can_be_chosen() {
        let light = Theme::default();
        let (dark, own) = {
            let (mut dark, mut own) = (light, light);
            dark.choose(Kind::Dark);
            own.choose(Kind::Own);
            (dark, own)
        };
        let themes = click_everywhere(4, &Clips::default(), light, false).themes;
        assert_eq!(themes, [dark, own]);

        // From there the way back is as short, and everything can start again with the dark ones.
        let from_dark = Theme { own: Some(Palette::DARK), ..own };
        let themes = click_everywhere(4, &Clips::default(), own, false).themes;
        for theme in
            [Theme { kind: Kind::Light, ..own }, Theme { kind: Kind::Dark, ..own }, from_dark]
        {
            assert!(themes.contains(&theme), "{theme:?}");
        }
    }

    #[test]
    fn magic_words_can_be_set_up() {
        let (usual, clips) = (magic_words::Settings::default(), Clips::default());
        let found = click_with(VOICE, &clips, &usual, Theme::default(), false);
        let on = magic_words::Settings { on: true, ..usual.clone() };
        let record = magic_words::Settings { deed: Deed::Record, ..usual.clone() };
        assert!(found.magic_words.contains(&on) && found.magic_words.contains(&record));
        // Switching it on also keeps the last moments, or there would be nothing to save.
        assert!(found.clips.contains(&Clips { keep: true, ..clips.clone() }));
        let subject = crate::capture::Subject::Viewer;
        assert!(found.clips.contains(&Clips { subject, ..clips.clone() }));

        // For a recording that is not needed.
        let found = click_with(VOICE, &clips, &record, Theme::default(), true);
        assert!(found.magic_words.contains(&magic_words::Settings { on: true, ..record }));
        assert_eq!(found.clips, [], "a recording is running");
    }

    #[test]
    fn keys_that_would_get_in_the_way_are_refused() {
        let shortcut = |key, ctrl| keys::Shortcut { key, ctrl, shift: false, alt: false };
        let mut keys = Keys::default();
        let slot = Slot::anywhere(Action::Record);
        let r = shortcut(Key::R, false);
        let told = answered(&mut keys, slot, Answer::Shortcut(r)).unwrap();
        assert!(told.starts_with("If R worked"), "{told}");
        assert!(keys.are_usual());
        let comma = shortcut(Key::Comma, true);
        assert!(answered(&mut keys, slot, Answer::Shortcut(comma)).unwrap().contains("can't"));
        assert!(keys.are_usual());
        let f8 = shortcut(Key::F8, false);
        assert_eq!(answered(&mut keys, slot, Answer::Shortcut(f8)), None);
        assert_eq!(keys.get(slot), Some(f8));
        let told = answered(&mut keys, Slot::here(Action::Mute), Answer::Shortcut(f8)).unwrap();
        assert_eq!(told, "F8 did “Start or stop recording” before, which has no key now.");
        assert_eq!(answered(&mut keys, slot, Answer::Cancel), None);
        assert_eq!(answered(&mut keys, Slot::here(Action::Mute), Answer::Nothing), None);
        assert_eq!(keys.get(Slot::here(Action::Mute)), None);
    }

    #[test]
    fn sizes_are_easy_to_read() {
        let sizes = [2_340_000, 112_000_000, 3_210_000_000].map(size_text);
        assert_eq!(sizes, ["2.3 MB", "112 MB", "3.2 GB"]);
    }
}
