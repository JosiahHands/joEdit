//! Movie: renders a movie.json (scenes incl. canvas, ffmpeg and GPU transitions, text, layers with keyframes, blend
//! and tracking, fx, an audio mix with ducking, sfx, voiceover, music, captions with speaker colors, looks, beat
//! sync). Scenes and the finished picture are cached in .joedit-cache/ next to the movie file; --draft renders at
//! 1/3 size; --sheet writes a contact sheet; the result's check (joedit::cli::check) marks designed stills and silence.
//!
//! The movie file is checked as raw JSON (`validate` reports unknown keys and wrong types with hints), then read
//! into the typed `Movie` for rendering. Each scene is rendered once and cached, so changing one scene only
//! re-renders that scene.
//! CLI:     joedit movie <command> ...
//! Library: movie::render_movie

use crate::areas::graphics::{self, CaptionStyle, CaptionWord};
use crate::areas::look::{self, TrackPoint};
use crate::areas::sound::{self, Clip, MixOptions};
use crate::areas::video::{self, Effects};
use crate::areas::{fx, listen, music, picture, voice};
use crate::cli::{PictureMoments, Problem, check, picture_moments};
use crate::core::shared::*;
use sha2::{Digest, Sha256};
use skia_safe::canvas::SaveLayerRec;
use skia_safe::{BlendMode, FilterMode, MipmapMode, Paint, Rect, SamplingOptions};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};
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
    pub fade_in: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade_out: Option<f64>,
    #[serde(default, rename = "loop", skip_serializing_if = "Option::is_none")]
    pub repeat: Option<bool>, // repeat until the movie ends
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duck: Option<bool>, // turn down automatically while people speak (for music)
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

/// Burned-in captions: their look, a transcript to use, and a color per speaker.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CaptionsSpec {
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
    "video", "image", "title", "html", "canvas", "color", "duration", "from", "to", "volume", "fit", "speed", "reframe", "motion",
    "subtitle", "data", "look", "transition", "text", "layers", "fx",
];
const MOVIE_KEYS: &[&str] = &[
    "size", "fps", "brand", "look", "lookStrength", "effects", "fx", "layers", "scenes", "audio", "sfx", "captions", "voiceover", "music", "beatSync", "notes",
];
const TRACK_KEYS: &[&str] = &["file", "at", "volume", "from", "to", "fadeIn", "fadeOut", "loop", "duck", "pan", "reverb"];
const LAYER_KEYS: &[&str] = &[
    "image", "video", "text", "style", "from", "at", "duration", "x", "y", "width", "scale", "rotate", "opacity", "blend", "fadeIn", "fadeOut", "keys", "track", "anchor",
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
const CACHE_VERSION: u32 = 4; // bump to throw away old cached scenes after changing how scenes render

// A blend mode by name (TypeScript's BLENDS[name]).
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

// How many scenes render at the same time (each encode already uses several cores).
fn scenes_at_once() -> usize {
    let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    (cores / 4).clamp(1, 4)
}

// A path from the movie file, made absolute.
fn path_from(base: &str, path: &str) -> String {
    if Path::new(path).is_absolute() { path.to_string() } else { path_string(Path::new(base).join(path)) }
}

// A number as JavaScript's String(n) writes it (for filter graphs and file names): 3 → "3", 0.5 → "0.5".
fn num(n: f64) -> String {
    json_text(&n)
}

// The first 16 hex digits of the SHA-256 of some text: a short fingerprint for cache file names.
fn fingerprint(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))[..16].to_string()
}

// "path:size:modified" of a file, so a changed file changes the fingerprint.
fn file_stamp(base: &str, path: &str) -> Result<String> {
    let stats = fs::metadata(path_from(base, path)).with_context(|| format!("File not found: {path}"))?;
    let modified = stats.modified()?.duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64() * 1000.0).unwrap_or(0.0);
    Ok(format!("{path}:{}:{modified}", stats.len()))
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

// The effect names, trimmed (empty ones dropped).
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

// Settings as fx's --set text: "bloom.amount=0.5,grade.tint=#ff8800". An object works too.
fn fx_set(set: &Option<FxSet>) -> String {
    match set {
        None => String::new(),
        Some(FxSet::Text(text)) => text.clone(),
        Some(FxSet::Values(values)) => values
            .iter()
            .map(|(key, value)| match value {
                SetValue::Number(n) => format!("{key}={}", num(*n)),
                SetValue::Text(text) => format!("{key}={text}"),
                SetValue::Numbers(list) => format!("{key}={}", list.iter().map(|n| num(*n)).collect::<Vec<_>>().join(" ")),
            })
            .collect::<Vec<_>>()
            .join(","),
    }
}

// One value of a keyframe by name.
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
            None => video::info(&path_from(base, clip))?.duration,
        };
        return Ok((end - scene.from.unwrap_or(0.0)) / scene.speed.unwrap_or(1.0));
    }
    Ok(DEFAULT_DURATION)
}

// How long the film is: the scenes, minus the overlap of each transition.
fn film_length(movie: &Movie, lengths: &[f64]) -> f64 {
    lengths.iter().enumerate().map(|(n, length)| length - if n > 0 { transition_of(&movie.scenes[n]).map_or(0.0, |t| t.duration) } else { 0.0 }).sum()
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

// A raw scene's transition as (type, duration): a type name (0.5 s), or { type (default fade), duration (default 0.5) }.
fn raw_transition(scene: &Value) -> Option<(String, f64)> {
    let transition = scene.get("transition");
    if !truthy(transition) {
        return None;
    }
    let transition = transition?;
    Some(match transition.as_str() {
        Some(name) => (name.to_string(), 0.5),
        None => (
            transition.get("type").and_then(Value::as_str).unwrap_or("fade").to_string(),
            transition.get("duration").and_then(Value::as_f64).unwrap_or(0.5),
        ),
    })
}

// How long a raw scene lasts (scene_length for a scene that may have mistakes; None when its clip cannot be read).
fn raw_scene_length(scene: &Value, base: &str) -> Option<f64> {
    let number = |key: &str| scene.get(key).and_then(Value::as_f64);
    if let Some(duration) = number("duration").filter(|d| *d != 0.0) {
        return Some(duration);
    }
    if truthy(scene.get("video")) {
        let end = match number("to") {
            Some(to) => to,
            None => video::info(&path_from(base, scene["video"].as_str()?)).ok()?.duration,
        };
        return Some((end - number("from").unwrap_or(0.0)) / number("speed").unwrap_or(1.0));
    }
    Some(DEFAULT_DURATION)
}

// Collects the problems found in a movie.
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
        if truthy(f.get("lut")) {
            self.file(place, f.get("lut"));
        }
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
        for kind in ["image", "video", "track"] {
            if truthy(layer.get(kind)) {
                self.file(place, layer.get(kind));
            }
        }
        if truthy(layer.get("blend")) && layer["blend"].as_str().and_then(blend).is_none() {
            let names: Vec<&str> = BLENDS.iter().map(|(n, _)| *n).collect();
            self.error(format!("{place}: unknown blend \"{}\". Blends: {}.", shown(layer.get("blend")), names.join(", ")));
        }
        if truthy(layer.get("anchor")) && !["top", "center", "bottom"].contains(&layer["anchor"].as_str().unwrap_or("")) {
            self.error(format!("{place}: anchor is \"top\", \"center\" or \"bottom\"."));
        }
        let allowed: Vec<&str> = KEY_VALUES.iter().copied().filter(|v| *v != "amount").collect();
        self.keys(place, layer.get("keys"), &allowed);
    }

    // The items of an optional list (TypeScript's `(x ?? []).forEach`).
    fn items(value: Option<&Value>) -> Vec<Value> {
        value.and_then(Value::as_array).cloned().unwrap_or_default()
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
            match video::info(&path_from(self.base, scene["video"].as_str().unwrap_or(""))) {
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
        for kind in ["image", "html", "canvas"] {
            if truthy(scene.get(kind)) {
                self.file(&place, scene.get(kind));
            }
        }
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
        if truthy(scene.get("reframe")) && !is_model_installed("cutout") {
            self.error(format!("{place}: reframe \"follow\" finds the subject with the cutout model. Run: {CLI} install cutout"));
        }
        let motions = image_motions();
        if truthy(scene.get("motion")) && !motions.iter().any(|m| Some(m.as_str()) == scene["motion"].as_str()) {
            self.error(format!("{place}: unknown motion \"{}\". Motions: {}.", shown(scene.get("motion")), motions.join(", ")));
        }
        if scene.get("duration").is_some() && !number("duration").is_some_and(|d| d > 0.0) {
            self.error(format!("{place}: duration must be more than 0 seconds."));
        }
        if truthy(scene.get("look")) && scene["look"].as_str().and_then(video::look).is_none() {
            self.error(format!("{place}: unknown look \"{}\". Looks: {}.", shown(scene.get("look")), video::look_names().join(", ")));
        }
        if let Some((kind, duration)) = raw_transition(scene) {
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
                if let (Some(this), Some(before)) = (raw_scene_length(scene, self.base), raw_scene_length(&scenes[n - 1], self.base)) {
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
        }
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
    if let Some(size) = get("size")
        && !size.as_str().is_some_and(|s| regex::Regex::new(r"^\d+x\d+$").expect("size pattern").is_match(s))
    {
        check.error(format!("size: \"{}\" should look like \"1920x1080\" (wide), \"1080x1920\" (phone) or \"1080x1080\" (square).", shown(Some(size))));
    }
    if get("fps").is_some() && !get("fps").and_then(Value::as_f64).is_some_and(|fps| fps > 0.0 && fps <= 120.0) {
        check.error("fps: use a number like 24, 30 or 60.");
    }
    if truthy(get("brand")) {
        check.file("brand", get("brand"));
    }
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
        for kind in ["score", "file"] {
            if truthy(music.get(kind)) {
                check.file("music", music.get(kind));
            }
        }
        if truthy(music.get("score")) && !is_asset_installed("instruments") {
            check.error(format!("music: a score needs instrument sounds. Run: {CLI} install instruments"));
        }
        if truthy(music.get("song")) && !truthy(music["song"].get("prompt")) {
            check.error("music: a song needs a \"prompt\" describing the style.");
        }
        if truthy(music.get("song")) && !is_pack_installed("song") {
            check.error(format!("music: a song needs the song pack. Run: {CLI} install song"));
        }
    }
    if truthy(get("effects")) {
        let graph = serde_json::from_value::<Effects>(movie["effects"].clone())
            .map_err(Error::from)
            .and_then(|effects| video::effects_graph(&effects, "in", "out"));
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
    }
    for (n, effect) in Checker::items(get("sfx")).iter().enumerate() {
        if !effect.get("type").and_then(Value::as_str).is_some_and(|kind| sound::SFX_TYPES.contains(&kind)) {
            check.error(format!("sfx {}: unknown type \"{}\". Types: {}.", n + 1, shown(effect.get("type")), sound::SFX_TYPES.join(", ")));
        }
        if !effect.get("at").is_some_and(Value::is_number) {
            check.error(format!("sfx {}: add \"at\" (seconds from the start of the movie).", n + 1));
        }
    }
    if let Some(captions) = get("captions").filter(|c| c.is_object()) {
        if let Some(style) = captions.get("style")
            && !style.as_str().is_some_and(|s| CaptionStyle::parse(s).is_ok())
        {
            check.error(format!("captions: unknown style \"{}\". Styles: karaoke, pop, bold, minimal.", shown(Some(style))));
        }
        if truthy(captions.get("transcript")) {
            check.file("captions", captions.get("transcript"));
        }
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
        if truthy(voiceover.get("voice")) && voiceover["voice"].as_str().and_then(voice::voice).is_none() {
            check.error(format!("voiceover: unknown voice \"{}\". See: {CLI} voice voices", shown(voiceover.get("voice"))));
        }
        if truthy(voiceover.get("reverb")) && voiceover["reverb"].as_str().and_then(sound::room).is_none() {
            check.error(format!("voiceover: unknown reverb \"{}\". Rooms: {}.", shown(voiceover.get("reverb")), sound::room_names().join(", ")));
        }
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
    brand: Brand,
    cache: String,
    temp: String,
}

impl Ctx {
    fn temp_file(&self, name: &str) -> String {
        file_in(&self.temp, name)
    }
    fn cache_file(&self, name: &str) -> String {
        file_in(&self.cache, name)
    }
}

const AUDIO_FORMAT: &str = "aresample=48000,aformat=sample_fmts=fltp:channel_layouts=stereo";
const SILENCE: [&str; 4] = ["-f", "lavfi", "-i", "anullsrc=r=48000:cl=stereo"];

// Encoder settings. Drafts are fast and rough. The finished film (final) is slow and clean.
// Scenes and other working files (.mkv) are near-lossless, fast to write and read, with uncompressed sound.
// The finished picture is the one encode at final quality. Drafts are fast and small everywhere.
fn encoder(ctx: &Ctx, last: bool) -> Vec<String> {
    let (preset, crf) = if ctx.draft { ("ultrafast", "28") } else if last { ("medium", "18") } else { ("ultrafast", "8") };
    let mut args = strings!["-c:v", "libx264", "-preset", preset, "-crf", crf, "-pix_fmt", "yuv420p"];
    args.extend(if last { strings!["-c:a", "aac", "-b:a", "192k"] } else { strings!["-c:a", "pcm_s16le"] });
    args
}

// Sound at another speed (atempo takes 0.5 and up per step, so slow motion chains a few). "" for normal speed.
fn tempo_filter(speed: f64) -> String {
    if speed == 1.0 {
        return String::new();
    }
    let mut steps = Vec::new();
    let mut rest = speed;
    while rest < 0.5 {
        steps.push("atempo=0.5".to_string());
        rest /= 0.5;
    }
    steps.push(format!("atempo={}", num(round_to(rest, 4))));
    format!("{},", steps.join(","))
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

// A fingerprint of everything that changes how a scene looks, so unchanged scenes can be reused.
fn scene_key(scene: &Scene, duration: f64, ctx: &Ctx) -> Result<String> {
    let mut used: Vec<String> = [&scene.video, &scene.image, &scene.html, &scene.canvas].into_iter().flatten().cloned().collect();
    for layer in scene.layers.iter().flatten() {
        used.extend([&layer.image, &layer.video, &layer.track].into_iter().flatten().cloned());
    }
    if let Some(effects) = fx_of(&scene.fx) {
        used.extend(fx_files(&effects));
    }
    let files = used.iter().map(|path| file_stamp(&ctx.base, path)).collect::<Result<Vec<_>>>()?;
    // The transition is left out: it happens when scenes are joined, so changing it never re-renders a scene.
    let look = Scene { transition: None, ..scene.clone() };
    let recipe = json!({
        "scene": look, "duration": duration, "files": files, "width": ctx.width, "height": ctx.height, "fps": ctx.fps,
        "draft": ctx.draft, "brand": ctx.brand, "CACHE_VERSION": CACHE_VERSION,
    });
    Ok(fingerprint(&json_text(&recipe)))
}

// Scenes that use the GPU (fx, parallax) render on the thread that owns the GPU (OpenGL lives on one thread).
fn uses_gpu(scene: &Scene) -> bool {
    scene.fx.is_some() || scene.motion.as_deref().is_some_and(|m| m.starts_with("parallax"))
}

// The movie draws on the GPU somewhere: fx, a parallax picture or a GPU transition.
fn movie_uses_gpu(movie: &Movie) -> bool {
    movie.fx.is_some() || movie.scenes.iter().any(|scene| uses_gpu(scene) || transition_of(scene).is_some_and(|t| is_gpu_transition(&t.kind)))
}

// Start the GPU on this thread before any text is drawn on it: on macOS, raylib's window cannot open on a thread
// that has already loaded fonts (Skia's FontMgr); the program would abort.
fn start_gpu() -> Result<()> {
    fx::prepare_effects(&["invert".to_string()], &IndexMap::new(), None).map(|_| ())
}

// Render one scene into a segment: exact size, frame rate, length and stereo sound. Answers (file, cached).
fn render_scene(scene: &Scene, n: usize, duration: f64, ctx: &Ctx) -> Result<(String, bool)> {
    let output = ctx.cache_file(&format!("scene-{}.mkv", scene_key(scene, duration, ctx)?));
    if Path::new(&output).exists() {
        return Ok((output, true));
    }
    let (width, height, fps) = (ctx.width, ctx.height, ctx.fps);
    let mut inputs: Vec<String> = Vec::new();
    let mut graph = String::new();
    let mut work_folder: Option<String> = None; // ffmpeg runs here when a filter reads a file by name (reframe follow)

    // 1. The picture and sound of the scene.
    if let Some(clip) = &scene.video {
        let clip = path_from(&ctx.base, clip);
        let has_audio = video::info(&clip)?.has_audio && scene.volume != Some(0.0);
        let from = scene.from.unwrap_or(0.0);
        let speed = scene.speed.unwrap_or(1.0);
        inputs.extend(strings!["-ss", num(from), "-t", num(round_to(duration * speed, 4)), "-i", clip]);
        if !has_audio {
            inputs.extend(strings![SILENCE[0], SILENCE[1], SILENCE[2], SILENCE[3]]);
        }
        // Follow the subject: crop to the movie's shape along its (cached) path, before the speed change.
        let mut follow = String::new();
        if scene.reframe.as_deref() == Some("follow") {
            let folder = ctx.temp_file(&format!("follow-{n}"));
            fs::create_dir_all(&folder)?;
            let options = video::FollowOptions { from, to: from + duration * speed, ..Default::default() };
            follow = format!("{},", video::follow_filter(&clip, &format!("{width}:{height}"), &folder, &options)?.filter);
            work_folder = Some(folder);
        }
        let retime = if speed != 1.0 { format!("setpts=PTS/{},", num(speed)) } else { String::new() };
        // tpad holds the last frame if the clip is shorter than the scene.
        let fit = fit_filter(ctx, scene.fit.as_deref().unwrap_or("cover"));
        graph += &format!("[0:v]{follow}{retime}{fit},tpad=stop_mode=clone:stop_duration={}[base];", num(duration));
        graph += &if has_audio {
            format!("[0:a]{}{AUDIO_FORMAT},volume={},apad[a]", tempo_filter(speed), num(scene.volume.unwrap_or(1.0)))
        } else {
            format!("[1:a]{AUDIO_FORMAT}[a]")
        };
    } else {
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
        } else if let Some(image) = &scene.image {
            let options = picture::AnimateOptions {
                duration: Some(duration),
                motion: Some(scene.motion.clone().unwrap_or_else(|| "zoom-in".into())),
                width: Some(f64::from(width)),
                height: Some(f64::from(height)),
                fps: Some(fps),
                amount: None,
            };
            ffmpeg(&picture::animate_args(&path_from(&ctx.base, image), &made, &options)?.args)?;
        } else if let Some(title) = &scene.title {
            let options = graphics::TemplateOptions {
                text: title.clone(),
                subtitle: scene.subtitle.clone(),
                duration: Some(duration),
                width: Some(width),
                height: Some(height),
                fps: Some(fps),
                transparent: false,
                brand: Some(ctx.brand.clone()),
            };
            graphics::title(&made, &options)?;
        } else if let Some(html) = &scene.html {
            let options = graphics::RenderOptions {
                width: Some(width),
                height: Some(height),
                fps: Some(fps),
                duration,
                data: scene.data.clone(),
                ..Default::default()
            };
            graphics::render(&path_from(&ctx.base, html), &made, &options)?;
        } else if let Some(script) = &scene.canvas {
            let options = graphics::CanvasOptions {
                width,
                height,
                fps,
                duration,
                data: scene.data.clone(),
                brand: Some(ctx.brand.clone()),
                ..Default::default()
            };
            graphics::canvas(&path_from(&ctx.base, script), &made, &options)?;
        } else {
            let color = scene.color.as_deref().unwrap_or("black");
            let mut args = strings!["-f", "lavfi", "-i", format!("color=c={color}:s={width}x{height}:r={}:d={}", num(fps), num(duration))];
            args.extend(video_encoder(&made, false, false));
            args.push(made.clone());
            ffmpeg(&args)?;
        }
        inputs.extend(strings!["-i", made, SILENCE[0], SILENCE[1], SILENCE[2], SILENCE[3]]);
        graph += &format!("[0:v]{}[base];[1:a]{AUDIO_FORMAT}[a]", fit_filter(ctx, "cover"));
    }

    // 2. Text on top (rendered as see-through video, shown from `at` seconds into the scene).
    let mut label = "base".to_string();
    for (k, overlay) in scene.text.iter().flatten().enumerate() {
        let file = ctx.temp_file(&format!("text-{n}-{k}.mov"));
        let options = graphics::TemplateOptions {
            text: overlay.text.clone(),
            subtitle: overlay.subtitle.clone(),
            duration: Some(overlay.duration.unwrap_or(DEFAULT_DURATION)),
            width: Some(width),
            height: Some(height),
            fps: Some(fps),
            transparent: true,
            brand: Some(ctx.brand.clone()),
        };
        if overlay.style.as_deref() == Some("title") {
            graphics::title(&file, &options)?;
        } else {
            graphics::lower_third(&file, &options)?;
        }
        let index = inputs.iter().filter(|arg| *arg == "-i").count();
        inputs.extend(strings!["-itsoffset", num(overlay.at.unwrap_or(0.0)), "-i", file]);
        graph += &format!(";[{label}][{index}:v]overlay=0:0:eof_action=pass[t{k}]");
        label = format!("t{k}");
    }

    // 3. The scene's own color grade.
    graph += &match &scene.look {
        Some(look) => format!(";{}", video::grade_graph(look, 1.0, &label, "v")?),
        None => format!(";[{label}]null[v]"),
    };

    // Encode to a temporary name first, so a failed or interrupted render never leaves a broken file in the cache.
    let partial = ctx.temp_file(&format!("partial-{n}.mkv"));
    let mut args = inputs;
    args.extend(strings!["-filter_complex", graph, "-map", "[v]", "-map", "[a]"]);
    args.extend(encoder(ctx, false));
    args.extend(strings!["-r", num(fps), "-t", num(duration), partial]);
    ffmpeg_in(&args, work_folder.as_deref())?;

    // 4. Layers (Skia) and GPU effects, drawn on every frame.
    let layers = scene.layers.clone().unwrap_or_default();
    if !layers.is_empty() || scene.fx.is_some() {
        let drawn = ctx.temp_file(&format!("drawn-{n}.mkv"));
        let clip = scene.video.as_ref().map(|_| ClipPlace { from: scene.from.unwrap_or(0.0), speed: scene.speed.unwrap_or(1.0), fit: scene.fit.clone() });
        frame_pass(&partial, &drawn, duration, ctx, &layers, fx_of(&scene.fx).as_ref(), clip.as_ref(), None, None)?;
        move_file(&drawn, &output)?;
    } else {
        move_file(&partial, &output)?;
    }
    Ok((output, false))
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
    let mut point = points[0];
    for k in 1..points.len() {
        let (a, b) = (points[k - 1], points[k]);
        if time >= b.time {
            point = b;
        } else if time > a.time {
            let f = (time - a.time) / (b.time - a.time);
            let mix = |p: f64, q: f64| p + (q - p) * f;
            point = TrackPoint { time, x: mix(a.x, b.x), y: mix(a.y, b.y), width: mix(a.width, b.width), height: mix(a.height, b.height) };
            break;
        }
    }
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
    // A video: its frames, the frame shown now and how many have been shown.
    Video { frames: FrameReader, frame: Option<skia_safe::Image>, shown: i64 },
    Words { text: String, style: Box<TextStyle>, height: f64 },
}

// A layer ready to draw: its picture loaded, video opened or text sized.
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
            let track: TrackFile = read_json_as(&path_from(&ctx.base, path))?;
            if track.points.is_empty() {
                bail!("{path} has no points. Make it with: {CLI} look track <video> {path}");
            }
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
        let details = video::info(&file)?;
        let frame_width = (js_round(layer.width.unwrap_or(0.3) * w / 2.0) * 2.0).max(2.0);
        let frame_height = (js_round(frame_width * f64::from(details.height) / f64::from(details.width) / 2.0) * 2.0).max(2.0);
        let options = FrameOptions {
            fps: Some(ctx.fps),
            start: Some(layer.from.unwrap_or(0.0)),
            width: Some(frame_width as u32),
            height: Some(frame_height as u32),
            ..Default::default()
        };
        (Content::Video { frames: read_frames(&file, &options)?, frame: None, shown: -1 }, (frame_width, frame_height))
    } else {
        let mut style = layer.style.clone().unwrap_or_default();
        style.font = style.font.or_else(|| Some(ctx.brand.fonts.heading.clone()));
        style.weight = style.weight.or(Some(Weight::Number(800.0)));
        style.color = style.color.or_else(|| Some("#FFFFFF".into()));
        style.shadow = style.shadow.or(Some(12.0 * unit));
        style.size = Some(style.size.unwrap_or(72.0) * unit);
        style.align = Some("center".into());
        for value in [&mut style.max_width, &mut style.stroke_width, &mut style.padding] {
            *value = value.map(|v| v * unit);
        }
        let text = layer.text.clone().unwrap_or_default();
        let measured = measure_text(&text, &style);
        (Content::Words { text, style: Box::new(style), height: measured.height }, (measured.width, measured.height))
    };
    Ok(Drawer { layer: layer.clone(), content, natural, start, length, track })
}

impl Drawer {
    // Draw the layer at `scene_time` seconds into the scene (or film).
    fn draw(&mut self, canvas: &skia_safe::Canvas, scene_time: f64, ctx: &Ctx, clip: Option<&ClipPlace>) -> Result<()> {
        let layer = &self.layer;
        let t = scene_time - self.start;
        if t < 0.0 || t >= self.length {
            return Ok(());
        }
        let (big_w, big_h) = (f64::from(ctx.width), f64::from(ctx.height));
        let keys = &layer.keys;
        // Size: pictures and videos by width (a fraction of the frame), text by its own size.
        let scale = value_at(keys, "scale", t, layer.scale.unwrap_or(1.0));
        let width = if layer.text.is_some() { self.natural.0 * scale } else { value_at(keys, "width", t, layer.width.unwrap_or(0.3)) * big_w * scale };
        let height = width * self.natural.1 / self.natural.0;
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
        let smooth = SamplingOptions::new(FilterMode::Linear, MipmapMode::None);
        match &mut self.content {
            Content::Picture(picture) => {
                canvas.draw_image_rect_with_sampling_options(&*picture, None, place, smooth, &paint);
            }
            Content::Video { frames, frame, shown } => {
                // Step the clip forward to this moment (the last frame stays when the clip runs out).
                let wanted = (t * ctx.fps + 1e-6).floor() as i64;
                while *shown < wanted {
                    let Some(next) = frames.next().transpose()? else { break };
                    let pixels = image::RgbaImage::from_raw(next.width, next.height, next.pixels).context("A layer video frame has the wrong size.")?;
                    *frame = Some(skia_image(&pixels)?);
                    *shown += 1;
                }
                if let Some(picture) = frame {
                    canvas.draw_image_rect_with_sampling_options(&*picture, None, place, smooth, &paint);
                }
            }
            Content::Words { text, style, height: text_height } => {
                // Text draws itself, so its see-through and blend apply to it as a whole (a layer).
                canvas.save_layer(&SaveLayerRec::default().paint(&paint));
                let scaled = scale_canvas(canvas, width / self.natural.0);
                draw_text(canvas, text, 0.0, -*text_height / 2.0, style)?;
                if scaled {
                    canvas.restore();
                }
                canvas.restore();
            }
        }
        canvas.restore();
        Ok(())
    }
}

// Text is sized by `scale` (and keyframed scale): draw it bigger or smaller around its centre. True if scaled.
fn scale_canvas(canvas: &skia_safe::Canvas, factor: f64) -> bool {
    if (factor - 1.0).abs() < 1e-9 || !factor.is_finite() {
        return false;
    }
    canvas.save();
    canvas.scale((factor as f32, factor as f32));
    true
}

// An ffmpeg graph (from [0:v] to [pre]) run on the frames as they are read, with its extra input files.
struct Before {
    graph: String,
    inputs: Vec<String>,
}

// Draw layers and run GPU effects on every frame of a clip, keeping its sound (or `sound`, when given).
// clip: the scene's video (start and fit), so tracked layers line up with it.
#[allow(clippy::too_many_arguments)]
fn frame_pass(
    input: &str,
    output: &str,
    length: f64,
    ctx: &Ctx,
    layers: &[Layer],
    effects: Option<&Fx>,
    clip: Option<&ClipPlace>,
    before: Option<Before>,
    sound: Option<&str>,
) -> Result<()> {
    let (width, height, fps) = (ctx.width, ctx.height, ctx.fps);
    let mut drawers = layers.iter().map(|layer| prepare_layer(layer, length, ctx)).collect::<Result<Vec<_>>>()?;
    let steps = match effects {
        Some(effects) => {
            let lut = effects.lut.as_ref().map(|lut| path_from(&ctx.base, lut));
            fx::prepare_effects(&fx_names(effects, &ctx.base), &fx::parse_set(&fx_set(&effects.set))?, lut.as_deref())?
        }
        None => Vec::new(),
    };
    let options = VideoOptions { width, height, fps, audio: Some(sound.unwrap_or(input).to_string()), draft: ctx.draft, transparent: false };
    let mut writer = write_video(output, &options)?;
    let (graph, inputs) = before.map_or((None, Vec::new()), |b| (Some(b.graph), b.inputs));
    let reading = FrameOptions { width: Some(width), height: Some(height), graph, inputs, ..Default::default() };
    for frame in read_frames(input, &reading)? {
        let frame = frame?;
        let mut pixels = frame.pixels;
        if !drawers.is_empty() {
            let mut surface = surface_from_pixels(&pixels, width, height)?;
            for drawer in &mut drawers {
                drawer.draw(surface.canvas(), frame.time, ctx, clip)?;
            }
            pixels = surface_pixels(&mut surface);
        }
        if let Some(effects) = effects.filter(|_| !steps.is_empty()) {
            let amount = value_at(&effects.keys, "amount", frame.time, effects.amount.unwrap_or(1.0));
            let moment = fx::Moment { time: frame.time, progress: (frame.time / length).min(1.0), amount: Some(amount) };
            pixels = fx::effect_frame(pixels, width, height, &steps, moment)?;
        }
        writer.write(&pixels)?;
    }
    writer.finish()
}

// ---------- Joining, sound and finishing ----------

// The scenes joined, as ffmpeg filter graphs over the scene files: the picture ends in [joined], the sound in [sound].
struct Joined {
    inputs: Vec<String>,
    picture: String,
    sound: String,
}

// The scenes joined, with transitions where asked. Nothing is encoded here; the finishing pass reads the picture
// graph directly, so the film is encoded once.
// ffmpeg's transitions (xfade) run inside the graph. GPU transitions (fx) are rendered first as short
// overlap clips (the end of one scene blending into the start of the next) and put between the trimmed scenes.
fn join_graph(movie: &Movie, files: &[String], lengths: &[f64], ctx: &Ctx) -> Result<Joined> {
    let transitions: Vec<Option<Cut>> = movie.scenes.iter().map(transition_of).collect();
    // The GPU overlap clips, added as extra inputs after the scenes. Their length is whole frames.
    let mut inputs = files.to_vec();
    let mut overlaps: HashMap<usize, (usize, f64)> = HashMap::new(); // scene → (input, duration)
    for n in 1..files.len() {
        let Some(t) = transitions[n].as_ref().filter(|t| is_gpu_transition(&t.kind)) else { continue };
        let duration = js_round(t.duration * ctx.fps).max(1.0) / ctx.fps;
        let clip = ctx.temp_file(&format!("overlap-{n}.mkv"));
        let shader = fx::prepare_transition(&t.kind, &fx::parse_set(t.set.as_deref().unwrap_or(""))?)?;
        let options = VideoOptions { width: ctx.width, height: ctx.height, fps: ctx.fps, draft: ctx.draft, ..Default::default() };
        let mut writer = write_video(&clip, &options)?;
        let size = fx::ClipSize { width: ctx.width, height: ctx.height, fps: ctx.fps };
        for pixels in fx::transition_frames(&shader, &files[n - 1], &files[n], size, lengths[n - 1] - duration, duration)? {
            writer.write(&pixels?)?;
        }
        writer.finish()?;
        overlaps.insert(n, (inputs.len(), duration));
        inputs.push(clip);
    }
    // Give every clip the same time base and pixel shape, which xfade and concat need to work together.
    let mut picture: String = (0..inputs.len()).map(|n| format!("[{n}:v]settb=AVTB,setsar=1[in{n}];")).collect();
    let mut sound = String::new();
    let mut v = "[in0]".to_string();
    let mut a = "[0:a]".to_string();
    let mut length = lengths[0];
    for n in 1..files.len() {
        if let Some((input, d)) = overlaps.get(&n).copied() {
            // Everything so far minus its last moment, then the overlap clip, then this scene minus its first moment.
            picture += &format!("{v}trim=end={},setpts=PTS-STARTPTS[pre{n}];", num(round_to(length - d, 4)));
            picture += &format!("[in{n}]trim=start={},setpts=PTS-STARTPTS[post{n}];", num(round_to(d, 4)));
            picture += &format!("[pre{n}][in{input}][post{n}]concat=n=3:v=1:a=0[v{n}];");
            sound += &format!("{a}[{n}:a]acrossfade=d={}[a{n}];", num(round_to(d, 4)));
            length += lengths[n] - d;
        } else if let Some(t) = &transitions[n] {
            let offset = num(round_to(length - t.duration, 3));
            picture += &format!("{v}[in{n}]xfade=transition={}:duration={}:offset={offset}[v{n}];", t.kind, num(t.duration));
            sound += &format!("{a}[{n}:a]acrossfade=d={}[a{n}];", num(t.duration));
            length += lengths[n] - t.duration;
        } else {
            picture += &format!("{v}[in{n}]concat=n=2:v=1:a=0[v{n}];");
            sound += &format!("{a}[{n}:a]concat=n=2:v=0:a=1[a{n}];");
            length += lengths[n];
        }
        v = format!("[v{n}]");
        a = format!("[a{n}]");
    }
    Ok(Joined { inputs, picture: format!("{picture}{v}null[joined]"), sound: format!("{sound}{a}anull[sound]") })
}

// ffmpeg's arguments to open a list of files.
fn input_args(files: &[String]) -> Vec<String> {
    files.iter().flat_map(|file| strings!["-i", file]).collect()
}

// Audio tracks that are speech (not music, which ducks): captions listen to these and the scenes.
fn speech_tracks(movie: &Movie) -> Vec<Track> {
    movie.audio.iter().flatten().filter(|track| track.duck != Some(true)).cloned().collect()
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
        let mut speech = Vec::new();
        for track in speech_tracks(movie) {
            let mut value = json!(track);
            value["file"] = stat(&Some(track.file.clone()))?;
            speech.push(value);
        }
        json!({
            "options": movie.captions,
            "transcript": stat(&caption_settings(movie).transcript)?,
            "voiceover": movie.voiceover.as_ref().map(|v| json!({ "text": v.text, "voice": v.voice, "speed": v.speed, "at": v.at })),
            "speech": speech,
        })
    } else {
        json!(movie.captions)
    };
    let scenes: Vec<String> = segments.iter().map(|file| Path::new(file).file_name().map(path_string).unwrap_or_default()).collect();
    let transitions: Vec<Option<Cut>> = movie.scenes.iter().map(transition_of).collect();
    let recipe = json!({
        "scenes": scenes, "lengths": lengths, "transitions": transitions,
        "look": movie.look, "lookStrength": movie.look_strength, "effects": movie.effects, "fx": movie.fx, "fxFiles": fx_stamps,
        "layers": movie.layers, "layerFiles": layer_files,
        "captions": captions, "width": ctx.width, "height": ctx.height, "fps": ctx.fps, "draft": ctx.draft, "brand": ctx.brand, "CACHE_VERSION": CACHE_VERSION,
    });
    Ok(fingerprint(&json_text(&recipe)))
}

// A movie's sound track as a mixer clip.
fn track_clip(track: &Track, file: String, role: &str) -> Clip {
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
        role: Some(role.into()),
    }
}

// The words for the captions: from a transcript, from the voice-over's own word times, or by transcribing
// what is said in the film (the scenes' sound and speech tracks; not the music, which only confuses it).
fn caption_words(movie: &Movie, joined: &str, length: f64, spoken: Option<&Spoken>, ctx: &Ctx) -> Result<Vec<CaptionWord>> {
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
    let speech = ctx.temp_file("speech.wav");
    let mut clips = vec![Clip { file: joined.to_string(), role: Some("voice".into()), ..Clip::default() }];
    clips.extend(speech_tracks(movie).iter().map(|track| track_clip(track, path_from(&ctx.base, &track.file), "voice")));
    sound::mix_clips(&clips, &speech, &MixOptions { length: Some(length), duck: None })?;
    // With speakers, the voices are also told apart.
    let transcript = ctx.temp_file("words.json");
    if options.speakers == Some(true) {
        listen::speakers(&speech, &transcript, &listen::SpeakersOptions { model: options.model.clone(), ..Default::default() })?;
    } else {
        listen::transcribe(&speech, &transcript, options.model.as_deref().unwrap_or("base"), "")?;
    }
    words_of(&transcript)
}

// The finished picture, in one encode at final quality: the joined scenes (read straight from the join graph),
// the film-wide look and effects (ffmpeg), captions, then GPU fx and film layers. `sound` is the joined scene sound.
fn finish_picture(movie: &Movie, joined: &Joined, sound: &str, output: &str, length: f64, words: &[CaptionWord], ctx: &Ctx) -> Result<()> {
    let mut inputs = joined.inputs.clone();
    let mut graph = joined.picture.clone();
    let mut label = "joined".to_string();
    if let Some(look) = &movie.look {
        graph += &format!(";{}", video::grade_graph(look, movie.look_strength.unwrap_or(1.0), &label, "graded")?);
        label = "graded".into();
    }
    if let Some(effects) = &movie.effects {
        graph += &format!(";{}", video::effects_graph(effects, &label, "fx")?);
        label = "fx".into();
    }
    if !words.is_empty() {
        let caption_file = ctx.temp_file("captions.mov");
        let options = caption_settings(movie);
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
        graphics::captions_overlay(words, &caption_file, &overlay)?;
        inputs.push(caption_file);
        graph += &format!(";[{label}][{}:v]overlay=0:0:eof_action=pass[cap]", inputs.len() - 1);
        label = "cap".into();
    }
    let layers = movie.layers.clone().unwrap_or_default();
    if movie.fx.is_some() || !layers.is_empty() {
        // Frames go through Skia (layers) and the GPU (fx); the ffmpeg part runs as they are read.
        let before = Before { graph: format!("{graph};[{label}]null[pre]"), inputs: inputs[1..].to_vec() };
        frame_pass(&inputs[0], output, length, ctx, &layers, fx_of(&movie.fx).as_ref(), None, Some(before), Some(sound))
    } else {
        let sound_input = inputs.len();
        let mut args = input_args(&inputs);
        args.extend(strings!["-i", sound, "-filter_complex", format!("{graph};[{label}]format=yuv420p[v]"), "-map", "[v]", "-map", format!("{sound_input}:a")]);
        args.extend(encoder(ctx, true));
        args.extend(strings!["-t", num(round_to(length, 3)), output]);
        ffmpeg(&args)
    }
}

// Mix the scene sound with music, voice-over and sound effects (Web Audio), then make it -14 LUFS.
// Music (duck: true) dips a moment before anyone speaks, in the scenes or the voice-over, and comes back after.
fn mix_sound(movie: &Movie, tracks: &[Track], joined: &str, length: f64, output: &str, ctx: &Ctx) -> Result<()> {
    let mut clips = vec![Clip { file: joined.to_string(), role: Some("voice".into()), ..Clip::default() }]; // the scenes' own sound
    for track in tracks {
        let role = if track.duck == Some(true) { "music" } else { "voice" };
        clips.push(track_clip(track, path_from(&ctx.base, &track.file), role));
    }
    for effect in movie.sfx.iter().flatten() {
        let length_name = effect.duration.map_or("default".to_string(), num);
        let file = ctx.cache_file(&format!("sfx-{}-{length_name}.wav", effect.kind));
        if !Path::new(&file).exists() {
            sound::sfx(&file, &effect.kind, effect.duration)?;
        }
        clips.push(Clip { file, at: Some(effect.at), volume: Some(effect.volume.unwrap_or(0.8)), role: Some("effect".into()), ..Clip::default() });
    }
    let raw = ctx.temp_file("mix.wav");
    sound::mix_clips(&clips, &raw, &MixOptions { length: Some(length), duck: None })?;
    // Set to the online standard loudness (silent movies stay silent).
    sound::normalize(&raw, output)?;
    Ok(())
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
        let key = hex::encode(Sha256::digest(fs::read(&score_file)?))[..16].to_string();
        let file = ctx.cache_file(&format!("score-{key}.wav"));
        let score: music::Score = read_json_as(&score_file)?;
        let beat_count = if Path::new(&file).exists() {
            music::score_to_midi(&score, &music::MidiOptions::default())?.beats
        } else {
            music::compose(&score_file, &file, None)?.get("beats").and_then(Value::as_f64).unwrap_or(0.0)
        };
        let seconds_per_beat = 60.0 / score.tempo.unwrap_or(120.0);
        let beats = (0..beat_count.ceil() as usize).map(|k| k as f64 * seconds_per_beat).collect();
        return Ok(Backing { file, beats: Some(beats) });
    }
    let Some(song) = &spec.song else { bail!("music: give exactly one of \"score\", \"song\" or \"file\".") };
    let file = ctx.cache_file(&format!("song-{}.wav", fingerprint(&json_text(song))));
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
}

// Speak the voice-over (cached like scenes).
fn make_voiceover(spec: &Voiceover, ctx: &Ctx) -> Result<Spoken> {
    let key = fingerprint(&json_text(&json!({ "text": spec.text, "voice": spec.voice, "speed": spec.speed })));
    let file = ctx.cache_file(&format!("voice-{key}.wav"));
    let words_file = ctx.cache_file(&format!("voice-{key}.json"));
    if !Path::new(&file).exists() || !Path::new(&words_file).exists() {
        let options = voice::SpeakOptions { voice: spec.voice.clone(), speed: spec.speed, words: Some(words_file.clone()), ..Default::default() };
        voice::speak(&file, &spec.text, &options)?;
    }
    let words = read_json(&words_file)?.get("words").cloned().unwrap_or(json!([]));
    Ok(Spoken { file, words: serde_json::from_value(words)? })
}

// A rendered scene: its file, and whether it came from the cache.
type SceneResult = Result<(String, bool)>;

// Render every scene (reusing cached ones), a few at the same time. Scenes with GPU work render on this thread,
// which owns the GPU; the others on helper threads. Answers (file, cached) per scene.
fn render_scenes(movie: &Movie, lengths: &[f64], ctx: &Ctx) -> Result<Vec<(String, bool)>> {
    let count = movie.scenes.len();
    let results: Mutex<Vec<Option<SceneResult>>> = Mutex::new((0..count).map(|_| None).collect());
    let next = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    let store = |n: usize, result: SceneResult| {
        if result.is_err() {
            failed.store(true, Ordering::Relaxed);
        }
        results.lock().unwrap_or_else(PoisonError::into_inner)[n] = Some(result);
    };
    std::thread::scope(|scope| -> Result<()> {
        for _ in 0..scenes_at_once() {
            // A big stack, like the main thread's: scenes run JavaScript (canvas) and lay out text.
            let helper = std::thread::Builder::new().stack_size(16 << 20);
            helper.spawn_scoped(scope, || {
                loop {
                    let n = next.fetch_add(1, Ordering::Relaxed);
                    if n >= count || failed.load(Ordering::Relaxed) {
                        break;
                    }
                    if !uses_gpu(&movie.scenes[n]) {
                        store(n, render_scene(&movie.scenes[n], n, lengths[n], ctx));
                    }
                }
            })?;
        }
        for (n, scene) in movie.scenes.iter().enumerate() {
            if uses_gpu(scene) && !failed.load(Ordering::Relaxed) {
                store(n, render_scene(scene, n, lengths[n], ctx));
            }
        }
        Ok(())
    })?;
    let results = results.into_inner().unwrap_or_else(PoisonError::into_inner);
    // The first error, if any scene failed.
    if let Some(error) = results.iter().position(|r| matches!(r, Some(Err(_)))) {
        return Err(results.into_iter().nth(error).flatten().and_then(Result::err).unwrap_or_else(|| anyhow!("A scene failed.")));
    }
    results.into_iter().map(|r| r.unwrap_or_else(|| Err(anyhow!("A scene was not rendered.")))).collect()
}

/// Render a movie file. Answers { duration, size, draft, scenes, rendered, cached, picture, seconds, check, warnings?, sheet? }.
pub fn render_movie(file: &str, output: &str, draft: bool, sheet: Option<&str>) -> Result<Answer> {
    let loaded = load_movie(file)?;
    let Validation { valid, errors } = validate(&loaded.movie, &loaded.base);
    if !valid {
        bail!("The movie has {} problem(s):\n- {}", errors.len(), errors.join("\n- "));
    }
    let base = loaded.base;
    let mut movie: Movie = serde_json::from_value(loaded.movie).map_err(|error| anyhow!("{file}: {error}"))?;
    let fps = movie.fps.unwrap_or(30.0);
    transitions_on_frames(&mut movie, fps);

    let started = Instant::now();
    let (full_width, full_height) = size_of(&movie);
    // Drafts are a third of the size (kept even, as video needs).
    let width = if draft { even(f64::from(full_width) / 3.0) } else { full_width };
    let height = if draft { even(f64::from(full_height) / 3.0) } else { full_height };
    let cache = path_string(Path::new(&base).join(".joedit-cache"));
    fs::create_dir_all(&cache)?;

    if movie_uses_gpu(&movie) {
        start_gpu()?;
    }
    with_temp_dir(|temp| {
        let brand = load_brand(movie.brand.as_ref().map(|b| path_from(&base, b)).as_deref())?;
        let unit = f64::from(width) / f64::from(full_width);
        let ctx = Ctx { base: base.clone(), width, height, fps, draft, unit, brand, cache: cache.clone(), temp: path_string(temp) };
        // Music first, because beatSync can cut to its beats.
        let backing = movie.music.as_ref().map(|m| make_music(m, &ctx)).transpose()?;
        let beats = match (&movie.beat_sync, &backing) {
            (Some(BeatSync::On(true)), Some(backing)) => match &backing.beats {
                Some(beats) => beats.clone(),
                None => listen::beats(&backing.file, 4)?.beats,
            },
            (Some(BeatSync::File(sync)), _) => listen::beats(&path_from(&base, sync), 4)?.beats,
            _ => Vec::new(),
        };
        let lengths = plan_times(&movie, &base, fps, &beats)?;

        // 1. Every scene (reusing cached ones), a few at the same time.
        let results = render_scenes(&movie, &lengths, &ctx)?;
        let segments: Vec<String> = results.iter().map(|(file, _)| file.clone()).collect();
        let cached = results.iter().filter(|(_, cached)| *cached).count();

        // 2. The picture: the joined scenes with the film-wide look, effects, captions, GPU fx and layers.
        // It is cached on its own (with the scenes' sound inside), so a change to only the music, voice-over level
        // or sound effects re-mixes the sound and keeps the picture.
        let length = film_length(&movie, &lengths);
        let spoken = movie.voiceover.as_ref().map(|v| make_voiceover(v, &ctx)).transpose()?;
        let picture_file = ctx.cache_file(&format!("picture-{}.mp4", picture_key(&movie, &segments, &lengths, &ctx)?));
        let picture_cached = Path::new(&picture_file).exists();
        if !picture_cached {
            // The joined sound first (quick: sound only), for the captions and the picture file.
            let joined = join_graph(&movie, &segments, &lengths, &ctx)?;
            let sound_file = ctx.temp_file("joined.wav");
            let mut args = input_args(&joined.inputs);
            args.extend(strings!["-filter_complex", joined.sound, "-map", "[sound]", "-c:a", "pcm_s16le", sound_file]);
            ffmpeg(&args)?;
            let words = if captions_on(&movie) { caption_words(&movie, &sound_file, length, spoken.as_ref(), &ctx)? } else { Vec::new() };
            let partial = ctx.temp_file("picture.mp4");
            finish_picture(&movie, &joined, &sound_file, &partial, length, &words, &ctx)?;
            move_file(&partial, &picture_file)?; // only finished pictures go into the cache
        } else {
            // Used now: kept by the clean-up below.
            fs::File::options().write(true).open(&picture_file)?.set_modified(SystemTime::now())?;
        }
        // Finished pictures are big: keep the 3 used most recently (e.g. a draft and a final), delete older ones.
        let pattern = regex::Regex::new(r"^picture-\w+\.mp4$")?;
        let mut pictures: Vec<(SystemTime, String)> = fs::read_dir(&cache)?
            .flatten()
            .filter(|entry| pattern.is_match(&entry.file_name().to_string_lossy()))
            .map(|entry| (entry.metadata().and_then(|m| m.modified()).unwrap_or(UNIX_EPOCH), path_string(entry.path())))
            .collect();
        pictures.sort_by_key(|picture| std::cmp::Reverse(picture.0));
        for (_, old) in pictures.iter().skip(3) {
            let _ = fs::remove_file(old);
            let _ = fs::remove_file(Path::new(old).with_extension("json"));
        }

        // 3. The sound: the scenes' own sound with the music, voice-over and sound effects.
        let mut tracks = movie.audio.clone().unwrap_or_default();
        if let (Some(backing), Some(m)) = (&backing, &movie.music) {
            tracks.push(Track {
                file: backing.file.clone(),
                volume: Some(m.volume.unwrap_or(0.8)),
                duck: Some(m.duck.unwrap_or(true)),
                repeat: m.repeat,
                fade_in: m.fade_in,
                fade_out: Some(m.fade_out.unwrap_or(2.0)),
                ..Track::default()
            });
        }
        if let (Some(spoken), Some(v)) = (&spoken, &movie.voiceover) {
            tracks.push(Track { file: spoken.file.clone(), at: Some(v.at.unwrap_or(0.0)), volume: Some(v.volume.unwrap_or(1.0)), reverb: v.reverb.clone(), ..Track::default() });
        }
        let mixed = ctx.temp_file("mix-final.wav");
        mix_sound(&movie, &tracks, &picture_file, length, &mixed, &ctx)?;
        // Sound that would be cut off by the end of the film. Not for looped or faded-out tracks (music): those are
        // meant to be cut, and their fade-out happens at the end of the film.
        let mut warnings = Vec::new();
        for track in &tracks {
            if track.repeat == Some(true) || track.fade_out.is_some_and(|f| f != 0.0) {
                continue;
            }
            let to = match track.to {
                Some(to) => to,
                None => sound::info(&path_from(&base, &track.file))?.duration,
            };
            let end = track.at.unwrap_or(0.0) + to - track.from.unwrap_or(0.0);
            if end > length + 0.1 {
                let name = if spoken.as_ref().is_some_and(|s| s.file == track.file) { "the voice-over".to_string() } else { track.file.clone() };
                warnings.push(format!(
                    "{name} ends at {}s but the film is {}s, so it is cut off. Make the scenes longer (or start it earlier).",
                    num(round(end)),
                    num(round(length))
                ));
            }
        }

        // 4. Picture and sound together. The picture is copied as it is (no re-encoding).
        ffmpeg(&strings![
            "-i", picture_file, "-i", mixed, "-map", "0:v", "-map", "1:a:0", "-c:v", "copy", "-c:a", "aac", "-b:a", "192k",
            "-movflags", "+faststart", "-t", num(round_to(length, 3)), output
        ])?;

        // 5. Quality check. A picture that holds still inside a title, canvas, page, color or unmoving picture scene,
        // or is black inside a color scene, is how it was designed. The picture's part of the check (every frame
        // read) is saved with the cached picture, so a sound-only change skips it.
        let moments_file = path_string(Path::new(&picture_file).with_extension("json"));
        let moments: PictureMoments = match read_json_as(&moments_file) {
            Ok(moments) => moments,
            Err(_) => {
                let moments = picture_moments(output)?;
                fs::write(&moments_file, json_text(&moments))?;
                moments
            }
        };
        let report = check(output, Some(moments))?;
        let designed = designed_scenes(&movie, &lengths);
        // A film with nothing to hear (no video scenes, audio, sfx, music or voice-over) is silent on purpose.
        let silent_by_design = !movie.scenes.iter().any(|s| s.video.is_some()) && tracks.is_empty() && movie.sfx.as_ref().is_none_or(Vec::is_empty);
        let is_expected = |problem: &Problem| -> bool {
            if problem.problem == "the sound is silent" {
                return silent_by_design;
            }
            let kinds: &[&str] = match problem.problem.as_str() {
                "frozen picture (nothing moves)" => &["still", "color"],
                "black picture" => &["color"],
                _ => &[],
            };
            let Some(at) = problem.at.as_deref().filter(|_| !kinds.is_empty()) else { return false };
            let mut times = at.split('-').map(seconds_of);
            let (start, end) = (times.next().unwrap_or(f64::NAN), times.next().unwrap_or(f64::NAN));
            designed.iter().any(|range| kinds.contains(&range.kind) && start >= range.start - 0.6 && end <= range.end + 0.6)
        };
        let problems: Vec<&Problem> = report.problems.iter().filter(|p| !is_expected(p)).collect();
        let expected: Vec<String> = report
            .problems
            .iter()
            .filter(|p| is_expected(p))
            .map(|p| match &p.at {
                Some(at) => format!("{} {at} (a scene designed to hold still)", p.problem),
                None => format!("{} (nothing in the movie makes sound)", p.problem),
            })
            .collect();
        if let Some(sheet) = sheet {
            look::sheet(output, sheet, 12, 320)?;
        }
        let mut quality = json!({ "passed": problems.is_empty(), "problems": problems });
        if !expected.is_empty() {
            quality["expected"] = json!(expected);
        }
        let mut result = json!({
            "duration": round(length),
            "size": format!("{width}x{height}"),
            "draft": draft,
            "scenes": movie.scenes.len(),
            "rendered": movie.scenes.len() - cached,
            "cached": cached,
            "picture": if picture_cached { "cached (only the sound was mixed again)" } else { "rendered" },
            "seconds": round_to(started.elapsed().as_secs_f64(), 1),
            "check": quality,
        });
        if !warnings.is_empty() {
            result["warnings"] = json!(warnings);
        }
        if let Some(sheet) = sheet {
            result["sheet"] = json!(sheet);
        }
        answer(result)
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
    let mut start = 0.0;
    for (n, scene) in movie.scenes.iter().enumerate() {
        if n > 0 {
            start -= transition_of(scene).map_or(0.0, |t| t.duration);
        }
        let still = scene.title.is_some() || scene.canvas.is_some() || scene.html.is_some() || (scene.image.is_some() && scene.motion.as_deref() == Some("none"));
        let kind = if scene.color.is_some() { "color" } else if still { "still" } else { "" };
        match ranges.last_mut() {
            Some(last) if !kind.is_empty() && last.kind == kind && last.end >= start - 0.01 => last.end = start + lengths[n],
            _ if !kind.is_empty() => ranges.push(Designed { kind, start, end: start + lengths[n] }),
            _ => {}
        }
        start += lengths[n];
    }
    ranges
}

/// A starting movie.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Template {
    pub description: String,
    pub movie: Movie,
}

// Starting points: (name, description, movie file). Each one renders after its placeholder files are replaced
// (validate lists them). The movie is kept as JSON too, so `template` writes it with its keys in this order.
fn template_list() -> [(&'static str, &'static str, Value); 6] {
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
            "Wide product ad (16:9): product photos with camera moves, headline, price counter page, end card, music",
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
                "effects": { "grain": 0.2, "vignette": 0.5 },
                "scenes": [
                    { "image": "background1.jpg", "motion": "zoom-in", "duration": 15 },
                    { "image": "background2.jpg", "motion": "zoom-out", "duration": 15, "transition": { "type": "fade", "duration": 1.5 } },
                ],
                "audio": [{ "file": "song.mp3", "fadeOut": 2 }],
                "captions": { "style": "karaoke", "position": "center" },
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

/// The templates by name: short, ad, explainer, slideshow, lyric, podcast.
pub fn templates() -> &'static IndexMap<&'static str, Template> {
    static TEMPLATES: LazyLock<IndexMap<&'static str, Template>> = LazyLock::new(|| {
        template_list()
            .into_iter()
            .map(|(name, description, movie)| {
                let movie = serde_json::from_value(movie).unwrap_or_else(|error| panic!("template {name}: {error}"));
                (name, Template { description: description.to_string(), movie })
            })
            .collect()
    });
    &TEMPLATES
}

/// The template names, in order (the usage line lists them).
pub const TEMPLATE_NAMES: &[&str] = &["short", "ad", "explainer", "slideshow", "lyric", "podcast"];

// ---------- Commands ----------

pub fn commands() -> Commands {
    Commands::from([
        (
            "render",
            Command::new("render <movie.json> <output.mp4> [--draft] [--sheet sheet.png]  (draft = a third of the size, fast, for checking; sheet = a contact sheet of the result)", |a| {
                if a.positional.len() < 2 {
                    bail!("Give the movie file and the output video.");
                }
                render_movie(a.arg(0), a.arg(1), a.is_true("draft"), a.flag("sheet"))
            }),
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
                let list: Vec<Value> = templates().iter().map(|(name, t)| json!({ "name": name, "description": t.description })).collect();
                answer(json!({ "templates": list }))
            }),
        ),
        (
            "template",
            Command::new(format!("template <{}> <movie.json>  (writes a starting movie file)", TEMPLATE_NAMES.join("|")), |a| {
                let (name, output) = (a.arg(0), a.arg(1));
                let Some(template) = templates().get(name) else {
                    bail!("Unknown template \"{name}\". Templates: {}", templates().keys().copied().collect::<Vec<_>>().join(", "));
                };
                if output.is_empty() {
                    bail!("Give the movie file to write, e.g. movie.json.");
                }
                // The template as written above (the same keys in the same order as the typed movie holds).
                let file = template_list().into_iter().find(|(n, _, _)| *n == name).map_or_else(|| json!(template.movie), |(_, _, movie)| movie);
                std::fs::write(output, json_pretty(&file) + "\n")?;
                let mut made = answer(json!({ "output": output }))?;
                if let Some(notes) = &template.movie.notes {
                    made.insert("notes".into(), json!(notes));
                }
                Ok(made)
            }),
        ),
    ])
}
