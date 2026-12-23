//! 3D: renders Python scene scripts with headless Blender (packs/blender/run.py and packs/blender/kit.py),
//! plus a 3D title and a turntable of a model. Not a uv pack: it uses the Blender installed on this computer.
//! (The file is 3d.rs; its module is `three_d`, as a name cannot start with a digit.)
//! A scene script uses joEdit's kit (packs/blender/kit.py): modelling, real-looking surfaces, CC0 assets (joedit install
//! 3d), people, light rigs, framing and camera moves. Every render answers with a placement report (what is where, what
//! floats or is out of frame), and can write the same shot as clay, depth, normals, mask and pose (--passes).

use crate::core::shared::*;
use std::path::Path;

/// The Windows installer puts Blender in a folder per version ("Blender 4.5", "Blender 5.0"): newest first.
/// `root` is a parameter so tests can point it at a made-up folder; the usual one is `default_blender_root()`.
pub fn windows_blenders(root: &str) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(root) else { return Vec::new() };
    // The version numbers in a name, without trailing zeros (4.5 and 4.5.0 are the same version).
    let version = |name: &str| -> Vec<u64> {
        let digits: String = name.chars().skip_while(|c| !c.is_ascii_digit()).take_while(|c| c.is_ascii_digit() || *c == '.').collect();
        let mut parts: Vec<u64> = digits.split('.').map(|part| part.parse().unwrap_or(0)).collect();
        while parts.last() == Some(&0) {
            parts.pop();
        }
        parts
    };
    let mut names: Vec<String> = entries.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|name| name.starts_with("Blender")).collect();
    names.sort_by_key(|name| std::cmp::Reverse(version(name))); // newest first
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
    bail!("3D needs Blender. Install it: {}", install_hint())
}

// How to get Blender on this system.
fn install_hint() -> &'static str {
    if cfg!(target_os = "macos") {
        "brew install --cask blender"
    } else if cfg!(windows) {
        "winget install BlenderFoundation.Blender"
    } else {
        "install Blender from https://www.blender.org/download/"
    }
}

/// Blender's render engines.
pub const ENGINES: &[&str] = &["eevee", "cycles"];

/// The extra pictures of a shot --passes can write.
pub const PASSES: &[&str] = &["clay", "depth", "normal", "mask", "pose"];

/// How a scene is rendered. Defaults: 1920x1080, 30 fps, cycles.
#[derive(Debug, Clone, Default)]
pub struct RenderOptions {
    pub duration: Option<f64>, // seconds of animation (video outputs)
    pub frame: Option<f64>,    // which frame to render for a picture output (starts at 1)
    pub fps: Option<f64>,
    pub width: Option<f64>,
    pub height: Option<f64>,
    pub engine: Option<String>, // cycles (the default): true light, reflections and glass; eevee: a rougher look at simple scenes
    pub samples: Option<f64>,   // quality: more = cleaner and slower
    pub draft: bool,            // half size and few samples, for quick checks
    pub transparent: bool,      // see-through background (.png, .mov or .webm)
    pub passes: Vec<String>,    // the same shot as clay, depth, normal, mask or pose, beside the output (shot-depth.mp4)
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
    if let Some(unknown) = options.passes.iter().find(|p| !PASSES.contains(&p.as_str())) {
        bail!("Unknown pass \"{unknown}\". Passes: {}", PASSES.join(", "));
    }
    Ok(())
}

/// Whether 3D can be rendered here: { installed, engine, install, secondsPerItem }.
pub fn can_generate() -> Value {
    json!({ "installed": find_blender().is_ok(), "engine": "blender", "install": install_hint(), "secondsPerItem": null })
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

/// The outlines of a text for 3D letters, as closed lines of [x, y] points (y up, in font sizes, the middle at 0, 0).
/// Skia shapes the text, so weights, kerning and joined and right-to-left scripts work (Blender itself does none of
/// these), and where a letter's strokes overlap they become one outline. font: see `font_file`.
pub fn letter_outlines(text: &str, font: &str, weight: i32) -> Result<Vec<Vec<[f32; 2]>>> {
    use skia_safe::textlayout::{ParagraphBuilder, ParagraphStyle, TextAlign, TextDirection, TextStyle as LetterStyle};
    const SIZE: f32 = 1000.0;
    let file = font_file(font)?;
    let family = format!("3d {file}");
    if !has_font(&family) {
        register_font(&std::fs::read(&file).with_context(|| format!("Could not read the font {file}."))?, Some(&family))?;
    }
    let mut letters = LetterStyle::new();
    letters.set_font_families(&[family.as_str()]).set_font_size(SIZE);
    letters.set_font_style(skia_safe::FontStyle::new(weight.into(), skia_safe::font_style::Width::NORMAL, skia_safe::font_style::Slant::Upright));
    let mut style = ParagraphStyle::new();
    style.set_text_style(&letters).set_text_align(TextAlign::Center);
    if is_right_to_left(text) {
        style.set_text_direction(TextDirection::RTL);
    }
    let mut builder = ParagraphBuilder::new(&style, font_collection());
    builder.push_style(&letters);
    builder.add_text(text);
    let mut paragraph = builder.build();
    paragraph.layout(f32::INFINITY);
    paragraph.layout(paragraph.max_intrinsic_width().ceil() + 1.0); // as wide as its longest line, to center the others
    let mut missing: String = paragraph.unresolved_codepoints().into_iter().filter_map(|c| char::from_u32(c as u32)).collect();
    let mut shape = skia_safe::PathBuilder::new();
    paragraph.visit(|_, run| {
        let Some(run) = run else { return };
        for (i, (glyph, at)) in run.glyphs().iter().zip(run.positions()).enumerate() {
            match run.font().get_path(*glyph) {
                Some(path) => {
                    shape.add_path_with_offset(&path, (run.origin().x + at.x, run.origin().y + at.y), None);
                }
                // A picture instead of an outline: emoji.
                None => missing.extend(text.get(run.utf8_starts()[i] as usize..).and_then(|rest| rest.chars().next()).filter(|c| !c.is_whitespace())),
            }
        }
    });
    if !missing.is_empty() {
        bail!("The font \"{font}\" has no letters for \"{missing}\". Give a font that has them (a .ttf/.otf file or an installed font's name).");
    }
    let shape = shape.detach();
    let shape = skia_safe::simplify(&shape).unwrap_or(shape);
    let mut lines: Vec<Vec<[f32; 2]>> = Vec::new();
    for part in shape.iter() {
        let points: Vec<skia_safe::Point> = part.points().to_vec();
        let steps = if points.len() > 2 { 12 } else { 1 };
        if part.verb() == skia_safe::PathVerb::Move {
            lines.push(vec![[points[0].x, points[0].y]]);
        } else if points.len() >= 2 && let Some(line) = lines.last_mut() {
            let w = if part.verb() == skia_safe::PathVerb::Conic { part.conic_weight() } else { 1.0 };
            line.extend((1..=steps).map(|step| on_curve(&points, w, step as f32 / steps as f32)));
        }
    }
    lines.retain(|line| line.len() > 2);
    let all = || lines.iter().flatten();
    let (left, right) = all().fold((f32::MAX, f32::MIN), |(low, high), p| (low.min(p[0]), high.max(p[0])));
    let (top, bottom) = all().fold((f32::MAX, f32::MIN), |(low, high), p| (low.min(p[1]), high.max(p[1])));
    for point in lines.iter_mut().flatten() {
        *point = [(point[0] - (left + right) / 2.0) / SIZE, ((top + bottom) / 2.0 - point[1]) / SIZE];
    }
    Ok(lines)
}

// A point on a line, a quadratic (or conic, with its middle weighing w) or a cubic curve.
fn on_curve(p: &[skia_safe::Point], w: f32, t: f32) -> [f32; 2] {
    let u = 1.0 - t;
    let weights = match p.len() {
        2 => vec![u, t],
        3 => vec![u * u, 2.0 * u * t * w, t * t],
        _ => vec![u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t],
    };
    let total: f32 = weights.iter().sum();
    let sum = |of: fn(&skia_safe::Point) -> f32| p.iter().zip(&weights).map(|(p, w)| of(p) * w).sum::<f32>() / total;
    [sum(|p| p.x), sum(|p| p.y)]
}

// The scene script asks for its letters while Blender runs: it writes <n>.ask, and gets <n>.json back.
fn answer_letters(folder: &Path) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let ask = entry.path();
        if !has_extension(&path_string(&ask), &["ask"]) {
            continue;
        }
        // A question that cannot be read or answered this moment (Windows, when a virus scanner looks at it) is taken again.
        let Ok(asked) = read_json(&path_string(&ask)) else { continue };
        let answer = letter_outlines(asked["text"].as_str().unwrap_or(""), asked["font"].as_str().unwrap_or(""), asked["weight"].as_i64().unwrap_or(700) as i32)
            .map_or_else(|error| json!({ "error": error.to_string() }), |lines| json!({ "lines": lines }));
        if write_if_changed(&ask.with_extension("json"), answer.to_string().as_bytes()).is_ok() {
            let _ = std::fs::remove_file(&ask);
        }
    }
}

// Outputs that are one picture; anything else is a video.
const PICTURE: &[&str] = &["png", "jpg", "jpeg", "webp"];

/// Render a Python scene script (it uses packs/blender/kit.py) to a picture or video. Answers what was rendered.
/// A .png/.jpg/.webp output is one picture (frame `frame`); anything else is a video.
pub fn render(script: &str, output: &str, options: &RenderOptions) -> Result<Answer> {
    render_with_view(script, output, options, "AgX")
}

// What Blender is asked to do with a scene.
#[derive(Clone, Copy, PartialEq)]
enum Job {
    Render,
    Check,
}

// The numbers of a render, worked out from its options.
struct Plan {
    engine: String,
    width: f64,
    height: f64,
    fps: f64,
    frames: f64,
    samples: f64,
}

fn plan(options: &RenderOptions, still: bool) -> Result<Plan> {
    let engine = options.engine.as_deref().unwrap_or("cycles");
    if !ENGINES.contains(&engine) {
        bail!("Unknown engine \"{engine}\". Engines: {}", ENGINES.join(", "));
    }
    let fps = options.fps.unwrap_or(30.0);
    let scale = if options.draft { 0.5 } else { 1.0 };
    let even = |n: f64| js_round(n * scale / 2.0) * 2.0;
    let samples = options.samples.unwrap_or(match (engine, options.draft, still) {
        ("eevee", true, _) => 8.0,
        (_, true, _) => 16.0,
        ("cycles", false, true) => 128.0,
        _ => 64.0,
    });
    Ok(Plan {
        engine: engine.to_string(),
        width: even(options.width.unwrap_or(1920.0)),
        height: even(options.height.unwrap_or(1080.0)),
        fps,
        // FRAMES is always the whole animation, so a still of frame N shows the scene as it is at N
        // (keyframes set at FRAMES stay at the end instead of collapsing onto N).
        frames: js_round(options.duration.unwrap_or(4.0) * fps).max(1.0),
        samples,
    })
}

// Run a scene script in Blender, which writes its pictures into <folder>/frames. Answers what it found out (the
// placement report, the device, seconds a frame ...) and what the script printed.
fn run_blender(script: &str, folder: &Path, options: &RenderOptions, plan: &Plan, still: f64, view: &str, job: Job) -> Result<(Value, String)> {
    let settings = folder.join("settings.json");
    let frame_folder = folder.join("frames");
    let printed_file = folder.join("printed.txt");
    let result_file = file_in(folder, "result.json");
    let letters = folder.join("letters");
    std::fs::create_dir_all(&letters)?;
    write_json_file(
        &settings,
        &json!({
            "script": path_string(std::path::absolute(script)?), "folder": path_string(&frame_folder), "width": plan.width, "height": plan.height,
            "fps": plan.fps, "frames": plan.frames, "engine": plan.engine, "samples": plan.samples, "transparent": options.transparent,
            "letters": path_string(&letters), "assets": path_string(ASSETS.join("3d")), "still": still, "printed": path_string(&printed_file),
            "view": view, "result": result_file, "passes": options.passes, "check": job == Job::Check,
        }),
    )?;
    // The scene runner (built into the program, written to packs/blender/ the first time).
    let run_py = write_pack_files("blender")?.join("run.py");
    let mut command = std::process::Command::new(find_blender()?);
    command.args(["-b", "--factory-startup", "--python-exit-code", "1", "--python"]).arg(&run_py).arg("--").arg(&settings).stdin(std::process::Stdio::null());
    // One Blender at a time, also when an agent asks for several shots at once: each fills the graphics memory, and
    // together they would swap for minutes. The lock goes when this ends, however it ends.
    std::fs::create_dir_all(&*PACK_ENVIRONMENTS)?;
    let turn = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(PACK_ENVIRONMENTS.join("blender.lock"))?;
    if turn.try_lock().is_err() {
        job_progress("3d: waiting for another 3D render to finish");
        turn.lock()?;
    }
    // Meanwhile: letters for the script, and a background job says which frame it is at (counted as they appear).
    let done = std::sync::atomic::AtomicBool::new(false);
    let blender = std::thread::scope(|scope| {
        scope.spawn(|| {
            while !done.load(std::sync::atomic::Ordering::Relaxed) {
                let ready = count_frames(&frame_folder);
                if ready > 0 {
                    job_progress(&format!("3d: frame {ready}/{}", plan.frames));
                }
                for _ in 0..20 {
                    answer_letters(&letters);
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            }
        });
        let output = output_safely(&mut command);
        done.store(true, std::sync::atomic::Ordering::Relaxed);
        output
    })
    .map_err(|error| anyhow!("Blender could not start: {error}"))?;
    // What the scene script printed (its print() calls), so the agent can debug with it. Python on Windows ends lines with \r\n.
    let printed = std::fs::read_to_string(&printed_file).map(|text| text.replace("\r\n", "\n").trim().to_string()).unwrap_or_default();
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
    Ok((read_json(&result_file)?, printed))
}

fn count_frames(folder: &Path) -> usize {
    std::fs::read_dir(folder).map(|entries| entries.flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".png")).count()).unwrap_or(0)
}

// "shot.mp4" and "depth" → "shot-depth.mp4" (a picture's passes are .png, so no value is lost).
fn pass_file(output: &str, pass: &str, still: bool) -> String {
    let stem = path_string(Path::new(output).with_extension(""));
    format!("{stem}-{pass}.{}", if still { "png" } else { "mp4" })
}

// Put what Blender found out into an answer: the report, the credits of the assets, what was printed.
fn tell(result: &mut Answer, found: &Value, printed: &str) {
    for key in ["device", "secondsPerFrame", "secondsToRenderAll", "depthMeters", "scene"] {
        if let Some(value) = found.get(key) {
            result.insert(key.into(), value.clone());
        }
    }
    if let Some(names) = found["assets"].as_array() {
        let credits: Vec<Value> = names
            .iter()
            .filter_map(|name| {
                let name = name.as_str()?;
                let (license, source) = CATALOGUE_3D.get(name)?.credit(name);
                Some(json!({ "name": name, "license": license, "source": source }))
            })
            .collect();
        result.insert("assets".into(), json!(credits));
    }
    if !printed.is_empty() {
        result.insert("printed".into(), json!(printed.split('\n').collect::<Vec<_>>()));
    }
}

// Render with a color view: "AgX" (Blender's default, soft film-like highlights) or "Standard" (colors exactly as
// given, so a "#FFFFFF" backdrop is white and brand colors match 2D titles).
fn render_with_view(script: &str, output: &str, options: &RenderOptions, view: &str) -> Result<Answer> {
    require_file(script)?;
    check_options(output, options)?;
    let still = has_extension(output, PICTURE);
    let plan = plan(options, still)?;
    let started = std::time::Instant::now();
    with_temp_dir(|folder| {
        let still_frame = if still { options.frame.unwrap_or(1.0).max(1.0) } else { 0.0 };
        let (found, printed) = run_blender(script, folder, options, &plan, still_frame, view, Job::Render)?;
        let frames = folder.join("frames");
        // One set of frames to its file: a picture, or a video.
        let deliver = |from: &Path, name: &str, to: &str, transparent: bool| -> Result<()> {
            if still {
                return ffmpeg(&strings!["-i", file_in(from, name), "-frames:v", "1", "-update", "1", to]).map(drop);
            }
            let mut args = strings!["-framerate", plan.fps, "-start_number", "1", "-i", file_in(from, "%04d.png")];
            args.extend(video_encoder(to, transparent, false));
            args.push(to.to_string());
            ffmpeg(&args).map(drop)
        };
        if !still && count_frames(&frames) == 0 {
            bail!("Blender rendered no frames.");
        }
        deliver(&frames, "still.png", output, options.transparent)?;
        let mut result = answer(json!({
            "width": plan.width, "height": plan.height, "frames": if still { 1.0 } else { plan.frames }, "engine": plan.engine, "samples": plan.samples,
            "draft": options.draft, "seconds": round_to(started.elapsed().as_secs_f64(), 1),
        }))?;
        if !options.passes.is_empty() {
            let mut made = serde_json::Map::new();
            for pass in &options.passes {
                let file = pass_file(output, pass, still);
                deliver(&frames.join(pass), &format!("{still_frame:04}.png"), &file, false)?;
                made.insert(pass.clone(), json!(file));
            }
            let camera = pass_file(output, "camera", true).replace("-camera.png", "-camera.json");
            std::fs::copy(frames.join("camera.json"), &camera)?;
            made.insert("camera".into(), json!(camera));
            result.insert("passes".into(), Value::Object(made));
        }
        result.insert("seconds".into(), json!(round_to(started.elapsed().as_secs_f64(), 1)));
        tell(&mut result, &found, &printed);
        Ok(result)
    })
}

/// Look at a scene before the long render: one sheet (first, middle and last frame; then clay through the camera, from
/// above, from the left), the middle frame as it will be, the placement report, and how long the whole shot takes.
pub fn check(script: &str, sheet: &str, options: &RenderOptions) -> Result<Answer> {
    require_file(script)?;
    check_options(sheet, options)?;
    if !has_extension(sheet, PICTURE) {
        bail!("The check sheet is a picture: give a .png (or .jpg, .webp) file.");
    }
    let plan = plan(options, false)?;
    with_temp_dir(|folder| {
        let (found, printed) = run_blender(script, folder, options, &plan, 0.0, "AgX", Job::Check)?;
        let frames = folder.join("frames");
        let full = format!("{}-frame.png", path_string(Path::new(sheet).with_extension("")));
        std::fs::copy(frames.join("middle.png"), &full)?;
        // Two rows of three, each 640 on its longer side.
        let long = plan.width.max(plan.height);
        let (width, height) = ((640.0 * plan.width / long).round() as u32, (640.0 * plan.height / long).round() as u32);
        let gap = 6;
        let mut page = image::RgbImage::from_pixel(3 * width + 2 * gap, 2 * height + gap, image::Rgb([24, 24, 28]));
        for (i, name) in ["first", "middle", "last", "clay", "above", "left"].iter().enumerate() {
            let picture = image::open(frames.join(format!("{name}.png")))?.to_rgb8();
            let picture = image::imageops::resize(&picture, width, height, image::imageops::FilterType::Triangle);
            let (column, row) = (i as u32 % 3, i as u32 / 3);
            image::imageops::replace(&mut page, &picture, i64::from(column * (width + gap)), i64::from(row * (height + gap)));
        }
        page.save(sheet)?;
        let mut result = answer(json!({
            "sheetShows": ["first frame", "middle frame", "last frame", "clay, through the camera", "clay from above (the front is at the bottom; the cone is the camera)", "clay from the left (the front is at the left)"],
            "frame": full, "width": plan.width, "height": plan.height, "frames": plan.frames, "engine": plan.engine, "samples": plan.samples,
        }))?;
        tell(&mut result, &found, &printed);
        Ok(result)
    })
}

/// The things for 3D scenes that match some words ("chair", "wood floor", "hdri"), best first.
pub fn assets(words: &str) -> Result<Answer> {
    let wanted: Vec<String> = words.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect();
    let mut found: Vec<(usize, Value)> = Vec::new();
    for (name, asset) in CATALOGUE_3D.iter() {
        let text = format!("{name} {} {}", asset.kind, asset.does).to_lowercase().replace('_', " ");
        let hits = wanted.iter().filter(|word| text.split(|c: char| !c.is_alphanumeric()).any(|w| w == word.as_str() || w.trim_end_matches('s') == word.trim_end_matches('s')) || (word.len() > 3 && text.contains(word.as_str()))).count();
        if hits < wanted.len() {
            continue;
        }
        let in_name = wanted.iter().filter(|word| name.to_lowercase().contains(word.as_str())).count();
        let (license, source) = asset.credit(name);
        let mut row = json!({ "name": name, "kind": asset.kind, "does": asset.does, "MB": asset.megabytes(), "installed": folder_3d(name).join(".installed").exists(), "license": license, "source": source });
        if !asset.size.is_empty() {
            row["meters"] = json!(asset.size);
        }
        if let Some(faces) = asset.faces.filter(|f| *f > 200_000) {
            row["heavy"] = json!(format!("{} million faces", round_to(faces as f64 / 1e6, 1)));
        }
        found.push((in_name, row));
    }
    found.sort_by_key(|(in_name, _)| std::cmp::Reverse(*in_name));
    let missing: Vec<&str> = found.iter().filter(|(_, row)| row["installed"] == false).filter_map(|(_, row)| row["name"].as_str()).take(3).collect();
    let install = if missing.is_empty() { None } else { Some(format!("{CLI} install 3d:{}", missing.join(","))) };
    let total = found.len();
    let rows: Vec<Value> = found.into_iter().map(|(_, row)| row).take(40).collect();
    let mut result = answer(json!({ "found": total, "assets": rows }))?;
    if let Some(install) = install {
        result.insert("install".into(), json!(install));
    }
    if total == 0 {
        result.insert("note".into(), json!(format!("Nothing matches. Kinds: model, texture, hdri, person, motion. See everything of one kind with {CLI} 3d assets model.")));
    }
    Ok(result)
}

// The set of a turntable and a title: a floor and backdrop in exactly the asked color, a real studio for shiny
// things to mirror, a key light, tall strips that draw bright edges down both sides, and a light from behind.
const STUDIO: &str = r##"
def studio(color):
    light = kit._luminance(hex_color(color))
    power = 1 - 0.8 * light  # on white, white things need shade to show
    hdri("studio", 0.3 * power, see=color)
    ground(color, reflect=0.8, shadow_only=light > 0.4)  # a light backdrop runs on without a horizon
    softbox((-4, -4.5, 4.5), (0, 0, 0.9), 420 * power, 2.5, color="#FFF4E8", spread=120)
    for side in (-1, 1):
        softbox((4.2 * side, 1.2, 2.6), (0, 0, 1), 260 * power, 0.5, 4.5, spread=100)
    softbox((0, 4, 5), (0, 0, 1), 260 * power, 3, 1)
"##;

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

// A color (a name, rgb() or hex, as brand files and flags allow) as the "#RRGGBB" Python string Blender's kit reads.
fn python_color(value: &str) -> Result<String> {
    let [r, g, b, _] = color_rgba(value)?;
    Ok(python_string(&format!("#{r:02X}{g:02X}{b:02X}")))
}

/// A model (.glb, .obj, .fbx, .stl) turning on a stand. background default "#101213" (the brand background, like
/// the 3D title), turns default 1. For products, characters, generated models.
pub fn turntable(model: &str, output: &str, options: &RenderOptions, background: Option<&str>, turns: f64) -> Result<Answer> {
    require_file(model)?;
    let background = python_color(background.unwrap_or(&default_brand().colors.background))?;
    let model = python_string(&path_string(std::path::absolute(model)?));
    let degrees = 360.0 * turns;
    let code = format!(
        r#"
model = load({model}, size=2.0)
{STUDIO}
studio({background})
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
    let color = python_color(title.color.as_deref().unwrap_or(&brand.colors.primary))?;
    let background = python_color(title.background.as_deref().unwrap_or(&brand.colors.background))?;
    // The brand's text color, unless it would vanish into the background (white on white).
    let light = |color: &str| color_rgba(color.trim_matches('"')).map(|[r, g, b, _]| 0.2126 * r as f64 + 0.7152 * g as f64 + 0.0722 * b as f64);
    let mut sub_color = python_color(&brand.colors.text)?;
    if (light(&sub_color)? - light(&background)?).abs() < 60.0 {
        sub_color = python_string(if light(&background)? > 127.0 { "#16161C" } else { "#FFFFFF" });
    }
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
    letter_outlines(&title.text, &font, 700)?; // says what is missing before Blender starts
    let (text, font) = (python_string(&title.text), python_string(&font));
    let subtitle = match &title.subtitle {
        Some(subtitle) if !subtitle.trim().is_empty() => {
            letter_outlines(subtitle, &sub_font, 500)?;
            format!(
                r##"
sub = text3d({}, size=0.32 * scale, depth=0.04, bevel=0.005, font={}, weight=500,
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
{STUDIO}
studio({background})
cam = camera(location=(0, -9, 1.6), target=(0, 0, 1.1), lens=50)
keyframe(cam, "location", {{1: (0, -9, 1.6), FRAMES: (0, -7.6, 1.35)}})

title = text3d({text}, size=1.4, depth=0.35, bevel=0.03, font={font},
               material=material({color}, metal=0.45, rough=0.22, coat=0.5))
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
        engine: a.flag_string("engine"),
        samples: a.number("samples")?,
        draft: a.is_true("draft"),
        transparent: a.is_true("transparent"),
        passes: a.flag("passes").unwrap_or("").split(',').map(|p| p.trim().to_lowercase()).filter(|p| !p.is_empty()).collect(),
    })
}

const RENDER_FLAGS: &str = "[--width 1920] [--height 1080] [--fps 30] [--engine cycles|eevee] [--samples N] [--draft] [--transparent]";

pub fn commands() -> Commands {
    Commands::from([
        (
            "render",
            Command::new(format!("render <scene.py> <output.mp4|.mov|.webm|.png> [--duration 4] [--frame 1] {RENDER_FLAGS} [--passes clay,depth,normal,mask,pose]  (needs Blender)"), |a| {
                let (input, output) = in_out(a)?;
                render(&input, &output, &render_flags(a, 4.0)?)
            }),
        ),
        (
            "check",
            Command::new(format!("check <scene.py> <output.png> [--duration 4] {RENDER_FLAGS}  (one sheet of the shot, the placement report, and how long the render will take)"), |a| {
                let (input, output) = in_out(a)?;
                check(&input, &output, &render_flags(a, 4.0)?)
            }),
        ),
        (
            "assets",
            Command::new("assets [words]  (CC0 and MIT things for scenes: \"chair\", \"wood\", \"hdri sunset\", \"person\")", |a| assets(&a.positional.join(" "))),
        ),
        (
            "turntable",
            Command::new(format!("turntable <model.glb|.gltf|.obj|.fbx|.stl|.ply> <output.mp4|.mov|.webm|.png> [--duration 6] [--turns 1] [--background \"#101213\"] {RENDER_FLAGS}"), |a| {
                let (input, output) = in_out(a)?;
                turntable(&input, &output, &render_flags(a, 6.0)?, a.flag("background"), optional_number_flag(a, "turns", 1.0)?)
            }),
        ),
        (
            "title",
            Command::new(
                format!(
                    "title <output.mp4|.png> --text \"TITLE\" [--subtitle \"...\"] [--color \"#D8362A\"] [--background \"#101213\"] [--font \"Bebas Neue\"] [--brand brand.json] [--duration 4] [--frame 60] {RENDER_FLAGS}"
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
