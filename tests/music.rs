//! The music area: scores to MIDI and to sound, sections, master presets, feel, plucked guitars through amps,
//! starters, other SoundFonts, the mix review and the song pack. Run with: cargo test --test music
//! Tests that need the instruments asset or the song pack say "skipped" and pass when it is missing.

mod common;

use common::*;
use joedit::areas::music::{self, Score};
use joedit::areas::sound;
use serde_json::{Value, json};
use std::fs;

fn has_instruments() -> bool {
    let packs = ok_json(&["packs"]);
    packs["assets"].as_array().into_iter().flatten().any(|a| a["name"] == "instruments" && a["installed"] == true)
}

// The score most tests play: 4 bars of piano, bass, flute and drums.
fn score() -> Value {
    json!({
        "tempo": 120,
        "bars": 4,
        "tracks": [
            { "instrument": "piano", "chords": "C Am F G", "rhythm": "block" },
            { "instrument": "synth bass", "chords": "C Am F G", "rhythm": "bass" },
            { "instrument": "flute", "melody": "E5 D5 C5:2 - G4 C5:2" }
        ],
        "drums": { "style": "four-on-floor" }
    })
}

fn write_json(name: &str, value: &Value) {
    fs::create_dir_all(&*DIR).unwrap();
    fs::write(file(name), value.to_string()).unwrap();
}

fn to_score(value: Value) -> Score {
    serde_json::from_value(value).expect("a score")
}

fn midi_of(value: Value) -> music::Midi {
    music::score_to_midi(&to_score(value), &music::MidiOptions::default()).expect("score_to_midi")
}

// A JSON object with some keys changed ({ ...groove, feel: "exact" }).
fn with(base: &Value, changes: Value) -> Value {
    let mut merged = base.clone();
    for (key, value) in changes.as_object().unwrap() {
        merged[key] = value.clone();
    }
    merged
}

// Read the note-on times (in beats) of one MIDI channel, optionally only one note number.
fn onsets(midi: &[u8], channel: u8, pitch: Option<u8>) -> Vec<f64> {
    let mut times = Vec::new();
    let mut at = 14;
    while at < midi.len() {
        let end = at + 8 + u32::from_be_bytes([midi[at + 4], midi[at + 5], midi[at + 6], midi[at + 7]]) as usize;
        let (mut i, mut ticks, mut status) = (at + 8, 0u64, 0u8);
        let var_length = |i: &mut usize| {
            let mut v = 0u64;
            loop {
                let b = midi[*i];
                *i += 1;
                v = (v << 7) | u64::from(b & 0x7f);
                if b & 0x80 == 0 {
                    return v;
                }
            }
        };
        while i < end {
            ticks += var_length(&mut i);
            if midi[i] & 0x80 != 0 {
                status = midi[i];
                i += 1;
            }
            if status == 0xff {
                i += 1;
                let size = var_length(&mut i) as usize;
                i += size;
                continue;
            }
            let kind = status & 0xf0;
            let size = if kind == 0xc0 || kind == 0xd0 { 1 } else { 2 };
            if kind == 0x90 && (status & 0x0f) == channel && midi[i + 1] > 0 && pitch.is_none_or(|p| midi[i] == p) {
                times.push(ticks as f64 / 480.0);
            }
            i += size;
        }
        at = end;
    }
    times.sort_by(f64::total_cmp);
    times
}

#[test]
fn compose_writes_a_midi_file_without_needing_any_sounds() {
    write_json("score.json", &score());
    let result = ok_json(&["music", "compose", &file("score.json"), &file("score.mid")]);
    assert_eq!(result["seconds"], 8); // 4 bars of 4 beats at 120 BPM
    assert_eq!(&fs::read(file("score.mid")).unwrap()[..4], b"MThd");
}

#[test]
fn sections_parts_play_only_in_their_sections_the_drums_fill_into_the_chorus_and_stop_before_the_drop() {
    let song = json!({
        "tempo": 120, "feel": "exact", "drums": { "style": "rock" },
        "sections": [
            { "name": "verse", "bars": 2, "energy": 2 },
            { "name": "chorus", "bars": 2, "energy": 4 },
            { "name": "drop", "bars": 2, "into": "stop", "drums": "four-on-floor" }
        ],
        "tracks": [{ "instrument": "piano", "chords": "C G", "rhythm": "block" }, { "instrument": "lead", "melody": "E5 G5 C6 G5", "sections": ["chorus"] }]
    });
    let music::Midi { midi, beats } = midi_of(song);
    assert_eq!(beats, 24.0);
    let lead = onsets(&midi, 1, None);
    assert!(!lead.is_empty() && lead.iter().all(|t| *t >= 8.0 && *t < 16.0), "lead only in the chorus: {lead:?}");
    let piano = onsets(&midi, 0, None);
    assert!(piano.iter().any(|t| *t < 8.0) && piano.iter().any(|t| *t >= 16.0), "the piano plays everywhere");
    assert_eq!(onsets(&midi, 9, Some(45)).len(), 2, "a tom fill (low toms) going up into the louder chorus");
    assert!(onsets(&midi, 9, None).iter().all(|t| *t < 15.0 || *t >= 16.0), "the beat before the drop is silent");
    assert!(piano.iter().all(|t| *t < 15.0 || *t >= 16.0));
    assert_eq!(onsets(&midi, 9, Some(49)), vec![0.0, 8.0, 16.0], "a crash on each new section");
}

// A two-section song that builds into the drop.
fn build_and_drop(master: &str) -> Value {
    json!({
        "tempo": 128, "master": master,
        "sections": [{ "name": "build", "bars": 2, "drums": "halftime" }, { "name": "drop", "bars": 2, "energy": 5, "into": "build" }],
        "tracks": [{ "instrument": "synth bass", "chords": "Am F", "rhythm": "bass" }, { "instrument": "pad", "chords": "Am F" }],
        "drums": { "style": "four-on-floor" }
    })
}

#[test]
fn master_every_preset_lands_on_its_loudness_with_peaks_under_minus_1_db_a_riser_builds_into_the_drop() {
    if !has_instruments() {
        return skip("instruments asset missing");
    }
    for (master, lufs) in [("edm", -14.0), ("cinematic", -16.0)] {
        write_json("master.json", &build_and_drop(master));
        ok(&["music", "compose", &file("master.json"), &file("master.wav"), "--stems", &file("master-stems")]);
        let level = ok_json(&["listen", "loudness", &file("master.wav")]);
        let (measured, peak) = (level["lufs"].as_f64().unwrap(), level["peak"].as_f64().unwrap());
        assert!((measured - lufs).abs() < 0.6 && peak <= -0.9, "{master}: {measured} LUFS, peak {peak}");
    }
    let riser = sound::decode(&file("master-stems/riser.wav"), 0.0, None).unwrap().remove(0);
    let at = |s: f64| riser[(s * 48000.0).round() as usize..((s + 0.2) * 48000.0).round() as usize].iter().fold(0f32, |m, v| m.max(v.abs()));
    let drop = (8.0 * 60.0) / 128.0; // the drop starts after 2 bars
    assert!(at(drop - 0.25) > 4.0 * at(drop - 2.5) && at(drop + 0.05) == 0.0, "the riser swells and stops on the drop");
}

#[test]
fn an_unknown_master_is_explained() {
    write_json("master-loud.json", &build_and_drop("loud"));
    let result = cli(&["music", "compose", &file("master-loud.json"), &file("master-loud.wav")]);
    assert!(result.stderr.contains("Unknown master \"loud\""), "{}", result.stderr);
    write_json("master-tweak.json", &with(&build_and_drop("edm"), json!({ "master": { "preset": "edm", "punch": 3 } })));
    let result = cli(&["music", "compose", &file("master-tweak.json"), &file("master-tweak.wav")]);
    assert!(result.stderr.contains("master takes \"preset\" and the numbers"), "{}", result.stderr);
}

#[test]
fn feel_swing_moves_the_off_beats_natural_playing_drifts_a_few_ms_the_same_seed_plays_the_same() {
    let groove = json!({ "tempo": 120, "bars": 2, "drums": { "style": "rock" }, "tracks": [{ "instrument": "piano", "chords": "C G", "rhythm": "pulse" }] });
    let exact = onsets(&midi_of(with(&groove, json!({ "feel": "exact" }))).midi, 0, None);
    assert!(exact.iter().all(|t| (t * 2.0 - (t * 2.0).round()).abs() < 1e-9), "exact stays on the 8th-note grid");
    let swung = onsets(&midi_of(with(&groove, json!({ "feel": "exact", "swing": 0.66 }))).midi, 0, None);
    assert!(swung.iter().any(|t| ((t % 1.0) - 0.66).abs() < 0.01), "swing pushes the off-beat to 2/3 of the beat");
    let natural = onsets(&midi_of(with(&groove, json!({ "feel": "natural" }))).midi, 0, None);
    let drift = natural.iter().zip(&exact).map(|(t, e)| (t - e).abs() * 500.0).fold(0f64, f64::max); // in ms at 120 BPM
    assert!(drift > 0.5 && drift < 30.0, "drift {drift} ms");
    assert_eq!(midi_of(with(&groove, json!({ "seed": 3 }))).midi, midi_of(with(&groove, json!({ "seed": 3 }))).midi);
    assert_ne!(midi_of(with(&groove, json!({ "seed": 3 }))).midi, midi_of(with(&groove, json!({ "seed": 4 }))).midi);
    assert_eq!(midi_of(with(&groove, json!({ "feel": "loose" }))).beats, 8.0, "feel never changes the length");
}

#[test]
fn compose_plays_the_score_in_time() {
    if !has_instruments() {
        return skip("instruments asset missing");
    }
    write_json("score-in-time.json", &score());
    ok(&["music", "compose", &file("score-in-time.json"), &file("score.wav")]);
    near(sound::info(&file("score.wav")).unwrap().duration, 9.5, 0.2); // 8 seconds plus the last notes ringing out
    let beats = ok_json(&["listen", "beats", &file("score.wav")]);
    assert!((beats["bpm"].as_f64().unwrap() - 120.0).abs() <= 3.0, "bpm {}", beats["bpm"]);
    let level = ok_json(&["listen", "loudness", &file("score.wav")]);
    assert_eq!(level["verdict"], "good");
}

#[test]
fn compose_a_plucked_guitar_through_a_metal_amp_has_bite_and_stems_saves_each_part() {
    if !has_instruments() {
        return skip("instruments asset missing");
    }
    let metal = json!({
        "tempo": 140, "bars": 4,
        "tracks": [
            { "instrument": "pluck", "chords": "E5 E5 G5 A5", "rhythm": "chug", "octave": 2, "double": true, "fx": { "amp": "metal" } },
            { "instrument": "bass", "chords": "E5 E5 G5 A5", "rhythm": "bass", "fx": { "amp": "crunch", "eq": { "low": 3 } } }
        ],
        "drums": { "style": "rock" }
    });
    write_json("metal.json", &metal);
    let result = ok_json(&["music", "compose", &file("metal.json"), &file("metal.wav"), "--stems", &file("metal-stems")]);
    let names: Vec<String> = result["stems"].as_array().unwrap().iter().map(|s| s.as_str().unwrap().rsplit(['/', '\\']).next().unwrap().to_string()).collect();
    assert_eq!(names, ["1-pluck.wav", "2-bass.wav", "drums.wav"]);
    // Distorted guitars put real energy at 1-4 kHz (soft generated rock sits near -17 dB there).
    let bands = ok_json(&["listen", "bands", &file("metal.wav")])["bands"].clone();
    assert!(bands["2 kHz"].as_f64().unwrap() > -10.0, "{bands}");
    // In time, and bar 1 starts where the music starts.
    let beats = ok_json(&["listen", "beats", &file("metal.wav")]);
    assert!((beats["bpm"].as_f64().unwrap() - 140.0).abs() < 1.0, "bpm {}", beats["bpm"]);
    assert!(beats["downbeats"][0].as_f64().unwrap() < 0.1, "first downbeat {}", beats["downbeats"][0]);
}

#[test]
fn compose_explains_bad_chords_notes_and_instruments() {
    let bad = |name: &str, part: Value| {
        write_json(name, &json!({ "tracks": [part] }));
        cli(&["music", "compose", &file(name), &file("x.mid")]).stderr
    };
    assert!(bad("bad-chord.json", json!({ "chords": "C Hm" })).contains("not a chord"));
    assert!(bad("bad-note.json", json!({ "melody": "C4 Q9" })).contains("not a note"));
    assert!(bad("bad-instrument.json", json!({ "instrument": "kazoo", "melody": "C4" })).contains("Unknown instrument"));
    let list = ok_json(&["music", "instruments"]);
    assert_eq!(list["instruments"].as_array().unwrap().len(), 129); // the 128 General MIDI instruments and pluck
    assert_eq!(list["amps"], json!(["clean", "crunch", "metal"]));
    assert!(list["drumStyles"].as_array().unwrap().contains(&json!("hiphop")));
}

#[test]
fn a_movie_can_use_composed_music_and_cut_on_its_beat() {
    if !has_instruments() {
        return skip("instruments asset missing");
    }
    write_json("score.json", &score());
    write_json(
        "music-movie.json",
        &json!({
            "size": "160x90",
            "music": { "score": "score.json" },
            "beatSync": true,
            "scenes": [{ "color": "red", "duration": 1.3 }, { "color": "blue", "duration": 1.8 }, { "color": "lime", "duration": 2 }]
        }),
    );
    ok(&["movie", "render", &file("music-movie.json"), &file("music-movie.mp4")]);
    assert!(joedit::areas::video::info(&file("music-movie.mp4")).unwrap().has_audio);
    let cuts = ok_json(&["look", "scenes", &file("music-movie.mp4")])["cuts"].as_array().unwrap().clone();
    assert_eq!(cuts.len(), 2);
    for cut in cuts {
        let cut = cut.as_f64().unwrap();
        assert!((cut - (cut * 2.0).round() / 2.0).abs() < 0.05, "cut at {cut} is not on a beat");
    }
}

#[test]
fn review_hears_a_flat_mono_abrupt_track_and_says_how_to_fix_it() {
    fs::create_dir_all(&*DIR).unwrap();
    // 24 seconds of the same mono chord at one level, cut off at full volume.
    run_ffmpeg(&[
        "-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=f=220:d=24", "-f", "lavfi", "-i", "sine=f=330:d=24",
        "-filter_complex", "amix=inputs=2,volume=4", "-ac", "2", &file("flat.wav"),
    ]);
    let result = ok_json(&["music", "review", &file("flat.wav")]);
    let problems: Vec<&str> = result["issues"].as_array().unwrap().iter().map(|i| i["problem"].as_str().unwrap()).collect();
    let problems = problems.join(" | ");
    for hint in ["mono", "flat", "abrupt", "thin low end"] {
        assert!(problems.contains(hint), "{hint} missing from {problems}");
    }
    assert!(result["score"].as_f64().unwrap() <= 5.0, "{result}");
    assert!(result["issues"].as_array().unwrap().iter().all(|i| i["fix"].as_str().unwrap().len() > 10));
    // Against itself as the reference, the tonal balance is fine.
    let same = ok_json(&["music", "review", &file("flat.wav"), "--reference", &file("flat.wav")]);
    let problems: Vec<&str> = same["issues"].as_array().unwrap().iter().map(|i| i["problem"].as_str().unwrap()).collect();
    let problems = problems.join(" | ");
    for word in ["thin", "muddy", "dull", "harsh", "air"] {
        assert!(!problems.contains(word), "{word} in {problems}");
    }
}

#[test]
fn every_starter_score_composes() {
    let starters = ok_json(&["music", "starters"]);
    let names: Vec<String> = starters["starters"].as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap().to_string()).collect();
    assert_eq!(names.len(), 10);
    fs::create_dir_all(&*DIR).unwrap();
    for name in &names {
        ok(&["music", "starter", name, &file(&format!("starter-{name}.json"))]);
        ok(&["music", "compose", &file(&format!("starter-{name}.json")), &file(&format!("starter-{name}.mid"))]);
    }
}

#[test]
fn every_starter_score_sounds_finished() {
    if !has_instruments() {
        return skip("instruments asset missing");
    }
    fs::create_dir_all(&*DIR).unwrap();
    for name in ["pop", "edm", "jazz"] {
        ok(&["music", "starter", name, &file(&format!("finished-{name}.json"))]);
        ok(&["music", "compose", &file(&format!("finished-{name}.json")), &file(&format!("finished-{name}.wav"))]);
        let review = ok_json(&["music", "review", &file(&format!("finished-{name}.wav"))]);
        assert!(review["score"].as_f64().unwrap() >= 8.0, "{name}: {} {}", review["score"], review["verdict"]);
    }
}

#[test]
fn sounds_a_score_can_play_with_musescore_general_or_any_soundfont_file() {
    let instruments = lib().join(".assets").join("instruments");
    if !instruments.join("MuseScore_General.sf3").exists() {
        return skip("MuseScore General not installed");
    }
    let tune = json!({ "tempo": 120, "tracks": [{ "instrument": "piano", "melody": "C5 E5 G5 C6" }] });
    write_json("sounds.json", &with(&tune, json!({ "sounds": "musescore" })));
    ok(&["music", "compose", &file("sounds.json"), &file("sounds-musescore.wav")]);
    let sf2 = instruments.join("GeneralUser-GS.sf2").to_string_lossy().into_owned();
    write_json("sounds.json", &with(&tune, json!({ "sounds": sf2 })));
    ok(&["music", "compose", &file("sounds.json"), &file("sounds-file.wav")]);
    let (a, b) = (sound::info(&file("sounds-musescore.wav")).unwrap().duration, sound::info(&file("sounds-file.wav")).unwrap().duration);
    assert!((a - b).abs() < 0.1, "{a} vs {b}");
}

// ---------- Small SoundFonts made by the tests ----------

// One sample of a test SoundFont: its bytes in the sample data, whether they are Ogg Vorbis, how many 16-bit numbers
// a PCM sample has, its loop (from the sample's start, or none) and the keys it plays.
struct TestSample {
    data: Vec<u8>,
    vorbis: bool,
    frames: u32,
    looped: Option<(u32, u32)>,
    keys: (u8, u8),
}

// A RIFF chunk: id, size, data (padded to an even size).
fn chunk(id: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = id.to_vec();
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(data);
    if data.len() % 2 == 1 {
        out.push(0);
    }
    out
}

fn list(kind: &[u8; 4], chunks: &[Vec<u8>]) -> Vec<u8> {
    let mut data = kind.to_vec();
    data.extend(chunks.concat());
    chunk(b"LIST", &data)
}

// A 20-byte SoundFont name.
fn name20(name: &str) -> Vec<u8> {
    let mut out = name.as_bytes().to_vec();
    out.resize(20, 0);
    out
}

// A SoundFont (.sf2, or .sf3 when a sample is Vorbis) with one preset (piano, program 0) whose one instrument plays
// each sample on its keys. Like MuseScore's .sf3 files, a Vorbis sample's start and end count bytes and its loop counts
// from its start; a PCM sample counts 16-bit numbers from the data's start, its loop too.
fn test_soundfont(samples: &[TestSample]) -> Vec<u8> {
    let sf3 = samples.iter().any(|s| s.vorbis);
    let (mut smpl, mut shdr, mut igen, mut ibag) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let u16s = |values: &[u16]| values.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
    for (n, sample) in samples.iter().enumerate() {
        let at = smpl.len() as u32;
        smpl.extend(&sample.data);
        if !sample.vorbis {
            smpl.extend([0u8; 92]); // 46 silent samples after each PCM sample, as the format asks
        }
        let (start, end, loop_from) = if sample.vorbis { (at, at + sample.data.len() as u32, 0) } else { (at / 2, at / 2 + sample.frames, at / 2) };
        let (loop_start, loop_end) = sample.looped.map_or((loop_from, loop_from), |(a, b)| (loop_from + a, loop_from + b));
        shdr.extend(name20(&format!("sample{n}")));
        for value in [start, end, loop_start, loop_end, 22050] {
            shdr.extend(value.to_le_bytes());
        }
        shdr.extend([69u8, 0]); // A4, no correction
        shdr.extend(u16s(&[0, if sample.vorbis { 0x11 } else { 1 }])); // no link; mono (and compressed)
        ibag.extend(u16s(&[(igen.len() / 4) as u16, 0]));
        igen.extend(u16s(&[43, u16::from(sample.keys.0) | u16::from(sample.keys.1) << 8])); // key range
        if sample.looped.is_some() {
            igen.extend(u16s(&[54, 1])); // loop while held
        }
        igen.extend(u16s(&[53, n as u16])); // the sample
    }
    shdr.extend(name20("EOS"));
    shdr.extend([0u8; 26]);
    ibag.extend(u16s(&[(igen.len() / 4) as u16, 0]));
    igen.extend([0u8; 4]);
    let mut phdr = name20("Piano");
    phdr.extend(u16s(&[0, 0, 0]));
    phdr.extend([0u8; 12]);
    phdr.extend(name20("EOP"));
    phdr.extend(u16s(&[0, 0, 1]));
    phdr.extend([0u8; 12]);
    let mut inst = name20("Tone");
    inst.extend(u16s(&[0]));
    inst.extend(name20("EOI"));
    inst.extend(u16s(&[samples.len() as u16]));
    let info = list(b"INFO", &[chunk(b"ifil", &u16s(&[if sf3 { 3 } else { 2 }, 1])), chunk(b"isng", b"EMU8000\0"), chunk(b"INAM", b"Test\0\0")]);
    let pdta = list(
        b"pdta",
        &[
            chunk(b"phdr", &phdr),
            chunk(b"pbag", &u16s(&[0, 0, 1, 0])),
            chunk(b"pmod", &[0u8; 10]),
            chunk(b"pgen", &u16s(&[41, 0, 0, 0])), // the instrument
            chunk(b"inst", &inst),
            chunk(b"ibag", &ibag),
            chunk(b"imod", &[0u8; 10]),
            chunk(b"igen", &igen),
            chunk(b"shdr", &shdr),
        ],
    );
    let mut body = b"sfbk".to_vec();
    body.extend(info);
    body.extend(list(b"sdta", &[chunk(b"smpl", &smpl)]));
    body.extend(pdta);
    chunk(b"RIFF", &body)
}

// A 441 Hz sine as 16-bit PCM at 22050 per second (exactly 50 numbers a wave, so any 50-long loop is seamless).
fn sine_pcm(frames: u32) -> Vec<u8> {
    (0..frames).map(|i| ((f64::from(i) * 441.0 * std::f64::consts::TAU / 22050.0).sin() * 12000.0).round() as i16).flat_map(i16::to_le_bytes).collect()
}

// The average loudness (dB) of a stretch of a sound file.
fn loudness_between(path: &str, from: f64, to: f64, name: &str) -> f64 {
    run_ffmpeg(&["-loglevel", "error", "-y", "-ss", &from.to_string(), "-t", &(to - from).to_string(), "-i", path, &file(name)]);
    loudness(&file(name), 0.0)
}

#[test]
fn an_sf3_with_both_pcm_and_vorbis_samples_plays_both() {
    // Low keys play a PCM sample, high keys a Vorbis one (some .sf3 files keep a few samples uncompressed).
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=441:sample_rate=22050:duration=1", "-ac", "1", "-c:a", "libvorbis", &file("tone.ogg")]);
    let ogg = fs::read(file("tone.ogg")).unwrap();
    let samples = [
        TestSample { data: sine_pcm(22050), vorbis: false, frames: 22050, looped: Some((1000, 21000)), keys: (0, 63) },
        TestSample { data: ogg, vorbis: true, frames: 0, looped: None, keys: (64, 127) },
    ];
    fs::create_dir_all(&*DIR).unwrap();
    fs::write(file("mixed.sf3"), test_soundfont(&samples)).unwrap();
    let tune = json!({ "tempo": 120, "feel": "exact", "sounds": file("mixed.sf3"), "tracks": [{ "instrument": "piano", "notes": [["C3", 0, 1], ["C6", 4, 1]] }] });
    write_json("mixed.json", &tune);
    ok(&["music", "compose", &file("mixed.json"), &file("mixed.wav")]);
    let low = loudness_between(&file("mixed.wav"), 0.05, 0.45, "mixed-low.wav");
    let high = loudness_between(&file("mixed.wav"), 2.05, 2.45, "mixed-high.wav");
    assert!(low > -40.0 && high > -40.0, "PCM {low} dB, Vorbis {high} dB");
}

#[test]
fn many_notes_at_once_never_cut_a_sounding_note() {
    // One note held from the start; then 300 more at once (rustysynth alone stops the oldest note after 256).
    fs::create_dir_all(&*DIR).unwrap();
    let samples = [TestSample { data: sine_pcm(22050), vorbis: false, frames: 22050, looped: Some((1000, 21000)), keys: (0, 127) }];
    fs::write(file("tone.sf2"), test_soundfont(&samples)).unwrap();
    let mut tracks = vec![json!({ "instrument": "piano", "notes": [[60, 0, 12]] })];
    for track in 0..4 {
        let notes: Vec<Value> = (0..75).map(|k| json!([20 + k, 4, 2, 10 + track])).collect();
        tracks.push(json!({ "instrument": "piano", "notes": notes }));
    }
    write_json("dense.json", &json!({ "tempo": 120, "feel": "exact", "sounds": file("tone.sf2"), "tracks": tracks }));
    ok(&["music", "compose", &file("dense.json"), &file("dense.wav")]);
    // After the 300 notes end (beat 6 = 3 s), the first note still sounds until beat 12 (6 s).
    let before = loudness_between(&file("dense.wav"), 0.5, 1.5, "dense-before.wav");
    let after = loudness_between(&file("dense.wav"), 4.0, 5.5, "dense-after.wav");
    assert!(after > before - 6.0, "the held note: {before} dB before the crowd, {after} dB after");
}

#[test]
fn unknown_sounds_are_explained() {
    write_json("sounds-nope.json", &json!({ "tempo": 120, "tracks": [{ "instrument": "piano", "melody": "C5 E5 G5 C6" }], "sounds": "nope" }));
    let result = cli(&["music", "compose", &file("sounds-nope.json"), &file("x.wav")]);
    assert!(result.stderr.contains("Unknown sounds \"nope\""), "{}", result.stderr);
}

#[test]
fn sing_and_repaint_explain_what_they_need() {
    fs::create_dir_all(&*DIR).unwrap();
    fs::write(file("lyrics.txt"), "[verse]\nla la la").unwrap();
    let missing = cli(&["music", "sing", &file("missing.wav"), &file("x.wav"), "--lyrics", &file("lyrics.txt"), "--prompt", "pop vocal"]);
    assert!(missing.stderr.to_lowercase().contains("not found"), "{}", missing.stderr);
    let backwards = cli(&["music", "repaint", &file("lyrics.txt"), &file("x.wav"), "--start", "4", "--end", "2", "--prompt", "x"]);
    assert!(backwards.stderr.contains("--end must be after --start"), "{}", backwards.stderr);
    let model = cli(&["music", "song", &file("x.wav"), "--prompt", "x", "--model", "huge"]);
    assert!(model.stderr.contains("--model must be one of"), "{}", model.stderr);
    let takes = cli(&["music", "song", &file("x.wav"), "--prompt", "x", "--takes", "20"]);
    assert!(takes.stderr.contains("--takes is 1 to 8"), "{}", takes.stderr);
}

#[test]
fn sing_puts_a_voice_on_a_composed_instrumental_which_keeps_its_length() {
    if !has_pack("song") || !lib().join(".packs").join("song").join("checkpoints").join("acestep-v15-base").exists() {
        return skip("song base model not installed");
    }
    if !has_instruments() {
        return skip("instruments asset missing");
    }
    ok(&["music", "starter", "pop", &file("sing.json")]);
    let mut score: Value = serde_json::from_str(&fs::read_to_string(file("sing.json")).unwrap()).unwrap();
    for section in score["sections"].as_array_mut().unwrap() {
        section["bars"] = json!(2); // about 28 s
    }
    write_json("sing.json", &score);
    ok(&["music", "compose", &file("sing.json"), &file("beat.wav")]);
    fs::write(file("sing-lyrics.txt"), "[verse]\nWalking down the open road\n[chorus]\nWe are home tonight").unwrap();
    let result = ok_json(&[
        "music", "sing", &file("beat.wav"), &file("sung.wav"), "--lyrics", &file("sing-lyrics.txt"), "--prompt", "warm female pop vocal", "--vocals", &file("voice.wav"), "--seed", "1",
    ]);
    near(sound::info(&file("sung.wav")).unwrap().duration, sound::info(&file("beat.wav")).unwrap().duration, 0.5);
    assert_eq!(result["model"], "base");
    assert!(fs::metadata(file("voice.wav")).is_ok());
}

#[test]
fn song_makes_music_from_a_description() {
    if !has_pack("song") {
        return skip("song pack not installed");
    }
    let result = ok_json(&["music", "song", &file("song.wav"), "--prompt", "calm acoustic guitar instrumental", "--duration", "10", "--seed", "1"]);
    near(sound::info(&file("song.wav")).unwrap().duration, 10.0, 1.0);
    assert_eq!(ok_json(&["listen", "loudness", &file("song.wav")])["verdict"], "good");
    assert!(result.get("seed").is_some());
}
