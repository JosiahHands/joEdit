//! Listen: lets the agent hear results. Waveform and spectrum pictures, loudness, silences, beats, tonal balance,
//! energy, transcripts (Whisper via ONNX Runtime, also straight to .srt/.vtt), subtitles, sound search (CLAP)
//! and who speaks when (WavLM).
//!
//! SKELETON: every `todo!()` is to be filled in from areas/listen.ts. Signatures are what the other areas use.
//! Done already (joedit check needs them): loudness, silences.

use crate::areas::sound;
use crate::core::shared::*;

// ---------- Pictures of sound ----------

/// Waveform picture with a time ruler underneath. Loud parts are tall, silence is flat.
pub fn wave(input: &str, output: &str, width: u32, height: u32) -> Result<()> {
    let _ = (input, output, width, height);
    todo!("listen::wave")
}

/// Spectrogram picture: time left to right, pitch bottom to top, brightness = loudness.
pub fn spectrum(input: &str, output: &str) -> Result<()> {
    let _ = (input, output);
    todo!("listen::spectrum")
}

// ---------- Numbers about sound ----------

/// A problem found, with the joEdit command that fixes it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Issue {
    pub problem: String,
    pub fix: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Loudness {
    pub lufs: f64,  // average loudness. Online video aims for about -14
    pub peak: f64,  // loudest moment in dB. Above -1 may distort
    pub range: f64, // how much the loudness changes (LU)
    pub verdict: String,
    pub issues: Vec<Issue>,
}

// The first number after a label in ffmpeg's ebur128 summary, e.g. "I:  -23.0 LUFS".
fn summary_number(summary: &str, pattern: &str) -> Option<String> {
    regex::Regex::new(pattern).ok()?.captures(summary).map(|c| c[1].to_string())
}

/// Measure loudness the way broadcasters and YouTube do (EBU R128).
pub fn loudness(input: &str) -> Result<Loudness> {
    let log = analyze(input, "audio", "ebur128=peak=true")?;
    let summary = &log[log.rfind("Summary:").unwrap_or(0)..];
    let lufs = summary_number(summary, r"I:\s+(-?[\d.]+) LUFS").map(|t| js_number(&t)).unwrap_or(-70.0);
    let range = summary_number(summary, r"LRA:\s+([\d.]+) LU").map(|t| js_number(&t)).unwrap_or(0.0);
    let peak_text = summary_number(summary, r"Peak:\s+(-?[\d.]+|-inf) dBFS").unwrap_or_else(|| "-inf".into());
    let peak = if peak_text == "-inf" { -100.0 } else { js_number(&peak_text) };

    let mut issues = Vec::new();
    let file = serde_json::to_string(input)?;
    let normalize = format!("{CLI} sound normalize {file} fixed-sound.wav");
    let issue = |problem: String, fix: String| Issue { problem, fix };
    if lufs <= -60.0 {
        issues.push(issue("the sound is silent".into(), format!("add sound: {CLI} video add-audio, or remove it: {CLI} video mute")));
    } else {
        if lufs < -20.0 {
            issues.push(issue(format!("too quiet ({lufs} LUFS, online video aims for -14)"), normalize.clone()));
        }
        if lufs > -9.0 {
            issues.push(issue(format!("too loud ({lufs} LUFS, online video aims for -14)"), normalize.clone()));
        }
        if peak > -1.0 {
            issues.push(issue(format!("peaks at {peak} dB may distort (clip)"), normalize));
        }
    }
    let verdict = if issues.is_empty() { "good".to_string() } else { issues.iter().map(|i| i.problem.as_str()).collect::<Vec<_>>().join("; ") };
    Ok(Loudness { lufs, peak, range, verdict, issues })
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Silence {
    pub start: f64,
    pub end: f64,
    pub duration: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Silences {
    pub silences: Vec<Silence>,
    pub count: usize,
    pub total: f64,
}

/// Find quiet parts. db: how quiet counts as silence (-35 is good for speech). min: shortest gap in seconds.
pub fn silences(input: &str, db: f64, min: f64) -> Result<Silences> {
    let duration = sound::info(input)?.duration;
    let log = analyze(input, "audio", &format!("silencedetect=n={db}dB:d={min}"))?;
    let numbers = |pattern: &str| -> Vec<f64> {
        let pattern = regex::Regex::new(pattern).expect("pattern");
        pattern.captures_iter(&log).map(|c| js_number(&c[1])).collect()
    };
    let starts: Vec<f64> = numbers(r"silence_start: (-?[\d.]+)").into_iter().map(|s| s.max(0.0)).collect();
    let ends = numbers(r"silence_end: ([\d.]+)");
    // If the file ends while silent, there is no silence_end, so the end of the file is used.
    let list: Vec<Silence> = starts
        .iter()
        .enumerate()
        .map(|(n, start)| {
            let end = ends.get(n).copied().unwrap_or(duration);
            Silence { start: round(*start), end: round(end), duration: round(end - start) }
        })
        .collect();
    let total = round(list.iter().map(|s| s.duration).sum());
    Ok(Silences { count: list.len(), silences: list, total })
}

/// Loudness of each video frame, from 0 (silent) to 1 (loudest moment). Used for audio-reactive graphics.
pub fn levels(input: &str, fps: f64) -> Result<Vec<f64>> {
    let _ = (input, fps);
    todo!("listen::levels")
}

/// Tempo (BPM), the time of every beat, and the downbeats (the first beat of each bar).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Beats {
    pub bpm: f64,
    pub beats: Vec<f64>,
    pub count: usize,
    pub downbeats: Vec<f64>,
    pub bars: usize,
}

/// Find the beat. beats_per_bar: 4 for most music, 3 for a waltz.
pub fn beats(input: &str, beats_per_bar: u32) -> Result<Beats> {
    let _ = (input, beats_per_bar);
    todo!("listen::beats")
}

/// How much bass, middle and treble a sound has: each octave band in dB compared with the whole sound.
/// Answers { bands, strongest } and, with a reference, { reference, difference }.
pub fn bands(input: &str, reference: Option<&str>) -> Result<Answer> {
    let _ = (input, reference);
    todo!("listen::bands")
}

/// A moment the sound gets much louder.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Jump {
    pub time: f64,
    pub rise: f64,
}

/// Loudness over time (dB) every `every` seconds, for the whole sound (`full`) and the low end (`low`), plus the biggest jumps.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Energy {
    pub every: f64,
    pub full: Vec<f64>,
    pub low: Vec<f64>,
    pub jumps: Vec<Jump>,
}

pub fn energy(input: &str, every: f64) -> Result<Energy> {
    let _ = (input, every);
    todo!("listen::energy")
}

// ---------- Words ----------

/// A word and when it is said. Transcripts from `listen speakers` also say who said it (captions color by speaker).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Word {
    pub word: String,
    pub start: f64,
    pub end: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speaker: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Segment {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

/// A words.json file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Transcript {
    pub language: String,
    pub text: String,
    pub words: Vec<Word>,
    pub segments: Vec<Segment>,
}

/// Mono sound as numbers at `rate` per second (AI models want 16000 or 48000), from `from` to `to` seconds. Works on video files too.
pub fn mono_samples(input: &str, rate: u32, from: f64, to: Option<f64>) -> Result<Vec<f32>> {
    let _ = (input, rate, from, to);
    todo!("listen::mono_samples")
}

/// Whisper sizes (each is an AI model to install) and their model names.
pub const WHISPER_MODELS: &[(&str, &str)] = &[("tiny", "whisper-tiny"), ("base", "whisper"), ("small", "whisper-small"), ("turbo", "whisper-turbo")];

/// Pauses in speech (16 kHz numbers): [start, end] of every stretch quieter than -30 dB of the loudest moment for 40 ms or more.
pub fn speech_pauses(audio: &[f32]) -> Vec<[f64; 2]> {
    let _ = audio;
    todo!("listen::speech_pauses")
}

/// Split words into short groups that fit on screen: at most max_chars, a new group after a pause or a sentence end.
pub fn word_groups(words: &[Word], max_chars: usize) -> Vec<Vec<Word>> {
    let _ = (words, max_chars);
    todo!("listen::word_groups")
}

/// Subtitle file text: format "srt" (numbered) or "vtt" (WebVTT).
pub fn subtitle_text(words: &[Word], format: &str, max_chars: usize) -> String {
    let _ = (words, format, max_chars);
    todo!("listen::subtitle_text")
}

/// Turn a transcript (words.json) into a .srt or .vtt file. Answers { lines, format }.
pub fn subtitles(transcript: &str, output: &str, max_chars: usize) -> Result<Answer> {
    let _ = (transcript, output, max_chars);
    todo!("listen::subtitles")
}

/// What `transcribe` made.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Transcribed {
    pub language: String,
    pub words: usize,
    pub text: String,
}

/// Speech to text with the time of every word (Whisper). output: words.json, or a .srt/.vtt subtitle file.
/// model: tiny, base, small or turbo. language: a code or name ("fr", "french"), or "" to find it.
pub fn transcribe(input: &str, output: &str, model: &str, language: &str) -> Result<Transcribed> {
    let _ = (input, output, model, language);
    todo!("listen::transcribe")
}

/// A stretch of sound and its CLAP vector.
#[derive(Debug, Clone, PartialEq)]
pub struct SoundVector {
    pub start: f64,
    pub end: f64,
    pub vector: Vec<f32>,
}

/// CLAP vectors for every `window` seconds of 48 kHz mono sound.
pub fn sound_vectors(audio: &[f32], window: f64) -> Result<Vec<SoundVector>> {
    let _ = (audio, window);
    todo!("listen::sound_vectors")
}

/// The CLAP vector of a description ("dog barking").
pub fn sound_words_vector(text: &str) -> Result<Vec<f32>> {
    let _ = text;
    todo!("listen::sound_words_vector")
}

/// Search sounds by meaning. Answers { query, searched, matches }.
pub fn find(input: &str, query: &str, top: usize, window: f64) -> Result<Answer> {
    let _ = (input, query, top, window);
    todo!("listen::find")
}

/// Everyday sounds that sound_tags names.
pub const SOUND_LABELS: &[&str] = &[
    "speech", "music", "singing", "laughter", "applause", "crowd", "dog barking", "birds", "car engine", "siren",
    "wind", "rain", "water", "explosion", "gunshot", "footsteps", "door knock", "bell", "phone ringing", "typing",
];

/// A sound label and the moments ([start, end] seconds) it is heard.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SoundTag {
    pub label: String,
    pub moments: Vec<[f64; 2]>,
}

/// What can be heard when: the best-fitting SOUND_LABELS name for every few seconds, joined into moments.
pub fn sound_tags(input: &str, window: f64) -> Result<Vec<SoundTag>> {
    let _ = (input, window);
    todo!("listen::sound_tags")
}

/// Options for `speakers`.
#[derive(Debug, Clone, Default)]
pub struct SpeakersOptions {
    pub transcript: Option<String>,
    pub count: Option<usize>,
    pub model: Option<String>,
}

/// Who speaks when: writes a words.json whose words carry a speaker. Answers a summary.
pub fn speakers(input: &str, output: &str, options: &SpeakersOptions) -> Result<Answer> {
    let _ = (input, output, options);
    todo!("listen::speakers")
}

// ---------- Commands ----------

pub fn commands() -> Commands {
    Commands::from([
        (
            "wave",
            Command::new("wave <sound> <output.png> [--width 1200] [--height 240]", |a| {
                let (input, output) = in_out(a)?;
                wave(&input, &output, optional_number_flag(a, "width", 1200.0)? as u32, optional_number_flag(a, "height", 240.0)? as u32)?;
                answer(())
            }),
        ),
        (
            "spectrum",
            Command::new("spectrum <sound> <output.png>", |a| {
                let (input, output) = in_out(a)?;
                spectrum(&input, &output)?;
                answer(())
            }),
        ),
        ("loudness", Command::new("loudness <sound>", |a| answer(loudness(&require_file(a.arg(0))?)?))),
        (
            "silences",
            Command::new("silences <sound> [--db -35] [--min 0.5]", |a| {
                answer(silences(&require_file(a.arg(0))?, optional_number_flag(a, "db", -35.0)?, optional_number_flag(a, "min", 0.5)?)?)
            }),
        ),
        (
            "beats",
            Command::new("beats <sound> [--beats-per-bar 4]  (beat times, downbeats and bars)", |a| {
                let per_bar = optional_number_flag(a, "beats-per-bar", 4.0)?;
                if per_bar.fract() != 0.0 || !(1.0..=16.0).contains(&per_bar) {
                    bail!("--beats-per-bar is a whole number from 1 to 16 (4 for most music, 3 for a waltz).");
                }
                answer(beats(&require_file(a.arg(0))?, per_bar as u32)?)
            }),
        ),
        (
            "bands",
            Command::new("bands <sound> [--reference ref.wav]  (bass/middle/treble balance per octave, in dB; with a reference: the difference)", |a| {
                bands(&require_file(a.arg(0))?, a.flag("reference"))
            }),
        ),
        (
            "energy",
            Command::new("energy <sound> [--every 0.1]  (loudness over time, full and low end, and the biggest jumps)", |a| {
                let every = optional_number_flag(a, "every", 0.1)?;
                if !(0.02..=10.0).contains(&every) {
                    bail!("--every is seconds between measurements, from 0.02 to 10.");
                }
                answer(energy(&require_file(a.arg(0))?, every)?)
            }),
        ),
        (
            "transcribe",
            Command::new(
                format!(
                    "transcribe <sound> <output.json|.srt|.vtt> [--model {}] [--language en]  (language is found automatically if not given; .srt/.vtt = a subtitle file)",
                    WHISPER_MODELS.iter().map(|(size, _)| *size).collect::<Vec<_>>().join("|")
                ),
                |a| {
                    let (input, output) = in_out(a)?;
                    answer(transcribe(&input, &output, a.flag("model").unwrap_or("base"), a.flag("language").unwrap_or(""))?)
                },
            ),
        ),
        (
            "subtitles",
            Command::new("subtitles <words.json> <output.srt|.vtt> [--max-chars 42]  (a subtitle file from a transcript, for players and platforms)", |a| {
                let (input, output) = in_out(a)?;
                subtitles(&input, &output, optional_number_flag(a, "max-chars", 42.0)? as usize)
            }),
        ),
        (
            "find",
            Command::new(
                r#"find <sound|video> --query "dog barking" (short labels work best) [--top 5] [--window 4]  (search sounds by meaning; needs: install sounds)"#,
                |a| find(&require_file(a.arg(0))?, a.flag("query").unwrap_or(""), optional_number_flag(a, "top", 5.0)? as usize, optional_number_flag(a, "window", 4.0)?),
            ),
        ),
        (
            "speakers",
            Command::new("speakers <sound> <output.json> [--transcript words.json] [--speakers N] [--model base]  (who speaks when; needs: install speakers)", |a| {
                let (input, output) = in_out(a)?;
                let options = SpeakersOptions { transcript: a.flag_string("transcript"), count: a.number("speakers")?.map(|n| n as usize), model: a.flag_string("model") };
                speakers(&input, &output, &options)
            }),
        ),
    ])
}
