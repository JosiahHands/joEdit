//! Video editing with joEdit's FFmpeg 8 (the ffmpeg add-on): trim, resize, crop, join, fades, overlays, text, color grades and
//! film effects, captions, jump cuts, filler removal, face blurring, subject-following reframes, AI upscaling and
//! interpolation (assets) and AI video generation (videogen pack).
//!
//! CLI:     joedit video <command> <input> <output> [--flags]
//! Library: joedit::areas::video::trim(...)

use crate::areas::voice::{TalkOptions, talk};
use crate::areas::{fx, graphics, listen, look, sound};
use crate::core::gpu::{self, Layer, Picture, Place, Shader};
use crate::core::shared::*;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;
use std::sync::LazyLock;
use std::time::{Instant, UNIX_EPOCH};

/// Duration, size, frame rate and whether there is sound, plus the details that decide how a video is edited:
/// the exact frame rate (`rate`, e.g. "30000/1001"), the average rate and whether it changes (`vfr`, phone footage),
/// HDR (`hdr`: iPhone HLG or PQ footage, turned into normal colours by every video command), the codecs and pixel format.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoInfo {
    pub duration: f64, // seconds
    pub width: u32,
    pub height: u32,
    #[serde(serialize_with = "rounded")]
    pub fps: f64, // frames per second (exact; shown rounded); the exact fraction is `rate`
    pub has_audio: bool,
    pub rate: String, // the exact frame rate as a fraction ("30000/1001"); ffmpeg filters use this
    #[serde(serialize_with = "rounded")]
    pub avg_fps: f64,  // the average frame rate, exact (lower than fps when the rate changes); shown rounded
    pub vfr: bool,     // the frame rate changes (phone footage): edits make it steady
    pub hdr: bool,     // HDR (HLG or PQ): edits turn it into normal BT.709 colours
    pub codec: String, // e.g. "h264" ("" for a sound file)
    pub pix_fmt: String,
    pub audio_codec: String, // e.g. "aac" ("" when there is no sound)
    #[serde(skip)]
    pub picture_duration: f64, // how long the picture lasts (the sound can be longer); 0 when unknown
}

// Frame rates are kept exact and only rounded when shown (JSON).
fn rounded<S: serde::Serializer>(value: &f64, serializer: S) -> std::result::Result<S::Ok, S::Error> {
    serializer.serialize_f64(round(*value))
}

// A fraction like "30000/1001" as a number (0 when it is not one).
fn fraction(text: &str) -> f64 {
    let mut parts = text.split('/').map(js_number);
    let (num, den) = (parts.next().unwrap_or(0.0), parts.next().unwrap_or(1.0));
    if den != 0.0 && num.is_finite() && num > 0.0 { num / den } else { 0.0 }
}

/// Duration, size, frame rate and whether there is sound (see `VideoInfo`). All from shared's probe.
pub fn info(input: &str) -> Result<VideoInfo> {
    let data = probe(input)?;
    let video = data.video();
    let rate = video.map(|v| v.r_frame_rate.clone()).filter(|r| fraction(r) > 0.0).unwrap_or_else(|| "0/1".to_string());
    let fps = fraction(&rate);
    Ok(VideoInfo {
        duration: data.duration(),
        width: video.map(|v| v.width).unwrap_or(0),
        height: video.map(|v| v.height).unwrap_or(0),
        fps,
        has_audio: data.audio().is_some(),
        avg_fps: video.map(Stream::avg_fps).filter(|a| *a > 0.0).unwrap_or(fps),
        // Phone footage: the average rate is clearly below the stated one.
        vfr: video.is_some_and(Stream::is_vfr),
        hdr: video.is_some_and(Stream::is_hdr),
        codec: video.map(|v| v.codec_name.clone()).unwrap_or_default(),
        pix_fmt: video.and_then(|v| v.pix_fmt.clone()).unwrap_or_default(),
        audio_codec: data.audio().map(|a| a.codec_name.clone()).unwrap_or_default(),
        picture_duration: video.and_then(|v| v.duration).unwrap_or(0.0),
        rate,
    })
}

// ---------- How every video command writes ----------
// Every video joEdit writes plays everywhere (QuickTime, Safari, phones, TVs, browsers): 8-bit 4:2:0 H.264 with
// an even width and height (or VP9 in .webm), BT.709 colours (HDR footage is tone-mapped first), the moov atom at
// the front (+faststart) and shared's final quality (FINAL_PRESET, FINAL_CRF). Commands that change nothing in the
// picture copy it when the container allows.

// The filters at the start of every picture chain: HDR footage (iPhone HLG, PQ) becomes normal BT.709 colours
// with shared's HDR_TO_SDR (the same tone-map as every other joEdit output), so it is not washed out and grey,
// and phone footage whose frame rate changes (vfr) gets a steady one (its stated rate), which every editor and
// player handles. Empty for normal video. Ends with "," when not empty.
fn first_filters(source: &VideoInfo) -> String {
    let hdr = if source.hdr { format!("{HDR_TO_SDR},") } else { String::new() };
    let steady = if source.vfr { format!("fps={},", edit_rate(source)) } else { String::new() };
    format!("{hdr}{steady}")
}

// The usual frame rates of cameras, phones and screens.
const STANDARD_RATES: &[&str] = &["24000/1001", "24", "25", "30000/1001", "30", "48", "50", "60000/1001", "60", "120"];

// The standard frame rate nearest to `fps`.
fn standard_rate(fps: f64) -> String {
    let rate = STANDARD_RATES.iter().min_by(|a, b| (fraction(a) - fps).abs().total_cmp(&(fraction(b) - fps).abs()));
    rate.map_or_else(|| "30".to_string(), |r| r.to_string())
}

// The steady rate an edit of phone footage whose rate changes gets: the rate the phone states (30 or 60, so fast
// moments stay smooth), or the standard rate nearest its average when the stated one is not a usual rate.
fn edit_rate(source: &VideoInfo) -> String {
    if STANDARD_RATES.iter().any(|r| (fraction(r) - source.fps).abs() < 0.01) { source.rate.clone() } else { standard_rate(source.avg_fps) }
}

/// The frame rate an edit reads and writes a video at: its own, or a steady one when it changes (see edit_rate).
pub fn edit_fps(source: &VideoInfo) -> f64 {
    let rate = if source.vfr { fraction(&edit_rate(source)) } else { source.fps };
    if rate > 0.0 { rate } else { 30.0 }
}

// The filters at the end of every picture chain, for this output: an even size and 8-bit 4:2:0 for videos
// (players refuse odd sizes, 10-bit and 4:4:4 H.264), a colour palette for a GIF, nothing for a picture. A .webm
// gets its BT.709 tags on the frames (VP9 keeps only the colour space from the output flags; WebM then said
// "unknown" for the transfer and primaries).
fn last_filters(output: &str) -> &'static str {
    if has_extension(output, &["gif"]) {
        "split[pa][pb];[pa]palettegen[pal];[pb][pal]paletteuse"
    } else if has_extension(output, PICTURE_TYPES) {
        "null"
    } else if has_extension(output, &["webm"]) {
        "crop=trunc(iw/2)*2:trunc(ih/2)*2,format=yuv420p,setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709:range=tv"
    } else {
        "crop=trunc(iw/2)*2:trunc(ih/2)*2,format=yuv420p"
    }
}

// A whole -vf chain: HDR conversion, the command's filters (may be empty), then the output's end filters.
fn picture_chain(source: &VideoInfo, filters: &str, output: &str) -> String {
    let middle = if filters.is_empty() { String::new() } else { format!("{filters},") };
    format!("{}{middle}{}", first_filters(source), last_filters(output))
}

// Encoder settings for a video output: shared's video_encoder (H.264 FINAL_PRESET at FINAL_CRF with yuv420p and
// +faststart; fast multi-threaded VP9 for .webm). A GIF has its palette in the picture chain and no sound, and a
// still picture is one frame (sound_map leaves the sound out of both).
fn encoder_args(output: &str) -> Vec<String> {
    if has_extension(output, &["gif"]) {
        return strings!["-an", "-loop", "0"];
    }
    if has_extension(output, PICTURE_TYPES) {
        return strings!["-frames:v", "1", "-update", "1"];
    }
    video_encoder(output, false, false)
}

// Sound settings for a video output. filtered: the sound is changed (it must be encoded, with shared's
// audio_encoder: Opus in .webm, AAC in .mp4/.mov); otherwise it is copied when the container takes its codec
// (AAC/MP3 in .mp4/.mov, anything in .mkv, Opus/Vorbis in .webm).
fn sound_args(source: &VideoInfo, output: &str, filtered: bool) -> Vec<String> {
    if !source.has_audio || !takes_audio(output) {
        return Vec::new();
    }
    let codec = source.audio_codec.as_str();
    let copies = if has_extension(output, &["mkv"]) {
        true
    } else if has_extension(output, &["webm"]) {
        ["opus", "vorbis"].contains(&codec)
    } else {
        has_extension(output, &["mp4", "m4v", "mov"]) && ["aac", "mp3", "ac3", "eac3", "alac"].contains(&codec)
    };
    if !filtered && copies { strings!["-c:a", "copy"] } else { audio_encoder(output) }
}

// The first sound track of input 0 for an output that can carry sound (shared's takes_audio); none (-an) for a
// GIF or a still picture.
fn sound_map(output: &str) -> Vec<String> {
    if takes_audio(output) { strings!["-map", "0:a:0?"] } else { strings!["-an"] }
}

// True when the picture can be copied as it is into this output (nothing changes in it).
fn picture_fits(source: &VideoInfo, output: &str) -> bool {
    if source.hdr || source.vfr || source.pix_fmt.contains("10") || source.pix_fmt.starts_with("yuv444") || source.pix_fmt.starts_with("yuv422") {
        return false; // re-encoded so every player can play it
    }
    let codec = source.codec.as_str();
    if has_extension(output, &["mkv"]) {
        true
    } else if has_extension(output, &["webm"]) {
        ["vp8", "vp9", "av1"].contains(&codec)
    } else if has_extension(output, &["mp4", "m4v", "mov"]) {
        ["h264", "hevc", "av1"].contains(&codec) && source.width.is_multiple_of(2) && source.height.is_multiple_of(2)
    } else {
        false
    }
}

// The picture settings for a command that does not change the picture: a copy when it fits, else an encode.
fn copy_or_encode(source: &VideoInfo, output: &str) -> Vec<String> {
    if picture_fits(source, output) {
        strings!["-c:v", "copy"]
    } else {
        let mut args = strings!["-vf", picture_chain(source, "", output)];
        args.extend(encoder_args(output));
        args
    }
}

/// Keep only the part between start and end (in seconds). The cut is frame-exact and fast: ffmpeg jumps to the
/// start instead of decoding everything before it (a cut 50 minutes into a long file starts at once).
pub fn trim(input: &str, output: &str, start: f64, end: f64) -> Result<()> {
    if start < 0.0 {
        bail!("--start must be 0 or more.");
    }
    if end <= start {
        bail!("--end must be bigger than --start.");
    }
    // Starting past the end would make an empty file, so say so instead.
    let source = require_picture(input)?;
    if start >= source.duration {
        bail!("--start {start} is after the end of the input ({}s).", round(source.duration));
    }
    let length = end.min(source.duration) - start;
    let mut args = strings!["-ss", start, "-i", input, "-t", length, "-map", "0:v:0", "-vf", picture_chain(&source, "", output)];
    args.extend(sound_map(output));
    args.extend(encoder_args(output));
    args.extend(sound_args(&source, output, true)); // encoded: the sound is cut to the sample, like the picture
    args.push(output.to_string());
    ffmpeg(&args)
}

// Run a simple picture edit: one -vf filter chain, the first sound track kept (copied when it can be).
fn edit_picture(input: &str, output: &str, filters: &str) -> Result<()> {
    let source = require_picture(input)?;
    let mut args = strings!["-i", input, "-map", "0:v:0", "-vf", picture_chain(&source, filters, output)];
    args.extend(sound_map(output));
    args.extend(encoder_args(output));
    args.extend(sound_args(&source, output, false));
    args.push(output.to_string());
    ffmpeg(&args)
}

/// Resize. Give width, height, or both (0 = not given). With one, the aspect ratio is kept.
pub fn resize(input: &str, output: &str, width: f64, height: f64) -> Result<()> {
    if width == 0.0 && height == 0.0 {
        bail!("Give --width, --height, or both.");
    }
    if width < 0.0 || height < 0.0 {
        bail!("--width and --height must be more than 0.");
    }
    // -2 means "keep aspect ratio, rounded to an even number" (needed by most codecs).
    let size = |n: f64| if n == 0.0 { "-2".to_string() } else { n.to_string() };
    edit_picture(input, output, &format!("scale={}:{}", size(width), size(height)))
}

/// Cut out a rectangle starting at (x, y). It must be inside the frame.
pub fn crop(input: &str, output: &str, x: f64, y: f64, width: f64, height: f64) -> Result<()> {
    let VideoInfo { width: w, height: h, .. } = require_picture(input)?;
    if x < 0.0 || y < 0.0 || width < 2.0 || height < 2.0 {
        bail!("--x and --y must be 0 or more, --width and --height at least 2.");
    }
    if x + width > f64::from(w) || y + height > f64::from(h) {
        bail!("The crop ({width}x{height} at {x},{y}) goes outside the {w}x{h} frame: x + width must be at most {w}, y + height at most {h}.");
    }
    edit_picture(input, output, &format!("crop={width}:{height}:{x}:{y}"))
}

/// Rotate clockwise by 90, 180 or 270 degrees.
pub fn rotate(input: &str, output: &str, degrees: f64) -> Result<()> {
    let filter = match degrees {
        90.0 => "transpose=clock",
        180.0 => "hflip,vflip",
        270.0 => "transpose=cclock",
        _ => bail!("--degrees must be 90, 180 or 270."),
    };
    edit_picture(input, output, filter)
}

/// Mirror the video. direction: "horizontal" (left-right) or "vertical" (top-bottom).
pub fn flip(input: &str, output: &str, direction: &str) -> Result<()> {
    let filter = match direction {
        "horizontal" => "hflip",
        "vertical" => "vflip",
        _ => bail!("--direction must be \"horizontal\" or \"vertical\"."),
    };
    edit_picture(input, output, filter)
}

/// Change playback speed. 2 = twice as fast, 0.5 = half speed. The frame rate stays the clip's own (slow motion
/// repeats frames; for smooth slow motion, run `interpolate` on the result).
pub fn speed(input: &str, output: &str, factor: f64) -> Result<()> {
    if !(0.5..=100.0).contains(&factor) {
        bail!("--factor must be between 0.5 and 100.");
    }
    let source = require_picture(input)?;
    let rate = if source.fps > 0.0 { source.rate.clone() } else { "30".to_string() };
    let filters = format!("setpts=PTS/{factor},fps={rate}");
    let mut args = strings!["-i", input, "-map", "0:v:0", "-vf", picture_chain(&source, &filters, output)];
    args.extend(sound_map(output));
    // Only change the sound's speed when there is sound (a silent video has none); it ends with the picture.
    if source.has_audio && takes_audio(output) {
        args.extend(strings!["-filter:a", format!("{},atrim=end={}", tempo_filter(factor), round_to(source.duration / factor, 4))]);
    }
    args.extend(encoder_args(output));
    args.extend(sound_args(&source, output, true));
    args.push(output.to_string());
    ffmpeg(&args)
}

/// The sound filter for playing at `speed` (1 = normal; "" then): atempo, which takes 0.5 and up per step, so slower
/// chains a few. atempo's overlapping windows put sharp sounds (a clap, a consonant) a little early, about 9 ms of
/// the original's time per step (18 ms at half speed): the sound is delayed by that much, so lip sync holds in slow motion.
pub fn tempo_filter(speed: f64) -> String {
    if speed == 1.0 {
        return String::new();
    }
    let mut steps = Vec::new();
    let mut rest = speed;
    while rest < 0.5 {
        steps.push("atempo=0.5".to_string());
        rest /= 0.5;
    }
    steps.push(format!("atempo={}", round_to(rest, 4)));
    // Measured with flash-and-beep clips: 9.2 ms / speed for one step (0.5 to 4x), 30% more for each further step.
    let early = 9.2 / speed * (1.0 + 0.3 * (steps.len() - 1) as f64);
    format!("{},adelay=delays={}:all=1", steps.join(","), round_to(early, 1))
}

/// Remove the sound.
pub fn mute(input: &str, output: &str) -> Result<()> {
    let source = require_picture(input)?;
    let mut args = strings!["-i", input, "-map", "0:v:0", "-an"];
    args.extend(copy_or_encode(&source, output));
    args.push(output.to_string());
    ffmpeg(&args)
}

/// Save only the sound (format from the output extension, e.g. .mp3 or .wav).
pub fn extract_audio(input: &str, output: &str) -> Result<()> {
    if !info(input)?.has_audio {
        bail!("Input has no audio.");
    }
    ffmpeg(&["-i", input, "-map", "0:a:0", "-vn", output])
}

/// Replace the video's sound with an audio file. Output stops at the shorter of the two.
pub fn add_audio(input: &str, audio: &str, output: &str) -> Result<()> {
    let source = require_picture(input)?;
    if !info(&require_file(audio)?)?.has_audio {
        bail!("\"{audio}\" has no sound to add.");
    }
    let mut args = strings!["-i", input, "-i", audio, "-map", "0:v:0", "-map", "1:a:0"];
    args.extend(copy_or_encode(&source, output));
    let sound = VideoInfo { has_audio: true, audio_codec: info(audio)?.audio_codec, ..source };
    args.extend(sound_args(&sound, output, false));
    args.extend(strings!["-shortest", output]);
    ffmpeg(&args)
}

/// Join videos one after another, at the first one's size (other shapes get bars, never stretched).
/// If any clip has sound, the clips without sound get silence, so no sound is lost.
pub fn concat(inputs: &[String], output: &str) -> Result<()> {
    if inputs.len() < 2 {
        bail!("Give at least 2 inputs.");
    }
    let infos = inputs.iter().map(|input| require_picture(input)).collect::<Result<Vec<_>>>()?;
    // Everything takes the first clip's size and exact frame rate (24000/1001 stays 24000/1001, not 23.98).
    let width = even(f64::from(infos[0].width));
    let height = even(f64::from(infos[0].height));
    let fps = if infos[0].fps > 0.0 { infos[0].rate.clone() } else { "30".to_string() };
    let with_audio = infos.iter().any(|i| i.has_audio) && !has_extension(output, &["gif"]);

    let mut args: Vec<String> = inputs.iter().flat_map(|file| strings!["-i", file]).collect();
    let mut count = inputs.len(); // ffmpeg inputs so far (silences are added after the clips)
    let mut parts: Vec<String> = Vec::new();
    let mut joined = String::new();
    for (n, clip) in infos.iter().enumerate() {
        parts.push(format!(
            "[{n}:v]{}scale={width}:{height}:force_original_aspect_ratio=decrease,pad={width}:{height}:(ow-iw)/2:(oh-ih)/2,setsar=1,fps={fps},format=yuv420p[v{n}]",
            first_filters(clip)
        ));
        joined += &format!("[v{n}]");
        if with_audio {
            let mut source = format!("{n}:a");
            if !clip.has_audio {
                source = format!("{count}:a");
                args.extend(strings!["-f", "lavfi", "-t", clip.duration, "-i", "anullsrc=r=48000:cl=stereo"]);
                count += 1;
            }
            // Same sound format, and exactly as long as the clip's picture, so picture and sound stay together.
            parts.push(format!(
                "[{source}]aresample=48000,{},aformat=sample_fmts=fltp,apad,atrim=end={},asetpts=PTS-STARTPTS[a{n}]",
                sound::STEREO,
                clip.duration
            ));
            joined += &format!("[a{n}]");
        }
    }
    let (a, labels) = if with_audio { (1, "[j][a]") } else { (0, "[j]") };
    parts.push(format!("{joined}concat=n={}:v=1:a={a}{labels}", inputs.len()));
    parts.push(format!("[j]{}[v]", last_filters(output)));
    args.extend(strings!["-filter_complex", parts.join(";"), "-map", "[v]"]);
    if with_audio {
        args.extend(strings!["-map", "[a]"]);
    }
    args.extend(encoder_args(output));
    if with_audio {
        args.extend(sound_args(&VideoInfo { has_audio: true, ..infos[0].clone() }, output, true));
    }
    args.push(output.to_string());
    ffmpeg(&args)
}

// The details of a file that must have a picture (a clear error for a sound file).
fn require_picture(input: &str) -> Result<VideoInfo> {
    let details = info(&require_file(input)?)?;
    if details.width == 0 {
        bail!("\"{input}\" has no picture (it is sound only). For sound, use the sound and listen commands.");
    }
    Ok(details)
}

/// Save the frame at `time` seconds as a picture. A time at (or just before) the end gives the last frame.
pub fn frame(input: &str, output: &str, time: f64) -> Result<()> {
    let source = require_picture(input)?;
    let duration = source.duration;
    if time < 0.0 || time > duration + 0.001 {
        bail!("--time {time} is outside the video (0 to {}s).", round(duration));
    }
    // JPEG wants full-range colours; PNG and the rest take the picture as it is.
    let filters = if has_extension(output, &["jpg", "jpeg"]) { "scale=out_range=pc,format=yuvj420p" } else { "" };
    let chain = picture_chain(&source, filters, output);
    let _ = fs::remove_file(output); // so a missing frame is noticed below
    let frame_length = 1.0 / if source.fps > 0.0 { source.fps } else { 30.0 };
    // The picture can end before the sound: past its end, its last frame is the answer.
    let end = if source.picture_duration > 0.0 { source.picture_duration.min(duration) } else { duration };
    if time > end - 1.5 * frame_length {
        // The last frame: decode the last second and keep overwriting the picture, so the final one stays.
        ffmpeg(&strings!["-ss", (end - 1.0).max(0.0), "-i", input, "-map", "0:v:0", "-vf", chain, "-update", "1", output])?;
    } else {
        ffmpeg(&strings!["-ss", time, "-i", input, "-map", "0:v:0", "-vf", chain, "-frames:v", "1", "-update", "1", output])?;
    }
    if fs::metadata(output).map(|m| m.len()).unwrap_or(0) == 0 {
        bail!("There is no frame at --time {time} (the picture ends earlier). Try a smaller --time.");
    }
    Ok(())
}

/// Fade in from a color at the start and/or out to it at the end, picture and sound together.
pub fn fade(input: &str, output: &str, fade_in: f64, fade_out: f64, color: &str) -> Result<()> {
    if fade_in < 0.0 || fade_out < 0.0 {
        bail!("--in and --out are seconds, 0 or more.");
    }
    if fade_in <= 0.0 && fade_out <= 0.0 {
        bail!("Give --in and/or --out (seconds).");
    }
    let [r, g, b, _] = color_rgba(color)?;
    let color = format!("0x{r:02X}{g:02X}{b:02X}");
    let source = require_picture(input)?;
    let duration = source.duration;
    if fade_in + fade_out > duration {
        bail!("The fades ({}s) are longer than the video ({}s).", fade_in + fade_out, round(duration));
    }
    let mut picture = Vec::new();
    let mut sound = Vec::new();
    if fade_in > 0.0 {
        picture.push(format!("fade=t=in:st=0:d={fade_in}:color={color}"));
        sound.push(format!("afade=t=in:st=0:d={fade_in}"));
    }
    if fade_out > 0.0 {
        let start = round_to(duration - fade_out, 3);
        picture.push(format!("fade=t=out:st={start}:d={fade_out}:color={color}"));
        sound.push(format!("afade=t=out:st={start}:d={fade_out}"));
    }
    let mut args = strings!["-i", input, "-map", "0:v:0", "-vf", picture_chain(&source, &picture.join(","), output)];
    args.extend(sound_map(output));
    if source.has_audio && takes_audio(output) {
        args.extend(strings!["-af", sound.join(",")]);
    }
    args.extend(encoder_args(output));
    args.extend(sound_args(&source, output, true));
    args.push(output.to_string());
    ffmpeg(&args)
}

/// Play backwards, picture and sound. Long videos are reversed 5 seconds at a time, so memory stays small.
pub fn reverse(input: &str, output: &str) -> Result<()> {
    let source = require_picture(input)?;
    let VideoInfo { duration, has_audio, .. } = source;
    let sound = if has_audio { strings!["-af", "areverse"] } else { vec![] };
    if duration <= 10.0 {
        let mut args = strings!["-i", input, "-map", "0:v:0", "-vf", picture_chain(&source, "reverse", output)];
        args.extend(sound_map(output));
        if takes_audio(output) {
            args.extend(sound);
        }
        args.extend(encoder_args(output));
        args.extend(sound_args(&source, output, true));
        args.push(output.to_string());
        return ffmpeg(&args);
    }
    with_temp_dir(|folder| {
        // Each piece reversed (near-lossless, so the final encode is the only real one), then joined last piece first.
        let mut pieces = Vec::new();
        let mut start = 0.0;
        while start < duration {
            let piece = file_in(folder, &format!("piece-{}.mkv", pieces.len()));
            let mut args = strings!["-ss", start, "-t", "5", "-i", input, "-map", "0:v:0", "-map", "0:a:0?", "-vf", format!("{}reverse", first_filters(&source))];
            args.extend(sound.clone());
            args.extend(strings!["-c:v", "libx264", "-crf", "10", "-preset", "veryfast", "-pix_fmt", "yuv420p"]);
            if has_audio {
                args.extend(strings!["-c:a", "pcm_s16le"]);
            }
            args.push(piece.clone());
            ffmpeg(&args)?;
            pieces.push(piece);
            start += 5.0;
        }
        let list = file_in(folder, "list.txt");
        let lines: Vec<String> = pieces.iter().rev().map(|piece| concat_line(piece)).collect();
        fs::write(&list, lines.join("\n"))?;
        let rate = if source.fps > 0.0 { source.rate.clone() } else { "30".to_string() };
        let mut args = strings!["-f", "concat", "-safe", "0", "-i", list, "-vf", format!("fps={rate},{}", last_filters(output))];
        args.extend(encoder_args(output));
        args.extend(sound_args(&VideoInfo { audio_codec: "pcm_s16le".into(), ..source.clone() }, output, true));
        args.push(output.to_string());
        ffmpeg(&args)
    })
}

/// Calm down shaky handheld video. strength 0..1: how big a shake to remove. zoom: how much to enlarge to
/// hide the moving edges (0 keeps the edges, filled in by mirroring).
pub fn stabilize(input: &str, output: &str, strength: f64, zoom: f64) -> Result<()> {
    let VideoInfo { width, height, .. } = require_picture(input)?;
    if !(0.0..=1.0).contains(&strength) {
        bail!("--strength is 0..1.");
    }
    if !(0.0..=0.5).contains(&zoom) {
        bail!("--zoom is 0..0.5 (0.05 = 5% bigger).");
    }
    // Pixels of shake to look for: 16, 32 (the default strength) or 48. deshake searches every block at full size
    // on one thread, so a bigger search costs a lot (64 px took 2.5x as long as 32 px) for shakes rarely that big.
    let search = 16.0 * js_round(1.0 + strength * 2.0);
    let crop = if zoom > 0.0 { format!(",crop=iw/{0}:ih/{0},scale={1}:{2}", 1.0 + zoom, even(f64::from(width)), even(f64::from(height))) } else { String::new() };
    edit_picture(input, output, &format!("deshake=rx={search}:ry={search}:edge=mirror{crop},setsar=1"))
}

/// Where and when a layer shows in `overlay` (x, y: its centre as fractions of the frame; width: fraction of the frame width).
#[derive(Debug, Clone, Default)]
pub struct OverlayOptions {
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub width: Option<f64>,
    pub at: Option<f64>,
    pub duration: Option<f64>,
    pub opacity: Option<f64>,
    pub fade: Option<f64>,
}

/// Put a picture (a logo, a sticker, a see-through PNG) or a video on top of a video.
/// at / duration: when it shows (seconds). fade: seconds to fade in and out. The main video's sound is kept.
pub fn overlay(input: &str, layer: &str, output: &str, options: &OverlayOptions) -> Result<()> {
    let main = require_picture(input)?;
    require_file(layer)?;
    let is_picture = has_extension(layer, &["png", "jpg", "jpeg", "webp", "gif", "bmp", "tif", "tiff"]);
    let at = options.at.unwrap_or(0.0);
    let end = match options.duration.filter(|d| *d != 0.0 && !d.is_nan()) {
        Some(duration) => main.duration.min(at + duration),
        None => main.duration,
    };
    if at >= main.duration {
        bail!("--at {at} is after the end of the video ({}s).", round(main.duration));
    }
    let opacity = options.opacity.unwrap_or(1.0);
    if opacity <= 0.0 || opacity > 1.0 {
        bail!("--opacity is more than 0, up to 1.");
    }
    if at < 0.0 || options.fade.is_some_and(|f| f < 0.0) {
        bail!("--at and --fade are seconds, 0 or more.");
    }
    // A layer the size of the video (a lower third or title from graphics) covers the frame by default;
    // anything else (a logo, a sticker) is 30% of the width. 0 = the layer's own size.
    let layer_info = probe(layer)?;
    let layer_size = layer_info.video().map(|v| (v.width, v.height)).unwrap_or((0, 0));
    // An HDR video on top becomes normal colours too (like the main video), so both match.
    let layer_sdr = if !is_picture && layer_info.video().is_some_and(Stream::is_hdr) { format!("{HDR_TO_SDR},") } else { String::new() };
    let full = layer_size == (main.width, main.height);
    let width = options.width.unwrap_or(if full { 1.0 } else { 0.3 });
    if !(0.0..=1.0).contains(&width) {
        bail!("--width is a part of the video's width, more than 0 up to 1 (0 = the layer's own size).");
    }
    let fade = options.fade.unwrap_or(0.0).min((end - at) / 2.0);
    // A picture is repeated for the whole video; a video layer starts at `at`.
    let source = if is_picture { strings!["-loop", "1", "-t", main.duration, "-i", layer] } else { strings!["-itsoffset", at, "-i", layer] };
    let scale = if width == 0.0 { "scale=iw:ih".to_string() } else { format!("scale={}:-2", even(f64::from(main.width) * width)) };
    let mut look = vec![format!("{layer_sdr}{scale}"), "format=rgba".to_string()];
    if opacity < 1.0 {
        look.push(format!("colorchannelmixer=aa={opacity}"));
    }
    if fade > 0.0 {
        look.push(format!("fade=t=in:st={at}:d={fade}:alpha=1"));
        look.push(format!("fade=t=out:st={}:d={fade}:alpha=1", round_to(end - fade, 3)));
    }
    let x = format!("{}-w/2", f64::from(main.width) * options.x.unwrap_or(0.5));
    let y = format!("{}-h/2", f64::from(main.height) * options.y.unwrap_or(0.5));
    let graph = format!(
        "[0:v]{}null[main];[1:v]{}[layer];[main][layer]overlay=x={x}:y={y}:enable='between(t,{at},{end})':eof_action=pass,{}[v]",
        first_filters(&main),
        look.join(","),
        last_filters(output)
    );
    let mut args = strings!["-i", input];
    args.extend(source);
    args.extend(strings!["-filter_complex", graph, "-map", "[v]"]);
    args.extend(sound_map(output));
    args.extend(encoder_args(output));
    args.extend(sound_args(&main, output, false));
    args.extend(strings!["-t", main.duration, output]);
    ffmpeg(&args)
}

/// Make an animated GIF.
pub fn gif(input: &str, output: &str, fps: f64, width: f64) -> Result<()> {
    let source = require_picture(input)?;
    if fps <= 0.0 || width < 2.0 {
        bail!("--fps must be more than 0 and --width at least 2.");
    }
    let base = format!("{}fps={fps},scale={width}:-1:flags=lanczos", first_filters(&source));
    // Build a color palette first so the GIF looks good.
    let filter = format!("{base},split[a][b];[a]palettegen[p];[b][p]paletteuse");
    ffmpeg(&strings!["-i", input, "-filter_complex", filter, "-an", output])
}

/// When `text` shows: from `at` for `duration` seconds (None = to the end), fading in and out over `fade` seconds.
#[derive(Debug, Clone, Default)]
pub struct TextTiming {
    pub at: Option<f64>,
    pub duration: Option<f64>,
    pub fade: Option<f64>,
}

/// Put text on the video. (x, y) is the top of the text, and its left edge (or centre / right edge with align).
/// The text is drawn with Skia into a see-through picture the size of the video, then laid over it,
/// for the whole video or only from `timing.at` for `timing.duration` seconds, fading in and out.
pub fn text(input: &str, output: &str, words: &str, x: f64, y: f64, style: &TextStyle) -> Result<()> {
    text_timed(input, output, words, x, y, style, &TextTiming::default())
}

/// `text` shown only for a while (see `TextTiming`).
pub fn text_timed(input: &str, output: &str, words: &str, x: f64, y: f64, style: &TextStyle, timing: &TextTiming) -> Result<()> {
    let VideoInfo { width, height, .. } = require_picture(input)?;
    let mut surface = new_surface(width, height)?;
    let style = TextStyle { size: Some(style.size.unwrap_or(32.0)), ..style.clone() };
    draw_text(surface.canvas(), words, x, y, &style)?;
    with_temp_dir(|folder| {
        let picture = file_in(folder, "text.png");
        save_canvas(&mut surface, &picture, 0)?;
        // The picture is the video's size, so it sits exactly over the frame (centre 0.5, 0.5, full width).
        let options = OverlayOptions { x: Some(0.5), y: Some(0.5), width: Some(1.0), at: timing.at, duration: timing.duration, fade: timing.fade, opacity: None };
        overlay(input, &picture, output, &options)
    })
}

// ---------- Looks and film effects (these also work on pictures) ----------

// ---------- Looks (on the graphics chip, in light) ----------
// What films do to footage: light is graded, spills around highlights (halation, diffusion), goes through a film's
// curve and dyes, and gets grain. The film looks are joEdit's own curves in the manner of those stocks, not
// measurements of them.

/// What a look does to footage. The default changes nothing.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Look {
    pub exposure: f64,    // in stops: 1 is twice the light
    pub warmth: f64,      // -1 (blue) to 1 (amber)
    pub tint: f64,        // -1 (green) to 1 (magenta)
    pub curve: [f64; 3],  // the film curve's steepness for red, green and blue: 1.1 is soft, 1.6 hard, 0 no curve
    pub black: [f64; 3],  // the darkest it gets, as light
    pub white: [f64; 3],  // the paper: the brightest it gets, as light
    pub saturation: f64,  // of the dyes: 0 is black and white, 1 as it was
    pub grey: [f64; 3],   // how much red, green and blue make a black and white picture
    pub palette: [Option<[f64; 3]>; 3], // colours (display values) that shadows, middle tones and highlights lean to
    pub palette_strength: f64,
    pub halation: f64,    // 0..1 red light spilling around highlights, from the film's back
    pub diffusion: f64,   // 0..1 a mist filter: highlights bloom, detail softens a little
    pub glow: f64,        // 0..1 the "glow" effect: bright parts shine around them
    pub chromatic: f64,   // pixels of red and blue split, at the frame's own size
    pub sharpen: f64,     // 0..1
    pub vignette: f64,    // 0..1 darker corners
    pub grain: f64,       // 0..1 film grain
    pub lut: Option<String>, // a .cube file, on what comes out of all this but the grain
    pub strength: f64,    // 0..1 how much of the grade (not of vignette, glow, sharpen, chromatic or grain)
}

impl Default for Look {
    fn default() -> Look {
        Look {
            exposure: 0.0,
            warmth: 0.0,
            tint: 0.0,
            curve: [0.0; 3],
            black: [0.0; 3],
            white: [1.0; 3],
            saturation: 1.0,
            grey: [0.2126, 0.7152, 0.0722],
            palette: [None; 3],
            palette_strength: 0.25,
            halation: 0.0,
            diffusion: 0.0,
            glow: 0.0,
            chromatic: 0.0,
            sharpen: 0.0,
            vignette: 0.0,
            grain: 0.0,
            lut: None,
            strength: 1.0,
        }
    }
}

/// The looks by name, with what each is like.
pub const LOOK_NOTES: &[(&str, &str)] = &[
    ("cinematic", "gentle contrast, cool shadows, warm light"),
    ("teal-orange", "the blockbuster: teal shadows, orange skin and lamps"),
    ("noir", "hard black and white"),
    ("vintage", "faded blacks, yellowed whites"),
    ("warm", "an hour later in the day"),
    ("cool", "an overcast morning"),
    ("bleach", "bleach bypass: silver left in, hard and nearly colourless"),
    ("vivid", "strong, clean colour"),
    ("film-print", "a cinema print: deep, rich, creamy whites, a touch of halation"),
    ("film-night", "tungsten film at night: cool shadows, lamps that glow red at the edge"),
    ("film-portrait", "soft portrait negative: low contrast, kind to skin, daylight"),
    ("film-slide", "slide film: clean, saturated, deep blacks"),
    ("film-silver", "black and white film: long greys, soft highlights"),
    ("film-faded", "an old print: milky blacks, warm paper"),
];

/// The look names, for messages.
pub fn look_names() -> Vec<&'static str> {
    LOOK_NOTES.iter().map(|(name, _)| *name).collect()
}

/// A look by name.
pub fn look(name: &str) -> Option<Look> {
    let base = Look::default();
    let hex = |rgb: u32| Some([f64::from(rgb >> 16) / 255.0, f64::from(rgb >> 8 & 255) / 255.0, f64::from(rgb & 255) / 255.0]);
    Some(match name {
        "cinematic" => Look { curve: [1.36, 1.31, 1.24], black: [0.002, 0.0026, 0.0036], white: [1.0, 0.985, 0.95], saturation: 0.96, palette: [hex(0x1c3a46), None, hex(0xffe2b8)], palette_strength: 0.16, diffusion: 0.12, halation: 0.12, ..base },
        "teal-orange" => Look { curve: [1.5, 1.4, 1.26], black: [0.001, 0.0022, 0.0034], white: [1.0, 0.975, 0.92], saturation: 1.12, palette: [hex(0x0d4a55), None, hex(0xffb676)], palette_strength: 0.3, halation: 0.12, ..base },
        "noir" => Look { exposure: -0.15, curve: [1.75; 3], black: [0.0012; 3], saturation: 0.0, grey: [0.34, 0.5, 0.16], diffusion: 0.1, ..base },
        "vintage" => Look { warmth: 0.18, curve: [1.16, 1.12, 0.98], black: [0.013, 0.0105, 0.0125], white: [0.96, 0.9, 0.76], saturation: 0.82, palette: [hex(0x3a2c3c), None, hex(0xffe3a6)], palette_strength: 0.16, diffusion: 0.15, ..base },
        "warm" => Look { warmth: 0.42, curve: [1.08, 1.06, 1.04], saturation: 1.05, ..base },
        "cool" => Look { warmth: -0.42, curve: [1.06, 1.07, 1.08], saturation: 0.98, ..base },
        "bleach" => Look { curve: [1.62; 3], black: [0.0015; 3], white: [0.99, 0.985, 0.97], saturation: 0.42, ..base },
        "vivid" => Look { curve: [1.26; 3], saturation: 1.38, ..base },
        "film-print" => Look { warmth: 0.05, curve: [1.42, 1.36, 1.29], black: [0.0022, 0.0024, 0.0032], white: [1.0, 0.975, 0.915], saturation: 1.12, halation: 0.3, diffusion: 0.08, ..base },
        "film-night" => Look { warmth: -0.16, curve: [1.4, 1.33, 1.22], black: [0.001, 0.0021, 0.0034], white: [1.0, 0.965, 0.9], saturation: 1.05, palette: [hex(0x123944), None, None], palette_strength: 0.22, halation: 0.65, diffusion: 0.18, ..base },
        "film-portrait" => Look { exposure: 0.12, warmth: 0.1, tint: 0.03, curve: [1.13, 1.11, 1.06], black: [0.0052, 0.0056, 0.0062], white: [0.995, 0.98, 0.935], saturation: 0.94, halation: 0.18, diffusion: 0.14, ..base },
        "film-slide" => Look { curve: [1.56, 1.52, 1.5], black: [0.0006, 0.0006, 0.0009], white: [1.0, 0.99, 0.965], saturation: 1.28, ..base },
        "film-silver" => Look { curve: [1.34; 3], black: [0.0026; 3], white: [0.985, 0.98, 0.965], saturation: 0.0, grey: [0.3, 0.58, 0.12], halation: 0.1, diffusion: 0.12, ..base },
        "film-faded" => Look { warmth: 0.08, curve: [1.08, 1.05, 0.98], black: [0.017, 0.0145, 0.0165], white: [0.94, 0.89, 0.79], saturation: 0.84, palette: [hex(0x3b2f45), None, hex(0xffe9bd)], palette_strength: 0.14, halation: 0.2, diffusion: 0.12, ..base },
        _ => return None,
    })
}

/// The settings a look can have, for messages.
pub const LOOK_SETTINGS: &str = "name, lut, strength, exposure, contrast, warmth, tint, saturation, palette (shadows, middle, highlights), paletteStrength, halation, diffusion, grain";

/// A look as a movie.json or film.json gives it: a name, a .cube file, or settings on top of a named look (or of none).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum LookSpec {
    Name(String),
    Settings(Box<LookSettings>),
}

/// Settings of a look. exposure, contrast, warmth and tint are added to the named look's; the others replace them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LookSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lut: Option<String>, // a .cube file
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strength: Option<f64>, // 0..1
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exposure: Option<f64>, // stops
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contrast: Option<f64>, // -1..1
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warmth: Option<f64>, // -1..1
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tint: Option<f64>, // -1 (green) .. 1 (magenta)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saturation: Option<f64>, // 0..2, 1 = as filmed
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub palette: Option<Palette>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub palette_strength: Option<f64>, // 0..1
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub halation: Option<f64>, // 0..1
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diffusion: Option<f64>, // 0..1
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grain: Option<f64>, // 0..1
}

/// The colours a picture leans to, where it is dark, in between and bright.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Palette {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadows: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub middle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highlights: Option<String>,
}

impl LookSpec {
    /// The .cube file it uses (it changes the picture when the file changes).
    pub fn lut(&self) -> Option<&str> {
        match self {
            LookSpec::Name(name) => Some(name.as_str()).filter(|name| has_extension(name, &["cube"])),
            LookSpec::Settings(settings) => settings.lut.as_deref().or(settings.name.as_deref().filter(|name| has_extension(name, &["cube"]))),
        }
    }

    /// The look worked out. Unknown names, colours that are not colours and numbers out of range are errors.
    pub fn look(&self) -> Result<Look> {
        let named = |name: &str| -> Result<Look> {
            if has_extension(name, &["cube"]) {
                return Ok(Look { lut: Some(name.to_string()), ..Look::default() });
            }
            look(name).with_context(|| format!("unknown look \"{name}\". Looks: {}, or a .cube file", look_names().join(", ")))
        };
        let settings = match self {
            LookSpec::Name(name) => return named(name),
            LookSpec::Settings(settings) => settings,
        };
        let mut look = settings.name.as_deref().map(named).transpose()?.unwrap_or_default();
        let within = |what: &str, value: Option<f64>, low: f64, high: f64| -> Result<Option<f64>> {
            if value.is_some_and(|v| !(low..=high).contains(&v)) {
                bail!("look: \"{what}\" is a number from {low} to {high}.");
            }
            Ok(value)
        };
        look.lut = settings.lut.clone().or(look.lut);
        look.strength = within("strength", settings.strength, 0.0, 1.0)?.unwrap_or(look.strength);
        look.exposure += within("exposure", settings.exposure, -4.0, 4.0)?.unwrap_or(0.0);
        look.warmth += within("warmth", settings.warmth, -1.0, 1.0)?.unwrap_or(0.0);
        look.tint += within("tint", settings.tint, -1.0, 1.0)?.unwrap_or(0.0);
        if let Some(contrast) = within("contrast", settings.contrast, -1.0, 1.0)?.filter(|c| *c != 0.0) {
            // 0.86 is the steepness at which the film curve is closest to no curve at all.
            look.curve = look.curve.map(|c| ((if c > 0.0 { c } else { 0.86 }) * (1.0 + 0.6 * contrast)).max(0.72));
        }
        look.saturation = within("saturation", settings.saturation, 0.0, 2.0)?.unwrap_or(look.saturation);
        if let Some(palette) = &settings.palette {
            for (own, given) in look.palette.iter_mut().zip([&palette.shadows, &palette.middle, &palette.highlights]) {
                if let Some(colour) = given {
                    let [r, g, b, _] = color_rgba(colour).map_err(|_| anyhow!("look: \"{colour}\" in the palette is not a color."))?;
                    *own = Some([r, g, b].map(|v| f64::from(v) / 255.0));
                }
            }
            look.palette_strength = 0.35;
        }
        look.palette_strength = within("paletteStrength", settings.palette_strength, 0.0, 1.0)?.unwrap_or(look.palette_strength);
        look.halation = within("halation", settings.halation, 0.0, 1.0)?.unwrap_or(look.halation);
        look.diffusion = within("diffusion", settings.diffusion, 0.0, 1.0)?.unwrap_or(look.diffusion);
        look.grain = within("grain", settings.grain, 0.0, 1.0)?.unwrap_or(look.grain);
        Ok(look)
    }
}

impl Look {
    /// The look with film effects on top (all but letterbox, which frames a picture instead of grading it).
    pub fn with_effects(mut self, effects: &Effects) -> Look {
        let given = |value: Option<f64>, own: f64| value.filter(|v| !v.is_nan()).unwrap_or(own);
        self.grain = given(effects.grain, self.grain);
        self.vignette = given(effects.vignette, self.vignette);
        self.glow = given(effects.glow, self.glow);
        self.chromatic = given(effects.chromatic, self.chromatic);
        self.sharpen = given(effects.sharpen, self.sharpen);
        self
    }

    /// It changes nothing.
    pub fn is_plain(&self) -> bool {
        *self == Look::default()
    }

    /// Get the look ready to draw. unit: the picture's size as a part of the film's full size (drafts are 1/3).
    pub fn prepare(&self, unit: f64) -> Result<LookPainter> {
        let lut = self.lut.as_ref().map(|lut| fx::prepare_effects(&["lut".to_string()], &Default::default(), Some(lut))).transpose()?;
        let shader = Shader::wgsl("look", LOOK_SHADER, &["source", "near", "wide"], LOOK_NUMBERS)?;
        let finish = Shader::wgsl("grain", GRAIN_SHADER, &["source", "noise"], &[("grain", "float"), ("dyes", "float"), ("cell", "float"), ("shift", "vec4")])?;
        Ok(LookPainter { look: self.clone(), unit, lut, shader, finish })
    }
}

/// A look ready to draw on frames.
pub struct LookPainter {
    look: Look,
    unit: f64,
    lut: Option<Vec<fx::Step>>,
    shader: Shader,
    finish: Shader,
}

impl LookPainter {
    /// The picture with the look on it. frame: the number of the film's frame (each has its own grain).
    pub fn draw(&self, picture: &Picture, frame: u64) -> Result<Picture> {
        let look = &self.look;
        let (width, height) = (picture.width, picture.height);
        let side = width.min(height) as f32; // sizes go by the shorter side, so a phone film looks like a wide one
        // Highlights, brighter than the screen can show them, out of focus: close by (halation) and wide (mist, glow).
        let (near, wide) = if look.halation > 0.0 || look.diffusion > 0.0 || look.glow > 0.0 {
            let small = |n: u32| n.div_ceil(2);
            let bright = Shader::wgsl("highlights", HIGHLIGHTS, &["source"], &[])?.draw(small(width), small(height), &[picture], &[])?;
            let near = if look.halation > 0.0 { bright.blurred(side * 0.0032)? } else { bright.clone() };
            (near, bright.blurred(side * 0.012)?)
        } else {
            (picture.clone(), picture.clone())
        };
        let three = |v: [f64; 3]| v.map(|v| v as f32);
        let tone = |n: usize| look.palette[n].map_or([0.0; 4], |c| [c[0] as f32, c[1] as f32, c[2] as f32, look.palette_strength as f32]);
        let gain = {
            let stops = [look.exposure + 0.32 * look.warmth + 0.08 * look.tint, look.exposure - 0.18 * look.tint, look.exposure - 0.5 * look.warmth + 0.08 * look.tint];
            let gain = stops.map(|s| 2f64.powf(s));
            // White balance keeps a grey as bright as it was.
            let kept = 2f64.powf(look.exposure) / (0.2126 * gain[0] + 0.7152 * gain[1] + 0.0722 * gain[2]);
            gain.map(|g| (g * kept) as f32)
        };
        let one = |v: f64| [v as f32];
        let numbers: [(&str, &[f32]); 17] = [
            ("gain", &gain),
            ("curve", &three(look.curve)),
            ("black", &three(look.black)),
            ("white", &three(look.white)),
            ("grey", &three(look.grey)),
            ("saturation", &one(look.saturation)),
            ("shadows", &tone(0)),
            ("middle", &tone(1)),
            ("highlights", &tone(2)),
            ("halation", &one(look.halation)),
            ("diffusion", &one(look.diffusion)),
            ("glow", &one(look.glow)),
            ("chromatic", &one(look.chromatic * self.unit)),
            ("sharpen", &one(look.sharpen)),
            ("vignette", &one(look.vignette)),
            ("strength", &one(look.strength)),
            ("side", &[side]),
        ];
        let mut done = self.shader.draw(width, height, &[picture, &near, &wide], &numbers)?;
        if let Some(lut) = &self.lut {
            done = fx::run_effects(&done, lut, fx::Moment { amount: Some(look.strength), ..Default::default() })?;
        }
        if look.grain > 0.0 {
            // Another part of the noise for every frame, from its number (so a film comes out the same every time).
            let mut seed = frame.wrapping_add(1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
            let mut next = || {
                seed = (seed ^ (seed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
                seed ^= seed >> 27;
                (seed % NOISE as u64) as f32
            };
            let shift = [next(), next(), next(), next()];
            // A crystal is a pixel of a 1080 frame: bigger on a bigger frame, and averaged away on a smaller one.
            let cell = side / 1080.0;
            // Black and white film has silver in it, no dyes.
            let dyes = if look.saturation <= 0.0 && look.strength >= 1.0 { 0.0 } else { 0.3 };
            let numbers: [(&str, &[f32]); 4] = [("grain", &[look.grain as f32 * cell.min(1.0).powf(0.6)]), ("dyes", &[dyes]), ("cell", &[cell.max(1.0)]), ("shift", &shift)];
            done = self.finish.draw(width, height, &[&done, noise()?], &numbers)?;
        }
        Ok(done)
    }
}

const NOISE: u32 = 512;

// Even, slightly soft noise around 0 (spread 1), different in every channel: the grain's crystals. Made once.
fn noise() -> Result<&'static Picture> {
    static MADE: LazyLock<Result<Picture, String>> = LazyLock::new(|| {
        let side = NOISE as usize;
        let mut seed = 7u32;
        let mut random = || {
            // mulberry32
            seed = seed.wrapping_add(0x6d2b_79f5);
            let mut x = (seed ^ (seed >> 15)).wrapping_mul(1 | seed);
            x = x.wrapping_add((x ^ (x >> 7)).wrapping_mul(61 | x)) ^ x;
            f64::from(x ^ (x >> 14)) / 4_294_967_296.0
        };
        // Box and Muller: from even to bell-shaped.
        let raw: Vec<f32> = (0..side * side * 4).map(|_| ((-2.0 * (1.0 - random()).ln()).sqrt() * (std::f64::consts::TAU * random()).cos()) as f32).collect();
        // Crystals touch their neighbours: a small blur that wraps around, back to spread 1.
        let at = |x: usize, y: usize, c: usize| raw[((y % side) * side + x % side) * 4 + c];
        let mut soft = Vec::with_capacity(raw.len());
        for y in 0..side {
            for x in 0..side {
                for c in 0..4 {
                    let sides = at(x + 1, y, c) + at(x + side - 1, y, c) + at(x, y + 1, c) + at(x, y + side - 1, c);
                    let corners = at(x + 1, y + 1, c) + at(x + side - 1, y + 1, c) + at(x + 1, y + side - 1, c) + at(x + side - 1, y + side - 1, c);
                    soft.push((at(x, y, c) + 0.28 * sides + 0.08 * corners) / (1.0f32 + 4.0 * 0.28 * 0.28 + 4.0 * 0.08 * 0.08).sqrt());
                }
            }
        }
        Picture::from_numbers(&soft, NOISE, NOISE).map_err(|error| error.to_string())
    });
    MADE.as_ref().map_err(|error| anyhow!("{error}"))
}

// The bright parts, as bright as they were before the camera clipped them (white is taken as 2.5 times white).
const HIGHLIGHTS: &str = "fn shade(uv: vec2f) -> vec4f {
  let c = max(see(source, uv).rgb, vec3f(0.0));
  let top = max(c.r, max(c.g, c.b));
  return vec4f(c / max(1.0 - 0.6 * min(top, 1.0), 0.4) * smoothstep(0.45, 1.0, top), 1.0);
}";

const LOOK_NUMBERS: &[(&str, &str)] = &[
    ("gain", "vec3"),
    ("curve", "vec3"),
    ("black", "vec3"),
    ("white", "vec3"),
    ("grey", "vec3"),
    ("saturation", "float"),
    ("shadows", "vec4"),
    ("middle", "vec4"),
    ("highlights", "vec4"),
    ("halation", "float"),
    ("diffusion", "float"),
    ("glow", "float"),
    ("chromatic", "float"),
    ("sharpen", "float"),
    ("vignette", "float"),
    ("strength", "float"),
    ("side", "float"),
];

const LOOK_SHADER: &str = "
// The film curve, 0 to 1 in light: a toe, a steep middle that keeps 18% grey where it is, and a long shoulder. Light is
// first spread back out over the highlights the camera squeezed (white becomes 2.5).
fn film(x: vec3f, steep: vec3f) -> vec3f {
  let spread = x / max(1.0 - 0.6 * min(x, vec3f(1.0)), vec3f(0.4)) + max(x - 1.0, vec3f(0.0));
  let white = pow(vec3f(2.5), steep);
  let grey = pow(vec3f(0.18 / (1.0 - 0.6 * 0.18)), steep);
  let half_ = 0.82 * white * grey / (0.18 * white - grey);
  let v = pow(spread, steep);
  return min(v / (v + half_) * (white + half_) / white, vec3f(1.0));
}
// A curve on each dye, and deeper dyes, turn ambers red and skies purple: most of the hue the light had is put back.
fn hue(before: vec3f, after: vec3f) -> vec3f {
  let a = toDisplay(max(before, vec3f(0.0)));
  let b = toDisplay(max(after, vec3f(0.0)));
  let low = min(a.r, min(a.g, a.b));
  let wide_ = max(a.r, max(a.g, a.b)) - low;
  let floor_ = min(b.r, min(b.g, b.b));
  let kept = floor_ + (a - low) / max(wide_, 0.0001) * (max(b.r, max(b.g, b.b)) - floor_);
  return toLight(mix(b, kept, 0.8 * smoothstep(0.02, 0.15, wide_)));
}
// Towards a colour, as bright as it was. Greys lean the most; what has a strong colour of its own keeps it.
fn lean(c: vec3f, tone: vec4f, much: f32) -> vec3f {
  let to = toLight(tone.rgb);
  let top = max(c.r, max(c.g, max(c.b, 0.0001)));
  let own = 1.0 - smoothstep(0.35, 0.95, (top - min(c.r, min(c.g, c.b))) / top);
  return mix(c, to * luma(c) / max(luma(to), 0.004), tone.a * much * own);
}
fn shade(uv: vec2f) -> vec4f {
  let pixel = 1.0 / n.resolution;
  let own = see(source, uv);
  if (own.a <= 0.0) { return own; }
  var c = own.rgb / own.a;
  if (n.chromatic > 0.0) {
    let away = vec2f(n.chromatic * pixel.x, 0.0);
    c = vec3f(see(source, uv + away).r / own.a, c.g, see(source, uv - away).b / own.a);
  }
  if (n.sharpen > 0.0) {
    // Detail finer than a few pixels, stronger, on display values (dark and bright edges alike).
    let r = pixel * max(n.side / 1080.0, 0.5) * 1.2;
    let around = see(source, uv + r * vec2f(1.0, 0.4)).rgb + see(source, uv + r * vec2f(-0.4, 1.0)).rgb + see(source, uv + r * vec2f(-1.0, -0.4)).rgb + see(source, uv + r * vec2f(0.4, -1.0)).rgb;
    let detail = luma(toDisplay(max(c, vec3f(0.0)))) - luma(toDisplay(max(around * 0.25, vec3f(0.0))));
    c = toLight(max(toDisplay(c) + clamp(detail * n.sharpen * 1.6, -0.15, 0.15), vec3f(0.0)));
  }
  let plain = c;
  // Light: exposure and white balance, then what the lens and the film's back spread around.
  c = max(c, vec3f(0.0)) * n.gain;
  let mist = see(wide, uv).rgb * n.gain;
  c = mix(c, c * 0.94 + mist * 0.55, n.diffusion);
  c += see(near, uv).rgb * n.gain * vec3f(0.36, 0.075, 0.012) * n.halation;
  // The film's curve for each dye, between its black and its paper.
  let light = c;
  if (n.curve.x > 0.0) { c = film(c, n.curve); }
  // Dyes: colour as density, so strong colours get deeper instead of brighter.
  if (n.saturation <= 0.0) {
    c = vec3f(dot(c, n.grey));
  } else if (n.saturation != 1.0) {
    let density = log(max(c, vec3f(0.0005)));
    let middle = dot(density, vec3f(0.3, 0.55, 0.15));
    c = exp(middle + (density - middle) * n.saturation) - 0.0005 * (1.0 - step(vec3f(0.0005), c));
  }
  if (n.curve.x > 0.0 || n.saturation != 1.0) { c = hue(light, c); }
  c = n.black + (n.white - n.black) * c;
  // Colours for the shadows, the middle and the highlights.
  let seen = clamp(toDisplay(vec3f(luma(c))).r, 0.0, 1.0);
  c = lean(c, n.shadows, (1.0 - smoothstep(0.0, 0.62, seen)));
  c = lean(c, n.middle, smoothstep(0.08, 0.42, seen) * (1.0 - smoothstep(0.5, 0.92, seen)));
  c = lean(c, n.highlights, smoothstep(0.42, 1.0, seen));
  if (n.strength < 1.0) { c = toLight(mix(toDisplay(plain), toDisplay(c), n.strength)); }
  // Bright parts that shine: added as a screen, so nothing gets brighter than white.
  if (n.glow > 0.0) {
    let shine = clamp(toDisplay(see(wide, uv).rgb), vec3f(0.0), vec3f(1.0)) * n.glow;
    let now = clamp(toDisplay(c), vec3f(0.0), vec3f(1.0));
    c = toLight(now + shine - now * shine);
  }
  if (n.vignette > 0.0) {
    // A lens gives less light towards the corners (the fourth power of the cosine).
    let out = (uv - 0.5) * n.resolution / length(n.resolution * 0.5);
    let fall = cos(n.vignette * length(out));
    c *= fall * fall * fall * fall;
  }
  return vec4f(c * own.a, own.a);
}";

// Grain: most in the shadows and middle tones, none in pure black and white, a little of it in colour.
const GRAIN_SHADER: &str = "
fn crystal(at: vec2i) -> vec4f { let side = vec2i(textureDimensions(noise)); return textureLoad(noise, (at % side + side) % side, 0); }
fn shade(uv: vec2f) -> vec4f {
  let c = see(source, uv);
  let p = uv * n.resolution / n.cell - 0.5;
  let low = vec2i(floor(p)) + vec2i(n.shift.xy);
  let f = fract(p);
  let g = mix(mix(crystal(low), crystal(low + vec2i(1, 0)), f.x), mix(crystal(low + vec2i(0, 1)), crystal(low + vec2i(1, 1)), f.x), f.y);
  let shown = toDisplay(c.rgb);
  let y = clamp(luma(shown), 0.0, 1.0);
  let much = 0.2 * n.grain * sqrt(y) * (1.0 - y);
  return vec4f(toLight(shown + (vec3f(g.a) + n.dyes * g.rgb) * much), c.a);
}";

const PICTURE_TYPES: &[&str] = &["png", "jpg", "jpeg", "webp", "bmp", "tif", "tiff"];

/// Apply a color grade: a look by name (or a .cube file). strength 0..1 mixes it with the original.
pub fn grade(input: &str, output: &str, look_name: &str, strength: f64) -> Result<()> {
    let look = Look { strength: strength.clamp(0.0, 1.0), ..LookSpec::Name(look_name.to_string()).look()? };
    run_look(input, output, &look, None)
}

/// Film effects; each is only applied if given.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Effects {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grain: Option<f64>, // 0..1 film grain
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vignette: Option<f64>, // 0..1 darker corners
    #[serde(skip_serializing_if = "Option::is_none")]
    pub letterbox: Option<f64>, // e.g. 2.39 for black cinema bars
    #[serde(skip_serializing_if = "Option::is_none")]
    pub glow: Option<f64>, // 0..1 soft bloom on bright parts
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chromatic: Option<f64>, // pixels of red/blue color split
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sharpen: Option<f64>, // 0..1
}

impl Effects {
    // An effect that is 0 is not there.
    fn given(value: Option<f64>) -> Option<f64> {
        value.filter(|v| *v != 0.0 && !v.is_nan())
    }

    /// The letterbox's shape, when there is one.
    pub fn frame(&self) -> Option<f64> {
        Effects::given(self.letterbox)
    }

    /// Fails when no effect is given.
    pub fn check(&self) -> Result<()> {
        if [self.grain, self.vignette, self.letterbox, self.glow, self.chromatic, self.sharpen].into_iter().all(|value| Effects::given(value).is_none()) {
            bail!("Give at least one effect: --grain, --vignette, --letterbox, --glow, --chromatic, --sharpen");
        }
        Ok(())
    }
}

/// Add film effects. Each effect is only applied if given.
pub fn effects(input: &str, output: &str, chosen: &Effects) -> Result<()> {
    chosen.check()?;
    run_look(input, output, &Look::default().with_effects(chosen), chosen.frame())
}

// Every frame of a video (or one picture) through a look.
fn run_look(input: &str, output: &str, look: &Look, letterbox: Option<f64>) -> Result<()> {
    let painter = look.prepare(1.0)?;
    fx::on_every_frame(input, output, None, |picture, number, _| letterboxed(painter.draw(&picture, number)?, letterbox))?;
    Ok(())
}

/// Black bars above and below, so the picture between them has this shape (2.39 is a cinema screen).
pub fn letterboxed(picture: Picture, shape: Option<f64>) -> Result<Picture> {
    let Some(shape) = shape else { return Ok(picture) };
    let (width, height) = (picture.width as f32, picture.height as f32);
    let bar = ((height - width / shape as f32) / 2.0).max(0.0).floor();
    if bar < 1.0 {
        return Ok(picture);
    }
    let black = Picture::filled(4, 4, [0.0, 0.0, 0.0, 1.0])?;
    gpu::compose(picture, &[Layer::new(&black, Place::rect(0.0, 0.0, width, bar)), Layer::new(&black, Place::rect(0.0, height - bar, width, bar))])
}

// ---------- Captions ----------

/// Options for `captions`.
#[derive(Debug, Clone, Default)]
pub struct CaptionsOptions {
    pub transcript: Option<String>,
    pub style: Option<graphics::CaptionStyle>,
    pub position: Option<String>,
    pub model: Option<String>,
    pub brand: Option<String>,
    pub speakers: bool,
    pub layout: graphics::CaptionLayout, // font, size, colours, box, capitals, length, lines, margin, animation
}

/// What `captions` made.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Captioned {
    pub words: usize,
    pub groups: usize,
}

/// Burn animated captions into a video. Uses a transcript from `listen transcribe`, or makes one (whisper model).
pub fn captions(input: &str, output: &str, options: &CaptionsOptions) -> Result<Captioned> {
    let details = info(input)?;
    if details.width == 0 {
        bail!("This file has no picture to put captions on.");
    }
    with_temp_dir(|folder| {
        let heard = transcript_words(input, folder, options.transcript.as_deref(), options.model.as_deref())?;
        if heard.words.is_empty() {
            bail!("No speech was found, so there are no captions to add.");
        }
        check_transcript_fits(&heard, &details)?;
        let words = heard.words;
        // A word is on screen for at most 1.5 s, so a long held word (or a pause Whisper stretched a word over)
        // does not keep a caption up for many seconds.
        let words: Vec<listen::Word> = words.into_iter().map(|w| listen::Word { end: w.end.min(w.start + 1.5), ..w }).collect();
        let overlay = file_in(folder, "captions.mov");
        let made = graphics::captions_overlay_with(
            &words,
            &overlay,
            &graphics::CaptionsOverlayOptions {
                width: details.width,
                height: details.height,
                fps: edit_fps(&details),
                duration: details.duration,
                style: options.style,
                position: options.position.clone(),
                brand: Some(load_brand(options.brand.as_deref())?),
                speaker_colors: options.speakers,
            },
            &options.layout,
        )?;
        let graph = format!("[0:v]{}null[main];[main][1:v]overlay=0:0:eof_action=pass,{}[v]", first_filters(&details), last_filters(output));
        let mut args = strings!["-i", input, "-i", overlay, "-filter_complex", graph, "-map", "[v]"];
        args.extend(sound_map(output));
        args.extend(encoder_args(output));
        args.extend(sound_args(&details, output, false));
        args.push(output.to_string());
        ffmpeg(&args)?;
        Ok(Captioned { words: words.len(), groups: made.groups })
    })
}

// A transcript made for another (or an uncut, or a trimmed) file gives cuts and captions at the wrong times: refuse
// it. Transcripts from listen transcribe say how long their file was (`duration`); one written by hand may not, and
// then only words past the end give it away.
fn check_transcript_fits(heard: &Heard, details: &VideoInfo) -> Result<()> {
    let duration = details.duration;
    let frame = if details.fps > 0.0 { 1.0 / details.fps } else { 0.0 };
    if let Some(made_for) = heard.duration
        && duration > 0.0
        && (made_for - duration).abs() > 0.1 + frame
    {
        bail!(
            "The transcript was made for a file {}s long, but this one is {}s: it belongs to another (or an uncut) version. Make one for this file: {CLI} listen transcribe <this file> words.json (or keep your fixed transcript in step: remove-fillers and remove-silence take --transcript-out)",
            round(made_for),
            round(duration)
        );
    }
    let last = heard.words.iter().map(|w| w.start).fold(0.0, f64::max);
    if duration > 0.0 && last > duration + 0.5 {
        bail!(
            "The transcript has words at {}s but this file is only {}s long: it belongs to another (or an uncut) version. Make one for this file: {CLI} listen transcribe <this file> words.json",
            round(last),
            round(duration)
        );
    }
    Ok(())
}

// A transcript's words, with the length of the file it was made from and its language (when it says).
struct Heard {
    words: Vec<listen::Word>,
    duration: Option<f64>,
    language: Option<String>,
}

// The words of a transcript (words.json from listen transcribe), or of a new one made into `folder` (whisper model).
fn transcript_words(input: &str, folder: &Path, transcript: Option<&str>, model: Option<&str>) -> Result<Heard> {
    let transcript = match transcript {
        Some(transcript) => transcript.to_string(),
        None => {
            let made = file_in(folder, "words.json");
            listen::transcribe(input, &made, model.unwrap_or("base"), "")?;
            made
        }
    };
    let json = read_json(&transcript)?;
    Ok(Heard { words: listen::transcript_words(&json, &transcript)?, duration: json.get("duration").and_then(Value::as_f64), language: json.get("language").and_then(Value::as_str).map(String::from) })
}

/// The words of a transcript moved to where they are after a cut that kept only `ranges` (seconds of the original,
/// in order, as keep_only snaps them). A word whose middle was cut away is left out (a removed "um").
pub fn words_after_cut(words: &[listen::Word], ranges: &[[f64; 2]]) -> Vec<listen::Word> {
    let mut moved = Vec::new();
    for word in words {
        let middle = (word.start + word.end) / 2.0;
        let mut offset = 0.0;
        for [a, b] in ranges {
            if middle >= *a && middle < *b {
                let place = |t: f64| round_to(offset + t.clamp(*a, *b) - a, 3);
                moved.push(listen::Word { start: place(word.start), end: place(word.end), ..word.clone() });
                break;
            }
            offset += b - a;
        }
    }
    moved
}

// Save a transcript for the cut file: its words moved to their new times, with its new length.
fn save_cut_transcript(heard: &Heard, ranges: &[[f64; 2]], length: f64, output: &str) -> Result<()> {
    let words = words_after_cut(&heard.words, ranges);
    let text = words.iter().map(|w| w.word.as_str()).collect::<Vec<_>>().join(" ");
    let transcript = listen::Transcript { language: heard.language.clone().unwrap_or_default(), text, segments: listen::sentences(&words), words };
    if let Some(folder) = Path::new(output).parent().filter(|f| !f.as_os_str().is_empty()) {
        fs::create_dir_all(folder)?;
    }
    fs::write(output, json_pretty(&listen::transcript_json(&transcript, length)))?;
    Ok(())
}

// ---------- Cutting and framing ----------

/// Automatic jump cuts: remove every pause longer than `min` seconds.
/// db: how quiet counts as a pause. pad: seconds of pause kept on each side so words are not clipped.
/// Answers { cuts, before, after, removed }.
pub fn remove_silence(input: &str, output: &str, min: f64, db: f64, pad: f64) -> Result<Answer> {
    remove_silence_with(input, output, min, db, pad, &TranscriptOut::default())
}

/// A transcript to keep in step with a cut: `transcript` (from listen transcribe, maybe with fixed spellings; made
/// with whisper `model` when not given) is saved to `output` with its words at their new times.
#[derive(Debug, Clone, Default)]
pub struct TranscriptOut {
    pub transcript: Option<String>,
    pub output: Option<String>,
    pub model: Option<String>,
}

/// `remove_silence`, also saving the transcript for the cut file (see TranscriptOut).
pub fn remove_silence_with(input: &str, output: &str, min: f64, db: f64, pad: f64, words: &TranscriptOut) -> Result<Answer> {
    let details = info(input)?;
    if !details.has_audio {
        bail!("This video has no sound to find pauses in.");
    }
    if words.transcript.is_some() && words.output.is_none() {
        bail!("--transcript goes with --transcript-out (where to save it for the cut file).");
    }
    let heard = match &words.output {
        Some(_) => Some(with_temp_dir(|folder| transcript_words(input, folder, words.transcript.as_deref(), words.model.as_deref()))?),
        None => None,
    };
    if let Some(heard) = &heard {
        check_transcript_fits(heard, &details)?;
    }
    let silences = listen::silences(input, db, min)?.silences;
    // Keep everything except the middle of each pause.
    let mut keep: Vec<[f64; 2]> = Vec::new();
    let mut start = 0.0;
    for s in &silences {
        let cut_from = if s.start <= 0.0 { 0.0 } else { s.start + pad };
        let cut_to = if s.end >= details.duration { details.duration } else { s.end - pad };
        if cut_to - cut_from < 0.05 {
            continue;
        }
        if cut_from > start {
            keep.push([start, cut_from]);
        }
        start = cut_to;
    }
    if start < details.duration {
        keep.push([start, details.duration]);
    }
    if keep.is_empty() {
        bail!("The whole file is silent. Try a lower --db (e.g. -50).");
    }
    let (kept, ranges) = keep_parts(input, output, &keep)?;
    if let (Some(heard), Some(path)) = (&heard, &words.output) {
        save_cut_transcript(heard, &ranges, kept, path)?;
    }
    answer(json!({
        "cuts": silences.len(),
        "before": round(details.duration),
        "after": round(kept),
        "removed": round(details.duration - kept),
    }))
}

/// Keep only these [start, end] parts of a video (or sound) and join them. Returns the new length (measured).
/// Picture and sound stay in sync through any number of cuts: every edit point is moved to the nearest frame,
/// the picture keeps whole frames, and the sound is cut at exactly the same moments, to the sample, with a
/// 5 ms fade at each cut so it never clicks.
pub fn keep_only(input: &str, output: &str, keep: &[[f64; 2]]) -> Result<f64> {
    Ok(keep_parts(input, output, keep)?.0)
}

// `keep_only`, also answering the ranges really kept (moved to the frame grid).
fn keep_parts(input: &str, output: &str, keep: &[[f64; 2]]) -> Result<(f64, Vec<[f64; 2]>)> {
    let source = info(&require_file(input)?)?;
    let has_picture = source.width > 0;
    let rate = if source.fps > 0.0 { source.rate.clone() } else { "30".to_string() };
    let step = if has_picture { 1.0 / fraction(&rate) } else { 0.0 };
    let ranges = snap_ranges(keep, source.duration, step);
    if ranges.is_empty() {
        bail!("Nothing would be left after the cuts.");
    }
    with_temp_dir(|folder| {
        let mut args = strings!["-i", input];
        if source.has_audio {
            // The sound as raw numbers, cut in Rust (reading and writing a little at a time, so memory stays small).
            let channels = probe(input)?.audio().and_then(|a| a.channels).unwrap_or(2).clamp(1, 8);
            let (raw, cut) = (file_in(folder, "sound.f32"), file_in(folder, "cut.f32"));
            ffmpeg(&strings!["-i", input, "-map", "0:a:0", "-vn", "-ac", channels, "-ar", sound::RATE, "-f", "f32le", raw])?;
            cut_sound(&raw, &cut, channels as usize, &ranges, source.duration)?;
            args.extend(strings!["-f", "f32le", "-ar", sound::RATE, "-ac", channels, "-i", cut]);
        }
        if has_picture {
            // A steady frame rate first (phone footage changes it), then every frame whose time is inside a range.
            let half = step / 2.0;
            let select: Vec<String> = ranges.iter().map(|[a, b]| format!("between(t,{},{})", to_fixed(a - half, 6), to_fixed(b - half, 6))).collect();
            let filters = format!("fps={rate},select='{}',setpts=N/FRAME_RATE/TB", select.join("+"));
            args.extend(strings!["-map", "0:v:0", "-vf", picture_chain(&source, &filters, output)]);
            args.extend(encoder_args(output));
        }
        if source.has_audio {
            args.extend(strings!["-map", "1:a:0"]);
            if has_picture {
                args.extend(sound_args(&source, output, true));
            } else if has_extension(output, &["wav"]) {
                args.extend(strings!["-c:a", "pcm_s16le"]);
            }
        }
        args.push(output.to_string());
        ffmpeg(&args)
    })?;
    Ok((probe(output)?.duration(), ranges))
}

// Edit ranges inside 0..duration, moved to the frame grid (step = one frame, 0 = no picture), joined where they touch.
fn snap_ranges(keep: &[[f64; 2]], duration: f64, step: f64) -> Vec<[f64; 2]> {
    let snap = |t: f64| {
        let t = if duration > 0.0 { t.clamp(0.0, duration) } else { t.max(0.0) };
        if step > 0.0 { (t / step).round() * step } else { t }
    };
    let mut ranges: Vec<[f64; 2]> = Vec::new();
    for [a, b] in keep {
        let (a, b) = (snap(*a), snap(*b));
        if b - a < step.max(0.001) * 0.5 {
            continue;
        }
        match ranges.last_mut() {
            Some(last) if a <= last[1] + 1e-6 => last[1] = last[1].max(b),
            _ => ranges.push([a, b]),
        }
    }
    ranges
}

// Copy the [start, end] ranges of a raw f32 sound (sound::RATE, `channels` interleaved) into `cut`, one after
// another, with a 5 ms fade out and in at every cut (not at the very start or end of the sound).
fn cut_sound(raw: &str, cut: &str, channels: usize, ranges: &[[f64; 2]], duration: f64) -> Result<()> {
    use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
    let frame = channels * 4;
    let total = (fs::metadata(raw)?.len() as usize / frame) as i64;
    let mut reader = BufReader::new(fs::File::open(raw)?);
    let mut writer = BufWriter::new(fs::File::create(cut)?);
    let fade = (f64::from(sound::RATE) * 0.005) as i64;
    let at = |t: f64| (t * f64::from(sound::RATE)).round() as i64;
    const BLOCK: i64 = 4096; // sound frames read at a time
    let mut buffer = vec![0u8; BLOCK as usize * frame];
    for [a, b] in ranges {
        let (first, last) = (at(*a), at(*b));
        let fade_in = *a > 0.001;
        let fade_out = duration <= 0.0 || *b < duration - 0.001;
        reader.seek(SeekFrom::Start((first.clamp(0, total) as usize * frame) as u64))?;
        let mut position = first;
        while position < last {
            let count = BLOCK.min(last - position);
            let block = &mut buffer[..count as usize * frame];
            // Past the end of the sound (the picture is a little longer): silence, so both stay the same length.
            let available = (total - position).clamp(0, count) as usize * frame;
            reader.read_exact(&mut block[..available])?;
            block[available..].fill(0);
            for (k, samples) in block.chunks_exact_mut(frame).enumerate() {
                let n = position + k as i64;
                let mut gain = 1.0f32;
                if fade_in && n - first < fade {
                    gain = (n - first) as f32 / fade as f32;
                }
                if fade_out && last - n <= fade {
                    gain = gain.min((last - n - 1) as f32 / fade as f32);
                }
                if gain < 1.0 {
                    for sample in samples.chunks_exact_mut(4) {
                        let value = f32::from_le_bytes([sample[0], sample[1], sample[2], sample[3]]) * gain.max(0.0);
                        sample.copy_from_slice(&value.to_le_bytes());
                    }
                }
            }
            writer.write_all(block)?;
            position += count;
        }
    }
    writer.flush()?;
    Ok(())
}

/// Filler sounds people say while thinking. Whisper writes some of them down; those get cut.
pub const FILLERS: &[&str] = &["um", "umm", "uh", "uhh", "uhm", "erm", "er", "ah", "hmm", "mm", "mhm"];

/// Options for `remove_fillers` (repeats: also cut stutters; default true). transcript_out: save the transcript for
/// the cut file there (its words at their new times, without the cut ones).
#[derive(Debug, Clone)]
pub struct FillerOptions {
    pub transcript: Option<String>,
    pub words: Option<Vec<String>>,
    pub repeats: bool,
    pub model: Option<String>,
    pub transcript_out: Option<String>,
}

impl Default for FillerOptions {
    fn default() -> Self {
        FillerOptions { transcript: None, words: None, repeats: true, model: None, transcript_out: None }
    }
}

/// Cut filler words ("um", "uh") and stutters ("I I think" → "I think") out of speech, using the word times.
/// transcript: from listen transcribe (made here if not given). words: your own list of words to cut instead of FILLERS.
/// Answers { removed, count, before, after }.
pub fn remove_fillers(input: &str, output: &str, options: &FillerOptions) -> Result<Answer> {
    let details = info(input)?;
    if !details.has_audio {
        bail!("This file has no sound to find words in.");
    }
    let cut: Vec<String> = match &options.words {
        Some(words) => words.iter().map(|w| w.to_lowercase()).collect(),
        None => FILLERS.iter().map(|w| w.to_string()).collect(),
    };
    let heard = with_temp_dir(|folder| transcript_words(input, folder, options.transcript.as_deref(), options.model.as_deref()))?;
    check_transcript_fits(&heard, &details)?;
    let words = &heard.words;
    // A word without its punctuation, in lowercase ("Um," → "um").
    let not_letters = regex::Regex::new(r"[^\p{L}\p{N}']").expect("pattern");
    let plain = |word: &str| not_letters.replace_all(&word.to_lowercase(), "").into_owned();
    let audio = listen::mono_samples(input, 16000, 0.0, None)?;
    let pauses = listen::speech_pauses(&audio);
    // A word goes when it is a filler, or (repeats) when the next word is the same word right after it.
    // The cut starts at the quietest moment just before the word and runs to the end of the first real pause after
    // it (word times can be a little off; pauses are exact), or, when the speaker runs straight on, to the quietest
    // moment before the next word (Whisper often starts words late, so cutting at its start clips the next word).
    let mut removed = Vec::new();
    let mut gaps: Vec<[f64; 2]> = Vec::new();
    for (n, word) in words.iter().enumerate() {
        let next = words.get(n + 1);
        let filler = cut.contains(&plain(&word.word));
        let stutter = options.repeats
            && next.is_some_and(|next| !plain(&word.word).is_empty() && plain(&word.word) == plain(&next.word) && next.start - word.end < 0.6);
        if !filler && !stutter {
            continue;
        }
        removed.push(json!({ "word": word.word, "at": word.start }));
        let before = n.checked_sub(1).map(|p| words[p].end).unwrap_or(0.0);
        let from = quietest(&audio, before.max(word.start - 0.25).min(word.start - 0.02), word.start + 0.03, word.start);
        let pause = pauses.iter().find(|[start, _]| *start >= word.start + 0.05 && *start <= word.end + 0.3);
        let to = match (pause, next) {
            (Some([start, end]), _) => start.max(end - 0.03),
            (None, Some(next)) => quietest(&audio, word.end.min(next.start) - 0.03, word.end.max(next.start) + 0.02, next.start - 0.01),
            (None, None) => word.end,
        };
        gaps.push([from.min(word.start), to.max(from)]);
    }
    if removed.is_empty() {
        ffmpeg(&["-i", input, "-c", "copy", output])?;
        if let Some(path) = &options.transcript_out {
            save_cut_transcript(&heard, &[[0.0, f64::INFINITY]], details.duration, path)?;
        }
        return answer(json!({ "removed": removed, "count": 0, "before": round(details.duration), "after": round(details.duration) }));
    }
    let mut keep: Vec<[f64; 2]> = Vec::new();
    let mut start = 0.0;
    for [from, to] in gaps {
        if from > start {
            keep.push([start, from]);
        }
        start = f64::max(start, to);
    }
    if start < details.duration {
        keep.push([start, details.duration]);
    }
    let (kept, ranges) = keep_parts(input, output, &keep)?;
    if let Some(path) = &options.transcript_out {
        save_cut_transcript(&heard, &ranges, kept, path)?;
    }
    answer(json!({ "removed": removed, "count": removed.len(), "before": round(details.duration), "after": round(kept) }))
}

// The quietest moment between `from` and `to` seconds of 16 kHz sound (10 ms loudness, in 5 ms steps).
// When several are about as quiet (silence), the one nearest `prefer`.
fn quietest(audio: &[f32], from: f64, to: f64, prefer: f64) -> f64 {
    let from = from.max(0.0);
    if to <= from || audio.is_empty() {
        return prefer.max(0.0);
    }
    let level = |t: f64| {
        let a = ((t - 0.005) * 16000.0).max(0.0) as usize;
        let b = (((t + 0.005) * 16000.0) as usize).min(audio.len());
        if b <= a {
            return 0.0;
        }
        (audio[a..b].iter().map(|v| f64::from(*v) * f64::from(*v)).sum::<f64>() / (b - a) as f64).sqrt()
    };
    let times: Vec<f64> = (0..).map(|k| from + f64::from(k) * 0.005).take_while(|t| *t <= to + 1e-9).collect();
    let levels: Vec<f64> = times.iter().map(|t| level(*t)).collect();
    let lowest = levels.iter().copied().fold(f64::INFINITY, f64::min);
    times
        .iter()
        .zip(&levels)
        .filter(|(_, l)| **l <= lowest * 1.2 + 1e-4)
        .map(|(t, _)| *t)
        .min_by(|a, b| (a - prefer).abs().total_cmp(&(b - prefer).abs()))
        .unwrap_or(prefer)
}

/// Options for `blur_faces`.
#[derive(Debug, Clone, Default)]
pub struct BlurFacesOptions {
    pub every: Option<f64>,
    pub strength: Option<f64>,
    pub pad: Option<f64>,
    pub min: Option<f64>,
}

/// Blur every face in a video (privacy). Faces are found every `every` seconds (faces model) and followed between
/// the checks: a face seen in two checks glides from one place to the next (one blur, never two ovals), a face
/// seen once is covered until the next check. A weak detection (score under 0.85) counts only when it is seen in
/// three checks in a row (an arm, a shoulder or a big title letter can look like a face for a moment). Blurs fade
/// in and out over a few frames instead of popping.
/// strength: 1 = strong blur, 2 = stronger. pad: how much bigger than the face the blur is (0.3 = 30%).
/// Answers { checks, mostFaces, framesBlurred }.
pub fn blur_faces(input: &str, output: &str, options: &BlurFacesOptions) -> Result<Answer> {
    let every = options.every.unwrap_or(0.2);
    let strength = options.strength.unwrap_or(1.0);
    let pad = options.pad.unwrap_or(0.3);
    if every <= 0.0 || !(0.1..=4.0).contains(&strength) || !(0.0..=2.0).contains(&pad) {
        bail!("--every must be more than 0, --strength 0.1..4 and --pad 0..2.");
    }
    let details = require_picture(input)?;
    let checks = look::things_over_time(input, &["face".to_string()], every, options.min)?;
    let tracks = face_tracks(&checks);
    // Players need an even size: an odd one loses its last row or column.
    let (width, height) = (details.width / 2 * 2, details.height / 2 * 2);
    let rate = edit_fps(&details);
    let audio = details.has_audio.then(|| input.to_string());
    // Decoding and encoding run on their own threads, so decoding, blurring and encoding overlap.
    // (read_frames tone-maps HDR footage itself.)
    let mut writer = write_video(output, &VideoOptions { width, height, fps: rate, audio, ..Default::default() })?.behind(3);
    let frames = read_frames(input, &FrameOptions { fps: Some(rate), width: Some(width), height: Some(height), ..Default::default() })?.ahead(3);
    let mut blurred = 0;
    for frame in frames {
        let mut frame = frame?;
        let boxes = tracks.boxes_at(frame.time, 3.0 / rate);
        for (face, weight) in &boxes {
            blur_oval(&mut frame.pixels, width as usize, height as usize, face, pad, strength, *weight);
        }
        if !boxes.is_empty() {
            blurred += 1;
        }
        writer.write(frame.pixels)?;
    }
    writer.finish()?;
    let most = checks.iter().map(|c| c.things.len()).max().unwrap_or(0);
    answer(json!({ "checks": checks.len(), "mostFaces": most, "framesBlurred": blurred }))
}

/// The blurs blur-faces draws at each of `times` (seconds) for these checks of the faces model: the box (x, y, width,
/// height in pixels) and how strongly (0..1), following its rules (a weak face must last three checks, a blur fades in
/// and out over `fade` seconds). For checking a video's faces before blurring, and for tests.
pub fn face_blurs(checks: &[look::Seen], times: &[f64], fade: f64) -> Vec<Vec<([f64; 4], f64)>> {
    let tracks = face_tracks(checks);
    times.iter().map(|time| tracks.boxes_at(*time, fade).into_iter().map(|(face, weight)| ([face.x, face.y, face.w, face.h], weight)).collect()).collect()
}

// A face box: x, y = top-left corner, in pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
struct FaceBox {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

impl FaceBox {
    fn of(thing: &look::Thing) -> FaceBox {
        FaceBox { x: thing.x, y: thing.y, w: thing.width, h: thing.height }
    }

    // The same face a moment later: the centres are close for the size, and the sizes alike.
    fn matches(&self, other: &FaceBox) -> bool {
        let size = self.w.max(self.h).max(other.w).max(other.h);
        let distance = (self.x + self.w / 2.0 - other.x - other.w / 2.0).hypot(self.y + self.h / 2.0 - other.y - other.h / 2.0);
        let ratio = self.w.max(1.0) / other.w.max(1.0);
        distance < 0.75 * size && (0.5..2.0).contains(&ratio)
    }

    fn mix(&self, other: &FaceBox, t: f64) -> FaceBox {
        let at = |a: f64, b: f64| a + (b - a) * t;
        FaceBox { x: at(self.x, other.x), y: at(self.y, other.y), w: at(self.w, other.w), h: at(self.h, other.h) }
    }
}

// The faces of every check, with which face of the next check each one is (None: it left), and weak detections
// that do not last taken out.
struct FaceTracks {
    times: Vec<f64>,
    faces: Vec<Vec<FaceBox>>,
    next: Vec<Vec<Option<usize>>>,
}

fn face_tracks(checks: &[look::Seen]) -> FaceTracks {
    let all: Vec<Vec<(FaceBox, f64)>> = checks.iter().map(|c| c.things.iter().map(|t| (FaceBox::of(t), t.score)).collect()).collect();
    let seen_in = |k: Option<usize>, face: &FaceBox| k.and_then(|k| all.get(k)).is_some_and(|faces| faces.iter().any(|(other, _)| face.matches(other)));
    // A sure face (score 0.85+) is kept even on its own; a weak one must be seen in three checks in a row (this one
    // and two neighbours), or in every check when there are fewer than three.
    let lasts = |k: usize, face: &FaceBox| {
        let (before, after) = (seen_in(k.checked_sub(1), face), seen_in(Some(k + 1), face));
        (before && after) || (after && seen_in(Some(k + 2), face)) || (before && seen_in(k.checked_sub(2), face)) || (all.len() < 3 && (before || after || all.len() == 1))
    };
    let faces: Vec<Vec<FaceBox>> = all
        .iter()
        .enumerate()
        .map(|(k, faces)| faces.iter().filter(|(face, score)| *score >= 0.85 || lasts(k, face)).map(|(face, _)| *face).collect())
        .collect();
    let next = (0..faces.len())
        .map(|k| {
            faces[k]
                .iter()
                .map(|face| {
                    let later = faces.get(k + 1)?;
                    // The nearest match.
                    later.iter().enumerate().filter(|(_, other)| face.matches(other)).min_by(|a, b| distance(face, a.1).total_cmp(&distance(face, b.1))).map(|(n, _)| n)
                })
                .collect()
        })
        .collect();
    FaceTracks { times: checks.iter().map(|c| c.time).collect(), faces, next }
}

fn distance(a: &FaceBox, b: &FaceBox) -> f64 {
    (a.x - b.x).hypot(a.y - b.y)
}

impl FaceTracks {
    // The faces to blur at `time`, each with how strongly (0..1): between two checks, each face moves from where it
    // was to where it is next. A face that leaves fades out over `fade` seconds before the next check, and one that
    // comes fades in over `fade` seconds after the check before it.
    fn boxes_at(&self, time: f64, fade: f64) -> Vec<(FaceBox, f64)> {
        let after = self.times.partition_point(|t| *t <= time);
        let Some(before) = after.checked_sub(1) else { return self.faces.first().into_iter().flatten().map(|f| (*f, 1.0)).collect() };
        if after >= self.times.len() {
            return self.faces[before].iter().map(|f| (*f, 1.0)).collect();
        }
        let span = self.times[after] - self.times[before];
        let t = if span > 0.0 { ((time - self.times[before]) / span).clamp(0.0, 1.0) } else { 0.0 };
        let fade = fade.min(span / 2.0).max(1e-6);
        let mut boxes: Vec<(FaceBox, f64)> = Vec::new();
        for (face, next) in self.faces[before].iter().zip(&self.next[before]) {
            boxes.push(match next {
                Some(n) => (face.mix(&self.faces[after][*n], t), 1.0),
                None => (*face, ((self.times[after] - time) / fade).clamp(0.0, 1.0)), // it leaves: covered where it was, fading out
            });
        }
        // Faces that appear by the next check: covered where they will be from now on, fading in.
        for (n, face) in self.faces[after].iter().enumerate() {
            if !self.next[before].contains(&Some(n)) {
                boxes.push((*face, ((time - self.times[before]) / fade).clamp(0.0, 1.0)));
            }
        }
        boxes.retain(|(_, weight)| *weight > 0.0);
        boxes
    }
}

// Blur one face (plus padding) inside an oval with a soft edge. Fast at any size: the area is shrunk 8 times
// (16 at strength 2), softened and stretched back, which hides a face far better than a light blur would.
// weight: how much of the blur shows (0..1, for fading it in and out).
#[allow(clippy::too_many_arguments)]
fn blur_oval(pixels: &mut [u8], width: usize, height: usize, face: &FaceBox, pad: f64, strength: f64, weight: f64) {
    let x = (face.x - face.w * pad).floor().max(0.0);
    let y = (face.y - face.h * pad).floor().max(0.0);
    let w = (width as f64 - x).min((face.w * (1.0 + 2.0 * pad)).ceil());
    let h = (height as f64 - y).min((face.h * (1.0 + 2.0 * pad)).ceil());
    if w < 2.0 || h < 2.0 {
        return;
    }
    let (x, y, w, h) = (x as usize, y as usize, w as usize, h as usize);
    let mut region = image::RgbaImage::new(w as u32, h as u32);
    for row in 0..h {
        let from = ((y + row) * width + x) * 4;
        region.as_mut()[row * w * 4..(row + 1) * w * 4].copy_from_slice(&pixels[from..from + w * 4]);
    }
    let shrink = 8.0 * strength;
    let (small_w, small_h) = (((w as f64 / shrink).round() as u32).max(2), ((h as f64 / shrink).round() as u32).max(2));
    let small = image::imageops::resize(&region, small_w, small_h, image::imageops::FilterType::Triangle);
    let small = image::imageops::fast_blur(&small, 1.0);
    let soft = image::imageops::resize(&small, w as u32, h as u32, image::imageops::FilterType::Triangle);
    for row in 0..h {
        for col in 0..w {
            let dx = (col as f64 + 0.5) / w as f64 - 0.5;
            let dy = (row as f64 + 0.5) / h as f64 - 0.5;
            // 1 inside the oval, fading to 0 over its outer 10%.
            let inside = ((0.5 - (dx * dx + dy * dy).sqrt()) / 0.05).clamp(0.0, 1.0) * weight;
            if inside <= 0.0 {
                continue;
            }
            let at = ((y + row) * width + x + col) * 4;
            let blurred = soft.get_pixel(col as u32, row as u32).0;
            for c in 0..3 {
                pixels[at + c] = (f64::from(pixels[at + c]) * (1.0 - inside) + f64::from(blurred[c]) * inside).round() as u8;
            }
        }
    }
}

/// Parse "9:16" or "1.78" into a number (width / height).
pub fn parse_aspect(aspect: &str) -> Result<f64> {
    let parts: Vec<f64> = aspect.split(':').map(js_number).collect();
    let value = match parts.get(1) {
        Some(h) if *h != 0.0 && !h.is_nan() => parts[0] / h,
        _ => parts[0],
    };
    if value.is_nan() || value <= 0.0 {
        bail!("Aspect \"{aspect}\" should look like 9:16, 1:1, 16:9 or 1.78.");
    }
    Ok(value)
}

/// Crop to a new shape, e.g. 9:16 for phones. x, y: where to crop (0 = left/top, 0.5 = middle, 1 = right/bottom).
pub fn reframe(input: &str, output: &str, aspect: &str, x: f64, y: f64) -> Result<()> {
    reframe_to(input, output, aspect, x, y, None)
}

// The scale filter for a reframe's output width (",scale=W:H"), or nothing. The height comes from the shape, not
// from the crop (whose size was rounded down to even numbers), so 9:16 at 1080 wide is exactly 1080x1920.
fn output_width(width: Option<f64>, aspect: f64) -> Result<String> {
    match width {
        None => Ok(String::new()),
        Some(w) if (16.0..=8192.0).contains(&w) => Ok(format!(",scale={}:{}:flags=lanczos", even(w), even(f64::from(even(w)) / aspect))),
        Some(_) => bail!("--width is the output width in pixels, 16 to 8192 (e.g. 1080 for a 1080x1920 phone video)."),
    }
}

/// `reframe`, then resized to `width` pixels wide (None = the crop's own size), e.g. 1080 for 1080x1920.
pub fn reframe_to(input: &str, output: &str, aspect: &str, x: f64, y: f64, width: Option<f64>) -> Result<()> {
    let a = parse_aspect(aspect)?;
    // The largest even-sized box of that shape that fits.
    let w = format!("trunc(min(iw\\,ih*{a})/2)*2");
    let h = format!("trunc(min(ih\\,iw/{a})/2)*2");
    edit_picture(input, output, &format!("crop={w}:{h}:(iw-{w})*{x}:(ih-{h})*{y}{},setsar=1", output_width(width, a)?))
}

/// Crop to a new shape while following the main subject (a person, a product) as it moves (objects model).
/// The subject is found every `every` seconds, its path is smoothed like a camera operator would,
/// and the crop glides along it. smooth: seconds of smoothing (bigger = calmer camera).
/// Answers { width, height, samples, found, cached, path }.
pub fn reframe_follow(input: &str, output: &str, aspect: &str, every: f64, smooth: f64) -> Result<Answer> {
    reframe_follow_to(input, output, aspect, every, smooth, None)
}

/// `reframe_follow`, then resized to `width` pixels wide (None = the crop's own size).
pub fn reframe_follow_to(input: &str, output: &str, aspect: &str, every: f64, smooth: f64, width: Option<f64>) -> Result<Answer> {
    if every <= 0.0 || smooth < 0.0 {
        bail!("--every must be more than 0 and --smooth 0 or more.");
    }
    let source = require_picture(input)?;
    let scale = output_width(width, parse_aspect(aspect)?)?;
    with_temp_dir(|folder| {
        let folder = path_string(folder);
        let options = FollowOptions { from: 0.0, to: source.duration, every: Some(every), smooth: Some(smooth) };
        let follow = follow_filter(input, aspect, &folder, &options)?;
        // ffmpeg runs inside the temp folder, so the filter names its command file without a "C:" path.
        let (input, output) = (path_string(std::path::absolute(input)?), path_string(std::path::absolute(output)?));
        let chain = picture_chain(&source, &format!("{}{scale},setsar=1", follow.filter), &output);
        let mut args = strings!["-i", input, "-vf", chain, "-map", "0:v:0"];
        args.extend(sound_map(&output));
        args.extend(encoder_args(&output));
        args.extend(sound_args(&source, &output, false));
        args.push(output.clone());
        ffmpeg_in(&args, Some(&folder))?;
        let made = probe(&output)?;
        let (made_width, made_height) = made.video().map(|v| (v.width, v.height)).unwrap_or((follow.width, follow.height));
        answer(json!({ "width": made_width, "height": made_height, "samples": follow.path.len(), "found": follow.found, "cached": follow.cached, "path": follow.path }))
    })
}

/// Where the subject is at a moment (x, y: 0..1 across and down).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Centre {
    pub time: f64,
    pub x: f64,
    pub y: f64,
}

/// Where the subject is at times on a grid of `every` seconds, for from..to of a video (cached in .joedit-cache/follow/).
/// found: how many of those times the subject was seen (the others keep the nearest centre seen).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SubjectPath {
    pub centres: Vec<Centre>,
    pub found: usize,
    pub cached: usize,
}

/// What following a subject needs (the objects model), or an error that says how to install it.
pub fn require_follow() -> Result<()> {
    if !is_model_installed("objects") {
        bail!("Following the subject needs the objects model (small, about 0.1 s a look). Run: {CLI} install objects");
    }
    Ok(())
}

/// Saved per video in .joedit-cache/follow/ next to it: a retimed or re-trimmed shot reuses the samples it already has,
/// and only the missing times are looked at. The subject is found with the objects model (a person first, else the
/// biggest thing: about 0.1 s a look and little memory). Where nothing is seen, the crop keeps the last place it had.
pub fn subject_path(input: &str, from: f64, to: f64, every: f64) -> Result<SubjectPath> {
    require_follow()?;
    let full = std::path::absolute(require_file(input)?)?;
    let stat = fs::metadata(&full)?;
    let modified = stat.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_nanos() as f64 / 1e6).unwrap_or(0.0);
    // How the subject is found is part of the key, so a better finder looks again.
    let id = format!("{}|{}|{modified}|{every}|objects-2", full.display(), stat.len());
    let key = hex::encode(Sha256::digest(id.as_bytes()))[..16].to_string();
    let cache_file = full.parent().unwrap_or(Path::new(".")).join(".joedit-cache").join("follow").join(format!("{key}.json"));
    // Grid time → [x, y] of the subject (null: none there). No samples yet (or a broken file): start fresh.
    let mut saved: Map<String, Value> = fs::read(&cache_file).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();

    // Grid times that cover the range, one step either side so the smoothing has context.
    let first = ((from / every).floor() - 1.0).max(0.0) as i64;
    let last = (to / every).ceil() as i64 + 1;
    let times: Vec<f64> = (first..=last).map(|k| round_to(k as f64 * every, 3)).collect();
    let missing: Vec<f64> = times.iter().copied().filter(|t| !saved.contains_key(&t.to_string())).collect();
    let cached = times.len() - missing.len();

    if !missing.is_empty() {
        // The missing times as runs of neighbouring grid times: only these are looked at, not the cached ones between them.
        let mut runs: Vec<Vec<f64>> = Vec::new();
        for &t in &missing {
            match runs.last_mut() {
                Some(run) if js_round((t - run[run.len() - 1]) / every) == 1.0 => run.push(t),
                _ => runs.push(vec![t]),
            }
        }
        let total = missing.len();
        let mut looked = 0;
        let mut previous: Option<[f64; 2]> = None;
        let mut missed = 0; // looks since the subject was last seen
        for run in &runs {
            // One pass per run: a frame every `every` seconds, starting on the grid, 640 wide (what the objects model sees).
            with_temp_dir(|folder| {
                let start = run[0];
                let span = run[run.len() - 1] - start + every / 2.0;
                let filter = format!("fps=1/{every}:round=near,scale=640:-2");
                ffmpeg(&strings!["-ss", start, "-t", span, "-i", input, "-map", "0:v:0", "-vf", filter, "-q:v", "3", file_in(folder, "%05d.jpg")])?;
                let mut frames: Vec<String> = fs::read_dir(folder)?.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
                frames.retain(|name| name.ends_with(".jpg"));
                frames.sort();
                for (n, name) in frames.iter().enumerate() {
                    looked += 1;
                    job_progress(&format!("finding the subject: {looked} of {total} looks"));
                    let centre = subject_centre(&file_in(folder, name), previous, missed)?;
                    if centre.is_some() {
                        (previous, missed) = (centre, 0);
                    } else {
                        missed += 1;
                    }
                    // null = no subject here
                    let value = centre.map(|[x, y]| json!([round_to(x, 4), round_to(y, 4)])).unwrap_or(Value::Null);
                    saved.insert(round_to(start + n as f64 * every, 3).to_string(), value);
                }
                Ok(())
            })?;
        }
        for t in &missing {
            saved.entry(t.to_string()).or_insert(Value::Null); // past the end of the video
        }
        // A folder we cannot write to (a camera card, a shared drive): it works, just without the cache.
        if let Some(folder) = cache_file.parent()
            && fs::create_dir_all(folder).is_ok()
        {
            let _ = fs::write(&cache_file, json_text(&saved));
        }
    }

    // Frames with no subject keep the last centre (before the subject first shows up: where it first shows up; the
    // middle when it never does), so the camera holds still instead of searching.
    let seen: Vec<Option<[f64; 2]>> = times.iter().map(|time| saved.get(&time.to_string()).and_then(|v| serde_json::from_value::<[f64; 2]>(v.clone()).ok())).collect();
    let found = seen.iter().flatten().count();
    let mut held = seen.iter().flatten().next().copied().unwrap_or([0.5, 0.5]);
    let centres = times
        .iter()
        .zip(&seen)
        .map(|(&time, centre)| {
            if let Some(centre) = centre {
                held = *centre;
            }
            Centre { time, x: held[0], y: held[1] }
        })
        .collect();
    Ok(SubjectPath { centres, found, cached })
}

// Where the main subject is in a picture (0..1 across and down), or None, with the objects model (one look, about
// 0.1 s): the biggest person (aiming a little above the middle of the body, where the face is; when two people are
// about as big, the one nearest `previous`, so the camera does not jump between them), else the biggest thing that
// is not tiny (at least 1% of the frame; the one nearest `previous` among the big ones). Sure finds (score 0.4+) come
// first; when there are none, weaker ones (0.25+) near the last place are used (a quarter of the frame away at most,
// more for each look in between that saw nothing: `missed`), so a ball or a product the model is less sure of is still
// followed, but a doubtful find across the frame does not pull the camera away. None when nothing is seen: the crop
// then keeps its place.
fn subject_centre(picture: &str, previous: Option<[f64; 2]>, missed: usize) -> Result<Option<[f64; 2]>> {
    let (width, height) = image::image_dimensions(picture)?;
    let (width, height) = (f64::from(width), f64::from(height));
    let found = look::objects(picture, &look::ObjectsOptions { min: Some(0.25), ..Default::default() })?;
    let things: Vec<look::Thing> = found.get("things").and_then(|t| serde_json::from_value(t.clone()).ok()).unwrap_or_default();
    let area = |t: &look::Thing| t.width * t.height;
    let centre_of = |t: &look::Thing| [(t.x + t.width / 2.0) / width, (t.y + t.height * if t.label == "person" { 0.35 } else { 0.5 }) / height];
    let near = |t: &look::Thing, [px, py]: [f64; 2]| (centre_of(t)[0] - px).hypot(centre_of(t)[1] - py);
    // Of these candidates, the ones about as big as the biggest (by `size`): the one nearest `previous`, else the biggest.
    let pick = |candidates: Vec<&look::Thing>, size: &dyn Fn(&look::Thing) -> f64| -> Option<[f64; 2]> {
        let biggest = candidates.iter().map(|t| size(t)).fold(0.0, f64::max);
        let big = candidates.into_iter().filter(|t| size(t) >= 0.6 * biggest);
        let chosen = match previous {
            Some(previous) => big.min_by(|a, b| near(a, previous).total_cmp(&near(b, previous))),
            None => big.max_by(|a, b| size(a).total_cmp(&size(b))),
        };
        chosen.map(centre_of)
    };
    // Sure finds anywhere; weak ones only near the last place (or when there is none yet).
    let trusted = |t: &&look::Thing, sure: f64| t.score >= sure && (sure >= 0.4 || previous.is_none_or(|previous| near(t, previous) <= 0.25 * (missed + 1) as f64));
    for sure in [0.4, 0.25] {
        let people: Vec<&look::Thing> = things.iter().filter(|t| t.label == "person" && trusted(t, sure)).collect();
        if !people.is_empty() {
            return Ok(pick(people, &area));
        }
    }
    for sure in [0.4, 0.25] {
        let others: Vec<&look::Thing> = things.iter().filter(|t| trusted(t, sure) && area(t) >= 0.01 * width * height).collect();
        if !others.is_empty() {
            return Ok(pick(others, &|t: &look::Thing| area(t) * t.score));
        }
    }
    Ok(None)
}

/// Options for `follow_filter`: the range of the input (seconds), how often to look (default 0.5) and smoothing (default 2).
#[derive(Debug, Clone, Default)]
pub struct FollowOptions {
    pub from: f64,
    pub to: f64,
    pub every: Option<f64>,
    pub smooth: Option<f64>,
}

/// An ffmpeg filter that crops to `aspect` and follows the subject, plus what it found.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Follow {
    pub filter: String, // run ffmpeg with `folder` as its working folder (it reads follow.txt there)
    pub width: u32,
    pub height: u32,
    pub found: usize, // how many looks saw the subject (the path's samples and one look on each side)
    pub cached: usize,
    pub path: Vec<Centre>, // the crop's top-left corner, in pixels
}

/// The follow filter for from..to of the input. Times in the filter start at 0 = `from` (the input is expected
/// to be trimmed to from..to). It writes follow.txt into `folder`: run ffmpeg with that folder as its working folder.
pub fn follow_filter(input: &str, aspect: &str, folder: &str, options: &FollowOptions) -> Result<Follow> {
    let VideoInfo { width, height, fps, .. } = info(input)?;
    let (width, height) = (f64::from(width), f64::from(height));
    let every = options.every.unwrap_or(0.5);
    let a = parse_aspect(aspect)?;
    let crop_w = (width.min(height * a) / 2.0).floor() * 2.0;
    let crop_h = (height.min(width / a) / 2.0).floor() * 2.0;
    let SubjectPath { centres, found, cached } = subject_path(input, options.from, options.to, every)?;

    // Smooth the path like a calm camera operator: a one-look mistake (the model picking something else for a
    // moment) is dropped first (the middle value of 5 looks), then a moving average glides between the rest. Then
    // the crop is kept inside the frame.
    let middle = |mut values: Vec<f64>| {
        values.sort_by(f64::total_cmp);
        values[values.len() / 2]
    };
    let steady: Vec<Centre> = (0..centres.len())
        .map(|k| {
            let near = &centres[k.saturating_sub(2)..(k + 3).min(centres.len())];
            Centre { time: centres[k].time, x: middle(near.iter().map(|n| n.x).collect()), y: middle(near.iter().map(|n| n.y).collect()) }
        })
        .collect();
    let reach = js_round(options.smooth.unwrap_or(2.0) / every / 2.0).max(1.0) as usize;
    let corners: Vec<Centre> = (0..steady.len())
        .map(|k| {
            let near = &steady[k.saturating_sub(reach)..(k + reach + 1).min(steady.len())];
            let cx = near.iter().map(|n| n.x).sum::<f64>() / near.len() as f64;
            let cy = near.iter().map(|n| n.y).sum::<f64>() / near.len() as f64;
            Centre {
                time: centres[k].time - options.from,
                x: (cx * width - crop_w / 2.0).max(0.0).min(width - crop_w),
                y: (cy * height - crop_h / 2.0).max(0.0).min(height - crop_h),
            }
        })
        .collect();

    // A crop position for every frame (straight lines between the samples), sent to ffmpeg's crop filter.
    let mut lines = Vec::new();
    let frames = ((options.to - options.from) * fps).ceil().max(0.0) as usize;
    for frame in 0..frames {
        let t = frame as f64 / fps;
        let after = corners.iter().position(|c| c.time >= t);
        let b = corners[after.unwrap_or(corners.len() - 1)];
        let p = corners[after.unwrap_or(corners.len()).saturating_sub(1)];
        let mix = if b.time == p.time { 0.0 } else { ((t - p.time) / (b.time - p.time)).clamp(0.0, 1.0) };
        let (x, y) = (js_round(p.x + (b.x - p.x) * mix), js_round(p.y + (b.y - p.y) * mix));
        lines.push(format!("{} crop@follow x {x}, crop@follow y {y};", to_fixed(t, 4)));
    }
    fs::write(Path::new(folder).join("follow.txt"), lines.join("\n"))?;
    let start = if lines.is_empty() { corners[0] } else { corners.iter().find(|c| c.time >= 0.0).copied().unwrap_or(corners[0]) };
    let length = options.to - options.from;
    Ok(Follow {
        filter: format!("sendcmd=f=follow.txt,crop@follow={crop_w}:{crop_h}:{}:{}", js_round(start.x), js_round(start.y)),
        width: crop_w as u32,
        height: crop_h as u32,
        found,
        cached,
        path: corners
            .iter()
            .filter(|c| c.time >= 0.0 && c.time <= length)
            .map(|c| Centre { time: round(c.time), x: js_round(c.x), y: js_round(c.y) })
            .collect(),
    })
}

/// What `generate` makes. Defaults: seconds 5, 1280x720, a new seed every time, model "auto", upscale "sharp", memory "auto".
#[derive(Debug, Clone, Default)]
pub struct GenerateVideo {
    pub prompt: String,
    pub image: Option<String>,     // the first picture
    pub end_image: Option<String>, // the last one
    pub seconds: Option<f64>,
    pub width: Option<f64>,
    pub height: Option<f64>,
    pub seed: Option<f64>,
    pub model: Option<String>, // auto | wan-5b | wan-14b
    pub sound: bool,
    pub draft: bool,
    pub upscale: Option<String>, // sharp | photo | art | fast | none
    pub memory: Option<String>,  // NVIDIA: auto | full | gpu | offload | small
}

/// Can `generate` run here: { installed, engine (the model it takes for a picture), models, endImage (it can go to a last
/// picture: only wan-14b), install (with the 14B model, the one to have for pictures), secondsPerItem (what 5 seconds
/// of clip take, going by the last one made here) }. The pack keeps that time in .packs/videogen/clips.json.
pub fn can_generate() -> Value {
    let models: Vec<&str> = ["wan-5b", "wan-14b"].into_iter().filter(|model| has_pack_model("videogen", model)).collect();
    let installed = is_pack_installed("videogen") && models.contains(&"wan-5b");
    let facts = read_json(&path_string(PACK_ENVIRONMENTS.join("videogen").join("clips.json"))).unwrap_or_default();
    let engine = if models.contains(&"wan-14b") { "wan-14b" } else { "wan-5b" };
    json!({
        "installed": installed,
        "engine": engine,
        "models": models,
        "endImage": installed && engine == "wan-14b",
        "install": format!("{CLI} install videogen --extra 14b"),
        "secondsPerItem": if installed { facts["seconds"][engine].clone() } else { Value::Null },
    })
}

/// Bring a picture to life, go from a first picture to a last one, or make a clip from a description alone (videogen
/// pack: Wan 2.2, see packs/videogen/run.py). It renders as big as this computer does well, then the clip is upscaled to
/// width x height (upscale: "sharp", a clean resize that stays true to photographed clips; "photo", "art" or "fast" with
/// the upscaler asset: "fast" and "art" draw outlines, which suits drawn clips only; or "none" to keep it as rendered).
/// Longer than 5 seconds: made in 5-second pieces that continue from each other; "a | b | c" gives each piece its own prompt.
/// sound: the words after "Sound:" in the prompt become the clip's sound (`sound generate`).
/// Answers the pack's result plus { rendered, width, height, upscaled, duration } (bench reads seconds, loadSeconds, ramGb, vramGb).
pub fn generate(output: &str, options: &GenerateVideo) -> Result<Answer> {
    let (prompt, sound_words) = match options.prompt.split_once("Sound:") {
        Some((prompt, words)) => (prompt.trim(), words.trim()),
        None => (options.prompt.trim(), ""),
    };
    if options.end_image.is_some() && options.image.is_none() {
        bail!("--end-image needs a first picture too: --image first.png");
    }
    if prompt.is_empty() {
        bail!("Describe the clip with --prompt, e.g. --prompt \"waves rolling onto a beach at sunset, slow camera push\".");
    }
    let width = even(options.width.unwrap_or(1280.0));
    let height = even(options.height.unwrap_or(720.0));
    let seconds = options.seconds.unwrap_or(5.0);
    let style = options.upscale.as_deref().unwrap_or("sharp");
    if !["sharp", "photo", "art", "fast", "none"].contains(&style) {
        bail!("--upscale must be sharp, photo, art, fast or none.");
    }
    with_temp_dir(|folder| {
        let frames = folder.join("frames");
        let mut args = strings![
            path_string(&frames), "--prompt", prompt, "--seconds", seconds, "--width", width, "--height", height,
            "--model", options.model.as_deref().unwrap_or("auto"), "--memory", options.memory.as_deref().unwrap_or("auto"),
        ];
        for (flag, picture) in [("--image", &options.image), ("--end-image", &options.end_image)] {
            if let Some(picture) = picture {
                // Absolute: the pack's worker may run in another folder (started by an earlier command).
                args.extend(strings![flag, path_string(std::path::absolute(require_file(picture)?)?)]);
            }
        }
        if let Some(seed) = options.seed {
            args.extend(strings!["--seed", seed]);
        }
        if options.draft {
            args.push("--draft".into());
        }
        // The sound first: when it cannot be made, that is known before the long wait for the picture.
        let sound = file_in(folder, "sound.wav");
        if options.sound {
            if sound_words.is_empty() {
                bail!("Say what is heard at the end of --prompt, after \"Sound:\", e.g. \"... Sound: waves breaking on rocks, distant gulls, wind\".");
            }
            make_sound(&sound, sound_words, seconds, options.seed)?;
        }
        let result = run_pack("videogen", &args)?;
        let number = |name: &str| result[name].as_f64().unwrap_or(0.0);
        let (rendered_width, rendered_height, fps) = (number("width"), number("height"), number("fps"));
        let mut clip = file_in(folder, "raw.mp4");
        ffmpeg(&strings!["-framerate", fps, "-i", file_in(&frames, "%05d.png"), "-c:v", "libx264", "-pix_fmt", "yuv420p", "-crf", "12", clip])?;
        fs::remove_dir_all(&frames)?;
        // The 14B model makes 16 frames a second: the ones between are added, so the clip fits a 24 fps film.
        if fps < 24.0 && !options.draft {
            let smooth = file_in(folder, "smooth.mp4");
            interpolate(&clip, &smooth, 24.0, "auto")?;
            clip = smooth;
        }
        let mut upscaled = "no".to_string();
        let (w, h) = (f64::from(width), f64::from(height));
        let bigger = (w / rendered_width).max(h / rendered_height); // 1280x704 for 1280x720 is as good as there
        if bigger > 1.1 && style != "none" && !options.draft {
            if style == "sharp" {
                upscaled = style.to_string();
            } else if is_asset_installed("upscaler") {
                let big = file_in(folder, "big.mp4");
                upscale(&clip, &big, &UpscaleOptions { width: Some(rendered_width * bigger.min(4.0)), style: Some(style.to_string()), scale: None })?;
                clip = big;
                upscaled = style.to_string();
            } else {
                upscaled = format!("resized ({CLI} install upscaler for AI detail)");
            }
        }
        // The model works in blocks of 32 pixels (960x540 renders as 960x544): fill exactly the frame asked for, cropping the edges.
        let mut finish = strings!["-i", clip];
        if options.sound {
            finish.extend(strings!["-i", sound, "-map", "0:v:0", "-map", "1:a:0", "-af", "apad", "-shortest", "-c:a", "aac", "-b:a", "192k"]);
        }
        if style == "none" || (rendered_width == w && rendered_height == h) {
            finish.extend(strings!["-c:v", "copy"]);
        } else {
            let sharpen = if upscaled == "sharp" { ",cas=0.6" } else { "" };
            let fill = format!("scale={width}:{height}:force_original_aspect_ratio=increase:flags=lanczos,crop={width}:{height}{sharpen}");
            finish.extend(strings!["-vf", fill, "-c:v", "libx264", "-crf", "16", "-pix_fmt", "yuv420p"]);
        }
        finish.push(output.to_string());
        ffmpeg(&finish)?;
        // The pack's result, then what was made (width and height replace the rendered size, in place).
        let made_clip = info(output)?;
        let mut made = answer(&result)?;
        made.insert("rendered".into(), json!({ "width": result["width"], "height": result["height"], "fps": fps, "frames": result["frames"] }));
        made.insert("width".into(), json!(made_clip.width));
        made.insert("height".into(), json!(made_clip.height));
        made.insert("fps".into(), json!(round(made_clip.fps)));
        made.insert("upscaled".into(), json!(upscaled));
        made.insert("frames".into(), json!(js_round(made_clip.picture_duration * made_clip.fps)));
        made.insert("duration".into(), json!(round(made_clip.duration)));
        Ok(made)
    })
}

// The sound of a generated clip, as long as the clip: `sound generate`, from the words after "Sound:", repeated when the
// clip is longer than the model's longest sound.
fn make_sound(output: &str, words: &str, seconds: f64, seed: Option<f64>) -> Result<()> {
    let once = seconds.min(sound::longest_generated());
    let options = sound::GenerateSound { prompt: words.to_string(), duration: Some(once), seed, model: None };
    if once == seconds {
        return sound::generate(output, &options).map(|_| ());
    }
    let part = format!("{output}.once.wav");
    sound::generate(&part, &options)?;
    sound::lengthen(&part, output, seconds)
}

/// Picture-in-picture: a small video in a corner of the main one. Sound comes from the main video.
/// size: width of the small video as a part of the main width. corner: top-left|top-right|bottom-left|bottom-right.
pub fn pip(main: &str, small: &str, output: &str, corner: &str, size: f64, margin: f64) -> Result<()> {
    let small_info = require_picture(small)?;
    let source = require_picture(main)?;
    if !(0.05..=1.0).contains(&size) {
        bail!("--size is the small video's width as a part of the main one: 0.05 to 1.");
    }
    let (width, height) = (f64::from(source.width), f64::from(source.height));
    let w = js_round(width * size / 2.0) * 2.0;
    let m = js_round(width.min(height) * margin);
    let positions = [
        ("top-left", format!("{m}:{m}")),
        ("top-right", format!("W-w-{m}:{m}")),
        ("bottom-left", format!("{m}:H-h-{m}")),
        ("bottom-right", format!("W-w-{m}:H-h-{m}")),
    ];
    let Some((_, position)) = positions.iter().find(|(name, _)| *name == corner) else {
        bail!("--corner must be one of: {}", positions.map(|(name, _)| name).join(", "));
    };
    let graph = format!(
        "[0:v]{}null[main];[1:v]{}scale={w}:-2,setsar=1[s];[main][s]overlay={position}:eof_action=pass,{}[v]",
        first_filters(&source),
        first_filters(&small_info),
        last_filters(output)
    );
    let mut args = strings!["-i", main, "-i", small, "-filter_complex", graph, "-map", "[v]"];
    args.extend(sound_map(output));
    args.extend(encoder_args(output));
    args.extend(sound_args(&source, output, false));
    args.push(output.to_string());
    ffmpeg(&args)
}

// A program inside an installed asset (.exe on Windows), or an error that says how to install it.
fn asset_program(asset: &str, program: &str, purpose: &str) -> Result<String> {
    let path = ASSETS.join(asset).join(exe_name(program));
    if !path.exists() {
        bail!("{purpose} needs the {asset}. Run: {CLI} install {asset}");
    }
    Ok(path_string(path))
}

// Run a frame-by-frame AI program that writes `total` frames into `folder`, telling how far it is (and about how long
// is left) on stderr every 5 seconds, and in the background job's progress. Upscaling a long clip takes minutes.
fn run_with_progress(program: &str, args: &[String], folder: &Path, total: usize, what: &str) -> Result<()> {
    let done = std::sync::atomic::AtomicBool::new(false);
    let started = Instant::now();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let mut told = Instant::now();
            while !done.load(std::sync::atomic::Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(200));
                if told.elapsed().as_secs_f64() < 5.0 {
                    continue;
                }
                told = Instant::now();
                let made = fs::read_dir(folder).map(|d| d.count()).unwrap_or(0).min(total);
                let left = if made > 0 { format!(", about {} s left", js_round(started.elapsed().as_secs_f64() * (total - made) as f64 / made as f64)) } else { String::new() };
                let text = format!("{what}: {made} of {total} frames{left}");
                // In a background job job_progress writes the line (once); otherwise it goes to stderr here.
                if std::env::var_os("JOEDIT_JOB").is_some() { job_progress(&text) } else { eprintln!("{text}") }
            }
        });
        let result = run(program, args);
        done.store(true, std::sync::atomic::Ordering::Relaxed);
        result.map(|_| ())
    })
}

// The steady frame rate a video's frames are taken at (and put back at) for frame-by-frame AI work: its own
// exact rate, or for phone footage whose rate changes, the standard rate nearest its average (about as many frames
// to work on as it has, and a rate every player knows; the length stays the clip's).
fn steady_rate(source: &VideoInfo) -> String {
    if source.fps <= 0.0 {
        "30".to_string()
    } else if source.vfr {
        standard_rate(source.avg_fps)
    } else {
        source.rate.clone()
    }
}

// Every frame of a video as numbered PNGs (00000001.png …) in a folder, at a steady `rate`. Returns how many.
fn frames_to(input: &str, source: &VideoInfo, rate: &str, folder: &Path) -> Result<usize> {
    fs::create_dir_all(folder)?;
    let filters = format!("{}fps={rate}", first_filters(source));
    ffmpeg(&strings!["-i", input, "-map", "0:v:0", "-vf", filters, file_in(folder, "%08d.png")])?;
    Ok(fs::read_dir(folder)?.count())
}

// Numbered PNGs back into a video at `rate`, with the sound of `source` (copied, so it keeps its whole length).
fn frames_from(folder: &Path, rate: &str, input: &str, source: &VideoInfo, output: &str, filter: Option<&str>) -> Result<()> {
    let mut args = strings!["-framerate", rate, "-i", file_in(folder, "%08d.png"), "-i", input, "-map", "0:v"];
    args.extend(if takes_audio(output) { strings!["-map", "1:a:0?"] } else { strings!["-an"] });
    let filters = match filter {
        Some(filter) => format!("{filter},{}", last_filters(output)),
        None => last_filters(output).to_string(),
    };
    args.extend(strings!["-vf", filters]);
    args.extend(encoder_args(output));
    args.extend(sound_args(source, output, false));
    args.push(output.to_string());
    ffmpeg(&args)
}

/// Options for `upscale`: scale (2-4) or the final width; style "photo" | "art" | "fast".
#[derive(Debug, Clone, Default)]
pub struct UpscaleOptions {
    pub scale: Option<f64>,
    pub width: Option<f64>,
    pub style: Option<String>,
}

/// Make a video bigger with AI-restored detail, frame by frame (upscaler asset, Real-ESRGAN on the GPU).
/// Give scale (2-4) or the final width. style: "photo" (real footage, best), "art" (drawn, anime, graphics) or
/// "fast" (a small model trained on animation: about 10x quicker, and it draws outlines on real footage). Answers { width, height, style, seconds }.
pub fn upscale(input: &str, output: &str, options: &UpscaleOptions) -> Result<Answer> {
    let source = require_picture(input)?;
    let program = asset_program("upscaler", "realesrgan-ncnn-vulkan", "Upscaling")?;
    let VideoInfo { width, height, .. } = source;
    let target_width = even(options.width.unwrap_or(f64::from(width) * options.scale.unwrap_or(2.0)));
    let target_height = even(f64::from(height) * f64::from(target_width) / f64::from(width));
    if target_width <= width {
        bail!("The video is already {width}x{height}; ask for a bigger --width or a --scale of 2-4.");
    }
    if target_width > width * 4 {
        bail!("At most 4 times bigger ({} wide) in one go.", width * 4);
    }
    let style = options.style.as_deref().unwrap_or("photo");
    let models = [("photo", "realesrgan-x4plus"), ("art", "realesrgan-x4plus-anime"), ("fast", "realesr-animevideov3")];
    let Some((_, model)) = models.iter().find(|(name, _)| *name == style) else {
        bail!("--style must be one of: {}", models.map(|(name, _)| name).join(", "));
    };
    // The photo and art models only make 4x; the fast one makes 2, 3 or 4x. The result is resized to the exact size.
    let factor = if style == "fast" { (f64::from(target_width) / f64::from(width)).ceil().clamp(2.0, 4.0) } else { 4.0 };
    let started = Instant::now();
    with_temp_dir(|folder| {
        let small = folder.join("small");
        let big = folder.join("big");
        let rate = steady_rate(&source);
        let frames = frames_to(input, &source, &rate, &small)?;
        fs::create_dir(&big)?;
        let models_folder = ASSETS.join("upscaler").join("models");
        let args = strings!["-i", path_string(&small), "-o", path_string(&big), "-n", model, "-s", factor, "-f", "png", "-m", path_string(models_folder)];
        run_with_progress(&program, &args, &big, frames, "upscaling")?;
        if fs::read_dir(&big)?.count() != frames {
            bail!("The upscaler did not make every frame (is the GPU driver up to date? Vulkan is needed on Windows and Linux).");
        }
        frames_from(&big, &rate, input, &source, output, Some(&format!("scale={target_width}:{target_height}:flags=lanczos")))
    })?;
    answer(json!({ "width": target_width, "height": target_height, "style": style, "seconds": round(started.elapsed().as_secs_f64()) }))
}

/// Smooth slow motion or higher frame rates by inventing in-between frames. With the interpolator asset (RIFE, AI)
/// the new frames follow real motion; without it, ffmpeg's motion interpolation is used (quicker, can smear).
/// method: auto | ai | motion. Answers { method, fps }.
pub fn interpolate(input: &str, output: &str, fps: f64, method: &str) -> Result<Answer> {
    let source = require_picture(input)?;
    if !["auto", "ai", "motion"].contains(&method) {
        bail!("--method must be auto, ai or motion.");
    }
    if !(1.0..=240.0).contains(&fps) {
        bail!("--fps is 1 to 240.");
    }
    let ai = method == "ai" || (method == "auto" && is_asset_installed("interpolator"));
    if !ai {
        // The filter never shows the last frames of a clip (it waits for the ones after them): 4 copies of the last frame
        // follow, and the result is cut to the clip's own length.
        let length = if source.picture_duration > 0.0 { source.picture_duration } else { source.duration };
        let frames = js_round(length * fps).max(1.0);
        let filter = format!("tpad=stop_mode=clone:stop=4,minterpolate=fps={fps}:mi_mode=mci:mc_mode=aobmc:me_mode=bidir:vsbmc=1,trim=end_frame={frames}");
        edit_picture(input, output, &filter)?;
        return answer(json!({ "method": "motion", "fps": fps }));
    }
    let program = asset_program("interpolator", "rife-ncnn-vulkan", "AI interpolation")?;
    let rate = steady_rate(&source);
    if fps <= fraction(&rate) + 0.01 {
        bail!("The video is already {} fps; ask for more with --fps.", source.fps);
    }
    with_temp_dir(|folder| {
        let frames = frames_to(input, &source, &rate, &folder.join("in"))?;
        let wanted = js_round(frames as f64 * fps / fraction(&rate));
        fs::create_dir(folder.join("out"))?;
        // rife-v4.6 can put in any number of frames between two (not just doubling).
        let model = ASSETS.join("interpolator").join("rife-v4.6");
        let args = strings!["-i", file_in(folder, "in"), "-o", file_in(folder, "out"), "-m", path_string(model), "-n", wanted, "-f", "%08d.png"];
        run_with_progress(&program, &args, &folder.join("out"), wanted as usize, "interpolating")?;
        frames_from(&folder.join("out"), &fps.to_string(), input, &source, output, None)
    })?;
    answer(json!({ "method": "ai", "fps": fps }))
}

/// Change format based on the output file extension (e.g. .mov -> .mp4). Videos come out playable everywhere
/// (see "How every video command writes"); a picture stream that already fits the new container is copied.
pub fn convert(input: &str, output: &str) -> Result<()> {
    let source = info(&require_file(input)?)?;
    if source.width == 0 || has_extension(output, &["mp3", "wav", "m4a", "aac", "flac", "ogg", "opus"]) {
        return ffmpeg(&["-i", input, "-map", "0:a:0", "-vn", output]);
    }
    let mut args = strings!["-i", input, "-map", "0:v:0"];
    args.extend(sound_map(output));
    args.extend(copy_or_encode(&source, output));
    args.extend(sound_args(&source, output, false));
    args.push(output.to_string());
    ffmpeg(&args)
}

/// Read the effect flags (used by video effects and picture effects).
pub fn effect_flags(a: &Args) -> Result<Effects> {
    Ok(Effects {
        grain: a.number("grain")?,
        vignette: a.number("vignette")?,
        letterbox: a.number("letterbox")?,
        glow: a.number("glow")?,
        chromatic: a.number("chromatic")?,
        sharpen: a.number("sharpen")?,
    })
}

// ---------- Commands ----------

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
            "resize",
            Command::new("resize <input> <output> [--width N] [--height N]", |a| {
                let (input, output) = in_out(a)?;
                resize(&input, &output, optional_number_flag(a, "width", 0.0)?, optional_number_flag(a, "height", 0.0)?)?;
                answer(())
            }),
        ),
        (
            "crop",
            Command::new("crop <input> <output> --x N --y N --width N --height N", |a| {
                let (input, output) = in_out(a)?;
                crop(&input, &output, number_flag(a, "x")?, number_flag(a, "y")?, number_flag(a, "width")?, number_flag(a, "height")?)?;
                answer(())
            }),
        ),
        (
            "rotate",
            Command::new("rotate <input> <output> --degrees 90|180|270", |a| {
                let (input, output) = in_out(a)?;
                rotate(&input, &output, number_flag(a, "degrees")?)?;
                answer(())
            }),
        ),
        (
            "flip",
            Command::new("flip <input> <output> --direction horizontal|vertical", |a| {
                let (input, output) = in_out(a)?;
                flip(&input, &output, &string_flag(a, "direction")?)?;
                answer(())
            }),
        ),
        (
            "speed",
            Command::new("speed <input> <output> --factor 0.5..100", |a| {
                let (input, output) = in_out(a)?;
                speed(&input, &output, number_flag(a, "factor")?)?;
                answer(())
            }),
        ),
        (
            "mute",
            Command::new("mute <input> <output>", |a| {
                let (input, output) = in_out(a)?;
                mute(&input, &output)?;
                answer(())
            }),
        ),
        (
            "extract-audio",
            Command::new("extract-audio <input> <output.mp3|.wav|.m4a>", |a| {
                let (input, output) = in_out(a)?;
                extract_audio(&input, &output)?;
                answer(())
            }),
        ),
        (
            "add-audio",
            Command::new("add-audio <input> <output> --audio FILE", |a| {
                let (input, output) = in_out(a)?;
                add_audio(&input, &string_flag(a, "audio")?, &output)?;
                answer(())
            }),
        ),
        (
            "concat",
            Command::new("concat <input1> <input2> [more inputs...] <output>", |a| {
                let files = &a.positional;
                if files.len() < 3 {
                    bail!("Give at least 2 inputs and 1 output.");
                }
                concat(&files[..files.len() - 1], &files[files.len() - 1])?;
                answer(())
            }),
        ),
        (
            "fade",
            Command::new("fade <input> <output> [--in SECONDS] [--out SECONDS] [--color black|white]  (picture and sound)", |a| {
                let (input, output) = in_out(a)?;
                fade(&input, &output, optional_number_flag(a, "in", 0.0)?, optional_number_flag(a, "out", 0.0)?, a.flag("color").unwrap_or("black"))?;
                answer(())
            }),
        ),
        (
            "reverse",
            Command::new("reverse <input> <output>  (plays backwards, picture and sound)", |a| {
                let (input, output) = in_out(a)?;
                reverse(&input, &output)?;
                answer(())
            }),
        ),
        (
            "stabilize",
            Command::new("stabilize <input> <output> [--strength 0..1] [--zoom 0.05]  (calms shaky handheld video; zoom hides the moving edges)", |a| {
                let (input, output) = in_out(a)?;
                stabilize(&input, &output, optional_number_flag(a, "strength", 0.5)?, optional_number_flag(a, "zoom", 0.05)?)?;
                answer(())
            }),
        ),
        (
            "overlay",
            Command::new(
                "overlay <input> <picture|video> <output> [--x 0..1] [--y 0..1] [--width 0..1] [--at S] [--duration S] [--opacity 0..1] [--fade S]  (logo, watermark, sticker; x/y = its centre)",
                |a| {
                    if a.positional.len() < 3 {
                        bail!("Give the video, the picture or video to put on top, and the output.");
                    }
                    let options = OverlayOptions {
                        x: a.number("x")?,
                        y: a.number("y")?,
                        width: a.number("width")?,
                        at: a.number("at")?,
                        duration: a.number("duration")?,
                        opacity: a.number("opacity")?,
                        fade: a.number("fade")?,
                    };
                    overlay(a.arg(0), a.arg(1), a.arg(2), &options)?;
                    answer(())
                },
            ),
        ),
        (
            "frame",
            Command::new("frame <input> <output.png|.jpg> --time SECONDS", |a| {
                let (input, output) = in_out(a)?;
                frame(&input, &output, number_flag(a, "time")?)?;
                answer(())
            }),
        ),
        (
            "gif",
            Command::new("gif <input> <output.gif> [--fps N] [--width N]", |a| {
                let (input, output) = in_out(a)?;
                gif(&input, &output, optional_number_flag(a, "fps", 10.0)?, optional_number_flag(a, "width", 480.0)?)?;
                answer(())
            }),
        ),
        (
            "text",
            Command::new(format!("text <input> <output> --text \"words\" [--x N] [--y N] [--at S] [--duration S] [--fade S] {TEXT_FLAGS}"), |a| {
                let (input, output) = in_out(a)?;
                let timing = TextTiming { at: a.number("at")?, duration: a.number("duration")?, fade: a.number("fade")? };
                let (x, y) = (optional_number_flag(a, "x", 10.0)?, optional_number_flag(a, "y", 10.0)?);
                text_timed(&input, &output, &string_flag(a, "text")?, x, y, &text_style(a, 32.0)?, &timing)?;
                answer(())
            }),
        ),
        (
            "grade",
            Command::new("grade <input> <output> --look cinematic|teal-orange|noir|vintage|warm|cool|bleach|vivid|film-print|film-night|film-portrait|film-slide|film-silver|film-faded|look.cube [--strength 0..1]", |a| {
                let (input, output) = in_out(a)?;
                grade(&input, &output, &string_flag(a, "look")?, optional_number_flag(a, "strength", 1.0)?)?;
                answer(())
            }),
        ),
        (
            "effects",
            Command::new("effects <input> <output> [--grain 0..1] [--vignette 0..1] [--letterbox 2.39] [--glow 0..1] [--chromatic PX] [--sharpen 0..1]", |a| {
                let (input, output) = in_out(a)?;
                effects(&input, &output, &effect_flags(a)?)?;
                answer(())
            }),
        ),
        (
            "captions",
            Command::new(
                "captions <input> <output> [--transcript words.json] [--style karaoke|pop|bold|minimal] [--position bottom|center|top] [--animation none|fade|pop] [--font \"Bebas Neue\"] [--size N] [--color white] [--highlight \"#FFD166\"] [--box \"rgba(0,0,0,0.6)\"|none] [--uppercase] [--max-chars N] [--max-lines 2] [--margin 0.12] [--speakers] [--brand brand.json] [--model base]  (--speakers: a color per speaker; use a transcript from listen speakers)",
                |a| {
                    let (input, output) = in_out(a)?;
                    let layout = graphics::CaptionLayout {
                        font: a.flag_string("font"),
                        size: a.number("size")?,
                        color: a.flag_string("color"),
                        highlight: a.flag_string("highlight"),
                        background: a.flag_string("box"),
                        uppercase: a.flag("uppercase").map(|v| v != "false"),
                        max_chars: a.number("max-chars")?.map(|n| n.max(1.0) as usize),
                        max_lines: a.number("max-lines")?.map(|n| n.max(1.0) as usize),
                        margin: a.number("margin")?,
                        animation: a.flag_string("animation"),
                    };
                    let options = CaptionsOptions {
                        transcript: a.flag_string("transcript"),
                        style: a.flag("style").map(graphics::CaptionStyle::parse).transpose()?,
                        position: a.flag_string("position"),
                        model: a.flag_string("model"),
                        brand: a.flag_string("brand"),
                        speakers: a.is_true("speakers"),
                        layout,
                    };
                    answer(captions(&input, &output, &options)?)
                },
            ),
        ),
        (
            "remove-fillers",
            Command::new(
                format!(
                    "remove-fillers <input> <output> [--transcript words.json] [--transcript-out cut.json] [--words {},...] [--repeats true|false] [--model base]  (cuts um, uh and stutters; --transcript-out saves the transcript for the cut file)",
                    FILLERS[..3].join(",")
                ),
                |a| {
                    let (input, output) = in_out(a)?;
                    let options = FillerOptions {
                        transcript: a.flag_string("transcript"),
                        words: a.flag("words").map(|w| w.split(',').map(|w| w.trim().to_string()).collect()),
                        repeats: a.flag("repeats") != Some("false"),
                        model: a.flag_string("model"),
                        transcript_out: a.flag_string("transcript-out"),
                    };
                    remove_fillers(&input, &output, &options)
                },
            ),
        ),
        (
            "blur-faces",
            Command::new("blur-faces <input> <output> [--every 0.2] [--strength 1] [--pad 0.3] [--min 0.6]  (needs: install faces)", |a| {
                let (input, output) = in_out(a)?;
                let options = BlurFacesOptions {
                    every: Some(optional_number_flag(a, "every", 0.2)?),
                    strength: Some(optional_number_flag(a, "strength", 1.0)?),
                    pad: Some(optional_number_flag(a, "pad", 0.3)?),
                    min: a.number("min")?,
                };
                blur_faces(&input, &output, &options)
            }),
        ),
        (
            "remove-silence",
            Command::new(
                "remove-silence <input> <output> [--min 0.6] [--db -35] [--pad 0.1] [--transcript words.json] [--transcript-out cut.json] [--model base]  (automatic jump cuts; --transcript-out saves the transcript for the cut file)",
                |a| {
                    let (input, output) = in_out(a)?;
                    let words = TranscriptOut { transcript: a.flag_string("transcript"), output: a.flag_string("transcript-out"), model: a.flag_string("model") };
                    let (min, db, pad) = (optional_number_flag(a, "min", 0.6)?, optional_number_flag(a, "db", -35.0)?, optional_number_flag(a, "pad", 0.1)?);
                    remove_silence_with(&input, &output, min, db, pad, &words)
                },
            ),
        ),
        (
            "reframe",
            Command::new(
                "reframe <input> <output> --aspect 9:16|1:1|4:5|16:9 [--x 0..1] [--y 0..1]  (0.5 = centre)  |  --follow [--smooth 2] [--every 0.5]  (follows the subject; needs: install objects)  [--width 1080]  (output width)",
                |a| {
                    let (input, output) = in_out(a)?;
                    let width = a.number("width")?;
                    if a.is_true("follow") {
                        let (every, smooth) = (optional_number_flag(a, "every", 0.5)?, optional_number_flag(a, "smooth", 2.0)?);
                        return reframe_follow_to(&input, &output, &string_flag(a, "aspect")?, every, smooth, width);
                    }
                    reframe_to(&input, &output, &string_flag(a, "aspect")?, optional_number_flag(a, "x", 0.5)?, optional_number_flag(a, "y", 0.5)?, width)?;
                    answer(())
                },
            ),
        ),
        (
            "generate",
            Command::new(
                r#"generate <output.mp4> --prompt "what happens, camera move, style" [--image first.png] [--end-image last.png] [--seconds 5] [--width 1280] [--height 720] [--seed N] [--model auto|wan-14b|wan-5b] [--draft] [--sound] [--upscale sharp|photo|art|fast|none] [--memory auto|full|gpu|offload|small]  (with --image and wan-14b the clip stays true to the picture: make a still first, then bring it to life; --end-image needs wan-14b; --draft: small and quick, to judge the motion; --sound: from the words after "Sound:" in the prompt; --memory: NVIDIA only; needs: install videogen [--extra 14b], a Mac with Apple Silicon or an NVIDIA GPU with 8 GB+)"#,
                |a| {
                    if a.arg(0).is_empty() {
                        bail!("Missing output path.");
                    }
                    let options = GenerateVideo {
                        prompt: a.flag("prompt").unwrap_or("").to_string(),
                        image: a.flag_string("image"),
                        end_image: a.flag_string("end-image"),
                        seconds: a.number("seconds")?,
                        width: a.number("width")?,
                        height: a.number("height")?,
                        seed: a.number("seed")?,
                        model: a.flag_string("model"),
                        sound: a.is_true("sound"),
                        draft: a.is_true("draft"),
                        upscale: a.flag_string("upscale"),
                        memory: a.flag_string("memory"),
                    };
                    generate(a.arg(0), &options)
                },
            ),
        ),
        (
            "talk",
            Command::new(r#"talk <photo> <voice.wav> <output.mp4> --consent "who is pictured, and that they agreed" [--emotion neutral|happy|sad|angry|surprise|fear|disgust|contempt] [--motion 1] [--seed N]  (only the face and head move; best: a face towards the camera with its mouth closed or nearly; needs: install talk)"#, |a| {
                if a.positional.len() < 3 {
                    bail!("Give the photo, the voice recording and the output.");
                }
                let options = TalkOptions { emotion: a.flag_string("emotion"), motion: a.number("motion")?, seed: a.number("seed")? };
                talk(a.arg(0), a.arg(1), a.arg(2), a.flag("consent").unwrap_or(""), &options)
            }),
        ),
        (
            "pip",
            Command::new("pip <main> <small> <output> [--corner bottom-right] [--size 0.3]", |a| {
                if a.positional.len() < 3 {
                    bail!("Give the main video, the small video and the output.");
                }
                pip(&require_file(a.arg(0))?, a.arg(1), a.arg(2), a.flag("corner").unwrap_or("bottom-right"), optional_number_flag(a, "size", 0.3)?, 0.03)?;
                answer(())
            }),
        ),
        (
            "interpolate",
            Command::new("interpolate <input> <output> [--fps 60] [--method auto|ai|motion]  (smooth motion by inventing in-between frames; ai = install interpolator)", |a| {
                let (input, output) = in_out(a)?;
                interpolate(&input, &output, optional_number_flag(a, "fps", 60.0)?, a.flag("method").unwrap_or("auto"))
            }),
        ),
        (
            "upscale",
            Command::new("upscale <input> <output> [--scale 2|3|4] [--width 1920] [--style photo|art|fast]  (AI detail, needs: install upscaler)", |a| {
                let (input, output) = in_out(a)?;
                upscale(&input, &output, &UpscaleOptions { scale: a.number("scale")?, width: a.number("width")?, style: a.flag_string("style") })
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
