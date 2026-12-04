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
    if !has_raylib() {
        return skip("no GPU raylib can start (raylib missing, or no display)");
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
