//! The voice area: Kokoro speech (ONNX Runtime, espeak-ng sounds), macOS say, voice cloning with consent
//! (clone pack) and stems (stems pack). Run with: cargo test --test voice

mod common;

use common::*;
use joedit::areas::sound;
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
}

#[test]
fn clone_refuses_to_run_without_consent() {
    let result = cli(&["voice", "clone", &file("cloned-x.wav"), "--sample", &SAMPLE, "--text", "Hello there."]);
    assert_eq!(result.code, 1);
    assert!(result.stderr.contains("--consent"), "{}", result.stderr);
}

#[test]
fn clone_with_consent_writes_the_voice_and_a_consent_record() {
    if !has_pack("clone") {
        return skip("clone pack not installed");
    }
    if !has_program("say") {
        return skip("the voice sample is made with macOS say");
    }
    let consent = "Test voice made with macOS say by the developer";
    let result = ok_json(&["voice", "clone", &file("cloned.wav"), "--sample", &SAMPLE, "--text", "A brand new sentence.", "--consent", consent]);
    assert!(duration(&file("cloned.wav")) > 0.5);
    assert_eq!(result["consentFile"], format!("{}.consent.txt", file("cloned.wav")));
    let record = std::fs::read_to_string(file("cloned.wav.consent.txt")).unwrap();
    assert!(record.contains(consent));
    assert!(regex::Regex::new(r"sha256 [0-9a-f]{64}").unwrap().is_match(&record));
}

#[test]
fn stems_separates_a_voice_from_drums() {
    if !has_pack("stems") {
        return skip("stems pack not installed");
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
