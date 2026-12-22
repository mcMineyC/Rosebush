//! Listens for the wake word on this device. No sound leaves it before the wake word.
use super::audio::Block;
use micro_wakeword::Detector;
use std::path::Path;

pub struct WakeWord {
    pub id: &'static str,
    pub phrase: &'static str,
    config: &'static str,
    model: &'static [u8],
}

macro_rules! wake_word {
    ($id:literal, $phrase:literal) => {
        WakeWord {
            id: $id,
            phrase: $phrase,
            config: include_str!(concat!("../../../assets/voice/wakewords/", $id, ".json")),
            model: include_bytes!(concat!("../../../assets/voice/wakewords/", $id, ".tflite")),
        }
    };
}

pub static WAKE_WORDS: [WakeWord; 5] = [
    wake_word!("okay_nabu", "Okay Nabu"),
    wake_word!("hey_jarvis", "Hey Jarvis"),
    wake_word!("hey_mycroft", "Hey Mycroft"),
    wake_word!("alexa", "Alexa"),
    wake_word!("hey_home_assistant", "Hey Home Assistant"),
];

pub fn find(id: &str) -> Option<&'static WakeWord> {
    WAKE_WORDS.iter().find(|word| word.id == id)
}

pub struct Listener {
    pub word: &'static WakeWord,
    detector: Detector,
}

impl Listener {
    pub fn new(word: &'static WakeWord, folder: &Path) -> Result<Self, String> {
        // The detector reads its model from files.
        let folder = folder.join("wakewords");
        let config = folder.join(format!("{}.json", word.id));
        std::fs::create_dir_all(&folder)
            .and_then(|()| std::fs::write(&config, word.config))
            .and_then(|()| std::fs::write(folder.join(format!("{}.tflite", word.id)), word.model))
            .map_err(|error| format!("Could not prepare the wake word: {error}"))?;
        let detector = Detector::from_config(config).map_err(|error| format!("Could not load the wake word: {error}"))?;
        Ok(Self { word, detector })
    }

    pub fn hears(&mut self, block: &Block) -> bool {
        match self.detector.process_audio(block) {
            Ok(detection) => detection.is_some(),
            Err(error) => {
                log::error!("Wake word detection failed: {error}");
                false
            }
        }
    }

    /// Forgets what was heard so far.
    pub fn reset(&mut self) {
        if let Err(error) = self.detector.reset() {
            log::error!("Wake word detection failed: {error}");
        }
    }
}
