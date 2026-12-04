//! fx: GLSL on the GPU through raylib (loaded from libs/raylib with libloading, in a hidden window):
//! 41 effects, particles, the agent's own .glsl, .cube LUTs, gl-transitions (libs/gl-transitions) plus joEdit's
//! own transitions, a gallery and a live preview. OpenGL is used from one thread (the GPU context lives there).
//!
//! SKELETON: every `todo!()` is to be filled in from areas/fx.ts. Signatures are what the other areas use.
//! Done already: raylib_file (doctor uses it), parse_set.
//! (TypeScript's driverFunction was koffi glue for Windows' wglGetProcAddress; with libloading it is an internal detail.)

use crate::core::shared::*;
use std::path::PathBuf;

/// The raylib 6.2 library file for a system (Node-style names: platform darwin | win32 | linux, arch arm64 | x64).
/// libs/raylib has macOS (Intel and Apple), Windows x64 and Linux x64/arm64. This system: raylib_file(platform(), arch()).
pub fn raylib_file(platform: &str, arch: &str) -> PathBuf {
    let name = match (platform, arch) {
        ("darwin", _) => "libraylib.dylib",
        ("win32", _) => "raylib.dll",
        (_, "arm64") => "libraylib-arm64.so",
        _ => "libraylib.so",
    };
    LIBS.join("raylib").join(name)
}

/// A setting value: a number, or numbers (a vec2/vec3/vec4, or a color "#FF8800" as 3 numbers).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum UniformValue {
    Number(f64),
    List(Vec<f64>),
}

/// Shader uniforms by name.
pub type Uniforms = IndexMap<String, UniformValue>;

/// "strength=1.5, bloom.radius=20, dark=#102030" → { strength: "1.5", "bloom.radius": "20", dark: "#102030" }
pub fn parse_set(text: &str) -> Result<IndexMap<String, String>> {
    let mut set = IndexMap::new();
    for part in text.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let mut pieces = part.split('=');
        let (key, value) = (pieces.next().unwrap_or(""), pieces.next());
        let Some(value) = value.filter(|_| !key.is_empty()) else {
            bail!("--set takes name=value pairs, like --set \"strength=1.5,radius=20\". Got \"{part}\".");
        };
        set.insert(key.trim().to_string(), value.trim().to_string());
    }
    Ok(set)
}

/// Every built-in effect name (plus "lut").
pub fn effect_names() -> Vec<String> {
    todo!("fx::effect_names")
}

/// One prepared effect: a compiled shader and its pictures (on the GPU).
/// The fx port adds the compiled shader, whether it mixes by amount, and its textures.
#[non_exhaustive]
pub struct Step {
    pub name: String,
}

/// Turn effect names (or .glsl files) and --set values into ready shaders, in order. lut: a .cube file.
pub fn prepare_effects(names: &[String], set: &IndexMap<String, String>, lut: Option<&str>) -> Result<Vec<Step>> {
    let _ = (names, set, lut);
    todo!("fx::prepare_effects")
}

/// The moment a frame is at: time in seconds, progress 0..1 through the clip, amount 0..1 (default 1).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Moment {
    pub time: f64,
    pub progress: f64,
    pub amount: Option<f64>,
}

/// Run effects on one frame of RGBA pixels and return the new pixels (movies use this for every frame).
pub fn effect_frame(pixels: Vec<u8>, width: u32, height: u32, steps: &[Step], moment: Moment) -> Result<Vec<u8>> {
    let _ = (pixels, width, height, steps, moment);
    todo!("fx::effect_frame")
}

/// RGBA pixels of a picture handed to a shader.
#[derive(Debug, Clone, Copy)]
pub struct Pixels<'a> {
    pub pixels: &'a [u8],
    pub width: u32,
    pub height: u32,
}

/// Draw any complete fragment shader (GLSL 330 writing `finalColor`) into a width x height picture.
/// uniforms: numbers by name. pictures: RGBA pictures by sampler name. `resolution` is set for it.
pub fn shader_frame(source: &str, width: u32, height: u32, uniforms: &Uniforms, pictures: &[(&str, Pixels)]) -> Result<Vec<u8>> {
    let _ = (source, width, height, uniforms, pictures);
    todo!("fx::shader_frame")
}

/// A transition setting: its GLSL type and default value.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Setting {
    #[serde(rename = "type")]
    pub kind: String,
    pub value: Value,
}

/// A transition: GLSL defining `vec4 transition(vec2 p)`, and its settings.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Transition {
    pub glsl: String,
    pub settings: IndexMap<String, Setting>,
}

/// Every transition by name (gl-transitions in kebab-case, plus joEdit's own).
pub fn all_transitions() -> &'static IndexMap<String, Transition> {
    todo!("fx::all_transitions")
}

/// A transition compiled with its settings, ready to draw (the fx port adds the compiled shader).
#[non_exhaustive]
pub struct TransitionShader {}

/// Turn a transition name and --set values into a ready shader.
pub fn prepare_transition(name: &str, set: &IndexMap<String, String>) -> Result<TransitionShader> {
    let _ = (name, set);
    todo!("fx::prepare_transition")
}

/// One frame of a transition: progress 0 = all `from`, 1 = all `to` (eased).
pub fn transition_frame(shader: &TransitionShader, from: &[u8], to: &[u8], width: u32, height: u32, progress: f64) -> Result<Vec<u8>> {
    let _ = (shader, from, to, width, height, progress);
    todo!("fx::transition_frame")
}

/// The size and frame rate clips are read at.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ClipSize {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
}

/// The frames of a transition: the end of `first` (from `head` seconds on) blending into the start of `second`,
/// over `duration` seconds. Pictures count as stills.
pub fn transition_frames<'a>(
    shader: &'a TransitionShader,
    first: &str,
    second: &str,
    size: ClipSize,
    head: f64,
    duration: f64,
) -> Result<Box<dyn Iterator<Item = Result<Vec<u8>>> + 'a>> {
    let _ = (shader, first, second, size, head, duration);
    todo!("fx::transition_frames")
}

/// Options for `apply`. Defaults: amount 1, duration 5 (a picture in + a video out makes a clip that long).
#[derive(Debug, Clone, Default)]
pub struct ApplyOptions {
    pub effects: Vec<String>,
    pub set: Option<String>,
    pub amount: Option<f64>,
    pub lut: Option<String>,
    pub duration: Option<f64>,
}

/// Apply effects to a picture or video (the sound of a video is kept). Answers { effects, frames? }.
pub fn apply(input: &str, output: &str, options: &ApplyOptions) -> Result<Answer> {
    let _ = (input, output, options);
    todo!("fx::apply")
}

/// A transition between two clips (or pictures). Answers { transition, duration, length }.
pub fn transition(first: &str, second: &str, output: &str, name: &str, duration: f64, set: Option<&str>) -> Result<Answer> {
    let _ = (first, second, output, name, duration, set);
    todo!("fx::transition")
}

/// Every effect or transition in one picture. kind: "effects" | "transitions". Answers { kind, count }.
pub fn gallery(output: &str, kind: Option<&str>, input: Option<&str>) -> Result<Answer> {
    let _ = (output, kind, input);
    todo!("fx::gallery")
}

/// Options for `preview`.
#[derive(Debug, Clone, Default)]
pub struct PreviewOptions {
    pub effects: Vec<String>,
    pub set: Option<String>,
    pub amount: Option<f64>,
    pub lut: Option<String>,
    pub seconds: Option<f64>,
}

/// A live window for a person to watch (Esc closes). Answers { shown, seconds }.
pub fn preview(input: &str, options: &PreviewOptions) -> Result<Answer> {
    let _ = (input, options);
    todo!("fx::preview")
}

/// Every effect, particle and transition, with its settings.
pub fn list() -> Result<Answer> {
    todo!("fx::list")
}

// ---------- Commands ----------

// "bloom, grain" → ["bloom", "grain"].
fn effect_list(text: Option<&str>) -> Vec<String> {
    text.map(|t| t.split(',').map(str::trim).filter(|e| !e.is_empty()).map(str::to_string).collect()).unwrap_or_default()
}

pub fn commands() -> Commands {
    Commands::from([
        ("list", Command::new("list  (every effect, particle and transition, with its settings)", |_| list())),
        (
            "apply",
            Command::new(
                r#"apply <picture|video> <output> --effect bloom,grain|my.glsl [--set "strength=1.5,bloom.radius=20"] [--amount 1] [--lut look.cube] [--duration 5]  (picture in + video out: a clip of --duration s)"#,
                |a| {
                    let options = ApplyOptions {
                        effects: effect_list(Some(&string_flag(a, "effect")?)),
                        set: a.flag_string("set"),
                        amount: Some(optional_number_flag(a, "amount", 1.0)?),
                        lut: a.flag_string("lut"),
                        duration: Some(optional_number_flag(a, "duration", 5.0)?),
                    };
                    apply(&require_file(a.arg(0))?, a.arg(1), &options)
                },
            ),
        ),
        (
            "transition",
            Command::new(r#"transition <first> <second> <output> --name fade|cross-zoom|whip-left|... [--duration 1] [--set "k=v"]  (pictures count as stills)"#, |a| {
                if a.arg(2).is_empty() {
                    bail!("Give two clips and an output: transition a.mp4 b.mp4 out.mp4 --name fade");
                }
                transition(a.arg(0), a.arg(1), a.arg(2), &string_flag(a, "name")?, optional_number_flag(a, "duration", 1.0)?, a.flag("set"))
            }),
        ),
        (
            "gallery",
            Command::new("gallery <output.png> [--kind effects|transitions] [--input picture|video]  (every effect or transition in one picture)", |a| {
                gallery(a.arg(0), a.flag("kind"), a.flag("input"))
            }),
        ),
        (
            "preview",
            Command::new(r#"preview <picture|video> [--effect crt] [--set "k=v"] [--amount 1] [--lut look.cube] [--seconds N]  (live window for a person to watch; Esc closes)"#, |a| {
                let options = PreviewOptions {
                    effects: effect_list(a.flag("effect")),
                    set: a.flag_string("set"),
                    amount: Some(optional_number_flag(a, "amount", 1.0)?),
                    lut: a.flag_string("lut"),
                    seconds: a.number("seconds")?,
                };
                preview(&require_file(a.arg(0))?, &options)
            }),
        ),
    ])
}
