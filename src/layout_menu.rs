//! The Layout menu: which camera to show, where it goes, and the picture around the game.

use std::path::{Path, PathBuf};

use eframe::egui::{self, Button, Color32, RichText, vec2};

use crate::camera::CameraChoice;
use crate::layout::{Layout, Opening, Picture, Place};

/// What can be chosen now.
#[derive(Default)]
pub struct Choices<'a> {
    pub cameras: Vec<CameraChoice>,
    /// The file names of the layouts people have added.
    pub layouts: Vec<PathBuf>,
    /// The layout in use, once it is loaded.
    pub picture: Option<&'a Picture>,
    pub camera_problem: Option<String>,
    pub layout_problem: Option<&'a str>,
}

/// Something the menu cannot do by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    AddLayout,
    ShowFolder,
}

pub fn panel(ui: &mut egui::Ui, layout: &mut Layout, choices: &Choices) -> Option<Request> {
    ui.set_max_width(330.0);
    let tallest = ui.ctx().viewport_rect().height() - 110.0;
    egui::ScrollArea::vertical()
        .max_height(tallest)
        // Without this the menu would keep its first size, and hide what a choice adds to it.
        .min_scrolled_height(tallest)
        .show(ui, |ui| {
            camera(ui, layout, choices);
            ui.separator();
            pictures(ui, layout, choices)
        })
        .inner
}

fn camera(ui: &mut egui::Ui, layout: &mut Layout, choices: &Choices) {
    ui.strong("Camera");
    if ui.selectable_label(layout.camera.is_none(), "None").clicked() {
        layout.camera = None;
    }
    // A chosen camera stays in the list while it is unplugged or closed.
    let missing = layout.camera.iter().filter(|chosen| !choices.cameras.contains(chosen));
    let cameras: Vec<CameraChoice> = choices.cameras.iter().chain(missing).cloned().collect();
    for camera in cameras {
        let chosen = layout.camera.as_ref() == Some(&camera);
        if ui.selectable_label(chosen, camera.name()).clicked() && !chosen {
            layout.size = camera.usual_size();
            layout.camera = Some(camera);
            layout.dragged = None;
        }
    }
    if let Some(problem) = &choices.camera_problem {
        note(ui, problem, true);
    }
    if layout.camera.is_none() {
        return;
    }

    ui.add_space(6.0);
    let in_opening = layout.camera_opening(choices.picture);
    ui.horizontal(|ui| {
        egui::Grid::new("places").spacing(vec2(3.0, 3.0)).show(ui, |ui| {
            for row in Place::ROWS {
                for place in row {
                    let chosen =
                        in_opening.is_none() && layout.dragged.is_none() && layout.place == place;
                    // Empty buttons in rows look like a small screen, which explains itself.
                    let color = if chosen {
                        ui.visuals().selection.bg_fill
                    } else {
                        ui.visuals().widgets.inactive.bg_fill
                    };
                    let button = Button::new("").fill(color).min_size(vec2(38.0, 22.0));
                    if ui.add(button).on_hover_text(place.name()).clicked() {
                        layout.use_place(place);
                    }
                }
                ui.end_row();
            }
        });
        ui.vertical(|ui| {
            let openings = choices.picture.map_or(0, |picture| picture.openings.len());
            for i in 0..openings.saturating_sub(1) {
                let name = format!("In the layout's window {}", i + 1);
                if ui.selectable_label(in_opening == Some(i), name).clicked() {
                    layout.use_opening(Opening::Number(i));
                }
            }
            if in_opening.is_some() {
                return;
            }
            let mut percent = (layout.size * 100.0).round();
            let sizes = Layout::SIZES.start() * 100.0..=Layout::SIZES.end() * 100.0;
            let slider = egui::Slider::new(&mut percent, sizes)
                .custom_formatter(|value, _| format!("{value:.0}%"))
                .text("Size");
            if ui.add(slider).changed() {
                layout.size = percent / 100.0;
            }
            // In a layout's window the game already has its own place.
            if openings == 0 && layout.dragged.is_none() && layout.place != Place::Middle {
                ui.checkbox(&mut layout.make_room, "Keep the camera off the game");
            }
        });
    });
    note(ui, "You can also drag the camera with the mouse.", false);
}

fn pictures(ui: &mut egui::Ui, layout: &mut Layout, choices: &Choices) -> Option<Request> {
    ui.strong("Stream layout");
    let mut picked = None;
    if ui.selectable_label(layout.picture.is_none(), "None").clicked() {
        picked = Some(None);
    }
    for name in &choices.layouts {
        let chosen = layout.picture.as_ref() == Some(name);
        let text = name.file_stem().unwrap_or_default().to_string_lossy();
        if ui.selectable_label(chosen, text).clicked() && !chosen {
            picked = Some(Some(name.as_path()));
        }
    }
    if let Some(picked) = picked {
        choose(layout, picked);
    }

    match (choices.layout_problem, choices.picture) {
        (Some(problem), _) => note(ui, problem, true),
        (None, Some(picture)) if picture.openings.is_empty() => {
            note(
                ui,
                "This picture has no see-through window, so the game goes on top of it.",
                false,
            );
        }
        (None, Some(_)) => {
            note(ui, "The game fits itself into the largest see-through window.", false);
        }
        (None, None) if choices.layouts.is_empty() => {
            let help = "Add your own picture, such as a PNG with see-through windows for the game \
                        and the camera.";
            note(ui, help, false);
        }
        (None, None) => {}
    }
    ui.horizontal(|ui| {
        if ui.button("Add a layout…").clicked() {
            return Some(Request::AddLayout);
        }
        let folder = ui.button("Open folder").on_hover_text("Rename or remove your layouts");
        folder.clicked().then_some(Request::ShowFolder)
    })
    .inner
}

/// Switches to another layout. The camera goes to that layout's own camera window, if it has one.
pub fn choose(layout: &mut Layout, picture: Option<&Path>) {
    layout.picture = picture.map(Path::to_path_buf);
    layout.use_opening(Opening::Automatic);
}

fn note(ui: &mut egui::Ui, text: &str, warning: bool) {
    let color = if warning { Color32::from_rgb(255, 190, 90) } else { Color32::GRAY };
    ui.label(RichText::new(text).size(12.0).color(color));
}

#[cfg(test)]
mod tests {
    use eframe::egui::{Event, Modifiers, PointerButton, Pos2, Rect, pos2};

    use super::*;
    use crate::devices::SavedCard;
    use crate::layout::Dragged;

    /// Clicks everywhere in the menu, one spot at a time, and returns every layout that gave.
    fn click_everywhere(start: &Layout, choices: &Choices) -> (Vec<Layout>, Vec<Request>) {
        let (mut layouts, mut requests) = (Vec::new(), Vec::new());
        for y in (4..420).step_by(8) {
            for x in (10..330).step_by(16) {
                let ctx = egui::Context::default();
                let mut layout = start.clone();
                let mut request = None;
                let mut frame = |events| {
                    let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(500.0, 600.0)));
                    let input = egui::RawInput { screen_rect, events, ..Default::default() };
                    ctx.run_ui(input, |ui| request = panel(ui, &mut layout, choices).or(request))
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
                if layout != *start && !layouts.contains(&layout) {
                    layouts.push(layout);
                }
                requests.extend(request.filter(|request| !requests.contains(request)));
            }
        }
        (layouts, requests)
    }

    fn webcam() -> CameraChoice {
        CameraChoice::Webcam(SavedCard { name: "Webcam".into(), link: "link".into() })
    }

    #[test]
    fn everything_in_the_menu_can_be_clicked() {
        let choices = Choices {
            cameras: vec![webcam(), CameraChoice::vtube_studio()],
            layouts: vec!["Pink.png".into(), "Blue.png".into()],
            ..Choices::default()
        };
        let start = Layout {
            camera: Some(webcam()),
            place: Place::Middle,
            picture: Some("Pink.png".into()),
            ..Layout::default()
        };
        let (layouts, requests) = click_everywhere(&start, &choices);
        for place in Place::ROWS.into_iter().flatten().filter(|&place| place != Place::Middle) {
            assert!(layouts.iter().any(|layout| layout.place == place), "{place:?}");
        }
        let model = layouts.iter().find(|l| l.camera == Some(CameraChoice::vtube_studio()));
        assert_eq!(model.unwrap().size, 0.6, "a model starts out larger");
        assert!(layouts.iter().any(|layout| layout.camera.is_none()));
        assert!(layouts.iter().any(|layout| layout.picture.is_none()));
        assert!(layouts.iter().any(|l| l.picture.as_deref() == Some(Path::new("Blue.png"))));
        assert!(layouts.iter().any(|layout| layout.size != start.size));
        assert_eq!(requests, [Request::AddLayout, Request::ShowFolder]);

        // A place also takes the camera back from where the mouse left it.
        let dragged = Dragged { point: pos2(0.5, 0.5), at: pos2(0.3, 0.3) };
        let moved = Layout { dragged: Some(dragged), ..start.clone() };
        let (layouts, _) = click_everywhere(&moved, &choices);
        for place in Place::ROWS.into_iter().flatten() {
            let there = |layout: &Layout| layout.place == place && layout.dragged.is_none();
            assert!(layouts.iter().any(there), "{place:?}");
        }

        // Making room is offered as soon as the camera is not in the middle.
        let corner = Layout { place: Place::TopLeft, ..start };
        let (layouts, _) = click_everywhere(&corner, &choices);
        assert!(layouts.iter().any(|layout| layout.make_room));
    }

    /// The real menu opens upwards from a button, and gets longer when a camera is chosen.
    #[test]
    fn menu_grows_with_its_contents() {
        let ctx = egui::Context::default();
        let choices = Choices { layouts: vec!["Pink.png".into(); 4], ..Choices::default() };
        let height = |layout: &mut Layout| {
            let mut height = 0.0;
            for _ in 0..3 {
                let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 700.0)));
                let input = egui::RawInput { screen_rect, ..Default::default() };
                ctx.run_ui(input, |ui| {
                    let menu = egui::Area::new(egui::Id::unique("menu"))
                        .pivot(egui::Align2::LEFT_BOTTOM)
                        .fixed_pos(pos2(10.0, 690.0))
                        .show(ui.ctx(), |ui| panel(ui, layout, &choices));
                    height = menu.response.rect.height();
                })
                .textures_delta
                .clear();
            }
            height
        };
        let mut layout = Layout::default();
        let short = height(&mut layout);
        layout.camera = Some(webcam());
        let long = height(&mut layout);
        assert!(long > short + 80.0, "it was {short} high and is now {long}");
    }

    #[test]
    fn camera_can_leave_and_return_to_the_layouts_window() {
        let part = |x: f32| Rect::from_min_size(pos2(x, 0.1), vec2(0.3, 0.3));
        let picture = Picture {
            size: vec2(1920.0, 1080.0),
            openings: vec![part(0.0), part(0.35), part(0.7)],
            pixels: Vec::new(),
        };
        let choices = Choices { picture: Some(&picture), ..Choices::default() };
        let start = Layout { camera: Some(webcam()), ..Layout::default() };
        assert_eq!(start.camera_opening(Some(&picture)), Some(0));

        let (layouts, _) = click_everywhere(&start, &choices);
        let second = layouts.iter().any(|layout| layout.opening == Opening::Number(1));
        assert!(second, "each window can be chosen");
        let corner = layouts.iter().find(|layout| layout.place == Place::TopLeft).unwrap();
        assert_eq!(corner.camera_opening(Some(&picture)), None);
        // Another layout starts with the camera in its window again.
        let mut layout = corner.clone();
        choose(&mut layout, Some(Path::new("Other.png")));
        assert_eq!(layout.camera_opening(Some(&picture)), Some(0));
    }
}
