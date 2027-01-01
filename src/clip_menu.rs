//! The menu for choosing what goes into clips.

use std::time::Duration;

use eframe::egui;

use crate::capture::{Screen, Subject, Window};
use crate::layout_menu::note;
use crate::theme;

const AFTERWARDS: &str = "You can change this when the recording has ended.";

/// What can be recorded now.
#[derive(Default)]
pub struct Choices {
    pub screens: Vec<Screen>,
    pub windows: Vec<Window>,
    /// Whether something is being recorded.
    pub recording: bool,
    /// The sounds that are added to clips.
    pub voices: Vec<String>,
}

pub fn panel(ui: &mut egui::Ui, subject: &mut Subject, choices: &Choices) {
    ui.set_max_width(330.0);
    let tallest = theme::menu_height(ui.ctx());
    egui::ScrollArea::vertical().max_height(tallest).min_scrolled_height(tallest).show(ui, |ui| {
        // Changing it halfway would put two different things into one clip.
        ui.add_enabled_ui(!choices.recording, |ui| subjects(ui, subject, choices));
        if choices.recording {
            note(ui, AFTERWARDS, false);
        }
    });
}

/// The same for the settings, where everything but the windows has room next to each other.
pub fn row(ui: &mut egui::Ui, subject: &mut Subject, choices: &Choices) {
    ui.add_enabled_ui(!choices.recording, |ui| {
        ui.horizontal_wrapped(|ui| {
            for screen in &choices.screens {
                theme::choose(ui, subject, Subject::of_screen(&screen.device), &screen.name);
            }
            theme::choose(ui, subject, Subject::Viewer, "Only Arisurecord");
            let chosen = match &*subject {
                Subject::Window(window) => Some(window.title.clone()),
                _ => None,
            };
            let name = chosen.as_deref().unwrap_or("One window…");
            let button = egui::Button::new(name).selected(chosen.is_some()).truncate();
            let width: f32 = if chosen.is_some() { 240.0 } else { 120.0 };
            let size = egui::vec2(width.min(ui.available_width()), ui.spacing().interact_size.y);
            let button = ui.add_sized(size, button);
            egui::Popup::from_toggle_button_response(&button)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .show(|ui| {
                    ui.set_max_width(330.0);
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                    theme::heading(ui, "Which window");
                    if windows(ui, subject, choices) {
                        ui.close();
                    }
                });
        });
    });
    let help = about(subject, choices);
    note(ui, if choices.recording { AFTERWARDS } else { &help }, choices.recording);
}

fn subjects(ui: &mut egui::Ui, subject: &mut Subject, choices: &Choices) {
    theme::heading(ui, "What to record");
    // Long titles of web pages are cut short.
    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
    theme::choose(ui, subject, Subject::Viewer, "Arisurecord");
    for screen in &choices.screens {
        theme::choose(ui, subject, Subject::of_screen(&screen.device), &screen.name);
    }
    ui.add_space(4.0);
    ui.label("Or one window:");
    windows(ui, subject, choices);
    ui.style_mut().wrap_mode = None;
    note(ui, &about(subject, choices), false);
}

/// The windows of other programs. Returns whether another one was chosen.
fn windows(ui: &mut egui::Ui, subject: &mut Subject, choices: &Choices) -> bool {
    let mut picked = None;
    let chosen = match &*subject {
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
                let chosen = is_chosen(window);
                if theme::option(ui, chosen, &window.title).clicked() && !chosen {
                    picked = Some(Subject::Window(window.clone()));
                }
            }
            if choices.windows.is_empty() {
                note(ui, "No other windows are open.", false);
            }
        });
    let is_new = picked.is_some();
    if let Some(picked) = picked {
        *subject = picked;
    }
    is_new
}

/// What a clip of this has in it.
fn about(subject: &Subject, choices: &Choices) -> String {
    let help = match subject {
        Subject::Viewer => {
            "What Arisurecord shows and its sound, with your camera, layout and pictures, but \
             without the menus."
        }
        Subject::MainScreen | Subject::Screen(_) => {
            "Everything you see on that screen and hear from this PC. The game is in it when \
             Arisurecord is on that screen."
        }
        Subject::Window(_) => "Only that window, with only the sound of its program.",
    };
    let voices = match choices.voices.as_slice() {
        [] => "No other sounds are added.".into(),
        [only] => format!("{only} is added."),
        [first @ .., last] => format!("{} and {last} are added.", first.join(", ")),
    };
    format!("{help} {voices}")
}

/// Reads well after "the last".
pub fn length_text(seconds: u32) -> String {
    match seconds {
        60 => "minute".into(),
        _ if seconds > 60 => format!("{} minutes", seconds / 60),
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
    fn click_everywhere(choices: &Choices) -> Vec<Subject> {
        let mut found = Vec::new();
        for y in (4..640).step_by(6) {
            for x in [40, 200] {
                let ctx = egui::Context::default();
                let mut subject = Subject::Viewer;
                let mut frame = |events| {
                    let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(500.0, 800.0)));
                    let input = egui::RawInput { screen_rect, events, ..Default::default() };
                    ctx.run_ui(input, |ui| panel(ui, &mut subject, choices)).textures_delta.clear();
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
                if !found.contains(&subject) {
                    found.push(subject);
                }
            }
        }
        found
    }

    #[test]
    fn everything_in_the_menu_can_be_clicked() {
        let windows: Vec<Window> = ["Home - Brave", &"A very long title ".repeat(9)]
            .iter()
            .enumerate()
            .map(|(i, title)| Window { handle: i as isize + 1, title: title.to_string() })
            .collect();
        let screens = crate::capture::screens();
        let mut choices =
            Choices { screens, windows, recording: false, voices: vec!["Microphone".into()] };
        let found = click_everywhere(&choices);
        for window in &choices.windows {
            assert!(found.contains(&Subject::Window(window.clone())));
        }
        for screen in &choices.screens {
            assert!(found.contains(&Subject::of_screen(&screen.device)));
        }

        // What is being recorded stays as it is until the recording ends.
        choices.recording = true;
        assert_eq!(click_everywhere(&choices), [Subject::Viewer]);
    }

    #[test]
    fn lengths_read_well() {
        let texts = [15, 60, 120, 300].map(length_text);
        assert_eq!(texts, ["15 seconds", "minute", "2 minutes", "5 minutes"]);
    }

    #[test]
    fn times_are_easy_to_read() {
        let text = |seconds| clock_text(Duration::from_secs(seconds));
        assert_eq!([text(0), text(75), text(3600 + 125)], ["0:00", "1:15", "1:02:05"]);
    }
}
