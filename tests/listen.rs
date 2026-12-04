//! Listen: hearing for AI agents. Pictures of sound, loudness, silences, beats, tonal balance and energy,
//! subtitles, transcripts (Whisper), sound search (CLAP) and who speaks when. Run with: cargo test --test listen

mod common;

use common::*;
use joedit::core::shared::{json, probe};
use regex::Regex;
use std::fs;

#[test]
fn subtitles_turns_a_transcript_into_srt_and_vtt_files() {
    let words = json!({ "words": [
        { "word": "Hello", "start": 0.5, "end": 0.9 }, { "word": "there.", "start": 1.0, "end": 1.4 },
        { "word": "Second", "start": 3.0, "end": 3.5 }, { "word": "line", "start": 3.6, "end": 4.0 },
    ] });
    fs::write(file("sub-words.json"), words.to_string()).unwrap();
    let result = ok_json(&["listen", "subtitles", &file("sub-words.json"), &file("subs.srt")]);
    assert_eq!(result["lines"], 2);
    let srt = fs::read_to_string(file("subs.srt")).unwrap();
    let expected = Regex::new(r"^1\n00:00:00,500 --> 00:00:01,700\nHello there\.\n\n2\n00:00:03,000 --> 00:00:04,300\nSecond line\n").unwrap();
    assert!(expected.is_match(&srt), "{srt}");
    ok(&["listen", "subtitles", &file("sub-words.json"), &file("subs.vtt")]);
    let vtt = fs::read_to_string(file("subs.vtt")).unwrap();
    assert!(Regex::new(r"^WEBVTT\n\n00:00:00\.500 --> ").unwrap().is_match(&vtt), "{vtt}");
    // .txt is the plain text, a cue per line.
    ok(&["listen", "subtitles", &file("sub-words.json"), &file("subs.txt")]);
    assert_eq!(fs::read_to_string(file("subs.txt")).unwrap(), "Hello there.\nSecond line\n");
    assert_eq!(cli(&["listen", "subtitles", &file("sub-words.json"), &file("subs.json")]).code, 1);
}

#[test]
fn subtitle_lines_count_characters_like_javascript() {
    // An emoji is 2 UTF-16 units in JavaScript's .length: "😀😀😀😀 abc" is 12 long, over --max-chars 10,
    // so it is shown on two lines (one cue); at 12 it fits on one.
    let words = json!({ "words": [
        { "word": "😀😀😀😀", "start": 0.0, "end": 0.4 }, { "word": "abc", "start": 0.5, "end": 0.9 },
    ] });
    fs::write(file("emoji-words.json"), words.to_string()).unwrap();
    let text_lines = |srt: &str| fs::read_to_string(file(srt)).unwrap().lines().skip(2).take_while(|l| !l.is_empty()).count();
    let result = ok_json(&["listen", "subtitles", &file("emoji-words.json"), &file("emoji.srt"), "--max-chars", "10"]);
    assert_eq!((result["lines"].as_u64(), text_lines("emoji.srt")), (Some(1), 2));
    let result = ok_json(&["listen", "subtitles", &file("emoji-words.json"), &file("emoji.srt"), "--max-chars", "12"]);
    assert_eq!((result["lines"].as_u64(), text_lines("emoji.srt")), (Some(1), 1));
}

#[test]
fn subtitles_break_at_phrases_join_tiny_cues_and_stay_up_a_second() {
    // Even timing, one sentence of 14 words with a comma in it, then a lone "Yes." right after.
    let text = "Today we are going to talk about video editing, which is the art of telling stories. Yes.";
    let words: Vec<serde_json::Value> =
        text.split(' ').enumerate().map(|(n, w)| json!({ "word": w, "start": n as f64 * 0.3, "end": n as f64 * 0.3 + 0.25 })).collect();
    fs::write(file("phrase-words.json"), json!({ "words": words }).to_string()).unwrap();
    ok(&["listen", "subtitles", &file("phrase-words.json"), &file("phrase.srt"), "--max-chars", "32"]);
    let srt = fs::read_to_string(file("phrase.srt")).unwrap();
    let cues: Vec<&str> = srt.split("\n\n").filter(|c| !c.trim().is_empty()).collect();
    // Each cue: at most two lines of 32, and at least 1 s on screen.
    for cue in &cues {
        let lines: Vec<&str> = cue.lines().collect();
        assert!(lines.len() <= 4 && lines[2..].iter().all(|l| l.encode_utf16().count() <= 32), "{cue}");
        let times: Vec<f64> = Regex::new(r"(\d\d):(\d\d):(\d\d),(\d\d\d)")
            .unwrap()
            .captures_iter(lines[1])
            .map(|c| c[1].parse::<f64>().unwrap() * 3600.0 + c[2].parse::<f64>().unwrap() * 60.0 + c[3].parse::<f64>().unwrap() + c[4].parse::<f64>().unwrap() / 1000.0)
            .collect();
        assert!(times[1] - times[0] >= 0.99, "{cue}");
    }
    // The one-word "Yes." is not a cue of its own, and the sentence breaks after "editing," (the comma).
    assert!(!cues.iter().any(|c| c.lines().skip(2).collect::<Vec<_>>().join(" ") == "Yes."), "{srt}");
    assert!(cues[0].lines().skip(2).collect::<Vec<_>>().join(" ").ends_with("editing,"), "{srt}");
}

#[test]
fn speakers_keeps_every_field_of_the_given_words() {
    if !has_model("speakers") {
        return skip("speakers model not installed");
    }
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=220:duration=3", &file("hum.wav")]);
    let transcript = json!({
        "language": "en",
        "text": "One two three",
        "words": [
            { "word": "One", "start": 0.2, "end": 0.8, "confidence": 0.91, "id": 7 },
            { "word": "two", "start": 0.9, "end": 1.5, "confidence": 0.5, "id": 8 },
            { "word": "three", "start": 1.6, "end": 2.4, "confidence": 0.75, "id": 9, "note": "kept" },
        ],
        "segments": [{ "start": 0.2, "end": 2.4, "text": "One two three" }],
    });
    fs::write(file("hum-words.json"), transcript.to_string()).unwrap();
    ok_json(&["listen", "speakers", &file("hum.wav"), &file("hum-speakers.json"), "--transcript", &file("hum-words.json")]);
    let saved: serde_json::Value = serde_json::from_str(&fs::read_to_string(file("hum-speakers.json")).unwrap()).unwrap();
    let words = saved["words"].as_array().unwrap();
    assert_eq!(words.len(), 3);
    for (word, given) in words.iter().zip(transcript["words"].as_array().unwrap()) {
        for (key, value) in given.as_object().unwrap() {
            assert_eq!(&word[key], value, "{key} in {word}");
        }
        assert_eq!(word["speaker"], "S1");
    }
    assert_eq!(saved["language"], "en");
}

#[test]
fn wave_and_spectrum_make_pictures() {
    setup();
    ok(&["listen", "wave", &file("gap.wav"), &file("wave.png"), "--width", "800", "--height", "200"]);
    ok(&["listen", "spectrum", &file("in.mp4"), &file("spectrum.png")]);
    let wave = probe(&file("wave.png")).unwrap();
    assert_eq!((wave.streams[0].width, wave.streams[0].height, wave.streams[0].codec_name.as_str()), (800, 224, "png"));
    assert!(probe(&file("spectrum.png")).unwrap().streams[0].width >= 1200);
}

#[test]
fn loudness_measures_and_judges_the_sound() {
    setup();
    let quiet = ok_json(&["listen", "loudness", &file("gap.wav")]);
    assert!(quiet["lufs"].as_f64().unwrap() < -20.0);
    assert!(quiet["verdict"].as_str().unwrap().contains("too quiet"));
    assert!(quiet["issues"][0]["fix"].as_str().unwrap().contains("sound normalize"));
    // After normalize it should be near -14 LUFS and judged good.
    ok(&["sound", "normalize", &file("gap.wav"), &file("gap-normal.wav")]);
    let normal = ok_json(&["listen", "loudness", &file("gap-normal.wav")]);
    let lufs = normal["lufs"].as_f64().unwrap();
    assert!((lufs + 14.0).abs() < 1.5, "lufs {lufs}");
    assert_eq!(normal["verdict"], "good");
}

#[test]
fn silences_finds_the_gap() {
    setup();
    let result = ok_json(&["listen", "silences", &file("gap.wav")]);
    assert_eq!(result["count"], 1);
    near(result["silences"][0]["start"].as_f64().unwrap(), 2.0, 0.1);
    near(result["silences"][0]["end"].as_f64().unwrap(), 5.0, 0.1);
}

#[test]
fn beats_finds_120_bpm_in_a_click_track() {
    setup();
    let result = ok_json(&["listen", "beats", &file("click120.wav")]);
    let bpm = result["bpm"].as_f64().unwrap();
    assert!((bpm - 120.0).abs() <= 3.0, "bpm {bpm}");
    assert!(result["count"].as_u64().unwrap() >= 14);
    // Beats should land on the clicks (every 0.5s).
    for time in result["beats"].as_array().unwrap().iter().map(|t| t.as_f64().unwrap()) {
        let off_by = (time - (time * 2.0).round() / 2.0).abs();
        assert!(off_by < 0.06, "beat at {time} is not on a click");
    }
}

#[test]
fn beats_finds_downbeats_the_click_tracks_loud_first_click_of_each_bar() {
    // 120 BPM, the first click of every 4 is a loud low thump: downbeats every 2 seconds, from the start.
    run_ffmpeg(&[
        "-loglevel", "error", "-y", "-f", "lavfi",
        "-i", "aevalsrc='0.4*sin(2*PI*1000*t)*lt(mod(t,0.5),0.03)+0.9*sin(2*PI*60*t)*lt(mod(t,2),0.08)':s=44100:d=8",
        &file("bars120.wav"),
    ]);
    let result = ok_json(&["listen", "beats", &file("bars120.wav")]);
    assert!(result["bars"].as_u64().unwrap() >= 3, "{result}");
    for time in result["downbeats"].as_array().unwrap().iter().map(|t| t.as_f64().unwrap()) {
        assert!((time - (time / 2.0).round() * 2.0).abs() < 0.08, "downbeat at {time}");
    }
}

// Low hum for 3 seconds, then a bright tone joins (a "drop").
fn make_drop() {
    run_ffmpeg(&[
        "-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=f=60:d=6", "-f", "lavfi", "-i", "sine=f=4000:d=3",
        "-filter_complex", "[1]adelay=3000|3000,volume=4[b];[0][b]amix=inputs=2:duration=first", &file("drop.wav"),
    ]);
}

#[test]
fn bands_describe_tonal_balance() {
    setup();
    make_drop();
    let bands = ok_json(&["listen", "bands", &file("drop.wav"), "--reference", &file("click120.wav")]);
    assert!(bands["bands"]["63 Hz"].as_f64().unwrap() > bands["bands"]["1 kHz"].as_f64().unwrap(), "{bands}");
    assert!(bands["difference"].get("4 kHz").is_some(), "{bands}");
}

#[test]
fn energy_finds_where_it_gets_loud() {
    make_drop();
    let energy = ok_json(&["listen", "energy", &file("drop.wav")]);
    let jumps = energy["jumps"].as_array().unwrap();
    assert!(jumps.iter().any(|j| (j["time"].as_f64().unwrap() - 3.0).abs() < 0.3), "{}", energy["jumps"]);
}

#[test]
fn beats_needs_at_least_3_seconds() {
    setup();
    // (The TypeScript test cut it with `sound trim`; ffmpeg does the same here while the sound area is being written.)
    run_ffmpeg(&["-loglevel", "error", "-y", "-i", &file("click120.wav"), "-t", "2", &file("short.wav")]);
    assert_eq!(cli(&["listen", "beats", &file("short.wav")]).code, 1);
}

#[test]
fn speakers_tells_two_voices_apart_sentence_by_sentence() {
    if !has_whisper() || !has_model("speakers") || !cfg!(target_os = "macos") {
        return skip("whisper/speakers model missing (or not macOS)");
    }
    let lines = [
        ("Daniel", "Welcome back to the show. Today we are talking about editing video."),
        ("Samantha", "Thanks for having me. I have been looking forward to this."),
        ("Daniel", "Let's start with the basics. What does your workflow look like?"),
    ];
    for (n, (voice, text)) in lines.iter().enumerate() {
        let status = std::process::Command::new("say").args(["-v", voice, "-o", &file(&format!("talk{n}.aiff")), text]).status().unwrap();
        assert!(status.success());
    }
    let (a, b, c) = (file("talk0.aiff"), file("talk1.aiff"), file("talk2.aiff"));
    run_ffmpeg(&["-loglevel", "error", "-y", "-i", &a, "-i", &b, "-i", &c, "-filter_complex", "concat=n=3:v=0:a=1", &file("talk.wav")]);
    let result = ok_json(&["listen", "speakers", &file("talk.wav"), &file("talk.json")]);
    let names: Vec<&str> = result["speakers"].as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["S1", "S2"]);
    let saved: serde_json::Value = serde_json::from_str(&fs::read_to_string(file("talk.json")).unwrap()).unwrap();
    let mut order: Vec<&str> = Vec::new();
    for segment in saved["segments"].as_array().unwrap() {
        let speaker = segment["speaker"].as_str().unwrap();
        if order.last() != Some(&speaker) {
            order.push(speaker);
        }
    }
    assert_eq!(order, ["S1", "S2", "S1"]);
    assert!(saved["words"].as_array().unwrap().iter().all(|w| w["speaker"].is_string()));
}

#[test]
fn find_hears_where_a_sound_is_and_skips_silence() {
    if !has_model("sounds") {
        return skip("sounds model not installed");
    }
    ok(&["sound", "sfx", &file("boom.wav"), "--type", "boom"]);
    ok(&["sound", "sfx", &file("ding.wav"), "--type", "ding"]);
    // boom 0-4 s, silence 4-8 s, ding 8-12 s
    run_ffmpeg(&[
        "-loglevel", "error", "-y", "-i", &file("boom.wav"), "-i", &file("ding.wav"), "-filter_complex",
        "[0]aresample=48000,apad=whole_dur=8[a];[1]aresample=48000,apad=whole_dur=4[b];[a][b]concat=n=2:v=0:a=1", "-ac", "1", &file("scene.wav"),
    ]);
    let bell = ok_json(&["listen", "find", &file("scene.wav"), "--query", "bell", "--top", "1"]);
    assert!(bell["matches"][0]["start"].as_f64().unwrap() >= 6.0 && bell["matches"][0]["score"].as_f64().unwrap() > 0.3, "{bell}");
    let boom = ok_json(&["listen", "find", &file("scene.wav"), "--query", "explosion", "--top", "1"]);
    assert!(boom["matches"][0]["end"].as_f64().unwrap() <= 6.0, "{boom}");
    assert!(boom["searched"].as_u64().unwrap() < 6, "the silent windows are skipped");
}

#[test]
fn transcribe_gives_words_with_times() {
    if !has_whisper() || !cfg!(target_os = "macos") {
        return skip("whisper model not installed (or not macOS)");
    }
    let status = std::process::Command::new("say").args(["-o", &file("speech.aiff"), "Hello world. This is a test."]).status().unwrap();
    assert!(status.success());
    let result = ok_json(&["listen", "transcribe", &file("speech.aiff"), &file("speech.json")]);
    assert!(result["text"].as_str().unwrap().to_lowercase().contains("hello"), "{result}");
    assert!(result["words"].as_u64().unwrap() >= 5, "{result}");
}
