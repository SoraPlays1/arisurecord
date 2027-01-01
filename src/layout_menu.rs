//! The Layout menu: which camera to show, where it goes, the picture around the game, and the
//! stickers. People know those simply as pictures.

use std::path::{Path, PathBuf};

use eframe::egui::{self, Align, Button, Color32, RichText, vec2};

use crate::camera::CameraChoice;
use crate::layout::{Layout, Opening, Picture, Place};
use crate::stickers::{Placed, Sticker};
use crate::theme::{self, Icon};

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
    /// The file names of the pictures people have added as stickers.
    pub stickers: Vec<PathBuf>,
    pub sticker_problem: Option<String>,
}

/// Something the menu cannot do by itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    AddLayout,
    ShowLayouts,
    DeleteLayout(PathBuf),
    AddSticker,
    ShowStickers,
    DeleteSticker(PathBuf),
}

pub fn panel(ui: &mut egui::Ui, layout: &mut Layout, choices: &Choices) -> Option<Request> {
    ui.set_max_width(330.0);
    let tallest = theme::menu_height(ui.ctx());
    egui::ScrollArea::vertical()
        .max_height(tallest)
        // Without this the menu would keep its first size, and hide what a choice adds to it.
        .min_scrolled_height(tallest)
        .show(ui, |ui| {
            camera(ui, layout, choices);
            ui.separator();
            let request = pictures(ui, layout, choices);
            ui.separator();
            stickers(ui, layout, choices).or(request)
        })
        .inner
}

fn camera(ui: &mut egui::Ui, layout: &mut Layout, choices: &Choices) {
    theme::heading(ui, "Camera");
    if theme::option(ui, layout.camera.is_none(), "None").clicked() {
        layout.camera = None;
    }
    // A chosen camera stays in the list while it is unplugged or closed.
    let missing = layout.camera.iter().filter(|chosen| !choices.cameras.contains(chosen));
    let cameras: Vec<CameraChoice> = choices.cameras.iter().chain(missing).cloned().collect();
    for camera in cameras {
        let chosen = layout.camera.as_ref() == Some(&camera);
        if theme::option(ui, chosen, camera.name()).clicked() && !chosen {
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
                if theme::option(ui, in_opening == Some(i), name).clicked() {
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
                theme::tick(ui, &mut layout.make_room, "Keep the camera off the game");
            }
        });
    });
    note(ui, "You can also drag the camera with the mouse.", false);
}

fn pictures(ui: &mut egui::Ui, layout: &mut Layout, choices: &Choices) -> Option<Request> {
    theme::heading(ui, "Stream layout");
    let mut picked = None;
    let mut request = None;
    if theme::option(ui, layout.picture.is_none(), "None").clicked() {
        picked = Some(None);
    }
    for name in &choices.layouts {
        let chosen = layout.picture.as_ref() == Some(name);
        let delete = Request::DeleteLayout(name.clone());
        let deleted = line(ui, name, delete, |ui| {
            rest(ui, |ui| {
                if theme::option(ui, chosen, title(name)).clicked() && !chosen {
                    picked = Some(Some(name.as_path()));
                }
            });
        });
        request = deleted.or(request);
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
        let folder = ui.button("Open folder").on_hover_text("Rename or share your layouts");
        folder.clicked().then_some(Request::ShowLayouts)
    })
    .inner
    .or(request)
}

fn stickers(ui: &mut egui::Ui, layout: &mut Layout, choices: &Choices) -> Option<Request> {
    theme::heading(ui, "Pictures");
    let shown = layout.stickers.iter().filter(|sticker| sticker.shown);
    let several = shown.clone().count() > 1;
    // A shown picture stays in the list after its file was removed, so it can be hidden.
    let missing =
        shown.map(|sticker| &sticker.name).filter(|name| !choices.stickers.contains(name));
    let names: Vec<PathBuf> = choices.stickers.iter().chain(missing).cloned().collect();
    let mut request = None;
    for name in names {
        request = sticker(ui, &mut layout.stickers, name, several).or(request);
    }
    if let Some(problem) = &choices.sticker_problem {
        note(ui, problem, true);
    }
    let help = if layout.stickers.iter().any(|sticker| sticker.shown) {
        "Drag a picture to move it, or drag one of its corners to change its size."
    } else {
        "Put your own pictures on the screen, such as a logo or a drawing."
    };
    note(ui, help, false);
    ui.horizontal(|ui| {
        if ui.button("Add a picture…").clicked() {
            return Some(Request::AddSticker);
        }
        let folder = ui.button("Open folder").on_hover_text("Rename your pictures");
        folder.clicked().then_some(Request::ShowStickers)
    })
    .inner
    .or(request)
}

/// One line of a list of files. What `contents` adds after the button that deletes the file goes
/// from right to left. The button asks first, because a click can slip.
fn line(
    ui: &mut egui::Ui,
    name: &Path,
    delete: Request,
    contents: impl FnOnce(&mut egui::Ui),
) -> Option<Request> {
    let asked = egui::Id::unique("asked to delete");
    let is_asked = ui.data(|data| data.get_temp(asked)) == Some(delete.clone());
    let ask = |ui: &egui::Ui, about: Option<Request>| {
        ui.data_mut(|data| match about {
            Some(about) => {
                data.insert_temp(asked, about);
            }
            None => data.remove::<Request>(asked),
        });
    };
    let mut confirmed = false;
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            if is_asked {
                if ui.button("Keep").clicked() {
                    ask(ui, None);
                }
                let button = Button::new(RichText::new("Delete").color(Color32::WHITE));
                let button = ui.add(button.fill(theme::QUEEN));
                if button.on_hover_text("Moves it to the Recycle Bin").clicked() {
                    ask(ui, None);
                    confirmed = true;
                }
            } else if ui.button(Icon::Bin.text(ui.ctx())).on_hover_text("Delete").clicked() {
                ask(ui, Some(delete.clone()));
            }
            if is_asked {
                rest(ui, |ui| {
                    ui.label(format!("Delete “{}”?", title(name)));
                });
            } else {
                contents(ui);
            }
        });
    });
    confirmed.then_some(delete)
}

/// Fills what is left of a line with a name, and cuts a long one short.
fn rest(ui: &mut egui::Ui, name: impl FnOnce(&mut egui::Ui)) {
    ui.with_layout(egui::Layout::left_to_right(Align::Center), |ui| {
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
        name(ui);
    });
}

/// Forgets which file was about to be deleted. For when the menu closes.
pub fn closed(ctx: &egui::Context) {
    ctx.data_mut(|data| data.remove::<Request>(egui::Id::unique("asked to delete")));
}

/// A file's name without its kind.
fn title(name: &Path) -> String {
    name.file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

/// One line of the list: whether the picture is shown, its size, and whether it lies on top.
fn sticker(
    ui: &mut egui::Ui,
    stickers: &mut Vec<Sticker>,
    name: PathBuf,
    several: bool,
) -> Option<Request> {
    let found = stickers.iter().position(|sticker| sticker.name == name);
    let was_shown = found.is_some_and(|i| stickers[i].shown);
    let mut shown = was_shown;
    let mut to_front = false;
    let request = line(ui, &name, Request::DeleteSticker(name.clone()), |ui| {
        if let Some(i) = found.filter(|_| was_shown) {
            if several {
                let front = ui.button("Front").on_hover_text("Put it on top of the other pictures");
                to_front = front.clicked();
            }
            if let Some(placed) = &mut stickers[i].placed {
                let mut percent = (placed.size * 100.0).round();
                let sizes = Placed::SIZES.start() * 100.0..=Placed::SIZES.end() * 100.0;
                ui.spacing_mut().slider_width = 70.0;
                let slider = egui::Slider::new(&mut percent, sizes)
                    .custom_formatter(|value, _| format!("{value:.0}%"));
                if ui.add(slider).on_hover_text("Size").changed() {
                    placed.size = percent / 100.0;
                }
            }
        }
        rest(ui, |ui| {
            theme::tick(ui, &mut shown, title(&name));
        });
    });
    match found {
        Some(i) if to_front => {
            let sticker = stickers.remove(i);
            stickers.push(sticker);
        }
        Some(i) => stickers[i].shown = shown,
        None if shown => stickers.push(Sticker { name, shown, placed: None }),
        None => {}
    }
    request
}

/// Switches to another layout. The camera goes to that layout's own camera window, if it has one.
pub fn choose(layout: &mut Layout, picture: Option<&Path>) {
    layout.picture = picture.map(Path::to_path_buf);
    layout.use_opening(Opening::Automatic);
}

/// A small line of help, or of trouble.
pub fn note(ui: &mut egui::Ui, text: &str, warning: bool) {
    let inks = theme::colors(ui.ctx()).on_card;
    let color = if warning { inks.warning } else { inks.faint };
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
        for y in (4..560).step_by(8) {
            for x in (10..330).step_by(16) {
                let ctx = egui::Context::default();
                let mut layout = start.clone();
                let mut request = None;
                let mut frame = |events| {
                    let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(500.0, 600.0)));
                    let input = egui::RawInput { screen_rect, events, ..Default::default() };
                    ctx.run_ui(input, |ui| {
                        request = panel(ui, &mut layout, choices).or(request.take());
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
        for request in
            [Request::AddLayout, Request::ShowLayouts, Request::AddSticker, Request::ShowStickers]
        {
            assert!(requests.contains(&request), "{request:?}");
        }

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

    /// Clicks the button that deletes, and then one spot after the other.
    #[test]
    fn deleting_asks_first() {
        let choices = Choices {
            layouts: vec!["Pink.png".into(), "Blue.png".into()],
            stickers: vec!["Logo.png".into()],
            ..Choices::default()
        };
        let mut found = Vec::new();
        for y in (4..400).step_by(6) {
            let ctx = egui::Context::default();
            let mut layout = Layout::default();
            let mut click = |x: f32| {
                let mut request = None;
                let pos = pos2(x, y as f32);
                let button = |pressed| {
                    let modifiers = Modifiers::NONE;
                    Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers }
                };
                let events =
                    [vec![Event::PointerMoved(pos)], vec![button(true)], vec![button(false)]];
                for events in events.into_iter().chain([vec![]]) {
                    let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(330.0, 600.0)));
                    let input = egui::RawInput { screen_rect, events, ..Default::default() };
                    ctx.run_ui(input, |ui| {
                        request = panel(ui, &mut layout, &choices).or(request.take())
                    })
                    .textures_delta
                    .clear();
                }
                request
            };
            // The bin is the last thing on its line. Where it was, there is now a button to keep it.
            let bin = (0..6).map(|i| 322.0 - 6.0 * i as f32);
            for x in bin {
                assert!(!matches!(
                    click(x),
                    Some(Request::DeleteLayout(_) | Request::DeleteSticker(_))
                ));
            }
        }
        let ctx = egui::Context::default();
        for name in ["Pink.png", "Blue.png", "Logo.png"] {
            let about = match name {
                "Logo.png" => Request::DeleteSticker(name.into()),
                _ => Request::DeleteLayout(name.into()),
            };
            for (x, y) in
                (200..330).step_by(12).flat_map(|x| (4..400).step_by(8).map(move |y| (x, y)))
            {
                let asked = egui::Id::unique("asked to delete");
                ctx.data_mut(|data| data.insert_temp(asked, about.clone()));
                let mut layout = Layout::default();
                let pos = pos2(x as f32, y as f32);
                let button = |pressed| {
                    let modifiers = Modifiers::NONE;
                    Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers }
                };
                let events =
                    [vec![Event::PointerMoved(pos)], vec![button(true)], vec![button(false)]];
                for events in events {
                    let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(330.0, 600.0)));
                    let input = egui::RawInput { screen_rect, events, ..Default::default() };
                    ctx.run_ui(input, |ui| found.extend(panel(ui, &mut layout, &choices)))
                        .textures_delta
                        .clear();
                }
            }
        }
        for name in ["Pink.png", "Blue.png"] {
            assert!(found.contains(&Request::DeleteLayout(name.into())), "{name}");
        }
        assert!(found.contains(&Request::DeleteSticker("Logo.png".into())));
    }

    #[test]
    fn pictures_can_be_shown_hidden_resized_and_put_on_top() {
        let sticker = |name: &str, shown| {
            let at = Dragged { point: pos2(0.5, 0.5), at: pos2(0.5, 0.5) };
            Sticker { name: name.into(), shown, placed: Some(Placed { size: 0.4, at }) }
        };
        let long = "A name that is much too long to fit on one line of this small menu.png";
        let names = ["Hidden.png", "New.png", long, "Second.png"].map(PathBuf::from);
        let choices = Choices { stickers: names.to_vec(), ..Choices::default() };
        let start = Layout {
            // The last one is no longer in the folder.
            stickers: vec![
                sticker(long, true),
                sticker("Hidden.png", false),
                sticker("Second.png", true),
                sticker("Gone.png", true),
            ],
            ..Layout::default()
        };
        let (layouts, _) = click_everywhere(&start, &choices);
        let any = |check: &dyn Fn(&[Sticker]) -> bool| layouts.iter().any(|l| check(&l.stickers));
        for i in 0..4 {
            assert!(any(&|s| s.len() == 4 && s[i].shown != start.stickers[i].shown), "{i}");
        }
        let new = Sticker { name: "New.png".into(), shown: true, placed: None };
        assert!(any(&|s| s.last() == Some(&new)));
        for i in [0, 2, 3] {
            assert!(any(&|s| s[i].placed != start.stickers[i].placed), "size of {i}");
            let name = &start.stickers[i].name;
            let on_top = any(&|s| s.len() == 4 && s[3].name == *name && s[3].shown);
            assert!(on_top, "{name:?} on top");
        }
        // Nothing else changes the hidden one.
        assert!(!any(&|s| s[1].name == start.stickers[1].name && s[1].placed.unwrap().size != 0.4));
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
