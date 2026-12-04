//! Movie: renders a movie.json (scenes incl. canvas, ffmpeg and GPU transitions, text, layers with keyframes, blend
//! and tracking, fx, an audio mix with ducking, sfx, voiceover, music, captions with speaker colors, looks, beat
//! sync). Scenes and the finished picture are cached in .joedit-cache/ next to the movie file; --draft renders at
//! 1/3 size; --sheet writes a contact sheet; the result's check (joedit::cli::check) marks designed stills and silence.
//!
//! The movie file is checked as raw JSON (`validate` reports unknown keys and wrong types with hints), then read
//! into the typed `Movie` for rendering.
//!
//! SKELETON: every `todo!()` is to be filled in from areas/movie.ts. Signatures are what the other areas use.

use crate::areas::graphics::CaptionStyle;
use crate::areas::video::Effects;
use crate::core::shared::*;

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

/// Find every mistake in a movie (the raw JSON), each with a hint on how to fix it.
pub fn validate(movie: &Value, base: &str) -> Validation {
    let _ = (movie, base);
    todo!("movie::validate")
}

/// Render a movie file. Answers { duration, size, draft, scenes, rendered, cached, picture, seconds, check, warnings?, sheet? }.
pub fn render_movie(file: &str, output: &str, draft: bool, sheet: Option<&str>) -> Result<Answer> {
    let _ = (file, output, draft, sheet);
    todo!("movie::render_movie")
}

/// A starting movie.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Template {
    pub description: String,
    pub movie: Movie,
}

/// The templates by name: short, ad, explainer, slideshow, lyric, podcast.
pub fn templates() -> &'static IndexMap<&'static str, Template> {
    todo!("movie::templates")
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
                std::fs::write(output, json_pretty(&template.movie) + "\n")?;
                let mut made = answer(json!({ "output": output }))?;
                if let Some(notes) = &template.movie.notes {
                    made.insert("notes".into(), json!(notes));
                }
                Ok(made)
            }),
        ),
    ])
}
