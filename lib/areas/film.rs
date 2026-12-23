//! Film: the director. It takes an agent from one sentence to a finished, reviewed film.
//! The agent writes film.json (the idea, the look, the shots); joEdit writes state.json (prompts, seeds, takes, picks,
//! times). `check` finds faults in the plan, `stills` and `shoot` make what is missing, `pick` approves a take, `render`
//! compiles film.json to a movie for the movie engine (.joedit-movie.json) and renders it, `review` measures the result, `status` says what is next.
//! Every command works with no AI model installed: a shot can be footage, a picture, a drawing (canvas), a 3D scene or
//! a color, and a shot with no picture yet is a storyboard card that review reports.
//! CLI:     joedit film <command> ...
//! Library: film::check, film::stills ...

use crate::areas::{graphics, listen, look, movie, music, picture, sound, three_d, video, voice};
use crate::areas::video::LookSpec;
use crate::core::shared::*;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::time::Instant;

// ---------- film.json: the agent's plan ----------

/// The film's look: words for the picture models, a palette with jobs, and one grade over the footage.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Look {
    pub medium: String, // "35mm film photograph, fine grain"
    pub light: String,  // "one warm tungsten source inside, blue pre-dawn outside"
    pub lens: String,   // "50mm, shallow focus"
    pub palette: Palette,
    pub avoid: String,
    // Over every pictured shot, never over the type:
    pub grade: Option<Value>, // a look by name, or its settings (video.rs LookSettings; "palette": "film" leans to the film's own colors)
    pub lut: Option<String>,  // a .cube, after the grade
    pub grain: Option<f64>,   // 0..1
}

impl Look {
    // The grade and the .cube as one look for the movie.
    fn graded(&self) -> Result<Option<LookSpec>> {
        let mut settings = match &self.grade {
            None | Some(Value::Null) => json!({}),
            Some(Value::String(name)) => json!({ "name": name }),
            Some(grade) => grade.clone(),
        };
        if settings["palette"] == json!("film") {
            settings["palette"] = json!({});
            for (part, color) in [("shadows", &self.palette.ground), ("highlights", &self.palette.light)] {
                if !color.is_empty() {
                    settings["palette"][part] = json!(color);
                }
            }
        }
        if let Some(lut) = &self.lut {
            settings["lut"] = json!(lut);
        }
        if settings == json!({}) {
            return Ok(None);
        }
        let spec: LookSpec = serde_json::from_value(settings).map_err(|_| anyhow!("a grade is a look's name, or settings like {{\"name\": \"film-print\", \"strength\": 0.8, \"exposure\": 0.2, \"palette\": \"film\"}}"))?;
        spec.look()?;
        Ok(Some(spec))
    }
}

/// Three colors with jobs.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Palette {
    pub ground: String,
    pub light: String,
    pub ink: String,
}

/// The film's type: one family, its weight, and its size as a part of the frame's short side.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TypeStyle {
    pub font: Option<String>,
    pub weight: Option<f64>,
    pub size: Option<f64>,
    pub color: Option<String>,
}

/// Someone in the cast, or a place: the words alone, or with a picture of the real one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Described {
    Words(String),
    Full(Description),
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Description {
    pub is: String,
    pub picture: Option<String>, // a real picture of this person, product or place
    pub voice: Option<String>,   // cast: the voice of their lines
    pub consent: Option<String>, // cast: who agreed, and when, that this real person speaks on camera
}

impl Described {
    fn full(&self) -> Description {
        match self {
            Described::Words(is) => Description { is: is.clone(), ..Default::default() },
            Described::Full(full) => full.clone(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VoiceSpec {
    pub name: Option<String>,
    pub speed: Option<f64>,
    pub engine: Option<String>,
    pub style: Option<String>, // "warm, unhurried"
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SoundSpec {
    pub music: Option<Music>,
    pub ambience: IndexMap<String, SoundOf>, // by place
}

/// Music: a description (song pack), a score (music compose) or a file. out: the shot it stops before; back: the shot
/// it returns with.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Music {
    pub prompt: Option<String>,
    pub score: Option<String>,
    pub file: Option<String>,
    pub volume: Option<f64>,
    #[serde(rename = "in")]
    pub enters: Option<String>, // the shot it starts with, from its own first note
    pub out: Option<String>,
    pub back: Option<String>,
}

/// A sound: words for the sound model, a sound file, or a sound design script (.mjs).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SoundOf {
    Words(String),
    Full { sound: String, volume: Option<f64> },
}

/// What is said over a shot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum LineSpec {
    Words(String),
    Full(Line),
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Line {
    pub says: String,
    pub by: Option<String>,   // a cast name (its voice)
    pub file: Option<String>, // a recording of it
    pub style: Option<String>,
    pub volume: Option<f64>,
}

impl LineSpec {
    fn full(&self) -> Line {
        match self {
            LineSpec::Words(says) => Line { says: says.clone(), ..Default::default() },
            LineSpec::Full(line) => line.clone(),
        }
    }
}

/// Words on screen: the words alone, one text, or several.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum TextSpec {
    Words(String),
    One(ScreenText),
    Many(Vec<ScreenText>),
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScreenText {
    pub words: String,
    pub place: Option<TextPlace>,
    pub at: Option<f64>,       // seconds after the shot starts
    pub duration: Option<f64>, // default: until the shot ends
    pub size: Option<f64>,     // part of the frame's short side
    pub weight: Option<f64>,
    pub color: Option<String>,
}

/// Where words sit: "lower third", "upper third", "center", "top left" ..., or the top left corner of the first line
/// as parts of the frame ([0.07, 0.4]), to stack a big line and a small one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum TextPlace {
    Named(String),
    Corner([f64; 2]),
}

impl TextSpec {
    fn list(&self) -> Vec<ScreenText> {
        match self {
            TextSpec::Words(words) => vec![ScreenText { words: words.clone(), ..Default::default() }],
            TextSpec::One(one) => vec![one.clone()],
            TextSpec::Many(many) => many.clone(),
        }
    }
}

/// When a cue sounds: seconds after the shot starts, or one of the shot's events ("off", "off+0.1", "off-0.2").
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum When {
    Seconds(f64),
    Event(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Cue {
    pub sound: String, // words, a sound file, or a sound design script (.mjs)
    #[serde(default)]
    pub at: Option<When>,
    #[serde(default)]
    pub volume: Option<f64>,
    #[serde(default)]
    pub duration: Option<f64>,
    #[serde(default)]
    pub pan: Option<f64>,
}

/// Something that must happen in the finished film: review looks for it at that moment.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub id: String,
    pub at: f64,                       // seconds after the shot starts
    pub expect: String,                // darker, brighter, changes, moves, still, sound
    #[serde(default)]
    pub region: Option<[f64; 4]>, // left, top, width, height as parts of the frame (default: all of it)
}

/// How a shot is entered: a name from CUTS, or any engine transition as { type, duration }.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum CutSpec {
    Name(String),
    Full {
        #[serde(rename = "type")]
        kind: String,
        #[serde(default)]
        duration: Option<f64>,
        #[serde(default)]
        set: Option<String>,
    },
}

/// from: a number is where to start in the footage; a shot's id carries on from that shot's last frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FromSpec {
    Seconds(f64),
    Shot(String),
}

/// prompt: used as written instead of joEdit's (the text alone: the still's).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PromptSpec {
    Still(String),
    Both {
        #[serde(default)]
        still: Option<String>,
        #[serde(default)]
        clip: Option<String>,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Shot {
    pub id: String,
    pub beat: String,
    pub see: String,
    // Its picture (none of these: generated, or a still or clip you pick):
    pub video: Option<String>,
    pub image: Option<String>,
    pub canvas: Option<String>,
    pub html: Option<String>,
    pub scene3d: Option<String>,
    pub color: Option<String>, // "ground", "light", "ink" or a color
    pub from: Option<FromSpec>,
    pub to: Option<f64>,
    pub speed: Option<f64>,
    pub volume: Option<f64>, // of its own sound: the footage's, or for a generated shot one made from words (own_sound)
    pub reframe: Option<String>,
    pub fit: Option<String>,
    pub data: Option<Value>,
    // Direction:
    pub cast: Vec<String>,
    pub place: Option<String>,
    pub size: String,
    pub angle: String,
    pub lens: String,
    #[serde(rename = "move")]
    pub camera: String,
    pub action: String,
    pub start: Option<String>, // the first frame, in words
    pub end: Option<String>,   // the last frame: a picture file, for models that take one
    pub prompt: Option<PromptSpec>,
    pub depth: Option<String>, // a depth map the still must follow
    pub hero: bool,
    pub speaks: bool, // the line is said on camera
    // Time and sound:
    pub duration: Option<f64>,
    pub hold: Option<f64>,
    pub cut: Option<CutSpec>,
    pub line: Option<LineSpec>,
    pub lead: Option<f64>,
    pub tail: Option<f64>,
    pub cues: Vec<Cue>,
    pub events: Vec<Event>,
    // On top:
    pub text: Option<TextSpec>,
    pub layers: Option<Vec<Value>>,
    pub fx: Option<Value>,
    pub allow: IndexMap<String, String>, // a fault's code, and why it is meant
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Film {
    pub request: String, // the user's own words
    pub idea: String,
    pub assumed: Vec<String>,
    pub kind: String,
    pub shape: String,
    pub fps: Option<f64>,
    pub length: Option<f64>,
    pub look: Look,
    #[serde(rename = "type")]
    pub style: TypeStyle,
    pub cast: IndexMap<String, Described>,
    pub places: IndexMap<String, Described>,
    pub voice: VoiceSpec,
    pub sound: SoundSpec,
    pub captions: Option<Value>, // true, or movie.json's caption settings
    pub allow: IndexMap<String, String>,
    pub notes: Option<Value>,
    pub shots: Vec<Shot>,
}

const FILM_KEYS: &[&str] = &["request", "idea", "assumed", "kind", "shape", "fps", "length", "look", "type", "cast", "places", "voice", "sound", "captions", "allow", "notes", "shots"];
const SHOT_KEYS: &[&str] = &[
    "id", "beat", "see", "video", "image", "canvas", "html", "scene3d", "color", "from", "to", "speed", "volume", "reframe", "fit", "data", "cast", "place", "size", "angle", "lens", "move", "action",
    "start", "end", "prompt", "depth", "hero", "speaks", "duration", "hold", "cut", "line", "lead", "tail", "cues", "events", "text", "layers", "fx", "allow",
];
const LOOK_KEYS: &[&str] = &["medium", "light", "lens", "palette", "avoid", "grade", "lut", "grain"];
const PALETTE_KEYS: &[&str] = &["ground", "light", "ink"];
const TYPE_KEYS: &[&str] = &["font", "weight", "size", "color"];
const DESCRIBED_KEYS: &[&str] = &["is", "picture", "voice", "consent"];
const VOICE_KEYS: &[&str] = &["name", "speed", "engine", "style"];
const SOUND_KEYS: &[&str] = &["music", "ambience"];
const MUSIC_KEYS: &[&str] = &["prompt", "score", "file", "volume", "in", "out", "back"];
const SOUND_OF_KEYS: &[&str] = &["sound", "volume"];
const LINE_KEYS: &[&str] = &["says", "by", "file", "style", "volume"];
const TEXT_KEYS: &[&str] = &["words", "place", "at", "duration", "size", "weight", "color"];
const CUE_KEYS: &[&str] = &["sound", "at", "volume", "duration", "pan"];
const EVENT_KEYS: &[&str] = &["id", "at", "expect", "region"];
const CUT_KEYS: &[&str] = &["type", "duration", "set"];
const PROMPT_KEYS: &[&str] = &["still", "clip"];

/// The kinds of film `film new` lays out, each a topic of `joedit guide`.
pub const KINDS: &[&str] = &["ad", "story", "explainer", "social", "product", "music-video", "footage"];
/// The jobs a shot can have.
pub const BEATS: &[&str] = &["hook", "setup", "work", "turn", "payoff", "ask"];
/// The frame shapes and their sizes.
pub const SHAPES: &[(&str, u32, u32)] = &[("16:9", 1920, 1080), ("9:16", 1080, 1920), ("1:1", 1080, 1080), ("4:5", 1080, 1350), ("4:3", 1440, 1080), ("21:9", 2520, 1080)];
/// The ways into a shot: the engine's transition and its seconds ("" = a plain cut).
pub const CUTS: &[(&str, &str, f64)] =
    &[("cut", "", 0.0), ("on action", "", 0.0), ("match", "", 0.0), ("dissolve", "fade", 0.5), ("push", "slideleft", 0.4), ("whip", "hblur", 0.25), ("dip", "fadeblack", 0.6)];
/// What an event can expect.
pub const EXPECT: &[&str] = &["darker", "brighter", "changes", "moves", "still", "sound"];

// ---------- state.json: joEdit's record ----------

/// One still or clip made (or given) for a shot.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Take {
    pub take: u32,
    pub file: String,
    pub recipe: String, // a fingerprint of what it was made from ("given" for the agent's own file)
    pub prompt: String,
    pub refs: Vec<String>,
    pub seed: u32,
    pub engine: String,
    pub seconds: f64,  // how long it took to make
    pub duration: f64, // clips
    pub faults: Vec<Value>,
    pub made: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Pick {
    pub take: u32,
    pub why: String,
    pub at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShotState {
    pub stills: Vec<Take>,
    pub clips: Vec<Take>,
    /// The last take numbers given out, also to takes still being made: [stills, clips].
    pub numbers: [u32; 2],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub still: Option<Pick>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clip: Option<Pick>,
}

/// A file joEdit made for the film (a line, a sound, a reference picture) and what it was made from.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Made {
    pub file: String,
    pub recipe: String,
    pub duration: f64,
    pub engine: String,
    pub hit: f64, // a sound: seconds until its loudest moment, which is what lands on the cue's time
}

/// The last render: where it is, what it was made from and where each shot is in it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Rendered {
    pub id: String, // of this render: a review belongs to one, and its plan is kept in .joedit-cache/plan-<id>.json
    pub file: String,
    pub stamp: String, // the file's size and time when it was written
    pub draft: bool,
    pub plan: String,
    pub length: f64,
    pub shots: Vec<Placed>,
    pub faults: Vec<Fault>,
    pub at: String,
    pub review: Option<u32>, // the round that reviewed it
}

/// A shot in the finished film.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Placed {
    pub id: String,
    pub start: f64,
    pub end: f64,
    pub picture: String, // clip, still, footage, image, canvas, html, 3d, color, continued or card
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Reviewed {
    pub round: u32,
    pub draft: bool,
    pub folder: String,
    #[serde(rename = "P0")]
    pub p0: usize,
    #[serde(rename = "P1")]
    pub p1: usize,
    #[serde(rename = "P2")]
    pub p2: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub version: u32,
    pub shots: IndexMap<String, ShotState>,
    pub references: IndexMap<String, Made>, // by cast name
    pub lines: IndexMap<String, Made>,      // by shot
    pub sounds: IndexMap<String, Made>,     // by recipe
    #[serde(skip_serializing_if = "Option::is_none")]
    pub render: Option<Rendered>,
    pub reviews: Vec<Reviewed>,
}

// ---------- Faults ----------

/// Something wrong, with a stable code. P0: do not deliver. P1: should be fixed. P2: a note.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Fault {
    pub code: String,
    pub level: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shot: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<Value>, // seconds in the film, or [start, end]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>, // where in film.json (a JSON pointer)
    pub evidence: String,
    pub fix: String,
}

/// Every code film can answer with, its level and what it means. Codes never change meaning.
pub const FAULTS: &[(&str, &str, &str)] = &[
    // The plan (film check).
    ("unknown-field", "P0", "a field film.json does not have"),
    ("wrong-value", "P0", "a value of the wrong kind, or outside its range"),
    ("no-shots", "P0", "the film has no shots"),
    ("bad-id", "P0", "a shot's id is missing, repeated or not a simple name"),
    ("missing-see", "P0", "a shot does not say what a stranger sees"),
    ("unknown-name", "P0", "a cast name, place, shot or event that is not in the film"),
    ("file-missing", "P0", "a file the plan names is not there"),
    ("two-pictures", "P0", "a shot names more than one source for its picture"),
    ("footage-short", "P0", "the shot asks for more footage than there is"),
    ("engine-missing", "P0", "a shot needs an engine that is not installed, and has nothing else to show"),
    ("text-too-fast", "P0", "text is on screen for less than its reading time"),
    ("lines-overlap", "P0", "two lines are spoken at once"),
    ("event-outside", "P0", "an event is not inside its shot"),
    ("consent-missing", "P0", "a real person is made to speak without a consent record"),
    ("line-lengthens", "P2", "a line is longer than its shot, so the shot is made longer"),
    ("cue-outside", "P1", "a sound starts after its shot has ended"),
    ("no-hook", "P1", "no shot has the job of the hook"),
    ("no-payoff", "P1", "no shot has the job of the payoff"),
    ("payoff-place", "P1", "the payoff starts too early or too late"),
    ("same-framing", "P1", "two shots in a row in one place have the same size and angle"),
    ("same-length", "P1", "three shots in a row have the same length"),
    ("mostly-cards", "P1", "too much of the film is plain cards"),
    ("many-transitions", "P1", "too many kinds of transition"),
    ("two-moves", "P1", "a shot has more than one camera move"),
    ("feeling-words", "P1", "`see` names a feeling, not something seen"),
    ("stock-words", "P1", "words every generated ad uses"),
    ("stock-look", "P1", "a look every generated film has"),
    ("length-off", "P1", "the film is not the length it should be"),
    ("no-duration", "P1", "a shot has no length of its own"),
    ("long-take", "P1", "a generated shot is longer than models hold together"),
    ("dead-time", "P1", "nothing changes for too long"),
    ("empty-opening", "P1", "the first frame has nothing happening in it"),
    ("no-look", "P1", "generated shots without the film's medium or light"),
    ("font-missing", "P1", "the film's font is not installed"),
    ("text-small", "P1", "text too small to read on a phone"),
    ("last-text-short", "P1", "the last words are on screen for under 2 seconds"),
    ("text-long-line", "P2", "a line of text over six words"),
    ("captions-over-text", "P1", "captions and a text want the same place"),
    ("idea-is-request", "P2", "the idea is still the request, word for word"),
    ("stills-only", "P2", "no video model: the generated shots are stills with a camera move"),
    // What was made (film stills, shoot, render, review).
    ("card-in-film", "P0", "a shot has no picture yet: the film shows its storyboard card"),
    ("line-missing", "P0", "a line is not in the film"),
    ("event-missed", "P0", "something that must happen did not"),
    ("still-not-animated", "P1", "a shot shows its still though a clip could be made"),
    ("take-not-chosen", "P1", "a take is in the film that nobody approved"),
    ("take-out-of-date", "P1", "the shot changed after its take was made"),
    ("sound-missing", "P1", "a sound is not in the film"),
    ("music-missing", "P1", "the music is not in the film"),
    ("blank-picture", "P0", "a take is one flat color"),
    ("unwanted-text", "P1", "the picture model wrote letters into the picture"),
    ("film-out-of-date", "P1", "film.json or a pick changed after this render"),
];

/// Codes that a reviewer measures (look::review_cut owns them; here for the stand-in).
fn level_of(code: &str) -> &'static str {
    FAULTS.iter().find(|(name, _, _)| *name == code).map_or("P1", |(_, level, _)| level)
}

fn fault(code: &str, shot: Option<&str>, evidence: impl Into<String>, fix: impl Into<String>) -> Fault {
    debug_assert!(FAULTS.iter().any(|(name, _, _)| *name == code), "{code} is not in FAULTS");
    Fault { code: code.into(), level: level_of(code).into(), shot: shot.map(str::to_string), at: None, path: None, evidence: evidence.into(), fix: fix.into() }
}

impl Rendered {
    // The file is there, and is the one this render wrote.
    fn is_whole(&self) -> bool {
        !self.stamp.is_empty() && self.stamp == stamp_of(&self.file)
    }
}

impl Fault {
    fn at(mut self, seconds: f64) -> Fault {
        self.at = Some(json!(round(seconds)));
        self
    }
    fn path(mut self, path: impl Into<String>) -> Fault {
        self.path = Some(path.into());
        self
    }
}

fn count(faults: &[Fault], level: &str) -> usize {
    faults.iter().filter(|f| f.level == level).count()
}

// The faults that are meant (the shot's or the film's "allow" says why), taken out. A P0 is never allowed.
fn without_allowed(film: &Film, faults: Vec<Fault>) -> (Vec<Fault>, Vec<Value>) {
    let mut allowed = Vec::new();
    let mut kept = Vec::new();
    for fault in faults {
        let shot = fault.shot.as_deref().and_then(|id| film.shots.iter().find(|s| s.id == id));
        let why = shot.and_then(|s| s.allow.get(&fault.code)).or_else(|| film.allow.get(&fault.code)).filter(|why| !why.trim().is_empty());
        match why {
            Some(why) if fault.level != "P0" => allowed.push(json!({ "code": fault.code, "shot": fault.shot, "why": why })),
            _ => kept.push(fault),
        }
    }
    let mut kept = together(kept);
    kept.sort_by(|a, b| a.level.cmp(&b.level)); // stable: the plan's order within a level
    (kept, allowed)
}

// The same fault in several shots is said once, with the other shots' names.
fn together(faults: Vec<Fault>) -> Vec<Fault> {
    let mut kept: Vec<(Fault, Vec<String>)> = Vec::new();
    for fault in faults {
        match kept.iter_mut().find(|(first, _)| first.shot.is_some() && (&first.code, &first.evidence, &first.fix) == (&fault.code, &fault.evidence, &fault.fix)) {
            Some((first, others)) => others.extend(fault.shot.filter(|shot| first.shot.as_ref() != Some(shot))),
            None => kept.push((fault, Vec::new())),
        }
    }
    kept.into_iter()
        .map(|(mut fault, others)| {
            if !others.is_empty() {
                fault.evidence += &format!(" (also {})", others.join(", "));
            }
            fault
        })
        .collect()
}

// ---------- The engines film directs ----------

pub use look::ReviewShot;
pub use picture::Generate;
pub use sound::GenerateSound;
pub use video::GenerateVideo;

/// The engines a film uses. `can_...` answers { installed, engine, install, secondsPerItem }.
#[derive(Clone, Copy)]
pub struct Engines {
    pub can_picture: fn() -> Value,
    pub picture: fn(&str, &Generate) -> Result<Answer>,
    pub can_video: fn() -> Value,
    pub video: fn(&str, &GenerateVideo) -> Result<Answer>,
    pub can_talk: fn() -> Value,
    pub talk: fn(&str, &str, &str, &str) -> Result<Answer>, // photo, voice, output, consent
    pub can_sound: fn() -> Value,
    pub sound: fn(&str, &GenerateSound) -> Result<Answer>,
    pub can_voice: fn() -> Value,
    pub voice: fn(&str, &str, &VoiceSpec) -> Result<Answer>,
    pub can_music: fn() -> Value,
    pub music: fn(&str, &str, f64) -> Result<Answer>, // output, prompt, seconds
    pub review_clip: fn(&str, Option<&str>) -> Result<Value>,
    pub review_cut: fn(&str, &[ReviewShot], &str) -> Result<Value>,
}

impl Engines {
    /// What this computer has.
    pub fn here() -> Engines {
        Engines {
            can_picture: picture::can_generate,
            picture: picture::generate,
            can_video: video::can_generate,
            video: video::generate,
            can_talk: voice::can_talk,
            talk: |photo, speech, output, consent| voice::talk(photo, speech, output, consent, &voice::TalkOptions::default()),
            can_sound: sound::can_generate,
            sound: sound::generate,
            can_voice: voice::can_generate,
            voice: |output, text, spec| {
                let options = voice::SpeakOptions { voice: spec.name.clone(), speed: spec.speed, engine: spec.engine.clone(), style: spec.style.clone(), ..Default::default() };
                voice::speak(output, text, &options)
            },
            can_music: || json!({ "installed": is_pack_installed("song"), "engine": "ace-step", "install": format!("{CLI} install song"), "secondsPerItem": null }),
            music: |output, prompt, seconds| music::song(output, prompt, &music::SongOptions { duration: Some(seconds), seed: Some(f64::from(seed_of(prompt, 1))), ..Default::default() }),
            review_clip: look::review_clip,
            review_cut: look::review_cut,
        }
    }
}

fn installed(can: &Value) -> bool {
    can["installed"] == json!(true)
}

// ---------- The film's folder ----------

fn fingerprint(value: &Value) -> String {
    hex::encode(Sha256::digest(json_text(value)))[..16].to_string()
}

// What is in a file (its SHA-256, worked out once while it does not change; "" when it is not there): takes are made
// from files, and a film's folder that is copied or moved keeps its takes.
fn contents_of(file: &str) -> String {
    static KNOWN: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());
    // The time to the last digit: a file can be written twice within a millisecond.
    let Some((size, time)) = fs::metadata(file).ok().and_then(|stats| Some((stats.len(), stats.modified().ok()?))) else { return String::new() };
    let key = format!("{file}:{size}:{time:?}");
    if let Some(sum) = KNOWN.lock().unwrap_or_else(PoisonError::into_inner).get(&key) {
        return sum.clone();
    }
    let sum = sha256_of(Path::new(file)).unwrap_or_default();
    KNOWN.lock().unwrap_or_else(PoisonError::into_inner).insert(key, sum.clone());
    sum
}

// A file's size and time: enough to see that another one took its place. "" when it is not there.
fn stamp_of(file: &str) -> String {
    fs::metadata(file).map_or_else(|_| String::new(), |stats| format!("{}:{}", stats.len(), modified_ms(&stats)))
}

// A take's seed: from what it is made from and its number, so the same plan gives the same takes.
fn seed_of(recipe: &str, take: u32) -> u32 {
    let digest = Sha256::digest(format!("{recipe}:{take}"));
    u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]) >> 1
}

/// A film's folder, read: its plan, its record, and what is wrong with the plan's form.
pub struct Project {
    pub folder: String, // as given, for the commands `next` names
    base: String,       // absolute
    pub film: Film,
    raw: Value,
    pub state: State,
    broken: Vec<Fault>,
}

impl Project {
    /// Read a film's folder (or its film.json).
    pub fn open(folder: &str) -> Result<Project> {
        if folder.is_empty() {
            bail!("Give the film's folder, e.g. {CLI} film status bakery");
        }
        let folder = if has_extension(folder, &["json"]) { Path::new(folder).parent().map(path_string).filter(|f| !f.is_empty()).unwrap_or_else(|| ".".into()) } else { folder.to_string() };
        let file = file_in(&folder, "film.json");
        if !Path::new(&file).is_file() {
            bail!("There is no film.json in {folder}. Start one: {CLI} film new {} --idea \"...\"", quoted(&folder));
        }
        let raw = read_json(&file)?;
        let mut broken = Vec::new();
        check_keys(&raw, &mut broken);
        let film = match serde_path_to_error::deserialize::<_, Film>(raw.clone()) {
            Ok(film) => without_blanks(film),
            Err(error) => {
                let path = error.path().to_string();
                broken.push(fault("wrong-value", None, format!("{path}: {}", form_of(&path, &error.inner().to_string())), format!("correct {path} in film.json")).path(pointer(&path)));
                Film::default()
            }
        };
        let base = dunce::canonicalize(&folder).map(path_string).unwrap_or_else(|_| folder.clone());
        let state = read_state(&base)?;
        Ok(Project { folder, base, film, raw, state, broken })
    }

    // A file of the film: names in film.json and state.json are relative to its folder.
    fn path(&self, name: &str) -> String {
        if Path::new(name).is_absolute() { name.to_string() } else { path_string(Path::new(&self.base).join(name)) }
    }

    // Change the record: read it again first, one program at a time, so a job running beside this one loses nothing.
    fn change(&mut self, work: impl FnOnce(&mut State)) -> Result<()> {
        let name = self.path(".joedit-cache/state.lock");
        make_folder(&name)?;
        let lock = fs::OpenOptions::new().create(true).truncate(false).write(true).open(&name).with_context(|| format!("Could not write {name}"))?;
        // It is let go when `lock` is dropped, also by a program that stops. Some network disks have no locks.
        if let Err(error) = lock.lock()
            && error.kind() != std::io::ErrorKind::Unsupported
        {
            bail!("Could not lock {name}: {error}");
        }
        self.state = read_state(&self.base)?;
        self.state.version = 1;
        work(&mut self.state);
        write_json_file(file_in(&self.base, "state.json"), &self.state)
    }

    // Stop when film.json cannot be read as a film, or a shot's id cannot be a file's name: nothing is written before this.
    fn readable(&self) -> Result<()> {
        let bad_id = (0..self.film.shots.len()).find_map(|n| id_fault(&self.film, n));
        if self.broken.is_empty() && bad_id.is_none() && !self.film.shots.is_empty() {
            return Ok(());
        }
        let first = self.broken.first().or(bad_id.as_ref()).map(|f| format!("{} ({})", f.evidence, f.fix)).unwrap_or_else(|| "it has no shots".into());
        bail!("film.json is not ready: {first}. See everything: {CLI} film check {}", quoted(&self.folder))
    }

    fn shot(&self, id: &str) -> Option<&Shot> {
        self.film.shots.iter().find(|s| s.id == id)
    }

    fn take(&self, id: &str, clip: bool) -> Option<&Take> {
        let shot = self.state.shots.get(id)?;
        let (takes, pick) = if clip { (&shot.clips, &shot.clip) } else { (&shot.stills, &shot.still) };
        let pick = pick.as_ref()?;
        takes.iter().find(|t| t.take == pick.take && Path::new(&self.path(&t.file)).is_file())
    }

    // The still or clip a shot shows: the approved one, else the newest (true when nobody approved it).
    fn shown(&self, id: &str, clip: bool) -> Option<(&Take, bool)> {
        if let Some(take) = self.take(id, clip) {
            return Some((take, false));
        }
        let shot = self.state.shots.get(id)?;
        let takes = if clip { &shot.clips } else { &shot.stills };
        takes.iter().rev().find(|t| Path::new(&self.path(&t.file)).is_file()).map(|t| (t, true))
    }

    // Who agreed that the people in a talking shot are made to speak (check and shoot both ask). A fault when a real
    // person may be in it and nobody did: someone in the cast has a picture, or the shot's own picture was given.
    fn consent(&self, shot: &Shot) -> Result<String, Box<Fault>> {
        if !shot.talks() {
            return Ok(String::new());
        }
        let speaker = shot.spoken().and_then(|line| line.by);
        let people: Vec<(&String, Description)> = speaker.iter().chain(&shot.cast).filter_map(|name| Some((name, self.film.cast.get(name)?.full()))).collect();
        let agreed = |who: &Description| who.consent.clone().filter(|text| !text.trim().is_empty());
        let missing = |evidence: String, fix: &str| Err(Box::new(fault("consent-missing", Some(&shot.id), evidence, fix).path("/cast")));
        if let Some((name, _)) = people.iter().find(|(_, who)| who.picture.is_some() && agreed(who).is_none()) {
            return missing(format!("the picture of a real person (\"{name}\") is made to speak"), "add who agreed and when to the cast member: \"consent\": \"Ana Miller agreed by mail, 2 May 2026\"");
        }
        // The one who speaks has to agree. When the line does not say who that is, everyone in the shot has to.
        let speakers: Vec<&String> = speaker.as_ref().map_or_else(|| shot.cast.iter().collect(), |name| vec![name]);
        let said: Option<Vec<String>> = speakers.iter().map(|name| agreed(&self.film.cast.get(*name)?.full())).collect();
        if let Some(said) = said.filter(|said| !said.is_empty()) {
            return Ok(said.join("; "));
        }
        if self.has_given_face(shot) {
            let names = if speakers.is_empty() { String::new() } else { format!(" ({} speaks)", speakers.iter().map(|name| format!("\"{name}\"")).collect::<Vec<_>>().join(" or ")) };
            return missing(format!("the shot's picture is yours, or was made from one of yours, so its face may be a real person's{names}"), "name the speaker in `cast` and as the line's `by`, with \"consent\": who agreed and when, or that no real person is pictured");
        }
        Ok("The face was made by a picture model: no real person is pictured.".into())
    }

    // The picture a shot's clip starts from is the agent's own, or was made from one that shows more than a place.
    fn has_given_face(&self, shot: &Shot) -> bool {
        if let Source::Continue(other) = shot.source() {
            return self.take(&other, true).is_some_and(|clip| clip.recipe == "given") || self.earlier(&shot.id, &other).is_some_and(|before| self.has_given_face(before));
        }
        let places: Vec<String> = self.film.places.values().filter_map(|place| place.full().picture).collect();
        let own = |file: &String| !file.starts_with("refs/") && !file.starts_with("stills/") && !places.contains(file);
        self.take(&shot.id, false).is_some_and(|still| still.recipe == "given" || still.refs.iter().any(own))
    }

    // The film has nothing of its own to show for this shot yet (nor for the one it carries on from).
    fn is_bare(&self, shot: &Shot) -> bool {
        match shot.source() {
            Source::Generated => self.shown(&shot.id, false).is_none() && self.shown(&shot.id, true).is_none(),
            Source::Scene3d(_) => self.shown(&shot.id, true).is_none(),
            Source::Continue(other) => self.shown(&shot.id, true).is_none() && self.earlier(&shot.id, &other).is_none_or(|before| self.is_bare(before)),
            Source::Color(_) => false,
            Source::Footage(file) | Source::Image(file) | Source::Canvas(file) | Source::Html(file) => !Path::new(&self.path(&file)).is_file(),
        }
    }

    // The shot called `other`, when it comes before `id`.
    fn earlier(&self, id: &str, other: &str) -> Option<&Shot> {
        self.film.shots.iter().take_while(|s| s.id != id).find(|s| s.id == other)
    }

    // Where a shot is: its own place, or the one of the shot it carries on from.
    fn place_of<'a>(&'a self, shot: &'a Shot) -> Option<&'a String> {
        let before = || match &shot.from {
            Some(FromSpec::Shot(other)) => self.earlier(&shot.id, other).and_then(|before| self.place_of(before)),
            _ => None,
        };
        shot.place.as_ref().or_else(before)
    }

    // What a render is made from: the plan and what each shot shows.
    fn plan_key(&self) -> String {
        let shown = |shot: &Shot, clip: bool| self.shown(&shot.id, clip).map(|(take, _)| self.named(&take.file));
        let takes: Vec<Value> = self.film.shots.iter().map(|s| json!([shown(s, false), shown(s, true)])).collect();
        // A drawing, a picture or a sound that was edited makes another film too.
        let mut files: Vec<String> = Vec::new();
        for name in names_of_files(&self.raw) {
            files.push(format!("{name}:{}", stamp_of(&self.path(&name))));
        }
        fingerprint(&json!([self.raw, takes, files]))
    }

    // The plan as it was when a film was rendered.
    fn rendered_plan(&self, id: &str) -> String {
        self.path(&format!(".joedit-cache/plan-{id}.json"))
    }
}

// `film new` leaves fields blank to be filled in: a blank name is no name.
fn without_blanks(mut film: Film) -> Film {
    for shot in &mut film.shots {
        for field in [&mut shot.place, &mut shot.video, &mut shot.image, &mut shot.canvas, &mut shot.html, &mut shot.scene3d, &mut shot.color, &mut shot.start, &mut shot.end, &mut shot.depth, &mut shot.reframe, &mut shot.fit] {
            *field = field.take().filter(|text| !text.trim().is_empty());
        }
    }
    film
}

// When a file was last changed, in milliseconds.
fn modified_ms(stats: &fs::Metadata) -> u64 {
    stats.modified().ok().and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis() as u64)
}

fn read_state(base: &str) -> Result<State> {
    let file = file_in(base, "state.json");
    if !Path::new(&file).exists() {
        return Ok(State::default());
    }
    read_json_as(&file).context("state.json is joEdit's own record. Move it away to start a new one (the takes stay in stills/ and clips/)")
}

// Every text in film.json that looks like a file name.
fn names_of_files(value: &Value) -> Vec<String> {
    match value {
        Value::String(text) if !text.contains('\n') && is_file_name(text) => vec![text.clone()],
        Value::Array(items) => items.iter().flat_map(names_of_files).collect(),
        Value::Object(map) => map.values().flat_map(names_of_files).collect(),
        _ => Vec::new(),
    }
}

fn is_file_name(text: &str) -> bool {
    let end = extension(text);
    !end.is_empty() && end.len() <= 5 && end.chars().all(|c| c.is_ascii_alphanumeric()) && !text.ends_with('.')
}

// A path or name as it is typed in a shell.
fn quoted(text: &str) -> String {
    if text.chars().all(|c| c.is_alphanumeric() || "-_./\\:~".contains(c)) && !text.is_empty() { text.to_string() } else { format!("\"{text}\"") }
}

fn pointer(path: &str) -> String {
    format!("/{}", path.replace(['.', '['], "/").replace(']', ""))
}

// What a field takes, when serde's own words would not help.
fn form_of(path: &str, error: &str) -> String {
    let last = path.rsplit(['.']).next().unwrap_or("").split('[').next().unwrap_or("");
    let form = match last {
        "line" => "the words, or {\"says\": \"...\", \"by\": \"baker\", \"file\": \"take.wav\"}",
        "text" => "the words, or {\"words\": \"...\", \"place\": \"lower third\", \"at\": 0.5}, or a list of those",
        "cut" => "a name (cut, on action, match, dissolve, push, whip, dip) or {\"type\": \"fade\", \"duration\": 0.5}",
        "from" => "seconds into the footage, or the id of the shot it carries on from",
        "prompt" => "the still's prompt, or {\"still\": \"...\", \"clip\": \"...\"}",
        "cues" => "a list like [{\"sound\": \"shop bell\", \"at\": 0.6}]",
        "ambience" => "a sound for each place, e.g. {\"kitchen\": \"low oven hum\"} or {\"kitchen\": {\"sound\": \"hum.wav\", \"volume\": 0.4}}",
        "cast" | "places" => "names with their descriptions, e.g. {\"baker\": \"a woman in her fifties\"} (in a shot: a list of those names)",
        _ => return error.to_string(),
    };
    format!("it is {form}")
}

fn check_keys(raw: &Value, faults: &mut Vec<Fault>) {
    let mut look = |place: &str, value: &Value, known: &[&str]| {
        let Some(map) = value.as_object() else { return };
        for key in map.keys().filter(|key| !known.contains(&key.as_str())) {
            let shot = place.strip_prefix("shots/").and_then(|p| p.split('/').next()).and_then(|n| n.parse::<usize>().ok()).and_then(|n| raw["shots"][n]["id"].as_str());
            let fix = match key.as_str() {
                "seed" => "leave it out: joEdit picks the seeds and keeps them in state.json".to_string(),
                _ => closest(key, known).map(|near| format!("did you mean \"{near}\"?")).unwrap_or_else(|| format!("fields here: {}", known.join(", "))),
            };
            faults.push(fault("unknown-field", shot, format!("\"{key}\" is not a field {}", if place.is_empty() { "of film.json".into() } else { format!("of {}", place.replace('/', " ")) }), fix).path(format!("/{place}{}{key}", if place.is_empty() { "" } else { "/" })));
        }
    };
    look("", raw, FILM_KEYS);
    look("look", &raw["look"], LOOK_KEYS);
    look("look/palette", &raw["look"]["palette"], PALETTE_KEYS);
    look("type", &raw["type"], TYPE_KEYS);
    look("voice", &raw["voice"], VOICE_KEYS);
    look("sound", &raw["sound"], SOUND_KEYS);
    look("sound/music", &raw["sound"]["music"], MUSIC_KEYS);
    for (group, known) in [("cast", DESCRIBED_KEYS), ("places", DESCRIBED_KEYS)] {
        for (name, value) in raw[group].as_object().into_iter().flatten() {
            look(&format!("{group}/{name}"), value, known);
        }
    }
    for (name, value) in raw["sound"]["ambience"].as_object().into_iter().flatten() {
        look(&format!("sound/ambience/{name}"), value, SOUND_OF_KEYS);
    }
    for (n, shot) in raw["shots"].as_array().into_iter().flatten().enumerate() {
        let place = format!("shots/{n}");
        look(&place, shot, SHOT_KEYS);
        look(&format!("{place}/line"), &shot["line"], LINE_KEYS);
        look(&format!("{place}/cut"), &shot["cut"], CUT_KEYS);
        look(&format!("{place}/prompt"), &shot["prompt"], PROMPT_KEYS);
        look(&format!("{place}/text"), &shot["text"], TEXT_KEYS);
        for (list, known) in [("text", TEXT_KEYS), ("cues", CUE_KEYS), ("events", EVENT_KEYS)] {
            for (k, item) in shot[list].as_array().into_iter().flatten().enumerate() {
                look(&format!("{place}/{list}/{k}"), item, known);
            }
        }
    }
}

// ---------- Shots: where their picture comes from ----------

#[derive(Debug, Clone, PartialEq)]
enum Source {
    Footage(String),
    Image(String),
    Canvas(String),
    Html(String),
    Scene3d(String),
    Color(String),
    Continue(String), // carries on from another shot's last frame
    Generated,
}

impl Shot {
    fn sources(&self) -> Vec<Source> {
        let mut found = Vec::new();
        found.extend(self.video.clone().map(Source::Footage));
        found.extend(self.image.clone().map(Source::Image));
        found.extend(self.canvas.clone().map(Source::Canvas));
        found.extend(self.html.clone().map(Source::Html));
        found.extend(self.scene3d.clone().map(Source::Scene3d));
        found.extend(self.color.clone().map(Source::Color));
        if let Some(FromSpec::Shot(id)) = &self.from {
            found.push(Source::Continue(id.clone()));
        }
        found
    }

    fn source(&self) -> Source {
        self.sources().into_iter().next().unwrap_or(Source::Generated)
    }

    // A video model makes its clip: a generated shot, or one that carries on and in which something happens.
    fn wants_clip(&self) -> bool {
        match self.source() {
            Source::Generated => true,
            Source::Continue(_) => !self.action.trim().is_empty(),
            _ => false,
        }
    }

    fn texts(&self) -> Vec<ScreenText> {
        self.text.as_ref().map(TextSpec::list).unwrap_or_default().into_iter().filter(|t| !t.words.trim().is_empty()).collect()
    }

    fn spoken(&self) -> Option<Line> {
        self.line.as_ref().map(LineSpec::full).filter(|line| !line.says.trim().is_empty() || line.file.is_some())
    }

    // Its line is said on camera.
    fn talks(&self) -> bool {
        self.speaks && self.spoken().is_some()
    }

    fn event_at(&self, id: &str) -> Option<f64> {
        self.events.iter().find(|e| e.id == id).map(|e| e.at)
    }

    // When a cue sounds, in seconds after the shot starts. None: it names an event the shot does not have.
    fn cue_at(&self, cue: &Cue) -> Option<f64> {
        match &cue.at {
            None => Some(0.0),
            Some(When::Seconds(at)) => Some(*at),
            Some(When::Event(text)) => {
                if let Some(at) = self.event_at(text.trim()) {
                    return Some(at);
                }
                let split = text.rfind(['+', '-']).filter(|at| *at > 0)?;
                let shift = js_number(text[split..].trim().trim_start_matches('+'));
                self.event_at(text[..split].trim()).filter(|_| shift.is_finite()).map(|at| at + shift)
            }
        }
    }

    // The transition into this shot: (engine name, seconds, settings). None: a plain cut.
    fn enters_with(&self) -> Option<(String, f64, Option<String>)> {
        match self.cut.as_ref()? {
            CutSpec::Name(name) => CUTS.iter().find(|(cut, _, _)| cut == name).filter(|(_, kind, _)| !kind.is_empty()).map(|(_, kind, seconds)| (kind.to_string(), *seconds, None)),
            CutSpec::Full { kind, duration, set } => match CUTS.iter().find(|(cut, _, _)| cut == kind) {
                Some((_, "", _)) => None,
                Some((_, name, seconds)) => Some((name.to_string(), duration.unwrap_or(*seconds), set.clone())),
                None => Some((kind.clone(), duration.unwrap_or(0.5), set.clone())),
            },
        }
    }

    fn cut_name(&self) -> String {
        match &self.cut {
            None => "cut".into(),
            Some(CutSpec::Name(name)) => name.clone(),
            Some(CutSpec::Full { kind, .. }) => kind.clone(),
        }
    }
}

// Words for a reader's or a speaker's pace. Chinese and Japanese are written without spaces: two letters are about a word.
fn count_words(text: &str) -> f64 {
    let dense = |c: char| matches!(u32::from(c), 0x3040..=0x30FF | 0x3400..=0x9FFF | 0xAC00..=0xD7AF);
    let packed = text.chars().filter(|c| dense(*c)).count() as f64 / 2.0;
    let spaced = text.split_whitespace().filter(|w| w.chars().any(|c| c.is_alphanumeric() && !dense(c))).count() as f64;
    packed + spaced
}

// ---------- Time: when each shot, line and text is in the film ----------

/// A shot's place in time. A transition into it starts at `start`; the shot before goes on under it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Slot {
    pub start: f64,
    pub end: f64,
    enter: Option<(String, f64, Option<String>)>,
    under: f64, // seconds it goes on under the next shot's transition
    line: Option<[f64; 2]>,
    asked: Option<f64>, // the length it asked for, when its line made it longer
}

impl Slot {
    fn length(&self) -> f64 {
        self.end - self.start
    }
}

/// The whole film in time.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Timeline {
    pub fps: f64,
    pub width: u32,
    pub height: u32,
    pub slots: Vec<Slot>,
    pub length: f64,
    pub estimated: bool, // a line is not recorded yet, so its length is a guess
}

fn frame_size(film: &Film) -> Option<(u32, u32)> {
    let shape = film.shape.trim();
    if shape.is_empty() {
        return Some((1920, 1080));
    }
    if let Some((_, w, h)) = SHAPES.iter().find(|(name, _, _)| *name == shape) {
        return Some((*w, *h));
    }
    let (w, h) = shape.split_once('x')?;
    let (w, h) = (w.parse().ok()?, h.parse().ok()?);
    ((16..=8192).contains(&w) && (16..=8192).contains(&h) && w % 2 == 0 && h % 2 == 0).then_some((w, h))
}

const WORDS_A_SECOND: f64 = 2.4; // about how fast a calm voice speaks; only until the line is spoken

impl Project {
    fn line_recipe(&self, line: &Line) -> String {
        fingerprint(&json!([line.says, self.voice_of(line)]))
    }

    fn voice_of(&self, line: &Line) -> VoiceSpec {
        let own = line.by.as_ref().and_then(|name| self.film.cast.get(name)).and_then(|c| c.full().voice);
        VoiceSpec { name: own.or_else(|| self.film.voice.name.clone()), style: line.style.clone().or_else(|| self.film.voice.style.clone()), ..self.film.voice.clone() }
    }

    // How long a line lasts: (seconds, measured). Before it is spoken this is a guess from its words.
    fn line_length(&self, shot: &Shot, line: &Line) -> (f64, bool) {
        if let Some(file) = &line.file {
            return sound::info(&self.path(file)).map_or((count_words(&line.says) / WORDS_A_SECOND, false), |info| (info.duration, true));
        }
        match self.state.lines.get(&shot.id).filter(|made| made.recipe == self.line_recipe(line) && Path::new(&self.path(&made.file)).is_file()) {
            Some(made) => (made.duration, true),
            None => (count_words(&line.says) / (WORDS_A_SECOND * self.film.voice.speed.unwrap_or(1.0).max(0.1)) + 0.2, false),
        }
    }

    // How long footage has a picture: its sound may go on after it. None: it cannot be read.
    fn footage_length(&self, clip: &str) -> Option<f64> {
        Some(look::picture_length(&self.path(clip))).filter(|length| *length > 0.0)
    }

    // The length a shot asks for by itself. None: nothing says.
    fn asked_length(&self, shot: &Shot) -> Option<f64> {
        if shot.duration.is_some_and(|d| d > 0.0) {
            return shot.duration;
        }
        let Source::Footage(clip) = shot.source() else { return None };
        let from = match shot.from {
            Some(FromSpec::Seconds(from)) => from,
            _ => 0.0,
        };
        let to = shot.to.or_else(|| self.footage_length(&clip))?;
        Some((to - from) / shot.speed.unwrap_or(1.0)).filter(|length| *length > 0.0)
    }

    /// When everything happens. A line longer than its shot (and its lead and tail) makes the shot longer.
    pub fn timeline(&self) -> Timeline {
        let fps = self.film.fps.filter(|f| *f > 0.0).unwrap_or(24.0);
        let (width, height) = frame_size(&self.film).unwrap_or((1920, 1080));
        let snap = |t: f64| js_round(t * fps) / fps;
        let shots = &self.film.shots;
        let facts: Vec<_> = shots.iter().map(|shot| (self.asked_length(shot), shot.spoken().map(|line| self.line_length(shot, &line)))).collect();
        let estimated = facts.iter().any(|(_, line)| line.is_some_and(|(_, measured)| !measured));
        // The shots one after another, each line running on after its shot for its tail.
        let lay = |tails: &[f64]| -> Vec<Slot> {
            let mut clock = 0.0;
            let mut slots = Vec::new();
            for ((shot, (asked, line)), tail) in shots.iter().zip(&facts).zip(tails) {
                let start: f64 = clock;
                let lead = shot.lead.unwrap_or(0.0).min(start); // nothing is heard before the film starts
                let mut length = asked.unwrap_or(if line.is_some() { 0.5 } else { 2.5 });
                if let Some((spoken, _)) = line {
                    // A breath before the cut, unless the line runs over it.
                    length = length.max(spoken - lead - tail + if *tail == 0.0 { 0.15 } else { 0.0 });
                }
                let end = snap(start + length).max(start + 1.0 / fps);
                clock = end;
                let longer = asked.filter(|asked| end - start > asked + 1.5 / fps);
                slots.push(Slot { start, end, enter: None, under: 0.0, line: line.map(|(spoken, _)| [start - lead, start - lead + spoken]), asked: longer });
            }
            slots
        };
        let end_of = |slots: &[Slot]| slots.last().map_or(0.0, |slot| slot.end);
        let mut tails: Vec<f64> = shots.iter().map(|shot| shot.tail.unwrap_or(0.0)).collect();
        let mut slots = lay(&tails);
        // A line can only run on over what follows: when that is too short (nothing follows the last shot), the shot it
        // starts in is made longer.
        for n in 0..slots.len() {
            if slots[n].line.is_some_and(|[_, until]| until > end_of(&slots) + 0.6 / fps) {
                tails[n] = end_of(&slots) - slots[n].end;
                slots = lay(&tails);
            }
        }
        let clock = end_of(&slots);
        // Transitions, in whole frames, at most 40% of the shorter shot.
        for n in 1..slots.len() {
            if let Some((kind, seconds, set)) = self.film.shots[n].enters_with() {
                let most = 0.4 * slots[n].length().min(slots[n - 1].length());
                let seconds = snap(seconds.min(most)).max(1.0 / fps);
                slots[n - 1].under = seconds;
                slots[n].enter = Some((kind, seconds, set));
            }
        }
        Timeline { fps, width, height, length: clock, slots, estimated }
    }
}

// ---------- Type: words on screen ----------

// The part of the frame text stays in: left, top, right, bottom. A phone app covers the top, the bottom and the right.
fn safe_area(width: u32, height: u32) -> [f64; 4] {
    let (w, h) = (f64::from(width), f64::from(height));
    if h > w * 1.5 { [w * 0.111, h * 0.15, w * 0.822, h * 0.65] } else { [w * 0.06, h * 0.08, w * 0.94, h * 0.92] }
}

const SMALLEST_TEXT: f64 = 0.026; // of the frame's short side
const FADE: f64 = 0.2; // text lands in this long

/// One text laid out: a line of it is a layer, so several lines line up on the left.
struct Lettering {
    lines: Vec<String>,
    size: f64,
    style: TextStyle,
    places: Vec<(f64, f64)>, // each line's centre, as parts of the frame
    area: [f64; 4],          // left, top, width, height as parts of the frame
}

fn lettering(film: &Film, text: &ScreenText, on_card: bool, width: u32, height: u32) -> Lettering {
    let (w, h) = (f64::from(width), f64::from(height));
    let [left, top, right, bottom] = safe_area(width, height);
    let short = w.min(h);
    let color = text.color.clone().or_else(|| film.style.color.clone()).or_else(|| Some(film.look.palette.ink.clone()).filter(|c| !c.is_empty())).unwrap_or_else(|| "#FFFFFF".into());
    let mut size = text.size.or(film.style.size).unwrap_or(0.06) * short;
    let style_of = |size: f64| TextStyle {
        size: Some(js_round(size)),
        font: Some(film.style.font.clone().unwrap_or_else(|| "Inter".into())),
        weight: Some(Weight::Number(text.weight.or(film.style.weight).unwrap_or(600.0))),
        color: Some(role_color(film, &color)),
        shadow: Some(if on_card { 0.0 } else { size * 0.5 }),
        shadow_color: Some("rgba(0,0,0,0.55)".into()),
        max_width: Some(right - left),
        ..Default::default()
    };
    // Smaller until the longest word fits a line and the lines fit the height.
    let mut style = style_of(size);
    for _ in 0..12 {
        style = style_of(size);
        let widest = text.words.split_whitespace().map(|word| text_width(word, &style)).fold(0.0, f64::max);
        let tall = measure_text(&text.words, &style).lines.len() as f64 * size * 1.16;
        if widest <= right - left && tall <= bottom - top {
            break;
        }
        size *= 0.9;
    }
    let lines: Vec<String> = measure_text(&text.words, &style).lines.into_iter().map(|line| line.trim().to_string()).collect();
    style.max_width = None;
    let (place, corner) = match &text.place {
        Some(TextPlace::Corner(corner)) => (String::new(), Some(*corner)),
        Some(TextPlace::Named(name)) => (name.to_lowercase(), None),
        None => ("lower third".into(), None),
    };
    let has = |words: &[&str]| words.iter().any(|word| place.contains(word));
    let step = size * 1.16;
    let tall = step * lines.len() as f64;
    let first = if let Some([_, y]) = corner {
        y * h
    } else if has(&["lower", "bottom"]) {
        bottom - tall
    } else if has(&["upper", "top"]) {
        top
    } else {
        h / 2.0 - tall / 2.0
    };
    let across = if has(&["right"]) {
        1.0
    } else if has(&["left", "third"]) {
        0.0
    } else {
        0.5
    };
    let widths: Vec<f64> = lines.iter().map(|line| text_width(line, &style)).collect();
    let widest = widths.iter().copied().fold(0.0, f64::max);
    let start = |wide: f64| corner.map_or(left + (right - left - wide) * across, |[x, _]| x * w);
    let centre = |wide: f64| (start(wide) + wide / 2.0) / w;
    let places = widths.iter().enumerate().map(|(n, wide)| (centre(*wide), (first + step * (n as f64 + 0.5)) / h)).collect();
    let area = [start(widest) / w, first / h, widest / w, tall / h];
    Lettering { lines, size, style, places, area }
}

// "ground", "light" and "ink" are the palette's colors; anything else is a color itself.
fn role_color(film: &Film, name: &str) -> String {
    let palette = &film.look.palette;
    let role = match name.trim() {
        "ground" => &palette.ground,
        "light" => &palette.light,
        "ink" => &palette.ink,
        other => return other.to_string(),
    };
    if role.is_empty() { if name.trim() == "ink" { "#FFFFFF".into() } else { "#20242A".into() } } else { role.clone() }
}

// When a text shows, in seconds after its shot starts: [from, until]. It waits for the transition into the shot.
fn text_span(text: &ScreenText, slot: &Slot) -> [f64; 2] {
    let after = slot.enter.as_ref().map_or(0.0, |(_, seconds, _)| seconds * 0.7);
    let from = text.at.unwrap_or(0.0).max(after);
    let until = text.duration.map_or(slot.length(), |d| (from + d).min(slot.length()));
    [from, until.max(from)]
}

// ---------- Words: camera moves, colors, and phrases to avoid ----------

// Camera words and the move they mean, the longer ones first.
const MOVES: &[(&str, &str)] = &[
    ("push in", "in"), ("push-in", "in"), ("dolly in", "in"), ("zoom in", "in"), ("move in", "in"), ("creep in", "in"), ("pull back", "out"), ("pull out", "out"), ("pull-back", "out"), ("dolly out", "out"),
    ("zoom out", "out"), ("pan left", "left"), ("track left", "left"), ("truck left", "left"), ("slide left", "left"), ("pan right", "right"), ("track right", "right"), ("truck right", "right"),
    ("slide right", "right"), ("tilt up", "up"), ("crane up", "up"), ("boom up", "up"), ("tilt down", "down"), ("crane down", "down"), ("boom down", "down"), ("orbit", "orbit"), ("arc around", "orbit"),
    ("whip pan", "whip"), ("follow", "follow"), ("tracking", "follow"), ("track", "follow"), ("rise", "up"), ("push", "in"), ("pull", "out"), ("pan", "right"),
];

fn moves_in(text: &str) -> Vec<&'static str> {
    let mut left = text.to_lowercase();
    let mut found = Vec::new();
    for (words, family) in MOVES {
        if left.contains(words) {
            left = left.replace(words, " ");
            if !found.contains(family) {
                found.push(*family);
            }
        }
    }
    found
}

fn is_locked(camera: &str) -> bool {
    let camera = camera.to_lowercase();
    ["locked", "static", "still", "tripod", "none"].iter().any(|word| camera.contains(word)) && moves_in(&camera).is_empty()
}

const FEELINGS: &[&str] = &[
    "beautiful", "stunning", "a sense of", "feeling of", "a mood of", "cinematic", "epic", "magical", "breathtaking", "evocative", "mesmerizing", "nostalgic", "emotional", "inspiring", "heartwarming", "captivating",
];
const STOCK_WORDS: &[&str] = &["introducing", "unlock", "seamless", "effortless", "supercharge", "revolutionary", "wait for it", "game-changer", "game changer", "next level", "look no further"];
const STOCK_LOOKS: &[&str] = &["purple to blue", "purple-to-blue", "purple gradient", "glass card", "glassmorphism", "floating particles", "glowing particles", "neon glow", "dark void", "lens flare", "floating orbs"];

fn phrase_in(text: &str, phrases: &[&'static str]) -> Option<&'static str> {
    let text = text.to_lowercase();
    let whole = |phrase: &str| {
        text.match_indices(phrase).any(|(at, _)| !text[..at].chars().next_back().is_some_and(char::is_alphanumeric))
    };
    phrases.iter().find(|phrase| whole(phrase)).copied()
}

// A color in words, for picture models (some would paint "#F2B46A" as letters).
fn color_words(color: &str) -> Option<String> {
    let [r, g, b, _] = color_rgba(color).ok()?;
    let (r, g, b) = (f64::from(r) / 255.0, f64::from(g) / 255.0, f64::from(b) / 255.0);
    let (most, least) = (r.max(g).max(b), r.min(g).min(b));
    let (light, range) = ((most + least) / 2.0, most - least);
    let depth = if light < 0.2 { "very dark " } else if light < 0.4 { "deep " } else if light > 0.85 { "pale " } else if light > 0.65 { "light " } else { "" };
    if range < 0.08 || (light > 0.92 && range < 0.16) {
        return Some(if light > 0.9 { "white".into() } else if light < 0.08 { "black".into() } else { format!("{depth}grey") });
    }
    let hue = hue_of(r, g, b);
    let name = match hue as u32 {
        0..=14 | 346..=360 => "red",
        15..=28 => if light < 0.4 { "brown" } else { "orange" },
        29..=45 => if light < 0.35 { "brown" } else { "amber" },
        46..=68 => "yellow",
        69..=160 => "green",
        161..=190 => "teal",
        191..=250 => if range / (1.0 - (2.0 * light - 1.0).abs()).max(0.01) < 0.4 { "slate blue" } else { "blue" },
        251..=290 => "purple",
        _ => "pink",
    };
    Some(format!("{depth}{name}"))
}

fn hue_of(r: f64, g: f64, b: f64) -> f64 {
    let (most, least) = (r.max(g).max(b), r.min(g).min(b));
    let range = (most - least).max(1e-9);
    let sixth = if most == r { ((g - b) / range).rem_euclid(6.0) } else if most == g { (b - r) / range + 2.0 } else { (r - g) / range + 4.0 };
    sixth * 60.0
}

// The look 3.2 gave everything: near-black with a violet accent.
fn is_stock_palette(palette: &Palette) -> bool {
    let of = |color: &str| color_rgba(color).ok().map(|[r, g, b, _]| (f64::from(r) / 255.0, f64::from(g) / 255.0, f64::from(b) / 255.0));
    let (Some(ground), Some(light)) = (of(&palette.ground), of(&palette.light)) else { return false };
    let dark = ground.0.max(ground.1).max(ground.2) < 0.13;
    let vivid = light.0.max(light.1).max(light.2) - light.0.min(light.1).min(light.2) > 0.35;
    dark && vivid && (235.0..295.0).contains(&hue_of(light.0, light.1, light.2))
}

// ---------- check: the plan's faults, before anything slow runs ----------

const LONG_TAKE: f64 = 6.0; // seconds a generated shot holds together
const DEAD_TIME: f64 = 3.0; // seconds with nothing changing

// Every fault of the plan, in the film's order.
fn plan_faults(project: &Project, engines: &Engines) -> Vec<Fault> {
    let film = &project.film;
    let mut faults = project.broken.clone();
    if film.shots.is_empty() {
        if project.raw["shots"].as_array().is_none_or(Vec::is_empty) {
            faults.push(fault("no-shots", None, "film.json has no shots", "add \"shots\": a list, each with an id, what is seen and a duration").path("/shots"));
        }
        return faults;
    }
    let time = project.timeline();
    film_faults(project, &time, &mut faults);
    for (n, shot) in film.shots.iter().enumerate() {
        shot_faults(project, &time, n, shot, &mut faults);
    }
    pacing_faults(project, &time, &mut faults);
    engine_faults(project, engines, &mut faults);
    faults
}

fn film_faults(project: &Project, time: &Timeline, faults: &mut Vec<Fault>) {
    let film = &project.film;
    let value = |path: &str, evidence: String, fix: &str| fault("wrong-value", None, evidence, fix).path(path);
    if !film.idea.is_empty() && film.idea == film.request {
        faults.push(fault("idea-is-request", None, "`idea` is the request, word for word", "write what the film says in one sentence with a because or a so (\"she is up at three so yours is warm at five\")").path("/idea"));
    }
    if frame_size(film).is_none() {
        faults.push(value("/shape", format!("shape \"{}\"", film.shape), &format!("use {} or a size like 1920x1080", SHAPES.iter().map(|s| s.0).collect::<Vec<_>>().join(", "))));
    }
    if film.fps.is_some_and(|fps| !(1.0..=120.0).contains(&fps)) {
        faults.push(value("/fps", format!("fps {}", film.fps.unwrap_or(0.0)), "use 24, 25, 30 or 60"));
    }
    let palette = &film.look.palette;
    for (name, color) in [("ground", &palette.ground), ("light", &palette.light), ("ink", &palette.ink)] {
        if !color.is_empty() && color_rgba(color).is_err() {
            faults.push(value(&format!("/look/palette/{name}"), format!("\"{color}\" is not a color"), "use a color like \"#14202B\""));
        }
    }
    if film.look.grain.is_some_and(|grain| !(0.0..=1.0).contains(&grain)) {
        faults.push(value("/look/grain", "grain is outside 0 to 1".into(), "0.05 to 0.1 looks like film"));
    }
    if let Err(error) = film.look.graded() {
        faults.push(value("/look/grade", error.to_string(), &format!("looks: {}. Settings: {}", video::look_names().join(", "), video::LOOK_SETTINGS)));
    }
    if let Some(font) = film.style.font.as_deref().filter(|font| !has_font(font)) {
        let own: Vec<&str> = FONT_FAMILIES.iter().map(|(_, family)| *family).collect();
        faults.push(fault("font-missing", None, format!("the font \"{font}\" is not on this computer, so Inter would be used"), format!("use one that is: {}, or a font installed here", own.join(", "))).path("/type/font"));
    }
    for (group, all) in [("cast", &film.cast), ("places", &film.places)] {
        for (name, described) in all {
            missing_file(project, None, described.full().picture.as_deref(), &format!("/{group}/{name}/picture"), faults);
        }
    }
    missing_file(project, None, film.look.lut.as_deref(), "/look/lut", faults);
    if let Some(music) = &film.sound.music {
        missing_file(project, None, music.file.as_deref(), "/sound/music/file", faults);
        missing_file(project, None, music.score.as_deref(), "/sound/music/score", faults);
        for (key, id) in [("in", &music.enters), ("out", &music.out), ("back", &music.back)] {
            if let Some(id) = id.as_deref().filter(|id| project.shot(id).is_none()) {
                faults.push(unknown_name(None, id, "shot", &shot_names(film)).path(format!("/sound/music/{key}")));
            }
        }
    }
    for (place, sound) in &film.sound.ambience {
        if !film.places.contains_key(place) {
            faults.push(unknown_name(None, place, "place", &film.places.keys().map(String::as_str).collect::<Vec<_>>()).path(format!("/sound/ambience/{place}")));
        }
        missing_file(project, None, Some(sound_words(sound).0).filter(|s| is_own_sound(s)), &format!("/sound/ambience/{place}"), faults);
    }
    if is_stock_palette(palette) && phrase_in(&film.request, &["purple", "violet"]).is_none() {
        faults.push(fault("stock-look", None, "near-black with a violet accent is what every generated film looks like", "take the three colors from the place and its light").path("/look/palette"));
    }
    for (key, words) in [("medium", &film.look.medium), ("light", &film.look.light)] {
        if let Some(found) = phrase_in(words, STOCK_LOOKS) {
            faults.push(fault("stock-look", None, format!("\"{found}\" is a look every generated film has"), "say what the light really is and where it comes from").path(format!("/look/{key}")));
        }
    }
    let generated = film.shots.iter().any(|s| s.source() == Source::Generated);
    if generated && (film.look.medium.trim().is_empty() || film.look.light.trim().is_empty()) {
        faults.push(fault("no-look", None, "`look` has no medium or no light, so every generated shot would look different", "say what it is shot on and where the light comes from").path("/look"));
    }
    if let Some(length) = film.length.filter(|l| *l > 0.0) {
        let off = time.length - length;
        if off.abs() > length * 0.1 {
            faults.push(fault("length-off", None, format!("the shots add up to {} s, `length` is {length}", round(time.length)), if off > 0.0 { "cut the shot whose loss changes nothing" } else { "give the shots that carry the idea more time" }).path("/length"));
        }
    }
}

fn shot_names(film: &Film) -> Vec<&str> {
    film.shots.iter().map(|s| s.id.as_str()).collect()
}

fn unknown_name(shot: Option<&str>, name: &str, what: &str, known: &[&str]) -> Fault {
    let near = closest(name, known).map(|near| format!("did you mean \"{near}\"?")).unwrap_or_else(|| if known.is_empty() { format!("the film has no {what} yet: add it") } else { format!("there are: {}", known.join(", ")) });
    fault("unknown-name", shot, format!("there is no {what} called \"{name}\""), near)
}

fn missing_file(project: &Project, shot: Option<&str>, name: Option<&str>, path: &str, faults: &mut Vec<Fault>) -> bool {
    let Some(name) = name.filter(|name| !name.is_empty() && !Path::new(&project.path(name)).is_file()) else { return false };
    faults.push(fault("file-missing", shot, format!("{name} is not there"), format!("put it at {}, or correct the name (names start from the film's folder)", project.path(name))).path(path));
    true
}

// A shot's id names its files.
fn id_fault(film: &Film, n: usize) -> Option<Fault> {
    let id = &film.shots[n].id;
    let simple = !id.is_empty() && id.len() <= 40 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') && !id.starts_with('-');
    let (evidence, fix) = if !simple {
        (format!("shot {} has the id \"{id}\"", n + 1), "a short name of letters, digits and dashes, like \"slap\" (files and commands use it)")
    } else if film.shots[..n].iter().any(|other| other.id.eq_ignore_ascii_case(id)) {
        (format!("two shots are called \"{id}\""), "give each shot its own id")
    } else {
        return None;
    };
    Some(fault("bad-id", Some(id), evidence, fix).path(format!("/shots/{n}/id")))
}

fn shot_faults(project: &Project, time: &Timeline, n: usize, shot: &Shot, faults: &mut Vec<Fault>) {
    let film = &project.film;
    let slot = &time.slots[n];
    let id = Some(shot.id.as_str());
    let at = |key: &str| format!("/shots/{n}/{key}");
    let value = |key: &str, evidence: String, fix: &str| fault("wrong-value", id, evidence, fix).path(at(key));

    // Its name and its job.
    faults.extend(id_fault(film, n));
    if shot.see.trim().is_empty() {
        faults.push(fault("missing-see", id, "`see` is empty", "write what a stranger could say after one look: \"Hands slam dough onto a steel table\"").path(at("see")));
    }
    if let Some(found) = phrase_in(&shot.see, FEELINGS) {
        faults.push(fault("feeling-words", id, format!("`see` says \"{found}\""), "write what is seen: \"steam pours out of the torn loaf\", not \"a sense of warmth\"").path(at("see")));
    }
    if let Some(found) = phrase_in(&format!("{} {}", shot.see, shot.action), STOCK_LOOKS) {
        faults.push(fault("stock-look", id, format!("\"{found}\" is a look every generated film has"), "show the thing itself").path(at("see")));
    }
    if !shot.beat.is_empty() && !BEATS.contains(&shot.beat.as_str()) {
        faults.push(value("beat", format!("beat \"{}\"", shot.beat), &format!("use {}", BEATS.join(", "))));
    }

    // Its picture.
    let sources = shot.sources();
    if sources.len() > 1 {
        faults.push(fault("two-pictures", id, format!("{} sources", sources.len()), "keep one of video, image, canvas, html, scene3d, color, or from (another shot)").path(at("")));
    }
    for (key, name) in [("video", &shot.video), ("image", &shot.image), ("canvas", &shot.canvas), ("html", &shot.html), ("scene3d", &shot.scene3d), ("depth", &shot.depth), ("end", &shot.end)] {
        missing_file(project, id, name.as_deref(), &at(key), faults);
    }
    for (k, layer) in shot.layers.iter().flatten().enumerate() {
        for key in ["image", "video", "track"] {
            missing_file(project, id, layer[key].as_str(), &at(&format!("layers/{k}/{key}")), faults);
        }
    }
    match shot.source() {
        Source::Footage(clip) if Path::new(&project.path(&clip)).is_file() => {
            let length = project.footage_length(&clip).unwrap_or(0.0);
            let from = match shot.from {
                Some(FromSpec::Seconds(from)) => from,
                _ => 0.0,
            };
            let until = from + slot.length() * shot.speed.unwrap_or(1.0);
            let to = shot.to.filter(|to| *to < length);
            if until > to.unwrap_or(length) + 0.05 || from < 0.0 {
                let last = to.map_or_else(|| format!("its picture is {} s long", round(length)), |to| format!("`to` is {to}, so its last frame would be held"));
                let evidence = format!("it needs {clip} from {from} to {} s, {last}", round(until));
                faults.push(fault("footage-short", id, evidence, "start earlier, end later, make the shot shorter, or slow it down with `speed`").path(at("from")));
            }
            if shot.to.is_some_and(|to| to <= from) {
                faults.push(value("to", format!("`to` ({}) is not after `from` ({from})", shot.to.unwrap_or(0.0)), "seconds in the footage where the shot ends"));
            }
        }
        Source::Color(color) if color_rgba(&role_color(film, &color)).is_err() => faults.push(value("color", format!("\"{color}\" is not a color"), "use ground, light, ink or a color like \"#14202B\"")),
        Source::Continue(other) => match film.shots.iter().position(|s| s.id == other) {
            Some(before) if before < n => {}
            Some(_) => faults.push(value("from", format!("\"{other}\" comes after this shot, or is it"), "carry on from an earlier shot")),
            None => faults.push(unknown_name(id, &other, "shot", &shot_names(film)).path(at("from"))),
        },
        _ => {}
    }

    // Who and where.
    for name in &shot.cast {
        if !film.cast.contains_key(name) {
            faults.push(unknown_name(id, name, "cast member", &film.cast.keys().map(String::as_str).collect::<Vec<_>>()).path(at("cast")));
        }
    }
    if let Some(place) = shot.place.as_deref().filter(|place| !film.places.contains_key(*place)) {
        faults.push(unknown_name(id, place, "place", &film.places.keys().map(String::as_str).collect::<Vec<_>>()).path(at("place")));
    }

    // The camera.
    let moves = moves_in(&shot.camera);
    if moves.len() > 1 {
        faults.push(fault("two-moves", id, format!("`move` is \"{}\"", shot.camera), "keep the one move that has a reason, or make it two shots").path(at("move")));
    }
    if n > 0 && shot.place.is_some() && shot.cut_name() != "match" {
        let before = &film.shots[n - 1];
        let same = |a: &str, b: &str| a.trim().eq_ignore_ascii_case(b.trim());
        if before.place == shot.place && !shot.size.trim().is_empty() && same(&before.size, &shot.size) && same(&before.angle, &shot.angle) {
            let framing = [shot.size.trim(), shot.angle.trim()].into_iter().filter(|w| !w.is_empty()).collect::<Vec<_>>().join(", ");
            faults.push(fault("same-framing", id, format!("\"{}\" and this shot are both {framing} in the {}", before.id, shot.place.as_deref().unwrap_or("")), "change the size or the angle clearly, or do not cut").path(at("size")));
        }
    }

    // Its time.
    for (key, number, low, high) in [("duration", shot.duration, 0.04, 600.0), ("hold", shot.hold, 0.0, 60.0), ("speed", shot.speed, 0.1, 10.0), ("lead", shot.lead, -10.0, 10.0), ("tail", shot.tail, 0.0, 30.0), ("volume", shot.volume, 0.0, 10.0)] {
        if let Some(number) = number.filter(|v| !(low..=high).contains(v)) {
            faults.push(value(key, format!("{key} is {number}"), &format!("{low} to {high}")));
        }
    }
    if project.asked_length(shot).is_none() && shot.spoken().is_none() {
        faults.push(fault("no-duration", id, "nothing says how long it is, so it gets 2.5 s", "add `duration`").path(at("duration")));
    }
    if shot.wants_clip() && slot.length() > LONG_TAKE {
        faults.push(fault("long-take", id, format!("{} s from one generated clip", round(slot.length())), "make it two shots: video models lose the picture after a few seconds").path(at("duration")).at(slot.start));
    }
    let held = matches!(shot.source(), Source::Image(_) | Source::Color(_)) && (is_locked(&shot.camera) || shot.color.is_some()) && shot.texts().len() < 2 && shot.events.is_empty() && shot.layers.is_none();
    if held && slot.length() - shot.hold.unwrap_or(0.0) > DEAD_TIME {
        faults.push(fault("dead-time", id, format!("nothing changes for {} s", round(slot.length())), "shorten it, move the camera, or say how long it is meant to hold with `hold`").path(at("duration")).at(slot.start));
    }
    if let Some(asked) = slot.asked {
        faults.push(fault("line-lengthens", id, format!("the line needs {} s, `duration` is {asked}{}", round(slot.length()), if time.estimated { " (some lines are not spoken yet: estimated)" } else { "" }), "keep it, cut words, or let the line run over the cuts with `lead` and `tail`").path(at("line")).at(slot.start));
    }
    if let Some((kind, _, _)) = shot.enters_with().filter(|(kind, _, _)| kind.ends_with(".glsl")) {
        missing_file(project, id, Some(&kind), &at("cut/type"), faults);
    }
    match &shot.cut {
        Some(CutSpec::Name(name)) if !CUTS.iter().any(|(cut, _, _)| cut == name) => faults.push(value("cut", format!("cut \"{name}\""), &format!("use {}, or {{\"type\": an engine transition or your own .glsl file, \"duration\": 0.5}}", CUTS.iter().map(|c| c.0).collect::<Vec<_>>().join(", ")))),
        Some(_) if n == 0 && slot.enter.is_none() && shot.enters_with().is_some() => faults.push(value("cut", "the first shot has nothing to come from".into(), "leave out its `cut`")),
        _ => {}
    }

    // What is heard.
    if let Some(line) = shot.spoken() {
        missing_file(project, id, line.file.as_deref(), &at("line/file"), faults);
        if let Some(name) = line.by.as_deref().filter(|name| !film.cast.contains_key(*name)) {
            faults.push(unknown_name(id, name, "cast member", &film.cast.keys().map(String::as_str).collect::<Vec<_>>()).path(at("line/by")));
        }
        if let Some(found) = phrase_in(&line.says, STOCK_WORDS) {
            faults.push(fault("stock-words", id, format!("the line says \"{found}\""), "say the plain fact instead").path(at("line")));
        }
        let before = time.slots[..n].iter().zip(&film.shots).rev().find_map(|(slot, shot)| slot.line.map(|line| (line, &shot.id)));
        if let (Some(this), Some((earlier, other))) = (slot.line, before)
            && this[0] < earlier[1] - 0.05
        {
            faults.push(fault("lines-overlap", id, format!("it starts at {} s and the line of \"{other}\" ends at {} s", round(this[0]), round(earlier[1])), "less `lead` here, less `tail` there, or fewer words").path(at("line")).at(this[0]));
        }
        if let Err(missing) = project.consent(shot) {
            faults.push(*missing);
        }
    }
    for (k, cue) in shot.cues.iter().enumerate() {
        missing_file(project, id, Some(cue.sound.as_str()).filter(|s| is_own_sound(s)), &at(&format!("cues/{k}/sound")), faults);
        match shot.cue_at(cue) {
            None => faults.push(unknown_name(id, &when_text(cue), "event", &shot.events.iter().map(|e| e.id.as_str()).collect::<Vec<_>>()).path(at(&format!("cues/{k}/at")))),
            Some(when) if when > slot.length() || slot.start + when < 0.0 => {
                faults.push(fault("cue-outside", id, format!("\"{}\" starts {when} s into a shot of {} s", cue.sound, round(slot.length())), "times are from the start of the shot, not of the film").path(at(&format!("cues/{k}/at"))));
            }
            _ => {}
        }
    }

    // What must happen.
    for (k, event) in shot.events.iter().enumerate() {
        let path = at(&format!("events/{k}"));
        if !EXPECT.contains(&event.expect.as_str()) {
            faults.push(fault("wrong-value", id, format!("an event expects \"{}\"", event.expect), format!("use {}", EXPECT.join(", "))).path(&path));
        }
        if !(0.0..slot.length()).contains(&event.at) {
            faults.push(fault("event-outside", id, format!("\"{}\" is at {} s in a shot of {} s", event.id, event.at, round(slot.length())), "times are from the start of the shot, not of the film").path(&path));
        }
        if event.region.is_some_and(|[left, top, width, height]| !(0.0..1.0).contains(&left) || !(0.0..1.0).contains(&top) || width <= 0.0 || height <= 0.0 || left + width > 1.001 || top + height > 1.001) {
            faults.push(fault("wrong-value", id, "the event's region is outside the frame", "[left, top, width, height] as parts of the frame, 0 to 1").path(&path));
        }
    }

    // What is read.
    let texts = shot.texts();
    let last = film.shots.iter().rposition(|s| !s.texts().is_empty()) == Some(n);
    for (k, text) in texts.iter().enumerate() {
        let path = at("text");
        let laid = lettering(film, text, shot.color.is_some(), time.width, time.height);
        let [from, until] = text_span(text, slot);
        let (shown, needed) = ((until - from - FADE).max(0.0), 0.5 + 0.3 * count_words(&text.words));
        let words = text.words.replace('\n', " ");
        if shown + 0.05 < needed {
            faults.push(fault("text-too-fast", id, format!("\"{words}\" can be read for {} s and needs {} s", round(shown), round(needed)), "fewer words, or a longer shot").path(&path).at(slot.start + from));
        } else if last && k + 1 == texts.len() && shown < 2.0 {
            faults.push(fault("last-text-short", id, format!("the last words are up for {} s", round(shown)), "leave them at least 2 s").path(&path).at(slot.start + from));
        }
        let short = f64::from(time.width.min(time.height));
        if laid.size < SMALLEST_TEXT * short - 0.5 {
            faults.push(fault("text-small", id, format!("the text is {} px high, {}% of the short side", js_round(laid.size), round_to(laid.size / short * 100.0, 1)), "fewer words or a bigger `size` (at least 0.026)").path(&path));
        }
        if matches!(text.place, Some(TextPlace::Corner(_))) && (laid.area[0] < 0.0 || laid.area[1] < 0.0 || laid.area[0] + laid.area[2] > 1.0 || laid.area[1] + laid.area[3] > 1.0) {
            faults.push(value("text", format!("\"{words}\" runs out of the frame"), "`place` as [x, y] is the top left corner of the words, as parts of the frame, 0 to 1"));
        }
        if let Some(line) = laid.lines.iter().find(|line| count_words(line) > 6.0) {
            faults.push(fault("text-long-line", id, format!("\"{line}\" is {} words on one line", count_words(line)), "break it with \\n where the voice would pause").path(&path));
        }
        if let Some(found) = phrase_in(&text.words, STOCK_WORDS) {
            faults.push(fault("stock-words", id, format!("the screen says \"{found}\""), "say the plain fact instead").path(&path));
        }
        for color in text.color.iter().filter(|color| color_rgba(&role_color(film, color)).is_err()) {
            faults.push(value("text", format!("\"{color}\" is not a color"), "use light, ink or a color like \"#FFF6E8\""));
        }
        let captioned = film.captions.as_ref().is_some_and(|c| *c != json!(false)) && shot.spoken().is_some();
        if captioned && laid.area[1] + laid.area[3] > caption_top(time) {
            faults.push(fault("captions-over-text", id, format!("\"{words}\" is where the captions are"), "give the text \"place\": \"upper third\", or leave the words to the captions").path(&path));
        }
    }
}

fn when_text(cue: &Cue) -> String {
    match &cue.at {
        Some(When::Event(text)) => text.clone(),
        Some(When::Seconds(at)) => at.to_string(),
        None => "0".into(),
    }
}

// Captions sit in the lowest part of the safe area: from this part of the frame's height down.
fn caption_top(time: &Timeline) -> f64 {
    safe_area(time.width, time.height)[3] / f64::from(time.height) - 0.12
}

fn pacing_faults(project: &Project, time: &Timeline, faults: &mut Vec<Fault>) {
    let film = &project.film;
    let (shots, slots) = (&film.shots, &time.slots);
    let first = &shots[0];
    // The first frame: something happening, never a card, a logo or black.
    if matches!(first.source(), Source::Color(_)) || first.cut_name() == "dip" {
        faults.push(fault("empty-opening", Some(&first.id), "the film opens on a plain card", "open on the thing itself, already happening").path("/shots/0"));
    }
    if shots.len() < 3 {
        return; // one or two shots: there is no rhythm to judge
    }
    let start_of = |beat: &str| shots.iter().position(|s| s.beat == beat).map(|n| (n, slots[n].start));
    if start_of("hook").is_none() {
        faults.push(fault("no-hook", None, "no shot has \"beat\": \"hook\"", "decide which shot makes a stranger stop, and open with it").path("/shots"));
    }
    match start_of("payoff") {
        None => faults.push(fault("no-payoff", None, "no shot has \"beat\": \"payoff\"", "decide which shot pays off the idea").path("/shots")),
        Some((n, start)) => {
            let part = start / time.length.max(0.01);
            if !(0.5..=0.9).contains(&part) {
                let fix = if part < 0.5 { "set it up longer, or cut what follows" } else { "cut something before it" };
                faults.push(fault("payoff-place", Some(&shots[n].id), format!("the payoff starts {}% of the way through", js_round(part * 100.0)), format!("{fix}: 60 to 80% works best")).at(start).path(format!("/shots/{n}/beat")));
            }
        }
    }
    let mut n = 2;
    while n < slots.len() {
        let same = (slots[n].length() - slots[n - 1].length()).abs() < 0.05 && (slots[n - 1].length() - slots[n - 2].length()).abs() < 0.05;
        if same {
            faults.push(fault("same-length", Some(&shots[n].id), format!("\"{}\", \"{}\" and this shot are all {} s", shots[n - 2].id, shots[n - 1].id, round(slots[n].length())), "group short ones against a long one").at(slots[n].start).path(format!("/shots/{n}/duration")));
            n += 2; // a run of equal shots is one fault for every three
        }
        n += 1;
    }
    let cards: f64 = shots.iter().zip(slots).filter(|(shot, _)| matches!(shot.source(), Source::Color(_))).map(|(_, slot)| slot.length()).sum();
    if cards > time.length * 0.4 {
        faults.push(fault("mostly-cards", None, format!("{}% of the film is plain cards", js_round(cards / time.length * 100.0)), "show it, or draw it with a canvas").path("/shots"));
    }
    let mut kinds: Vec<String> = shots.iter().filter_map(|s| s.enters_with().map(|(kind, _, _)| kind)).collect();
    kinds.sort();
    kinds.dedup();
    if kinds.len() > 3 {
        faults.push(fault("many-transitions", None, format!("{} kinds: {}", kinds.len(), kinds.join(", ")), "plain cuts, and two or three kinds that something on screen causes").path("/shots"));
    }
}

fn engine_faults(project: &Project, engines: &Engines, faults: &mut Vec<Fault>) {
    let film = &project.film;
    let can = (engines.can_picture)();
    let bare: Vec<&str> = film.shots.iter().filter(|s| s.source() == Source::Generated && project.is_bare(s)).map(|s| s.id.as_str()).collect();
    if !bare.is_empty() && !installed(&can) {
        let first = bare[0];
        faults.push(fault(
            "engine-missing",
            Some(first),
            format!("no picture engine is installed for {} shot(s): {}", bare.len(), bare.join(", ")),
            format!(
                "{}, or give each shot its own picture: `canvas` (draw it), `image`, `video`, `scene3d`, or {CLI} film pick {} {first} <your file> --why \"...\"",
                can["install"].as_str().unwrap_or("this computer cannot run one"),
                quoted(&project.folder)
            ),
        ));
    }
    if let Some(shot) = film.shots.iter().find(|s| matches!(s.source(), Source::Scene3d(_)) && project.is_bare(s))
        && three_d::find_blender().is_err()
    {
        faults.push(fault("engine-missing", Some(&shot.id), "3D scenes need Blender, which is not on this computer", format!("install Blender ({CLI} doctor says how), or draw it with `canvas`")));
    }
    let moving: Vec<&str> = film.shots.iter().filter(|s| s.wants_clip() && project.shown(&s.id, true).is_none()).map(|s| s.id.as_str()).collect();
    let can = (engines.can_video)();
    if !moving.is_empty() && !installed(&can) {
        faults.push(fault("stills-only", None, format!("no video engine is installed for {}", moving.join(", ")), can["install"].as_str().unwrap_or("their stills get a camera move").to_string()));
    }
    let line = film.shots.iter().find(|s| s.spoken().is_some_and(|line| line.file.is_none()));
    if let Some(shot) = line.filter(|_| !installed(&(engines.can_voice)())) {
        faults.push(fault("engine-missing", Some(&shot.id), "no voice is installed to speak the lines", format!("{}, or give each line a recording: \"line\": {{\"says\": \"...\", \"file\": \"line.wav\"}}", (engines.can_voice)()["install"].as_str().unwrap_or("record them"))));
    }
}

// What joEdit cannot judge about a plan.
const PLAN_UNSEEN: &[&str] = &["whether the idea is worth telling", "whether each cut has a reason", "how the pictures will look"];

/// The plan's faults, when each shot plays, and what comes next. Nothing is made.
pub fn check(folder: &str, engines: &Engines) -> Result<Answer> {
    let project = Project::open(folder)?;
    let (faults, allowed) = without_allowed(&project.film, plan_faults(&project, engines));
    let time = project.timeline();
    let shots: Vec<Value> = project.film.shots.iter().zip(&time.slots).map(|(shot, slot)| json!({ "shot": shot.id, "start": round(slot.start), "end": round(slot.end), "beat": shot.beat })).collect();
    let mut out = answer(json!({ "counts": counts(&faults), "faults": faults, "length": round(time.length), "shots": shots, "unseen": PLAN_UNSEEN }))?;
    if time.estimated {
        out.insert("estimated".into(), json!("some lines are not spoken yet, so their lengths are guesses"));
    }
    if !allowed.is_empty() {
        out.insert("allowed".into(), json!(allowed));
    }
    out.insert("next".into(), json!(next_step(&project, engines)));
    Ok(out)
}

fn counts(faults: &[Fault]) -> Value {
    json!({ "P0": count(faults, "P0"), "P1": count(faults, "P1"), "P2": count(faults, "P2") })
}

// ---------- The prompts joEdit writes ----------

fn capitalized(text: &str) -> String {
    let mut letters = text.chars();
    match letters.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), letters.as_str()),
        None => String::new(),
    }
}

fn sentence(text: &str) -> String {
    let text = text.trim().trim_end_matches(['.', ',', ';']);
    if text.is_empty() { String::new() } else { format!("{}. ", capitalized(text)) }
}

/// What the prompt calls a cast member: "Ines" when the shot's words do, else "The baker". Two names for one person
/// ("Ines runs. The ines is a woman ...") made the picture model draw two people.
fn called(name: &str, shot: &Shot) -> String {
    let proper = capitalized(name);
    let words = format!("{} {}", shot.see, shot.start.as_deref().unwrap_or(""));
    if words.split(|c: char| !c.is_alphanumeric()).any(|word| word == proper) { proper } else { format!("The {name}") }
}

/// The reference picture of a match cut.
const SHOT_BEFORE: &str = "the shot before";

fn is_overhead(shot: &Shot) -> bool {
    phrase_in(&shot.angle, &["overhead", "top-down", "straight down", "bird's eye"]).is_some()
}

/// The still's prompt: the opening frame, whole. The camera comes first and the medium last: a picture model follows
/// the start of a prompt best, and one that begins with the style falls back on eye level.
/// refs: what each reference picture shows, in order. Each is named where its place or person is described, and only
/// there: a sentence of its own for each gave pictures split in two halves.
fn still_prompt(film: &Film, shot: &Shot, refs: &[String]) -> String {
    match &shot.prompt {
        Some(PromptSpec::Still(prompt)) | Some(PromptSpec::Both { still: Some(prompt), .. }) => return prompt.clone(),
        _ => {}
    }
    let image = |shown: &str| refs.iter().position(|what| what == shown).map(|n| n + 1);
    let described = |name: &str, words: &str| match image(&format!("the {name}")) {
        Some(number) if is_overhead(shot) => format!("the one in image {number}, but seen from above: {words}"),
        Some(number) => format!("the one in image {number}: {words}"),
        None => words.to_string(),
    };
    let mut prompt = String::new();
    let framing: Vec<&str> = [shot.size.as_str(), shot.angle.as_str()].into_iter().filter(|w| !w.trim().is_empty()).collect();
    if !framing.is_empty() {
        prompt += &sentence(&format!("{} shot", framing.join(", ")).replace("wide shot shot", "wide shot"));
    }
    if is_overhead(shot) && !is_drawn(film) {
        prompt.insert_str(0, "Aerial top-down photograph, looking straight down at the ground, no horizon. "); // "overhead" alone gives a high angle
    }
    prompt += &sentence(&shot.see);
    if let Some(start) = &shot.start {
        prompt += &sentence(start);
    }
    for name in &shot.cast {
        if let Some(who) = film.cast.get(name) {
            prompt += &sentence(&format!("{} is {}", called(name, shot), described(name, &who.full().is)));
        }
    }
    if let Some(name) = &shot.place
        && let Some(place) = film.places.get(name)
    {
        prompt += &sentence(&format!("The place is {}", described(name, &place.full().is)));
    }
    if !film.look.light.trim().is_empty() {
        prompt += &sentence(&format!("Light: {}", film.look.light));
    }
    prompt += &sentence(if shot.lens.trim().is_empty() { &film.look.lens } else { &shot.lens });
    let colors: Vec<String> = [&film.look.palette.ground, &film.look.palette.light].into_iter().filter_map(|c| color_words(c)).collect();
    if colors.len() == 2 {
        prompt += &sentence(&format!("Colors: {} in the shadows, {} in the light", colors[0], colors[1]));
    }
    if let Some(number) = image(SHOT_BEFORE) {
        prompt += &sentence(&format!("Repeat the shapes of image {number}"));
    }
    prompt += &sentence(&film.look.medium);
    if !film.look.avoid.trim().is_empty() {
        prompt += &sentence(&format!("Without {}", film.look.avoid));
    }
    prompt.trim().to_string()
}

/// The clip's prompt: only what moves, because the still holds the rest.
fn clip_prompt(shot: &Shot) -> String {
    if let Some(PromptSpec::Both { clip: Some(prompt), .. }) = &shot.prompt {
        return prompt.split("Sound:").next().unwrap_or("").trim().to_string(); // what is heard is made apart: own_sound
    }
    let action = if shot.action.trim().is_empty() { &shot.see } else { &shot.action };
    let camera = shot.camera.trim();
    let camera = if camera.is_empty() || is_locked(camera) { "The camera is locked off and does not move".to_string() } else { format!("Camera: {camera}") };
    format!("{}{}", sentence(action), sentence(&camera)).trim().to_string()
}

// ---------- Sound: the lines, the cues, the places and the music ----------

fn is_own_sound(text: &str) -> bool {
    has_extension(text, sound::SOUND_FILES) || is_script(text)
}

fn is_script(text: &str) -> bool {
    has_extension(text, &["mjs", "js"])
}

fn sound_words(sound: &SoundOf) -> (&str, Option<f64>) {
    match sound {
        SoundOf::Words(words) => (words, None),
        SoundOf::Full { sound, volume } => (sound, *volume),
    }
}

impl Project {
    // Speak the lines that are not spoken yet (or changed). A line that cannot be spoken is a fault, not a stop.
    fn speak_lines(&mut self, engines: &Engines) -> Result<(usize, Vec<Fault>)> {
        let mut spoken = 0;
        let mut faults = Vec::new();
        for shot in self.film.shots.clone() {
            let Some(line) = shot.spoken() else { continue };
            if line.file.is_some() || self.line_length(&shot, &line).1 {
                continue;
            }
            let can = (engines.can_voice)();
            if !installed(&can) {
                faults.push(fault("line-missing", Some(&shot.id), format!("\"{}\" is not spoken: no voice is installed", line.says), can["install"].as_str().unwrap_or("record it and give the line a \"file\"")));
                continue;
            }
            job_progress(&format!("film: speaking \"{}\"", shot.id));
            let name = format!("sound/{}-line.wav", shot.id);
            let file = self.path(&name);
            let made = (|| -> Result<f64> {
                make_folder(&file)?;
                with_temp_dir(|temp| {
                    let raw = file_in(temp, "line.wav");
                    (engines.voice)(&raw, &line.says, &self.voice_of(&line))?;
                    // Only the speech: engines leave silence at both ends, and cuts are timed to the words.
                    let trim = |keep: f64| format!("silenceremove=start_periods=1:start_threshold=-48dB:start_silence={keep}");
                    ffmpeg(&strings!["-i", raw, "-af", format!("{},areverse,{},areverse", trim(0.02), trim(0.08)), "-ar", "48000", file])
                })?;
                Ok(sound::info(&file)?.duration)
            })();
            match made {
                Ok(duration) => {
                    let recipe = self.line_recipe(&line);
                    let engine = can["engine"].as_str().unwrap_or("").to_string();
                    self.change(|state| {
                        state.lines.insert(shot.id.clone(), Made { file: name, recipe, duration, engine, hit: 0.0 });
                    })?;
                    spoken += 1;
                }
                Err(error) => faults.push(fault("line-missing", Some(&shot.id), format!("\"{}\" could not be spoken: {}", line.says, first_line(&error)), "try another voice, or record it")),
            }
        }
        Ok((spoken, faults))
    }

    // The file of a sound: the agent's own, one from its script, or one made from words (kept until the words change).
    // Ok(None): nothing here can make it.
    fn sound_file(&mut self, sound: &str, seconds: f64, engines: &Engines) -> Result<Option<String>> {
        if has_extension(sound, sound::SOUND_FILES) {
            return Ok(Path::new(&self.path(sound)).is_file().then(|| sound.to_string()));
        }
        let script = is_script(sound);
        let source = if script { fs::read_to_string(self.path(sound)).with_context(|| format!("{sound} is not there"))? } else { sound.to_string() };
        let recipe = fingerprint(&json!([source, round(seconds)]));
        if let Some(made) = self.state.sounds.get(&recipe).filter(|made| Path::new(&self.path(&made.file)).is_file()) {
            return Ok(Some(made.file.clone()));
        }
        if !script && !installed(&(engines.can_sound)()) {
            return Ok(None);
        }
        let stem: String = sound.trim_end_matches(".mjs").chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).take(32).collect();
        let name = format!("sound/{}-{}.wav", stem.trim_matches('-').replace("--", "-"), &recipe[..4]);
        let file = self.path(&name);
        make_folder(&file)?;
        job_progress(&format!("film: making the sound \"{sound}\""));
        let mut hit = 0.0;
        if script {
            sound::design(&self.path(sound), &file, seconds)?;
        } else {
            let made = (engines.sound)(&file, &GenerateSound { prompt: sound.to_string(), duration: Some(seconds), seed: Some(f64::from(seed_of(&recipe, 1))), ..Default::default() })?;
            hit = made.get("hit").and_then(Value::as_f64).unwrap_or(0.0);
        }
        let duration = sound::info(&file)?.duration;
        let engine = if script { "design" } else { "sound model" }.to_string();
        self.change(|state| {
            state.sounds.insert(recipe.clone(), Made { file: name.clone(), recipe, duration, engine, hit });
        })?;
        Ok(Some(name))
    }

    // The music's file, at least `seconds` long.
    fn music_file(&mut self, seconds: f64, engines: &Engines) -> Result<Option<String>> {
        let Some(music) = self.film.sound.music.clone() else { return Ok(None) };
        if let Some(file) = music.file {
            return Ok(Path::new(&self.path(&file)).is_file().then_some(file));
        }
        let (recipe, engine) = match (&music.score, &music.prompt) {
            (Some(score), _) => (fingerprint(&read_json(&self.path(score))?), "score"),
            (None, Some(prompt)) if installed(&(engines.can_music)()) => (fingerprint(&json!([prompt, (seconds / 10.0).ceil()])), "song model"),
            _ => return Ok(None),
        };
        if let Some(made) = self.state.sounds.get(&recipe).filter(|made| Path::new(&self.path(&made.file)).is_file()) {
            return Ok(Some(made.file.clone()));
        }
        let name = format!("sound/music-{}.wav", &recipe[..4]);
        let file = self.path(&name);
        make_folder(&file)?;
        job_progress("film: making the music");
        match (&music.score, &music.prompt) {
            (Some(score), _) => {
                if !is_asset_installed("instruments") {
                    return Ok(None);
                }
                music::compose(&self.path(score), &file, None)?;
            }
            (None, Some(prompt)) => {
                (engines.music)(&file, prompt, ((seconds / 10.0).ceil() * 10.0).max(20.0))?;
            }
            _ => return Ok(None),
        }
        let duration = sound::info(&file)?.duration;
        self.change(|state| {
            state.sounds.insert(recipe.clone(), Made { file: name.clone(), recipe, duration, engine: engine.into(), hit: 0.0 });
        })?;
        Ok(Some(name))
    }

    // A sound at least this long: itself, or repeated (kept in the cache).
    fn long_enough(&self, name: &str, seconds: f64) -> Result<String> {
        let file = self.path(name);
        if sound::info(&file)?.duration >= seconds {
            return Ok(name.to_string());
        }
        let stats = fs::metadata(&file)?;
        let long = format!(".joedit-cache/long-{}.wav", fingerprint(&json!([name, stats.len(), modified_ms(&stats), seconds.ceil()])));
        let output = self.path(&long);
        if !Path::new(&output).is_file() {
            make_folder(&output)?;
            ffmpeg(&strings!["-stream_loop", "-1", "-i", file, "-t", seconds.ceil(), "-ar", "48000", output])?;
        }
        Ok(long)
    }

    // The quiet of a room, for a place whose ambience cannot be made: never dead air under a line or a cue.
    fn room_tone(&self, place: &str) -> Result<String> {
        let name = format!(".joedit-cache/room-{}.wav", fingerprint(&json!(place)));
        let output = self.path(&name);
        if !Path::new(&output).is_file() {
            make_folder(&output)?;
            let seed = seed_of(place, 1) % 100_000;
            let noise = |seed: u32| format!("anoisesrc=color=brown:amplitude=0.06:sample_rate=48000:duration=20:seed={seed}");
            let dull = 380 + seed % 500; // each room has its own
            ffmpeg(&strings!["-f", "lavfi", "-i", noise(seed), "-f", "lavfi", "-i", noise(seed + 1), "-filter_complex", format!("[0:a][1:a]join=inputs=2:channel_layout=stereo,highpass=f=45,lowpass=f={dull}[a]"), "-map", "[a]", output])?;
        }
        Ok(name)
    }

    /// Everything heard but the footage's own sound, as movie.json's audio tracks.
    fn sound_tracks(&mut self, time: &Timeline, engines: &Engines) -> Result<(Vec<Value>, Vec<Fault>)> {
        let mut tracks = Vec::new();
        let mut faults = Vec::new();
        let shots = self.film.shots.clone();
        let places: Vec<Option<String>> = shots.iter().map(|shot| self.place_of(shot).cloned()).collect();
        for (shot, slot) in shots.iter().zip(&time.slots) {
            if let (Some(line), Some([from, until])) = (shot.spoken(), slot.line) {
                let file = line.file.clone().or_else(|| self.state.lines.get(&shot.id).filter(|made| made.recipe == self.line_recipe(&line)).map(|made| made.file.clone()));
                if let Some(file) = file.filter(|file| Path::new(&self.path(file)).is_file()) {
                    tracks.push(json!({ "file": file, "at": round_to(from, 3), "duration": round_to((until - from).min(time.length - from).max(0.01), 3), "volume": line.volume.unwrap_or(1.0), "role": "voice" }));
                }
            }
            for cue in &shot.cues {
                let Some(at) = shot.cue_at(cue) else { continue };
                match self.sound_file(&cue.sound, cue.duration.unwrap_or(2.0), engines) {
                    Ok(Some(file)) => {
                        let hit = self.state.sounds.values().find(|made| made.file == file).map_or(0.0, |made| made.hit);
                        let at = at - hit;
                        let mut track = json!({ "file": file, "at": round_to((slot.start + at).max(0.0), 3), "volume": cue.volume.unwrap_or(0.8), "role": "effect" });
                        // Its start would be before the film's: that part is left out.
                        let early = (-slot.start - at).max(0.0);
                        if early > 0.0 {
                            track["from"] = json!(round_to(early, 3));
                        }
                        let at = at + early;
                        let whole = sound::info(&self.path(&file))?.duration - early;
                        let plays = cue.duration.unwrap_or(whole).min(whole).min(time.length - slot.start - at);
                        if plays < whole - 0.01 && plays > 0.0 {
                            track["duration"] = json!(round_to(plays, 3));
                            track["fadeOut"] = json!(round_to((plays * 0.3).min(0.3), 3));
                        }
                        if let Some(pan) = cue.pan {
                            track["pan"] = json!(pan);
                        }
                        if plays > 0.0 {
                            tracks.push(track);
                        }
                    }
                    Ok(None) => faults.push(no_sound(&shot.id, &cue.sound, engines)),
                    Err(error) => faults.push(fault("sound-missing", Some(&shot.id), format!("\"{}\": {}", cue.sound, first_line(&error)), "correct the sound")),
                }
            }
        }
        for (shot, slot) in shots.iter().zip(&time.slots) {
            let Some((words, volume)) = self.own_sound(shot) else { continue };
            let length = slot.length() + slot.under;
            match self.sound_file(&words, (length * 2.0).ceil().clamp(2.0, 20.0) / 2.0, engines) {
                Ok(Some(file)) => {
                    let file = self.long_enough(&file, length)?;
                    let fade = round_to((length * 0.2).min(0.2), 3);
                    tracks.push(json!({ "file": file, "at": round_to(slot.start, 3), "duration": round_to(length.min(time.length - slot.start), 3), "volume": volume, "role": "effect", "fadeIn": 0.05, "fadeOut": fade }));
                }
                Ok(None) => faults.push(no_sound(&shot.id, &words, engines)),
                Err(error) => faults.push(fault("sound-missing", Some(&shot.id), format!("\"{words}\": {}", first_line(&error)), "correct the words after \"Sound:\" in `prompt.clip`, or give the shot a cue")),
            }
        }
        // The music: until the shot it stops before, and again from the shot it comes back with.
        if let Some(music) = self.film.sound.music.clone() {
            match self.music_file(time.length, engines) {
                Ok(Some(file)) => {
                    let start_of = |id: &Option<String>| id.as_ref().and_then(|id| shots.iter().position(|s| s.id == *id)).map(|n| time.slots[n].start);
                    let enters = start_of(&music.enters).unwrap_or(0.0);
                    let file = self.long_enough(&file, time.length - enters)?;
                    let speech = shots.iter().any(|s| s.spoken().is_some());
                    let volume = music.volume.unwrap_or(if speech { 0.3 } else { 0.8 });
                    let out = start_of(&music.out);
                    let first = out.unwrap_or(time.length);
                    let part = |from: f64, to: f64, fade_in: f64, fade_out: f64| json!({ "file": file, "at": round_to(from, 3), "from": round_to(from - enters, 3), "duration": round_to(to - from, 3), "volume": volume, "duck": true, "fadeIn": fade_in, "fadeOut": fade_out });
                    if first - enters > 0.3 {
                        tracks.push(part(enters, first, 0.05, if out.is_some() { 0.5 } else { 1.5f64.min((first - enters) / 3.0) }));
                    }
                    if let Some(back) = start_of(&music.back).filter(|back| out.is_some_and(|out| *back > out && *back >= enters) && time.length - back > 0.3) {
                        tracks.push(part(back, time.length, 0.3, 1.5f64.min((time.length - back) / 2.0)));
                    }
                }
                Ok(None) => faults.push(fault("music-missing", None, "nothing here can make the music", format!("write it as a score (\"score\": \"music.json\", {CLI} music compose), give a \"file\", or {}", (engines.can_music)()["install"].as_str().unwrap_or("leave it out"))).path("/sound/music")),
                Err(error) => faults.push(fault("music-missing", None, first_line(&error), "correct `sound.music`").path("/sound/music")),
            }
        }
        // Each place's own quiet, under every run of shots there. Alone it is not a film's sound: with nothing louder
        // the mix would be turned up until it hissed.
        let footage = shots.iter().any(|s| matches!(s.source(), Source::Footage(_)) && s.volume != Some(0.0));
        let anything = !tracks.is_empty() || footage;
        let mut n = 0;
        while n < shots.len() {
            let Some(place) = places[n].clone() else {
                n += 1;
                continue;
            };
            let first = n;
            while n < shots.len() && places[n].as_ref() == Some(&place) {
                n += 1;
            }
            let Some(ambience) = self.film.sound.ambience.get(&place).cloned() else { continue };
            // It runs a little over the cuts at both ends, as sound does.
            let (from, to) = ((time.slots[first].start - 0.25).max(0.0), (time.slots[n - 1].end + 0.25).min(time.length));
            let (words, volume) = sound_words(&ambience);
            let (file, volume) = match self.sound_file(words, 10.0, engines) {
                Ok(Some(file)) => (file, volume.unwrap_or(0.35)),
                found => {
                    if !faults.iter().any(|f| f.path.as_deref() == Some(&format!("/sound/ambience/{place}"))) {
                        let why = found.err().map(|error| first_line(&error)).unwrap_or_else(|| "nothing here makes sounds from words".into());
                        let missing = no_sound(&shots[first].id, words, engines);
                        faults.push(Fault { evidence: format!("the {place} has plain room tone, not \"{words}\": {why}"), shot: None, ..missing }.path(format!("/sound/ambience/{place}")));
                    }
                    if !anything {
                        continue;
                    }
                    (self.room_tone(&place)?, 0.5)
                }
            };
            let file = self.long_enough(&file, to - from)?;
            tracks.push(json!({ "file": file, "at": round_to(from, 3), "duration": round_to(to - from, 3), "volume": volume, "role": "ambience", "fadeIn": if from > 0.0 { 0.4 } else { 0.05 }, "fadeOut": 0.4 }));
        }
        Ok((tracks, faults))
    }

    // What a generated shot sounds like, as (words, volume). Video models are silent, so joEdit makes it from words, like
    // a cue: the words after "Sound:" in `prompt.clip`, else the shot's action when `volume` asks for sound. It is made
    // apart from the clip, so it is there under a still too, and changing it makes no new clip.
    fn own_sound(&self, shot: &Shot) -> Option<(String, f64)> {
        if !shot.wants_clip() || shot.talks() || self.own_clip(shot) {
            return None;
        }
        let written = match &shot.prompt {
            Some(PromptSpec::Both { clip: Some(prompt), .. }) => prompt.split_once("Sound:").map(|(_, words)| words.trim()).filter(|words| !words.is_empty()),
            _ => None,
        };
        let volume = shot.volume.unwrap_or(if written.is_some() { 0.8 } else { 0.0 });
        let action = if shot.action.trim().is_empty() { &shot.see } else { &shot.action };
        (volume > 0.0).then(|| (written.unwrap_or(action.trim()).to_string(), volume))
    }

    // The words of every line with the time they are said in the film, for captions.
    fn caption_words(&self, time: &Timeline) -> Result<Vec<Value>> {
        let mut words = Vec::new();
        for (shot, slot) in self.film.shots.iter().zip(&time.slots) {
            let (Some(line), Some([from, until])) = (shot.spoken(), slot.line) else { continue };
            let script: Vec<&str> = line.says.split_whitespace().collect();
            let file = line.file.clone().or_else(|| self.state.lines.get(&shot.id).map(|made| made.file.clone())).map(|file| self.path(&file)).filter(|file| Path::new(file).is_file());
            let Some(file) = file.filter(|_| !script.is_empty()) else { continue };
            let times = match self.heard(&file) {
                Some(heard) => voice::line_up(&script, &heard),
                None => {
                    // Without a speech model: each word gets time by its letters.
                    let total: f64 = script.iter().map(|w| w.chars().count() as f64 + 1.5).sum();
                    let mut clock = 0.0;
                    script.iter().map(|w| { let start = clock; clock += (w.chars().count() as f64 + 1.5) / total * (until - from); (start, clock) }).collect()
                }
            };
            words.extend(script.iter().zip(times).filter(|(_, (start, _))| from + start < time.length).map(|(word, (start, end))| json!({ "word": word, "start": round(from + start), "end": round((from + end).min(time.length)) })));
        }
        Ok(words)
    }

    // What a speech model hears in a line (kept in the cache), when one is installed.
    fn heard(&self, file: &str) -> Option<Vec<listen::Word>> {
        if !is_model_installed("whisper") {
            return None;
        }
        let stats = fs::metadata(file).ok()?;
        let kept = self.path(&format!(".joedit-cache/words-{}.json", fingerprint(&json!([file, stats.len(), modified_ms(&stats)]))));
        if !Path::new(&kept).is_file() {
            make_folder(&kept).ok()?;
            listen::transcribe(file, &kept, "base", "").ok()?;
        }
        listen::transcript_words(&read_json(&kept).ok()?, &kept).ok().filter(|words| !words.is_empty())
    }
}

fn no_sound(shot: &str, sound: &str, engines: &Engines) -> Fault {
    let install = (engines.can_sound)()["install"].as_str().map(|install| format!(", or {install}")).unwrap_or_default();
    fault("sound-missing", Some(shot), format!("nothing here can make \"{sound}\""), format!("give it a file (\"sound\": \"slap.wav\") or a sound design script (\"sound\": \"slap.mjs\", see {CLI} sound design){install}"))
}

fn first_line(error: &Error) -> String {
    format!("{error:#}").lines().next().unwrap_or("").to_string()
}

fn make_folder(file: &str) -> Result<()> {
    if let Some(folder) = Path::new(file).parent() {
        fs::create_dir_all(folder).with_context(|| format!("Could not make the folder {}", path_string(folder)))?;
    }
    Ok(())
}

// ---------- Compiling film.json to a movie ----------

/// The film as the engine's movie.json, and which picture each shot shows.
struct Compiled {
    movie: Value,
    pictures: Vec<String>,
    faults: Vec<Fault>,
}

const DRAWN: &[&str] = &["illustration", "drawing", "drawn", "cut-paper", "cut paper", "flat", "vector", "cartoon", "anime", "animation", "print", "linocut", "sketch", "graphic", "pixel art", "painting", "watercolour", "watercolor"];
const FILMED: &[&str] = &["photo", "35mm", "16mm", "8mm", "65mm", "70mm", "film stock", "footage", "documentary", "camcorder", "live action"];

// A drawn look, not a photographed one: "35mm photograph, flat light" and "a silver print, photographed" are filmed.
fn is_drawn(film: &Film) -> bool {
    phrase_in(&film.look.medium, DRAWN).is_some() && phrase_in(&film.look.medium, FILMED).is_none()
}

// The move a still gets: the shot's own. photo: a still that stands in for a clip, from a film that looks photographed:
// it gets a 3D move from the picture's depth. Drawings tear apart in one (thin shapes split), so everything else moves
// flat unless `move` asks for depth.
fn still_motion(camera: &str, stand_in: bool, photo: bool, depth: bool) -> String {
    if is_locked(camera) && !stand_in {
        return "none".into();
    }
    let deep = depth && (photo || phrase_in(camera, &["depth", "3d", "parallax", "orbit"]).is_some());
    match moves_in(camera).first().copied().unwrap_or("in") {
        "out" => "zoom-out",
        "left" => if deep { "parallax-pan-left" } else { "pan-left" },
        "right" => if deep { "parallax-pan-right" } else { "pan-right" },
        "up" => if deep { "parallax-rise" } else { "pan-up" },
        "down" => if deep { "parallax-fall" } else { "pan-down" },
        "orbit" => if deep { "parallax-orbit" } else { "zoom-in" },
        _ => if deep { "parallax-dolly" } else { "zoom-in" },
    }
    .into()
}

impl Project {
    fn compile(&mut self, time: &Timeline, tracks: Vec<Value>, depth: bool, engines: &Engines, draft: bool) -> Result<Compiled> {
        let film = self.film.clone();
        let mut out = Compiled { movie: Value::Null, pictures: Vec::new(), faults: Vec::new() };
        let mut scenes: Vec<Value> = Vec::new();
        let can_video = installed(&(engines.can_video)());
        for (n, (shot, slot)) in film.shots.iter().zip(&time.slots).enumerate() {
            let length = round_to(slot.length() + slot.under, 5);
            let mut scene = json!({ "duration": length });
            let kind = self.scene_picture(&film, n, time, &scenes, depth, draft, &mut scene, &mut out.faults)?;
            if kind == "card" {
                out.faults.push(fault("card-in-film", Some(&shot.id), "it has no picture yet, so its storyboard card is in the film", "make its still, or give it a picture of its own").at(slot.start));
            }
            if kind == "still" && shot.wants_clip() && can_video {
                out.faults.push(fault("still-not-animated", Some(&shot.id), "it shows its still with a camera move", format!("{CLI} film shoot {} {}", quoted(&self.folder), shot.id)).at(slot.start));
            }
            if let Some((name, seconds, set)) = &slot.enter {
                let name = if shot.cut_name() == "whip" { "whip-left" } else { name };
                scene["transition"] = json!({ "type": name, "duration": seconds });
                if let Some(set) = set {
                    scene["transition"]["set"] = json!(set);
                }
            }
            if let Some(fx) = &shot.fx {
                scene["fx"] = fx.clone();
            }
            if kind == "card" {
                scene["look"] = json!({}); // a storyboard card is not graded
            }
            // The agent's own layers, then the type.
            let mut layers = shot.layers.clone().unwrap_or_default();
            for text in shot.texts() {
                layers.extend(text_layers(&film, &text, slot, shot.color.is_some(), time));
            }
            if !layers.is_empty() {
                scene["layers"] = json!(layers);
            }
            scenes.push(scene);
            out.pictures.push(kind.to_string());
        }
        let mut movie = json!({
            "size": format!("{}x{}", time.width, time.height),
            "fps": time.fps,
            "brand": ".joedit-cache/brand.json",
            "scenes": scenes,
            "notes": "Written by `film render` from film.json: change film.json, not this file.",
        });
        if !tracks.is_empty() {
            movie["audio"] = json!(tracks);
        }
        // The film's grade: on what was filmed, never on type or drawings.
        if let Some(look) = film.look.graded()? {
            movie["look"] = json!(look);
        }
        if let Some(grain) = film.look.grain.filter(|g| *g > 0.0) {
            movie["effects"] = json!({ "grain": grain });
        }
        if let Some(captions) = film.captions.as_ref().filter(|c| **c != json!(false) && !c.is_null()) {
            let words = self.caption_words(time)?;
            if !words.is_empty() {
                let file = ".joedit-cache/words.json";
                make_folder(&self.path(file))?;
                write_json_file(self.path(file), &json!({ "words": words }))?;
                // Plain captions in the film's type, just inside the safe area.
                let mut settings = json!({
                    "style": "minimal", "position": "bottom", "transcript": file, "animation": "none", "size": js_round(0.05 * f64::from(time.width.min(time.height))),
                    "margin": round_to(1.0 - safe_area(time.width, time.height)[3] / f64::from(time.height), 3), "color": role_color(&film, film.style.color.as_deref().unwrap_or("ink")),
                });
                if let Some(font) = &film.style.font {
                    settings["font"] = json!(font);
                }
                for (key, value) in captions.as_object().into_iter().flatten() {
                    settings[key] = value.clone();
                }
                movie["captions"] = settings;
            }
        }
        self.write_brand(&film)?;
        out.movie = movie;
        Ok(out)
    }

    // The film's colors and type as a brand kit, which drawings get as info.brand.
    fn write_brand(&self, film: &Film) -> Result<()> {
        let file = self.path(".joedit-cache/brand.json");
        make_folder(&file)?;
        let font = film.style.font.clone().unwrap_or_else(|| "Inter".into());
        let colors = json!({ "background": role_color(film, "ground"), "text": role_color(film, "ink"), "primary": role_color(film, "light"), "accent": role_color(film, "light") });
        write_json_file(file, &json!({ "colors": colors, "fonts": { "heading": font, "body": font } }))
    }

    // Put a shot's picture into its scene. Answers what it is.
    #[allow(clippy::too_many_arguments)]
    fn scene_picture(&mut self, film: &Film, n: usize, time: &Timeline, before: &[Value], depth: bool, draft: bool, scene: &mut Value, faults: &mut Vec<Fault>) -> Result<&'static str> {
        let (shot, slot) = (&film.shots[n], &time.slots[n]);
        let there = |name: &str| Path::new(&self.path(name)).is_file();
        match shot.source() {
            Source::Footage(clip) if there(&clip) => {
                scene["video"] = json!(clip);
                if let Some(FromSpec::Seconds(from)) = shot.from {
                    scene["from"] = json!(from);
                }
                // Under a transition, or a line that made the shot longer, the last frame before `to` is held, and it is
                // silent from there on (the file's sound may be longer than its picture).
                if let Some(to) = shot.to.filter(|to| video::info(&self.path(&clip)).is_ok_and(|file| *to < file.duration)) {
                    scene["to"] = json!(to);
                }
                for (key, value) in [("speed", shot.speed), ("volume", shot.volume)] {
                    if let Some(value) = value {
                        scene[key] = json!(value);
                    }
                }
                for (key, value) in [("reframe", &shot.reframe), ("fit", &shot.fit)] {
                    if let Some(value) = value {
                        scene[key] = json!(value);
                    }
                }
                return Ok("footage");
            }
            Source::Image(image) if there(&image) => {
                scene["image"] = json!(image);
                scene["motion"] = json!(still_motion(&shot.camera, false, false, depth));
                return Ok("image");
            }
            Source::Canvas(script) if there(&script) => {
                scene["canvas"] = json!(script);
                scene["data"] = self.drawing_data(film, shot, slot);
                return Ok("canvas");
            }
            Source::Html(page) if there(&page) => {
                scene["html"] = json!(page);
                scene["data"] = self.drawing_data(film, shot, slot);
                return Ok("html");
            }
            Source::Color(color) => {
                scene["color"] = json!(role_color(film, &color));
                return Ok("color");
            }
            _ => {}
        }
        // A clip that was made for it.
        if let Some((take, unchosen)) = self.shown(&shot.id, true) {
            let need = slot.length() + slot.under;
            let from = clip_from(shot, take, slot);
            scene["video"] = json!(take.file);
            scene["from"] = json!(from);
            // Only the agent's own clip has a sound of its own: joEdit's are silent, or say the line that is mixed apart.
            scene["volume"] = json!(shot.volume.filter(|_| take.recipe == "given").unwrap_or(0.0));
            if unchosen {
                faults.push(not_chosen(&self.folder, shot, "clip", take));
            }
            let stale = matches!(shot.source(), Source::Generated | Source::Continue(_) | Source::Scene3d(_)) && take.recipe != "given" && take.recipe != self.clip_recipe(shot, time);
            if stale || take.duration < need - 0.1 {
                let evidence = if stale { "the shot, its scene or its still changed after this clip was made".to_string() } else { format!("the clip is {} s and the shot needs {} s: its last frame is held", round(take.duration), round(need)) };
                faults.push(fault("take-out-of-date", Some(&shot.id), evidence, format!("{CLI} film shoot {} {}", quoted(&self.folder), shot.id)));
            }
            faults.extend(faults_in_film(shot, slot, take, from));
            return Ok(if matches!(shot.source(), Source::Scene3d(_)) { "3d" } else { "clip" });
        }
        if let Source::Continue(other) = shot.source()
            && !self.is_bare(shot)
            && let Some(from) = film.shots[..n].iter().position(|s| s.id == other)
        {
            scene["image"] = json!(self.last_frame(&other, &before[from], time, draft)?);
            scene["motion"] = json!(still_motion(&shot.camera, false, false, depth));
            return Ok("continued");
        }
        if let Some((take, unchosen)) = self.shown(&shot.id, false) {
            scene["image"] = json!(take.file);
            scene["motion"] = json!(still_motion(&shot.camera, true, !is_drawn(film), depth));
            if unchosen {
                faults.push(not_chosen(&self.folder, shot, "still", take));
            }
            faults.extend(faults_in_film(shot, slot, take, 0.0));
            if take.recipe != "given" && take.recipe != self.still_recipe(shot) && shot.source() == Source::Generated {
                faults.push(fault("take-out-of-date", Some(&shot.id), "the shot changed after this still was made", format!("{CLI} film stills {} {}", quoted(&self.folder), shot.id)));
            }
            return Ok("still");
        }
        let card = format!(".joedit-cache/card-{}.png", shot.id);
        make_folder(&self.path(&card))?;
        save_picture(&story_card(film, shot, slot, n, time.width, time.height)?, &self.path(&card), 0)?;
        scene["image"] = json!(card);
        scene["motion"] = json!("none");
        Ok("card")
    }

    // What a drawing or a page is told: its own data, the film's colors, and when its events happen.
    fn drawing_data(&self, film: &Film, shot: &Shot, slot: &Slot) -> Value {
        let mut data = shot.data.clone().filter(Value::is_object).unwrap_or_else(|| json!({}));
        let events: Answer = shot.events.iter().map(|e| (e.id.clone(), json!(e.at))).collect();
        let film_side = json!({ "events": events, "palette": { "ground": role_color(film, "ground"), "light": role_color(film, "light"), "ink": role_color(film, "ink") }, "shot": { "id": shot.id, "length": round_to(slot.length(), 4) } });
        for (key, value) in film_side.as_object().into_iter().flatten() {
            if data.get(key).is_none() {
                data[key] = value.clone();
            }
        }
        data
    }

    // The last frame of another shot as the film shows it (without its type), kept until that shot changes.
    fn last_frame(&self, id: &str, scene: &Value, time: &Timeline, draft: bool) -> Result<String> {
        let mut alone = scene.clone();
        if let Some(fields) = alone.as_object_mut() {
            fields.shift_remove("transition");
            // Its own layers stay, its type does not: the type belongs to that shot alone.
            let own = self.shot(id).and_then(|s| s.layers.clone()).unwrap_or_default();
            if own.is_empty() {
                fields.shift_remove("layers");
            } else {
                fields.insert("layers".into(), json!(own));
            }
        }
        let mut stamps = Vec::new();
        for name in names_of_files(&alone) {
            let stats = fs::metadata(self.path(&name)).ok();
            stamps.push(json!([name, stats.map(|stats| (stats.len(), modified_ms(&stats)))]));
        }
        let name = format!(".joedit-cache/last-{id}-{}.png", fingerprint(&json!([alone, stamps, time.fps, time.width, time.height, draft])));
        let picture = self.path(&name);
        if Path::new(&picture).is_file() {
            return Ok(name);
        }
        self.write_brand(&self.film)?;
        let file = self.path(&format!(".joedit-last-{}.json", random_id(6))); // beside film.json, so its paths start there too
        let movie = json!({ "size": format!("{}x{}", time.width, time.height), "fps": time.fps, "brand": ".joedit-cache/brand.json", "scenes": [alone] });
        write_json_file(&file, &movie)?;
        let made = with_temp_dir(|temp| {
            let clip = file_in(temp, "shot.mp4");
            movie::render_movie(&file, &clip, &movie::RenderOptions { draft, ..Default::default() })?;
            let last = (look::picture_length(&clip) - 1.0 / time.fps).max(0.0);
            let frame = grab_frame(&clip, last, None)?.with_context(|| format!("The last frame of \"{id}\" could not be read."))?;
            let pixels = image::RgbaImage::from_raw(frame.width, frame.height, frame.pixels).context("A frame has the wrong size.")?;
            save_picture(&pixels, &picture, 0)
        });
        let _ = fs::remove_file(&file);
        made?;
        Ok(name)
    }
}

// What a take's own review found that must not be delivered, where the film shows it. What the film leaves out of the
// clip (its first `from` seconds, and its end) is gone with its faults. Black is left to the film's review, which
// measures it in the same way in the film itself.
fn faults_in_film(shot: &Shot, slot: &Slot, take: &Take, from: f64) -> Vec<Fault> {
    let shown = [from, from + slot.length() + slot.under];
    let mut found = Vec::new();
    for fault in take.faults.iter().filter_map(|fault| serde_json::from_value::<Fault>(fault.clone()).ok()).filter(|f| f.level == "P0" && f.code != "black") {
        let [begin, end] = when(&fault).unwrap_or(shown);
        let seen = [begin.max(shown[0]), end.min(shown[1])];
        let visible = if end > begin { seen[1] - seen[0] >= 0.4f64.min(shown[1] - shown[0]) } else { begin > shown[0] + 0.02 && begin < shown[1] - 0.02 };
        let meant = fault.code == "frozen" && shot.hold.is_some_and(|hold| hold + 0.1 >= seen[1] - seen[0]);
        if visible && !meant {
            let [begin, end] = seen.map(|time| round(slot.start + time - from));
            let part = if take.duration > 0.0 { format!(" (for a part of it: \"video\": \"{}\", with `from` and `to`)", take.file) } else { String::new() };
            found.push(Fault { shot: Some(shot.id.clone()), at: Some(if end > begin { json!([begin, end]) } else { json!(begin) }), evidence: format!("in {}: {}", take.file, fault.evidence), fix: format!("{}{part}", fault.fix), ..fault });
        }
    }
    found
}

// When a fault is: [start, end], the same twice for a moment.
fn when(fault: &Fault) -> Option<[f64; 2]> {
    let at = fault.at.as_ref()?;
    match at.as_array() {
        Some(times) => Some([times.first()?.as_f64()?, times.last()?.as_f64()?]),
        None => at.as_f64().map(|time| [time, time]),
    }
}

// The film's review found what the take's own review had found already (it calls a cut inside a take unplanned).
fn is_same(known: &Fault, found: &Fault) -> bool {
    let name = |code: &str| if code == "unplanned-cut" { "unasked-cut".to_string() } else { code.to_string() };
    let near = |(a, b): ([f64; 2], [f64; 2])| a[0] <= b[1] + 0.2 && b[0] <= a[1] + 0.2;
    known.shot == found.shot && ["unasked-cut", "frozen"].contains(&known.code.as_str()) && known.code == name(&found.code) && when(known).zip(when(found)).is_none_or(near)
}

fn not_chosen(folder: &str, shot: &Shot, kind: &str, take: &Take) -> Fault {
    fault("take-not-chosen", Some(&shot.id), format!("{} is in the film and nobody approved it", take.file), format!("look at it, then: {CLI} film pick {} {} {kind}-{} --why \"...\"", quoted(folder), shot.id, take.take))
}

// A text as movie.json layers, one for each line. It lands with a short fade and then holds still.
fn text_layers(film: &Film, text: &ScreenText, slot: &Slot, on_card: bool, time: &Timeline) -> Vec<Value> {
    let laid = lettering(film, text, on_card, time.width, time.height);
    let [from, until] = text_span(text, slot);
    let to_the_end = until >= slot.length() - 0.01;
    let mut layers = Vec::new();
    for (line, (x, y)) in laid.lines.iter().zip(&laid.places).filter(|(line, _)| !line.is_empty()) {
        let mut layer = json!({ "text": line, "style": laid.style, "x": round_to(*x, 5), "y": round_to(*y, 5), "at": round_to(from, 3), "fadeIn": FADE });
        if !to_the_end {
            layer["duration"] = json!(round_to(until - from, 3));
            layer["fadeOut"] = json!(FADE);
        }
        layers.push(layer);
    }
    layers
}

// The card a shot without a picture shows: what it will be, plainly not a finished shot.
fn story_card(film: &Film, shot: &Shot, slot: &Slot, n: usize, width: u32, height: u32) -> Result<image::RgbaImage> {
    let (w, h) = (f64::from(width), f64::from(height));
    let short = w.min(h);
    let mut surface = new_surface(width, height)?;
    let canvas = surface.canvas();
    canvas.clear(parse_color("#E9E6DF")?);
    let mut paint = skia_safe::Paint::default();
    paint.set_anti_alias(true).set_style(skia_safe::PaintStyle::Stroke).set_stroke_width((short * 0.003) as f32).set_color(parse_color("#00000022")?);
    for part in [1.0 / 3.0, 2.0 / 3.0] {
        canvas.draw_line(((w * part) as f32, 0.0), ((w * part) as f32, h as f32), &paint);
        canvas.draw_line((0.0, (h * part) as f32), (w as f32, (h * part) as f32), &paint);
    }
    let margin = short * 0.08;
    let style = |size: f64, weight: f64, color: &str| TextStyle { size: Some(size * short), weight: Some(Weight::Number(weight)), color: Some(color.into()), max_width: Some(w - 2.0 * margin), ..Default::default() };
    draw_text(canvas, &format!("{}  {}", n + 1, shot.id), margin, margin, &style(0.045, 700.0, "#1E1E1E"))?;
    let framing: Vec<String> = [&shot.size, &shot.angle, &shot.camera].into_iter().filter(|t| !t.trim().is_empty()).cloned().chain([format!("{} s", round(slot.length()))]).collect();
    draw_text(canvas, &framing.join("  /  "), margin, margin + short * 0.065, &style(0.03, 500.0, "#6A655C"))?;
    let see = if shot.see.trim().is_empty() { "(what is seen is not written yet)" } else { shot.see.trim() };
    let see_style = style(0.062, 600.0, "#1E1E1E");
    let tall = measure_text(see, &see_style).height;
    let top = h * 0.24; // the film's own words come over the middle and the lower part
    draw_text(canvas, see, margin, top, &see_style)?;
    let line = shot.spoken().map(|line| format!("\"{}\"", line.says)).unwrap_or_default();
    draw_text(canvas, &line, margin, top + tall + short * 0.03, &style(0.036, 400.0, "#6A655C"))?;
    let place = shot.place.as_ref().and_then(|p| film.places.get(p)).map(|p| p.full().is).unwrap_or_default();
    let note = if place.is_empty() { "NOT SHOT YET".to_string() } else { format!("NOT SHOT YET  /  {place}") };
    let note_style = style(0.028, 500.0, "#A34A28");
    let note_tall = measure_text(&note, &note_style).height;
    draw_text(canvas, &note, margin, h - margin - note_tall, &note_style)?;
    image::RgbaImage::from_raw(width, height, surface_pixels(&mut surface)).context("The card has the wrong size.")
}

// ---------- render ----------

const MOVIE_FILE: &str = ".joedit-movie.json"; // film.json compiled for the movie engine

/// Render the film as it stands: clips, else stills with a camera move, else cards. Works at every stage.
pub fn render(folder: &str, output: &str, draft: bool, engines: &Engines) -> Result<Answer> {
    let mut project = Project::open(folder)?;
    project.readable()?;
    crate::core::gpu::gpu()?; // films are composed on it: say so now, not after the lines are spoken
    let depth = is_model_installed("depth");

    // A fault that would break the engine stops here, by name. The others are said and rendered.
    let plan = plan_faults(&project, engines);
    let breaks = ["wrong-value", "two-pictures", "unknown-name"];
    if let Some(first) = plan.iter().find(|f| breaks.contains(&f.code.as_str())) {
        bail!("film.json cannot be rendered: {}{}. Fix: {}. See everything: {CLI} film check {}", first.shot.as_ref().map(|s| format!("shot \"{s}\": ")).unwrap_or_default(), first.evidence, first.fix, quoted(&project.folder));
    }
    let (_, mut faults) = project.speak_lines(engines)?;
    let time = project.timeline();
    let (tracks, silent) = project.sound_tracks(&time, engines)?;
    faults.extend(silent);
    let compiled = project.compile(&time, tracks, depth, engines, draft)?;
    faults.extend(compiled.faults);
    // Before the long part: what is changed while it renders is not in the film.
    let (id, key) = (random_id(8), project.plan_key());
    // A name of its own (a movie.json here is the agent's), beside film.json, so its paths start there too.
    let movie_file = project.path(MOVIE_FILE);
    fs::write(&movie_file, json_pretty(&compiled.movie))?;

    let output = if output.is_empty() { project.path(if draft { "draft.mp4" } else { "film.mp4" }) } else { path_string(std::path::absolute(output)?) };
    make_folder(&output)?;
    if let Ok(real) = dunce::canonicalize(&output)
        && let Some(name) = names_of_files(&compiled.movie).into_iter().find(|name| dunce::canonicalize(project.path(name)).is_ok_and(|used| used == real))
    {
        bail!("The film is made of {name}: give the film another name.");
    }
    // Written aside: a failed render never replaces the last good film.
    let aside = path_string(Path::new(&output).with_file_name(format!(".joedit-{}.{}", random_id(6), extension(&output))));
    let rendered = movie::render_movie(&movie_file, &aside, &movie::RenderOptions { draft, ..Default::default() });
    let rendered = match rendered {
        Ok(rendered) => rendered,
        Err(error) => {
            let _ = fs::remove_file(&aside);
            return Err(error);
        }
    };
    fs::rename(&aside, &output).with_context(|| format!("Could not write {output}"))?;

    let placed: Vec<Placed> = project.film.shots.iter().zip(&time.slots).zip(&compiled.pictures).map(|((shot, slot), picture)| Placed { id: shot.id.clone(), start: round_to(slot.start, 4), end: round_to(slot.end, 4), picture: picture.clone() }).collect();
    let (faults, _) = without_allowed(&project.film, faults);
    let record = Rendered { id, stamp: stamp_of(&output), file: output.clone(), draft, plan: key, length: round(time.length), shots: placed, faults: faults.clone(), at: iso_now(), review: None };
    write_json_file(project.rendered_plan(&record.id), &project.raw)?;
    let last = project.state.render.as_ref().map(|render| project.rendered_plan(&render.id));
    project.change(|state| state.render = Some(record))?;
    if let Some(last) = last {
        let _ = fs::remove_file(last);
    }

    let mut kinds: IndexMap<&str, usize> = IndexMap::new();
    for picture in &compiled.pictures {
        *kinds.entry(picture.as_str()).or_default() += 1;
    }
    let mut out = answer(json!({ "output": output, "length": round(time.length), "draft": draft, "pictures": kinds, "counts": counts(&faults), "faults": faults }))?;
    if let Some(made) = describe_made(&output) {
        out.insert("made".into(), json!(made));
    }
    for key in ["seconds", "rendered", "cached", "warnings"] {
        if let Some(value) = rendered.get(key) {
            out.insert(key.into(), value.clone());
        }
    }
    out.insert("next".into(), json!(next_step(&project, engines)));
    Ok(out)
}

// ---------- stills ----------

const STILL_LIMIT: usize = 4; // two takes, and one more pair
const CLIP_LIMIT: usize = 2;

// Where the film starts in a shot's clip. A little is left out when there is room: first frames are a clip's weakest.
// Not when it carries on from another shot, or when the lips must fit the line.
fn clip_from(shot: &Shot, clip: &Take, slot: &Slot) -> f64 {
    let most = if shot.source() == Source::Generated && !shot.talks() { 0.2 } else { 0.0 };
    round_to(((clip.duration - slot.length() - slot.under) / 2.0).clamp(0.0, most), 3)
}

fn takes_folder(clip: bool) -> &'static str {
    if clip { "clips" } else { "stills" }
}

// The take a file in stills/ or clips/ is, by its name: "slap-2.png" is take 2 of "slap".
fn take_number(id: &str, file: &str) -> Option<u32> {
    let number = file.to_lowercase().strip_prefix(&id.to_lowercase())?.strip_prefix('-')?.split_once('.')?.0.parse().ok();
    number.filter(|number| *number < 1_000_000) // more is a date or a camera's number, not a count of takes
}

impl Project {
    // What a still is made from: the words, and the agent's own pictures. The stills that show its place and the pictures
    // joEdit made of the cast are left out: approving another one does not undo a still.
    fn still_recipe(&self, shot: &Shot) -> String {
        let film = &self.film;
        let real = shot.cast.iter().filter_map(|name| film.cast.get(name)).chain(shot.place.as_ref().and_then(|place| film.places.get(place)));
        let given: Vec<Value> = real.filter_map(|described| described.full().picture).chain(shot.depth.clone()).map(|file| self.named(&file)).collect();
        fingerprint(&json!([still_prompt(film, shot, &[]), film.shape, given]))
    }

    // What a clip is made from: the words, the frame it starts from, its last picture, and the line it speaks. A 3D scene:
    // its script, and the length, shape and frame rate it is rendered at.
    fn clip_recipe(&self, shot: &Shot, time: &Timeline) -> String {
        if let Source::Scene3d(script) = shot.source() {
            let need = self.film.shots.iter().zip(&time.slots).find(|(s, _)| s.id == shot.id).map(|(_, slot)| round(slot.length() + slot.under));
            return fingerprint(&json!([self.named(&script), need, self.film.shape, time.fps]));
        }
        let start = self.clip_start(shot, time).map(|(file, at)| json!([self.named(&file), at]));
        let line = shot.spoken().filter(|_| shot.speaks).map(|line| {
            let sound = line.file.clone().or_else(|| self.state.lines.get(&shot.id).map(|made| made.file.clone()));
            json!([line, self.line_recipe(&line), sound.map(|file| self.named(&file)), shot.lead])
        });
        fingerprint(&json!([clip_prompt(shot), start, shot.end.as_ref().map(|file| self.named(file)), self.film.shape, line]))
    }

    // A file as a part of a recipe: its name and what is in it.
    fn named(&self, file: &str) -> Value {
        json!([file, contents_of(&self.path(file))])
    }

    // Where a shot's clip starts: its approved still, or the moment of the approved clip it carries on from.
    fn clip_start(&self, shot: &Shot, time: &Timeline) -> Option<(String, f64)> {
        let Source::Continue(other) = shot.source() else { return self.take(&shot.id, false).map(|still| (still.file.clone(), 0.0)) };
        let clip = self.take(&other, true)?;
        let before = self.film.shots.iter().position(|s| s.id == other)?;
        let slot = &time.slots[before];
        let frame = 1.0 / time.fps;
        let last = (clip_from(&self.film.shots[before], clip, slot) + slot.length()).min(clip.duration) - frame;
        Some((clip.file.clone(), round_to(last.max(0.0), 3)))
    }

    fn known_shots(&self, wanted: &[String]) -> Result<()> {
        let names = shot_names(&self.film);
        if let Some(id) = wanted.iter().find(|id| !names.contains(&id.as_str())) {
            let near = closest(id, &names).map(|near| format!(" Did you mean \"{near}\"?")).unwrap_or_default();
            bail!("There is no shot \"{id}\".{near} Shots: {}", names.join(", "));
        }
        Ok(())
    }

    // Takes made from the shot as it is now.
    fn fresh<'a>(&'a self, id: &str, clip: bool, recipe: &str) -> Vec<&'a Take> {
        let Some(shot) = self.state.shots.get(id) else { return Vec::new() };
        let takes = if clip { &shot.clips } else { &shot.stills };
        takes.iter().filter(|t| (t.recipe == recipe || t.recipe == "given") && Path::new(&self.path(&t.file)).is_file()).collect()
    }

    // The number of a new take: after every take in the record and every file there (the record can be moved away). It is
    // written down before the slow work starts, so a take picked meanwhile gets its own.
    fn next_take(&mut self, id: &str, clip: bool) -> Result<u32> {
        let files = fs::read_dir(self.path(takes_folder(clip))).into_iter().flatten().flatten();
        let last_file = files.filter_map(|file| take_number(id, &file.file_name().to_string_lossy())).max().unwrap_or(0);
        let mut number = 0;
        self.change(|state| {
            let shot = state.shots.entry(id.to_string()).or_default();
            let takes = if clip { &shot.clips } else { &shot.stills };
            let given = &mut shot.numbers[usize::from(clip)];
            *given = takes.iter().map(|t| t.take).max().unwrap_or(0).max(last_file).max(*given).saturating_add(1);
            number = *given;
        })?;
        if number == u32::MAX {
            bail!("state.json has a take of \"{id}\" with the number {number}. Move state.json away to start a new record (the takes stay in stills/ and clips/).");
        }
        Ok(number)
    }

    // The agent's own file as a take: a copy, never over another file. One that is already in the takes' folder under
    // the shot's name (its record was moved away) stays where it is.
    fn add_take(&mut self, id: &str, given: &str, clip: bool) -> Result<(u32, String)> {
        let folder = takes_folder(clip);
        fs::create_dir_all(self.path(folder))?;
        let real = dunce::canonicalize(given)?;
        let name = real.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        let takes = self.state.shots.get(id).map(|s| if clip { &s.clips } else { &s.stills });
        let recorded = |number: u32| takes.into_iter().flatten().any(|t| t.take == number);
        if real.parent() == dunce::canonicalize(self.path(folder)).ok().as_deref()
            && let Some(number) = take_number(id, &name).filter(|number| !recorded(*number))
        {
            return Ok((number, format!("{folder}/{name}")));
        }
        loop {
            let number = self.next_take(id, clip)?;
            let name = format!("{folder}/{id}-{number}.{}", extension(given));
            let mut copy = match fs::File::create_new(self.path(&name)) {
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue, // another job was faster
                file => file.with_context(|| format!("Could not write {name}"))?,
            };
            if let Err(error) = fs::File::open(given).and_then(|mut from| std::io::copy(&mut from, &mut copy)) {
                let _ = fs::remove_file(self.path(&name));
                bail!("Could not copy {given}: {error}");
            }
            return Ok((number, name));
        }
    }

    // The still that shows what a place looks like: the real picture of it, or an approved still there. One without people who
    // are not in this shot comes first: the picture model copies whoever it sees.
    fn place_picture(&self, place: &str, shot: &Shot) -> Option<String> {
        if let Some(picture) = self.film.places.get(place).and_then(|p| p.full().picture) {
            return Some(picture);
        }
        let there = self.film.shots.iter().filter(|s| s.place.as_deref() == Some(place) && s.id != shot.id);
        let stills = there.filter_map(|s| Some((s.cast.iter().filter(|name| !shot.cast.contains(name)).count(), self.take(&s.id, false)?)));
        stills.min_by_key(|(strangers, _)| *strangers).map(|(_, take)| take.file.clone())
    }
}

/// Make the stills that are missing or out of date, and the storyboard of the whole film (review/board.png).
/// With an engine that takes references: the cast first, then one still for each place, then its other shots as
/// new views of the approved one.
pub fn stills(folder: &str, wanted: &[String], takes: u32, engines: &Engines) -> Result<Answer> {
    let mut project = Project::open(folder)?;
    project.readable()?;
    project.known_shots(wanted)?;
    if !(1..=4).contains(&takes) {
        bail!("--takes is 1 to 4 (2 is best: choose between them).");
    }
    let film = project.film.clone();
    let can = (engines.can_picture)();
    let references = can["references"] != json!(false);
    let (width, height) = frame_size(&film).unwrap_or((1920, 1080));
    let (mut made, mut waiting, mut choose, mut limit, mut without) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let targets: Vec<Shot> = film.shots.iter().filter(|s| s.source() == Source::Generated && (wanted.is_empty() || wanted.contains(&s.id))).cloned().collect();
    for shot in targets {
        let recipe = project.still_recipe(&shot);
        let fresh = project.fresh(&shot.id, false, &recipe).len();
        let approved = project.take(&shot.id, false).is_some_and(|t| t.recipe == recipe || t.recipe == "given");
        let named = wanted.contains(&shot.id);
        if !named && (approved || fresh > 0) {
            if !approved {
                choose.push(shot.id.clone());
            }
            continue;
        }
        if !installed(&can) {
            if !approved && fresh == 0 {
                without.push(shot.id.clone());
            }
            continue;
        }
        if fresh >= STILL_LIMIT {
            limit.push(shot.id.clone());
            continue;
        }
        // References: the place, then the cast, then the shot a match cut comes from.
        let mut refs: Vec<(String, String)> = Vec::new();
        if references {
            if let Some(place) = &shot.place {
                match project.place_picture(place, &shot) {
                    Some(picture) => refs.push((picture, format!("the {place}"))),
                    None => {
                        let opens = film.shots.iter().find(|s| s.source() == Source::Generated && s.place.as_ref() == Some(place)).is_some_and(|s| s.id == shot.id);
                        let started = film.shots.iter().any(|s| s.place.as_ref() == Some(place) && s.id != shot.id && project.shown(&s.id, false).is_some());
                        if !opens && !named && (started || takes > 1) {
                            waiting.push(json!({ "shot": shot.id, "for": format!("an approved still of the {place}") }));
                            continue;
                        }
                    }
                }
            }
            for name in &shot.cast {
                // joEdit's own reference shows them from the front, which pulls an overhead camera down to eye level.
                if is_overhead(&shot) && film.cast.get(name).is_some_and(|who| who.full().picture.is_none()) {
                    continue;
                }
                if let Some(picture) = project.cast_picture(name, engines)? {
                    refs.push((picture, format!("the {name}")));
                }
            }
            if shot.cut_name() == "match"
                && let Some(n) = film.shots.iter().position(|s| s.id == shot.id).filter(|n| *n > 0)
                && let Some((take, _)) = project.shown(&film.shots[n - 1].id, false)
            {
                refs.push((take.file.clone(), SHOT_BEFORE.into()));
            }
            refs.truncate(3);
        }
        let prompt = still_prompt(&film, &shot, &refs.iter().map(|(_, what)| what.clone()).collect::<Vec<_>>());
        for _ in 0..takes.min((STILL_LIMIT - fresh) as u32) {
            let number = project.next_take(&shot.id, false)?;
            let name = format!("stills/{}-{number}.png", shot.id);
            let file = project.path(&name);
            make_folder(&file)?;
            job_progress(&format!("film: still {number} of \"{}\"", shot.id));
            let started = Instant::now();
            let seed = seed_of(&recipe, number);
            let options = Generate { prompt: prompt.clone(), refs: refs.iter().map(|(picture, _)| project.path(picture)).collect(), depth: shot.depth.as_ref().map(|d| project.path(d)), width: Some(f64::from(width)), height: Some(f64::from(height)), seed: Some(f64::from(seed)), ..Default::default() };
            let result = (engines.picture)(&file, &options).with_context(|| format!("The still of \"{}\" failed (what was made before it is kept)", shot.id))?;
            let faults = still_faults(&shot, &file)?;
            let take = Take {
                take: number,
                file: name.clone(),
                recipe: recipe.clone(),
                prompt: prompt.clone(),
                refs: refs.iter().map(|(picture, _)| picture.clone()).collect(),
                seed,
                engine: result.get("model").or(can.get("engine")).and_then(Value::as_str).unwrap_or("").into(),
                seconds: round_to(started.elapsed().as_secs_f64(), 1),
                duration: 0.0,
                faults: faults.iter().map(|f| json!(f)).collect(),
                made: iso_now(),
            };
            made.push(json!({ "shot": shot.id, "take": format!("still-{number}"), "file": file, "seconds": take.seconds, "faults": faults }));
            project.change(|state| state.shots.entry(shot.id.clone()).or_default().stills.push(take))?;
        }
        choose.push(shot.id.clone());
    }
    let board = project.board()?;
    let mut out = answer(json!({ "made": made, "board": board }))?;
    if !choose.is_empty() {
        let mut pairs = Vec::new();
        for id in &choose {
            pairs.extend(project.pair(id)?);
        }
        out.insert("choose".into(), json!(choose));
        if !pairs.is_empty() {
            out.insert("pairs".into(), json!(pairs));
            out.insert("how".into(), json!("Each pair shows both takes in both orders. Judge them against `see`, the cast and the place. If your answer changes with the order, it is a tie: take the one with fewer faults."));
        }
    }
    if !waiting.is_empty() {
        out.insert("waiting".into(), json!(waiting));
    }
    if !limit.is_empty() {
        out.insert("changeTheShot".into(), json!({ "shots": limit, "why": format!("{STILL_LIMIT} takes and none was right: change what it shows (hands, an object, a wide view), not the seed") }));
    }
    if !without.is_empty() {
        out.insert("withoutAPicture".into(), json!({ "shots": without, "why": "no picture engine is installed", "install": can["install"], "or": "give each its own picture: canvas (draw it), image, video or scene3d in film.json, or film pick <folder> <shot> <your file>" }));
    }
    if !references && !made.is_empty() {
        out.insert("note".into(), json!("This engine takes no reference pictures: only the words hold the cast and the places together."));
    }
    out.insert("next".into(), json!(next_step(&project, engines)));
    Ok(out)
}

// What can be measured about a still.
fn still_faults(shot: &Shot, file: &str) -> Result<Vec<Fault>> {
    let mut faults = Vec::new();
    let picture = open_picture(file)?;
    let small = image::imageops::thumbnail(&picture, 32, 32);
    let range = (0..3).map(|c| { let v = small.pixels().map(|p| p.0[c]); v.clone().max().unwrap_or(0) - v.min().unwrap_or(0) }).max().unwrap_or(0);
    if range < 6 {
        faults.push(fault("blank-picture", Some(&shot.id), "the picture is one flat color", "make another take"));
    } else if is_model_installed("read") {
        let read = look::read(file, 1.0, None)?;
        let words = read.get("text").and_then(Value::as_str).unwrap_or("").replace('\n', " ");
        if words.chars().filter(|c| c.is_alphanumeric()).count() > 2 {
            faults.push(fault("unwanted-text", Some(&shot.id), format!("letters in the picture: \"{}\"", words.chars().take(60).collect::<String>()), "take the other one, or say in `look.avoid` what must not be there; put real words in `text`"));
        }
    }
    Ok(faults)
}

impl Project {
    // A line as it is heard during its shot, for the face that says it: without what comes before the picture (`lead`),
    // and with quiet to the end of the clip, so the lips fit the film's own sound and the clip is as long as the shot.
    fn line_in_shot(&self, shot: &Shot, slot: &Slot, sound: &str) -> Result<String> {
        let file = self.path(&format!(".joedit-cache/talk-{}.wav", shot.id));
        make_folder(&file)?;
        let early = slot.line.map_or(0.0, |[from, _]| slot.start - from);
        let place = if early > 0.0 { format!("atrim=start={early:.3},asetpts=PTS-STARTPTS") } else { format!("adelay={}:all=1", js_round(-early * 1000.0)) };
        let need = slot.length() + slot.under;
        ffmpeg(&strings!["-i", self.path(sound), "-af", format!("{place},apad=whole_dur={need:.3},atrim=end={need:.3}"), "-ar", "48000", file])?;
        Ok(file)
    }

    // A picture of a cast member: the real one, or a reference made once from their description.
    fn cast_picture(&mut self, name: &str, engines: &Engines) -> Result<Option<String>> {
        let Some(who) = self.film.cast.get(name).map(Described::full) else { return Ok(None) };
        if let Some(picture) = who.picture {
            return Ok(Some(picture));
        }
        let prompt = format!("{}{}Plain light grey background, even light, the whole figure from the front, standing at rest.", sentence(&self.film.look.medium), sentence(&who.is));
        let recipe = fingerprint(&json!(prompt));
        if let Some(made) = self.state.references.get(name).filter(|made| made.recipe == recipe && Path::new(&self.path(&made.file)).is_file()) {
            return Ok(Some(made.file.clone()));
        }
        // The name, and a mark of its exact spelling: "a b" and "a-b", or "Ana" and "ana", are two people.
        let safe: String = name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).take(32).collect();
        let file = format!("refs/{safe}-{}.png", &fingerprint(&json!(name))[..6]);
        make_folder(&self.path(&file))?;
        job_progress(&format!("film: a reference picture of the {name}"));
        (engines.picture)(&self.path(&file), &Generate { prompt, width: Some(1024.0), height: Some(1024.0), seed: Some(f64::from(seed_of(&recipe, 1))), ..Default::default() })?;
        self.change(|state| {
            state.references.insert(name.to_string(), Made { file: file.clone(), recipe, ..Default::default() });
        })?;
        Ok(Some(file))
    }

    // A shot's takes side by side in both orders (its two newest).
    fn pair(&self, id: &str) -> Result<Option<String>> {
        let Some(shot) = self.state.shots.get(id) else { return Ok(None) };
        let two: Vec<&Take> = shot.stills.iter().rev().filter(|t| Path::new(&self.path(&t.file)).is_file()).take(2).collect();
        let [second, first] = two[..] else { return Ok(None) };
        let output = self.path(&format!("review/takes/{id}-stills.png"));
        make_folder(&output)?;
        let mut tiles = Vec::new();
        for take in [first, second, second, first] {
            tiles.push(tile_of(&open_picture(&self.path(&take.file))?, 560, format!("{id} still-{}", take.take)));
        }
        look::board(&tiles, 2, &output, None)?;
        Ok(Some(output))
    }

    // The storyboard: every shot in order with its time, what is seen and what is said.
    fn board(&self) -> Result<String> {
        let time = self.timeline();
        let tall = time.height > time.width;
        let tile_width = if tall { 260 } else { 440 };
        let mut tiles = Vec::new();
        for (n, (shot, slot)) in self.film.shots.iter().zip(&time.slots).enumerate() {
            let picture = self.board_picture(shot, slot, n, &time)?;
            tiles.push(captioned_tile(&picture, tile_width, time.width as f64 / f64::from(time.height), n, shot, slot)?);
        }
        let output = self.path("review/board.png");
        make_folder(&output)?;
        look::board(&tiles, if tall { 5 } else { 3 }, &output, None)?;
        Ok(output)
    }

    // One frame of a shot, from whatever it has.
    fn board_picture(&self, shot: &Shot, slot: &Slot, n: usize, time: &Timeline) -> Result<image::RgbaImage> {
        let middle = slot.length() * 0.5;
        let as_picture = |frame: Option<Frame>| frame.and_then(|f| image::RgbaImage::from_raw(f.width, f.height, f.pixels));
        let found = (|| -> Result<Option<image::RgbaImage>> {
            Ok(match shot.source() {
                Source::Footage(clip) => {
                    let from = match shot.from {
                        Some(FromSpec::Seconds(from)) => from,
                        _ => 0.0,
                    };
                    as_picture(grab_frame(&self.path(&clip), from + middle * shot.speed.unwrap_or(1.0), Some(960))?)
                }
                Source::Image(image) => Some(open_picture(&self.path(&image))?),
                Source::Canvas(script) => with_temp_dir(|temp| {
                    let still = file_in(temp, "still.png");
                    self.write_brand(&self.film)?;
                    let brand = load_brand(Some(&self.path(".joedit-cache/brand.json")))?;
                    let options = graphics::CanvasOptions { width: time.width, height: time.height, fps: time.fps, duration: slot.length(), data: Some(self.drawing_data(&self.film, shot, slot)), brand: Some(brand), time: Some(middle), ..Default::default() };
                    graphics::canvas(&self.path(&script), &still, &options)?;
                    Ok(Some(open_picture(&still)?))
                })?,
                Source::Html(page) => with_temp_dir(|temp| {
                    let still = file_in(temp, "still.png");
                    let options = graphics::RenderOptions { width: Some(time.width), height: Some(time.height), fps: Some(time.fps), duration: slot.length(), data: Some(self.drawing_data(&self.film, shot, slot)), ..Default::default() };
                    graphics::still(&self.path(&page), &still, middle, &options)?;
                    Ok(Some(open_picture(&still)?))
                })?,
                Source::Color(color) => {
                    let [r, g, b, _] = color_rgba(&role_color(&self.film, &color))?;
                    Some(image::RgbaImage::from_pixel(time.width / 2, time.height / 2, image::Rgba([r, g, b, 255])))
                }
                Source::Continue(ref other) if self.shown(&shot.id, true).is_none() && !self.is_bare(shot) => {
                    let before = self.film.shots[..n].iter().position(|s| s.id == *other);
                    before.map(|k| self.board_picture(&self.film.shots[k], &time.slots[k], k, time)).transpose()?
                }
                _ => match (self.shown(&shot.id, true), self.shown(&shot.id, false)) {
                    (Some((clip, _)), _) => as_picture(grab_frame(&self.path(&clip.file), (clip.duration / 2.0).min(middle), Some(960))?),
                    (_, Some((still, _))) => Some(open_picture(&self.path(&still.file))?),
                    _ => None,
                },
            })
        })();
        // A picture that cannot be made yet (a file missing, a script with a mistake) is a card on the board, and said.
        let picture = match found {
            Ok(Some(picture)) => picture,
            Ok(None) => return story_card(&self.film, shot, slot, n, time.width, time.height),
            Err(error) => {
                warn(&format!("{}: {}", shot.id, first_line(&error)));
                return story_card(&self.film, shot, slot, n, time.width, time.height);
            }
        };
        self.with_type(picture, shot, time)
    }

    // The shot's type over its picture, as the film shows it.
    fn with_type(&self, picture: image::RgbaImage, shot: &Shot, time: &Timeline) -> Result<image::RgbaImage> {
        if shot.texts().is_empty() {
            return Ok(picture);
        }
        let (width, height) = (time.width, time.height);
        let mut frame = cover(&picture, width, height);
        let mut drawn = Ok(());
        draw_on_frame(&mut frame, width, height, |canvas| {
            drawn = shot.texts().iter().try_for_each(|text| {
                let laid = lettering(&self.film, text, shot.color.is_some(), width, height);
                laid.lines.iter().zip(&laid.places).try_for_each(|(line, (x, y))| {
                    let style = TextStyle { align: Some("center".into()), ..laid.style.clone() };
                    draw_text(canvas, line, x * f64::from(width), y * f64::from(height) - measure_text(line, &style).height / 2.0, &style).map(|_| ())
                })
            });
        })?;
        drawn?;
        Ok(frame)
    }
}

// A picture filling a frame: scaled, the edges cut.
fn cover(picture: &image::RgbaImage, width: u32, height: u32) -> image::RgbaImage {
    let scale = (f64::from(width) / f64::from(picture.width())).max(f64::from(height) / f64::from(picture.height()));
    let (w, h) = ((f64::from(picture.width()) * scale).ceil() as u32, (f64::from(picture.height()) * scale).ceil() as u32);
    let big = picture::scale_picture(picture, w.max(width), h.max(height));
    image::imageops::crop_imm(&big, (big.width() - width) / 2, (big.height() - height) / 2, width, height).to_image()
}

fn tile_of(picture: &image::RgbaImage, width: u32, label: String) -> look::Tile {
    let height = (f64::from(width) * f64::from(picture.height()) / f64::from(picture.width())).round().max(1.0) as u32;
    let small = picture::scale_picture(picture, width, height);
    look::Tile { width: small.width(), height: small.height(), pixels: small.into_raw(), label }
}

// A board tile: the picture with what is seen and said written under it.
fn captioned_tile(picture: &image::RgbaImage, width: u32, shape: f64, n: usize, shot: &Shot, slot: &Slot) -> Result<look::Tile> {
    let picture_height = (f64::from(width) / shape).round() as u32;
    let small = cover(picture, width, picture_height);
    let words = 92.0; // the strip under the picture
    let height = picture_height + words as u32;
    let mut surface = new_surface(width, height)?;
    let canvas = surface.canvas();
    canvas.clear(parse_color("#202020")?);
    canvas.draw_image(skia_image(&small)?, (0.0, 0.0), None);
    let style = |color: &str| TextStyle { size: Some(13.0), weight: Some(Weight::Number(500.0)), color: Some(color.into()), max_width: Some(f64::from(width) - 8.0), ..Default::default() };
    let mut said = String::new();
    if let Some(line) = shot.spoken() {
        said = format!("\"{}\"", line.says);
    }
    let y = f64::from(picture_height) + 6.0;
    let see = draw_clipped(canvas, &shot.see, 4.0, y, &style("#F0F0F0"), if said.is_empty() { 5 } else { 3 })?;
    draw_clipped(canvas, &said, 4.0, y + see, &style("#E8C26A"), 2)?;
    let label = format!("{} {}  {} + {} s", n + 1, shot.id, format_time(slot.start), round(slot.length()));
    Ok(look::Tile { width, height, pixels: surface_pixels(&mut surface), label })
}

// At most `most` lines of a text. Answers how high they are.
fn draw_clipped(canvas: &skia_safe::Canvas, text: &str, x: f64, y: f64, style: &TextStyle, most: usize) -> Result<f64> {
    if text.trim().is_empty() {
        return Ok(0.0);
    }
    let mut lines = measure_text(text, style).lines;
    if lines.len() > most {
        lines.truncate(most);
        if let Some(last) = lines.last_mut() {
            last.push_str(" ...");
        }
    }
    let plain = TextStyle { max_width: None, ..style.clone() };
    draw_text(canvas, &lines.join("\n"), x, y, &plain)?;
    Ok(lines.len() as f64 * style.size.unwrap_or(13.0) * 1.2)
}

// ---------- shoot ----------

/// Make the clips that are missing or out of date, from approved stills. The lines are spoken first, so clips have the
/// right length. 3D scenes are rendered here too.
pub fn shoot(folder: &str, wanted: &[String], takes: u32, engines: &Engines) -> Result<Answer> {
    let mut project = Project::open(folder)?;
    project.readable()?;
    project.known_shots(wanted)?;
    if !(1..=CLIP_LIMIT as u32).contains(&takes) {
        bail!("--takes is 1 or {CLIP_LIMIT}: when two takes fail, change the shot.");
    }
    let (spoken, mut faults) = project.speak_lines(engines)?;
    let film = project.film.clone();
    let time = project.timeline();
    let (mut made, mut waiting, mut limit, mut without) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut install, mut endless) = (Value::Null, Vec::new());
    for (n, shot) in film.shots.iter().enumerate().filter(|(_, s)| wanted.is_empty() || wanted.contains(&s.id)) {
        let scene3d = match shot.source() {
            Source::Scene3d(script) => Some(script),
            _ if shot.wants_clip() => None,
            _ => {
                if wanted.contains(&shot.id) {
                    waiting.push(json!({ "shot": shot.id, "for": "nothing: it already has its own picture" }));
                }
                continue;
            }
        };
        // Nobody is made to speak without a record: this comes before any engine.
        let consent = match project.consent(shot) {
            Ok(consent) => consent,
            Err(missing) => {
                faults.push(*missing);
                continue;
            }
        };
        let slot = &time.slots[n];
        let need = slot.length() + slot.under;
        if let Some(script) = scene3d.as_ref().filter(|script| !Path::new(&project.path(script)).is_file()) {
            bail!("{script} is not there");
        }
        let recipe = project.clip_recipe(shot, &time);
        let long_enough = |t: &&Take| t.duration >= need - 0.1;
        let fresh = project.fresh(&shot.id, true, &recipe).into_iter().filter(long_enough).count();
        let named = wanted.contains(&shot.id);
        if scene3d.is_some() && !named {
            if project.stage(shot, true, &time) == Stage::Ready {
                continue;
            }
            // Edited back to what an earlier render shows: that one is its clip again.
            if let Some(number) = project.fresh(&shot.id, true, &recipe).iter().rev().find(|t| t.recipe == recipe).map(|t| t.take) {
                project.change(|state| state.shots.entry(shot.id.clone()).or_default().clip = Some(rendered_from_scene(number)))?;
                continue;
            }
        } else if fresh > 0 && !named {
            continue;
        }
        // The cap counts every take of this recipe, long enough or not.
        let tried = project.fresh(&shot.id, true, &recipe).iter().filter(|t| t.recipe != "given").count();
        if scene3d.is_none() && fresh > 0 && tried >= CLIP_LIMIT {
            limit.push(shot.id.clone());
            continue;
        }
        let talks = shot.talks();
        let can = if scene3d.is_some() { json!({ "installed": three_d::find_blender().is_ok(), "engine": "blender", "install": "install Blender (joedit doctor says how)" }) } else if talks { (engines.can_talk)() } else { (engines.can_video)() };
        if !installed(&can) {
            without.push(shot.id.clone());
            if install.is_null() {
                install = can["install"].clone();
            }
            continue;
        }
        let takes_end = can["endImage"] == json!(true);
        if shot.end.is_some() && !takes_end {
            endless.push(shot.id.clone());
        }
        // Its first frame: the approved still, or the last frame of the shot it carries on from.
        let first = if scene3d.is_some() {
            None
        } else if let Source::Continue(other) = shot.source() {
            match project.clip_start(shot, &time) {
                Some((clip, at)) => {
                    let picture = project.path(&format!(".joedit-cache/first-{}.png", shot.id));
                    make_folder(&picture)?;
                    video::frame(&project.path(&clip), &picture, at)?;
                    Some(picture)
                }
                None => {
                    waiting.push(json!({ "shot": shot.id, "for": format!("an approved clip of \"{other}\", which it carries on from") }));
                    continue;
                }
            }
        } else {
            match project.take(&shot.id, false) {
                Some(still) => Some(project.path(&still.file)),
                None => {
                    waiting.push(json!({ "shot": shot.id, "for": "an approved still" }));
                    continue;
                }
            }
        };
        for _ in 0..if scene3d.is_some() { 1 } else { takes } {
            let number = project.next_take(&shot.id, true)?;
            let name = format!("clips/{}-{number}.mp4", shot.id);
            let file = project.path(&name);
            make_folder(&file)?;
            job_progress(&format!("film: clip {number} of \"{}\"", shot.id));
            let started = Instant::now();
            let seed = seed_of(&recipe, number);
            let prompt = if scene3d.is_some() { String::new() } else { clip_prompt(shot) };
            let failed = || format!("The clip of \"{}\" failed (what was made before it is kept)", shot.id);
            if let Some(script) = &scene3d {
                let options = three_d::RenderOptions { duration: Some(need), fps: Some(time.fps), width: Some(f64::from(time.width)), height: Some(f64::from(time.height)), ..Default::default() };
                three_d::render(&project.path(script), &file, &options).with_context(failed)?;
            } else if talks {
                let line = shot.spoken().unwrap_or_default();
                let sound = line.file.clone().or_else(|| project.state.lines.get(&shot.id).map(|m| m.file.clone())).context("The line is not spoken yet.")?;
                let sound = project.line_in_shot(shot, slot, &sound)?;
                (engines.talk)(first.as_deref().unwrap_or(""), &sound, &file, &consent).with_context(failed)?;
            } else {
                // A little longer than the shot, so the cut can leave out the clip's weak first and last frames.
                let options = GenerateVideo {
                    prompt: prompt.clone(),
                    image: first.clone(),
                    end_image: shot.end.as_ref().filter(|_| takes_end).map(|end| project.path(end)),
                    seconds: Some(round((need + 0.5).max(2.0))),
                    width: Some(f64::from(time.width)),
                    height: Some(f64::from(time.height)),
                    seed: Some(f64::from(seed)),
                    // This upscaler was trained on animation: right for a drawn film, ink lines on a photographed one.
                    upscale: is_drawn(&film).then(|| "fast".into()),
                    ..Default::default()
                };
                (engines.video)(&file, &options).with_context(failed)?;
            }
            let duration = look::picture_length(&file);
            let review = (engines.review_clip)(&file, first.as_deref())?;
            let strip = project.path(&format!("review/takes/{}-clip-{number}.png", shot.id));
            make_folder(&strip)?;
            look::strip(&file, &strip, 0.0, (duration - 1.0 / time.fps).max(0.1), 8, 240)?;
            let take = Take {
                take: number,
                file: name,
                recipe: recipe.clone(),
                prompt,
                refs: first.iter().cloned().collect(),
                seed,
                engine: can["engine"].as_str().unwrap_or("").into(),
                seconds: round_to(started.elapsed().as_secs_f64(), 1),
                duration: round_to(duration, 3),
                faults: review["faults"].as_array().cloned().unwrap_or_default(),
                made: iso_now(),
            };
            made.push(json!({ "shot": shot.id, "take": format!("clip-{number}"), "file": file, "strip": strip, "duration": take.duration, "seconds": take.seconds, "faults": take.faults }));
            let of_3d = scene3d.is_some();
            project.change(|state| {
                let shot = state.shots.entry(shot.id.clone()).or_default();
                if of_3d {
                    // A 3D scene is exact: its newest render is the one.
                    shot.clip = Some(rendered_from_scene(number));
                }
                shot.clips.push(take);
            })?;
        }
    }
    let mut out = answer(json!({ "made": made, "lines": spoken }))?;
    if !faults.is_empty() {
        out.insert("faults".into(), json!(faults));
    }
    if !waiting.is_empty() {
        out.insert("waiting".into(), json!(waiting));
    }
    if !limit.is_empty() {
        out.insert("changeTheShot".into(), json!({ "shots": limit, "why": "two takes failed: change the shot (hands, an object, a wide view), then simplify `action`; else its still keeps a camera move" }));
    }
    if !without.is_empty() {
        out.insert("withoutAClip".into(), json!({ "shots": without, "install": install, "instead": "film render moves a camera over their stills" }));
    }
    if !endless.is_empty() {
        out.insert("withoutItsEnd".into(), json!({ "shots": endless, "why": "the engine here takes no last picture, so `end` was left out", "install": (engines.can_video)()["install"] }));
    }
    out.insert("next".into(), json!(next_step(&project, engines)));
    Ok(out)
}

fn rendered_from_scene(take: u32) -> Pick {
    Pick { take, why: "rendered from its scene".into(), at: iso_now() }
}

// ---------- pick ----------

/// Approve a take: "still-2", "clip-1", a number (the shot's clips if it has any, else its stills), or a file of the
/// agent's own, which becomes a take.
pub fn pick(folder: &str, id: &str, take: &str, why: &str, engines: &Engines) -> Result<Answer> {
    let mut project = Project::open(folder)?;
    project.readable()?;
    project.known_shots(&[id.to_string()])?;
    if why.trim().is_empty() {
        bail!("Say why with --why, against what the shot must show: --why \"the crust splits, no extra fingers\".");
    }
    let shot = project.shot(id).cloned().unwrap_or_default();
    if !matches!(shot.source(), Source::Generated | Source::Continue(_) | Source::Scene3d(_)) {
        bail!("\"{id}\" shows its own {}: there is no take to approve. Take that out of film.json to use takes.", match shot.source() { Source::Footage(_) => "video", Source::Image(_) => "image", Source::Canvas(_) => "canvas", Source::Html(_) => "html", _ => "color" });
    }
    let takes = project.state.shots.get(id).cloned().unwrap_or_default();
    let (clip, number) = if is_file_name(take) || Path::new(take).is_file() {
        let given = [take.to_string(), project.path(take)].into_iter().find(|f| Path::new(f).is_file()).with_context(|| format!("File not found: {take}"))?;
        // joEdit's own take, named by its file.
        let real = |f: &str| dunce::canonicalize(f).ok();
        let own = |list: &[Take]| list.iter().find(|t| real(&project.path(&t.file)).is_some_and(|f| Some(f) == real(&given))).map(|t| t.take);
        if let Some(number) = own(&takes.stills) {
            (false, number)
        } else if let Some(number) = own(&takes.clips) {
            (true, number)
        } else {
            let details = video::info(&given)?;
            if details.width == 0 {
                bail!("{take} has no picture.");
            }
            let clip = details.duration > 0.1 && !has_extension(&given, &["png", "jpg", "jpeg", "webp", "avif", "heic", "tif", "tiff", "bmp", "svg", "gif"]);
            let duration = if clip { look::picture_length(&given) } else { 0.0 };
            loop {
                let (number, file) = project.add_take(id, &given, clip)?;
                let mut mine = true;
                project.change(|state| {
                    let shot = state.shots.entry(id.to_string()).or_default();
                    let takes = if clip { &mut shot.clips } else { &mut shot.stills };
                    match takes.iter().find(|t| t.take == number) {
                        Some(take) => mine = take.file == file,
                        None => takes.push(Take { take: number, file, recipe: "given".into(), engine: "yours".into(), duration, made: iso_now(), ..Default::default() }),
                    }
                })?;
                if mine {
                    break (clip, number);
                }
                // Another program just gave this number to another file (one-1.jpg beside one-1.png): this one gets its own.
            }
        }
    } else {
        let (kind, number) = take.rsplit_once('-').unwrap_or(("", take));
        let number: u32 = number.parse().map_err(|_| anyhow!("\"{take}\" is not a take. Use still-1, clip-1 or a file of your own."))?;
        let clip = match kind {
            "still" => false,
            "clip" => true,
            "" => !takes.clips.is_empty(),
            _ => bail!("\"{take}\" is not a take. Use still-1, clip-1 or a file of your own."),
        };
        (clip, number)
    };
    let list = project.state.shots.get(id).cloned().unwrap_or_default();
    let list = if clip { list.clips } else { list.stills };
    let Some(chosen) = list.iter().find(|t| t.take == number) else {
        let kind = if clip { "clip" } else { "still" };
        let has = if list.is_empty() { format!("it has no {kind}s yet") } else { format!("it has {}", list.iter().map(|t| format!("{kind}-{}", t.take)).collect::<Vec<_>>().join(", ")) };
        bail!("\"{id}\" has no {kind}-{number}: {has}.");
    };
    if !Path::new(&project.path(&chosen.file)).is_file() {
        bail!("{} is gone, so nothing was changed: pick another take of \"{id}\", or make a new one.", chosen.file);
    }
    let mut out = answer(json!({ "shot": id, "picked": format!("{}-{number}", if clip { "clip" } else { "still" }), "file": project.path(&chosen.file) }))?;
    if !chosen.faults.is_empty() {
        out.insert("faults".into(), json!(chosen.faults));
    }
    let choice = Pick { take: number, why: why.trim().to_string(), at: iso_now() };
    project.change(|state| {
        let shot = state.shots.entry(id.to_string()).or_default();
        if clip { shot.clip = Some(choice) } else { shot.still = Some(choice) }
    })?;
    out.insert("next".into(), json!(next_step(&project, engines)));
    Ok(out)
}

// ---------- review ----------

/// What the agent answers after looking: evidence, not marks.
const QUESTIONS: &[&str] = &[
    "One sentence per shot: what does a stranger see? Compare it with that shot's `see`.",
    "Cover the text: what is this film about?",
    "Which shot would you cut? If there is one, cut it.",
    "Which cut is worst, and why?",
    "Where would a viewer leave?",
];

const FINAL_ROUNDS: usize = 2; // reviews of a full render before it is delivered

/// Measure the last render: four pictures to look at, what is wrong, and whether each event really happened.
pub fn review(folder: &str, engines: &Engines) -> Result<Answer> {
    let mut project = Project::open(folder)?;
    project.readable()?;
    let Some(render) = project.state.render.clone().filter(|r| Path::new(&r.file).is_file()) else {
        bail!("There is no film to review yet. Render it: {CLI} film render {} --draft", quoted(&project.folder));
    };
    // The film is measured against the plan it was rendered from, whatever film.json says now.
    let again = || format!("{CLI} film render {}{}", quoted(&project.folder), if render.draft { " --draft" } else { "" });
    let current = render.plan == project.plan_key();
    let Some(plan) = read_json(&project.rendered_plan(&render.id)).ok().or_else(|| current.then(|| project.raw.clone())) else {
        bail!("film.json changed after this render, and the plan it was made from is gone from .joedit-cache. Render it again: {}", again());
    };
    let film: Film = without_blanks(serde_json::from_value(plan.clone()).with_context(|| format!("The plan of this render cannot be read. Render it again: {}", again()))?);
    // The same render reviewed again keeps its round.
    let reviewed = stamp_of(&render.file);
    let whole = render.is_whole();
    let round = render.review.filter(|_| whole).unwrap_or_else(|| project.state.reviews.iter().map(|r| r.round).max().unwrap_or(0) + 1);
    let place = project.path(&format!("review/round-{round}"));
    fs::create_dir_all(&place)?;
    let shots: Vec<ReviewShot> = render
        .shots
        .iter()
        .map(|placed| {
            let shot = film.shots.iter().find(|s| s.id == placed.id).cloned().unwrap_or_default();
            let words: Vec<String> = shot.texts().into_iter().map(|t| t.words).collect();
            // A plain card holds its words: that is dead time only after DEAD_TIME, as in check.
            let hold = if placed.picture == "color" { Some(shot.hold.unwrap_or(0.0).max(DEAD_TIME)) } else { shot.hold };
            ReviewShot { id: placed.id.clone(), start: placed.start, end: placed.end, see: shot.see, hold, text: Some(words.join("\n")).filter(|t| !t.is_empty()) }
        })
        .collect();
    job_progress("film: measuring the cut");
    let measured = (engines.review_cut)(&render.file, &shots, &place)?;

    let is_card = |id: &str| render.shots.iter().any(|p| p.id == id && p.picture == "card");
    let mut faults = render.faults.clone();
    for value in measured["faults"].as_array().into_iter().flatten() {
        let found: Fault = serde_json::from_value(value.clone()).context("The reviewer answered with a fault film does not understand")?;
        // A card that stands still is one fault (card-in-film), not two; and so is what a take's own review found.
        let card = found.code == "frozen" && found.shot.as_deref().is_some_and(is_card);
        if !card && !render.faults.iter().any(|known| is_same(known, &found)) {
            faults.push(found);
        }
    }
    let (events, missed) = events_seen(&film, &render)?;
    faults.extend(missed);
    if !whole {
        faults.push(fault("film-out-of-date", None, "the file was changed after joEdit rendered it", again()));
    } else if current {
        // What the plan gets wrong is wrong in the film too. A missing engine shows as a card.
        faults.extend(plan_faults(&project, engines).into_iter().filter(|f| f.level == "P0" && f.code != "engine-missing"));
    } else {
        faults.push(fault("film-out-of-date", None, "film.json, a pick or a file changed after this render", again()));
    }
    let (faults, allowed) = without_allowed(&film, faults);

    let mut unseen: Vec<Value> = measured["unseen"].as_array().cloned().unwrap_or_default();
    unseen.push(json!("whether the story lands, and whether each picture shows its `see`"));
    let findings = file_in(&place, "findings.json");
    // A render that finished meanwhile was not looked at: nothing is written about it.
    let moved = |state: &State| state.render.as_ref().is_none_or(|now| now.id != render.id) || stamp_of(&render.file) != reviewed;
    let too_late = || anyhow!("The film was rendered again during this review, so nothing was recorded. Review the new one: {CLI} film review {}", quoted(folder));
    if moved(&read_state(&project.base)?) {
        return Err(too_late());
    }
    // What the agent wrote into this round stays.
    let yours = read_json(&findings).ok().map(|old| old["yours"].clone()).filter(Value::is_array).unwrap_or_else(|| json!([]));
    let see: IndexMap<&str, &str> = shots.iter().map(|s| (s.id.as_str(), s.see.as_str())).collect();
    write_json_file(&findings, &json!({ "round": round, "film": render.file, "idea": film.idea, "faults": faults, "events": events, "allowed": allowed, "unseen": unseen, "see": see, "questions": QUESTIONS, "yours": yours }))?;
    // This round's plan (as it was rendered) and film are kept as files of their own, so a worse one can be undone.
    fs::write(file_in(&place, "film.json"), json_pretty(&plan))?;
    let mut kept = file_in(&place, &format!("film.{}", extension(&render.file)));
    let real = |file: &str| dunce::canonicalize(file).ok();
    if real(&kept).is_some_and(|kept| Some(kept) == real(&render.file)) {
        kept = file_in(&place, &format!("film-kept.{}", extension(&render.file))); // it was rendered into this folder
    }
    let aside = format!("{kept}.part");
    fs::copy(&render.file, &aside)?;
    fs::rename(&aside, &kept).with_context(|| format!("Could not write {kept}"))?;

    let this = Reviewed { round, draft: render.draft, folder: format!("review/round-{round}"), p0: count(&faults, "P0"), p1: count(&faults, "P1"), p2: count(&faults, "P2") };
    let before = project.state.reviews.iter().rev().find(|r| r.round < round).cloned();
    let mut late = false;
    project.change(|state| {
        late = moved(state);
        if late {
            return;
        }
        state.reviews.retain(|r| r.round != round);
        state.reviews.push(this.clone());
        if let Some(last) = state.render.as_mut().filter(|_| whole) {
            last.review = Some(round);
        }
    })?;
    if late {
        return Err(too_late());
    }

    let mut out = answer(json!({ "round": round, "film": render.file, "draft": render.draft, "look": measured["pictures"], "counts": counts(&faults), "faults": faults }))?;
    if !events.is_empty() {
        out.insert("events".into(), json!(events));
    }
    if let Some(before) = before {
        let worse = (this.p0, this.p1) > (before.p0, before.p1);
        let mut compared = json!({ "round": before.round, "counts": { "P0": before.p0, "P1": before.p1, "P2": before.p2 }, "worse": worse });
        if worse && Path::new(&project.path(&format!("{}/film.json", before.folder))).is_file() {
            compared["goBack"] = json!(format!("copy {}/film.json over film.json if that cut was better", project.path(&before.folder)));
        }
        out.insert("before".into(), compared);
    }
    out.insert("unseen".into(), json!(unseen));
    out.insert("questions".into(), json!(QUESTIONS));
    out.insert("findings".into(), json!(findings));
    out.insert("reviewer".into(), json!("A reader who did not write the plan sees more: if you can start another agent, give it the pictures in `look` and the idea, not film.json, and ask it these questions. Write what is found into `yours` in findings.json."));
    out.insert("next".into(), json!(next_step(&project, engines)));
    Ok(out)
}

// Look at the finished film where each event should be: (what was measured, what did not happen).
fn events_seen(film: &Film, render: &Rendered) -> Result<(Vec<Value>, Vec<Fault>)> {
    let (mut seen, mut faults) = (Vec::new(), Vec::new());
    let frame = 1.0 / video::info(&render.file)?.fps.max(1.0);
    let sound = sound::info(&render.file).is_ok();
    for placed in &render.shots {
        // A card has no events to look for: it is a fault of its own.
        let Some(shot) = film.shots.iter().find(|s| s.id == placed.id && placed.picture != "card") else { continue };
        for event in shot.events.iter().filter(|e| (0.0..placed.end - placed.start).contains(&e.at)) {
            let at = placed.start + event.at;
            let (happened, evidence) = if event.expect == "sound" {
                if sound { sound_starts(&render.file, at)? } else { (false, "the film has no sound".into()) }
            } else {
                picture_event(&render.file, event, at, placed, frame)?
            };
            seen.push(json!({ "shot": shot.id, "event": event.id, "at": round(at), "expect": event.expect, "happened": happened, "measured": evidence }));
            if !happened {
                let fix = match event.expect.as_str() {
                    "sound" => "add a cue at the event (\"at\": the event's id), or make it louder than what covers it",
                    "still" => "lock the camera, or take the motion out of the drawing or the clip",
                    _ => "make it happen in the picture at that moment (a drawing gets info.data.events), choose another take, or correct the event's `at` and `region`",
                };
                faults.push(fault("event-missed", Some(&shot.id), format!("\"{}\" should be {} at {} s: {evidence}", event.id, event.expect, round(at)), fix).at(at));
            }
        }
    }
    Ok((seen, faults))
}

// The light in a part of the frame, 0..1, one value for each pixel at a small size.
fn light_at(file: &str, time: f64, region: Option<[f64; 4]>) -> Result<Vec<f64>> {
    let frame = grab_frame(file, time.max(0.0), Some(160))?.with_context(|| format!("The frame at {time} s could not be read."))?;
    let (w, h) = (f64::from(frame.width), f64::from(frame.height));
    let [left, top, width, height] = region.unwrap_or([0.0, 0.0, 1.0, 1.0]);
    let (x0, y0) = (((left * w) as usize).min(frame.width as usize - 1), ((top * h) as usize).min(frame.height as usize - 1));
    let (x1, y1) = ((((left + width) * w).ceil() as usize).clamp(x0 + 1, frame.width as usize), (((top + height) * h).ceil() as usize).clamp(y0 + 1, frame.height as usize));
    let mut light = Vec::with_capacity((x1 - x0) * (y1 - y0));
    for y in y0..y1 {
        for x in x0..x1 {
            let at = (y * frame.width as usize + x) * 4;
            let [r, g, b] = [0, 1, 2].map(|c| f64::from(frame.pixels[at + c]) / 255.0);
            light.push(0.2126 * r + 0.7152 * g + 0.0722 * b);
        }
    }
    Ok(light)
}

fn mean_of(values: &[f64]) -> f64 {
    values.iter().sum::<f64>() / values.len().max(1) as f64
}

fn difference(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(a, b)| (a - b).abs()).sum::<f64>() / a.len().min(b.len()).max(1) as f64
}

const LIGHT_CHANGE: f64 = 0.04; // of the full range, over the event's region
const MOTION: f64 = 0.006; // between frames a tenth of a second apart

fn picture_event(file: &str, event: &Event, at: f64, placed: &Placed, frame: f64) -> Result<(bool, String)> {
    // From the shot's first frame to its last (a time gives the first frame at or after it).
    let first = placed.start - frame / 2.0;
    let inside = |time: f64| time.clamp(first, (placed.end - 1.5 * frame).max(first));
    let percent = |value: f64| round_to(value * 100.0, 1);
    if event.expect == "moves" || event.expect == "still" {
        let mut most: f64 = 0.0;
        let mut last = light_at(file, inside(at), event.region)?;
        for step in 1..=4 {
            let next = light_at(file, inside(at + 0.1 * f64::from(step)), event.region)?;
            most = most.max(difference(&last, &next));
            last = next;
        }
        let evidence = format!("the picture there changes by up to {}% in a tenth of a second", percent(most));
        return Ok((if event.expect == "moves" { most >= MOTION } else { most < MOTION }, evidence));
    }
    // Before, and the strongest of three moments after.
    let before = light_at(file, inside(at - 0.12), event.region)?;
    let was = mean_of(&before);
    let (mut darkest, mut brightest, mut changed) = (was, was, 0.0f64);
    for later in [0.12, 0.35, 0.7] {
        let after = light_at(file, inside(at + later), event.region)?;
        darkest = darkest.min(mean_of(&after));
        brightest = brightest.max(mean_of(&after));
        changed = changed.max(difference(&before, &after));
    }
    Ok(match event.expect.as_str() {
        "darker" => (was - darkest >= LIGHT_CHANGE, format!("its light goes from {}% to {}%", percent(was), percent(darkest))),
        "brighter" => (brightest - was >= LIGHT_CHANGE, format!("its light goes from {}% to {}%", percent(was), percent(brightest))),
        _ => (changed >= LIGHT_CHANGE * 0.75, format!("the picture there changes by {}%", percent(changed))),
    })
}

// A sound starts here: clearly louder than just before, and loud enough to hear.
fn sound_starts(file: &str, at: f64) -> Result<(bool, String)> {
    const RATE: u32 = 16_000;
    let from = (at - 0.4).max(0.0);
    let samples = listen::mono_samples(file, RATE, from, Some(at + 0.3))?;
    // The whole sound, and its high part alone: a hiss or a click is heard over music that is louder than it.
    let high: Vec<f32> = samples.windows(3).map(|s| (s[2] - 2.0 * s[1] + s[0]) / 4.0).collect();
    let (was, peak) = rise(&samples, RATE, from, at);
    let (high_was, high_peak) = rise(&high, RATE, from, at);
    let heard = |was: f64, peak: f64, floor: f64| peak > floor && peak - was >= 4.0;
    let evidence = format!("the sound goes from {} to {} dB, its high part from {} to {} dB", js_round(was), js_round(peak), js_round(high_was), js_round(high_peak));
    Ok((heard(was, peak, -50.0) || heard(high_was, high_peak, -55.0), evidence))
}

// The usual level before `at` and the loudest just after it, in dB.
fn rise(samples: &[f32], rate: u32, from: f64, at: f64) -> (f64, f64) {
    let level = |part: &[f32]| 10.0 * (part.iter().map(|s| f64::from(s * s)).sum::<f64>() / part.len().max(1) as f64).max(1e-9).log10();
    let levels: Vec<(f64, f64)> = samples.chunks(rate as usize / 50).enumerate().map(|(n, part)| (from + n as f64 * 0.02, level(part))).collect();
    let mut before: Vec<f64> = levels.iter().filter(|(time, _)| *time < at - 0.06).map(|(_, db)| *db).collect();
    before.sort_by(f64::total_cmp);
    let peak = levels.iter().filter(|(time, _)| *time >= at - 0.06).map(|(_, db)| *db).fold(-90.0, f64::max);
    (before.get(before.len() / 2).copied().unwrap_or(-90.0), peak)
}

// ---------- status, and what is next ----------

/// Where a film is: each shot's picture, the last render and review, and what comes next.
pub fn status(folder: &str, engines: &Engines) -> Result<Answer> {
    let project = Project::open(folder)?;
    let film = &project.film;
    let time = project.timeline();
    let (faults, _) = without_allowed(film, plan_faults(&project, engines));
    let shots: Vec<Value> = film
        .shots
        .iter()
        .zip(&time.slots)
        .map(|(shot, slot)| json!({ "shot": shot.id, "beat": shot.beat, "start": round(slot.start), "seconds": round(slot.length()), "picture": project.picture_state(shot, &time) }))
        .collect();
    let mut out = answer(json!({ "idea": film.idea, "length": round(time.length), "shots": shots, "plan": counts(&faults) }))?;
    if let Some(render) = &project.state.render {
        let whole = render.is_whole();
        out.insert("render".into(), json!({ "file": render.file, "draft": render.draft, "current": whole && render.plan == project.plan_key(), "reviewed": whole && render.review.is_some(), "at": render.at }));
    }
    if !project.state.reviews.is_empty() {
        out.insert("reviews".into(), json!(project.state.reviews));
    }
    out.insert("engines".into(), engine_list(engines));
    out.insert("next".into(), json!(next_step(&project, engines)));
    Ok(out)
}

fn engine_list(engines: &Engines) -> Value {
    let mut list = Answer::new();
    for (name, can) in [("picture", engines.can_picture), ("video", engines.can_video), ("talk", engines.can_talk), ("voice", engines.can_voice), ("sound", engines.can_sound), ("music", engines.can_music)] {
        let can = can();
        let about = if installed(&can) {
            json!({ "installed": true, "engine": can["engine"], "secondsPerItem": if can["secondsPerItem"].is_number() { can["secondsPerItem"].clone() } else { json!("not measured yet") } })
        } else {
            json!({ "installed": false, "install": can["install"] })
        };
        list.insert(name.into(), about);
    }
    json!(list)
}

// How far a shot's still or clip is.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Stage {
    Missing, // nothing, or only takes of an older plan
    Choose,  // a take is waiting to be approved
    Ready,
}

impl Project {
    fn recipe(&self, shot: &Shot, clip: bool, time: &Timeline) -> String {
        if clip { self.clip_recipe(shot, time) } else { self.still_recipe(shot) }
    }

    fn stage(&self, shot: &Shot, clip: bool, time: &Timeline) -> Stage {
        let recipe = self.recipe(shot, clip, time);
        // A 3D scene leaves nothing to choose: shoot approves the render of the scene as it is.
        let exact = matches!(shot.source(), Source::Scene3d(_));
        if self.take(&shot.id, clip).is_some_and(|t| t.recipe == recipe || t.recipe == "given") {
            Stage::Ready
        } else if exact || self.fresh(&shot.id, clip, &recipe).is_empty() {
            Stage::Missing
        } else {
            Stage::Choose
        }
    }

    // A shot whose approved clip is the agent's own needs no still.
    fn own_clip(&self, shot: &Shot) -> bool {
        self.take(&shot.id, true).is_some_and(|t| t.recipe == "given")
    }

    fn picture_state(&self, shot: &Shot, time: &Timeline) -> String {
        let name = match shot.source() {
            Source::Footage(file) | Source::Image(file) | Source::Canvas(file) | Source::Html(file) => {
                return if Path::new(&self.path(&file)).is_file() { file } else { format!("{file} (not there)") };
            }
            Source::Color(color) => return format!("color {color}"),
            Source::Continue(other) => format!("carries on from {other}"),
            Source::Scene3d(script) => script,
            Source::Generated => String::new(),
        };
        let mut parts: Vec<String> = Some(name).filter(|n| !n.is_empty()).into_iter().collect();
        let has_still = shot.source() == Source::Generated;
        for (clip, kind) in [(false, "still"), (true, "clip")] {
            if (!clip && !has_still) || (clip && !shot.wants_clip() && !matches!(shot.source(), Source::Scene3d(_))) {
                continue;
            }
            let stage = self.stage(shot, clip, time);
            let recipe = self.recipe(shot, clip, time);
            let take = if stage == Stage::Choose { self.fresh(&shot.id, clip, &recipe).last().copied() } else { self.shown(&shot.id, clip).map(|(take, _)| take) };
            let shown = take.map(|take| format!("{kind}-{}", take.take));
            parts.push(match (stage, shown) {
                (Stage::Ready, Some(take)) => format!("{take} approved"),
                (Stage::Choose, Some(take)) => format!("{take} to choose"),
                (Stage::Missing, Some(take)) => format!("{take} out of date"),
                _ => format!("no {kind}"),
            });
        }
        parts.join(", ")
    }
}

// The one thing to do now. It is worked out from the folder alone, so an agent that lost its context goes on from here.
fn next_step(project: &Project, engines: &Engines) -> String {
    let film = &project.film;
    let folder = quoted(&project.folder);
    let command = |rest: &str| format!("{CLI} film {rest}");
    let names = |shots: &[&Shot]| shots.iter().map(|s| s.id.as_str()).collect::<Vec<_>>().join(" ");

    let time = project.timeline();

    // 1. The plan.
    let mut wrong: Vec<String> = plan_faults(project, engines).into_iter().filter(|f| f.level == "P0" && f.code != "engine-missing").map(|f| f.code).collect();
    if !wrong.is_empty() {
        wrong.sort();
        wrong.dedup();
        return format!("fix {} in {}, then: {}", wrong.join(", "), file_in(&project.folder, "film.json"), command(&format!("check {folder}")));
    }
    // 2. The stills: choose what is there, then make what is missing.
    let at_stage = |clip: bool, stage: Stage, of: &dyn Fn(&Shot) -> bool| -> Vec<&Shot> { film.shots.iter().filter(|s| of(s) && project.stage(s, clip, &time) == stage).collect() };
    // The take to look at first: the newest made from the shot as it is now, never an older one.
    let newest = |shot: &Shot, clip: bool| project.fresh(&shot.id, clip, &project.recipe(shot, clip, &time)).last().map_or(1, |take| take.take);
    let needs_still = |s: &Shot| s.source() == Source::Generated && !project.own_clip(s);
    let choose = at_stage(false, Stage::Choose, &needs_still);
    if let Some(first) = choose.first() {
        return format!("look at the takes of {} (review/takes/, stills/), then for each: {}", names(&choose), command(&format!("pick {folder} {} still-{} --why \"...\"", first.id, newest(first, false))));
    }
    let bare = at_stage(false, Stage::Missing, &needs_still);
    let can = (engines.can_picture)();
    if !bare.is_empty() && installed(&can) {
        return command(&format!("stills {folder}"));
    }
    let blender = three_d::find_blender().is_ok();
    let scenes: Vec<&Shot> = film.shots.iter().filter(|s| matches!(s.source(), Source::Scene3d(_)) && project.stage(s, true, &time) == Stage::Missing).collect();
    if !scenes.is_empty() && blender {
        return command(&format!("shoot {folder} {}", names(&scenes)));
    }
    // 3. A rough cut from the stills, looked at, before any clip: it tests the story for little.
    let state = &project.state;
    let current = state.render.as_ref().filter(|r| r.is_whole() && r.plan == project.plan_key());
    if current.is_some_and(|r| r.review.is_none()) {
        return command(&format!("review {folder}"));
    }
    if state.reviews.is_empty() {
        return command(&format!("render {folder} --draft"));
    }
    if !bare.is_empty() {
        let install = can["install"].as_str().map(|install| format!(", or {install}")).unwrap_or_default();
        return format!("give {} a picture: `canvas`, `image`, `video` or `scene3d` in film.json, or {}{install}. Then: {}", names(&bare), command(&format!("pick {folder} {} <your file> --why \"...\"", bare[0].id)), command(&format!("render {folder} --draft")));
    }
    let last = state.reviews.last().cloned().unwrap_or_default();
    let findings = file_in(&project.folder, &format!("{}/findings.json", last.folder));
    if last.p0 > 0 && last.draft {
        return match current {
            Some(_) => format!("fix the {} P0 in {findings}, then: {}", last.p0, command(&format!("render {folder} --draft"))),
            None => command(&format!("render {folder} --draft")),
        };
    }
    // 4. The clips, each with the engine it needs, when what it starts from is approved.
    let choose = at_stage(true, Stage::Choose, &Shot::wants_clip);
    if let Some(first) = choose.first() {
        return format!("look at the strips of {} in review/takes/, then for each: {}", names(&choose), command(&format!("pick {folder} {} clip-{} --why \"...\"", first.id, newest(first, true))));
    }
    let (films, talks) = (installed(&(engines.can_video)()), installed(&(engines.can_talk)()));
    let can_shoot = |s: &Shot| s.wants_clip() && (if s.talks() { talks } else { films }) && project.clip_start(s, &time).is_some();
    if !at_stage(true, Stage::Missing, &can_shoot).is_empty() {
        return command(&format!("shoot {folder}"));
    }
    // 5. The film, and at most two rounds of repairs.
    if current.is_none_or(|r| r.draft) {
        return command(&format!("render {folder}"));
    }
    let rounds = state.reviews.iter().filter(|r| !r.draft).count();
    let file = current.map(|r| r.file.as_str()).unwrap_or("film.mp4");
    match (last.p0, last.p1, rounds < FINAL_ROUNDS) {
        (0, 0, _) => format!("answer the review's questions; if nothing needs a fix, deliver {file}"),
        (0, p1, true) => format!("deliver {file}, or first fix the {p1} P1 in {findings} that have a clear fix, then: {}", command(&format!("render {folder}"))),
        (0, p1, false) => format!("deliver {file}, and say which of the {p1} P1 in {findings} are still open"),
        (p0, _, true) => format!("fix the {p0} P0 in {findings}, then: {}", command(&format!("render {folder}"))),
        (p0, _, false) => format!("{p0} P0 are open after {rounds} rounds (tell the user what is still wrong if you deliver it): change what those shots show, see {findings}, then: {}", command(&format!("render {folder}"))),
    }
}

// ---------- new ----------

// The jobs of each kind of film: (beat, the part of the film it gets, about how long its shots are). Structure only:
// what is seen, the look and the words are the agent's.
fn layout(kind: &str) -> &'static [(&'static str, f64, f64)] {
    match kind {
        "story" => &[("hook", 0.09, 2.6), ("setup", 0.23, 3.2), ("work", 0.23, 2.6), ("turn", 0.10, 2.8), ("payoff", 0.35, 3.8)],
        "explainer" => &[("hook", 0.08, 3.0), ("setup", 0.14, 3.6), ("work", 0.40, 3.4), ("payoff", 0.24, 4.0), ("ask", 0.14, 4.0)],
        "social" => &[("hook", 0.12, 1.6), ("work", 0.50, 1.7), ("payoff", 0.38, 2.6)],
        "product" => &[("hook", 0.10, 2.0), ("setup", 0.16, 2.6), ("work", 0.26, 1.9), ("turn", 0.11, 2.2), ("payoff", 0.21, 3.2), ("ask", 0.16, 3.2)],
        "music-video" => &[("hook", 0.08, 1.4), ("setup", 0.16, 1.9), ("work", 0.32, 1.3), ("turn", 0.08, 2.4), ("payoff", 0.36, 1.5)],
        "footage" => &[("hook", 0.10, 2.4), ("setup", 0.20, 3.4), ("work", 0.33, 2.6), ("payoff", 0.37, 3.4)],
        _ => &[("hook", 0.09, 1.6), ("setup", 0.18, 3.0), ("work", 0.24, 1.6), ("turn", 0.12, 2.2), ("payoff", 0.21, 3.4), ("ask", 0.16, 3.0)],
    }
}

// How long the shots of one beat are: they add up to `total`, near `about` each, and no two neighbours are the same.
fn shot_lengths(total: f64, about: f64) -> Vec<f64> {
    let count = (total / about).round().max(1.0) as usize;
    let weights: Vec<f64> = (0..count).map(|n| [0.8, 1.25, 0.95, 1.4, 0.7][n % 5]).collect();
    let sum: f64 = weights.iter().sum();
    let mut lengths: Vec<f64> = weights.iter().map(|w| round_to(total * w / sum, 1).max(0.4)).collect();
    let rest: f64 = total - lengths.iter().sum::<f64>();
    if let Some(longest) = lengths.iter_mut().max_by(|a, b| a.total_cmp(b)) {
        *longest = round_to(*longest + rest, 1).max(0.4);
    }
    lengths
}

// The kind of film a request names. None: it does not say.
fn kind_in(request: &str) -> Option<&'static str> {
    let words: Vec<String> = request.to_lowercase().split(|c: char| !c.is_alphanumeric()).map(str::to_string).collect();
    let text = words.join(" ");
    let has = |list: &[&str]| list.iter().any(|w| if w.contains(' ') { text.contains(w) } else { words.iter().any(|word| word == w) });
    let kinds: [(&[&str], &str); 7] = [
        (&["music video", "lyric video"], "music-video"),
        (&["ad", "advert", "advertisement", "commercial", "spot"], "ad"),
        (&["explainer", "explain", "explains", "tutorial", "how to", "lesson"], "explainer"),
        (&["tiktok", "reel", "reels", "shorts", "social", "instagram"], "social"),
        (&["product", "launch", "demo"], "product"),
        (&["footage", "clips", "recordings", "vlog", "highlights"], "footage"),
        (&["story", "short film", "trailer", "scene"], "story"),
    ];
    kinds.into_iter().find(|(list, _)| has(list)).map(|(_, kind)| kind)
}

/// Start a film: its folder, and a film.json with the request, the shots' jobs and their lengths. What is seen, the look
/// and the words are left empty: they are the agent's to write.
pub fn new_film(folder: &str, request: &str, kind: Option<&str>, shape: Option<&str>, length: Option<f64>, engines: &Engines) -> Result<Answer> {
    if folder.is_empty() || request.trim().is_empty() {
        bail!("Give a folder and what the user asked for: {CLI} film new bakery --idea \"Make an ad for my bakery that opens at 5am\"");
    }
    let named = kind.or_else(|| kind_in(request));
    let kind = named.unwrap_or("story");
    if !KINDS.contains(&kind) {
        let near = closest(kind, KINDS).map(|near| format!(" Did you mean \"{near}\"?")).unwrap_or_default();
        bail!("Unknown kind \"{kind}\".{near} Kinds: {}", KINDS.join(", "));
    }
    let shape = shape.unwrap_or(if kind == "social" { "9:16" } else { "16:9" });
    if frame_size(&Film { shape: shape.into(), ..Default::default() }).is_none() {
        bail!("Unknown shape \"{shape}\". Use {} or a size like 1920x1080.", SHAPES.iter().map(|s| s.0).collect::<Vec<_>>().join(", "));
    }
    let length = length.unwrap_or(match kind {
        "ad" | "product" => 20.0,
        "social" => 15.0,
        "explainer" => 45.0,
        _ => 30.0,
    });
    if !(3.0..=600.0).contains(&length) {
        bail!("--length is 3 to 600 seconds.");
    }
    let file = file_in(folder, "film.json");
    let mut shots = Vec::new();
    let mut before = 0.0;
    for (beat, part, about) in layout(kind) {
        let lengths = shot_lengths(length * part, *about);
        for (n, seconds) in lengths.iter().enumerate() {
            let id = if lengths.len() == 1 { beat.to_string() } else { format!("{beat}-{}", n + 1) };
            // Neighbours never have the same length, also across beats.
            let seconds = if (seconds - before).abs() < 0.05 { round_to(seconds + 0.1, 1) } else { *seconds };
            before = seconds;
            shots.push(if kind == "footage" {
                json!({ "id": id, "beat": beat, "see": "", "video": "", "from": 0, "duration": seconds })
            } else {
                json!({ "id": id, "beat": beat, "see": "", "place": "", "size": "", "angle": "", "move": "", "action": "", "duration": seconds })
            });
        }
    }
    let film = json!({
        "request": request.trim(),
        "idea": request.trim(),
        "assumed": if named.is_none() { json!([format!("The request does not say what kind of film it is: a {kind}")]) } else { json!([]) },
        "kind": kind,
        "shape": shape,
        "length": length,
        "look": { "medium": "", "light": "", "lens": "", "palette": { "ground": "", "light": "", "ink": "" }, "avoid": "" },
        "type": {},
        "cast": {},
        "places": {},
        "sound": { "ambience": {} },
        "shots": shots,
    });
    for sub in ["refs", "stills", "clips", "sound", "review"] {
        fs::create_dir_all(file_in(folder, sub)).with_context(|| format!("Could not make {folder}"))?;
    }
    // Only a new file: of two at the same time, one makes it.
    match fs::File::create_new(&file) {
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => bail!("There is a film in {folder} already. Go on with it: {CLI} film status {}", quoted(folder)),
        made => std::io::Write::write_all(&mut made.with_context(|| format!("Could not write {file}"))?, json_text(&film).as_bytes()).with_context(|| format!("Could not write {file}"))?,
    }
    answer(json!({
        "folder": folder, "film": file, "kind": kind, "shape": shape, "length": length, "shots": shots.len(), "engines": engine_list(engines),
        "write": "idea (one sentence with a because or a so), look, places, and for every shot `see`: what a stranger could say after one look. The shots given are only a rhythm: rename, cut and add.",
        "next": format!("write {file} ({CLI} guide {kind}), then: {CLI} film check {}", quoted(folder)),
    }))
}

// ---------- install film ----------

/// `joedit install film`: everything a film needs on this computer, one after another. What cannot be installed here is
/// said, and the rest goes on.
pub fn install_film(engines: &Engines) -> Result<Answer> {
    let mut names: Vec<String> = ["kokoro", "depth", "read", "whisper", "vision", "instruments"].map(String::from).to_vec();
    for can in [engines.can_picture, engines.can_video, engines.can_talk, engines.can_voice, engines.can_sound, engines.can_music] {
        // Each engine says its own install command: "joedit install videogen --extra 14b".
        if let Some(name) = can()["install"].as_str().and_then(|install| install.split(" install ").nth(1)).map(str::to_string)
            && !names.contains(&name)
        {
            names.push(name);
        }
    }
    let (mut added, mut failed) = (Vec::new(), Vec::new());
    for name in &names {
        job_progress(&format!("install film: {name}"));
        let (name, extra) = name.split_once(" --extra ").unwrap_or((name, ""));
        match install(name, extra, false) {
            Ok(_) => added.push(name.to_string()),
            Err(error) => failed.push(json!({ "name": name, "why": first_line(&error) })),
        }
    }
    let mut out = answer(json!({ "installed": added, "engines": engine_list(engines) }))?;
    if !failed.is_empty() {
        out.insert("notInstalled".into(), json!(failed));
        out.insert("without".into(), json!("Film works without them: each command says what it does instead."));
    }
    out.insert("next".into(), json!(format!("{CLI} film new <folder> --idea \"...\"")));
    Ok(out)
}

// ---------- Commands ----------

pub fn commands() -> Commands {
    Commands::from([
        (
            "new",
            Command::new("new <folder> --idea \"what the user asked for\" [--kind ad|story|explainer|social|product|music-video|footage] [--shape 16:9|9:16|1:1] [--length 20]  → film.json with the shots' jobs and lengths, for you to write", |a| {
                new_film(a.arg(0), a.flag("idea").unwrap_or(""), a.flag("kind"), a.flag("shape"), a.number("length")?, &Engines::here())
            }),
        ),
        ("check", Command::new("check <folder>  → faults in the plan, before anything slow runs", |a| check(a.arg(0), &Engines::here()))),
        (
            "stills",
            Command::new("stills <folder> [shot...] [--takes 2]  → the stills that are missing or out of date, and the storyboard", |a| {
                stills(a.arg(0), a.positional.get(1..).unwrap_or_default(), a.number("takes")?.unwrap_or(2.0) as u32, &Engines::here())
            }),
        ),
        (
            "shoot",
            Command::new("shoot <folder> [shot...] [--takes 1]  → the clips that are missing or out of date, from approved stills", |a| {
                shoot(a.arg(0), a.positional.get(1..).unwrap_or_default(), a.number("takes")?.unwrap_or(1.0) as u32, &Engines::here())
            }),
        ),
        (
            "pick",
            Command::new("pick <folder> <shot> <still-1|clip-1|your file> --why \"...\"  → approves a take, or uses a picture or clip of your own", |a| {
                pick(a.arg(0), a.arg(1), a.arg(2), a.flag("why").unwrap_or(""), &Engines::here())
            }),
        ),
        ("render", Command::new("render <folder> [film.mp4] [--draft]  → the film as it stands: clips, else stills with a camera move, else storyboard cards", |a| render(a.arg(0), a.arg(1), a.is_true("draft"), &Engines::here()))),
        ("review", Command::new("review <folder>  → pictures of the last render to look at, measured faults, questions to answer", |a| review(a.arg(0), &Engines::here()))),
        ("status", Command::new("status <folder>  → what is done, what is out of date, what comes next", |a| status(a.arg(0), &Engines::here()))),
    ])
}
