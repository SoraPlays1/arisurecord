//! The Clips menu: what to record, when, and where the files go.

use std::time::Duration;

use eframe::egui::{self, Button, RichText};

use crate::capture::{Screen, Subject, Window};
use crate::clips::Clips;
use crate::hotkeys;
use crate::layout_menu::note;
use crate::theme;

/// What can be recorded now.
#[derive(Default)]
pub struct Choices {
    pub screens: Vec<Screen>,
    pub windows: Vec<Window>,
    /// How long the recording has been going on, if there is one.
    pub recording: Option<Duration>,
    /// Whether clips have the person's voice in them.
    pub voice: bool,
}

/// Something the menu cannot do by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    Start,
    Stop,
    SaveLast,
    ChooseFolder,
    ShowFolder,
}

pub fn panel(ui: &mut egui::Ui, clips: &mut Clips, choices: &Choices) -> Option<Request> {
    ui.set_max_width(330.0);
    let tallest = theme::menu_height(ui.ctx());
    egui::ScrollArea::vertical()
        .max_height(tallest)
        .min_scrolled_height(tallest)
        .show(ui, |ui| {
            // Changing it halfway would put two different things into one clip.
            ui.add_enabled_ui(choices.recording.is_none(), |ui| subjects(ui, clips, choices));
            ui.separator();
            let mut request = record(ui, choices.recording);
            ui.separator();
            request = last_moments(ui, clips).or(request);
            ui.separator();
            folder(ui, clips).or(request)
        })
        .inner
}

fn subjects(ui: &mut egui::Ui, clips: &mut Clips, choices: &Choices) {
    theme::heading(ui, "What to record");
    // Long titles of web pages are cut short.
    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
    let mut picked = None;
    let mut line = |ui: &mut egui::Ui, chosen: bool, name: &str, subject: Subject| {
        if ui.selectable_label(chosen, name).clicked() && !chosen {
            picked = Some(subject);
        }
    };
    line(ui, clips.subject == Subject::Viewer, "Arisuviewer", Subject::Viewer);
    for screen in &choices.screens {
        let subject = Subject::Screen(screen.device.clone());
        line(ui, clips.subject == subject, &screen.name, subject);
    }
    ui.add_space(4.0);
    ui.label("Or one window:");
    let chosen = match &clips.subject {
        Subject::Window(window) => Some(window),
        _ => None,
    };
    let is_chosen = |window: &Window| chosen.is_some_and(|chosen| chosen.handle == window.handle);
    egui::ScrollArea::vertical()
        .id_salt("windows")
        .max_height(130.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for window in &choices.windows {
                line(ui, is_chosen(window), &window.title, Subject::Window(window.clone()));
            }
            if choices.windows.is_empty() {
                note(ui, "No other windows are open.", false);
            }
        });
    if let Some(picked) = picked {
        clips.subject = picked;
    }
    ui.style_mut().wrap_mode = None;
    let help = match clips.subject {
        Subject::Viewer => {
            "The game and its sound, with your camera, layout and pictures, but without the menus."
        }
        Subject::Screen(_) => "Everything you see on that screen and hear from this PC.",
        Subject::Window(_) => "Only that window, with only the sound of its program.",
    };
    let voice = if choices.voice { "Your microphone is added." } else { "Your microphone is off." };
    note(ui, &format!("{help} {voice}"), false);
}

fn record(ui: &mut egui::Ui, recording: Option<Duration>) -> Option<Request> {
    theme::heading(ui, "Record");
    let (text, request) = match recording {
        None => ("Start recording (R)".to_owned(), Request::Start),
        Some(length) => (format!("Stop and save, {} (R)", clock_text(length)), Request::Stop),
    };
    let clicked = ui.button(text).clicked();
    note(ui, &format!("{} does the same in any program.", hotkeys::RECORD), false);
    clicked.then_some(request)
}

fn last_moments(ui: &mut egui::Ui, clips: &mut Clips) -> Option<Request> {
    theme::heading(ui, "Save what just happened");
    ui.checkbox(&mut clips.keep, "Keep the last moments ready");
    ui.add_enabled_ui(clips.keep, |ui| {
        ui.horizontal(|ui| {
            for seconds in Clips::LENGTHS {
                let text = if seconds == 60 { "1 minute".into() } else { length_text(seconds) };
                ui.selectable_value(&mut clips.seconds, seconds, text);
            }
        });
        let text = format!("Save the last {} (C)", length_text(clips.seconds));
        let clicked = ui.add(Button::new(text)).clicked();
        let help = if clips.keep {
            format!("{} does the same in any program.", hotkeys::SAVE_LAST)
        } else {
            "This records quietly all the time, but saves nothing until you say so.".into()
        };
        note(ui, &help, false);
        clicked.then_some(Request::SaveLast)
    })
    .inner
}

fn folder(ui: &mut egui::Ui, clips: &Clips) -> Option<Request> {
    theme::heading(ui, "Where clips are saved");
    let folder = clips.folder();
    ui.label(RichText::new(folder.to_string_lossy()).size(12.0));
    ui.horizontal(|ui| {
        if ui.button("Change folder…").clicked() {
            return Some(Request::ChooseFolder);
        }
        ui.button("Open folder").clicked().then_some(Request::ShowFolder)
    })
    .inner
}

/// Reads well after "the last".
pub fn length_text(seconds: u32) -> String {
    match seconds {
        60 => "minute".into(),
        120 => "2 minutes".into(),
        _ => format!("{seconds} seconds"),
    }
}

/// A length of time as minutes and seconds.
pub fn clock_text(length: Duration) -> String {
    let seconds = length.as_secs();
    match seconds / 3600 {
        0 => format!("{}:{:02}", seconds / 60, seconds % 60),
        hours => format!("{hours}:{:02}:{:02}", seconds / 60 % 60, seconds % 60),
    }
}

#[cfg(test)]
mod tests {
    use eframe::egui::{Event, Modifiers, PointerButton, Pos2, Rect, pos2, vec2};

    use super::*;

    /// Clicks everywhere in the menu, one spot at a time.
    fn click_everywhere(start: &Clips, choices: &Choices) -> (Vec<Clips>, Vec<Request>) {
        let (mut found, mut requests) = (Vec::new(), Vec::new());
        for y in (4..640).step_by(6) {
            for x in (10..330).step_by(20) {
                let ctx = egui::Context::default();
                let mut clips = start.clone();
                let mut request = None;
                let mut frame = |events| {
                    let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(500.0, 800.0)));
                    let input = egui::RawInput { screen_rect, events, ..Default::default() };
                    ctx.run_ui(input, |ui| request = panel(ui, &mut clips, choices).or(request))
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
                if clips != *start && !found.contains(&clips) {
                    found.push(clips);
                }
                requests.extend(request.filter(|request| !requests.contains(request)));
            }
        }
        (found, requests)
    }

    #[test]
    fn everything_in_the_menu_can_be_clicked() {
        let windows: Vec<Window> = ["Home - Brave", &"A very long title ".repeat(9)]
            .iter()
            .enumerate()
            .map(|(i, title)| Window { handle: i as isize + 1, title: title.to_string() })
            .collect();
        let screens = crate::capture::screens();
        let mut choices = Choices { screens, windows, recording: None, voice: true };
        let start = Clips { keep: true, ..Clips::default() };
        let (found, requests) = click_everywhere(&start, &choices);
        for window in &choices.windows {
            assert!(found.iter().any(|c| c.subject == Subject::Window(window.clone())));
        }
        for screen in &choices.screens {
            assert!(found.iter().any(|c| c.subject == Subject::Screen(screen.device.clone())));
        }
        assert!(found.iter().any(|clips| !clips.keep));
        for seconds in [15, 60, 120] {
            assert!(found.iter().any(|clips| clips.seconds == seconds), "{seconds}");
        }
        use Request::*;
        for request in [Start, SaveLast, ChooseFolder, ShowFolder] {
            assert!(requests.contains(&request), "{request:?}");
        }

        // What is being recorded stays as it is until the recording ends.
        choices.recording = Some(Duration::from_secs(75));
        let (found, requests) = click_everywhere(&start, &choices);
        assert!(found.iter().all(|clips| clips.subject == Subject::Viewer));
        assert!(requests.contains(&Stop) && !requests.contains(&Start));

        // Nothing can be saved while nothing is kept.
        let (found, requests) = click_everywhere(&Clips::default(), &choices);
        assert!(!requests.contains(&SaveLast));
        assert!(found.iter().any(|clips| clips.keep));
    }

    #[test]
    fn times_are_easy_to_read() {
        let text = |seconds| clock_text(Duration::from_secs(seconds));
        assert_eq!([text(0), text(75), text(3600 + 125)], ["0:00", "1:15", "1:02:05"]);
    }
}
