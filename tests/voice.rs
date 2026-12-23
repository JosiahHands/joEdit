//! The voice area: Kokoro speech (ONNX Runtime, espeak-ng sounds), macOS say, voice cloning with consent
//! (the clone model) and stems (the stems model). Run with: cargo test --test voice

mod common;

use common::*;
use joedit::areas::{listen, sound, voice};
use joedit::core::shared::has_program;
use std::process::Command;
use std::sync::LazyLock;

const SENTENCE: &str = "The quick brown fox jumps over the lazy dog.";

// A short voice sample for clone: macOS say, or a tone where there is no say (clone refuses before it listens).
static SAMPLE: LazyLock<String> = LazyLock::new(|| {
    let sample = file("sample.aiff");
    if has_program("say") {
        let status = Command::new("say").args(["-o", &sample, "This is a sample of my voice for the test."]).status().expect("say");
        assert!(status.success());
    } else {
        run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=200:duration=3", &sample]);
    }
    sample
});

fn duration(path: &str) -> f64 {
    sound::info(path).unwrap().duration
}

#[test]
fn speak_with_kokoro_in_english_and_spanish() {
    if !has_model("kokoro") {
        return skip("kokoro model not installed");
    }
    let result = ok_json(&["voice", "speak", &file("fox.wav"), "--text", SENTENCE, "--voice", "am_michael"]);
    assert_eq!(result["engine"], "kokoro");
    assert_eq!(result["voice"], "am_michael");
    assert!(result["duration"].as_f64().unwrap() > 1.5);
    near(duration(&file("fox.wav")), result["duration"].as_f64().unwrap(), 0.1);
    // Spanish words (with accents) become espeak sounds.
    let spanish = ok_json(&["voice", "speak", &file("hola-es.wav"), "--text", "Hola a todos. Mañana vamos a la playa.", "--voice", "ef_dora"]);
    assert!(spanish["duration"].as_f64().unwrap() > 1.5);
    assert_eq!(cli(&["voice", "speak", &file("x.wav"), "--text", "hi", "--voice", "zz_nobody"]).code, 1);
    assert_eq!(cli(&["voice", "speak", &file("x.wav"), "--text", "  "]).code, 1);
}

#[test]
fn a_missing_espeak_language_file_is_written_again_so_speech_stays_the_same() {
    if !has_model("kokoro") {
        return skip("kokoro model not installed");
    }
    let text = "O cidadão português comeu pão.";
    let first = ok_json(&["voice", "speak", &file("pt-first.wav"), "--text", text, "--voice", "pf_dora"]);
    // The system cleaned an old file out of the espeak-ng data (its Brazilian Portuguese settings).
    let data = std::env::temp_dir().join("joedit-espeak-ng-data-0.3.0");
    let language_file = data.join("lang").join("roa").join("pt-BR");
    assert!(language_file.exists(), "{}", language_file.display());
    std::fs::remove_file(&language_file).unwrap();
    let again = ok_json(&["voice", "speak", &file("pt-again.wav"), "--text", text, "--voice", "pf_dora"]);
    assert!(language_file.exists());
    assert_eq!(again["duration"], first["duration"]);
    assert_eq!(std::fs::read(file("pt-again.wav")).unwrap(), std::fs::read(file("pt-first.wav")).unwrap());
}

#[test]
fn speak_with_kokoro_says_the_words_with_word_times() {
    if !has_model("kokoro") || !has_whisper() {
        return skip("kokoro or whisper model not installed");
    }
    let result = ok_json(&["voice", "speak", &file("spoken.wav"), "--text", SENTENCE, "--voice", "am_michael", "--words", &file("spoken.json")]);
    assert!(result["duration"].as_f64().unwrap() > 1.5);
    assert!(result["words"].as_u64().unwrap() >= 9);
    // The word times use the script's own spelling.
    let words: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(file("spoken.json")).unwrap()).unwrap();
    let last = words["words"].as_array().unwrap().last().unwrap().clone();
    assert_eq!(last["word"], "dog.");
    assert!(last["end"].as_f64().unwrap() <= result["duration"].as_f64().unwrap() + 0.1);
    let heard = ok_json(&["listen", "transcribe", &file("spoken.wav"), &file("heard.json"), "--model", "base"]);
    assert!(heard["text"].as_str().unwrap().to_lowercase().contains("quick brown fox"));
    assert_eq!(heard["language"], "en");
    assert_eq!(cli(&["voice", "speak", &file("x.wav"), "--text", "hi", "--voice", "zz_nobody"]).code, 1);
}

#[test]
fn speak_in_spanish_and_transcribe_finds_the_language() {
    if !has_model("kokoro") || !has_whisper() {
        return skip("kokoro or whisper model not installed");
    }
    ok(&["voice", "speak", &file("hola.wav"), "--text", "Hola a todos. Bienvenidos a nuestro estudio.", "--voice", "ef_dora"]);
    let heard = ok_json(&["listen", "transcribe", &file("hola.wav"), &file("hola.json")]);
    assert_eq!(heard["language"], "es");
    assert!(heard["text"].as_str().unwrap().to_lowercase().contains("bienvenidos"));
}

#[test]
fn speak_with_macos_say() {
    if !has_program("say") {
        return skip("say is macOS only");
    }
    ok(&["voice", "speak", &file("say.wav"), "--text", SENTENCE, "--engine", "say"]);
    assert!(duration(&file("say.wav")) > 1.5);
}

#[test]
fn voices_lists_kokoro_and_say() {
    let result = ok_json(&["voice", "voices"]);
    let kokoro = result["kokoro"].as_array().unwrap();
    assert_eq!(kokoro.len(), 35);
    assert_eq!(kokoro[0]["name"], "af_heart");
    assert_eq!(result["say"].as_array().unwrap().is_empty(), !has_program("say"));
    assert_eq!(result["expressive"].as_array().unwrap().len(), voice::EXPRESSIVE_VOICES.len());
    assert!(result["tags"].as_array().unwrap().iter().any(|t| t == "[Laughter]"));
}

// ---------- The expressive voice ----------

#[test]
fn tags_and_styles_without_the_expressive_voice_still_speak_and_say_so() {
    if !has_model("kokoro") {
        return skip("kokoro model not installed");
    }
    // A Kokoro voice was asked for by name: it speaks, without direction and without reading the tag aloud.
    let words = file("tagged.json");
    let result = ok_json(&["voice", "speak", &file("tagged.wav"), "--text", "[laugh] Good evening. [door slams]", "--voice", "af_heart", "--style", "warm"]);
    assert_eq!(result["engine"], "kokoro");
    let warnings = result["warnings"].to_string();
    assert!(warnings.contains("style was left out") && warnings.contains("[door slams]"), "{warnings}");
    if has_whisper() {
        let heard = ok_json(&["listen", "transcribe", &file("tagged.wav"), &words, "--model", "base"]);
        assert_eq!(heard["text"].as_str().unwrap().trim().to_lowercase().trim_end_matches('.'), "good evening", "{heard}");
    }
}

#[test]
fn the_expressive_voice_refuses_what_it_cannot_do() {
    let home = fake_home("expressive-home");
    let result = cli_in(&home, &home, &["voice", "speak", "x.wav", "--text", "Hello.", "--engine", "expressive"], &[]);
    assert_eq!(result.code, 1);
    assert!(result.stderr.contains("joedit "), "{}", result.stderr);
    let result = cli(&["voice", "speak", &file("x.wav"), "--text", "Hello.", "--engine", "opera"]);
    assert!(result.code == 1 && result.stderr.contains("expressive"), "{}", result.stderr);
    if !has_model("expressive") {
        return skip("expressive model not installed");
    }
    for (args, words) in [(["--voice", "nobody"], "charlotte"), (["--language", "xx"], "speaks en")] {
        let result = cli(&[&["voice", "speak", &file("x.wav"), "--text", "Hello.", "--engine", "expressive"][..], &args].concat());
        assert!(result.code == 1 && result.stderr.contains(words), "{args:?}: {}", result.stderr);
    }
}

#[test]
fn a_style_makes_the_expressive_voice_speak_at_the_level_of_the_others() {
    if !has_model("expressive") {
        return skip("expressive model not installed");
    }
    let output = file("directed.wav");
    let result = ok_json(&["voice", "speak", &output, "--text", "[sigh] The bread is not ready yet.", "--style", "tired, quiet, close"]);
    assert_eq!(result["engine"], "expressive");
    assert_eq!(result["voice"], "james");
    assert!(result.get("warnings").is_none(), "{result}");
    assert!(duration(&output) > 1.0);
    near(listen::loudness(&output).unwrap().lufs, -20.0, 2.5);
    if has_whisper() {
        let heard = ok_json(&["listen", "transcribe", &output, &file("directed.json"), "--model", "base"]);
        assert!(heard["text"].as_str().unwrap().to_lowercase().contains("bread is not ready yet"), "{heard}");
    }
}

// ---------- A photo that talks ----------

#[test]
fn talk_needs_consent_and_names_the_install() {
    setup();
    let result = cli(&["video", "talk", &file("in.png"), &file("sound.mp3"), &file("talk.mp4")]);
    assert_eq!(result.code, 1);
    assert!(result.stderr.contains("--consent"), "{}", result.stderr);
    let home = fake_home("talk-home");
    let result = cli_in(&home, &home, &["video", "talk", &file("in.png"), &file("sound.mp3"), "talk.mp4", "--consent", "A drawn test picture, nobody real"], &[]);
    assert_eq!(result.code, 1);
    assert!(result.stderr.contains("joedit "), "{}", result.stderr);
    assert!(!home.join("talk.mp4").exists());
}

#[test]
fn clone_refuses_to_run_without_consent() {
    let result = cli(&["voice", "clone", &file("cloned-x.wav"), "--sample", &SAMPLE, "--text", "Hello there."]);
    assert_eq!(result.code, 1);
    assert!(result.stderr.contains("--consent"), "{}", result.stderr);
}

#[test]
fn clone_with_consent_writes_the_voice_and_a_consent_record() {
    if !has_model("clone") {
        return skip("clone model not installed");
    }
    if !has_program("say") {
        return skip("the voice sample is made with macOS say");
    }
    let consent = "Test voice made with macOS say by the developer";
    let result = ok_json(&["voice", "clone", &file("cloned.wav"), "--sample", &SAMPLE, "--text", "A brand new sentence.", "--consent", consent]);
    assert!(duration(&file("cloned.wav")) > 0.5);
    assert_eq!(result["device"], "cpu");
    assert!(result["seconds"].as_f64().unwrap() > 0.0);
    assert_eq!(result["consentFile"], format!("{}.consent.txt", file("cloned.wav")));
    let record = std::fs::read_to_string(file("cloned.wav.consent.txt")).unwrap();
    assert!(record.contains(consent));
    assert!(regex::Regex::new(r"sha256 [0-9a-f]{64}").unwrap().is_match(&record));
    // The record names the file that was made, not the temporary name it had while it was written.
    assert!(record.contains("output: cloned.wav (watermarked"), "{record}");
    assert!(!record.contains(".joedit-"), "{record}");
    // The speech carries Perth's watermark (the sample does not), and the consent is in its metadata.
    assert!(voice::watermark_score(&file("cloned.wav")).unwrap() > 0.9);
    assert!(voice::watermark_score(&SAMPLE).unwrap() < 0.5);
    assert!(String::from_utf8_lossy(&std::fs::read(file("cloned.wav")).unwrap()).contains(consent));
    // It says the words.
    if has_whisper() {
        let heard = ok_json(&["listen", "transcribe", &file("cloned.wav"), &file("cloned.json"), "--model", "base"]);
        assert!(heard["text"].as_str().unwrap().to_lowercase().contains("brand new sentence"), "{heard}");
    }
}

#[test]
fn clone_speaks_with_any_emotion_and_pace() {
    if !has_model("clone") {
        return skip("clone model not installed");
    }
    if !has_program("say") {
        return skip("the voice sample is made with macOS say");
    }
    let consent = "Test voice made by the developer for a test";
    // --pace 0 runs without guidance (one pass instead of two); --emotion 1 is the most expressive.
    for (name, emotion, pace) in [("plain", "0.25", "0"), ("excited", "1", "1")] {
        let output = file(&format!("cloned-{name}.wav"));
        ok_json(&["voice", "clone", &output, "--sample", &SAMPLE, "--text", "Hello there.", "--consent", consent, "--emotion", emotion, "--pace", pace]);
        assert!(duration(&output) > 0.3, "{name}");
    }
}

#[test]
fn stems_separates_a_voice_from_drums() {
    if !has_model("stems") {
        return skip("stems model not installed");
    }
    if !has_program("say") {
        return skip("the voice is made with macOS say");
    }
    // 6s of drums, with speech only from 2s to about 4.5s.
    let status = Command::new("say").args(["-o", &file("words.aiff"), "Separate my voice from these drums please."]).status().unwrap();
    assert!(status.success());
    run_ffmpeg(&[
        "-loglevel", "error", "-y",
        "-f", "lavfi", "-i", "aevalsrc='0.7*sin(2*PI*(50+80*exp(-mod(t,0.5)*30))*t)*exp(-mod(t,0.5)*10)':s=44100:d=6",
        "-i", &file("words.aiff"),
        "-filter_complex", "[1:a]aresample=44100,adelay=2000|2000[v];[0:a][v]amix=inputs=2:normalize=0:duration=first",
        &file("band.wav"),
    ]);
    let result = ok_json(&["voice", "stems", &file("band.wav"), &file("stems"), "--only", "vocals"]);
    assert_eq!(result["stems"], serde_json::json!(["vocals", "without-vocals"]));
    // The vocal stem is much louder while the voice speaks than before it starts.
    let vocals = file("stems/vocals.wav");
    assert!(loudness(&vocals, 1.8) < loudness(&vocals, 0.0) - 10.0);
    assert!(!std::path::Path::new(&file("stems/drums.wav")).exists());
}

#[test]
fn stems_gives_four_stems_that_follow_the_music_across_pieces() {
    if !has_model("stems") {
        return skip("stems model not installed");
    }
    // 12 s (the model hears 7.8 s at a time: three overlapping pieces, the last one short): a bass tone for the first
    // 6 s, then kick drums alone.
    run_ffmpeg(&[
        "-loglevel", "error", "-y",
        "-f", "lavfi", "-i", "aevalsrc='if(lt(t,6),0.5*sin(2*PI*55*t),0.8*sin(2*PI*(50+80*exp(-mod(t,0.5)*30))*t)*exp(-mod(t,0.5)*10))':s=48000:d=12",
        "-ac", "2", &file("parts.wav"),
    ]);
    let result = ok_json(&["voice", "stems", &file("parts.wav"), &file("four")]);
    assert_eq!(result["stems"], serde_json::json!(["drums", "bass", "other", "vocals"]), "{result}");
    assert_eq!(result["device"], "cpu");
    for name in ["drums", "bass", "other", "vocals"] {
        let info = sound::info(&file(&format!("four/{name}.wav"))).unwrap();
        assert!((info.duration - 12.0).abs() < 0.05, "{name}: {}", info.duration);
    }
    // The tone is bass, the kicks are drums, and each stem is quiet where its part is not playing.
    let (bass, drums) = (file("four/bass.wav"), file("four/drums.wav"));
    assert!(loudness(&bass, 5.0) > loudness(&drums, 5.0) + 10.0);
    // The last 5 s, cut out to measure them alone.
    let end = |name: &str| {
        run_ffmpeg(&["-loglevel", "error", "-y", "-ss", "7", "-i", &file(&format!("four/{name}.wav")), &file(&format!("end-{name}.wav"))]);
        loudness(&file(&format!("end-{name}.wav")), 0.0)
    };
    assert!(end("drums") > end("bass") + 10.0);
    // Splitting another song into the same folder with --only leaves no stem of the first song behind.
    ok_json(&["voice", "stems", &file("parts.wav"), &file("four"), "--only", "bass"]);
    for name in ["drums", "other", "vocals"] {
        assert!(!std::path::Path::new(&file(&format!("four/{name}.wav"))).exists(), "{name}.wav is left from the earlier split");
    }
    assert!(std::path::Path::new(&file("four/without-bass.wav")).exists());
}

#[test]
fn a_movie_voice_over_is_spoken_mixed_and_captioned() {
    if !has_model("kokoro") || !has_whisper() {
        return skip("kokoro/whisper model missing");
    }
    let movie = serde_json::json!({
        "size": "320x180",
        "scenes": [{ "color": "#203040", "duration": 4 }],
        "voiceover": { "text": SENTENCE, "voice": "af_heart", "at": 0.3 },
        "captions": { "style": "bold" },
    });
    std::fs::write(file("vo.json"), movie.to_string()).unwrap();
    let result = ok_json(&["movie", "render", &file("vo.json"), &file("vo.mp4")]);
    assert!(result.get("warnings").is_none());
    frame_at(&file("vo.mp4"), 1.5, &file("vo.png"));
    frame_at(&file("vo.mp4"), 0.05, &file("vo-start.png"));
    assert!(region_diff(&file("vo-start.png"), &file("vo.png"), "320x60+0+110") > 0.03, "no captions at 1.5s");
    assert!(loudness(&file("vo.mp4"), 0.0) > -40.0);
}

#[test]
fn speak_refuses_unknown_engines_and_speeds_out_of_range() {
    let refused = |args: &[&str], words: &str| {
        let run = cli(args);
        assert_eq!(run.code, 1, "{args:?} should fail");
        assert!(run.stderr.contains(words), "{args:?}: {}", run.stderr);
    };
    refused(&["voice", "speak", &file("x.wav"), "--text", "hi", "--engine", "nope"], "Unknown engine");
    refused(&["voice", "speak", &file("x.wav"), "--text", "hi", "--speed", "0"], "--speed");
    refused(&["voice", "speak", &file("x.wav"), "--text", "hi", "--speed", "10"], "--speed");
    refused(&["voice", "speak", &file("x.wav"), "--text", "🎉🎉🎉"], "nothing to say");
    let consent = "Test voice made by the developer for a test";
    refused(&["voice", "clone", &file("x.wav"), "--sample", &SAMPLE, "--text", "Hi.", "--consent", consent, "--emotion", "5"], "--emotion");
    // A sample that is too short is refused before any work, and so is a file with no sound for stems.
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=300:duration=0.5", &file("blip.wav")]);
    refused(&["voice", "clone", &file("x.wav"), "--sample", &file("blip.wav"), "--text", "Hi.", "--consent", consent], "seconds");
    setup();
    refused(&["voice", "stems", &file("silent.mp4"), &file("no-stems")], "no sound");
}

#[test]
fn script_words_line_up_with_the_words_heard() {
    use joedit::areas::listen::Word;
    let heard = |words: &[(&str, f64, f64)]| -> Vec<Word> { words.iter().map(|&(word, start, end)| Word { word: word.into(), start, end, speaker: None }).collect() };
    // "joEdit" was heard as two words, and "3.0.0" as five: the script's words get their times.
    let script = ["This", "is", "joEdit,", "version", "3.0.0."];
    let said = heard(&[
        ("This", 0.0, 0.2), ("is", 0.2, 0.4), ("Joe", 0.4, 0.6), ("Edit,", 0.6, 0.9), ("version", 1.0, 1.4),
        ("three", 1.5, 1.7), ("point", 1.7, 1.9), ("oh", 1.9, 2.0), ("point", 2.0, 2.2), ("oh.", 2.2, 2.4),
    ]);
    let times = joedit::areas::voice::line_up(&script, &said);
    assert_eq!(times, vec![(0.0, 0.2), (0.2, 0.4), (0.4, 0.9), (1.0, 1.4), (1.5, 2.4)]);
    // A word that was not heard at all shares the gap it was said in.
    let times = joedit::areas::voice::line_up(&["one", "two", "three"], &heard(&[("one", 0.0, 0.3), ("three", 1.0, 1.3)]));
    assert_eq!(times[1], (0.3, 1.0));
}

#[test]
fn speak_says_every_word_of_a_long_sentence_and_no_emoji() {
    if !has_model("kokoro") || !has_whisper() {
        return skip("kokoro or whisper model not installed");
    }
    // 160 words with no full stop: too many sounds to say at once, so it is split at a comma or a space.
    let colors = ["red", "green", "blue", "gold", "white"];
    let words: Vec<String> = (0..20).map(|n| format!("the {} lantern glowed over the quiet harbor", colors[n % 5])).collect();
    let text = format!("{} and finally the tired sailors walked home", words.join(" "));
    ok(&["voice", "speak", &file("long.wav"), "--text", &text]);
    ok(&["listen", "transcribe", &file("long.wav"), &file("long.json"), "--model", "base"]);
    let heard: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(file("long.json")).unwrap()).unwrap();
    // Whisper writes British or American spelling as it likes ("harbour" or "harbor"): both count.
    let heard = heard["text"].as_str().unwrap().to_lowercase().replace("harbour", "harbor");
    assert!(heard.contains("walked home") && heard.matches("harbor").count() >= 18, "{heard}");
    // Emoji are left out (not read as "party popper"), with a warning.
    let result = ok_json(&["voice", "speak", &file("emoji.wav"), "--text", "Hello 🎉 world 😀"]);
    assert!(result["warnings"][0].as_str().unwrap().contains("Emoji"), "{result}");
    let said = ok_json(&["listen", "transcribe", &file("emoji.wav"), &file("emoji.json"), "--model", "base"])["text"].as_str().unwrap().to_lowercase();
    assert!(!said.contains("party") && !said.contains("grin"), "{said}");
    // Text mostly in a script the Kokoro voices cannot read is refused with what to use instead.
    let japanese = cli(&["voice", "speak", &file("x.wav"), "--text", "これは日本語の文章です", "--engine", "kokoro"]);
    assert!(japanese.code == 1 && japanese.stderr.contains("Japanese") && japanese.stderr.contains("say"), "{}", japanese.stderr);
}

#[test]
fn speak_words_keep_the_scripts_spelling() {
    if !has_model("kokoro") || !has_whisper() {
        return skip("kokoro or whisper model not installed");
    }
    let script = "This is joEdit speaking, version 3.0.0, made for agents.";
    let result = ok_json(&["voice", "speak", &file("brand.wav"), "--text", script, "--words", &file("brand.json")]);
    assert_eq!(result["words"], 9);
    let saved: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(file("brand.json")).unwrap()).unwrap();
    let words: Vec<&str> = saved["words"].as_array().unwrap().iter().map(|w| w["word"].as_str().unwrap()).collect();
    assert_eq!(words, script.split_whitespace().collect::<Vec<_>>());
    let starts: Vec<f64> = saved["words"].as_array().unwrap().iter().map(|w| w["start"].as_f64().unwrap()).collect();
    assert!(starts.windows(2).all(|p| p[0] <= p[1]), "{starts:?}");
    // A subtitle file works too.
    ok(&["voice", "speak", &file("brand2.wav"), "--text", script, "--words", &file("brand.srt")]);
    assert!(std::fs::read_to_string(file("brand.srt")).unwrap().contains("joEdit"));
}

#[test]
fn speak_with_say_writes_word_times_too() {
    if !has_program("say") || !has_whisper() {
        return skip("say is macOS only (and needs the whisper model)");
    }
    let result = ok_json(&["voice", "speak", &file("say-words.wav"), "--text", SENTENCE, "--engine", "say", "--words", &file("say-words.json")]);
    assert_eq!(result["words"], 9);
    let saved: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(file("say-words.json")).unwrap()).unwrap();
    assert_eq!(saved["words"][8]["word"], "dog.");
}

#[test]
#[cfg(unix)]
fn a_talking_photo_is_made_in_every_video_format() {
    let home = fake_home("talk-formats-home");
    paint(&file("face.png"), 64, 48, |_, _| [200, 160, 140, 255]);
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=300:duration=1", &file("words.wav")]);
    fake_audio_engine(&home, "talk", &file("words.wav"), 64, 48);
    for (name, codecs) in [("talk.mp4", ["h264", "aac"]), ("talk.webm", ["vp9", "opus"]), ("talk.mov", ["h264", "aac"])] {
        let made = cli_in(&home, &home, &["video", "talk", &file("face.png"), &file("words.wav"), name, "--consent", "A drawn test picture, nobody real"], &[]);
        assert_eq!(made.code, 0, "{name}: {}", made.stderr);
        let info = joedit::core::shared::probe(&home.join(name).to_string_lossy()).unwrap();
        near(info.duration(), 1.0, 0.1);
        let codec = |stream: Option<&joedit::core::shared::Stream>| stream.map(|s| s.codec_name.clone()).unwrap_or_default();
        assert_eq!([codec(info.video()), codec(info.audio())], codecs, "{name}");
    }
}

#[test]
#[cfg(unix)]
fn the_only_voice_installed_speaks_plain_text() {
    let home = fake_home("expressive-only-home");
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=300:duration=1", &file("take.wav")]);
    fake_audio_engine(&home, "expressive", &file("take.wav"), 2, 2);
    let speak = |args: &[&str]| cli_in(&home, &home, &[&["voice", "speak", "said.wav", "--text", "Good evening."][..], args].concat(), &[]);
    let plain = speak(&[]);
    assert_eq!(plain.code, 0, "{}", plain.stderr);
    assert!(plain.stdout.contains(r#""engine": "expressive""#) || plain.stdout.contains(r#""engine":"expressive""#), "{}", plain.stdout);
    // A plain voice asked for by name still needs its own model.
    let named = speak(&["--voice", "af_heart"]);
    assert!(named.code == 1 && named.stderr.contains("install kokoro"), "{}", named.stderr);
}

#[test]
fn a_mistyped_voice_is_an_error_also_without_the_expressive_voice() {
    let home = fake_home("mistyped-home");
    let result = cli_in(&home, &home, &["voice", "speak", "x.wav", "--text", "Hello.", "--voice", "zz_nobody"], &[]);
    assert!(result.code == 1 && result.stderr.contains("Unknown voice \"zz_nobody\""), "{}", result.stderr);
}
