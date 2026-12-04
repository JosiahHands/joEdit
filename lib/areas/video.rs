//! Video editing with the bundled FFmpeg 8: trim, resize, crop, join, fades, overlays, text, color grades and
//! film effects, captions, jump cuts, filler removal, face blurring, subject-following reframes, AI upscaling and
//! interpolation (assets) and AI video generation (videogen pack).
//!
//! CLI:     joedit video <command> <input> <output> [--flags]
//! Library: joedit::areas::video::trim(...)

use crate::areas::{graphics, listen, look, picture};
use crate::core::shared::*;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;
use std::time::{Instant, UNIX_EPOCH};

/// Duration, size, frame rate and whether there is sound.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoInfo {
    pub duration: f64, // seconds
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub has_audio: bool,
}

/// Duration, size, frame rate and whether there is sound.
pub fn info(input: &str) -> Result<VideoInfo> {
    let data = probe(input)?;
    let video = data.video();
    Ok(VideoInfo {
        duration: data.duration(),
        width: video.map(|v| v.width).unwrap_or(0),
        height: video.map(|v| v.height).unwrap_or(0),
        // Frame rate comes as a fraction like "30000/1001".
        fps: video.map(|v| round(v.fps())).unwrap_or(0.0),
        has_audio: data.audio().is_some(),
    })
}

/// Keep only the part between start and end (in seconds).
pub fn trim(input: &str, output: &str, start: f64, end: f64) -> Result<()> {
    if end <= start {
        bail!("--end must be bigger than --start.");
    }
    // Starting past the end would make an empty file, so say so instead.
    let length = info(input)?.duration;
    if start >= length {
        bail!("--start {start} is after the end of the input ({}s).", round(length));
    }
    ffmpeg(&strings!["-i", input, "-ss", start, "-to", end, output])
}

/// Resize. Give width, height, or both (0 = not given). With one, the aspect ratio is kept.
pub fn resize(input: &str, output: &str, width: f64, height: f64) -> Result<()> {
    if width == 0.0 && height == 0.0 {
        bail!("Give --width, --height, or both.");
    }
    // -2 means "keep aspect ratio, rounded to an even number" (needed by most codecs).
    let size = |n: f64| if n == 0.0 { "-2".to_string() } else { n.to_string() };
    ffmpeg(&strings!["-i", input, "-vf", format!("scale={}:{}", size(width), size(height)), "-c:a", "copy", output])
}

/// Cut out a rectangle starting at (x, y).
pub fn crop(input: &str, output: &str, x: f64, y: f64, width: f64, height: f64) -> Result<()> {
    ffmpeg(&strings!["-i", input, "-vf", format!("crop={width}:{height}:{x}:{y}"), "-c:a", "copy", output])
}

/// Rotate clockwise by 90, 180 or 270 degrees.
pub fn rotate(input: &str, output: &str, degrees: f64) -> Result<()> {
    let filter = match degrees {
        90.0 => "transpose=clock",
        180.0 => "hflip,vflip",
        270.0 => "transpose=cclock",
        _ => bail!("--degrees must be 90, 180 or 270."),
    };
    ffmpeg(&["-i", input, "-vf", filter, "-c:a", "copy", output])
}

/// Mirror the video. direction: "horizontal" (left-right) or "vertical" (top-bottom).
pub fn flip(input: &str, output: &str, direction: &str) -> Result<()> {
    let filter = match direction {
        "horizontal" => "hflip",
        "vertical" => "vflip",
        _ => bail!("--direction must be \"horizontal\" or \"vertical\"."),
    };
    ffmpeg(&["-i", input, "-vf", filter, "-c:a", "copy", output])
}

/// Change playback speed. 2 = twice as fast, 0.5 = half speed.
pub fn speed(input: &str, output: &str, factor: f64) -> Result<()> {
    if !(0.5..=100.0).contains(&factor) {
        bail!("--factor must be between 0.5 and 100.");
    }
    let mut args = strings!["-i", input, "-filter:v", format!("setpts=PTS/{factor}")];
    // Only change the sound's speed when there is sound (a silent video has none).
    if info(input)?.has_audio {
        args.extend(strings!["-filter:a", format!("atempo={factor}")]);
    }
    args.push(output.to_string());
    ffmpeg(&args)
}

/// Remove the sound.
pub fn mute(input: &str, output: &str) -> Result<()> {
    ffmpeg(&["-i", input, "-an", "-c:v", "copy", output])
}

/// Save only the sound (format from the output extension, e.g. .mp3 or .wav).
pub fn extract_audio(input: &str, output: &str) -> Result<()> {
    if !info(input)?.has_audio {
        bail!("Input has no audio.");
    }
    ffmpeg(&["-i", input, "-vn", output])
}

/// Replace the video's sound with an audio file. Output stops at the shorter of the two.
pub fn add_audio(input: &str, audio: &str, output: &str) -> Result<()> {
    require_file(audio)?;
    ffmpeg(&["-i", input, "-i", audio, "-map", "0:v", "-map", "1:a:0", "-c:v", "copy", "-shortest", output])
}

/// Join videos one after another, at the first one's size (other shapes get bars, never stretched).
/// If any clip has sound, the clips without sound get silence, so no sound is lost.
pub fn concat(inputs: &[String], output: &str) -> Result<()> {
    if inputs.len() < 2 {
        bail!("Give at least 2 inputs.");
    }
    let infos = inputs.iter().map(|input| require_picture(input)).collect::<Result<Vec<_>>>()?;
    // Everything takes the first clip's size and frame rate.
    let width = even(f64::from(infos[0].width));
    let height = even(f64::from(infos[0].height));
    let fps = if infos[0].fps > 0.0 { infos[0].fps } else { 30.0 };
    let with_audio = infos.iter().any(|i| i.has_audio);

    let mut args: Vec<String> = inputs.iter().flat_map(|file| strings!["-i", file]).collect();
    let mut count = inputs.len(); // ffmpeg inputs so far (silences are added after the clips)
    let mut parts: Vec<String> = Vec::new();
    let mut joined = String::new();
    for (n, clip) in infos.iter().enumerate() {
        parts.push(format!(
            "[{n}:v]scale={width}:{height}:force_original_aspect_ratio=decrease,pad={width}:{height}:(ow-iw)/2:(oh-ih)/2,setsar=1,fps={fps},format=yuv420p[v{n}]"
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
                "[{source}]aresample=48000,aformat=sample_fmts=fltp:channel_layouts=stereo,apad,atrim=end={},asetpts=PTS-STARTPTS[a{n}]",
                clip.duration
            ));
            joined += &format!("[a{n}]");
        }
    }
    let (a, labels) = if with_audio { (1, "[v][a]") } else { (0, "[v]") };
    parts.push(format!("{joined}concat=n={}:v=1:a={a}{labels}", inputs.len()));
    args.extend(strings!["-filter_complex", parts.join(";"), "-map", "[v]"]);
    if with_audio {
        args.extend(strings!["-map", "[a]"]);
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

/// Save the frame at `time` seconds as a picture.
pub fn frame(input: &str, output: &str, time: f64) -> Result<()> {
    let duration = require_picture(input)?.duration;
    if time < 0.0 || time > duration {
        bail!("--time {time} is outside the video (0 to {}s).", round(duration));
    }
    ffmpeg(&strings!["-ss", time, "-i", input, "-frames:v", "1", "-update", "1", output])
}

/// Fade in from a color at the start and/or out to it at the end, picture and sound together.
pub fn fade(input: &str, output: &str, fade_in: f64, fade_out: f64, color: &str) -> Result<()> {
    if fade_in <= 0.0 && fade_out <= 0.0 {
        bail!("Give --in and/or --out (seconds).");
    }
    let VideoInfo { duration, has_audio, .. } = require_picture(input)?;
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
    let mut args = strings!["-i", input, "-vf", picture.join(",")];
    if has_audio {
        args.extend(strings!["-af", sound.join(",")]);
    }
    args.push(output.to_string());
    ffmpeg(&args)
}

/// Play backwards, picture and sound. Long videos are reversed 5 seconds at a time, so memory stays small.
pub fn reverse(input: &str, output: &str) -> Result<()> {
    let VideoInfo { duration, has_audio, fps, .. } = require_picture(input)?;
    let sound = if has_audio { strings!["-af", "areverse"] } else { vec![] };
    if duration <= 10.0 {
        let mut args = strings!["-i", input, "-vf", "reverse"];
        args.extend(sound);
        args.push(output.to_string());
        return ffmpeg(&args);
    }
    with_temp_dir(|folder| {
        // Each piece reversed (near-lossless, so the final encode is the only real one), then joined last piece first.
        let mut pieces = Vec::new();
        let mut start = 0.0;
        while start < duration {
            let piece = file_in(folder, &format!("piece-{}.mkv", pieces.len()));
            let mut args = strings!["-ss", start, "-t", "5", "-i", input, "-vf", "reverse"];
            args.extend(sound.clone());
            args.extend(strings!["-c:v", "libx264", "-crf", "10", "-preset", "veryfast"]);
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
        let fps = if fps > 0.0 { fps } else { 30.0 };
        ffmpeg(&strings!["-f", "concat", "-safe", "0", "-i", list, "-vf", format!("fps={fps}"), output])
    })
}

/// Calm down shaky handheld video. strength 0..1: how big a shake to remove. zoom: how much to enlarge to
/// hide the moving edges (0 keeps the edges, filled in by mirroring).
pub fn stabilize(input: &str, output: &str, strength: f64, zoom: f64) -> Result<()> {
    let VideoInfo { width, height, .. } = require_picture(input)?;
    if !(0.0..=1.0).contains(&strength) {
        bail!("--strength is 0..1.");
    }
    let search = 16.0 * js_round(1.0 + strength * 3.0); // pixels of shake to look for: 16, 32, 48 or 64 (deshake's steps)
    let crop = if zoom > 0.0 {
        format!(",crop=iw/{0}:ih/{0},scale={1}:{2}", 1.0 + zoom, even(f64::from(width)), even(f64::from(height)))
    } else {
        String::new()
    };
    ffmpeg(&strings!["-i", input, "-vf", format!("deshake=rx={search}:ry={search}:edge=mirror{crop},setsar=1"), "-c:a", "copy", output])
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
    let fade = options.fade.unwrap_or(0.0).min((end - at) / 2.0);
    // A picture is repeated for the whole video; a video layer starts at `at`.
    let source = if is_picture { strings!["-loop", "1", "-t", main.duration, "-i", layer] } else { strings!["-itsoffset", at, "-i", layer] };
    let mut look = vec![format!("scale={}:-2", even(f64::from(main.width) * options.width.unwrap_or(0.3))), "format=rgba".to_string()];
    if opacity < 1.0 {
        look.push(format!("colorchannelmixer=aa={opacity}"));
    }
    if fade > 0.0 {
        look.push(format!("fade=t=in:st={at}:d={fade}:alpha=1"));
        look.push(format!("fade=t=out:st={}:d={fade}:alpha=1", round_to(end - fade, 3)));
    }
    let x = format!("{}-w/2", f64::from(main.width) * options.x.unwrap_or(0.5));
    let y = format!("{}-h/2", f64::from(main.height) * options.y.unwrap_or(0.5));
    let graph = format!("[1:v]{}[layer];[0:v][layer]overlay=x={x}:y={y}:enable='between(t,{at},{end})':eof_action=pass,format=yuv420p[v]", look.join(","));
    let mut args = strings!["-i", input];
    args.extend(source);
    args.extend(strings!["-filter_complex", graph, "-map", "[v]", "-map", "0:a:0?", "-c:a", "copy", "-t", main.duration, output]);
    ffmpeg(&args)
}

/// Make an animated GIF.
pub fn gif(input: &str, output: &str, fps: f64, width: f64) -> Result<()> {
    require_picture(input)?;
    let base = format!("fps={fps},scale={width}:-1:flags=lanczos");
    // Build a color palette first so the GIF looks good.
    let filter = format!("{base},split[a][b];[a]palettegen[p];[b][p]paletteuse");
    ffmpeg(&strings!["-i", input, "-filter_complex", filter, output])
}

/// Put text on the whole video. (x, y) is the top of the text, and its left edge (or centre / right edge with align).
/// The text is drawn with Skia into a see-through picture the size of the video, then laid over it.
pub fn text(input: &str, output: &str, words: &str, x: f64, y: f64, style: &TextStyle) -> Result<()> {
    let VideoInfo { width, height, .. } = info(input)?;
    let mut surface = new_surface(width, height)?;
    let style = TextStyle { size: Some(style.size.unwrap_or(32.0)), ..style.clone() };
    draw_text(surface.canvas(), words, x, y, &style)?;
    with_temp_dir(|folder| {
        let picture = file_in(folder, "text.png");
        save_canvas(&mut surface, &picture, 0)?;
        ffmpeg(&strings!["-i", input, "-i", picture, "-filter_complex", "[0:v][1:v]overlay=0:0", "-c:a", "copy", output])
    })
}

// ---------- Looks and film effects (these also work on pictures) ----------

/// Color grades. Each is a chain of ffmpeg color filters.
pub const LOOKS: &[(&str, &str)] = &[
    ("cinematic", "curves=preset=medium_contrast,colorbalance=rs=-0.05:bs=0.08:rh=0.08:gh=0.02:bh=-0.06,eq=saturation=0.9"),
    ("teal-orange", "colorbalance=rs=-0.15:gs=-0.02:bs=0.15:rh=0.15:gh=0.03:bh=-0.15,eq=saturation=1.15:contrast=1.08"),
    ("noir", "hue=s=0,curves=preset=strong_contrast,eq=brightness=-0.03"),
    ("vintage", "curves=preset=vintage,eq=saturation=0.8"),
    ("warm", "colorbalance=rm=0.08:gm=0.02:bm=-0.08,eq=saturation=1.05"),
    ("cool", "colorbalance=rm=-0.06:bm=0.1"),
    ("bleach", "eq=saturation=0.45:contrast=1.25"),
    ("vivid", "eq=saturation=1.4:contrast=1.08"),
];

/// A look's filters by name (TypeScript's LOOKS[name]).
pub fn look(name: &str) -> Option<&'static str> {
    LOOKS.iter().find(|(n, _)| *n == name).map(|(_, filter)| *filter)
}

/// The look names, for messages.
pub fn look_names() -> Vec<&'static str> {
    LOOKS.iter().map(|(n, _)| *n).collect()
}

const PICTURE_TYPES: &[&str] = &["png", "jpg", "jpeg", "webp", "bmp", "tif", "tiff"];

// Run a filter graph that starts at [0:v] and ends at [out]. Works for videos and pictures.
fn apply_graph(input: &str, output: &str, graph: &str) -> Result<()> {
    require_file(input)?;
    let extra = if has_extension(output, PICTURE_TYPES) {
        strings!["-frames:v", "1", "-update", "1"]
    } else {
        strings!["-map", "0:a:0?", "-c:a", "copy", "-pix_fmt", "yuv420p"]
    };
    let mut args = strings!["-i", input, "-filter_complex", graph, "-map", "[out]"];
    args.extend(extra);
    args.push(output.to_string());
    ffmpeg(&args)
}

/// The filter graph for a color grade, from label `from` to label `to` (used by grade and by movie).
pub fn grade_graph(look_name: &str, strength: f64, from: &str, to: &str) -> Result<String> {
    let Some(filter) = look(look_name) else { bail!("Unknown look \"{look_name}\". Looks: {}", look_names().join(", ")) };
    let amount = strength.clamp(0.0, 1.0);
    Ok(if amount >= 1.0 {
        format!("[{from}]{filter}[{to}]")
    } else {
        format!("[{from}]format=gbrp,split[ga][gb];[gb]{filter},format=gbrp[gg];[ga][gg]blend=all_mode=normal:all_opacity={amount}[{to}]")
    })
}

/// Apply a color grade. strength 0..1 mixes it with the original.
pub fn grade(input: &str, output: &str, look_name: &str, strength: f64) -> Result<()> {
    apply_graph(input, output, &grade_graph(look_name, strength, "0:v", "out")?)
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

/// The filter graph for film effects, from label `from` to label `to` (used by effects and by movie).
pub fn effects_graph(chosen: &Effects, from: &str, to: &str) -> Result<String> {
    let given = |value: Option<f64>| value.filter(|v| *v != 0.0 && !v.is_nan());
    let mut steps: Vec<String> = Vec::new();
    let mut label = from.to_string();
    let mut n = 0;
    // Each step reads the last label and writes e0, e1, ...
    let mut add = |filter: String| {
        steps.push(format!("[{label}]{filter}[e{n}]"));
        label = format!("e{n}");
        n += 1;
    };
    if let Some(glow) = given(chosen.glow) {
        // The glow is always the first step (e0).
        add(format!("format=gbrp,split[ga0][gb0];[gb0]gblur=sigma=18[gc0];[ga0][gc0]blend=all_mode=screen:all_opacity={glow}"));
    }
    if let Some(chromatic) = given(chosen.chromatic) {
        let px = js_round(chromatic);
        add(format!("format=gbrp,rgbashift=rh=-{px}:bh={px}"));
    }
    if let Some(sharpen) = given(chosen.sharpen) {
        add(format!("unsharp=5:5:{}", sharpen * 2.0));
    }
    if let Some(vignette) = given(chosen.vignette) {
        add(format!("vignette=angle={}", 0.2 + vignette * 0.8));
    }
    if let Some(grain) = given(chosen.grain) {
        add(format!("noise=alls={}:allf=t+u", js_round(grain * 40.0)));
    }
    if let Some(letterbox) = given(chosen.letterbox) {
        let bar = format!("max(0\\,(ih-iw/{letterbox})/2)");
        add(format!("drawbox=x=0:y=0:w=iw:h={bar}:color=black:t=fill,drawbox=x=0:y=ih-{bar}:w=iw:h={bar}:color=black:t=fill"));
    }
    if steps.is_empty() {
        bail!("Give at least one effect: --grain, --vignette, --letterbox, --glow, --chromatic, --sharpen");
    }
    steps.push(format!("[{label}]null[{to}]"));
    Ok(steps.join(";"))
}

/// Add film effects. Each effect is only applied if given.
pub fn effects(input: &str, output: &str, chosen: &Effects) -> Result<()> {
    apply_graph(input, output, &effects_graph(chosen, "0:v", "out")?)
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
        let words = transcript_words(input, folder, options.transcript.as_deref(), options.model.as_deref())?;
        if words.is_empty() {
            bail!("The transcript has no words.");
        }
        let overlay = file_in(folder, "captions.mov");
        let made = graphics::captions_overlay(
            &words,
            &overlay,
            &graphics::CaptionsOverlayOptions {
                width: details.width,
                height: details.height,
                fps: if details.fps > 0.0 { details.fps } else { 30.0 },
                duration: details.duration,
                style: options.style,
                position: options.position.clone(),
                brand: Some(load_brand(options.brand.as_deref())?),
                speaker_colors: options.speakers,
            },
        )?;
        ffmpeg(&strings![
            "-i", input, "-i", overlay,
            "-filter_complex", "[0:v][1:v]overlay=0:0:eof_action=pass[v]",
            "-map", "[v]", "-map", "0:a:0?", "-c:a", "copy", "-pix_fmt", "yuv420p",
            output,
        ])?;
        Ok(Captioned { words: words.len(), groups: made.groups })
    })
}

// The words of a transcript (words.json from listen transcribe), or of a new one made into `folder` (whisper model).
fn transcript_words(input: &str, folder: &Path, transcript: Option<&str>, model: Option<&str>) -> Result<Vec<listen::Word>> {
    let transcript = match transcript {
        Some(transcript) => transcript.to_string(),
        None => {
            let made = file_in(folder, "words.json");
            listen::transcribe(input, &made, model.unwrap_or("base"), "")?;
            made
        }
    };
    match read_json(&transcript)?.get("words") {
        None | Some(Value::Null) => Ok(vec![]),
        Some(words) => serde_json::from_value(words.clone()).map_err(|error| anyhow!("{transcript}: {error}")),
    }
}

// ---------- Cutting and framing ----------

/// Automatic jump cuts: remove every pause longer than `min` seconds.
/// db: how quiet counts as a pause. pad: seconds of pause kept on each side so words are not clipped.
/// Answers { cuts, before, after, removed }.
pub fn remove_silence(input: &str, output: &str, min: f64, db: f64, pad: f64) -> Result<Answer> {
    let details = info(input)?;
    if !details.has_audio {
        bail!("This video has no sound to find pauses in.");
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
    let kept = keep_only(input, output, &keep)?;
    answer(json!({
        "cuts": silences.len(),
        "before": round(details.duration),
        "after": round(kept),
        "removed": round(details.duration - kept),
    }))
}

/// Keep only these [start, end] parts of a video (or sound) and join them. Returns the new length.
pub fn keep_only(input: &str, output: &str, keep: &[[f64; 2]]) -> Result<f64> {
    // select keeps the frames inside the ranges; setpts closes the gaps.
    let ranges: Vec<String> = keep.iter().map(|[a, b]| format!("between(t,{},{})", to_fixed(*a, 3), to_fixed(*b, 3))).collect();
    let ranges = ranges.join("+");
    let mut args = strings!["-i", input];
    if info(input)?.width > 0 {
        args.extend(strings!["-vf", format!("select='{ranges}',setpts=N/FRAME_RATE/TB")]);
    }
    args.extend(strings!["-af", format!("aselect='{ranges}',asetpts=N/SR/TB"), output]);
    ffmpeg(&args)?;
    Ok(keep.iter().map(|[a, b]| b - a).sum())
}

/// Filler sounds people say while thinking. Whisper writes some of them down; those get cut.
pub const FILLERS: &[&str] = &["um", "umm", "uh", "uhh", "uhm", "erm", "er", "ah", "hmm", "mm", "mhm"];

/// Options for `remove_fillers` (repeats: also cut stutters; default true).
#[derive(Debug, Clone)]
pub struct FillerOptions {
    pub transcript: Option<String>,
    pub words: Option<Vec<String>>,
    pub repeats: bool,
    pub model: Option<String>,
}

impl Default for FillerOptions {
    fn default() -> Self {
        FillerOptions { transcript: None, words: None, repeats: true, model: None }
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
    let words = with_temp_dir(|folder| transcript_words(input, folder, options.transcript.as_deref(), options.model.as_deref()))?;
    // A word without its punctuation, in lowercase ("Um," → "um").
    let not_letters = regex::Regex::new(r"[^\p{L}\p{N}']").expect("pattern");
    let plain = |word: &str| not_letters.replace_all(&word.to_lowercase(), "").into_owned();
    let pauses = listen::speech_pauses(&listen::mono_samples(input, 16000, 0.0, None)?);
    // A word goes when it is a filler, or (repeats) when the next word is the same word right after it.
    // The cut runs from the word to the end of the first real pause after it (word times can be a little off;
    // pauses are exact), or to the next word when the speaker runs straight on.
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
        let pause = pauses.iter().find(|[start, _]| *start >= word.start + 0.05 && *start <= word.end + 0.3);
        let to = match (pause, next) {
            (Some([start, end]), _) => start.max(end - 0.03),
            (None, Some(next)) => next.start,
            (None, None) => word.end,
        };
        gaps.push([word.start, to]);
    }
    if removed.is_empty() {
        ffmpeg(&["-i", input, "-c", "copy", output])?;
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
    let kept = keep_only(input, output, &keep)?;
    answer(json!({ "removed": removed, "count": removed.len(), "before": round(details.duration), "after": round(kept) }))
}

/// Options for `blur_faces`.
#[derive(Debug, Clone, Default)]
pub struct BlurFacesOptions {
    pub every: Option<f64>,
    pub strength: Option<f64>,
    pub pad: Option<f64>,
    pub min: Option<f64>,
}

/// Blur every face in a video (privacy). Faces are found every `every` seconds (faces model);
/// each frame blurs the faces seen just before and just after it, so moving faces stay covered.
/// strength: 1 = strong blur, 2 = stronger. pad: how much bigger than the face the blur is (0.3 = 30%).
/// Answers { checks, mostFaces, framesBlurred }.
pub fn blur_faces(input: &str, output: &str, options: &BlurFacesOptions) -> Result<Answer> {
    let every = options.every.unwrap_or(0.2);
    let strength = options.strength.unwrap_or(1.0);
    let pad = options.pad.unwrap_or(0.3);
    let details = info(input)?;
    if details.width == 0 {
        bail!("This file has no picture.");
    }
    let checks = look::things_over_time(input, &["face".to_string()], every, options.min)?;
    let (width, height) = (details.width as usize, details.height as usize);
    let fps = if details.fps > 0.0 { details.fps } else { 30.0 };
    let audio = details.has_audio.then(|| input.to_string());
    let mut writer = write_video(output, &VideoOptions { width: details.width, height: details.height, fps, audio, ..Default::default() })?;
    let mut blurred = 0;
    for frame in read_frames(input, &FrameOptions::default())? {
        let mut frame = frame?;
        // The checks just before and just after this frame.
        let near: Vec<&look::Seen> = match checks.iter().position(|c| c.time >= frame.time) {
            None => checks.last().into_iter().collect(),
            Some(after) => [Some(&checks[after]), after.checked_sub(1).map(|n| &checks[n])].into_iter().flatten().collect(),
        };
        let faces: Vec<&look::Thing> = near.iter().flat_map(|c| &c.things).collect();
        for face in &faces {
            // The blurred area: the face plus padding, kept inside the picture.
            let x = (face.x - face.width * pad).floor().max(0.0);
            let y = (face.y - face.height * pad).floor().max(0.0);
            let w = (width as f64 - x).min((face.width * (1.0 + 2.0 * pad)).ceil());
            let h = (height as f64 - y).min((face.height * (1.0 + 2.0 * pad)).ceil());
            if w < 2.0 || h < 2.0 {
                continue;
            }
            let (x, y, w, h) = (x as usize, y as usize, w as usize, h as usize);
            let mut region = image::RgbaImage::new(w as u32, h as u32);
            for row in 0..h {
                let from = ((y + row) * width + x) * 4;
                let region_row = &mut region.as_mut()[row * w * 4..(row + 1) * w * 4];
                region_row.copy_from_slice(&frame.pixels[from..from + w * 4]);
            }
            let soft = image::imageops::blur(&region, (w as f64 / 6.0 * strength).max(4.0) as f32);
            // Only inside an oval (faces are round), so the blur does not look like a box.
            for row in 0..h {
                for col in 0..w {
                    let dx = (col as f64 + 0.5) / w as f64 - 0.5;
                    let dy = (row as f64 + 0.5) / h as f64 - 0.5;
                    if dx * dx + dy * dy > 0.25 {
                        continue;
                    }
                    let at = ((y + row) * width + x + col) * 4;
                    frame.pixels[at..at + 4].copy_from_slice(&soft.get_pixel(col as u32, row as u32).0);
                }
            }
        }
        if !faces.is_empty() {
            blurred += 1;
        }
        writer.write(&frame.pixels)?;
    }
    writer.finish()?;
    let most = checks.iter().map(|c| c.things.len()).max().unwrap_or(0);
    answer(json!({ "checks": checks.len(), "mostFaces": most, "framesBlurred": blurred }))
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
    let a = parse_aspect(aspect)?;
    // The largest even-sized box of that shape that fits.
    let w = format!("trunc(min(iw\\,ih*{a})/2)*2");
    let h = format!("trunc(min(ih\\,iw/{a})/2)*2");
    let filter = format!("crop={w}:{h}:(iw-{w})*{x}:(ih-{h})*{y},setsar=1");
    if has_extension(output, PICTURE_TYPES) {
        return ffmpeg(&strings!["-i", input, "-vf", filter, "-frames:v", "1", "-update", "1", output]);
    }
    ffmpeg(&strings!["-i", input, "-vf", filter, "-c:a", "copy", output])
}

/// Crop to a new shape while following the main subject (a person, a product) as it moves (cutout model).
/// The subject is found every `every` seconds, its path is smoothed like a camera operator would,
/// and the crop glides along it. smooth: seconds of smoothing (bigger = calmer camera).
/// Answers { width, height, samples, cached, path }.
pub fn reframe_follow(input: &str, output: &str, aspect: &str, every: f64, smooth: f64) -> Result<Answer> {
    let duration = require_picture(input)?.duration;
    with_temp_dir(|folder| {
        let folder = path_string(folder);
        let options = FollowOptions { from: 0.0, to: duration, every: Some(every), smooth: Some(smooth) };
        let follow = follow_filter(input, aspect, &folder, &options)?;
        // ffmpeg runs inside the temp folder, so the filter names its command file without a "C:" path.
        let (input, output) = (path_string(std::path::absolute(input)?), path_string(std::path::absolute(output)?));
        let filter = format!("{},setsar=1", follow.filter);
        ffmpeg_in(&strings!["-i", input, "-vf", filter, "-map", "0:v", "-map", "0:a:0?", "-c:a", "copy", output], Some(&folder))?;
        answer(json!({ "width": follow.width, "height": follow.height, "samples": follow.path.len(), "cached": follow.cached, "path": follow.path }))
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
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SubjectPath {
    pub centres: Vec<Centre>,
    pub cached: usize,
}

/// Saved per video in .joedit-cache/follow/ next to it: a retimed or re-trimmed shot reuses the samples it already has,
/// and only the missing times are looked at (the cutout model is the slow part).
pub fn subject_path(input: &str, from: f64, to: f64, every: f64) -> Result<SubjectPath> {
    let full = std::path::absolute(require_file(input)?)?;
    let stat = fs::metadata(&full)?;
    let modified = stat.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_nanos() as f64 / 1e6).unwrap_or(0.0);
    let id = format!("{}|{}|{modified}|{every}", full.display(), stat.len());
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
        for run in &runs {
            // One pass per run: a frame every `every` seconds, starting on the grid, at the 1024x1024 the cutout model sees
            // (the centre is a 0..1 fraction, so stretching the shape does not move it; smaller frames lose small subjects).
            with_temp_dir(|folder| {
                let start = run[0];
                let span = run[run.len() - 1] - start + every / 2.0;
                let filter = format!("fps=1/{every}:round=near,scale=1024:1024");
                ffmpeg(&strings!["-ss", start, "-t", span, "-i", input, "-vf", filter, file_in(folder, "%05d.png")])?;
                let mut frames: Vec<String> = fs::read_dir(folder)?.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
                frames.retain(|name| name.ends_with(".png"));
                frames.sort();
                for (n, name) in frames.iter().enumerate() {
                    let picture::Mask { mask, width, height } = picture::subject_mask(&file_in(folder, name))?; // 255 = subject
                    let (w, h) = (width as usize, height as usize);
                    let (mut total, mut sum_x, mut sum_y) = (0.0, 0.0, 0.0);
                    for (i, value) in mask.iter().enumerate() {
                        let value = f64::from(*value);
                        total += value;
                        sum_x += value * ((i % w) as f64 + 0.5) / w as f64;
                        sum_y += value * ((i / w) as f64 + 0.5) / h as f64;
                    }
                    // null = no subject here (it covers less than 0.2% of the frame)
                    let centre = if total > 255.0 * (w * h) as f64 * 0.002 { json!([round_to(sum_x / total, 4), round_to(sum_y / total, 4)]) } else { Value::Null };
                    saved.insert(round_to(start + n as f64 * every, 3).to_string(), centre);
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

    // Frames with no subject keep the last centre (or the middle, before the subject first shows up).
    let mut held = [0.5, 0.5];
    let centres = times
        .iter()
        .map(|&time| {
            if let Some(Ok(centre)) = saved.get(&time.to_string()).filter(|v| !v.is_null()).map(|v| serde_json::from_value::<[f64; 2]>(v.clone())) {
                held = centre;
            }
            Centre { time, x: held[0], y: held[1] }
        })
        .collect();
    Ok(SubjectPath { centres, cached })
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
    let SubjectPath { centres, cached } = subject_path(input, options.from, options.to, every)?;

    // Smooth the path with a moving average (like a calm camera operator), then keep the crop inside the frame.
    let reach = js_round(options.smooth.unwrap_or(2.0) / every / 2.0).max(1.0) as usize;
    let corners: Vec<Centre> = (0..centres.len())
        .map(|k| {
            let near = &centres[k.saturating_sub(reach)..(k + reach + 1).min(centres.len())];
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
        cached,
        path: corners
            .iter()
            .filter(|c| c.time >= 0.0 && c.time <= length)
            .map(|c| Centre { time: round(c.time), x: js_round(c.x), y: js_round(c.y) })
            .collect(),
    })
}

/// Options for `generate`. Defaults: seconds 5, 1280x720, steps 3, upscale "fast", memory "auto".
#[derive(Debug, Clone, Default)]
pub struct GenerateOptions {
    pub image: Option<String>,
    pub seconds: Option<f64>,
    pub width: Option<f64>,
    pub height: Option<f64>,
    pub steps: Option<f64>,
    pub seed: Option<f64>,
    pub upscale: Option<String>,
    pub memory: Option<String>,
}

/// Make a clip from a description, or bring a picture to life (videogen pack: FastWan 2.2 TI2V-5B, 3 steps).
/// It runs on GPUs from 8 GB up: the pack renders as big as this computer does well (480p on small GPUs), then the clip
/// is upscaled to width x height (upscale: "fast", "photo", "art" with the upscaler asset, or "none" to keep it as rendered).
/// Longer than 5 seconds: made in 5-second pieces that continue from each other; "a | b | c" gives each piece its own prompt.
/// Answers the pack's result plus { rendered, width, height, upscaled, duration } (bench reads seconds, loadSeconds, ramGb, vramGb).
pub fn generate(output: &str, prompt: &str, options: &GenerateOptions) -> Result<Answer> {
    if prompt.trim().is_empty() {
        bail!("Describe the clip with --prompt, e.g. --prompt \"waves rolling onto a beach at sunset, slow camera push\".");
    }
    if let Some(image) = &options.image {
        require_file(image)?;
    }
    let width = even(options.width.unwrap_or(1280.0));
    let height = even(options.height.unwrap_or(720.0));
    let style = options.upscale.as_deref().unwrap_or("fast");
    if !["fast", "photo", "art", "none"].contains(&style) {
        bail!("--upscale must be fast, photo, art or none.");
    }
    with_temp_dir(|folder| {
        let frames = folder.join("frames");
        let mut args = strings![
            path_string(&frames), "--prompt", prompt, "--seconds", options.seconds.unwrap_or(5.0), "--width", width, "--height", height,
            "--steps", options.steps.unwrap_or(3.0), "--memory", options.memory.as_deref().unwrap_or("auto"),
        ];
        if let Some(image) = &options.image {
            args.extend(strings!["--image", image]);
        }
        if let Some(seed) = options.seed {
            args.extend(strings!["--seed", seed]);
        }
        let result = run_pack("videogen", &args)?;
        let number = |name: &str| result[name].as_f64().unwrap_or(0.0);
        let (rendered_width, rendered_height, fps) = (number("width"), number("height"), number("fps"));
        let raw = file_in(folder, "raw.mp4");
        ffmpeg(&strings!["-framerate", fps, "-i", file_in(&frames, "%05d.png"), "-c:v", "libx264", "-pix_fmt", "yuv420p", "-crf", "16", raw])?;
        let mut upscaled = "no".to_string();
        let (w, h) = (f64::from(width), f64::from(height));
        // The model works in blocks of 32 pixels (960x540 renders as 960x544), so any other size is fitted to exactly the one asked for.
        let fit = format!("scale={width}:{height}:force_original_aspect_ratio=increase:flags=lanczos,crop={width}:{height}");
        if style == "none" || (rendered_width == w && rendered_height == h) {
            ffmpeg(&["-i", &raw, "-c", "copy", output])?;
        } else if rendered_width >= w && rendered_height >= h {
            ffmpeg(&strings!["-i", raw, "-vf", fit, "-c:v", "libx264", "-crf", "17", "-pix_fmt", "yuv420p", output])?;
        } else if is_asset_installed("upscaler") {
            let big = file_in(folder, "big.mp4");
            upscale(&raw, &big, &UpscaleOptions { width: Some(w.min(rendered_width * 4.0)), style: Some(style.to_string()), scale: None })?;
            // The model's shape (e.g. 832x480) can differ a little from the one asked for: fill the frame, cropping the edges.
            let fill = format!("scale={width}:{height}:force_original_aspect_ratio=increase,crop={width}:{height}");
            ffmpeg(&strings!["-i", big, "-vf", fill, "-c:v", "libx264", "-crf", "17", "-pix_fmt", "yuv420p", output])?;
            upscaled = style.to_string();
        } else {
            ffmpeg(&strings!["-i", raw, "-vf", fit, "-c:v", "libx264", "-crf", "17", "-pix_fmt", "yuv420p", output])?;
            upscaled = format!("resized ({CLI} install upscaler for AI detail)");
        }
        // The pack's result, then what was made (width and height replace the rendered size, in place).
        let mut made = answer(&result)?;
        made.insert("rendered".into(), json!({ "width": result["width"], "height": result["height"] }));
        made.insert("width".into(), if style == "none" { result["width"].clone() } else { json!(width) });
        made.insert("height".into(), if style == "none" { result["height"].clone() } else { json!(height) });
        made.insert("upscaled".into(), json!(upscaled));
        made.insert("duration".into(), json!(round(number("frames") / fps)));
        Ok(made)
    })
}

/// Picture-in-picture: a small video in a corner of the main one. Sound comes from the main video.
/// size: width of the small video as a part of the main width. corner: top-left|top-right|bottom-left|bottom-right.
pub fn pip(main: &str, small: &str, output: &str, corner: &str, size: f64, margin: f64) -> Result<()> {
    require_file(small)?;
    let VideoInfo { width, height, .. } = info(main)?;
    let (width, height) = (f64::from(width), f64::from(height));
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
    let graph = format!("[1:v]scale={w}:-2,setsar=1[s];[0:v][s]overlay={position}:eof_action=pass[v]");
    ffmpeg(&strings!["-i", main, "-i", small, "-filter_complex", graph, "-map", "[v]", "-map", "0:a:0?", "-c:a", "copy", "-pix_fmt", "yuv420p", output])
}

// A program inside an installed asset (.exe on Windows), or an error that says how to install it.
fn asset_program(asset: &str, program: &str, purpose: &str) -> Result<String> {
    let path = ASSETS.join(asset).join(exe_name(program));
    if !path.exists() {
        bail!("{purpose} needs the {asset}. Run: {CLI} install {asset}");
    }
    Ok(path_string(path))
}

// Every frame of a video as numbered PNGs (00000001.png …) in a folder. Returns how many.
fn frames_to(input: &str, folder: &Path) -> Result<usize> {
    fs::create_dir_all(folder)?;
    ffmpeg(&strings!["-i", input, "-map", "0:v:0", "-fps_mode", "passthrough", file_in(folder, "%08d.png")])?;
    Ok(fs::read_dir(folder)?.count())
}

// Numbered PNGs back into a video at `fps`, with the sound of `sound_from` (if it has any).
fn frames_from(folder: &Path, fps: f64, sound_from: &str, output: &str, filter: Option<&str>) -> Result<()> {
    let mut args = strings!["-framerate", fps, "-i", file_in(folder, "%08d.png"), "-i", sound_from, "-map", "0:v", "-map", "1:a:0?"];
    if let Some(filter) = filter {
        args.extend(strings!["-vf", filter]);
    }
    args.extend(strings!["-c:v", "libx264", "-crf", "16", "-pix_fmt", "yuv420p", "-c:a", "copy", "-shortest", output]);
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
/// "fast" (a small video model: about 10x quicker, a little softer). Answers { width, height, style, seconds }.
pub fn upscale(input: &str, output: &str, options: &UpscaleOptions) -> Result<Answer> {
    require_file(input)?;
    let program = asset_program("upscaler", "realesrgan-ncnn-vulkan", "Upscaling")?;
    let VideoInfo { width, height, fps, .. } = info(input)?;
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
        let frames = frames_to(input, &small)?;
        fs::create_dir(&big)?;
        let models_folder = ASSETS.join("upscaler").join("models");
        run(&program, &strings!["-i", path_string(&small), "-o", path_string(&big), "-n", model, "-s", factor, "-f", "png", "-m", path_string(models_folder)])?;
        if fs::read_dir(&big)?.count() != frames {
            bail!("The upscaler did not make every frame (is the GPU driver up to date? Vulkan is needed on Windows and Linux).");
        }
        frames_from(&big, fps, input, output, Some(&format!("scale={target_width}:{target_height}:flags=lanczos")))
    })?;
    answer(json!({ "width": target_width, "height": target_height, "style": style, "seconds": round(started.elapsed().as_secs_f64()) }))
}

/// Smooth slow motion or higher frame rates by inventing in-between frames. With the interpolator asset (RIFE, AI)
/// the new frames follow real motion; without it, ffmpeg's motion interpolation is used (quicker, can smear).
/// method: auto | ai | motion. Answers { method, fps }.
pub fn interpolate(input: &str, output: &str, fps: f64, method: &str) -> Result<Answer> {
    require_file(input)?;
    if !["auto", "ai", "motion"].contains(&method) {
        bail!("--method must be auto, ai or motion.");
    }
    let ai = method == "ai" || (method == "auto" && is_asset_installed("interpolator"));
    if !ai {
        let filter = format!("minterpolate=fps={fps}:mi_mode=mci:mc_mode=aobmc:me_mode=bidir:vsbmc=1");
        ffmpeg(&strings!["-i", input, "-vf", filter, "-c:a", "copy", output])?;
        return answer(json!({ "method": "motion", "fps": fps }));
    }
    let program = asset_program("interpolator", "rife-ncnn-vulkan", "AI interpolation")?;
    let source = info(input)?;
    if fps <= source.fps {
        bail!("The video is already {} fps; ask for more with --fps.", source.fps);
    }
    with_temp_dir(|folder| {
        let frames = frames_to(input, &folder.join("in"))?;
        let wanted = js_round(frames as f64 * fps / source.fps);
        fs::create_dir(folder.join("out"))?;
        // rife-v4.6 can put in any number of frames between two (not just doubling).
        let model = ASSETS.join("interpolator").join("rife-v4.6");
        run(&program, &strings!["-i", file_in(folder, "in"), "-o", file_in(folder, "out"), "-m", path_string(model), "-n", wanted, "-f", "%08d.png"])?;
        frames_from(&folder.join("out"), fps, input, output, None)
    })?;
    answer(json!({ "method": "ai", "fps": fps }))
}

/// Change format based on the output file extension (e.g. .mov -> .mp4).
pub fn convert(input: &str, output: &str) -> Result<()> {
    ffmpeg(&["-i", input, output])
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
            Command::new(format!("text <input> <output> --text \"words\" [--x N] [--y N] {TEXT_FLAGS}"), |a| {
                let (input, output) = in_out(a)?;
                text(&input, &output, &string_flag(a, "text")?, optional_number_flag(a, "x", 10.0)?, optional_number_flag(a, "y", 10.0)?, &text_style(a, 32.0)?)?;
                answer(())
            }),
        ),
        (
            "grade",
            Command::new("grade <input> <output> --look cinematic|teal-orange|noir|vintage|warm|cool|bleach|vivid [--strength 0..1]", |a| {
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
                "captions <input> <output> [--transcript words.json] [--style karaoke|pop|bold|minimal] [--position bottom|center|top] [--speakers] [--brand brand.json] [--model base]  (--speakers: a color per speaker; use a transcript from listen speakers)",
                |a| {
                    let (input, output) = in_out(a)?;
                    let options = CaptionsOptions {
                        transcript: a.flag_string("transcript"),
                        style: a.flag("style").map(graphics::CaptionStyle::parse).transpose()?,
                        position: a.flag_string("position"),
                        model: a.flag_string("model"),
                        brand: a.flag_string("brand"),
                        speakers: a.is_true("speakers"),
                    };
                    answer(captions(&input, &output, &options)?)
                },
            ),
        ),
        (
            "remove-fillers",
            Command::new(
                format!(
                    "remove-fillers <input> <output> [--transcript words.json] [--words {},...] [--repeats true|false] [--model base]  (cuts um, uh and stutters)",
                    FILLERS[..3].join(",")
                ),
                |a| {
                    let (input, output) = in_out(a)?;
                    let options = FillerOptions {
                        transcript: a.flag_string("transcript"),
                        words: a.flag("words").map(|w| w.split(',').map(|w| w.trim().to_string()).collect()),
                        repeats: a.flag("repeats") != Some("false"),
                        model: a.flag_string("model"),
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
            Command::new("remove-silence <input> <output> [--min 0.6] [--db -35] [--pad 0.1]  (automatic jump cuts)", |a| {
                let (input, output) = in_out(a)?;
                remove_silence(&input, &output, optional_number_flag(a, "min", 0.6)?, optional_number_flag(a, "db", -35.0)?, optional_number_flag(a, "pad", 0.1)?)
            }),
        ),
        (
            "reframe",
            Command::new(
                "reframe <input> <output> --aspect 9:16|1:1|4:5|16:9 [--x 0..1] [--y 0..1]  (0.5 = centre)  |  --follow [--smooth 2] [--every 0.5]  (follows the subject; needs: install cutout)",
                |a| {
                    let (input, output) = in_out(a)?;
                    if a.is_true("follow") {
                        return reframe_follow(&input, &output, &string_flag(a, "aspect")?, optional_number_flag(a, "every", 0.5)?, optional_number_flag(a, "smooth", 2.0)?);
                    }
                    reframe(&input, &output, &string_flag(a, "aspect")?, optional_number_flag(a, "x", 0.5)?, optional_number_flag(a, "y", 0.5)?)?;
                    answer(())
                },
            ),
        ),
        (
            "generate",
            Command::new(
                r#"generate <output.mp4> --prompt "what happens, camera move, style" [--image start.png] [--seconds 5] [--width 1280] [--height 720] [--steps 3] [--seed N] [--upscale fast|photo|art|none] [--memory auto|full|gpu|offload|small]  (needs: install videogen, a GPU with 8 GB+)"#,
                |a| {
                    if a.arg(0).is_empty() {
                        bail!("Missing output path.");
                    }
                    let options = GenerateOptions {
                        image: a.flag_string("image"),
                        seconds: Some(optional_number_flag(a, "seconds", 5.0)?),
                        width: Some(optional_number_flag(a, "width", 1280.0)?),
                        height: Some(optional_number_flag(a, "height", 720.0)?),
                        steps: Some(optional_number_flag(a, "steps", 3.0)?),
                        seed: a.number("seed")?,
                        upscale: a.flag_string("upscale"),
                        memory: a.flag_string("memory"),
                    };
                    generate(a.arg(0), a.flag("prompt").unwrap_or(""), &options)
                },
            ),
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
