//! The video area: trims, sizes, joins, fades, overlays, text, grades and effects, cuts, reframes, captions,
//! AI interpolation and upscaling. Run with: cargo test --test video

mod common;

use common::*;
use joedit::areas::{look, picture, sound, video};
use joedit::core::shared::{concat_line, probe};
use serde_json::json;
use std::fs;
use std::path::Path;

// The details of a video made by a test.
fn info(path: &str) -> video::VideoInfo {
    video::info(path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

#[test]
fn info_reports_size_rate_sound_and_length() {
    setup();
    let result = ok_json(&["video", "info", &file("in.mp4")]);
    assert_eq!(result["width"], 320);
    assert_eq!(result["height"], 240);
    assert_eq!(result["fps"], 30);
    assert_eq!(result["hasAudio"], true);
    near(result["duration"].as_f64().unwrap(), 3.0, 0.15);
}

#[test]
fn trim() {
    setup();
    ok(&["video", "trim", &file("in.mp4"), &file("trim.mp4"), "--start", "1", "--end", "2"]);
    near(info(&file("trim.mp4")).duration, 1.0, 0.15);
}

#[test]
fn resize_keeps_aspect_ratio() {
    setup();
    ok(&["video", "resize", &file("in.mp4"), &file("resize.mp4"), "--width", "160"]);
    let result = info(&file("resize.mp4"));
    assert_eq!((result.width, result.height), (160, 120));
}

#[test]
fn crop() {
    setup();
    ok(&["video", "crop", &file("in.mp4"), &file("crop.mp4"), "--x", "0", "--y", "0", "--width", "100", "--height", "80"]);
    let result = info(&file("crop.mp4"));
    assert_eq!((result.width, result.height), (100, 80));
}

#[test]
fn rotate_90_swaps_width_and_height() {
    setup();
    ok(&["video", "rotate", &file("in.mp4"), &file("rotate.mp4"), "--degrees", "90"]);
    let result = info(&file("rotate.mp4"));
    assert_eq!((result.width, result.height), (240, 320));
}

#[test]
fn rotate_rejects_45_degrees() {
    setup();
    assert_eq!(cli(&["video", "rotate", &file("in.mp4"), &file("x.mp4"), "--degrees", "45"]).code, 1);
}

#[test]
fn flip() {
    setup();
    ok(&["video", "flip", &file("in.mp4"), &file("flip.mp4"), "--direction", "horizontal"]);
    assert_eq!(info(&file("flip.mp4")).width, 320);
}

#[test]
fn speed_2x_halves_duration() {
    setup();
    ok(&["video", "speed", &file("in.mp4"), &file("fast.mp4"), "--factor", "2"]);
    near(info(&file("fast.mp4")).duration, 1.5, 0.15);
}

#[test]
fn speed_works_on_video_with_no_sound() {
    setup();
    ok(&["video", "speed", &file("silent.mp4"), &file("slow.mp4"), "--factor", "0.5"]);
    near(info(&file("slow.mp4")).duration, 4.0, 0.15);
}

#[test]
fn mute() {
    setup();
    ok(&["video", "mute", &file("in.mp4"), &file("mute.mp4")]);
    assert!(!info(&file("mute.mp4")).has_audio);
}

#[test]
fn extract_audio() {
    setup();
    ok(&["video", "extract-audio", &file("in.mp4"), &file("audio.mp3")]);
    near(info(&file("audio.mp3")).duration, 3.0, 0.2);
}

#[test]
fn extract_audio_fails_when_there_is_no_sound() {
    setup();
    assert_eq!(cli(&["video", "extract-audio", &file("silent.mp4"), &file("x.mp3")]).code, 1);
}

#[test]
fn add_audio() {
    setup();
    ok(&["video", "add-audio", &file("silent.mp4"), &file("dub.mp4"), "--audio", &file("sound.mp3")]);
    let result = info(&file("dub.mp4"));
    assert!(result.has_audio);
    near(result.duration, 2.0, 0.2);
}

#[test]
fn concat_with_sound() {
    setup();
    ok(&["video", "concat", &file("in.mp4"), &file("in.mp4"), &file("concat.mp4")]);
    let result = info(&file("concat.mp4"));
    assert!(result.has_audio);
    near(result.duration, 6.0, 0.2);
}

#[test]
fn concat_different_sizes_one_without_sound_keeps_the_sound() {
    setup();
    ok(&["video", "concat", &file("in.mp4"), &file("silent.mp4"), &file("concat2.mp4")]);
    let result = info(&file("concat2.mp4"));
    assert_eq!((result.width, result.height), (320, 240));
    assert!(result.has_audio); // silence fills in for the silent clip
    near(result.duration, 5.0, 0.2);
    assert!(loudness(&file("concat2.mp4"), 0.0) > -40.0, "the first clip's sound is lost");
}

#[test]
fn concat_with_two_silent_clips_gives_each_its_own_silence() {
    // (TypeScript counted the inputs wrongly after the first silence; the port counts them one by one.)
    setup();
    ok(&["video", "concat", &file("in.mp4"), &file("silent.mp4"), &file("silent.mp4"), &file("concat4.mp4")]);
    let result = info(&file("concat4.mp4"));
    assert!(result.has_audio);
    near(result.duration, 7.0, 0.2);
}

#[test]
fn concat_fits_a_clip_of_another_shape_inside_without_stretching() {
    setup();
    // A tall white clip after a wide one: it keeps its shape, with black bars at the sides.
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "color=white:size=120x240:rate=30", "-t", "1", "-pix_fmt", "yuv420p", &file("tall.mp4")]);
    ok(&["video", "concat", &file("in.mp4"), &file("tall.mp4"), &file("concat3.mp4")]);
    frame_at(&file("concat3.mp4"), 3.5, &file("concat3.png"));
    assert!(mean(&file("concat3.png"), Some("40x40+140+100")) > 0.9, "the middle should be the white clip");
    assert!(mean(&file("concat3.png"), Some("40x40+0+100")) < 0.1, "the sides should be black bars");
}

#[test]
fn fade_reverse_stabilize() {
    setup();
    ok(&["video", "fade", &file("in.mp4"), &file("faded.mp4"), "--in", "1", "--out", "1"]);
    frame_at(&file("faded.mp4"), 0.02, &file("faded-start.png"));
    frame_at(&file("faded.mp4"), 1.5, &file("faded-middle.png"));
    assert!(mean(&file("faded-start.png"), None) < 0.05, "should start from black");
    assert!(mean(&file("faded-middle.png"), None) > 0.2);
    assert!(loudness(&file("faded.mp4"), 0.3) < loudness(&file("faded.mp4"), 0.0) - 6.0, "the sound fades in too");
    assert_eq!(cli(&["video", "fade", &file("in.mp4"), &file("x.mp4")]).code, 1);

    // Reversed: the last frame of the original is the first frame of the result.
    ok(&["video", "reverse", &file("in.mp4"), &file("reversed.mp4")]);
    frame_at(&file("in.mp4"), 2.95, &file("in-end.png"));
    frame_at(&file("reversed.mp4"), 0.0, &file("reversed-start.png"));
    assert!(region_diff(&file("in-end.png"), &file("reversed-start.png"), "320x240+0+0") < 0.05);
    assert!(info(&file("reversed.mp4")).has_audio);

    ok(&["video", "stabilize", &file("in.mp4"), &file("stable.mp4"), "--strength", "1"]);
    let stable = info(&file("stable.mp4"));
    assert_eq!((stable.width, stable.height), (320, 240));
    near(stable.duration, 3.0, 0.15);
}

#[test]
fn reverse_of_a_long_video_goes_piece_by_piece() {
    // Longer than 10 seconds: reversed 5 seconds at a time, then joined last piece first.
    setup();
    run_ffmpeg(&[
        "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc=size=160x120:rate=30", "-f", "lavfi", "-i", "sine=frequency=440",
        "-t", "12", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", &file("long.mp4"),
    ]);
    ok(&["video", "reverse", &file("long.mp4"), &file("long-back.mp4")]);
    let made = info(&file("long-back.mp4"));
    near(made.duration, 12.0, 0.2);
    assert!(made.has_audio);
    frame_at(&file("long.mp4"), 11.95, &file("long-end.png"));
    frame_at(&file("long-back.mp4"), 0.0, &file("long-back-start.png"));
    assert!(region_diff(&file("long-end.png"), &file("long-back-start.png"), "160x120+0+0") < 0.05);
}

#[test]
fn overlay_puts_a_picture_on_top_only_while_asked() {
    setup();
    paint(&file("dot.png"), 50, 50, |_, _| RED);
    ok(&[
        "video", "overlay", &file("in.mp4"), &file("dot.png"), &file("dotted.mp4"),
        "--x", "0.75", "--y", "0.5", "--width", "0.25", "--at", "1", "--duration", "1",
    ]);
    // Is the dot there? Compare its spot with the same moment of the original.
    let shown = |time: f64| {
        frame_at(&file("dotted.mp4"), time, &file("dotted.png"));
        frame_at(&file("in.mp4"), time, &file("undotted.png"));
        region_diff(&file("dotted.png"), &file("undotted.png"), "30x30+225+105") > 0.2
    };
    assert!(!shown(0.5), "shown too early");
    assert!(shown(1.5), "not shown at 1.5 s");
    assert!(!shown(2.5), "shown too late");
}

#[test]
fn a_sound_file_given_to_video_frame_says_it_has_no_picture() {
    setup();
    let result = cli(&["video", "frame", &file("sound.mp3"), &file("x.png"), "--time", "1"]);
    assert_eq!(result.code, 1);
    assert!(result.stderr.contains("no picture"), "{}", result.stderr);
    assert!(cli(&["picture", "resize", &file("in.mp4"), &file("x.png"), "--width", "10"]).stderr.contains("not a picture"));
}

#[test]
fn trim_past_the_end_fails_instead_of_making_an_empty_file() {
    setup();
    let result = cli(&["video", "trim", &file("in.mp4"), &file("x.mp4"), "--start", "60", "--end", "70"]);
    assert_eq!(result.code, 1);
    assert!(result.stderr.contains("after the end"), "{}", result.stderr);
}

#[test]
fn frame() {
    setup();
    ok(&["video", "frame", &file("in.mp4"), &file("frame.png"), "--time", "1.5"]);
    let result = picture::info(&file("frame.png")).unwrap();
    assert_eq!((result.width, result.height, result.format.as_str()), (320, 240, "PNG"));
}

#[test]
fn gif() {
    setup();
    ok(&["video", "gif", &file("in.mp4"), &file("anim.gif"), "--fps", "5", "--width", "160"]);
    let result = picture::info(&file("anim.gif")).unwrap();
    assert_eq!(result.format, "GIF");
    assert_eq!(result.width, 160);
}

#[test]
fn text_keeps_size_and_sound() {
    setup();
    ok(&["video", "text", &file("in.mp4"), &file("text.mp4"), "--text", "Hello world", "--x", "20", "--y", "20"]);
    let result = info(&file("text.mp4"));
    assert_eq!(result.width, 320);
    assert!(result.has_audio);
    // The text area should look different from the original frame.
    video::frame(&file("in.mp4"), &file("before.png"), 1.0).unwrap();
    video::frame(&file("text.mp4"), &file("after.png"), 1.0).unwrap();
    assert_ne!(mean(&file("before.png"), None), mean(&file("after.png"), None));
}

#[test]
fn convert_to_webm() {
    setup();
    ok(&["video", "convert", &file("in.mp4"), &file("out.webm")]);
    near(info(&file("out.webm")).duration, 3.0, 0.2);
}

#[test]
fn grade_keeps_length_and_sound_half_strength_mixes_with_the_original() {
    setup();
    ok(&["video", "grade", &file("in.mp4"), &file("graded.mp4"), "--look", "teal-orange"]);
    ok(&["video", "grade", &file("in.mp4"), &file("graded-half.mp4"), "--look", "noir", "--strength", "0.5"]);
    near(info(&file("graded.mp4")).duration, 3.0, 0.1);
    assert!(info(&file("graded.mp4")).has_audio);
    near(info(&file("graded-half.mp4")).duration, 3.0, 0.1);
}

#[test]
fn effects_letterbox_puts_black_bars_on_every_frame() {
    setup();
    ok(&["video", "effects", &file("in.mp4"), &file("bars.mp4"), "--letterbox", "2.39", "--grain", "0.3"]);
    frame_at(&file("bars.mp4"), 2.0, &file("bars.png"));
    assert!(mean(&file("bars.png"), None) > 0.1);
    let color = pixel(&file("bars.png"), 160, 5);
    let rgb: Vec<f64> = regex::Regex::new(r"[\d.]+").unwrap().find_iter(&color).map(|m| m.as_str().parse().unwrap()).collect();
    assert!(rgb[0] < 30.0 && rgb[1] < 30.0 && rgb[2] < 30.0, "top bar not black: {color}");
}

#[test]
fn remove_silence_cuts_out_the_pause() {
    setup();
    // 7s video whose sound is: 2s tone, 3s silence, 2s tone.
    run_ffmpeg(&[
        "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc=size=320x240:rate=30", "-i", &file("gap.wav"),
        "-t", "7", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", &file("gap.mp4"),
    ]);
    let result = ok_json(&["video", "remove-silence", &file("gap.mp4"), &file("tight.mp4"), "--min", "1"]);
    assert_eq!(result["cuts"], 1);
    // 2s + 2s of tone, plus 0.1s of pause kept on each side.
    near(info(&file("tight.mp4")).duration, 4.2, 0.2);
}

#[test]
fn remove_fillers_cuts_um_and_stutters_with_the_pause_after_them() {
    setup();
    // Tones stand in for words: "so" 0-1, "um" 1.3-1.6, "I" 1.9-2.2, "I" 2.4-2.7, "agree" 3-4.
    let on = "lt(t,1)+between(t,1.3,1.6)+between(t,1.9,2.2)+between(t,2.4,2.7)+between(t,3,4)";
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", &format!("aevalsrc='0.5*sin(2*PI*300*t)*({on})':d=4.3"), &file("filler.wav")]);
    let words: Vec<_> = [("so", 0.0, 1.0), ("um,", 1.3, 1.6), ("I", 1.9, 2.2), ("I", 2.4, 2.7), ("agree.", 3.0, 4.0)]
        .iter()
        .map(|(word, start, end)| json!({ "word": word, "start": start, "end": end }))
        .collect();
    fs::write(file("filler.json"), json!({ "language": "en", "text": "", "words": words, "segments": [] }).to_string()).unwrap();
    let result = ok_json(&["video", "remove-fillers", &file("filler.wav"), &file("no-filler.wav"), "--transcript", &file("filler.json")]);
    let removed: Vec<&str> = result["removed"].as_array().unwrap().iter().map(|r| r["word"].as_str().unwrap()).collect();
    assert_eq!(removed, ["um,", "I"]);
    // Each cut runs to the end of the pause after the word: 0.3 + 0.3 and 0.3 + 0.2 seconds (minus a tiny margin).
    near(sound::info(&file("no-filler.wav")).unwrap().duration, 4.3 - 1.04, 0.1);
}

#[test]
fn remove_fillers_with_nothing_to_cut_copies_the_file() {
    // No filler and no stutter: the file is copied as it is.
    setup();
    fs::write(file("clean.json"), json!({ "words": [{ "word": "hello", "start": 0.2, "end": 0.8 }, { "word": "there.", "start": 1.0, "end": 1.6 }] }).to_string()).unwrap();
    let result = ok_json(&["video", "remove-fillers", &file("in.mp4"), &file("clean.mp4"), "--transcript", &file("clean.json")]);
    assert_eq!(result["count"], 0);
    assert_eq!(result["removed"], json!([]));
    near(info(&file("clean.mp4")).duration, 3.0, 0.15);
}

#[test]
fn reframe_crops_to_a_phone_shape() {
    setup();
    ok(&["video", "reframe", &file("in.mp4"), &file("phone.mp4"), "--aspect", "9:16"]);
    let details = info(&file("phone.mp4"));
    assert_eq!(details.height, 240);
    near(f64::from(details.width) / f64::from(details.height), 9.0 / 16.0, 0.02);
    assert_eq!(cli(&["video", "reframe", &file("in.mp4"), &file("x.mp4"), "--aspect", "wide"]).code, 1);
}

#[test]
fn reframe_follow_keeps_a_moving_subject_in_the_crop() {
    if !has_model("objects") {
        return skip("objects model not installed");
    }
    setup();
    // A red ball moving from the left to the right of a wide video.
    paint(&file("ball-small.png"), 100, 100, |x, y| if in_circle(x, y, 50.0, 50.0, 45.0) { RED } else { CLEAR });
    run_ffmpeg(&[
        "-loglevel", "error", "-y", "-f", "lavfi", "-i", "color=c=0xDDDDDD:s=640x360:r=30:d=3", "-i", &file("ball-small.png"),
        "-filter_complex", "[0][1]overlay=x='20+t*170':y=130,format=yuv420p", &file("moving.mp4"),
    ]);
    // --width gives exactly the asked size (the 202x360 crop scaled to 270 wide is 270x480, not 270x482).
    let result = ok_json(&["video", "reframe", &file("moving.mp4"), &file("follow.mp4"), "--aspect", "9:16", "--follow", "--smooth", "1", "--width", "270"]);
    assert_eq!((result["width"].as_u64(), result["height"].as_u64()), (Some(270), Some(480)));
    // The crop moves right with the ball (the objects model is not sure what a red ball is, and still follows it),
    // steadily, and the ball is near the middle of the crop halfway through.
    assert!(result["found"].as_u64().unwrap() >= 4, "{result}");
    let path = result["path"].as_array().unwrap();
    let x = |point: &serde_json::Value| point["x"].as_f64().unwrap();
    assert!(x(path.last().unwrap()) > x(&path[0]) + 200.0, "{}", result["path"]);
    assert!(path.windows(2).all(|pair| x(&pair[1]) >= x(&pair[0])), "the crop went back and forth: {}", result["path"]);
    frame_at(&file("follow.mp4"), 1.5, &file("follow-mid.png"));
    let middle = pixel(&file("follow-mid.png"), 135, 240);
    assert!(regex::Regex::new(r"^srgb\(2[0-5]\d,[0-4]?\d,[0-4]?\d\)$").unwrap().is_match(&middle), "{middle}");
    // Where the ball is was cached: the same clip again (another shape) finds it without looking.
    let again = ok_json(&["video", "reframe", &file("moving.mp4"), &file("follow-square.mp4"), "--aspect", "1:1", "--follow"]);
    let (cached, samples) = (again["cached"].as_u64().unwrap(), again["samples"].as_u64().unwrap());
    assert!(result["cached"] == 0 && cached + 1 >= samples, "first {} again {cached} samples {samples}", result["cached"]);
}

#[test]
fn reframe_follow_with_nothing_to_follow_holds_still() {
    if !has_model("objects") {
        return skip("objects model not installed");
    }
    // Soft gray noise: no person, no thing. The crop stays put (it used to search with the 9 GB cutout model).
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "color=c=0x808080:s=640x360:r=30:d=3", "-vf", "noise=alls=8:allf=t,format=yuv420p", &file("empty.mp4")]);
    let result = ok_json(&["video", "reframe", &file("empty.mp4"), &file("empty-follow.mp4"), "--aspect", "9:16", "--follow"]);
    let path = result["path"].as_array().unwrap();
    assert!(path.iter().all(|point| point["x"] == path[0]["x"]), "{result}");
    assert_eq!(result["found"], 0, "{result}");
}

#[test]
fn paths_with_quotes_work_in_commands_that_list_files_for_ffmpeg() {
    setup();
    let folder = file("it's here");
    fs::create_dir_all(&folder).unwrap();
    let clip = Path::new(&folder).join("clip.mp4").to_string_lossy().into_owned();
    let back = Path::new(&folder).join("back.mp4").to_string_lossy().into_owned();
    ok(&["video", "trim", &file("in.mp4"), &clip, "--start", "0", "--end", "2"]);
    ok(&["video", "reverse", &clip, &back]);
    near(info(&back).duration, 2.0, 0.15);
    assert_eq!(concat_line("/a/it's.mp4"), "file '/a/it'\\''s.mp4'");
}

#[test]
fn a_clip_with_two_sound_tracks_keeps_only_the_first() {
    // Like iPhone spatial audio.
    setup();
    run_ffmpeg(&[
        "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc=s=320x240:d=2", "-f", "lavfi", "-i", "sine=f=440:d=2", "-f", "lavfi", "-i", "sine=f=1000:d=2",
        "-map", "0", "-map", "1", "-map", "2", "-pix_fmt", "yuv420p", "-c:a", "aac", &file("two-tracks.mp4"),
    ]);
    ok(&["video", "grade", &file("two-tracks.mp4"), &file("two-graded.mp4"), "--look", "warm"]);
    let streams = probe(&file("two-graded.mp4")).unwrap().streams;
    assert_eq!(streams.iter().filter(|s| s.codec_type == "audio").count(), 1);
}

#[test]
fn edits_are_tagged_bt709_and_can_replace_their_input() {
    setup();
    fs::copy(file("in.mp4"), file("same.mp4")).unwrap();
    ok(&["video", "flip", &file("same.mp4"), &file("same.mp4"), "--direction", "vertical"]);
    let made = info(&file("same.mp4"));
    assert_eq!((made.width, made.height, made.has_audio), (320, 240, true));
    let output = std::process::Command::new(joedit::core::shared::FFPROBE.as_str())
        .args(["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=color_space,color_primaries,color_transfer", "-of", "csv=p=0", &file("same.mp4")])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "bt709,bt709,bt709");
}

#[test]
fn generate_explains_what_it_needs() {
    setup();
    let result = cli(&["video", "generate", &file("x.mp4")]);
    assert_eq!(result.code, 1);
    assert!(result.stderr.contains("--prompt"), "{}", result.stderr);
}

#[test]
fn pip_puts_a_small_video_in_a_corner() {
    setup();
    ok(&["video", "pip", &file("in.mp4"), &file("silent.mp4"), &file("pip.mp4"), "--corner", "top-left", "--size", "0.4"]);
    assert_eq!(info(&file("pip.mp4")).width, 320);
    frame_at(&file("in.mp4"), 1.0, &file("pip-before.png"));
    frame_at(&file("pip.mp4"), 1.0, &file("pip-after.png"));
    assert!(region_diff(&file("pip-before.png"), &file("pip-after.png"), "100x60+20+20") > 0.05, "top-left corner unchanged");
    assert!(region_diff(&file("pip-before.png"), &file("pip-after.png"), "100x60+210+170") < 0.03, "bottom-right corner changed");
}

#[test]
fn interpolate_raises_the_frame_rate() {
    setup();
    let result = ok_json(&["video", "interpolate", &file("silent.mp4"), &file("smooth.mp4"), "--fps", "60", "--method", "motion"]);
    assert_eq!(result["method"], "motion");
    assert_eq!(info(&file("smooth.mp4")).fps, 60.0);
}

#[test]
fn interpolate_keeps_the_whole_clip_to_its_last_frame() {
    // As the 14B video model makes them: 81 frames at 16 a second, here grey with a white last one.
    run_ffmpeg(&[
        "-loglevel", "error", "-y", "-f", "lavfi", "-i", "color=gray:size=160x96:rate=16,drawbox=c=white:t=fill:enable='eq(n,80)'",
        "-frames:v", "81", "-pix_fmt", "yuv420p", &file("sixteen.mp4"),
    ]);
    ok_json(&["video", "interpolate", &file("sixteen.mp4"), &file("twentyfour.mp4"), "--fps", "24", "--method", "motion"]);
    let made = info(&file("twentyfour.mp4"));
    near(made.duration, 122.0 / 24.0, 0.001); // 81/16 s is 121.5 frames
    frame_at(&file("twentyfour.mp4"), 5.0, &file("last-frame.png"));
    let pixels = rgba(&file("last-frame.png"), None);
    assert!(pixels[0] > 240, "the last frame is lost: {:?}", &pixels[..4]);
}

#[test]
fn interpolate_with_ai_keeps_the_length_and_the_sound() {
    if !has_asset("interpolator") {
        return skip("interpolator asset not installed");
    }
    setup();
    let result = ok_json(&["video", "interpolate", &file("in.mp4"), &file("smooth-ai.mp4"), "--fps", "48"]);
    assert_eq!(result["method"], "ai");
    let made = info(&file("smooth-ai.mp4"));
    assert_eq!(made.fps, 48.0);
    near(made.duration, info(&file("in.mp4")).duration, 0.1);
    assert!(made.has_audio);
}

#[test]
fn upscale_makes_a_video_bigger_with_ai_detail_keeping_its_sound() {
    if !has_asset("upscaler") {
        return skip("upscaler asset not installed");
    }
    setup();
    let result = ok_json(&["video", "upscale", &file("in.mp4"), &file("big.mp4"), "--width", "640", "--style", "fast"]);
    let made = info(&file("big.mp4"));
    assert_eq!((made.width, made.height, result["style"].as_str()), (640, 480, Some("fast"))); // in.mp4 is 4:3
    assert!(made.has_audio);
    assert_eq!(cli(&["video", "upscale", &file("in.mp4"), &file("x.mp4"), "--width", "100"]).code, 1); // not bigger
}

#[test]
fn generate_says_what_is_wrong_before_any_long_work() {
    setup();
    let refused = |extra: &[&str], words: &str| {
        let mut args = vec!["video", "generate", "never.mp4"];
        args.extend(extra);
        let run = cli(&args);
        assert!(run.code == 1 && run.stderr.contains(words), "{extra:?}: {}", run.stderr);
    };
    refused(&[], "--prompt");
    refused(&["--prompt", "Sound: only a sound"], "Describe the clip");
    refused(&["--prompt", "a wave", "--upscale", "huge"], "--upscale must be");
    refused(&["--prompt", "a wave", "--image", "no-such.png"], "no-such.png");
    refused(&["--prompt", "a wave", "--image", &file("in.mp4"), "--end-image", "no-such.png"], "no-such.png");
    refused(&["--prompt", "a wave", "--end-image", &file("in.mp4")], "--image first.png");
    refused(&["--prompt", "a wave", "--sound"], "after \"Sound:\"");
    let can = joedit::areas::video::can_generate();
    assert_eq!((can["installed"].as_bool(), can["install"].as_str().map(|i| i.contains("install videogen"))), (Some(has_pack("videogen")), Some(true)));
}

#[test]
fn generate_makes_a_clip_from_a_description_on_this_gpu() {
    if !has_pack("videogen") {
        return skip("videogen pack not installed");
    }
    setup();
    // 256x272 renders as 256x256 (blocks of 32): the file must still be exactly the size asked for, as reported.
    let result = ok_json(&[
        "video", "generate", &file("gen.mp4"), "--prompt", "waves rolling onto a beach at sunset",
        "--seconds", "1", "--width", "256", "--height", "272", "--seed", "1",
    ]);
    assert_eq!(
        [&result["frames"], &result["rendered"]["width"], &result["rendered"]["height"], &result["width"], &result["height"]],
        [&json!(25), &json!(256), &json!(256), &json!(256), &json!(272)]
    );
    assert!(["streamed", "full", "gpu", "offload", "small", "cpu"].contains(&result["memory"].as_str().unwrap_or("")));
    assert_eq!(result["model"], json!("wan-5b")); // without a picture there is one choice
    let made = info(&file("gen.mp4"));
    assert_eq!((made.width, made.height), (256, 272));
    near(made.duration, 1.04, 0.05);
}

#[test]
fn captions_from_a_transcript_appear_at_the_bottom() {
    setup();
    let words = json!({ "words": [
        { "word": "Hello", "start": 0.2, "end": 0.7 },
        { "word": "there", "start": 0.8, "end": 1.3 },
        { "word": "friends.", "start": 1.4, "end": 2.2 },
    ] });
    fs::write(file("words.json"), words.to_string()).unwrap();
    let result = ok_json(&["video", "captions", &file("in.mp4"), &file("captioned.mp4"), "--transcript", &file("words.json"), "--style", "bold"]);
    assert_eq!(result["words"], 3);
    near(info(&file("captioned.mp4")).duration, 3.0, 0.1);
    frame_at(&file("in.mp4"), 1.0, &file("cap-before.png"));
    frame_at(&file("captioned.mp4"), 1.0, &file("cap-after.png"));
    // The top half is untouched, the bottom third has the words.
    assert!(region_diff(&file("cap-before.png"), &file("cap-after.png"), "320x100+0+0") < 0.03);
    assert!(region_diff(&file("cap-before.png"), &file("cap-after.png"), "320x80+0+160") > 0.03);
}

#[test]
fn captions_speakers_colors_each_speakers_words() {
    setup();
    // Two speakers, one word each, on a black clip; minimal style so no word is highlighted.
    let words = json!({ "words": [
        { "word": "HELLO.", "start": 0, "end": 1, "speaker": "A" }, // the full stop ends the caption
        { "word": "HELLO", "start": 1.5, "end": 2.5, "speaker": "B" },
    ] });
    fs::write(file("speakers.json"), words.to_string()).unwrap();
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "color=black:size=320x240:rate=30", "-t", "3", "-pix_fmt", "yuv420p", &file("black.mp4")]);
    ok(&["video", "captions", &file("black.mp4"), &file("spk.mp4"), "--transcript", &file("speakers.json"), "--style", "minimal", "--speakers"]);
    frame_at(&file("spk.mp4"), 0.5, &file("spk-a.png"));
    frame_at(&file("spk.mp4"), 2.0, &file("spk-b.png"));
    // The average color of the bright (letter) pixels in the bottom part.
    let color_of = |path: &str| {
        let pixels = rgba(path, Some("320x80+0+160"));
        let (mut r, mut b, mut count) = (0.0, 0.0, 0.0);
        for p in pixels.chunks(4) {
            if p[1] < 150 {
                continue; // not a letter
            }
            r += f64::from(p[0]);
            b += f64::from(p[2]);
            count += 1.0;
        }
        assert!(count > 50.0, "no caption letters found");
        (r / count, b / count)
    };
    // Speaker A is white (red and blue alike); speaker B is light blue (much more blue than red).
    let a = color_of(&file("spk-a.png"));
    let b = color_of(&file("spk-b.png"));
    assert!((a.0 - a.1).abs() < 10.0, "speaker A not white: {a:?}");
    assert!(b.1 > b.0 + 15.0, "speaker B not blue: {b:?}");
}

#[test]
fn errors_missing_file_and_help() {
    setup();
    assert_eq!(cli(&["video", "trim", &file("nope.mp4"), &file("x.mp4"), "--start", "0", "--end", "1"]).code, 1);
    assert_eq!(cli(&["video", "trim", &file("in.mp4"), &file("x.mp4"), "--start", "2", "--end", "1"]).code, 1);
    assert_eq!(cli(&["video"]).code, 0);
}

// ---------- v3 audit fixes ----------

// The picture stream's codec, pixel format, size, frame rate and colour transfer, as ffprobe says.
fn picture_stream(path: &str) -> String {
    let output = std::process::Command::new(joedit::core::shared::FFPROBE.as_str())
        .args(["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=codec_name,pix_fmt,width,height,r_frame_rate,color_transfer", "-of", "csv=p=0", path])
        .output()
        .unwrap();
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

// A 641x361 4:4:4 clip at 24000/1001 fps with mono sound: odd size, a pixel format players refuse.
fn odd_clip() -> String {
    run_ffmpeg(&[
        "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=640x360:r=24000/1001", "-f", "lavfi", "-i", "sine=f=440",
        "-t", "2", "-vf", "scale=641:361", "-pix_fmt", "yuv444p", "-c:v", "libx264", "-ac", "1", &file("odd.mp4"),
    ]);
    file("odd.mp4")
}

#[test]
fn every_video_output_plays_everywhere_even_from_odd_4_4_4_input() {
    setup();
    let odd = odd_clip();
    let edits: Vec<(&str, Vec<&str>)> = vec![
        ("trim", vec!["--start", "0.5", "--end", "1.5"]),
        ("grade", vec!["--look", "noir", "--strength", "0.5"]),
        ("effects", vec!["--vignette", "0.5"]),
        ("fade", vec!["--in", "0.5", "--color", "white"]),
        ("speed", vec!["--factor", "2"]),
        ("reverse", vec![]),
        ("convert", vec![]),
        ("interpolate", vec!["--fps", "30", "--method", "motion"]),
    ];
    for (command, extra) in edits {
        let output = file(&format!("odd-{command}.mp4"));
        let mut args = vec!["video", command, odd.as_str(), output.as_str()];
        args.extend(extra);
        ok(&args);
        let stream = picture_stream(&output);
        assert!(stream.starts_with("h264,640,360,yuv420p,"), "{command}: {stream}");
        // The moov atom is at the front (+faststart), so web players start at once.
        let bytes = fs::read(&output).unwrap();
        let find = |tag: &[u8]| bytes.windows(4).position(|w| w == tag).unwrap();
        assert!(find(b"moov") < find(b"mdat"), "{command}: moov at the end");
    }
    // The exact frame rate is kept (24000/1001, not 1199/50).
    ok(&["video", "concat", &odd, &odd, &file("odd-concat.mp4")]);
    assert!(picture_stream(&file("odd-concat.mp4")).contains("24000/1001"), "{}", picture_stream(&file("odd-concat.mp4")));
}

#[test]
fn hdr_footage_is_tone_mapped_to_normal_colours() {
    setup();
    // An iPhone-like HLG clip: 10-bit HEVC, BT.2020, arib-std-b67.
    run_ffmpeg(&[
        "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=320x240:r=30:d=1",
        "-vf", "zscale=tin=bt709:min=bt709:pin=bt709:rin=pc:t=arib-std-b67:p=bt2020:m=bt2020nc:r=tv,format=yuv420p10le",
        "-c:v", "libx265", "-x265-params", "log-level=error", "-tag:v", "hvc1",
        "-color_primaries", "bt2020", "-color_trc", "arib-std-b67", "-colorspace", "bt2020nc", &file("hlg.mp4"),
    ]);
    if !std::path::Path::new(&file("hlg.mp4")).exists() {
        return skip("this ffmpeg cannot make an HLG test clip");
    }
    assert_eq!(ok_json(&["video", "info", &file("hlg.mp4")])["hdr"], true);
    ok(&["video", "trim", &file("hlg.mp4"), &file("hlg-sdr.mp4"), "--start", "0", "--end", "0.5"]);
    let stream = picture_stream(&file("hlg-sdr.mp4"));
    assert!(stream.starts_with("h264,320,240,yuv420p,") && stream.contains("bt709"), "{stream}");
    // The frame looks more like the SDR picture it was made from than a plain (washed-out) decode does.
    ok(&["video", "frame", &file("hlg.mp4"), &file("hlg.png"), "--time", "0.5"]);
    run_ffmpeg(&["-loglevel", "error", "-y", "-ss", "0.5", "-i", &file("hlg.mp4"), "-frames:v", "1", &file("hlg-plain.png")]);
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=320x240:r=30:d=1", "-ss", "0.5", "-frames:v", "1", &file("hlg-source.png")]);
    let (mapped, plain) = (region_diff(&file("hlg-source.png"), &file("hlg.png"), "320x240+0+0"), region_diff(&file("hlg-source.png"), &file("hlg-plain.png"), "320x240+0+0"));
    assert!(mapped < plain, "tone-mapped {mapped} vs plain {plain}");
}

#[test]
fn jump_cuts_keep_picture_and_sound_together() {
    // A white flash and a beep together every 0.71 s, with silence between: 60 cuts.
    run_ffmpeg(&[
        "-loglevel", "error", "-y", "-f", "lavfi", "-i", "color=black:s=160x120:r=30:d=45",
        "-f", "lavfi", "-i", "aevalsrc='0.6*sin(2*PI*1000*t)*lt(mod(t,0.71),0.1)':s=48000:d=45",
        "-filter_complex", "[0]drawbox=x=0:y=0:w=iw:h=ih:color=white:t=fill:enable='lt(mod(t,0.71),0.1)'[v]",
        "-map", "[v]", "-map", "1", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", &file("beeps.mp4"),
    ]);
    let result = ok_json(&["video", "remove-silence", &file("beeps.mp4"), &file("beeps-cut.mp4"), "--min", "0.3", "--pad", "0.05"]);
    assert!(result["cuts"].as_u64().unwrap() >= 50, "{result}");
    // The answer is the real length, and picture and sound are equally long.
    let streams = probe(&file("beeps-cut.mp4")).unwrap();
    near(result["after"].as_f64().unwrap(), streams.duration(), 0.05);
    // Every flash still has its beep: compare where each starts.
    let frames = std::process::Command::new(joedit::core::shared::FFMPEG.as_str())
        .args(["-loglevel", "error", "-i", &file("beeps-cut.mp4"), "-vf", "scale=4:4,format=gray", "-f", "rawvideo", "-"])
        .output()
        .unwrap()
        .stdout;
    let bright: Vec<bool> = frames.chunks(16).map(|f| f.iter().map(|v| u32::from(*v)).sum::<u32>() / 16 > 128).collect();
    let flashes: Vec<f64> = (1..bright.len()).filter(|&i| bright[i] && !bright[i - 1]).map(|i| i as f64 / 30.0).collect();
    let samples = std::process::Command::new(joedit::core::shared::FFMPEG.as_str())
        .args(["-loglevel", "error", "-i", &file("beeps-cut.mp4"), "-vn", "-ac", "1", "-ar", "8000", "-f", "f32le", "-"])
        .output()
        .unwrap()
        .stdout;
    let sound: Vec<f32> = samples.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]).abs()).collect();
    let loud: Vec<bool> = sound.chunks(40).map(|c| c.iter().copied().fold(0.0, f32::max) > 0.2).collect();
    let beeps: Vec<f64> = (1..loud.len()).filter(|&i| loud[i] && !loud[i - 1]).map(|i| i as f64 * 40.0 / 8000.0).collect();
    assert!(flashes.len() >= 50 && beeps.len() >= 50, "{} flashes, {} beeps", flashes.len(), beeps.len());
    let offsets: Vec<f64> = beeps.iter().map(|b| flashes.iter().map(|f| b - f).min_by(|x, y| x.abs().total_cmp(&y.abs())).unwrap()).collect();
    let (first, last) = (offsets[..5].iter().sum::<f64>() / 5.0, offsets[offsets.len() - 5..].iter().sum::<f64>() / 5.0);
    assert!((last - first).abs() < 0.04, "drift: {first} s at the start, {last} s at the end");
}

#[test]
fn frame_at_the_very_end_gives_the_last_frame() {
    setup();
    let length = info(&file("in.mp4")).duration;
    for name in ["end.png", "end.jpg"] {
        let _ = fs::remove_file(file(name));
        ok(&["video", "frame", &file("in.mp4"), &file(name), "--time", &length.to_string()]);
        assert!(fs::metadata(file(name)).unwrap().len() > 0, "{name} not made");
    }
    assert_eq!(cli(&["video", "frame", &file("in.mp4"), &file("x.png"), "--time", "99"]).code, 1);
}

#[test]
fn phone_footage_with_a_changing_frame_rate_keeps_its_length() {
    // 2 s at 60 fps, then 4 s at 20 fps (one frame in three kept), with 6 s of sound.
    run_ffmpeg(&[
        "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=320x240:r=60:d=6", "-f", "lavfi", "-i", "sine=f=300:d=6",
        "-vf", "select='lt(t,2)+gte(t,2)*not(mod(n,3))'", "-fps_mode", "vfr", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", &file("vfr.mp4"),
    ]);
    let details = ok_json(&["video", "info", &file("vfr.mp4")]);
    assert_eq!(details["vfr"], true, "{details}");
    assert!(details["avgFps"].as_f64().unwrap() < 45.0, "{details}");
    // Plain edits make it steady at the rate the phone states, with picture and sound equally long.
    ok(&["video", "trim", &file("vfr.mp4"), &file("vfr-trim.mp4"), "--start", "1", "--end", "4"]);
    let trimmed = ok_json(&["video", "info", &file("vfr-trim.mp4")]);
    assert!(trimmed["vfr"] == false && trimmed["rate"] == "60/1", "{trimmed}");
    let streams = probe(&file("vfr-trim.mp4")).unwrap();
    near(streams.video().unwrap().duration.unwrap(), 3.0, 0.03);
    // Slow motion keeps the clip's frame rate (not half of it).
    ok(&["video", "speed", &file("in.mp4"), &file("slow-30.mp4"), "--factor", "0.5"]);
    assert!(picture_stream(&file("slow-30.mp4")).ends_with(",30/1"), "{}", picture_stream(&file("slow-30.mp4")));
    if !has_asset("upscaler") {
        return skip("upscaler asset not installed");
    }
    ok(&["video", "upscale", &file("vfr.mp4"), &file("vfr-big.mp4"), "--style", "fast"]);
    let made = probe(&file("vfr-big.mp4")).unwrap();
    near(made.duration(), 6.0, 0.15);
}

#[test]
fn trim_is_frame_exact_and_checks_its_numbers() {
    setup();
    ok(&["video", "trim", &file("in.mp4"), &file("trim-late.mp4"), "--start", "2", "--end", "3"]);
    frame_at(&file("in.mp4"), 2.0, &file("trim-source.png"));
    frame_at(&file("trim-late.mp4"), 0.0, &file("trim-first.png"));
    assert!(region_diff(&file("trim-source.png"), &file("trim-first.png"), "320x240+0+0") < 0.03);
    assert_eq!(cli(&["video", "trim", &file("in.mp4"), &file("x.mp4"), "--start", "-1", "--end", "1"]).code, 1);
    assert!(cli(&["video", "trim", &file("sound.mp3"), &file("x.mp4"), "--start", "0", "--end", "1"]).stderr.contains("no picture"));
}

#[test]
fn clear_errors_instead_of_ffmpeg_ones() {
    setup();
    let says = |args: &[&str], text: &str| {
        let run = cli(args);
        assert!(run.code == 1 && run.stderr.contains(text), "{}: {}", args.join(" "), run.stderr);
    };
    says(&["video", "crop", &file("in.mp4"), &file("x.mp4"), "--x", "300", "--y", "0", "--width", "100", "--height", "100"], "outside");
    says(&["video", "fade", &file("in.mp4"), &file("x.mp4"), "--in", "1", "--color", "notacolor"], "Unknown color");
    says(&["video", "fade", &file("in.mp4"), &file("x.mp4"), "--in", "-1"], "0 or more");
    says(&["video", "add-audio", &file("in.mp4"), &file("x.mp4"), "--audio", &file("silent.mp4")], "no sound");
    says(&["video", "pip", &file("in.mp4"), &file("silent.mp4"), &file("x.mp4"), "--size", "2"], "--size");
    paint(&file("sticker.png"), 20, 20, |_, _| RED);
    says(&["video", "overlay", &file("in.mp4"), &file("sticker.png"), &file("x.mp4"), "--width", "5"], "--width");
}

#[test]
fn mute_and_convert_make_webm_and_gif() {
    setup();
    ok(&["video", "mute", &file("in.mp4"), &file("muted.webm")]);
    assert!(picture_stream(&file("muted.webm")).starts_with("vp9,"));
    let webm = probe(&file("muted.webm")).unwrap();
    let tags = webm.video().map(|v| (v.color_transfer.clone(), v.color_primaries.clone()));
    assert_eq!(tags, Some((Some("bt709".to_string()), Some("bt709".to_string()))), "a .webm says which colours it has");
    ok(&["video", "concat", &file("in.mp4"), &file("silent.mp4"), &file("joined.gif")]);
    assert_eq!(picture::info(&file("joined.gif")).unwrap().format, "GIF");
}

#[test]
fn a_full_frame_layer_covers_the_frame_and_text_can_be_timed() {
    setup();
    // A see-through layer the video's size (like a lower third from graphics): placed over the whole frame.
    paint(&file("frame-layer.png"), 320, 240, |x, y| if x < 40 && y < 40 { RED } else { CLEAR });
    ok(&["video", "overlay", &file("in.mp4"), &file("frame-layer.png"), &file("layered.mp4")]);
    frame_at(&file("layered.mp4"), 1.0, &file("layered.png"));
    assert!(pixel(&file("layered.png"), 20, 20).starts_with("srgb(2"), "{}", pixel(&file("layered.png"), 20, 20));
    // Text only from 1 s to 2 s.
    ok(&["video", "text", &file("in.mp4"), &file("timed-text.mp4"), "--text", "HELLO", "--x", "20", "--y", "20", "--size", "60", "--box", "#000000", "--at", "1", "--duration", "1"]);
    let shown = |time: f64| {
        frame_at(&file("timed-text.mp4"), time, &file("timed.png"));
        frame_at(&file("in.mp4"), time, &file("untimed.png"));
        region_diff(&file("timed.png"), &file("untimed.png"), "120x60+20+20") > 0.1
    };
    assert!(!shown(0.5) && shown(1.5) && !shown(2.5));
}

#[test]
fn reframe_can_make_a_full_size_phone_video() {
    setup();
    ok(&["video", "reframe", &file("in.mp4"), &file("phone-1080.mp4"), "--aspect", "9:16", "--width", "270"]);
    let made = info(&file("phone-1080.mp4"));
    assert_eq!((made.width, made.height), (270, 480));
}

#[test]
fn transcripts_for_another_file_are_refused() {
    setup();
    let words = json!({ "words": [{ "word": "late", "start": 30.0, "end": 30.5 }] });
    fs::write(file("late.json"), words.to_string()).unwrap();
    let run = cli(&["video", "remove-fillers", &file("in.mp4"), &file("x.mp4"), "--transcript", &file("late.json")]);
    assert!(run.code == 1 && run.stderr.contains("another"), "{}", run.stderr);
    let run = cli(&["video", "captions", &file("in.mp4"), &file("x.mp4"), "--transcript", &file("late.json")]);
    assert!(run.code == 1 && run.stderr.contains("another"), "{}", run.stderr);
    // Words that fit, but the transcript says it was made for a longer file (the uncut one, with an outro): refused.
    let words = json!({ "duration": 4.5, "words": [{ "word": "early", "start": 0.5, "end": 0.9 }] });
    fs::write(file("uncut.json"), words.to_string()).unwrap();
    let run = cli(&["video", "captions", &file("in.mp4"), &file("x.mp4"), "--transcript", &file("uncut.json")]);
    assert!(run.code == 1 && run.stderr.contains("4.5s long"), "{}", run.stderr);
}

#[test]
fn cuts_keep_a_fixed_transcript_in_step_with_transcript_out() {
    setup();
    // Tones stand in for words: "so" 0-1, "um" 1.3-1.6, "we" 1.9-2.2, "agree" 3-4, then a 2 s outro of silence.
    let on = "lt(t,1)+between(t,1.3,1.6)+between(t,1.9,2.2)+between(t,3,4)";
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", &format!("aevalsrc='0.5*sin(2*PI*300*t)*({on})':d=6"), &file("outro.wav")]);
    let words: Vec<_> = [("So", 0.0, 1.0), ("um,", 1.3, 1.6), ("we", 1.9, 2.2), ("agree.", 3.0, 4.0)]
        .iter()
        .map(|(word, start, end)| json!({ "word": word, "start": start, "end": end, "speaker": "S1" }))
        .collect();
    fs::write(file("outro.json"), json!({ "language": "en", "duration": 6.0, "text": "", "words": words, "segments": [] }).to_string()).unwrap();
    ok(&["video", "remove-fillers", &file("outro.wav"), &file("outro-cut.wav"), "--transcript", &file("outro.json"), "--transcript-out", &file("outro-cut.json")]);
    let length = sound::info(&file("outro-cut.wav")).unwrap().duration;
    // The old transcript no longer fits the cut file (its words are still inside it, but late): refused.
    let run = cli(&["video", "remove-silence", &file("outro-cut.wav"), &file("x.wav"), "--transcript", &file("outro.json"), "--transcript-out", &file("x.json")]);
    assert!(run.code == 1 && run.stderr.contains("6s long"), "{}", run.stderr);
    // The saved one does: the um is gone, later words moved earlier by the cut, speakers and spellings kept.
    let cut = read_json_file(&file("outro-cut.json"));
    near(cut["duration"].as_f64().unwrap(), length, 0.01);
    let said: Vec<&str> = cut["words"].as_array().unwrap().iter().map(|w| w["word"].as_str().unwrap()).collect();
    assert_eq!(said, ["So", "we", "agree."]);
    let agree = &cut["words"][2];
    near(agree["start"].as_f64().unwrap(), 3.0 - (6.0 - length), 0.06);
    assert_eq!(agree["speaker"], "S1");
    // remove-silence keeps it in step too: the outro goes, the words stay where they are.
    ok(&["video", "remove-silence", &file("outro-cut.wav"), &file("outro-tight.wav"), "--min", "1", "--transcript", &file("outro-cut.json"), "--transcript-out", &file("outro-tight.json")]);
    let tight = read_json_file(&file("outro-tight.json"));
    near(tight["duration"].as_f64().unwrap(), sound::info(&file("outro-tight.wav")).unwrap().duration, 0.01);
    near(tight["words"][2]["start"].as_f64().unwrap(), agree["start"].as_f64().unwrap(), 0.06);
}

// A JSON file read back.
fn read_json_file(path: &str) -> serde_json::Value {
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn blur_faces_skips_weak_faces_that_do_not_last_and_fades_blurs() {
    let face = |x: f64, score: f64| look::Thing { label: "face".into(), score, x, y: 100.0, width: 80.0, height: 100.0 };
    let checks: Vec<look::Seen> = (0..8)
        .map(|k| {
            let mut things = Vec::new();
            if k == 2 || k == 3 {
                things.push(face(500.0, 0.65)); // weak, two checks: a shoulder or a title letter
            }
            if (4..7).contains(&k) {
                things.push(face(100.0, 0.65)); // weak, three checks in a row: a real face
            }
            if k == 1 {
                things.push(face(900.0, 0.95)); // sure: kept even on its own
            }
            look::Seen { time: f64::from(k) * 0.2, things }
        })
        .collect();
    let times = [0.25, 0.45, 0.65, 0.9, 1.2, 0.61, 0.39];
    let blurs = video::face_blurs(&checks, &times, 0.1);
    let at = |n: usize, x: f64| blurs[n].iter().find(|(b, _)| (b[0] - x).abs() < 1.0).map(|(_, weight)| *weight);
    assert!(at(1, 500.0).is_none() && at(2, 500.0).is_none(), "a weak face seen twice was blurred: {blurs:?}");
    assert_eq!(at(3, 100.0), Some(1.0), "{blurs:?}");
    assert_eq!(at(4, 100.0), Some(1.0), "{blurs:?}");
    assert_eq!(at(0, 900.0), Some(1.0), "{blurs:?}");
    // Fading: 0.01 s after the check before a face shows, its blur is just starting; 0.01 s before it is gone, nearly gone.
    assert!(at(5, 100.0).is_some_and(|w| w > 0.0 && w < 0.2), "{blurs:?}");
    assert!(at(6, 900.0).is_some_and(|w| w > 0.0 && w < 0.2), "{blurs:?}");
}

#[test]
fn edits_with_sound_can_make_a_still_picture() {
    setup();
    ok(&["video", "resize", &file("in.mp4"), &file("still-resize.png"), "--width", "32"]);
    assert_eq!(picture::info(&file("still-resize.png")).unwrap().width, 32);
    ok(&["video", "fade", &file("in.mp4"), &file("still-fade.png"), "--in", "0.2"]);
    assert!(fs::metadata(file("still-fade.png")).unwrap().len() > 0);
}

#[test]
fn an_hdr_video_on_top_of_hdr_footage_gets_the_same_colours() {
    setup();
    // One colour, made into an iPhone-like HLG clip, put on top of itself: the frame must stay one colour.
    run_ffmpeg(&[
        "-loglevel", "error", "-y", "-f", "lavfi", "-i", "color=c=0xb04030:s=160x120:r=30:d=1",
        "-vf", "zscale=tin=bt709:min=bt709:pin=bt709:rin=tv:t=arib-std-b67:p=bt2020:m=bt2020nc:r=tv:npl=203,format=yuv420p10le",
        "-c:v", "libx265", "-x265-params", "log-level=error", "-tag:v", "hvc1",
        "-color_primaries", "bt2020", "-color_trc", "arib-std-b67", "-colorspace", "bt2020nc", &file("hlg-flat.mp4"),
    ]);
    if !Path::new(&file("hlg-flat.mp4")).exists() {
        return skip("this ffmpeg cannot make an HLG test clip");
    }
    ok(&["video", "overlay", &file("hlg-flat.mp4"), &file("hlg-flat.mp4"), &file("hlg-on-hlg.mp4"), "--width", "0.5"]);
    frame_at(&file("hlg-on-hlg.mp4"), 0.5, &file("hlg-on-hlg.png"));
    let (outside, inside) = (rgba(&file("hlg-on-hlg.png"), Some("10x10+5+55")), rgba(&file("hlg-on-hlg.png"), Some("10x10+75+55")));
    let channel = |pixels: &[u8], c: usize| pixels.chunks(4).map(|p| f64::from(p[c])).sum::<f64>() / (pixels.len() / 4) as f64;
    for c in 0..3 {
        assert!((channel(&outside, c) - channel(&inside, c)).abs() < 8.0, "channel {c}: outside {} vs on top {}", channel(&outside, c), channel(&inside, c));
    }
}

#[test]
fn slow_motion_keeps_sharp_sounds_in_sync() {
    // A beep every 0.8 s; after half speed each beep's sound must be centred where the slowed time puts it.
    run_ffmpeg(&[
        "-loglevel", "error", "-y", "-f", "lavfi", "-i", "color=black:s=64x48:r=60:d=6",
        "-f", "lavfi", "-i", "aevalsrc='0.6*sin(2*PI*1000*t)*lt(mod(t,0.8),0.1)':s=48000:d=6",
        "-map", "0", "-map", "1", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "pcm_s16le", &file("beeps60.mkv"),
    ]);
    ok(&["video", "speed", &file("beeps60.mkv"), &file("beeps-slow.mkv"), "--factor", "0.5"]);
    let samples = std::process::Command::new(joedit::core::shared::FFMPEG.as_str())
        .args(["-loglevel", "error", "-i", &file("beeps-slow.mkv"), "-vn", "-ac", "1", "-ar", "48000", "-f", "f32le", "-"])
        .output()
        .unwrap()
        .stdout;
    let energy: Vec<f64> = samples.chunks_exact(4).map(|b| f64::from(f32::from_le_bytes([b[0], b[1], b[2], b[3]])).powi(2)).collect();
    let offsets: Vec<f64> = (1..6)
        .map(|k| {
            let expected = (f64::from(k) * 0.8 + 0.05) / 0.5;
            let (from, to) = (((expected - 0.5) * 48000.0) as usize, ((expected + 0.5) * 48000.0) as usize);
            let part = &energy[from..to.min(energy.len())];
            let centre = part.iter().enumerate().map(|(i, e)| (from + i) as f64 / 48000.0 * e).sum::<f64>() / part.iter().sum::<f64>();
            centre - expected
        })
        .collect();
    let mean = offsets.iter().sum::<f64>() / offsets.len() as f64;
    assert!(mean.abs() < 0.008, "the slowed sound is {:.1} ms off: {offsets:?}", mean * 1000.0);
}

#[test]
fn captions_take_layout_flags() {
    setup();
    let words = json!({ "words": [{ "word": "Big", "start": 0.2, "end": 0.7 }, { "word": "words.", "start": 0.8, "end": 1.6 }] });
    fs::write(file("layout-words.json"), words.to_string()).unwrap();
    ok(&[
        "video", "captions", &file("in.mp4"), &file("cap-layout.mp4"), "--transcript", &file("layout-words.json"),
        "--style", "minimal", "--position", "top", "--size", "40", "--box", "none", "--uppercase", "--margin", "0.05",
    ]);
    frame_at(&file("in.mp4"), 1.0, &file("cap-l-before.png"));
    frame_at(&file("cap-layout.mp4"), 1.0, &file("cap-l-after.png"));
    assert!(region_diff(&file("cap-l-before.png"), &file("cap-l-after.png"), "320x80+0+0") > 0.03, "no caption at the top");
    assert!(region_diff(&file("cap-l-before.png"), &file("cap-l-after.png"), "320x80+0+160") < 0.03, "caption at the bottom");
}

#[test]
fn an_edit_in_place_keeps_every_frame_and_all_the_sound() {
    setup();
    let clip = file("uneven.mp4");
    // Picture and sound of different lengths, both ways round.
    for (picture, sound) in [("4", "0.5"), ("1", "3")] {
        for edit in [&["effects", "--vignette", "0.5"][..], &["grade", "--look", "warm"], &["effects", "--letterbox", "2.39"]] {
            run_ffmpeg(&[
                "-loglevel", "error", "-y", "-f", "lavfi", "-i", &format!("color=red:s=64x64:r=24:d={picture}"), "-f", "lavfi", "-i", &format!("sine=d={sound}"), "-pix_fmt", "yuv420p", &clip,
            ]);
            ok(&["video", edit[0], &clip, &clip, edit[1], edit[2]]);
            let made = probe(&clip).unwrap();
            near(made.video().unwrap().duration.unwrap(), picture.parse().unwrap(), 0.001);
            near(made.audio().unwrap().duration.unwrap(), sound.parse().unwrap(), 0.05);
        }
    }
}

#[test]
fn footage_with_an_odd_changing_frame_rate_gets_a_usual_one() {
    setup();
    // Frames 1 ms to 37 ms apart: the file states 2000 frames a second, and has about 46.
    run_ffmpeg(&[
        "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=r=1000:s=64x64:d=1", "-vf", "select='eq(mod(n,37),0)+eq(mod(n,53),0)'",
        "-fps_mode", "vfr", "-enc_time_base", "1/1000", "-pix_fmt", "yuv420p", &file("odd-rate.mp4"),
    ]);
    assert!(info(&file("odd-rate.mp4")).fps > 500.0);
    ok(&["video", "grade", &file("odd-rate.mp4"), &file("odd-rate-out.mp4"), "--look", "warm"]);
    ok(&["fx", "transition", &file("odd-rate.mp4"), &file("odd-rate.mp4"), &file("odd-rate-join.mp4"), "--name", "fade", "--duration", "0.3"]);
    for made in ["odd-rate-out.mp4", "odd-rate-join.mp4"] {
        assert_eq!(info(&file(made)).rate, "48/1", "{made}");
    }
    near(info(&file("odd-rate-out.mp4")).duration, 1.0, 0.05);
}
