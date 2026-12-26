//! The sound of videos. The display plays those and sends their sound here, because this owns the speaker.
use rodio::Source;
use rosebush_protocol::FILM_RATE;
use std::collections::VecDeque;
use std::io::Read;
use std::num::NonZero;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const CHANNELS: usize = 2;
const SECOND: usize = FILM_RATE as usize * CHANNELS;
/// More than this means that the speaker is slower than the video. The display sends about a third of a second ahead.
const MOST: usize = SECOND;
const USUAL: usize = SECOND * 3 / 10;
/// How much the speaker takes at once.
const STEP: usize = SECOND / 200;

#[derive(Default)]
struct Buffer {
    samples: VecDeque<i16>,
    /// Nothing more comes.
    complete: bool,
    /// Nobody listens any more.
    unheard: bool,
}

/// Where the sound arrives.
pub struct Film(Arc<Mutex<Buffer>>);

/// What the speaker plays. It is silent while nothing has arrived.
pub struct FilmSound {
    buffer: Arc<Mutex<Buffer>>,
    next: std::vec::IntoIter<f32>,
}

pub fn film() -> (Film, FilmSound) {
    let buffer = Arc::<Mutex<Buffer>>::default();
    (Film(buffer.clone()), FilmSound { buffer, next: Vec::new().into_iter() })
}

impl Film {
    /// Until either side ends it.
    pub fn feed(self, mut stream: UnixStream) {
        let mut bytes = [0; 8192];
        let mut kept = 0;
        while let Ok(count @ 1..) = stream.read(&mut bytes[kept..]) {
            let length = kept + count;
            let mut buffer = self.0.lock().unwrap();
            if buffer.unheard {
                break;
            }
            buffer.samples.extend(bytes[..length].chunks_exact(2).map(|sample| i16::from_ne_bytes([sample[0], sample[1]])));
            if buffer.samples.len() > MOST {
                // Whole frames, or left and right would change places.
                let extra = (buffer.samples.len() - USUAL) / CHANNELS * CHANNELS;
                buffer.samples.drain(..extra);
            }
            kept = length % 2;
            bytes[0] = bytes[length - 1];
        }
        self.0.lock().unwrap().complete = true;
    }
}

impl Drop for FilmSound {
    fn drop(&mut self) {
        self.buffer.lock().unwrap().unheard = true;
    }
}

impl Iterator for FilmSound {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if let Some(sample) = self.next.next() {
            return Some(sample);
        }
        let mut buffer = self.buffer.lock().unwrap();
        let count = buffer.samples.len().min(STEP) / CHANNELS * CHANNELS;
        if count == 0 && buffer.complete {
            return None;
        }
        let step: Vec<f32> = if count == 0 { vec![0.; STEP] } else { buffer.samples.drain(..count).map(|sample| f32::from(sample) / 32768.).collect() };
        self.next = step.into_iter();
        self.next.next()
    }
}

impl Source for FilmSound {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> NonZero<u16> {
        NonZero::new(CHANNELS as u16).unwrap()
    }

    fn sample_rate(&self) -> NonZero<u32> {
        NonZero::new(FILM_RATE).unwrap()
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::thread;

    #[test]
    fn sound_arrives_in_order_and_waits_in_silence() {
        let (film, mut sound) = film();
        assert_eq!(sound.by_ref().take(STEP).filter(|sample| *sample != 0.).count(), 0);
        let (mut display, service) = UnixStream::pair().unwrap();
        let feeding = thread::spawn(move || film.feed(service));
        let samples: Vec<i16> = (1..=6000).collect();
        let bytes: Vec<u8> = samples.iter().flat_map(|sample| sample.to_ne_bytes()).collect();
        // Cut in the middle of a sample.
        display.write_all(&bytes[..4001]).unwrap();
        display.write_all(&bytes[4001..]).unwrap();
        drop(display);
        feeding.join().unwrap();
        let heard: Vec<i16> = sound.map(|sample| (sample * 32768.) as i16).collect();
        assert_eq!(heard, samples);
    }

    #[test]
    fn a_slow_speaker_does_not_fall_behind() {
        let (film, sound) = film();
        let (mut display, service) = UnixStream::pair().unwrap();
        let feeding = thread::spawn(move || film.feed(service));
        display.write_all(&vec![1; 4 * SECOND]).unwrap();
        drop(display);
        feeding.join().unwrap();
        assert!(sound.count() <= MOST);
    }
}
