// Pinned downloads, used by both build.rs (a source checkout: lib/libs/ffmpeg, lib/libs/onnxruntime) and shared.rs
// (the ffmpeg and onnxruntime add-ons, `joedit setup` / `joedit install`), so both always get the same, checked build.
// Both include!() this file (it is not a module), so it names everything by its full path.

// ---------- FFmpeg ----------
// The FFmpeg 8 joEdit uses: a pinned portable build from jellyfin-ffmpeg (GPL, with x264/x265, libass, drawtext,
// VideoToolbox/NVENC ...).
/// The jellyfin-ffmpeg release.
pub const FFMPEG_RELEASE: &str = "8.1.3-2";

/// The portable build for a system (Rust's names: os macos | linux | windows, arch aarch64 | x86_64), with its
/// SHA-256 (from the GitHub release).
pub fn ffmpeg_build(os: &str, arch: &str) -> Option<(&'static str, &'static str)> {
    Some(match (os, arch) {
        ("macos", "aarch64") => ("macarm64-gpl.tar.xz", "d898cc819e7c4e9219d6410ddbdaada0838f14bec6ff89e283639915394cb43f"),
        ("macos", "x86_64") => ("mac64-gpl.tar.xz", "d394180f1155f84857544a48a99869f5741ccc50c5a1f73d2797429a2b326448"),
        ("linux", "x86_64") => ("linux64-gpl.tar.xz", "1df84d04c4322902dba81c290508cdf3d89524d210b9fe03154bea6c4e3bfbb6"),
        ("linux", "aarch64") => ("linuxarm64-gpl.tar.xz", "6522585818059cc886363fb1dee86ac9b8579fec3b914337fb92974ef9eb9884"),
        ("windows", "x86_64") => ("win64-clang-gpl.zip", "b65dd5011a80b5abec08bd559489cf188217238c8e38b5bf553504c974f5694d"),
        _ => return None,
    })
}

/// Where a build is downloaded from.
pub fn ffmpeg_url(asset: &str) -> String {
    format!("https://github.com/jellyfin/jellyfin-ffmpeg/releases/download/v{FFMPEG_RELEASE}/jellyfin-ffmpeg_{FFMPEG_RELEASE}_portable_{asset}")
}

/// The first line of libs/ffmpeg/VERSION for a build: the folder holds this build when it matches.
pub fn ffmpeg_stamp(asset: &str) -> String {
    format!("jellyfin-ffmpeg {FFMPEG_RELEASE} {asset}")
}

/// True if a folder holds the pinned FFmpeg of a system: ffmpeg, ffprobe and the build's VERSION stamp.
pub fn ffmpeg_ready(folder: &std::path::Path, os: &str, arch: &str) -> bool {
    let exe = if os == "windows" { ".exe" } else { "" };
    ffmpeg_build(os, arch).is_some_and(|(asset, _)| first_line_is(&folder.join("VERSION"), &ffmpeg_stamp(asset)))
        && ["ffmpeg", "ffprobe"].iter().all(|name| folder.join(format!("{name}{exe}")).exists())
}

/// Unpack a system's downloaded FFmpeg build (a .zip or .tar.xz, already checked) into a folder: only ffmpeg and
/// ffprobe are kept, with the VERSION stamp `ffmpeg_ready` looks for.
pub fn unpack_ffmpeg(archive: &std::path::Path, folder: &std::path::Path, os: &str, arch: &str) -> Result<(), String> {
    let Some((asset, sha256)) = ffmpeg_build(os, arch) else { return Err(format!("There is no FFmpeg build for {os} {arch}.")) };
    let failed = |error: String| format!("Unpacking {asset} failed: {error}");
    let unpack = folder.join("unpack");
    let file = std::io::BufReader::new(std::fs::File::open(archive).map_err(|e| failed(e.to_string()))?);
    if asset.ends_with(".zip") {
        zip::ZipArchive::new(file).and_then(|mut zip| zip.extract(&unpack)).map_err(|e| failed(e.to_string()))?;
    } else {
        tar::Archive::new(lzma_rust2::XzReader::new(file, true)).unpack(&unpack).map_err(|e| failed(e.to_string()))?;
    }
    let exe = if os == "windows" { ".exe" } else { "" };
    for name in ["ffmpeg", "ffprobe"] {
        let file = format!("{name}{exe}");
        let from = find_file(&unpack, &file).ok_or_else(|| failed(format!("{file} is missing")))?;
        std::fs::rename(&from, folder.join(&file)).map_err(|e| failed(e.to_string()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(folder.join(&file), std::fs::Permissions::from_mode(0o755)).map_err(|e| failed(e.to_string()))?;
        }
    }
    let _ = std::fs::remove_dir_all(&unpack);
    let note = format!("{}\n{}\nsha256 {sha256}\nGPL-3.0-or-later: https://github.com/jellyfin/jellyfin-ffmpeg\n", ffmpeg_stamp(asset), ffmpeg_url(asset));
    std::fs::write(folder.join("VERSION"), note).map_err(|e| e.to_string())
}

// A file with this name somewhere inside a folder.
fn find_file(folder: &std::path::Path, name: &str) -> Option<std::path::PathBuf> {
    std::fs::read_dir(folder).ok()?.flatten().find_map(|entry| if entry.path().is_dir() { find_file(&entry.path(), name) } else { (entry.file_name() == name).then(|| entry.path()) })
}

// True if a file's first line is this text (the VERSION stamps).
fn first_line_is(file: &std::path::Path, text: &str) -> bool {
    std::fs::read_to_string(file).is_ok_and(|have| have.lines().next() == Some(text))
}

// ---------- ONNX Runtime ----------

/// The ONNX Runtime that ort needs: ort 2.0.0-rc.15 is built for its API 31 (ONNX Runtime 1.31).
pub const ONNXRUNTIME_VERSION: &str = "1.31.0";

/// Microsoft's official ONNX Runtime build, from its NuGet package Microsoft.ML.OnnxRuntime (microsoft/onnxruntime's
/// GitHub releases cannot be reached). That package (160 MB) holds every system's library, so only this system's is
/// downloaded: its compressed bytes inside the package (a zip), by range. NuGet never changes a published package.
/// (file in the package, where its bytes start, how many, their SHA-256).
pub fn onnxruntime_build(os: &str, arch: &str) -> Option<(&'static str, u64, u64, &'static str)> {
    Some(match (os, arch) {
        ("macos", "aarch64") => ("runtimes/osx-arm64/native/libonnxruntime.dylib", 134061472, 12566266, "306adb08189584e821a69e9af76755379a3b25840c3b2102b2be7affd035fed3"),
        ("windows", "x86_64") => ("runtimes/win-x64/native/onnxruntime.dll", 152948689, 6331918, "985cd444913c062adce0a3e158049adeaa441596be4fcd6ec5dea16154755974"),
        ("linux", "x86_64") => ("runtimes/linux-x64/native/libonnxruntime.so", 122902830, 11156796, "8ea7001f7aaf635b9e27544aaca3db365bd2693f3cfa26d5fdc8ca5caa2264b0"),
        ("linux", "aarch64") => ("runtimes/linux-arm64/native/libonnxruntime.so", 112816890, 10083753, "7bd8cb0ac32355b40b3420fed8d067314ba5832e3d20633f24a0420d372a394c"),
        _ => return None,
    })
}

/// True if a folder holds the pinned ONNX Runtime of a system: its library and the build's VERSION stamp.
pub fn onnxruntime_ready(folder: &std::path::Path, os: &str, arch: &str) -> bool {
    onnxruntime_build(os, arch).is_some_and(|(entry, ..)| {
        folder.join(entry.rsplit('/').next().unwrap_or(entry)).exists() && first_line_is(&folder.join("VERSION"), &format!("onnxruntime {ONNXRUNTIME_VERSION} {entry}"))
    })
}

/// Put ONNX Runtime's library (and a VERSION note) in a folder, unless the pinned one is already there.
/// os and arch as Rust names them ("macos", "aarch64").
pub fn fetch_onnxruntime(folder: &std::path::Path, os: &str, arch: &str) -> Result<(), String> {
    use std::io::Read;
    let Some((entry, start, length, sha256)) = onnxruntime_build(os, arch) else {
        return Err(format!("There is no ONNX Runtime download for {os} {arch}."));
    };
    if onnxruntime_ready(folder, os, arch) {
        return Ok(());
    }
    let name = entry.rsplit('/').next().unwrap_or(entry);

    // Download this system's bytes and check them.
    let url = format!("https://api.nuget.org/v3-flatcontainer/microsoft.ml.onnxruntime/{ONNXRUNTIME_VERSION}/microsoft.ml.onnxruntime.{ONNXRUNTIME_VERSION}.nupkg");
    let failed = |error: String| format!("Downloading ONNX Runtime from {url} failed: {error}");
    let response = ureq::get(&url)
        .header("Range", format!("bytes={start}-{}", start + length - 1))
        .call()
        .map_err(|e| failed(e.to_string()))?;
    if response.status().as_u16() != 206 {
        return Err(failed(format!("the server did not send just the part asked for (status {})", response.status())));
    }
    let mut packed = Vec::new();
    response.into_body().into_reader().take(length).read_to_end(&mut packed).map_err(|e| failed(e.to_string()))?;
    let got = hex::encode(<sha2::Sha256 as sha2::Digest>::digest(&packed));
    if got != sha256 {
        return Err(failed(format!("wrong checksum (expected {sha256}, got {got})")));
    }

    // Unpack (zip's deflate) and save under its real name only when complete.
    let mut library = Vec::new();
    flate2::read::DeflateDecoder::new(&packed[..]).read_to_end(&mut library).map_err(|e| format!("Unpacking ONNX Runtime failed: {e}"))?;
    std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    let part = folder.join(format!("{name}.part"));
    std::fs::write(&part, &library).map_err(|e| e.to_string())?;
    std::fs::rename(&part, folder.join(name)).map_err(|e| e.to_string())?;
    let note = format!("onnxruntime {ONNXRUNTIME_VERSION} {entry}\n{url}\nbytes {start}+{length}, sha256 {sha256}\nMIT License, Microsoft: https://onnxruntime.ai\n");
    std::fs::write(folder.join("VERSION"), note).map_err(|e| e.to_string())
}

/// Microsoft's WebGPU plug-in for ONNX Runtime (MIT), which runs AI models on the GPU. 0.5.0 works with 1.24.4 and
/// newer. Only for Macs so far: the models it is used for were measured there (shared.rs, GPU_MODELS); everywhere
/// else AI models run on the CPU.
pub const ONNX_GPU_VERSION: &str = "0.5.0";

/// The plug-in's Python package on PyPI (a zip; no Python is needed) for a system: (where it is, its SHA-256, the
/// library inside it).
pub fn onnx_gpu_build(os: &str, arch: &str) -> Option<(&'static str, &'static str, &'static str)> {
    Some(match (os, arch) {
        ("macos", "aarch64") => (
            "https://files.pythonhosted.org/packages/2c/c3/e047d38981e7d6f198f92b488e2c9cd12e45c73017ec851996ea69778922/onnxruntime_ep_webgpu-0.5.0-py3-none-macosx_14_0_universal2.whl",
            "c9a757c7afaf114fde86993420810ff616e2d3046d42ae419bb0c8b9ebcf57fb",
            "libonnxruntime_providers_webgpu.dylib",
        ),
        _ => return None,
    })
}

/// True if a folder holds the pinned GPU plug-in of a system, or there is none for it.
pub fn onnx_gpu_ready(folder: &std::path::Path, os: &str, arch: &str) -> bool {
    onnx_gpu_build(os, arch).is_none_or(|(_, _, library)| {
        folder.join(library).exists() && first_line_is(&folder.join("VERSION-GPU"), &format!("onnxruntime-ep-webgpu {ONNX_GPU_VERSION} {library}"))
    })
}

/// Put the GPU plug-in (and a VERSION-GPU note) in ONNX Runtime's folder, unless it is already there or this system
/// has none.
pub fn fetch_onnx_gpu(folder: &std::path::Path, os: &str, arch: &str) -> Result<(), String> {
    use std::io::Read;
    if onnx_gpu_ready(folder, os, arch) {
        return Ok(());
    }
    let Some((url, sha256, library)) = onnx_gpu_build(os, arch) else { return Ok(()) };
    let failed = |error: String| format!("Downloading ONNX Runtime's GPU plug-in from {url} failed: {error}");
    let mut package = Vec::new();
    ureq::get(url).call().map_err(|e| failed(e.to_string()))?.into_body().into_reader().read_to_end(&mut package).map_err(|e| failed(e.to_string()))?;
    let got = hex::encode(<sha2::Sha256 as sha2::Digest>::digest(&package));
    if got != sha256 {
        return Err(failed(format!("wrong checksum (expected {sha256}, got {got})")));
    }
    let mut bytes = Vec::new();
    zip::ZipArchive::new(std::io::Cursor::new(package))
        .and_then(|mut zip| Ok(zip.by_name(&format!("onnxruntime_ep_webgpu/{library}"))?.read_to_end(&mut bytes)?))
        .map_err(|e| failed(e.to_string()))?;
    std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    let part = folder.join(format!("{library}.part"));
    std::fs::write(&part, &bytes).map_err(|e| e.to_string())?;
    std::fs::rename(&part, folder.join(library)).map_err(|e| e.to_string())?;
    let note = format!("onnxruntime-ep-webgpu {ONNX_GPU_VERSION} {library}\n{url}\nsha256 {sha256}\nMIT License, Microsoft: https://onnxruntime.ai\n");
    std::fs::write(folder.join("VERSION-GPU"), note).map_err(|e| e.to_string())
}

// ---------- audio.cpp (the audio add-on) ----------
// The engine of the generative sound models: sound effects, the expressive voice and talking photos. One C++ program
// (ggml inside, no Python) on Metal, Vulkan or the processor: https://github.com/0xShug0/audio.cpp (Apache-2.0).
/// The audio.cpp release.
pub const AUDIOCPP_RELEASE: &str = "0.9.9";

/// audio.cpp's build for a system, with its SHA-256 (from the GitHub release). The Windows and Linux ones carry the
/// Vulkan GPU driver code and processor code for every x64 chip, and load what the computer has.
/// There is no Linux arm64 build.
pub fn audiocpp_build(os: &str, arch: &str) -> Option<(&'static str, &'static str)> {
    Some(match (os, arch) {
        ("macos", "aarch64") => ("macos-arm64-metal.tar.gz", "bf02f66333e74a22cf30423e9780e4a00f6de9c61ca3236073895c3ef4098e25"),
        ("macos", "x86_64") => ("macos-x64-cpu.tar.gz", "41bcd24b96cfc76e8e7fbe3622cbae846008826d15da76f737f89adffda185fc"),
        ("linux", "x86_64") => ("ubuntu-x64-vulkan-portable.tar.gz", "6c01ed5f6a6a6add1d15978ed91f4e229f0f10bbaa7f4a7eb1dd98f7ad8a4564"),
        ("windows", "x86_64") => ("windows-x64-vulkan-portable.zip", "99e8a05111441e504b9c3df7a4f8c4a3d79abc3fd2c4ea14e50d09e11718295f"),
        _ => return None,
    })
}

/// True if a folder holds the pinned audio.cpp of a system: its program and the build's VERSION stamp.
pub fn audiocpp_ready(folder: &std::path::Path, os: &str, arch: &str) -> bool {
    let program = if os == "windows" { "audiocpp_cli.exe" } else { "audiocpp_cli" };
    audiocpp_build(os, arch).is_some_and(|(asset, _)| folder.join(program).exists() && first_line_is(&folder.join("VERSION"), &format!("audio.cpp {AUDIOCPP_RELEASE} {asset}")))
}

/// Put audio.cpp (its command-line program, the libraries beside it, its licence and a VERSION note) in a folder,
/// unless the pinned one is already there.
pub fn fetch_audiocpp(folder: &std::path::Path, os: &str, arch: &str) -> Result<(), String> {
    use std::io::Read;
    let Some((asset, sha256)) = audiocpp_build(os, arch) else {
        return Err(format!("There is no audio engine (audio.cpp) build for {os} {arch}."));
    };
    if audiocpp_ready(folder, os, arch) {
        return Ok(());
    }
    let url = format!("https://github.com/0xShug0/audio.cpp/releases/download/v{AUDIOCPP_RELEASE}/audio-v{AUDIOCPP_RELEASE}-bin-{asset}");
    let failed = |error: String| format!("Getting the audio engine from {url} failed: {error}");
    let mut packed = Vec::new();
    ureq::get(&url).call().map_err(|e| failed(e.to_string()))?.into_body().into_reader().read_to_end(&mut packed).map_err(|e| failed(e.to_string()))?;
    let got = hex::encode(<sha2::Sha256 as sha2::Digest>::digest(&packed));
    if got != sha256 {
        return Err(failed(format!("wrong checksum (expected {sha256}, got {got})")));
    }
    // Unpack beside the folder's files, then keep the program and its libraries (not the server and converter
    // programs, nor the folders of tools and model descriptions, which the program has built in).
    let unpack = folder.join("unpack");
    let packed = std::io::Cursor::new(packed);
    if asset.ends_with(".zip") {
        zip::ZipArchive::new(packed).and_then(|mut zip| zip.extract(&unpack)).map_err(|e| failed(e.to_string()))?;
    } else {
        tar::Archive::new(flate2::read::GzDecoder::new(packed)).unpack(&unpack).map_err(|e| failed(e.to_string()))?;
    }
    for entry in std::fs::read_dir(&unpack).map_err(|e| failed(e.to_string()))?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.path().is_dir() || name.starts_with("audiocpp_server") || name.starts_with("audiocpp_gguf") {
            continue;
        }
        std::fs::rename(entry.path(), folder.join(&name)).map_err(|e| failed(e.to_string()))?;
    }
    let _ = std::fs::remove_dir_all(&unpack);
    let note = format!("audio.cpp {AUDIOCPP_RELEASE} {asset}\n{url}\nsha256 {sha256}\nApache-2.0: https://github.com/0xShug0/audio.cpp\n");
    std::fs::write(folder.join("VERSION"), note).map_err(|e| e.to_string())
}
