//! Voice: speaks text (the kokoro model via ONNX Runtime, or macOS `say`), clones voices with required consent
//! (clone pack: Chatterbox) and splits music into stems (stems pack: Demucs). Movies use it for "voiceover".
//!
//! SKELETON: every `todo!()` is to be filled in from areas/voice.ts. Signatures are what the other areas use.

use crate::core::shared::*;

/// Kokoro voices. The first letter is the language (a = American English, b = British English,
/// e = Spanish, f = French, i = Italian, p = Brazilian Portuguese), the second is f(emale) or m(ale).
pub const VOICES: &[(&str, &str)] = &[
    ("af_heart", "American woman, warm (best quality)"),
    ("af_bella", "American woman, bright and lively"),
    ("af_nicole", "American woman, soft and close (ASMR-like)"),
    ("af_sarah", "American woman, clear"),
    ("af_sky", "American woman, light"),
    ("af_nova", "American woman, calm"),
    ("af_river", "American woman, relaxed"),
    ("af_aoede", "American woman, smooth"),
    ("af_kore", "American woman, steady"),
    ("af_alloy", "American woman, neutral"),
    ("af_jessica", "American woman, friendly"),
    ("am_michael", "American man, warm"),
    ("am_fenrir", "American man, deep"),
    ("am_puck", "American man, playful"),
    ("am_echo", "American man, clear"),
    ("am_eric", "American man, confident"),
    ("am_liam", "American man, young"),
    ("am_onyx", "American man, low and serious"),
    ("am_adam", "American man, plain"),
    ("am_santa", "American man, jolly"),
    ("bf_emma", "British woman, polished"),
    ("bf_isabella", "British woman, warm"),
    ("bf_alice", "British woman, crisp"),
    ("bf_lily", "British woman, gentle"),
    ("bm_george", "British man, classic narrator"),
    ("bm_fable", "British man, storyteller"),
    ("bm_lewis", "British man, deep"),
    ("bm_daniel", "British man, calm"),
    ("ef_dora", "Spanish woman"),
    ("em_alex", "Spanish man"),
    ("ff_siwis", "French woman"),
    ("if_sara", "Italian woman"),
    ("im_nicola", "Italian man"),
    ("pf_dora", "Brazilian Portuguese woman"),
    ("pm_alex", "Brazilian Portuguese man"),
];

/// A voice's description by name (TypeScript's VOICES[name]).
pub fn voice(name: &str) -> Option<&'static str> {
    VOICES.iter().find(|(n, _)| *n == name).map(|(_, description)| *description)
}

/// How to speak. engine: "kokoro" (default) or "say" (the macOS voice, needs no model).
/// words: also save the time of every word to this words.json (kokoro), for captions.
#[derive(Debug, Clone, Default)]
pub struct SpeakOptions {
    pub voice: Option<String>,
    pub speed: Option<f64>, // 1 = normal, 0.8 = slower, 1.2 = faster
    pub engine: Option<String>,
    pub words: Option<String>,
}

/// Speak text into a sound file. Answers { engine, ... }.
pub fn speak(output: &str, text: &str, options: &SpeakOptions) -> Result<Answer> {
    let _ = (output, text, options);
    todo!("voice::speak")
}

/// The Kokoro voices and the macOS say voices. Answers { kokoro, say }.
pub fn voices() -> Result<Answer> {
    todo!("voice::voices")
}

/// Speak text in the voice of a sample (clone pack). consent: who agreed, and when (required).
/// emotion and pace: 0..1 (default 0.5). Answers the pack's result plus { consentFile }
/// (bench reads seconds, loadSeconds, ramGb, vramGb).
pub fn clone(output: &str, sample: &str, text: &str, consent: &str, emotion: f64, pace: f64) -> Result<Answer> {
    let _ = (output, sample, text, consent, emotion, pace);
    todo!("voice::clone")
}

/// The stems Demucs makes.
pub const STEMS: &[&str] = &["vocals", "drums", "bass", "other"];

/// Split music into vocals.wav, drums.wav, bass.wav and other.wav (stems pack). only: one stem and the rest
/// ("" = all). model: htdemucs. Answers { folder, stems, ... } (bench reads seconds, loadSeconds, ramGb, vramGb).
pub fn stems(input: &str, folder: &str, only: &str, model: &str) -> Result<Answer> {
    let _ = (input, folder, only, model);
    todo!("voice::stems")
}

// ---------- Commands ----------

// The text to speak: --file (a text file) or --text.
fn text_flag(a: &Args) -> Result<String> {
    if let Some(file) = a.flag("file") {
        return Ok(std::fs::read_to_string(require_file(file)?)?);
    }
    Ok(a.flag("text").unwrap_or("").to_string())
}

pub fn commands() -> Commands {
    Commands::from([
        (
            "speak",
            Command::new(r#"speak <output.wav> --text "..." [--file script.txt] [--voice af_heart] [--speed 1] [--words words.json] [--engine kokoro|say]"#, |a| {
                if a.arg(0).is_empty() {
                    bail!("Missing output path.");
                }
                let options = SpeakOptions {
                    voice: a.flag_string("voice"),
                    speed: Some(optional_number_flag(a, "speed", 1.0)?),
                    engine: Some(a.flag("engine").unwrap_or("kokoro").to_string()),
                    words: a.flag_string("words"),
                };
                speak(a.arg(0), &text_flag(a)?, &options)
            }),
        ),
        ("voices", Command::new("voices  → Kokoro voices and macOS say voices", |_| voices())),
        (
            "clone",
            Command::new(r#"clone <output.wav> --sample voice.wav --text "..." [--file script.txt] --consent "who agreed, and when" [--emotion 0.5] [--pace 0.5]"#, |a| {
                if a.arg(0).is_empty() {
                    bail!("Missing output path.");
                }
                let Some(sample) = a.flag("sample") else { bail!("Give a voice sample with --sample (5-20 seconds of clear speech).") };
                clone(a.arg(0), sample, &text_flag(a)?, a.flag("consent").unwrap_or(""), optional_number_flag(a, "emotion", 0.5)?, optional_number_flag(a, "pace", 0.5)?)
            }),
        ),
        (
            "stems",
            Command::new("stems <input> <output-folder> [--only vocals|drums|bass|other] [--model htdemucs]  (vocals.wav, drums.wav, bass.wav, other.wav)", |a| {
                let (input, folder) = (a.arg(0), a.arg(1));
                if input.is_empty() || folder.is_empty() {
                    bail!("Give the music file and a folder for the stems.");
                }
                stems(input, folder, a.flag("only").unwrap_or(""), a.flag("model").unwrap_or("htdemucs"))
            }),
        ),
    ])
}
