//! The settings: what kind of files clips become and where they go, the replay buffer, and the keys.

use eframe::egui::{
    self, Align, Button, Color32, Id, Key, Layout, Rect, RichText, Sense, UiBuilder, vec2,
};

use crate::clip_menu::length_text;
use crate::clips::{Clips, Quality, VideoType};
use crate::hotkeys::Hotkeys;
use crate::keys::{self, Action, Answer, Keys, Slot};
use crate::layout_menu::note;
use crate::theme::{self, Suit};

const TABS: [(Suit, &str); 3] =
    [(Suit::Heart, "Clips"), (Suit::Diamond, "Replay buffer"), (Suit::Spade, "Keys")];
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
}

/// Something the page cannot do by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    ChooseFolder,
    ShowFolder,
    ChooseReplayFolder,
    ShowReplayFolder,
}

pub struct Around<'a> {
    pub hotkeys: &'a Hotkeys,
    /// The size of the video, which decides how large files are.
    pub size: (u32, u32),
    pub recording: bool,
}

impl SettingsPage {
    /// Whether the next key is meant for this page, and so must not do anything else.
    pub fn is_asking(&self) -> bool {
        self.asking.is_some()
    }

    pub fn toggle(&mut self) {
        *self = Self { is_open: !self.is_open, tab: self.tab, ..Self::default() };
    }

    /// Shows the page over everything else in the window.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        clips: &mut Clips,
        keys: &mut Keys,
        around: &Around,
    ) -> Option<Request> {
        if !self.is_open {
            return None;
        }
        if let Some(slot) = self.asking
            && let Some(answer) = keys::ask(ctx)
        {
            self.asking = None;
            self.told = answered(keys, slot, answer);
        } else if !self.is_asking() && ctx.input(|input| input.key_pressed(Key::Escape)) {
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
                ui.painter().rect_filled(window, 0.0, theme::NIGHT.gamma_multiply(0.75));
                let size = SIZE.min(window.size() - vec2(24.0, 24.0));
                let card = Rect::from_center_size(window.center(), size);
                let clicked = around_card.clicked()
                    && around_card.interact_pointer_pos().is_some_and(|at| !card.contains(at));
                let mut tab = self.tab;
                theme::stack(ui, card, &TABS, &mut tab, |ui, tab| {
                    request = self.contents(ui, tab, clips, keys, around);
                });
                if tab != self.tab {
                    (self.tab, self.asking, self.told) = (tab, None, None);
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
        clips: &mut Clips,
        keys: &mut Keys,
        around: &Around,
    ) -> Option<Request> {
        let area = ui.max_rect().with_max_y(ui.max_rect().bottom() - 12.0);
        let bottom = area.with_min_y(area.bottom() - 28.0);
        ui.scope_builder(UiBuilder::new().max_rect(bottom), |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add(Button::new("Done").min_size(vec2(90.0, 26.0))).clicked() {
                    self.toggle();
                }
                if tab == 2 && !keys.are_usual() {
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        if ui.button("Reset all keys").clicked() {
                            *keys = Keys::default();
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
                    1 => replay_tab(ui, clips, keys, around),
                    _ => {
                        self.keys_tab(ui, keys, around.hotkeys);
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
        if keys.get(slot).is_none() && !asked {
            text = text.color(theme::FAINT);
        } else if taken {
            text = text.color(theme::WARNING);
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
    ui.add_enabled_ui(!around.recording, |ui| {
        theme::heading(ui, "Video type");
        ui.horizontal(|ui| {
            for video_type in VideoType::ALL {
                ui.selectable_value(&mut clips.video_type, video_type, video_type.name());
            }
        });
        note(ui, clips.video_type.about(), false);

        theme::heading(ui, "Quality");
        ui.horizontal(|ui| {
            for quality in Quality::ALL {
                ui.selectable_value(&mut clips.quality, quality, quality.name());
            }
        });
        let a_minute = f64::from(clips.style().bitrate(around.size)) * 60.0 / 8.0;
        note(ui, &format!("A minute takes up to about {}.", size_text(a_minute as u64)), false);

        theme::heading(ui, "Pictures per second");
        ui.horizontal(|ui| {
            for fps in Clips::SPEEDS {
                ui.selectable_value(&mut clips.fps, fps, fps.to_string());
            }
        });
        let help = match clips.fps {
            60 => "As smooth as the game.",
            _ => "Less smooth, with smaller files.",
        };
        note(ui, help, false);
    });
    if around.recording {
        note(ui, "You can change these when the recording has ended.", true);
    }

    theme::heading(ui, "Where clips are saved");
    folder(ui, &clips.folder().to_string_lossy(), &mut clips.folder, "Use the usual folder")
        .map(|show| if show { Request::ShowFolder } else { Request::ChooseFolder })
}

fn replay_tab(
    ui: &mut egui::Ui,
    clips: &mut Clips,
    keys: &Keys,
    around: &Around,
) -> Option<Request> {
    ui.add_space(4.0);
    theme::heading(ui, "Replay buffer");
    ui.checkbox(&mut clips.keep, "Always keep the last moments ready");
    let help = "It records quietly all the time, but saves nothing until you say so. When \
                something great has happened, save the replay.";
    note(ui, help, false);

    theme::heading(ui, "How much it keeps");
    ui.horizontal_wrapped(|ui| {
        for seconds in Clips::LENGTHS {
            let text = if seconds == 60 { "1 minute".into() } else { length_text(seconds) };
            ui.selectable_value(&mut clips.seconds, seconds, text);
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
        requests: Vec<Request>,
        asked: Vec<Slot>,
        closed: bool,
    }

    /// Clicks everywhere on one of the tabs, one spot at a time.
    fn click_everywhere(tab: usize, start: &Clips, recording: bool) -> Found {
        let hotkeys = Hotkeys::start(|| ());
        let mut found = Found { clips: vec![], requests: vec![], asked: vec![], closed: false };
        let ctx = egui::Context::default();
        let mut time = 0.0;
        for y in (30..530).step_by(9) {
            for x in (30..650).step_by(24) {
                let (mut clips, mut keys) = (start.clone(), Keys::default());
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
                    let around = Around { hotkeys: &hotkeys, size: (1920, 1080), recording };
                    ctx.run_ui(input, |ui| {
                        let new = page.show(ui.ctx(), &mut clips, &mut keys, &around);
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
        let found = click_everywhere(0, &start, false);
        let any = |found: &Found, test: &dyn Fn(&Clips) -> bool| found.clips.iter().any(test);
        for video_type in [VideoType::Mkv, VideoType::Mov] {
            assert!(any(&found, &|clips| clips.video_type == video_type));
        }
        for quality in [Quality::Small, Quality::High, Quality::Best] {
            assert!(any(&found, &|clips| clips.quality == quality));
        }
        assert!(any(&found, &|clips| clips.fps == 30));
        assert!(any(&found, &|clips| clips.folder.is_none()));
        assert_eq!(found.requests, [Request::ChooseFolder, Request::ShowFolder]);
        assert!(found.closed);

        // Halfway through a recording only the folder for the next one can change.
        let found = click_everywhere(0, &start, true);
        assert!(found.clips.iter().all(|clips| clips.folder.is_none()));

        let found = click_everywhere(1, &start, true);
        assert!(any(&found, &|clips| !clips.keep));
        for seconds in [15, 60, 120, 300] {
            assert!(any(&found, &|clips| clips.seconds == seconds), "{seconds}");
        }
        assert!(any(&found, &|clips| clips.replay_folder.is_none()));
        assert_eq!(found.requests, [Request::ChooseReplayFolder, Request::ShowReplayFolder]);

        // The rest of the keys can be reached by scrolling.
        let found = click_everywhere(2, &start, false);
        for action in Action::EVERYWHERE {
            assert!(found.asked.contains(&Slot::here(action)), "{action:?}");
            assert_eq!(found.asked.contains(&Slot::anywhere(action)), action.works_anywhere());
        }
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
