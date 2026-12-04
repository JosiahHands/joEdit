//! 3D: renders Python scene scripts with headless Blender (packs/blender/run.py and packs/blender/kit.py),
//! plus a 3D title and a turntable of a model. Not a uv pack: it uses the Blender installed on this computer.
//! (The file is 3d.rs; its module is `three_d`, as a name cannot start with a digit.)
//!
//! SKELETON: every `todo!()` is to be filled in from areas/3d.ts. Signatures are what the other areas use.
//! Done already (doctor and the tests need them): windows_blenders, find_blender.

use crate::core::shared::*;
use std::path::Path;

/// The Windows installer puts Blender in a folder per version ("Blender 4.5", "Blender 5.0"): newest first.
/// `root` is a parameter so tests can point it at a made-up folder; the usual one is `default_blender_root()`.
pub fn windows_blenders(root: &str) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(root) else { return Vec::new() };
    let version = |name: &str| -> Vec<u64> {
        let digits: String = name.chars().skip_while(|c| !c.is_ascii_digit()).take_while(|c| c.is_ascii_digit() || *c == '.').collect();
        let digits = if digits.is_empty() { "0".to_string() } else { digits };
        digits.split('.').map(|part| part.parse().unwrap_or(0)).collect()
    };
    let mut names: Vec<String> = entries.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|name| name.starts_with("Blender")).collect();
    // Newer first: compare the version numbers part by part (a missing part counts as 0).
    names.sort_by(|a, b| {
        let (mut x, mut y) = (version(a), version(b));
        let length = x.len().max(y.len());
        x.resize(length, 0);
        y.resize(length, 0);
        y.cmp(&x)
    });
    names.into_iter().map(|name| Path::new(root).join(name).join("blender.exe")).filter(|file| file.exists()).map(path_string).collect()
}

/// Where the Windows installer puts Blender: %ProgramFiles%\Blender Foundation.
pub fn default_blender_root() -> String {
    let program_files = std::env::var("ProgramFiles").unwrap_or_else(|_| "C:\\Program Files".to_string());
    path_string(Path::new(&program_files).join("Blender Foundation"))
}

/// Blender: $JOEDIT_BLENDER, the usual app folders (macOS, Windows), or the PATH.
pub fn find_blender() -> Result<String> {
    let mut places = vec![std::env::var("JOEDIT_BLENDER").unwrap_or_default(), "/Applications/Blender.app/Contents/MacOS/Blender".to_string()];
    if cfg!(windows) {
        places.extend(windows_blenders(&default_blender_root()));
    }
    if let Some(found) = places.into_iter().find(|place| !place.is_empty() && Path::new(place).exists()) {
        return Ok(found);
    }
    if has_program("blender") {
        return Ok("blender".to_string());
    }
    let fix = if cfg!(target_os = "macos") {
        "brew install --cask blender"
    } else if cfg!(windows) {
        "winget install BlenderFoundation.Blender"
    } else {
        "install Blender from https://www.blender.org/download/"
    };
    bail!("3D needs Blender. Install it: {fix}")
}

/// Blender's render engines.
pub const ENGINES: &[&str] = &["eevee", "cycles"];

/// How a scene is rendered. Defaults: 1920x1080, 30 fps, eevee.
#[derive(Debug, Clone, Default)]
pub struct RenderOptions {
    pub duration: Option<f64>, // seconds of animation (video outputs)
    pub frame: Option<f64>,    // which frame to render for a picture output (starts at 1)
    pub fps: Option<f64>,
    pub width: Option<f64>,
    pub height: Option<f64>,
    pub engine: Option<String>, // eevee: fast, good-looking; cycles: slower, true light (reflections, glass, soft shadows)
    pub samples: Option<f64>,   // quality: more = cleaner and slower
    pub draft: bool,            // half size and few samples, for quick checks
    pub transparent: bool,      // see-through background (.png, .mov or .webm)
}

/// Render a Python scene script (it uses packs/blender/kit.py) to a picture or video. Answers what was rendered.
pub fn render(script: &str, output: &str, options: &RenderOptions) -> Result<Answer> {
    let _ = (script, output, options);
    todo!("3d::render")
}

/// A model (.glb, .obj, .fbx, .stl) turning on a stand. background default "#15151A", turns default 1.
pub fn turntable(model: &str, output: &str, options: &RenderOptions, background: Option<&str>, turns: f64) -> Result<Answer> {
    let _ = (model, output, options, background, turns);
    todo!("3d::turntable")
}

/// The 3D title's own options (colors and font default to the brand's).
#[derive(Debug, Clone, Default)]
pub struct TitleOptions {
    pub text: String,
    pub subtitle: Option<String>,
    pub color: Option<String>,
    pub background: Option<String>,
    pub font: Option<String>,
    pub brand: Option<String>, // a brand.json file
}

/// An extruded 3D title that swings into place under studio light, with a slow camera push.
pub fn title(output: &str, options: &RenderOptions, title: &TitleOptions) -> Result<Answer> {
    let _ = (output, options, title);
    todo!("3d::title")
}

// ---------- Commands ----------

// The render flags, with this command's default duration.
fn render_flags(a: &Args, duration: f64) -> Result<RenderOptions> {
    Ok(RenderOptions {
        duration: Some(optional_number_flag(a, "duration", duration)?),
        frame: Some(optional_number_flag(a, "frame", 1.0)?),
        fps: Some(optional_number_flag(a, "fps", 30.0)?),
        width: Some(optional_number_flag(a, "width", 1920.0)?),
        height: Some(optional_number_flag(a, "height", 1080.0)?),
        engine: Some(a.flag("engine").unwrap_or("eevee").to_string()),
        samples: a.number("samples")?,
        draft: a.is_true("draft"),
        transparent: a.is_true("transparent"),
    })
}

const RENDER_FLAGS: &str = "[--width 1920] [--height 1080] [--fps 30] [--engine eevee|cycles] [--samples N] [--draft] [--transparent]";

pub fn commands() -> Commands {
    Commands::from([
        (
            "render",
            Command::new(format!("render <scene.py> <output.mp4|.mov|.webm|.png> [--duration 4] [--frame 1] {RENDER_FLAGS}  (needs Blender)"), |a| {
                let (input, output) = in_out(a)?;
                render(&input, &output, &render_flags(a, 4.0)?)
            }),
        ),
        (
            "turntable",
            Command::new(format!("turntable <model.glb|.obj|.fbx|.stl> <output.mp4> [--duration 6] [--turns 1] [--background \"#15151A\"] {RENDER_FLAGS}"), |a| {
                let (input, output) = in_out(a)?;
                turntable(&input, &output, &render_flags(a, 6.0)?, a.flag("background"), optional_number_flag(a, "turns", 1.0)?)
            }),
        ),
        (
            "title",
            Command::new(
                format!(
                    "title <output.mp4|.png> --text \"TITLE\" [--subtitle \"...\"] [--color \"#7C5CFF\"] [--background \"#0B0B0F\"] [--font BebasNeue] [--brand brand.json] [--duration 4] [--frame 60] {RENDER_FLAGS}"
                ),
                |a| {
                    if a.arg(0).is_empty() {
                        bail!("Missing output path.");
                    }
                    let mut options = render_flags(a, 4.0)?;
                    options.frame = Some(optional_number_flag(a, "frame", 60.0)?);
                    let words = TitleOptions {
                        text: a.flag("text").unwrap_or("").to_string(),
                        subtitle: a.flag_string("subtitle"),
                        color: a.flag_string("color"),
                        background: a.flag_string("background"),
                        font: a.flag_string("font"),
                        brand: a.flag_string("brand"),
                    };
                    title(a.arg(0), &options, &words)
                },
            ),
        ),
    ])
}
