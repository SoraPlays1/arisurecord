//! Draws what was added to a clip: texts and pictures. The window and the finished video both use
//! this, so they look the same.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

use eframe::egui::{
    Align, Color32, FontId, Galley, Painter, Pos2, Rect, TextureId, Vec2, pos2, text::LayoutJob,
    vec2,
};
use eframe::egui_wgpu::RenderState;
use image::RgbaImage;

use crate::edit::{Edit, Extra, What};
use crate::gpu::Sheet;
use crate::picture_folder::read_picture;
use crate::stickers::in_sizes;
use crate::theme;

type Arrived = (PathBuf, Option<Vec<RgbaImage>>);

/// The added pictures on the graphics card.
#[derive(Default)]
pub struct Props {
    /// None while a picture is loading, and empty if it cannot be read.
    loaded: HashMap<PathBuf, Option<Vec<Sheet>>>,
    arrived: Arc<Mutex<Vec<Arrived>>>,
}

impl Props {
    /// Loads the pictures that are needed now and forgets the others. `wake` is called when one has
    /// come in.
    pub fn refresh(
        &mut self,
        gpu: &RenderState,
        edit: &Edit,
        wake: impl Fn() + Clone + Send + 'static,
    ) {
        let arrived = std::mem::take(&mut *self.arrived.lock().unwrap());
        for (file, sizes) in arrived {
            self.put(gpu, file, sizes);
        }
        let needed = files(edit);
        let old: Vec<_> =
            self.loaded.keys().filter(|file| !needed.contains(file)).cloned().collect();
        for file in old {
            self.forget(gpu, &file);
        }
        for file in needed {
            if !self.loaded.contains_key(file) {
                self.loaded.insert(file.clone(), None);
                let (file, arrived, wake) = (file.clone(), self.arrived.clone(), wake.clone());
                thread::spawn(move || {
                    let sizes = read_picture(&file).ok().map(in_sizes);
                    arrived.lock().unwrap().push((file, sizes));
                    wake();
                });
            }
        }
    }

    /// Loads all pictures and waits for them.
    pub fn load(gpu: &RenderState, edit: &Edit) -> Self {
        let mut props = Self::default();
        for file in files(edit) {
            props.put(gpu, file.clone(), read_picture(file).ok().map(in_sizes));
        }
        props
    }

    fn put(&mut self, gpu: &RenderState, file: PathBuf, sizes: Option<Vec<RgbaImage>>) {
        self.forget(gpu, &file);
        let sheets = sizes.unwrap_or_default().into_iter().filter_map(|picture| {
            let mut sheet = None;
            Sheet::show(&mut sheet, gpu, picture.dimensions(), false, &picture);
            sheet
        });
        self.loaded.insert(file, Some(sheets.collect()));
    }

    fn forget(&mut self, gpu: &RenderState, file: &Path) {
        for sheet in self.loaded.remove(file).flatten().into_iter().flatten() {
            sheet.free(gpu);
        }
    }

    pub fn free(mut self, gpu: &RenderState) {
        self.refresh(gpu, &Edit::default(), || ());
    }

    /// Whether this file turned out not to be a picture.
    pub fn is_broken(&self, file: &Path) -> bool {
        matches!(self.loaded.get(file), Some(Some(sheets)) if sheets.is_empty())
    }

    /// The size of a picture, once it is there.
    fn size(&self, file: &Path) -> Option<Vec2> {
        Some(self.loaded.get(file)?.as_ref()?.first()?.image().1)
    }

    /// What to draw for a picture that will be `width` pixels wide.
    fn image(&self, file: &Path, width: f32) -> Option<TextureId> {
        let sheets = self.loaded.get(file)?.as_ref()?;
        let enough = sheets.iter().rev().find(|sheet| sheet.image().1.x >= width);
        enough.or(sheets.first()).map(|sheet| sheet.image().0)
    }
}

fn files(edit: &Edit) -> Vec<&PathBuf> {
    let file = |extra: &'_ Extra| matches!(extra.what, What::Picture { .. });
    let pictures = edit.extras.iter().filter(|extra| file(extra));
    pictures
        .filter_map(|extra| match &extra.what {
            What::Picture { file, .. } => Some(file),
            _ => None,
        })
        .collect()
}

/// A text as it is drawn in a picture of this height.
fn write(painter: &Painter, what: &What, height: f32) -> Option<Arc<Galley>> {
    let What::Text { text, size, color, story, .. } = what else { return None };
    let [r, g, b] = *color;
    let size = size * height;
    // The storybook font is much smaller than others of the same size.
    let font = if *story {
        theme::story_font(painter.ctx(), size * 1.35)
    } else {
        FontId::proportional(size * 0.8)
    };
    let mut job = LayoutJob::simple(text.clone(), font, Color32::from_rgb(r, g, b), f32::INFINITY);
    job.halign = Align::Center;
    Some(painter.layout_job(job))
}

/// Where an extra is while the clip fills `area`.
pub fn place(painter: &Painter, what: &What, area: Rect, props: &Props) -> Option<Rect> {
    let middle = |at: &Pos2| area.min + at.to_vec2() * area.size();
    match what {
        What::Text { at, .. } => {
            let size = write(painter, what, area.height())?.size();
            Some(Rect::from_center_size(middle(at), size))
        }
        What::Picture { file, at, size } => {
            let picture = props.size(file)?;
            let width = size * area.width();
            let size = vec2(width, width * picture.y / picture.x);
            Some(Rect::from_center_size(middle(at), size))
        }
        What::Sound { .. } => None,
    }
}

/// Draws everything that can be seen at `time` over a clip that fills `area`.
pub fn draw(painter: &Painter, area: Rect, edit: &Edit, time: i64, props: &Props) {
    let painter = painter.with_clip_rect(area.intersect(painter.clip_rect()));
    let shown = |extra: &&Extra| (extra.from..extra.to).contains(&time);
    for extra in edit.extras.iter().filter(shown) {
        let Some(rect) = place(&painter, &extra.what, area, props) else { continue };
        match &extra.what {
            What::Text { size, .. } => {
                let Some(text) = write(&painter, &extra.what, area.height()) else { continue };
                // Its lines are centred around the point where it is drawn.
                let at = pos2(rect.center().x, rect.top());
                // A dark edge, so that it can be read on any game.
                let edge = size * area.height() * 0.045;
                for step in 0..12u8 {
                    let around = Vec2::angled(f32::from(step) / 12.0 * std::f32::consts::TAU);
                    let dark = Color32::from_rgb(20, 16, 36);
                    painter.galley_with_override_text_color(at + around * edge, text.clone(), dark);
                }
                painter.galley(at, text, Color32::WHITE);
            }
            What::Picture { file, .. } => {
                let width = rect.width() * painter.pixels_per_point();
                if let Some(image) = props.image(file, width) {
                    let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                    painter.image(image, rect, whole, Color32::WHITE);
                }
            }
            What::Sound { .. } => {}
        }
    }
}
