// Build step:
// - joEdit's own FFmpeg 8 (ffmpeg and ffprobe) in libs/ffmpeg/, for the system being built for, so a source checkout
//   works like a release with the ffmpeg add-on (core/pins.rs pins the build, the same one `joedit setup` installs).
//   It is fetched once, at build time. JOEDIT_SKIP_FFMPEG=1 skips the fetch (joEdit then uses an ffmpeg on the PATH).
// - ONNX Runtime (Microsoft's build, pinned in core/pins.rs) in libs/onnxruntime/, where the program loads it from,
//   so AI models and their tests run in a source checkout (a release gets the onnxruntime add-on).
// - The pack recipes (packs/, see pack_files.rs) built into the program, so a release needs no packs/ folders.
// - The SHA-256 of every file of the raylib and three add-ons (libs/raylib, libs/three; see add_on_files.rs), which
//   `joedit install` checks the downloaded add-on against.
// - The versions of the engine crates (from Cargo.lock) for `joedit doctor`.

use sha2::{Digest, Sha256};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

include!("core/pins.rs");

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=libs/ffmpeg");
    println!("cargo:rerun-if-changed=libs/onnxruntime");
    println!("cargo:rerun-if-changed=core/pins.rs");
    println!("cargo:rerun-if-changed=Cargo.lock");
    println!("cargo:rerun-if-changed=packs");
    println!("cargo:rerun-if-changed=libs/raylib");
    println!("cargo:rerun-if-changed=libs/three");
    println!("cargo:rerun-if-changed=libs/fonts");
    println!("cargo:rerun-if-env-changed=JOEDIT_SKIP_FFMPEG");
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    crate_versions(&manifest);
    pack_files(&manifest, &out);
    add_on_files(&manifest, &out);
    // Without it the program still builds; AI models then ask for `joedit install onnxruntime`.
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    if let Err(error) = fetch_onnxruntime(&manifest.join("libs").join("onnxruntime"), &os, &arch) {
        println!("cargo:warning={error}");
    }
    if std::env::var("JOEDIT_SKIP_FFMPEG").is_ok_and(|v| !v.is_empty()) {
        return;
    }
    if let Err(error) = fetch_ffmpeg(&manifest.join("libs").join("ffmpeg")) {
        panic!("Could not get FFmpeg for joEdit: {error}\n(set JOEDIT_SKIP_FFMPEG=1 to build without it and use an ffmpeg on the PATH)");
    }
}

// "skia-safe 0.158.0,ort 2.0.0-rc.15,..." for the crates doctor lists.
fn crate_versions(manifest: &Path) {
    let wanted = ["skia-safe", "image", "web-audio-api", "ort", "tokenizers", "rustysynth", "libloading", "rquickjs", "tungstenite", "ureq"];
    let lock = fs::read_to_string(manifest.join("Cargo.lock")).unwrap_or_default();
    let mut found = Vec::new();
    let mut name = "";
    for line in lock.lines() {
        if let Some(value) = line.strip_prefix("name = ") {
            name = value.trim_matches('"');
        } else if let Some(value) = line.strip_prefix("version = ")
            && wanted.contains(&name)
        {
            // A crate can be in Cargo.lock twice; the newest (listed last) is the one joEdit uses.
            found.retain(|entry: &String| !entry.starts_with(&format!("{name} ")));
            found.push(format!("{name} {}", value.trim_matches('"')));
        }
    }
    println!("cargo:rustc-env=JOEDIT_CRATE_VERSIONS={}", found.join(","));
}

fn fetch_ffmpeg(folder: &Path) -> Result<(), String> {
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let Some((asset, sha256)) = ffmpeg_build(&os, &arch) else {
        println!("cargo:warning=joEdit has no bundled FFmpeg for {os} {arch}: it will use an ffmpeg on the PATH.");
        return Ok(());
    };
    let exe = if os == "windows" { ".exe" } else { "" };
    let stamp = folder.join("VERSION");
    let wanted = ffmpeg_stamp(asset);
    let ready = ["ffmpeg", "ffprobe"].iter().all(|name| folder.join(format!("{name}{exe}")).exists());
    if ready && fs::read_to_string(&stamp).is_ok_and(|text| text.lines().next() == Some(wanted.as_str())) {
        return Ok(());
    }

    // Download and check it.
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

    // Unpack into a fresh folder, then keep only the two programs (and the stamp).
    let _ = fs::remove_dir_all(folder);
    let unpack = folder.join("unpack");
    fs::create_dir_all(&unpack).map_err(|e| e.to_string())?;
    if asset.ends_with(".zip") {
        zip::ZipArchive::new(std::io::Cursor::new(bytes))
            .and_then(|mut archive| archive.extract(&unpack))
            .map_err(|e| format!("unpacking {asset} failed: {e}"))?;
    } else {
        let archive = folder.join(asset);
        fs::write(&archive, &bytes).map_err(|e| e.to_string())?;
        let status = Command::new("tar").arg("-xf").arg(&archive).arg("-C").arg(&unpack).status();
        if !status.is_ok_and(|s| s.success()) {
            return Err(format!("unpacking {asset} with tar failed (Linux needs xz-utils)"));
        }
        let _ = fs::remove_file(&archive);
    }
    for name in ["ffmpeg", "ffprobe"] {
        let file = format!("{name}{exe}");
        let from = find(&unpack, &file).ok_or(format!("{file} is missing from {asset}"))?;
        fs::rename(&from, folder.join(&file)).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(folder.join(&file), fs::Permissions::from_mode(0o755));
        }
    }
    let _ = fs::remove_dir_all(&unpack);
    fs::write(&stamp, format!("{wanted}\n{url}\nsha256 {sha256}\nGPL-3.0-or-later: https://github.com/jellyfin/jellyfin-ffmpeg\n")).map_err(|e| e.to_string())?;
    Ok(())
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

// A file with this name somewhere inside a folder.
fn find(folder: &Path, name: &str) -> Option<PathBuf> {
    for entry in fs::read_dir(folder).ok()?.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find(&path, name) {
                return Some(found);
            }
        } else if entry.file_name() == name {
            return Some(path);
        }
    }
    None
}
