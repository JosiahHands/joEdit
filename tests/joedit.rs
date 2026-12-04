//! The `joedit` program: one entry point, JSON answers, flag checking, in-place edits, help, doctor, jobs,
//! check, install and update; and the packs and installs. Run with: cargo test --test joedit

mod common;

use common::*;
use joedit::core::shared::{ASSETS, arch, is_asset_installed, is_newer_version, marker_matches, platform, unpack_asset_zip};
use std::fs;
use std::io::Write;
use std::path::Path;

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
fn a_hard_link_to_the_input_is_an_in_place_edit_and_never_destroys_the_source() {
    setup();
    fs::copy(file("in.mp4"), file("linked.mp4")).unwrap();
    let _ = fs::remove_file(file("linked-too.mp4"));
    fs::hard_link(file("linked.mp4"), file("linked-too.mp4")).unwrap();
    let result = ok_json(&["video", "trim", &file("linked.mp4"), &file("linked-too.mp4"), "--start", "0", "--end", "1"]);
    // The whole first second was read (a truncated source gives a few frames at most).
    near(result["made"]["duration"].as_f64().unwrap(), 1.0, 0.15);
    near(joedit::areas::video::info(&file("linked-too.mp4")).unwrap().duration, 1.0, 0.15);
    // The other name still has the whole 3 second source: the edit made a new file instead of writing through the link.
    near(joedit::areas::video::info(&file("linked.mp4")).unwrap().duration, 3.0, 0.15);
}

#[test]
fn a_failed_command_leaves_no_broken_file_and_keeps_the_old_one() {
    setup();
    let folder = DIR.join("failing");
    fs::create_dir_all(&folder).unwrap();
    let out = path(&folder.join("faded.mp4"));
    // ffmpeg itself refuses the color, after the output was already opened.
    let failed = cli(&["video", "fade", &file("in.mp4"), &out, "--in", "1", "--color", "notacolor"]);
    assert_eq!(failed.code, 1, "{}", failed.stdout);
    assert!(!Path::new(&out).exists(), "a broken file was left");
    fs::write(&out, "an older file").unwrap();
    assert_eq!(cli(&["video", "fade", &file("in.mp4"), &out, "--in", "1", "--color", "notacolor"]).code, 1);
    assert_eq!(fs::read_to_string(&out).unwrap(), "an older file");
    let leftovers: Vec<String> = fs::read_dir(&folder).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with(".joedit-")).collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
    // A command that works still answers with the real name.
    let made = ok_json(&["video", "fade", &file("in.mp4"), &out, "--in", "1"]);
    assert_eq!(made["output"], out.as_str());
    assert!(made["made"]["duration"].as_f64().unwrap() > 2.5);
}

// A path as text.
fn path(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[test]
fn a_commands_own_background_color_is_not_taken_for_the_job_flag() {
    // 3d title has --background "#hex": with a value it is the color, and the command runs now (here it stops at the
    // missing brand file, before Blender is needed). Before, it became a job and the color was lost.
    let colored = cli(&["3d", "title", &file("t3d.png"), "--text", "Hi", "--background", "#FFFFFF", "--brand", &file("no-brand.json")]);
    assert_eq!(colored.code, 1, "{}", colored.stdout);
    assert!(colored.stderr.contains("no-brand.json"), "{}", colored.stderr);
    assert!(!colored.stdout.contains("\"job\""), "{}", colored.stdout);
    // A bare --background is still the job flag there, and the job keeps the command's own flags.
    let job = ok_json(&["3d", "title", &file("t3d.png"), "--text", "Hi", "--background", "#FFFFFF", "--brand", &file("no-brand.json"), "--background"]);
    let done = ok_json(&["jobs", "wait", job["job"].as_str().unwrap(), "--timeout", "60"])["job"].clone();
    assert_eq!(done["state"], "failed", "{done}");
    assert!(done["error"].as_str().unwrap().contains("no-brand.json"), "{done}");
    assert!(done["command"].as_str().unwrap().contains("--background #FFFFFF"), "{done}");
}

#[test]
fn cancelling_a_job_stops_the_programs_it_started() {
    setup();
    let folder = DIR.join("cancel");
    fs::create_dir_all(&folder).unwrap();
    let source = path(&folder.join("long.mp4"));
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=30:duration=20", "-c:v", "libx264", "-preset", "ultrafast", &source]);
    let out = path(&folder.join("huge-cancelled.mp4"));
    let job = ok_json(&["video", "resize", &source, &out, "--width", "3840", "--background"]);
    let id = job["job"].as_str().unwrap().to_string();
    // Its ffmpeg is working (it writes to a temporary name next to the output).
    assert!(wait_until(30.0, || !processes_with("huge-cancelled.mp4").is_empty()), "ffmpeg never started");
    let cancelled = ok_json(&["jobs", "cancel", &id])["job"].clone();
    assert_eq!(cancelled["state"], "cancelled", "{cancelled}");
    assert!(wait_until(5.0, || processes_with("huge-cancelled.mp4").is_empty()), "ffmpeg kept running after the job was cancelled");
    let leftovers: Vec<String> = fs::read_dir(&folder).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.contains("huge-cancelled")).collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

#[test]
fn check_finds_picture_and_sound_that_end_apart() {
    setup();
    // 2 seconds of picture with 4 seconds of sound.
    run_ffmpeg(&[
        "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc=size=160x120:rate=30:duration=2", "-f", "lavfi", "-i", "sine=frequency=300:duration=4",
        "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", &file("apart.mp4"),
    ]);
    let result = ok_json(&["check", &file("apart.mp4")]);
    let apart = result["problems"].as_array().unwrap().iter().find(|p| p["problem"].as_str().unwrap().contains("apart")).unwrap_or_else(|| panic!("{result}"));
    assert!(apart["fix"].as_str().unwrap().contains("--end 2"), "{apart}");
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

// ---------- pack workers, with a stand-in pack in a home of its own ----------

// A fake home with the stand-in image pack, or None (the test is skipped) when uv is missing.
fn home_with_fake_pack(name: &str) -> Option<std::path::PathBuf> {
    if !joedit::core::shared::has_program("uv") {
        skip("uv not installed");
        return None;
    }
    let home = fake_home(name);
    if fake_image_pack(&home).is_none() {
        skip("uv could not make a Python environment");
        return None;
    }
    Some(home)
}

// Idle workers of these tests leave after 20 seconds anyway.
const QUICK_IDLE: (&str, &str) = ("JOEDIT_WORKER_IDLE", "20");

#[test]
fn many_requests_at_once_share_one_worker_and_jobs_stop_stops_it() {
    let Some(home) = home_with_fake_pack("packs-many") else { return };
    let marker = path(&home.join("packs").join("image").join("run.py"));
    let runs: Vec<std::thread::JoinHandle<Run>> = (0..10)
        .map(|n| {
            let home = home.clone();
            std::thread::spawn(move || {
                let out = path(&home.join(format!("made-{n}.png")));
                cli_in(&home, &home, &["picture", "generate", &out, "--prompt", "a test", "--steps", "3"], &[QUICK_IDLE])
            })
        })
        .collect();
    for run in runs {
        let run = run.join().unwrap();
        assert_eq!(run.code, 0, "{}", run.stderr);
    }
    // One Python worker for the pack (uv, which starts it, is not counted).
    let workers = processes_with(&marker).into_iter().filter(|pid| python_process(*pid)).count();
    assert_eq!(workers, 1, "workers running: {workers}");
    let stopped = cli_in(&home, &home, &["jobs", "stop"], &[]);
    assert!(stopped.stdout.contains("image"), "{}", stopped.stdout);
    assert!(wait_until(10.0, || processes_with(&marker).is_empty()), "workers are still running after jobs stop");
}

// True if the program with this id is Python.
fn python_process(pid: u32) -> bool {
    let mut system = sysinfo::System::new();
    let pid = sysinfo::Pid::from_u32(pid);
    system.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[pid]), true);
    system.process(pid).is_some_and(|p| p.name().to_string_lossy().to_lowercase().contains("python"))
}

#[test]
fn a_warm_worker_works_in_the_folder_of_whoever_asked() {
    let Some(home) = home_with_fake_pack("packs-cwd") else { return };
    let (first, second) = (home.join("first"), home.join("second"));
    for folder in [&first, &second] {
        fs::create_dir_all(folder).unwrap();
        // A relative output, as people type it.
        let run = cli_in(&home, folder, &["picture", "generate", "out.png", "--prompt", "a test"], &[QUICK_IDLE]);
        assert_eq!(run.code, 0, "{}", run.stderr);
        assert!(folder.join("out.png").exists());
    }
    // The second request went to the same, still running worker, which wrote its relative file in the second folder.
    assert_eq!(fs::read_to_string(second.join("seen-from.txt")).map(|t| fs::canonicalize(t.trim()).ok()).ok().flatten(), fs::canonicalize(&second).ok());
    assert!(first.join("seen-from.txt").exists());
    cli_in(&home, &home, &["jobs", "stop"], &[]);
}

#[test]
fn a_cancelled_pack_job_leaves_no_temporary_files_or_answers() {
    let Some(home) = home_with_fake_pack("packs-cancel") else { return };
    let started = cli_in(&home, &home, &["picture", "generate", &path(&home.join("never.png")), "--prompt", "a test", "--steps", "100", "--background"], &[QUICK_IDLE]);
    assert_eq!(started.code, 0, "{}", started.stderr);
    let id = serde_json::from_str::<serde_json::Value>(started.stdout.trim()).unwrap()["job"].as_str().unwrap().to_string();
    // The worker is making it (picture generate hands it a file in a temporary folder).
    let asked = home.join("asked-for.txt");
    assert!(wait_until(60.0, || asked.exists()), "the worker never started the job");
    let temporary = Path::new(fs::read_to_string(&asked).unwrap().trim()).parent().unwrap().to_path_buf();
    assert!(temporary.exists());
    let cancelled = cli_in(&home, &home, &["jobs", "cancel", &id], &[]);
    assert!(cancelled.stdout.contains("\"cancelled\""), "{}", cancelled.stdout);
    assert!(!temporary.exists(), "the job's temporary folder was left behind");
    // The worker stops the job at its next progress report and leaves no answer nobody will read.
    let queue = home.join(".packs").join("queue");
    let empty = wait_until(10.0, || fs::read_dir(&queue).map(|entries| entries.count() == 0).unwrap_or(true));
    let left: Vec<String> = fs::read_dir(&queue).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    assert!(empty, "{left:?}");
    assert!(!home.join("never.png").exists());
    cli_in(&home, &home, &["jobs", "stop"], &[]);
}

#[test]
fn packs_say_which_systems_they_run_on() {
    let this = format!("sys_platform == '{}'", platform());
    assert!(marker_matches(&this));
    assert!(!marker_matches("sys_platform == 'nonesuch'"));
    assert!(marker_matches(&format!("sys_platform == 'nonesuch' or {this}")));
    assert!(!marker_matches(&format!("{this} and platform_machine == 'nonesuch'")));
    // The song pack's list (x86_64 Linux, arm64 Mac, AMD64 Windows) against this system.
    let song_systems = ["darwin arm64", "linux x64", "win32 x64"];
    let packs = ok_json(&["packs"]);
    let song = packs["packs"].as_array().unwrap().iter().find(|p| p["name"] == "song").unwrap().clone();
    assert_eq!(song["supported"], song_systems.contains(&format!("{} {}", platform(), arch()).as_str()), "{song}");
}

// ---------- assets ----------

// A zip with these (name, content) files.
fn make_zip(target: &Path, files: &[(&str, &str)]) {
    let mut zip = zip::ZipWriter::new(fs::File::create(target).unwrap());
    for (name, content) in files {
        zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(content.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
}

#[test]
fn an_asset_whose_unpacking_failed_is_not_installed() {
    let home = fake_home("assets-broken");
    let assets = home.join(".assets");
    // What a finished download that could not be unpacked leaves: the zip, and no .installed.
    for name in ["upscaler", "interpolator", "browser"] {
        fs::create_dir_all(assets.join(name)).unwrap();
        fs::write(assets.join(name).join(format!("{name}.zip")), "not a zip").unwrap();
    }
    // An old (2.2.0) install of the upscaler with its program is still fine.
    fs::remove_file(assets.join("upscaler").join("upscaler.zip")).unwrap();
    fs::write(assets.join("upscaler").join(joedit::core::shared::exe_name("realesrgan-ncnn-vulkan")), "program").unwrap();
    let listed = cli_in(&home, &home, &["packs"], &[]);
    let found: serde_json::Value = serde_json::from_str(listed.stdout.trim()).unwrap();
    let installed = |name: &str| found["assets"].as_array().unwrap().iter().find(|a| a["name"] == name).unwrap()["installed"].clone();
    assert_eq!(installed("upscaler"), true);
    assert_eq!(installed("interpolator"), false);
    assert_eq!(installed("browser"), false);
}

#[test]
fn installing_an_asset_again_replaces_its_program() {
    let folder = DIR.join("asset-again").join("upscaler");
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder).unwrap();
    // The first install, unpacked and flattened, plus a model folder.
    fs::write(folder.join("realesrgan-ncnn-vulkan"), "old program").unwrap();
    fs::create_dir_all(folder.join("models")).unwrap();
    fs::write(folder.join("models").join("old.bin"), "old model").unwrap();
    // The new zip holds everything in one folder, as release zips do.
    let zip = folder.join("upscaler.zip");
    make_zip(&zip, &[("release-2/realesrgan-ncnn-vulkan", "new program"), ("release-2/models/new.bin", "new model")]);
    unpack_asset_zip(&zip, &folder).unwrap();
    assert_eq!(fs::read_to_string(folder.join("realesrgan-ncnn-vulkan")).unwrap(), "new program");
    assert_eq!(fs::read_to_string(folder.join("models").join("new.bin")).unwrap(), "new model");
    assert!(!folder.join("release-2").exists() && !zip.exists());
    let names: Vec<String> = fs::read_dir(folder.parent().unwrap()).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(names, ["upscaler"], "an unpacking folder was left behind");
    // A broken zip changes nothing.
    fs::write(&zip, "not a zip").unwrap();
    assert!(unpack_asset_zip(&zip, &folder).is_err());
    assert_eq!(fs::read_to_string(folder.join("realesrgan-ncnn-vulkan")).unwrap(), "new program");
}

// ---------- install.sh ----------

// install.sh from a local release zip into `dir`, with `mv` replaced by a stand-in that stops the installer (like
// Ctrl+C or an agent cancelling it) right after its `stop_after`-th move. Returns the exit code.
#[cfg(unix)]
fn install_sh(dir: &Path, release: &Path, stop_after: Option<u32>) -> i32 {
    let bin = DIR.join("installer-bin");
    fs::create_dir_all(&bin).unwrap();
    let count = DIR.join("installer-moves");
    let _ = fs::remove_file(&count);
    let mv = format!(
        "#!/bin/sh\nn=$(cat '{count}' 2>/dev/null || echo 0); n=$((n + 1)); echo $n > '{count}'\n/bin/mv \"$@\"; code=$?\nif [ \"$n\" = \"{stop}\" ]; then kill -TERM $PPID; fi\nexit $code\n",
        count = count.display(),
        stop = stop_after.unwrap_or(0)
    );
    fs::write(bin.join("mv"), mv).unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(bin.join("mv"), fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default());
    let status = std::process::Command::new("bash")
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("install.sh"))
        .env("JOEDIT_DIR", dir)
        .env("JOEDIT_URL", format!("file://{}", release.display()))
        .env("PATH", path)
        .output()
        .unwrap();
    status.status.code().unwrap_or(-1)
}

#[cfg(unix)]
#[test]
fn install_sh_never_leaves_joedit_half_installed() {
    if !["unzip", "bsdtar", "python3"].iter().any(|p| joedit::core::shared::has_program(p)) || !joedit::core::shared::has_program("curl") {
        return skip("no unzip and no curl");
    }
    let release = DIR.join("release.zip");
    make_zip(&release, &[("joEdit/joedit", "#!/bin/sh\necho new\n"), ("joEdit/libs/ffmpeg/VERSION", "new"), ("joEdit/packs/joedit_pack.py", "new"), ("joEdit/AGENTS.md", "new"), ("joEdit/LICENSE", "new")]);
    let dir = DIR.join("installed");
    let old_install = || {
        let _ = fs::remove_dir_all(&dir);
        for (name, content) in [("joedit", "old"), ("libs/ffmpeg/VERSION", "old"), ("packs/joedit_pack.py", "old"), ("AGENTS.md", "old"), ("LICENSE", "old"), (".models/kept", "mine")] {
            fs::create_dir_all(dir.join(name).parent().unwrap()).unwrap();
            fs::write(dir.join(name), content).unwrap();
        }
    };
    let read = |name: &str| fs::read_to_string(dir.join(name)).unwrap_or_else(|_| format!("{name} is missing"));
    // Stopped after each of its moves (two per part: the old one aside, the new one in): the old joEdit is back.
    for stop in 1..=10 {
        old_install();
        let code = install_sh(&dir, &release, Some(stop));
        assert_ne!(code, 0, "stopped after move {stop}");
        for name in ["joedit", "libs/ffmpeg/VERSION", "packs/joedit_pack.py", "AGENTS.md", "LICENSE"] {
            assert_eq!(read(name), "old", "stopped after move {stop}: {name}");
        }
        assert_eq!(read(".models/kept"), "mine");
    }
    // Not stopped: the new joEdit is in place, the models are kept, and nothing temporary is left.
    old_install();
    assert_eq!(install_sh(&dir, &release, None), 0);
    for name in ["libs/ffmpeg/VERSION", "packs/joedit_pack.py", "AGENTS.md", "LICENSE"] {
        assert_eq!(read(name), "new", "{name}");
    }
    assert_eq!(read(".models/kept"), "mine");
    let names: Vec<String> = fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with(".joedit")).collect();
    assert!(names.is_empty(), "{names:?}");
}
