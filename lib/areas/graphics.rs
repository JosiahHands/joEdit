//! Graphics: titles, lower thirds, counters, captions and `canvas` (agent-written JavaScript draw modules, run in
//! QuickJS with a Canvas 2D API over Skia). Chrome (optional) is only for HTML pages: render and still,
//! driven over the DevTools protocol (tungstenite WebSocket) with a virtual clock.
//! joEdit controls the page's clock, so every frame is exact and repeatable.

use crate::areas::{listen, sound};
use crate::core::shared::*;
use percent_encoding::percent_decode_str;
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
use std::cell::{RefCell, RefMut};
use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::path::Path;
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
    loaded: bool,        // the page finished loading (Page.loadEventFired arrived)
    errors: Vec<String>, // what went wrong in the page (script errors, console.error, files it could not load)
    timeout: Duration,   // how long Chrome may take to answer
}

/// How long a page may take for one step (loading, one frame, a screenshot) before joEdit gives up on it.
pub const PAGE_TIMEOUT: f64 = 30.0;

// The last part of a log, for error messages.
fn tail(text: &str, chars: usize) -> String {
    let count = text.chars().count();
    text.chars().skip(count.saturating_sub(chars)).collect::<String>().trim().to_string()
}

// Start a hidden Chrome and connect to it with the DevTools protocol (a WebSocket).
// timeout: how long each later answer may take (a page stuck in an endless loop never answers).
fn open_chrome(profile: &Path, timeout: Duration) -> Result<Chrome> {
    let mut command = Process::new(find_chrome()?);
    command
        .arg(format!("--user-data-dir={}", path_string(profile)))
        .args(["--headless=new", "--remote-debugging-port=0", "--hide-scrollbars", "--no-first-run", "--no-default-browser-check", "--mute-audio", "--allow-file-access-from-files", "about:blank"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    // One program with pipes starts at a time (shared's spawn_safely), so no other program inherits Chrome's pipe.
    let mut process = spawn_safely(&mut command).map_err(|error| anyhow!("Could not start Chrome: {error}"))?;
    // Chrome prints the address to connect to on stderr. A thread keeps reading it, so Chrome never waits on a full pipe.
    let stderr = process.stderr.take().context("Chrome has no stderr")?;
    let (lines, received) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(std::result::Result::ok) {
            let _ = lines.send(line);
        }
    });
    // Chrome says where to connect on stderr, and also writes it to DevToolsActivePort in its profile (port, then
    // path); on Windows the file is the reliable one. Whichever comes first is used.
    let pattern = regex::Regex::new(r"DevTools listening on (ws://\S+)")?;
    let port_file = profile.join("DevToolsActivePort");
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut log = String::new();
    let address = loop {
        if let Ok(text) = fs::read_to_string(&port_file) {
            let mut lines = text.lines();
            if let (Some(port), Some(path)) = (lines.next(), lines.next())
                && port.trim().parse::<u16>().is_ok()
                && path.starts_with('/')
            {
                break format!("ws://127.0.0.1:{}{}", port.trim(), path.trim());
            }
        }
        match received.recv_timeout(Duration::from_millis(100)) {
            Ok(line) => {
                if let Some(found) = pattern.captures(&line) {
                    break found[1].to_string();
                }
                log.push_str(&line);
                log.push('\n');
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                // stderr closed: Chrome either stopped, or (on Windows) just does not write there.
                if let Ok(Some(_)) = process.try_wait() {
                    bail!("Chrome stopped: {}", tail(&log, 300));
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        if Instant::now() > deadline {
            let _ = process.kill();
            let _ = process.wait();
            bail!("Chrome did not start within 60 s: {}", tail(&log, 300));
        }
    };
    // Screenshots are big messages: no size limits.
    let config = tungstenite::protocol::WebSocketConfig::default().max_message_size(None).max_frame_size(None);
    match tungstenite::client::connect_with_config(address.as_str(), Some(config), 3) {
        Ok((socket, _)) => {
            if let tungstenite::stream::MaybeTlsStream::Plain(stream) = socket.get_ref() {
                stream.set_read_timeout(Some(timeout))?;
            }
            Ok(Chrome { process, socket, last_id: 0, loaded: false, errors: Vec::new(), timeout })
        }
        Err(error) => {
            let _ = process.kill();
            let _ = process.wait();
            bail!("Could not connect to Chrome: {error}")
        }
    }
}

impl Chrome {
    // The next message from Chrome (a reply or an event). Notes when the page has loaded, and its errors.
    fn next_message(&mut self) -> Result<Value> {
        loop {
            let message = match self.socket.read() {
                Ok(message) => message,
                Err(tungstenite::Error::Io(error)) if matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                    bail!(
                        "The page did not answer within {} s: its script may never finish (an endless loop?). Fix the page, or give it longer with --timeout.",
                        self.timeout.as_secs_f64()
                    )
                }
                Err(error) => bail!("Chrome stopped answering: {error}"),
            };
            let tungstenite::Message::Text(text) = message else { continue };
            let message: Value = serde_json::from_str(text.as_str())?;
            let params = &message["params"];
            let error = match message["method"].as_str() {
                Some("Page.loadEventFired") => {
                    self.loaded = true;
                    None
                }
                Some("Runtime.exceptionThrown") => {
                    let details = &params["exceptionDetails"];
                    details["exception"]["description"].as_str().or(details["text"].as_str()).map(str::to_string)
                }
                Some("Runtime.consoleAPICalled") if params["type"] == "error" => {
                    let parts: Vec<String> = params["args"].as_array().into_iter().flatten().map(|a| a["value"].as_str().or(a["description"].as_str()).map_or_else(|| a["value"].to_string(), str::to_string)).collect();
                    Some(format!("console.error: {}", parts.join(" ")))
                }
                Some("Log.entryAdded") if params["entry"]["level"] == "error" => {
                    let entry = &params["entry"];
                    Some(format!("{} {}", entry["text"].as_str().unwrap_or(""), entry["url"].as_str().unwrap_or("")).trim().to_string())
                }
                _ => None,
            };
            if let Some(error) = error {
                // The first line says what it is; the same error every frame is said once.
                let error = format!("Page: {}", error.lines().next().unwrap_or("").trim());
                if !self.errors.contains(&error) && self.errors.len() < 10 {
                    self.errors.push(error);
                }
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

// Script added to every page before it loads. It replaces the page's clock with one joEdit controls,
// and adds the fonts that come with joEdit.
fn clock_script(info: &Value) -> String {
    // The fonts as files (written from the built-in ones the first time).
    let fonts = fonts_folder().ok();
    let font_faces: String = FONT_FAMILIES
        .iter()
        .filter_map(|(file, family)| Some(format!("@font-face{{font-family:'{family}';src:url('{}')}}", sound::file_url(fonts.as_ref()?.join(file)).ok()?)))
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

    /// What went wrong in the page so far: script errors, console.error and files it could not load.
    pub fn errors(&self) -> Vec<String> {
        self.chrome.errors.clone()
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
/// timeout: seconds the page may take for one step (default PAGE_TIMEOUT).
#[derive(Debug, Clone, Default)]
pub struct PageOptions {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub duration: f64,
    pub transparent: bool,
    pub data: Option<Value>,
    pub audio: Option<Value>,
    pub timeout: Option<f64>,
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
    let timeout = Duration::from_secs_f64(options.timeout.filter(|t| *t > 0.0).unwrap_or(PAGE_TIMEOUT));
    let mut chrome = open_chrome(profile, timeout)?;
    let target = chrome.send("Target.createTarget", json!({ "url": "about:blank" }), None)?;
    let attached = chrome.send("Target.attachToTarget", json!({ "targetId": target["targetId"], "flatten": true }), None)?;
    let session = attached["sessionId"].as_str().context("Chrome opened no page.")?.to_string();
    let mut page = Page { chrome, session };

    page.send("Page.enable", json!({}))?;
    // Script errors and console.error come back as warnings.
    page.send("Runtime.enable", json!({}))?;
    page.send("Log.enable", json!({}))?;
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
    let navigated = page.send("Page.navigate", json!({ "url": sound::file_url(file).map_err(|e| anyhow!(e))? }))?;
    if let Some(error) = navigated["errorText"].as_str() {
        bail!("Chrome could not open {file}: {error}");
    }
    page.chrome.wait_for_load()?;
    // Wait until the page, its pictures and its fonts have loaded.
    page.evaluate("new Promise((r) => document.readyState === 'complete' ? r() : addEventListener('load', () => r()))")?;
    // Every font face is loaded first: a face loads only once the page's text uses it, and a canvas drawing in
    // "56px Inter" does not count, so its first frame would be drawn in a fallback font (Times).
    page.evaluate("Promise.all([...document.fonts].map((f) => f.load().catch(() => null))).then(() => document.fonts.ready).then(() => true)")?;
    Ok(page)
}

// ---------- Rendering ----------

/// How a page or drawing is rendered. Defaults: 1920x1080, 30 fps. audio: a sound file (the page gets its beats
/// and loudness, and the video gets the sound). brand: for canvas drawings and templates.
/// timeout: seconds one frame may take before the page counts as stuck (default PAGE_TIMEOUT).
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
    pub timeout: Option<f64>,
}

impl RenderOptions {
    // How the page is opened: this long, with these beats and loudness (window.joedit.audio).
    fn page(&self, duration: f64, audio: Option<Value>) -> PageOptions {
        let (width, height, fps) = (self.width.unwrap_or(1920), self.height.unwrap_or(1080), self.fps.unwrap_or(30.0));
        PageOptions { width, height, fps, duration, transparent: self.transparent, data: self.data.clone(), audio, timeout: self.timeout }
    }
}

/// How many frames were drawn, and anything the agent should know (a font that is not installed, text made
/// smaller to fit, errors a page printed).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Drawn {
    pub frames: u32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

// For audio-reactive pages and drawings: the beats and a loudness value (0..1) for every frame.
// A sound too short (or too free) to have a beat, like a sound effect or a short voice line, has bpm null and no beats.
#[derive(Debug, Clone, Serialize)]
struct SoundInfo {
    bpm: Option<f64>,
    beats: Vec<f64>,
    levels: Vec<f64>,
}

fn sound_info(sound: &str, fps: f64) -> Result<SoundInfo> {
    let levels = listen::levels(sound, fps)?;
    Ok(match listen::beats(sound, 4) {
        Ok(beat) if beat.bpm > 0.0 => SoundInfo { bpm: Some(beat.bpm), beats: beat.beats, levels },
        _ => SoundInfo { bpm: None, beats: Vec::new(), levels }, // silence or speech: no beat
    })
}

/// Render an HTML page (with its animations) to a video, frame by frame.
pub fn render(file: &str, output: &str, options: &RenderOptions) -> Result<Drawn> {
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
    // Tagged BT.709 like every video joEdit writes (shared's bt709). Its messages go to a file, not a pipe.
    let (messages, stderr) = Messages::new()?;
    let mut command = Process::new(FFMPEG.as_str());
    command.args(bt709(&args)).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(stderr);
    let mut encoder = spawn_safely(&mut command).map_err(|error| anyhow!("ffmpeg failed: {error}"))?;
    let mut stdin = encoder.stdin.take();

    let page_options = options.page(options.duration, audio.as_ref().map(serde_json::to_value).transpose()?);
    let drawn = with_page(file, &page_options, |page| {
        for n in 0..frames {
            let time = f64::from(n) / fps;
            page.seek(time).map_err(|error| anyhow!("{error} (at {} s)", round(time)))?;
            let image = page.screenshot(format)?;
            // Writing waits while ffmpeg is busy, so memory does not fill up. It fails if ffmpeg stopped (its error says why).
            if stdin.as_mut().is_some_and(|pipe| pipe.write_all(&image).is_err()) {
                break;
            }
        }
        Ok(page.errors())
    });
    drop(stdin);
    if drawn.is_err() {
        let _ = encoder.kill();
    }
    let status = encoder.wait()?;
    let warnings = drawn?;
    if !status.success() {
        bail!("ffmpeg failed: {}", messages.read().trim());
    }
    Ok(Drawn { frames, warnings })
}

/// Save one frame of an HTML page as a picture (options.duration 0 = max(time, 1)). Quick way to look at an
/// animation at a moment.
/// warnings: what went wrong in the page (script errors, console.error, files it could not load).
pub fn still(file: &str, output: &str, time: f64, options: &RenderOptions) -> Result<Drawn> {
    let duration = if options.duration > 0.0 { options.duration } else { time.max(1.0) };
    with_page(file, &options.page(duration, None), |page| {
        page.seek(time)?;
        fs::write(output, page.screenshot("png")?)?;
        Ok(Drawn { frames: 1, warnings: page.errors() })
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

// A pattern made by createPattern: a picture, repeated or not, moved by its setTransform matrix.
struct Pattern {
    image: Image,
    tiles: (TileMode, TileMode),
    matrix: Matrix,
}

// A font: families (the first one found wins, then Inter), size in pixels, weight, slant, width
// (1 ultra-condensed .. 5 normal .. 9 ultra-expanded) and small capitals (from the font shorthand).
#[derive(Clone)]
struct Font {
    families: Vec<String>,
    size: f32,
    weight: i32,
    italic: bool,
    stretch: i32,
    small_caps: bool,
}

impl Font {
    fn from_style(style: &TextStyle) -> Font {
        Font {
            families: vec![style.font.clone().unwrap_or_else(|| "Inter".to_string())],
            size: style.size.unwrap_or(48.0) as f32,
            weight: style.weight.as_ref().map(Weight::value).unwrap_or(700),
            italic: style.italic == Some(true),
            stretch: 5,
            small_caps: false,
        }
    }

    fn skia_style(&self) -> FontStyle {
        let slant = if self.italic { skia_safe::font_style::Slant::Italic } else { skia_safe::font_style::Slant::Upright };
        FontStyle::new(self.weight.into(), skia_safe::font_style::Width::from(self.stretch), slant)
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

// CSS font-stretch keywords as Skia widths (1..9).
fn font_stretch(name: &str) -> Option<i32> {
    let widths = ["ultra-condensed", "extra-condensed", "condensed", "semi-condensed", "normal", "semi-expanded", "expanded", "extra-expanded", "ultra-expanded"];
    widths.iter().position(|w| *w == name).map(|i| i as i32 + 1)
}

// A CSS font ("bold 48px Inter", "italic small-caps 600 condensed 32px 'Bebas Neue', serif") as a Font.
// None if it is not one.
fn parse_font(text: &str) -> Option<Font> {
    static FONT: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"^\s*((?:[a-z0-9-]+\s+)*?)(\d*\.?\d+)(px|pt|pc|in|cm|mm|em|rem|%)\s*(?:/\s*\S+\s+)?(.+?)\s*$").expect("font pattern")
    });
    let found = FONT.captures(text)?;
    let mut font = Font { families: Vec::new(), size: 10.0, weight: 400, italic: false, stretch: 5, small_caps: false };
    for word in found[1].split_whitespace() {
        match word {
            "italic" | "oblique" => font.italic = true,
            "bold" | "bolder" => font.weight = 700,
            "lighter" => font.weight = 300,
            "small-caps" => font.small_caps = true,
            "normal" => {}
            other => {
                if let Ok(weight) = other.parse::<i32>() {
                    font.weight = weight;
                } else {
                    font.stretch = font_stretch(other)?; // an unknown word: not a font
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

// Everything about how text is set: the font and the canvas's typography properties
// (letterSpacing, wordSpacing, fontKerning, fontVariantCaps, textRendering, direction).
#[derive(Clone)]
struct TextLook {
    font: Font,
    letter_spacing: f32,
    word_spacing: f32,
    kerning: String,
    caps: String,
    rendering: String,
    right_to_left: bool,
}

impl TextLook {
    // OpenType features for the typography properties: kerning off, small capitals ...
    fn features(&self) -> Vec<(&'static str, i32)> {
        let mut features = Vec::new();
        // optimizeSpeed turns kerning and ligatures off, as in browsers.
        if self.kerning == "none" || self.rendering == "optimizeSpeed" {
            features.push(("kern", 0));
        }
        if self.rendering == "optimizeSpeed" {
            features.push(("liga", 0));
        }
        let caps = if self.caps == "normal" && self.font.small_caps { "small-caps" } else { self.caps.as_str() };
        match caps {
            "small-caps" => features.push(("smcp", 1)),
            "all-small-caps" => features.extend([("smcp", 1), ("c2sc", 1)]),
            "petite-caps" => features.push(("pcap", 1)),
            "all-petite-caps" => features.extend([("pcap", 1), ("c2pc", 1)]),
            "unicase" => features.push(("unic", 1)),
            "titling-caps" => features.push(("titl", 1)),
            _ => {}
        }
        features
    }
}

// One line of text as a Skia paragraph (paint: how to draw it; None to only measure).
fn paragraph(text: &str, look: &TextLook, paint: Option<&Paint>) -> Paragraph {
    let font = &look.font;
    let mut style = skia_safe::textlayout::TextStyle::new();
    style.set_font_families(&font.family_list());
    style.set_font_size(font.size);
    style.set_font_style(font.skia_style());
    style.set_letter_spacing(look.letter_spacing);
    style.set_word_spacing(look.word_spacing);
    for (feature, value) in look.features() {
        style.add_font_feature(feature, value);
    }
    if let Some(paint) = paint {
        style.set_foreground_paint(paint);
    }
    let mut paragraph_style = ParagraphStyle::new();
    paragraph_style.set_text_style(&style);
    if look.right_to_left {
        paragraph_style.set_text_direction(skia_safe::textlayout::TextDirection::RTL);
    }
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

// A path command (moveTo, lineTo, arc, roundRect ...) on a path: the canvas's own path or a Path2D.
fn path_command(path: &mut PathBuilder, op: &str, a: &[f64]) -> Result<()> {
    let a: Vec<f32> = a.iter().map(|v| *v as f32).collect();
    // The canvas ignores calls with NaN or Infinity in them.
    if a.iter().any(|v| !v.is_finite()) {
        return Ok(());
    }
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
    text: TextLook,
    text_align: String,
    text_baseline: String,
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
            text: TextLook {
                font: Font { families: vec!["sans-serif".to_string()], size: 10.0, weight: 400, italic: false, stretch: 5, small_caps: false },
                letter_spacing: 0.0,
                word_spacing: 0.0,
                kerning: "auto".to_string(),
                caps: "normal".to_string(),
                rendering: "auto".to_string(),
                right_to_left: false,
            },
            text_align: "start".to_string(),
            text_baseline: "alphabetic".to_string(),
            smoothing: true,
            smoothing_quality: "low".to_string(),
        }
    }
}

// What the canvases of a drawing share, by id: Path2D objects, gradients and patterns (freed when the script
// drops them), and pictures (loaded once per file).
#[derive(Default)]
struct Library {
    paths: HashMap<u32, PathBuilder>,
    gradients: HashMap<u32, Gradient>,
    patterns: HashMap<u32, Pattern>,
    next_id: u32,
    images: Vec<Image>,
    image_ids: HashMap<String, usize>,
}

impl Library {
    fn new_id(&mut self) -> u32 {
        self.next_id += 1;
        self.next_id
    }

    // Keep a picture; returns its id, width and height.
    fn add_image(&mut self, image: Image) -> Vec<f64> {
        let (width, height) = (f64::from(image.width()), f64::from(image.height()));
        // Pictures are kept premultiplied, as a browser keeps them: scaled and patterned pictures then blend
        // their edges with what is around them correctly (not darker).
        let image = match new_surface(image.width() as u32, image.height() as u32) {
            Ok(mut surface) => {
                let mut paint = Paint::default();
                paint.set_blend_mode(BlendMode::Src);
                surface.canvas().draw_image(&image, (0, 0), Some(&paint));
                surface.image_snapshot()
            }
            Err(_) => image,
        };
        self.images.push(image);
        vec![(self.images.len() - 1) as f64, width, height]
    }

    // Load a picture file (once per file, SVG too). Returns its id, width and height.
    fn load_image(&mut self, file: &str) -> Result<Vec<f64>> {
        if let Some(index) = self.image_ids.get(file) {
            let image = &self.images[*index];
            return Ok(vec![*index as f64, f64::from(image.width()), f64::from(image.height())]);
        }
        let loaded = self.add_image(load_image(file)?);
        self.image_ids.insert(file.to_string(), self.images.len() - 1);
        Ok(loaded)
    }

    // A path command on a Path2D.
    fn path_op(&mut self, id: u32, op: &str, a: &[f64]) -> Result<()> {
        match self.paths.get_mut(&id) {
            Some(path) => path_command(path, op, a),
            None => Ok(()),
        }
    }

    // A new Path2D, from SVG path data (or empty). Returns its id.
    fn new_path(&mut self, svg: &str) -> u32 {
        let path = if svg.is_empty() { None } else { skia_safe::utils::parse_path::from_svg(svg) };
        let builder = path.map(|p| PathBuilder::new_path(&p)).unwrap_or_default();
        let id = self.new_id();
        self.paths.insert(id, builder);
        id
    }

    // A copy of a Path2D (new Path2D(path)).
    fn copy_path(&mut self, from: u32) -> u32 {
        let builder = self.paths.get(&from).map(|p| PathBuilder::new_path(&p.snapshot())).unwrap_or_default();
        let id = self.new_id();
        self.paths.insert(id, builder);
        id
    }

    // path.addPath(other, matrix)
    fn add_path(&mut self, id: u32, other: u32, m: &[f64]) {
        let m: Vec<f32> = m.iter().map(|v| *v as f32).collect();
        if let Some(other) = self.paths.get(&other).map(PathBuilder::snapshot)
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

    // createPattern(image, "repeat" | "repeat-x" | "repeat-y" | "no-repeat"). Returns its id.
    fn pattern(&mut self, image: Image, repetition: &str) -> Option<u32> {
        let tiles = match repetition {
            "repeat" => (TileMode::Repeat, TileMode::Repeat),
            "repeat-x" => (TileMode::Repeat, TileMode::Decal),
            "repeat-y" => (TileMode::Decal, TileMode::Repeat),
            "no-repeat" => (TileMode::Decal, TileMode::Decal),
            _ => return None,
        };
        let id = self.new_id();
        self.patterns.insert(id, Pattern { image, tiles, matrix: Matrix::new_identity() });
        Some(id)
    }

    // pattern.setTransform(matrix): the pattern is moved, scaled and turned by it.
    fn pattern_transform(&mut self, id: u32, m: &[f64]) {
        let m: Vec<f32> = m.iter().map(|v| *v as f32).collect();
        if m.iter().all(|v| v.is_finite())
            && let Some(pattern) = self.patterns.get_mut(&id)
        {
            pattern.matrix = canvas_matrix(&m);
        }
    }
}

// A Canvas 2D drawing context (the browser's CanvasRenderingContext2D) over a Skia canvas.
// Skia's canvas always holds one save() under everything a drawing does, so reset() can undo every
// transform and clip by restoring to it.
struct Canvas2D {
    surface: Surface,
    state: DrawState,
    stack: Vec<DrawState>,
    // The current path, in the current user space (when the transform changes, it is moved along so it stays put).
    path: PathBuilder,
    library: Rc<RefCell<Library>>,
}

impl Canvas2D {
    fn new(width: u32, height: u32) -> Result<Canvas2D> {
        Canvas2D::sharing(width, height, Rc::default())
    }

    // A canvas that shares paths, gradients, patterns and pictures with others.
    fn sharing(width: u32, height: u32, library: Rc<RefCell<Library>>) -> Result<Canvas2D> {
        let mut surface = new_surface(width, height)?;
        surface.canvas().save();
        Ok(Canvas2D { surface, state: DrawState::default(), stack: Vec::new(), path: PathBuilder::new(), library })
    }

    fn width(&self) -> u32 {
        self.surface.width() as u32
    }

    fn height(&self) -> u32 {
        self.surface.height() as u32
    }

    // The canvas's pixels as RGBA (not premultiplied).
    fn pixels(&mut self) -> Vec<u8> {
        surface_pixels(&mut self.surface)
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
    // Restoring to the canvas's first save undoes every transform and clip; then a new first save.
    fn reset(&mut self) {
        let canvas = self.surface.canvas();
        canvas.restore_to_count(1);
        canvas.save();
        canvas.clear(Color::TRANSPARENT);
        self.state = DrawState::default();
        self.stack.clear();
        self.path = PathBuilder::new();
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
                Some(font) => s.text.font = font,
                None => return false,
            },
            ("textAlign", "start" | "end" | "left" | "right" | "center") => s.text_align = value.to_string(),
            ("textBaseline", "top" | "hanging" | "middle" | "alphabetic" | "ideographic" | "bottom") => s.text_baseline = value.to_string(),
            ("letterSpacing", spacing) => match css_length(spacing, s.text.font.size) {
                Some(spacing) => s.text.letter_spacing = spacing,
                None => return false,
            },
            ("wordSpacing", spacing) => match css_length(spacing, s.text.font.size) {
                Some(spacing) => s.text.word_spacing = spacing,
                None => return false,
            },
            ("fontKerning", "auto" | "normal" | "none") => s.text.kerning = value.to_string(),
            ("fontStretch", stretch) => match font_stretch(stretch) {
                Some(stretch) => s.text.font.stretch = stretch,
                None => return false,
            },
            ("fontVariantCaps", "normal" | "small-caps" | "all-small-caps" | "petite-caps" | "all-petite-caps" | "unicase" | "titling-caps") => {
                s.text.caps = value.to_string()
            }
            ("textRendering", "auto" | "optimizeSpeed" | "optimizeLegibility" | "geometricPrecision") => s.text.rendering = value.to_string(),
            ("direction", "ltr" | "rtl" | "inherit") => s.text.right_to_left = value == "rtl",
            ("imageSmoothingQuality", "low" | "medium" | "high") => s.smoothing_quality = value.to_string(),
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
        let library = self.library.borrow();
        let ink = if library.gradients.contains_key(&id) {
            Ink::Gradient(id)
        } else if library.patterns.contains_key(&id) {
            Ink::Pattern(id)
        } else {
            return false;
        };
        drop(library);
        *self.ink_mut(stroke) = ink;
        true
    }

    fn ink_mut(&mut self, stroke: bool) -> &mut Ink {
        if stroke { &mut self.state.stroke } else { &mut self.state.fill }
    }

    // The font (and letter spacing) of a TextStyle.
    fn set_font_style(&mut self, style: &TextStyle) {
        self.state.text.font = Font::from_style(style);
        self.state.text.letter_spacing = style.letter_spacing.unwrap_or(0.0) as f32;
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

    // A path command on the current path (beginPath, moveTo, lineTo, arc ...).
    fn path_op(&mut self, op: &str, a: &[f64]) -> Result<()> {
        if op == "beginPath" {
            self.begin_path();
            return Ok(());
        }
        path_command(&mut self.path, op, a)
    }

    // The current path (id 0) or a Path2D (its id).
    fn path_snapshot(&self, id: u32) -> Option<SkPath> {
        if id == 0 {
            return Some(self.path.snapshot());
        }
        self.library.borrow().paths.get(&id).map(PathBuilder::snapshot)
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
        let bounds = Canvas2D::paint_bounds(*path.bounds(), &paint);
        self.draw_shape(Some(paint), Some(bounds), true, |canvas, paint| {
            canvas.draw_path(&path, paint);
        });
    }

    fn stroke(&mut self, id: u32) {
        let Some(path) = self.path_snapshot(id) else { return };
        let paint = self.stroke_paint();
        let bounds = Canvas2D::paint_bounds(*path.bounds(), &paint);
        self.draw_shape(Some(paint), Some(bounds), true, |canvas, paint| {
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
            Ink::Gradient(id) => self.library.borrow().gradients.get(&id).and_then(Gradient::shader),
            Ink::Pattern(id) => self.library.borrow().patterns.get(&id).and_then(|p| p.image.to_shader(p.tiles, self.sampling(), Some(&p.matrix))),
        };
        if !matches!(ink, Ink::Color(_)) {
            match shader {
                Some(shader) => {
                    paint.set_shader(shader);
                    paint.set_dither(true); // a slow gradient in 8 bits has no bands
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
        if !self.has_shadow() {
            return s.filter.clone();
        }
        // Canvas shadow blur is twice the Gaussian sigma.
        image_filters::drop_shadow(s.shadow_offset, (s.shadow_blur / 2.0, s.shadow_blur / 2.0), Color4f::from(s.shadow_color), None, s.filter.clone(), None)
    }

    // Is there a shadow to draw (a visible color, and a blur or an offset)?
    fn has_shadow(&self) -> bool {
        let s = &self.state;
        s.shadow_color.a() > 0 && (s.shadow_blur > 0.0 || s.shadow_offset != (0.0, 0.0))
    }

    // Draw with the current composite operation, shadow and filter. `paint`: the paint for the shape (it has
    // globalAlpha already); None for drawing that brings its own paints (draw_text), which then gets globalAlpha too.
    // `bounds`: where the drawing lands, in the current user space (None: unknown). `solid`: the shape is painted in
    // the paint's own color (fills, strokes and text; not pictures), so its shadow is that shape in the shadow color.
    //
    // Speed matters here: captions, titles and charts draw many shadowed shapes. A plain shadow is a blurred copy of
    // the shape drawn under it (a mask filter: no layer at all). Filters, composite modes and other shadows need a
    // layer; it covers only the shape (plus room for the blur), not the whole canvas.
    fn draw_shape(&mut self, paint: Option<Paint>, bounds: Option<Rect>, solid: bool, mut draw: impl FnMut(&Canvas, &Paint)) {
        let shadow = self.has_shadow();
        let effects = self.effects();
        let s = &self.state;
        let (blend, alpha) = (s.blend, s.alpha);
        let (shadow_color, shadow_blur, shadow_offset, no_filter) = (s.shadow_color, s.shadow_blur, s.shadow_offset, s.filter.is_none());
        let canvas = self.surface.canvas();
        // These modes change the whole canvas, also outside the shape (where the shape is see-through).
        let whole_canvas = matches!(blend, BlendMode::SrcIn | BlendMode::SrcOut | BlendMode::DstIn | BlendMode::DstATop | BlendMode::Src);
        match paint {
            Some(mut paint) if effects.is_none() && !whole_canvas => {
                paint.set_blend_mode(blend);
                draw(canvas, &paint);
            }
            None if effects.is_none() && blend == BlendMode::SrcOver && alpha >= 1.0 => draw(canvas, &Paint::default()),
            Some(mut paint) if shadow && no_filter && solid && blend == BlendMode::SrcOver && paint.shader().is_none() => {
                // The shadow: the same shape in the shadow color, blurred and moved in pixels (canvas shadows
                // ignore the transform), under the shape. Its alpha is the shadow color's times the shape's.
                let mut under = paint.clone();
                under.set_color(shadow_color);
                under.set_alpha_f(shadow_color.a() as f32 / 255.0 * paint.alpha_f());
                if shadow_blur > 0.0 {
                    // Canvas shadow blur is twice the Gaussian sigma.
                    under.set_mask_filter(skia_safe::MaskFilter::blur(skia_safe::BlurStyle::Normal, shadow_blur / 2.0, false));
                }
                let matrix = canvas.local_to_device();
                canvas.save();
                canvas.reset_matrix();
                canvas.translate(shadow_offset);
                canvas.concat_44(&matrix);
                draw(canvas, &under);
                canvas.restore();
                paint.set_blend_mode(blend);
                draw(canvas, &paint);
            }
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
                // The layer only needs to hold the shape (the filter's blur and offset reach beyond it on their own).
                let device_bounds = bounds.filter(|_| !whole_canvas).map(|b| matrix.to_m33().map_rect(b).0.with_outset((2.0, 2.0)));
                canvas.save();
                canvas.reset_matrix();
                let mut rec = SaveLayerRec::default().paint(&layer);
                if let Some(device_bounds) = &device_bounds {
                    rec = rec.bounds(device_bounds);
                }
                canvas.save_layer(&rec);
                canvas.set_matrix(&matrix);
                draw(canvas, &paint.unwrap_or_default());
                canvas.restore();
                canvas.restore();
            }
        }
    }

    // Where a shape with these bounds lands, with room for the stroke when it is stroked.
    fn paint_bounds(bounds: Rect, paint: &Paint) -> Rect {
        if paint.style() == PaintStyle::Fill {
            return bounds;
        }
        let reach = paint.stroke_width().max(1.0) * paint.stroke_miter().max(1.0);
        bounds.with_outset((reach, reach))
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
                self.draw_shape(Some(paint), Some(rect), true, |canvas, paint| {
                    canvas.draw_rect(rect, paint);
                });
            }
            "strokeRect" => {
                let paint = self.stroke_paint();
                let bounds = Canvas2D::paint_bounds(rect, &paint);
                self.draw_shape(Some(paint), Some(bounds), true, |canvas, paint| {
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

    fn begin_path(&mut self) {
        self.path = PathBuilder::new();
    }

    // A rounded rectangle with the same radius at every corner.
    fn round_rect(&mut self, x: f64, y: f64, width: f64, height: f64, radius: f64) -> Result<()> {
        self.path_op("roundRect", &[x, y, width, height, radius, radius, radius, radius, radius, radius, radius, radius])
    }

    // ----- Text -----

    // The left edge and baseline of text drawn at (0, 0) with the current textAlign, direction and textBaseline.
    fn text_offset(&self, width: f32) -> (f32, f32) {
        let (ascent, descent) = self.state.text.font.ascent_descent();
        // start and end follow the direction: right to left, start is the right edge.
        let align = match (self.state.text_align.as_str(), self.state.text.right_to_left) {
            ("start", true) | ("end", false) => "right",
            ("start", false) | ("end", true) => "left",
            (align, _) => align,
        };
        let dx = match align {
            "center" => -width / 2.0,
            "right" => -width,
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

    // How wide one line of text is in the current font and typography.
    fn text_width(&self, text: &str) -> f64 {
        f64::from(paragraph(text, &self.state.text, None).max_intrinsic_width())
    }

    // fillText or strokeText. max_width: squeeze the text to fit (infinite: no limit).
    fn fill_text(&mut self, text: &str, x: f64, y: f64, max_width: f64, stroke: bool) {
        if !x.is_finite() || !y.is_finite() || max_width.is_nan() || max_width <= 0.0 {
            return;
        }
        let text = text.replace(['\n', '\r', '\t', '\u{c}'], " ");
        let look = self.state.text.clone();
        let width = paragraph(&text, &look, None).max_intrinsic_width();
        let (dx, dy) = self.text_offset(width);
        let squeeze = if f64::from(width) > max_width { (max_width / f64::from(width)) as f32 } else { 1.0 };
        let paint = if stroke { self.stroke_paint() } else { self.fill_paint() };
        // Where the glyphs land (with room for strokes, accents and slanted letters).
        let (ascent, descent) = look.font.ascent_descent();
        let reach = look.font.size * 0.5 + if stroke { self.state.line_width } else { 0.0 };
        let (left, top) = (x as f32 + dx * squeeze, y as f32 + dy - ascent);
        let bounds = Rect::from_xywh(left, top, width * squeeze, ascent + descent).with_outset((reach, reach));
        self.draw_shape(Some(paint), Some(bounds), true, |canvas, paint| {
            let paragraph = paragraph(&text, &look, Some(paint));
            canvas.save();
            canvas.translate((x as f32, y as f32));
            canvas.scale((squeeze, 1.0));
            paragraph.paint(canvas, (dx, dy - paragraph.alphabetic_baseline()));
            canvas.restore();
        });
    }

    // measureText: width, actualBoundingBox left/right/ascent/descent, fontBoundingBox ascent/descent,
    // emHeight ascent/descent, and the alphabetic, hanging and ideographic baselines (from the textBaseline).
    // The width has the letter and word spacing in it, like the drawn text.
    fn measure_text(&self, text: &str) -> Vec<f64> {
        let look = &self.state.text;
        let font = &look.font;
        let width = paragraph(text, look, None).max_intrinsic_width();
        let (ascent, descent) = font.ascent_descent();
        let (dx, dy) = self.text_offset(width);
        // The ink of the glyphs (from the font), stretched to the spaced width on the right.
        let (advance, ink) = font.skia_font().map(|f| f.measure_str(text, None)).unwrap_or((width, Rect::from_xywh(0.0, -ascent, width, ascent + descent)));
        let em = ascent + descent;
        let (em_ascent, em_descent) = if em > 0.0 { (font.size * ascent / em, font.size * descent / em) } else { (font.size, 0.0) };
        let values = [
            width,
            -(dx + ink.left),
            dx + ink.right + (width - advance),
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
        // Where the block lands: its measured box, plus room for its own shadow, stroke and overhanging letters.
        let bounds = (self.state.filter.is_some() || self.has_shadow() || self.state.blend != BlendMode::SrcOver || self.state.alpha < 1.0).then(|| {
            let block = measure_text(text, style);
            let left = match style.align.as_deref() {
                Some("center") => x - block.width / 2.0,
                Some("right") => x - block.width,
                _ => x,
            };
            let size = style.size.unwrap_or(48.0);
            let reach = (size * 0.5 + style.shadow.unwrap_or(0.0) * 2.0 + style.stroke_width.unwrap_or(size / 8.0)) as f32;
            Rect::from_xywh(left as f32, y as f32, block.width as f32, block.height as f32).with_outset((reach, reach))
        });
        self.draw_shape(None, bounds, false, |canvas, _| drawn = draw_text(canvas, text, x, y, style));
        drawn
    }

    // ----- Pictures -----

    // The canvas as a picture (to draw it on another canvas, or on itself).
    fn snapshot(&mut self) -> Image {
        self.surface.image_snapshot()
    }

    // drawImage(image, dx, dy) / (image, dx, dy, dw, dh) / (image, sx, sy, sw, sh, dx, dy, dw, dh).
    fn draw_image(&mut self, image: &Image, a: &[f64]) -> Result<()> {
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
        self.draw_shape(Some(paint), Some(target), false, |canvas, paint| {
            canvas.draw_image_rect_with_sampling_options(image, Some((&source, SrcRectConstraint::Fast)), target, sampling, paint);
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

// Overshoots a little, then settles (for things that pop in).
fn back_out(x: f64) -> f64 {
    let x = clamp01(x) - 1.0;
    1.0 + 2.70158 * x.powi(3) + 1.70158 * x.powi(2)
}

/// The frames a canvas or page renders: size, frame rate, length, see-through, and a sound to add.
#[derive(Debug, Clone, Default)]
pub struct FrameSize {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub duration: f64,
    pub transparent: bool,
    pub audio: Option<String>,
}

/// Where a drawing's frames go: into a file, or one by one to whoever composes them (a film).
#[derive(Clone, Copy)]
enum Out<'a> {
    File(&'a str),
    Frames(EachFrame<'a>),
}

/// Takes a drawing's frames one by one: RGBA, premultiplied (gpu's Format::SKIA). Answers whether it wants more.
pub type EachFrame<'a> = &'a dyn Fn(&[u8]) -> Result<bool>;

// Is this output one picture (not a video)?
fn is_still(output: Out) -> bool {
    matches!(output, Out::File(file) if has_extension(file, &["png", "jpg", "jpeg", "webp"]))
}

/// A .jpg has no transparency: a see-through drawing would be flattened onto white (white text on white).
pub fn check_see_through(output: &str, transparent: bool) -> Result<()> {
    if transparent && has_extension(output, &["jpg", "jpeg"]) {
        bail!("A .jpg cannot be see-through (white text would land on white). Use .png for a see-through picture (.mov or .webm for video), or leave out --transparent.");
    }
    Ok(())
}

// The canvas size: exactly as asked for a picture; a video needs an even width and height.
fn frame_dimensions(output: Out, size: &FrameSize) -> (u32, u32) {
    if is_still(output) { (size.width.max(1), size.height.max(1)) } else { (even(f64::from(size.width)), even(f64::from(size.height))) }
}

fn frame_canvas(output: Out, size: &FrameSize) -> Result<Canvas2D> {
    let (width, height) = frame_dimensions(output, size);
    Canvas2D::new(width, height)
}

// Draw every frame of a video on `ctx`, or one picture (at still_time) when the output is .png/.jpg/.webp.
// draw(time) draws one frame on a clear canvas in the starting state.
// canvas(): the canvas that becomes the picture or video. The video is encoded on another thread while the next
// frames are drawn.
fn paint_frames<'a>(output: Out, size: &FrameSize, canvas: &dyn Fn() -> RefMut<'a, Canvas2D>, draw: &mut dyn FnMut(f64) -> Result<()>, still_time: f64) -> Result<Drawn> {
    let mut paint = |time: f64| -> Result<()> {
        canvas().reset();
        draw(time)
    };
    let frames = js_round(size.duration * size.fps).max(1.0) as u32;
    let output = match output {
        Out::File(file) => file,
        Out::Frames(each) => {
            for n in 0..frames {
                paint(f64::from(n) / size.fps)?;
                let more = each(canvas().surface.peek_pixels().and_then(|pixels| pixels.bytes()).context("Could not read the drawing.")?)?;
                if !more {
                    return Ok(Drawn { frames: n + 1, ..Default::default() });
                }
            }
            return Ok(Drawn { frames, ..Default::default() });
        }
    };
    check_see_through(output, size.transparent)?;
    if is_still(Out::File(output)) {
        paint(still_time)?;
        save_canvas(&mut canvas().surface, output, 0)?;
        return Ok(Drawn { frames: 1, ..Default::default() });
    }
    let (width, height) = {
        let canvas = canvas();
        (canvas.width(), canvas.height())
    };
    let options = VideoOptions { width, height, fps: size.fps, audio: size.audio.clone(), audio_end: Some(f64::from(frames) / size.fps), transparent: size.transparent, draft: false };
    let mut writer = write_video(output, &options)?.behind(3);
    for n in 0..frames {
        paint(f64::from(n) / size.fps)?;
        let pixels = canvas().pixels();
        writer.write(pixels)?;
    }
    writer.finish()?;
    Ok(Drawn { frames, ..Default::default() })
}

// ---------- Text laid out by Skia (templates and captions) ----------
// Lines break where the language allows (spaces, between Chinese and Japanese characters, after hyphens; a word too
// long for its line is split), right-to-left text (Arabic, Hebrew) reads right to left, and characters joEdit's fonts
// lack come from the system's fonts.

/// Does this text read right to left? Its first letter with a direction decides (Arabic, Hebrew ...), as in browsers.
pub fn right_to_left(text: &str) -> bool {
    for c in text.chars() {
        let code = c as u32;
        if matches!(code, 0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF | 0x10800..=0x10FFF | 0x1E800..=0x1EFFF) {
            return true;
        }
        if c.is_alphabetic() {
            return false;
        }
    }
    false
}

// Chinese and Japanese characters (and their punctuation) are words of their own: titles animate them one by one.
fn stands_alone(c: char) -> bool {
    matches!(c as u32, 0x3000..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF | 0x20000..=0x2FFFF)
}

// The words of a text (CJK: characters) as ranges of UTF-16 units (Skia's text positions), and whether each is
// a space-separated word.
fn text_units(text: &str) -> Vec<(std::ops::Range<usize>, bool)> {
    let mut units = Vec::new();
    let mut start: Option<usize> = None;
    let mut at = 0;
    for c in text.chars() {
        let length = c.len_utf16();
        if c.is_whitespace() || stands_alone(c) {
            if let Some(from) = start.take() {
                units.push((from..at, true));
            }
            if !c.is_whitespace() {
                units.push((at..at + length, false));
            }
        } else if start.is_none() {
            start = Some(at);
        }
        at += length;
    }
    if let Some(from) = start {
        units.push((from..at, true));
    }
    units
}

/// Is this font family installed (joEdit's fonts, fonts a drawing registered, or the system's)?
pub fn font_installed(family: &str) -> bool {
    if ["sans-serif", "serif", "monospace", "system-ui", "cursive", "fantasy"].contains(&family.trim().to_lowercase().as_str()) {
        return true;
    }
    // Skia answers its default font when nothing matches: a font is there when its name is the one asked for, or
    // (a font registered under a name of its own) when it is not that default.
    let mut collection = font_collection();
    let wanted = family.trim().to_lowercase();
    let Some(found) = collection.find_typefaces(&[family], FontStyle::normal()).into_iter().next() else { return false };
    if found.family_name().to_lowercase() == wanted {
        return true;
    }
    let fallback = collection.find_typefaces(&["joEdit no such font"], FontStyle::normal()).into_iter().next();
    fallback.is_some_and(|fallback| fallback.unique_id() != found.unique_id())
}

// A warning for each font that is not installed (Skia then uses Inter, joEdit's default font).
fn font_warnings(families: &[&str]) -> Vec<String> {
    let mut warnings = Vec::new();
    for family in families {
        if !font_installed(family) && !warnings.iter().any(|w: &String| w.contains(&format!("\"{family}\""))) {
            let own: Vec<&str> = FONT_FAMILIES.iter().map(|(_, name)| *name).collect();
            warnings.push(format!("The font \"{family}\" is not installed, so Inter was used. joEdit's fonts: {}.", own.join(", ")));
        }
    }
    warnings
}

// How a piece of template text looks.
#[derive(Clone)]
struct Type {
    font: String,
    size: f32,
    weight: i32,
    color: Color,
    letter_spacing: f32, // extra pixels between letters
    line_height: f32,    // line spacing, times the size
    tabular: bool,       // every digit as wide as the others (a counting number does not wobble)
    shadow: bool,        // a wide, soft shadow, so light text over footage stays readable
}

impl Type {
    fn new(font: &str, size: f32, weight: i32, color: &str) -> Type {
        let color = parse_color(color).unwrap_or(Color::WHITE);
        Type { font: font.to_string(), size, weight, color, letter_spacing: 0.0, line_height: 1.15, tabular: false, shadow: false }
    }

    // Text over footage: light text gets a shadow, dark text (over something bright) would only look dirty.
    fn over_footage(self, transparent: bool) -> Type {
        let light = is_light(self.color);
        Type { shadow: transparent && light, ..self }
    }

    fn sized(&self, size: f32) -> Type {
        Type { size, ..self.clone() }
    }
}

fn is_light(color: Color) -> bool {
    0.3 * f32::from(color.r()) + 0.59 * f32::from(color.g()) + 0.11 * f32::from(color.b()) > 110.0
}

// Text laid out in `width` pixels (see above), aligned "left", "center" or "right".
fn lay_out(text: &str, look: &Type, width: f32, align: &str) -> Paragraph {
    use skia_safe::textlayout::{TextAlign, TextDirection, TextShadow};
    let mut style = skia_safe::textlayout::TextStyle::new();
    let family = if look.font == "Inter" && look.size >= 40.0 { INTER_DISPLAY } else { look.font.as_str() };
    style.set_font_families(&[family, "Inter"]);
    style.set_font_size(look.size);
    style.set_font_style(FontStyle::new(look.weight.into(), skia_safe::font_style::Width::NORMAL, skia_safe::font_style::Slant::Upright));
    style.set_letter_spacing(look.letter_spacing);
    style.set_height(look.line_height);
    style.set_height_override(true);
    style.set_color(look.color);
    if look.tabular {
        style.add_font_feature("tnum", 1);
    }
    if look.shadow {
        let shadow = Color::from_argb((f32::from(look.color.a()) * 0.38) as u8, 0, 0, 0);
        style.add_shadow(TextShadow::new(shadow, (0.0, look.size * 0.02), f64::from(look.size) * 0.12));
    }
    let mut paragraph_style = ParagraphStyle::new();
    paragraph_style.set_text_style(&style);
    paragraph_style.set_text_direction(if right_to_left(text) { TextDirection::RTL } else { TextDirection::LTR });
    paragraph_style.set_text_align(match align {
        "left" => TextAlign::Left,
        "right" => TextAlign::Right,
        _ => TextAlign::Center,
    });
    let mut builder = ParagraphBuilder::new(&paragraph_style, font_collection());
    builder.push_style(&style);
    builder.add_text(text);
    let mut paragraph = builder.build();
    paragraph.layout(width.max(1.0));
    paragraph
}

// Lay text out in `width`, made smaller (down to `smallest`) until its longest word fits on a line, it has at most
// `max_lines` lines and it is at most `max_height` tall. Answers the paragraph and the size used.
fn fit_text(text: &str, look: &Type, width: f32, align: &str, max_lines: usize, max_height: f32, smallest: f32) -> (Paragraph, f32) {
    let mut size = look.size;
    loop {
        let paragraph = lay_out(text, &look.sized(size), width, align);
        let fits = paragraph.min_intrinsic_width() <= width + 0.5 && paragraph.line_number() <= max_lines.max(1) && paragraph.height() <= max_height;
        if fits || size <= smallest {
            return (paragraph, size);
        }
        size = (size * 0.92).max(smallest);
    }
}

// A word of a laid-out text (CJK: a character), set on its own so it can move: its paragraph, where it is drawn
// (top-left) and the box it covers.
struct Word {
    paragraph: Paragraph,
    at: (f32, f32),
    area: Rect,
}

// The words of a laid-out text, in reading order, each at the place the layout gave it (right-to-left and CJK too).
fn words_of(paragraph: &Paragraph, text: &str, look: &Type) -> Vec<Word> {
    use skia_safe::textlayout::{RectHeightStyle, RectWidthStyle};
    let utf16: Vec<u16> = text.encode_utf16().collect();
    let mut words = Vec::new();
    for (range, _) in text_units(text) {
        let found = paragraph.get_rects_for_range(range.clone(), RectHeightStyle::Max, RectWidthStyle::Tight);
        let Some(first) = found.first() else { continue };
        let Some(line) = paragraph.get_line_number_at_utf16_offset(range.start).and_then(|n| paragraph.get_line_metrics_at(n)) else { continue };
        let word = String::from_utf16_lossy(&utf16[range]);
        let alone = lay_out(&word, look, 1.0e6, "left");
        // Left edge from the layout, baseline on the line's baseline.
        let at = (first.rect.left, line.baseline as f32 - alone.alphabetic_baseline());
        let area = Rect::from_xywh(at.0, at.1, alone.max_intrinsic_width(), alone.height()).with_outset((look.size * 0.15, look.size * 0.15));
        words.push(Word { paragraph: alone, at, area });
    }
    words
}

// Lay text out in `width`, then make the lines as even as they can be with the same number of lines (no word left
// alone on the last line), like CSS text-wrap: balance. Answers the paragraph and how far right to draw it so it
// sits in `width` as aligned.
fn balanced(text: &str, look: &Type, width: f32, align: &str) -> (Paragraph, f32) {
    let full = lay_out(text, look, width, align);
    let lines = full.line_number();
    if lines < 2 {
        return (full, 0.0);
    }
    // The narrowest width that still needs only this many lines.
    let (mut low, mut high) = (full.min_intrinsic_width().max(width / lines as f32 * 0.9), width);
    for _ in 0..10 {
        let middle = (low + high) / 2.0;
        if lay_out(text, look, middle, align).line_number() <= lines {
            high = middle;
        } else {
            low = middle;
        }
    }
    let narrow = lay_out(text, look, high.ceil() + 1.0, align);
    let offset = match align {
        "left" => 0.0,
        "right" => width - narrow.max_width(),
        _ => (width - narrow.max_width()) / 2.0,
    };
    (narrow, offset)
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

/// How a template is laid out and moves, on top of TemplateOptions. Every field is optional (None keeps the default).
/// align: "left" | "center" | "right". position: "top" | "center" | "bottom". size: the main text in pixels (made
/// smaller when it would not fit the frame). animation: title "rise" (default) | "fade" | "pop" | "slide" | "type" |
/// "none"; lower third "slide" (default) | "fade" | "none". max_lines: the most lines for the main text before it is
/// made smaller (title 3). color: the text color, instead of the brand's; accent: a thin rule in this color (no rule
/// without it).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TemplateLayout {
    pub align: Option<String>,
    pub position: Option<String>,
    pub size: Option<f64>,
    pub animation: Option<String>,
    pub max_lines: Option<u32>,
    pub color: Option<String>,
    pub accent: Option<String>,
}

/// The title animations.
pub const TITLE_ANIMATIONS: &[&str] = &["rise", "fade", "pop", "slide", "type", "none"];
/// The lower third animations.
pub const LOWER_THIRD_ANIMATIONS: &[&str] = &["slide", "fade", "none"];

impl TemplateLayout {
    // Unknown words are errors that list the choices.
    fn check(&self, animations: &[&str]) -> Result<()> {
        let one_of = |what: &str, value: &Option<String>, choices: &[&str]| -> Result<()> {
            match value {
                Some(value) if !choices.contains(&value.as_str()) => bail!("Unknown {what} \"{value}\". Choose: {}", choices.join(", ")),
                _ => Ok(()),
            }
        };
        one_of("align", &self.align, &["left", "center", "right"])?;
        one_of("position", &self.position, &["top", "center", "bottom"])?;
        one_of("animation", &self.animation, animations)?;
        if let Some(size) = self.size
            && !(size > 0.0 && size.is_finite())
        {
            bail!("--size is the text size in pixels, more than 0 (got {size}).");
        }
        for color in [&self.color, &self.accent].into_iter().flatten() {
            parse_color(color)?;
        }
        Ok(())
    }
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
    layout: TemplateLayout,
    text_color: String,
}

// Fill in template defaults from the options, the layout and the brand kit.
fn template_defaults(o: &TemplateOptions, layout: &TemplateLayout) -> Template {
    let brand = o.brand.clone().unwrap_or_else(default_brand);
    Template {
        text: o.text.clone(),
        subtitle: o.subtitle.clone().filter(|s| !s.trim().is_empty()),
        duration: o.duration.unwrap_or(4.0),
        width: f64::from(o.width.unwrap_or(1920)),
        height: f64::from(o.height.unwrap_or(1080)),
        fps: o.fps.unwrap_or(30.0),
        transparent: o.transparent,
        text_color: layout.color.clone().unwrap_or_else(|| brand.colors.text.clone()),
        brand,
        layout: layout.clone(),
    }
}

// Draw a template's frames (on a Skia canvas that starts clear each frame). Warns about fonts that are not installed.
fn draw_template(output: Out, o: &Template, still_time: f64, draw: impl Fn(&Canvas, f64)) -> Result<Drawn> {
    let size = FrameSize { width: o.width as u32, height: o.height as u32, fps: o.fps, duration: o.duration, transparent: o.transparent, audio: None };
    let ctx = RefCell::new(frame_canvas(output, &size)?);
    let mut drawn = paint_frames(
        output,
        &size,
        &|| ctx.borrow_mut(),
        &mut |t| {
            draw(ctx.borrow_mut().surface.canvas(), t);
            Ok(())
        },
        still_time,
    )?;
    drawn.warnings = font_warnings(&[&o.brand.fonts.heading, &o.brand.fonts.body]);
    Ok(drawn)
}

// Sizes scale with the frame: 1% of the width of a 1920x1080 frame, measured on the frame's shorter side, so text is
// as big on a phone (1080x1920) or a square as on a 16:9 frame of the same width.
fn unit_of(o: &Template) -> f32 {
    (o.width.min(o.height) / 56.25) as f32
}

// A tall frame (phones): text keeps clear of the app's buttons and captions at the bottom.
fn is_portrait(o: &Template) -> bool {
    o.height > o.width * 1.2
}

// The brand background, unless the template is see-through.
fn background(canvas: &Canvas, o: &Template) {
    if !o.transparent {
        let mut paint = Paint::default();
        paint.set_color(parse_color(&o.brand.colors.background).unwrap_or(Color::BLACK));
        canvas.draw_rect(Rect::from_wh(o.width as f32, o.height as f32), &paint);
    }
}

// Draw `draw` see-through by `alpha`, within `bounds`.
fn faded(canvas: &Canvas, bounds: Rect, alpha: f32, draw: impl FnOnce(&Canvas)) {
    if alpha >= 0.999 {
        draw(canvas);
        return;
    }
    let mut paint = Paint::default();
    paint.set_alpha_f(alpha.clamp(0.0, 1.0));
    canvas.save_layer(&SaveLayerRec::default().bounds(&bounds).paint(&paint));
    draw(canvas);
    canvas.restore();
}

// A rectangle in a color, see-through by alpha.
fn fill(canvas: &Canvas, rect: Rect, color: &str, alpha: f32) {
    let mut paint = Paint::default();
    paint.set_anti_alias(true);
    paint.set_color(parse_color(color).unwrap_or(Color::WHITE));
    paint.set_alpha_f(paint.alpha_f() * alpha.clamp(0.0, 1.0));
    canvas.draw_rect(rect, &paint);
}

// Which side text keeps to when the layout does not say: where its reading starts.
fn own_side(text: &str) -> &'static str {
    if right_to_left(text) { "right" } else { "left" }
}

// Where a block of `width` sits across the frame for an alignment, with this margin.
fn aligned_left(align: &str, frame_width: f32, width: f32, margin: f32) -> f32 {
    match align {
        "left" => margin,
        "right" => frame_width - margin - width,
        _ => (frame_width - width) / 2.0,
    }
}

// The title, worked out once: the heading and subtitle laid out to fit the frame, and where each word lands.
struct TitlePlan {
    heading_at: (f32, f32),
    words: Vec<Word>, // each word (CJK: each character), in reading order, relative to heading_at
    stagger: f64,     // seconds between one word and the next
    rule: Option<Rect>, // a thin rule in the accent color, grown
    rule_from: f32,     // where the rule grows from (its x when it has no width)
    subtitle: Option<(Paragraph, (f32, f32))>,
    subtitle_at: f64, // when the subtitle starts to come in
    still: f64,       // the moment everything is on screen (for a picture)
}

const TITLE_IN: f64 = 0.6; // how long a title's word takes to come in
const TITLE_OUT: f64 = 0.35; // and the title to go

fn plan_title(o: &Template, warnings: &mut Vec<String>) -> TitlePlan {
    let unit = unit_of(o);
    let (width, height) = (o.width as f32, o.height as f32);
    let fonts = &o.brand.fonts;
    let align = o.layout.align.as_deref().unwrap_or(own_side(&o.text));
    let animation = o.layout.animation.as_deref().unwrap_or("rise");
    let margin = if align == "center" { unit * 6.0 } else { unit * 8.0 };
    let text_width = (width - 2.0 * margin).max(unit * 10.0);
    // The subtitle: made smaller first if a long word does not fit on its line.
    let few_words = o.text.chars().count() <= 24;
    let wanted = o.layout.size.map_or(unit * if few_words { 9.5 } else { 7.0 }, |s| s as f32);
    let body = Type { line_height: 1.3, ..Type::new(&fonts.body, (unit * 2.4).min(wanted * 0.5), 400, &o.text_color) }.over_footage(o.transparent);
    let subtitle = o.subtitle.as_deref().map(|text| balanced(text, &body.sized(fit_text(text, &body, text_width, align, 3, height * 0.3, unit * 1.2).1), text_width, align));
    let subtitle_height = subtitle.as_ref().map_or(0.0, |(p, _)| unit * 1.4 + p.height());
    // The heading: made smaller until it fits the frame (its longest word on a line, at most max_lines lines, and
    // the whole block in 80% of the height).
    let has_rule = o.layout.accent.is_some();
    let (gap, rule_height) = (unit * 1.8, unit * 0.2);
    let rule_room = if has_rule { gap + rule_height } else { 0.0 };
    let heading_type = Type { line_height: 1.05, ..Type::new(&fonts.heading, wanted, 600, &o.text_color) }.over_footage(o.transparent);
    let max_lines = o.layout.max_lines.unwrap_or(3).max(1) as usize;
    let room = (height * 0.8 - rule_room - subtitle_height).max(unit * 4.0);
    let (_, size) = fit_text(&o.text, &heading_type, text_width, align, max_lines, room, unit * 1.5);
    // Big capitals need air between them, big small letters do not.
    let capitals = o.text == o.text.to_uppercase() && o.text != o.text.to_lowercase();
    let heading_type = Type { letter_spacing: size * if capitals { 0.02 } else { -0.02 }, ..heading_type.sized(size) };
    let (heading, heading_offset) = balanced(&o.text, &heading_type, text_width, align);
    if o.layout.size.is_some() && size < wanted - 0.5 {
        warnings.push(format!("The title was made smaller ({} px instead of {}) to fit the frame.", size.round(), wanted.round()));
    } else if size < wanted * 0.5 {
        // Made so much smaller to fit (often by --max-lines 1) that it no longer reads as a title.
        warnings.push(format!(
            "The title was made much smaller ({} px instead of {}) to fit in {max_lines} line(s): allow more lines (--max-lines) or shorten it.",
            size.round(),
            wanted.round()
        ));
    }
    let block = heading.height() + rule_room + subtitle_height;
    let portrait = is_portrait(o);
    let top = match o.layout.position.as_deref() {
        Some("top") => height * if portrait { 0.12 } else { 0.1 },
        Some("bottom") => height * if portrait { 0.78 } else { 0.9 } - block,
        _ => (height - block) / 2.0,
    };
    let words = words_of(&heading, &o.text, &heading_type);
    // Words come in one after another; many words come in faster, so all are in before the title fades out.
    let count = words.len().max(1) as f64;
    let room_in_time = (o.duration - TITLE_OUT - TITLE_IN - 0.2).max(0.3);
    let stagger = match animation {
        "type" => 0.08f64.min(room_in_time / count),
        "fade" | "none" => 0.0,
        _ => 0.07f64.min(0.8 / count).min(room_in_time / count),
    };
    let heading_done = stagger * (count - 1.0) + if animation == "type" { 0.0 } else { TITLE_IN };
    let subtitle_at = if animation == "type" { heading_done } else { 0.3 };
    let rule_width = unit * 7.0;
    let rule_y = top + heading.height() + gap;
    let rule_x = aligned_left(align, width, rule_width, margin);
    let rule_from = match align {
        "left" => rule_x,
        "right" => rule_x + rule_width,
        _ => rule_x + rule_width / 2.0,
    };
    let still = if animation == "none" { 0.0 } else { 1.6f64.max(heading_done + 0.05).max(subtitle_at + 0.8).min((o.duration - TITLE_OUT).max(o.duration / 2.0)) };
    TitlePlan {
        heading_at: (margin + heading_offset, top),
        words,
        stagger,
        subtitle: subtitle.map(|(p, offset)| (p, (margin + offset, top + heading.height() + rule_room + unit * 1.4))),
        rule: has_rule.then(|| Rect::from_xywh(rule_x, rule_y, rule_width, rule_height)),
        rule_from,
        subtitle_at,
        still,
    }
}

// Big title: the words come in (each a little later), then the subtitle, and then it all stands still until it goes. Each word is the heading drawn through that word's box, so the words sit exactly where the
// text layout put them (right-to-left and CJK text too).
fn draw_title(canvas: &Canvas, t: f64, o: &Template, plan: &TitlePlan) {
    let unit = unit_of(o);
    let animation = o.layout.animation.as_deref().unwrap_or("rise");
    let moving = animation != "none";
    background(canvas, o);
    let out = if moving { clamp01((t - (o.duration - TITLE_OUT).max(0.0)) / TITLE_OUT) } else { 0.0 };
    let fade = (1.0 - out) as f32;
    let (x, y) = plan.heading_at;
    let leftward = if right_to_left(&o.text) { 1.0 } else { -1.0 };
    for (n, word) in plan.words.iter().enumerate() {
        let delay = n as f64 * plan.stagger;
        let p = match animation {
            "none" => 1.0,
            "fade" => ease_out(t / TITLE_IN),
            "type" => f64::from(u8::from(t >= delay)),
            _ => ease_out((t - delay) / TITLE_IN),
        };
        let alpha = fade * if animation == "pop" { clamp01((t - delay) / 0.2) as f32 } else { p as f32 };
        if alpha <= 0.0 {
            continue; // a word that is not in yet is not drawn at all
        }
        canvas.save();
        canvas.translate((x, y));
        match animation {
            "rise" => {
                canvas.translate((0.0, unit * 1.2 * (1.0 - p as f32)));
            }
            "slide" => {
                canvas.translate((leftward * unit * 4.0 * (1.0 - p as f32), 0.0));
            }
            "pop" => {
                let scale = 0.6 + 0.4 * back_out((t - delay) / 0.5) as f32;
                let centre = word.area.center();
                canvas.translate(centre);
                canvas.scale((scale, scale));
                canvas.translate((-centre.x, -centre.y));
            }
            _ => {}
        }
        faded(canvas, word.area, alpha, |canvas| word.paragraph.paint(canvas, word.at));
        canvas.restore();
    }
    let grow = if moving { ease_out((t - 0.2) / 0.6) as f32 } else { 1.0 };
    if let (Some(rule), Some(accent)) = (plan.rule, &o.layout.accent)
        && grow > 0.0
    {
        let (left, right) = (plan.rule_from + (rule.left - plan.rule_from) * grow, plan.rule_from + (rule.right - plan.rule_from) * grow);
        fill(canvas, Rect::new(left, rule.top, right, rule.bottom), accent, fade);
    }
    if let Some((subtitle, (sx, sy))) = &plan.subtitle {
        let p = if moving { ease_out((t - plan.subtitle_at) / TITLE_IN) as f32 } else { 1.0 };
        if p > 0.0 {
            let lift = unit * 0.6 * (1.0 - p);
            let bounds = Rect::from_xywh(*sx, sy + lift, subtitle.max_width(), subtitle.height()).with_outset((unit, unit));
            faded(canvas, bounds, 0.78 * p * fade, |canvas| subtitle.paint(canvas, (*sx, sy + lift)));
        }
    }
}

// The lower third, worked out once: the name and role laid out to fit, and where they sit.
struct LowerThirdPlan {
    name: Paragraph,
    role: Option<Paragraph>,
    at: (f32, f32),     // the top left of the name
    role_top: f32,      // the top of the role
    rule: Option<Rect>, // a thin rule beside the text, in the accent color
}

fn plan_lower_third(o: &Template) -> LowerThirdPlan {
    let unit = unit_of(o);
    let (width, height) = (o.width as f32, o.height as f32);
    let fonts = &o.brand.fonts;
    let text_align = own_side(&o.text);
    let align = o.layout.align.as_deref().unwrap_or(text_align);
    // The text wraps at half of the frame (80% on a phone) and is made smaller when a word does not fit.
    let text_width = width * if is_portrait(o) { 0.8 } else { 0.5 };
    let name_type = Type { line_height: 1.1, ..Type::new(&fonts.heading, o.layout.size.map_or(unit * 2.9, |s| s as f32), 600, &o.text_color) }.over_footage(true);
    let (name, name_size) = fit_text(&o.text, &name_type, text_width, text_align, o.layout.max_lines.unwrap_or(2) as usize, height * 0.25, unit * 1.2);
    let role_type = Type { line_height: 1.25, ..Type::new(&fonts.body, unit * 1.7, 400, &o.text_color) }.over_footage(true);
    let role = o.subtitle.as_deref().map(|text| fit_text(text, &role_type, text_width, text_align, 2, height * 0.15, unit));
    // Lay the text out again at its own width, so right-to-left lines line up on the right.
    let content = name.longest_line().max(role.as_ref().map_or(0.0, |(r, _)| r.longest_line())).ceil() + 1.0;
    let name_type = Type { letter_spacing: name_size * -0.01, ..name_type.sized(name_size) };
    let name = lay_out(&o.text, &name_type, content, text_align);
    let role = o.subtitle.as_deref().zip(role).map(|(text, (_, size))| lay_out(text, &role_type.sized(size), content, text_align));
    let block = name.height() + role.as_ref().map_or(0.0, |r| unit * 0.35 + r.height());
    // The rule stands in the margin, so the text keeps its edge.
    let margin = unit * 6.0;
    let left = aligned_left(align, width, content, margin);
    let top = match o.layout.position.as_deref() {
        Some("top") => height * 0.12,
        Some("center") => (height - block) / 2.0,
        _ => height * if is_portrait(o) { 0.7 } else { 0.85 } - block,
    };
    let rule_width = unit * 0.2;
    let rule_x = if align == "right" { left + content + unit * 1.2 } else { left - unit * 1.2 - rule_width };
    LowerThirdPlan {
        at: (left, top),
        role_top: top + name.height() + unit * 0.35,
        rule: o.layout.accent.is_some().then(|| Rect::from_xywh(rule_x, top, rule_width, block)),
        name,
        role,
    }
}

// Lower third: a name and a role near the bottom, straight on the picture, which is shaded softly behind them (with no
// edge to see). They come up from behind their own baselines, and fade away together.
fn draw_lower_third(canvas: &Canvas, t: f64, o: &Template, plan: &LowerThirdPlan) {
    let unit = unit_of(o);
    let animation = o.layout.animation.as_deref().unwrap_or("slide");
    background(canvas, o);
    let (moving, sliding) = (animation != "none", animation == "slide");
    let out = if moving { clamp01((t - (o.duration - 0.3).max(0.0)) / 0.3) as f32 } else { 0.0 };
    let alpha = (1.0 - out) * if moving { ease_out(t / 0.5) as f32 } else { 1.0 };
    if alpha <= 0.0 {
        return;
    }
    let (left, top) = plan.at;
    let bottom = plan.role.as_ref().map_or(top + plan.name.height(), |role| plan.role_top + role.height());
    let text = Rect::new(left, top, left + plan.name.max_width(), bottom);
    let everything = text.with_outset((unit * 14.0, unit * 14.0));
    faded(canvas, everything, alpha, |canvas| {
        let light = is_light(parse_color(&o.text_color).unwrap_or(Color::WHITE));
        let mut shade = Paint::default();
        shade.set_color(if light { Color::from_argb(105, 0, 0, 0) } else { Color::from_argb(105, 255, 255, 255) });
        shade.set_mask_filter(skia_safe::MaskFilter::blur(skia_safe::BlurStyle::Normal, unit * 3.4, false));
        canvas.draw_rect(text.with_outset((unit * 2.0, unit * 0.8)), &shade);
        let line = |words: &Paragraph, y: f32, delay: f64| {
            let p = if sliding { ease_out((t - delay) / 0.55) as f32 } else { 1.0 };
            canvas.save();
            if p < 1.0 {
                canvas.clip_rect(Rect::new(left - unit, y - unit, left + words.max_width() + unit, y + words.height()), ClipOp::Intersect, true);
            }
            words.paint(canvas, (left, y + words.height() * (1.0 - p)));
            canvas.restore();
        };
        line(&plan.name, top, 0.0);
        if let Some(role) = &plan.role {
            line(role, plan.role_top, 0.12);
        }
        if let (Some(rule), Some(accent)) = (plan.rule, &o.layout.accent) {
            let grow = if sliding { ease_out(t / 0.5) as f32 } else { 1.0 };
            fill(canvas, Rect::new(rule.left, rule.bottom - rule.height() * grow, rule.right, rule.bottom), accent, 1.0);
        }
    });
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

// How many decimals a number is written with (99.95 → 2, 1.25 → 2, 0.005 → 3, 100 → 0), at most 4.
fn decimals_of(value: f64) -> i32 {
    if !value.is_finite() {
        return 0;
    }
    let text = format!("{value}");
    text.split_once('.').map_or(0, |(_, fraction)| fraction.len().min(4) as i32)
}

// The counter's text at a value (prefix, the number with its decimals, suffix).
fn counter_text(value: f64, decimals: i32, count: &CounterOptions) -> String {
    format!("{}{}{}", count.prefix.as_deref().unwrap_or(""), grouped(value, decimals), count.suffix.as_deref().unwrap_or(""))
}

// How many decimals the counter shows: as asked, or as many as `from` or `to` has (at most 4).
fn counter_decimals(count: &CounterOptions) -> i32 {
    count.decimals.map_or_else(|| decimals_of(count.from.unwrap_or(0.0)).max(decimals_of(count.to)), |d| d.min(10) as i32)
}

/// The text a counter lands on: "99.95%", "$1.25", "1,234,567".
pub fn counter_final(count: &CounterOptions) -> String {
    counter_text(count.to, counter_decimals(count), count)
}

// The counter, worked out once: the number's look (sized so its widest value fits), the label, where they sit.
struct CounterPlan {
    number: Type,
    decimals: i32,
    label: Option<Paragraph>,
    align: String,
    margin: f32,
    top: f32,
    number_height: f32,
}

fn plan_counter(o: &Template, count: &CounterOptions) -> CounterPlan {
    let unit = unit_of(o);
    let (width, height) = (o.width as f32, o.height as f32);
    let fonts = &o.brand.fonts;
    let align = o.layout.align.clone().unwrap_or_else(|| own_side(&o.text).to_string());
    let margin = unit * 8.0;
    let from = count.from.unwrap_or(0.0);
    let decimals = counter_decimals(count);
    let number = Type { tabular: true, letter_spacing: -unit * 0.3, line_height: 1.0, ..Type::new(&fonts.heading, o.layout.size.map_or(unit * 13.0, |s| s as f32), 600, &o.text_color) }.over_footage(o.transparent);
    // The widest text it shows (the start or the end) must fit the frame.
    let widest = [from, count.to].map(|v| counter_text(v, decimals, count)).into_iter().max_by_key(|text| text.chars().count()).unwrap_or_default();
    let (laid, size) = fit_text(&widest, &number, width - 2.0 * margin, &align, 1, height * 0.6, unit * 2.0);
    let number = number.sized(size);
    let number_height = laid.height();
    let label_type = Type { line_height: 1.3, ..Type::new(&fonts.body, unit * 2.4, 400, &o.text_color) }.over_footage(o.transparent);
    let label = (!o.text.trim().is_empty()).then(|| fit_text(&o.text, &label_type, width - 2.0 * margin, &align, 2, height * 0.25, unit).0);
    let block = number_height + label.as_ref().map_or(0.0, |l| unit * 1.2 + l.height());
    let top = match o.layout.position.as_deref() {
        Some("top") => height * 0.12,
        Some("bottom") => height * if is_portrait(o) { 0.78 } else { 0.88 } - block,
        _ => (height - block) / 2.0,
    };
    CounterPlan { number, decimals, label, align, margin, top, number_height }
}

// Counter: a number that counts up (great for stats), with a label underneath. The digits are all the same width,
// so the number does not wobble as it counts, and it lands exactly on the final value.
fn draw_counter(canvas: &Canvas, t: f64, o: &Template, count: &CounterOptions, plan: &CounterPlan) {
    let unit = unit_of(o);
    background(canvas, o);
    let from = count.from.unwrap_or(0.0);
    let run = (o.duration * 0.7).max(0.5);
    let still = o.layout.animation.as_deref() == Some("none");
    let value = if t >= run || still { count.to } else { from + (count.to - from) * (1.0 - (1.0 - clamp01(t / run)).powi(3)) };
    let width = o.width as f32 - 2.0 * plan.margin;
    let number = lay_out(&counter_text(value, plan.decimals, count), &plan.number, width, &plan.align);
    number.paint(canvas, (plan.margin, plan.top));
    if let Some(label) = &plan.label {
        let p = if still { 1.0 } else { ease_out((t - 0.2) / 0.6) as f32 };
        let y = plan.top + plan.number_height + unit * 1.2 + unit * 0.6 * (1.0 - p);
        let bounds = Rect::from_xywh(plan.margin, y, width, label.height()).with_outset((unit, unit));
        faded(canvas, bounds, 0.78 * p, |canvas| label.paint(canvas, (plan.margin, y)));
    }
}

/// An animated title card (big text and an optional subtitle), with layout and motion options (align, position,
/// size, animation, max lines, colors). A picture (.png/.jpg) shows the moment when everything is on screen.
pub fn title_with(output: &str, options: &TemplateOptions, layout: &TemplateLayout) -> Result<Drawn> {
    title_to(Out::File(output), options, layout)
}

/// The title's frames, one by one (a film composes them).
pub fn title_frames(options: &TemplateOptions, layout: &TemplateLayout, each: EachFrame) -> Result<Drawn> {
    title_to(Out::Frames(each), options, layout)
}

fn title_to(output: Out, options: &TemplateOptions, layout: &TemplateLayout) -> Result<Drawn> {
    layout.check(TITLE_ANIMATIONS)?;
    let o = template_defaults(options, layout);
    let mut warnings = Vec::new();
    let plan = plan_title(&o, &mut warnings);
    let mut drawn = draw_template(output, &o, plan.still, |canvas, t| draw_title(canvas, t, &o, &plan))?;
    drawn.warnings.extend(warnings);
    Ok(drawn)
}

/// A see-through name and role bar for the lower part of the frame, with layout and motion options (align,
/// position, size, animation, colors).
pub fn lower_third_with(output: &str, options: &TemplateOptions, layout: &TemplateLayout) -> Result<Drawn> {
    if has_extension(output, &["jpg", "jpeg"]) {
        bail!("A lower third is see-through, and a .jpg cannot be: use .png (a picture) or .mov / .webm (video).");
    }
    lower_third_to(Out::File(output), options, layout)
}

/// The lower third's frames, one by one (a film composes them).
pub fn lower_third_frames(options: &TemplateOptions, layout: &TemplateLayout, each: EachFrame) -> Result<Drawn> {
    lower_third_to(Out::Frames(each), options, layout)
}

fn lower_third_to(output: Out, options: &TemplateOptions, layout: &TemplateLayout) -> Result<Drawn> {
    layout.check(LOWER_THIRD_ANIMATIONS)?;
    let mut o = template_defaults(options, layout);
    o.transparent = true;
    let plan = plan_lower_third(&o);
    draw_template(output, &o, 1.6f64.min(o.duration / 2.0), |canvas, t| draw_lower_third(canvas, t, &o, &plan))
}

/// The counter's own options: counts from `from` (default 0) to `to`, with an optional prefix and suffix.
/// decimals: how many decimals to show (default: as many as `from` or `to` has, at most 4).
#[derive(Debug, Clone, Default)]
pub struct CounterOptions {
    pub from: Option<f64>,
    pub to: f64,
    pub prefix: Option<String>,
    pub suffix: Option<String>,
    pub decimals: Option<u32>,
}

/// An animated number counting up, with a label (options.text) and layout options (align, position, size, colors).
pub fn counter_with(output: &str, options: &TemplateOptions, count: &CounterOptions, layout: &TemplateLayout) -> Result<Drawn> {
    layout.check(&["none"])?;
    if !count.to.is_finite() || !count.from.unwrap_or(0.0).is_finite() {
        bail!("--to and --from must be numbers.");
    }
    let o = template_defaults(options, layout);
    let plan = plan_counter(&o, count);
    draw_template(Out::File(output), &o, o.duration * 0.8, |canvas, t| draw_counter(canvas, t, &o, count, &plan))
}

// ---------- Canvas: the agent's own drawing code ----------
// A JavaScript module (.mjs) whose default export draws one frame with the Canvas 2D API:
//   export default function draw(ctx, t, info) { ctx.fillStyle = "#123"; ctx.fillRect(0, 0, info.width, info.height); ... }
// info: width, height, fps, duration, frame, data (--data), brand, audio ({ bpm, beats, levels }) and level (loudness now, 0..1),
// plus helpers: text(ctx, text, x, y, style) and measure(ctx, text, style) (style like picture text), image(path) (a picture to drawImage),
// ease(x) (0..1, gentle stop) and clamp(x). draw may be async.
// It runs in QuickJS (no Node), with this Canvas 2D drawn by Skia in Rust.

/// Options for `canvas`: size, length, data (info.data), a sound (info.audio: beats and levels), the moment for a
/// still picture (time), the brand (info.brand), and how many seconds one frame may take before the drawing
/// counts as stuck (timeout, default PAGE_TIMEOUT).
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
    pub timeout: Option<f64>,
}

// The browser classes for draw modules (CanvasRenderingContext2D, Path2D, ImageData ...) and the
// `@napi-rs/canvas` module (createCanvas, loadImage, GlobalFonts ...), written in JavaScript over the native
// functions in `__joedit` (Rust, below). Plus the bits of Node a module may use: node:fs, node:path, node:url and URL.
// Contexts keep their properties, so reading one gives back what was set.
const CANVAS_JS: &str = r##"(() => {
  // The same drawing gives the same frames every time, so a film can draw a part of it again (mulberry32).
  let seed = 20260101;
  Math.random = () => {
    seed = (seed + 0x6d2b79f5) | 0;
    let x = Math.imul(seed ^ (seed >>> 15), 1 | seed);
    x = (x + Math.imul(x ^ (x >>> 7), 61 | x)) ^ x;
    return ((x ^ (x >>> 14)) >>> 0) / 4294967296;
  };
  const N = globalThis.__joedit;
  delete globalThis.__joedit;
  // Paths, gradients, patterns and offscreen canvases live in Rust; they are freed when the script drops them.
  const freed = new FinalizationRegistry((id) => N.free(id));
  const keep = (object, id) => { freed.register(object, id); return id; };
  const canvasFreed = new FinalizationRegistry((id) => N.freeCanvas(id));
  const num = (list) => Array.prototype.map.call(list, Number);
  const matrix = (m = {}) => [m.a ?? m.m11 ?? 1, m.b ?? m.m12 ?? 0, m.c ?? m.m21 ?? 0, m.d ?? m.m22 ?? 1, m.e ?? m.m41 ?? 0, m.f ?? m.m42 ?? 0].map(Number);
  // Bytes from Rust as a Uint8Array (Node's Buffer is one too).
  const bytesOf = (buffer) => new Uint8Array(buffer);
  const bufferOf = (view) => (view instanceof ArrayBuffer ? view : view.buffer.slice(view.byteOffset, view.byteOffset + view.byteLength));

  // ---------- Node built-ins: URL, node:url, node:path, node:fs ----------

  // URL as the url crate reads it (the WHATWG standard, as in Node): new URL("./logo.png", import.meta.url).
  class URL {
    constructor(url, base) {
      [this.href, this.protocol, this.pathname] = N.nodeUrl("parse", base === undefined ? [String(url)] : [String(url), String(base)]);
    }
    toString() { return this.href; }
    toJSON() { return this.href; }
  }

  const path = {
    sep: N.sep,
    delimiter: N.windows ? ";" : ":",
    join: (...parts) => N.nodePath("join", parts.map(String)),
    resolve: (...parts) => N.nodePath("resolve", parts.map(String)),
    normalize: (p) => N.nodePath("normalize", [String(p)]),
    dirname: (p) => N.nodePath("dirname", [String(p)]),
    basename: (p, ext) => {
      const base = N.nodePath("basename", [String(p)]);
      return ext && base.endsWith(ext) && base !== ext ? base.slice(0, -ext.length) : base;
    },
    extname: (p) => N.nodePath("extname", [String(p)]),
    isAbsolute: (p) => N.nodePath("isAbsolute", [String(p)]) === "true",
    relative: (from, to) => N.nodePath("relative", [String(from), String(to)]),
  };

  const fileURLToPath = (url) => N.nodeUrl("fileURLToPath", [String(url)])[0];
  const pathToFileURL = (file) => new URL(N.nodeUrl("pathToFileURL", [path.resolve(String(file))])[0]);
  const toPath = (file) => (file instanceof URL ? fileURLToPath(file) : /^file:/i.test(String(file)) ? fileURLToPath(String(file)) : String(file));

  const fs = {
    readFileSync(file, options) {
      const name = toPath(file);
      const encoding = typeof options === "string" ? options : options?.encoding;
      if (encoding) return N.readText(name);
      const bytes = bytesOf(N.readFile(name));
      bytes.toString = () => N.readText(name); // like a Buffer: JSON.parse(readFileSync(file)) works
      return bytes;
    },
    existsSync: (file) => N.exists(toPath(file)),
    readdirSync: (folder) => N.readdir(toPath(folder)),
    writeFileSync(file, data) {
      if (typeof data === "string") N.writeText(toPath(file), data);
      else N.writeBytes(toPath(file), bufferOf(data));
    },
    mkdirSync: (folder) => N.mkdir(toPath(folder)),
  };
  const promises = {
    readFile: async (file, options) => fs.readFileSync(file, options),
    writeFile: async (file, data) => fs.writeFileSync(file, data),
    readdir: async (folder) => fs.readdirSync(folder),
    mkdir: async (folder) => fs.mkdirSync(folder),
  };
  fs.promises = promises;

  // ---------- Pictures ----------

  // A picture: from info.image(path), loadImage(src), or new Image() with src.
  class Image {
    constructor() {
      this._id = undefined;
      this.width = this.height = this.naturalWidth = this.naturalHeight = 0;
      this.complete = false;
      this.onload = this.onerror = null;
      this._src = "";
    }
    _take([id, width, height]) {
      this._id = id;
      this.width = this.naturalWidth = width;
      this.height = this.naturalHeight = height;
      this.complete = true;
      return this;
    }
    get src() { return this._src; }
    set src(value) {
      this._src = value;
      try { this._take(loadSource(value)); }
      catch (error) { Promise.resolve().then(() => this.onerror?.(error)); return; }
      Promise.resolve().then(() => this.onload?.());
    }
    decode() { return this.complete ? Promise.resolve() : Promise.reject(new Error("The picture has not loaded.")); }
  }
  const imageOf = (loaded) => new Image()._take(loaded);
  // A picture's [id, width, height] from what loadImage takes: a path, a file: URL, a data: URL or bytes.
  const loadSource = (src) => {
    if (src instanceof Image) return [src._id, src.width, src.height];
    if (src instanceof ArrayBuffer || ArrayBuffer.isView(src)) return N.imageBytes(bufferOf(src));
    const text = src instanceof URL ? src.href : String(src);
    return N.imageFile(/^file:/i.test(text) ? fileURLToPath(text) : text);
  };
  const loadImage = async (src) => imageOf(loadSource(src));

  class CanvasGradient {
    constructor(id) { this._id = keep(this, id); }
    addColorStop(offset, color) { N.addColorStop(this._id, Number(offset), String(color)); }
  }
  class CanvasPattern {
    constructor(id) { this._id = keep(this, id); }
    setTransform(m) { N.patternTransform(this._id, ...matrix(m)); }
  }
  class ImageData {
    constructor(a, b, c) {
      if (typeof a === "number") { this.width = a; this.height = b; this.data = new Uint8ClampedArray(a * b * 4); }
      else { this.data = a; this.width = b; this.height = c ?? a.length / 4 / b; }
      this.colorSpace = "srgb";
    }
  }
  class DOMMatrix {
    constructor([a, b, c, d, e, f] = [1, 0, 0, 1, 0, 0]) { Object.assign(this, { a, b, c, d, e, f, m11: a, m12: b, m21: c, m22: d, m41: e, m42: f, is2D: true }); }
  }
  class DOMPoint {
    constructor(x = 0, y = 0, z = 0, w = 1) { Object.assign(this, { x, y, z, w }); }
  }
  // [x, y] of each corner (top-left, top-right, bottom-right, bottom-left) from roundRect's radii (CSS order).
  const corners = (r) => {
    const list = (Array.isArray(r) ? r : [r ?? 0]).map((v) => (typeof v === "object" ? [Number(v.x ?? 0), Number(v.y ?? 0)] : [Number(v), Number(v)]));
    if (list.length < 1 || list.length > 4) throw new RangeError("roundRect takes 1 to 4 radii.");
    const [a, b = a, c = a, d = b] = list;
    return [...a, ...b, ...c, ...d];
  };
  // What drawImage and createPattern take: a picture (its id) or a canvas (-1 - its id).
  const sourceId = (image) => {
    if (image instanceof Image && image.complete) return image._id;
    if (image instanceof Canvas) return -1 - image._id;
    if (image instanceof CanvasRenderingContext2D) return -1 - image._c;
    throw new TypeError("drawImage needs a picture (await info.image(\"file.png\") or loadImage) or a canvas.");
  };

  // ---------- Paths ----------

  // Path commands, for a context's own path and for Path2D (each has its _op).
  const pathMethods = {
    moveTo(...a) { this._op("moveTo", ...num(a)); },
    lineTo(...a) { this._op("lineTo", ...num(a)); },
    quadraticCurveTo(...a) { this._op("quadraticCurveTo", ...num(a)); },
    bezierCurveTo(...a) { this._op("bezierCurveTo", ...num(a)); },
    arcTo(...a) { this._op("arcTo", ...num(a)); },
    arc(x, y, r, start, end, ccw) { this._op("arc", ...num([x, y, r, start, end]), ccw ? 1 : 0); },
    ellipse(x, y, rx, ry, rotation, start, end, ccw) { this._op("ellipse", ...num([x, y, rx, ry, rotation, start, end]), ccw ? 1 : 0); },
    rect(...a) { this._op("rect", ...num(a)); },
    roundRect(x, y, w, h, r) { this._op("roundRect", ...num([x, y, w, h]), ...corners(r)); },
    closePath() { this._op("closePath"); },
  };

  class Path2D {
    constructor(from) { this._path = keep(this, from instanceof Path2D ? N.copyPath(from._path) : N.newPath(from === undefined ? "" : String(from))); }
    _op(op, ...a) { N.pathOp(this._path, op, ...a); }
    addPath(path, m) { N.addPath(this._path, path._path, ...matrix(m)); }
  }
  Object.assign(Path2D.prototype, pathMethods);

  // ---------- Canvases ----------

  // A canvas: the one the drawing makes (number 0), or one made with createCanvas / new Canvas.
  const side = (v) => Math.max(0, Math.floor(Number(v)) || 0);
  class Canvas {
    constructor(width = 300, height = 150, id) {
      this._width = side(width);
      this._height = side(height);
      if (id === undefined) {
        this._id = N.newCanvas(this._width, this._height);
        canvasFreed.register(this, this._id);
      } else this._id = id;
      this._context = null;
    }
    get width() { return this._width; }
    set width(value) { this._resize(value, this._height); }
    get height() { return this._height; }
    set height(value) { this._resize(this._width, value); }
    // A new size clears the canvas and its context's state (the drawing's own canvas keeps its size).
    _resize(width, height) {
      if (this._id === 0) return;
      this._width = side(width);
      this._height = side(height);
      N.resizeCanvas(this._id, this._width, this._height);
      this._context?._reset();
    }
    getContext(type) { return type === "2d" ? (this._context ??= new CanvasRenderingContext2D(this)) : null; }
    toBuffer(mime = "image/png", quality) { return bytesOf(N.encode(this._id, String(mime), Number(quality ?? -1))); }
    encode(format = "png", quality) { return Promise.resolve(this.toBuffer(`image/${format}`, quality)); }
    toDataURL(mime = "image/png", quality) { return N.dataUrl(this._id, String(mime), Number(quality ?? -1)); }
  }
  const createCanvas = (width, height) => new Canvas(width, height);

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
    constructor(canvas) {
      this.canvas = canvas;
      this._c = canvas._id;
      this._reset();
    }
    _op(op, ...a) { N.path(this._c, op, ...a); }
    _reset() { this._state = { ...DEFAULTS }; this._saved = []; }
    save() { this._saved.push({ ...this._state }); N.save(this._c); }
    restore() { if (this._saved.length) { this._state = this._saved.pop(); N.restore(this._c); } }
    reset() { this._reset(); N.reset(this._c); }
    isContextLost() { return false; }
    getContextAttributes() { return { alpha: true, colorSpace: "srgb", desynchronized: false, willReadFrequently: false }; }

    translate(...a) { N.transform(this._c, "translate", ...num(a)); }
    scale(...a) { N.transform(this._c, "scale", ...num(a)); }
    rotate(...a) { N.transform(this._c, "rotate", ...num(a)); }
    transform(...a) { N.transform(this._c, "transform", ...num(a)); }
    setTransform(...a) { N.transform(this._c, "setTransform", ...(a.length === 0 ? [1, 0, 0, 1, 0, 0] : typeof a[0] === "object" ? matrix(a[0]) : num(a))); }
    resetTransform() { N.transform(this._c, "setTransform", 1, 0, 0, 1, 0, 0); }
    getTransform() { return new DOMMatrix(N.getTransform(this._c)); }

    beginPath() { this._op("beginPath"); }
    fill(a, b) { const [path, rule] = a instanceof Path2D ? [a._path, b] : [0, a]; N.fill(this._c, path, String(rule ?? "nonzero")); }
    stroke(path) { N.stroke(this._c, path instanceof Path2D ? path._path : 0); }
    clip(a, b) { const [path, rule] = a instanceof Path2D ? [a._path, b] : [0, a]; N.clip(this._c, path, String(rule ?? "nonzero")); }
    isPointInPath(...a) { const path = a[0] instanceof Path2D ? a.shift()._path : 0; return N.isPointInPath(this._c, path, Number(a[0]), Number(a[1]), String(a[2] ?? "nonzero")); }
    isPointInStroke(...a) { const path = a[0] instanceof Path2D ? a.shift()._path : 0; return N.isPointInStroke(this._c, path, Number(a[0]), Number(a[1])); }

    fillRect(...a) { N.rect(this._c, "fillRect", ...num(a)); }
    strokeRect(...a) { N.rect(this._c, "strokeRect", ...num(a)); }
    clearRect(...a) { N.rect(this._c, "clearRect", ...num(a)); }

    fillText(text, x, y, maxWidth) { N.text(this._c, false, String(text), Number(x), Number(y), maxWidth === undefined ? Infinity : Number(maxWidth)); }
    strokeText(text, x, y, maxWidth) { N.text(this._c, true, String(text), Number(x), Number(y), maxWidth === undefined ? Infinity : Number(maxWidth)); }
    measureText(text) {
      const m = N.measureText(this._c, String(text));
      return { width: m[0], actualBoundingBoxLeft: m[1], actualBoundingBoxRight: m[2], actualBoundingBoxAscent: m[3], actualBoundingBoxDescent: m[4],
        fontBoundingBoxAscent: m[5], fontBoundingBoxDescent: m[6], emHeightAscent: m[7], emHeightDescent: m[8],
        alphabeticBaseline: m[9], hangingBaseline: m[10], ideographicBaseline: m[11] };
    }

    setLineDash(list) { const dash = Array.from(list, Number); if (N.setLineDash(this._c, dash)) this._state.lineDash = dash; }
    getLineDash() { const d = this._state.lineDash; return d.length % 2 ? [...d, ...d] : [...d]; }

    createLinearGradient(...a) { return new CanvasGradient(N.gradient("linear", ...num(a))); }
    createRadialGradient(...a) { return new CanvasGradient(N.gradient("radial", ...num(a))); }
    createConicGradient(...a) { return new CanvasGradient(N.gradient("conic", ...num(a))); }
    createPattern(image, repetition) {
      const id = N.pattern(sourceId(image), repetition == null || repetition === "" ? "repeat" : String(repetition));
      return id === null || id === undefined ? null : new CanvasPattern(id);
    }

    drawImage(image, ...a) { N.drawImage(this._c, sourceId(image), ...num(a)); }
    createImageData(a, b) { return a instanceof ImageData ? new ImageData(a.width, a.height) : new ImageData(Math.abs(Number(a)), Math.abs(Number(b))); }
    getImageData(x, y, w, h) { return new ImageData(new Uint8ClampedArray(N.getImageData(this._c, ...num([x, y, w, h]))), Math.abs(Number(w)), Math.abs(Number(h))); }
    putImageData(image, dx, dy, ...dirty) { const d = image.data; N.putImageData(this._c, d.buffer, d.byteOffset, image.width, image.height, ...num([dx, dy, ...dirty])); }
  }
  Object.assign(CanvasRenderingContext2D.prototype, pathMethods);

  // Properties: the value is checked (and drawn with) in Rust; a value Rust does not take is ignored, as in a browser.
  const proto = CanvasRenderingContext2D.prototype;
  const property = (name, set) => Object.defineProperty(proto, name, {
    get() { return this._state[name]; },
    set(value) { const taken = set(this, value); if (taken !== undefined) this._state[name] = taken; },
    configurable: true,
  });
  for (const name of NUMBERS) property(name, (ctx, v) => (N.setNumber(ctx._c, name, Number(v)) ? Number(v) : undefined));
  for (const name of TEXTS) property(name, (ctx, v) => (N.setText(ctx._c, name, String(v)) ? String(v) : undefined));
  property("imageSmoothingEnabled", (ctx, v) => (N.setNumber(ctx._c, "imageSmoothingEnabled", v ? 1 : 0), Boolean(v)));
  for (const [name, stroke] of [["fillStyle", false], ["strokeStyle", true]]) {
    property(name, (ctx, v) => {
      if (v instanceof CanvasGradient || v instanceof CanvasPattern) return N.setInk(ctx._c, stroke, v._id) ? v : undefined;
      return N.setColor(ctx._c, stroke, String(v)) ? String(v) : undefined;
    });
  }

  // Fonts from files, like @napi-rs/canvas: GlobalFonts.registerFromPath("Brand.ttf", "Brand").
  const families = new Set();
  const GlobalFonts = {
    registerFromPath(file, alias) {
      try { families.add(N.registerFont(bufferOf(fs.readFileSync(file)), alias === undefined ? "" : String(alias))); return true; } catch { return false; }
    },
    register(bytes, alias) {
      try { const family = N.registerFont(bufferOf(bytes), alias === undefined ? "" : String(alias)); families.add(family); return { family }; } catch { return null; }
    },
    loadFontsFromDir(folder) {
      let count = 0;
      for (const name of fs.readdirSync(folder)) if (/\.(ttf|otf|ttc|woff2?)$/i.test(name) && GlobalFonts.registerFromPath(path.join(toPath(folder), name))) count++;
      return count;
    },
    has: (name) => N.hasFont(String(name)),
    get families() { return [...families].map((family) => ({ family, styles: [] })); },
    setAlias() { return true; },
  };

  // console prints to stderr (stdout is joEdit's answer). Timers run right away: time here is the frame's t.
  const show = (v) => { if (typeof v === "string") return v; try { return JSON.stringify(v) ?? String(v); } catch { return String(v); } };
  const print = (...a) => N.log(a.map(show).join(" "));
  globalThis.console = { log: print, info: print, warn: print, error: print, debug: print };
  globalThis.setTimeout = (fn, ms, ...args) => { Promise.resolve().then(() => fn(...args)); return 0; };
  globalThis.clearTimeout = () => {};
  const classes = { CanvasRenderingContext2D, CanvasGradient, CanvasPattern, ImageData, Image, Path2D, DOMMatrix, DOMPoint, URL };
  Object.assign(globalThis, classes);

  // What `import ... from "@napi-rs/canvas"` (or "canvas") and the Node built-ins give a module.
  const canvasModule = { ...classes, Canvas, SKRSContext2D: CanvasRenderingContext2D, createCanvas, loadImage, GlobalFonts };
  globalThis.__joeditModules = {
    canvas: canvasModule,
    "node:fs": fs,
    "node:fs/promises": promises,
    "node:path": path,
    "node:url": { URL, fileURLToPath, pathToFileURL },
  };

  // The frame caller: info plus its helpers, and a fresh context state for every frame.
  globalThis.__joeditSetup = (json, width, height, draw) => {
    const info = JSON.parse(json);
    const clamp = (x) => Math.min(1, Math.max(0, x));
    const canvas = new Canvas(width, height, 0);
    const ctx = canvas.getContext("2d");
    // Brand names work in text styles, as in the templates: font "heading"/"body", colors "primary", "accent",
    // "text", "background".
    const branded = (style) => {
      const out = { ...(style ?? {}) };
      const brand = info.brand ?? {};
      if (out.font === "heading" || out.font === "body") out.font = brand.fonts?.[out.font] ?? out.font;
      for (const key of ["color", "stroke", "box", "shadowColor"]) {
        if (typeof out[key] === "string" && brand.colors?.[out[key]]) out[key] = brand.colors[out[key]];
      }
      return JSON.stringify(out);
    };
    Object.assign(info, {
      text: (_ctx, text, x, y, style) => { const [w, h] = N.textBlock((_ctx ?? ctx)._c, String(text), Number(x), Number(y), branded(style)); return { width: w, height: h }; },
      measure: (_ctx, text, style) => JSON.parse(N.measureBlock(String(text), branded(style))),
      ease: (x) => 1 - Math.pow(1 - clamp(x), 4),
      clamp,
      image: async (file) => imageOf(N.image(String(file))),
    });
    return (t, frame, level) => { ctx._reset(); return draw(ctx, t, { ...info, frame, level }); };
  };
  // Runs after the jobs waiting now (finalizers, promises nobody awaited).
  globalThis.__joeditFlush = () => Promise.resolve();
})();"##;

// An anyhow error as a JavaScript exception (its stack points at the script's line).
fn thrown(js: &Ctx<'_>, error: anyhow::Error) -> rquickjs::Error {
    rquickjs::Exception::throw_message(js, &error.to_string())
}

// Bytes for JavaScript, as an ArrayBuffer.
struct Bytes(Vec<u8>);

impl<'js> rquickjs::IntoJs<'js> for Bytes {
    fn into_js(self, ctx: &Ctx<'js>) -> rquickjs::Result<JsValue<'js>> {
        ArrayBuffer::new(ctx.clone(), self.0).map(ArrayBuffer::into_value)
    }
}

// The bytes of an ArrayBuffer from JavaScript.
fn bytes_of(buffer: &ArrayBuffer<'_>) -> Vec<u8> {
    // SAFETY: the bytes are copied at once, before any JavaScript runs again.
    unsafe { buffer.as_bytes() }.map(<[u8]>::to_vec).unwrap_or_default()
}

// The canvases of a drawing: number 0 becomes the picture or video; a module can make more (createCanvas) and draw
// them on each other. They share paths, gradients, patterns and pictures.
struct Canvases {
    list: Vec<Option<Canvas2D>>,
    library: Rc<RefCell<Library>>,
}

impl Canvases {
    fn main(&mut self) -> &mut Canvas2D {
        self.list[0].as_mut().expect("the drawing's canvas")
    }

    fn get(&mut self, id: u32) -> Result<&mut Canvas2D> {
        self.list.get_mut(id as usize).and_then(Option::as_mut).context("That canvas is gone.")
    }

    // A new canvas (0 x 0 is made 1 x 1: Skia has no empty canvases). Returns its number.
    fn add(&mut self, width: u32, height: u32) -> Result<u32> {
        let canvas = Canvas2D::sharing(width.max(1), height.max(1), self.library.clone())?;
        self.list.push(Some(canvas));
        Ok(self.list.len() as u32 - 1)
    }

    // What drawImage and createPattern draw: a loaded picture (id 0 and up) or a canvas (-1 - its number).
    fn source(&mut self, id: i32) -> Result<Image> {
        if id >= 0 {
            return self.library.borrow().images.get(id as usize).cloned().context("That picture is gone.");
        }
        Ok(self.get((-1 - id) as u32)?.snapshot())
    }

    // A canvas's pixels as a picture file's bytes: mime "image/png", "image/jpeg", "image/webp" ...
    // quality: 0..1 (or 0..100); below 0 for the default.
    fn encode(&mut self, id: u32, mime: &str, quality: f64) -> Result<Vec<u8>> {
        let kind = mime.trim_start_matches("image/").replace("jpeg", "jpg");
        let quality = if quality < 0.0 { 0 } else if quality <= 1.0 { js_round(quality * 100.0) as u32 } else { quality as u32 };
        let canvas = self.get(id)?;
        with_temp_dir(|folder| {
            let file = file_in(folder, &format!("canvas.{kind}"));
            save_canvas(&mut canvas.surface, &file, quality)?;
            Ok(fs::read(&file)?)
        })
    }
}

// A picture from loadImage's string: a file path, or a data: URL. Web addresses are not loaded (joEdit works offline).
fn image_from_text(library: &mut Library, text: &str) -> Result<Vec<f64>> {
    use base64::Engine;
    if let Some(data) = text.strip_prefix("data:") {
        let (kind, content) = data.split_once(',').context("A data: URL needs a comma before its data.")?;
        let bytes = if kind.ends_with(";base64") {
            base64::engine::general_purpose::STANDARD.decode(content.trim())?
        } else {
            percent_decode_str(content).collect()
        };
        return Ok(library.add_image(skia_image(&picture_from_bytes(&bytes)?)?));
    }
    if text.starts_with("http://") || text.starts_with("https://") {
        bail!("joEdit works offline: download {text} first and load the file.");
    }
    library.load_image(text)
}

// The native side of the canvas classes and Node built-ins: functions on `__joedit`.
// Each body runs in a closure so it can use `?`; bodies like `Ok(canvas.save())` hand back nothing.
#[allow(clippy::unit_arg, clippy::redundant_closure_call)]
fn add_natives<'js>(js: &Ctx<'js>, canvases: &Rc<RefCell<Canvases>>, folder: &Path) -> rquickjs::Result<()> {
    let native = Object::new(js.clone())?;
    // native!("name", |cs, args...| body): a function whose body gets the canvases as `cs` and returns a Result.
    macro_rules! native {
        ($name:literal, |$cs:ident $(, $arg:ident : $ty:ty)*| $body:expr) => {{
            let canvases = canvases.clone();
            #[allow(unused_mut, unused_variables)]
            let function = Function::new(js.clone(), move |js: Ctx<'js>, $($arg: $ty),*| {
                let mut $cs = canvases.borrow_mut();
                let result = (|| -> Result<_> { $body })();
                result.map_err(|error| thrown(&js, error))
            })?;
            native.set($name, function)?;
        }};
    }
    // A canvas's settings and state.
    native!("setNumber", |cs, c: u32, name: String, value: f64| Ok(cs.get(c)?.set_number(&name, value)));
    native!("setText", |cs, c: u32, name: String, value: String| Ok(cs.get(c)?.set_text(&name, &value)));
    native!("setColor", |cs, c: u32, stroke: bool, color: String| Ok(cs.get(c)?.set_color(stroke, &color)));
    native!("setInk", |cs, c: u32, stroke: bool, id: u32| Ok(cs.get(c)?.set_ink(stroke, id)));
    native!("setLineDash", |cs, c: u32, values: Vec<f64>| Ok(cs.get(c)?.set_line_dash(&values)));
    native!("save", |cs, c: u32| Ok(cs.get(c)?.save()));
    native!("restore", |cs, c: u32| Ok(cs.get(c)?.restore()));
    native!("reset", |cs, c: u32| Ok(cs.get(c)?.reset()));
    native!("transform", |cs, c: u32, op: String, a: Rest<f64>| Ok(cs.get(c)?.transform(&op, &a.0)));
    native!("getTransform", |cs, c: u32| Ok(cs.get(c)?.get_transform()));
    // Drawing.
    native!("path", |cs, c: u32, op: String, a: Rest<f64>| cs.get(c)?.path_op(&op, &a.0));
    native!("fill", |cs, c: u32, id: u32, rule: String| Ok(cs.get(c)?.fill(id, &rule)));
    native!("stroke", |cs, c: u32, id: u32| Ok(cs.get(c)?.stroke(id)));
    native!("clip", |cs, c: u32, id: u32, rule: String| Ok(cs.get(c)?.clip(id, &rule)));
    native!("isPointInPath", |cs, c: u32, id: u32, x: f64, y: f64, rule: String| Ok(cs.get(c)?.is_point_in_path(id, x, y, &rule)));
    native!("isPointInStroke", |cs, c: u32, id: u32, x: f64, y: f64| Ok(cs.get(c)?.is_point_in_stroke(id, x, y)));
    native!("rect", |cs, c: u32, op: String, a: Rest<f64>| Ok(cs.get(c)?.rect(&op, &a.0)));
    native!("text", |cs, c: u32, stroke: bool, text: String, x: f64, y: f64, max_width: f64| Ok(cs.get(c)?.fill_text(&text, x, y, max_width, stroke)));
    native!("measureText", |cs, c: u32, text: String| Ok(cs.get(c)?.measure_text(&text)));
    native!("drawImage", |cs, c: u32, source: i32, a: Rest<f64>| {
        let image = cs.source(source)?;
        cs.get(c)?.draw_image(&image, &a.0)
    });
    native!("getImageData", |cs, c: u32, a: Rest<f64>| Ok(Bytes(cs.get(c)?.get_image_data(&a.0)?)));
    native!("putImageData", |cs, c: u32, buffer: ArrayBuffer<'js>, a: Rest<f64>| Ok(cs.get(c)?.put_image_data(&bytes_of(&buffer), &a.0)));
    native!("textBlock", |cs, c: u32, text: String, x: f64, y: f64, style: String| {
        let style: TextStyle = serde_json::from_str(&style).context("Text style")?;
        let size = cs.get(c)?.text_block(&text, x, y, &style)?;
        Ok(vec![size.width, size.height])
    });
    native!("measureBlock", |cs, text: String, style: String| {
        let style: TextStyle = serde_json::from_str(&style).context("Text style")?;
        Ok(json_text(&measure_text(&text, &style)))
    });
    // Canvases.
    native!("newCanvas", |cs, width: u32, height: u32| cs.add(width, height));
    native!("freeCanvas", |cs, c: u32| {
        if c > 0 && (c as usize) < cs.list.len() {
            cs.list[c as usize] = None;
        }
        Ok(())
    });
    native!("resizeCanvas", |cs, c: u32, width: u32, height: u32| {
        let library = cs.library.clone();
        *cs.get(c)? = Canvas2D::sharing(width.max(1), height.max(1), library)?;
        Ok(())
    });
    native!("encode", |cs, c: u32, mime: String, quality: f64| Ok(Bytes(cs.encode(c, &mime, quality)?)));
    native!("dataUrl", |cs, c: u32, mime: String, quality: f64| {
        use base64::Engine;
        let mime = if ["image/png", "image/jpeg", "image/webp"].contains(&mime.as_str()) { mime } else { "image/png".to_string() };
        let bytes = cs.encode(c, &mime, quality)?;
        Ok(format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes)))
    });
    // Paths, gradients and patterns.
    native!("pathOp", |cs, id: u32, op: String, a: Rest<f64>| cs.library.borrow_mut().path_op(id, &op, &a.0));
    native!("newPath", |cs, svg: String| Ok(cs.library.borrow_mut().new_path(&svg)));
    native!("copyPath", |cs, id: u32| Ok(cs.library.borrow_mut().copy_path(id)));
    native!("addPath", |cs, id: u32, other: u32, m: Rest<f64>| Ok(cs.library.borrow_mut().add_path(id, other, &m.0)));
    native!("free", |cs, id: u32| Ok(cs.library.borrow_mut().free(id)));
    native!("gradient", |cs, kind: String, a: Rest<f64>| Ok(cs.library.borrow_mut().gradient(&kind, &a.0)));
    native!("addColorStop", |cs, id: u32, offset: f64, color: String| cs.library.borrow_mut().add_color_stop(id, offset, &color));
    native!("pattern", |cs, source: i32, repetition: String| {
        let image = cs.source(source)?;
        Ok(cs.library.borrow_mut().pattern(image, &repetition))
    });
    native!("patternTransform", |cs, id: u32, m: Rest<f64>| Ok(cs.library.borrow_mut().pattern_transform(id, &m.0)));
    // Pictures: info.image (from the module's folder), loadImage (a path from where joEdit runs, a data: URL, or bytes).
    let module_folder = folder.to_path_buf();
    native!("image", |cs, file: String| cs.library.borrow_mut().load_image(&path_string(module_folder.join(&file))));
    native!("imageFile", |cs, text: String| image_from_text(&mut cs.library.borrow_mut(), &text));
    native!("imageBytes", |cs, buffer: ArrayBuffer<'js>| {
        let image = skia_image(&picture_from_bytes(&bytes_of(&buffer))?)?;
        Ok(cs.library.borrow_mut().add_image(image))
    });
    // Fonts.
    native!("registerFont", |cs, bytes: ArrayBuffer<'js>, family: String| register_font(&bytes_of(&bytes), Some(&family)));
    native!("hasFont", |cs, family: String| Ok(font_installed(&family)));
    // node:fs and node:path.
    native!("readFile", |cs, file: String| Ok(Bytes(fs::read(&file).map_err(|e| anyhow!(sound::file_error(e, "open", &file)))?)));
    native!("readText", |cs, file: String| fs::read_to_string(&file).map_err(|e| anyhow!(sound::file_error(e, "open", &file))));
    native!("exists", |cs, file: String| Ok(Path::new(&file).exists()));
    native!("readdir", |cs, folder: String| {
        let entries = fs::read_dir(&folder).map_err(|e| anyhow!(sound::file_error(e, "scandir", &folder)))?;
        let mut names: Vec<String> = entries.filter_map(std::result::Result::ok).map(|entry| entry.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        Ok(names)
    });
    native!("writeText", |cs, file: String, text: String| fs::write(&file, text).map_err(|e| anyhow!(sound::file_error(e, "open", &file))));
    native!("writeBytes", |cs, file: String, bytes: ArrayBuffer<'js>| fs::write(&file, bytes_of(&bytes)).map_err(|e| anyhow!(sound::file_error(e, "open", &file))));
    native!("mkdir", |cs, folder: String| fs::create_dir_all(&folder).map_err(|e| anyhow!(sound::file_error(e, "mkdir", &folder))));
    native!("nodePath", |cs, action: String, parts: Vec<String>| sound::node_path(&action, &parts).map_err(|e| anyhow!(e)));
    native!("nodeUrl", |cs, action: String, parts: Vec<String>| sound::node_url(&action, &parts).map_err(|e| anyhow!(e)));
    native!("log", |cs, text: String| {
        eprintln!("{text}");
        Ok(())
    });
    native.set("sep", std::path::MAIN_SEPARATOR_STR)?;
    native.set("windows", cfg!(windows))?;
    js.globals().set("__joedit", native)?;
    Ok(())
}

// Draw modules can import, as in Node: their own files ("./bars.mjs", absolute paths, file: URLs),
// "@napi-rs/canvas" (or "canvas": joEdit's own Skia canvas), and node:fs, node:fs/promises, node:path and node:url.
struct ModuleFiles;

const NODE_BUILTINS: &[&str] = &["fs", "fs/promises", "path", "url"];

impl rquickjs::loader::Resolver for ModuleFiles {
    fn resolve<'js>(&mut self, _ctx: &Ctx<'js>, base: &str, name: &str, _attributes: Option<ImportAttributes<'js>>) -> rquickjs::Result<String> {
        if name == "@napi-rs/canvas" || name == "canvas" {
            return Ok("canvas".to_string());
        }
        let builtin = name.strip_prefix("node:").unwrap_or(name);
        if NODE_BUILTINS.contains(&builtin) {
            return Ok(format!("node:{builtin}"));
        }
        let file = if name.starts_with("file:") {
            sound::url_file(name).map_err(|message| rquickjs::Error::new_resolving_message(base, name, message))?
        } else if name.starts_with('.') || Path::new(name).is_absolute() {
            Path::new(base).parent().unwrap_or(Path::new(".")).join(name)
        } else {
            let message = "a draw module can import its own files, @napi-rs/canvas and node:fs, node:path and node:url (other packages are not installed)";
            return Err(rquickjs::Error::new_resolving_message(base, name, message));
        };
        let file = sound::tidy_path(&file);
        if !file.is_file() {
            return Err(rquickjs::Error::new_resolving_message(base, name, "file not found"));
        }
        Ok(path_string(file))
    }
}

impl rquickjs::loader::Loader for ModuleFiles {
    fn load<'js>(&mut self, ctx: &Ctx<'js>, name: &str, _attributes: Option<ImportAttributes<'js>>) -> rquickjs::Result<rquickjs::Module<'js, Declared>> {
        if name == "canvas" || name.starts_with("node:") {
            // A module that hands out the prelude's object: export default m; export const { createCanvas, ... } = m;
            let names: Vec<String> = ctx.eval(format!("Object.keys(globalThis.__joeditModules[{name:?}])"))?;
            let mut source = format!("const m = globalThis.__joeditModules[{name:?}];\nexport default m;\n");
            if !names.is_empty() {
                source.push_str(&format!("export const {{ {} }} = m;\n", names.join(", ")));
            }
            return rquickjs::Module::declare(ctx.clone(), name, source);
        }
        let source = fs::read_to_string(name).map_err(|_| rquickjs::Error::new_loading(name))?;
        let module = rquickjs::Module::declare(ctx.clone(), name, source.trim_start_matches('\u{feff}'))?;
        sound::set_import_meta(&module, name)?;
        Ok(module)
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
    canvas_to(script, Out::File(output), options)
}

/// The drawing's frames, one by one (a film composes them).
pub fn canvas_frames(script: &str, options: &CanvasOptions, each: EachFrame) -> Result<Drawn> {
    canvas_to(script, Out::Frames(each), options)
}

fn canvas_to(script: &str, output: Out, options: &CanvasOptions) -> Result<Drawn> {
    let file = std::path::absolute(require_file(script)?)?;
    let source = fs::read_to_string(&file).with_context(|| format!("Could not read {script}"))?;
    let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let folder = file.parent().map(Path::to_path_buf).unwrap_or_default();
    let audio = options.audio.as_deref().map(|sound| sound_info(sound, options.fps)).transpose()?;
    let size = FrameSize { width: options.width, height: options.height, fps: options.fps, duration: options.duration, transparent: options.transparent, audio: options.audio.clone() };
    // The drawing's canvas is number 0; createCanvas adds more, sharing pictures, paths and gradients.
    let library: Rc<RefCell<Library>> = Rc::default();
    let (main_width, main_height) = frame_dimensions(output, &size);
    let main = Canvas2D::sharing(main_width, main_height, library.clone())?;
    let canvases = Rc::new(RefCell::new(Canvases { list: vec![Some(main)], library }));
    let module_name = path_string(sound::tidy_path(&file));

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
    // A drawing that never finishes (an endless loop) is stopped when its frame runs out of time.
    let limit = options.timeout.filter(|t| *t > 0.0).unwrap_or(PAGE_TIMEOUT);
    let started = Instant::now();
    let deadline = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let watched = deadline.clone();
    runtime.set_interrupt_handler(Some(Box::new(move || started.elapsed().as_millis() as u64 > watched.load(std::sync::atomic::Ordering::Relaxed))));
    let give_time = || deadline.store(started.elapsed().as_millis() as u64 + (limit * 1000.0) as u64, std::sync::atomic::Ordering::Relaxed);
    let out_of_time = || started.elapsed().as_millis() as u64 > deadline.load(std::sync::atomic::Ordering::Relaxed);
    // An error, or (when the time ran out) why the drawing was stopped, with where it was.
    let stopped = |error: anyhow::Error, when: &str| -> anyhow::Error {
        if !out_of_time() {
            return error;
        }
        let place = error.to_string().split_once('(').map(|(_, rest)| format!(" ({rest}")).unwrap_or_default();
        anyhow!("The drawing did not finish within {limit} s {when}: an endless loop? Fix it, or give it longer with --timeout.{place}")
    };
    give_time();
    let context = rquickjs::Context::full(&runtime)?;
    context.with(|js| -> Result<Drawn> {
        add_natives(&js, &canvases, &folder).map_err(|e| script_error(&js, e, "joEdit canvas", "", None))?;
        js.eval::<(), _>(CANVAS_JS).map_err(|e| script_error(&js, e, "joEdit canvas", "", None))?;
        // Load the module (and what it imports), then find its drawing.
        let module = rquickjs::Module::declare(js.clone(), module_name.as_str(), source.trim_start_matches('\u{feff}'))
            .and_then(|module| sound::set_import_meta(&module, &module_name).map(|_| module))
            .and_then(|module| module.eval())
            .and_then(|(module, done)| done.finish::<()>().map(|_| module))
            .map_err(|e| stopped(script_error(&js, e, &name, &source, None), "while loading"))?;
        let exports = module.namespace()?;
        let draw = [exports.get::<_, JsValue>("default")?, exports.get::<_, JsValue>("draw")?]
            .into_iter()
            .find_map(JsValue::into_function)
            .ok_or_else(|| anyhow!("{script} must export its drawing: export default function draw(ctx, t, info) {{ ... }}"))?;
        let setup: Function = js.globals().get("__joeditSetup")?;
        let call: Function = setup.call((json_text(&info), main_width, main_height, draw))?;
        let flush: Function = js.globals().get("__joeditFlush")?;

        paint_frames(
            output,
            &size,
            &|| RefMut::map(canvases.borrow_mut(), Canvases::main),
            &mut |t| {
                let frame = js_round(t * options.fps);
                let level = audio.as_ref().and_then(|a| a.levels.get(frame as usize).copied()).unwrap_or(0.0);
                give_time();
                // draw may be async: run its promise to the end.
                let drawn = call.call::<_, JsValue>((t, frame, level)).and_then(|value| match value.as_promise() {
                    Some(promise) => promise.finish::<JsValue>(),
                    None => Ok(value),
                });
                let drawn = drawn.map_err(|e| match e {
                    rquickjs::Error::WouldBlock => anyhow!("draw never finished: it waits for something that does not happen (at {} s)", round(t)),
                    e => stopped(script_error(&js, e, &name, &source, Some(t)), &format!("at {} s", round(t))),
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

/// Options for `captions_overlay_with`. speaker_colors: a color per speaker.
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

/// How captions are set, on top of their style. Every field is optional (None keeps the style's default).
/// font: a font family (default the brand's heading font). size: in pixels (default about 7% of the frame's height).
/// color: the words; highlight: the word being said (default the brand's accent). background: a box behind the
/// words ("rgba(0,0,0,0.6)"; "none" for no box; minimal has one by default). uppercase: capitals (pop and bold
/// default to it). max_chars: the most characters in one caption; max_lines: the most lines (default 2; captions
/// that need more are set smaller). margin: the space between the captions and the frame's edge, as a part of its
/// height (default 0.12; 0.2 on tall frames, clear of the phone apps' buttons). animation: how each caption comes
/// in: "none" (default), "fade" or "pop".
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CaptionLayout {
    pub font: Option<String>,
    pub size: Option<f64>,
    pub color: Option<String>,
    pub highlight: Option<String>,
    pub background: Option<String>,
    pub uppercase: Option<bool>,
    pub max_chars: Option<usize>,
    pub max_lines: Option<usize>,
    pub margin: Option<f64>,
    pub animation: Option<String>,
}

/// The ways a caption can come in.
pub const CAPTION_ANIMATIONS: &[&str] = &["none", "fade", "pop"];

impl CaptionLayout {
    // Unknown words and impossible numbers are errors that say what is allowed.
    fn check(&self) -> Result<()> {
        if let Some(animation) = &self.animation
            && !CAPTION_ANIMATIONS.contains(&animation.as_str())
        {
            bail!("Unknown caption animation \"{animation}\". Choose: {}", CAPTION_ANIMATIONS.join(", "));
        }
        for color in [&self.color, &self.highlight].into_iter().flatten() {
            parse_color(color)?;
        }
        if let Some(background) = self.background.as_deref().filter(|b| *b != "none") {
            parse_color(background)?;
        }
        if self.size.is_some_and(|s| !(s > 0.0 && s.is_finite())) {
            bail!("The caption size is in pixels, more than 0.");
        }
        if self.margin.is_some_and(|m| !(0.0..0.5).contains(&m)) {
            bail!("The caption margin is a part of the frame's height, from 0 to 0.5 (e.g. 0.12).");
        }
        if self.max_chars == Some(0) || self.max_lines == Some(0) {
            bail!("max chars and max lines must be at least 1.");
        }
        Ok(())
    }
}

/// How many caption groups were drawn.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct CaptionGroups {
    pub groups: usize,
}

// Word colors for different speakers (with speaker_colors on): the first speaker stays white.
const SPEAKER_COLORS: [&str; 6] = ["#FFFFFF", "#7FDBFF", "#FFD166", "#FF8FAB", "#B5F44A", "#C9A7FF"];

/// Words grouped into captions. A caption ends at the end of a sentence, before a pause, at a comma once it is half
/// full, when the next word would pass max_chars, or when it would stay on screen longer than 5 seconds.
pub fn caption_groups(words: &[CaptionWord], max_chars: usize) -> Vec<Vec<CaptionWord>> {
    let words: Vec<&CaptionWord> = words.iter().filter(|w| !w.word.trim().is_empty()).collect();
    // First phrases: a caption ends with a sentence, at a comma once it is half full, at a pause in the speech
    // (0.25 s or more, with or without punctuation) and after 5 seconds.
    let mut phrases: Vec<Vec<&CaptionWord>> = Vec::new();
    let mut phrase: Vec<&CaptionWord> = Vec::new();
    for word in words {
        if let Some(last) = phrase.last() {
            let said = last.word.trim_end();
            let sentence = said.ends_with(['.', '!', '?', '…', '。', '！', '？']);
            let clause = said.ends_with([',', ';', ':', '，', '、']) && caption_chars(&phrase) * 2 >= max_chars;
            let pause = word.start - last.end >= 0.25;
            let long = word.end - phrase[0].start > 5.0;
            if sentence || clause || pause || long {
                phrases.push(std::mem::take(&mut phrase));
            }
        }
        phrase.push(word);
    }
    if !phrase.is_empty() {
        phrases.push(phrase);
    }
    // Then a phrase too long for one caption is cut into as few parts as fit, of about the same length (never a
    // full caption and one word left over).
    let mut groups = Vec::new();
    for phrase in phrases {
        let parts = caption_chars(&phrase).div_ceil(max_chars.max(1)).clamp(1, phrase.len());
        let mut start = 0;
        for part in 1..=parts {
            let end = if part == parts {
                phrase.len()
            } else {
                // The word boundary closest to this part's share of the letters (each part keeps a word).
                let goal = caption_chars(&phrase) * part / parts;
                (start + 1..=phrase.len() - (parts - part)).min_by_key(|&end| caption_chars(&phrase[..end]).abs_diff(goal)).unwrap_or(start + 1)
            };
            groups.push(phrase[start..end].iter().map(|w| (*w).clone()).collect());
            start = end;
        }
    }
    groups
}

// The letters of a caption as they are shown: its words, with a space between them (none between two Chinese or
// Japanese words).
fn caption_chars(words: &[&CaptionWord]) -> usize {
    let texts: Vec<&str> = words.iter().map(|w| w.word.trim()).collect();
    texts.iter().map(|w| w.chars().count()).sum::<usize>() + (1..texts.len()).filter(|&i| !joined_words(texts[i - 1], texts[i])).count()
}

/// True when two words of a caption are written with no space between them: Chinese and Japanese (Hangul keeps
/// its spaces).
pub fn joined_words(before: &str, after: &str) -> bool {
    let cjk = |c: Option<char>| c.is_some_and(|c| stands_alone(c) && !c.is_whitespace() && c != '\u{3000}');
    cjk(before.chars().last()) && cjk(after.chars().next())
}

// Everything about how the captions of one video look.
struct CaptionLook {
    width: f64,
    height: f64,
    style: CaptionStyle,
    position: String,
    speakers: Vec<String>,
    font: String,
    size: f64,
    color: String,
    highlight: String,
    background: Option<String>,
    uppercase: bool,
    max_lines: usize,
    margin: f64,
}

impl CaptionLook {
    fn new(options: &CaptionsOverlayOptions, layout: &CaptionLayout, words: &[CaptionWord]) -> CaptionLook {
        let style = options.style.unwrap_or_default();
        let brand = options.brand.clone().unwrap_or_else(default_brand);
        let (width, height) = (f64::from(options.width), f64::from(options.height));
        let mut speakers: Vec<String> = Vec::new();
        if options.speaker_colors {
            for speaker in words.iter().filter_map(|w| w.speaker.clone()).filter(|s| !s.is_empty()) {
                if !speakers.contains(&speaker) {
                    speakers.push(speaker);
                }
            }
        }
        let base = js_round((height * 0.07).min(width * 0.085));
        let tall = height > width * 1.2;
        let background = match layout.background.as_deref() {
            Some("none") => None,
            Some(color) => Some(color.to_string()),
            None if style == CaptionStyle::Minimal => Some("rgba(0,0,0,0.6)".to_string()),
            None => None,
        };
        CaptionLook {
            width,
            height,
            style,
            position: options.position.clone().unwrap_or_else(|| "bottom".to_string()),
            font: layout.font.clone().unwrap_or_else(|| brand.fonts.heading.clone()),
            size: layout.size.unwrap_or(if style == CaptionStyle::Bold { base * 1.25 } else { base }),
            color: layout.color.clone().unwrap_or_else(|| "#FFFFFF".to_string()),
            highlight: layout.highlight.clone().unwrap_or_else(|| brand.colors.accent.clone()),
            background,
            uppercase: layout.uppercase.unwrap_or(matches!(style, CaptionStyle::Pop | CaptionStyle::Bold)),
            max_lines: layout.max_lines.unwrap_or(2),
            margin: layout.margin.unwrap_or(if tall { 0.2 } else { 0.12 }),
            speakers,
        }
    }

    // A word's color: its speaker's (in the order they first speak in the video), when there is more than one.
    fn word_color(&self, word: &CaptionWord) -> &str {
        match word.speaker.as_deref().filter(|s| !s.is_empty()) {
            Some(speaker) if self.speakers.len() > 1 => SPEAKER_COLORS[self.speakers.iter().position(|s| s == speaker).unwrap_or(0) % SPEAKER_COLORS.len()],
            _ => &self.color,
        }
    }

    // The most characters in one caption: subtitles (minimal) hold two lines of up to 42; the word-by-word styles
    // hold a short phrase (fewer characters on a tall frame).
    fn max_chars(&self, layout: &CaptionLayout) -> usize {
        layout.max_chars.unwrap_or_else(|| {
            let ratio = self.width / self.height;
            if self.style == CaptionStyle::Minimal { js_round((ratio * 24.0).clamp(16.0, 42.0)) as usize * self.max_lines.min(2) } else { js_round((ratio * 18.0).clamp(14.0, 32.0)) as usize }
        })
    }
}

// Draw one caption: the words of a group, with word `active` highlighted (None: none), `entrance` of the way in
// (1: fully in). Styles: karaoke (words light up as they are said), pop (the word being said jumps out on a colored
// tag), bold (big outlined capitals), minimal (plain words on a dark box). The layout is the same for every word of
// the group, so nothing moves while words light up.
fn draw_caption(ctx: &mut Canvas2D, group: &[CaptionWord], active: Option<usize>, o: &CaptionLook, entrance: f64, animation: &str) -> Result<()> {
    use CaptionStyle::*;
    let weight = match o.style {
        Pop | Bold => 900.0,
        Minimal => 500.0,
        Karaoke => 800.0,
    };
    let words: Vec<String> = group.iter().map(|w| if o.uppercase { w.word.trim().to_uppercase() } else { w.word.trim().to_string() }).collect();
    let rtl = right_to_left(&words.join(" "));
    // The space before each word: none between two Chinese or Japanese words (Pop tags keep a little room).
    let tight = if o.style == Pop { 0.3 } else { 0.0 };
    let gaps: Vec<f64> = (0..words.len()).map(|i| if i > 0 && joined_words(&words[i - 1], &words[i]) { tight } else { 1.0 }).collect();
    // Lines that fit in the middle 88% of the frame; a caption that needs more than max_lines lines is set smaller.
    let mut size = o.size;
    let (lines, widths, space, font) = loop {
        let font = TextStyle { size: Some(size), font: Some(o.font.clone()), weight: Some(Weight::Number(weight)), ..Default::default() };
        ctx.set_font_style(&font);
        // Pop words get a little more room between them, for the tag around the word being said.
        let space = ctx.text_width("a a") - ctx.text_width("aa") + if o.style == Pop { size * 0.2 } else { 0.0 };
        let widths: Vec<f64> = words.iter().map(|w| ctx.text_width(w)).collect();
        let mut lines: Vec<Vec<usize>> = vec![Vec::new()];
        let mut line_width = 0.0;
        for (i, width) in widths.iter().enumerate() {
            let gap = gaps[i] * space;
            if !lines.last().expect("a line").is_empty() && line_width + gap + width > o.width * 0.88 {
                lines.push(Vec::new());
                line_width = 0.0;
            }
            let line = lines.last_mut().expect("a line");
            line_width += if line.is_empty() { 0.0 } else { gap } + width;
            line.push(i);
        }
        let widest = widths.iter().copied().fold(0.0, f64::max);
        if (lines.len() <= o.max_lines && widest <= o.width * 0.88) || size < o.size * 0.45 {
            break (lines, widths, space, font);
        }
        size *= 0.9;
    };
    let line_height = size * 1.25;
    let block_height = lines.len() as f64 * line_height;
    let top = match o.position.as_str() {
        "top" => o.height * o.margin.min(0.4),
        "center" => (o.height - block_height) / 2.0,
        _ => o.height * (1.0 - o.margin) - block_height,
    };
    let width_of = |line: &[usize]| line.iter().map(|i| widths[*i]).sum::<f64>() + line.iter().skip(1).map(|i| gaps[*i] * space).sum::<f64>();
    // How the caption comes in: faded, or growing from a little smaller.
    ctx.save();
    if entrance < 1.0 {
        if animation == "fade" {
            ctx.set_number("globalAlpha", entrance);
        } else if animation == "pop" {
            let (cx, cy) = (o.width / 2.0, top + block_height / 2.0);
            let scale = 0.8 + 0.2 * back_out(entrance);
            ctx.translate(cx, cy);
            ctx.scale(scale, scale);
            ctx.translate(-cx, -cy);
            ctx.set_number("globalAlpha", clamp01(entrance * 2.0));
        }
    }
    if let Some(background) = &o.background {
        let box_width = lines.iter().map(|l| width_of(l)).fold(f64::NEG_INFINITY, f64::max) + size * 0.9;
        ctx.set_color(false, background);
        ctx.begin_path();
        ctx.round_rect((o.width - box_width) / 2.0, top - size * 0.2, box_width, block_height + size * 0.4, size * 0.15)?;
        ctx.fill(0, "nonzero");
    }
    ctx.set_text("textBaseline", "middle");
    ctx.set_text("textAlign", "center");
    ctx.set_text("lineJoin", "round");
    for (row, line) in lines.iter().enumerate() {
        let mut x = (o.width - width_of(line)) / 2.0;
        let y = top + row as f64 * line_height + line_height / 2.0;
        // Right-to-left words are placed from the right.
        let order: Vec<usize> = if rtl { line.iter().rev().copied().collect() } else { line.clone() };
        for (n, &i) in order.iter().enumerate() {
            let on = Some(i) == active;
            let said = active.is_some_and(|a| i < a);
            let mut color = o.word_color(&group[i]);
            if (o.style == Karaoke && (on || said)) || (o.style == Bold && on) {
                color = &o.highlight;
            }
            let centre = x + widths[i] / 2.0;
            ctx.save();
            ctx.set_font_style(&font);
            if o.style == Pop && on {
                ctx.translate(centre, y);
                ctx.scale(1.12, 1.12);
                ctx.translate(-centre, -y);
                let tag = widths[i] + size * 0.3;
                ctx.set_color(false, &o.highlight);
                ctx.begin_path();
                ctx.round_rect(centre - tag / 2.0, y - line_height * 0.42, tag, line_height * 0.84, size * 0.18)?;
                ctx.fill(0, "nonzero");
                color = "#111111";
            } else if o.background.is_none() {
                // A soft shadow keeps words readable on any footage (not needed on a box).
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
            // The gap to the next word on screen (the one after it in reading order, or before it right to left).
            let next = order.get(n + 1).map_or(1.0, |&j| gaps[i.max(j)]);
            x += widths[i] + next * space;
        }
    }
    ctx.restore();
    Ok(())
}

// What is on screen from `start` to `end`: a group (None: nothing), its active word, and how far it has come in.
struct CaptionState {
    start: f64,
    end: f64,
    group: Option<usize>,
    active: Option<usize>,
    entrance: u8, // 0, 1, 2: coming in (the first frames of the caption); 3: fully in
}

// Every caption state from start to end of the video, in order.
fn caption_states(groups: &[Vec<CaptionWord>], style: CaptionStyle, duration: f64, fps: f64, animated: bool) -> Vec<CaptionState> {
    let mut states: Vec<CaptionState> = Vec::new();
    let mut time = 0.0f64;
    let frame = 1.0 / fps.max(1.0);
    for (g, group) in groups.iter().enumerate() {
        let (Some(first), Some(last)) = (group.first(), group.last()) else { continue };
        let next_start = groups.get(g + 1).and_then(|next| next.first()).map_or(duration, |w| w.start);
        // A word never stays up long after it was said (a transcript's last word can claim a long silence).
        let last_end = last.end.min(last.start + 1.5);
        let group_end = (last_end + 0.4).min(next_start).min(duration.max(first.start));
        if first.start > time {
            states.push(CaptionState { start: time, end: first.start, group: None, active: None, entrance: 3 });
        }
        let group_start = first.start.max(time);
        for (i, word) in group.iter().enumerate() {
            let start = word.start.max(time);
            let end = if i + 1 < group.len() { group[i + 1].start.max(start) } else { group_end };
            let active = if style == CaptionStyle::Minimal { None } else { Some(i) };
            // The caption's first three frames bring it in.
            let mut from = start;
            if animated {
                for step in 0..3u8 {
                    let step_end = (group_start + f64::from(step + 1) * frame).min(end);
                    if step_end > from {
                        states.push(CaptionState { start: from, end: step_end, group: Some(g), active, entrance: step });
                        from = step_end;
                    }
                }
            }
            if end > from {
                states.push(CaptionState { start: from, end, group: Some(g), active, entrance: 3 });
            }
            time = time.max(end);
        }
    }
    if time < duration || states.is_empty() {
        states.push(CaptionState { start: time, end: duration.max(time), group: None, active: None, entrance: 3 });
    }
    states
}

// Captions worked out once: the groups, the states over time, and the look.
struct Captions {
    groups: Vec<Vec<CaptionWord>>,
    states: Vec<CaptionState>,
    look: CaptionLook,
    animation: String,
}

fn plan_captions(words: &[CaptionWord], options: &CaptionsOverlayOptions, layout: &CaptionLayout) -> Result<Captions> {
    layout.check()?;
    if let Some(position) = &options.position
        && !["bottom", "center", "top"].contains(&position.as_str())
    {
        bail!("Unknown caption position \"{position}\". Choose: bottom, center, top");
    }
    let look = CaptionLook::new(options, layout, words);
    let groups = caption_groups(words, look.max_chars(layout));
    let animation = layout.animation.clone().unwrap_or_else(|| "none".to_string());
    let states = caption_states(&groups, look.style, options.duration, options.fps, animation != "none");
    Ok(Captions { groups, states, look, animation })
}

// Draw one caption state on a clear canvas.
fn draw_caption_state(ctx: &mut Canvas2D, captions: &Captions, state: &CaptionState) -> Result<()> {
    ctx.reset();
    if let Some(group) = state.group {
        let entrance = f64::from(state.entrance + 1) / 4.0;
        draw_caption(ctx, &captions.groups[group], state.active, &captions.look, entrance.min(1.0), &captions.animation)?;
    }
    Ok(())
}

/// A see-through video (.mov) of animated captions for these words, to lay over a video, drawn by Skia, with their
/// own font, size, colors, box, capitals, caption length, lines, margin and animation.
/// Only one picture per caption state is drawn (not one per frame), so long videos are quick.
/// speaker_colors: words that carry a "speaker" (from listen speakers) get a color per speaker.
pub fn captions_overlay_with(words: &[CaptionWord], output: &str, options: &CaptionsOverlayOptions, layout: &CaptionLayout) -> Result<CaptionGroups> {
    let captions = plan_captions(words, options, layout)?;
    let mut ctx = Canvas2D::new(options.width, options.height)?;
    with_temp_dir(|folder| {
        // One picture per distinct caption state.
        let key = |s: &CaptionState| format!("{}_{}_{}", s.group.map_or(-1, |g| g as i64), s.active.map_or(-1, |a| a as i64), s.entrance);
        let mut pictures: HashMap<String, String> = HashMap::new();
        for state in &captions.states {
            let name = key(state);
            if pictures.contains_key(&name) {
                continue;
            }
            draw_caption_state(&mut ctx, &captions, state)?;
            let file = file_in(folder, &format!("{name}.png"));
            save_canvas(&mut ctx.surface, &file, 0)?;
            pictures.insert(name, file);
        }
        // An ffmpeg "concat" list: each picture with how long it stays on screen.
        let states = &captions.states;
        let picture_of = |s: &CaptionState| pictures[&key(s)].clone();
        let mut list: Vec<String> = states.iter().map(|s| format!("{}\nduration {}", concat_line(&picture_of(s)), round_to(s.end - s.start, 3))).collect();
        list.push(concat_line(&picture_of(states.last().expect("a state"))));
        let list_file = file_in(folder, "list.txt");
        fs::write(&list_file, list.join("\n"))?;
        run(
            "ffmpeg",
            &strings!["-hide_banner", "-loglevel", "error", "-y", "-f", "concat", "-safe", "0", "-i", list_file, "-r", options.fps, "-t", options.duration, "-c:v", "png", "-pix_fmt", "rgba", output],
        )?;
        Ok(CaptionGroups { groups: captions.groups.len() })
    })
}

/// Captions drawn for a film as it is composed: a picture only when what is on screen changes.
pub struct CaptionPainter {
    captions: Captions,
    canvas: Canvas2D,
}

/// What the captions show at a moment.
pub enum CaptionPicture<'a> {
    Nothing,
    Same,
    /// RGBA, premultiplied (gpu's Format::SKIA).
    New(&'a [u8]),
}

impl CaptionPainter {
    pub fn new(words: &[CaptionWord], options: &CaptionsOverlayOptions, layout: &CaptionLayout) -> Result<CaptionPainter> {
        Ok(CaptionPainter { captions: plan_captions(words, options, layout)?, canvas: Canvas2D::new(options.width, options.height)? })
    }

    /// Everything on screen between two moments, with times from the first one: equal for equal pictures. Where the
    /// captions are and the colors of their words are in it too: other parts of the video decide those.
    pub fn shown(&self, from: f64, to: f64) -> Value {
        let look = &self.captions.look;
        let words = |g: usize| self.captions.groups[g].iter().map(|w| (&w.word, look.word_color(w))).collect::<Vec<_>>();
        let states = self.captions.states.iter().filter(|s| s.group.is_some() && s.end > from && s.start < to);
        states.map(|s| json!([round_to(s.start - from, 4), round_to(s.end - from, 4), s.group.map(words), look.position, s.active, s.entrance])).collect()
    }

    // The number of the state on screen at a moment.
    fn state_at(&self, time: f64) -> usize {
        self.captions.states.partition_point(|s| s.end <= time + 1e-6).min(self.captions.states.len() - 1)
    }

    /// The captions at `time` seconds. `before`: the moment of the picture you have (None: you have none).
    pub fn at(&mut self, time: f64, before: Option<f64>) -> Result<CaptionPicture<'_>> {
        let now = self.state_at(time);
        if self.captions.states[now].group.is_none() {
            return Ok(CaptionPicture::Nothing);
        }
        if before.is_some_and(|before| self.state_at(before) == now) {
            return Ok(CaptionPicture::Same);
        }
        draw_caption_state(&mut self.canvas, &self.captions, &self.captions.states[now])?;
        Ok(CaptionPicture::New(self.canvas.surface.peek_pixels().and_then(|pixels| pixels.bytes()).context("Could not read the captions.")?))
    }
}

/// One picture of the captions at `time` seconds (to check a caption's look before rendering).
pub fn caption_still(words: &[CaptionWord], output: &str, time: f64, options: &CaptionsOverlayOptions, layout: &CaptionLayout) -> Result<CaptionGroups> {
    let captions = plan_captions(words, options, layout)?;
    let mut ctx = Canvas2D::new(options.width, options.height)?;
    // The moment's state, fully in (a still shows the caption, not its first frame).
    let state = captions.states.iter().find(|s| s.start <= time && time < s.end && s.entrance == 3).or_else(|| captions.states.iter().rev().find(|s| s.start <= time));
    if let Some(state) = state {
        draw_caption_state(&mut ctx, &captions, state)?;
    }
    save_canvas(&mut ctx.surface, output, 0)?;
    Ok(CaptionGroups { groups: captions.groups.len() })
}

// ---------- Commands ----------

// The size, frame rate, see-through and brand flags.
fn size_flags(a: &Args) -> Result<(u32, u32, f64, bool, Brand)> {
    let (width, height, fps) = (optional_number_flag(a, "width", 1920.0)?, optional_number_flag(a, "height", 1080.0)?, optional_number_flag(a, "fps", 30.0)?);
    if !(1.0..=16384.0).contains(&width) || !(1.0..=16384.0).contains(&height) {
        bail!("--width and --height are sizes in pixels, from 1 to 16384.");
    }
    if !(fps > 0.0 && fps <= 240.0) {
        bail!("--fps is frames per second, more than 0 (e.g. 30).");
    }
    Ok((width as u32, height as u32, fps, a.is_true("transparent"), checked_brand(a.flag("brand"))?))
}

/// A brand.json, checked the way compose checks its colors: a color that is not one ("#GGGGGG", "brandred") is an
/// error, and a key joEdit does not know ("colours") is a warning, with the closest known key.
pub fn checked_brand(path: Option<&str>) -> Result<Brand> {
    let brand = load_brand(path)?;
    let Some(path) = path else { return Ok(brand) };
    let colors = &brand.colors;
    for (key, value) in [("background", &colors.background), ("text", &colors.text), ("primary", &colors.primary), ("accent", &colors.accent)] {
        if parse_color(value).is_err() {
            bail!("{path}: colors.{key} \"{value}\" is not a color. Use \"#RRGGBB\", rgb(...) or a CSS name.");
        }
    }
    let raw = read_json(path)?;
    let known: [(&str, &[&str]); 3] = [("colors", &["background", "text", "primary", "accent"]), ("fonts", &["heading", "body"]), ("logo", &[])];
    let sections: Vec<&str> = known.iter().map(|(name, _)| *name).collect();
    for (key, value) in raw.as_object().into_iter().flatten() {
        match known.iter().find(|(name, _)| name == key) {
            None => {
                let hint = closest(key, &sections).map(|k| format!(" Did you mean \"{k}\"?")).unwrap_or_default();
                warn(&format!("{path}: \"{key}\" is not a brand key, so it is not used.{hint} A brand has: {}.", sections.join(", ")));
            }
            Some((section, keys)) if !keys.is_empty() => {
                for inner in value.as_object().into_iter().flat_map(|o| o.keys()) {
                    if !keys.contains(&inner.as_str()) {
                        let hint = closest(inner, keys).map(|k| format!(" Did you mean \"{k}\"?")).unwrap_or_default();
                        warn(&format!("{path}: \"{section}.{inner}\" is not used.{hint} {section} has: {}.", keys.join(", ")));
                    }
                }
            }
            _ => {}
        }
    }
    Ok(brand)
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

// A length in seconds that must be more than 0.
fn seconds_flag(a: &Args, name: &str, fallback: f64) -> Result<f64> {
    let seconds = optional_number_flag(a, name, fallback)?;
    if !(seconds > 0.0 && seconds.is_finite()) {
        bail!("--{name} is in seconds, more than 0.");
    }
    Ok(seconds)
}

// Template options from the size flags.
fn template_options(a: &Args, text: String, duration: f64) -> Result<TemplateOptions> {
    let (width, height, fps, transparent, mut brand) = size_flags(a)?;
    // --font: the heading's font for this graphic (a family name, or a .ttf/.otf file), over the brand's.
    if let Some(font) = a.flag("font").filter(|f| !f.trim().is_empty()) {
        brand.fonts.heading = if has_extension(font, &["ttf", "otf", "ttc"]) {
            let bytes = std::fs::read(require_file(font)?)?;
            register_font(&bytes, None).map_err(|error| anyhow!("{font}: {error}"))?
        } else {
            font.to_string()
        };
    }
    Ok(TemplateOptions { text, subtitle: a.flag_string("subtitle"), duration: Some(duration), width: Some(width), height: Some(height), fps: Some(fps), transparent, brand: Some(brand) })
}

// The layout flags of the templates.
fn layout_flags(a: &Args) -> Result<TemplateLayout> {
    Ok(TemplateLayout {
        align: a.flag_string("align"),
        position: a.flag_string("position"),
        size: a.number("size")?,
        animation: a.flag_string("animation"),
        max_lines: a.number("max-lines")?.map(|n| n.max(1.0) as u32),
        color: a.flag_string("color"),
        accent: a.flag_string("accent"),
    })
}

// The words of a transcript file: {"words": [{"word", "start", "end"}]} (listen transcribe, voice speak --words),
// or the list itself.
fn words_file(file: &str) -> Result<Vec<CaptionWord>> {
    let json = read_json(file)?;
    let list = if json.is_array() { json } else { json["words"].clone() };
    if !list.is_array() {
        bail!("{file} has no words. A transcript is {{\"words\": [{{\"word\": \"Hi\", \"start\": 0.5, \"end\": 0.8}}]}} (from listen transcribe).");
    }
    serde_json::from_value(list).with_context(|| format!("{file}: every word needs \"word\", \"start\" and \"end\""))
}

// The caption layout flags.
fn caption_flags(a: &Args) -> Result<CaptionLayout> {
    Ok(CaptionLayout {
        font: a.flag_string("font"),
        size: a.number("size")?,
        color: a.flag_string("color"),
        highlight: a.flag_string("highlight"),
        background: a.flag_string("box"),
        uppercase: a.flag("uppercase").map(|v| v != "false"),
        max_chars: a.number("max-chars")?.map(|n| n.max(1.0) as usize),
        max_lines: a.number("max-lines")?.map(|n| n.max(1.0) as usize),
        margin: a.number("margin")?,
        animation: a.flag_string("animation"),
    })
}

const SIZE: &str = "[--width 1920] [--height 1080] [--fps 30]";
const LAYOUT: &str = "[--align left|center|right] [--position top|center|bottom] [--size N] [--font \"Bebas Neue\"] [--color \"#fff\"] [--accent \"#D8362A\" (a thin rule in this color)]";

pub fn commands() -> Commands {
    Commands::from([
        (
            "render",
            Command::new(format!("render <page.html> <output.mp4|.mov|.webm|.gif> --duration S {SIZE} [--transparent] [--data file.json] [--audio sound] [--timeout 30]  (--timeout: seconds one frame may take)"), |a| {
                let (input, output) = in_out(a)?;
                let (width, height, fps, transparent, brand) = size_flags(a)?;
                let options = RenderOptions {
                    width: Some(width),
                    height: Some(height),
                    fps: Some(fps),
                    duration: {
                        number_flag(a, "duration")?;
                        seconds_flag(a, "duration", 0.0)?
                    },
                    transparent,
                    data: data_flag(a)?,
                    audio: a.flag_string("audio"),
                    brand: Some(brand),
                    timeout: a.number("timeout")?,
                };
                answer(render(&input, &output, &options)?)
            }),
        ),
        (
            "still",
            Command::new("still <page.html> <output.png> --time S [--width 1920] [--height 1080] [--transparent] [--data file.json] [--timeout 30]", |a| {
                let (input, output) = in_out(a)?;
                let (width, height, fps, transparent, brand) = size_flags(a)?;
                check_see_through(&output, transparent)?;
                let options = RenderOptions { width: Some(width), height: Some(height), fps: Some(fps), transparent, data: data_flag(a)?, brand: Some(brand), timeout: a.number("timeout")?, ..Default::default() };
                answer(still(&input, &output, number_flag(a, "time")?, &options)?)
            }),
        ),
        (
            "canvas",
            Command::new(
                format!(
                    "canvas <draw.mjs> <output.mp4|.mov|.png> --duration S {SIZE} [--transparent] [--data file.json] [--audio sound] [--time S] [--brand brand.json] [--timeout 30]  (your own Skia drawing code, no browser; --time: the moment for a .png; --timeout: seconds one frame may take)"
                ),
                |a| {
                    let (input, output) = in_out(a)?;
                    let (width, height, fps, transparent, brand) = size_flags(a)?;
                    let options = CanvasOptions {
                        width,
                        height,
                        fps,
                        duration: seconds_flag(a, "duration", 1.0)?,
                        transparent,
                        data: data_flag(a)?,
                        audio: a.flag_string("audio"),
                        time: Some(optional_number_flag(a, "time", 0.0)?),
                        brand: Some(brand),
                        timeout: a.number("timeout")?,
                    };
                    answer(canvas(&input, &output, &options)?)
                },
            ),
        ),
        (
            "title",
            Command::new(
                format!("title <output.mp4|.mov|.png> --text \"Big title\" [--subtitle \"...\"] [--duration 4] [--animation rise|fade|pop|slide|type|none] [--max-lines 3] {LAYOUT} [--brand brand.json] [--transparent] {SIZE}"),
                |a| {
                    let options = template_options(a, string_flag(a, "text")?, seconds_flag(a, "duration", 4.0)?)?;
                    answer(title_with(&output_arg(a)?, &options, &layout_flags(a)?)?)
                },
            ),
        ),
        (
            "lower-third",
            Command::new(
                format!("lower-third <output.mov|.png> --text \"Name\" [--subtitle \"Role\"] [--duration 5] [--animation slide|fade|none] [--max-lines 2] {LAYOUT} [--brand brand.json] {SIZE}  (see-through)"),
                |a| {
                    let mut options = template_options(a, string_flag(a, "text")?, seconds_flag(a, "duration", 5.0)?)?;
                    options.transparent = true;
                    answer(lower_third_with(&output_arg(a)?, &options, &layout_flags(a)?)?)
                },
            ),
        ),
        (
            "counter",
            Command::new(
                format!("counter <output.mp4|.mov|.png> --to N [--from 0] [--decimals N] [--text \"label\"] [--prefix \"$\"] [--suffix \"%\"] [--duration 3] [--animation none] {LAYOUT} [--brand brand.json] [--transparent] {SIZE}"),
                |a| {
                    let options = template_options(a, a.flag("text").unwrap_or("").to_string(), seconds_flag(a, "duration", 3.0)?)?;
                    let count = CounterOptions {
                        from: Some(optional_number_flag(a, "from", 0.0)?),
                        to: number_flag(a, "to")?,
                        prefix: a.flag_string("prefix"),
                        suffix: a.flag_string("suffix"),
                        decimals: a.number("decimals")?.map(|d| d.clamp(0.0, 10.0) as u32),
                    };
                    let mut made = answer(counter_with(&output_arg(a)?, &options, &count, &layout_flags(a)?)?)?;
                    made.insert("shows".to_string(), json!(counter_final(&count)));
                    Ok(made)
                },
            ),
        ),
        (
            "captions",
            Command::new(
                format!(
                    "captions <words.json> <output.mov|.png> [--style karaoke|pop|bold|minimal] [--position bottom|center|top] [--animation none|fade|pop] [--font \"Bebas Neue\"] [--size N] [--color white] [--highlight \"#FFD166\"] [--box \"rgba(0,0,0,0.6)\"|none] [--uppercase] [--max-chars N] [--max-lines 2] [--margin 0.12] [--speakers] [--duration S] [--time S] [--brand brand.json] {SIZE}  (see-through captions to lay over a video; .png: the caption at --time)"
                ),
                |a| {
                    let (input, output) = in_out(a)?;
                    let words = words_file(&input)?;
                    let (width, height, fps, _, brand) = size_flags(a)?;
                    let last = words.iter().map(|w| w.end).fold(0.0, f64::max);
                    let options = CaptionsOverlayOptions {
                        width,
                        height,
                        fps,
                        duration: seconds_flag(a, "duration", last + 1.0)?,
                        style: a.flag("style").map(CaptionStyle::parse).transpose()?,
                        position: a.flag_string("position"),
                        brand: Some(brand),
                        speaker_colors: a.is_true("speakers"),
                    };
                    let layout = caption_flags(a)?;
                    if is_still(Out::File(&output)) {
                        return answer(caption_still(&words, &output, optional_number_flag(a, "time", 0.0)?, &options, &layout)?);
                    }
                    if !has_extension(&output, &["mov"]) {
                        bail!("Captions are see-through: make a .mov (or a .png to check one), then lay it over a video with: {CLI} video overlay");
                    }
                    answer(captions_overlay_with(&words, &output, &options, &layout)?)
                },
            ),
        ),
    ])
}
