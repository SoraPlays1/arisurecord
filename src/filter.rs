//! Takes the noise around a person out of what their microphone hears.
//!
//! RNNoise, a small neural network, removes noise from every moment and says how certain it is that
//! somebody speaks. On its own it still lets through what begins suddenly, such as typing. A gate
//! can close while nobody speaks, and it closes for everything that is too quiet.
//!
//! Nobody hears a clip while it is made, so there is time to look a little ahead. That way the gate
//! is open before a word begins, and a single loud click does not open it.

use std::collections::VecDeque;

use nnnoiseless::DenoiseState;
use serde::{Deserialize, Serialize};

use crate::audio::RATE;
use crate::clock::SECOND;

/// RNNoise works on pieces of 10 ms.
const PIECE: usize = DenoiseState::FRAME_SIZE;
const PIECE_LASTS: i64 = PIECE as i64 * SECOND / RATE as i64;
/// How many pieces the gate looks at, and in how many of them somebody has to speak.
const AHEAD: usize = 10;
const ENOUGH: usize = 6;
/// How certain it has to be that it is a voice.
const CERTAIN: f32 = 0.85;
/// For how many pieces the gate stays open after the last word, so that no word loses its end.
const STAYS_OPEN: usize = 25;
/// How much the gate moves with each sample. It opens in 5 ms and closes in 100 ms.
const OPENS: f32 = 1.0 / (RATE as f32 * 0.005);
const CLOSES: f32 = 1.0 / (RATE as f32 * 0.1);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Noise {
    /// Everything stays as it is.
    Keep,
    /// Less of it, all the time.
    #[default]
    Less,
    /// Less of it, and silence while nobody speaks.
    OnlyVoice,
}

/// What to do with the sound of one microphone.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub noise: Noise,
    /// Whatever is quieter is left out, in decibels below the loudest possible sound.
    pub quietest: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Self { noise: Noise::default(), quietest: Self::EVERYTHING }
    }
}

impl Settings {
    /// Nothing is too quiet. This is also where the hearts that show the loudness begin.
    pub const EVERYTHING: f32 = -60.0;
    pub const OFF: Self = Self { noise: Noise::Keep, quietest: Self::EVERYTHING };

    pub fn is_off(&self) -> bool {
        *self == Self::OFF
    }

    fn lets_through(&self, piece: &Piece, volume: f32) -> bool {
        let quiet = self.quietest > Self::EVERYTHING
            && 20.0 * (piece.peak * volume).log10() < self.quietest;
        !quiet && (self.noise != Noise::OnlyVoice || piece.voice > CERTAIN)
    }
}

/// A moment that still waits for what comes after it.
struct Piece {
    time: i64,
    sound: [f32; PIECE],
    /// How certain it is that somebody speaks, from 0 to 1.
    voice: f32,
    peak: f32,
}

#[derive(Default)]
pub struct Filter {
    /// Nothing is here while the filter is off.
    running: Option<Running>,
}

struct Running {
    network: Box<DenoiseState<'static>>,
    /// Too little for a whole piece so far.
    rest: Vec<f32>,
    /// What went into the network last. Its answer comes one piece later.
    last: Option<(i64, [f32; PIECE])>,
    waiting: VecDeque<Piece>,
    open_for: usize,
    gate: f32,
    scratch: Vec<f32>,
}

impl Filter {
    /// Takes sound that is the same on both sides, and the time at which it was heard. What comes
    /// out of it goes to `out` in the same way, up to an eighth of a second later. The volume it is
    /// going to have decides what is too quiet.
    ///
    /// Returns the loudest sample, before the gate and the volume.
    pub fn push(
        &mut self,
        settings: &Settings,
        volume: f32,
        time: i64,
        sound: &[f32],
        mut out: impl FnMut(i64, &mut [f32]),
    ) -> f32 {
        if settings.is_off() {
            if let Some(mut running) = self.running.take() {
                running.finish(&mut out);
            }
            let mut sound = sound.to_vec();
            out(time, &mut sound);
            return sound.iter().fold(0.0, |peak, s| peak.max(s.abs()));
        }
        self.running.get_or_insert_with(Running::new).push(settings, volume, time, sound, &mut out)
    }

    /// Whether the last sound that came out of it got through the gate.
    pub fn is_open(&self) -> bool {
        self.running.as_ref().is_none_or(|running| running.gate > 0.0)
    }

    /// Forgets everything, because the next sound comes from somewhere else.
    pub fn clear(&mut self) {
        self.running = None;
    }

    /// Filters a whole recording, which only has one side.
    pub fn all(settings: &Settings, volume: f32, sound: &[f32]) -> Vec<f32> {
        let lasts = sound.len() as i64 * SECOND / i64::from(RATE);
        let both: Vec<f32> = sound.iter().flat_map(|&s| [s; 2]).collect();
        // Silence at the end brings out what still waits.
        let silence = [0.0; 2 * PIECE * (AHEAD + 2)];
        let mut done = vec![0.0; sound.len()];
        let mut filter = Self::default();
        // The network needs a few seconds to get used to a room, which it has long done when people
        // make clips. So it hears the recording once before.
        filter.push(settings, volume, -lasts, &both, |_, _| {});
        if let Some(running) = &mut filter.running {
            running.waiting.clear();
            (running.open_for, running.gate) = (0, 0.0);
        }
        for (time, sound) in [(0, &both[..]), (lasts, &silence)] {
            filter.push(settings, volume, time, sound, |time, piece| {
                let from = (time * i64::from(RATE) + SECOND / 2).div_euclid(SECOND);
                for (i, frame) in piece.as_chunks::<2>().0.iter().enumerate() {
                    let place = usize::try_from(from + i as i64).ok();
                    if let Some(place) = place.and_then(|place| done.get_mut(place)) {
                        *place = frame[0];
                    }
                }
            });
        }
        done
    }
}

impl Running {
    fn new() -> Self {
        Self {
            network: DenoiseState::new(),
            rest: Vec::with_capacity(PIECE * 2),
            last: None,
            waiting: VecDeque::with_capacity(AHEAD),
            open_for: 0,
            gate: 0.0,
            scratch: Vec::with_capacity(PIECE * 2),
        }
    }

    fn push(
        &mut self,
        settings: &Settings,
        volume: f32,
        time: i64,
        sound: &[f32],
        out: &mut impl FnMut(i64, &mut [f32]),
    ) -> f32 {
        let mut time = time - self.rest.len() as i64 * SECOND / i64::from(RATE);
        self.rest.extend(sound.as_chunks::<2>().0.iter().map(|frame| frame[0]));
        let rest = std::mem::take(&mut self.rest);
        let (pieces, left) = rest.as_chunks::<PIECE>();
        let mut loudest = 0.0f32;
        for piece in pieces {
            loudest = loudest.max(self.clean(settings, time, piece));
            time += PIECE_LASTS;
            if self.waiting.len() >= AHEAD {
                self.decide(settings, volume, out);
            }
        }
        self.rest.extend_from_slice(left);
        loudest
    }

    /// Takes the noise out of the piece before this one.
    fn clean(&mut self, settings: &Settings, time: i64, piece: &[f32; PIECE]) -> f32 {
        // The network was made for whole numbers of 16 bits.
        const WHOLE: f32 = 32768.0;
        let (mut clean, mut voice) = ([0.0; PIECE], 0.0);
        let silent = |piece: &[f32; PIECE]| piece.iter().all(|&s| s == 0.0);
        // Many microphones send complete silence while nobody speaks. The network would only work
        // on ever smaller numbers then, which takes longer than anything else.
        let asleep = silent(piece) && self.last.as_ref().is_none_or(|(_, last)| silent(last));
        if settings.noise != Noise::Keep && !asleep {
            voice = self.network.process_frame(&mut clean, &piece.map(|s| s * WHOLE));
        }
        let Some((time, before)) = self.last.replace((time, *piece)) else { return 0.0 };
        let sound = match settings.noise {
            Noise::Keep => before,
            _ => clean.map(|s| s / WHOLE),
        };
        let peak = sound.iter().fold(0.0f32, |peak, s| peak.max(s.abs()));
        self.waiting.push_back(Piece { time, sound, voice, peak });
        peak
    }

    /// Opens or closes the gate for the oldest piece, and lets go of it.
    fn decide(&mut self, settings: &Settings, volume: f32, out: &mut impl FnMut(i64, &mut [f32])) {
        let heard = self.waiting.iter().filter(|piece| settings.lets_through(piece, volume));
        self.open_for =
            if heard.count() >= ENOUGH { STAYS_OPEN } else { self.open_for.saturating_sub(1) };
        let Some(piece) = self.waiting.pop_front() else { return };
        let wanted = if self.open_for > 0 { 1.0 } else { 0.0 };
        self.scratch.clear();
        for sample in piece.sound {
            self.gate += (wanted - self.gate).clamp(-CLOSES, OPENS);
            self.scratch.extend([sample * self.gate; 2]);
        }
        out(piece.time, &mut self.scratch);
    }

    /// Lets go of everything that still waits, as it is.
    fn finish(&mut self, out: &mut impl FnMut(i64, &mut [f32])) {
        let last = self.last.take().map(|(time, sound)| (time, sound.to_vec()));
        let after = last.as_ref().map_or(0, |(time, _)| time + PIECE_LASTS);
        let waiting = self.waiting.drain(..).map(|piece| (piece.time, piece.sound.to_vec()));
        let rest = (after, std::mem::take(&mut self.rest));
        for (time, sound) in waiting.chain(last).chain([rest]) {
            let mut sound: Vec<f32> = sound.into_iter().flat_map(|s| [s; 2]).collect();
            out(time, &mut sound);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::speech::tests::say;

    const SECOND_LONG: usize = RATE as usize;

    /// Something to say, as loud as people usually are, between two seconds of silence.
    fn words(loud: f32) -> (Vec<f32>, std::ops::Range<usize>) {
        let said = say("Watch out, he is right behind you!");
        let said: Vec<f32> = said.as_chunks::<2>().0.iter().map(|frame| frame[0]).collect();
        let peak = said.iter().fold(0.0f32, |peak, s| peak.max(s.abs()));
        let begin = said.iter().position(|s| s.abs() > peak / 20.0).unwrap();
        let end = said.iter().rposition(|s| s.abs() > peak / 20.0).unwrap();
        let silence = || std::iter::repeat_n(0.0, 2 * SECOND_LONG);
        let all = silence().chain(said.iter().map(|s| s / peak * loud)).chain(silence());
        (all.collect(), 2 * SECOND_LONG + begin..2 * SECOND_LONG + end)
    }

    fn hiss(length: usize, loud: f32) -> Vec<f32> {
        let mut seed = 1u32;
        let mut next = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 16) as f32 / 32768.0 - 1.0
        };
        (0..length).map(|_| next() * loud).collect()
    }

    /// Two short knocks, four times a second, like somebody typing.
    fn typing(length: usize, loud: f32) -> Vec<f32> {
        let noise = hiss(length, loud);
        let knock = |i: usize| (-((i % (SECOND_LONG / 8)) as f32) / 150.0).exp();
        noise.into_iter().enumerate().map(|(i, s)| s * knock(i)).collect()
    }

    fn add(one: &[f32], other: &[f32]) -> Vec<f32> {
        one.iter().zip(other).map(|(a, b)| a + b).collect()
    }

    /// How loud it is on average, in decibels.
    fn loudness(sound: &[f32]) -> f32 {
        let sum: f32 = sound.iter().map(|s| s * s).sum();
        10.0 * (sum / sound.len() as f32).max(1e-12).log10()
    }

    fn with(noise: Noise, quietest: f32) -> Settings {
        Settings { noise, quietest }
    }

    #[test]
    fn noise_goes_and_the_voice_stays() {
        let (voice, spoken) = words(0.5);
        let before = spoken.start - SECOND_LONG..spoken.start - SECOND_LONG / 4;
        let noisy = add(&voice, &hiss(voice.len(), 0.03));
        let heard = Filter::all(&with(Noise::Less, Settings::EVERYTHING), 1.0, &noisy);
        let less = loudness(&noisy[before.clone()]) - loudness(&heard[before.clone()]);
        assert!(less > 20.0, "the noise is only {less} dB quieter");
        let change = loudness(&heard[spoken.clone()]) - loudness(&voice[spoken.clone()]);
        assert!(change.abs() < 1.5, "the voice has changed by {change} dB");

        // Typing begins too suddenly for that, so nothing may be heard of it while nobody speaks.
        let noisy = add(&voice, &typing(voice.len(), 0.2));
        let heard = Filter::all(&with(Noise::OnlyVoice, Settings::EVERYTHING), 1.0, &noisy);
        assert_eq!(heard[before].iter().fold(0.0f32, |peak, s| peak.max(s.abs())), 0.0);
        assert_eq!(heard[heard.len() - SECOND_LONG..].iter().filter(|&&s| s != 0.0).count(), 0);
        let change = loudness(&heard[spoken.clone()]) - loudness(&voice[spoken]);
        assert!(change.abs() < 1.5, "the voice has changed by {change} dB");
    }

    #[test]
    fn quiet_sounds_are_left_out() {
        let (me, spoken) = words(0.5);
        let (friend, _) = words(0.05);
        let both = [&me[..], &friend].concat();
        // The friend is at -26 dB.
        let heard = Filter::all(&with(Noise::Keep, -20.0), 1.0, &both);
        assert!(heard[me.len()..].iter().all(|&s| s == 0.0), "the friend is still there");
        let change = loudness(&heard[spoken.clone()]) - loudness(&me[spoken.clone()]);
        assert!(change.abs() < 0.2, "{change} dB");
        let heard = Filter::all(&with(Noise::Keep, -40.0), 1.0, &both);
        assert!(loudness(&heard[me.len()..][spoken.clone()]) > -50.0, "the friend is missing");
        // What counts is how loud it will be.
        let heard = Filter::all(&with(Noise::Keep, -20.0), 3.0, &both);
        assert!(heard[me.len()..][spoken].iter().any(|&s| s != 0.0));
    }

    /// Every sound has to be heard at its own moment, or a voice would not fit to the picture.
    #[test]
    fn everything_keeps_its_time() {
        let (voice, spoken) = words(0.5);
        let both: Vec<f32> = voice.iter().flat_map(|&s| [s; 2]).collect();
        for noise in [Noise::Keep, Noise::Less, Noise::OnlyVoice] {
            let (mut filter, mut heard) = (Filter::default(), vec![0.0; voice.len()]);
            let (mut expected, mut latest) = (None, 0);
            // Pieces of an odd size, as they come from some microphones.
            let mut at = 0;
            for piece in both.chunks(2 * 441) {
                let time = 7 * SECOND + at as i64 * SECOND / i64::from(RATE);
                filter.push(&with(noise, -50.0), 1.0, time, piece, |time, sound| {
                    let from = ((time - 7 * SECOND) * i64::from(RATE) + SECOND / 2) / SECOND;
                    assert!((from - expected.unwrap_or(from)).abs() <= 1, "there is a gap");
                    expected = Some(from + sound.len() as i64 / 2);
                    latest = latest.max((at + piece.len() / 2) as i64 - from);
                    for (i, frame) in sound.as_chunks::<2>().0.iter().enumerate() {
                        heard[from as usize + i] = frame[0];
                    }
                });
                at += piece.len() / 2;
            }
            // The end of a clip waits for 250 ms.
            assert!(latest < i64::from(RATE) / 8 + 480, "it comes {latest} frames late");
            let alike = |shift: i64| -> f32 {
                let moved = |i: usize| heard[(i as i64 + shift) as usize];
                spoken.clone().map(|i| voice[i] * moved(i)).sum()
            };
            let best = (-240..=240).max_by(|&a, &b| alike(a).total_cmp(&alike(b))).unwrap();
            assert!(best.abs() <= 24, "{noise:?} moves it by {best} frames");
            if noise == Noise::Keep {
                // Between two words the gate may close.
                let loud = spoken.clone().filter(|&i| voice[i].abs() > 0.02);
                let change = loud.map(|i| (heard[i] - voice[i]).abs()).fold(0.0, f32::max);
                assert!(change < 1e-6, "it has changed by {change}");
            }
        }
    }

    #[test]
    fn can_be_switched_while_somebody_speaks() {
        let (voice, _) = words(0.5);
        let both: Vec<f32> = voice.iter().flat_map(|&s| [s; 2]).collect();
        let (mut filter, mut next, mut count) = (Filter::default(), 0, 0);
        for (i, piece) in both.chunks(2 * 480).enumerate() {
            let settings =
                [Settings::OFF, Settings::default(), with(Noise::OnlyVoice, -30.0)][i / 20 % 3];
            let time = i as i64 * PIECE_LASTS;
            filter.push(&settings, 1.0, time, piece, |time, sound| {
                // Right after it was switched on, one piece is missing, which nobody hears.
                assert!((next..=next + PIECE_LASTS).contains(&time), "{time} after {next}");
                next = time + sound.len() as i64 / 2 * SECOND / i64::from(RATE);
                count += sound.len() / 2;
            });
        }
        assert!(voice.len() - count < voice.len() / 20, "{count} of {}", voice.len());
        let only_voice = with(Noise::OnlyVoice, Settings::EVERYTHING);
        filter.push(&only_voice, 1.0, next, &[0.0; 2 * SECOND_LONG], |_, _| {});
        assert!(!filter.is_open(), "nobody speaks");
        // Off means that nothing happens to it, and that it comes at once.
        let mut filter = Filter::default();
        let loudest = filter.push(&Settings::OFF, 1.0, 5, &both[..960], |time, sound| {
            assert_eq!((time, &sound[..]), (5, &both[..960]));
        });
        assert_eq!(loudest, both[..960].iter().fold(0.0, |peak: f32, s| peak.max(s.abs())));
        assert!(filter.is_open());
    }
}
