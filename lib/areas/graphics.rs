//! Graphics: titles, lower thirds, counters, captions and `canvas` (agent-written JavaScript draw modules, run in
//! QuickJS with a Canvas 2D-style API over Skia). Chrome (optional) is only for HTML pages: render and still,
//! driven over the DevTools protocol (tungstenite WebSocket) with a virtual clock.
//!
//! SKELETON: every `todo!()` is to be filled in from areas/graphics.ts. Signatures are what the other areas use.
//! Done already (doctor and the tests need them): headless_shell_in, find_chrome.

use crate::core::shared::*;
use std::path::Path;

// ---------- Chrome ----------

// Where Chrome (or Edge, which speaks the same DevTools protocol) is installed on Windows.
fn windows_chromes() -> Vec<String> {
    let roots = ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"].iter().filter_map(|name| std::env::var(name).ok().filter(|v| !v.is_empty()));
    roots
        .flat_map(|root| {
            let root = Path::new(&root).to_path_buf();
            [
                root.join("Google").join("Chrome").join("Application").join("chrome.exe"),
                root.join("Chromium").join("Application").join("chrome.exe"),
                root.join("Microsoft").join("Edge").join("Application").join("msedge.exe"),
            ]
        })
        .map(path_string)
        .collect()
}

/// The headless Chrome program inside a folder made by `install browser` (chrome-headless-shell, .exe on Windows).
/// It sits inside folders of the same name, so only files count.
pub fn headless_shell_in(folder: &str) -> Option<String> {
    fn search(folder: &Path) -> Option<std::path::PathBuf> {
        let mut entries: Vec<_> = std::fs::read_dir(folder).ok()?.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in &entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            if (name == "chrome-headless-shell" || name == "chrome-headless-shell.exe") && entry.path().is_file() {
                return Some(entry.path());
            }
        }
        entries.iter().filter(|e| e.path().is_dir()).find_map(|e| search(&e.path()))
    }
    search(Path::new(folder)).map(path_string)
}

/// Find a Chrome or Chromium to render with: $JOEDIT_CHROME, the usual app folders, the PATH, or `install browser`.
pub fn find_chrome() -> Result<String> {
    let mut paths = vec![
        std::env::var("JOEDIT_CHROME").unwrap_or_default(),
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome".to_string(),
        "/Applications/Chromium.app/Contents/MacOS/Chromium".to_string(),
    ];
    if cfg!(windows) {
        paths.extend(windows_chromes());
    }
    if let Some(found) = paths.into_iter().find(|p| !p.is_empty() && Path::new(p).exists()) {
        return Ok(found);
    }
    if !cfg!(windows) {
        for name in ["google-chrome", "google-chrome-stable", "chromium", "chromium-browser"] {
            if has_program(name) {
                return Ok(name.to_string());
            }
        }
    }
    // A headless Chrome downloaded with: joedit install browser
    if let Some(shell) = headless_shell_in(&path_string(ASSETS.join("browser"))) {
        return Ok(shell);
    }
    bail!("Graphics needs Chrome. Install Google Chrome, or run: {CLI} install browser")
}

/// An HTML page open in Chrome (see `with_page`). The graphics port adds the DevTools connection and session.
#[non_exhaustive]
pub struct Page {}

impl Page {
    /// Move the page's virtual clock to `time` seconds (animations, timers and requestAnimationFrame follow it).
    pub fn seek(&mut self, time: f64) -> Result<()> {
        let _ = time;
        todo!("graphics::Page::seek")
    }

    /// Run JavaScript in the page and return its (JSON) result.
    pub fn evaluate(&mut self, expression: &str) -> Result<Value> {
        let _ = expression;
        todo!("graphics::Page::evaluate")
    }

    /// A screenshot of the page: format "png" or "jpeg".
    pub fn screenshot(&mut self, format: &str) -> Result<Vec<u8>> {
        let _ = format;
        todo!("graphics::Page::screenshot")
    }
}

/// How a page is opened. data: window.joedit.data; audio: window.joedit.audio (beats and loudness).
#[derive(Debug, Clone, Default)]
pub struct PageOptions {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub duration: f64,
    pub transparent: bool,
    pub data: Option<Value>,
    pub audio: Option<Value>,
}

/// Open an HTML file in Chrome at the given size, run `work`, then close everything.
pub fn with_page<T>(file: &str, options: &PageOptions, work: impl FnOnce(&mut Page) -> Result<T>) -> Result<T> {
    let _ = (file, options, work);
    todo!("graphics::with_page")
}

/// How a page or drawing is rendered. Defaults: 1920x1080, 30 fps. audio: a sound file (the page gets its beats
/// and loudness, and the video gets the sound). brand: for canvas drawings and templates.
#[derive(Debug, Clone, Default)]
pub struct RenderOptions {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fps: Option<f64>,
    pub duration: f64,
    pub transparent: bool,
    pub data: Option<Value>,
    pub audio: Option<String>,
    pub brand: Option<Brand>,
}

/// How many frames were drawn.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Drawn {
    pub frames: u32,
}

/// Render an HTML page (with its animations) to a video.
pub fn render(file: &str, output: &str, options: &RenderOptions) -> Result<Drawn> {
    let _ = (file, output, options);
    todo!("graphics::render")
}

/// Save one frame of an HTML page as a picture (options.duration 0 = max(time, 1)).
pub fn still(file: &str, output: &str, time: f64, options: &RenderOptions) -> Result<()> {
    let _ = (file, output, time, options);
    todo!("graphics::still")
}

/// What `draw_frames` draws: size, frame rate, length, see-through, and a sound to add.
#[derive(Debug, Clone, Default)]
pub struct FrameSize {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub duration: f64,
    pub transparent: bool,
    pub audio: Option<String>,
}

/// Draw every frame of a video with Skia, or one picture (at still_time) when the output is .png/.jpg/.webp.
/// `draw(canvas, time)` draws one frame on a cleared canvas.
pub fn draw_frames(output: &str, size: &FrameSize, draw: &mut dyn FnMut(&skia_safe::Canvas, f64) -> Result<()>, still_time: f64) -> Result<Drawn> {
    let _ = (output, size, draw, still_time);
    todo!("graphics::draw_frames")
}

// ---------- Built-in templates ----------

/// Options for title, lower third and counter. Defaults: 1920x1080, 30 fps, joEdit's brand.
#[derive(Debug, Clone, Default)]
pub struct TemplateOptions {
    pub text: String,
    pub subtitle: Option<String>,
    pub duration: Option<f64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fps: Option<f64>,
    pub transparent: bool,
    pub brand: Option<Brand>,
}

/// An animated title card (big text and an optional subtitle).
pub fn title(output: &str, options: &TemplateOptions) -> Result<Drawn> {
    let _ = (output, options);
    todo!("graphics::title")
}

/// A see-through name and role bar for the lower part of the frame.
pub fn lower_third(output: &str, options: &TemplateOptions) -> Result<Drawn> {
    let _ = (output, options);
    todo!("graphics::lower_third")
}

/// The counter's own options: counts from `from` (default 0) to `to`, with an optional prefix and suffix.
#[derive(Debug, Clone, Default)]
pub struct CounterOptions {
    pub from: Option<f64>,
    pub to: f64,
    pub prefix: Option<String>,
    pub suffix: Option<String>,
}

/// An animated number counting up, with a label (options.text).
pub fn counter(output: &str, options: &TemplateOptions, count: &CounterOptions) -> Result<Drawn> {
    let _ = (output, options, count);
    todo!("graphics::counter")
}

/// Options for `canvas`: size, length, data (info.data), a sound (info.audio: beats and levels), the moment for a
/// still picture (time), and the brand (info.brand).
#[derive(Debug, Clone, Default)]
pub struct CanvasOptions {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub duration: f64,
    pub transparent: bool,
    pub data: Option<Value>,
    pub audio: Option<String>,
    pub time: Option<f64>,
    pub brand: Option<Brand>,
}

/// Run an agent-written draw module (JavaScript, default export draw(ctx, t, info)) for every frame.
pub fn canvas(script: &str, output: &str, options: &CanvasOptions) -> Result<Drawn> {
    let _ = (script, output, options);
    todo!("graphics::canvas")
}

// ---------- Captions ----------

/// How burned-in captions look.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CaptionStyle {
    #[default]
    Karaoke,
    Pop,
    Bold,
    Minimal,
}

impl CaptionStyle {
    /// "karaoke", "pop", "bold" or "minimal".
    pub fn parse(name: &str) -> Result<CaptionStyle> {
        Ok(match name {
            "karaoke" => CaptionStyle::Karaoke,
            "pop" => CaptionStyle::Pop,
            "bold" => CaptionStyle::Bold,
            "minimal" => CaptionStyle::Minimal,
            other => bail!("Unknown caption style \"{other}\". Styles: karaoke, pop, bold, minimal"),
        })
    }
}

/// A word on screen (a transcript word, with the speaker when known).
pub type CaptionWord = crate::areas::listen::Word;

/// Options for `captions_overlay`. speaker_colors: a color per speaker.
#[derive(Debug, Clone, Default)]
pub struct CaptionsOverlayOptions {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub duration: f64,
    pub style: Option<CaptionStyle>,
    pub position: Option<String>,
    pub brand: Option<Brand>,
    pub speaker_colors: bool,
}

/// How many caption groups were drawn.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct CaptionGroups {
    pub groups: usize,
}

/// A see-through video of animated captions for these words, to lay over a video.
pub fn captions_overlay(words: &[CaptionWord], output: &str, options: &CaptionsOverlayOptions) -> Result<CaptionGroups> {
    let _ = (words, output, options);
    todo!("graphics::captions_overlay")
}

// ---------- Commands ----------

// The size, frame rate, see-through and brand flags.
fn size_flags(a: &Args) -> Result<(u32, u32, f64, bool, Brand)> {
    Ok((
        optional_number_flag(a, "width", 1920.0)? as u32,
        optional_number_flag(a, "height", 1080.0)? as u32,
        optional_number_flag(a, "fps", 30.0)?,
        a.is_true("transparent"),
        load_brand(a.flag("brand"))?,
    ))
}

// The --data file, read as JSON.
fn data_flag(a: &Args) -> Result<Option<Value>> {
    a.flag("data").map(read_json).transpose()
}

// The output path for commands that only make something (no input file).
fn output_arg(a: &Args) -> Result<String> {
    if a.arg(0).is_empty() {
        bail!("Missing output path.");
    }
    Ok(a.arg(0).to_string())
}

// Template options from the size flags.
fn template_options(a: &Args, text: String, duration: f64) -> Result<TemplateOptions> {
    let (width, height, fps, transparent, brand) = size_flags(a)?;
    Ok(TemplateOptions { text, subtitle: a.flag_string("subtitle"), duration: Some(duration), width: Some(width), height: Some(height), fps: Some(fps), transparent, brand: Some(brand) })
}

const SIZE: &str = "[--width 1920] [--height 1080] [--fps 30]";

pub fn commands() -> Commands {
    Commands::from([
        (
            "render",
            Command::new(format!("render <page.html> <output.mp4|.mov|.webm|.gif> --duration S {SIZE} [--transparent] [--data file.json] [--audio sound]"), |a| {
                let (input, output) = in_out(a)?;
                let (width, height, fps, transparent, brand) = size_flags(a)?;
                let options = RenderOptions {
                    width: Some(width),
                    height: Some(height),
                    fps: Some(fps),
                    duration: number_flag(a, "duration")?,
                    transparent,
                    data: data_flag(a)?,
                    audio: a.flag_string("audio"),
                    brand: Some(brand),
                };
                answer(render(&input, &output, &options)?)
            }),
        ),
        (
            "still",
            Command::new("still <page.html> <output.png> --time S [--width 1920] [--height 1080] [--transparent] [--data file.json]", |a| {
                let (input, output) = in_out(a)?;
                let (width, height, fps, transparent, brand) = size_flags(a)?;
                let options = RenderOptions { width: Some(width), height: Some(height), fps: Some(fps), duration: 0.0, transparent, data: data_flag(a)?, audio: None, brand: Some(brand) };
                still(&input, &output, number_flag(a, "time")?, &options)?;
                answer(())
            }),
        ),
        (
            "canvas",
            Command::new(
                format!(
                    "canvas <draw.mjs> <output.mp4|.mov|.png> --duration S {SIZE} [--transparent] [--data file.json] [--audio sound] [--time S] [--brand brand.json]  (your own Skia drawing code, no browser; --time: the moment for a .png)"
                ),
                |a| {
                    let (input, output) = in_out(a)?;
                    let (width, height, fps, transparent, brand) = size_flags(a)?;
                    let options = CanvasOptions {
                        width,
                        height,
                        fps,
                        duration: optional_number_flag(a, "duration", 1.0)?,
                        transparent,
                        data: data_flag(a)?,
                        audio: a.flag_string("audio"),
                        time: Some(optional_number_flag(a, "time", 0.0)?),
                        brand: Some(brand),
                    };
                    answer(canvas(&input, &output, &options)?)
                },
            ),
        ),
        (
            "title",
            Command::new(format!("title <output.mp4|.png> --text \"Big title\" [--subtitle \"...\"] [--duration 4] [--brand brand.json] [--transparent] {SIZE}"), |a| {
                let options = template_options(a, string_flag(a, "text")?, optional_number_flag(a, "duration", 4.0)?)?;
                answer(title(&output_arg(a)?, &options)?)
            }),
        ),
        (
            "lower-third",
            Command::new(format!("lower-third <output.mov|.png> --text \"Name\" [--subtitle \"Role\"] [--duration 5] [--brand brand.json] {SIZE}  (see-through)"), |a| {
                let mut options = template_options(a, string_flag(a, "text")?, optional_number_flag(a, "duration", 5.0)?)?;
                options.transparent = true;
                answer(lower_third(&output_arg(a)?, &options)?)
            }),
        ),
        (
            "counter",
            Command::new(
                format!("counter <output.mp4|.png> --to N [--from 0] [--text \"label\"] [--prefix \"$\"] [--suffix \"%\"] [--duration 3] [--brand brand.json] [--transparent] {SIZE}"),
                |a| {
                    let options = template_options(a, a.flag("text").unwrap_or("").to_string(), optional_number_flag(a, "duration", 3.0)?)?;
                    let count = CounterOptions {
                        from: Some(optional_number_flag(a, "from", 0.0)?),
                        to: number_flag(a, "to")?,
                        prefix: a.flag_string("prefix"),
                        suffix: a.flag_string("suffix"),
                    };
                    answer(counter(&output_arg(a)?, &options, &count)?)
                },
            ),
        ),
    ])
}
