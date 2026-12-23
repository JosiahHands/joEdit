//! The movie area: validate, templates and render (scenes, transitions, layers, fx, sound, caches, beat sync, check).
//! Run with: cargo test --test movie
//!
//! Movies here are made only of color, picture and video scenes, so these tests do not need Chrome.
//! Each test renders in a folder of its own: tests run at the same time, and every movie folder has its own cache.

mod common;

use common::*;
use joedit::areas::video;
use serde_json::{Value, json};
use std::fs;
use std::path::Path;

// A folder for one test's movies, with copies of the sample files they use.
fn folder(name: &str, samples: &[&str]) -> String {
    setup();
    let dir = file(name);
    fs::create_dir_all(&dir).expect("test folder");
    for sample in samples {
        fs::copy(file(sample), Path::new(&dir).join(sample)).expect("copy sample");
    }
    dir
}

// A file in a test's folder.
fn at(dir: &str, name: &str) -> String {
    Path::new(dir).join(name).to_string_lossy().into_owned()
}

// Write a movie file into a test's folder; returns its path.
fn write(dir: &str, name: &str, movie: &Value) -> String {
    let path = at(dir, name);
    fs::write(&path, movie.to_string()).expect("write movie");
    path
}

// All the errors validate finds, one per line.
fn errors(movie: &str) -> String {
    let result = ok_json(&["movie", "validate", movie]);
    assert_eq!(result["valid"], false, "{result}");
    result["errors"].as_array().unwrap().iter().map(|e| e.as_str().unwrap().to_string()).collect::<Vec<_>>().join("\n")
}

// Each pattern must be found in the text.
fn has_all(text: &str, patterns: &[&str]) {
    for pattern in patterns {
        assert!(regex::Regex::new(pattern).unwrap().is_match(text), "no {pattern} in:\n{text}");
    }
}

// The red, green and blue of the pixel at (x, y).
fn rgb(path: &str, x: u32, y: u32) -> Vec<f64> {
    regex::Regex::new(r"[\d.]+").unwrap().find_iter(&pixel(path, x, y)).map(|m| m.as_str().parse().unwrap()).collect()
}

fn basic() -> Value {
    json!({
        "size": "320x180",
        "scenes": [
            { "color": "red", "duration": 1.5 },
            { "image": "in.png", "motion": "zoom-in", "duration": 1.5, "transition": "fade" },
            { "video": "in.mp4", "from": 0.5, "to": 2.5, "transition": { "type": "wipeleft", "duration": 0.5 } },
        ],
        "audio": [{ "file": "sound.mp3", "volume": 0.5, "duck": true, "fadeOut": 1 }],
        "sfx": [{ "type": "whoosh", "at": 1 }],
        "look": "warm",
        "effects": { "vignette": 0.3 },
    })
}

#[test]
fn validate_lists_every_problem_with_a_hint() {
    let dir = folder("movie-bad", &["in.png"]);
    let bad = write(
        &dir,
        "bad.json",
        &json!({
            "size": "big",
            "scenes": [
                { "color": "red", "duration": 1, "transition": "fade" },
                { "video": "missing.mp4" },
                { "image": "in.png", "motion": "spin", "durration": 2 },
                { "title": "x", "color": "blue" },
                { "color": "blue", "transition": "teleport" },
            ],
            "sfx": [{ "type": "kazoo", "at": 1 }],
        }),
    );
    let all = errors(&bad);
    has_all(&all, &["size", "first scene", r"missing\.mp4", r#"motion "spin""#, "parallax-orbit", r#"unknown key "durration""#, "exactly one of", r#"transition "teleport""#, "kazoo"]);
    // Rendering a broken movie fails with the same list.
    let render = cli(&["movie", "render", &bad, &at(&dir, "x.mp4")]);
    assert_eq!(render.code, 1);
    assert!(render.stderr.contains("missing.mp4"), "{}", render.stderr);
}

#[test]
fn layers_move_by_keyframes_and_follow_a_tracked_thing() {
    let dir = folder("movie-layers", &[]);
    paint(&at(&dir, "square.png"), 40, 40, |_, _| WHITE);
    // A made-up track: a 40x40 box moving from the left to the right of a 320x180 clip in 2 seconds.
    let points: Vec<Value> = (0..3).map(|t| json!({ "time": t, "x": 20 + t * 120, "y": 70, "width": 40, "height": 40 })).collect();
    fs::write(at(&dir, "box-track.json"), json!({ "label": "box", "width": 320, "height": 180, "every": 1, "points": points }).to_string()).unwrap();
    let movie = write(
        &dir,
        "layers.json",
        &json!({
            "size": "320x180",
            "scenes": [
                { "color": "black", "duration": 2, "layers": [
                    // Top strip: slides from x 0.25 to 0.75.
                    { "image": "square.png", "width": 0.1, "y": 0.15, "keys": [{ "time": 0, "x": 0.25 }, { "time": 1.9, "x": 0.75 }] },
                    // Middle: sits on the tracked box.
                    { "image": "square.png", "width": 0.1, "track": "box-track.json", "anchor": "center", "blend": "screen" },
                ] },
            ],
        }),
    );
    let video_file = at(&dir, "layers.mp4");
    ok(&["movie", "render", &movie, &video_file]);
    let (start, end) = (at(&dir, "layers-start.png"), at(&dir, "layers-end.png"));
    frame_at(&video_file, 0.05, &start);
    frame_at(&video_file, 1.95, &end);
    let bright = |path: &str, region: &str| mean(path, Some(region)) > 0.5;
    // Keyframes: left at the start, right at the end.
    assert!(bright(&start, "20x10+70+22") && !bright(&start, "20x10+230+22"));
    assert!(bright(&end, "20x10+230+22") && !bright(&end, "20x10+70+22"));
    // Tracking: the box centre is at x 40 at the start and x 280 at the end (y 90).
    assert!(bright(&start, "10x10+35+85") && !bright(&start, "10x10+275+85"));
    assert!(bright(&end, "10x10+275+85"));
}

#[test]
fn a_tracked_layer_follows_the_clip_at_the_scenes_speed() {
    let dir = folder("movie-speed-track", &[]);
    paint(&at(&dir, "square.png"), 40, 40, |_, _| WHITE);
    // A 4 second black clip, and a track of a box moving right by 60 px per second of the clip.
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "color=black:s=320x180:r=30:d=4", "-c:v", "libx264", "-pix_fmt", "yuv420p", &at(&dir, "clip.mp4")]);
    let points: Vec<Value> = (0..5).map(|t| json!({ "time": t, "x": 20 + t * 60, "y": 70, "width": 40, "height": 40 })).collect();
    fs::write(at(&dir, "box-track.json"), json!({ "label": "box", "width": 320, "height": 180, "every": 1, "points": points }).to_string()).unwrap();
    // At speed 2 the scene lasts 2 s, and 1.5 s into it shows the clip at 3 s.
    let movie = write(
        &dir,
        "speed.json",
        &json!({
            "size": "320x180",
            "scenes": [{ "video": "clip.mp4", "speed": 2, "layers": [{ "image": "square.png", "width": 0.1, "track": "box-track.json", "anchor": "center" }] }],
        }),
    );
    let video_file = at(&dir, "speed.mp4");
    ok(&["movie", "render", &movie, &video_file]);
    near(video::info(&video_file).unwrap().duration, 2.0, 0.15);
    let still = at(&dir, "speed-1.5.png");
    frame_at(&video_file, 1.5, &still);
    // The box centre at clip time 3 is x 220 (at clip time 1.5 it would be x 130).
    assert!(mean(&still, Some("10x10+215+85")) > 0.5, "the layer is not on the box at the clip's time");
    assert!(mean(&still, Some("10x10+125+85")) < 0.2, "the layer follows scene time, not clip time");
}

#[test]
fn scene_fx_with_keyframed_amount_and_a_gpu_transition() {
    if !has_gpu() {
        return skip("no graphics chip");
    }
    let dir = folder("movie-gpu", &[]);
    let movie = write(
        &dir,
        "gpu.json",
        &json!({
            "size": "320x180",
            "scenes": [
                { "color": "#ff0000", "duration": 1 },
                // Inverted blue is yellow; the effect fades in over the first 0.4 s of the scene.
                { "color": "#0000ff", "duration": 1.5, "transition": { "type": "cube", "duration": 0.5 },
                  "fx": { "effect": "invert", "keys": [{ "time": 0, "amount": 0 }, { "time": 0.4, "amount": 1 }] } },
            ],
            "fx": "vignette",
        }),
    );
    let video_file = at(&dir, "gpu.mp4");
    let result = ok_json(&["movie", "render", &movie, &video_file]);
    near(result["duration"].as_f64().unwrap(), 2.0, 0.05); // 1 + 1.5 - 0.5
    let still = at(&dir, "gpu.png");
    let centre = |time: f64| {
        frame_at(&video_file, time, &still);
        rgb(&still, 160, 90)
    };
    let c = centre(0.2);
    assert!(c[0] > 200.0 && c[1] < 50.0 && c[2] < 50.0, "not red at the start: {c:?}");
    let c = centre(1.9);
    assert!(c[0] > 200.0 && c[1] > 200.0 && c[2] < 60.0, "not yellow (inverted blue) at the end: {c:?}");
}

#[test]
fn validate_explains_the_movie_v2_keys() {
    let dir = folder("movie-bad2", &["in.png"]);
    let bad = write(
        &dir,
        "bad2.json",
        &json!({
            "scenes": [
                { "color": "red", "fx": "sparkle", "layers": [{ "text": "hi", "blend": "melt", "keys": [{ "time": 0, "color": 1 }] }, { "image": "in.png", "text": "both" }] },
                { "color": "blue", "transition": "warp-speed", "fx": { "effect": "lut" } },
            ],
            "voiceover": { "text": "hello", "reverb": "bathroom" },
        }),
    );
    has_all(
        &errors(&bad),
        &[r#"effect "sparkle""#, r#"blend "melt""#, r#""color" cannot be keyframed"#, "exactly one of image, video or text", r#"transition "warp-speed""#, "lut effect needs", r#"reverb "bathroom""#],
    );
}

#[test]
fn templates_write_starting_movies_that_name_their_placeholder_files() {
    let dir = folder("movie-templates", &[]);
    let list = ok_json(&["movie", "templates"]);
    assert!(list["templates"].as_array().unwrap().len() >= 6);
    let slides = at(&dir, "slides.json");
    let made = ok_json(&["movie", "template", "slideshow", &slides]);
    assert!(made["notes"].as_str().unwrap().contains("photo1.jpg"));
    // Written as indented JSON with a final newline.
    let text = fs::read_to_string(&slides).unwrap();
    assert!(text.starts_with("{\n  \"") && text.ends_with("}\n"));
    has_all(&errors(&slides), &[r"photo1\.jpg"]);
}

#[test]
fn render_joins_scenes_with_transitions_mixes_sound_checks_the_result_and_reuses_unchanged_scenes() {
    // One test (the TypeScript had two in a row): the second part reuses the first part's cached scenes.
    let dir = folder("movie-basic", &["in.png", "in.mp4", "sound.mp3"]);
    let movie = write(&dir, "basic.json", &basic());
    let first = at(&dir, "movie.mp4");
    let result = ok_json(&["movie", "render", &movie, &first]);
    assert_eq!(result["rendered"], 3);
    // 1.5 + 1.5 + 2 seconds, minus the two transitions (0.5 each).
    near(result["duration"].as_f64().unwrap(), 4.0, 0.1);
    let details = video::info(&first).unwrap();
    assert_eq!((details.width, details.height), (320, 180));
    assert!(details.has_audio);
    near(details.duration, 4.0, 0.15);
    // The sound is made the online standard loudness.
    let level = ok_json(&["listen", "loudness", &first]);
    let lufs = level["lufs"].as_f64().unwrap();
    assert!((lufs + 14.0).abs() < 1.5, "lufs {lufs}");
    assert!(result["check"].get("passed").is_some());

    // Render reuses unchanged scenes and drafts are smaller.
    assert_eq!(ok_json(&["movie", "render", &movie, &at(&dir, "movie2.mp4")])["cached"], 3);
    // Change one scene: only that scene renders again.
    let mut changed = basic();
    changed["scenes"][0]["color"] = json!("blue");
    write(&dir, "basic.json", &changed);
    let again = ok_json(&["movie", "render", &movie, &at(&dir, "movie3.mp4")]);
    assert_eq!((again["rendered"].as_u64(), again["cached"].as_u64()), (Some(1), Some(2)));
    let draft = ok_json(&["movie", "render", &movie, &at(&dir, "draft.mp4"), "--draft"]);
    assert_eq!(draft["size"], "106x60");
}

#[test]
fn render_reuses_unchanged_scenes_and_drafts_are_smaller_with_color_and_video_scenes() {
    // The same as above without the picture scene (not in the TypeScript tests): runs before the picture area is ported.
    let dir = folder("movie-reuse", &["in.mp4", "sound.mp3"]);
    let mut film = basic();
    film["scenes"][1] = json!({ "color": "#336699", "duration": 1.5, "transition": "fade" });
    let movie = write(&dir, "reuse.json", &film);
    let first = ok_json(&["movie", "render", &movie, &at(&dir, "reuse.mp4")]);
    assert_eq!((first["rendered"].as_u64(), first["cached"].as_u64()), (Some(3), Some(0)));
    near(first["duration"].as_f64().unwrap(), 4.0, 0.1);
    let level = ok_json(&["listen", "loudness", &at(&dir, "reuse.mp4")]);
    assert!((level["lufs"].as_f64().unwrap() + 14.0).abs() < 1.5, "{level}");
    assert_eq!(ok_json(&["movie", "render", &movie, &at(&dir, "reuse2.mp4")])["cached"], 3);
    // Change one scene, and a transition (transitions never re-render scenes).
    film["scenes"][0]["color"] = json!("blue");
    film["scenes"][1]["transition"] = json!("dissolve");
    write(&dir, "reuse.json", &film);
    let again = ok_json(&["movie", "render", &movie, &at(&dir, "reuse3.mp4")]);
    assert_eq!((again["rendered"].as_u64(), again["cached"].as_u64()), (Some(1), Some(2)));
    let draft = ok_json(&["movie", "render", &movie, &at(&dir, "reuse-draft.mp4"), "--draft"]);
    assert_eq!(draft["size"], "106x60");
    assert_eq!((video::info(&at(&dir, "reuse-draft.mp4")).unwrap().width, draft["draft"].as_bool()), (106, Some(true)));
}

#[test]
fn render_sheet_and_held_still_designed_scenes_are_expected_not_problems() {
    // A title and a plain color card hold still on purpose; check would call that frozen in any other video.
    let dir = folder("movie-still", &[]);
    let movie = write(&dir, "still.json", &json!({ "size": "320x180", "scenes": [{ "title": "Held", "duration": 4 }, { "color": "#224466", "duration": 3, "transition": "fade" }] }));
    let sheet = at(&dir, "still-sheet.png");
    let result = ok_json(&["movie", "render", &movie, &at(&dir, "still.mp4"), "--sheet", &sheet]);
    assert_eq!(result["check"]["passed"], true, "{}", result["check"]);
    let expected = result["check"]["expected"].as_array().cloned().unwrap_or_default();
    assert!(expected.iter().any(|e| e.as_str().unwrap().contains("frozen")), "{}", result["check"]);
    assert!(Path::new(&sheet).exists());
}

#[test]
fn beat_sync_moves_cuts_onto_the_beat() {
    // The click track beats every 0.5s, so cuts at 1.3s and 2.6s move to about 1.5s and 2.5s.
    let dir = folder("movie-beats", &["click120.wav"]);
    let movie = write(
        &dir,
        "beats.json",
        &json!({
            "size": "160x90",
            "beatSync": "click120.wav",
            "scenes": [{ "color": "red", "duration": 1.3 }, { "color": "blue", "duration": 1.3 }, { "color": "lime", "duration": 1 }],
        }),
    );
    let video_file = at(&dir, "beats.mp4");
    ok(&["movie", "render", &movie, &video_file]);
    let cuts = ok_json(&["look", "scenes", &video_file])["cuts"].as_array().cloned().unwrap();
    assert_eq!(cuts.len(), 2);
    for cut in cuts {
        let cut = cut.as_f64().unwrap();
        let off_beat = (cut - (cut * 2.0).round() / 2.0).abs();
        assert!(off_beat < 0.08, "cut at {cut} is not on a beat");
    }
}

#[test]
fn exact_length_with_odd_transitions_scene_speed_film_layers_and_a_sound_change_reuses_the_picture() {
    let dir = folder("movie-exact", &["in.mp4", "sound.mp3"]);
    paint(&at(&dir, "white.png"), 40, 40, |_, _| WHITE);
    let mut film = json!({
        "size": "160x90",
        "scenes": [
            { "color": "#ff0000", "duration": 1.37 },
            { "video": "in.mp4", "from": 0, "to": 2, "speed": 2, "transition": { "type": "fade", "duration": 0.33 } }, // 1 second
            { "color": "#0000ff", "duration": 1.1, "transition": { "type": "wipeleft", "duration": 0.27 } },
        ],
        "layers": [{ "image": "white.png", "width": 0.2 }], // over the whole film, across the cuts
        "audio": [{ "file": "sound.mp3", "volume": 0.5 }],
    });
    let movie = write(&dir, "exact.json", &film);
    let video_file = at(&dir, "exact.mp4");
    let first = ok_json(&["movie", "render", &movie, &video_file]);
    let duration = first["duration"].as_f64().unwrap();
    near(duration, 1.37 + 1.0 + 1.1 - 0.33 - 0.27, 0.05);
    near(video::info(&video_file).unwrap().duration, duration, 0.05);
    assert_eq!(first["picture"], "rendered");
    let still = at(&dir, "exact.png");
    for time in [0.3, 2.7] {
        frame_at(&video_file, time, &still);
        assert!(mean(&still, Some("8x8+76+41")) > 0.9, "no film layer at {time}s");
    }
    // Only the music volume changes: the picture comes from the cache and only the sound is mixed again.
    film["audio"][0]["volume"] = json!(0.2);
    write(&dir, "exact.json", &film);
    let again = ok_json(&["movie", "render", &movie, &at(&dir, "exact2.mp4")]);
    assert!(again["picture"].as_str().unwrap().contains("cached"), "{again}");
    near(again["duration"].as_f64().unwrap(), duration, 0.01);
}

#[test]
fn validate_explains_speed_reframe_and_film_layers() {
    let dir = folder("movie-bad3", &["in.png", "in.mp4"]);
    let bad = write(
        &dir,
        "bad3.json",
        &json!({
            "scenes": [{ "color": "red", "speed": 2 }, { "video": "in.mp4", "speed": 50, "reframe": "spin" }],
            "layers": [{ "image": "in.png", "track": "box-track.json" }],
        }),
    );
    has_all(&errors(&bad), &["speed and reframe are for video scenes", r"speed is between 0\.1", r#"reframe is "follow""#, "track"]);
}

// ---------- v3.0 fixes ----------

// The loudness (mean dB) of one band of a file's sound from `from` to `to` seconds.
fn band_level(path: &str, hz: u32, from: f64, to: f64) -> f64 {
    let filter = format!("atrim={from}:{to},bandpass=f={hz}:width_type=q:w=8,volumedetect");
    let output = std::process::Command::new(joedit::core::shared::FFMPEG.as_str()).args(["-hide_banner", "-i", path, "-af", &filter, "-f", "null", "-"]).output().unwrap();
    let log = String::from_utf8_lossy(&output.stderr);
    regex::Regex::new(r"mean_volume: (-?[\d.]+) dB").unwrap().captures(&log).unwrap_or_else(|| panic!("no level in {path}"))[1].parse().unwrap()
}

// How many video frames a file holds (decoded, not guessed from its length).
fn frames_in(path: &str) -> usize {
    let output = std::process::Command::new(joedit::core::shared::FFMPEG.as_str())
        .args(["-loglevel", "error", "-i", path, "-map", "0:v", "-vf", "scale=8:8", "-pix_fmt", "gray", "-f", "rawvideo", "-"])
        .output()
        .unwrap();
    output.stdout.len() / 64
}

#[test]
fn validate_catches_sound_timing_sizes_colors_and_layouts() {
    let dir = folder("movie-bad4", &["sound.mp3"]);
    let bad = write(
        &dir,
        "bad4.json",
        &json!({
            "size": "1921x1081",
            "scenes": [
                { "color": "notacolor", "duration": 1, "volume": -1 },
                { "title": "Hi", "layout": { "align": "diagonal", "size": -5 }, "text": [{ "text": "x", "layout": { "animation": "spin" } }] },
                { "color": "red", "layout": { "align": "left" }, "speech": "yes" },
            ],
            "audio": [{ "file": "sound.mp3", "at": -3, "pan": 4, "from": 2, "to": 1 }],
            "sfx": [{ "type": "whoosh", "at": -1 }],
            "captions": { "style": "pop", "glow": true, "animation": "wobble", "margin": 0.9 },
            "voiceover": { "text": "hello", "at": -1 },
        }),
    );
    has_all(
        &errors(&bad),
        &[
            "even numbers",
            r#"unknown color "notacolor""#,
            r#"scene 1: "volume""#,
            r#"align "diagonal""#,
            r#""size" is the text size"#,
            r#"animation "spin""#,
            "layout is for title scenes",
            "speech is true",
            r#"audio 1: "at" is seconds from the start of the film, 0 or more \(to start partway into the file, use "from"\)"#,
            r#"audio 1: "pan""#,
            r#"audio 1: "to" must be after "from""#,
            r#"sfx 1: "at""#,
            r#"captions: unknown key "glow""#,
            r#"animation "wobble""#,
            r#"captions: "margin""#,
            r#"voiceover: "at""#,
        ],
    );
}

#[test]
fn loud_music_passes_the_movies_own_peak_check() {
    // A square wave at full scale: its peaks between samples go over 0 dB unless the mix is limited for AAC.
    let dir = folder("movie-peaks", &[]);
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "aevalsrc='0.99*sgn(sin(2*PI*220*t))':s=48000:d=5", &at(&dir, "loud.wav")]);
    let movie = write(&dir, "peaks.json", &json!({ "size": "160x90", "scenes": [{ "color": "#203040", "duration": 4 }], "music": { "file": "loud.wav", "volume": 1, "fadeOut": 0 } }));
    let video_file = at(&dir, "peaks.mp4");
    let result = ok_json(&["movie", "render", &movie, &video_file]);
    let level = ok_json(&["listen", "loudness", &video_file]);
    assert!(level["peak"].as_f64().unwrap() <= -1.0, "{level}");
    assert_eq!(result["check"]["passed"], true, "{}", result["check"]);
}

#[test]
fn a_canvas_scene_renders_again_when_a_module_it_imports_changes() {
    let dir = folder("movie-imports", &[]);
    fs::write(at(&dir, "helper.mjs"), "export const COLOR = \"#ff0000\";\n").unwrap();
    let draw = "import { COLOR } from \"./helper.mjs\";\nexport default function draw(ctx, t, info) { ctx.fillStyle = COLOR; ctx.fillRect(0, 0, info.width, info.height); }\n";
    fs::write(at(&dir, "draw.mjs"), draw).unwrap();
    let movie = write(&dir, "imports.json", &json!({ "size": "160x90", "scenes": [{ "canvas": "draw.mjs", "duration": 1 }] }));
    let video_file = at(&dir, "imports.mp4");
    let still = at(&dir, "imports.png");
    assert_eq!(ok_json(&["movie", "render", &movie, &video_file])["rendered"], 1);
    frame_at(&video_file, 0.5, &still);
    assert!(rgb(&still, 80, 45)[0] > 200.0);
    fs::write(at(&dir, "helper.mjs"), "export const COLOR = \"#0000ff\";\n").unwrap();
    let again = ok_json(&["movie", "render", &movie, &video_file]);
    assert_eq!(again["rendered"], 1, "a changed import must render the scene again: {again}");
    frame_at(&video_file, 0.5, &still);
    let c = rgb(&still, 80, 45);
    assert!(c[2] > 200.0 && c[0] < 60.0, "still the old color: {c:?}");
}

#[test]
fn music_ducks_under_speech_but_not_under_b_roll_sound() {
    // The music is a 440 Hz tone; the scene's own sound is noise around 3 kHz. Steady noise (wind, traffic) is not
    // speech, so the music stays up; noise that comes in short bursts like syllables is, and so is "speech": true.
    let dir = folder("movie-duck", &[]);
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=440:duration=8", &at(&dir, "music.wav")]);
    for (name, gate) in [("steady", "1"), ("bursts", "lt(mod(t,0.25),0.1)")] {
        let noise = format!("aevalsrc='0.8*(2*random(0)-1)*{gate}':s=48000:d=6");
        let output = at(&dir, &format!("{name}.mp4"));
        run_ffmpeg(&[
            "-loglevel", "error", "-y", "-f", "lavfi", "-i", "color=c=gray:s=160x90:r=30:d=6", "-f", "lavfi", "-i", &noise,
            "-af", "bandpass=f=3000:width_type=q:w=1", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", "-shortest", &output,
        ]);
    }
    // How far the music sits over the scene's sound, in dB, from 1 to 5 seconds.
    let music_over_scene = |scene: Value, name: &str| {
        let film = json!({ "size": "160x90", "scenes": [scene], "music": { "file": "music.wav", "volume": 0.5, "fadeOut": 0 } });
        let movie = write(&dir, &format!("{name}.json"), &film);
        let video_file = at(&dir, &format!("{name}-out.mp4"));
        ok(&["movie", "render", &movie, &video_file]);
        band_level(&video_file, 440, 1.0, 5.0) - band_level(&video_file, 3000, 1.0, 5.0)
    };
    let b_roll = music_over_scene(json!({ "video": "steady.mp4" }), "broll");
    let told = music_over_scene(json!({ "video": "steady.mp4", "speech": true }), "told");
    let bursts = music_over_scene(json!({ "video": "bursts.mp4" }), "bursts");
    let bursts_off = music_over_scene(json!({ "video": "bursts.mp4", "speech": false }), "bursts-off");
    assert!(b_roll - told > 6.0, "B-roll sound ducked the music: {b_roll} dB vs {told} dB when it is speech");
    assert!(bursts_off - bursts > 6.0, "speech-like sound did not duck the music: {bursts} dB vs {bursts_off} dB");
}

#[test]
fn designed_silence_is_expected_and_the_film_look_leaves_graphics_alone() {
    let dir = folder("movie-look", &["in.png", "in.mp4"]);
    let film = json!({
        "size": "320x180",
        "look": "noir",
        "scenes": [{ "color": "#ff0000", "duration": 3 }, { "image": "in.png", "motion": "none", "duration": 1 }, { "video": "in.mp4" }],
    });
    let movie = write(&dir, "look.json", &film);
    let video_file = at(&dir, "look.mp4");
    let result = ok_json(&["movie", "render", &movie, &video_file]);
    // The color card and the picture are silent by design: listed as expected, not as a problem.
    let check = &result["check"];
    assert!(!check["problems"].as_array().unwrap().iter().any(|p| p["problem"].as_str().unwrap().contains("silence")), "{check}");
    assert!(check["expected"].as_array().unwrap().iter().any(|e| e.as_str().unwrap().contains("silence")), "{check}");
    // noir is black and white: the picture scene loses its red, the color card (a graphic) keeps it.
    let still = at(&dir, "look.png");
    frame_at(&video_file, 1.0, &still);
    let card = rgb(&still, 160, 90);
    assert!(card[0] > 200.0 && card[1] < 60.0, "the color card was graded: {card:?}");
    frame_at(&video_file, 3.5, &still);
    let picture = rgb(&still, 40, 150);
    assert!((picture[0] - picture[1]).abs() < 25.0, "the picture scene did not take the look: {picture:?}");
}

#[test]
fn caption_words_never_linger_and_picture_scenes_have_every_frame() {
    let dir = folder("movie-captions", &["in.png"]);
    // A transcript word that "lasts" 9 seconds (a transcriber can do that over music) is shown for at most 1.5 s.
    fs::write(at(&dir, "words.json"), json!({ "words": [{ "word": "HELLO", "start": 0.2, "end": 9 }] }).to_string()).unwrap();
    let film = json!({
        "size": "320x180",
        "scenes": [{ "color": "black", "duration": 4 }, { "image": "in.png", "motion": "zoom-in", "duration": 2 }],
        "captions": { "transcript": "words.json", "style": "bold", "size": 40, "background": "none" },
    });
    let movie = write(&dir, "captions.json", &film);
    let video_file = at(&dir, "captions.mp4");
    ok_json(&["movie", "render", &movie, &video_file]);
    let still = at(&dir, "captions.png");
    frame_at(&video_file, 0.8, &still);
    let shown = mean(&still, None);
    frame_at(&video_file, 3.0, &still);
    let later = mean(&still, None);
    assert!(shown > later + 0.01, "the word is still on screen after 1.5 s ({shown} then {later})");
    // 4 + 2 seconds at 30 fps: every frame is there (a picture scene used to lose its last frame).
    assert_eq!(frames_in(&video_file), 180);
}

#[test]
fn hdr_footage_is_tone_mapped_to_the_movies_colors() {
    // A clip of the color #b04030 stored as HDR (PQ, BT.2020, 10-bit), like phone and camera footage: SDR white at
    // HDR reference white (203 nits, BT.2408), as cameras record it and as joEdit's HDR_TO_SDR reads it.
    let dir = folder("movie-hdr", &[]);
    let to_pq = "zscale=tin=bt709:min=bt709:pin=bt709:rin=tv:t=smpte2084:m=bt2020nc:p=bt2020:r=tv:npl=203,format=yuv420p10le";
    run_ffmpeg(&[
        "-loglevel", "error", "-y", "-f", "lavfi", "-i", "color=c=0xb04030:s=320x180:r=30:d=1", "-vf", to_pq, "-c:v", "libx265",
        "-x265-params", "log-level=error", "-color_trc", "smpte2084", "-color_primaries", "bt2020", "-colorspace", "bt2020nc", &at(&dir, "hdr.mp4"),
    ]);
    let movie = write(&dir, "hdr.json", &json!({ "size": "320x180", "scenes": [{ "video": "hdr.mp4" }] }));
    let video_file = at(&dir, "hdr-out.mp4");
    ok(&["movie", "render", &movie, &video_file]);
    let still = at(&dir, "hdr.png");
    frame_at(&video_file, 0.5, &still);
    let c = rgb(&still, 160, 90);
    for (got, want) in c.iter().zip([176.0, 64.0, 48.0]) {
        assert!((got - want).abs() < 25.0, "HDR colors not mapped: {c:?} (want about 176, 64, 48)");
    }
}

#[test]
fn title_scenes_and_text_take_layout_options() {
    let dir = folder("movie-layout", &["in.png"]);
    let film = json!({
        "size": "320x180",
        "scenes": [
            { "title": "Left and top", "duration": 1.5, "layout": { "align": "left", "position": "top", "animation": "fade", "size": 30 } },
            { "image": "in.png", "duration": 1.5, "text": [{ "text": "Name", "duration": 1, "layout": { "animation": "fade", "accent": "#00ff00" } }] },
        ],
    });
    let movie = write(&dir, "layout.json", &film);
    let result = ok_json(&["movie", "render", &movie, &at(&dir, "layout.mp4")]);
    near(result["duration"].as_f64().unwrap(), 3.0, 0.05);
}

// ---------- v3.0 final fixes ----------

#[test]
fn a_canvas_that_reads_only_info_level_hears_the_music() {
    // The music is loud for a second, then silent; the module draws white while info.level is up.
    let dir = folder("movie-level", &[]);
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "aevalsrc='0.8*sin(2*PI*220*t)*lt(t,1)':s=48000:d=2", &at(&dir, "pulse.wav")]);
    let draw = "export default function draw(ctx, t, info) { ctx.fillStyle = info.level > 0.3 ? \"#ffffff\" : \"#000000\"; ctx.fillRect(0, 0, info.width, info.height); }\n";
    fs::write(at(&dir, "meter.mjs"), draw).unwrap();
    let film = json!({ "size": "160x90", "scenes": [{ "canvas": "meter.mjs", "duration": 2 }], "music": { "file": "pulse.wav", "fadeOut": 0 } });
    let movie = write(&dir, "level.json", &film);
    let video_file = at(&dir, "level.mp4");
    ok(&["movie", "render", &movie, &video_file]);
    let still = at(&dir, "level.png");
    frame_at(&video_file, 0.5, &still);
    assert!(rgb(&still, 80, 45)[0] > 200.0, "info.level was 0 while the music played");
    frame_at(&video_file, 1.6, &still);
    assert!(rgb(&still, 80, 45)[0] < 60.0, "info.level stayed up in the silence");
}

#[test]
fn film_effects_go_on_footage_and_leave_brand_colors_alone() {
    let dir = folder("movie-effects", &[]);
    paint(&at(&dir, "gray.png"), 320, 180, |_, _| [150, 150, 150, 255]);
    let film = json!({
        "size": "320x180",
        "effects": { "vignette": 0.8 },
        "scenes": [{ "color": "#081B27", "duration": 1.5 }, { "image": "gray.png", "motion": "none", "duration": 1.5 }],
    });
    let movie = write(&dir, "effects.json", &film);
    let video_file = at(&dir, "effects.mp4");
    ok(&["movie", "render", &movie, &video_file]);
    let still = at(&dir, "effects.png");
    // The brand-colored card keeps its color into the corners.
    frame_at(&video_file, 0.5, &still);
    for (x, y) in [(160, 90), (4, 4), (315, 175)] {
        let c = rgb(&still, x, y);
        assert!((c[0] - 8.0).abs() < 4.0 && (c[1] - 27.0).abs() < 4.0 && (c[2] - 39.0).abs() < 4.0, "the card at {x},{y} is {c:?}, not #081B27");
    }
    // The picture (footage) gets the vignette: darker corners than middle.
    frame_at(&video_file, 2.5, &still);
    let (middle, corner) = (rgb(&still, 160, 90)[0], rgb(&still, 4, 4)[0]);
    assert!(middle - corner > 30.0, "no vignette on the picture: middle {middle}, corner {corner}");
}

#[test]
fn captions_move_to_the_top_while_a_lower_third_is_on_screen() {
    let dir = folder("movie-caption-place", &[]);
    let words = json!({ "words": [
        { "word": "Hello", "start": 0.5, "end": 0.9 }, { "word": "there.", "start": 1.0, "end": 1.6 },
        { "word": "Later", "start": 3.5, "end": 3.9 }, { "word": "words.", "start": 4.0, "end": 4.6 },
    ] });
    fs::write(at(&dir, "words.json"), words.to_string()).unwrap();
    let film = json!({
        "size": "320x180",
        "scenes": [
            { "color": "black", "duration": 3, "text": [{ "text": "Jane Doe", "subtitle": "Engineer", "at": 0, "duration": 2.5 }] },
            { "color": "black", "duration": 2.5 },
        ],
        "captions": { "transcript": "words.json", "style": "minimal" },
    });
    let movie = write(&dir, "place.json", &film);
    let video_file = at(&dir, "place.mp4");
    ok(&["movie", "render", &movie, &video_file]);
    let still = at(&dir, "place.png");
    let (top, bottom) = (Some("320x50+0+0"), Some("320x40+0+140"));
    // With the name tag up, the caption is at the top and the bottom stays clear for it.
    frame_at(&video_file, 1.2, &still);
    let (top_with_tag, bottom_with_tag) = (mean(&still, top), mean(&still, bottom));
    // Without it, the caption is at the bottom as usual.
    frame_at(&video_file, 4.2, &still);
    let (top_later, bottom_later) = (mean(&still, top), mean(&still, bottom));
    assert!(top_with_tag > top_later + 0.01, "no caption at the top over the name tag: {top_with_tag} vs {top_later}");
    assert!(bottom_later > bottom_with_tag + 0.01, "the later caption is not at the bottom: {bottom_later} vs {bottom_with_tag}");
}

#[test]
fn a_long_music_track_that_runs_past_the_end_says_to_fade_it() {
    let dir = folder("movie-long-music", &[]);
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=330:duration=12", &at(&dir, "bed.wav")]);
    let movie = write(&dir, "long.json", &json!({ "size": "160x90", "scenes": [{ "color": "navy", "duration": 2 }], "audio": [{ "file": "bed.wav" }] }));
    let result = ok_json(&["movie", "render", &movie, &at(&dir, "long.mp4")]);
    let warnings = result["warnings"].to_string();
    assert!(warnings.contains("fadeOut") && warnings.contains(r#"\"to\": 2"#), "{warnings}");
}

#[test]
fn reframe_follow_in_a_movie_needs_only_the_objects_model() {
    // A joEdit home with nothing installed: the error names the objects model (as video reframe --follow does).
    let dir = folder("movie-follow-needs", &["in.mp4"]);
    let home = fake_home("follow-home");
    let movie = write(&dir, "follow.json", &json!({ "size": "180x320", "scenes": [{ "video": "in.mp4", "reframe": "follow" }] }));
    let run = cli_in(&home, Path::new(&dir), &["movie", "validate", &movie], &[]);
    assert!(run.stdout.contains("install objects") && !run.stdout.contains("cutout"), "{}{}", run.stdout, run.stderr);
}

#[test]
fn the_lyric_template_has_big_captions_and_light_grain() {
    let dir = folder("movie-lyric-template", &[]);
    let path = at(&dir, "lyric.json");
    ok(&["movie", "template", "lyric", &path]);
    let movie: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert!(movie["captions"]["size"].as_f64().unwrap() >= 100.0, "{}", movie["captions"]);
    assert!(movie["effects"]["grain"].as_f64().unwrap() <= 0.1, "{}", movie["effects"]);
}

// ---------- A host's timeline: crop, exact audio clips, the mix as given, output options ----------

// The mean level (dB) of a file's sound from `from` to `to` seconds.
fn level(path: &str, from: f64, to: f64) -> f64 {
    let filter = format!("atrim={from}:{to},volumedetect");
    let output = std::process::Command::new(joedit::core::shared::FFMPEG.as_str()).args(["-hide_banner", "-i", path, "-af", &filter, "-f", "null", "-"]).output().unwrap();
    let log = String::from_utf8_lossy(&output.stderr);
    regex::Regex::new(r"mean_volume: (-?[\d.]+) dB").unwrap().captures(&log).unwrap_or_else(|| panic!("no level in {path}"))[1].parse().unwrap()
}

#[test]
fn a_layer_crop_hides_the_sides_of_its_source_in_place() {
    let dir = folder("movie-crop", &[]);
    paint(&at(&dir, "white.png"), 160, 90, |_, _| WHITE);
    let crop = json!({ "left": 0.5, "top": 0.5 });
    let film = json!({ "size": "160x90", "scenes": [{ "color": "#000000", "duration": 1 }], "layers": [{ "image": "white.png", "width": 1, "crop": crop }] });
    let video_file = at(&dir, "crop.mp4");
    ok_json(&["movie", "render", &write(&dir, "crop.json", &film), &video_file]);
    let still = at(&dir, "crop.png");
    frame_at(&video_file, 0.5, &still);
    // The layer fills the frame, but only its bottom-right quarter shows.
    assert!(rgb(&still, 120, 70)[0] > 240.0, "the kept part is missing");
    for (x, y) in [(40, 20), (40, 70), (120, 20)] {
        assert!(rgb(&still, x, y)[0] < 15.0, "the cropped part shows at {x},{y}");
    }
    let bad = json!({ "scenes": [{ "color": "red" }], "layers": [{ "image": "white.png", "crop": { "left": 0.6, "right": 0.6 } }, { "image": "white.png", "crop": { "side": 1 } }] });
    let all = errors(&write(&dir, "bad.json", &bad));
    has_all(&all, &["layer 1: crop is the part hidden", "layer 2: crop"]);
}

#[test]
fn audio_tracks_play_for_a_duration_and_take_the_sound_of_video_files() {
    let dir = folder("movie-clip-sound", &["in.mp4", "silent.mp4"]);
    // As a host exports a clip: its sound from 0.5 s in the file, at 1 s in the film, for 1 s. A video without sound adds nothing.
    let film = json!({
        "size": "160x90",
        "scenes": [{ "color": "#000000", "duration": 3 }],
        "audio": [{ "file": "in.mp4", "from": 0.5, "at": 1, "duration": 1 }, { "file": "silent.mp4" }],
    });
    let video_file = at(&dir, "clip.mp4");
    let result = ok_json(&["movie", "render", &write(&dir, "clip.json", &film), &video_file]);
    assert!(result["warnings"].to_string().contains("silent.mp4 has no sound"), "{result}");
    assert!(level(&video_file, 1.2, 1.8) > -40.0, "the clip's sound is missing");
    for (from, to) in [(0.1, 0.9), (2.2, 2.9)] {
        assert!(level(&video_file, from, to) < -60.0, "sound outside the clip at {from}-{to}s");
    }
    let bad = json!({ "scenes": [{ "color": "red" }], "audio": [{ "file": "in.mp4", "duration": -1 }, { "file": "in.mp4", "to": 2, "duration": 1 }] });
    has_all(&errors(&write(&dir, "bad.json", &bad)), &[r#"audio 1: "duration""#, r#"audio 2: give "to".*or "duration""#]);
}

#[test]
fn master_none_keeps_the_mix_as_given() {
    let dir = folder("movie-master", &[]);
    // A stereo tone at 220 Hz, and a 3 kHz "voice" from 1 s to 3 s.
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=220:duration=4", "-ac", "2", &at(&dir, "tone.wav")]);
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=3000:duration=2", "-ac", "2", &at(&dir, "voice.wav")]);
    let render = |name: &str, master: Option<&str>, duck: Option<bool>| {
        let mut film = json!({
            "size": "160x90",
            "scenes": [{ "color": "#000000", "duration": 4 }],
            "music": { "file": "tone.wav", "volume": 1, "fadeOut": 0 },
            "audio": [{ "file": "voice.wav", "at": 1, "volume": 0.5 }],
        });
        if let Some(master) = master {
            film["master"] = json!(master);
        }
        if let Some(duck) = duck {
            film["music"]["duck"] = json!(duck);
        }
        let output = at(&dir, &format!("{name}.mp4"));
        let result = ok_json(&["movie", "render", &write(&dir, &format!("{name}.json"), &film), &output]);
        (result, output)
    };
    let source = level(&at(&dir, "tone.wav"), 0.2, 0.8);
    let (result, kept) = render("kept", Some("none"), None);
    // Not made louder (-14 LUFS), and the music does not duck under the voice unless it asks to.
    near(level(&kept, 0.2, 0.8), source, 0.6);
    near(band_level(&kept, 220, 1.5, 2.5), band_level(&kept, 220, 0.2, 0.8), 1.0);
    assert!(result["check"]["expected"].to_string().contains("as given"), "{result}");
    let (_, normalised) = render("normalised", None, None);
    assert!(level(&normalised, 0.2, 0.8) - source > 3.0, "the default master did not set the loudness");
    let (_, ducked) = render("ducked", Some("none"), Some(true));
    assert!(band_level(&ducked, 220, 0.2, 0.8) - band_level(&ducked, 220, 1.5, 2.5) > 6.0, "a track that asks to duck did not");
    has_all(&errors(&write(&dir, "bad.json", &json!({ "scenes": [{ "color": "red" }], "master": "loud" }))), &[r#"master: "none""#]);
}

#[test]
fn a_mono_sound_mixes_as_loud_as_its_stereo_copy() {
    // A browser plays mono at full level in both speakers (FFmpeg's own -ac 2 is 3 dB quieter): so does a movie,
    // as an audio clip and as a video scene's own sound.
    let dir = folder("movie-mono", &[]);
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=440:duration=2", "-ac", "1", &at(&dir, "mono.wav")]);
    run_ffmpeg(&["-loglevel", "error", "-y", "-i", &at(&dir, "mono.wav"), "-af", "pan=stereo|c0=c0|c1=c0", &at(&dir, "stereo.wav")]);
    let source = level(&at(&dir, "stereo.wav"), 0.2, 1.8);
    for kind in ["mono", "stereo"] {
        let sound = at(&dir, &format!("{kind}.wav"));
        let video = at(&dir, &format!("{kind}.mov"));
        run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "color=black:s=160x90:d=2", "-i", &sound, "-c:v", "libx264", "-c:a", "pcm_s16le", "-shortest", &video]);
        let clip = json!({ "size": "160x90", "master": "none", "scenes": [{ "color": "#000000", "duration": 2 }], "audio": [{ "file": format!("{kind}.wav") }] });
        let scene = json!({ "size": "160x90", "master": "none", "scenes": [{ "video": format!("{kind}.mov") }] });
        for (name, film) in [("clip", clip), ("scene", scene)] {
            let output = at(&dir, &format!("{kind}-{name}.wav"));
            ok_json(&["movie", "render", &write(&dir, &format!("{kind}-{name}.json"), &film), &output]);
            near(level(&output, 0.2, 1.8), source, 0.3);
        }
    }
}

#[test]
fn render_options_choose_codec_size_fps_quality_and_sound_only_outputs() {
    let dir = folder("movie-output", &["in.mp4"]);
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "anoisesrc=d=3:a=0.3", "-ac", "2", &at(&dir, "noise.wav")]);
    let movie = write(
        &dir,
        "out.json",
        &json!({ "size": "320x180", "scenes": [{ "color": "#203040", "duration": 1 }, { "video": "in.mp4", "from": 0, "to": 2 }], "audio": [{ "file": "noise.wav" }] }),
    );
    let video_file = at(&dir, "small.mp4");
    let flags = ["--codec", "hevc", "--size", "160x90", "--fps", "15", "--quality", "30"];
    let result = ok_json(&[&["movie", "render", &movie, &video_file][..], &flags].concat());
    assert_eq!(result["size"], "160x90", "{result}");
    let info = video::info(&video_file).unwrap();
    assert_eq!((info.codec.as_str(), info.width, info.height, info.fps), ("hevc", 160, 90, 15.0), "{info:?}");
    near(info.duration, 3.0, 0.1);
    // Sound only: the extension picks the format; the bitrate is kbit/s.
    let bits_per_second = |file: &str| fs::metadata(file).unwrap().len() as f64 * 8.0 / 3.0;
    for (name, kbps) in [("low.m4a", "64"), ("high.m4a", "256"), ("sound.mp3", "128")] {
        let file = at(&dir, name);
        let made = ok_json(&["movie", "render", &movie, &file, "--audio-bitrate", kbps]);
        assert_eq!(made["picture"], "none (sound only)", "{made}");
        assert_eq!(made["made"]["width"], Value::Null, "{made}");
        near(made["made"]["duration"].as_f64().unwrap(), 3.0, 0.1);
        let wanted: f64 = kbps.parse::<f64>().unwrap() * 1000.0;
        assert!((bits_per_second(&file) / wanted - 1.0).abs() < 0.3, "{name}: {} bit/s for {kbps}k", bits_per_second(&file));
    }
    let wav = at(&dir, "sound.wav");
    ok_json(&["movie", "render", &movie, &wav]);
    near(video::info(&wav).unwrap().duration, 3.0, 0.05);
    for (flags, says) in [
        (vec!["--codec", "av1"], "--codec is h264, hevc, hevc10, prores"),
        (vec!["--size", "320x320"], "not the movie's shape"),
        (vec!["--quality", "70"], "--quality is the encoder's CRF"),
    ] {
        let run = cli(&[&["movie", "render", &movie, &at(&dir, "x.mp4")][..], &flags].concat());
        assert!(run.code == 1 && run.stderr.contains(says), "{flags:?}: {}", run.stderr);
    }
    let run = cli(&["movie", "render", &movie, &at(&dir, "x.wav"), "--sheet", &at(&dir, "s.png")]);
    assert!(run.code == 1 && run.stderr.contains("--sheet needs a picture"), "{}", run.stderr);
}

// ---------- 3.2 review fixes ----------

#[test]
fn a_movie_keeps_its_cache_file_names_and_a_typed_movie_passes_validate() {
    let dir = folder("movie-cache-keys", &[]);
    let film = json!({
        "size": "320x180", "fps": 10,
        "effects": { "vignette": 0.3 },
        "layers": [{ "text": "film", "style": { "size": 20 }, "keys": [{ "time": 0, "opacity": 0 }, { "time": 1, "opacity": 1 }] }],
        "scenes": [
            { "color": "navy", "duration": 1, "text": [{ "text": "Hi", "style": "lower-third" }], "layers": [{ "text": "x", "x": 0.2, "style": { "size": 16, "color": "gold" } }] },
            { "title": "End", "subtitle": "bye", "duration": 1, "layout": { "align": "left" }, "transition": { "type": "fade", "duration": 0.3 } },
        ],
    });
    let movie = write(&dir, "keys.json", &film);
    // The names joEdit 4.0 (CACHE_VERSION 11) gives this movie's cached parts and picture (a final and a draft).
    ok_json(&["movie", "render", &movie, &at(&dir, "keys.mp4")]);
    ok_json(&["movie", "render", &movie, &at(&dir, "draft.mp4"), "--draft"]);
    for name in ["part-e72dc6fe48236163.mp4", "part-4680fbda5b016544.mp4", "picture-9f1f4f0e18d16337.mp4", "part-4af826e0debd878b.mp4", "part-79f577532c9795b3.mp4", "picture-49da23c1cbfc6432.mp4"] {
        assert!(Path::new(&at(&dir, &format!(".joedit-cache/{name}"))).exists(), "no {name}: the cache keys changed since CACHE_VERSION 11");
    }
    // A movie written from the Rust types reads back as valid (fields not given are left out, not null).
    use joedit::areas::movie::{Movie, Scene, validate};
    let typed = Movie { scenes: vec![Scene { color: Some("red".into()), ..Scene::default() }], ..Movie::default() };
    let result = validate(&serde_json::to_value(&typed).unwrap(), &dir);
    assert!(result.valid, "{:?}", result.errors);
}

#[test]
fn a_resized_render_lays_text_out_again_and_never_reuses_other_sizes() {
    let dir = folder("movie-resized", &[]);
    // The same film twice: made at 320x180 and rendered at 160x90, or made at 160x90 with half the sizes.
    let film = |size: &str, unit: f64| {
        json!({
            "size": size,
            "scenes": [{ "title": "Big", "duration": 1, "layout": { "size": 60.0 * unit, "animation": "none" },
                         "layers": [{ "text": "x", "y": 0.85, "style": { "size": 40.0 * unit, "shadow": 20.0 * unit } }] }],
        })
    };
    let resized = at(&dir, "resized.mp4");
    ok_json(&["movie", "render", &write(&dir, "big.json", &film("320x180", 1.0)), &resized, "--size", "160x90"]);
    // The film at 160x90 has the same scene as the resized one would have with the big sizes: it must not be reused.
    let mut small = film("160x90", 1.0);
    let native = at(&dir, "native.mp4");
    assert_eq!(ok_json(&["movie", "render", &write(&dir, "small.json", &small), &at(&dir, "other.mp4")])["cached"], 0);
    small = film("160x90", 0.5);
    ok_json(&["movie", "render", &write(&dir, "small.json", &small), &native]);
    let (a, b) = (at(&dir, "resized.png"), at(&dir, "native.png"));
    frame_at(&resized, 0.9, &a);
    frame_at(&native, 0.9, &b);
    let diff = region_diff(&a, &b, "160x90+0+0");
    assert!(diff < 0.05, "the resized title and text are not laid out at the new size ({diff})");
}

#[test]
fn sound_only_output_keeps_the_movies_timing_and_needs_no_gpu() {
    let dir = folder("movie-sound-only", &["sound.mp3"]);
    let film = json!({
        "size": "320x180", "fps": 25, "fx": "vignette",
        "scenes": [{ "color": "#000000", "duration": 1.04 }, { "color": "#ffffff", "duration": 1, "transition": { "type": "cube", "duration": 0.4 } }],
        "audio": [{ "file": "sound.mp3" }],
    });
    let movie = write(&dir, "heard.json", &film);
    let wav = at(&dir, "heard.wav");
    // Picture options do not apply: the length stays 1.04 + 1 - 0.4 at the movie's 25 fps, and any size is fine.
    let result = ok_json(&["movie", "render", &movie, &wav, "--fps", "10", "--size", "100x100"]);
    near(result["duration"].as_f64().unwrap(), 1.64, 0.001);
    near(video::info(&wav).unwrap().duration, 1.64, 0.01);
    // MP3 goes up to 320 kbit/s.
    let run = cli(&["movie", "render", &movie, &at(&dir, "x.mp3"), "--audio-bitrate", "512"]);
    assert!(run.code == 1 && run.stderr.contains("32 to 320"), "{}", run.stderr);
}

#[test]
fn hevc_quality_0_is_lossless() {
    let dir = folder("movie-lossless", &[]);
    let movie = write(&dir, "l.json", &json!({ "size": "160x90", "scenes": [{ "color": "#203040", "duration": 0.5 }] }));
    let output = at(&dir, "l.mp4");
    ok_json(&["movie", "render", &movie, &output, "--codec", "hevc", "--quality", "0"]);
    // x265 writes its settings into the file.
    let bytes = String::from_utf8_lossy(&fs::read(&output).unwrap()).into_owned();
    assert!(bytes.contains(" lossless") && !bytes.contains(" no-lossless"), "x265 did not encode losslessly");
}

#[test]
fn validate_reports_bad_transitions_and_too_short_tracks_and_render_reports_unreadable_ones() {
    let dir = folder("movie-review", &["sound.mp3"]);
    let bad = json!({
        "scenes": [{ "color": "red" }, { "color": "blue", "transition": { "type": "bad", "duration": "1" } }],
        "audio": [{ "file": "sound.mp3", "duration": 0.005 }],
    });
    has_all(&errors(&write(&dir, "bad.json", &bad)), &["scene 2: transition is a name", r#"audio 1: "duration".*0\.01"#]);
    // A sound file that cannot be read is an error, not "no sound".
    fs::write(at(&dir, "broken.mp3"), "not a sound").unwrap();
    let film = json!({ "size": "160x90", "scenes": [{ "color": "red", "duration": 0.5 }], "audio": [{ "file": "broken.mp3" }] });
    let run = cli(&["movie", "render", &write(&dir, "broken.json", &film), &at(&dir, "x.mp4")]);
    assert!(run.code == 1 && !run.stdout.contains("has no sound"), "{}{}", run.stdout, run.stderr);
}

#[test]
fn an_empty_crop_hides_nothing_and_the_cache_clean_up_keeps_other_files() {
    let dir = folder("movie-crop-empty", &[]);
    let render = |name: &str, crop: Option<Value>| {
        let mut layer = json!({ "text": "Hi", "style": { "size": 40, "shadow": 30, "box": "#ff0000", "padding": 20 } });
        if let Some(crop) = crop {
            layer["crop"] = crop;
        }
        let output = at(&dir, &format!("{name}.mp4"));
        ok_json(&["movie", "render", &write(&dir, &format!("{name}.json"), &json!({ "size": "160x90", "scenes": [{ "color": "#000000", "duration": 0.5, "layers": [layer] }] })), &output]);
        let still = at(&dir, &format!("{name}.png"));
        frame_at(&output, 0.2, &still);
        still
    };
    fs::create_dir_all(at(&dir, ".joedit-cache")).unwrap();
    let backup = at(&dir, ".joedit-cache/picture-my-backup.mp4");
    fs::write(&backup, "keep me").unwrap();
    let (plain, cropped) = (render("plain", None), render("cropped", Some(json!({}))));
    assert!(region_diff(&plain, &cropped, "160x90+0+0") < 0.01, "crop {{}} cut the text's box or shadow");
    // Four pictures made (the clean-up keeps 3): a file the cache did not name is left alone.
    render("third", Some(json!({ "left": 0.1 })));
    render("fourth", Some(json!({ "left": 0.2 })));
    assert!(Path::new(&backup).exists(), "the clean-up deleted picture-my-backup.mp4");
}

#[test]
fn a_movie_render_job_reports_its_progress() {
    let dir = folder("movie-progress", &[]);
    let movie = write(&dir, "p.json", &json!({ "size": "160x90", "scenes": [{ "color": "red", "duration": 0.5 }, { "color": "blue", "duration": 0.5 }] }));
    let jobs = jobs_folder();
    let run = cli_in(&lib(), Path::new(&dir), &["movie", "render", &movie, &at(&dir, "p.mp4")], &[("JOEDIT_JOB", "none"), ("JOEDIT_JOBS", jobs.to_str().unwrap())]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(run.stderr.contains("movie: 1/2 scenes ready"), "{}", run.stderr);
}

#[test]
fn footage_is_never_shown_past_its_to() {
    let dir = folder("movie-to", &[]);
    // Red for a second, then lime. The scene ends in the red, and is longer than from..to.
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "color=red:s=64x64:r=24:d=1", "-f", "lavfi", "-i", "color=lime:s=64x64:r=24:d=1", "-filter_complex", "concat=n=2", "-pix_fmt", "yuv420p", &at(&dir, "two.mp4")]);
    let movie = write(&dir, "movie.json", &json!({ "size": "64x64", "fps": 24, "scenes": [{ "video": "two.mp4", "from": 0.2, "to": 0.9, "duration": 1.5 }] }));
    ok(&["movie", "render", &movie, &at(&dir, "out.mp4")]);
    near(video::info(&at(&dir, "out.mp4")).unwrap().duration, 1.5, 0.05);
    frame_at(&at(&dir, "out.mp4"), 1.4, &at(&dir, "last.png"));
    let [r, g, ..] = rgba(&at(&dir, "last.png"), Some("1x1+32+32"))[..] else { panic!("no pixel") };
    assert!(r > 200 && g < 60, "the last frame before `to` is held, not {r},{g}");
}

#[test]
fn a_gpu_transition_keeps_the_cuts_after_it_on_their_frames() {
    if !has_gpu() {
        return skip("no GPU");
    }
    let dir = folder("movie-gpu-cut", &[]);
    // 24 fps: green starts at frame 44 + 48 - 6 = 86. The lengths fall between whole milliseconds.
    let movie = json!({ "size": "64x64", "fps": 24, "scenes": [
        { "color": "red", "duration": 44.0 / 24.0 },
        { "color": "blue", "duration": 2, "transition": { "type": "whip-left", "duration": 0.25 } },
        { "color": "lime", "duration": 1 }
    ] });
    fs::write(at(&dir, "movie.json"), movie.to_string()).expect("movie.json");
    ok(&["movie", "render", &at(&dir, "movie.json"), &at(&dir, "out.mp4")]);
    let green = |frame: f64| {
        frame_at(&at(&dir, "out.mp4"), (frame - 0.25) / 24.0, &at(&dir, "frame.png"));
        rgba(&at(&dir, "frame.png"), Some("1x1+32+32"))[1] > 128
    };
    assert!(!green(85.0) && green(86.0));
}

#[test]
fn b_roll_and_ambience_stay_under_a_voice_but_not_in_a_mix_kept_as_given() {
    // A 1000 Hz "voice" in bursts like syllables, over a clip whose own sound is a loud 500 Hz tone.
    let dir = folder("movie-clear-voice", &[]);
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "aevalsrc='0.2*sin(2*PI*1000*t)*lt(mod(t,0.25),0.15)':s=48000:d=3", &at(&dir, "voice.wav")]);
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "aevalsrc='0.6*sin(2*PI*500*t)':s=48000:d=6", &at(&dir, "hum.wav")]);
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "color=c=gray:s=160x90:r=30:d=6", "-i", &at(&dir, "hum.wav"), "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", &at(&dir, "hum.mp4")]);
    // How far the hum goes down while the voice speaks, in dB.
    let dip = |name: &str, scene: Value, more: Vec<Value>, master: Option<&str>| {
        let tracks = [vec![json!({ "file": "voice.wav", "at": 2, "role": "voice" })], more].concat();
        let mut film = json!({ "size": "160x90", "scenes": [scene], "audio": tracks });
        if let Some(master) = master {
            film["master"] = json!(master);
        }
        let output = at(&dir, &format!("{name}.wav"));
        ok(&["movie", "render", &write(&dir, &format!("{name}.json"), &film), &output]);
        band_level(&output, 500, 0.3, 1.3) - band_level(&output, 500, 2.5, 4.5)
    };
    let clip = || json!({ "video": "hum.mp4" });
    let card = || json!({ "color": "#000000", "duration": 6 });
    let hum = |role: &str| vec![json!({ "file": "hum.wav", "role": role })];
    assert!(dip("broll", clip(), vec![], None) > 15.0, "the clip's own sound buries the voice");
    assert!(dip("ambience", card(), hum("ambience"), None) > 15.0, "ambience buries the voice");
    near(dip("effect", card(), hum("effect"), None), 0.0, 1.0);
    near(dip("broll-given", clip(), vec![], Some("none")), 0.0, 1.0);
    near(dip("ambience-given", card(), hum("ambience"), Some("none")), 0.0, 1.0);
}

#[test]
#[cfg(unix)]
fn a_voice_over_takes_a_style_and_an_engine() {
    let dir = folder("movie-voice-style", &[]);
    let film = |voiceover: Value| write(&dir, "film.json", &json!({ "size": "160x90", "scenes": [{ "color": "red", "duration": 3 }], "voiceover": voiceover }));
    for (voiceover, words) in [
        (json!({ "text": "Hi.", "engine": "opera" }), "Unknown engine"),
        (json!({ "text": "Hi.", "style": 5 }), "\"style\" is text"),
        (json!({ "text": "Hi.", "voice": "zz_nobody" }), "Unknown voice"),
        (json!({ "text": "Hi.", "voice": "james", "engine": "kokoro" }), "Unknown voice"),
        (json!({ "text": "Hi.", "voice": "af_heart", "engine": "expressive" }), "not an expressive voice"),
    ] {
        has_all(&errors(&film(voiceover)), &[words]);
    }
    if !has_whisper() {
        return skip("whisper model not installed"); // it finds when each word is said
    }
    let home = fake_home("voice-style-home");
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=300:duration=1", &at(&dir, "take.wav")]);
    fake_audio_engine(&home, "expressive", &at(&dir, "take.wav"), 2, 2);
    for real in [Path::new("libs").join("onnxruntime"), Path::new(".models").join(joedit::core::shared::AI_MODELS["whisper"].repo)] {
        fs::create_dir_all(home.join(&real).parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(lib().join(&real), home.join(&real)).unwrap();
    }
    let movie = film(json!({ "text": "Good evening.", "voice": "james", "style": "warm, unhurried", "engine": "expressive" }));
    // The stand-in voice says a tone, not the words: what the voice could not do is told with the film, also when the
    // voice-over comes from the cache.
    for _ in 0..2 {
        let made = cli_in(&home, &home, &["movie", "render", &movie, &at(&dir, "said.wav")], &[]);
        assert_eq!(made.code, 0, "{}", made.stderr);
        assert!(made.stdout.contains("voiceover: Listening back"), "{}", made.stdout);
        assert!(level(&at(&dir, "said.wav"), 0.2, 0.8) > -30.0);
    }
}

// ---------- 4.0: composed on the graphics chip ----------

// How many frames a video has.
fn frames_of(path: &str) -> u64 {
    let out = std::process::Command::new(joedit::core::shared::FFPROBE.as_str())
        .args(["-v", "error", "-select_streams", "v:0", "-count_packets", "-show_entries", "stream=nb_read_packets", "-of", "csv=p=0", path])
        .output()
        .expect("ffprobe");
    String::from_utf8_lossy(&out.stdout).trim().trim_end_matches(',').parse().expect("a number of frames")
}

#[test]
fn brand_colors_are_exact_in_every_codec_whatever_the_look() {
    let dir = folder("movie-codecs", &[]);
    let brand = [("#7C5CFF", [124.0, 92.0, 255.0]), ("#D8362A", [216.0, 54.0, 42.0]), ("#101213", [16.0, 18.0, 19.0])];
    let scenes: Vec<Value> = brand.iter().map(|(color, _)| json!({ "color": color, "duration": 0.5 })).collect();
    let movie = write(&dir, "brand.json", &json!({ "size": "320x180", "fps": 10, "look": "film-print", "effects": { "grain": 0.4, "vignette": 0.6 }, "scenes": scenes }));
    for (codec, output, format) in [("h264", "a.mp4", "yuv420p"), ("hevc", "b.mp4", "yuv420p"), ("hevc10", "c.mp4", "yuv420p10le"), ("prores", "d.mov", "yuv422p10le")] {
        let film = at(&dir, output);
        ok(&["movie", "render", &movie, &film, "--codec", codec]);
        let probed = joedit::core::shared::probe(&film).unwrap();
        assert_eq!(probed.video().unwrap().pix_fmt.as_deref(), Some(format), "{codec}");
        assert_eq!(frames_of(&film), 15, "{codec}");
        for (n, (color, wanted)) in brand.iter().enumerate() {
            let still = at(&dir, "brand.png");
            frame_at(&film, 0.5 * n as f64 + 0.25, &still);
            let seen = rgb(&still, 5, 5);
            assert!(seen.iter().zip(wanted).all(|(a, b)| (a - b).abs() <= 2.0), "{color} became {seen:?} in {codec}");
        }
    }
    let wrong = cli(&["movie", "render", &movie, &at(&dir, "e.mp4"), "--codec", "prores"]);
    assert!(wrong.code == 1 && wrong.stderr.contains(".mov"), "{}", wrong.stderr);
}

#[test]
fn every_transition_goes_from_one_scene_to_the_next_in_its_own_frames() {
    let dir = folder("movie-transitions", &[]);
    let names: Vec<&str> = joedit::areas::movie::TRANSITIONS.to_vec();
    let mut scenes = vec![json!({ "color": "#ff0000", "duration": 0.6 })];
    for (n, name) in names.iter().enumerate() {
        let color = if n % 2 == 0 { "#0000ff" } else { "#ff0000" };
        scenes.push(json!({ "color": color, "duration": 1, "transition": { "type": name, "duration": 0.4 } }));
    }
    let movie = write(&dir, "all.json", &json!({ "size": "160x90", "fps": 10, "scenes": scenes }));
    let film = at(&dir, "all.mp4");
    ok(&["movie", "render", &movie, &film]);
    // 6 frames, and 10 less 4 for each scene after it: parts are joined without losing or doubling a frame.
    assert_eq!(frames_of(&film), 6 + 6 * names.len() as u64);
    let still = at(&dir, "one.png");
    for (n, name) in names.iter().enumerate() {
        let start = 0.2 + 0.6 * n as f64;
        let (old, new) = if n % 2 == 0 { (0, 2) } else { (2, 0) };
        for (time, shown) in [(start - 0.15, old), (start + 0.35, new)] {
            frame_at(&film, time, &still);
            for (x, y) in [(3, 3), (80, 45), (156, 86)] {
                let c = rgb(&still, x, y);
                assert!(c[shown] > 235.0 && c[2 - shown] < 20.0, "{name}: {c:?} at {x},{y} at {time}s");
            }
        }
        // (A time answers the first frame from there on: this is the third of the four that change. zoomin only zooms in
        // the first two, which one flat colour does not show.)
        frame_at(&film, start + 0.15, &still);
        let pixels = rgba(&still, None);
        let half = pixels.chunks(4).filter(|p| p[old] > 235 && p[2 - old] < 20).count();
        assert!(half < pixels.len() / 4, "{name} has not begun in its third frame");
    }
}

#[test]
fn a_look_is_a_name_a_cube_file_or_settings_and_a_cube_domain_maps_its_inputs() {
    let dir = folder("movie-looks", &[]);
    paint(&at(&dir, "grey.png"), 160, 90, |_, _| [128, 128, 128, 255]);
    // Nothing changes over 0..2: a table that is read with its domain ignored would double the picture instead.
    let table = "LUT_3D_SIZE 2\nDOMAIN_MIN 0.0 0.0 0.0\nDOMAIN_MAX 2.0 2.0 2.0\n0 0 0\n2 0 0\n0 2 0\n2 2 0\n0 0 2\n2 0 2\n0 2 2\n2 2 2\n";
    fs::write(at(&dir, "wide.cube"), table).unwrap();
    fs::write(at(&dir, "half.cube"), table.replace("2 0 0", "1 0 0").replace("2 2 0", "1 2 0").replace("2 0 2", "1 0 2").replace("2 2 2\n", "1 2 2\n")).unwrap();
    let shown = |look: Value| {
        let movie = write(&dir, "look.json", &json!({ "size": "160x90", "fps": 10, "look": look, "scenes": [{ "image": "grey.png", "motion": "none", "duration": 0.5 }] }));
        ok(&["movie", "render", &movie, &at(&dir, "look.mp4")]);
        frame_at(&at(&dir, "look.mp4"), 0.2, &at(&dir, "look.png"));
        rgb(&at(&dir, "look.png"), 80, 45)
    };
    let same = shown(json!("wide.cube"));
    assert!(same.iter().all(|v| (v - 128.0).abs() < 3.0), "a table that changes nothing gave {same:?}");
    let red = shown(json!({ "lut": "half.cube" }));
    assert!((red[0] - 64.0).abs() < 4.0 && (red[1] - 128.0).abs() < 3.0, "half the red gave {red:?}");
    let brighter = shown(json!({ "exposure": 1 }));
    assert!((brighter[0] - 176.0).abs() < 4.0, "twice the light of 128 is 176, not {brighter:?}"); // sRGB
    let warm = shown(json!({ "name": "film-silver", "palette": { "middle": "#ff8000" }, "paletteStrength": 0.5 }));
    assert!(warm[0] > warm[2] + 15.0, "no orange in {warm:?}");
    // Mistakes are named, with what there is.
    let film = |look: Value| write(&dir, "bad.json", &json!({ "look": look, "scenes": [{ "image": "grey.png" }] }));
    has_all(&errors(&film(json!("sepia"))), &["unknown look \"sepia\"", "film-print"]);
    has_all(&errors(&film(json!("none.cube"))), &["file not found: none.cube"]);
    has_all(&errors(&film(json!({ "exposure": 9 }))), &["\"exposure\" is a number from -4 to 4"]);
    has_all(&errors(&film(json!({ "sparkle": 9 }))), &["look is a name, a .cube file, or settings: name, lut"]);
}

#[test]
fn what_moves_fast_is_blurred_as_a_camera_would_and_motion_blur_0_is_sharp() {
    let dir = folder("movie-blur", &[]);
    paint(&at(&dir, "white.png"), 40, 40, |_, _| WHITE);
    // 32 pixels a frame: the shutter is open for half of that.
    let film = |blur: Value| json!({ "size": "320x180", "fps": 10, "motionBlur": blur, "scenes": [{ "color": "black", "duration": 1, "layers": [
        { "image": "white.png", "width": 0.125, "keys": [{ "time": 0, "x": 0 }, { "time": 1, "x": 1 }] }] }] });
    let greys = |blur: f64| {
        let movie = write(&dir, "blur.json", &film(json!(blur)));
        ok(&["movie", "render", &movie, &at(&dir, "blur.mp4")]);
        frame_at(&at(&dir, "blur.mp4"), 0.5, &at(&dir, "blur.png"));
        rgba(&at(&dir, "blur.png"), Some("320x1+0+90")).chunks(4).filter(|p| (40..215).contains(&p[0])).count()
    };
    let (blurred, sharp) = (greys(0.5), greys(0.0));
    assert!(blurred > 16 && sharp < 8, "blurred: {blurred} grey pixels in the row, sharp: {sharp}");
}

#[test]
fn a_clip_that_is_over_holds_its_last_frame_through_the_next_transition() {
    let dir = folder("movie-over", &[]);
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "color=red:s=64x64:r=24:d=0.25", "-pix_fmt", "yuv420p", &at(&dir, "red.mp4")]);
    // The clip is over before the scene before it has faded out.
    let movie = write(&dir, "movie.json", &json!({ "size": "64x64", "fps": 24, "scenes": [
        { "color": "blue", "duration": 1 },
        { "video": "red.mp4", "duration": 3, "transition": { "type": "fade", "duration": 0.5 } },
        { "color": "lime", "duration": 1, "transition": { "type": "fade", "duration": 0.5 } }
    ] }));
    ok(&["movie", "render", &movie, &at(&dir, "out.mp4")]);
    frame_at(&at(&dir, "out.mp4"), 2.9, &at(&dir, "held.png"));
    let held = rgb(&at(&dir, "held.png"), 32, 32);
    assert!(held[0] > 200.0 && held[1] < 60.0, "not the clip's last frame: {held:?}");
}

#[test]
fn a_transition_can_be_the_agents_own_glsl_file_beside_the_movie() {
    let dir = folder("movie-own-cut", &[]);
    let wipe = |edge: &str| fs::write(at(&dir, "wipe.glsl"), format!("vec4 transition(vec2 p) {{ return p.x < {edge} ? getToColor(p) : getFromColor(p); }}")).unwrap();
    wipe("0.5");
    let film = |kind: &str| json!({ "size": "64x64", "fps": 24, "scenes": [{ "color": "blue", "duration": 1 }, { "color": "lime", "duration": 1, "transition": { "type": kind, "duration": 0.5 } }] });
    let movie = write(&dir, "movie.json", &film("wipe.glsl"));
    let middle = || {
        ok(&["movie", "render", &movie, &at(&dir, "out.mp4")]);
        frame_at(&at(&dir, "out.mp4"), 0.75, &at(&dir, "middle.png"));
        [16, 48].map(|x| rgb(&at(&dir, "middle.png"), x, 32)[1] > 128.0)
    };
    assert_eq!(middle(), [true, false]);
    wipe("0.9"); // a changed file is another film
    assert_eq!(middle(), [true, true]);
    has_all(&errors(&write(&dir, "wrong.json", &film("gone.glsl"))), &["file not found: gone.glsl"]);
}

// ---------- 4.0: the final review ----------

// The brightness (red) of the top left pixel of every frame of a video.
fn first_pixels(path: &str) -> Vec<u8> {
    let frames = joedit::core::shared::read_frames(path, &Default::default()).unwrap();
    frames.map(|frame| frame.unwrap().pixels[0]).collect()
}

// A 2 second clip that gets brighter with every frame.
fn brighter(path: &str, fps: u32) {
    let source = format!("nullsrc=s=64x64:r={fps}:d=2,geq=lum='20+90*N/{fps}':cb=128:cr=128");
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", &source, "-c:v", "libx264", "-crf", "0", "-pix_fmt", "yuv420p", path]);
}

#[test]
fn a_trim_between_two_frames_starts_with_the_one_on_screen() {
    let dir = folder("movie-off-grid", &[]);
    for clip_fps in [10, 30] {
        brighter(&at(&dir, "clip.mp4"), clip_fps);
        let all = first_pixels(&at(&dir, "clip.mp4"));
        for scene in [json!({ "video": "clip.mp4", "from": 0.06, "to": 1.06 }), json!({ "color": "black", "duration": 1, "layers": [{ "video": "clip.mp4", "from": 0.06, "width": 1 }] })] {
            ok(&["movie", "render", &write(&dir, "movie.json", &json!({ "size": "64x64", "fps": 10, "scenes": [scene] })), &at(&dir, "out.mp4")]);
            let shown = first_pixels(&at(&dir, "out.mp4"));
            assert_eq!(shown.len(), 10);
            for (n, value) in shown.iter().enumerate() {
                let on_screen = ((n as f64 / 10.0 + 0.06) * f64::from(clip_fps)) as usize;
                assert!(value.abs_diff(all[on_screen]) <= 2, "{clip_fps} fps, frame {n}: {value}, not {}", all[on_screen]);
            }
        }
    }
}

#[test]
fn a_layer_whose_video_is_over_holds_its_last_frame_through_a_scene_cut() {
    let dir = folder("movie-over-cut", &[]);
    brighter(&at(&dir, "clip.mp4"), 10);
    let layer = json!([{ "video": "clip.mp4", "from": 1, "width": 1 }]);
    let film = json!({ "size": "64x64", "fps": 10, "scenes": [{ "color": "black", "duration": 1.5 }, { "color": "black", "duration": 0.5 }], "layers": layer });
    ok(&["movie", "render", &write(&dir, "movie.json", &film), &at(&dir, "out.mp4")]);
    let shown = first_pixels(&at(&dir, "out.mp4"));
    assert!(shown[10..].iter().all(|v| v.abs_diff(shown[10]) <= 1), "{shown:?}");
}

#[test]
fn crossfades_that_overlap_sound_the_same_however_they_are_joined() {
    let dir = folder("movie-overlapping-fades", &[]);
    for (name, sound) in [("tone.mp4", "sine=300:r=48000:d=1"), ("silent.mp4", "anullsrc=r=48000:cl=mono:d=1")] {
        run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "color=black:s=64x64:r=25:d=1", "-f", "lavfi", "-i", sound, "-pix_fmt", "yuv420p", &at(&dir, name)]);
    }
    let fade = json!({ "type": "fade", "duration": 0.36 });
    let tone = |cut: bool| if cut { json!({ "video": "tone.mp4", "to": 0.4, "transition": fade }) } else { json!({ "video": "tone.mp4", "to": 0.4 }) };
    // The levels of the last 0.8 s: a tone, two short silent scenes and a tone, all fading into each other.
    let ending = |before: usize, silent: Value| {
        let mut silent = silent;
        silent["transition"] = fade.clone();
        let mut scenes: Vec<Value> = (0..before).map(|_| tone(false)).collect();
        scenes.extend([silent.clone(), silent, tone(true)]);
        let movie = write(&dir, "movie.json", &json!({ "size": "64x64", "fps": 25, "master": "none", "scenes": scenes }));
        ok(&["movie", "render", &movie, &at(&dir, "out.wav")]);
        let end = 0.4 * (before + 3) as f64 - 3.0 * 0.36;
        near(video::info(&at(&dir, "out.wav")).unwrap().duration, end, 0.001);
        (1..=6).map(|n| level(&at(&dir, "out.wav"), end - 0.08 * f64::from(n), end - 0.08 * f64::from(n - 1))).collect::<Vec<f64>>()
    };
    let clips = ending(1, json!({ "video": "silent.mp4", "to": 0.4 }));
    for (what, other) in [("colors", ending(1, json!({ "color": "black", "duration": 0.4 }))), ("22 scenes before", ending(23, json!({ "video": "silent.mp4", "to": 0.4 })))] {
        assert!(clips.iter().zip(&other).all(|(a, b)| (a - b).abs() < 0.5), "{what}: {other:?}, not {clips:?}");
    }
}

#[test]
fn a_film_wide_video_goes_on_through_a_scene_cut() {
    let dir = folder("movie-through-cut", &[]);
    // More, fewer and as many frames a second as the film, and a rate that does not fit it.
    for clip_fps in [60, 6, 10, 7] {
        brighter(&at(&dir, "clip.mp4"), clip_fps);
        let shown = |scenes: &[f64]| {
            let scenes: Vec<Value> = scenes.iter().map(|d| json!({ "color": "black", "duration": d })).collect();
            let movie = write(&dir, "movie.json", &json!({ "size": "64x64", "fps": 10, "scenes": scenes, "layers": [{ "video": "clip.mp4", "width": 1 }] }));
            ok(&["movie", "render", &movie, &at(&dir, "out.mp4")]);
            first_pixels(&at(&dir, "out.mp4"))
        };
        let (one, three) = (shown(&[2.0]), shown(&[0.7, 0.6, 0.7]));
        assert_eq!(one.len(), 20);
        assert!(one.iter().zip(&three).all(|(a, b)| a.abs_diff(*b) <= 1), "{clip_fps} fps: {one:?}\nin three scenes: {three:?}");
    }
}

#[test]
fn a_clip_shorter_than_a_frame_holds_the_one_picture_it_has() {
    let dir = folder("movie-sliver", &[]);
    brighter(&at(&dir, "clip.mp4"), 60);
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "color=white:s=64x64:r=30:d=0.033", "-pix_fmt", "yuv420p", &at(&dir, "one.mp4")]);
    let shown = |scene: Value| {
        ok(&["movie", "render", &write(&dir, "movie.json", &json!({ "size": "64x64", "fps": 10, "scenes": [scene] })), &at(&dir, "out.mp4")]);
        first_pixels(&at(&dir, "out.mp4"))
    };
    // One frame of the clip begins from 0.5 to 0.51; none does from 0.505 to 0.51, but one is on screen.
    let held = shown(json!({ "video": "clip.mp4", "from": 0.5, "to": 0.51, "duration": 1 }));
    assert!(held.len() == 10 && held.iter().all(|v| v.abs_diff(held[0]) <= 1), "{held:?}");
    let between = shown(json!({ "video": "clip.mp4", "from": 0.505, "to": 0.51, "duration": 1 }));
    assert!(between.len() == 10 && between.iter().all(|v| v.abs_diff(held[0]) <= 1), "{between:?}, not {held:?}");
    // A clip of one frame, as a scene and as a layer.
    assert!(shown(json!({ "video": "one.mp4", "duration": 1 })).iter().all(|v| *v > 250));
    assert!(shown(json!({ "color": "black", "duration": 1, "layers": [{ "video": "one.mp4", "width": 1 }] })).iter().all(|v| *v > 250));
}

#[test]
fn moving_text_longer_than_any_picture_renders() {
    let dir = folder("movie-long-text", &[]);
    let movie = write(&dir, "movie.json", &json!({ "size": "64x64", "fps": 10, "scenes": [{ "color": "black", "duration": 0.5, "layers": [
        { "text": "W".repeat(4000), "keys": [{ "time": 0, "x": 0 }, { "time": 0.5, "x": 1 }] }] }] }));
    ok(&["movie", "render", &movie, &at(&dir, "out.mp4")]);
    frame_at(&at(&dir, "out.mp4"), 0.2, &at(&dir, "text.png"));
    assert!(mean(&at(&dir, "text.png"), None) > 0.05, "the text is not there");
}

#[test]
fn text_layers_one_after_another_hold_memory_only_while_they_show() {
    if !has_gpu() {
        return skip("no GPU");
    }
    let dir = folder("movie-layer-memory", &[]);
    let layers = |from: usize| (from..from + 15).map(|n| json!({ "text": format!("Title {n}"), "at": n as f64 / 30.0, "duration": 1.0 / 30.0 })).collect::<Vec<_>>();
    let film = json!({ "size": "1280x720", "fps": 30, "scenes": [{ "color": "black", "duration": 1, "layers": layers(0) }], "layers": layers(15) });
    let movie = write(&dir, "movie.json", &film);
    // In this process, where what the chip holds can be read.
    joedit::areas::movie::render_movie(&movie, &at(&dir, "out.mp4"), &Default::default()).unwrap();
    let frames = joedit::core::gpu::most_in_use() as f64 / (1280.0 * 720.0 * 8.0);
    assert!(frames > 1.0 && frames < 10.0, "30 texts of one frame each held {frames} pictures at once");
    // Each one shows in its own frame.
    for time in [0.1, 0.7] {
        frame_at(&at(&dir, "out.mp4"), time, &at(&dir, "text.png"));
        assert!(mean(&at(&dir, "text.png"), None) > 0.002, "no text at {time}s");
    }
}

#[test]
fn the_sound_of_hundreds_of_scenes_is_joined_a_few_at_a_time() {
    let dir = folder("movie-many-scenes", &["in.mp4"]);
    // Every third scene sounds. (On one command line they are more than Windows takes.)
    let mut scenes: Vec<Value> = (0..300).map(|n| if n % 3 == 0 { json!({ "video": "in.mp4", "from": 0.5, "duration": 0.4 }) } else { json!({ "color": "black", "duration": 0.4 }) }).collect();
    for n in [71, 144, 216] {
        scenes[n]["transition"] = json!({ "type": "fade", "duration": 0.1 }); // around where one lot ends and the next begins
    }
    let movie = write(&dir, "movie.json", &json!({ "size": "64x64", "fps": 10, "master": "none", "scenes": scenes }));
    let sound = at(&dir, "out.wav");
    ok(&["movie", "render", &movie, &sound]);
    near(video::info(&sound).unwrap().duration, 300.0 * 0.4 - 0.3, 0.001);
    for n in [0, 3, 69, 72, 75, 141, 147, 150, 219, 297] {
        let start = 0.4 * n as f64 - 0.1 * [71, 144, 216].iter().filter(|cut| **cut <= n).count() as f64;
        let (loud, quiet) = (level(&sound, start + 0.1, start + 0.25), level(&sound, start + 0.5, start + 0.65));
        assert!(loud > -40.0 && quiet < -80.0, "scene {n}: {loud} dB, and {quiet} dB in the silent one after it");
    }
}

#[test]
fn a_part_is_made_again_when_its_captions_move_or_change_color() {
    let dir = folder("movie-caption-parts", &[]);
    let film = |text: Value| json!({ "size": "320x180", "fps": 10, "captions": { "transcript": "words.json", "style": "minimal", "speakers": true },
        "scenes": [{ "color": "black", "duration": 2 }, { "color": "black", "duration": 1, "text": text }] });
    let words = |first: &str| {
        let words = json!({ "words": [{ "word": "Hi.", "start": 0.3, "end": 0.7, "speaker": first }, { "word": "HELLO", "start": 1.4, "end": 1.9, "speaker": "Sam" }] });
        fs::write(at(&dir, "words.json"), words.to_string()).unwrap();
    };
    let still = at(&dir, "still.png");
    let render = |text: Value| {
        ok(&["movie", "render", &write(&dir, "movie.json", &film(text)), &at(&dir, "out.mp4")]);
        frame_at(&at(&dir, "out.mp4"), 1.6, &still);
        (mean(&still, Some("320x60+0+0")), mean(&still, Some("320x60+0+120")))
    };
    // A name in the second scene sends the caption at the end of the first one to the top.
    words("Sam");
    let (top, bottom) = render(json!([]));
    assert!(top < 0.002 && bottom > 0.005, "top {top}, bottom {bottom}");
    let (top, bottom) = render(json!([{ "text": "Name", "duration": 1 }]));
    assert!(top > 0.005 && bottom < 0.002, "the caption did not move: top {top}, bottom {bottom}");
    // Another speaker before Sam gives Sam the second color, in the other parts too.
    let colored = || rgba(&still, None).chunks(4).filter(|p| p[0].max(p[1]).max(p[2]) - p[0].min(p[1]).min(p[2]) > 90).count();
    let one_speaker = colored();
    fs::remove_dir_all(at(&dir, ".joedit-cache")).unwrap();
    let words_at = |first: &str| json!({ "words": [{ "word": "Hi.", "start": 0.3, "end": 0.7, "speaker": first }, { "word": "HELLO", "start": 2.2, "end": 2.8, "speaker": "Sam" }] });
    let late = |first: &str| {
        fs::write(at(&dir, "words.json"), words_at(first).to_string()).unwrap();
        ok(&["movie", "render", &write(&dir, "movie.json", &film(json!([]))), &at(&dir, "out.mp4")]);
        frame_at(&at(&dir, "out.mp4"), 2.5, &still);
        colored()
    };
    let (alone, second) = (late("Sam"), late("Alex"));
    assert!(one_speaker < 5 && alone < 5 && second > 20, "colored pixels: {one_speaker}, {alone}, with another speaker {second}");
}

#[test]
fn a_change_to_only_the_sound_needs_no_graphics_chip() {
    let dir = folder("movie-no-chip", &["sound.mp3"]);
    let mut film = json!({ "size": "64x64", "fps": 10, "scenes": [{ "color": "navy", "duration": 1 }] });
    let output = at(&dir, "out.mp4");
    // A kind of graphics this system does not have stands for no chip.
    let nowhere = [("WGPU_BACKEND", if cfg!(target_os = "macos") { "dx12" } else { "metal" })];
    let without = |film: &Value| cli_in(&lib(), Path::new(&dir), &["movie", "render", &write(&dir, "movie.json", film), &output, "--sheet", &at(&dir, "sheet.png")], &nowhere);
    let first = without(&film);
    assert!(first.code == 1 && first.stderr.contains("No graphics chip"), "{}{}", first.stdout, first.stderr);
    ok(&["movie", "render", &write(&dir, "movie.json", &film), &output]);
    film["audio"] = json!([{ "file": "sound.mp3" }]);
    let again = without(&film);
    assert!(again.code == 0 && again.stdout.contains("only the sound was mixed again"), "{}{}", again.stdout, again.stderr);
    film["scenes"][0]["color"] = json!("red");
    let other = without(&film);
    assert!(other.code == 1 && other.stderr.contains("No graphics chip"), "{}{}", other.stdout, other.stderr);
}
