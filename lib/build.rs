// Build step:
// - joEdit's own FFmpeg 8 (ffmpeg and ffprobe) in libs/ffmpeg/, for the system being built for, so a source checkout
//   works like a release with the ffmpeg add-on (core/pins.rs pins the build, the same one `joedit setup` installs).
//   It is fetched once, at build time. JOEDIT_SKIP_FFMPEG=1 skips the fetch (joEdit then uses an ffmpeg on the PATH).
// - ONNX Runtime (Microsoft's build, pinned in core/pins.rs) in libs/onnxruntime/, where the program loads it from,
//   so AI models and their tests run in a source checkout (a release gets the onnxruntime add-on), with its GPU
//   plug-in where there is one (Macs).
// - The audio engine (audio.cpp, pinned in core/pins.rs) in libs/audio/, the same way (a release gets the audio add-on).
// - The pack recipes (packs/, see pack_files.rs) built into the program, so a release needs no packs/ folders.
// - The SHA-256 of every file of the raylib and three add-ons (libs/raylib, libs/three; see add_on_files.rs), which
//   `joedit install` checks the downloaded add-on against.
// - The versions of the engine crates (from Cargo.lock) for `joedit doctor`.

use sha2::{Digest, Sha256};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

include!("core/pins.rs");

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=libs/ffmpeg");
    println!("cargo:rerun-if-changed=libs/onnxruntime");
    println!("cargo:rerun-if-changed=libs/audio");
    println!("cargo:rerun-if-changed=core/pins.rs");
    println!("cargo:rerun-if-changed=Cargo.lock");
    println!("cargo:rerun-if-changed=packs");
    println!("cargo:rerun-if-changed=libs/raylib");
    println!("cargo:rerun-if-changed=libs/three");
    println!("cargo:rerun-if-env-changed=JOEDIT_SKIP_FFMPEG");
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    crate_versions(&manifest);
    pack_files(&manifest, &out);
    add_on_files(&manifest, &out);
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    // Without it the program still builds; AI models then ask for `joedit install onnxruntime`.
    if let Err(error) = fetch_onnxruntime(&manifest.join("libs").join("onnxruntime"), &os, &arch) {
        println!("cargo:warning={error}");
    }
    // Without it AI models run on the CPU.
    if let Err(error) = fetch_onnx_gpu(&manifest.join("libs").join("onnxruntime"), &os, &arch) {
        println!("cargo:warning={error}");
    }
    // The same for the audio engine (there is none for Linux arm64).
    if audiocpp_build(&os, &arch).is_some()
        && let Err(error) = fetch_audiocpp(&manifest.join("libs").join("audio"), &os, &arch)
    {
        println!("cargo:warning={error}");
    }
    if std::env::var("JOEDIT_SKIP_FFMPEG").is_ok_and(|v| !v.is_empty()) {
        return;
    }
    if let Err(error) = fetch_ffmpeg(&manifest.join("libs").join("ffmpeg"), &os, &arch) {
        panic!("Could not get FFmpeg for joEdit: {error}\n(set JOEDIT_SKIP_FFMPEG=1 to build without it and use an ffmpeg on the PATH)");
    }
}

// "anyhow 1.0.105,...,skia-safe 0.158.0,..." for the crates doctor lists (LIBRARIES in joedit.rs).
fn crate_versions(manifest: &Path) {
    let lock = fs::read_to_string(manifest.join("Cargo.lock")).unwrap_or_default();
    let mut found = Vec::new();
    let mut name = "";
    for line in lock.lines() {
        if let Some(value) = line.strip_prefix("name = ") {
            name = value.trim_matches('"');
        } else if let Some(value) = line.strip_prefix("version = ") {
            // A crate can be in Cargo.lock twice; the newest (listed last) is the one joEdit uses.
            found.retain(|entry: &String| !entry.starts_with(&format!("{name} ")));
            found.push(format!("{name} {}", value.trim_matches('"')));
        }
    }
    println!("cargo:rustc-env=JOEDIT_CRATE_VERSIONS={}", found.join(","));
}

fn fetch_ffmpeg(folder: &Path, os: &str, arch: &str) -> Result<(), String> {
    let Some((asset, sha256)) = ffmpeg_build(os, arch) else {
        println!("cargo:warning=joEdit has no bundled FFmpeg for {os} {arch}: it will use an ffmpeg on the PATH.");
        return Ok(());
    };
    if ffmpeg_ready(folder, os, arch) {
        return Ok(());
    }
    let url = ffmpeg_url(asset);
    let mut bytes = Vec::new();
    ureq::get(&url)
        .call()
        .map_err(|e| format!("downloading {url} failed: {e}"))?
        .into_body()
        .into_reader()
        .read_to_end(&mut bytes)
        .map_err(|e| format!("downloading {url} failed: {e}"))?;
    let got = hex::encode(Sha256::digest(&bytes));
    if got != sha256 {
        return Err(format!("{url} has the wrong checksum (expected {sha256}, got {got})"));
    }
    let _ = fs::remove_dir_all(folder);
    fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    let archive = folder.join(asset);
    fs::write(&archive, &bytes).map_err(|e| e.to_string())?;
    unpack_ffmpeg(&archive, folder, os, arch)?;
    fs::remove_file(&archive).map_err(|e| e.to_string())
}

// Every file in a folder and the folders inside it, as paths relative to it with "/" (sorted). Python caches and
// hidden files are left out.
fn files_in(folder: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut pending = vec![(folder.to_path_buf(), String::new())];
    while let Some((at, prefix)) = pending.pop() {
        for entry in fs::read_dir(&at).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || name == "__pycache__" || name.ends_with(".pyc") {
                continue;
            }
            if entry.path().is_dir() {
                pending.push((entry.path(), format!("{prefix}{name}/")));
            } else {
                found.push(format!("{prefix}{name}"));
            }
        }
    }
    found.sort();
    found
}

// pack_files.rs: PACK_FILES, every file of packs/ ("joedit_pack.py", "song/uv.lock" ...) with its bytes.
fn pack_files(manifest: &Path, out: &Path) {
    let packs = manifest.join("packs");
    let mut code = String::from("/// The pack recipes built into joEdit: (path inside packs/, bytes). Made by build.rs from lib/packs.\n");
    code.push_str("pub static PACK_FILES: &[(&str, &[u8])] = &[\n");
    for file in files_in(&packs) {
        let path = packs.join(&file).to_string_lossy().into_owned();
        code.push_str(&format!("    ({file:?}, include_bytes!({path:?})),\n"));
    }
    code.push_str("];\n");
    fs::write(out.join("pack_files.rs"), code).expect("writing pack_files.rs");
}

// add_on_files.rs: ADD_ON_FILES, (add-on, file, SHA-256) for every file of libs/raylib and libs/three.
fn add_on_files(manifest: &Path, out: &Path) {
    let mut code = String::from("/// The files of the add-ons joEdit's releases carry: (add-on, path inside libs/<add-on>/, SHA-256). Made by build.rs.\n");
    code.push_str("pub static ADD_ON_FILES: &[(&str, &str, &str)] = &[\n");
    for name in ["raylib", "three"] {
        let folder = manifest.join("libs").join(name);
        for file in files_in(&folder) {
            let bytes = fs::read(folder.join(&file)).expect("reading an add-on file");
            let sha256 = hex::encode(Sha256::digest(&bytes));
            code.push_str(&format!("    ({name:?}, {file:?}, {sha256:?}),\n"));
        }
    }
    code.push_str("];\n");
    fs::write(out.join("add_on_files.rs"), code).expect("writing add_on_files.rs");
}
