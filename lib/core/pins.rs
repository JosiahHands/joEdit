// Pinned downloads, used by both build.rs (a source checkout) and shared.rs (`joedit install`).
// Both include!() this file (it is not a module), so it names everything by its full path.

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

/// Put ONNX Runtime's library (and a VERSION note) in a folder, unless the pinned one is already there.
/// os and arch as Rust names them ("macos", "aarch64").
pub fn fetch_onnxruntime(folder: &std::path::Path, os: &str, arch: &str) -> Result<(), String> {
    use std::io::Read;
    let Some((entry, start, length, sha256)) = onnxruntime_build(os, arch) else {
        return Err(format!("There is no ONNX Runtime download for {os} {arch}."));
    };
    let name = entry.rsplit('/').next().unwrap_or(entry);
    let stamp = folder.join("VERSION");
    let wanted = format!("onnxruntime {ONNXRUNTIME_VERSION} {entry}");
    if folder.join(name).exists() && std::fs::read_to_string(&stamp).is_ok_and(|text| text.lines().next() == Some(wanted.as_str())) {
        return Ok(());
    }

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
    let note = format!("{wanted}\n{url}\nbytes {start}+{length}, sha256 {sha256}\nMIT License, Microsoft: https://onnxruntime.ai\n");
    std::fs::write(&stamp, note).map_err(|e| e.to_string())?;
    Ok(())
}
