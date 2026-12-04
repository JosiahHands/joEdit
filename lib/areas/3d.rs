//! 3D: renders Python scene scripts with headless Blender (packs/blender/run.py and packs/blender/kit.py),
//! plus a 3D title and a turntable of a model. Not a uv pack: it uses the Blender installed on this computer.
//! (The file is 3d.rs; its module is `three_d`, as a name cannot start with a digit.)
//! A scene script uses joEdit's kit (packs/blender/kit.py): shapes, 3D text, models, materials, lights, cameras, keyframes.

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

// Outputs that are one picture; anything else is a video.
const PICTURE: &[&str] = &["png", "jpg", "jpeg", "webp"];

/// Render a Python scene script (it uses packs/blender/kit.py) to a picture or video. Answers what was rendered.
/// A .png/.jpg/.webp output is one picture (frame `frame`); anything else is a video.
pub fn render(script: &str, output: &str, options: &RenderOptions) -> Result<Answer> {
    require_file(script)?;
    let engine = options.engine.as_deref().unwrap_or("eevee");
    if !ENGINES.contains(&engine) {
        bail!("Unknown engine \"{engine}\". Engines: {}", ENGINES.join(", "));
    }
    let draft = options.draft;
    let fps = options.fps.unwrap_or(30.0);
    let still = has_extension(output, PICTURE);
    // FRAMES is always the whole animation, so a still of frame N shows the scene as it is at N
    // (keyframes set at FRAMES stay at the end instead of collapsing onto N).
    let frames = js_round(options.duration.unwrap_or(4.0) * fps).max(1.0);
    let still_frame = options.frame.unwrap_or(1.0).max(1.0);
    let scale = if draft { 0.5 } else { 1.0 };
    let even = |n: f64| js_round(n * scale / 2.0) * 2.0;
    let width = even(options.width.unwrap_or(1920.0));
    let height = even(options.height.unwrap_or(1080.0));
    let samples = options.samples.unwrap_or(if draft {
        8.0
    } else if engine == "cycles" {
        128.0
    } else {
        64.0
    });
    let started = std::time::Instant::now();

    with_temp_dir(|folder| {
        let settings = folder.join("settings.json");
        let frame_folder = folder.join("frames");
        let printed_file = folder.join("printed.txt");
        write_json_file(
            &settings,
            &json!({
                "script": path_string(std::path::absolute(script)?), "folder": path_string(&frame_folder), "width": width, "height": height,
                "fps": fps, "frames": frames, "engine": engine, "samples": samples, "transparent": options.transparent,
                "fonts": path_string(&*FONTS), "still": if still { still_frame } else { 0.0 }, "printed": path_string(&printed_file),
            }),
        )?;
        let run_py = LIB.join("packs").join("blender").join("run.py");
        let blender = std::process::Command::new(find_blender()?)
            .args(["-b", "--factory-startup", "--python-exit-code", "1", "--python"])
            .arg(&run_py)
            .arg("--")
            .arg(&settings)
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|error| anyhow!("Blender could not start: {error}"))?;
        // What the scene script printed (its print() calls), so the agent can debug with it.
        let printed = std::fs::read_to_string(&printed_file).map(|text| text.trim().to_string()).unwrap_or_default();
        if !blender.status.success() {
            // Show the scene script's own error when there is one, otherwise the end of Blender's log.
            let log = format!("{}\n{}", String::from_utf8_lossy(&blender.stdout), String::from_utf8_lossy(&blender.stderr));
            let message = match log.find("Error in the scene script:") {
                Some(at) => log[at..].to_string(),
                None => {
                    let lines: Vec<&str> = log.trim().split('\n').collect();
                    format!("Blender failed:\n{}", lines[lines.len().saturating_sub(15)..].join("\n"))
                }
            };
            if printed.is_empty() {
                bail!("{message}");
            }
            bail!("{message}\nThe script printed:\n{printed}");
        }
        if still {
            ffmpeg(&strings!["-i", file_in(&frame_folder, "still.png"), "-frames:v", "1", "-update", "1", output])?;
        } else {
            let count = std::fs::read_dir(&frame_folder).map(|entries| entries.flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".png")).count()).unwrap_or(0);
            if count == 0 {
                bail!("Blender rendered no frames.");
            }
            let mut args = strings!["-framerate", fps, "-start_number", "1", "-i", file_in(&frame_folder, "%04d.png")];
            args.extend(video_encoder(output, options.transparent, false));
            args.push(output.to_string());
            ffmpeg(&args)?;
        }
        let mut result = answer(json!({
            "width": width, "height": height, "frames": if still { 1.0 } else { frames }, "engine": engine, "samples": samples,
            "draft": draft, "seconds": round_to(started.elapsed().as_secs_f64(), 1),
        }))?;
        if !printed.is_empty() {
            result.insert("printed".into(), json!(printed.split('\n').collect::<Vec<_>>()));
        }
        Ok(result)
    })
}

// A scene script written by joEdit (turntable, title) is rendered like any other.
fn render_generated(code: &str, output: &str, options: &RenderOptions) -> Result<Answer> {
    with_temp_dir(|folder| {
        let script = file_in(folder, "scene.py");
        std::fs::write(&script, code)?;
        render(&script, output, options)
    })
}

// A text as a Python string (JSON strings are valid Python strings).
fn python_string(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_default()
}

/// A model (.glb, .obj, .fbx, .stl) turning on a stand. background default "#15151A", turns default 1.
/// For products, characters, generated models.
pub fn turntable(model: &str, output: &str, options: &RenderOptions, background: Option<&str>, turns: f64) -> Result<Answer> {
    require_file(model)?;
    let background = python_string(background.unwrap_or("#15151A"));
    let model = python_string(&path_string(std::path::absolute(model)?));
    let degrees = 360.0 * turns;
    let code = format!(
        r#"
model = load({model}, size=2.0)
sky({background})
ground({background}, reflect=0.25)
studio_light("soft", target=(0, 0, 1))
camera(location=(0, -6.5, 2.2), target=(0, 0, 0.9), lens=50)
# Turn exactly {turns} time(s); the frame after the last is the start again, so it loops seamlessly.
keyframe(model, "rotation_euler", {{1: (0, 0, 0), FRAMES + 1: (0, 0, {degrees})}}, ease=False)
"#
    );
    let options = RenderOptions { duration: options.duration.or(Some(6.0)), ..options.clone() };
    render_generated(&code, output, &options)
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
    if title.text.trim().is_empty() {
        bail!("Give the title with --text \"...\".");
    }
    let brand = load_brand(title.brand.as_deref())?;
    let color = python_string(title.color.as_deref().unwrap_or(&brand.colors.primary));
    let background = python_string(title.background.as_deref().unwrap_or(&brand.colors.background));
    let (text, font) = (python_string(&title.text), python_string(title.font.as_deref().unwrap_or("BebasNeue")));
    let subtitle = match &title.subtitle {
        Some(subtitle) if !subtitle.is_empty() => format!(
            r##"
sub = text3d({}, size=0.32 * scale, depth=0.04, bevel=0.005, font="Montserrat",
             material=material("#FFFFFF", rough=0.5))
keyframe(sub, "location", {{seconds(0.9): (0, -0.2, -0.5), seconds(1.7): (0, -0.2, 0.32)}})"##,
            python_string(subtitle)
        ),
        _ => String::new(),
    };
    let code = format!(
        r#"
import math
sky({background})
ground({background}, reflect=0.15)
studio_light("dramatic", target=(0, 0, 1))
cam = camera(location=(0, -9, 1.6), target=(0, 0, 1.1), lens=50)
keyframe(cam, "location", {{1: (0, -9, 1.6), FRAMES: (0, -7.6, 1.35)}})

title = text3d({text}, size=1.4, depth=0.35, bevel=0.03, font={font},
               material=material({color}, metal=0.6, rough=0.25))
# Fit the title in about 80% of the frame width at the camera's distance.
bpy.context.view_layer.update()
fov = 2 * math.atan(18 / 50)
visible = 2 * 7.6 * math.tan(fov / 2) * min(1, WIDTH / HEIGHT)
scale = min(1, 0.8 * visible / max(title.dimensions.x, 0.01))
title.scale = (scale, scale, scale)
landed = seconds(1.2)
keyframe(title, "location", {{1: (0, 2.5, 1.15), landed: (0, 0, 1.15)}})
keyframe(title, "rotation_euler", {{1: (90, 0, -40), landed: (90, 0, 0)}})
{subtitle}
"#
    );
    let options = RenderOptions { duration: options.duration.or(Some(4.0)), ..options.clone() };
    render_generated(&code, output, &options)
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
