//! Shared helpers used by every joEdit area: running programs, reading arguments, the CLI,
//! FFmpeg (probe, frames in and out), pictures and Skia text with the built-in fonts, packs (local AI tools), AI
//! models, assets (downloaded tools), add-ons and setup, background jobs, updates and the brand kit.
//!
//! Areas use it with `use crate::core::shared::*;`, which also brings in anyhow's `Result`, `bail!`,
//! `anyhow!` and `Context`, serde's `Serialize`/`Deserialize`, serde_json's `json!`/`Value`/`Map`,
//! and `IndexMap` (a map that keeps insertion order, like a JavaScript object).
//!
//! Conventions (so ported code reads like the TypeScript it came from):
//! - File paths given by people (inputs, outputs) are `&str`/`String`; joEdit's own folders are `PathBuf`.
//! - A command answers with an `Answer` (a JSON object). Build one with `answer(value)` from any
//!   `Serialize` value (a struct, `json!({...})`, or `()` for "nothing to add").
//! - Optional fields that TypeScript left `undefined` are `Option` with
//!   `#[serde(skip_serializing_if = "Option::is_none")]`, so the JSON looks the same.
//! - Program arguments are `&[S]` where `S: AsRef<str>`; mix literals and values with `strings![...]`.

use std::any::Any;
use std::collections::HashMap;
use std::fs;
use std::hash::{BuildHasher, Hasher};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command as Process, Stdio};
use std::sync::{Arc, LazyLock, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub use anyhow::{Context, Error, Result, anyhow, bail};
pub use indexmap::IndexMap;
pub use serde::{Deserialize, Serialize};
pub use serde_json::{Map, Value, json};

use image::RgbaImage;
use rayon::iter::{IntoParallelRefIterator, ParallelIterator};
use serde::de::DeserializeOwned;
use sha2::Digest;
use skia_safe::textlayout::{FontCollection, ParagraphBuilder, ParagraphStyle, TextShadow, TypefaceFontProvider};
use skia_safe::{Canvas, Color, FontMgr, FontStyle, Paint, Surface};

/// This joEdit's version (lib/Cargo.toml, the same as the release tag without the "v").
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The versions of the crates joEdit is built from, "anyhow 1.0.105,...,skia-safe 0.158.0,..." (Cargo.lock, by build.rs).
pub const CRATE_VERSIONS: &str = env!("JOEDIT_CRATE_VERSIONS");

/// The name people type to run joEdit (it used to be `node joedit.ts`). Messages say e.g. `joedit doctor`.
pub const CLI: &str = "joedit";

/// Strings from a mix of literals, Strings and numbers, for program arguments:
/// `ffmpeg(&strings!["-i", input, "-t", seconds, output])`. Numbers print like JavaScript's String(n) for
/// ordinary values (3.0 → "3", 0.5 → "0.5").
#[macro_export]
macro_rules! strings {
    ($($item:expr),* $(,)?) => { vec![$($item.to_string()),*] as Vec<String> };
}
pub use crate::strings;

// ---------- Folders ----------

/// The folder joEdit lives in (lib/ in a source checkout, the unpacked joEdit/ folder in a release):
/// $JOEDIT_HOME, or the first folder above the program that holds packs/joedit_pack.py.
pub static LIB: LazyLock<PathBuf> = LazyLock::new(find_lib);
/// Downloaded assets (`install <asset>`).
pub static ASSETS: LazyLock<PathBuf> = LazyLock::new(|| LIB.join(".assets"));
/// AI models (`install <model>`).
pub static MODELS: LazyLock<PathBuf> = LazyLock::new(|| LIB.join(".models"));
/// Add-ons (`joedit install <name>`, see ADD_ONS): libs/ffmpeg, libs/raylib, libs/three ... In a source checkout
/// lib/libs also holds the vendored raylib, three, fonts and gl-transitions, and the FFmpeg build.rs fetched.
pub static LIBS: LazyLock<PathBuf> = LazyLock::new(|| LIB.join("libs"));
/// joEdit's fonts as files, for what needs a path (HTML pages, Blender): written from the built-in fonts by
/// fonts_folder() (Skia and SVG pictures use the built-in bytes directly).
pub static FONTS: LazyLock<PathBuf> = LazyLock::new(|| LIBS.join("fonts"));
/// Written by `joedit setup` when it finished (it holds the version that ran it).
pub static SETUP_STAMP: LazyLock<PathBuf> = LazyLock::new(|| LIB.join(".joedit-setup"));

/// True in a source checkout (lib/, which has a Cargo.toml), false in a release folder.
pub fn is_source_checkout() -> bool {
    LIB.join("Cargo.toml").exists()
}

fn find_lib() -> PathBuf {
    if let Some(home) = std::env::var_os("JOEDIT_HOME").filter(|home| !home.is_empty()) {
        return PathBuf::from(home);
    }
    let mut exe = std::env::current_exe().unwrap_or_default();
    // A link to the program (e.g. in /usr/local/bin) counts from where the program really is.
    if cfg!(unix) {
        exe = exe.canonicalize().unwrap_or(exe);
    }
    for folder in exe.ancestors().skip(1) {
        if folder.join("packs").join("joedit_pack.py").exists() {
            return folder.to_path_buf();
        }
    }
    exe.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."))
}

/// True when two paths name the same existing file ("a.mp4", "sub/../a.mp4", a link to it, a hard link to it, or
/// other letter case on systems that ignore case).
pub fn same_file(a: &str, b: &str) -> bool {
    match (dunce::canonicalize(a), dunce::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y || file_identity(&x).is_some_and(|id| Some(id) == file_identity(&y)),
        _ => false,
    }
}

// What the file system knows a file by (device and file number), the same for every name of it (hard links too).
#[cfg(unix)]
fn file_identity(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let meta = fs::metadata(path).ok()?;
    Some((meta.dev(), meta.ino()))
}

#[cfg(windows)]
fn file_identity(path: &Path) -> Option<(u64, u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};
    let file = fs::File::open(path).ok()?;
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: the handle is open for the whole call and `info` is a valid place to write.
    let worked = unsafe { GetFileInformationByHandle(file.as_raw_handle() as _, &mut info) };
    (worked != 0).then(|| (u64::from(info.dwVolumeSerialNumber), (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow)))
}

#[cfg(not(any(unix, windows)))]
fn file_identity(_path: &Path) -> Option<(u64, u64)> {
    None
}

/// A program's file name on this system ("ffmpeg" → "ffmpeg.exe" on Windows).
pub fn exe_name(name: &str) -> String {
    if cfg!(windows) { format!("{name}.exe") } else { name.to_string() }
}

/// The ffmpeg program: joEdit's full FFmpeg 8 (the ffmpeg add-on in libs/ffmpeg: x264/x265, VideoToolbox/NVENC,
/// libass, drawtext ...), or else one installed on this computer.
pub static FFMPEG: LazyLock<String> = LazyLock::new(|| bundled_program("ffmpeg"));
/// ffprobe, from the same FFmpeg build.
pub static FFPROBE: LazyLock<String> = LazyLock::new(|| bundled_program("ffprobe"));

// The add-on's program, or the one on the PATH. Before `joedit setup` has run in a release folder (an update from
// joEdit 3.0 leaves no ffmpeg add-on), the PATH is not used: the add-on's missing file is named, so running it
// fails with "run joedit setup" (not_installed) instead of quietly using another FFmpeg.
fn bundled_program(name: &str) -> String {
    let file = LIBS.join("ffmpeg").join(exe_name(name));
    if file.exists() || !(SETUP_STAMP.exists() || is_source_checkout()) { path_string(&file) } else { name.to_string() }
}

/// A path as a String (for program arguments and JSON).
pub fn path_string(path: impl AsRef<Path>) -> String {
    path.as_ref().to_string_lossy().into_owned()
}

/// A file in a folder, as a String: `file_in(&folder, "frame.png")`.
pub fn file_in(folder: impl AsRef<Path>, name: &str) -> String {
    path_string(folder.as_ref().join(name))
}

/// The lowercase extension of a file name, without the dot ("" if none): "Clip.MP4" → "mp4".
pub fn extension(path: &str) -> String {
    Path::new(path).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

/// True if the file name ends in one of these extensions (lowercase, without dots).
pub fn has_extension(path: &str, extensions: &[&str]) -> bool {
    extensions.contains(&extension(path).as_str())
}

/// The system name the way Node said it (darwin, win32, linux), used in JSON and messages.
pub fn platform() -> &'static str {
    if cfg!(target_os = "macos") {
        "darwin"
    } else if cfg!(windows) {
        "win32"
    } else {
        std::env::consts::OS
    }
}

/// The processor kind the way Node said it (arm64, x64).
pub fn arch() -> &'static str {
    match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        "x86" => "ia32",
        other => other,
    }
}

// ---------- Commands and answers ----------

/// Parsed command line: plain values go in `positional`, `--name value` pairs go in `flags` (in the order given).
#[derive(Debug, Clone, Default)]
pub struct Args {
    pub positional: Vec<String>,
    pub flags: IndexMap<String, String>,
}

impl Args {
    /// The n-th plain value, or "" when there is none (TypeScript's `a.positional[n]`, empty when missing).
    pub fn arg(&self, n: usize) -> &str {
        self.positional.get(n).map(String::as_str).unwrap_or("")
    }

    /// A flag's text, if it was given (a flag with no value is "true").
    pub fn flag(&self, name: &str) -> Option<&str> {
        self.flags.get(name).map(String::as_str)
    }

    /// True if the flag was given without a value or as "true" (TypeScript's `a.flags.x === "true"`).
    pub fn is_true(&self, name: &str) -> bool {
        self.flag(name) == Some("true")
    }

    /// A flag's text as an owned Option (for option structs).
    pub fn flag_string(&self, name: &str) -> Option<String> {
        self.flag(name).map(str::to_string)
    }

    /// An optional numeric flag: None when not given, an error when not a number.
    pub fn number(&self, name: &str) -> Result<Option<f64>> {
        if self.flags.contains_key(name) { number_flag(self, name).map(Some) } else { Ok(None) }
    }
}

/// Extra facts a command reports back (printed as JSON next to "ok": true).
pub type Answer = Map<String, Value>;

/// A CLI command: a short usage line and the function that runs it.
/// Every flag the command reads must appear in its usage (`run_cli` refuses the others).
#[derive(Clone)]
pub struct Command {
    pub usage: String,
    pub run: fn(&Args) -> Result<Answer>,
}

impl Command {
    pub fn new(usage: impl Into<String>, run: fn(&Args) -> Result<Answer>) -> Command {
        Command { usage: usage.into(), run }
    }
}

/// An area's commands by name, in the order they are listed.
pub type Commands = IndexMap<&'static str, Command>;

/// Turn any serializable value into a command's answer. A JSON object becomes the answer's fields;
/// `()` or null means nothing to add. Anything else is an error (answers are objects).
pub fn answer(value: impl Serialize) -> Result<Answer> {
    match serde_json::to_value(value)? {
        Value::Object(map) => Ok(map),
        Value::Null => Ok(Answer::new()),
        other => bail!("A command must answer with a JSON object, not {other}."),
    }
}

/// JSON text the way JavaScript's JSON.stringify writes it: whole numbers have no ".0" (5, not 5.0).
pub fn json_text(value: &impl Serialize) -> String {
    serde_json::to_string(&js_numbers(serde_json::to_value(value).unwrap_or(Value::Null))).unwrap_or_default()
}

/// The same, indented by 2 spaces (JSON.stringify(value, null, 2)).
pub fn json_pretty(value: &impl Serialize) -> String {
    serde_json::to_string_pretty(&js_numbers(serde_json::to_value(value).unwrap_or(Value::Null))).unwrap_or_default()
}

// Whole floating point numbers as integers, so JSON shows 5 and not 5.0 (JavaScript has one number type).
fn js_numbers(value: Value) -> Value {
    match value {
        Value::Number(n) if n.is_f64() => {
            let f = n.as_f64().unwrap_or(0.0);
            if f.fract() == 0.0 && f.abs() < 9.007_199_254_740_992e15 { Value::from(f as i64) } else { Value::Number(n) }
        }
        Value::Array(items) => Value::Array(items.into_iter().map(js_numbers).collect()),
        Value::Object(map) => Value::Object(map.into_iter().map(|(k, v)| (k, js_numbers(v))).collect()),
        other => other,
    }
}

// ---------- Running programs ----------

/// Run a program (ffmpeg, uv, blender ...) and return its stdout. "ffmpeg" and "ffprobe" mean joEdit's own.
/// Fails with an error containing stderr if the program fails.
pub fn run<S: AsRef<str>>(program: &str, args: &[S]) -> Result<String> {
    run_with(program, args, &[], None)
}

/// `run` with extra environment variables and a folder to run in (cwd lets ffmpeg filters use short
/// file names, with no "C:" to escape).
pub fn run_with<S: AsRef<str>>(program: &str, args: &[S], env: &[(&str, &str)], cwd: Option<&str>) -> Result<String> {
    run_output(program, args, env, cwd).map(|stdout| String::from_utf8_lossy(&stdout).into_owned())
}

/// Run a program and return its stdout as bytes (raw pixels, samples, encoded pictures).
pub fn run_bytes<S: AsRef<str>>(program: &str, args: &[S]) -> Result<Vec<u8>> {
    run_output(program, args, &[], None)
}

fn run_output<S: AsRef<str>>(program: &str, args: &[S], env: &[(&str, &str)], cwd: Option<&str>) -> Result<Vec<u8>> {
    let mut command = Process::new(program_path(program));
    command.args(args.iter().map(|a| a.as_ref())).envs(env.iter().copied()).stdin(Stdio::null());
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    let output = output_safely(&mut command).map_err(|error| not_installed(program, error))?;
    if !output.status.success() {
        let details = String::from_utf8_lossy(&output.stderr).trim().to_string();
        bail!("{program} failed: {}", if details.is_empty() { output.status.to_string() } else { details });
    }
    Ok(output.stdout)
}

// ---------- Starting programs safely ----------
// macOS (and other systems without pipe2) cannot make a pipe and mark it private to this program in one step. A
// program started at that moment on another thread inherits the pipe's end and keeps it open, so whoever waits for
// the pipe to close (a frame reader, an encoder waiting for its last frame) waits for ever. So: every program with
// a pipe is started while holding one lock (`spawn_safely`), and messages (stderr) go to a file, not a pipe.

static SPAWNING: Mutex<()> = Mutex::new(());

/// Start a program that has pipes (stdin, stdout or stderr piped), one at a time across all threads (see above).
/// Every area that starts programs with pipes should use this instead of `Command::spawn`.
pub fn spawn_safely(command: &mut Process) -> std::io::Result<Child> {
    loop {
        let one_at_a_time = SPAWNING.lock().unwrap_or_else(|e| e.into_inner());
        if !STOPPING.load(std::sync::atomic::Ordering::SeqCst) {
            return command.spawn();
        }
        // joEdit is being stopped (see stop_now): it starts nothing new, or that would run on without it.
        drop(one_at_a_time);
        sleep_ms(1000);
    }
}

/// `Command::output()` made safe the same way: stdout through a pipe started with `spawn_safely`, stderr to a file.
pub fn output_safely(command: &mut Process) -> std::io::Result<std::process::Output> {
    let (messages, stderr) = Messages::new()?;
    let mut child = spawn_safely(command.stdout(Stdio::piped()).stderr(stderr))?;
    let mut stdout = Vec::new();
    if let Some(mut pipe) = child.stdout.take() {
        pipe.read_to_end(&mut stdout)?;
    }
    let status = child.wait()?;
    Ok(std::process::Output { status, stdout, stderr: messages.read().into_bytes() })
}

/// Where a program's messages (stderr) go: a temporary file, read once the program has ended, then deleted.
pub struct Messages {
    path: PathBuf,
}

impl Messages {
    /// A new messages file, and the Stdio to give the program as its stderr.
    pub fn new() -> std::io::Result<(Messages, Stdio)> {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("joedit-messages-{}-{n}-{}.log", std::process::id(), random_id(4)));
        let file = fs::File::create(&path)?;
        MESSAGE_FILES.lock().unwrap_or_else(|e| e.into_inner()).push(path.clone());
        Ok((Messages { path }, Stdio::from(file)))
    }

    /// What the program wrote so far.
    pub fn read(&self) -> String {
        fs::read_to_string(&self.path).unwrap_or_default()
    }
}

impl Drop for Messages {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
        MESSAGE_FILES.lock().unwrap_or_else(|e| e.into_inner()).retain(|kept| *kept != self.path);
    }
}

// Messages files not deleted yet: deleted on Ctrl+C or `jobs cancel` too (see stop_now).
static MESSAGE_FILES: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

fn program_path(program: &str) -> String {
    match program {
        "ffmpeg" => FFMPEG.clone(),
        "ffprobe" => FFPROBE.clone(),
        other => other.to_string(),
    }
}

fn not_installed(program: &str, error: std::io::Error) -> Error {
    if error.kind() == std::io::ErrorKind::NotFound && (program == "ffmpeg" || program == "ffprobe") {
        anyhow!("This needs the ffmpeg add-on (video, sound and most commands). Run: {CLI} setup")
    } else if error.kind() == std::io::ErrorKind::NotFound {
        anyhow!("\"{program}\" is not installed. Run: {CLI} doctor")
    } else {
        anyhow!("{program} failed: {error}")
    }
}

/// True if a program is in a folder on the PATH and may be run (on Windows also as .cmd, .bat ... from PATHEXT).
pub fn has_program(program: &str) -> bool {
    which::which(program).is_ok()
}

/// Run ffmpeg quietly, always overwriting the output.
pub fn ffmpeg<S: AsRef<str>>(args: &[S]) -> Result<()> {
    ffmpeg_in(args, None)
}

/// `ffmpeg` run in a folder (see `run_with`).
pub fn ffmpeg_in<S: AsRef<str>>(args: &[S], cwd: Option<&str>) -> Result<()> {
    let mut all = strings!["-hide_banner", "-loglevel", "error", "-y"];
    all.extend(bt709(args));
    run_with("ffmpeg", &reading_alpha(&all), &[], cwd).map(|_| ())
}

const VIDEO_FILES: &[&str] = &["mp4", "m4v", "mov", "mkv", "webm", "avi"];

/// The H.264 speed preset and quality (CRF) of finished videos. Measured on 1080p footage: "faster" at CRF 17 looks
/// the same as "medium" at CRF 18 (SSIM and PSNR equal or better) and encodes 1.5 to 1.8 times faster, for 10% more bytes.
pub const FINAL_PRESET: &str = "faster";
pub const FINAL_CRF: &str = "17";

/// Every video joEdit writes is BT.709 SDR, the colors players assume for video, and says so in the file.
/// Given these tags, ffmpeg converts whatever comes in (BT.601, full-range phone video, RGB pictures and frames)
/// with the right math; without them, RGB became BT.601 and colors shifted by up to 35/255 when played.
/// HDR inputs (iPhone HLG, HDR10 PQ) are tone-mapped to SDR (`HDR_TO_SDR`) for every output with a picture,
/// stills included. H.264 is 8-bit 4:2:0 (yuv420p), which every player, phone and browser plays, unless the command
/// chose its own pixel format; .mp4/.mov start playing before they are fully downloaded (+faststart); and an H.264
/// encoder the command did not set up gets joEdit's settings (FINAL_PRESET, CRF 22: ffmpeg's medium CRF 23 quality,
/// about 1.4 times faster). Copies (-c:v copy) are left alone, and files that choose their own colors keep them.
pub fn bt709<S: AsRef<str>>(args: &[S]) -> Vec<String> {
    let mut args: Vec<String> = args.iter().map(|a| a.as_ref().to_string()).collect();
    let output = args.last().cloned().unwrap_or_default();
    let codec_at = args.iter().rposition(|a| a == "-c:v").max(args.iter().rposition(|a| a == "-c"));
    let codec = codec_at.and_then(|at| args.get(at + 1)).cloned();
    let copy = codec.as_deref() == Some("copy");
    if copy || args.iter().any(|a| a == "-vn") || args.len() < 2 {
        return args;
    }
    if has_extension(&output, VIDEO_FILES) || has_extension(&output, &["gif", "png", "jpg", "jpeg", "webp", "bmp", "tif", "tiff", "avif"]) {
        tone_map_hdr(&mut args);
    }
    if !has_extension(&output, VIDEO_FILES) {
        return args;
    }
    let ext = extension(&output);
    // H.264: chosen, or ffmpeg's default for these files.
    let implicit = codec.is_none() && matches!(ext.as_str(), "mp4" | "m4v" | "mov" | "mkv");
    let h264 = codec.as_deref() == Some("libx264") || implicit;
    // Only the options after the last input belong to the output.
    let after_inputs = args.iter().rposition(|a| a == "-i").map_or(0, |at| at + 2);
    let output_has = |flag: &str| args[after_inputs.min(args.len())..].iter().any(|a| a == flag);
    let mut extra = Vec::new();
    if implicit {
        extra.extend(strings!["-c:v", "libx264"]);
        if !output_has("-crf") && !output_has("-b:v") && !output_has("-qp") {
            extra.extend(strings!["-crf", "22"]);
        }
    }
    if h264 && !output_has("-preset") {
        extra.extend(strings!["-preset", FINAL_PRESET]);
    }
    if h264 && !output_has("-pix_fmt") && !args.iter().any(|a| a.contains("format=yuva") || a.contains("format=yuv444")) {
        extra.extend(strings!["-pix_fmt", "yuv420p"]);
    }
    if matches!(ext.as_str(), "mp4" | "m4v" | "mov") && !output_has("-movflags") && !output_has("-f") {
        extra.extend(strings!["-movflags", "+faststart"]);
    }
    if !args.iter().any(|a| a == "-colorspace") {
        extra.extend(strings!["-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709", "-color_range", "tv"]);
        // H.264 also needs the tags inside the stream.
        if h264 && !args.iter().any(|a| a == "-x264-params") {
            extra.extend(strings!["-x264-params", "colorprim=bt709:transfer=bt709"]);
        }
    }
    args.splice(args.len() - 1..args.len() - 1, extra);
    args
}

/// ffmpeg arguments that also read the transparency of VP8 and VP9 files (see `Stream::alpha_decoder`): the decoder
/// that can is named in front of each input that needs it. `ffmpeg` and `read_frames` do this themselves; a command
/// that starts FFMPEG on its own goes through here.
pub fn reading_alpha<S: AsRef<str>>(args: &[S]) -> Vec<String> {
    let mut all: Vec<String> = Vec::new();
    for (at, arg) in args.iter().map(AsRef::as_ref).enumerate() {
        if arg == "-i"
            && let Some(input) = args.get(at + 1).map(AsRef::as_ref).filter(|input| has_extension(input, &["webm", "mkv"]))
            && let Some(decoder) = video_facts(input).alpha_decoder
        {
            all.extend(strings!["-c:v", decoder]);
        }
        all.push(arg.to_string());
    }
    all
}

// What ffmpeg has to be told about an input, found by probing and remembered per file (and its size and time), so a
// command that runs ffmpeg many times probes each input once.
#[derive(Debug, Clone, Copy, Default)]
struct VideoFacts {
    hdr: bool,
    alpha_decoder: Option<&'static str>,
}
static VIDEO_FACTS: LazyLock<Mutex<HashMap<String, VideoFacts>>> = LazyLock::new(Default::default);

/// True if a file's (first) video is HDR (see `Stream::is_hdr`). Pictures, sounds and unreadable files are not.
pub fn is_hdr_file(path: &str) -> bool {
    video_facts(path).hdr
}

fn video_facts(path: &str) -> VideoFacts {
    let Ok(meta) = fs::metadata(path) else { return VideoFacts::default() };
    if !meta.is_file() || has_extension(path, &["png", "jpg", "jpeg", "webp", "gif", "bmp", "tif", "tiff", "svg", "wav", "mp3", "m4a", "aac", "flac", "ogg", "opus", "txt", "json", "srt", "vtt", "ass", "cube"]) {
        return VideoFacts::default();
    }
    let modified = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_nanos()).unwrap_or(0);
    let key = format!("{path}|{}|{modified}", meta.len());
    if let Some(found) = VIDEO_FACTS.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return *found;
    }
    let found = probe(path).ok().and_then(|p| p.video().map(|v| VideoFacts { hdr: v.is_hdr(), alpha_decoder: v.alpha_decoder() })).unwrap_or_default();
    VIDEO_FACTS.lock().unwrap_or_else(|e| e.into_inner()).insert(key, found);
    found
}

// Put HDR_TO_SDR in front of the picture of every HDR input of an ffmpeg command (see bt709). Inputs read with a
// format of their own (-f lavfi, concat lists, raw pipes) are joEdit's own and never HDR. An input whose picture the
// command converts itself (its filters start with zscale or tonemap) is left alone, each input on its own: an
// overlay of two HDR clips that converts only the first still gets the second converted.
fn tone_map_hdr(args: &mut Vec<String>) {
    let mut inputs: Vec<(usize, bool)> = Vec::new(); // (input number, HDR?) for each -i
    let mut number = 0;
    for at in 0..args.len() {
        if args[at] == "-i" && at + 1 < args.len() {
            let own_format = at >= 2 && args[at - 2] == "-f";
            inputs.push((number, !own_format && is_hdr_file(&args[at + 1])));
            number += 1;
        }
    }
    let hdr: Vec<usize> = inputs.iter().filter(|(_, hdr)| *hdr).map(|(n, _)| *n).collect();
    if hdr.is_empty() {
        return;
    }
    let graph_at = args.iter().position(|a| a == "-filter_complex" || a == "-lavfi").map(|at| at + 1);
    if let Some(at) = graph_at.filter(|at| *at < args.len()) {
        let unconverted: Vec<usize> = hdr.into_iter().filter(|n| !converts_input(&args[at], *n)).collect();
        args[at] = tone_map_graph(&args[at], &unconverted);
        return;
    }
    let converts = |a: &String| a.contains("tonemap") || a.contains("zscale");
    if args.windows(2).any(|pair| (pair[0] == "-vf" || pair[0] == "-filter:v") && converts(&pair[1])) {
        return;
    }
    // A plain picture: tone-map it if the picture comes from an HDR input (-map N:v, or else the first input).
    let source = args
        .windows(2)
        .find(|pair| pair[0] == "-map" && !pair[1].contains(":a") && !pair[1].starts_with('['))
        .and_then(|pair| pair[1].split(':').next().and_then(|n| n.parse::<usize>().ok()))
        .unwrap_or(0);
    if !hdr.contains(&source) {
        return;
    }
    match args.iter().position(|a| a == "-vf" || a == "-filter:v").map(|at| at + 1) {
        Some(at) if at < args.len() => args[at] = format!("{HDR_TO_SDR},{}", args[at]),
        _ => {
            let output = args.len() - 1;
            args.splice(output..output, strings!["-vf", HDR_TO_SDR]);
        }
    }
}

/// A filter graph with HDR_TO_SDR in front of the pictures of these inputs: [N:v], [N:v:0] and a bare [N] feeding a
/// video filter read the tone-mapped picture instead (split when it is used more than once).
pub fn tone_map_graph(graph: &str, hdr_inputs: &[usize]) -> String {
    let mut graph = graph.to_string();
    let mut front = Vec::new();
    for n in hdr_inputs {
        let mut uses = 0;
        let mut rewritten = String::new();
        let mut rest = graph.as_str();
        while let Some(open) = rest.find('[') {
            let Some(close) = rest[open..].find(']').map(|c| open + c) else { break };
            let label = &rest[open + 1..close];
            let after = &rest[close + 1..];
            let video = label == format!("{n}:v") || label == format!("{n}:v:0") || (label == n.to_string() && !feeds_audio(after));
            rewritten.push_str(&rest[..open]);
            if video {
                rewritten.push_str(&format!("[hdr{n}_{uses}]"));
                uses += 1;
            } else {
                rewritten.push_str(&rest[open..=close]);
            }
            rest = after;
        }
        rewritten.push_str(rest);
        if uses == 0 {
            continue;
        }
        graph = rewritten;
        let outs: String = (0..uses).map(|u| format!("[hdr{n}_{u}]")).collect();
        front.push(if uses == 1 { format!("[{n}:v]{HDR_TO_SDR}{outs}") } else { format!("[{n}:v]{HDR_TO_SDR},split={uses}{outs}") });
    }
    if front.is_empty() {
        return graph;
    }
    format!("{};{graph}", front.join(";"))
}

// True if a filter graph converts input n's colors itself: the filters right after its picture ([n:v], [n:v:0] or [n])
// include zscale or tonemap before the chain ends.
fn converts_input(graph: &str, n: usize) -> bool {
    [format!("[{n}:v]"), format!("[{n}:v:0]"), format!("[{n}]")].iter().any(|label| {
        graph.match_indices(label.as_str()).any(|(at, _)| {
            let chain = &graph[at + label.len()..];
            let chain = &chain[..chain.find([';', '[']).unwrap_or(chain.len())];
            chain.contains("zscale") || chain.contains("tonemap")
        })
    })
}

// True if the filter after a run of [labels] is a sound filter (atrim, amix, volume ...).
fn feeds_audio(after: &str) -> bool {
    let mut rest = after.trim_start();
    while rest.starts_with('[') {
        rest = rest.find(']').map(|c| &rest[c + 1..]).unwrap_or("").trim_start();
    }
    let name: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
    let video_a = ["alphamerge", "alphaextract", "amplify", "atadenoise", "avgblur"];
    (name.starts_with('a') && !video_a.contains(&name.as_str()))
        || ["volume", "pan", "loudnorm", "highpass", "lowpass", "equalizer", "dynaudnorm", "silenceremove", "showwaves", "showwavespic", "showspectrumpic", "ebur128", "silencedetect", "join", "channelsplit", "compand", "earwax", "extrastereo", "firequalizer", "rubberband", "sidechaincompress", "stereotools", "treble", "bass", "superequalizer", "speechnorm"].contains(&name.as_str())
}

/// Run an ffmpeg analysis filter over a file and return ffmpeg's log text.
/// Detection filters (silencedetect, blackdetect, ebur128, ...) report their findings in this log.
/// kind: "video" uses -vf, "audio" uses -af.
pub fn analyze(input: &str, kind: &str, filter: &str) -> Result<String> {
    require_file(input)?;
    // Only the stream being measured is decoded (-an / -vn): reading a big video's picture for a sound check is slow.
    let only = if kind == "video" { ["-an", "-vf"] } else { ["-vn", "-af"] };
    let mut command = Process::new(FFMPEG.as_str());
    command.args(["-hide_banner", "-nostats", "-i", input, only[0], only[1], filter, "-f", "null", "-"]).stdin(Stdio::null());
    let output = output_safely(&mut command).map_err(|error| not_installed("ffmpeg", error))?;
    let log = String::from_utf8_lossy(&output.stderr).into_owned();
    if !output.status.success() {
        let lines: Vec<&str> = log.trim().split('\n').collect();
        bail!("ffmpeg failed: {}", lines[lines.len().saturating_sub(3)..].join(" "));
    }
    Ok(log)
}

/// Read a JSON file. A byte-order mark (Windows PowerShell adds one) is ignored, and a mistake names the file.
pub fn read_json(path: &str) -> Result<Value> {
    let bytes = fs::read(require_file(path)?)?;
    let text = String::from_utf8_lossy(&bytes);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    serde_json::from_str(text).map_err(|error| anyhow!("{path} is not valid JSON ({error})."))
}

/// Read a JSON file into a type (a movie, a score, a design ...). Wrong fields name the file.
pub fn read_json_as<T: DeserializeOwned>(path: &str) -> Result<T> {
    serde_json::from_value(read_json(path)?).map_err(|error| anyhow!("{path}: {error}"))
}

/// Write a JSON file in one step (a reader never sees half of it). Every write has a temporary file of its own, so
/// threads and programs writing the same file at once never mix their text.
pub fn write_json_file(path: impl AsRef<Path>, data: &impl Serialize) -> Result<()> {
    let path = path.as_ref();
    let temporary = PathBuf::from(format!("{}.{}-{}.tmp", path.display(), std::process::id(), random_id(8)));
    if let Err(error) = fs::write(&temporary, json_text(data)) {
        let _ = fs::remove_file(&temporary);
        return Err(anyhow!("Could not write {}: {error}", path.display()));
    }
    put_in_place(&temporary, path).map_err(|error| anyhow!("Could not write {}: {error}", path.display()))
}

// Give a file written under a temporary name its real one. Windows refuses while another program (a virus scanner, say)
// reads either of them: try again for a second.
fn put_in_place(temporary: &Path, path: &Path) -> std::io::Result<()> {
    let mut tries = 0;
    loop {
        let Err(error) = fs::rename(temporary, path) else { return Ok(()) };
        let in_use = error.kind() == std::io::ErrorKind::PermissionDenied || cfg!(windows) && error.raw_os_error() == Some(32);
        if !in_use || tries == 50 {
            let _ = fs::remove_file(temporary);
            return Err(error);
        }
        tries += 1;
        sleep_ms(20);
    }
}

fn read_json_quietly(path: impl AsRef<Path>) -> Option<Value> {
    // Missing, or being written this moment.
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

/// One line of an ffmpeg concat list. Quotes in the path are escaped, so "O'Brien/clip.mp4" works.
pub fn concat_line(path: &str) -> String {
    format!("file '{}'", path.replace('\'', "'\\''"))
}

/// Create a temporary folder, give it to `work`, and always delete it afterwards.
pub fn with_temp_dir<T>(work: impl FnOnce(&Path) -> Result<T>) -> Result<T> {
    let folder = make_temp_dir("joedit-")?;
    let result = work(&folder);
    remove_folder(&folder);
    result
}

// Temporary folders this program made and has not deleted yet: deleted on Ctrl+C or `jobs cancel` too (see stop_now).
static TEMP_FOLDERS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// A new empty folder in the system's temporary folder (mkdtemp). The caller deletes it (with `remove_folder`);
/// if the program is stopped first, it is deleted then.
pub fn make_temp_dir(prefix: &str) -> Result<PathBuf> {
    for _ in 0..20 {
        let folder = std::env::temp_dir().join(format!("{prefix}{}", random_id(6)));
        match fs::create_dir(&folder) {
            Ok(()) => {
                TEMP_FOLDERS.lock().unwrap_or_else(|e| e.into_inner()).push(folder.clone());
                remember_temporary(&folder);
                return Ok(folder);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        }
    }
    bail!("Could not make a temporary folder.")
}

/// Delete a folder and everything in it, trying again for a moment (Windows keeps files locked briefly).
pub fn remove_folder(folder: &Path) {
    TEMP_FOLDERS.lock().unwrap_or_else(|e| e.into_inner()).retain(|kept| kept != folder);
    for _ in 0..6 {
        if fs::remove_dir_all(folder).is_ok() || !folder.exists() {
            return;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

// ---------- Numbers and time ----------

/// Seconds as a readable timestamp: 75.5 → "1:15.5".
pub fn format_time(seconds: f64) -> String {
    let minutes = (seconds / 60.0).floor();
    let rest = to_fixed(seconds - minutes * 60.0, 1);
    format!("{minutes}:{rest:0>4}")
}

/// A number with a fixed count of decimals, rounded like JavaScript's toFixed (1.25 → "1.3").
pub fn to_fixed(value: f64, decimals: i32) -> String {
    let factor = 10f64.powi(decimals);
    let rounded = (value.abs() * factor + 0.5).floor() / factor * value.signum();
    format!("{rounded:.0$}", decimals.max(0) as usize)
}

/// JavaScript's Math.round: halves go up (2.5 → 3, -2.5 → -2).
pub fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

/// Round a number to 2 decimals so JSON output stays short and readable.
pub fn round(value: f64) -> f64 {
    round_to(value, 2)
}

/// Round a number to a few decimals.
pub fn round_to(value: f64, decimals: i32) -> f64 {
    let factor = 10f64.powi(decimals);
    js_round(value * factor) / factor
}

/// The nearest even number (at least 2): video sizes must be even.
pub fn even(value: f64) -> u32 {
    (js_round(value / 2.0) * 2.0).max(2.0) as u32
}

/// Text as a number the way JavaScript's Number() reads it ("" → 0, " 12 " → 12, "0x10" → 16, "abc" → NaN).
pub fn js_number(text: &str) -> f64 {
    let text = text.trim();
    if text.is_empty() {
        return 0.0;
    }
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        return i64::from_str_radix(hex, 16).map(|n| n as f64).unwrap_or(f64::NAN);
    }
    match text {
        "Infinity" | "+Infinity" => f64::INFINITY,
        "-Infinity" => f64::NEG_INFINITY,
        _ if text.chars().any(|c| c.is_ascii_alphabetic() && c != 'e' && c != 'E') => f64::NAN,
        _ => text.parse().unwrap_or(f64::NAN),
    }
}

/// Milliseconds since 1970 (JavaScript's Date.now()).
pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// The time now as ISO 8601 in UTC, like JavaScript's new Date().toISOString(): "2026-12-04T13:55:41.123Z".
pub fn iso_now() -> String {
    iso_time(now_ms())
}

/// A moment (milliseconds since 1970) as ISO 8601 in UTC.
pub fn iso_time(ms: u64) -> String {
    let (days, rest) = ((ms / 86_400_000) as i64, ms % 86_400_000);
    // Days since 1970 to a calendar date (Howard Hinnant's civil_from_days).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let (h, m, s, milli) = (rest / 3_600_000, rest / 60_000 % 60, rest / 1000 % 60, rest % 1000);
    format!("{year:04}-{month:02}-{day:02}T{h:02}:{m:02}:{s:02}.{milli:03}Z")
}

/// A random number (each program run gets a fresh random seed from the system).
pub fn random_u64() -> u64 {
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u128(SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    hasher.finish()
}

/// A number in base 36 (JavaScript's n.toString(36)).
pub fn base36(mut n: u64) -> String {
    let digits = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut out = Vec::new();
    loop {
        out.push(digits[(n % 36) as usize]);
        n /= 36;
        if n == 0 {
            break;
        }
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

/// Random letters and digits (like Math.random().toString(36).slice(2, 2 + length)).
pub fn random_id(length: usize) -> String {
    let mut id = String::new();
    while id.len() < length {
        id.push_str(&base36(random_u64()));
    }
    id[..length].to_string()
}

/// Wait a moment.
pub fn sleep_ms(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

// ---------- Reading media files ----------

/// A media file's streams and format, in the same shape (and JSON) ffprobe prints, read by joEdit's ffprobe.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Probe {
    pub streams: Vec<Stream>,
    pub format: Format,
}

/// One stream of a media file. Width and height are as shown: a phone video recorded upright (rotated 90°)
/// reports a tall size, and `rotation` says how it was turned.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Stream {
    pub index: u32,
    pub codec_type: String, // "video", "audio", "subtitle", "data", "attachment"
    pub codec_name: String, // "h264", "aac", "png" ...
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pix_fmt: Option<String>, // video only, e.g. "yuv420p"
    pub width: u32,
    pub height: u32,
    pub rotation: i32,
    pub r_frame_rate: String, // a fraction like "30000/1001"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sample_rate: Option<String>, // audio only, e.g. "48000"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channels: Option<u32>, // audio only
    pub disposition: Disposition,
    /// The average frame rate, a fraction like "30000/1001" (phone video with a changing rate: lower than r_frame_rate).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub avg_frame_rate: String,
    /// This stream's own length in seconds, when the file says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    /// How the picture's light is stored: "bt709", "smpte2084" (HDR10, PQ), "arib-std-b67" (HLG: iPhone HDR) ...
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_transfer: Option<String>,
    /// The picture's color primaries: "bt709", "bt2020" ...
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_primaries: Option<String>,
    /// How its YUV is mixed from red, green and blue: "bt709", "smpte170m" (BT.601), "bt2020nc" ...
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_space: Option<String>,
    /// "tv" (black is 16) or "pc" (full range: black is 0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_range: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Disposition {
    pub attached_pic: u8, // 1 = cover art inside a music file (not a real video)
}

/// The ffmpeg filters that turn HDR video (PQ or HLG, BT.2020) into the SDR BT.709 picture every other step and
/// player expects: light is made linear with HDR reference white (203 nits) as 1.0, colors are moved into BT.709,
/// highlights above 70% are rolled off smoothly (mobius), and the result is 8-bit 4:2:0 BT.709.
pub const HDR_TO_SDR: &str = "zscale=t=linear:npl=203,format=gbrpf32le,zscale=p=bt709,tonemap=mobius:param=0.7:desat=0,zscale=t=bt709:m=bt709:r=tv,format=yuv420p";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Format {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>, // seconds (None for single pictures)
    pub format_name: String,
}

impl Probe {
    /// The first video stream (cover art counts too; check `disposition.attached_pic`).
    pub fn video(&self) -> Option<&Stream> {
        self.streams.iter().find(|s| s.codec_type == "video")
    }
    /// The first audio stream.
    pub fn audio(&self) -> Option<&Stream> {
        self.streams.iter().find(|s| s.codec_type == "audio")
    }
    /// The length in seconds (0 when unknown).
    pub fn duration(&self) -> f64 {
        self.format.duration.unwrap_or(0.0)
    }
}

impl Stream {
    /// Frames per second from r_frame_rate ("30000/1001" → 29.97; 0 when unknown).
    pub fn fps(&self) -> f64 {
        fraction(&self.r_frame_rate)
    }

    /// The average frames per second (avg_frame_rate; r_frame_rate's when unknown).
    pub fn avg_fps(&self) -> f64 {
        let average = fraction(&self.avg_frame_rate);
        if average > 0.0 { average } else { self.fps() }
    }

    /// True if the frame rate changes inside the video (phones do this): the average is clearly below the stated rate.
    pub fn is_vfr(&self) -> bool {
        let (rate, average) = (self.fps(), fraction(&self.avg_frame_rate));
        rate > 0.0 && average > 0.0 && (rate - average).abs() / rate > 0.01
    }

    /// True if the picture has see-through parts (or can have them): yuva420p, rgba, gbrap, ya8 ...
    pub fn has_alpha(&self) -> bool {
        let format = self.pix_fmt.as_deref().unwrap_or("");
        ["yuva", "gbrap", "ya", "rgba", "bgra", "argb", "abgr"].iter().any(|start| format.starts_with(start))
    }

    /// The decoder that reads this video's transparency, when ffmpeg's own does not: VP8 and VP9 keep it beside the
    /// picture, and only libvpx reads that.
    pub fn alpha_decoder(&self) -> Option<&'static str> {
        match self.codec_name.as_str() {
            "vp8" if self.has_alpha() => Some("libvpx"),
            "vp9" if self.has_alpha() => Some("libvpx-vp9"),
            _ => None,
        }
    }

    /// True for HDR video (PQ or HLG light): it needs `HDR_TO_SDR` before anything shows it as SDR.
    pub fn is_hdr(&self) -> bool {
        matches!(self.color_transfer.as_deref(), Some("smpte2084" | "arib-std-b67"))
    }
}

// "30000/1001" → 29.97 (0 when unknown).
fn fraction(text: &str) -> f64 {
    let mut parts = text.split('/').map(js_number);
    let (num, den) = (parts.next().unwrap_or(0.0), parts.next().unwrap_or(1.0));
    if den != 0.0 && num.is_finite() && den.is_finite() { num / den } else { 0.0 }
}

/// Read a media file's streams and format.
pub fn probe(input: &str) -> Result<Probe> {
    require_file(input)?;
    let mut command = Process::new(FFPROBE.as_str());
    command.args(["-v", "error", "-print_format", "json", "-show_streams", "-show_format", input]).stdin(Stdio::null());
    let output = output_safely(&mut command).map_err(|error| not_installed("ffprobe", error))?;
    let data: Value = serde_json::from_slice(&output.stdout).unwrap_or(Value::Null);
    if !output.status.success() || data.get("format").is_none() {
        let why = String::from_utf8_lossy(&output.stderr).trim().to_string();
        bail!("Cannot read \"{input}\" as a picture, video or sound ({}).", why.trim_start_matches(&format!("{input}: ")));
    }
    let text = |value: &Value| value.as_str().map(str::to_string);
    let mut streams = Vec::new();
    for s in data["streams"].as_array().into_iter().flatten() {
        let codec_type = text(&s["codec_type"]).unwrap_or_default();
        // Rotation is stored as a display matrix; ffprobe gives its angle.
        let rotation = s["side_data_list"]
            .as_array()
            .into_iter()
            .flatten()
            .find_map(|side| side["rotation"].as_f64())
            .map(|angle| js_round(angle) as i32)
            .unwrap_or(0);
        let sideways = rotation.abs() % 180 == 90;
        let (width, height) = (s["width"].as_u64().unwrap_or(0) as u32, s["height"].as_u64().unwrap_or(0) as u32);
        // See-through VP8 and VP9: ffprobe says yuv420p, and only the file's alpha_mode tells (see alpha_decoder).
        let beside = s["tags"].as_object().is_some_and(|tags| tags.iter().any(|(name, value)| name.eq_ignore_ascii_case("alpha_mode") && value == "1"));
        let pix_fmt = text(&s["pix_fmt"]).map(|format| if beside && format.starts_with("yuv4") { format.replacen("yuv", "yuva", 1) } else { format });
        streams.push(Stream {
            index: s["index"].as_u64().unwrap_or(0) as u32,
            codec_name: text(&s["codec_name"]).unwrap_or_default(),
            pix_fmt: pix_fmt.filter(|_| codec_type == "video"),
            width: if sideways { height } else { width },
            height: if sideways { width } else { height },
            rotation,
            r_frame_rate: text(&s["r_frame_rate"]).unwrap_or_else(|| "0/1".to_string()),
            sample_rate: text(&s["sample_rate"]),
            channels: s["channels"].as_u64().map(|c| c as u32),
            disposition: Disposition { attached_pic: s["disposition"]["attached_pic"].as_u64().unwrap_or(0) as u8 },
            avg_frame_rate: text(&s["avg_frame_rate"]).filter(|rate| rate != "0/0").unwrap_or_default(),
            duration: s["duration"].as_str().map(js_number).filter(|d| d.is_finite() && *d > 0.0),
            color_transfer: text(&s["color_transfer"]).filter(|t| t != "unknown"),
            color_primaries: text(&s["color_primaries"]).filter(|p| p != "unknown"),
            color_space: text(&s["color_space"]).filter(|p| p != "unknown"),
            color_range: text(&s["color_range"]).filter(|p| p != "unknown"),
            codec_type,
        });
    }
    let duration = data["format"]["duration"].as_str().map(js_number).filter(|d| *d > 0.0);
    Ok(Probe { streams, format: Format { duration, format_name: text(&data["format"]["format_name"]).unwrap_or_default() } })
}

// ---------- Frames: raw pixels in and out ----------
// Skia drawing, GPU effects and AI models work on raw RGBA pixels:
// 4 bytes per pixel (red, green, blue, alpha), row after row. ffmpeg turns video into those and back.

/// One video frame: RGBA pixels, `width * height * 4` bytes.
#[derive(Debug, Clone)]
pub struct Frame {
    pub time: f64,
    pub pixels: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// What `read_frames` reads. fps: this many frames per second (default: every frame). width: scale to this
/// width. width + height: exactly this size, filling the frame (the middle is kept, extra edges are cut).
/// start / duration / count: only part of the video (count = at most this many frames).
/// graph: an ffmpeg filter graph run first, from [0:v] to [pre] (e.g. a color grade); inputs: more files it uses ([1:v] ...).
/// on_screen (with start and fps): frame n is the one on screen at start + n / fps, also when it began before `start`
/// (normally the first frame is the first one that begins there). So a clip read in two goes gives the frames it gives
/// in one, and a clip shorter than a frame still gives its one picture.
#[derive(Debug, Clone, Default)]
pub struct FrameOptions {
    pub fps: Option<f64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub start: Option<f64>,
    pub duration: Option<f64>,
    pub count: Option<u32>,
    pub graph: Option<String>,
    pub inputs: Vec<String>,
    pub on_screen: bool,
}

/// A video's frames as RGBA pixels, one at a time (memory stays small for long videos).
/// Stopping early (dropping the reader) stops ffmpeg too.
pub struct FrameReader {
    child: Child,
    stdout: ChildStdout,
    messages: Messages,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    start: f64,
    index: u64,
    // The most frames ffmpeg will give (FrameOptions.count): after the last one the reader stops by itself, without
    // waiting for the pipe to close.
    limit: Option<u64>,
    finished: bool,
}

/// ffmpeg's fps filter from time 0 on, where each frame is the one on screen at that moment, up to the last that has
/// begun when the clip ends. (Left alone it takes the nearest frame, which may begin later, and drops the last frame of a
/// clip that ends in the first half of a frame.) A frame may begin a millisecond late: file times are rounded.
pub fn fps_on_screen(fps: f64) -> String {
    format!("settb=AVTB,setpts=PTS-1000,fps={fps}:start_time=0:round=up:eof_action=pass,trim=start=0")
}

/// Read a video's frames (see `FrameOptions`).
pub fn read_frames(input: &str, options: &FrameOptions) -> Result<FrameReader> {
    let probed = probe(input)?;
    let Some(video) = probed.video() else { bail!("\"{input}\" has no picture.") };
    let width = match options.width {
        Some(w) => (js_round(f64::from(w) / 2.0) * 2.0) as u32,
        None => video.width,
    };
    let height = match (options.height, options.width) {
        (Some(h), _) => h,
        (None, Some(_)) => (js_round(f64::from(video.height) * f64::from(width) / f64::from(video.width) / 2.0) * 2.0) as u32,
        (None, None) => video.height,
    };
    // A frame of 0 bytes would never use up ffmpeg's output: the reader would give empty frames forever.
    if width == 0 || height == 0 {
        bail!("Frames of {width}x{height} pixels from \"{input}\" hold no picture: ask for at least 2 pixels each way.");
    }
    let fps = options.fps.unwrap_or_else(|| {
        let fps = video.fps();
        if fps > 0.0 { fps } else { 30.0 }
    });
    let scale = if options.height.is_some() {
        format!("scale={width}:{height}:force_original_aspect_ratio=increase,crop={width}:{height}")
    } else {
        format!("scale={width}:{height}")
    };
    let mut filters = Vec::new();
    // The frames before `start` come along (from the key frame before it, at times below 0) until fps has used them.
    let on_screen = options.fps.filter(|_| options.on_screen);
    if let Some(f) = on_screen {
        filters.push(fps_on_screen(f));
    }
    // HDR video is tone-mapped to SDR first, like every joEdit output (see bt709).
    let hdr = video.is_hdr() && options.graph.is_none();
    if hdr {
        filters.push(HDR_TO_SDR.to_string());
    }
    if let Some(f) = options.fps.filter(|_| on_screen.is_none()) {
        filters.push(format!("fps={f}"));
    }
    filters.push(scale);
    filters.push("format=rgba".to_string());
    let mut args = strings!["-hide_banner", "-loglevel", "error"];
    if on_screen.is_some() {
        args.push("-noaccurate_seek".to_string());
    }
    if let Some(start) = options.start.filter(|s| *s != 0.0) {
        args.extend(strings!["-ss", start]);
    }
    args.extend(strings!["-i", input]);
    for file in &options.inputs {
        args.extend(strings!["-i", file]);
    }
    if let Some(duration) = options.duration.filter(|d| *d != 0.0) {
        args.extend(strings!["-t", duration]);
    }
    if let Some(count) = options.count.filter(|c| *c != 0) {
        args.extend(strings!["-frames:v", count]);
    }
    match &options.graph {
        Some(graph) => {
            let graph = if video.is_hdr() { tone_map_graph(graph, &[0]) } else { graph.clone() };
            args.extend(strings!["-filter_complex", format!("{graph};[pre]{}[out]", filters.join(",")), "-map", "[out]"]);
        }
        // The same video stream probe described (a file can hold several; ffmpeg alone might pick another).
        None => args.extend(strings!["-map", format!("0:{}", video.index), "-vf", filters.join(",")]),
    }
    args.extend(strings!["-f", "rawvideo", "-"]);
    let (messages, stderr) = Messages::new()?;
    let mut command = Process::new(FFMPEG.as_str());
    command.args(reading_alpha(&args)).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(stderr);
    let mut child = spawn_safely(&mut command).map_err(|error| not_installed("ffmpeg", error))?;
    let stdout = child.stdout.take().context("ffmpeg gave no output")?;
    let limit = options.count.filter(|c| *c != 0).map(u64::from);
    Ok(FrameReader { child, stdout, messages, width, height, fps, start: options.start.unwrap_or(0.0), index: 0, limit, finished: false })
}

impl FrameReader {
    /// Read the next frame into `pixels` (resized to width * height * 4), reusing its memory: no new buffer per frame.
    /// Returns the frame's time in seconds, or None after the last frame.
    pub fn read_into(&mut self, pixels: &mut Vec<u8>) -> Result<Option<f64>> {
        if self.finished {
            return Ok(None);
        }
        if self.limit.is_some_and(|limit| self.index >= limit) {
            // Every frame asked for is here: ffmpeg ends by itself.
            self.finished = true;
            let status = self.child.wait()?;
            return if status.success() { Ok(None) } else { Err(anyhow!("ffmpeg failed: {}", self.messages.read().trim())) };
        }
        let size = self.width as usize * self.height as usize * 4;
        pixels.resize(size, 0);
        let mut filled = 0;
        while filled < size {
            match self.stdout.read(&mut pixels[filled..]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) => {
                    self.finished = true;
                    return Err(error.into());
                }
            }
        }
        if filled < size {
            // The end (a part-frame at the very end is dropped): report how ffmpeg finished.
            self.finished = true;
            return match self.child.wait() {
                Ok(status) if status.success() => Ok(None),
                _ => Err(anyhow!("ffmpeg failed: {}", self.messages.read().trim())),
            };
        }
        let time = self.start + self.index as f64 / self.fps;
        self.index += 1;
        Ok(Some(time))
    }

    /// Decode on another thread, up to `frames` frames ahead, so decoding overlaps your work on each frame (and the
    /// encoding, with `VideoWriter::behind`). Give finished frames' pixels back with `FramesAhead::recycle` to reuse
    /// their memory. Use it when the work per frame is real (GPU effects, drawing, AI); it changes nothing else.
    pub fn ahead(self, frames: usize) -> FramesAhead {
        let (width, height, fps) = (self.width, self.height, self.fps);
        let (send, receive) = std::sync::mpsc::sync_channel::<Result<Frame>>(frames.max(1));
        let (give_back, spares) = std::sync::mpsc::sync_channel::<Vec<u8>>(frames.max(1) + 2);
        let mut reader = self;
        std::thread::spawn(move || {
            loop {
                let mut pixels = spares.try_recv().unwrap_or_default();
                let frame = match reader.read_into(&mut pixels) {
                    Ok(Some(time)) => Ok(Frame { time, pixels, width, height }),
                    Ok(None) => break,
                    Err(error) => Err(error),
                };
                let failed = frame.is_err();
                if send.send(frame).is_err() || failed {
                    break; // nobody reads any more (the reader is dropped with ffmpeg), or ffmpeg failed
                }
            }
        });
        FramesAhead { frames: receive, spares: give_back, width, height, fps }
    }
}

impl Iterator for FrameReader {
    type Item = Result<Frame>;

    fn next(&mut self) -> Option<Result<Frame>> {
        let mut pixels = Vec::new();
        match self.read_into(&mut pixels) {
            Ok(Some(time)) => Some(Ok(Frame { time, pixels, width: self.width, height: self.height })),
            Ok(None) => None,
            Err(error) => Some(Err(error)),
        }
    }
}

/// Frames decoded ahead on another thread (see `FrameReader::ahead`). Iterate it like a FrameReader.
pub struct FramesAhead {
    frames: std::sync::mpsc::Receiver<Result<Frame>>,
    spares: std::sync::mpsc::SyncSender<Vec<u8>>,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
}

impl FramesAhead {
    /// Hand a used frame's pixels back, so a later frame is decoded into the same memory.
    pub fn recycle(&self, pixels: Vec<u8>) {
        let _ = self.spares.try_send(pixels);
    }
}

impl Iterator for FramesAhead {
    type Item = Result<Frame>;

    fn next(&mut self) -> Option<Result<Frame>> {
        self.frames.recv().ok()
    }
}

impl Drop for FrameReader {
    fn drop(&mut self) {
        // Stopped early (only part of the frames were wanted): stop ffmpeg too, or it waits forever.
        if !self.finished {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// One frame of a video at `time` seconds, as RGBA pixels (None if there is no frame there).
pub fn grab_frame(input: &str, time: f64, width: Option<u32>) -> Result<Option<Frame>> {
    let options = FrameOptions { start: Some(time), width, count: Some(1), ..Default::default() };
    read_frames(input, &options)?.next().transpose()
}

/// How `write_video` writes. audio: a sound file to mux in. Every frame is kept, however short the sound is.
/// audio_end: where the sound stops, in seconds (None: it plays to its end). The encoder settings come from the
/// output's extension (see `video_encoder`).
#[derive(Debug, Clone, Default)]
pub struct VideoOptions {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub audio: Option<String>,
    pub audio_end: Option<f64>,
    pub transparent: bool,
    pub draft: bool,
}

/// Writes RGBA frames into a video: `write(pixels)` for every frame, then `finish()`.
pub struct VideoWriter {
    child: Child,
    stdin: Option<ChildStdin>,
    messages: Messages,
}

/// Start writing a video.
pub fn write_video(output: &str, options: &VideoOptions) -> Result<VideoWriter> {
    let mut args = strings![
        "-hide_banner", "-loglevel", "error", "-y",
        "-f", "rawvideo", "-pix_fmt", "rgba", "-s", format!("{}x{}", options.width, options.height), "-r", options.fps, "-i", "-"
    ];
    let mut rest = Vec::new();
    if let Some(audio) = options.audio.as_ref().filter(|_| takes_audio(output)) {
        if let Some(end) = options.audio_end {
            rest.extend(strings!["-t", end]);
        }
        // Only the first sound track (iPhones add a second, spatial one that other tools can't play).
        rest.extend(strings!["-i", audio, "-map", "0:v", "-map", "1:a:0?"]);
        rest.extend(audio_encoder(output));
    }
    rest.extend(video_encoder(output, options.transparent, options.draft));
    rest.push(output.to_string());
    args.extend(bt709(&rest));
    let (messages, stderr) = Messages::new()?;
    let mut command = Process::new(FFMPEG.as_str());
    command.args(&args).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(stderr);
    let mut child = spawn_safely(&mut command).map_err(|error| not_installed("ffmpeg", error))?;
    let stdin = child.stdin.take();
    Ok(VideoWriter { child, stdin, messages })
}

impl VideoWriter {
    /// Add one frame (width * height * 4 bytes of RGBA).
    pub fn write(&mut self, pixels: &[u8]) -> Result<()> {
        let written = match self.stdin.as_mut() {
            Some(stdin) => stdin.write_all(pixels),
            None => Ok(()),
        };
        if written.is_err() {
            // The encoder stopped: say why.
            self.stdin = None;
            return self.wait();
        }
        Ok(())
    }

    /// Close the video and wait for the encoder to finish.
    pub fn finish(mut self) -> Result<()> {
        self.stdin = None;
        self.wait()
    }

    fn wait(&mut self) -> Result<()> {
        let status = self.child.wait()?;
        if !status.success() {
            bail!("ffmpeg failed: {}", self.messages.read().trim());
        }
        Ok(())
    }

    /// Encode on another thread: `write` hands a frame over and returns at once while up to `frames` frames wait,
    /// so making the next frame overlaps encoding this one. `spare` gives back memory of frames already written.
    pub fn behind(self, frames: usize) -> WriterBehind {
        let (send, receive) = std::sync::mpsc::sync_channel::<Vec<u8>>(frames.max(1));
        let (give_back, spares) = std::sync::mpsc::sync_channel::<Vec<u8>>(frames.max(1) + 2);
        let mut writer = self;
        let thread = std::thread::spawn(move || -> Result<()> {
            for pixels in receive {
                writer.write(&pixels)?;
                let _ = give_back.try_send(pixels);
            }
            writer.finish()
        });
        WriterBehind { frames: Some(send), spares, thread: Some(thread) }
    }
}

/// A VideoWriter encoding on its own thread (see `VideoWriter::behind`): `write` every frame, then `finish`.
pub struct WriterBehind {
    frames: Option<std::sync::mpsc::SyncSender<Vec<u8>>>,
    spares: std::sync::mpsc::Receiver<Vec<u8>>,
    thread: Option<JoinHandle<Result<()>>>,
}

impl WriterBehind {
    /// Add one frame (width * height * 4 bytes of RGBA). Fails with the encoder's reason if it stopped.
    pub fn write(&mut self, pixels: Vec<u8>) -> Result<()> {
        let sent = self.frames.as_ref().is_some_and(|frames| frames.send(pixels).is_ok());
        if !sent {
            self.frames = None;
            return self.wait();
        }
        Ok(())
    }

    /// Memory for the next frame: a written frame's pixels when one is free (its old content is left in it), or new.
    pub fn spare(&self, size: usize) -> Vec<u8> {
        let mut pixels = self.spares.try_recv().unwrap_or_default();
        pixels.resize(size, 0);
        pixels
    }

    /// Close the video and wait for the encoder to finish.
    pub fn finish(mut self) -> Result<()> {
        self.frames = None;
        self.wait()
    }

    fn wait(&mut self) -> Result<()> {
        match self.thread.take().map(JoinHandle::join) {
            Some(Ok(result)) => result,
            Some(Err(_)) => bail!("The video encoder thread crashed."),
            None => bail!("The video was already finished."),
        }
    }
}

impl Drop for WriterBehind {
    fn drop(&mut self) {
        self.frames = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for VideoWriter {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            self.stdin = None;
            let _ = self.child.wait();
        }
    }
}

/// True if an output file can hold sound next to its picture: video files can; .gif and still pictures cannot (an
/// ffmpeg command that maps sound into them fails), so leave the sound out for those (no -map of it, or -an).
pub fn takes_audio(output: &str) -> bool {
    has_extension(output, VIDEO_FILES)
}

/// The sound encoder for a video file: Opus for .webm (the only kind WebM takes besides Vorbis), uncompressed for
/// working copies (.mkv: the sound is compressed once, in the finished file), AAC for .mp4/.mov and the rest.
pub fn audio_encoder(output: &str) -> Vec<String> {
    match extension(output).as_str() {
        "webm" => strings!["-c:a", "libopus", "-b:a", "160k"],
        "mkv" => strings!["-c:a", "pcm_s16le"],
        _ => strings!["-c:a", "aac", "-b:a", "192k"],
    }
}

/// Encoder settings for an output file. Transparent .mov is ProRes 4444, transparent .webm is VP9 with alpha;
/// .gif makes its own palette; everything else is H.264 (draft: fast and small; else high quality).
/// .mkv is a working copy for more editing (movie render's scenes): near-lossless and about 6x faster to write.
pub fn video_encoder(output: &str, transparent: bool, draft: bool) -> Vec<String> {
    let kind = output.rsplit('.').next().unwrap_or("").to_lowercase();
    match kind.as_str() {
        "gif" => return strings!["-vf", "split[a][b];[a]palettegen[p];[b][p]paletteuse", "-loop", "0"],
        "mov" if transparent => return strings!["-c:v", "prores_ks", "-profile:v", "4444", "-pix_fmt", "yuva444p10le"],
        // row-mt and cpu-used 4: libvpx's own defaults are its slowest (3.5x slower for the same size).
        "webm" => {
            let pix_fmt = if transparent { "yuva420p" } else { "yuv420p" };
            return strings!["-c:v", "libvpx-vp9", "-b:v", "0", "-crf", "30", "-row-mt", "1", "-cpu-used", "4", "-deadline", "good", "-pix_fmt", pix_fmt];
        }
        "png" => return strings!["-frames:v", "1"],
        _ => {}
    }
    let (preset, crf) = if draft { ("ultrafast", "28") } else if kind == "mkv" { ("ultrafast", "8") } else { (FINAL_PRESET, FINAL_CRF) };
    let mut h264 = strings!["-c:v", "libx264", "-pix_fmt", "yuv420p", "-preset", preset, "-crf", crf];
    // faststart lets a video start playing on the web before it has fully downloaded.
    if matches!(kind.as_str(), "mp4" | "m4v" | "mov") {
        h264.extend(strings!["-movflags", "+faststart"]);
    }
    h264
}

// ---------- Pictures ----------
// A picture in memory is an `image::RgbaImage`: RGBA pixels, 4 bytes each, row after row (the same layout as frames).

const NOT_PICTURES: &[&str] = &["mp4", "mov", "m4v", "webm", "mkv", "avi", "mp3", "wav", "m4a", "aac", "flac", "ogg", "opus"];

/// Open a picture as RGBA, turned upright (phone photos store their rotation separately).
/// Formats the image library cannot read (iPhone .heic, some .avif ...) are decoded by ffmpeg first.
pub fn open_picture(input: &str) -> Result<RgbaImage> {
    require_file(input)?;
    if has_extension(input, NOT_PICTURES) {
        bail!(
            "\"{input}\" is a video or sound file, not a picture. Use the video commands (same names), or take a still first: {CLI} video frame <video> still.png --time S"
        );
    }
    // SVG drawings are drawn at their own size (relative pictures inside them load from the SVG's folder).
    if has_extension(input, &["svg", "svgz"]) {
        return svg_picture(&fs::read(input)?, Path::new(input).parent());
    }
    if !has_extension(input, &["heic", "heif"])
        && let Ok(picture) = decode_picture(input)
    {
        return Ok(picture);
    }
    // ffmpeg keeps the picture's color profile in the PNG it hands over, so its colors are converted too.
    let png = run_bytes("ffmpeg", &["-hide_banner", "-loglevel", "error", "-i", input, "-frames:v", "1", "-f", "image2pipe", "-c:v", "png", "-"])?;
    picture_from_bytes(&png)
}

/// True if these bytes are an SVG drawing (text starting with <svg or <?xml, or gzipped .svgz).
pub fn is_svg(bytes: &[u8]) -> bool {
    let text = String::from_utf8_lossy(&bytes[..bytes.len().min(512)]);
    let text = text.trim_start_matches('\u{feff}').trim_start();
    text.starts_with("<svg") || (text.starts_with("<?xml") && text.contains("<svg")) || bytes.starts_with(&[0x1f, 0x8b])
}

/// Draw an SVG at its own size (resvg). folder: where relative pictures inside it are. joEdit's fonts are
/// available to its text, with the system's.
pub fn svg_picture(bytes: &[u8], folder: Option<&Path>) -> Result<RgbaImage> {
    svg_picture_sized(bytes, folder, None)
}

/// Draw an SVG at a size of its own choosing, `Some((width, height))` in pixels: a vector stays sharp however big it
/// is drawn (scaling the picture of its own size up blurs it). The drawing is stretched to fill that size, so pass
/// a size with the SVG's own shape to keep it (`svg_size` gives it). None = its own size.
pub fn svg_picture_sized(bytes: &[u8], folder: Option<&Path>, size: Option<(u32, u32)>) -> Result<RgbaImage> {
    use resvg::{tiny_skia, usvg};
    static FONTS_FOR_SVG: LazyLock<Arc<usvg::fontdb::Database>> = LazyLock::new(|| {
        let mut fonts = usvg::fontdb::Database::new();
        fonts.load_system_fonts();
        for (file, _) in FONT_FAMILIES {
            fonts.load_font_data(font_bytes(file).unwrap_or_default().to_vec());
        }
        fonts.set_sans_serif_family("Inter");
        Arc::new(fonts)
    });
    let options = usvg::Options { resources_dir: folder.map(Path::to_path_buf), font_family: "Inter".into(), fontdb: FONTS_FOR_SVG.clone(), ..Default::default() };
    let tree = usvg::Tree::from_data(bytes, &options).map_err(|error| anyhow!("Could not read the SVG: {error}"))?;
    let own = tree.size();
    let (width, height) = size.unwrap_or((own.to_int_size().width(), own.to_int_size().height()));
    let mut pixmap = tiny_skia::Pixmap::new(width, height).context("The SVG has no size.")?;
    let scale = tiny_skia::Transform::from_scale(width as f32 / own.width(), height as f32 / own.height());
    resvg::render(&tree, scale, &mut pixmap.as_mut());
    // tiny-skia keeps premultiplied colors; pictures here are not premultiplied.
    let pixels = pixmap.pixels().iter().flat_map(|p| {
        let c = p.demultiply();
        [c.red(), c.green(), c.blue(), c.alpha()]
    });
    RgbaImage::from_raw(width, height, pixels.collect()).context("Could not read the SVG's pixels.")
}

/// An SVG's own size in pixels (rounded), without drawing it.
pub fn svg_size(bytes: &[u8]) -> Result<(u32, u32)> {
    let tree = resvg::usvg::Tree::from_data(bytes, &resvg::usvg::Options::default()).map_err(|error| anyhow!("Could not read the SVG: {error}"))?;
    let size = tree.size().to_int_size();
    Ok((size.width(), size.height()))
}

/// A picture from a file's bytes (PNG, JPEG, WebP, GIF, SVG ...), like `open_picture` for data in memory.
pub fn picture_from_bytes(bytes: &[u8]) -> Result<RgbaImage> {
    if is_svg(bytes) {
        return svg_picture(bytes, None);
    }
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?;
    reader.no_limits();
    decode_upright_srgb(reader).map_err(|error| anyhow!("Could not read the picture: {error}"))
}

fn decode_picture(input: &str) -> Result<RgbaImage> {
    let mut reader = image::ImageReader::open(input)?.with_guessed_format()?;
    reader.no_limits();
    decode_upright_srgb(reader)
}

// Decode a picture, turned upright and with its colors in sRGB (see `to_srgb`).
fn decode_upright_srgb<R: std::io::BufRead + std::io::Seek>(reader: image::ImageReader<R>) -> Result<RgbaImage> {
    use image::ImageDecoder;
    let mut decoder = reader.into_decoder()?;
    let orientation = decoder.orientation()?;
    let profile = decoder.icc_profile().ok().flatten();
    let mut picture = image::DynamicImage::from_decoder(decoder)?;
    picture.apply_orientation(orientation);
    let mut picture = picture.to_rgba8();
    if let Some(profile) = profile {
        to_srgb(&mut picture, &profile);
    }
    Ok(picture)
}

/// Convert a picture's colors from its embedded color profile (ICC: Display P3 from iPhones and newer cameras,
/// Adobe RGB, ProPhoto ...) to sRGB, the colors joEdit works in and saves (pictures are saved without a profile,
/// which every viewer reads as sRGB). sRGB pictures, and profiles that are not RGB (CMYK, gray), are left as they are.
pub fn to_srgb(picture: &mut RgbaImage, icc: &[u8]) {
    use moxcms::{ColorProfile, DataColorSpace, Layout, TransformOptions};
    let Ok(profile) = ColorProfile::new_from_slice(icc) else { return };
    if profile.color_space != DataColorSpace::Rgb {
        return;
    }
    let srgb = ColorProfile::new_srgb();
    let close = |a: moxcms::Xyzd, b: moxcms::Xyzd| (a.x - b.x).abs() < 0.002 && (a.y - b.y).abs() < 0.002 && (a.z - b.z).abs() < 0.002;
    let same_colors = close(profile.red_colorant, srgb.red_colorant) && close(profile.green_colorant, srgb.green_colorant) && close(profile.blue_colorant, srgb.blue_colorant);
    if same_colors && format!("{:?}", profile.description).contains("sRGB") {
        return;
    }
    let Ok(transform) = profile.create_transform_8bit(Layout::Rgba, &srgb, Layout::Rgba, TransformOptions::default()) else { return };
    let source = picture.as_raw().clone();
    let _ = transform.transform(&source, picture.as_mut());
}

/// Save a picture in the format of the output's extension. quality: 1..100 for jpg, webp and avif (0 = default).
/// Formats the image library cannot write well (lossy .webp, .bmp ...) are written by ffmpeg.
pub fn save_picture(picture: &RgbaImage, output: &str, quality: u32) -> Result<()> {
    use image::ImageEncoder;
    let kind = output.rsplit('.').next().unwrap_or("").to_lowercase();
    let file = || -> Result<std::io::BufWriter<fs::File>> { Ok(std::io::BufWriter::new(fs::File::create(output)?)) };
    let (width, height) = picture.dimensions();
    match kind.as_str() {
        "jpg" | "jpeg" => {
            // JPEG has no see-through: flatten onto white.
            let flat = image::RgbImage::from_fn(width, height, |x, y| {
                let [r, g, b, a] = picture.get_pixel(x, y).0;
                let over = |c: u8| ((u32::from(c) * u32::from(a) + 255 * (255 - u32::from(a)) + 127) / 255) as u8;
                image::Rgb([over(r), over(g), over(b)])
            });
            let quality = if quality == 0 { 90 } else { quality.min(100) } as u8;
            image::codecs::jpeg::JpegEncoder::new_with_quality(file()?, quality).encode_image(&flat)?;
        }
        "png" => image::codecs::png::PngEncoder::new(file()?).write_image(picture, width, height, image::ExtendedColorType::Rgba8)?,
        "avif" => {
            let quality = if quality == 0 { 60 } else { quality.min(100) } as u8;
            image::codecs::avif::AvifEncoder::new_with_speed_quality(file()?, 6, quality).write_image(picture, width, height, image::ExtendedColorType::Rgba8)?;
        }
        "tif" | "tiff" => picture.save_with_format(output, image::ImageFormat::Tiff)?,
        "gif" => picture.save_with_format(output, image::ImageFormat::Gif)?,
        "webp" => write_webp(picture, output, quality)?,
        _ => with_temp_dir(|folder| {
            let png = file_in(folder, "picture.png");
            picture.save_with_format(&png, image::ImageFormat::Png)?;
            ffmpeg(&strings!["-i", png, "-frames:v", 1, output])
        })?,
    }
    Ok(())
}

/// Save a picture as a lossy .webp with libwebp (the encoder and settings of `cwebp -q 90`, with its SIMD code,
/// about 20x faster than the bundled ffmpeg's). quality: 1..100 (0 = 90). See-through pictures keep their alpha.
pub fn write_webp(picture: &RgbaImage, output: &str, quality: u32) -> Result<()> {
    let (width, height) = picture.dimensions();
    let quality = if quality == 0 { 90 } else { quality.min(100) } as f32;
    let encoded = if picture.pixels().any(|p| p.0[3] < 255) {
        webp::Encoder::from_rgba(picture.as_raw(), width, height).encode(quality)
    } else {
        let rgb: Vec<u8> = picture.as_raw().chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect();
        webp::Encoder::from_rgb(&rgb, width, height).encode(quality)
    };
    fs::write(output, &*encoded).with_context(|| format!("Could not write {output}."))
}

// ---------- Drawing (Skia) ----------
// Skia draws text, titles, captions and labels natively: fast, with color emoji, strokes and shadows.
// A canvas is a `skia_safe::Surface` (RGBA, premultiplied); draw on `surface.canvas()`.

/// The fonts built into joEdit (from lib/libs/fonts, SIL Open Font License), with their licenses: (file, bytes).
pub const FONT_FILES: &[(&str, &[u8])] = &[
    ("Inter.ttf", include_bytes!("../libs/fonts/Inter.ttf")),
    ("Montserrat.ttf", include_bytes!("../libs/fonts/Montserrat.ttf")),
    ("BebasNeue.ttf", include_bytes!("../libs/fonts/BebasNeue.ttf")),
    ("PlayfairDisplay.ttf", include_bytes!("../libs/fonts/PlayfairDisplay.ttf")),
    ("JetBrainsMono.ttf", include_bytes!("../libs/fonts/JetBrainsMono.ttf")),
    ("OFL-inter.txt", include_bytes!("../libs/fonts/OFL-inter.txt")),
    ("OFL-montserrat.txt", include_bytes!("../libs/fonts/OFL-montserrat.txt")),
    ("OFL-bebasneue.txt", include_bytes!("../libs/fonts/OFL-bebasneue.txt")),
    ("OFL-playfairdisplay.txt", include_bytes!("../libs/fonts/OFL-playfairdisplay.txt")),
    ("OFL-jetbrainsmono.txt", include_bytes!("../libs/fonts/OFL-jetbrainsmono.txt")),
];

/// A built-in font file's bytes ("Inter.ttf").
pub fn font_bytes(file: &str) -> Option<&'static [u8]> {
    FONT_FILES.iter().find(|(name, _)| *name == file).map(|(_, bytes)| *bytes)
}

/// joEdit's fonts as files (libs/fonts), for what needs a path: HTML pages and Blender. They are written from the
/// built-in fonts the first time (no download), and again if one is missing or changed.
pub fn fonts_folder() -> Result<PathBuf> {
    for (file, bytes) in FONT_FILES {
        write_if_changed(&FONTS.join(file), bytes)?;
    }
    Ok(FONTS.clone())
}

/// Write a file unless it already holds exactly these bytes (answers whether it wrote). It is written whole under
/// another name first, so nobody reading it ever sees half a file.
pub fn write_if_changed(path: &Path, bytes: &[u8]) -> Result<bool> {
    if fs::read(path).is_ok_and(|have| have == bytes) {
        return Ok(false);
    }
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let part = with_suffix(path, &format!(".{}.part", random_id(6)));
    fs::write(&part, bytes)?;
    put_in_place(&part, path)?;
    Ok(true)
}

/// Font family names for the font files built into joEdit (FONT_FILES).
pub const FONT_FAMILIES: &[(&str, &str)] = &[
    ("Inter.ttf", "Inter"),
    ("Montserrat.ttf", "Montserrat"),
    ("BebasNeue.ttf", "Bebas Neue"),
    ("PlayfairDisplay.ttf", "Playfair Display"),
    ("JetBrainsMono.ttf", "JetBrains Mono"),
];

/// Inter's shapes for big text.
pub const INTER_DISPLAY: &str = "Inter Display";

thread_local! {
    // joEdit's fonts (and any a drawing registers), and the collection Skia's text looks fonts up in.
    static FONTS_IN_USE: (TypefaceFontProvider, FontCollection) = make_font_collection();
}

/// Skia's fonts: joEdit's fonts under their family names, then the system's (for emoji and other scripts).
pub fn font_collection() -> FontCollection {
    FONTS_IN_USE.with(|fonts| fonts.1.clone())
}

// Add a typeface under a family name. Variable fonts (Inter, Montserrat …) hold every weight in one file:
// they get one instance per weight, so weight 800 draws bold instead of the file's default weight. "Inter Display" is
// Inter in the shapes it has for big sizes (its optical size axis).
fn register_family(provider: &mut TypefaceFontProvider, typeface: skia_safe::Typeface, family: &str) {
    use skia_safe::font_arguments::variation_position::Coordinate;
    let weight = skia_safe::FourByteTag::from_chars('w', 'g', 'h', 't');
    let axes = typeface.variation_design_parameters().unwrap_or_default();
    let optical = axes.iter().find(|a| family == INTER_DISPLAY && a.tag == skia_safe::FourByteTag::from_chars('o', 'p', 's', 'z')).map(|a| Coordinate { axis: a.tag, value: a.max });
    let axis = axes.into_iter().find(|a| a.tag == weight);
    match axis {
        Some(axis) => {
            for w in (100..=900).step_by(100) {
                let value = (w as f32).clamp(axis.min, axis.max);
                let coordinates: Vec<Coordinate> = [Coordinate { axis: weight, value }].into_iter().chain(optical).collect();
                let position = skia_safe::font_arguments::VariationPosition { coordinates: &coordinates };
                let arguments = skia_safe::FontArguments::new().set_variation_design_position(position);
                if let Some(instance) = typeface.clone_with_arguments(&arguments) {
                    provider.register_typeface(instance, Some(family));
                }
            }
        }
        None => {
            provider.register_typeface(typeface, Some(family));
        }
    }
}

fn make_font_collection() -> (TypefaceFontProvider, FontCollection) {
    let system = FontMgr::new();
    let mut own = TypefaceFontProvider::new();
    for (file, family) in FONT_FAMILIES {
        if let Some(bytes) = font_bytes(file)
            && let Some(typeface) = system.new_from_data(skia_safe::Data::new_copy(bytes), None)
        {
            if *family == "Inter" {
                register_family(&mut own, typeface.clone(), INTER_DISPLAY);
            }
            register_family(&mut own, typeface, family);
        }
    }
    let mut collection = FontCollection::new();
    collection.set_asset_font_manager(Some(own.clone().into()));
    collection.set_default_font_manager(system, None);
    (own, collection)
}

/// Make a font (the bytes of a .ttf, .otf or .woff2 file) usable by Skia text under a family name
/// (default: the font's own name). Returns the family name.
pub fn register_font(bytes: &[u8], family: Option<&str>) -> Result<String> {
    let typeface = FontMgr::new().new_from_data(skia_safe::Data::new_copy(bytes), None).context("That is not a font file Skia can read.")?;
    let family = family.filter(|f| !f.is_empty()).map(str::to_string).unwrap_or_else(|| typeface.family_name());
    FONTS_IN_USE.with(|(provider, collection)| {
        register_family(&mut provider.clone(), typeface, &family);
        // The collection remembers what it looked up before: forget it, so the new font is found.
        collection.clone().clear_caches();
    });
    Ok(family)
}

/// True if Skia text can find this font family (joEdit's fonts, registered ones and the system's; the CSS generic
/// names count too). Skia quietly draws with its default font when a family is missing.
pub fn has_font(family: &str) -> bool {
    let wanted = family.trim().to_lowercase();
    if ["sans-serif", "serif", "monospace", "system-ui", "cursive", "fantasy"].contains(&wanted.as_str()) {
        return true;
    }
    static KNOWN: LazyLock<Mutex<HashMap<String, bool>>> = LazyLock::new(Default::default);
    if let Some(found) = KNOWN.lock().unwrap_or_else(|e| e.into_inner()).get(&wanted) {
        return *found;
    }
    let mut collection = font_collection();
    let found = collection.find_typefaces(&[family], FontStyle::normal()).into_iter().next();
    let fallback = collection.find_typefaces(&["joEdit no such font"], FontStyle::normal()).into_iter().next();
    let found = found.is_some_and(|found| found.family_name().to_lowercase() == wanted || fallback.is_none_or(|f| f.unique_id() != found.unique_id()));
    // Fonts registered later (canvas modules) are found then: only "found" is remembered for good.
    if found {
        KNOWN.lock().unwrap_or_else(|e| e.into_inner()).insert(wanted, true);
    }
    found
}

static WARNINGS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Tell the person something went differently than asked without failing (a missing font, a size rounded ...).
/// run_cli adds every warning to the command's answer under "warnings" (each one once), and it is printed on stderr.
pub fn warn(text: &str) {
    let mut warnings = WARNINGS.lock().unwrap_or_else(|e| e.into_inner());
    if !warnings.iter().any(|w| w == text) {
        eprintln!("Warning: {text}");
        warnings.push(text.to_string());
    }
}

/// A see-through canvas of this size.
pub fn new_surface(width: u32, height: u32) -> Result<Surface> {
    let info = skia_safe::ImageInfo::new((width as i32, height as i32), skia_safe::ColorType::RGBA8888, skia_safe::AlphaType::Premul, None);
    skia_safe::surfaces::raster(&info, None, None).with_context(|| format!("Could not make a {width}x{height} canvas."))
}

/// A canvas holding RGBA pixels (like putImageData).
pub fn surface_from_pixels(pixels: &[u8], width: u32, height: u32) -> Result<Surface> {
    let mut surface = new_surface(width, height)?;
    if pixels.len() != width as usize * height as usize * 4 {
        bail!("Wrong pixel count for the canvas.");
    }
    // Written straight in (Skia premultiplies on the way): no copy of the frame on the side.
    let info = skia_safe::ImageInfo::new((width as i32, height as i32), skia_safe::ColorType::RGBA8888, skia_safe::AlphaType::Unpremul, None);
    if !surface.canvas().write_pixels(&info, pixels, width as usize * 4, (0, 0)) {
        bail!("Could not put the pixels on the canvas.");
    }
    Ok(surface)
}

/// Draw on a frame's RGBA pixels in place (layers, labels, overlays on video). An opaque frame (every video frame)
/// is drawn on directly, with no copies; a see-through one goes through a canvas and back.
pub fn draw_on_frame(pixels: &mut [u8], width: u32, height: u32, draw: impl FnOnce(&Canvas)) -> Result<()> {
    if pixels.len() != width as usize * height as usize * 4 {
        bail!("Wrong pixel count for the frame.");
    }
    if pixels.chunks_exact(4).all(|p| p[3] == 255) {
        // Opaque pixels are the same premultiplied or not, so Skia can draw on them where they are.
        let info = skia_safe::ImageInfo::new((width as i32, height as i32), skia_safe::ColorType::RGBA8888, skia_safe::AlphaType::Premul, None);
        let mut surface = skia_safe::surfaces::wrap_pixels(&info, pixels, width as usize * 4, None).context("Could not draw on the frame.")?;
        draw(surface.canvas());
        return Ok(());
    }
    let mut surface = surface_from_pixels(pixels, width, height)?;
    draw(surface.canvas());
    let info = skia_safe::ImageInfo::new((width as i32, height as i32), skia_safe::ColorType::RGBA8888, skia_safe::AlphaType::Unpremul, None);
    surface.read_pixels(&info, pixels, width as usize * 4, (0, 0));
    Ok(())
}

/// A canvas's pixels as RGBA, not premultiplied (like getImageData).
pub fn surface_pixels(surface: &mut Surface) -> Vec<u8> {
    let (width, height) = (surface.width(), surface.height());
    let info = skia_safe::ImageInfo::new((width, height), skia_safe::ColorType::RGBA8888, skia_safe::AlphaType::Unpremul, None);
    let mut pixels = vec![0u8; width as usize * height as usize * 4];
    surface.read_pixels(&info, &mut pixels, width as usize * 4, (0, 0));
    pixels
}

/// A canvas holding a picture file (any format `open_picture` reads). Its size is surface.width()/height().
pub fn picture_canvas(input: &str) -> Result<Surface> {
    let picture = open_picture(input)?;
    surface_from_pixels(picture.as_raw(), picture.width(), picture.height())
}

/// A Skia image of a picture in memory (to draw it onto a canvas).
pub fn skia_image(picture: &RgbaImage) -> Result<skia_safe::Image> {
    let (width, height) = picture.dimensions();
    let info = skia_safe::ImageInfo::new((width as i32, height as i32), skia_safe::ColorType::RGBA8888, skia_safe::AlphaType::Unpremul, None);
    skia_safe::images::raster_from_data(&info, skia_safe::Data::new_copy(picture.as_raw()), width as usize * 4).context("Could not make a Skia image.")
}

/// Load a picture file as a Skia image (TypeScript's loadImage).
pub fn load_image(path: &str) -> Result<skia_safe::Image> {
    skia_image(&open_picture(path)?)
}

/// Save a canvas as a picture file (any format: png, jpg, webp, avif ...). quality: see `save_picture`.
pub fn save_canvas(surface: &mut Surface, output: &str, quality: u32) -> Result<()> {
    let (width, height) = (surface.width() as u32, surface.height() as u32);
    let picture = RgbaImage::from_raw(width, height, surface_pixels(surface)).context("Could not read the canvas.")?;
    save_picture(&picture, output, quality)
}

/// A font weight: a number (100..900) or a name ("bold", "normal").
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Weight {
    Number(f64),
    Name(String),
}

impl Weight {
    /// As a number: "bold" → 700, "normal" → 400, "600" → 600.
    pub fn value(&self) -> i32 {
        match self {
            Weight::Number(n) => *n as i32,
            Weight::Name(name) => match name.trim() {
                "bold" | "bolder" => 700,
                "normal" | "lighter" => 400,
                other => other.parse().unwrap_or(700),
            },
        }
    }
}

/// How text looks. Every field is optional (JSON uses the same camelCase names as before).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextStyle {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<f64>, // font size in pixels (default 48)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font: Option<String>, // font family, e.g. "Inter", "Bebas Neue", "Georgia" (default Inter)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weight: Option<Weight>, // 100..900 or "bold" (default 700)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub italic: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>, // fill color (default white)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stroke: Option<String>, // outline color
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stroke_width: Option<f64>, // outline thickness in pixels (default size / 8)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shadow: Option<f64>, // soft shadow blur in pixels
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shadow_color: Option<String>, // default half-black
    #[serde(rename = "box", skip_serializing_if = "Option::is_none")]
    pub box_color: Option<String>, // color of a rounded box behind the text, e.g. "#000000AA"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub padding: Option<f64>, // space inside the box (default size / 3)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub align: Option<String>, // "left" | "center" | "right"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_width: Option<f64>, // wrap lines longer than this
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line_height: Option<f64>, // line spacing as a multiple of size (default 1.2)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub letter_spacing: Option<f64>, // extra pixels between letters
}

/// The text style flags of picture text and video text, and how they become a TextStyle.
pub const TEXT_FLAGS: &str = "[--size 32] [--color white] [--font Inter] [--weight 700] [--stroke black] [--stroke-width N] [--shadow N] [--box \"#000000AA\"] [--align left|center|right] [--max-width N]";

pub fn text_style(a: &Args, size: f64) -> Result<TextStyle> {
    Ok(TextStyle {
        size: Some(a.number("size")?.unwrap_or(size)),
        color: a.flag_string("color"),
        font: a.flag_string("font"),
        weight: a.flag_string("weight").map(Weight::Name),
        stroke: a.flag_string("stroke"),
        stroke_width: a.number("stroke-width")?,
        shadow: a.number("shadow")?,
        box_color: a.flag_string("box"),
        align: a.flag_string("align"),
        max_width: a.number("max-width")?,
        ..Default::default()
    })
}

/// A measured block of text: its size (with box padding) and its lines after wrapping.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct TextBlock {
    pub width: f64,
    pub height: f64,
    pub lines: Vec<String>,
}

/// The width and height of something drawn.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Size {
    pub width: f64,
    pub height: f64,
}

// One line of text as a Skia paragraph in this style (paint: fill or stroke).
fn line_paragraph(text: &str, style: &TextStyle, paint: Option<&Paint>, shadow: Option<TextShadow>) -> skia_safe::textlayout::Paragraph {
    let mut text_style = skia_safe::textlayout::TextStyle::new();
    let family = style.font.clone().unwrap_or_else(|| "Inter".to_string());
    if !has_font(&family) {
        let own: Vec<&str> = FONT_FAMILIES.iter().map(|(_, name)| *name).collect();
        warn(&format!("The font \"{family}\" is not installed, so Inter was used. joEdit's fonts: {}.", own.join(", ")));
    }
    text_style.set_font_families(&[family.as_str(), "Inter"]);
    text_style.set_font_size(style.size.unwrap_or(48.0) as f32);
    let weight = style.weight.as_ref().map(Weight::value).unwrap_or(700);
    let slant = if style.italic == Some(true) { skia_safe::font_style::Slant::Italic } else { skia_safe::font_style::Slant::Upright };
    text_style.set_font_style(FontStyle::new(weight.into(), skia_safe::font_style::Width::NORMAL, slant));
    text_style.set_letter_spacing(style.letter_spacing.unwrap_or(0.0) as f32);
    if let Some(paint) = paint {
        text_style.set_foreground_paint(paint);
    }
    if let Some(shadow) = shadow {
        text_style.add_shadow(shadow);
    }
    let mut paragraph_style = ParagraphStyle::new();
    paragraph_style.set_text_style(&text_style);
    // Arabic, Hebrew ... read right to left: the words of a line go in that order. Lines are placed by joEdit, so
    // the paragraph itself stays left-aligned.
    if is_right_to_left(text) {
        paragraph_style.set_text_direction(skia_safe::textlayout::TextDirection::RTL);
    }
    paragraph_style.set_text_align(skia_safe::textlayout::TextAlign::Left);
    let mut builder = ParagraphBuilder::new(&paragraph_style, font_collection());
    builder.push_style(&text_style);
    builder.add_text(text);
    let mut paragraph = builder.build();
    paragraph.layout(f32::INFINITY);
    paragraph
}

/// How wide one line of text is in a style (TypeScript's setFont + ctx.measureText(text).width).
pub fn text_width(text: &str, style: &TextStyle) -> f64 {
    if text.is_empty() {
        return 0.0;
    }
    f64::from(line_paragraph(text, style, None, None).max_intrinsic_width())
}

/// True if text reads right to left: its first letter is Hebrew, Arabic, Syriac, Thaana or N'Ko.
pub fn is_right_to_left(text: &str) -> bool {
    text.chars()
        .find(|c| c.is_alphabetic())
        .is_some_and(|c| matches!(u32::from(c), 0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF | 0x10800..=0x10FFF | 0x1E800..=0x1EFFF))
}

// Split text into lines that fit maxWidth. Lines break between words; a word wider than maxWidth on its own (a long
// name, or Chinese and Japanese, written without spaces) is broken between letters.
fn wrap_lines(text: &str, style: &TextStyle) -> Vec<String> {
    let mut lines = Vec::new();
    for paragraph in text.split('\n') {
        let Some(max_width) = style.max_width.filter(|w| *w != 0.0) else {
            lines.push(paragraph.to_string());
            continue;
        };
        let mut line = String::new();
        for word in paragraph.split(' ') {
            let next = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
            if text_width(&next, style) <= max_width {
                line = next;
                continue;
            }
            if !line.is_empty() {
                lines.push(std::mem::take(&mut line));
            }
            if text_width(word, style) <= max_width {
                line = word.to_string();
                continue;
            }
            // Too wide alone: as many letters per line as fit (at least one).
            for letter in word.chars() {
                let longer = format!("{line}{letter}");
                if !line.is_empty() && text_width(&longer, style) > max_width {
                    lines.push(std::mem::replace(&mut line, letter.to_string()));
                } else {
                    line = longer;
                }
            }
        }
        lines.push(line);
    }
    lines
}

/// The size of a block of text (with its box padding) before drawing it.
pub fn measure_text(text: &str, style: &TextStyle) -> TextBlock {
    let size = style.size.unwrap_or(48.0);
    let lines = wrap_lines(text, style);
    let pad = if style.box_color.is_some() { style.padding.unwrap_or(size / 3.0) } else { 0.0 };
    let stroke = if style.stroke.is_some() { style.stroke_width.unwrap_or(size / 8.0) } else { 0.0 };
    let widest = lines.iter().map(|line| text_width(line, style)).fold(f64::NEG_INFINITY, f64::max);
    let width = widest + 2.0 * pad + stroke;
    let height = (lines.len() as f64 - 1.0) * size * style.line_height.unwrap_or(1.2) + size * 1.15 + 2.0 * pad + stroke;
    TextBlock { width, height, lines }
}

/// Draw a block of text. (x, y) is the top of the block, and its left edge, centre or right edge
/// depending on align. Returns the block's size.
pub fn draw_text(canvas: &Canvas, text: &str, x: f64, y: f64, style: &TextStyle) -> Result<Size> {
    let size = style.size.unwrap_or(48.0);
    let align = style.align.as_deref().unwrap_or("left");
    let TextBlock { width, height, lines } = measure_text(text, style);
    let left = match align {
        "center" => x - width / 2.0,
        "right" => x - width,
        _ => x,
    };
    let pad = if style.box_color.is_some() { style.padding.unwrap_or(size / 3.0) } else { 0.0 };
    let stroke_width = if style.stroke.is_some() { style.stroke_width.unwrap_or(size / 8.0) } else { 0.0 };
    if let Some(box_color) = &style.box_color {
        let mut paint = Paint::default();
        paint.set_anti_alias(true).set_color(parse_color(box_color)?);
        let radius = pad.min(size / 3.0) as f32;
        let rect = skia_safe::Rect::from_xywh(left as f32, y as f32, width as f32, height as f32);
        canvas.draw_round_rect(rect, radius, radius, &paint);
    }
    let anchor = match align {
        "center" => left + width / 2.0,
        "right" => left + width - pad - stroke_width / 2.0,
        _ => left + pad + stroke_width / 2.0,
    };
    let fill = parse_color(style.color.as_deref().unwrap_or("#FFFFFF"))?;
    let shadow_color = parse_color(style.shadow_color.as_deref().unwrap_or("rgba(0,0,0,0.8)"))?;
    // A drop shadow a little below the text (about 4% of the size), dark enough to read on bright footage.
    // It goes with the first thing drawn only, so it is not doubled (canvas blur ≈ 2 × sigma).
    let drop = (size * 0.04).max(1.0) as f32;
    let shadow = style.shadow.filter(|s| *s > 0.0).map(|blur| TextShadow::new(shadow_color, (drop * 0.5, drop), blur / 2.0));
    for (n, line) in lines.iter().enumerate() {
        let line_y = y + pad + stroke_width / 2.0 + n as f64 * size * style.line_height.unwrap_or(1.2) + size * 0.05;
        let line_width = text_width(line, style);
        let line_x = match align {
            "center" => anchor - line_width / 2.0,
            "right" => anchor - line_width,
            _ => anchor,
        };
        let mut shadow = shadow;
        if stroke_width > 0.0 {
            let mut paint = Paint::default();
            paint.set_anti_alias(true).set_style(skia_safe::PaintStyle::Stroke).set_stroke_width(stroke_width as f32);
            paint.set_stroke_join(skia_safe::PaintJoin::Round).set_color(parse_color(style.stroke.as_deref().unwrap_or("black"))?);
            line_paragraph(line, style, Some(&paint), shadow.take()).paint(canvas, (line_x as f32, line_y as f32));
        }
        let mut paint = Paint::default();
        paint.set_anti_alias(true).set_color(fill);
        line_paragraph(line, style, Some(&paint), shadow).paint(canvas, (line_x as f32, line_y as f32));
    }
    Ok(Size { width, height })
}

/// A CSS color as RGBA bytes: a name ("white", "gold" ...), "#RGB", "#RGBA", "#RRGGBB", "#RRGGBBAA", "rgb(…)",
/// "rgba(…)", "hsl(…)", "transparent" and the rest of CSS Color 4.
pub fn color_rgba(text: &str) -> Result<[u8; 4]> {
    let text = text.trim().to_lowercase();
    let bad = || anyhow!("Unknown color \"{text}\". Use a name (white), #RRGGBB, #RRGGBBAA or rgba(r, g, b, a).");
    // Hex needs its "#" (as in CSS): "bad", "cafe" and "123" are not colors.
    if text.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(bad());
    }
    let color = csscolorparser::parse(&hsl_fractions(&text).unwrap_or_else(|| text.clone())).map_err(|_| bad())?;
    Ok(color.to_rgba8())
}

// joEdit reads hsl()'s plain saturation and lightness from 0 to 1 ("hsl(0, 1, 0.5)" is red), as before 3.2; CSS
// reads them from 0 to 100. So plain values from 0 to 1 become percents.
fn hsl_fractions(text: &str) -> Option<String> {
    let (name, inside) = text.split_once('(')?;
    if !matches!(name.trim(), "hsl" | "hsla") {
        return None;
    }
    let mut parts: Vec<String> = inside.trim_end_matches(')').split([',', ' ', '/']).filter(|p| !p.is_empty()).map(String::from).collect();
    for part in parts.iter_mut().skip(1).take(2) {
        if let Some(fraction) = part.parse::<f64>().ok().filter(|v| (0.0..=1.0).contains(v)) {
            *part = format!("{}%", fraction * 100.0);
        }
    }
    let alpha = parts.get(3).map(|a| format!(" / {a}")).unwrap_or_default();
    Some(format!("hsl({}{alpha})", parts.get(..3)?.join(" ")))
}

/// A CSS color as a Skia color (see `color_rgba`).
pub fn parse_color(text: &str) -> Result<Color> {
    let [r, g, b, a] = color_rgba(text)?;
    Ok(Color::from_argb(a, r, g, b))
}

// ---------- Arguments ----------

/// Turn ["a.png", "--width", "100"] into { positional: ["a.png"], flags: { width: "100" } }.
pub fn parse_args(argv: &[String]) -> Args {
    let mut args = Args::default();
    let mut i = 0;
    while i < argv.len() {
        let item = &argv[i];
        if let Some(flag) = item.strip_prefix("--") {
            if let Some((name, value)) = flag.split_once('=') {
                // --width=100 works the same as --width 100.
                args.flags.insert(name.to_string(), value.to_string());
            } else {
                // A flag with no value (or followed by another flag) counts as "true".
                match argv.get(i + 1) {
                    Some(next) if !next.starts_with("--") => {
                        args.flags.insert(flag.to_string(), next.clone());
                        i += 1;
                    }
                    _ => {
                        args.flags.insert(flag.to_string(), "true".to_string());
                    }
                }
            }
        } else {
            args.positional.push(item.clone());
        }
        i += 1;
    }
    args
}

/// Fail if the file does not exist; otherwise give its path back.
pub fn require_file(path: &str) -> Result<String> {
    if path.is_empty() {
        bail!("Missing file path.");
    }
    if !Path::new(path).exists() {
        bail!("File not found: {path}");
    }
    Ok(path.to_string())
}

/// The input and output paths (first two positional values).
pub fn in_out(args: &Args) -> Result<(String, String)> {
    let input = require_file(args.arg(0))?;
    let output = args.arg(1);
    if output.is_empty() {
        bail!("Missing output path.");
    }
    Ok((input, output.to_string()))
}

/// A required numeric flag.
pub fn number_flag(args: &Args, name: &str) -> Result<f64> {
    let Some(value) = args.flag(name) else { bail!("Missing --{name}.") };
    let number = js_number(value);
    if number.is_nan() {
        bail!("--{name} must be a number, got \"{value}\".");
    }
    Ok(number)
}

/// An optional numeric flag, `fallback` when it is not given.
pub fn optional_number_flag(args: &Args, name: &str, fallback: f64) -> Result<f64> {
    if args.flags.contains_key(name) { number_flag(args, name) } else { Ok(fallback) }
}

/// A required text flag.
pub fn string_flag(args: &Args, name: &str) -> Result<String> {
    match args.flag(name) {
        Some(value) if value != "true" => Ok(value.to_string()),
        _ => bail!("Missing --{name}."),
    }
}

/// The closest name to a typo ("trimm" → "trim"), or None when nothing is close.
pub fn closest(word: &str, names: &[&str]) -> Option<String> {
    // Edit distance: how many letters to add, remove or change to turn one word into the other.
    let word_lower = word.to_lowercase();
    let mut ranked: Vec<(usize, &str)> = names.iter().map(|name| (strsim::levenshtein(&word_lower, &name.to_lowercase()), *name)).collect();
    ranked.sort_by_key(|(d, _)| *d); // stable, like JavaScript's sort: the first of equals wins
    let limit = 2.max(word.chars().count() / 3);
    ranked.first().filter(|(d, _)| *d <= limit).map(|(_, name)| name.to_string())
}

// ---------- The CLI ----------

const MADE_FILES: &[&str] = &[
    "mp4", "mov", "m4v", "mkv", "webm", "gif", "avi", "mp3", "wav", "m4a", "aac", "flac", "ogg", "opus", "aif", "aiff", "png", "jpg", "jpeg", "webp", "avif", "tif",
    "tiff", "bmp",
];
const STILL_FILES: &[&str] = &["png", "jpg", "jpeg", "webp", "avif", "tif", "tiff", "bmp"];

/// Facts about a media file that was just made, so the result shows what came out without another command:
/// { duration, width, height, hasAudio, size: "12 KB" }.
pub fn describe_made(file: &str) -> Option<Answer> {
    if !has_extension(file, MADE_FILES) || !Path::new(file).is_file() {
        return None;
    }
    let Probe { streams, format } = probe(file).ok()?;
    let picture = streams.iter().find(|s| s.codec_type == "video");
    let sound = streams.iter().any(|s| s.codec_type == "audio");
    let still = has_extension(file, STILL_FILES);
    let mut made = Answer::new();
    if let Some(duration) = format.duration.filter(|_| !still) {
        made.insert("duration".into(), json!(round(duration)));
    }
    if let Some(picture) = picture {
        made.insert("width".into(), json!(picture.width));
        made.insert("height".into(), json!(picture.height));
    }
    if !still {
        made.insert("hasAudio".into(), json!(sound));
    }
    let bytes = fs::metadata(file).ok()?.len() as f64;
    let size = if bytes < 1024.0 * 1024.0 { format!("{} KB", (bytes / 1024.0).ceil()) } else { format!("{} MB", round_to(bytes / 1024.0 / 1024.0, 1)) };
    made.insert("size".into(), json!(size));
    Some(made)
}

/// Run the command named in argv[0], or print help. Returns the exit code (1 on error).
/// On success it prints one line of JSON, e.g. {"ok":true,"output":"out.mp4","made":{"duration":8,...}}.
/// For commands whose usage has an <output...> argument (always the last file):
///   - "output" is added to the result, plus "made": the length, size and sound of the new file;
///   - missing folders in the output path are created;
///   - the output may be the same file as the input: the edit goes to a temporary file that then replaces it.
///
/// Flags not in the usage are refused (with a suggestion), so a typo never fails silently.
pub fn run_cli(title: &str, commands: &Commands, argv: &[String]) -> i32 {
    // A background job writes its own process id into its job file as it starts (see start_job).
    if std::env::var_os("JOEDIT_JOB").is_some() {
        update_job(Answer::from_iter([("pid".to_string(), json!(std::process::id()))]), &[]);
    }
    // Ctrl+C or `jobs cancel`: stop cleanly (temporary folders are deleted, pack work is called off).
    STOP_HANDLER.call_once(|| {
        let _ = ctrlc::set_handler(stop_now);
    });
    let name = argv.first().map(String::as_str);
    let given = argv.get(1..).unwrap_or_default();
    let Some(command) = name.and_then(|name| commands.get(name)) else {
        let unknown = name.filter(|name| *name != "help");
        if let Some(name) = unknown {
            let names: Vec<&str> = commands.keys().copied().collect();
            let guess = closest(name, &names).map(|g| format!(" Did you mean \"{g}\"?")).unwrap_or_default();
            eprintln!("Unknown command: {name}.{guess}\n");
        }
        println!("{title}\n\nCommands:");
        for command in commands.values() {
            println!("  {}", command.usage);
        }
        return i32::from(unknown.is_some());
    };
    // --background (anywhere, for any command) runs the command as a job and answers at once with its id.
    let (background, rest) = split_background(given, &command.usage);
    let mut args = parse_args(&rest);
    if args.flags.contains_key("help") {
        println!("Usage: {}", command.usage);
        return 0;
    }
    let produces_file = command.usage.contains("<output");
    let output = if produces_file { args.positional.last().cloned() } else { None };
    let mut temporary: Option<String> = None;
    let mut attempt = || -> Result<()> {
        // Refuse flags this command does not have.
        let known = known_flags(&command.usage);
        for flag in args.flags.keys() {
            if known.contains(flag) {
                continue;
            }
            let names: Vec<&str> = known.iter().map(String::as_str).collect();
            let guess = closest(flag, &names).map(|g| format!(" Did you mean --{g}?")).unwrap_or_default();
            let all = if known.is_empty() {
                " This command has no flags.".to_string()
            } else {
                format!(" This command's flags: {}", known.iter().map(|k| format!("--{k}")).collect::<Vec<_>>().join(" "))
            };
            bail!("Unknown flag --{flag}.{guess}{all}");
        }
        // An output format joEdit cannot write: say so now, not after the work is done.
        if let Some(output) = &output {
            check_output_format(output, &command.usage)?;
        }
        if background {
            // The same command line again (area included, e.g. "music song ..."), without the job's --background.
            let all: Vec<String> = std::env::args().skip(1).collect();
            let mut again = if all.ends_with(given) { all[..all.len() - given.len()].to_vec() } else { argv[..1].to_vec() };
            again.extend(rest.iter().cloned());
            let mut answer = Answer::new();
            answer.insert("ok".into(), json!(true));
            answer.extend(start_job(&again)?);
            println!("{}", json_text(&answer));
            return Ok(());
        }
        // Where the output really goes: a symbolic link is followed, so the edit lands in the file it points at and
        // the link stays a link.
        let target = output.as_deref().map(link_target);
        if let (Some(output), Some(target)) = (&output, &target) {
            let folder = std::path::absolute(target)?.parent().map(Path::to_path_buf).unwrap_or_default();
            fs::create_dir_all(&folder).with_context(|| format!("Could not make the folder {}", path_string(&folder)))?;
            // A single output file is written under a temporary name next to it and only gets its real name when the
            // command worked: a failed command never leaves a broken file and keeps the old one, and an in-place edit
            // (the output is one of the inputs, by any name or link) never reads a half-written input.
            let inputs = &args.positional[..args.positional.len() - 1];
            let in_place = inputs.iter().any(|input| same_file(input, output));
            if in_place || writes_one_file(output) {
                let path = temporary_sibling(target);
                // A folder joEdit may not write in fails now, naming the folder (not after the work).
                fs::File::create(&path).with_context(|| format!("Cannot write in the folder {}", path_string(&folder)))?;
                let _ = fs::remove_file(&path);
                if let Some(last) = args.positional.last_mut() {
                    *last = path.clone();
                }
                *TEMPORARY_OUTPUT.lock().unwrap_or_else(|e| e.into_inner()) = Some((path.clone(), output.clone()));
                remember_temporary(Path::new(&path));
                temporary = Some(path);
            }
        }
        let mut result = run_command(command, &args)?;
        if let (Some(temporary), Some(output), Some(target)) = (&temporary, &output, &target) {
            if Path::new(temporary).exists() {
                fs::rename(temporary, target).with_context(|| format!("Could not write {output}"))?;
            }
            // Files named after the output get the real name too: "voice.wav.consent.txt", "voice.words.json".
            let (folder, name) = (Path::new(temporary).parent().unwrap_or(Path::new("")), Path::new(temporary).file_name().unwrap_or_default().to_string_lossy());
            let shown = if folder.as_os_str().is_empty() { Path::new(".") } else { folder };
            let stem = without_extension(&name);
            for entry in fs::read_dir(shown).into_iter().flatten().flatten() {
                let other = entry.file_name().to_string_lossy().into_owned();
                if let Some(rest) = other.strip_prefix(stem).filter(|rest| rest.starts_with(['.', '-'])) {
                    fs::rename(entry.path(), format!("{}{rest}", without_extension(target)))?;
                }
            }
            *TEMPORARY_OUTPUT.lock().unwrap_or_else(|e| e.into_inner()) = None;
            // The answer speaks of the real file, never of its temporary name.
            for (_, value) in result.iter_mut() {
                rename_in(value, temporary, output);
                rename_in(value, without_extension(temporary), without_extension(output));
            }
        }
        let made = output.as_deref().and_then(describe_made);
        let mut answer = Answer::new();
        answer.insert("ok".into(), json!(true));
        if let Some(output) = &output {
            answer.insert("output".into(), json!(output));
        }
        answer.extend(result);
        let warned = std::mem::take(&mut *WARNINGS.lock().unwrap_or_else(|e| e.into_inner()));
        if !warned.is_empty() {
            let mut all: Vec<Value> = answer.get("warnings").and_then(Value::as_array).cloned().unwrap_or_default();
            all.extend(warned.into_iter().map(Value::String).filter(|w| !all.contains(w)).collect::<Vec<_>>());
            answer.insert("warnings".into(), Value::Array(all));
        }
        if let Some(made) = made {
            answer.insert("made".into(), Value::Object(made));
        }
        finish_job(Answer::from_iter([("state".to_string(), json!("done")), ("result".to_string(), Value::Object(answer.clone()))]));
        println!("{}", json_text(&answer));
        Ok(())
    };
    match attempt() {
        Ok(()) => 0,
        Err(error) => {
            // Stopped (see stop_now): the work fails as the program ends, which is not a failed job.
            while STOPPING.load(std::sync::atomic::Ordering::SeqCst) {
                sleep_ms(1000);
            }
            let mut message = format!("{error:#}");
            if let (Some(temporary), Some(output)) = (&temporary, &output) {
                let _ = fs::remove_file(temporary);
                *TEMPORARY_OUTPUT.lock().unwrap_or_else(|e| e.into_inner()) = None;
                // The error speaks of the real file too.
                let mut text = Value::String(message);
                rename_in(&mut text, temporary, output);
                message = text.as_str().unwrap_or_default().to_string();
            }
            finish_job(Answer::from_iter([("state".to_string(), json!("failed")), ("error".to_string(), json!(message))]));
            eprintln!("Error: {message}");
            eprintln!("Usage: {}", command.usage);
            1
        }
    }
}

// Take the job flag out of a command line: (run as a background job?, the command's own arguments).
// A command with a `--background <color>` flag of its own (3d title, turntable) keeps `--background <value>`;
// a bare `--background` (last, or followed by another flag) is the job flag there.
fn split_background(given: &[String], usage: &str) -> (bool, Vec<String>) {
    let has_own = known_flags(usage).iter().any(|flag| flag == "background");
    let (mut background, mut rest) = (false, Vec::new());
    let mut i = 0;
    while i < given.len() {
        let item = &given[i];
        let value = given.get(i + 1).filter(|next| !next.starts_with("--"));
        if item == "--background" && !(has_own && value.is_some()) {
            background = true;
        } else if item == "--background" {
            rest.extend([item.clone(), value.cloned().unwrap_or_default()]);
            i += 1;
        } else {
            rest.push(item.clone());
        }
        i += 1;
    }
    (background, rest)
}

// Picture and document formats joEdit (and its ffmpeg) can open but not make.
const READ_ONLY_FORMATS: &[&str] = &["heic", "heif", "jxl", "psd", "svg", "svgz", "pdf", "dng", "cr2", "cr3", "nef", "arw", "raw"];

/// Every format a joEdit command can write, by extension: pictures, video, sound, and the data files some commands
/// make (transcripts, subtitles, scores, looks).
pub const WRITABLE_FORMATS: &[&str] = &[
    "png", "jpg", "jpeg", "webp", "avif", "tif", "tiff", "bmp", "gif", "mp4", "m4v", "mov", "mkv", "webm", "avi", "mp3", "wav", "m4a", "aac", "flac",
    "ogg", "opus", "aif", "aiff", "json", "srt", "vtt", "txt", "mid", "midi", "cube",
];

// Refuse an output whose extension joEdit cannot write (or that has none: the extension picks the format), before
// any work. Commands whose output is a folder (<output-folder>) are left alone.
fn check_output_format(output: &str, usage: &str) -> Result<()> {
    let placeholder = usage.rfind("<output").map(|at| &usage[at..]).and_then(|rest| rest.split('>').next()).unwrap_or("");
    if placeholder.contains("folder") {
        return Ok(());
    }
    let ext = extension(output);
    if ext.is_empty() {
        bail!("The output \"{output}\" has no extension, and the extension picks the format. Give one, e.g. .mp4, .png or .wav.");
    }
    if !WRITABLE_FORMATS.contains(&ext.as_str()) {
        let readable = if has_extension(output, READ_ONLY_FORMATS) { " (it can read them)" } else { "" };
        bail!("joEdit cannot write .{ext} files{readable}. Write .jpg, .png, .webp or .avif pictures, .mp4, .mov, .webm or .gif video, .wav, .mp3 or .m4a sound.");
    }
    Ok(())
}

// A single output file is written under a temporary name first (folders, and sequences like frame-%04d.png, are not).
fn writes_one_file(output: &str) -> bool {
    !extension(output).is_empty() && !output.contains('%') && !Path::new(output).is_dir()
}

// The file a path names: a symbolic link is followed to the file it points at (even one not made yet).
fn link_target(path: &str) -> String {
    let mut at = PathBuf::from(path);
    for _ in 0..40 {
        let is_link = fs::symlink_metadata(&at).is_ok_and(|meta| meta.file_type().is_symlink());
        let Some(next) = is_link.then(|| fs::read_link(&at).ok()).flatten() else { break };
        at = if next.is_absolute() { next } else { at.parent().unwrap_or(Path::new("")).join(next) };
    }
    path_string(at)
}

// A path without its file's extension: "out/clip.mp4" → "out/clip" (a name with no extension stays as it is).
fn without_extension(path: &str) -> &str {
    let name_at = path.rfind(['/', '\\']).map_or(0, |at| at + 1);
    match path[name_at..].rfind('.') {
        Some(dot) if dot > 0 => &path[..name_at + dot],
        _ => path,
    }
}

/// The real name of the output a command is making. A command's output file is written under a temporary name and
/// gets its real name when the command worked (see run_cli): text that names the output (a consent record, a contact
/// sheet's title, metadata) should use `final_output(output)`. Any other path comes back as it is.
pub fn final_output(path: &str) -> String {
    match &*TEMPORARY_OUTPUT.lock().unwrap_or_else(|e| e.into_inner()) {
        Some((temporary, real)) if temporary == path => real.clone(),
        _ => path.to_string(),
    }
}

// A new name next to a file, with the same extension (so programs still know its format): "clip.mp4" →
// ".joedit-k3x9q2-clip.mp4".
fn temporary_sibling(output: &str) -> String {
    let folder = Path::new(output).parent().unwrap_or(Path::new(""));
    let name = Path::new(output).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    path_string(folder.join(format!(".joedit-{}-{name}", random_id(6))))
}

// Replace a path inside every text of an answer (as written, and as written inside JSON text).
fn rename_in(value: &mut Value, from: &str, to: &str) {
    match value {
        Value::String(text) => {
            let quoted = |path: &str| json_text(&path).trim_matches('"').to_string();
            if text.contains(from) {
                *text = text.replace(from, to);
            } else if text.contains(&quoted(from)) {
                *text = text.replace(&quoted(from), &quoted(to));
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|item| rename_in(item, from, to)),
        Value::Object(map) => map.iter_mut().for_each(|(_, item)| rename_in(item, from, to)),
        _ => {}
    }
}

// Every --flag named in a usage line.
fn known_flags(usage: &str) -> Vec<String> {
    static FLAG: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"--([A-Za-z][\w-]*)").expect("flag pattern"));
    let mut known: Vec<String> = Vec::new();
    for found in FLAG.captures_iter(usage) {
        if !known.contains(&found[1].to_string()) {
            known.push(found[1].to_string());
        }
    }
    known
}

// Run a command; a crash inside it (a bug, or a part not written yet) becomes an ordinary error.
fn run_command(command: &Command, args: &Args) -> Result<Answer> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (command.run)(args))) {
        Ok(result) => result,
        Err(panic) => {
            let why = panic.downcast_ref::<String>().cloned().or_else(|| panic.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default();
            bail!("joEdit crashed ({why}). Please report this.")
        }
    }
}

// ---------- Background jobs ----------
// A command run with --background starts again as its own program (with JOEDIT_JOB set) and answers at once.
// Each job is a file in .jobs/<id>.json: { id, command, state: running | done | failed | cancelled, started,
// finished, result (the command's JSON answer), error, pid }, and what it prints to stderr goes to .jobs/<id>.log.
// `jobs list | wait | cancel` read them: a running job's progress is the last line of its log.

/// The jobs folder: .jobs in joEdit's folder, or $JOEDIT_JOBS (the tests keep their jobs apart this way).
pub static JOBS: LazyLock<PathBuf> = LazyLock::new(|| match std::env::var_os("JOEDIT_JOBS").filter(|jobs| !jobs.is_empty()) {
    Some(jobs) => PathBuf::from(jobs),
    None => LIB.join(".jobs"),
});

fn job_file(id: &str) -> PathBuf {
    JOBS.join(format!("{id}.json"))
}

// One change to a job's file at a time: the job's own threads (parallel scenes all note temporary folders) take
// turns through JOB_RECORD, and programs (the job, `jobs cancel`) through the system's lock on <id>.lock, which the
// system lets go of even when a program is stopped by force. `change` edits the job and says whether to save it.
static JOB_RECORD: Mutex<()> = Mutex::new(());

fn change_job(id: &str, change: impl FnOnce(&mut Map<String, Value>) -> bool) -> Result<()> {
    let _one_thread = JOB_RECORD.lock().unwrap_or_else(|e| e.into_inner());
    let lock = fs::OpenOptions::new().create(true).truncate(false).write(true).open(JOBS.join(format!("{id}.lock")))?;
    let _ = lock.lock(); // a folder whose system cannot lock files still works, one program at a time
    let Some(Value::Object(mut job)) = read_json_quietly(job_file(id)) else { return Ok(()) };
    if change(&mut job) {
        write_json_file(job_file(id), &job)?;
    }
    Ok(())
    // `lock` is let go here
}

// Start a command (its joedit arguments) as a background job.
fn start_job(args: &[String]) -> Result<Answer> {
    fs::create_dir_all(&*JOBS)?;
    // Jobs finished over a week ago are forgotten.
    for entry in fs::read_dir(&*JOBS)?.flatten() {
        let old = entry.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
        if old.is_some_and(|age| age > Duration::from_secs(7 * 24 * 3600)) {
            let _ = fs::remove_file(entry.path());
        }
    }
    let id = format!("{}-{}", &iso_now()[..10], random_id(5));
    let log = fs::File::create(JOBS.join(format!("{id}.log")))?;
    let mut command = Process::new(std::env::current_exe()?);
    command.args(args).stdin(Stdio::null()).stdout(log.try_clone()?).stderr(log).env("JOEDIT_JOB", &id);
    // The job file comes first, so even a command that finishes at once finds it. The job adds its own pid when it
    // starts (pid 0 until then).
    write_json_file(job_file(&id), &json!({ "id": id, "command": args.join(" "), "state": "running", "started": iso_now(), "pid": 0 }))?;
    if let Err(error) = spawn_detached(&mut command) {
        let _ = fs::remove_file(job_file(&id));
        return Err(error.into());
    }
    answer(json!({ "job": id, "state": "running", "next": format!("{CLI} jobs wait {id}") }))
}

/// Start a program that keeps running after this one ends (its own process group, no window on Windows).
/// Returns its process id. The child is not waited for.
pub fn spawn_detached(command: &mut Process) -> std::io::Result<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
        // Windows gives a new program every handle marked inheritable, and this program's own stdin, stdout and stderr
        // are when whoever started it gave it pipes (an agent reading the answer). A job or pack worker holding them
        // kept that reader waiting until the job ended. Unmarked, they stay this program's: programs started with
        // inherited stdio get copies made for them, so nothing else changes.
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
        for handle in [std::io::stdin().as_raw_handle(), std::io::stdout().as_raw_handle(), std::io::stderr().as_raw_handle()] {
            if !handle.is_null() {
                // SAFETY: a plain call on this program's own standard handles; a failure only leaves the mark.
                unsafe { SetHandleInformation(handle as _, HANDLE_FLAG_INHERIT, 0) };
            }
        }
    }
    let child = spawn_safely(command)?;
    Ok(child.id())
}

// The job this program is (when it was started with --background), while it is running: change its file.
fn update_running_job(change: impl FnOnce(&mut Map<String, Value>)) {
    let Ok(id) = std::env::var("JOEDIT_JOB") else { return };
    let changed = change_job(&id, |job| {
        if job.get("state") != Some(&json!("running")) {
            return false; // cancelled meanwhile
        }
        change(job);
        true
    });
    if let Err(error) = changed {
        eprintln!("Warning: could not update the job's file: {error:#}");
    }
}

// Merge `change` into this job's file and drop the `remove` fields.
fn update_job(change: Answer, remove: &[&str]) {
    update_running_job(|job| {
        job.extend(change);
        for key in remove {
            job.shift_remove(*key);
        }
    });
}

// A background job notes its temporary files and folders in its job file, so `jobs cancel` can delete them even
// when the job had to be stopped by force.
fn remember_temporary(path: &Path) {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    update_running_job(|job| {
        let known = job.entry("temporary").or_insert_with(|| json!([]));
        if let Value::Array(known) = known {
            known.push(json!(path_string(absolute)));
        }
    });
}

fn finish_job(mut change: Answer) {
    change.insert("finished".into(), json!(iso_now()));
    update_job(change, &["temporary"]);
}

static PROGRESS_SAID: Mutex<Option<(Instant, String)>> = Mutex::new(None);

/// What a background job is doing now, e.g. "song: making 40/100, about 20 s left": a line in its log (stderr),
/// which `jobs list` shows. A new line at most once a second; nothing outside a job.
pub fn job_progress(text: &str) {
    if std::env::var_os("JOEDIT_JOB").is_none() {
        return;
    }
    let mut said = PROGRESS_SAID.lock().unwrap_or_else(|e| e.into_inner());
    if said.as_ref().is_some_and(|(at, before)| before == text || at.elapsed() < Duration::from_secs(1)) {
        return;
    }
    eprintln!("{text}");
    *said = Some((Instant::now(), text.to_string()));
}

/// A progress line as JSON: { line, fraction (from "3/8" or "40 of 100"), secondsLeft (from "about 20 s left" or
/// "about 2 min left") }, the last two when the line says.
pub fn progress_of(line: &str) -> Value {
    static FRACTION: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(\d+(?:\.\d+)?)\s*(?:/|of)\s*(\d+(?:\.\d+)?)").expect("pattern"));
    static LEFT: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"about (\d+(?:\.\d+)?) (s|min) left").expect("pattern"));
    let mut progress = json!({ "line": line });
    let fraction = FRACTION.captures(line).map(|m| js_number(&m[1]) / js_number(&m[2])).filter(|f| (0.0..=1.0).contains(f));
    if let Some(fraction) = fraction {
        progress["fraction"] = json!(round_to(fraction, 3));
    }
    if let Some(left) = LEFT.captures(line) {
        progress["secondsLeft"] = json!(js_number(&left[1]) * if &left[2] == "min" { 60.0 } else { 1.0 });
    }
    progress
}

// A running job's progress: the last line its program printed to stderr (warnings aside).
fn job_log_progress(id: &str) -> Option<Value> {
    use std::io::{Seek, SeekFrom};
    let mut log = fs::File::open(JOBS.join(format!("{id}.log"))).ok()?;
    let length = log.metadata().ok()?.len();
    log.seek(SeekFrom::Start(length.saturating_sub(4096))).ok()?;
    let mut tail = Vec::new();
    log.read_to_end(&mut tail).ok()?;
    let tail = String::from_utf8_lossy(&tail);
    let line = tail.split(['\n', '\r']).map(str::trim).rfind(|line| !line.is_empty() && !line.starts_with("Warning:"))?;
    Some(progress_of(line))
}

/// Every job, newest first. A job whose program is gone without finishing is reported as failed.
pub fn list_jobs() -> Vec<Value> {
    let Ok(entries) = fs::read_dir(&*JOBS) else { return Vec::new() };
    let mut jobs: Vec<Value> = entries
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().ends_with(".json"))
        .filter_map(|entry| read_json_quietly(entry.path()))
        .filter(|job| job.is_object())
        .map(|mut job| {
            // pid 0: the job's program is still starting (given a minute before it counts as failed).
            let starting = job["pid"] == 0 && fs::metadata(entry_path(&job)).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age < Duration::from_secs(60));
            if job["state"] == "running" && !starting && !is_running(&job["pid"]) {
                // It may have finished between reading its file and looking for its program: read it once more.
                match read_json_quietly(entry_path(&job)) {
                    Some(done) if done["state"] != "running" => job = done,
                    _ => {
                        job["state"] = json!("failed");
                        job["error"] = json!("it stopped without finishing (see its .log)");
                    }
                }
            }
            if job["state"] == "running"
                && let Some(progress) = job_log_progress(job["id"].as_str().unwrap_or_default())
            {
                job["progress"] = progress;
            }
            job
        })
        .collect();
    let started = |job: &Value| match &job["started"] {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    jobs.sort_by_key(|job| std::cmp::Reverse(started(job)));
    jobs
}

// A job's file, from its id.
fn entry_path(job: &Value) -> PathBuf {
    job_file(job["id"].as_str().unwrap_or_default())
}

/// One job by id.
pub fn get_job(id: &str) -> Result<Value> {
    list_jobs().into_iter().find(|job| job["id"] == id).ok_or_else(|| anyhow!("No job \"{id}\". See: {CLI} jobs list"))
}

/// Wait until a job finishes (or `timeout` seconds pass) and return it.
pub fn wait_job(id: &str, timeout: f64) -> Result<Value> {
    let until = Instant::now() + Duration::from_secs_f64(timeout.max(0.0));
    loop {
        let job = get_job(id)?;
        if job["state"] != "running" || Instant::now() > until {
            return Ok(job);
        }
        sleep_ms(500);
    }
}

/// Stop a job: its program, and any pack work it handed to a worker.
pub fn cancel_job(id: &str) -> Result<Value> {
    let job = get_job(id)?;
    if job["state"] != "running" {
        return Ok(job);
    }
    let pid = job["pid"].as_u64().unwrap_or(0);
    if let Ok(entries) = fs::read_dir(&*QUEUE) {
        // Pack jobs carry the id of the program that asked for them: tell the worker to stop, or drop a waiting request.
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.contains(&format!("-{pid}-")) {
                continue;
            }
            if let Some(base) = name.strip_suffix(".running") {
                let _ = fs::write(QUEUE.join(format!("{base}.cancel")), "");
            } else if name.ends_with(".json") {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    // The job and everything it started (ffmpeg, Blender ...), but not the shared pack workers.
    kill_tree(pid as u32);
    // The message files of the programs it ran (named after it, see Messages): a forced stop (Windows) leaves them.
    if let Ok(entries) = fs::read_dir(std::env::temp_dir()) {
        let prefix = format!("joedit-messages-{pid}-");
        for entry in entries.flatten().filter(|e| e.file_name().to_string_lossy().starts_with(&prefix)) {
            remove_file_patiently(&entry.path());
        }
    }
    // Then its file, in one turn (see change_job): the job is stopped, so the temporary places it lists are final.
    let mut cancelled = job;
    change_job(id, |record| {
        // What it was making in temporary places (a forced stop cannot clean up after itself).
        for path in record.get("temporary").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
            if Path::new(path).is_dir() {
                remove_folder(Path::new(path));
            } else {
                remove_file_patiently(Path::new(path));
            }
        }
        let running = record.get("state") == Some(&json!("running")); // else it finished in the meantime
        if running {
            record.insert("state".into(), json!("cancelled"));
            record.insert("finished".into(), json!(iso_now()));
            record.shift_remove("temporary");
        }
        cancelled = Value::Object(record.clone());
        running
    })?;
    Ok(cancelled)
}

// Delete a file, trying again for a moment (Windows keeps a file a program just had open locked briefly).
fn remove_file_patiently(file: &Path) {
    for _ in 0..10 {
        if fs::remove_file(file).is_ok() || !file.exists() {
            return;
        }
        sleep_ms(100);
    }
}

// The pack workers, and the uv that started each.
fn worker_pids() -> Vec<sysinfo::Pid> {
    let workers = list_packs().into_iter().filter_map(|pack| read_json_quietly(PACK_ENVIRONMENTS.join(&pack.name).join("worker.json")));
    workers.flat_map(|w| [w["pid"].as_u64(), w["starter"].as_u64()]).flatten().map(|p| sysinfo::Pid::from_u32(p as u32)).collect()
}

/// Stop a program and every program it started (ffmpeg, Blender, uv ...), and wait until they are gone (asked
/// politely first, then forced after 5 seconds). Pack workers among them are left running: they are shared by
/// every joEdit, and stop their own job when asked (a .cancel file). Returns false if the program was not found.
pub fn kill_tree(pid: u32) -> bool {
    end_tree(pid, true)
}

// with_root: false leaves the program itself running (it is this one, about to stop).
fn end_tree(pid: u32, with_root: bool) -> bool {
    if pid == 0 {
        return false;
    }
    let mut system = sysinfo::System::new();
    system.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
    let root = sysinfo::Pid::from_u32(pid);
    if system.process(root).is_none() {
        return false;
    }
    // The program and its descendants (Linux lists a program's threads too: those are the program itself).
    let mut tree = vec![root];
    let mut at = 0;
    while at < tree.len() {
        let parent = tree[at];
        tree.extend(system.processes().iter().filter(|(_, p)| p.parent() == Some(parent) && p.thread_kind().is_none()).map(|(child, _)| *child));
        at += 1;
    }
    // Pack workers (and the uv that started them) are spared, with everything below them.
    let workers = worker_pids();
    let spared = |p: &sysinfo::Pid| {
        let mut up = Some(*p);
        while let Some(at) = up {
            if workers.contains(&at) {
                return true;
            }
            up = system.process(at).and_then(|q| q.parent()).filter(|q| *q != root);
        }
        // An ancestor of a worker (the uv that runs it) stays too.
        workers.iter().any(|w| {
            let mut up = system.process(*w).and_then(|q| q.parent());
            while let Some(at) = up.filter(|q| *q != root) {
                if at == *p {
                    return true;
                }
                up = system.process(at).and_then(|q| q.parent());
            }
            false
        })
    };
    let doomed: Vec<sysinfo::Pid> = tree.into_iter().filter(|p| if *p == root { with_root } else { !spared(p) }).collect();
    let signal = |p: &sysinfo::Pid, force: bool| {
        if let Some(process) = system.process(*p) {
            if force { process.kill() } else { process.kill_with(sysinfo::Signal::Term).unwrap_or_else(|| process.kill()) };
        }
    };
    // The deepest first, so a parent does not start something new in the meantime. Windows has no polite stop (every
    // program is ended at once): there the program itself goes first, or it noted its ended ffmpeg as a failure
    // before `jobs cancel` could note the job as cancelled. Ended, it starts nothing new either.
    let mut order: Vec<&sysinfo::Pid> = doomed.iter().rev().collect();
    if cfg!(windows) {
        order.sort_by_key(|p| **p != root);
    }
    for p in order {
        signal(p, false);
    }
    // A background job leads its own process group: whatever it started that left the tree is still in it.
    // SAFETY (both): plain system calls with numbers.
    #[cfg(unix)]
    let leader = with_root && unsafe { libc::getpgid(pid as i32) } == pid as i32;
    #[cfg(unix)]
    let group = |signal: i32| {
        if leader {
            unsafe { libc::kill(-(pid as i32), signal) };
        }
    };
    #[cfg(unix)]
    group(libc::SIGTERM);
    let until = Instant::now() + Duration::from_secs(5);
    let alive = |p: &sysinfo::Pid| is_running(&json!(p.as_u32()));
    while doomed.iter().any(alive) && Instant::now() < until {
        sleep_ms(100);
    }
    for p in doomed.iter().filter(|p| alive(p)) {
        signal(p, true);
    }
    #[cfg(unix)]
    group(libc::SIGKILL);
    true
}

/// True if a program with this process id (a JSON number) is running.
pub fn is_running(pid: &Value) -> bool {
    let Some(pid) = pid.as_u64().filter(|p| *p > 0) else { return false };
    let pid = sysinfo::Pid::from_u32(pid as u32);
    let mut system = sysinfo::System::new();
    system.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[pid]), true);
    // A finished child this program never waited for lingers as a "zombie": it is not running.
    system.process(pid).is_some_and(|p| !matches!(p.status(), sysinfo::ProcessStatus::Zombie | sysinfo::ProcessStatus::Dead))
}

// ---------- Packs ----------
// Packs are optional AI tools (open models) that run on this computer, no API keys needed.
// Each pack's recipe is a pyproject.toml (its Python needs), a uv.lock and a run.py (prints JSON). The recipes are
// built into the program (PACK_FILES) and written to packs/<name>/ when the pack is installed or run.
// `uv` installs each pack into its own private environment in .packs/<name>, so packs never clash.

include!(concat!(env!("OUT_DIR"), "/pack_files.rs"));

/// Where pack recipes are written (packs/joedit_pack.py, the pack runtime, comes with every release).
pub static PACK_RECIPES: LazyLock<PathBuf> = LazyLock::new(|| LIB.join("packs"));
/// Installed packs (created by `install`).
pub static PACK_ENVIRONMENTS: LazyLock<PathBuf> = LazyLock::new(|| LIB.join(".packs"));

#[derive(Debug, Clone, Serialize)]
pub struct PackInfo {
    pub name: String,
    pub description: String,
    pub installed: bool,
    /// False when the pack cannot run on this system (its pyproject.toml's environments leave it out).
    pub supported: bool,
}

/// A file of the built-in pack recipes, by its path inside packs/ ("song/uv.lock").
pub fn pack_file(path: &str) -> Option<&'static [u8]> {
    PACK_FILES.iter().find(|(name, _)| *name == path).map(|(_, bytes)| *bytes)
}

// The pack's built-in pyproject.toml, as text ("" for a name that is not a pack).
fn pack_toml(name: &str) -> String {
    String::from_utf8_lossy(pack_file(&format!("{name}/pyproject.toml")).unwrap_or_default()).into_owned()
}

/// The names of joEdit's packs (from the built-in recipes), sorted.
pub fn pack_names() -> Vec<String> {
    PACK_FILES.iter().filter_map(|(path, _)| path.strip_suffix("/pyproject.toml")).map(str::to_string).collect()
}

/// Every available pack, and whether it is installed.
pub fn list_packs() -> Vec<PackInfo> {
    static DESCRIPTION: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r#"(?m)^description\s*=\s*"(.*)""#).expect("pattern"));
    pack_names()
        .into_iter()
        .map(|name| {
            let toml = pack_toml(&name);
            let description = DESCRIPTION.captures(&toml).map(|c| c[1].to_string()).unwrap_or_default();
            let installed = is_pack_installed(&name);
            let supported = pack_runs_here(&toml);
            PackInfo { name, description, installed, supported }
        })
        .collect()
}

// True if a pack can be installed on this system: its pyproject.toml's `environments` (uv's list of the systems
// it is made for, like "sys_platform == 'linux' and platform_machine == 'x86_64'") include this one, or it has none.
fn pack_runs_here(toml: &str) -> bool {
    static LIST: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?s)\benvironments\s*=\s*\[(.*?)\]").expect("pattern"));
    static ITEM: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r#""([^"]*)"|'([^']*)'"#).expect("pattern"));
    let Some(list) = LIST.captures(toml) else { return true };
    let markers: Vec<&str> = ITEM.captures_iter(&list[1]).filter_map(|m| m.get(1).or(m.get(2)).map(|v| v.as_str())).collect();
    markers.is_empty() || markers.iter().any(|marker| marker_matches(marker))
}

/// True if a Python environment marker ("sys_platform == 'darwin' and platform_machine == 'arm64'") fits this
/// system. Knows and/or, == and != on sys_platform, platform_machine, platform_system and os_name.
pub fn marker_matches(marker: &str) -> bool {
    let value = |name: &str| -> Option<&'static str> {
        Some(match name {
            "sys_platform" => platform(),
            "os_name" => {
                if cfg!(windows) {
                    "nt"
                } else {
                    "posix"
                }
            }
            "platform_system" => match std::env::consts::OS {
                "macos" => "Darwin",
                "windows" => "Windows",
                "linux" => "Linux",
                other => other,
            },
            // What Python's platform.machine() says on each system.
            "platform_machine" => match (std::env::consts::OS, std::env::consts::ARCH) {
                ("windows", "x86_64") => "AMD64",
                ("windows", "aarch64") => "ARM64",
                ("macos", "aarch64") => "arm64",
                (_, arch) => arch,
            },
            _ => return None,
        })
    };
    let clause = |text: &str| -> bool {
        let text = text.trim().trim_matches(['(', ')']).trim();
        let (name, wanted, equal) = match (text.split_once("!="), text.split_once("==")) {
            (Some((name, wanted)), _) => (name, wanted, false),
            (None, Some((name, wanted))) => (name, wanted, true),
            _ => return true, // a test this does not know: assume it fits
        };
        let wanted = wanted.trim().trim_matches(['\'', '"']);
        value(name.trim()).is_none_or(|have| (have == wanted) == equal)
    };
    marker.split(" or ").any(|either| either.split(" and ").all(clause))
}

/// Installed = its Python environment is set up and its models were added (marked by models-ready).
pub fn is_pack_installed(name: &str) -> bool {
    let home = PACK_ENVIRONMENTS.join(name);
    home.join("pyvenv.cfg").exists() && home.join("models-ready").exists()
}

/// Is this model of a pack on disk whole: every file its recipe pins for this system (packs/<pack>/models.json, see
/// joedit_pack.py), at its full size.
pub fn has_pack_model(pack: &str, model: &str) -> bool {
    let system = if cfg!(target_os = "macos") { "mac" } else { "other" };
    let pinned = read_json_quietly(PACK_RECIPES.join(pack).join("models.json")).unwrap_or_default();
    has_pinned_files(&PACK_ENVIRONMENTS.join(pack).join("models").join("hub"), &pinned[system][model])
}

/// Are all files of these pinned repos ([{ "repo", "revision", "files": { path: size } }]) in this Hugging Face folder.
pub fn has_pinned_files(hub: &Path, repos: &Value) -> bool {
    repos.as_array().is_some_and(|repos| !repos.is_empty() && repos.iter().all(|repo| {
        let text = |name: &str| repo[name].as_str().unwrap_or_default();
        let folder = hub.join(format!("models--{}", text("repo").replace('/', "--"))).join("snapshots").join(text("revision"));
        let size = |file: &str| fs::metadata(file.split('/').fold(folder.clone(), |path, part| path.join(part))).ok().map(|m| m.len());
        repo["files"].as_object().is_some_and(|files| files.iter().all(|(file, bytes)| bytes.is_u64() && size(file) == bytes.as_u64()))
    }))
}

// The pack's recipe folder, written from the built-in recipe (write_pack_files). Fails with a helpful error for
// unknown names.
fn pack_recipe(name: &str) -> Result<PathBuf> {
    if name.is_empty() || pack_file(&format!("{name}/pyproject.toml")).is_none() {
        bail!("Unknown pack \"{name}\". Available packs: {}", pack_names().join(", "));
    }
    write_pack_files(name)
}

/// The stamp joEdit keeps in a recipe folder it wrote: one "file sha256" line per file, as written.
const RECIPE_STAMP: &str = ".joedit-recipe";

/// Write a recipe's built-in files ("song": packs/song/; "blender": packs/blender/run.py and kit.py) and answer the
/// folder. A recipe joEdit wrote (its stamp says so) is kept up to date. One that is not joEdit's is left alone
/// (your own run.py, or a test's stand-in): it only gets the stamp once every file matches the built-in one
/// (a joEdit 3.0 folder). A recipe that is not there is written whole. packs/joedit_pack.py is written if missing.
pub fn write_pack_files(name: &str) -> Result<PathBuf> {
    let folder = PACK_RECIPES.join(name);
    let prefix = format!("{name}/");
    let files: Vec<(&str, &[u8])> = PACK_FILES.iter().filter_map(|(path, bytes)| Some((path.strip_prefix(&prefix)?, *bytes))).collect();
    if files.is_empty() {
        bail!("joEdit has no recipe called \"{name}\".");
    }
    let place = |file: &str| file.split('/').fold(folder.clone(), |path, part| path.join(part));
    let sha = |bytes: &[u8]| hex::encode(sha2::Sha256::digest(bytes));
    let stamp_file = folder.join(RECIPE_STAMP);
    let stamp = fs::read_to_string(&stamp_file).unwrap_or_default();
    let written: HashMap<&str, &str> = stamp.lines().filter_map(|line| line.split_once(' ')).collect();
    let on_disk: Vec<Option<Vec<u8>>> = files.iter().map(|(file, _)| fs::read(place(file)).ok()).collect();
    let fresh = on_disk.iter().all(Option::is_none);
    // The same file with Windows line endings counts as the same (joEdit 3.0's Windows zip had them).
    let same = |have: &[u8], bytes: &[u8]| have == bytes || have.iter().filter(|b| **b != b'\r').eq(bytes.iter().filter(|b| **b != b'\r'));
    let ours = !written.is_empty() || fresh || files.iter().zip(&on_disk).all(|((_, bytes), have)| have.as_deref().is_some_and(|have| same(have, bytes)));
    if ours {
        let mut lines = Vec::new();
        for ((file, bytes), have) in files.iter().zip(&on_disk) {
            // A file changed by hand since joEdit wrote it stays as it is.
            let changed_by_hand = have.as_ref().is_some_and(|have| written.get(file).is_some_and(|sum| *sum != sha(have)) && have != bytes);
            if !changed_by_hand {
                write_if_changed(&place(file), bytes)?;
            }
            lines.push(format!("{file} {}", sha(bytes)));
        }
        let stamp_text = lines.join("\n") + "\n";
        if stamp != stamp_text {
            fs::write(&stamp_file, stamp_text)?;
        }
    }
    let runtime = PACK_RECIPES.join("joedit_pack.py");
    if !runtime.exists()
        && let Some(bytes) = pack_file("joedit_pack.py")
    {
        write_if_changed(&runtime, bytes)?;
    }
    Ok(folder)
}

// The SHA-256 of a pack's built-in uv.lock: kept in .packs/<name>/recipe-lock when it is installed, so setup can
// tell when its Python needs changed.
fn pack_lock_sum(name: &str) -> String {
    hex::encode(sha2::Sha256::digest(pack_file(&format!("{name}/uv.lock")).unwrap_or_default()))
}

// The pack's environment lives in .packs/<name>, and its models in .packs/<name>/models (not in a cache elsewhere).
// Packs also get this computer's memory (JOEDIT_VRAM_GB, JOEDIT_RAM_GB) to pick their settings from.
fn pack_environment(name: &str) -> Vec<(String, String)> {
    let home = PACK_ENVIRONMENTS.join(name);
    let models = path_string(home.join("models"));
    let h = hardware();
    vec![
        ("UV_PROJECT_ENVIRONMENT".into(), path_string(&home)),
        ("HF_HOME".into(), models.clone()),
        ("TORCH_HOME".into(), models),
        ("JOEDIT_VRAM_GB".into(), h.vram_gb.to_string()),
        ("JOEDIT_RAM_GB".into(), h.ram_gb.to_string()),
    ]
}

// ---------- Hardware ----------

/// What this computer has for AI work.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Hardware {
    pub gpu: String,
    #[serde(rename = "vramGB")]
    pub vram_gb: f64,
    #[serde(rename = "freeVramGB", skip_serializing_if = "Option::is_none")]
    pub free_vram_gb: Option<f64>,
    pub unified: bool,
    #[serde(rename = "ramGB")]
    pub ram_gb: f64,
    #[serde(rename = "freeRamGB", skip_serializing_if = "Option::is_none")]
    pub free_ram_gb: Option<f64>,
    #[serde(rename = "diskFreeGB")]
    pub disk_free_gb: f64,
}

static HARDWARE: LazyLock<Hardware> = LazyLock::new(find_hardware);

/// What this computer has for AI work: the graphics chip and its memory, RAM, and free disk where joEdit lives.
/// vram_gb is 0 without a usable GPU. On Apple Silicon the GPU shares the RAM (unified), so vram_gb is the RAM.
/// RAM matters as much as GPU memory: models wait in RAM while parts of them run on a small GPU.
pub fn hardware() -> Hardware {
    HARDWARE.clone()
}

fn find_hardware() -> Hardware {
    let gb = |bytes: f64| round_to(bytes / 1024f64.powi(3), 1);
    let mut system = sysinfo::System::new();
    system.refresh_memory();
    let ram_gb = gb(system.total_memory() as f64);
    // Free RAM is left out on macOS, where it counts only never-used memory (the system frees cache as needed).
    let free_ram_gb = if cfg!(target_os = "macos") { None } else { Some(gb(system.available_memory() as f64)) };
    let lib = dunce::canonicalize(&*LIB).unwrap_or_else(|_| LIB.clone());
    let disks = sysinfo::Disks::new_with_refreshed_list();
    let disk = disks.list().iter().filter(|d| lib.starts_with(d.mount_point())).max_by_key(|d| d.mount_point().as_os_str().len());
    let disk_free_gb = gb(disk.map(|d| d.available_space()).unwrap_or(0) as f64);
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        return Hardware { gpu: "Apple Silicon".into(), vram_gb: ram_gb, free_vram_gb: None, unified: true, ram_gb, free_ram_gb, disk_free_gb };
    }
    // NVIDIA: "NVIDIA GeForce RTX 4060, 8188, 7421" (name, total MiB, free MiB) for the first GPU.
    let line = run("nvidia-smi", &["--query-gpu=name,memory.total,memory.free", "--format=csv,noheader,nounits"])
        .map(|text| text.trim().lines().next().unwrap_or("").to_string())
        .unwrap_or_default(); // no NVIDIA GPU (or its driver)
    let parts: Vec<&str> = line.split(',').map(str::trim).collect();
    let total = js_number(parts.get(1).copied().unwrap_or(""));
    if !parts[0].is_empty() && total > 0.0 {
        let free = js_number(parts.get(2).copied().unwrap_or(""));
        let mib = 1024f64.powi(2);
        return Hardware { gpu: parts[0].into(), vram_gb: gb(total * mib), free_vram_gb: Some(gb(free * mib)), unified: false, ram_gb, free_ram_gb, disk_free_gb };
    }
    Hardware { gpu: "none found".into(), vram_gb: 0.0, free_vram_gb: None, unified: false, ram_gb, free_ram_gb, disk_free_gb }
}

/// How to install uv on this system.
pub const UV_INSTALL: &str = if cfg!(windows) {
    "winget install astral-sh.uv"
} else if cfg!(target_os = "macos") {
    "brew install uv   (or: curl -LsSf https://astral.sh/uv/install.sh | sh)"
} else {
    "curl -LsSf https://astral.sh/uv/install.sh | sh"
};

/// Install a pack: its Python libraries, then its models (`run.py --download`). This is the only time it goes online.
/// The first install can take a while (libraries and models are big).
/// extra: optional models the pack adds on request (e.g. the song pack's "sft,xl"), passed as JOEDIT_EXTRA.
pub fn install_pack(name: &str, extra: &str) -> Result<Answer> {
    let folder = pack_recipe(name)?;
    let recipe = folder.join("pyproject.toml");
    if !pack_runs_here(&pack_toml(name)) {
        bail!("The \"{name}\" pack does not run on {} {} yet (see the environments in {}).", platform(), arch(), path_string(&recipe));
    }
    if !has_program("uv") {
        bail!("Packs need uv (a Python installer). Install it with: {UV_INSTALL}");
    }
    let mut env = pack_environment(name);
    env.push(("JOEDIT_EXTRA".into(), extra.to_string()));
    // Two packs installed at the same moment share the big downloads (PyTorch is 3 GB): the second waits for the first,
    // where uv would give up after 5 minutes.
    env.push(("UV_LOCK_TIMEOUT".into(), "7200".into()));
    let project = path_string(&folder);
    let script = path_string(folder.join("run.py"));
    // Progress is shown on stderr so the person waiting can see something is happening.
    let steps: [Vec<String>; 2] = [strings!["sync", "--project", project], strings!["run", "--project", project, "--no-sync", "python", script, "--download"]];
    for step in steps {
        let mut uv = Process::new("uv");
        uv.args(&step).envs(env.iter().map(|(k, v)| (k, v))).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::inherit());
        let status = spawn_safely(&mut uv).and_then(|mut child| child.wait());
        if !status.is_ok_and(|s| s.success()) {
            bail!("Installing the \"{name}\" pack failed. See the messages above.");
        }
    }
    fs::write(PACK_ENVIRONMENTS.join(name).join("recipe-lock"), pack_lock_sum(name))?;
    fs::write(PACK_ENVIRONMENTS.join(name).join("models-ready"), iso_now())?;
    answer(json!({ "pack": name, "installed": true }))
}

// ---------- Pack workers ----------
// A pack runs as a worker (packs/joedit_pack.py): it loads its models once and keeps them for 10 minutes,
// so the next song or picture skips the loading. run_pack hands it a job through files in .packs/queue/ and waits.
// Only one pack's models use the GPU at a time: a worker waiting for another pack's GPU starts after it leaves.

static QUEUE: LazyLock<PathBuf> = LazyLock::new(|| PACK_ENVIRONMENTS.join("queue"));

/// The pack's worker: { pid, state ("waiting for the GPU", "loading", "ready", "working"), loadSeconds }, if one is running.
/// While it starts, only the id of the program that starts it (uv) is known: { starter, state: "starting" }.
pub fn pack_worker(name: &str) -> Option<Value> {
    let home = PACK_ENVIRONMENTS.join(name);
    let file = home.join("worker.json");
    let worker = read_json_quietly(&file).filter(Value::is_object);
    if let Some(worker) = worker.as_ref().filter(|worker| worker["pid"].is_null() && wrote_it(&worker["starter"], &file)) {
        return Some(worker.clone());
    }
    // The worker holds worker.lock for as long as it runs (joedit_pack.py): that is the final word. (An id in a file left
    // by a worker that crashed may be another program's by now.)
    let held = fs::OpenOptions::new().write(true).open(home.join("worker.lock")).is_ok_and(|lock| lock.try_lock().is_err());
    if !held {
        return None;
    }
    if let Some(worker) = worker.as_ref().filter(|worker| is_running(&worker["pid"])) {
        return Some(worker.clone());
    }
    let pid = fs::read_to_string(home.join("worker.pid")).ok().and_then(|text| text.trim().parse::<u64>().ok());
    let mut found = worker.unwrap_or_else(|| json!({ "state": "working" }));
    found["pid"] = json!(pid);
    Some(found)
}

// The program with this id runs, and did when the file naming it was written: one started later (5 s of doubt, clocks
// are not exact) only got the same id again.
fn wrote_it(pid: &Value, file: &Path) -> bool {
    let Some(id) = pid.as_u64().filter(|_| is_running(pid)) else { return false };
    let written = fs::metadata(file).and_then(|m| m.modified()).ok().and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok());
    let id = sysinfo::Pid::from_u32(id as u32);
    let mut system = sysinfo::System::new();
    system.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[id]), true);
    written.zip(system.process(id)).is_some_and(|(written, program)| program.start_time() <= written.as_secs() + 5)
}

// What a worker runs: a sum of its recipe's program and of joedit_pack.py.
fn recipe_sum(folder: &Path) -> String {
    let files = [folder.join("run.py"), PACK_RECIPES.join("joedit_pack.py")];
    files.iter().map(|file| sha256_of(file).unwrap_or_default()).collect::<Vec<_>>().join(" ")
}

// A worker that still runs an older recipe (from before an update) does not know today's jobs: it finishes what it is
// doing and is stopped, and a new one takes its place.
fn retire_old_worker(name: &str, folder: &Path) {
    while let Some(worker) = pack_worker(name).filter(|worker| worker["recipe"] != recipe_sum(folder)) {
        if worker["state"] != "working" {
            stop_worker(name);
            return;
        }
        job_progress(&format!("{name}: waiting for a worker from before the update to finish"));
        sleep_ms(1000);
    }
}

// Start the pack's worker unless one is running. Its messages go to .packs/<name>/worker.log.
fn start_worker(name: &str) -> Result<()> {
    let folder = pack_recipe(name)?;
    let home = PACK_ENVIRONMENTS.join(name);
    // One joEdit starts it at a time (many may ask at once); the others find it running.
    let starting = fs::OpenOptions::new().create(true).truncate(false).write(true).open(home.join("starting.lock"))?;
    if starting.try_lock().is_err() || pack_worker(name).is_some() {
        return Ok(());
    }
    let log = fs::OpenOptions::new().create(true).append(true).open(home.join("worker.log"))?;
    let mut command = Process::new("uv");
    command
        .args(["run", "--project", &path_string(&folder), "--no-sync", "python", &path_string(folder.join("run.py")), "--serve"])
        .envs(pack_environment(name))
        .env("JOEDIT_RECIPE", recipe_sum(&folder))
        .envs([("HF_HUB_OFFLINE", "1"), ("TRANSFORMERS_OFFLINE", "1"), ("HF_DATASETS_OFFLINE", "1")])
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    let starter = spawn_detached(&mut command).map_err(|error| not_installed("uv", error))?;
    // The worker replaces this with its own id once Python has started (and holds worker.lock from then on).
    write_json_file(home.join("worker.json"), &json!({ "starter": starter, "state": "starting", "recipe": recipe_sum(&folder) }))
    // `starting` is let go here: the next joEdit to ask sees the starter running.
}

// The end of a worker's log, to explain a failure.
fn worker_log(name: &str) -> String {
    let text = fs::read_to_string(PACK_ENVIRONMENTS.join(name).join("worker.log")).unwrap_or_default();
    let lines: Vec<&str> = text.trim().split('\n').collect();
    lines[lines.len().saturating_sub(12)..].join("\n")
}

// What a job is doing, for people waiting: "loading the models", "making 3/8, about 20 s left".
fn describe_progress(worker: Option<&Value>, progress: Option<&Value>) -> String {
    let Some(progress) = progress else {
        let state = worker.and_then(|w| w["state"].as_str()).unwrap_or("");
        return match state {
            "" | "ready" => "starting".into(),
            "working" => "working".into(),
            "loading" => "loading the models".into(),
            other => other.into(),
        };
    };
    let step = match (progress["step"].as_f64(), progress["total"].as_f64()) {
        (Some(step), Some(total)) if step != 0.0 && total != 0.0 => format!(" {step}/{total}"),
        _ => String::new(),
    };
    let left = progress["eta"].as_f64().filter(|eta| *eta != 0.0).map(|eta| format!(", about {} left", format_seconds(eta))).unwrap_or_default();
    format!("{}{step}{left}", progress["phase"].as_str().unwrap_or("working"))
}

fn format_seconds(seconds: f64) -> String {
    if seconds >= 90.0 { format!("{} min", js_round(seconds / 60.0)) } else { format!("{} s", js_round(seconds)) }
}

// The pack job this program is waiting for: Ctrl+C (or `jobs cancel`) stops it too.
static WAITING_FOR: Mutex<Option<PathBuf>> = Mutex::new(None);
static STOP_HANDLER: std::sync::Once = std::sync::Once::new();
static STOPPING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

// Ctrl+C, or `jobs cancel` (which also stops the programs this one started): call off the pack job it waits for,
// delete its temporary folders and leave. A temporary output file (see run_cli) is in a temporary folder's place.
fn stop_now() {
    STOPPING.store(true, std::sync::atomic::Ordering::SeqCst);
    drop(SPAWNING.lock().unwrap_or_else(|e| e.into_inner())); // a program just being started is in the list of what to stop
    if let Some(base) = WAITING_FOR.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let request = with_suffix(&base, ".json");
        if request.exists() {
            let _ = fs::remove_file(request); // not taken yet: never start it
        } else if with_suffix(&base, ".running").exists() {
            let _ = fs::write(with_suffix(&base, ".cancel"), ""); // taken: the worker stops at its next progress report
        }
    }
    end_tree(std::process::id(), false); // what it started: ffmpeg, Blender, the audio engine ...
    let folders = std::mem::take(&mut *TEMP_FOLDERS.lock().unwrap_or_else(|e| e.into_inner()));
    for folder in folders {
        let _ = fs::remove_dir_all(folder);
    }
    if let Some((temporary, _)) = TEMPORARY_OUTPUT.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let _ = fs::remove_file(temporary);
    }
    // The messages files of the programs it was running (their Drop never runs now).
    for file in std::mem::take(&mut *MESSAGE_FILES.lock().unwrap_or_else(|e| e.into_inner())) {
        let _ = fs::remove_file(file);
    }
    std::process::exit(130);
}

// The temporary output file of the command running now and its real name (see run_cli), deleted if the program is stopped.
static TEMPORARY_OUTPUT: Mutex<Option<(String, String)>> = Mutex::new(None);

fn with_suffix(base: &Path, suffix: &str) -> PathBuf {
    PathBuf::from(format!("{}{suffix}", base.display()))
}

/// Run a job in a pack (its run.py arguments) and return its JSON result. Packs run offline: their models are in .packs/.
/// While it works, progress is printed to stderr every few seconds (every step in a background job, for `jobs`).
pub fn run_pack<S: AsRef<str>>(name: &str, args: &[S]) -> Result<Value> {
    let recipe = pack_recipe(name)?;
    if !is_pack_installed(name) {
        bail!("The \"{name}\" pack is not installed (or its models are missing). Run: {CLI} install {name}");
    }
    fs::create_dir_all(&*QUEUE)?;
    clean_queue();
    retire_old_worker(name, &recipe);
    let id = format!("{}-{}-{}", base36(now_ms()), std::process::id(), random_id(4));
    let base = QUEUE.join(&id);
    let args: Vec<&str> = args.iter().map(|a| a.as_ref()).collect();
    // The worker is shared and started elsewhere: it works in this program's folder, so relative paths mean the same.
    let cwd = std::env::current_dir().map(path_string).unwrap_or_default();
    write_json_file(with_suffix(&base, ".json"), &json!({ "pack": name, "args": args, "cwd": cwd }))?;
    *WAITING_FOR.lock().unwrap_or_else(|e| e.into_inner()) = Some(base.clone());
    STOP_HANDLER.call_once(|| {
        let _ = ctrlc::set_handler(stop_now);
    });
    let result = wait_for_pack(name, &base);
    *WAITING_FOR.lock().unwrap_or_else(|e| e.into_inner()) = None;
    for leftover in [".json", ".cancel"] {
        let _ = fs::remove_file(with_suffix(&base, leftover));
    }
    result
}

// Queue files of programs that are gone (stopped by force before they read their answer): their requests are
// never started and their answers and progress are deleted. A queue file's name holds its program's id.
fn clean_queue() {
    let Ok(entries) = fs::read_dir(&*QUEUE) else { return };
    let mut checked: HashMap<String, bool> = HashMap::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".running") {
            continue; // being worked on: the worker cleans it up
        }
        let Some(pid) = name.split('-').nth(1).filter(|pid| pid.chars().all(|c| c.is_ascii_digit())) else { continue };
        let gone = *checked.entry(pid.to_string()).or_insert_with(|| !is_running(&json!(pid.parse::<u64>().unwrap_or(0))));
        if gone {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn wait_for_pack(name: &str, base: &Path) -> Result<Value> {
    let (request, answer_file) = (with_suffix(base, ".json"), with_suffix(base, ".result.json"));
    let mut starts = 0;
    let mut said = String::new();
    let mut said_at: Option<Instant> = None;
    loop {
        if let Some(outcome) = read_json_quietly(&answer_file) {
            let _ = fs::remove_file(&answer_file);
            if outcome["ok"] != true {
                let error = match &outcome["error"] {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                bail!("The {name} pack: {error}");
            }
            return Ok(outcome["result"].clone());
        }
        let worker = pack_worker(name);
        if worker.is_none() {
            let waiting = request.exists();
            // The job was taken and its worker stopped (crashed, or ran out of memory) without an answer.
            if !waiting && !answer_file.exists() {
                bail!("The {name} pack stopped while working.\n{}", worker_log(name));
            }
            if waiting && starts >= 2 {
                bail!("The {name} pack could not start.\n{}", worker_log(name));
            }
            if waiting {
                start_worker(name)?;
                starts += 1;
            }
        }
        let now = format!("{name}: {}", describe_progress(worker.as_ref(), read_json_quietly(with_suffix(base, ".progress.json")).as_ref()));
        if std::env::var_os("JOEDIT_JOB").is_some() {
            job_progress(&now); // a job's log follows every step
        } else if now != said && said_at.is_none_or(|at| at.elapsed() > Duration::from_secs(5)) {
            eprintln!("{now}");
            said = now;
            said_at = Some(Instant::now());
        }
        sleep_ms(250);
    }
}

/// Stop every pack worker now (frees their memory), and say which were stopped.
pub fn stop_workers() -> Vec<String> {
    list_packs().into_iter().map(|pack| pack.name).filter(|name| stop_worker(name)).collect()
}

fn stop_worker(name: &str) -> bool {
    let Some(worker) = pack_worker(name) else { return false };
    let mut stopped = false;
    for pid in [worker["pid"].as_u64(), worker["starter"].as_u64()].into_iter().flatten() {
        stopped |= kill_tree(pid as u32);
    }
    let _ = fs::remove_file(PACK_ENVIRONMENTS.join(name).join("worker.json"));
    stopped
}

// ---------- AI models ----------
// Open AI models that run inside joEdit (ONNX Runtime via `ort`, text via `tokenizers`): no Python, no API keys,
// no internet. Models live in .models/<repo>/ inside joEdit. Each one is added once, when a task needs it, with
// `joedit install <name>`; after that every command runs fully offline.

#[derive(Debug, Clone, Serialize)]
pub struct AiModel {
    pub repo: &'static str,
    pub files: Vec<String>,
    pub does: &'static str,
    pub license: &'static str,
    /// The repo's commit the files come from: "main" (the newest), or a pinned commit.
    pub revision: &'static str,
    /// Another model that is installed with this one (clone: the watermark it puts on every voice).
    pub with: Option<&'static str>,
    /// The add-on that runs it: "onnxruntime", or "audio" (audio.cpp: sounds, the expressive voice, talking photos).
    pub engine: &'static str,
}

// The files of a Whisper model (the encoder hears, the decoder writes the words).
fn whisper_files(encoder: &str) -> Vec<String> {
    let mut files = strings!["config.json", "generation_config.json", "preprocessor_config.json", "tokenizer.json", "tokenizer_config.json"];
    files.extend(strings![format!("onnx/{encoder}.onnx"), "onnx/decoder_model_merged_q4.onnx"]);
    files
}

/// Every AI model joEdit can add, by name.
pub static AI_MODELS: LazyLock<IndexMap<&'static str, AiModel>> = LazyLock::new(|| {
    let model = |repo, files: Vec<String>, does, license| AiModel { repo, files, does, license, revision: "main", with: None, engine: "onnxruntime" };
    IndexMap::from([
        ("whisper", model("onnx-community/whisper-base_timestamped", whisper_files("encoder_model"), "listen transcribe, captions: speech to text with the time of every word (~100 languages). 210 MB", "MIT")),
        ("whisper-tiny", model("onnx-community/whisper-tiny_timestamped", whisper_files("encoder_model"), "transcribe --model tiny: fastest, rougher. 120 MB", "MIT")),
        ("whisper-small", model("onnx-community/whisper-small_timestamped", whisper_files("encoder_model"), "transcribe --model small: more accurate. 590 MB", "MIT")),
        ("whisper-turbo", model("onnx-community/whisper-large-v3-turbo_timestamped", whisper_files("encoder_model_q4"), "transcribe --model turbo: most accurate. 760 MB", "MIT")),
        (
            "kokoro",
            model(
                "onnx-community/Kokoro-82M-v1.0-ONNX",
                // The model, plus one small file per voice (voices/af_heart.bin …).
                strings!["config.json", "tokenizer.json", "tokenizer_config.json", "onnx/model.onnx"]
                    .into_iter()
                    .chain(crate::areas::voice::VOICES.iter().map(|(name, _)| format!("voices/{name}.bin")))
                    .collect(),
                "voice speak, movie voiceover: natural voices in English, Spanish, French, Italian and Portuguese. 330 MB",
                "Apache-2.0",
            ),
        ),
        ("cutout", model("onnx-community/BiRefNet_lite-ONNX", strings!["config.json", "onnx/model.onnx"], "picture cutout, video reframe --follow: remove the background. 225 MB", "MIT")),
        (
            "depth",
            model("onnx-community/depth-anything-v2-small", strings!["config.json", "preprocessor_config.json", "onnx/model.onnx"], "picture depth, picture parallax: how far away everything is. 100 MB", "Apache-2.0"),
        ),
        (
            "vision",
            model(
                "onnx-community/siglip2-base-patch16-224-ONNX",
                strings!["config.json", "preprocessor_config.json", "tokenizer.json", "tokenizer_config.json", "special_tokens_map.json", "onnx/vision_model.onnx", "onnx/text_model_quantized.onnx"],
                "look find, look index: search pictures and video by meaning (SigLIP 2). 660 MB",
                "Apache-2.0",
            ),
        ),
        (
            "objects",
            model(
                "onnx-community/dfine_s_coco-ONNX",
                strings!["config.json", "preprocessor_config.json", "onnx/model.onnx"],
                "look objects, look track: find and follow 80 kinds of things (people, cars, dogs, cups ...) (D-FINE). 42 MB",
                "Apache-2.0",
            ),
        ),
        (
            "sounds",
            model(
                "Xenova/clap-htsat-unfused",
                strings!["config.json", "preprocessor_config.json", "tokenizer.json", "tokenizer_config.json", "special_tokens_map.json", "onnx/audio_model.onnx", "onnx/text_model_quantized.onnx"],
                "listen find, look index: search sounds by description (\"dog barking\", \"applause\") (CLAP). 245 MB",
                "Apache-2.0",
            ),
        ),
        (
            "read",
            model(
                "onnx-community/Florence-2-base-ft",
                strings![
                    "config.json", "generation_config.json", "preprocessor_config.json", "tokenizer.json", "tokenizer_config.json",
                    "special_tokens_map.json", "added_tokens.json", "vocab.json", "merges.txt",
                    "onnx/vision_encoder.onnx", "onnx/embed_tokens.onnx", "onnx/encoder_model_q4.onnx", "onnx/decoder_model_merged_q4.onnx"
                ],
                "look read, look index: read the text in pictures and video, with where it is (Florence-2). 620 MB",
                "MIT",
            ),
        ),
        ("speakers", model("Xenova/wavlm-base-plus-sv", strings!["config.json", "preprocessor_config.json", "onnx/model.onnx"], "listen speakers: who speaks when, from voice fingerprints (WavLM). 400 MB", "MIT")),
        ("faces", model("opencv/face_detection_yunet", strings!["face_detection_yunet_2023mar.onnx"], "look faces, look track --what face, video blur-faces: find faces (YuNet). 0.2 MB", "MIT")),
        (
            "stems",
            // Demucs v4 (htdemucs) as one ONNX file, the spectrogram steps inside it; its weights stored as 16-bit.
            AiModel {
                revision: "d54ed9eb60e258ea82131c6ee14578628816456a",
                ..model("StemSplitio/htdemucs-onnx", strings!["htdemucs_fp16weights.onnx"], "voice stems: split music into vocals, drums, bass and other (Demucs v4). 170 MB", "MIT")
            },
        ),
        (
            "clone",
            AiModel {
                // Resemble AI's Chatterbox, exported to ONNX by onnx-community (pinned: voice.rs reads one table of
                // embed_tokens.onnx_data at a fixed place).
                revision: "3cab09af388d3f02bba43443fce88c1f4525ac43",
                with: Some("watermark"),
                ..model(
                    "onnx-community/chatterbox-ONNX",
                    ["tokenizer.json", "onnx/speech_encoder.onnx", "onnx/embed_tokens.onnx", "onnx/language_model.onnx", "onnx/conditional_decoder.onnx"]
                        .into_iter()
                        .flat_map(|file| if file.ends_with(".onnx") { vec![file.to_string(), format!("{file}_data")] } else { vec![file.to_string()] })
                        .collect(),
                    "voice clone: say new words in the voice of a short sample, with consent (Chatterbox). 3.3 GB",
                    "MIT",
                )
            },
        ),
        (
            "watermark",
            AiModel {
                // Resemble AI's Perth watermarker (the one Chatterbox uses), exported to ONNX with its weights unchanged.
                revision: "1c22fd5ff7c3a5a5d9091a02175bf7e7a1d7970d",
                ..model(
                    "codebucketsolutions/perth-onnx",
                    strings!["perth_embed.onnx", "perth_detect.onnx", "LICENSE"],
                    "voice clone: the inaudible Perth watermark on every cloned voice, and its detector (installed with clone). 56 MB",
                    "MIT",
                )
            },
        ),
        // The models the audio engine runs (audio.cpp's own GGUF files of each model, 8-bit where that keeps the quality).
        (
            "sfx",
            AiModel {
                revision: "11e3c47bb075d56ca5ecce2a71efd10a912188a9",
                engine: "audio",
                ..model("audio-cpp/audio.cpp-gguf", strings!["MOSS-SoundEffect-v2-GGUF/moss-soundeffect-v2-q8_0.gguf"], "sound generate: any sound effect or ambience from a description (MOSS-SoundEffect v2). 4 GB", "Apache-2.0")
            },
        ),
        (
            "stable-audio",
            AiModel {
                revision: "11e3c47bb075d56ca5ecce2a71efd10a912188a9",
                engine: "audio",
                ..model(
                    "audio-cpp/audio.cpp-gguf",
                    strings!["Stable-Audio-3-Small-SFX-GGUF/stable-audio-3-small-sfx-q8_0.gguf"],
                    "sound generate: the same in seconds, in stereo, up to 2 minutes (Stable Audio 3 small-sfx). Its licence has conditions: see --accept-licence. 1.7 GB",
                    "Stability AI Community License and Gemma Terms of Use",
                )
            },
        ),
        (
            "expressive",
            AiModel {
                revision: "2eb8d37c7f10672e69c8aa33091baa04c461b66c",
                engine: "audio",
                ..model("audio-cpp/Ming-3.0-TTS-0.5B-GGUF", strings!["ming-3.0-tts-0.5b-q8_0.gguf", "LICENSE"], "voice speak --style: a voice that takes direction, laughs and sighs, in 7 languages (Ming 3.0 TTS). 1.7 GB", "MIT")
            },
        ),
        (
            "talk",
            AiModel {
                revision: "fbf257f22b6d3ea3715eb1ba75a66b9ec255341e",
                engine: "audio",
                ..model("audio-cpp/TalkingHead-GGUF", strings!["talkinghead-realtime-f16.gguf", "LICENSE", "NOTICE"], "video talk: a photo of a face speaks a voice recording, with consent (Ampixa TalkingHead). 195 MB", "Apache-2.0")
            },
        ),
    ])
});

/// What must be accepted before a model with licence conditions is installed: (name, the conditions in short).
/// `joedit install <name>` prints them and stops until --accept-licence is given; the acceptance is kept in
/// .models/licences.json.
pub const LICENCE_CONDITIONS: &[(&str, &str)] = &[(
    "stable-audio",
    "Stable Audio 3 is under the Stability AI Community License (https://stability.ai/license). In short: \
     commercial use is free while you and your affiliates earn under US$1M a year (above that you need an enterprise licence); \
     commercial users must register with Stability AI; products must show \"Powered by Stability AI\"; its sounds may not train other \
     foundation models. Its text encoder is under Google's Gemma Terms of Use (https://ai.google.dev/gemma/terms). \
     The sfx model (Apache-2.0) does the same job without conditions, slower.",
)];

// The conditions of a model were accepted, by somebody who was asked (`file`: .models/licences.json).
fn is_licence_accepted(name: &str, file: &Path) -> bool {
    read_json_quietly(file).is_some_and(|record| record[name]["accepted"].is_string())
}

/// Stop until the conditions of a model were accepted: now, or earlier (written in the `file`).
pub fn check_licence(name: &str, conditions: &str, accepted: bool, file: &Path) -> Result<()> {
    if is_licence_accepted(name, file) {
        return Ok(());
    }
    if !accepted {
        bail!("{conditions}\nTo accept these conditions and install it: {CLI} install {name} --accept-licence");
    }
    let mut record = if file.exists() { read_json(&path_string(file))? } else { json!({}) };
    record[name] = json!({ "accepted": iso_now(), "conditions": conditions });
    if let Some(folder) = file.parent() {
        fs::create_dir_all(folder)?;
    }
    write_json_file(file, &record)
}

/// The folder a model lives in.
pub fn model_folder(name: &str) -> Result<PathBuf> {
    let Some(model) = AI_MODELS.get(name) else {
        bail!("Unknown AI model \"{name}\". Models: {}", AI_MODELS.keys().copied().collect::<Vec<_>>().join(", "));
    };
    Ok(MODELS.join(model.repo))
}

/// Its files are here, and its licence conditions, if it has some, were accepted.
pub fn is_model_installed(name: &str) -> bool {
    let (Some(model), Ok(folder)) = (AI_MODELS.get(name), model_folder(name)) else { return false };
    if LICENCE_CONDITIONS.iter().any(|(n, _)| *n == name) && !is_licence_accepted(name, &MODELS.join("licences.json")) {
        return false;
    }
    model.files.iter().all(|file| folder.join(file).exists()) && model.with.is_none_or(is_model_installed)
}

/// The model's folder, or a clear message saying how to add it.
pub fn require_model(name: &str) -> Result<PathBuf> {
    if !is_model_installed(name) {
        bail!("This needs the \"{name}\" AI model. Add it once with: {CLI} install {name}");
    }
    model_folder(name)
}

/// Every model: { name, does, license, installed }.
pub fn list_models() -> Vec<Value> {
    AI_MODELS.iter().map(|(name, m)| json!({ "name": name, "does": m.does, "license": m.license, "installed": is_model_installed(name) })).collect()
}

/// Download a file for an install (models, assets and updates; commands never do this).
/// It streams to <target>.part and only gets its real name when complete. A dropped connection
/// is tried again up to 3 times, carrying on from where it stopped.
pub fn download(url: &str, target: &Path) -> Result<()> {
    if let Some(folder) = target.parent() {
        fs::create_dir_all(folder)?;
    }
    let part = with_suffix(target, ".part");
    let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut attempt = 1;
    loop {
        match download_once(url, &part) {
            Ok(()) => {
                fs::rename(&part, target)?;
                return Ok(());
            }
            // Not there (404) or refused: trying again would not help.
            Err(error) if error.to_string().starts_with("http status: 4") => bail!("Downloading {name} failed: {url} answered {error:#}."),
            Err(error) if attempt == 3 => bail!("Downloading {name} failed: {error:#}. Run the same install again to carry on."),
            Err(error) => eprintln!("  connection dropped ({error:#}), trying again..."),
        }
        attempt += 1;
    }
}

fn download_once(url: &str, part: &Path) -> Result<()> {
    let have = fs::metadata(part).map(|m| m.len()).unwrap_or(0);
    let mut request = ureq::get(url);
    if have > 0 {
        request = request.header("Range", format!("bytes={have}-"));
    }
    let response = request.call().map_err(|error| anyhow!("{error}"))?;
    let carry_on = have > 0 && response.status().as_u16() == 206; // 206 = the rest of the file
    let mut file = fs::OpenOptions::new().create(true).write(true).append(carry_on).truncate(!carry_on).open(part)?;
    std::io::copy(&mut response.into_body().into_reader(), &mut file)?;
    Ok(())
}

// Add a model to .models/ (the only step that goes online), and the add-on it runs on (onnxruntime or audio).
// Nothing is downloaded before the model's licence conditions, if it has some, are accepted.
fn install_model(name: &str, accept_licence: bool) -> Result<Answer> {
    let folder = model_folder(name)?;
    let model = &AI_MODELS[name];
    if let Some((_, conditions)) = LICENCE_CONDITIONS.iter().find(|(n, _)| *n == name) {
        check_licence(name, conditions, accept_licence, &MODELS.join("licences.json"))?;
    }
    if model.engine == "audio" {
        audio_engine_here()?;
    }
    if !(find_add_on(model.engine)?.current)() && !is_source_checkout() {
        install_add_on(model.engine)?;
    }
    if let Some(with) = model.with {
        install_model(with, false)?; // its own conditions are asked on their own
    }
    for file in &model.files {
        let target = folder.join(file);
        if target.exists() {
            continue;
        }
        eprintln!("Adding {name}: {file}");
        download(&format!("https://huggingface.co/{}/resolve/{}/{file}", model.repo, model.revision), &target)?;
    }
    answer(json!({ "model": name, "installed": true }))
}

static LOADED_MODELS: LazyLock<Mutex<HashMap<String, Arc<dyn Any + Send + Sync>>>> = LazyLock::new(Default::default);

/// Load each model once per run, even when many frames or files use it. `key` names it; `load` makes it.
pub fn load_model<T: Send + Sync + 'static>(key: &str, load: impl FnOnce() -> Result<T>) -> Result<Arc<T>> {
    let found = LOADED_MODELS.lock().unwrap_or_else(|e| e.into_inner()).get(key).cloned();
    if let Some(found) = found {
        return found.downcast::<T>().map_err(|_| anyhow!("The model \"{key}\" was loaded as another type."));
    }
    // Loading happens outside the lock (it can be slow, and a loader may load other models).
    let loaded: Arc<dyn Any + Send + Sync> = Arc::new(load()?);
    let mut models = LOADED_MODELS.lock().unwrap_or_else(|e| e.into_inner());
    let kept = models.entry(key.to_string()).or_insert(loaded).clone();
    kept.downcast::<T>().map_err(|_| anyhow!("The model \"{key}\" was loaded as another type."))
}

/// The model files that run on the GPU: the ones that measured faster there with the same output (M5 Pro, ONNX Runtime
/// 1.31 with its WebGPU plug-in 0.5.0; milliseconds per run on the CPU and on the GPU). Not here, also measured: vision
/// and sounds (about 1.4x, but slower than the CPU when the GPU is busy), faces (no faster), stems (1.3x, but it needs
/// 8 GB) and cutout (the plug-in cannot run it).
const GPU_MODELS: &[(&str, &str)] = &[
    ("depth", "onnx/model.onnx"),            // 127 → 59
    ("objects", "onnx/model.onnx"),          // 42 → 21
    ("read", "onnx/vision_encoder.onnx"),    // 375 → 194
    ("read", "onnx/encoder_model_q4.onnx"),  // 100 → 27
    ("whisper", "onnx/encoder_model.onnx"),  // 77 → 35
    ("speakers", "onnx/model.onnx"),         // 68 → 31
];

/// One ONNX file of an installed model, ready to run with ONNX Runtime (lock it to run: `session.lock()`).
/// file: e.g. "onnx/model.onnx". It runs on the GPU when it is one of GPU_MODELS and this computer can, else on the CPU
/// (always there with JOEDIT_AI_CPU=1).
pub fn onnx_model(name: &str, file: &str) -> Result<Arc<Mutex<ort::session::Session>>> {
    let path = require_model(name)?.join(file);
    load_model(&format!("onnx:{}", path.display()), || {
        let environment = onnx_environment()?;
        let builder = || ort::session::Session::builder(&environment).map_err(|e| anyhow!("{e}"));
        if GPU_MODELS.contains(&(name, file)) && onnx_gpu(&environment) {
            let gpu = environment.devices().filter(|device| device.ep().is_ok_and(|ep| ep == "WebGpuExecutionProvider")).take(1);
            // A GPU that cannot load it is no reason to stop: the CPU can.
            if let Ok(session) = builder()?.with_devices(gpu, None).map_err(|e| anyhow!("{e}")).and_then(|mut b| b.commit_from_file(&path).map_err(|e| anyhow!("{e}"))) {
                return Ok(Mutex::new(session));
            }
        }
        // On the CPU, like Transformers.js did: ort's default hands models to CoreML on macOS, which can stall for minutes.
        let cpu = environment.devices().filter(|device| device.ep().is_ok_and(|ep| ep == "CPUExecutionProvider")).take(1);
        let session = builder()?
            .with_devices(cpu, None)
            .map_err(|e| anyhow!("{e}"))?
            .commit_from_file(&path)
            .map_err(|e| anyhow!("Could not load {}: {e}", path.display()))?;
        Ok(Mutex::new(session))
    })
}

// True when AI models can run on this computer's GPU: ONNX Runtime's GPU plug-in is there, loads (once per run) and
// finds one.
fn onnx_gpu(environment: &ort::environment::Environment) -> bool {
    static READY: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *READY.get_or_init(|| {
        let Some((_, _, library)) = onnx_gpu_build(std::env::consts::OS, std::env::consts::ARCH) else { return false };
        let library = LIBS.join("onnxruntime").join(library);
        if std::env::var("JOEDIT_AI_CPU").is_ok_and(|v| !v.is_empty()) || !library.exists() {
            return false;
        }
        without_stderr(|| environment.register_ep_library("webgpu", dunce::simplified(&library)).is_ok())
            && environment.devices().any(|device| device.ep().is_ok_and(|ep| ep == "WebGpuExecutionProvider"))
    })
}

// Run something with this program's error messages switched off for that moment. Loading the GPU plug-in makes macOS
// print "Class MATStreamingSessionDelegate is implemented in both ... mysterious crashes" (Microsoft put the same
// class for its usage data in both libraries, which joEdit turns off), which means nothing here.
#[cfg(unix)]
fn without_stderr<T>(work: impl FnOnce() -> T) -> T {
    use std::os::fd::AsRawFd;
    let Ok(nowhere) = fs::OpenOptions::new().write(true).open("/dev/null") else { return work() };
    let kept = unsafe { libc::dup(2) };
    if kept < 0 {
        return work();
    }
    unsafe { libc::dup2(nowhere.as_raw_fd(), 2) };
    let result = work();
    unsafe {
        libc::dup2(kept, 2);
        libc::close(kept);
    }
    result
}

#[cfg(not(unix))]
fn without_stderr<T>(work: impl FnOnce() -> T) -> T {
    work()
}

static ONNX: std::sync::OnceLock<ort::environment::Environment> = std::sync::OnceLock::new();

/// ONNX Runtime, started once per run (sessions are made with `Session::builder(&onnx_environment()?)`).
/// It is not part of the program: its library is loaded from libs/onnxruntime (`joedit install onnxruntime`;
/// in a source checkout build.rs puts it there).
pub fn onnx_environment() -> Result<ort::environment::Environment> {
    // One thread starts it: ONNX Runtime refuses a second start.
    static STARTING: Mutex<()> = Mutex::new(());
    let _one = STARTING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(environment) = ONNX.get() {
        return Ok(environment.clone());
    }
    require_add_on("onnxruntime")?;
    let library = onnxruntime_file();
    // By its full path: Windows has an older onnxruntime.dll of its own in System32.
    let environment = ort::init_from(dunce::simplified(&library))
        .map_err(|e| anyhow!("Could not load ONNX Runtime ({e}). Install it again: joedit install onnxruntime"))?
        .with_name("joedit")
        .with_telemetry(false)
        .build()
        .map_err(|e| anyhow!("Could not start ONNX Runtime: {e}"))?;
    Ok(ONNX.get_or_init(|| environment).clone())
}

/// Install ONNX Runtime, the engine every ONNX AI model runs on, into a folder (libs/onnxruntime).
pub fn install_onnxruntime(folder: &Path) -> Result<()> {
    eprintln!("Adding the onnxruntime add-on (ONNX Runtime {ONNXRUNTIME_VERSION})");
    fetch_onnxruntime(folder, std::env::consts::OS, std::env::consts::ARCH).map_err(|e| anyhow!(e))?;
    // Without the GPU plug-in AI models still run, on the CPU: the next `joedit setup` tries again.
    if let Err(error) = fetch_onnx_gpu(folder, std::env::consts::OS, std::env::consts::ARCH) {
        warn(&format!("{error}. AI models will run on the CPU."));
    }
    Ok(())
}

/// ONNX Runtime's library in the onnxruntime add-on (libonnxruntime.dylib, onnxruntime.dll ...).
pub fn onnxruntime_file() -> PathBuf {
    LIBS.join("onnxruntime").join(format!("{}onnxruntime{}", std::env::consts::DLL_PREFIX, std::env::consts::DLL_SUFFIX))
}

// ---------- The audio engine (audio.cpp) ----------
// A program beside joEdit (the audio add-on) that runs the sound effect, expressive voice and talking photo models on
// the GPU: Metal on a Mac, Vulkan elsewhere, or the processor when there is no GPU.

/// Fails where there is no audio engine, saying what works there instead.
pub fn audio_engine_here() -> Result<()> {
    let (os, arch) = (std::env::consts::OS, std::env::consts::ARCH);
    if audiocpp_build(os, arch).is_none() {
        bail!(
            "The audio engine (generated sounds, the expressive voice, talking photos) has no build for {os} {arch}. Here, use: {CLI} sound sfx or sound design for effects, {CLI} voice speak --engine kokoro for speech."
        );
    }
    Ok(())
}

/// A model's file and its engine are here (or an error that says how to add them). Answers the model file.
pub fn require_audio_model(name: &str) -> Result<PathBuf> {
    audio_engine_here()?;
    let folder = require_model(name)?;
    require_add_on("audio")?;
    Ok(folder.join(&AI_MODELS[name].files[0]))
}

/// The audio engine, ready to be given its job: `audio_engine(name, family, task, backend)`.
/// backend: "" for the best this computer has, "cpu" for the processor.
pub fn audio_engine(model: &str, family: &str, task: &str, backend: &str) -> Result<Process> {
    let file = require_audio_model(model)?;
    let best = if cfg!(all(target_os = "macos", target_arch = "aarch64")) { "metal" } else { "best" };
    let mut command = Process::new(LIBS.join("audio").join(exe_name("audiocpp_cli")));
    // NVIDIA cards on Vulkan: their newest matrix path (cooperative matrix 2) turns every MOSS sound into hiss, with no
    // error (RTX 4060, driver 610.88, audio.cpp 0.9.9). Without it the sound is the processor's, and nothing is slower.
    command.env("GGML_VK_DISABLE_COOPMAT2", "1");
    command.args(["--family", family, "--task", task, "--backend", if backend.is_empty() { best } else { backend }, "--model"]).arg(file).stdin(Stdio::null());
    // Its default is 4 threads. With one per core they wait on each other when the computer is busy (measured on an
    // M5 Pro: finding a face took 0.6 s with 4 and 129 s with 15); where the processor may do all the work, half the cores.
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    let threads = if cfg!(target_os = "macos") { 4 } else { (cores / 2).clamp(1, 16) };
    command.args(["--threads", &threads.to_string()]);
    Ok(command)
}

/// Run a job on the audio engine and wait for it. One job at a time. On the GPU; when that fails (an old driver, too
/// little memory), once more on the processor, and the answer is a note saying so.
pub fn run_audio_engine(model: &str, family: &str, task: &str, args: &[String]) -> Result<Option<String>> {
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let output = output_safely(audio_engine(model, family, task, "")?.args(args))?;
    if output.status.success() {
        return Ok(None);
    }
    let error = audio_engine_error(&String::from_utf8_lossy(&output.stderr));
    if !output_safely(audio_engine(model, family, task, "cpu")?.args(args))?.status.success() {
        bail!("The audio engine failed: {error}");
    }
    Ok(Some(format!("Made on the processor, which is slow, because the GPU failed: {error}")))
}

/// The line of the audio engine's messages that says what went wrong.
pub fn audio_engine_error(messages: &str) -> String {
    let lines = || messages.lines().map(str::trim).filter(|line| !line.is_empty());
    lines().find_map(|line| line.strip_prefix("audiocpp_cli failed: ")).or_else(|| lines().next_back()).unwrap_or("it stopped without a message").to_string()
}

/// Keep how many seconds a generator took on this computer (.models/seconds.json), for `can_generate`.
pub fn remember_seconds(what: &str, seconds: f64) {
    let file = MODELS.join("seconds.json");
    let mut all = read_json(&path_string(&file)).ok().filter(Value::is_object).unwrap_or_else(|| json!({}));
    all[what] = json!(round_to(seconds, 1));
    let _ = write_json_file(file, &all);
}

/// How many seconds a generator took the last time on this computer (null: never run).
pub fn seconds_last_time(what: &str) -> Value {
    read_json(&path_string(MODELS.join("seconds.json"))).map(|all| all[what].clone()).unwrap_or(Value::Null)
}

// ---------- Assets ----------
// Assets are free downloads (instrument sounds, helper programs) saved in .assets/<name>.
// Install one with: joedit install <name>

#[derive(Debug, Clone, Serialize)]
pub struct AssetFile {
    pub url: String,
    pub path: String, // where it goes inside .assets/<name>/ (may include sub-folders)
    pub unzip: bool,  // a zip that is unpacked there
}

#[derive(Debug, Clone)]
pub struct Asset {
    pub name: &'static str,
    pub description: &'static str,
    pub license: &'static str,
    pub files: Vec<AssetFile>,
    /// Or: a step that installs it into its folder (.assets/<name>).
    pub install: Option<fn(&Path) -> Result<()>>,
}

// The name release zips of the GPU helper programs use for this system.
fn helper_system() -> &'static str {
    if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(windows) {
        "windows"
    } else {
        "ubuntu"
    }
}

/// Optional downloads, added only by `joedit install <name>` into .assets/. (The fonts are built in; Three.js is the three add-on.)
pub static ASSET_LIST: LazyLock<Vec<Asset>> = LazyLock::new(|| {
    let file = |url: String, path: &str, unzip| AssetFile { url, path: path.to_string(), unzip };
    vec![
        Asset {
            name: "instruments",
            description: "Instrument sounds for music compose: GeneralUser GS (259 instruments) and MuseScore General (fuller orchestra, piano and drums). 72 MB.",
            license: "GeneralUser GS License v2.0 (free for any use); MuseScore General: MIT",
            files: vec![
                file("https://raw.githubusercontent.com/mrbumpy409/GeneralUser-GS/main/GeneralUser-GS.sf2".into(), "GeneralUser-GS.sf2", false),
                file("https://ftp.osuosl.org/pub/musescore/soundfont/MuseScore_General/MuseScore_General.sf3".into(), "MuseScore_General.sf3", false),
            ],
            install: None,
        },
        Asset {
            name: "upscaler",
            description: "Real-ESRGAN: makes pictures and video frames 2-4x bigger with AI-sharpened detail (runs on the GPU via Vulkan/Metal). 50 MB.",
            license: "BSD-3-Clause",
            files: vec![file(
                format!("https://github.com/xinntao/Real-ESRGAN/releases/download/v0.2.5.0/realesrgan-ncnn-vulkan-20220424-{}.zip", helper_system()),
                "upscaler.zip",
                true,
            )],
            install: None,
        },
        Asset {
            name: "interpolator",
            description: "RIFE: invents in-between video frames with AI (smooth slow motion, 24 → 48/60 fps; runs on the GPU via Vulkan/Metal). 440 MB.",
            license: "MIT",
            files: vec![file(
                format!("https://github.com/nihui/rife-ncnn-vulkan/releases/download/20221029/rife-ncnn-vulkan-20221029-{}.zip", helper_system()),
                "interpolator.zip",
                true,
            )],
            install: None,
        },
        Asset {
            name: "browser",
            description: "A headless Chrome for HTML pages (graphics render and still), only needed if Google Chrome or Chromium is not installed.",
            license: "BSD (Chromium)",
            files: vec![],
            install: Some(install_browser),
        },
        Asset {
            name: "3d",
            description: "A starter set for 3D scenes: 20 models (furniture, plants, food), 12 scanned surfaces, 8 skies and studios, 2 people with 4 motions. 400 MB. One more, or several: `joedit install 3d:sofa_02,marble_01` (`joedit 3d assets <words>` finds them).",
            license: "CC0 (Poly Haven); the people and their motions: MIT (Microsoft Rocketbox)",
            files: vec![],
            install: Some(|_| {
                for (name, asset) in CATALOGUE_3D.iter() {
                    if asset.starter {
                        install_3d_asset(name)?;
                    }
                }
                Ok(())
            }),
        },
    ]
});

/// A thing for 3D scenes: a model, a scanned surface, an HDRI, a person or a motion (packs/blender/assets.json).
#[derive(Debug, Clone, Deserialize)]
pub struct Asset3d {
    pub kind: String,
    pub does: String,
    /// Real size in meters (models: width, depth, height; surfaces: how much one tile covers).
    #[serde(default)]
    pub size: Vec<f64>,
    #[serde(default)]
    pub faces: Option<u64>,
    /// `joedit install 3d` adds it.
    #[serde(default)]
    pub starter: bool,
    /// (path in its folder, address, bytes, SHA-256). Addresses start with ph: or rb: (see ASSET_3D_SOURCES).
    pub files: Vec<(String, String, u64, String)>,
}

// Where the 3D assets come from: (prefix, address). Rocketbox is pinned to a commit; every file to its SHA-256.
const ASSET_3D_SOURCES: [(&str, &str); 2] = [
    ("ph:", "https://dl.polyhaven.org/file/ph-assets/"),
    ("rb:", "https://raw.githubusercontent.com/microsoft/Microsoft-Rocketbox/0943055db6ec570bcef9f2c8b41c9e5467c808f9/"),
];

/// Every thing for 3D scenes that can be installed, by name.
pub static CATALOGUE_3D: LazyLock<IndexMap<String, Asset3d>> =
    LazyLock::new(|| serde_json::from_slice(pack_file("blender/assets.json").unwrap_or(b"{}")).expect("packs/blender/assets.json"));

/// The folder of a 3D asset.
pub fn folder_3d(name: &str) -> PathBuf {
    ASSETS.join("3d").join(name)
}

impl Asset3d {
    pub fn megabytes(&self) -> f64 {
        round_to(self.files.iter().map(|f| f.2).sum::<u64>() as f64 / 1e6, 1)
    }

    /// Its licence, and the page or project it is from.
    pub fn credit(&self, name: &str) -> (&'static str, String) {
        match self.kind.as_str() {
            "person" | "motion" => ("MIT (Microsoft Rocketbox)", "https://github.com/microsoft/Microsoft-Rocketbox".to_string()),
            _ => ("CC0 (Poly Haven)", format!("https://polyhaven.com/a/{name}")),
        }
    }
}

// Download one 3D asset into .assets/3d/<name>, checking every file (or do nothing when it is there).
fn install_3d_asset(name: &str) -> Result<()> {
    let asset = &CATALOGUE_3D[name];
    let folder = folder_3d(name);
    let done = folder.join(".installed");
    if done.exists() {
        return Ok(());
    }
    eprintln!("Adding {name} ({} MB)", asset.megabytes());
    asset.files.par_iter().try_for_each(|(path, address, _, sha256)| -> Result<()> {
        let target = path.split('/').fold(folder.clone(), |folder, part| folder.join(part));
        // A person's pictures come uncompressed (13 MB each) and are kept small: hair with its see-through parts as a
        // .png, the rest as .jpg.
        let small = target.with_extension(if path.starts_with("opacity") { "png" } else { "jpg" });
        let shrink = path.ends_with(".tga");
        if shrink && small.exists() {
            return Ok(());
        }
        let url = ASSET_3D_SOURCES.iter().find_map(|(prefix, start)| Some(format!("{start}{}", address.strip_prefix(prefix)?))).with_context(|| format!("Unknown source: {address}"))?;
        if !sha256_of(&target).is_ok_and(|have| have == *sha256) {
            download(&url, &target)?;
            if sha256_of(&target)? != *sha256 {
                let _ = fs::remove_file(&target);
                bail!("{url} is not the file joEdit {VERSION} knows (its checksum differs), so it was not kept.");
            }
        }
        if shrink {
            let picture = image::open(&target)?;
            if small.extension().is_some_and(|e| e == "png") {
                picture.save(&small)?;
            } else {
                let file = std::io::BufWriter::new(fs::File::create(&small)?);
                picture.to_rgb8().write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(file, 94))?;
            }
            fs::remove_file(&target)?;
        }
        Ok(())
    })?;
    fs::write(&done, iso_now())?;
    Ok(())
}

/// Install things for 3D scenes by name: "sofa_02", or several "sofa_02,marble_01".
pub fn install_3d(names: &str) -> Result<Answer> {
    let names: Vec<&str> = names.split(',').map(str::trim).filter(|n| !n.is_empty()).collect();
    if let Some(unknown) = names.iter().find(|n| !CATALOGUE_3D.contains_key(**n)) {
        let close: Vec<&str> = CATALOGUE_3D.keys().map(String::as_str).filter(|n| strsim::jaro_winkler(&n.to_lowercase(), &unknown.to_lowercase()) > 0.8).take(8).collect();
        bail!("No 3D asset called \"{unknown}\".{} Search: {CLI} 3d assets <words>", if close.is_empty() { String::new() } else { format!(" Close: {}.", close.join(", ")) });
    }
    if names.is_empty() {
        bail!("Name what to install: {CLI} install 3d:sofa_02,marble_01 (search with {CLI} 3d assets <words>), or {CLI} install 3d for the starter set.");
    }
    for name in &names {
        install_3d_asset(name)?;
    }
    answer(json!({ "assets": names, "installed": true, "folder": path_string(ASSETS.join("3d")) }))
}

// chrome-headless-shell from Chrome for Testing (the same build Puppeteer installs), the newest stable one.
fn install_browser(folder: &Path) -> Result<()> {
    let platform = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "mac-arm64",
        ("macos", _) => "mac-x64",
        ("windows", "x86") => "win32",
        ("windows", _) => "win64",
        ("linux", "x86_64") => "linux64",
        (os, arch) => bail!("There is no downloadable headless Chrome for {os} {arch}. Install Chromium with your package manager instead."),
    };
    let index = "https://googlechromelabs.github.io/chrome-for-testing/last-known-good-versions-with-downloads.json";
    let text = ureq::get(index).call().map_err(|e| anyhow!("{e}"))?.into_body().read_to_string().map_err(|e| anyhow!("{e}"))?;
    let list: Value = serde_json::from_str(&text)?;
    let url = list["channels"]["Stable"]["downloads"]["chrome-headless-shell"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|d| d["platform"] == platform)
        .and_then(|d| d["url"].as_str())
        .context("Chrome for Testing has no headless Chrome for this system.")?
        .to_string();
    let zip = folder.join("browser.zip");
    download(&url, &zip)?;
    unpack_asset_zip(&zip, folder)
}

/// An asset is installed when its install finished: install_asset writes .installed as its very last step,
/// so a download that was stopped part way (a <file>.part, or only some of the files) does not count.
pub fn is_asset_installed(name: &str) -> bool {
    let folder = ASSETS.join(name);
    if folder.join(".installed").exists() {
        return true;
    }
    // Installed by joEdit 2.2.0 or older (no .installed yet): complete when nothing is half-downloaded and every plain file is there.
    // A zip still there was never unpacked (unpacking deletes it), and a program the asset is for must be in it.
    let Ok(entries) = fs::read_dir(&folder) else { return false };
    let items: Vec<String> = entries.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    let files = ASSET_LIST.iter().find(|a| a.name == name).map(|a| a.files.clone()).unwrap_or_default();
    let known = !files.is_empty() || asset_program(name).is_some(); // the 3d library is not: only its marker counts
    known
        && !items.is_empty()
        && !items.iter().any(|item| item.ends_with(".part") || item.ends_with(".zip"))
        && files.iter().all(|f| f.unzip || folder.join(&f.path).exists())
        && asset_program(name).is_none_or(|program| program_inside(&folder, program).is_some())
}

// The program an asset that comes as an archive is for (it must be there for the asset to work).
fn asset_program(name: &str) -> Option<&'static str> {
    match name {
        "upscaler" => Some("realesrgan-ncnn-vulkan"),
        "interpolator" => Some("rife-ncnn-vulkan"),
        "browser" => Some("chrome-headless-shell"),
        _ => None,
    }
}

// A program (by name, ".exe" on Windows) in a folder or a folder inside it.
fn program_inside(folder: &Path, program: &str) -> Option<PathBuf> {
    let file = exe_name(program);
    let mut folders = vec![(folder.to_path_buf(), 0)];
    while let Some((at, depth)) = folders.pop() {
        for entry in fs::read_dir(&at).ok()?.flatten() {
            let path = entry.path();
            if path.is_dir() && depth < 3 {
                folders.push((path, depth + 1));
            } else if entry.file_name().to_string_lossy() == file && path.is_file() {
                return Some(path);
            }
        }
    }
    None
}

/// Every asset: { name, description, license, installed }.
pub fn list_assets() -> Vec<Value> {
    ASSET_LIST.iter().map(|a| json!({ "name": a.name, "description": a.description, "license": a.license, "installed": is_asset_installed(a.name) })).collect()
}

/// Download an asset into .assets/<name>.
pub fn install_asset(name: &str) -> Result<Answer> {
    let Some(asset) = ASSET_LIST.iter().find(|a| a.name == name) else { bail!("Unknown asset \"{name}\".") };
    let folder = ASSETS.join(name);
    let done = folder.join(".installed");
    fs::create_dir_all(&folder)?;
    let _ = fs::remove_file(&done); // not installed again until this install finishes
    if let Some(install) = asset.install {
        install(&folder).map_err(|error| anyhow!("Installing \"{name}\" failed: {error:#}"))?;
    }
    for file in &asset.files {
        let target = folder.join(&file.path); // paths may include sub-folders
        if !file.unzip && target.exists() {
            continue; // already here (installing again only adds what is new)
        }
        download(&file.url, &target)?;
        if file.unzip {
            unpack_asset_zip(&target, &folder)?;
        }
    }
    if let Some(program) = asset_program(name).filter(|program| program_inside(&folder, program).is_none()) {
        bail!("Installing \"{name}\" did not give {program}. Run the same install again.");
    }
    fs::write(&done, iso_now())?;
    answer(json!({ "asset": name, "installed": true }))
}

/// Unpack a downloaded zip into an asset's folder and delete the zip. A zip that holds one folder has what is
/// inside moved up, so the programs are always at .assets/<name>/; programs get their "can run" flag.
/// It is unpacked into a fresh folder first, so an older install or a half-done unpack never changes the result:
/// what the zip holds replaces what has the same name.
pub fn unpack_asset_zip(zip: &Path, folder: &Path) -> Result<()> {
    let name = folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let staging = folder.with_file_name(format!(".{name}-unpacking-{}", random_id(6)));
    let unpacked = unzip(zip, &staging).and_then(|()| {
        let inside: Vec<PathBuf> = fs::read_dir(&staging)?.flatten().map(|e| e.path()).collect();
        let top = if inside.len() == 1 && inside[0].is_dir() { inside[0].clone() } else { staging.clone() };
        fs::create_dir_all(folder)?;
        for item in fs::read_dir(&top)?.flatten() {
            let place = folder.join(item.file_name());
            if place.is_dir() {
                fs::remove_dir_all(&place)?;
            } else if place.exists() {
                fs::remove_file(&place)?;
            }
            fs::rename(item.path(), &place)?;
        }
        Ok(())
    });
    remove_folder(&staging);
    unpacked?;
    fs::remove_file(zip)?;
    // Zips do not always keep the "can run" flag, so set it on the programs inside.
    #[cfg(unix)]
    for entry in fs::read_dir(folder)?.flatten() {
        use std::os::unix::fs::PermissionsExt;
        if !entry.file_name().to_string_lossy().contains('.') && entry.path().is_file() {
            fs::set_permissions(entry.path(), fs::Permissions::from_mode(0o755))?;
        }
    }
    Ok(())
}

/// Unpack a zip file into a folder (file permissions inside the zip are kept on macOS and Linux).
pub fn unzip(zip: &Path, folder: &Path) -> Result<()> {
    let file = fs::File::open(zip)?;
    let mut archive = zip::ZipArchive::new(std::io::BufReader::new(file)).with_context(|| format!("{} is not a zip file", zip.display()))?;
    archive.extract(folder).with_context(|| format!("Unpacking {} failed", zip.display()))?;
    Ok(())
}

/// Install an add-on, an AI model, an asset or a pack by name.
/// accept_licence: the user accepts the conditions of a model that has some (see LICENCE_CONDITIONS).
pub fn install(name: &str, extra: &str, accept_licence: bool) -> Result<Answer> {
    if ADD_ONS.iter().any(|a| a.name == name) {
        return install_add_on(name);
    }
    if AI_MODELS.contains_key(name) {
        return install_model(name, accept_licence);
    }
    if ASSET_LIST.iter().any(|a| a.name == name) {
        return install_asset(name);
    }
    if let Some(names) = name.strip_prefix("3d:") {
        return install_3d(names);
    }
    if name.is_empty() || pack_file(&format!("{name}/pyproject.toml")).is_none() {
        let add_ons: Vec<&str> = ADD_ONS.iter().map(|a| a.name).collect();
        let models: Vec<&str> = AI_MODELS.keys().copied().collect();
        let assets: Vec<&str> = ASSET_LIST.iter().map(|a| a.name).collect();
        bail!(
            "Nothing to install called \"{name}\". Add-ons: {}. AI models: {}. Assets: {}. Packs: {}",
            add_ons.join(", "),
            models.join(", "),
            assets.join(", "),
            pack_names().join(", ")
        );
    }
    install_pack(name, extra)
}

// ---------- Add-ons ----------
// The program alone does the basics: pictures, text and graphics, music, sound design. Add-ons are the bigger
// engines some work needs, downloaded once into libs/<name>/ by `joedit install <name>` (ffmpeg by `joedit setup`,
// which every install runs). Each download is pinned by this program and checked (SHA-256), so an add-on is always
// the one the program was made with. In a source checkout lib/libs already holds them (vendored, or fetched by
// build.rs) and they are never downloaded or changed there.

include!(concat!(env!("OUT_DIR"), "/add_on_files.rs"));
// The pinned FFmpeg and ONNX Runtime builds (core/pins.rs, shared with build.rs).
include!("pins.rs");

/// An add-on: a part of joEdit downloaded on request into libs/<name>/.
pub struct AddOn {
    pub name: &'static str,
    /// What it is for.
    pub does: &'static str,
    /// What needs it, for the one-line message when it is missing: "Live previews need the raylib add-on: ...".
    pub needed_by: &'static str,
    pub license: &'static str,
    /// There is a build for this system.
    pub supported: fn() -> bool,
    /// It is in libs/<name> and can be used.
    pub found: fn() -> bool,
    /// It is there and exactly the one this program pins (else setup brings it up to date).
    pub current: fn() -> bool,
    /// setup installs it even when it is not there yet (ffmpeg: every install needs it).
    pub wanted: fn() -> bool,
    /// Download it and put its files in the given new, empty folder (they are then moved into libs/<name>).
    pub install: fn(&Path) -> Result<()>,
}

/// Every add-on.
pub static ADD_ONS: &[AddOn] = &[
    AddOn {
        name: "ffmpeg",
        does: "FFmpeg 8 (ffmpeg and ffprobe): video, sound, look, listen, movie and check, almost everything",
        needed_by: "Video and sound",
        license: "GPL-3.0-or-later (jellyfin-ffmpeg)",
        supported: || true,
        found: || ["ffmpeg", "ffprobe"].iter().all(|name| LIBS.join("ffmpeg").join(exe_name(name)).exists()),
        current: || ffmpeg_ready(&LIBS.join("ffmpeg"), std::env::consts::OS, std::env::consts::ARCH),
        wanted: || true,
        install: install_ffmpeg,
    },
    AddOn {
        name: "onnxruntime",
        does: "ONNX Runtime 1.31 (Microsoft): runs the AI models (speech to text, voices, cutout, depth, search by meaning ...); added with any model",
        needed_by: "AI models",
        license: "MIT",
        supported: || true,
        found: || onnxruntime_file().exists(),
        current: || {
            let (folder, os, arch) = (LIBS.join("onnxruntime"), std::env::consts::OS, std::env::consts::ARCH);
            onnxruntime_ready(&folder, os, arch) && onnx_gpu_ready(&folder, os, arch)
        },
        // setup installs it whenever .models/ holds a model (an update from joEdit 3.0, where it was built in).
        wanted: || AI_MODELS.iter().any(|(name, model)| model.engine == "onnxruntime" && is_model_installed(name)),
        install: install_onnxruntime,
    },
    AddOn {
        name: "audio",
        does: "audio.cpp 0.9.9: runs the sound effect, expressive voice and talking photo models on the GPU; added with any of them",
        needed_by: "Generated sounds, the expressive voice and talking photos",
        license: "Apache-2.0",
        supported: || audiocpp_build(std::env::consts::OS, std::env::consts::ARCH).is_some(),
        found: || LIBS.join("audio").join(exe_name("audiocpp_cli")).exists(),
        current: || audiocpp_ready(&LIBS.join("audio"), std::env::consts::OS, std::env::consts::ARCH),
        wanted: || AI_MODELS.iter().any(|(name, model)| model.engine == "audio" && is_model_installed(name)),
        install: |folder| {
            eprintln!("Adding the audio add-on (audio.cpp {AUDIOCPP_RELEASE})");
            fetch_audiocpp(folder, std::env::consts::OS, std::env::consts::ARCH).map_err(|e| anyhow!(e))
        },
    },
    AddOn {
        name: "raylib",
        does: "raylib 6.2: the window of the live preview (fx preview), for a person to watch",
        needed_by: "Live previews",
        license: "zlib",
        supported: || true,
        found: || LIBS.join("raylib").join(raylib_library(platform(), arch())).exists(),
        current: || add_on_matches("raylib", &LIBS.join("raylib")),
        wanted: || false,
        install: |folder| install_release_add_on("raylib", folder),
    },
    AddOn {
        name: "three",
        does: "Three.js: real-time 3D in HTML pages (graphics render and still, movie scenes with \"html\")",
        needed_by: "3D in HTML pages",
        license: "MIT",
        supported: || true,
        found: || LIBS.join("three").join("three.module.js").exists(),
        current: || add_on_matches("three", &LIBS.join("three")),
        wanted: || false,
        install: |folder| install_release_add_on("three", folder),
    },
];

fn find_add_on(name: &str) -> Result<&'static AddOn> {
    ADD_ONS.iter().find(|a| a.name == name).ok_or_else(|| anyhow!("Unknown add-on \"{name}\"."))
}

/// An add-on's folder (libs/<name>), or the one-line error saying how to add it:
/// "Live previews need the raylib add-on: joedit install raylib".
pub fn require_add_on(name: &str) -> Result<PathBuf> {
    let add_on = find_add_on(name)?;
    if !(add_on.found)() {
        let how = if name == "ffmpeg" { format!("{CLI} setup") } else { format!("{CLI} install {name}") };
        bail!("{} need the {name} add-on: {how}", add_on.needed_by);
    }
    Ok(LIBS.join(name))
}

/// Every add-on: { name, does, license, supported (there is a build for this system), installed, current }.
pub fn list_add_ons() -> Vec<Value> {
    ADD_ONS
        .iter()
        .map(|a| json!({ "name": a.name, "does": a.does, "license": a.license, "supported": (a.supported)(), "installed": (a.found)(), "current": (a.current)() }))
        .collect()
}

/// raylib's library file for a system (Node-style names: platform darwin | win32 | linux, arch arm64 | x64).
pub fn raylib_library(platform: &str, arch: &str) -> &'static str {
    match (platform, arch) {
        ("darwin", _) => "libraylib.dylib",
        ("win32", _) => "raylib.dll",
        (_, "arm64") => "libraylib-arm64.so",
        _ => "libraylib.so",
    }
}

// The files of an add-on this system uses, with their SHA-256 (raylib: only this system's library and LICENSE).
fn add_on_files(name: &str) -> Vec<(&'static str, &'static str)> {
    let library = raylib_library(platform(), arch());
    ADD_ON_FILES.iter().filter(|(add_on, file, _)| *add_on == name && (name != "raylib" || *file == "LICENSE" || *file == library)).map(|(_, file, sum)| (*file, *sum)).collect()
}

/// The SHA-256 of a file, as hex.
pub fn sha256_of(file: &Path) -> Result<String> {
    let mut hasher = sha2::Sha256::new();
    let mut reader = fs::File::open(file)?;
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// True if a folder holds every file of the add-on this system uses, each with its pinned SHA-256.
pub fn add_on_matches(name: &str, folder: &Path) -> bool {
    let files = add_on_files(name);
    !files.is_empty() && files.iter().all(|(file, sum)| sha256_of(&file.split('/').fold(folder.to_path_buf(), |path, part| path.join(part))).is_ok_and(|have| have == *sum))
}

// The pinned jellyfin-ffmpeg build for this system (core/pins.rs, the same one build.rs fetches).
fn install_ffmpeg(folder: &Path) -> Result<()> {
    let (os, arch) = (std::env::consts::OS, std::env::consts::ARCH);
    let Some((asset, sha256)) = ffmpeg_build(os, arch) else {
        bail!("joEdit has no FFmpeg build for {os} {arch}: install ffmpeg with your package manager (joEdit then uses it).");
    };
    let archive = download_checked(&ffmpeg_url(asset), sha256)?;
    unpack_ffmpeg(&archive, folder, os, arch).map_err(|e| anyhow!(e))?;
    let _ = fs::remove_file(&archive);
    Ok(())
}

/// The name of an add-on's zip in a joEdit release (release.yml makes them): raylib-macos-arm64.zip, three.zip ...
pub fn add_on_asset(name: &str) -> Option<String> {
    if name != "raylib" {
        return Some(format!("{name}.zip"));
    }
    Some(format!("raylib-{}.zip", release_system()?))
}

// raylib and three come from this program's own release (made from lib/libs), checked file by file.
fn install_release_add_on(name: &str, folder: &Path) -> Result<()> {
    let asset = add_on_asset(name).with_context(|| format!("There is no {name} add-on for {} {}.", platform(), arch()))?;
    let url = format!("{RELEASES}/download/v{VERSION}/{asset}");
    let archive = download_checked(&url, "")?;
    unpack_archive(&archive, folder)?;
    let _ = fs::remove_file(&archive);
    if !add_on_matches(name, folder) {
        bail!("The {name} add-on from {url} is not the one joEdit {VERSION} was made with (a file is missing or its checksum differs).");
    }
    Ok(())
}

/// Download a file into libs/.downloads/ (where a dropped download carries on next time) and check its SHA-256
/// (none given: checked file by file after unpacking). Answers the file.
pub fn download_checked(url: &str, sha256: &str) -> Result<PathBuf> {
    let name = url.rsplit('/').next().unwrap_or("download");
    let file = LIBS.join(".downloads").join(name);
    if !(file.exists() && !sha256.is_empty() && sha256_of(&file).is_ok_and(|have| have == sha256)) {
        let _ = fs::remove_file(&file);
        eprintln!("Downloading {url}");
        download(url, &file)?;
    }
    if !sha256.is_empty() {
        let have = sha256_of(&file)?;
        if have != sha256 {
            let _ = fs::remove_file(&file);
            bail!("{url} has the wrong checksum (expected {sha256}, got {have}); nothing was changed.");
        }
    }
    Ok(file)
}

/// Unpack a .zip, .tar.xz, .tar.gz or .tgz file into a folder (made if needed), in Rust: no unzip or tar program is
/// needed. Unix "can run" marks are kept; links inside tar files are kept as links.
pub fn unpack_archive(archive: &Path, folder: &Path) -> Result<()> {
    let name = archive.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    fs::create_dir_all(folder)?;
    let file = std::io::BufReader::new(fs::File::open(archive)?);
    let failed = |error: std::io::Error| anyhow!("Unpacking {} failed: {error}", archive.display());
    if name.ends_with(".zip") {
        return unzip(archive, folder);
    }
    if name.ends_with(".tar.xz") || name.ends_with(".txz") {
        return tar::Archive::new(lzma_rust2::XzReader::new(file, true)).unpack(folder).map_err(failed);
    }
    if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        return tar::Archive::new(flate2::read::GzDecoder::new(file)).unpack(folder).map_err(failed);
    }
    bail!("joEdit cannot unpack {name} (it knows .zip, .tar.xz and .tar.gz).")
}

/// Install an add-on into libs/<name> (or say it is already there). The download is unpacked and checked in a new
/// folder first, then its files are moved in one by one. A file in use (Windows: a loaded raylib.dll, a running
/// ffmpeg.exe) is renamed to <file>.old first, and deleted the next time joEdit starts.
pub fn install_add_on(name: &str) -> Result<Answer> {
    let add_on = find_add_on(name)?;
    if (add_on.current)() {
        return answer(json!({ "addOn": name, "installed": true, "note": "already installed" }));
    }
    if !(add_on.supported)() {
        bail!("There is no {name} add-on for this system ({} {}). It is only needed for: {}.", std::env::consts::OS, std::env::consts::ARCH, add_on.needed_by.to_lowercase());
    }
    if is_source_checkout() {
        bail!("This is a source checkout: lib/libs/{name} comes with the source (ffmpeg and onnxruntime: `cargo build --release` fetches them). It is never downloaded here.");
    }
    fs::create_dir_all(&*LIBS)?;
    // One install at a time in this joEdit folder (the same lock install.sh, install.ps1 and update take).
    let _lock = take_install_lock(&LIB)?;
    // Work folders left by an install that was stopped by force (none is running: this one holds the lock).
    for entry in fs::read_dir(&*LIBS)?.flatten() {
        if entry.file_name().to_string_lossy().starts_with(".new-") {
            remove_folder(&entry.path());
        }
    }
    let new = LIBS.join(format!(".new-{name}-{}", random_id(6)));
    fs::create_dir_all(&new)?;
    let installed = (add_on.install)(&new).and_then(|()| move_files_into(&new, &LIBS.join(name)));
    remove_folder(&new);
    let _ = fs::remove_dir(LIBS.join(".downloads")); // only when nothing is left in it
    installed.map_err(|error| anyhow!("Installing the {name} add-on failed: {error:#}"))?;
    answer(json!({ "addOn": name, "installed": true }))
}

// Move every file of `from` (and the folders inside it) into `to`, replacing what is there.
fn move_files_into(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)?.flatten() {
        let place = to.join(entry.file_name());
        if entry.path().is_dir() && !entry.path().is_symlink() {
            move_files_into(&entry.path(), &place)?;
            continue;
        }
        if fs::rename(entry.path(), &place).is_err() {
            // In use (Windows cannot replace a loaded library or a running program, but it can rename it).
            let old = with_suffix(&place, ".old");
            let _ = fs::remove_file(&old);
            fs::rename(&place, &old)?;
            fs::rename(entry.path(), &place)?;
        }
    }
    Ok(())
}

/// Delete the <file>.old files a Windows add-on install left in libs/<add-on>/ (they were in use then).
pub fn remove_old_add_on_files() {
    for add_on in fs::read_dir(&*LIBS).into_iter().flatten().flatten() {
        for entry in fs::read_dir(add_on.path()).into_iter().flatten().flatten() {
            if entry.file_name().to_string_lossy().ends_with(".old") {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

// ---------- setup ----------

/// Bring this joEdit folder in line with the program: install the add-ons every install needs (ffmpeg), bring
/// installed add-ons up to this program's pins, write installed packs' recipes from the program, and name the packs
/// whose Python needs changed (install them again) and old pack folders nothing uses. Offline and quick when
/// everything already matches. install.sh, install.ps1 and `joedit update` run it.
pub fn setup_folder() -> Result<Answer> {
    fs::create_dir_all(&*LIBS)?;
    let mut add_ons = Vec::new();
    let mut failed = Vec::new();
    for add_on in ADD_ONS {
        let found = (add_on.found)();
        let state = if (add_on.current)() {
            "ready"
        } else if !(add_on.supported)() {
            "not made for this system"
        } else if !found && !(add_on.wanted)() {
            "not installed"
        } else if is_source_checkout() {
            if found { "from the source checkout" } else { "missing: cargo build --release fetches it" }
        } else {
            match install_add_on(add_on.name) {
                Ok(_) if found => "updated",
                Ok(_) => "installed",
                Err(error) => {
                    failed.push(format!("{error:#}"));
                    "failed"
                }
            }
        };
        add_ons.push(json!({ "name": add_on.name, "state": state }));
    }
    // Installed packs: their recipes from the program, and whether their Python needs changed since they were installed.
    let mut changed = Vec::new();
    for pack in list_packs().into_iter().filter(|p| p.installed) {
        write_pack_files(&pack.name)?;
        let record = PACK_ENVIRONMENTS.join(&pack.name).join("recipe-lock");
        match fs::read_to_string(&record) {
            Ok(sum) if sum.trim() != pack_lock_sum(&pack.name) => changed.push(pack.name),
            Ok(_) => {}
            // Installed by joEdit 3.0, which kept no record (3.1 changed no pack): it is the one installed.
            Err(_) => fs::write(&record, pack_lock_sum(&pack.name))?,
        }
    }
    // Pack folders in .packs/ that are no longer a pack (a pack that became part of the program).
    let known = pack_names();
    let unused: Vec<Value> = fs::read_dir(&*PACK_ENVIRONMENTS)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().is_dir() && entry.path().join("pyvenv.cfg").exists())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| !known.contains(name))
        .map(|name| {
            let folder = PACK_ENVIRONMENTS.join(&name);
            json!({ "pack": name, "folder": path_string(&folder), "sizeGB": round_to(folder_size(&folder) as f64 / 1024f64.powi(3), 2), "note": "no longer used: delete this folder to free the space" })
        })
        .collect();
    if !failed.is_empty() {
        bail!("Setup could not finish: {}. Run `{CLI} setup` again (it carries on where it stopped).", failed.join("; "));
    }
    fs::write(&*SETUP_STAMP, format!("{VERSION}\n"))?;
    let mut made = answer(json!({ "version": VERSION, "addOns": add_ons, "changedPacks": changed, "unusedPacks": unused }))?;
    if !changed.is_empty() {
        let again: Vec<String> = changed.iter().map(|name| format!("{CLI} install {name}")).collect();
        made.insert("next".into(), json!(format!("These packs changed; install them again: {}", again.join("  "))));
    }
    Ok(made)
}

// The size of everything in a folder, in bytes.
fn folder_size(folder: &Path) -> u64 {
    fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| match entry.metadata() {
            Ok(meta) if meta.is_dir() => folder_size(&entry.path()),
            Ok(meta) => meta.len(),
            Err(_) => 0,
        })
        .sum()
}

// ---------- Updates ----------
// `joedit update` replaces an installed joEdit (a release folder) with the newest release from GitHub.

/// Where releases are published.
pub const RELEASES: &str = "https://github.com/Wardcode-frame/joEdit/releases";

/// This system's release zip. Each holds a joEdit/ folder, except Windows': there it is joEdit.zip with the files at
/// its top, because Windows' "Extract All" names the folder after the zip (so every system unzips to joEdit/).
pub fn release_zip() -> Option<&'static str> {
    Some(match release_system()? {
        "macos-arm64" => "joEdit-macos-arm64.zip",
        "linux-x64" => "joEdit-linux-x64.zip",
        "linux-arm64" => "joEdit-linux-arm64.zip",
        _ => "joEdit.zip",
    })
}

/// The systems releases are made for, by the names release files use: macos-arm64, linux-x64, linux-arm64, windows-x64.
pub fn release_system() -> Option<&'static str> {
    Some(match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "macos-arm64",
        ("linux", "x86_64") => "linux-x64",
        ("linux", "aarch64") => "linux-arm64",
        ("windows", "x86_64") => "windows-x64",
        _ => return None,
    })
}

// "v2.10.0" or "2.10.0" as numbers [2, 10, 0] (anything after a "-" is ignored).
fn version_numbers(version: &str) -> Vec<u64> {
    let version = version.trim().trim_start_matches('v');
    let version = version.split(['-', '+']).next().unwrap_or("");
    version.split('.').map(|part| part.parse().unwrap_or(0)).collect()
}

/// True if `latest` is a newer version than `current` ("2.10.0" is newer than "2.9.3"; a "v" in front is fine).
pub fn is_newer_version(latest: &str, current: &str) -> bool {
    let (mut a, mut b) = (version_numbers(latest), version_numbers(current));
    let length = a.len().max(b.len());
    a.resize(length, 0);
    b.resize(length, 0);
    a > b
}

/// One install or update of a joEdit folder at a time: install.sh, install.ps1 and `joedit update` all hold this lock
/// from before they download until they are done or have put everything back. It is a folder,
/// <joEdit>/.joedit-installing, made in one step (only one program can), holding the id of the program that has it
/// in `pid`. A lock whose program is gone (stopped by force) is taken over. Dropping it lets go.
pub struct InstallLock {
    folder: PathBuf,
}

/// The name of the lock folder inside a joEdit folder (see InstallLock).
pub const INSTALL_LOCK: &str = ".joedit-installing";

/// Take the install lock of a joEdit folder, or fail saying which program has it.
pub fn take_install_lock(dir: &Path) -> Result<InstallLock> {
    let folder = dir.join(INSTALL_LOCK);
    for _ in 0..3 {
        match fs::create_dir(&folder) {
            Ok(()) => {
                fs::write(folder.join("pid"), std::process::id().to_string())?;
                return Ok(InstallLock { folder });
            }
            Err(error) if error.kind() != std::io::ErrorKind::AlreadyExists => return Err(error.into()),
            Err(_) => {}
        }
        let holder = fs::read_to_string(folder.join("pid")).ok().and_then(|text| text.trim().parse::<u64>().ok());
        let age = fs::metadata(&folder).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).unwrap_or_default();
        let stale = match holder {
            Some(pid) => !is_running(&json!(pid)),
            None => age > Duration::from_secs(60), // made, but its program never wrote its id
        };
        if !stale {
            let who = holder.map(|pid| format!(" (process {pid})")).unwrap_or_default();
            bail!("Another joEdit install or update is running in {}{who}. Try again when it has finished; nothing was changed.", path_string(dir));
        }
        // Taken over: moved aside in one step (only one program can), then deleted.
        let aside = dir.join(format!("{INSTALL_LOCK}-stale-{}", random_id(6)));
        if fs::rename(&folder, &aside).is_ok() {
            remove_folder(&aside);
        }
    }
    bail!("Could not take the install lock {}.", path_string(&folder))
}

impl Drop for InstallLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.folder.join("pid"));
        let _ = fs::remove_dir(&self.folder);
    }
}

/// The newest release's version (e.g. "2.3.0"), read from where github.com/…/releases/latest leads (no API token).
pub fn latest_release() -> Result<String> {
    let response = ureq::get(&format!("{RELEASES}/latest")).call().map_err(|e| anyhow!("Could not reach GitHub: {e}"))?;
    let address = ureq::ResponseExt::get_uri(&response).to_string();
    let tag = address.rsplit('/').next().unwrap_or("");
    if !tag.starts_with('v') || version_numbers(tag).iter().all(|n| *n == 0) {
        bail!("Could not find the newest release at {RELEASES}/latest (it led to {address}).");
    }
    Ok(tag.trim_start_matches('v').to_string())
}

// ---------- Brand kit ----------
// A brand.json file keeps colors and fonts the same across titles, captions and movies.
// Every field is optional: { "colors": { "primary": "#7C5CFF" }, "fonts": { "heading": "Bebas Neue" }, "logo": "logo.png" }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BrandColors {
    pub background: String,
    pub text: String,
    pub primary: String,
    pub accent: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BrandFonts {
    pub heading: String,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Brand {
    pub colors: BrandColors,
    pub fonts: BrandFonts,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
}

impl Default for Brand {
    fn default() -> Self {
        default_brand()
    }
}

/// What is used when a film has no brand of its own: ink and paper, a signal red, and the yellow of film subtitles. One
/// family of letters.
pub fn default_brand() -> Brand {
    Brand {
        colors: BrandColors { background: "#101213".into(), text: "#F2F4F3".into(), primary: "#D8362A".into(), accent: "#F6DE5C".into() },
        fonts: BrandFonts { heading: "Inter".into(), body: "Inter".into() },
        logo: None,
    }
}

/// Read a brand.json file (if given) on top of the defaults.
pub fn load_brand(path: Option<&str>) -> Result<Brand> {
    let Some(path) = path else { return Ok(default_brand()) };
    let custom = match read_json(path) {
        Ok(custom) => custom,
        Err(error) if error.to_string().starts_with("File not found") => return Err(error),
        Err(error) => bail!("{error} Example: {{\"colors\": {{\"primary\": \"#7C5CFF\"}}, \"fonts\": {{\"heading\": \"Montserrat\"}}}}"),
    };
    let mut brand = default_brand();
    let pick = |section: &str, key: &str, value: &mut String| {
        if let Some(text) = custom[section][key].as_str() {
            *value = text.to_string();
        }
    };
    pick("colors", "background", &mut brand.colors.background);
    pick("colors", "text", &mut brand.colors.text);
    pick("colors", "primary", &mut brand.colors.primary);
    pick("colors", "accent", &mut brand.colors.accent);
    pick("fonts", "heading", &mut brand.fonts.heading);
    pick("fonts", "body", &mut brand.fonts.body);
    let folder = Path::new(path).parent().unwrap_or(Path::new(""));
    brand.logo = custom["logo"].as_str().filter(|logo| !logo.is_empty()).map(|logo| path_string(folder.join(logo)));
    // A font may be the brand's own font file ("fonts/Brand.ttf", next to brand.json): it is added under its own name.
    for font in [&mut brand.fonts.heading, &mut brand.fonts.body] {
        if has_extension(font, &["ttf", "otf", "woff", "woff2", "ttc"]) {
            let file = folder.join(&*font);
            let bytes = fs::read(&file).map_err(|_| anyhow!("{path}: the font file {} was not found.", path_string(&file)))?;
            *font = register_font(&bytes, None).map_err(|error| anyhow!("{path}: {} {error}", path_string(&file)))?;
        }
    }
    Ok(brand)
}
