//! Sound editing: trim, volume, fades, speed, pitch, normalize, mix, effects, sound design and sound effects.
//! Most edits run the bundled FFmpeg 8; mixing, rooms, voice styles and sound design run on Web Audio
//! (the `web-audio-api` crate, OfflineAudioContext). Sound design scripts are agent-written JavaScript run in QuickJS.

use crate::core::shared::*;
use rquickjs::function::Rest;
use rquickjs::{Ctx, Exception, Function, Module, Object, Promise, TypedArray};
use std::cell::{Cell, RefCell};
use std::fs;
use std::panic::AssertUnwindSafe;
use std::path::Path;
use std::rc::Rc;
use std::sync::Once;
use web_audio_api::context::{BaseAudioContext, ConcreteBaseAudioContext, OfflineAudioContext};
use web_audio_api::node::{
    AudioBufferSourceNode, AudioDestinationNode, AudioNode, AudioScheduledSourceNode, BiquadFilterNode, BiquadFilterOptions, BiquadFilterType, ChannelCountMode,
    ChannelInterpretation, ChannelMergerNode, ChannelSplitterNode, ConstantSourceNode, ConvolverNode, DelayNode, DynamicsCompressorNode, GainNode, IIRFilterNode,
    OscillatorNode, OscillatorType, OverSampleType, StereoPannerNode, WaveShaperNode,
};
use web_audio_api::{AudioBuffer, AudioParam, PeriodicWaveOptions};

// ---------- Sound as numbers ----------
// Web Audio works on channels of numbers between -1 and 1. joEdit always uses stereo at 48000 per second.

/// Samples per second joEdit works at.
pub const RATE: u32 = 48000;

/// Sound as numbers: one Vec per channel ([left, right]), each sample between -1 and 1.
pub type Channels = Vec<Vec<f32>>;

/// Decode any sound (or a video's sound) into [left, right], from `from` to `to` seconds (None = the end).
pub fn decode(input: &str, from: f64, to: Option<f64>) -> Result<Channels> {
    info(input)?; // a clear message when the file has no sound (a picture, a silent video)
    let mut args = strings!["-hide_banner", "-loglevel", "error"];
    if from != 0.0 {
        args.extend(strings!["-ss", from]);
    }
    args.extend(strings!["-i", input]);
    if let Some(to) = to {
        args.extend(strings!["-t", (to - from).max(0.01)]);
    }
    args.extend(strings!["-vn", "-ac", "2", "-ar", RATE, "-f", "f32le", "-"]);
    let bytes = run_bytes("ffmpeg", &args)?;
    // left, right, left, right ... (4 bytes each)
    let (mut left, mut right) = (Vec::with_capacity(bytes.len() / 8), Vec::with_capacity(bytes.len() / 8));
    for frame in bytes.chunks_exact(8) {
        left.push(f32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]]));
        right.push(f32::from_le_bytes([frame[4], frame[5], frame[6], frame[7]]));
    }
    Ok(vec![left, right])
}

/// Write channels as a 32-bit float WAV file (no clipping before the final loudness step). rate: usually RATE.
pub fn write_wav(output: &str, channels: &[Vec<f32>], rate: u32) -> Result<()> {
    let frames = channels.first().map_or(0, Vec::len);
    let count = channels.len() as u32;
    let size = (frames * channels.len() * 4) as u32;
    let mut data = Vec::with_capacity(44 + size as usize);
    data.extend_from_slice(b"RIFF");
    data.extend_from_slice(&(36 + size).to_le_bytes());
    data.extend_from_slice(b"WAVEfmt ");
    data.extend_from_slice(&16u32.to_le_bytes());
    data.extend_from_slice(&3u16.to_le_bytes()); // 3 = float numbers
    data.extend_from_slice(&(count as u16).to_le_bytes());
    data.extend_from_slice(&rate.to_le_bytes());
    data.extend_from_slice(&(rate * count * 4).to_le_bytes());
    data.extend_from_slice(&((count * 4) as u16).to_le_bytes());
    data.extend_from_slice(&32u16.to_le_bytes());
    data.extend_from_slice(b"data");
    data.extend_from_slice(&size.to_le_bytes());
    // Channels interleaved: left, right, left, right ...
    for i in 0..frames {
        for channel in channels {
            data.extend_from_slice(&channel.get(i).copied().unwrap_or(0.0).to_le_bytes());
        }
    }
    fs::write(output, data)?;
    Ok(())
}

/// Save channels (at RATE) in any sound format (by the output's extension).
pub fn save_sound(channels: &[Vec<f32>], output: &str) -> Result<()> {
    with_temp_dir(|folder| {
        let raw = file_in(folder, "sound.wav");
        write_wav(&raw, channels, RATE)?;
        let mut args = strings!["-i", raw];
        if output.to_lowercase().ends_with(".wav") {
            args.extend(strings!["-c:a", "pcm_s16le"]);
        }
        args.push(output.to_string());
        ffmpeg(&args)
    })
}

/// Build a Web Audio graph with `build(ctx)` and render `seconds` of it (stereo, RATE), faster than real time.
pub fn render_audio(seconds: f64, build: impl FnOnce(&OfflineAudioContext) -> Result<()>) -> Result<Channels> {
    let length = ((seconds * f64::from(RATE)).ceil() as usize).max(1);
    let mut ctx = OfflineAudioContext::new(2, length, RATE as f32);
    build(&ctx)?;
    let rendered = ctx.start_rendering_sync();
    Ok((0..2).map(|c| rendered.get_channel_data(c).to_vec()).collect())
}

/// Channels as a Web Audio buffer (stereo; a mono sound is used for both sides).
pub fn audio_buffer(ctx: &OfflineAudioContext, channels: &[Vec<f32>]) -> AudioBuffer {
    let left = channels.first().map(Vec::as_slice).unwrap_or_default();
    let right = channels.get(1).map(Vec::as_slice).unwrap_or(left);
    let mut buffer = ctx.create_buffer(2, left.len().max(1), RATE as f32);
    buffer.copy_to_channel(left, 0);
    buffer.copy_to_channel(right, 1);
    buffer
}

// Scale so the loudest sample is at `peak` (0.89 = -1 dB).
fn set_peak(channels: &mut Channels, peak: f32) -> &mut Channels {
    let loudest = channels.iter().flatten().fold(0.0f32, |most, v| most.max(v.abs()));
    if loudest > 0.0 {
        channels.iter_mut().flatten().for_each(|v| *v *= peak / loudest);
    }
    channels
}

// Quick random numbers for noise and rooms (a fresh seed every run, like Math.random).
struct Random(u64);

impl Random {
    fn new() -> Random {
        Random(random_u64() | 1)
    }

    // A number from -1 to 1 (xorshift64*).
    fn signed(&mut self) -> f64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        let bits = self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11;
        bits as f64 / (1u64 << 53) as f64 * 2.0 - 1.0
    }
}

/// Noise for sound design: "white" (hiss), "pink" (rain, wind) or "brown" (rumble).
pub fn noise(ctx: &OfflineAudioContext, seconds: f64, color: &str) -> AudioBuffer {
    audio_buffer(ctx, &noise_channels(seconds, color))
}

// The noise itself, as [left, right] (design scripts get it through their own noise()).
fn noise_channels(seconds: f64, color: &str) -> Channels {
    let length = (js_round(seconds * f64::from(RATE)) as usize).max(1);
    let mut random = Random::new();
    (0..2)
        .map(|_| {
            let (mut b0, mut b1, mut b2, mut last) = (0.0, 0.0, 0.0, 0.0);
            (0..length)
                .map(|_| {
                    let white = random.signed();
                    match color {
                        "pink" => {
                            // Paul Kellet's quick pink noise filter.
                            b0 = 0.99765 * b0 + white * 0.099046;
                            b1 = 0.963 * b1 + white * 0.2965164;
                            b2 = 0.57 * b2 + white * 1.0526913;
                            ((b0 + b1 + b2 + white * 0.1848) * 0.2) as f32
                        }
                        "brown" => {
                            last = (last + 0.02 * white) / 1.02;
                            (last * 3.5) as f32
                        }
                        _ => (white * 0.5) as f32,
                    }
                })
                .collect()
        })
        .collect()
}

// ---------- Tonal balance (how much bass, middle and treble) ----------

/// Octave bands, by their middle frequency in Hz.
pub const BAND_CENTERS: [f64; 10] = [31.0, 63.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0];

/// A band's name: 31 → "31 Hz", 2000 → "2 kHz".
pub fn band_name(hz: f64) -> String {
    if hz >= 1000.0 { format!("{} kHz", hz / 1000.0) } else { format!("{hz} Hz") }
}

// A fast Fourier transform (in place; the size is a power of two): turns a block of sound into its frequencies.
fn fft(re: &mut [f64], im: &mut [f64]) {
    let n = re.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut size = 2;
    while size <= n {
        let angle = -2.0 * std::f64::consts::PI / size as f64;
        for start in (0..n).step_by(size) {
            for k in 0..size / 2 {
                let (wr, wi) = ((angle * k as f64).cos(), (angle * k as f64).sin());
                let a = start + k;
                let b = a + size / 2;
                let tr = re[b] * wr - im[b] * wi;
                let ti = re[b] * wi + im[b] * wr;
                re[b] = re[a] - tr;
                im[b] = im[a] - ti;
                re[a] += tr;
                im[a] += ti;
            }
        }
        size <<= 1;
    }
}

/// How strong each octave band is, in dB compared with the whole sound (one number per BAND_CENTERS entry).
/// 0 dB = all of it; -20 dB = a hundredth. Looks at up to 400 blocks spread over the sound. rate: usually RATE.
pub fn band_levels(mono: &[f32], rate: u32) -> Result<Vec<f64>> {
    const SIZE: usize = 8192;
    if mono.len() < SIZE {
        bail!("The sound is too short to measure (needs a quarter of a second or more).");
    }
    let mut power = vec![0.0; SIZE / 2];
    let step = SIZE.max((mono.len() - SIZE) / 400);
    let (mut re, mut im) = (vec![0.0; SIZE], vec![0.0; SIZE]);
    let mut start = 0;
    while start + SIZE <= mono.len() {
        for i in 0..SIZE {
            // Soft edges (Hann window).
            re[i] = f64::from(mono[start + i]) * (0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / (SIZE - 1) as f64).cos());
            im[i] = 0.0;
        }
        fft(&mut re, &mut im);
        for k in 0..SIZE / 2 {
            power[k] += re[k] * re[k] + im[k] * im[k];
        }
        start += step;
    }
    let hz = |k: usize| k as f64 * f64::from(rate) / SIZE as f64;
    let total: f64 = (0..SIZE / 2).filter(|&k| hz(k) >= 22.0 && hz(k) < 22600.0).map(|k| power[k]).sum();
    Ok(BAND_CENTERS
        .iter()
        .map(|&center| {
            let sum: f64 = (0..SIZE / 2).filter(|&k| hz(k) >= center / std::f64::consts::SQRT_2 && hz(k) < center * std::f64::consts::SQRT_2).map(|k| power[k]).sum();
            round_to(10.0 * (sum.max(1e-20) / total.max(1e-20)).log10(), 1)
        })
        .collect())
}

/// Both channels of a sound averaged into one (at RATE).
pub fn mono_of(input: &str) -> Result<Vec<f32>> {
    let channels = decode(input, 0.0, None)?;
    Ok(channels[0].iter().zip(&channels[1]).map(|(l, r)| (l + r) / 2.0).collect())
}

/// EQ a sound toward the tonal balance of a reference (a track that sounds the way you want):
/// one gentle filter per octave, each at most 12 dB up or down. strength: 0..1 of the way there.
/// Answers { before, reference, after, gains } (each band name → dB).
pub fn match_reference(input: &str, output: &str, reference: &str, strength: f64) -> Result<Answer> {
    let before = band_levels(&mono_of(input)?, RATE)?;
    let target = band_levels(&mono_of(reference)?, RATE)?;
    let gains: Vec<f64> = before.iter().zip(&target).map(|(level, goal)| round_to(((goal - level) * strength).clamp(-12.0, 12.0), 1)).collect();
    let filter: Vec<String> = BAND_CENTERS.iter().zip(&gains).map(|(center, gain)| format!("equalizer=f={center}:t=o:w=1:g={gain}")).collect();
    // A video keeps its picture as it is.
    ffmpeg(&strings!["-i", input, "-af", format!("{},alimiter=limit=0.95", filter.join(",")), "-c:v", "copy", output])?;
    let after = band_levels(&mono_of(output)?, RATE)?;
    let named = |values: &[f64]| BAND_CENTERS.iter().zip(values).map(|(c, v)| (band_name(*c), json!(v))).collect::<Map<String, Value>>();
    answer(json!({ "before": named(&before), "reference": named(&target), "after": named(&after), "gains": named(&gains) }))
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
    (0..2048).map(|i| ((drive * (f64::from(i) / 1023.5 - 1.0)).tanh() / drive.tanh()) as f32).collect()
}

/// The echo of a room, made from decaying noise (left and right differ, which gives width). Unknown names fail.
pub fn room_echo(ctx: &OfflineAudioContext, name: &str) -> Result<AudioBuffer> {
    let Some(room) = room(name) else { bail!("Unknown reverb \"{name}\". Rooms: {}", room_names().join(", ")) };
    let rate = f64::from(RATE);
    let length = js_round((room.seconds + room.predelay) * rate) as usize;
    let start = js_round(room.predelay * rate) as usize;
    let mut random = Random::new();
    let channels: Channels = (0..2)
        .map(|_| {
            let mut channel = vec![0.0f32; length];
            let mut smooth = 0.0;
            for (i, sample) in channel.iter_mut().enumerate().skip(start) {
                let t = (i - start) as f64 / rate;
                // Softer as time goes on (-60 dB at the end), and duller: more smoothing later.
                let keep = room.dark * (t / room.seconds + 0.2).min(0.95);
                smooth = keep * smooth + (1.0 - keep) * random.signed();
                *sample = (smooth * (-6.9 * t / room.seconds).exp()) as f32;
            }
            channel
        })
        .collect();
    Ok(audio_buffer(ctx, &channels))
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

// How loud on average (root mean square).
fn rms(channels: &[Vec<f32>]) -> f64 {
    let (sum, count) = channels.iter().flatten().fold((0.0, 0usize), |(sum, count), v| (sum + f64::from(*v) * f64::from(*v), count + 1));
    (sum / count.max(1) as f64).sqrt()
}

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
/// mix: how much room you hear (0..1). pan: -1 (left) .. 1 (right). width: 0 (mono) .. 2 (extra wide).
/// Answers { reverb, voice, pan, width }.
pub fn fx(input: &str, output: &str, options: &FxOptions) -> Result<Answer> {
    let reverb = options.reverb.clone().filter(|name| !name.is_empty());
    let voice = options.voice.clone().filter(|name| !name.is_empty());
    let (pan, width, mix) = (options.pan.unwrap_or(0.0), options.width.unwrap_or(1.0), options.mix.unwrap_or(0.25));
    if reverb.is_none() && voice.is_none() && pan == 0.0 && width == 1.0 {
        bail!("Give at least one of --reverb, --voice, --pan or --width.");
    }
    let style = match &voice {
        Some(name) => match VOICES.iter().find(|(n, _)| n == name) {
            Some((_, style)) => Some(*style),
            None => bail!("Unknown voice style \"{name}\". Styles: {}", VOICES.iter().map(|(n, _)| *n).collect::<Vec<_>>().join(", ")),
        },
        None => None,
    };
    let has_picture = probe(input)?.streams.iter().any(|s| s.codec_type == "video" && s.disposition.attached_pic == 0);
    let dry = decode(input, 0.0, None)?;
    // A sound file gets room for the echo to ring out; a video keeps its length.
    let tail = match &reverb {
        Some(name) if !has_picture => room(name).map_or(0.0, |r| r.seconds),
        _ => 0.0,
    };
    let mut result = render_audio(dry[0].len() as f64 / f64::from(RATE) + tail, |ctx| {
        let mut source = ctx.create_buffer_source();
        source.set_buffer(audio_buffer(ctx, &dry));
        // The nodes the sound goes through, in order.
        let mut chain: Vec<Box<dyn AudioNode>> = Vec::new();
        if let Some(style) = style {
            if style.mono {
                let mono = ctx.create_gain();
                mono.set_channel_count(1);
                mono.set_channel_count_mode(ChannelCountMode::Explicit);
                chain.push(Box::new(mono));
            }
            for &(kind, frequency, gain, q) in style.filters {
                let options = BiquadFilterOptions {
                    type_: filter_type(kind).unwrap_or_default(),
                    frequency: frequency as f32,
                    gain: gain.unwrap_or(0.0) as f32,
                    q: q.unwrap_or(0.7) as f32,
                    ..BiquadFilterOptions::default()
                };
                chain.push(Box::new(BiquadFilterNode::new(ctx, options)));
            }
            if let Some(drive) = style.drive {
                // Soft clipping: the harder the drive, the more crunch.
                let mut shaper = ctx.create_wave_shaper();
                shaper.set_curve(drive_curve(drive));
                chain.push(Box::new(shaper));
            }
            let squash = ctx.create_dynamics_compressor();
            squash.threshold().set_value(style.compress.0 as f32);
            squash.ratio().set_value(style.compress.1 as f32);
            squash.attack().set_value(0.005);
            squash.release().set_value(0.15);
            chain.push(Box::new(squash));
        }
        if pan != 0.0 {
            let panner = ctx.create_stereo_panner();
            panner.pan().set_value(pan.clamp(-1.0, 1.0) as f32);
            chain.push(Box::new(panner));
        }
        let mut last: &dyn AudioNode = &source;
        for node in &chain {
            last = last.connect(node.as_ref());
        }
        last.connect(&ctx.destination());
        if let Some(name) = &reverb {
            let mut room = ctx.create_convolver();
            room.set_buffer(room_echo(ctx, name)?);
            let wet = ctx.create_gain();
            wet.gain().set_value(mix as f32);
            last.connect(&room).connect(&wet).connect(&ctx.destination());
        }
        source.start_at(0.0);
        Ok(())
    })?;
    // Width: turn the difference between left and right up or down.
    if width != 1.0 {
        let (left, right) = result.split_at_mut(1);
        for (l, r) in left[0].iter_mut().zip(right[0].iter_mut()) {
            let middle = (*l + *r) / 2.0;
            let side = (*l - *r) / 2.0 * width as f32;
            (*l, *r) = (middle + side, middle - side);
        }
    }
    // Keep the same average loudness as before, without clipping.
    let gain = (rms(&dry) / rms(&result).max(1e-9)) as f32;
    result.iter_mut().flatten().for_each(|v| *v = (*v * gain).clamp(-0.99, 0.99));
    if !has_picture {
        save_sound(&result, output)?;
    } else {
        with_temp_dir(|folder| {
            let sound = file_in(folder, "sound.wav");
            write_wav(&sound, &result, RATE)?;
            ffmpeg(&strings!["-i", input, "-i", sound, "-map", "0:v", "-map", "1:a:0", "-c:v", "copy", "-c:a", "aac", "-b:a", "192k", "-shortest", output])
        })?;
    }
    let mut result = Answer::new();
    if let Some(reverb) = reverb {
        result.insert("reverb".into(), json!(reverb));
    }
    if let Some(voice) = voice {
        result.insert("voice".into(), json!(voice));
    }
    result.insert("pan".into(), json!(pan));
    result.insert("width".into(), json!(width));
    Ok(result)
}

// ---------- Sound design ----------

/// Sound design: run an agent-written script (JavaScript, in QuickJS) that builds a Web Audio graph, and render it.
/// The script: export default ({ ctx, duration, noise }) => { const o = ctx.createOscillator(); ... o.connect(ctx.destination); o.start(0); }
/// ctx is a Web Audio OfflineAudioContext; noise(seconds, "white"|"pink"|"brown") gives a noise buffer. Answers { duration }.
pub fn design(script: &str, output: &str, duration: f64) -> Result<Answer> {
    require_file(script)?;
    if duration <= 0.0 || duration > 600.0 {
        bail!("--duration must be between 0 and 600 seconds.");
    }
    // Read the script fresh every time (so an edited script is never stale).
    let source = fs::read_to_string(script)?;
    let mut channels = render_audio(duration, |ctx| run_design_script(ctx, script, source.trim_start_matches('\u{feff}'), duration))?;
    if rms(&channels) == 0.0 {
        bail!("The script made silence. Connect your sounds to ctx.destination and start() them.");
    }
    save_sound(set_peak(&mut channels, 0.89), output)?;
    answer(json!({ "duration": duration }))
}

// The Web Audio a design script sees: JavaScript classes (ctx, nodes, params, buffers) over the
// web-audio-api nodes in Rust, which `__studio` reaches by number (see Studio below).
const DESIGN_PRELUDE: &str = r#"
(() => {
  const studio = globalThis.__studio;
  delete globalThis.__studio;
  const RATE = studio.rate;
  const num = (value) => (value === undefined ? 0 : Number(value));
  // Buffers go to Rust just before rendering, so a script may fill a buffer after giving it to a node.
  const pending = new Set();

  class AudioParam {
    constructor(node, name) { this._node = node; this._name = name; }
    _call(method, a, b, c) { return studio.param(this._node, this._name, method, num(a), num(b), num(c)); }
    get value() { return this._call("value"); }
    set value(v) { this._call("set", v); }
    get defaultValue() { return this._call("defaultValue"); }
    get minValue() { return this._call("minValue"); }
    get maxValue() { return this._call("maxValue"); }
    setValueAtTime(v, t) { this._call("setValueAtTime", v, t); return this; }
    linearRampToValueAtTime(v, t) { this._call("linearRampToValueAtTime", v, t); return this; }
    exponentialRampToValueAtTime(v, t) { this._call("exponentialRampToValueAtTime", v, t); return this; }
    setTargetAtTime(v, t, c) { this._call("setTargetAtTime", v, t, c); return this; }
    cancelScheduledValues(t) { this._call("cancelScheduledValues", t); return this; }
    cancelAndHoldAtTime(t) { this._call("cancelAndHoldAtTime", t); return this; }
    setValueCurveAtTime(values, t, d) { studio.curve(this._node, this._name, Float32Array.from(values), num(t), num(d)); return this; }
  }

  class AudioBuffer {
    constructor({ numberOfChannels = 1, length = 1, sampleRate = RATE } = {}) {
      this._channels = Array.from({ length: numberOfChannels }, () => new Float32Array(length));
      this.length = length;
      this.sampleRate = sampleRate;
    }
    get numberOfChannels() { return this._channels.length; }
    get duration() { return this.length / this.sampleRate; }
    getChannelData(c) { return this._channels[c]; }
    copyFromChannel(destination, c, start = 0) { destination.set(this._channels[c].subarray(start, start + destination.length)); }
    copyToChannel(source, c, start = 0) { this._channels[c].set(source.subarray(0, this.length - start), start); }
  }

  // The AudioParams of each kind of node, and the plain settings an options object may give.
  const PARAMS = {
    oscillator: ["frequency", "detune"], gain: ["gain"], biquad: ["frequency", "detune", "Q", "gain"],
    source: ["playbackRate", "detune"], constant: ["offset"], delay: ["delayTime"],
    compressor: ["threshold", "knee", "ratio", "attack", "release"], panner: ["pan"],
  };
  const SETTINGS = new Set(["type", "buffer", "loop", "loopStart", "loopEnd", "curve", "oversample", "normalize", "channelCount", "channelCountMode", "channelInterpretation"]);

  class AudioNode {
    constructor(context, kind, options, count = 0, feedforward = [], feedback = []) {
      this.context = context;
      this._id = kind === "destination" ? 0 : studio.create(kind, count, feedforward, feedback);
      for (const name of PARAMS[kind] ?? []) this[name] = new AudioParam(this._id, name);
      for (const [key, value] of Object.entries(options ?? {})) {
        if (this[key] instanceof AudioParam) this[key].value = value;
        else if (key === "periodicWave") this.setPeriodicWave(value);
        else if (key === "disableNormalization") this.normalize = !value;
        else if (SETTINGS.has(key)) this[key] = value;
      }
    }
    connect(destination, output = 0, input = 0) {
      if (destination instanceof AudioParam) {
        studio.connectParam(this._id, destination._node, destination._name, num(output));
        return undefined;
      }
      studio.connect(this._id, destination._id, num(output), num(input));
      return destination;
    }
    disconnect(destination) {
      if (destination instanceof AudioParam) studio.disconnect(this._id, destination._node, destination._name);
      else if (destination instanceof AudioNode) studio.disconnect(this._id, destination._id, "");
      else studio.disconnect(this._id, -1, "");
    }
    get channelCount() { return Number(studio.get(this._id, "channelCount")); }
    set channelCount(v) { studio.set(this._id, "channelCount", String(v)); }
    get channelCountMode() { return studio.get(this._id, "channelCountMode"); }
    set channelCountMode(v) { studio.set(this._id, "channelCountMode", String(v)); }
    get channelInterpretation() { return studio.get(this._id, "channelInterpretation"); }
    set channelInterpretation(v) { studio.set(this._id, "channelInterpretation", String(v)); }
    get numberOfInputs() { return Number(studio.get(this._id, "numberOfInputs")); }
    get numberOfOutputs() { return Number(studio.get(this._id, "numberOfOutputs")); }
    addEventListener() {}
    removeEventListener() {}
  }

  class AudioScheduledSourceNode extends AudioNode {
    start(when = 0, offset, duration) { studio.start(this._id, num(when), offset === undefined ? -1 : num(offset), duration === undefined ? -1 : num(duration)); }
    stop(when = 0) { studio.stop(this._id, num(when)); }
  }

  class AudioDestinationNode extends AudioNode {
    constructor(context) { super(context, "destination"); }
    get maxChannelCount() { return 2; }
  }

  class OscillatorNode extends AudioScheduledSourceNode {
    constructor(context, options) { super(context, "oscillator", options); }
    get type() { return studio.get(this._id, "type"); }
    set type(v) { studio.set(this._id, "type", String(v)); }
    setPeriodicWave(wave) { studio.wave(this._id, wave._real, wave._imag, wave._disable); }
  }

  class AudioBufferSourceNode extends AudioScheduledSourceNode {
    constructor(context, options) { super(context, "source", options); }
    get buffer() { return this._buffer ?? null; }
    set buffer(b) { this._buffer = b; pending.add(this); }
    get loop() { return studio.get(this._id, "loop") === "true"; }
    set loop(v) { studio.set(this._id, "loop", String(Boolean(v))); }
    get loopStart() { return Number(studio.get(this._id, "loopStart")); }
    set loopStart(v) { studio.set(this._id, "loopStart", String(v)); }
    get loopEnd() { return Number(studio.get(this._id, "loopEnd")); }
    set loopEnd(v) { studio.set(this._id, "loopEnd", String(v)); }
  }

  class ConstantSourceNode extends AudioScheduledSourceNode {
    constructor(context, options) { super(context, "constant", options); }
  }

  class GainNode extends AudioNode {
    constructor(context, options) { super(context, "gain", options); }
  }

  class BiquadFilterNode extends AudioNode {
    constructor(context, options) { super(context, "biquad", options); }
    get type() { return studio.get(this._id, "type"); }
    set type(v) { studio.set(this._id, "type", String(v)); }
  }

  class DelayNode extends AudioNode {
    constructor(context, options = {}) { super(context, "delay", options, options?.maxDelayTime ?? 1); }
  }

  class ConvolverNode extends AudioNode {
    constructor(context, options) { super(context, "convolver", options); }
    get buffer() { return this._buffer ?? null; }
    set buffer(b) { this._buffer = b; pending.add(this); }
    get normalize() { return studio.get(this._id, "normalize") === "true"; }
    set normalize(v) { studio.set(this._id, "normalize", String(Boolean(v))); }
  }

  class WaveShaperNode extends AudioNode {
    constructor(context, options) { super(context, "shaper", options); }
    get curve() { return this._curve ?? null; }
    set curve(c) { this._curve = c ? Float32Array.from(c) : null; if (c) studio.shape(this._id, this._curve); }
    get oversample() { return studio.get(this._id, "oversample"); }
    set oversample(v) { studio.set(this._id, "oversample", String(v)); }
  }

  class DynamicsCompressorNode extends AudioNode {
    constructor(context, options) { super(context, "compressor", options); }
    get reduction() { return Number(studio.get(this._id, "reduction")); }
  }

  class StereoPannerNode extends AudioNode {
    constructor(context, options) { super(context, "panner", options); }
  }

  class ChannelMergerNode extends AudioNode {
    constructor(context, options = {}) { super(context, "merger", options, options?.numberOfInputs ?? 6); }
  }

  class ChannelSplitterNode extends AudioNode {
    constructor(context, options = {}) { super(context, "splitter", options, options?.numberOfOutputs ?? 6); }
  }

  class IIRFilterNode extends AudioNode {
    constructor(context, options = {}) { super(context, "iir", options, 0, Array.from(options.feedforward ?? [], Number), Array.from(options.feedback ?? [], Number)); }
  }

  class PeriodicWave {
    constructor(context, { real, imag, disableNormalization = false } = {}) {
      const size = Math.max(real?.length ?? 0, imag?.length ?? 0, 2);
      this._real = Array.from(real ?? new Float32Array(size), Number);
      this._imag = Array.from(imag ?? new Float32Array(size), Number);
      this._disable = Boolean(disableNormalization);
    }
  }

  class OfflineAudioContext {
    constructor(length, sampleRate) {
      this.length = length;
      this.sampleRate = sampleRate;
      this.numberOfChannels = 2;
      this.destination = new AudioDestinationNode(this);
    }
    get currentTime() { return 0; }
    get state() { return "suspended"; }
    createOscillator() { return new OscillatorNode(this); }
    createGain() { return new GainNode(this); }
    createBiquadFilter() { return new BiquadFilterNode(this); }
    createBufferSource() { return new AudioBufferSourceNode(this); }
    createConstantSource() { return new ConstantSourceNode(this); }
    createDelay(maxDelayTime = 1) { return new DelayNode(this, { maxDelayTime }); }
    createConvolver() { return new ConvolverNode(this); }
    createWaveShaper() { return new WaveShaperNode(this); }
    createDynamicsCompressor() { return new DynamicsCompressorNode(this); }
    createStereoPanner() { return new StereoPannerNode(this); }
    createChannelMerger(numberOfInputs = 6) { return new ChannelMergerNode(this, { numberOfInputs }); }
    createChannelSplitter(numberOfOutputs = 6) { return new ChannelSplitterNode(this, { numberOfOutputs }); }
    createIIRFilter(feedforward, feedback) { return new IIRFilterNode(this, { feedforward, feedback }); }
    createBuffer(numberOfChannels, length, sampleRate) { return new AudioBuffer({ numberOfChannels, length, sampleRate }); }
    createPeriodicWave(real, imag, options = {}) { return new PeriodicWave(this, { real, imag, ...options }); }
    decodeAudioData() { return Promise.reject(new Error("decodeAudioData is not available in sound design: build sounds from oscillators, noise and buffers.")); }
  }

  // Run a script's default export, then hand the buffers to Rust.
  globalThis.__design = (make, duration, length) => {
    const ctx = new OfflineAudioContext(length, RATE);
    const noise = (seconds, color = "white") => {
      const buffer = new AudioBuffer({ numberOfChannels: 2, length: 1, sampleRate: RATE });
      buffer._channels = studio.noise(num(seconds), String(color));
      buffer.length = buffer._channels[0].length;
      return buffer;
    };
    return Promise.resolve(make({ ctx, duration, noise })).then(() => {
      for (const node of pending) {
        if (node._buffer) studio.buffer(node._id, num(node._buffer.sampleRate), ...node._buffer._channels);
      }
    });
  };

  const log = (...items) => studio.log(items.map((item) => (typeof item === "string" ? item : JSON.stringify(item))).join(" "));
  Object.assign(globalThis, {
    AudioParam, AudioBuffer, AudioNode, AudioScheduledSourceNode, OscillatorNode, AudioBufferSourceNode, ConstantSourceNode, GainNode,
    BiquadFilterNode, DelayNode, ConvolverNode, WaveShaperNode, DynamicsCompressorNode, StereoPannerNode, ChannelMergerNode,
    ChannelSplitterNode, IIRFilterNode, PeriodicWave, console: { log, info: log, warn: log, error: log },
  });
})();
"#;

// One Web Audio node a design script made.
enum Node {
    Destination(AudioDestinationNode),
    Oscillator(OscillatorNode),
    Gain(GainNode),
    Filter(BiquadFilterNode),
    Source(AudioBufferSourceNode),
    Constant(ConstantSourceNode),
    Delay(DelayNode),
    Convolver(ConvolverNode),
    Shaper(WaveShaperNode),
    Compressor(DynamicsCompressorNode),
    Panner(StereoPannerNode),
    Merger(ChannelMergerNode),
    Splitter(ChannelSplitterNode),
    Iir(IIRFilterNode),
}

impl Node {
    fn audio(&self) -> &dyn AudioNode {
        match self {
            Node::Destination(n) => n,
            Node::Oscillator(n) => n,
            Node::Gain(n) => n,
            Node::Filter(n) => n,
            Node::Source(n) => n,
            Node::Constant(n) => n,
            Node::Delay(n) => n,
            Node::Convolver(n) => n,
            Node::Shaper(n) => n,
            Node::Compressor(n) => n,
            Node::Panner(n) => n,
            Node::Merger(n) => n,
            Node::Splitter(n) => n,
            Node::Iir(n) => n,
        }
    }

    // The node's AudioParam by its JavaScript name.
    fn param(&self, name: &str) -> Option<&AudioParam> {
        Some(match (self, name) {
            (Node::Oscillator(n), "frequency") => n.frequency(),
            (Node::Oscillator(n), "detune") => n.detune(),
            (Node::Gain(n), "gain") => n.gain(),
            (Node::Filter(n), "frequency") => n.frequency(),
            (Node::Filter(n), "detune") => n.detune(),
            (Node::Filter(n), "Q") => n.q(),
            (Node::Filter(n), "gain") => n.gain(),
            (Node::Source(n), "playbackRate") => n.playback_rate(),
            (Node::Source(n), "detune") => n.detune(),
            (Node::Constant(n), "offset") => n.offset(),
            (Node::Delay(n), "delayTime") => n.delay_time(),
            (Node::Compressor(n), "threshold") => n.threshold(),
            (Node::Compressor(n), "knee") => n.knee(),
            (Node::Compressor(n), "ratio") => n.ratio(),
            (Node::Compressor(n), "attack") => n.attack(),
            (Node::Compressor(n), "release") => n.release(),
            (Node::Panner(n), "pan") => n.pan(),
            _ => return None,
        })
    }
}

// Web Audio's names for its settings.
const OSCILLATOR_TYPES: &[(&str, OscillatorType)] =
    &[("sine", OscillatorType::Sine), ("square", OscillatorType::Square), ("sawtooth", OscillatorType::Sawtooth), ("triangle", OscillatorType::Triangle), ("custom", OscillatorType::Custom)];
const FILTER_TYPES: &[(&str, BiquadFilterType)] = &[
    ("lowpass", BiquadFilterType::Lowpass),
    ("highpass", BiquadFilterType::Highpass),
    ("bandpass", BiquadFilterType::Bandpass),
    ("lowshelf", BiquadFilterType::Lowshelf),
    ("highshelf", BiquadFilterType::Highshelf),
    ("peaking", BiquadFilterType::Peaking),
    ("notch", BiquadFilterType::Notch),
    ("allpass", BiquadFilterType::Allpass),
];
const COUNT_MODES: &[(&str, ChannelCountMode)] = &[("max", ChannelCountMode::Max), ("clamped-max", ChannelCountMode::ClampedMax), ("explicit", ChannelCountMode::Explicit)];
const INTERPRETATIONS: &[(&str, ChannelInterpretation)] = &[("speakers", ChannelInterpretation::Speakers), ("discrete", ChannelInterpretation::Discrete)];
const OVERSAMPLES: &[(&str, OverSampleType)] = &[("none", OverSampleType::None), ("2x", OverSampleType::X2), ("4x", OverSampleType::X4)];

// A setting by its name ("lowpass" → Lowpass), and back.
fn setting<T: Copy>(table: &[(&str, T)], name: &str) -> std::result::Result<T, String> {
    table.iter().find(|(n, _)| *n == name).map(|(_, v)| *v).ok_or_else(|| format!("\"{name}\" is not one of: {}", table.iter().map(|(n, _)| *n).collect::<Vec<_>>().join(", ")))
}
fn setting_name<T: PartialEq>(table: &[(&str, T)], value: T) -> String {
    table.iter().find(|(_, v)| *v == value).map(|(n, _)| n.to_string()).unwrap_or_default()
}

fn filter_type(name: &str) -> Option<BiquadFilterType> {
    setting(FILTER_TYPES, name).ok()
}

type Answered<T> = std::result::Result<T, String>;

// The nodes a design script made, by number (0 = ctx.destination). JavaScript reaches them through `__studio`.
struct Studio {
    base: ConcreteBaseAudioContext,
    nodes: Vec<Node>,
}

impl Studio {
    fn node(&self, id: i32) -> Answered<&Node> {
        self.nodes.get(id as usize).ok_or_else(|| format!("There is no audio node {id}."))
    }

    fn node_mut(&mut self, id: i32) -> Answered<&mut Node> {
        self.nodes.get_mut(id as usize).ok_or_else(|| format!("There is no audio node {id}."))
    }

    fn param(&self, id: i32, name: &str) -> Answered<&AudioParam> {
        self.node(id)?.param(name).ok_or_else(|| format!("This node has no AudioParam \"{name}\"."))
    }

    fn create(&mut self, kind: &str, count: f64, feedforward: Vec<f64>, feedback: Vec<f64>) -> Answered<i32> {
        let base = &self.base;
        let node = match kind {
            "oscillator" => Node::Oscillator(base.create_oscillator()),
            "gain" => Node::Gain(base.create_gain()),
            "biquad" => Node::Filter(base.create_biquad_filter()),
            "source" => Node::Source(base.create_buffer_source()),
            "constant" => Node::Constant(base.create_constant_source()),
            "delay" => Node::Delay(base.create_delay(count)),
            "convolver" => Node::Convolver(base.create_convolver()),
            "shaper" => Node::Shaper(base.create_wave_shaper()),
            "compressor" => Node::Compressor(base.create_dynamics_compressor()),
            "panner" => Node::Panner(base.create_stereo_panner()),
            "merger" => Node::Merger(base.create_channel_merger(count as usize)),
            "splitter" => Node::Splitter(base.create_channel_splitter(count as usize)),
            "iir" => Node::Iir(base.create_iir_filter(feedforward, feedback)),
            _ => return Err(format!("Unknown kind of audio node \"{kind}\".")),
        };
        self.nodes.push(node);
        Ok(self.nodes.len() as i32 - 1)
    }

    // Read or change an AudioParam: its value, or one of its automation methods.
    fn param_call(&self, id: i32, name: &str, method: &str, a: f64, b: f64, c: f64) -> Answered<f64> {
        let param = self.param(id, name)?;
        match method {
            "value" => return Ok(f64::from(param.value())),
            "defaultValue" => return Ok(f64::from(param.default_value())),
            "minValue" => return Ok(f64::from(param.min_value())),
            "maxValue" => return Ok(f64::from(param.max_value())),
            "set" => _ = param.set_value(a as f32),
            "setValueAtTime" => _ = param.set_value_at_time(a as f32, b),
            "linearRampToValueAtTime" => _ = param.linear_ramp_to_value_at_time(a as f32, b),
            "exponentialRampToValueAtTime" => _ = param.exponential_ramp_to_value_at_time(a as f32, b),
            "setTargetAtTime" => _ = param.set_target_at_time(a as f32, b, c),
            "cancelScheduledValues" => _ = param.cancel_scheduled_values(a),
            "cancelAndHoldAtTime" => _ = param.cancel_and_hold_at_time(a),
            _ => return Err(format!("AudioParam has no {method}.")),
        }
        Ok(0.0)
    }

    // A node's plain setting (type, loop, channelCount ...) as text.
    fn get(&self, id: i32, key: &str) -> Answered<String> {
        let node = self.node(id)?;
        let audio = node.audio();
        Ok(match (node, key) {
            (Node::Oscillator(n), "type") => setting_name(OSCILLATOR_TYPES, n.type_()),
            (Node::Filter(n), "type") => setting_name(FILTER_TYPES, n.type_()),
            (Node::Source(n), "loop") => n.loop_().to_string(),
            (Node::Source(n), "loopStart") => n.loop_start().to_string(),
            (Node::Source(n), "loopEnd") => n.loop_end().to_string(),
            (Node::Convolver(n), "normalize") => n.normalize().to_string(),
            (Node::Shaper(n), "oversample") => setting_name(OVERSAMPLES, n.oversample()),
            (Node::Compressor(n), "reduction") => n.reduction().to_string(),
            (_, "channelCount") => audio.channel_count().to_string(),
            (_, "channelCountMode") => setting_name(COUNT_MODES, audio.channel_count_mode()),
            (_, "channelInterpretation") => setting_name(INTERPRETATIONS, audio.channel_interpretation()),
            (_, "numberOfInputs") => audio.number_of_inputs().to_string(),
            (_, "numberOfOutputs") => audio.number_of_outputs().to_string(),
            _ => return Err(format!("This node has no setting \"{key}\".")),
        })
    }

    fn set(&mut self, id: i32, key: &str, value: &str) -> Answered<()> {
        let number = js_number(value);
        match (self.node_mut(id)?, key) {
            (Node::Oscillator(n), "type") => n.set_type(setting(OSCILLATOR_TYPES, value)?),
            (Node::Filter(n), "type") => n.set_type(setting(FILTER_TYPES, value)?),
            (Node::Source(n), "loop") => n.set_loop(value == "true"),
            (Node::Source(n), "loopStart") => n.set_loop_start(number),
            (Node::Source(n), "loopEnd") => n.set_loop_end(number),
            (Node::Convolver(n), "normalize") => n.set_normalize(value == "true"),
            (Node::Shaper(n), "oversample") => n.set_oversample(setting(OVERSAMPLES, value)?),
            (n, "channelCount") => n.audio().set_channel_count(number as usize),
            (n, "channelCountMode") => n.audio().set_channel_count_mode(setting(COUNT_MODES, value)?),
            (n, "channelInterpretation") => n.audio().set_channel_interpretation(setting(INTERPRETATIONS, value)?),
            _ => return Err(format!("This node has no setting \"{key}\".")),
        }
        Ok(())
    }

    // start(when, offset, duration) of a source; a negative offset or duration means "not given".
    fn start(&mut self, id: i32, when: f64, offset: f64, duration: f64) -> Answered<()> {
        match self.node_mut(id)? {
            Node::Source(n) if duration >= 0.0 => n.start_at_with_offset_and_duration(when, offset.max(0.0), duration),
            Node::Source(n) if offset >= 0.0 => n.start_at_with_offset(when, offset),
            Node::Source(n) => n.start_at(when),
            Node::Oscillator(n) => n.start_at(when),
            Node::Constant(n) => n.start_at(when),
            _ => return Err("Only sources (oscillators, buffer sources, constant sources) can start.".into()),
        }
        Ok(())
    }

    fn stop(&mut self, id: i32, when: f64) -> Answered<()> {
        match self.node_mut(id)? {
            Node::Source(n) => n.stop_at(when),
            Node::Oscillator(n) => n.stop_at(when),
            Node::Constant(n) => n.stop_at(when),
            _ => return Err("Only sources (oscillators, buffer sources, constant sources) can stop.".into()),
        }
        Ok(())
    }

    fn connect(&self, from: i32, to: i32, output: usize, input: usize) -> Answered<()> {
        self.node(from)?.audio().connect_from_output_to_input(self.node(to)?.audio(), output, input);
        Ok(())
    }

    fn connect_param(&self, from: i32, to: i32, name: &str, output: usize) -> Answered<()> {
        self.node(from)?.audio().connect_from_output_to_input(self.param(to, name)?, output, 0);
        Ok(())
    }

    // Disconnect from everything (to < 0), from one node, or from one AudioParam of it.
    fn disconnect(&self, from: i32, to: i32, name: &str) -> Answered<()> {
        let node = self.node(from)?.audio();
        match (to, name) {
            (..0, _) => node.disconnect(),
            (_, "") => node.disconnect_dest(self.node(to)?.audio()),
            _ => node.disconnect_dest(self.param(to, name)?),
        }
        Ok(())
    }

    fn set_buffer(&mut self, id: i32, rate: f64, channels: Vec<Vec<f32>>) -> Answered<()> {
        let buffer = AudioBuffer::from(channels, rate as f32);
        match self.node_mut(id)? {
            Node::Source(n) => n.set_buffer(buffer),
            Node::Convolver(n) => n.set_buffer(buffer),
            _ => return Err("Only buffer sources and convolvers take a buffer.".into()),
        }
        Ok(())
    }

    fn set_wave(&mut self, id: i32, real: Vec<f64>, imag: Vec<f64>, disable_normalization: bool) -> Answered<()> {
        let to_f32 = |values: Vec<f64>| values.into_iter().map(|v| v as f32).collect();
        let wave = self.base.create_periodic_wave(PeriodicWaveOptions { real: Some(to_f32(real)), imag: Some(to_f32(imag)), disable_normalization });
        match self.node_mut(id)? {
            Node::Oscillator(n) => n.set_periodic_wave(wave),
            _ => return Err("Only oscillators take a periodic wave.".into()),
        }
        Ok(())
    }
}

thread_local! {
    // True while `guard` runs: a panic there is a script mistake, reported as a script error instead.
    static GUARDED: Cell<bool> = const { Cell::new(false) };
}

// Run Rust work for JavaScript: an error, or a panic (web-audio-api's way to say "InvalidStateError ..."),
// becomes a JavaScript exception the script can see.
fn guard<'js, T>(js: &Ctx<'js>, work: impl FnOnce() -> Answered<T>) -> rquickjs::Result<T> {
    // Once per program: the usual panic report, except for guarded work.
    static QUIET: Once = Once::new();
    QUIET.call_once(|| {
        let report = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if !GUARDED.get() {
                report(info);
            }
        }));
    });
    GUARDED.set(true);
    let result = std::panic::catch_unwind(AssertUnwindSafe(work));
    GUARDED.set(false);
    match result {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(message)) => Err(Exception::throw_message(js, &message)),
        Err(panic) => {
            let message = panic.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| panic.downcast_ref::<String>().cloned()).unwrap_or_else(|| "Web Audio failed.".into());
            Err(Exception::throw_message(js, &message))
        }
    }
}

// A Float32Array's numbers.
fn floats(array: &TypedArray<'_, f32>) -> Vec<f32> {
    // SAFETY: the slice is copied at once, before any JavaScript runs again.
    unsafe { array.as_slice().to_vec() }
}

// `__studio`: the functions the prelude's classes call.
fn studio_object<'js>(js: &Ctx<'js>, studio: &Rc<RefCell<Studio>>) -> rquickjs::Result<Object<'js>> {
    let object = Object::new(js.clone())?;
    object.set("rate", RATE)?;
    let s = studio.clone();
    object.set(
        "create",
        Function::new(js.clone(), move |js: Ctx<'_>, kind: String, count: f64, feedforward: Vec<f64>, feedback: Vec<f64>| {
            guard(&js, || s.borrow_mut().create(&kind, count, feedforward, feedback))
        })?,
    )?;
    let s = studio.clone();
    object.set(
        "param",
        Function::new(js.clone(), move |js: Ctx<'_>, id: i32, name: String, method: String, a: f64, b: f64, c: f64| {
            guard(&js, || s.borrow().param_call(id, &name, &method, a, b, c))
        })?,
    )?;
    let s = studio.clone();
    object.set(
        "curve",
        Function::new(js.clone(), move |js: Ctx<'_>, id: i32, name: String, values: TypedArray<'_, f32>, start: f64, duration: f64| {
            let values = floats(&values);
            guard(&js, || {
                s.borrow().param(id, &name)?.set_value_curve_at_time(&values, start, duration);
                Ok(())
            })
        })?,
    )?;
    let s = studio.clone();
    object.set("get", Function::new(js.clone(), move |js: Ctx<'_>, id: i32, key: String| guard(&js, || s.borrow().get(id, &key)))?)?;
    let s = studio.clone();
    object.set("set", Function::new(js.clone(), move |js: Ctx<'_>, id: i32, key: String, value: String| guard(&js, || s.borrow_mut().set(id, &key, &value)))?)?;
    let s = studio.clone();
    object.set(
        "start",
        Function::new(js.clone(), move |js: Ctx<'_>, id: i32, when: f64, offset: f64, duration: f64| guard(&js, || s.borrow_mut().start(id, when, offset, duration)))?,
    )?;
    let s = studio.clone();
    object.set("stop", Function::new(js.clone(), move |js: Ctx<'_>, id: i32, when: f64| guard(&js, || s.borrow_mut().stop(id, when)))?)?;
    let s = studio.clone();
    object.set(
        "connect",
        Function::new(js.clone(), move |js: Ctx<'_>, from: i32, to: i32, output: f64, input: f64| {
            guard(&js, || s.borrow().connect(from, to, output as usize, input as usize))
        })?,
    )?;
    let s = studio.clone();
    object.set(
        "connectParam",
        Function::new(js.clone(), move |js: Ctx<'_>, from: i32, to: i32, name: String, output: f64| guard(&js, || s.borrow().connect_param(from, to, &name, output as usize)))?,
    )?;
    let s = studio.clone();
    object.set("disconnect", Function::new(js.clone(), move |js: Ctx<'_>, from: i32, to: i32, name: String| guard(&js, || s.borrow().disconnect(from, to, &name)))?)?;
    let s = studio.clone();
    object.set(
        "buffer",
        Function::new(js.clone(), move |js: Ctx<'_>, id: i32, rate: f64, channels: Rest<TypedArray<'_, f32>>| {
            let channels = channels.0.iter().map(floats).collect();
            guard(&js, || s.borrow_mut().set_buffer(id, rate, channels))
        })?,
    )?;
    let s = studio.clone();
    object.set(
        "shape",
        Function::new(js.clone(), move |js: Ctx<'_>, id: i32, curve: TypedArray<'_, f32>| {
            let curve = floats(&curve);
            guard(&js, || match s.borrow_mut().node_mut(id)? {
                Node::Shaper(n) => {
                    n.set_curve(curve);
                    Ok(())
                }
                _ => Err("Only wave shapers take a curve.".into()),
            })
        })?,
    )?;
    let s = studio.clone();
    object.set(
        "wave",
        Function::new(js.clone(), move |js: Ctx<'_>, id: i32, real: Vec<f64>, imag: Vec<f64>, disable: bool| guard(&js, || s.borrow_mut().set_wave(id, real, imag, disable)))?,
    )?;
    object.set(
        "noise",
        Function::new(js.clone(), |js: Ctx<'js>, seconds: f64, color: String| -> rquickjs::Result<Vec<TypedArray<'js, f32>>> {
            noise_channels(seconds, &color).into_iter().map(|channel| TypedArray::new(js.clone(), channel)).collect()
        })?,
    )?;
    // console.log goes to stderr (stdout is joEdit's JSON answer).
    object.set("log", Function::new(js.clone(), |text: String| eprintln!("{text}"))?)?;
    Ok(object)
}

// A JavaScript error as a readable message (with where it happened in the script).
fn script_error(js: &Ctx<'_>, error: rquickjs::Error) -> Error {
    if !matches!(error, rquickjs::Error::Exception) {
        return anyhow!("{error}");
    }
    let caught = js.catch();
    match caught.as_exception() {
        Some(exception) => {
            let message = exception.message().unwrap_or_default();
            // Only the script's own lines (not those of joEdit's Web Audio classes).
            let stack = exception.stack().unwrap_or_default();
            let stack: Vec<&str> = stack.lines().filter(|line| !line.contains("eval_script")).collect();
            anyhow!("{}", format!("{message}\n{}", stack.join("\n")).trim())
        }
        None => anyhow!("The script threw {}", caught.as_string().and_then(|s| s.to_string().ok()).unwrap_or_else(|| format!("{caught:?}"))),
    }
}

// Lets a design script import its own helper files, as it could in Node: import { kick } from "./drums.js".
struct ScriptFiles;

impl rquickjs::loader::Resolver for ScriptFiles {
    fn resolve<'js>(&mut self, _js: &Ctx<'js>, base: &str, name: &str, _attributes: Option<rquickjs::loader::ImportAttributes<'js>>) -> rquickjs::Result<String> {
        if !name.starts_with('.') && !Path::new(name).is_absolute() {
            return Err(rquickjs::Error::new_resolving(base, name)); // no packages here, only files
        }
        // Relative to the importing file (components() drops the "." parts).
        let path = Path::new(base).parent().unwrap_or(Path::new("")).join(name);
        Ok(path_string(path.components().collect::<std::path::PathBuf>()))
    }
}

impl rquickjs::loader::Loader for ScriptFiles {
    fn load<'js>(&mut self, js: &Ctx<'js>, path: &str, _attributes: Option<rquickjs::loader::ImportAttributes<'js>>) -> rquickjs::Result<Module<'js>> {
        let source = fs::read_to_string(path).map_err(|_| rquickjs::Error::new_loading(path))?;
        Module::declare(js.clone(), path, source.trim_start_matches('\u{feff}'))
    }
}

// Run a design script's default export with { ctx, duration, noise } in QuickJS, building the graph on `ctx`.
fn run_design_script(ctx: &OfflineAudioContext, script: &str, source: &str, duration: f64) -> Result<()> {
    let runtime = rquickjs::Runtime::new()?;
    runtime.set_loader(ScriptFiles, ScriptFiles);
    let context = rquickjs::Context::full(&runtime)?;
    let studio = Rc::new(RefCell::new(Studio { base: ctx.base().clone(), nodes: vec![Node::Destination(ctx.destination())] }));
    let name = path_string(std::path::absolute(script)?);
    context.with(|js| -> Result<()> {
        let fail = |error| script_error(&js, error);
        js.globals().set("__studio", studio_object(&js, &studio).map_err(fail)?).map_err(fail)?;
        js.eval::<(), _>(DESIGN_PRELUDE).map_err(fail)?;
        let (module, loaded) = Module::declare(js.clone(), name, source).and_then(|module| module.eval()).map_err(fail)?;
        loaded.finish::<()>().map_err(fail)?;
        let make: rquickjs::Value = module.get("default").map_err(fail)?;
        if !make.is_function() {
            bail!("The script must export a function: export default ({{ ctx, duration, noise }}) => {{ ... connect to ctx.destination ... }}");
        }
        let run: Function = js.globals().get("__design").map_err(fail)?;
        let length = ((duration * f64::from(RATE)).ceil()).max(1.0);
        let done: Promise = run.call((make, duration, length)).map_err(fail)?;
        done.finish::<()>().map_err(fail)
    })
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

// One voice on the timeline, for finding when people speak.
struct Voice<'a> {
    data: &'a Channels,
    at: f64,
    volume: f64,
}

// When people speak, from the voices' loudness every 50 ms: [start, end] in seconds.
// Pauses shorter than 1.2 s count as speech, so the music does not pump up and down between sentences.
fn speech_times(voices: &[Voice], length: f64) -> Vec<[f64; 2]> {
    const STEP: f64 = 0.05;
    let bins = (length / STEP).ceil() as usize + 1;
    let (mut energy, mut counts) = (vec![0.0f64; bins], vec![0.0f64; bins]);
    for voice in voices {
        let (left, right) = (&voice.data[0], &voice.data[1]);
        for i in (0..left.len()).step_by(4) {
            let bin = ((voice.at + i as f64 / f64::from(RATE)) / STEP).floor();
            if bin >= bins as f64 {
                break;
            }
            if bin < 0.0 {
                continue;
            }
            let v = f64::from(left[i] + right[i]) / 2.0 * voice.volume;
            energy[bin as usize] += v * v;
            counts[bin as usize] += 1.0;
        }
    }
    let mut times: Vec<[f64; 2]> = Vec::new();
    for bin in 0..bins {
        // About -34 dB: quiet room tone stays under it, speech goes over it.
        if counts[bin] == 0.0 || (energy[bin] / counts[bin]).sqrt() < 0.02 {
            continue;
        }
        let start = bin as f64 * STEP;
        match times.last_mut() {
            Some(last) if start - last[1] < 1.2 => last[1] = start + STEP,
            _ => times.push([start, start + STEP]),
        }
    }
    times.retain(|[start, end]| end - start >= 0.1);
    times
}

/// Mix sounds on a timeline with Web Audio. Music clips dip smoothly a moment before people speak
/// and come back after (look-ahead ducking), by `duck` dB. length: the mix's length (default: until the last sound ends).
pub fn mix_clips(clips: &[Clip], output: &str, options: &MixOptions) -> Result<Mixed> {
    if clips.is_empty() {
        bail!("Nothing to mix.");
    }
    let decoded = clips.iter().map(|clip| decode(&clip.file, clip.from.unwrap_or(0.0), clip.to)).collect::<Result<Vec<_>>>()?;
    let seconds = |n: usize| decoded[n][0].len() as f64 / f64::from(RATE);
    let length = options.length.unwrap_or_else(|| clips.iter().enumerate().map(|(n, clip)| clip.at.unwrap_or(0.0) + seconds(n)).fold(f64::NEG_INFINITY, f64::max));
    let voices: Vec<Voice> = clips
        .iter()
        .enumerate()
        .filter(|(_, clip)| clip.role.as_deref().unwrap_or("voice") == "voice")
        .map(|(n, clip)| Voice { data: &decoded[n], at: clip.at.unwrap_or(0.0), volume: clip.volume.unwrap_or(1.0) })
        .collect();
    let speech = speech_times(&voices, length);
    let low = 10f64.powf(-options.duck.unwrap_or(12.0) / 20.0) as f32;

    let mut channels = render_audio(length, |ctx| {
        // The music bus: everything with role "music" goes through one volume that the speech times move.
        let music = ctx.create_gain();
        music.gain().set_value_at_time(1.0, 0.0);
        for [start, end] in &speech {
            music.gain().set_value_at_time(1.0, (start - 0.35).max(0.0));
            music.gain().linear_ramp_to_value_at_time(low, (start - 0.05).max(0.0));
            music.gain().set_value_at_time(low, end + 0.15);
            music.gain().linear_ramp_to_value_at_time(1.0, end + 0.75);
        }
        music.connect(&ctx.destination());

        for (n, clip) in clips.iter().enumerate() {
            let at = clip.at.unwrap_or(0.0);
            let repeat = clip.repeat.unwrap_or(false);
            let plays = if repeat { length - at } else { seconds(n).min(length - at) };
            if plays <= 0.0 {
                continue;
            }
            let mut source = ctx.create_buffer_source();
            source.set_buffer(audio_buffer(ctx, &decoded[n]));
            source.set_loop(repeat);
            // Volume with fades in and out.
            let volume = clip.volume.unwrap_or(1.0) as f32;
            let (fade_in, fade_out) = (clip.fade_in.unwrap_or(0.0), clip.fade_out.unwrap_or(0.0));
            let gain = ctx.create_gain();
            gain.gain().set_value_at_time(if fade_in != 0.0 { 0.0 } else { volume }, at);
            if fade_in != 0.0 {
                gain.gain().linear_ramp_to_value_at_time(volume, at + fade_in);
            }
            if fade_out != 0.0 {
                gain.gain().set_value_at_time(volume, at.max(at + plays - fade_out));
                gain.gain().linear_ramp_to_value_at_time(0.0, at + plays);
            }
            let panner = ctx.create_stereo_panner(); // used only when the clip has a pan
            let mut last = source.connect(&gain);
            if let Some(pan) = clip.pan.filter(|pan| *pan != 0.0) {
                panner.pan().set_value(pan as f32);
                last = last.connect(&panner);
            }
            let destination = ctx.destination();
            let target: &dyn AudioNode = if clip.role.as_deref() == Some("music") { &music } else { &destination };
            last.connect(target);
            if let Some(name) = &clip.reverb {
                let mut room = ctx.create_convolver();
                room.set_buffer(room_echo(ctx, name)?);
                let wet = ctx.create_gain();
                wet.gain().set_value(0.3);
                last.connect(&room).connect(&wet).connect(target);
            }
            source.start_at(at);
            source.stop_at(at + plays);
        }
        Ok(())
    })?;
    // Many loud sounds together can go over the top: bring the whole mix down just enough.
    let loudest = channels.iter().flatten().fold(0.0f32, |most, v| most.max(v.abs()));
    if loudest > 0.97 {
        set_peak(&mut channels, 0.97);
    }
    save_sound(&channels, output)?;
    Ok(Mixed { length: round(length), speech: speech.iter().map(|[s, e]| [round(*s), round(*e)]).collect() })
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
    if end <= start {
        bail!("--end must be bigger than --start.");
    }
    ffmpeg(&strings!["-i", input, "-ss", start, "-to", end, output])
}

/// Change the loudness: 2 = twice as loud, 0.5 = half as loud.
pub fn volume(input: &str, output: &str, factor: f64) -> Result<()> {
    if factor < 0.0 {
        bail!("--factor must be 0 or more.");
    }
    ffmpeg(&strings!["-i", input, "-filter:a", format!("volume={factor}"), output])
}

/// Fade in at the start and/or fade out at the end (in seconds).
pub fn fade(input: &str, output: &str, fade_in: f64, fade_out: f64) -> Result<()> {
    if fade_in == 0.0 && fade_out == 0.0 {
        bail!("Give --in, --out, or both.");
    }
    let mut filters = Vec::new();
    if fade_in != 0.0 {
        filters.push(format!("afade=t=in:st=0:d={fade_in}"));
    }
    if fade_out != 0.0 {
        let start = (info(input)?.duration - fade_out).max(0.0);
        filters.push(format!("afade=t=out:st={start}:d={fade_out}"));
    }
    ffmpeg(&strings!["-i", input, "-filter:a", filters.join(","), output])
}

/// Faster or slower, keeping the pitch. 2 = twice as fast, 0.5 = half speed.
pub fn speed(input: &str, output: &str, factor: f64) -> Result<()> {
    if !(0.5..=100.0).contains(&factor) {
        bail!("--factor must be between 0.5 and 100.");
    }
    ffmpeg(&strings!["-i", input, "-filter:a", format!("atempo={factor}"), output])
}

/// Higher or lower by semitones, keeping the length. 12 semitones = one octave up, -12 = one octave down.
pub fn pitch(input: &str, output: &str, semitones: f64) -> Result<()> {
    if !(-12.0..=12.0).contains(&semitones) {
        bail!("--semitones must be between -12 and 12.");
    }
    let rate = f64::from(info(input)?.sample_rate);
    let ratio = 2f64.powf(semitones / 12.0);
    // Play faster/slower (changes pitch and length), then fix the length back with atempo.
    let filter = format!("asetrate={},aresample={rate},atempo={}", js_round(rate * ratio), 1.0 / ratio);
    ffmpeg(&strings!["-i", input, "-filter:a", filter, output])
}

/// Play backwards.
pub fn reverse(input: &str, output: &str) -> Result<()> {
    ffmpeg(&["-i", input, "-filter:a", "areverse", output])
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

/// Repeat the sound `times` times in a row.
pub fn repeat(input: &str, output: &str, times: f64) -> Result<()> {
    if times < 1.0 || times.fract() != 0.0 {
        bail!("--times must be a whole number, 1 or more.");
    }
    ffmpeg(&strings!["-stream_loop", times - 1.0, "-i", input, output])
}

/// Play sounds one after another.
pub fn concat(inputs: &[String], output: &str) -> Result<()> {
    if inputs.len() < 2 {
        bail!("Give at least 2 inputs.");
    }
    for input in inputs {
        require_file(input)?;
    }
    // Give every input the same sample rate and channels so they can be joined.
    let mut parts: Vec<String> = (0..inputs.len()).map(|n| format!("[{n}:a]aresample=44100,aformat=channel_layouts=stereo[a{n}]")).collect();
    let labels: String = (0..inputs.len()).map(|n| format!("[a{n}]")).collect();
    parts.push(format!("{labels}concat=n={}:v=0:a=1[out]", inputs.len()));
    let mut args: Vec<String> = inputs.iter().flat_map(|file| strings!["-i", file]).collect();
    args.extend(strings!["-filter_complex", parts.join(";"), "-map", "[out]", output]);
    ffmpeg(&args)
}

/// Play sounds at the same time (e.g. voice over music). Lasts as long as the longest input.
pub fn mix(inputs: &[String], output: &str) -> Result<Mixed> {
    if inputs.len() < 2 {
        bail!("Give at least 2 inputs.");
    }
    let clips: Vec<Clip> = inputs.iter().map(|file| Clip { file: file.clone(), role: Some("effect".into()), ..Clip::default() }).collect();
    mix_clips(&clips, output, &MixOptions::default())
}

/// A simple beep/tone. frequency in Hz (440 = note A), duration in seconds.
pub fn tone(output: &str, frequency: f64, duration: f64) -> Result<()> {
    if duration <= 0.0 {
        bail!("--duration must be more than 0.");
    }
    ffmpeg(&strings!["-f", "lavfi", "-i", format!("sine=frequency={frequency}:duration={duration}"), output])
}

// ---------- Sound effects (made from scratch, no downloads) ----------

/// The sound effects joEdit makes from scratch (each has a good default duration).
pub const SFX_TYPES: &[&str] = &["whoosh", "swoosh", "hit", "boom", "riser", "pop", "click", "typewriter", "ding", "glitch"];

// An effect's ffmpeg graph of sound generators and filters that ends in [out], for a duration.
type SfxGraph = fn(f64) -> String;

// Each effect: its default duration and its graph (d is the duration).
fn sfx_effect(kind: &str) -> Option<(f64, SfxGraph)> {
    Some(match kind {
        "whoosh" => (1.0, |d| format!("anoisesrc=d={d}:c=pink:a=0.7,bandpass=f=900:width_type=q:w=0.8,volume='sin(PI*t/{d})^2':eval=frame,aecho=0.6:0.5:40:0.3[out]")),
        "swoosh" => (0.45, |d| format!("anoisesrc=d={d}:c=white:a=0.6,highpass=f=2000,bandpass=f=4000:width_type=q:w=1,volume='sin(PI*t/{d})^3':eval=frame[out]")),
        "hit" => (0.6, |d| {
            format!(
                "aevalsrc='0.9*sin(2*PI*(55+140*exp(-t*25))*t)*exp(-t*7)':d={d}[a];\
                 anoisesrc=d=0.15:c=brown:a=0.8,lowpass=f=3000,afade=t=out:d=0.15[b];\
                 [a][b]amix=inputs=2:normalize=0:duration=longest[out]"
            )
        }),
        "boom" => (2.0, |d| {
            format!(
                "aevalsrc='0.9*sin(2*PI*(35+50*exp(-t*6))*t)*exp(-t*2)':d={d}[a];\
                 anoisesrc=d={d}:c=brown:a=0.5,lowpass=f=400,volume='exp(-t*3)':eval=frame[b];\
                 [a][b]amix=inputs=2:normalize=0,aecho=0.8:0.7:60|120:0.4|0.25[out]"
            )
        }),
        "riser" => (3.0, |d| {
            format!(
                "aevalsrc='0.5*sin(2*PI*(150*t+{}*t*t))*(t/{d})':d={d}[a];\
                 anoisesrc=d={d}:c=white:a=0.3,highpass=f=1500,volume='(t/{d})^2':eval=frame[b];\
                 [a][b]amix=inputs=2:normalize=0[out]",
                round_to(400.0 / d, 3)
            )
        }),
        "pop" => (0.15, |d| format!("aevalsrc='0.8*sin(2*PI*(350+900*exp(-t*45))*t)*exp(-t*30)':d={d}[out]")),
        "click" => (0.05, |d| format!("aevalsrc='(random(0)*2-1)*exp(-t*250)':d={d},highpass=f=1500[out]")),
        // A key strike every 0.11 s: a noise tick plus a low thump.
        "typewriter" => (1.5, |d| format!("aevalsrc='(random(0)*2-1)*exp(-mod(t,0.11)*220)*0.7+0.4*sin(2*PI*180*t)*exp(-mod(t,0.11)*60)':d={d},highpass=f=300[out]")),
        // A bell: a note and two overtones that fade at different speeds.
        "ding" => (1.5, |d| format!("aevalsrc='0.5*sin(2*PI*1318*t)*exp(-t*2.5)+0.25*sin(2*PI*2637*t)*exp(-t*4)+0.15*sin(2*PI*3955*t)*exp(-t*7)':d={d}[out]")),
        // Square-wave bursts that jump between pitches, then crushed to a low bit depth.
        "glitch" => (0.6, |d| {
            format!("aevalsrc='0.3*sgn(sin(2*PI*(110+440*floor(mod(t*23,4)))*t))*lt(mod(t,0.075),0.04)*(1-0.7*t/{d})':d={d},acrusher=bits=6:mix=0.6,lowpass=f=6000[out]")
        }),
        _ => return None,
    })
}

/// Make a sound effect (duration None = the type's own). Answers { type, duration }.
pub fn sfx(output: &str, kind: &str, duration: Option<f64>) -> Result<Answer> {
    let Some((default, graph)) = sfx_effect(kind) else { bail!("Unknown sound effect \"{kind}\". Types: {}", SFX_TYPES.join(", ")) };
    let length = duration.unwrap_or(default);
    if length <= 0.0 {
        bail!("--duration must be more than 0.");
    }
    with_temp_dir(|folder| {
        let raw = file_in(folder, "raw.wav");
        ffmpeg(&strings!["-filter_complex", graph(length), "-map", "[out]", "-ar", "44100", "-ac", "2", "-t", length, raw])?;
        // Make every effect equally loud: its loudest moment lands at -3 dB.
        let log = analyze(&raw, "audio", "volumedetect")?;
        let peak = regex::Regex::new(r"max_volume: (-?[\d.]+) dB")?.captures(&log).map_or(0.0, |found| js_number(&found[1]));
        ffmpeg(&strings!["-i", raw, "-filter:a", format!("volume={}dB", round(-3.0 - peak)), output])
    })?;
    answer(json!({ "type": kind, "duration": length }))
}

// ---------- Mixing helpers ----------

/// Mix music under a voice and turn the music down whenever the voice speaks ("ducking").
/// The music starts dipping just before each sentence and stays down through short pauses.
/// amount: how many dB the music goes down (6 = a little, 20 = a lot).
pub fn duck(music: &str, voice: &str, output: &str, amount: f64) -> Result<Mixed> {
    let clips = [Clip { file: music.into(), role: Some("music".into()), ..Clip::default() }, Clip { file: voice.into(), role: Some("voice".into()), ..Clip::default() }];
    mix_clips(&clips, output, &MixOptions { duck: Some(amount), length: None })
}

/// Mix a timeline from a JSON file: [{ "file": "music.mp3", "role": "music", "loop": true }, { "file": "voice.wav", "at": 1.5 }, ...]
/// Paths are relative to the JSON file.
pub fn timeline(json: &str, output: &str, options: &MixOptions) -> Result<Mixed> {
    let clips = read_json(json)?;
    if !clips.is_array() {
        bail!("The timeline must be a JSON list of clips: [{{ \"file\": \"a.wav\", \"at\": 0 }}, ...]");
    }
    let clips: Vec<Clip> = serde_json::from_value(clips).map_err(|error| anyhow!("{json}: {error}"))?;
    let folder = std::path::absolute(json)?.parent().map(Path::to_path_buf).unwrap_or_default();
    let clips: Vec<Clip> = clips.into_iter().map(|clip| Clip { file: path_string(folder.join(&clip.file)), ..clip }).collect();
    mix_clips(&clips, output, options)
}

/// Reduce steady background noise (hiss, hum, fan). amount: 1 (gentle) to 40 (strong), in dB.
/// A video input keeps its picture. Answers { noiseFloor }.
pub fn denoise(input: &str, output: &str, amount: f64) -> Result<Answer> {
    // The quietest 50 ms of the file (the gaps between words) tells how loud the noise is.
    let log = analyze(input, "audio", "aformat=channel_layouts=mono,astats=length=0.05")?;
    let quietest = regex::Regex::new(r"RMS (?:through|trough) dB: (-?[\d.]+)")?.captures(&log).map_or(-50.0, |found| js_number(&found[1]));
    let noise_floor = round_to(quietest.clamp(-80.0, -20.0), 1);
    ffmpeg(&strings!["-i", input, "-af", format!("afftdn=nr={amount}:nf={noise_floor}:tn=1"), "-c:v", "copy", output])?;
    answer(json!({ "noiseFloor": noise_floor }))
}

/// Turn bass and treble up or down, in dB (e.g. bass 4, treble -2). A video input keeps its picture.
pub fn eq(input: &str, output: &str, bass: f64, treble: f64) -> Result<()> {
    if bass == 0.0 && treble == 0.0 {
        bail!("Give --bass, --treble, or both (in dB, e.g. 4 or -3).");
    }
    ffmpeg(&strings!["-i", input, "-af", format!("bass=g={bass},treble=g={treble}"), "-c:v", "copy", output])
}

/// Change format based on the output file extension (e.g. .wav → .mp3).
pub fn convert(input: &str, output: &str) -> Result<()> {
    ffmpeg(&["-i", input, output])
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
