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
#[ignore = "needs the movie area (movie validate)"]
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
fn every_video_written_is_tagged_bt709() {
    let tagged = bt709(&["-i", "a.png", "out.mp4"]);
    assert_eq!(tagged.join(" "), "-i a.png -colorspace bt709 -color_primaries bt709 -color_trc bt709 -color_range tv -x264-params colorprim=bt709:transfer=bt709 out.mp4");
    assert_eq!(bt709(&["-i", "a.mp4", "-c:v", "copy", "out.mp4"]).join(" "), "-i a.mp4 -c:v copy out.mp4");
    assert_eq!(bt709(&["-i", "a.mp4", "out.wav"]).join(" "), "-i a.mp4 out.wav");
    assert!(!bt709(&["-i", "a.png", "out.webm"]).contains(&"-x264-params".to_string()));
    assert_eq!(concat_line("O'Brien/clip.mp4"), r"file 'O'\''Brien/clip.mp4'");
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
    assert_eq!((brand.colors.primary.as_str(), brand.colors.text.as_str(), brand.fonts.heading.as_str()), ("#FF0000", "#FFFFFF", "Montserrat"));
    assert_eq!(brand.logo, Some(file("logo.png")));
    assert_eq!(load_brand(None).unwrap(), default_brand());
}
