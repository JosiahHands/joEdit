//! Listen: lets the agent hear results. Waveform and spectrum pictures, loudness, silences, beats, tonal balance,
//! energy, transcripts (Whisper via ONNX Runtime, also straight to .srt/.vtt), subtitles, sound search (CLAP)
//! and who speaks when (WavLM).
//! Works on audio files and on the sound of video files.
//! CLI:     joedit listen <command> ...

use crate::areas::sound;
use crate::core::shared::*;
use ort::session::{Session, SessionInputValue};
use ort::value::{DynValue, Tensor, ValueType};
use std::borrow::Cow;
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use tokenizers::Tokenizer;

// ---------- Pictures of sound ----------

/// Waveform picture with a time ruler underneath. Loud parts are tall, silence is flat.
pub fn wave(input: &str, output: &str, width: u32, height: u32) -> Result<()> {
    let duration = sound::info(input)?.duration;
    with_temp_dir(|folder| {
        let plain = file_in(folder, "wave.png");
        let filter = format!("aformat=channel_layouts=mono,showwavespic=s={width}x{height}:colors=0x4FC3F7");
        ffmpeg(&strings!["-i", input, "-filter_complex", filter, "-frames:v", "1", plain])?;
        // The wave on a dark background, with time labels at the start, 1/4, 1/2, 3/4 and end.
        let mut surface = new_surface(width, height + 24)?;
        let canvas = surface.canvas();
        let mut background = skia_safe::Paint::default();
        background.set_color(parse_color("#202020")?);
        canvas.draw_rect(skia_safe::Rect::from_wh(width as f32, (height + 24) as f32), &background);
        canvas.draw_image(load_image(&plain)?, (0, 0), None);
        for part in [0.0, 0.25, 0.5, 0.75, 1.0] {
            let (align, nudge) = if part == 0.0 {
                ("left", 4.0)
            } else if part == 1.0 {
                ("right", -4.0)
            } else {
                ("center", 0.0)
            };
            let style = TextStyle { size: Some(14.0), weight: Some(Weight::Number(500.0)), align: Some(align.into()), ..Default::default() };
            draw_text(canvas, &format_time(part * duration), part * f64::from(width) + nudge, f64::from(height) + 4.0, &style)?;
        }
        save_canvas(&mut surface, output, 0)
    })
}

/// Spectrogram picture: time left to right, pitch bottom to top, brightness = loudness.
/// Good for seeing hum, hiss, music vs speech, and where sounds start.
pub fn spectrum(input: &str, output: &str) -> Result<()> {
    sound::info(input)?; // fails early with a clear message if there is no sound
    ffmpeg(&strings!["-i", input, "-lavfi", "showspectrumpic=s=1200x400:legend=1", "-frames:v", "1", output])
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

// ---------- Beats ----------

const RATE: u32 = 11025; // samples per second used for beat finding (plenty for drums and clicks)
const HOP: usize = 128; // samples between measurements (about 12 ms)
const WINDOW: usize = 256; // samples in each loudness measurement

// Raw little-endian 32-bit float samples (ffmpeg's f32le) as numbers.
fn floats(bytes: &[u8]) -> Vec<f32> {
    bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect()
}

// Decode any sound to mono numbers between -1 and 1.
fn samples(input: &str) -> Result<Vec<f32>> {
    sound::info(input)?; // a clear message when the file has no sound
    let bytes = run_bytes("ffmpeg", &strings!["-hide_banner", "-loglevel", "error", "-i", input, "-ac", "1", "-ar", RATE, "-f", "f32le", "-"])?;
    Ok(floats(&bytes))
}

// The position of the largest number (the first one if several are equal), like indexOf(Math.max(...values)).
fn index_of_max(values: &[f64]) -> usize {
    let mut best = 0;
    for (n, value) in values.iter().enumerate() {
        if *value > values[best] {
            best = n;
        }
    }
    best
}

/// Loudness of each video frame, from 0 (silent) to 1 (loudest moment). Used for audio-reactive graphics.
pub fn levels(input: &str, fps: f64) -> Result<Vec<f64>> {
    let data = samples(input)?;
    let per_frame = f64::from(RATE) / fps;
    let frames = (data.len() as f64 / per_frame).floor() as usize;
    let mut values = Vec::with_capacity(frames);
    for f in 0..frames {
        let start = (f as f64 * per_frame).floor() as usize;
        let end = ((f + 1) as f64 * per_frame).floor() as usize;
        let sum: f64 = data[start..end].iter().map(|&v| f64::from(v) * f64::from(v)).sum();
        values.push((sum / (end - start) as f64).sqrt()); // RMS = average strength
    }
    let loudest = values.iter().copied().fold(1e-9, f64::max);
    Ok(values.iter().map(|v| round_to(v / loudest, 3)).collect())
}

// How much the sound suddenly gets louder at each moment. Peaks are drum hits, notes and claps.
fn onset_strength(data: &[f32]) -> Vec<f64> {
    let frames = data.len().saturating_sub(WINDOW) / HOP;
    let mut strength = Vec::with_capacity(frames);
    let mut previous = 0.0;
    for f in 0..frames {
        let energy: f64 = data[f * HOP..f * HOP + WINDOW].iter().map(|&v| f64::from(v) * f64::from(v)).sum();
        let level = (1.0 + 1000.0 * energy).ln(); // log makes quiet and loud songs comparable
        strength.push((level - previous).max(0.0)); // only count sound getting louder
        previous = level;
    }
    strength
}

// Find the beat length (in frames) by checking which spacing lines the hits up best.
fn beat_period(strength: &[f64], frames_per_second: f64) -> usize {
    let mut best_lag = 0;
    let mut best_score = -1.0;
    // Try every tempo from 60 to 200 BPM.
    let min_lag = (frames_per_second * 60.0 / 200.0).floor() as usize;
    let max_lag = (frames_per_second * 60.0 / 60.0).ceil() as usize;
    for lag in min_lag..=max_lag {
        let mut score = 0.0;
        for i in 0..strength.len().saturating_sub(lag) {
            score += strength[i] * strength[i + lag];
        }
        score /= strength.len() as f64 - lag as f64;
        // Prefer tempos near 120 BPM, so a song is not reported at half or double speed.
        let bpm = frames_per_second * 60.0 / lag as f64;
        score *= (-0.5 * ((bpm / 120.0).log2() / 0.9).powi(2)).exp();
        if score > best_score {
            best_score = score;
            best_lag = lag;
        }
    }
    best_lag
}

// The strength at a frame position (rounded like Math.round), 0 outside the sound.
fn strength_at(strength: &[f64], f: f64) -> f64 {
    let n = js_round(f);
    if n < 0.0 { 0.0 } else { strength.get(n as usize).copied().unwrap_or(0.0) }
}

// How well a beat grid (period and first beat, in frames) lines up with the hits: the strength under each beat.
fn grid_score(strength: &[f64], period: f64, offset: f64) -> f64 {
    let mut score = 0.0;
    let mut f = offset;
    while f < strength.len() as f64 {
        score += strength_at(strength, f);
        f += period;
    }
    score
}

// Find where the first beat is, so the beat grid lines up with the actual hits.
fn beat_offset(strength: &[f64], period: f64) -> f64 {
    let mut best_offset = 0.0;
    let mut best_score = -1.0;
    let mut offset = 0.0;
    while offset < period {
        let score = grid_score(strength, period, offset);
        if score > best_score {
            best_score = score;
            best_offset = offset;
        }
        offset += 1.0;
    }
    best_offset
}

// The beat length in whole frames is only roughly right (140 BPM would read as 139.7). Try lengths between
// the neighbouring frames, in small steps, and keep the one that lines up best over the whole song.
fn fine_period(strength: &[f64], period: usize) -> (f64, f64) {
    let period = period as f64;
    let (mut best_period, mut best_offset, mut best_score) = (period, beat_offset(strength, period), -1.0);
    let mut p = period - 1.0;
    while p <= period + 1.0 {
        let offset = beat_offset(strength, p);
        let score = grid_score(strength, p, offset);
        if score > best_score {
            (best_period, best_offset, best_score) = (p, offset, score);
        }
        p += 0.01;
    }
    (best_period, best_offset)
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
/// Use the times to cut video on the beat, and the downbeats (where the kick drum lands) for the big cuts.
pub fn beats(input: &str, beats_per_bar: u32) -> Result<Beats> {
    let data = samples(input)?;
    if data.len() < RATE as usize * 3 {
        bail!("The sound is too short to find a beat (needs 3+ seconds).");
    }
    let per_bar = beats_per_bar.max(1) as usize;
    let frames_per_second = f64::from(RATE) / HOP as f64;
    let strength = onset_strength(&data);
    let (period, offset) = fine_period(&strength, beat_period(&strength, frames_per_second));
    // The grid may start a beat late (the very first hit has nothing before it to compare with): step back while a beat fits.
    let mut first = offset;
    while first - period > -2.0 {
        first -= period;
    }
    let mut frames = Vec::new();
    let mut f = first.max(0.0);
    while f < strength.len() as f64 {
        frames.push(f);
        f += period;
    }
    // Each strength value describes the sound at the end of its measurement window.
    let time = |f: f64| round((f * HOP as f64 + WINDOW as f64) / f64::from(RATE));
    // Downbeats: of the beats_per_bar ways to group the beats into bars, the one whose first beats have the most low end
    // (the kick and bass land on beat 1), helped by how big the hit is (chords change and cymbals crash on beat 1).
    let low = low_pass(&data, 150.0, RATE);
    let low_energy = |f: f64| {
        let start = js_round(f * HOP as f64 + WINDOW as f64 / 2.0) as usize;
        let stop = low.len().min(start + js_round(0.06 * f64::from(RATE)) as usize);
        (start..stop).map(|i| f64::from(low[i]) * f64::from(low[i])).sum::<f64>()
    };
    let hit_size = |f: f64| [-2.0, -1.0, 0.0, 1.0, 2.0].iter().map(|d| strength_at(&strength, js_round(f) + d)).fold(f64::NEG_INFINITY, f64::max);
    let phase_average = |measure: &dyn Fn(f64) -> f64| -> Vec<f64> {
        (0..per_bar)
            .map(|k| {
                let values: Vec<f64> = frames.iter().enumerate().filter(|(n, _)| n % per_bar == k).map(|(_, f)| measure(*f)).collect();
                values.iter().sum::<f64>() / values.len().max(1) as f64
            })
            .collect()
    };
    let lows = phase_average(&low_energy);
    let hits = phase_average(&hit_size);
    let share = |values: &[f64], k: usize| values[k] / values.iter().sum::<f64>().max(1e-12);
    // Most music starts on beat 1, so the first beat with sound gets a small bonus. It only decides near-ties,
    // e.g. rock with the kick on beats 1 and 3, or a kick on every beat.
    let loudest_hit = frames.iter().map(|f| hit_size(*f)).fold(f64::NEG_INFINITY, f64::max);
    let first_sounding = frames.iter().position(|f| hit_size(*f) > 0.3 * loudest_hit).unwrap_or(0) % per_bar;
    let scores: Vec<f64> = (0..per_bar).map(|k| share(&lows, k) + 0.5 * share(&hits, k) + if k == first_sounding { 0.05 } else { 0.0 }).collect();
    let phase = index_of_max(&scores);
    let downbeats: Vec<f64> = frames.iter().enumerate().filter(|(n, _)| n % per_bar == phase).map(|(_, f)| time(*f)).collect();
    Ok(Beats {
        bpm: round_to(frames_per_second * 60.0 / period, 1),
        beats: frames.iter().map(|f| time(*f)).collect(),
        count: frames.len(),
        bars: downbeats.len(),
        downbeats,
    })
}

// Keep only the low sound (below `hz`): two simple smoothing passes.
fn low_pass(data: &[f32], hz: f64, rate: u32) -> Vec<f32> {
    let a = (-2.0 * std::f64::consts::PI * hz / f64::from(rate)).exp();
    let mut one = 0.0;
    let mut two = 0.0;
    data.iter()
        .map(|&v| {
            one = a * one + (1.0 - a) * f64::from(v);
            two = a * two + (1.0 - a) * one;
            two as f32
        })
        .collect()
}

// ---------- Tonal balance and energy ----------

/// How much bass, middle and treble a sound has: each octave band in dB compared with the whole sound.
/// Answers { bands, strongest } and, with a reference, { reference, difference }
/// (how far each band is from it: positive = this sound has more there).
pub fn bands(input: &str, reference: Option<&str>) -> Result<Answer> {
    let named = |values: &[f64]| -> IndexMap<String, f64> { sound::BAND_CENTERS.iter().zip(values).map(|(c, v)| (sound::band_name(*c), *v)).collect() };
    let levels = sound::band_levels(&sound::mono_of(&require_file(input)?)?, sound::RATE)?;
    let strongest = sound::band_name(sound::BAND_CENTERS[index_of_max(&levels)]);
    let Some(reference) = reference.filter(|r| !r.is_empty()) else {
        return answer(json!({ "bands": named(&levels), "strongest": strongest }));
    };
    let target = sound::band_levels(&sound::mono_of(&require_file(reference)?)?, sound::RATE)?;
    let difference: Vec<f64> = levels.iter().zip(&target).map(|(v, t)| round_to(v - t, 1)).collect();
    answer(json!({ "bands": named(&levels), "strongest": strongest, "reference": named(&target), "difference": named(&difference) }))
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

/// The loudness over time (dB), for the whole sound and for the low end (below 150 Hz: kick and bass),
/// plus the biggest jumps: the moments the sound gets much louder (drops), to check that they land on cuts.
pub fn energy(input: &str, every: f64) -> Result<Energy> {
    let data = samples(input)?;
    let low = low_pass(&data, 150.0, RATE);
    let size = js_round(every * f64::from(RATE)).max(1.0) as usize;
    let db = |values: &[f32], start: usize| {
        let sum: f64 = values[start..start + size].iter().map(|&v| f64::from(v) * f64::from(v)).sum();
        round_to(10.0 * (sum / size as f64 + 1e-10).log10(), 1)
    };
    let mut full = Vec::new();
    let mut bass = Vec::new();
    let mut start = 0;
    while start + size <= data.len() {
        full.push(db(&data, start));
        bass.push(db(&low, start));
        start += size;
    }
    // A jump: the half second after is much louder than the half second before.
    let reach = js_round(0.5 / every).max(1.0) as usize;
    let average = |from: usize, to: usize| {
        let to = to.min(full.len());
        full[from.min(to)..to].iter().sum::<f64>() / (to as f64 - from as f64).max(1.0)
    };
    let rises: Vec<f64> = (0..full.len()).map(|i| if i < reach || i + reach > full.len() { 0.0 } else { average(i, i + reach) - average(i - reach, i) }).collect();
    let mut jumps: Vec<(usize, Jump)> = rises.iter().enumerate().map(|(i, rise)| (i, Jump { time: round(i as f64 * every), rise: round_to(*rise, 1) })).collect();
    jumps.retain(|(i, jump)| {
        let neighbours = &rises[i.saturating_sub(reach)..(i + reach + 1).min(rises.len())];
        jump.rise >= 6.0 && rises[*i] == neighbours.iter().copied().fold(f64::NEG_INFINITY, f64::max)
    });
    jumps.sort_by(|a, b| b.1.rise.total_cmp(&a.1.rise));
    jumps.truncate(10);
    jumps.sort_by(|a, b| a.1.time.total_cmp(&b.1.time));
    Ok(Energy { every, full, low: bass, jumps: jumps.into_iter().map(|(_, j)| j).collect() })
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
    require_file(input)?;
    let mut args = strings!["-hide_banner", "-loglevel", "error"];
    if from != 0.0 {
        args.extend(strings!["-ss", from]);
    }
    args.extend(strings!["-i", input]);
    if let Some(to) = to {
        args.extend(strings!["-t", (to - from).max(0.01)]);
    }
    args.extend(strings!["-vn", "-ac", "1", "-ar", rate, "-f", "f32le", "-"]);
    Ok(floats(&run_bytes("ffmpeg", &args)?))
}

/// Whisper sizes (each is an AI model to install) and their model names.
/// Bigger is more accurate but slower. All understand about 100 languages.
pub const WHISPER_MODELS: &[(&str, &str)] = &[("tiny", "whisper-tiny"), ("base", "whisper"), ("small", "whisper-small"), ("turbo", "whisper-turbo")];

// Whisper's word times can be off by a tenth of a second or more, so they are lined up with the sound itself (16 kHz).
// The real pauses are found (quiet for 40 ms or more); every gap between words is matched, in order, to the nearest
// pause within 0.3 s, and the words around it are moved to the pause's edges. Gaps with no pause near (words that
// run together) stay as Whisper heard them.

/// Pauses in speech (16 kHz numbers): [start, end] of every stretch quieter than -30 dB of the loudest moment for 40 ms or more.
pub fn speech_pauses(audio: &[f32]) -> Vec<[f64; 2]> {
    let steps = audio.len().div_ceil(160); // 10 ms each
    let level: Vec<f32> = (0..steps)
        .map(|f| {
            let sum: f64 = audio[f * 160..((f + 1) * 160).min(audio.len())].iter().map(|&v| f64::from(v) * f64::from(v)).sum();
            (sum / 160.0).sqrt() as f32
        })
        .collect();
    let quiet = level.iter().fold(0.0f64, |a, &b| a.max(f64::from(b))) * 0.03;
    let mut pauses = Vec::new();
    let mut from: Option<usize> = None;
    for f in 0..=steps {
        let silent = level.get(f).is_some_and(|&l| f64::from(l) <= quiet); // past the end counts as sound
        if silent && from.is_none() {
            from = Some(f);
        }
        if let Some(start) = from
            && !silent
        {
            if f - start >= 4 {
                pauses.push([start as f64 / 100.0, f as f64 / 100.0]);
            }
            from = None;
        }
    }
    pauses
}

// Matches so far while lining up words with pauses: the cost and which gap got which pause.
#[derive(Clone)]
struct Matching {
    cost: f64,
    matches: Vec<(usize, usize)>,
}

fn align_words(words: &[Word], audio: &[f32]) -> Vec<Word> {
    if words.is_empty() {
        return Vec::new();
    }
    // 1. The real pauses.
    let pauses = speech_pauses(audio);
    let steps = audio.len().div_ceil(160) as f64;
    let n = words.len();
    let mut aligned = words.to_vec();
    // 2. Speech starts where the silence at the start ends, and stops where the silence at the end starts.
    let first = pauses.iter().position(|p| p[0] == 0.0);
    if let Some(first) = first
        && (pauses[first][1] - aligned[0].start).abs() <= 0.3
    {
        aligned[0].start = pauses[first][1];
    }
    let last = pauses.iter().rposition(|p| p[1] >= steps / 100.0 - 0.01);
    if let Some(last) = last
        && (pauses[last][0] - aligned[n - 1].end).abs() <= 0.3
    {
        aligned[n - 1].end = pauses[last][0];
    }
    let inner: Vec<[f64; 2]> = pauses.iter().enumerate().filter(|(i, _)| Some(*i) != first && Some(*i) != last).map(|(_, p)| *p).collect();
    // 3. Gap k is between word k-1 and word k. Distance: from the middle of Whisper's gap to the pause (0 if inside it).
    let distance = |k: usize, [start, end]: [f64; 2]| {
        let at = (words[k - 1].end + words[k].start) / 2.0;
        if at < start {
            start - at
        } else if at > end {
            at - end
        } else {
            0.0
        }
    };
    // Best matching in order (each pause used once): cost = how far each match is, plus 0.12 for a gap left unmatched.
    // States: the last pause used (-1 = none) -> the matching so far. Old states that can no longer differ are merged.
    let mut states: IndexMap<i64, Matching> = IndexMap::from([(-1, Matching { cost: 0.0, matches: Vec::new() })]);
    for k in 1..n {
        let candidates: Vec<(usize, f64)> = inner.iter().enumerate().map(|(j, p)| (j, distance(k, *p))).filter(|(_, d)| *d <= 0.3).collect();
        let mut next: IndexMap<i64, Matching> = IndexMap::new();
        let mut keep = |last: i64, cost: f64, matches: Vec<(usize, usize)>| {
            if next.get(&last).is_none_or(|old| cost < old.cost) {
                next.insert(last, Matching { cost, matches });
            }
        };
        for (last, state) in &states {
            keep(*last, state.cost + 0.12, state.matches.clone());
            for (j, d) in &candidates {
                if *j as i64 > *last {
                    let mut matches = state.matches.clone();
                    matches.push((k, *j));
                    keep(*j as i64, state.cost + d, matches);
                }
            }
        }
        // States whose last pause is before every candidate of the next gaps behave the same: keep only the cheapest.
        let lowest = candidates.iter().map(|(j, _)| *j as i64).min().unwrap_or(i64::MAX);
        let mut early: Option<(i64, Matching)> = None;
        for (last, state) in &next {
            if *last < lowest && early.as_ref().is_none_or(|(_, e)| state.cost < e.cost) {
                early = Some((*last, state.clone()));
            }
        }
        states = next.into_iter().filter(|(last, _)| *last >= lowest).collect();
        if let Some((last, state)) = early {
            states.insert(last, state);
        }
    }
    // The cheapest (the first one on a tie, like a stable sort).
    let best = states.values().fold(None::<&Matching>, |best, s| if best.is_none_or(|b| s.cost < b.cost) { Some(s) } else { best });
    // 4. Move the words on both sides of each matched pause onto its edges.
    for (k, j) in best.map(|b| b.matches.clone()).unwrap_or_default() {
        aligned[k - 1].end = inner[j][0];
        aligned[k].start = inner[j][1];
    }
    aligned.into_iter().map(|w| Word { word: w.word, start: round(w.start), end: round((w.start + 0.03).max(w.end)), speaker: None }).collect()
}

// True if the text ends a sentence (. ? or !).
fn ends_sentence(text: &str) -> bool {
    text.ends_with(['.', '?', '!'])
}

// Group words into sentences: a new one after . ? ! or a pause longer than 0.8 s.
fn sentences(words: &[Word]) -> Vec<Segment> {
    let mut segments = Vec::new();
    let mut current: Vec<&Word> = Vec::new();
    for (n, word) in words.iter().enumerate() {
        current.push(word);
        let next = words.get(n + 1);
        if next.is_none_or(|next| ends_sentence(&word.word) || next.start - word.end > 0.8 || current.len() >= 30) {
            let text = current.iter().map(|w| w.word.as_str()).collect::<Vec<_>>().join(" ");
            segments.push(Segment { start: current[0].start, end: word.end, text });
            current.clear();
        }
    }
    segments
}

// ---------- Subtitle files ----------

/// Split words into short groups that fit on screen: at most max_chars, a new group after a pause or a sentence end.
/// Used for subtitle files here and for burned-in captions (graphics).
pub fn word_groups(words: &[Word], max_chars: usize) -> Vec<Vec<Word>> {
    let mut groups = Vec::new();
    let mut current: Vec<Word> = Vec::new();
    for word in words {
        // Lengths count like JavaScript's .length (UTF-16 units: an emoji counts 2), as captions always have.
        let length = current.iter().map(|w| w.word.as_str()).collect::<Vec<_>>().join(" ").encode_utf16().count() + word.word.encode_utf16().count() + 1;
        let previous = current.last();
        let pause = previous.map(|p| word.start - p.end).unwrap_or(0.0);
        let sentence_ended = previous.is_some_and(|p| ends_sentence(&p.word));
        if !current.is_empty() && (length > max_chars || pause > 0.7 || sentence_ended) {
            groups.push(std::mem::take(&mut current));
        }
        current.push(word.clone());
    }
    if !current.is_empty() {
        groups.push(current);
    }
    groups
}

// "srt" or "vtt" from a file name, or "" for other files.
fn subtitle_format(file: &str) -> &'static str {
    match file.rsplit('.').next().unwrap_or("").to_lowercase().as_str() {
        "srt" => "srt",
        "vtt" => "vtt",
        _ => "",
    }
}

/// Subtitle file text: format "srt" (numbered) or "vtt" (WebVTT), each line on screen while it is said.
pub fn subtitle_text(words: &[Word], format: &str, max_chars: usize) -> String {
    let srt = format == "srt";
    let stamp = |seconds: f64| {
        let ms = js_round(seconds * 1000.0) as i64;
        let time = format!("{:02}:{:02}:{:02}", ms / 3600000, (ms / 60000) % 60, (ms / 1000) % 60);
        format!("{time}{}{:03}", if srt { "," } else { "." }, ms % 1000)
    };
    let groups = word_groups(words, max_chars);
    let cues: Vec<String> = groups
        .iter()
        .enumerate()
        .map(|(n, group)| {
            let start = group[0].start;
            // Stay a moment after the last word (at least 0.8 s on screen), but never past the next line's start.
            let next = groups.get(n + 1).map(|g| g[0].start).unwrap_or(f64::INFINITY);
            let end = (group[group.len() - 1].end + 0.3).max(start + 0.8).min(next);
            let text = group.iter().map(|w| w.word.as_str()).collect::<Vec<_>>().join(" ");
            let number = if srt { format!("{}\n", n + 1) } else { String::new() };
            format!("{number}{} --> {}\n{text}\n", stamp(start), stamp(end))
        })
        .collect();
    format!("{}{}", if format == "vtt" { "WEBVTT\n\n" } else { "" }, cues.join("\n"))
}

// The words of a transcript JSON (none when it has no "words").
fn transcript_words(transcript: &Value, file: &str) -> Result<Vec<Word>> {
    match transcript.get("words") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(words) => serde_json::from_value(words.clone()).map_err(|error| anyhow!("{file}: {error}")),
    }
}

/// Turn a transcript (words.json from transcribe or speakers, or voice speak --words) into a .srt or .vtt file,
/// for players and platforms that show subtitles themselves (YouTube, Vimeo, video players, the web). Answers { lines, format }.
pub fn subtitles(transcript: &str, output: &str, max_chars: usize) -> Result<Answer> {
    let format = subtitle_format(output);
    if format.is_empty() {
        bail!("The output must be a .srt or .vtt file.");
    }
    let words = transcript_words(&read_json(transcript)?, transcript)?;
    if words.is_empty() {
        bail!("{transcript} has no words. Make one with: {CLI} listen transcribe <sound> words.json");
    }
    std::fs::write(output, subtitle_text(&words, format, max_chars))?;
    answer(json!({ "lines": word_groups(&words, max_chars).len(), "format": format }))
}

/// What `transcribe` made.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Transcribed {
    pub language: String,
    pub words: usize,
    pub text: String,
}

/// Speech to text with the time of every word (Whisper). output: words.json, or a .srt/.vtt subtitle file.
/// model: tiny, base, small or turbo (bigger = better but slower). language: a code or name ("fr", "french"), or "" to find it.
pub fn transcribe(input: &str, output: &str, model: &str, language: &str) -> Result<Transcribed> {
    let audio = mono_samples(input, 16000, 0.0, None)?;
    let transcriber = whisper(model)?;
    let spoken = if language.is_empty() { transcriber.detect_language(&audio[..audio.len().min(16000 * 30)])? } else { language.to_string() };
    let mut words: Vec<Word> = Vec::new();
    for piece in transcriber.recognize(&audio, &spoken)? {
        let start = round(piece.start);
        let end = round(piece.end.unwrap_or(piece.start));
        if piece.text.trim().is_empty() {
            continue;
        }
        // A piece without a space in front continues the word before it ("word" + "-level", "aujourd" + "'hui").
        if let Some(last) = words.last_mut()
            && !piece.text.starts_with(char::is_whitespace)
        {
            last.word += piece.text.trim();
            last.end = end;
        } else {
            words.push(Word { word: piece.text.trim().to_string(), start, end, speaker: None });
        }
    }
    let words = align_words(&words, &audio);
    let text = words.iter().map(|w| w.word.as_str()).collect::<Vec<_>>().join(" ");
    let transcript = Transcript { language: spoken, text, segments: sentences(&words), words };
    // A .srt or .vtt output is a subtitle file; anything else gets the full transcript as JSON.
    let format = subtitle_format(output);
    std::fs::write(output, if format.is_empty() { json_pretty(&transcript) } else { subtitle_text(&transcript.words, format, 42) })?;
    let preview = if transcript.text.chars().count() > 200 { format!("{}...", transcript.text.chars().take(200).collect::<String>()) } else { transcript.text.clone() };
    Ok(Transcribed { language: transcript.language, words: transcript.words.len(), text: preview })
}

// ---------- Whisper inside joEdit ----------
// Whisper hears 30 seconds at a time as a log-mel picture of the sound (the encoder), then writes the text one token
// at a time (the decoder, greedy: always the most likely token). Word times come from where the decoder "looks" in
// the sound while writing each token (its cross-attention), lined up with dynamic time warping.
// This follows Transformers.js (which the TypeScript joEdit used) step by step, so the words and times match it.

// Whisper's languages: code and name.
const WHISPER_LANGUAGES: &[(&str, &str)] = &[
    ("en", "english"), ("zh", "chinese"), ("de", "german"), ("es", "spanish"), ("ru", "russian"), ("ko", "korean"),
    ("fr", "french"), ("ja", "japanese"), ("pt", "portuguese"), ("tr", "turkish"), ("pl", "polish"), ("ca", "catalan"),
    ("nl", "dutch"), ("ar", "arabic"), ("sv", "swedish"), ("it", "italian"), ("id", "indonesian"), ("hi", "hindi"),
    ("fi", "finnish"), ("vi", "vietnamese"), ("he", "hebrew"), ("uk", "ukrainian"), ("el", "greek"), ("ms", "malay"),
    ("cs", "czech"), ("ro", "romanian"), ("da", "danish"), ("hu", "hungarian"), ("ta", "tamil"), ("no", "norwegian"),
    ("th", "thai"), ("ur", "urdu"), ("hr", "croatian"), ("bg", "bulgarian"), ("lt", "lithuanian"), ("la", "latin"),
    ("mi", "maori"), ("ml", "malayalam"), ("cy", "welsh"), ("sk", "slovak"), ("te", "telugu"), ("fa", "persian"),
    ("lv", "latvian"), ("bn", "bengali"), ("sr", "serbian"), ("az", "azerbaijani"), ("sl", "slovenian"), ("kn", "kannada"),
    ("et", "estonian"), ("mk", "macedonian"), ("br", "breton"), ("eu", "basque"), ("is", "icelandic"), ("hy", "armenian"),
    ("ne", "nepali"), ("mn", "mongolian"), ("bs", "bosnian"), ("kk", "kazakh"), ("sq", "albanian"), ("sw", "swahili"),
    ("gl", "galician"), ("mr", "marathi"), ("pa", "punjabi"), ("si", "sinhala"), ("km", "khmer"), ("sn", "shona"),
    ("yo", "yoruba"), ("so", "somali"), ("af", "afrikaans"), ("oc", "occitan"), ("ka", "georgian"), ("be", "belarusian"),
    ("tg", "tajik"), ("sd", "sindhi"), ("gu", "gujarati"), ("am", "amharic"), ("yi", "yiddish"), ("lo", "lao"),
    ("uz", "uzbek"), ("fo", "faroese"), ("ht", "haitian creole"), ("ps", "pashto"), ("tk", "turkmen"), ("nn", "nynorsk"),
    ("mt", "maltese"), ("sa", "sanskrit"), ("lb", "luxembourgish"), ("my", "myanmar"), ("bo", "tibetan"), ("tl", "tagalog"),
    ("mg", "malagasy"), ("as", "assamese"), ("tt", "tatar"), ("haw", "hawaiian"), ("ln", "lingala"), ("ha", "hausa"),
    ("ba", "bashkir"), ("jw", "javanese"), ("su", "sundanese"),
];

// Other names people use for some languages.
const LANGUAGE_ALIASES: &[(&str, &str)] = &[
    ("burmese", "my"), ("valencian", "ca"), ("flemish", "nl"), ("haitian", "ht"), ("letzeburgesch", "lb"), ("pushto", "ps"),
    ("panjabi", "pa"), ("moldavian", "ro"), ("moldovan", "ro"), ("sinhalese", "si"), ("castilian", "es"),
];

// A language name or code ("french", "fr", "<|fr|>") as Whisper's code ("fr").
fn whisper_language_code(language: &str) -> Result<String> {
    let mut language = language.to_lowercase();
    let by_name = WHISPER_LANGUAGES.iter().map(|(code, name)| (*name, *code)).chain(LANGUAGE_ALIASES.iter().copied()).find(|(name, _)| *name == language);
    if let Some((_, code)) = by_name {
        return Ok(code.to_string());
    }
    // Perhaps the special token itself.
    if let Some(found) = regex::Regex::new(r"^<\|([a-z]{2})\|>$").expect("pattern").captures(&language) {
        language = found[1].to_string();
    }
    if WHISPER_LANGUAGES.iter().any(|(code, _)| *code == language) {
        return Ok(language);
    }
    let known: Vec<&str> = WHISPER_LANGUAGES.iter().map(|(code, name)| if language.chars().count() == 2 { *code } else { *name }).collect();
    bail!("Language \"{language}\" is not supported. Must be one of: {}", serde_json::to_string(&known)?)
}

// The language name of a code ("en" -> "english").
fn language_name(code: &str) -> Option<&'static str> {
    WHISPER_LANGUAGES.iter().find(|(c, _)| *c == code).map(|(_, name)| *name)
}

// Lock a model to run it (a panic elsewhere does not make it unusable).
fn lock(session: &Mutex<Session>) -> std::sync::MutexGuard<'_, Session> {
    session.lock().unwrap_or_else(|error| error.into_inner())
}

// A tensor for ONNX Runtime from a shape and numbers.
fn tensor<T: ort::value::PrimitiveTensorElementType + Clone + std::fmt::Debug + 'static>(shape: &[usize], data: Vec<T>) -> Result<DynValue> {
    let shape: Vec<i64> = shape.iter().map(|&d| d as i64).collect();
    Ok(Tensor::from_array((shape, data)).map_err(|e| anyhow!("{e}"))?.into_dyn())
}

// The numbers of a model's output, and its shape.
fn output_numbers(value: &DynValue) -> Result<(Vec<usize>, &[f32])> {
    let (shape, data) = value.try_extract_tensor::<f32>().map_err(|e| anyhow!("{e}"))?;
    Ok((shape.iter().map(|&d| d.max(0) as usize).collect(), data))
}

// Run a model with named inputs and give back the outputs asked for (by name).
fn run_model(session: &Mutex<Session>, inputs: Vec<(Cow<'_, str>, SessionInputValue<'_>)>, wanted: &[&str]) -> Result<Vec<DynValue>> {
    let mut session = lock(session);
    let mut outputs = session.run(inputs).map_err(|e| anyhow!("{e}"))?;
    wanted.iter().map(|name| outputs.remove(*name).with_context(|| format!("The model has no \"{name}\" output."))).collect()
}

// A numbers setting from a model's JSON files.
fn setting(json: &Value, key: &str) -> Option<f64> {
    json.get(key).and_then(Value::as_f64)
}

fn token_list(json: &Value, key: &str) -> Vec<i64> {
    json.get(key).and_then(Value::as_array).map(|list| list.iter().filter_map(Value::as_i64).collect()).unwrap_or_default()
}

/// Mel filters (Transformers.js mel_filter_bank): one row per filter, over the FFT's frequency bins.
/// slaney: librosa's mel scale and area normalization (Whisper and CLAP both use it).
fn mel_filter_bank(bins: usize, filters: usize, min_hz: f64, max_hz: f64, rate: f64) -> Vec<Vec<f32>> {
    let hz_to_mel = |hz: f64| if hz >= 1000.0 { 15.0 + (hz / 1000.0).ln() * (27.0 / 6.4f64.ln()) } else { 3.0 * hz / 200.0 };
    let mel_to_hz = |mel: f64| if mel >= 15.0 { 1000.0 * ((6.4f64.ln() / 27.0) * (mel - 15.0)).exp() } else { 200.0 * mel / 3.0 };
    let linspace = |start: f64, end: f64, count: usize| -> Vec<f64> {
        let step = (end - start) / (count - 1) as f64;
        (0..count).map(|i| start + step * i as f64).collect()
    };
    let filter_hz: Vec<f64> = linspace(hz_to_mel(min_hz), hz_to_mel(max_hz), filters + 2).into_iter().map(mel_to_hz).collect();
    let fft_hz = linspace(0.0, (rate / 2.0).floor(), bins);
    (0..filters)
        .map(|i| {
            let enorm = 2.0 / (filter_hz[i + 2] - filter_hz[i]);
            fft_hz
                .iter()
                .map(|hz| {
                    let down = -(filter_hz[i] - hz) / (filter_hz[i + 1] - filter_hz[i]);
                    let up = (filter_hz[i + 2] - hz) / (filter_hz[i + 2] - filter_hz[i + 1]);
                    (down.min(up).max(0.0) * enorm) as f32
                })
                .collect()
        })
        .collect()
}

/// A periodic Hann window.
fn hann_window(length: usize) -> Vec<f64> {
    (0..length).map(|i| 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / length as f64).cos()).collect()
}

/// Power spectrogram through mel filters (Transformers.js `spectrogram` with power 2): frames centred on every
/// `hop` samples (the sound mirrored at both ends), at most `max_frames`. Answers mel[filter][frame].
fn mel_spectrogram(waveform: &[f32], window: &[f64], hop: usize, filters: &[Vec<f32>], max_frames: Option<usize>) -> Vec<Vec<f32>> {
    let size = window.len();
    let pad = size / 2;
    // Mirror the sound at both ends so the first and last frames are centred on real sound.
    let last = waveform.len().saturating_sub(1).max(1);
    let reflect = |i: usize| (((i + last) % (2 * last)) as i64 - last as i64).unsigned_abs() as usize;
    let mut padded = vec![0f32; waveform.len() + 2 * pad];
    padded[pad..pad + waveform.len()].copy_from_slice(waveform);
    for i in 1..=pad {
        padded[pad - i] = waveform.get(reflect(i)).copied().unwrap_or(0.0);
        padded[waveform.len() - 1 + pad + i] = waveform.get(reflect(last.saturating_sub(i))).copied().unwrap_or(0.0);
    }
    let mut frames = (padded.len().saturating_sub(size)) / hop + 1;
    if let Some(max) = max_frames {
        frames = frames.min(max);
    }
    let bins = size / 2 + 1;
    let fft = rustfft::FftPlanner::<f64>::new().plan_fft_forward(size);
    let mut buffer = vec![rustfft::num_complex::Complex::new(0.0, 0.0); size];
    // power[bin][frame], kept as 32-bit numbers like Transformers.js.
    let mut power = vec![vec![0f32; frames]; bins];
    for f in 0..frames {
        for (j, slot) in buffer.iter_mut().enumerate() {
            let sample = padded.get(f * hop + j).copied().unwrap_or(0.0);
            *slot = rustfft::num_complex::Complex::new(f64::from(sample) * window[j], 0.0);
        }
        fft.process(&mut buffer);
        for (bin, row) in power.iter_mut().enumerate() {
            row[f] = buffer[bin].norm_sqr() as f32;
        }
    }
    filters
        .iter()
        .map(|filter| {
            (0..frames)
                .map(|f| {
                    let sum: f64 = filter.iter().zip(&power).map(|(w, row)| f64::from(*w) * f64::from(row[f])).sum();
                    (sum as f32).max(1e-10)
                })
                .collect()
        })
        .collect()
}

// Transformers.js tests punctuation with a global regex, which remembers where its last match ended: right after a
// match, the next test always fails. Kept so the words and their times come out exactly the same.
struct Punctuation {
    pattern: regex::Regex,
    matched_last: bool,
}

impl Punctuation {
    fn new() -> Punctuation {
        let pattern = regex::Regex::new(r"^[\p{P}\x21-\x2F\x3A-\x40\x5B-\x60\x7B-\x7E]+$").expect("pattern");
        Punctuation { pattern, matched_last: false }
    }

    fn test(&mut self, text: &str) -> bool {
        let hit = !self.matched_last && self.pattern.is_match(text);
        self.matched_last = hit;
        hit
    }
}

// Spaces Transformers.js takes out when turning tokens back into text ("Hello ." -> "Hello.").
fn clean_up_tokenization(text: &str) -> String {
    text.replace(" .", ".")
        .replace(" ?", "?")
        .replace(" !", "!")
        .replace(" ,", ",")
        .replace(" ' ", "'")
        .replace(" n't", "n't")
        .replace(" 'm", "'m")
        .replace(" 's", "'s")
        .replace(" 've", "'ve")
        .replace(" 're", "'re")
}

// A start and end time of one token (the end is None only for the very last one).
type TokenTime = (f64, Option<f64>);

// What Whisper wrote for one 30 s piece of sound: its tokens, their times, and [length, overlap before, overlap after] in seconds.
struct HeardPiece {
    tokens: Vec<i64>,
    times: Vec<f64>,
    stride: [f64; 3],
}

// A word (or piece of one) Whisper heard, and when.
struct HeardWord {
    text: String,
    start: f64,
    end: Option<f64>,
}

// A loaded Whisper model and its settings.
struct Whisper {
    encoder: Arc<Mutex<Session>>,
    decoder: Arc<Mutex<Session>>,
    tokenizer: Tokenizer,
    special: HashSet<i64>,    // the special tokens (<|endoftext|>, <|en|>, <|transcribe|> ...)
    mels: usize,              // mel filters (80, or 128 for turbo)
    hop: usize,               // samples between frames (160 = 10 ms)
    samples: usize,           // samples in 30 seconds
    max_frames: usize,        // frames in 30 seconds (3000)
    filters: Vec<Vec<f32>>,   // the mel filters
    window: Vec<f64>,         // the FFT window
    positions: usize,         // encoder positions (1500: one per 20 ms)
    median_width: usize,      // smoothing of the attention before lining up times
    start_token: i64,         // <|startoftranscript|>
    end_token: i64,           // <|endoftext|>
    no_timestamps: i64,       // <|notimestamps|> (the timestamp tokens come right after it)
    suppress: Vec<i64>,       // tokens never written
    begin_suppress: Vec<i64>, // tokens never written first
    alignment_heads: Vec<(usize, usize)>, // [layer, head] of the attention that follows the sound best
    languages: Vec<(String, i64)>,        // "<|en|>" -> token, in the model's order
    transcribe_token: i64,
    multilingual: bool,
    max_length: usize, // most tokens in one pass
}

// Load a Whisper size once per run.
fn whisper(size: &str) -> Result<Arc<Whisper>> {
    let Some((_, name)) = WHISPER_MODELS.iter().find(|(s, _)| *s == size) else {
        bail!("Unknown model \"{size}\". Models: {}", WHISPER_MODELS.iter().map(|(s, _)| *s).collect::<Vec<_>>().join(", "));
    };
    let folder = require_model(name)?;
    load_model(&format!("whisper:{size}"), || {
        let read = |file: &str| read_json(&path_string(folder.join(file)));
        let (config, generation, preprocessor) = (read("config.json")?, read("generation_config.json")?, read("preprocessor_config.json")?);
        // The generation settings win over the model's own (like Transformers.js).
        let both = |key: &str| generation.get(key).filter(|v| !v.is_null()).or_else(|| config.get(key)).cloned().unwrap_or(Value::Null);
        let number = |json: &Value, key: &str, fallback: f64| setting(json, key).unwrap_or(fallback);
        let tokenizer = Tokenizer::from_file(folder.join("tokenizer.json")).map_err(|e| anyhow!("Could not read the Whisper tokenizer: {e}"))?;
        let special: HashSet<i64> = tokenizer.get_added_tokens_decoder().into_iter().filter(|(_, t)| t.special).map(|(id, _)| i64::from(id)).collect();
        let no_timestamps = tokenizer.token_to_id("<|notimestamps|>").map(i64::from).unwrap_or(number(&generation, "no_timestamps_token_id", 50363.0) as i64);
        let n_fft = number(&preprocessor, "n_fft", 400.0) as usize;
        let mels = number(&preprocessor, "feature_size", 80.0) as usize;
        let rate = number(&preprocessor, "sampling_rate", 16000.0);
        let heads = both("alignment_heads");
        let alignment_heads = heads.as_array().map(|list| list.iter().filter_map(|p| Some((p.get(0)?.as_u64()? as usize, p.get(1)?.as_u64()? as usize))).collect()).unwrap_or_default();
        let languages = generation.get("lang_to_id").and_then(Value::as_object).map(|m| m.iter().filter_map(|(k, v)| Some((k.clone(), v.as_i64()?))).collect()).unwrap_or_default();
        // The encoder stays exact (good word times, except turbo, which is huge); the decoder is compressed (fast, same words).
        let encoder_file = if size == "turbo" { "onnx/encoder_model_q4.onnx" } else { "onnx/encoder_model.onnx" };
        Ok(Whisper {
            encoder: onnx_model(name, encoder_file)?,
            decoder: onnx_model(name, "onnx/decoder_model_merged_q4.onnx")?,
            special,
            mels,
            hop: number(&preprocessor, "hop_length", 160.0) as usize,
            samples: number(&preprocessor, "n_samples", 480000.0) as usize,
            max_frames: number(&preprocessor, "nb_max_frames", 3000.0) as usize,
            filters: mel_filter_bank(n_fft / 2 + 1, mels, 0.0, 8000.0, rate),
            window: hann_window(n_fft),
            positions: number(&config, "max_source_positions", 1500.0) as usize,
            median_width: number(&config, "median_filter_width", 7.0) as usize,
            start_token: both("decoder_start_token_id").as_i64().unwrap_or(50258),
            end_token: both("eos_token_id").as_i64().unwrap_or(50257),
            no_timestamps,
            suppress: token_list(&generation, "suppress_tokens"),
            begin_suppress: token_list(&generation, "begin_suppress_tokens"),
            alignment_heads,
            languages,
            transcribe_token: generation.pointer("/task_to_id/transcribe").and_then(Value::as_i64).unwrap_or(50359),
            multilingual: both("is_multilingual").as_bool().unwrap_or(true),
            max_length: both("max_length").as_u64().unwrap_or(448) as usize,
            tokenizer,
        })
    })
}

impl Whisper {
    // The first timestamp token (<|0.00|>); each next one is 0.02 s later.
    fn timestamp_begin(&self) -> i64 {
        self.no_timestamps + 1
    }

    // Tokens as text, the way Transformers.js decodes them (special tokens kept, spaces before punctuation removed).
    fn decode(&self, ids: &[i64]) -> String {
        if ids.is_empty() {
            return String::new();
        }
        let ids: Vec<u32> = ids.iter().map(|&id| id as u32).collect();
        clean_up_tokenization(&self.tokenizer.decode(&ids, false).unwrap_or_default())
    }

    // Like decode, but timestamp tokens become "<|1.24|>".
    fn decode_with_timestamps(&self, ids: &[i64]) -> String {
        let mut text = String::new();
        let mut group = Vec::new();
        for &id in ids {
            if id >= self.timestamp_begin() {
                text += &self.decode(&group);
                group.clear();
                text += &format!("<|{}|>", to_fixed((id - self.timestamp_begin()) as f64 * 0.02, 2));
            } else {
                group.push(id);
            }
        }
        text + &self.decode(&group)
    }

    /// The log-mel picture of up to 30 s of 16 kHz sound (shorter sound is padded with silence): mels × 3000 numbers.
    fn features(&self, audio: &[f32]) -> Vec<f32> {
        let mut waveform = vec![0f32; self.samples];
        let n = audio.len().min(self.samples);
        waveform[..n].copy_from_slice(&audio[..n]);
        let max_frames = (waveform.len() / self.hop).min(self.max_frames);
        let mel = mel_spectrogram(&waveform, &self.window, self.hop, &self.filters, Some(max_frames));
        // log10, at most 8 (80 dB) below the loudest moment, scaled to about -1..1.
        let mut numbers: Vec<f32> = mel.into_iter().flatten().map(|v| f64::from(v).log10() as f32).collect();
        let threshold = f64::from(numbers.iter().copied().fold(f32::NEG_INFINITY, f32::max)) - 8.0;
        for v in &mut numbers {
            *v = ((f64::from(*v).max(threshold) + 4.0) / 4.0) as f32;
        }
        numbers
    }

    // The encoder's picture of the sound (mels × frames features).
    fn encode(&self, features: &[f32]) -> Result<DynValue> {
        let frames = features.len() / self.mels;
        let input = tensor(&[1, self.mels, frames], features.to_vec())?;
        Ok(run_model(&self.encoder, vec![("input_features".into(), input.into())], &["last_hidden_state"])?.remove(0))
    }

    // The decoder's memory before the first token: every past_key_values input, empty.
    fn empty_past(&self, decoder: &Session) -> Result<Vec<(String, DynValue)>> {
        let mut past = Vec::new();
        for input in decoder.inputs() {
            if !input.name().starts_with("past_key_values.") {
                continue;
            }
            let ValueType::Tensor { shape, .. } = input.dtype() else { continue };
            // [batch, heads, length, size]: one sound, no tokens yet.
            let dims: Vec<usize> = shape.iter().enumerate().map(|(n, &d)| if d >= 0 { d as usize } else if n == 0 { 1 } else { 0 }).collect();
            past.push((input.name().to_string(), tensor::<f32>(&dims, Vec::new())?));
        }
        Ok(past)
    }

    // Run the decoder once: logits of the last position, the cross-attention of every layer, and the new memory.
    #[allow(clippy::type_complexity)]
    fn decoder_step(&self, ids: &[i64], encoded: &DynValue, past: Vec<(String, DynValue)>, first: bool) -> Result<(Vec<f32>, Vec<(usize, Vec<usize>, Vec<f32>)>, Vec<(String, DynValue)>)> {
        let mut inputs: Vec<(Cow<'_, str>, SessionInputValue<'_>)> = vec![
            ("input_ids".into(), tensor(&[1, ids.len()], ids.to_vec())?.into()),
            ("encoder_hidden_states".into(), encoded.into()),
            ("use_cache_branch".into(), tensor(&[1], vec![!first])?.into()),
        ];
        for (name, value) in &past {
            inputs.push((name.as_str().into(), value.into()));
        }
        let layers: HashSet<usize> = self.alignment_heads.iter().map(|(layer, _)| *layer).collect();
        let mut session = lock(&self.decoder);
        let outputs = session.run(inputs).map_err(|e| anyhow!("{e}"))?;
        let (shape, logits) = output_numbers(&outputs["logits"])?;
        let vocabulary = shape[2];
        let last_logits = logits[logits.len() - vocabulary..].to_vec();
        let mut attentions = Vec::new();
        for layer in layers {
            let (shape, data) = output_numbers(&outputs[format!("cross_attentions.{layer}")])?;
            attentions.push((layer, shape, data.to_vec()));
        }
        // The memory for the next step. The sound's part (encoder) is made once, by the first step, and kept.
        let mut old = past;
        let mut next = Vec::new();
        for (name, value) in outputs {
            let Some(rest) = name.strip_prefix("present") else { continue };
            let past_name = format!("past_key_values{rest}");
            match old.iter().position(|(n, _)| *n == past_name) {
                Some(at) if !first && name.contains("encoder") => next.push(old.swap_remove(at)),
                _ => next.push((past_name, value)),
            }
        }
        Ok((last_logits, attentions, next))
    }

    /// Which language is spoken (e.g. "en", "fr"): Whisper's first guess after hearing up to 30 seconds.
    fn detect_language(&self, audio: &[f32]) -> Result<String> {
        let encoded = self.encode(&self.features(audio))?;
        let past = self.empty_past(&lock(&self.decoder))?;
        let (logits, _, _) = self.decoder_step(&[self.start_token], &encoded, past, true)?;
        let mut best = "en".to_string();
        let mut score = f32::NEG_INFINITY;
        for (token, id) in &self.languages {
            let value = logits[*id as usize];
            if value > score {
                best = token.trim_start_matches("<|").trim_end_matches("|>").to_string(); // "<|fr|>" -> "fr"
                score = value;
            }
        }
        Ok(best)
    }

    // The rules for the next token (Transformers.js logits processors): some tokens are never written, timestamps
    // come in pairs, and a timestamp is written when all timestamps together are likelier than any word.
    fn next_token(&self, ids: &[i64], scores: &mut [f32], begin: usize) -> i64 {
        let timestamp_begin = self.timestamp_begin() as usize;
        for &token in &self.suppress {
            scores[token as usize] = f32::NEG_INFINITY;
        }
        if ids.len() == begin {
            for &token in &self.begin_suppress {
                scores[token as usize] = f32::NEG_INFINITY;
            }
        }
        // Timestamps.
        scores[self.no_timestamps as usize] = f32::NEG_INFINITY;
        if ids.len() == begin {
            scores[..timestamp_begin].fill(f32::NEG_INFINITY); // the first token is a timestamp
        } else {
            let written = &ids[begin..];
            let is_timestamp = |token: i64| token >= timestamp_begin as i64;
            let last_was_timestamp = written.last().is_some_and(|t| is_timestamp(*t));
            let penultimate_was_timestamp = written.len() < 2 || is_timestamp(written[written.len() - 2]);
            if last_was_timestamp {
                if penultimate_was_timestamp {
                    scores[timestamp_begin..].fill(f32::NEG_INFINITY); // has to be text
                } else {
                    scores[..self.end_token as usize].fill(f32::NEG_INFINITY); // cannot be text
                }
            }
            // log softmax, as 32-bit numbers like Transformers.js.
            let max = scores.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            let log_sum = scores.iter().map(|&s| (f64::from(s) - f64::from(max)).exp()).sum::<f64>().ln();
            let log_probs: Vec<f32> = scores.iter().map(|&s| (f64::from(s) - f64::from(max) - log_sum) as f32).collect();
            let timestamp_log_prob = log_probs[timestamp_begin..].iter().map(|&p| f64::from((f64::from(p).exp()) as f32)).sum::<f64>().ln();
            let max_text = log_probs[..timestamp_begin].iter().copied().fold(f32::NEG_INFINITY, f32::max);
            if timestamp_log_prob > f64::from(max_text) {
                scores[..timestamp_begin].fill(f32::NEG_INFINITY);
            }
        }
        if ids.len() == begin {
            for &token in &self.begin_suppress {
                scores[token as usize] = f32::NEG_INFINITY;
            }
        }
        // Greedy: the most likely token (the first one on a tie).
        let mut best = 0;
        for (n, score) in scores.iter().enumerate() {
            if *score > scores[best] {
                best = n;
            }
        }
        best as i64
    }

    // One pass of the decoder over 30 s of features: the tokens (starting with `init`), and the cross-attention
    // rows of the alignment heads (for each head, one row per decoder input position, one number per sound frame).
    #[allow(clippy::type_complexity)]
    fn generate(&self, features: &[f32], init: &[i64]) -> Result<(Vec<i64>, Vec<Vec<Vec<f32>>>)> {
        let encoded = self.encode(features)?;
        let mut past = self.empty_past(&lock(&self.decoder))?;
        let mut ids = init.to_vec();
        let mut heads: Vec<Vec<Vec<f32>>> = vec![Vec::new(); self.alignment_heads.len()];
        let mut first = true;
        loop {
            let input = if first { ids.clone() } else { vec![ids[ids.len() - 1]] };
            let (mut logits, attentions, next_past) = self.decoder_step(&input, &encoded, std::mem::take(&mut past), first)?;
            for (h, (layer, head)) in self.alignment_heads.iter().enumerate() {
                let Some((_, shape, data)) = attentions.iter().find(|(l, _, _)| l == layer) else { continue };
                // [batch, heads, positions, frames]
                let (rows, frames) = (shape[2], shape[3]);
                for r in 0..rows {
                    let at = (head * rows + r) * frames;
                    heads[h].push(data[at..at + frames].to_vec());
                }
            }
            past = next_past;
            first = false;
            let token = self.next_token(&ids, &mut logits, init.len());
            ids.push(token);
            if ids.len() >= self.max_length || token == self.end_token {
                break;
            }
        }
        Ok((ids, heads))
    }

    // The time of every token (seconds; 0 for the `init` tokens), from where the alignment heads look in the sound:
    // normalized, smoothed, averaged, then lined up with dynamic time warping (Transformers.js _extract_token_timestamps).
    fn token_timestamps(&self, heads: &[Vec<Vec<f32>>], frames: usize, init: usize, length: usize) -> Vec<f32> {
        let mut smoothed: Vec<Vec<Vec<f32>>> = Vec::new();
        for rows in heads {
            let count = rows.len() as f64;
            let columns = rows.first().map(|r| r.len().min(frames)).unwrap_or(0);
            let mean: Vec<f32> = (0..columns).map(|c| (rows.iter().map(|r| f64::from(r[c])).sum::<f64>() / count) as f32).collect();
            let std: Vec<f32> = (0..columns).map(|c| (rows.iter().map(|r| (f64::from(r[c]) - f64::from(mean[c])).powi(2)).sum::<f64>() / count).sqrt() as f32).collect();
            smoothed.push(
                rows.iter()
                    .map(|row| {
                        let normal: Vec<f32> = (0..columns).map(|c| ((f64::from(row[c]) - f64::from(mean[c])) / f64::from(std[c])) as f32).collect();
                        median_filter(&normal, self.median_width)
                    })
                    .collect(),
            );
        }
        // Skip the init tokens, and average the heads.
        let rows = if smoothed.is_empty() { 0 } else { heads[0].len() };
        let matrix: Vec<Vec<f32>> = (init..rows)
            .map(|r| {
                let columns = smoothed[0][r].len();
                (0..columns).map(|c| -((smoothed.iter().map(|h| f64::from(h[r][c])).sum::<f64>() / smoothed.len() as f64) as f32)).collect()
            })
            .collect();
        let mut times = vec![0f32; length];
        if matrix.is_empty() || matrix[0].is_empty() {
            return times;
        }
        let (text, time) = dynamic_time_warping(&matrix);
        // A token starts where the path first reaches its row.
        let mut jumps: Vec<f64> = Vec::new();
        for i in 0..text.len() {
            if i == 0 || text[i] != text[i - 1] {
                jumps.push(time[i] as f64 * 0.02);
            }
        }
        let mut padded = vec![0.0; init];
        padded.extend(&jumps);
        if let Some(last) = jumps.last() {
            padded.push(*last);
        }
        for (slot, value) in times.iter_mut().zip(padded) {
            *slot = value as f32;
        }
        times
    }

    // Transformers.js _generate_with_seek: decode 30 s of features; when Whisper stops in the middle (its last complete
    // segment ends before the end), decode again from there. Answers all tokens (init first, end token last) and their times.
    fn generate_with_seek(&self, features: &[f32], init: &[i64]) -> Result<(Vec<i64>, Vec<f32>)> {
        let timestamp_begin = self.timestamp_begin();
        let total = features.len() / self.mels;
        let segment = 2 * self.positions; // 3000 frames
        let mut seek = 0;
        let mut tokens: Vec<i64> = Vec::new();
        let mut times: Vec<f64> = Vec::new();
        while seek < total {
            let end = (seek + segment).min(total);
            // This stretch of the features, padded with zeros to a full segment.
            let mut part = vec![0f32; self.mels * segment];
            for m in 0..self.mels {
                part[m * segment..m * segment + end - seek].copy_from_slice(&features[m * total + seek..m * total + end]);
            }
            let (sequence, heads) = self.generate(&part, init)?;
            let mut generated = sequence[init.len()..].to_vec();
            let offset = seek as f64 / 2.0 * 0.02;
            let token_times: Vec<f64> = self.token_timestamps(&heads, (end - seek) / 2, init.len(), sequence.len())[init.len()..].iter().map(|t| f64::from(*t) + offset).collect();
            if generated.last() == Some(&self.end_token) {
                generated.pop();
            }
            if generated.is_empty() {
                break; // nothing more heard
            }
            // Where to go on from: after the last pair of timestamps (a finished segment), or the end of this part.
            let is_timestamp: Vec<bool> = generated.iter().map(|t| *t >= timestamp_begin).collect();
            let n = generated.len();
            let single_timestamp_ending = n >= 2 && is_timestamp[n - 1] && !is_timestamp[n - 2];
            let boundaries: Vec<usize> = (0..n - 1).filter(|&i| is_timestamp[i] && is_timestamp[i + 1]).map(|i| i + 1).collect();
            let mut keep = n;
            let mut advance = end - seek;
            if let Some(&last) = boundaries.last()
                && !single_timestamp_ending
            {
                // Ends mid-segment: go on from the last finished segment, and drop the unfinished one.
                let position = (generated[last - 1] - timestamp_begin) as usize;
                advance = position * 2;
                keep = last;
            }
            // (Transformers.js would loop forever if Whisper's last segment ended at 0.00; go on to the end instead.)
            if advance == 0 {
                advance = end - seek;
            }
            // Timestamps count from the start of the 30 s piece, not from this stretch.
            let shift = (seek / 2) as i64;
            for token in generated.iter_mut().take(keep) {
                if *token >= timestamp_begin {
                    *token = (*token + shift).min(timestamp_begin + 1500);
                }
            }
            tokens.extend(&generated[..keep]);
            times.extend(token_times.iter().take(keep));
            seek += advance;
        }
        tokens.push(self.end_token);
        let mut all_tokens = init.to_vec();
        all_tokens.extend(tokens);
        let mut all_times = vec![0f32; init.len()];
        all_times.extend(times.iter().map(|t| *t as f32));
        all_times.push(0.0);
        Ok((all_tokens, all_times))
    }

    /// Speech to words with times (Transformers.js automatic-speech-recognition with return_timestamps "word"):
    /// 30 s pieces overlapping by 5 s on each side, joined where they agree.
    fn recognize(&self, audio: &[f32], language: &str) -> Result<Vec<HeardWord>> {
        let mut init = vec![self.start_token];
        if self.multilingual {
            let token = format!("<|{}|>", whisper_language_code(language)?);
            let Some((_, id)) = self.languages.iter().find(|(name, _)| *name == token) else { bail!("This Whisper model does not know {token}.") };
            init.extend([*id, self.transcribe_token]);
        }
        let rate = 16000.0;
        let window = 30 * 16000;
        let stride = 5 * 16000; // chunk length / 6
        let jump = window - 2 * stride;
        let mut pieces = Vec::new();
        let mut offset = 0;
        loop {
            let end = offset + window;
            let part = &audio[offset.min(audio.len())..end.min(audio.len())];
            let is_first = offset == 0;
            let is_last = end >= audio.len();
            let (sequence, times) = self.generate_with_seek(&self.features(part), &init)?;
            // From the first timestamp on (the language and task tokens are left out).
            let prefix = sequence.iter().position(|t| *t >= self.timestamp_begin()).unwrap_or(0);
            pieces.push(HeardPiece {
                tokens: sequence[prefix..].to_vec(),
                times: times[prefix..].iter().map(|t| round(f64::from(*t))).collect(),
                stride: [part.len() as f64 / rate, if is_first { 0.0 } else { stride as f64 / rate }, if is_last { 0.0 } else { stride as f64 / rate }],
            });
            if is_last {
                break;
            }
            offset += jump;
        }
        Ok(self.decode_asr(&pieces, 30.0 / self.positions as f64))
    }

    // Transformers.js WhisperTokenizer._decode_asr for word timestamps: walk the tokens of every piece, cut text at
    // timestamp pairs, join overlapping pieces where they agree, and group tokens into words with times.
    fn decode_asr(&self, pieces: &[HeardPiece], time_precision: f64) -> Vec<HeardWord> {
        let mut punctuation = Punctuation::new();
        let timestamp_begin = self.timestamp_begin();
        let timestamp_end = timestamp_begin + 1500; // 30.00 s
        let mut last_language: Option<&str> = None;
        let mut words = Vec::new();
        let mut chunk_start: Option<f64> = None;
        let mut time_offset = 0.0;
        let mut previous_tokens: Vec<Vec<i64>> = Vec::new();
        let mut previous_times: Vec<Vec<TokenTime>> = Vec::new();
        let mut skip = false;
        for piece in pieces {
            let [length, stride_left, stride_right] = piece.stride;
            let tokens = &piece.tokens;
            // Timestamps inside the overlaps are not cut on: they are resolved by the next piece.
            let mut last_timestamp: Option<i64> = None;
            let mut first_timestamp = timestamp_begin as f64;
            time_offset -= stride_left;
            let right_stride_start = length - stride_right;
            if stride_left != 0.0 {
                first_timestamp = stride_left / time_precision + timestamp_begin as f64;
            }
            if stride_right != 0.0 {
                for &token in tokens.iter().rev() {
                    if token >= timestamp_begin {
                        if last_timestamp.is_some() && (token - timestamp_begin) as f64 * time_precision < right_stride_start {
                            break;
                        }
                        last_timestamp = Some(token);
                    }
                }
            }
            let mut current_tokens: Vec<i64> = Vec::new();
            let mut current_times: Vec<TokenTime> = Vec::new();
            for (i, &token) in tokens.iter().enumerate() {
                if self.special.contains(&token) {
                    // A language token says which language follows; other special tokens are skipped.
                    let text: Vec<char> = self.decode(&[token]).chars().collect();
                    let code: String = text.get(2..text.len().saturating_sub(2)).unwrap_or_default().iter().collect();
                    if let Some(language) = language_name(&code) {
                        last_language = Some(language);
                    }
                } else if token >= timestamp_begin && token <= timestamp_end {
                    let time = round((token - timestamp_begin) as f64 * time_precision + time_offset);
                    if last_timestamp.is_some_and(|last| token >= last) {
                        // In the overlap at the end: skip it (and the one after it, as timestamps come in pairs).
                        skip = true;
                    } else if skip || (!previous_tokens.is_empty() && (token as f64) < first_timestamp) {
                        skip = false;
                    } else if chunk_start.is_none() {
                        chunk_start = Some(time);
                    } else if Some(time) == chunk_start {
                        // A doubled timestamp (Whisper sometimes writes one): it stays a start.
                    } else {
                        // The end of a segment: join what was heard and make words.
                        previous_tokens.push(std::mem::take(&mut current_tokens));
                        previous_times.push(std::mem::take(&mut current_times));
                        let (resolved, resolved_times) = longest_common_sequence(&previous_tokens, &previous_times);
                        for mut word in self.word_times(&resolved, &resolved_times, last_language, &mut punctuation) {
                            // A word does not end after its segment (unless that would end it before it starts).
                            if let Some(end) = word.end
                                && end > time
                                && time >= word.start
                            {
                                word.end = Some(time);
                            }
                            words.push(word);
                        }
                        previous_tokens.clear();
                        previous_times.clear();
                        chunk_start = None;
                    }
                } else {
                    // A text token, with its start and end.
                    current_tokens.push(token);
                    let start = round(piece.times[i] + time_offset);
                    let end = piece.times.get(i + 1).map(|next| {
                        let end = round(next + time_offset);
                        // Punctuation gets no duration, so long pauses do not stretch it.
                        if punctuation.test(&self.decode(&[token])) { round((start + time_precision).min(end)) } else { end }
                    });
                    current_times.push((start, end));
                }
            }
            time_offset += length - stride_right;
            if !current_tokens.is_empty() {
                previous_tokens.push(current_tokens);
                previous_times.push(current_times);
            } else if previous_tokens.iter().all(Vec::is_empty) {
                chunk_start = None;
                previous_tokens.clear();
                previous_times.clear();
            }
        }
        if !previous_tokens.is_empty() {
            let (resolved, resolved_times) = longest_common_sequence(&previous_tokens, &previous_times);
            words.extend(self.word_times(&resolved, &resolved_times, last_language, &mut punctuation));
        }
        words
    }

    // Tokens grouped into words, each with the start of its first token and the end of its last.
    fn word_times(&self, tokens: &[i64], times: &[TokenTime], language: Option<&str>, punctuation: &mut Punctuation) -> Vec<HeardWord> {
        let (words, indices) = self.combine_tokens_into_words(tokens, language.unwrap_or("english"), punctuation);
        words
            .into_iter()
            .zip(indices)
            .map(|(text, indices)| HeardWord { text, start: times[indices[0]].0, end: times[indices[indices.len() - 1]].1 })
            .collect()
    }

    // Words and the positions of their tokens: split at spaces (or, for languages without spaces, at whole characters),
    // then punctuation joins its neighbouring word.
    fn combine_tokens_into_words(&self, tokens: &[i64], language: &str, punctuation: &mut Punctuation) -> (Vec<String>, Vec<Vec<usize>>) {
        let (words, indices) = if ["chinese", "japanese", "thai", "lao", "myanmar"].contains(&language) {
            self.split_tokens_on_unicode(tokens)
        } else {
            self.split_tokens_on_spaces(tokens, punctuation)
        };
        merge_punctuations(words, indices)
    }

    // Pieces of text that are whole characters (a token can hold half of one).
    fn split_tokens_on_unicode(&self, tokens: &[i64]) -> (Vec<String>, Vec<Vec<usize>>) {
        let full: Vec<char> = self.decode_with_timestamps(tokens).chars().collect();
        let mut words = Vec::new();
        let mut indices = Vec::new();
        let mut current: Vec<i64> = Vec::new();
        let mut current_indices = Vec::new();
        let mut offset = 0;
        for (index, &token) in tokens.iter().enumerate() {
            current.push(token);
            current_indices.push(index);
            let decoded = self.decode_with_timestamps(&current);
            let chars: Vec<char> = decoded.chars().collect();
            let broken = chars.iter().position(|c| *c == '\u{FFFD}');
            if broken.is_none_or(|at| full.get(offset + at) == Some(&'\u{FFFD}')) {
                offset += chars.len();
                words.push(decoded);
                indices.push(std::mem::take(&mut current_indices));
                current.clear();
            }
        }
        (words, indices)
    }

    // Words: a new one at a space, a special token or punctuation.
    fn split_tokens_on_spaces(&self, tokens: &[i64], punctuation: &mut Punctuation) -> (Vec<String>, Vec<Vec<usize>>) {
        let (pieces, piece_indices) = self.split_tokens_on_unicode(tokens);
        let mut words: Vec<String> = Vec::new();
        let mut indices: Vec<Vec<usize>> = Vec::new();
        for (piece, positions) in pieces.into_iter().zip(piece_indices) {
            let special = tokens[positions[0]] >= self.end_token;
            let with_space = piece.starts_with(' ');
            let is_punctuation = punctuation.test(piece.trim());
            if special || with_space || is_punctuation || words.is_empty() {
                words.push(piece);
                indices.push(positions);
            } else {
                let last = words.len() - 1;
                words[last] += &piece;
                indices[last].extend(positions);
            }
        }
        (words, indices)
    }
}

// Punctuation joins its word: opening marks the word after, closing marks the word before
// (Transformers.js mergePunctuations, including its quirk of matching any part of the list).
fn merge_punctuations(mut words: Vec<String>, mut indices: Vec<Vec<usize>>) -> (Vec<String>, Vec<Vec<usize>>) {
    let prepended = "\"'“¡¿([{-";
    let appended = "\"'.。,，!！?？:：”)]}、";
    if words.len() >= 2 {
        let mut i = words.len() as i64 - 2;
        let mut j = words.len() - 1;
        while i >= 0 {
            let n = i as usize;
            if words[n].starts_with(' ') && prepended.contains(words[n].trim()) {
                words[j] = format!("{}{}", words[n], words[j]);
                let before = std::mem::take(&mut indices[n]);
                indices[j] = [before, std::mem::take(&mut indices[j])].concat();
                words[n] = String::new();
            } else {
                j = n;
            }
            i -= 1;
        }
    }
    let mut i = 0;
    let mut j = 1;
    while j < words.len() {
        if !words[i].ends_with(' ') && appended.contains(words[j].as_str()) {
            let after = std::mem::take(&mut words[j]);
            words[i] += &after;
            let after = std::mem::take(&mut indices[j]);
            indices[i].extend(after);
        } else {
            i = j;
        }
        j += 1;
    }
    (words.into_iter().filter(|w| !w.is_empty()).collect(), indices.into_iter().filter(|x| !x.is_empty()).collect())
}

// Where overlapping pieces agree: the best-matching overlap of each next piece (same tokens, times in order) is
// found, and the text is joined in its middle (Transformers.js findLongestCommonSequence).
fn longest_common_sequence(sequences: &[Vec<i64>], times: &[Vec<TokenTime>]) -> (Vec<i64>, Vec<TokenTime>) {
    const TOLERANCE: f64 = 0.1; // DTW times of the same word differ a little between pieces
    let mut left = sequences[0].clone();
    let mut left_times = times[0].clone();
    let mut total = Vec::new();
    let mut total_times = Vec::new();
    for (right, right_times) in sequences.iter().zip(times).skip(1) {
        let (left_length, right_length) = (left.len(), right.len());
        let mut max = 0.0;
        let mut best = (left_length, left_length, 0, 0);
        for j in 1..left_length + right_length {
            let left_start = left_length.saturating_sub(j);
            let left_stop = left_length.min(left_length + right_length - j);
            let right_start = j.saturating_sub(left_length);
            let right_stop = right_length.min(j);
            let matches = (0..left_stop - left_start)
                .filter(|&k| left[left_start + k] == right[right_start + k] && left_times[left_start + k].0 - TOLERANCE <= right_times[right_start + k].0)
                .count();
            // A small bonus favours long perfect matches.
            let matching = matches as f64 / j as f64 + j as f64 / 10000.0;
            if matches > 1 && matching > max {
                max = matching;
                best = (left_start, left_stop, right_start, right_stop);
            }
        }
        let (left_start, left_stop, right_start, right_stop) = best;
        let left_middle = (left_stop + left_start) / 2;
        let mut right_middle = (right_stop + right_start) / 2;
        // No overlap found: skip the right tokens before the left's last one, so times do not jump back.
        if max == 0.0 && left_length > 0 {
            let last_left = left_times[left_length - 1].0;
            right_middle = right_times.iter().position(|t| t.0 >= last_left).unwrap_or(right.len());
        }
        total.extend_from_slice(&left[..left_middle]);
        total_times.extend_from_slice(&left_times[..left_middle]);
        left = right[right_middle..].to_vec();
        left_times = right_times[right_middle..].to_vec();
    }
    total.extend(left);
    total_times.extend(left_times);
    (total, total_times)
}

// Each number replaced by the middle of its neighbourhood (mirrored at the ends), like Transformers.js medianFilter.
fn median_filter(data: &[f32], width: usize) -> Vec<f32> {
    let half = (width / 2) as i64;
    let length = data.len() as i64;
    let mut buffer = Vec::with_capacity(width);
    (0..length)
        .map(|i| {
            buffer.clear();
            for j in -half..=half {
                let mut index = i + j;
                if index < 0 {
                    index = index.abs();
                } else if index >= length {
                    index = 2 * (length - 1) - index;
                }
                buffer.push(data.get(index.max(0) as usize).copied().unwrap_or(f32::NAN));
            }
            // Numeric order with NaN last (like sorting a Float32Array).
            buffer.sort_by(|a, b| a.partial_cmp(b).unwrap_or_else(|| a.is_nan().cmp(&b.is_nan())));
            buffer[half as usize]
        })
        .collect()
}

// The cheapest path through a cost matrix from the top left to the bottom right, as [row, column] pairs
// (Transformers.js dynamic_time_warping).
fn dynamic_time_warping(matrix: &[Vec<f32>]) -> (Vec<usize>, Vec<usize>) {
    let (rows, columns) = (matrix.len(), matrix[0].len());
    let mut cost = vec![vec![f64::INFINITY; columns + 1]; rows + 1];
    let mut trace = vec![vec![-1i8; columns + 1]; rows + 1];
    cost[0][0] = 0.0;
    for j in 1..=columns {
        for i in 1..=rows {
            let (c0, c1, c2) = (cost[i - 1][j - 1], cost[i - 1][j], cost[i][j - 1]);
            let (c, t) = if c0 < c1 && c0 < c2 {
                (c0, 0)
            } else if c1 < c0 && c1 < c2 {
                (c1, 1)
            } else {
                (c2, 2)
            };
            cost[i][j] = f64::from(matrix[i - 1][j - 1]) + c;
            trace[i][j] = t;
        }
    }
    for cell in trace[0].iter_mut() {
        *cell = 2;
    }
    for row in trace.iter_mut() {
        row[0] = 1;
    }
    let (mut i, mut j) = (rows, columns);
    let mut text = Vec::new();
    let mut time = Vec::new();
    while i > 0 || j > 0 {
        text.push(i.wrapping_sub(1));
        time.push(j.wrapping_sub(1));
        match trace[i][j] {
            0 => {
                i -= 1;
                j -= 1;
            }
            1 => i -= 1,
            _ => j -= 1,
        }
    }
    text.reverse();
    time.reverse();
    (text, time)
}

// ---------- Search sounds by meaning (CLAP) ----------
// Sounds and descriptions become vectors; a sound and a description that mean the same thing point the same way.

/// A stretch of sound and its CLAP vector.
#[derive(Debug, Clone, PartialEq)]
pub struct SoundVector {
    pub start: f64,
    pub end: f64,
    pub vector: Vec<f32>,
}

// The CLAP model: sound and text halves, its tokenizer and its mel settings.
struct SoundModel {
    sounds: Arc<Mutex<Session>>,
    words: Arc<Mutex<Session>>,
    tokenizer: Tokenizer,
    filters: Vec<Vec<f32>>,
    window: Vec<f64>,
    hop: usize,
    max_samples: usize, // 10 s: longer sound is cut, shorter is repeated
    padding: String,
}

fn sound_model() -> Result<Arc<SoundModel>> {
    let folder = require_model("sounds")?;
    load_model("sounds", || {
        let config = read_json(&path_string(folder.join("preprocessor_config.json")))?;
        let number = |key: &str, fallback: f64| setting(&config, key).unwrap_or(fallback);
        let fft = number("fft_window_size", 1024.0) as usize;
        Ok(SoundModel {
            sounds: onnx_model("sounds", "onnx/audio_model.onnx")?,
            words: onnx_model("sounds", "onnx/text_model_quantized.onnx")?,
            tokenizer: Tokenizer::from_file(folder.join("tokenizer.json")).map_err(|e| anyhow!("Could not read the sounds tokenizer: {e}"))?,
            filters: mel_filter_bank(number("nb_frequency_bins", 513.0) as usize, number("feature_size", 64.0) as usize, number("frequency_min", 50.0), number("frequency_max", 14000.0), number("sampling_rate", 48000.0)),
            window: hann_window(fft),
            hop: number("hop_length", 480.0) as usize,
            max_samples: number("nb_max_samples", 480000.0) as usize,
            padding: config.get("padding").and_then(Value::as_str).unwrap_or("repeatpad").to_string(),
        })
    })
}

impl SoundModel {
    // The CLAP mel picture of a sound (Transformers.js ClapFeatureExtractor): frames × filters numbers in dB.
    fn features(&self, audio: &[f32]) -> (usize, Vec<f32>) {
        let mut waveform;
        if audio.len() > self.max_samples {
            // Longer than 10 s: a random 10 s of it.
            let start = (random_u64() % (audio.len() - self.max_samples + 1) as u64) as usize;
            waveform = audio[start..start + self.max_samples].to_vec();
        } else {
            waveform = vec![0f32; self.max_samples];
            waveform[..audio.len()].copy_from_slice(audio);
            // Shorter: repeated (whole copies, then silence).
            if !audio.is_empty() && self.padding == "repeatpad" {
                let mut at = audio.len();
                while at < self.max_samples - audio.len() {
                    waveform[at..at + audio.len()].copy_from_slice(audio);
                    at += audio.len();
                }
            } else if !audio.is_empty() && self.padding == "repeat" {
                let mut at = audio.len();
                while at < self.max_samples {
                    let count = audio.len().min(self.max_samples - at);
                    waveform[at..at + count].copy_from_slice(&audio[..count]);
                    at += audio.len();
                }
            }
        }
        let mel = mel_spectrogram(&waveform, &self.window, self.hop, &self.filters, None);
        let frames = mel.first().map(Vec::len).unwrap_or(0);
        // Power in dB, frame by frame.
        let mut numbers = Vec::with_capacity(frames * mel.len());
        for f in 0..frames {
            for row in &mel {
                numbers.push((10.0 * f64::from(row[f].max(1e-10)).log10()) as f32);
            }
        }
        (frames, numbers)
    }

    fn sound_vector(&self, audio: &[f32]) -> Result<Vec<f32>> {
        let (frames, numbers) = self.features(audio);
        let input = tensor(&[1, 1, frames, self.filters.len()], numbers)?;
        let output = run_model(&self.sounds, vec![("input_features".into(), input.into())], &["audio_embeds"])?.remove(0);
        Ok(unit(output_numbers(&output)?.1))
    }

    fn words_vector(&self, text: &str) -> Result<Vec<f32>> {
        let encoding = self.tokenizer.encode(text, true).map_err(|e| anyhow!("{e}"))?;
        let mut ids: Vec<i64> = encoding.get_ids().iter().map(|&id| i64::from(id)).collect();
        ids.truncate(512); // the longest text the model reads
        let input = tensor(&[1, ids.len()], ids)?;
        let output = run_model(&self.words, vec![("input_ids".into(), input.into())], &["text_embeds"])?.remove(0);
        Ok(unit(output_numbers(&output)?.1))
    }
}

// A vector of length 1 (pointing the same way).
fn unit(vector: &[f32]) -> Vec<f32> {
    let length = vector.iter().map(|&v| f64::from(v) * f64::from(v)).sum::<f64>().sqrt();
    let length = if length == 0.0 { 1.0 } else { length };
    vector.iter().map(|&v| (f64::from(v) / length) as f32).collect()
}

// How alike two unit vectors are (1 = the same, 0 = unrelated).
fn similarity(a: &[f32], b: &[f32]) -> f64 {
    a.iter().zip(b).map(|(x, y)| f64::from(*x) * f64::from(*y)).sum()
}

/// CLAP vectors for every `window` seconds of 48 kHz mono sound, stepping by half a window.
/// Near-silent windows get no vector: silence looks like anything to CLAP.
pub fn sound_vectors(audio: &[f32], window: f64) -> Result<Vec<SoundVector>> {
    let model = sound_model()?;
    if audio.is_empty() {
        return Ok(Vec::new());
    }
    let size = ((window * 48000.0).min(audio.len() as f64) as usize).max(1);
    let mut starts = Vec::new();
    let mut from = 0.0;
    while from + (size as f64) < audio.len() as f64 {
        starts.push(js_round(from) as usize);
        from += size as f64 / 2.0;
    }
    starts.push(audio.len() - size); // the last window ends exactly at the end
    let loudness = |from: usize| (audio[from..from + size].iter().map(|&v| f64::from(v) * f64::from(v)).sum::<f64>() / size as f64).sqrt();
    let loudest = starts.iter().map(|&s| loudness(s)).fold(f64::NEG_INFINITY, f64::max);
    let mut result = Vec::new();
    for from in starts {
        if loudness(from) < loudest * 0.03 {
            continue; // 30 dB quieter than the loudest part
        }
        let vector = model.sound_vector(&audio[from..from + size])?;
        result.push(SoundVector { start: round(from as f64 / 48000.0), end: round((from + size) as f64 / 48000.0), vector });
    }
    Ok(result)
}

/// The CLAP vector of a description ("dog barking").
pub fn sound_words_vector(text: &str) -> Result<Vec<f32>> {
    sound_model()?.words_vector(text)
}

/// Find the moments that sound like a description. Short sound labels work best: "speech", "dog barking",
/// "applause", "explosion", "laughter", "music", "bell". Scores: about 0.3 or more is a clear match, under 0.1 is not there.
/// Answers { query, searched, matches }.
pub fn find(input: &str, query: &str, top: usize, window: f64) -> Result<Answer> {
    if query.trim().is_empty() {
        bail!("Describe the sound with --query, e.g. --query \"dog barking\".");
    }
    let pieces = sound_vectors(&mono_samples(input, 48000, 0.0, None)?, window)?;
    let words = sound_words_vector(query)?;
    let scores: Vec<f64> = pieces.iter().map(|p| similarity(&p.vector, &words)).collect();
    // Best first; a match grows over the neighbouring windows that also match well. Overlapping matches are skipped.
    let mut matches: Vec<(f64, f64, f64)> = Vec::new();
    let taken = |matches: &[(f64, f64, f64)], n: usize| matches.iter().any(|m| pieces[n].start < m.1 && pieces[n].end > m.0);
    let mut order: Vec<usize> = (0..pieces.len()).collect();
    order.sort_by(|a, b| scores[*b].total_cmp(&scores[*a]));
    for n in order {
        if matches.len() == top {
            break;
        }
        if taken(&matches, n) {
            continue;
        }
        // (a neighbour only counts when it touches in time, since silent windows were skipped, and is not in another match)
        let grows = |from: usize, to: usize| {
            to < pieces.len() && pieces[to].start < pieces[from].end && pieces[to].end > pieces[from].start && scores[to] >= scores[n] * 0.85 && !taken(&matches, to)
        };
        let (mut first, mut last) = (n, n);
        while first > 0 && grows(first, first - 1) {
            first -= 1;
        }
        while grows(last, last + 1) {
            last += 1;
        }
        matches.push((pieces[first].start, pieces[last].end, round_to(scores[n], 3)));
    }
    let matches: Vec<Value> = matches.iter().map(|(start, end, score)| json!({ "start": start, "end": end, "score": score })).collect();
    answer(json!({ "query": query, "searched": pieces.len(), "matches": matches }))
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
    let pieces = sound_vectors(&mono_samples(input, 48000, 0.0, None)?, window)?;
    let labels = SOUND_LABELS.iter().map(|l| sound_words_vector(l)).collect::<Result<Vec<_>>>()?;
    let mut tags: IndexMap<&str, Vec<[f64; 2]>> = IndexMap::new();
    for piece in &pieces {
        let scores: Vec<f64> = labels.iter().map(|l| similarity(l, &piece.vector)).collect();
        let best = index_of_max(&scores);
        if scores[best] < 0.2 {
            continue; // nothing on the list fits
        }
        let moments = tags.entry(SOUND_LABELS[best]).or_default();
        match moments.last_mut() {
            Some(last) if piece.start <= last[1] => last[1] = piece.end,
            _ => moments.push([piece.start, piece.end]),
        }
    }
    Ok(tags.into_iter().map(|(label, moments)| SoundTag { label: label.to_string(), moments }).collect())
}

// ---------- Who speaks when ----------

// One voice fingerprint (WavLM x-vector, length 1) for a stretch of 16 kHz speech.
fn voice_print(audio: &[f32]) -> Result<Vec<f32>> {
    let model = onnx_model("speakers", "onnx/model.onnx")?;
    let input = tensor(&[1, audio.len()], audio.to_vec())?;
    let output = run_model(&model, vec![("input_values".into(), input.into())], &["embeddings"])?.remove(0);
    Ok(unit(output_numbers(&output)?.1))
}

/// Options for `speakers`.
#[derive(Debug, Clone, Default)]
pub struct SpeakersOptions {
    pub transcript: Option<String>,
    pub count: Option<usize>,
    pub model: Option<String>,
}

/// Who speaks when: writes a words.json whose words carry a speaker. Answers a summary.
/// Label who speaks each sentence (S1, S2 ... in order of first appearance), from voice fingerprints.
/// Sentences whose voices are alike (similarity above 0.6, or until `count` speakers are left) are joined.
/// The transcript (from transcribe; made here if not given) is saved with a speaker on every segment and word.
pub fn speakers(input: &str, output: &str, options: &SpeakersOptions) -> Result<Answer> {
    let audio = mono_samples(input, 16000, 0.0, None)?;
    let mut transcript = match &options.transcript {
        Some(file) => read_json(file)?,
        None => {
            transcribe(input, output, options.model.as_deref().unwrap_or("base"), "")?;
            read_json(output)?
        }
    };
    let file = options.transcript.as_deref().unwrap_or(output);
    let all_words = transcript_words(&transcript, file)?;
    let segments: Vec<Segment> = match transcript.get("segments") {
        Some(Value::Array(list)) => serde_json::from_value(Value::Array(list.clone())).map_err(|error| anyhow!("{file}: {error}"))?,
        _ => Vec::new(),
    };
    // Long sentences are split into pieces of up to 8 s (a speaker can change inside a long run of words).
    // places[n] holds where piece n's words are in the transcript's "words" (to save them with all their fields).
    let mut pieces: Vec<Vec<Word>> = Vec::new();
    let mut places: Vec<Vec<usize>> = Vec::new();
    for segment in &segments {
        let (mut current, mut current_places): (Vec<Word>, Vec<usize>) = (Vec::new(), Vec::new());
        for (place, word) in all_words.iter().enumerate().filter(|(_, w)| w.start >= segment.start - 0.01 && w.end <= segment.end + 0.01) {
            if !current.is_empty() && word.end - current[0].start > 8.0 {
                pieces.push(std::mem::take(&mut current));
                places.push(std::mem::take(&mut current_places));
            }
            current.push(word.clone());
            current_places.push(place);
        }
        if !current.is_empty() {
            pieces.push(current);
            places.push(current_places);
        }
    }
    if pieces.is_empty() {
        bail!("No speech was found.");
    }
    let start = |piece: &[Word]| piece[0].start;
    let end = |piece: &[Word]| piece[piece.len() - 1].end;
    // A fingerprint for each piece long enough to tell voices apart (0.6 s or more).
    let mut prints: Vec<Option<Vec<f32>>> = Vec::new();
    for piece in &pieces {
        let (from, to) = (start(piece), end(piece));
        prints.push(if to - from >= 0.6 {
            let first = ((from * 16000.0).floor().max(0.0) as usize).min(audio.len());
            let last = ((to * 16000.0).ceil().max(0.0) as usize).clamp(first, audio.len());
            Some(voice_print(&audio[first..last])?)
        } else {
            None
        });
    }
    // Join groups of pieces, the most alike first (average similarity between their fingerprints).
    let print = |n: usize| prints[n].as_deref().unwrap_or_default();
    let mut groups: Vec<Vec<usize>> = prints.iter().enumerate().filter(|(_, p)| p.is_some()).map(|(n, _)| vec![n]).collect();
    let likeness = |a: &[usize], b: &[usize]| {
        let sum: f64 = a.iter().flat_map(|&i| b.iter().map(move |&j| (i, j))).map(|(i, j)| similarity(print(i), print(j))).sum();
        sum / (a.len() * b.len()) as f64
    };
    while groups.len() > 1 {
        let (mut best_a, mut best_b, mut best_value) = (0, 1, f64::NEG_INFINITY);
        for a in 0..groups.len() {
            for b in a + 1..groups.len() {
                let value = likeness(&groups[a], &groups[b]);
                if value > best_value {
                    (best_a, best_b, best_value) = (a, b, value);
                }
            }
        }
        // The same voice scores about 0.7-0.95 and different voices about 0.25-0.5, so 0.6 sits in the gap.
        let done = match options.count.filter(|c| *c > 0) {
            Some(count) => groups.len() <= count,
            None => best_value < 0.6,
        };
        if done {
            break;
        }
        let joined = groups.remove(best_b);
        groups[best_a].extend(joined);
    }
    // Name speakers in the order they first speak. Short pieces get the speaker of the nearest piece in time.
    groups.sort_by_key(|group| group.iter().copied().min().unwrap_or(0));
    let mut who: Vec<Option<String>> = vec![None; pieces.len()];
    for (g, group) in groups.iter().enumerate() {
        for &n in group {
            who[n] = Some(format!("S{}", g + 1));
        }
    }
    for n in 0..pieces.len() {
        if who[n].is_some() {
            continue;
        }
        let mut named: Vec<(usize, f64)> = (0..pieces.len()).filter(|&m| who[m].is_some()).map(|m| (m, (start(&pieces[m]) - start(&pieces[n])).abs())).collect();
        named.sort_by(|a, b| a.1.total_cmp(&b.1));
        who[n] = Some(named.first().and_then(|(m, _)| who[*m].clone()).unwrap_or_else(|| "S1".to_string()));
    }
    let who: Vec<String> = who.into_iter().map(Option::unwrap_or_default).collect();
    // Save: every piece becomes a segment with its speaker, and every word knows its speaker (keeping all its other
    // fields, such as a confidence or an id, like { ...word, speaker }).
    let segments: Vec<Value> =
        pieces.iter().zip(&who).map(|(p, speaker)| json!({ "start": start(p), "end": end(p), "speaker": speaker, "text": p.iter().map(|w| w.word.as_str()).collect::<Vec<_>>().join(" ") })).collect();
    let given = transcript["words"].as_array().cloned().unwrap_or_default();
    let words: Vec<Value> = places
        .iter()
        .zip(&who)
        .flat_map(|(p, speaker)| p.iter().map(move |&place| (place, speaker)))
        .map(|(place, speaker)| {
            let mut word = given[place].clone();
            word["speaker"] = json!(speaker);
            word
        })
        .collect();
    if let Value::Object(fields) = &mut transcript {
        fields.insert("words".into(), Value::Array(words));
        fields.insert("segments".into(), Value::Array(segments));
    }
    std::fs::write(output, json_pretty(&transcript))?;
    let mut names: Vec<&String> = Vec::new();
    for name in &who {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    let summary: Vec<Value> = names
        .iter()
        .map(|name| {
            let mine = |n: usize| &who[n] == *name;
            let seconds: f64 = (0..pieces.len()).filter(|&n| mine(n)).map(|n| end(&pieces[n]) - start(&pieces[n])).sum();
            let turns = (0..pieces.len()).filter(|&n| mine(n) && (n == 0 || !mine(n - 1))).count();
            json!({ "name": name, "seconds": round_to(seconds, 1), "turns": turns })
        })
        .collect();
    answer(json!({ "speakers": summary, "segments": pieces.len() }))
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
