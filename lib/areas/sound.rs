//! Sound editing: trim, volume, fades, speed, pitch, normalize, mix, effects, sound design and sound effects.
//! Most edits run the bundled FFmpeg 8; mixing, rooms, voice styles and sound design run on Web Audio
//! (the `web-audio-api` crate, OfflineAudioContext). Sound design scripts are agent-written JavaScript run in QuickJS.
//!
//! SKELETON: every `todo!()` is to be filled in from areas/sound.ts. Signatures are what the other areas use.
//! Done already (joedit check and its tests use them): info, volume, normalize.

use crate::core::shared::*;
use web_audio_api::AudioBuffer;
use web_audio_api::context::OfflineAudioContext;

// ---------- Sound as numbers ----------
// Web Audio works on channels of numbers between -1 and 1. joEdit always uses stereo at 48000 per second.

/// Samples per second joEdit works at.
pub const RATE: u32 = 48000;

/// Sound as numbers: one Vec per channel ([left, right]), each sample between -1 and 1.
pub type Channels = Vec<Vec<f32>>;

/// Decode any sound (or a video's sound) into [left, right], from `from` to `to` seconds (None = the end).
pub fn decode(input: &str, from: f64, to: Option<f64>) -> Result<Channels> {
    let _ = (input, from, to);
    todo!("sound::decode")
}

/// Write channels as a 32-bit float WAV file (no clipping before the final loudness step). rate: usually RATE.
pub fn write_wav(output: &str, channels: &[Vec<f32>], rate: u32) -> Result<()> {
    let _ = (output, channels, rate);
    todo!("sound::write_wav")
}

/// Save channels (at RATE) in any sound format (by the output's extension).
pub fn save_sound(channels: &[Vec<f32>], output: &str) -> Result<()> {
    let _ = (channels, output);
    todo!("sound::save_sound")
}

/// Build a Web Audio graph with `build(ctx)` and render `seconds` of it (stereo, RATE), faster than real time.
pub fn render_audio(seconds: f64, build: impl FnOnce(&OfflineAudioContext) -> Result<()>) -> Result<Channels> {
    let _ = (seconds, build);
    todo!("sound::render_audio")
}

/// Channels as a Web Audio buffer (stereo; a mono sound is used for both sides).
pub fn audio_buffer(ctx: &OfflineAudioContext, channels: &[Vec<f32>]) -> AudioBuffer {
    let _ = (ctx, channels);
    todo!("sound::audio_buffer")
}

/// Noise for sound design: "white" (hiss), "pink" (rain, wind) or "brown" (rumble).
pub fn noise(ctx: &OfflineAudioContext, seconds: f64, color: &str) -> AudioBuffer {
    let _ = (ctx, seconds, color);
    todo!("sound::noise")
}

// ---------- Tonal balance (how much bass, middle and treble) ----------

/// Octave bands, by their middle frequency in Hz.
pub const BAND_CENTERS: [f64; 10] = [31.0, 63.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0];

/// A band's name: 31 → "31 Hz", 2000 → "2 kHz".
pub fn band_name(hz: f64) -> String {
    if hz >= 1000.0 { format!("{} kHz", hz / 1000.0) } else { format!("{hz} Hz") }
}

/// How strong each octave band is, in dB compared with the whole sound (one number per BAND_CENTERS entry).
/// rate: the samples' rate (usually RATE).
pub fn band_levels(mono: &[f32], rate: u32) -> Result<Vec<f64>> {
    let _ = (mono, rate);
    todo!("sound::band_levels")
}

/// Both channels of a sound averaged into one (at RATE).
pub fn mono_of(input: &str) -> Result<Vec<f32>> {
    let _ = input;
    todo!("sound::mono_of")
}

/// EQ a sound toward the tonal balance of a reference. strength: 0..1 of the way there.
/// Answers { before, reference, after, gains } (each band name → dB).
pub fn match_reference(input: &str, output: &str, reference: &str, strength: f64) -> Result<Answer> {
    let _ = (input, output, reference, strength);
    todo!("sound::match")
}

// ---------- Rooms (reverb) ----------

/// A room for reverb. seconds: how long the echo lasts. dark: how fast high sounds die away (0 = bright, 1 = dark).
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Room {
    pub seconds: f64,
    pub predelay: f64,
    pub dark: f64,
}

/// The rooms by name, in order.
pub const ROOMS: &[(&str, Room)] = &[
    ("room", Room { seconds: 0.7, predelay: 0.008, dark: 0.5 }),
    ("studio", Room { seconds: 0.35, predelay: 0.004, dark: 0.4 }),
    ("hall", Room { seconds: 2.4, predelay: 0.025, dark: 0.6 }),
    ("plate", Room { seconds: 1.6, predelay: 0.0, dark: 0.15 }),
    ("cathedral", Room { seconds: 5.5, predelay: 0.05, dark: 0.75 }),
];

/// A room by name (TypeScript's ROOMS[name]).
pub fn room(name: &str) -> Option<Room> {
    ROOMS.iter().find(|(n, _)| *n == name).map(|(_, r)| *r)
}

/// The room names, for messages and usage lines.
pub fn room_names() -> Vec<&'static str> {
    ROOMS.iter().map(|(n, _)| *n).collect()
}

/// A soft-clipping curve for a WaveShaper: the bigger `drive`, the more crunch (1 = barely, 30+ = heavy distortion).
pub fn drive_curve(drive: f64) -> Vec<f32> {
    let _ = drive;
    todo!("sound::drive_curve")
}

/// The echo of a room, made from decaying noise (left and right differ, which gives width). Unknown names fail.
pub fn room_echo(ctx: &OfflineAudioContext, name: &str) -> Result<AudioBuffer> {
    let _ = (ctx, name);
    todo!("sound::room_echo")
}

// ---------- Voice styles ----------

/// One filter of a voice style: [type, frequency, gain?, q?].
pub type Filter = (&'static str, f64, Option<f64>, Option<f64>);

/// A voice style: filters, optional drive, a compressor [threshold, ratio], and mono.
#[derive(Debug, Clone, Copy)]
pub struct VoiceStyle {
    pub filters: &'static [Filter],
    pub drive: Option<f64>,
    pub compress: (f64, f64),
    pub mono: bool,
}

/// The voice styles by name, in order.
pub const VOICES: &[(&str, VoiceStyle)] = &[
    (
        "podcast",
        VoiceStyle {
            filters: &[("highpass", 80.0, None, None), ("peaking", 300.0, Some(-3.0), Some(1.0)), ("peaking", 4500.0, Some(3.0), Some(0.9)), ("highshelf", 10000.0, Some(1.5), None)],
            drive: None,
            compress: (-24.0, 3.5),
            mono: false,
        },
    ),
    (
        "warm",
        VoiceStyle {
            filters: &[("highpass", 70.0, None, None), ("lowshelf", 220.0, Some(3.0), None), ("peaking", 3500.0, Some(1.5), Some(0.8)), ("highshelf", 9000.0, Some(-2.5), None)],
            drive: None,
            compress: (-20.0, 2.5),
            mono: false,
        },
    ),
    (
        "radio",
        VoiceStyle {
            filters: &[("highpass", 250.0, None, None), ("lowpass", 4500.0, None, None), ("peaking", 1800.0, Some(6.0), Some(1.0))],
            drive: Some(3.0),
            compress: (-28.0, 6.0),
            mono: false,
        },
    ),
    (
        "telephone",
        VoiceStyle {
            filters: &[("highpass", 400.0, None, None), ("lowpass", 3200.0, None, None), ("peaking", 1500.0, Some(4.0), Some(1.2))],
            drive: Some(2.0),
            compress: (-30.0, 8.0),
            mono: true,
        },
    ),
    (
        "megaphone",
        VoiceStyle {
            filters: &[("highpass", 600.0, None, None), ("lowpass", 3000.0, None, None), ("peaking", 1300.0, Some(9.0), Some(2.0))],
            drive: Some(12.0),
            compress: (-30.0, 10.0),
            mono: true,
        },
    ),
];

/// Options for `fx`. Defaults: mix 0.25, pan 0, width 1.
#[derive(Debug, Clone, Default)]
pub struct FxOptions {
    pub reverb: Option<String>,
    pub mix: Option<f64>,
    pub voice: Option<String>,
    pub pan: Option<f64>,
    pub width: Option<f64>,
}

/// Room, voice style, position and width for a sound (a video keeps its picture).
/// Answers { reverb, voice, pan, width }.
pub fn fx(input: &str, output: &str, options: &FxOptions) -> Result<Answer> {
    let _ = (input, output, options);
    todo!("sound::fx")
}

/// Sound design: run an agent-written script (JavaScript, in QuickJS) that builds a Web Audio graph, and render it.
/// The script: export default ({ ctx, duration, noise }) => { ... connect to ctx.destination ... }. Answers { duration }.
pub fn design(script: &str, output: &str, duration: f64) -> Result<Answer> {
    let _ = (script, output, duration);
    todo!("sound::design")
}

// ---------- The mixer ----------

/// One sound placed on a timeline (JSON: { "file", "at", "from", "to", "volume", "fadeIn", "fadeOut", "loop", "pan", "reverb", "role" }).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Clip {
    pub file: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<f64>, // when it starts (seconds)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<f64>, // start time in the file
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<f64>, // end time in the file
    #[serde(skip_serializing_if = "Option::is_none")]
    pub volume: Option<f64>, // 1 = as it is
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fade_in: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fade_out: Option<f64>,
    #[serde(rename = "loop", skip_serializing_if = "Option::is_none")]
    pub repeat: Option<bool>, // repeat until the mix ends
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pan: Option<f64>, // -1 (left) .. 1 (right)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reverb: Option<String>, // a room from ROOMS
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>, // "voice" (default) | "music" | "effect": music turns down while a voice speaks
}

/// Options for `mix_clips`: the mix's length (default: until the last sound ends) and how many dB music ducks (default 12).
#[derive(Debug, Clone, Default)]
pub struct MixOptions {
    pub length: Option<f64>,
    pub duck: Option<f64>,
}

/// What a mix made: its length and when people speak ([start, end] seconds).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Mixed {
    pub length: f64,
    pub speech: Vec<[f64; 2]>,
}

/// Mix sounds on a timeline with Web Audio, with look-ahead ducking of music under voices.
pub fn mix_clips(clips: &[Clip], output: &str, options: &MixOptions) -> Result<Mixed> {
    let _ = (clips, output, options);
    todo!("sound::mix_clips")
}

// ---------- Simple edits ----------

/// Duration, sample rate, channels and codec of the first audio stream.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SoundInfo {
    pub duration: f64,    // seconds
    pub sample_rate: u32, // e.g. 44100
    pub channels: u32,    // 1 = mono, 2 = stereo
    pub codec: String,    // e.g. "mp3"
}

/// Duration, sample rate, channels and codec of the first audio stream (fails if there is no sound).
pub fn info(input: &str) -> Result<SoundInfo> {
    let data = probe(input)?;
    let Some(audio) = data.audio() else { bail!("No audio in {input}.") };
    Ok(SoundInfo {
        duration: data.duration(),
        sample_rate: audio.sample_rate.as_deref().map(js_number).unwrap_or(0.0) as u32,
        channels: audio.channels.unwrap_or(0),
        codec: audio.codec_name.clone(),
    })
}

/// Keep only the part between start and end (in seconds).
pub fn trim(input: &str, output: &str, start: f64, end: f64) -> Result<()> {
    let _ = (input, output, start, end);
    todo!("sound::trim")
}

/// Change the loudness: 2 = twice as loud, 0.5 = half as loud.
pub fn volume(input: &str, output: &str, factor: f64) -> Result<()> {
    if factor < 0.0 {
        bail!("--factor must be 0 or more.");
    }
    ffmpeg(&strings!["-i", input, "-filter:a", format!("volume={factor}"), output])
}

/// Fade in and out (seconds).
pub fn fade(input: &str, output: &str, fade_in: f64, fade_out: f64) -> Result<()> {
    let _ = (input, output, fade_in, fade_out);
    todo!("sound::fade")
}

/// Faster or slower, keeping the pitch.
pub fn speed(input: &str, output: &str, factor: f64) -> Result<()> {
    let _ = (input, output, factor);
    todo!("sound::speed")
}

/// Higher or lower by semitones, keeping the length.
pub fn pitch(input: &str, output: &str, semitones: f64) -> Result<()> {
    let _ = (input, output, semitones);
    todo!("sound::pitch")
}

/// Play backwards.
pub fn reverse(input: &str, output: &str) -> Result<()> {
    let _ = (input, output);
    todo!("sound::reverse")
}

/// Make the loudness even and standard for online video: -14 LUFS, peaks below -1.5 dB.
/// Two passes: first measure the sound, then apply one exact correction (accurate even for short clips).
/// Silence (quieter than -60 LUFS) is left as it is. Answers { lufs }: the loudness it measured.
pub fn normalize(input: &str, output: &str) -> Result<Answer> {
    let target = "I=-14:TP=-1.5:LRA=11";
    // Pass 1: measure. loudnorm prints its measurements as JSON at the end of the log.
    let log = analyze(input, "audio", &format!("loudnorm={target}:print_format=json"))?;
    let (open, close) = (log.rfind('{').unwrap_or(0), log.rfind('}').map(|i| i + 1).unwrap_or(0));
    let measured: Value = serde_json::from_str(log.get(open..close).unwrap_or("{}")).unwrap_or(Value::Null);
    let field = |name: &str| measured[name].as_str().unwrap_or("").to_string();
    let lufs = js_number(&field("input_i"));
    if lufs.is_nan() || lufs <= -60.0 {
        ffmpeg(&["-i", input, "-ar", "48000", output])?;
        return answer(json!({ "lufs": if lufs.is_finite() { lufs } else { -70.0 } }));
    }
    // Pass 2: correct, using the measurements.
    let filter = format!(
        "loudnorm={target}:measured_I={}:measured_TP={}:measured_LRA={}:measured_thresh={}:offset={}:linear=true",
        field("input_i"),
        field("input_tp"),
        field("input_lra"),
        field("input_thresh"),
        field("target_offset")
    );
    // loudnorm works at a very high sample rate inside, so set a normal one (48000) for the output.
    ffmpeg(&strings!["-i", input, "-filter:a", filter, "-ar", "48000", output])?;
    answer(json!({ "lufs": lufs }))
}

/// Repeat a sound.
pub fn repeat(input: &str, output: &str, times: f64) -> Result<()> {
    let _ = (input, output, times);
    todo!("sound::loop")
}

/// One after another.
pub fn concat(inputs: &[String], output: &str) -> Result<()> {
    let _ = (inputs, output);
    todo!("sound::concat")
}

/// Play sounds at the same time (e.g. voice over music). Lasts as long as the longest input.
pub fn mix(inputs: &[String], output: &str) -> Result<Mixed> {
    let _ = (inputs, output);
    todo!("sound::mix")
}

/// A simple beep/tone. frequency in Hz (440 = note A), duration in seconds.
pub fn tone(output: &str, frequency: f64, duration: f64) -> Result<()> {
    let _ = (output, frequency, duration);
    todo!("sound::tone")
}

/// The sound effects joEdit makes from scratch (each has a good default duration).
pub const SFX_TYPES: &[&str] = &["whoosh", "swoosh", "hit", "boom", "riser", "pop", "click", "typewriter", "ding", "glitch"];

/// Make a sound effect (duration None = the type's own). Answers { type, duration }.
pub fn sfx(output: &str, kind: &str, duration: Option<f64>) -> Result<Answer> {
    let _ = (output, kind, duration);
    todo!("sound::sfx")
}

/// Mix music under a voice and turn the music down whenever the voice speaks. amount: dB (default 12).
pub fn duck(music: &str, voice: &str, output: &str, amount: f64) -> Result<Mixed> {
    let _ = (music, voice, output, amount);
    todo!("sound::duck")
}

/// Mix a timeline from a JSON list of clips (paths relative to the JSON file).
pub fn timeline(json: &str, output: &str, options: &MixOptions) -> Result<Mixed> {
    let _ = (json, output, options);
    todo!("sound::timeline")
}

/// Reduce steady background noise. amount: 1 (gentle) to 40 (strong), in dB. Answers { noiseFloor }.
pub fn denoise(input: &str, output: &str, amount: f64) -> Result<Answer> {
    let _ = (input, output, amount);
    todo!("sound::denoise")
}

/// Turn bass and treble up or down, in dB.
pub fn eq(input: &str, output: &str, bass: f64, treble: f64) -> Result<()> {
    let _ = (input, output, bass, treble);
    todo!("sound::eq")
}

/// Change format based on the output file extension (e.g. .wav → .mp3).
pub fn convert(input: &str, output: &str) -> Result<()> {
    let _ = (input, output);
    todo!("sound::convert")
}

// ---------- Commands ----------

// Inputs and output of the commands that take many inputs.
fn many_inputs(positional: &[String]) -> Result<(Vec<String>, String)> {
    if positional.len() < 3 {
        bail!("Give at least 2 inputs and 1 output.");
    }
    Ok((positional[..positional.len() - 1].to_vec(), positional[positional.len() - 1].clone()))
}

pub fn commands() -> Commands {
    Commands::from([
        ("info", Command::new("info <input>", |a| answer(info(&require_file(a.arg(0))?)?))),
        (
            "trim",
            Command::new("trim <input> <output> --start SECONDS --end SECONDS", |a| {
                let (input, output) = in_out(a)?;
                trim(&input, &output, number_flag(a, "start")?, number_flag(a, "end")?)?;
                answer(())
            }),
        ),
        (
            "volume",
            Command::new("volume <input> <output> --factor N (2 = louder, 0.5 = quieter)", |a| {
                let (input, output) = in_out(a)?;
                volume(&input, &output, number_flag(a, "factor")?)?;
                answer(())
            }),
        ),
        (
            "fade",
            Command::new("fade <input> <output> [--in SECONDS] [--out SECONDS]", |a| {
                let (input, output) = in_out(a)?;
                fade(&input, &output, optional_number_flag(a, "in", 0.0)?, optional_number_flag(a, "out", 0.0)?)?;
                answer(())
            }),
        ),
        (
            "speed",
            Command::new("speed <input> <output> --factor 0.5..100 (pitch stays the same)", |a| {
                let (input, output) = in_out(a)?;
                speed(&input, &output, number_flag(a, "factor")?)?;
                answer(())
            }),
        ),
        (
            "pitch",
            Command::new("pitch <input> <output> --semitones -12..12 (length stays the same)", |a| {
                let (input, output) = in_out(a)?;
                pitch(&input, &output, number_flag(a, "semitones")?)?;
                answer(())
            }),
        ),
        (
            "reverse",
            Command::new("reverse <input> <output>", |a| {
                let (input, output) = in_out(a)?;
                reverse(&input, &output)?;
                answer(())
            }),
        ),
        (
            "normalize",
            Command::new("normalize <input> <output>", |a| {
                let (input, output) = in_out(a)?;
                normalize(&input, &output)
            }),
        ),
        (
            "match",
            Command::new("match <input> <output> --reference ref.wav [--strength 1]  (EQ toward the bass/middle/treble balance of a reference)", |a| {
                let (input, output) = in_out(a)?;
                let strength = optional_number_flag(a, "strength", 1.0)?;
                if !(0.0..=1.0).contains(&strength) {
                    bail!("--strength is from 0 (no change) to 1 (all the way to the reference).");
                }
                match_reference(&input, &output, &require_file(&string_flag(a, "reference")?)?, strength)
            }),
        ),
        (
            "loop",
            Command::new("loop <input> <output> --times N", |a| {
                let (input, output) = in_out(a)?;
                repeat(&input, &output, number_flag(a, "times")?)?;
                answer(())
            }),
        ),
        (
            "concat",
            Command::new("concat <input1> <input2> [more inputs...] <output>", |a| {
                let (inputs, output) = many_inputs(&a.positional)?;
                concat(&inputs, &output)?;
                answer(())
            }),
        ),
        (
            "mix",
            Command::new("mix <input1> <input2> [more inputs...] <output>", |a| {
                let (inputs, output) = many_inputs(&a.positional)?;
                mix(&inputs, &output)?;
                answer(())
            }),
        ),
        (
            "timeline",
            Command::new(
                r#"timeline <clips.json> <output> [--duck DB] [--length SECONDS]  (clips: [{"file","at","from","to","volume","fadeIn","fadeOut","loop","pan","reverb","role":"voice|music|effect"}])"#,
                |a| {
                    let (input, output) = in_out(a)?;
                    answer(timeline(&input, &output, &MixOptions { duck: Some(optional_number_flag(a, "duck", 12.0)?), length: a.number("length")? })?)
                },
            ),
        ),
        (
            "fx",
            Command::new(
                format!(
                    "fx <input> <output> [--reverb {}] [--mix 0..1] [--voice {}] [--pan -1..1] [--width 0..2]",
                    room_names().join("|"),
                    VOICES.iter().map(|(n, _)| *n).collect::<Vec<_>>().join("|")
                ),
                |a| {
                    let (input, output) = in_out(a)?;
                    let reverb = if a.flags.contains_key("reverb") { Some(string_flag(a, "reverb")?) } else { None };
                    let voice = if a.flags.contains_key("voice") { Some(string_flag(a, "voice")?) } else { None };
                    let options = FxOptions {
                        reverb,
                        voice,
                        mix: Some(optional_number_flag(a, "mix", 0.25)?),
                        pan: Some(optional_number_flag(a, "pan", 0.0)?),
                        width: Some(optional_number_flag(a, "width", 1.0)?),
                    };
                    fx(&input, &output, &options)
                },
            ),
        ),
        (
            "design",
            Command::new("design <script.js> <output> [--duration SECONDS]  (script: export default ({ ctx, duration, noise }) => { ...Web Audio nodes → ctx.destination })", |a| {
                let (input, output) = in_out(a)?;
                design(&input, &output, optional_number_flag(a, "duration", 2.0)?)
            }),
        ),
        (
            "tone",
            Command::new("tone <output> [--frequency HZ] [--duration SECONDS]", |a| {
                let output = a.arg(0);
                if output.is_empty() {
                    bail!("Missing output path.");
                }
                tone(output, optional_number_flag(a, "frequency", 440.0)?, optional_number_flag(a, "duration", 1.0)?)?;
                answer(())
            }),
        ),
        (
            "sfx",
            Command::new(format!("sfx <output.wav> --type {} [--duration SECONDS]", SFX_TYPES.join("|")), |a| {
                if a.arg(0).is_empty() {
                    bail!("Missing output path.");
                }
                sfx(a.arg(0), &string_flag(a, "type")?, a.number("duration")?)
            }),
        ),
        (
            "duck",
            Command::new("duck <music> <voice> <output> [--amount DB]  (music dips 12 dB while the voice speaks)", |a| {
                if a.positional.len() < 3 {
                    bail!("Give music, voice and output.");
                }
                answer(duck(a.arg(0), a.arg(1), a.arg(2), optional_number_flag(a, "amount", 12.0)?)?)
            }),
        ),
        (
            "denoise",
            Command::new("denoise <input> <output> [--amount 1..40]", |a| {
                let (input, output) = in_out(a)?;
                denoise(&input, &output, optional_number_flag(a, "amount", 20.0)?)
            }),
        ),
        (
            "eq",
            Command::new("eq <input> <output> [--bass DB] [--treble DB]", |a| {
                let (input, output) = in_out(a)?;
                eq(&input, &output, optional_number_flag(a, "bass", 0.0)?, optional_number_flag(a, "treble", 0.0)?)?;
                answer(())
            }),
        ),
        (
            "convert",
            Command::new("convert <input> <output>", |a| {
                let (input, output) = in_out(a)?;
                convert(&input, &output)?;
                answer(())
            }),
        ),
    ])
}
