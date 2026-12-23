//! Shared helpers for joEdit's tests: run the `joedit` program the way an AI would, make sample files once,
//! and read pixels and loudness back with joEdit's own ffmpeg.
//! Tests that need a model, pack, asset, Chrome, Blender or a graphics chip say "skipped" and pass when it is missing.
#![allow(dead_code)] // each test file uses some of these

use joedit::areas::{fx, graphics, three_d};
use joedit::core::shared::{FFMPEG, LIB, is_asset_installed, is_model_installed, probe};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;

/// Where test files go: a fresh folder per test run (inside the build folder).
pub static DIR: LazyLock<PathBuf> = LazyLock::new(|| {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("joedit-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("test folder");
    dir
});

/// A file in the test folder.
pub fn file(name: &str) -> String {
    DIR.join(name).to_string_lossy().into_owned()
}

/// joEdit's folder (lib/).
pub fn lib() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("lib")
}

/// What a command printed and how it ended.
pub struct Run {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Where the tests' background jobs go (JOEDIT_JOBS), so they never show up in the real `jobs list`.
pub fn jobs_folder() -> PathBuf {
    DIR.join("jobs")
}

/// Run joEdit the way an AI would: joedit <args>.
pub fn cli(args: &[&str]) -> Run {
    let output = Command::new(env!("CARGO_BIN_EXE_joedit")).args(args).env("JOEDIT_HOME", lib()).env("JOEDIT_JOBS", jobs_folder()).output().expect("run joedit");
    Run { code: output.status.code().unwrap_or(-1), stdout: String::from_utf8_lossy(&output.stdout).into_owned(), stderr: String::from_utf8_lossy(&output.stderr).into_owned() }
}

/// Run joEdit and fail the test if it did not succeed; returns what it printed.
pub fn ok(args: &[&str]) -> String {
    let run = cli(args);
    assert_eq!(run.code, 0, "Command failed: {}\n{}", args.join(" "), run.stderr);
    run.stdout
}

/// Run joEdit and read its JSON answer.
pub fn ok_json(args: &[&str]) -> serde_json::Value {
    let out = ok(args);
    serde_json::from_str(out.trim()).unwrap_or_else(|e| panic!("not JSON ({e}): {out}"))
}

/// Run joEdit's ffmpeg.
pub fn run_ffmpeg(args: &[&str]) {
    let output = Command::new(FFMPEG.as_str()).args(args).output().expect("run ffmpeg");
    assert!(output.status.success(), "ffmpeg {}: {}", args.join(" "), String::from_utf8_lossy(&output.stderr));
}

// ---------- What this computer has ----------

/// Is there a graphics chip (or a program that acts as one)? CI machines may have none.
pub fn has_gpu() -> bool {
    fx::start_gpu().is_ok()
}

/// Graphics HTML tests need Chrome.
pub fn has_chrome() -> bool {
    graphics::find_chrome().is_ok()
}

/// 3D tests need Blender.
pub fn has_blender() -> bool {
    three_d::find_blender().is_ok()
}

/// An installed pack, as `joedit packs` reports it.
pub fn has_pack(name: &str) -> bool {
    let packs = ok_json(&["packs"]);
    packs["packs"].as_array().into_iter().flatten().any(|p| p["name"] == name && p["installed"] == true)
}

pub fn has_model(name: &str) -> bool {
    is_model_installed(name)
}

pub fn has_whisper() -> bool {
    has_model("whisper")
}

pub fn has_asset(name: &str) -> bool {
    is_asset_installed(name)
}

/// Say a test was skipped (Rust tests cannot skip themselves at run time, so they pass with this note).
pub fn skip(why: &str) {
    eprintln!("skipped: {why}");
}

/// The Python inside an installed pack, to test its run.py directly (None when the pack is not installed).
pub fn pack_python(name: &str) -> Option<String> {
    let path = LIB.join(".packs").join(name).join(if cfg!(windows) { "Scripts/python.exe" } else { "bin/python" });
    path.exists().then(|| path.to_string_lossy().into_owned())
}

/// Run a Python script (written to the test folder) with a pack's Python; returns its exit code and output.
/// Offline, with the pack's models in its own folder, as joEdit runs packs (shared.rs).
pub fn python(python_path: &str, name: &str, code: &str) -> (i32, String) {
    std::fs::write(file(name), code).expect("write script");
    let home = Path::new(python_path).parent().and_then(Path::parent).expect("pack folder");
    let joedit_lib = std::env::var("JOEDIT_LIB").map(PathBuf::from).unwrap_or_else(|_| lib());
    let output = Command::new(python_path)
        .arg(file(name))
        .env("JOEDIT_LIB", joedit_lib)
        .env("HF_HOME", home.join("models"))
        .env("TORCH_HOME", home.join("models"))
        .env("HF_HUB_OFFLINE", "1")
        .env("TRANSFORMERS_OFFLINE", "1")
        .env("HF_DATASETS_OFFLINE", "1")
        .output()
        .expect("run python");
    (output.status.code().unwrap_or(-1), String::from_utf8_lossy(&output.stdout).into_owned() + &String::from_utf8_lossy(&output.stderr))
}

/// A JSON string literal of a path (for Python and JSON written by tests).
pub fn quoted(text: &str) -> String {
    serde_json::to_string(text).expect("quote")
}

// ---------- Pixels and sound ----------

/// RGBA pixels of a picture, or of a region of it ("WIDTHxHEIGHT+X+Y"), read with joEdit's ffmpeg.
pub fn rgba(path: &str, region: Option<&str>) -> Vec<u8> {
    let picture = probe(path).expect("probe");
    let first = &picture.streams[0];
    let [w, h, x, y] = match region {
        Some(region) => {
            let numbers: Vec<u32> = regex::Regex::new(r"\d+").unwrap().find_iter(region).map(|m| m.as_str().parse().unwrap()).collect();
            [numbers[0], numbers[1], numbers[2], numbers[3]]
        }
        None => [first.width, first.height, 0, 0],
    };
    let crop = format!("crop={w}:{h}:{x}:{y},format=rgba");
    let output = Command::new(FFMPEG.as_str()).args(["-loglevel", "error", "-i", path, "-frames:v", "1", "-vf", &crop, "-f", "rawvideo", "-"]).output().expect("ffmpeg");
    output.stdout
}

/// Color of one pixel, e.g. "srgb(255,0,0)" (or "srgba(255,0,0,0.5)" when see-through).
pub fn pixel(path: &str, x: u32, y: u32) -> String {
    let p = rgba(path, Some(&format!("1x1+{x}+{y}")));
    if p[3] == 255 {
        format!("srgb({},{},{})", p[0], p[1], p[2])
    } else {
        format!("srgba({},{},{},{})", p[0], p[1], p[2], (f64::from(p[3]) / 255.0 * 100.0).round() / 100.0)
    }
}

/// Average brightness from 0 to 1 (of a region, if given).
pub fn mean(path: &str, region: Option<&str>) -> f64 {
    let data = rgba(path, region);
    let sum: f64 = data.chunks(4).map(|p| f64::from(p[0]) + f64::from(p[1]) + f64::from(p[2])).sum();
    sum / ((data.len() / 4) as f64 * 3.0 * 255.0)
}

/// Make an exact test picture: color(x, y) gives [red, green, blue, alpha] for every pixel.
pub fn paint(path: &str, width: u32, height: u32, color: impl Fn(u32, u32) -> [u8; 4]) {
    let picture = image::RgbaImage::from_fn(width, height, |x, y| image::Rgba(color(x, y)));
    picture.save(path).expect("save picture");
}

pub const RED: [u8; 4] = [255, 0, 0, 255];
pub const BLUE: [u8; 4] = [0, 0, 255, 255];
pub const WHITE: [u8; 4] = [255, 255, 255, 255];
pub const BLACK: [u8; 4] = [0, 0, 0, 255];
pub const CLEAR: [u8; 4] = [0, 0, 0, 0];

/// True if the middle of pixel (x, y) is inside the circle.
pub fn in_circle(x: u32, y: u32, cx: f64, cy: f64, r: f64) -> bool {
    (f64::from(x) + 0.5 - cx).hypot(f64::from(y) + 0.5 - cy) <= r
}

/// Durations are checked with a small tolerance because of how video frames and audio samples line up.
pub fn near(actual: f64, expected: f64, tolerance: f64) {
    assert!((actual - expected).abs() <= tolerance, "expected ~{expected}, got {actual}");
}

/// Save the video frame at `time` seconds as a picture.
pub fn frame_at(path: &str, time: f64, output: &str) {
    run_ffmpeg(&["-loglevel", "error", "-y", "-ss", &time.to_string(), "-i", path, "-frames:v", "1", output]);
}

/// How different the same region (e.g. "320x100+0+0") is in two pictures: 0 = same, 1 = opposite.
pub fn region_diff(a: &str, b: &str, region: &str) -> f64 {
    let (first, second) = (rgba(a, Some(region)), rgba(b, Some(region)));
    let mut sum = 0.0;
    for (p, q) in first.chunks(4).zip(second.chunks(4)) {
        for c in 0..3 {
            sum += (f64::from(p[c]) - f64::from(q[c])).powi(2);
        }
    }
    (sum / ((first.len() / 4) as f64 * 3.0)).sqrt() / 255.0
}

/// Average loudness in dB (closer to 0 = louder). `seconds` limits it to the start of the file (0 = all).
pub fn loudness(path: &str, seconds: f64) -> f64 {
    let mut args = vec!["-hide_banner".to_string()];
    if seconds > 0.0 {
        args.extend(["-t".to_string(), seconds.to_string()]);
    }
    args.extend(["-i", path, "-af", "volumedetect", "-f", "null", "-"].map(String::from));
    let output = Command::new(FFMPEG.as_str()).args(&args).output().expect("ffmpeg");
    let log = String::from_utf8_lossy(&output.stderr);
    let found = regex::Regex::new(r"mean_volume: (-?[\d.]+) dB").unwrap().captures(&log).unwrap_or_else(|| panic!("no loudness found for {path}"));
    found[1].parse().unwrap()
}

// ---------- Sample files, made once per test program ----------

static FIXTURES: LazyLock<()> = LazyLock::new(|| {
    // 400x300 red picture with a blue top-right corner (so flips can be checked).
    paint(&file("in.png"), 400, 300, |x, y| if x >= 200 && y < 150 { BLUE } else { RED });
    // 3 second 320x240 video with sound.
    run_ffmpeg(&[
        "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc=size=320x240:rate=30", "-f", "lavfi", "-i", "sine=frequency=440",
        "-t", "3", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", &file("in.mp4"),
    ]);
    // 2 second 160x120 video with no sound.
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=size=160x120:rate=30", "-t", "2", "-c:v", "libx264", "-pix_fmt", "yuv420p", &file("silent.mp4")]);
    // 5 second audio file.
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=220", "-t", "5", &file("sound.mp3")]);
    // 8 second click track at exactly 120 BPM (a click every 0.5s).
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "aevalsrc='0.8*sin(2*PI*1000*t)*lt(mod(t,0.5),0.03)':s=44100:d=8", &file("click120.wav")]);
    // 2s tone, 3s silence, 2s tone.
    run_ffmpeg(&[
        "-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=440:duration=2", "-f", "lavfi", "-i", "anullsrc=r=44100:cl=mono",
        "-f", "lavfi", "-i", "sine=frequency=440:duration=2", "-filter_complex", "[1]atrim=0:3[s];[0][s][2]concat=n=3:v=0:a=1", &file("gap.wav"),
    ]);
    // 1.5s of black, then 3s of test picture, with sound.
    run_ffmpeg(&[
        "-loglevel", "error", "-y", "-f", "lavfi", "-i", "color=black:s=320x240:d=1.5", "-f", "lavfi", "-i", "testsrc=size=320x240:d=3",
        "-f", "lavfi", "-i", "sine=frequency=300:duration=4.5", "-filter_complex", "[0][1]concat=n=2:v=1:a=0[v]",
        "-map", "[v]", "-map", "2", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", &file("blackstart.mp4"),
    ]);
});

/// Make the sample files (once per test program; every test that uses them calls this first).
pub fn setup() {
    LazyLock::force(&FIXTURES);
}

// ---------- A joEdit home of its own (JOEDIT_HOME), for tests that change installs, packs or jobs ----------

/// A fresh joEdit folder: joEdit's own packs/joedit_pack.py and nothing installed. The real lib/ is never touched.
pub fn fake_home(name: &str) -> PathBuf {
    let home = DIR.join(name);
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join("packs")).expect("fake home");
    std::fs::copy(lib().join("packs").join("joedit_pack.py"), home.join("packs").join("joedit_pack.py")).expect("joedit_pack.py");
    home
}

/// Run joEdit with another home folder, in a working folder (cwd), with extra environment variables.
pub fn cli_in(home: &Path, cwd: &Path, args: &[&str], env: &[(&str, &str)]) -> Run {
    let output = Command::new(env!("CARGO_BIN_EXE_joedit")).args(args).current_dir(cwd).env("JOEDIT_HOME", home).envs(env.iter().copied()).output().expect("run joedit");
    Run { code: output.status.code().unwrap_or(-1), stdout: String::from_utf8_lossy(&output.stdout).into_owned(), stderr: String::from_utf8_lossy(&output.stderr).into_owned() }
}

/// A stand-in audio engine with a model in a fake home (macOS and Linux: it is a shell script): every sound it is asked
/// for is a copy of `sound`, and a talking photo is one second of black frames of `width` x `height`.
#[cfg(unix)]
pub fn fake_audio_engine(home: &Path, model: &str, sound: &str, width: u32, height: u32) {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let engine = home.join("libs").join("audio");
    std::fs::create_dir_all(&engine).expect("fake engine");
    symlink(lib().join("libs").join("ffmpeg"), home.join("libs").join("ffmpeg")).expect("ffmpeg link");
    let bytes = width * height * 3;
    let script = format!(
        r#"#!/bin/sh
while [ $# -gt 0 ]; do
  case "$1" in
    --out) cp '{sound}' "$2" ;;
    --out-dir) for n in 00 01 02 03 04 05 06 07 08 09 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24; do head -c {bytes} /dev/zero > "$2/talkinghead_video_0000$n.rgb"; done ;;
  esac
  shift
done
"#
    );
    let program = engine.join("audiocpp_cli");
    std::fs::write(&program, script).expect("fake engine");
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).expect("fake engine");
    let made = &joedit::core::shared::AI_MODELS[model];
    for name in made.files.iter().map(String::as_str).chain(["voices/james.safetensors"]) {
        let file = home.join(".models").join(made.repo).join(name);
        std::fs::create_dir_all(file.parent().expect("folder")).expect("fake model");
        std::fs::write(file, "stand-in").expect("fake model");
    }
}

/// A stand-in "image" pack in a fake home: a real Python environment made by uv (no libraries) and a run.py that
/// writes a 1x1 PNG with joedit_pack's worker plumbing, reporting progress `--steps` times, 0.1 s apart.
/// It also notes where it ran (seen-from.txt, written to a relative path) and the file it was asked to make
/// (asked-for.txt, in the home). None when uv cannot make an environment here.
pub fn fake_image_pack(home: &Path) -> Option<()> {
    let recipe = home.join("packs").join("image");
    std::fs::create_dir_all(&recipe).ok()?;
    let toml = "[project]\nname = \"fake-image\"\nversion = \"0.1.0\"\ndescription = \"A stand-in image pack for tests.\"\nrequires-python = \">=3.8\"\ndependencies = []\n";
    std::fs::write(recipe.join("pyproject.toml"), toml).ok()?;
    std::fs::write(recipe.join("run.py"), FAKE_IMAGE_RUN).ok()?;
    let environment = home.join(".packs").join("image");
    let made = Command::new("uv").args(["venv", "--quiet"]).arg(&environment).output().ok()?;
    if !made.status.success() {
        return None;
    }
    std::fs::write(environment.join("models-ready"), "test").ok()?;
    Some(())
}

const FAKE_IMAGE_RUN: &str = r#"import argparse, os, struct, sys, time, zlib
sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
import joedit_pack

parser = argparse.ArgumentParser()
parser.add_argument("output")
parser.add_argument("--prompt", required=True)
parser.add_argument("--width", type=int, default=1)
parser.add_argument("--height", type=int, default=1)
parser.add_argument("--steps", type=int, default=1)
parser.add_argument("--seed", type=int, default=-1)
parser.add_argument("--ref", action="append", default=[])
parser.add_argument("--edit", default="")
parser.add_argument("--depth", default="")


def png():
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)
    header = struct.pack(">IIBBBBB", 1, 1, 8, 6, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(b"\x00\xff\x00\x00\xff")) + chunk(b"IEND", b"")


def make(models, args, progress):
    with open(os.path.join(joedit_pack.LIB, "asked-for.txt"), "w") as file:
        file.write(os.path.abspath(args.output))
    with open(os.path.join(joedit_pack.LIB, "asked-with.txt"), "w") as file:  # which pictures it got, all PNGs that exist
        given = {"ref": args.ref, "edit": [args.edit] if args.edit else [], "depth": [args.depth] if args.depth else []}
        file.write(" ".join(f"{name}:{sum(open(p, 'rb').read(4) == bytes([137, 80, 78, 71]) for p in paths)}" for name, paths in given.items()))
    with open("seen-from.txt", "w") as file:  # relative: lands in the folder of whoever asked
        file.write(os.getcwd())
    for step in range(args.steps):
        progress(step + 1, args.steps)
        time.sleep(0.1)
    with open(args.output, "wb") as file:
        file.write(png())
    return {"seed": 1, "width": 1, "height": 1}


joedit_pack.main("image", parser, lambda: {}, lambda: {}, make)
"#;

/// Programs running now whose command line contains this text (their process ids).
pub fn processes_with(text: &str) -> Vec<u32> {
    let mut system = sysinfo::System::new();
    let what = sysinfo::ProcessRefreshKind::nothing().with_cmd(sysinfo::UpdateKind::Always);
    system.refresh_processes_specifics(sysinfo::ProcessesToUpdate::All, true, what);
    system
        .processes()
        .iter()
        .filter(|(_, p)| !matches!(p.status(), sysinfo::ProcessStatus::Zombie | sysinfo::ProcessStatus::Dead))
        .filter(|(_, p)| p.cmd().iter().any(|part| part.to_string_lossy().contains(text)))
        .map(|(pid, _)| pid.as_u32())
        .collect()
}

/// Wait up to `seconds` until `done` is true; returns whether it became true.
pub fn wait_until(seconds: f64, mut done: impl FnMut() -> bool) -> bool {
    let until = std::time::Instant::now() + std::time::Duration::from_secs_f64(seconds);
    while std::time::Instant::now() < until {
        if done() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    done()
}
