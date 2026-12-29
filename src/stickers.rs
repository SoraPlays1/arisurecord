//! Pictures people put on top of everything, such as a logo or a drawing.

use std::collections::HashMap;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};

use eframe::egui::{Pos2, Rect, TextureId, Vec2, pos2, vec2};
use eframe::egui_wgpu::RenderState;
use image::{ImageResult, RgbaImage, imageops};
use serde::{Deserialize, Serialize};

use crate::gpu::Sheet;
use crate::layout::{Dragged, STICKS, Scene, Shape, part, stick};
use crate::picture_folder::{Event, PictureFolder, multiply_alpha, read_picture};

/// A picture and where it goes, as it is remembered between runs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Sticker {
    /// The picture's file name.
    pub name: PathBuf,
    pub shown: bool,
    /// None until the picture has been loaded once, because its size decides where it starts.
    pub placed: Option<Placed>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Placed {
    /// 1 is as large as fits on the stage.
    pub size: f32,
    pub at: Dragged,
}

impl Placed {
    /// The smallest and largest `size`.
    pub const SIZES: RangeInclusive<f32> = 0.02..=1.0;

    fn full_size(shape: Shape, stage: Rect) -> Vec2 {
        let seen = shape.size * shape.visible.size();
        shape.size * (stage.size() / seen).min_elem()
    }

    pub fn rect(&self, shape: Shape, scene: &Scene) -> Rect {
        let size = Self::full_size(shape, scene.stage) * self.size;
        self.at.rect(size, shape.visible, scene)
    }

    /// Moves the picture so that `grabbed`, a point of it, comes to the mouse.
    pub fn drag(&mut self, shape: Shape, scene: &Scene, grabbed: Pos2, mouse: Pos2) {
        let size = Self::full_size(shape, scene.stage) * self.size;
        let rect = Rect::from_min_size(mouse - size * grabbed.to_vec2(), size);
        let rect = stick(rect, shape.visible, scene.stage);
        self.at = Dragged::new(rect, shape.visible, scene.stage);
    }

    /// Changes the size so that `corner` comes as near to `target` as the picture's shape allows.
    /// The opposite corner stays where it is. Corners go from (0, 0) to (1, 1).
    pub fn resize(&mut self, shape: Shape, scene: &Scene, corner: Vec2, target: Pos2) {
        let stage = scene.stage;
        let rect = self.rect(shape, scene);
        let seen = part(rect, shape.visible);
        let fixed = seen.min + seen.size() * (Vec2::splat(1.0) - corner);
        let diagonal = seen.min + seen.size() * corner - fixed;
        let mut scale = (target - fixed).dot(diagonal) / diagonal.length_sq();

        let edges = stage.min + stage.size() * corner - fixed;
        let to_edge = |edge: f32, side: f32| (edge / side, (edge - scale * side).abs());
        let (scale_x, off_x) = to_edge(edges.x, diagonal.x);
        let (scale_y, off_y) = to_edge(edges.y, diagonal.y);
        let (near, off) = if off_x < off_y { (scale_x, off_x) } else { (scale_y, off_y) };
        if off < STICKS {
            scale = near;
        }

        let size = (self.size * scale).clamp(*Self::SIZES.start(), *Self::SIZES.end());
        let scale = size / self.size;
        let rect = Rect::from_min_size(fixed + (rect.min - fixed) * scale, rect.size() * scale);
        *self = Self { size, at: Dragged::new(rect, shape.visible, stage) };
    }
}

/// How finely an [`Art`] knows where it is see-through.
const CELLS: u32 = 64;
/// Pixels fainter than this, such as the end of a soft shadow, do not count as part of the picture.
const FAINT: u8 = 24;
/// Larger pictures would only take up memory.
const LARGEST: u32 = 4096;

/// The picture in several sizes, each half as large as the one before, and ready to be drawn. A small
/// one looks much better than a large one that is shrunk while drawing.
pub fn in_sizes(mut picture: RgbaImage) -> Vec<RgbaImage> {
    multiply_alpha(&mut picture);
    let mut sizes = vec![picture];
    while let Some(last) = sizes.last().filter(|last| last.width().max(last.height()) > 32) {
        let (width, height) = (last.width() / 2, last.height() / 2);
        sizes.push(imageops::thumbnail(last, width.max(1), height.max(1)));
    }
    sizes.retain(|picture| picture.width().max(picture.height()) <= LARGEST);
    sizes
}

/// A picture that was read from its file.
pub struct Art {
    pub shape: Shape,
    /// Which cells have something to see in them, row by row.
    filled: Vec<bool>,
    columns: u32,
    rows: u32,
    /// Whether it is as large as a screen and partly see-through, like a frame or a banner.
    made_for_screen: bool,
    sizes: Vec<RgbaImage>,
}

impl Art {
    pub fn load(path: &Path) -> ImageResult<Self> {
        read_picture(path).map(Self::new)
    }

    pub fn new(picture: RgbaImage) -> Self {
        let (width, height) = picture.dimensions();
        let (columns, rows) = (width.min(CELLS), height.min(CELLS));
        let mut filled = vec![false; (columns * rows) as usize];
        let (mut left, mut right, mut top, mut bottom) = (width, 0, height, 0);
        let mut empty = 0;
        for (x, y, pixel) in picture.enumerate_pixels() {
            if pixel[3] < FAINT {
                empty += 1;
                continue;
            }
            filled[(y * rows / height * columns + x * columns / width) as usize] = true;
            (left, right) = (left.min(x), right.max(x + 1));
            (top, bottom) = (top.min(y), bottom.max(y + 1));
        }
        let size = vec2(width as f32, height as f32);
        if empty == width * height {
            // Nobody can see it, but it must still be possible to get hold of it.
            filled.fill(true);
            (left, right, top, bottom) = (0, width, 0, height);
        }
        let corner = |x: u32, y: u32| (vec2(x as f32, y as f32) / size).to_pos2();
        let visible = Rect::from_min_max(corner(left, top), corner(right, bottom));

        let like_a_screen = (size.x / size.y / (16.0 / 9.0) - 1.0).abs() < 0.03;
        let made_for_screen = width >= 1280 && like_a_screen && empty > width * height / 10;

        let sizes = in_sizes(picture);
        let shape = Shape { size, visible };
        Self { shape, filled, columns, rows, made_for_screen, sizes }
    }

    /// Whether there is something to see within `reach` of a point, both as shares of the picture.
    pub fn is_filled_near(&self, point: Pos2, reach: Vec2) -> bool {
        let range = |at: f32, reach: f32, cells: u32| {
            let cell = |at: f32| (at * cells as f32).floor();
            let (first, last) =
                (cell(at - reach).max(0.0), cell(at + reach).min(cells as f32 - 1.0));
            // Beside the picture this is empty, because the last cell comes before the first.
            first as i64..=last as i64
        };
        range(point.y, reach.y, self.rows).any(|row| {
            range(point.x, reach.x, self.columns)
                .any(|column| self.filled[(row * i64::from(self.columns) + column) as usize])
        })
    }

    /// Where the picture goes when it is new, next to the ones that are already there.
    fn first_place(&self, others: &[Placed]) -> Placed {
        const SCREEN: Rect = Rect::from_min_max(Pos2::ZERO, pos2(1920.0, 1080.0));
        let visible = self.shape.visible;
        if self.made_for_screen {
            // Everything on it goes where its maker put it.
            let at = Dragged::new(SCREEN, visible, SCREEN);
            return Placed { size: visible.size().max_elem(), at };
        }
        let own_size = (self.shape.size * visible.size() / SCREEN.size()).max_elem();
        let mut at = Dragged { point: visible.center(), at: pos2(0.5, 0.5) };
        // Several new pictures should not hide each other.
        while others.iter().any(|other| (other.at.at - at.at).length() < 0.02) {
            at.at += vec2(0.04, 0.05);
        }
        Placed { size: own_size.clamp(0.15, 0.4), at }
    }
}

/// The stickers' pictures: the files people have added, and the shown ones on the graphics card.
pub struct Album {
    library: PictureFolder<Art>,
    loaded: HashMap<PathBuf, Loaded>,
    /// Why the last picture could not be added or deleted.
    failed: Option<String>,
}

/// A shown picture. Everything is empty while it is still loading.
#[derive(Default)]
struct Loaded {
    art: Option<Art>,
    /// The largest first.
    sheets: Vec<Sheet>,
    problem: Option<String>,
}

impl Album {
    pub fn new(folder: PathBuf, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let library = PictureFolder::new(folder, "Choose a picture", Art::load, wake);
        Self { library, loaded: HashMap::new(), failed: None }
    }

    /// Lets the person choose a picture, which then becomes a sticker.
    pub fn add(&mut self) {
        self.failed = None;
        self.library.add();
    }

    /// Moves a picture to the Recycle Bin. Its sticker goes as soon as that has worked.
    pub fn delete(&mut self, name: PathBuf) {
        self.failed = None;
        self.library.delete(name);
    }

    /// The file names of all pictures that were ever added, in alphabetical order.
    pub fn names(&self) -> Vec<PathBuf> {
        self.library.names()
    }

    pub fn show_folder(&self) {
        self.library.show_folder();
    }

    pub fn problem(&self) -> Option<String> {
        let broken = self.loaded.iter().find_map(|(name, loaded)| {
            let problem = loaded.problem.as_ref()?;
            Some(format!("{}: {problem}", name.display()))
        });
        self.failed.clone().or(broken)
    }

    /// Loads the pictures that are shown and forgets the others. Returns whether one was added.
    pub fn refresh(&mut self, gpu: &RenderState, stickers: &mut Vec<Sticker>) -> bool {
        let mut added = false;
        for event in self.library.events() {
            match event {
                Event::Added(name) => {
                    // The same name can now be another picture.
                    self.forget(gpu, &name);
                    match stickers.iter_mut().find(|sticker| sticker.name == name) {
                        Some(sticker) => sticker.shown = true,
                        None => stickers.push(Sticker { name, shown: true, placed: None }),
                    }
                    added = true;
                }
                Event::Deleted(name) => stickers.retain(|sticker| sticker.name != name),
                Event::Failed(problem) => self.failed = Some(problem),
                Event::Opened(name, art) => self.opened(gpu, name, art, stickers),
            }
        }

        let shown = |name: &Path| stickers.iter().any(|s| s.shown && s.name == name);
        let hidden: Vec<_> = self.loaded.keys().filter(|name| !shown(name)).cloned().collect();
        for name in hidden {
            self.forget(gpu, &name);
        }
        for sticker in stickers.iter().filter(|sticker| sticker.shown) {
            if !self.loaded.contains_key(&sticker.name) {
                self.loaded.insert(sticker.name.clone(), Loaded::default());
                self.library.open(sticker.name.clone());
            }
        }
        added
    }

    fn opened(
        &mut self,
        gpu: &RenderState,
        name: PathBuf,
        art: Result<Art, String>,
        stickers: &mut Vec<Sticker>,
    ) {
        // It may have been hidden again while it was loading.
        if !self.loaded.contains_key(&name) {
            return;
        }
        let mut art = match art {
            Ok(art) => art,
            // Whoever removed the file does not want to see it any more.
            Err(_) if !self.library.names().contains(&name) => {
                stickers.retain(|sticker| sticker.name != name);
                return;
            }
            Err(problem) => {
                self.loaded.insert(name, Loaded { problem: Some(problem), ..Loaded::default() });
                return;
            }
        };
        self.forget(gpu, &name);
        let sheets = std::mem::take(&mut art.sizes).into_iter().filter_map(|picture| {
            let mut sheet = None;
            Sheet::show(&mut sheet, gpu, picture.dimensions(), false, &picture);
            sheet
        });
        let sheets = sheets.collect();
        let others: Vec<Placed> = stickers.iter().filter_map(|sticker| sticker.placed).collect();
        if let Some(sticker) = stickers.iter_mut().find(|sticker| sticker.name == name) {
            sticker.placed.get_or_insert_with(|| art.first_place(&others));
        }
        self.loaded.insert(name, Loaded { art: Some(art), sheets, problem: None });
    }

    fn forget(&mut self, gpu: &RenderState, name: &Path) {
        for sheet in self.loaded.remove(name).into_iter().flat_map(|loaded| loaded.sheets) {
            sheet.free(gpu);
        }
    }

    /// The loaded picture of each sticker, in the same order. None if there is nothing to show.
    pub fn arts(&self, stickers: &[Sticker]) -> Vec<Option<&Art>> {
        let art = |sticker: &Sticker| {
            let loaded = self.loaded.get(&sticker.name).filter(|_| sticker.shown)?;
            loaded.art.as_ref()
        };
        stickers.iter().map(art).collect()
    }

    /// What to draw for a picture that is `width` pixels wide on the screen.
    pub fn image(&self, name: &Path, width: f32) -> Option<TextureId> {
        let sheets = &self.loaded.get(name)?.sheets;
        let enough = sheets.iter().rev().find(|sheet| sheet.image().1.x >= width);
        enough.or(sheets.first()).map(|sheet| sheet.image().0)
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};
    use std::{fs, thread};

    use image::Rgba;

    use super::*;
    use crate::layout::{Layout, arrange};

    fn solid(width: u32, height: u32) -> Art {
        Art::new(RgbaImage::from_pixel(width, height, Rgba([255; 4])))
    }

    /// Where a new picture goes in a window of 1920 by 1080.
    fn starts_at(art: &Art) -> Rect {
        let window = Rect::from_min_size(Pos2::ZERO, vec2(1920.0, 1080.0));
        let scene = arrange(window, window.size(), None, &Layout::default(), None);
        art.first_place(&[]).rect(art.shape, &scene)
    }

    fn near(actual: Rect, expected: [f32; 4]) {
        let actual = [actual.min.x, actual.min.y, actual.max.x, actual.max.y];
        let close = actual.iter().zip(expected).all(|(a, e)| (a - e).abs() < 1.0);
        assert!(close, "got {actual:?}, expected {expected:?}");
    }

    #[test]
    fn new_pictures_start_at_a_handy_size() {
        // As large as it is, but neither tiny nor in the way.
        near(starts_at(&solid(300, 324)), [810.0, 378.0, 1110.0, 702.0]);
        near(starts_at(&solid(16, 16)), [879.0, 459.0, 1041.0, 621.0]);
        near(starts_at(&solid(4000, 3000)), [672.0, 324.0, 1248.0, 756.0]);
        near(starts_at(&solid(1920, 1080)), [576.0, 324.0, 1344.0, 756.0]);
        // A banner drawn at the bottom of an empty screen goes exactly there.
        let banner = Art::new(RgbaImage::from_fn(1920, 1080, |x, y| {
            Rgba([255, 0, 0, if (100..900).contains(&x) && y >= 880 { 255 } else { 0 }])
        }));
        near(starts_at(&banner), [0.0, 0.0, 1920.0, 1080.0]);
        // The next one does not hide the first.
        let art = solid(300, 300);
        let first = art.first_place(&[]);
        let second = art.first_place(&[first]);
        let third = art.first_place(&[first, second]);
        assert!(second.at != first.at && third.at != first.at && third.at != second.at);
    }

    #[test]
    fn knows_where_it_is_see_through() {
        // A drawing in the right half, with a faint shadow around it.
        let art = Art::new(RgbaImage::from_fn(200, 100, |x, _| {
            Rgba([200, 100, 50, if x >= 100 { 128 } else { 10 }])
        }));
        assert_eq!(art.shape.visible, Rect::from_min_max(pos2(0.5, 0.0), pos2(1.0, 1.0)));
        let reach = Vec2::splat(0.02);
        assert!(art.is_filled_near(pos2(0.75, 0.5), reach));
        assert!(art.is_filled_near(pos2(0.49, 0.5), reach), "nearly there is enough");
        assert!(art.is_filled_near(pos2(1.01, 0.5), reach));
        for beside in [pos2(0.4, 0.5), pos2(1.1, 0.5), pos2(0.75, -0.1), pos2(-9.0, 9.0)] {
            assert!(!art.is_filled_near(beside, reach), "{beside:?}");
        }
        assert_eq!(art.sizes[0].get_pixel(150, 50).0, [100, 50, 25, 128]);

        // An empty picture can still be taken away again.
        let empty = Art::new(RgbaImage::new(50, 50));
        assert!(empty.is_filled_near(pos2(0.5, 0.5), reach));
        // Pictures with few pixels have no gaps between them.
        let small = solid(5, 3);
        for i in 0..100 {
            let at = i as f32 / 100.0;
            assert!(small.is_filled_near(pos2(at, 1.0 - at - 0.005), Vec2::ZERO));
        }
    }

    #[test]
    fn has_smaller_copies_of_large_pictures() {
        let widths = |art: Art| art.sizes.iter().map(RgbaImage::width).collect::<Vec<_>>();
        assert_eq!(widths(solid(300, 100)), [300, 150, 75, 37, 18]);
        assert_eq!(widths(solid(20, 20)), [20]);
        assert_eq!(widths(solid(8000, 2))[..2], [4000, 2000], "too large to be useful");
        // Fine lines turn grey, not into random stripes.
        let lines =
            RgbaImage::from_fn(64, 64, |x, _| Rgba([if x % 2 == 0 { 255 } else { 0 }, 0, 0, 255]));
        let half = &Art::new(lines).sizes[1];
        assert!(half.pixels().all(|pixel| (126..=129).contains(&pixel[0]) && pixel[3] == 255));
    }

    /// Runs with the real graphics card and a real folder.
    #[test]
    fn album_loads_what_is_shown() {
        let folder = std::env::temp_dir().join(format!("arisurecord-album-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        RgbaImage::from_pixel(400, 200, Rgba([9; 4])).save(folder.join("Logo.png")).unwrap();
        fs::write(folder.join("Broken.png"), b"not a picture").unwrap();

        let gpu = crate::gpu::tests::gpu();
        let mut album = Album::new(folder.clone(), || ());
        let new = |name: &str| Sticker { name: name.into(), shown: true, placed: None };
        let mut stickers = vec![new("Logo.png"), new("Removed.png"), new("Broken.png")];
        let wait =
            |album: &mut Album, stickers: &mut Vec<Sticker>, done: &dyn Fn(&Album) -> bool| {
                let start = Instant::now();
                while !done(album) {
                    assert!(start.elapsed() < Duration::from_secs(10), "it never loaded");
                    album.refresh(&gpu, stickers);
                    thread::sleep(Duration::from_millis(5));
                }
            };
        let logo = Path::new("Logo.png");
        wait(&mut album, &mut stickers, &|album| {
            album.image(logo, 1.0).is_some()
                && album.problem().is_some()
                && !album.loaded.contains_key(Path::new("Removed.png"))
        });
        let names: Vec<_> = stickers.iter().map(|sticker| sticker.name.as_path()).collect();
        assert_eq!(names, [logo, Path::new("Broken.png")], "removed files are forgotten");
        assert!(album.problem().unwrap().starts_with("Broken.png: That file can't be used."));
        assert!(stickers[0].placed.is_some());
        let arts = album.arts(&stickers);
        assert!(arts[0].is_some() && arts[1].is_none());

        // The copy that is drawn is never smaller than it looks on the screen.
        let sheets = &album.loaded[logo].sheets;
        let widths: Vec<f32> = sheets.iter().map(|sheet| sheet.image().1.x).collect();
        assert_eq!(widths, [400.0, 200.0, 100.0, 50.0, 25.0]);
        for (wanted, used) in [(900.0, 0), (201.0, 0), (200.0, 1), (60.0, 2), (3.0, 4)] {
            assert_eq!(album.image(logo, wanted), Some(sheets[used].image().0), "{wanted}");
        }

        // Hiding frees its memory, but its place and size are kept.
        let placed = stickers[0].placed;
        stickers[0].shown = false;
        album.refresh(&gpu, &mut stickers);
        assert!(album.image(logo, 1.0).is_none() && album.arts(&stickers)[0].is_none());
        stickers[0].shown = true;
        wait(&mut album, &mut stickers, &|album| album.image(logo, 1.0).is_some());
        assert_eq!(stickers[0].placed, placed);

        fs::remove_dir_all(&folder).unwrap();
    }
}
