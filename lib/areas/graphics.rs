//! Graphics: titles, lower thirds, counters, captions and `canvas` (agent-written JavaScript draw modules, run in
//! QuickJS with a Canvas 2D API over Skia). Chrome (optional) is only for HTML pages: render and still,
//! driven over the DevTools protocol (tungstenite WebSocket) with a virtual clock.
//! joEdit controls the page's clock, so every frame is exact and repeatable.

use crate::areas::listen;
use crate::core::shared::*;
use rquickjs::loader::ImportAttributes;
use rquickjs::module::Declared;
use rquickjs::prelude::Rest;
use rquickjs::{ArrayBuffer, Ctx, Function, Object, Value as JsValue};
use skia_safe::canvas::{SaveLayerRec, SrcRectConstraint};
use skia_safe::path::AddPathMode;
use skia_safe::textlayout::{Paragraph, ParagraphBuilder, ParagraphStyle};
use skia_safe::{
    BlendMode, Canvas, ClipOp, Color, Color4f, ColorMatrix, CubicResampler, FilterMode, FontStyle, Image, ImageFilter, Matrix, MipmapMode, Paint,
    PaintCap, PaintJoin, PaintStyle, Path as SkPath, PathBuilder, PathEffect, PathFillType, RRect, Rect, SamplingOptions, Shader, Surface,
    TileMode, Vector, color_filters, gradient, image_filters,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command as Process, Stdio};
use std::rc::Rc;
use std::sync::{LazyLock, mpsc};
use std::time::{Duration, Instant};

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

type Socket = tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<TcpStream>>;

// A hidden Chrome and its DevTools connection (a WebSocket). Dropping it closes Chrome.
struct Chrome {
    process: Child,
    socket: Socket,
    last_id: u64,
    loaded: bool, // the page finished loading (Page.loadEventFired arrived)
}

// The last part of a log, for error messages.
fn tail(text: &str, chars: usize) -> String {
    let count = text.chars().count();
    text.chars().skip(count.saturating_sub(chars)).collect::<String>().trim().to_string()
}

// Start a hidden Chrome and connect to it with the DevTools protocol (a WebSocket).
fn open_chrome(profile: &Path) -> Result<Chrome> {
    let mut process = Process::new(find_chrome()?)
        .args([
            "--headless=new".to_string(),
            "--remote-debugging-port=0".to_string(),
            format!("--user-data-dir={}", path_string(profile)),
            "--hide-scrollbars".to_string(),
            "--no-first-run".to_string(),
            "--no-default-browser-check".to_string(),
            "--mute-audio".to_string(),
            "--allow-file-access-from-files".to_string(),
            "about:blank".to_string(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| anyhow!("Could not start Chrome: {error}"))?;
    // Chrome prints the address to connect to on stderr. A thread keeps reading it, so Chrome never waits on a full pipe.
    let stderr = process.stderr.take().context("Chrome has no stderr")?;
    let (lines, received) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(std::result::Result::ok) {
            let _ = lines.send(line);
        }
    });
    let pattern = regex::Regex::new(r"DevTools listening on (ws://\S+)")?;
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut log = String::new();
    let address = loop {
        match received.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(line) => {
                if let Some(found) = pattern.captures(&line) {
                    break found[1].to_string();
                }
                log.push_str(&line);
                log.push('\n');
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let _ = process.kill();
                let _ = process.wait();
                bail!("Chrome did not start: {}", tail(&log, 300));
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let _ = process.wait();
                bail!("Chrome stopped: {}", tail(&log, 300));
            }
        }
    };
    // Screenshots are big messages: no size limits.
    let config = tungstenite::protocol::WebSocketConfig::default().max_message_size(None).max_frame_size(None);
    match tungstenite::client::connect_with_config(address.as_str(), Some(config), 3) {
        Ok((socket, _)) => Ok(Chrome { process, socket, last_id: 0, loaded: false }),
        Err(error) => {
            let _ = process.kill();
            let _ = process.wait();
            bail!("Could not connect to Chrome: {error}")
        }
    }
}

impl Chrome {
    // The next message from Chrome (a reply or an event). Notes when the page has loaded.
    fn next_message(&mut self) -> Result<Value> {
        loop {
            let message = self.socket.read().map_err(|error| anyhow!("Chrome stopped answering: {error}"))?;
            let tungstenite::Message::Text(text) = message else { continue };
            let message: Value = serde_json::from_str(text.as_str())?;
            if message["method"] == "Page.loadEventFired" {
                self.loaded = true;
            }
            return Ok(message);
        }
    }

    // Send a DevTools command and wait for its reply (each request gets a number; the reply has the same number).
    fn send(&mut self, method: &str, params: Value, session: Option<&str>) -> Result<Value> {
        self.last_id += 1;
        let id = self.last_id;
        let mut request = json!({ "id": id, "method": method, "params": params });
        if let Some(session) = session {
            request["sessionId"] = json!(session);
        }
        self.socket.send(tungstenite::Message::text(request.to_string())).map_err(|error| anyhow!("Chrome: {error}"))?;
        loop {
            let reply = self.next_message()?;
            if reply["id"] != id {
                continue;
            }
            if let Some(error) = reply.get("error") {
                bail!("Chrome: {}", error["message"].as_str().unwrap_or("unknown error"));
            }
            return Ok(reply["result"].clone());
        }
    }

    // Wait until the page has loaded.
    fn wait_for_load(&mut self) -> Result<()> {
        while !self.loaded {
            self.next_message()?;
        }
        Ok(())
    }
}

impl Drop for Chrome {
    // Close Chrome and wait until it has really stopped (so its temporary files can be deleted).
    fn drop(&mut self) {
        let _ = self.socket.close(None);
        let _ = self.socket.flush();
        let _ = self.process.kill();
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && matches!(self.process.try_wait(), Ok(None)) {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

// A file's address for Chrome: file:///..., with spaces and other special characters escaped
// (Windows: file:///C:/...).
fn file_url(path: impl AsRef<Path>) -> Result<String> {
    let mut text = path_string(std::path::absolute(path)?).replace('\\', "/");
    if !text.starts_with('/') {
        text.insert(0, '/');
    }
    let mut url = String::from("file://");
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/:".contains(&byte) {
            url.push(byte as char);
        } else {
            url.push_str(&format!("%{byte:02X}"));
        }
    }
    Ok(url)
}

// Script added to every page before it loads. It replaces the page's clock with one joEdit controls,
// and adds the fonts that come with joEdit.
fn clock_script(info: &Value) -> String {
    let font_faces: String = FONT_FAMILIES
        .iter()
        .filter(|(file, _)| FONTS.join(file).exists())
        .filter_map(|(file, family)| Some(format!("@font-face{{font-family:'{family}';src:url('{}')}}", file_url(FONTS.join(file)).ok()?)))
        .collect();
    let info = json_text(info);
    let font_faces = json_text(&font_faces);
    format!(
        r#"(() => {{
    let now = 0, queue = [], nextId = 1;
    const start = 1700000000000;
    window.requestAnimationFrame = (cb) => {{ const id = nextId++; queue.push([id, cb]); return id; }};
    window.cancelAnimationFrame = (id) => {{ queue = queue.filter((q) => q[0] !== id); }};
    performance.now = () => now;
    Date.now = () => start + now;
    window.joedit = Object.assign({{ time: 0 }}, {info});
    window.__joeditSeek = async (t) => {{
      now = t * 1000;
      window.joedit.time = t;
      const callbacks = queue; queue = [];
      for (const [, cb] of callbacks) cb(now);
      for (const a of document.getAnimations()) {{ a.pause(); a.currentTime = now; }}
      if (window.gsap) window.gsap.globalTimeline.seek(t);
      for (const v of document.querySelectorAll('video')) {{
        v.pause();
        if (Math.abs(v.currentTime - t) > 0.001) await new Promise((r) => {{ v.onseeked = r; v.currentTime = Math.min(t, v.duration || t); }});
      }}
      if (window.joedit.render) await window.joedit.render(t);
    }};
    document.addEventListener('DOMContentLoaded', () => {{
      const style = document.createElement('style');
      style.textContent = {font_faces};
      document.head.prepend(style);
    }});
  }})();"#
    )
}

/// An HTML page open in Chrome (see `with_page`): its DevTools connection and session.
#[non_exhaustive]
pub struct Page {
    chrome: Chrome,
    session: String,
}

impl Page {
    // A DevTools command for this page.
    fn send(&mut self, method: &str, params: Value) -> Result<Value> {
        self.chrome.send(method, params, Some(&self.session))
    }

    /// Move the page's virtual clock to `time` seconds (animations, timers and requestAnimationFrame follow it).
    pub fn seek(&mut self, time: f64) -> Result<()> {
        self.evaluate(&format!("window.__joeditSeek({time})"))?;
        Ok(())
    }

    /// Run JavaScript in the page and return its (JSON) result.
    pub fn evaluate(&mut self, expression: &str) -> Result<Value> {
        let reply = self.send("Runtime.evaluate", json!({ "expression": expression, "awaitPromise": true, "returnByValue": true }))?;
        if let Some(details) = reply.get("exceptionDetails") {
            let text = details["exception"]["description"].as_str().or(details["text"].as_str()).unwrap_or("unknown error");
            bail!("Page error: {text}");
        }
        Ok(reply["result"]["value"].clone())
    }

    /// A screenshot of the page: format "png" or "jpeg".
    pub fn screenshot(&mut self, format: &str) -> Result<Vec<u8>> {
        use base64::Engine;
        let params = if format == "png" { json!({ "format": format }) } else { json!({ "format": format, "quality": 92 }) };
        let shot = self.send("Page.captureScreenshot", params)?;
        let data = shot["data"].as_str().context("Chrome sent no screenshot.")?;
        Ok(base64::engine::general_purpose::STANDARD.decode(data)?)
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
    require_file(file)?;
    let profile = make_temp_dir("joedit-chrome-")?;
    // The page (and Chrome with it) is closed at the end of this line, before its profile is deleted.
    let result = open_page(file, options, &profile).and_then(|mut page| work(&mut page));
    remove_folder(&profile);
    result
}

// Start Chrome, open the page at the given size with joEdit's clock, and wait until it has loaded.
fn open_page(file: &str, options: &PageOptions, profile: &Path) -> Result<Page> {
    let mut chrome = open_chrome(profile)?;
    let target = chrome.send("Target.createTarget", json!({ "url": "about:blank" }), None)?;
    let attached = chrome.send("Target.attachToTarget", json!({ "targetId": target["targetId"], "flatten": true }), None)?;
    let session = attached["sessionId"].as_str().context("Chrome opened no page.")?.to_string();
    let mut page = Page { chrome, session };

    page.send("Page.enable", json!({}))?;
    page.send("Emulation.setDeviceMetricsOverride", json!({ "width": options.width, "height": options.height, "deviceScaleFactor": 1, "mobile": false }))?;
    if options.transparent {
        page.send("Emulation.setDefaultBackgroundColorOverride", json!({ "color": { "r": 0, "g": 0, "b": 0, "a": 0 } }))?;
    }
    // window.joedit: what the page knows (data and audio only when given, like JavaScript's undefined).
    let mut info = json!({ "width": options.width, "height": options.height, "fps": options.fps, "duration": options.duration });
    if let Some(data) = &options.data {
        info["data"] = data.clone();
    }
    if let Some(audio) = &options.audio {
        info["audio"] = audio.clone();
    }
    page.send("Page.addScriptToEvaluateOnNewDocument", json!({ "source": clock_script(&info) }))?;
    page.chrome.loaded = false;
    let navigated = page.send("Page.navigate", json!({ "url": file_url(file)? }))?;
    if let Some(error) = navigated["errorText"].as_str() {
        bail!("Chrome could not open {file}: {error}");
    }
    page.chrome.wait_for_load()?;
    // Wait until the page, its pictures and its fonts have loaded.
    page.evaluate("new Promise((r) => document.readyState === 'complete' ? r() : addEventListener('load', () => r()))")?;
    page.evaluate("document.fonts.ready.then(() => true)")?;
    Ok(page)
}

// ---------- Rendering ----------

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

// For audio-reactive pages and drawings: the beats and a loudness value (0..1) for every frame.
#[derive(Debug, Clone, Serialize)]
struct SoundInfo {
    bpm: f64,
    beats: Vec<f64>,
    levels: Vec<f64>,
}

fn sound_info(sound: &str, fps: f64) -> Result<SoundInfo> {
    let beat = listen::beats(sound, 4)?;
    Ok(SoundInfo { bpm: beat.bpm, beats: beat.beats, levels: listen::levels(sound, fps)? })
}

/// Render an HTML page (with its animations) to a video, frame by frame.
pub fn render(file: &str, output: &str, options: &RenderOptions) -> Result<Drawn> {
    let width = options.width.unwrap_or(1920);
    let height = options.height.unwrap_or(1080);
    let fps = options.fps.unwrap_or(30.0);
    let transparent = options.transparent;
    let frames = js_round(options.duration * fps).max(1.0) as u32;
    let audio = options.audio.as_deref().map(|sound| sound_info(sound, fps)).transpose()?;

    // Chrome's screenshots go straight into ffmpeg: JPEG when opaque (fast), PNG when see-through.
    let format = if transparent { "png" } else { "jpeg" };
    let mut args = strings!["-hide_banner", "-loglevel", "error", "-y", "-f", "image2pipe", "-framerate", fps, "-c:v", if transparent { "png" } else { "mjpeg" }, "-i", "-"];
    if let Some(sound) = &options.audio {
        args.extend(strings!["-i", sound, "-map", "0:v", "-map", "1:a:0", "-c:a", "aac", "-shortest"]);
    }
    // Most video formats need an even width and height.
    if !output.ends_with(".gif") {
        args.extend(strings!["-vf", "scale=trunc(iw/2)*2:trunc(ih/2)*2"]);
    }
    args.extend(video_encoder(output, transparent, false));
    args.push(output.to_string());
    let mut encoder = Process::new(FFMPEG.as_str())
        .args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| anyhow!("ffmpeg failed: {error}"))?;
    let mut stderr = encoder.stderr.take();
    let errors = std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(stderr) = stderr.as_mut() {
            let _ = std::io::Read::read_to_string(stderr, &mut text);
        }
        text
    });
    let mut stdin = encoder.stdin.take();

    let page_options = PageOptions {
        width,
        height,
        fps,
        duration: options.duration,
        transparent,
        data: options.data.clone(),
        audio: audio.as_ref().map(serde_json::to_value).transpose()?,
    };
    let drawn = with_page(file, &page_options, |page| {
        for n in 0..frames {
            page.seek(f64::from(n) / fps)?;
            let image = page.screenshot(format)?;
            // Writing waits while ffmpeg is busy, so memory does not fill up. It fails if ffmpeg stopped (its error says why).
            if stdin.as_mut().is_some_and(|pipe| pipe.write_all(&image).is_err()) {
                break;
            }
        }
        Ok(())
    });
    drop(stdin);
    if drawn.is_err() {
        let _ = encoder.kill();
    }
    let status = encoder.wait()?;
    let errors = errors.join().unwrap_or_default();
    drawn?;
    if !status.success() {
        bail!("ffmpeg failed: {}", errors.trim());
    }
    Ok(Drawn { frames })
}

/// Save one frame of an HTML page as a picture (options.duration 0 = max(time, 1)). Quick way to look at an
/// animation at a moment.
pub fn still(file: &str, output: &str, time: f64, options: &RenderOptions) -> Result<()> {
    let duration = if options.duration > 0.0 { options.duration } else { time.max(1.0) };
    let page_options = PageOptions {
        width: options.width.unwrap_or(1920),
        height: options.height.unwrap_or(1080),
        fps: options.fps.unwrap_or(30.0),
        duration,
        transparent: options.transparent,
        data: options.data.clone(),
        audio: None,
    };
    with_page(file, &page_options, |page| {
        page.seek(time)?;
        fs::write(output, page.screenshot("png")?)?;
        Ok(())
    })
}

// ---------- The Canvas 2D context: the browser's drawing API, drawn by Skia ----------
// Titles, captions and the agent's own canvas code all draw through it, so they look the same.

// What fills and strokes paint with: a color, or a gradient or pattern made by the script (by id).
#[derive(Clone, Copy)]
enum Ink {
    Color(Color),
    Gradient(u32),
    Pattern(u32),
}

// A gradient made by createLinearGradient (x0 y0 x1 y1), createRadialGradient (x0 y0 r0 x1 y1 r1)
// or createConicGradient (angle x y), with its color stops.
struct Gradient {
    kind: String,
    numbers: Vec<f32>,
    stops: Vec<(f32, Color)>,
}

impl Gradient {
    fn shader(&self) -> Option<Shader> {
        if self.stops.is_empty() {
            return None;
        }
        // Stops in order of offset (stops at the same offset keep the order they were added in).
        let mut stops = self.stops.clone();
        stops.sort_by(|a, b| a.0.total_cmp(&b.0));
        if stops.len() == 1 {
            stops.push(stops[0]);
        }
        let colors: Vec<Color4f> = stops.iter().map(|s| Color4f::from(s.1)).collect();
        let positions: Vec<f32> = stops.iter().map(|s| s.0).collect();
        let gradient = gradient::Gradient::new(gradient::Colors::new(&colors, Some(&positions), TileMode::Clamp, None), gradient::Interpolation::from_flags(0));
        let n = |i: usize| self.numbers.get(i).copied().unwrap_or(0.0);
        match self.kind.as_str() {
            "linear" => gradient::shaders::linear_gradient(((n(0), n(1)), (n(2), n(3))), &gradient, None),
            "radial" => gradient::shaders::two_point_conical_gradient(((n(0), n(1)), n(2)), ((n(3), n(4)), n(5)), &gradient, None),
            _ => {
                // Conic: starts at the angle (0 = pointing right) and goes clockwise.
                let turn = Matrix::rotate_deg_pivot(n(0).to_degrees(), (n(1), n(2)));
                gradient::shaders::sweep_gradient((n(1), n(2)), (0.0, 360.0), &gradient, Some(&turn))
            }
        }
    }
}

// A pattern made by createPattern: a picture, repeated or not.
struct Pattern {
    image: Image,
    tiles: (TileMode, TileMode),
}

// A font: families (the first one found wins, then Inter), size in pixels, weight and slant.
#[derive(Clone)]
struct Font {
    families: Vec<String>,
    size: f32,
    weight: i32,
    italic: bool,
}

impl Font {
    fn from_style(style: &TextStyle) -> Font {
        Font {
            families: vec![style.font.clone().unwrap_or_else(|| "Inter".to_string())],
            size: style.size.unwrap_or(48.0) as f32,
            weight: style.weight.as_ref().map(Weight::value).unwrap_or(700),
            italic: style.italic == Some(true),
        }
    }

    fn skia_style(&self) -> FontStyle {
        let slant = if self.italic { skia_safe::font_style::Slant::Italic } else { skia_safe::font_style::Slant::Upright };
        FontStyle::new(self.weight.into(), skia_safe::font_style::Width::NORMAL, slant)
    }

    // The families to look in, with Inter (joEdit's default font) last.
    fn family_list(&self) -> Vec<&str> {
        let mut families: Vec<&str> = self.families.iter().map(String::as_str).collect();
        families.push("Inter");
        families
    }

    // The Skia font for this font (the first family found), to read its metrics.
    fn skia_font(&self) -> Option<skia_safe::Font> {
        let typeface = font_collection().find_typefaces(&self.family_list(), self.skia_style()).into_iter().next()?;
        Some(skia_safe::Font::from_typeface(typeface, self.size))
    }

    // How far the font reaches above and below the baseline, in pixels.
    fn ascent_descent(&self) -> (f32, f32) {
        match self.skia_font() {
            Some(font) => {
                let (_, metrics) = font.metrics();
                (-metrics.ascent, metrics.descent)
            }
            None => (self.size * 0.8, self.size * 0.2),
        }
    }
}

// A CSS font ("bold 48px Inter", "italic 600 32px 'Bebas Neue', serif") as a Font. None if it is not one.
fn parse_font(text: &str) -> Option<Font> {
    static FONT: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"^\s*((?:[a-z0-9-]+\s+)*?)(\d*\.?\d+)(px|pt|pc|in|cm|mm|em|rem|%)\s*(?:/\s*\S+\s+)?(.+?)\s*$").expect("font pattern")
    });
    let found = FONT.captures(text)?;
    let mut font = Font { families: Vec::new(), size: 10.0, weight: 400, italic: false };
    for word in found[1].split_whitespace() {
        match word {
            "italic" | "oblique" => font.italic = true,
            "bold" | "bolder" => font.weight = 700,
            "lighter" => font.weight = 300,
            "normal" | "small-caps" => {}
            number => {
                if let Ok(weight) = number.parse::<i32>() {
                    font.weight = weight;
                }
            }
        }
    }
    let size: f32 = found[2].parse().ok()?;
    font.size = size
        * match &found[3] {
            "pt" => 4.0 / 3.0,
            "pc" => 16.0,
            "in" => 96.0,
            "cm" => 96.0 / 2.54,
            "mm" => 96.0 / 25.4,
            "em" | "rem" => 10.0,
            "%" => 0.1,
            _ => 1.0,
        };
    font.families = found[4].split(',').map(|f| f.trim().trim_matches(['"', '\'']).to_string()).filter(|f| !f.is_empty()).collect();
    Some(font)
}

// One line of text as a Skia paragraph (paint: how to draw it; None to only measure).
fn paragraph(text: &str, font: &Font, letter_spacing: f32, paint: Option<&Paint>) -> Paragraph {
    let mut style = skia_safe::textlayout::TextStyle::new();
    style.set_font_families(&font.family_list());
    style.set_font_size(font.size);
    style.set_font_style(font.skia_style());
    style.set_letter_spacing(letter_spacing);
    if let Some(paint) = paint {
        style.set_foreground_paint(paint);
    }
    let mut paragraph_style = ParagraphStyle::new();
    paragraph_style.set_text_style(&style);
    let mut builder = ParagraphBuilder::new(&paragraph_style, font_collection());
    builder.push_style(&style);
    builder.add_text(text);
    let mut paragraph = builder.build();
    paragraph.layout(f32::INFINITY);
    paragraph
}

// The canvas's composite operations as Skia blend modes.
fn blend_mode(name: &str) -> Option<BlendMode> {
    Some(match name {
        "source-over" => BlendMode::SrcOver,
        "source-in" => BlendMode::SrcIn,
        "source-out" => BlendMode::SrcOut,
        "source-atop" => BlendMode::SrcATop,
        "destination-over" => BlendMode::DstOver,
        "destination-in" => BlendMode::DstIn,
        "destination-out" => BlendMode::DstOut,
        "destination-atop" => BlendMode::DstATop,
        "lighter" | "plus-lighter" => BlendMode::Plus,
        "copy" => BlendMode::Src,
        "xor" => BlendMode::Xor,
        "multiply" => BlendMode::Multiply,
        "screen" => BlendMode::Screen,
        "overlay" => BlendMode::Overlay,
        "darken" => BlendMode::Darken,
        "lighten" => BlendMode::Lighten,
        "color-dodge" => BlendMode::ColorDodge,
        "color-burn" => BlendMode::ColorBurn,
        "hard-light" => BlendMode::HardLight,
        "soft-light" => BlendMode::SoftLight,
        "difference" => BlendMode::Difference,
        "exclusion" => BlendMode::Exclusion,
        "hue" => BlendMode::Hue,
        "saturation" => BlendMode::Saturation,
        "color" => BlendMode::Color,
        "luminosity" => BlendMode::Luminosity,
        _ => return None,
    })
}

// A CSS length in pixels ("4px", "0.5em" of the font size, "0").
fn css_length(text: &str, font_size: f32) -> Option<f32> {
    let text = text.trim();
    let (number, unit) = text.find(|c: char| c.is_ascii_alphabetic() || c == '%').map_or((text, ""), |at| text.split_at(at));
    let value: f32 = number.trim().parse().ok()?;
    match unit {
        "" | "px" => Some(value),
        "em" | "rem" => Some(value * font_size),
        "pt" => Some(value * 4.0 / 3.0),
        _ => None,
    }
}

// A CSS amount: "0.5", "50%" → 0.5.
fn css_amount(text: &str) -> Option<f32> {
    let text = text.trim();
    match text.strip_suffix('%') {
        Some(percent) => percent.trim().parse::<f32>().ok().map(|v| v / 100.0),
        None => text.parse().ok(),
    }
}

// A CSS angle in degrees: "90deg", "0.5turn", "1.2rad", "100grad".
fn css_angle(text: &str) -> Option<f32> {
    let text = text.trim();
    for (unit, per) in [("deg", 1.0), ("grad", 0.9), ("rad", 180.0 / std::f32::consts::PI), ("turn", 360.0)] {
        if let Some(number) = text.strip_suffix(unit) {
            return number.trim().parse::<f32>().ok().map(|v| v * per);
        }
    }
    text.parse().ok() // a bare 0
}

// A color filter from a 4x5 color matrix (rows: red, green, blue, alpha; the last column adds 0..1).
fn matrix_filter(rows: [f32; 20], input: Option<ImageFilter>) -> Option<ImageFilter> {
    let mut matrix = ColorMatrix::default();
    matrix.set_row_major(&rows);
    image_filters::color_filter(color_filters::matrix(&matrix, None), input, None)
}

// A matrix that only changes red, green and blue with a 3x3 matrix.
fn rgb_matrix(m: [f32; 9]) -> [f32; 20] {
    [m[0], m[1], m[2], 0.0, 0.0, m[3], m[4], m[5], 0.0, 0.0, m[6], m[7], m[8], 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0]
}

// A CSS filter ("blur(4px) brightness(1.2)", "none") as a Skia image filter.
// Ok(None): no filter. Err: not a filter (the canvas then keeps the one it has).
fn parse_filter(text: &str) -> std::result::Result<Option<ImageFilter>, ()> {
    let text = text.trim();
    if text.is_empty() || text == "none" {
        return Ok(None);
    }
    let mut filter: Option<ImageFilter> = None;
    let mut rest = text;
    while !rest.trim().is_empty() {
        let open = rest.find('(').ok_or(())?;
        let name = rest[..open].trim().to_lowercase();
        // The arguments run to the matching ")" (drop-shadow can hold a color like rgba(...)).
        let mut depth = 0;
        let close = rest[open..]
            .char_indices()
            .find(|(_, c)| {
                match c {
                    '(' => depth += 1,
                    ')' => depth -= 1,
                    _ => {}
                }
                depth == 0
            })
            .map(|(i, _)| open + i)
            .ok_or(())?;
        let args = rest[open + 1..close].trim();
        rest = &rest[close + 1..];
        let amount = || if args.is_empty() { Some(1.0) } else { css_amount(args) };
        filter = match name.as_str() {
            "blur" => {
                let radius = if args.is_empty() { 0.0 } else { css_length(args, 16.0).ok_or(())? };
                image_filters::blur((radius, radius), None, filter, None)
            }
            "brightness" => {
                let a = amount().ok_or(())?;
                matrix_filter(rgb_matrix([a, 0.0, 0.0, 0.0, a, 0.0, 0.0, 0.0, a]), filter)
            }
            "contrast" => {
                let a = amount().ok_or(())?;
                let shift = 0.5 - 0.5 * a;
                matrix_filter([a, 0.0, 0.0, 0.0, shift, 0.0, a, 0.0, 0.0, shift, 0.0, 0.0, a, 0.0, shift, 0.0, 0.0, 0.0, 1.0, 0.0], filter)
            }
            "grayscale" => {
                let k = 1.0 - amount().ok_or(())?.min(1.0);
                let m = [
                    0.2126 + 0.7874 * k, 0.7152 - 0.7152 * k, 0.0722 - 0.0722 * k,
                    0.2126 - 0.2126 * k, 0.7152 + 0.2848 * k, 0.0722 - 0.0722 * k,
                    0.2126 - 0.2126 * k, 0.7152 - 0.7152 * k, 0.0722 + 0.9278 * k,
                ];
                matrix_filter(rgb_matrix(m), filter)
            }
            "sepia" => {
                let k = 1.0 - amount().ok_or(())?.min(1.0);
                let m = [
                    0.393 + 0.607 * k, 0.769 - 0.769 * k, 0.189 - 0.189 * k,
                    0.349 - 0.349 * k, 0.686 + 0.314 * k, 0.168 - 0.168 * k,
                    0.272 - 0.272 * k, 0.534 - 0.534 * k, 0.131 + 0.869 * k,
                ];
                matrix_filter(rgb_matrix(m), filter)
            }
            "saturate" => {
                let s = amount().ok_or(())?;
                let m = [
                    0.213 + 0.787 * s, 0.715 - 0.715 * s, 0.072 - 0.072 * s,
                    0.213 - 0.213 * s, 0.715 + 0.285 * s, 0.072 - 0.072 * s,
                    0.213 - 0.213 * s, 0.715 - 0.715 * s, 0.072 + 0.928 * s,
                ];
                matrix_filter(rgb_matrix(m), filter)
            }
            "hue-rotate" => {
                let angle = if args.is_empty() { 0.0 } else { css_angle(args).ok_or(())? }.to_radians();
                let (sin, cos) = angle.sin_cos();
                let m = [
                    0.213 + cos * 0.787 - sin * 0.213, 0.715 - cos * 0.715 - sin * 0.715, 0.072 - cos * 0.072 + sin * 0.928,
                    0.213 - cos * 0.213 + sin * 0.143, 0.715 + cos * 0.285 + sin * 0.140, 0.072 - cos * 0.072 - sin * 0.283,
                    0.213 - cos * 0.213 - sin * 0.787, 0.715 - cos * 0.715 + sin * 0.715, 0.072 + cos * 0.928 + sin * 0.072,
                ];
                matrix_filter(rgb_matrix(m), filter)
            }
            "invert" => {
                let a = amount().ok_or(())?.min(1.0);
                let k = 1.0 - 2.0 * a;
                matrix_filter([k, 0.0, 0.0, 0.0, a, 0.0, k, 0.0, 0.0, a, 0.0, 0.0, k, 0.0, a, 0.0, 0.0, 0.0, 1.0, 0.0], filter)
            }
            "opacity" => {
                let a = amount().ok_or(())?.min(1.0);
                matrix_filter([1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, a, 0.0], filter)
            }
            "drop-shadow" => {
                // drop-shadow(x y [blur] [color]), the color first or last.
                let (lengths, color) = split_shadow(args);
                let numbers: Vec<f32> = lengths.split_whitespace().map(|l| css_length(l, 16.0)).collect::<Option<_>>().ok_or(())?;
                let color = if color.is_empty() { Color::BLACK } else { parse_color(color).map_err(|_| ())? };
                let (x, y, blur) = (numbers.first().copied().unwrap_or(0.0), numbers.get(1).copied().unwrap_or(0.0), numbers.get(2).copied().unwrap_or(0.0));
                image_filters::drop_shadow((x, y), (blur / 2.0, blur / 2.0), Color4f::from(color), None, filter, None)
            }
            _ => return Err(()),
        };
    }
    Ok(filter)
}

// drop-shadow's arguments split into the lengths ("2px 2px 4px") and the color ("red", "rgba(0, 0, 0, .5)"),
// which may come first or last.
fn split_shadow(args: &str) -> (&str, &str) {
    let args = args.trim();
    let starts_with_length = args.starts_with(|c: char| c.is_ascii_digit() || c == '-' || c == '.');
    if !starts_with_length {
        // The color first: it ends at its ")" or at the first space.
        let end = if args.contains('(') { args.find(')').map_or(args.len(), |i| i + 1) } else { args.find(' ').unwrap_or(args.len()) };
        return (args[end..].trim(), &args[..end]);
    }
    // The lengths first: they end where a word is not a length.
    let mut end = 0;
    for word in args.split_whitespace() {
        if css_length(word, 16.0).is_none() {
            break;
        }
        end = args[end..].find(word).map_or(end, |i| end + i + word.len());
    }
    (&args[..end], args[end..].trim())
}

// Which way an arc goes, in radians, from start to end (like the canvas: at most one full turn).
fn arc_sweep(start: f32, end: f32, anticlockwise: bool) -> f32 {
    let turn = std::f32::consts::TAU;
    if !anticlockwise && end - start >= turn {
        return turn;
    }
    if anticlockwise && start - end >= turn {
        return -turn;
    }
    let mut sweep = (end - start) % turn;
    if !anticlockwise && sweep < 0.0 {
        sweep += turn;
    }
    if anticlockwise && sweep > 0.0 {
        sweep -= turn;
    }
    sweep
}

// An arc of an ellipse, joined to the path with a line (the canvas arc and ellipse).
#[allow(clippy::too_many_arguments)]
fn add_ellipse(path: &mut PathBuilder, x: f32, y: f32, rx: f32, ry: f32, rotation: f32, start: f32, end: f32, anticlockwise: bool) {
    let sweep = arc_sweep(start, end, anticlockwise).to_degrees();
    let oval = Rect::from_xywh(x - rx, y - ry, 2.0 * rx, 2.0 * ry);
    let start = start.to_degrees();
    let mut arc = PathBuilder::new();
    if sweep.abs() >= 359.999 {
        // A whole turn in two halves (Skia draws nothing for one arc that ends where it starts).
        arc.arc_to(oval, start, sweep / 2.0, true);
        arc.arc_to(oval, start + sweep / 2.0, sweep / 2.0, false);
    } else {
        arc.arc_to(oval, start, sweep, true);
    }
    if rotation != 0.0 {
        arc.transform(&Matrix::rotate_deg_pivot(rotation.to_degrees(), (x, y)));
    }
    path.add_path(&arc.detach(), AddPathMode::Extend);
}

// Start a subpath at this point if the path has none (the canvas does this before lines and curves).
fn start_if_empty(path: &mut PathBuilder, x: f32, y: f32) {
    if path.get_last_pt().is_none() {
        path.move_to((x, y));
    }
}

// The canvas matrix (a b c d e f) as a Skia matrix.
fn canvas_matrix(m: &[f32]) -> Matrix {
    let n = |i: usize| m.get(i).copied().unwrap_or(0.0);
    Matrix::new_all(n(0), n(2), n(4), n(1), n(3), n(5), 0.0, 0.0, 1.0)
}

// The drawing state that save() and restore() keep. The transform and the clip are kept by Skia's canvas;
// the path is not part of the state.
#[derive(Clone)]
struct DrawState {
    fill: Ink,
    stroke: Ink,
    line_width: f32,
    line_cap: PaintCap,
    line_join: PaintJoin,
    miter_limit: f32,
    line_dash: Vec<f32>,
    line_dash_offset: f32,
    alpha: f32,
    blend: BlendMode,
    shadow_color: Color,
    shadow_blur: f32,
    shadow_offset: (f32, f32),
    filter: Option<ImageFilter>,
    font: Font,
    text_align: String,
    text_baseline: String,
    letter_spacing: f32,
    smoothing: bool,
    smoothing_quality: String,
}

impl Default for DrawState {
    fn default() -> Self {
        DrawState {
            fill: Ink::Color(Color::BLACK),
            stroke: Ink::Color(Color::BLACK),
            line_width: 1.0,
            line_cap: PaintCap::Butt,
            line_join: PaintJoin::Miter,
            miter_limit: 10.0,
            line_dash: Vec::new(),
            line_dash_offset: 0.0,
            alpha: 1.0,
            blend: BlendMode::SrcOver,
            shadow_color: Color::TRANSPARENT,
            shadow_blur: 0.0,
            shadow_offset: (0.0, 0.0),
            filter: None,
            font: Font { families: vec!["sans-serif".to_string()], size: 10.0, weight: 400, italic: false },
            text_align: "start".to_string(),
            text_baseline: "alphabetic".to_string(),
            letter_spacing: 0.0,
            smoothing: true,
            smoothing_quality: "low".to_string(),
        }
    }
}

// A Canvas 2D drawing context (the browser's CanvasRenderingContext2D) over a Skia canvas.
struct Canvas2D {
    surface: Surface,
    state: DrawState,
    stack: Vec<DrawState>,
    // The current path, in the current user space (when the transform changes, it is moved along so it stays put).
    path: PathBuilder,
    // What scripts make, by id: Path2D objects, gradients and patterns (freed when the script drops them).
    paths: HashMap<u32, PathBuilder>,
    gradients: HashMap<u32, Gradient>,
    patterns: HashMap<u32, Pattern>,
    next_id: u32,
    // Pictures loaded with info.image(path), by id (and cached by file).
    images: Vec<Image>,
    image_ids: HashMap<String, usize>,
}

impl Canvas2D {
    fn new(width: u32, height: u32) -> Result<Canvas2D> {
        Ok(Canvas2D {
            surface: new_surface(width, height)?,
            state: DrawState::default(),
            stack: Vec::new(),
            path: PathBuilder::new(),
            paths: HashMap::new(),
            gradients: HashMap::new(),
            patterns: HashMap::new(),
            next_id: 1,
            images: Vec::new(),
            image_ids: HashMap::new(),
        })
    }

    fn width(&self) -> u32 {
        self.surface.width() as u32
    }

    fn height(&self) -> u32 {
        self.surface.height() as u32
    }

    // A clear canvas in the starting state, for the next frame (like ctx.save() before and ctx.restore() after it).
    fn begin_frame(&mut self) {
        self.reset();
    }

    // The canvas's pixels as RGBA (not premultiplied).
    fn pixels(&mut self) -> Vec<u8> {
        surface_pixels(&mut self.surface)
    }

    fn new_id(&mut self) -> u32 {
        self.next_id += 1;
        self.next_id
    }

    // ----- State -----

    fn save(&mut self) {
        self.stack.push(self.state.clone());
        self.surface.canvas().save();
    }

    fn restore(&mut self) {
        if let Some(state) = self.stack.pop() {
            self.state = state;
            self.change_transform(|canvas| {
                canvas.restore();
            });
        }
    }

    // Everything back to the start: clear pixels, no transform or clip, the default state, no path.
    fn reset(&mut self) {
        let canvas = self.surface.canvas();
        canvas.restore_to_count(1);
        canvas.clear(Color::TRANSPARENT);
        self.state = DrawState::default();
        self.stack.clear();
        self.path = PathBuilder::new();
    }

    fn global_alpha(&self) -> f64 {
        f64::from(self.state.alpha)
    }

    // Set a number property (canvas rules: values that make no sense are ignored). True if it was taken.
    fn set_number(&mut self, name: &str, value: f64) -> bool {
        let v = value as f32;
        if !value.is_finite() {
            return false;
        }
        let s = &mut self.state;
        match name {
            "lineWidth" if v > 0.0 => s.line_width = v,
            "miterLimit" if v > 0.0 => s.miter_limit = v,
            "lineDashOffset" => s.line_dash_offset = v,
            "globalAlpha" if (0.0..=1.0).contains(&v) => s.alpha = v,
            "shadowBlur" if v >= 0.0 => s.shadow_blur = v,
            "shadowOffsetX" => s.shadow_offset.0 = v,
            "shadowOffsetY" => s.shadow_offset.1 = v,
            "imageSmoothingEnabled" => s.smoothing = v != 0.0,
            _ => return false,
        }
        true
    }

    // Set a text property. True if it was taken.
    fn set_text(&mut self, name: &str, value: &str) -> bool {
        let s = &mut self.state;
        match (name, value) {
            ("lineCap", "butt") => s.line_cap = PaintCap::Butt,
            ("lineCap", "round") => s.line_cap = PaintCap::Round,
            ("lineCap", "square") => s.line_cap = PaintCap::Square,
            ("lineJoin", "miter") => s.line_join = PaintJoin::Miter,
            ("lineJoin", "round") => s.line_join = PaintJoin::Round,
            ("lineJoin", "bevel") => s.line_join = PaintJoin::Bevel,
            ("globalCompositeOperation", mode) => match blend_mode(mode) {
                Some(mode) => s.blend = mode,
                None => return false,
            },
            ("shadowColor", color) => match parse_color(color) {
                Ok(color) => s.shadow_color = color,
                Err(_) => return false,
            },
            ("filter", filter) => match parse_filter(filter) {
                Ok(filter) => s.filter = filter,
                Err(()) => return false,
            },
            ("font", font) => match parse_font(font) {
                Some(font) => s.font = font,
                None => return false,
            },
            ("textAlign", "start" | "end" | "left" | "right" | "center") => s.text_align = value.to_string(),
            ("textBaseline", "top" | "hanging" | "middle" | "alphabetic" | "ideographic" | "bottom") => s.text_baseline = value.to_string(),
            ("letterSpacing", spacing) => match css_length(spacing, s.font.size) {
                Some(spacing) => s.letter_spacing = spacing,
                None => return false,
            },
            ("imageSmoothingQuality", "low" | "medium" | "high") => s.smoothing_quality = value.to_string(),
            // Kept by the script's context only (joEdit draws left to right with the font's own spacing).
            ("direction" | "wordSpacing" | "fontKerning" | "fontStretch" | "fontVariantCaps" | "textRendering", _) => {}
            _ => return false,
        }
        true
    }

    // fillStyle or strokeStyle as a CSS color. True if it is a color.
    fn set_color(&mut self, stroke: bool, color: &str) -> bool {
        let Ok(color) = parse_color(color) else { return false };
        *self.ink_mut(stroke) = Ink::Color(color);
        true
    }

    // fillStyle or strokeStyle as a gradient or pattern the script made.
    fn set_ink(&mut self, stroke: bool, id: u32) -> bool {
        let ink = if self.gradients.contains_key(&id) {
            Ink::Gradient(id)
        } else if self.patterns.contains_key(&id) {
            Ink::Pattern(id)
        } else {
            return false;
        };
        *self.ink_mut(stroke) = ink;
        true
    }

    fn ink_mut(&mut self, stroke: bool) -> &mut Ink {
        if stroke { &mut self.state.stroke } else { &mut self.state.fill }
    }

    // The font (and letter spacing) of a TextStyle (TypeScript's setFont).
    fn set_font_style(&mut self, style: &TextStyle) {
        self.state.font = Font::from_style(style);
        self.state.letter_spacing = style.letter_spacing.unwrap_or(0.0) as f32;
    }

    fn set_line_dash(&mut self, values: &[f64]) -> bool {
        if values.iter().any(|v| !v.is_finite() || *v < 0.0) {
            return false;
        }
        let mut dash: Vec<f32> = values.iter().map(|v| *v as f32).collect();
        // An odd list is repeated to make it even.
        if dash.len() % 2 == 1 {
            dash.extend(dash.clone());
        }
        self.state.line_dash = dash;
        true
    }

    // ----- Transforms -----

    // Change the transform, keeping the current path where it is on the canvas.
    fn change_transform(&mut self, change: impl FnOnce(&Canvas)) {
        let canvas = self.surface.canvas();
        let before = canvas.local_to_device_as_3x3();
        change(canvas);
        let after = canvas.local_to_device_as_3x3();
        if before != after
            && !self.path.is_empty()
            && let Some(inverse) = after.invert()
        {
            self.path.transform(&Matrix::concat(&inverse, &before));
        }
    }

    // translate, scale, rotate, transform (a b c d e f) or setTransform (a b c d e f).
    fn transform(&mut self, op: &str, a: &[f64]) {
        let a: Vec<f32> = a.iter().map(|v| *v as f32).collect();
        if a.iter().any(|v| !v.is_finite()) {
            return;
        }
        let n = |i: usize| a.get(i).copied().unwrap_or(0.0);
        match op {
            "translate" => self.change_transform(|c| {
                c.translate((n(0), n(1)));
            }),
            "scale" => self.change_transform(|c| {
                c.scale((n(0), n(1)));
            }),
            "rotate" => self.change_transform(|c| {
                c.rotate(n(0).to_degrees(), None);
            }),
            "transform" => self.change_transform(|c| {
                c.concat(&canvas_matrix(&a));
            }),
            "setTransform" => self.change_transform(|c| {
                c.set_matrix(&skia_safe::M44::from(canvas_matrix(&a)));
            }),
            _ => {}
        }
    }

    fn translate(&mut self, x: f64, y: f64) {
        self.transform("translate", &[x, y]);
    }

    fn scale(&mut self, x: f64, y: f64) {
        self.transform("scale", &[x, y]);
    }

    // The transform as a b c d e f.
    fn get_transform(&mut self) -> Vec<f64> {
        let m = self.surface.canvas().local_to_device_as_3x3();
        [m.scale_x(), m.skew_y(), m.skew_x(), m.scale_y(), m.translate_x(), m.translate_y()].iter().map(|v| f64::from(*v)).collect()
    }

    // ----- Paths -----

    // A path command on the current path (id 0) or a Path2D (its id).
    fn path_op(&mut self, id: u32, op: &str, a: &[f64]) -> Result<()> {
        let a: Vec<f32> = a.iter().map(|v| *v as f32).collect();
        // The canvas ignores calls with NaN or Infinity in them.
        if a.iter().any(|v| !v.is_finite()) {
            return Ok(());
        }
        if op == "beginPath" {
            self.path = PathBuilder::new();
            return Ok(());
        }
        let path = if id == 0 { Some(&mut self.path) } else { self.paths.get_mut(&id) };
        let Some(path) = path else { return Ok(()) };
        let n = |i: usize| a.get(i).copied().unwrap_or(0.0);
        match op {
            "moveTo" => {
                path.move_to((n(0), n(1)));
            }
            "lineTo" => {
                start_if_empty(path, n(0), n(1));
                path.line_to((n(0), n(1)));
            }
            "quadraticCurveTo" => {
                start_if_empty(path, n(0), n(1));
                path.quad_to((n(0), n(1)), (n(2), n(3)));
            }
            "bezierCurveTo" => {
                start_if_empty(path, n(0), n(1));
                path.cubic_to((n(0), n(1)), (n(2), n(3)), (n(4), n(5)));
            }
            "arcTo" => {
                if n(4) < 0.0 {
                    bail!("The radius provided ({}) is negative.", n(4));
                }
                start_if_empty(path, n(0), n(1));
                path.arc_to_tangent((n(0), n(1)), (n(2), n(3)), n(4));
            }
            "arc" => {
                if n(2) < 0.0 {
                    bail!("The radius provided ({}) is negative.", n(2));
                }
                add_ellipse(path, n(0), n(1), n(2), n(2), 0.0, n(3), n(4), n(5) != 0.0);
            }
            "ellipse" => {
                if n(2) < 0.0 || n(3) < 0.0 {
                    bail!("The radii provided ({}, {}) are negative.", n(2), n(3));
                }
                add_ellipse(path, n(0), n(1), n(2), n(3), n(4), n(5), n(6), n(7) != 0.0);
            }
            "rect" => {
                let (x, y, w, h) = (n(0), n(1), n(2), n(3));
                path.move_to((x, y)).line_to((x + w, y)).line_to((x + w, y + h)).line_to((x, y + h)).close().move_to((x, y));
            }
            "roundRect" => {
                // Corners: top-left, top-right, bottom-right, bottom-left (each an x and a y radius).
                let rect = Rect::from_xywh(n(0), n(1), n(2), n(3)).sorted();
                let radii = [Vector::new(n(4), n(5)), Vector::new(n(6), n(7)), Vector::new(n(8), n(9)), Vector::new(n(10), n(11))];
                path.add_rrect(RRect::new_rect_radii(rect, &radii), None, None);
                path.move_to((n(0), n(1)));
            }
            "closePath" => {
                path.close();
            }
            other => bail!("Unknown path command {other}."),
        }
        Ok(())
    }

    // A new Path2D, from SVG path data (or empty). Returns its id.
    fn new_path(&mut self, svg: &str) -> u32 {
        let path = if svg.is_empty() { None } else { skia_safe::utils::parse_path::from_svg(svg) };
        let builder = path.map(|p| PathBuilder::new_path(&p)).unwrap_or_default();
        let id = self.new_id();
        self.paths.insert(id, builder);
        id
    }

    // A copy of a path (new Path2D(path)).
    fn copy_path(&mut self, from: u32) -> u32 {
        let builder = self.path_snapshot(from).map(|p| PathBuilder::new_path(&p)).unwrap_or_default();
        let id = self.new_id();
        self.paths.insert(id, builder);
        id
    }

    // path.addPath(other, matrix)
    fn add_path(&mut self, id: u32, other: u32, m: &[f64]) {
        let m: Vec<f32> = m.iter().map(|v| *v as f32).collect();
        if let Some(other) = self.path_snapshot(other)
            && let Some(path) = self.paths.get_mut(&id)
        {
            path.add_path_with_transform(&other, &canvas_matrix(&m), AddPathMode::Append);
        }
    }

    // Forget a Path2D, gradient or pattern the script no longer has.
    fn free(&mut self, id: u32) {
        self.paths.remove(&id);
        self.gradients.remove(&id);
        self.patterns.remove(&id);
    }

    fn path_snapshot(&self, id: u32) -> Option<SkPath> {
        let builder = if id == 0 { &self.path } else { self.paths.get(&id)? };
        Some(builder.snapshot())
    }

    // A path ready to fill or clip, with its fill rule ("nonzero" or "evenodd").
    fn rule_path(&self, id: u32, rule: &str) -> Option<SkPath> {
        let mut path = self.path_snapshot(id)?;
        path.set_fill_type(if rule == "evenodd" { PathFillType::EvenOdd } else { PathFillType::Winding });
        Some(path)
    }

    fn fill(&mut self, id: u32, rule: &str) {
        let Some(path) = self.rule_path(id, rule) else { return };
        let paint = self.fill_paint();
        self.draw_shape(Some(paint), |canvas, paint| {
            canvas.draw_path(&path, paint);
        });
    }

    fn stroke(&mut self, id: u32) {
        let Some(path) = self.path_snapshot(id) else { return };
        let paint = self.stroke_paint();
        self.draw_shape(Some(paint), |canvas, paint| {
            canvas.draw_path(&path, paint);
        });
    }

    fn clip(&mut self, id: u32, rule: &str) {
        if let Some(path) = self.rule_path(id, rule) {
            self.surface.canvas().clip_path(&path, ClipOp::Intersect, true);
        }
    }

    // Is this point of the canvas (in pixels, not in the current transform) inside the path?
    fn user_point(&mut self, x: f64, y: f64) -> Option<skia_safe::Point> {
        let inverse = self.surface.canvas().local_to_device_as_3x3().invert()?;
        Some(inverse.map_point((x as f32, y as f32)))
    }

    fn is_point_in_path(&mut self, id: u32, x: f64, y: f64, rule: &str) -> bool {
        let point = self.user_point(x, y);
        match (point, self.rule_path(id, rule)) {
            (Some(point), Some(path)) => path.contains(point),
            _ => false,
        }
    }

    fn is_point_in_stroke(&mut self, id: u32, x: f64, y: f64) -> bool {
        let point = self.user_point(x, y);
        let (Some(point), Some(path)) = (point, self.path_snapshot(id)) else { return false };
        let mut outline = PathBuilder::new();
        skia_safe::path_utils::fill_path_with_paint(&path, &self.stroke_paint(), &mut outline, None, None);
        outline.contains(point)
    }

    // ----- Painting -----

    // How images and patterns are sampled (imageSmoothingEnabled and imageSmoothingQuality).
    fn sampling(&self) -> SamplingOptions {
        if !self.state.smoothing {
            return SamplingOptions::new(FilterMode::Nearest, MipmapMode::None);
        }
        match self.state.smoothing_quality.as_str() {
            "high" => SamplingOptions::from(CubicResampler::catmull_rom()),
            "medium" => SamplingOptions::new(FilterMode::Linear, MipmapMode::Linear),
            _ => SamplingOptions::new(FilterMode::Linear, MipmapMode::None),
        }
    }

    // A paint for a color, gradient or pattern, with globalAlpha.
    fn ink_paint(&self, ink: Ink) -> Paint {
        let mut paint = Paint::default();
        paint.set_anti_alias(true);
        let shader = match ink {
            Ink::Color(color) => {
                paint.set_color(color);
                None
            }
            Ink::Gradient(id) => self.gradients.get(&id).and_then(Gradient::shader),
            Ink::Pattern(id) => self.patterns.get(&id).and_then(|p| p.image.to_shader(p.tiles, self.sampling(), None)),
        };
        if !matches!(ink, Ink::Color(_)) {
            match shader {
                Some(shader) => {
                    paint.set_shader(shader);
                }
                None => {
                    paint.set_color(Color::TRANSPARENT);
                }
            }
        }
        paint.set_alpha_f(paint.alpha_f() * self.state.alpha);
        paint
    }

    fn fill_paint(&self) -> Paint {
        self.ink_paint(self.state.fill)
    }

    fn stroke_paint(&self) -> Paint {
        let s = &self.state;
        let mut paint = self.ink_paint(s.stroke);
        paint.set_style(PaintStyle::Stroke).set_stroke_width(s.line_width).set_stroke_cap(s.line_cap).set_stroke_join(s.line_join).set_stroke_miter(s.miter_limit);
        if !s.line_dash.is_empty() && s.line_dash.iter().any(|d| *d > 0.0) {
            paint.set_path_effect(PathEffect::dash(&s.line_dash, s.line_dash_offset));
        }
        paint
    }

    // The shadow and filter as one image filter (None when there are neither).
    fn effects(&self) -> Option<ImageFilter> {
        let s = &self.state;
        let shadow = s.shadow_color.a() > 0 && (s.shadow_blur > 0.0 || s.shadow_offset != (0.0, 0.0));
        if !shadow {
            return s.filter.clone();
        }
        // Canvas shadow blur is twice the Gaussian sigma.
        image_filters::drop_shadow(s.shadow_offset, (s.shadow_blur / 2.0, s.shadow_blur / 2.0), Color4f::from(s.shadow_color), None, s.filter.clone(), None)
    }

    // Draw with the current composite operation, shadow and filter. `paint`: the paint for the shape (it has
    // globalAlpha already); None for drawing that brings its own paints (draw_text), which then gets globalAlpha too.
    fn draw_shape(&mut self, paint: Option<Paint>, draw: impl FnOnce(&Canvas, &Paint)) {
        let effects = self.effects();
        let (blend, alpha) = (self.state.blend, self.state.alpha);
        let canvas = self.surface.canvas();
        // These modes change the whole canvas, also outside the shape (where the shape is see-through).
        let whole_canvas = matches!(blend, BlendMode::SrcIn | BlendMode::SrcOut | BlendMode::DstIn | BlendMode::DstATop | BlendMode::Src);
        match paint {
            Some(mut paint) if effects.is_none() && !whole_canvas => {
                paint.set_blend_mode(blend);
                draw(canvas, &paint);
            }
            None if effects.is_none() && blend == BlendMode::SrcOver && alpha >= 1.0 => draw(canvas, &Paint::default()),
            paint => {
                // In a layer: shadows and filters work on the whole shape, the composite operation on the whole canvas.
                // The layer is in pixels, like the canvas's shadows and filters (they ignore the transform).
                let mut layer = Paint::default();
                layer.set_blend_mode(blend);
                layer.set_image_filter(effects);
                if paint.is_none() {
                    layer.set_alpha_f(alpha);
                }
                let matrix = canvas.local_to_device();
                canvas.save();
                canvas.reset_matrix();
                canvas.save_layer(&SaveLayerRec::default().paint(&layer));
                canvas.set_matrix(&matrix);
                draw(canvas, &paint.unwrap_or_default());
                canvas.restore();
                canvas.restore();
            }
        }
    }

    // fillRect, strokeRect or clearRect.
    fn rect(&mut self, op: &str, a: &[f64]) {
        if a.len() < 4 || a.iter().any(|v| !v.is_finite()) {
            return;
        }
        let rect = Rect::new(a[0] as f32, a[1] as f32, (a[0] + a[2]) as f32, (a[1] + a[3]) as f32).sorted();
        match op {
            "fillRect" => {
                let paint = self.fill_paint();
                self.draw_shape(Some(paint), |canvas, paint| {
                    canvas.draw_rect(rect, paint);
                });
            }
            "strokeRect" => {
                let paint = self.stroke_paint();
                self.draw_shape(Some(paint), |canvas, paint| {
                    canvas.draw_rect(rect, paint);
                });
            }
            "clearRect" => {
                let mut paint = Paint::default();
                paint.set_blend_mode(BlendMode::Clear);
                self.surface.canvas().draw_rect(rect, &paint);
            }
            _ => {}
        }
    }

    fn fill_rect(&mut self, x: f64, y: f64, width: f64, height: f64) {
        self.rect("fillRect", &[x, y, width, height]);
    }

    fn begin_path(&mut self) {
        self.path = PathBuilder::new();
    }

    // A rounded rectangle with the same radius at every corner.
    fn round_rect(&mut self, x: f64, y: f64, width: f64, height: f64, radius: f64) -> Result<()> {
        self.path_op(0, "roundRect", &[x, y, width, height, radius, radius, radius, radius, radius, radius, radius, radius])
    }

    // ----- Text -----

    // The left edge and baseline of text drawn at (0, 0) with the current textAlign and textBaseline.
    fn text_offset(&self, width: f32) -> (f32, f32) {
        let (ascent, descent) = self.state.font.ascent_descent();
        let dx = match self.state.text_align.as_str() {
            "center" => -width / 2.0,
            "right" | "end" => -width,
            _ => 0.0,
        };
        let dy = match self.state.text_baseline.as_str() {
            "top" => ascent,
            "hanging" => ascent * 0.8,
            "middle" => (ascent - descent) / 2.0,
            "bottom" | "ideographic" => -descent,
            _ => 0.0,
        };
        (dx, dy)
    }

    // How wide one line of text is in the current font.
    fn text_width(&self, text: &str) -> f64 {
        f64::from(paragraph(text, &self.state.font, self.state.letter_spacing, None).max_intrinsic_width())
    }

    // fillText or strokeText. max_width: squeeze the text to fit (infinite: no limit).
    fn fill_text(&mut self, text: &str, x: f64, y: f64, max_width: f64, stroke: bool) {
        if !x.is_finite() || !y.is_finite() || max_width.is_nan() || max_width <= 0.0 {
            return;
        }
        let text = text.replace(['\n', '\r', '\t', '\u{c}'], " ");
        let (font, spacing) = (self.state.font.clone(), self.state.letter_spacing);
        let width = paragraph(&text, &font, spacing, None).max_intrinsic_width();
        let (dx, dy) = self.text_offset(width);
        let squeeze = if f64::from(width) > max_width { (max_width / f64::from(width)) as f32 } else { 1.0 };
        let paint = if stroke { self.stroke_paint() } else { self.fill_paint() };
        self.draw_shape(Some(paint), |canvas, paint| {
            let paragraph = paragraph(&text, &font, spacing, Some(paint));
            canvas.save();
            canvas.translate((x as f32, y as f32));
            canvas.scale((squeeze, 1.0));
            paragraph.paint(canvas, (dx, dy - paragraph.alphabetic_baseline()));
            canvas.restore();
        });
    }

    // measureText: width, actualBoundingBox left/right/ascent/descent, fontBoundingBox ascent/descent,
    // emHeight ascent/descent, and the alphabetic, hanging and ideographic baselines (from the textBaseline).
    fn measure_text(&self, text: &str) -> Vec<f64> {
        let font = &self.state.font;
        let width = paragraph(text, font, self.state.letter_spacing, None).max_intrinsic_width();
        let (ascent, descent) = font.ascent_descent();
        let (dx, dy) = self.text_offset(width);
        let ink = font.skia_font().map(|f| f.measure_str(text, None).1).unwrap_or_else(|| Rect::from_xywh(0.0, -ascent, width, ascent + descent));
        let em = ascent + descent;
        let (em_ascent, em_descent) = if em > 0.0 { (font.size * ascent / em, font.size * descent / em) } else { (font.size, 0.0) };
        let values = [
            width,
            -(dx + ink.left),
            dx + ink.right,
            -ink.top - dy,
            ink.bottom + dy,
            ascent - dy,
            descent + dy,
            em_ascent - dy,
            em_descent + dy,
            -dy,
            ascent * 0.8 - dy,
            -descent - dy,
        ];
        values.iter().map(|v| f64::from(*v)).collect()
    }

    // A block of text in a TextStyle (joEdit's drawText: wrapping, stroke, box, shadow), with globalAlpha,
    // composite, shadow and filter. (x, y) is its top.
    fn text_block(&mut self, text: &str, x: f64, y: f64, style: &TextStyle) -> Result<Size> {
        let mut drawn = Ok(Size::default());
        self.draw_shape(None, |canvas, _| drawn = draw_text(canvas, text, x, y, style));
        drawn
    }

    // ----- Gradients, patterns and pictures -----

    // createLinearGradient, createRadialGradient or createConicGradient. Returns its id.
    fn gradient(&mut self, kind: &str, numbers: &[f64]) -> u32 {
        let id = self.new_id();
        self.gradients.insert(id, Gradient { kind: kind.to_string(), numbers: numbers.iter().map(|v| *v as f32).collect(), stops: Vec::new() });
        id
    }

    fn add_color_stop(&mut self, id: u32, offset: f64, color: &str) -> Result<()> {
        if !(0.0..=1.0).contains(&offset) {
            bail!("The provided value ({offset}) is outside the range (0.0, 1.0).");
        }
        let color = parse_color(color).map_err(|_| anyhow!("The value provided ('{color}') could not be parsed as a color."))?;
        if let Some(gradient) = self.gradients.get_mut(&id) {
            gradient.stops.push((offset as f32, color));
        }
        Ok(())
    }

    // A picture by id: one loaded with info.image, or (-1) a copy of this canvas.
    fn image(&mut self, id: i32) -> Option<Image> {
        if id < 0 { Some(self.surface.image_snapshot()) } else { self.images.get(id as usize).cloned() }
    }

    // createPattern(image, "repeat" | "repeat-x" | "repeat-y" | "no-repeat"). Returns its id.
    fn pattern(&mut self, image: i32, repetition: &str) -> Option<u32> {
        let tiles = match repetition {
            "repeat" => (TileMode::Repeat, TileMode::Repeat),
            "repeat-x" => (TileMode::Repeat, TileMode::Decal),
            "repeat-y" => (TileMode::Decal, TileMode::Repeat),
            "no-repeat" => (TileMode::Decal, TileMode::Decal),
            _ => return None,
        };
        let image = self.image(image)?;
        let id = self.new_id();
        self.patterns.insert(id, Pattern { image, tiles });
        Some(id)
    }

    // Load a picture file (once per file). Returns its id, width and height.
    fn load_image(&mut self, file: &str) -> Result<Vec<f64>> {
        let index = match self.image_ids.get(file) {
            Some(index) => *index,
            None => {
                let image = load_image(file)?;
                self.images.push(image);
                self.image_ids.insert(file.to_string(), self.images.len() - 1);
                self.images.len() - 1
            }
        };
        let image = &self.images[index];
        Ok(vec![index as f64, f64::from(image.width()), f64::from(image.height())])
    }

    // drawImage(image, dx, dy) / (image, dx, dy, dw, dh) / (image, sx, sy, sw, sh, dx, dy, dw, dh).
    fn draw_image(&mut self, id: i32, a: &[f64]) -> Result<()> {
        let Some(image) = self.image(id) else { bail!("drawImage needs a picture from info.image(path).") };
        if a.iter().any(|v| !v.is_finite()) {
            return Ok(());
        }
        let a: Vec<f32> = a.iter().map(|v| *v as f32).collect();
        let (w, h) = (image.width() as f32, image.height() as f32);
        let (source, target) = match a.len() {
            2 => (Rect::from_wh(w, h), Rect::from_xywh(a[0], a[1], w, h)),
            4 => (Rect::from_wh(w, h), Rect::from_xywh(a[0], a[1], a[2], a[3])),
            8 => (Rect::from_xywh(a[0], a[1], a[2], a[3]), Rect::from_xywh(a[4], a[5], a[6], a[7])),
            _ => bail!("drawImage takes 3, 5 or 9 arguments."),
        };
        let (source, target) = (source.sorted(), target.sorted());
        if source.is_empty() || target.is_empty() {
            return Ok(());
        }
        let sampling = self.sampling();
        let mut paint = Paint::default();
        paint.set_anti_alias(true);
        paint.set_alpha_f(self.state.alpha);
        self.draw_shape(Some(paint), |canvas, paint| {
            canvas.draw_image_rect_with_sampling_options(&image, Some((&source, SrcRectConstraint::Fast)), target, sampling, paint);
        });
        Ok(())
    }

    // getImageData(x, y, width, height): RGBA pixels (outside the canvas: see-through black).
    fn get_image_data(&mut self, a: &[f64]) -> Result<Vec<u8>> {
        let n = |i: usize| a.get(i).copied().unwrap_or(0.0);
        let (mut x, mut y, mut w, mut h) = (n(0), n(1), n(2), n(3));
        if w < 0.0 {
            x += w;
            w = -w;
        }
        if h < 0.0 {
            y += h;
            h = -h;
        }
        if w < 1.0 || h < 1.0 || !(x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite()) {
            bail!("The source width and height must not be 0.");
        }
        let (w, h) = (w as i32, h as i32);
        let info = skia_safe::ImageInfo::new((w, h), skia_safe::ColorType::RGBA8888, skia_safe::AlphaType::Unpremul, None);
        let mut pixels = vec![0u8; w as usize * h as usize * 4];
        self.surface.read_pixels(&info, &mut pixels, w as usize * 4, (x as i32, y as i32));
        Ok(pixels)
    }

    // putImageData: pixels straight onto the canvas (no transform, alpha or composite), optionally only a part (dirty).
    // a: byte offset, width, height, dx, dy [, dirtyX, dirtyY, dirtyWidth, dirtyHeight].
    fn put_image_data(&mut self, data: &[u8], a: &[f64]) {
        let n = |i: usize| a.get(i).copied().unwrap_or(0.0) as i64;
        let (offset, width, height, dx, dy) = (n(0) as usize, n(1), n(2), n(3), n(4));
        let (mut x0, mut y0, mut x1, mut y1) = (0, 0, width, height);
        if a.len() >= 9 {
            let (dirty_x, dirty_y, dirty_w, dirty_h) = (n(5), n(6), n(7), n(8));
            let (left, right) = if dirty_w < 0 { (dirty_x + dirty_w, dirty_x) } else { (dirty_x, dirty_x + dirty_w) };
            let (top, bottom) = if dirty_h < 0 { (dirty_y + dirty_h, dirty_y) } else { (dirty_y, dirty_y + dirty_h) };
            (x0, y0, x1, y1) = (left.max(0), top.max(0), right.min(width), bottom.min(height));
        }
        if x1 <= x0 || y1 <= y0 || data.len() < offset + (width * height * 4) as usize {
            return;
        }
        let row = (x1 - x0) as usize * 4;
        let mut part = Vec::with_capacity(row * (y1 - y0) as usize);
        for y in y0..y1 {
            let start = offset + ((y * width + x0) * 4) as usize;
            part.extend_from_slice(&data[start..start + row]);
        }
        let info = skia_safe::ImageInfo::new(((x1 - x0) as i32, (y1 - y0) as i32), skia_safe::ColorType::RGBA8888, skia_safe::AlphaType::Unpremul, None);
        let _ = self.surface.canvas().write_pixels(&info, &part, row, ((dx + x0) as i32, (dy + y0) as i32));
    }
}

// ---------- Skia frames: titles, captions and the agent's own canvas code (no browser) ----------

fn clamp01(x: f64) -> f64 {
    x.clamp(0.0, 1.0)
}

// Fast start and a gentle stop (like CSS cubic-bezier(.2,.8,.2,1)).
fn ease_out(x: f64) -> f64 {
    1.0 - (1.0 - clamp01(x)).powi(4)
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

// A canvas for these frames: video needs an even width and height.
fn frame_canvas(size: &FrameSize) -> Result<Canvas2D> {
    Canvas2D::new(even(f64::from(size.width)), even(f64::from(size.height)))
}

// Draw every frame of a video on `ctx`, or one picture (at still_time) when the output is .png/.jpg/.webp.
// draw(time) draws one frame on a clear canvas in the starting state.
fn paint_frames(output: &str, size: &FrameSize, ctx: &RefCell<Canvas2D>, draw: &mut dyn FnMut(f64) -> Result<()>, still_time: f64) -> Result<Drawn> {
    let mut paint = |time: f64| -> Result<()> {
        ctx.borrow_mut().begin_frame();
        draw(time)
    };
    if has_extension(output, &["png", "jpg", "jpeg", "webp"]) {
        paint(still_time)?;
        save_canvas(&mut ctx.borrow_mut().surface, output, 0)?;
        return Ok(Drawn { frames: 1 });
    }
    let (width, height) = {
        let canvas = ctx.borrow();
        (canvas.width(), canvas.height())
    };
    let mut writer = write_video(output, &VideoOptions { width, height, fps: size.fps, audio: size.audio.clone(), transparent: size.transparent, draft: false })?;
    let frames = js_round(size.duration * size.fps).max(1.0) as u32;
    for n in 0..frames {
        paint(f64::from(n) / size.fps)?;
        let pixels = ctx.borrow_mut().pixels();
        writer.write(&pixels)?;
    }
    writer.finish()?;
    Ok(Drawn { frames })
}

/// Draw every frame of a video with Skia, or one picture (at still_time) when the output is .png/.jpg/.webp.
/// `draw(canvas, time)` draws one frame on a cleared canvas.
pub fn draw_frames(output: &str, size: &FrameSize, draw: &mut dyn FnMut(&skia_safe::Canvas, f64) -> Result<()>, still_time: f64) -> Result<Drawn> {
    let ctx = RefCell::new(frame_canvas(size)?);
    paint_frames(output, size, &ctx, &mut |time| draw(ctx.borrow_mut().surface.canvas(), time), still_time)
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

// Template options with the defaults filled in.
struct Template {
    text: String,
    subtitle: Option<String>,
    duration: f64,
    width: f64,
    height: f64,
    fps: f64,
    transparent: bool,
    brand: Brand,
}

// Fill in template defaults from the options and the brand kit.
fn template_defaults(o: &TemplateOptions) -> Template {
    Template {
        text: o.text.clone(),
        subtitle: o.subtitle.clone().filter(|s| !s.is_empty()),
        duration: o.duration.unwrap_or(4.0),
        width: f64::from(o.width.unwrap_or(1920)),
        height: f64::from(o.height.unwrap_or(1080)),
        fps: o.fps.unwrap_or(30.0),
        transparent: o.transparent,
        brand: o.brand.clone().unwrap_or_else(default_brand),
    }
}

fn template_size(o: &Template) -> FrameSize {
    FrameSize { width: o.width as u32, height: o.height as u32, fps: o.fps, duration: o.duration, transparent: o.transparent, audio: None }
}

// Draw a template's frames.
fn draw_template(output: &str, o: &Template, still_time: f64, draw: impl Fn(&mut Canvas2D, f64) -> Result<()>) -> Result<Drawn> {
    let size = template_size(o);
    let ctx = RefCell::new(frame_canvas(&size)?);
    paint_frames(output, &size, &ctx, &mut |t| draw(&mut ctx.borrow_mut(), t), still_time)
}

// 1% of the width of a 16:9 frame: sizes scale with the frame.
fn unit_of(o: &Template) -> f64 {
    o.width.min(o.height * 1.78) / 100.0
}

fn background(ctx: &mut Canvas2D, o: &Template) {
    if o.transparent {
        return;
    }
    ctx.set_color(false, &o.brand.colors.background);
    ctx.fill_rect(0.0, 0.0, o.width, o.height);
}

// A text style for a template.
fn template_style(size: f64, font: &str, weight: f64, color: &str) -> TextStyle {
    TextStyle { size: Some(size), font: Some(font.to_string()), weight: Some(Weight::Number(weight)), color: Some(color.to_string()), ..Default::default() }
}

// The width of a space in a style.
fn space_width(style: &TextStyle) -> f64 {
    text_width("a a", style) - text_width("aa", style)
}

// Big animated title: the words rise into place (each a little later), a colored bar grows,
// the subtitle fades in, then everything fades out.
fn draw_title(ctx: &mut Canvas2D, t: f64, o: &Template) -> Result<()> {
    let (colors, fonts) = (&o.brand.colors, &o.brand.fonts);
    let unit = unit_of(o);
    background(ctx, o);
    let out = clamp01((t - (o.duration - 0.6).max(0.0)) / 0.6).powi(2);
    ctx.set_number("globalAlpha", 1.0 - out);
    ctx.translate(o.width / 2.0, o.height / 2.0);
    ctx.scale(1.0 + 0.03 * out, 1.0 + 0.03 * out);
    ctx.translate(-o.width / 2.0, -o.height / 2.0);
    // The words in centred lines.
    let heading = template_style(unit * 7.5, &fonts.heading, 800.0, &colors.text);
    let space = space_width(&heading);
    let mut lines: Vec<Vec<&str>> = vec![Vec::new()];
    let mut line_width = 0.0;
    for word in o.text.split_whitespace() {
        let width = text_width(word, &heading);
        let line = lines.last_mut().expect("a line");
        if !line.is_empty() && line_width + space + width > o.width - unit * 12.0 {
            lines.push(Vec::new());
            line_width = 0.0;
        }
        let line = lines.last_mut().expect("a line");
        line_width += if line.is_empty() { 0.0 } else { space } + width;
        line.push(word);
    }
    let line_height = unit * 7.5 * 1.05;
    let subtitle = TextStyle { align: Some("center".into()), max_width: Some(o.width - unit * 12.0), ..template_style(unit * 2.6, &fonts.body, 400.0, &colors.text) };
    let subtitle_height = o.subtitle.as_deref().map_or(0.0, |s| measure_text(s, &subtitle).height);
    let mut y = (o.height - (lines.len() as f64 * line_height + unit * 4.5 + subtitle_height)) / 2.0;
    let mut index = 0.0;
    for line in &lines {
        let widths: Vec<f64> = line.iter().map(|word| text_width(word, &heading)).collect();
        let mut x = (o.width - widths.iter().sum::<f64>() - space * (line.len() as f64 - 1.0)) / 2.0;
        for (word, width) in line.iter().zip(&widths) {
            let p = ease_out((t - index * 0.12) / 0.9);
            index += 1.0;
            ctx.save();
            ctx.set_number("globalAlpha", ctx.global_alpha() * p);
            if p < 1.0 {
                ctx.set_text("filter", &format!("blur({}px)", to_fixed(unit * 0.6 * (1.0 - p), 2)));
            }
            ctx.text_block(word, x, y + unit * 3.0 * (1.0 - p), &heading)?;
            ctx.restore();
            x += width + space;
        }
        y += line_height;
    }
    y += unit * 2.0;
    let bar = unit * 12.0 * ease_out((t - 0.35) / 0.7);
    if bar > 0.0 {
        ctx.set_color(false, &colors.primary);
        ctx.begin_path();
        ctx.round_rect((o.width - bar) / 2.0, y, bar, unit * 0.5, unit * 0.25)?;
        ctx.fill(0, "nonzero");
    }
    y += unit * 2.5;
    if let Some(text) = &o.subtitle {
        let p = ease_out((t - 0.6) / 0.8);
        ctx.save();
        ctx.set_number("globalAlpha", ctx.global_alpha() * 0.85 * p);
        ctx.text_block(text, o.width / 2.0, y + unit * (1.0 - p), &subtitle)?;
        ctx.restore();
    }
    Ok(())
}

// Lower third: a name and a role at the bottom left. A colored bar grows, the box slides open, and at the end it all slides away.
fn draw_lower_third(ctx: &mut Canvas2D, t: f64, o: &Template) -> Result<()> {
    let (colors, fonts) = (&o.brand.colors, &o.brand.fonts);
    let unit = unit_of(o);
    background(ctx, o);
    let out = clamp01((t - (o.duration - 0.5).max(0.0)) / 0.5).powi(2);
    ctx.set_number("globalAlpha", 1.0 - out);
    ctx.translate(-unit * 2.0 * out, 0.0);
    let name = template_style(unit * 2.6, &fonts.heading, 700.0, &colors.text);
    let role = template_style(unit * 1.6, &fonts.body, 400.0, &colors.accent);
    let name_size = measure_text(&o.text, &name);
    let role_size = o.subtitle.as_deref().map(|s| measure_text(s, &role)).unwrap_or_default();
    let (pad_x, pad_y, accent) = (unit * 1.8, unit, unit * 0.6);
    let box_width = name_size.width.max(role_size.width) + pad_x * 2.0;
    let box_height = name_size.height + if o.subtitle.is_some() { unit * 0.3 + role_size.height } else { 0.0 } + pad_y * 2.0;
    let (x, top) = (unit * 5.0, o.height * 0.76 - box_height);
    let grow = ease_out(t / 0.4);
    ctx.set_color(false, &colors.primary);
    ctx.fill_rect(x, top + box_height * (1.0 - grow), accent, box_height * grow);
    let reveal = ease_out((t - 0.15) / 0.7);
    if reveal <= 0.0 {
        return Ok(());
    }
    ctx.save();
    ctx.begin_path();
    ctx.path_op(0, "rect", &[x + accent, top, box_width * reveal, box_height])?;
    ctx.clip(0, "nonzero");
    ctx.set_color(false, "rgba(10,10,15,0.72)");
    ctx.fill_rect(x + accent, top, box_width, box_height);
    ctx.text_block(&o.text, x + accent + pad_x, top + pad_y, &name)?;
    if let Some(subtitle) = &o.subtitle {
        ctx.text_block(subtitle, x + accent + pad_x, top + pad_y + name_size.height + unit * 0.3, &role)?;
    }
    ctx.restore();
    Ok(())
}

// A number the way en-US writes it, with a fixed count of decimals: 1234.5 → "1,234.5".
fn grouped(value: f64, decimals: i32) -> String {
    let text = to_fixed(value, decimals);
    let (sign, digits) = match text.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", text.as_str()),
    };
    let (whole, fraction) = digits.split_once('.').map_or((digits, None), |(w, f)| (w, Some(f)));
    let mut out = sign.to_string();
    for (i, digit) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    if let Some(fraction) = fraction {
        out.push('.');
        out.push_str(fraction);
    }
    out
}

// Counter: a number that counts up (great for stats), with a label underneath.
fn draw_counter(ctx: &mut Canvas2D, t: f64, o: &Template, count: &CounterOptions) -> Result<()> {
    let (colors, fonts) = (&o.brand.colors, &o.brand.fonts);
    let unit = unit_of(o);
    background(ctx, o);
    let from = count.from.unwrap_or(0.0);
    let run = (o.duration * 0.7).max(0.5);
    let value = from + (count.to - from) * (1.0 - (1.0 - clamp01(t / run)).powi(3));
    let whole = |x: f64| x.is_finite() && x.fract() == 0.0;
    let decimals = if whole(count.to) && whole(from) { 0 } else { 1 };
    let text = format!("{}{}{}", count.prefix.as_deref().unwrap_or(""), grouped(value, decimals), count.suffix.as_deref().unwrap_or(""));
    let number = TextStyle { align: Some("center".into()), ..template_style(unit * 11.0, &fonts.heading, 800.0, &colors.text) };
    let label = TextStyle { align: Some("center".into()), letter_spacing: Some(unit * 0.52), ..template_style(unit * 2.6, &fonts.body, 400.0, &colors.accent) };
    let number_height = measure_text(&text, &number).height;
    let label_text = o.text.to_uppercase();
    let label_height = if o.text.is_empty() { 0.0 } else { measure_text(&label_text, &label).height };
    let y = (o.height - number_height - label_height) / 2.0;
    ctx.text_block(&text, o.width / 2.0, y, &number)?;
    if !o.text.is_empty() {
        ctx.text_block(&label_text, o.width / 2.0, y + number_height, &label)?;
    }
    Ok(())
}

/// An animated title card (big text and an optional subtitle). A picture (.png/.jpg) shows the moment
/// when everything is on screen.
pub fn title(output: &str, options: &TemplateOptions) -> Result<Drawn> {
    let o = template_defaults(options);
    draw_template(output, &o, 1.6f64.min(o.duration / 2.0), |ctx, t| draw_title(ctx, t, &o))
}

/// A see-through name and role bar for the lower part of the frame.
pub fn lower_third(output: &str, options: &TemplateOptions) -> Result<Drawn> {
    let mut o = template_defaults(options);
    o.transparent = true;
    draw_template(output, &o, 1.6f64.min(o.duration / 2.0), |ctx, t| draw_lower_third(ctx, t, &o))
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
    let o = template_defaults(options);
    draw_template(output, &o, o.duration * 0.8, |ctx, t| draw_counter(ctx, t, &o, count))
}

// ---------- Canvas: the agent's own drawing code ----------
// A JavaScript module (.mjs) whose default export draws one frame with the Canvas 2D API:
//   export default function draw(ctx, t, info) { ctx.fillStyle = "#123"; ctx.fillRect(0, 0, info.width, info.height); ... }
// info: width, height, fps, duration, frame, data (--data), brand, audio ({ bpm, beats, levels }) and level (loudness now, 0..1),
// plus helpers: text(ctx, text, x, y, style) and measure(ctx, text, style) (style like picture text), image(path) (a picture to drawImage),
// ease(x) (0..1, gentle stop) and clamp(x). draw may be async.
// It runs in QuickJS (no Node), with this Canvas 2D drawn by Skia in Rust.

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

// The browser classes for draw modules (CanvasRenderingContext2D, Path2D, ImageData ...), written in JavaScript
// over the native functions in `__joedit` (Rust, below). The context keeps its properties so reading one gives back
// what was set.
const CANVAS_JS: &str = r##"(() => {
  const N = globalThis.__joedit;
  delete globalThis.__joedit;
  // Paths, gradients and patterns live in Rust; they are freed when the script drops them.
  const freed = new FinalizationRegistry((id) => N.free(id));
  const keep = (object, id) => { freed.register(object, id); return id; };
  const num = (list) => Array.prototype.map.call(list, Number);
  const matrix = (m = {}) => [m.a ?? m.m11 ?? 1, m.b ?? m.m12 ?? 0, m.c ?? m.m21 ?? 0, m.d ?? m.m22 ?? 1, m.e ?? m.m41 ?? 0, m.f ?? m.m42 ?? 0].map(Number);

  class CanvasGradient {
    constructor(id) { this._id = keep(this, id); }
    addColorStop(offset, color) { N.addColorStop(this._id, Number(offset), String(color)); }
  }
  class CanvasPattern {
    constructor(id) { this._id = keep(this, id); }
    setTransform() {}
  }
  class ImageData {
    constructor(a, b, c) {
      if (typeof a === "number") { this.width = a; this.height = b; this.data = new Uint8ClampedArray(a * b * 4); }
      else { this.data = a; this.width = b; this.height = c ?? a.length / 4 / b; }
      this.colorSpace = "srgb";
    }
  }
  // A picture from info.image(path).
  class Image {
    constructor([id, width, height]) { this._id = id; this.width = this.naturalWidth = width; this.height = this.naturalHeight = height; this.complete = true; }
  }
  class DOMMatrix {
    constructor([a, b, c, d, e, f] = [1, 0, 0, 1, 0, 0]) { Object.assign(this, { a, b, c, d, e, f, m11: a, m12: b, m21: c, m22: d, m41: e, m42: f, is2D: true }); }
  }
  // [x, y] of each corner (top-left, top-right, bottom-right, bottom-left) from roundRect's radii (CSS order).
  const corners = (r) => {
    const list = (Array.isArray(r) ? r : [r ?? 0]).map((v) => (typeof v === "object" ? [Number(v.x ?? 0), Number(v.y ?? 0)] : [Number(v), Number(v)]));
    if (list.length < 1 || list.length > 4) throw new RangeError("roundRect takes 1 to 4 radii.");
    const [a, b = a, c = a, d = b] = list;
    return [...a, ...b, ...c, ...d];
  };
  const pictureId = (image, ctx) => {
    if (image && image._id !== undefined && image instanceof Image) return image._id;
    if (image === ctx.canvas) return -1;
    throw new TypeError("drawImage needs a picture: await info.image(\"file.png\")");
  };

  // Path commands, for the context's own path and for Path2D.
  const pathMethods = {
    moveTo(...a) { N.path(this._path, "moveTo", ...num(a)); },
    lineTo(...a) { N.path(this._path, "lineTo", ...num(a)); },
    quadraticCurveTo(...a) { N.path(this._path, "quadraticCurveTo", ...num(a)); },
    bezierCurveTo(...a) { N.path(this._path, "bezierCurveTo", ...num(a)); },
    arcTo(...a) { N.path(this._path, "arcTo", ...num(a)); },
    arc(x, y, r, start, end, ccw) { N.path(this._path, "arc", ...num([x, y, r, start, end]), ccw ? 1 : 0); },
    ellipse(x, y, rx, ry, rotation, start, end, ccw) { N.path(this._path, "ellipse", ...num([x, y, rx, ry, rotation, start, end]), ccw ? 1 : 0); },
    rect(...a) { N.path(this._path, "rect", ...num(a)); },
    roundRect(x, y, w, h, r) { N.path(this._path, "roundRect", ...num([x, y, w, h]), ...corners(r)); },
    closePath() { N.path(this._path, "closePath"); },
  };

  class Path2D {
    constructor(from) { this._path = keep(this, from instanceof Path2D ? N.copyPath(from._path) : N.newPath(from === undefined ? "" : String(from))); }
    addPath(path, m) { N.addPath(this._path, path._path, ...matrix(m)); }
  }
  Object.assign(Path2D.prototype, pathMethods);

  const DEFAULTS = {
    fillStyle: "#000000", strokeStyle: "#000000", lineWidth: 1, lineCap: "butt", lineJoin: "miter", miterLimit: 10, lineDashOffset: 0, lineDash: [],
    globalAlpha: 1, globalCompositeOperation: "source-over", shadowColor: "rgba(0, 0, 0, 0)", shadowBlur: 0, shadowOffsetX: 0, shadowOffsetY: 0,
    filter: "none", font: "10px sans-serif", textAlign: "start", textBaseline: "alphabetic", letterSpacing: "0px", wordSpacing: "0px", direction: "ltr",
    fontKerning: "auto", fontStretch: "normal", fontVariantCaps: "normal", textRendering: "auto", imageSmoothingEnabled: true, imageSmoothingQuality: "low",
  };
  const NUMBERS = ["lineWidth", "miterLimit", "lineDashOffset", "globalAlpha", "shadowBlur", "shadowOffsetX", "shadowOffsetY"];
  const TEXTS = ["lineCap", "lineJoin", "globalCompositeOperation", "shadowColor", "filter", "font", "textAlign", "textBaseline", "letterSpacing",
    "wordSpacing", "direction", "fontKerning", "fontStretch", "fontVariantCaps", "textRendering", "imageSmoothingQuality"];

  class CanvasRenderingContext2D {
    constructor(width, height) {
      this._path = 0;
      this.canvas = { width, height, getContext: () => this };
      this._reset();
    }
    _reset() { this._state = { ...DEFAULTS }; this._saved = []; }
    save() { this._saved.push({ ...this._state }); N.save(); }
    restore() { if (this._saved.length) { this._state = this._saved.pop(); N.restore(); } }
    reset() { this._reset(); N.reset(); }
    isContextLost() { return false; }
    getContextAttributes() { return { alpha: true, colorSpace: "srgb", desynchronized: false, willReadFrequently: false }; }

    translate(...a) { N.transform("translate", ...num(a)); }
    scale(...a) { N.transform("scale", ...num(a)); }
    rotate(...a) { N.transform("rotate", ...num(a)); }
    transform(...a) { N.transform("transform", ...num(a)); }
    setTransform(...a) { N.transform("setTransform", ...(a.length === 0 ? [1, 0, 0, 1, 0, 0] : typeof a[0] === "object" ? matrix(a[0]) : num(a))); }
    resetTransform() { N.transform("setTransform", 1, 0, 0, 1, 0, 0); }
    getTransform() { return new DOMMatrix(N.getTransform()); }

    beginPath() { N.path(0, "beginPath"); }
    fill(a, b) { const [path, rule] = a instanceof Path2D ? [a._path, b] : [0, a]; N.fill(path, String(rule ?? "nonzero")); }
    stroke(path) { N.stroke(path instanceof Path2D ? path._path : 0); }
    clip(a, b) { const [path, rule] = a instanceof Path2D ? [a._path, b] : [0, a]; N.clip(path, String(rule ?? "nonzero")); }
    isPointInPath(...a) { const path = a[0] instanceof Path2D ? a.shift()._path : 0; return N.isPointInPath(path, Number(a[0]), Number(a[1]), String(a[2] ?? "nonzero")); }
    isPointInStroke(...a) { const path = a[0] instanceof Path2D ? a.shift()._path : 0; return N.isPointInStroke(path, Number(a[0]), Number(a[1])); }

    fillRect(...a) { N.rect("fillRect", ...num(a)); }
    strokeRect(...a) { N.rect("strokeRect", ...num(a)); }
    clearRect(...a) { N.rect("clearRect", ...num(a)); }

    fillText(text, x, y, maxWidth) { N.text(false, String(text), Number(x), Number(y), maxWidth === undefined ? Infinity : Number(maxWidth)); }
    strokeText(text, x, y, maxWidth) { N.text(true, String(text), Number(x), Number(y), maxWidth === undefined ? Infinity : Number(maxWidth)); }
    measureText(text) {
      const m = N.measureText(String(text));
      return { width: m[0], actualBoundingBoxLeft: m[1], actualBoundingBoxRight: m[2], actualBoundingBoxAscent: m[3], actualBoundingBoxDescent: m[4],
        fontBoundingBoxAscent: m[5], fontBoundingBoxDescent: m[6], emHeightAscent: m[7], emHeightDescent: m[8],
        alphabeticBaseline: m[9], hangingBaseline: m[10], ideographicBaseline: m[11] };
    }

    setLineDash(list) { const dash = Array.from(list, Number); if (N.setLineDash(dash)) this._state.lineDash = dash; }
    getLineDash() { const d = this._state.lineDash; return d.length % 2 ? [...d, ...d] : [...d]; }

    createLinearGradient(...a) { return new CanvasGradient(N.gradient("linear", ...num(a))); }
    createRadialGradient(...a) { return new CanvasGradient(N.gradient("radial", ...num(a))); }
    createConicGradient(...a) { return new CanvasGradient(N.gradient("conic", ...num(a))); }
    createPattern(image, repetition) {
      const id = N.pattern(pictureId(image, this), repetition == null || repetition === "" ? "repeat" : String(repetition));
      return id === null || id === undefined ? null : new CanvasPattern(id);
    }

    drawImage(image, ...a) { N.drawImage(pictureId(image, this), ...num(a)); }
    createImageData(a, b) { return a instanceof ImageData ? new ImageData(a.width, a.height) : new ImageData(Math.abs(Number(a)), Math.abs(Number(b))); }
    getImageData(x, y, w, h) { return new ImageData(new Uint8ClampedArray(N.getImageData(...num([x, y, w, h]))), Math.abs(Number(w)), Math.abs(Number(h))); }
    putImageData(image, dx, dy, ...dirty) { const d = image.data; N.putImageData(d.buffer, d.byteOffset, image.width, image.height, ...num([dx, dy, ...dirty])); }
  }
  Object.assign(CanvasRenderingContext2D.prototype, pathMethods);

  // Properties: the value is checked (and drawn with) in Rust; a value Rust does not take is ignored, as in a browser.
  const proto = CanvasRenderingContext2D.prototype;
  const property = (name, set) => Object.defineProperty(proto, name, {
    get() { return this._state[name]; },
    set(value) { const taken = set(value); if (taken !== undefined) this._state[name] = taken; },
    configurable: true,
  });
  for (const name of NUMBERS) property(name, (v) => (N.setNumber(name, Number(v)) ? Number(v) : undefined));
  for (const name of TEXTS) property(name, (v) => (N.setText(name, String(v)) ? String(v) : undefined));
  property("imageSmoothingEnabled", (v) => (N.setNumber("imageSmoothingEnabled", v ? 1 : 0), Boolean(v)));
  for (const [name, stroke] of [["fillStyle", false], ["strokeStyle", true]]) {
    property(name, (v) => {
      if (v instanceof CanvasGradient || v instanceof CanvasPattern) return N.setInk(stroke, v._id) ? v : undefined;
      return N.setColor(stroke, String(v)) ? String(v) : undefined;
    });
  }

  // console prints to stderr (stdout is joEdit's answer). Timers run right away: time here is the frame's t.
  const show = (v) => { if (typeof v === "string") return v; try { return JSON.stringify(v) ?? String(v); } catch { return String(v); } };
  const print = (...a) => N.log(a.map(show).join(" "));
  globalThis.console = { log: print, info: print, warn: print, error: print, debug: print };
  globalThis.setTimeout = (fn, ms, ...args) => { Promise.resolve().then(() => fn(...args)); return 0; };
  globalThis.clearTimeout = () => {};
  Object.assign(globalThis, { CanvasRenderingContext2D, CanvasGradient, CanvasPattern, ImageData, Image, Path2D, DOMMatrix });

  // The frame caller: info plus its helpers, and a fresh context state for every frame.
  globalThis.__joeditSetup = (json, width, height, draw) => {
    const info = JSON.parse(json);
    const clamp = (x) => Math.min(1, Math.max(0, x));
    Object.assign(info, {
      text: (ctx, text, x, y, style) => { const [w, h] = N.textBlock(String(text), Number(x), Number(y), JSON.stringify(style ?? {})); return { width: w, height: h }; },
      measure: (ctx, text, style) => JSON.parse(N.measureBlock(String(text), JSON.stringify(style ?? {}))),
      ease: (x) => 1 - Math.pow(1 - clamp(x), 4),
      clamp,
      image: async (path) => new Image(N.image(String(path))),
    });
    const ctx = new CanvasRenderingContext2D(width, height);
    return (t, frame, level) => { ctx._reset(); return draw(ctx, t, { ...info, frame, level }); };
  };
  // Runs after the jobs waiting now (finalizers, promises nobody awaited).
  globalThis.__joeditFlush = () => Promise.resolve();
})();"##;

// An anyhow error as a JavaScript exception (its stack points at the script's line).
fn thrown(js: &Ctx<'_>, error: anyhow::Error) -> rquickjs::Error {
    rquickjs::Exception::throw_message(js, &error.to_string())
}

// The native side of the canvas classes: functions on `__joedit` that draw on the Canvas2D.
fn add_natives<'js>(js: &Ctx<'js>, canvas: &Rc<RefCell<Canvas2D>>, folder: &Path) -> rquickjs::Result<()> {
    let native = Object::new(js.clone())?;
    // native!("name", |c, args...| body): a function that gets the Canvas2D as `c`.
    macro_rules! native {
        ($name:literal, |$c:ident $(, $arg:ident : $ty:ty)*| $body:expr) => {{
            let canvas = canvas.clone();
            #[allow(unused_mut)]
            let function = Function::new(js.clone(), move |$($arg: $ty),*| {
                let mut $c = canvas.borrow_mut();
                $body
            })?;
            native.set($name, function)?;
        }};
    }
    native!("setNumber", |c, name: String, value: f64| c.set_number(&name, value));
    native!("setText", |c, name: String, value: String| c.set_text(&name, &value));
    native!("setColor", |c, stroke: bool, color: String| c.set_color(stroke, &color));
    native!("setInk", |c, stroke: bool, id: u32| c.set_ink(stroke, id));
    native!("setLineDash", |c, values: Vec<f64>| c.set_line_dash(&values));
    native!("save", |c| c.save());
    native!("restore", |c| c.restore());
    native!("reset", |c| c.reset());
    native!("transform", |c, op: String, a: Rest<f64>| c.transform(&op, &a.0));
    native!("getTransform", |c| c.get_transform());
    native!("path", |c, ctx: Ctx<'js>, id: u32, op: String, a: Rest<f64>| c.path_op(id, &op, &a.0).map_err(|e| thrown(&ctx, e)));
    native!("newPath", |c, svg: String| c.new_path(&svg));
    native!("copyPath", |c, id: u32| c.copy_path(id));
    native!("addPath", |c, id: u32, other: u32, m: Rest<f64>| c.add_path(id, other, &m.0));
    native!("free", |c, id: u32| c.free(id));
    native!("fill", |c, id: u32, rule: String| c.fill(id, &rule));
    native!("stroke", |c, id: u32| c.stroke(id));
    native!("clip", |c, id: u32, rule: String| c.clip(id, &rule));
    native!("isPointInPath", |c, id: u32, x: f64, y: f64, rule: String| c.is_point_in_path(id, x, y, &rule));
    native!("isPointInStroke", |c, id: u32, x: f64, y: f64| c.is_point_in_stroke(id, x, y));
    native!("rect", |c, op: String, a: Rest<f64>| c.rect(&op, &a.0));
    native!("text", |c, stroke: bool, text: String, x: f64, y: f64, max_width: f64| c.fill_text(&text, x, y, max_width, stroke));
    native!("measureText", |c, text: String| c.measure_text(&text));
    native!("gradient", |c, kind: String, a: Rest<f64>| c.gradient(&kind, &a.0));
    native!("addColorStop", |c, ctx: Ctx<'js>, id: u32, offset: f64, color: String| c.add_color_stop(id, offset, &color).map_err(|e| thrown(&ctx, e)));
    native!("pattern", |c, image: i32, repetition: String| c.pattern(image, &repetition));
    native!("drawImage", |c, ctx: Ctx<'js>, id: i32, a: Rest<f64>| c.draw_image(id, &a.0).map_err(|e| thrown(&ctx, e)));
    native!("getImageData", |c, ctx: Ctx<'js>, a: Rest<f64>| {
        let pixels = c.get_image_data(&a.0).map_err(|e| thrown(&ctx, e))?;
        ArrayBuffer::new(ctx.clone(), pixels)
    });
    native!("putImageData", |c, buffer: ArrayBuffer<'js>, a: Rest<f64>| {
        // SAFETY: the bytes are copied at once, before any JavaScript runs again.
        let data = unsafe { buffer.as_bytes() }.map(<[u8]>::to_vec).unwrap_or_default();
        c.put_image_data(&data, &a.0)
    });
    native!("textBlock", |c, ctx: Ctx<'js>, text: String, x: f64, y: f64, style: String| {
        let style: TextStyle = serde_json::from_str(&style).map_err(|e| thrown(&ctx, anyhow!("Text style: {e}")))?;
        let size = c.text_block(&text, x, y, &style).map_err(|e| thrown(&ctx, e))?;
        rquickjs::Result::Ok(vec![size.width, size.height])
    });
    native!("measureBlock", |_c, ctx: Ctx<'js>, text: String, style: String| {
        let style: TextStyle = serde_json::from_str(&style).map_err(|e| thrown(&ctx, anyhow!("Text style: {e}")))?;
        rquickjs::Result::Ok(json_text(&measure_text(&text, &style)))
    });
    // Pictures load from the draw module's folder.
    let folder = folder.to_path_buf();
    native!("image", |c, ctx: Ctx<'js>, path: String| c.load_image(&path_string(folder.join(&path))).map_err(|e| thrown(&ctx, e)));
    native!("log", |_c, text: String| eprintln!("{text}"));
    js.globals().set("__joedit", native)?;
    Ok(())
}

// A path with "." and ".." worked out (without needing the file to exist).
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

// Draw modules can import other module files next to them: import { bars } from "./bars.mjs".
struct ModuleFiles;

impl rquickjs::loader::Resolver for ModuleFiles {
    fn resolve<'js>(&mut self, _ctx: &Ctx<'js>, base: &str, name: &str, _attributes: Option<ImportAttributes<'js>>) -> rquickjs::Result<String> {
        if !name.starts_with("./") && !name.starts_with("../") {
            return Err(rquickjs::Error::new_resolving_message(base, name, "a draw module can import only its own files (\"./other.mjs\"): it runs in joEdit, not Node"));
        }
        let file = normalize(&Path::new(base).parent().unwrap_or(Path::new(".")).join(name));
        if !file.is_file() {
            return Err(rquickjs::Error::new_resolving_message(base, name, "file not found"));
        }
        Ok(path_string(file))
    }
}

impl rquickjs::loader::Loader for ModuleFiles {
    fn load<'js>(&mut self, ctx: &Ctx<'js>, name: &str, _attributes: Option<ImportAttributes<'js>>) -> rquickjs::Result<rquickjs::Module<'js, Declared>> {
        let source = fs::read(name).map_err(|_| rquickjs::Error::new_loading(name))?;
        rquickjs::Module::declare(ctx.clone(), name, source)
    }
}

// What a JavaScript error says and its stack.
fn js_error(js: &Ctx<'_>, error: rquickjs::Error) -> (String, String) {
    if !matches!(error, rquickjs::Error::Exception) {
        return (error.to_string(), String::new());
    }
    let value = js.catch();
    if let Some(exception) = value.as_exception() {
        return (exception.message().unwrap_or_default(), exception.stack().unwrap_or_default());
    }
    let text = rquickjs::FromJs::from_js(js, value).map(|c: rquickjs::Coerced<String>| c.0).unwrap_or_else(|_| "unknown error".to_string());
    (text, String::new())
}

// The line and column of the first place in a stack that is in the draw file.
fn place_in(stack: &str, name: &str) -> Option<(usize, usize)> {
    let pattern = regex::Regex::new(&format!(r"[/\\]{}:(\d+)(?::(\d+))?", regex::escape(name))).ok()?;
    let found = pattern.captures(stack)?;
    Some((found[1].parse().ok()?, found.get(2).and_then(|c| c.as_str().parse().ok()).unwrap_or(0)))
}

// QuickJS says only "not a function": name the call at that place in the source, like Node does
// ("ctx.nope is not a function").
fn callee_at(source: &str, line: usize, column: usize) -> Option<String> {
    static CALLS: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"[A-Za-z_$][\w$]*(?:\s*\??\.\s*[A-Za-z_$][\w$]*)*\s*\(").expect("call pattern"));
    const KEYWORDS: &[&str] = &["if", "for", "while", "switch", "catch", "function", "return", "typeof", "await", "new"];
    let text = source.lines().nth(line.checked_sub(1)?)?;
    let calls: Vec<_> = CALLS.find_iter(text).filter(|m| !KEYWORDS.contains(&m.as_str().trim_end_matches('(').trim())).collect();
    let at = column.saturating_sub(1);
    let call = calls
        .iter()
        .find(|m| m.start() <= at && at <= m.end())
        .or_else(|| calls.iter().rev().find(|m| m.start() <= at))
        .or(calls.first())?;
    Some(call.as_str().trim_end_matches('(').split_whitespace().collect())
}

// A draw module's error as one message: "ctx.nope is not a function (draw.mjs line 2, at 0.5 s)".
// time: when it happened (None while loading the module).
fn script_error(js: &Ctx<'_>, error: rquickjs::Error, name: &str, source: &str, time: Option<f64>) -> anyhow::Error {
    let (mut message, stack) = js_error(js, error);
    let place = place_in(&stack, name);
    if let Some((line, column)) = place
        && message == "not a function"
        && let Some(callee) = callee_at(source, line, column)
    {
        message = format!("{callee} is not a function");
    }
    let place = place.map(|(line, _)| format!("{name} line {line}"));
    match (place, time) {
        (Some(place), Some(t)) => anyhow!("{message} ({place}, at {} s)", round(t)),
        (None, Some(t)) => anyhow!("{message} (at {} s)", round(t)),
        (Some(place), None) => anyhow!("{message} ({place})"),
        (None, None) => anyhow!("{message} ({name})"),
    }
}

/// Run an agent-written draw module (JavaScript, default export draw(ctx, t, info)) for every frame.
pub fn canvas(script: &str, output: &str, options: &CanvasOptions) -> Result<Drawn> {
    let file = std::path::absolute(require_file(script)?)?;
    let source = fs::read_to_string(&file).with_context(|| format!("Could not read {script}"))?;
    let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let folder = file.parent().map(Path::to_path_buf).unwrap_or_default();
    let audio = options.audio.as_deref().map(|sound| sound_info(sound, options.fps)).transpose()?;
    let size = FrameSize { width: options.width, height: options.height, fps: options.fps, duration: options.duration, transparent: options.transparent, audio: options.audio.clone() };
    let canvas = Rc::new(RefCell::new(frame_canvas(&size)?));
    let (canvas_width, canvas_height) = (canvas.borrow().width(), canvas.borrow().height());

    // info: what the drawing knows (data and audio only when given, like JavaScript's undefined).
    let mut info = json!({ "width": options.width, "height": options.height, "fps": options.fps, "duration": options.duration, "brand": options.brand.clone().unwrap_or_else(default_brand) });
    if let Some(data) = &options.data {
        info["data"] = data.clone();
    }
    if let Some(audio) = &audio {
        info["audio"] = serde_json::to_value(audio)?;
    }

    let runtime = rquickjs::Runtime::new()?;
    runtime.set_loader(ModuleFiles, ModuleFiles);
    let context = rquickjs::Context::full(&runtime)?;
    context.with(|js| -> Result<Drawn> {
        add_natives(&js, &canvas, &folder).map_err(|e| script_error(&js, e, "joEdit canvas", "", None))?;
        js.eval::<(), _>(CANVAS_JS).map_err(|e| script_error(&js, e, "joEdit canvas", "", None))?;
        // Load the module (and what it imports), then find its drawing.
        let module = rquickjs::Module::declare(js.clone(), path_string(&file), source.clone())
            .and_then(|module| module.eval())
            .and_then(|(module, done)| done.finish::<()>().map(|_| module))
            .map_err(|e| script_error(&js, e, &name, &source, None))?;
        let exports = module.namespace()?;
        let draw = [exports.get::<_, JsValue>("default")?, exports.get::<_, JsValue>("draw")?]
            .into_iter()
            .find_map(JsValue::into_function)
            .ok_or_else(|| anyhow!("{script} must export its drawing: export default function draw(ctx, t, info) {{ ... }}"))?;
        let setup: Function = js.globals().get("__joeditSetup")?;
        let call: Function = setup.call((json_text(&info), canvas_width, canvas_height, draw))?;
        let flush: Function = js.globals().get("__joeditFlush")?;

        paint_frames(
            output,
            &size,
            &canvas,
            &mut |t| {
                let frame = js_round(t * options.fps);
                let level = audio.as_ref().and_then(|a| a.levels.get(frame as usize).copied()).unwrap_or(0.0);
                // draw may be async: run its promise to the end.
                let drawn = call.call::<_, JsValue>((t, frame, level)).and_then(|value| match value.as_promise() {
                    Some(promise) => promise.finish::<JsValue>(),
                    None => Ok(value),
                });
                let drawn = drawn.map_err(|e| match e {
                    rquickjs::Error::WouldBlock => anyhow!("draw never finished: it waits for something that does not happen (at {} s)", round(t)),
                    e => script_error(&js, e, &name, &source, Some(t)),
                });
                drawn?;
                // Let waiting jobs run (finalizers free the paths and gradients the frame made).
                if let Ok(done) = flush.call::<_, rquickjs::Promise>(()) {
                    let _ = done.finish::<()>();
                }
                Ok(())
            },
            options.time.unwrap_or(0.0),
        )
    })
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

// Word colors for different speakers (with speaker_colors on): the first speaker stays white.
const SPEAKER_COLORS: [&str; 6] = ["#FFFFFF", "#7FDBFF", "#FFD166", "#FF8FAB", "#B5F44A", "#C9A7FF"];

struct CaptionLook {
    width: f64,
    height: f64,
    style: CaptionStyle,
    position: String,
    brand: Brand,
    speakers: Vec<String>,
}

// Draw one caption: the words of a group, with word `active` highlighted (None: none).
// Styles: karaoke (words light up as they are said), pop (the word being said jumps out on a colored tag),
// bold (big outlined capitals), minimal (plain words on a dark box).
fn draw_caption(ctx: &mut Canvas2D, group: &[CaptionWord], active: Option<usize>, o: &CaptionLook) -> Result<()> {
    use CaptionStyle::*;
    let base = js_round((o.height * 0.07).min(o.width * 0.085));
    let size = if o.style == Bold { base * 1.25 } else { base };
    let capitals = matches!(o.style, Pop | Bold);
    let weight = if capitals { 900.0 } else if o.style == Minimal { 500.0 } else { 800.0 };
    let font = TextStyle { size: Some(size), font: Some(o.brand.fonts.heading.clone()), weight: Some(Weight::Number(weight)), ..Default::default() };
    ctx.set_font_style(&font);
    let words: Vec<String> = group.iter().map(|w| if capitals { w.word.to_uppercase() } else { w.word.clone() }).collect();
    let space = ctx.text_width("a a") - ctx.text_width("aa");
    // The tagged word gets room around it.
    let extra = |i: usize| if o.style == Pop && Some(i) == active { size * 0.3 } else { 0.0 };
    let widths: Vec<f64> = words.iter().enumerate().map(|(i, w)| ctx.text_width(w) + 2.0 * extra(i)).collect();
    // Lines that fit in the middle 88% of the frame.
    let mut lines: Vec<Vec<usize>> = vec![Vec::new()];
    let mut line_width = 0.0;
    for (i, width) in widths.iter().enumerate() {
        if !lines.last().expect("a line").is_empty() && line_width + space + width > o.width * 0.88 {
            lines.push(Vec::new());
            line_width = 0.0;
        }
        let line = lines.last_mut().expect("a line");
        line_width += if line.is_empty() { 0.0 } else { space } + width;
        line.push(i);
    }
    let line_height = size * 1.25;
    let block_height = lines.len() as f64 * line_height;
    let top = match o.position.as_str() {
        "top" => o.height * 0.1,
        "center" => (o.height - block_height) / 2.0,
        _ => o.height * 0.88 - block_height,
    };
    let width_of = |line: &[usize]| line.iter().map(|i| widths[*i]).sum::<f64>() + space * (line.len() as f64 - 1.0);
    if o.style == Minimal {
        let box_width = lines.iter().map(|l| width_of(l)).fold(f64::NEG_INFINITY, f64::max) + base * 0.9;
        ctx.set_color(false, "rgba(0,0,0,0.6)");
        ctx.begin_path();
        ctx.round_rect((o.width - box_width) / 2.0, top - base * 0.2, box_width, block_height + base * 0.4, base * 0.15)?;
        ctx.fill(0, "nonzero");
    }
    ctx.set_text("textBaseline", "middle");
    ctx.set_text("textAlign", "center");
    ctx.set_text("lineJoin", "round");
    for (row, line) in lines.iter().enumerate() {
        let mut x = (o.width - width_of(line)) / 2.0;
        let y = top + row as f64 * line_height + line_height / 2.0;
        for &i in line {
            let on = Some(i) == active;
            let said = active.is_some_and(|a| i < a);
            let speaker = group[i].speaker.as_deref().filter(|s| !s.is_empty());
            let mut color = match speaker {
                Some(speaker) if o.speakers.len() > 1 => SPEAKER_COLORS[o.speakers.iter().position(|s| s == speaker).unwrap_or(0) % SPEAKER_COLORS.len()],
                _ => "#FFFFFF",
            };
            if (o.style == Karaoke && (on || said)) || (o.style == Bold && on) {
                color = &o.brand.colors.accent;
            }
            let centre = x + widths[i] / 2.0;
            ctx.save();
            ctx.set_font_style(&font);
            if o.style == Pop && on {
                ctx.translate(centre, y);
                ctx.scale(1.12, 1.12);
                ctx.translate(-centre, -y);
                let tag = widths[i] - 2.0 * extra(i) + size * 0.3;
                ctx.set_color(false, &o.brand.colors.accent);
                ctx.begin_path();
                ctx.round_rect(centre - tag / 2.0, y - line_height * 0.42, tag, line_height * 0.84, base * 0.18)?;
                ctx.fill(0, "nonzero");
                color = "#111111";
            } else {
                ctx.set_text("shadowColor", "rgba(0,0,0,0.75)");
                ctx.set_number("shadowBlur", size * 0.25);
                ctx.set_number("shadowOffsetY", size * 0.05);
            }
            if o.style == Bold {
                ctx.set_color(true, "#000000");
                ctx.set_number("lineWidth", size * 0.12);
                ctx.fill_text(&words[i], centre, y, f64::INFINITY, true);
                ctx.set_text("shadowColor", "transparent");
            }
            ctx.set_color(false, color);
            ctx.fill_text(&words[i], centre, y, f64::INFINITY, false);
            ctx.restore();
            x += widths[i] + space;
        }
    }
    Ok(())
}

/// A see-through video (.mov) of animated captions for these words, to lay over a video, drawn by Skia.
/// Only one picture per caption state is drawn (not one per frame), so long videos are quick.
/// speaker_colors: words that carry a "speaker" (from listen speakers) get a color per speaker.
pub fn captions_overlay(words: &[CaptionWord], output: &str, options: &CaptionsOverlayOptions) -> Result<CaptionGroups> {
    let style = options.style.unwrap_or_default();
    let brand = options.brand.clone().unwrap_or_else(default_brand);
    let max_chars = js_round(32f64.min(f64::from(options.width) / f64::from(options.height) * 18.0)) as usize;
    let groups = listen::word_groups(words, max_chars);

    // A list of (start, end, group, active word). No group means no caption on screen.
    struct State {
        start: f64,
        end: f64,
        group: Option<usize>,
        active: Option<usize>,
    }
    let mut states: Vec<State> = Vec::new();
    let mut time = 0.0f64;
    for (g, group) in groups.iter().enumerate() {
        let (Some(first), Some(last)) = (group.first(), group.last()) else { continue };
        let next_start = groups.get(g + 1).and_then(|next| next.first()).map_or(options.duration, |w| w.start);
        let group_end = (last.end + 0.4).min(next_start);
        if first.start > time {
            states.push(State { start: time, end: first.start, group: None, active: None });
        }
        for (i, word) in group.iter().enumerate() {
            let start = word.start.max(time);
            let end = if i + 1 < group.len() { group[i + 1].start } else { group_end };
            if end > start {
                states.push(State { start, end, group: Some(g), active: if style == CaptionStyle::Minimal { None } else { Some(i) } });
            }
            time = time.max(end);
        }
    }
    if time < options.duration || states.is_empty() {
        states.push(State { start: time, end: options.duration.max(time), group: None, active: None });
    }

    let mut speakers: Vec<String> = Vec::new();
    if options.speaker_colors {
        for speaker in words.iter().filter_map(|w| w.speaker.clone()).filter(|s| !s.is_empty()) {
            if !speakers.contains(&speaker) {
                speakers.push(speaker);
            }
        }
    }
    let look = CaptionLook {
        width: f64::from(options.width),
        height: f64::from(options.height),
        style,
        position: options.position.clone().unwrap_or_else(|| "bottom".to_string()),
        brand,
        speakers,
    };
    let mut ctx = Canvas2D::new(options.width, options.height)?;
    with_temp_dir(|folder| {
        // One picture per distinct caption state.
        let key = |s: &State| format!("{}_{}", s.group.map_or(-1, |g| g as i64), s.active.map_or(-1, |a| a as i64));
        let mut pictures: HashMap<String, String> = HashMap::new();
        for state in &states {
            let name = key(state);
            if pictures.contains_key(&name) {
                continue;
            }
            ctx.begin_frame();
            if let Some(group) = state.group {
                draw_caption(&mut ctx, &groups[group], state.active, &look)?;
            }
            let file = file_in(folder, &format!("{name}.png"));
            save_canvas(&mut ctx.surface, &file, 0)?;
            pictures.insert(name, file);
        }
        // An ffmpeg "concat" list: each picture with how long it stays on screen.
        let picture_of = |s: &State| pictures[&key(s)].clone();
        let mut list: Vec<String> = states.iter().map(|s| format!("{}\nduration {}", concat_line(&picture_of(s)), round_to(s.end - s.start, 3))).collect();
        list.push(concat_line(&picture_of(states.last().expect("a state"))));
        let list_file = file_in(folder, "list.txt");
        fs::write(&list_file, list.join("\n"))?;
        run(
            "ffmpeg",
            &strings!["-hide_banner", "-loglevel", "error", "-y", "-f", "concat", "-safe", "0", "-i", list_file, "-r", options.fps, "-t", options.duration, "-c:v", "png", "-pix_fmt", "rgba", output],
        )?;
        Ok(CaptionGroups { groups: groups.len() })
    })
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
