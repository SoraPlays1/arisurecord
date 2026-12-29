//! What an edited clip is made of. The clips themselves are never changed: an edit only says which
//! parts of them come after each other, and what is added.

use std::path::{Path, PathBuf};

use eframe::egui::{Pos2, pos2};
use serde::{Deserialize, Serialize};

use crate::clock::SECOND;

/// Nothing can be made shorter than this. It is three pictures.
pub const SHORTEST: i64 = SECOND / 20;
/// How long a text or a picture stays at first.
const USUAL_LENGTH: i64 = 5 * SECOND;
/// How many steps can be undone.
const STEPS: usize = 200;

/// A part of a clip.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Piece {
    pub file: PathBuf,
    /// How long the whole clip is.
    pub length: i64,
    /// The size of its pictures.
    pub size: (u32, u32),
    /// Where the part begins and ends in the clip.
    pub from: i64,
    pub to: i64,
    pub volume: f32,
}

impl Piece {
    pub fn new(file: PathBuf, length: i64, size: (u32, u32)) -> Self {
        Self { file, length, size, from: 0, to: length, volume: 1.0 }
    }

    pub fn duration(&self) -> i64 {
        self.to - self.from
    }
}

/// Something that is added to the clips.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Extra {
    /// When it begins and ends in the edited clip.
    pub from: i64,
    pub to: i64,
    pub what: What,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum What {
    Text {
        text: String,
        /// Where its middle is, as a share of the picture.
        at: Pos2,
        /// How high a line is, as a share of the picture's height.
        size: f32,
        color: [u8; 3],
        /// Whether it looks like in an old storybook.
        story: bool,
    },
    Picture {
        file: PathBuf,
        at: Pos2,
        /// How wide it is, as a share of the picture's width.
        size: f32,
    },
    Sound {
        file: PathBuf,
        /// Which part of the file is heard first.
        start: i64,
        /// How long the whole file is.
        length: i64,
        volume: f32,
    },
}

impl What {
    fn is_sound(&self) -> bool {
        matches!(self, Self::Sound { .. })
    }

    /// What the timeline calls it.
    pub fn name(&self) -> String {
        match self {
            Self::Text { text, .. } => text.lines().next().unwrap_or_default().into(),
            Self::Picture { file, .. } | Self::Sound { file, .. } => title(file),
        }
    }
}

/// A file's name without its kind.
pub fn title(file: &Path) -> String {
    file.file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Edit {
    pub pieces: Vec<Piece>,
    /// Those further back lie on top of the others.
    pub extras: Vec<Extra>,
}

/// What the person has picked to change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Piece(usize),
    Extra(usize),
}

/// One of the two ends of a piece or an extra.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Start,
    End,
}

impl Edit {
    /// The size of the finished video: that of the largest clip in it.
    pub fn size(&self) -> (u32, u32) {
        let sizes = self.pieces.iter().map(|piece| piece.size);
        sizes.max_by_key(|size| size.0 * size.1).unwrap_or((1920, 1080))
    }

    pub fn length(&self) -> i64 {
        self.pieces.iter().map(Piece::duration).sum()
    }

    /// When a piece begins in the edited clip.
    pub fn start_of(&self, piece: usize) -> i64 {
        self.pieces.iter().take(piece).map(Piece::duration).sum()
    }

    /// The piece that is shown at `time`, and the place in its clip. At the very end that is still
    /// the last one.
    pub fn find(&self, time: i64) -> Option<(usize, i64)> {
        let mut start = 0;
        for (i, piece) in self.pieces.iter().enumerate() {
            let end = start + piece.duration();
            if time < end || i + 1 == self.pieces.len() {
                let place = piece.from + time.max(0) - start;
                return Some((i, place.min(piece.to - 1)));
            }
            start = end;
        }
        None
    }

    /// Adds a piece at the end. The first one decides nothing: every piece keeps its own shape.
    pub fn add(&mut self, piece: Piece) {
        self.pieces.push(piece);
    }

    /// Cuts the piece at `time` in two. Returns the second part, unless there is nothing to cut.
    pub fn split(&mut self, time: i64) -> Option<usize> {
        let (i, place) = self.find(time)?;
        let piece = &mut self.pieces[i];
        if place - piece.from < SHORTEST || piece.to - place < SHORTEST {
            return None;
        }
        let second = Piece { from: place, ..piece.clone() };
        piece.to = place;
        self.pieces.insert(i + 1, second);
        Some(i + 1)
    }

    pub fn remove(&mut self, part: Part) {
        match part {
            Part::Piece(i) if i < self.pieces.len() => {
                let start = self.start_of(i);
                let piece = self.pieces.remove(i);
                self.close_gap(start, piece.duration());
            }
            Part::Extra(i) if i < self.extras.len() => {
                self.extras.remove(i);
            }
            _ => {}
        }
    }

    /// Moves one end of a piece to another place in its clip. Everything after it moves along.
    pub fn trim(&mut self, i: usize, side: Side, place: i64) {
        let start = self.start_of(i);
        let Some(piece) = self.pieces.get_mut(i) else { return };
        // `at` is where the edited clip loses or gains a part.
        let (at, longer) = match side {
            Side::Start => {
                let place = place.clamp(0, piece.to - SHORTEST);
                let longer = piece.from - place;
                piece.from = place;
                (start, longer)
            }
            Side::End => {
                let place = place.clamp(piece.from + SHORTEST, piece.length);
                let longer = place - piece.to;
                piece.to = place;
                (start + piece.duration() - longer.max(0), longer)
            }
        };
        if longer < 0 { self.close_gap(at, -longer) } else { self.make_room(at, longer) }
    }

    /// Puts a piece in another place. What was added to its picture goes with it.
    pub fn move_piece(&mut self, from: usize, to: usize) {
        if from >= self.pieces.len() || to >= self.pieces.len() || from == to {
            return;
        }
        let homes: Vec<_> = self.extras.iter().map(|extra| self.home(extra)).collect();
        let piece = self.pieces.remove(from);
        self.pieces.insert(to, piece);
        for (i, home) in homes.into_iter().enumerate() {
            let Some((piece, after)) = home else { continue };
            // Where the piece it belongs to is now.
            let piece = match piece {
                _ if piece == from => to,
                _ if from < piece && piece <= to => piece - 1,
                _ if to <= piece && piece < from => piece + 1,
                _ => piece,
            };
            let start = self.start_of(piece) + after;
            let extra = &mut self.extras[i];
            (extra.from, extra.to) = (start, start + extra.to - extra.from);
        }
    }

    /// The piece that an extra begins in, and how long after its start. Sound belongs to none.
    fn home(&self, extra: &Extra) -> Option<(usize, i64)> {
        let (i, place) = self.find(extra.from).filter(|_| !extra.what.is_sound())?;
        Some((i, place - self.pieces[i].from))
    }

    /// Keeps the extras with what they belong to after a part was cut out.
    fn close_gap(&mut self, at: i64, missing: i64) {
        let new = |time: i64| if time <= at { time } else { (time - missing).max(at) };
        for extra in &mut self.extras {
            let duration = extra.to - extra.from;
            extra.from = new(extra.from);
            // Music plays on over a cut.
            extra.to = if extra.what.is_sound() { extra.from + duration } else { new(extra.to) };
        }
        let end = self.length();
        self.extras.retain(|extra| extra.to - extra.from >= SHORTEST && extra.from < end);
    }

    /// The same after something has come in between.
    fn make_room(&mut self, at: i64, new: i64) {
        for extra in &mut self.extras {
            if extra.from >= at && new > 0 {
                (extra.from, extra.to) = (extra.from + new, extra.to + new);
            }
        }
    }

    /// Adds something from `time` on. It stays a few seconds, and sound until it is over.
    pub fn add_extra(&mut self, what: What, time: i64) -> usize {
        let end = self.length();
        let from = time.clamp(0, (end - SECOND).max(0));
        let duration = match &what {
            What::Sound { length, start, .. } => length - start,
            _ => USUAL_LENGTH,
        };
        self.extras.push(Extra { from, to: (from + duration).min(end), what });
        self.extras.len() - 1
    }

    /// Lets an extra begin at another time.
    pub fn move_extra(&mut self, i: usize, from: i64) {
        let end = self.length();
        let Some(extra) = self.extras.get_mut(i) else { return };
        let duration = extra.to - extra.from;
        let from = from.clamp(0, (end - SHORTEST).max(0));
        (extra.from, extra.to) = (from, from + duration);
    }

    /// Moves one end of an extra to another time.
    pub fn stretch(&mut self, i: usize, side: Side, time: i64) {
        let end = self.length();
        let Some(extra) = self.extras.get_mut(i) else { return };
        match (side, &mut extra.what) {
            (Side::Start, What::Sound { start, .. }) => {
                // What is cut off at the start is not heard, and the rest stays where it is.
                let earliest = (extra.from - *start).max(0);
                let time = time.clamp(earliest, extra.to - SHORTEST);
                *start += time - extra.from;
                extra.from = time;
            }
            (Side::Start, _) => extra.from = time.clamp(0, extra.to - SHORTEST),
            (Side::End, what) => {
                let latest = match what {
                    What::Sound { start, length, .. } => extra.from + *length - *start,
                    _ => end,
                };
                extra.to = time.clamp(extra.from + SHORTEST, latest.max(extra.from + SHORTEST));
            }
        }
    }

    /// The row of the timeline in which each extra is drawn, so that none covers another.
    pub fn rows(&self) -> Vec<usize> {
        let mut ends: Vec<i64> = Vec::new();
        let mut rows = vec![0; self.extras.len()];
        let mut order: Vec<usize> = (0..rows.len()).collect();
        order.sort_by_key(|&i| self.extras[i].from);
        for i in order {
            let extra = &self.extras[i];
            let free = ends.iter().position(|&end| end <= extra.from);
            rows[i] = free.unwrap_or(ends.len());
            if rows[i] == ends.len() {
                ends.push(0);
            }
            ends[rows[i]] = extra.to;
        }
        rows
    }
}

/// What an edit was before each change.
#[derive(Default)]
pub struct History {
    past: Vec<Edit>,
    future: Vec<Edit>,
}

impl History {
    /// Remembers how it was before a change.
    pub fn remember(&mut self, before: Edit) {
        if self.past.last() != Some(&before) {
            self.past.push(before);
        }
        if self.past.len() > STEPS {
            self.past.remove(0);
        }
        self.future.clear();
    }

    pub fn can_undo(&self) -> bool {
        !self.past.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.future.is_empty()
    }

    pub fn undo(&mut self, edit: &mut Edit) {
        if let Some(before) = self.past.pop() {
            self.future.push(std::mem::replace(edit, before));
        }
    }

    pub fn redo(&mut self, edit: &mut Edit) {
        if let Some(after) = self.future.pop() {
            self.past.push(std::mem::replace(edit, after));
        }
    }
}

/// A new text, in the middle of the lower part.
pub fn new_text() -> What {
    let (text, at) = ("Your text".into(), pos2(0.5, 0.82));
    What::Text { text, at, size: 0.1, color: [255; 3], story: false }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: i64 = SECOND;

    fn piece(name: &str, seconds: i64) -> Piece {
        Piece::new(name.into(), seconds * S, (1920, 1080))
    }

    fn text(from: i64, to: i64) -> Extra {
        Extra { from: from * S, to: to * S, what: new_text() }
    }

    fn music(from: i64, to: i64) -> Extra {
        let what = What::Sound { file: "m.mp3".into(), start: 0, length: 100 * S, volume: 1.0 };
        Extra { from: from * S, to: to * S, what }
    }

    /// Two clips, a and b, of 10 and 20 seconds.
    fn two() -> Edit {
        Edit { pieces: vec![piece("a", 10), piece("b", 20)], extras: Vec::new() }
    }

    fn times(edit: &Edit) -> Vec<(i64, i64)> {
        edit.extras.iter().map(|extra| (extra.from / S, extra.to / S)).collect()
    }

    #[test]
    fn moments_are_found_in_their_clips() {
        let edit = two();
        assert_eq!(edit.length(), 30 * S);
        assert_eq!(edit.find(0), Some((0, 0)));
        assert_eq!(edit.find(10 * S - 1), Some((0, 10 * S - 1)));
        assert_eq!(edit.find(10 * S), Some((1, 0)));
        assert_eq!(edit.find(99 * S), Some((1, 20 * S - 1)));
        assert_eq!(edit.find(-5), Some((0, 0)));
        assert_eq!(Edit::default().find(0), None);
    }

    #[test]
    fn a_part_can_be_cut_out() {
        let mut edit = two();
        edit.extras = vec![text(1, 2), text(3, 5), text(4, 12), text(15, 18), music(2, 30)];
        assert_eq!(edit.split(3 * S), Some(1));
        assert_eq!(edit.split(6 * S), Some(2));
        assert_eq!(edit.split(6 * S), None, "there is a cut already");
        assert_eq!(edit.split(6 * S + SHORTEST - 1), None, "too little would be left");
        assert_eq!(edit.length(), 30 * S);
        edit.remove(Part::Piece(1));
        assert_eq!(edit.length(), 27 * S);
        assert_eq!(edit.find(3 * S), Some((1, 6 * S)));
        // The text in the cut is gone, the one across it is shorter, and the rest comes earlier.
        assert_eq!(times(&edit), [(1, 2), (3, 9), (12, 15), (2, 30)]);
        // Nothing left is nothing left.
        while !edit.pieces.is_empty() {
            edit.remove(Part::Piece(0));
        }
        assert_eq!((edit.length(), edit.extras.len()), (0, 0));
        edit.remove(Part::Piece(0));
        edit.remove(Part::Extra(3));
    }

    #[test]
    fn ends_can_be_moved_and_put_back() {
        let mut edit = two();
        edit.extras = vec![text(1, 3), text(12, 14)];
        edit.trim(0, Side::Start, 2 * S);
        assert_eq!((edit.length(), times(&edit)), (28 * S, vec![(0, 1), (10, 12)]));
        edit.trim(0, Side::End, 6 * S);
        assert_eq!((edit.length(), times(&edit)), (24 * S, vec![(0, 1), (6, 8)]));
        edit.trim(0, Side::End, 99 * S);
        assert_eq!((edit.length(), times(&edit)), (28 * S, vec![(0, 1), (10, 12)]));
        edit.trim(0, Side::Start, -S);
        assert_eq!((edit.length(), times(&edit)), (30 * S, vec![(2, 3), (12, 14)]));
        // Something is always left.
        edit.trim(1, Side::Start, 99 * S);
        edit.trim(1, Side::End, 0);
        assert_eq!(edit.pieces[1].duration(), SHORTEST);
        edit.trim(7, Side::End, 0);
    }

    #[test]
    fn pieces_change_places_with_what_is_on_them() {
        let mut edit = two();
        edit.add(piece("c", 5));
        edit.extras = vec![text(1, 2), text(11, 12), text(31, 33), music(0, 35)];
        edit.move_piece(0, 2);
        let names = |edit: &Edit| edit.pieces.iter().map(|p| title(&p.file)).collect::<String>();
        assert_eq!(names(&edit), "bca");
        assert_eq!(times(&edit), [(26, 27), (1, 2), (21, 23), (0, 35)]);
        edit.move_piece(2, 0);
        assert_eq!(names(&edit), "abc");
        assert_eq!(times(&edit), [(1, 2), (11, 12), (31, 33), (0, 35)]);
        edit.move_piece(0, 3);
        assert_eq!(names(&edit), "abc");
    }

    #[test]
    fn extras_stay_within_the_clip() {
        let mut edit = two();
        let i = edit.add_extra(new_text(), 28 * S);
        assert_eq!(times(&edit), [(28, 30)]);
        edit.move_extra(i, 3 * S);
        edit.stretch(i, Side::End, 9 * S);
        edit.stretch(i, Side::Start, -S);
        assert_eq!(times(&edit), [(0, 9)]);
        edit.stretch(i, Side::End, 99 * S);
        assert_eq!(times(&edit), [(0, 30)]);
        edit.stretch(i, Side::Start, 99 * S);
        assert_eq!(edit.extras[i].to - edit.extras[i].from, SHORTEST);

        // Sound has a length of its own.
        let what = What::Sound { file: "m.mp3".into(), start: 0, length: 8 * S, volume: 1.0 };
        let i = edit.add_extra(what, 4 * S);
        assert_eq!(times(&edit)[i], (4, 12));
        edit.stretch(i, Side::Start, 6 * S);
        let start = |edit: &Edit| match edit.extras[i].what {
            What::Sound { start, .. } => start / S,
            _ => -1,
        };
        assert_eq!((times(&edit)[i], start(&edit)), ((6, 12), 2));
        edit.stretch(i, Side::End, 99 * S);
        assert_eq!(times(&edit)[i], (6, 12));
        edit.stretch(i, Side::Start, 0);
        assert_eq!((times(&edit)[i], start(&edit)), ((4, 12), 0));
    }

    #[test]
    fn extras_do_not_cover_each_other_in_the_timeline() {
        let edit = Edit { extras: vec![text(5, 9), text(0, 6), text(6, 7), text(9, 10)], ..two() };
        assert_eq!(edit.rows(), [1, 0, 0, 0]);
    }

    #[test]
    fn changes_can_be_undone() {
        let (mut edit, mut history) = (two(), History::default());
        history.undo(&mut edit);
        assert_eq!(edit, two());
        history.remember(edit.clone());
        edit.remove(Part::Piece(0));
        let after = edit.clone();
        history.undo(&mut edit);
        assert_eq!(edit, two());
        assert!(!history.can_undo() && history.can_redo());
        history.redo(&mut edit);
        assert_eq!(edit, after);
        history.undo(&mut edit);
        // Another change makes the undone one unreachable.
        history.remember(edit.clone());
        edit.split(S);
        assert!(!history.can_redo());
    }
}
