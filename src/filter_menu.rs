//! The menu in which people choose what is left out of their microphone, and hear how that sounds.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui;

use crate::audio::RATE;
use crate::filter::{Filter, Noise, Settings};
use crate::layout_menu::note;
use crate::microphone::Microphone;
use crate::mixer::{self, Strip};
use crate::theme;
use crate::wav::{self, Playing};

const SECONDS: usize = 5;
const LENGTH: usize = RATE as usize * SECONDS;
/// This leaves out nearly everything that a person says.
const TOO_LOUD: f32 = -12.0;

/// Lets people hear how they sound in clips: a few words of theirs, which are never saved.
#[derive(Default)]
pub struct SoundCheck {
    stage: Stage,
    /// The words as the microphone heard them, so that they can be filtered in another way later.
    words: Arc<Mutex<Vec<f32>>>,
}

#[derive(Default)]
enum Stage {
    #[default]
    Ready,
    Listening,
    Playing(Playing),
    Played,
}

impl SoundCheck {
    fn listen(&mut self, microphone: &Microphone) {
        self.words = Arc::default();
        // Once nobody needs the words any more, what still comes in goes nowhere.
        let words = Arc::downgrade(&self.words);
        microphone.listen_raw(Some(Box::new(move |_, sound| {
            if let Some(words) = words.upgrade() {
                add(&words, sound);
            }
        })));
        self.stage = Stage::Listening;
    }

    /// How much of it is still to come, in seconds.
    fn left(&self) -> usize {
        (LENGTH - self.words.lock().unwrap().len()).div_ceil(RATE as usize)
    }

    /// The words as they would be in a clip.
    fn file(&self, settings: &Settings, volume: f32) -> Vec<u8> {
        let words = self.words.lock().unwrap();
        wav::file(Filter::all(settings, volume, &words).into_iter().map(|s| s * volume))
    }

    fn play(&mut self, settings: &Settings, volume: f32) {
        // The last ones have to end before these can begin.
        self.stage = Stage::Ready;
        self.stage = Stage::Playing(Playing::start(self.file(settings, volume)));
    }

    /// Forgets the words, because nobody needs them any more.
    pub fn stop(&mut self) {
        if !matches!(self.stage, Stage::Ready) {
            *self = Self::default();
        }
    }

    fn show(
        &mut self,
        ui: &mut egui::Ui,
        settings: &Settings,
        microphone: &Microphone,
        volume: f32,
    ) {
        match &self.stage {
            Stage::Listening if self.left() == 0 => {
                microphone.listen_raw(None);
                self.play(settings, volume);
            }
            Stage::Playing(playing) if playing.is_over() => self.stage = Stage::Played,
            _ => {}
        }
        match &self.stage {
            Stage::Ready => {
                if ui.button("Hear how I sound").clicked() {
                    self.listen(microphone);
                }
                let help = "Speak for five seconds, and Arisurecord plays it back as it would be \
                            in a clip. It is not saved.";
                note(ui, help, false);
            }
            Stage::Listening => {
                ui.label(format!("Speak now… {}", self.left()));
                note(ui, "Make the noise that bothers you, too.", false);
            }
            Stage::Playing(_) => {
                ui.label("This is how you sound in clips.");
                if ui.button("Stop").clicked() {
                    self.stage = Stage::Played;
                }
            }
            Stage::Played => {
                ui.horizontal(|ui| {
                    if ui.button("Hear it again").clicked() {
                        self.play(settings, volume);
                    }
                    if ui.button("Speak again").clicked() {
                        self.listen(microphone);
                    }
                });
                note(ui, "Choose something else above and hear it again to compare.", false);
            }
        }
        if !matches!(self.stage, Stage::Ready | Stage::Played) {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
    }
}

/// Adds what the microphone has heard, until there is enough.
fn add(words: &Mutex<Vec<f32>>, sound: &[f32]) {
    let mut words = words.lock().unwrap();
    let free = LENGTH - words.len();
    words.extend(sound.as_chunks::<2>().0.iter().take(free).map(|frame| frame[0]));
}

/// `strip` is what the Sound card shows about this microphone.
pub fn show(
    ui: &mut egui::Ui,
    settings: &mut Settings,
    check: &mut SoundCheck,
    microphone: &Microphone,
    strip: &Strip,
) {
    // It grows with its texts, and only scrolls when the window has no more room for it.
    let tallest = theme::menu_height(ui.ctx());
    let area = egui::ScrollArea::vertical().max_height(tallest).min_scrolled_height(tallest);
    area.show(ui, |ui| {
        theme::heading(ui, "Leave out noise");
        ui.horizontal(|ui| {
            for (noise, name) in [
                (Noise::Keep, "Off"),
                (Noise::Less, "Less noise"),
                (Noise::OnlyVoice, "Only my voice"),
            ] {
                theme::choose(ui, &mut settings.noise, noise, name);
            }
        });
        let help = match settings.noise {
            Noise::Keep => {
                "Your clips have everything that your microphone hears. That is best if you sing \
                 or play an instrument."
            }
            Noise::Less => "Takes out steady noise, such as a fan.",
            Noise::OnlyVoice => {
                "Takes out steady noise, and everything while nobody speaks, such as typing and \
                 clicks."
            }
        };
        note(ui, help, false);

        theme::heading(ui, "Leave out quiet sounds");
        mixer::meter(ui, strip.level, strip.on && strip.gets_through);
        let width = ui.available_width();
        mixer::slider(ui, &mut settings.quietest, Settings::EVERYTHING..=0.0, width);
        let (help, warning) = match settings.quietest {
            Settings::EVERYTHING => (
                "Nothing is too quiet now. Drag the heart to the right to leave out people \
                 further away, a TV, or friends on your speakers.",
                false,
            ),
            TOO_LOUD.. => ("This leaves out nearly everything, even you.", true),
            _ => (
                "Gray hearts are left out. Speak as quietly as you ever do, and drag the heart \
                 back to the left if they stay gray.",
                false,
            ),
        };
        note(ui, help, warning);

        ui.separator();
        match strip.problem {
            _ if !strip.on => note(ui, "It is switched off, so it is not in your clips.", false),
            Some(problem) => note(ui, problem, true),
            None => check.show(ui, settings, microphone, strip.volume),
        }
        ui.separator();
        let help = "This is only for your clips. Discord has a noise filter of its own, in its \
                    voice settings.";
        note(ui, help, false);
    });
}

#[cfg(test)]
mod tests {
    use eframe::egui::{Event, Modifiers, PointerButton, Pos2, Rect, pos2, vec2};

    use super::*;
    use crate::mixer::Level;
    use crate::theme::Icon;

    /// Clicks everywhere in the menu, one spot at a time, and returns all settings that gave.
    fn click_everywhere(start: Settings, on: bool) -> (Vec<Settings>, bool) {
        let microphone = Microphone::start(|| ()).unwrap();
        let level = Level::default();
        let strip = Strip {
            name: "Microphone",
            icon: Icon::Microphone,
            about: "",
            problem: None,
            on,
            switch: "",
            volume: 1.0,
            loudest: 2.0,
            level: &level,
            gets_through: true,
            filter: Some(true),
        };
        let (mut all, mut listened) = (Vec::new(), false);
        for y in (4..400).step_by(8) {
            for x in (10..330).step_by(16) {
                let ctx = egui::Context::default();
                let (mut settings, mut check) = (start, SoundCheck::default());
                let mut frame = |events| {
                    let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(350.0, 600.0)));
                    let input = egui::RawInput { screen_rect, events, ..Default::default() };
                    ctx.run_ui(input, |ui| {
                        show(ui, &mut settings, &mut check, &microphone, &strip)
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
                listened |= matches!(check.stage, Stage::Listening);
                if settings != start && !all.contains(&settings) {
                    all.push(settings);
                }
            }
        }
        (all, listened)
    }

    #[test]
    fn everything_in_the_menu_can_be_clicked() {
        let (all, listened) = click_everywhere(Settings::default(), true);
        for noise in [Noise::Keep, Noise::OnlyVoice] {
            assert!(all.iter().any(|settings| settings.noise == noise), "{noise:?}");
        }
        let quietest = all.iter().map(|settings| settings.quietest).fold(-60.0, f32::max);
        assert!((-10.0..=0.0).contains(&quietest), "{quietest}");
        assert!(listened);
        // Nobody can be heard while it is switched off, but the rest can be prepared.
        let (all, listened) = click_everywhere(Settings::OFF, false);
        assert!(all.iter().any(|settings| settings.noise == Noise::OnlyVoice) && !listened);
    }

    #[test]
    fn plays_what_would_be_in_a_clip() {
        let words = |check: &SoundCheck| check.words.clone();
        let mut check = SoundCheck { stage: Stage::Listening, ..SoundCheck::default() };
        assert_eq!(check.left(), 5);
        // Somebody who is far away for four seconds, and then somebody close.
        let hum = |loud: f32| move |i: usize| [(i as f32 * 0.05).sin() * loud; 2];
        let far: Vec<f32> = (0..LENGTH * 4 / 5).flat_map(hum(0.01)).collect();
        let near: Vec<f32> = (0..LENGTH).flat_map(hum(0.3)).collect();
        add(&words(&check), &far);
        assert_eq!(check.left(), 1);
        add(&words(&check), &near);
        assert_eq!((check.left(), words(&check).lock().unwrap().len()), (0, LENGTH));

        let loudest = |sound: &[i16]| sound.iter().map(|s| s.unsigned_abs()).max().unwrap();
        let heard = |settings, volume| {
            let sound = wav::tests::read(&check.file(&settings, volume));
            assert_eq!(sound.len(), LENGTH);
            [loudest(&sound[..LENGTH / 2]), loudest(&sound[LENGTH * 9 / 10..])]
        };
        assert_eq!(heard(Settings::OFF, 1.0), [327, 9830]);
        assert_eq!(heard(Settings::OFF, 2.0), [655, 19660]);
        let filter = Settings { noise: Noise::Keep, quietest: -20.0 };
        assert_eq!(heard(filter, 1.0), [0, 9830]);

        // Closing the menu forgets them, also for the microphone that still listens.
        let kept = Arc::downgrade(&check.words);
        check.stop();
        assert!(kept.upgrade().is_none() && check.words.lock().unwrap().is_empty());
        assert!(matches!(check.stage, Stage::Ready));
    }
}
