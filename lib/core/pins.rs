// The FFmpeg 8 joEdit uses: a pinned portable build from jellyfin-ffmpeg (GPL, with x264/x265, libass, drawtext,
// VideoToolbox/NVENC ...). build.rs fetches it into libs/ffmpeg for a source checkout; a release installs it as the
// ffmpeg add-on (`joedit setup`). Both include this file, so both always get the same, checked build.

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
