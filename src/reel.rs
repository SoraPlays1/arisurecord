//! Runs through an edited clip: its pictures, and everything that is heard, piece after piece.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use windows::Win32::Foundation::E_FAIL;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::core::Result;

use crate::audio::RATE;
use crate::clock::SECOND;
use crate::edit::{Edit, Part, Piece, What};
use crate::footage::{Frame, PictureReader, SoundReader};
use crate::video::Picture;

/// How long before a piece begins its clip is opened, so that nothing stops in between.
const AHEAD: i64 = SECOND * 3 / 2;
/// At a cut, sound that begins or ends at once would crackle. This many frames are enough.
const FADE: i64 = RATE as i64 / 200;

/// Whether the second piece goes on exactly where the first one ends, as after a split.
fn goes_on(first: Option<&Piece>, second: Option<&Piece>) -> bool {
    first.zip(second).is_some_and(|(a, b)| a.file == b.file && a.to == b.from)
}

/// The pictures of an edited clip.
pub struct Reel {
    edit: Arc<Edit>,
    now: Option<Open>,
    /// One that was needed a moment ago, because pieces of the same clip often follow each other.
    spare: Option<Open>,
    /// The next piece, which is being opened elsewhere.
    coming: Option<(Piece, JoinHandle<Result<Open>>)>,
}

struct Open {
    file: PathBuf,
    /// The piece this was last used for.
    piece: usize,
    reader: PictureReader,
}

impl Open {
    fn new(file: &Path, piece: usize) -> Result<Self> {
        Ok(Self { file: file.into(), piece, reader: PictureReader::open(file)? })
    }
}

impl Reel {
    pub fn new(edit: Arc<Edit>) -> Self {
        Self { edit, now: None, spare: None, coming: None }
    }

    /// Goes on with a changed edit.
    pub fn use_edit(&mut self, edit: Arc<Edit>) {
        self.edit = edit;
        self.coming = None;
    }

    /// Goes to the picture that is shown at `time`. Returns whether it is another one than before.
    pub fn go_to(&mut self, time: i64) -> Result<bool> {
        let edit = self.edit.clone();
        let Some((i, place)) = edit.find(time) else {
            return Ok(self.now.take().is_some());
        };
        let piece = &edit.pieces[i];
        let mut other = false;
        if self.now.as_ref().is_none_or(|now| now.piece != i || now.file != piece.file) {
            self.turn_to(&edit, i)?;
            other = true;
        }
        let Some(now) = &mut self.now else { return Err(E_FAIL.into()) };
        let changed = now.reader.go_to(place)? || other;

        let next = edit.pieces.get(i + 1);
        if let Some(next) = next.filter(|next| !goes_on(Some(piece), Some(next)))
            && edit.start_of(i + 1) - time < AHEAD
            && self.coming.is_none()
        {
            let spare = self.spare.take_if(|spare| spare.file == next.file);
            let (piece, number) = (next.clone(), i + 1);
            let open = thread::spawn(move || {
                unsafe {
                    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                }
                let mut open = match spare {
                    Some(spare) => Open { piece: number, ..spare },
                    None => Open::new(&piece.file, number)?,
                };
                open.reader.go_to(piece.from)?;
                Ok(open)
            });
            self.coming = Some((next.clone(), open));
        }
        Ok(changed)
    }

    /// Makes the clip of another piece the one that is read.
    fn turn_to(&mut self, edit: &Edit, i: usize) -> Result<()> {
        let piece = &edit.pieces[i];
        if goes_on(i.checked_sub(1).and_then(|i| edit.pieces.get(i)), Some(piece))
            && let Some(now) = self.now.as_mut().filter(|now| now.piece + 1 == i)
        {
            now.piece = i;
            return Ok(());
        }
        let coming = self.coming.take().filter(|(coming, _)| coming == piece);
        let coming = coming.and_then(|(_, open)| open.join().ok()?.ok());
        let new = match coming.or_else(|| self.spare.take_if(|spare| spare.file == piece.file)) {
            Some(open) => Open { piece: i, ..open },
            None if self.now.as_ref().is_some_and(|now| now.file == piece.file) => {
                self.now.take().map(|now| Open { piece: i, ..now }).ok_or(E_FAIL)?
            }
            None => Open::new(&piece.file, i)?,
        };
        if let Some(old) = self.now.replace(new) {
            self.spare = Some(old);
        }
        Ok(())
    }

    /// The picture this is at.
    pub fn picture(&self) -> Option<Picture> {
        self.now.as_ref()?.reader.picture()
    }
}

/// The sound of an edited clip: that of its pieces, and everything that was added.
pub struct Band {
    edit: Arc<Edit>,
    /// None in place of a reader means that the file has no sound.
    players: Vec<(Part, PathBuf, Option<SoundReader>)>,
}

impl Band {
    pub fn new(edit: Arc<Edit>) -> Self {
        Self { edit, players: Vec::new() }
    }

    /// Goes on with a changed edit.
    pub fn use_edit(&mut self, edit: Arc<Edit>) {
        self.players.retain(|(part, file, _)| match part {
            Part::Piece(i) => edit.pieces.get(*i).is_some_and(|piece| piece.file == *file),
            Part::Extra(i) => edit.extras.get(*i).is_some_and(
                |extra| matches!(&extra.what, What::Sound { file: sound, .. } if sound == file),
            ),
        });
        self.edit = edit;
    }

    /// Everything that is heard from frame number `from` on.
    pub fn mix(&mut self, from: i64, frames: usize) -> Vec<Frame> {
        let edit = self.edit.clone();
        let mut mix = vec![[0.0; 2]; frames];
        let mut start = 0;
        for (i, piece) in edit.pieces.iter().enumerate() {
            let end = start + piece.duration();
            let before = i.checked_sub(1).and_then(|i| edit.pieces.get(i));
            let whole =
                [goes_on(before, Some(piece)), goes_on(Some(piece), edit.pieces.get(i + 1))];
            let times = (start, end, piece.from);
            self.play(Part::Piece(i), &piece.file, times, piece.volume, whole, from, &mut mix);
            start = end;
        }
        for (i, extra) in edit.extras.iter().enumerate() {
            if let What::Sound { file, start: place, volume, .. } = &extra.what {
                let times = (extra.from, extra.to.min(start), *place);
                self.play(Part::Extra(i), file, times, *volume, [false; 2], from, &mut mix);
            }
        }
        mix
    }

    /// Adds one sound to the mix, which begins at frame `from`. It is heard from its start until its
    /// end, beginning with a certain place in its file. `whole` says whether it has no edge there.
    #[expect(clippy::too_many_arguments)]
    fn play(
        &mut self,
        part: Part,
        file: &Path,
        (start, end, place): (i64, i64, i64),
        volume: f32,
        whole: [bool; 2],
        from: i64,
        mix: &mut [Frame],
    ) {
        let [start, end, place] = [start, end, place].map(|time| time * i64::from(RATE) / SECOND);
        let first = start.max(from);
        let last = end.min(from + mix.len() as i64);
        if first >= last || volume <= 0.0 {
            return;
        }
        let known = self.players.iter().position(|(p, f, _)| *p == part && f == file);
        let known = known.unwrap_or_else(|| {
            self.players.push((part, file.into(), SoundReader::open(file).ok()));
            self.players.len() - 1
        });
        let Some(reader) = &mut self.players[known].2 else { return };
        let loudness = |i: usize| {
            let at = first + i as i64;
            let fade = |edge: i64, whole: bool| {
                if whole { 1.0 } else { (edge as f32 / FADE as f32).min(1.0) }
            };
            volume * fade(at - start, whole[0]) * fade(end - at, whole[1])
        };
        let mix = &mut mix[(first - from) as usize..(last - from) as usize];
        // Without its sound the rest can still be heard.
        let _ = reader.add(place + first - start, mix, loudness);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clips::VideoType;
    use crate::edit::{Extra, Side};
    use crate::encoder::MediaFoundation;
    use crate::footage::tests::{Folder, SIZE, clip, number};

    /// Two clips of three seconds.
    fn two(folder: &Folder) -> Edit {
        let mut edit = Edit::default();
        for name in ["a.mp4", "b.mkv"] {
            let path = folder.0.join(name);
            let video_type = if name == "a.mp4" { VideoType::Mp4 } else { VideoType::Mkv };
            clip(&path, video_type, 3, SIZE);
            edit.add(Piece::new(path, 3 * SECOND, SIZE));
        }
        edit
    }

    /// The number of the picture at each time, played one after another.
    fn play(reel: &mut Reel, pictures: std::ops::Range<i64>) -> Vec<i64> {
        let show = |i: i64| {
            assert!(reel.go_to(i * SECOND / 60 + SECOND / 200).unwrap());
            number(&reel.picture().unwrap())
        };
        pictures.map(show).collect()
    }

    #[test]
    fn pieces_follow_each_other() {
        let _media = MediaFoundation::start().unwrap();
        let folder = Folder::new("reel");
        let mut edit = two(&folder);
        let expected =
            |pictures: std::ops::Range<i64>| pictures.map(|i| i % 40).collect::<Vec<_>>();
        let mut reel = Reel::new(Arc::new(edit.clone()));
        let played = play(&mut reel, 0..360);
        assert_eq!(played, [expected(0..180), expected(0..180)].concat());

        // Without the second second of the first clip, and with the two in the other order.
        edit.split(SECOND);
        edit.split(2 * SECOND);
        reel.use_edit(Arc::new(edit.clone()));
        assert_eq!(play(&mut reel, 50..190), [expected(50..180), expected(0..10)].concat());
        edit.remove(Part::Piece(1));
        edit.move_piece(2, 0);
        edit.trim(0, Side::Start, SECOND / 2);
        reel.use_edit(Arc::new(edit));
        let order = [expected(30..180), expected(0..60), expected(120..180)].concat();
        assert_eq!(play(&mut reel, 0..270), order);

        reel.use_edit(Arc::default());
        assert!(reel.go_to(0).unwrap() && reel.picture().is_none());
        let gone =
            Edit { pieces: vec![Piece::new("gone.mp4".into(), SECOND, SIZE)], extras: vec![] };
        reel.use_edit(Arc::new(gone));
        assert!(reel.go_to(0).is_err());
    }

    #[test]
    fn everything_is_heard_at_its_time() {
        let _media = MediaFoundation::start().unwrap();
        let folder = Folder::new("band");
        let mut edit = two(&folder);
        // A beep at 0.5, 1.5 and 2.5 seconds of each clip, and one more from an added sound.
        edit.trim(0, Side::End, 2 * SECOND);
        edit.pieces[1].volume = 0.5;
        let what = What::Sound {
            file: folder.0.join("a.mp4"),
            start: SECOND / 4,
            length: 3 * SECOND,
            volume: 1.0,
        };
        edit.extras.push(Extra { from: SECOND, to: 2 * SECOND, what });
        let mut band = Band::new(Arc::new(edit.clone()));
        let loud = |band: &mut Band| -> Vec<(i64, f32)> {
            let mut found: Vec<(i64, f32)> = Vec::new();
            for from in (0..5 * 48_000).step_by(480) {
                let part = band.mix(from, 480);
                let peak = part.iter().map(|frame| frame[0].abs()).fold(0.0, f32::max);
                if peak > 0.1 && found.last().is_none_or(|(at, _)| from / 48 - at > 150) {
                    found.push((from / 48, 0.0));
                }
                if let Some((_, loudest)) = found.last_mut().filter(|_| peak > 0.1) {
                    *loudest = loudest.max(peak);
                }
            }
            found
        };
        let expected =
            [(500, 0.5), (1250, 0.5), (1500, 0.5), (2500, 0.25), (3500, 0.25), (4500, 0.25)];
        let found = loud(&mut band);
        println!("{found:?}");
        assert_eq!(found.len(), expected.len());
        for ((at, peak), (wanted, loudest)) in found.iter().zip(expected) {
            assert!((at - wanted).abs() <= 10 && (peak - loudest).abs() < 0.04, "{at} {peak}");
        }
        // Without the added sound, and with the second clip as loud as it is.
        edit.extras.clear();
        edit.pieces[1].volume = 1.0;
        band.use_edit(Arc::new(edit));
        let found = loud(&mut band);
        assert_eq!(found.len(), 5);
        assert!((found[4].1 - 0.5).abs() < 0.05);
        // After the end there is nothing.
        assert!(band.mix(5 * 48_000, 480).iter().all(|frame| *frame == [0.0; 2]));
    }

    #[test]
    fn a_split_cannot_be_heard() {
        let _media = MediaFoundation::start().unwrap();
        let folder = Folder::new("split");
        let path = folder.0.join("a.mp4");
        clip(&path, VideoType::Mp4, 1, SIZE);
        let mut edit = Edit::default();
        edit.add(Piece::new(path, SECOND, SIZE));
        let whole = Band::new(Arc::new(edit.clone())).mix(24_000, 4800);
        edit.split(SECOND * 55 / 100);
        let split = Band::new(Arc::new(edit)).mix(24_000, 4800);
        let apart = whole.iter().zip(&split).map(|(a, b)| (a[0] - b[0]).abs());
        assert!(apart.fold(0.0, f32::max) < 1e-3);
    }
}
