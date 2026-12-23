//! The engine: joEdit's own FFmpeg, JSON reading, Chrome finding, probe, and frames in and out of video.
//! Plus the small shared helpers the areas build on. Run with: cargo test --test engine

mod common;

use common::*;
use joedit::areas::{graphics, video};
use joedit::core::shared::*;
use std::fs;
use std::process::Command;

#[test]
fn joedit_uses_its_own_full_ffmpeg() {
    // No system install needed: the FFmpeg 8 the build fetched into libs/ffmpeg.
    assert!(FFMPEG.starts_with(&path_string(LIBS.join("ffmpeg"))), "{}", *FFMPEG);
    assert!(FFPROBE.starts_with(&path_string(LIBS.join("ffmpeg"))), "{}", *FFPROBE);
    let output = Command::new(FFMPEG.as_str()).args(["-hide_banner", "-filters"]).output().unwrap();
    let filters = String::from_utf8_lossy(&output.stdout);
    for name in ["drawtext", "subtitles", "lut3d", "xfade", "ebur128"] {
        assert!(filters.contains(&format!(" {name} ")), "no {name} filter");
    }
}

#[test]
fn json_with_a_byte_order_mark_reads_fine_and_broken_json_names_the_file() {
    // JSON saved by Windows editors starts with a byte-order mark.
    fs::write(file("bom.json"), format!("\u{feff}{}", json!({ "size": "160x90", "scenes": [{ "color": "red", "duration": 1 }] }))).unwrap();
    assert_eq!(read_json(&file("bom.json")).unwrap()["size"], "160x90");
    fs::write(file("broken.json"), "{ size: ").unwrap();
    let error = read_json(&file("broken.json")).unwrap_err().to_string();
    assert!(error.contains("broken.json is not valid JSON"), "{error}");
}

#[test]
fn a_movie_saved_with_a_byte_order_mark_validates() {
    fs::write(file("bom-movie.json"), format!("\u{feff}{}", json!({ "size": "160x90", "scenes": [{ "color": "red", "duration": 1 }] }))).unwrap();
    assert_eq!(ok_json(&["movie", "validate", &file("bom-movie.json")])["valid"], true);
}

#[test]
fn a_downloaded_headless_chrome_is_found_inside_its_folder() {
    let folder = DIR.join("browser-asset");
    fs::create_dir_all(folder.join("chrome-headless-shell-win64")).unwrap();
    fs::create_dir_all(folder.join("chrome-headless-shell")).unwrap(); // a folder with the same name is not the program
    fs::write(folder.join("chrome-headless-shell-win64").join("chrome-headless-shell.exe"), "").unwrap();
    let found = graphics::headless_shell_in(&path_string(&folder)).unwrap();
    assert!(regex::Regex::new(r"chrome-headless-shell-win64[\\/]chrome-headless-shell\.exe$").unwrap().is_match(&found), "{found}");
    assert_eq!(graphics::headless_shell_in(&file("no-such-folder")), None);
}

#[test]
fn probe_reads_streams_and_shows_rotated_phone_video_upright() {
    setup();
    run_ffmpeg(&["-loglevel", "error", "-y", "-display_rotation", "90", "-i", &file("in.mp4"), "-c", "copy", &file("rotated.mp4")]);
    let probed = probe(&file("rotated.mp4")).unwrap();
    let picture = probed.video().unwrap();
    assert_eq!((picture.width, picture.height, picture.rotation, picture.codec_name.as_str()), (240, 320, 90, "h264"));
    assert_eq!(probed.audio().unwrap().codec_name, "aac");
    near(probe(&file("in.mp4")).unwrap().duration(), 3.0, 0.15);
    // The same shape as ffprobe's JSON.
    let shape = serde_json::to_value(&probed).unwrap();
    assert_eq!(shape["streams"][0]["codec_type"], "video");
    assert_eq!(shape["streams"][0]["r_frame_rate"], "30/1");
    assert_eq!(shape["streams"][1]["sample_rate"], "44100");
    assert!(shape["format"]["format_name"].as_str().unwrap().contains("mp4"));
}

#[test]
fn a_file_that_is_not_media_says_so() {
    fs::write(file("notes.txt"), "hello").unwrap();
    let error = probe(&file("notes.txt")).unwrap_err().to_string();
    assert!(error.contains("as a picture, video or sound"), "{error}");
    assert!(probe(&file("missing.mp4")).unwrap_err().to_string().starts_with("File not found"));
}

#[test]
fn frames_go_out_of_and_back_into_a_video() {
    let mut out = write_video(&file("frames.mp4"), &VideoOptions { width: 64, height: 32, fps: 10.0, ..Default::default() }).unwrap();
    for i in 0..10 {
        out.write(&vec![if i < 5 { 0 } else { 255 }; 64 * 32 * 4]).unwrap();
    }
    out.finish().unwrap();
    near(video::info(&file("frames.mp4")).unwrap().duration, 1.0, 0.15);
    let mut firsts = Vec::new();
    for frame in read_frames(&file("frames.mp4"), &FrameOptions { width: Some(32), ..Default::default() }).unwrap() {
        let frame = frame.unwrap();
        assert_eq!(frame.pixels.len(), 32 * 16 * 4);
        firsts.push(frame.pixels[0]);
    }
    assert_eq!(firsts.len(), 10);
    assert!(firsts[0] < 30 && firsts[9] > 225, "first {}, last {}", firsts[0], firsts[9]);
    // One frame on its own, and stopping early stops ffmpeg.
    let still = grab_frame(&file("frames.mp4"), 0.75, None).unwrap().unwrap();
    assert!(still.pixels[0] > 225 && (still.time - 0.75).abs() < 1e-9);
    let mut reader = read_frames(&file("frames.mp4"), &FrameOptions::default()).unwrap();
    assert!(reader.next().is_some());
    drop(reader);
}

#[test]
fn frames_of_no_pixels_are_refused_instead_of_read_forever() {
    // 512x2 read 64 wide is 0 pixels high: such a frame never uses up ffmpeg's output.
    let mut out = write_video(&file("flat.mp4"), &VideoOptions { width: 512, height: 2, fps: 10.0, ..Default::default() }).unwrap();
    out.write(&vec![128; 512 * 2 * 4]).unwrap();
    out.finish().unwrap();
    let error = read_frames(&file("flat.mp4"), &FrameOptions { width: Some(64), ..Default::default() }).err().expect("refused");
    assert!(error.to_string().contains("64x0"), "{error}");
}

#[test]
fn programs_are_found_on_the_path_like_the_shell_finds_them() {
    // has_program reads this process's PATH, so the checks run in a copy of this test with its own PATH.
    if std::env::var_os("JOEDIT_TEST_PATH").is_some() {
        assert!(has_program("tool"), "a runnable program (on Windows a .cmd, through PATHEXT)");
        assert!(!has_program("plain"), "a file that may not be run");
        assert!(!has_program("folder"), "a folder");
        // Unix: run bits for others but not for this user (root may run it all the same).
        assert!(cfg!(windows) || std::env::var("USER").is_ok_and(|u| u == "root") || !has_program("theirs"), "a program only others may run");
        return;
    }
    let bin = DIR.join("path-bin");
    fs::create_dir_all(bin.join("folder")).unwrap();
    #[cfg(windows)]
    for (name, text) in [("tool.cmd", "@echo off"), ("plain", "")] {
        fs::write(bin.join(name), text).unwrap();
    }
    #[cfg(unix)]
    for (name, mode) in [("tool", 0o755), ("plain", 0o644), ("theirs", 0o655)] {
        use std::os::unix::fs::PermissionsExt;
        fs::write(bin.join(name), "#!/bin/sh\n").unwrap();
        fs::set_permissions(bin.join(name), fs::Permissions::from_mode(mode)).unwrap();
    }
    let name = "programs_are_found_on_the_path_like_the_shell_finds_them";
    let run = Command::new(std::env::current_exe().unwrap()).args(["--exact", name]).env("PATH", &bin).env("JOEDIT_TEST_PATH", "1").output().unwrap();
    let said = String::from_utf8_lossy(&run.stdout);
    assert!(run.status.success() && said.contains("1 passed"), "{said}{}", String::from_utf8_lossy(&run.stderr));
}

#[test]
fn colours_survive_frame_passes_tagged_bt709_so_players_show_them_the_same() {
    // Six bars of strong colours, 64 pixels wide, written as a video and passed through frames once more.
    let colours: [[u8; 3]; 6] = [[230, 40, 40], [40, 200, 60], [40, 60, 220], [240, 220, 50], [200, 60, 200], [128, 128, 128]];
    let (width, height) = (384usize, 64usize);
    let mut bars = vec![255u8; width * height * 4];
    for i in 0..width * height {
        bars[i * 4..i * 4 + 3].copy_from_slice(&colours[(i % width) / 64]);
    }
    let size = VideoOptions { width: width as u32, height: height as u32, fps: 10.0, ..Default::default() };
    let mut first = write_video(&file("bars-1.mp4"), &size).unwrap();
    for _ in 0..5 {
        first.write(&bars).unwrap();
    }
    first.finish().unwrap();
    let mut second = write_video(&file("bars-2.mp4"), &size).unwrap();
    for frame in read_frames(&file("bars-1.mp4"), &FrameOptions::default()).unwrap() {
        second.write(&frame.unwrap().pixels).unwrap();
    }
    second.finish().unwrap();
    // ffmpeg describes the stream as e.g. "yuv420p(tv, bt709, progressive)": tv range, all three colour tags bt709.
    let described = String::from_utf8_lossy(&Command::new(FFMPEG.as_str()).args(["-hide_banner", "-i", &file("bars-2.mp4")]).output().unwrap().stderr).into_owned();
    assert!(regex::Regex::new(r"yuv420p\(tv, bt709[,)]").unwrap().is_match(&described), "{described}");
    // The middle of each bar comes back within 3 of 255 on every channel.
    let frame = read_frames(&file("bars-2.mp4"), &FrameOptions { count: Some(1), ..Default::default() }).unwrap().next().unwrap().unwrap();
    for (k, colour) in colours.iter().enumerate() {
        let at = (32 * width + k * 64 + 32) * 4;
        let got = &frame.pixels[at..at + 3];
        assert!(got.iter().zip(colour).all(|(v, c)| (i32::from(*v) - i32::from(*c)).abs() <= 3), "bar {k}: {colour:?} came back as {got:?}");
    }
}

// ---------- The shared helpers ----------

#[test]
fn arguments_are_read_like_before() {
    let args = parse_args(&strings!["a.png", "--width", "100", "--mask", "--x=-5", "b.png", "--last"]);
    assert_eq!(args.positional, ["a.png", "b.png"]);
    assert_eq!(args.flag("width"), Some("100"));
    assert!(args.is_true("mask") && args.is_true("last"));
    assert_eq!(number_flag(&args, "x").unwrap(), -5.0);
    assert_eq!(optional_number_flag(&args, "height", 7.0).unwrap(), 7.0);
    assert!(number_flag(&args, "mask").unwrap_err().to_string().contains("must be a number"));
    assert!(string_flag(&args, "mask").unwrap_err().to_string().contains("Missing --mask"));
    assert_eq!(closest("trimm", &["trim", "fade", "crop"]).as_deref(), Some("trim"));
    assert_eq!(closest("zzzzzz", &["trim", "fade"]), None);
}

#[test]
fn numbers_and_times_print_like_javascript() {
    assert_eq!(format_time(75.5), "1:15.5");
    assert_eq!(format_time(1.25), "0:01.3");
    assert_eq!(round(2.345), 2.35);
    assert_eq!(round_to(-2.5, 0), -2.0);
    assert_eq!(even(101.0), 102);
    assert_eq!(js_number(" 12 "), 12.0);
    assert!(js_number("abc").is_nan());
    assert_eq!(json_text(&json!({ "a": 5.0, "b": [0.5, -0.0], "c": "x" })), r#"{"a":5,"b":[0.5,0],"c":"x"}"#);
    assert_eq!(iso_time(0), "1970-01-01T00:00:00.000Z");
    assert_eq!(iso_time(1_796_392_541_123), "2026-12-04T13:55:41.123Z");
}

#[test]
fn every_video_written_is_tagged_bt709_and_playable_everywhere() {
    let tagged = bt709(&["-i", "a.png", "out.mp4"]);
    assert_eq!(
        tagged.join(" "),
        "-i a.png -c:v libx264 -crf 22 -preset faster -pix_fmt yuv420p -movflags +faststart -colorspace bt709 -color_primaries bt709 -color_trc bt709 -color_range tv -x264-params colorprim=bt709:transfer=bt709 out.mp4"
    );
    assert_eq!(bt709(&["-i", "a.mp4", "-c:v", "copy", "out.mp4"]).join(" "), "-i a.mp4 -c:v copy out.mp4");
    assert_eq!(bt709(&["-i", "a.mp4", "out.wav"]).join(" "), "-i a.mp4 out.wav");
    assert!(!bt709(&["-i", "a.png", "out.webm"]).contains(&"-x264-params".to_string()));
    // A command's own choices stay: its pixel format (an input's -pix_fmt is not the output's), preset and codec.
    let chosen = bt709(&["-f", "rawvideo", "-pix_fmt", "rgba", "-i", "-", "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv444p", "o.mkv"]);
    assert_eq!(chosen.iter().filter(|a| *a == "-pix_fmt").count(), 2, "{chosen:?}");
    assert!(chosen.contains(&"ultrafast".to_string()) && !chosen.contains(&"faster".to_string()), "{chosen:?}");
    let raw_in = bt709(&["-f", "rawvideo", "-pix_fmt", "rgba", "-i", "-", "-c:v", "libx264", "o.mp4"]);
    assert!(raw_in.windows(2).any(|w| w[0] == "-pix_fmt" && w[1] == "yuv420p"), "{raw_in:?}");
    let prores = bt709(&["-i", "a.png", "-c:v", "prores_ks", "o.mov"]);
    assert!(!prores.contains(&"-pix_fmt".to_string()) && !prores.contains(&"-preset".to_string()), "{prores:?}");
    assert_eq!(concat_line("O'Brien/clip.mp4"), r"file 'O'\''Brien/clip.mp4'");
}

// A stream's facts as ffprobe tells them: "codec_name=h264|profile=High|pix_fmt=yuv420p|...".
fn stream_facts(path: &str) -> String {
    let output = Command::new(FFPROBE.as_str())
        .args(["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=codec_name,profile,pix_fmt,color_transfer,color_primaries,color_space", "-of", "compact=nokey=0", path])
        .output()
        .unwrap();
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

#[test]
fn ten_bit_and_four_four_four_video_comes_out_playable_and_fast_starting() {
    setup();
    // A 10-bit 4:4:4 source (what some cameras and screen recorders make): players refuse it as H.264.
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=size=320x240:rate=30:duration=2", "-c:v", "libx264", "-pix_fmt", "yuv444p10le", &file("hi444.mp4")]);
    ok(&["video", "trim", &file("hi444.mp4"), &file("hi444-trim.mp4"), "--start", "0", "--end", "1"]);
    let facts = stream_facts(&file("hi444-trim.mp4"));
    assert!(facts.contains("profile=High|") && facts.contains("pix_fmt=yuv420p|"), "{facts}");
    // A white fade (its color source is 4:4:4) too.
    ok(&["video", "fade", &file("in.mp4"), &file("white-fade.mp4"), "--in", "1", "--color", "white"]);
    assert!(stream_facts(&file("white-fade.mp4")).contains("pix_fmt=yuv420p|"), "{}", stream_facts(&file("white-fade.mp4")));
    // The index (moov) comes before the media (mdat), so the web can play it while it downloads.
    let bytes = fs::read(file("hi444-trim.mp4")).unwrap();
    let at = |tag: &[u8]| bytes.windows(4).position(|w| w == tag).unwrap();
    assert!(at(b"moov") < at(b"mdat"));
}

// An HDR copy of a picture: `transfer` is "smpte2084" (HDR10) or "arib-std-b67" (HLG), reference white at 203 nits.
fn hdr_copy(source: &str, transfer: &str, output: &str) {
    let to_hdr = format!(
        "setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709:range=tv,zscale=t=linear:npl=203,format=gbrpf32le,zscale=p=bt2020:t={transfer}:m=bt2020nc:r=tv:npl=203,format=yuv420p10le"
    );
    run_ffmpeg(&[
        "-loglevel", "error", "-y", "-i", source, "-vf", &to_hdr, "-c:v", "libx265", "-x265-params", "log-level=error", "-crf", "12",
        "-color_primaries", "bt2020", "-color_trc", transfer, "-colorspace", "bt2020nc", output,
    ]);
}

#[test]
fn hdr_video_is_tone_mapped_to_the_sdr_colors_everywhere() {
    // Colour bars as SDR, and the same as HLG (iPhone) and PQ (HDR10).
    let colours: [[u8; 3]; 4] = [[200, 60, 50], [60, 170, 80], [60, 80, 190], [128, 128, 128]];
    let mut bars = vec![255u8; 256 * 64 * 4];
    for i in 0..256 * 64 {
        bars[i * 4..i * 4 + 3].copy_from_slice(&colours[(i % 256) / 64]);
    }
    let mut sdr = write_video(&file("sdr-bars.mp4"), &VideoOptions { width: 256, height: 64, fps: 10.0, ..Default::default() }).unwrap();
    for _ in 0..10 {
        sdr.write(&bars).unwrap();
    }
    sdr.finish().unwrap();
    for transfer in ["arib-std-b67", "smpte2084"] {
        let hdr = file(&format!("hdr-{transfer}.mp4"));
        hdr_copy(&file("sdr-bars.mp4"), transfer, &hdr);
        let probed = probe(&hdr).unwrap();
        assert!(probed.video().unwrap().is_hdr(), "{transfer}");
        // Frames for effects and AI come back near the SDR colors (not grey and flat).
        let frame = read_frames(&hdr, &FrameOptions { count: Some(1), ..Default::default() }).unwrap().next().unwrap().unwrap();
        for (k, colour) in colours.iter().enumerate() {
            let at = (32 * 256 + k * 64 + 32) * 4;
            let got = &frame.pixels[at..at + 3];
            assert!(got.iter().zip(colour).all(|(v, c)| (i32::from(*v) - i32::from(*c)).abs() <= 24), "{transfer} bar {k}: {colour:?} came back as {got:?}");
        }
        // A plain edit writes SDR BT.709 8-bit 4:2:0, with all tags agreeing, and the same colors.
        let trimmed = file(&format!("hdr-{transfer}-trim.mp4"));
        ok(&["video", "trim", &hdr, &trimmed, "--start", "0", "--end", "0.5"]);
        let facts = stream_facts(&trimmed);
        assert!(facts.contains("pix_fmt=yuv420p|color_space=bt709|color_transfer=bt709|color_primaries=bt709"), "{facts}");
        let still = file(&format!("hdr-{transfer}.png"));
        // Any ffmpeg run through joEdit's helpers (here a still) gets the tone-mapped picture.
        ffmpeg(&["-ss", "0.2", "-i", &hdr, "-frames:v", "1", &still]).unwrap();
        for (k, colour) in colours.iter().enumerate() {
            let got = rgba(&still, Some(&format!("1x1+{}+32", k * 64 + 32)));
            assert!(got.iter().zip(colour).all(|(v, c)| (i32::from(*v) - i32::from(*c)).abs() <= 24), "{transfer} still bar {k}: {colour:?} came back as {got:?}");
        }
    }
}

#[test]
fn graphs_read_the_tone_mapped_picture_of_hdr_inputs() {
    let graph = tone_map_graph("[0:v]scale=100:-2[a];[1][0]overlay[v];[0]atrim=0:1[s]", &[0]);
    assert!(graph.starts_with(&format!("[0:v]{HDR_TO_SDR},split=2[hdr0_0][hdr0_1];")), "{graph}");
    assert!(graph.contains("[hdr0_0]scale") && graph.contains("[1][hdr0_1]overlay") && graph.contains("[0]atrim"), "{graph}");
    assert_eq!(tone_map_graph("[1:v]scale=10:10[o]", &[0]), "[1:v]scale=10:10[o]");
}

#[test]
fn frames_come_from_the_video_stream_probe_describes() {
    // Two pictures in one file: a red 64x64 first track, and a blue 128x64 one marked as the default.
    run_ffmpeg(&[
        "-loglevel", "error", "-y", "-f", "lavfi", "-i", "color=red:size=64x64:rate=10:duration=1", "-f", "lavfi", "-i", "color=blue:size=128x64:rate=20:duration=1",
        "-map", "0", "-map", "1", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-disposition:v:0", "0", "-disposition:v:1", "default", &file("two-tracks.mp4"),
    ]);
    let frame = grab_frame(&file("two-tracks.mp4"), 0.0, None).unwrap().unwrap();
    assert_eq!((frame.width, frame.height), (64, 64));
    assert!(frame.pixels[0] > 200 && frame.pixels[2] < 60, "{:?}", &frame.pixels[..4]);
}

#[test]
fn wide_gamut_photos_are_converted_to_srgb_as_they_open() {
    use image::ImageEncoder;
    // A Display P3 photo (iPhones take these) of a strong P3 red; and the same numbers tagged sRGB.
    let p3 = moxcms::ColorProfile::new_display_p3().encode().unwrap();
    let srgb = moxcms::ColorProfile::new_srgb().encode().unwrap();
    for (name, profile) in [("p3.png", &p3), ("srgb-tagged.png", &srgb)] {
        let picture = image::RgbaImage::from_pixel(16, 16, image::Rgba([233, 52, 35, 255]));
        let mut encoder = image::codecs::png::PngEncoder::new(fs::File::create(file(name)).unwrap());
        encoder.set_icc_profile(profile.clone()).unwrap();
        encoder.write_image(picture.as_raw(), 16, 16, image::ExtendedColorType::Rgba8).unwrap();
    }
    // In sRGB the P3 red is redder than its numbers: more red, less green and blue.
    let [r, g, b, a] = open_picture(&file("p3.png")).unwrap().get_pixel(8, 8).0;
    assert!(r > 245 && g < 40 && b < 30 && a == 255, "P3 red opened as {:?}", [r, g, b]);
    // sRGB pictures keep their exact numbers.
    assert_eq!(open_picture(&file("srgb-tagged.png")).unwrap().get_pixel(8, 8).0, [233, 52, 35, 255]);
}

#[test]
fn text_without_spaces_and_long_words_wrap_inside_the_width() {
    let style = TextStyle { size: Some(40.0), max_width: Some(300.0), ..Default::default() };
    for text in ["これは非常に長い日本語の文章で、改行されるべきです", "Supercalifragilisticexpialidocious_and_more", "Short words then Supercalifragilisticexpialidocious"] {
        let block = measure_text(text, &style);
        assert!(block.lines.len() > 1, "{text}: {:?}", block.lines);
        for line in &block.lines {
            assert!(text_width(line, &style) <= 300.0, "{text}: \"{line}\" is too wide");
        }
        assert_eq!(block.lines.concat().replace(' ', ""), text.replace(' ', ""), "letters were lost");
    }
}

#[test]
fn right_to_left_text_starts_at_the_right() {
    assert!(is_right_to_left("שלום Hello") && is_right_to_left("  مرحبا") && !is_right_to_left("Hello שלום"));
    // "א" then spaces then "H": read right to left, the H is drawn at the left end.
    let style = TextStyle { size: Some(40.0), ..Default::default() };
    let draw = |text: &str| {
        let mut surface = new_surface(400, 60).unwrap();
        draw_text(surface.canvas(), text, 0.0, 0.0, &style).unwrap();
        surface_pixels(&mut surface)
    };
    let (alone, mixed) = (draw("H"), draw("א        H"));
    let left_ink = |pixels: &[u8]| (0..60).flat_map(|y| (0..40).map(move |x| (y * 400 + x) * 4 + 3)).map(|i| u32::from(pixels[i])).sum::<u32>();
    assert!(left_ink(&alone) > 0);
    assert_eq!(left_ink(&mixed), left_ink(&alone), "the left end is not the H");
}

#[test]
fn many_threads_reading_and_writing_frames_at_once_never_hang() {
    // Pipes started at the same moment on several threads must not leak into each other's ffmpeg (a reader would then
    // wait for ever for its pipe to close). Eight threads, each writing a short video and reading it back, five times.
    let (done, finished) = std::sync::mpsc::channel();
    for thread in 0..8 {
        let done = done.clone();
        std::thread::spawn(move || {
            for round in 0..5 {
                let name = file(&format!("threads-{thread}-{round}.mkv"));
                let mut out = write_video(&name, &VideoOptions { width: 32, height: 32, fps: 10.0, ..Default::default() }).unwrap();
                for _ in 0..5 {
                    out.write(&[128u8; 32 * 32 * 4]).unwrap();
                }
                out.finish().unwrap();
                assert_eq!(read_frames(&name, &FrameOptions::default()).unwrap().count(), 5);
                assert_eq!(read_frames(&name, &FrameOptions { count: Some(2), ..Default::default() }).unwrap().count(), 2);
                assert!(probe(&name).is_ok());
            }
            done.send(()).unwrap();
        });
    }
    for _ in 0..8 {
        finished.recv_timeout(std::time::Duration::from_secs(120)).expect("a thread hung reading or writing frames");
    }
}

#[test]
fn frames_can_be_decoded_ahead_and_encoded_behind_with_the_same_result() {
    setup();
    // The same edit (invert every frame) in lockstep and overlapped: the frames that come out are identical.
    let options = VideoOptions { width: 320, height: 240, fps: 30.0, ..Default::default() };
    let mut plain = write_video(&file("lockstep.mkv"), &options).unwrap();
    for frame in read_frames(&file("in.mp4"), &FrameOptions::default()).unwrap() {
        let mut pixels = frame.unwrap().pixels;
        pixels.iter_mut().for_each(|v| *v = 255 - *v);
        plain.write(&pixels).unwrap();
    }
    plain.finish().unwrap();
    let frames = read_frames(&file("in.mp4"), &FrameOptions::default()).unwrap().ahead(3);
    let mut behind = write_video(&file("overlapped.mkv"), &options).unwrap().behind(3);
    let mut count = 0;
    for frame in frames {
        let frame = frame.unwrap();
        let mut pixels = behind.spare(frame.pixels.len());
        pixels.iter_mut().zip(&frame.pixels).for_each(|(out, v)| *out = 255 - *v);
        behind.write(pixels).unwrap();
        count += 1;
    }
    behind.finish().unwrap();
    assert_eq!(count, 90);
    let all = |path: &str| read_frames(path, &FrameOptions::default()).unwrap().map(|f| f.unwrap().pixels).collect::<Vec<_>>();
    assert!(all(&file("lockstep.mkv")) == all(&file("overlapped.mkv")));
    // Reading into one buffer reuses it.
    let mut reader = read_frames(&file("in.mp4"), &FrameOptions { count: Some(3), ..Default::default() }).unwrap();
    let mut pixels = Vec::new();
    let mut times = Vec::new();
    while let Some(time) = reader.read_into(&mut pixels).unwrap() {
        times.push(time);
    }
    assert_eq!(times.len(), 3);
    assert_eq!(pixels.len(), 320 * 240 * 4);
}

#[test]
fn drawing_on_a_frame_changes_it_in_place() {
    // Opaque: drawn where it is. See-through: through a canvas, and the untouched pixels keep their values.
    for alpha in [255u8, 128] {
        let mut pixels = [10u8, 20, 30, alpha].repeat(8 * 8);
        draw_on_frame(&mut pixels, 8, 8, |canvas| {
            let mut paint = skia_safe::Paint::default();
            paint.set_color(skia_safe::Color::from_argb(255, 255, 0, 0));
            canvas.draw_rect(skia_safe::Rect::from_xywh(0.0, 0.0, 4.0, 8.0), &paint);
        })
        .unwrap();
        assert_eq!(&pixels[..4], [255, 0, 0, 255]);
        let untouched = &pixels[(4 * 8 + 6) * 4..(4 * 8 + 6) * 4 + 4];
        assert!(untouched.iter().zip([10u8, 20, 30, alpha]).all(|(v, w)| (i32::from(*v) - i32::from(w)).abs() <= 1), "alpha {alpha}: {untouched:?}");
    }
    // A canvas made from see-through pixels gives the same pixels back.
    let pixels = [200u8, 100, 50, 128].repeat(4);
    let mut surface = surface_from_pixels(&pixels, 2, 2).unwrap();
    let back = surface_pixels(&mut surface);
    assert!(back.iter().zip(&pixels).all(|(a, b)| (i32::from(*a) - i32::from(*b)).abs() <= 1), "{back:?}");
}

#[test]
fn css_colors_are_understood() {
    assert_eq!(color_rgba("#000000AA").unwrap(), [0, 0, 0, 170]);
    assert_eq!(color_rgba("#f80").unwrap(), [255, 136, 0, 255]);
    assert_eq!(color_rgba("rgba(0,0,0,0.5)").unwrap(), [0, 0, 0, 128]);
    assert_eq!(color_rgba("white").unwrap(), [255, 255, 255, 255]);
    assert_eq!(color_rgba("hsl(120, 100%, 50%)").unwrap(), [0, 255, 0, 255]);
    assert!(color_rgba("not-a-color").is_err());
}

#[test]
fn colors_read_as_they_did_in_3_1() {
    // hsl()'s plain saturation and lightness go from 0 to 1, as in joEdit 3.1 (CSS reads them from 0 to 100).
    assert_eq!(color_rgba("hsl(0, 1, 0.5)").unwrap(), [255, 0, 0, 255]);
    assert_eq!(color_rgba("hsl(120,1,0.25)").unwrap(), [0, 128, 0, 255]);
    assert_eq!(color_rgba("hsla(120, 1, 0.5, 0.5)").unwrap(), [0, 255, 0, 128]);
    assert_eq!(color_rgba("hsl(0, 0, 1)").unwrap(), [255, 255, 255, 255]);
    assert_eq!(color_rgba("hsl(0deg 100% 50% / 0.5)").unwrap(), [255, 0, 0, 128]);
    assert_eq!(color_rgba("hsl(0 100 50)").unwrap(), [255, 0, 0, 255]);
    // Hex needs its "#", as in 3.1 and browsers.
    for word in ["bad", "add", "cafe", "123", "ff0000", ""] {
        assert!(color_rgba(word).is_err(), "{word}");
    }
    assert_eq!(color_rgba("#cafe").unwrap(), [204, 170, 255, 238]);
}

#[test]
fn text_is_measured_and_drawn_with_joedits_fonts() {
    let style = TextStyle { size: Some(40.0), ..Default::default() };
    let short = measure_text("Hi", &style);
    let long = measure_text("Hello there, world", &style);
    assert!(long.width > short.width && short.width > 0.0);
    let wrapped = measure_text("one two three four five six", &TextStyle { max_width: Some(120.0), ..style.clone() });
    assert!(wrapped.lines.len() > 1, "{:?}", wrapped.lines);
    // White text drawn on a see-through canvas leaves white pixels.
    let mut surface = new_surface(200, 80).unwrap();
    draw_text(surface.canvas(), "HI", 10.0, 10.0, &style).unwrap();
    let pixels = surface_pixels(&mut surface);
    assert!(pixels.chunks(4).any(|p| p == [255, 255, 255, 255]));
    save_canvas(&mut surface, &file("text.png"), 0).unwrap();
    assert_eq!(probe(&file("text.png")).unwrap().video().unwrap().width, 200);
}

#[test]
fn pictures_open_upright_and_save_in_any_format() {
    setup();
    let picture = open_picture(&file("in.png")).unwrap();
    assert_eq!(picture.dimensions(), (400, 300));
    for name in ["out.jpg", "out.webp", "out.avif", "out.bmp", "out.tiff"] {
        save_picture(&picture, &file(name), 80).unwrap();
        let saved = probe(&file(name)).unwrap();
        assert_eq!(saved.video().unwrap().width, 400, "{name}");
    }
    assert!(open_picture(&file("in.mp4")).unwrap_err().to_string().contains("not a picture"));
}

#[test]
fn a_brand_file_sits_on_top_of_the_defaults() {
    fs::write(file("brand.json"), r##"{"colors": {"primary": "#FF0000"}, "logo": "logo.png"}"##).unwrap();
    let brand = load_brand(Some(&file("brand.json"))).unwrap();
    assert_eq!((brand.colors.primary.as_str(), brand.colors.text.as_str(), brand.fonts.heading.as_str()), ("#FF0000", default_brand().colors.text.as_str(), default_brand().fonts.heading.as_str()));
    assert_eq!(brand.logo, Some(file("logo.png")));
    assert_eq!(load_brand(None).unwrap(), default_brand());
}

#[test]
fn a_brand_can_bring_its_own_font_file() {
    fs::create_dir_all(file("brand-fonts")).unwrap();
    fs::copy(FONTS.join("PlayfairDisplay.ttf"), file("brand-fonts/House.ttf")).unwrap();
    fs::write(file("brand-own-font.json"), r#"{"fonts": {"heading": "brand-fonts/House.ttf"}}"#).unwrap();
    let brand = load_brand(Some(&file("brand-own-font.json"))).unwrap();
    assert_eq!(brand.fonts.heading, "Playfair Display");
    assert!(has_font(&brand.fonts.heading));
    fs::write(file("brand-missing-font.json"), r#"{"fonts": {"body": "nowhere/Missing.otf"}}"#).unwrap();
    assert!(load_brand(Some(&file("brand-missing-font.json"))).unwrap_err().to_string().contains("Missing.otf"));
}

#[test]
fn a_missing_font_is_reported_not_silently_replaced() {
    setup();
    assert!(has_font("Inter") && has_font("Bebas Neue") && !has_font("Comic Sansz Nowhere"));
    let result = ok_json(&["picture", "text", &file("in.png"), &file("font-warn.png"), "--text", "Hi", "--font", "Comic Sansz Nowhere"]);
    assert!(result["warnings"].as_array().is_some_and(|w| w.iter().any(|w| w.as_str().unwrap().contains("Comic Sansz Nowhere"))), "{result}");
}

#[test]
fn formats_joedit_cannot_write_are_refused_up_front() {
    setup();
    let refused = cli(&["picture", "resize", &file("in.png"), &file("out.heic"), "--width", "100"]);
    assert_eq!(refused.code, 1);
    assert!(refused.stderr.contains("cannot write .heic"), "{}", refused.stderr);
}

#[test]
fn a_command_knows_its_outputs_real_name_and_files_named_after_it_get_it_too() {
    setup();
    // A command that writes its output, a record naming it (like voice clone's consent record) and a file named after
    // its stem (like voice speak's words). It runs on a temporary name, renamed when it worked.
    let commands = Commands::from([(
        "make",
        joedit::core::shared::Command::new("make <input> <output>", |a| {
            let output = a.arg(1);
            fs::write(output, "made")?;
            fs::write(format!("{output}.record.txt"), format!("output: {}", final_output(output)))?;
            let stem = output.trim_end_matches(".png");
            fs::write(format!("{stem}.words.json"), "[]")?;
            answer(json!({ "wrote": output, "words": format!("{stem}.words.json") }))
        }),
    )]);
    let output = file("named/made.png");
    let code = run_cli("test", &commands, &strings!["make", file("in.png"), output]);
    assert_eq!(code, 0);
    assert_eq!(fs::read_to_string(&output).unwrap(), "made");
    assert_eq!(fs::read_to_string(format!("{output}.record.txt")).unwrap(), format!("output: {output}"));
    assert!(std::path::Path::new(&file("named/made.words.json")).exists());
    let names: Vec<String> = fs::read_dir(file("named")).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    assert!(!names.iter().any(|n| n.starts_with(".joedit-")), "{names:?}");
    // Paths that are not the output come back as they are.
    assert_eq!(final_output("other.png"), "other.png");
}

#[test]
fn video_with_sound_is_written_to_webm_and_gif() {
    setup();
    let frame = vec![200u8; 64 * 48 * 4];
    for (name, sound) in [("sound.webm", Some("opus")), ("sound.gif", None), ("sound.mkv", Some("pcm_s16le")), ("sound-aac.mp4", Some("aac"))] {
        let options = VideoOptions { width: 64, height: 48, fps: 10.0, audio: Some(file("sound.mp3")), ..Default::default() };
        let mut writer = write_video(&file(name), &options).unwrap();
        for _ in 0..10 {
            writer.write(&frame).unwrap();
        }
        writer.finish().unwrap_or_else(|e| panic!("{name}: {e}"));
        let probed = probe(&file(name)).unwrap();
        assert_eq!(probed.audio().map(|a| a.codec_name.as_str()), sound, "{name}");
    }
    assert!(takes_audio("a.mp4") && takes_audio("a.webm") && !takes_audio("a.gif") && !takes_audio("a.png"));
}

#[test]
fn overlaying_an_hdr_clip_on_itself_converts_both() {
    setup();
    // A uniform clip, as HDR10. The overlay converts its main picture itself (as video overlay does); the layer still
    // has to be converted, or it comes out darker and duller than the main picture.
    paint(&file("uniform.png"), 64, 48, |_, _| [176, 64, 48, 255]);
    run_ffmpeg(&["-loglevel", "error", "-y", "-loop", "1", "-i", &file("uniform.png"), "-t", "1", "-r", "10", "-pix_fmt", "yuv420p", &file("uniform.mp4")]);
    hdr_copy(&file("uniform.mp4"), "smpte2084", &file("uniform-hdr.mp4"));
    let hdr = file("uniform-hdr.mp4");
    let graph = format!("[0:v]{HDR_TO_SDR},null[main];[1:v]scale=32:-2[layer];[main][layer]overlay=x=16:y=12[v]");
    let out = file("hdr-on-hdr.png");
    ffmpeg(&strings!["-i", hdr, "-i", hdr, "-filter_complex", graph, "-map", "[v]", "-frames:v", 1, out]).unwrap();
    let (outside, inside) = (rgba(&out, Some("1x1+4+4")), rgba(&out, Some("1x1+32+24")));
    let apart = outside.iter().zip(&inside).take(3).map(|(a, b)| (i32::from(*a) - i32::from(*b)).abs()).max().unwrap();
    assert!(apart <= 6, "the overlay {inside:?} differs from the picture under it {outside:?}");
    // The main picture is converted once, not twice.
    let args = bt709(&strings!["-i", hdr, "-i", hdr, "-filter_complex", format!("[0:v]{HDR_TO_SDR}[a];[1:v]null[b];[a][b]overlay[v]"), "-map", "[v]", out]);
    let graph = &args[args.iter().position(|a| a == "-filter_complex").unwrap() + 1];
    assert_eq!(graph.matches("tonemap").count(), 2, "{graph}");
}

#[test]
fn an_svg_drawn_bigger_stays_sharp() {
    let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10"><rect x="0" y="0" width="10" height="10" fill="#ff0000"/><rect x="10" y="0" width="10" height="10" fill="#0000ff"/></svg>"##;
    assert_eq!(svg_size(svg).unwrap(), (20, 10));
    let big = svg_picture_sized(svg, None, Some((400, 200))).unwrap();
    assert_eq!(big.dimensions(), (400, 200));
    // Drawn at that size, the edge between the colors is one pixel wide (a scaled-up 20x10 picture blurs it over 20).
    assert_eq!(big.get_pixel(198, 100).0, [255, 0, 0, 255]);
    assert_eq!(big.get_pixel(201, 100).0, [0, 0, 255, 255]);
    assert_eq!(svg_picture(svg, None).unwrap().dimensions(), (20, 10));
}

// Measures the overlapped frame helpers against lockstep on 10 s of 1080p with 6 ms of work per frame (what a GPU
// effect costs). Run with: cargo test --release --test engine -- --ignored --nocapture frame_pipeline_speed
#[test]
#[ignore]
fn frame_pipeline_speed() {
    let clip = file("bench-1080.mp4");
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=size=1920x1080:rate=30:duration=10", "-c:v", "libx264", "-preset", "ultrafast", &clip]);
    let options = VideoOptions { width: 1920, height: 1080, fps: 30.0, ..Default::default() };
    let work = |pixels: &mut [u8]| {
        std::thread::sleep(std::time::Duration::from_millis(6));
        pixels[0] = 255 - pixels[0];
    };
    let started = std::time::Instant::now();
    let mut out = write_video(&file("bench-lockstep.mp4"), &options).unwrap();
    for frame in read_frames(&clip, &FrameOptions::default()).unwrap() {
        let mut pixels = frame.unwrap().pixels;
        work(&mut pixels);
        out.write(&pixels).unwrap();
    }
    out.finish().unwrap();
    let lockstep = started.elapsed().as_secs_f64();
    let started = std::time::Instant::now();
    let frames = read_frames(&clip, &FrameOptions::default()).unwrap().ahead(3);
    let mut out = write_video(&file("bench-overlapped.mp4"), &options).unwrap().behind(3);
    for frame in frames {
        let mut pixels = frame.unwrap().pixels;
        work(&mut pixels);
        out.write(pixels).unwrap();
    }
    out.finish().unwrap();
    let overlapped = started.elapsed().as_secs_f64();
    eprintln!("lockstep {lockstep:.2} s, overlapped {overlapped:.2} s ({:.2}x)", lockstep / overlapped);
}
