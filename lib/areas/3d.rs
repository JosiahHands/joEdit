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

// Check the render settings before starting Blender.
fn check_options(output: &str, options: &RenderOptions) -> Result<()> {
    for (name, value, low, high) in [
        ("width", options.width.unwrap_or(1920.0), 16.0, 8192.0),
        ("height", options.height.unwrap_or(1080.0), 16.0, 8192.0),
        ("fps", options.fps.unwrap_or(30.0), 1.0, 240.0),
        ("duration", options.duration.unwrap_or(4.0), 0.01, 600.0),
        ("frame", options.frame.unwrap_or(1.0), 1.0, 1e6),
        ("samples", options.samples.unwrap_or(64.0), 1.0, 10000.0),
    ] {
        if !(low..=high).contains(&value) {
            bail!("--{name} must be between {low} and {high}, got {}.", json_text(&value));
        }
    }
    if options.transparent && !has_extension(output, &["png", "webp", "mov", "webm"]) {
        bail!("--transparent needs an output that keeps see-through parts: .png, .webp, .mov or .webm (not .{}).", extension(output));
    }
    Ok(())
}

/// A font file for 3D text from a name: a .ttf/.otf/.ttc file, one of joEdit's fonts by family or file name
/// ("Bebas Neue", "BebasNeue", "inter"), or a font installed on this computer by its file name ("Arial").
pub fn font_file(name: &str) -> Result<String> {
    if Path::new(name).is_file() {
        return Ok(name.to_string());
    }
    let plain = |text: &str| text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
    let wanted = plain(name.trim_end_matches(".ttf").trim_end_matches(".otf"));
    if let Some((file, _)) = FONT_FAMILIES.iter().find(|(file, family)| plain(family) == wanted || plain(file.trim_end_matches(".ttf")) == wanted) {
        return Ok(path_string(fonts_folder()?.join(file)));
    }
    // Font folders: joEdit's, then the system's and the user's.
    let mut folders = vec![fonts_folder()?];
    if cfg!(target_os = "macos") {
        folders.extend(["/System/Library/Fonts", "/Library/Fonts"].map(std::path::PathBuf::from));
        folders.extend(std::env::var_os("HOME").map(|home| Path::new(&home).join("Library/Fonts")));
    } else if cfg!(windows) {
        folders.push(Path::new(&std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into())).join("Fonts"));
        folders.extend(std::env::var_os("LOCALAPPDATA").map(|local| Path::new(&local).join("Microsoft\\Windows\\Fonts")));
    } else {
        folders.extend(["/usr/share/fonts", "/usr/local/share/fonts"].map(std::path::PathBuf::from));
        folders.extend(std::env::var_os("HOME").map(|home| Path::new(&home).join(".local/share/fonts")));
    }
    // Look through each folder (and the folders in it, a few levels down) for a font file with that name.
    let mut pending: Vec<(std::path::PathBuf, u32)> = folders.into_iter().map(|f| (f, 0)).collect();
    while let Some((folder, depth)) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if depth < 3 {
                    pending.push((path, depth + 1));
                }
                continue;
            }
            let file = path_string(&path);
            let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            if has_extension(&file, &["ttf", "otf", "ttc"]) && (plain(&stem) == wanted || plain(&stem) == format!("{wanted}regular")) {
                return Ok(file);
            }
        }
    }
    let ours: Vec<&str> = FONT_FAMILIES.iter().map(|(_, family)| *family).collect();
    bail!("Unknown font \"{name}\". joEdit's fonts: {}. Or give the path of a .ttf or .otf file, or an installed font's file name.", ours.join(", "))
}

/// The writing systems Blender's 3D text cannot draw: right-to-left scripts (Hebrew, Arabic, Syriac, Thaana, N'Ko …)
/// and scripts whose letters join or stack (Indic, Thai, Lao, Tibetan, Myanmar, Khmer, Mongolian). Blender does no
/// shaping, so they come out unjoined and in left-to-right order. Answers the script's name.
pub fn unshaped_script(text: &str) -> Option<&'static str> {
    text.chars().find_map(|c| match c as u32 {
        0x0590..=0x05FF | 0xFB1D..=0xFB4F => Some("Hebrew"),
        0x0600..=0x06FF | 0x0750..=0x077F | 0x0870..=0x08FF | 0xFB50..=0xFDFF | 0xFE70..=0xFEFF => Some("Arabic"),
        0x0700..=0x074F | 0x0780..=0x086F | 0x10800..=0x10FFF | 0x1E800..=0x1EFFF => Some("right-to-left"),
        0x0900..=0x0DFF => Some("Indic"),
        0x0E00..=0x0EFF => Some("Thai and Lao"),
        0x0F00..=0x109F | 0x1780..=0x18AF => Some("Tibetan, Myanmar, Khmer and Mongolian"),
        _ => None,
    })
}

// Refuse text Blender cannot shape, and text the font has no letters for (Chinese in a Latin font would render as
// empty boxes).
fn check_glyphs(text: &str, font: &str) -> Result<()> {
    if let Some(script) = unshaped_script(text) {
        bail!(
            "3D text cannot write {script} letters: Blender does not join them or write right to left, so they would come out broken. \
             Make this title with graphics title (2D, shaped correctly; --transparent .mov to lay it over the 3D render with video overlay)."
        );
    }
    let bytes = std::fs::read(font).with_context(|| format!("Could not read the font {font}."))?;
    let Some(typeface) = skia_safe::FontMgr::new().new_from_data(skia_safe::Data::new_copy(&bytes), None) else { bail!("{font} is not a font file.") };
    let missing: String = text.chars().filter(|c| !c.is_whitespace() && typeface.unichar_to_glyph(*c as i32) == 0).collect();
    if !missing.is_empty() {
        let name = Path::new(font).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        bail!("The font {name} has no letters for \"{missing}\". Give --font with a font that has them (a .ttf/.otf file or an installed font's name).");
    }
    Ok(())
}

// Outputs that are one picture; anything else is a video.
const PICTURE: &[&str] = &["png", "jpg", "jpeg", "webp"];

/// Render a Python scene script (it uses packs/blender/kit.py) to a picture or video. Answers what was rendered.
/// A .png/.jpg/.webp output is one picture (frame `frame`); anything else is a video.
pub fn render(script: &str, output: &str, options: &RenderOptions) -> Result<Answer> {
    render_with_view(script, output, options, "AgX")
}

// Render with a color view: "AgX" (Blender's default, soft film-like highlights) or "Standard" (colors exactly as
// given, so a "#FFFFFF" backdrop is white and brand colors match 2D titles).
fn render_with_view(script: &str, output: &str, options: &RenderOptions, view: &str) -> Result<Answer> {
    require_file(script)?;
    check_options(output, options)?;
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
                "fonts": path_string(fonts_folder()?), "still": if still { still_frame } else { 0.0 }, "printed": path_string(&printed_file), "view": view,
            }),
        )?;
        // The scene runner (built into the program, written to packs/blender/ the first time).
        let run_py = write_pack_files("blender")?.join("run.py");
        let mut command = std::process::Command::new(find_blender()?);
        command.args(["-b", "--factory-startup", "--python-exit-code", "1", "--python"]).arg(&run_py).arg("--").arg(&settings).stdin(std::process::Stdio::null());
        let blender = output_safely(&mut command)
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

// A scene script written by joEdit (turntable, title) is rendered like any other, with exact colors (the
// Standard view), so backdrops and brand colors match the 2D graphics they are cut with.
fn render_generated(code: &str, output: &str, options: &RenderOptions) -> Result<Answer> {
    with_temp_dir(|folder| {
        let script = file_in(folder, "scene.py");
        std::fs::write(&script, code)?;
        render_with_view(&script, output, options, "Standard")
    })
}

// A text as a Python string (JSON strings are valid Python strings).
fn python_string(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_default()
}

/// A model (.glb, .obj, .fbx, .stl) turning on a stand. background default "#0B0B0F" (the brand background, like
/// the 3D title), turns default 1. For products, characters, generated models.
pub fn turntable(model: &str, output: &str, options: &RenderOptions, background: Option<&str>, turns: f64) -> Result<Answer> {
    require_file(model)?;
    let [r, g, b, _] = color_rgba(background.unwrap_or(&default_brand().colors.background))?;
    let background = python_string(&format!("#{r:02X}{g:02X}{b:02X}"));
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
    let brand = crate::areas::graphics::checked_brand(title.brand.as_deref())?;
    // Colors as hex (brand files and flags may use names or rgb(); Blender's kit reads "#RRGGBB").
    let hex = |value: &str| -> Result<String> {
        let [r, g, b, _] = color_rgba(value)?;
        Ok(python_string(&format!("#{r:02X}{g:02X}{b:02X}")))
    };
    let color = hex(title.color.as_deref().unwrap_or(&brand.colors.primary))?;
    let background = hex(title.background.as_deref().unwrap_or(&brand.colors.background))?;
    let sub_color = hex(&brand.colors.text)?;
    // Fonts: --font, else the brand's heading font (Bebas Neue when it has none, or one joEdit cannot find).
    // The subtitle uses the brand's body font. An unknown --font is refused; text the font has no letters for too.
    let mut warnings = Vec::new();
    let mut brand_font = |family: &str, fallback: &str| -> Result<String> {
        match font_file(family) {
            Ok(file) => Ok(file),
            Err(_) => {
                warnings.push(format!("The brand font \"{family}\" was not found, so {fallback} is used."));
                font_file(fallback)
            }
        }
    };
    let font = match title.font.as_deref() {
        Some(font) => font_file(font)?,
        None if title.brand.is_some() && !brand.fonts.heading.is_empty() => brand_font(&brand.fonts.heading, "Bebas Neue")?,
        None => font_file("Bebas Neue")?,
    };
    let sub_font = if title.brand.is_some() && !brand.fonts.body.is_empty() { brand_font(&brand.fonts.body, "Montserrat")? } else { font_file("Montserrat")? };
    check_glyphs(&title.text, &font)?;
    let (text, font) = (python_string(&title.text), python_string(&font));
    let subtitle = match &title.subtitle {
        Some(subtitle) if !subtitle.trim().is_empty() => {
            check_glyphs(subtitle, &sub_font)?;
            format!(
                r##"
sub = text3d({}, size=0.32 * scale, depth=0.04, bevel=0.005, font={},
             material=material({sub_color}, rough=0.5))
# A long subtitle is made smaller to fit the frame too.
bpy.context.view_layer.update()
sub_fit = min(1, 0.85 * visible / max(sub.dimensions.x, 0.01))
sub.scale = (sub_fit, sub_fit, sub_fit)
keyframe(sub, "location", {{seconds(0.9): (0, -0.2, -0.5), seconds(1.7): (0, -0.2, 0.32)}})"##,
                python_string(subtitle),
                python_string(&sub_font)
            )
        }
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
    let mut result = render_generated(&code, output, &options)?;
    if !warnings.is_empty() {
        result.insert("warnings".into(), json!(warnings));
    }
    Ok(result)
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
            Command::new(format!("turntable <model.glb|.gltf|.obj|.fbx|.stl|.ply> <output.mp4|.mov|.webm|.png> [--duration 6] [--turns 1] [--background \"#0B0B0F\"] {RENDER_FLAGS}"), |a| {
                let (input, output) = in_out(a)?;
                turntable(&input, &output, &render_flags(a, 6.0)?, a.flag("background"), optional_number_flag(a, "turns", 1.0)?)
            }),
        ),
        (
            "title",
            Command::new(
                format!(
                    "title <output.mp4|.png> --text \"TITLE\" [--subtitle \"...\"] [--color \"#7C5CFF\"] [--background \"#0B0B0F\"] [--font \"Bebas Neue\"] [--brand brand.json] [--duration 4] [--frame 60] {RENDER_FLAGS}"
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
