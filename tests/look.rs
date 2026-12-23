//! The look area: contact sheets and strips, cuts, comparisons, colors, search by meaning, objects, faces,
//! reading text, tracking and the footage index. Run with: cargo test --test look

mod common;

use common::*;
use joedit::areas::{look, picture, video};
use joedit::core::shared::{TextStyle, draw_text, picture_canvas, save_canvas};
use std::fs;
use std::path::Path;

// The size of a picture made by a test.
fn size(path: &str) -> (u32, u32) {
    let info = picture::info(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    (info.width, info.height)
}

// Write text on a picture, as `picture text` does (white, bold, `size` pixels, (x, y) the top of the text).
fn write_text(input: &str, output: &str, text: &str, x: f64, y: f64, size: f64) {
    let mut surface = picture_canvas(input).expect("open picture");
    draw_text(surface.canvas(), text, x, y, &TextStyle { size: Some(size), ..Default::default() }).expect("draw text");
    save_canvas(&mut surface, output, 0).expect("save picture");
}

// A real photo that comes with macOS (an iPhone-style .heic), so no download is needed.
const ZEBRA: &str = "/Library/User Pictures/Animals/Zebra.heic";

#[test]
fn sheet_makes_a_labelled_grid_of_frames() {
    setup();
    let result = ok_json(&["look", "sheet", &file("in.mp4"), &file("sheet.png"), "--count", "4", "--width", "160"]);
    assert_eq!(result["times"].as_array().unwrap().len(), 4);
    // 2x2 grid of 160px frames, plus spacing and a title.
    let (width, height) = size(&file("sheet.png"));
    assert!((320..400).contains(&width), "width {width}");
    assert!(height > 240, "height {height}");
}

#[test]
fn sheet_explains_that_sound_files_have_no_picture() {
    setup();
    let result = cli(&["look", "sheet", &file("sound.mp3"), &file("x.png")]);
    assert_eq!(result.code, 1);
    assert!(result.stderr.contains("listen wave"), "{}", result.stderr);
}

#[test]
fn strip_makes_one_row_of_frames() {
    setup();
    let result = ok_json(&["look", "strip", &file("in.mp4"), &file("strip.png"), "--start", "1", "--end", "2", "--count", "5", "--width", "100"]);
    assert_eq!(result["times"], serde_json::json!([1, 1.25, 1.5, 1.75, 2]));
    let (width, height) = size(&file("strip.png"));
    assert!(width >= 500 && width > height * 3, "{width}x{height}");
}

#[test]
fn sheet_and_strip_work_when_the_sound_outlasts_the_picture() {
    setup();
    // 2 s of picture and 4 s of sound (common after adding music or a voice-over).
    run_ffmpeg(&[
        "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc=size=320x240:rate=30:duration=2", "-f", "lavfi", "-i", "sine=frequency=440:duration=4",
        "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", &file("long-sound.mp4"),
    ]);
    let result = ok_json(&["look", "sheet", &file("long-sound.mp4"), &file("long-sound-sheet.png"), "--count", "6", "--width", "120"]);
    let times: Vec<f64> = result["times"].as_array().unwrap().iter().map(|t| t.as_f64().unwrap()).collect();
    assert!(times.iter().all(|t| *t < 2.0), "frames past the picture's end: {times:?}");
    let strip = ok_json(&["look", "strip", &file("long-sound.mp4"), &file("long-sound-strip.png"), "--start", "1", "--end", "4", "--count", "4", "--width", "100"]);
    assert!(strip["times"][3].as_f64().unwrap() < 2.0, "{strip}");
    // Many frames from a short clip: every one is found (a missing one would repeat the frame before it).
    ok(&["look", "sheet", &file("silent.mp4"), &file("dense-sheet.png"), "--count", "70", "--width", "40"]);
    ok(&["look", "colors", &file("long-sound.mp4")]);
}

#[test]
fn colors_leave_out_see_through_pixels() {
    setup();
    // A red dot on a see-through picture: the colors are red only (not black for the empty part).
    paint(&file("dot-colors.png"), 100, 100, |x, y| if in_circle(x, y, 50.0, 50.0, 20.0) { RED } else { CLEAR });
    let result = ok_json(&["look", "colors", &file("dot-colors.png"), "--count", "3"]);
    let colors = result["colors"].as_array().unwrap();
    assert_eq!(colors.len(), 1, "{colors:?}");
    assert_eq!(colors[0]["hex"], "#FF0000");
    assert_eq!(cli(&["look", "colors", &file("dot-colors.png"), "--count", "0"]).code, 1);
}

#[test]
fn same_picture_ignores_noise_but_not_a_changed_word() {
    let (width, height) = (320u32, 180u32);
    let frame = |digit_on: bool, noise: u8| -> Vec<u8> {
        let mut pixels = Vec::new();
        for y in 0..height {
            for x in 0..width {
                // A dark frame with a white "digit" (a 10x14 block) that a changed frame does not have.
                let lit = digit_on && (150..160).contains(&x) && (80..94).contains(&y);
                let v = if lit { 255 } else { 40 + ((x * 7 + y * 13) % 3) as u8 * noise };
                pixels.extend([v, v, v, 255]);
            }
        }
        pixels
    };
    assert!(look::same_picture(&frame(true, 0), &frame(true, 2), width, height), "noise counted as a change");
    assert!(!look::same_picture(&frame(true, 0), &frame(false, 0), width, height), "a changed digit was missed");
}

#[test]
fn read_reads_a_still_video_once_and_keeps_its_text_for_every_check() {
    if !has_model("read") {
        return skip("read model not installed");
    }
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "color=c=0x223344:s=1280x720", "-frames:v", "1", &file("slide.png")]);
    write_text(&file("slide.png"), &file("slide.png"), "QUARTERLY RESULTS", 120.0, 280.0, 90.0);
    run_ffmpeg(&["-loglevel", "error", "-y", "-loop", "1", "-t", "6", "-i", &file("slide.png"), "-r", "25", "-pix_fmt", "yuv420p", &file("slide.mp4")]);
    let started = std::time::Instant::now();
    let result = ok_json(&["look", "read", &file("slide.mp4")]);
    let seconds = started.elapsed().as_secs_f64();
    assert_eq!(result["checked"], 6);
    assert_eq!(result["texts"][0]["text"], "QUARTERLY RESULTS", "{result}");
    assert_eq!((result["texts"][0]["start"].as_f64(), result["texts"][0]["end"].as_f64()), (Some(0.0), Some(6.0)), "{result}");
    eprintln!("read 6 checks of a still slide in {seconds:.1} s");
}

#[test]
fn find_in_a_folder_skips_a_broken_file() {
    if !has_model("vision") {
        return skip("vision model not installed");
    }
    let folder = file("find-folder");
    fs::create_dir_all(&folder).unwrap();
    paint(&format!("{folder}/ball.png"), 160, 120, |x, y| if in_circle(x, y, 80.0, 60.0, 40.0) { RED } else { WHITE });
    paint(&format!("{folder}/sky.png"), 160, 120, |_, _| [59, 130, 246, 255]);
    fs::write(format!("{folder}/broken.mp4"), b"12345").unwrap();
    fs::write(format!("{folder}/broken.png"), b"12345").unwrap();
    let result = ok_json(&["look", "find", &folder, "--query", "a red ball", "--top", "1"]);
    assert_eq!(result["searched"], 2, "{result}");
    assert!(result["matches"][0]["file"].as_str().unwrap().ends_with("ball.png"), "{result}");
    // Skipped files are named the same way as the matches (the path in the folder searched).
    let skipped: Vec<&str> = result["skipped"].as_array().unwrap().iter().map(|s| s["file"].as_str().unwrap()).collect();
    let names: Vec<String> = skipped.iter().map(|s| std::path::Path::new(s).file_name().unwrap().to_string_lossy().into_owned()).collect();
    assert_eq!(names, ["broken.mp4", "broken.png"]);
    let matched = result["matches"][0]["file"].as_str().unwrap();
    assert_eq!(std::path::Path::new(matched).parent(), std::path::Path::new(skipped[0]).parent(), "{result}");
}

#[test]
fn scenes_finds_the_cut_between_two_clips() {
    setup();
    ok(&["video", "concat", &file("in.mp4"), &file("silent.mp4"), &file("two-shots.mp4")]);
    let result = ok_json(&["look", "scenes", &file("two-shots.mp4")]);
    assert_eq!(result["count"], 1);
    let cut = result["cuts"][0].as_f64().unwrap();
    assert!((cut - 3.0).abs() < 0.1, "cut at {cut}");
}

#[test]
fn compare_same_picture_scores_0_different_pictures_more() {
    setup();
    // A mirrored copy (made with ffmpeg here; `picture flip` belongs to the picture area).
    run_ffmpeg(&["-loglevel", "error", "-y", "-i", &file("in.png"), "-vf", "hflip", &file("flipped.png")]);
    let same = ok_json(&["look", "compare", &file("in.png"), &file("in.png"), &file("same.png")]);
    let different = ok_json(&["look", "compare", &file("in.png"), &file("flipped.png"), &file("different.png")]);
    assert_eq!(same["difference"], 0);
    assert_eq!(same["same"], true);
    assert!(different["difference"].as_f64().unwrap() > 0.1);
    assert_eq!(different["same"], false);
    // Three panels side by side: first, second, differences.
    assert!(size(&file("different.png")).0 > 1200);
}

#[test]
fn colors_finds_the_main_colors_and_their_shares() {
    setup();
    // in.png is 3/4 red and 1/4 blue.
    let result = ok_json(&["look", "colors", &file("in.png"), "--count", "4", "--swatch", &file("swatch.png")]);
    let colors = result["colors"].as_array().unwrap();
    assert_eq!(colors.len(), 2, "{colors:?}");
    // Color reduction may land a step off (e.g. #0100FE), so compare each channel loosely.
    let channels = |hex: &str| [1, 3, 5].map(|i| i64::from_str_radix(&hex[i..i + 2], 16).unwrap());
    let close = |hex: &str, expected: &str| channels(hex).iter().zip(channels(expected)).all(|(a, b)| (a - b).abs() <= 4);
    assert!(close(colors[0]["hex"].as_str().unwrap(), "#FF0000"), "{}", colors[0]["hex"]);
    near(colors[0]["share"].as_f64().unwrap(), 0.75, 0.02);
    assert!(close(colors[1]["hex"].as_str().unwrap(), "#0000FF"), "{}", colors[1]["hex"]);
    assert!(Path::new(&file("swatch.png")).exists());
}

#[test]
fn find_locates_the_moment_that_matches_a_description() {
    if !has_model("vision") {
        return skip("vision model not installed");
    }
    // 2s of blue sky color, 2s of a red ball on white, 2s of green: the ball is at 2-4s.
    paint(&file("ball.png"), 320, 240, |x, y| if in_circle(x, y, 160.0, 120.0, 80.0) { RED } else { WHITE });
    run_ffmpeg(&[
        "-loglevel", "error", "-y",
        "-f", "lavfi", "-i", "color=c=0x3B82F6:s=320x240:r=30:d=2",
        "-loop", "1", "-t", "2", "-r", "30", "-i", &file("ball.png"),
        "-f", "lavfi", "-i", "color=c=0x16A34A:s=320x240:r=30:d=2",
        "-filter_complex", "[0][1][2]concat=n=3:v=1[v]", "-map", "[v]", "-pix_fmt", "yuv420p", &file("find.mp4"),
    ]);
    let result = ok_json(&["look", "find", &file("find.mp4"), "--query", "a red ball", "--top", "1", "--sheet", &file("found.png")]);
    let best = &result["matches"][0];
    let time = best["time"].as_f64().unwrap();
    assert!(time > 2.0 && time < 4.0, "best match at {time}");
    near(best["start"].as_f64().unwrap(), 2.0, 0.01);
    near(best["end"].as_f64().unwrap(), 4.0, 0.01);
    assert!(Path::new(&file("found.png")).exists());
}

#[test]
fn objects_finds_and_boxes_things_in_a_photo() {
    if !has_model("objects") || !Path::new(ZEBRA).exists() {
        return skip("objects model or macOS sample photo missing");
    }
    let result = ok_json(&["look", "objects", ZEBRA, "--draw", &file("zebra-boxes.png")]);
    let things = result["things"].as_array().unwrap();
    let zebra = things.iter().find(|t| t["label"] == "zebra").unwrap_or_else(|| panic!("{things:?}"));
    assert!(zebra["score"].as_f64().unwrap() > 0.8, "{things:?}");
    assert!(zebra["width"].as_f64().unwrap() > 300.0 && zebra["height"].as_f64().unwrap() > 300.0);
    assert_eq!(size(&file("zebra-boxes.png")).0, 512);
    assert!(cli(&["look", "objects", ZEBRA, "--what", "kazoo"]).stderr.contains("knows: face, person"));
    // Labels read as people write them ("dining table", not the model's "diningtable"); the old names still work.
    let known = cli(&["look", "objects", ZEBRA, "--what", "kazoo"]).stderr;
    assert!(known.contains("dining table") && known.contains("potted plant") && !known.contains("diningtable"), "{known}");
    ok(&["look", "objects", ZEBRA, "--what", "diningtable,zebra"]);
}

#[test]
fn read_finds_the_text_in_a_picture_and_when_text_shows_in_a_video() {
    if !has_model("read") {
        return skip("read model not installed");
    }
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "color=c=0x334455:s=1280x720", "-frames:v", "1", &file("sign.png")]);
    write_text(&file("sign.png"), &file("sign.png"), "GRAND OPENING", 100.0, 150.0, 90.0);
    let result = ok_json(&["look", "read", &file("sign.png"), "--draw", &file("sign-boxes.png")]);
    assert_eq!(result["text"], "GRAND OPENING");
    let line = &result["lines"][0];
    assert!((line["x"].as_f64().unwrap() - 100.0).abs() < 15.0 && (line["y"].as_f64().unwrap() - 160.0).abs() < 30.0, "{}", result["lines"]);
    assert!(Path::new(&file("sign-boxes.png")).exists());
    // A video: the sign for 2 s, then a second line joins it for 2 s.
    write_text(&file("sign.png"), &file("sign2.png"), "THANKS FOR COMING", 100.0, 450.0, 70.0);
    run_ffmpeg(&[
        "-loglevel", "error", "-y", "-loop", "1", "-t", "2", "-i", &file("sign.png"), "-loop", "1", "-t", "2", "-i", &file("sign2.png"),
        "-filter_complex", "[0][1]concat=n=2:v=1:a=0,format=yuv420p", &file("signs.mp4"),
    ]);
    let texts = ok_json(&["look", "read", &file("signs.mp4")])["texts"].clone();
    let seen: Vec<(String, f64, f64)> = texts
        .as_array()
        .unwrap()
        .iter()
        .map(|t| (t["text"].as_str().unwrap().to_string(), t["start"].as_f64().unwrap(), t["end"].as_f64().unwrap()))
        .collect();
    assert_eq!(seen, vec![("GRAND OPENING".to_string(), 0.0, 4.0), ("THANKS FOR COMING".to_string(), 2.0, 4.0)]);
}

// A folder with a picture and a 2 s video with sound.
fn footage(name: &str) -> String {
    let folder = file(name);
    fs::create_dir_all(&folder).unwrap();
    let inside = |file: &str| Path::new(&folder).join(file).to_string_lossy().into_owned();
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "color=c=0x334455:s=640x360", "-frames:v", "1", &inside("card.png")]);
    run_ffmpeg(&[
        "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc=s=320x240:d=2", "-f", "lavfi", "-i", "sine=f=440:d=2", "-shortest", "-pix_fmt", "yuv420p",
        &inside("clip.mp4"),
    ]);
    folder
}

// A "#rrggbb" color within 2 steps per channel of another (decoders on other processors round differently).
fn near_color(found: &serde_json::Value, wanted: &str) {
    let rgb = |hex: &str| (1..7).step_by(2).map(|i| i64::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect::<Vec<_>>();
    let text = found.as_str().unwrap_or_default();
    assert!(text.len() == 7 && rgb(text).iter().zip(rgb(wanted)).all(|(a, b)| (a - b).abs() <= 2), "{text} is not near {wanted}");
}

// The files logged in an index file.
fn logged(path: &str) -> serde_json::Value {
    serde_json::from_str::<serde_json::Value>(&fs::read_to_string(path).unwrap()).unwrap()["files"].clone()
}

#[test]
fn index_logs_a_folder_of_footage_and_only_looks_again_at_files_that_changed() {
    let folder = footage("footage");
    let first = ok_json(&["look", "index", &folder]);
    assert_eq!([&first["files"], &first["looked"], &first["reused"]], [2, 2, 0]);
    let log = logged(&format!("{folder}/index.json"));
    assert_eq!(log["card.png"]["kind"], "picture");
    near_color(&log["card.png"]["colors"][0], "#334455");
    assert_eq!(log["clip.mp4"]["kind"], "video");
    assert!((log["clip.mp4"]["duration"].as_f64().unwrap() - 2.0).abs() < 0.1 && log["clip.mp4"]["lufs"].as_f64().unwrap() < 0.0);
    let again = ok_json(&["look", "index", &folder]);
    assert_eq!([&again["looked"], &again["reused"]], [0, 2]);
    // --only picks parts; asking for other parts looks again. Progress goes to stderr, the result to stdout.
    let cuts_file = format!("{folder}/cuts.json");
    let only = cli(&["look", "index", &folder, "--only", "cuts", "--output", &cuts_file]);
    assert_eq!(only.code, 0, "{}", only.stderr);
    assert!(only.stderr.contains("index: 1/2"), "{}", only.stderr);
    let cuts = logged(&cuts_file);
    assert!(cuts["clip.mp4"].get("colors").is_none() && cuts["clip.mp4"].get("cuts").is_some(), "{}", cuts["clip.mp4"]);
    assert!(cli(&["look", "index", &folder, "--only", "smells"]).stderr.contains("smells"));
}

// The same as the test above, with only the parts that do not listen (so it runs before the listen area is done).
#[test]
fn index_without_the_listening_parts_logs_a_folder_and_reuses_unchanged_files() {
    let folder = footage("footage-seen");
    let parts = "cuts,colors,things,faces,text";
    let first = ok_json(&["look", "index", &folder, "--only", parts]);
    assert_eq!([&first["files"], &first["looked"], &first["reused"]], [2, 2, 0]);
    let log = logged(&format!("{folder}/index.json"));
    assert_eq!(log["card.png"]["kind"], "picture");
    assert_eq!(log["card.png"]["width"], 640);
    near_color(&log["card.png"]["colors"][0], "#334455");
    assert_eq!(log["clip.mp4"]["kind"], "video");
    assert!((log["clip.mp4"]["duration"].as_f64().unwrap() - 2.0).abs() < 0.1 && log["clip.mp4"]["lufs"].as_f64().unwrap() < 0.0);
    assert_eq!(log["clip.mp4"]["parts"], parts);
    // Pictures and videos log things and faces in the same shape: [{label, most, ...}] and {most, ...}.
    for name in ["card.png", "clip.mp4"] {
        if has_model("objects") {
            assert!(log[name]["things"].is_array(), "{name}: {}", log[name]["things"]);
        }
        if has_model("faces") {
            assert!(log[name]["faces"]["most"].is_u64(), "{name}: {}", log[name]["faces"]);
        }
    }
    let again = ok_json(&["look", "index", &folder, "--only", parts]);
    assert_eq!([&again["looked"], &again["reused"]], [0, 2]);
    let cuts_file = format!("{folder}/cuts.json");
    let only = cli(&["look", "index", &folder, "--only", "cuts", "--output", &cuts_file]);
    assert_eq!(only.code, 0, "{}", only.stderr);
    assert!(only.stderr.contains("index: 1/2"), "{}", only.stderr);
    let cuts = logged(&cuts_file);
    assert!(cuts["clip.mp4"].get("colors").is_none() && cuts["clip.mp4"].get("cuts").is_some(), "{}", cuts["clip.mp4"]);
    assert!(cli(&["look", "index", &folder, "--only", "smells"]).stderr.contains("smells"));
}

#[test]
fn objects_and_track_follow_a_thing_moving_through_a_video() {
    if !has_model("objects") || !Path::new(ZEBRA).exists() {
        return skip("objects model or macOS sample photo missing");
    }
    // A zebra photo sliding from left to right over a gray background for 3 seconds.
    run_ffmpeg(&[
        "-loglevel", "error", "-y", "-f", "lavfi", "-i", "color=c=gray:s=640x360:r=25:d=3", "-i", ZEBRA,
        "-filter_complex", "[1]scale=220:220[z];[0][z]overlay=x='20+t*120':y=70", "-pix_fmt", "yuv420p", &file("zebra.mp4"),
    ]);
    let seen = ok_json(&["look", "objects", &file("zebra.mp4"), "--every", "0.5", "--draw", &file("zebra-sheet.png")]);
    let zebra = seen["seen"].as_array().unwrap().iter().find(|s| s["label"] == "zebra").unwrap_or_else(|| panic!("{seen}")).clone();
    assert_eq!(zebra["most"], 1);
    let moments = zebra["moments"].as_array().unwrap();
    assert!(moments[0][0].as_f64().unwrap() <= 0.5 && moments[moments.len() - 1][1].as_f64().unwrap() >= 2.5, "{moments:?}");
    let result = ok_json(&["look", "track", &file("zebra.mp4"), &file("zebra-track.json"), "--what", "zebra", "--every", "0.25"]);
    assert!(result["coverage"].as_f64().unwrap() > 0.8, "{result}");
    let saved: serde_json::Value = serde_json::from_str(&fs::read_to_string(file("zebra-track.json")).unwrap()).unwrap();
    assert_eq!(saved["width"], 640);
    // The box moves right by about 120 pixels a second.
    let points = saved["points"].as_array().unwrap();
    let (first, last) = (&points[0], &points[points.len() - 1]);
    let speed = (last["x"].as_f64().unwrap() - first["x"].as_f64().unwrap()) / (last["time"].as_f64().unwrap() - first["time"].as_f64().unwrap());
    assert!(speed > 90.0 && speed < 150.0, "moves {speed} px/s");
}

#[test]
fn faces_finds_faces_and_blur_faces_hides_them_in_a_moving_video() {
    if !has_model("faces") || !has_pack("image") {
        return skip("faces model or image pack missing");
    }
    // A made-up photo of two people (made on this computer), then a 2 s pan across it.
    ok(&[
        "picture", "generate", &file("people.jpg"), "--prompt", "candid photo of two friends laughing at a cafe table, faces visible, a plain brick wall behind them, nobody else in the room",
        "--width", "768", "--height", "512", "--seed", "7",
    ]);
    let found = ok_json(&["look", "faces", &file("people.jpg")]);
    assert_eq!(found["count"], 2, "{found}");
    run_ffmpeg(&[
        "-loglevel", "error", "-y", "-loop", "1", "-i", &file("people.jpg"), "-f", "lavfi", "-i", "sine=frequency=300:duration=2",
        "-filter_complex", "[0]scale=960:-2,crop=640:480:x='80*t':y=40,format=yuv420p[v]", "-map", "[v]", "-map", "1:a", "-t", "2", "-r", "25", &file("people.mp4"),
    ]);
    let result = ok_json(&["video", "blur-faces", &file("people.mp4"), &file("blurred.mp4")]);
    assert_eq!(result["mostFaces"], 2);
    assert!(video::info(&file("blurred.mp4")).unwrap().has_audio);
    // The face is now smooth: its detail (difference from a blurred copy) drops a lot. Where the first face is in the
    // video after 1 s: 1.25 times bigger, with the pan 80 px along and 40 px down.
    let face = &found["things"][0];
    let at = |key: &str| face[key].as_f64().unwrap() * 1.25;
    let region = format!("60:80:{:.0}:{:.0}", at("x") + at("width") / 2.0 - 30.0 - 80.0, at("y") + at("height") / 2.0 - 40.0 - 40.0);
    let detail = |path: &str, region: &str| {
        let output = std::process::Command::new(joedit::core::shared::FFMPEG.as_str())
            .args(["-hide_banner", "-ss", "1", "-i", path, "-frames:v", "1", "-vf", &format!("crop={region},edgedetect,signalstats,metadata=print"), "-f", "null", "-"])
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&output.stderr).into_owned();
        regex::Regex::new(r"YAVG=([\d.]+)").unwrap().captures(&log).map(|c| c[1].parse::<f64>().unwrap()).unwrap_or(0.0)
    };
    assert!(detail(&file("blurred.mp4"), &region) < detail(&file("people.mp4"), &region) * 0.5, "face not blurred");
}

#[test]
fn watch_gives_shots_motion_and_pictures_of_one_video() {
    setup();
    // 3 s still black, then 3 s of one moving test picture, then a hard cut to 3 s of another, with sound.
    run_ffmpeg(&[
        "-loglevel", "error", "-y", "-f", "lavfi", "-i", "color=black:s=320x240:d=3:r=30", "-f", "lavfi", "-i", "testsrc=size=320x240:d=3:r=30",
        "-f", "lavfi", "-i", "testsrc2=size=320x240:d=3:r=30", "-f", "lavfi", "-i", "sine=frequency=300:duration=9",
        "-filter_complex", "[0][1][2]concat=n=3:v=1:a=0[v]", "-map", "[v]", "-map", "3", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", &file("shots.mp4"),
    ]);
    let folder = file("watched");
    let result = ok_json(&["look", "watch", &file("shots.mp4"), "--output", &folder, "--count", "6"]);
    assert_eq!(result["folder"], folder.as_str());
    assert_eq!(result["sheetTimes"].as_array().unwrap().len(), 6);
    assert!(Path::new(result["sheet"].as_str().unwrap()).exists());
    assert_eq!(result["scenes"], serde_json::json!([{ "start": 0, "end": 3 }, { "start": 3, "end": 6 }, { "start": 6, "end": 9 }]), "{result}");
    // One value a second; the black start stands still, the test pictures move.
    let motion = &result["motion"];
    assert_eq!(motion["values"].as_array().unwrap().len(), 9, "{motion}");
    assert_eq!(motion["still"], serde_json::json!([[0, 3]]), "{motion}");
    let busiest = result["busiest"].as_array().unwrap();
    assert!(!busiest.is_empty() && busiest.len() <= 3, "{result}");
    for moment in busiest {
        assert!(moment["start"].as_f64().unwrap() >= 3.0, "the still start is not busy: {moment}");
        assert!(Path::new(moment["strip"].as_str().unwrap()).exists());
    }
    assert_eq!(result["colors"].as_array().unwrap().len(), 5, "{result}");
    assert!(result["next"].as_str().unwrap().contains("listen hear"), "{result}");
    if !has_model("read") {
        assert!(result["notUsed"].as_str().unwrap().contains("read"), "{result}");
    }
    // Without --output it makes a new folder of its own in the temporary folder.
    let own = ok_json(&["look", "watch", &file("silent.mp4"), "--count", "2"]);
    let own_folder = own["folder"].as_str().unwrap();
    assert!(own_folder.contains("joedit-watch") && Path::new(own_folder).join("sheet.png").exists(), "{own}");
    assert!(!own["next"].as_str().unwrap().contains("listen hear"), "a silent video has no sound to hear: {own}");
    let sound = cli(&["look", "watch", &file("sound.mp3")]);
    assert_eq!(sound.code, 1);
    assert!(sound.stderr.contains("listen hear"), "{}", sound.stderr);
}

#[test]
fn watch_handles_odd_files_and_flags() {
    setup();
    // A .ts video is a video (colors come back), and a strip of picture 0 px tall at 64 wide still gives motion.
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=size=640x8:rate=30", "-t", "1.2", "-c:v", "libx264", "-g", "5", "-pix_fmt", "yuv420p", "-f", "mpegts", &file("thin.ts")]);
    let thin = ok_json(&["look", "watch", &file("thin.ts"), "--output", &file("watched-thin"), "--count", "2"]);
    assert!(thin["colors"].as_array().is_some_and(|c| !c.is_empty()), "{thin}");
    assert_eq!(thin["motion"]["values"].as_array().unwrap().len(), 2, "{thin}");
    // A still clip shorter than 2 s has no still stretch of 2 s.
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "color=gray:s=160x120:d=1.2:r=30", "-c:v", "libx264", "-pix_fmt", "yuv420p", &file("short-still.mp4")]);
    let still = ok_json(&["look", "watch", &file("short-still.mp4"), "--output", &file("watched-still"), "--count", "2"]);
    assert_eq!(still["motion"]["still"], serde_json::json!([]), "{still}");
    // A song's cover art is no picture to watch.
    run_ffmpeg(&[
        "-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=220:duration=1", "-i", &file("in.png"), "-map", "0", "-map", "1",
        "-c:a", "libmp3lame", "-c:v", "png", "-disposition:v:0", "attached_pic", &file("cover.mp3"),
    ]);
    let cover = cli(&["look", "watch", &file("cover.mp3")]);
    assert_eq!(cover.code, 1);
    assert!(cover.stderr.contains("listen hear"), "{}", cover.stderr);
    for every in ["0", "-1"] {
        let run = cli(&["look", "watch", &file("silent.mp4"), "--every", every]);
        assert_eq!(run.code, 1);
        assert!(run.stderr.contains("--every"), "{}", run.stderr);
    }
}

#[cfg(unix)]
#[test]
fn watch_clears_only_its_own_old_runs_and_never_through_a_link() {
    setup();
    let temp = Path::new(&file("own-temp")).to_path_buf();
    let runs = temp.join("joedit-watch");
    let watch = |input: &str| cli_in(&lib(), &temp, &["look", "watch", input, "--count", "2"], &[("TMPDIR", temp.to_str().unwrap())]);
    for name in ["old-run", "not-joedits"] {
        fs::create_dir_all(runs.join(name)).unwrap();
    }
    fs::write(runs.join("old-run").join(".joedit-run"), "").unwrap();
    for name in ["old-run", "not-joedits"] {
        let two_days_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 24 * 3600);
        fs::File::open(runs.join(name)).unwrap().set_modified(two_days_ago).unwrap();
    }
    // A long file name still fits in a folder name (at most 255 bytes).
    let long = file(&format!("{}.mp4", "é".repeat(120)));
    fs::copy(file("silent.mp4"), &long).unwrap();
    let run = watch(&long);
    assert_eq!(run.code, 0, "{}", run.stderr);
    let made: serde_json::Value = serde_json::from_str(run.stdout.trim()).unwrap();
    assert!(Path::new(made["folder"].as_str().unwrap()).join(".joedit-run").exists(), "{made}");
    assert!(!runs.join("old-run").exists() && runs.join("not-joedits").exists());
    // A link in place of its folder is refused.
    fs::remove_dir_all(&runs).unwrap();
    std::os::unix::fs::symlink(temp.join("elsewhere"), &runs).unwrap();
    let linked = watch(&file("silent.mp4"));
    assert_eq!(linked.code, 1);
    assert!(linked.stderr.contains("link"), "{}", linked.stderr);
}

// ---------- Review ----------

// A film of 24 frames a second made from ffmpeg sources in a row, with a tone at a normal loudness.
fn film(name: &str, parts: &[&str], more: &str) -> String {
    let sources: String = parts.iter().enumerate().map(|(n, part)| format!("{part},scale=640:360,setsar=1,format=yuv420p[p{n}];")).collect();
    let joined: String = (0..parts.len()).map(|n| format!("[p{n}]")).collect();
    let graph = format!("{sources}{joined}concat=n={}:v=1:a=0{more}[v];sine=f=300:r=48000,volume=6dB,atrim=0:60[a]", parts.len());
    run_ffmpeg(&["-loglevel", "error", "-y", "-filter_complex", &graph, "-map", "[v]", "-map", "[a]", "-shortest", "-c:v", "libx264", "-crf", "16", "-c:a", "aac", &file(name)]);
    file(name)
}

fn codes(result: &serde_json::Value) -> Vec<String> {
    result["faults"].as_array().unwrap().iter().map(|f| format!("{} {}", f["level"].as_str().unwrap(), f["code"].as_str().unwrap())).collect()
}

const MOVING: &str = "mandelbrot=s=640x360:r=24:start_scale=0.4:end_scale=0.05:end_pts=100,trim=0:3";
const OTHER: &str = "testsrc2=s=640x360:r=24:d=3";

#[test]
fn scenes_finds_the_cuts_between_dark_cards() {
    setup();
    let mut cards = Vec::new();
    for (n, words) in ["ONE THING", "ANOTHER WORD", "THE END"].iter().enumerate() {
        let card = file(&format!("dark-{n}.png"));
        run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "color=c=0x0b0b12:s=1280x720", "-frames:v", "1", &card]);
        write_text(&card, &card, words, 200.0 + 150.0 * n as f64, 300.0, 90.0);
        cards.push(card);
    }
    run_ffmpeg(&[
        "-loglevel", "error", "-y", "-loop", "1", "-t", "2", "-i", &cards[0], "-loop", "1", "-t", "1.6", "-i", &cards[1], "-loop", "1", "-t", "2", "-i", &cards[2],
        "-filter_complex", "[0][1][2]concat=n=3:v=1:a=0,format=yuv420p", &file("dark-cards.mp4"),
    ]);
    let result = ok_json(&["look", "scenes", &file("dark-cards.mp4")]);
    assert_eq!(result["cuts"], serde_json::json!([2, 3.6]), "{result}");
}

#[test]
fn review_stays_quiet_on_a_sound_film_and_writes_its_pictures() {
    setup();
    let shots = file("clean-shots.json");
    fs::write(&shots, r#"[{ "id": "zoom", "start": 0, "end": 3, "see": "" }, { "id": "test", "start": 3, "end": 6 }]"#).unwrap();
    let folder = file("clean-review");
    let result = ok_json(&["look", "review", &film("clean.mp4", &[MOVING, OTHER], ""), "--shots", &shots, "--output", &folder]);
    // The tone never ends: that is its one fault.
    assert!(codes(&result).iter().all(|c| c.ends_with("sound-cut-off") || c.starts_with("P2")), "{result}");
    for name in ["shots", "cuts", "phone", "timeline"] {
        assert!(Path::new(result["pictures"][name].as_str().unwrap()).exists(), "{name}: {result}");
    }
    assert!(!result["unseen"].as_array().unwrap().is_empty() && result.get("passed").is_none(), "{result}");
}

#[test]
fn review_measures_planted_faults_and_a_hold_excuses_a_still() {
    setup();
    // 3 s moving, 1.5 s black, 3 s of another picture with one stray frame in it, then 5 s of nothing changing.
    let parts = [MOVING, "color=black:r=24:d=1.5", OTHER, "testsrc=r=24:d=0.05,loop=119:1,trim=0:5,setpts=N/24/TB"];
    let film = film("faults.mp4", &parts, ",drawbox=c=black:t=fill:enable='eq(n,140)'");
    let shots = file("fault-shots.json");
    let plan = |hold: &str| format!(r#"[{{ "id": "a", "start": 0, "end": 4.5 }}, {{ "id": "b", "start": 4.5, "end": 7.5 }}, {{ "id": "c", "start": 7.5, "end": 12.5{hold} }}]"#);
    fs::write(&shots, plan("")).unwrap();
    let result = ok_json(&["look", "review", &film, "--shots", &shots, "--output", &file("fault-review")]);
    let found = codes(&result);
    for code in ["P0 black", "P1 flash-frame", "P1 frozen"] {
        assert!(found.iter().any(|c| c == code), "{code}: {result}");
    }
    let still = result["faults"].as_array().unwrap().iter().find(|f| f["code"] == "frozen").unwrap();
    assert_eq!(still["shot"], "c", "{still}");
    assert!(still["evidence"].as_str().unwrap().contains("5 s"), "{still}");
    fs::write(&shots, plan(r#", "hold": 5"#)).unwrap();
    let held = ok_json(&["look", "review", &film, "--shots", &shots, "--output", &file("fault-review")]);
    assert!(!codes(&held).iter().any(|c| c.ends_with("frozen")), "{held}");
    // A plan that names a field it does not have says so.
    fs::write(&shots, r#"[{ "id": "a", "start": 0, "end": 2, "sees": "x" }]"#).unwrap();
    assert!(cli(&["look", "review", &film, "--shots", &shots]).stderr.contains("sees"));
}

#[test]
fn a_hold_excuses_black_in_its_own_shot_only() {
    setup();
    let film = film("black-next.mp4", &[MOVING, "color=black:r=24:d=1", "color=black:r=24:d=2", OTHER], "");
    let shots = file("black-shots.json");
    let review = |end: f64| {
        fs::write(&shots, format!(r#"[{{ "id": "a", "start": 0, "end": 3 }}, {{ "id": "card", "start": 3, "end": {end}, "hold": 3 }}, {{ "id": "next", "start": {end}, "end": 9 }}]"#)).unwrap();
        let result = ok_json(&["look", "review", &film, "--shots", &shots, "--output", &file("black-review")]);
        result["faults"].as_array().unwrap().iter().filter(|f| f["code"] == "black").cloned().collect::<Vec<_>>()
    };
    let found = review(4.0);
    assert_eq!((found.len(), found[0]["shot"].as_str(), found[0]["at"][0].as_f64()), (1, Some("next"), Some(4.0)), "{found:?}");
    assert_eq!(review(6.0), Vec::<serde_json::Value>::new(), "all of it is the card's");
}

#[test]
fn review_looks_at_shots_of_one_frame() {
    setup();
    let shots = file("frame-shots.json");
    let frame = 1.0 / 24.0;
    // A film that is one frame, and one that ends on one.
    fs::write(&shots, format!(r#"[{{ "id": "only", "start": 0, "end": {frame} }}]"#)).unwrap();
    let one = film("one-frame.mp4", &["testsrc2=s=640x360:r=24:d=3,trim=end_frame=1"], "");
    ok_json(&["look", "review", &one, "--shots", &shots, "--output", &file("frame-review")]);
    fs::write(&shots, format!(r#"[{{ "id": "a", "start": 0, "end": 3 }}, {{ "id": "last", "start": 3, "end": {}, "hold": 1 }}]"#, 3.0 + frame)).unwrap();
    let last = film("last-frame.mp4", &[MOVING, "testsrc2=s=640x360:r=24:d=3,trim=end_frame=1"], "");
    let result = ok_json(&["look", "review", &last, "--shots", &shots, "--output", &file("frame-review")]);
    assert!(!codes(&result).iter().any(|c| c.ends_with("unplanned-cut") || c.ends_with("length-off")), "{result}");
}

#[test]
fn review_measures_words_on_screen() {
    if !has_model("read") {
        return skip("read model not installed");
    }
    setup();
    let card = file("words-card.png");
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "color=c=0x334455:s=1280x720", "-frames:v", "1", &card]);
    write_text(&card, &card, "Open every day of the week", 100.0, 200.0, 70.0);
    write_text(&card, &card, "from seven until nine", 100.0, 500.0, 14.0);
    let words = film("words.mp4", &[MOVING, &format!("movie='{}',loop=24:1,trim=0:1,setpts=N/24/TB,fps=24", card.replace('\\', "/").replace(':', "\\:")), OTHER], "");
    let shots = file("word-shots.json");
    fs::write(&shots, r#"[{ "id": "a", "start": 0, "end": 3 }, { "id": "words", "start": 3, "end": 4, "text": "Open every day of the week\nfrom seven until nine" }, { "id": "none", "start": 4, "end": 7, "text": "Come and see us" }]"#).unwrap();
    let result = ok_json(&["look", "review", &words, "--shots", &shots, "--output", &file("word-review")]);
    let has = |code: &str, words: &str| result["faults"].as_array().unwrap().iter().any(|f| f["code"] == code && f["evidence"].as_str().unwrap().contains(words));
    assert!(has("text-too-fast", "Open every day"), "{result}");
    assert!(has("text-small", "from seven"), "{result}");
    assert!(!has("text-small", "Open every day"), "{result}");
    assert!(has("text-missing", "Come and see us"), "{result}");
}

#[test]
fn take_finds_a_cut_and_a_picture_that_stops() {
    setup();
    let good = ok_json(&["look", "take", &film("take-good.mp4", &[OTHER], ""), "--output", &file("take-good")]);
    assert!(codes(&good).is_empty(), "{good}");
    assert!(Path::new(good["strip"].as_str().unwrap()).exists());
    let cut = ok_json(&["look", "take", &film("take-cut.mp4", &[MOVING, OTHER], ""), "--output", &file("take-cut")]);
    assert_eq!(codes(&cut), ["P0 unasked-cut"], "{cut}");
    let stops = ok_json(&["look", "take", &film("take-stops.mp4", &[OTHER, "testsrc2=s=640x360:r=24:d=3,trim=start_frame=71,loop=48:1,setpts=N/24/TB"], ""), "--output", &file("take-stops")]);
    assert_eq!(codes(&stops), ["P1 frozen"], "{stops}");
    let to = stops["use"]["to"].as_f64().unwrap();
    assert!((2.8..3.2).contains(&to), "{stops}");
}

#[test]
fn models_answer_the_same_on_the_gpu_and_the_cpu() {
    if !has_model("read") {
        return skip("read model not installed");
    }
    let sign = file("same-sign.png");
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "color=c=0x334455:s=1280x720", "-frames:v", "1", &sign]);
    write_text(&sign, &sign, "GRAND OPENING", 100.0, 150.0, 90.0);
    let home = file("empty-home");
    fs::create_dir_all(&home).unwrap();
    let cpu = std::process::Command::new(env!("CARGO_BIN_EXE_joedit")).args(["look", "read", &sign]).env("JOEDIT_HOME", lib()).env("JOEDIT_AI_CPU", "1").env("HOME", &home).output().unwrap();
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&cpu.stdout).unwrap(), ok_json(&["look", "read", &sign]));
    // ONNX Runtime's usage data for Microsoft is off: it leaves no device ID or log in the home folder.
    assert_eq!(fs::read_dir(&home).unwrap().count(), 0, "a model run wrote into the home folder");
}
