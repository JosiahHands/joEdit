//! The `joedit` program: one entry point, JSON answers, flag checking, in-place edits, help, doctor, jobs,
//! check, install and update; and the packs and installs. Run with: cargo test --test joedit

mod common;

use common::*;
use joedit::core::shared::{ASSETS, is_asset_installed, is_newer_version};
use std::fs;

// ---------- joedit ----------

#[test]
fn runs_every_area_through_one_entry_point() {
    setup();
    let result = ok_json(&["video", "info", &file("in.mp4")]);
    assert_eq!(result["width"], 320);
    ok(&["picture", "grayscale", &file("in.png"), &file("gray2.png")]);
    assert!(fs::metadata(file("gray2.png")).is_ok());
}

#[test]
fn every_edit_prints_json_with_the_output_path_and_what_was_made() {
    setup();
    let result = ok_json(&["sound", "volume", &file("sound.mp3"), &file("louder2.mp3"), "--factor", "2"]);
    assert_eq!(result["output"], file("louder2.mp3"));
    near(result["made"]["duration"].as_f64().unwrap(), 5.0, 0.15);
    assert_eq!(result["made"]["hasAudio"], true);
    assert!(regex::Regex::new(r"^\d+(\.\d)? (KB|MB)$").unwrap().is_match(result["made"]["size"].as_str().unwrap()));
    let still = ok_json(&["picture", "resize", &file("in.png"), &file("half.png"), "--width", "200"]);
    assert_eq!((still["made"]["width"].as_u64(), still["made"]["height"].as_u64()), (Some(200), Some(150)));
}

#[test]
fn a_mistyped_flag_is_refused_with_a_suggestion_never_ignored() {
    setup();
    let result = cli(&["video", "grade", &file("in.mp4"), &file("x.mp4"), "--look", "noir", "--strenght", "0.5"]);
    assert_eq!(result.code, 1);
    assert!(result.stderr.contains("Unknown flag --strenght. Did you mean --strength?"), "{}", result.stderr);
}

#[test]
fn name_equals_value_works_like_name_value() {
    setup();
    let result = ok_json(&["picture", "resize", &file("in.png"), &file("eq.png"), "--width=100"]);
    assert_eq!(result["made"]["width"], 100);
}

#[test]
fn missing_output_folders_are_created() {
    setup();
    ok(&["picture", "resize", &file("in.png"), &file("new/deeper/small.png"), "--width", "50"]);
    assert!(fs::metadata(file("new/deeper/small.png")).is_ok());
}

#[test]
fn a_file_can_be_edited_in_place() {
    setup();
    fs::copy(file("in.mp4"), file("inplace.mp4")).unwrap();
    let result = ok_json(&["video", "trim", &file("inplace.mp4"), &file("inplace.mp4"), "--start", "0", "--end", "1"]);
    near(result["made"]["duration"].as_f64().unwrap(), 1.0, 0.15);
    near(joedit::areas::video::info(&file("inplace.mp4")).unwrap().duration, 1.0, 0.15);
    // The same file written another way ("sub/../inplace.mp4") is still an in-place edit, never a half-read input.
    fs::create_dir_all(file("sub")).unwrap();
    let other_way = format!("{}/sub/../inplace.mp4", file("").trim_end_matches(['/', '\\']));
    let result = ok_json(&["video", "trim", &file("inplace.mp4"), &other_way, "--start", "0", "--end", "0.5"]);
    near(result["made"]["duration"].as_f64().unwrap(), 0.5, 0.15);
}

#[test]
fn help_shows_a_commands_usage() {
    assert!(ok(&["video", "trim", "--help"]).contains("Usage: trim <input> <output> --start"));
}

#[test]
fn wrong_areas_and_typos_point_to_the_right_command() {
    assert!(cli(&["video", "sheet", "a.mp4", "b.png"]).stderr.contains("joedit look sheet"));
    assert!(cli(&["trim"]).stderr.contains("joedit video trim"));
    assert!(cli(&["video", "trimm"]).stderr.contains("Did you mean \"trim\"?"));
    assert!(cli(&["vidoe"]).stderr.contains("Did you mean \"video\"?"));
}

#[test]
fn help_lists_every_area_and_unknown_names_fail() {
    let help = ok(&[]);
    for area in ["picture", "video", "sound", "look", "listen", "doctor", "check"] {
        assert!(help.contains(area), "{area} is missing");
    }
    assert_eq!(cli(&["dance"]).code, 1);
}

#[test]
fn doctor_reports_the_tools_and_machine() {
    let result = ok_json(&["doctor"]);
    assert_eq!(result["ready"], true, "{result}");
    assert!(result["tools"].as_array().unwrap().iter().any(|t| t["name"] == "ffmpeg" && t["found"] == true));
    let machine = &result["machine"];
    assert!(machine["cores"].as_u64().unwrap() > 0);
    // Memory decides which AI settings fit: RAM, GPU memory (0 without a GPU) and free disk are reported.
    assert!(machine["memoryGB"].as_f64().unwrap() > 0.0 && machine["gpuMemoryGB"].as_f64().unwrap() >= 0.0 && machine["diskFreeGB"].as_f64().unwrap() > 0.0, "{machine}");
    assert!(result["packs"].is_array());
}

#[test]
fn background_runs_any_command_as_a_job_that_jobs_wait_answers() {
    setup();
    let started = ok_json(&["picture", "info", &file("in.png"), "--background"]);
    let id = started["job"].as_str().unwrap().to_string();
    assert!(regex::Regex::new(r"^\d{4}-\d\d-\d\d-\w+$").unwrap().is_match(&id), "{id}");
    let job = ok_json(&["jobs", "wait", &id, "--timeout", "60"])["job"].clone();
    assert_eq!(job["state"], "done", "{job}");
    assert_eq!((job["result"]["width"].as_u64(), job["result"]["height"].as_u64()), (Some(400), Some(300)));
    assert!(ok_json(&["jobs", "list"])["jobs"].as_array().unwrap().iter().any(|j| j["id"] == id.as_str()));
    // A failing command is a failed job, with the reason.
    let failing = ok_json(&["picture", "info", &file("missing.png"), "--background"]);
    let failed = ok_json(&["jobs", "wait", failing["job"].as_str().unwrap(), "--timeout", "60"])["job"].clone();
    assert_eq!(failed["state"], "failed");
    assert!(failed["error"].as_str().unwrap().to_lowercase().contains("not found"), "{failed}");
    assert_eq!(cli(&["jobs", "wait", "no-such-job"]).code, 1);
}

#[test]
fn check_finds_black_frames_and_suggests_the_exact_trim() {
    setup();
    let result = ok_json(&["check", &file("blackstart.mp4")]);
    assert_eq!(result["passed"], false);
    let black = result["problems"].as_array().unwrap().iter().find(|p| p["problem"] == "black picture").expect("black picture not found");
    assert!(regex::Regex::new(r"video trim .* --start 1\.5").unwrap().is_match(black["fix"].as_str().unwrap()), "{black}");
}

#[test]
#[ignore = "needs the graphics area (graphics title)"]
fn check_does_not_call_a_title_on_a_dark_card_black() {
    ok(&["graphics", "title", &file("dark-title.mp4"), "--text", "Hi", "--duration", "2", "--width", "640", "--height", "360"]);
    let result = ok_json(&["check", &file("dark-title.mp4")]);
    let black = result["problems"].as_array().unwrap().iter().filter(|p| p["problem"] == "black picture").count();
    assert_eq!(black, 0, "{}", result["problems"]);
}

#[test]
fn check_passes_a_clean_normalized_video() {
    setup();
    ok(&["sound", "normalize", &file("in.mp4"), &file("normal.wav")]);
    ok(&["video", "add-audio", &file("in.mp4"), &file("clean.mp4"), "--audio", &file("normal.wav")]);
    let result = ok_json(&["check", &file("clean.mp4")]);
    assert_eq!(result["passed"], true, "{}", result["problems"]);
}

#[test]
fn install_rejects_unknown_names_and_lists_what_there_is() {
    let result = cli(&["install", "nope"]);
    assert_eq!(result.code, 1);
    assert!(regex::Regex::new(r"AI models: .*whisper.*Assets: .*Packs: .*song").unwrap().is_match(&result.stderr), "{}", result.stderr);
}

#[test]
fn every_command_of_every_area_is_reachable_through_joedit() {
    use joedit::areas::*;
    let help = ok(&[]);
    let areas = [
        ("picture", picture::commands()),
        ("video", video::commands()),
        ("sound", sound::commands()),
        ("look", look::commands()),
        ("listen", listen::commands()),
        ("graphics", graphics::commands()),
        ("fx", fx::commands()),
        ("movie", movie::commands()),
        ("voice", voice::commands()),
        ("music", music::commands()),
        ("3d", three_d::commands()),
    ];
    for (area, commands) in areas {
        for (name, command) in commands {
            assert!(help.contains(&format!("  {area} {}", command.usage)), "{area} {name} is missing from joedit");
        }
    }
}

#[test]
fn update_compares_versions() {
    assert!(is_newer_version("2.3.0", "2.2.1"));
    assert!(is_newer_version("v2.10.0", "2.9.3"));
    assert!(is_newer_version("3.0", "2.99.99"));
    assert!(!is_newer_version("2.2.1", "2.2.1"));
    assert!(!is_newer_version("v2.2.0", "2.2.1"));
    assert!(!is_newer_version("2.2.1-beta", "2.2.1"));
}

#[test]
fn update_refuses_a_source_checkout() {
    // lib/ has a Cargo.toml: it is updated with git, never by downloading a release over it (no network needed).
    for args in [&["update"][..], &["update", "--check"][..]] {
        let result = cli(args);
        assert_eq!(result.code, 1);
        assert!(result.stderr.contains("This is a source checkout: update with `git pull` and `cargo build --release`."), "{}", result.stderr);
    }
}

// ---------- packs and installs ----------

#[test]
#[ignore = "needs the music area (music compose)"]
fn a_drums_only_score_exports_to_audio_with_the_default_master() {
    if !has_asset("instruments") {
        return skip("instruments asset missing");
    }
    setup();
    fs::write(file("drums-only.json"), r#"{"tempo": 120, "bars": 2, "drums": {"style": "rock"}}"#).unwrap();
    ok(&["music", "compose", &file("drums-only.json"), &file("drums-only.wav")]);
    near(joedit::areas::sound::info(&file("drums-only.wav")).unwrap().duration, 5.5, 0.6);
}

#[test]
fn an_asset_counts_as_installed_only_when_its_install_finished() {
    let folder = ASSETS.join("test-unfinished");
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("big.zip.part"), "half a download").unwrap();
    let unfinished = is_asset_installed("test-unfinished");
    fs::write(folder.join(".installed"), "done").unwrap();
    let finished = is_asset_installed("test-unfinished");
    let _ = fs::remove_dir_all(&folder);
    assert!(!unfinished);
    assert!(finished);
}

// Any installed pack's Python (the GPU lock test only needs joedit_pack.py).
fn any_python() -> Option<String> {
    ["song", "stems", "image", "clone", "videogen"].into_iter().find_map(pack_python)
}

#[test]
fn only_one_worker_holds_the_gpu_even_when_the_last_holder_crashed() {
    let Some(py) = any_python() else { return skip("no pack installed (needs a pack's Python)") };
    fs::create_dir_all(&*DIR).unwrap();
    fs::write(
        file("gpu-worker.py"),
        r#"
import os, sys, time
sys.path.insert(0, os.path.join(os.environ["JOEDIT_LIB"], "packs"))
import joedit_pack
joedit_pack.GPU_LOCK = sys.argv[1]
joedit_pack._take_gpu(lambda *a, **k: None)
with open(sys.argv[2], "a") as log: log.write("start\n")
time.sleep(0.3)
with open(sys.argv[2], "a") as log: log.write("end\n")
if sys.argv[3] == "crash": os._exit(1)  # ends without letting go, like a crash
joedit_pack._free_gpu()
"#,
    )
    .unwrap();
    // Four workers at once, after a crash left a lock naming a program that is gone; two of them crash too.
    let script = format!(
        r#"
import os, subprocess, sys
lock, log = {}, {}
open(lock, "w").write("999999")
workers = [subprocess.Popen([sys.executable, {}, lock, log, how]) for how in ["crash", "ok", "crash", "ok"]]
try:
    for w in workers: w.wait(timeout=60)
except subprocess.TimeoutExpired:
    for w in workers: w.kill()
    sys.exit("the workers waited for the GPU for ever")
lines = open(log).read().split()
print(lines)
sys.exit(0 if lines == ["start", "end"] * 4 else 1)
"#,
        quoted(&file("gpu-test.lock")),
        quoted(&file("gpu-test.log")),
        quoted(&file("gpu-worker.py"))
    );
    let (code, out) = python(&py, "gpu-race.py", &script);
    assert_eq!(code, 0, "{out}");
}

#[test]
fn a_cancelled_stem_separation_stops_and_writes_nothing() {
    let Some(py) = pack_python("stems").filter(|_| has_pack("stems")) else { return skip("stems pack not installed") };
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=220:duration=12", "-ac", "2", "-ar", "44100", &file("stems-in.wav")]);
    let script = format!(
        r#"
import os, sys
sys.path.insert(0, os.path.join(os.environ["JOEDIT_LIB"], "packs", "stems"))
import run, joedit_pack
folder = {}
args = run.parser.parse_args([{}, folder])
def progress(step=None, total=None, phase=None):
    if step is not None:  # cancelled while Demucs is working through the song
        raise joedit_pack.Cancelled()
try:
    run.make({{}}, args, progress)
    print("finished anyway")
except joedit_pack.Cancelled:
    print("cancelled; wrote files:", os.path.exists(folder))
"#,
        quoted(&file("stems-cancelled")),
        quoted(&file("stems-in.wav"))
    );
    let (code, out) = python(&py, "stems-cancel.py", &script);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("cancelled; wrote files: False"), "{out}");
}

#[test]
fn install_song_downloads_the_main_models_before_loading_them() {
    let Some(py) = pack_python("song") else { return skip("song pack not installed") };
    fs::create_dir_all(&*DIR).unwrap();
    // No network, no models: the downloader and the loading are stood in for, to see what install does in which order.
    let script = r#"
import os, sys
sys.path.insert(0, os.path.join(os.environ["JOEDIT_LIB"], "packs", "song"))
import run
import acestep.model_downloader as downloader
calls = []
for found in [False, True]:
    calls.clear()
    downloader.ensure_main_model = lambda folder, found=found: (calls.append("main"), (found, "offline"))[1]
    run.load = lambda downloading=False: calls.append("load")
    try:
        run.download()
    except SystemExit as error:
        calls.append("stopped")
    print(found, calls)
"#;
    let (code, out) = python(&py, "song-install.py", script);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("False ['main', 'stopped']"), "{out}");
    assert!(out.contains("True ['main', 'load']"), "{out}");
}
