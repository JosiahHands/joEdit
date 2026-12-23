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

// ---------- stills, shoot and pick ----------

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
    for part in ["35mm film photograph", "Loaves swell in the oven", "a narrow bakery kitchen", "one warm lamp", "Image 1 shows the kitchen", "Without logos"] {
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
    for (name, medium, finish) in [("photographed", "35mm film photograph", "default"), ("drawn", "ink and watercolour illustration", "fast")] {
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
        "look": { "palette": { "ground": "#101820", "light": "#F2B46A", "ink": "#FFF6E8" } },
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
    assert_eq!(ok_json(&["movie", "validate", &at(&folder, "movie.json")])["ok"], true);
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
fn music_comes_in_with_its_shot_and_words_stack_where_they_are_put() {
    let mut film = bakery();
    film["sound"] = json!({ "music": { "file": "song.wav", "in": "fire" } });
    film["shots"][2]["text"] = json!([{ "words": "Miller", "size": 0.2, "place": [0.1, 0.3] }, { "words": "Open from five", "size": 0.08, "place": [0.1, 0.55] }]);
    let folder = film_folder("film-music-in", &film);
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=220:duration=9", &at(&folder, "song.wav")]);
    assert!(codes(&check(&folder)).iter().all(|code| code != "wrong-value" && code != "unknown-field"));
    film::render(&folder, "", true, &studio()).unwrap();
    let movie: Value = serde_json::from_str(&std::fs::read_to_string(at(&folder, "movie.json")).unwrap()).unwrap();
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
