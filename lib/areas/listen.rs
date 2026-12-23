//! Listen: lets the agent hear results. `hear` describes one sound in one answer (words, loudness, silences, beats,
//! and speech, music, silence or noise stretch by stretch). Waveform and spectrum pictures, loudness, silences, beats, tonal balance,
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
/// The pitch axis is logarithmic (like hearing: each octave the same height), so speech and music fill the picture
/// instead of the bottom few rows.
pub fn spectrum(input: &str, output: &str) -> Result<()> {
    sound::info(input)?; // fails early with a clear message if there is no sound
    ffmpeg(&strings!["-i", input, "-lavfi", "showspectrumpic=s=1200x400:legend=1:fscale=log:mode=combined:color=intensity", "-frames:v", "1", output])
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rms: Option<f64>, // for a sound too short for LUFS (under 0.4 s): its average level in dB
}

// The first number after a label in ffmpeg's ebur128 summary, e.g. "I:  -23.0 LUFS".
fn summary_number(summary: &str, pattern: &str) -> Option<String> {
    regex::Regex::new(pattern).ok()?.captures(summary).map(|c| c[1].to_string())
}

/// Measure loudness the way broadcasters and YouTube do (EBU R128).
pub fn loudness(input: &str) -> Result<Loudness> {
    let duration = sound::info(input)?.duration; // a clear message when there is no sound
    // EBU R128 needs 0.4 s: a shorter sound (a click, a pop) gets its peak and average level instead.
    if duration > 0.0 && duration < 0.4 {
        let log = analyze(input, "audio", "astats=metadata=0")?;
        let number = |label: &str| regex::Regex::new(&format!(r"{label} dB: (-?[\d.]+|-inf)")).ok()?.captures_iter(&log).last().map(|c| if &c[1] == "-inf" { -100.0 } else { js_number(&c[1]) });
        let (peak, rms) = (number("Peak level").unwrap_or(-100.0), number("RMS level").unwrap_or(-100.0));
        let verdict = if peak <= -90.0 { "the sound is silent" } else { "too short to measure loudness (EBU R128 needs 0.4 s): see peak and rms" };
        return Ok(Loudness { lufs: -70.0, peak: round_to(peak, 1), range: 0.0, verdict: verdict.into(), issues: vec![], rms: Some(round_to(rms, 1)) });
    }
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
    Ok(Loudness { lufs, peak, range, verdict, issues, rms: None })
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

// Decode any sound to mono numbers between -1 and 1, at RATE.
fn samples(input: &str) -> Result<Vec<f32>> {
    sound::info(input)?; // a clear message when the file has no sound
    mono_samples(input, RATE, 0.0, None)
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
/// confidence: how clearly the sound has a steady pulse (0..1; music with drums about 0.4+, speech and ambience
/// under 0.15). With no beat (silence, speech, free-time sound) bpm is 0 and there are no beats, and `note` says why.
/// tempo: when the tempo changes (live music, a song that speeds up), [time, bpm] every 4 seconds; the beats follow it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Beats {
    pub bpm: f64,
    pub beats: Vec<f64>,
    pub count: usize,
    pub downbeats: Vec<f64>,
    pub bars: usize,
    pub confidence: f64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tempo: Vec<[f64; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

// The lowest confidence that counts as a beat.
const BEAT_CONFIDENCE: f64 = 0.15;

// How clearly the onsets repeat every `period` frames: their correlation with themselves one period later
// (mean taken out), from 0 (no pulse) to 1 (a perfect click track).
fn pulse_strength(strength: &[f64], period: f64) -> f64 {
    let mean = strength.iter().sum::<f64>() / strength.len().max(1) as f64;
    let centred: Vec<f64> = strength.iter().map(|s| s - mean).collect();
    let energy: f64 = centred.iter().map(|v| v * v).sum();
    if energy <= 0.0 {
        return 0.0;
    }
    // The best of the lags around the period (it is fractional).
    [period.floor(), period.ceil()]
        .iter()
        .map(|&lag| {
            let lag = lag as usize;
            (0..centred.len().saturating_sub(lag)).map(|i| centred[i] * centred[i + lag]).sum::<f64>() / energy
        })
        .fold(0.0, f64::max)
        .clamp(0.0, 1.0)
}

// The beat length (frames) around `period` in a stretch of onsets: the lag from 0.7 to 1.4 periods that lines up best.
fn local_period(strength: &[f64], period: f64) -> f64 {
    let (low, high) = ((period * 0.7).floor() as usize, (period * 1.4).ceil() as usize);
    let mut best = (period, f64::NEG_INFINITY);
    for lag in low.max(1)..=high {
        let score = (0..strength.len().saturating_sub(lag)).map(|i| strength[i] * strength[i + lag]).sum::<f64>() / (strength.len() - lag.min(strength.len() - 1)) as f64;
        if score > best.1 {
            best = (lag as f64, score);
        }
    }
    // Between whole frames: the fractional length whose grid catches the most onsets.
    let mut fine = best.0;
    let mut fine_score = f64::NEG_INFINITY;
    let mut p = best.0 - 1.0;
    while p <= best.0 + 1.0 {
        let score = grid_score(strength, p, beat_offset(strength, p)) * p;
        if score > fine_score {
            (fine, fine_score) = (p, score);
        }
        p += 0.05;
    }
    fine
}

// Beats that follow a changing tempo: from the first beat, each next one is looked for around one local beat length
// later (the strongest onset near there, else the predicted time), and the beat length is updated as it goes.
fn track_beats(strength: &[f64], first: f64, local: &dyn Fn(f64) -> f64) -> Vec<f64> {
    let loudest = strength.iter().copied().fold(0.0, f64::max);
    let mut beats = vec![first];
    let mut period = local(first);
    loop {
        let last = beats[beats.len() - 1];
        let predicted = last + period;
        if predicted >= strength.len() as f64 {
            break;
        }
        let reach = (period * 0.2).max(1.0);
        let (from, to) = ((predicted - reach).max(0.0) as usize, ((predicted + reach) as usize).min(strength.len() - 1));
        let near = |f: usize| strength[f] * (-0.5 * ((f as f64 - predicted) / (period * 0.1)).powi(2)).exp();
        let best = (from..=to).max_by(|a, b| near(*a).total_cmp(&near(*b))).unwrap_or(from);
        let next = if strength[best] > 0.1 * loudest { best as f64 } else { predicted };
        beats.push(next);
        period = 0.5 * local(next) + 0.5 * (next - last).clamp(period * 0.8, period * 1.25);
    }
    beats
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
    let none = |confidence: f64, note: &str| Beats { bpm: 0.0, beats: vec![], count: 0, downbeats: vec![], bars: 0, confidence: round(confidence), tempo: vec![], note: Some(note.to_string()) };
    let loudest = data.iter().fold(0.0f32, |a, b| a.max(b.abs()));
    if loudest < 0.003 || strength.iter().all(|s| *s < 1e-3) {
        return Ok(none(0.0, "No beat: the sound is silent."));
    }
    let (period, offset) = fine_period(&strength, beat_period(&strength, frames_per_second));
    let confidence = pulse_strength(&strength, period);
    if confidence < BEAT_CONFIDENCE {
        return Ok(none(confidence, "No steady beat found (speech, ambience or music without a pulse)."));
    }
    // The tempo every 4 seconds (from 8 seconds of onsets): does it change?
    let window = (8.0 * frames_per_second) as usize;
    let step = (4.0 * frames_per_second) as usize;
    let mut local: Vec<(f64, f64)> = Vec::new(); // (middle frame, beat length)
    let mut start = 0;
    while start + window <= strength.len() {
        local.push(((start + window / 2) as f64, local_period(&strength[start..start + window], period)));
        start += step;
    }
    let lengths: Vec<f64> = local.iter().map(|(_, p)| *p).collect();
    let (shortest, longest) = (lengths.iter().copied().fold(f64::INFINITY, f64::min), lengths.iter().copied().fold(0.0, f64::max));
    let changing = local.len() >= 3 && longest / shortest > 1.06;
    // The grid may start a beat late (the very first hit has nothing before it to compare with): step back while a beat fits.
    let mut first = offset;
    while first - period > -2.0 {
        first -= period;
    }
    let mut frames = Vec::new();
    if changing {
        // The beat length at a frame: the nearest window's.
        let at = |f: f64| local.iter().min_by(|a, b| (a.0 - f).abs().total_cmp(&(b.0 - f).abs())).map_or(period, |(_, p)| *p);
        let start = strength.iter().position(|s| *s > 0.3 * strength.iter().copied().fold(0.0, f64::max)).unwrap_or(0) as f64;
        frames = track_beats(&strength, start, &at);
    } else {
        let mut f = first.max(0.0);
        while f < strength.len() as f64 {
            frames.push(f);
            f += period;
        }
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
    let bpm = |p: f64| round_to(frames_per_second * 60.0 / p, 1);
    // A changing tempo is reported by its middle value (and the tempo list); a steady one by the grid's.
    let main = if changing {
        let mut sorted = lengths.clone();
        sorted.sort_by(f64::total_cmp);
        sorted[sorted.len() / 2]
    } else {
        period
    };
    Ok(Beats {
        bpm: bpm(main),
        beats: frames.iter().map(|f| time(*f)).collect(),
        count: frames.len(),
        bars: downbeats.len(),
        downbeats,
        confidence: round(confidence),
        tempo: if changing { local.iter().map(|(f, p)| [round(f / frames_per_second), bpm(*p)]).collect() } else { vec![] },
        note: None,
    })
}

// Keep only the low sound (below `hz`): two simple smoothing passes.
pub fn low_pass(data: &[f32], hz: f64, rate: u32) -> Vec<f32> {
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
    let mono = sound::mono_of(&require_file(input)?)?;
    // Silence has no balance (every band would read 0 dB and "31 Hz" the strongest).
    if mono.iter().all(|v| v.abs() < 1e-4) {
        return answer(json!({ "bands": null, "strongest": null, "verdict": "silent" }));
    }
    let levels = sound::band_levels(&mono, sound::RATE)?;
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

/// Group words into sentences (a transcript's segments): a new one after . ? ! or a pause longer than 0.8 s.
pub fn sentences(words: &[Word]) -> Vec<Segment> {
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

// "srt", "vtt" or "txt" from a file name, or "" for other files.
fn subtitle_format(file: &str) -> &'static str {
    match file.rsplit('.').next().unwrap_or("").to_lowercase().as_str() {
        "srt" => "srt",
        "vtt" => "vtt",
        "txt" => "txt",
        _ => "",
    }
}

/// One subtitle: on screen from `start` to `end`, one or two lines.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Cue {
    pub start: f64,
    pub end: f64,
    pub lines: Vec<String>,
}

// Words joined with spaces, and their length like JavaScript's .length (an emoji counts 2).
fn joined(words: &[Word]) -> String {
    words.iter().map(|w| w.word.as_str()).collect::<Vec<_>>().join(" ")
}

fn text_length(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Subtitles the way broadcasters make them: up to two lines of `max_chars`, at most 7 s each, broken at sentence
/// ends, long pauses and commas rather than mid-phrase; a cue of one or two words (or under 0.8 s) joins its
/// neighbour; each stays on screen at least 1 s (into the silence after it, never over the next one), and two
/// lines are balanced.
pub fn subtitle_cues(words: &[Word], max_chars: usize) -> Vec<Cue> {
    let max_chars = max_chars.max(8);
    let limit = max_chars * 2;
    let pause = |a: &Word, b: &Word| b.start - a.end;
    let soft_end = |w: &Word| w.word.ends_with([',', ';', ':', '—', '–']);
    // 1. Groups: a new one after a sentence end or a pause over 0.6 s; a full one breaks at its best point.
    let mut groups: Vec<Vec<Word>> = Vec::new();
    let mut current: Vec<Word> = Vec::new();
    for word in words {
        if let Some(previous) = current.last() {
            let ends = ends_sentence(&previous.word) || pause(previous, word) > 0.6;
            let mut grown = current.clone();
            grown.push(word.clone());
            let too_long = text_length(&joined(&grown)) > limit || word.end - current[0].start > 7.0;
            if ends {
                groups.push(std::mem::take(&mut current));
            } else if too_long {
                // The best break in the second half: after a comma, or at the longest pause; else here.
                let half = current.len() / 2;
                let best = (half.max(1)..current.len())
                    .map(|k| (k, if soft_end(&current[k - 1]) { 1.0 } else { 0.0 } + pause(&current[k - 1], &current[k]).max(0.0)))
                    .filter(|(_, score)| *score >= 0.25)
                    .max_by(|a, b| a.1.total_cmp(&b.1))
                    .map(|(k, _)| k);
                match best {
                    Some(k) => {
                        let tail = current.split_off(k);
                        groups.push(std::mem::replace(&mut current, tail));
                    }
                    None => groups.push(std::mem::take(&mut current)),
                }
            }
        }
        current.push(word.clone());
    }
    if !current.is_empty() {
        groups.push(current);
    }
    // 2. A cue of one or two words, or shorter than 0.8 s, joins a neighbour it fits with.
    let fits = |a: &[Word], b: &[Word]| {
        let both: Vec<Word> = a.iter().chain(b).cloned().collect();
        text_length(&joined(&both)) <= limit && both[both.len() - 1].end - both[0].start <= 7.0 && pause(&a[a.len() - 1], &b[0]) < 1.0
    };
    let mut k = 0;
    while k < groups.len() {
        let short = groups[k].len() < 3 || groups[k][groups[k].len() - 1].end - groups[k][0].start < 0.8;
        if short && groups.len() > 1 {
            if k > 0 && fits(&groups[k - 1], &groups[k]) {
                let group = groups.remove(k);
                groups[k - 1].extend(group);
                continue;
            }
            if k + 1 < groups.len() && fits(&groups[k], &groups[k + 1]) {
                let next = groups.remove(k + 1);
                groups[k].extend(next);
                continue;
            }
        }
        k += 1;
    }
    // 3. Times and lines.
    groups
        .iter()
        .enumerate()
        .map(|(n, group)| {
            let start = group[0].start;
            let last = group[group.len() - 1].end;
            let next = groups.get(n + 1).map_or(f64::INFINITY, |g| g[0].start - 0.04);
            let end = round((last + 0.3).max(start + 1.0).min(next).max(last));
            let text = joined(group);
            let lines = if text_length(&text) <= max_chars || group.len() < 2 {
                vec![text]
            } else {
                // Two lines as even as can be (a little nudge toward breaking after a comma).
                let k = (1..group.len())
                    .min_by(|&a, &b| {
                        let cost = |k: usize| {
                            let (top, bottom) = (text_length(&joined(&group[..k])), text_length(&joined(&group[k..])));
                            top.max(bottom) as f64 - if soft_end(&group[k - 1]) { 4.0 } else { 0.0 }
                        };
                        cost(a).total_cmp(&cost(b))
                    })
                    .unwrap_or(1);
                vec![joined(&group[..k]), joined(&group[k..])]
            };
            Cue { start, end, lines }
        })
        .collect()
}

/// Subtitle file text: format "srt" (numbered), "vtt" (WebVTT) or "txt" (the words, a cue per line).
pub fn subtitle_text(words: &[Word], format: &str, max_chars: usize) -> String {
    let srt = format == "srt";
    let stamp = |seconds: f64| {
        let ms = js_round(seconds * 1000.0) as i64;
        let time = format!("{:02}:{:02}:{:02}", ms / 3600000, (ms / 60000) % 60, (ms / 1000) % 60);
        format!("{time}{}{:03}", if srt { "," } else { "." }, ms % 1000)
    };
    let cues = subtitle_cues(words, max_chars);
    if format == "txt" {
        return cues.iter().map(|c| c.lines.join(" ")).collect::<Vec<_>>().join("\n") + "\n";
    }
    let text: Vec<String> = cues
        .iter()
        .enumerate()
        .map(|(n, cue)| {
            let number = if srt { format!("{}\n", n + 1) } else { String::new() };
            format!("{number}{} --> {}\n{}\n", stamp(cue.start), stamp(cue.end), cue.lines.join("\n"))
        })
        .collect();
    format!("{}{}", if format == "vtt" { "WEBVTT\n\n" } else { "" }, text.join("\n"))
}

/// The words of a transcript JSON (none when it has no "words"). file: its name, for errors.
pub fn transcript_words(transcript: &Value, file: &str) -> Result<Vec<Word>> {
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
        bail!("The output must be a .srt, .vtt or .txt file.");
    }
    if !(10..=80).contains(&max_chars) {
        bail!("--max-chars is 10 to 80 (42 is the usual line length).");
    }
    let words = transcript_words(&read_json(transcript)?, transcript)?;
    if words.is_empty() {
        bail!("{transcript} has no words. Make one with: {CLI} listen transcribe <sound> words.json");
    }
    std::fs::write(output, subtitle_text(&words, format, max_chars))?;
    answer(json!({ "lines": subtitle_cues(&words, max_chars).len(), "format": format }))
}

/// A transcript as words.json: language, duration (seconds of the file it was made from), text, words and segments.
pub fn transcript_json(transcript: &Transcript, duration: f64) -> Value {
    json!({
        "language": transcript.language, "duration": round_to(duration, 3), "text": transcript.text,
        "words": transcript.words, "segments": transcript.segments,
    })
}

/// What `transcribe` made. note: said when no speech was found, or when stretches were left out as not speech.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Transcribed {
    pub language: String,
    pub words: usize,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Speech to text with the time of every word (Whisper). output: words.json, a .srt/.vtt subtitle file or plain .txt.
/// model: tiny, base, small or turbo (bigger = better but slower). language: a code or name ("fr", "french"), or "" to find it
/// (from up to 5 parts of the sound, so a music or noise intro does not decide it). Music, tones and noise give no
/// words (Whisper's "no speech" check), instead of invented ones.
pub fn transcribe(input: &str, output: &str, model: &str, language: &str) -> Result<Transcribed> {
    let audio = mono_samples(input, 16000, 0.0, None)?;
    let transcriber = whisper(model)?;
    let (frames, features) = transcriber.features_long(&audio);
    let audio_frames = audio.len().div_ceil(transcriber.hop);
    let spoken = if language.is_empty() { transcriber.detect_language(&features, frames, audio_frames)? } else { language.to_string() };
    let mut words: Vec<Word> = Vec::new();
    let (heard, dropped) = transcriber.recognize(&audio, &features, frames, &spoken)?;
    for piece in heard {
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
    // A spoken word lasts at most 2 s (a longer one is Whisper stretching it over a pause or music).
    let words: Vec<Word> = align_words(&words, &audio).into_iter().map(|w| Word { end: w.end.min(round(w.start + 2.0)), ..w }).collect();
    let text = words.iter().map(|w| w.word.as_str()).collect::<Vec<_>>().join(" ");
    let transcript = Transcript { language: spoken, text, segments: sentences(&words), words };
    // A .srt or .vtt output is a subtitle file, .txt is the plain text; anything else gets the full transcript as JSON,
    // with the length of what was heard (`duration`), so a transcript of another (or an uncut) version is noticed.
    let format = subtitle_format(output);
    let contents = if format == "txt" {
        transcript.segments.iter().map(|s| s.text.as_str()).collect::<Vec<_>>().join("\n") + "\n"
    } else if format.is_empty() {
        let duration = probe(input).map(|p| p.duration()).unwrap_or(audio.len() as f64 / 16000.0);
        json_pretty(&transcript_json(&transcript, duration))
    } else {
        subtitle_text(&transcript.words, format, 42)
    };
    std::fs::write(output, contents)?;
    let preview = if transcript.text.chars().count() > 200 { format!("{}...", transcript.text.chars().take(200).collect::<String>()) } else { transcript.text.clone() };
    let note = if transcript.words.is_empty() {
        Some("No speech was found (music, tones, noise or silence).".to_string())
    } else if !dropped.is_empty() {
        let stretches: Vec<String> = dropped.iter().map(|[from, to]| format!("{}-{} s", round_to(*from, 1), round_to(*to, 1))).collect();
        Some(format!("No speech in {} (music or noise there was left out).", stretches.join(", ")))
    } else {
        None
    };
    Ok(Transcribed { language: transcript.language, words: transcript.words.len(), text: preview, note })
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

/// Lock a model to run it (a panic elsewhere does not make it unusable).
pub fn lock(session: &Mutex<Session>) -> std::sync::MutexGuard<'_, Session> {
    session.lock().unwrap_or_else(|error| error.into_inner())
}

/// A tensor for ONNX Runtime from a shape and numbers.
pub fn tensor<T: ort::value::PrimitiveTensorElementType + Clone + std::fmt::Debug + 'static>(shape: &[usize], data: Vec<T>) -> Result<DynValue> {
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
#[allow(clippy::needless_range_loop)] // frames and filters index the same rows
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
    // Each filter only covers a few bins: only those are added up (the same sums, far fewer steps).
    let ranges: Vec<(usize, usize)> = filters
        .iter()
        .map(|filter| {
            let first = filter.iter().position(|w| *w != 0.0).unwrap_or(0);
            let last = filter.iter().rposition(|w| *w != 0.0).map_or(0, |l| l + 1);
            (first, last.max(first))
        })
        .collect();
    // One frame at a time (power kept as 32-bit numbers like Transformers.js), so a long sound never needs
    // the whole power spectrogram in memory.
    let mut power = vec![0f32; bins];
    let mut mel = vec![vec![0f32; frames]; filters.len()];
    for f in 0..frames {
        for (j, slot) in buffer.iter_mut().enumerate() {
            let sample = padded.get(f * hop + j).copied().unwrap_or(0.0);
            *slot = rustfft::num_complex::Complex::new(f64::from(sample) * window[j], 0.0);
        }
        fft.process(&mut buffer);
        for (bin, value) in power.iter_mut().enumerate() {
            *value = buffer[bin].norm_sqr() as f32;
        }
        for (m, filter) in filters.iter().enumerate() {
            let (first, last) = ranges[m];
            let sum: f64 = filter[first..last].iter().zip(&power[first..last]).map(|(w, p)| f64::from(*w) * f64::from(*p)).sum();
            mel[m][f] = (sum as f32).max(1e-10);
        }
    }
    mel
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
    filters: Vec<Vec<f32>>,   // the mel filters
    window: Vec<f64>,         // the FFT window
    positions: usize,         // encoder positions (1500: one per 20 ms)
    median_width: usize,      // smoothing of the attention before lining up times
    start_token: i64,         // <|startoftranscript|>
    end_token: i64,           // <|endoftext|>
    no_timestamps: i64,       // <|notimestamps|> (the timestamp tokens come right after it)
    no_speech: Option<i64>,   // <|nospeech|>: how likely it is that nobody speaks (read at the first position)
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
            filters: mel_filter_bank(n_fft / 2 + 1, mels, 0.0, 8000.0, rate),
            window: hann_window(n_fft),
            positions: number(&config, "max_source_positions", 1500.0) as usize,
            median_width: number(&config, "median_filter_width", 7.0) as usize,
            start_token: both("decoder_start_token_id").as_i64().unwrap_or(50258),
            end_token: both("eos_token_id").as_i64().unwrap_or(50257),
            no_timestamps,
            no_speech: tokenizer.token_to_id("<|nospeech|>").or_else(|| tokenizer.token_to_id("<|nocaptions|>")).map(i64::from),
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

    /// The log-mel picture of a whole sound (any length) with 30 s of silence after it, like openai-whisper:
    /// mels × frames numbers, frame f at f * 10 ms. Any 30 s window of it (3000 frames from a frame before the end
    /// of the sound) is there to read. log10, at most 8 (80 dB) below the loudest moment, scaled to about -1..1.
    fn features_long(&self, audio: &[f32]) -> (usize, Vec<f32>) {
        let mut waveform = audio.to_vec();
        waveform.resize(audio.len() + self.samples, 0.0);
        let frames = waveform.len() / self.hop;
        let mel = mel_spectrogram(&waveform, &self.window, self.hop, &self.filters, Some(frames));
        let frames = mel.first().map_or(0, Vec::len);
        let mut numbers: Vec<f32> = mel.into_iter().flatten().map(|v| f64::from(v).log10() as f32).collect();
        let threshold = f64::from(numbers.iter().copied().fold(f32::NEG_INFINITY, f32::max)) - 8.0;
        for v in &mut numbers {
            *v = ((f64::from(*v).max(threshold) + 4.0) / 4.0) as f32;
        }
        (frames, numbers)
    }

    // 3000 frames (30 s) of long features from frame `seek`.
    fn window(&self, features: &[f32], frames: usize, seek: usize) -> Vec<f32> {
        let segment = 2 * self.positions;
        let mut part = vec![0f32; self.mels * segment];
        let end = (seek + segment).min(frames);
        for m in 0..self.mels {
            part[m * segment..m * segment + end - seek].copy_from_slice(&features[m * frames + seek..m * frames + end]);
        }
        part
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

    // Run the decoder once: logits of the last position, the logits of the first position (<|startoftranscript|>,
    // where Whisper says which language it hears and how likely it is that nobody speaks), the cross-attention of
    // every layer, and the new memory.
    #[allow(clippy::type_complexity)]
    fn decoder_step(
        &self,
        ids: &[i64],
        encoded: &DynValue,
        past: Vec<(String, DynValue)>,
        first: bool,
    ) -> Result<(Vec<f32>, Vec<f32>, Vec<(usize, Vec<usize>, Vec<f32>)>, Vec<(String, DynValue)>)> {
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
        let start_logits = logits[..vocabulary].to_vec();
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
        Ok((last_logits, start_logits, attentions, next))
    }

    // How likely (0..1) it is that nobody speaks, from the logits of the first position.
    fn no_speech_probability(&self, start_logits: &[f32]) -> f64 {
        let Some(token) = self.no_speech else { return 0.0 };
        let max = start_logits.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        let sum: f64 = start_logits.iter().map(|&s| (f64::from(s) - f64::from(max)).exp()).sum();
        (f64::from(start_logits[token as usize]) - f64::from(max)).exp() / sum
    }

    /// Which language is spoken (e.g. "en", "fr"). Whisper guesses from 30 seconds; a song or noise at the start
    /// would give a wrong guess for the whole file, so up to 5 windows spread over the sound are heard, and each
    /// one's guess counts as much as it sounds like speech (1 - the chance that nobody speaks).
    fn detect_language(&self, features: &[f32], frames: usize, audio_frames: usize) -> Result<String> {
        let segment = 2 * self.positions;
        let windows = audio_frames.div_ceil(segment).max(1);
        let picks: Vec<usize> = if windows <= 5 { (0..windows).collect() } else { (0..5).map(|k| k * (windows - 1) / 4).collect() };
        let mut votes: Vec<f64> = vec![0.0; self.languages.len()];
        for pick in picks {
            let encoded = self.encode(&self.window(features, frames, pick * segment))?;
            let past = self.empty_past(&lock(&self.decoder))?;
            let (logits, start, _, _) = self.decoder_step(&[self.start_token], &encoded, past, true)?;
            let speech = 1.0 - self.no_speech_probability(&start);
            // The languages' chances (softmax over the language tokens only), weighted by how much it is speech.
            let max = self.languages.iter().map(|(_, id)| logits[*id as usize]).fold(f32::NEG_INFINITY, f32::max);
            let chances: Vec<f64> = self.languages.iter().map(|(_, id)| (f64::from(logits[*id as usize]) - f64::from(max)).exp()).collect();
            let total: f64 = chances.iter().sum();
            for (vote, chance) in votes.iter_mut().zip(&chances) {
                *vote += speech.powi(2) * chance / total + 1e-9 * chance / total;
            }
        }
        let best = index_of_max(&votes);
        Ok(self.languages.get(best).map_or("en".to_string(), |(token, _)| token.trim_start_matches("<|").trim_end_matches("|>").to_string()))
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
    // Also how sure Whisper was: the chance that nobody speaks (at the first position) and the average log
    // probability of the tokens it wrote (low = guessing).
    #[allow(clippy::type_complexity)]
    fn generate(&self, features: &[f32], init: &[i64]) -> Result<(Vec<i64>, Vec<Vec<Vec<f32>>>, f64, f64)> {
        let encoded = self.encode(features)?;
        let mut past = self.empty_past(&lock(&self.decoder))?;
        let mut ids = init.to_vec();
        let mut heads: Vec<Vec<Vec<f32>>> = vec![Vec::new(); self.alignment_heads.len()];
        let mut first = true;
        let (mut no_speech, mut log_sum) = (0.0, 0.0);
        loop {
            let input = if first { ids.clone() } else { vec![ids[ids.len() - 1]] };
            let (mut logits, start, attentions, next_past) = self.decoder_step(&input, &encoded, std::mem::take(&mut past), first)?;
            if first {
                no_speech = self.no_speech_probability(&start);
            }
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
            // The token's log probability among the allowed ones.
            let max = logits.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            let log_total = logits.iter().map(|&s| (f64::from(s) - f64::from(max)).exp()).sum::<f64>().ln();
            log_sum += f64::from(logits[token as usize]) - f64::from(max) - log_total;
            ids.push(token);
            if ids.len() >= self.max_length || token == self.end_token {
                break;
            }
        }
        let written = (ids.len() - init.len()).max(1) as f64;
        Ok((ids, heads, no_speech, log_sum / written))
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

    /// Speech to words with times, the way openai-whisper reads long sound: 30 s from `seek`, keep every finished
    /// segment, go on from where the last one ended (so nothing is heard twice and no sentence is lost between
    /// windows), until the end. A window where Whisper is sure nobody speaks and unsure of what it wrote (music,
    /// tones, noise: where it invents "you" or "Thank you."), or where it repeats itself, gives no words.
    /// Answers the words and the stretches (seconds from, to) dropped that way.
    fn recognize(&self, audio: &[f32], features: &[f32], frames: usize, language: &str) -> Result<(Vec<HeardWord>, Vec<[f64; 2]>)> {
        let mut init = vec![self.start_token];
        if self.multilingual {
            let token = format!("<|{}|>", whisper_language_code(language)?);
            let Some((_, id)) = self.languages.iter().find(|(name, _)| *name == token) else { bail!("This Whisper model does not know {token}.") };
            init.extend([*id, self.transcribe_token]);
        }
        let timestamp_begin = self.timestamp_begin();
        let segment = 2 * self.positions; // 3000 frames = 30 s
        let audio_frames = audio.len().div_ceil(self.hop);
        let mut words: Vec<HeardWord> = Vec::new();
        let mut dropped: Vec<[f64; 2]> = Vec::new();
        let mut seek = 0;
        while seek < audio_frames {
            let end = (seek + segment).min(audio_frames);
            // Silence (under -54 dBFS everywhere): nothing to hear, and Whisper invents words in silence.
            let sound = &audio[seek * self.hop..(end * self.hop).min(audio.len())];
            let loudest = sound.chunks(160).map(|c| (c.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / c.len() as f64).sqrt()).fold(0.0, f64::max);
            if loudest < 0.002 {
                seek = end;
                continue;
            }
            let (sequence, heads, no_speech, avg_logprob) = self.generate(&self.window(features, frames, seek), &init)?;
            let mut generated = sequence[init.len()..].to_vec();
            let token_times: Vec<f64> = self.token_timestamps(&heads, (end - seek) / 2, init.len(), sequence.len())[init.len()..].iter().map(|t| f64::from(*t)).collect();
            if generated.last() == Some(&self.end_token) {
                generated.pop();
            }
            // Where to go on from: after the last pair of timestamps (a finished segment), or the end of this part.
            let is_timestamp: Vec<bool> = generated.iter().map(|t| *t >= timestamp_begin).collect();
            let n = generated.len();
            let single_timestamp_ending = n >= 2 && is_timestamp[n - 1] && !is_timestamp[n - 2];
            let boundaries: Vec<usize> = (0..n.saturating_sub(1)).filter(|&i| is_timestamp[i] && is_timestamp[i + 1]).map(|i| i + 1).collect();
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
            if advance == 0 {
                advance = end - seek;
            }
            let text: Vec<i64> = generated[..keep].iter().copied().filter(|t| *t < self.end_token).collect();
            // openai-whisper's rules: no speech when it is likely silent and the words are a guess; a text that
            // repeats itself over and over is a loop, not speech.
            // (A little stricter than openai-whisper's 0.6: music under a promo said "Thank you." at 0.55 and -1.17;
            // real speech, even noisy or quiet, scored under 0.1 and above -0.8.) Whisper's favourite inventions
            // ("Thank you.", "you") count as no speech whenever it was not sure there was speech.
            let said = self.decode(&text).trim().to_lowercase();
            let invented = no_speech > 0.3 && HALLUCINATIONS.contains(&said.trim_end_matches(['.', '!', '?', '。', '！', '？']));
            let hallucinated = (no_speech > 0.4 && avg_logprob < -1.0) || (no_speech > 0.85 && avg_logprob < -0.5) || looping(&text) || invented || !said.chars().any(char::is_alphanumeric);
            if hallucinated {
                let seconds = |frame: usize| (frame * self.hop) as f64 / 16000.0;
                let stretch = [seconds(seek), seconds((seek + advance).min(audio_frames))];
                match dropped.last_mut() {
                    Some(last) if (last[1] - stretch[0]).abs() < 0.01 => last[1] = stretch[1],
                    _ => dropped.push(stretch),
                }
            } else if keep > 0 {
                let piece = HeardPiece { tokens: generated[..keep].to_vec(), times: token_times[..keep].iter().map(|t| round(*t)).collect(), stride: [(end - seek) as f64 / 100.0, 0.0, 0.0] };
                let offset = seek as f64 * self.hop as f64 / 16000.0;
                for mut word in self.decode_asr(&[piece], 30.0 / self.positions as f64) {
                    word.start = round(word.start + offset);
                    word.end = word.end.map(|e| round(e + offset));
                    // Never back in time (a word heard twice at a window's edge is kept once).
                    let last_end = words.last().map_or(0.0, |w| w.end.unwrap_or(w.start));
                    if word.start >= last_end - 0.1 || !word.text.starts_with(char::is_whitespace) {
                        words.push(word);
                    }
                }
            }
            seek += advance;
        }
        Ok((words, dropped))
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

// What Whisper writes for music, noise and silence (it was trained on subtitles that end that way).
const HALLUCINATIONS: &[&str] = &[
    "you", "thank you", "thanks for watching", "thank you for watching", "i'm sorry", "bye", "so", "okay", "uh", "um", "hmm",
    // The same in other languages: the subtitle credits and sign-offs its training videos ended with.
    "ご視聴ありがとうございました", "チャンネル登録よろしくお願いします", "字幕由amara.org社区提供", "продолжение следует",
    "sous-titres réalisés para la communauté d'amara.org", "untertitel der amara.org-community", "untertitel im auftrag des zdf, 2017",
    "gracias por ver el video", "obrigado por assistir", "grazie per la visione",
];

// True when Whisper is stuck in a loop: a short run of tokens (up to 8: "you", "2 tbps.") said 4 times or more in
// a row, covering half the text. (openai-whisper checks the gzip ratio; that also catches a speaker who really
// says the same sentence again, so this looks only for short loops, which people do not make.)
fn looping(tokens: &[i64]) -> bool {
    for period in 1..=8 {
        let mut best = 0;
        for start in 0..tokens.len().saturating_sub(period) {
            let mut repeats = 1;
            while start + (repeats + 1) * period <= tokens.len() && tokens[start + repeats * period..start + (repeats + 1) * period] == tokens[start..start + period] {
                repeats += 1;
            }
            best = best.max(repeats);
        }
        if best >= 4 && best * period * 2 >= tokens.len() {
            return true;
        }
    }
    false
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

/// A vector of length 1 (pointing the same way), so comparing two is just multiplying.
pub fn unit(vector: &[f32]) -> Vec<f32> {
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
    // The labels' vectors are the same every time: made once per run (look index tags many files).
    let labels = load_model("sounds:labels", || SOUND_LABELS.iter().map(|l| sound_words_vector(l)).collect::<Result<Vec<_>>>())?;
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

// ---------- Hear: everything about one sound ----------

// What hear names each stretch of sound after, and the kind each belongs to.
const HEAR_LABELS: &[(&str, &str)] = &[
    ("speech", "speech"), ("a person talking", "speech"), ("music", "music"), ("singing", "music"), ("a song with drums and instruments", "music"),
    ("noise", "noise"), ("a beep or a tone", "noise"), ("hum", "noise"), ("laughter", "noise"), ("applause", "noise"), ("crowd", "noise"),
    ("dog barking", "noise"), ("birds", "noise"), ("car engine", "noise"), ("siren", "noise"), ("wind", "noise"), ("rain", "noise"),
    ("water", "noise"), ("explosion", "noise"), ("footsteps", "noise"), ("door knock", "noise"), ("bell", "noise"), ("phone ringing", "noise"),
    ("typing", "noise"),
];

// One stretch hear describes: its kind (speech, music, silence, noise, or "sound" without the sounds model) and what
// it sounds like most ("" when not known).
struct Stretch {
    start: f64,
    end: f64,
    kind: &'static str,
    label: &'static str,
}

// What can be heard in every `window` seconds: silence where the silences cover most of it, otherwise speech, music
// or noise from the CLAP sounds model ("sound" without it; silence where the sound track has ended). The sound is
// read a minute or so at a time, so a long recording never sits in memory whole.
fn hear_windows(input: &str, duration: f64, window: f64, quiet: &[Silence], clap: bool) -> Result<Vec<Stretch>> {
    let model = if clap { Some(sound_model()?) } else { None };
    let labels = match &model {
        Some(model) => HEAR_LABELS.iter().map(|(label, _)| model.words_vector(label)).collect::<Result<Vec<_>>>()?,
        None => Vec::new(),
    };
    let (mut audio, mut audio_start, mut audio_end) = (Vec::new(), 0.0, 0.0); // the part read: audio_start to audio_end seconds
    let mut heard = Vec::new();
    let mut start = 0.0;
    loop {
        // A last piece under half a window joins the one before.
        let end = if duration - (start + window) < window / 2.0 { duration } else { start + window };
        let silent: f64 = quiet.iter().map(|s| (s.end.min(end) - s.start.max(start)).max(0.0)).sum();
        let mut piece = Stretch { start: round(start), end: round(end), kind: "sound", label: "" };
        if silent >= (end - start) * 0.8 {
            piece.kind = "silence";
        } else if let Some(model) = &model {
            if start < audio_start || end > audio_end {
                (audio_start, audio_end) = (start, duration.min(start + (window * 30.0).max(60.0) + window));
                audio = mono_samples(input, 48000, start, Some(audio_end))?;
            }
            let from = (((start - audio_start) * 48000.0) as usize).min(audio.len());
            let to = (((end - audio_start) * 48000.0) as usize).clamp(from, audio.len());
            let samples = &audio[from..to];
            if samples.is_empty() {
                piece.kind = "silence"; // the sound track has ended
            } else {
                // CLAP hears at most 10 s: a longer piece is heard in equal parts, their scores added.
                let mut scores = vec![0.0; labels.len()];
                for part in samples.chunks(samples.len().div_ceil(samples.len().div_ceil(model.max_samples))) {
                    let vector = model.sound_vector(part)?;
                    scores.iter_mut().zip(&labels).for_each(|(score, label)| *score += similarity(label, &vector));
                }
                (piece.label, piece.kind) = HEAR_LABELS[index_of_max(&scores)];
            }
        }
        heard.push(piece);
        if end >= duration {
            break;
        }
        start += window;
    }
    Ok(heard)
}

/// Everything joEdit can hear in one sound (or a video's sound), in one answer, so an agent knows what is said and
/// played when without listening: the words with their times (when the whisper model is installed and there is
/// speech), loudness, silences, beats and tempo, and which stretches are speech, music, silence or noise (the sounds
/// model). A waveform picture and the words file go into one folder (look::run_folder). window: seconds per stretch
/// named (at least 0.5; None = 2 s, longer for sounds over 20 minutes). Answers { file, folder, duration, wave,
/// loudness, silences, beats, every, sounds, shares, transcript?, notUsed? }.
pub fn hear(input: &str, output: Option<&str>, window: Option<f64>) -> Result<Answer> {
    // A file that cannot be read says why (before `joedit setup`: run it); only one without a sound track has no sound.
    let data = probe(&require_file(input)?)?;
    let Some(track) = data.audio() else {
        bail!("{input} has no sound. For its picture, use: {CLI} look watch");
    };
    let duration = data.duration();
    // Where the sound track ends: a video's can stop before its picture, and the rest is silence.
    let heard_end = track.duration.filter(|end| *end < duration - 0.5).unwrap_or(duration);
    let folder = crate::areas::look::run_folder("listen", input, output)?;
    let wave_file = file_in(&folder, "wave.png");
    wave(input, &wave_file, 1200, 240)?;
    let level = loudness(input)?;
    let quiet = silences(input, -35.0, 0.5)?.silences;
    let mut out = json!({ "file": input, "folder": folder, "duration": round(duration), "wave": wave_file, "loudness": level, "silences": quiet });
    // The beat: every beat time only while the list stays short. The beat tracker carries the pulse on through
    // silence: beats there are left out.
    out["beats"] = match beats(input, 4) {
        Err(error) => json!({ "note": error.to_string() }),
        Ok(mut beat) => {
            let heard = |time: &f64| !quiet.iter().any(|s| *time >= s.start && *time < s.end);
            beat.beats.retain(heard);
            beat.downbeats.retain(heard);
            (beat.count, beat.bars) = (beat.beats.len(), beat.downbeats.len());
            let mut found = json!(beat);
            if beat.count > 120 {
                let fields = found.as_object_mut().expect("beats are an object");
                fields.shift_remove("beats");
                fields.shift_remove("downbeats");
                fields.insert("first".into(), json!(beat.beats[..8]));
                fields.insert("more".into(), json!(format!("{} beats: {CLI} listen beats gives every time", beat.count)));
            }
            found
        }
    };
    // Speech, music, silence and noise, stretch by stretch.
    let mut missing = Vec::new();
    let clap = is_model_installed("sounds");
    if !clap {
        missing.push("sounds");
    }
    let window = window.unwrap_or((duration / 600.0).max(2.0));
    let mut heard = hear_windows(input, heard_end, window, &quiet, clap)?;
    // The words. A close or breathy voice is easily "music" or "water" to the sounds model, and speech-to-text stays
    // quiet on music and noise, so what it hears decides what is speech. Only a long sound without speech is spared.
    let mut transcript = Value::Null;
    if !is_model_installed("whisper") {
        missing.push("whisper");
    } else if level.lufs < -40.0 {
        transcript = json!({ "skipped": format!("too quiet for speech ({} LUFS)", level.lufs) });
    } else if clap && duration > 600.0 && !heard.iter().any(|p| p.kind == "speech" || p.label == "singing") {
        transcript = json!({ "skipped": format!("no speech or singing heard (sounds model). If there is some: {CLI} listen transcribe") });
    } else {
        let words_file = file_in(&folder, "words.json");
        let said = transcribe(input, &words_file, "base", "")?;
        let file = read_json(&words_file)?;
        let words: Vec<(f64, f64)> = file["words"].as_array().into_iter().flatten().filter_map(|w| Some((w["start"].as_f64()?, w["end"].as_f64()?))).collect();
        // A word that lasts longer than a second was stretched over the noise or silence before it.
        let words: Vec<(f64, f64)> = words.into_iter().filter(|(start, end)| end - start <= 1.0).collect();
        if words.len() > 1 {
            for piece in heard.iter_mut().filter(|p| clap && p.kind != "speech" && !["singing", "a song with drums and instruments"].contains(&p.label)) {
                let spoken: f64 = words.iter().map(|(start, end)| (end.min(piece.end) - start.max(piece.start)).max(0.0)).sum();
                if spoken >= (piece.end - piece.start) * 0.25 {
                    (piece.kind, piece.label) = ("speech", "speech");
                }
            }
        }
        if said.words > 0 {
            let segments: Vec<Value> = file["segments"].as_array().into_iter().flatten().take(400).cloned().collect();
            transcript = json!({ "language": said.language, "words": said.words, "segments": segments, "file": words_file });
            if let Some(note) = said.note {
                transcript["note"] = json!(note);
            }
            if said.words == 1 {
                transcript["note"] = json!("Only one word: over music or noise it may be the speech model hearing things.");
            }
        } else {
            transcript = json!({ "skipped": "nobody speaks (speech model)" });
        }
    }
    if heard_end < duration {
        heard.push(Stretch { start: round(heard_end), end: round(duration), kind: "silence", label: "" });
    }
    // Neighbours of the same kind join; the label is what most of it sounds like. Seconds of each kind are counted
    // (without the sounds model only silence and sound).
    let kinds: &[&str] = if clap { &["speech", "music", "silence", "noise"] } else { &["silence", "sound"] };
    let mut seconds = vec![0.0; kinds.len()];
    let mut runs = Vec::new();
    for run in heard.chunk_by(|a, b| a.kind == b.kind) {
        let (first, last) = (&run[0], &run[run.len() - 1]);
        let mut counts: IndexMap<&str, f64> = IndexMap::new();
        for piece in run.iter().filter(|p| !p.label.is_empty()) {
            *counts.entry(piece.label).or_default() += piece.end - piece.start;
        }
        let mut entry = json!({ "start": first.start, "end": last.end, "kind": first.kind });
        if let Some((label, _)) = counts.iter().fold(None, |best: Option<(&&str, &f64)>, c| if best.is_none_or(|b| c.1 > b.1) { Some(c) } else { best }) {
            entry["sounds"] = json!(label);
        }
        runs.push(entry);
        if let Some(k) = kinds.iter().position(|kind| *kind == first.kind) {
            seconds[k] += last.end - first.start;
        }
    }
    out["every"] = json!(round(window));
    out["sounds"] = json!(runs);
    let shares: Map<String, Value> = kinds.iter().zip(&seconds).map(|(kind, s)| (kind.to_string(), json!(if duration > 0.0 { round_to(s / duration, 2) } else { 0.0 }))).collect();
    out["shares"] = json!(shares);
    if !transcript.is_null() {
        out["transcript"] = transcript;
    }
    if !missing.is_empty() {
        out["notUsed"] = json!(format!("AI models not installed (their parts are left out): {}. Add with: {CLI} install <name>", missing.join(", ")));
    }
    answer(out)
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
#[allow(clippy::needless_range_loop)] // the likeness table is indexed by group on both sides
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
    // Every pair of fingerprints is compared once; a joined group's likeness to the others is the size-weighted
    // average of its two parts' (the same average as comparing every member again, without the cost).
    let print = |n: usize| prints[n].as_deref().unwrap_or_default();
    let mut groups: Vec<Vec<usize>> = prints.iter().enumerate().filter(|(_, p)| p.is_some()).map(|(n, _)| vec![n]).collect();
    let mut likeness: Vec<Vec<f64>> = groups.iter().map(|a| groups.iter().map(|b| similarity(print(a[0]), print(b[0]))).collect()).collect();
    while groups.len() > 1 {
        let (mut best_a, mut best_b, mut best_value) = (0, 1, f64::NEG_INFINITY);
        for a in 0..groups.len() {
            for b in a + 1..groups.len() {
                if likeness[a][b] > best_value {
                    (best_a, best_b, best_value) = (a, b, likeness[a][b]);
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
        let (size_a, size_b) = (groups[best_a].len() as f64, groups[best_b].len() as f64);
        for other in 0..groups.len() {
            let joined = (likeness[best_a][other] * size_a + likeness[best_b][other] * size_b) / (size_a + size_b);
            likeness[best_a][other] = joined;
            likeness[other][best_a] = joined;
        }
        likeness.remove(best_b);
        for row in &mut likeness {
            row.remove(best_b);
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
            "hear",
            Command::new(
                "hear <sound|video> [--output folder] [--window 2]  (everything about one sound: words with times, loudness, silences, beats and bpm, and which stretches are speech, music, silence or noise)",
                |a| {
                    let window = a.number("window")?;
                    if window.is_some_and(|w| w < 0.5) {
                        bail!("--window is seconds, at least 0.5.");
                    }
                    hear(a.arg(0), a.flag("output"), window)
                },
            ),
        ),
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
            Command::new("energy <sound> [--every 0.1]  (loudness over time, full and low end, and the biggest jumps; long sounds: at most 1200 values)", |a| {
                let input = require_file(a.arg(0))?;
                let every = optional_number_flag(a, "every", 0.1)?;
                if !(0.02..=10.0).contains(&every) {
                    bail!("--every is seconds between measurements, from 0.02 to 10.");
                }
                // A long sound at 0.1 s would print tens of thousands of numbers: at most 1200 per list.
                let duration = sound::info(&input)?.duration;
                let wider = if duration / 1200.0 > every { round_to(duration / 1200.0 + 0.005, 2) } else { every };
                let mut result = answer(energy(&input, wider)?)?;
                if wider > every {
                    result.insert("note".into(), json!(format!("Measured every {wider} s (not {every}) so the lists stay short; trim the sound first for detail.")));
                }
                Ok(result)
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
