//! The music area: scores to MIDI and to sound, sections and their harmony, voicing, patterns, motifs, feel and
//! expression, synths, plucked guitars through amps, the mix and master, starters, check and review, other
//! SoundFonts and the song pack. Run with: cargo test --test music
//! The quality tests measure what made the old starters sound generated (one chord loop, jumping chords, melodies on
//! the beat and buried under the drums, a bass that missed the kick, an out-of-tune pluck, clipping before the
//! limiter) and fail on them: the old pop starter is kept below as a fixture.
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
    assert_eq!(names[..3], ["1-pluck.wav", "2-bass.wav", "drums.wav"]);
    assert!(names[3..].iter().all(|n| ["reverb.wav", "delay.wav"].contains(&n.as_str())), "{names:?}");
    // Distorted guitars put real energy at 1-4 kHz (soft generated rock sits near -17 dB there), and keep it in a
    // mix balanced with the drums and bass.
    let guitar = ok_json(&["listen", "bands", &file("metal-stems/1-pluck.wav")])["bands"].clone();
    assert!(guitar["2 kHz"].as_f64().unwrap() > -10.0, "{guitar}");
    let bands = ok_json(&["listen", "bands", &file("metal.wav")])["bands"].clone();
    assert!(bands["2 kHz"].as_f64().unwrap() > -15.0, "{bands}");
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

// The old pop starter (v3.0.0): one 4-chord loop through every section, root-position block chords, a 4-bar hook
// on the beat. It still plays, and check names what is wrong with it.
fn old_pop() -> Value {
    json!({
        "tempo": 104, "master": "pop",
        "sections": [
            { "name": "intro", "bars": 4, "drums": false, "energy": 2 },
            { "name": "verse", "bars": 8, "drums": "halftime", "energy": 3 },
            { "name": "chorus", "bars": 8, "drums": "rock", "energy": 4 },
            { "name": "verse2", "bars": 8, "drums": "halftime", "energy": 3 },
            { "name": "chorus2", "bars": 8, "drums": "rock", "energy": 5, "into": "build" },
            { "name": "outro", "bars": 4, "drums": false, "energy": 2 }
        ],
        "tracks": [
            { "instrument": "piano", "chords": "C G Am F", "rhythm": "block", "volume": 0.7 },
            { "instrument": "synth bass", "chords": "C G Am F", "rhythm": "bass", "sections": ["verse", "chorus", "verse2", "chorus2"] },
            { "instrument": "strings", "chords": "C G Am F", "octave": 3, "volume": 0.5, "sections": ["chorus", "chorus2", "outro"] },
            { "instrument": "lead", "melody": "E5 E5 D5 C5 D5:2 G4:2 C5 C5 B4 A4 C5:3 -", "volume": 0.6, "pan": 0.2, "sections": ["chorus", "chorus2"] }
        ],
        "drums": { "style": "rock" }
    })
}

fn problems(check: &Value) -> String {
    check["issues"].as_array().unwrap().iter().map(|i| format!("{} {}", i["severity"].as_str().unwrap(), i["problem"].as_str().unwrap())).collect::<Vec<_>>().join(" | ")
}

#[test]
fn check_names_what_made_the_old_starters_sound_generated() {
    write_json("old-pop.json", &old_pop());
    let check = ok_json(&["music", "check", &file("old-pop.json")]);
    let found = problems(&check);
    for problem in ["high every section plays the same chords", "every melody note starts on a beat", "repeats one short phrase"] {
        assert!(found.contains(problem), "{problem} missing from {found}");
    }
    assert_eq!(check["measured"]["harmonyLoopBars"], 4, "{check}");
    assert_eq!(check["measured"]["sectionHarmonies"], 1);
    // A typo is a key that does nothing: check says where, and what was meant.
    let mut typo = old_pop();
    typo["tracks"][0]["volum"] = json!(0);
    write_json("typo.json", &typo);
    let found = problems(&ok_json(&["music", "check", &file("typo.json")]));
    assert!(found.contains("tracks[0].volum is not a score key (did you mean \"volume\"?)"), "{found}");
}

#[test]
fn every_starter_is_written_like_a_song_not_a_loop() {
    let starters = ok_json(&["music", "starters"]);
    let names: Vec<String> = starters["starters"].as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap().to_string()).collect();
    assert!(names.len() >= 18, "{names:?}");
    fs::create_dir_all(&*DIR).unwrap();
    for name in &names {
        let score = file(&format!("starter-{name}.json"));
        let written = ok_json(&["music", "starter", name, &score]);
        assert!(written["notes"].as_str().unwrap().len() > 100, "{name}: the starter says what makes it work");
        ok(&["music", "compose", &score, &file(&format!("starter-{name}.mid"))]);
        // The description's length is the real length.
        let raw: Value = serde_json::from_str(&fs::read_to_string(&score).unwrap()).unwrap();
        let bars: f64 = raw["sections"].as_array().unwrap().iter().map(|s| s["bars"].as_f64().unwrap()).sum();
        let seconds = (bars * 4.0 * 60.0 / raw["tempo"].as_f64().unwrap()).round();
        assert!(written["description"].as_str().unwrap().ends_with(&format!(" {seconds} s)")), "{name}: {}", written["description"]);
        // What a producer listens for, measured on the written notes (the old starters: one loop in every section,
        // voices moving 4-6 semitones, 0 % off-beat melody notes, melodies inside the chords, bass on 25-50 % of kicks).
        let check = ok_json(&["music", "check", &score]);
        let found = problems(&check);
        assert!(!found.contains("high") && !found.contains("medium"), "{name}: {found}");
        let m = &check["measured"];
        assert!(m["sectionHarmonies"].as_f64().unwrap() >= 2.0, "{name}: one progression everywhere: {m}");
        if let Some(movement) = m["voiceMovement"].as_f64() {
            assert!(movement <= 2.0, "{name}: chords move {movement} semitones a voice");
        }
        if let Some(off) = m["melodyOffbeat"].as_f64() {
            assert!(off >= 0.15, "{name}: {off} of melody notes off the beat");
            assert!(m["masking"].as_f64().unwrap() <= 0.25, "{name}: melody inside the chords {m}");
            assert!(m["melodyVariety"].as_f64().unwrap() >= 0.3, "{name}: {m}");
        }
        if let Some(lock) = m["bassKickLock"].as_f64() {
            assert!(lock >= 0.6, "{name}: bass and kick together {lock}");
        }
    }
}

#[test]
fn starters_put_the_melody_on_top_of_the_mix() {
    if !has_instruments() {
        return skip("instruments asset missing");
    }
    fs::create_dir_all(&*DIR).unwrap();
    // The old pop, lo-fi and hip-hop hooks sat 7, 15 and 19 dB under the drums.
    for (name, genre) in [("pop", "pop"), ("lofi", "lofi"), ("hiphop", "hiphop")] {
        let score = file(&format!("mix-{name}.json"));
        ok(&["music", "starter", name, &score]);
        let stems = file(&format!("mix-{name}-stems"));
        let result = ok_json(&["music", "compose", &score, &file(&format!("mix-{name}.wav")), "--stems", &stems]);
        let balance = result["balance"].as_object().unwrap();
        let manifest: Value = serde_json::from_str(&fs::read_to_string(format!("{stems}/stems.json")).unwrap()).unwrap();
        let leads: Vec<String> = manifest["stems"].as_array().unwrap().iter().filter(|s| s["role"] == "lead").map(|s| s["file"].as_str().unwrap().trim_end_matches(".wav").to_string()).collect();
        assert!(!leads.is_empty());
        for lead in &leads {
            let level = balance[lead].as_f64().unwrap();
            assert!(level >= -3.0, "{name}: {lead} {level} dB against the drums");
            for (stem, other) in balance {
                if manifest["stems"].as_array().unwrap().iter().any(|s| s["file"] == format!("{stem}.wav") && ["chords", "pad"].contains(&s["role"].as_str().unwrap())) {
                    assert!(level - other.as_f64().unwrap() >= 3.0, "{name}: {lead} not over {stem}");
                }
            }
        }
        let review = ok_json(&["music", "review", &file(&format!("mix-{name}.wav")), "--genre", genre, "--stems", &stems]);
        let m = &review["measured"];
        assert!(m["melodyOverBand"].as_f64().unwrap() > -9.0, "{name}: {m}");
        assert!(m["tuningCents"].as_f64().unwrap().abs() < 5.0, "{name}: {m}");
        assert!(m["harmonyLoopBars"].is_null(), "{name}: {m}");
        assert!(review["score"].as_f64().unwrap() >= 8.0, "{name}: {review}");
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

// ---------- Harmony, voicing, patterns and motifs ----------

// A MIDI message: (channel, pitch or controller number, beat, velocity or value).
type Message = (u8, u8, f64, u8);

// Every note-on of a MIDI file, and every controller change.
fn midi_messages(midi: &[u8]) -> (Vec<Message>, Vec<Message>) {
    let (mut notes, mut controls) = (Vec::new(), Vec::new());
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
            let (kind, channel) = (status & 0xf0, status & 0x0f);
            let size = if kind == 0xc0 || kind == 0xd0 { 1 } else { 2 };
            let beat = ticks as f64 / 480.0;
            if kind == 0x90 && midi[i + 1] > 0 {
                notes.push((channel, midi[i], beat, midi[i + 1]));
            }
            if kind == 0xb0 {
                controls.push((channel, midi[i], beat, midi[i + 1]));
            }
            i += size;
        }
        at = end;
    }
    notes.sort_by(|a, b| a.2.total_cmp(&b.2));
    (notes, controls)
}

#[test]
fn trailing_rests_keep_their_time_and_exact_notes_repeat() {
    // An 8-beat phrase with 7 beats of rest repeats every 8 beats (it used to repeat every 4: the rests were lost).
    let rests = json!({ "tempo": 120, "feel": "exact", "sections": [{ "name": "A", "bars": 4 }], "tracks": [{ "instrument": "flute", "melody": "C5 - - - - - - -" }] });
    assert_eq!(onsets(&midi_of(rests).midi, 0, None), vec![0.0, 8.0]);
    // "repeat" repeats exact notes too (it used to play them once).
    let repeated = json!({ "tempo": 120, "feel": "exact", "tracks": [{ "instrument": "piano", "notes": [["C4", 0, 1]], "length": 4, "repeat": 4 }] });
    assert_eq!(onsets(&midi_of(repeated).midi, 0, None), vec![0.0, 4.0, 8.0, 12.0]);
    // An entrance offset happens once in each section, not as a rest inside every loop.
    let late = json!({ "tempo": 120, "feel": "exact", "sections": [{ "name": "A", "bars": 2 }], "tracks": [{ "instrument": "flute", "melody": "C5 D5", "start": 4 }] });
    assert_eq!(onsets(&midi_of(late).midi, 0, None), vec![4.0, 5.0, 6.0, 7.0]);
}

#[test]
fn sections_have_their_own_chords_voiced_smoothly_under_the_melody() {
    let song = json!({
        "tempo": 120, "feel": "exact",
        "sections": [{ "name": "verse", "bars": 4, "chords": "Am F C G" }, { "name": "chorus", "bars": 4, "chords": "F G | Em Am | Dm7 G7 | C" }],
        "tracks": [{ "instrument": "piano", "rhythm": "pad" }, { "instrument": "flute", "melody": { "chorus": "A5:4 B5:4 A5:4 G5:4" } }]
    });
    let (notes, _) = midi_messages(&midi_of(song).midi);
    let chord_at = |beat: f64| -> Vec<u8> {
        let mut c: Vec<u8> = notes.iter().filter(|n| n.0 == 0 && (n.2 - beat).abs() < 1e-6).map(|n| n.1 % 12).collect();
        c.sort();
        c.dedup();
        c
    };
    assert_eq!(chord_at(0.0), vec![0, 4, 9], "Am in the verse"); // A C E
    assert!(chord_at(16.0).iter().all(|pc| [5, 9, 0].contains(pc)), "F starts the chorus: {:?}", chord_at(16.0));
    assert!(chord_at(18.0).iter().all(|pc| [7, 11, 2].contains(pc)), "two chords in a bar: G on beat 3: {:?}", chord_at(18.0));
    // Under the melody: every chord note in the chorus is below the flute.
    assert!(notes.iter().filter(|n| n.0 == 0 && n.2 >= 16.0).all(|n| n.1 < 79), "the chords stay under the melody");
    let check = ok_json(&["music", "check", &{
        let path = file("sections-harmony.json");
        write_json("sections-harmony.json", &json!({ "tempo": 120, "sections": [{ "name": "verse", "bars": 8, "chords": "C G/B Am7 Fmaj7" }], "tracks": [{ "instrument": "piano", "rhythm": "pop-piano" }] }));
        path
    }]);
    assert!(check["measured"]["voiceMovement"].as_f64().unwrap() <= 1.5, "{check}");
}

#[test]
fn slash_chords_keep_their_bass_and_their_harmony() {
    // The old bass played Bb, G and B on beat 3 of Cm/Eb, Am/C and C/E: notes outside each chord.
    let score = json!({ "tempo": 120, "feel": "exact", "chords": "Cm/Eb Am/C C/E", "bars": 3, "tracks": [{ "instrument": "bass", "rhythm": "ballad-bass" }] });
    let (notes, _) = midi_messages(&midi_of(score).midi);
    let at = |beat: f64| notes.iter().find(|n| (n.2 - beat).abs() < 1e-6).map(|n| n.1 % 12).unwrap();
    assert_eq!([at(0.0), at(4.0), at(8.0)], [3, 0, 4], "the slash note in the bass: Eb, C, E");
    assert_eq!([at(2.0), at(6.0), at(10.0)], [7, 4, 7], "beat 3 is the chord's own fifth: G, E, G");
}

#[test]
fn the_chord_vocabulary_covers_jazz_soul_and_pop() {
    let names = "Bm7b5 Cdim7 G7sus4 G13 Cmaj Cmin7 C7b9 CM7 Am11 C6/9 Bbmaj7#11 E7#9 Dm9 Fm6 Abmaj9 Cm(maj7) Bø Co7 C7alt Gadd9";
    let score = json!({ "tempo": 120, "chords": names, "tracks": [{ "instrument": "piano", "rhythm": "pad" }] });
    let (notes, _) = midi_messages(&midi_of(score).midi);
    let at = |bar: f64| -> Vec<u8> {
        let mut c: Vec<u8> = notes.iter().filter(|n| (n.2 - bar * 4.0).abs() < 1e-6).map(|n| n.1 % 12).collect();
        c.sort();
        c.dedup();
        c
    };
    assert!(at(0.0).iter().all(|pc| [11, 2, 5, 9].contains(pc)), "Bm7b5: {:?}", at(0.0));
    assert!(at(1.0).iter().all(|pc| [0, 3, 6, 9].contains(pc)), "Cdim7: {:?}", at(1.0));
    assert!(at(9.0).iter().all(|pc| [0, 4, 7, 9, 2].contains(pc)), "C6/9 is a chord, not a slash: {:?}", at(9.0));
    let bad = cli(&["music", "compose", &{
        write_json("bad-chord2.json", &json!({ "tracks": [{ "chords": "C Hm" }] }));
        file("bad-chord2.json")
    }, &file("x.mid")]);
    assert!(bad.stderr.contains("not a chord"));
}

#[test]
fn motifs_develop_by_scale_steps_slices_and_stretching() {
    let score = json!({
        "tempo": 120, "feel": "exact", "key": "C major",
        "motifs": { "m": "C5 D5 E5:2" },
        "tracks": [{ "instrument": "flute", "melody": "$m $m+1 $m^12 $m[:2] $m*0.5 $m! $m<" }]
    });
    let (notes, _) = midi_messages(&midi_of(score).midi);
    let pitches: Vec<u8> = notes.iter().map(|n| n.1).collect();
    assert_eq!(pitches, vec![72, 74, 76, 74, 76, 77, 84, 86, 88, 72, 74, 72, 74, 76, 72, 71, 69, 76, 74, 72]);
    let beats: Vec<f64> = notes.iter().map(|n| n.2).collect();
    assert_eq!(&beats[..12], &[0.0, 1.0, 2.0, 4.0, 5.0, 6.0, 8.0, 9.0, 10.0, 12.0, 13.0, 14.0]);
    assert_eq!(&beats[12..15], &[14.5, 15.0, 16.0], "*0.5 plays twice as fast");
    let explain = cli(&["music", "check", &{
        write_json("motif-nokey.json", &json!({ "motifs": { "m": "C5 D5" }, "tracks": [{ "melody": "$m+1" }] }));
        file("motif-nokey.json")
    }]);
    assert!(explain.stderr.contains("needs the score's \"key\""), "{}", explain.stderr);
}

#[test]
fn bass_locks_to_the_kick_and_walks_into_chord_changes() {
    let score = json!({
        "tempo": 100, "feel": "exact", "key": "A minor",
        "sections": [{ "name": "A", "bars": 4, "chords": "Am | F | C | G", "energy": 3 }],
        "tracks": [{ "instrument": "bass", "rhythm": "lock" }],
        "drums": { "pattern": { "kick": "x......x..x.....", "snare": "....x.......x..." }, "fills": false }
    });
    let (notes, _) = midi_messages(&midi_of(score).midi);
    let kicks: Vec<f64> = notes.iter().filter(|n| n.0 == 9 && n.1 == 36).map(|n| n.2).collect();
    let bass: Vec<&Message> = notes.iter().filter(|n| n.0 == 0).collect();
    assert!(kicks.iter().all(|k| bass.iter().any(|b| (b.2 - k).abs() < 1e-6)), "a bass note on every kick");
    // The walk-up: a note on the last 8th before some chord changes, a step from the next root.
    let walks: Vec<&&Message> = bass.iter().filter(|b| (b.2 % 4.0 - 3.5).abs() < 1e-6).collect();
    assert!(!walks.is_empty(), "no walk into a chord change: {bass:?}");
}

#[test]
fn energy_changes_the_groove_without_losing_the_hat_accents() {
    // The old humanizer only accented hats played at exactly velocity 100, so energy 4 flattened the hats.
    let groove = |energy: f64| {
        json!({ "tempo": 120, "feel": "exact", "sections": [{ "name": "A", "bars": 1, "energy": energy }], "drums": { "pattern": { "hat": "xxxxxxxxxxxxxxxx" }, "fills": false } })
    };
    for energy in [3.0, 4.0, 5.0] {
        let (notes, _) = midi_messages(&midi_of(groove(energy)).midi);
        let hats: Vec<f64> = notes.iter().filter(|n| n.1 == 42).map(|n| f64::from(n.3)).collect();
        assert!(hats[0] > hats[2] && hats[2] > hats[1], "energy {energy}: on the beat > the 8th > the 16th: {hats:?}");
    }
}

#[test]
fn the_midi_carries_swells_vibrato_and_the_sustain_pedal() {
    let score = json!({
        "tempo": 90, "chords": "C G Am F", "bars": 4,
        "tracks": [
            { "instrument": "piano", "rhythm": "pop-piano" },
            { "instrument": "strings", "role": "pad" },
            { "instrument": "violin", "melody": "E5:4 D5:4 C5:4 A4:4" }
        ]
    });
    let (_, controls) = midi_messages(&midi_of(score).midi);
    let has = |channel: u8, number: u8| controls.iter().filter(|c| c.0 == channel && c.1 == number).count();
    assert!(has(0, 64) >= 8, "the piano is pedalled at each chord");
    assert!(has(1, 11) >= 4, "the strings swell");
    assert!(has(2, 1) >= 4 && has(2, 11) >= 4, "the violin has vibrato and swells");
}

// ---------- Sound: tuning, doubles, synths, filters, seeds, clipping ----------

// The pitch of a stretch of sound, by autocorrelation (Hz).
fn pitch(samples: &[f32]) -> f64 {
    let rate = 48000.0;
    let (low, high) = ((rate / 1500.0) as usize, (rate / 60.0) as usize);
    let n = samples.len() - high;
    let corr = |lag: usize| -> f64 {
        let (mut s, mut a, mut b) = (0.0, 0.0, 0.0);
        for i in 0..n {
            let (x, y) = (f64::from(samples[i]), f64::from(samples[i + lag]));
            s += x * y;
            a += x * x;
            b += y * y;
        }
        s / (a * b).sqrt().max(1e-12)
    };
    let values: Vec<f64> = (low..=high).map(corr).collect();
    let best = values.iter().cloned().fold(f64::MIN, f64::max);
    let k = (1..values.len() - 1).find(|&k| values[k] > 0.9 * best && values[k] >= values[k - 1] && values[k] >= values[k + 1]).unwrap();
    let (a, b, c) = (values[k - 1], values[k], values[k + 1]);
    rate / ((low + k) as f64 + 0.5 * (a - c) / (a - 2.0 * b + c))
}

#[test]
fn the_plucked_string_is_in_tune() {
    if !has_instruments() {
        return skip("instruments asset missing");
    }
    // The old string was sharp by up to +44 cents (+9.5 at A4, +20.6 at G5): its loop was half a sample short.
    let pitches = ["A2", "E3", "A3", "D4", "A4", "B4", "E5", "G5", "C6"];
    let notes: Vec<Value> = pitches.iter().enumerate().map(|(k, p)| json!([p, k as f64 * 2.0, 1.5, 100])).collect();
    write_json("tuning.json", &json!({ "tempo": 120, "feel": "exact", "master": false, "space": false, "tracks": [{ "instrument": "pluck", "notes": notes }] }));
    ok(&["music", "compose", &file("tuning.json"), &file("tuning.wav"), "--stems", &file("tuning-stems")]);
    let stem = sound::decode(&file("tuning-stems/1-pluck.wav"), 0.0, None).unwrap().remove(0);
    for (k, name) in pitches.iter().enumerate() {
        let midi = music::pitch_number(&music::NameOrNumber::Name(name.to_string())).unwrap();
        let from = ((k as f64 * 1.0 + 0.15) * 48000.0) as usize;
        let measured = pitch(&stem[from..from + 9600]);
        let cents = 1200.0 * (measured / (440.0 * 2f64.powf((midi - 69.0) / 12.0))).log2();
        assert!(cents.abs() < 3.0, "{name}: {cents:.1} cents");
    }
}

#[test]
fn a_double_is_two_performances_not_a_delayed_copy() {
    if !has_instruments() {
        return skip("instruments asset missing");
    }
    // The old double copied the part 18 ms later on the right: a comb filter when summed to mono.
    write_json("double.json", &json!({ "tempo": 96, "chords": "G D Em C", "bars": 4, "master": false, "space": false, "tracks": [{ "instrument": "acoustic guitar", "rhythm": "folk-strum", "double": true }] }));
    ok(&["music", "compose", &file("double.json"), &file("double.wav"), "--stems", &file("double-stems")]);
    let stem = sound::decode(&file("double-stems/1-acoustic-guitar.wav"), 0.0, None).unwrap();
    let (l, r) = (&stem[0][48000..240000], &stem[1][48000..240000]);
    let mut most = 0f64;
    for lag in (0..1500).step_by(3) {
        let (mut s, mut a, mut b) = (0.0, 0.0, 0.0);
        for i in (0..l.len() - lag).step_by(4) {
            s += f64::from(l[i]) * f64::from(r[i + lag]);
            a += f64::from(l[i]).powi(2);
            b += f64::from(r[i + lag]).powi(2);
        }
        most = most.max(s / (a * b).sqrt());
    }
    assert!(most < 0.9, "the right side is the left side delayed (correlation {most:.3})");
}

#[test]
fn the_same_seed_sounds_the_same_plucks_risers_and_reverb_too() {
    if !has_instruments() {
        return skip("instruments asset missing");
    }
    let score = json!({
        "tempo": 120, "seed": 9, "chords": "E5 G5", "master": false,
        "sections": [{ "name": "A", "bars": 2 }, { "name": "B", "bars": 2, "into": "riser" }],
        "tracks": [{ "instrument": "pluck", "rhythm": "chug", "octave": 3, "fx": { "amp": "crunch", "reverb": "room" } }]
    });
    write_json("seed.json", &score);
    ok(&["music", "compose", &file("seed.json"), &file("seed-a.wav")]);
    ok(&["music", "compose", &file("seed.json"), &file("seed-b.wav")]);
    assert_eq!(fs::read(file("seed-a.wav")).unwrap(), fs::read(file("seed-b.wav")).unwrap());
}

#[test]
fn a_dense_score_never_clips_before_the_limiter() {
    if !has_instruments() {
        return skip("instruments asset missing");
    }
    // 15 pianos hammering chords: the old master wrote its first stage as 16-bit, flattening ~10 % of the samples.
    let chord: Vec<Value> = (0..8).flat_map(|b| [36, 43, 48, 52, 55, 60, 64, 67].map(|n| json!([n, b * 2, 1.9, 127]))).collect();
    let tracks: Vec<Value> = (0..15).map(|_| json!({ "instrument": "piano", "volume": 1, "notes": chord })).collect();
    write_json("dense-mix.json", &json!({ "tempo": 120, "feel": "exact", "master": { "preset": "balanced", "ratio": 1, "low": 0, "high": 0 }, "tracks": tracks }));
    ok(&["music", "compose", &file("dense-mix.json"), &file("dense-mix.wav")]);
    let mix = sound::decode(&file("dense-mix.wav"), 0.0, None).unwrap().remove(0);
    let peak = mix.iter().fold(0f32, |m, v| m.max(v.abs()));
    let flat = (2..mix.len()).filter(|&i| mix[i].abs() > 0.3 * peak && mix[i] == mix[i - 1] && mix[i] == mix[i - 2]).count();
    assert!(flat < mix.len() / 1000, "{flat} flat-topped samples of {}", mix.len());
}

#[test]
fn synths_kits_and_filter_sweeps_make_modern_sounds() {
    if !has_instruments() {
        return skip("instruments asset missing");
    }
    let score = json!({
        "tempo": 128, "master": "edm",
        "sections": [{ "name": "intro", "bars": 4, "chords": "Am F C G", "energy": 2 }, { "name": "drop", "bars": 4, "chords": "F G Em Am", "energy": 5 }],
        "tracks": [
            { "instrument": "synth:supersaw", "role": "chords", "rhythm": "stabs", "filter": { "intro": [300, 1000], "drop": 15000 } },
            { "instrument": "synth:808", "rhythm": "808", "sections": ["drop"] }
        ],
        "drums": { "style": "trap" }
    });
    write_json("synths.json", &score);
    ok(&["music", "compose", &file("synths.json"), &file("synths.wav"), "--stems", &file("synths-stems")]);
    let saws = sound::decode(&file("synths-stems/1-synth-supersaw.wav"), 0.0, None).unwrap();
    // Seven detuned voices spread left and right.
    let (mut lr, mut ll, mut rr) = (0.0, 0.0, 0.0);
    for i in (0..saws[0].len()).step_by(7) {
        lr += f64::from(saws[0][i]) * f64::from(saws[1][i]);
        ll += f64::from(saws[0][i]).powi(2);
        rr += f64::from(saws[1][i]).powi(2);
    }
    assert!(lr / (ll * rr).sqrt() < 0.95, "the supersaw is wide");
    // The filtered intro opens into the drop: far more top end in the drop.
    run_ffmpeg(&["-loglevel", "error", "-y", "-i", &file("synths-stems/1-synth-supersaw.wav"), "-af", "highpass=f=3000,highpass=f=3000", &file("saws-high.wav")]);
    let intro = loudness_between(&file("saws-high.wav"), 0.2, 7.0, "saws-intro.wav");
    let drop = loudness_between(&file("saws-high.wav"), 7.8, 14.5, "saws-drop.wav");
    assert!(drop - intro > 12.0, "intro {intro} dB, drop {drop} dB above 3 kHz");
    // The 808 is a deep, pitched sub.
    let bands = ok_json(&["listen", "bands", &file("synths-stems/2-synth-808.wav")])["bands"].clone();
    assert!(bands["63 Hz"].as_f64().unwrap() > bands["1 kHz"].as_f64().unwrap() + 15.0, "{bands}");
}

#[test]
fn review_hears_one_chord_loop_but_not_a_song_with_sections() {
    if !has_instruments() {
        return skip("instruments asset missing");
    }
    let parts = json!([{ "instrument": "piano", "rhythm": "pop-piano" }, { "instrument": "finger bass", "rhythm": "lock" }]);
    let loop_ = json!({ "tempo": 120, "chords": "C G Am F", "bars": 32, "tracks": parts, "drums": { "style": "pop" } });
    let song = json!({
        "tempo": 120, "tracks": parts, "drums": { "style": "pop" },
        "sections": [
            { "name": "verse", "bars": 8, "chords": "Am7 | Fmaj7 | C | G/B" },
            { "name": "chorus", "bars": 8, "chords": "F | G | Em7 | Am7 | Dm7 | G | Cmaj7 | E7" },
            { "name": "bridge", "bars": 8, "chords": "Bbmaj7 | C | Dm7 | Dm7/C | Bbmaj7 | Gm7 | Asus4 | A7" },
            { "name": "chorus2", "bars": 8, "chords": "F | G | Em7 | Am7 | Dm7 | G | Cmaj7 | Cmaj7" }
        ]
    });
    write_json("one-loop.json", &loop_);
    write_json("with-sections.json", &song);
    ok(&["music", "compose", &file("one-loop.json"), &file("one-loop.wav")]);
    ok(&["music", "compose", &file("with-sections.json"), &file("with-sections.wav")]);
    let looped = ok_json(&["music", "review", &file("one-loop.wav")]);
    assert!(problems_of_review(&looped).contains("one 4-bar loop"), "{looped}");
    let written = ok_json(&["music", "review", &file("with-sections.wav")]);
    assert!(!problems_of_review(&written).contains("loop"), "{written}");
}

fn problems_of_review(review: &Value) -> String {
    review["issues"].as_array().unwrap().iter().map(|i| i["problem"].as_str().unwrap().to_string()).collect::<Vec<_>>().join(" | ")
}

#[test]
fn song_options_are_checked_before_the_pack_runs() {
    let key = cli(&["music", "song", &file("x.wav"), "--prompt", "lofi", "--key", "H minor"]);
    assert!(key.stderr.contains("is not a key"), "{}", key.stderr);
    let time = cli(&["music", "song", &file("x.wav"), "--prompt", "lofi", "--time", "5"]);
    assert!(time.stderr.contains("--time is the beats per bar"), "{}", time.stderr);
    fs::create_dir_all(&*DIR).unwrap();
    let strength = cli(&["music", "produce", &file("missing.wav"), &file("x.wav"), "--prompt", "lofi"]);
    assert!(strength.stderr.to_lowercase().contains("not found"), "{}", strength.stderr);
}
