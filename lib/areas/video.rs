//! Video editing with the bundled FFmpeg 8: trim, resize, crop, join, fades, overlays, text, color grades and
//! film effects, captions, jump cuts, filler removal, face blurring, subject-following reframes, AI upscaling and
//! interpolation (assets) and AI video generation (videogen pack).
//!
//! SKELETON: every `todo!()` is to be filled in from areas/video.ts. Signatures are what the other areas use.
//! Done already (joedit, picture and movie need them): info, trim, add_audio, LOOKS, grade_graph, grade,
//! effects_graph, effects, effect_flags, parse_aspect.

use crate::areas::graphics;
use crate::core::shared::*;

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
    let _ = (input, output, width, height);
    todo!("video::resize")
}

/// Cut out a rectangle starting at (x, y).
pub fn crop(input: &str, output: &str, x: f64, y: f64, width: f64, height: f64) -> Result<()> {
    let _ = (input, output, x, y, width, height);
    todo!("video::crop")
}

/// Rotate clockwise by 90, 180 or 270 degrees.
pub fn rotate(input: &str, output: &str, degrees: f64) -> Result<()> {
    let _ = (input, output, degrees);
    todo!("video::rotate")
}

/// Mirror the video. direction: "horizontal" (left-right) or "vertical" (top-bottom).
pub fn flip(input: &str, output: &str, direction: &str) -> Result<()> {
    let _ = (input, output, direction);
    todo!("video::flip")
}

/// Change playback speed. 2 = twice as fast, 0.5 = half speed.
pub fn speed(input: &str, output: &str, factor: f64) -> Result<()> {
    let _ = (input, output, factor);
    todo!("video::speed")
}

/// Remove the sound.
pub fn mute(input: &str, output: &str) -> Result<()> {
    let _ = (input, output);
    todo!("video::mute")
}

/// Save only the sound (format from the output extension, e.g. .mp3 or .wav).
pub fn extract_audio(input: &str, output: &str) -> Result<()> {
    let _ = (input, output);
    todo!("video::extract_audio")
}

/// Replace the video's sound with an audio file. Output stops at the shorter of the two.
pub fn add_audio(input: &str, audio: &str, output: &str) -> Result<()> {
    require_file(audio)?;
    ffmpeg(&["-i", input, "-i", audio, "-map", "0:v", "-map", "1:a:0", "-c:v", "copy", "-shortest", output])
}

/// Join videos one after another, at the first one's size (other shapes get bars, never stretched).
pub fn concat(inputs: &[String], output: &str) -> Result<()> {
    let _ = (inputs, output);
    todo!("video::concat")
}

/// Save the frame at `time` seconds as a picture.
pub fn frame(input: &str, output: &str, time: f64) -> Result<()> {
    let _ = (input, output, time);
    todo!("video::frame")
}

/// Fade in from a color at the start and/or out to it at the end, picture and sound together.
pub fn fade(input: &str, output: &str, fade_in: f64, fade_out: f64, color: &str) -> Result<()> {
    let _ = (input, output, fade_in, fade_out, color);
    todo!("video::fade")
}

/// Play backwards, picture and sound.
pub fn reverse(input: &str, output: &str) -> Result<()> {
    let _ = (input, output);
    todo!("video::reverse")
}

/// Calm down shaky handheld video. strength 0..1, zoom: how much to enlarge to hide the moving edges.
pub fn stabilize(input: &str, output: &str, strength: f64, zoom: f64) -> Result<()> {
    let _ = (input, output, strength, zoom);
    todo!("video::stabilize")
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
pub fn overlay(input: &str, layer: &str, output: &str, options: &OverlayOptions) -> Result<()> {
    let _ = (input, layer, output, options);
    todo!("video::overlay")
}

/// Make an animated GIF.
pub fn gif(input: &str, output: &str, fps: f64, width: f64) -> Result<()> {
    let _ = (input, output, fps, width);
    todo!("video::gif")
}

/// Put text on the whole video (drawn with Skia, laid over it). (x, y) is the top of the text.
pub fn text(input: &str, output: &str, words: &str, x: f64, y: f64, style: &TextStyle) -> Result<()> {
    let _ = (input, output, words, x, y, style);
    todo!("video::text")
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
    let _ = (input, output, options);
    todo!("video::captions")
}

// ---------- Cutting and framing ----------

/// Automatic jump cuts: remove every pause longer than `min` seconds. Answers { cuts, before, after, removed }.
pub fn remove_silence(input: &str, output: &str, min: f64, db: f64, pad: f64) -> Result<Answer> {
    let _ = (input, output, min, db, pad);
    todo!("video::remove_silence")
}

/// Keep only these [start, end] parts of a video (or sound) and join them. Returns the new length.
pub fn keep_only(input: &str, output: &str, keep: &[[f64; 2]]) -> Result<f64> {
    let _ = (input, output, keep);
    todo!("video::keep_only")
}

/// Filler sounds people say while thinking.
pub const FILLERS: &[&str] = &["um", "umm", "uh", "uhh", "uhm", "erm", "er", "ah", "hmm", "mm", "mhm"];

/// Options for `remove_fillers` (repeats: also cut stutters; default true).
#[derive(Debug, Clone, Default)]
pub struct FillerOptions {
    pub transcript: Option<String>,
    pub words: Option<Vec<String>>,
    pub repeats: bool,
    pub model: Option<String>,
}

/// Cut filler words and stutters out of speech. Answers { removed, count, before, after }.
pub fn remove_fillers(input: &str, output: &str, options: &FillerOptions) -> Result<Answer> {
    let _ = (input, output, options);
    todo!("video::remove_fillers")
}

/// Options for `blur_faces`.
#[derive(Debug, Clone, Default)]
pub struct BlurFacesOptions {
    pub every: Option<f64>,
    pub strength: Option<f64>,
    pub pad: Option<f64>,
    pub min: Option<f64>,
}

/// Blur every face (faces model). Answers { checks, mostFaces, framesBlurred }.
pub fn blur_faces(input: &str, output: &str, options: &BlurFacesOptions) -> Result<Answer> {
    let _ = (input, output, options);
    todo!("video::blur_faces")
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
    let _ = (input, output, aspect, x, y);
    todo!("video::reframe")
}

/// Crop to a new shape while following the main subject (cutout model). Answers { width, height, samples, cached, path }.
pub fn reframe_follow(input: &str, output: &str, aspect: &str, every: f64, smooth: f64) -> Result<Answer> {
    let _ = (input, output, aspect, every, smooth);
    todo!("video::reframe_follow")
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

pub fn subject_path(input: &str, from: f64, to: f64, every: f64) -> Result<SubjectPath> {
    let _ = (input, from, to, every);
    todo!("video::subject_path")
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
    pub path: Vec<Centre>, // in pixels
}

/// The follow filter for from..to of the input. It writes follow.txt into `folder`.
pub fn follow_filter(input: &str, aspect: &str, folder: &str, options: &FollowOptions) -> Result<Follow> {
    let _ = (input, aspect, folder, options);
    todo!("video::follow_filter")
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

/// Make a clip from a description, or bring a picture to life (videogen pack). Answers the pack's result plus
/// { rendered, width, height, upscaled, duration } (bench reads seconds, loadSeconds, ramGb, vramGb).
pub fn generate(output: &str, prompt: &str, options: &GenerateOptions) -> Result<Answer> {
    let _ = (output, prompt, options);
    todo!("video::generate")
}

/// Picture-in-picture: a small video in a corner of the main one. size: a part of the main width.
pub fn pip(main: &str, small: &str, output: &str, corner: &str, size: f64, margin: f64) -> Result<()> {
    let _ = (main, small, output, corner, size, margin);
    todo!("video::pip")
}

/// Options for `upscale`: scale (2-4) or the final width; style "photo" | "art" | "fast".
#[derive(Debug, Clone, Default)]
pub struct UpscaleOptions {
    pub scale: Option<f64>,
    pub width: Option<f64>,
    pub style: Option<String>,
}

/// Make a video bigger with AI-restored detail (upscaler asset). Answers { width, height, style, seconds }.
pub fn upscale(input: &str, output: &str, options: &UpscaleOptions) -> Result<Answer> {
    let _ = (input, output, options);
    todo!("video::upscale")
}

/// Smooth motion by inventing in-between frames. method: auto | ai | motion. Answers { method, fps }.
pub fn interpolate(input: &str, output: &str, fps: f64, method: &str) -> Result<Answer> {
    let _ = (input, output, fps, method);
    todo!("video::interpolate")
}

/// Change format based on the output file extension.
pub fn convert(input: &str, output: &str) -> Result<()> {
    let _ = (input, output);
    todo!("video::convert")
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
