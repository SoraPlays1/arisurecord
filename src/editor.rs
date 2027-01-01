//! The page on which a clip is watched, cut, and put together with others.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui::{
    self, Align, Align2, Button, Color32, CursorIcon, FontId, Id, Key, Layout, Painter, Pos2, Rect,
    Response, RichText, Sense, Stroke, StrokeKind, UiBuilder, ViewportCommand, pos2, vec2,
};
use eframe::egui_wgpu::RenderState;

use crate::clock::SECOND;
use crate::edit::{Edit, Extra, History, Part, Piece, Side, What, new_text, title};
use crate::effects::Effects;
use crate::export;
use crate::extras::{self, Props};
use crate::files::Kind;
use crate::gpu::Screen;
use crate::keys::{Action, Keys};
use crate::layout::fit;
use crate::layout_menu::note;
use crate::mouse::CORNERS;
use crate::player::Player;
use crate::settings_page::red;
use crate::shelf::Clip;
use crate::theme::{self, Icon, Suit};
use crate::thumbnails::Thumbnails;

/// Everything fits in a window of this size.
const LEAST: egui::Vec2 = vec2(720.0, 440.0);
const GAP: f32 = 8.0;
const TOP: f32 = 34.0;
const SIDE: f32 = 236.0;
/// The parts of the timeline: the times, the pieces, and a row of extras.
const RULER: f32 = 20.0;
const PIECES: f32 = 54.0;
const ROW: f32 = 24.0;
/// Room before the start and after the end of the timeline.
const EDGE: f32 = 12.0;
/// How wide the ends are that can be dragged.
const HANDLE: f32 = 9.0;
/// How many points a second takes at most.
const CLOSEST: f32 = 240.0;
/// Extras jump to the ends of others from this far away.
const SNAPS: f32 = 7.0;
/// How long a picture lasts, for going one further.
const PICTURE: i64 = SECOND / 60;

const COLORS: [[u8; 3]; 6] = [
    [255, 255, 255],
    [255, 214, 102],
    [255, 112, 146],
    [134, 182, 255],
    [150, 226, 160],
    [28, 24, 48],
];

/// Something the editor cannot do by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    Leave,
    Save,
    CancelSaving,
    Choose(Kind),
}

pub struct Around<'a> {
    pub keys: &'a Keys,
    /// The clips that can be added.
    pub clips: &'a [Clip],
    pub thumbnails: &'a mut Thumbnails,
    pub volume: &'a mut f32,
    pub muted: &'a mut bool,
    /// How much is done of a clip that is being saved.
    pub saving: Option<f32>,
}

pub struct Editor {
    edit: Edit,
    /// The edit without a change that is just being made, such as a drag that is not over yet.
    settled: Edit,
    /// What the player knows.
    sent: Edit,
    history: History,
    /// What needs no saving: the edit at the start, or as it was saved last.
    kept: Edit,
    player: Player,
    screen: Screen,
    props: Props,
    selected: Option<Part>,
    /// How much closer the timeline is than it would be if it just fitted.
    zoom: f32,
    /// How many points a second takes.
    scale: f32,
    drag: Option<Drag>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

/// What the mouse is doing.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Drag {
    /// Moves the end of a piece, which was at a place in its clip when the mouse was at `x`.
    Trim { place: i64, x: f32 },
    /// Takes a piece to where another one is.
    Move { to: usize },
    /// Moves an extra in time, or one end of it. The mouse holds it so long after that end.
    Slide { held: i64 },
    /// Moves an extra in the picture. The mouse holds it so far from its middle.
    Place { extra: usize, held: egui::Vec2 },
    /// Changes the size of an extra. It had a size when the mouse was so far from its middle.
    Resize { extra: usize, size: f32, away: f32 },
}

impl Editor {
    pub fn new(
        gpu: &RenderState,
        edit: Edit,
        wake: Arc<dyn Fn() + Send + Sync>,
        volume: f32,
    ) -> Self {
        let call = wake.clone();
        Self {
            settled: edit.clone(),
            sent: edit.clone(),
            kept: edit.clone(),
            history: History::default(),
            player: Player::start(edit.clone(), volume, move || call()),
            screen: Screen::new(&gpu.device),
            props: Props::default(),
            selected: None,
            zoom: 1.0,
            scale: 1.0,
            drag: None,
            edit,
            wake,
        }
    }

    /// Goes on with an edit that was never saved.
    pub fn unsaved(mut self) -> Self {
        self.kept = Edit::default();
        self
    }

    pub fn free(self, gpu: &RenderState) {
        self.screen.free(gpu);
        self.props.free(gpu);
    }

    pub fn edit(&self) -> &Edit {
        &self.edit
    }

    /// Whether something would be lost.
    pub fn is_unsaved(&self) -> bool {
        self.edit != self.kept && !self.edit.pieces.is_empty()
    }

    /// From now on this needs no saving.
    pub fn keep(&mut self, saved: Edit) {
        self.kept = saved;
    }

    pub fn is_playing(&self) -> bool {
        self.player.is_playing()
    }

    pub fn pause(&self) {
        self.player.pause();
    }

    pub fn set_volume(&self, volume: f32) {
        self.player.set_volume(volume);
    }

    /// Fetches the newest pictures. Has to be called before each drawing.
    pub fn refresh(&mut self, gpu: &RenderState) {
        if let Some(picture) = self.player.take_picture() {
            self.screen.show(gpu, &picture, &Effects::default());
        }
        let wake = self.wake.clone();
        self.props.refresh(gpu, &self.edit, move || wake());
    }

    /// Adds another clip after the last one.
    pub fn add_piece(&mut self, piece: Piece) {
        self.edit.add(piece);
        self.selected = Some(Part::Piece(self.edit.pieces.len() - 1));
        self.settle();
    }

    /// Adds something from the moment on that is shown now.
    pub fn add_extra(&mut self, what: What) {
        if !self.edit.pieces.is_empty() {
            let i = self.edit.add_extra(what, self.player.time());
            self.select(Part::Extra(i));
            self.settle();
        }
    }

    pub fn act(&mut self, action: Action) {
        match action {
            Action::Play if self.player.is_playing() => self.player.pause(),
            Action::Play => self.player.play(),
            Action::Split => {
                if let Some(second) = self.edit.split(self.player.time()) {
                    self.selected = Some(Part::Piece(second));
                }
            }
            Action::Remove => {
                if let Some(part) = self.selected.take() {
                    self.edit.remove(part);
                }
            }
            Action::Undo | Action::Redo => {
                self.settle();
                if action == Action::Undo {
                    self.history.undo(&mut self.edit);
                } else {
                    self.history.redo(&mut self.edit);
                }
                self.settled = self.edit.clone();
                self.tell_player();
            }
            _ => return,
        }
        self.settle();
    }

    fn select(&mut self, part: Part) {
        self.selected = Some(part);
        // Something that cannot be seen could not be moved.
        if let Part::Extra(i) = part {
            let extra = &self.edit.extras[i];
            if !(extra.from..extra.to).contains(&self.player.time()) {
                self.player.go_to(extra.from);
            }
        }
    }

    fn tell_player(&mut self) {
        if self.edit != self.sent {
            self.sent = self.edit.clone();
            self.player.use_edit(&self.edit);
        }
    }

    /// Makes what has changed since the last time one step that can be undone.
    fn settle(&mut self) {
        if self.edit != self.settled {
            let before = std::mem::replace(&mut self.settled, self.edit.clone());
            self.history.remember(before);
        }
        self.tell_player();
        self.check_selection();
    }

    /// What is selected may be gone.
    fn check_selection(&mut self) {
        self.selected = self.selected.filter(|part| match *part {
            Part::Piece(i) => i < self.edit.pieces.len(),
            Part::Extra(i) => i < self.edit.extras.len(),
        });
    }

    pub fn show(&mut self, ui: &mut egui::Ui, area: Rect, around: &mut Around) -> Option<Request> {
        if area.width() < LEAST.x || area.height() < LEAST.y {
            return too_small(ui, area);
        }
        self.steps(ui.ctx());
        self.check_selection();
        let area = area.shrink(GAP);
        let rows = self.edit.rows().into_iter().max().map_or(0, |last| last + 1);
        // More rows than these get lower instead of taking the place of the picture.
        let row = (ROW * 4.0 / rows.max(1) as f32).min(ROW);
        let timeline = RULER + PIECES + row * rows as f32 + 2.0 * GAP + 8.0;
        let timeline = area.with_min_y(area.bottom() - timeline);
        let transport = Rect::from_min_max(
            pos2(area.left(), timeline.top() - GAP - 28.0),
            pos2(area.right(), timeline.top() - GAP),
        );
        let middle = Rect::from_min_max(
            area.min + vec2(0.0, TOP + 2.0),
            pos2(area.right(), transport.top() - GAP),
        );
        let request = self.top(ui, area.with_max_y(area.top() + TOP), around);
        self.preview(ui, middle.with_max_x(middle.right() - SIDE - GAP));
        let name = match self.selected {
            Some(Part::Piece(_)) => (Suit::Spade, "Clip"),
            Some(Part::Extra(i)) => match self.edit.extras[i].what {
                What::Text { .. } => (Suit::Heart, "Text"),
                What::Picture { .. } => (Suit::Diamond, "Picture"),
                What::Sound { .. } => (Suit::Heart, "Sound"),
            },
            None => (Suit::Diamond, "Editing"),
        };
        let side = middle.with_min_x(middle.right() - SIDE);
        theme::card(ui, side, name, |ui| {
            let inside = ui.max_rect().with_max_y(side.bottom() - 8.0);
            ui.scope_builder(UiBuilder::new().max_rect(inside), |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("details")
                    .auto_shrink(false)
                    .show(ui, |ui| self.details(ui, around.keys));
            });
        });
        let choose = self.transport(ui, transport, around);
        self.timeline(ui, timeline, row, around.thumbnails);

        // Moving a slider or writing a text is one change, however many pictures it takes.
        let busy = ui.ctx().input(|input| input.pointer.any_down());
        if busy || ui.ctx().egui_wants_keyboard_input() {
            self.tell_player();
        } else {
            self.settle();
        }
        request.or(choose)
    }

    /// The arrow keys go from picture to picture.
    fn steps(&self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        let steps = ctx.input(|input| {
            let of = |key| input.num_presses(key) as i64;
            of(Key::ArrowRight) - of(Key::ArrowLeft)
        });
        if steps != 0 {
            self.player.pause();
            self.player.go_to(self.player.time() + steps * PICTURE);
        }
    }

    /// The line with the name and the button that saves.
    fn top(&mut self, ui: &mut egui::Ui, area: Rect, around: &Around) -> Option<Request> {
        let mut request = None;
        let keys = around.keys;
        let font = theme::story_font(ui.ctx(), 27.0);
        let name = match &self.edit.pieces[..] {
            [] => "Nothing".into(),
            [first, rest @ ..] if rest.iter().all(|piece| piece.file == first.file) => {
                title(&first.file)
            }
            pieces => format!("{} clips together", files(pieces).len()),
        };
        let middle = area.shrink2(vec2(230.0, 0.0));
        let painter = ui.painter().with_clip_rect(middle);
        painter.text(
            middle.center(),
            Align2::CENTER_CENTER,
            name,
            font,
            theme::colors(ui.ctx()).on_floor.text,
        );
        ui.scope_builder(UiBuilder::new().max_rect(area), |ui| {
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let back = Button::new((Icon::Back.text(ui.ctx()), "Library"));
                if ui.add(back.min_size(vec2(90.0, 26.0))).clicked() {
                    request = Some(Request::Leave);
                }
                for (icon, action, can, help) in [
                    (Icon::Undo, Action::Undo, self.history.can_undo(), "Undo"),
                    (Icon::Redo, Action::Redo, self.history.can_redo(), "Redo"),
                ] {
                    let button = Button::new(icon.text(ui.ctx())).min_size(vec2(30.0, 26.0));
                    let can = can || (action == Action::Undo && self.edit != self.settled);
                    let button = ui.add_enabled(can, button);
                    if button.on_hover_text(keys.with_hint(help, action)).clicked() {
                        self.act(action);
                    }
                }
            });
        });
        ui.scope_builder(UiBuilder::new().max_rect(area), |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| match around.saving {
                Some(done) => {
                    let colors = theme::colors(ui.ctx());
                    if ui.button("Cancel").clicked() {
                        request = Some(Request::CancelSaving);
                    }
                    ui.add(egui::ProgressBar::new(done).desired_width(90.0).fill(colors.chosen));
                    let percent = format!("Saving… {:.0} %", done * 100.0);
                    ui.label(RichText::new(percent).color(colors.on_floor.text));
                }
                None => {
                    let save = red("Save as new clip").min_size(vec2(130.0, 26.0));
                    let save = ui.add_enabled(!self.edit.pieces.is_empty(), save);
                    let help = "Writes a new file. The clips you started with stay as they are.";
                    if save.on_hover_text(help).clicked() {
                        request = Some(Request::Save);
                    }
                }
            });
        });
        request
    }

    fn preview(&mut self, ui: &mut egui::Ui, area: Rect) {
        let (width, height) = self.edit.size();
        let picture = fit(vec2(width as f32, height as f32), area);
        ui.painter().rect_filled(picture, 0.0, Color32::BLACK);
        let border = Stroke::new(1.0, theme::colors(ui.ctx()).border);
        ui.painter().rect_stroke(picture, 0.0, border, StrokeKind::Outside);
        let painter = ui.painter().with_clip_rect(picture);
        let time = self.player.time();
        let message = if self.edit.pieces.is_empty() {
            Some("There is nothing left. Undo, or add a clip.".to_owned())
        } else if self.player.has_problem() {
            let piece = self.edit.find(time).map(|(i, _)| title(&self.edit.pieces[i].file));
            Some(format!("“{}” can't be read. Is it still there?", piece.unwrap_or_default()))
        } else {
            None
        };
        if let Some(message) = message {
            let font = FontId::proportional(16.0);
            let color = theme::MOONLIGHT;
            painter.text(picture.center(), Align2::CENTER_CENTER, message, font, color);
            return;
        }
        let mouse = ui.interact(picture, Id::unique("preview"), Sense::click_and_drag());
        self.grab(&mouse, &painter, picture, time);
        export::draw(&painter, picture, &self.screen, &self.edit, time, &self.props);
        if let Some((_, rect)) = self.frame(&painter, picture, time) {
            let frame = rect.expand(4.0);
            painter.rect_stroke(frame, 3.0, Stroke::new(1.5, theme::ROSE), StrokeKind::Middle);
            for corner in CORNERS {
                let at = frame.min + corner * frame.size();
                painter.circle(at, 5.0, Color32::WHITE, Stroke::new(1.5, theme::ROSE));
            }
        }
    }

    /// The selected extra and where it is, if it can be seen now.
    fn frame(&self, painter: &Painter, picture: Rect, time: i64) -> Option<(usize, Rect)> {
        let Some(Part::Extra(i)) = self.selected else { return None };
        let extra = self.edit.extras.get(i).filter(|extra| is_shown(extra, time))?;
        Some((i, extras::place(painter, &extra.what, picture, &self.props)?))
    }

    /// Lets the mouse select, move and resize what was added.
    fn grab(&mut self, mouse: &Response, painter: &Painter, picture: Rect, time: i64) {
        let Some(at) = mouse.interact_pointer_pos().or(mouse.hover_pos()) else { return };
        // The mouse has moved already when that is known to be a drag. What counts is where it began.
        let begun = mouse.ctx.input(|input| input.pointer.press_origin());
        let from = begun.filter(|_| mouse.drag_started()).unwrap_or(at);
        let corner = self.frame(painter, picture, time).filter(|(_, rect)| {
            let frame = rect.expand(4.0);
            CORNERS.iter().any(|&corner| (frame.min + corner * frame.size()).distance(from) < 12.0)
        });
        let under = (0..self.edit.extras.len()).rev().find_map(|i| {
            let extra = Some(&self.edit.extras[i]).filter(|extra| is_shown(extra, time))?;
            let rect = extras::place(painter, &extra.what, picture, &self.props)?;
            rect.expand(4.0).contains(from).then_some((i, rect))
        });
        if self.drag.is_none() && mouse.hovered() {
            let cursor = match (corner, under) {
                (Some(_), _) => CursorIcon::ResizeNwSe,
                (_, Some(_)) => CursorIcon::Grab,
                _ => CursorIcon::Default,
            };
            mouse.ctx.set_cursor_icon(cursor);
        }
        if mouse.clicked() && corner.is_none() {
            self.selected = under.map(|(i, _)| Part::Extra(i));
        }
        if mouse.drag_started() {
            self.drag = match (corner, under) {
                (Some((extra, rect)), _) => match self.edit.extras[extra].what {
                    What::Text { size, .. } | What::Picture { size, .. } => {
                        let away = rect.center().distance(from).max(1.0);
                        Some(Drag::Resize { extra, size, away })
                    }
                    What::Sound { .. } => None,
                },
                (None, Some((extra, rect))) => {
                    self.selected = Some(Part::Extra(extra));
                    Some(Drag::Place { extra, held: from - rect.center() })
                }
                _ => None,
            };
        }
        let middle = |at: Pos2| picture.min + at.to_vec2() * picture.size();
        match self.drag {
            Some(Drag::Place { extra, held }) if mouse.dragged() => {
                if let What::Text { at: place, .. } | What::Picture { at: place, .. } =
                    &mut self.edit.extras[extra].what
                {
                    let to = (at - held - picture.min) / picture.size();
                    // The middle is where most people want things to be.
                    let near = |value: f32, size: f32| {
                        if (value - 0.5).abs() * size < SNAPS { 0.5 } else { value.clamp(0.0, 1.0) }
                    };
                    *place = pos2(near(to.x, picture.width()), near(to.y, picture.height()));
                }
            }
            Some(Drag::Resize { extra, size: before, away }) if mouse.dragged() => {
                if let What::Text { at: place, size, .. } | What::Picture { at: place, size, .. } =
                    &mut self.edit.extras[extra].what
                {
                    *size = (before * middle(*place).distance(at) / away).clamp(0.02, 1.5);
                }
            }
            _ => {}
        }
        if mouse.drag_stopped() {
            self.drag = None;
        }
    }

    /// What can be changed about the selected part.
    fn details(&mut self, ui: &mut egui::Ui, keys: &Keys) {
        ui.add_space(4.0);
        let mut action = None;
        match self.selected {
            None => {
                let help = "Click a part of the timeline to change it.";
                ui.label(help);
                for (text, what) in [
                    ("Trim", "Drag the ends of a clip."),
                    (
                        "Cut",
                        "Go to a moment and click Split. Do it again at the end of the part \
                             you don't want, and delete that part.",
                    ),
                    ("Put together", "Add more clips, and drag them into the right order."),
                    (
                        "Decorate",
                        "Add text, pictures and music. In the picture you can drag them \
                                  and their corners.",
                    ),
                ] {
                    theme::heading(ui, text);
                    note(ui, what, false);
                }
            }
            Some(Part::Piece(i)) => {
                let last = self.edit.pieces.len() - 1;
                let piece = &mut self.edit.pieces[i];
                ui.add(egui::Label::new(title(&piece.file)).truncate());
                let (length, whole) = (moment(piece.duration()), moment(piece.length));
                note(ui, &format!("{length} of {whole}"), false);
                theme::heading(ui, "Loudness");
                volume(ui, &mut piece.volume, 2.0);
                let is_whole = piece.from == 0 && piece.to == piece.length;
                theme::heading(ui, "Place");
                ui.horizontal(|ui| {
                    let earlier = ui.add_enabled(i > 0, Button::new("Earlier")).clicked();
                    let later = ui.add_enabled(i < last, Button::new("Later")).clicked();
                    if earlier || later {
                        let to = if earlier { i - 1 } else { i + 1 };
                        self.edit.move_piece(i, to);
                        self.selected = Some(Part::Piece(to));
                    }
                });
                ui.add_space(6.0);
                let whole = Button::new("Use the whole clip again");
                if ui.add_enabled(!is_whole, whole).clicked() {
                    self.edit.trim(i, Side::End, i64::MAX);
                    self.edit.trim(i, Side::Start, 0);
                }
                action = remove(ui, keys);
            }
            Some(Part::Extra(i)) => {
                let extra = &mut self.edit.extras[i];
                let (from, to) = (moment(extra.from), moment(extra.to));
                match &mut extra.what {
                    What::Text { text, size, color, story, .. } => {
                        let edit = egui::TextEdit::multiline(text).desired_rows(2);
                        ui.add(edit.desired_width(f32::INFINITY));
                        theme::tick(ui, story, "Storybook letters");
                        theme::heading(ui, "Size");
                        share(ui, size, 0.03..=0.5);
                        theme::heading(ui, "Color");
                        ui.horizontal(|ui| {
                            for choice in COLORS {
                                swatch(ui, color, choice);
                            }
                            theme::color_button(ui, color).on_hover_text("Any color");
                        });
                    }
                    What::Picture { file, size, .. } => {
                        ui.add(egui::Label::new(title(file)).truncate());
                        if self.props.is_broken(file) {
                            note(ui, "This picture can't be read. Is it still there?", true);
                        }
                        theme::heading(ui, "Size");
                        share(ui, size, 0.03..=1.5);
                    }
                    What::Sound { file, volume: loud, .. } => {
                        ui.add(egui::Label::new(title(file)).truncate());
                        theme::heading(ui, "Loudness");
                        volume(ui, loud, 2.0);
                    }
                }
                theme::heading(ui, "Time");
                note(ui, &format!("From {from} to {to}. Drag its ends in the timeline."), false);
                action = remove(ui, keys);
            }
        }
        if let Some(action) = action {
            self.act(action);
        }
    }

    /// The buttons between the picture and the timeline.
    fn transport(&mut self, ui: &mut egui::Ui, area: Rect, around: &mut Around) -> Option<Request> {
        let mut request = None;
        let ctx = ui.ctx().clone();
        let keys = around.keys;
        let inks = theme::colors(&ctx).on_floor;
        ui.scope_builder(UiBuilder::new().max_rect(area), |ui| {
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let playing = self.player.is_playing();
                let (icon, help) =
                    if playing { (Icon::Pause, "Pause") } else { (Icon::Play, "Play") };
                let play = Button::new(icon.text(&ctx).size(15.0)).min_size(vec2(40.0, 26.0));
                let play = ui.add(play).on_hover_text(keys.with_hint(help, Action::Play));
                if play.clicked() {
                    self.act(Action::Play);
                }
                let time = moment(self.player.time());
                let text = format!("{time} / {}", moment(self.edit.length()));
                let text = RichText::new(text).color(inks.text).size(14.0);
                ui.add_sized(vec2(112.0, 20.0), egui::Label::new(text));
                let split = ui.button("Split");
                let help = "Cuts the clip in two at this moment";
                if split.on_hover_text(keys.with_hint(help, Action::Split)).clicked() {
                    self.act(Action::Split);
                }
                ui.add_space(8.0);
                let clip = ui.button("+ Clip");
                if self.add_menu(&clip, around) {
                    request = Some(Request::Choose(Kind::Video));
                }
                if ui.button("+ Text").clicked() {
                    self.add_extra(new_text());
                }
                if ui.button("+ Picture").clicked() {
                    request = Some(Request::Choose(Kind::Picture));
                }
                if ui.button("+ Music").on_hover_text("Any music or sound").clicked() {
                    request = Some(Request::Choose(Kind::Sound));
                }
            });
        });
        ui.scope_builder(UiBuilder::new().max_rect(area), |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().slider_width = 70.0;
                let closest = self.closest(area.width());
                let zoom = egui::Slider::new(&mut self.zoom, 1.0..=closest.max(1.01));
                let zoom = zoom.logarithmic(true).show_value(false);
                ui.add(zoom).on_hover_text("How close the timeline is (Ctrl and mouse wheel)");
                ui.label(RichText::new("Zoom").color(inks.text));
                if area.width() < 860.0 {
                    // The same is in the controls of the viewer.
                    return;
                }
                ui.add_space(6.0);
                let volume = egui::Slider::new(around.volume, 0.0..=1.0).show_value(false);
                ui.add_enabled(!*around.muted, volume);
                let mut speaker = Icon::Speaker.text(&ctx).size(15.0);
                if *around.muted {
                    speaker = speaker.strikethrough().color(inks.red);
                } else {
                    speaker = speaker.color(inks.text);
                }
                let speaker = ui.add(Button::new(speaker).frame(false));
                if speaker.on_hover_text(keys.with_hint("Mute", Action::Mute)).clicked() {
                    *around.muted = !*around.muted;
                }
            });
        });
        request
    }

    /// The clips that can be added. Returns true if the person wants another file.
    fn add_menu(&mut self, button: &Response, around: &mut Around) -> bool {
        let (mut other, mut chosen) = (false, None);
        egui::Popup::from_toggle_button_response(button).show(|ui| {
            ui.set_width(300.0);
            other = ui.button("Another video…").clicked();
            theme::heading(ui, "From the library");
            egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                for clip in around.clips {
                    let size = vec2(ui.available_width(), 40.0);
                    let (row, response) = ui.allocate_exact_size(size, Sense::click());
                    if !ui.is_rect_visible(row) {
                        continue;
                    }
                    let colors = theme::colors(ui.ctx());
                    let mut inks = colors.on_card;
                    if response.hovered() {
                        ui.painter().rect_filled(row, 4.0, colors.button);
                        inks = colors.on_button;
                    }
                    let facts = around.thumbnails.facts(&clip.path).flatten();
                    let small = Rect::from_min_size(row.min + vec2(3.0, 2.0), vec2(64.0, 36.0));
                    ui.painter().rect_filled(small, 3.0, Color32::BLACK);
                    let Some(facts) = facts else { continue };
                    let time = cover(facts.length);
                    if let Some(picture) = around.thumbnails.picture(&clip.path, time, COVER) {
                        let shape = fit(picture.resolution_vec2(), small);
                        egui::Image::from_texture(picture).paint_at(ui, shape);
                    }
                    let text = row.with_min_x(small.right() + 8.0);
                    let painter = ui.painter().with_clip_rect(text);
                    let font = FontId::proportional;
                    let name = title(&clip.path);
                    painter.text(
                        text.min + vec2(0.0, 5.0),
                        Align2::LEFT_TOP,
                        name,
                        font(13.0),
                        inks.text,
                    );
                    let under = text.left_bottom() - vec2(0.0, 4.0);
                    let length = moment(facts.length);
                    painter.text(under, Align2::LEFT_BOTTOM, length, font(12.0), inks.faint);
                    if response.clicked()
                        && let Some(size) = facts.size
                    {
                        chosen = Some(Piece::new(clip.path.clone(), facts.length, size));
                    }
                }
            });
        });
        if let Some(piece) = chosen {
            self.add_piece(piece);
        }
        other
    }

    /// How close the timeline can be in a window of this width.
    fn closest(&self, width: f32) -> f32 {
        (CLOSEST / self.fitting(width)).max(1.0)
    }

    /// How many points a second takes if everything just fits.
    fn fitting(&self, width: f32) -> f32 {
        let seconds = self.edit.length().max(SECOND / 2) as f32 / SECOND as f32;
        ((width - 2.0 * EDGE) / seconds).min(CLOSEST)
    }

    fn timeline(&mut self, ui: &mut egui::Ui, area: Rect, row: f32, thumbnails: &mut Thumbnails) {
        let colors = theme::colors(ui.ctx());
        ui.painter().rect_filled(area, 8.0, colors.night);
        ui.painter().rect_stroke(area, 8.0, Stroke::new(1.0, colors.border), StrokeKind::Inside);
        let inside = area.shrink2(vec2(2.0, 4.0));
        let pointer = ui.ctx().pointer_latest_pos().filter(|at| inside.contains(*at));
        let (closer, wheel) = ui.input(|input| (input.zoom_delta(), input.smooth_scroll_delta()));
        // While a piece is made shorter, the others must not grow under the mouse.
        let before = self.scale;
        if self.drag.is_none() {
            if pointer.is_some() {
                self.zoom *= closer;
            }
            self.zoom = self.zoom.clamp(1.0, self.closest(inside.width()));
            self.scale = self.fitting(inside.width()) * self.zoom;
        }
        let id = Id::unique("timeline");
        let known = |ctx: &egui::Context| ctx.data(|data| data.get_temp::<f32>(id)).unwrap_or(0.0);
        let mut offset = known(ui.ctx());
        if let Some(at) = pointer.filter(|_| self.scale != before) {
            // What is under the mouse stays there.
            let seconds = (at.x - inside.left() + offset - EDGE) / before;
            offset = seconds * self.scale + EDGE - (at.x - inside.left());
        } else if pointer.is_some() && closer == 1.0 {
            offset -= wheel.y;
        }
        let length = self.edit.length();
        let width = 2.0 * EDGE + length as f32 / SECOND as f32 * self.scale;
        let offset = offset.clamp(0.0, (width - inside.width()).max(0.0));
        ui.scope_builder(UiBuilder::new().max_rect(inside), |ui| {
            let scroll = egui::ScrollArea::horizontal()
                .id_salt("timeline")
                .auto_shrink(false)
                .horizontal_scroll_offset(offset)
                .show(ui, |ui| {
                    let size = vec2(width.max(inside.width()), inside.height() - 8.0);
                    let (whole, _) = ui.allocate_exact_size(size, Sense::hover());
                    self.strips(ui, whole, row, thumbnails);
                });
            let mut offset = scroll.state.clamped_offset().x;
            // Follows what is being played.
            if self.player.is_playing() && width > inside.width() {
                let at = EDGE + self.player.time() as f32 / SECOND as f32 * self.scale;
                if at < offset || at > offset + inside.width() - 30.0 {
                    offset = at - 30.0;
                }
            }
            ui.ctx().data_mut(|data| data.insert_temp(id, offset));
        });
    }

    /// Everything on the timeline. `whole` is all of it, of which only a part may be in sight.
    fn strips(&mut self, ui: &mut egui::Ui, whole: Rect, row: f32, thumbnails: &mut Thumbnails) {
        let (scale, left) = (self.scale, whole.left() + EDGE);
        let x = |time: i64| left + time as f32 / SECOND as f32 * scale;
        let when = |x: f32| ((x - left) / scale * SECOND as f32) as i64;
        let id = Id::unique("strips");
        let pointer = ui.ctx().pointer_latest_pos();
        let ruler = whole.with_max_y(whole.top() + RULER);

        // The empty parts of the timeline work like the ruler.
        let seek = ui.interact(whole, id.with("ruler"), Sense::click_and_drag());
        if (seek.is_pointer_button_down_on() || seek.clicked())
            && let Some(at) = seek.interact_pointer_pos()
        {
            self.player.go_to(when(at.x));
            if seek.clicked() && at.y > ruler.bottom() {
                self.selected = None;
            }
        }
        paint_ruler(ui.painter(), ruler, left, scale, self.edit.length());

        let top = ruler.bottom();
        let mut start = 0;
        for i in 0..self.edit.pieces.len() {
            let piece = self.edit.pieces[i].clone();
            let end = start + piece.duration();
            let rect = Rect::from_min_max(
                pos2(x(start), top + 1.0),
                pos2(x(end).max(x(start) + 2.0), top + PIECES - 3.0),
            );
            let begun = start;
            start = end;
            let part = Part::Piece(i);
            let (body, ends) = handles(ui, rect, id.with(("piece", i)));
            if ui.is_rect_visible(rect) {
                film(ui, rect.shrink2(vec2(0.5, 0.0)), &piece, scale, thumbnails);
                let selected = self.selected == Some(part);
                border(ui.painter(), rect, selected, body.hovered());
                name(ui.painter(), rect, &title(&piece.file));
            }
            if body.clicked() {
                self.selected = Some(part);
                if let Some(at) = pointer {
                    self.player.go_to(when(at.x));
                }
            }
            if body.drag_started() {
                (self.selected, self.drag) = (Some(part), Some(Drag::Move { to: i }));
            }
            if body.dragged()
                && let Some(at) = pointer
            {
                let to = self.edit.find(when(at.x)).map_or(i, |(to, _)| to);
                self.drag = Some(Drag::Move { to });
                let held = Rect::from_center_size(at, vec2(rect.width().min(120.0), 34.0));
                let to_rect = |to: usize| {
                    let start = self.edit.start_of(to);
                    (x(start), x(start + self.edit.pieces[to].duration()))
                };
                let front = ui.ctx().layer_painter(egui::LayerId::new(
                    egui::Order::Tooltip,
                    Id::unique("held piece"),
                ));
                front.rect_filled(held, 5.0, theme::BLUE.gamma_multiply(0.7));
                name(&front, held, &title(&piece.file));
                if to != i {
                    let at = if to < i { to_rect(to).0 } else { to_rect(to).1 };
                    let line = Stroke::new(4.0, theme::ROSE);
                    front.vline(at, rect.y_range().expand(3.0), line);
                }
                ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            }
            if body.drag_stopped()
                && let Some(Drag::Move { to }) = self.drag.take()
            {
                self.edit.move_piece(i, to);
                self.selected = Some(Part::Piece(to));
                self.tell_player();
                self.player.go_to(self.edit.start_of(to));
            }
            for (end, side) in ends.iter().zip([Side::Start, Side::End]) {
                let Some(at) = pointer else { continue };
                if end.drag_started() {
                    let place = if side == Side::Start { piece.from } else { piece.to };
                    let x = ui.input(|input| input.pointer.press_origin()).unwrap_or(at).x;
                    (self.selected, self.drag) = (Some(part), Some(Drag::Trim { place, x }));
                    self.player.pause();
                }
                if end.dragged()
                    && let Some(Drag::Trim { place, x }) = self.drag
                {
                    // From how it was, because what a short piece loses must come back with it.
                    self.edit = self.settled.clone();
                    let place = place + ((at.x - x) / scale * SECOND as f32) as i64;
                    self.edit.trim(i, side, place);
                    self.tell_player();
                    let last = self.edit.pieces[i].duration() - PICTURE;
                    self.player.go_to(begun + if side == Side::Start { 0 } else { last });
                }
                if end.drag_stopped() {
                    self.drag = None;
                }
            }
        }

        let rows = self.edit.rows();
        for i in 0..self.edit.extras.len() {
            let extra = self.edit.extras[i].clone();
            let line = top + PIECES + row * rows[i] as f32;
            let rect = Rect::from_min_max(
                pos2(x(extra.from), line),
                pos2(x(extra.to).max(x(extra.from) + 4.0), line + row - 3.0),
            );
            let part = Part::Extra(i);
            let (body, ends) = handles(ui, rect, id.with(("extra", i)));
            let color = match extra.what {
                What::Text { .. } => theme::PINK,
                What::Picture { .. } => theme::GOLD,
                What::Sound { .. } => theme::BLUE,
            };
            ui.painter().rect_filled(rect, 4.0, color.gamma_multiply(0.85));
            border(ui.painter(), rect, self.selected == Some(part), body.hovered());
            name(ui.painter(), rect, &extra.what.name());
            if body.clicked() {
                self.select(part);
            }
            let sides = [None, Some(Side::Start), Some(Side::End)];
            for (response, side) in [&body, &ends[0], &ends[1]].into_iter().zip(sides) {
                let Some(at) = pointer else { continue };
                if response.drag_started() {
                    let from = ui.input(|input| input.pointer.press_origin()).unwrap_or(at);
                    let edge = if side == Some(Side::End) { extra.to } else { extra.from };
                    self.drag = Some(Drag::Slide { held: when(from.x) - edge });
                    self.select(part);
                }
                if response.dragged()
                    && let Some(Drag::Slide { held }) = self.drag
                {
                    self.edit = self.settled.clone();
                    let time = when(at.x) - held;
                    let near = (SNAPS / scale * SECOND as f32) as i64;
                    let playhead = self.player.time();
                    match side {
                        Some(side) => {
                            let time = snap(&self.edit, i, time, playhead, near);
                            self.edit.stretch(i, side, time);
                        }
                        None => {
                            // Whichever end is near something.
                            let length = extra.to - extra.from;
                            let from = snap(&self.edit, i, time, playhead, near);
                            let to = snap(&self.edit, i, time + length, playhead, near) - length;
                            self.edit.move_extra(i, if from == time { to } else { from });
                        }
                    }
                }
                if response.drag_stopped() {
                    self.drag = None;
                }
            }
        }

        if !self.edit.pieces.is_empty() {
            let at = x(self.player.time());
            let painter = ui.painter();
            let red = theme::colors(ui.ctx()).on_floor.red;
            painter.vline(at, (top - 6.0)..=whole.bottom(), Stroke::new(2.0, red));
            Suit::Heart.paint(painter, pos2(at, top - 8.0), 13.0, red);
        }
    }
}

/// The time near `time` where something else begins or ends, or `time` itself.
fn snap(edit: &Edit, moved: usize, time: i64, playhead: i64, near: i64) -> i64 {
    let cuts = (0..=edit.pieces.len()).map(|piece| edit.start_of(piece));
    let others = edit.extras.iter().enumerate().filter(|(i, _)| *i != moved);
    let others = others.flat_map(|(_, extra)| [extra.from, extra.to]);
    let nearest = cuts.chain(others).chain([playhead]).min_by_key(|edge| (edge - time).abs());
    nearest.filter(|edge| (edge - time).abs() <= near).unwrap_or(time)
}

fn is_shown(extra: &Extra, time: i64) -> bool {
    (extra.from..extra.to).contains(&time)
}

/// The files that the pieces come from, each once.
fn files(pieces: &[Piece]) -> Vec<&PathBuf> {
    let mut files: Vec<&PathBuf> = pieces.iter().map(|piece| &piece.file).collect();
    files.sort();
    files.dedup();
    files
}

/// Where a part of the timeline can be grabbed: in the middle, and at both ends.
fn handles(ui: &egui::Ui, rect: Rect, id: Id) -> (Response, [Response; 2]) {
    let body = ui.interact(rect, id, Sense::click_and_drag());
    if body.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::Grab);
    }
    // Even the middle of something very short can be grabbed.
    let width = HANDLE.min(rect.width() / 3.0);
    let ends = [rect.with_max_x(rect.left() + width), rect.with_min_x(rect.right() - width)];
    let mut number = 0;
    let ends = ends.map(|end| {
        number += 1;
        let end = ui.interact(end, id.with(number), Sense::drag());
        if end.hovered() || end.dragged() {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
        }
        end
    });
    (body, ends)
}

fn border(painter: &Painter, rect: Rect, selected: bool, hovered: bool) {
    let (color, width) = match (selected, hovered) {
        (true, _) => (theme::ROSE, 2.5),
        (false, true) => (Color32::WHITE, 1.5),
        (false, false) => (theme::MOONLIGHT.gamma_multiply(0.5), 1.0),
    };
    painter.rect_stroke(rect, 4.0, Stroke::new(width, color), StrokeKind::Inside);
    if selected && rect.width() > 24.0 {
        for x in [rect.left() + 1.0, rect.right() - 5.0] {
            let bar = Rect::from_min_size(pos2(x, rect.top()), vec2(4.0, rect.height()));
            painter.rect_filled(bar, 2.0, color);
        }
    }
}

/// Writes what something is called into its lower corner.
fn name(painter: &Painter, rect: Rect, name: &str) {
    let inside = rect.shrink2(vec2(7.0, 2.0)).intersect(painter.clip_rect());
    if inside.width() < 12.0 {
        return;
    }
    let painter = painter.with_clip_rect(inside);
    let font = FontId::proportional(11.0);
    let text = painter.layout_no_wrap(name.into(), font, Color32::WHITE);
    let at = pos2(inside.left() + 2.0, rect.bottom() - 2.0 - text.size().y);
    let behind = Rect::from_min_size(at - vec2(2.0, 0.0), text.size() + vec2(4.0, 0.0));
    painter.rect_filled(behind, 2.0, Color32::from_black_alpha(110));
    painter.galley(at, text, Color32::WHITE);
}

/// How wide the small pictures are: on the timeline, and to show what a clip is about.
const FRAME: usize = 128;
const COVER: usize = 160;

/// The moment that shows what a clip is about.
pub fn cover(length: i64) -> i64 {
    // One of those that are quick to find.
    length / 2 / (2 * SECOND) * (2 * SECOND)
}

/// The pictures of a piece, side by side.
fn film(ui: &egui::Ui, rect: Rect, piece: &Piece, scale: f32, thumbnails: &mut Thumbnails) {
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    painter.rect_filled(rect, 4.0, Color32::BLACK);
    let width = rect.height() * piece.size.0 as f32 / piece.size.1.max(1) as f32;
    // Every picture is from a moment that stays the same while the piece is trimmed.
    let mut step = SECOND / 4;
    while (step as f32 / SECOND as f32) * scale < width {
        step *= 2;
    }
    let x = |time: i64| rect.left() + (time - piece.from) as f32 / SECOND as f32 * scale;
    let mut time = piece.from / step * step;
    while time < piece.to {
        let (left, right) = (x(time), x(time + step));
        let seen = Rect::from_x_y_ranges(left..=right, rect.y_range());
        if painter.clip_rect().intersects(seen)
            && let Some(picture) = thumbnails.picture(&piece.file, time, FRAME)
        {
            let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            let painter = painter.with_clip_rect(painter.clip_rect().intersect(seen));
            for i in 0..((right - left) / width).ceil() as i32 {
                let at = pos2(left + i as f32 * width, rect.top());
                let one = Rect::from_min_size(at, vec2(width, rect.height()));
                painter.image(picture.id(), one, whole, Color32::WHITE);
            }
        }
        time += step;
    }
}

fn paint_ruler(painter: &Painter, ruler: Rect, left: f32, scale: f32, length: i64) {
    const STEPS: [i64; 13] = [1, 2, 5, 10, 20, 50, 100, 150, 300, 600, 1200, 3000, 6000];
    // In tenths of a second, so far apart that the times fit in between.
    let step = STEPS.into_iter().find(|step| *step as f32 / 10.0 * scale > 64.0);
    let step = step.unwrap_or(12000) * SECOND / 10;
    let seen = painter.clip_rect().intersect(ruler);
    let mut time = 0;
    while time <= length {
        let x = left + time as f32 / SECOND as f32 * scale;
        if seen.x_range().expand(50.0).contains(x) {
            let color = theme::colors(painter.ctx()).on_floor.text.gamma_multiply(0.8);
            painter.vline(x, (ruler.bottom() - 6.0)..=ruler.bottom(), Stroke::new(1.0, color));
            let text = if step % SECOND == 0 { short(time) } else { moment(time) };
            let font = FontId::proportional(11.0);
            painter.text(pos2(x + 3.0, ruler.top()), Align2::LEFT_TOP, text, font, color);
        }
        time += step;
    }
}

fn short(time: i64) -> String {
    let seconds = time / SECOND;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// A moment, exact to a tenth of a second.
pub fn moment(time: i64) -> String {
    format!("{}.{}", short(time), time / (SECOND / 10) % 10)
}

fn volume(ui: &mut egui::Ui, volume: &mut f32, most: f32) {
    let text = |value: f64, _| format!("{:.0} %", value * 100.0);
    ui.spacing_mut().slider_width = 130.0;
    ui.add(egui::Slider::new(volume, 0.0..=most).custom_formatter(text).step_by(0.01));
}

fn share(ui: &mut egui::Ui, size: &mut f32, sizes: std::ops::RangeInclusive<f32>) {
    let text = |value: f64, _| format!("{:.0} %", value * 100.0);
    ui.spacing_mut().slider_width = 130.0;
    ui.add(egui::Slider::new(size, sizes).custom_formatter(text).logarithmic(true));
}

fn swatch(ui: &mut egui::Ui, color: &mut [u8; 3], choice: [u8; 3]) {
    let (rect, response) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::click());
    let [r, g, b] = choice;
    let colors = theme::colors(ui.ctx());
    let border = if *color == choice { (2.5, colors.on_card.red) } else { (1.0, colors.border) };
    ui.painter().circle(rect.center(), 9.0, Color32::from_rgb(r, g, b), Stroke::from(border));
    if response.clicked() {
        *color = choice;
    }
}

fn remove(ui: &mut egui::Ui, keys: &Keys) -> Option<Action> {
    ui.add_space(10.0);
    let button = ui.add_sized(vec2(90.0, 24.0), red("Delete"));
    let button = button.on_hover_text(keys.with_hint("Takes it out", Action::Remove));
    button.clicked().then_some(Action::Remove)
}

fn too_small(ui: &mut egui::Ui, area: Rect) -> Option<Request> {
    let mut request = None;
    let card = Rect::from_center_size(area.center(), vec2(340.0, 160.0).min(area.size()));
    theme::card(ui, card, (Suit::Diamond, "A little more room"), |ui| {
        ui.vertical_centered(|ui| {
            ui.add_space(8.0);
            ui.label("Drink me, and the window grows large enough for editing.");
            ui.add_space(8.0);
            if ui.button("Make the window larger").clicked() {
                let size = LEAST + vec2(280.0, 200.0);
                ui.ctx().send_viewport_cmd(ViewportCommand::InnerSize(size));
            }
            if ui.button("Back to the library").clicked() {
                request = Some(Request::Leave);
            }
        });
    });
    request
}

/// What the new file of an edited clip is called.
pub fn new_name(edit: &Edit) -> String {
    let first = edit.pieces.first().map_or(String::new(), |piece| title(&piece.file));
    let name = first.split(EDITED).next().unwrap_or_default();
    format!("{name}{EDITED}")
}

const EDITED: &str = " (edited)";

/// Music is usually much louder than a game.
pub fn new_sound(file: PathBuf, length: i64) -> What {
    What::Sound { file, start: 0, length, volume: 0.5 }
}

pub fn new_picture(file: &Path) -> What {
    What::Picture { file: file.into(), at: pos2(0.5, 0.5), size: 0.3 }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use eframe::egui::{Event, Modifiers, PointerButton};

    use super::*;
    use crate::clips::VideoType;
    use crate::encoder::MediaFoundation;
    use crate::footage::tests::{Folder, SIZE, clip};
    use crate::gpu;

    /// An editor with a mouse.
    struct Stage {
        gpu: RenderState,
        ctx: egui::Context,
        editor: Editor,
        thumbnails: Thumbnails,
        window: egui::Vec2,
        time: f64,
        muted: bool,
        _media: MediaFoundation,
        _folder: Folder,
    }

    impl Stage {
        /// Two clips of three seconds.
        fn new(name: &str) -> Self {
            let media = MediaFoundation::start().unwrap();
            let folder = Folder::new(name);
            let mut edit = Edit::default();
            for name in ["a.mp4", "b.mp4"] {
                clip(&folder.0.join(name), VideoType::Mp4, 3, SIZE);
                edit.add(Piece::new(folder.0.join(name), 3 * SECOND, SIZE));
            }
            let gpu = gpu::tests::gpu();
            let mut stage = Self {
                editor: Editor::new(&gpu, edit, Arc::new(|| ()), 0.0),
                gpu,
                ctx: egui::Context::default(),
                thumbnails: Thumbnails::new(|| ()),
                window: vec2(1000.0, 640.0),
                time: 0.0,
                muted: true,
                _media: media,
                _folder: folder,
            };
            stage.frame(vec![]);
            stage.frame(vec![]);
            stage
        }

        fn frame(&mut self, events: Vec<Event>) -> Option<Request> {
            // Slow enough that two clicks never count as a double-click.
            self.time += 0.2;
            let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, self.window));
            let input =
                egui::RawInput { screen_rect, events, time: Some(self.time), ..Default::default() };
            self.editor.refresh(&self.gpu);
            self.thumbnails.refresh(&self.ctx);
            let (mut request, mut volume) = (None, 0.0);
            let mut around = Around {
                keys: &Keys::default(),
                clips: &[],
                thumbnails: &mut self.thumbnails,
                volume: &mut volume,
                muted: &mut self.muted,
                saving: None,
            };
            let editor = &mut self.editor;
            self.ctx
                .run_ui(input, |ui| {
                    let new = editor.show(ui, ui.ctx().viewport_rect(), &mut around);
                    request = new.or(request);
                })
                .textures_delta
                .clear();
            request
        }

        fn button(pos: Pos2, pressed: bool) -> Vec<Event> {
            let (button, modifiers) = (PointerButton::Primary, Modifiers::NONE);
            vec![Event::PointerButton { pos, button, pressed, modifiers }]
        }

        fn click(&mut self, at: Pos2) -> Option<Request> {
            self.frame(vec![Event::PointerMoved(at)]);
            let down = self.frame(Self::button(at, true));
            self.frame(Self::button(at, false)).or(down)
        }

        fn drag(&mut self, from: Pos2, to: Pos2) {
            self.frame(vec![Event::PointerMoved(from)]);
            self.frame(Self::button(from, true));
            for step in 1..=5 {
                let at = from + (to - from) * step as f32 / 5.0;
                self.frame(vec![Event::PointerMoved(at)]);
            }
            self.frame(Self::button(to, false));
            self.settle();
        }

        /// The places of things can only be read after they were drawn twice in the same way.
        fn settle(&mut self) {
            for _ in 0..2 {
                self.frame(vec![]);
            }
        }

        /// Where a part of the timeline is.
        fn rect(&self, kind: &str, i: usize) -> Rect {
            let id = Id::unique("strips").with((kind, i));
            self.ctx.read_response(id).unwrap().rect
        }

        fn lengths(&self) -> Vec<f32> {
            let pieces = self.editor.edit.pieces.iter();
            pieces.map(|piece| piece.duration() as f32 / SECOND as f32).collect()
        }

        fn names(&self) -> String {
            self.editor.edit.pieces.iter().map(|piece| title(&piece.file)).collect()
        }

        fn free(self) {
            self.editor.free(&self.gpu);
        }
    }

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.06
    }

    #[test]
    fn clips_are_trimmed_and_moved_with_the_mouse() {
        let mut stage = Stage::new("editor-trim");
        // The end of the first one, by a third of its length.
        let rect = stage.rect("piece", 0);
        let end = rect.right_center() - vec2(3.0, 0.0);
        stage.drag(end, end - vec2(rect.width() / 3.0, 0.0));
        assert!(near(stage.lengths()[0], 2.0), "{:?}", stage.lengths());
        assert_eq!(stage.editor.edit.pieces[0].from, 0);
        // The start of the second one.
        let rect = stage.rect("piece", 1);
        let start = rect.left_center() + vec2(3.0, 0.0);
        stage.drag(start, start + vec2(rect.width() / 3.0, 0.0));
        assert!(near(stage.lengths()[1], 2.0), "{:?}", stage.lengths());
        assert!(stage.editor.edit.pieces[1].from > 0);
        // The second one before the first.
        let (first, second) = (stage.rect("piece", 0), stage.rect("piece", 1));
        stage.drag(second.center(), first.center());
        assert_eq!(stage.names(), "ba");
        assert_eq!(stage.editor.selected, Some(Part::Piece(0)));
        // Each of these was one step.
        for expected in ["ab", "ab", "ab"] {
            stage.editor.act(Action::Undo);
            assert_eq!(stage.names(), expected);
        }
        assert_eq!(stage.lengths(), [3.0, 3.0]);
        assert!(!stage.editor.history.can_undo() && !stage.editor.is_unsaved());
        for _ in 0..3 {
            stage.editor.act(Action::Redo);
        }
        assert_eq!(stage.names(), "ba");
        assert!(stage.editor.is_unsaved());
        stage.free();
    }

    /// The end of the last clip is shown then, so playing begins again from the start.
    #[test]
    fn it_plays_after_the_end_was_trimmed() {
        let mut stage = Stage::new("editor-play");
        for round in 0..24u64 {
            let rect = stage.rect("piece", 1);
            let end = rect.right_center() - vec2(3.0, 0.0);
            stage.drag(end, end - vec2(if round % 2 == 0 { 37.0 } else { -36.0 }, 0.0));
            std::thread::sleep(Duration::from_millis(round * 13 % 50));
            stage.editor.act(Action::Play);
            let mut before = 0;
            for _ in 0..8 {
                std::thread::sleep(Duration::from_millis(15));
                stage.frame(vec![]);
                let time = stage.editor.player.time();
                assert!(stage.editor.is_playing() && time < SECOND, "round {round}: {time}");
                // The clock of the speakers may be a little behind.
                assert!(time > before - SECOND / 20, "round {round}: from {before} to {time}");
                before = time;
            }
            stage.editor.act(Action::Play);
            assert!(!stage.editor.is_playing());
        }
        stage.free();
    }

    #[test]
    fn a_part_in_the_middle_is_cut_out() {
        let mut stage = Stage::new("editor-cut");
        let rect = stage.rect("piece", 0);
        for share in [0.33, 0.67] {
            stage.click(pos2(rect.left() + rect.width() * share, rect.top() - 12.0));
            stage.editor.act(Action::Split);
            stage.settle();
        }
        assert_eq!(stage.lengths().len(), 4);
        stage.click(stage.rect("piece", 1).center());
        assert_eq!(stage.editor.selected, Some(Part::Piece(1)));
        stage.editor.act(Action::Remove);
        stage.frame(vec![]);
        let lengths = stage.lengths();
        assert!(near(lengths[0], 1.0) && near(lengths[1], 1.0), "{lengths:?}");
        assert_eq!((lengths.len(), stage.editor.selected), (3, None));
        // Without a selection nothing is deleted.
        stage.editor.act(Action::Remove);
        assert_eq!(stage.lengths().len(), 3);
        while !stage.editor.edit.pieces.is_empty() {
            stage.editor.selected = Some(Part::Piece(0));
            stage.editor.act(Action::Remove);
            stage.frame(vec![]);
        }
        stage.editor.act(Action::Split);
        stage.editor.act(Action::Play);
        stage.editor.add_extra(new_text());
        stage.frame(vec![]);
        assert!(!stage.editor.is_unsaved() && !stage.editor.is_playing());
        stage.free();
    }

    #[test]
    fn extras_are_moved_in_the_picture_and_in_time() {
        let mut stage = Stage::new("editor-extras");
        stage.editor.add_extra(new_text());
        stage.settle();
        let preview = stage.ctx.read_response(Id::unique("preview")).unwrap().rect;
        let spot = |x: f32, y: f32| preview.min + vec2(x, y) * preview.size();
        let text = |stage: &Stage| match stage.editor.edit.extras[0].what {
            What::Text { at, size, .. } => (at, size),
            _ => panic!("it was a text"),
        };
        let (at, size) = text(&stage);
        stage.drag(spot(at.x, at.y), spot(0.3, 0.3));
        let (at, _) = text(&stage);
        assert!((at - pos2(0.3, 0.3)).length() < 0.02, "{at:?}");
        // By one corner, away from the middle.
        let ctx = stage.ctx.clone();
        let painter = Painter::new(ctx, egui::LayerId::background(), preview);
        let (_, frame) = stage.editor.frame(&painter, preview, 0).unwrap();
        let corner = frame.right_bottom() + vec2(4.0, 4.0);
        stage.drag(corner, corner + (corner - frame.center()));
        let (_, larger) = text(&stage);
        assert!((larger / size - 2.0).abs() < 0.15, "{size} {larger}");

        let rect = stage.rect("extra", 0);
        let second = stage.rect("piece", 0).width() / 3.0;
        let end = rect.right_center() - vec2(3.0, 0.0);
        stage.drag(end, end - vec2(second * 3.5, 0.0));
        let time = |stage: &Stage| {
            let extra = &stage.editor.edit.extras[0];
            [extra.from, extra.to].map(|time| time as f32 / SECOND as f32)
        };
        assert!(near(time(&stage)[1], 1.5), "{:?}", time(&stage));
        let middle = stage.rect("extra", 0).center();
        stage.drag(middle, middle + vec2(second * 2.0, 0.0));
        assert!(near(time(&stage)[0], 2.0) && near(time(&stage)[1], 3.5), "{:?}", time(&stage));
        // It jumps to where the first clip ends.
        let start = stage.rect("extra", 0).left_center() + vec2(3.0, 0.0);
        stage.drag(start, start + vec2(second - 4.0, 0.0));
        assert_eq!(stage.editor.edit.extras[0].from, 3 * SECOND);
        // A click beside it selects nothing.
        stage.editor.player.go_to(0);
        stage.click(spot(0.9, 0.9));
        assert_eq!(stage.editor.selected, None);
        stage.free();
    }

    #[test]
    fn every_button_can_be_clicked() {
        let mut stage = Stage::new("editor-buttons");
        let mut requests = Vec::new();
        let start = stage.editor.edit.clone();
        let (mut texts, mut splits, mut played, mut sound) = (0, 0, false, false);
        let piece = stage.rect("piece", 0);
        // Both rows of buttons, from left to right.
        for y in [GAP + TOP / 2.0, piece.top() - RULER - GAP - 18.0] {
            for x in (12..990).step_by(14) {
                stage.editor.player.pause();
                stage.editor.player.go_to(SECOND);
                requests.extend(stage.click(pos2(x as f32, y)));
                texts += usize::from(stage.editor.edit.extras.len() > start.extras.len());
                splits += usize::from(stage.editor.edit.pieces.len() > start.pieces.len());
                played |= stage.editor.is_playing();
                sound |= !stage.muted;
                (stage.editor.edit, stage.muted) = (start.clone(), true);
                stage.editor.zoom = 1.0;
                egui::Popup::close_all(&stage.ctx);
                stage.frame(vec![]);
            }
        }
        requests.dedup();
        use Request::{Choose, Leave, Save};
        let expected = [Leave, Save, Choose(Kind::Picture), Choose(Kind::Sound)];
        assert_eq!(requests, expected);
        assert!(texts > 0 && splits > 0 && played && sound, "{texts} {splits} {played} {sound}");

        stage.window = vec2(500.0, 300.0);
        stage.frame(vec![]);
        let clicked: Vec<_> =
            (90..290).step_by(6).filter_map(|y| stage.click(pos2(250.0, y as f32))).collect();
        assert!(clicked.contains(&Leave));
        stage.free();
    }

    #[test]
    fn clips_come_into_sight() {
        let mut stage = Stage::new("editor-film");
        let start = Instant::now();
        while stage.editor.screen.image().is_none() || stage.thumbnails.is_waiting() {
            stage.frame(vec![]);
            assert!(start.elapsed() < Duration::from_secs(10), "it never came");
            std::thread::sleep(Duration::from_millis(5));
        }
        stage.free();
    }

    #[test]
    fn times_and_names_are_easy_to_read() {
        assert_eq!(moment(0), "0:00.0");
        assert_eq!(moment(75 * SECOND + SECOND / 2), "1:15.5");
        let mut edit = Edit::default();
        edit.add(Piece::new("D:/Game 1.mp4".into(), SECOND, SIZE));
        assert_eq!(new_name(&edit), "Game 1 (edited)");
        edit.pieces[0].file = "D:/Game 1 (edited) (2).mp4".into();
        assert_eq!(new_name(&edit), "Game 1 (edited)");
        assert_eq!(cover(3 * SECOND), 0);
        assert_eq!(cover(30 * SECOND), 14 * SECOND);
    }
}
