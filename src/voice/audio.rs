//! Microphone and speaker.
use super::Event;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use rodio::{Decoder, DeviceSinkBuilder, MixerDeviceSink, Player, Source};
use std::io::Cursor;
use std::sync::mpsc::Sender;

pub const RATE: u32 = 16_000;
/// 10 milliseconds, the step that wake word detection needs.
pub const BLOCK: usize = 160;

pub type Block = [i16; BLOCK];

/// Linux lists every device several times. This variant converts sample rates and formats itself.
const CONVERTING: &str = "plughw:";

fn is_converting(description: &cpal::DeviceDescription) -> bool {
    description.driver().is_some_and(|driver| driver.starts_with(CONVERTING))
}

/// How well a device fits the wanted name, best first. `None` if it does not.
fn fit(name: &str, converting: bool, wanted: &str) -> Option<(bool, bool)> {
    name.to_lowercase().contains(&wanted.to_lowercase()).then_some((name != wanted, !converting))
}

fn find(devices: impl Iterator<Item = cpal::Device>, wanted: &str) -> Option<cpal::Device> {
    let fitting = devices.filter_map(|device| {
        let description = device.description().ok()?;
        Some((fit(description.name(), is_converting(&description), wanted)?, device))
    });
    fitting.min_by_key(|(fit, _)| *fit).map(|(_, device)| device)
}

fn names(devices: Result<impl Iterator<Item = cpal::Device>, cpal::Error>) -> Vec<String> {
    let devices = devices.map_err(|error| log::error!("Could not list the sound devices: {error}")).into_iter().flatten();
    let mut names: Vec<_> = devices
        .filter_map(|device| device.description().ok())
        .filter(|description| !cfg!(target_os = "linux") || is_converting(description))
        .map(|description| description.name().to_owned())
        .collect();
    names.sort();
    names.dedup();
    names
}

/// The names of all microphones and all speakers.
pub fn devices() -> (Vec<String>, Vec<String>) {
    let host = cpal::default_host();
    (names(host.input_devices()), names(host.output_devices()))
}

pub struct Microphone {
    _stream: cpal::Stream,
}

impl Microphone {
    /// Opens the microphone whose name contains `wanted`, or the default one if empty.
    pub fn open(wanted: &str, events: Sender<Event>) -> Result<Self, String> {
        let host = cpal::default_host();
        let device = if wanted.is_empty() {
            host.default_input_device().ok_or("There is no microphone")?
        } else {
            let devices = host.input_devices().map_err(|error| error.to_string())?;
            find(devices, wanted).ok_or_else(|| format!("There is no microphone called {wanted}"))?
        };
        let config = device.default_input_config().map_err(|error| format!("Could not use the microphone: {error}"))?;
        let (format, config) = (config.sample_format(), config.config());
        let stream = match format {
            SampleFormat::F32 => Self::build::<f32>(&device, config, events),
            SampleFormat::I16 => Self::build::<i16>(&device, config, events),
            SampleFormat::I32 => Self::build::<i32>(&device, config, events),
            SampleFormat::U16 => Self::build::<u16>(&device, config, events),
            other => return Err(format!("The microphone uses an unsupported format: {other}")),
        }
        .and_then(|stream| stream.play().map(|()| stream))
        .map_err(|error| format!("Could not open the microphone: {error}"))?;
        Ok(Self { _stream: stream })
    }

    fn build<T: SizedSample>(device: &cpal::Device, config: cpal::StreamConfig, events: Sender<Event>) -> Result<cpal::Stream, cpal::Error>
    where
        f32: FromSample<T>,
    {
        let channels = usize::from(config.channels);
        let mut resampler = Resampler::new(config.sample_rate);
        let mut block = Vec::with_capacity(BLOCK);
        let errors = events.clone();
        device.build_input_stream(
            config,
            move |data: &[T], _| {
                for frame in data.chunks_exact(channels) {
                    let mono = frame.iter().map(|sample| f32::from_sample_(*sample)).sum::<f32>() / channels as f32;
                    resampler.push(mono, |sample| {
                        block.push((sample.clamp(-1., 1.) * f32::from(i16::MAX)) as i16);
                        if block.len() == BLOCK {
                            let _ = events.send(Event::Sound(block.as_slice().try_into().unwrap()));
                            block.clear();
                        }
                    });
                }
            },
            move |error| match error.kind() {
                cpal::ErrorKind::Xrun | cpal::ErrorKind::RealtimeDenied | cpal::ErrorKind::DeviceChanged => log::debug!("Microphone: {error}"),
                _ => {
                    let _ = errors.send(Event::MicrophoneLost(error.to_string()));
                }
            },
            None,
        )
    }
}

/// Converts any sample rate to 16 kHz with a windowed-sinc low-pass filter.
struct Resampler {
    history: Vec<f32>,
    newest: usize,
    /// Input samples per output sample.
    ratio: f64,
    /// How far the next output lies behind the newest input sample, in input samples.
    until_next: f64,
    /// Highest frequency to keep, relative to the input rate.
    cutoff: f64,
}

impl Resampler {
    fn new(rate: u32) -> Self {
        let ratio = f64::from(rate) / f64::from(RATE);
        let taps = (32. * ratio.max(1.)).ceil() as usize;
        Self { history: vec![0.; taps], newest: 0, ratio, until_next: ratio, cutoff: 0.45 / ratio.max(1.) }
    }

    fn push(&mut self, sample: f32, mut output: impl FnMut(f32)) {
        if self.ratio == 1. {
            return output(sample);
        }
        let taps = self.history.len();
        self.newest = (self.newest + 1) % taps;
        self.history[self.newest] = sample;
        self.until_next -= 1.;
        while self.until_next <= 0. {
            let centre = (taps as f64 - 1.) / 2. - self.until_next;
            let (mut sum, mut weights) = (0., 0.);
            for age in 0..taps {
                let distance = age as f64 - centre;
                let phase = std::f64::consts::TAU * self.cutoff * distance;
                let sinc = if distance.abs() < 1e-9 { 1. } else { phase.sin() / phase };
                let window = 0.5 + 0.5 * (std::f64::consts::TAU * distance / (taps as f64 + 1.)).cos();
                let weight = sinc * window;
                sum += weight * f64::from(self.history[(self.newest + taps - age) % taps]);
                weights += weight;
            }
            output((sum / weights) as f32);
            self.until_next += self.ratio;
        }
    }
}

/// Plays sounds. Voice and music are separate, so speech can lower the music.
pub struct Speaker {
    _sink: MixerDeviceSink,
    voice: Player,
    music: Player,
    volume: f32,
    ducked: bool,
}

impl Speaker {
    pub fn open(wanted: &str, volume: f32) -> Result<Self, String> {
        let sink = if wanted.is_empty() {
            DeviceSinkBuilder::open_default_sink()
        } else {
            let devices = cpal::default_host().output_devices().map_err(|error| error.to_string())?;
            let device = find(devices, wanted).ok_or_else(|| format!("There is no speaker called {wanted}"))?;
            DeviceSinkBuilder::from_device(device).and_then(DeviceSinkBuilder::open_stream)
        };
        let mut sink = sink.map_err(|error| format!("Could not open the speaker: {error}"))?;
        sink.log_on_drop(false);
        let speaker = Self { voice: Player::connect_new(sink.mixer()), music: Player::connect_new(sink.mixer()), _sink: sink, volume, ducked: false };
        speaker.apply_volume();
        Ok(speaker)
    }

    fn apply_volume(&self) {
        self.voice.set_volume(self.volume);
        self.music.set_volume(if self.ducked { self.volume * 0.15 } else { self.volume });
    }

    pub fn set_volume(&mut self, volume: f32) {
        self.volume = volume;
        self.apply_volume();
    }

    pub fn duck(&mut self, ducked: bool) {
        if self.ducked != ducked {
            self.ducked = ducked;
            self.apply_volume();
        }
    }

    /// Adds sound to what the voice already plays.
    pub fn say(&self, data: Vec<u8>) -> Result<(), String> {
        self.voice.append(decode(data)?);
        self.voice.play();
        Ok(())
    }

    pub fn say_repeatedly(&self, data: Vec<u8>, times: usize) -> Result<(), String> {
        let sound = decode(data)?.buffered();
        for _ in 0..times {
            self.voice.append(sound.clone());
        }
        self.voice.play();
        Ok(())
    }

    pub fn is_speaking(&self) -> bool {
        !self.voice.empty()
    }

    pub fn stop_speaking(&self) {
        self.voice.stop();
    }

    pub fn play_music(&self, data: Vec<u8>) -> Result<(), String> {
        let music = decode(data)?;
        self.music.stop();
        self.music.append(music);
        self.music.play();
        Ok(())
    }

    pub fn music(&self) -> &Player {
        &self.music
    }
}

fn decode(data: Vec<u8>) -> Result<Decoder<Cursor<Vec<u8>>>, String> {
    let length = data.len() as u64;
    Decoder::builder().with_data(Cursor::new(data)).with_byte_len(length).build().map_err(|error| format!("Could not play this sound: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Loudness of a tone after conversion, as a fraction of the original.
    fn passes(rate: u32, frequency: f64) -> f64 {
        let mut resampler = Resampler::new(rate);
        let mut output = Vec::new();
        for index in 0..rate {
            let sample = (std::f64::consts::TAU * frequency * f64::from(index) / f64::from(rate)).sin();
            resampler.push(sample as f32, |sample| output.push(f64::from(sample)));
        }
        assert!(output.len().abs_diff(RATE as usize) <= 2, "{} samples", output.len());
        let settled = &output[1000..];
        (settled.iter().map(|sample| sample * sample).sum::<f64>() / settled.len() as f64 * 2.).sqrt()
    }

    #[test]
    fn resampler_keeps_speech_and_drops_what_would_alias() {
        for rate in [44_100, 48_000] {
            assert!((passes(rate, 1000.) - 1.).abs() < 0.05, "{}", passes(rate, 1000.));
            assert!(passes(rate, 12_000.) < 0.02, "{}", passes(rate, 12_000.));
        }
    }

    /// Opens and closes both on one device many times.
    /// Run with: cargo test --lib -- --ignored
    #[test]
    #[ignore = "needs the BlackHole 2ch device"]
    fn one_device_can_be_speaker_and_microphone() {
        for round in 0..150 {
            let (events, received) = std::sync::mpsc::channel();
            let (done, finished) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let speaker = Speaker::open("BlackHole 2ch", 0.1).unwrap();
                let _microphone = Microphone::open("BlackHole 2ch", events).unwrap();
                speaker.say(super::super::TAP_SOUND.to_vec()).unwrap();
                std::thread::sleep(std::time::Duration::from_millis(60));
                done.send(()).unwrap();
            });
            finished.recv_timeout(std::time::Duration::from_secs(8)).unwrap_or_else(|_| panic!("hung in round {round}"));
            assert!(received.try_iter().count() > 0, "no sound arrived in round {round}");
        }
    }

    #[test]
    fn the_exact_device_wins() {
        let devices = [("USB Audio Pro", true), ("USB Audio", false), ("USB Audio", true), ("HDMI", true)];
        let best = |wanted| devices.iter().filter_map(|(name, converting)| Some((fit(name, *converting, wanted)?, (*name, *converting)))).min().map(|(_, device)| device);
        assert_eq!(best("USB Audio"), Some(("USB Audio", true)));
        assert_eq!(best("hdmi"), Some(("HDMI", true)));
        assert_eq!(best("Bluetooth"), None);
    }

    #[test]
    fn bundled_sounds_decode() {
        for sound in [super::super::WAKE_SOUND, super::super::TAP_SOUND, super::super::TIMER_SOUND] {
            assert!(decode(sound.to_vec()).unwrap().count() > 1000);
        }
    }
}
