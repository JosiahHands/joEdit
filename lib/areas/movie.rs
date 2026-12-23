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

use crate::areas::graphics::{self, CaptionLayout, CaptionPainter, CaptionPicture, CaptionStyle, CaptionWord, TemplateLayout};
use crate::areas::look::{self, TrackPoint};
use crate::areas::sound::{self, Clip, MixOptions};
use crate::areas::video::{self, Effects, Look, LookPainter, LookSpec};
use crate::areas::{fx, listen, music, picture, voice};
use crate::cli::{PictureMoments, Problem, check, picture_moments};
use crate::core::gpu::{self, Blend, Colour, Curve, Format, Gamut, Matrix, Packing, Picture, Place, Reader, Shader};
use crate::core::shared::*;
use sha2::{Digest, Sha256};
use skia_safe::{Rect, Surface};
use std::collections::HashMap;
use std::collections::hash_map::Entry;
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
    pub look: Option<LookSpec>, // this scene's own look, instead of the film's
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
    pub look: Option<LookSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look_strength: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effects: Option<Effects>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fx: Option<FxSpec>, // GPU effects over the whole film
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub motion_blur: Option<f64>, // how long the shutter is open, as a part of a frame (0.5; 0: no blur)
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
    "size", "fps", "brand", "look", "lookStrength", "effects", "fx", "motionBlur", "layers", "scenes", "audio", "sfx", "captions", "voiceover", "music", "beatSync", "master", "notes",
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
const DEFAULT_DURATION: f64 = 3.0;
const CACHE_VERSION: u32 = 11; // bump to throw away old cached parts after changing how films are drawn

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

// GPU transitions are the fx ones that are not also ffmpeg xfade names, and the agent's own .glsl files.
fn is_gpu_transition(kind: &str) -> bool {
    is_own_transition(kind) || !TRANSITIONS.contains(&kind) && fx::all_transitions().contains_key(kind)
}

fn is_own_transition(kind: &str) -> bool {
    kind.ends_with(".glsl")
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

    // A look: a name, a .cube file, or settings of its own.
    fn look(&mut self, place: &str, look: Option<&Value>) {
        let Some(look) = look.filter(|look| truthy(Some(look))) else { return };
        match serde_json::from_value::<LookSpec>(look.clone()) {
            Err(_) => self.error(format!("{place}look is a name, a .cube file, or settings: {}.", video::LOOK_SETTINGS)),
            Ok(spec) => {
                if let Some(lut) = spec.lut() {
                    self.file(&format!("{place}look"), Some(&json!(lut)));
                }
                if let Err(error) = spec.look() {
                    self.error(format!("{place}{error}"));
                }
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
        if truthy(layer.get("blend")) && layer["blend"].as_str().and_then(Blend::named).is_none() {
            let names: Vec<&str> = Blend::NAMES.iter().map(|(n, _)| *n).collect();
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
        self.look(&format!("{place}: "), scene.get("look"));
        if let Some(transition) = scene.get("transition").filter(|t| !t.is_null())
            && serde_json::from_value::<TransitionSpec>(transition.clone()).is_err()
        {
            self.error(format!("{place}: transition is a name like \"fade\", or {{\"type\": \"fade\", \"duration\": 0.5}} (it is {}).", shown(Some(transition))));
        }
        if let Some(Cut { kind, duration, .. }) = transition_of(&timing_of(scene)) {
            if n == 0 {
                self.error(format!("{place}: the first scene has nothing to transition from. Remove its transition."));
            }
            if is_own_transition(&kind) {
                if !Path::new(&path_from(self.base, &kind)).is_file() {
                    self.error(format!("{place}: file not found: {kind} (its transition)"));
                }
            } else if !TRANSITIONS.contains(&kind.as_str()) && !is_gpu_transition(&kind) {
                self.error(format!(
                    "{place}: unknown transition \"{kind}\". Transitions: {}, any GPU transition from {CLI} fx list, or your own .glsl file",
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
    check.look("", get("look"));
    check.number("movie", movie, "motionBlur", |v| (0.0..=1.0).contains(&v), "is how long the shutter is open, as a part of a frame: 0 (sharp) to 1, normally 0.5");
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
            .and_then(|effects| effects.check());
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

// ---------- Composing ----------
// A film is composed on the graphics chip, in light (core/gpu.rs), and encoded once. It is made in parts, one for each
// scene, a few at the same time: a part starts where its scene stands alone and ends when the transition into the next
// scene is over. Parts are kept in the cache and joined without encoding again, so changing one scene makes one part.
//
// A frame, from the bottom up: footage → its look and film effects → text overlays → layers → fx → the transition to the
// next scene → letterbox → captions → the film's layers → the film's fx → dithered video.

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
    look: Look,            // the film's look, on footage
    effects: Effects,      // the film's effects: footage takes them, but the letterbox frames the whole film
    shutter: f64,          // how long the shutter is open, as a part of a frame (motion blur of moving layers)
    codec: Codec,
    quality: Option<f64>, // the finished picture's CRF (default: the codec's own)
    as_given: bool,       // "master": "none": the mix is not made -14 LUFS or limited
    kbps: f64,            // the finished sound's bitrate (AAC, MP3)
    making: Vec<Mutex<()>>, // one for each scene: what it needs made first (a page, a depth map) is made once
}

fn is_footage(scene: &Scene) -> bool {
    scene.video.is_some() || scene.image.is_some()
}

// A look from the movie file, with its LUT's path made absolute.
fn read_look(look: &LookSpec, base: &str) -> Result<Look> {
    let look = look.look()?;
    Ok(Look { lut: look.lut.as_ref().map(|lut| path_from(base, lut)), ..look })
}

// What is done to a scene's picture. Footage (video and picture scenes) takes its own look, or else the film's, and the
// film's effects, all under the text. Titles, canvas, html and color scenes keep their exact (brand) colors, unless
// they have a look of their own, which then goes over their text too.
fn scene_look(scene: &Scene, ctx: &Ctx) -> Result<Option<Look>> {
    let own = scene.look.as_ref().map(|look| read_look(look, &ctx.base)).transpose()?;
    let look = if is_footage(scene) { Some(own.unwrap_or_else(|| ctx.look.clone()).with_effects(&ctx.effects)) } else { own };
    Ok(look.filter(|look| !look.is_plain()))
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

/// How the finished picture is encoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Codec {
    H264,
    Hevc,
    Hevc10,
    ProRes,
}

/// The codecs of `--codec`.
pub const CODECS: &[&str] = &["h264", "hevc", "hevc10", "prores"];

impl Codec {
    fn named(name: &str) -> Result<Codec> {
        Ok(match name {
            "h264" => Codec::H264,
            "hevc" => Codec::Hevc,
            "hevc10" => Codec::Hevc10,
            "prores" => Codec::ProRes,
            other => bail!("--codec is {} (not \"{other}\").", CODECS.join(", ")),
        })
    }

    // How frames are handed to the encoder.
    fn packing(self) -> Packing {
        match self {
            Codec::H264 | Codec::Hevc => Packing::Yuv420p,
            Codec::Hevc10 => Packing::Yuv420p10,
            Codec::ProRes => Packing::Yuv422p10,
        }
    }

    // The file a part and the finished picture are kept in.
    fn extension(self) -> &'static str {
        if self == Codec::ProRes { "mov" } else { "mp4" }
    }
}

// The encoder's settings. Every part starts with a whole frame and stands on its own, so parts can be joined as they are.
// x264 "faster" at CRF 17 measured as sharp as "medium" at CRF 18 (SSIM 0.9905 vs 0.9895 on 1080p footage) in 57% of the
// time, with files about 10% bigger. HEVC is x265 "fast" at CRF 22, tagged hvc1 so Apple's players open it. ProRes is
// 422 HQ, for finishing in another program.
fn encoder(ctx: &Ctx) -> Vec<String> {
    let format = ctx.codec.packing().ffmpeg();
    let crf = |normal: &str, draft: &str| if ctx.draft { draft.to_string() } else { ctx.quality.map_or_else(|| normal.to_string(), num) };
    match ctx.codec {
        Codec::H264 => {
            let preset = if ctx.draft { "ultrafast" } else { FINAL_PRESET };
            strings!["-c:v", "libx264", "-preset", preset, "-crf", crf(FINAL_CRF, "28"), "-pix_fmt", format]
        }
        Codec::Hevc | Codec::Hevc10 => {
            // x265 at CRF 0 still loses detail: --quality 0 asks for its lossless mode.
            let lossless = if !ctx.draft && ctx.quality == Some(0.0) { ":lossless=1" } else { "" };
            let preset = if ctx.draft { "ultrafast" } else { "fast" };
            strings!["-c:v", "libx265", "-preset", preset, "-crf", crf("22", "30"), "-pix_fmt", format, "-tag:v", "hvc1", "-x265-params", format!("log-level=error:open-gop=0{lossless}")]
        }
        Codec::ProRes => strings!["-c:v", "prores_ks", "-profile:v", if ctx.draft { "0" } else { "3" }, "-vendor", "apl0", "-pix_fmt", format],
    }
}

// Sound at another speed (video's tempo_filter: atempo, kept in sync), ending in ","; "" for normal speed.
fn tempo_filter(speed: f64) -> String {
    if speed == 1.0 { String::new() } else { format!("{},", video::tempo_filter(speed)) }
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

// ---------- Fingerprints: what a part is made of ----------

// The files a layer uses, with their stamps.
fn layer_files(layer: &Layer, ctx: &Ctx) -> Result<Vec<String>> {
    [&layer.image, &layer.video, &layer.track].into_iter().flatten().map(|path| file_stamp(&ctx.base, path)).collect()
}

// The settings every picture of this render depends on.
fn render_key(ctx: &Ctx) -> Value {
    let mut key = json!({ "width": ctx.width, "height": ctx.height, "fps": ctx.fps, "draft": ctx.draft, "brand": ctx.brand, "shutter": ctx.shutter, "CACHE_VERSION": CACHE_VERSION });
    if ctx.resized {
        key["unit"] = json!(ctx.unit);
    }
    key
}

// Everything that changes how a scene looks. start: when it starts in the film (only a canvas that hears the music
// depends on it).
fn scene_key(scene: &Scene, start: f64, ctx: &Ctx) -> Result<Value> {
    let mut used: Vec<String> = [&scene.video, &scene.image, &scene.html, &scene.canvas].into_iter().flatten().cloned().collect();
    for page in [&scene.html, &scene.canvas].into_iter().flatten() {
        used_files(Path::new(&path_from(&ctx.base, page)), &mut used);
    }
    if let Some(effects) = fx_of(&scene.fx) {
        used.extend(fx_files(&effects));
    }
    let look = scene_look(scene, ctx)?;
    used.extend(look.iter().filter_map(|look| look.lut.clone()));
    let mut files = used.iter().map(|path| file_stamp(&ctx.base, path)).collect::<Result<Vec<_>>>()?;
    for layer in scene.layers.iter().flatten() {
        files.extend(layer_files(layer, ctx)?);
    }
    let music = match (&scene.canvas, &ctx.music) {
        (Some(script), Some(music)) if listens(&path_from(&ctx.base, script)) => json!({ "music": file_stamp(&ctx.base, music)?, "start": start }),
        _ => Value::Null,
    };
    // Its transition belongs to the part before it, and its sound is not in the picture.
    let seen = Scene { transition: None, volume: None, speech: None, ..scene.clone() };
    Ok(json!({ "scene": seen, "look": look, "files": files, "music": music }))
}

// Where everything is in the film, in whole frames.
struct Plan {
    starts: Vec<i64>, // where each scene starts
    counts: Vec<i64>, // how long it is
    cuts: Vec<Option<(Cut, i64)>>, // the transition into it, and how long that is
    total: i64,
}

impl Plan {
    fn new(movie: &Movie, lengths: &[f64], fps: f64) -> Plan {
        let frames = |seconds: f64| js_round(seconds * fps) as i64;
        let mut plan = Plan { starts: Vec::new(), counts: Vec::new(), cuts: Vec::new(), total: 0 };
        for (n, (scene, length)) in movie.scenes.iter().zip(lengths).enumerate() {
            let count = frames(*length).max(1);
            let cut = transition_of(scene).filter(|_| n > 0).map(|cut| { let long = frames(cut.duration).max(1); (cut, long) });
            let start = plan.total - cut.as_ref().map_or(0, |(_, long)| *long);
            plan.starts.push(start);
            plan.counts.push(count);
            plan.cuts.push(cut);
            plan.total = plan.total.max(start + count);
        }
        plan
    }

    // The frames part n makes: from where scene n stands alone to where the next one does.
    fn part(&self, n: usize) -> std::ops::Range<i64> {
        let edge = |n: usize| match n {
            0 => 0,
            n if n >= self.starts.len() => self.total,
            n => self.starts[n] + self.cuts[n].as_ref().map_or(0, |(_, long)| *long),
        };
        let first = (0..=n).map(edge).max().unwrap_or(0).min(self.total);
        first..edge(n + 1).clamp(first, self.total)
    }

    // The scenes on screen somewhere in these frames.
    fn scenes(&self, frames: &std::ops::Range<i64>) -> Vec<usize> {
        (0..self.starts.len()).filter(|&n| self.starts[n] < frames.end && self.starts[n] + self.counts[n] > frames.start).collect()
    }
}

// A fingerprint of everything in a part of the film.
fn part_key(movie: &Movie, frames: &std::ops::Range<i64>, plan: &Plan, captions: &[CaptionPainter], ctx: &Ctx) -> Result<String> {
    let mut scenes = Vec::new();
    for n in plan.scenes(frames) {
        let cut = plan.cuts[n].as_ref().filter(|(_, long)| plan.starts[n] + long > frames.start);
        let mut scene = json!({ "scene": scene_key(&movie.scenes[n], plan.starts[n] as f64 / ctx.fps, ctx)?, "at": plan.starts[n] - frames.start, "count": plan.counts[n], "cut": cut });
        if let Some((cut, _)) = cut.filter(|(cut, _)| is_own_transition(&cut.kind)) {
            scene["cutFile"] = json!(file_stamp(&ctx.base, &cut.kind)?);
        }
        scenes.push(scene);
    }
    // What lies over the whole film, where it is on screen in this part.
    let (from, to) = (frames.start as f64 / ctx.fps, frames.end as f64 / ctx.fps);
    let length = plan.total as f64 / ctx.fps;
    let mut layers = Vec::new();
    for layer in movie.layers.iter().flatten() {
        let start = layer.at.unwrap_or(0.0);
        let end = start + layer.duration.unwrap_or(length - start);
        if start < to && end > from {
            layers.push(json!({ "layer": layer, "files": layer_files(layer, ctx)?, "from": from, "end": end }));
        }
    }
    let effects = match fx_of(&movie.fx) {
        Some(effects) => json!({ "fx": effects, "files": fx_files(&effects).iter().map(|file| file_stamp(&ctx.base, file)).collect::<Result<Vec<_>>>()?, "from": from, "length": length }),
        None => Value::Null,
    };
    let said: Vec<Value> = captions.iter().map(|painter| painter.shown(from, to)).collect();
    let said = if said.iter().all(|shown| shown.as_array().is_some_and(Vec::is_empty)) { Value::Null } else { json!({ "captions": movie.captions, "shown": said }) };
    let recipe = json!({
        "render": render_key(ctx), "frames": frames.end - frames.start, "scenes": scenes, "letterbox": ctx.effects.frame(),
        "layers": layers, "fx": effects, "captions": said, "encoder": encoder(ctx),
    });
    Ok(fingerprint(json_text(&recipe)))
}

// ---------- Frames through ffmpeg, on threads of their own ----------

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

// Read at most `count` frames of `bytes` bytes from ffmpeg and send them on. Buffers that come back through `spare`
// are filled again (no new memory per frame). A failure is sent as the last item.
fn read_source(args: &[String], cwd: Option<&str>, bytes: usize, count: i64, frames: mpsc::SyncSender<Result<Vec<u8>>>, spare: mpsc::Receiver<Vec<u8>>) {
    let result = (|| -> Result<()> {
        let mut running = Running::start(args, cwd, false)?;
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

// Encode `count` frames as they arrive; each buffer goes back through `spare` once written.
// failed: the frames stopped coming because drawing them failed (the half-made file is not wanted).
fn write_frames(args: &[String], count: i64, frames: mpsc::Receiver<Vec<u8>>, spare: mpsc::Sender<Vec<u8>>, failed: &AtomicBool) -> Result<()> {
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

// ffmpeg's arguments to encode `count` composed frames from its input pipe.
fn writer_args(output: &str, count: i64, ctx: &Ctx) -> Vec<String> {
    let mut args = strings!["-hide_banner", "-loglevel", "error", "-y", "-f", "rawvideo", "-pix_fmt", ctx.codec.packing().ffmpeg()];
    args.extend(strings!["-s", format!("{}x{}", ctx.width, ctx.height), "-r", num(ctx.fps), "-color_range", "tv", "-colorspace", "bt709", "-i", "-"]);
    let mut rest = strings!["-an"];
    rest.extend(encoder(ctx));
    rest.extend(strings!["-frames:v", count, output]);
    args.extend(bt709(&rest));
    args
}

// ---------- Where pictures come from ----------

// How a video's frames come out of ffmpeg, and what their numbers mean. Colours are worked out on the graphics chip,
// from what the file says about itself (BT.709 when it says nothing), not by ffmpeg.
fn footage_format(stream: &Stream) -> Format {
    let kind = stream.pix_fmt.as_deref().unwrap_or("yuv420p");
    if ["rgb", "bgr", "gbr", "argb", "abgr", "pal8", "gray", "0rgb", "0bgr"].iter().any(|start| kind.starts_with(start)) {
        return Format::RGBA;
    }
    let deep = ["9", "10", "12", "14", "16"].iter().any(|bits| kind.contains(&format!("p{bits}"))) || kind.contains("p010") || kind.contains("p016");
    let packing = match (kind.contains("420") || kind.starts_with("nv12") || kind.starts_with("p01"), deep) {
        (true, false) => Packing::Yuv420p,
        (true, true) => Packing::Yuv420p10,
        (false, _) => Packing::Yuv444p10,
    };
    let is = |value: &Option<String>, names: &[&str]| value.as_deref().is_some_and(|value| names.contains(&value));
    let curve = match stream.color_transfer.as_deref() {
        Some("smpte2084") => Curve::Pq,
        Some("arib-std-b67") => Curve::Hlg,
        _ => Curve::Srgb,
    };
    let hdr = curve != Curve::Srgb;
    let matrix = if is(&stream.color_space, &["bt2020nc", "bt2020c"]) || (hdr && stream.color_space.is_none()) {
        Matrix::Bt2020
    } else if is(&stream.color_space, &["smpte170m", "bt470bg", "fcc"]) {
        Matrix::Bt601
    } else {
        Matrix::Bt709
    };
    let gamut = if is(&stream.color_primaries, &["bt2020"]) || (hdr && stream.color_primaries.is_none()) {
        Gamut::Bt2020
    } else if is(&stream.color_primaries, &["smpte432"]) {
        Gamut::P3
    } else {
        Gamut::Bt709
    };
    Format::video(packing, Colour { matrix, full: is(&stream.color_range, &["pc"]) || kind.starts_with("yuvj"), curve, gamut })
}

// HDR light (1.0 is white on paper, highlights go on to about 5) into what a normal screen shows: as it is up to 70%,
// then rolled off smoothly, colours kept (the mobius curve of shared's HDR_TO_SDR).
const ROLL_OFF: &str = "fn shade(uv: vec2f) -> vec4f {
  let c = see(source, uv);
  let x = max(c.r, max(c.g, c.b));
  if (x <= 0.7) { return c; }
  let peak = 1000.0 / 203.0;
  let a = -0.49 * (peak - 1.0) / (0.49 - 1.4 + peak);
  let b = (0.49 - 1.4 * peak + peak) / (peak - 1.0);
  let to = (b * b + 1.4 * b + 0.49) / (b - a) * (min(x, peak) + a) / (min(x, peak) + b);
  return vec4f(c.rgb * to / x, c.a);
}";

// A part of a picture (left, top, width, height in its own pixels, anywhere between them) at the frame's size, sharp
// (Catmull-Rom).
const VIEW: &str = "fn cubic(x: vec2f) -> vec2f {
  let v = abs(x);
  return select(select(vec2f(0.0), ((-0.5 * v + 2.5) * v - 4.0) * v + 2.0, v < vec2f(2.0)), (1.5 * v - 2.5) * v * v + 1.0, v < vec2f(1.0));
}
fn shade(uv: vec2f) -> vec4f {
  let last = vec2i(textureDimensions(source)) - 1;
  let at = n.part.xy + uv * n.part.zw - 0.5;
  let wide = max(n.part.zw / n.resolution, vec2f(1.0));
  let low = vec2i(ceil(at - 2.0 * wide));
  let high = vec2i(floor(at + 2.0 * wide));
  var sum = vec4f(0.0);
  var total = 0.0;
  for (var y = low.y; y <= high.y; y++) {
    for (var x = low.x; x <= high.x; x++) {
      let w = cubic((vec2f(f32(x), f32(y)) - at) / wide);
      sum += textureLoad(source, clamp(vec2i(x, y), vec2i(0), last), 0) * w.x * w.y;
      total += w.x * w.y;
    }
  }
  return vec4f(max(sum.rgb / total, vec3f(0.0)), 1.0);
}";

type Threads<'scope, 'env> = &'scope std::thread::Scope<'scope, 'env>;

// A picture that covers the whole frame.
fn whole(picture: &Picture, blend: Blend) -> gpu::Layer<'_> {
    gpu::Layer { blend, ..gpu::Layer::new(picture, Place::rect(0.0, 0.0, picture.width as f32, picture.height as f32)) }
}

// A video, decoded by ffmpeg on a thread of its own a few frames ahead.
struct Footage {
    frames: mpsc::Receiver<Result<Vec<u8>>>,
    spare: mpsc::Sender<Vec<u8>>,
    format: Format,
    size: (u32, u32),
    contain: bool, // the whole picture over a soft copy of itself, instead of filling the frame
    next: i64,     // the scene's frame that comes next out of `frames`
    shown: Option<Picture>,
}

// How a scene plays a video file.
struct Playing<'a> {
    file: &'a str,
    from: f64,
    reads: f64, // seconds of the file it plays; after them the last frame is held
    speed: f64,
    contain: bool,
    crop: Option<(String, String)>, // a filter that follows the subject, and the folder it runs in
}

impl Footage {
    // skip: how many of the scene's frames are not wanted; count: how many the scene has.
    fn open<'scope>(threads: Threads<'scope, '_>, play: Playing, skip: i64, count: i64, ctx: &Ctx) -> Result<Footage> {
        let probed = probe(play.file)?;
        let stream = probed.video().with_context(|| format!("{} has no picture.", play.file))?;
        let format = footage_format(stream);
        let mut size = (stream.width, stream.height);
        // Reading starts at the key frame before `from` (at times below 0): the frame on screen at `from` may have
        // begun before it, and is all there is when `to` comes before the next one.
        let mut filters = vec![format!("trim=end={}", num(round_to(play.reads, 4)))];
        let (crop, folder) = play.crop.unzip();
        filters.extend(crop);
        if play.speed != 1.0 {
            filters.push(format!("setpts=PTS/{}", num(play.speed)));
        }
        filters.push(fps_on_screen(ctx.fps));
        if skip > 0 {
            // A clip that is over before then still has a last frame to hold.
            filters.push(format!("tpad=stop=-1:stop_mode=clone,trim=start_frame={skip}"));
        }
        if folder.is_some() {
            size = (ctx.width, ctx.height);
            filters.push(format!("scale={}:{}:flags=lanczos+accurate_rnd+full_chroma_int", size.0, size.1));
        }
        if format.colour.full && format != Format::RGBA {
            filters.push("scale=in_range=pc:out_range=pc".into());
        }
        filters.push(format!("format={}", format.packing.ffmpeg()));
        let mut args = strings!["-hide_banner", "-loglevel", "error"];
        args.extend(strings!["-noaccurate_seek", "-ss", num(play.from), "-i", play.file]);
        args.extend(strings!["-map", format!("0:{}", stream.index), "-vf", filters.join(","), "-frames:v", count - skip, "-fps_mode", "passthrough", "-f", "rawvideo", "-"]);
        let bytes = format.packing.bytes(size.0, size.1);
        let (frames_in, frames) = mpsc::sync_channel(3);
        let (spare, spare_out) = mpsc::channel();
        threads.spawn(move || read_source(&args, folder.as_deref(), bytes, count - skip, frames_in, spare_out));
        Ok(Footage { frames, spare, format, size, contain: play.contain, next: skip, shown: None })
    }

    // The picture at the scene's frame n, filling the frame. A clip that is over holds its last frame.
    fn at(&mut self, n: i64, ctx: &Ctx) -> Result<Picture> {
        while self.next <= n || self.shown.is_none() {
            let Ok(frame) = self.frames.recv() else { break };
            let frame = frame?;
            if self.next >= n {
                let light = Picture::from_frame(&frame, self.size.0, self.size.1, &self.format)?;
                self.shown = Some(self.fitted(light, ctx)?);
            }
            let _ = self.spare.send(frame);
            self.next += 1;
        }
        self.shown.clone().context("A video scene has no frames: is its \"from\" after the end of the video?")
    }

    fn fitted(&self, light: Picture, ctx: &Ctx) -> Result<Picture> {
        let light = if self.format.colour.curve == Curve::Srgb { light } else { Shader::wgsl("roll off", ROLL_OFF, &["source"], &[])?.draw(light.width, light.height, &[&light], &[])? };
        let (w, h) = (ctx.width as f32, ctx.height as f32);
        let (across, down) = (w / light.width as f32, h / light.height as f32);
        // At a scale, in the middle of the frame, on whole pixels.
        let placed = |scale: f32| -> Result<(Picture, Place)> {
            let side = |n: u32| ((n as f32 * scale).round() as u32).max(1);
            let picture = light.resized(side(light.width), side(light.height))?;
            let place = Place::rect(((w - picture.width as f32) / 2.0).floor(), ((h - picture.height as f32) / 2.0).floor(), picture.width as f32, picture.height as f32);
            Ok((picture, place))
        };
        let (cover, place) = placed(across.max(down))?;
        if (cover.width, cover.height) == (ctx.width, ctx.height) {
            return Ok(cover);
        }
        let black = Picture::filled(ctx.width, ctx.height, [0.0, 0.0, 0.0, 1.0])?;
        let cover = gpu::compose(black.clone(), &[gpu::Layer::new(&cover, place)])?;
        if !self.contain {
            return Ok(cover);
        }
        let soft = cover.blurred(30.0 * w.min(h) / 1080.0)?;
        let (inside, place) = placed(across.min(down))?;
        gpu::compose(black, &[gpu::Layer { opacity: 0.6, ..whole(&soft, Blend::Normal) }, gpu::Layer::new(&inside, place)])
    }
}

// Pictures drawn on the processor (titles, lower thirds, canvas scenes), on a thread of their own a few frames ahead.
struct Drawing {
    frames: mpsc::Receiver<Result<Option<Vec<u8>>>>, // None: the same picture again
    next: i64,
    size: (u32, u32),
    shown: Option<Picture>,
}

impl Drawing {
    // draw: hands every frame from the first one on to what it is given; the first `skip` are not kept (a drawing may
    // build on what it drew before, so it always starts at its start).
    fn start<'scope>(threads: Threads<'scope, '_>, skip: i64, ctx: &Ctx, draw: impl FnOnce(graphics::EachFrame) -> Result<()> + Send + 'scope) -> Result<Drawing> {
        let (send, frames) = mpsc::sync_channel::<Result<Option<Vec<u8>>>>(3);
        // A big stack, like the main thread's: canvas scenes run JavaScript.
        std::thread::Builder::new().stack_size(16 << 20).spawn_scoped(threads, move || {
            let number = std::cell::Cell::new(0);
            let last = std::cell::RefCell::new(Vec::<u8>::new());
            let drawn = draw(&|pixels| {
                let n = number.replace(number.get() + 1);
                if n < skip {
                    return Ok(true);
                }
                let mut last = last.borrow_mut();
                let frame = if last.as_slice() == pixels {
                    None
                } else {
                    last.clear();
                    last.extend_from_slice(pixels);
                    Some(pixels.to_vec())
                };
                Ok(send.send(Ok(frame)).is_ok())
            });
            if let Err(error) = drawn {
                let _ = send.send(Err(error));
            }
        })?;
        Ok(Drawing { frames, next: skip, size: (ctx.width, ctx.height), shown: None })
    }

    fn at(&mut self, n: i64) -> Result<Option<&Picture>> {
        while self.next <= n {
            let Ok(frame) = self.frames.recv() else { break };
            if let Some(pixels) = frame? {
                self.shown = Some(Picture::from_frame(&pixels, self.size.0, self.size.1, &Format::SKIA)?);
            }
            self.next += 1;
        }
        Ok(self.shown.as_ref())
    }
}

// A picture with a slow camera move: its part seen at each moment, cut between the pixels, so it glides.
struct Still {
    picture: Picture,
    motion: String,
    view: (f64, f64), // the part seen without zoom, in the picture's pixels
    count: i64,
}

const MOVE_AMOUNT: f64 = 0.15; // how far a picture scene zooms or pans

impl Still {
    fn open(file: &str, motion: &str, count: i64, ctx: &Ctx) -> Result<Still> {
        let source = open_picture(file)?;
        let mut picture = Picture::from_frame(source.as_raw(), source.width(), source.height(), &Format::RGBA)?;
        let (w, h) = (f64::from(ctx.width), f64::from(ctx.height));
        let cover = |picture: &Picture| (f64::from(picture.width) / w).min(f64::from(picture.height) / h);
        // No bigger than the closest view needs, so each frame is a small step.
        let scale = (1.0 + MOVE_AMOUNT) / cover(&picture);
        if scale < 1.0 {
            let side = |n: u32| (js_round(f64::from(n) * scale) as u32).max(1);
            picture = picture.resized(side(picture.width), side(picture.height))?;
        }
        let cover = cover(&picture);
        Ok(Still { view: (w * cover, h * cover), picture, motion: motion.to_string(), count })
    }

    fn at(&self, n: i64, ctx: &Ctx) -> Result<Picture> {
        let (zoom, across, down) = picture::move_at(&self.motion, MOVE_AMOUNT, n as f64 / (self.count - 1).max(1) as f64);
        let (w, h) = (self.view.0 / zoom, self.view.1 / zoom);
        let left = (f64::from(self.picture.width) - self.view.0) / 2.0 + (self.view.0 - w) * across;
        let top = (f64::from(self.picture.height) - self.view.1) / 2.0 + (self.view.1 - h) * down;
        Shader::wgsl("view", VIEW, &["source"], &[("part", "vec4")])?.draw(ctx.width, ctx.height, &[&self.picture], &[("part", &[left as f32, top as f32, w as f32, h as f32])])
    }
}

// Where a scene's picture comes from.
enum Shot {
    Plain(Picture),
    Footage(Footage),
    Still(Still),
    Parallax(picture::Parallax, i64), // and how many frames its move takes
    Drawing(Drawing),
}

// Get scene n's picture going, from its frame `skip` on. part: the part of the film that asks (for file names).
fn open_shot<'scope, 'env>(threads: Threads<'scope, 'env>, movie: &'env Movie, n: usize, skip: i64, part: usize, plan: &'env Plan, ctx: &'env Ctx) -> Result<Shot> {
    let scene = &movie.scenes[n];
    let count = plan.counts[n];
    let duration = count as f64 / ctx.fps;
    if let Some(clip) = &scene.video {
        let clip = path_from(&ctx.base, clip);
        let (from, speed) = (scene.from.unwrap_or(0.0), scene.speed.unwrap_or(1.0));
        // One frame more than the scene, unless its `to` comes first.
        let reads = footage_read(scene, (count as f64 + 1.0) / ctx.fps);
        let mut crop = None;
        if scene.reframe.as_deref() == Some("follow") {
            // Follow the subject: crop to the movie's shape along its (cached) path, before the speed change.
            let folder = ctx.temp_file(&format!("follow-{part}-{n}"));
            fs::create_dir_all(&folder)?;
            let options = video::FollowOptions { from, to: from + reads, ..Default::default() };
            let _one = ctx.making[n].lock();
            crop = Some((video::follow_filter(&clip, &format!("{}:{}", ctx.width, ctx.height), &folder, &options)?.filter, folder));
        }
        let playing = Playing { file: &clip, from, reads, speed, contain: scene.fit.as_deref() == Some("contain"), crop };
        return Ok(Shot::Footage(Footage::open(threads, playing, skip, count, ctx)?));
    }
    if let Some(image) = &scene.image {
        let file = path_from(&ctx.base, image);
        let motion = scene.motion.as_deref().unwrap_or("zoom-in");
        if !motion.starts_with("parallax") {
            return Ok(Shot::Still(Still::open(&file, motion, count, ctx)?));
        }
        // "parallax" is a slow push in; "parallax-orbit", "parallax-pan-left", ... pick another 3D camera move.
        let motion = motion.strip_prefix("parallax-").unwrap_or("dolly");
        let map = ctx.cache_file(&format!("depth-{}.png", fingerprint(file_stamp("", &file)?)));
        let _one = ctx.making[n].lock();
        if !Path::new(&map).exists() {
            let partial = ctx.temp_file(&format!("depth-{part}-{n}.png"));
            picture::depth(&file, &partial)?;
            move_file(&partial, &map)?;
        }
        return Ok(Shot::Parallax(picture::Parallax::new(&file, &map, motion, 1.0, ctx.width, ctx.height)?, count));
    }
    if let Some(title) = &scene.title {
        let options = template_options(title, &scene.subtitle, duration, false, ctx);
        let layout = layout_at(&scene.layout, ctx);
        return Ok(Shot::Drawing(Drawing::start(threads, skip, ctx, move |each| graphics::title_frames(&options, &layout, each).map(|_| ()))?));
    }
    if let Some(html) = &scene.html {
        // Chrome renders a page into a working copy, kept while the page stays the same.
        let page = Scene { layers: None, text: None, look: None, fx: None, ..scene.clone() };
        let recipe = json!({ "page": scene_key(&page, 0.0, ctx)?, "render": render_key(ctx), "count": count });
        let file = ctx.cache_file(&format!("page-{}.mkv", fingerprint(json_text(&recipe))));
        let _one = ctx.making[n].lock();
        if !Path::new(&file).exists() {
            let partial = ctx.temp_file(&format!("page-{part}-{n}.mkv"));
            let options = graphics::RenderOptions { width: Some(ctx.width), height: Some(ctx.height), fps: Some(ctx.fps), duration, data: scene.data.clone(), ..Default::default() };
            graphics::render(&path_from(&ctx.base, html), &partial, &options)?;
            move_file(&partial, &file)?;
        }
        touch(&file)?;
        let playing = Playing { file: &file, from: 0.0, reads: (count as f64 + 1.0) / ctx.fps, speed: 1.0, contain: false, crop: None };
        return Ok(Shot::Footage(Footage::open(threads, playing, skip, count, ctx)?));
    }
    if let Some(script) = &scene.canvas {
        let script = path_from(&ctx.base, script);
        // A module that reacts to sound hears the movie's music from the moment this scene starts.
        let audio = match &ctx.music {
            Some(music) if listens(&script) => {
                let heard = ctx.temp_file(&format!("music-{part}-{n}.wav"));
                let start = round_to(plan.starts[n] as f64 / ctx.fps, 4);
                ffmpeg(&strings!["-ss", num(start), "-i", path_from(&ctx.base, music), "-af", format!("{AUDIO_FORMAT},apad"), "-t", num(duration), heard])?;
                Some(heard)
            }
            _ => None,
        };
        let options = graphics::CanvasOptions { width: ctx.width, height: ctx.height, fps: ctx.fps, duration, data: scene.data.clone(), brand: Some(ctx.brand.clone()), audio, ..Default::default() };
        return Ok(Shot::Drawing(Drawing::start(threads, skip, ctx, move |each| graphics::canvas_frames(&script, &options, each).map(|_| ()))?));
    }
    Ok(Shot::Plain(Picture::filled(ctx.width, ctx.height, gpu::colour(color_rgba(scene.color.as_deref().unwrap_or("black"))?))?))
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

// ---------- Layers ----------

// Where a scene's clip starts, how fast it plays and how it fits the frame, so tracked layers line up with it.
#[derive(Clone)]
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
    // drawn: it has see-through parts, which mix as the program that drew it meant them (see gpu's Blend::Drawn).
    Picture { picture: Picture, drawn: bool },
    // A video: its frames (decoded ahead on their own thread) and how many have been shown.
    Video { frames: FramesAhead, picture: Option<Picture>, shown: i64 },
    // Text that moves: drawn once at its biggest, with room around it for its shadow. room: the whole picture's size
    // as a part of the text's own.
    Words { picture: Picture, room: (f64, f64) },
    // Text that stays where it is: drawn into the frame, as sharp as a title.
    Still(Picture),
}

// Where a layer is at one moment: its middle, size (pixels) and angle.
#[derive(Clone, Copy)]
struct Spot {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    angle: f64,
}

// A layer of a scene or of the film: opened when it first shows and let go of when it is over. A still text holds a
// picture as big as the frame (66 MB at 4K), and a film can have hundreds of them, one after another.
struct Slot<'a> {
    layer: &'a Layer,
    whole: f64, // how long the scene (or film) is
    clip: Option<ClipPlace>,
    drawer: Option<Drawer>,
}

impl<'a> Slot<'a> {
    fn new(layer: &'a Layer, whole: f64, clip: Option<ClipPlace>) -> Slot<'a> {
        Slot { layer, whole, clip, drawer: None }
    }

    // Draw the layer at `time` seconds into the scene (or film), if it is on screen then.
    fn draw(&mut self, under: Picture, time: f64, ctx: &Ctx) -> Result<Picture> {
        let (start, length) = layer_span(self.layer, self.whole);
        let t = time - start;
        if t < -1e-9 || t >= length - 1e-9 {
            self.drawer = None;
            return Ok(under);
        }
        let drawer = match &mut self.drawer {
            Some(open) => open,
            closed => closed.insert(Drawer::open(self.layer, self.whole, time, self.clip.clone(), ctx)?),
        };
        drawer.draw(under, time, ctx)
    }
}

// When a layer starts in its scene (or film), and how long it is there.
fn layer_span(layer: &Layer, whole: f64) -> (f64, f64) {
    let start = layer.at.unwrap_or(0.0);
    (start, layer.duration.unwrap_or(whole - start))
}

// A layer ready to draw: its picture on the graphics chip, video opened or text laid out.
struct Drawer {
    layer: Layer,
    content: Content,
    natural: (f64, f64), // the content's own width and height
    start: f64,
    length: f64,
    track: Option<TrackFile>,
    clip: Option<ClipPlace>,
}

// The layer moves (it has keys for its place, or follows something).
fn moves(layer: &Layer) -> bool {
    layer.track.is_some() || layer.keys.iter().flatten().any(|key| key.x.is_some() || key.y.is_some() || key.width.is_some() || key.scale.is_some() || key.rotate.is_some())
}

// The biggest a layer's value gets.
fn most(layer: &Layer, name: &str, fallback: f64) -> f64 {
    layer.keys.iter().flatten().filter_map(|key| key_value(key, name)).reduce(f64::max).unwrap_or(fallback)
}

// A layer's text style with the brand's fonts and this render's size. "heading" and "body" are the brand's fonts, and
// "primary", "accent", "text" and "background" its colors, as in canvas scenes.
fn words_style(layer: &Layer, ctx: &Ctx) -> TextStyle {
    let mut style = layer.style.clone().unwrap_or_default();
    let fonts = &ctx.brand.fonts;
    style.font = Some(match style.font.as_deref() {
        None | Some("heading") => fonts.heading.clone(),
        Some("body") => fonts.body.clone(),
        Some(other) => other.to_string(),
    });
    let colors = &ctx.brand.colors;
    for color in [&mut style.color, &mut style.stroke, &mut style.box_color, &mut style.shadow_color] {
        let named = match color.as_deref() {
            Some("primary") => &colors.primary,
            Some("accent") => &colors.accent,
            Some("text") => &colors.text,
            Some("background") => &colors.background,
            _ => continue,
        };
        *color = Some(named.clone());
    }
    style.weight = style.weight.or(Some(Weight::Number(800.0)));
    style.color = style.color.or_else(|| Some("#FFFFFF".into()));
    style.shadow = Some(style.shadow.unwrap_or(12.0) * ctx.unit);
    style.size = Some(style.size.unwrap_or(72.0) * ctx.unit);
    style.align = Some("center".into());
    for value in [&mut style.max_width, &mut style.stroke_width, &mut style.padding, &mut style.letter_spacing] {
        *value = value.map(|v| v * ctx.unit);
    }
    style
}

impl Drawer {
    // Get a layer ready. whole: how long the scene (or film) is; first: the moment of it that is drawn first.
    fn open(layer: &Layer, whole: f64, first: f64, clip: Option<ClipPlace>, ctx: &Ctx) -> Result<Drawer> {
        let w = f64::from(ctx.width);
        let (start, length) = layer_span(layer, whole);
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
        let mut drawer = Drawer { layer: layer.clone(), content: Content::Still(Picture::filled(1, 1, [0.0; 4])?), natural: (1.0, 1.0), start, length, track, clip };
        let widest = most(layer, "width", layer.width.unwrap_or(0.3)) * w * most(layer, "scale", layer.scale.unwrap_or(1.0));
        if let Some(image) = &layer.image {
            let source = open_picture(&path_from(&ctx.base, image))?;
            let drawn = source.pixels().any(|pixel| pixel.0[3] < 255);
            let mut picture = Picture::from_frame(source.as_raw(), source.width(), source.height(), &Format::RGBA)?;
            drawer.natural = (f64::from(source.width()), f64::from(source.height()));
            // No bigger than it is ever shown.
            let scale = widest / drawer.natural.0;
            if scale < 1.0 {
                let side = |n: u32| (js_round(f64::from(n) * scale) as u32).max(1);
                picture = picture.resized(side(picture.width), side(picture.height))?;
            }
            drawer.content = Content::Picture { picture, drawn };
        } else if let Some(clip) = &layer.video {
            let file = path_from(&ctx.base, clip);
            let details = clip_info(&file)?;
            let frame_width = (js_round(layer.width.unwrap_or(0.3) * w / 2.0) * 2.0).max(2.0);
            let frame_height = (js_round(frame_width * f64::from(details.height) / f64::from(details.width) / 2.0) * 2.0).max(2.0);
            // Frames before the first moment that is drawn are left out. A clip that is over by then holds its last frame.
            let skipped = ((first - start) * ctx.fps + 1e-6).floor().max(0.0);
            let from = layer.from.unwrap_or(0.0) + skipped / ctx.fps;
            let end = if details.picture_duration > 0.0 { details.picture_duration } else { details.duration };
            let options = FrameOptions {
                fps: Some(ctx.fps),
                start: Some(from.min((end - 0.25 / details.fps.max(1.0)).max(0.0))),
                on_screen: true,
                width: Some(frame_width as u32),
                height: Some(frame_height as u32),
                ..Default::default()
            };
            drawer.natural = (frame_width, frame_height);
            drawer.content = Content::Video { frames: read_frames(&file, &options)?.ahead(3), picture: None, shown: skipped as i64 - 1 };
        } else {
            let style = words_style(layer, ctx);
            let text = layer.text.clone().unwrap_or_default();
            let measured = measure_text(&text, &style);
            drawer.natural = (measured.width.max(1.0), measured.height.max(1.0));
            // Draw the text around the middle of a canvas, `scale` times its size.
            let write = |surface: &mut Surface, x: f64, y: f64, angle: f64, scale: f64| -> Result<Picture> {
                let canvas = surface.canvas();
                canvas.translate((x as f32, y as f32));
                canvas.rotate(angle as f32, None);
                canvas.scale((scale as f32, scale as f32));
                if let Some(c) = layer.crop.filter(|c| *c != Crop::default()) {
                    let (w, h) = (measured.width as f32, measured.height as f32);
                    let shown = Rect::new(w * (c.left as f32 - 0.5), h * (c.top as f32 - 0.5), w * (0.5 - c.right as f32), h * (0.5 - c.bottom as f32));
                    canvas.clip_rect(shown, None, true);
                }
                draw_text(canvas, &text, 0.0, -measured.height / 2.0, &style)?;
                let pixels = surface.peek_pixels().context("Could not read a text layer.")?;
                Picture::from_frame(pixels.bytes().context("Could not read a text layer.")?, pixels.width() as u32, pixels.height() as u32, &Format::SKIA)
            };
            if moves(layer) {
                // Room around the text for its shadow and outline.
                let margin = style.size.unwrap_or(72.0) + style.shadow.unwrap_or(0.0) * 3.0 + style.stroke_width.unwrap_or(0.0) * 2.0;
                let (wide, high) = (measured.width + 2.0 * margin, measured.height + 2.0 * margin);
                // Text too long for a picture on the chip is drawn smaller and stretched.
                let scale = most(layer, "scale", layer.scale.unwrap_or(1.0)).max(0.05).min(8192.0 / wide.max(high));
                let mut surface = new_surface((wide * scale).ceil() as u32, (high * scale).ceil() as u32)?;
                let (sw, sh) = (f64::from(surface.width()), f64::from(surface.height()));
                let picture = write(&mut surface, sw / 2.0, sh / 2.0, 0.0, scale)?;
                drawer.content = Content::Words { picture, room: (sw / scale / drawer.natural.0, sh / scale / drawer.natural.1) };
            } else {
                let spot = drawer.spot(start, ctx);
                drawer.content = Content::Still(write(&mut new_surface(ctx.width, ctx.height)?, spot.x, spot.y, spot.angle, spot.width / drawer.natural.0)?);
            }
        }
        Ok(drawer)
    }

    // Where it is at `time` seconds into the scene (or film).
    fn spot(&self, time: f64, ctx: &Ctx) -> Spot {
        let layer = &self.layer;
        let t = time - self.start;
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
            let clip = self.clip.as_ref();
            let found = tracked_box(track, clip.map_or(time, |c| c.from + time * c.speed), ctx, clip.and_then(|c| c.fit.as_deref()));
            x += found.x + found.width / 2.0;
            y += match layer.anchor.as_deref().unwrap_or("top") {
                "top" => found.y - height / 2.0 - big_h * 0.02,
                "bottom" => found.y + found.height + height / 2.0 + big_h * 0.02,
                _ => found.y + found.height / 2.0,
            };
        }
        Spot { x, y, width, height, angle: value_at(keys, "rotate", t, layer.rotate.unwrap_or(0.0)) }
    }

    // The places it goes through while the shutter is open: one when it (almost) stands still.
    fn spots(&self, time: f64, ctx: &Ctx) -> Vec<Spot> {
        let now = self.spot(time, ctx);
        if ctx.shutter <= 0.0 || !moves(&self.layer) {
            return vec![now];
        }
        let half = ctx.shutter / ctx.fps / 2.0;
        let end = self.start + self.length;
        let moment = |part: f64| self.spot((time - half + 2.0 * half * part).clamp(self.start, end), ctx);
        let (a, b) = (moment(0.0), moment(1.0));
        let reach = b.width.max(b.height) / 2.0;
        let far = (a.x - b.x).hypot(a.y - b.y) + (a.width - b.width).abs().max((a.height - b.height).abs()) / 2.0 + (a.angle - b.angle).abs().to_radians() * reach;
        // A jump (two keys at one moment) is a cut, not a move.
        if far < 1.0 || far > 0.25 * f64::from(ctx.width.max(ctx.height)) {
            return vec![now];
        }
        let count = (far / 1.5).ceil().clamp(2.0, 48.0) as usize;
        (0..count).map(|k| moment((k as f64 + 0.5) / count as f64)).collect()
    }

    // Draw the layer at `time` seconds into the scene (or film).
    fn draw(&mut self, under: Picture, time: f64, ctx: &Ctx) -> Result<Picture> {
        let t = time - self.start;
        let mut opacity = value_at(&self.layer.keys, "opacity", t, self.layer.opacity.unwrap_or(1.0));
        if let Some(fade_in) = self.layer.fade_in.filter(|f| *f != 0.0) {
            opacity *= (t / fade_in).clamp(0.0, 1.0);
        }
        if let Some(fade_out) = self.layer.fade_out.filter(|f| *f != 0.0) {
            opacity *= ((self.length - t) / fade_out).clamp(0.0, 1.0);
        }
        // A video layer moves on even while it is see-through, so it stays in time.
        if let Content::Video { frames, picture, shown } = &mut self.content {
            let wanted = (t * ctx.fps + 1e-6).floor() as i64;
            while *shown < wanted {
                let Some(next) = frames.next().transpose()? else { break };
                *shown += 1;
                if *shown == wanted || picture.is_none() {
                    *picture = Some(Picture::from_frame(&next.pixels, next.width, next.height, &Format::RGBA)?);
                }
                frames.recycle(next.pixels);
            }
        }
        if opacity <= 0.0 {
            return Ok(under);
        }
        let (picture, room, drawn) = match &self.content {
            Content::Still(picture) => {
                let layer = gpu::Layer { opacity: opacity.min(1.0) as f32, ..whole(picture, self.blend(true)) };
                return gpu::compose(under, &[layer]);
            }
            Content::Picture { picture, drawn } => (picture, (1.0, 1.0), *drawn),
            Content::Video { picture: Some(picture), .. } => (picture, (1.0, 1.0), false),
            Content::Video { picture: None, .. } => return Ok(under),
            Content::Words { picture, room } => (picture, *room, true),
        };
        let mut spots = self.spots(time, ctx);
        // What stands still sits on whole pixels: sharp.
        if !moves(&self.layer) && spots[0].angle == 0.0 {
            let spot = &mut spots[0];
            let (left, top) = ((spot.x - spot.width / 2.0).round(), (spot.y - spot.height / 2.0).round());
            (spot.width, spot.height) = (spot.width.round().max(1.0), spot.height.round().max(1.0));
            (spot.x, spot.y) = (left + spot.width / 2.0, top + spot.height / 2.0);
        }
        // Text is already cut where it was drawn.
        let crop = self.layer.crop.filter(|_| !matches!(self.content, Content::Words { .. })).unwrap_or_default();
        let part = [crop.left as f32, crop.top as f32, (1.0 - crop.left - crop.right) as f32, (1.0 - crop.top - crop.bottom) as f32];
        let places = spots.iter().map(|s| {
            let place = Place::around(s.x as f32, s.y as f32, (s.width * room.0) as f32, (s.height * room.1) as f32, s.angle as f32);
            // The part that is shown stays where it was.
            let row = |[a, b, c]: [f32; 3]| [a * part[2], b * part[3], a * part[0] + b * part[1] + c];
            Place { matrix: place.matrix.map(row) }
        });
        let layer = gpu::Layer { places: places.collect(), crop: part, opacity: opacity.min(1.0) as f32, ..gpu::Layer { blend: self.blend(drawn), ..gpu::Layer::new(picture, Place::rect(0.0, 0.0, 1.0, 1.0)) } };
        gpu::compose(under, &[layer])
    }

    // How it mixes with what is under it.
    fn blend(&self, drawn: bool) -> Blend {
        match self.layer.blend.as_deref().and_then(Blend::named).unwrap_or(Blend::Normal) {
            Blend::Normal if drawn => Blend::Drawn,
            blend => blend,
        }
    }
}

// ---------- Transitions ----------

// joEdit's own transitions (TRANSITIONS), with ffmpeg's names for them. Moves start and stop gently and are blurred as
// a camera would; fades mix light, as two films printed over each other.
struct Transition {
    shader: Shader,
    kind: usize,
}

impl Transition {
    fn new(name: &str) -> Result<Transition> {
        let kind = TRANSITIONS.iter().position(|known| *known == name).with_context(|| format!("Unknown transition \"{name}\"."))?;
        Ok(Transition { shader: Shader::wgsl("transition", TRANSITION, &["from_", "to_"], &[("kind", "int"), ("progress", "float"), ("open", "float")])?, kind })
    }

    // progress: 0 is all `from`, 1 all `to`; step: how far it goes in one frame.
    fn draw(&self, from: &Picture, to: &Picture, progress: f64, step: f64, ctx: &Ctx) -> Result<Picture> {
        self.shader.draw(from.width, from.height, &[from, to], &[("kind", &[self.kind as f32]), ("progress", &[progress as f32]), ("open", &[(step * ctx.shutter) as f32])])
    }
}

// Enough of a transition's shader for each kind, in the order of TRANSITIONS.
const TRANSITION: &str = "
fn random(p: vec2f) -> f32 { return fract(52.9829189 * fract(dot(p, vec2f(0.06711056, 0.00583715)))); }
fn hash(p: vec2f) -> f32 { return fract(sin(dot(p, vec2f(12.9898, 78.233))) * 43758.5453); }
fn A(uv: vec2f) -> vec4f { return see(from_, uv); }
fn B(uv: vec2f) -> vec4f { return see(to_, uv); }
fn inside(uv: vec2f) -> bool { return all(uv >= vec2f(0.0)) && all(uv <= vec2f(1.0)); }
// The new picture where `at` (0 to 1) has been reached, with a soft edge this wide.
fn sweep(uv: vec2f, at: f32, p: f32, soft: f32) -> vec4f {
  return mix(A(uv), B(uv), smoothstep(-soft, 0.0, p * (1.0 + soft) - soft - at + 0.0001));
}
// Both pictures on one strip that moves by `way` (in frames).
fn slide(uv: vec2f, way: vec2f, p: f32) -> vec4f {
  let at = uv - way * p;
  if (inside(at)) { return A(at); }
  return B(at + way);
}
fn moment(uv: vec2f, p: f32) -> vec4f {
  let size = n.resolution;
  let middle = uv - 0.5;
  let round_ = length(middle * size) / length(size * 0.5);
  switch (n.kind) {
    case 1, 2: { // fadeblack, fadewhite
      let through = vec4f(vec3f(select(1.0, 0.0, n.kind == 1)), 1.0);
      return mix(mix(A(uv), through, smoothstep(0.0, 0.5, p)), B(uv), smoothstep(0.5, 1.0, p));
    }
    case 3: { let at = hash(floor(uv * size / max(size.y / 540.0, 1.0))); return mix(A(uv), B(uv), smoothstep(at - 0.06, at + 0.06, p * 1.12 - 0.06)); } // dissolve
    case 4: { return sweep(uv, 1.0 - uv.x, p, 0.002); }  // wipeleft
    case 5: { return sweep(uv, uv.x, p, 0.002); }
    case 6: { return sweep(uv, 1.0 - uv.y, p, 0.002); }
    case 7: { return sweep(uv, uv.y, p, 0.002); }
    case 8: { return slide(uv, vec2f(-1.0, 0.0), p); }   // slideleft
    case 9: { return slide(uv, vec2f(1.0, 0.0), p); }
    case 10: { return slide(uv, vec2f(0.0, -1.0), p); }
    case 11: { return slide(uv, vec2f(0.0, 1.0), p); }
    case 12: { return sweep(uv, 1.0 - uv.x, p, 0.6); }   // smoothleft
    case 13: { return sweep(uv, uv.x, p, 0.6); }
    case 14: { return sweep(uv, 1.0 - uv.y, p, 0.6); }
    case 15: { return sweep(uv, uv.y, p, 0.6); }
    case 16: { return sweep(uv, round_, p, 0.05); }      // circleopen
    case 17: { return sweep(uv, 1.0 - round_, p, 0.05); }
    case 18: { // circlecrop
      let hole = abs(1.0 - 2.0 * p);
      let shown = select(B(uv), A(uv), p < 0.5);
      return mix(vec4f(0.0, 0.0, 0.0, 1.0), shown, 1.0 - smoothstep(hole - 0.004, hole, round_));
    }
    case 19: { // rectcrop
      let hole = abs(1.0 - 2.0 * p);
      return select(vec4f(0.0, 0.0, 0.0, 1.0), select(B(uv), A(uv), p < 0.5), all(abs(middle) * 2.0 < vec2f(hole)));
    }
    case 20: { return sweep(uv, 0.5 - atan2(middle.x * size.x, middle.y * size.y) / 6.2831853, p, 0.02); } // radial
    case 21: { // pixelize
      let cell = max(ceil(min(p, 1.0 - p) * 25.0) / 25.0 * min(size.x, size.y) * 0.1, 1.0);
      let at = (floor((uv - 0.5) * size / cell) + 0.5) * cell / size + 0.5;
      return mix(A(at), B(at), smoothstep(0.3, 0.7, p));
    }
    case 22: { // zoomin
      let near = 1.0 - 0.75 * smoothstep(0.0, 1.0, p);
      return mix(A(0.5 + middle * near), B(0.5 + middle * (1.0 + 0.12 * (1.0 - p))), smoothstep(0.35, 0.8, p));
    }
    case 23: { // hblur
      let wide = 0.25 * sin(3.14159265 * p);
      var sum = vec4f(0.0);
      let shift = random(uv * size);
      for (var i = 0; i < 24; i++) {
        let at = clamp(uv + vec2f(((f32(i) + shift) / 24.0 - 0.5) * wide, 0.0), vec2f(0.0), vec2f(1.0));
        sum += mix(A(at), B(at), p);
      }
      return sum / 24.0;
    }
    case 24: { let far = distance(toDisplay(A(uv).rgb), toDisplay(B(uv).rgb)) / 1.732; return mix(mix(A(uv), B(uv), smoothstep(far - 0.1, far, p)), B(uv), p); } // distance
    case 25: { let at = vec2f(uv.x, 0.5 + middle.y / max(1.0 - p, 0.0001)); if (inside(at)) { return A(at); } return B(uv); } // squeezeh
    case 26: { let at = vec2f(0.5 + middle.x / max(1.0 - p, 0.0001), uv.y); if (inside(at)) { return A(at); } return B(uv); }
    case 27: { return sweep(uv, 1.0 - (uv.x + uv.y) * 0.5, p, 0.4); }  // diagtl: towards the top left
    case 28: { return sweep(uv, (uv.x + uv.y) * 0.5, p, 0.4); }
    case 29: { return mix(A(uv), B(uv), step(fract(uv.x * 10.0), clamp(p * 2.0 - (1.0 - uv.x), 0.0, 1.0))); }  // hlslice
    case 30: { return mix(A(uv), B(uv), step(fract((1.0 - uv.x) * 10.0), clamp(p * 2.0 - uv.x, 0.0, 1.0))); }
    case 31: { let at = uv - vec2f(1.0 - p, 0.0); if (at.x >= 0.0) { return B(at); } return A(uv); }  // coverleft
    case 32: { let at = uv + vec2f(1.0 - p, 0.0); if (at.x <= 1.0) { return B(at); } return A(uv); }
    case 33: { let at = uv + vec2f(p, 0.0); if (at.x <= 1.0) { return A(at); } return B(uv); }         // revealleft
    case 34: { let at = uv - vec2f(p, 0.0); if (at.x >= 0.0) { return A(at); } return B(uv); }
    default: { return mix(A(uv), B(uv), p); }
  }
}
fn eased(p: f32) -> f32 { return p * p * p * (p * (p * 6.0 - 15.0) + 10.0); }
fn shade(uv: vec2f) -> vec4f {
  // A fade is even; what moves starts and stops gently.
  let still = n.kind <= 3 || n.kind == 21 || n.kind == 23 || n.kind == 24;
  if (still) { return moment(uv, n.progress); }
  let shift = random(uv * n.resolution);
  var sum = vec4f(0.0);
  for (var i = 0; i < 16; i++) {
    let p = n.progress + n.open * ((f32(i) + shift) / 16.0 - 0.5);
    sum += moment(uv, eased(clamp(p, 0.0, 1.0)));
  }
  return sum / 16.0;
}";

// A cut's transition, ready to draw: joEdit's own, or one of fx's.
enum Crossing {
    Own(Transition),
    Fx(fx::TransitionShader),
}

fn open_crossing(cut: &Cut, ctx: &Ctx) -> Result<Crossing> {
    if is_gpu_transition(&cut.kind) {
        let name = if is_own_transition(&cut.kind) { path_from(&ctx.base, &cut.kind) } else { cut.kind.clone() };
        return Ok(Crossing::Fx(fx::prepare_transition(&name, &fx::parse_set(cut.set.as_deref().unwrap_or(""))?)?));
    }
    Ok(Crossing::Own(Transition::new(&cut.kind)?))
}

// ---------- A scene, frame by frame ----------

// A chain of fx effects over a scene or the film.
struct Effecting {
    steps: Vec<fx::Step>,
    spec: Fx,
    length: f64,
}

impl Effecting {
    fn open(spec: &Option<FxSpec>, length: f64, ctx: &Ctx) -> Result<Option<Effecting>> {
        let Some(spec) = fx_of(spec) else { return Ok(None) };
        let lut = spec.lut.as_ref().map(|lut| path_from(&ctx.base, lut));
        let steps = fx::prepare_effects(&fx_names(&spec, &ctx.base), &fx_settings(&spec, ctx)?, lut.as_deref())?;
        Ok(Some(Effecting { steps, spec, length }))
    }

    fn draw(&self, picture: Picture, time: f64) -> Result<Picture> {
        let amount = value_at(&self.spec.keys, "amount", time, self.spec.amount.unwrap_or(1.0));
        fx::run_effects(&picture, &self.steps, fx::Moment { time, progress: (time / self.length).min(1.0), amount: Some(amount) })
    }
}

// A scene being drawn: its picture, its look, and what lies on it.
struct Stage<'a> {
    scene: &'a Scene,
    shot: Shot,
    look: Option<LookPainter>,
    texts: Vec<Option<Drawing>>, // each opens when it first shows
    layers: Vec<Slot<'a>>,
    effects: Option<Effecting>,
}

impl<'a> Stage<'a> {
    fn open<'scope>(threads: Threads<'scope, 'a>, movie: &'a Movie, n: usize, skip: i64, part: usize, plan: &'a Plan, ctx: &'a Ctx) -> Result<Stage<'a>> {
        let scene = &movie.scenes[n];
        let length = plan.counts[n] as f64 / ctx.fps;
        let clip = || scene.video.as_ref().map(|_| ClipPlace { from: scene.from.unwrap_or(0.0), speed: scene.speed.unwrap_or(1.0), fit: scene.fit.clone() });
        Ok(Stage {
            scene,
            shot: open_shot(threads, movie, n, skip, part, plan, ctx)?,
            look: scene_look(scene, ctx)?.map(|look| look.prepare(ctx.unit)).transpose()?,
            texts: scene.text.iter().flatten().map(|_| None).collect(),
            layers: scene.layers.iter().flatten().map(|layer| Slot::new(layer, length, clip())).collect(),
            effects: Effecting::open(&scene.fx, length, ctx)?,
        })
    }

    // The scene's frame n. Frames are asked for in order.
    fn at<'scope>(&mut self, threads: Threads<'scope, 'a>, n: i64, ctx: &'a Ctx) -> Result<Picture> {
        let time = n as f64 / ctx.fps;
        let mut picture = match &mut self.shot {
            Shot::Plain(picture) => picture.clone(),
            Shot::Footage(footage) => footage.at(n, ctx)?,
            Shot::Still(still) => still.at(n, ctx)?,
            Shot::Parallax(parallax, count) => parallax.at(n as f64 / *count as f64)?,
            Shot::Drawing(drawing) => drawing.at(n)?.context("A scene drew nothing.")?.clone(),
        };
        let graded = self.look.as_ref().filter(|_| is_footage(self.scene));
        if let Some(look) = graded {
            picture = look.draw(&picture, n as u64)?;
        }
        for (overlay, drawing) in self.scene.text.iter().flatten().zip(&mut self.texts) {
            let first = (overlay.at.unwrap_or(0.0) * ctx.fps - 1e-6).ceil() as i64;
            let duration = overlay.duration.unwrap_or(DEFAULT_DURATION);
            if n < first || n >= first + js_round(duration * ctx.fps).max(1.0) as i64 {
                *drawing = None;
                continue;
            }
            if drawing.is_none() {
                let options = template_options(&overlay.text, &overlay.subtitle, duration, true, ctx);
                let layout = layout_at(&overlay.layout, ctx);
                let title = overlay.style.as_deref() == Some("title");
                *drawing = Some(Drawing::start(threads, n - first, ctx, move |each| {
                    let drawn = if title { graphics::title_frames(&options, &layout, each) } else { graphics::lower_third_frames(&options, &layout, each) };
                    drawn.map(|_| ())
                })?);
            }
            if let Some(words) = drawing.as_mut().and_then(|drawing| drawing.at(n - first).transpose()).transpose()? {
                picture = gpu::compose(picture, &[whole(words, Blend::Drawn)])?;
            }
        }
        if let Some(look) = self.look.as_ref().filter(|_| graded.is_none()) {
            picture = look.draw(&picture, n as u64)?;
        }
        for layer in &mut self.layers {
            picture = layer.draw(picture, time, ctx)?;
        }
        if let Some(effects) = &self.effects {
            picture = effects.draw(picture, time)?;
        }
        Ok(picture)
    }
}

// ---------- A part of the film ----------

// Compose part n of the film and encode it. ahead: how many frames are on their way back from the graphics chip at once.
fn render_part(movie: &Movie, n: usize, plan: &Plan, words: &CaptionWords, output: &str, ahead: usize, ctx: &Ctx) -> Result<()> {
    let frames = plan.part(n);
    let count = frames.end - frames.start;
    let (done, to_encode) = mpsc::sync_channel::<Vec<u8>>(3);
    let (spare_out, spare) = mpsc::channel::<Vec<u8>>();
    let failed = AtomicBool::new(false);
    let args = writer_args(output, count, ctx);
    std::thread::scope(|threads| {
        let failed = &failed;
        let encoder = threads.spawn(move || write_frames(&args, count, to_encode, spare_out, failed));
        let drawn = (|| -> Result<()> {
            let mut reader = Reader::new(ctx.width, ctx.height, &Format::video(ctx.codec.packing(), Colour::VIDEO), ahead)?;
            let film_length = plan.total as f64 / ctx.fps;
            let mut stages: HashMap<usize, Stage> = HashMap::new();
            let mut crossings: HashMap<usize, Crossing> = HashMap::new();
            let mut captions = words.painters(ctx)?;
            let mut said: Vec<(Option<Picture>, Option<f64>)> = captions.iter().map(|_| (None, None)).collect();
            let mut layers: Vec<Slot> = movie.layers.iter().flatten().map(|layer| Slot::new(layer, film_length, None)).collect();
            let effects = Effecting::open(&movie.fx, film_length, ctx)?;
            for frame in frames.clone() {
                let time = frame as f64 / ctx.fps;
                // The scenes on screen, each over the ones before it.
                let mut film: Option<Picture> = None;
                for scene in plan.scenes(&(frame..frame + 1)) {
                    let at = frame - plan.starts[scene];
                    let stage = match stages.entry(scene) {
                        Entry::Occupied(open) => open.into_mut(),
                        Entry::Vacant(place) => place.insert(Stage::open(threads, movie, scene, at, n, plan, ctx)?),
                    };
                    let picture = stage.at(threads, at, ctx)?;
                    film = Some(match (film, &plan.cuts[scene]) {
                        (Some(under), Some((cut, long))) if at < *long => {
                            let crossing = match crossings.entry(scene) {
                                Entry::Occupied(open) => open.into_mut(),
                                Entry::Vacant(place) => place.insert(open_crossing(cut, ctx)?),
                            };
                            let progress = (at as f64 + 0.5) / *long as f64;
                            match crossing {
                                Crossing::Own(own) => own.draw(&under, &picture, progress, 1.0 / *long as f64, ctx)?,
                                Crossing::Fx(shader) => fx::run_transition(shader, &under, &picture, progress)?,
                            }
                        }
                        _ => picture,
                    });
                }
                stages.retain(|scene, _| plan.starts[*scene] + plan.counts[*scene] > frame + 1);
                let mut picture = video::letterboxed(film.context("A moment of the film has no scene.")?, ctx.effects.frame())?;
                for (painter, (shown, before)) in captions.iter_mut().zip(&mut said) {
                    match painter.at(time, *before)? {
                        CaptionPicture::Nothing => *shown = None,
                        CaptionPicture::Same => {}
                        CaptionPicture::New(pixels) => *shown = Some(Picture::from_frame(pixels, ctx.width, ctx.height, &Format::SKIA)?),
                    }
                    *before = Some(time);
                    if let Some(caption) = shown {
                        picture = gpu::compose(picture, &[whole(caption, Blend::Drawn)])?;
                    }
                }
                for layer in &mut layers {
                    picture = layer.draw(picture, time, ctx)?;
                }
                if let Some(effects) = &effects {
                    picture = effects.draw(picture, time)?;
                }
                if let Ok(used) = spare.try_recv() {
                    reader.recycle(used);
                }
                if let Some(bytes) = reader.read(&picture)?
                    && done.send(bytes).is_err()
                {
                    return Ok(()); // the encoder stopped: its error says why
                }
            }
            while let Some(bytes) = reader.last()? {
                if done.send(bytes).is_err() {
                    break;
                }
            }
            Ok(())
        })();
        failed.store(drawn.is_err(), Ordering::Relaxed);
        drop(done);
        let written = encoder.join().unwrap_or_else(|_| Err(anyhow!("The encoder thread failed.")));
        drawn.and(written)
    })
}

// How many parts are made at the same time: each keeps an encoder and the decoders busy, the graphics chip is shared.
fn parts_at_once() -> usize {
    let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    (cores / 4).clamp(1, 4)
}

// Make every part of the film that is not in the cache yet, a few at the same time. Answers the parts' files in order,
// and how many were there already.
fn render_parts(movie: &Movie, plan: &Plan, keys: &[Option<String>], words: &CaptionWords, ctx: &Ctx) -> Result<(Vec<String>, usize)> {
    let files: Vec<Option<String>> = keys.iter().map(|key| key.as_ref().map(|key| ctx.cache_file(&format!("part-{key}.{}", ctx.codec.extension())))).collect();
    let mut cached = 0;
    let mut wanted = Vec::new();
    for (n, file) in files.iter().enumerate() {
        match file {
            Some(file) if !Path::new(file).exists() => wanted.push((n, file)),
            Some(file) => {
                touch(file)?;
                cached += 1;
            }
            None => cached += 1, // two transitions in a row leave nothing of its own
        }
    }
    let count = movie.scenes.len();
    let (next, done) = (AtomicUsize::new(0), AtomicUsize::new(cached));
    let trouble: Mutex<Option<(usize, Error)>> = Mutex::new(None);
    if cached > 0 {
        job_progress(&format!("movie: {cached}/{count} scenes ready"));
    }
    // Parts made together keep the chip busy with one frame each. One on its own waits for the chip less with three, and
    // more than it needs would only hold memory.
    let at_once = parts_at_once().min(wanted.len());
    let ahead = if at_once > 1 { 1 } else { 3 };
    std::thread::scope(|scope| -> Result<()> {
        for _ in 0..at_once {
            // A big stack, like the main thread's: text is laid out here.
            std::thread::Builder::new().stack_size(16 << 20).spawn_scoped(scope, || {
                while let Some((n, file)) = wanted.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if trouble.lock().unwrap_or_else(PoisonError::into_inner).is_some() {
                        break;
                    }
                    // Encoded under a temporary name first, so an interrupted render leaves no broken file in the cache.
                    let partial = ctx.temp_file(&format!("part-{n}.{}", ctx.codec.extension()));
                    let made = render_part(movie, *n, plan, words, &partial, ahead, ctx).and_then(|()| move_file(&partial, file));
                    if let Err(error) = made {
                        // The first scene that failed is the one to tell about.
                        let mut trouble = trouble.lock().unwrap_or_else(PoisonError::into_inner);
                        if trouble.as_ref().is_none_or(|(first, _)| n < first) {
                            *trouble = Some((*n, error));
                        }
                        break;
                    }
                    job_progress(&format!("movie: {}/{count} scenes ready", done.fetch_add(1, Ordering::Relaxed) + 1));
                }
            })?;
        }
        Ok(())
    })?;
    if let Some((_, error)) = trouble.into_inner().unwrap_or_else(PoisonError::into_inner) {
        return Err(error);
    }
    Ok((files.into_iter().flatten().collect(), cached))
}

// The parts one after another in one file, copied as they are.
fn join_parts(files: &[String], output: &str, ctx: &Ctx) -> Result<()> {
    if let [only] = files {
        fs::copy(only, output)?;
        return Ok(());
    }
    let list = ctx.temp_file("parts.txt");
    fs::write(&list, files.iter().map(|file| concat_line(file)).collect::<Vec<_>>().join("\n"))?;
    ffmpeg(&strings!["-f", "concat", "-safe", "0", "-i", list, "-map", "0:v", "-c", "copy", output])
}

// ---------- Joining, sound and finishing ----------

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

// A stretch of the film's sound: ffmpeg's arguments to read it (none for silence), the filters that make it ready, and
// how long it crossfades with the stretch before it.
struct Stretch {
    input: Vec<String>,
    filters: String,
    cut: Option<f64>,
    length: f64,
}

impl Stretch {
    // The crossfade into it is over before the one out of it (as long as `next`) begins.
    fn stands_clear(&self, next: Option<f64>) -> bool {
        self.length + 1e-9 >= self.cut.unwrap_or(0.0) + next.unwrap_or(0.0)
    }
}

// How many stretches one ffmpeg joins: its files and filters are on the command line, which holds 32,767 characters on
// Windows, and it opens all those files at once.
const JOINED_AT_ONCE: usize = 24;

// Join stretches of sound into one file.
fn join_stretches(stretches: &[Stretch], output: &[String]) -> Result<()> {
    let mut args = Vec::new();
    let mut graph = String::new();
    let mut inputs = 0;
    for (n, stretch) in stretches.iter().enumerate() {
        if !stretch.input.is_empty() {
            args.extend(stretch.input.iter().cloned());
            graph += &format!("[{inputs}:a:0]");
            inputs += 1;
        }
        graph += &format!("{}[s{n}];", stretch.filters);
    }
    let mut joined = "[s0]".to_string();
    for (n, stretch) in stretches.iter().enumerate().skip(1) {
        graph += &match stretch.cut {
            Some(duration) => format!("{joined}[s{n}]acrossfade=d={}[a{n}];", num(round_to(duration, 6))),
            None => format!("{joined}[s{n}]concat=n=2:v=0:a=1[a{n}];"),
        };
        joined = format!("[a{n}]");
    }
    args.extend(strings!["-filter_complex", format!("{graph}{joined}anull[sound]"), "-map", "[sound]"]);
    args.extend_from_slice(output);
    ffmpeg(&args)
}

// The scenes' own sound as one file: video scenes as they sound, silence for the others, crossfading where the picture
// has a transition. Kept in the cache.
fn join_sound(movie: &Movie, lengths: &[f64], length: f64, ctx: &Ctx) -> Result<String> {
    let mut stretches: Vec<Stretch> = Vec::new();
    let mut recipe = Vec::new();
    let mut silent = false; // the last stretch is
    let cuts: Vec<Option<f64>> = movie.scenes.iter().map(|scene| transition_of(scene).map(|cut| cut.duration)).collect();
    for ((scene, long), cut) in movie.scenes.iter().zip(lengths).zip(&cuts) {
        let trimmed = |seconds: f64| format!("atrim=end={},asetpts=PTS-STARTPTS", num(round_to(seconds, 6)));
        let clip = scene.video.as_ref().filter(|_| scene.volume != Some(0.0)).map(|clip| path_from(&ctx.base, clip));
        match clip {
            Some(clip) if clip_info(&clip)?.has_audio => {
                let speed = scene.speed.unwrap_or(1.0);
                let (from, volume) = (scene.from.unwrap_or(0.0), scene.volume.unwrap_or(1.0));
                let reads = footage_read(scene, *long);
                recipe.push(json!([file_stamp("", &clip)?, from, reads, speed, volume]));
                let filters = format!("{}{AUDIO_FORMAT},volume={},apad,{}", tempo_filter(speed), num(volume), trimmed(*long));
                stretches.push(Stretch { input: strings!["-ss", num(from), "-t", num(round_to(reads, 4)), "-i", clip], filters, cut: *cut, length: *long });
                silent = false;
            }
            _ => {
                recipe.push(Value::Null);
                // Silent scenes in a row are one silence (unless a sound still fades out when the next one comes).
                match stretches.last_mut().filter(|last| silent && last.stands_clear(*cut)) {
                    Some(last) => last.length += long - cut.unwrap_or(0.0),
                    None => stretches.push(Stretch { input: Vec::new(), filters: String::new(), cut: *cut, length: *long }),
                }
                silent = true;
                if let Some(last) = stretches.last_mut() {
                    last.filters = format!("anullsrc=r=48000:cl=stereo,aformat=sample_fmts=fltp,{}", trimmed(last.length));
                }
            }
        }
    }
    let key = fingerprint(json_text(&json!({ "scenes": recipe, "lengths": lengths, "cuts": cuts, "CACHE_VERSION": CACHE_VERSION })));
    let file = ctx.cache_file(&format!("sound-{key}.wav"));
    if Path::new(&file).exists() {
        touch(&file)?;
        return Ok(file);
    }
    // A few at a time into longer stretches (in float samples, so nothing is lost), until few enough are left. Where the
    // crossfades into and out of a stretch overlap, the order matters: it goes on from what is joined so far.
    let mut files = 0;
    while stretches.len() > JOINED_AT_ONCE {
        let cuts: Vec<Option<f64>> = stretches.iter().map(|stretch| stretch.cut).collect();
        let mut longer = Vec::new();
        let mut few: Vec<Stretch> = Vec::new();
        for (n, stretch) in stretches.into_iter().enumerate() {
            if few.len() == JOINED_AT_ONCE {
                let file = ctx.temp_file(&format!("stretch-{files}.w64"));
                files += 1;
                join_stretches(&few, &strings!["-c:a", "pcm_f32le", file])?;
                let length = few.iter().map(|one| one.length).sum::<f64>() - few.iter().skip(1).filter_map(|one| one.cut).sum::<f64>();
                let joined = Stretch { input: strings!["-i", file], filters: "anull".into(), cut: few[0].cut, length };
                few.clear();
                if stretch.stands_clear(cuts.get(n + 1).copied().flatten()) { longer.push(joined) } else { few.push(joined) }
            }
            few.push(stretch);
        }
        longer.extend(few);
        stretches = longer;
    }
    let partial = ctx.temp_file("joined.wav");
    join_stretches(&stretches, &strings!["-c:a", "pcm_s16le", "-t", num(round_to(length, 4)), partial])?;
    move_file(&partial, &file)?;
    prune_cache(&ctx.cache, "sound", "wav", 6, &[])?;
    Ok(file)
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
    for old in cached_files(cache, prefix, extension)?.iter().skip(keep) {
        let _ = fs::remove_file(old);
        for extension in companions {
            let _ = fs::remove_file(Path::new(old).with_extension(extension));
        }
    }
    Ok(())
}

// The cache files named <prefix>-<key>.<extension>, the ones used last first.
fn cached_files(cache: &str, prefix: &str, extension: &str) -> Result<Vec<String>> {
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
    Ok(found.into_iter().map(|(_, file)| file).collect())
}

// Keep the cache small: the finished pictures used last (a draft and a final, say), the parts of a few versions of the
// film, and nothing of joEdit 3, whose working copies were big and are never read again.
fn tidy_cache(cache: &str, scenes: usize) -> Result<()> {
    for extension in ["mp4", "mov"] {
        prune_cache(cache, "picture", extension, 3, &["json", "wav"])?;
        prune_cache(cache, "part", extension, scenes * 3 + 10, &[])?;
    }
    prune_cache(cache, "page", "mkv", scenes * 2 + 4, &[])?;
    prune_cache(cache, "scene", "mkv", 0, &[])?;
    prune_cache(cache, "overlap", "mkv", 0, &[])?;
    prune_cache(cache, "captions", "mov", 0, &[])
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

// The captions' words, by where they show. Captions at the bottom move to the top of the frame while a lower third is on
// screen (as TV subtitles do), so they never cover a name or its subtitle.
struct CaptionWords {
    places: Vec<(Vec<CaptionWord>, String)>, // the words, and "bottom", "center" or "top"
    options: CaptionsSpec,
    length: f64, // the film's
}

impl CaptionWords {
    fn new(movie: &Movie, words: &[CaptionWord], length: f64, lengths: &[f64]) -> CaptionWords {
        let options = caption_settings(movie);
        let position = options.position.clone().unwrap_or_else(|| "bottom".to_string());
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
        let places = [(kept, position), (moved, "top".to_string())].into_iter().filter(|(words, _)| !words.is_empty()).collect();
        CaptionWords { places, options, length }
    }

    // What draws them, one for each place.
    fn painters(&self, ctx: &Ctx) -> Result<Vec<CaptionPainter>> {
        let layout = caption_layout(&self.options, ctx.unit);
        let painter = |(words, position): &(Vec<CaptionWord>, String)| {
            let options = graphics::CaptionsOverlayOptions {
                width: ctx.width,
                height: ctx.height,
                fps: ctx.fps,
                duration: self.length,
                style: self.options.style,
                position: Some(position.clone()),
                brand: Some(ctx.brand.clone()),
                speaker_colors: self.options.speakers == Some(true),
            };
            CaptionPainter::new(words, &options, &layout)
        };
        self.places.iter().map(painter).collect()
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
    if picture.is_some() && matches!(ctx.codec, Codec::Hevc | Codec::Hevc10) && has_extension(output, &["mp4", "m4v", "mov"]) {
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

/// How `render` writes the film (its flags). By default: the movie's own size and fps, H.264 at joEdit's final
/// quality, AAC at 192 kbit/s.
#[derive(Debug, Clone, Default)]
pub struct RenderOptions {
    pub draft: bool,                // a third of the size, fast and rough
    pub sheet: Option<String>,      // a contact sheet of the result
    pub codec: Option<String>,      // one of CODECS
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
    let codec = Codec::named(options.codec.as_deref().unwrap_or("h264"))?;
    if codec == Codec::ProRes && !sound_only && !has_extension(output, &["mov", "mkv"]) {
        bail!("--codec prores goes in a .mov file.");
    }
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
    // A film that is only heard keeps the movie's timing, and draws nothing.
    let fps = options.fps.filter(|_| !sound_only).or(movie.fps).unwrap_or(30.0);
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
    // Drafts are a third of the size (kept even, as video needs).
    let draft = options.draft;
    let width = if draft { even(f64::from(full_width) / 3.0) } else { full_width };
    let height = if draft { even(f64::from(full_height) / 3.0) } else { full_height };
    let cache = path_string(Path::new(&base).join(".joedit-cache"));
    fs::create_dir_all(&cache)?;

    // Films are composed on a graphics chip: say so now when there is none, not halfway. (Unless this film's picture may
    // be finished already: then only its sound is made, which needs no chip.)
    if !sound_only && cached_files(&cache, "picture", codec.extension())?.is_empty() {
        gpu::gpu()?;
    }
    with_temp_dir(|temp| {
        let brand = load_brand(movie.brand.as_ref().map(|b| path_from(&base, b)).as_deref())?;
        let unit = f64::from(width) / f64::from(movie_width);
        let mut look = movie.look.as_ref().map(|look| read_look(look, &base)).transpose()?.unwrap_or_default();
        look.strength *= movie.look_strength.unwrap_or(1.0).clamp(0.0, 1.0);
        let mut ctx = Ctx {
            base: base.clone(),
            width,
            height,
            fps,
            draft,
            unit,
            resized: full_width != movie_width,
            brand,
            cache: cache.clone(),
            temp: path_string(temp),
            music: None,
            look,
            effects: movie.effects.clone().unwrap_or_default(),
            shutter: movie.motion_blur.unwrap_or(0.5),
            codec,
            quality: options.quality,
            as_given: movie.master.as_deref() == Some("none"),
            kbps: options.audio_bitrate.unwrap_or(192.0),
            making: movie.scenes.iter().map(|_| Mutex::new(())).collect(),
        };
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

        let length = film_length(&movie, &lengths);

        // 1. The scenes' own sound; and the voice-over when the captions show its words.
        let scene_sound = join_sound(&movie, &lengths, length, &ctx)?;
        let speak = || movie.voiceover.as_ref().map(|v| make_voiceover(v, &ctx)).transpose();
        let mut spoken = if captions_on(&movie) && !sound_only { speak()? } else { None };
        let spoken_first = spoken.is_some();
        let mut warnings = left_out;

        // 2. The picture's plan: every part of the film with a fingerprint of all that is in it. The finished picture is
        // cached too, so a change to only the music, voice-over level or sound effects mixes the sound again and no more.
        let plan = Plan::new(&movie, &lengths, fps);
        let mut words = Vec::new();
        if captions_on(&movie) && !sound_only {
            words = caption_words(&movie, &scene_sound, length, spoken.as_ref(), &ctx)?;
            let given = caption_settings(&movie).transcript.is_some();
            if let Some(last) = words.iter().map(|w| w.end).reduce(f64::max).filter(|end| given && *end > length + 0.5) {
                warnings.push(format!(
                    "The caption words go on to {}s but the film is {}s: is the transcript for this film? Words after the end are left out.",
                    num(round(last)),
                    num(round(length))
                ));
            }
        }
        let words = CaptionWords::new(&movie, &tidy_words(words, length), length, &lengths);
        let keys = if sound_only {
            Vec::new()
        } else {
            let painters = words.painters(&ctx)?;
            let key = |n: usize| Some(plan.part(n)).filter(|frames| !frames.is_empty()).map(|frames| part_key(&movie, &frames, &plan, &painters, &ctx)).transpose();
            (0..movie.scenes.len()).map(key).collect::<Result<Vec<_>>>()?
        };
        let picture_file = ctx.cache_file(&format!("picture-{}.{}", fingerprint(json_text(&keys)), codec.extension()));
        let moments_file = path_string(Path::new(&picture_file).with_extension("json"));
        let picture_cached = !sound_only && Path::new(&picture_file).exists();
        if !sound_only && !picture_cached {
            gpu::gpu()?;
        }

        // 3. The parts of the picture, a few at the same time; meanwhile the music, the voice-over and the mix.
        let mixed = ctx.temp_file("mix-final.wav");
        let mut tracks = movie.audio.clone().unwrap_or_default();
        let (cached, moments) = std::thread::scope(|scope| -> Result<(usize, Option<PictureMoments>)> {
            let helper = std::thread::Builder::new().stack_size(16 << 20);
            let (backing, spoken, tracks) = (&mut backing, &mut spoken, &mut tracks);
            let (movie, ctx, lengths, scene_sound, mixed, speak) = (&movie, &ctx, &lengths, &scene_sound, &mixed, &speak);
            let sounds = helper.spawn_scoped(scope, move || -> Result<()> {
                if let Some(music) = movie.music.as_ref().filter(|_| !music_first) {
                    *backing = Some(make_music(music, ctx)?);
                }
                if !spoken_first {
                    *spoken = speak()?;
                }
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
                mix_sound(movie, tracks, lengths, scene_sound, length, mixed, ctx)
            })?;
            let picture = (|| -> Result<(usize, Option<PictureMoments>)> {
                if sound_only {
                    return Ok((0, None));
                }
                let mut cached = movie.scenes.len();
                if picture_cached {
                    touch(&picture_file)?;
                } else {
                    let (parts, ready) = render_parts(movie, &plan, &keys, &words, ctx)?;
                    cached = ready;
                    job_progress("movie: finishing the picture");
                    let partial = ctx.temp_file(&format!("picture.{}", codec.extension()));
                    join_parts(&parts, &partial, ctx)?;
                    move_file(&partial, &picture_file)?; // only finished pictures go into the cache
                }
                // The picture's part of the check (every frame read) is saved with the cached picture.
                let moments = match read_json_as(&moments_file) {
                    Ok(moments) => moments,
                    Err(_) => {
                        let moments = picture_moments(&picture_file)?;
                        fs::write(&moments_file, json_text(&moments))?;
                        moments
                    }
                };
                Ok((cached, Some(moments)))
            })();
            let sounds = sounds.join().unwrap_or_else(|_| Err(anyhow!("Making the sound failed.")));
            let picture = picture?;
            sounds?;
            Ok(picture)
        })?;
        tidy_cache(&ctx.cache, movie.scenes.len())?;
        warnings.extend(spoken.iter().flat_map(|spoken| spoken.warnings.iter().map(|warning| format!("voiceover: {warning}"))));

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
            "rendered": if sound_only { 0 } else { movie.scenes.len() - cached },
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
                "render <movie.json> <output.mp4> [--draft] [--sheet sheet.png] [--codec h264|hevc|hevc10|prores] [--size WxH] [--fps N] [--quality CRF] [--audio-bitrate kbps]  (draft = a third of the size, fast, for checking; sheet = a contact sheet of the result; an .m4a, .wav or .mp3 output is the sound alone)",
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
