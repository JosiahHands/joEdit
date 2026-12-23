//! The film area: new, check, stills, shoot, pick, render, review and status, on small films (320x180).
//! Run with: cargo test --test film
//!
//! Stills and clips are made by stand-in engines (plain pictures), so these tests need no AI model. `render` runs through
//! the program, as an agent runs it: on macOS the GPU can only start on a program's first thread.

mod common;

use common::*;
use joedit::areas::film::{self, Engines, GenerateVideo};
use joedit::core::shared::Answer;
use serde_json::{Value, json};
use std::fs;
use std::path::Path;

// ---------- Stand-in engines ----------

// A picture whose color comes from its seed, with a corner in another color.
fn draw(output: &str, seed: u32, width: u32, height: u32) {
    let [r, g, b, _] = seed.to_be_bytes().map(|v| 60 + v / 2);
    paint(output, width, height, |x, y| if x < width / 3 && y < height / 3 { [240, 240, 240, 255] } else { [r, g, b, 255] });
}

// A clip that starts from its still, in which a white bar moves.
fn move_bar(output: &str, options: &GenerateVideo) {
    let still = options.image.clone().expect("a first frame");
    let graph = "[1]format=rgba[bar];[0][bar]overlay=x='mod(t*200,W)':y=20,format=yuv420p";
    let seconds = options.seconds.unwrap_or(5.0).to_string();
    run_ffmpeg(&["-loglevel", "error", "-y", "-loop", "1", "-framerate", "24", "-i", &still, "-f", "lavfi", "-i", "color=white:s=30x100:r=24", "-filter_complex", graph, "-t", &seconds, output]);
}

fn ready(engine: &str) -> Value {
    json!({ "installed": true, "engine": engine, "install": null, "secondsPerItem": 2 })
}

fn nothing() -> Value {
    json!({ "installed": false, "engine": null, "install": "joedit install image", "secondsPerItem": null })
}

fn no_faults(_: &str, _: Option<&str>) -> joedit::core::shared::Result<Value> {
    Ok(json!({ "faults": [], "unseen": [] }))
}

// Everything can be made.
fn studio() -> Engines {
    Engines {
        can_picture: || ready("pictures"),
        picture: |output, options| {
            let number = |value: Option<f64>| value.unwrap_or_default() as u32;
            draw(output, number(options.seed), number(options.width), number(options.height));
            Ok(Answer::new())
        },
        can_video: || ready("clips"),
        video: |output, options| {
            move_bar(output, options);
            Ok(Answer::new())
        },
        review_clip: no_faults,
        ..Engines::here()
    }
}

// Nothing can be made.
fn bare() -> Engines {
    Engines { can_picture: nothing, can_video: nothing, can_talk: nothing, can_voice: nothing, can_sound: nothing, can_music: nothing, ..Engines::here() }
}

// ---------- Films for the tests ----------

fn film_folder(name: &str, film: &Value) -> String {
    setup();
    let folder = file(name);
    fs::create_dir_all(&folder).expect("film folder");
    write(&folder, film);
    folder
}

fn write(folder: &str, film: &Value) {
    fs::write(at(folder, "film.json"), film.to_string()).expect("write film.json");
}

fn at(folder: &str, name: &str) -> String {
    Path::new(folder).join(name).to_string_lossy().into_owned()
}

fn state(folder: &str) -> Value {
    serde_json::from_str(&fs::read_to_string(at(folder, "state.json")).expect("state.json")).expect("state.json is JSON")
}

// A film with three generated shots, two of them in one place.
fn bakery() -> Value {
    json!({
        "request": "an ad for my bakery", "idea": "She is up at three so your bread is warm at five.", "kind": "ad", "shape": "320x180",
        "look": { "medium": "35mm film photograph", "light": "one warm lamp", "palette": { "ground": "#14202B", "light": "#F2B46A", "ink": "#FFF6E8" }, "avoid": "logos" },
        "places": { "kitchen": "a narrow bakery kitchen", "street": "a brick street" },
        "shots": [
            { "id": "slap", "beat": "hook", "place": "kitchen", "see": "Hands slam dough onto a table", "size": "close-up", "action": "the dough lands", "move": "locked", "duration": 1.2 },
            { "id": "fire", "beat": "work", "place": "kitchen", "see": "Loaves swell in the oven", "size": "wide", "action": "the crust splits", "duration": 1.6 },
            { "id": "door", "beat": "payoff", "place": "street", "see": "She opens the door at dawn", "size": "medium", "action": "the door swings in", "move": "slow pull back", "duration": 2 }
        ]
    })
}

fn codes(answer: &Value) -> Vec<String> {
    answer["faults"].as_array().expect("faults").iter().map(|f| f["code"].as_str().unwrap_or("").to_string()).collect()
}

fn next(answer: &Value) -> &str {
    answer["next"].as_str().expect("every answer has a next step")
}

fn value(answer: Answer) -> Value {
    json!(answer)
}

fn check(folder: &str) -> Value {
    value(film::check(folder, &studio()).expect("film check"))
}

// ---------- new and check ----------

#[test]
fn new_lays_out_a_rhythm_for_every_kind_and_leaves_the_rest_to_the_agent() {
    setup();
    for kind in film::KINDS {
        let folder = file(&format!("film-new-{kind}"));
        let made = ok_json(&["film", "new", &folder, "--idea", "Something about my shop", "--kind", kind]);
        assert_eq!(made["kind"], *kind);
        assert!(next(&made).contains("film.json"));
        let film: Value = serde_json::from_str(&fs::read_to_string(at(&folder, "film.json")).unwrap()).unwrap();
        assert_eq!(film["request"], "Something about my shop");
        assert!(film["shots"].as_array().unwrap().iter().all(|shot| shot["see"] == ""), "what is seen is the agent's to write");
        // The rhythm itself has no faults: only what is still blank is reported.
        let mut found = codes(&check(&folder));
        found.sort();
        found.dedup();
        assert_eq!(found, ["idea-is-request", "missing-see", "no-look"], "{kind}");
    }
    // The kind can come from the request, and a film is never overwritten.
    let folder = file("film-new-words");
    assert_eq!(ok_json(&["film", "new", &folder, "--idea", "Make an ad for my bakery", "--length", "12"])["kind"], "ad");
    assert!(cli(&["film", "new", &folder, "--idea", "again"]).stderr.contains("already"));
    assert!(cli(&["film", "new", &file("film-new-x"), "--idea", "x", "--kind", "stroy"]).stderr.contains("story"));
}

#[test]
fn the_film_in_the_guide_passes_its_own_check() {
    let page = fs::read_to_string(lib().join("AGENTS.md")).unwrap();
    let example = page.split("```json").nth(1).unwrap().split("```").next().unwrap();
    let film: Value = serde_json::from_str(example).expect("the example is JSON");
    let folder = film_folder("guide-example", &film);
    let result = film::check(&folder, &studio()).unwrap();
    // (A voice may not be installed on this computer.)
    let faults: Vec<&Value> = result["faults"].as_array().unwrap().iter().filter(|fault| fault["code"] != "engine-missing").collect();
    assert!(faults.is_empty(), "the example in AGENTS.md has faults: {faults:?}");
    // It lasts as long as it says, and works without any engine too: then only what must be installed is missing.
    assert!((result["length"].as_f64().unwrap() - film["length"].as_f64().unwrap()).abs() < 0.5);
    let missing = film::check(&folder, &bare()).unwrap();
    for fault in missing["faults"].as_array().unwrap() {
        assert!(["engine-missing", "stills-only"].contains(&fault["code"].as_str().unwrap()), "{fault}");
    }
}

#[test]
fn check_names_each_fault_with_its_shot_and_a_fix() {
    let folder = film_folder("film-check", &bakery());
    let good = check(&folder);
    assert_eq!(codes(&good), Vec::<String>::new(), "{good}");
    near(good["length"].as_f64().unwrap(), 4.8, 0.05);
    assert!(next(&good).contains("film stills"));

    // One change to the good film, and the fault it must give.
    let cases: Vec<(&str, Value, &str)> = vec![
        ("/shots/0/see", json!(""), "missing-see"),
        ("/shots/0/see", json!("A beautiful sense of warmth"), "feeling-words"),
        ("/shots/0/sizee", json!("wide"), "unknown-field"),
        ("/shots/0/duration", json!("long"), "wrong-value"),
        ("/shots/0/place", json!("kitchn"), "unknown-name"),
        ("/shots/0/cast", json!(["baker"]), "unknown-name"),
        ("/shots/0/image", json!("gone.png"), "file-missing"),
        ("/shots/1/id", json!("slap"), "bad-id"),
        ("/shots/1/id", json!("../x"), "bad-id"),
        ("/shots/1/move", json!("push in, then pan left"), "two-moves"),
        ("/shots/1/size", json!("close-up"), "same-framing"),
        ("/shots/1/duration", json!(9), "long-take"),
        ("/shots/1/text", json!("Seven words can not be read quickly"), "text-too-fast"),
        ("/shots/2/text", json!({ "words": "Introducing", "at": 0 }), "stock-words"),
        ("/shots/1/events", json!([{ "id": "split", "at": 5, "expect": "changes" }]), "event-outside"),
        ("/shots/1/cues", json!([{ "sound": "crack", "at": "splat" }]), "unknown-name"),
        ("/shots/1/cues", json!([{ "sound": "crack", "at": 7 }]), "cue-outside"),
        ("/shots/2/from", json!("nowhere"), "unknown-name"),
        ("/shots/2/beat", json!("work"), "no-payoff"),
        ("/shots/0/color", json!("ground"), "empty-opening"),
        ("/look/palette", json!({ "ground": "#0B0B0F", "light": "#8B5CF6", "ink": "#FFFFFF" }), "stock-look"),
        ("/look/medium", json!(""), "no-look"),
        ("/length", json!(20), "length-off"),
        ("/type", json!({ "font": "No Such Font" }), "font-missing"),
        ("/shots", json!([]), "no-shots"),
    ];
    for (path, change, code) in cases {
        let mut film = bakery();
        let (parent, key) = path.rsplit_once('/').unwrap();
        film.pointer_mut(parent).unwrap()[key] = change.clone();
        write(&folder, &film);
        let answer = check(&folder);
        let fault = answer["faults"].as_array().unwrap().iter().find(|f| f["code"] == code).unwrap_or_else(|| panic!("{path} = {change} should give {code}, not {:?}", codes(&answer)));
        assert!(!fault["evidence"].as_str().unwrap().is_empty() && !fault["fix"].as_str().unwrap().is_empty());
    }
}

#[test]
fn a_fault_that_is_meant_is_allowed_but_never_a_p0() {
    let mut film = bakery();
    film["shots"][1]["size"] = json!("close-up");
    film["shots"][1]["allow"] = json!({ "same-framing": "a jump cut", "missing-see": "no" });
    film["shots"][1]["see"] = json!("");
    let folder = film_folder("film-allow", &film);
    let answer = check(&folder);
    assert_eq!(codes(&answer), ["missing-see"]);
    assert_eq!(answer["allowed"][0]["why"], "a jump cut");
}

#[test]
fn a_real_person_speaks_on_camera_only_with_consent() {
    let mut film = bakery();
    draw(&file("ana.png"), 7, 64, 64);
    film["cast"] = json!({ "ana": { "is": "the owner", "picture": file("ana.png") } });
    film["shots"][2]["line"] = json!({ "says": "Come in.", "by": "ana" });
    film["shots"][2]["speaks"] = json!(true);
    let folder = film_folder("film-consent", &film);
    assert!(codes(&check(&folder)).contains(&"consent-missing".into()));
    film["cast"]["ana"]["consent"] = json!("Ana agreed by mail, 2 May 2026");
    write(&folder, &film);
    assert!(!codes(&check(&folder)).contains(&"consent-missing".into()));
}

// A studio whose talk engine writes down whose word it was given, beside the clip.
fn talking_studio() -> Engines {
    Engines {
        can_talk: || ready("talk"),
        talk: |photo, sound, output, consent| {
            fs::write(format!("{output}.consent"), consent)?;
            run_ffmpeg(&["-loglevel", "error", "-y", "-loop", "1", "-framerate", "24", "-i", photo, "-i", sound, "-shortest", "-pix_fmt", "yuv420p", output]);
            Ok(Answer::new())
        },
        ..studio()
    }
}

#[test]
fn shoot_never_invents_consent() {
    let mut film = bakery();
    draw(&file("ana2.png"), 7, 320, 180);
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=300:duration=1", &file("film-says.wav")]);
    film["cast"] = json!({ "ana": { "is": "the owner", "picture": file("ana2.png") } });
    film["shots"][2]["cast"] = json!(["ana"]);
    film["shots"][2]["line"] = json!({ "says": "Come in.", "file": file("film-says.wav") });
    film["shots"][2]["speaks"] = json!(true);
    let folder = film_folder("film-no-consent", &film);
    let engines = talking_studio();
    let door = ["door".to_string()];
    film::stills(&folder, &door, 1, &engines).unwrap();
    film::pick(&folder, "door", "still-1", "it is her", &engines).unwrap();
    let refused = |folder: &str| {
        let answer = value(film::shoot(folder, &door, 1, &engines).unwrap());
        assert_eq!(answer["made"], json!([]));
        assert!(codes(&answer).contains(&"consent-missing".into()), "{answer}");
    };
    refused(&folder);
    // Leaving her picture out of the plan does not make the still that shows her an invented face.
    film["cast"]["ana"] = json!("the owner");
    write(&folder, &film);
    refused(&folder);
    // Nor is a photo that was given as the still.
    film::pick(&folder, "door", &file("ana2.png"), "a photo", &engines).unwrap();
    refused(&folder);
    // What the agent wrote is passed on, word for word.
    film["cast"]["ana"] = json!({ "is": "the owner", "picture": file("ana2.png"), "consent": "Ana agreed by mail" });
    write(&folder, &film);
    let made = value(film::shoot(&folder, &door, 1, &engines).unwrap());
    let clip = made["made"][0]["file"].as_str().unwrap_or_else(|| panic!("{made}"));
    assert_eq!(fs::read_to_string(format!("{clip}.consent")).unwrap(), "Ana agreed by mail");
    // The clip lasts as long as its shot (2 s) though the line is shorter, so it is not made again.
    near(made["made"][0]["duration"].as_f64().unwrap(), 2.0, 0.1);
    assert_eq!(value(film::shoot(&folder, &[], 1, &engines).unwrap())["made"], json!([]));
}

#[test]
fn the_one_who_speaks_is_the_one_who_agreed() {
    let mut film = bakery();
    draw(&file("photo.png"), 7, 320, 180);
    film["cast"] = json!({ "alice": "the owner", "bob": { "is": "the baker", "consent": "Bob agreed by mail" } });
    film["shots"][2]["cast"] = json!(["alice", "bob"]);
    film["shots"][2]["line"] = json!({ "says": "Come in.", "by": "alice" });
    film["shots"][2]["speaks"] = json!(true);
    let folder = film_folder("film-speaker", &film);
    film::pick(&folder, "door", &file("photo.png"), "a photo of both", &bare()).unwrap();
    let missing = |film: &Value| {
        write(&folder, film);
        codes(&check(&folder)).contains(&"consent-missing".into())
    };
    assert!(missing(&film), "bob agreed, but alice speaks");
    // Nobody says who speaks: both may.
    film["shots"][2]["line"]["by"] = Value::Null;
    assert!(missing(&film));
    film["shots"][2]["line"]["by"] = json!("bob");
    assert!(!missing(&film));
    film["shots"][2]["line"]["by"] = json!("alice");
    film["cast"]["alice"] = json!({ "is": "the owner", "consent": "Alice agreed by mail" });
    assert!(!missing(&film));
}

#[test]
fn a_talking_shot_is_shot_when_only_the_talk_engine_is_here() {
    let mut film = bakery();
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=300:duration=1", &file("film-says2.wav")]);
    film["shots"][2]["line"] = json!({ "says": "Come in.", "file": file("film-says2.wav") });
    film["shots"][2]["speaks"] = json!(true);
    let folder = film_folder("film-talk", &film);
    let engines = Engines { can_video: nothing, ..talking_studio() };
    for shot in ["slap", "fire", "door"] {
        film::stills(&folder, &[], 1, &engines).unwrap();
        film::pick(&folder, shot, "still-1", "good", &engines).unwrap();
    }
    ok_json(&["film", "render", &folder, "--draft"]);
    let reviewed = value(film::review(&folder, &engines).unwrap());
    assert!(next(&reviewed).contains("film shoot"), "{}", next(&reviewed));
    let shot = value(film::shoot(&folder, &[], 1, &engines).unwrap());
    assert_eq!(shot["made"].as_array().unwrap().len(), 1);
    assert!(next(&shot).contains("pick") && next(&shot).contains("door clip-1"), "{}", next(&shot));
    let picked = value(film::pick(&folder, "door", "clip-1", "good", &engines).unwrap());
    assert!(!next(&picked).contains("film shoot"), "the others have no engine: {}", next(&picked));
}

#[test]
fn a_line_makes_its_shot_longer_and_runs_over_the_cuts() {
    let mut film = bakery();
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=300:duration=3", &file("film-line.wav")]);
    film["shots"][1]["line"] = json!({ "says": "One light on.", "file": file("film-line.wav") });
    let folder = film_folder("film-line", &film);
    let answer = check(&folder);
    assert!(codes(&answer).contains(&"line-lengthens".into()));
    near(answer["length"].as_f64().unwrap(), 1.2 + 3.15 + 2.0, 0.1);
    // Started before its shot and running on after it, the line needs less of it.
    film["shots"][1]["lead"] = json!(0.7);
    film["shots"][1]["tail"] = json!(0.8);
    write(&folder, &film);
    let answer = check(&folder);
    assert!(!codes(&answer).contains(&"line-lengthens".into()));
    near(answer["length"].as_f64().unwrap(), 4.8, 0.05);
}

#[test]
fn a_line_that_nothing_follows_makes_the_last_shot_longer() {
    let mut film = bakery();
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=300:duration=3", &file("film-tail.wav")]);
    film["shots"][2]["line"] = json!({ "says": "Warm at five.", "file": file("film-tail.wav") });
    film["shots"][2]["tail"] = json!(2);
    let folder = film_folder("film-tail", &film);
    // The last shot asks for 2 s and its line is 3 s: there is no next shot for the line to run on over.
    let answer = check(&folder);
    assert!(codes(&answer).contains(&"line-lengthens".into()));
    near(answer["length"].as_f64().unwrap(), 1.2 + 1.6 + 3.15, 0.06);
    // From the shot before it, the line runs on over the 2 s that follow, and no further.
    film["shots"][1]["line"] = json!({ "says": "Warm at five.", "file": file("film-tail.wav") });
    film["shots"][1]["duration"] = json!(0.5);
    film["shots"][1]["tail"] = json!(9);
    film["shots"][2]["line"] = Value::Null;
    write(&folder, &film);
    near(check(&folder)["length"].as_f64().unwrap(), 1.2 + 3.0, 0.06);
}

// ---------- stills, shoot and pick ----------

#[test]
fn a_still_names_each_person_and_picture_once() {
    let mut film = bakery();
    film["cast"] = json!({ "ines": "a woman of sixty", "baker": "a man in an apron" });
    film["shots"][2]["cast"] = json!(["ines", "baker"]);
    film["shots"][2]["see"] = json!("Ines opens the door");
    let folder = film_folder("film-people", &film);
    film::stills(&folder, &["door".into()], 1, &studio()).unwrap();
    let made = state(&folder);
    let prompt = made["shots"]["door"]["stills"][0]["prompt"].as_str().unwrap();
    for part in ["Ines is the one in image 1: a woman of sixty.", "The baker is the one in image 2: a man in an apron.", "The place is a brick street."] {
        assert!(prompt.contains(part), "{part} is missing: {prompt}");
    }
    assert_eq!(prompt.matches("image 1").count(), 1, "two mentions split the picture in two: {prompt}");
}

#[test]
fn a_place_is_shown_by_a_still_without_strangers() {
    let mut film = bakery();
    film["cast"] = json!({ "baker": "a man in an apron" });
    film["shots"][0]["cast"] = json!(["baker"]);
    film["shots"][2]["place"] = json!("kitchen");
    let folder = film_folder("film-strangers", &film);
    let engines = studio();
    for shot in ["slap", "fire"] {
        film::stills(&folder, &[shot.into()], 1, &engines).unwrap();
        film::pick(&folder, shot, "1", "it is clear", &engines).unwrap();
    }
    film::stills(&folder, &["door".into()], 1, &engines).unwrap();
    assert_eq!(state(&folder)["shots"]["door"]["stills"][0]["refs"], json!(["stills/fire-1.png"]), "the baker in \"slap\" would be copied into it");
}

#[test]
fn stills_wait_for_the_place_and_follow_the_plan() {
    let folder = film_folder("film-stills", &bakery());
    let engines = studio();
    // Two takes for the first still in each place; "fire" waits until the kitchen's look is chosen.
    let first = value(film::stills(&folder, &[], 2, &engines).unwrap());
    assert_eq!(first["made"].as_array().unwrap().len(), 4);
    assert_eq!(first["waiting"][0]["shot"], "fire");
    assert_eq!(first["choose"], json!(["slap", "door"]));
    assert!(Path::new(first["board"].as_str().unwrap()).is_file());
    assert!(Path::new(first["pairs"][0].as_str().unwrap()).is_file());
    assert!(next(&first).contains("film pick"));
    // Nothing is made twice.
    assert_eq!(value(film::stills(&folder, &[], 2, &engines).unwrap())["made"], json!([]));

    film::pick(&folder, "slap", "still-2", "the dough is mid-air", &engines).unwrap();
    let picked = value(film::pick(&folder, "door", "1", "the light is right", &engines).unwrap());
    assert_eq!(picked["picked"], "still-1");
    assert!(next(&picked).contains("film stills"));
    value(film::stills(&folder, &[], 1, &engines).unwrap());
    let made = state(&folder);
    assert_eq!(made["shots"]["fire"]["stills"][0]["refs"], json!(["stills/slap-2.png"]), "the approved still shows the place");
    let prompt = made["shots"]["fire"]["stills"][0]["prompt"].as_str().unwrap();
    for part in ["35mm film photograph", "Loaves swell in the oven", "a narrow bakery kitchen", "one warm lamp", "The place is the one in image 1: a narrow", "Without logos"] {
        assert!(prompt.contains(part), "{part} is missing: {prompt}");
    }
    assert!(!prompt.contains('#'), "colors are words, or a model paints the code: {prompt}");

    // A change to a shot makes its own still old, and no other.
    film::pick(&folder, "fire", "1", "it glows", &engines).unwrap();
    let mut film = bakery();
    film["shots"][2]["see"] = json!("She turns the sign on the door");
    write(&folder, &film);
    assert!(next(&value(film::status(&folder, &engines).unwrap())).contains("film stills"));
    let again = value(film::stills(&folder, &[], 1, &engines).unwrap());
    assert_eq!(again["made"].as_array().unwrap().len(), 1);
    assert_eq!(again["made"][0]["shot"], "door");

    // After four takes of the same shot, the shot is what must change.
    for _ in 0..4 {
        film::stills(&folder, &["door".into()], 1, &engines).unwrap();
    }
    let answer = value(film::stills(&folder, &["door".into()], 1, &engines).unwrap());
    assert_eq!(answer["changeTheShot"]["shots"], json!(["door"]));
    assert!(film::stills(&folder, &["dor".into()], 1, &engines).unwrap_err().to_string().contains("door"));
}

#[test]
fn a_still_starts_with_its_camera() {
    let mut film = bakery();
    film["shots"][0]["angle"] = json!("overhead");
    film["shots"][0]["cast"] = json!(["baker"]);
    film["cast"] = json!({ "baker": "a woman in her fifties, navy apron" });
    let folder = film_folder("film-camera", &film);
    film::stills(&folder, &["slap".into()], 1, &studio()).unwrap();
    let take = &state(&folder)["shots"]["slap"]["stills"][0];
    let prompt = take["prompt"].as_str().unwrap();
    assert!(prompt.starts_with("Aerial top-down photograph"), "a picture model follows the start of a prompt best: {prompt}");
    assert!(prompt.find("navy apron") < prompt.find("35mm film photograph"), "the medium comes last: {prompt}");
    assert_eq!(take["refs"], json!([]), "a portrait from the front would pull an overhead camera down");
}

#[test]
fn clips_come_from_approved_stills_and_last_longer_than_their_shots() {
    let mut film = bakery();
    film["shots"][2]["cut"] = json!("dissolve");
    let folder = film_folder("film-shoot", &film);
    let engines = studio();
    let waiting = value(film::shoot(&folder, &[], 1, &engines).unwrap());
    assert_eq!(waiting["waiting"].as_array().unwrap().len(), 3);
    for shot in ["slap", "fire", "door"] {
        film::stills(&folder, &[], 1, &engines).unwrap(); // "fire" waits for "slap", which shows the kitchen
        film::pick(&folder, shot, "still-1", "it shows what it must", &engines).unwrap();
    }
    let shot = value(film::shoot(&folder, &[], 1, &engines).unwrap());
    assert_eq!(shot["made"].as_array().unwrap().len(), 3, "{shot}");
    let made = state(&folder);
    let clip = &made["shots"]["fire"]["clips"][0];
    assert!(clip["duration"].as_f64().unwrap() >= 1.6 + 0.5, "it goes on under the dissolve and has handles: {clip}");
    assert_eq!(clip["prompt"], "The crust splits. The camera is locked off and does not move.", "a clip's prompt says only what moves");
    assert!(Path::new(shot["made"][0]["strip"].as_str().unwrap()).is_file());
    // Another still makes the clip old.
    film::pick(&folder, "fire", "clip-1", "it moves", &engines).unwrap();
    film::stills(&folder, &["fire".into()], 1, &engines).unwrap();
    film::pick(&folder, "fire", "still-2", "better light", &engines).unwrap();
    let status = value(film::status(&folder, &engines).unwrap());
    assert_eq!(status["shots"][1]["picture"], "still-2 approved, clip-1 out of date");
    let again = value(film::shoot(&folder, &[], 1, &engines).unwrap());
    assert_eq!(again["made"][0]["shot"], "fire");
    // The new clip is the one to look at, though the old one is still approved.
    assert_eq!(value(film::status(&folder, &engines).unwrap())["shots"][1]["picture"], "still-2 approved, clip-2 to choose");
}

#[test]
fn a_clip_picked_while_another_is_made_keeps_its_own_number() {
    let engines = Engines {
        video: |output, options| {
            move_bar(output, options);
            // The agent approves a clip of its own before this one is done.
            let folder = Path::new(output).parent().unwrap().parent().unwrap().to_str().unwrap();
            let own = at(folder, "own.mp4");
            move_bar(&own, options);
            film::pick(folder, "slap", &own, "better", &studio()).map(|_| Answer::new())
        },
        ..studio()
    };
    let folder = film_folder("film-race", &bakery());
    film::stills(&folder, &["slap".into()], 1, &engines).unwrap();
    film::pick(&folder, "slap", "still-1", "it shows what it must", &engines).unwrap();
    film::shoot(&folder, &["slap".into()], 1, &engines).unwrap();
    let shot = &state(&folder)["shots"]["slap"];
    let mut takes: Vec<_> = shot["clips"].as_array().unwrap().iter().map(|take| take["take"].as_u64().unwrap()).collect();
    takes.sort();
    assert_eq!((takes, shot["clip"]["take"].as_u64()), (vec![1, 2], Some(2)));
}

#[test]
fn only_a_drawn_film_gets_the_drawn_finish() {
    let engines = Engines {
        video: |output, options| {
            move_bar(output, options);
            fs::write(format!("{output}.finish"), options.upscale.as_deref().unwrap_or("default")).unwrap();
            Ok(Answer::new())
        },
        ..studio()
    };
    for (name, medium, finish) in [("photographed", "35mm film photograph, flat grey light", "default"), ("drawn", "ink and watercolour illustration", "fast")] {
        let mut film = bakery();
        film["look"]["medium"] = json!(medium);
        let folder = film_folder(&format!("film-{name}"), &film);
        film::stills(&folder, &["slap".into()], 1, &engines).unwrap();
        film::pick(&folder, "slap", "still-1", "it shows what it must", &engines).unwrap();
        film::shoot(&folder, &["slap".into()], 1, &engines).unwrap();
        assert_eq!(fs::read_to_string(at(&folder, "clips/slap-1.mp4.finish")).unwrap(), finish, "{medium}");
    }
}

#[test]
fn a_shot_can_carry_on_from_the_clip_before_it() {
    let mut film = bakery();
    film["shots"][1] = json!({ "id": "fire", "beat": "work", "from": "slap", "see": "The dough is folded", "action": "hands fold it", "duration": 1.4 });
    let folder = film_folder("film-continue", &film);
    let engines = studio();
    film::stills(&folder, &["slap".into()], 1, &engines).unwrap();
    film::pick(&folder, "slap", "still-1", "good", &engines).unwrap();
    let first = value(film::shoot(&folder, &["slap".into(), "fire".into()], 1, &engines).unwrap());
    assert_eq!(first["waiting"][0]["shot"], "fire", "{first}");
    film::pick(&folder, "slap", "clip-1", "good", &engines).unwrap();
    let second = value(film::shoot(&folder, &["fire".into()], 1, &engines).unwrap());
    assert_eq!(second["made"][0]["shot"], "fire");
    film::pick(&folder, "fire", "clip-1", "good", &engines).unwrap();
    let fire = || value(film::status(&folder, &engines).unwrap())["shots"][1]["picture"].as_str().unwrap().to_string();
    assert_eq!(fire(), "carries on from slap, clip-1 approved");
    // It starts from one frame of that clip: another clip, or another length, is another frame.
    film["shots"][0]["duration"] = json!(1.4);
    write(&folder, &film);
    assert_eq!(fire(), "carries on from slap, clip-1 out of date");
    film["shots"][0]["duration"] = json!(1.2);
    write(&folder, &film);
    assert_eq!(fire(), "carries on from slap, clip-1 approved");
    film::shoot(&folder, &["slap".into()], 1, &engines).unwrap();
    film::pick(&folder, "slap", "clip-2", "better", &engines).unwrap();
    assert_eq!(fire(), "carries on from slap, clip-1 out of date");
}

#[test]
fn a_clip_is_out_of_date_when_a_file_it_was_made_from_changes() {
    let folder = film_folder("film-files", &bakery());
    let engines = studio();
    let slap = ["slap".to_string()];
    let mut film = bakery();
    draw(&at(&folder, "end.png"), 1, 320, 180);
    draw(&at(&folder, "kitchen.png"), 2, 320, 180);
    film["shots"][0]["end"] = json!("end.png");
    film["places"]["kitchen"] = json!({ "is": "a kitchen", "picture": "kitchen.png" });
    write(&folder, &film);
    film::stills(&folder, &slap, 1, &engines).unwrap();
    film::pick(&folder, "slap", "still-1", "good", &engines).unwrap();
    film::shoot(&folder, &slap, 1, &engines).unwrap();
    film::pick(&folder, "slap", "clip-1", "good", &engines).unwrap();
    let is = |picture: &str| assert_eq!(value(film::status(&folder, &engines).unwrap())["shots"][0]["picture"], picture);
    is("still-1 approved, clip-1 approved");
    let still = at(&folder, "stills/slap-1.png");
    let kept = fs::read(&still).unwrap();
    // Written again with the same picture: nothing changed.
    fs::write(&still, &kept).unwrap();
    is("still-1 approved, clip-1 approved");
    draw(&still, 0x77_30_10_00, 320, 180);
    is("still-1 approved, clip-1 out of date");
    fs::write(&still, &kept).unwrap();
    draw(&at(&folder, "end.png"), 0x20_60_10_00, 320, 180);
    is("still-1 approved, clip-1 out of date");
    draw(&at(&folder, "kitchen.png"), 0x10_30_80_00, 320, 180);
    is("still-1 out of date, clip-1 out of date");
}

#[test]
fn pick_takes_the_agents_own_files_and_asks_why() {
    let folder = film_folder("film-pick", &bakery());
    let engines = bare();
    draw(&file("own.png"), 99, 320, 180);
    assert!(film::pick(&folder, "slap", &file("own.png"), "", &engines).unwrap_err().to_string().contains("--why"));
    let picked = value(film::pick(&folder, "slap", &file("own.png"), "drawn by hand", &engines).unwrap());
    assert_eq!(picked["picked"], "still-1");
    assert!(film::pick(&folder, "slap", "still-7", "x", &engines).unwrap_err().to_string().contains("still-1"));
    assert!(film::pick(&folder, "slap", "gone.png", "x", &engines).is_err());
    // It never goes out of date, and it is shown without any engine.
    let mut film = bakery();
    film["shots"][0]["see"] = json!("Something else");
    write(&folder, &film);
    let status = value(film::status(&folder, &engines).unwrap());
    assert!(status["shots"][0]["picture"].as_str().unwrap().starts_with("still-1 approved"), "{status}");
    // The other two still need a picture, and the way to get one is named.
    let answer = value(film::stills(&folder, &[], 2, &engines).unwrap());
    assert_eq!(answer["withoutAPicture"]["shots"], json!(["fire", "door"]));
    assert_eq!(answer["withoutAPicture"]["install"], "joedit install image");
}

#[test]
fn a_file_of_a_lost_record_is_taken_up_and_never_overwritten() {
    let folder = film_folder("film-lost-record", &bakery());
    let engines = studio();
    draw(&file("mine.png"), 0x11_80_40_00, 320, 180);
    film::pick(&folder, "slap", &file("mine.png"), "mine", &engines).unwrap();
    let kept = fs::read(at(&folder, "stills/slap-1.png")).unwrap();
    // joEdit's own advice for a broken record: move it away, the takes stay.
    fs::remove_file(at(&folder, "state.json")).unwrap();
    let picked = value(film::pick(&folder, "slap", "stills/slap-1.png", "still mine", &engines).unwrap());
    assert_eq!(picked["picked"], "still-1");
    assert_eq!(fs::read(at(&folder, "stills/slap-1.png")).unwrap(), kept);
    // Without a record, new takes are numbered after the files that are there: given ones and made ones.
    fs::remove_file(at(&folder, "state.json")).unwrap();
    draw(&file("other.png"), 0x90_10_40_00, 320, 180);
    assert_eq!(value(film::pick(&folder, "slap", &file("other.png"), "another", &engines).unwrap())["picked"], "still-2");
    fs::remove_file(at(&folder, "state.json")).unwrap();
    let made = value(film::stills(&folder, &["slap".into()], 1, &engines).unwrap());
    assert_eq!(made["made"][0]["take"], "still-3");
    assert_eq!(fs::read(at(&folder, "stills/slap-1.png")).unwrap(), kept);
    // Another shot's file is copied under this shot's name.
    assert_eq!(value(film::pick(&folder, "fire", "stills/slap-1.png", "the same table", &engines).unwrap())["file"], at(&dunce::canonicalize(&folder).unwrap().to_string_lossy(), "stills/fire-1.png"));
}

#[test]
fn cast_members_with_names_alike_have_their_own_pictures() {
    let mut film = bakery();
    film["cast"] = json!({ "a b": "a tall man", "a-b": "a short woman", "A b": "a boy", "con": "a dog" });
    film["shots"][0]["cast"] = json!(["a b", "a-b"]);
    film["shots"][2]["cast"] = json!(["A b", "con"]);
    let folder = film_folder("film-names", &film);
    film::stills(&folder, &["slap".into(), "door".into()], 1, &studio()).unwrap();
    let mut files: Vec<String> = state(&folder)["references"].as_object().unwrap().values().map(|made| made["file"].as_str().unwrap().to_lowercase()).collect();
    files.sort();
    files.dedup();
    assert_eq!(files.len(), 4, "{files:?}");
    assert!(!files.contains(&"refs/con.png".into()), "Windows keeps that name for itself");
}

// The same work by several programs at the same time.
fn at_once<T: Send>(count: usize, work: impl Fn(usize) -> T + Sync) -> Vec<T> {
    std::thread::scope(|scope| {
        let started: Vec<_> = (0..count).map(|n| scope.spawn({ let work = &work; move || work(n) })).collect();
        started.into_iter().map(|one| one.join().expect("a thread")).collect()
    })
}

#[test]
fn picks_at_the_same_time_all_stay_in_the_record() {
    let mut film = bakery();
    film["shots"] = (0..8).map(|n| json!({ "id": format!("s{n}"), "see": "A table", "duration": 1 })).collect();
    let folder = film_folder("film-picks", &film);
    draw(&file("table2.png"), 0x20_90_40_00, 64, 36);
    at_once(8, |n| film::pick(&folder, &format!("s{n}"), &file("table2.png"), "mine", &bare()).unwrap());
    // And on one shot: each gets a take of its own.
    at_once(6, |_| film::pick(&folder, "s0", &file("table2.png"), "mine", &bare()).unwrap());
    let shots = &state(&folder)["shots"];
    for n in 0..8 {
        let shot = &shots[format!("s{n}")];
        assert!(shot["still"]["take"].is_number(), "s{n}: {shot}");
        assert_eq!(shot["stills"].as_array().unwrap().len(), if n == 0 { 7 } else { 1 }, "s{n}: {shot}");
    }
}

#[test]
fn two_files_with_one_number_become_two_takes() {
    for round in 0..5 {
        let folder = film_folder(&format!("film-same-number-{round}"), &json!({ "idea": "x", "shots": [{ "id": "one", "see": "A table", "duration": 1 }] }));
        fs::create_dir_all(at(&folder, "stills")).unwrap();
        let files = [at(&folder, "stills/one-1.jpg"), at(&folder, "stills/one-1.png")];
        for name in &files {
            run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "color=red:s=64x36", "-frames:v", "1", name]);
        }
        let picked = at_once(2, |n| film::pick(&folder, "one", &files[n], "mine", &bare()).unwrap());
        assert!(picked[0]["file"].as_str().unwrap().ends_with(".jpg") && picked[1]["file"].as_str().unwrap().ends_with(".png"), "{picked:?}");
        assert_ne!(picked[0]["picked"], picked[1]["picked"]);
    }
}

#[test]
fn of_two_new_films_in_one_folder_one_is_made() {
    setup();
    for round in 0..5 {
        let folder = file(&format!("film-new-twice-{round}"));
        let made = at_once(4, |n| film::new_film(&folder, &format!("film {n}"), Some("ad"), None, None, &bare()));
        let mine: Vec<usize> = (0..4).filter(|n| made[*n].is_ok()).collect();
        assert_eq!(mine.len(), 1);
        assert!(made.iter().flat_map(|one| one.as_ref().err()).all(|error| error.to_string().contains("already")));
        let film: Value = serde_json::from_str(&fs::read_to_string(at(&folder, "film.json")).unwrap()).unwrap();
        assert_eq!(film["request"], format!("film {}", mine[0]));
    }
}

#[test]
fn an_id_that_leads_out_of_the_folder_writes_nothing() {
    let mut film = bakery();
    film["shots"][0]["id"] = json!("../../outside");
    let folder = film_folder("film-bad-id/inner", &film);
    draw(&file("in.png"), 7, 320, 180);
    let id = "../../outside".to_string();
    let engines = studio();
    let refused = [
        film::pick(&folder, &id, &file("in.png"), "mine", &engines),
        film::stills(&folder, std::slice::from_ref(&id), 1, &engines),
        film::shoot(&folder, std::slice::from_ref(&id), 1, &engines),
        film::render(&folder, "", true, &engines),
        film::review(&folder, &engines),
    ];
    for answer in refused {
        assert!(answer.unwrap_err().to_string().contains("../../outside"));
    }
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 1, "only film.json is there");
    assert_eq!(fs::read_dir(file("film-bad-id")).unwrap().count(), 1);
}

#[test]
fn a_take_whose_file_is_gone_does_not_replace_a_good_one() {
    let folder = film_folder("film-gone-take", &bakery());
    draw(&file("good.png"), 7, 320, 180);
    for _ in 0..2 {
        film::pick(&folder, "slap", &file("good.png"), "good", &bare()).unwrap();
    }
    fs::remove_file(at(&folder, "stills/slap-1.png")).unwrap();
    let refused = film::pick(&folder, "slap", "still-1", "better", &bare()).unwrap_err().to_string();
    assert!(refused.contains("stills/slap-1.png is gone"), "{refused}");
    assert_eq!(state(&folder)["shots"]["slap"]["still"]["take"], 2);
}

#[test]
fn a_file_with_a_huge_number_is_not_a_take() {
    let folder = film_folder("film-huge", &bakery());
    fs::create_dir_all(at(&folder, "stills")).unwrap();
    let camera = at(&folder, "stills/slap-4294967295.png");
    draw(&camera, 7, 320, 180);
    let picked = value(film::pick(&folder, "slap", &camera, "mine", &bare()).unwrap());
    assert_eq!(picked["picked"], "still-1");
    let made = value(film::stills(&folder, &["slap".into()], 1, &studio()).unwrap());
    assert_eq!(made["made"][0]["take"], "still-2");
    // A record that already has it is named, not counted on from for ever.
    let mut record = state(&folder);
    record["shots"]["slap"]["stills"][0]["take"] = json!(u32::MAX);
    fs::write(at(&folder, "state.json"), record.to_string()).unwrap();
    assert!(film::pick(&folder, "slap", &camera, "mine", &bare()).unwrap_err().to_string().contains("4294967295"));
}

#[test]
fn footage_is_as_long_as_its_picture() {
    let film = json!({ "idea": "x", "shape": "320x180", "shots": [{ "id": "one", "see": "Bars", "video": "long-sound.mp4" }] });
    let folder = film_folder("film-long-sound", &film);
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=320x180:r=24:d=1", "-f", "lavfi", "-i", "sine=300:duration=4", "-pix_fmt", "yuv420p", &at(&folder, "long-sound.mp4")]);
    near(check(&folder)["length"].as_f64().unwrap(), 1.0, 0.05);
    let mut longer = film.clone();
    longer["shots"][0]["duration"] = json!(3);
    write(&folder, &longer);
    assert!(codes(&check(&folder)).contains(&"footage-short".into()));
    // `to` ends the sound too, also where the picture ends anyway: nothing runs on under the next shot.
    let cut = json!({ "idea": "x", "shape": "320x180", "shots": [{ "id": "one", "see": "Bars", "video": "long-sound.mp4", "to": 1, "duration": 1 },
        { "id": "two", "see": "Red", "color": "red", "duration": 1, "cut": { "type": "dissolve", "duration": 0.4 } }] });
    write(&folder, &cut);
    ok(&["film", "render", &folder]);
    let movie: Value = serde_json::from_str(&fs::read_to_string(at(&folder, ".joedit-movie.json")).unwrap()).unwrap();
    assert_eq!(movie["scenes"][0]["to"].as_f64(), Some(1.0), "{}", movie["scenes"][0]);
}

#[test]
fn an_edited_3d_scene_is_out_of_date_until_it_is_rendered_again() {
    if !has_blender() {
        return skip("Blender not found");
    }
    let film = json!({ "idea": "x", "shape": "320x180", "shots": [{ "id": "box", "see": "A box", "scene3d": "box.py", "duration": 0.2 }] });
    let folder = film_folder("film-3d", &film);
    let script = |color: &str| fs::write(at(&folder, "box.py"), format!("shape(\"cube\", material=material(\"{color}\"))\n")).unwrap();
    let shoot = || value(film::shoot(&folder, &[], 1, &bare()).unwrap());
    let status = || value(film::status(&folder, &bare()).unwrap());
    script("#FF3B30");
    assert_eq!(shoot()["made"][0]["take"], "clip-1");
    assert_eq!(status()["shots"][0]["picture"], "box.py, clip-1 approved");
    assert_eq!(shoot()["made"], json!([]));
    script("#30A0FF");
    assert_eq!(status()["shots"][0]["picture"], "box.py, clip-1 out of date");
    assert!(next(&status()).contains("film shoot"), "{}", next(&status()));
    assert!(codes(&ok_json(&["film", "render", &folder])).contains(&"take-out-of-date".into()));
    assert_eq!(shoot()["made"][0]["take"], "clip-2");
    assert!(!codes(&ok_json(&["film", "render", &folder])).contains(&"take-out-of-date".into()));
    // Edited back: the first render is what the scene shows, so it is not rendered again.
    script("#FF3B30");
    assert_eq!(shoot()["made"], json!([]));
    assert_eq!(status()["shots"][0]["picture"], "box.py, clip-1 approved");
}

// ---------- render and review ----------

const LAMP: &str = r##"
export default (ctx, t, info) => {
  ctx.fillStyle = t < info.data.events.on ? "#101820" : "#F2B46A";
  ctx.fillRect(0, 0, info.width, info.height);
  ctx.fillStyle = "#808080"; ctx.fillRect((t * 0.3 % 1) * info.width, info.height * 0.7, info.width * 0.1, info.height * 0.1);
};
"##;

const CLICK: &str = "export default ({ ctx, duration, noise }) => { const n = ctx.createBufferSource(); n.buffer = noise(duration, 'white'); n.connect(ctx.destination); n.start(0); };";

#[test]
fn a_film_without_any_model_is_rendered_and_reviewed() {
    let film = json!({
        "request": "a lamp", "idea": "It is dark, so you light it.", "shape": "320x180",
        "look": { "palette": { "ground": "#101820", "light": "#F2B46A", "ink": "#FFF6E8" }, "grade": { "name": "film-print", "strength": 0.8, "palette": "film" }, "grain": 0.06 },
        "places": { "room": "a small room" }, "sound": { "ambience": { "room": { "sound": "click.mjs", "volume": 0.02 } } },
        "shots": [
            { "id": "dark", "beat": "hook", "place": "room", "see": "A lamp comes on", "canvas": "lamp.mjs", "duration": 1.5,
              "events": [{ "id": "on", "at": 0.6, "expect": "brighter" }, { "id": "click", "at": 0.6, "expect": "sound" }], "cues": [{ "sound": "click.mjs", "at": "on", "duration": 0.3 }] },
            { "id": "photo", "beat": "work", "see": "A picture on the wall", "image": "wall.png", "move": "slow push in", "duration": 1.2 },
            { "id": "clip", "beat": "payoff", "see": "The wall moves", "video": "video.mp4", "duration": 1, "volume": 0, "cut": "dissolve" },
            { "id": "end", "beat": "ask", "see": "The name", "color": "ground", "text": { "words": "Lamp shop", "place": "center" }, "duration": 2.4 }
        ]
    });
    let folder = film_folder("film-render", &film);
    fs::write(at(&folder, "lamp.mjs"), LAMP).unwrap();
    fs::write(at(&folder, "click.mjs"), CLICK).unwrap();
    draw(&at(&folder, "wall.png"), 12345, 400, 300);
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=320x180:r=24:d=2", "-pix_fmt", "yuv420p", &at(&folder, "video.mp4")]);

    assert!(cli(&["film", "review", &folder]).stderr.contains("film render"), "there is nothing to review yet");
    assert!(next(&ok_json(&["film", "status", &folder])).ends_with("--draft"), "a rough cut comes first");
    let made = ok_json(&["film", "render", &folder]);
    assert_eq!(made["pictures"], json!({ "canvas": 1, "image": 1, "footage": 1, "color": 1 }));
    assert_eq!(made["faults"], json!([]));
    near(made["made"]["duration"].as_f64().unwrap(), 6.1, 0.1);
    assert_eq!(made["made"]["width"], 320);
    let film_file = at(&folder, "film.mp4");
    // The movie file it wrote is one the movie area takes.
    assert_eq!(ok_json(&["movie", "validate", &at(&folder, ".joedit-movie.json")])["ok"], true);
    // The film's grade is the movie's look, leaning to the film's own ground and light.
    let movie: Value = serde_json::from_str(&fs::read_to_string(at(&folder, ".joedit-movie.json")).unwrap()).unwrap();
    assert_eq!(movie["look"], json!({ "name": "film-print", "strength": 0.8, "palette": { "shadows": "#101820", "highlights": "#F2B46A" } }));
    // The text is in the last shot, on the palette's ground.
    frame_at(&film_file, 5.5, &file("film-end.png"));
    assert!(mean(&file("film-end.png"), Some("50x12+135+84")) > mean(&file("film-end.png"), Some("50x12+135+10")) + 0.1);

    let review = ok_json(&["film", "review", &folder]);
    assert_eq!(review["counts"]["P0"], 0, "{review}");
    assert!(review["events"].as_array().unwrap().iter().all(|e| e["happened"] == true), "{}", review["events"]);
    for picture in ["shots", "cuts", "phone", "timeline"] {
        assert!(Path::new(review["look"][picture].as_str().unwrap()).is_file(), "{picture}");
    }
    assert!(review.get("passed").is_none());
    assert_eq!(review["questions"].as_array().unwrap().len(), 5);
    assert!(next(&review).contains("deliver"));

    // The lamp no longer comes on: the film is out of date, and the next review sees what is missing.
    fs::write(at(&folder, "lamp.mjs"), LAMP.replace("info.data.events.on", "99")).unwrap();
    assert!(codes(&ok_json(&["film", "review", &folder])).contains(&"film-out-of-date".into()));
    ok_json(&["film", "render", &folder]);
    let review = ok_json(&["film", "review", &folder]);
    assert_eq!(review["round"], 2);
    let missed = review["faults"].as_array().unwrap().iter().find(|f| f["code"] == "event-missed").expect("the light is missed");
    assert_eq!((missed["shot"].as_str(), missed["level"].as_str()), (Some("dark"), Some("P0")));
    assert_eq!(review["before"]["worse"], true);
    for kept in ["film.json", "film.mp4"] {
        assert!(Path::new(&at(&folder, "review/round-1")).join(kept).is_file(), "the better version is kept");
    }
}

// Two plain shots, rendered at once: what is on them does not matter.
fn two_colors() -> Value {
    json!({ "idea": "x", "shape": "320x180", "shots": [
        { "id": "one", "see": "Red", "color": "#FF0000", "duration": 0.8 },
        { "id": "two", "see": "Blue", "color": "#0000FF", "duration": 0.8 }
    ] })
}

#[test]
fn render_leaves_the_agents_own_files_alone() {
    let mut film = two_colors();
    film["captions"] = json!(true);
    film["shots"][0] = json!({ "id": "one", "see": "Bars", "video": "film.mp4", "duration": 0.8 });
    let folder = film_folder("film-own-files", &film);
    fs::create_dir_all(at(&folder, "sound")).unwrap();
    for name in ["movie.json", ".last-frame.json", "sound/words.json"] {
        fs::write(at(&folder, name), "mine").unwrap();
    }
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=320x180:r=24:d=1", "-pix_fmt", "yuv420p", &at(&folder, "film.mp4")]);
    let footage = fs::read(at(&folder, "film.mp4")).unwrap();
    assert!(cli(&["film", "render", &folder]).stderr.contains("another name"), "the film would replace its own footage");
    ok_json(&["film", "render", &folder, &at(&folder, "out.mp4")]);
    assert_eq!(fs::read(at(&folder, "film.mp4")).unwrap(), footage);
    for name in ["movie.json", ".last-frame.json", "sound/words.json"] {
        assert_eq!(fs::read_to_string(at(&folder, name)).unwrap(), "mine", "{name}");
    }
}

#[test]
fn footage_with_a_very_long_path_is_not_replaced() {
    if cfg!(windows) {
        return skip("ffmpeg opens no paths this long on Windows");
    }
    let folder = film_folder("film-long-path", &two_colors());
    let deep = at(&folder, &["a".repeat(120), "b".repeat(120), "c".repeat(120)].join("/"));
    fs::create_dir_all(&deep).unwrap();
    let footage = at(&deep, "bars.mp4");
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=320x180:r=24:d=1", "-pix_fmt", "yuv420p", &footage]);
    let mut film = two_colors();
    film["shots"][0] = json!({ "id": "one", "see": "Bars", "video": footage, "duration": 0.8 });
    write(&folder, &film);
    let before = fs::read(&footage).unwrap();
    assert!(cli(&["film", "render", &folder, &footage]).stderr.contains("another name"));
    assert_eq!(fs::read(&footage).unwrap(), before);
}

#[test]
fn a_review_measures_the_plan_that_was_rendered() {
    // The color never changes, so its event is missed.
    let mut film = two_colors();
    film["shots"][0]["events"] = json!([{ "id": "flash", "at": 0.3, "expect": "changes" }]);
    let folder = film_folder("film-event-back", &film);
    ok_json(&["film", "render", &folder]);
    assert!(codes(&ok_json(&["film", "review", &folder])).contains(&"event-missed".into()));
    // Taken out of film.json without a new render, it is still missed in this film.
    write(&folder, &two_colors());
    let review = ok_json(&["film", "review", &folder]);
    assert!(codes(&review).contains(&"event-missed".into()) && codes(&review).contains(&"film-out-of-date".into()), "{review}");
    write(&folder, &film);
    let status = value(film::status(&folder, &bare()).unwrap());
    assert_eq!((status["render"]["current"].as_bool(), status["reviews"][0]["P0"].as_u64()), (Some(true), Some(1)), "{status}");
    // The plan of the render is gone and film.json is another one: there is nothing to measure against.
    let plan = fs::read_dir(at(&folder, ".joedit-cache")).unwrap().flatten().find(|f| f.file_name().to_string_lossy().starts_with("plan-")).unwrap();
    fs::remove_file(plan.path()).unwrap();
    ok_json(&["film", "review", &folder]);
    write(&folder, &two_colors());
    assert!(cli(&["film", "review", &folder]).stderr.contains("Render it again"));
}

#[test]
fn a_film_of_one_frame_with_an_event_at_the_edge_is_reviewed() {
    let mut film = two_colors();
    film["shots"] = json!([{ "id": "one", "see": "Red", "color": "#FF0000", "duration": 0.04, "events": [{ "id": "edge", "at": 0, "expect": "still", "region": [0.9999, 0, 0.0001, 1] }] }]);
    let folder = film_folder("film-one-frame", &film);
    ok_json(&["film", "render", &folder]);
    let review = ok_json(&["film", "review", &folder]);
    assert_eq!(review["events"].as_array().unwrap().len(), 1, "{review}");
    // A region that starts where the frame ends holds no picture.
    film["shots"][0]["events"][0]["region"] = json!([1, 0, 0.0005, 1]);
    write(&folder, &film);
    assert!(codes(&check(&folder)).contains(&"wrong-value".into()));
}

#[test]
fn a_review_keeps_the_film_and_its_plan_as_they_were() {
    let folder = film_folder("film-rounds", &two_colors());
    // The film is rendered into the folder of the round that will review it.
    let output = at(&folder, "review/round-1/film.mp4");
    ok_json(&["film", "render", &folder, &output]);
    let film = fs::read(&output).unwrap();
    // The plan changes before the review: the round keeps the one that was rendered.
    let mut changed = two_colors();
    changed["idea"] = json!("another");
    write(&folder, &changed);
    let review = ok_json(&["film", "review", &folder]);
    assert!(codes(&review).contains(&"film-out-of-date".into()));
    assert_eq!(fs::read(&output).unwrap(), film, "the film itself is still there");
    let round = |name: &str| at(&folder, &format!("review/round-1/{name}"));
    let kept: Value = serde_json::from_str(&fs::read_to_string(round("film.json")).unwrap()).unwrap();
    assert_eq!(kept["idea"], "x");
    // The kept film is a file of its own: a change to the film is not a change to it.
    let mut open = fs::OpenOptions::new().append(true).open(&output).unwrap();
    std::io::Write::write_all(&mut open, b"more").unwrap();
    drop(open);
    assert_eq!(fs::read(round("film-kept.mp4")).unwrap(), film);
}

#[test]
fn a_replaced_file_is_not_current_or_reviewed() {
    let mut film = two_colors();
    film["shots"][0] = json!({ "id": "one", "see": "A picture", "move": "locked", "duration": 0.8 });
    let folder = film_folder("film-replaced", &film);
    draw(&file("first.png"), 0x20_90_40_00, 320, 180);
    film::pick(&folder, "one", &file("first.png"), "mine", &bare()).unwrap();
    let render = || value(film::status(&folder, &bare()).unwrap())["render"].clone();
    let look = |render: &Value| (render["current"] == true, render["reviewed"] == true);
    ok_json(&["film", "render", &folder]);
    ok_json(&["film", "review", &folder]);
    assert_eq!(look(&render()), (true, true));
    // Another picture under the approved still's name.
    let still = fs::read(at(&folder, "stills/one-1.png")).unwrap();
    draw(&at(&folder, "stills/one-1.png"), 0x90_10_70_00, 320, 180);
    assert_eq!(look(&render()), (false, true));
    fs::write(at(&folder, "stills/one-1.png"), still).unwrap();
    assert_eq!(look(&render()), (true, true));
    // Another film under the rendered one's name.
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=320x180:r=24:d=1.6", "-pix_fmt", "yuv420p", &at(&folder, "film.mp4")]);
    assert_eq!(look(&render()), (false, false));
    let review = ok_json(&["film", "review", &folder]);
    assert!(codes(&review).contains(&"film-out-of-date".into()));
    assert_eq!(review["round"], 2, "it is not the film of round 1");
    assert_eq!(look(&render()), (false, false));
}

#[test]
fn a_render_that_ends_during_a_review_is_not_reviewed() {
    let folder = film_folder("film-race-pick", &two_colors());
    ok_json(&["film", "render", &folder]);
    let engines = Engines {
        review_cut: |video, _, place| {
            // Beside the review, the film is rendered again.
            let folder = Path::new(place).parent().unwrap().parent().unwrap().to_string_lossy().into_owned();
            ok_json(&["film", "render", &folder]);
            assert!(Path::new(video).is_file());
            Ok(json!({ "pictures": {}, "faults": [], "unseen": [] }))
        },
        ..studio()
    };
    let refused = film::review(&folder, &engines).unwrap_err().to_string();
    assert!(refused.contains("rendered again") && refused.contains("film review"), "{refused}");
    let status = value(film::status(&folder, &studio()).unwrap());
    assert_eq!((status["render"]["current"].as_bool(), status["render"]["reviewed"].as_bool()), (Some(true), Some(false)));
    assert!(status.get("reviews").is_none() && !Path::new(&at(&folder, "review/round-1/findings.json")).exists());
    assert!(next(&status).contains("film review"));
}

#[test]
fn a_takes_p0_is_in_the_films_review_unless_it_was_cut_away() {
    let mut film = bakery();
    film["shots"][0]["duration"] = json!(1.2);
    let folder = film_folder("film-take-p0", &film);
    // The take has a cut nobody asked for, 0.7 s in.
    let engines = Engines {
        review_clip: |_, _| Ok(json!({ "faults": [{ "code": "unasked-cut", "level": "P0", "at": [0.7, 0.7], "evidence": "the picture becomes another one at 0.7 s", "fix": "make another take" }], "unseen": [] })),
        ..studio()
    };
    let slap = ["slap".to_string()];
    film::stills(&folder, &slap, 1, &engines).unwrap();
    film::pick(&folder, "slap", "still-1", "good", &engines).unwrap();
    film::shoot(&folder, &slap, 1, &engines).unwrap();
    film::pick(&folder, "slap", "clip-1", "good", &engines).unwrap();
    let cuts = || -> Vec<Value> {
        ok_json(&["film", "render", &folder]);
        ok_json(&["film", "review", &folder])["faults"].as_array().unwrap().iter().filter(|f| f["code"] == "unasked-cut").cloned().collect()
    };
    let found = cuts();
    assert_eq!((found.len(), found[0]["shot"].as_str(), found[0]["level"].as_str()), (1, Some("slap"), Some("P0")), "{found:?}");
    near(found[0]["at"].as_f64().unwrap(), 0.5, 0.06); // the film leaves out the clip's first 0.2 s
    // Short enough to end before it: it is not in the film.
    film["shots"][0]["duration"] = json!(0.4);
    write(&folder, &film);
    assert_eq!(cuts(), Vec::<Value>::new());
}

#[test]
fn a_shot_with_no_picture_is_a_card_that_review_reports() {
    let mut film = bakery();
    film["shots"][1] = json!({ "id": "fire", "beat": "work", "from": "slap", "see": "The same table, still", "duration": 1 });
    let folder = film_folder("film-cards", &film);
    draw(&file("table.png"), 5, 320, 180);
    film::pick(&folder, "slap", &file("table.png"), "it is the table", &bare()).unwrap();
    let made = ok_json(&["film", "render", &folder, "--draft"]);
    assert_eq!(made["pictures"], json!({ "still": 1, "continued": 1, "card": 1 }));
    let card = made["faults"].as_array().unwrap().iter().find(|f| f["code"] == "card-in-film").expect("the card is said");
    assert_eq!((card["shot"].as_str(), card["level"].as_str()), (Some("door"), Some("P0")));
    assert!(made["output"].as_str().unwrap().ends_with("draft.mp4"), "a draft does not replace the film");
    let review = ok_json(&["film", "review", &folder]);
    assert_eq!(review["counts"]["P0"], 1);
    // The rest of the plan is broken: render says so before any work.
    film["shots"][0]["durration"] = json!(1);
    write(&folder, &film);
    assert!(cli(&["film", "render", &folder]).stderr.contains("duration"));
}

#[test]
fn footage_is_not_shown_past_its_to_under_a_transition() {
    let red_then_lime = "color=red:s=320x180:r=24:d=1[a];color=lime:s=320x180:r=24:d=2[b];[a][b]concat=n=2,format=yuv420p";
    let film = json!({ "idea": "x", "shape": "320x180", "shots": [
        { "id": "one", "see": "Red", "video": "two.mp4", "from": 0, "to": 0.9 },
        { "id": "two", "see": "Blue", "color": "#0000FF", "duration": 2, "cut": "dissolve" }
    ] });
    let folder = film_folder("film-to", &film);
    run_ffmpeg(&["-loglevel", "error", "-y", "-filter_complex", red_then_lime, &at(&folder, "two.mp4")]);
    assert!(!codes(&check(&folder)).contains(&"footage-short".into()));
    ok_json(&["film", "render", &folder]);
    // The dissolve goes from 0.9 to 1.26 s: the footage's green starts at 1 s and must not be in it.
    for time in [1.0, 1.08, 1.16] {
        frame_at(&at(&folder, "film.mp4"), time, &file("film-to.png"));
        let color = rgba(&file("film-to.png"), Some("1x1+160+90"));
        assert!(color[1] < 40, "at {time} s: {color:?}");
    }
    // More than `from` to `to` is asked for: the plan is told.
    let mut longer = film.clone();
    longer["shots"][0]["duration"] = json!(1.5);
    write(&folder, &longer);
    assert!(codes(&check(&folder)).contains(&"footage-short".into()));
}

#[test]
fn a_generated_shot_gets_its_own_sound_from_words() {
    let mut film = bakery();
    film["shots"] = json!([
        { "id": "slap", "beat": "hook", "place": "kitchen", "see": "Hands slam dough", "action": "the dough lands", "volume": 0.5, "duration": 1.2 },
        { "id": "door", "beat": "payoff", "place": "street", "see": "A door opens", "prompt": { "clip": "The door swings in. Sound: a shop bell rings" }, "duration": 1.6 },
        { "id": "quiet", "beat": "ask", "place": "street", "see": "A sign", "action": "it swings", "duration": 1.2 }
    ]);
    let folder = film_folder("film-own-sound", &film);
    // Nothing here makes sounds: the two that ask for one are named, with their words, and the third is not.
    let missing = |folder: &str| -> Vec<String> {
        let made = value(film::render(folder, "", true, &Engines { can_picture: nothing, can_sound: nothing, ..studio() }).unwrap());
        made["faults"].as_array().unwrap().iter().filter(|f| f["code"] == "sound-missing").map(|f| f["evidence"].as_str().unwrap().to_string()).collect()
    };
    assert_eq!(missing(&folder), ["nothing here can make \"the dough lands\"", "nothing here can make \"a shop bell rings\""]);
    // The clip itself is asked for silent, without the words about sound.
    let engines = studio();
    film::stills(&folder, &["door".into()], 1, &engines).unwrap();
    film::pick(&folder, "door", "still-1", "good", &engines).unwrap();
    film::shoot(&folder, &["door".into()], 1, &engines).unwrap();
    assert_eq!(state(&folder)["shots"]["door"]["clips"][0]["prompt"], "The door swings in.");
}

#[test]
fn music_comes_in_with_its_shot_and_words_stack_where_they_are_put() {
    let mut film = bakery();
    film["sound"] = json!({ "music": { "file": "song.wav", "in": "fire" } });
    film["shots"][2]["text"] = json!([{ "words": "Miller", "size": 0.2, "place": [0.1, 0.3] }, { "words": "Open from five", "size": 0.08, "place": [0.1, 0.55] }]);
    let folder = film_folder("film-music-in", &film);
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=220:duration=9", &at(&folder, "song.wav")]);
    assert!(codes(&check(&folder)).iter().all(|code| code != "wrong-value" && code != "unknown-field"));
    film::render(&folder, "", true, &studio()).unwrap();
    let movie: Value = serde_json::from_str(&std::fs::read_to_string(at(&folder, ".joedit-movie.json")).unwrap()).unwrap();
    let music = &movie["audio"][0];
    near(music["at"].as_f64().unwrap(), 1.2, 0.05);
    near(music["from"].as_f64().unwrap(), 0.0, 0.001); // on its first note
    let layers = movie["scenes"][2]["layers"].as_array().unwrap();
    let left = |n: usize| layers[n]["x"].as_f64().unwrap();
    assert!(left(0) > 0.1 && left(0) < 0.5 && layers[0]["y"].as_f64() < layers[1]["y"].as_f64(), "{layers:?}");
    // Words put past the edge are said before anything is rendered.
    film["shots"][2]["text"] = json!({ "words": "Miller Street Bakery", "place": [0.9, 0.3] });
    write(&folder, &film);
    assert!(codes(&check(&folder)).contains(&"wrong-value".into()));
}

#[test]
fn a_track_that_is_an_effect_does_not_turn_the_music_down() {
    setup();
    let folder = file("film-role");
    fs::create_dir_all(&folder).unwrap();
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=220:duration=5", &at(&folder, "music.wav")]);
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=3000:duration=1.5", &at(&folder, "over.wav")]);
    // How much quieter the music is under the other sound, in dB.
    let dip = |role: &str| {
        let movie = json!({ "size": "64x64", "scenes": [{ "color": "red", "duration": 5 }], "audio": [{ "file": "music.wav", "duck": true }, { "file": "over.wav", "at": 1.5, "role": role }] });
        fs::write(at(&folder, "movie.json"), movie.to_string()).unwrap();
        let output = at(&folder, &format!("{role}.wav"));
        ok(&["movie", "render", &at(&folder, "movie.json"), &output]);
        let low = |from: &str| {
            let part = at(&folder, "part.wav");
            run_ffmpeg(&["-loglevel", "error", "-y", "-ss", from, "-t", "0.6", "-i", &output, "-af", "lowpass=f=500,lowpass=f=500,lowpass=f=500", &part]);
            loudness(&part, 0.0)
        };
        low("4.2") - low("2.2")
    };
    assert!(dip("effect").abs() < 1.5);
    assert!(dip("voice") > 4.0);
    fs::write(at(&folder, "movie.json"), json!({ "scenes": [{ "color": "red" }], "audio": [{ "file": "over.wav", "role": "noise" }] }).to_string()).unwrap();
    assert!(cli(&["movie", "render", &at(&folder, "movie.json"), &at(&folder, "x.mp4")]).stderr.contains("role"));
}

#[test]
fn a_grade_that_is_not_one_is_a_fault_with_the_looks_there_are() {
    let mut film = bakery();
    for (grade, says) in [(json!("sepia"), "unknown look"), (json!({ "name": "film-print", "exposure": 12 }), "exposure"), (json!({ "sparkle": 1 }), "a grade is")] {
        film["look"]["grade"] = grade;
        let answer = check(&film_folder("film-grade", &film));
        let fault = answer["faults"].as_array().unwrap().iter().find(|f| f["path"] == "/look/grade").expect("no fault");
        assert!(fault["evidence"].as_str().unwrap().contains(says) && fault["fix"].as_str().unwrap().contains("film-print"), "{fault}");
    }
    film["look"]["grade"] = json!("film-portrait");
    assert!(!check(&film_folder("film-grade", &film))["faults"].as_array().unwrap().iter().any(|f| f["path"] == "/look/grade"));
}
