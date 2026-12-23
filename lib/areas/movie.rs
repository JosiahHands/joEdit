//! Movie: renders a movie.json (scenes incl. canvas, ffmpeg and GPU transitions, text, layers with keyframes, blend,
//! crop and tracking, fx, an audio mix with ducking (or kept as given: "master": "none"), sfx, voiceover, music,
//! captions with speaker colors, looks, beat sync). Scenes and the finished picture are cached in .joedit-cache/ next
//! to the movie file; --draft renders at 1/3 size; --sheet writes a contact sheet; RenderOptions pick the codec, size,
//! fps and quality, and a sound file as output renders the sound alone; the result's check (joedit::cli::check) marks
//! designed stills and silence.
//!
//! The movie file is checked as raw JSON (`validate` reports unknown keys and wrong types with hints), then read
//! into the typed `Movie` for rendering. Each scene is rendered once and cached, so changing one scene only
//! re-renders that scene.
//! CLI:     joedit movie <command> ...
//! Library: movie::render_movie

use crate::areas::graphics::{self, CaptionLayout, CaptionStyle, CaptionWord, TemplateLayout};
use crate::areas::look::{self, TrackPoint};
use crate::areas::sound::{self, Clip, MixOptions};
use crate::areas::video::{self, Effects};
use crate::areas::{fx, listen, music, picture, voice};
use crate::cli::{PictureMoments, Problem, check, picture_moments};
use crate::core::shared::*;
use sha2::{Digest, Sha256};
use skia_safe::{AlphaType, BlendMode, ColorType, FilterMode, MipmapMode, Paint, Rect, SamplingOptions};
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError, mpsc};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// A title or lower third over a scene.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TextOverlay {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<f64>, // seconds from the start of the scene
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<String>, // "lower-third" | "title"
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<TemplateLayout>, // align, position, size, animation, maxLines, color, accent
}

/// A keyframe: at `time` seconds (from the start of the layer, or of the scene/movie for fx) these values hold.
/// Values glide smoothly from one key to the next.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Key {
    pub time: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotate: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opacity: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<f64>,
}

/// Something drawn on top of a scene (or the whole film): a picture, a video or text. Positions are fractions of
/// the frame, so a layer looks the same in drafts and finals.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Layer {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<TextStyle>, // text: size (pixels at full size), font, weight, color, stroke, shadow, box ...
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<f64>, // video: start time in the clip (layers are silent)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<f64>, // seconds from the start of the scene (default 0)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>, // default: until the scene ends
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<f64>, // centre, 0 = left .. 1 = right (default 0.5; with track: an offset, default 0)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<f64>, // centre, 0 = top .. 1 = bottom (default 0.5; with track: an offset, default 0)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<f64>, // image/video: fraction of the frame width (default 0.3)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotate: Option<f64>, // degrees
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opacity: Option<f64>, // 0..1
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blend: Option<String>, // normal, multiply, screen, overlay, add, darken, lighten, soft-light ...
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade_in: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade_out: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keys: Option<Vec<Key>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track: Option<String>, // a track.json from `look track` of this scene's video: the layer follows that thing
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<String>, // "top" (default) | "center" | "bottom": which part of the tracked box
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crop: Option<Crop>,
}

/// What a layer hides of its picture, video or text: a fraction of it from each side (0 = nothing). The layer
/// keeps its place and size (x, y, width are the whole source's), so only the rest of it shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Crop {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
}

/// A setting value in an fx "set" object: a number, text (a color) or numbers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SetValue {
    Number(f64),
    Text(String),
    Numbers(Vec<f64>),
}

/// fx settings: "bloom.amount=0.5,grade.tint=#ff8800", or the same as an object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FxSet {
    Text(String),
    Values(IndexMap<String, SetValue>),
}

/// GPU effects (fx): names like "bloom,grain" (or my.glsl, or lut), settings, strength (animatable with keys).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Fx {
    pub effect: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set: Option<FxSet>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lut: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keys: Option<Vec<Key>>,
}

/// fx of a scene or the film: the effect names alone, or the full settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FxSpec {
    Names(String),
    Full(Fx),
}

/// How a scene appears after the previous one: a type name, or { type, duration, set }.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum TransitionSpec {
    Name(String),
    Full {
        #[serde(default, rename = "type", skip_serializing_if = "Option::is_none")]
        kind: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        set: Option<String>,
    },
}

/// One scene of a movie.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Scene {
    // What the scene shows (one of these):
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canvas: Option<String>, // a draw.mjs for graphics canvas
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    // Options:
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>, // seconds (videos: defaults to from..to or the whole clip)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<f64>, // video: start time in the clip
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<f64>, // video: end time in the clip
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<f64>, // video: loudness of the clip's own sound (0 = silent)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speech: Option<bool>, // video: people speak in it, so music ducks (default: heard from the sound)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fit: Option<String>, // video: "cover" (fill, crop) | "contain" (fit inside, blurred background)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<f64>, // video: 2 = twice as fast, 0.5 = slow motion
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reframe: Option<String>, // video: "follow" (crop to the movie's shape, following the subject)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub motion: Option<String>, // image: zoom-in, ..., none, or parallax (3D)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>, // title: smaller second line
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<TemplateLayout>, // title: align, position, size, animation, maxLines, color, accent
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>, // html: window.joedit.data; canvas: info.data
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look: Option<String>, // a color grade for this scene only
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transition: Option<TransitionSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<Vec<TextOverlay>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layers: Option<Vec<Layer>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fx: Option<FxSpec>,
}

/// A sound file in the movie's mix.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Track {
    pub file: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<f64>, // when it starts in the movie
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<f64>, // start time in the file
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<f64>, // end time in the file
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>, // or how much of the file plays (from + duration = to)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade_in: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade_out: Option<f64>,
    #[serde(default, rename = "loop", skip_serializing_if = "Option::is_none")]
    pub repeat: Option<bool>, // repeat until the movie ends
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duck: Option<bool>, // turn down automatically while people speak (for music)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>, // voice (default: music ducks under it), ambience (a place's own sound: stays under voices) or effect; captions skip the last two
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pan: Option<f64>, // -1 (left) .. 1 (right)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverb: Option<String>, // a room: room, studio, hall, plate, cathedral
}

/// A sound effect in the movie.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SfxSpec {
    #[serde(rename = "type")]
    pub kind: String,
    pub at: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
}

/// Burned-in captions: their look, a transcript to use, and a color per speaker. The other settings are
/// graphics' CaptionLayout (font, size, colors, box, capitals, caption length, lines, margin, animation).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptionsSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highlight: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uppercase: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_chars: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_lines: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub margin: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub animation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<CaptionStyle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speakers: Option<bool>,
}

/// captions: true (default look) or the settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
#[allow(clippy::large_enum_variant)] // one per movie
pub enum Captions {
    On(bool),
    Settings(CaptionsSpec),
}

/// A voice-over spoken by voice speak.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Voiceover {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverb: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<String>, // how to say it ("warm, unhurried"): the expressive voice
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<String>, // auto (default), kokoro, expressive or say
}

impl Voiceover {
    fn options(&self) -> voice::SpeakOptions {
        voice::SpeakOptions { voice: self.voice.clone(), speed: self.speed, style: self.style.clone(), engine: self.engine.clone(), ..Default::default() }
    }

    // Everything that changes its sound. Style and engine only when they do something, so a voice-over made before
    // they existed is still found in the cache; the engine is the one that speaks here, so a voice installed later is used.
    fn recipe(&self) -> Result<Value> {
        let mut recipe = json!({ "text": self.text, "voice": self.voice, "speed": self.speed });
        if let Some(style) = &self.style {
            recipe["style"] = json!(style);
        }
        let (engine, ..) = voice::choose_engine(&self.text, &self.options())?;
        if engine != "kokoro" {
            recipe["engine"] = json!(engine);
        }
        Ok(recipe)
    }
}

/// An AI song for the music (song pack).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SongSpec {
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lyrics: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bpm: Option<f64>,
}

/// Background music: a composed score, an AI song, or a file.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<String>, // a score file for music compose
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub song: Option<SongSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>, // any sound file
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duck: Option<bool>, // default true: quieter while people speak
    #[serde(default, rename = "loop", skip_serializing_if = "Option::is_none")]
    pub repeat: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade_in: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade_out: Option<f64>, // default 2
}

/// beatSync: a sound file, or true (the movie's music).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BeatSync {
    On(bool),
    File(String),
}

/// A movie.json.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Movie {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<String>, // "1920x1080", "1080x1920", "1080x1080"
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fps: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brand: Option<String>, // brand.json
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look_strength: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effects: Option<Effects>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fx: Option<FxSpec>, // GPU effects over the whole film
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layers: Option<Vec<Layer>>, // drawn over the whole film ("at" = seconds from the start of the film)
    pub scenes: Vec<Scene>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<Vec<Track>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sfx: Option<Vec<SfxSpec>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub captions: Option<Captions>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voiceover: Option<Voiceover>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub music: Option<MusicSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub beat_sync: Option<BeatSync>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub master: Option<String>, // "none": the mix as given (no loudness change, limiter or automatic ducking)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>, // free text, ignored when rendering
}

/// ffmpeg's xfade transitions that work well. Any of these, or any GPU transition from `fx list`, can be a scene's transition type.
pub const TRANSITIONS: &[&str] = &[
    "fade", "fadeblack", "fadewhite", "dissolve", "wipeleft", "wiperight", "wipeup", "wipedown",
    "slideleft", "slideright", "slideup", "slidedown", "smoothleft", "smoothright", "smoothup", "smoothdown",
    "circleopen", "circleclose", "circlecrop", "rectcrop", "radial", "pixelize", "zoomin", "hblur", "distance",
    "squeezeh", "squeezev", "diagtl", "diagbr", "hlslice", "hrslice", "coverleft", "coverright", "revealleft", "revealright",
];

/// A movie file as JSON, and the folder its paths start from.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedMovie {
    pub movie: Value,
    pub base: String,
}

/// Read a movie file. Paths inside it are relative to the movie file.
pub fn load_movie(file: &str) -> Result<LoadedMovie> {
    let movie = read_json(file)?;
    let base = std::path::absolute(file)?.parent().map(path_string).unwrap_or_default();
    Ok(LoadedMovie { movie, base })
}

/// Every mistake in a movie.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Validation {
    pub valid: bool,
    pub errors: Vec<String>,
}

const SCENE_KINDS: &[&str] = &["video", "image", "title", "html", "canvas", "color"];
const SCENE_KEYS: &[&str] = &[
    "video", "image", "title", "html", "canvas", "color", "duration", "from", "to", "volume", "speech", "fit", "speed", "reframe", "motion",
    "subtitle", "layout", "data", "look", "transition", "text", "layers", "fx",
];
const MOVIE_KEYS: &[&str] = &[
    "size", "fps", "brand", "look", "lookStrength", "effects", "fx", "layers", "scenes", "audio", "sfx", "captions", "voiceover", "music", "beatSync", "master", "notes",
];
const TEXT_KEYS: &[&str] = &["text", "subtitle", "at", "duration", "style", "layout"];
const CAPTION_KEYS: &[&str] = &[
    "style", "position", "transcript", "model", "speakers", "font", "size", "color", "highlight", "background", "uppercase", "maxChars", "maxLines", "margin", "animation",
];
const TRACK_KEYS: &[&str] = &["file", "at", "volume", "from", "to", "duration", "fadeIn", "fadeOut", "loop", "duck", "role", "pan", "reverb"];
const LAYER_KEYS: &[&str] = &[
    "image", "video", "text", "style", "from", "at", "duration", "x", "y", "width", "scale", "rotate", "opacity", "blend", "fadeIn", "fadeOut", "keys", "track", "anchor", "crop",
];
const KEY_VALUES: &[&str] = &["x", "y", "width", "scale", "rotate", "opacity", "amount"];
const FX_KEYS: &[&str] = &["effect", "set", "amount", "lut", "keys"];
// Layer blend modes, as Skia names them. "add" is canvas "lighter" (Skia's Plus).
const BLENDS: &[(&str, BlendMode)] = &[
    ("normal", BlendMode::SrcOver),
    ("add", BlendMode::Plus),
    ("multiply", BlendMode::Multiply),
    ("screen", BlendMode::Screen),
    ("overlay", BlendMode::Overlay),
    ("darken", BlendMode::Darken),
    ("lighten", BlendMode::Lighten),
    ("color-dodge", BlendMode::ColorDodge),
    ("color-burn", BlendMode::ColorBurn),
    ("hard-light", BlendMode::HardLight),
    ("soft-light", BlendMode::SoftLight),
    ("difference", BlendMode::Difference),
    ("exclusion", BlendMode::Exclusion),
    ("hue", BlendMode::Hue),
    ("saturation", BlendMode::Saturation),
    ("color", BlendMode::Color),
    ("luminosity", BlendMode::Luminosity),
];
const DEFAULT_DURATION: f64 = 3.0;
const CACHE_VERSION: u32 = 9; // bump to throw away old cached scenes after changing how scenes render

fn blend(name: &str) -> Option<BlendMode> {
    BLENDS.iter().find(|(n, _)| *n == name).map(|(_, mode)| *mode)
}

// Flat moves (Ken Burns) and 2.5D moves that use the picture's depth.
fn image_motions() -> Vec<String> {
    let mut motions: Vec<String> = picture::MOTIONS.iter().map(|m| m.to_string()).collect();
    motions.push("parallax".into());
    motions.extend(picture::PARALLAX_MOTIONS.iter().map(|m| format!("parallax-{m}")));
    motions
}

// A path from the movie file, made absolute.
fn path_from(base: &str, path: &str) -> String {
    if Path::new(path).is_absolute() { path.to_string() } else { path_string(Path::new(base).join(path)) }
}

// A number for filter graphs and file names: 3 → "3", 0.5 → "0.5".
fn num(n: f64) -> String {
    json_text(&n)
}

// The first 16 hex digits of the SHA-256 of some text or bytes: a short fingerprint for cache file names.
fn fingerprint(data: impl AsRef<[u8]>) -> String {
    hex::encode(Sha256::digest(data))[..16].to_string()
}

// "path:size:modified" of a file, so a changed file changes the fingerprint.
fn file_stamp(base: &str, path: &str) -> Result<String> {
    let stats = fs::metadata(path_from(base, path)).with_context(|| format!("File not found: {path}"))?;
    let modified = stats.modified()?.duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64() * 1000.0).unwrap_or(0.0);
    Ok(format!("{path}:{}:{modified}", stats.len()))
}

// What a clip holds (video::info), read once: a movie asks about the same files many times, and each ffprobe run
// takes a moment. Keyed by the file's stamp, so a changed file is read again.
fn clip_info(path: &str) -> Result<video::VideoInfo> {
    static SEEN: LazyLock<Mutex<HashMap<String, video::VideoInfo>>> = LazyLock::new(Default::default);
    let key = file_stamp("", path)?;
    if let Some(info) = SEEN.lock().unwrap_or_else(PoisonError::into_inner).get(&key) {
        return Ok(info.clone());
    }
    let info = video::info(path)?;
    SEEN.lock().unwrap_or_else(PoisonError::into_inner).insert(key, info.clone());
    Ok(info)
}

// Move a finished file into place. A rename, or a copy when the temporary folder is on another drive.
fn move_file(from: &str, to: &str) -> Result<()> {
    if fs::rename(from, to).is_ok() {
        return Ok(());
    }
    let part = format!("{to}.part");
    fs::copy(from, &part)?;
    fs::rename(&part, to)?;
    let _ = fs::remove_file(from);
    Ok(())
}

/// A scene's transition with its defaults filled in.
#[derive(Debug, Clone, PartialEq, Serialize)]
struct Cut {
    #[serde(rename = "type")]
    kind: String,
    duration: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    set: Option<String>,
}

fn transition_of(scene: &Scene) -> Option<Cut> {
    match scene.transition.as_ref()? {
        TransitionSpec::Name(name) if name.is_empty() => None,
        TransitionSpec::Name(name) => Some(Cut { kind: name.clone(), duration: 0.5, set: None }),
        TransitionSpec::Full { kind, duration, set } => {
            Some(Cut { kind: kind.clone().unwrap_or_else(|| "fade".into()), duration: duration.unwrap_or(0.5), set: set.clone() })
        }
    }
}

// GPU transitions are the fx ones that are not also ffmpeg xfade names.
fn is_gpu_transition(kind: &str) -> bool {
    !TRANSITIONS.contains(&kind) && fx::all_transitions().contains_key(kind)
}

// The fx settings of a scene or movie, always as the full settings (a plain string is the effect names).
fn fx_of(spec: &Option<FxSpec>) -> Option<Fx> {
    match spec.as_ref()? {
        FxSpec::Names(names) => Some(Fx { effect: names.clone(), ..Fx::default() }),
        FxSpec::Full(full) => Some(full.clone()),
    }
}

fn effect_list(effect: &str) -> Vec<String> {
    effect.split(',').map(str::trim).filter(|name| !name.is_empty()).map(str::to_string).collect()
}

// Effect names; .glsl files are made absolute (relative to the movie file).
fn fx_names(spec: &Fx, base: &str) -> Vec<String> {
    effect_list(&spec.effect).into_iter().map(|name| if name.ends_with(".glsl") { path_from(base, &name) } else { name }).collect()
}

// The files an fx setting reads (its LUT and own shaders), for the cache fingerprints.
fn fx_files(spec: &Fx) -> Vec<String> {
    let mut files: Vec<String> = spec.lut.iter().cloned().collect();
    files.extend(effect_list(&spec.effect).into_iter().filter(|name| name.ends_with(".glsl")));
    files
}

// The fx settings as fx takes them: from the text "bloom.amount=0.5,grade.tint=#ff8800", or the same as an object.
fn fx_set(set: &Option<FxSet>) -> Result<IndexMap<String, String>> {
    let text = |value: &SetValue| match value {
        SetValue::Number(n) => num(*n),
        SetValue::Text(text) => text.clone(),
        SetValue::Numbers(list) => list.iter().map(|n| num(*n)).collect::<Vec<_>>().join(" "),
    };
    match set {
        None => Ok(IndexMap::new()),
        Some(FxSet::Text(set)) => fx::parse_set(set),
        Some(FxSet::Values(values)) => Ok(values.iter().map(|(key, value)| (key.clone(), text(value))).collect()),
    }
}

// The fx settings for this render's size: in a draft (a third of the size) what is measured in pixels shrinks along.
fn fx_settings(effects: &Fx, ctx: &Ctx) -> Result<IndexMap<String, String>> {
    fx::scaled_settings(&effect_list(&effects.effect), &fx_set(&effects.set)?, ctx.unit)
}

fn key_value(key: &Key, name: &str) -> Option<f64> {
    match name {
        "x" => key.x,
        "y" => key.y,
        "width" => key.width,
        "scale" => key.scale,
        "rotate" => key.rotate,
        "opacity" => key.opacity,
        "amount" => key.amount,
        _ => None,
    }
}

// A value at time t: glides (smoothly) between the keys that set it; `fallback` when no key sets it.
fn value_at(keys: &Option<Vec<Key>>, name: &str, t: f64, fallback: f64) -> f64 {
    let mut set: Vec<(f64, f64)> = keys.iter().flatten().filter_map(|key| key_value(key, name).map(|value| (key.time, value))).collect();
    set.sort_by(|a, b| a.0.total_cmp(&b.0));
    let Some(first) = set.first() else { return fallback };
    if t <= first.0 {
        return first.1;
    }
    for pair in set.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if t <= b.0 {
            let f = (t - a.0) / (b.0 - a.0).max(1e-6);
            return a.1 + (b.1 - a.1) * f * f * (3.0 - 2.0 * f);
        }
    }
    set[set.len() - 1].1
}

fn size_of(movie: &Movie) -> (u32, u32) {
    let size = movie.size.as_deref().unwrap_or("1920x1080");
    let mut parts = size.split('x').map(|n| js_number(n) as u32);
    (parts.next().unwrap_or(1920), parts.next().unwrap_or(1080))
}

// How long a scene lasts, before beat sync.
fn scene_length(scene: &Scene, base: &str) -> Result<f64> {
    if let Some(duration) = scene.duration.filter(|d| *d != 0.0) {
        return Ok(duration);
    }
    if let Some(clip) = &scene.video {
        let end = match scene.to {
            Some(to) => to,
            None => clip_info(&path_from(base, clip))?.duration,
        };
        return Ok((end - scene.from.unwrap_or(0.0)) / scene.speed.unwrap_or(1.0));
    }
    Ok(DEFAULT_DURATION)
}

// How long the film is: the scenes, minus the overlap of each transition.
fn film_length(movie: &Movie, lengths: &[f64]) -> f64 {
    scene_starts(movie, lengths).last().map_or(0.0, |start| start + lengths[lengths.len() - 1])
}

// Transition lengths in whole frames, so the film is exactly as long as planned (no drift over many cuts).
fn transitions_on_frames(movie: &mut Movie, fps: f64) {
    for scene in &mut movie.scenes {
        if let Some(t) = transition_of(scene) {
            let duration = js_round(t.duration * fps).max(1.0) / fps;
            scene.transition = Some(TransitionSpec::Full { kind: Some(t.kind), duration: Some(duration), set: t.set });
        }
    }
}

// ---------- Checking ----------

// JavaScript's truthiness of a JSON value (missing, null, false, 0 and "" are false).
fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

// A JSON value as text for a message: strings as they are, anything else as JSON.
fn shown(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.clone(),
        Some(other) => json_text(other),
        None => "undefined".into(),
    }
}

// A raw scene's timing (video, duration, from, to, speed, transition) as a Scene, for scene_length and
// transition_of. A field with a mistake is left out (it is reported on its own).
fn timing_of(scene: &Value) -> Scene {
    fn field<T: serde::de::DeserializeOwned>(scene: &Value, key: &str) -> Option<T> {
        serde_json::from_value(scene.get(key)?.clone()).ok()
    }
    Scene {
        video: field(scene, "video"),
        duration: field(scene, "duration"),
        from: field(scene, "from"),
        to: field(scene, "to"),
        speed: field(scene, "speed"),
        transition: field(scene, "transition"),
        ..Scene::default()
    }
}

struct Checker<'a> {
    base: &'a str,
    errors: Vec<String>,
}

impl Checker<'_> {
    fn error(&mut self, text: impl Into<String>) {
        self.errors.push(text.into());
    }

    // A file the movie names: it must be given and exist. True when it does.
    fn file(&mut self, place: &str, path: Option<&Value>) -> bool {
        match path.and_then(Value::as_str).filter(|p| !p.is_empty()) {
            None => self.error(format!("{place}: missing file name.")),
            Some(p) if !Path::new(&path_from(self.base, p)).exists() => {
                self.error(format!("{place}: file not found: {p} (paths are relative to the movie file)."));
            }
            Some(_) => return true,
        }
        false
    }

    // The files an item names under these keys, where given.
    fn files(&mut self, place: &str, item: &Value, keys: &[&str]) {
        for key in keys {
            if truthy(item.get(*key)) {
                self.file(place, item.get(*key));
            }
        }
    }

    // A number setting, when given, must be a number that passes `ok`; `rule` says what is allowed.
    fn number(&mut self, place: &str, item: &Value, key: &str, ok: impl Fn(f64) -> bool, rule: &str) {
        if let Some(value) = item.get(key)
            && !value.as_f64().is_some_and(&ok)
        {
            self.error(format!("{place}: \"{key}\" {rule} (it is {}).", shown(Some(value))));
        }
    }

    // A title or lower third's layout: { align, position, size, animation, maxLines, color, accent }.
    fn layout(&mut self, place: &str, layout: Option<&Value>, animations: &[&str]) {
        let Some(layout) = layout else { return };
        if let Err(error) = serde_json::from_value::<TemplateLayout>(layout.clone()) {
            return self.error(format!(
                "{place}: layout {error}. It is like {{\"align\": \"left\", \"position\": \"bottom\", \"size\": 96, \"animation\": \"fade\", \"maxLines\": 2, \"color\": \"#ffffff\", \"accent\": \"#ff3366\"}}."
            ));
        }
        let choices = [("align", &["left", "center", "right"][..]), ("position", &["top", "center", "bottom"][..]), ("animation", animations)];
        for (key, allowed) in choices {
            if let Some(value) = layout.get(key).and_then(Value::as_str).filter(|v| !allowed.contains(v)) {
                self.error(format!("{place}: layout {key} \"{value}\" is not one of: {}.", allowed.join(", ")));
            }
        }
        self.number(place, layout, "size", |s| s > 0.0, "is the text size in pixels, more than 0");
        self.number(place, layout, "maxLines", |n| n >= 1.0, "is 1 or more");
        self.colors(place, layout, &["color", "accent"]);
    }

    // Colors that must be readable ("none" is allowed where it means no box).
    fn colors(&mut self, place: &str, item: &Value, keys: &[&str]) {
        for key in keys {
            if let Some(color) = item.get(*key)
                && !color.as_str().is_some_and(|c| c == "none" || color_rgba(c).is_ok())
            {
                self.error(format!("{place}: unknown {key} color \"{}\". Use a name like \"white\", or \"#ffcc00\" or \"rgba(0,0,0,0.6)\".", shown(Some(color))));
            }
        }
    }

    // When a sound plays, how loud, and where: `at` (seconds in the film), `from`/`to` (seconds in the file),
    // `volume`, `pan`, fades.
    fn sound_settings(&mut self, place: &str, item: &Value) {
        let at_hint = "is seconds from the start of the film, 0 or more (to start partway into the file, use \"from\")";
        self.number(place, item, "at", |n| n >= 0.0, at_hint);
        self.number(place, item, "from", |n| n >= 0.0, "is seconds into the file, 0 or more");
        self.number(place, item, "to", |n| n >= item.get("from").and_then(Value::as_f64).unwrap_or(0.0) + 0.01, "must be after \"from\" (by 0.01 s or more)");
        self.number(place, item, "volume", |n| (0.0..=10.0).contains(&n), "is 0 (silent) to 1 (as it is), up to 10");
        self.number(place, item, "pan", |n| (-1.0..=1.0).contains(&n), "is -1 (left) to 1 (right)");
        for fade in ["fadeIn", "fadeOut"] {
            self.number(place, item, fade, |n| n >= 0.0, "is seconds, 0 or more");
        }
    }

    fn unknown_keys(&mut self, place: &str, value: &Value, known: &[&str]) {
        for key in value.as_object().into_iter().flat_map(|o| o.keys()) {
            if !known.contains(&key.as_str()) {
                self.error(format!("{place}: unknown key \"{key}\". Known keys: {}.", known.join(", ")));
            }
        }
    }

    // Keyframes: a list of {time, ...values}.
    fn keys(&mut self, place: &str, keys: Option<&Value>, allowed: &[&str]) {
        let Some(keys) = keys else { return };
        let Some(list) = keys.as_array() else {
            return self.error(format!("{place}: \"keys\" is a list like [{{\"time\": 0, \"opacity\": 0}}, {{\"time\": 1, \"opacity\": 1}}]."));
        };
        for (k, key) in list.iter().enumerate() {
            if !key.get("time").is_some_and(Value::is_number) {
                self.error(format!("{place}, key {}: add \"time\" (seconds).", k + 1));
            }
            for name in key.as_object().into_iter().flat_map(|o| o.keys()) {
                if name != "time" && !allowed.contains(&name.as_str()) {
                    self.error(format!("{place}, key {}: \"{name}\" cannot be keyframed here. Use: {}.", k + 1, allowed.join(", ")));
                }
            }
        }
    }

    // GPU effects: known names (or .glsl files) and an optional .cube LUT.
    fn fx(&mut self, place: &str, spec: Option<&Value>) {
        let Some(spec) = spec else { return };
        let full;
        let f = match spec {
            Value::String(names) => {
                full = json!({ "effect": names });
                &full
            }
            other => other,
        };
        let Some(effect) = f.get("effect").and_then(Value::as_str).filter(|_| f.is_object()) else {
            return self.error(format!(
                "{place}: give effect names, e.g. \"fx\": \"bloom,grain\" or {{\"effect\": \"grade\", \"set\": {{\"grade.saturation\": 1.2}}}}."
            ));
        };
        self.unknown_keys(place, f, FX_KEYS);
        let names: Vec<&str> = effect.split(',').map(str::trim).collect();
        let known = fx::effect_names();
        for name in &names {
            if name.ends_with(".glsl") {
                self.file(place, Some(&json!(name)));
            } else if !known.iter().any(|k| k == name) {
                self.error(format!("{place}: unknown effect \"{name}\". See: {CLI} fx list"));
            }
        }
        if names.contains(&"lut") && !truthy(f.get("lut")) {
            self.error(format!("{place}: the lut effect needs \"lut\": \"look.cube\"."));
        }
        self.files(place, f, &["lut"]);
        self.keys(place, f.get("keys"), &["amount"]);
    }

    // A layer: one picture, video or text, known keys, files that exist. Film layers have no clip to track.
    fn layer(&mut self, place: &str, layer: &Value, film: bool) {
        let kinds = ["image", "video", "text"].iter().filter(|kind| layer.get(**kind).is_some()).count();
        if kinds != 1 {
            return self.error(format!("{place}: give exactly one of image, video or text."));
        }
        let known: Vec<&str> = LAYER_KEYS.iter().copied().filter(|k| !film || (*k != "track" && *k != "anchor")).collect();
        self.unknown_keys(place, layer, &known);
        self.files(place, layer, &["image", "video", "track"]);
        if truthy(layer.get("blend")) && layer["blend"].as_str().and_then(blend).is_none() {
            let names: Vec<&str> = BLENDS.iter().map(|(n, _)| *n).collect();
            self.error(format!("{place}: unknown blend \"{}\". Blends: {}.", shown(layer.get("blend")), names.join(", ")));
        }
        if truthy(layer.get("anchor")) && !["top", "center", "bottom"].contains(&layer["anchor"].as_str().unwrap_or("")) {
            self.error(format!("{place}: anchor is \"top\", \"center\" or \"bottom\"."));
        }
        if let Some(crop) = layer.get("crop") {
            let fits = |c: Crop| [c.left, c.top, c.right, c.bottom].iter().all(|f| (0.0..1.0).contains(f)) && c.left + c.right < 1.0 && c.top + c.bottom < 1.0;
            if !serde_json::from_value(crop.clone()).is_ok_and(fits) {
                self.error(format!(
                    "{place}: crop is the part hidden from each side, as fractions of the source, e.g. {{\"left\": 0.1, \"top\": 0, \"right\": 0.1, \"bottom\": 0.25}} (each 0 to 1, left + right and top + bottom under 1)."
                ));
            }
        }
        let allowed: Vec<&str> = KEY_VALUES.iter().copied().filter(|v| *v != "amount").collect();
        self.keys(place, layer.get("keys"), &allowed);
    }

    // The items of an optional list.
    fn items(value: Option<&Value>) -> &[Value] {
        value.and_then(Value::as_array).map_or(&[], Vec::as_slice)
    }

    fn scene(&mut self, scenes: &[Value], n: usize) {
        let scene = &scenes[n];
        let place = format!("scene {}", n + 1);
        let kinds: Vec<&str> = SCENE_KINDS.iter().copied().filter(|kind| scene.get(*kind).is_some()).collect();
        if kinds.len() != 1 {
            let found = if kinds.is_empty() { "none".to_string() } else { kinds.join(" and ") };
            return self.error(format!("{place}: give exactly one of {} (found {found}).", SCENE_KINDS.join(", ")));
        }
        self.unknown_keys(&place, scene, SCENE_KEYS);
        let number = |key: &str| scene.get(key).and_then(Value::as_f64);
        if truthy(scene.get("video")) && self.file(&place, scene.get("video")) {
            match clip_info(&path_from(self.base, scene["video"].as_str().unwrap_or(""))) {
                Err(error) => self.error(format!("{place}: {error}")),
                Ok(details) => {
                    let length = details.duration;
                    let from = number("from").unwrap_or(0.0);
                    let to = number("to").unwrap_or(length);
                    if from < 0.0 || from >= length {
                        self.error(format!("{place}: \"from\" {} is outside the clip (0 to {}).", num(from), num(round(length))));
                    }
                    if to <= from {
                        self.error(format!("{place}: \"to\" ({}) must be bigger than \"from\" ({}).", num(to), num(from)));
                    }
                    if to > length + 0.05 {
                        self.error(format!("{place}: \"to\" {} is past the end of the clip ({}s).", num(to), num(round(length))));
                    }
                    if truthy(scene.get("fit")) && !["cover", "contain"].contains(&scene["fit"].as_str().unwrap_or("")) {
                        self.error(format!("{place}: fit must be \"cover\" (fill, crop edges) or \"contain\" (whole clip, blurred background)."));
                    }
                }
            }
        }
        self.files(&place, scene, &["image", "html", "canvas"]);
        self.fx(&format!("{place}, fx"), scene.get("fx"));
        match scene.get("layers") {
            Some(Value::Array(layers)) => {
                for (k, layer) in layers.iter().enumerate() {
                    self.layer(&format!("{place}, layer {}", k + 1), layer, false);
                }
            }
            Some(_) => self.error(format!("{place}: layers is a list of layers, e.g. \"layers\": [{{\"image\": \"logo.png\", \"width\": 0.2}}].")),
            None => {}
        }
        if !truthy(scene.get("video")) && (scene.get("speed").is_some() || scene.get("reframe").is_some()) {
            self.error(format!("{place}: speed and reframe are for video scenes."));
        }
        if scene.get("speed").is_some() && !number("speed").is_some_and(|s| (0.1..=10.0).contains(&s)) {
            self.error(format!("{place}: speed is between 0.1 (slow motion) and 10 (fast)."));
        }
        if scene.get("reframe").is_some() && scene["reframe"].as_str() != Some("follow") {
            self.error(format!("{place}: reframe is \"follow\" (crop to the movie's shape, following the subject)."));
        }
        if truthy(scene.get("reframe"))
            && let Err(error) = video::require_follow()
        {
            self.error(format!("{place}: reframe \"follow\": {error}"));
        }
        let motions = image_motions();
        if truthy(scene.get("motion")) && !motions.iter().any(|m| Some(m.as_str()) == scene["motion"].as_str()) {
            self.error(format!("{place}: unknown motion \"{}\". Motions: {}.", shown(scene.get("motion")), motions.join(", ")));
        }
        if scene.get("duration").is_some() && !number("duration").is_some_and(|d| d > 0.0) {
            self.error(format!("{place}: duration must be more than 0 seconds."));
        }
        if let Some(color) = scene.get("color")
            && !color.as_str().is_some_and(|c| color_rgba(c).is_ok())
        {
            self.error(format!("{place}: unknown color \"{}\". Use a name like \"black\" or \"navy\", or \"#1a2b3c\".", shown(Some(color))));
        }
        self.number(&place, scene, "volume", |v| (0.0..=10.0).contains(&v), "is 0 (silent) to 1 (as it is), up to 10");
        if scene.get("speech").is_some() && !scene["speech"].is_boolean() {
            self.error(format!("{place}: speech is true (people speak: music ducks) or false (music stays up)."));
        }
        if truthy(scene.get("look")) && scene["look"].as_str().and_then(video::look).is_none() {
            self.error(format!("{place}: unknown look \"{}\". Looks: {}.", shown(scene.get("look")), video::look_names().join(", ")));
        }
        if let Some(transition) = scene.get("transition").filter(|t| !t.is_null())
            && serde_json::from_value::<TransitionSpec>(transition.clone()).is_err()
        {
            self.error(format!("{place}: transition is a name like \"fade\", or {{\"type\": \"fade\", \"duration\": 0.5}} (it is {}).", shown(Some(transition))));
        }
        if let Some(Cut { kind, duration, .. }) = transition_of(&timing_of(scene)) {
            if n == 0 {
                self.error(format!("{place}: the first scene has nothing to transition from. Remove its transition."));
            }
            if !TRANSITIONS.contains(&kind.as_str()) && !fx::all_transitions().contains_key(&kind) {
                self.error(format!(
                    "{place}: unknown transition \"{kind}\". Transitions: {}, or any GPU transition from: {CLI} fx list",
                    TRANSITIONS.join(", ")
                ));
            }
            if n > 0 {
                // A clip that is missing or unreadable is already reported above.
                let length = |scene: &Value| scene_length(&timing_of(scene), self.base).ok();
                if let (Some(this), Some(before)) = (length(scene), length(&scenes[n - 1])) {
                    let shortest = this.min(before);
                    if duration >= shortest {
                        self.error(format!(
                            "{place}: the transition ({}s) must be shorter than this scene and the one before ({}s).",
                            num(duration),
                            num(round(shortest))
                        ));
                    }
                }
            }
        }
        for (k, overlay) in Self::items(scene.get("text")).iter().enumerate() {
            if !truthy(overlay.get("text")) {
                self.error(format!("{place}, text {}: add \"text\".", k + 1));
            }
            if truthy(overlay.get("style")) && !["lower-third", "title"].contains(&overlay["style"].as_str().unwrap_or("")) {
                self.error(format!("{place}, text {}: style must be \"lower-third\" or \"title\".", k + 1));
            }
            self.unknown_keys(&format!("{place}, text {}", k + 1), overlay, TEXT_KEYS);
            let animations = if overlay.get("style").and_then(Value::as_str) == Some("title") { graphics::TITLE_ANIMATIONS } else { graphics::LOWER_THIRD_ANIMATIONS };
            self.layout(&format!("{place}, text {}", k + 1), overlay.get("layout"), animations);
        }
        if scene.get("layout").is_some() && !truthy(scene.get("title")) {
            self.error(format!("{place}: layout is for title scenes (text overlays have their own \"layout\")."));
        }
        self.layout(&place, scene.get("layout"), graphics::TITLE_ANIMATIONS);
    }
}

/// Find every mistake in a movie (the raw JSON), each with a hint on how to fix it.
pub fn validate(movie: &Value, base: &str) -> Validation {
    if !movie.is_object() {
        return Validation { valid: false, errors: vec!["The movie must be a JSON object with a \"scenes\" list.".into()] };
    }
    let mut check = Checker { base, errors: Vec::new() };
    let get = |key: &str| movie.get(key);
    check.unknown_keys("movie", movie, MOVIE_KEYS);
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    if let Some(size) = get("size")
        && !size.as_str().and_then(|s| s.split_once('x')).is_some_and(|(w, h)| digits(w) && digits(h))
    {
        check.error(format!("size: \"{}\" should look like \"1920x1080\" (wide), \"1080x1920\" (phone) or \"1080x1080\" (square).", shown(Some(size))));
    } else if let Some(size) = get("size").and_then(Value::as_str) {
        let sides: Vec<f64> = size.split('x').map(js_number).collect();
        if sides.iter().any(|side| side % 2.0 != 0.0 || !(16.0..=8192.0).contains(side)) {
            check.error(format!("size: \"{size}\": width and height must be even numbers from 16 to 8192 (video needs even sizes), e.g. \"1920x1080\"."));
        }
    }
    if get("fps").is_some() && !get("fps").and_then(Value::as_f64).is_some_and(|fps| fps > 0.0 && fps <= 120.0) {
        check.error("fps: use a number like 24, 30 or 60.");
    }
    check.files("brand", movie, &["brand"]);
    if truthy(get("look")) && get("look").and_then(Value::as_str).and_then(video::look).is_none() {
        check.error(format!("look: unknown look \"{}\". Looks: {}.", shown(get("look")), video::look_names().join(", ")));
    }
    if get("beatSync").is_some_and(Value::is_string) {
        check.file("beatSync", get("beatSync"));
    }
    if get("beatSync") == Some(&Value::Bool(true)) && !truthy(get("music")) {
        check.error("beatSync: true means \"cut on the beat of the movie's music\", so add \"music\" (or give a sound file instead).");
    }
    if truthy(get("music")) {
        let music = &movie["music"];
        let sources = ["score", "song", "file"].iter().filter(|k| truthy(music.get(**k))).count();
        if sources != 1 {
            check.error("music: give exactly one of \"score\" (a score file), \"song\" ({\"prompt\": ...}) or \"file\".");
        }
        check.files("music", music, &["score", "file"]);
        if truthy(music.get("score")) && !is_asset_installed("instruments") {
            check.error(format!("music: a score needs instrument sounds. Run: {CLI} install instruments"));
        }
        if truthy(music.get("song")) && !truthy(music["song"].get("prompt")) {
            check.error("music: a song needs a \"prompt\" describing the style.");
        }
        if truthy(music.get("song")) && !is_pack_installed("song") {
            check.error(format!("music: a song needs the song pack. Run: {CLI} install song"));
        }
        check.sound_settings("music", music);
    }
    if get("master").is_some_and(|master| master != "none") {
        check.error("master: \"none\" keeps the mix as given (no loudness change, limiter or automatic ducking); leave it out for -14 LUFS.");
    }
    if truthy(get("effects")) {
        let graph = serde_json::from_value::<Effects>(movie["effects"].clone())
            .map_err(Error::from)
            .and_then(|effects| video::effects_graph(&effects, "in", "out", ""));
        if let Err(error) = graph {
            check.error(format!("effects: {}", error.to_string().replace("--", "")));
        }
    }
    check.fx("fx", get("fx"));
    match get("layers") {
        Some(Value::Array(layers)) => {
            for (k, layer) in layers.iter().enumerate() {
                check.layer(&format!("layer {}", k + 1), layer, true);
            }
        }
        Some(_) => check.error("layers: a list of layers, e.g. \"layers\": [{\"video\": \"hud.mov\", \"width\": 1}]."),
        None => {}
    }

    match get("scenes").and_then(Value::as_array).filter(|scenes| !scenes.is_empty()) {
        None => check.error("scenes: add a list of scenes, e.g. \"scenes\": [{\"title\": \"Hello\", \"duration\": 3}]."),
        Some(scenes) => {
            for n in 0..scenes.len() {
                check.scene(scenes, n);
            }
        }
    }

    for (n, track) in Checker::items(get("audio")).iter().enumerate() {
        let place = format!("audio {}", n + 1);
        check.unknown_keys(&place, track, TRACK_KEYS);
        check.file(&place, track.get("file"));
        if truthy(track.get("reverb")) && track["reverb"].as_str().and_then(sound::room).is_none() {
            check.error(format!("{place}: unknown reverb \"{}\". Rooms: {}.", shown(track.get("reverb")), sound::room_names().join(", ")));
        }
        check.sound_settings(&place, track);
        if track.get("role").is_some_and(|role| !["voice", "ambience", "effect"].iter().any(|known| role == known)) {
            check.error(format!("{place}: role is \"voice\" (music and ambience go down under it), \"ambience\" (a place's own sound) or \"effect\" (a sound that keeps its level); music is \"duck\": true."));
        }
        check.number(&place, track, "duration", |d| d >= 0.01, "is seconds of the file to play (from \"from\"), 0.01 or more");
        if track.get("duration").is_some() && track.get("to").is_some() {
            check.error(format!("{place}: give \"to\" (where to stop in the file) or \"duration\" (how long it plays), not both."));
        }
    }
    for (n, effect) in Checker::items(get("sfx")).iter().enumerate() {
        let place = format!("sfx {}", n + 1);
        if !effect.get("type").and_then(Value::as_str).is_some_and(|kind| sound::SFX_TYPES.contains(&kind)) {
            check.error(format!("{place}: unknown type \"{}\". Types: {}.", shown(effect.get("type")), sound::SFX_TYPES.join(", ")));
        }
        if !effect.get("at").is_some_and(Value::is_number) {
            check.error(format!("{place}: add \"at\" (seconds from the start of the movie)."));
        }
        check.sound_settings(&place, effect);
        check.number(&place, effect, "duration", |d| d > 0.0, "is seconds, more than 0");
    }
    if let Some(captions) = get("captions").filter(|c| c.is_object()) {
        check.unknown_keys("captions", captions, CAPTION_KEYS);
        check.colors("captions", captions, &["color", "highlight", "background"]);
        check.number("captions", captions, "size", |s| s > 0.0, "is the text size in pixels, more than 0");
        check.number("captions", captions, "margin", |m| (0.0..0.5).contains(&m), "is a part of the frame's height, from 0 to 0.5 (e.g. 0.12)");
        for key in ["maxChars", "maxLines"] {
            check.number("captions", captions, key, |n| n >= 1.0 && n.fract() == 0.0, "is a whole number, 1 or more");
        }
        if let Some(animation) = captions.get("animation").and_then(Value::as_str).filter(|a| !graphics::CAPTION_ANIMATIONS.contains(a)) {
            check.error(format!("captions: animation \"{animation}\" is not one of: {}.", graphics::CAPTION_ANIMATIONS.join(", ")));
        }
        if let Some(style) = captions.get("style")
            && !style.as_str().is_some_and(|s| CaptionStyle::parse(s).is_ok())
        {
            check.error(format!("captions: unknown style \"{}\". Styles: karaoke, pop, bold, minimal.", shown(Some(style))));
        }
        check.files("captions", captions, &["transcript"]);
        if truthy(captions.get("speakers")) && !truthy(captions.get("transcript")) && !truthy(get("voiceover")) && !is_model_installed("speakers") {
            check.error(format!(
                "captions: speakers needs the speakers model to tell voices apart. Run: {CLI} install speakers (or give a transcript from listen speakers)."
            ));
        }
    }
    if truthy(get("voiceover")) {
        let voiceover = &movie["voiceover"];
        if !truthy(voiceover.get("text")) {
            check.error("voiceover: add \"text\" (the words to speak).");
        }
        let words = |key: &str| voiceover.get(key).and_then(Value::as_str).map(str::to_string);
        for key in ["voice", "style", "engine"] {
            if truthy(voiceover.get(key)) && words(key).is_none() {
                check.error(format!("voiceover: \"{key}\" is text, not {}.", shown(voiceover.get(key))));
            }
        }
        let options = voice::SpeakOptions { voice: words("voice"), style: words("style"), engine: words("engine"), ..Default::default() };
        if let Err(error) = voice::choose_engine(&words("text").unwrap_or_default(), &options) {
            check.error(format!("voiceover: {error}"));
        }
        if truthy(voiceover.get("reverb")) && voiceover["reverb"].as_str().and_then(sound::room).is_none() {
            check.error(format!("voiceover: unknown reverb \"{}\". Rooms: {}.", shown(voiceover.get("reverb")), sound::room_names().join(", ")));
        }
        check.sound_settings("voiceover", voiceover);
    }
    Validation { valid: check.errors.is_empty(), errors: check.errors }
}

// ---------- Timing ----------

// Scene lengths, rounded to whole frames, with cuts moved onto the beats if any are given.
fn plan_times(movie: &Movie, base: &str, fps: f64, beats: &[f64]) -> Result<Vec<f64>> {
    let mut lengths = movie.scenes.iter().map(|scene| scene_length(scene, base)).collect::<Result<Vec<f64>>>()?;
    if !beats.is_empty() {
        let mut start = 0.0;
        for n in 1..lengths.len() {
            let overlap = transition_of(&movie.scenes[n]).map_or(0.0, |t| t.duration);
            let cut = start + lengths[n - 1] - overlap;
            // The nearest beat that still leaves the previous scene at least half a second.
            let options = beats.iter().copied().filter(|b| b - start > 0.5 + overlap);
            if let Some(beat) = options.reduce(|best, b| if (b - cut).abs() < (best - cut).abs() { b } else { best }) {
                lengths[n - 1] += beat - cut;
            }
            start += lengths[n - 1] - overlap;
        }
    }
    Ok(lengths.iter().map(|length| js_round(length * fps).max(1.0) / fps).collect())
}

// ---------- Scenes ----------

struct Ctx {
    base: String,
    width: u32,
    height: u32,
    fps: f64,
    draft: bool,
    unit: f64, // this render's size / the movie's full size (1, or 1/3 for drafts)
    resized: bool, // --size gave the film another size than the movie's
    brand: Brand,
    cache: String,
    temp: String,
    music: Option<String>, // the movie's music file, for canvas scenes that react to it
    look: Option<(String, f64)>, // the film's look and its strength (footage scenes take it)
    effects: Option<Effects>,    // the film's effects but letterbox (footage scenes take them; grain sized for this render)
    hevc: bool,                  // the finished picture is HEVC (else H.264)
    quality: Option<f64>,        // the finished picture's CRF (default: FINAL_CRF, or 22 for HEVC)
    as_given: bool,              // "master": "none": the mix is not made -14 LUFS or limited
    kbps: f64,                   // the finished sound's bitrate (AAC, MP3)
}

// Footage (video and picture scenes) takes the film's look and effects (vignette, grain, glow, chromatic, sharpen),
// under the text; titles, canvas, html and color scenes keep their exact (brand) colors. A letterbox frames the
// whole film (finish_picture).
fn film_look<'a>(scene: &Scene, ctx: &'a Ctx) -> Option<&'a (String, f64)> {
    ctx.look.as_ref().filter(|_| is_footage(scene))
}

fn film_effects<'a>(scene: &Scene, ctx: &'a Ctx) -> Option<&'a Effects> {
    ctx.effects.as_ref().filter(|_| is_footage(scene))
}

fn is_footage(scene: &Scene) -> bool {
    scene.video.is_some() || scene.image.is_some()
}

// The film's effects split in two: the ones footage takes (all but letterbox), and the letterbox that frames the
// whole film. None for a part with nothing in it. unit: this render's size / the full size (grain stays as fine).
fn split_effects(effects: Option<&Effects>, unit: f64) -> (Option<Effects>, Option<Effects>) {
    let given = |value: Option<f64>| value.is_some_and(|v| v != 0.0 && !v.is_nan());
    let Some(effects) = effects else { return (None, None) };
    let footage = Effects { letterbox: None, grain: effects.grain.map(|grain| grain * unit), ..effects.clone() };
    let any = [footage.grain, footage.vignette, footage.glow, footage.chromatic, footage.sharpen].into_iter().any(given);
    let frame = Effects { letterbox: effects.letterbox, ..Effects::default() };
    (any.then_some(footage), given(frame.letterbox).then_some(frame))
}

impl Ctx {
    fn temp_file(&self, name: &str) -> String {
        file_in(&self.temp, name)
    }
    fn cache_file(&self, name: &str) -> String {
        file_in(&self.cache, name)
    }
}

// Scene sound: 48000 per second, stereo the way sound::STEREO makes it (a mono sound at full level in both channels).
const AUDIO_FORMAT: &str = "aresample=48000,aformat=channel_layouts=mono|stereo,pan=stereo|FL=FL+FC|FR=FR+FC,aformat=sample_fmts=fltp";
fn silence() -> Vec<String> {
    strings!["-f", "lavfi", "-i", "anullsrc=r=48000:cl=stereo"]
}

// Encoder settings. Drafts are fast and rough. Scenes and other working files (.mkv) are near-lossless H.264 and fast
// to write and read (their sound is kept apart, uncompressed). The finished picture (`last`) is the one encode at
// final quality, in the codec asked for: x264 "faster" at CRF 17 measured as sharp as "medium" at CRF 18 (SSIM
// 0.9905 vs 0.9895 on 1080p footage) in 57% of the time, with files about 10% bigger. HEVC is x265 "fast" at CRF 22,
// tagged hvc1 so Apple's players open it.
fn encoder(ctx: &Ctx, last: bool) -> Vec<String> {
    let hevc = ctx.hevc && last;
    let (preset, crf) = match (ctx.draft, last) {
        (true, _) => ("ultrafast", if hevc { "30" } else { "28" }.to_string()),
        (false, false) => ("ultrafast", "8".to_string()),
        (false, true) => (if hevc { "fast" } else { FINAL_PRESET }, ctx.quality.map_or_else(|| if hevc { "22" } else { FINAL_CRF }.to_string(), num)),
    };
    let mut args = strings!["-c:v", if hevc { "libx265" } else { "libx264" }, "-preset", preset, "-crf", crf, "-pix_fmt", "yuv420p"];
    if hevc {
        // x265 at CRF 0 still loses detail: --quality 0 asks for its lossless mode.
        let lossless = if !ctx.draft && ctx.quality == Some(0.0) { ":lossless=1" } else { "" };
        args.extend(strings!["-tag:v", "hvc1", "-x265-params", format!("log-level=error{lossless}")]);
    }
    args
}

// Sound at another speed (video's tempo_filter: atempo, kept in sync), ending in ","; "" for normal speed.
fn tempo_filter(speed: f64) -> String {
    if speed == 1.0 { String::new() } else { format!("{},", video::tempo_filter(speed)) }
}

// Scale and crop (cover) or fit with a blurred background (contain) to the movie size.
fn fit_filter(ctx: &Ctx, fit: &str) -> String {
    let (w, h, fps) = (ctx.width, ctx.height, num(ctx.fps));
    let cover = format!("scale={w}:{h}:force_original_aspect_ratio=increase,crop={w}:{h}");
    let end = format!("setsar=1,fps={fps},format=yuv420p");
    if fit != "contain" {
        return format!("{cover},{end}");
    }
    format!(
        "split[fa][fb];[fa]{cover},gblur=sigma=30,eq=brightness=-0.08[bg];[fb]scale={w}:{h}:force_original_aspect_ratio=decrease[fg];[bg][fg]overlay=(W-w)/2:(H-h)/2,{end}"
    )
}

// HDR footage (iPhones film HLG; PQ comes from cameras and screen recordings) tone-mapped to the movie's SDR
// BT.709 with shared's HDR_TO_SDR, the same as every other joEdit output. "" for SDR footage.
fn sdr_filter(clip: &str) -> String {
    if is_hdr_file(clip) { format!("{HDR_TO_SDR},") } else { String::new() }
}

// A color for ffmpeg's color source, read the same way as everywhere else in joEdit ("gold", "#1a2b3c", "rgb(…)").
fn ffmpeg_color(color: &str) -> Result<String> {
    let [r, g, b, _] = color_rgba(color)?;
    Ok(format!("0x{r:02x}{g:02x}{b:02x}"))
}

// Files a canvas module or html page uses (what it imports, pictures, data, styles), found by the names written in
// it and followed into the .mjs/.js/.css/.html files it names. They go into the scene's fingerprint, so editing a
// helper module or a data file renders the scene again.
fn used_files(file: &Path, found: &mut Vec<String>) {
    let Ok(text) = fs::read_to_string(file) else { return };
    let folder = file.parent().map(Path::to_path_buf).unwrap_or_default();
    static NAMES: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r#""([^"\r\n]{1,260})"|'([^'\r\n]{1,260})'|`([^`\r\n]{1,260})`|url\(\s*([^)"'\s]{1,260})\s*\)"#).expect("name pattern"));
    for found_name in NAMES.captures_iter(&text) {
        let Some(name) = (1..=4).find_map(|n| found_name.get(n)).map(|m| m.as_str()) else { continue };
        let name = name.split(['?', '#']).next().unwrap_or("");
        if name.is_empty() || name.contains("://") || name.starts_with("data:") || name.starts_with("node:") {
            continue;
        }
        let path = folder.join(name);
        if !path.is_file() {
            continue;
        }
        let path = std::path::absolute(&path).map(path_string).unwrap_or_else(|_| path_string(&path));
        if found.contains(&path) {
            continue;
        }
        found.push(path.clone());
        if has_extension(&path, &["mjs", "js", "cjs", "css", "html", "htm"]) {
            used_files(Path::new(&path), found);
        }
    }
}

// A canvas module that reacts to sound (it reads info.audio or info.level) gets the movie's music at the scene's moment.
fn listens(script: &str) -> bool {
    let mut files = vec![script.to_string()];
    used_files(Path::new(script), &mut files);
    files.iter().filter(|f| has_extension(f, &["mjs", "js", "cjs"])).any(|f| fs::read_to_string(f).is_ok_and(|text| text.contains("audio") || text.contains("level")))
}

// How many seconds of its footage a video scene plays. With a `duration` of its own that is longer than from..to, the
// last frame is held, as at the end of the clip. (Without one, only beatSync makes a scene a little longer than
// from..to: then the footage goes on.)
fn footage_read(scene: &Scene, duration: f64) -> f64 {
    let whole = duration * scene.speed.unwrap_or(1.0);
    scene.to.filter(|_| scene.duration.is_some()).map_or(whole, |to| whole.min(to - scene.from.unwrap_or(0.0)))
}

// A fingerprint of everything that changes how a scene looks, so unchanged scenes can be reused.
// start: when the scene starts in the film (only a canvas that hears the music depends on it).
fn scene_key(scene: &Scene, start: f64, duration: f64, ctx: &Ctx) -> Result<String> {
    let mut used: Vec<String> = [&scene.video, &scene.image, &scene.html, &scene.canvas].into_iter().flatten().cloned().collect();
    for page in [&scene.html, &scene.canvas].into_iter().flatten() {
        used_files(Path::new(&path_from(&ctx.base, page)), &mut used);
    }
    for layer in scene.layers.iter().flatten() {
        used.extend([&layer.image, &layer.video, &layer.track].into_iter().flatten().cloned());
    }
    if let Some(effects) = fx_of(&scene.fx) {
        used.extend(fx_files(&effects));
    }
    let files = used.iter().map(|path| file_stamp(&ctx.base, path)).collect::<Result<Vec<_>>>()?;
    let music = match (&scene.canvas, &ctx.music) {
        (Some(script), Some(music)) if listens(&path_from(&ctx.base, script)) => json!({ "music": file_stamp(&ctx.base, music)?, "start": start }),
        _ => Value::Null,
    };
    // The transition is left out: it happens when scenes are joined, so changing it never re-renders a scene.
    let look = Scene { transition: None, ..scene.clone() };
    let mut recipe = json!({
        "scene": look, "duration": duration, "files": files, "music": music, "width": ctx.width, "height": ctx.height, "fps": ctx.fps,
        "draft": ctx.draft, "brand": ctx.brand, "filmLook": film_look(scene, ctx), "filmEffects": film_effects(scene, ctx), "CACHE_VERSION": CACHE_VERSION,
    });
    // Render options that 3.1 did not have go in only when used, so a 3.1 movie keeps 3.1's cached files.
    if ctx.resized {
        recipe["unit"] = json!(ctx.unit);
    }
    // The same for footage held at its `to` (joEdit 3.2 played on past it).
    if scene.video.is_some() && footage_read(scene, duration) < duration * scene.speed.unwrap_or(1.0) {
        recipe["reads"] = json!(footage_read(scene, duration));
    }
    Ok(fingerprint(json_text(&recipe)))
}

// Scenes whose picture is made on the GPU (parallax) render on the thread that owns it (OpenGL lives on one thread).
fn made_on_gpu(scene: &Scene) -> bool {
    scene.motion.as_deref().is_some_and(|m| m.starts_with("parallax"))
}

// The movie draws on the GPU somewhere: fx, a parallax picture or a GPU transition.
fn movie_uses_gpu(movie: &Movie) -> bool {
    movie.fx.is_some()
        || movie.scenes.iter().any(|scene| scene.fx.is_some() || made_on_gpu(scene) || transition_of(scene).is_some_and(|t| is_gpu_transition(&t.kind)))
}

// Work for the GPU thread, sent by the threads that render scenes.
type GpuWork<'a> = Box<dyn FnOnce() + Send + 'a>;

// A way to run work on the thread that owns the GPU (and wait for its answer).
struct Gpu<'a> {
    jobs: mpsc::Sender<GpuWork<'a>>,
}

impl<'a> Gpu<'a> {
    fn run(&self, work: impl FnOnce() -> Result<()> + Send + 'a) -> Result<()> {
        let (done, answer) = mpsc::channel();
        let job: GpuWork<'a> = Box::new(move || {
            let _ = done.send(work());
        });
        self.jobs.send(job).map_err(|_| anyhow!("The GPU thread stopped."))?;
        answer.recv().map_err(|_| anyhow!("The GPU thread stopped."))?
    }
}

// Where a scene's picture and sound come from: ffmpeg's inputs and filter graphs (picture in [v], sound in [a]).
struct SceneSource {
    source: Source,
    sound: String,
    made: Option<String>, // a working copy made by a generator (title, canvas, html, parallax)
}

// The scene's picture and sound, before text, look, layers and fx.
fn scene_source(scene: &Scene, n: usize, start: f64, duration: f64, ctx: &Ctx) -> Result<SceneSource> {
    let (width, height, fps) = (ctx.width, ctx.height, ctx.fps);
    let fit = fit_filter(ctx, "cover");
    let made_source = |made: String| SceneSource {
        source: Source { inputs: [strings!["-i", made.clone()], silence()].concat(), graphs: vec![format!("[0:v]{fit}[v]")], cwd: None },
        sound: format!("[1:a]{AUDIO_FORMAT}[a]"),
        made: Some(made),
    };
    if let Some(clip) = &scene.video {
        let clip = path_from(&ctx.base, clip);
        let has_audio = clip_info(&clip)?.has_audio && scene.volume != Some(0.0);
        let from = scene.from.unwrap_or(0.0);
        let speed = scene.speed.unwrap_or(1.0);
        let reads = footage_read(scene, duration);
        let mut inputs = strings!["-ss", num(from), "-t", num(round_to(reads, 4)), "-i", clip];
        if !has_audio {
            inputs.extend(silence());
        }
        // Follow the subject: crop to the movie's shape along its (cached) path, before the speed change.
        let mut follow = String::new();
        let mut cwd = None; // ffmpeg runs here when a filter reads a file by name (reframe follow)
        if scene.reframe.as_deref() == Some("follow") {
            let folder = ctx.temp_file(&format!("follow-{n}"));
            fs::create_dir_all(&folder)?;
            let options = video::FollowOptions { from, to: from + reads, ..Default::default() };
            follow = format!("{},", video::follow_filter(&clip, &format!("{width}:{height}"), &folder, &options)?.filter);
            cwd = Some(folder);
        }
        let retime = if speed != 1.0 { format!("setpts=PTS/{},", num(speed)) } else { String::new() };
        // tpad holds the last frame if the clip is shorter than the scene.
        let fit = fit_filter(ctx, scene.fit.as_deref().unwrap_or("cover"));
        let graph = format!("[0:v]{}{follow}{retime}{fit},tpad=stop_mode=clone:stop_duration={}[v]", sdr_filter(&clip), num(duration));
        let sound = if has_audio {
            format!("[0:a]{}{AUDIO_FORMAT},volume={},apad[a]", tempo_filter(speed), num(scene.volume.unwrap_or(1.0)))
        } else {
            format!("[1:a]{AUDIO_FORMAT}[a]")
        };
        return Ok(SceneSource { source: Source { inputs, graphs: vec![graph], cwd }, sound, made: None });
    }
    let made = ctx.temp_file(&format!("scene-{n}.mkv")); // a working copy (see encoder)
    if let (Some(image), Some(motion)) = (&scene.image, scene.motion.as_deref().filter(|m| m.starts_with("parallax"))) {
        // "parallax" is a slow push in; "parallax-orbit", "parallax-pan-left", ... pick another 3D camera move.
        let motion = if motion == "parallax" { "dolly" } else { &motion["parallax-".len()..] };
        let options = picture::ParallaxOptions {
            duration: Some(duration),
            motion: Some(motion.to_string()),
            width: Some(f64::from(width)),
            height: Some(f64::from(height)),
            fps: Some(fps),
            ..Default::default()
        };
        picture::parallax(&path_from(&ctx.base, image), &made, &options)?;
        return Ok(made_source(made));
    }
    if let Some(image) = &scene.image {
        let options = picture::AnimateOptions {
            duration: Some(duration),
            motion: Some(scene.motion.clone().unwrap_or_else(|| "zoom-in".into())),
            width: Some(f64::from(width)),
            height: Some(f64::from(height)),
            fps: Some(fps),
            amount: None,
        };
        // picture animate makes the camera move as the working copy (it is fast and final: a plain scene copies it).
        picture::animate(&path_from(&ctx.base, image), &made, &options)?;
        return Ok(made_source(made));
    }
    if let Some(title) = &scene.title {
        graphics::title_with(&made, &template_options(title, &scene.subtitle, duration, false, ctx), &layout_at(&scene.layout, ctx))?;
        return Ok(made_source(made));
    }
    if let Some(html) = &scene.html {
        let options = graphics::RenderOptions { width: Some(width), height: Some(height), fps: Some(fps), duration, data: scene.data.clone(), ..Default::default() };
        graphics::render(&path_from(&ctx.base, html), &made, &options)?;
        return Ok(made_source(made));
    }
    if let Some(script) = &scene.canvas {
        let script = path_from(&ctx.base, script);
        // A module that reacts to sound hears the movie's music from the moment this scene starts.
        let audio = match &ctx.music {
            Some(music) if listens(&script) => {
                let part = ctx.temp_file(&format!("music-{n}.wav"));
                let music = path_from(&ctx.base, music);
                ffmpeg(&strings!["-ss", num(round_to(start, 4)), "-i", music, "-af", format!("{AUDIO_FORMAT},apad"), "-t", num(duration), part])?;
                Some(part)
            }
            _ => None,
        };
        let options = graphics::CanvasOptions { width, height, fps, duration, data: scene.data.clone(), brand: Some(ctx.brand.clone()), audio, ..Default::default() };
        graphics::canvas(&script, &made, &options)?;
        return Ok(made_source(made));
    }
    let color = ffmpeg_color(scene.color.as_deref().unwrap_or("black"))?;
    let inputs = [strings!["-f", "lavfi", "-i", format!("color=c={color}:s={width}x{height}:r={}:d={}", num(fps), num(duration))], silence()].concat();
    // ffmpeg's color source draws BT.601 YUV. Left to the automatic conversion to BT.709, a brand color came out
    // up to 5/255 darker on Linux and Windows (x86) and 2/255 on macOS; this explicit one is exact on all of them.
    let exact = "scale=out_color_matrix=bt709:out_range=tv:flags=accurate_rnd+full_chroma_int";
    Ok(SceneSource { source: Source { inputs, graphs: vec![format!("[0:v]{exact},{fit}[v]")], cwd: None }, sound: format!("[1:a]{AUDIO_FORMAT}[a]"), made: None })
}

// A title or lower third at this render's size, in the brand's colors and fonts.
fn template_options(text: &str, subtitle: &Option<String>, duration: f64, transparent: bool, ctx: &Ctx) -> graphics::TemplateOptions {
    let (width, height, fps) = (Some(ctx.width), Some(ctx.height), Some(ctx.fps));
    graphics::TemplateOptions { text: text.to_string(), subtitle: subtitle.clone(), duration: Some(duration), width, height, fps, transparent, brand: Some(ctx.brand.clone()) }
}

// A title or lower third's layout at this render's size (its "size" is pixels at the movie's full size).
fn layout_at(layout: &Option<TemplateLayout>, ctx: &Ctx) -> TemplateLayout {
    let layout = layout.clone().unwrap_or_default();
    TemplateLayout { size: layout.size.map(|size| size * ctx.unit), ..layout }
}

// A generator's working copy that can go into the cache as it is (only silence added): H.264 4:2:0 at the movie's size.
fn ready_as_made(made: &str, ctx: &Ctx) -> bool {
    probe(made).is_ok_and(|probed| {
        probed.video().is_some_and(|v| v.codec_name == "h264" && v.pix_fmt.as_deref() == Some("yuv420p") && (v.width, v.height) == (ctx.width, ctx.height))
    })
}

// Render one scene into a segment: exact size, frame rate, length and stereo sound. Answers (file, cached).
// Each scene is encoded once: generated pictures (title, canvas, html, parallax) are a working copy that only gets
// silence added; color and picture scenes, text, looks, layers and fx all run in one pass.
fn render_scene<'a>(scene: &Scene, n: usize, start: f64, duration: f64, ctx: &'a Ctx, gpu: Option<&Gpu<'a>>) -> Result<(String, bool)> {
    let output = ctx.cache_file(&format!("scene-{}.mkv", scene_key(scene, start, duration, ctx)?));
    if Path::new(&output).exists() {
        return Ok((output, true));
    }
    let SceneSource { source, sound, made } = scene_source(scene, n, start, duration, ctx)?;
    let Source { inputs, graphs, cwd } = source;
    let (mut inputs, mut graphs) = (inputs, ending_with(&graphs, HOLD, "v"));

    // Text on top (rendered as see-through video, shown from `at` seconds into the scene). Each step is a filter
    // graph of its own, so ffmpeg runs them at the same time on their own threads.
    let mut label = "v".to_string();
    let graded = film_look(scene, ctx);
    let effects = film_effects(scene, ctx);
    if scene.text.is_some() || scene.look.is_some() || graded.is_some() || effects.is_some() {
        let last = graphs.pop().unwrap_or_default();
        graphs.push(format!("{}[base]", last.strip_suffix("[v]").context("A scene graph must end in [v].")?));
        label = "base".into();
    }
    // The film's look, under the text.
    if let Some((look, strength)) = graded {
        graphs.push(video::grade_graph(look, *strength, &label, "film", "_film")?);
        label = "film".into();
    }
    // The film's effects (vignette, grain ...), also under the text.
    if let Some(effects) = effects {
        graphs.push(video::effects_graph(effects, &label, "filmfx", "_filmfx")?);
        label = "filmfx".into();
    }
    for (k, overlay) in scene.text.iter().flatten().enumerate() {
        let file = ctx.temp_file(&format!("text-{n}-{k}.mov"));
        let options = template_options(&overlay.text, &overlay.subtitle, overlay.duration.unwrap_or(DEFAULT_DURATION), true, ctx);
        let layout = layout_at(&overlay.layout, ctx);
        if overlay.style.as_deref() == Some("title") {
            graphics::title_with(&file, &options, &layout)?;
        } else {
            graphics::lower_third_with(&file, &options, &layout)?;
        }
        let index = inputs.iter().filter(|arg| *arg == "-i").count();
        inputs.extend(strings!["-itsoffset", num(overlay.at.unwrap_or(0.0)), "-i", file]);
        graphs.push(format!("[{label}][{index}:v]overlay=0:0:eof_action=pass[t{k}]"));
        label = format!("t{k}");
    }
    // The scene's own color grade.
    if let Some(look) = &scene.look {
        graphs.push(video::grade_graph(look, 1.0, &label, "graded", "_look")?);
        label = "graded".into();
    }
    if label != "v" {
        graphs.push(format!("[{label}]null[v]"));
    }
    let picture = Source { inputs, graphs, cwd };

    // Encode to a temporary name first, so a failed or interrupted render never leaves a broken file in the cache.
    let partial = ctx.temp_file(&format!("partial-{n}.mkv"));
    let layers = scene.layers.clone().unwrap_or_default();
    if layers.is_empty() && scene.fx.is_none() {
        let plain = scene.text.is_none() && scene.look.is_none() && graded.is_none() && effects.is_none();
        match made.filter(|made| plain && ready_as_made(made, ctx)) {
            // A generator's picture is already final: add the silence, copying the picture as it is.
            Some(made) => {
                let mut args = [strings!["-i", made], silence()].concat();
                args.extend(strings!["-map", "0:v", "-map", "1:a", "-c:v", "copy", "-c:a", "pcm_s16le", "-t", num(duration), partial]);
                ffmpeg(&args)?;
            }
            None => {
                let mut args = picture.inputs.clone();
                args.extend(graph_args(&picture.graphs));
                args.extend(strings!["-filter_complex", sound, "-map", "[v]", "-map", "[a]"]);
                args.extend(encoder(ctx, false));
                args.extend(strings!["-c:a", "pcm_s16le", "-r", num(ctx.fps), "-t", num(duration), partial.clone()]);
                ffmpeg_in(&args, picture.cwd.as_deref())?;
            }
        }
    } else {
        // Layers (Skia) and GPU effects are drawn on every frame as it comes out of the scene's graph: one encode.
        let sound_file = ctx.temp_file(&format!("sound-{n}.wav"));
        let mut args = picture.inputs.clone();
        args.extend(strings!["-filter_complex", sound, "-map", "[a]", "-c:a", "pcm_s16le", "-t", num(duration), sound_file.clone()]);
        ffmpeg_in(&args, picture.cwd.as_deref())?;
        let clip = scene.video.as_ref().map(|_| ClipPlace { from: scene.from.unwrap_or(0.0), speed: scene.speed.unwrap_or(1.0), fit: scene.fit.clone() });
        let effects = fx_of(&scene.fx);
        let work = {
            let partial = partial.clone();
            move || frame_pass(&picture, &partial, Some(&sound_file), duration, ctx, &layers, effects.as_ref(), clip.as_ref(), false)
        };
        match gpu.filter(|_| scene.fx.is_some()) {
            Some(gpu) => gpu.run(work)?,
            None => work()?,
        }
    }
    move_file(&partial, &output)?;
    Ok((output, false))
}

// ---------- Frames through ffmpeg, on threads of their own ----------

// Where frames come from: ffmpeg's inputs and filter graphs, the last one ending the picture in [v]. Each graph
// runs on its own thread in ffmpeg, so a chain of steps (scenes, look, effects, captions) works at the same time,
// about 1.7x as fast as one graph. cwd: where ffmpeg runs (a filter that reads a file by name).
#[derive(Debug, Clone)]
struct Source {
    inputs: Vec<String>,
    graphs: Vec<String>,
    cwd: Option<String>,
}

fn graph_args(graphs: &[String]) -> Vec<String> {
    graphs.iter().flat_map(|graph| strings!["-filter_complex", graph]).collect()
}

// The graphs with `filters` added at the end of the picture ([v]), which then ends in [label]. (Added inside the
// last graph: a filter like tpad in a graph of its own does not see where the picture ends.)
fn ending_with(graphs: &[String], filters: &str, label: &str) -> Vec<String> {
    let mut graphs = graphs.to_vec();
    if let Some(last) = graphs.last_mut() {
        *last = format!("{},{filters}[{label}]", last.strip_suffix("[v]").unwrap_or(last));
    }
    graphs
}

// A picture that ends a frame early (ffmpeg's fps filter can drop the last one) holds its last frame instead.
const HOLD: &str = "tpad=stop_mode=clone:stop_duration=1";

fn frame_count(length: f64, fps: f64) -> usize {
    js_round(length * fps).max(1.0) as usize
}

// A running ffmpeg with a pipe for frames, and its messages (in a file, not a pipe, so nothing ever waits for it
// to be closed). Both ends know how many frames there are, so neither waits for a pipe to close either.
struct Running {
    child: Child,
    messages: Messages,
}

impl Running {
    // Start ffmpeg; feed: frames go into it (else they come out of it).
    fn start(args: &[String], cwd: Option<&str>, feed: bool) -> Result<Running> {
        let (messages, stderr) = Messages::new()?;
        let mut command = std::process::Command::new(FFMPEG.as_str());
        command.args(reading_alpha(args)).stderr(stderr);
        if feed {
            command.stdin(Stdio::piped()).stdout(Stdio::null());
        } else {
            command.stdin(Stdio::null()).stdout(Stdio::piped());
        }
        if let Some(cwd) = cwd {
            command.current_dir(cwd);
        }
        // Started with shared's spawn_safely (one at a time), so no other program inherits this pipe and keeps it open.
        let child = spawn_safely(&mut command).with_context(|| format!("Could not start ffmpeg. Run: {CLI} doctor"))?;
        Ok(Running { child, messages })
    }

    // Wait for ffmpeg to end; its messages say what went wrong.
    fn finish(mut self) -> Result<()> {
        if !self.child.wait()?.success() {
            bail!("ffmpeg failed: {}", self.messages.read().trim());
        }
        Ok(())
    }

    // Stop ffmpeg (the frames are no longer wanted).
    fn stop(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

// Read `count` frames of a source as RGBA and send them on. Buffers that come back through `spare` are filled
// again (no new memory per frame). A source that ends early holds its last frame. A failure is sent as the last item.
fn read_source(source: &Source, size: (u32, u32), count: usize, frames: mpsc::SyncSender<Result<Vec<u8>>>, spare: mpsc::Receiver<Vec<u8>>) {
    let bytes = size.0 as usize * size.1 as usize * 4;
    let mut args = strings!["-hide_banner", "-loglevel", "error"];
    args.extend(source.inputs.iter().cloned());
    args.extend(graph_args(&ending_with(&source.graphs, &format!("{HOLD},format=rgba"), "px")));
    args.extend(strings!["-map", "[px]", "-frames:v", count, "-f", "rawvideo", "-"]);
    let result = (|| -> Result<()> {
        let mut running = Running::start(&args, source.cwd.as_deref(), false)?;
        let mut stdout = running.child.stdout.take().context("ffmpeg gave no frames")?;
        for _ in 0..count {
            let mut buffer = spare.try_recv().unwrap_or_else(|_| vec![0u8; bytes]);
            match stdout.read_exact(&mut buffer) {
                Ok(()) => {
                    if frames.send(Ok(buffer)).is_err() {
                        running.stop(); // nobody wants more frames
                        return Ok(());
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => break,
                Err(error) => {
                    running.stop();
                    return Err(error.into());
                }
            }
        }
        running.finish()
    })();
    if let Err(error) = result {
        let _ = frames.send(Err(error));
    }
}

// Encode `count` RGBA frames as they arrive; each buffer goes back through `spare` once written.
// failed: the frames stopped coming because drawing them failed (the half-made file is not wanted).
fn write_frames(args: &[String], count: usize, frames: mpsc::Receiver<Vec<u8>>, spare: mpsc::Sender<Vec<u8>>, failed: &AtomicBool) -> Result<()> {
    let mut running = Running::start(args, None, true)?;
    let mut stdin = running.child.stdin.take().context("ffmpeg takes no frames")?;
    let mut written = 0;
    let mut stopped = false;
    for buffer in frames.iter() {
        if stdin.write_all(&buffer).is_err() {
            stopped = true; // the encoder stopped: its messages say why
            break;
        }
        written += 1;
        let _ = spare.send(buffer);
    }
    drop(stdin);
    if written < count && !stopped && failed.load(Ordering::Relaxed) {
        running.stop();
        bail!("The video stopped after {written} of {count} frames.");
    }
    running.finish()
}

// ffmpeg's arguments to encode `length` seconds of RGBA frames (from its input pipe) at this render's size, with
// a sound file or none.
fn writer_args(output: &str, ctx: &Ctx, sound: Option<&str>, length: f64, last: bool) -> Vec<String> {
    let mut rest = match sound {
        Some(sound) => strings!["-i", sound, "-map", "0:v", "-map", "1:a:0", "-c:a", "pcm_s16le"],
        None => strings!["-an"],
    };
    rest.extend(encoder(ctx, last));
    rest.extend(strings!["-frames:v", frame_count(length, ctx.fps), output]);
    let mut args = strings!["-hide_banner", "-loglevel", "error", "-y", "-f", "rawvideo", "-pix_fmt", "rgba"];
    args.extend(strings!["-s", format!("{}x{}", ctx.width, ctx.height), "-r", num(ctx.fps), "-i", "-"]);
    args.extend(bt709(&rest));
    args
}

// Run `length` seconds of frames from `source` through `work` (on this thread, which may own the GPU) into an
// encoder. Decoding, drawing and encoding overlap: ffmpeg reads and writes on threads of their own, a few frames apart.
fn pipe_frames(source: &Source, writer: &[String], length: f64, ctx: &Ctx, mut work: impl FnMut(Vec<u8>, f64) -> Result<Vec<u8>>) -> Result<()> {
    let size = (ctx.width, ctx.height);
    let count = frame_count(length, ctx.fps);
    let (frames_in, frames) = mpsc::sync_channel::<Result<Vec<u8>>>(3);
    let (done, to_encode) = mpsc::sync_channel::<Vec<u8>>(3);
    let (spare_out, spare) = mpsc::channel::<Vec<u8>>();
    let failed = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let reader = scope.spawn(move || read_source(source, size, count, frames_in, spare));
        let failed = &failed;
        let encoder = scope.spawn(move || write_frames(writer, count, to_encode, spare_out, failed));
        let drawn = (|| -> Result<()> {
            for (index, frame) in frames.iter().enumerate() {
                let pixels = work(frame?, index as f64 / ctx.fps)?;
                if done.send(pixels).is_err() {
                    break; // the encoder stopped: its error says why
                }
            }
            Ok(())
        })();
        failed.store(drawn.is_err(), Ordering::Relaxed);
        drop(done);
        drop(frames);
        let written = encoder.join().unwrap_or_else(|_| Err(anyhow!("The encoder thread failed.")));
        let _ = reader.join();
        drawn.and(written)
    })
}


// ---------- Layers and GPU effects ----------

// Where a scene's clip starts, how fast it plays and how it fits the frame, so tracked layers line up with it.
struct ClipPlace {
    from: f64,
    speed: f64, // the scene's speed: a second of the scene shows `speed` seconds of the clip
    fit: Option<String>,
}

// A track.json from `look track`: boxes in the clip's own pixels.
#[derive(Deserialize)]
struct TrackFile {
    width: f64,
    height: f64,
    #[serde(default)]
    points: Vec<TrackPoint>,
}

// Where a tracked thing is at `time` seconds of its clip, in this render's pixels.
// The track was made on the clip itself, so its box is scaled the way the scene fits the clip into the frame.
fn tracked_box(track: &TrackFile, time: f64, ctx: &Ctx, fit: Option<&str>) -> TrackPoint {
    let points = &track.points;
    // The last point at or before `time` (points are in time order), then a straight line to the next one.
    let after = points.partition_point(|p| p.time <= time);
    let point = match (after.checked_sub(1).map(|k| points[k]), points.get(after)) {
        (None, _) => points[0],
        (Some(a), Some(b)) if time > a.time => {
            let f = (time - a.time) / (b.time - a.time).max(1e-9);
            let mix = |p: f64, q: f64| p + (q - p) * f;
            TrackPoint { time, x: mix(a.x, b.x), y: mix(a.y, b.y), width: mix(a.width, b.width), height: mix(a.height, b.height) }
        }
        (Some(a), _) => a,
    };
    let (w, h) = (f64::from(ctx.width), f64::from(ctx.height));
    let (sx, sy) = (w / track.width, h / track.height);
    let s = if fit == Some("contain") { sx.min(sy) } else { sx.max(sy) };
    let left = (w - track.width * s) / 2.0;
    let top = (h - track.height * s) / 2.0;
    TrackPoint { time, x: left + point.x * s, y: top + point.y * s, width: point.width * s, height: point.height * s }
}

// What a layer shows.
enum Content {
    Picture(skia_safe::Image),
    // A video: its frames (decoded ahead on their own thread), the frame shown now and how many have been shown.
    Video { frames: FramesAhead, frame: Option<skia_safe::Image>, shown: i64 },
    // Text, laid out once and recorded (drawing it again only replays the recording).
    Words(skia_safe::Picture),
}

// A layer ready to draw: its picture loaded, video opened or text laid out.
struct Drawer {
    layer: Layer,
    content: Content,
    natural: (f64, f64), // the content's own width and height
    start: f64,
    length: f64,
    track: Option<TrackFile>,
}

// Get a layer ready to draw. scene_length: how long the scene (or film) is.
fn prepare_layer(layer: &Layer, scene_length: f64, ctx: &Ctx) -> Result<Drawer> {
    let (w, unit) = (f64::from(ctx.width), ctx.unit);
    let start = layer.at.unwrap_or(0.0);
    let length = layer.duration.unwrap_or(scene_length - start);
    let track = match &layer.track {
        Some(path) => {
            let mut track: TrackFile = read_json_as(&path_from(&ctx.base, path))?;
            if track.points.is_empty() {
                bail!("{path} has no points. Make it with: {CLI} look track <video> {path}");
            }
            track.points.sort_by(|a, b| a.time.total_cmp(&b.time));
            Some(track)
        }
        None => None,
    };
    let (content, natural) = if let Some(image) = &layer.image {
        let picture = load_image(&path_from(&ctx.base, image))?;
        let natural = (f64::from(picture.width()), f64::from(picture.height()));
        (Content::Picture(picture), natural)
    } else if let Some(clip) = &layer.video {
        let file = path_from(&ctx.base, clip);
        let details = clip_info(&file)?;
        let frame_width = (js_round(layer.width.unwrap_or(0.3) * w / 2.0) * 2.0).max(2.0);
        let frame_height = (js_round(frame_width * f64::from(details.height) / f64::from(details.width) / 2.0) * 2.0).max(2.0);
        let options = FrameOptions {
            fps: Some(ctx.fps),
            start: Some(layer.from.unwrap_or(0.0)),
            width: Some(frame_width as u32),
            height: Some(frame_height as u32),
            ..Default::default()
        };
        (Content::Video { frames: read_frames(&file, &options)?.ahead(3), frame: None, shown: -1 }, (frame_width, frame_height))
    } else {
        let mut style = layer.style.clone().unwrap_or_default();
        style.font = style.font.or_else(|| Some(ctx.brand.fonts.heading.clone()));
        style.weight = style.weight.or(Some(Weight::Number(800.0)));
        style.color = style.color.or_else(|| Some("#FFFFFF".into()));
        style.shadow = Some(style.shadow.unwrap_or(12.0) * unit);
        style.size = Some(style.size.unwrap_or(72.0) * unit);
        style.align = Some("center".into());
        for value in [&mut style.max_width, &mut style.stroke_width, &mut style.padding, &mut style.letter_spacing] {
            *value = value.map(|v| v * unit);
        }
        let text = layer.text.clone().unwrap_or_default();
        let measured = measure_text(&text, &style);
        // Room around the text for its shadow and outline.
        let margin = style.size.unwrap_or(72.0) + style.shadow.unwrap_or(0.0) * 3.0 + style.stroke_width.unwrap_or(0.0) * 2.0;
        let bounds = Rect::from_xywh(
            (-measured.width / 2.0 - margin) as f32,
            (-measured.height / 2.0 - margin) as f32,
            (measured.width + 2.0 * margin) as f32,
            (measured.height + 2.0 * margin) as f32,
        );
        let mut recorder = skia_safe::PictureRecorder::new();
        draw_text(recorder.begin_recording(bounds, false), &text, 0.0, -measured.height / 2.0, &style)?;
        let recording = recorder.finish_recording_as_picture(Some(&bounds)).context("Could not lay out a text layer.")?;
        (Content::Words(recording), (measured.width, measured.height))
    };
    Ok(Drawer { layer: layer.clone(), content, natural, start, length, track })
}

impl Drawer {
    // The layer is on screen at `scene_time` seconds into the scene (or film).
    fn shows(&self, scene_time: f64) -> bool {
        let t = scene_time - self.start;
        t >= 0.0 && t < self.length
    }

    // Draw the layer at `scene_time` seconds into the scene (or film).
    fn draw(&mut self, canvas: &skia_safe::Canvas, scene_time: f64, ctx: &Ctx, clip: Option<&ClipPlace>) -> Result<()> {
        if !self.shows(scene_time) {
            return Ok(());
        }
        let layer = &self.layer;
        let t = scene_time - self.start;
        let (big_w, big_h) = (f64::from(ctx.width), f64::from(ctx.height));
        let keys = &layer.keys;
        // Size: pictures and videos by width (a fraction of the frame), text by its own size.
        let scale = value_at(keys, "scale", t, layer.scale.unwrap_or(1.0));
        let width = if layer.text.is_some() { self.natural.0 * scale } else { value_at(keys, "width", t, layer.width.unwrap_or(0.3)) * big_w * scale };
        let height = width * self.natural.1 / self.natural.0.max(1e-9);
        // Position: the centre, as fractions of the frame; or offsets from a tracked thing.
        let centre = if self.track.is_some() { 0.0 } else { 0.5 };
        let mut x = value_at(keys, "x", t, layer.x.unwrap_or(centre)) * big_w;
        let mut y = value_at(keys, "y", t, layer.y.unwrap_or(centre)) * big_h;
        if let Some(track) = &self.track {
            let found = tracked_box(track, clip.map_or(scene_time, |c| c.from + scene_time * c.speed), ctx, clip.and_then(|c| c.fit.as_deref()));
            x += found.x + found.width / 2.0;
            y += match layer.anchor.as_deref().unwrap_or("top") {
                "top" => found.y - height / 2.0 - big_h * 0.02,
                "bottom" => found.y + found.height + height / 2.0 + big_h * 0.02,
                _ => found.y + found.height / 2.0,
            };
        }
        let mut opacity = value_at(keys, "opacity", t, layer.opacity.unwrap_or(1.0));
        if let Some(fade_in) = layer.fade_in.filter(|f| *f != 0.0) {
            opacity *= (t / fade_in).min(1.0);
        }
        if let Some(fade_out) = layer.fade_out.filter(|f| *f != 0.0) {
            opacity *= ((self.length - t) / fade_out).min(1.0);
        }
        // A video layer moves on even while it is see-through, so it stays in time.
        if let Content::Video { frames, frame, shown } = &mut self.content {
            let wanted = (t * ctx.fps + 1e-6).floor() as i64;
            while *shown < wanted {
                let Some(next) = frames.next().transpose()? else { break };
                let info = skia_safe::ImageInfo::new((next.width as i32, next.height as i32), ColorType::RGBA8888, AlphaType::Unpremul, None);
                *frame = skia_safe::images::raster_from_data(&info, skia_safe::Data::new_copy(&next.pixels), next.width as usize * 4);
                frames.recycle(next.pixels);
                *shown += 1;
            }
        }
        if opacity <= 0.0 {
            return Ok(());
        }
        let mut paint = Paint::default();
        paint.set_anti_alias(true);
        paint.set_alpha_f(opacity.min(1.0) as f32);
        paint.set_blend_mode(blend(layer.blend.as_deref().unwrap_or("normal")).unwrap_or(BlendMode::SrcOver));
        canvas.save();
        canvas.translate((x as f32, y as f32));
        canvas.rotate(value_at(keys, "rotate", t, layer.rotate.unwrap_or(0.0)) as f32, None);
        let place = Rect::from_xywh((-width / 2.0) as f32, (-height / 2.0) as f32, width as f32, height as f32);
        if let Some(c) = layer.crop.filter(|c| *c != Crop::default()) {
            let (w, h) = (place.width(), place.height());
            let shown = Rect::new(place.left + w * c.left as f32, place.top + h * c.top as f32, place.right - w * c.right as f32, place.bottom - h * c.bottom as f32);
            canvas.clip_rect(shown, None, true);
        }
        let smooth = SamplingOptions::new(FilterMode::Linear, MipmapMode::None);
        match &self.content {
            Content::Picture(picture) | Content::Video { frame: Some(picture), .. } => {
                canvas.draw_image_rect_with_sampling_options(picture, None, place, smooth, &paint);
            }
            Content::Video { frame: None, .. } => {}
            Content::Words(recording) => {
                // The text is see-through and blended as a whole (Skia draws the recording into a layer its size).
                let factor = (width / self.natural.0.max(1e-9)) as f32;
                let matrix = skia_safe::Matrix::scale((factor, factor));
                canvas.draw_picture(recording, Some(&matrix), Some(&paint));
            }
        }
        canvas.restore();
        Ok(())
    }
}

// Draw the layers that are on screen straight into a video frame (shared's draw_on_frame: no copies of an opaque frame).
fn draw_layers(pixels: &mut [u8], drawers: &mut [Drawer], time: f64, ctx: &Ctx, clip: Option<&ClipPlace>) -> Result<()> {
    let mut drawn = Ok(());
    draw_on_frame(pixels, ctx.width, ctx.height, |canvas| {
        drawn = drawers.iter_mut().try_for_each(|drawer| drawer.draw(canvas, time, ctx, clip));
    })?;
    drawn
}

// Draw layers and run GPU effects on every frame of a source, then encode it with `sound` (a sound file, or none).
// last: the finished picture (final quality); else a working copy. clip: the scene's video (start and fit), so
// tracked layers line up with it.
#[allow(clippy::too_many_arguments)]
fn frame_pass(
    source: &Source,
    output: &str,
    sound: Option<&str>,
    length: f64,
    ctx: &Ctx,
    layers: &[Layer],
    effects: Option<&Fx>,
    clip: Option<&ClipPlace>,
    last: bool,
) -> Result<()> {
    let (width, height) = (ctx.width, ctx.height);
    let mut drawers = layers.iter().map(|layer| prepare_layer(layer, length, ctx)).collect::<Result<Vec<_>>>()?;
    let steps = match effects {
        Some(effects) => {
            let lut = effects.lut.as_ref().map(|lut| path_from(&ctx.base, lut));
            fx::prepare_effects(&fx_names(effects, &ctx.base), &fx_settings(effects, ctx)?, lut.as_deref())?
        }
        None => Vec::new(),
    };
    let writer = writer_args(output, ctx, sound, length, last);
    pipe_frames(source, &writer, length, ctx, |mut pixels, time| {
        // Video layers step along with every frame, so they are drawn (or stepped) whenever any layer is on.
        if drawers.iter().any(|drawer| drawer.shows(time)) {
            draw_layers(&mut pixels, &mut drawers, time, ctx, clip)?;
        }
        if let Some(effects) = effects.filter(|_| !steps.is_empty()) {
            let amount = value_at(&effects.keys, "amount", time, effects.amount.unwrap_or(1.0));
            let moment = fx::Moment { time, progress: (time / length).min(1.0), amount: Some(amount) };
            pixels = fx::effect_frame(pixels, width, height, &steps, moment)?;
        }
        Ok(pixels)
    })
}

// ---------- Joining, sound and finishing ----------

// The scenes joined, as ffmpeg filter graphs over the scene files: the picture ends in [joined], the sound in [sound].
struct Joined {
    inputs: Vec<String>,
    picture: Vec<String>, // filter graphs
    sound: String,
}

// When each scene starts in the film (transitions overlap the scene before).
fn scene_starts(movie: &Movie, lengths: &[f64]) -> Vec<f64> {
    let mut starts = Vec::with_capacity(lengths.len());
    let mut at = 0.0;
    for (n, length) in lengths.iter().enumerate() {
        if n > 0 {
            at -= transition_of(&movie.scenes[n]).map_or(0.0, |t| t.duration);
        }
        starts.push(at);
        at += length;
    }
    starts
}

// A GPU transition's overlap clip: the end of one scene blending into the start of the next, cached like scenes. Both scenes are read on threads of their own while the GPU blends.
fn overlap_clip(n: usize, files: &[String], lengths: &[f64], cut: &Cut, ctx: &Ctx) -> Result<String> {
    let duration = cut.duration; // whole frames (transitions_on_frames)
    let head = lengths[n - 1] - duration;
    let name = |file: &String| Path::new(file).file_name().map(path_string).unwrap_or_default();
    let recipe = json!({
        "from": name(&files[n - 1]), "to": name(&files[n]), "head": head, "duration": duration, "cut": cut,
        "width": ctx.width, "height": ctx.height, "fps": ctx.fps, "draft": ctx.draft, "CACHE_VERSION": CACHE_VERSION,
    });
    let output = ctx.cache_file(&format!("overlap-{}.mkv", fingerprint(json_text(&recipe))));
    if Path::new(&output).exists() {
        return Ok(output);
    }
    let side = |file: &str, start: f64| Source {
        // Half a frame early: a scene's times are in whole milliseconds, so its frame can be a hair before `start`.
        inputs: strings!["-ss", num(round_to((start - 0.5 / ctx.fps).max(0.0), 4)), "-t", num(round_to(duration, 4)), "-i", file],
        graphs: vec!["[0:v]null[v]".into()],
        cwd: None,
    };
    let (first, second) = (side(&files[n - 1], head), side(&files[n], 0.0));
    let shader = fx::prepare_transition(&cut.kind, &fx::parse_set(cut.set.as_deref().unwrap_or(""))?)?;
    let partial = ctx.temp_file(&format!("overlap-{n}.mkv"));
    let writer = writer_args(&partial, ctx, None, duration, false);
    let count = frame_count(duration, ctx.fps);
    let size = (ctx.width, ctx.height);
    // The second scene's frames come in on their own thread; the first scene's frames drive the pipe.
    let (later_in, later) = mpsc::sync_channel::<Result<Vec<u8>>>(3);
    let (_, spare) = mpsc::channel::<Vec<u8>>();
    std::thread::scope(|scope| {
        let reader = scope.spawn(move || read_source(&second, size, count, later_in, spare));
        let mut held: (Option<Vec<u8>>, Option<Vec<u8>>) = (None, None);
        let mut index = 0;
        let result = pipe_frames(&first, &writer, duration, ctx, |from, _| {
            if let Ok(to) = later.recv() {
                held.1 = Some(to?);
            }
            held.0 = Some(from);
            let progress = (index as f64 + 0.5) / count as f64;
            index += 1;
            let (Some(a), Some(b)) = (&held.0, &held.1) else { bail!("A transition has no frames to blend.") };
            fx::transition_frame(&shader, a, b, ctx.width, ctx.height, progress)
        });
        drop(later);
        let _ = reader.join();
        result
    })?;
    move_file(&partial, &output)?;
    Ok(output)
}

// The scenes joined, with transitions where asked. Nothing is encoded here; the finishing pass reads the picture
// graph directly, so the film is encoded once.
// ffmpeg's transitions (xfade) run inside the graph. GPU transitions (fx) are short cached overlap clips (the end of
// one scene blending into the start of the next), put between the trimmed scenes.
fn join_graph(movie: &Movie, files: &[String], lengths: &[f64], ctx: &Ctx) -> Result<Joined> {
    let transitions: Vec<Option<Cut>> = movie.scenes.iter().map(transition_of).collect();
    // The GPU overlap clips, added as extra inputs after the scenes.
    let mut inputs = files.to_vec();
    let mut overlaps: HashMap<usize, (usize, f64)> = HashMap::new(); // scene → (input, duration)
    for (n, transition) in transitions.iter().enumerate().skip(1) {
        let Some(t) = transition.as_ref().filter(|t| is_gpu_transition(&t.kind)) else { continue };
        let clip = overlap_clip(n, files, lengths, t, ctx)?;
        overlaps.insert(n, (inputs.len(), t.duration));
        inputs.push(clip);
    }
    // Give every clip the same time base and pixel shape, which xfade and concat need to work together. (In one
    // graph: clips in graphs of their own that concat takes one after the other can stall ffmpeg.)
    let mut picture: String = (0..inputs.len()).map(|n| format!("[{n}:v]settb=AVTB,setsar=1[j{n}];")).collect();
    let mut sound = String::new();
    let mut v = "[j0]".to_string();
    let mut a = "[0:a]".to_string();
    let mut length = lengths[0];
    for n in 1..files.len() {
        if let Some((input, d)) = overlaps.get(&n).copied() {
            // Everything so far minus its last moment, then the overlap clip, then this scene minus its first moment.
            // Cut between frames, never on one: which side a frame falls on would depend on rounding.
            let half = 0.5 / ctx.fps;
            picture += &format!("{v}trim=end={},setpts=PTS-STARTPTS[pre{n}];", num(round_to(length - d - half, 4)));
            picture += &format!("[j{n}]trim=start={},setpts=PTS-STARTPTS[post{n}];", num(round_to(d - half, 4)));
            picture += &format!("[pre{n}][j{input}][post{n}]concat=n=3:v=1:a=0[v{n}];");
            sound += &format!("{a}[{n}:a]acrossfade=d={}[a{n}];", num(round_to(d, 4)));
            length += lengths[n] - d;
        } else if let Some(t) = &transitions[n] {
            let offset = num(round_to(length - t.duration, 3));
            picture += &format!("{v}[j{n}]xfade=transition={}:duration={}:offset={offset}[v{n}];", t.kind, num(t.duration));
            sound += &format!("{a}[{n}:a]acrossfade=d={}[a{n}];", num(t.duration));
            length += lengths[n] - t.duration;
        } else {
            picture += &format!("{v}[j{n}]concat=n=2:v=1:a=0[v{n}];");
            sound += &format!("{a}[{n}:a]concat=n=2:v=0:a=1[a{n}];");
            length += lengths[n];
        }
        v = format!("[v{n}]");
        a = format!("[a{n}]");
    }
    Ok(Joined { inputs, picture: vec![format!("{picture}{v}null[joined]")], sound: format!("{sound}{a}anull[sound]") })
}

fn input_args(files: &[String]) -> Vec<String> {
    files.iter().flat_map(|file| strings!["-i", file]).collect()
}

// Audio tracks that can be speech (not music, ambience or an effect): captions listen to these and the scenes.
fn speech_tracks(movie: &Movie) -> Vec<Track> {
    movie.audio.iter().flatten().filter(|track| track.duck != Some(true) && !matches!(track.role.as_deref(), Some("effect" | "ambience"))).cloned().collect()
}

// Captions are on: true or settings (false is off).
fn captions_on(movie: &Movie) -> bool {
    matches!(movie.captions, Some(Captions::On(true)) | Some(Captions::Settings(_)))
}

// The caption settings (the default look for `captions: true`).
fn caption_settings(movie: &Movie) -> CaptionsSpec {
    match &movie.captions {
        Some(Captions::Settings(settings)) => settings.clone(),
        _ => CaptionsSpec::default(),
    }
}

// A fingerprint of everything that changes the film's picture (not its music, voice-over or sound effects),
// so a sound-only change reuses the finished picture.
fn picture_key(movie: &Movie, segments: &[String], lengths: &[f64], ctx: &Ctx) -> Result<String> {
    let stat = |path: &Option<String>| -> Result<Value> { Ok(path.as_deref().map(|p| file_stamp(&ctx.base, p)).transpose()?.map_or(Value::Null, Value::from)) };
    let fx_stamps = fx_of(&movie.fx).map(|f| fx_files(&f)).unwrap_or_default().into_iter().map(|p| stat(&Some(p))).collect::<Result<Vec<_>>>()?;
    let mut layer_files = Vec::new();
    for layer in movie.layers.iter().flatten() {
        layer_files.push(stat(&layer.image)?);
        layer_files.push(stat(&layer.video)?);
    }
    // Captions come from a transcript, the voice-over, or what is said in the scenes and speech tracks.
    let captions = if captions_on(movie) {
        let voiceover = match &movie.voiceover {
            Some(v) => {
                let mut recipe = v.recipe()?;
                recipe["at"] = json!(v.at);
                recipe
            }
            None => Value::Null,
        };
        let mut speech = Vec::new();
        for track in speech_tracks(movie) {
            let mut value = json!(track);
            value["file"] = stat(&Some(track.file.clone()))?;
            speech.push(value);
        }
        json!({
            "options": movie.captions,
            "transcript": stat(&caption_settings(movie).transcript)?,
            "voiceover": voiceover,
            "speech": speech,
        })
    } else {
        json!(movie.captions)
    };
    let scenes: Vec<String> = segments.iter().map(|file| Path::new(file).file_name().map(path_string).unwrap_or_default()).collect();
    let transitions: Vec<Option<Cut>> = movie.scenes.iter().map(transition_of).collect();
    let mut recipe = json!({
        "scenes": scenes, "lengths": lengths, "transitions": transitions,
        "look": movie.look, "lookStrength": movie.look_strength, "effects": movie.effects, "fx": movie.fx, "fxFiles": fx_stamps,
        "layers": movie.layers, "layerFiles": layer_files,
        "captions": captions, "width": ctx.width, "height": ctx.height, "fps": ctx.fps, "draft": ctx.draft, "brand": ctx.brand, "CACHE_VERSION": CACHE_VERSION,
    });
    // As in scene_key: only the render options that are used, so a 3.1 movie keeps its cached picture.
    if ctx.resized {
        recipe["unit"] = json!(ctx.unit);
    }
    if ctx.hevc {
        recipe["hevc"] = json!(true);
    }
    if let Some(quality) = ctx.quality {
        recipe["quality"] = json!(quality);
    }
    Ok(fingerprint(json_text(&recipe)))
}

// When a track (played once) ends in the film.
fn track_end(track: &Track, base: &str) -> Result<f64> {
    let to = match track.to {
        Some(to) => to,
        None => clip_info(&path_from(base, &track.file))?.duration,
    };
    Ok(track.at.unwrap_or(0.0) + to - track.from.unwrap_or(0.0))
}

fn track_clip(track: &Track, file: String, role: Option<&str>) -> Clip {
    Clip {
        file,
        at: track.at,
        from: track.from,
        to: track.to,
        volume: track.volume,
        fade_in: track.fade_in,
        fade_out: track.fade_out,
        repeat: track.repeat,
        pan: track.pan,
        reverb: track.reverb.clone(),
        role: role.map(str::to_string),
    }
}

// Caption words as they should be shown: in time order, inside the film, and none held on screen for more than
// 1.5 seconds (a transcriber can give a word a long end over music or silence).
fn tidy_words(mut words: Vec<CaptionWord>, length: f64) -> Vec<CaptionWord> {
    words.retain(|w| w.start < length && w.end > w.start - 1e-9);
    words.sort_by(|a, b| a.start.total_cmp(&b.start));
    let starts: Vec<f64> = words.iter().map(|w| w.start).skip(1).chain([f64::INFINITY]).collect();
    for (word, next) in words.iter_mut().zip(starts) {
        word.end = word.end.min(word.start + 1.5).min(next.max(word.start)).min(length);
    }
    words
}

// The words for the captions: from a transcript, from the voice-over's own word times, or by transcribing
// what is said in the film (the scenes' sound and speech tracks; not the music, which only confuses it).
// Transcriptions are cached by what was heard.
fn caption_words(movie: &Movie, scene_sound: &str, length: f64, spoken: Option<&Spoken>, ctx: &Ctx) -> Result<Vec<CaptionWord>> {
    let options = caption_settings(movie);
    let words_of = |file: &str| -> Result<Vec<CaptionWord>> {
        let words = read_json(file)?.get("words").cloned().unwrap_or(json!([]));
        serde_json::from_value(words).map_err(|error| anyhow!("{file}: {error}"))
    };
    if let Some(transcript) = &options.transcript {
        return words_of(&path_from(&ctx.base, transcript));
    }
    if let Some(spoken) = spoken {
        let at = movie.voiceover.as_ref().and_then(|v| v.at).unwrap_or(0.0);
        return Ok(spoken.words.iter().map(|w| CaptionWord { word: w.word.clone(), start: w.start + at, end: w.end + at, speaker: None }).collect());
    }
    let tracks = speech_tracks(movie);
    let stamps = tracks.iter().map(|t| Ok(json!({ "track": t, "file": file_stamp(&ctx.base, &t.file)? }))).collect::<Result<Vec<Value>>>()?;
    let recipe = json!({ "sound": fingerprint(fs::read(scene_sound)?), "tracks": stamps, "length": length, "model": options.model, "speakers": options.speakers, "CACHE_VERSION": CACHE_VERSION });
    let transcript = ctx.cache_file(&format!("words-{}.json", fingerprint(json_text(&recipe))));
    if !Path::new(&transcript).exists() {
        let speech = ctx.temp_file("speech.wav");
        let mut clips = vec![Clip { file: scene_sound.to_string(), role: Some("voice".into()), ..Clip::default() }];
        clips.extend(tracks.iter().map(|track| track_clip(track, path_from(&ctx.base, &track.file), Some("voice"))));
        sound::mix_clips(&clips, &speech, &MixOptions { length: Some(length), duck: None })?;
        // With speakers, the voices are also told apart.
        let partial = ctx.temp_file("words.json");
        if options.speakers == Some(true) {
            listen::speakers(&speech, &partial, &listen::SpeakersOptions { model: options.model.clone(), ..Default::default() })?;
        } else {
            listen::transcribe(&speech, &partial, options.model.as_deref().unwrap_or("base"), "")?;
        }
        move_file(&partial, &transcript)?;
    }
    words_of(&transcript)
}

// Keep the `keep` most recently used cache files named <prefix>-<key>.<extension> (with their companion files),
// delete older ones: finished pictures and caption overlays are big.
fn prune_cache(cache: &str, prefix: &str, extension: &str, keep: usize, companions: &[&str]) -> Result<()> {
    let (start, end) = (format!("{prefix}-"), format!(".{extension}"));
    let ours = |name: &str| {
        let key = name.strip_prefix(&start).and_then(|rest| rest.strip_suffix(&end)).unwrap_or("");
        key.len() == 16 && key.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    };
    let mut found: Vec<(SystemTime, String)> = fs::read_dir(cache)?
        .flatten()
        .filter(|entry| ours(&entry.file_name().to_string_lossy()))
        .map(|entry| (entry.metadata().and_then(|m| m.modified()).unwrap_or(UNIX_EPOCH), path_string(entry.path())))
        .collect();
    found.sort_by_key(|file| std::cmp::Reverse(file.0));
    for (_, old) in found.iter().skip(keep) {
        let _ = fs::remove_file(old);
        for extension in companions {
            let _ = fs::remove_file(Path::new(old).with_extension(extension));
        }
    }
    Ok(())
}

// Mark a cached file as used now (the clean-up keeps recently used ones).
fn touch(file: &str) -> Result<()> {
    fs::File::options().write(true).open(file)?.set_modified(SystemTime::now())?;
    Ok(())
}

// How the captions are set (graphics' caption layout), from the movie's caption settings.
// unit: this render's size / the full size ("size" is pixels at full size).
fn caption_layout(options: &CaptionsSpec, unit: f64) -> CaptionLayout {
    CaptionLayout {
        font: options.font.clone(),
        size: options.size.map(|size| size * unit),
        color: options.color.clone(),
        highlight: options.highlight.clone(),
        background: options.background.clone(),
        uppercase: options.uppercase,
        max_chars: options.max_chars,
        max_lines: options.max_lines,
        margin: options.margin,
        animation: options.animation.clone(),
    }
}

// When a scene's lower third (text without "style": "title", at the bottom) is on screen, in film seconds.
fn lower_third_times(movie: &Movie, lengths: &[f64]) -> Vec<[f64; 2]> {
    let starts = scene_starts(movie, lengths);
    let mut times = Vec::new();
    for (n, scene) in movie.scenes.iter().enumerate() {
        for overlay in scene.text.iter().flatten() {
            let position = overlay.layout.as_ref().and_then(|l| l.position.as_deref()).unwrap_or("bottom");
            if overlay.style.as_deref() != Some("title") && position == "bottom" {
                let at = starts[n] + overlay.at.unwrap_or(0.0);
                times.push([at, at + overlay.duration.unwrap_or(DEFAULT_DURATION)]);
            }
        }
    }
    times
}

// The burned-in captions as see-through overlay videos. Captions at the bottom move to the top of the frame while a
// lower third is on screen (as TV subtitles do), so they never cover a name or its subtitle: those words get an
// overlay of their own.
fn caption_overlays(movie: &Movie, words: &[CaptionWord], length: f64, lengths: &[f64], ctx: &Ctx) -> Result<Vec<String>> {
    let position = caption_settings(movie).position.unwrap_or_else(|| "bottom".to_string());
    let busy = if position == "bottom" { lower_third_times(movie, lengths) } else { Vec::new() };
    // Whole sentences move (a sentence ends at . ! ? or a pause), so a caption is never split between the two places.
    let mut runs: Vec<Vec<CaptionWord>> = Vec::new();
    for (n, word) in words.iter().enumerate() {
        let starts_run = n == 0 || words[n - 1].word.trim_end().ends_with(['.', '!', '?', '…']) || word.start - words[n - 1].end > 0.4;
        if starts_run {
            runs.push(Vec::new());
        }
        runs.last_mut().expect("a run").push(word.clone());
    }
    let shown_during = |run: &[CaptionWord]| run.iter().any(|w| busy.iter().any(|[a, b]| w.end > a - 0.3 && w.start < b + 0.3));
    let (mut moved, mut kept) = (Vec::new(), Vec::new());
    for (n, run) in runs.iter().enumerate() {
        let mut run = run.clone();
        let goes_up = shown_during(&run);
        // A caption stays up 0.4 s after its last word: end it in time for the next sentence when that one shows in
        // the other place, so the two never show at once.
        if let Some(next) = runs.get(n + 1).filter(|next| shown_during(next) != goes_up)
            && let Some(last) = run.last_mut()
        {
            last.end = last.end.min(next[0].start - 0.4).max(last.start);
        }
        if goes_up { moved.extend(run) } else { kept.extend(run) }
    }
    let mut files = Vec::new();
    for (words, position) in [(kept, position.as_str()), (moved, "top")] {
        if !words.is_empty() {
            files.push(caption_overlay(movie, &words, position, length, ctx)?);
        }
    }
    Ok(files)
}

// One see-through overlay video of captions at `position` (cached by its words and look).
fn caption_overlay(movie: &Movie, words: &[CaptionWord], position: &str, length: f64, ctx: &Ctx) -> Result<String> {
    let options = CaptionsSpec { position: Some(position.to_string()), ..caption_settings(movie) };
    let layout = caption_layout(&options, ctx.unit);
    let recipe = json!({
        "words": words, "style": options.style, "position": options.position, "speakers": options.speakers, "layout": layout,
        "length": length, "width": ctx.width, "height": ctx.height, "fps": ctx.fps, "brand": ctx.brand, "CACHE_VERSION": CACHE_VERSION,
    });
    let file = ctx.cache_file(&format!("captions-{}.mov", fingerprint(json_text(&recipe))));
    if Path::new(&file).exists() {
        touch(&file)?;
        return Ok(file);
    }
    let overlay = graphics::CaptionsOverlayOptions {
        width: ctx.width,
        height: ctx.height,
        fps: ctx.fps,
        duration: length,
        style: options.style,
        position: options.position.clone(),
        brand: Some(ctx.brand.clone()),
        speaker_colors: options.speakers == Some(true),
    };
    let partial = ctx.temp_file("captions.mov");
    graphics::captions_overlay_with(words, &partial, &overlay, &layout)?;
    move_file(&partial, &file)?;
    prune_cache(&ctx.cache, "captions", "mov", 4, &[])?;
    Ok(file)
}

// The finished picture (no sound), in one encode at final quality: the joined scenes (read straight from the join
// graph), the film's letterbox (the other effects went on the footage scenes), captions, then GPU fx and film layers.
fn finish_picture(movie: &Movie, joined: &Joined, output: &str, length: f64, lengths: &[f64], words: &[CaptionWord], ctx: &Ctx) -> Result<()> {
    let mut inputs = joined.inputs.clone();
    let mut graphs = joined.picture.clone();
    let mut label = "joined".to_string();
    if let (_, Some(frame)) = split_effects(movie.effects.as_ref(), ctx.unit) {
        graphs.push(video::effects_graph(&frame, &label, "fx", "")?);
        label = "fx".into();
    }
    for (k, overlay) in caption_overlays(movie, words, length, lengths, ctx)?.into_iter().enumerate() {
        inputs.push(overlay);
        graphs.push(format!("[{label}][{}:v]overlay=0:0:eof_action=pass[cap{k}]", inputs.len() - 1));
        label = format!("cap{k}");
    }
    let layers = movie.layers.clone().unwrap_or_default();
    if movie.fx.is_some() || !layers.is_empty() {
        // Frames go through Skia (layers) and the GPU (fx) as they come out of the graph.
        graphs.push(format!("[{label}]null[v]"));
        let source = Source { inputs: input_args(&inputs), graphs, cwd: None };
        frame_pass(&source, output, None, length, ctx, &layers, fx_of(&movie.fx).as_ref(), None, true)
    } else {
        let mut args = input_args(&inputs);
        graphs.push(format!("[{label}]format=yuv420p[v]"));
        args.extend(graph_args(&graphs));
        args.extend(strings!["-map", "[v]", "-an"]);
        args.extend(encoder(ctx, true));
        args.extend(strings!["-t", num(round_to(length, 3)), output]);
        ffmpeg(&args)
    }
}

// Which scenes have people speaking in their own sound (so music ducks under them): `speech` when the scene says,
// else measured. Scenes without sound of their own never speak.
fn speaking_scenes(movie: &Movie, lengths: &[f64], scene_sound: &str) -> Result<Vec<bool>> {
    let starts = scene_starts(movie, lengths);
    let mut samples: Option<Vec<f32>> = None;
    let mut speaking = Vec::new();
    for (n, scene) in movie.scenes.iter().enumerate() {
        let audible = scene.video.is_some() && scene.volume != Some(0.0);
        let says = match scene.speech {
            Some(said) => said && audible,
            None if !audible => false,
            None => {
                if samples.is_none() {
                    samples = Some(listen::mono_samples(scene_sound, 16000, 0.0, None)?);
                }
                let all = samples.as_deref().unwrap_or_default();
                let part = |t: f64| ((t * 16000.0) as usize).min(all.len());
                sound::quiet_share(&all[part(starts[n])..part(starts[n] + lengths[n])], 16000).is_some_and(|share| share >= sound::SPEECH_SHARE)
            }
        };
        speaking.push(says);
    }
    Ok(speaking)
}

// The scenes' own sound as mixer clips: stretches where people speak are "voice" (music ducks under them), the rest
// (B-roll wind, traffic, a band playing) has the role given as `rest` and leaves the music alone. Neighbouring parts
// overlap by 20 ms with crossfades, so the sound flows on without a click.
fn scene_sound_clips(movie: &Movie, lengths: &[f64], scene_sound: &str, length: f64, rest: &str) -> Result<Vec<Clip>> {
    let speaking = speaking_scenes(movie, lengths, scene_sound)?;
    let starts = scene_starts(movie, lengths);
    // Runs of scenes that speak (or not), split in the middle of the transition between them.
    let mut parts: Vec<(f64, f64, bool)> = Vec::new();
    for (n, says) in speaking.iter().enumerate() {
        let start = if n == 0 { 0.0 } else { (starts[n] + starts[n - 1] + lengths[n - 1]) / 2.0 };
        match parts.last_mut() {
            Some(last) if last.2 == *says => {}
            Some(last) => {
                last.1 = start;
                parts.push((start, length, *says));
            }
            None => parts.push((0.0, length, *says)),
        }
    }
    let role = |says: bool| Some(if says { "voice" } else { rest }.to_string());
    if parts.len() == 1 {
        return Ok(vec![Clip { file: scene_sound.to_string(), role: role(parts[0].2), ..Clip::default() }]);
    }
    const FADE: f64 = 0.02;
    let last = parts.len() - 1;
    Ok(parts
        .iter()
        .enumerate()
        .map(|(k, (start, end, says))| {
            let from = if k == 0 { 0.0 } else { start - FADE / 2.0 };
            let to = if k == last { length } else { end + FADE / 2.0 };
            Clip {
                file: scene_sound.to_string(),
                at: Some(from),
                from: Some(from),
                to: Some(to),
                fade_in: (k > 0).then_some(FADE),
                fade_out: (k < last).then_some(FADE),
                role: role(*says),
                ..Clip::default()
            }
        })
        .collect())
}

// Mix the scene sound with music, voice-over and sound effects (Web Audio), then make it -14 LUFS. While people speak,
// in the scenes or on a track, music, ambience and the sound of scenes nobody speaks in stay clearly under them (see
// sound::mix_clips). A movie that keeps its mix as given gets only what it asks for: music with "duck": true dips by 12 dB.
fn mix_sound(movie: &Movie, tracks: &[Track], lengths: &[f64], scene_sound: &str, length: f64, output: &str, ctx: &Ctx) -> Result<()> {
    let ducks = |track: &Track| track.duck == Some(true);
    let ambience = if ctx.as_given { "effect" } else { "ambience" };
    let role = |track: &Track| match track.role.as_deref() {
        _ if ducks(track) => Some("music"),
        Some("ambience") => Some(ambience),
        role => role.map(|role| if role == "voice" { "voice" } else { "effect" }),
    };
    // With nothing to go down under a voice, or no voice to go down for, nobody listens for speech in the scenes.
    let matters = |track: &Track| ducks(track) || !ctx.as_given && role(track) != Some("effect");
    let mut clips = if tracks.iter().any(matters) {
        scene_sound_clips(movie, lengths, scene_sound, length, ambience)?
    } else {
        vec![Clip { file: scene_sound.to_string(), ..Clip::default() }]
    };
    for track in tracks {
        clips.push(track_clip(track, path_from(&ctx.base, &track.file), role(track)));
    }
    for effect in movie.sfx.iter().flatten() {
        clips.push(Clip { file: sfx_file(effect, ctx)?, at: Some(effect.at.max(0.0)), volume: Some(effect.volume.unwrap_or(0.8)), role: Some("effect".into()), ..Clip::default() });
    }
    if ctx.as_given {
        sound::mix_clips(&clips, output, &MixOptions { length: Some(length), duck: Some(12.0) })?;
        return Ok(());
    }
    let raw = ctx.temp_file("mix.wav");
    sound::mix_clips(&clips, &raw, &MixOptions { length: Some(length), duck: None })?;
    // Set to the online standard loudness (silent movies stay silent).
    sound::normalize(&raw, output)?;
    Ok(())
}

// A sound effect's file (made once, cached).
fn sfx_file(effect: &SfxSpec, ctx: &Ctx) -> Result<String> {
    let length_name = effect.duration.map_or("default".to_string(), num);
    let file = ctx.cache_file(&format!("sfx-{}-{length_name}.wav", effect.kind));
    if !Path::new(&file).exists() {
        let partial = ctx.temp_file(&format!("sfx-{}-{length_name}.wav", effect.kind));
        sound::sfx(&partial, &effect.kind, effect.duration)?;
        move_file(&partial, &file)?;
    }
    Ok(file)
}

// The finished file: the picture copied as it is (no re-encoding) with the sound, compressed once (AAC; MP3 or
// uncompressed in a sound-only .mp3 or .wav), held under `ceiling` dB when given (a limiter at 4x the sample rate,
// so peaks between samples count too).
fn mux(picture: Option<&str>, sound: &str, output: &str, length: f64, ceiling: Option<f64>, ctx: &Ctx) -> Result<()> {
    let mut args = match picture {
        Some(picture) => strings!["-i", picture, "-i", sound, "-map", "0:v", "-map", "1:a:0", "-c:v", "copy"],
        None => strings!["-i", sound],
    };
    if let Some(ceiling) = ceiling {
        let limit = 10f64.powf(ceiling / 20.0).clamp(0.0625, 1.0);
        args.extend(strings!["-af", format!("aresample=192000,alimiter=limit={}:attack=1:release=50:level=false,aresample=48000", round_to(limit, 4))]);
    }
    let bitrate = format!("{}k", num(ctx.kbps));
    args.extend(match extension(output).as_str() {
        "wav" => strings!["-c:a", "pcm_s16le"],
        "mp3" => strings!["-c:a", "libmp3lame", "-b:a", bitrate],
        _ => strings!["-c:a", "aac", "-b:a", bitrate],
    });
    if picture.is_some() && ctx.hevc && has_extension(output, &["mp4", "m4v", "mov"]) {
        args.extend(strings!["-tag:v", "hvc1"]);
    }
    if has_extension(output, &["mp4", "m4v", "mov", "m4a"]) {
        args.extend(strings!["-movflags", "+faststart"]);
    }
    args.extend(strings!["-t", num(round_to(length, 3)), output]);
    ffmpeg(&args)
}

// The movie's music: its file, and the exact beat times of a composed score.
struct Backing {
    file: String,
    beats: Option<Vec<f64>>,
}

// Make the movie's music (cached). Composed scores also give their exact beat times.
fn make_music(spec: &MusicSpec, ctx: &Ctx) -> Result<Backing> {
    if let Some(file) = &spec.file {
        return Ok(Backing { file: path_from(&ctx.base, file), beats: None });
    }
    if let Some(score_name) = &spec.score {
        let score_file = path_from(&ctx.base, score_name);
        let file = ctx.cache_file(&format!("score-{}-{CACHE_VERSION}-v{}.wav", fingerprint(fs::read(&score_file)?), music::COMPOSE_VERSION));
        let score: music::Score = read_json_as(&score_file)?;
        let beat_count = if Path::new(&file).exists() {
            music::score_to_midi(&score)?.beats
        } else {
            music::compose(&score_file, &file, None)?.get("beats").and_then(Value::as_f64).unwrap_or(0.0)
        };
        let seconds_per_beat = 60.0 / score.tempo.unwrap_or(120.0);
        let beats = (0..beat_count.ceil() as usize).map(|k| k as f64 * seconds_per_beat).collect();
        return Ok(Backing { file, beats: Some(beats) });
    }
    let Some(song) = &spec.song else { bail!("music: give exactly one of \"score\", \"song\" or \"file\".") };
    let file = ctx.cache_file(&format!("song-{}.wav", fingerprint(json_text(song))));
    if !Path::new(&file).exists() {
        let options = music::SongOptions { lyrics: song.lyrics.clone(), duration: song.duration, seed: song.seed, bpm: song.bpm, ..Default::default() };
        music::song(&file, &song.prompt, &options)?;
    }
    Ok(Backing { file, beats: None })
}

// The spoken voice-over: its sound file and the time of every word.
struct Spoken {
    file: String,
    words: Vec<CaptionWord>,
    warnings: Vec<String>, // what the voice could not do
}

// Speak the voice-over (cached like scenes).
fn make_voiceover(spec: &Voiceover, ctx: &Ctx) -> Result<Spoken> {
    let key = fingerprint(json_text(&spec.recipe()?));
    let file = ctx.cache_file(&format!("voice-{key}.wav"));
    let words_file = ctx.cache_file(&format!("voice-{key}.json"));
    if !Path::new(&file).exists() || !Path::new(&words_file).exists() {
        let made = voice::speak(&file, &spec.text, &voice::SpeakOptions { words: Some(words_file.clone()), ..spec.options() })?;
        // Kept with the words, so a render from the cache says it too.
        if let Some(warnings) = made.get("warnings") {
            let mut words = read_json(&words_file)?;
            words["warnings"] = warnings.clone();
            write_json_file(&words_file, &words)?;
        }
    }
    let made = read_json(&words_file)?;
    let list = |key: &str| made.get(key).cloned().unwrap_or(json!([]));
    Ok(Spoken { file, words: serde_json::from_value(list("words"))?, warnings: serde_json::from_value(list("warnings"))? })
}

type SceneResult = Result<(String, bool)>;

// How many scenes render at the same time (each encode already uses several cores).
fn scenes_at_once() -> usize {
    let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    (cores / 3).clamp(1, 6)
}

// Render every scene (reusing cached ones), a few at the same time on helper threads. This thread owns the GPU:
// it renders the parallax scenes and runs the GPU effects the helpers send it. Answers (file, cached) per scene.
fn render_scenes(movie: &Movie, lengths: &[f64], ctx: &Ctx) -> Result<Vec<(String, bool)>> {
    let count = movie.scenes.len();
    let starts = scene_starts(movie, lengths);
    let results: Mutex<Vec<Option<SceneResult>>> = Mutex::new((0..count).map(|_| None).collect());
    let next = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    let done = AtomicUsize::new(0);
    let store = |n: usize, result: SceneResult| {
        if result.is_err() {
            failed.store(true, Ordering::Relaxed);
        }
        results.lock().unwrap_or_else(PoisonError::into_inner)[n] = Some(result);
        job_progress(&format!("movie: {}/{count} scenes ready", done.fetch_add(1, Ordering::Relaxed) + 1));
    };
    let (jobs, work) = mpsc::channel::<GpuWork>();
    std::thread::scope(|scope| -> Result<()> {
        for _ in 0..scenes_at_once().min(count) {
            let gpu = Gpu { jobs: jobs.clone() };
            let (next, failed, store, starts) = (&next, &failed, &store, &starts);
            // A big stack, like the main thread's: scenes run JavaScript (canvas) and lay out text.
            let helper = std::thread::Builder::new().stack_size(16 << 20);
            helper.spawn_scoped(scope, move || {
                loop {
                    let n = next.fetch_add(1, Ordering::Relaxed);
                    if n >= count || failed.load(Ordering::Relaxed) {
                        break;
                    }
                    if !made_on_gpu(&movie.scenes[n]) {
                        store(n, render_scene(&movie.scenes[n], n, starts[n], lengths[n], ctx, Some(&gpu)));
                    }
                }
            })?;
        }
        drop(jobs);
        // Parallax scenes first, while the helpers work; GPU effects as they come in; until every helper is done.
        let mut on_gpu = movie.scenes.iter().enumerate().filter(|(_, scene)| made_on_gpu(scene));
        loop {
            while let Ok(job) = work.try_recv() {
                job();
            }
            if !failed.load(Ordering::Relaxed)
                && let Some((n, scene)) = on_gpu.next()
            {
                store(n, render_scene(scene, n, starts[n], lengths[n], ctx, None));
                continue;
            }
            match work.recv() {
                Ok(job) => job(),
                Err(_) => break,
            }
        }
        Ok(())
    })?;
    let mut results = results.into_inner().unwrap_or_else(PoisonError::into_inner);
    // The first error, if any scene failed (later scenes may not have been rendered).
    if let Some(Some(Err(error))) = results.iter_mut().find(|r| matches!(r, Some(Err(_)))).map(Option::take) {
        return Err(error);
    }
    results.into_iter().map(|r| r.unwrap_or_else(|| Err(anyhow!("A scene was not rendered.")))).collect()
}

/// How `render` writes the film (its flags). By default: the movie's own size and fps, H.264 at joEdit's final
/// quality, AAC at 192 kbit/s.
#[derive(Debug, Clone, Default)]
pub struct RenderOptions {
    pub draft: bool,                // a third of the size, fast and rough
    pub sheet: Option<String>,      // a contact sheet of the result
    pub codec: Option<String>,      // "h264" | "hevc"
    pub size: Option<String>,       // "WxH" in the movie's shape: the film is laid out again at this size
    pub fps: Option<f64>,           // instead of the movie's fps
    pub quality: Option<f64>,       // the encoder's CRF: 0 (lossless) to 51, lower is sharper
    pub audio_bitrate: Option<f64>, // kbit/s
}

// Sound-only outputs: the film's sound, no picture.
const SOUND_ONLY: &[&str] = &["m4a", "wav", "mp3"];

/// Render a movie file. Answers { duration, size, draft, scenes, rendered, cached, picture, seconds, check, warnings?, sheet? }.
pub fn render_movie(file: &str, output: &str, options: &RenderOptions) -> Result<Answer> {
    let loaded = load_movie(file)?;
    let Validation { valid, errors } = validate(&loaded.movie, &loaded.base);
    if !valid {
        bail!("The movie has {} problem(s):\n- {}", errors.len(), errors.join("\n- "));
    }
    let base = loaded.base;
    let mut movie: Movie = serde_json::from_value(loaded.movie).map_err(|error| anyhow!("{file}: {error}"))?;
    let sound_only = has_extension(output, SOUND_ONLY);
    let hevc = match options.codec.as_deref() {
        None | Some("h264") => false,
        Some("hevc") => true,
        Some(other) => bail!("--codec is h264 or hevc (not \"{other}\")."),
    };
    if options.quality.is_some_and(|q| !(0.0..=51.0).contains(&q)) {
        bail!("--quality is the encoder's CRF, 0 (lossless) to 51 (lower is sharper; joEdit's default is {FINAL_CRF} for h264, 22 for hevc).");
    }
    let most = if has_extension(output, &["mp3"]) { 320.0 } else { 512.0 }; // MP3 goes no higher
    if options.audio_bitrate.is_some_and(|k| !(32.0..=most).contains(&k)) {
        bail!("--audio-bitrate is kbit/s, 32 to {most} for this file (default 192).");
    }
    if options.fps.is_some_and(|fps| !(fps > 0.0 && fps <= 120.0)) {
        bail!("--fps is a number like 24, 30 or 60.");
    }
    if sound_only && options.sheet.is_some() {
        bail!("--sheet needs a picture: render to .mp4 or .mov for a contact sheet.");
    }
    // A film that is only heard keeps the movie's timing, and draws nothing on the GPU: fx, parallax and GPU
    // transitions only change the picture (a GPU transition's sound is the same crossfade as an ffmpeg one's).
    let fps = options.fps.filter(|_| !sound_only).or(movie.fps).unwrap_or(30.0);
    if sound_only {
        movie.fx = None;
        for scene in &mut movie.scenes {
            scene.fx = None;
            if made_on_gpu(scene) {
                scene.motion = Some("none".into());
            }
            if let Some(cut) = transition_of(scene).filter(|cut| is_gpu_transition(&cut.kind)) {
                scene.transition = Some(TransitionSpec::Full { kind: Some("fade".into()), duration: Some(cut.duration), set: None });
            }
        }
    }
    transitions_on_frames(&mut movie, fps);
    // Audio tracks: "duration" is where to stop in the file; a video without sound adds nothing (a file that
    // cannot be read is an error).
    let mut left_out = Vec::new();
    if let Some(tracks) = movie.audio.take() {
        let mut heard = Vec::new();
        for mut track in tracks {
            track.to = track.to.or(track.duration.map(|d| track.from.unwrap_or(0.0) + d));
            if clip_info(&path_from(&base, &track.file))?.has_audio {
                heard.push(track);
            } else {
                left_out.push(format!("{} has no sound, so it adds nothing to the mix.", track.file));
            }
        }
        movie.audio = Some(heard);
    }

    let started = Instant::now();
    let (movie_width, movie_height) = size_of(&movie);
    let (full_width, full_height) = match options.size.as_ref().filter(|_| !sound_only) {
        None => (movie_width, movie_height),
        Some(size) => {
            let sides: Vec<u32> = size.split('x').map(|side| side.parse().unwrap_or(0)).collect();
            let [w, h] = sides[..] else { bail!("--size is like 1280x720.") };
            if w % 2 != 0 || h % 2 != 0 || !(16..=8192).contains(&w) || !(16..=8192).contains(&h) {
                bail!("--size: width and height must be even numbers from 16 to 8192, e.g. 1280x720.");
            }
            if (f64::from(w) / f64::from(h) / (f64::from(movie_width) / f64::from(movie_height)) - 1.0).abs() > 0.01 {
                bail!("--size {size} is not the movie's shape ({movie_width}x{movie_height}). Change the movie's \"size\" for another shape.");
            }
            (w, h)
        }
    };
    // Drafts are a third of the size (kept even, as video needs). A film that is only heard renders its scenes as
    // drafts: only their sound is used.
    let draft = options.draft || sound_only;
    let width = if draft { even(f64::from(full_width) / 3.0) } else { full_width };
    let height = if draft { even(f64::from(full_height) / 3.0) } else { full_height };
    let cache = path_string(Path::new(&base).join(".joedit-cache"));
    fs::create_dir_all(&cache)?;

    // A film that needs a graphics chip says so now when there is none, not halfway.
    if movie_uses_gpu(&movie) {
        fx::start_gpu()?;
    }
    with_temp_dir(|temp| {
        let brand = load_brand(movie.brand.as_ref().map(|b| path_from(&base, b)).as_deref())?;
        let unit = f64::from(width) / f64::from(movie_width);
        let look = movie.look.clone().map(|look| (look, movie.look_strength.unwrap_or(1.0)));
        let effects = split_effects(movie.effects.as_ref(), unit).0;
        let (cache, temp) = (cache.clone(), path_string(temp));
        let (quality, as_given, kbps) = (options.quality, movie.master.as_deref() == Some("none"), options.audio_bitrate.unwrap_or(192.0));
        let resized = full_width != movie_width;
        let mut ctx = Ctx { base: base.clone(), width, height, fps, draft, unit, resized, brand, cache, temp, music: None, look, effects, hevc, quality, as_given, kbps };
        // Music first when beatSync cuts to its beats or a canvas scene reacts to it; else it is made (and the
        // voice-over spoken) on a helper thread while the scenes render.
        let listening = movie.scenes.iter().any(|scene| scene.canvas.as_ref().is_some_and(|script| listens(&path_from(&base, script))));
        let music_first = movie.music.is_some() && (movie.beat_sync.is_some() || listening);
        let mut backing = if music_first { movie.music.as_ref().map(|m| make_music(m, &ctx)).transpose()? } else { None };
        ctx.music = backing.as_ref().map(|b| b.file.clone());
        let beats = match (&movie.beat_sync, &backing) {
            (Some(BeatSync::On(true)), Some(backing)) => match &backing.beats {
                Some(beats) => beats.clone(),
                None => listen::beats(&backing.file, 4)?.beats,
            },
            (Some(BeatSync::File(sync)), _) => listen::beats(&path_from(&base, sync), 4)?.beats,
            _ => Vec::new(),
        };
        let lengths = plan_times(&movie, &base, fps, &beats)?;
        let ctx = ctx;

        // 1. Every scene (reusing cached ones), a few at the same time; meanwhile the music and the voice-over.
        let (results, sounds) = std::thread::scope(|scope| -> Result<_> {
            let helper = std::thread::Builder::new().stack_size(16 << 20);
            let sounds = helper.spawn_scoped(scope, || -> Result<(Option<Backing>, Option<Spoken>)> {
                let music = if music_first { None } else { movie.music.as_ref().map(|m| make_music(m, &ctx)).transpose()? };
                Ok((music, movie.voiceover.as_ref().map(|v| make_voiceover(v, &ctx)).transpose()?))
            })?;
            let results = render_scenes(&movie, &lengths, &ctx);
            Ok((results, sounds.join().unwrap_or_else(|_| Err(anyhow!("Making the music or voice-over failed.")))))
        })?;
        let results = results?;
        let (music, spoken) = sounds?;
        if music.is_some() {
            backing = music;
        }
        let segments: Vec<String> = results.iter().map(|(file, _)| file.clone()).collect();
        let cached = results.iter().filter(|(_, cached)| *cached).count();

        // 2. The picture: the joined scenes with the film-wide look, effects, captions, GPU fx and layers.
        // It is cached on its own, with the scenes' joined sound next to it, so a change to only the music,
        // voice-over level or sound effects re-mixes the sound and keeps the picture.
        // A film that is only heard has no picture to finish: its scenes' sound is joined for the mix alone.
        let length = film_length(&movie, &lengths);
        let picture_file = ctx.cache_file(&format!("picture-{}.mp4", picture_key(&movie, &segments, &lengths, &ctx)?));
        let scene_sound = if sound_only { ctx.temp_file("scenes.wav") } else { path_string(Path::new(&picture_file).with_extension("wav")) };
        let moments_file = path_string(Path::new(&picture_file).with_extension("json"));
        let picture_cached = !sound_only && Path::new(&picture_file).exists() && Path::new(&scene_sound).exists();
        let joined = if picture_cached {
            // Used now: kept by the clean-up below.
            touch(&picture_file)?;
            None
        } else {
            // The joined sound first (quick: sound only), for the captions and the mix.
            let joined = join_graph(&movie, &segments, &lengths, &ctx)?;
            let partial = ctx.temp_file("joined.wav");
            let mut args = input_args(&joined.inputs[..segments.len()]);
            args.extend(strings!["-filter_complex", joined.sound.clone(), "-map", "[sound]", "-c:a", "pcm_s16le", "-t", num(round_to(length, 4)), partial]);
            ffmpeg(&args)?;
            move_file(&partial, &scene_sound)?;
            Some(joined)
        };

        // 3. The sound (on a helper thread) while the picture is finished here (this thread owns the GPU): the scenes'
        // own sound with the music, voice-over and sound effects.
        let mut tracks = movie.audio.clone().unwrap_or_default();
        // Between the words, music at 0.8 would be louder than a voice.
        let voiced = movie.voiceover.is_some() || tracks.iter().any(|track| track.role.as_deref() == Some("voice"));
        if let (Some(backing), Some(m)) = (&backing, &movie.music) {
            tracks.push(Track {
                file: backing.file.clone(),
                volume: Some(m.volume.unwrap_or(if voiced && !ctx.as_given { 0.4 } else { 0.8 })),
                duck: Some(m.duck.unwrap_or(!ctx.as_given)),
                repeat: m.repeat,
                fade_in: m.fade_in,
                fade_out: Some(m.fade_out.unwrap_or(2.0)),
                ..Track::default()
            });
        }
        if let (Some(spoken), Some(v)) = (&spoken, &movie.voiceover) {
            tracks.push(Track { file: spoken.file.clone(), at: Some(v.at.unwrap_or(0.0)), volume: Some(v.volume.unwrap_or(1.0)), reverb: v.reverb.clone(), role: Some("voice".into()), ..Track::default() });
        }
        let mixed = ctx.temp_file("mix-final.wav");
        let mut warnings = left_out;
        warnings.extend(spoken.iter().flat_map(|spoken| spoken.warnings.iter().map(|warning| format!("voiceover: {warning}"))));
        let (mixing, moments) = std::thread::scope(|scope| -> Result<(Result<()>, Result<Option<PictureMoments>>)> {
            let mixer = std::thread::Builder::new().stack_size(16 << 20);
            let mixing = mixer.spawn_scoped(scope, || mix_sound(&movie, &tracks, &lengths, &scene_sound, length, &mixed, &ctx))?;
            let moments = (|| -> Result<Option<PictureMoments>> {
                if sound_only {
                    return Ok(None);
                }
                if let Some(joined) = &joined {
                    let words = if captions_on(&movie) { caption_words(&movie, &scene_sound, length, spoken.as_ref(), &ctx)? } else { Vec::new() };
                    let given = caption_settings(&movie).transcript.is_some();
                    if let Some(last) = words.iter().map(|w| w.end).reduce(f64::max).filter(|end| given && *end > length + 0.5) {
                        warnings.push(format!(
                            "The caption words go on to {}s but the film is {}s: is the transcript for this film? Words after the end are left out.",
                            num(round(last)),
                            num(round(length))
                        ));
                    }
                    job_progress("movie: finishing the picture");
                    let partial = ctx.temp_file("picture.mp4");
                    finish_picture(&movie, joined, &partial, length, &lengths, &tidy_words(words, length), &ctx)?;
                    move_file(&partial, &picture_file)?; // only finished pictures go into the cache
                }
                // The picture's part of the check (every frame read) is saved with the cached picture.
                match read_json_as(&moments_file) {
                    Ok(moments) => Ok(Some(moments)),
                    Err(_) => {
                        let moments = picture_moments(&picture_file)?;
                        fs::write(&moments_file, json_text(&moments))?;
                        Ok(Some(moments))
                    }
                }
            })();
            let mixing = mixing.join().unwrap_or_else(|_| Err(anyhow!("Mixing the sound failed.")));
            Ok((mixing, moments))
        })?;
        mixing?;
        let moments = moments?;
        // Finished pictures are big: keep the 3 used most recently (e.g. a draft and a final), delete older ones.
        prune_cache(&ctx.cache, "picture", "mp4", 3, &["json", "wav"])?;

        // Sound that would be cut off by the end of the film. Not for looped or faded-out tracks (music): those are
        // meant to be cut, and their fade-out happens at the end of the film.
        for track in &tracks {
            if track.repeat == Some(true) || track.fade_out.is_some_and(|f| f != 0.0) {
                continue;
            }
            let end = track_end(track, &base)?;
            if end > length + 0.1 {
                let voice = spoken.as_ref().is_some_and(|s| s.file == track.file);
                let name = if voice { "the voice-over".to_string() } else { track.file.clone() };
                // A music bed (ducked, or much longer than the film) is meant to end with the film: it needs a fade.
                let advice = if !voice && (track.duck == Some(true) || end > length + 3.0) {
                    format!("If it is music, give it \"fadeOut\": 2 (it then fades out as the film ends) or \"to\": {} (where to stop in the file); if it must be heard to the end, make the scenes longer.", num(round(track.from.unwrap_or(0.0) + length - track.at.unwrap_or(0.0))))
                } else {
                    "Make the scenes longer (or start it earlier).".to_string()
                };
                warnings.push(format!("{name} ends at {}s but the film is {}s, so it is cut off. {advice}", num(round(end)), num(round(length))));
            }
        }

        // 4. Picture and sound together. The mix was limited with room for AAC; if the finished sound still peaks
        // above -1.2 dB, it is limited lower and put in again (sound only, quick). A mix kept as given is left alone.
        let picture = (!sound_only).then_some(picture_file.as_str());
        mux(picture, &mixed, output, length, None, &ctx)?;
        if !ctx.as_given {
            let peak = listen::loudness(output)?.peak;
            if peak > -1.2 {
                mux(picture, &mixed, output, length, Some(-2.0 - (peak + 1.5)), &ctx)?;
            }
        }

        // 5. Quality check. A picture that holds still inside a title, canvas, page, color or unmoving picture scene,
        // or is black inside a color scene, is how it was designed; so is silence where nothing was meant to sound.
        let report = check(output, moments)?;
        let designed = designed_scenes(&movie, &lengths);
        let quiet = quiet_by_design(&movie, &lengths, &tracks, length, &ctx)?;
        // A film with nothing to hear (no video scenes, audio, sfx, music or voice-over) is silent on purpose.
        let silent_by_design = !movie.scenes.iter().any(|s| s.video.is_some()) && tracks.is_empty() && movie.sfx.as_ref().is_none_or(Vec::is_empty);
        let as_given = |problem: &Problem| ctx.as_given && (problem.problem.starts_with("too quiet") || problem.problem.starts_with("too loud"));
        let is_expected = |problem: &Problem| -> bool {
            if problem.problem == "the sound is silent" {
                return silent_by_design;
            }
            if as_given(problem) {
                return true;
            }
            let Some((start, end)) = problem.at.as_deref().map(|at| {
                let mut times = at.split('-').map(seconds_of);
                (times.next().unwrap_or(f64::NAN), times.next().unwrap_or(f64::NAN))
            }) else {
                return false;
            };
            if problem.problem.ends_with("s of silence") {
                return quiet.iter().any(|[from, to]| start >= from - 0.6 && end <= to + 0.6);
            }
            let kinds: &[&str] = match problem.problem.as_str() {
                "frozen picture (nothing moves)" => &["still", "color"],
                "black picture" => &["color"],
                _ => &[],
            };
            designed.iter().any(|range| kinds.contains(&range.kind) && start >= range.start - 0.6 && end <= range.end + 0.6)
        };
        let problems: Vec<&Problem> = report.problems.iter().filter(|p| !is_expected(p)).collect();
        let expected: Vec<String> = report
            .problems
            .iter()
            .filter(|p| is_expected(p))
            .map(|p| match &p.at {
                None if as_given(p) => format!("{} (\"master\": \"none\" keeps the mix as given)", p.problem),
                Some(at) if p.problem.ends_with("s of silence") => format!("{} {at} (scenes with no sound of their own, and nothing added there)", p.problem),
                Some(at) => format!("{} {at} (a scene designed to hold still)", p.problem),
                None => format!("{} (nothing in the movie makes sound)", p.problem),
            })
            .collect();
        if let Some(sheet) = &options.sheet {
            sheet_of(output, sheet)?;
        }
        // Grain (and fine noise in general) is very costly to encode: say so when the file came out huge.
        let bitrate = fs::metadata(output)?.len() as f64 * 8.0 / length.max(0.1) / 1e6;
        if bitrate > 25.0 {
            warnings.push(format!(
                "The film is {} Mbit/s ({} MB), big for sharing (most sites re-encode at 8 to 16). Film grain costs the most: lower \"effects\": {{\"grain\"}} (0.05 to 0.1 looks like film), or compress it with: {CLI} video convert <film> <smaller.mp4>.",
                num(round_to(bitrate, 1)),
                num(round(fs::metadata(output)?.len() as f64 / 1e6))
            ));
        }
        let mut quality = json!({ "passed": problems.is_empty(), "problems": problems });
        if !expected.is_empty() {
            quality["expected"] = json!(expected);
        }
        let mut result = json!({
            "duration": round(length),
            "size": format!("{width}x{height}"),
            "draft": options.draft,
            "scenes": movie.scenes.len(),
            "rendered": movie.scenes.len() - cached,
            "cached": cached,
            "picture": if sound_only { "none (sound only)" } else if picture_cached { "cached (only the sound was mixed again)" } else { "rendered" },
            "seconds": round_to(started.elapsed().as_secs_f64(), 1),
            "check": quality,
        });
        if !warnings.is_empty() {
            result["warnings"] = json!(warnings);
        }
        if let Some(fields) = result.as_object_mut().filter(|_| sound_only) {
            fields.shift_remove("size");
        }
        if let Some(sheet) = &options.sheet {
            result["sheet"] = json!(sheet);
        }
        answer(result)
    })
}

// A contact sheet of the film, titled with its real name: the film is written under a temporary name
// (".joedit-k3x9q2-ad.mp4", shared's final_output knows the real one) until the command finishes, so the sheet
// reads a link (or copy) named "ad.mp4".
fn sheet_of(output: &str, sheet: &str) -> Result<()> {
    let name = Path::new(output).file_name().map(path_string).unwrap_or_default();
    let real = Path::new(&final_output(output)).file_name().map(path_string).unwrap_or_default();
    if real == name || real.is_empty() {
        look::sheet(output, sheet, 12, 320)?;
        return Ok(());
    }
    with_temp_dir(|folder| {
        let named = file_in(folder, &real);
        if fs::hard_link(output, &named).is_err() {
            fs::copy(output, &named)?;
        }
        look::sheet(&named, sheet, 12, 320)?;
        Ok(())
    })
}

// "1:15.5" → 75.5 (the times check prints).
fn seconds_of(time: &str) -> f64 {
    let mut parts = time.split(':');
    let minutes = js_number(parts.next().unwrap_or(""));
    let seconds = parts.next().map_or(f64::NAN, js_number);
    minutes * 60.0 + seconds
}

// A stretch of the film that is designed to hold still ("still") or be a plain color ("color").
struct Designed {
    kind: &'static str,
    start: f64,
    end: f64,
}

// Where the film's designed scenes are: "color" scenes, and "still" ones (title, canvas, html, a picture with
// motion "none"), merged when they follow each other.
fn designed_scenes(movie: &Movie, lengths: &[f64]) -> Vec<Designed> {
    let mut ranges: Vec<Designed> = Vec::new();
    for ((scene, start), length) in movie.scenes.iter().zip(scene_starts(movie, lengths)).zip(lengths) {
        let still = scene.title.is_some() || scene.canvas.is_some() || scene.html.is_some() || (scene.image.is_some() && scene.motion.as_deref() == Some("none"));
        let kind = if scene.color.is_some() { "color" } else if still { "still" } else { "" };
        match ranges.last_mut() {
            Some(last) if !kind.is_empty() && last.kind == kind && last.end >= start - 0.01 => last.end = start + length,
            _ if !kind.is_empty() => ranges.push(Designed { kind, start, end: start + length }),
            _ => {}
        }
    }
    ranges
}

// Where the film is silent by design: scenes with no sound of their own (titles, pictures, canvas, html, color,
// clips without sound or at volume 0), minus wherever a track, sound effect or the voice-over plays.
fn quiet_by_design(movie: &Movie, lengths: &[f64], tracks: &[Track], length: f64, ctx: &Ctx) -> Result<Vec<[f64; 2]>> {
    let base = &ctx.base;
    let mut quiet: Vec<[f64; 2]> = Vec::new();
    for ((scene, start), scene_length) in movie.scenes.iter().zip(scene_starts(movie, lengths)).zip(lengths) {
        let sounds = match &scene.video {
            Some(clip) => scene.volume != Some(0.0) && clip_info(&path_from(base, clip))?.has_audio,
            None => false,
        };
        if sounds {
            continue;
        }
        match quiet.last_mut() {
            Some(last) if last[1] >= start - 0.01 => last[1] = start + scene_length,
            _ => quiet.push([start, start + scene_length]),
        }
    }
    // What plays: tracks (looped ones to the end), sound effects.
    let mut playing: Vec<[f64; 2]> = Vec::new();
    for track in tracks {
        let at = track.at.unwrap_or(0.0);
        playing.push([at, if track.repeat == Some(true) { length } else { track_end(track, base)? }]);
    }
    for effect in movie.sfx.iter().flatten() {
        playing.push([effect.at, effect.at + clip_info(&sfx_file(effect, ctx)?)?.duration]);
    }
    // Take away the playing parts.
    for [from, to] in playing {
        quiet = quiet
            .into_iter()
            .flat_map(|[a, b]| {
                if to <= a || from >= b {
                    vec![[a, b]]
                } else {
                    [[a, from], [to, b]].into_iter().filter(|[x, y]| y - x > 0.05).collect()
                }
            })
            .collect();
    }
    Ok(quiet)
}

/// Starting points: (name, description, movie file). Each one renders after its placeholder files are replaced
/// (validate lists them).
pub fn templates() -> [(&'static str, &'static str, Value); 6] {
    [
        (
            "short",
            "Vertical social video (9:16): hook title, two clips with a name tag, call to action, ducked music, karaoke captions",
            json!({
                "notes": "Replace clip1.mp4, clip2.mp4 and music.mp3 with your files. Captions transcribe the sound (needs: install whisper).",
                "size": "1080x1920",
                "fps": 30,
                "look": "vivid",
                "lookStrength": 0.6,
                "scenes": [
                    { "title": "Wait for it…", "duration": 1.5 },
                    { "video": "clip1.mp4", "from": 0, "to": 6, "transition": "slideup", "text": [{ "text": "Your Name", "subtitle": "@yourhandle", "at": 0.5, "duration": 3 }] },
                    { "video": "clip2.mp4", "from": 0, "to": 6, "transition": { "type": "smoothleft", "duration": 0.4 } },
                    { "title": "Follow for more", "subtitle": "@yourhandle", "duration": 2, "transition": "fadeblack" },
                ],
                "audio": [{ "file": "music.mp3", "volume": 0.5, "duck": true, "loop": true, "fadeOut": 1.5 }],
                "sfx": [{ "type": "whoosh", "at": 1.2 }],
                "captions": { "style": "karaoke" },
            }),
        ),
        (
            "ad",
            "Wide product ad (16:9): product photos with camera moves, a headline, a name tag, an end card, music",
            json!({
                "notes": "Replace product1.jpg, product2.jpg and music.mp3. Put your colors and fonts in brand.json and add \"brand\": \"brand.json\".",
                "size": "1920x1080",
                "look": "cinematic",
                "effects": { "vignette": 0.3 },
                "scenes": [
                    { "image": "product1.jpg", "motion": "zoom-in", "duration": 3.5, "text": [{ "text": "Meet the new thing", "style": "title", "at": 0.3, "duration": 3 }] },
                    { "image": "product2.jpg", "motion": "pan-right", "duration": 3.5, "transition": "dissolve", "text": [{ "text": "Made to last", "subtitle": "Lifetime warranty", "at": 0.5, "duration": 2.8 }] },
                    { "title": "Available now", "subtitle": "example.com", "duration": 3, "transition": "fadeblack" },
                ],
                "audio": [{ "file": "music.mp3", "volume": 0.8, "fadeIn": 0.5, "fadeOut": 2 }],
                "sfx": [{ "type": "boom", "at": 0.3 }, { "type": "whoosh", "at": 3.1 }, { "type": "hit", "at": 6.6 }],
            }),
        ),
        (
            "explainer",
            "Explainer (16:9): title, an animated chart you draw (canvas), a picture, outro, voice-over with music ducked under it, subtitles",
            json!({
                "notes": "Write chart.mjs (export default function draw(ctx, t, info); info.data holds the values), replace diagram.png, voiceover.wav and music.mp3.",
                "size": "1920x1080",
                "scenes": [
                    { "title": "How it works", "subtitle": "in 30 seconds", "duration": 3 },
                    { "canvas": "chart.mjs", "duration": 6, "data": { "values": [3, 7, 12] }, "transition": "fade" },
                    { "image": "diagram.png", "motion": "zoom-in", "duration": 6, "transition": "wipeleft" },
                    { "title": "Thanks for watching", "duration": 3, "transition": "fadeblack" },
                ],
                "audio": [
                    { "file": "voiceover.wav", "at": 0.5 },
                    { "file": "music.mp3", "volume": 0.4, "duck": true, "loop": true, "fadeOut": 2 },
                ],
                "captions": { "style": "minimal" },
            }),
        ),
        (
            "slideshow",
            "Photo slideshow (16:9): pictures with gentle camera moves and crossfades, cut on the music's beat",
            json!({
                "notes": "Replace photo1.jpg … photo4.jpg and music.mp3. beatSync moves each cut onto the nearest beat.",
                "size": "1920x1080",
                "look": "warm",
                "lookStrength": 0.5,
                "scenes": [
                    { "image": "photo1.jpg", "motion": "zoom-in", "duration": 4 },
                    { "image": "photo2.jpg", "motion": "pan-left", "duration": 4, "transition": "fade" },
                    { "image": "photo3.jpg", "motion": "zoom-out", "duration": 4, "transition": "fade" },
                    { "image": "photo4.jpg", "motion": "pan-right", "duration": 4, "transition": "fade" },
                    { "title": "Summer 2026", "duration": 3, "transition": "fadeblack" },
                ],
                "audio": [{ "file": "music.mp3", "fadeIn": 1, "fadeOut": 3 }],
                "beatSync": "music.mp3",
            }),
        ),
        (
            "lyric",
            "Lyric video (16:9): background pictures with big centered karaoke words from the song",
            json!({
                "notes": "Replace background1.jpg, background2.jpg and song.mp3. Captions transcribe the song (or set captions.transcript to fixed lyrics with times).",
                "size": "1920x1080",
                "look": "noir",
                "lookStrength": 0.4,
                "effects": { "grain": 0.06, "vignette": 0.5 },
                "scenes": [
                    { "image": "background1.jpg", "motion": "zoom-in", "duration": 15 },
                    { "image": "background2.jpg", "motion": "zoom-out", "duration": 15, "transition": { "type": "fade", "duration": 1.5 } },
                ],
                "audio": [{ "file": "song.mp3", "fadeOut": 2 }],
                "captions": { "style": "karaoke", "position": "center", "size": 110, "maxChars": 22 },
            }),
        ),
        (
            "podcast",
            "Podcast clip (9:16): a wide podcast video reframed for phones, hook title, karaoke captions",
            json!({
                "notes": "Replace podcast.mp4 and set from/to to the best moment. Tip: run video remove-silence on the clip first for tighter pacing.",
                "size": "1080x1920",
                "scenes": [
                    { "title": "The best advice I ever got", "duration": 2 },
                    { "video": "podcast.mp4", "from": 0, "to": 30, "fit": "cover", "transition": "fade" },
                ],
                "captions": { "style": "bold" },
            }),
        ),
    ]
}

// ---------- Commands ----------

pub fn commands() -> Commands {
    Commands::from([
        (
            "render",
            Command::new(
                "render <movie.json> <output.mp4> [--draft] [--sheet sheet.png] [--codec h264|hevc] [--size WxH] [--fps N] [--quality CRF] [--audio-bitrate kbps]  (draft = a third of the size, fast, for checking; sheet = a contact sheet of the result; an .m4a, .wav or .mp3 output is the sound alone)",
                |a| {
                    if a.positional.len() < 2 {
                        bail!("Give the movie file and the output video.");
                    }
                    let options = RenderOptions {
                        draft: a.is_true("draft"),
                        sheet: a.flag_string("sheet"),
                        codec: a.flag_string("codec"),
                        size: a.flag_string("size"),
                        fps: a.number("fps")?,
                        quality: a.number("quality")?,
                        audio_bitrate: a.number("audio-bitrate")?,
                    };
                    render_movie(a.arg(0), a.arg(1), &options)
                },
            ),
        ),
        (
            "validate",
            Command::new("validate <movie.json>  → every problem with a hint to fix it", |a| {
                let loaded = load_movie(a.arg(0))?;
                answer(validate(&loaded.movie, &loaded.base))
            }),
        ),
        (
            "templates",
            Command::new("templates  → the starting points you can copy", |_| {
                let list: Vec<Value> = templates().iter().map(|(name, description, _)| json!({ "name": name, "description": description })).collect();
                answer(json!({ "templates": list }))
            }),
        ),
        (
            "template",
            Command::new(format!("template <{}> <movie.json>  (writes a starting movie file)", templates().map(|(name, _, _)| name).join("|")), |a| {
                let (name, output) = (a.arg(0), a.arg(1));
                let Some((_, _, movie)) = templates().into_iter().find(|(n, _, _)| *n == name) else {
                    bail!("Unknown template \"{name}\". Templates: {}", templates().map(|(name, _, _)| name).join(", "));
                };
                if output.is_empty() {
                    bail!("Give the movie file to write, e.g. movie.json.");
                }
                std::fs::write(output, json_pretty(&movie) + "\n")?;
                let mut made = answer(json!({ "output": output }))?;
                if let Some(notes) = movie.get("notes") {
                    made.insert("notes".into(), notes.clone());
                }
                Ok(made)
            }),
        ),
    ])
}
