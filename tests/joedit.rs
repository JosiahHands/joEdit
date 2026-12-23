//! The `joedit` program: one entry point, JSON answers, flag checking, in-place edits, help, doctor, jobs,
//! check, install and update; and the packs and installs. Run with: cargo test --test joedit

mod common;

use common::*;
use joedit::core::shared::{
    ASSETS, VERSION, add_on_matches, arch, audiocpp_build, exe_name, ffmpeg_build, ffmpeg_stamp, is_asset_installed, is_newer_version, marker_matches, pack_file, platform, progress_of, raylib_library,
    sha256_of, unpack_archive, unpack_asset_zip,
};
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
    // The answer comes at once, even to a reader that waits for joEdit's output to close (an agent's shell; on
    // Windows the job used to hold that pipe open until it ended).
    let asked = std::time::Instant::now();
    let job = ok_json(&["video", "resize", &source, &out, "--width", "3840", "--background"]);
    assert!(asked.elapsed().as_secs_f64() < 15.0, "--background took {:?} to answer", asked.elapsed());
    let id = job["job"].as_str().unwrap().to_string();
    // Its ffmpeg is working: it writes to a temporary name next to the output (".joedit-<id>-huge-cancelled.mp4").
    assert!(wait_until(30.0, || !processes_with("-huge-cancelled.mp4").is_empty()), "ffmpeg never started");
    let pid = ok_json(&["jobs", "list"])["jobs"].as_array().unwrap().iter().find(|j| j["id"] == id.as_str()).unwrap()["pid"].as_u64().unwrap();
    let cancelled = ok_json(&["jobs", "cancel", &id])["job"].clone();
    assert_eq!(cancelled["state"], "cancelled", "{cancelled}");
    assert!(cancelled.get("temporary").is_none(), "the cancelled job still lists deleted files: {cancelled}");
    assert!(wait_until(5.0, || processes_with("huge-cancelled.mp4").is_empty()), "ffmpeg kept running after the job was cancelled");
    let leftovers: Vec<String> = fs::read_dir(&folder).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.contains("huge-cancelled")).collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
    // Nor the message logs of the programs it was running.
    let logs: Vec<String> = fs::read_dir(std::env::temp_dir())
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(&format!("joedit-messages-{pid}-")))
        .collect();
    assert!(logs.is_empty(), "{logs:?}");
}

#[test]
fn parallel_scenes_never_break_the_job_file_and_cancel_cleans_their_temporary_folders() {
    // Five canvas scenes render at once, and each frame makes 30 pictures in temporary folders: every one of them is
    // noted in the job's file from five threads. The file must stay whole and keep every note.
    let folder = DIR.join("job-race");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("busy.mjs"), "export default function draw(ctx, t, info) { ctx.fillStyle = \"red\"; ctx.fillRect(0, 0, info.width, info.height); for (let i = 0; i < 30; i++) ctx.canvas.toBuffer(); }\n").unwrap();
    let movie = |seconds: f64, name: &str| {
        let scenes: Vec<serde_json::Value> = (0..5).map(|i| serde_json::json!({ "canvas": "busy.mjs", "duration": seconds, "data": { "i": i, "name": name } })).collect();
        fs::write(folder.join(format!("{name}.json")), serde_json::json!({ "size": "32x32", "fps": 10, "scenes": scenes }).to_string()).unwrap();
        path(&folder.join(format!("{name}.json")))
    };
    let start = |name: &str, seconds: f64| -> (String, std::path::PathBuf) {
        let started = ok_json(&["movie", "render", &movie(seconds, name), &path(&folder.join(format!("{name}.mp4"))), "--background"]);
        let id = started["job"].as_str().unwrap().to_string();
        let record = jobs_folder().join(format!("{id}.json"));
        (id, record)
    };
    let (id, record) = start("whole", 1.0);
    let mut broken = Vec::new();
    let done = wait_until(120.0, || {
        let text = fs::read_to_string(&record).unwrap_or_default();
        match serde_json::from_str::<serde_json::Value>(&text) {
            Ok(job) => job["state"] != "running",
            Err(_) => {
                if !text.is_empty() {
                    broken.push(text);
                }
                false
            }
        }
    });
    assert!(broken.is_empty(), "the job file was broken: {:?}", &broken[..broken.len().min(2)]);
    assert!(done, "the movie never finished");
    let job = ok_json(&["jobs", "wait", &id, "--timeout", "60"])["job"].clone();
    assert_eq!(job["state"], "done", "{job}");
    // A cancelled one: every temporary folder its scenes had is gone.
    let (id, record) = start("cancelled", 30.0);
    let noted = |record: &std::path::Path| -> Vec<String> {
        let job: serde_json::Value = serde_json::from_str(&fs::read_to_string(record).unwrap_or_default()).unwrap_or_default();
        job["temporary"].as_array().into_iter().flatten().filter_map(|p| p.as_str().map(String::from)).collect()
    };
    assert!(wait_until(60.0, || noted(&record).len() >= 10), "the job noted no temporary folders: {}", fs::read_to_string(&record).unwrap_or_default());
    let seen = noted(&record);
    let cancelled = ok_json(&["jobs", "cancel", &id])["job"].clone();
    assert_eq!(cancelled["state"], "cancelled", "{cancelled}");
    let left: Vec<&String> = seen.iter().filter(|p| Path::new(p).exists()).collect();
    assert!(left.is_empty(), "left after cancel: {left:?}");
}

#[cfg(unix)]
#[test]
fn an_edit_through_a_symbolic_link_changes_the_file_it_points_at() {
    setup();
    let folder = DIR.join("links");
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(folder.join("real")).unwrap();
    let (real, link) = (folder.join("real").join("p.png"), folder.join("plink.png"));
    fs::copy(file("in.png"), &real).unwrap();
    std::os::unix::fs::symlink(Path::new("real").join("p.png"), &link).unwrap();
    // In place through the link: the real file is resized and the link stays a link.
    ok(&["picture", "resize", &path(&link), &path(&link), "--width", "100"]);
    assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink(), "the link was replaced by a copy");
    assert_eq!(image::image_dimensions(&real).unwrap(), (100, 75));
    // A link as the output of another picture: the file it points at gets the result.
    let (other, out_link) = (folder.join("real").join("other.png"), folder.join("out-link.png"));
    fs::write(&other, "old").unwrap();
    std::os::unix::fs::symlink(&other, &out_link).unwrap();
    let made = ok_json(&["picture", "resize", &file("in.png"), &path(&out_link), "--width", "40"]);
    assert_eq!(made["output"], path(&out_link).as_str());
    assert!(fs::symlink_metadata(&out_link).unwrap().file_type().is_symlink());
    assert_eq!(image::image_dimensions(&other).unwrap(), (40, 30));
    let names: Vec<String> = fs::read_dir(folder.join("real")).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    assert!(!names.iter().any(|n| n.starts_with(".joedit-")), "{names:?}");
}

#[test]
fn an_output_format_joedit_cannot_write_is_refused_before_any_work() {
    setup();
    for (output, says) in [("out.xyz", "cannot write .xyz"), ("noext", "has no extension"), ("out.heic", "cannot write .heic files (it can read them)")] {
        let run = cli(&["picture", "resize", &file("in.png"), &file(output), "--width", "50"]);
        assert_eq!(run.code, 1, "{output}: {}", run.stdout);
        assert!(run.stderr.contains(says), "{output}: {}", run.stderr);
        assert!(!run.stderr.contains("ffmpeg"), "{output}: the work had started: {}", run.stderr);
    }
    // A folder output (voice stems) has no extension and is fine: it gets as far as its own checks.
    let stems = cli(&["voice", "stems", &file("missing.wav"), &file("stems-out")]);
    assert!(!stems.stderr.contains("has no extension"), "{}", stems.stderr);
    // .avif and .aiff are written safely and described like every other picture and sound.
    let avif = ok_json(&["picture", "convert", &file("in.png"), &file("in.avif")]);
    assert_eq!((avif["made"]["width"].as_u64(), avif["made"]["height"].as_u64()), (Some(400), Some(300)), "{avif}");
    let aiff = ok_json(&["sound", "convert", &file("sound.mp3"), &file("sound.aiff")]);
    near(aiff["made"]["duration"].as_f64().unwrap(), 5.0, 0.2);
}

#[cfg(unix)]
#[test]
fn a_write_that_fails_part_way_keeps_the_old_avif() {
    // Noise: a picture that takes many kilobytes as .avif.
    paint(&file("noise.png"), 300, 200, |x, y| {
        let mixed = (x.wrapping_mul(2_654_435_761) ^ y.wrapping_mul(40_503).rotate_left(13)).wrapping_mul(2_246_822_519);
        let [a, b, c, _] = (mixed ^ (mixed >> 15)).to_le_bytes();
        [a, b, c, 255]
    });
    let out = file("kept.avif");
    ok(&["picture", "convert", &file("in.png"), &out]);
    let before = fs::read(&out).unwrap();
    // The system stops the program once it has written 512 bytes (like a full disk): the old picture must survive.
    let script = "ulimit -f 1 && exec \"$0\" \"$@\"";
    let stopped = std::process::Command::new("sh")
        .args(["-c", script, env!("CARGO_BIN_EXE_joedit"), "picture", "convert", &file("noise.png"), &out])
        .env("JOEDIT_HOME", lib())
        .output()
        .unwrap();
    assert!(!stopped.status.success());
    assert_eq!(fs::read(&out).unwrap(), before, "the old .avif was damaged");
    for entry in fs::read_dir(&*DIR).unwrap().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(".joedit-") && name.ends_with("kept.avif") {
            let _ = fs::remove_file(entry.path());
        }
    }
}

#[cfg(unix)]
#[test]
fn a_folder_joedit_cannot_write_in_is_named() {
    setup();
    use std::os::unix::fs::PermissionsExt;
    let folder = DIR.join("read-only");
    fs::create_dir_all(&folder).unwrap();
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).unwrap();
    if fs::write(folder.join("probe"), "x").is_ok() {
        return skip("this user can write anywhere (root)");
    }
    let run = cli(&["picture", "resize", &file("in.png"), &path(&folder.join("x.png")), "--width", "50"]);
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(run.code, 1);
    assert!(run.stderr.contains(&path(&folder)), "{}", run.stderr);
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
fn jobs_list_shows_a_running_jobs_progress_from_what_it_printed() {
    // A progress line as JSON: the fraction and the time left when the line says them.
    let pack = progress_of("song: making 3/8, about 20 s left");
    assert_eq!((pack["line"].as_str(), pack["fraction"].as_f64(), pack["secondsLeft"].as_f64()), (Some("song: making 3/8, about 20 s left"), Some(0.375), Some(20.0)));
    let frames = progress_of("upscale: 40 of 100 frames, about 2 min left");
    assert_eq!((frames["fraction"].as_f64(), frames["secondsLeft"].as_f64()), (Some(0.4), Some(120.0)));
    assert_eq!(progress_of("song: loading the models"), serde_json::json!({ "line": "song: loading the models" }));
    // A running job's progress is the last line it printed to stderr (its .log).
    setup();
    let folder = DIR.join("progress");
    fs::create_dir_all(&folder).unwrap();
    let source = path(&folder.join("long.mp4"));
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=30:duration=20", "-c:v", "libx264", "-preset", "ultrafast", &source]);
    let id = ok_json(&["video", "resize", &source, &path(&folder.join("big.mp4")), "--width", "3840", "--background"])["job"].as_str().unwrap().to_string();
    let job = || ok_json(&["jobs", "list"])["jobs"].as_array().unwrap().iter().find(|j| j["id"] == id.as_str()).cloned().unwrap();
    assert!(wait_until(30.0, || job()["pid"] != 0), "the job never started");
    let mut log = fs::OpenOptions::new().append(true).open(jobs_folder().join(format!("{id}.log"))).unwrap();
    writeln!(log, "Warning: a warning is not progress\rresize: 120 of 600 frames, about 30 s left\nWarning: nor is this one").unwrap();
    let running = job();
    assert_eq!(running["state"], "running", "{running}");
    assert_eq!(running["progress"], serde_json::json!({ "line": "resize: 120 of 600 frames, about 30 s left", "fraction": 0.2, "secondsLeft": 30 }), "{running}");
    let cancelled = ok_json(&["jobs", "cancel", &id])["job"].clone();
    assert!(cancelled.get("progress").is_none(), "{cancelled}");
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
        ("film", film::commands()),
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
fn guide_lists_every_topic_and_prints_the_ones_asked_for() {
    let list = ok(&["guide"]);
    let mut files: Vec<String> = fs::read_dir(lib().join("guide")).unwrap().flatten().map(|e| e.file_name().to_string_lossy().replace(".md", "")).collect();
    files.push("film".into()); // AGENTS.md
    let agents = fs::read_to_string(lib().join("AGENTS.md")).unwrap();
    for topic in &files {
        assert!(list.contains(&format!("\n  {topic:<12} ")), "{topic} is not in the list of topics");
        let text = ok(&["guide", topic]);
        if topic != "film" {
            assert!(text.starts_with(&format!("# {topic}: ")), "guide/{topic}.md should open with \"# {topic}: what it is about\"");
            assert!(agents.contains(&format!("`{topic}`")), "AGENTS.md does not name the topic {topic}");
        }
        assert!(text.lines().count() > 20, "{topic} says too little");
    }
    assert_eq!(list.lines().filter(|l| l.starts_with("  ")).count(), files.len());
    // Several at once, and a word that is not a topic.
    let two = ok(&["guide", "ad", "sound"]);
    assert!(two.contains("# ad: ") && two.contains("\n# sound: "));
    let wrong = cli(&["guide", "color"]);
    assert_eq!(wrong.code, 1);
    assert!(wrong.stderr.contains("Did you mean \"colour\"?"), "{}", wrong.stderr);
}

// The lines of a guide page that show how a command is typed: in a code block, "name <in> ..." or "joedit area name ...",
// with the indented lines under it. A "[layout]" in it stands for the block's own line "layout = [--align ...] ...".
fn usage_in_guide(page: &str, area: &str, name: &str) -> String {
    let mut found = String::new();
    for block in page.split("\n```").skip(1).step_by(2) {
        let mut inside = false;
        for line in block.lines().skip(1) {
            if !line.starts_with(' ') {
                let typed = line.strip_prefix(&format!("joedit {area} ")).unwrap_or(line);
                inside = typed.split_whitespace().next() == Some(name);
            }
            if inside {
                found += line;
                found += "\n";
            }
        }
        for (group, flags) in block.lines().filter_map(|line| line.split_once(" = [")) {
            found = found.replace(&format!("[{group}]"), &format!("[{flags}"));
        }
    }
    found
}

#[test]
fn every_command_has_its_usage_in_the_guide() {
    let help = ok(&[]);
    let list = ok(&["guide"]);
    let flag = regex::Regex::new(r"--[a-z][a-z0-9-]*").unwrap();
    let notes = regex::Regex::new(r"\([^()]*\)|  → .*").unwrap(); // what help says about a command, after its flags
    let mut wrong = Vec::new();
    let mut commands = 0;
    for line in help.lines().filter(|line| line.starts_with("  ")) {
        // "  sound trim <input> ..." is in guide sound; "  doctor", "  jobs list ..." are in guide setup.
        let mut words = line.split_whitespace();
        let first = words.next().unwrap();
        let (topic, name) = if list.contains(&format!("\n  {first} ")) && first != "setup" { (first, words.next().unwrap()) } else { ("setup", first) };
        let shown = usage_in_guide(&ok(&["guide", topic]), topic, name);
        commands += 1;
        if shown.is_empty() {
            wrong.push(format!("guide {topic} does not show how to type {name}"));
            continue;
        }
        let usage = notes.replace_all(line, "");
        if words.next().is_some_and(|word| word.starts_with('<')) && shown.lines().next().unwrap().contains(&format!("{name}  ")) {
            wrong.push(format!("guide {topic} shows {name} without what it is given"));
        }
        wrong.extend(flag.find_iter(&usage).filter(|f| !flag.find_iter(&shown).any(|s| s.as_str() == f.as_str())).map(|f| format!("guide {topic}: {name} lacks {}", f.as_str())));
        wrong.extend(flag.find_iter(&shown).filter(|s| !flag.find_iter(line).any(|f| f.as_str() == s.as_str())).map(|s| format!("guide {topic}: {name} has no {}", s.as_str())));
    }
    assert!(commands > 100, "help lists only {commands} commands");
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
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
fn version_is_printed_offline() {
    assert_eq!(ok(&["--version"]).trim(), format!("joEdit {VERSION}"));
}

#[test]
fn a_joedit_managed_by_another_program_leaves_updates_to_it() {
    // A release folder with this program in it, installed and kept at its version by a host program.
    let home = fake_home("managed");
    let program = home.join(exe_name("joedit"));
    if fs::hard_link(env!("CARGO_BIN_EXE_joedit"), &program).is_err() {
        fs::copy(env!("CARGO_BIN_EXE_joedit"), &program).unwrap();
    }
    fs::write(home.join("managed-by.json"), "\u{feff}{\"name\": \"Core Editor\", \"update\": \"core-editor update\"}").unwrap();
    let run = |args: &[&str]| {
        let output = std::process::Command::new(&program).args(args).env("JOEDIT_HOME", &home).output().unwrap();
        (output.status.code(), String::from_utf8_lossy(&output.stderr).into_owned())
    };
    let (code, said) = run(&["update"]);
    assert_eq!(code, Some(1));
    let first = said.lines().next().unwrap_or("");
    assert_eq!(first, "Error: This joEdit is managed by Core Editor, which keeps it at the version it needs: to update, run `core-editor update`.", "{said}");
    // Looking is still fine (it goes online: without a network it only fails to reach GitHub).
    let (_, said) = run(&["update", "--check"]);
    assert!(!said.contains("managed by"), "{said}");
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
    // One thing of a set (a sofa of the 3d library) is not the set.
    fs::rename(folder.join("big.zip.part"), folder.join("sofa")).unwrap();
    let unfinished = unfinished || is_asset_installed("test-unfinished");
    fs::write(folder.join(".installed"), "done").unwrap();
    let finished = is_asset_installed("test-unfinished");
    let _ = fs::remove_dir_all(&folder);
    assert!(!unfinished);
    assert!(finished);
}

// Any installed pack's Python (the GPU lock test only needs joedit_pack.py).
fn any_python() -> Option<String> {
    ["song", "image", "videogen"].into_iter().find_map(pack_python)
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
fn stems_is_an_ai_model_pinned_to_one_commit_not_a_python_pack() {
    // `install stems` adds a model (it is found among the models before the packs), from a fixed commit of its repo.
    let listed = ok_json(&["packs"]);
    let stems = listed["models"].as_array().unwrap().iter().find(|m| m["name"] == "stems").cloned();
    assert!(stems.as_ref().is_some_and(|m| m["license"] == "MIT"), "{listed}");
    assert!(!listed["packs"].as_array().unwrap().iter().any(|p| p["name"] == "stems"), "{listed}");
    let model = &joedit::core::shared::AI_MODELS["stems"];
    assert!(model.revision.len() == 40 && model.revision.chars().all(|c| c.is_ascii_hexdigit()), "{}", model.revision);
    // Without the model, the command says how to add it.
    if !has_model("stems") {
        run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=220:duration=1", "-ac", "2", &file("stems-none.wav")]);
        let result = cli(&["voice", "stems", &file("stems-none.wav"), &file("stems-none")]);
        assert!(result.stderr.contains("install stems"), "{}", result.stderr);
    }
}

#[test]
fn a_cancelled_stem_separation_stops_and_writes_nothing() {
    if !has_model("stems") {
        return skip("stems model not installed");
    }
    // A minute of sound: about ten pieces for the model, so it is still separating when the job is cancelled.
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=220:duration=60", "-ac", "2", "-ar", "44100", &file("stems-in.wav")]);
    let folder = file("stems-cancelled");
    let _ = fs::remove_dir_all(&folder);
    let id = ok_json(&["voice", "stems", &file("stems-in.wav"), &folder, "--background"])["job"].as_str().unwrap().to_string();
    // Progress is read from the job's log and shown by `jobs list`.
    let separating = wait_until(120.0, || ok_json(&["jobs", "list"]).to_string().contains("separating piece"));
    assert!(separating, "{}", ok_json(&["jobs", "list"]));
    let cancelled = ok_json(&["jobs", "cancel", &id])["job"].clone();
    assert_eq!(cancelled["state"], "cancelled", "{cancelled}");
    let written: Vec<String> = fs::read_dir(&folder).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    assert!(written.is_empty(), "{written:?}");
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

#[test]
#[cfg(unix)]
fn a_program_that_got_a_crashed_workers_id_is_left_alone() {
    let Some(home) = home_with_fake_pack("packs-stale-id") else { return };
    let mut other = std::process::Command::new("sleep").arg("120").spawn().unwrap();
    let record = home.join(".packs").join("image").join("worker.json");
    for left in [serde_json::json!({ "pid": other.id(), "state": "ready", "recipe": "older" }), serde_json::json!({ "starter": other.id(), "state": "starting", "recipe": "older" })] {
        cli_in(&home, &home, &["jobs", "stop"], &[]);
        fs::write(&record, left.to_string()).unwrap();
        let hour_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        fs::File::options().write(true).open(&record).unwrap().set_modified(hour_ago).unwrap();
        let run = cli_in(&home, &home, &["picture", "generate", "made.png", "--prompt", "a test"], &[QUICK_IDLE]);
        assert!(other.try_wait().unwrap().is_none(), "joEdit stopped another program: {left}");
        assert_eq!(run.code, 0, "{}", run.stderr);
    }
    cli_in(&home, &home, &["jobs", "stop"], &[]);
    other.kill().unwrap();
    other.wait().unwrap();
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
    // One Python worker for the pack. uv, which starts it, is not counted, and neither is the second python.exe on
    // Windows: a virtual environment's python.exe only starts the real one, with the same command line.
    let pythons: Vec<u32> = processes_with(&marker).into_iter().filter(|pid| python_process(*pid)).collect();
    let workers = pythons.iter().filter(|pid| !parent_of(**pid).is_some_and(|parent| pythons.contains(&parent))).count();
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

// The id of the program that started this one.
fn parent_of(pid: u32) -> Option<u32> {
    let mut system = sysinfo::System::new();
    let pid = sysinfo::Pid::from_u32(pid);
    system.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[pid]), true);
    system.process(pid)?.parent().map(|parent| parent.as_u32())
}

#[test]
fn a_worker_from_before_an_update_makes_way_for_a_new_one() {
    let Some(home) = home_with_fake_pack("packs-updated") else { return };
    let make = || {
        let run = cli_in(&home, &home, &["picture", "generate", "made.png", "--prompt", "a test"], &[QUICK_IDLE]);
        assert_eq!(run.code, 0, "{}", run.stderr);
        fs::read_to_string(home.join(".packs").join("image").join("worker.pid")).unwrap()
    };
    let first = make();
    assert_eq!(make(), first, "the same recipe keeps its worker");
    let recipe = home.join("packs").join("image").join("run.py");
    fs::write(&recipe, fs::read_to_string(&recipe).unwrap() + "# a newer one\n").unwrap();
    assert_ne!(make(), first, "the old worker got a job it may not know");
    cli_in(&home, &home, &["jobs", "stop"], &[]);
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
    // While it works, `jobs list` shows how far it is, from what the job prints.
    let progress = || {
        let listed = cli_in(&home, &home, &["jobs", "list"], &[]);
        let jobs: serde_json::Value = serde_json::from_str(listed.stdout.trim()).unwrap();
        jobs["jobs"].as_array().unwrap().iter().find(|j| j["id"] == id.as_str()).map(|j| j["progress"].clone()).unwrap_or_default()
    };
    assert!(wait_until(30.0, || progress()["fraction"].as_f64().is_some_and(|f| f > 0.0)), "no progress: {}", progress());
    assert!(progress()["line"].as_str().unwrap().starts_with("image: working "), "{}", progress());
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
fn the_image_pack_keeps_small_pictures_whole_and_stops_at_the_next_step_when_cancelled() {
    let script = format!(
        r#"print("sizes", run.model_size(200, 136), run.model_size(1024, 1024), run.model_size(1000, 250), run.model_size(3840, 2160))
print("strips", run.model_size(8192, 64), run.model_size(64, 4096))
steps = run.StepReport()
cancel = {cancel}
open(cancel, "w").close()
steps.progress, steps.total = joedit_pack._Progress(None, cancel), 30
try:
    steps.call_in_loop(t=0, seed=1, prompt="", latents=None, config=None, time_steps=None)
    print("not stopped")
except joedit_pack.Cancelled:
    print("stopped at step", steps.done)
"#,
        cancel = quoted(&file("image-step.cancel")),
    );
    let Some(said) = pack_helpers("image", &script) else { return };
    // 200x136 keeps its shape (scaled by the same factor on both sides), instead of a 256x256 square cropped to 47%.
    assert!(said.contains("sizes [384, 256] [1024, 1024] [1024, 256] [1936, 1088]"), "{said}");
    // A strip is drawn as long as the most pixels allow (1920x1088 in all), not 11568x256.
    assert!(said.contains("strips [8160, 256] [256, 8160]"), "{said}");
    assert!(said.contains("stopped at step 1"), "{said}");
}

#[test]
fn the_videogen_pack_keeps_to_its_pixels_sees_new_models_and_lets_go_of_old_prompts_and_files() {
    let script = r#"budget = lambda most, width, height: "%dx%d" % run.render_size(most, width, height)
print("sizes", budget((1280, 704), 1280, 720), budget((832, 480), 720, 1280), budget((832, 480), 0, 0), budget((1280, 704), 256, 272))
print("strips", budget((1280, 704), 8192, 64), budget((832, 480), 64, 8192), budget((512, 288), 1920, 800))

# The 14B model is installed while the worker runs: the next job has it.
places = {"wan-5b": "here"}
joedit_pack.model_folders = lambda pack, sources: None
run.find_14b(places)
print("before", sorted(places))
joedit_pack.model_folders = lambda pack, sources: [source["repo"] for source in sources]
run.find_14b(places)
print("after", sorted(places), places["distilled"] == "jayn7/WAN2.2-I2V_A14B-DISTILL-LIGHTX2V-4STEP-GGUF")

# The pieces share the whole length. Together they have all the frames, at most 3 too many, none over 5 seconds.
print("lengths", run.divide(58.4, 16)[0], run.divide(58.5, 16)[0], run.divide(5, 16), run.divide(1, 24), run.divide(0.5, 16))
for tenths in range(5, 601):
    for fps in (16, 24):
        wanted, sizes = run.divide(tenths / 10, fps)
        made = sizes[0] + sum(size - 1 for size in sizes[1:])
        assert -1e-6 <= wanted - tenths / 10 * fps < 1 and 0 <= made - wanted <= 3 and max(sizes) <= 5 * fps + 1 and min(sizes) >= 5, (tenths, fps, sizes)

class Reader:
    read = []
    def words(self, prompt):
        self.read.append(prompt)
        return prompt.upper()
known, engine, quiet = {}, Reader(), lambda **_: None
for n in range(40):
    run.read_prompts(engine, known, ["always", f"prompt {n}"], quiet)
print("prompts", len(known), known["always"], engine.read.count("always"), len(engine.read))

# A model file closes when nobody holds it.
import gc, json, struct, wan_mlx
with open(FILE, "wb") as file:
    head = json.dumps({"a": {"dtype": "F32", "shape": [2], "data_offsets": [0, 8]}}).encode()
    file.write(struct.pack("<Q", len(head)) + head + struct.pack("<2f", 1, 2))
weights = wan_mlx.Weights(FILE)
if hasattr(os, "preadv"):
    assert struct.unpack("<2f", weights.raw("a")) == (1, 2)
number = weights.file.fileno()
del weights
gc.collect()
try:
    os.fstat(number)
    print("left open")
except OSError:
    print("closed")
"#;
    // numpy, MLX and PyTorch are stand-ins: none of this calculates anything.
    let script = format!("from unittest.mock import MagicMock\nfor name in ('numpy', 'mlx', 'mlx.core'):\n    sys.modules[name] = MagicMock()\nFILE = {}\n{script}", quoted(&file("tiny.safetensors")));
    let Some(said) = pack_helpers("videogen", &script) else { return };
    assert!(said.contains("sizes 1280x704 480x832 832x480 256x256"), "{said}");
    assert!(said.contains("strips 3520x256 256x1568 576x256"), "{said}"); // (never more pixels than 1280x704, 832x480 and 512x288)
    assert!(said.contains("before ['wan-5b']"), "{said}");
    assert!(said.contains("after ['distilled', 'wan-14b', 'wan-5b'] True"), "{said}");
    assert!(said.contains("lengths 935 936 (80, [81]) (24, [25]) (8, [9])"), "{said}"); // (58.4 s is 934.4 frames)
    assert!(said.contains("prompts 24 ALWAYS 1 41"), "{said}"); // (the prompt every job uses is read once and kept)
    assert!(said.contains("closed"), "{said}");
}

#[test]
fn a_pack_model_is_installed_only_when_every_pinned_file_is_there_whole() {
    // The real lists: every repo at a full revision, every file with its size.
    for (pack, model) in [("videogen", "wan-5b"), ("videogen", "wan-14b"), ("image", "klein"), ("image", "z-image")] {
        let models: serde_json::Value = serde_json::from_slice(pack_file(&format!("{pack}/models.json")).unwrap()).unwrap();
        for system in ["mac", "other"] {
            for repo in models[system][model].as_array().unwrap() {
                assert_eq!(repo["revision"].as_str().unwrap().len(), 40, "{repo}");
                assert!(repo["files"].as_object().unwrap().values().all(|size| size.as_u64() > Some(0)), "{repo}");
            }
        }
    }
    // Files of a stand-in model, looked at by joEdit and by the packs: both must say the same.
    let home = Path::new(&file("pinned")).to_path_buf();
    let _ = fs::remove_dir_all(&home);
    let repos = serde_json::json!([{ "repo": "maker/model", "revision": "new", "files": { "config.json": 2, "part/weights": 5 } }]);
    let hub = home.join("videogen").join("models").join("hub");
    let snapshots = hub.join("models--maker--model").join("snapshots");
    let script = format!("joedit_pack.PACKS = {}\nprint('whole' if joedit_pack.model_folders('videogen', {repos}) else 'not here')", quoted(&path(&home)));
    let check = |whole: bool, when: &str| {
        assert_eq!(joedit::core::shared::has_pinned_files(&hub, &repos), whole, "{when}");
        if let Some(said) = pack_helpers("videogen", &script) {
            assert_eq!(said.trim(), if whole { "whole" } else { "not here" }, "{when}");
        }
    };
    check(false, "nothing there");
    fs::create_dir_all(snapshots.join("old").join("part")).unwrap();
    fs::write(snapshots.join("old").join("config.json"), "{}").unwrap();
    fs::write(snapshots.join("old").join("part").join("weights"), "12345").unwrap();
    fs::write(hub.parent().unwrap().join("klein.ready"), "old").unwrap();
    check(false, "an older revision, and joEdit's old marker");
    fs::create_dir_all(snapshots.join("new").join("part")).unwrap();
    fs::write(snapshots.join("new").join("config.json"), "{}").unwrap();
    check(false, "a file missing");
    fs::write(snapshots.join("new").join("part").join("weights"), "").unwrap();
    check(false, "an empty placeholder");

    // Installing replaces the broken file (Hugging Face's own downloader would keep it) and leaves the good one alone.
    let install = format!(
        r#"import types
joedit_pack.PACKS = {packs}
def snapshot_download(repo, revision, allow_patterns, cache_dir):
    folder = os.path.join(cache_dir, "models--" + repo.replace("/", "--"), "snapshots", revision)
    for name in allow_patterns:
        if not os.path.exists(os.path.join(folder, name)):
            print("downloading", name)
            with open(os.path.join(folder, name), "w") as file:
                file.write("12345")
sys.modules["huggingface_hub"] = types.SimpleNamespace(snapshot_download=snapshot_download)
joedit_pack.download_model("videogen", {repos})
"#,
        packs = quoted(&path(&home)),
    );
    let Some(said) = pack_helpers("videogen", &install) else { return };
    assert_eq!(said.trim(), "downloading part/weights");
    check(true, "installed");
}

#[test]
fn the_videogen_packs_4bit_copy_is_whole_and_of_this_revision() {
    // A stand-in model: "loading" says which folder it came from, and saving can stop half way.
    let script = r#"from unittest.mock import MagicMock
sys.modules["numpy"] = sys.modules["torch"] = MagicMock()
import shutil, wan_torch
shutil.rmtree(HOME, ignore_errors=True)
os.environ["HF_HOME"] = HOME
copies = os.path.join(HOME, "fastwan-4bit")

class Model:
    stop = False
    def __init__(self, made_of):
        self.made_of = made_of
    @classmethod
    def from_pretrained(cls, folder, subfolder=None, **options):
        if subfolder:
            return cls(os.path.basename(folder))
        with open(os.path.join(folder, "weights")) as file:
            return cls(file.read())
    def save_pretrained(self, folder):
        os.makedirs(folder)
        with open(os.path.join(folder, "weights"), "w") as file:
            file.write("half" if self.stop else self.made_of)
        if self.stop:
            raise KeyboardInterrupt

get = lambda revision: wan_torch.in_4bit(Model, MagicMock(), os.path.join(HOME, "snapshots", revision), "transformer").made_of
Model("joEdit 3").save_pretrained(os.path.join(copies, "transformer"))
Model("words").save_pretrained(os.path.join(copies, "text_encoder-nf4-bfloat16-one"))
Model.stop = True
try:
    get("one")
except KeyboardInterrupt:
    print("stopped half way")
Model.stop = False
print("whole:", get("one"))
print("again:", get("one"), "new revision:", get("two"))
print("kept:", sorted(os.listdir(copies)))
"#;
    let script = format!("HOME = {}\n{script}", quoted(&file("4bit")));
    let Some(said) = pack_helpers("videogen", &script) else { return };
    assert!(said.contains("stopped half way") && said.contains("whole: one"), "{said}");
    assert!(said.contains("again: one new revision: two"), "{said}");
    assert!(said.contains("kept: ['text_encoder-nf4-bfloat16-one', 'transformer-nf4-bfloat16-two']"), "{said}");
}

// Run a script with a pack's run.py loaded as `run`, without the pack's AI libraries (they load only when it works), so
// any Python will do. Answers what it printed, or None (the test is skipped) when there is no Python.
fn pack_helpers(pack: &str, script: &str) -> Option<String> {
    // Tried, not only looked for: on Windows, python3.exe can be a shortcut to the Microsoft Store that runs nothing.
    let runs = |program: &&str| std::process::Command::new(program).args(["-c", "print(1)"]).output().is_ok_and(|o| o.status.success());
    let system = ["python3", "python"].into_iter().find(runs).map(String::from);
    let Some(python) = any_python().or(system) else {
        skip("no Python");
        return None;
    };
    let folder = lib().join("packs").join(pack);
    let start = format!(
        r#"import importlib.util, os, sys
sys.argv = ["run.py"]
sys.path.insert(0, {folder})
spec = importlib.util.spec_from_file_location("pack_run", {run})
run = importlib.util.module_from_spec(spec)
spec.loader.exec_module(run)
import joedit_pack
"#,
        folder = quoted(&path(&folder)),
        run = quoted(&path(&folder.join("run.py"))),
    );
    let name = file(&format!("{pack}-helpers-{}.py", script.len()));
    fs::write(&name, start + script).unwrap();
    let output = std::process::Command::new(&python).arg(&name).output().unwrap();
    Some(String::from_utf8_lossy(&output.stdout).into_owned() + &String::from_utf8_lossy(&output.stderr))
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

// ---------- setup and add-ons ----------

// A release folder (a fake home) whose ffmpeg add-on is in place: stand-in programs with the pinned VERSION stamp,
// so setup needs no network. None on a system joEdit has no FFmpeg build for.
fn home_with_ffmpeg(name: &str) -> Option<std::path::PathBuf> {
    let (asset, _) = ffmpeg_build(std::env::consts::OS, std::env::consts::ARCH)?;
    let home = fake_home(name);
    let ffmpeg = home.join("libs").join("ffmpeg");
    fs::create_dir_all(&ffmpeg).unwrap();
    for program in ["ffmpeg", "ffprobe"] {
        fs::write(ffmpeg.join(exe_name(program)), "stand-in").unwrap();
    }
    fs::write(ffmpeg.join("VERSION"), format!("{}\n", ffmpeg_stamp(asset))).unwrap();
    Some(home)
}

// A pack folder in .packs/ that counts as installed.
fn installed_pack(home: &Path, name: &str) {
    let folder = home.join(".packs").join(name);
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("pyvenv.cfg"), "home = test").unwrap();
    fs::write(folder.join("models-ready"), "test").unwrap();
}

#[test]
fn setup_writes_installed_packs_recipes_from_the_program_and_keeps_your_own() {
    let Some(home) = home_with_ffmpeg("setup-recipes") else { return skip("no FFmpeg build for this system") };
    let recipe = |file: &str| home.join("packs").join(file);
    // Installed by joEdit 3.0 (no record of their uv.lock), your own image recipe, and an old pack nothing uses.
    for pack in ["song", "image", "oldpack"] {
        installed_pack(&home, pack);
    }
    fs::create_dir_all(recipe("image")).unwrap();
    fs::write(recipe("image/run.py"), "mine").unwrap();
    // joEdit 3.0's Windows zip gave the videogen recipe Windows line endings: still joEdit's own.
    installed_pack(&home, "videogen");
    fs::create_dir_all(recipe("videogen")).unwrap();
    for file in ["models.json", "pyproject.toml", "run.py", "uv.lock", "wan_mlx.py", "wan_torch.py"] {
        let lf = String::from_utf8(pack_file(&format!("videogen/{file}")).unwrap().to_vec()).unwrap();
        fs::write(recipe(&format!("videogen/{file}")), lf.replace('\n', "\r\n")).unwrap();
    }
    let first = cli_in(&home, &home, &["setup"], &[]);
    assert_eq!(first.code, 0, "{}", first.stderr);
    let answer: serde_json::Value = serde_json::from_str(first.stdout.trim()).unwrap();
    assert!(answer["addOns"].as_array().unwrap().iter().any(|a| a["name"] == "ffmpeg" && a["state"] == "ready"), "{answer}");
    assert_eq!(answer["changedPacks"], serde_json::json!([]));
    assert!(answer["unusedPacks"].as_array().unwrap().iter().any(|p| p["pack"] == "oldpack"), "{answer}");
    assert!(home.join(".joedit-setup").exists(), "setup left no stamp");
    // The song recipe comes from the program; your own image recipe is left as it is (nothing added to it).
    assert_eq!(fs::read(recipe("song/uv.lock")).unwrap(), pack_file("song/uv.lock").unwrap());
    assert_eq!(fs::read(recipe("song/run.py")).unwrap(), pack_file("song/run.py").unwrap());
    assert_eq!(fs::read_to_string(recipe("image/run.py")).unwrap(), "mine");
    assert!(!recipe("image/uv.lock").exists());
    assert_eq!(fs::read(recipe("videogen/run.py")).unwrap(), pack_file("videogen/run.py").unwrap());
    assert!(recipe("videogen/.joedit-recipe").exists());
    // A file joEdit wrote follows the program (here: an older run.py joEdit wrote); one changed by hand is kept.
    let stamp = fs::read_to_string(recipe("song/.joedit-recipe")).unwrap();
    let older = format!("run.py {}", sha256_text("older"));
    let stamp: Vec<String> = stamp.lines().map(|line| if line.starts_with("run.py ") { older.clone() } else { line.to_string() }).collect();
    fs::write(recipe("song/.joedit-recipe"), stamp.join("\n")).unwrap();
    fs::write(recipe("song/run.py"), "older").unwrap();
    fs::write(recipe("song/pyproject.toml"), "changed by hand").unwrap();
    // The song pack's Python needs changed since it was installed: setup names it.
    fs::write(home.join(".packs").join("song").join("recipe-lock"), "an older uv.lock").unwrap();
    let second = cli_in(&home, &home, &["setup"], &[]);
    assert_eq!(second.code, 0, "{}", second.stderr);
    assert_eq!(fs::read(recipe("song/run.py")).unwrap(), pack_file("song/run.py").unwrap());
    assert_eq!(fs::read_to_string(recipe("song/pyproject.toml")).unwrap(), "changed by hand");
    assert!(second.stdout.contains(r#""changedPacks":["song"]"#), "{}", second.stdout);
    assert!(second.stdout.contains("joedit install song"), "{}", second.stdout);
}

fn sha256_text(text: &str) -> String {
    let file = DIR.join(format!("sha-{}.txt", std::process::id()));
    fs::create_dir_all(&*DIR).unwrap();
    fs::write(&file, text).unwrap();
    let sum = sha256_of(&file).unwrap();
    let _ = fs::remove_file(&file);
    sum
}

#[test]
fn before_setup_a_release_folder_says_to_run_it_and_missing_add_ons_name_their_install() {
    setup();
    let home = fake_home("before-setup");
    // No ffmpeg add-on and no setup yet (an update from joEdit 3.0): even an ffmpeg on the PATH is not used.
    let video = cli_in(&home, &home, &["video", "info", &file("in.mp4")], &[]);
    assert_eq!(video.code, 1);
    assert!(video.stderr.contains("needs the ffmpeg add-on") && video.stderr.contains("joedit setup"), "{}", video.stderr);
    let preview = cli_in(&home, &home, &["fx", "preview", &file("in.png"), "--effect", "bloom"], &[]);
    assert_eq!(preview.code, 1);
    assert!(preview.stderr.contains("Live previews need the raylib add-on: joedit install raylib"), "{}", preview.stderr);
    // doctor names the fix for each.
    let doctor: serde_json::Value = serde_json::from_str(cli_in(&home, &home, &["doctor"], &[]).stdout.trim()).unwrap();
    assert_eq!(doctor["ready"], false);
    assert!(doctor["tools"].as_array().unwrap().iter().all(|t| t["fix"].as_str().unwrap_or("").contains("joedit setup")), "{doctor}");
    assert!(doctor["addOns"].as_array().unwrap().iter().any(|a| a["name"] == "raylib" && a["optional"] == true && a["fix"] == "joedit install raylib"), "{doctor}");
}

#[test]
fn a_source_checkout_has_every_add_on_and_never_downloads_one() {
    // lib/libs holds them (vendored, and the FFmpeg build.rs fetched): installed and the pinned ones.
    // audio.cpp has no build for Linux arm64: there the add-on says so, and nothing offers to install it.
    let packs = ok_json(&["packs"]);
    let here = |name: &str| name != "audio" || audiocpp_build(std::env::consts::OS, std::env::consts::ARCH).is_some();
    for add_on in packs["addOns"].as_array().unwrap() {
        let name = add_on["name"].as_str().unwrap();
        assert_eq!(add_on["supported"], here(name), "{add_on}");
        if !here(name) {
            assert!(cli(&["install", name]).stderr.contains("for this system"));
            continue;
        }
        assert_eq!((add_on["installed"].as_bool(), add_on["current"].as_bool()), (Some(true), Some(true)), "{add_on}");
    }
    assert!(ok(&["install", "three"]).contains("already installed"));
    let report = ok_json(&["setup"]);
    let state = |name: &str| if here(name) { "ready" } else { "not made for this system" };
    assert!(report["addOns"].as_array().unwrap().iter().all(|a| a["state"] == state(a["name"].as_str().unwrap())), "{report}");
}

#[test]
fn add_on_files_are_checked_against_the_sums_built_into_the_program() {
    let folder = DIR.join("raylib-check");
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder).unwrap();
    let library = raylib_library(platform(), arch());
    for name in ["LICENSE", library] {
        fs::copy(lib().join("libs").join("raylib").join(name), folder.join(name)).unwrap();
    }
    assert!(add_on_matches("raylib", &folder));
    fs::write(folder.join(library), "not raylib").unwrap();
    assert!(!add_on_matches("raylib", &folder));
    fs::remove_file(folder.join(library)).unwrap();
    assert!(!add_on_matches("raylib", &folder));
}

#[test]
fn archives_unpack_in_rust() {
    let folder = DIR.join("archives");
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder).unwrap();
    // A .tar.gz with a program in a folder (its "can run" mark is kept on macOS and Linux) ...
    let tgz = folder.join("tool.tgz");
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(fs::File::create(&tgz).unwrap(), flate2::Compression::fast()));
    let mut header = tar::Header::new_gnu();
    header.set_size(5);
    header.set_mode(0o755);
    tar.append_data(&mut header, "tool-1.0/bin/tool", "hello".as_bytes()).unwrap();
    tar.into_inner().unwrap().finish().unwrap();
    unpack_archive(&tgz, &folder.join("from-tgz")).unwrap();
    let tool = folder.join("from-tgz").join("tool-1.0").join("bin").join("tool");
    assert_eq!(fs::read_to_string(&tool).unwrap(), "hello");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&tool).unwrap().permissions().mode() & 0o111, 0o111);
    }
    // ... a .zip, and something it does not know.
    make_zip(&folder.join("pack.zip"), &[("inside/a.txt", "zip")]);
    unpack_archive(&folder.join("pack.zip"), &folder.join("from-zip")).unwrap();
    assert_eq!(fs::read_to_string(folder.join("from-zip").join("inside").join("a.txt")).unwrap(), "zip");
    fs::write(folder.join("odd.rar"), "?").unwrap();
    assert!(unpack_archive(&folder.join("odd.rar"), &folder.join("odd")).unwrap_err().to_string().contains("cannot unpack"));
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

// install.sh from a local release zip into `dir`, with `mv` replaced by a stand-in that counts its moves (per `lane`),
// waits after its `pause_after`-th move until the lane's "go" file appears, and stops the installer (like Ctrl+C or
// an agent cancelling it) right after its `stop_after`-th move. Returns the command, ready to run.
#[cfg(unix)]
fn installer(dir: &Path, release: &Path, lane: &str, stop_after: Option<u32>, pause_after: Option<u32>) -> std::process::Command {
    let bin = DIR.join("installer-bin");
    fs::create_dir_all(&bin).unwrap();
    let mv = "#!/bin/sh\nn=$(cat \"$MV_COUNT\" 2>/dev/null || echo 0); n=$((n + 1)); echo $n > \"$MV_COUNT\"\n/bin/mv \"$@\"; code=$?\n\
              if [ \"$n\" = \"$MV_PAUSE\" ]; then touch \"$MV_COUNT.paused\"; while [ ! -e \"$MV_COUNT.go\" ]; do sleep 0.05; done; fi\n\
              if [ \"$n\" = \"$MV_STOP\" ]; then kill -TERM $PPID; fi\nexit $code\n";
    // Written whole under another name first: tests running at the same time use the same stand-in.
    let part = bin.join(format!("mv-{lane}"));
    fs::write(&part, mv).unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&part, fs::Permissions::from_mode(0o755)).unwrap();
    fs::rename(&part, bin.join("mv")).unwrap();
    let count = DIR.join(format!("installer-moves-{lane}"));
    for leftover in ["", ".paused", ".go"] {
        let _ = fs::remove_file(format!("{}{leftover}", count.display()));
    }
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default());
    let mut command = std::process::Command::new("bash");
    command
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("install.sh"))
        .env("JOEDIT_DIR", dir)
        .env("JOEDIT_URL", joedit::areas::sound::file_url(release).unwrap())
        .env("PATH", path)
        .env("MV_COUNT", &count)
        .env("MV_STOP", stop_after.unwrap_or(0).to_string())
        .env("MV_PAUSE", pause_after.unwrap_or(0).to_string());
    command
}

#[cfg(unix)]
fn install_sh(dir: &Path, release: &Path, stop_after: Option<u32>) -> i32 {
    installer(dir, release, "single", stop_after, None).output().unwrap().status.code().unwrap_or(-1)
}

// A release zip of "new" files, and a function that puts an "old" joEdit (with an installed model) in `dir`.
#[cfg(unix)]
fn release_and_old_install(name: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    let release = DIR.join(format!("{name}.zip"));
    make_zip(&release, &[("joEdit/joedit", "#!/bin/sh\necho new \"$@\"\n"), ("joEdit/libs/README.txt", "add-ons"), ("joEdit/packs/joedit_pack.py", "new"), ("joEdit/AGENTS.md", "new"), ("joEdit/LICENSE", "new")]);
    let dir = DIR.join(name);
    let _ = fs::remove_dir_all(&dir);
    for (part, content) in [("joedit", "old"), ("libs/ffmpeg/VERSION", "old"), ("packs/joedit_pack.py", "old"), ("packs/song/run.py", "mine"), ("AGENTS.md", "old"), ("LICENSE", "old"), (".models/kept", "mine")] {
        fs::create_dir_all(dir.join(part).parent().unwrap()).unwrap();
        fs::write(dir.join(part), content).unwrap();
    }
    (release, dir)
}

#[cfg(unix)]
fn has_installer_tools() -> bool {
    ["unzip", "bsdtar", "python3"].iter().any(|p| joedit::core::shared::has_program(p)) && joedit::core::shared::has_program("curl")
}

#[cfg(unix)]
#[test]
fn two_installers_at_once_never_mix_or_undo_each_other() {
    if !has_installer_tools() {
        return skip("no unzip and no curl");
    }
    let (release, dir) = release_and_old_install("installed-race");
    let read = |name: &str| fs::read_to_string(dir.join(name)).unwrap_or_else(|_| format!("{name} is missing"));
    let parts = ["joedit", "packs/joedit_pack.py", "AGENTS.md", "LICENSE"];
    // A is part way (its old pack runtime is moved aside) when B starts: B changes nothing and says why.
    let mut first = installer(&dir, &release, "race-a", Some(4), Some(3)).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped()).spawn().unwrap();
    let paused = DIR.join("installer-moves-race-a.paused");
    assert!(wait_until(60.0, || paused.exists()), "the first installer never got to its third move");
    let second = installer(&dir, &release, "race-b", None, None).output().unwrap();
    assert_ne!(second.status.code(), Some(0), "the second installer ran while the first was swapping parts");
    let said = String::from_utf8_lossy(&second.stderr);
    assert!(said.contains("Another joEdit install or update is running"), "{said}");
    // A then stops after its next move: everything it changed is put back, and nothing of B's is lost (B did nothing).
    fs::write(DIR.join("installer-moves-race-a.go"), "").unwrap();
    let first = first.wait().unwrap();
    assert_ne!(first.code(), Some(0));
    for name in parts {
        assert_eq!(read(name), "old", "{name}");
    }
    assert_eq!(read(".models/kept"), "mine");
    assert_eq!(read("libs/ffmpeg/VERSION"), "old");
    assert!(!dir.join(".joedit-installing").exists(), "the lock was left behind");
    // A lock left by an installer that was stopped by force (its program is gone) is taken over.
    let gone = std::process::Command::new("true").spawn().unwrap();
    let gone_pid = gone.id();
    let _ = gone.wait_with_output();
    fs::create_dir_all(dir.join(".joedit-installing")).unwrap();
    fs::write(dir.join(".joedit-installing").join("pid"), gone_pid.to_string()).unwrap();
    assert_eq!(installer(&dir, &release, "race-c", None, None).output().unwrap().status.code(), Some(0));
    for name in &parts[1..] {
        assert_eq!(read(name), "new", "{name}");
    }
    assert!(read("joedit").contains("echo new"));
    // The add-ons and your own pack recipes are never replaced by an install.
    assert_eq!(read("libs/ffmpeg/VERSION"), "old");
    assert_eq!(read("packs/song/run.py"), "mine");
    // `joedit update` takes the same lock: while it holds it, install.sh waits its turn, and so does another update.
    let held = joedit::core::shared::take_install_lock(&dir).unwrap();
    let blocked = installer(&dir, &release, "race-d", None, None).output().unwrap();
    assert_ne!(blocked.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&blocked.stderr).contains(&format!("process {}", std::process::id())), "{}", String::from_utf8_lossy(&blocked.stderr));
    assert!(joedit::core::shared::take_install_lock(&dir).is_err());
    drop(held);
    assert!(!dir.join(".joedit-installing").exists());
    let names: Vec<String> = fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with(".joedit")).collect();
    assert!(names.is_empty(), "{names:?}");
}

#[cfg(unix)]
#[test]
fn install_sh_never_leaves_joedit_half_installed() {
    if !has_installer_tools() {
        return skip("no unzip and no curl");
    }
    let release = DIR.join("release.zip");
    make_zip(&release, &[("joEdit/joedit", "#!/bin/sh\necho new \"$@\"\n"), ("joEdit/libs/README.txt", "add-ons"), ("joEdit/packs/joedit_pack.py", "new"), ("joEdit/AGENTS.md", "new"), ("joEdit/LICENSE", "new")]);
    let dir = DIR.join("installed");
    let old_install = || {
        let _ = fs::remove_dir_all(&dir);
        for (name, content) in [("joedit", "old"), ("libs/ffmpeg/VERSION", "old"), ("packs/joedit_pack.py", "old"), ("packs/song/run.py", "mine"), ("AGENTS.md", "old"), ("LICENSE", "old"), (".models/kept", "mine")] {
            fs::create_dir_all(dir.join(name).parent().unwrap()).unwrap();
            fs::write(dir.join(name), content).unwrap();
        }
    };
    let read = |name: &str| fs::read_to_string(dir.join(name)).unwrap_or_else(|_| format!("{name} is missing"));
    // Stopped after each of its moves (two per part: the old one aside, the new one in): the old joEdit is back.
    for stop in 1..=8 {
        old_install();
        let code = install_sh(&dir, &release, Some(stop));
        assert_ne!(code, 0, "stopped after move {stop}");
        for name in ["joedit", "packs/joedit_pack.py", "AGENTS.md", "LICENSE"] {
            assert_eq!(read(name), "old", "stopped after move {stop}: {name}");
        }
        assert_eq!(read(".models/kept"), "mine");
    }
    // Not stopped: the new joEdit is in place and its setup ran; the add-ons, models and your own recipes are kept,
    // and nothing temporary is left.
    old_install();
    let installed = installer(&dir, &release, "single", None, None).output().unwrap();
    assert_eq!(installed.status.code(), Some(0), "{}", String::from_utf8_lossy(&installed.stderr));
    assert!(String::from_utf8_lossy(&installed.stdout).contains("new setup"), "setup did not run");
    for name in ["packs/joedit_pack.py", "AGENTS.md", "LICENSE"] {
        assert_eq!(read(name), "new", "{name}");
    }
    assert_eq!(read("libs/ffmpeg/VERSION"), "old");
    assert_eq!(read("packs/song/run.py"), "mine");
    assert_eq!(read(".models/kept"), "mine");
    let names: Vec<String> = fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with(".joedit")).collect();
    assert!(names.is_empty(), "{names:?}");
}
