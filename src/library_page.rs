//! The library: every clip the app has saved, and the way to the editor.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use eframe::egui::{
    self, Align, Align2, Button, Color32, FontId, Id, Key, Label, Layout, Rect, RichText, Sense,
    TextEdit, UiBuilder, pos2, vec2,
};
use eframe::egui_wgpu::RenderState;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};

use crate::clips::{Clips, allowed_name, free};
use crate::clock::SECOND;
use crate::edit::{Edit, Piece, title};
use crate::editor::{self, Editor, cover, moment, new_name, new_picture, new_sound};
use crate::encoder::MediaFoundation;
use crate::export::{Export, Job};
use crate::files::{self, Kind};
use crate::footage;
use crate::keys::{Action, Keys};
use crate::layout::fit;
use crate::settings_page::{red, size_text};
use crate::shelf::{Clip, Shelf, day_text};
use crate::theme::{self, Suit};
use crate::thumbnails::Thumbnails;

const GAP: f32 = 10.0;
/// The least a clip's card can be wide, and how high it is below its picture.
const CARD: f32 = 210.0;
const BELOW: f32 = 74.0;
const MARGIN: f32 = 7.0;
/// How wide the pictures are made. That is enough for the widest card.
const PICTURE: usize = 420;
/// How many edits are kept that were never saved.
const UNFINISHED: usize = 6;
/// Something may still be reading a clip that should be deleted. It never takes longer than this.
const PATIENCE: Duration = Duration::from_secs(3);

pub struct LibraryPage {
    is_open: bool,
    wake: Arc<dyn Fn() + Send + Sync>,
    shelf: Shelf,
    /// Made when the page is opened for the first time.
    thumbnails: Option<Thumbnails>,
    /// The clips with a tick, in the order in which they got it.
    ticked: Vec<PathBuf>,
    /// The clips that the person is asked about before they are deleted.
    deleting: Vec<PathBuf>,
    /// The unfinished edit that the person is asked about before it is thrown away.
    throwing: Option<Edit>,
    renaming: Option<Renaming>,
    unfinished: Vec<Edit>,
    editor: Option<Editor>,
    /// The person has left the editor, which is cleared away before the next drawing.
    leaving: bool,
    /// What the editor should begin with then.
    wanted: Option<(Edit, Begin)>,
    saving: Option<(Export, Edit)>,
    save: bool,
    volume: f32,
    arrived: Arc<Mutex<Vec<Arrived>>>,
    news: Vec<News>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Begin {
    /// Plays right away.
    Watch,
    Edit,
    /// It was changed before and never saved.
    GoOn,
}

struct Renaming {
    path: PathBuf,
    name: String,
    /// It has just begun, so the text needs the keyboard.
    is_new: bool,
}

/// Something the person should be told.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum News {
    Saved(PathBuf),
    Problem(String),
}

/// What came of a dialog or of deleting.
enum Arrived {
    Video(Piece),
    Picture(PathBuf),
    Sound(PathBuf, i64),
    Deleted(PathBuf),
    Problem(String),
}

pub struct Around<'a> {
    pub clips: &'a Clips,
    pub keys: &'a Keys,
    pub volume: &'a mut f32,
    pub muted: &'a mut bool,
    /// The window as Windows knows it.
    pub window: isize,
}

impl LibraryPage {
    /// `unfinished` is what [`Self::unfinished`] returned when the app was closed.
    pub fn new(unfinished: Vec<Edit>, wake: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            is_open: false,
            wake: Arc::new(wake),
            shelf: Shelf::default(),
            thumbnails: None,
            ticked: Vec::new(),
            deleting: Vec::new(),
            throwing: None,
            renaming: None,
            unfinished,
            editor: None,
            leaving: false,
            wanted: None,
            saving: None,
            save: false,
            volume: -1.0,
            arrived: Arc::default(),
            news: Vec::new(),
        }
    }

    pub fn is_open(&self) -> bool {
        self.is_open
    }

    pub fn is_editing(&self) -> bool {
        self.is_open && self.editor.is_some()
    }

    /// Whether a clip can be heard, so that the game should not.
    pub fn is_playing(&self) -> bool {
        self.editor.as_ref().is_some_and(Editor::is_playing)
    }

    pub fn toggle(&mut self) {
        self.is_open = !self.is_open;
        self.shelf.look_again();
        if let Some(editor) = &self.editor {
            editor.pause();
        }
        (self.renaming, self.deleting) = (None, Vec::new());
    }

    /// Goes one step back, out of the editor or out of the library.
    pub fn back(&mut self) {
        let was_asked = !std::mem::take(&mut self.deleting).is_empty();
        if self.renaming.take().is_some() | self.throwing.take().is_some() | was_asked {
            return;
        }
        if self.editor.is_some() { self.leaving = true } else { self.toggle() }
    }

    /// Keys that only mean something in the editor.
    pub fn act(&mut self, action: Action) {
        if let Some(editor) = self.editor.as_mut().filter(|_| self.is_open) {
            editor.act(action);
        }
    }

    /// The app has finished writing this clip.
    pub fn saved(&mut self, clip: PathBuf) {
        self.shelf.finished(clip);
    }

    /// Edits that would be lost if they were not remembered.
    pub fn unfinished(&self) -> Vec<Edit> {
        let open = self.editor.iter().filter(|editor| editor.is_unsaved());
        open.map(|editor| editor.edit().clone()).chain(self.unfinished.iter().cloned()).collect()
    }

    /// Does what cannot wait for the next drawing. Has to be called before each of them, whether the
    /// page is open or not. `recording` is how long a recording has been going on.
    pub fn refresh(
        &mut self,
        ctx: &egui::Context,
        gpu: &RenderState,
        clips: &Clips,
        recording: Option<Duration>,
        volume: f32,
    ) -> Vec<News> {
        if self.is_open {
            let wake = self.wake.clone();
            let thumbnails = self.thumbnails.get_or_insert_with(|| Thumbnails::new(move || wake()));
            let wake = self.wake.clone();
            let changed = self.shelf.refresh(|| clips.all_folders(), recording, move || wake());
            for clip in changed {
                thumbnails.forget(&clip);
            }
            thumbnails.refresh(ctx);
            // Looks again without anyone moving the mouse.
            ctx.request_repaint_after(Duration::from_secs(2));
        }
        self.receive();
        if self.leaving {
            self.leaving = false;
            self.leave(gpu);
        }
        if let Some((edit, begin)) = self.wanted.take() {
            self.leave(gpu);
            let mut editor = Editor::new(gpu, edit, self.wake.clone(), volume);
            match begin {
                Begin::Watch => editor.act(Action::Play),
                Begin::Edit => {}
                Begin::GoOn => editor = editor.unsaved(),
            }
            self.editor = Some(editor);
            self.volume = volume;
        }
        if let Some(editor) = &mut self.editor {
            if self.volume != volume {
                self.volume = volume;
                editor.set_volume(volume);
            }
            editor.refresh(gpu);
            if std::mem::take(&mut self.save) && self.saving.is_none() {
                let edit = editor.edit().clone();
                let (folder, kind) = (clips.folder(), clips.video_type);
                let path = free(&folder, &new_name(&edit), kind.extension());
                let job = Job { edit: edit.clone(), path, video_type: kind, style: clips.style() };
                let wake = self.wake.clone();
                self.saving = Some((Export::start(gpu, job, move || wake()), edit));
            }
        }
        if let Some((export, _)) = &mut self.saving {
            // Whoever looks at something else still wants to know when it is finished.
            ctx.request_repaint_after(Duration::from_millis(100));
            if let Some(result) = export.result() {
                let edit = self.saving.take().map(|(_, edit)| edit).unwrap_or_default();
                match result {
                    Ok(path) => {
                        self.shelf.finished(path.clone());
                        self.news.push(News::Saved(path));
                        self.unfinished.retain(|unfinished| *unfinished != edit);
                        if let Some(editor) = &mut self.editor {
                            editor.keep(edit);
                        }
                    }
                    Err(problem) => self.news.push(News::Problem(problem)),
                }
            }
        }
        std::mem::take(&mut self.news)
    }

    /// Clears the editor away and remembers what was not saved.
    fn leave(&mut self, gpu: &RenderState) {
        if let Some(editor) = self.editor.take() {
            let is_being_saved = self.saving.as_ref().is_some_and(|(_, e)| e == editor.edit());
            if editor.is_unsaved() && !is_being_saved {
                self.unfinished.insert(0, editor.edit().clone());
                self.unfinished.truncate(UNFINISHED);
            }
            editor.free(gpu);
            self.shelf.look_again();
        }
    }

    fn receive(&mut self) {
        let arrived = std::mem::take(&mut *self.arrived.lock().unwrap());
        for arrived in arrived {
            match (arrived, &mut self.editor) {
                (Arrived::Video(piece), Some(editor)) => editor.add_piece(piece),
                (Arrived::Video(piece), None) => self.open(vec![piece], Begin::Edit),
                (Arrived::Picture(file), Some(editor)) => editor.add_extra(new_picture(&file)),
                (Arrived::Sound(file, length), Some(editor)) => {
                    editor.add_extra(new_sound(file, length));
                }
                (Arrived::Picture(_) | Arrived::Sound(..), None) => {}
                (Arrived::Deleted(file), _) => {
                    self.ticked.retain(|ticked| *ticked != file);
                    self.shelf.look_again();
                }
                (Arrived::Problem(problem), _) => self.news.push(News::Problem(problem)),
            }
        }
    }

    fn open(&mut self, pieces: Vec<Piece>, begin: Begin) {
        self.wanted = Some((Edit { pieces, extras: Vec::new() }, begin));
        self.ticked.clear();
    }

    /// Does something that takes a while on another thread.
    fn run(&self, work: impl FnOnce() -> Option<Arrived> + Send + 'static) {
        let (arrived, wake) = (self.arrived.clone(), self.wake.clone());
        thread::spawn(move || {
            if let Some(result) = work() {
                arrived.lock().unwrap().push(result);
                wake();
            }
        });
    }

    /// Lets the person choose a file from anywhere.
    fn choose(&self, window: isize, kind: Kind) {
        let title = match kind {
            Kind::Video => "Choose a video",
            Kind::Picture => "Choose a picture",
            Kind::Sound => "Choose music or a sound",
        };
        self.run(move || {
            let file = files::choose(window, title, kind)?;
            if kind == Kind::Picture {
                return Some(Arrived::Picture(file));
            }
            // The dialog needed another kind of thread than what comes now.
            thread::spawn(move || Some(look_at(file, kind))).join().ok()?
        });
    }

    fn delete(&mut self, clips: Vec<PathBuf>) {
        for clip in clips {
            self.run(move || {
                let begun = std::time::Instant::now();
                loop {
                    let result = if clip.exists() { files::recycle(&clip) } else { Ok(()) };
                    match result {
                        Ok(()) => return Some(Arrived::Deleted(clip)),
                        Err(_) if begun.elapsed() < PATIENCE => {
                            thread::sleep(Duration::from_millis(200));
                        }
                        Err(error) => {
                            let (name, problem) = (title(&clip), error.message());
                            let text = format!("“{name}” can't be deleted: {problem}");
                            return Some(Arrived::Problem(text));
                        }
                    }
                }
            });
        }
    }

    /// Gives a clip the name that was typed. Edits that use it are told.
    fn rename(&mut self) {
        let Some(Renaming { path, name, .. }) = self.renaming.take() else { return };
        let name = allowed_name(&name, 120);
        if name.is_empty() || name == title(&path) {
            return;
        }
        let kind = path.extension().unwrap_or_default().to_string_lossy().into_owned();
        // Only other capitals are the same file for Windows, which is not in the way of itself.
        let same = name.to_lowercase() == title(&path).to_lowercase();
        let folder = path.parent().unwrap_or(Path::new(""));
        let new =
            if same { folder.join(format!("{name}.{kind}")) } else { free(folder, &name, &kind) };
        if let Err(error) = fs::rename(&path, &new) {
            let text = format!("“{}” can't be renamed: {error}", title(&path));
            self.news.push(News::Problem(text));
            return;
        }
        let pieces = self.unfinished.iter_mut().flat_map(|edit| &mut edit.pieces);
        for file in pieces.map(|piece| &mut piece.file).chain(&mut self.ticked) {
            if *file == path {
                *file = new.clone();
            }
        }
        self.shelf.finished(new);
    }

    /// Fills the whole window.
    pub fn show(&mut self, ui: &mut egui::Ui, around: &mut Around) {
        let area = ui.ctx().viewport_rect();
        theme::floor(ui.painter(), area);
        let Some(mut thumbnails) = self.thumbnails.take() else { return };
        if let Some(editor) = &mut self.editor {
            let request = editor.show(
                ui,
                area,
                &mut editor::Around {
                    keys: around.keys,
                    clips: self.shelf.clips(),
                    thumbnails: &mut thumbnails,
                    volume: around.volume,
                    muted: around.muted,
                    saving: self.saving.as_ref().map(|(export, _)| export.progress()),
                },
            );
            match request {
                Some(editor::Request::Leave) => self.leaving = true,
                Some(editor::Request::Save) => self.save = true,
                Some(editor::Request::CancelSaving) => {
                    if let Some((export, _)) = &self.saving {
                        export.cancel();
                    }
                }
                Some(editor::Request::Choose(kind)) => self.choose(around.window, kind),
                None => {}
            }
            if self.leaving || self.save {
                ui.ctx().request_repaint();
            }
        } else {
            self.shelf(ui, area, &mut thumbnails, around);
        }
        self.thumbnails = Some(thumbnails);
    }

    fn shelf(
        &mut self,
        ui: &mut egui::Ui,
        area: Rect,
        thumbnails: &mut Thumbnails,
        around: &Around,
    ) {
        let area = area.shrink(GAP);
        let top = area.with_max_y(area.top() + 34.0);
        self.top(ui, top, thumbnails, around);
        let mut rest = area.with_min_y(top.bottom() + 6.0);
        if !self.deleting.is_empty() {
            let row = rest.with_max_y(rest.top() + 34.0);
            self.ask(ui, row);
            rest.min.y = row.bottom() + 6.0;
        }
        let clips = self.shelf.clips().to_vec();
        if clips.is_empty() && self.unfinished.is_empty() {
            if self.shelf.is_ready() {
                nothing_yet(ui, rest);
            }
            return;
        }
        ui.scope_builder(UiBuilder::new().max_rect(rest), |ui| {
            egui::ScrollArea::vertical().id_salt("library").auto_shrink(false).show(ui, |ui| {
                let width = ui.available_width() - 8.0;
                let columns = ((width + GAP) / (CARD + GAP)).floor().max(1.0);
                let card = (width + GAP) / columns - GAP;
                let size = vec2(card, (card - 2.0 * MARGIN) * 9.0 / 16.0 + MARGIN + BELOW);
                let columns = columns as usize;
                // Cards can be clicked away while the others are still being drawn.
                let unfinished = self.unfinished.clone();
                let count = unfinished.len() + clips.len();
                let rows = count.div_ceil(columns);
                let whole = vec2(width, rows as f32 * (size.y + GAP));
                let (whole, _) = ui.allocate_exact_size(whole, Sense::hover());
                for i in 0..count {
                    let place = vec2((i % columns) as f32, (i / columns) as f32);
                    let at = whole.min + place * (size + vec2(GAP, GAP));
                    let card = Rect::from_min_size(at, size);
                    if !ui.is_rect_visible(card) {
                        continue;
                    }
                    match unfinished.get(i) {
                        Some(edit) => self.edit_card(ui, card, edit, thumbnails),
                        None => self.clip_card(ui, card, &clips[i - unfinished.len()], thumbnails),
                    }
                }
            });
        });
    }

    fn top(&mut self, ui: &mut egui::Ui, area: Rect, thumbnails: &mut Thumbnails, around: &Around) {
        let font = theme::story_font(ui.ctx(), 34.0);
        let inks = theme::colors(ui.ctx()).on_floor;
        let left = area.left_center() + vec2(26.0, 0.0);
        Suit::Heart.paint(ui.painter(), area.left_center() + vec2(10.0, 1.0), 16.0, inks.red);
        ui.painter().text(left, Align2::LEFT_CENTER, "Library", font, inks.text);
        ui.scope_builder(UiBuilder::new().max_rect(area), |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let close = Button::new("Close").min_size(vec2(70.0, 26.0));
                let help = around.keys.with_hint("Back to the game", Action::Library);
                if ui.add(close).on_hover_text(help).clicked() {
                    self.toggle();
                }
                if self.ticked.is_empty() {
                    if ui.button("Open folder").clicked() {
                        files::show_folder(&around.clips.folder());
                    }
                    let help = "Edits a video that is somewhere else on this PC";
                    if ui.button("Edit another video…").on_hover_text(help).clicked() {
                        self.choose(around.window, Kind::Video);
                    }
                    return;
                }
                if ui.button("Untick").clicked() {
                    self.ticked.clear();
                }
                if ui.add(red("Delete")).clicked() {
                    self.deleting = self.ticked.clone();
                }
                let pieces: Option<Vec<Piece>> =
                    self.ticked.iter().map(|clip| piece(clip, thumbnails)).collect();
                let text = match self.ticked.len() {
                    1 => "Edit 1 clip".into(),
                    count => format!("Edit {count} clips together"),
                };
                let edit = ui.add_enabled(pieces.is_some(), Button::new(text));
                let help = "Puts them one after the other, in the order you ticked them";
                if edit.on_hover_text(help).clicked()
                    && let Some(pieces) = pieces
                {
                    self.open(pieces, Begin::Edit);
                }
            });
        });
    }

    /// Asks whether the clips should really be deleted.
    fn ask(&mut self, ui: &mut egui::Ui, area: Rect) {
        ui.painter().rect_filled(area, 6.0, theme::colors(ui.ctx()).card);
        let mut answer = None;
        ui.scope_builder(UiBuilder::new().max_rect(area.shrink2(vec2(12.0, 0.0))), |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Keep").clicked() {
                    answer = Some(false);
                }
                if ui.add(red("Move to Recycle Bin")).clicked() {
                    answer = Some(true);
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    let text = match &self.deleting[..] {
                        [clip] => format!("Delete “{}”?", title(clip)),
                        clips => format!("Delete {} clips?", clips.len()),
                    };
                    ui.add(Label::new(RichText::new(text).size(14.0)).truncate());
                });
            });
        });
        if let Some(delete) = answer {
            let clips = std::mem::take(&mut self.deleting);
            if delete {
                self.delete(clips);
            }
        }
    }

    fn clip_card(
        &mut self,
        ui: &mut egui::Ui,
        card: Rect,
        clip: &Clip,
        thumbnails: &mut Thumbnails,
    ) {
        let facts = thumbnails.facts(&clip.path);
        let known = facts.flatten();
        let mut open = None;
        let colors = theme::colors(ui.ctx());
        let picture = paint_card(ui, card);
        let id = Id::unique("clip").with(&clip.path);
        let mouse = ui.interact(picture, id, Sense::click());
        if let Some(facts) = known {
            let time = cover(facts.length);
            paint_picture(ui, picture, &clip.path, time, thumbnails);
            badge(ui, picture, &moment(facts.length));
            if mouse.hovered() {
                ui.painter().rect_filled(picture, 6.0, Color32::from_black_alpha(60));
                paint_play(ui, picture);
            }
            open = mouse.on_hover_text("Watch and edit").clicked().then_some(Begin::Watch);
        } else if facts.is_some() {
            let font = FontId::proportional(13.0);
            let (text, at) = ("This clip can't be read", picture.center());
            ui.painter().text(at, Align2::CENTER_CENTER, text, font, theme::MOONLIGHT);
        }

        let mut ticked = self.ticked.contains(&clip.path);
        let corner = Rect::from_min_size(picture.min + vec2(5.0, 5.0), vec2(24.0, 24.0));
        if known.is_some() {
            ui.painter().rect_filled(corner, 5.0, colors.card.gamma_multiply(0.85));
            let tick =
                ui.put(corner.translate(vec2(2.0, 0.0)), egui::Checkbox::new(&mut ticked, ""));
            if tick.on_hover_text("Tick several clips to put them together").changed() {
                if ticked {
                    self.ticked.push(clip.path.clone());
                } else {
                    self.ticked.retain(|path| *path != clip.path);
                }
            }
        }

        let below = card.with_min_y(picture.bottom() + 3.0).shrink2(vec2(MARGIN + 1.0, 0.0));
        ui.scope_builder(UiBuilder::new().id_salt(&clip.path).max_rect(below), |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            let renaming = self.renaming.as_mut().filter(|renaming| renaming.path == clip.path);
            if let Some(renaming) = renaming {
                let text = TextEdit::singleline(&mut renaming.name).desired_width(f32::INFINITY);
                let text = ui.add(text);
                if std::mem::take(&mut renaming.is_new) {
                    text.request_focus();
                }
                if text.lost_focus() {
                    if ui.input(|input| input.key_pressed(Key::Escape)) {
                        self.renaming = None;
                    } else {
                        self.rename();
                    }
                }
            } else {
                let name = RichText::new(title(&clip.path)).size(14.0);
                ui.add(Label::new(name).truncate());
            }
            let kind = clip.path.extension().unwrap_or_default().to_string_lossy().to_uppercase();
            let facts = format!("{} · {} · {kind}", day_text(clip.saved), size_text(clip.bytes));
            let facts = RichText::new(facts).size(11.5).color(colors.on_card.faint);
            ui.add(Label::new(facts).truncate());
            ui.horizontal(|ui| {
                if ui.add_enabled(known.is_some(), Button::new("Edit")).clicked() {
                    open = Some(Begin::Edit);
                }
                if ui.button("Rename").clicked() {
                    let (path, name) = (clip.path.clone(), title(&clip.path));
                    self.renaming = Some(Renaming { path, name, is_new: true });
                }
                if ui.button("Folder").on_hover_text("Shows the file in its folder").clicked() {
                    files::show(&clip.path);
                }
                let bin = Button::new(theme::Icon::Bin.text(ui.ctx()).color(colors.on_button.red));
                if ui.add(bin).on_hover_text("Delete").clicked() {
                    self.deleting = vec![clip.path.clone()];
                }
            });
        });
        if let Some(begin) = open
            && let Some(piece) = piece(&clip.path, thumbnails)
        {
            self.open(vec![piece], begin);
        }
    }

    /// The card of an edit that was never saved.
    fn edit_card(
        &mut self,
        ui: &mut egui::Ui,
        card: Rect,
        edit: &Edit,
        thumbnails: &mut Thumbnails,
    ) {
        let picture = paint_card(ui, card);
        if let Some(piece) = edit.pieces.first() {
            let time = cover(piece.from + piece.to).clamp(0, piece.length);
            paint_picture(ui, picture, &piece.file, time, thumbnails);
        }
        badge(ui, picture, &moment(edit.length()));
        let below = card.with_min_y(picture.bottom() + 3.0).shrink2(vec2(MARGIN + 1.0, 0.0));
        let salt = ("edit", card.min.x as i32, card.min.y as i32);
        ui.scope_builder(UiBuilder::new().id_salt(salt).max_rect(below), |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.add(Label::new(RichText::new(new_name(edit)).size(14.0)).truncate());
            let is_asked = self.throwing.as_ref() == Some(edit);
            let text = if is_asked { "Really throw it away?" } else { "Not saved yet" };
            let warning = theme::colors(ui.ctx()).on_card.warning;
            ui.label(RichText::new(text).size(11.5).color(warning));
            ui.horizontal(|ui| {
                if is_asked {
                    // On the left, so that a double click on the first question does nothing bad.
                    if ui.add(red("Throw away")).clicked() {
                        self.unfinished.retain(|other| other != edit);
                        self.throwing = None;
                    } else if ui.button("Keep it").clicked() {
                        self.throwing = None;
                    }
                } else if ui.button("Go on editing").clicked() {
                    self.unfinished.retain(|other| other != edit);
                    self.wanted = Some((edit.clone(), Begin::GoOn));
                } else if ui.button("Throw away").clicked() {
                    self.throwing = Some(edit.clone());
                }
            });
        });
    }
}

/// Reads what has to be known about a file before it can be used.
fn look_at(file: PathBuf, kind: Kind) -> Arrived {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let _media = MediaFoundation::start();
    let facts = footage::facts(&file).ok().filter(|facts| facts.length > SECOND / 10);
    let name = title(&file);
    match (kind, facts) {
        (Kind::Video, Some(facts)) if facts.size.is_some() => {
            Arrived::Video(Piece::new(file, facts.length, facts.size.unwrap_or_default()))
        }
        (Kind::Sound, Some(facts)) if facts.has_sound => Arrived::Sound(file, facts.length),
        (Kind::Sound, _) => Arrived::Problem(format!("There is no sound in “{name}” to play.")),
        _ => Arrived::Problem(format!("“{name}” can't be used. Try an MP4 file.")),
    }
}

/// A clip as a piece, once its length is known.
fn piece(clip: &Path, thumbnails: &mut Thumbnails) -> Option<Piece> {
    let facts = thumbnails.facts(clip)??;
    Some(Piece::new(clip.into(), facts.length, facts.size?))
}

/// Draws an empty card and returns the place for its picture.
fn paint_card(ui: &egui::Ui, card: Rect) -> Rect {
    theme::plain_card(ui.painter(), card);
    let width = card.width() - 2.0 * MARGIN;
    let size = vec2(width, width * 9.0 / 16.0);
    let picture = Rect::from_min_size(card.min + vec2(MARGIN, MARGIN), size);
    ui.painter().rect_filled(picture, 6.0, Color32::BLACK);
    picture
}

fn paint_picture(ui: &egui::Ui, area: Rect, clip: &Path, time: i64, thumbnails: &mut Thumbnails) {
    if let Some(picture) = thumbnails.picture(clip, time, PICTURE) {
        let shape = fit(picture.resolution_vec2(), area);
        egui::Image::from_texture(picture).corner_radius(6.0).paint_at(ui, shape);
    }
}

fn paint_play(ui: &egui::Ui, area: Rect) {
    let center = area.center();
    ui.painter().circle_filled(center, 22.0, theme::QUEEN);
    let points = [vec2(-6.0, -10.0), vec2(11.0, 0.0), vec2(-6.0, 10.0)].map(|at| center + at);
    let play = egui::Shape::convex_polygon(points.into(), Color32::WHITE, egui::Stroke::NONE);
    ui.painter().add(play);
}

/// Writes a length into the corner of a picture.
fn badge(ui: &egui::Ui, picture: Rect, text: &str) {
    let text = ui.painter().layout_no_wrap(text.into(), FontId::proportional(12.0), Color32::WHITE);
    let at = picture.max - text.size() - vec2(9.0, 7.0);
    let behind = Rect::from_min_size(at, text.size()).expand2(vec2(5.0, 2.0));
    ui.painter().rect_filled(behind, 4.0, Color32::from_black_alpha(170));
    ui.painter().galley(at, text, Color32::WHITE);
}

fn nothing_yet(ui: &mut egui::Ui, area: Rect) {
    let size = vec2(380.0, 130.0).min(area.size());
    let card = Rect::from_center_size(pos2(area.center().x, area.center().y - 20.0), size);
    theme::card(ui, card, (Suit::Heart, "No clips yet"), |ui| {
        ui.vertical_centered(|ui| {
            ui.add_space(10.0);
            ui.label("Press Start Recording, or turn on the replay buffer and save a replay.");
            ui.add_space(4.0);
            ui.label("Your clips will be here, ready to watch, trim and put together.");
        });
    });
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use eframe::egui::{Event, Modifiers, PointerButton, Pos2};

    use super::*;
    use crate::clips::VideoType;
    use crate::footage::tests::{Folder, SIZE, clip};
    use crate::gpu;

    struct Stage {
        gpu: RenderState,
        ctx: egui::Context,
        page: LibraryPage,
        clips: Clips,
        time: f64,
        news: Vec<News>,
        _media: MediaFoundation,
        folder: Folder,
    }

    const WINDOW: egui::Vec2 = vec2(1000.0, 640.0);

    impl Stage {
        /// Two clips in a folder. The first one is newer.
        fn new(name: &str, unfinished: Vec<Edit>) -> Self {
            let media = MediaFoundation::start().unwrap();
            let folder = Folder::new(name);
            let clips = Clips { folder: Some(folder.0.clone()), ..Clips::default() };
            let mut page = LibraryPage::new(unfinished, || ());
            for name in ["b.mp4", "a.mp4"] {
                clip(&folder.0.join(name), VideoType::Mp4, 3, SIZE);
                page.saved(folder.0.join(name));
            }
            page.toggle();
            let (gpu, ctx) = (gpu::tests::gpu(), egui::Context::default());
            let (time, news) = (0.0, Vec::new());
            let mut stage = Self { gpu, ctx, page, clips, time, news, _media: media, folder };
            stage.until(|stage| {
                let ready = !stage.page.thumbnails.as_ref().unwrap().is_waiting();
                ready && stage.names().len() == 2
            });
            stage
        }

        /// The clips of this test. The real ones of this PC may be on the shelf too.
        fn names(&self) -> Vec<String> {
            let clips = self.page.shelf.clips().iter();
            let own = clips.filter(|clip| clip.path.starts_with(&self.folder.0));
            own.map(|clip| title(&clip.path)).collect()
        }

        fn frame(&mut self, events: Vec<Event>) {
            self.time += 0.2;
            let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, WINDOW));
            let time = Some(self.time);
            let input = egui::RawInput { screen_rect, events, time, ..Default::default() };
            let news = self.page.refresh(&self.ctx, &self.gpu, &self.clips, None, 0.0);
            self.news.extend(news);
            let (mut volume, mut muted) = (0.0, true);
            let (page, clips) = (&mut self.page, &self.clips);
            self.ctx
                .run_ui(input, |ui| {
                    if page.is_open() {
                        page.show(
                            ui,
                            &mut Around {
                                clips,
                                keys: &Keys::default(),
                                volume: &mut volume,
                                muted: &mut muted,
                                window: 0,
                            },
                        );
                    }
                })
                .textures_delta
                .clear();
        }

        fn until(&mut self, mut done: impl FnMut(&Self) -> bool) {
            let start = Instant::now();
            loop {
                self.frame(vec![]);
                if done(self) {
                    return;
                }
                assert!(start.elapsed() < Duration::from_secs(15), "it never came");
                thread::sleep(Duration::from_millis(5));
            }
        }

        fn click(&mut self, pos: Pos2) {
            self.frame(vec![Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                let (button, modifiers) = (PointerButton::Primary, Modifiers::NONE);
                self.frame(vec![Event::PointerButton { pos, button, pressed, modifiers }]);
            }
        }

        fn picture(&self, name: &str) -> Rect {
            let id = Id::unique("clip").with(self.folder.0.join(name));
            self.ctx.read_response(id).unwrap().rect
        }

        /// Everything that is written on the page, and where.
        fn texts(&mut self) -> Vec<(String, Rect)> {
            let time = Some(self.time);
            let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, WINDOW));
            let input = egui::RawInput { screen_rect, time, ..Default::default() };
            let (page, clips) = (&mut self.page, &self.clips);
            let (keys, mut volume, mut muted) = (Keys::default(), 0.0, true);
            let mut output = self.ctx.run_ui(input, |ui| {
                let (volume, muted) = (&mut volume, &mut muted);
                page.show(ui, &mut Around { clips, keys: &keys, volume, muted, window: 0 });
            });
            output.textures_delta.clear();
            let text = |shape: egui::epaint::ClippedShape| match shape.shape {
                egui::Shape::Text(text) => {
                    Some((text.galley.text().to_owned(), text.visual_bounding_rect()))
                }
                _ => None,
            };
            output.shapes.into_iter().filter_map(text).collect()
        }

        fn free(mut self) {
            self.page.leave(&self.gpu);
        }
    }

    #[test]
    fn a_clip_is_opened_edited_and_saved() {
        let mut stage = Stage::new("library-save", Vec::new());
        assert_eq!(stage.names(), ["a", "b"]);
        stage.click(stage.picture("a.mp4").center());
        stage.until(|stage| stage.page.is_editing());
        stage.until(|stage| stage.page.editor.as_ref().is_some_and(Editor::is_playing));
        // Only watching it leaves nothing behind.
        stage.page.back();
        stage.frame(vec![]);
        assert!(!stage.page.is_editing() && stage.page.unfinished().is_empty());

        stage.frame(vec![]);
        stage.click(stage.picture("b.mp4").center());
        stage.until(|stage| stage.page.is_editing());
        let editor = stage.page.editor.as_mut().unwrap();
        editor.add_extra(editor::new_picture(Path::new("gone.png")));
        assert_eq!(stage.page.unfinished().len(), 1);
        stage.page.save = true;
        stage.until(|stage| !stage.news.is_empty());
        let path = stage.folder.0.join("b (edited).mp4");
        assert_eq!(stage.news, [News::Saved(path.clone())]);
        assert!(path.exists() && stage.page.unfinished().is_empty());
        stage.page.back();
        stage.until(|stage| stage.names().len() == 3);
        stage.page.back();
        assert!(!stage.page.is_open());
        stage.free();
    }

    #[test]
    fn several_clips_are_put_together_in_order() {
        let mut stage = Stage::new("library-merge", Vec::new());
        for name in ["b.mp4", "a.mp4"] {
            stage.click(stage.picture(name).min + vec2(16.0, 17.0));
        }
        let ticked: Vec<_> = stage.page.ticked.iter().map(|clip| title(clip)).collect();
        assert_eq!(ticked, ["b", "a"]);
        // The row at the top now has other buttons.
        for x in (500..990).rev().step_by(12) {
            let before = stage.page.ticked.clone();
            stage.click(pos2(x as f32, GAP + 17.0));
            stage.frame(vec![]);
            if stage.page.is_editing() {
                break;
            }
            assert!(stage.page.deleting.is_empty() || stage.page.deleting == before);
            (stage.page.is_open, stage.page.ticked) = (true, before);
            stage.page.deleting.clear();
        }
        let editor = stage.page.editor.as_mut().expect("there was no button for it");
        let names: Vec<_> = editor.edit().pieces.iter().map(|p| title(&p.file)).collect();
        assert_eq!(names, ["b", "a"]);

        // An edit that is left comes back, also after the app was closed.
        editor.act(Action::Split);
        editor.add_extra(crate::edit::new_text());
        let edit = editor.edit().clone();
        assert_eq!(stage.page.unfinished(), std::slice::from_ref(&edit));
        stage.page.back();
        stage.frame(vec![]);
        assert_eq!(stage.page.unfinished(), std::slice::from_ref(&edit));
        stage.frame(vec![]);
        stage.page.wanted = Some((stage.page.unfinished.remove(0), Begin::GoOn));
        stage.frame(vec![]);
        assert_eq!(stage.page.unfinished(), [edit]);
        stage.free();
    }

    /// Clicks everywhere on the page, one spot at a time, and puts everything back each time.
    #[test]
    fn everything_can_be_clicked() {
        let mut edit = Edit::default();
        edit.add(Piece::new("gone.mp4".into(), 3 * SECOND, SIZE));
        let mut stage = Stage::new("library-click", vec![edit.clone()]);
        let own = |stage: &Stage| stage.folder.0.join("a.mp4");
        let (mut gone_on, mut thrown, mut opened, mut ticked) = (0, 0, 0, 0);
        let (mut renamed, mut asked, mut kept, mut closed) = (0, 0, 0, 0);
        let (mut unsure, mut kept_edit, mut watched) = (0, 0, 0);
        for round in 0..3 {
            for y in (20..320).step_by(9) {
                for x in (20..990).step_by(18) {
                    // In the second round the page asks whether a clip should be deleted, and in the
                    // third one whether the edit should be thrown away. What opens
                    // other programs is left out, and so is really deleting something.
                    let area =
                        ["Open folder", "Folder", "Edit another video…", "Move to Recycle Bin"];
                    let pos = pos2(x as f32, y as f32);
                    stage.page.deleting = if round == 1 { vec![own(&stage)] } else { vec![] };
                    stage.page.throwing = (round == 2).then(|| edit.clone());
                    let shown = stage.texts();
                    if area.iter().any(|text| {
                        shown.iter().any(|(t, r)| t == text && r.expand(14.0).contains(pos))
                    }) {
                        continue;
                    }
                    stage.click(pos);
                    let page = &mut stage.page;
                    match page.wanted.take() {
                        Some((_, Begin::Watch)) => watched += 1,
                        Some((_, Begin::Edit)) => opened += 1,
                        Some((_, Begin::GoOn)) => gone_on += 1,
                        None if page.unfinished.is_empty() => {
                            assert_eq!(round, 2, "nothing is thrown away without a question");
                            thrown += 1;
                        }
                        None if round == 2 => kept_edit += usize::from(page.throwing.is_none()),
                        None => unsure += usize::from(page.throwing.is_some()),
                    }
                    ticked += usize::from(!page.ticked.is_empty());
                    renamed += usize::from(page.renaming.is_some());
                    asked += usize::from(round == 0 && !page.deleting.is_empty());
                    kept += usize::from(round == 1 && page.deleting.is_empty());
                    closed += usize::from(!page.is_open);
                    assert!(page.saving.is_none() && page.editor.is_none());
                    (page.is_open, page.renaming) = (true, None);
                    page.ticked.clear();
                    page.unfinished = vec![edit.clone()];
                }
            }
        }
        let edits = [gone_on, thrown, unsure, kept_edit, watched];
        assert!(edits.iter().all(|count| *count > 0), "{edits:?}");
        let all = [opened, ticked, renamed, asked, kept, closed];
        assert!(all.iter().all(|count| *count > 0), "{all:?}");
        stage.free();
    }

    #[test]
    fn clips_get_another_name() {
        let mut stage = Stage::new("library-rename", Vec::new());
        let mut edit = Edit::default();
        edit.add(Piece::new(stage.folder.0.join("a.mp4"), 3 * SECOND, SIZE));
        stage.page.unfinished = vec![edit];
        let mut rename = |from: &str, name: &str| {
            let path = stage.folder.0.join(from);
            stage.page.renaming = Some(Renaming { path, name: name.into(), is_new: false });
            stage.page.rename();
            assert_eq!(stage.page.news, []);
        };
        rename("a.mp4", " Best: win? ");
        // Another clip is never replaced.
        rename("b.mp4", "best win");
        rename("Best win.mp4", "BEST win");
        rename("BEST win.mp4", "???");
        stage.until(|stage| stage.names() == ["BEST win", "best win (2)"]);
        let file = &stage.page.unfinished[0].pieces[0].file;
        assert_eq!(*file, stage.folder.0.join("BEST win.mp4"));
        stage.page.renaming = Some(Renaming {
            path: stage.folder.0.join("gone.mp4"),
            name: "new".into(),
            is_new: false,
        });
        stage.page.rename();
        assert!(matches!(&stage.page.news[..], [News::Problem(text)] if text.contains("gone")));
        stage.free();
    }

    #[test]
    fn other_files_are_looked_at_first() {
        let _media = MediaFoundation::start().unwrap();
        let folder = Folder::new("library-files");
        let path = folder.0.join("a.mov");
        clip(&path, VideoType::Mov, 1, SIZE);
        let broken = folder.0.join("b.mp3");
        fs::write(&broken, b"no music").unwrap();
        let look = |path: &Path, kind| {
            let path = path.to_path_buf();
            thread::spawn(move || look_at(path, kind)).join().unwrap()
        };
        assert!(matches!(look(&path, Kind::Video), Arrived::Video(piece) if piece.size == SIZE));
        assert!(
            matches!(look(&path, Kind::Sound), Arrived::Sound(_, length) if length > SECOND / 2)
        );
        assert!(matches!(look(&broken, Kind::Video), Arrived::Problem(_)));
        assert!(matches!(look(&broken, Kind::Sound), Arrived::Problem(_)));
    }
}
