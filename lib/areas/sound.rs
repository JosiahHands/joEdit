//! Sound editing: trim, volume, fades, speed, pitch, normalize, mix, effects, sound design and sound effects.
//! Most edits run joEdit's FFmpeg 8 (the ffmpeg add-on); mixing, rooms, voice styles and sound design run on Web Audio
//! (the `web-audio-api` crate, OfflineAudioContext). Sound design scripts are agent-written JavaScript run in QuickJS.

use crate::core::shared::*;
use rquickjs::function::Rest;
use rustfft::{FftPlanner, num_complex::Complex};
use rquickjs::{Ctx, Exception, Function, Module, Object, Promise, TypedArray};
use std::cell::{Cell, RefCell};
use std::fs;
use std::panic::AssertUnwindSafe;
use std::path::Path;
use std::rc::Rc;
use std::sync::Once;
use web_audio_api::context::{BaseAudioContext, ConcreteBaseAudioContext, OfflineAudioContext};
use web_audio_api::node::{
    AnalyserNode, AudioBufferSourceNode, AudioDestinationNode, AudioNode, AudioScheduledSourceNode, BiquadFilterNode, BiquadFilterOptions, BiquadFilterType,
    ChannelCountMode, ChannelInterpretation, ChannelMergerNode, ChannelSplitterNode, ConstantSourceNode, ConvolverNode, DelayNode, DistanceModelType,
    DynamicsCompressorNode, GainNode, IIRFilterNode, OscillatorNode, OscillatorType, OverSampleType, PannerNode, PanningModelType, StereoPannerNode, WaveShaperNode,
};
use web_audio_api::{AudioBuffer, AudioListener, AudioParam, AutomationRate, PeriodicWaveOptions};

// ---------- Sound as numbers ----------
// Web Audio works on channels of numbers between -1 and 1. joEdit always uses stereo at 48000 per second.

/// Samples per second joEdit works at.
pub const RATE: u32 = 48000;

/// Sound as numbers: one Vec per channel ([left, right]), each sample between -1 and 1.
pub type Channels = Vec<Vec<f32>>;

/// FFmpeg filters that make any sound stereo the way a browser plays it: mono at full level in both channels (FFmpeg's
/// own `-ac 2` puts it 3 dB lower in each), stereo as it is, more channels mixed down by FFmpeg as usual.
pub const STEREO: &str = "aformat=channel_layouts=mono|stereo,pan=stereo|FL=FL+FC|FR=FR+FC";

/// Decode any sound (or a video's sound) into [left, right] (a mono sound in both at full level), from `from` to `to` seconds (None = the end).
pub fn decode(input: &str, from: f64, to: Option<f64>) -> Result<Channels> {
    let length = info(input)?.duration; // a clear message when the file has no sound (a picture, a silent video)
    let mut args = strings!["-hide_banner", "-loglevel", "error"];
    if from != 0.0 {
        args.extend(strings!["-ss", from]);
    }
    args.extend(strings!["-i", input]);
    if let Some(to) = to {
        args.extend(strings!["-t", (to - from).max(0.01)]);
    }
    args.extend(strings!["-vn", "-af", STEREO, "-ar", RATE, "-f", "f32le", "-"]);
    // Read as it comes (not all bytes first), so a long sound is in memory once, not twice.
    // Started with spawn_safely and messages in a file, so no other program can hold this pipe open.
    let (messages, stderr) = Messages::new()?;
    let mut command = std::process::Command::new(FFMPEG.as_str());
    command.args(&args).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(stderr);
    let mut child = spawn_safely(&mut command)?;
    // Room for the whole sound up front (growing a long one would briefly need twice the memory).
    let expected = ((to.unwrap_or(length).min(length) - from).max(0.0) * f64::from(RATE)) as usize + RATE as usize;
    let (mut left, mut right) = (Vec::with_capacity(expected), Vec::with_capacity(expected));
    if let Some(mut stdout) = child.stdout.take() {
        let mut block = vec![0u8; 1 << 16];
        let mut carry: Vec<u8> = Vec::new();
        loop {
            let count = std::io::Read::read(&mut stdout, &mut block)?;
            if count == 0 {
                break;
            }
            carry.extend_from_slice(&block[..count]);
            // left, right, left, right ... (4 bytes each)
            let whole = carry.len() / 8 * 8;
            for frame in carry[..whole].chunks_exact(8) {
                left.push(f32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]]));
                right.push(f32::from_le_bytes([frame[4], frame[5], frame[6], frame[7]]));
            }
            carry.drain(..whole);
        }
    }
    let status = child.wait()?;
    if !status.success() {
        bail!("ffmpeg failed: {}", messages.read().trim());
    }
    Ok(vec![left, right])
}

/// Write channels as a 32-bit float WAV file (no clipping before the final loudness step). rate: usually RATE.
/// Written a little at a time, so a long sound is not copied into memory again.
pub fn write_wav(output: &str, channels: &[Vec<f32>], rate: u32) -> Result<()> {
    let refs: Vec<&[f32]> = channels.iter().map(Vec::as_slice).collect();
    write_wav_slices(output, &refs, rate, false)
}

/// write_wav as 16-bit whole numbers (half the size; samples past -1..1 are clipped).
pub fn write_wav_16(output: &str, channels: &[Vec<f32>], rate: u32) -> Result<()> {
    let refs: Vec<&[f32]> = channels.iter().map(Vec::as_slice).collect();
    write_wav_slices(output, &refs, rate, true)
}

// write_wav for borrowed channels (a rendered Web Audio buffer), with hound. sixteen: 16-bit whole numbers, not 32-bit floats.
fn write_wav_slices(output: &str, channels: &[&[f32]], rate: u32, sixteen: bool) -> Result<()> {
    // hound panics on no channels or a 0 Hz rate, and keeps a frame's bytes in 16 bits and a second's in 32:
    // refuse what it cannot write before the file is made.
    let frame_bytes = channels.len() * 4;
    let fits = frame_bytes > 0 && frame_bytes <= usize::from(u16::MAX) && rate > 0 && (frame_bytes as u64) * u64::from(rate) <= u64::from(u32::MAX);
    if !fits {
        bail!("A WAV file needs 1 to 16383 channels and a sample rate above 0 Hz, not {} channels at {rate} Hz.", channels.len());
    }
    let (bits_per_sample, sample_format) = if sixteen { (16, hound::SampleFormat::Int) } else { (32, hound::SampleFormat::Float) };
    let mut wav = hound::WavWriter::create(output, hound::WavSpec { channels: channels.len() as u16, sample_rate: rate, bits_per_sample, sample_format })?;
    // Channels interleaved: left, right, left, right ...
    for i in 0..channels.first().map_or(0, |c| c.len()) {
        for channel in channels {
            let sample = channel.get(i).copied().unwrap_or(0.0);
            if sixteen {
                wav.write_sample((sample.clamp(-1.0, 1.0) * 32767.0).round() as i16)?;
            } else {
                wav.write_sample(sample)?;
            }
        }
    }
    wav.finalize()?;
    // hound marks one float channel "front left" (FFmpeg then mixes it 3 dB down and will not encode it as AAC):
    // mark it mono (front centre) in the channel mask, bytes 40-43 of its header.
    if channels.len() == 1 && !sixteen {
        use std::io::{Seek, Write};
        let mut file = fs::OpenOptions::new().write(true).open(output)?;
        file.seek(std::io::SeekFrom::Start(40))?;
        file.write_all(&4u32.to_le_bytes())?;
    }
    Ok(())
}

/// Save channels (at RATE) in any sound format (by the output's extension).
pub fn save_sound(channels: &[Vec<f32>], output: &str) -> Result<()> {
    let refs: Vec<&[f32]> = channels.iter().map(Vec::as_slice).collect();
    save_slices(&refs, output)
}

// save_sound for borrowed channels.
fn save_slices(channels: &[&[f32]], output: &str) -> Result<()> {
    with_temp_dir(|folder| {
        let raw = file_in(folder, "sound.wav");
        write_wav_slices(&raw, channels, RATE, false)?;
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
    let rendered = render_buffer(seconds, build)?;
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

/// How strong each octave band is, in dB compared with the whole sound (one number per BAND_CENTERS entry).
/// 0 dB = all of it; -20 dB = a hundredth. Looks at up to 400 blocks spread over the sound. rate: usually RATE.
pub fn band_levels(mono: &[f32], rate: u32) -> Result<Vec<f64>> {
    const SIZE: usize = 8192;
    if mono.len() < SIZE {
        bail!("The sound is too short to measure (needs a quarter of a second or more).");
    }
    let mut power = vec![0.0; SIZE / 2];
    let step = SIZE.max((mono.len() - SIZE) / 400);
    let fft = FftPlanner::new().plan_fft_forward(SIZE);
    let mut block = vec![Complex::default(); SIZE];
    let mut start = 0;
    while start + SIZE <= mono.len() {
        for (i, value) in block.iter_mut().enumerate() {
            // Soft edges (Hann window).
            *value = Complex::from(f64::from(mono[start + i]) * (0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / (SIZE - 1) as f64).cos()));
        }
        fft.process(&mut block);
        for (sum, value) in power.iter_mut().zip(&block) {
            *sum += value.norm_sqr();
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
    edit_sound(input, output, &[], &format!("{},alimiter=limit=0.95:latency=1", filter.join(",")), true, &[])?;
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
    let probed = probe(input)?;
    let picture = probed.streams.iter().find(|s| s.codec_type == "video" && s.disposition.attached_pic == 0).filter(|_| !has_extension(output, SOUND_FILES));
    let has_picture = picture.is_some();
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
    // A video keeps its length, so the echo is cut at its end: a short fade there, not a hard stop.
    if has_picture && reverb.is_some() {
        let fade = (0.3 * f64::from(RATE)) as usize;
        for channel in &mut result {
            let length = channel.len();
            for (k, v) in channel[length.saturating_sub(fade)..].iter_mut().enumerate() {
                *v *= 1.0 - k as f32 / fade as f32;
            }
        }
    }
    match picture {
        None => save_sound(&result, output)?,
        Some(picture) => with_temp_dir(|folder| {
            let sound = file_in(folder, "sound.wav");
            write_wav(&sound, &result, RATE)?;
            let mut args = strings!["-i", input, "-i", sound, "-map", "0:v:0", "-map", "1:a:0"];
            args.extend(picture_args(picture, output, true));
            args.extend(sound_codec(output));
            args.extend(strings!["-shortest", output]);
            ffmpeg(&args)
        })?,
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
// web-audio-api nodes in Rust, which `__studio` reaches by number (see Studio below). Plus the bits of
// Node a sample-based script needs: node:fs, node:path, node:url, URL and import.meta.
const DESIGN_PRELUDE: &str = r##"
(() => {
  const studio = globalThis.__studio;
  delete globalThis.__studio;
  const RATE = studio.rate;
  const LISTENER = -2; // the number Rust knows ctx.listener's AudioParams by
  const num = (value) => (value === undefined ? 0 : Number(value));
  const invalidState = (message) => Object.assign(new Error(`InvalidStateError - ${message}`), { name: "InvalidStateError" });
  // Buffers are live, as in Node: their numbers go to Rust just before rendering, so changing a buffer's
  // channel data after giving it to a node (even after start) is what the render plays.
  const pending = new Set();

  class AudioParam {
    constructor(node, name) { this._node = node; this._name = name; }
    _call(method, a, b, c) { return studio.param(this._node, this._name, method, num(a), num(b), num(c)); }
    get value() { return this._call("value"); }
    set value(v) { this._call("set", v); }
    get defaultValue() { return this._call("defaultValue"); }
    get minValue() { return this._call("minValue"); }
    get maxValue() { return this._call("maxValue"); }
    get automationRate() { return studio.rate_of(this._node, this._name, ""); }
    set automationRate(v) { studio.rate_of(this._node, this._name, String(v)); }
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
  // A buffer around channels Rust made (noise, decoded samples).
  const bufferOf = (channels) => {
    const buffer = new AudioBuffer({ numberOfChannels: 0, length: 0, sampleRate: RATE });
    buffer._channels = channels;
    buffer.length = channels[0]?.length ?? 0;
    return buffer;
  };

  // The AudioParams of each kind of node.
  const PARAMS = {
    oscillator: ["frequency", "detune"], gain: ["gain"], biquad: ["frequency", "detune", "Q", "gain"],
    source: ["playbackRate", "detune"], constant: ["offset"], delay: ["delayTime"],
    compressor: ["threshold", "knee", "ratio", "attack", "release"], stereoPanner: ["pan"],
    panner: ["positionX", "positionY", "positionZ", "orientationX", "orientationY", "orientationZ"],
  };
  // True if an options object may set this key (a setter or a plain field, not a method).
  const settable = (object, key) => {
    for (let p = object; p; p = Object.getPrototypeOf(p)) {
      const d = Object.getOwnPropertyDescriptor(p, key);
      if (d) return Boolean(d.set || (d.writable && typeof d.value !== "function"));
    }
    return false;
  };
  // A plain setting kept in Rust (type, loop, fftSize ...), as a getter and setter on a class.
  const setting = (Class, key, kind = String) => Object.defineProperty(Class.prototype, key, {
    get() { const v = studio.get(this._id, key); return kind === Number ? Number(v) : kind === Boolean ? v === "true" : v; },
    set(v) { studio.set(this._id, key, String(kind === Boolean ? Boolean(v) : v)); },
    configurable: true,
  });

  class AudioNode {
    constructor(context, kind, options, count = 0, feedforward = [], feedback = []) {
      this.context = context;
      this._id = kind === "destination" ? 0 : studio.create(kind, count, feedforward, feedback);
      for (const name of PARAMS[kind] ?? []) this[name] = new AudioParam(this._id, name);
      for (const [key, value] of Object.entries(options ?? {})) {
        if (this[key] instanceof AudioParam) this[key].value = value;
        else if (key === "periodicWave") this.setPeriodicWave(value);
        else if (key === "disableNormalization") this.normalize = !value;
        else if (settable(this, key)) this[key] = value;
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
    // disconnect(), disconnect(output), disconnect(node or param), disconnect(node or param, output), disconnect(node, output, input)
    disconnect(destination, output, input) {
      const one = (n) => (n === undefined ? -1 : num(n));
      if (destination === undefined) studio.disconnect(this._id, -1, "", -1, -1);
      else if (typeof destination === "number") studio.disconnect(this._id, -1, "", num(destination), -1);
      else if (destination instanceof AudioParam) studio.disconnect(this._id, destination._node, destination._name, one(output), -1);
      else studio.disconnect(this._id, destination._id, "", one(output), one(input));
    }
    get numberOfInputs() { return Number(studio.get(this._id, "numberOfInputs")); }
    get numberOfOutputs() { return Number(studio.get(this._id, "numberOfOutputs")); }
    addEventListener() {}
    removeEventListener() {}
  }
  setting(AudioNode, "channelCount", Number);
  setting(AudioNode, "channelCountMode");
  setting(AudioNode, "channelInterpretation");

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
    setPeriodicWave(wave) { studio.wave(this._id, wave._real, wave._imag, wave._disable); }
  }
  setting(OscillatorNode, "type");

  class AudioBufferSourceNode extends AudioScheduledSourceNode {
    constructor(context, options) { super(context, "source", options); }
    get buffer() { return this._buffer ?? null; }
    set buffer(b) {
      // As in Node: a source takes one buffer for good (null does not count).
      if (b && this._buffer_set) throw invalidState("cannot assign buffer twice");
      if (b) this._buffer_set = true;
      this._buffer = b ?? null;
      pending.add(this);
    }
  }
  setting(AudioBufferSourceNode, "loop", Boolean);
  setting(AudioBufferSourceNode, "loopStart", Number);
  setting(AudioBufferSourceNode, "loopEnd", Number);

  class ConstantSourceNode extends AudioScheduledSourceNode {
    constructor(context, options) { super(context, "constant", options); }
  }

  class GainNode extends AudioNode {
    constructor(context, options) { super(context, "gain", options); }
  }

  class BiquadFilterNode extends AudioNode {
    constructor(context, options) { super(context, "biquad", options); }
  }
  setting(BiquadFilterNode, "type");

  class DelayNode extends AudioNode {
    constructor(context, options = {}) { super(context, "delay", options, options?.maxDelayTime ?? 1); }
  }

  class ConvolverNode extends AudioNode {
    constructor(context, options) { super(context, "convolver", options); }
    get buffer() { return this._buffer ?? null; }
    set buffer(b) { this._buffer = b ?? null; pending.add(this); }
  }
  setting(ConvolverNode, "normalize", Boolean);

  class WaveShaperNode extends AudioNode {
    constructor(context, options) { super(context, "shaper", options); }
    get curve() { return this._curve ?? null; }
    set curve(c) { this._curve = c ? Float32Array.from(c) : null; if (c) studio.shape(this._id, this._curve); }
  }
  setting(WaveShaperNode, "oversample");

  class DynamicsCompressorNode extends AudioNode {
    constructor(context, options) { super(context, "compressor", options); }
    get reduction() { return Number(studio.get(this._id, "reduction")); }
  }

  class StereoPannerNode extends AudioNode {
    constructor(context, options) { super(context, "stereoPanner", options); }
  }

  // 3D position of a sound, heard from ctx.listener.
  class PannerNode extends AudioNode {
    constructor(context, options) { super(context, "panner", options); }
    setPosition(x, y, z) { this.positionX.value = x; this.positionY.value = y; this.positionZ.value = z; }
    setOrientation(x, y, z) { this.orientationX.value = x; this.orientationY.value = y; this.orientationZ.value = z; }
  }
  setting(PannerNode, "panningModel");
  setting(PannerNode, "distanceModel");
  for (const key of ["refDistance", "maxDistance", "rolloffFactor", "coneInnerAngle", "coneOuterAngle", "coneOuterGain"]) setting(PannerNode, key, Number);

  class AudioListener {
    constructor() {
      for (const name of ["positionX", "positionY", "positionZ", "forwardX", "forwardY", "forwardZ", "upX", "upY", "upZ"]) this[name] = new AudioParam(LISTENER, name);
    }
    setPosition(x, y, z) { this.positionX.value = x; this.positionY.value = y; this.positionZ.value = z; }
    setOrientation(x, y, z, upX, upY, upZ) {
      this.forwardX.value = x; this.forwardY.value = y; this.forwardZ.value = z;
      this.upX.value = upX; this.upY.value = upY; this.upZ.value = upZ;
    }
  }

  // An analyser sees the sound while it plays; before rendering it sees silence.
  class AnalyserNode extends AudioNode {
    constructor(context, options) { super(context, "analyser", options); }
    get frequencyBinCount() { return Number(studio.get(this._id, "frequencyBinCount")); }
    getFloatFrequencyData(array) { array.set(studio.analyse(this._id, "floatFrequency").slice(0, array.length)); }
    getByteFrequencyData(array) { array.set(studio.analyse(this._id, "byteFrequency").slice(0, array.length)); }
    getFloatTimeDomainData(array) { array.set(studio.analyse(this._id, "floatTime").slice(0, array.length)); }
    getByteTimeDomainData(array) { array.set(studio.analyse(this._id, "byteTime").slice(0, array.length)); }
  }
  setting(AnalyserNode, "fftSize", Number);
  for (const key of ["minDecibels", "maxDecibels", "smoothingTimeConstant"]) setting(AnalyserNode, key, Number);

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

  const notOffline = (what) => () => { throw new Error(`${what} is not available in sound design (it needs live sound or runs script code while rendering). Use files with ctx.decodeAudioData, buffers you fill, and AudioParam automation.`); };

  class OfflineAudioContext {
    constructor(length, sampleRate) {
      this.length = length;
      this.sampleRate = sampleRate;
      this.numberOfChannels = 2;
      this.destination = new AudioDestinationNode(this);
      this.oncomplete = null;
    }
    get currentTime() { return 0; }
    get state() { return "suspended"; }
    get listener() { return (this._listener ??= new AudioListener()); }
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
    createPanner() { return new PannerNode(this); }
    createAnalyser() { return new AnalyserNode(this); }
    createChannelMerger(numberOfInputs = 6) { return new ChannelMergerNode(this, { numberOfInputs }); }
    createChannelSplitter(numberOfOutputs = 6) { return new ChannelSplitterNode(this, { numberOfOutputs }); }
    createIIRFilter(feedforward, feedback) { return new IIRFilterNode(this, { feedforward, feedback }); }
    createBuffer(numberOfChannels, length, sampleRate) { return new AudioBuffer({ numberOfChannels, length, sampleRate }); }
    createPeriodicWave(real, imag, options = {}) { return new PeriodicWave(this, { real, imag, ...options }); }
    // Any sound file's bytes (an ArrayBuffer, Buffer or typed array) → an AudioBuffer at the context's rate.
    decodeAudioData(data, success, failure) {
      try {
        const bytes = data instanceof ArrayBuffer ? new Uint8Array(data) : new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
        const buffer = bufferOf(studio.decode(bytes));
        success?.(buffer);
        return Promise.resolve(buffer);
      } catch (error) {
        failure?.(error);
        return Promise.reject(error);
      }
    }
    resume() { return Promise.resolve(); }
    suspend() { return Promise.reject(new Error("suspend is not available in sound design: joEdit renders the whole sound after your function returns.")); }
    startRendering() { return Promise.reject(new Error("joEdit renders the sound after your function returns: do not call startRendering.")); }
    addEventListener() {}
    removeEventListener() {}
  }
  for (const name of ["createScriptProcessor", "createMediaElementSource", "createMediaStreamSource", "createMediaStreamTrackSource", "createMediaStreamDestination"]) {
    OfflineAudioContext.prototype[name] = notOffline(name);
  }

  // ---------- Node built-ins: URL, node:url, node:path, node:fs ----------

  // URL as the url crate reads it (the WHATWG standard, as in Node): new URL("./kick.wav", import.meta.url).
  class URL {
    constructor(url, base) {
      [this.href, this.protocol, this.pathname] = studio.url("parse", base === undefined ? [String(url)] : [String(url), String(base)]);
    }
    toString() { return this.href; }
    toJSON() { return this.href; }
  }

  const path = {
    sep: studio.sep,
    delimiter: studio.windows ? ";" : ":",
    join: (...parts) => studio.path("join", parts.map(String)),
    resolve: (...parts) => studio.path("resolve", parts.map(String)),
    normalize: (p) => studio.path("normalize", [String(p)]),
    dirname: (p) => studio.path("dirname", [String(p)]),
    basename: (p, ext) => {
      const base = studio.path("basename", [String(p)]);
      return ext && base.endsWith(ext) && base !== ext ? base.slice(0, -ext.length) : base;
    },
    extname: (p) => studio.path("extname", [String(p)]),
    isAbsolute: (p) => studio.path("isAbsolute", [String(p)]) === "true",
    relative: (from, to) => studio.path("relative", [String(from), String(to)]),
  };

  const fileURLToPath = (url) => studio.url("fileURLToPath", [String(url)])[0];
  const pathToFileURL = (file) => new URL(studio.url("pathToFileURL", [path.resolve(String(file))])[0]);
  const toPath = (file) => (file instanceof URL ? fileURLToPath(file) : String(file));

  const fs = {
    readFileSync(file, options) {
      const name = toPath(file);
      const encoding = typeof options === "string" ? options : options?.encoding;
      if (encoding) return studio.readText(name);
      const bytes = studio.readFile(name);
      bytes.toString = () => studio.readText(name); // like a Buffer: JSON.parse(readFileSync(file)) works
      return bytes;
    },
    existsSync: (file) => studio.exists(toPath(file)),
    readdirSync: (folder) => studio.readdir(toPath(folder)),
    writeFileSync(file, data) {
      if (typeof data === "string") studio.writeText(toPath(file), data);
      else studio.writeBytes(toPath(file), data instanceof ArrayBuffer ? new Uint8Array(data) : new Uint8Array(data.buffer, data.byteOffset, data.byteLength));
    },
    mkdirSync: (folder) => studio.mkdir(toPath(folder)),
  };
  const promises = {
    readFile: async (file, options) => fs.readFileSync(file, options),
    writeFile: async (file, data) => fs.writeFileSync(file, data),
    readdir: async (folder) => fs.readdirSync(folder),
    mkdir: async (folder) => fs.mkdirSync(folder),
  };
  fs.promises = promises;
  // What `import ... from "node:fs"` (and "fs", "node:path" ...) gives a script.
  globalThis.__joeditNode = { "node:fs": fs, "node:fs/promises": promises, "node:path": path, "node:url": { URL, fileURLToPath, pathToFileURL } };

  // Run a script's default export, then hand the buffers to Rust.
  globalThis.__design = (make, duration, length) => {
    const ctx = new OfflineAudioContext(length, RATE);
    const noise = (seconds, color = "white") => bufferOf(studio.noise(num(seconds), String(color)));
    return Promise.resolve(make({ ctx, duration, noise })).then(() => {
      for (const node of pending) {
        if (node._buffer) studio.buffer(node._id, num(node._buffer.sampleRate), ...node._buffer._channels);
      }
    });
  };

  const log = (...items) => studio.log(items.map((item) => (typeof item === "string" ? item : JSON.stringify(item))).join(" "));
  Object.assign(globalThis, {
    AudioParam, AudioBuffer, AudioNode, AudioScheduledSourceNode, OscillatorNode, AudioBufferSourceNode, ConstantSourceNode, GainNode,
    BiquadFilterNode, DelayNode, ConvolverNode, WaveShaperNode, DynamicsCompressorNode, StereoPannerNode, PannerNode, AudioListener,
    AnalyserNode, ChannelMergerNode, ChannelSplitterNode, IIRFilterNode, PeriodicWave, URL, console: { log, info: log, warn: log, error: log },
  });
})();
"##;

// ctx.listener's AudioParams are reached by this number (it is not a node).
const LISTENER: i32 = -2;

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
    StereoPanner(StereoPannerNode),
    Panner(PannerNode),
    Analyser(AnalyserNode),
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
            Node::StereoPanner(n) => n,
            Node::Panner(n) => n,
            Node::Analyser(n) => n,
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
            (Node::StereoPanner(n), "pan") => n.pan(),
            (Node::Panner(n), "positionX") => n.position_x(),
            (Node::Panner(n), "positionY") => n.position_y(),
            (Node::Panner(n), "positionZ") => n.position_z(),
            (Node::Panner(n), "orientationX") => n.orientation_x(),
            (Node::Panner(n), "orientationY") => n.orientation_y(),
            (Node::Panner(n), "orientationZ") => n.orientation_z(),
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
const PANNING_MODELS: &[(&str, PanningModelType)] = &[("equalpower", PanningModelType::EqualPower), ("HRTF", PanningModelType::HRTF)];
const DISTANCE_MODELS: &[(&str, DistanceModelType)] = &[("linear", DistanceModelType::Linear), ("inverse", DistanceModelType::Inverse), ("exponential", DistanceModelType::Exponential)];
const AUTOMATION_RATES: &[(&str, AutomationRate)] = &[("a-rate", AutomationRate::A), ("k-rate", AutomationRate::K)];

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
    listener: std::cell::OnceCell<AudioListener>, // made when a script first uses ctx.listener
}

impl Studio {
    fn node(&self, id: i32) -> Answered<&Node> {
        self.nodes.get(id as usize).ok_or_else(|| format!("There is no audio node {id}."))
    }

    fn node_mut(&mut self, id: i32) -> Answered<&mut Node> {
        self.nodes.get_mut(id as usize).ok_or_else(|| format!("There is no audio node {id}."))
    }

    fn param(&self, id: i32, name: &str) -> Answered<&AudioParam> {
        if id == LISTENER {
            let listener = self.listener.get_or_init(|| self.base.listener());
            return Ok(match name {
                "positionX" => listener.position_x(),
                "positionY" => listener.position_y(),
                "positionZ" => listener.position_z(),
                "forwardX" => listener.forward_x(),
                "forwardY" => listener.forward_y(),
                "forwardZ" => listener.forward_z(),
                "upX" => listener.up_x(),
                "upY" => listener.up_y(),
                "upZ" => listener.up_z(),
                _ => return Err(format!("The listener has no AudioParam \"{name}\".")),
            });
        }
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
            "stereoPanner" => Node::StereoPanner(base.create_stereo_panner()),
            "panner" => Node::Panner(base.create_panner()),
            "analyser" => Node::Analyser(base.create_analyser()),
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

    // An AudioParam's automationRate ("a-rate" or "k-rate"); `value` changes it unless empty.
    fn automation_rate(&self, id: i32, name: &str, value: &str) -> Answered<String> {
        let param = self.param(id, name)?;
        if !value.is_empty() {
            param.set_automation_rate(setting(AUTOMATION_RATES, value)?);
        }
        Ok(setting_name(AUTOMATION_RATES, param.automation_rate()))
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
            (Node::Panner(n), "panningModel") => setting_name(PANNING_MODELS, n.panning_model()),
            (Node::Panner(n), "distanceModel") => setting_name(DISTANCE_MODELS, n.distance_model()),
            (Node::Panner(n), "refDistance") => n.ref_distance().to_string(),
            (Node::Panner(n), "maxDistance") => n.max_distance().to_string(),
            (Node::Panner(n), "rolloffFactor") => n.rolloff_factor().to_string(),
            (Node::Panner(n), "coneInnerAngle") => n.cone_inner_angle().to_string(),
            (Node::Panner(n), "coneOuterAngle") => n.cone_outer_angle().to_string(),
            (Node::Panner(n), "coneOuterGain") => n.cone_outer_gain().to_string(),
            (Node::Analyser(n), "fftSize") => n.fft_size().to_string(),
            (Node::Analyser(n), "frequencyBinCount") => n.frequency_bin_count().to_string(),
            (Node::Analyser(n), "minDecibels") => n.min_decibels().to_string(),
            (Node::Analyser(n), "maxDecibels") => n.max_decibels().to_string(),
            (Node::Analyser(n), "smoothingTimeConstant") => n.smoothing_time_constant().to_string(),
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
            (Node::Panner(n), "panningModel") => n.set_panning_model(setting(PANNING_MODELS, value)?),
            (Node::Panner(n), "distanceModel") => n.set_distance_model(setting(DISTANCE_MODELS, value)?),
            (Node::Panner(n), "refDistance") => n.set_ref_distance(number),
            (Node::Panner(n), "maxDistance") => n.set_max_distance(number),
            (Node::Panner(n), "rolloffFactor") => n.set_rolloff_factor(number),
            (Node::Panner(n), "coneInnerAngle") => n.set_cone_inner_angle(number),
            (Node::Panner(n), "coneOuterAngle") => n.set_cone_outer_angle(number),
            (Node::Panner(n), "coneOuterGain") => n.set_cone_outer_gain(number),
            (Node::Analyser(n), "fftSize") => n.set_fft_size(number as usize),
            (Node::Analyser(n), "minDecibels") => n.set_min_decibels(number),
            (Node::Analyser(n), "maxDecibels") => n.set_max_decibels(number),
            (Node::Analyser(n), "smoothingTimeConstant") => n.set_smoothing_time_constant(number),
            (n, "channelCount") => n.audio().set_channel_count(number as usize),
            (n, "channelCountMode") => n.audio().set_channel_count_mode(setting(COUNT_MODES, value)?),
            (n, "channelInterpretation") => n.audio().set_channel_interpretation(setting(INTERPRETATIONS, value)?),
            _ => return Err(format!("This node has no setting \"{key}\".")),
        }
        Ok(())
    }

    // What an analyser sees now: "floatFrequency", "byteFrequency", "floatTime" or "byteTime".
    fn analyse(&mut self, id: i32, kind: &str) -> Answered<Vec<f64>> {
        let Node::Analyser(n) = self.node_mut(id)? else { return Err("Only analysers analyse.".into()) };
        let (bins, size) = (n.frequency_bin_count(), n.fft_size());
        Ok(match kind {
            "floatFrequency" => {
                let mut data = vec![0.0f32; bins];
                n.get_float_frequency_data(&mut data);
                data.into_iter().map(f64::from).collect()
            }
            "byteFrequency" => {
                let mut data = vec![0u8; bins];
                n.get_byte_frequency_data(&mut data);
                data.into_iter().map(f64::from).collect()
            }
            "floatTime" => {
                let mut data = vec![0.0f32; size];
                n.get_float_time_domain_data(&mut data);
                data.into_iter().map(f64::from).collect()
            }
            _ => {
                let mut data = vec![0u8; size];
                n.get_byte_time_domain_data(&mut data);
                data.into_iter().map(f64::from).collect()
            }
        })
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

    // Like Node's disconnect: everything (to < 0, output < 0), one output (to < 0), everything to one node or
    // AudioParam (name), or only from one output of this node, or only that output to one input.
    fn disconnect(&self, from: i32, to: i32, name: &str, output: i32, input: i32) -> Answered<()> {
        let node = self.node(from)?.audio();
        if to == -1 {
            match output {
                ..0 => node.disconnect(),
                _ => node.disconnect_output(output as usize),
            }
            return Ok(());
        }
        let target: &dyn AudioNode = if name.is_empty() { self.node(to)?.audio() } else { self.param(to, name)? };
        match (output, input) {
            (..0, _) => node.disconnect_dest(target),
            (_, ..0) => node.disconnect_dest_from_output(target, output as usize),
            _ => node.disconnect_dest_from_output_to_input(target, output as usize, input as usize),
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

// A Float32Array's numbers, and a Uint8Array's bytes.
// SAFETY (both): the slice is copied at once, before any JavaScript runs again.
fn floats_of(array: &TypedArray<'_, f32>) -> Vec<f32> {
    unsafe { array.as_slice().to_vec() }
}
fn bytes_of(array: &TypedArray<'_, u8>) -> Vec<u8> {
    unsafe { array.as_slice().to_vec() }
}

// A file error the way Node words it: "ENOENT: no such file or directory, open 'kick.wav'".
pub(crate) fn file_error(error: std::io::Error, action: &str, path: &str) -> String {
    match error.kind() {
        std::io::ErrorKind::NotFound => format!("ENOENT: no such file or directory, {action} '{path}'"),
        _ => format!("{error}, {action} '{path}'"),
    }
}

// A path tidied without touching the disk: "a/./b/../c" → "a/c" (Node's path.normalize).
pub(crate) fn tidy_path(path: &Path) -> std::path::PathBuf {
    use std::path::Component;
    let mut tidy = std::path::PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir if matches!(tidy.components().next_back(), Some(Component::Normal(_))) => _ = tidy.pop(),
            other => tidy.push(other),
        }
    }
    if tidy.as_os_str().is_empty() { std::path::PathBuf::from(".") } else { tidy }
}

// node:path's functions, done with Rust's paths (so Windows drive letters and backslashes work).
pub(crate) fn node_path(action: &str, parts: &[String]) -> std::result::Result<String, String> {
    let first = Path::new(parts.first().map(String::as_str).unwrap_or(""));
    Ok(match action {
        // join: every part added (an absolute part does not start over); resolve: like cd into each part.
        "join" => path_string(tidy_path(Path::new(&parts.iter().filter(|p| !p.is_empty()).cloned().collect::<Vec<_>>().join(std::path::MAIN_SEPARATOR_STR)))),
        "resolve" => {
            let mut path = std::env::current_dir().map_err(|e| e.to_string())?;
            parts.iter().for_each(|part| path.push(part));
            path_string(tidy_path(&path))
        }
        "normalize" => path_string(tidy_path(first)),
        "dirname" => first.parent().map(|p| if p.as_os_str().is_empty() { ".".into() } else { path_string(p) }).unwrap_or_else(|| path_string(first)),
        "basename" => first.file_name().map(path_string).unwrap_or_default(),
        "extname" => first.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default(),
        "isAbsolute" => first.is_absolute().to_string(),
        "relative" => {
            let absolute = |p: &str| std::path::absolute(p).map(|p| tidy_path(&p)).map_err(|e| e.to_string());
            let (from, to) = (absolute(parts.first().map_or(".", String::as_str))?, absolute(parts.get(1).map_or(".", String::as_str))?);
            let shared = from.components().zip(to.components()).take_while(|(a, b)| a == b).count();
            let mut relative = std::path::PathBuf::new();
            from.components().skip(shared).for_each(|_| relative.push(".."));
            to.components().skip(shared).for_each(|part| relative.push(part));
            path_string(relative)
        }
        _ => return Err(format!("node:path has no {action}.")),
    })
}

// node:url and URL for scripts, with the url crate (the WHATWG URL standard, as in Node): "parse" [url, base?] →
// [href, protocol, pathname], "pathToFileURL" [path] → [href], "fileURLToPath" [url] → [path].
pub(crate) fn node_url(action: &str, parts: &[String]) -> Answered<Vec<String>> {
    let first = parts.first().map_or("", String::as_str);
    Ok(match action {
        "parse" => {
            let base = parts.get(1).map(|base| url::Url::parse(base).map_err(|_| format!("Invalid base URL: {base}"))).transpose()?;
            let url = url::Url::options().base_url(base.as_ref()).parse(first).map_err(|_| format!("Invalid URL: {first}"))?;
            vec![url.to_string(), format!("{}:", url.scheme()), url.path().to_string()]
        }
        "pathToFileURL" => vec![file_url(first)?],
        "fileURLToPath" => vec![path_string(url_file(first)?)],
        _ => return Err(format!("node:url has no {action}.")),
    })
}

/// A file's path as a file: URL, with the url crate: /a b/c#1.js → file:///a%20b/c%231.js, C:\x.js → file:///C:/x.js,
/// \\server\share\x.js → file://server/share/x.js (import.meta.url, pathToFileURL, the pages Chrome opens).
pub fn file_url(path: impl AsRef<Path>) -> Answered<String> {
    let path = std::path::absolute(path).map_err(|e| e.to_string())?;
    url::Url::from_file_path(&path).map(String::from).map_err(|()| format!("{} cannot be written as a file: URL.", path.display()))
}

/// A file: URL's path, with the url crate: the ?query and #fragment come off before the %-escapes are decoded
/// (file:///a%23b.js → /a#b.js; Windows: file:///C:/x.js → C:\x.js, file://server/share/x.js → \\server\share\x.js).
pub fn url_file(url: &str) -> Answered<std::path::PathBuf> {
    let file = url::Url::parse(url).ok().filter(|parsed| parsed.scheme() == "file");
    file.and_then(|file| file.to_file_path().ok()).ok_or_else(|| format!("The URL must be of scheme file and name a file on this computer: {url}"))
}

// Decode a sound file's bytes at RATE, keeping its channels (ctx.decodeAudioData).
fn decode_bytes(bytes: &[u8]) -> Result<Channels> {
    with_temp_dir(|folder| {
        let sample = file_in(folder, "sample");
        fs::write(&sample, bytes)?;
        let count = info(&sample).map_err(|_| anyhow!("Unable to decode audio data: not a sound file joEdit can read."))?.channels.max(1) as usize;
        let raw = run_bytes("ffmpeg", &strings!["-hide_banner", "-loglevel", "error", "-i", sample, "-vn", "-ac", count, "-ar", RATE, "-f", "f32le", "-"])?;
        let samples: Vec<f32> = raw.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
        Ok((0..count).map(|c| samples.iter().skip(c).step_by(count).copied().collect()).collect())
    })
}

// `__studio`: the functions the prelude's classes call.
fn studio_object<'js>(js: &Ctx<'js>, studio: &Rc<RefCell<Studio>>) -> rquickjs::Result<Object<'js>> {
    let object = Object::new(js.clone())?;
    object.set("rate", RATE)?;
    object.set("windows", cfg!(windows))?;
    object.set("sep", std::path::MAIN_SEPARATOR_STR)?;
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
    object.set("rate_of", Function::new(js.clone(), move |js: Ctx<'_>, id: i32, name: String, value: String| guard(&js, || s.borrow().automation_rate(id, &name, &value)))?)?;
    let s = studio.clone();
    object.set(
        "curve",
        Function::new(js.clone(), move |js: Ctx<'_>, id: i32, name: String, values: TypedArray<'_, f32>, start: f64, duration: f64| {
            let values = floats_of(&values);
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
    object.set("analyse", Function::new(js.clone(), move |js: Ctx<'_>, id: i32, kind: String| guard(&js, || s.borrow_mut().analyse(id, &kind)))?)?;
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
    object.set(
        "disconnect",
        Function::new(js.clone(), move |js: Ctx<'_>, from: i32, to: i32, name: String, output: i32, input: i32| guard(&js, || s.borrow().disconnect(from, to, &name, output, input)))?,
    )?;
    let s = studio.clone();
    object.set(
        "buffer",
        Function::new(js.clone(), move |js: Ctx<'_>, id: i32, rate: f64, channels: Rest<TypedArray<'_, f32>>| {
            let channels = channels.0.iter().map(floats_of).collect();
            guard(&js, || s.borrow_mut().set_buffer(id, rate, channels))
        })?,
    )?;
    let s = studio.clone();
    object.set(
        "shape",
        Function::new(js.clone(), move |js: Ctx<'_>, id: i32, curve: TypedArray<'_, f32>| {
            let curve = floats_of(&curve);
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
    // Channels made in Rust, as Float32Arrays.
    let floats = |js: &Ctx<'js>, channels: Channels| channels.into_iter().map(|channel| TypedArray::new(js.clone(), channel)).collect::<rquickjs::Result<Vec<_>>>();
    object.set("noise", Function::new(js.clone(), move |js: Ctx<'js>, seconds: f64, color: String| floats(&js, noise_channels(seconds, &color)))?)?;
    object.set(
        "decode",
        Function::new(js.clone(), move |js: Ctx<'js>, bytes: TypedArray<'js, u8>| {
            let bytes = bytes_of(&bytes);
            let channels = guard(&js, || decode_bytes(&bytes).map_err(|error| error.to_string()))?;
            floats(&js, channels)
        })?,
    )?;
    // node:fs and node:path.
    object.set(
        "readFile",
        Function::new(js.clone(), move |js: Ctx<'js>, path: String| {
            let bytes = guard(&js, || fs::read(&path).map_err(|e| file_error(e, "open", &path)))?;
            TypedArray::<u8>::new(js.clone(), bytes)
        })?,
    )?;
    object.set("readText", Function::new(js.clone(), |js: Ctx<'_>, path: String| guard(&js, || fs::read_to_string(&path).map_err(|e| file_error(e, "open", &path))))?)?;
    object.set("exists", Function::new(js.clone(), |path: String| Path::new(&path).exists())?)?;
    object.set(
        "readdir",
        Function::new(js.clone(), |js: Ctx<'_>, path: String| {
            guard(&js, || {
                let entries = fs::read_dir(&path).map_err(|e| file_error(e, "scandir", &path))?;
                let mut names: Vec<String> = entries.filter_map(|entry| entry.ok()).map(|entry| entry.file_name().to_string_lossy().into_owned()).collect();
                names.sort();
                Ok(names)
            })
        })?,
    )?;
    object.set("writeText", Function::new(js.clone(), |js: Ctx<'_>, path: String, text: String| guard(&js, || fs::write(&path, text).map_err(|e| file_error(e, "open", &path))))?)?;
    object.set(
        "writeBytes",
        Function::new(js.clone(), |js: Ctx<'_>, path: String, bytes: TypedArray<'_, u8>| {
            let bytes = bytes_of(&bytes);
            guard(&js, || fs::write(&path, bytes).map_err(|e| file_error(e, "open", &path)))
        })?,
    )?;
    object.set("mkdir", Function::new(js.clone(), |js: Ctx<'_>, path: String| guard(&js, || fs::create_dir_all(&path).map_err(|e| file_error(e, "mkdir", &path))))?)?;
    object.set("path", Function::new(js.clone(), |js: Ctx<'_>, action: String, parts: Vec<String>| guard(&js, || node_path(&action, &parts)))?)?;
    object.set("url", Function::new(js.clone(), |js: Ctx<'_>, action: String, parts: Vec<String>| guard(&js, || node_url(&action, &parts)))?)?;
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

// import.meta.url, .filename and .dirname of a script file, as in Node.
pub(crate) fn set_import_meta(module: &Module<'_>, path: &str) -> rquickjs::Result<()> {
    let meta = module.meta()?;
    meta.set("url", file_url(path).map_err(|_| rquickjs::Error::new_loading(path))?)?;
    meta.set("filename", path)?;
    meta.set("dirname", Path::new(path).parent().map(path_string).unwrap_or_default())?;
    Ok(())
}

// Lets a design script import its own helper files, as it could in Node: import { kick } from "./drums.js",
// and the built-ins node:fs, node:fs/promises, node:path and node:url (also without "node:").
struct ScriptFiles;

const NODE_BUILTINS: &[&str] = &["fs", "fs/promises", "path", "url"];

impl rquickjs::loader::Resolver for ScriptFiles {
    fn resolve<'js>(&mut self, _js: &Ctx<'js>, base: &str, name: &str, _attributes: Option<rquickjs::loader::ImportAttributes<'js>>) -> rquickjs::Result<String> {
        let builtin = name.strip_prefix("node:").unwrap_or(name);
        if NODE_BUILTINS.contains(&builtin) {
            return Ok(format!("node:{builtin}"));
        }
        if !name.starts_with('.') && !Path::new(name).is_absolute() {
            return Err(rquickjs::Error::new_resolving(base, name)); // no packages here, only files
        }
        // Relative to the importing file.
        let path = Path::new(base).parent().unwrap_or(Path::new("")).join(name);
        Ok(path_string(tidy_path(&path)))
    }
}

impl rquickjs::loader::Loader for ScriptFiles {
    fn load<'js>(&mut self, js: &Ctx<'js>, path: &str, _attributes: Option<rquickjs::loader::ImportAttributes<'js>>) -> rquickjs::Result<Module<'js>> {
        if path.starts_with("node:") {
            // A module that hands out the prelude's object: export default fs; export const { readFileSync, ... } = fs;
            let names: Vec<String> = js.eval(format!("Object.keys(globalThis.__joeditNode[{path:?}])"))?;
            let mut source = format!("const m = globalThis.__joeditNode[{path:?}];\nexport default m;\n");
            if !names.is_empty() {
                source.push_str(&format!("export const {{ {} }} = m;\n", names.join(", ")));
            }
            return Module::declare(js.clone(), path, source);
        }
        let source = fs::read_to_string(path).map_err(|_| rquickjs::Error::new_loading(path))?;
        let module = Module::declare(js.clone(), path, source.trim_start_matches('\u{feff}'))?;
        set_import_meta(&module, path)?;
        Ok(module)
    }
}

// Run a design script's default export with { ctx, duration, noise } in QuickJS, building the graph on `ctx`.
fn run_design_script(ctx: &OfflineAudioContext, script: &str, source: &str, duration: f64) -> Result<()> {
    let runtime = rquickjs::Runtime::new()?;
    runtime.set_loader(ScriptFiles, ScriptFiles);
    // A script that never ends (an endless loop) is stopped after a time budget instead of hanging forever.
    let started = std::time::Instant::now();
    let seconds = design_seconds();
    let budget = std::time::Duration::from_secs_f64(seconds);
    runtime.set_interrupt_handler(Some(Box::new(move || started.elapsed() > budget)));
    let context = rquickjs::Context::full(&runtime)?;
    let studio = Rc::new(RefCell::new(Studio { base: ctx.base().clone(), nodes: vec![Node::Destination(ctx.destination())], listener: Default::default() }));
    let name = path_string(tidy_path(&std::path::absolute(script)?));
    let result = context.with(|js| -> Result<()> {
        let fail = |error| script_error(&js, error);
        js.globals().set("__studio", studio_object(&js, &studio).map_err(fail)?).map_err(fail)?;
        js.eval::<(), _>(DESIGN_PRELUDE).map_err(fail)?;
        let module = Module::declare(js.clone(), name.as_str(), source).map_err(fail)?;
        set_import_meta(&module, &name).map_err(fail)?;
        let (module, loaded) = module.eval().map_err(fail)?;
        loaded.finish::<()>().map_err(fail)?;
        let make: rquickjs::Value = module.get("default").map_err(fail)?;
        if !make.is_function() {
            bail!("The script must export a function: export default ({{ ctx, duration, noise }}) => {{ ... connect to ctx.destination ... }}");
        }
        let run: Function = js.globals().get("__design").map_err(fail)?;
        let length = ((duration * f64::from(RATE)).ceil()).max(1.0);
        let done: Promise = run.call((make, duration, length)).map_err(fail)?;
        done.finish::<()>().map_err(fail)
    });
    if result.is_err() && started.elapsed() > budget {
        bail!("The design script ran for more than {seconds} seconds and was stopped (an endless loop?).");
    }
    result
}

// How long a design script may run (building its sounds; rendering them comes after): 120 s, or JOEDIT_DESIGN_SECONDS.
fn design_seconds() -> f64 {
    std::env::var("JOEDIT_DESIGN_SECONDS").ok().map(|s| js_number(&s)).filter(|s| *s > 0.0).unwrap_or(120.0)
}

// ---------- The mixer ----------

/// One sound placed on a timeline (JSON: { "file", "at", "from", "to", "volume", "fadeIn", "fadeOut", "loop", "pan", "reverb", "role" }).
/// A negative `at` starts the clip that far into its file (it is heard from the start of the mix).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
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
    pub role: Option<String>, // "voice" (default) | "music" | "ambience" (both turn down while a voice speaks) | "effect"
}

/// Options for `mix_clips`: the mix's length (default: until the last sound ends) and exactly how many dB music ducks
/// (default: at least 12, and as far as it takes for the voice to be clear, see UNDER_VOICE).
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
    repeat: bool, // it plays again and again, to the end
}

// When people speak, from each voice's loudness every 50 ms: [start, end] in seconds.
// Each voice is judged against its own level (a quiet lavalier at -40 LUFS ducks the music as well as a loud one):
// speech is a moment within 20 dB of that voice's loud parts (its 95th percentile) and well above its room tone.
// Pauses shorter than 1.2 s count as speech, so the music does not pump up and down between sentences.
fn speech_times(voices: &[Voice], length: f64) -> Vec<[f64; 2]> {
    const STEP: f64 = 0.05;
    let bins = (length / STEP).ceil() as usize + 1;
    let per_bin = RATE as usize / 20;
    let mut speaking = vec![false; bins];
    for voice in voices {
        let (left, right) = (&voice.data[0], &voice.data[1]);
        let levels: Vec<f64> = left
            .chunks(per_bin)
            .zip(right.chunks(per_bin))
            .map(|(l, r)| {
                let sum: f64 = l.iter().zip(r).step_by(4).map(|(a, b)| (f64::from(*a + *b) / 2.0).powi(2)).sum();
                (sum / (l.len().div_ceil(4)) as f64).sqrt()
            })
            .collect();
        let mut sounding: Vec<f64> = levels.iter().copied().filter(|l| *l > 1e-5).collect();
        if sounding.is_empty() {
            continue;
        }
        sounding.sort_by(f64::total_cmp);
        let at = |part: f64| sounding[((sounding.len() - 1) as f64 * part) as usize];
        let (loud, room) = (at(0.95), at(0.1));
        // 20 dB under the loud parts, at least 6 dB over the room tone, never under -60 dBFS.
        let threshold = (loud * 0.1).max(room * 2.0).min(loud * 0.5).max(0.001);
        let first = (voice.at / STEP).round() as i64;
        for (bin, speaking) in speaking.iter_mut().enumerate().skip(first.max(0) as usize) {
            let sample = (bin as i64 - first) as usize * per_bin;
            let level = levels.get(if voice.repeat { sample % left.len() } else { sample } / per_bin);
            *speaking |= level.is_some_and(|level| *level >= threshold);
        }
    }
    let mut times: Vec<[f64; 2]> = Vec::new();
    for (bin, on) in speaking.iter().enumerate() {
        if !on {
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

// How far music and ambience together stay under a voice, in dB: its syllables over their average, where speech is
// (300 to 4000 Hz). At 18 every sentence of the real mixes measured passes `look review`, which calls a voice buried
// at about 8.
const UNDER_VOICE: f64 = 18.0;
const MUSIC_DUCK: f64 = 12.0; // music always goes down this much, so a voice is heard to take over
const MOST_DUCK: f64 = 30.0;

// How loud a sound is where speech is (300 to 4000 Hz): its power every 50 ms.
fn speech_band(data: &Channels) -> Vec<f64> {
    let mono: Vec<f32> = data[0].iter().zip(&data[1]).map(|(l, r)| (l + r) / 2.0).collect();
    let low = crate::areas::listen::low_pass(&mono, 300.0, RATE);
    let band = crate::areas::listen::low_pass(&mono, 4000.0, RATE);
    let bin = RATE as usize / 20;
    band.chunks(bin).zip(low.chunks(bin)).map(|(b, l)| b.iter().zip(l).map(|(b, l)| f64::from(b - l).powi(2)).sum::<f64>() / b.len() as f64).collect()
}

/// Speech has many short quiet moments between syllables and words; music, wind and traffic flow on. Of every
/// second, the share of 20 ms moments under half the second's average level: speech is about 0.3 to 0.5, music
/// and steady noise 0 to 0.15 (see SPEECH_SHARE). None: nothing to hear.
pub fn quiet_share(samples: &[f32], rate: u32) -> Option<f64> {
    let step = rate as usize / 50;
    let levels: Vec<f64> = samples.chunks_exact(step).map(|c| (c.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / step as f64).sqrt()).collect();
    let shares: Vec<f64> = levels
        .windows(50)
        .step_by(25)
        .filter_map(|second| {
            let mean = second.iter().sum::<f64>() / 50.0;
            (mean >= 0.003).then(|| second.iter().filter(|l| **l < 0.5 * mean).count() as f64 / 50.0)
        })
        .collect();
    (!shares.is_empty()).then(|| shares.iter().sum::<f64>() / shares.len() as f64)
}

/// A sound with at least this quiet_share is speech.
pub const SPEECH_SHARE: f64 = 0.2;

// How much a voice is turned up before it is mixed with music or ambience: a quiet recording (under -23 LUFS) is
// brought to -20 LUFS, the level of joEdit's own voices, without its peaks passing -1 dB. Else 1.
fn voice_gain(data: &Channels) -> Result<f64> {
    let mut meter = ebur128::EbuR128::new(2, RATE, ebur128::Mode::I)?;
    meter.add_frames_planar_f32(&[&data[0], &data[1]])?;
    let lufs = meter.loudness_global()?;
    if !lufs.is_finite() || lufs >= -23.0 {
        return Ok(1.0);
    }
    let peak = data.iter().flatten().fold(0.0f32, |most, v| most.max(v.abs()));
    Ok(10f64.powf((-20.0 - lufs) / 20.0).min(0.89 / f64::from(peak)).max(1.0))
}

// A clip's settings must make sense (a timeline is written by hand; the CLI's flags are checked the same way).
fn check_clip(clip: &Clip) -> Result<()> {
    let name = &clip.file;
    if clip.from.is_some_and(|f| f < 0.0) {
        bail!("{name}: \"from\" must be 0 or more.");
    }
    if let (Some(from), Some(to)) = (clip.from, clip.to)
        && to <= from
    {
        bail!("{name}: \"to\" ({to}) must be after \"from\" ({from}).");
    }
    if clip.to.is_some_and(|t| t <= 0.0) {
        bail!("{name}: \"to\" must be more than 0.");
    }
    if clip.volume.is_some_and(|v| !(0.0..=10.0).contains(&v)) {
        bail!("{name}: \"volume\" is 0 (silent) to 10 (1 = as it is).");
    }
    if clip.pan.is_some_and(|p| !(-1.0..=1.0).contains(&p)) {
        bail!("{name}: \"pan\" is -1 (left) to 1 (right).");
    }
    if clip.fade_in.is_some_and(|f| f < 0.0) || clip.fade_out.is_some_and(|f| f < 0.0) {
        bail!("{name}: \"fadeIn\" and \"fadeOut\" are seconds, 0 or more.");
    }
    if let Some(role) = &clip.role
        && !["voice", "music", "ambience", "effect"].contains(&role.as_str())
    {
        bail!("{name}: \"role\" is \"voice\", \"music\", \"ambience\" or \"effect\" (lowercase), not \"{role}\".");
    }
    if let Some(reverb) = &clip.reverb
        && room(reverb).is_none()
    {
        bail!("{name}: unknown reverb \"{reverb}\". Rooms: {}", room_names().join(", "));
    }
    Ok(())
}

/// Mix sounds on a timeline with Web Audio. Music and ambience dip smoothly a moment before people speak and come back
/// after (look-ahead ducking): music by `duck` dB, or by default as far as each stretch of speech needs to be clear;
/// ambience only as far as it needs. By default a quiet voice recording is turned up first (see voice_gain).
/// length: the mix's length (default: until the last sound ends).
/// Only the part of each file that is heard is read, and each sound is held in memory once.
pub fn mix_clips(clips: &[Clip], output: &str, options: &MixOptions) -> Result<Mixed> {
    if clips.is_empty() {
        bail!("Nothing to mix.");
    }
    if options.duck.is_some_and(|d| !(0.0..=60.0).contains(&d)) {
        bail!("--duck is 0 to 60 dB.");
    }
    if options.length.is_some_and(|l| l <= 0.0) {
        bail!("--length must be more than 0.");
    }
    // A negative `at` starts that far into the file.
    let mut clips: Vec<Clip> = clips
        .iter()
        .map(|clip| match clip.at.filter(|at| *at < 0.0) {
            Some(at) => Clip { at: Some(0.0), from: Some(clip.from.unwrap_or(0.0) - at), ..clip.clone() },
            None => clip.clone(),
        })
        .collect();
    for clip in &clips {
        check_clip(clip)?;
    }
    let mut decoded = Vec::new();
    for clip in &clips {
        let from = clip.from.unwrap_or(0.0);
        // A clip that plays once needs no more than the mix's length after it starts.
        let heard = options.length.filter(|_| !clip.repeat.unwrap_or(false)).map(|length| from + (length - clip.at.unwrap_or(0.0)).max(0.01));
        let to = match (clip.to, heard) {
            (Some(to), Some(heard)) => Some(to.min(heard)),
            (to, heard) => to.or(heard),
        };
        decoded.push(decode(&clip.file, from, to)?);
    }
    let seconds: Vec<f64> = decoded.iter().map(|d| d[0].len() as f64 / f64::from(RATE)).collect();
    let length = options.length.unwrap_or_else(|| clips.iter().enumerate().map(|(n, clip)| clip.at.unwrap_or(0.0) + seconds[n]).fold(f64::NEG_INFINITY, f64::max));
    let voices: Vec<Voice> = clips
        .iter()
        .enumerate()
        .filter(|(_, clip)| clip.role.as_deref().unwrap_or("voice") == "voice" && clip.volume != Some(0.0))
        .map(|(n, clip)| Voice { data: &decoded[n], at: clip.at.unwrap_or(0.0), repeat: clip.repeat.unwrap_or(false) })
        .collect();
    let speech = speech_times(&voices, length);
    let is = |clip: &Clip, role: &str| clip.role.as_deref() == Some(role);
    let beds = clips.iter().any(|clip| (is(clip, "music") || is(clip, "ambience")) && clip.volume != Some(0.0));
    // The voices that speak: said to, or heard to (a track without a role can be anything).
    let speaks: Vec<bool> = clips
        .iter()
        .enumerate()
        .map(|(n, clip)| {
            beds && (is(clip, "voice") || clip.role.is_none() && {
                let mono: Vec<f32> = decoded[n][0].iter().zip(&decoded[n][1]).map(|(l, r)| (l + r) / 2.0).collect();
                quiet_share(&mono, RATE).is_some_and(|share| share >= SPEECH_SHARE)
            })
        })
        .collect();
    if options.duck.is_none() {
        for n in (0..clips.len()).filter(|n| speaks[*n]) {
            clips[n].volume = Some(clips[n].volume.unwrap_or(1.0) * voice_gain(&decoded[n])?);
        }
    }
    let spoken: Vec<Voice> = (0..clips.len()).filter(|n| speaks[*n] && clips[*n].volume != Some(0.0)).map(|n| Voice { data: &decoded[n], at: clips[n].at.unwrap_or(0.0), repeat: clips[n].repeat.unwrap_or(false) }).collect();
    let spoken = speech_times(&spoken, length);
    let bands: Vec<Vec<f64>> = clips.iter().enumerate().map(|(n, clip)| if !spoken.is_empty() && !is(clip, "effect") { speech_band(&decoded[n]) } else { Vec::new() }).collect();
    // The power of some clips together at a moment, where speech is.
    let power = |time: f64, which: &dyn Fn(usize) -> bool| -> f64 {
        (0..clips.len())
            .filter(|n| which(*n) && !bands[*n].is_empty())
            .map(|n| {
                let sample = (time - clips[n].at.unwrap_or(0.0)) * f64::from(RATE);
                if sample < 0.0 {
                    return 0.0;
                }
                let sample = if clips[n].repeat.unwrap_or(false) { sample as usize % decoded[n][0].len() } else { sample as usize };
                bands[n].get(sample / (RATE as usize / 20)).unwrap_or(&0.0) * clips[n].volume.unwrap_or(1.0).powi(2)
            })
            .sum()
    };
    // How many dB a kind of bed must go down for the people speaking from start to end to be clear over all of them.
    let needs = |role: &str, start: f64, end: f64| -> f64 {
        let moments: Vec<f64> = (0..((end - start) * 20.0).ceil() as usize).map(|k| start + k as f64 / 20.0 + 0.025).collect();
        let mut voice: Vec<f64> = moments.iter().map(|t| power(*t, &|n| speaks[n])).collect();
        let bed = |role: &str| moments.iter().map(|t| power(*t, &|n| is(&clips[n], role))).sum::<f64>() / moments.len().max(1) as f64;
        voice.sort_by(f64::total_cmp);
        let syllables = voice.get(voice.len() * 85 / 100).copied().unwrap_or(0.0);
        let beds = [bed("music"), bed("ambience")].iter().filter(|bed| **bed > 1e-9).count().max(1) as f64;
        if syllables <= 0.0 {
            return 0.0;
        }
        (UNDER_VOICE + 10.0 * (bed(role).max(1e-12) * beds / syllables).log10()).clamp(0.0, MOST_DUCK)
    };
    // When each kind of bed goes down, and by how many dB.
    let music_dips: Vec<(f64, f64, f64)> = speech
        .iter()
        .map(|&[start, end]| {
            let needed = spoken.iter().filter(|s| s[0] < end && s[1] > start).map(|s| needs("music", s[0], s[1])).fold(MUSIC_DUCK, f64::max);
            (start, end, options.duck.unwrap_or(needed))
        })
        .collect();
    let ambience_dips: Vec<(f64, f64, f64)> = spoken.iter().map(|&[start, end]| (start, end, needs("ambience", start, end))).collect();
    // Each decoded sound moves into its Web Audio buffer (no copy).
    let mut buffers: Vec<Option<AudioBuffer>> = decoded.into_iter().map(|channels| Some(AudioBuffer::from(channels, RATE as f32))).collect();

    let rendered = render_buffer(length, |ctx| {
        // Everything with role "music" goes through one volume that the speech moves, and all ambience through another.
        let bus = |dips: &[(f64, f64, f64)]| {
            let bus = ctx.create_gain();
            bus.gain().set_value_at_time(1.0, 0.0);
            for (start, end, dip) in dips {
                let low = 10f64.powf(-dip / 20.0) as f32;
                bus.gain().set_value_at_time(1.0, (start - 0.35).max(0.0));
                bus.gain().linear_ramp_to_value_at_time(low, (start - 0.05).max(0.0));
                bus.gain().set_value_at_time(low, end + 0.15);
                bus.gain().linear_ramp_to_value_at_time(1.0, end + 0.75);
            }
            bus.connect(&ctx.destination());
            bus
        };
        let (music, ambience) = (bus(&music_dips), bus(&ambience_dips));

        for (n, clip) in clips.iter().enumerate() {
            let at = clip.at.unwrap_or(0.0);
            let repeat = clip.repeat.unwrap_or(false);
            let plays = if repeat { length - at } else { seconds[n].min(length - at) };
            let Some(buffer) = buffers[n].take() else { continue };
            if plays <= 0.0 || buffer.length() == 0 {
                continue;
            }
            let mut source = ctx.create_buffer_source();
            source.set_buffer(buffer);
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
            let target: &dyn AudioNode = match clip.role.as_deref() {
                Some("music") => &music,
                Some("ambience") => &ambience,
                _ => &destination,
            };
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
    let channels: Vec<&[f32]> = (0..2).map(|c| rendered.get_channel_data(c)).collect();
    let loudest = channels.iter().flat_map(|c| c.iter()).fold(0.0f32, |most, v| most.max(v.abs()));
    if loudest > 0.97 {
        let gain = 0.97 / loudest;
        let scaled: Channels = channels.iter().map(|c| c.iter().map(|v| v * gain).collect()).collect();
        drop(rendered);
        save_sound(&scaled, output)?;
    } else {
        save_slices(&channels, output)?;
    }
    Ok(Mixed { length: round(length), speech: speech.iter().map(|[s, e]| [round(*s), round(*e)]).collect() })
}

// render_audio, giving the rendered Web Audio buffer itself (no copy of the whole sound).
fn render_buffer(seconds: f64, build: impl FnOnce(&OfflineAudioContext) -> Result<()>) -> Result<AudioBuffer> {
    let length = ((seconds * f64::from(RATE)).ceil() as usize).max(1);
    let mut ctx = OfflineAudioContext::new(2, length, RATE as f32);
    build(&ctx)?;
    Ok(ctx.start_rendering_sync())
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

/// Sound file extensions.
pub const SOUND_FILES: &[&str] = &["wav", "mp3", "m4a", "aac", "flac", "ogg", "opus", "aif", "aiff", "wma"];

// Run a sound edit: `filter` on the first sound track. A video keeps its picture: copied as it is (no slow
// re-encode, no quality loss) when the output's container takes it, encoded when it does not (.webm needs VP9),
// left out for a sound output. copy: false when the edit changes the timing (trim), so the picture is cut exactly too.
fn edit_sound(input: &str, output: &str, before_input: &[String], filter: &str, copy: bool, extra: &[String]) -> Result<()> {
    let data = probe(&require_file(input)?)?;
    if data.audio().is_none() {
        bail!("No audio in {input}.");
    }
    let picture = data.streams.iter().find(|s| s.codec_type == "video" && s.disposition.attached_pic == 0);
    let mut args: Vec<String> = before_input.to_vec();
    args.extend(strings!["-i", input]);
    args.extend(extra.iter().cloned());
    if let Some(picture) = picture.filter(|_| !has_extension(output, SOUND_FILES)) {
        args.extend(strings!["-map", "0:v:0", "-map", "0:a:0"]);
        args.extend(picture_args(picture, output, copy));
    } else if picture.is_some() {
        args.extend(strings!["-map", "0:a:0", "-vn"]);
    }
    if !filter.is_empty() {
        args.extend(strings!["-filter:a", filter]);
    }
    args.extend(sound_codec(output));
    args.push(output.to_string());
    ffmpeg(&args)
}

// How a video's picture goes into the output of a sound edit: copied when the container takes it as it is
// (and copy is allowed), else encoded so every player plays it (8-bit 4:2:0, even size).
fn picture_args(picture: &Stream, output: &str, copy: bool) -> Vec<String> {
    let codec = picture.codec_name.as_str();
    let pix = picture.pix_fmt.as_deref().unwrap_or("");
    let fits = if has_extension(output, &["mkv"]) {
        true
    } else if has_extension(output, &["webm"]) {
        ["vp8", "vp9", "av1"].contains(&codec)
    } else {
        has_extension(output, &["mp4", "m4v", "mov"]) && ["h264", "hevc", "av1"].contains(&codec) && !pix.contains("10") && !pix.starts_with("yuv444")
    };
    if copy && fits {
        strings!["-c:v", "copy"]
    } else {
        let mut args = strings!["-vf", "crop=trunc(iw/2)*2:trunc(ih/2)*2,format=yuv420p"];
        args.extend(video_encoder(output, false, false));
        args
    }
}

// The sound encoder for an output: AAC 192k in video files, Opus in .webm, 16-bit for .wav, ffmpeg's choice otherwise.
fn sound_codec(output: &str) -> Vec<String> {
    if has_extension(output, &["webm"]) {
        strings!["-c:a", "libopus", "-b:a", "160k"]
    } else if has_extension(output, &["mp4", "m4v", "mov", "m4a"]) {
        strings!["-c:a", "aac", "-b:a", "192k"]
    } else if has_extension(output, &["wav"]) {
        strings!["-c:a", "pcm_s16le"]
    } else {
        Vec::new()
    }
}

/// Keep only the part between start and end (in seconds). ffmpeg jumps straight to the start (fast on long files).
pub fn trim(input: &str, output: &str, start: f64, end: f64) -> Result<()> {
    if start < 0.0 {
        bail!("--start must be 0 or more.");
    }
    if end <= start {
        bail!("--end must be bigger than --start.");
    }
    let length = info(input)?.duration;
    if start >= length {
        bail!("--start {start} is after the end of the sound ({}s).", round(length));
    }
    edit_sound(input, output, &strings!["-ss", start], "", false, &strings!["-t", end.min(length) - start])
}

/// Change the loudness: 2 = twice as loud, 0.5 = half as loud. Louder sound never clips: a limiter holds the
/// peaks just under the top (-0.3 dB) instead of cutting them flat.
pub fn volume(input: &str, output: &str, factor: f64) -> Result<()> {
    if !(0.0..=100.0).contains(&factor) {
        bail!("--factor must be 0 to 100.");
    }
    let limiter = if factor > 1.0 { ",alimiter=limit=0.966:level=false:latency=1" } else { "" };
    edit_sound(input, output, &[], &format!("volume={factor}{limiter}"), true, &[])
}

/// The loudest sample of a sound in dB (0 = the top, where it clips).
pub fn peak_db(input: &str) -> Result<f64> {
    let log = analyze(input, "audio", "volumedetect")?;
    Ok(regex::Regex::new(r"max_volume: (-?[\d.]+|-inf) dB")?.captures(&log).map_or(-100.0, |found| if &found[1] == "-inf" { -100.0 } else { js_number(&found[1]) }))
}

/// Fade in at the start and/or fade out at the end (in seconds).
pub fn fade(input: &str, output: &str, fade_in: f64, fade_out: f64) -> Result<()> {
    if fade_in == 0.0 && fade_out == 0.0 {
        bail!("Give --in, --out, or both.");
    }
    if fade_in < 0.0 || fade_out < 0.0 {
        bail!("--in and --out are seconds, 0 or more.");
    }
    let mut filters = Vec::new();
    if fade_in != 0.0 {
        filters.push(format!("afade=t=in:st=0:d={fade_in}"));
    }
    if fade_out != 0.0 {
        let start = (info(input)?.duration - fade_out).max(0.0);
        filters.push(format!("afade=t=out:st={start}:d={fade_out}"));
    }
    edit_sound(input, output, &[], &filters.join(","), true, &[])
}

/// Faster or slower, keeping the pitch. 2 = twice as fast, 0.5 = half speed.
pub fn speed(input: &str, output: &str, factor: f64) -> Result<()> {
    if !(0.5..=100.0).contains(&factor) {
        bail!("--factor must be between 0.5 and 100.");
    }
    edit_sound(input, output, &[], &format!("atempo={factor}"), true, &[])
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
    edit_sound(input, output, &[], &filter, true, &[])
}

/// Play backwards.
pub fn reverse(input: &str, output: &str) -> Result<()> {
    edit_sound(input, output, &[], "areverse", true, &[])
}

/// Make the loudness even and standard for online video: -14 LUFS, peaks below -1.5 dB (see `normalize_to`).
pub fn normalize(input: &str, output: &str) -> Result<Answer> {
    normalize_to(input, output, -14.0, -1.5)
}

/// Make the loudness `lufs` (-14 online video, -16 podcasts, -23 broadcast) with true peaks below `peak` dB.
/// The sound is measured, turned up or down by the difference, and a true-peak limiter (at 4x the sample rate)
/// holds the peaks 0.5 dB under `peak`, so they stay under it after AAC/MP3 encoding too. A sound with a few loud
/// bangs is limited, never left quieter than asked. The result is measured: Answers { lufs (the input's loudness),
/// before, after, peak (after, dBTP), reached } and a warning when it ends up more than 1 LU from the target.
/// Silence (quieter than -60 LUFS) is left as it is. A video keeps its picture as it is.
pub fn normalize_to(input: &str, output: &str, lufs: f64, peak: f64) -> Result<Answer> {
    if !(-40.0..=-5.0).contains(&lufs) {
        bail!("--lufs is -40 to -5 (-14 online video, -16 podcasts, -23 broadcast).");
    }
    if !(-9.0..=0.0).contains(&peak) {
        bail!("--peak is -9 to 0 dB (true peak).");
    }
    let before = crate::areas::listen::loudness(input)?;
    if before.lufs <= -60.0 {
        edit_sound(input, output, &[], "aresample=48000", true, &[])?;
        return answer(json!({ "lufs": before.lufs, "before": before.lufs, "after": before.lufs, "peak": before.peak, "reached": false, "warning": "The sound is silent (or too short to measure), so it was left as it is." }));
    }
    let level = |gain: f64, ceiling: f64| {
        let limit = 10f64.powf(ceiling / 20.0);
        format!("aformat=sample_fmts=flt,volume={}dB,aresample=192000,alimiter=limit={limit:.4}:level=false:latency=1,aresample=48000", round_to(gain, 2))
    };
    // When a few loud bangs set the measured loudness, limiting them lowers it: the gain is found by measuring
    // the limited sound (quick, nothing is written) until it lands on the target.
    let mut ceiling = peak - 0.5;
    let mut gain = lufs - before.lufs;
    let integrated = regex::Regex::new(r"I:\s+(-?[\d.]+) LUFS")?;
    for _ in 0..5 {
        let log = analyze(input, "audio", &format!("{},ebur128", level(gain, ceiling)))?;
        let summary = &log[log.rfind("Summary:").unwrap_or(0)..];
        let measured = integrated.captures(summary).map_or(lufs, |c| js_number(&c[1]));
        if (measured - lufs).abs() <= 0.3 || gain >= 40.0 {
            break;
        }
        gain = (gain + lufs - measured).min(40.0);
    }
    edit_sound(input, output, &[], &level(gain, ceiling), true, &[])?;
    let mut after = crate::areas::listen::loudness(output)?;
    // Lossy encoders (AAC, MP3) can push dense music's peaks up by a decibel or more: lower the ceiling by that much.
    for _ in 0..3 {
        if after.peak <= peak {
            break;
        }
        ceiling -= after.peak - peak + 0.2;
        edit_sound(input, output, &[], &level(gain, ceiling), true, &[])?;
        after = crate::areas::listen::loudness(output)?;
    }
    let reached = (after.lufs - lufs).abs() <= 1.0;
    let mut result = json!({ "lufs": before.lufs, "before": before.lufs, "after": after.lufs, "peak": after.peak, "reached": reached });
    if !reached {
        result["warning"] = json!(format!("It ended at {} LUFS, not {lufs}: the sound is very peaky. Try sound fx --voice podcast (a compressor) first.", after.lufs));
    }
    answer(result)
}

/// Repeat the sound `times` times in a row.
pub fn repeat(input: &str, output: &str, times: f64) -> Result<()> {
    if times < 1.0 || times.fract() != 0.0 {
        bail!("--times must be a whole number, 1 or more.");
    }
    ffmpeg(&strings!["-stream_loop", times - 1.0, "-i", input, output])
}

/// Make a steady sound (waves, wind, a room) last `seconds` by repeating it. Each repeat melts into the next, so no seam is heard.
pub fn lengthen(input: &str, output: &str, seconds: f64) -> Result<()> {
    let length = info(input)?.duration;
    let melt = (length / 4.0).min(2.0);
    let copies = ((seconds - melt) / (length - melt)).ceil().max(1.0) as usize;
    let labels: String = (0..copies).map(|n| format!("[copy{n}]")).collect();
    let mut graph = format!("[0:a]asplit={copies}{labels}");
    let mut last = "copy0".to_string();
    for n in 1..copies {
        graph += &format!(";[{last}][copy{n}]acrossfade=d={melt}:c1=qsin:c2=qsin[joined{n}]");
        last = format!("joined{n}");
    }
    graph += &format!(";[{last}]atrim=0:{seconds},afade=t=out:st={}:d=0.05[out]", (seconds - 0.05).max(0.0)); // (a cut would click)
    ffmpeg(&strings!["-i", input, "-filter_complex", graph, "-map", "[out]", "-ar", RATE, output])
}

/// Play sounds one after another.
pub fn concat(inputs: &[String], output: &str) -> Result<()> {
    if inputs.len() < 2 {
        bail!("Give at least 2 inputs.");
    }
    for input in inputs {
        info(&require_file(input)?)?;
    }
    // Give every input the same sample rate (48000, like the rest of joEdit) and channels so they can be joined.
    let mut parts: Vec<String> = (0..inputs.len()).map(|n| format!("[{n}:a]aresample={RATE},{STEREO}[a{n}]")).collect();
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
    // Above half the sample rate a tone folds back to a wrong, lower pitch.
    if !(1.0..=f64::from(RATE) / 2.0).contains(&frequency) {
        bail!("--frequency is 1 to {} Hz (people hear about 20 to 20000).", RATE / 2);
    }
    ffmpeg(&strings!["-f", "lavfi", "-i", format!("sine=frequency={frequency}:sample_rate={RATE}:duration={duration}"), output])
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
        ffmpeg(&strings!["-i", raw, "-filter:a", format!("volume={}dB", round(-3.0 - peak_db(&raw)?)), output])
    })?;
    answer(json!({ "type": kind, "duration": length }))
}

// ---------- Sounds from a description (AI models on the audio engine) ----------

/// What to make. duration: seconds (default 3). seed: the same seed and prompt give the same sound again.
/// model: "sfx" (the best match, about half a minute), "stable-audio" (a few seconds, up to 2 minutes long, licence with
/// conditions) or "auto" (the first of them that is installed and can make it this long).
#[derive(Debug, Clone, Default)]
pub struct GenerateSound {
    pub prompt: String,
    pub duration: Option<f64>,
    pub seed: Option<f64>,
    pub model: Option<String>,
}

// The models that make sounds, the one "auto" prefers first: (name, the engine's name for it, the longest sound in seconds).
const SOUND_MODELS: &[(&str, &str, f64)] = &[("sfx", "moss_soundeffect", 30.0), ("stable-audio", "stable_audio", 120.0)];

/// Can `generate` run here: { installed, engine, install, secondsPerItem (the last sound made on this computer) }.
pub fn can_generate() -> Value {
    let found = SOUND_MODELS.iter().find(|(name, ..)| require_audio_model(name).is_ok()).map(|(name, ..)| *name);
    json!({
        "installed": found.is_some(),
        "engine": found.unwrap_or("sfx"),
        "install": format!("{CLI} install sfx"),
        "secondsPerItem": found.map(|name| seconds_last_time(&format!("sound {name}"))),
    })
}

/// The longest sound `generate` makes here in one go, in seconds (`lengthen` makes a longer one of it).
pub fn longest_generated() -> f64 {
    SOUND_MODELS.iter().filter(|(name, ..)| is_model_installed(name)).map(|(.., longest)| *longest).fold(SOUND_MODELS[0].2, f64::max)
}

/// Make a sound effect or an ambience from a description. Its loudest moment is at -3 dB, like `sfx`.
/// Answers { model, prompt, duration, seed, hit, match?, seconds }. hit: when the loudest moment starts, so an
/// effect lands on a cut at `cut - hit`. match: how well it fits the description (-1 to 1, needs the sounds model).
pub fn generate(output: &str, options: &GenerateSound) -> Result<Answer> {
    let prompt = options.prompt.trim();
    if prompt.is_empty() {
        bail!("Describe the sound with --prompt, e.g. --prompt \"dough slapped on a steel table, close, heavy\".");
    }
    let wanted = options.model.as_deref().unwrap_or("auto");
    let duration = options.duration.unwrap_or(3.0);
    let model = match wanted {
        "auto" => {
            let installed = || SOUND_MODELS.iter().filter(|(name, ..)| is_model_installed(name));
            installed().find(|(.., longest)| duration <= *longest).or_else(|| installed().next()).or(SOUND_MODELS.first())
        }
        name => SOUND_MODELS.iter().find(|(n, ..)| *n == name),
    };
    let Some(&(model, family, longest)) = model else { bail!("Unknown model \"{wanted}\". Models: auto, sfx, stable-audio.") };
    if !(0.2..=longest).contains(&duration) {
        bail!("--duration is 0.2 to {longest} seconds with the {model} model. For a longer ambience, repeat one: {CLI} sound loop, or \"loop\" in a sound timeline or movie.");
    }
    let seed = options.seed.map_or_else(|| (random_u64() % 1_000_000) as f64, f64::floor);
    if seed < 0.0 {
        bail!("--seed is 0 or more.");
    }
    let started = std::time::Instant::now();
    with_temp_dir(|folder| {
        let raw = file_in(folder, "raw.wav");
        // At least a second: the models know few shorter sounds.
        let length = duration.max(1.0);
        let mut args = strings!["--text", prompt, "--seed", seed, "--out", raw];
        // MOSS in 25 steps, not its own 100: a quarter of the time, and it matches the words as well.
        args.extend(if model == "sfx" { strings!["--request-option", format!("duration_sec={length}"), "--request-option", "num_steps=25"] } else { strings!["--duration-seconds", length] });
        let note = run_audio_engine(model, family, "gen", &args)?;
        // A sound shorter than the model made is the part with its hit, wherever the model put it.
        let start = if duration < length { (hit_time(&mono_of(&raw)?) - 0.02).clamp(0.0, length - duration) } else { 0.0 };
        // A cut in the middle of a sound would click: the last moment fades out.
        let fade = (duration * 0.1).min(0.05);
        let cut = file_in(folder, "cut.wav");
        ffmpeg(&strings!["-ss", start, "-t", duration, "-i", raw, "-af", format!("{}afade=t=out:st={}:d={fade}", if start > 0.0 { "afade=t=in:d=0.005," } else { "" }, duration - fade), "-ar", RATE, cut])?;
        // Levelled by what is kept, not by what was cut off.
        let gain = -3.0 - peak_db(&cut)?;
        if gain > 60.0 {
            bail!("The model made silence. Try another --seed, or describe what makes the sound, on what, and how close.");
        }
        ffmpeg(&strings!["-i", cut, "-af", format!("volume={gain}dB"), output])?;
        let seconds = started.elapsed().as_secs_f64();
        remember_seconds(&format!("sound {model}"), seconds);
        let mut made = answer(json!({ "model": model, "prompt": prompt, "duration": round(duration), "seed": seed, "hit": round(hit_time(&mono_of(output)?)), "seconds": round_to(seconds, 1) }))?;
        if is_model_installed("sounds") {
            made.insert("match".into(), crate::areas::listen::find(output, prompt, 1, 4.0)?["matches"][0]["score"].clone());
        }
        if let Some(note) = note {
            made.insert("note".into(), json!(note));
        }
        Ok(made)
    })
}

// When the loudest moment of a sound (mono, 48000 per second) starts: from the loudest 10 ms, back to where it rose.
fn hit_time(audio: &[f32]) -> f64 {
    let step = RATE as usize / 100;
    let levels: Vec<f32> = audio.chunks(step).map(|c| c.iter().fold(0.0f32, |most, v| most.max(v.abs()))).collect();
    let loudest = levels.iter().copied().fold(0.0f32, f32::max);
    let mut at = levels.iter().position(|level| *level == loudest).unwrap_or(0);
    while at > 0 && levels[at - 1] > loudest * 0.25 {
        at -= 1;
    }
    at as f64 / 100.0
}

// ---------- Mixing helpers ----------

/// Mix music under a voice and turn the music down whenever the voice speaks ("ducking").
/// The music starts dipping just before each sentence and stays down through short pauses.
/// amount: exactly how many dB the music goes down (6 = a little, 20 = a lot); None: as far as the voice needs, at least 12.
pub fn duck(music: &str, voice: &str, output: &str, amount: Option<f64>) -> Result<Mixed> {
    let clips = [Clip { file: music.into(), role: Some("music".into()), ..Clip::default() }, Clip { file: voice.into(), role: Some("voice".into()), ..Clip::default() }];
    mix_clips(&clips, output, &MixOptions { duck: amount, length: None })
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
    if !(1.0..=40.0).contains(&amount) {
        bail!("--amount is 1 (gentle) to 40 (strong), in dB.");
    }
    // The noise is measured in the quietest half second (a pause between words, where only the noise is).
    let audio = crate::areas::listen::mono_samples(input, 16000, 0.0, None)?;
    let (start, end, level) = quietest_stretch(&audio, 0.5);
    let noise_floor = round_to((20.0 * level.max(1e-5).log10()).clamp(-80.0, -20.0), 1);
    let hum = hum_frequency(&audio[(start * 16000.0) as usize..((end * 16000.0) as usize).min(audio.len())]);
    // Mains hum (50 or 60 Hz and its overtones) is notched out; denoising alone barely touches it.
    let notches: String = hum.map(|f0| (1..=4).map(|k| format!(",equalizer=f={}:t=q:w=12:g=-30", f0 * f64::from(k))).collect()).unwrap_or_default();
    // afftdn's floor sits a little above the measured noise, with a fixed (not tracked) floor: then --amount works
    // all the way (20 takes a pause's hiss down about 19 dB, 40 about 30) and speech keeps its level.
    // (With the floor at the measured level and tracking on, it stopped at about 4 dB whatever the amount.)
    let floor = round_to((noise_floor + 8.0).clamp(-80.0, -20.0), 1);
    edit_sound(input, output, &[], &format!("afftdn=nr={amount}:nf={floor}:tn=0{notches}"), true, &[])?;
    answer(json!({ "noiseFloor": noise_floor, "measuredAt": [round(start), round(end)], "hum": hum }))
}

// The quietest `seconds` of 16 kHz sound (10 ms steps): its start, end and loudness (RMS).
fn quietest_stretch(audio: &[f32], seconds: f64) -> (f64, f64, f64) {
    let total = audio.len() as f64 / 16000.0;
    if total <= seconds * 2.0 {
        let rms = (audio.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / audio.len().max(1) as f64).sqrt();
        return (0.0, total, rms);
    }
    let steps: Vec<f64> = audio.chunks(160).map(|c| c.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / c.len() as f64).collect();
    let width = (seconds * 100.0) as usize;
    let mut sum: f64 = steps[..width].iter().sum();
    let (mut best, mut best_sum) = (0, f64::INFINITY);
    for k in 0..=steps.len() - width {
        if k > 0 {
            sum += steps[k + width - 1] - steps[k - 1];
        }
        // Digital silence (all zeros, e.g. a padded start) is not noise: skip it.
        if sum < best_sum && sum > 1e-12 * width as f64 {
            (best, best_sum) = (k, sum);
        }
    }
    let start = best as f64 / 100.0;
    (start, start + seconds, (best_sum.max(0.0) / width as f64).sqrt())
}

// Mains hum in a stretch of 16 kHz sound: 50 or 60 Hz when that line stands 12 dB above its neighbours.
fn hum_frequency(audio: &[f32]) -> Option<f64> {
    const SIZE: usize = 16384; // about 1 Hz per bin
    if audio.len() < 4096 {
        return None;
    }
    let mut block: Vec<Complex<f64>> =
        (0..SIZE).map(|i| Complex::from(audio.get(i).map_or(0.0, |v| f64::from(*v)) * (0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / SIZE as f64).cos()))).collect();
    FftPlanner::new().plan_fft_forward(SIZE).process(&mut block);
    let power = |hz: f64| {
        let bin = (hz * SIZE as f64 / 16000.0).round() as usize;
        (bin.saturating_sub(1)..=bin + 1).map(|b| block[b].norm_sqr()).fold(0.0, f64::max)
    };
    let stands_out = |hz: f64| {
        let around = [hz - 8.0, hz - 6.0, hz + 6.0, hz + 8.0].iter().map(|f| power(*f)).sum::<f64>() / 4.0;
        power(hz) / around.max(1e-20)
    };
    let (fifty, sixty) = (stands_out(50.0), stands_out(60.0));
    let best = if sixty >= fifty { (60.0, sixty) } else { (50.0, fifty) };
    (best.1 > 10f64.powf(1.2)).then_some(best.0)
}

/// Turn bass and treble up or down, in dB (e.g. bass 4, treble -2). A video input keeps its picture.
pub fn eq(input: &str, output: &str, bass: f64, treble: f64) -> Result<()> {
    if bass == 0.0 && treble == 0.0 {
        bail!("Give --bass, --treble, or both (in dB, e.g. 4 or -3).");
    }
    if !(-24.0..=24.0).contains(&bass) || !(-24.0..=24.0).contains(&treble) {
        bail!("--bass and --treble are -24 to 24 dB.");
    }
    edit_sound(input, output, &[], &format!("bass=g={bass},treble=g={treble},alimiter=limit=0.966:level=false:latency=1"), true, &[])
}

/// Change format based on the output file extension (e.g. .wav → .mp3).
pub fn convert(input: &str, output: &str) -> Result<()> {
    edit_sound(input, output, &[], "", true, &[])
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
            Command::new("volume <input> <output> --factor N (2 = louder, 0.5 = quieter; never clips)", |a| {
                let (input, output) = in_out(a)?;
                volume(&input, &output, number_flag(a, "factor")?)?;
                answer(json!({ "peak": peak_db(&output)? }))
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
            Command::new("normalize <input> <output> [--lufs -14] [--peak -1.5]  (-14 online video, -16 podcasts, -23 broadcast)", |a| {
                let (input, output) = in_out(a)?;
                normalize_to(&input, &output, optional_number_flag(a, "lufs", -14.0)?, optional_number_flag(a, "peak", -1.5)?)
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
                r#"timeline <clips.json> <output> [--duck DB] [--length SECONDS]  (clips: [{"file","at","from","to","volume","fadeIn","fadeOut","loop","pan","reverb","role":"voice|music|ambience|effect"}]; music and ambience dip as far as a voice needs, --duck: music by exactly DB)"#,
                |a| {
                    let (input, output) = in_out(a)?;
                    answer(timeline(&input, &output, &MixOptions { duck: a.number("duck")?, length: a.number("length")? })?)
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
            "generate",
            Command::new(r#"generate <output.wav> --prompt "dough slapped on a steel table, close, heavy" [--duration 3] [--seed N] [--model auto|sfx|stable-audio]  (any effect or ambience, about half a minute each; needs: install sfx. stable-audio takes seconds: install stable-audio)"#, |a| {
                if a.arg(0).is_empty() {
                    bail!("Missing output path.");
                }
                let options = GenerateSound { prompt: a.flag("prompt").unwrap_or("").to_string(), duration: a.number("duration")?, seed: a.number("seed")?, model: a.flag_string("model") };
                generate(a.arg(0), &options)
            }),
        ),
        (
            "duck",
            Command::new("duck <music> <voice> <output> [--amount DB]  (music dips while the voice speaks: as far as the voice needs, 12 dB or more, or exactly --amount)", |a| {
                if a.positional.len() < 3 {
                    bail!("Give music, voice and output.");
                }
                answer(duck(a.arg(0), a.arg(1), a.arg(2), a.number("amount")?)?)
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
