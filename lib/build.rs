// Build step: put joEdit's own FFmpeg 8 (ffmpeg and ffprobe) in libs/ffmpeg/, for the system being built for.
// It is a pinned, checksum-verified portable build from jellyfin-ffmpeg (GPL, with x264/x265, libass,
// drawtext, VideoToolbox/NVENC ...). It is fetched once, at build time; joEdit itself never goes online for it.
// JOEDIT_SKIP_FFMPEG=1 skips the fetch (joEdit then uses an ffmpeg on the PATH).
//
// It also puts ONNX Runtime (Microsoft's build, pinned in core/pins.rs) in libs/onnxruntime/, where the program
// loads it from, so AI models and their tests run in a source checkout (a release gets it with `joedit install onnxruntime`).
//
// It also hands the versions of the engine crates (from Cargo.lock) to `joedit doctor`.

use sha2::{Digest, Sha256};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

include!("core/pins.rs");

const RELEASE: &str = "8.1.3-2";

// The portable build for each system, with its SHA-256 (from the GitHub release).
fn build_for(os: &str, arch: &str) -> Option<(&'static str, &'static str)> {
    Some(match (os, arch) {
        ("macos", "aarch64") => ("macarm64-gpl.tar.xz", "d898cc819e7c4e9219d6410ddbdaada0838f14bec6ff89e283639915394cb43f"),
        ("macos", "x86_64") => ("mac64-gpl.tar.xz", "d394180f1155f84857544a48a99869f5741ccc50c5a1f73d2797429a2b326448"),
        ("linux", "x86_64") => ("linux64-gpl.tar.xz", "1df84d04c4322902dba81c290508cdf3d89524d210b9fe03154bea6c4e3bfbb6"),
        ("linux", "aarch64") => ("linuxarm64-gpl.tar.xz", "6522585818059cc886363fb1dee86ac9b8579fec3b914337fb92974ef9eb9884"),
        ("windows", "x86_64") => ("win64-clang-gpl.zip", "b65dd5011a80b5abec08bd559489cf188217238c8e38b5bf553504c974f5694d"),
        _ => return None,
    })
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=libs/ffmpeg");
    println!("cargo:rerun-if-changed=libs/onnxruntime");
    println!("cargo:rerun-if-changed=core/pins.rs");
    println!("cargo:rerun-if-changed=Cargo.lock");
    println!("cargo:rerun-if-env-changed=JOEDIT_SKIP_FFMPEG");
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    crate_versions(&manifest);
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
    let Some((asset, sha256)) = build_for(&os, &arch) else {
        println!("cargo:warning=joEdit has no bundled FFmpeg for {os} {arch}: it will use an ffmpeg on the PATH.");
        return Ok(());
    };
    let exe = if os == "windows" { ".exe" } else { "" };
    let stamp = folder.join("VERSION");
    let wanted = format!("jellyfin-ffmpeg {RELEASE} {asset}");
    let ready = ["ffmpeg", "ffprobe"].iter().all(|name| folder.join(format!("{name}{exe}")).exists());
    if ready && fs::read_to_string(&stamp).is_ok_and(|text| text.lines().next() == Some(wanted.as_str())) {
        return Ok(());
    }

    // Download and check it.
    let url = format!("https://github.com/jellyfin/jellyfin-ffmpeg/releases/download/v{RELEASE}/jellyfin-ffmpeg_{RELEASE}_portable_{asset}");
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
