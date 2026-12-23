//! joEdit: one entry point for every tool.
//! Usage: joedit <area> <command> ...   (areas: film, picture, video, sound, look, listen, graphics, fx, movie, voice, music, 3d)
//!        joedit doctor | setup | check <file> | packs | install <add-on, model, asset or pack> | bench | jobs | update
//!        joedit guide [topic ...]  (the craft and every command, one topic at a time)
//!        joedit --version  (joEdit X.Y.Z)
//!        joedit            (lists every command)
//! This file also holds the top-level commands: doctor, setup, check, bench, jobs, update and guide.
//! It is the program, and also the library's `joedit::cli` module (movie render uses `check`).

use joedit::areas::{film, fx, graphics, listen, look, movie, music, picture, sound, three_d, video, voice};
use joedit::core::shared::*;
use std::fs;
use std::path::Path;

// Each area is a group of commands: joedit <area> <command>.
fn areas() -> Vec<(&'static str, Commands)> {
    vec![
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
    ]
}

// ---------- doctor: is this computer ready? ----------

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Tool {
    pub name: String,
    pub found: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub needed_for: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub optional: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
}

// First line of a program's version text, or "" if the program is missing.
fn version_of(program: &str, args: &[&str]) -> String {
    run(program, args).map(|text| text.trim().lines().next().unwrap_or("").to_string()).unwrap_or_default()
}

/// Describe the processor, the graphics chip and memory, which decide how fast (and how big) AI packs can run.
pub fn machine() -> Value {
    let h = hardware();
    let note = if h.unified {
        "Apple Silicon: the GPU shares the RAM, fast for AI packs".to_string()
    } else if h.vram_gb > 0.0 {
        format!("{} GB GPU memory; packs move parts of big models to RAM when they don't fit, so RAM matters too", h.vram_gb)
    } else {
        "no GPU found: AI packs run on the CPU, slower".to_string()
    };
    let mut system = sysinfo::System::new();
    system.refresh_cpu_list(sysinfo::CpuRefreshKind::nothing());
    let cpu = system.cpus().first().map(|c| c.brand().trim().to_string()).filter(|b| !b.is_empty()).unwrap_or_else(|| "unknown".into());
    let mut facts = Answer::new();
    facts.insert("system".into(), json!(format!("{} {}", platform(), arch())));
    facts.insert("cpu".into(), json!(cpu));
    facts.insert("cores".into(), json!(system.cpus().len()));
    facts.insert("memoryGB".into(), json!(h.ram_gb));
    if let Some(free) = h.free_ram_gb {
        facts.insert("freeMemoryGB".into(), json!(free));
    }
    facts.insert("gpu".into(), json!(h.gpu));
    facts.insert("gpuMemoryGB".into(), json!(h.vram_gb));
    if let Some(free) = h.free_vram_gb {
        facts.insert("freeGpuMemoryGB".into(), json!(free));
    }
    facts.insert("diskFreeGB".into(), json!(h.disk_free_gb));
    facts.insert("note".into(), json!(note));
    Value::Object(facts)
}

// Chrome renders HTML pages (graphics render/still, movie scenes with "html"). Titles, captions and canvas use Skia.
fn chrome() -> Tool {
    let needed_for = "HTML pages: graphics render and still, movie scenes with \"html\"".to_string();
    match graphics::find_chrome() {
        Ok(path) => Tool { name: "chrome".into(), found: true, version: Some(path), needed_for, optional: Some(true), ..Default::default() },
        Err(_) => Tool {
            name: "chrome".into(),
            needed_for,
            optional: Some(true),
            fix: Some(format!("install Google Chrome, or: {CLI} install browser")),
            ..Default::default()
        },
    }
}

// Blender renders the 3d area. Found the same way 3d.rs finds it (app folders too, not only the PATH).
fn blender() -> Tool {
    let needed_for = "3d (Blender scenes, 3D titles, turntables)".to_string();
    match three_d::find_blender() {
        Ok(path) => {
            let version = version_of(&path, &["--version"]);
            let version = if version.is_empty() { path.clone() } else { version };
            Tool { name: "blender".into(), found: true, version: Some(version), path: Some(path), needed_for, optional: Some(true), ..Default::default() }
        }
        Err(error) => {
            let message = error.to_string();
            let fix = message.split_once("Install it: ").map(|(_, fix)| fix.to_string()).unwrap_or(message);
            Tool { name: "blender".into(), needed_for, optional: Some(true), fix: Some(fix), ..Default::default() }
        }
    }
}

// joEdit's engine: the Rust libraries built into the program (versions from Cargo.lock), and what each does.
const LIBRARIES: &[(&str, &str)] = &[
    ("skia-safe", "Skia drawing: text, titles, captions, motion graphics, pictures"),
    ("image", "picture files: reading, writing, resizing"),
    ("web-audio-api", "sound mixing, effects and synthesis (Web Audio)"),
    ("ort", "runs AI models on the onnxruntime add-on (libs/onnxruntime): speech to text, voices, cutout, depth, search by meaning"),
    ("tokenizers", "turns text into tokens for the AI models"),
    ("rustysynth", "plays MIDI scores with the instruments SoundFont (music compose)"),
    ("wgpu", "the graphics chip (Metal, Vulkan, DirectX 12): GPU effects, particles, transitions and shaders, without a window"),
    ("libloading", "loads the raylib add-on (libs/raylib) for the live preview window"),
    ("rquickjs", "runs agent-written JavaScript (canvas drawings, sound designs)"),
    ("tungstenite", "talks to Chrome (DevTools protocol) for HTML pages"),
    ("ureq", "downloads for install and update (nothing else goes online)"),
];

/// Check everything joEdit needs and say exactly how to install what is missing.
/// Groups: what joEdit needs (ffmpeg and the built-in engine), add-ons (downloaded on request), downloads for AI
/// (models, assets, packs), and optional outside programs. Agents install optional ones only when a task needs them.
pub fn doctor() -> Result<Answer> {
    let tool = |name: &str, args: &[&str], needed_for: &str, fix: String| -> Tool {
        let version = version_of(name, args);
        if version.is_empty() {
            Tool { name: name.into(), needed_for: needed_for.into(), fix: Some(fix), ..Default::default() }
        } else {
            Tool { name: name.into(), found: true, version: Some(version), needed_for: needed_for.into(), ..Default::default() }
        }
    };
    let fix = if is_source_checkout() {
        format!("this source checkout's FFmpeg is fetched by the build into {}: run cargo build --release", path_string(LIBS.join("ffmpeg")))
    } else {
        format!("{CLI} setup (installs the ffmpeg add-on)")
    };
    // joEdit's ffmpeg and ffprobe: their paths are shown so they can be run directly for anything joEdit has no command for.
    let tools = vec![
        Tool { path: Some(FFMPEG.clone()), ..tool("ffmpeg", &["-version"], "video, sound, look, listen, movie, check", fix.clone()) },
        Tool { path: Some(FFPROBE.clone()), ..tool("ffprobe", &["-version"], "reading media files (every area)", fix) },
    ];
    // Add-ons: optional, each installed with one command when a task needs it (ffmpeg is in tools above).
    let add_ons: Vec<Value> = ADD_ONS
        .iter()
        .filter(|a| a.name != "ffmpeg")
        .map(|a| {
            let (found, current) = ((a.found)(), (a.current)());
            let mut entry = json!({ "name": a.name, "found": found, "neededFor": a.does, "optional": true });
            if !(a.supported)() {
                entry["note"] = json!("not made for this system");
            } else if !found {
                entry["fix"] = json!(format!("{CLI} install {}", a.name));
            } else if !current && !is_source_checkout() {
                entry["fix"] = json!(format!("{CLI} setup (brings it up to this version)"));
            }
            entry
        })
        .collect();
    // Outside programs that unlock extra areas. Install one only when a task needs it.
    let optional = vec![chrome(), blender(), Tool { optional: Some(true), ..tool("uv", &["--version"], "Python AI packs: song, image, videogen", UV_INSTALL.to_string()) }];

    // The libraries, fonts and transitions are built into the program.
    let versions: Vec<&str> = CRATE_VERSIONS.split(',').collect();
    let mut list: Vec<String> = LIBRARIES
        .iter()
        .map(|(name, does)| {
            let version = versions.iter().find_map(|v| v.strip_prefix(&format!("{name} "))).unwrap_or("built in");
            format!("{name} {version}: {does}")
        })
        .collect();
    list.push("gl-transitions 1.43.0: transition shaders for fx and movies".into());
    list.push(format!("fonts: {} (SIL Open Font License)", FONT_FAMILIES.iter().map(|(_, family)| *family).collect::<Vec<_>>().join(", ")));
    let ready = tools.iter().all(|t| t.found);
    let next = [
        if ready { "Everything needed is installed. Read AGENTS.md to start." } else { "Install what is missing (see each 'fix'), then run doctor again." },
        "Add-ons, AI models, assets, packs and optional programs unlock extra features. Everything runs offline on this computer;",
        &format!("add one only when a task needs it ({CLI} install <name>)."),
    ]
    .join(" ");
    answer(json!({
        "ready": ready,
        "tools": tools,
        "addOns": add_ons,
        "libraries": { "found": true, "list": list },
        "optional": optional,
        "machine": machine(),
        "models": list_models(),
        "assets": list_assets(),
        "packs": list_packs(),
        "next": next,
    }))
}

// ---------- check: quality control before anyone sees it ----------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Problem {
    pub problem: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    pub fix: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub passed: bool,
    pub duration: f64,
    pub has_video: bool,
    pub has_audio: bool,
    pub problems: Vec<Problem>,
    pub notes: Vec<String>,
}

// Suggest how to cut out a bad part, depending on where it is.
fn cut_fix(file: &str, start: f64, end: f64, duration: f64) -> String {
    let name = json_text(&file);
    if start < 0.1 {
        return format!("cut the start: {CLI} video trim {name} fixed.mp4 --start {} --end {}", round(end), round(duration));
    }
    if end > duration - 0.1 {
        return format!("cut the end: {CLI} video trim {name} fixed.mp4 --start 0 --end {}", round(start));
    }
    format!("cut it out: video trim the part before {}s and after {}s, then video concat them", round(start), round(end))
}

/// Black and frozen stretches of a video's picture, as [start, end] seconds (the slow part of check: every frame is read).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PictureMoments {
    pub black: Vec<[f64; 2]>,
    pub frozen: Vec<[f64; 2]>,
}

pub fn picture_moments(file: &str) -> Result<PictureMoments> {
    let duration = probe(file)?.duration();
    // pix_th 0.03: only near-pure black counts, so dark design colors (like #0B0B0F) are not reported.
    // pic_th 0.999: a frame is black only if 99.9% of it is, so a title on a dark card is not reported.
    let log = analyze(file, "video", "blackdetect=d=0.5:pix_th=0.03:pic_th=0.999,freezedetect=n=-60dB:d=2")?;
    let pattern = |text: &str| regex::Regex::new(text).expect("pattern");
    let black = pattern(r"black_start:\s*([\d.]+)\s+black_end:\s*([\d.]+)").captures_iter(&log).map(|m| [js_number(&m[1]), js_number(&m[2])]).collect();
    let freeze_ends: Vec<f64> = pattern(r"freeze_end: ([\d.]+)").captures_iter(&log).map(|m| js_number(&m[1])).collect();
    let frozen = pattern(r"freeze_start: ([\d.]+)")
        .captures_iter(&log)
        .enumerate()
        .map(|(n, m)| [js_number(&m[1]), freeze_ends.get(n).copied().unwrap_or(duration)])
        .collect();
    Ok(PictureMoments { black, frozen })
}

/// Look for black picture, frozen picture, long silence and bad loudness. Every problem comes with a joEdit
/// command that fixes it. moments: the picture's black and frozen stretches when already known (movie render
/// reuses them with a cached picture).
pub fn check(file: &str, moments: Option<PictureMoments>) -> Result<Report> {
    let data = probe(file)?;
    let duration = data.duration();
    // Cover art inside music files counts as a "video" stream, so it is ignored here.
    let has_video = data.streams.iter().any(|s| s.codec_type == "video" && s.disposition.attached_pic != 1);
    let has_audio = data.streams.iter().any(|s| s.codec_type == "audio");
    let mut problems = Vec::new();
    let mut notes = Vec::new();
    let span = |start: f64, end: f64| Some(format!("{}-{}", format_time(start), format_time(end)));

    // The picture and the sound are read at the same time (each is a full pass over the file).
    let (moments, sound) = std::thread::scope(|scope| {
        let picture = scope.spawn(|| match moments {
            Some(moments) => Ok(moments),
            None if has_video => picture_moments(file),
            None => Ok(PictureMoments::default()),
        });
        let sound = has_audio.then(|| -> Result<_> {
            let level = listen::loudness(file)?;
            // Long silences, unless the whole sound is silent (already reported by loudness).
            let gaps = if level.lufs > -60.0 { listen::silences(file, -50.0, 2.0)?.silences } else { Vec::new() };
            Ok((level, gaps))
        });
        (picture.join().unwrap_or_else(|_| Err(anyhow!("the picture check crashed"))), sound)
    });

    // Picture and sound that end far apart: usually a cut that kept more of one than the other, so they drift.
    let lengths = |kind: &str| data.streams.iter().find(|s| s.codec_type == kind && s.disposition.attached_pic != 1).and_then(|s| s.duration);
    if let (Some(picture), Some(sound)) = (lengths("video"), lengths("audio"))
        && (picture - sound).abs() > 0.3
    {
        let shorter = picture.min(sound);
        problems.push(Problem {
            problem: format!("the picture ({}s) and the sound ({}s) end {}s apart", round(picture), round(sound), round((picture - sound).abs())),
            at: span(shorter, picture.max(sound)),
            fix: format!("cut both to the shorter one: {CLI} video trim {} fixed.mp4 --start 0 --end {}", json_text(&file), round(shorter)),
        });
    }

    if has_video {
        let PictureMoments { black, frozen } = moments?;
        for [start, end] in black {
            problems.push(Problem { problem: "black picture".into(), at: span(start, end), fix: cut_fix(file, start, end, duration) });
        }
        for [start, end] in frozen {
            problems.push(Problem { problem: "frozen picture (nothing moves)".into(), at: span(start, end), fix: cut_fix(file, start, end, duration) });
        }
    }

    if let Some(sound) = sound {
        let (level, gaps) = sound?;
        for issue in &level.issues {
            // For a video, the fixed sound also has to be put back into the video.
            let put_back = format!(", then: {CLI} video add-audio {} fixed.mp4 --audio fixed-sound.wav", json_text(&file));
            let fix = if has_video && issue.fix.contains("fixed-sound.wav") { format!("{}{put_back}", issue.fix) } else { issue.fix.clone() };
            problems.push(Problem { problem: issue.problem.clone(), at: None, fix });
        }
        notes.push(format!("loudness {} LUFS, peak {} dB", level.lufs, level.peak));
        for gap in gaps {
            let fix = if has_video {
                cut_fix(file, gap.start, gap.end, duration)
            } else {
                format!("{CLI} sound trim to remove {}s-{}s", round(gap.start), round(gap.end))
            };
            problems.push(Problem { problem: format!("{}s of silence", gap.duration), at: span(gap.start, gap.end), fix });
        }
    } else if has_video {
        notes.push(format!("no sound track (add one with: {CLI} video add-audio)"));
    }

    Ok(Report { passed: problems.is_empty(), duration: round(duration), has_video, has_audio, problems, notes })
}

// ---------- bench: how fast are the AI packs on this computer? ----------

/// One fixed job per installed pack, run twice: "cold" (the models load first) and "warm" (the worker has them).
/// Reports time, peak RAM and (on NVIDIA) peak GPU memory, so changes and computers can be compared.
/// clone (an AI model that runs inside joEdit, no longer a pack) is timed too, last: its models stay loaded here.
pub fn bench(only: &[String], output: &str) -> Result<Answer> {
    let mut all = list_packs();
    all.push(PackInfo { name: "clone".into(), description: String::new(), installed: is_model_installed("clone"), supported: true });
    let unknown: Vec<&str> = only.iter().filter(|name| !all.iter().any(|p| &p.name == *name)).map(String::as_str).collect();
    if !unknown.is_empty() {
        bail!("Unknown pack {}. Packs: {}", unknown.join(", "), all.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(", "));
    }
    let packs: Vec<PackInfo> = all.into_iter().filter(|p| p.installed && (only.is_empty() || only.contains(&p.name))).collect();
    let folder = make_temp_dir("joedit-bench-")?;
    let file = |name: &str| file_in(&folder, name);
    // The job each pack does (n = 1 cold, 2 warm).
    let job = |name: &str, n: u32| -> Option<(&'static str, Result<Answer>)> {
        let seed = Some(f64::from(n));
        Some(match name {
            "image" => (
                "768x768 picture",
                picture::generate(&file(&format!("picture-{n}.png")), &picture::Generate { prompt: "a lighthouse on a cliff at dawn, film photo".into(), width: Some(768.0), height: Some(768.0), seed, ..Default::default() }),
            ),
            "song" => ("30 s instrumental song", music::song(&file(&format!("song-{n}.wav")), "upbeat indie pop, guitar, drums, bass", &music::SongOptions { duration: Some(30.0), seed, ..Default::default() })),
            "clone" => ("one cloned sentence", {
                let sample = file("voice.wav");
                let spoken = if Path::new(&sample).exists() {
                    Ok(Answer::new())
                } else {
                    let engine = if has_program("say") { "say" } else { "kokoro" };
                    let text = "This is a short sample of a speaking voice, used to measure how fast cloning runs.";
                    voice::speak(&sample, text, &voice::SpeakOptions { engine: Some(engine.into()), ..Default::default() })
                };
                spoken.and_then(|_| {
                    voice::clone(&file(&format!("clone-{n}.wav")), &sample, "Every computer can make something wonderful.", "a synthetic voice made by joEdit bench, no person's voice", 0.5, 0.5)
                })
            }),
            "videogen" => (
                "5 s clip, 832x480",
                video::generate(&file(&format!("clip-{n}.mp4")), &video::GenerateVideo { prompt: "waves rolling onto a beach at sunset".into(), seconds: Some(5.0), width: Some(832.0), height: Some(480.0), seed, ..Default::default() }),
            ),
            _ => return None,
        })
    };
    stop_workers(); // start cold
    let mut results = Vec::new();
    for pack in &packs {
        let mut runs = Vec::new();
        let mut name_of_job = "";
        for (n, kind) in ["cold", "warm"].iter().enumerate() {
            let started = std::time::Instant::now();
            let Some((what, result)) = job(&pack.name, n as u32 + 1) else { break };
            name_of_job = what;
            match result {
                Ok(result) => runs.push(json!({
                    "kind": kind,
                    "seconds": round_to(started.elapsed().as_secs_f64(), 1),
                    "workSeconds": result.get("seconds"),
                    "loadSeconds": result.get("loadSeconds"),
                    "ramGb": result.get("ramGb"),
                    "vramGb": result.get("vramGb"),
                })),
                Err(error) => {
                    runs.push(json!({ "kind": kind, "error": format!("{error:#}").lines().next().unwrap_or("") }));
                    break;
                }
            }
        }
        if !name_of_job.is_empty() {
            results.push(json!({ "pack": pack.name, "job": name_of_job, "runs": runs }));
        }
        stop_workers(); // free its memory before the next pack
    }
    remove_folder(&folder);
    let report = json!({ "date": iso_now(), "machine": machine(), "results": results });
    if !output.is_empty() {
        fs::write(output, json_pretty(&report))?;
    }
    answer(report)
}

// ---------- update: the newest release, in place ----------

/// Replace this joEdit (a release folder) with the newest release: the program, AGENTS.md, LICENSE and the pack
/// runtime (packs/joedit_pack.py), then run the new program's `setup` (add-ons and pack recipes up to the new version).
/// Your add-ons, models, assets, packs, jobs and caches (libs/, .models, .assets, .packs, .jobs, .joedit-cache) are kept.
/// check: only say whether there is a newer one. This, setup and `install` are the only commands that go online.
pub fn update(check: bool) -> Result<Answer> {
    if is_source_checkout() {
        bail!("This is a source checkout: update with `git pull` and `cargo build --release`.");
    }
    // The program's real path (not a link to it), read now: after the swap, Linux names the running (deleted)
    // program "joedit.old (deleted)".
    let exe = std::env::current_exe()?;
    let exe = dunce::canonicalize(&exe).unwrap_or(exe);
    // A program that installed this joEdit and keeps it at the version it needs says so in managed-by.json next to
    // it ({"name": "Core Editor", "update": "core-editor update"}): it does the updates.
    let managed = exe.with_file_name("managed-by.json");
    if !check && managed.exists() {
        let host = read_json(&path_string(&managed)).unwrap_or_default();
        let name = host["name"].as_str().unwrap_or("another program");
        let how = host["update"].as_str().map(|command| format!("run `{command}`")).unwrap_or_else(|| format!("update it through {name}"));
        bail!("This joEdit is managed by {name}, which keeps it at the version it needs: to update, {how}.");
    }
    let latest = latest_release()?;
    let available = is_newer_version(&latest, VERSION);
    if check {
        return answer(json!({ "current": VERSION, "latest": latest, "updateAvailable": available }));
    }
    if !available {
        return answer(json!({ "from": VERSION, "to": VERSION, "updated": false, "changedPacks": [], "note": format!("joEdit {VERSION} is the newest release.") }));
    }
    let Some(zip_name) = release_zip() else { bail!("There is no joEdit release for {} {}.", platform(), arch()) };
    {
        // One install or update at a time (install.sh and install.ps1 take the same lock), held until the swap is
        // done and let go before setup (which takes it for each add-on it installs).
        let _lock = take_install_lock(&LIB)?;
        // Work folders left by an update that was stopped by force (none is running: this one holds the lock). One that
        // still holds old parts (old-joedit_pack.py ...) that could not be put back is kept.
        for entry in fs::read_dir(&*LIB)?.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let holds_old = fs::read_dir(entry.path()).into_iter().flatten().flatten().any(|e| e.file_name().to_string_lossy().starts_with("old-"));
            if (name == ".update" || name.starts_with(".update-")) && !holds_old {
                remove_folder(&entry.path());
            }
        }
        let work = LIB.join(format!(".update-{}-{}", std::process::id(), random_id(6)));
        fs::create_dir_all(&work)?;
        let (result, kept_safe) = download_and_swap(&latest, zip_name, &work, &exe);
        // The work folder holds the old parts only when they could not all be put back: then it stays.
        if kept_safe {
            remove_folder(&work);
        }
        result?;
    }
    // The new program (now at the same path) brings the add-ons and pack recipes up to its version.
    let mut setup = std::process::Command::new(&exe);
    setup.arg("setup").env("JOEDIT_HOME", &*LIB).stdin(std::process::Stdio::null()).stderr(std::process::Stdio::inherit());
    let ran = output_safely(&mut setup);
    let said = ran.as_ref().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    let setup_answer: Value = serde_json::from_str(said.trim()).unwrap_or(Value::Null);
    let mut made = answer(json!({ "from": VERSION, "to": latest, "updated": true, "changedPacks": setup_answer["changedPacks"].as_array().cloned().unwrap_or_default() }))?;
    if !ran.is_ok_and(|o| o.status.success()) {
        made.insert("next".into(), json!(format!("joEdit {latest} is in place, but its setup did not finish: run {CLI} setup")));
    } else if let Some(next) = setup_answer["next"].as_str() {
        made.insert("next".into(), json!(next));
    }
    Ok(made)
}

// Download the release into `work` and swap it in. Answers whether it worked, and whether every old part is back in
// place or was replaced (false: some are still in `work`).
fn download_and_swap(latest: &str, zip_name: &str, work: &Path, exe: &Path) -> (Result<()>, bool) {
    let prepared = (|| -> Result<_> {
        let zip = work.join("joEdit.zip");
        eprintln!("Downloading joEdit {latest} ({zip_name})");
        let release = format!("{RELEASES}/download/v{latest}"); // that release, also if a newer one appears meanwhile
        download(&format!("{release}/{zip_name}"), &zip)?;
        let sums = work.join("SHA256SUMS");
        download(&format!("{release}/SHA256SUMS"), &sums)?;
        if !fs::read_to_string(&sums)?.contains(&format!("{}  {zip_name}", sha256_of(&zip)?)) {
            bail!("The download of {zip_name} is not the released file (its checksum differs): nothing was changed. Try again.");
        }
        unzip(&zip, &work.join("new"))?;
        // The zip holds a joEdit/ folder, or (Windows) the files themselves.
        let new = if work.join("new").join("joEdit").is_dir() { work.join("new").join("joEdit") } else { work.join("new") };
        if !new.join("packs").join("joedit_pack.py").exists() {
            bail!("The download is not a joEdit release (no joEdit/packs/joedit_pack.py inside).");
        }
        let program = new.join(exe_name("joedit"));
        if !program.exists() {
            bail!("The download is missing the joedit program: nothing was changed.");
        }
        // The new program goes next to the old one first, so a full disk fails here, before anything changed.
        let incoming = exe.with_file_name(exe_name("joedit.new"));
        fs::copy(&program, &incoming)?;
        Ok((new, incoming))
    })();
    let (new, incoming) = match prepared {
        Ok(prepared) => prepared,
        Err(error) => return (Err(error), true),
    };
    let (swapped, all_back) = swap_in(&new, work, exe, &incoming);
    if let Err(error) = swapped {
        let _ = fs::remove_file(&incoming);
        if all_back {
            return (Err(anyhow!("The update failed and joEdit {VERSION} was put back: {error:#}")), true);
        }
        return (Err(anyhow!("The update failed ({error:#}) and some old parts could not be put back: they are in {}. Move them back into {}.", path_string(work), path_string(&*LIB))), false);
    }
    (Ok(()), true)
}

// Move the new AGENTS.md, LICENSE, packs/joedit_pack.py and program into place (libs/ and the pack recipes are
// left alone: add-ons and packs are yours, and setup brings them up to date). The old ones are moved aside first,
// and put back if any step fails, so joEdit is never left half updated.
// Answers whether it worked, and whether every old part is back in place after a failure.
fn swap_in(new: &Path, work: &Path, exe: &Path, incoming: &Path) -> (Result<()>, bool) {
    let mut moved: Vec<(std::path::PathBuf, std::path::PathBuf)> = Vec::new(); // (where it was, where it is kept)
    let result = (|| -> Result<()> {
        for name in ["AGENTS.md", "LICENSE", "packs/joedit_pack.py"] {
            let (from, place) = (new.join(name), LIB.join(name));
            if !from.exists() {
                continue;
            }
            let kept = work.join(format!("old-{}", name.replace('/', "-")));
            if place.exists() {
                fs::rename(&place, &kept)?;
                moved.push((place.clone(), kept));
            }
            if let Some(folder) = place.parent() {
                fs::create_dir_all(folder)?;
            }
            fs::rename(&from, &place)?;
        }
        // The program: Windows cannot replace a running program, but it can rename it (the old one is deleted next start).
        let kept = exe.with_file_name(exe_name("joedit.old"));
        let _ = fs::remove_file(&kept);
        fs::rename(exe, &kept)?;
        moved.push((exe.to_path_buf(), kept.clone()));
        fs::rename(incoming, exe)?;
        fs::create_dir_all(LIB.join("libs"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(exe, fs::Permissions::from_mode(0o755))?;
            let _ = fs::remove_file(&kept); // a running program can be deleted on macOS and Linux
        }
        Ok(())
    })();
    let mut all_back = true;
    if result.is_err() {
        // Only this update changes the folder now (it holds the install lock), so what is in each place is its own.
        for (place, kept) in moved.iter().rev() {
            let _ = fs::remove_file(place);
            all_back &= fs::rename(kept, place).is_ok();
        }
    }
    (result, all_back)
}

// ---------- guide: the craft and every command, one topic at a time ----------

/// The guide's topics, in the order they are listed: (name, text). They are built into the program, so an installed
/// joEdit always has the guide of its own version. "film" is AGENTS.md, the page agents start from.
pub const GUIDE: &[(&str, &str)] = &[
    ("film", include_str!("AGENTS.md")),
    ("ad", include_str!("guide/ad.md")),
    ("story", include_str!("guide/story.md")),
    ("explainer", include_str!("guide/explainer.md")),
    ("social", include_str!("guide/social.md")),
    ("music-video", include_str!("guide/music-video.md")),
    ("product", include_str!("guide/product.md")),
    ("footage", include_str!("guide/footage.md")),
    ("camera", include_str!("guide/camera.md")),
    ("cutting", include_str!("guide/cutting.md")),
    ("type", include_str!("guide/type.md")),
    ("colour", include_str!("guide/colour.md")),
    ("sound", include_str!("guide/sound.md")),
    ("prompts", include_str!("guide/prompts.md")),
    ("picture", include_str!("guide/picture.md")),
    ("video", include_str!("guide/video.md")),
    ("voice", include_str!("guide/voice.md")),
    ("music", include_str!("guide/music.md")),
    ("graphics", include_str!("guide/graphics.md")),
    ("fx", include_str!("guide/fx.md")),
    ("3d", include_str!("guide/3d.md")),
    ("look", include_str!("guide/look.md")),
    ("listen", include_str!("guide/listen.md")),
    ("movie", include_str!("guide/movie.md")),
    ("setup", include_str!("guide/setup.md")),
];

const GUIDE_USAGE: &str = "guide [topic ...]  → the craft and every command, one topic at a time (alone: the list of topics)";

// Print these topics, or the list of topics. Plain text, not JSON: it is written to be read.
fn guide(topics: &[String]) -> i32 {
    let names: Vec<&str> = GUIDE.iter().map(|(name, _)| *name).collect();
    if let Some(unknown) = topics.iter().find(|topic| !topic.starts_with("--") && !names.contains(&topic.as_str())) {
        let guess = closest(unknown, &names).map(|g| format!(" Did you mean \"{g}\"?")).unwrap_or_default();
        eprintln!("There is no guide topic \"{unknown}\".{guess} Topics: {}", names.join(", "));
        return 1;
    }
    let chosen: Vec<&str> = topics.iter().filter_map(|topic| GUIDE.iter().find(|(name, _)| name == topic)).map(|(_, text)| *text).collect();
    if !chosen.is_empty() {
        // Reading only the start (`| head`) closes the pipe early: that is fine.
        let _ = std::io::Write::write_all(&mut std::io::stdout(), chosen.join("\n").as_bytes());
        return 0;
    }
    println!("{CLI} guide <topic ...>\n");
    for (name, text) in GUIDE {
        // Each topic opens with "# name: what it is about".
        let title = text.lines().next().unwrap_or("");
        println!("  {name:<12} {}", title.split_once(": ").map_or(title, |(_, about)| about));
    }
    0
}

// ---------- the CLI ----------

// Top-level commands: joedit <command>.
fn tools() -> Commands {
    Commands::from([
        ("doctor", Command::new("doctor", |_| doctor())),
        (
            "setup",
            Command::new("setup  → installs what every install needs (the ffmpeg add-on) and brings add-ons and packs up to this version (offline when all match)", |_| setup_folder()),
        ),
        ("check", Command::new("check <file>", |a| answer(check(&require_file(a.arg(0))?, None)?))),
        (
            "packs",
            Command::new("packs  → add-ons, AI models, assets and packs, and which are installed", |_| {
                answer(json!({ "addOns": list_add_ons(), "models": list_models(), "assets": list_assets(), "packs": list_packs() }))
            }),
        ),
        (
            "install",
            Command::new("install <film, or an add-on, model, asset or pack> [--extra z-image,upscale] [--accept-licence]  (film: everything a film needs; --extra: more models of a pack: song has sft,base,xl; image has z-image,upscale; videogen has 14b; --accept-licence: for a model whose licence has conditions, after reading them)", |a| {
                if a.arg(0) == "film" { film::install_film(&film::Engines::here()) } else { install(a.arg(0), a.flag("extra").unwrap_or(""), a.is_true("accept-licence")) }
            }),
        ),
        (
            "bench",
            Command::new("bench [--only image,song] [--save bench.json]  → time, RAM and GPU memory of each installed AI pack (cold and warm)", |a| {
                let only: Vec<String> = a.flag("only").map(|o| o.split(',').map(|s| s.trim().to_string()).collect()).unwrap_or_default();
                bench(&only, a.flag("save").unwrap_or(""))
            }),
        ),
        (
            "jobs",
            Command::new("jobs list | wait <id> [--timeout 3600] | cancel <id> | stop   (commands run with --background; stop frees the AI packs' memory)", |a| {
                let (action, id) = (a.arg(0), a.arg(1));
                if action == "list" || action.is_empty() {
                    let workers: Vec<Value> = list_packs()
                        .into_iter()
                        .filter_map(|p| {
                            let Value::Object(worker) = pack_worker(&p.name)? else { return None };
                            let mut entry = Answer::from_iter([("pack".to_string(), json!(p.name))]);
                            entry.extend(worker);
                            entry.contains_key("state").then_some(Value::Object(entry))
                        })
                        .collect();
                    return answer(json!({ "jobs": list_jobs(), "workers": workers }));
                }
                if action == "stop" {
                    return answer(json!({ "stopped": stop_workers() }));
                }
                if id.is_empty() {
                    bail!("Give the job id: {CLI} jobs {action} <id>  (see: {CLI} jobs list)");
                }
                match action {
                    "wait" => answer(json!({ "job": wait_job(id, optional_number_flag(a, "timeout", 3600.0)?)? })),
                    "cancel" => answer(json!({ "job": cancel_job(id)? })),
                    _ => bail!("Unknown jobs action \"{action}\": use list, wait, cancel or stop."),
                }
            }),
        ),
        (
            "update",
            Command::new("update [--check]  → the newest joEdit release, installed in place (your models, assets and packs are kept; --check only looks)", |a| update(a.is_true("check"))),
        ),
    ])
}

// The full command list, one line each.
fn help(areas: &[(&str, Commands)], tools: &Commands) {
    println!("joEdit: pictures, video and sound for AI agents. Read AGENTS.md first.\n");
    println!("Usage: {CLI} <area> <command> ...\n");
    for (area, commands) in areas {
        for command in commands.values() {
            println!("  {area} {}", command.usage);
        }
        println!();
    }
    for command in tools.values() {
        println!("  {}", command.usage);
    }
    println!("  {GUIDE_USAGE}");
    println!("  --version  → joEdit {VERSION}");
}

/// Run joEdit with these arguments (without the program name) and return the exit code.
pub fn run_joedit(argv: &[String]) -> i32 {
    let areas = areas();
    let tools = tools();
    let first = argv.first().map(String::as_str).unwrap_or("");
    if first == "--version" {
        println!("joEdit {VERSION}");
        return 0;
    }
    let rest = argv.get(1..).unwrap_or_default();
    if first == "guide" {
        return guide(rest);
    }
    let area = areas.iter().find(|(name, _)| *name == first);
    // The areas that have a command of this name.
    let home = |command: &str| -> Vec<&str> { areas.iter().filter(|(_, commands)| commands.contains_key(command)).map(|(name, _)| *name).collect() };
    let try_these = |command: &str| home(command).iter().map(|area| format!("{CLI} {area} {command}")).collect::<Vec<_>>().join("  or  ");
    if let Some((name, commands)) = area {
        let wanted = rest.first().map(String::as_str).unwrap_or("");
        if !wanted.is_empty() && !commands.contains_key(wanted) && !home(wanted).is_empty() {
            // A command asked for in the wrong area, e.g. "video sheet": say where it lives.
            eprintln!("\"{wanted}\" is not a {name} command. Try: {}", try_these(wanted));
            return 1;
        }
        return run_cli(&format!("joEdit {name}: {CLI} {name} <command> ..."), commands, rest);
    }
    if tools.contains_key(first) {
        return run_cli("joEdit", &tools, argv);
    }
    if !first.is_empty() && !home(first).is_empty() {
        // A command name without its area, e.g. "trim": show the full command.
        eprintln!("\"{first}\" needs its area. Try: {}", try_these(first));
        return 1;
    }
    let mut code = 0;
    if !first.is_empty() && first != "help" {
        let mut names: Vec<&str> = areas.iter().map(|(name, _)| *name).collect();
        names.extend(tools.keys().copied());
        names.push("guide");
        let guess = closest(first, &names).map(|g| format!(" Did you mean \"{g}\"?")).unwrap_or_default();
        eprintln!("Unknown area or command: {first}.{guess}\n");
        code = 1;
    }
    help(&areas, &tools);
    code
}

pub fn main() {
    // Microsoft's ONNX Runtime sends usage data to Microsoft, keeps a device ID for it, and may wait for the upload
    // forever as the program ends. joEdit is local only: off, here before any thread starts, and in the packs it runs.
    unsafe { std::env::set_var("ORT_DISABLE_TELEMETRY", "1") };
    // An update on Windows leaves the old program and its libraries as joedit.old.exe and *.dll.old, and an add-on
    // install the files that were in use as libs/<add-on>/*.old: delete them now that they are not running.
    if cfg!(windows)
        && let Ok(exe) = std::env::current_exe()
    {
        let _ = fs::remove_file(exe.with_file_name("joedit.old.exe"));
        if let Some(Ok(entries)) = exe.parent().map(fs::read_dir) {
            for entry in entries.flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".dll.old")) {
                let _ = fs::remove_file(entry.path());
            }
        }
        remove_old_add_on_files();
    }
    let argv: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(run_joedit(&argv));
}
