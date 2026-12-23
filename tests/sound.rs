//! The sound area: edits with FFmpeg, mixing and effects with Web Audio, sound design scripts in QuickJS,
//! sound effects made from scratch. Run with: cargo test --test sound

mod common;

use common::*;
use joedit::areas::sound;
use joedit::core::shared::{AI_MODELS, FFMPEG, LICENCE_CONDITIONS, check_licence, probe};
use std::fs;
use std::process::Command;
use std::sync::LazyLock;

// Files that several tests start from, made once (tests run at the same time, in any order).

// A 2 second 440 Hz tone, made by `sound tone`.
static TONE: LazyLock<String> = LazyLock::new(|| {
    ok(&["sound", "tone", &file("tone.wav"), "--frequency", "440", "--duration", "2"]);
    file("tone.wav")
});

// sound.mp3 at half volume.
static QUIET: LazyLock<String> = LazyLock::new(|| {
    setup();
    ok(&["sound", "volume", &file("sound.mp3"), &file("quiet.mp3"), "--factor", "0.5"]);
    file("quiet.mp3")
});

// sound.mp3 with 2 second fades in and out.
static FADED: LazyLock<String> = LazyLock::new(|| {
    setup();
    ok(&["sound", "fade", &file("sound.mp3"), &file("fade.mp3"), "--in", "2", "--out", "2"]);
    file("fade.mp3")
});

// Music: a 6 s low tone. Voice: a 2 s high tone from 2 s to 4 s.
static DUCK_FILES: LazyLock<(String, String)> = LazyLock::new(|| {
    ok(&["sound", "tone", &file("duck-music.wav"), "--frequency", "220", "--duration", "6"]);
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=1000:duration=2", "-af", "adelay=2000|2000,apad=whole_dur=6", &file("duck-voice.wav")]);
    (file("duck-music.wav"), file("duck-voice.wav"))
});

// A 440 Hz tone with white noise (hiss) over it.
static HISS: LazyLock<String> = LazyLock::new(|| {
    run_ffmpeg(&[
        "-loglevel", "error", "-y", "-f", "lavfi", "-i", "anoisesrc=d=3:c=white:a=0.05", "-f", "lavfi", "-i", "sine=frequency=440:duration=3",
        "-filter_complex", "[0][1]amix=inputs=2:normalize=0", &file("hiss.wav"),
    ]);
    file("hiss.wav")
});

fn duration(path: &str) -> f64 {
    sound::info(path).unwrap().duration
}

// Mean level in dB of part of a sound (from, length seconds), after a filter ("anull" = none).
fn level(path: &str, from: f64, length: f64, filter: &str) -> f64 {
    let output = Command::new(FFMPEG.as_str())
        .args(["-hide_banner", "-ss", &from.to_string(), "-t", &length.to_string(), "-i", path, "-af", &format!("{filter},volumedetect"), "-f", "null", "-"])
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&output.stderr);
    regex::Regex::new(r"mean_volume: (-?[\d.]+) dB").unwrap().captures(&log).map_or(-91.0, |found| found[1].parse().unwrap())
}

// The loudest moment in dB.
fn peak(path: &str) -> f64 {
    let output = Command::new(FFMPEG.as_str()).args(["-hide_banner", "-i", path, "-af", "volumedetect", "-f", "null", "-"]).output().unwrap();
    let log = String::from_utf8_lossy(&output.stderr);
    regex::Regex::new(r"max_volume: (-?[\d.]+) dB").unwrap().captures(&log).map(|found| found[1].parse().unwrap()).unwrap_or(f64::NAN)
}

#[test]
fn tone_creates_a_sound() {
    near(duration(&TONE), 2.0, 0.15);
}

#[test]
fn info() {
    setup();
    let result = ok_json(&["sound", "info", &file("sound.mp3")]);
    assert_eq!(result["codec"], "mp3");
    assert!(result["sampleRate"].as_f64().unwrap() > 0.0);
    assert!(result["channels"].as_f64().unwrap() >= 1.0);
    near(result["duration"].as_f64().unwrap(), 5.0, 0.1);
}

#[test]
fn info_works_on_a_videos_sound() {
    setup();
    near(duration(&file("in.mp4")), 3.0, 0.1);
}

#[test]
fn info_fails_when_there_is_no_sound() {
    setup();
    assert_eq!(cli(&["sound", "info", &file("silent.mp4")]).code, 1);
}

#[test]
fn trim() {
    setup();
    ok(&["sound", "trim", &file("sound.mp3"), &file("trim.mp3"), "--start", "1", "--end", "3"]);
    near(duration(&file("trim.mp3")), 2.0, 0.1);
}

#[test]
fn volume_makes_it_louder_and_quieter() {
    setup();
    ok(&["sound", "volume", &file("sound.mp3"), &file("loud.mp3"), "--factor", "2"]);
    let base = loudness(&file("sound.mp3"), 0.0);
    assert!(loudness(&file("loud.mp3"), 0.0) > base);
    assert!(loudness(&QUIET, 0.0) < base);
}

#[test]
fn fade_in_makes_the_start_quieter() {
    setup();
    assert!(loudness(&FADED, 0.5) < loudness(&file("sound.mp3"), 0.5) - 6.0);
    near(duration(&FADED), 5.0, 0.1);
}

#[test]
fn fade_needs_in_or_out() {
    setup();
    assert_eq!(cli(&["sound", "fade", &file("sound.mp3"), &file("x-fade.mp3")]).code, 1);
}

#[test]
fn speed_2x_halves_duration() {
    setup();
    ok(&["sound", "speed", &file("sound.mp3"), &file("fast.mp3"), "--factor", "2"]);
    near(duration(&file("fast.mp3")), 2.5, 0.1);
}

#[test]
fn pitch_keeps_duration() {
    setup();
    ok(&["sound", "pitch", &file("sound.mp3"), &file("high.mp3"), "--semitones", "5"]);
    ok(&["sound", "pitch", &file("sound.mp3"), &file("low.mp3"), "--semitones", "-12"]);
    near(duration(&file("high.mp3")), 5.0, 0.15);
    near(duration(&file("low.mp3")), 5.0, 0.15);
    assert_eq!(cli(&["sound", "pitch", &file("sound.mp3"), &file("x-pitch.mp3"), "--semitones", "20"]).code, 1);
}

#[test]
fn reverse() {
    ok(&["sound", "reverse", &FADED, &file("reverse.mp3")]);
    near(duration(&file("reverse.mp3")), 5.0, 0.1);
}

#[test]
fn normalize() {
    ok(&["sound", "normalize", &QUIET, &file("norm.wav")]);
    near(duration(&file("norm.wav")), 5.0, 0.1);
}

#[test]
fn loop_3_times() {
    ok(&["sound", "loop", &TONE, &file("loop.wav"), "--times", "3"]);
    near(duration(&file("loop.wav")), 6.0, 0.15);
}

#[test]
fn concat_different_formats() {
    setup();
    ok(&["sound", "concat", &TONE, &file("sound.mp3"), &file("concat.mp3")]);
    near(duration(&file("concat.mp3")), 7.0, 0.15);
}

#[test]
fn mix_lasts_as_long_as_the_longest_input() {
    setup();
    ok(&["sound", "mix", &TONE, &file("sound.mp3"), &file("mix.mp3")]);
    near(duration(&file("mix.mp3")), 5.0, 0.15);
}

#[test]
fn convert_to_wav() {
    setup();
    ok(&["sound", "convert", &file("sound.mp3"), &file("out.wav")]);
    assert_eq!(sound::info(&file("out.wav")).unwrap().codec, "pcm_s16le");
}

#[test]
fn sfx_makes_every_effect_type_at_an_even_level() {
    for kind in sound::SFX_TYPES {
        let path = file(&format!("sfx-{kind}.wav"));
        let result = ok_json(&["sound", "sfx", &path, "--type", kind]);
        near(duration(&path), result["duration"].as_f64().unwrap(), 0.05);
        // Every effect is leveled so its loudest moment is -3 dB.
        let loudest = peak(&path);
        assert!((loudest + 3.0).abs() < 0.6, "{kind} peaks at {loudest} dB");
    }
    ok(&["sound", "sfx", &file("long-riser.wav"), "--type", "riser", "--duration", "5"]);
    near(duration(&file("long-riser.wav")), 5.0, 0.05);
    assert_eq!(cli(&["sound", "sfx", &file("x-sfx.wav"), "--type", "kazoo"]).code, 1);
}

#[test]
fn duck_turns_the_music_down_while_the_voice_speaks() {
    let (music, voice) = &*DUCK_FILES;
    ok(&["sound", "duck", music, voice, &file("ducked.wav"), "--amount", "12"]);
    // Measure just the music (low tone) before and during the voice.
    let music_at = |from: f64| level(&file("ducked.wav"), from, 1.0, "lowpass=f=400");
    assert!(music_at(0.5) - music_at(2.7) > 6.0, "music before {} dB, under voice {} dB", music_at(0.5), music_at(2.7));
}

#[test]
fn duck_starts_dipping_before_the_voice_and_reports_when_people_speak() {
    let (music, voice) = &*DUCK_FILES;
    let result = ok_json(&["sound", "duck", music, voice, &file("ducked2.wav")]);
    let speech = result["speech"].as_array().unwrap();
    assert_eq!(speech.len(), 1);
    near(speech[0][0].as_f64().unwrap(), 2.0, 0.1);
    near(speech[0][1].as_f64().unwrap(), 4.0, 0.1);
    // Already quieter in the 0.15 s right before the voice starts.
    assert!(level(&file("ducked2.wav"), 0.5, 0.5, "anull") - level(&file("ducked2.wav"), 1.8, 0.15, "anull") > 4.0, "no look-ahead dip");
}

#[test]
fn a_mono_sound_decodes_and_joins_at_full_level_in_both_channels() {
    // Like a browser: mono in both channels as it is (FFmpeg's own -ac 2 is 3 dB quieter).
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=440:duration=1", "-ac", "1", &file("mono.wav")]);
    run_ffmpeg(&["-loglevel", "error", "-y", "-i", &file("mono.wav"), "-af", "pan=stereo|c0=c0|c1=c0", &file("mono-copy.wav")]);
    let mono = sound::decode(&file("mono.wav"), 0.0, None).unwrap();
    assert_eq!(mono, sound::decode(&file("mono-copy.wav"), 0.0, None).unwrap());
    // concat joins it with a stereo sound at that level too.
    ok(&["sound", "concat", &file("mono.wav"), &file("mono-copy.wav"), &file("mono-joined.wav")]);
    near(level(&file("mono-joined.wav"), 0.2, 0.6, "anull"), level(&file("mono-joined.wav"), 1.2, 0.6, "anull"), 0.1);
    // write_wav keeps one channel mono (hound marks it front left), so it stays at full level and AAC takes it.
    sound::write_wav(&file("mono-written.wav"), &mono[..1], sound::RATE).unwrap();
    assert_eq!(sound::decode(&file("mono-written.wav"), 0.0, None).unwrap(), mono);
    ok(&["sound", "convert", &file("mono-written.wav"), &file("mono-written.m4a")]);
}

#[test]
fn write_wav_refuses_no_channels_and_a_0_hz_rate_before_making_a_file() {
    // hound would panic on both (a modulo and a division by zero).
    let run = |name: &str, channels: &[Vec<f32>], rate: u32| (sound::write_wav(&file(name), channels, rate).unwrap_err().to_string(), fs::exists(file(name)).unwrap());
    let (error, made) = run("no-channels.wav", &[], 48000);
    assert!(error.contains("1 to 16383 channels") && !made, "{error}");
    let (error, made) = run("no-rate.wav", &[vec![0.0; 10]], 0);
    assert!(error.contains("above 0 Hz") && !made, "{error}");
    assert!(sound::write_wav_16(&file("no-rate-16.wav"), &[vec![0.0; 10]], 0).is_err());
}

#[test]
fn file_urls_escape_a_hash_and_read_percent_23_back_as_one() {
    // The url crate: %23 is a '#' in the name, a real '#' starts the fragment (left out of the path).
    #[cfg(unix)]
    {
        assert_eq!(sound::file_url("/tmp/a#b c.mjs").unwrap(), "file:///tmp/a%23b%20c.mjs");
        assert_eq!(sound::url_file("file:///tmp/a%23b.mjs").unwrap(), std::path::Path::new("/tmp/a#b.mjs"));
        assert_eq!(sound::url_file("file:///tmp/a.mjs?v=1#top").unwrap(), std::path::Path::new("/tmp/a.mjs"));
    }
    #[cfg(windows)]
    {
        assert_eq!(sound::file_url(r"C:\a#b c.mjs").unwrap(), "file:///C:/a%23b%20c.mjs");
        assert_eq!(sound::file_url(r"\\?\C:\a.mjs").unwrap(), "file:///C:/a.mjs");
        assert_eq!(sound::url_file("file:///C:/a%23b.mjs").unwrap(), std::path::Path::new(r"C:\a#b.mjs"));
        // A UNC path keeps its server and share.
        assert_eq!(sound::file_url(r"\\server\share\a#b c.mjs").unwrap(), "file://server/share/a%23b%20c.mjs");
        assert_eq!(sound::url_file("file://server/share/a%23b.mjs").unwrap(), std::path::Path::new(r"\\server\share\a#b.mjs"));
    }
    assert!(sound::url_file("https://example.com/a.mjs").is_err());
}

#[test]
fn timeline_places_loops_and_pans_clips_from_json() {
    let _ = (&*DUCK_FILES, &*TONE);
    let clips = serde_json::json!([
        { "file": "duck-music.wav", "role": "music", "loop": true, "volume": 0.5 },
        { "file": "tone.wav", "at": 3, "pan": -1 },
    ]);
    fs::write(file("clips.json"), clips.to_string()).unwrap();
    let result = ok_json(&["sound", "timeline", &file("clips.json"), &file("timeline.wav"), "--length", "8"]);
    near(duration(&file("timeline.wav")), 8.0, 0.05);
    near(result["speech"][0][0].as_f64().unwrap(), 3.0, 0.1);
    // Looped music is still playing at 7 s; the tone panned left is louder on the left.
    assert!(level(&file("timeline.wav"), 6.5, 1.0, "anull") > -40.0, "loop stopped");
    let side = |pan: &str| level(&file("timeline.wav"), 3.2, 1.0, &format!("pan=mono|c0={pan},highpass=f=300"));
    assert!(side("c0") - side("c1") > 20.0, "pan did not move the tone left");
}

#[test]
fn a_looped_voice_keeps_the_ambience_down_each_time_it_speaks() {
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=1000:duration=0.5", &file("loop-voice.wav")]);
    let clips = serde_json::json!([{ "file": "duck-music.wav", "role": "ambience" }, { "file": "loop-voice.wav", "role": "voice", "loop": true }]);
    let _ = &*DUCK_FILES;
    fs::write(file("loop-clips.json"), clips.to_string()).unwrap();
    let result = ok_json(&["sound", "timeline", &file("loop-clips.json"), &file("loop-voice-mix.wav"), "--length", "4"]);
    assert_eq!(result["speech"].as_array().unwrap().len(), 1, "{result}");
    near(result["speech"][0][1].as_f64().unwrap(), 4.0, 0.1);
}

#[test]
fn fx_adds_a_room_echo_that_rings_out() {
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=600:duration=0.5", &file("blip.wav")]);
    ok(&["sound", "fx", &file("blip.wav"), &file("blip-hall.wav"), "--reverb", "hall", "--mix", "0.5"]);
    assert!(duration(&file("blip-hall.wav")) > 2.5, "no tail");
    assert!(level(&file("blip-hall.wav"), 0.7, 0.5, "anull") > -60.0, "no echo after the sound ends");
    assert_eq!(cli(&["sound", "fx", &file("blip.wav"), &file("x-fx.wav"), "--reverb", "bathroom"]).code, 1);
    assert_eq!(cli(&["sound", "fx", &file("blip.wav"), &file("x-fx.wav")]).code, 1);
}

#[test]
fn fx_telephone_voice_cuts_the_lows_video_keeps_its_picture() {
    setup();
    // A low hum and a mid tone: the telephone keeps the mid tone and loses the hum.
    run_ffmpeg(&[
        "-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=120:duration=3", "-f", "lavfi", "-i", "sine=frequency=1500:duration=3",
        "-filter_complex", "[0][1]amix=inputs=2", &file("two-tones.wav"),
    ]);
    ok(&["sound", "fx", &file("two-tones.wav"), &file("phone.wav"), "--voice", "telephone"]);
    let low_share = |path: &str| level(path, 0.0, 3.0, "lowpass=f=250") - level(path, 0.0, 3.0, "highpass=f=800");
    assert!(low_share(&file("two-tones.wav")) - low_share(&file("phone.wav")) > 15.0, "lows not cut");
    ok(&["sound", "fx", &file("in.mp4"), &file("fx.mp4"), "--reverb", "room", "--width", "0"]);
    let mut streams: Vec<String> = probe(&file("fx.mp4")).unwrap().streams.into_iter().map(|s| s.codec_type).collect();
    streams.sort();
    assert_eq!(streams, ["audio", "video"]);
    near(duration(&file("fx.mp4")), 3.0, 0.15);
}

#[test]
fn design_renders_an_agent_written_web_audio_script() {
    let laser = [
        "export default ({ ctx, duration, noise }) => {",
        "  const o = ctx.createOscillator();",
        "  o.frequency.setValueAtTime(1200, 0);",
        "  o.frequency.exponentialRampToValueAtTime(100, duration);",
        "  const hiss = ctx.createBufferSource();",
        "  hiss.buffer = noise(duration, 'pink');",
        "  o.connect(ctx.destination); hiss.connect(ctx.destination);",
        "  o.start(0); hiss.start(0);",
        "};",
    ];
    fs::write(file("laser.js"), laser.join("\n")).unwrap();
    ok(&["sound", "design", &file("laser.js"), &file("laser.wav"), "--duration", "1.5"]);
    near(duration(&file("laser.wav")), 1.5, 0.05);
    assert!(level(&file("laser.wav"), 0.0, 60.0, "anull") > -30.0);
    fs::write(file("silent.js"), "export default () => {};").unwrap();
    assert!(cli(&["sound", "design", &file("silent.js"), &file("x-design.wav")]).stderr.contains("silence"));
}

#[test]
fn design_scripts_get_the_rest_of_web_audio_and_clear_errors() {
    // An LFO into a parameter, a feedback echo, a wave shaper, a filled buffer, a channel merger,
    // a periodic wave and an async default export.
    let script = r#"
export default async ({ ctx, duration }) => {
  const lfo = new OscillatorNode(ctx, { frequency: 5, type: "triangle" });
  const depth = ctx.createGain(); depth.gain.value = 30;
  const o = ctx.createOscillator(); o.type = "sawtooth"; o.frequency.value = 220;
  lfo.connect(depth).connect(o.frequency);
  const f = new BiquadFilterNode(ctx, { type: "lowpass", frequency: 900, Q: 4 });
  const echo = ctx.createDelay(1); echo.delayTime.value = 0.2;
  const feedback = ctx.createGain(); feedback.gain.value = 0.4;
  const shaper = ctx.createWaveShaper(); shaper.curve = new Float32Array([-1, 0, 1]);
  const buffer = ctx.createBuffer(1, 4800, ctx.sampleRate);
  const source = ctx.createBufferSource(); source.buffer = buffer;
  const data = buffer.getChannelData(0); for (let i = 0; i < data.length; i++) data[i] = Math.sin(i / 10);
  const merger = ctx.createChannelMerger(2);
  o.connect(f).connect(shaper).connect(ctx.destination);
  f.connect(echo).connect(feedback).connect(echo); feedback.connect(ctx.destination);
  source.connect(merger, 0, 1); merger.connect(ctx.destination);
  const wave = ctx.createPeriodicWave(new Float32Array([0, 1, 0.5]), new Float32Array([0, 0, 0]));
  const organ = ctx.createOscillator(); organ.setPeriodicWave(wave); organ.connect(ctx.destination);
  if (o.type !== "sawtooth" || f.type !== "lowpass" || f.Q.value !== 4 || merger.numberOfInputs !== 2) throw new Error("settings not kept");
  await Promise.resolve();
  o.start(0); lfo.start(0); source.start(0.1); organ.start(0.5); organ.stop(1);
};"#;
    fs::write(file("synth.js"), script).unwrap();
    let result = ok_json(&["sound", "design", &file("synth.js"), &file("synth.wav"), "--duration", "2"]);
    assert_eq!(result["duration"], 2);
    near(duration(&file("synth.wav")), 2.0, 0.05);
    // A mistake names itself and where it is in the script; Web Audio's own rules are errors too.
    fs::write(file("typo.js"), "export default ({ ctx }) => {\n  ctx.createOscilator();\n};").unwrap();
    let typo = cli(&["sound", "design", &file("typo.js"), &file("x-typo.wav")]);
    assert!(typo.stderr.contains("not a function") && typo.stderr.contains("typo.js:2"), "{}", typo.stderr);
    fs::write(file("twice.js"), "export default ({ ctx }) => { const o = ctx.createOscillator(); o.start(); o.start(); };").unwrap();
    assert!(cli(&["sound", "design", &file("twice.js"), &file("x-twice.wav")]).stderr.contains("twice"));
    // A script can import its own helper file, next to it.
    fs::write(file("drums.js"), "export const kick = (ctx) => { const o = ctx.createOscillator(); o.frequency.value = 60; o.connect(ctx.destination); o.start(0); };").unwrap();
    fs::write(file("beat.js"), "import { kick } from './drums.js';\nexport default ({ ctx }) => kick(ctx);").unwrap();
    ok(&["sound", "design", &file("beat.js"), &file("beat.wav"), "--duration", "0.5"]);
    fs::write(file("no-default.js"), "export const x = 1;").unwrap();
    assert!(cli(&["sound", "design", &file("no-default.js"), &file("x-nodefault.wav")]).stderr.contains("must export a function"));
}

// Render a design script written to the test folder; returns what joEdit printed.
fn design(name: &str, script: &str, seconds: &str) -> Run {
    fs::write(file(&format!("{name}.js")), script).unwrap();
    cli(&["sound", "design", &file(&format!("{name}.js")), &file(&format!("{name}.wav")), "--duration", seconds])
}

// Mean level of the left (c0) or right (c1) channel of a design's sound.
fn side(name: &str, channel: &str) -> f64 {
    level(&file(&format!("{name}.wav")), 0.0, 60.0, &format!("pan=mono|c0={channel}"))
}

#[test]
fn design_disconnect_removes_only_the_named_output_or_connection() {
    // Stereo noise split into left and right and merged back. Unplugging output 0 keeps the right side.
    let split = |unplug: &str| {
        format!(
            "export default ({{ ctx, noise }}) => {{
  const source = ctx.createBufferSource(); source.buffer = noise(1);
  const splitter = ctx.createChannelSplitter(2); const merger = ctx.createChannelMerger(2);
  source.connect(splitter); splitter.connect(merger, 0, 0); splitter.connect(merger, 1, 1); merger.connect(ctx.destination);
  {unplug}
  source.start(0);
}};"
        )
    };
    assert_eq!(design("unplug-output", &split("splitter.disconnect(0);"), "1").code, 0);
    assert!(side("unplug-output", "c0") < -80.0 && side("unplug-output", "c1") > -40.0, "left {} right {}", side("unplug-output", "c0"), side("unplug-output", "c1"));
    // disconnect(node, output, input): only right → right goes; left stays.
    assert_eq!(design("unplug-one", &split("splitter.disconnect(merger, 1, 1);"), "1").code, 0);
    assert!(side("unplug-one", "c0") > -40.0 && side("unplug-one", "c1") < -80.0, "left {} right {}", side("unplug-one", "c0"), side("unplug-one", "c1"));
    // Unplugging something that is not connected is an error, as in Node.
    assert_eq!(design("unplug-none", &split("splitter.disconnect(ctx.destination);"), "1").code, 1);
}

#[test]
fn design_buffers_are_live_and_a_source_takes_one_buffer() {
    // Silenced after it was given to the source and started: the render hears silence.
    let silenced = "export default ({ ctx, noise }) => {
  const b = noise(1); const source = ctx.createBufferSource(); source.buffer = b; source.connect(ctx.destination); source.start(0);
  b.getChannelData(0).fill(0); b.getChannelData(1).fill(0);
};";
    assert!(design("silenced", silenced, "1").stderr.contains("made silence"));
    // Filled after it was given and started: the render hears it.
    let filled = "export default ({ ctx }) => {
  const b = ctx.createBuffer(2, ctx.sampleRate, ctx.sampleRate); const source = ctx.createBufferSource(); source.buffer = b;
  source.connect(ctx.destination); source.start(0);
  for (let c = 0; c < 2; c++) { const d = b.getChannelData(c); for (let i = 0; i < d.length; i++) d[i] = Math.sin(i / 20); }
};";
    assert_eq!(design("filled", filled, "1").code, 0);
    assert!(level(&file("filled.wav"), 0.0, 1.0, "anull") > -20.0);
    // A second buffer for the same source is refused.
    let twice = "export default ({ ctx, noise }) => { const s = ctx.createBufferSource(); s.buffer = noise(1); s.buffer = null; s.buffer = noise(1); };";
    let run = design("buffer-twice", twice, "1");
    assert!(run.stderr.contains("InvalidStateError - cannot assign buffer twice"), "{}", run.stderr);
}

#[test]
fn design_has_3d_panning_a_listener_and_analysers() {
    let script = "export default ({ ctx, noise }) => {
  const source = ctx.createBufferSource(); source.buffer = noise(1);
  const panner = ctx.createPanner(); panner.panningModel = 'equalpower'; panner.distanceModel = 'linear'; panner.maxDistance = 100;
  panner.positionX.value = -5; panner.setPosition(-5, 0, -1);
  ctx.listener.setPosition(0, 0, 0); ctx.listener.forwardZ.value = -1;
  const hrtf = new PannerNode(ctx, { panningModel: 'HRTF', positionX: 3 });
  const analyser = ctx.createAnalyser(); analyser.fftSize = 512;
  if (analyser.frequencyBinCount !== 256 || panner.maxDistance !== 100 || hrtf.panningModel !== 'HRTF') throw new Error('settings not kept');
  const bins = new Float32Array(analyser.frequencyBinCount); analyser.getFloatFrequencyData(bins);
  const wave = new Uint8Array(analyser.fftSize); analyser.getByteTimeDomainData(wave);
  if (wave[0] !== 128) throw new Error('an analyser sees silence before rendering, got ' + wave[0]);
  source.connect(panner).connect(analyser).connect(ctx.destination);
  source.start(0);
  if (typeof ctx.createScriptProcessor !== 'function') throw new Error('missing');
};";
    let run = design("panned", script, "1");
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(side("panned", "c0") - side("panned", "c1") > 10.0, "left {} right {}", side("panned", "c0"), side("panned", "c1"));
    let processor = design("processor", "export default ({ ctx }) => { ctx.createScriptProcessor(256, 1, 1); };", "1");
    assert!(processor.stderr.contains("createScriptProcessor is not available"), "{}", processor.stderr);
}

#[test]
fn design_loads_samples_with_node_fs_path_url_and_decode_audio_data() {
    // A 0.5 s mono sample at 44.1 kHz next to the script, played from 0.25 s.
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=300:duration=0.5:sample_rate=44100", "-ac", "1", &file("kick.wav")]);
    let script = "import { readFileSync, existsSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'url';
export default async ({ ctx }) => {
  const file = path.join(import.meta.dirname, 'kick.wav');
  if (!existsSync(file)) throw new Error('no ' + file);
  if (fileURLToPath(new URL('./kick.wav', import.meta.url)) !== file) throw new Error('URL gave ' + fileURLToPath(new URL('./kick.wav', import.meta.url)));
  if (path.basename(file, '.wav') !== 'kick' || path.extname(file) !== '.wav' || path.dirname(file) !== import.meta.dirname) throw new Error('path');
  const data = readFileSync(file);
  const sample = await ctx.decodeAudioData(data.buffer);
  if (sample.numberOfChannels !== 1 || sample.sampleRate !== ctx.sampleRate || Math.abs(sample.duration - 0.5) > 0.01) {
    throw new Error(`decoded ${sample.numberOfChannels} channels at ${sample.sampleRate}, ${sample.duration} s`);
  }
  let failed = false;
  await ctx.decodeAudioData(new Uint8Array([1, 2, 3]).buffer).catch(() => { failed = true; });
  if (!failed) throw new Error('garbage decoded');
  const source = ctx.createBufferSource(); source.buffer = sample; source.connect(ctx.destination); source.start(0.25);
};";
    let run = design("sampler", script, "1");
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(level(&file("sampler.wav"), 0.0, 0.2, "anull") < -80.0, "sound before the sample starts");
    assert!(level(&file("sampler.wav"), 0.3, 0.4, "anull") > -20.0, "the sample did not play");
    // A missing file is Node's error.
    let missing = design("missing", "import fs from 'fs';\nexport default () => { fs.readFileSync('no-such.wav'); };", "1");
    assert!(missing.stderr.contains("ENOENT: no such file or directory, open 'no-such.wav'"), "{}", missing.stderr);
}

#[test]
fn denoise_removes_hiss_and_keeps_the_tone() {
    ok(&["sound", "denoise", &HISS, &file("no-hiss.wav")]);
    let band = |path: &str, filter: &str| level(path, 0.0, 60.0, filter);
    assert!(band(&HISS, "highpass=f=2000") - band(&file("no-hiss.wav"), "highpass=f=2000") > 6.0, "hiss not reduced");
    assert!((band(&HISS, "bandpass=f=440:w=50") - band(&file("no-hiss.wav"), "bandpass=f=440:w=50")).abs() < 2.0, "tone changed");
}

#[test]
fn eq_boosts_bass_and_cuts_treble() {
    ok(&["sound", "eq", &HISS, &file("eq.wav"), "--bass", "8", "--treble", "-8"]);
    assert_ne!(loudness(&file("eq.wav"), 0.0), loudness(&HISS, 0.0));
    assert_eq!(cli(&["sound", "eq", &HISS, &file("x-eq.wav")]).code, 1);
}

#[test]
fn match_moves_the_tonal_balance_toward_a_reference() {
    // A dull sound (low hum) matched to a bright one (high tone with noise) gets more treble.
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=f=110:d=4", "-f", "lavfi", "-i", "anoisesrc=d=4:a=0.05", "-filter_complex", "amix=inputs=2", &file("dull.wav")]);
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=f=3000:d=4", "-f", "lavfi", "-i", "anoisesrc=d=4:a=0.3", "-filter_complex", "amix=inputs=2", &file("bright.wav")]);
    let result = ok_json(&["sound", "match", &file("dull.wav"), &file("matched.wav"), "--reference", &file("bright.wav")]);
    let gap = |levels: &serde_json::Value| (levels["4 kHz"].as_f64().unwrap() - result["reference"]["4 kHz"].as_f64().unwrap()).abs();
    assert!(gap(&result["after"]) < gap(&result["before"]), "{result}");
    near(duration(&file("matched.wav")), 4.0, 0.15);
}

#[test]
fn errors_missing_file_and_help() {
    setup();
    assert_eq!(cli(&["sound", "volume", &file("nope.mp3"), &file("x-volume.mp3"), "--factor", "2"]).code, 1);
    assert_eq!(cli(&["sound", "mix", &file("sound.mp3"), &file("x-mix.mp3")]).code, 1);
    assert_eq!(cli(&["sound", "help"]).code, 0);
}

// ---------- v3 audit fixes ----------

// Quiet tone (-30 dBFS) with one loud low bang near 0 dBFS: the bang sets the measured loudness.
static PEAKY: LazyLock<String> = LazyLock::new(|| {
    run_ffmpeg(&[
        "-loglevel", "error", "-y", "-f", "lavfi",
        "-i", "aevalsrc='0.06*sin(2*PI*700*t)*(0.6+0.4*sin(2*PI*3*t))+0.95*sin(2*PI*60*t)*between(t,4,4.15)':s=48000:d=10",
        &file("peaky.wav"),
    ]);
    file("peaky.wav")
});

// Integrated loudness and true peak, measured by joEdit.
fn lufs_and_peak(path: &str) -> (f64, f64) {
    let result = ok_json(&["listen", "loudness", path]);
    (result["lufs"].as_f64().unwrap(), result["peak"].as_f64().unwrap())
}

#[test]
fn normalize_reaches_the_target_even_with_a_loud_bang_and_reports_what_it_made() {
    let result = ok_json(&["sound", "normalize", &PEAKY, &file("peaky-norm.wav")]);
    let (lufs, peak) = lufs_and_peak(&file("peaky-norm.wav"));
    assert!((lufs + 14.0).abs() <= 1.0, "made {lufs} LUFS: {result}");
    assert!(peak <= -1.5, "peak {peak}");
    assert_eq!(result["reached"], true, "{result}");
    assert!((result["after"].as_f64().unwrap() - lufs).abs() < 0.2, "{result}");
    assert!(result["before"].as_f64().unwrap() < -16.0, "{result}");
}

#[test]
fn normalize_takes_a_target_and_keeps_peaks_under_it_after_aac() {
    ok(&["sound", "normalize", &PEAKY, &file("peaky-16.m4a"), "--lufs", "-16", "--peak", "-1"]);
    let (lufs, peak) = lufs_and_peak(&file("peaky-16.m4a"));
    assert!((lufs + 16.0).abs() <= 1.0, "{lufs}");
    assert!(peak <= -1.0, "peak after AAC {peak}");
    assert_eq!(cli(&["sound", "normalize", &PEAKY, &file("x.wav"), "--lufs", "-60"]).code, 1);
}

#[test]
fn volume_never_clips_and_says_the_peak() {
    let result = ok_json(&["sound", "volume", &PEAKY, &file("peaky-loud.wav"), "--factor", "10"]);
    let made = peak(&file("peaky-loud.wav"));
    assert!(made <= -0.2, "clipped: peak {made}");
    assert!((result["peak"].as_f64().unwrap() - made).abs() < 0.2, "{result}");
}

#[test]
fn sound_edits_on_a_video_copy_the_picture_and_webm_works() {
    setup();
    let picture_md5 = |path: &str| {
        let output = Command::new(FFMPEG.as_str()).args(["-loglevel", "error", "-i", path, "-map", "0:v", "-c", "copy", "-f", "md5", "-"]).output().unwrap();
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    for (command, extra) in [("volume", vec!["--factor", "0.5"]), ("normalize", vec![]), ("fade", vec!["--in", "1"]), ("eq", vec!["--bass", "3"])] {
        let output = file(&format!("video-{command}.mp4"));
        let input = file("in.mp4");
        let mut args = vec!["sound", command, input.as_str(), output.as_str()];
        args.extend(extra);
        ok(&args);
        assert_eq!(picture_md5(&output), picture_md5(&file("in.mp4")), "{command} re-encoded the picture");
    }
    // .webm needs VP9 and Opus: they are made, not copied into a container that cannot hold H.264/AAC.
    ok(&["sound", "denoise", &file("in.mp4"), &file("video-denoise.webm")]);
    let streams = probe(&file("video-denoise.webm")).unwrap().streams;
    let codecs: Vec<&str> = streams.iter().map(|s| s.codec_name.as_str()).collect();
    assert_eq!(codecs, ["vp9", "opus"]);
}

#[test]
fn denoise_follows_the_amount_and_removes_hum() {
    // A tone with pauses, white hiss and 60 Hz hum all the way through.
    run_ffmpeg(&[
        "-loglevel", "error", "-y", "-f", "lavfi", "-i", "aevalsrc='0.3*sin(2*PI*600*t)*lt(mod(t,2),1)':s=48000:d=6",
        "-f", "lavfi", "-i", "anoisesrc=d=6:c=white:a=0.01:r=48000", "-f", "lavfi", "-i", "sine=f=60:d=6:sample_rate=48000",
        "-filter_complex", "[2]volume=0.2[h];[0][1][h]amix=inputs=3:normalize=0", &file("noisy-voice.wav"),
    ]);
    let pause_hiss = |path: &str| level(path, 1.2, 0.6, "highpass=f=2000");
    let hum = |path: &str| level(path, 0.0, 6.0, "bandpass=f=60:width_type=q:w=8");
    let gentle = ok_json(&["sound", "denoise", &file("noisy-voice.wav"), &file("denoised-5.wav"), "--amount", "5"]);
    ok(&["sound", "denoise", &file("noisy-voice.wav"), &file("denoised-30.wav"), "--amount", "30"]);
    let (before, light, strong) = (pause_hiss(&file("noisy-voice.wav")), pause_hiss(&file("denoised-5.wav")), pause_hiss(&file("denoised-30.wav")));
    assert!(before - strong > 15.0 && light - strong > 8.0, "hiss {before} -> {light} (5) / {strong} (30)");
    assert_eq!(gentle["hum"], 60, "{gentle}");
    assert!(hum(&file("noisy-voice.wav")) - hum(&file("denoised-30.wav")) > 8.0, "hum not removed");
    // The tone keeps its level.
    assert!((level(&file("noisy-voice.wav"), 0.2, 0.6, "bandpass=f=600") - level(&file("denoised-30.wav"), 0.2, 0.6, "bandpass=f=600")).abs() < 2.0);
    assert_eq!(cli(&["sound", "denoise", &file("noisy-voice.wav"), &file("x.wav"), "--amount", "99"]).code, 1);
}

#[test]
fn duck_hears_a_quiet_voice_too() {
    let (music, _) = &*DUCK_FILES;
    // The voice at about -50 dBFS (a lavalier with low gain): still heard as speech, so the music still dips.
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=1000:duration=2", "-af", "volume=-30dB,adelay=2000|2000,apad=whole_dur=6", &file("quiet-voice.wav")]);
    let result = ok_json(&["sound", "duck", music, &file("quiet-voice.wav"), &file("ducked-quiet.wav")]);
    let speech = result["speech"].as_array().unwrap();
    assert_eq!(speech.len(), 1, "{result}");
    near(speech[0][0].as_f64().unwrap(), 2.0, 0.1);
    let music_at = |from: f64| level(&file("ducked-quiet.wav"), from, 1.0, "lowpass=f=400");
    assert!(music_at(0.5) - music_at(2.5) > 8.0, "the music did not dip");
}

#[test]
fn timeline_checks_its_clips_and_starts_a_negative_at_inside_the_file() {
    let (music, _) = &*DUCK_FILES;
    let write = |name: &str, clips: serde_json::Value| {
        fs::write(file(name), clips.to_string()).unwrap();
        file(name)
    };
    // "at": -2 plays the music from 2 s into the file, from the start of the mix (it used to crash).
    let early = write("early.json", serde_json::json!([{ "file": music, "role": "music", "at": -2 }]));
    ok(&["sound", "timeline", &early, &file("early.wav")]);
    near(duration(&file("early.wav")), 4.0, 0.05);
    for (n, (clips, says)) in [
        (serde_json::json!([{ "file": music, "duck": true }]), "unknown field"),
        (serde_json::json!([{ "file": music, "role": "Music" }]), "lowercase"),
        (serde_json::json!([{ "file": music, "from": 3, "to": 1 }]), "must be after"),
        (serde_json::json!([{ "file": music, "pan": 5 }]), "pan"),
        (serde_json::json!([{ "file": music, "volume": -1 }]), "volume"),
    ]
    .into_iter()
    .enumerate()
    {
        let run = cli(&["sound", "timeline", &write(&format!("bad{n}.json"), clips), &file("x.wav")]);
        assert_eq!(run.code, 1);
        assert!(run.stderr.contains(says), "{}", run.stderr);
    }
}

#[test]
fn trim_and_tone_refuse_impossible_requests() {
    let short = cli(&["sound", "trim", &TONE, &file("x.wav"), "--start", "5", "--end", "6"]);
    assert!(short.code == 1 && short.stderr.contains("after the end"), "{}", short.stderr);
    assert_eq!(cli(&["sound", "trim", &TONE, &file("x.wav"), "--start", "-1", "--end", "1"]).code, 1);
    ok(&["sound", "trim", &TONE, &file("tone-part.wav"), "--start", "0.5", "--end", "1.5"]);
    near(duration(&file("tone-part.wav")), 1.0, 0.02);
    assert_eq!(cli(&["sound", "tone", &file("x.wav"), "--frequency", "30000"]).code, 1);
}

#[test]
fn design_stops_a_script_that_never_ends() {
    fs::write(file("forever.js"), "export default ({ ctx }) => { while (true) {} };\n").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_joedit"))
        .args(["sound", "design", &file("forever.js"), &file("x.wav")])
        .env("JOEDIT_HOME", lib())
        .env("JOEDIT_DESIGN_SECONDS", "2")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("endless loop"), "{}", String::from_utf8_lossy(&output.stderr));
}

// ---------- Effects from words (the sfx and stable-audio models) ----------

#[test]
fn generate_checks_its_flags_and_names_the_install() {
    let home = fake_home("generate-home");
    let run = |args: &[&str]| cli_in(&home, &home, &[&["sound", "generate", "hit.wav"], args].concat(), &[]);
    for (args, words) in [
        (&["--duration", "3"][..], "--prompt"),
        (&["--prompt", "a door slams", "--duration", "0"][..], "--duration"),
        (&["--prompt", "a door slams", "--model", "nonsense"][..], "nonsense"),
        (&["--prompt", "a door slams"][..], "joedit "), // what to install, or that there is no engine for this system
    ] {
        let result = run(args);
        assert_eq!(result.code, 1, "{args:?}");
        assert!(result.stderr.contains(words), "{args:?}: {}", result.stderr);
    }
    assert!(!home.join("hit.wav").exists());
    let can = sound::can_generate();
    assert!(can["install"].as_str().unwrap().starts_with("joedit install "), "{can}");
}

#[test]
fn a_model_with_conditions_asks_for_its_licence_first() {
    let home = fake_home("licence-home");
    let result = cli_in(&home, &home, &["install", "stable-audio"], &[]);
    assert_eq!(result.code, 1);
    assert!(result.stderr.contains("--accept-licence") && result.stderr.contains("Stability"), "{}", result.stderr);
    assert!(!home.join(".models").join("licences.json").exists());
}

#[test]
fn a_loop_of_any_length_is_heard_where_it_plays() {
    // 2.01 s is no whole number of the 50 ms steps speech is measured in: the 21st time it speaks is at 40.2 s.
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=1000:duration=0.5", "-af", "apad=whole_dur=2.01", &file("odd-loop.wav")]);
    let clips = serde_json::json!([{ "file": "duck-music.wav", "role": "ambience", "loop": true }, { "file": "odd-loop.wav", "role": "voice", "loop": true }]);
    let _ = &*DUCK_FILES;
    fs::write(file("odd-loop.json"), clips.to_string()).unwrap();
    let result = ok_json(&["sound", "timeline", &file("odd-loop.json"), &file("odd-loop-mix.wav"), "--length", "42"]);
    let speech = result["speech"].as_array().unwrap();
    assert_eq!(speech.len(), 21, "{result}");
    near(speech[20][0].as_f64().unwrap(), 40.2, 0.06);
}

#[test]
#[cfg(unix)]
fn a_model_whose_licence_nobody_accepted_is_never_used() {
    // Its files are here (copied, or left by an older install), but no record says that somebody accepted.
    let home = fake_home("licence-files-home");
    fake_audio_engine(&home, "stable-audio", &file("tone.wav"), 2, 2);
    let generate = || cli_in(&home, &home, &["sound", "generate", "rain.wav", "--prompt", "rain"], &[]);
    for record in [None, Some("{\"stable-audio\": false}")] {
        if let Some(record) = record {
            fs::write(home.join(".models").join("licences.json"), record).unwrap();
        }
        let made = generate();
        assert!(made.code == 1 && made.stderr.contains("install sfx"), "{record:?}: {}{}", made.stdout, made.stderr);
    }
}

#[test]
fn generate_makes_an_effect_from_words() {
    // The sfx model takes half a minute, so only the quick one runs in tests.
    if !has_model("stable-audio") {
        return skip("stable-audio model not installed");
    }
    let result = ok_json(&["sound", "generate", &file("door.wav"), "--prompt", "a heavy wooden door slams shut", "--duration", "2", "--seed", "7", "--model", "stable-audio"]);
    near(duration(&file("door.wav")), 2.0, 0.1);
    assert_eq!(result["seed"], 7);
    assert!(result["hit"].as_f64().unwrap() < 2.0);
}

#[test]
fn a_licence_with_conditions_is_asked_once_and_remembered() {
    // With a stand-in: a test never accepts a real licence.
    let record = DIR.join("licence-record").join("licences.json");
    let ask = |accepted: bool| check_licence("stand-in", "Only for tests.", accepted, &record);
    let error = ask(false).unwrap_err().to_string();
    assert!(error.contains("Only for tests.") && error.contains("install stand-in --accept-licence"), "{error}");
    assert!(!record.exists());
    ask(true).unwrap();
    ask(false).unwrap();
    assert!(check_licence("another", "Other terms.", false, &record).is_err(), "one acceptance is not for every model");
}

#[test]
fn every_model_that_is_not_freely_licensed_has_its_conditions_written() {
    for (name, model) in AI_MODELS.iter() {
        let free = ["MIT", "Apache-2.0", "BSD", "CC0", "CC-BY-4.0"].iter().any(|licence| model.license.starts_with(licence));
        let asks = LICENCE_CONDITIONS.iter().any(|(n, _)| n == name);
        assert!(free != asks, "{name} ({}): free {free}, asks {asks}", model.license);
    }
    assert!(LICENCE_CONDITIONS.iter().all(|(name, _)| AI_MODELS.contains_key(name)));
}

#[test]
#[cfg(unix)]
fn a_short_effect_is_cut_at_its_hit_and_levelled_after_the_cut() {
    // The stand-in model makes a second of sound with a quiet hit at 0.5 s. Asked for 0.2 s, that hit is the sound.
    let home = fake_home("short-effect-home");
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "aevalsrc='0.05*sin(2*PI*800*t)*gte(t,0.5)*exp(-12*(t-0.5))':s=48000:d=1", &file("late-hit.wav")]);
    fake_audio_engine(&home, "sfx", &file("late-hit.wav"), 2, 2);
    let run = |name: &str, duration: &str| {
        let made = cli_in(&home, &home, &["sound", "generate", name, "--prompt", "a tap", "--duration", duration, "--model", "sfx"], &[]);
        assert_eq!(made.code, 0, "{}", made.stderr);
        let made: serde_json::Value = serde_json::from_str(made.stdout.trim()).unwrap();
        (made["hit"].as_f64().unwrap(), home.join(name).to_string_lossy().into_owned())
    };
    let (hit, short) = run("short.wav", "0.2");
    near(duration(&short), 0.2, 0.01);
    near(sound::peak_db(&short).unwrap(), -3.0, 0.3);
    near(hit, 0.02, 0.011);
    // A sound as long as the model made it is not cut: its hit stays where it was.
    let (hit, whole) = run("whole.wav", "1");
    near(hit, 0.5, 0.02);
    near(sound::peak_db(&whole).unwrap(), -3.0, 0.3);
    // Nothing was cut off its beginning, so it does not fade in.
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=800:sample_rate=48000:duration=1", &file("late-hit.wav")]);
    let (_, steady) = run("steady.wav", "1");
    near(level(&steady, 0.0, 0.05, "anull"), level(&steady, 0.4, 0.05, "anull"), 1.0);
}

#[test]
#[cfg(unix)]
fn stopping_joedit_stops_the_engine_it_started() {
    let home = fake_home("stop-engine-home");
    fake_audio_engine(&home, "sfx", &file("tone.wav"), 2, 2);
    // It takes a moment to stop, as the real one does.
    let engine = format!("#!/bin/sh\ntrap 'sleep 0.05; exit 1' TERM\necho $$ >> '{}'\nwhile :; do sleep 0.1; done\n", home.join("engine.pid").display());
    fs::write(home.join("libs").join("audio").join("audiocpp_cli"), engine).unwrap();
    let mut joedit = std::process::Command::new(env!("CARGO_BIN_EXE_joedit")).args(["sound", "generate", "x.wav", "--prompt", "a tap"]).env("JOEDIT_HOME", &home).current_dir(&home).spawn().unwrap();
    let engine = || fs::read_to_string(home.join("engine.pid")).unwrap_or_default().trim().to_string();
    assert!(wait_until(10.0, || !engine().is_empty()), "the engine never started");
    // Answers whether there was such a program to send the signal to.
    let signal = |name: &str, pid: &str| std::process::Command::new("kill").args([name, pid]).stderr(std::process::Stdio::null()).status().unwrap().success();
    assert!(signal("-TERM", &joedit.id().to_string()));
    joedit.wait().unwrap();
    // An engine that was stopped is not one that failed: it is not started again on the processor.
    assert_eq!(engine().lines().count(), 1, "the engine was started again");
    assert!(wait_until(3.0, || !signal("-0", &engine())), "the engine runs on without joEdit");
}

// ---------- A voice stays clear ----------

// How loud one tone is in a sound between two times, in dB (0: a full-scale tone).
fn tone_level(path: &str, hz: f64, from: f64, to: f64) -> f64 {
    let sound = sound::decode(path, from, Some(to)).unwrap();
    let step = 2.0 * std::f64::consts::PI * hz / f64::from(sound::RATE);
    let part = |wave: fn(f64) -> f64| sound[0].iter().enumerate().map(|(n, v)| f64::from(*v) * wave(step * n as f64)).sum::<f64>() * 2.0 / sound[0].len() as f64;
    20.0 * part(f64::sin).hypot(part(f64::cos)).max(1e-9).log10()
}

#[test]
fn music_and_ambience_go_down_as_far_as_a_voice_needs() {
    // The voice is a 1000 Hz tone in bursts like syllables (0.15 s of every 0.25), from 1.5 to 4.5 s of the mix.
    let folder = DIR.join("clear-voice");
    fs::create_dir_all(&folder).unwrap();
    let at = |name: &str| folder.join(name).to_string_lossy().into_owned();
    let tone = |name: &str, sound: &str| run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", &format!("aevalsrc='{sound}':s=48000:d=7"), &at(name)]);
    tone("voice.wav", "0.2*sin(2*PI*1000*t)*lt(mod(t,0.25),0.15)*lt(t,3)");
    tone("quiet-voice.wav", "0.02*sin(2*PI*1000*t)*lt(mod(t,0.25),0.15)*lt(t,3)");
    tone("music.wav", "0.4*sin(2*PI*500*t)");
    tone("sea.wav", "0.4*sin(2*PI*700*t)");
    tone("far-sea.wav", "0.01*sin(2*PI*700*t)");
    let mix = |name: &str, voice: &str, music: &str, ambience: &str, duck: Option<f64>| {
        let clip = |file: &str, role: &str| sound::Clip { file: at(file), role: Some(role.into()), ..Default::default() };
        let mut clips = vec![sound::Clip { at: Some(1.5), ..clip(voice, "voice") }];
        clips.extend((!music.is_empty()).then(|| clip(music, "music")));
        clips.extend((!ambience.is_empty()).then(|| clip(ambience, "ambience")));
        sound::mix_clips(&clips, &at(name), &sound::MixOptions { length: Some(6.5), duck }).unwrap();
        at(name)
    };
    // A syllable (2.53 to 2.63 s) over a bed, and how far that bed went down from where it starts (0.2 to 1 s), in dB.
    let over = |mixed: &str, bed: f64| tone_level(mixed, 1000.0, 2.53, 2.63) - tone_level(mixed, bed, 2.0, 4.0);
    let dip = |mixed: &str, bed: f64| tone_level(mixed, bed, 0.2, 1.0) - tone_level(mixed, bed, 2.0, 4.0);
    for voice in ["voice.wav", "quiet-voice.wav"] {
        let mixed = mix("all.wav", voice, "music.wav", "sea.wav", None);
        assert!(over(&mixed, 500.0) > 17.0 && over(&mixed, 700.0) > 17.0, "{voice}: music {} dB and sea {} dB under it", over(&mixed, 500.0), over(&mixed, 700.0));
        assert!(over(&mixed, 500.0) < 26.0, "{voice}: the music went down more than it needs");
    }
    // Ambience that is far under the voice already stays as it is; music always goes down a little.
    let mixed = mix("far.wav", "voice.wav", "", "far-sea.wav", None);
    near(dip(&mixed, 700.0), 0.0, 0.3);
    // An amount that was asked for is exact.
    let mixed = mix("exact.wav", "quiet-voice.wav", "music.wav", "", Some(6.0));
    near(dip(&mixed, 500.0), 6.0, 0.3);
    near(tone_level(&mixed, 1000.0, 2.53, 2.63), 20.0 * 0.02f64.log10(), 0.3);
}

#[test]
fn lengthen_fills_a_long_clip_without_a_gap() {
    // 5 seconds of noise for a 17 second clip (as `video generate --sound` does with a model's 30 seconds).
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "anoisesrc=a=0.3:d=5:r=48000", &file("noise5.wav")]);
    sound::lengthen(&file("noise5.wav"), &file("noise17.wav"), 17.0).unwrap();
    near(duration(&file("noise17.wav")), 17.0, 0.01);
    // As loud in every tenth of a second, seams included.
    let audio = joedit::areas::listen::mono_samples(&file("noise17.wav"), 16000, 0.0, None).unwrap();
    let loudness: Vec<f64> = audio[..16000 * 169 / 10].chunks(1600).map(|c| (c.iter().map(|v| f64::from(v * v)).sum::<f64>() / c.len() as f64).sqrt()).collect();
    let average = loudness.iter().sum::<f64>() / loudness.len() as f64;
    assert!(loudness.iter().all(|l| (l / average - 1.0).abs() < 0.25), "{loudness:?}");
    // Shorter than the sound: only cut.
    sound::lengthen(&file("noise5.wav"), &file("noise3.wav"), 3.0).unwrap();
    near(duration(&file("noise3.wav")), 3.0, 0.01);
}
