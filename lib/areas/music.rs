//! Music: composes a score (JSON) into a produced song. The score's harmony (per section), melodies (with motifs),
//! comping, bass and drum patterns are arranged by roles (lead, counter, chords, pad, bass, perc, fx), voiced with
//! voice-leading, performed (groove, expression, pedal, vibrato), then rendered: General MIDI parts with rustysynth
//! (GeneralUser GS or MuseScore General), built-in synths (808, supersaw, sub, pads …) and the Karplus-Strong "pluck"
//! as stems, balanced by role, sent to a shared reverb and delay, and mastered. `check` lints a score's writing and
//! `review` listens to a mix. Also songs with the song pack (ACE-Step 1.5): song, sing, repaint, produce.
//! Movies use it for "music".
//! CLI:     joedit music <command> ...
//! Library: joedit::areas::music::compose(...)

use crate::areas::{listen, sound};
use crate::core::shared::*;
use regex::Regex;
use std::collections::HashMap;
use std::io::Cursor;
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};
use web_audio_api::context::{BaseAudioContext, OfflineAudioContext};
use web_audio_api::node::{AudioNode, AudioScheduledSourceNode, BiquadFilterNode, BiquadFilterOptions, BiquadFilterType, OverSampleType};

/// A note name ("C4") or a number (MIDI note, or an instrument's program number).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum NameOrNumber {
    Number(f64),
    Name(String),
}

/// An exact note: [pitch, beat, length in beats] or [pitch, beat, length, velocity 1-127].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Note {
    WithVelocity(NameOrNumber, f64, f64, f64),
    Plain(NameOrNumber, f64, f64),
}

impl Note {
    pub fn pitch(&self) -> &NameOrNumber {
        match self {
            Note::WithVelocity(p, ..) | Note::Plain(p, ..) => p,
        }
    }
    pub fn beat(&self) -> f64 {
        match self {
            Note::WithVelocity(_, b, ..) | Note::Plain(_, b, _) => *b,
        }
    }
    pub fn length(&self) -> f64 {
        match self {
            Note::WithVelocity(_, _, l, _) | Note::Plain(_, _, l) => *l,
        }
    }
    pub fn velocity(&self) -> Option<f64> {
        match self {
            Note::WithVelocity(_, _, _, v) => Some(*v),
            Note::Plain(..) => None,
        }
    }
}

/// How the playing sits against the grid: "exact" (the grid), "tight", "natural" (default), "loose" (relaxed, a
/// little behind), "laidback" (hip-hop, lo-fi, neo-soul: snare and keys clearly behind) or "pushed" (rock, punk:
/// hats a hair ahead).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Feel {
    Exact,
    Tight,
    Natural,
    Loose,
    Laidback,
    Pushed,
}

/// Effects for one part. amp: a guitar amp and speaker cabinet (clean, crunch, metal). drive: 0..1 more distortion.
/// eq: decibels (-12..12) for low (200 Hz), mid (1 kHz) and high (4 kHz). reverb: a room; mix: how much of it (default 0.2).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PartFx {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amp: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drive: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eq: Option<PartEq>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverb: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mix: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PartEq {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub low: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mid: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub high: Option<f64>,
}

/// A part's fx: an amp name ("metal" = {"amp": "metal"}) or the full settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PartFxSetting {
    Amp(String),
    Settings(PartFx),
}

/// One value for the whole song, or one per section: {"verse": ..., "chorus": ..., "default": ...}.
/// A section missing from the map uses "default"; with no "default" the part rests there.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PerSection<T> {
    All(T),
    By(IndexMap<String, T>),
}

impl<T> PerSection<T> {
    /// The value for a section (None: a song without sections).
    pub fn get(&self, section: Option<&str>) -> Option<&T> {
        match self {
            PerSection::All(value) => Some(value),
            PerSection::By(map) => match section {
                Some(name) => map.get(name).or_else(|| map.get("default")),
                None => map.get("default").or_else(|| map.values().next()),
            },
        }
    }
    fn values(&self) -> Vec<&T> {
        match self {
            PerSection::All(value) => vec![value],
            PerSection::By(map) => map.values().collect(),
        }
    }
}

/// A synth filter's cutoff in Hz: one number, or [from, to] to sweep across the section.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Cutoff {
    Fixed(f64),
    Sweep(Vec<f64>),
}

/// One instrument's part of a score.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Part {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>, // a stable name (stem file, and its own performance that stays when parts are added)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instrument: Option<NameOrNumber>, // a General MIDI name, a number 0-127, "pluck" or "synth:<kind>"
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>, // lead, counter, chords, pad, bass, perc, fx (default: from what it plays)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<Vec<Note>>, // exact notes: ["C4", beat, lengthInBeats, velocity 1-127]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub melody: Option<PerSection<String>>, // "E5:0.5 G5 >A5:1.5 -" (or one per section, or $motif)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chords: Option<PerSection<String>>, // the part's own chords (default: the song's harmony, per section)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rhythm: Option<PerSection<String>>, // a pattern name (pop-piano, lock, folk-strum …) or a 16th-note pattern
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voicing: Option<String>, // close, open, spread, rootless, shell, guitar, power, root
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub octave: Option<f64>, // register: 4 = around middle C (bass parts: 2)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub beats_per_chord: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<f64>, // beat where this part starts (with sections: an entrance offset in each section)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pickup: Option<f64>, // beats the part starts before each section (a melody's pickup notes)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<f64>, // the loop length in beats of "notes" (default: whole bars)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat: Option<f64>, // play the notes/chords/melody this many times
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<f64>, // 0..1 around the role's level (0.8 = as balanced; 0.4 = 6 dB under; 0 = muted)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pan: Option<f64>, // -1 (left) .. 1 (right)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub send: Option<f64>, // 0..1 to the song's reverb (default by role)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delay: Option<f64>, // 0..1 to the song's tempo delay (default by role)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<PerSection<Cutoff>>, // a lowpass in Hz (or [from, to] to sweep), per section if you like
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fx: Option<PartFxSetting>, // an amp, distortion, EQ and reverb for this part only
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub double: Option<bool>, // played twice, left and right (two real performances)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feel: Option<Feel>, // this part's own feel (default: the score's)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sections: Option<Vec<String>>, // with score "sections": the sections this part plays in (default all)
}

/// A section's drums: a style name, a pattern, or false for none.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SectionDrums {
    Off(bool),
    Style(String),
    Pattern(IndexMap<String, String>),
}

/// One section of a song. Parts and drums fill it; the change into it gets a fill, build, riser or stop.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Section {
    #[serde(default)]
    pub name: String, // intro, verse, chorus, bridge, drop, outro... (parts pick sections by name)
    #[serde(default)]
    pub bars: f64, // (missing: 0, which arrangement() explains)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chords: Option<String>, // this section's harmony: "Am F C G" or with bar lines "C G/B | Am7 | F . G ."
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub beats_per_chord: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>, // a key change for this section (motif steps follow it)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drums: Option<SectionDrums>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub energy: Option<f64>, // 1 (quiet) to 5 (full out), default 3: pattern density, velocity, drum phrasing
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub into: Option<String>, // "fill" | "build" | "riser" | "stop" | "none"
}

/// The drums of a score.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Drums {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<String>, // see DRUM_STYLES
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<IndexMap<String, String>>, // {"kick": "x...x...x...x...", "snare": "....x.......x..."}: each character is a 16th note
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kit: Option<String>, // standard, room, power, electronic, 808, dance, jazz, brush, orchestral
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fills: Option<bool>, // phrase fills and lifts every 4 and 8 bars (default true)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bars: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<f64>, // beat where the drums start
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crash: Option<bool>, // a crash cymbal on the first beat (default true)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<f64>,
}

/// The master stage: the music ducks under each kick ("duck" dB), a gentle compressor glues the mix, shelves set
/// the tone (dB at 100 Hz and 8 kHz), then a limiter brings it up to "lufs" loudness with peaks under -1 dB.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Master {
    pub duck: f64,
    pub ratio: f64,
    pub threshold: f64,
    pub low: f64,
    pub high: f64,
    pub lufs: f64,
}

/// A master preset with tweaks (every field optional).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MasterTweaks {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duck: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ratio: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threshold: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub low: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub high: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lufs: Option<f64>,
}

/// The finishing stage of a score: a preset (default "balanced"), tweaks, or false (just loudness).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MasterSetting {
    Off(bool),
    Preset(String),
    Tweaks(MasterTweaks),
}

/// The song's shared space: a room name, or false for none (dry).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SpaceSetting {
    Off(bool),
    Room(String),
}

/// A score.json.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Score {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tempo: Option<f64>, // beats per minute (default 120)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub beats_per_bar: Option<f64>, // default 4
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bars: Option<f64>, // total length; default: as long as the longest part
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>, // "A minor", "F", "D dorian": motif steps ($hook+2) and check use it
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chords: Option<String>, // the song's harmony (sections without their own "chords" use it)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub beats_per_chord: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub motifs: Option<IndexMap<String, String>>, // named melody ideas, used in melodies as $name
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracks: Option<Vec<Part>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drums: Option<Drums>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sections: Option<Vec<Section>>, // the song's form (then "bars" is their total)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sounds: Option<String>, // "generaluser" (default), "musescore", or a .sf2/.sf3 file
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<SpaceSetting>, // the shared reverb: plate (default), room, studio, hall, cathedral, or false
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub master: Option<MasterSetting>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feel: Option<Feel>, // how the playing sits (default "natural")
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swing: Option<f64>, // 0.5 = straight; 0.54-0.58 subtle, 0.6-0.62 groove, 0.66 = triplet shuffle
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swing_note: Option<u32>, // 8 (default) or 16
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tail: Option<f64>, // seconds after the music for the last notes and the reverb to ring (default 1.5)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<f64>, // the same seed plays (and sounds) the same again (default 1)
}

// The keys a score, part, section and drums can have (check explains any other key: usually a typo).
const SCORE_KEYS: &[&str] = &[
    "tempo", "beatsPerBar", "bars", "key", "chords", "beatsPerChord", "motifs", "tracks", "drums", "sections", "sounds", "space", "master", "feel", "swing",
    "swingNote", "tail", "seed",
];
const PART_KEYS: &[&str] = &[
    "id", "instrument", "role", "notes", "melody", "chords", "rhythm", "voicing", "octave", "beatsPerChord", "start", "pickup", "length", "repeat",
    "volume", "pan", "send", "delay", "filter", "fx", "double", "feel", "sections",
];
const SECTION_KEYS: &[&str] = &["name", "bars", "chords", "beatsPerChord", "key", "drums", "energy", "into"];
const DRUM_KEYS: &[&str] = &["style", "pattern", "kit", "fills", "bars", "start", "crash", "volume"];

/// The master presets.
pub const MASTERS: &[(&str, Master)] = &[
    ("balanced", Master { duck: 1.5, ratio: 1.8, threshold: -20.0, low: 0.0, high: 0.5, lufs: -14.0 }),
    ("pop", Master { duck: 2.0, ratio: 2.0, threshold: -18.0, low: 1.0, high: 1.5, lufs: -14.0 }),
    ("edm", Master { duck: 6.0, ratio: 2.5, threshold: -18.0, low: 1.5, high: 1.0, lufs: -14.0 }),
    ("hiphop", Master { duck: 3.0, ratio: 2.0, threshold: -18.0, low: 2.0, high: 0.5, lufs: -14.0 }),
    ("rock", Master { duck: 0.0, ratio: 3.0, threshold: -16.0, low: 0.5, high: 1.0, lufs: -14.0 }),
    ("lofi", Master { duck: 4.0, ratio: 3.0, threshold: -20.0, low: 1.0, high: -3.0, lufs: -14.0 }),
    ("acoustic", Master { duck: 0.0, ratio: 1.5, threshold: -22.0, low: 0.0, high: 1.0, lufs: -16.0 }),
    ("jazz", Master { duck: 0.0, ratio: 1.5, threshold: -22.0, low: 0.5, high: 0.5, lufs: -16.0 }),
    ("cinematic", Master { duck: 0.0, ratio: 1.5, threshold: -24.0, low: 1.0, high: 0.5, lufs: -16.0 }),
    ("ambient", Master { duck: 0.0, ratio: 1.3, threshold: -24.0, low: 0.0, high: 0.0, lufs: -16.0 }),
];

/// The 128 General MIDI instruments, in program-number order.
pub const INSTRUMENTS: [&str; 128] = [
    "acoustic grand piano", "bright acoustic piano", "electric grand piano", "honky-tonk piano", "electric piano 1", "electric piano 2", "harpsichord", "clavinet",
    "celesta", "glockenspiel", "music box", "vibraphone", "marimba", "xylophone", "tubular bells", "dulcimer",
    "drawbar organ", "percussive organ", "rock organ", "church organ", "reed organ", "accordion", "harmonica", "tango accordion",
    "nylon guitar", "steel guitar", "jazz guitar", "clean guitar", "muted guitar", "overdriven guitar", "distortion guitar", "guitar harmonics",
    "acoustic bass", "finger bass", "pick bass", "fretless bass", "slap bass 1", "slap bass 2", "synth bass 1", "synth bass 2",
    "violin", "viola", "cello", "contrabass", "tremolo strings", "pizzicato strings", "orchestral harp", "timpani",
    "string ensemble 1", "string ensemble 2", "synth strings 1", "synth strings 2", "choir aahs", "voice oohs", "synth voice", "orchestra hit",
    "trumpet", "trombone", "tuba", "muted trumpet", "french horn", "brass section", "synth brass 1", "synth brass 2",
    "soprano sax", "alto sax", "tenor sax", "baritone sax", "oboe", "english horn", "bassoon", "clarinet",
    "piccolo", "flute", "recorder", "pan flute", "blown bottle", "shakuhachi", "whistle", "ocarina",
    "square lead", "saw lead", "calliope lead", "chiff lead", "charang lead", "voice lead", "fifths lead", "bass and lead",
    "new age pad", "warm pad", "polysynth pad", "choir pad", "bowed pad", "metallic pad", "halo pad", "sweep pad",
    "rain fx", "soundtrack fx", "crystal fx", "atmosphere fx", "brightness fx", "goblins fx", "echoes fx", "sci-fi fx",
    "sitar", "banjo", "shamisen", "koto", "kalimba", "bagpipe", "fiddle", "shanai",
    "tinkle bell", "agogo", "steel drums", "woodblock", "taiko drum", "melodic tom", "synth drum", "reverse cymbal",
    "guitar fret noise", "breath noise", "seashore", "bird tweet", "telephone ring", "helicopter", "applause", "gunshot",
];

/// Short names that are easy to remember (name → General MIDI program).
pub const INSTRUMENT_ALIASES: &[(&str, u8)] = &[
    ("piano", 0), ("electric piano", 4), ("rhodes", 4), ("wurlitzer", 5), ("organ", 16), ("guitar", 25), ("acoustic guitar", 25),
    ("electric guitar", 27), ("bass", 33), ("upright bass", 32), ("synth bass", 38), ("strings", 48), ("violin", 40), ("viola", 41),
    ("cello", 42), ("harp", 46), ("choir", 52), ("trumpet", 56), ("brass", 61), ("horn", 60), ("sax", 65), ("flute", 73),
    ("lead", 81), ("synth lead", 81), ("pad", 89), ("synth pad", 89), ("bells", 11), ("vibes", 11), ("music box", 10),
    ("marimba", 12), ("celeste", 8), ("glock", 9),
];

/// The built-in synths ("instrument": "synth:supersaw"): what each is for.
pub const SYNTHS: &[(&str, &str)] = &[
    ("supersaw", "seven detuned saws through a lowpass: EDM and pop chords and leads"),
    ("saw", "one bright saw with a filter envelope: leads and basses"),
    ("square", "a hollow square wave: chiptune and synthwave leads"),
    ("sub", "a clean sine sub bass (with a touch of harmonics so phones hear it)"),
    ("808", "a pitched 808 kick-bass: punch, long sustain, glide between overlapping notes, saturation"),
    ("reese", "two detuned saws and a sub: drum & bass and dark basses"),
    ("pad", "a slow, warm detuned pad with a soft filter"),
    ("pluck", "a short, bright synth pluck (house, future bass, arps)"),
    ("keys", "an FM electric piano (the 80s/modern pop keys)"),
    ("bell", "an FM bell"),
    ("lead", "a gliding mono lead with delayed vibrato"),
];

/// Drum sounds (General MIDI channel 10 note numbers).
pub const DRUM_SOUNDS: &[(&str, u8)] = &[
    ("kick", 36), ("kick2", 35), ("snare", 38), ("snare2", 40), ("rim", 37), ("clap", 39), ("hat", 42), ("pedalhat", 44),
    ("openhat", 46), ("crash", 49), ("ride", 51), ("ridebell", 53), ("splash", 55), ("china", 52), ("hightom", 50), ("midtom", 47),
    ("lowtom", 45), ("floortom", 41), ("tambourine", 54), ("cowbell", 56), ("shaker", 70), ("conga", 63), ("lowconga", 64), ("bongo", 60),
    ("clave", 75), ("woodblock", 76), ("triangle", 81),
];

/// Drum kits (the SoundFont's kit programs).
pub const KITS: &[(&str, u8)] = &[
    ("standard", 0), ("room", 8), ("power", 16), ("electronic", 24), ("808", 25), ("dance", 26), ("jazz", 32), ("brush", 40), ("orchestral", 48),
];

/// A drum style: its name, its default kit, and each drum's pattern.
pub type DrumStyle = (&'static str, &'static str, &'static [(&'static str, &'static str)]);

/// Ready-made drum grooves (16 steps per bar of 4 beats; longer patterns span 2 bars). x = hit, X = accent, o = soft,
/// 1-9 = a velocity, r = a 32nd-note double, t = a triplet roll, . = rest. Each style also names its default kit.
pub const DRUM_STYLES: &[DrumStyle] = &[
    ("rock", "standard", &[("kick", "x.......x.x....."), ("snare", "....X.......X..."), ("hat", "x.x.x.x.x.x.x.x.")]),
    ("pop", "standard", &[("kick", "x.....x...x.....x.......x.x....."), ("snare", "....X.......X.......X.......X..."), ("hat", "x.x.x.x.x.x.x.x.")]),
    ("halftime", "standard", &[("kick", "x.........x....."), ("snare", "........X......."), ("hat", "x.x.x.x.x.x.x.x.")]),
    ("four-on-floor", "dance", &[("kick", "x...x...x...x..."), ("clap", "....x.......x..."), ("hat", "x...x...x...x..."), ("openhat", "..x...x...x...x.")]),
    ("house", "dance", &[("kick", "x...x...x...x..."), ("clap", "....x.......x..."), ("hat", ".xx..xx..xx..xx."), ("openhat", "..x...x...x...x.")]),
    ("techno", "electronic", &[("kick", "x...x...x...x..."), ("clap", "....x.......x..."), ("hat", "..x...x...x...x."), ("rim", "...x.....x...x..")]),
    ("disco", "standard", &[("kick", "x...x...x...x..."), ("snare", "....X.......X..."), ("hat", "x.x.x.x.x.x.x.x."), ("openhat", "..x...x...x...x.")]),
    ("hiphop", "standard", &[("kick", "x......x..x.....x.........x....."), ("snare", "....X.......X..."), ("hat", "x.x.x.x.x.x.x.xo")]),
    ("boombap", "standard", &[("kick", "x.....x...x.....x.......x.x...x."), ("snare", "....X.......X..."), ("hat", "x.x.x.x.x.x.x.x.")]),
    ("lofi", "standard", &[("kick", "x......x..x.....x.........x....."), ("snare", "....x.......x..."), ("hat", "x.xox.x.x.xox.xo")]),
    ("trap", "808", &[("kick", "x......x...x....x.....x...x....."), ("snare", "........X......."), ("hat", "x.x.x.x.x.x.x.x.x.x.xrx.x.x.t.x.")]),
    ("rnb", "808", &[("kick", "x......x..x.....x.....x...x....."), ("clap", "....x.......x..."), ("rim", "......x........x....x.........x."), ("hat", "x.x.x.x.x.x.x.x.")]),
    ("funk", "standard", &[("kick", "x.....x...x...x.x.x...x..x......"), ("snare", "....X..o.o..X..o....X..o.o..X.o."), ("hat", "xxxxxxxxxxxxxxxx")]),
    ("dnb", "electronic", &[("kick", "x.........x.....x.........x....."), ("snare", "....X.......X..."), ("hat", "x.x.x.x.x.x.x.x.")]),
    ("shuffle", "standard", &[("kick", "x.....x.x.....x."), ("snare", "....X.......X..."), ("hat", "x..xx..xx..xx..x")]),
    ("ballad", "standard", &[("kick", "x.........x....."), ("rim", "....x.......x..."), ("hat", "x...x...x...x...")]),
    ("country", "standard", &[("kick", "x.......x......."), ("snare", "....X.......X..."), ("hat", "x.x.x.x.x.x.x.x."), ("rim", "..o...o...o...o.")]),
    ("synthwave", "electronic", &[("kick", "x.......x......."), ("snare", "....X.......X..."), ("hat", "x.x.x.x.x.x.x.x."), ("openhat", "..............x.")]),
    ("reggaeton", "electronic", &[("kick", "x...x...x...x..."), ("snare", "...x..x....x..x."), ("hat", "x.x.x.x.x.x.x.x.")]),
    ("afrobeat", "standard", &[("kick", "x......x..x....."), ("rim", "...x..x....x..x."), ("shaker", "xoxoxoxoxoxoxoxo"), ("conga", "..x...x.x..x..x.")]),
    ("bossa", "jazz", &[("kick", "x..x..x.x..x..x."), ("rim", "x..x...x..x..x.."), ("hat", "xoxoxoxoxoxoxoxo")]),
    ("jazz", "jazz", &[("ride", "x...x.x.x...x.x."), ("pedalhat", "....x.......x..."), ("kick", "o..............."), ("snare", "..........o....o..o.........o...")]),
    ("brushes", "brush", &[("snare", "xoxoxoxoxoxoxoxo"), ("pedalhat", "....x.......x..."), ("kick", "o.......o.......")]),
    ("waltz", "standard", &[("kick", "x..........."), ("snare", "....o...o..."), ("hat", "x...x...x...")]),
    ("cinematic", "orchestral", &[("kick", "x.......x......."), ("lowtom", "x...x...x.x.x..."), ("floortom", "..........x...x.")]),
];

// How the end of the section before leads into a section.
const INTOS: &[&str] = &["fill", "build", "riser", "stop", "none"];

// Guitar amps: filters before the distortion (what it bites on), how hard it distorts (two stages for metal),
// and the speaker cabinet after it (which takes away the fizz that raw distortion has).
// A filter is [type, frequency, gain (default 0), q (default 0.7)].
struct Amp {
    drive: f64,
    second: Option<f64>,
    before: &'static [sound::Filter],
    cabinet: &'static [sound::Filter],
}

// The cabinets are a 4x12 speaker's curve: a low thump near 100-120 Hz, a scoop, a presence bump near 2 kHz and a
// steep roll-off above 4-5 kHz with a dip at the cone's break-up (the fizz raw distortion has lives up there).
const AMPS: &[(&str, Amp)] = &[
    (
        "clean",
        Amp {
            drive: 1.5,
            second: None,
            before: &[("highpass", 80.0, None, None)],
            cabinet: &[("peaking", 2200.0, Some(1.5), Some(1.0)), ("lowpass", 6500.0, Some(0.0), Some(0.7)), ("lowpass", 9000.0, Some(0.0), Some(0.7))],
        },
    ),
    (
        "crunch",
        Amp {
            drive: 8.0,
            second: None,
            before: &[("highpass", 90.0, None, None), ("peaking", 800.0, Some(4.0), Some(0.8))],
            cabinet: &[
                ("highpass", 80.0, None, None),
                ("peaking", 120.0, Some(2.0), Some(1.0)),
                ("peaking", 2200.0, Some(2.5), Some(1.0)),
                ("peaking", 4800.0, Some(-4.0), Some(1.4)),
                ("lowpass", 5200.0, Some(0.0), Some(0.7)),
                ("lowpass", 7000.0, Some(0.0), Some(0.7)),
            ],
        },
    ),
    (
        "metal",
        Amp {
            drive: 40.0,
            second: Some(4.0),
            before: &[("highpass", 110.0, None, None), ("peaking", 900.0, Some(6.0), Some(0.9))],
            cabinet: &[
                ("highpass", 75.0, None, None),
                ("peaking", 110.0, Some(4.0), Some(1.1)),
                ("peaking", 450.0, Some(-5.0), Some(1.0)),
                ("peaking", 2500.0, Some(4.0), Some(1.0)),
                ("peaking", 4800.0, Some(-4.0), Some(1.5)),
                ("lowpass", 5000.0, Some(0.0), Some(0.8)),
                ("lowpass", 6500.0, Some(0.0), Some(0.7)),
            ],
        },
    ),
];

// How much each feel moves the playing: an amount for the small human variation (0 = the grid).
const FEELS: &[(&str, Feel, f64)] = &[
    ("exact", Feel::Exact, 0.0),
    ("tight", Feel::Tight, 0.4),
    ("natural", Feel::Natural, 1.0),
    ("loose", Feel::Loose, 1.5),
    ("laidback", Feel::Laidback, 1.0),
    ("pushed", Feel::Pushed, 1.0),
];

fn feel_amount(feel: Feel) -> f64 {
    FEELS.iter().find(|(_, f, _)| *f == feel).map(|(_, _, amount)| *amount).unwrap_or(1.0)
}

// A number the way JavaScript writes it in text (3 → "3", 0.5 → "0.5").
fn js(n: f64) -> String {
    if n == 0.0 { "0".to_string() } else { n.to_string() }
}

// A JSON value the way JavaScript's `${value}` writes it (a string without quotes).
fn js_value(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "null".to_string(),
        other => json_text(other),
    }
}


// ---------- Notes, chords and keys ----------

/// "C4" → 60 (middle C), "F#3" → 54, "Bb2" → 46. Numbers are MIDI note numbers already.
pub fn pitch_number(pitch: &NameOrNumber) -> Result<f64> {
    match pitch {
        NameOrNumber::Number(n) => Ok(*n),
        NameOrNumber::Name(name) => note_number(name),
    }
}

fn note_number(name: &str) -> Result<f64> {
    static NOTE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([A-Ga-g])([#b]?)(-?[0-9])$").expect("note pattern"));
    let Some(found) = NOTE.captures(name.trim()) else {
        bail!("\"{name}\" is not a note. Use a letter, an optional # or b, and an octave, e.g. C4, F#3, Bb2.");
    };
    let octave: f64 = found[3].parse()?;
    Ok((octave + 1.0) * 12.0 + f64::from(pitch_class(&found[1], &found[2])))
}

// A note letter and accidental as a pitch class (C = 0 … B = 11).
fn pitch_class(letter: &str, accidental: &str) -> i32 {
    let step: i32 = match letter.to_ascii_uppercase().as_str() {
        "C" => 0,
        "D" => 2,
        "E" => 4,
        "F" => 5,
        "G" => 7,
        "A" => 9,
        _ => 11, // B
    };
    let shift = match accidental {
        "#" => 1,
        "b" => -1,
        _ => 0,
    };
    (step + shift).rem_euclid(12)
}

// Chord shapes: semitones above the root.
const CHORD_SHAPES: &[(&str, &[i32])] = &[
    ("", &[0, 4, 7]),
    ("m", &[0, 3, 7]),
    ("5", &[0, 7]),
    ("dim", &[0, 3, 6]),
    ("aug", &[0, 4, 8]),
    ("sus2", &[0, 2, 7]),
    ("sus4", &[0, 5, 7]),
    ("6", &[0, 4, 7, 9]),
    ("m6", &[0, 3, 7, 9]),
    ("69", &[0, 4, 7, 9, 14]),
    ("m69", &[0, 3, 7, 9, 14]),
    ("7", &[0, 4, 7, 10]),
    ("maj7", &[0, 4, 7, 11]),
    ("m7", &[0, 3, 7, 10]),
    ("mmaj7", &[0, 3, 7, 11]),
    ("m7b5", &[0, 3, 6, 10]),
    ("dim7", &[0, 3, 6, 9]),
    ("aug7", &[0, 4, 8, 10]),
    ("7b5", &[0, 4, 6, 10]),
    ("7sus4", &[0, 5, 7, 10]),
    ("7sus2", &[0, 2, 7, 10]),
    ("add9", &[0, 4, 7, 14]),
    ("madd9", &[0, 3, 7, 14]),
    ("add11", &[0, 4, 7, 17]),
    ("9", &[0, 4, 7, 10, 14]),
    ("maj9", &[0, 4, 7, 11, 14]),
    ("m9", &[0, 3, 7, 10, 14]),
    ("9sus4", &[0, 5, 7, 10, 14]),
    ("7b9", &[0, 4, 7, 10, 13]),
    ("7#9", &[0, 4, 7, 10, 15]),
    ("7#11", &[0, 4, 7, 10, 18]),
    ("7b13", &[0, 4, 7, 10, 20]),
    ("7alt", &[0, 4, 10, 13, 20]),
    ("maj7#11", &[0, 4, 7, 11, 18]),
    ("11", &[0, 7, 10, 14, 17]),
    ("m11", &[0, 3, 7, 10, 14, 17]),
    ("13", &[0, 4, 7, 10, 14, 21]),
    ("m13", &[0, 3, 7, 10, 14, 21]),
    ("maj13", &[0, 4, 7, 11, 14, 21]),
];

/// A chord: its root (pitch class), its tones (semitones above the root) and an optional other bass note.
#[derive(Debug, Clone, PartialEq)]
struct Chord {
    root: i32,
    tones: Vec<i32>,
    bass: Option<i32>,
    name: String,
}

impl Chord {
    fn third(&self) -> Option<i32> {
        self.tones.iter().copied().find(|t| [3, 4].contains(t))
    }
    fn fifth(&self) -> i32 {
        self.tones.iter().copied().find(|t| [6, 7, 8].contains(t)).unwrap_or(7)
    }
    fn seventh(&self) -> Option<i32> {
        self.tones.iter().copied().find(|t| [9, 10, 11].contains(t) && self.tones.len() >= 4 && !(*t == 9 && !self.tones.contains(&10) && self.name.contains('6')))
    }
    // The note under the chord: the slash note, or the root.
    fn bass_class(&self) -> i32 {
        self.bass.unwrap_or(self.root)
    }
}

// Other ways people write the same chord → the name used above.
fn chord_suffix(suffix: &str) -> String {
    let mut s = suffix.replace(['(', ')', ' '], "").replace('♭', "b").replace('♯', "#").replace('°', "o").replace('Δ', "maj").replace("6/9", "69");
    let whole = match s.as_str() {
        "M" | "maj" | "major" => Some(""),
        "min" | "mi" | "-" | "minor" => Some("m"),
        "ø" | "ø7" => Some("m7b5"),
        "o" => Some("dim"),
        "o7" => Some("dim7"),
        "+" | "#5" => Some("aug"),
        "+7" | "7+" | "7#5" => Some("aug7"),
        "sus" => Some("sus4"),
        "2" | "add2" => Some("add9"),
        _ => None,
    };
    if let Some(name) = whole {
        return name.to_string();
    }
    // Prefixes: mM7, minmaj7, m(maj7) → mmaj7; min7, -7 → m7; M7, ma7, maj7, j7 → maj7.
    for (from, to) in [("mM", "mmaj"), ("minmaj", "mmaj"), ("mmaj", "mmaj"), ("min", "m"), ("-", "m"), ("maj", "maj"), ("ma", "maj"), ("M", "maj"), ("j", "maj")] {
        if let Some(rest) = s.strip_prefix(from) {
            s = format!("{to}{rest}");
            break;
        }
    }
    match s.as_str() {
        "maj" => String::new(),
        "maj6" => "6".to_string(),
        "majadd9" => "add9".to_string(),
        "maj69" => "69".to_string(),
        _ => s,
    }
}

// "Am7" → its root and tones. "C/E" puts E in the bass; "C6/9" is a six-nine chord (no bass note).
fn parse_chord(name: &str) -> Result<Chord> {
    static CHORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([A-G])([#b]?)(.*)$").expect("chord pattern"));
    static BASS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([A-G])([#b]?)$").expect("bass pattern"));
    let (chord, bass) = match name.rsplit_once('/') {
        Some((chord, bass)) if BASS.is_match(bass) => (chord, Some(bass)),
        _ => (name, None),
    };
    let explain = || anyhow!("\"{name}\" is not a chord I know. Examples: C, Am, G7, Fmaj7, Dm9, Bm7b5, E7b9, Cdim7, G13, Esus4, Cadd9, C6/9, C/E. See: {CLI} music instruments");
    let found = CHORD.captures(chord).ok_or_else(explain)?;
    let suffix = chord_suffix(&found[3]);
    let tones = CHORD_SHAPES.iter().find(|(n, _)| *n == suffix).map(|(_, t)| t.to_vec()).ok_or_else(explain)?;
    let bass = bass.and_then(|b| BASS.captures(b)).map(|b| pitch_class(&b[1], &b[2]));
    Ok(Chord { root: pitch_class(&found[1], &found[2]), tones, bass, name: name.to_string() })
}

// "Am7" in octave 4 → its notes in root position (the old, plain voicing: "voicing": "root").
fn root_position(chord: &Chord, octave: f64) -> Vec<f64> {
    let root = (octave + 1.0) * 12.0 + f64::from(chord.root);
    let mut notes: Vec<f64> = chord.tones.iter().map(|t| root + f64::from(*t)).collect();
    if let Some(bass) = chord.bass {
        let mut low = octave * 12.0 + f64::from(bass);
        while low >= notes[0] {
            low -= 12.0;
        }
        notes.insert(0, low);
    }
    notes
}

/// A key: its tonic (pitch class) and scale (semitones above it).
#[derive(Debug, Clone, PartialEq)]
struct Key {
    tonic: i32,
    scale: Vec<i32>,
}

const MODES: &[(&str, &[i32])] = &[
    ("major", &[0, 2, 4, 5, 7, 9, 11]),
    ("ionian", &[0, 2, 4, 5, 7, 9, 11]),
    ("minor", &[0, 2, 3, 5, 7, 8, 10]),
    ("aeolian", &[0, 2, 3, 5, 7, 8, 10]),
    ("dorian", &[0, 2, 3, 5, 7, 9, 10]),
    ("phrygian", &[0, 1, 3, 5, 7, 8, 10]),
    ("lydian", &[0, 2, 4, 6, 7, 9, 11]),
    ("mixolydian", &[0, 2, 4, 5, 7, 9, 10]),
    ("locrian", &[0, 1, 3, 5, 6, 8, 10]),
    ("harmonic minor", &[0, 2, 3, 5, 7, 8, 11]),
    ("melodic minor", &[0, 2, 3, 5, 7, 9, 11]),
];

// "A minor", "Am", "F#", "D dorian", "Bb major" → a key.
fn parse_key(text: &str) -> Result<Key> {
    static KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([A-Ga-g])([#b]?)(.*)$").expect("key pattern"));
    let explain = || anyhow!("\"{text}\" is not a key. Examples: C, A minor, Am, F# major, D dorian, E phrygian, G mixolydian.");
    let found = KEY.captures(text.trim()).ok_or_else(explain)?;
    let mode = match found[3].trim().to_lowercase().as_str() {
        "" | "maj" | "major" => "major".to_string(),
        "m" | "min" | "minor" => "minor".to_string(),
        other => other.to_string(),
    };
    let scale = MODES.iter().find(|(name, _)| *name == mode).map(|(_, s)| s.to_vec()).ok_or_else(explain)?;
    Ok(Key { tonic: pitch_class(&found[1], &found[2]), scale })
}

impl Key {
    // All the scale's notes from MIDI 0 to 127.
    fn notes(&self) -> Vec<i32> {
        (0..128).filter(|n| self.scale.contains(&(n - self.tonic).rem_euclid(12))).collect()
    }
    // Move a pitch `steps` scale steps (a note outside the scale keeps its distance from the scale note under it).
    fn step(&self, pitch: f64, steps: i32) -> f64 {
        let notes = self.notes();
        let p = pitch.round() as i32;
        let below = notes.iter().rposition(|n| *n <= p).unwrap_or(0);
        let off = p - notes[below];
        let target = (below as i32 + steps).clamp(0, notes.len() as i32 - 1) as usize;
        f64::from(notes[target] + off) + (pitch - pitch.round())
    }
}

// ---------- Melodies and motifs ----------

// One note (or several at once) of a melody, on the grid of the melody's own time.
#[derive(Debug, Clone, PartialEq)]
struct Tone {
    pitches: Vec<f64>,
    beat: f64,
    length: f64,
    velocity: Option<f64>,
    accent: bool,
    staccato: bool,
    legato: bool,
}

// A melody as tones and its length in beats (rests count: a phrase of 8 beats is 8 beats, however it ends).
#[derive(Debug, Clone, Default, PartialEq)]
struct Phrase {
    tones: Vec<Tone>,
    rests: Vec<(f64, f64)>, // (beat, length) of each rest, so motifs keep their silences when they are changed
    length: f64,
}

// "1.5", "3/2", "1/3" → beats.
fn beats_of(text: &str, token: &str) -> Result<f64> {
    let value = match text.split_once('/') {
        Some((a, b)) => js_number(a) / js_number(b),
        None => js_number(text),
    };
    if !(value.is_finite() && value > 0.0) {
        bail!("\"{token}\": the length after ':' is a number of beats, e.g. C5:2, G4:0.5, E5:1/3 (a triplet).");
    }
    Ok(value)
}

// Parse a melody: "E5 D5 C5:2 - G4:0.5", with accents (>E5), staccato (E5'), legato (E5_), a velocity (E5@100),
// notes together (C4+E4), bar lines (|, ignored) and motifs ($hook, $hook+2, $hook^-3, $hook[:3], $hook*2, $hook!, $hook<).
fn parse_melody(text: &str, motifs: &IndexMap<String, String>, key: Option<&Key>, depth: usize) -> Result<Phrase> {
    static MOTIF: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\$([A-Za-z0-9_]+)(.*)$").expect("motif pattern"));
    static CHANGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\+-?\d+|-\d+|\^-?\d+|\*[0-9.]+|\[-?\d*:-?\d*\]|!|<)").expect("change pattern"));
    if depth > 8 {
        bail!("Motifs use each other in a circle.");
    }
    let mut phrase = Phrase::default();
    for token in text.split_whitespace() {
        if token == "|" {
            continue;
        }
        if let Some(found) = MOTIF.captures(token) {
            let name = &found[1];
            let Some(source) = motifs.get(name) else {
                let names: Vec<&str> = motifs.keys().map(String::as_str).collect();
                bail!("Unknown motif ${name}. Motifs: {}", if names.is_empty() { "none (add \"motifs\": {\"hook\": \"E5 G5 A5:2\"} to the score)".to_string() } else { names.join(", ") });
            };
            let mut motif = parse_melody(source, motifs, key, depth + 1)?;
            let mut rest = found[2].to_string();
            while !rest.is_empty() {
                let Some(change) = CHANGE.find(&rest).map(|m| m.as_str().to_string()) else {
                    bail!("\"{token}\": after ${name} use +2/-1 (scale steps), ^3/^-5 (semitones), *2 or *0.5 (slower, faster), [:3] or [2:] (some notes), ! (upside down) or < (backwards).");
                };
                motif = change_motif(motif, &change, key, token)?;
                rest = rest[change.len()..].to_string();
            }
            for tone in motif.tones {
                phrase.tones.push(Tone { beat: tone.beat + phrase.length, ..tone });
            }
            for (beat, length) in motif.rests {
                phrase.rests.push((beat + phrase.length, length));
            }
            phrase.length += motif.length;
            continue;
        }
        let (body, length) = match token.split_once(':') {
            Some((body, rest)) => {
                let digits: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '/').collect();
                (format!("{body}{}", &rest[digits.len()..]), beats_of(&digits, token)?)
            }
            None => (token.to_string(), 1.0),
        };
        if body == "-" || body == "r" {
            phrase.rests.push((phrase.length, length));
            phrase.length += length;
            continue;
        }
        let accent = body.starts_with('>');
        let mut body = body.trim_start_matches('>').to_string();
        let mut velocity = None;
        if let Some((note, v)) = body.split_once('@') {
            let v = js_number(v);
            if !(1.0..=127.0).contains(&v) {
                bail!("\"{token}\": the velocity after @ is 1-127.");
            }
            velocity = Some(v);
            body = note.to_string();
        }
        let staccato = body.ends_with('\'');
        let legato = body.ends_with('_');
        let body = body.trim_end_matches(['\'', '_']);
        let pitches = body.split('+').map(note_number).collect::<Result<Vec<f64>>>()?;
        phrase.tones.push(Tone { pitches, beat: phrase.length, length, velocity, accent, staccato, legato });
        phrase.length += length;
    }
    Ok(phrase)
}

// One change to a motif: +2 / -1 scale steps, ^3 semitones, *2 slower, [a:b] some of its notes, ! inverted, < backwards.
fn change_motif(mut motif: Phrase, change: &str, key: Option<&Key>, token: &str) -> Result<Phrase> {
    let first = motif.tones.first().and_then(|t| t.pitches.first()).copied().unwrap_or(60.0);
    match change.chars().next() {
        Some('+' | '-') => {
            let steps: i32 = change.trim_start_matches('+').parse()?;
            let Some(key) = key else { bail!("\"{token}\": moving a motif by scale steps needs the score's \"key\" (e.g. \"key\": \"A minor\"); ^N moves it by semitones.") };
            motif.tones.iter_mut().for_each(|t| t.pitches.iter_mut().for_each(|p| *p = key.step(*p, steps)));
        }
        Some('^') => {
            let semitones: f64 = change[1..].parse()?;
            motif.tones.iter_mut().for_each(|t| t.pitches.iter_mut().for_each(|p| *p += semitones));
        }
        Some('*') => {
            let factor = js_number(&change[1..]);
            if factor.is_nan() || factor <= 0.0 {
                bail!("\"{token}\": *N stretches the motif by N (2 = twice as slow, 0.5 = twice as fast).");
            }
            motif.tones.iter_mut().for_each(|t| {
                t.beat *= factor;
                t.length *= factor;
            });
            motif.rests.iter_mut().for_each(|r| *r = (r.0 * factor, r.1 * factor));
            motif.length *= factor;
        }
        Some('[') => {
            let inner = &change[1..change.len() - 1];
            let (a, b) = inner.split_once(':').unwrap_or((inner, inner));
            let count = motif.tones.len() as i64;
            let index = |s: &str, default: i64| -> i64 {
                if s.is_empty() {
                    default
                } else {
                    let v: i64 = s.parse().unwrap_or(default);
                    if v < 0 { (count + v).max(0) } else { v.min(count) }
                }
            };
            let (from, to) = (index(a, 0) as usize, index(b, count) as usize);
            if from >= to {
                bail!("\"{token}\": [{inner}] keeps no notes of the motif (it has {count}).");
            }
            let start = motif.tones[from].beat;
            let end = if to < motif.tones.len() { motif.tones[to].beat } else { motif.length };
            motif.rests.retain(|r| r.0 >= start - 1e-9 && r.0 < end - 1e-9);
            motif.rests.iter_mut().for_each(|r| r.0 -= start);
            motif.tones = motif.tones[from..to].iter().map(|t| Tone { beat: t.beat - start, ..t.clone() }).collect();
            motif.length = end - start;
        }
        Some('!') => {
            motif.tones.iter_mut().for_each(|t| {
                t.pitches.iter_mut().for_each(|p| {
                    *p = match key {
                        Some(key) => {
                            let notes = key.notes();
                            let index = |x: f64| notes.iter().rposition(|n| f64::from(*n) <= x.round()).unwrap_or(0) as i32;
                            key.step(first, index(first) - index(*p))
                        }
                        None => 2.0 * first - *p,
                    }
                })
            });
        }
        _ => {
            // "<": backwards in time (each note keeps its length).
            let length = motif.length;
            motif.tones = motif.tones.iter().rev().map(|t| Tone { beat: length - t.beat - t.length, ..t.clone() }).collect();
            motif.rests = motif.rests.iter().map(|r| (length - r.0 - r.1, r.1)).collect();
        }
    }
    Ok(motif)
}


// ---------- Instruments, families and roles ----------

/// What a part's sound comes from.
#[derive(Debug, Clone, PartialEq)]
enum Source {
    Program(u8),         // a General MIDI instrument from the SoundFont
    Pluck,               // the Karplus-Strong plucked string
    Synth(&'static str), // a built-in synth (SYNTHS)
}

fn instrument_source(instrument: Option<&NameOrNumber>) -> Result<Source> {
    let name = match instrument {
        None => return Ok(Source::Program(0)),
        Some(NameOrNumber::Number(n)) => {
            if !(0.0..=127.0).contains(n) {
                bail!("An instrument number is 0-127 (General MIDI), got {}.", js(*n));
            }
            return Ok(Source::Program(*n as u8));
        }
        Some(NameOrNumber::Name(name)) => name,
    };
    let lower = name.trim().to_lowercase();
    if lower == "pluck" {
        return Ok(Source::Pluck);
    }
    if let Some(kind) = lower.strip_prefix("synth:") {
        return match SYNTHS.iter().find(|(name, _)| *name == kind) {
            Some((name, _)) => Ok(Source::Synth(name)),
            None => bail!("Unknown synth \"{kind}\". Synths: {}", SYNTHS.iter().map(|(n, _)| format!("synth:{n}")).collect::<Vec<_>>().join(", ")),
        };
    }
    if let Some((_, program)) = INSTRUMENT_ALIASES.iter().find(|(alias, _)| *alias == lower) {
        return Ok(Source::Program(*program));
    }
    if let Some(index) = INSTRUMENTS.iter().position(|n| *n == lower) {
        return Ok(Source::Program(index as u8));
    }
    if let Some(index) = INSTRUMENTS.iter().position(|n| n.contains(&lower)) {
        return Ok(Source::Program(index as u8));
    }
    bail!("Unknown instrument \"{name}\". See: {CLI} music instruments")
}

// The General MIDI program a part uses in a .mid file (a synth or pluck becomes its nearest GM sound).
fn midi_program(source: &Source) -> u8 {
    match source {
        Source::Program(p) => *p,
        Source::Pluck => 30,
        Source::Synth(kind) => match *kind {
            "supersaw" | "saw" => 81,
            "square" => 80,
            "sub" | "808" => 38,
            "reese" => 39,
            "pad" => 89,
            "pluck" => 84,
            "keys" => 4,
            "bell" => 11,
            _ => 81,
        },
    }
}

// The family of a General MIDI program (how it is played: pedal, swells, vibrato).
#[derive(Debug, Clone, Copy, PartialEq)]
enum Family {
    Piano,    // pianos, electric pianos, mallets: sustain pedal
    Organ,    // organs, accordion
    Guitar,   // guitars
    Bass,     // basses
    Bowed,    // solo strings: swells and vibrato
    Ensemble, // string sections, choirs, pads: swells
    Brass,    // brass and winds: swells and vibrato
    Plucked,  // pizzicato, harp, ethnic plucked, short percussion
    Synth,    // synth leads and the built-in synths
    Other,
}

fn family(source: &Source) -> Family {
    match source {
        Source::Pluck => Family::Guitar,
        Source::Synth(kind) => {
            if ["sub", "808", "reese"].contains(kind) {
                Family::Bass
            } else {
                Family::Synth
            }
        }
        Source::Program(p) => match p {
            0..=15 => Family::Piano,
            16..=23 => Family::Organ,
            24..=31 => Family::Guitar,
            32..=39 | 43 => Family::Bass,
            40..=42 | 110 => Family::Bowed,
            45..=47 | 104..=108 => Family::Plucked,
            44 | 48..=54 | 88..=95 => Family::Ensemble,
            56..=79 | 109 | 111 => Family::Brass,
            80..=87 => Family::Synth,
            _ => Family::Other,
        },
    }
}

// A comfortable range for an instrument (lowest, highest MIDI note): check flags notes outside it.
fn instrument_range(source: &Source) -> (f64, f64) {
    match source {
        Source::Pluck => (28.0, 88.0),
        Source::Synth(kind) => match *kind {
            "sub" | "808" => (21.0, 55.0),
            "reese" => (24.0, 60.0),
            _ => (24.0, 108.0),
        },
        Source::Program(p) => match p {
            0..=7 => (21.0, 108.0),
            8..=10 => (60.0, 108.0),
            11..=13 => (48.0, 96.0),
            24..=31 => (40.0, 88.0),
            32..=39 => (24.0, 67.0),
            40 => (55.0, 103.0),
            41 => (48.0, 91.0),
            42 => (36.0, 81.0),
            43 => (24.0, 60.0),
            46 => (24.0, 103.0),
            47 => (40.0, 57.0),
            56 | 59 => (52.0, 84.0),
            57 => (40.0, 72.0),
            58 => (28.0, 58.0),
            60 => (34.0, 77.0),
            61..=63 => (36.0, 84.0),
            64 => (56.0, 88.0),
            65 => (49.0, 81.0),
            66 => (44.0, 76.0),
            67 => (36.0, 69.0),
            68 => (58.0, 91.0),
            69 => (52.0, 81.0),
            70 => (34.0, 72.0),
            71 => (50.0, 94.0),
            72 => (74.0, 108.0),
            73 => (60.0, 96.0),
            74..=79 => (60.0, 96.0),
            105 => (48.0, 84.0),
            _ => (21.0, 108.0),
        },
    }
}

/// A part's job in the arrangement: it sets the part's level, register, space and processing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Role {
    Lead,
    Counter,
    Chords,
    Pad,
    Bass,
    Perc,
    Fx,
}

const ROLES: &[(&str, Role)] =
    &[("lead", Role::Lead), ("counter", Role::Counter), ("chords", Role::Chords), ("pad", Role::Pad), ("bass", Role::Bass), ("perc", Role::Perc), ("fx", Role::Fx)];

fn role_name(role: Role) -> &'static str {
    ROLES.iter().find(|(_, r)| *r == role).map(|(n, _)| *n).unwrap_or("chords")
}

// The rhythm names that make a bass line.
const BASS_RHYTHMS: &[&str] = &["bass", "lock", "root", "root-8ths", "octaves", "offbeat", "walking", "808", "motown", "ballad-bass", "pedal", "syncopated"];

fn first_rhythm(part: &Part) -> Option<&str> {
    part.rhythm.as_ref().and_then(|r| r.values().first().map(|s| s.as_str()))
}

// A part's role: as written, or from what it plays.
fn role_of(part: &Part, source: &Source) -> Result<Role> {
    if let Some(name) = part.role.as_deref() {
        return ROLES.iter().find(|(n, _)| *n == name).map(|(_, r)| *r).ok_or_else(|| {
            anyhow!("Unknown role \"{name}\". Roles: {}", ROLES.iter().map(|(n, _)| *n).collect::<Vec<_>>().join(", "))
        });
    }
    let rhythm = first_rhythm(part).unwrap_or("");
    let family = family(source);
    if BASS_RHYTHMS.contains(&rhythm) || (family == Family::Bass && part.chords.is_none() && part.rhythm.is_none()) {
        return Ok(Role::Bass);
    }
    if matches!(source, Source::Program(47 | 55 | 112..=119)) {
        return Ok(Role::Perc);
    }
    if matches!(source, Source::Program(96..=103 | 120..=127)) {
        return Ok(Role::Fx);
    }
    if part.melody.is_some() || part.notes.is_some() {
        return Ok(if family == Family::Bass { Role::Bass } else { Role::Lead });
    }
    if ["pad", "held", "swell", "tremolo"].contains(&rhythm) || (rhythm.is_empty() && matches!(family, Family::Ensemble | Family::Organ)) {
        return Ok(Role::Pad);
    }
    Ok(Role::Chords)
}

// ---------- Harmony over time ----------

// A chord placed in time (beats from the song's start).
#[derive(Debug, Clone, PartialEq)]
struct ChordAt {
    beat: f64,
    length: f64,
    chord: Chord,
}

// A chord line, once through: "Am F C G" (each chord `per_chord` beats) or with bar lines "C G/B | Am7 | F . G ."
// (each bar shared by its chords; "." holds the chord before). Answers the chords from beat 0 and the line's length.
fn chord_line(text: &str, beats_per_bar: f64, per_chord: f64) -> Result<(Vec<ChordAt>, f64)> {
    let mut chords: Vec<ChordAt> = Vec::new();
    let mut at = 0.0;
    let mut place = |name: &str, length: f64, at: &mut f64| -> Result<()> {
        if name == "." || name == "-" {
            match chords.last_mut() {
                Some(last) => last.length += length,
                None => bail!("\"{text}\" starts with \".\": there is no chord to hold yet."),
            }
        } else {
            chords.push(ChordAt { beat: *at, length, chord: parse_chord(name)? });
        }
        *at += length;
        Ok(())
    };
    if text.contains('|') {
        for bar in text.split('|').map(str::trim).filter(|b| !b.is_empty()) {
            let names: Vec<&str> = bar.split_whitespace().collect();
            for name in &names {
                place(name, beats_per_bar / names.len() as f64, &mut at)?;
            }
        }
    } else {
        for name in text.split_whitespace() {
            place(name, per_chord, &mut at)?;
        }
    }
    if chords.is_empty() {
        bail!("\"chords\" is empty: write chord names like \"Am F C G\".");
    }
    Ok((chords, at))
}

// A chord line repeated to fill from..to (cut at `to`).
fn loop_chords(line: &[ChordAt], length: f64, from: f64, to: f64) -> Vec<ChordAt> {
    let mut out = Vec::new();
    let mut offset = from;
    while offset < to - 1e-6 && length > 0.0 {
        for c in line {
            let beat = offset + c.beat;
            if beat < to - 1e-6 {
                out.push(ChordAt { beat, length: c.length.min(to - beat), chord: c.chord.clone() });
            }
        }
        offset += length;
    }
    out
}

// The chord sounding at a beat.
fn chord_at(windows: &[ChordAt], beat: f64) -> Option<usize> {
    windows.iter().rposition(|w| w.beat <= beat + 1e-6).filter(|&k| beat < windows[k].beat + windows[k].length - 1e-6 || k + 1 == windows.len())
}

// ---------- Voicing: which notes of a chord, and where ----------

/// How a chord is spread over the notes: close (keys), open (pads, strings), rootless and shell (jazz), guitar
/// (real 5-6 string shapes), power (root, fifth, octave), root (root position, the plain block chord).
#[derive(Debug, Clone, Copy, PartialEq)]
enum Voicing {
    Close,
    Open,
    Rootless,
    Shell,
    Guitar,
    Power,
    Root,
}

const VOICINGS: &[(&str, Voicing)] = &[
    ("close", Voicing::Close),
    ("open", Voicing::Open),
    ("spread", Voicing::Open),
    ("rootless", Voicing::Rootless),
    ("shell", Voicing::Shell),
    ("guitar", Voicing::Guitar),
    ("power", Voicing::Power),
    ("root", Voicing::Root),
];

// Which chord tones (semitones above the root) to play, `size` of them (some doubled when the chord is small).
fn voicing_tones(chord: &Chord, kind: Voicing, size: usize, has_bass: bool) -> Vec<i32> {
    let mut tones: Vec<i32> = Vec::new();
    for t in &chord.tones {
        if !tones.iter().any(|x| x % 12 == t % 12) {
            tones.push(*t);
        }
    }
    let third = chord.third().or_else(|| chord.tones.iter().copied().find(|t| [2, 5].contains(t)));
    let seventh = chord.tones.iter().copied().find(|t| [9, 10, 11].contains(t));
    match kind {
        Voicing::Shell => {
            let mut shell: Vec<i32> = [third, seventh.or(Some(chord.fifth()))].into_iter().flatten().collect();
            if size >= 3 {
                shell.insert(0, 0);
            }
            return shell;
        }
        Voicing::Rootless if tones.len() >= 4 => {
            tones.retain(|t| *t != 0);
            if tones.len() > size.max(3) {
                tones.retain(|t| *t != 7);
            }
        }
        _ => {}
    }
    // Too many: leave out the (perfect) fifth, then the root when a bass plays it, then the 11th on a major chord.
    let drops: [&dyn Fn(i32) -> bool; 3] = [&|t| t == 7, &|t| t == 0 && has_bass, &|t| t == 17 && chord.third() == Some(4)];
    for drop in drops {
        if tones.len() > size
            && tones.len() > 3
            && let Some(k) = tones.iter().position(|t| drop(*t))
        {
            tones.remove(k);
        }
    }
    while tones.len() > size {
        tones.pop(); // the highest extension
    }
    // Too few: double the root, then the fifth (never the third).
    let mut k = 0;
    while tones.len() < size && k < 4 {
        let double = [12, 7, 19, 24][k];
        if chord.tones.contains(&(double % 12)) || double % 12 == 0 {
            tones.push(double);
        }
        k += 1;
    }
    tones
}

// Real guitar shapes (MIDI notes, low string first): open chords where they exist, else E- or A-shape barre chords.
fn guitar_shape(chord: &Chord) -> Vec<f64> {
    let open: &[(i32, &str, &[i32])] = &[
        (0, "", &[48, 52, 55, 60, 64]),
        (0, "7", &[48, 52, 58, 60, 64]),
        (0, "maj7", &[48, 52, 55, 59, 64]),
        (0, "add9", &[48, 52, 55, 62, 64]),
        (7, "", &[43, 47, 50, 55, 59, 67]),
        (7, "7", &[43, 47, 50, 55, 59, 65]),
        (2, "", &[50, 57, 62, 66]),
        (2, "m", &[50, 57, 62, 65]),
        (2, "7", &[50, 57, 60, 66]),
        (2, "sus4", &[50, 57, 62, 67]),
        (2, "sus2", &[50, 57, 62, 64]),
        (9, "", &[45, 52, 57, 61, 64]),
        (9, "m", &[45, 52, 57, 60, 64]),
        (9, "7", &[45, 52, 55, 61, 64]),
        (9, "m7", &[45, 52, 55, 60, 64]),
        (9, "sus4", &[45, 52, 57, 62, 64]),
        (9, "sus2", &[45, 52, 57, 59, 64]),
        (4, "", &[40, 47, 52, 56, 59, 64]),
        (4, "m", &[40, 47, 52, 55, 59, 64]),
        (4, "7", &[40, 47, 50, 56, 59, 64]),
        (4, "m7", &[40, 47, 50, 55, 59, 64]),
    ];
    let suffix = CHORD_SHAPES.iter().find(|(_, t)| *t == chord.tones.as_slice()).map(|(n, _)| *n).unwrap_or("?");
    let mut notes: Vec<f64> = match open.iter().find(|(root, name, _)| *root == chord.root && *name == suffix) {
        Some((_, _, shape)) => shape.iter().map(|n| f64::from(*n)).collect(),
        None => {
            // Barre chords: the root on the low E string (frets 0-6) or on the A string.
            let e_fret = (chord.root - 4).rem_euclid(12);
            let a_fret = (chord.root - 9).rem_euclid(12);
            let (root, six) = if e_fret <= a_fret.min(6) || a_fret > 7 { (40 + e_fret, true) } else { (45 + a_fret, false) };
            let third = chord.third().unwrap_or(chord.tones.iter().copied().find(|t| [2, 5].contains(t)).unwrap_or(4));
            let seventh = chord.tones.iter().copied().find(|t| [9, 10, 11].contains(t));
            let mut shape = vec![0, chord.fifth()];
            shape.push(seventh.unwrap_or(12));
            shape.push(third + 12);
            shape.push(chord.fifth() + 12);
            if six {
                shape.push(if chord.tones.iter().any(|t| *t >= 13) { chord.tones.iter().copied().filter(|t| *t >= 13).min().unwrap_or(12) + 12 } else { 24 });
            }
            shape.iter().map(|t| f64::from(root + t)).collect()
        }
    };
    if let Some(bass) = chord.bass.filter(|b| *b != chord.root) {
        let low = (40..52).find(|n| n % 12 == bass).unwrap_or(40);
        notes.retain(|n| *n > f64::from(low));
        notes.insert(0, f64::from(low));
    }
    notes
}

// The notes of a chord for one part: the voicing nearest the part's last chord (common tones kept, the other notes
// moving the least), inside its range, under the melody (`ceiling`), and never muddy low down.
#[allow(clippy::too_many_arguments)]
fn voice_chord(chord: &Chord, kind: Voicing, size: usize, low: f64, high: f64, ceiling: Option<f64>, previous: &[f64], has_bass: bool) -> Vec<f64> {
    match kind {
        Voicing::Guitar => return guitar_shape(chord),
        Voicing::Power => {
            let root = (0..12).map(|k| low + f64::from(k)).find(|n| (*n as i32).rem_euclid(12) == chord.bass_class()).unwrap_or(low);
            return vec![root, root + 7.0, root + 12.0];
        }
        Voicing::Root => return root_position(chord, ((low + high) / 2.0 / 12.0).floor() - 1.0),
        _ => {}
    }
    // The tones to play, and for small chords the other ways to fill the voices (the fifth doubled instead of the
    // root, or one voice fewer), so the smoothest one can win.
    let tones = voicing_tones(chord, kind, size, has_bass);
    let mut options = vec![tones.clone()];
    if let Some(k) = tones.iter().position(|t| *t == 12) {
        let mut fifth = tones.clone();
        fifth[k] = chord.fifth() + 12;
        options.push(fifth);
        if tones.len() > 3 {
            let mut fewer = tones.clone();
            fewer.remove(k);
            options.push(fewer);
        }
    }
    let mut candidates: Vec<Vec<f64>> = Vec::new();
    for tones in &options {
        // In scale order above the root (C E G B D, not C E G B and D an octave up), so a stack is close.
        let mut steps: Vec<i32> = tones.iter().map(|t| t.rem_euclid(12)).collect();
        steps.sort();
        let classes: Vec<i32> = steps.iter().map(|t| (chord.root + t).rem_euclid(12)).collect();
        let n = classes.len();
        for rotation in 0..n {
            let order: Vec<i32> = (0..n).map(|k| classes[(rotation + k) % n]).collect();
            let mut first = low as i32;
            while first <= high as i32 {
                if first.rem_euclid(12) == order[0] {
                    let mut stack = vec![first];
                    for pc in &order[1..] {
                        let mut next = stack[stack.len() - 1] + 1;
                        while next.rem_euclid(12) != *pc {
                            next += 1;
                        }
                        stack.push(next);
                    }
                    let close: Vec<f64> = stack.iter().map(|v| f64::from(*v)).collect();
                    candidates.push(close.clone());
                    if n >= 4 && kind != Voicing::Close {
                        for drop in [2usize, 3] {
                            let mut open = close.clone();
                            open[n - drop] -= 12.0;
                            open.sort_by(f64::total_cmp);
                            candidates.push(open);
                        }
                    }
                    if kind == Voicing::Open && n >= 3 {
                        let mut spread = close.clone();
                        spread[0] -= 12.0;
                        spread.sort_by(f64::total_cmp);
                        candidates.push(spread);
                    }
                }
                first += 1;
            }
        }
    }
    let center = (low + high) / 2.0;
    let top_before = previous.last().copied();
    let cost = |v: &[f64]| -> f64 {
        if v[0] < low || v[v.len() - 1] > high {
            return f64::INFINITY;
        }
        let mut cost = 0.0;
        // Movement from the last chord (each voice to its partner, or to the nearest note).
        if !previous.is_empty() {
            cost += if previous.len() == v.len() {
                v.iter().zip(previous).map(|(a, b)| (a - b).abs()).sum::<f64>()
            } else {
                v.iter().map(|a| previous.iter().map(|b| (a - b).abs()).fold(f64::INFINITY, f64::min)).sum::<f64>() + 2.0
            };
            cost -= 0.5 * v.iter().filter(|a| previous.contains(a)).count() as f64;
        }
        let mean = v.iter().sum::<f64>() / v.len() as f64;
        cost += (mean - center).abs() * if previous.is_empty() { 1.0 } else { 0.2 };
        if let Some(top) = top_before {
            cost += 0.4 * (v[v.len() - 1] - top).abs();
        }
        if let Some(ceiling) = ceiling {
            cost += 3.0 * (v[v.len() - 1] - ceiling).max(0.0);
        }
        for pair in v.windows(2) {
            let gap = pair[1] - pair[0];
            if pair[0] < 52.0 && gap < 5.0 {
                cost += if pair[0] < 48.0 { 10.0 } else { 4.0 }; // thirds and seconds low down are mud
            }
            if pair[0] < 45.0 && gap < 7.0 {
                cost += 4.0;
            }
            if gap == 1.0 {
                cost += 0.6;
            }
            if gap == 0.0 {
                cost += 8.0;
            }
        }
        let span = v[v.len() - 1] - v[0];
        match kind {
            Voicing::Close | Voicing::Shell | Voicing::Rootless => cost += (span - 14.0).max(0.0),
            _ => cost += 0.7 * (12.0 - span).max(0.0),
        }
        cost
    };
    let mut best: Option<(f64, Vec<f64>)> = None;
    for v in candidates {
        let c = cost(&v);
        if c.is_finite() && best.as_ref().is_none_or(|(b, _)| c < *b - 1e-9) {
            best = Some((c, v));
        }
    }
    best.map(|(_, v)| v).unwrap_or_else(|| root_position(chord, 3.0))
}

// ---------- Patterns: how a part plays its chords ----------

// What a pattern's characters mean.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Comp,  // x X o: the whole chord; 1-9: one note of it (arpeggios); - holds; . rests
    Strum, // d u: down and up strums; m: a muted scratch
    Bass,  // R (or x): the bass note; 5 3 7 8: the fifth, third, seventh, octave; a: an approach to the next chord
}

// Named patterns: (name, kind, quiet (energy 1-2), as written (3), full (4-5), how long each note is held (gate)).
// 16 characters are one bar of 16th notes, 32 are two bars.
const PATTERNS: &[(&str, Kind, &str, &str, &str, f64)] = &[
    ("pad", Kind::Comp, "x---------------", "x---------------", "x---------------", 1.0),
    ("held", Kind::Comp, "x---------------", "x---------------", "x---------------", 1.0),
    ("swell", Kind::Comp, "x---------------", "x---------------", "x---------------", 1.0),
    ("block", Kind::Comp, "x-------x-------", "X---x---x---x---", "X---x-x-x---x-x-", 0.92),
    ("pop-piano", Kind::Comp, "x-------x-------", "X-----x-x-----x-", "X--x--x-x--x--x-", 0.95),
    ("ballad", Kind::Comp, "1---3---2---4---", "1-2-3-4-2-3-4-3-", "1-2-3-4-5-4-3-2-", 1.0),
    ("arp", Kind::Comp, "1-2-3-4-", "1-2-3-4-5-4-3-2-", "1234543212345432", 0.95),
    ("ostinato", Kind::Comp, "1---3---2---3---", "1.3.2.3.1.3.2.3.", "1323132313231323", 0.9),
    ("tremolo", Kind::Comp, "o-o-o-o-o-o-o-o-", "oooooooooooooooo", "xxxxxxxxxxxxxxxx", 0.9),
    ("lofi-stabs", Kind::Comp, "x---------------", "x-----x---------", "x-----x-----x---", 0.95),
    ("neo-soul", Kind::Comp, "x-------..x-----", "x--x---.--x-x---", "x--x--x-.-x-x-x-", 0.95),
    ("gospel", Kind::Comp, "x-------x-------", "x-.xx-.-x-.xx-x-", "x-xx-xx-x-xx-xxx", 0.9),
    ("house-stabs", Kind::Comp, "..x.......x.....", "..x...x...x...x.", "..x..xx...x..xx.", 0.6),
    ("stabs", Kind::Comp, "x---------------", "x--x--x---x--x--", "x-xx-xx-x-xx-x-x", 0.75),
    ("pulse", Kind::Comp, "x-x-x-x-x-x-x-x-", "x.x.x.x.x.x.x.x.", "xxxxxxxxxxxxxxxx", 0.8),
    ("charleston", Kind::Comp, "x-------........", "x-----x-........", "x-----x-....x-..", 0.9),
    ("jazz-comp", Kind::Comp, "x-------................x-------", "x-----x-..............x-....x---", "x-..x-..x-....x-..x-..x-..x-..x-", 0.9),
    ("freddie-green", Kind::Comp, "x-......x-......", "x-..x-..x-..x-..", "x-..x-..x-..x-..", 0.8),
    ("reggae-skank", Kind::Comp, "....x.......x...", "....x.......x...", "....x.x.....x.x.", 0.5),
    ("strum", Kind::Strum, "d-------d-------", "d-----u---u-d-u-", "d-dud-udd-dud-ud", 1.0),
    ("folk-strum", Kind::Strum, "d---d---d---d---", "d---d-u---u-d-u-", "d-d-dud-u-udd-du", 1.0),
    ("pop-strum", Kind::Strum, "d-------d---d---", "d---d-u-m-u-d-u-", "d-dud-udm-udd-du", 1.0),
    ("funk-16ths", Kind::Strum, "x.......x.......", "x.m.m.x.m.xm.m.x", "xmmxmmxmxmmxmmxm", 0.4),
    ("rock-8ths", Kind::Strum, "d-------d-------", "d.d.d.d.d.d.d.d.", "dddddddddddddddd", 0.9),
    ("chug", Kind::Comp, "X.......X.......", "X.x.X.x.X.x.X.x.", "XxxxXxxxXxxxXxxx", 0.7),
    ("picking", Kind::Comp, "1...3...2...4...", "1.3.4.3.2.3.4.3.", "1343234313432343", 1.0),
    ("root", Kind::Bass, "R---------------", "R-------R-------", "R---R---R---R---", 0.95),
    ("root-8ths", Kind::Bass, "R---R---R---R---", "R-R-R-R-R-R-R-R-", "R-R-R-R-R-R-R-8-", 0.85),
    ("octaves", Kind::Bass, "R---8---R---8---", "R-8-R-8-R-8-R-8-", "R-8-R-8-R-8-R8R8", 0.7),
    ("offbeat", Kind::Bass, "..R.......R.....", "..R-..R-..R-..R-", "..R-.RR-..R-.RR-", 0.85),
    ("motown", Kind::Bass, "R-------5-------", "R-.R..5-8-.R..5a", "R-.R..5-8-.R5-8a", 0.85),
    ("ballad-bass", Kind::Bass, "R---------------", "R-------5-------", "R-----5-8---5---", 1.0),
    ("pedal", Kind::Bass, "R---------------", "R---------------", "R---------------", 1.0),
    ("syncopated", Kind::Bass, "R-------..R-----", "R--R--R-..R-..5-", "R--R--R-.RR-.R5a", 0.85),
    ("lock", Kind::Bass, "R-------R-------", "R-----R-R-------", "R-.R..R-R-.R..5-", 0.9),
    ("bass", Kind::Bass, "R-------R-------", "R-----R-R-------", "R-.R..R-R-.R..5-", 0.9),
    ("808", Kind::Bass, "R---------------", "R------R--R-----", "R------R--R--R--", 1.0),
    ("walking", Kind::Bass, "R-------R-------", "R---R---R---R---", "R---R---R---R---", 0.95),
];

/// The rhythm names, for messages and the instruments list.
pub fn rhythm_names() -> Vec<&'static str> {
    PATTERNS.iter().map(|p| p.0).collect()
}

// A pattern written by hand: only pattern characters.
fn own_pattern(text: &str) -> Option<(Kind, String)> {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() < 4 || !chars.iter().all(|c| "xXo-.123456789dumRa".contains(*c)) {
        return None;
    }
    let kind = if chars.iter().any(|c| "Ra".contains(*c)) {
        Kind::Bass
    } else if chars.iter().any(|c| "dum".contains(*c)) {
        Kind::Strum
    } else {
        Kind::Comp
    };
    Some((kind, text.to_string()))
}

// The pattern a part plays in a section of this energy: (name, kind, characters, gate).
fn pattern_for(rhythm: &str, energy: f64) -> Result<(String, Kind, String, f64)> {
    if let Some(&(name, kind, quiet, written, full, gate)) = PATTERNS.iter().find(|p| p.0 == rhythm) {
        let chars = if energy <= 2.0 {
            quiet
        } else if energy >= 4.0 {
            full
        } else {
            written
        };
        return Ok((name.to_string(), kind, chars.to_string(), gate));
    }
    if let Some((kind, chars)) = own_pattern(rhythm) {
        return Ok(("own".to_string(), kind, chars, 0.95));
    }
    bail!(
        "Unknown rhythm \"{rhythm}\". Rhythms: {}; or write your own 16th-note pattern, e.g. \"x--x--x-..x-x---\" (x hit, - hold, . rest, 1-9 one note, d/u strums, R/5/8/a bass).",
        rhythm_names().join(", ")
    )
}


// ---------- Arranging: every part's notes on the grid ----------

#[derive(Debug, Clone, Copy, PartialEq)]
struct Event {
    beat: f64,
    length: f64,
    pitch: f64,
    velocity: f64,
}

// A section placed in the song: where it starts (in beats), how long it is, how it is led into, and its harmony.
#[derive(Debug, Clone)]
struct Span {
    name: String,
    bars: f64,
    drums: Option<SectionDrums>,
    start: f64,
    beats: f64,
    into: String,
    energy: f64,
    has_drums: bool,
    harmony: Vec<ChordAt>,
    key: Option<Key>,
}

// Where each section starts (in beats), how it is led into and its chords. None when the score has no sections.
fn arrangement(score: &Score) -> Result<Option<Vec<Span>>> {
    let Some(sections) = &score.sections else { return Ok(None) };
    let beats_per_bar = score.beats_per_bar.unwrap_or(4.0);
    if sections.is_empty() {
        bail!("\"sections\" is a list, e.g. [{{\"name\": \"verse\", \"bars\": 8}}, {{\"name\": \"chorus\", \"bars\": 8}}].");
    }
    let song_key = score.key.as_deref().map(parse_key).transpose()?;
    let mut spans: Vec<Span> = Vec::new();
    let mut start = 0.0;
    for (k, section) in sections.iter().enumerate() {
        if section.name.is_empty() || !(section.bars.fract() == 0.0 && section.bars > 0.0) {
            bail!("Section {} needs a \"name\" and a whole number of \"bars\".", k + 1);
        }
        if let Some(into) = section.into.as_deref().filter(|i| !i.is_empty() && !INTOS.contains(i)) {
            bail!("Unknown \"into\" \"{into}\". Use: {}", INTOS.join(", "));
        }
        let energy = section.energy.unwrap_or(3.0).clamp(1.0, 5.0);
        let has_drums = match &section.drums {
            None => score.drums.is_some(),
            Some(SectionDrums::Off(on)) => *on,
            Some(_) => true,
        };
        // By default the drums play a fill into the next section, when they play on both sides of the change.
        let into = match section.into.as_deref().filter(|i| !i.is_empty()) {
            Some(into) => into.to_string(),
            None if k > 0 && has_drums && spans[k - 1].has_drums => "fill".to_string(),
            None => "none".to_string(),
        };
        let beats = section.bars * beats_per_bar;
        let harmony = match section.chords.as_deref().or(score.chords.as_deref()) {
            Some(text) => {
                let per_chord = section.beats_per_chord.or(score.beats_per_chord).unwrap_or(beats_per_bar);
                let (line, length) = chord_line(text, beats_per_bar, per_chord).with_context(|| format!("section \"{}\"", section.name))?;
                loop_chords(&line, length, start, start + beats)
            }
            None => Vec::new(),
        };
        let key = match &section.key {
            Some(key) => Some(parse_key(key)?),
            None => song_key.clone(),
        };
        spans.push(Span { name: section.name.clone(), bars: section.bars, drums: section.drums.clone(), start, beats, into, energy, has_drums, harmony, key });
        start += beats;
    }
    Ok(Some(spans))
}

// How hard a section plays: energy 3 as written, 1 a little softer, 5 a little harder.
fn energy_scale(events: Vec<Event>, energy: f64) -> Vec<Event> {
    events.into_iter().map(|e| Event { velocity: 127f64.min(e.velocity * (0.88 + 0.04 * energy)), ..e }).collect()
}

// "stop": everything is silent for the last beat before the section (the gap before a drop).
fn stop_gaps(events: Vec<Event>, spans: &[Span]) -> Vec<Event> {
    let gaps: Vec<(f64, f64)> = spans.iter().filter(|s| s.into == "stop" && s.start > 0.0).map(|s| (s.start - 1.0, s.start)).collect();
    if gaps.is_empty() {
        return events;
    }
    events
        .into_iter()
        .filter(|e| !gaps.iter().any(|&(from, to)| e.beat >= from - 1e-6 && e.beat < to - 1e-6))
        .map(|e| match gaps.iter().find(|&&(from, _)| e.beat < from && e.beat + e.length > from) {
            Some(&(from, _)) => Event { length: from - e.beat, ..e },
            None => e,
        })
        .collect()
}

// A part as the arranger sees it.
#[derive(Debug, Clone)]
struct Plan {
    index: usize,
    part: Part,
    source: Source,
    role: Role,
    family: Family,
    name: String, // the stem's file name
    seed: f64,    // its own performance (from its id, or its instrument and how many came before)
}

// A small stable hash (FNV-1a) for seeds.
fn hash(text: &str) -> f64 {
    let mut h: u32 = 0x811c_9dc5;
    for b in text.bytes() {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    f64::from(h % 1_000_000)
}

fn plans(score: &Score) -> Result<Vec<Plan>> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut out = Vec::new();
    for (index, part) in score.tracks.iter().flatten().enumerate() {
        let source = instrument_source(part.instrument.as_ref()).with_context(|| format!("track {}", index + 1))?;
        let role = role_of(part, &source)?;
        let label = match &part.instrument {
            Some(NameOrNumber::Name(name)) => NOT_A_NAME.replace_all(name, "-").into_owned(),
            Some(NameOrNumber::Number(n)) => format!("instrument-{}", js(*n)),
            None => "instrument-0".to_string(),
        };
        let name = match &part.id {
            Some(id) => format!("{}-{}", index + 1, NOT_A_NAME.replace_all(id, "-")),
            None => format!("{}-{label}", index + 1),
        };
        let count = seen.entry(label.clone()).or_insert(0);
        let seed = hash(&part.id.clone().unwrap_or_else(|| format!("{label}#{count}")));
        *count += 1;
        out.push(Plan { index, part: part.clone(), source: source.clone(), family: family(&source), role, name, seed });
    }
    Ok(out)
}

// What a part played, on the grid: its notes, and the chords it played them over (for the pedal and swells).
#[derive(Debug, Clone)]
struct Played {
    plan: Plan,
    events: Vec<Event>,
    windows: Vec<ChordAt>,
}

// The whole arrangement on the grid.
struct Arranged {
    beats: f64,
    bars: f64,
    spans: Option<Vec<Span>>,
    parts: Vec<Played>,
    drums: Vec<Event>,
}

// A melody's notes placed from `from` (repeating every phrase length until `to`), with dynamics: the beat's weight
// (downbeat strongest, 16ths lightest), a rise to the phrase's high point and a softer last note, accents and @velocity.
fn place_phrase(phrase: &Phrase, from: f64, to: f64, origin: f64, beats_per_bar: f64, repeat: Option<f64>, family: Family) -> Vec<Event> {
    let mut events = Vec::new();
    if phrase.length <= 0.0 {
        return events;
    }
    let sustained = matches!(family, Family::Bowed | Family::Brass | Family::Ensemble | Family::Synth);
    // Phrases: notes joined without a rest of half a beat or more.
    let mut phrases: Vec<Vec<usize>> = Vec::new();
    for (k, tone) in phrase.tones.iter().enumerate() {
        let joined = k > 0 && {
            let before = &phrase.tones[k - 1];
            tone.beat - (before.beat + before.length) < 0.5 - 1e-9 && !phrase.rests.iter().any(|r| r.0 >= before.beat + before.length - 1e-9 && r.0 < tone.beat && r.1 >= 0.5)
        };
        if joined {
            phrases.last_mut().expect("a phrase").push(k);
        } else {
            phrases.push(vec![k]);
        }
    }
    let mut shape = vec![0.0; phrase.tones.len()];
    for group in &phrases {
        let top = group.iter().copied().max_by(|a, b| phrase.tones[*a].pitches[0].total_cmp(&phrase.tones[*b].pitches[0])).unwrap_or(group[0]);
        let peak = group.iter().position(|k| *k == top).unwrap_or(0) as f64;
        for (i, k) in group.iter().enumerate() {
            let distance = (i as f64 - peak).abs() / group.len().max(2) as f64;
            shape[*k] = 6.0 * (1.0 - distance);
        }
        if group.len() > 1 {
            let last = group[group.len() - 1];
            shape[last] -= if phrase.tones[last].length >= 2.0 { 4.0 } else { 9.0 };
        }
    }
    let times = repeat.map_or(f64::INFINITY, |r| r.max(1.0));
    let mut offset = from;
    let mut round = 0.0;
    while offset < to - 1e-6 && round < times {
        for (k, tone) in phrase.tones.iter().enumerate() {
            let beat = offset + tone.beat;
            if beat < from - 1e-6 || beat >= to - 1e-6 {
                continue;
            }
            let position = (beat - origin).rem_euclid(beats_per_bar);
            let weight = if position.abs() < 1e-6 {
                100.0
            } else if (position - beats_per_bar / 2.0).abs() < 1e-6 && beats_per_bar % 2.0 == 0.0 {
                94.0
            } else if position.fract().abs() < 1e-6 {
                88.0
            } else if (position.fract() - 0.5).abs() < 1e-6 {
                84.0
            } else {
                78.0
            };
            let mut velocity = tone.velocity.unwrap_or(weight + shape[k] + if tone.length >= 1.5 { 3.0 } else { 0.0 });
            if tone.accent {
                velocity += 14.0;
            }
            let held = if tone.staccato {
                0.5
            } else if tone.legato || sustained {
                1.0
            } else {
                0.92
            };
            let length = (tone.length * held).min(to - beat).max(0.05);
            for pitch in &tone.pitches {
                events.push(Event { beat, length, pitch: *pitch, velocity: velocity.clamp(1.0, 127.0) });
            }
        }
        offset += phrase.length;
        round += 1.0;
    }
    events
}

// Where in a 16th-note pattern a moment falls: steps count from the section's start; a pattern of whole bars is
// read bar by bar (a 3/4 bar uses the first 12 steps of each 16).
fn pattern_char(chars: &[char], beat: f64, origin: f64, beats_per_bar: f64) -> char {
    let step = ((beat - origin) / 0.25).round() as i64;
    let per_bar = (beats_per_bar * 4.0).round() as i64;
    let index = if chars.len().is_multiple_of(16) && per_bar != 16 && per_bar > 0 {
        let bar = step.div_euclid(per_bar);
        let within = step.rem_euclid(per_bar) % 16;
        (bar * 16 + within).rem_euclid(chars.len() as i64)
    } else {
        step.rem_euclid(chars.len() as i64)
    };
    chars[index as usize]
}

// The weight of a moment in the bar, added to a hit's velocity.
fn metric_accent(beat: f64, origin: f64, beats_per_bar: f64) -> f64 {
    let position = (beat - origin).rem_euclid(beats_per_bar);
    if position.abs() < 1e-6 {
        6.0
    } else if position.fract().abs() < 1e-6 {
        2.0
    } else if (position.fract() - 0.5).abs() < 1e-6 {
        -4.0
    } else {
        -7.0
    }
}

// Everything a harmony part needs to play a stretch of the song.
struct Comping<'a> {
    plan: &'a Plan,
    beats_per_bar: f64,
    tempo: f64,
    origin: f64,
    energy: f64,
    kicks: &'a [f64],
    lead: &'a [Event],
    has_bass: bool,
    key: Option<&'a Key>,
}

// A part's memory between chords: its last voicing and last bass note.
#[derive(Default)]
struct Hands {
    voicing: Vec<f64>,
    bass: Option<f64>,
    changes: usize,
}

// The register a part's chords sit in (lowest, highest) and its bass range.
fn part_range(plan: &Plan) -> (f64, f64) {
    let shift = |default: f64| plan.part.octave.map_or(0.0, |o| (o - default) * 12.0);
    match plan.role {
        Role::Bass => {
            let (low, high) = if matches!(plan.source, Source::Synth("808" | "sub")) { (24.0, 45.0) } else { (28f64.max(instrument_range(&plan.source).0), 50.0) };
            let s = shift(2.0);
            ((low + s).max(instrument_range(&plan.source).0), (high + s).max(low + s + 12.0))
        }
        Role::Pad => (48.0 + shift(4.0), 81.0 + shift(4.0)),
        _ => match plan.family {
            Family::Brass => (53.0 + shift(4.0), 77.0 + shift(4.0)),
            Family::Bowed | Family::Ensemble => (50.0 + shift(4.0), 79.0 + shift(4.0)),
            _ => (52.0 + shift(4.0), 79.0 + shift(4.0)),
        },
    }
}

// The voicing a part uses: as written, or what its role, instrument and pattern suggest.
fn part_voicing(plan: &Plan, pattern: &str, chord: &Chord) -> Result<Voicing> {
    if let Some(name) = plan.part.voicing.as_deref() {
        return VOICINGS.iter().find(|(n, _)| *n == name).map(|(_, v)| *v).ok_or_else(|| {
            anyhow!("Unknown voicing \"{name}\". Voicings: {}", VOICINGS.iter().map(|(n, _)| *n).collect::<Vec<_>>().join(", "))
        });
    }
    if chord.tones == [0, 7] {
        return Ok(Voicing::Power);
    }
    Ok(match (plan.role, plan.family) {
        (Role::Pad, _) => Voicing::Open,
        (_, Family::Guitar) if plan.source == Source::Pluck => Voicing::Power,
        (_, Family::Guitar) if pattern == "freddie-green" => Voicing::Shell,
        (_, Family::Guitar) => Voicing::Guitar,
        _ if ["charleston", "jazz-comp", "neo-soul"].contains(&pattern) => Voicing::Rootless,
        (_, Family::Bowed | Family::Ensemble) => Voicing::Open,
        _ => Voicing::Close,
    })
}

// The lowest melody note sounding between two beats, less a whole tone: the chords stay under it.
fn ceiling(lead: &[Event], from: f64, to: f64) -> Option<f64> {
    lead.iter().filter(|e| e.beat < to - 1e-6 && e.beat + e.length > from + 1e-6).map(|e| e.pitch).fold(None, |low: Option<f64>, p| Some(low.map_or(p, |l| l.min(p)))).map(|p| p - 2.0)
}

// The notes of a chord for this part at this moment (each chord voiced once, then kept while it sounds).
fn voiced(c: &Comping, hands: &mut Hands, window: &ChordAt, pattern: &str) -> Result<Vec<f64>> {
    let (low, high) = part_range(c.plan);
    let kind = part_voicing(c.plan, pattern, &window.chord)?;
    let size = match (c.plan.role, kind) {
        (_, Voicing::Shell) => 3,
        (Role::Pad, _) => 4 + usize::from(c.energy >= 4.0),
        _ => (4 + usize::from(c.energy >= 5.0)).saturating_sub(usize::from(c.energy <= 1.0)),
    };
    let roof = ceiling(c.lead, window.beat, window.beat + window.length).filter(|r| *r >= low + 10.0);
    let notes = voice_chord(&window.chord, kind, size, low, high, roof, &hands.voicing, c.has_bass);
    hands.voicing = notes.clone();
    Ok(notes)
}

// The bass note of a chord, near the part's last bass note.
fn bass_note(c: &Comping, hands: &Hands, class: i32) -> f64 {
    let (low, high) = part_range(c.plan);
    let near = hands.bass.unwrap_or((low + high) / 2.0 - 3.0);
    let mut best = low;
    let mut distance = f64::INFINITY;
    let mut n = low;
    while n <= high {
        if (n as i32).rem_euclid(12) == class.rem_euclid(12) && (n - near).abs() < distance {
            best = n;
            distance = (n - near).abs();
        }
        n += 1.0;
    }
    best
}

// A note leading into the next chord's bass: a step below (in the key) when it rises, above when it falls.
fn approach(c: &Comping, from: f64, target: f64) -> f64 {
    let up = target >= from;
    match c.key {
        Some(key) => {
            let step = key.step(target, if up { -1 } else { 1 });
            if (step - target).abs() <= 2.0 { step } else { target + if up { -1.0 } else { 1.0 } }
        }
        None => target + if up { -1.0 } else { 1.0 },
    }
}

// Play a part's chords between from and to: each chord window through the section's pattern.
fn play_harmony(c: &Comping, hands: &mut Hands, windows: &[ChordAt], rhythm: &str, from: f64, to: f64) -> Result<Vec<Event>> {
    let (name, kind, chars, gate) = pattern_for(rhythm, c.energy)?;
    let chars: Vec<char> = chars.chars().collect();
    let windows: Vec<ChordAt> = windows.iter().filter(|w| w.beat < to - 1e-6 && w.beat + w.length > from + 1e-6).cloned().collect();
    let mut events = Vec::new();
    if windows.is_empty() {
        return Ok(events);
    }
    let bass_role = c.plan.role == Role::Bass;
    // Pads: one long chord per chord, notes the chords share are held over instead of played again.
    if !bass_role && ["pad", "held", "swell"].contains(&name.as_str()) {
        let mut last: Vec<usize> = Vec::new();
        for w in &windows {
            let notes = voiced(c, hands, w, &name)?;
            let (start, end) = (w.beat.max(from), (w.beat + w.length).min(to));
            let mut now = Vec::new();
            for p in notes {
                match last.iter().find(|k| events.get(**k).is_some_and(|e: &Event| e.pitch == p && (e.beat + e.length - start).abs() < 1e-6)) {
                    Some(&k) => {
                        events[k].length = end - events[k].beat;
                        now.push(k);
                    }
                    None => {
                        events.push(Event { beat: start, length: end - start, pitch: p, velocity: 74.0 });
                        now.push(events.len() - 1);
                    }
                }
            }
            last = now;
        }
        return Ok(events);
    }
    if bass_role && name == "walking" {
        return Ok(walking(c, hands, &windows, from, to));
    }
    let locked = bass_role && ["lock", "bass", "808"].contains(&name.as_str()) && c.kicks.iter().any(|k| *k >= from - 1e-6 && *k < to - 1e-6);
    if locked {
        return Ok(lock_to_kick(c, hands, &windows, &name, from, to));
    }
    // Pattern hits: each hit holds through its "-" and is cut at the next chord, where a held note is played again
    // with the new chord; a hit just before a chord change that is held into it plays the new chord (a push).
    let steps = ((to - from) / 0.25).round() as i64;
    let mut cache: HashMap<usize, Vec<f64>> = HashMap::new();
    let mut s = 0;
    while s < steps {
        let t = from + s as f64 * 0.25;
        let ch = pattern_char(&chars, t, c.origin, c.beats_per_bar);
        s += 1;
        if ch == '-' || ch == '.' {
            continue;
        }
        let mut hold = 1;
        while s + hold - 1 < steps && pattern_char(&chars, t + hold as f64 * 0.25, c.origin, c.beats_per_bar) == '-' {
            hold += 1;
        }
        let end = (t + hold as f64 * 0.25).min(to);
        let Some(mut k) = chord_at(&windows, t) else { continue };
        // A push: within half a beat of the next chord and held into it.
        if let Some(next) = windows.get(k + 1)
            && next.beat - t <= 0.5 + 1e-6
            && end > next.beat + 0.01
        {
            k += 1;
        }
        let mut at = t;
        let mut first = true;
        while at < end - 1e-6 && k < windows.len() {
            let w = &windows[k];
            let stop = end.min(w.beat + w.length).max(at + 0.05);
            let length = (stop - at) * if first { gate } else { 1.0 };
            let accent = metric_accent(at, c.origin, c.beats_per_bar);
            let soft = if first { 0.0 } else { -12.0 };
            match kind {
                Kind::Bass => {
                    let root = bass_note(c, hands, w.chord.bass_class());
                    let tone = |interval: i32| bass_note(c, hands, w.chord.root + interval);
                    let pitch = match ch {
                        '5' => {
                            let fifth = tone(w.chord.fifth());
                            if fifth < root { fifth } else { (fifth).min(root + 7.0 + 12.0) }
                        }
                        '3' => tone(w.chord.third().unwrap_or(4)),
                        '7' => tone(w.chord.seventh().unwrap_or(10)),
                        '8' => {
                            let (_, high) = part_range(c.plan);
                            if root + 12.0 <= high + 2.0 { root + 12.0 } else { root }
                        }
                        'a' => match windows.get(k + 1) {
                            Some(next) => approach(c, root, bass_note(c, hands, next.chord.bass_class())),
                            None => tone(w.chord.fifth()),
                        },
                        _ => root,
                    };
                    if ch != 'a' {
                        hands.bass = Some(root);
                    }
                    let velocity = (if ch == 'X' { 104.0 } else { 94.0 }) + accent + soft;
                    events.push(Event { beat: at, length, pitch, velocity });
                }
                _ if bass_role => {
                    // A chord pattern on a bass part plays just the bass note (a pulsing synth bass, not triads).
                    let root = bass_note(c, hands, w.chord.bass_class());
                    hands.bass = Some(root);
                    events.push(Event { beat: at, length, pitch: root, velocity: 92.0 + accent + soft });
                }
                Kind::Strum => {
                    let notes = match cache.get(&k) {
                        Some(n) => n.clone(),
                        None => {
                            let n = voiced(c, hands, w, &name)?;
                            cache.insert(k, n.clone());
                            n
                        }
                    };
                    let string = |ms: f64| ms / 1000.0 * c.tempo / 60.0;
                    let (strings, spacing, velocity, length): (Vec<f64>, f64, f64, f64) = match ch {
                        'u' => (notes.iter().rev().take(4).copied().collect(), string(8.0), 70.0, length),
                        'm' => (notes.clone(), string(5.0), 44.0, length.min(0.1)),
                        _ => (notes.clone(), string(12.0), if ch == 'X' { 100.0 } else { 88.0 }, length),
                    };
                    for (i, p) in strings.iter().enumerate() {
                        let v = velocity + accent + soft - i as f64 * if ch == 'u' { 2.0 } else { 1.0 };
                        events.push(Event { beat: at + i as f64 * spacing, length: (length - i as f64 * spacing).max(0.05), pitch: *p, velocity: v });
                    }
                }
                Kind::Comp => {
                    let notes = match cache.get(&k) {
                        Some(n) => n.clone(),
                        None => {
                            let n = voiced(c, hands, w, &name)?;
                            cache.insert(k, n.clone());
                            n
                        }
                    };
                    if let Some(digit) = ch.to_digit(10) {
                        let index = (digit as usize).saturating_sub(1);
                        let pitch = notes[index % notes.len()] + 12.0 * (index / notes.len()) as f64;
                        let velocity = if accent > 0.0 { 82.0 } else { 72.0 };
                        events.push(Event { beat: at, length, pitch, velocity: velocity + soft });
                    } else {
                        let velocity = match ch {
                            'X' => 100.0,
                            'o' => 62.0,
                            _ => 86.0,
                        } + accent
                            + soft;
                        for p in &notes {
                            events.push(Event { beat: at, length, pitch: *p, velocity });
                        }
                    }
                }
            }
            at = w.beat + w.length;
            k += 1;
            first = false;
        }
    }
    // Every chord change is heard: a bass part plays the new root if nothing starts there.
    if bass_role {
        for w in &windows {
            let start = w.beat.max(from);
            if !events.iter().any(|e| (e.beat - start).abs() < 0.13) {
                for e in events.iter_mut().filter(|e| e.beat < start && e.beat + e.length > start) {
                    e.length = start - e.beat;
                }
                let root = bass_note(c, hands, w.chord.bass_class());
                let next = events.iter().filter(|e| e.beat > start).map(|e| e.beat).fold(to.min(w.beat + w.length), f64::min);
                events.push(Event { beat: start, length: (next - start) * 0.9, pitch: root, velocity: 90.0 });
            }
        }
    }
    hands.changes += windows.len();
    Ok(events)
}

// A bass that plays with the kick drum: a note on every kick (the root, an octave lift now and then), the root on
// every chord change, and on every other change a note on the last 8th that leads into the next chord.
fn lock_to_kick(c: &Comping, hands: &mut Hands, windows: &[ChordAt], name: &str, from: f64, to: f64) -> Vec<Event> {
    let eight08 = name == "808" || matches!(c.plan.source, Source::Synth("808"));
    let mut hits: Vec<f64> = c.kicks.iter().copied().filter(|k| *k >= from - 1e-6 && *k < to - 1e-6).collect();
    for w in windows {
        let start = w.beat.max(from);
        if !hits.iter().any(|k| (k - start).abs() < 0.13) {
            hits.push(start);
        }
    }
    hits.sort_by(f64::total_cmp);
    hits.dedup_by(|a, b| (*a - *b).abs() < 0.05);
    let mut events: Vec<Event> = Vec::new();
    for (n, &t) in hits.iter().enumerate() {
        let Some(k) = chord_at(windows, t) else { continue };
        let w = &windows[k];
        let next = hits.get(n + 1).copied().unwrap_or(to).min(to);
        let change = windows.get(k + 1).map(|nw| nw.beat);
        let mut end = match change {
            Some(change) if change < next => change,
            _ => next,
        };
        let root = bass_note(c, hands, w.chord.bass_class());
        hands.bass = Some(root);
        // A lift: the octave on the last kick of every second bar when the section is full on.
        let bar_end = c.origin + ((t - c.origin) / c.beats_per_bar).floor() * c.beats_per_bar + c.beats_per_bar;
        let last_in_bar = hits.get(n + 1).is_none_or(|h| *h >= bar_end - 1e-6);
        let bar = ((t - c.origin) / c.beats_per_bar).floor() as i64;
        let (_, high) = part_range(c.plan);
        let pitch = if c.energy >= 4.0 && last_in_bar && bar % 2 == 1 && t > bar_end - c.beats_per_bar + 0.1 && root + 12.0 <= high + 2.0 && !eight08 { root + 12.0 } else { root };
        let accent = metric_accent(t, c.origin, c.beats_per_bar);
        // The walk into the next chord: the last 8th before the change, when the kick leaves it free.
        let mut walk = None;
        if let (Some(change), Some(nw)) = (change, windows.get(k + 1))
            && c.energy >= 3.0
            && end >= change - 1e-6
            && change - t > 0.75
            && !hits.iter().any(|h| *h > change - 0.6 && *h < change - 1e-6)
            && hands.changes % 2 == 1
        {
            let target = bass_note(c, hands, nw.chord.bass_class());
            if (target - root).abs() > 2.0 {
                end = change - 0.5;
                walk = Some(Event { beat: change - 0.5, length: 0.42, pitch: approach(c, root, target), velocity: 80.0 });
            }
        }
        if change.is_some_and(|ch| ch <= next) {
            hands.changes += 1;
        }
        let length = if eight08 { end - t + if walk.is_none() && change.is_none_or(|ch| ch > next + 1e-6) { 0.03 } else { 0.0 } } else { (end - t) * 0.9 };
        events.push(Event { beat: t, length: length.max(0.1), pitch, velocity: 96.0 + accent });
        events.extend(walk);
    }
    events
}

// A walking bass: quarter notes, the root on the chord, chord tones and steps through it, and a half step into
// the next chord's root on its last beat (from above and below in turn).
fn walking(c: &Comping, hands: &mut Hands, windows: &[ChordAt], from: f64, to: f64) -> Vec<Event> {
    let mut events = Vec::new();
    for (k, w) in windows.iter().enumerate() {
        let start = w.beat.max(from);
        let end = (w.beat + w.length).min(to);
        let count = ((end - start) / 1.0).round().max(1.0) as usize;
        let root = bass_note(c, hands, w.chord.bass_class());
        let (low, high) = part_range(c.plan);
        let next = windows.get(k + 1).map(|n| bass_note(c, hands, n.chord.bass_class()));
        let third = f64::from(w.chord.third().unwrap_or(4));
        let fifth = f64::from(w.chord.fifth());
        let up = root + fifth + 3.0 <= high;
        let line: Vec<f64> = match count {
            1 => vec![root],
            2 => vec![root, root + if up { fifth } else { fifth - 12.0 }],
            3 => vec![root, root + if up { third } else { third - 12.0 }, root + if up { fifth } else { fifth - 12.0 }],
            _ => {
                let mut l = vec![root, root + if up { 2.0 } else { -1.0 }, root + if up { third } else { third - 12.0 }, root + if up { fifth } else { fifth - 12.0 }];
                let tones: Vec<f64> = w.chord.tones.iter().map(|t| root + f64::from(t % 12)).collect();
                while l.len() < count {
                    l.push(tones[l.len() % tones.len()]);
                }
                l
            }
        };
        for (i, pitch) in line.iter().enumerate() {
            let beat = start + i as f64;
            if beat >= end - 1e-6 {
                break;
            }
            let last = i + 1 == count;
            let pitch = match (last, next) {
                (true, Some(target)) if count > 1 => target + if k % 2 == 0 { -1.0 } else { 1.0 },
                _ => *pitch,
            };
            let pitch = pitch.clamp(low, high + 2.0);
            events.push(Event { beat, length: 0.92, pitch, velocity: if i == 0 { 92.0 } else { 82.0 } });
        }
        hands.bass = Some(root);
    }
    events
}

// ---------- Drums on the grid ----------

fn drum_sound(name: &str) -> Option<f64> {
    DRUM_SOUNDS.iter().find(|(n, _)| *n == name).map(|(_, note)| f64::from(*note))
}

// A drum sound's note number, for the names this file uses.
fn drum(name: &str) -> f64 {
    drum_sound(name).unwrap_or(0.0)
}

fn is_hat(pitch: f64) -> bool {
    ["hat", "pedalhat", "openhat", "ride", "shaker", "tambourine"].iter().any(|name| drum(name) == pitch)
}

fn is_backbeat(pitch: f64) -> bool {
    ["snare", "snare2", "clap", "rim"].iter().any(|name| drum(name) == pitch)
}

fn style(name: &str) -> Result<&'static DrumStyle> {
    DRUM_STYLES.iter().find(|(n, _, _)| *n == name).ok_or_else(|| {
        let styles: Vec<&str> = DRUM_STYLES.iter().map(|(n, _, _)| *n).collect();
        anyhow!("Unknown drum style \"{name}\". Styles: {}", styles.join(", "))
    })
}

// One drum part's hits over `bars` bars from `start`: each character a 16th (r: two 32nds, t: a triplet roll),
// hats lighter between the beats than on them.
fn pattern_hits(pattern: &[(String, String)], start: f64, bars: f64, beats_per_bar: f64) -> Result<Vec<Event>> {
    let mut events = Vec::new();
    for (name, steps) in pattern {
        let Some(note) = drum_sound(name) else {
            let names: Vec<&str> = DRUM_SOUNDS.iter().map(|(n, _)| *n).collect();
            bail!("Unknown drum \"{name}\". Drums: {}", names.join(", "));
        };
        let steps: Vec<char> = steps.chars().collect();
        if steps.is_empty() {
            continue;
        }
        let total = (bars * beats_per_bar * 4.0).round() as usize;
        for step in 0..total {
            let at = start + step as f64 / 4.0;
            let c = steps[step % steps.len()];
            let base = match c {
                'x' => 100.0,
                'X' => 122.0,
                'o' => 62.0,
                'r' => 92.0,
                't' => 88.0,
                d if d.is_ascii_digit() && d != '0' => 14.0 * f64::from(d.to_digit(10).unwrap_or(7)),
                _ => continue,
            };
            // Hats lean on the beat: full on it, a little less on the 8th between, lightest on the 16ths.
            let position = (step % 4) as f64;
            let shaped = if is_hat(note) && c == 'x' {
                base * if position == 0.0 {
                    1.0
                } else if position == 2.0 {
                    0.82
                } else {
                    0.68
                }
            } else {
                base
            };
            match c {
                'r' => {
                    events.push(Event { beat: at, length: 0.125, pitch: note, velocity: shaped });
                    events.push(Event { beat: at + 0.125, length: 0.125, pitch: note, velocity: shaped * 0.78 });
                }
                't' => {
                    for (i, v) in [1.0, 0.72, 0.84].iter().enumerate() {
                        events.push(Event { beat: at + i as f64 / 12.0, length: 1.0 / 12.0, pitch: note, velocity: shaped * v });
                    }
                }
                _ => events.push(Event { beat: at, length: 0.25, pitch: note, velocity: shaped }),
            }
        }
    }
    Ok(events)
}

// The drum pattern for a section: its own style or pattern, else the score's.
fn section_pattern(score: &Score, span_drums: Option<&SectionDrums>) -> Result<(Vec<(String, String)>, String)> {
    let drums = score.drums.clone().unwrap_or_default();
    let named = |name: &str| -> Result<(Vec<(String, String)>, String)> {
        let (style_name, _, groove) = style(name)?;
        Ok((groove.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(), style_name.to_string()))
    };
    match span_drums {
        Some(SectionDrums::Style(name)) => named(name),
        Some(SectionDrums::Pattern(pattern)) => Ok((pattern.iter().map(|(k, v)| (k.clone(), v.clone())).collect(), String::new())),
        Some(SectionDrums::Off(true)) => Ok((Vec::new(), String::new())),
        _ => match &drums.pattern {
            Some(pattern) => Ok((pattern.iter().map(|(k, v)| (k.clone(), v.clone())).collect(), String::new())),
            None => named(drums.style.as_deref().unwrap_or("rock")),
        },
    }
}

// A drummer's phrasing over a section: lighter hats when it is quiet, a ride and open-hat lifts when it is full,
// a small fill or kick push at the end of every 4 bars and a bigger one every 8, a crash on each 8-bar phrase,
// and soft ghost notes before the backbeat. Seeded, so the same score plays the same.
#[allow(clippy::too_many_arguments)]
fn phrase_drums(mut events: Vec<Event>, start: f64, bars: f64, beats_per_bar: f64, energy: f64, style_name: &str, fills: bool, ghosts: bool, seed: f64) -> Vec<Event> {
    let mut random = Random::new(seed);
    let end = start + bars * beats_per_bar;
    let has = |events: &[Event], name: &str| events.iter().any(|e| e.pitch == drum(name));
    // Quiet: no ghosts, no open hats, hats on 8ths only.
    if energy <= 2.0 {
        events.retain(|e| !(e.pitch == drum("openhat") || (is_hat(e.pitch) && e.velocity < 63.0 && e.pitch != drum("shaker"))));
        events.retain(|e| !(e.pitch == drum("hat") && ((e.beat - start) * 2.0).fract().abs() > 1e-6));
    }
    // Full on: rock-type grooves move the hat to the ride.
    if energy >= 5.0 && ["rock", "pop", "halftime", "country", "disco", "synthwave", "ballad"].contains(&style_name) {
        for e in events.iter_mut().filter(|e| e.pitch == drum("hat")) {
            e.pitch = drum("ride");
            e.velocity *= 0.9;
        }
    }
    if !fills || bars < 4.0 {
        return events;
    }
    let hat_like = has(&events, "hat") || has(&events, "ride");
    for bar in 0..bars as usize {
        let bar_start = start + bar as f64 * beats_per_bar;
        let last_beat = bar_start + beats_per_bar - 1.0;
        let phrase_end = (bar + 1) % 4 == 0 && bar + 1 < bars as usize;
        if bar > 0 && bar % 8 == 0 && energy >= 4.0 {
            events.push(Event { beat: bar_start, length: 1.0, pitch: drum("crash"), velocity: 96.0 });
        }
        if !phrase_end {
            continue;
        }
        if (bar + 1) % 8 == 0 && energy >= 3.0 {
            // The 8-bar fill: the last beat cleared (the kick on the beat stays) and played on the snare and toms.
            events.retain(|e| e.beat < last_beat - 1e-6 || e.beat >= last_beat + 1.0 - 1e-6 || (e.pitch == drum("kick") && (e.beat - last_beat).abs() < 1e-6));
            let shapes: [&[(&str, f64)]; 3] = [
                &[("snare", 70.0), ("snare", 80.0), ("snare", 92.0), ("snare", 104.0)],
                &[("snare", 78.0), ("hightom", 88.0), ("midtom", 94.0), ("lowtom", 102.0)],
                &[("snare", 74.0), ("snare", 84.0), ("lowtom", 96.0), ("lowtom", 104.0)],
            ];
            let shape = shapes[(random.next() * 3.0) as usize % 3];
            for (i, (name, velocity)) in shape.iter().enumerate() {
                events.push(Event { beat: last_beat + i as f64 * 0.25, length: 0.25, pitch: drum(name), velocity: *velocity * (0.9 + 0.03 * energy) });
            }
        } else {
            // The 4-bar push: a kick on the last 8th, or a two-16th snare pickup; an open hat lifts into the next phrase.
            if random.next() < 0.5 {
                events.push(Event { beat: last_beat + 0.5, length: 0.25, pitch: drum("kick"), velocity: 88.0 });
            } else {
                events.push(Event { beat: last_beat + 0.5, length: 0.25, pitch: drum("snare"), velocity: 58.0 });
                events.push(Event { beat: last_beat + 0.75, length: 0.25, pitch: drum("snare"), velocity: 74.0 });
            }
            if hat_like && energy >= 3.0 && !has(&events, "openhat") {
                events.retain(|e| !(is_hat(e.pitch) && (e.beat - (last_beat + 0.5)).abs() < 1e-6));
                events.push(Event { beat: last_beat + 0.5, length: 0.5, pitch: drum("openhat"), velocity: 84.0 });
            }
        }
    }
    // Ghost notes: a soft snare a 16th before some backbeats.
    if ghosts && energy >= 2.0 && events.iter().any(|e| e.pitch == drum("snare") && e.velocity >= 100.0) {
        let backbeats: Vec<f64> = events.iter().filter(|e| e.pitch == drum("snare") && e.velocity >= 100.0).map(|e| e.beat).collect();
        for beat in backbeats {
            if random.next() < 0.3 {
                let at = beat - 0.25;
                if at >= start && !events.iter().any(|e| e.pitch == drum("snare") && (e.beat - at).abs() < 0.01) {
                    events.push(Event { beat: at, length: 0.25, pitch: drum("snare"), velocity: 30.0 + random.next() * 14.0 });
                }
            }
        }
    }
    events.retain(|e| e.beat < end - 1e-6);
    events
}

// The drums over the song on the grid: each section's groove and phrasing, a crash at each new section, and the
// fills, builds and stops between them.
fn drum_grid(score: &Score, spans: Option<&[Span]>, total_bars: f64) -> Result<Vec<Event>> {
    let beats_per_bar = score.beats_per_bar.unwrap_or(4.0);
    let seed = score.seed.unwrap_or(1.0) * 101.0 + 99.0;
    let feel = score.feel.unwrap_or(Feel::Natural);
    let ghosts = !matches!(feel, Feel::Exact | Feel::Tight);
    let fills = score.drums.as_ref().and_then(|d| d.fills) != Some(false);
    let Some(spans) = spans else {
        let Some(drums) = &score.drums else { return Ok(Vec::new()) };
        let (pattern, style_name) = section_pattern(score, None)?;
        let start = drums.start.unwrap_or(0.0);
        let bars = drums.bars.unwrap_or_else(|| 1f64.max(total_bars - (start / beats_per_bar).floor()));
        let mut events = phrase_drums(pattern_hits(&pattern, start, bars, beats_per_bar)?, start, bars, beats_per_bar, 3.0, &style_name, fills, ghosts, seed);
        if drums.crash != Some(false) {
            events.push(Event { beat: start, length: 1.0, pitch: drum("crash"), velocity: 105.0 });
        }
        return Ok(events);
    };
    let mut events: Vec<Event> = Vec::new();
    let hit = |events: &mut Vec<Event>, beat: f64, name: &str, velocity: f64| events.push(Event { beat, length: 0.25, pitch: drum(name), velocity });
    // Clear a stretch of the groove for a fill (keep_kick: the kick on the beat stays).
    let clear = |events: &mut Vec<Event>, from: f64, to: f64, keep_kick: bool| {
        events.retain(|e| e.beat < from - 1e-6 || e.beat >= to - 1e-6 || (keep_kick && e.pitch == drum("kick") && e.beat % 1.0 == 0.0));
    };
    for (k, span) in spans.iter().enumerate() {
        if !span.has_drums {
            continue;
        }
        let (pattern, style_name) = section_pattern(score, span.drums.as_ref())?;
        let here = pattern_hits(&pattern, span.start, span.bars, beats_per_bar)?;
        let here = phrase_drums(here, span.start, span.bars, beats_per_bar, span.energy, &style_name, fills, ghosts, seed + k as f64 * 13.0);
        events.extend(energy_scale(here, span.energy));
        if span.start > 0.0 || score.drums.as_ref().and_then(|d| d.crash) != Some(false) {
            hit(&mut events, span.start, "crash", 127f64.min(90.0 + 6.0 * span.energy));
        }
    }
    for (k, span) in spans.iter().enumerate() {
        let Some(before) = k.checked_sub(1).map(|b| &spans[b]) else { continue };
        if !before.has_drums {
            continue;
        }
        let end = span.start;
        if span.into == "fill" {
            if span.energy > before.energy {
                // Going up: a two-beat fill down the toms.
                clear(&mut events, end - 2.0, end, true);
                for (i, name) in ["hightom", "hightom", "midtom", "midtom", "lowtom", "lowtom", "snare", "snare"].iter().enumerate() {
                    hit(&mut events, end - 2.0 + i as f64 / 4.0, name, 88.0 + i as f64 * 4.0);
                }
            } else {
                // Otherwise: four snare 16ths, getting louder.
                clear(&mut events, end - 1.0, end, true);
                for (i, velocity) in [72.0, 84.0, 96.0, 110.0].iter().enumerate() {
                    hit(&mut events, end - 1.0 + i as f64 / 4.0, "snare", *velocity);
                }
            }
        }
        if span.into == "build" {
            // A snare roll over the last bar, 8ths then 16ths, louder and louder; the kick drops out (the pre-drop).
            let from = end - beats_per_bar;
            clear(&mut events, from, end, false);
            let mut at = from;
            while at < end - 1e-6 {
                hit(&mut events, at, "snare", 50.0 + (70.0 * (at - from)) / beats_per_bar);
                at += if at < end - beats_per_bar / 2.0 { 0.5 } else { 0.25 };
            }
        }
    }
    Ok(stop_gaps(events, spans))
}


// The material a part plays in one stretch: melody, exact notes, its own chords, or the song's harmony.
#[allow(clippy::too_many_arguments)]
fn arrange_part(score: &Score, plan: &Plan, span: Option<&Span>, from: f64, to: f64, c: &Comping, hands: &mut Hands, windows: &mut Vec<ChordAt>) -> Result<Vec<Event>> {
    let part = &plan.part;
    let beats_per_bar = c.beats_per_bar;
    let section = span.map(|s| s.name.as_str());
    let repeat = if span.is_some() { None } else { Some(part.repeat.unwrap_or(1.0)) };
    let motifs = score.motifs.clone().unwrap_or_default();
    let key = span.and_then(|s| s.key.clone()).or(score.key.as_deref().map(parse_key).transpose()?);
    let mut events = Vec::new();
    if let Some(melody) = part.melody.as_ref().and_then(|m| m.get(section)).filter(|m| !m.trim().is_empty()) {
        let phrase = parse_melody(melody, &motifs, key.as_ref(), 0).with_context(|| format!("track {} melody", plan.index + 1))?;
        let pickup = part.pickup.unwrap_or(0.0);
        events.extend(place_phrase(&phrase, from - pickup, to - pickup, c.origin, beats_per_bar, repeat, plan.family));
    }
    if let Some(notes) = part.notes.as_ref().filter(|n| !n.is_empty()) {
        let mut one: Vec<Event> = Vec::new();
        for note in notes {
            one.push(Event { beat: note.beat(), length: note.length(), pitch: pitch_number(note.pitch())?, velocity: note.velocity().unwrap_or(90.0) });
        }
        let longest = one.iter().map(|e| e.beat + e.length).fold(0f64, f64::max);
        let length = part.length.unwrap_or_else(|| 1f64.max((longest / beats_per_bar - 1e-6).ceil()) * beats_per_bar);
        let times = repeat.unwrap_or(f64::INFINITY);
        let mut offset = from;
        let mut round = 0.0;
        while offset < to - 1e-6 && round < times {
            for e in &one {
                let beat = offset + e.beat;
                if beat < to - 1e-6 {
                    events.push(Event { beat, length: e.length.min(to - beat), ..*e });
                }
            }
            offset += length;
            round += 1.0;
        }
    }
    // Chords: the part's own (looping), else the section's harmony, played with the part's rhythm.
    let plays_chords = part.chords.is_some() || part.rhythm.is_some() || (part.melody.is_none() && part.notes.is_none());
    if plays_chords {
        let own = part.chords.as_ref().and_then(|ch| ch.get(section)).filter(|ch| !ch.trim().is_empty());
        let here: Vec<ChordAt> = match own {
            Some(text) => {
                let (line, length) = chord_line(text, beats_per_bar, part.beats_per_chord.unwrap_or(beats_per_bar)).with_context(|| format!("track {}", plan.index + 1))?;
                match repeat {
                    Some(times) => loop_chords(&line, length, from, from + length * times.max(1.0)),
                    None => loop_chords(&line, length, from, to),
                }
            }
            None if part.chords.is_some() => Vec::new(), // the part rests in this section
            None => match span {
                Some(span) => span.harmony.iter().filter(|w| w.beat + w.length > from + 1e-6 && w.beat < to - 1e-6).cloned().collect(),
                None => match score.chords.as_deref() {
                    Some(text) => {
                        let (line, length) = chord_line(text, beats_per_bar, score.beats_per_chord.unwrap_or(beats_per_bar))?;
                        loop_chords(&line, length, from, to)
                    }
                    None => Vec::new(),
                },
            },
        };
        if here.is_empty() && own.is_none() && part.chords.is_none() && part.melody.is_none() && part.notes.is_none() {
            bail!(
                "Track {} has a rhythm but no chords to play: give the score (or the section) \"chords\", e.g. \"chords\": \"Am F C G\", or give the track its own.",
                plan.index + 1
            );
        }
        if !here.is_empty() {
            let default = if plan.role == Role::Bass { "lock" } else { "pad" };
            let rhythm = part.rhythm.as_ref().and_then(|r| r.get(section)).map(String::as_str).unwrap_or(default);
            let end = here.iter().map(|w| w.beat + w.length).fold(from, f64::max).min(to);
            events.extend(play_harmony(c, hands, &here, rhythm, from, end)?);
            windows.extend(here);
        }
    }
    Ok(events)
}

// Arrange the whole score on the grid: the drums first (the bass locks to the kick), then the melodies (the chords
// stay under them), then everything that plays the harmony.
fn arrange(score: &Score) -> Result<Arranged> {
    let tempo = score.tempo.unwrap_or(120.0);
    if tempo.is_nan() || tempo <= 0.0 {
        bail!("\"tempo\" is beats per minute, e.g. 96.");
    }
    let beats_per_bar = score.beats_per_bar.unwrap_or(4.0);
    let spans = arrangement(score)?;
    let plans = plans(score)?;
    let has_bass = plans.iter().any(|p| p.role == Role::Bass);
    for plan in &plans {
        if let (Some(names), Some(spans)) = (&plan.part.sections, &spans) {
            let all: Vec<&str> = spans.iter().map(|s| s.name.as_str()).collect();
            for name in names {
                if !all.contains(&name.as_str()) {
                    bail!("A part plays in section \"{name}\", but the sections are: {}", all.join(", "));
                }
            }
        }
    }
    // The song's length: its sections, its "bars", or its longest part.
    let beats = match (&spans, score.bars) {
        (Some(spans), _) => spans.iter().map(|s| s.beats).sum(),
        (None, Some(bars)) => bars * beats_per_bar,
        (None, None) => {
            let mut longest = 0f64;
            for plan in &plans {
                longest = longest.max(material_end(score, plan)?);
            }
            1f64.max((longest / beats_per_bar - 1e-6).ceil()) * beats_per_bar
        }
    };
    let bars = score.bars.unwrap_or((beats / beats_per_bar).ceil()).max((beats / beats_per_bar).ceil());
    let drums = drum_grid(score, spans.as_deref(), bars)?;
    let kicks: Vec<f64> = drums.iter().filter(|e| e.pitch == drum("kick") || e.pitch == drum("kick2")).map(|e| e.beat).collect();
    // Melodies first, then the parts that play chords under them.
    let mut order: Vec<usize> = (0..plans.len()).collect();
    order.sort_by_key(|k| usize::from(!matches!(plans[*k].role, Role::Lead | Role::Counter)));
    let mut played: Vec<Option<Played>> = vec![None; plans.len()];
    let mut lead: Vec<Event> = Vec::new();
    for k in order {
        let plan = &plans[k];
        let mut hands = Hands::default();
        let mut events = Vec::new();
        let mut windows = Vec::new();
        let stretches: Vec<(Option<&Span>, f64, f64, f64)> = match &spans {
            Some(spans) => spans
                .iter()
                .filter(|s| plan.part.sections.as_ref().is_none_or(|names| names.contains(&s.name)))
                .map(|s| (Some(s), s.start + plan.part.start.unwrap_or(0.0), s.start + s.beats, s.energy))
                .collect(),
            None => vec![(None, plan.part.start.unwrap_or(0.0), beats, 3.0)],
        };
        for (span, from, to, energy) in stretches {
            let key = span.and_then(|s| s.key.clone()).or(score.key.as_deref().map(parse_key).transpose()?);
            let c = Comping {
                plan,
                beats_per_bar,
                tempo,
                origin: span.map_or(0.0, |s| s.start),
                energy,
                kicks: &kicks,
                lead: &lead,
                has_bass,
                key: key.as_ref(),
            };
            let here = arrange_part(score, plan, span, from, to, &c, &mut hands, &mut windows)?;
            events.extend(energy_scale(here, energy));
        }
        if let Some(spans) = &spans {
            events = stop_gaps(events, spans);
        }
        events.sort_by(|a, b| a.beat.total_cmp(&b.beat).then(a.pitch.total_cmp(&b.pitch)));
        if matches!(plan.role, Role::Lead | Role::Counter) && plan.part.volume != Some(0.0) {
            lead.extend(events.iter().copied().filter(|_| plan.role == Role::Lead));
        }
        played[k] = Some(Played { plan: plan.clone(), events, windows });
    }
    Ok(Arranged { beats, bars, spans, parts: played.into_iter().flatten().collect(), drums })
}

// Where a part's material ends when the score has no sections (start + its length × repeat).
fn material_end(score: &Score, plan: &Plan) -> Result<f64> {
    let part = &plan.part;
    let beats_per_bar = score.beats_per_bar.unwrap_or(4.0);
    let start = part.start.unwrap_or(0.0);
    let repeat = part.repeat.unwrap_or(1.0).max(1.0);
    let motifs = score.motifs.clone().unwrap_or_default();
    let key = score.key.as_deref().map(parse_key).transpose()?;
    let mut end = start;
    if let Some(melody) = part.melody.as_ref().and_then(|m| m.get(None)) {
        end = end.max(start + parse_melody(melody, &motifs, key.as_ref(), 0)?.length * repeat - part.pickup.unwrap_or(0.0));
    }
    if let Some(notes) = &part.notes {
        let longest = notes.iter().map(|n| n.beat() + n.length()).fold(0f64, f64::max);
        let length = part.length.unwrap_or_else(|| 1f64.max((longest / beats_per_bar - 1e-6).ceil()) * beats_per_bar);
        end = end.max(start + length * (repeat - 1.0) + longest);
    }
    if let Some(chords) = part.chords.as_ref().and_then(|c| c.get(None)) {
        end = end.max(start + chord_line(chords, beats_per_bar, part.beats_per_chord.unwrap_or(beats_per_bar))?.1 * repeat);
    } else if part.rhythm.is_some()
        && part.melody.is_none()
        && part.notes.is_none()
        && let Some(chords) = score.chords.as_deref()
    {
        end = end.max(start + chord_line(chords, beats_per_bar, score.beats_per_chord.unwrap_or(beats_per_bar))?.1 * repeat);
    }
    Ok(end)
}

// Section start times for the result (so a movie can cut on them).
#[derive(Debug, Clone, Serialize)]
struct SectionTime {
    name: String,
    start: f64,
    bars: f64,
}

fn section_times(score: &Score) -> Result<Option<Vec<SectionTime>>> {
    let tempo = score.tempo.unwrap_or(120.0);
    Ok(arrangement(score)?.map(|spans| spans.into_iter().map(|s| SectionTime { name: s.name, start: round_to((s.start * 60.0) / tempo, 3), bars: s.bars }).collect()))
}

// ---------- Performance: playing like people play ----------

// Seeded random numbers for sounds (pluck strings, risers, the reverb): the same score sounds the same every time.
struct Noise(u64);

impl Noise {
    fn new(seed: f64) -> Noise {
        Noise(((seed.abs() * 7919.0) as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    // A number from 0 up to (not including) 1.
    fn next(&mut self) -> f64 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f64 / (1u64 << 53) as f64
    }
    fn signed(&mut self) -> f64 {
        self.next() * 2.0 - 1.0
    }
}

// A repeatable random number generator (mulberry32): the same seed gives the same "performance" every time.
struct Random(u32);

impl Random {
    fn new(seed: f64) -> Random {
        let whole = if seed.is_finite() { seed.trunc().rem_euclid(4_294_967_296.0) as u32 } else { 0 };
        Random(if whole == 0 { 1 } else { whole })
    }
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x6d2b_79f5);
        let mut t = self.0;
        t = (t ^ (t >> 15)).wrapping_mul(t | 1);
        t ^= t.wrapping_add((t ^ (t >> 7)).wrapping_mul(t | 61));
        f64::from(t ^ (t >> 14)) / 4_294_967_296.0
    }
    // A bell curve (most values near 0, a few further out), spread `spread`.
    fn bell(&mut self, spread: f64) -> f64 {
        let a = self.next();
        let b = self.next();
        spread * (-2.0 * (a + 1e-12).ln()).sqrt() * (2.0 * std::f64::consts::PI * b).cos()
    }
}

struct Playing {
    tempo: f64,
    feel: Feel,
    swing: f64,
    swing_note: u32,
    seed: f64,
    role: Option<Role>, // None: the drums
}

// Where a player sits against the beat (ms, + = behind), by feel: a consistent pocket, not random error.
fn pocket(feel: Feel, role: Option<Role>, pitch: f64) -> f64 {
    let drums = role.is_none();
    let (snare, hats, bass, keys, lead) = match feel {
        Feel::Laidback => (14.0, 4.0, 8.0, 10.0, 6.0),
        Feel::Loose => (8.0, 2.0, 4.0, 6.0, 4.0),
        Feel::Natural => (4.0, 0.0, 2.0, 3.0, 2.0),
        Feel::Tight => (1.0, 0.0, 0.0, 0.0, 0.0),
        Feel::Pushed => (-1.0, -5.0, -2.0, -3.0, -2.0),
        Feel::Exact => (0.0, 0.0, 0.0, 0.0, 0.0),
    };
    if drums {
        if is_backbeat(pitch) {
            snare
        } else if is_hat(pitch) {
            hats
        } else {
            0.0
        }
    } else {
        match role {
            Some(Role::Bass) => bass,
            Some(Role::Lead | Role::Counter) => lead,
            _ => keys,
        }
    }
}

// Play notes like a person: swing, a steady pocket for each player (the snare and keys behind in a laid-back
// groove, the hats ahead in a pushed one), a slow drift that wanders and comes back, a hair of jitter, and a little
// unevenness in velocity. The notes of a chord move as one hand. The same seed plays the same way.
fn humanize(events: Vec<Event>, o: &Playing) -> Result<Vec<Event>> {
    let amount = feel_amount(o.feel);
    let swing = o.swing;
    if !(0.5..=0.75).contains(&swing) {
        bail!("swing is from 0.5 (straight) to 0.75 (hard shuffle); 0.58 is a light swing.");
    }
    let mut random = Random::new(o.seed);
    let beats = |ms: f64| (ms / 1000.0) * (o.tempo / 60.0);
    let step = if o.swing_note == 16 { 0.5 } else { 1.0 }; // the swing pair: two 16ths (half a beat) or two 8ths (a beat)
    let shift = (swing - 0.5) * step;
    let drift_size = match o.feel {
        Feel::Loose => 3.5,
        Feel::Laidback => 2.5,
        Feel::Tight => 0.8,
        Feel::Exact => 0.0,
        _ => 2.0,
    };
    let mut drift = 0.0;
    let mut hands: HashMap<i64, f64> = HashMap::new();
    let mut played = Vec::with_capacity(events.len());
    let mut sorted = events;
    sorted.sort_by(|a, b| a.beat.total_cmp(&b.beat));
    for e in sorted {
        let mut beat = e.beat;
        let mut length = e.length;
        // Swing: the second note of each pair comes later; the first one is held up to it.
        let late = (((beat - step / 2.0) % step) + step) % step;
        if swing > 0.5 {
            if late < 0.15 * step || late > step - 0.01 {
                beat += shift;
                length = (length - shift).max(0.05);
            } else if (beat % step).abs() < 1e-6 && (length - step / 2.0).abs() < 0.05 {
                length += shift;
            }
        }
        let mut velocity = e.velocity;
        if amount > 0.0 {
            let drums = o.role.is_none();
            let kick = drums && (e.pitch == drum("kick") || e.pitch == drum("kick2"));
            let slot = ((e.beat + 0.03) * 8.0).floor() as i64;
            let hand = *hands.entry(slot).or_insert_with(|| {
                drift = 0.92 * drift + random.bell(drift_size * 0.39);
                drift + random.bell(if kick { 0.5 } else if drums { 1.0 } else { 1.5 } * amount.min(1.5))
            });
            beat += beats(pocket(o.feel, o.role, e.pitch) + hand + if drums { 0.0 } else { random.bell(0.4) });
            velocity += random.bell(if drums { 2.5 } else { 3.0 } * amount.min(1.5));
        }
        played.push(Event { beat: beat.max(0.0), length, velocity: velocity.clamp(1.0, 127.0), ..e });
    }
    Ok(played)
}

// ---------- Expression: what a player does between the notes ----------

// A controller change at a beat (MIDI CC number, value 0-127).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Control {
    beat: f64,
    number: u8,
    value: f64,
}

// Line `from` → `to` between two beats as controller steps (every 16th).
fn ramp(out: &mut Vec<Control>, number: u8, at: f64, until: f64, from: f64, to: f64) {
    let steps = ((until - at) / 0.125).ceil().max(1.0) as usize;
    for s in 0..=steps {
        let t = s as f64 / steps as f64;
        out.push(Control { beat: at + (until - at) * t, number, value: from + (to - from) * t });
    }
}

// How a part breathes: strings, winds, brass and pads swell into long notes and taper at the end of a phrase
// (CC11), solo strings and winds add vibrato a moment into a held note (CC1), pianos use the sustain pedal,
// changed just after each chord (CC64), and sustained lead lines play legato (each note into the next).
fn expression(played: &Played, events: &mut [Event], tempo: f64) -> Vec<Control> {
    let plan = &played.plan;
    let mut out = Vec::new();
    let beats = |seconds: f64| seconds * tempo / 60.0;
    let sustained = matches!(plan.family, Family::Bowed | Family::Ensemble | Family::Brass) || (plan.family == Family::Synth && matches!(plan.source, Source::Program(_)));
    let melodic = matches!(plan.role, Role::Lead | Role::Counter);
    events.sort_by(|a, b| a.beat.total_cmp(&b.beat));
    if (sustained || matches!(plan.source, Source::Synth("lead"))) && melodic {
        // Legato: each note runs a hair into the next (not into a rest or the same note again); a mono synth lead
        // glides there.
        for k in 0..events.len().saturating_sub(1) {
            let next = events[k + 1];
            let gap = next.beat - (events[k].beat + events[k].length);
            if gap < 0.3 && gap > -0.01 && next.pitch != events[k].pitch && next.beat > events[k].beat + 0.01 {
                events[k].length = next.beat - events[k].beat + beats(0.015);
            }
        }
    }
    if sustained {
        // Swells: into each long note, and a taper before each rest.
        out.push(Control { beat: 0.0, number: 11, value: 96.0 });
        let pad = plan.role == Role::Pad;
        // A "swell" pad breathes in on every chord; other pads only lean in; a line swells into its long notes.
        let swells = plan.part.rhythm.as_ref().is_some_and(|r| r.values().iter().any(|v| v.as_str() == "swell"));
        let from = if swells { 62.0 } else if pad { 86.0 } else { 74.0 };
        for (k, e) in events.iter().enumerate() {
            if k > 0 && (events[k - 1].beat - e.beat).abs() < 0.02 {
                continue; // the same chord
            }
            let peak = (78.0 + e.velocity * 0.28).min(118.0);
            if e.length >= 1.0 {
                let rise = (e.length * 0.4).min(if pad { 1.5 } else { 0.6 });
                ramp(&mut out, 11, e.beat, e.beat + rise, from, peak);
                let end = e.beat + e.length;
                let rest_after = events.iter().find(|n| n.beat > e.beat + 0.02).is_none_or(|n| n.beat - end > 0.4);
                if rest_after && e.length > 1.5 {
                    ramp(&mut out, 11, end - (e.length * 0.3).min(1.0), end, peak, peak - 22.0);
                }
            } else {
                out.push(Control { beat: e.beat, number: 11, value: peak - 6.0 });
            }
        }
    }
    if melodic && matches!(plan.family, Family::Bowed | Family::Brass) {
        // Vibrato: in after a quarter of a second on held notes, gone at the next note.
        out.push(Control { beat: 0.0, number: 1, value: 0.0 });
        for e in events.iter() {
            out.push(Control { beat: e.beat, number: 1, value: 0.0 });
            let start = e.beat + beats(0.25);
            if e.length >= beats(0.45) {
                ramp(&mut out, 1, start, (start + beats(0.4)).min(e.beat + e.length), 0.0, 48.0);
            }
        }
    }
    // Pedalled patterns: held and flowing ones, not stabs, pulses, skanks or jazz comping (those are played dry).
    const PEDALLED: &[&str] = &["pad", "held", "swell", "block", "pop-piano", "ballad", "arp", "ostinato", "tremolo", "lofi-stabs", "neo-soul", "gospel", "picking"];
    let pedalled = plan.part.rhythm.as_ref().is_none_or(|r| r.values().iter().all(|v| PEDALLED.contains(&v.as_str())));
    if plan.family == Family::Piano && pedalled && matches!(plan.role, Role::Chords | Role::Pad) && !played.windows.is_empty() {
        // The sustain pedal: up just before each chord, down just after it starts (legato pedalling).
        out.push(Control { beat: 0.0, number: 64, value: 0.0 });
        for w in &played.windows {
            out.push(Control { beat: (w.beat - 0.04).max(0.0), number: 64, value: 0.0 });
            out.push(Control { beat: w.beat + 0.06, number: 64, value: 100.0 });
            out.push(Control { beat: w.beat + w.length - 0.04, number: 64, value: 0.0 });
        }
    }
    out.sort_by(|a, b| a.beat.total_cmp(&b.beat));
    out
}

// ---------- Instrument sounds (SoundFont) ----------

/// The instrument sounds a score plays with: "generaluser" (default), "musescore", or the path of any .sf2/.sf3.
pub const SOUND_BANKS: &[(&str, &str)] = &[("generaluser", "GeneralUser-GS.sf2"), ("musescore", "MuseScore_General.sf3")];

// joEdit's sample rate (the same as sound's).
const RATE: u32 = sound::RATE;

// The SoundFont file for a score's "sounds": "generaluser" (GeneralUser GS, default), "musescore" (MuseScore General:
// fuller orchestra, piano and drums) or the path of any SoundFont (.sf2 or .sf3) you have.
fn soundfont(sounds: Option<&str>) -> Result<String> {
    let sounds = sounds.unwrap_or("generaluser");
    if has_extension(sounds, &["sf2", "sf3"]) {
        return require_file(sounds);
    }
    let Some((_, name)) = SOUND_BANKS.iter().find(|(bank, _)| *bank == sounds) else {
        let banks: Vec<&str> = SOUND_BANKS.iter().map(|(bank, _)| *bank).collect();
        bail!("Unknown sounds \"{sounds}\". Use {}, or the path of a .sf2/.sf3 file.", banks.join(" or "));
    };
    let file = ASSETS.join("instruments").join(name);
    if !file.exists() {
        bail!("Music needs instrument sounds. Run: {CLI} install instruments");
    }
    Ok(path_string(file))
}

// The instrument sounds, read once per file.
static SOUND_BANKS_READ: LazyLock<Mutex<HashMap<String, Arc<rustysynth::SoundFont>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn sound_bank(file: &str) -> Result<Arc<rustysynth::SoundFont>> {
    let mut banks = SOUND_BANKS_READ.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(bank) = banks.get(file) {
        return Ok(Arc::clone(bank));
    }
    let bytes = std::fs::read(file)?;
    // rustysynth reads .sf2; a .sf3 (samples compressed as Ogg Vorbis) is unpacked to .sf2 first.
    let bytes = if is_sf3(&bytes) { sf3_to_sf2(&bytes).with_context(|| format!("Could not unpack the sounds in {file}"))? } else { bytes };
    let bank = rustysynth::SoundFont::new(&mut Cursor::new(bytes)).map_err(|error| anyhow!("Could not read the sounds in {file} ({error})."))?;
    let bank = Arc::new(bank);
    banks.insert(file.to_string(), Arc::clone(&bank));
    Ok(bank)
}

// The chunks inside a RIFF chunk's data: (id, data), each padded to an even size.
fn riff_chunks(data: &[u8]) -> Vec<([u8; 4], &[u8])> {
    let mut chunks = Vec::new();
    let mut at = 0;
    while at + 8 <= data.len() {
        let id = [data[at], data[at + 1], data[at + 2], data[at + 3]];
        let size = u32::from_le_bytes([data[at + 4], data[at + 5], data[at + 6], data[at + 7]]) as usize;
        let end = (at + 8 + size).min(data.len());
        chunks.push((id, &data[at + 8..end]));
        at = end + (size & 1);
    }
    chunks
}

// A RIFF chunk: id, size, data (padded to an even size).
fn riff_chunk(id: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = id.to_vec();
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(data);
    if data.len() % 2 == 1 {
        out.push(0);
    }
    out
}

// A SoundFont's LIST chunks: each one's type and its inner chunks (id, data).
type Lists<'a> = Vec<([u8; 4], Vec<([u8; 4], &'a [u8])>)>;

// The SoundFont's LIST chunks by type (INFO, sdta, pdta), each as its inner chunks.
fn soundfont_lists(bytes: &[u8]) -> Lists<'_> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"sfbk" {
        return Vec::new();
    }
    riff_chunks(&bytes[12..])
        .into_iter()
        .filter(|(id, data)| id == b"LIST" && data.len() >= 4)
        .map(|(_, data)| ([data[0], data[1], data[2], data[3]], riff_chunks(&data[4..])))
        .collect()
}

// A .sf3 file: a SoundFont with samples compressed as Ogg Vorbis (marked in their sample headers; some may stay PCM).
fn is_sf3(bytes: &[u8]) -> bool {
    let lists = soundfont_lists(bytes);
    let headers = lists.iter().filter(|(kind, _)| kind == b"pdta").flat_map(|(_, chunks)| chunks).find(|(id, _)| id == b"shdr");
    headers.is_some_and(|(_, data)| data.chunks_exact(46).any(|record| u16::from_le_bytes([record[44], record[45]]) & 0x10 != 0))
}

// Decode one Ogg Vorbis sample to 16-bit numbers (the first channel).
fn decode_vorbis(ogg: &[u8]) -> Result<Vec<i16>> {
    use symphonia::core::codecs::audio::AudioDecoderOptions;
    use symphonia::core::formats::probe::Hint;
    use symphonia::core::formats::{FormatOptions, TrackType};
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;

    let source = MediaSourceStream::new(Box::new(Cursor::new(ogg.to_vec())), Default::default());
    let mut hint = Hint::new();
    hint.with_extension("ogg");
    let mut format = symphonia::default::get_probe().probe(&hint, source, FormatOptions::default(), MetadataOptions::default())?;
    let track = format.default_track(TrackType::Audio).ok_or_else(|| anyhow!("no sound in a sample"))?;
    let track_id = track.id;
    let params = track.codec_params.as_ref().and_then(|p| p.audio()).ok_or_else(|| anyhow!("no sound in a sample"))?;
    let mut decoder = symphonia::default::get_codecs().make_audio_decoder(params, &AudioDecoderOptions::default())?;
    let mut samples = Vec::new();
    let mut block: Vec<i16> = Vec::new();
    while let Some(packet) = format.next_packet()? {
        if packet.track_id != track_id {
            continue;
        }
        let decoded = decoder.decode(&packet)?;
        let channels = decoded.num_planes().max(1);
        block.resize(decoded.samples_interleaved(), 0);
        decoded.copy_to_slice_interleaved(&mut block);
        samples.extend(block.iter().step_by(channels));
    }
    Ok(samples)
}

// Unpack a .sf3 into a .sf2: decode each sample, lay them one after another (46 silent samples between, as the
// SoundFont format asks), and point the sample headers at them. A .sf3 can also keep some samples uncompressed (16-bit
// PCM, as in a .sf2): those are copied as they are and moved with the others. A compressed sample's start and end count
// bytes and its loop points count from its start; an uncompressed one counts 16-bit samples from the data's start.
fn sf3_to_sf2(bytes: &[u8]) -> Result<Vec<u8>> {
    let lists = soundfont_lists(bytes);
    let list = |kind: &[u8; 4]| lists.iter().find(|(k, _)| k == kind).map(|(_, chunks)| chunks);
    let (Some(sdta), Some(pdta)) = (list(b"sdta"), list(b"pdta")) else { bail!("not a SoundFont") };
    let ogg = sdta.iter().find(|(id, _)| id == b"smpl").map(|(_, data)| *data).unwrap_or_default();
    let headers = pdta.iter().find(|(id, _)| id == b"shdr").map(|(_, data)| *data).unwrap_or_default();

    let word = |data: &[u8], at: usize| u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]);
    let compressed = |record: &[u8]| u16::from_le_bytes([record[44], record[45]]) & 0x10 != 0;
    // Decode the samples on every processor core at once (there are thousands): each core takes the next one in turn.
    let records: Vec<&[u8]> = headers.chunks_exact(46).collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    let mut decoded: Vec<Option<Vec<i16>>> = vec![None; records.len()];
    std::thread::scope(|scope| -> Result<()> {
        let workers: Vec<_> = (0..cores)
            .map(|_| {
                scope.spawn(|| -> Result<Vec<(usize, Vec<i16>)>> {
                    let mut done = Vec::new();
                    loop {
                        let k = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(record) = records.get(k) else { return Ok(done) };
                        let (start, end) = (word(record, 20) as usize, word(record, 24) as usize);
                        if compressed(record) && start < end && end <= ogg.len() {
                            done.push((k, decode_vorbis(&ogg[start..end])?));
                        }
                    }
                })
            })
            .collect();
        for worker in workers {
            for (k, samples) in worker.join().map_err(|_| anyhow!("a sample could not be decoded"))?? {
                decoded[k] = Some(samples);
            }
        }
        Ok(())
    })?;

    let mut wave: Vec<i16> = Vec::new();
    let mut new_headers = headers.to_vec();
    for (record, samples) in new_headers.chunks_exact_mut(46).zip(decoded) {
        let kind = u16::from_le_bytes([record[44], record[45]]);
        let (loop_start, loop_end) = (word(record, 28), word(record, 32));
        let (start, end) = (word(record, 20), word(record, 24));
        // The sample's 16-bit numbers, and its loop points counted from its start.
        let sample = match samples {
            Some(samples) => Some((samples, loop_start, loop_end)),
            None if kind & 0x10 == 0 && start < end && end as usize * 2 <= ogg.len() => {
                let pcm = ogg[start as usize * 2..end as usize * 2].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
                Some((pcm, loop_start.saturating_sub(start), loop_end.saturating_sub(start)))
            }
            None => None,
        };
        let mut place = [0u32; 4]; // start, end, loop start, loop end in the new sample data
        if let Some((samples, loop_start, loop_end)) = sample {
            let first = wave.len() as u32;
            let last = first + samples.len() as u32;
            wave.extend(samples);
            wave.extend([0i16; 46]);
            place = [first, last, (first + loop_start).min(last), (first + loop_end).min(last)];
        }
        for (k, value) in place.iter().enumerate() {
            record[20 + 4 * k..24 + 4 * k].copy_from_slice(&value.to_le_bytes());
        }
        record[44..46].copy_from_slice(&(kind & !0x10).to_le_bytes()); // no longer compressed
    }
    if wave.is_empty() {
        wave.extend([0i16; 46]);
    }

    let samples: Vec<u8> = wave.iter().flat_map(|v| v.to_le_bytes()).collect();
    let mut body = b"sfbk".to_vec();
    for (kind, chunks) in &lists {
        let mut inner = kind.to_vec();
        match kind {
            b"sdta" => inner.extend(riff_chunk(b"smpl", &samples)),
            _ => {
                for (id, data) in chunks {
                    inner.extend(riff_chunk(id, if id == b"shdr" { &new_headers } else { data }));
                }
            }
        }
        body.extend(riff_chunk(b"LIST", &inner));
    }
    Ok(riff_chunk(b"RIFF", &body))
}

// Play MIDI with the instrument sounds (SoundFont) and return the left and right channels.
// Uses rustysynth, a SoundFont synthesizer written in Rust (no outside program needed). It keeps the silence before
// the first note, so a part that comes in later stays in time.
fn synthesize(midi: &[u8], seconds: f64, sounds: Option<&str>) -> Result<sound::Channels> {
    let bank = sound_bank(&soundfont(sounds)?)?;
    let mut settings = rustysynth::SynthesizerSettings::new(RATE as i32);
    settings.maximum_polyphony = 256; // voices ready at the start
    settings.auto_allocate_voices = true; // more are added when needed: no limit on notes playing at once
    settings.enable_reverb_and_chorus = false; // the song's own space does that
    let synthesizer = rustysynth::Synthesizer::new(&bank, &settings)?;
    let song = Arc::new(rustysynth::MidiFile::new(&mut Cursor::new(midi))?);
    let mut sequencer = rustysynth::MidiFileSequencer::new(synthesizer);
    sequencer.play(&song, false);
    let total = (f64::from(RATE) * seconds).ceil() as usize;
    let mut left = vec![0f32; total];
    let mut right = vec![0f32; total];
    sequencer.render(&mut left, &mut right);
    Ok(vec![left, right])
}


// ---------- MIDI file writer ----------

const TICKS: f64 = 480.0; // ticks per beat

// A number as one byte the way a JavaScript Buffer stores it (whole part, wrapped into 0..255).
fn byte(value: f64) -> u8 {
    if value.is_finite() { value.trunc().rem_euclid(256.0) as u8 } else { 0 }
}

// MIDI stores many numbers as "variable length": 7 bits per byte, high bit = more bytes follow.
fn variable_length(mut value: u32) -> Vec<u8> {
    let mut bytes = vec![(value & 0x7f) as u8];
    value >>= 7;
    while value != 0 {
        bytes.insert(0, ((value & 0x7f) | 0x80) as u8);
        value >>= 7;
    }
    bytes
}

fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = kind.to_vec();
    out.extend((data.len() as u32).to_be_bytes());
    out.extend(data);
    out
}

// One MIDI track: setup messages, then controller changes and note on/off messages in time order.
fn track_chunk(setup: Vec<Vec<u8>>, events: &[Event], controls: &[Control], channel: u8) -> Vec<u8> {
    let mut messages: Vec<(i64, Vec<u8>, u8)> = setup.into_iter().map(|bytes| (0, bytes, 0)).collect();
    for c in controls {
        messages.push((js_round(c.beat * TICKS).max(0.0) as i64, vec![0xb0 | channel, c.number, byte(js_round(c.value.clamp(0.0, 127.0)))], 2));
    }
    for e in events {
        let on = js_round(e.beat * TICKS) as i64;
        let off = (on + 1).max(js_round((e.beat + e.length) * TICKS) as i64);
        let velocity = js_round(e.velocity).clamp(1.0, 127.0) as u8;
        messages.push((on, vec![0x90 | channel, byte(e.pitch), velocity], 3));
        messages.push((off, vec![0x80 | channel, byte(e.pitch), 0], 1)); // note-offs before note-ons at the same time
    }
    messages.sort_by_key(|(tick, _, order)| (*tick, *order));
    let mut data = Vec::new();
    let mut last = 0;
    for (tick, bytes, _) in messages {
        data.extend(variable_length((tick - last).max(0) as u32));
        data.extend(bytes);
        last = tick;
    }
    data.extend([0, 0xff, 0x2f, 0x00]); // end of track
    chunk(b"MTrk", &data)
}

/// A MIDI file and its length in beats.
#[derive(Debug, Clone, PartialEq)]
pub struct Midi {
    pub midi: Vec<u8>,
    pub beats: f64,
}

/// Options for `score_to_midi`. first_part: unused (kept for older callers; each part keeps its own performance).
/// drums: false leaves the drums out (default true).
#[derive(Debug, Clone, Default)]
pub struct MidiOptions {
    pub first_part: Option<usize>,
    pub drums: Option<bool>,
}

// The tempo track and the file around a list of tracks.
fn midi_file(score: &Score, tracks: Vec<Vec<u8>>) -> Vec<u8> {
    let tempo = score.tempo.unwrap_or(120.0);
    let microseconds = js_round(60_000_000.0 / tempo) as u32;
    let tempo_track = track_chunk(
        vec![
            vec![0xff, 0x51, 0x03, (microseconds >> 16) as u8, (microseconds >> 8) as u8, microseconds as u8],
            vec![0xff, 0x58, 0x04, byte(score.beats_per_bar.unwrap_or(4.0)), 2, 24, 8],
        ],
        &[],
        &[],
        0,
    );
    let mut header = Vec::new();
    header.extend(1u16.to_be_bytes()); // format 1: several tracks played together
    header.extend((tracks.len() as u16 + 1).to_be_bytes());
    header.extend((TICKS as u16).to_be_bytes());
    let mut midi = chunk(b"MThd", &header);
    midi.extend(tempo_track);
    for track in tracks {
        midi.extend(track);
    }
    midi
}

// The level (dB) each role sits at before the master, so the melody is heard, the bass and drums carry the
// groove and the chords and pads sit behind. Without a melody the chords carry the song.
fn role_level(role: Role, has_lead: bool) -> f64 {
    match role {
        Role::Lead => -19.0,
        Role::Counter => -22.5,
        Role::Bass => -20.5,
        Role::Chords => {
            if has_lead {
                -24.5
            } else {
                -21.5
            }
        }
        Role::Pad => {
            if has_lead {
                -26.5
            } else {
                -24.0
            }
        }
        Role::Perc => -25.0,
        Role::Fx => -29.0,
    }
}

const DRUM_LEVEL: f64 = -18.0;

// A part's "volume" as a trim in dB around its role's level (0.8 = as balanced, 0 = muted).
fn trim(volume: Option<f64>) -> f64 {
    let v = volume.unwrap_or(0.8).max(0.0);
    if v == 0.0 { -120.0 } else { (20.0 * (v / 0.8).log10()).clamp(-40.0, 12.0) }
}

// The default pan of a part: chords and pads a little apart, a counter-line opposite, the rest in the middle.
fn default_pan(plan: &Plan, played: &[Played]) -> f64 {
    if let Some(pan) = plan.part.pan {
        return pan;
    }
    match plan.role {
        Role::Pad => {
            if played.iter().any(|p| p.plan.role == Role::Chords) { 0.25 } else { 0.0 }
        }
        Role::Chords => {
            let comps: Vec<usize> = played.iter().filter(|p| p.plan.role == Role::Chords).map(|p| p.plan.index).collect();
            let k = comps.iter().position(|i| *i == plan.index).unwrap_or(0);
            if comps.len() < 2 || k % 2 == 0 { -0.3 } else { 0.35 }
        }
        Role::Counter => 0.35,
        Role::Perc => -0.35,
        _ => 0.0,
    }
}

// One part as a MIDI file on channel 1 (for its own stem): its program, full volume (the mix sets its level), its
// pan, no built-in reverb or chorus (the song's space does that), an optional pitch bend (cents) for a double.
fn part_midi(score: &Score, program: u8, pan: f64, events: &[Event], controls: &[Control], cents: f64) -> Vec<u8> {
    let bend = (8192.0 + cents / 200.0 * 8192.0).clamp(0.0, 16383.0) as u32;
    let setup = vec![
        vec![0xc0, program],
        vec![0xb0, 7, 100],
        vec![0xb0, 10, byte(js_round(64.0 + pan.clamp(-1.0, 1.0) * 63.0))],
        vec![0xb0, 91, 0],
        vec![0xb0, 93, 0],
        vec![0xe0, (bend & 0x7f) as u8, (bend >> 7) as u8],
    ];
    midi_file(score, vec![track_chunk(setup, events, controls, 0)])
}

// The drums as a MIDI file (channel 10) with the kit.
fn drums_midi(score: &Score, kit: u8, events: &[Event]) -> Vec<u8> {
    midi_file(score, vec![track_chunk(vec![vec![0xc9, kit], vec![0xb9, 7, 100], vec![0xb9, 91, 0], vec![0xb9, 93, 0]], events, &[], 9)])
}

// The drum kit: as written, else the style's.
fn kit_number(score: &Score) -> Result<u8> {
    let drums = score.drums.clone().unwrap_or_default();
    let name = match drums.kit.as_deref() {
        Some(kit) => kit.to_string(),
        None => {
            let style_name = drums.style.as_deref().unwrap_or("rock");
            if drums.pattern.is_some() { "standard".to_string() } else { style(style_name).map(|s| s.1.to_string()).unwrap_or_else(|_| "standard".to_string()) }
        }
    };
    KITS.iter().find(|(n, _)| *n == name).map(|(_, k)| *k).ok_or_else(|| anyhow!("Unknown kit \"{name}\". Kits: {}", KITS.iter().map(|(n, _)| *n).collect::<Vec<_>>().join(", ")))
}

// A part's notes as played (with its feel), and its expression. take 1 is a second performance (a double).
fn perform(score: &Score, played: &Played, take: usize) -> Result<(Vec<Event>, Vec<Control>)> {
    let tempo = score.tempo.unwrap_or(120.0);
    let mut events = played.events.clone();
    let controls = expression(played, &mut events, tempo);
    let playing = Playing {
        tempo,
        feel: played.plan.part.feel.or(score.feel).unwrap_or(Feel::Natural),
        swing: score.swing.unwrap_or(0.5),
        swing_note: score.swing_note.unwrap_or(8),
        seed: score.seed.unwrap_or(1.0) * 101.0 + played.plan.seed + take as f64 * 7919.0,
        role: Some(played.plan.role),
    };
    Ok((humanize(events, &playing)?, controls))
}

fn perform_drums(score: &Score, grid: &[Event]) -> Result<Vec<Event>> {
    if grid.is_empty() {
        return Ok(Vec::new());
    }
    let playing = Playing {
        tempo: score.tempo.unwrap_or(120.0),
        feel: score.feel.unwrap_or(Feel::Natural),
        swing: score.swing.unwrap_or(0.5),
        swing_note: score.swing_note.unwrap_or(8),
        seed: score.seed.unwrap_or(1.0) * 101.0 + 99.0,
        role: None,
    };
    humanize(grid.to_vec(), &playing)
}

/// Build a complete MIDI file from a score: every part (with its feel, swells, vibrato and pedal) and the drums.
pub fn score_to_midi(score: &Score, options: &MidiOptions) -> Result<Midi> {
    let arranged = arrange(score)?;
    let beats_per_bar = score.beats_per_bar.unwrap_or(4.0);
    let beats = (arranged.bars * beats_per_bar).max(arranged.beats);
    let drums = if options.drums == Some(false) { Vec::new() } else { perform_drums(score, &arranged.drums)? };
    if arranged.parts.iter().all(|p| p.events.is_empty()) && drums.is_empty() {
        bail!("The score has no notes. Add \"tracks\" (notes, melody or chords) or \"drums\".");
    }
    let has_lead = arranged.parts.iter().any(|p| p.plan.role == Role::Lead);
    let mut tracks = Vec::new();
    for (n, played) in arranged.parts.iter().enumerate() {
        let channel = if n >= 9 { n + 1 } else { n }; // channel 10 (index 9) is for drums
        if channel > 15 {
            bail!("A .mid file can have at most 15 tracks plus drums (render to .wav for more).");
        }
        let channel = channel as u8;
        let (events, controls) = perform(score, played, 0)?;
        // A .mid file carries the balance as channel volume (a DAW opens it ready to play).
        let level = role_level(played.plan.role, has_lead) + trim(played.plan.part.volume) - DRUM_LEVEL;
        let volume = (100.0 * 10f64.powf(level / 40.0)).clamp(0.0, 127.0);
        let send = played.plan.part.send.unwrap_or_else(|| role_send(played.plan.role).0);
        let setup = vec![
            vec![0xc0 | channel, midi_program(&played.plan.source)],
            vec![0xb0 | channel, 7, byte(js_round(volume))],
            vec![0xb0 | channel, 10, byte(js_round(64.0 + default_pan(&played.plan, &arranged.parts).clamp(-1.0, 1.0) * 63.0))],
            vec![0xb0 | channel, 91, byte(js_round(send * 127.0))],
        ];
        tracks.push(track_chunk(setup, &events, &controls, channel));
    }
    if !drums.is_empty() {
        let volume = score.drums.as_ref().and_then(|d| d.volume).unwrap_or(0.9);
        tracks.push(track_chunk(vec![vec![0xc9, kit_number(score)?], vec![0xb9, 7, byte(js_round(volume * 127.0))]], &drums, &[], 9));
    }
    Ok(Midi { midi: midi_file(score, tracks), beats })
}

// How much of a role goes to the song's reverb and to its tempo delay.
fn role_send(role: Role) -> (f64, f64) {
    match role {
        Role::Lead => (0.18, 0.1),
        Role::Counter => (0.22, 0.08),
        Role::Chords => (0.16, 0.0),
        Role::Pad => (0.3, 0.0),
        Role::Bass => (0.0, 0.0),
        Role::Perc => (0.12, 0.0),
        Role::Fx => (0.3, 0.1),
    }
}


// ---------- Built-in synths ----------

#[derive(Clone, Copy)]
enum Osc {
    Saw,
    Square,
    Sine,
    Fm(f64, f64, f64), // ratio, index, how fast the index falls (seconds)
}

// A synth patch: oscillators (unison voices detuned), an amp envelope, a lowpass with its own envelope, and extras.
#[derive(Clone, Copy)]
struct Patch {
    osc: Osc,
    voices: usize,
    detune: f64, // semitones between the outer voices
    attack: f64,
    decay: f64,
    sustain: f64,
    release: f64,
    cutoff: f64,      // Hz
    envelope: f64,    // Hz the filter opens at the start of a note
    filter_time: f64, // seconds it takes to close again
    resonance: f64,   // filter Q
    mono: bool,
    glide: f64, // seconds to slide into a note that overlaps the one before (mono)
    sub: f64,   // a sine an octave down
    drive: f64, // saturation (0 = clean)
    drop: f64,  // semitones the pitch falls from at the start (the 808's punch)
    vibrato: f64, // cents, in after 0.3 s
    level: f64,
}

fn patch(kind: &str) -> Patch {
    let base = Patch {
        osc: Osc::Saw,
        voices: 1,
        detune: 0.0,
        attack: 0.005,
        decay: 0.3,
        sustain: 0.8,
        release: 0.15,
        cutoff: 18000.0,
        envelope: 0.0,
        filter_time: 0.3,
        resonance: 0.7,
        mono: false,
        glide: 0.0,
        sub: 0.0,
        drive: 0.0,
        drop: 0.0,
        vibrato: 0.0,
        level: 0.3,
    };
    match kind {
        "supersaw" => Patch { voices: 7, detune: 0.36, attack: 0.008, decay: 0.4, sustain: 0.75, release: 0.3, cutoff: 2200.0, envelope: 4500.0, filter_time: 0.35, ..base },
        "saw" => Patch { voices: 2, detune: 0.08, cutoff: 1500.0, envelope: 5000.0, filter_time: 0.25, resonance: 1.2, ..base },
        "square" => Patch { osc: Osc::Square, decay: 0.2, release: 0.12, cutoff: 5000.0, envelope: 2000.0, ..base },
        "sub" => Patch { osc: Osc::Sine, attack: 0.004, decay: 0.1, sustain: 1.0, release: 0.06, mono: true, glide: 0.03, drive: 1.4, level: 0.5, ..base },
        "808" => Patch { osc: Osc::Sine, attack: 0.002, decay: 1.6, sustain: 0.35, release: 0.12, mono: true, glide: 0.07, drive: 2.5, drop: 12.0, level: 0.55, ..base },
        "reese" => Patch { voices: 2, detune: 0.32, attack: 0.01, sustain: 0.9, release: 0.1, cutoff: 900.0, envelope: 600.0, resonance: 0.9, mono: true, glide: 0.02, sub: 0.5, level: 0.35, ..base },
        "pad" => Patch { voices: 4, detune: 0.16, attack: 0.6, decay: 1.0, sustain: 0.85, release: 1.4, cutoff: 1400.0, envelope: 600.0, filter_time: 1.2, resonance: 0.5, level: 0.22, ..base },
        "pluck" => Patch { voices: 2, detune: 0.08, attack: 0.002, decay: 0.35, sustain: 0.0, release: 0.15, cutoff: 700.0, envelope: 6500.0, filter_time: 0.12, resonance: 1.0, ..base },
        "keys" => Patch { osc: Osc::Fm(1.0, 1.8, 0.6), attack: 0.002, decay: 2.0, sustain: 0.25, release: 0.3, ..base },
        "bell" => Patch { osc: Osc::Fm(3.5, 1.8, 1.0), attack: 0.001, decay: 3.0, sustain: 0.0, release: 0.8, cutoff: 6500.0, level: 0.25, ..base },
        _ => Patch { voices: 2, detune: 0.07, sustain: 0.85, release: 0.12, cutoff: 2600.0, envelope: 3000.0, resonance: 1.1, mono: true, glide: 0.05, vibrato: 18.0, ..base },
    }
}

fn hz(pitch: f64) -> f64 {
    440.0 * 2f64.powf((pitch - 69.0) / 12.0)
}

// The softened corner of a saw or square wave (polyBLEP), so the synth does not alias.
fn blep(phase: f64, step: f64) -> f64 {
    if phase < step {
        let t = phase / step;
        t + t - t * t - 1.0
    } else if phase > 1.0 - step {
        let t = (phase - 1.0) / step;
        t * t + t + t + 1.0
    } else {
        0.0
    }
}

// A resonant lowpass (state variable, zero-delay feedback): stable while its cutoff moves.
#[derive(Default, Clone, Copy)]
struct Lowpass {
    a: f64,
    b: f64,
}

impl Lowpass {
    fn run(&mut self, x: f64, cutoff: f64, q: f64) -> f64 {
        let g = (std::f64::consts::PI * cutoff.clamp(20.0, 20000.0) / f64::from(RATE)).tan();
        let k = 1.0 / q.max(0.3);
        let a1 = 1.0 / (1.0 + g * (g + k));
        let a2 = g * a1;
        let a3 = g * a2;
        let v3 = x - self.b;
        let v1 = a1 * self.a + a2 * v3;
        let v2 = self.b + a2 * self.a + a3 * v3;
        self.a = 2.0 * v1 - self.a;
        self.b = 2.0 * v2 - self.b;
        v2
    }
}

// Play a part on a built-in synth: each note through the patch (one voice at a time for mono patches, sliding
// between overlapping notes). Answers stereo.
fn synth(kind: &str, events: &[Event], tempo: f64, seconds: f64, seed: f64) -> sound::Channels {
    let p = patch(kind);
    let rate = f64::from(RATE);
    let size = (seconds * rate).ceil() as usize;
    let mut out = vec![vec![0f32; size], vec![0f32; size]];
    let mut notes: Vec<Event> = events.to_vec();
    notes.sort_by(|a, b| a.beat.total_cmp(&b.beat));
    let seconds_per_beat = 60.0 / tempo;
    let mut noise = Noise::new(seed + 11.0);
    for (k, e) in notes.iter().enumerate() {
        let start = (e.beat * seconds_per_beat * rate).round() as usize;
        let held = (e.length * seconds_per_beat * rate).round().max(1.0) as usize;
        // A mono patch stops at the next note (it slides into it when they overlap).
        let mut stop = held + (p.release * rate) as usize;
        let mut from_pitch = e.pitch;
        if p.mono {
            if let Some(next) = notes.get(k + 1) {
                let next_start = (next.beat * seconds_per_beat * rate).round() as usize;
                stop = stop.min(next_start.saturating_sub(start) + (0.003 * rate) as usize);
            }
            if k > 0 {
                let before = notes[k - 1];
                if before.beat + before.length > e.beat + 1e-6 && p.glide > 0.0 {
                    from_pitch = before.pitch;
                }
            }
        }
        let velocity = e.velocity / 127.0;
        let amp = p.level * (0.35 + 0.65 * velocity.powf(1.2)) / (p.voices as f64).sqrt();
        let voices = p.voices.max(1);
        let mut phases: Vec<f64> = (0..voices).map(|_| if voices > 1 { noise.next() } else { 0.0 }).collect();
        let mut sub_phase = 0.0;
        let mut mod_phase = 0.0;
        let mut filters = [Lowpass::default(), Lowpass::default()];
        let mut level: f64 = 0.0;
        let mut released_at: f64 = 0.0;
        for i in 0..stop {
            let at = start + i;
            if at >= size {
                break;
            }
            let t = i as f64 / rate;
            // Amp envelope: attack, decay to sustain while held, then release from wherever it is.
            let target = if i < held {
                if t < p.attack { t / p.attack } else { p.sustain + (1.0 - p.sustain) * (-(t - p.attack) / (p.decay / 3.0)).exp() }
            } else {
                if released_at == 0.0 {
                    released_at = level.max(1e-6);
                }
                released_at * (-((i - held) as f64 / rate) / (p.release / 4.0)).exp()
            };
            level = target;
            let fade = if i + (0.003 * rate) as usize >= stop { (stop - i) as f64 / (0.003 * rate) } else { 1.0 };
            // Pitch: a slide from the note before, the 808's drop, delayed vibrato.
            let mut pitch = e.pitch;
            if from_pitch != e.pitch {
                pitch = e.pitch + (from_pitch - e.pitch) * (-t / (p.glide / 3.0)).exp();
            }
            if p.drop > 0.0 {
                pitch += p.drop * (-t / 0.012).exp();
            }
            if p.vibrato > 0.0 && t > 0.3 {
                pitch += p.vibrato / 100.0 * ((t - 0.3) * 3.0).min(1.0) * (2.0 * std::f64::consts::PI * 5.5 * t).sin();
            }
            let f = hz(pitch);
            let cutoff = p.cutoff + p.envelope * velocity * (-t / p.filter_time.max(0.01)).exp();
            let mut left = 0.0;
            let mut right = 0.0;
            for (v, phase) in phases.iter_mut().enumerate() {
                let spread = if voices > 1 { v as f64 / (voices - 1) as f64 * 2.0 - 1.0 } else { 0.0 };
                let step = f * 2f64.powf(spread * p.detune / 2.0 / 12.0) / rate;
                let value = match p.osc {
                    Osc::Saw => 2.0 * *phase - 1.0 - blep(*phase, step),
                    Osc::Square => {
                        let mut s = if *phase < 0.5 { 1.0 } else { -1.0 };
                        s += blep(*phase, step);
                        s -= blep((*phase + 0.5) % 1.0, step);
                        s
                    }
                    Osc::Sine => (2.0 * std::f64::consts::PI * *phase).sin(),
                    Osc::Fm(ratio, index, fall) => {
                        mod_phase = (mod_phase + f * ratio / rate) % 1.0;
                        let depth = index * (0.25 + 0.75 * velocity) * (-t / fall).exp() + 0.15;
                        (2.0 * std::f64::consts::PI * *phase + depth * (2.0 * std::f64::consts::PI * mod_phase).sin()).sin()
                    }
                };
                *phase = (*phase + step) % 1.0;
                let pan = spread * 0.6;
                left += value * (1.0 - pan).min(1.0);
                right += value * (1.0 + pan).min(1.0);
            }
            if p.sub > 0.0 {
                sub_phase = (sub_phase + f / 2.0 / rate) % 1.0;
                let s = p.sub * (2.0 * std::f64::consts::PI * sub_phase).sin();
                left += s;
                right += s;
            }
            if p.cutoff < 18000.0 {
                left = filters[0].run(left, cutoff, p.resonance);
                right = filters[1].run(right, cutoff, p.resonance);
            }
            if p.drive > 0.0 {
                left = (p.drive * left).tanh() / p.drive.tanh();
                right = (p.drive * right).tanh() / p.drive.tanh();
            }
            let gain = amp * level * fade;
            out[0][at] += (left * gain) as f32;
            out[1][at] += (right * gain) as f32;
        }
    }
    out
}

// ---------- Plucked strings ----------

// A plucked string (Karplus-Strong): a burst of noise goes round a loop one wave of the note long, softened a little
// each time round, which is how a real string rings and dies away. The loop is tuned exactly (the averaging filter's
// half sample is counted and the fraction left over goes in an allpass), the pick sits near the bridge (a comb on the
// burst), and higher strings ring shorter. Palm-muted notes (muted: the "chug") die quickly and sound darker.
fn pluck(events: &[Event], tempo: f64, seconds: f64, seed: f64, muted_rhythm: bool) -> Vec<f32> {
    let rate = f64::from(RATE);
    let mut out = vec![0f32; (seconds * rate).ceil() as usize];
    let seconds_per_beat = 60.0 / tempo;
    let mut noise = Noise::new(seed);
    for e in events {
        let start = js_round(e.beat * seconds_per_beat * rate) as usize;
        let f = hz(e.pitch);
        let period = rate / f;
        // The loop: n samples, less the half sample the averaging takes, plus the allpass's fraction d (0.1 .. 1.1).
        let total = period + 0.5;
        let n = (total - 0.1).floor().max(2.0);
        let d = total - n;
        let c = (1.0 - d) / (1.0 + d);
        let n = n as usize;
        let muted = muted_rhythm && e.length < 0.5;
        let held = js_round(e.length * seconds_per_beat * rate) as usize; // until the note is let go
        let release = js_round(if muted { 0.03 } else { 0.12 } * rate) as usize;
        // How much survives each trip round the loop: about 3 s of ring on a low string, 1.2 s up high.
        let ring = if muted { 0.12 } else { 3.0 * (110.0 / f).powf(0.45) };
        let keep = 10f64.powf(-3.0 / (ring * f));
        let mut line = vec![0f64; n];
        let mut soft = 0.0;
        let burst: Vec<f64> = (0..n)
            .map(|_| {
                soft = if muted { 0.75 } else { 0.35 } * soft + noise.signed() * if muted { 0.25 } else { 0.65 };
                soft * (e.velocity / 127.0)
            })
            .collect();
        let pick = ((0.18 * n as f64).round() as usize).max(1);
        for (i, value) in line.iter_mut().enumerate() {
            *value = burst[i] - if i >= pick { 0.6 * burst[i - pick] } else { 0.0 };
        }
        let length = n;
        let mut at = 0usize; // line[at] is the oldest sample: y[i - n]
        let (mut x1, mut y1) = (0.0, 0.0);
        let mut i = 0;
        while i < held + release && start + i < out.len() {
            let oldest = line[at];
            let older = line[(at + 1) % length];
            let averaged = keep * 0.5 * (oldest + older);
            let y = c * averaged + x1 - c * y1;
            x1 = averaged;
            y1 = y;
            line[at] = y;
            at = (at + 1) % length;
            let value = if i < held { y } else { y * (1.0 - (i - held) as f64 / release as f64) };
            out[start + i] += value as f32;
            i += 1;
        }
    }
    out
}

// A mono sound placed left or right (equal loudness wherever it is).
fn placed(mono: &[f32], pan: f64) -> sound::Channels {
    let angle = ((pan.clamp(-1.0, 1.0) + 1.0) * std::f64::consts::PI) / 4.0;
    let (left, right) = (angle.cos() as f32 * std::f32::consts::SQRT_2, angle.sin() as f32 * std::f32::consts::SQRT_2);
    vec![mono.iter().map(|v| v * left).collect(), mono.iter().map(|v| v * right).collect()]
}

// Average loudness (root mean square).
fn rms(channels: &[Vec<f32>]) -> f64 {
    let sum: f64 = channels.iter().flatten().map(|v| f64::from(*v) * f64::from(*v)).sum();
    let count = channels.len() * channels.first().map_or(0, Vec::len);
    (sum / count.max(1) as f64).sqrt()
}

fn scale(channels: &mut [Vec<f32>], gain: f64) {
    for channel in channels.iter_mut() {
        for v in channel.iter_mut() {
            *v *= gain as f32;
        }
    }
}

// ---------- Mixing: filters, loudness and dynamics ----------

// A biquad filter (the audio EQ cookbook).
#[derive(Clone, Copy)]
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    z: [f64; 2],
}

impl Biquad {
    fn new(kind: &str, frequency: f64, q: f64, gain: f64) -> Biquad {
        let w = 2.0 * std::f64::consts::PI * frequency / f64::from(RATE);
        let (sin, cos) = w.sin_cos();
        let alpha = sin / (2.0 * q);
        let a = 10f64.powf(gain / 40.0);
        let (b0, b1, b2, a0, a1, a2) = match kind {
            "highpass" => ((1.0 + cos) / 2.0, -(1.0 + cos), (1.0 + cos) / 2.0, 1.0 + alpha, -2.0 * cos, 1.0 - alpha),
            "lowpass" => ((1.0 - cos) / 2.0, 1.0 - cos, (1.0 - cos) / 2.0, 1.0 + alpha, -2.0 * cos, 1.0 - alpha),
            "highshelf" => {
                let s = 2.0 * a.sqrt() * alpha;
                (a * ((a + 1.0) + (a - 1.0) * cos + s), -2.0 * a * ((a - 1.0) + (a + 1.0) * cos), a * ((a + 1.0) + (a - 1.0) * cos - s), (a + 1.0) - (a - 1.0) * cos + s, 2.0 * ((a - 1.0) - (a + 1.0) * cos), (a + 1.0) - (a - 1.0) * cos - s)
            }
            _ => (1.0 + alpha * a, -2.0 * cos, 1.0 - alpha * a, 1.0 + alpha / a, -2.0 * cos, 1.0 - alpha / a), // peaking
        };
        Biquad { b: [b0 / a0, b1 / a0, b2 / a0], a: [a1 / a0, a2 / a0], z: [0.0, 0.0] }
    }
    fn coefficients(b: [f64; 3], a: [f64; 2]) -> Biquad {
        Biquad { b, a, z: [0.0, 0.0] }
    }
    fn run(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.z[0];
        self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}

// Run each channel through a chain of filters: (type, Hz, Q, gain dB).
fn eq(channels: &mut [Vec<f32>], chain: &[(&str, f64, f64, f64)]) {
    for channel in channels.iter_mut() {
        let mut filters: Vec<Biquad> = chain.iter().map(|(kind, f, q, g)| Biquad::new(kind, *f, *q, *g)).collect();
        for v in channel.iter_mut() {
            let mut x = f64::from(*v);
            for f in filters.iter_mut() {
                x = f.run(x);
            }
            *v = x as f32;
        }
    }
}

/// Loudness in LUFS (ITU-R BS.1770: K-weighted, 400 ms blocks, gated), the way streaming services measure it.
/// Silence is left out, so a part that plays only in the chorus is measured where it plays.
fn lufs(channels: &[Vec<f32>]) -> f64 {
    let size = channels.first().map_or(0, Vec::len);
    let block = (0.4 * f64::from(RATE)) as usize;
    let hop = block / 4;
    if size < block {
        return -120.0;
    }
    let mut sums = vec![0f64; size + 1];
    for channel in channels.iter().take(2) {
        // K-weighting at 48 kHz: a high shelf (the head) and a high-pass (the low end counts less).
        let mut shelf = Biquad::coefficients([1.535_124_859_586_97, -2.691_696_189_406_38, 1.198_392_810_852_85], [-1.690_659_293_182_41, 0.732_480_774_215_85]);
        let mut high = Biquad::coefficients([1.0, -2.0, 1.0], [-1.990_047_454_833_98, 0.990_072_250_366_21]);
        let mut total = 0.0;
        for (i, v) in channel.iter().enumerate() {
            let y = high.run(shelf.run(f64::from(*v)));
            total += y * y;
            sums[i + 1] += total;
        }
    }
    let powers: Vec<f64> = (0..=(size - block) / hop).map(|k| (sums[k * hop + block] - sums[k * hop]) / block as f64).collect();
    let loud = |p: f64| -0.691 + 10.0 * p.max(1e-20).log10();
    let above: Vec<f64> = powers.iter().copied().filter(|p| loud(*p) > -70.0).collect();
    if above.is_empty() {
        return -120.0;
    }
    let gate = loud(above.iter().sum::<f64>() / above.len() as f64) - 10.0;
    let kept: Vec<f64> = above.into_iter().filter(|p| loud(*p) > gate).collect();
    loud(kept.iter().sum::<f64>() / kept.len().max(1) as f64)
}

// A gentle compressor (both channels together): `ratio` above `threshold` (linear), with makeup off.
fn compress(channels: &mut [Vec<f32>], threshold: f64, ratio: f64, attack: f64, release: f64) {
    let rate = f64::from(RATE);
    let (a, r) = ((-1.0 / (attack * rate)).exp(), (-1.0 / (release * rate)).exp());
    let size = channels.first().map_or(0, Vec::len);
    let mut envelope = 0.0;
    for i in 0..size {
        let level = channels.iter().map(|c| f64::from(c[i]).abs()).fold(0.0, f64::max);
        envelope = if level > envelope { a * envelope + (1.0 - a) * level } else { r * envelope + (1.0 - r) * level };
        if envelope > threshold {
            let gain = (envelope / threshold).powf(1.0 / ratio - 1.0);
            for c in channels.iter_mut() {
                c[i] *= gain as f32;
            }
        }
    }
}

// How each role is shaped in the mix: low cuts so only the bass and kick own the low end, a dip at 300 Hz in the
// chords and pads (the mud), a little presence on the lead and room for it in the parts around it, and gentle
// saturation on the bass so it is heard on small speakers.
fn role_processing(channels: &mut [Vec<f32>], role: Role) {
    match role {
        Role::Lead => eq(channels, &[("highpass", 140.0, 0.7, 0.0), ("peaking", 3000.0, 0.9, 2.0)]),
        Role::Counter => eq(channels, &[("highpass", 170.0, 0.7, 0.0), ("peaking", 3000.0, 0.9, -1.5)]),
        Role::Chords => eq(channels, &[("highpass", 115.0, 0.7, 0.0), ("peaking", 320.0, 1.0, -2.5), ("peaking", 2800.0, 1.0, -1.5)]),
        Role::Pad => eq(channels, &[("highpass", 170.0, 0.7, 0.0), ("peaking", 300.0, 1.0, -3.0), ("peaking", 3000.0, 1.0, -2.0)]),
        Role::Perc => eq(channels, &[("highpass", 80.0, 0.7, 0.0)]),
        Role::Fx => eq(channels, &[("highpass", 200.0, 0.7, 0.0)]),
        Role::Bass => {
            eq(channels, &[("highpass", 30.0, 0.7, 0.0)]);
            let peak = channels.iter().flatten().fold(0f32, |m, v| m.max(v.abs())).max(1e-6);
            let k = 1.6 / f64::from(peak);
            for v in channels.iter_mut().flatten() {
                let x = f64::from(*v);
                *v = (0.7 * x + 0.3 * (k * x).tanh() / k) as f32;
            }
        }
    }
}

// A lowpass that moves over time (cutoff in Hz for each moment, from the part's "filter").
fn sweep(channels: &mut [Vec<f32>], cutoff: impl Fn(f64) -> f64) {
    let rate = f64::from(RATE);
    for channel in channels.iter_mut() {
        let mut filter = Lowpass::default();
        let mut hz_now = cutoff(0.0);
        for (i, v) in channel.iter_mut().enumerate() {
            if i % 64 == 0 {
                hz_now = cutoff(i as f64 / rate);
            }
            *v = filter.run(f64::from(*v), hz_now, 0.8) as f32;
        }
    }
}

// The part's "filter" cutoff (Hz) at a beat: per section, fixed or swept from one value to another across it.
fn cutoff_at(score: &Score, setting: &PerSection<Cutoff>, spans: Option<&[Span]>, beat: f64) -> f64 {
    let (section, from, length) = match spans.and_then(|s| s.iter().find(|s| beat >= s.start - 1e-6 && beat < s.start + s.beats)) {
        Some(span) => (Some(span.name.as_str()), span.start, span.beats),
        None => (None, 0.0, score.bars.unwrap_or(1.0) * score.beats_per_bar.unwrap_or(4.0)),
    };
    match setting.get(section) {
        Some(Cutoff::Fixed(hz)) => *hz,
        Some(Cutoff::Sweep(values)) if values.len() >= 2 => {
            let t = ((beat - from) / length.max(1e-6)).clamp(0.0, 1.0);
            values[0].max(20.0) * (values[1].max(20.0) / values[0].max(20.0)).powf(t)
        }
        _ => 20000.0,
    }
}

// The song's reverb: a stereo tail of decaying noise (seeded: the same every time), a few early reflections,
// darker as it fades, from a room's length.
fn space_echo(room: sound::Room, seed: f64) -> sound::Channels {
    let rate = f64::from(RATE);
    let length = ((room.seconds + room.predelay) * rate) as usize;
    let start = (room.predelay * rate) as usize;
    let mut noise = Noise::new(seed);
    (0..2)
        .map(|side| {
            let mut channel = vec![0f32; length.max(1)];
            for (k, ms) in [7.0, 11.0, 17.0, 23.0, 31.0].iter().enumerate() {
                let at = start + ((ms + side as f64 * 3.0) / 1000.0 * rate) as usize;
                if at < length {
                    channel[at] += (0.5 / (k as f64 + 1.5)) as f32 * if k % 2 == 0 { 1.0 } else { -1.0 };
                }
            }
            let mut smooth = 0.0;
            for (i, sample) in channel.iter_mut().enumerate().skip(start) {
                let t = (i - start) as f64 / rate;
                let keep = room.dark * (t / room.seconds + 0.2).min(0.95);
                smooth = keep * smooth + (1.0 - keep) * noise.signed();
                *sample += (smooth * 0.5 * (-6.9 * t / room.seconds).exp()) as f32;
            }
            channel
        })
        .collect()
}

// Render the reverb return: what was sent, low and high cut (a clean tail), through the room.
fn reverb_return(sends: &[Vec<f32>], room: sound::Room, seed: f64, seconds: f64) -> Result<sound::Channels> {
    let mut input = sends.to_vec();
    eq(&mut input, &[("highpass", 250.0, 0.7, 0.0), ("lowpass", 9000.0, 0.7, 0.0)]);
    let echo = space_echo(room, seed);
    sound::render_audio(seconds, |ctx| {
        let mut source = ctx.create_buffer_source();
        source.set_buffer(sound::audio_buffer(ctx, &input));
        source.start();
        let mut room = ctx.create_convolver();
        room.set_buffer(sound::audio_buffer(ctx, &echo));
        source.connect(&room);
        room.connect(&ctx.destination());
        Ok(())
    })
}

// The song's tempo delay: a dotted 8th, ping-ponging left and right, darker and thinner on each repeat.
fn delay_return(sends: &[Vec<f32>], tempo: f64) -> sound::Channels {
    let rate = f64::from(RATE);
    let time = (0.75 * 60.0 / tempo * rate).round() as usize;
    let size = sends.first().map_or(0, Vec::len);
    let mut out = vec![vec![0f32; size], vec![0f32; size]];
    let (mut low_l, mut low_r, mut high_l, mut high_r) = (0.0, 0.0, 0.0, 0.0);
    let a = (-2.0 * std::f64::consts::PI * 3500.0 / rate).exp();
    let h = (-2.0 * std::f64::consts::PI * 300.0 / rate).exp();
    for i in time..size {
        let input = 0.5 * (f64::from(sends[0][i - time]) + f64::from(sends.get(1).unwrap_or(&sends[0])[i - time]));
        // Left takes the new sound and what came back from the right; the right takes the left's.
        let left_in = input + 0.35 * f64::from(out[1][i - time]);
        let right_in = 0.8 * f64::from(out[0][i - time]);
        low_l = a * low_l + (1.0 - a) * left_in;
        low_r = a * low_r + (1.0 - a) * right_in;
        high_l = h * high_l + (1.0 - h) * low_l;
        high_r = h * high_r + (1.0 - h) * low_r;
        out[0][i] = (low_l - high_l) as f32;
        out[1][i] = (low_r - high_r) as f32;
    }
    out
}

// "fx": "metal" is short for {"amp": "metal"}.
fn part_fx(fx: &PartFxSetting) -> PartFx {
    match fx {
        PartFxSetting::Amp(amp) => PartFx { amp: Some(amp.clone()), ..Default::default() },
        PartFxSetting::Settings(settings) => settings.clone(),
    }
}

fn amp_names() -> String {
    AMPS.iter().map(|(name, _)| *name).collect::<Vec<_>>().join(", ")
}

// Add an effect to the end of a chain of Web Audio nodes.
fn link(chain: &mut Vec<Box<dyn AudioNode>>, node: Box<dyn AudioNode>) {
    if let Some(last) = chain.last() {
        last.connect(node.as_ref());
    }
    chain.push(node);
}

// Filters, each [type, frequency, gain (default 0), q (default 0.7)].
fn filters(ctx: &OfflineAudioContext, chain: &mut Vec<Box<dyn AudioNode>>, list: &[sound::Filter]) {
    for (kind, frequency, gain, q) in list {
        let type_ = match *kind {
            "highpass" => BiquadFilterType::Highpass,
            "lowshelf" => BiquadFilterType::Lowshelf,
            "highshelf" => BiquadFilterType::Highshelf,
            "peaking" => BiquadFilterType::Peaking,
            _ => BiquadFilterType::Lowpass,
        };
        let options = BiquadFilterOptions { type_, frequency: *frequency as f32, gain: gain.unwrap_or(0.0) as f32, q: q.unwrap_or(0.7) as f32, ..Default::default() };
        link(chain, Box::new(BiquadFilterNode::new(ctx, options)));
    }
}

// Distortion: a soft-clipping curve, `drive` hard.
fn distort(ctx: &OfflineAudioContext, chain: &mut Vec<Box<dyn AudioNode>>, drive: f64) {
    let mut shaper = ctx.create_wave_shaper();
    shaper.set_curve(sound::drive_curve(drive));
    shaper.set_oversample(OverSampleType::X4); // less harsh fizz
    link(chain, Box::new(shaper));
}

// Run one part through its amp, distortion, EQ and reverb (Web Audio). Keeps the part's loudness, so the score's
// volumes still set the balance between parts.
fn part_effects(channels: &[Vec<f32>], fx: &PartFxSetting, seconds: f64, seed: f64) -> Result<sound::Channels> {
    let effects = part_fx(fx);
    let amp = match effects.amp.as_deref() {
        Some(name) => Some(&AMPS.iter().find(|(n, _)| *n == name).ok_or_else(|| anyhow!("Unknown amp \"{name}\". Amps: {}", amp_names()))?.1),
        None => None,
    };
    if let Some(eq) = &effects.eq {
        for (band, gain) in [("low", eq.low), ("mid", eq.mid), ("high", eq.high)] {
            if let Some(gain) = gain.filter(|g| g.abs() > 24.0) {
                bail!("fx.eq takes \"low\", \"mid\" and \"high\" in dB, from -24 to 24 (got {band}: {}).", js(gain));
            }
        }
    }
    if let Some(reverb) = effects.reverb.as_deref().filter(|r| sound::room(r).is_none()) {
        bail!("Unknown reverb \"{reverb}\". Rooms: {}", sound::room_names().join(", "));
    }
    let extra = effects.drive.unwrap_or(0.0).clamp(0.0, 1.0);
    let mut result = sound::render_audio(seconds, |ctx| {
        let mut source = ctx.create_buffer_source();
        source.set_buffer(sound::audio_buffer(ctx, channels));
        source.start();
        // The chain of effects, from the sound to the speakers: each new effect connects to the last one.
        let mut chain: Vec<Box<dyn AudioNode>> = vec![Box::new(source)];
        if let Some(amp) = amp {
            filters(ctx, &mut chain, amp.before);
            distort(ctx, &mut chain, amp.drive * (1.0 + extra * 3.0));
            if let Some(second) = amp.second {
                distort(ctx, &mut chain, second);
            }
            filters(ctx, &mut chain, amp.cabinet);
        } else if extra > 0.0 {
            distort(ctx, &mut chain, 1.0 + extra * 30.0);
        }
        if let Some(eq) = &effects.eq {
            let bands = [("lowshelf", 200.0, eq.low.or(Some(0.0)), None), ("peaking", 1000.0, eq.mid.or(Some(0.0)), Some(0.8)), ("highshelf", 4000.0, eq.high.or(Some(0.0)), None)];
            filters(ctx, &mut chain, &bands);
        }
        let destination = ctx.destination();
        let last = chain.last().expect("the sound");
        last.connect(&destination);
        if let Some(reverb) = effects.reverb.as_deref() {
            let mut room = ctx.create_convolver();
            room.set_buffer(sound::audio_buffer(ctx, &space_echo(sound::room(reverb).ok_or_else(|| anyhow!("Unknown reverb \"{reverb}\""))?, seed)));
            let wet = ctx.create_gain();
            wet.gain().set_value(effects.mix.unwrap_or(0.2) as f32);
            last.connect(&room);
            room.connect(&wet);
            wet.connect(&destination);
        }
        Ok(())
    })?;
    let gain = rms(channels) / rms(&result).max(1e-9);
    scale(&mut result, gain);
    Ok(result)
}


// One part (or the drums, or an effect return) on its own, mixed: these add up to the song before the master.
struct Stem {
    name: String,
    role: String,
    channels: sound::Channels,
    level: f64, // its loudness in the mix (LUFS before the master)
    duck: bool, // breathes with the kick (bass, chords, pads, fx and the reverb; never the melody or drums)
    locks: bool, // a bass line meant to land with the kick (review checks it)
}

// What a stem's file name leaves out of an instrument name.
static NOT_A_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)[^a-z0-9]+").expect("name pattern"));

// The part's sound on its own: the SoundFont, the plucked string or a built-in synth (a double is a second,
// separately played take on the other side).
fn part_sound(score: &Score, played: &Played, pan: f64, seconds: f64, palm_mute: bool) -> Result<sound::Channels> {
    let tempo = score.tempo.unwrap_or(120.0);
    let plan = &played.plan;
    // Pads, and electric pianos, organs and guitars that comp, are two takes left and right by default: a wide
    // sound that still sums to mono cleanly (two performances, not a delayed copy).
    let stereo_family = matches!(plan.source, Source::Program(4 | 5 | 16..=31));
    let wide_pad = matches!(plan.source, Source::Program(_))
        && (plan.role == Role::Pad || (plan.role == Role::Chords && stereo_family))
        && plan.part.double.is_none()
        && plan.part.pan.is_none();
    let double = plan.part.double == Some(true) || wide_pad;
    let take = |n: usize, side: f64| -> Result<sound::Channels> {
        let (events, controls) = perform(score, played, n)?;
        let seed = score.seed.unwrap_or(1.0) * 101.0 + plan.seed + n as f64 * 7919.0;
        Ok(match &plan.source {
            Source::Pluck => placed(&pluck(&events, tempo, seconds, seed, palm_mute), side),
            Source::Synth(kind) => {
                // A synth keeps its stereo (unison voices spread): the pan moves its balance.
                let mut stereo = synth(kind, &events, tempo, seconds, seed);
                let angle = ((side.clamp(-1.0, 1.0) + 1.0) * std::f64::consts::PI) / 4.0;
                let (left, right) = (angle.cos() * std::f64::consts::SQRT_2, angle.sin() * std::f64::consts::SQRT_2);
                stereo[0].iter_mut().for_each(|v| *v *= left as f32);
                stereo[1].iter_mut().for_each(|v| *v *= right as f32);
                stereo
            }
            Source::Program(program) => {
                let cents = if double { if n == 0 { -4.0 } else { 4.0 } } else { 0.0 };
                synthesize(&part_midi(score, *program, side, &events, &controls, cents), seconds, score.sounds.as_deref())?
            }
        })
    };
    if double {
        let side = if wide_pad { if plan.role == Role::Pad { 0.75 } else { 0.45 } } else { 0.8 };
        let mut left = take(0, -side)?;
        add_into(&mut left, &take(1, side)?, 1.0);
        Ok(left)
    } else {
        take(0, pan)
    }
}

// Add one sound into another, sample by sample.
fn add_into(target: &mut [Vec<f32>], sound: &[Vec<f32>], level: f32) {
    for (into, from) in target.iter_mut().zip(sound) {
        for (a, b) in into.iter_mut().zip(from) {
            *a += b * level;
        }
    }
}

// Each part and the drums rendered, shaped for their role and balanced; plus the reverb and delay returns.
fn render_stems(score: &Score, arranged: &Arranged, seconds: f64) -> Result<Vec<Stem>> {
    let tempo = score.tempo.unwrap_or(120.0);
    let size = (seconds * f64::from(RATE)).ceil() as usize;
    let has_lead = arranged.parts.iter().any(|p| p.plan.role == Role::Lead && !p.events.is_empty());
    let mut reverb_in = vec![vec![0f32; size], vec![0f32; size]];
    let mut delay_in = vec![vec![0f32; size], vec![0f32; size]];
    let mut stems = Vec::new();
    for played in &arranged.parts {
        let plan = &played.plan;
        if played.events.is_empty() {
            continue;
        }
        let pan = default_pan(plan, &arranged.parts);
        let palm_mute = plan.part.rhythm.as_ref().is_some_and(|r| r.values().iter().any(|v| v.as_str() == "chug"));
        let mut channels = part_sound(score, played, pan, seconds, palm_mute)?;
        if let Some(fx) = &plan.part.fx {
            channels = part_effects(&channels, fx, seconds, score.seed.unwrap_or(1.0) + plan.seed)?;
        }
        if let Some(filter) = &plan.part.filter {
            let spans = arranged.spans.as_deref();
            sweep(&mut channels, |t| cutoff_at(score, filter, spans, t * tempo / 60.0));
        }
        // Distorted guitars keep the bite their cabinet gives them (no room-for-the-lead dip).
        let amped = plan.part.fx.as_ref().is_some_and(|fx| part_fx(fx).amp.is_some()) && plan.role == Role::Chords;
        if amped {
            eq(&mut channels, &[("highpass", 90.0, 0.7, 0.0), ("peaking", 320.0, 1.0, -2.0)]);
        } else {
            role_processing(&mut channels, plan.role);
        }
        // Balance: the part's loudness where it plays, set to its role's level (its "volume" trims around it).
        let measured = lufs(&channels);
        // Distorted guitars are a wall, as loud as the bass (their role level would leave them thin).
        let target = role_level(plan.role, has_lead) + trim(plan.part.volume) + if amped { 4.0 } else { 0.0 };
        let gain = if measured > -90.0 { (target - measured).clamp(-40.0, 40.0) } else { 0.0 };
        scale(&mut channels, 10f64.powf(gain / 20.0) * if plan.part.volume == Some(0.0) { 0.0 } else { 1.0 });
        section_dynamics(&mut channels, arranged, tempo);
        let (send, delay) = role_send(plan.role);
        add_into(&mut reverb_in, &channels, plan.part.send.unwrap_or(send).clamp(0.0, 1.0) as f32);
        add_into(&mut delay_in, &channels, plan.part.delay.unwrap_or(delay).clamp(0.0, 1.0) as f32);
        let level = if plan.part.volume == Some(0.0) { -120.0 } else { round_to(target, 1) };
        let duck = matches!(plan.role, Role::Bass | Role::Chords | Role::Pad | Role::Fx);
        let locks = plan.role == Role::Bass && plan.part.rhythm.as_ref().is_some_and(|r| r.values().iter().all(|v| ["lock", "bass", "808", "root-8ths"].contains(&v.as_str())));
        stems.push(Stem { name: plan.name.clone(), role: role_name(plan.role).to_string(), channels, level, duck, locks });
    }
    let drums = perform_drums(score, &arranged.drums)?;
    if !drums.is_empty() {
        let mut channels = synthesize(&drums_midi(score, kit_number(score)?, &drums), seconds, score.sounds.as_deref())?;
        // The drum bus: a little glue (2:1 on the loudest hits), then its level.
        let peak = channels.iter().flatten().fold(0f32, |m, v| m.max(v.abs()));
        compress(&mut channels, f64::from(peak) * 0.4, 2.0, 0.008, 0.12);
        let target = DRUM_LEVEL + trim(score.drums.as_ref().and_then(|d| d.volume).map(|v| v * 0.8 / 0.9));
        let measured = lufs(&channels);
        if measured > -90.0 {
            scale(&mut channels, 10f64.powf((target - measured).clamp(-40.0, 40.0) / 20.0));
        }
        section_dynamics(&mut channels, arranged, tempo);
        add_into(&mut reverb_in, &channels, 0.08);
        stems.push(Stem { name: "drums".to_string(), role: "drums".to_string(), channels, level: round_to(target, 1), duck: false, locks: false });
    }
    // The song's space: one reverb everything shares (front to back by how much each role sends), and a delay.
    let room = match &score.space {
        Some(SpaceSetting::Off(false)) => None,
        Some(SpaceSetting::Room(name)) => Some(sound::room(name).ok_or_else(|| anyhow!("Unknown space \"{name}\". Rooms: {}, or false for none.", sound::room_names().join(", ")))?),
        _ => sound::room("plate"),
    };
    if let Some(room) = room
        && rms(&reverb_in) > 1e-7
    {
        let mut channels = reverb_return(&reverb_in, room, score.seed.unwrap_or(1.0) * 31.0 + 5.0, seconds)?;
        channels.iter_mut().for_each(|c| c.resize(size, 0.0));
        stems.push(Stem { name: "reverb".to_string(), role: "reverb".to_string(), channels, level: 0.0, duck: true, locks: false });
    }
    if rms(&delay_in) > 1e-7 {
        let channels = delay_return(&delay_in, tempo);
        stems.push(Stem { name: "delay".to_string(), role: "delay".to_string(), channels, level: 0.0, duck: false, locks: false });
    }
    for stem in stems.iter_mut().filter(|s| s.role == "reverb" || s.role == "delay") {
        stem.level = round_to(lufs(&stem.channels), 1);
    }
    Ok(stems)
}

// Section dynamics: each section's energy is also its level (1.5 dB a step around energy 3, gliding over 80 ms), so
// a quiet verse and a full chorus differ the way a band's playing does, not only in how hard notes are struck.
fn section_dynamics(channels: &mut [Vec<f32>], arranged: &Arranged, tempo: f64) {
    let Some(spans) = &arranged.spans else { return };
    let rate = f64::from(RATE);
    let at = |beat: f64| (beat * 60.0 / tempo * rate) as usize;
    let glide = 0.08 * rate;
    let level = |span: &Span| 10f64.powf(1.5 * (span.energy - 3.0) / 20.0);
    for (k, span) in spans.iter().enumerate() {
        let before = if k > 0 { level(&spans[k - 1]) } else { level(span) };
        let (from, to) = (at(span.start), if k + 1 < spans.len() { at(spans[k + 1].start) } else { usize::MAX });
        for channel in channels.iter_mut() {
            let end = to.min(channel.len());
            for (i, v) in channel.iter_mut().enumerate().take(end).skip(from.min(end)) {
                let t = ((i - from) as f64 / glide).min(1.0);
                *v *= (before + (level(span) - before) * t) as f32;
            }
        }
    }
}

// Sidechain: turn the music down by `db` the moment each kick hits, coming back up over about a third of a beat,
// so the kick punches through and the music breathes with it.
fn duck_under(music: &mut [Vec<f32>], kicks: &[f64], db: f64, tempo: f64) {
    let rate = f64::from(RATE);
    let depth = 1.0 - 10f64.powf(-db / 20.0);
    let attack = 0.004 * rate;
    let recover = (0.3 * 60.0 * rate) / tempo;
    let mut gain = vec![1f64; music[0].len()];
    for kick in kicks {
        let at = js_round(kick * rate);
        let mut i = (at - attack).max(0.0);
        let stop = (gain.len() as f64).min(at + 5.0 * recover);
        while i < stop {
            let duck = if i < at { depth * (1.0 - (at - i) / attack) } else { depth * (-(i - at) / recover).exp() };
            gain[i as usize] = gain[i as usize].min(1.0 - duck);
            i += 1.0;
        }
    }
    for channel in music.iter_mut() {
        for (v, g) in channel.iter_mut().zip(&gain) {
            *v *= *g as f32;
        }
    }
}

/// Play a score.json into a sound (.wav/.mp3) or write its .mid. stems: also save each part in this folder.
/// Answers what was made: `beats`, `seconds` (the music) and `duration` (with the tail), each stem's `balance`
/// (its level before the master), `advice` from `check`, and `stems` when asked.
pub fn compose(score_file: &str, output: &str, stems: Option<&str>) -> Result<Answer> {
    let stems = stems.filter(|folder| !folder.is_empty());
    let mut raw = read_json(score_file)?;
    let lint = lint_keys(&raw);
    let midi_only = Regex::new(r"(?i)\.midi?$")?.is_match(output);
    if midi_only {
        // A .mid file is just the notes: the master and the part effects are not used, so they are not checked.
        if let Some(fields) = raw.as_object_mut() {
            fields.shift_remove("master");
        }
        for part in raw["tracks"].as_array_mut().into_iter().flatten() {
            if let Some(fields) = part.as_object_mut() {
                fields.shift_remove("fx");
            }
        }
    } else {
        check_master(&raw["master"])?;
        check_eq(&raw)?;
    }
    let score: Score = serde_json::from_value(raw).map_err(|error| anyhow!("{score_file}: {error}"))?;
    if let Some(folder) = stems.filter(|f| Path::new(f).exists() && !Path::new(f).is_dir()) {
        bail!("--stems is a folder for the part files; {folder} is a file.");
    }
    let tempo = score.tempo.unwrap_or(120.0);
    let arranged = arrange(&score)?;
    let beats = (arranged.bars * score.beats_per_bar.unwrap_or(4.0)).max(arranged.beats);
    let seconds = round((beats * 60.0) / tempo);
    let mut result = json!({ "tempo": tempo, "beats": round(beats), "seconds": seconds });
    if let Some(sections) = section_times(&score)? {
        result["sections"] = json!(sections);
    }
    let advice: Vec<Value> = lint.into_iter().chain(check_arranged(&score, &arranged)?.0).filter(|i| i.severity != "low").map(|i| json!(i.text())).collect();
    if !advice.is_empty() {
        result["advice"] = json!(advice);
    }
    if midi_only {
        std::fs::write(output, score_to_midi(&score, &MidiOptions::default())?.midi)?;
        return answer(result);
    }
    // The musical length plus a moment for the last notes and the reverb to ring, faded out, then mastered.
    let tail = score.tail.unwrap_or(1.5).clamp(0.0, 30.0);
    let length = seconds + tail;
    result["duration"] = json!(round(length));
    let master = master_settings(score.master.as_ref())?;
    if arranged.parts.iter().all(|p| p.events.is_empty()) && arranged.drums.is_empty() {
        bail!("The score has no notes. Add \"tracks\" (notes, melody or chords) or \"drums\".");
    }
    let mut parts = render_stems(&score, &arranged, length)?;
    // The music ducks under the kick (not the melody or the drums themselves).
    let kicks: Vec<f64> = perform_drums(&score, &arranged.drums)?.iter().filter(|e| e.pitch == drum("kick") || e.pitch == drum("kick2")).map(|e| (e.beat * 60.0) / tempo).collect();
    if let Some(master) = master.filter(|m| m.duck > 0.0 && !kicks.is_empty()) {
        for stem in parts.iter_mut().filter(|s| s.duck) {
            duck_under(&mut stem.channels, &kicks, master.duck, tempo);
        }
    }
    let size = (length * f64::from(RATE)).ceil() as usize;
    let mut channels = vec![vec![0f32; size], vec![0f32; size]];
    for stem in &parts {
        add_into(&mut channels, &stem.channels, 1.0);
    }
    if let Some(riser) = risers(&score, length)? {
        // At its peak the riser is about as loud as the song (a swell grows as time², so its peak is √5 × its average).
        let sounding: Vec<Vec<f32>> = riser.iter().map(|c| c.iter().copied().filter(|v| *v != 0.0).collect()).collect();
        let level = (0.8 * rms(&channels)) / (5f64.sqrt() * rms(&sounding)).max(1e-9);
        let leveled: Vec<Vec<f32>> = riser.iter().map(|c| c.iter().map(|v| v * level as f32).collect()).collect();
        add_into(&mut channels, &leveled, 1.0);
        parts.push(Stem { name: "riser".to_string(), role: "fx".to_string(), level: round_to(lufs(&leveled), 1), channels: leveled, duck: false, locks: false });
    }
    // "stop": cut the whole mix for the beat before the section, ringing notes and echoes too (10 ms fades, no
    // clicks); then the fade at the end. Each stem gets the same, so the stems add up to the mix.
    let rate = f64::from(RATE);
    let mut shape = vec![1f32; size];
    for span in arranged.spans.iter().flatten() {
        if span.into != "stop" || span.start == 0.0 {
            continue;
        }
        let from = js_round(((span.start - 1.0) * 60.0 * rate) / tempo) as usize;
        let to = js_round((span.start * 60.0 * rate) / tempo) as usize;
        let fade = js_round(0.01 * rate) as usize;
        for (i, s) in shape.iter_mut().enumerate().take(to.min(size)).skip(from) {
            let level = ((from + fade) as f64 - i as f64).max(i as f64 - (to - fade) as f64) / fade as f64;
            *s *= level.clamp(0.0, 1.0) as f32;
        }
    }
    let fade_start = (((seconds + tail / 3.0) * rate).floor() as usize).min(size);
    for (i, s) in shape.iter_mut().enumerate().skip(fade_start) {
        *s *= 1.0 - (i - fade_start) as f32 / (size - fade_start).max(1) as f32;
    }
    for channel in channels.iter_mut().chain(parts.iter_mut().flat_map(|s| s.channels.iter_mut())) {
        for (v, s) in channel.iter_mut().zip(&shape) {
            *v *= s;
        }
    }
    // Gain staging: the mix goes into the master at -20 LUFS, in 32-bit float all the way to the limiter.
    let level = lufs(&channels);
    let gain = if level > -90.0 { 10f64.powf((-20.0 - level) / 20.0) } else { 1.0 };
    scale(&mut channels, gain);
    with_temp_dir(|folder| {
        let raw = file_in(folder, "raw.wav");
        sound::write_wav(&raw, &channels, RATE)?;
        match &master {
            Some(master) => master_mix(&raw, output, master, folder),
            None => sound::normalize(&raw, output).map(|_| ()),
        }
    })?;
    // The balance: each stem's loudness against the drums (or the loudest stem).
    let reference = parts.iter().find(|s| s.role == "drums").map(|s| s.level).unwrap_or_else(|| parts.iter().map(|s| s.level).fold(-120.0, f64::max));
    let balance: Map<String, Value> = parts.iter().filter(|s| s.level > -100.0).map(|s| (s.name.clone(), json!(round_to(s.level - reference, 1)))).collect();
    result["balance"] = json!(balance);
    if let Some(folder) = stems {
        std::fs::create_dir_all(folder)?;
        let mut files = Vec::new();
        let mut manifest = Vec::new();
        for stem in &parts {
            let file = path_string(Path::new(folder).join(format!("{}.wav", stem.name)));
            let mut out = stem.channels.clone();
            scale(&mut out, gain);
            sound::write_wav(&file, &out, RATE)?;
            manifest.push(json!({ "file": format!("{}.wav", stem.name), "role": stem.role, "level": stem.level, "locks": stem.locks }));
            files.push(file);
        }
        let notes = "These add up to the mix before the master (the master's compressor, tone and limiter come after).";
        write_json_file(Path::new(folder).join("stems.json"), &json!({ "tempo": tempo, "beatsPerBar": score.beats_per_bar.unwrap_or(4.0), "stems": manifest, "notes": notes }))?;
        result["stems"] = json!(files);
    }
    answer(result)
}

// A noise "riser" before each section led into with "riser" or "build": white noise that brightens and swells
// over the last two bars and stops right on the downbeat. Returns a stereo sound, or nothing.
fn risers(score: &Score, seconds: f64) -> Result<Option<sound::Channels>> {
    let spans: Vec<Span> = arrangement(score)?.unwrap_or_default().into_iter().filter(|s| (s.into == "riser" || s.into == "build") && s.start > 0.0).collect();
    if spans.is_empty() {
        return Ok(None);
    }
    let rate = f64::from(RATE);
    let seconds_per_beat = 60.0 / score.tempo.unwrap_or(120.0);
    let size = (seconds * rate).ceil() as usize;
    let mut out = vec![vec![0f32; size], vec![0f32; size]];
    let mut noise = Noise::new(score.seed.unwrap_or(1.0) * 17.0 + 3.0);
    for span in &spans {
        let end = js_round(span.start * seconds_per_beat * rate) as usize;
        let length = end.min(js_round(2.0 * score.beats_per_bar.unwrap_or(4.0) * seconds_per_beat * rate) as usize);
        for channel in out.iter_mut() {
            let (mut low, mut band) = (0.0, 0.0); // a simple resonant filter (state variable), swept from 300 Hz up to 9 kHz
            for i in 0..length {
                let t = i as f64 / length as f64;
                let f = 2.0 * (std::f64::consts::PI * 300.0 * 30f64.powf(t) / rate).sin();
                let high = noise.signed() - low - 0.6 * band;
                band += f * high;
                low += f * band;
                let fade = 1f64.min((length - i) as f64 / (0.005 * rate)); // 5 ms off at the very end, no click
                let at = end - length + i;
                if at < channel.len() {
                    channel[at] += (band * t * t * fade) as f32;
                }
            }
        }
    }
    Ok(Some(out))
}

// ---------- Master stage ----------

// The score's "master" as written: a preset name, a preset with tweaks ({"preset": "edm", "duck": 8}), or false (none).
// Checked from the JSON itself, so a wrong tweak is explained rather than refused by the score's types.
fn check_master(master: &Value) -> Result<()> {
    let names: Vec<&str> = MASTERS.iter().map(|(name, _)| *name).collect();
    let (preset, tweaks) = match master {
        Value::String(preset) => (Value::String(preset.clone()), Map::new()),
        Value::Object(fields) => {
            let mut tweaks = fields.clone();
            (tweaks.shift_remove("preset").unwrap_or_else(|| json!("balanced")), tweaks)
        }
        _ => return Ok(()), // false (none), or missing (balanced)
    };
    if !preset.as_str().is_some_and(|p| names.contains(&p)) {
        bail!("Unknown master \"{}\". Presets: {}, or false for none.", js_value(&preset), names.join(", "));
    }
    for (key, value) in &tweaks {
        if !["duck", "ratio", "threshold", "low", "high", "lufs"].contains(&key.as_str()) || !value.is_number() {
            bail!("master takes \"preset\" and the numbers duck, ratio, threshold, low, high, lufs (got {key}).");
        }
    }
    Ok(())
}

// The master settings for a score: its preset (default "balanced") with its tweaks, or None for `false`.
fn master_settings(master: Option<&MasterSetting>) -> Result<Option<Master>> {
    let (preset, tweaks) = match master {
        Some(MasterSetting::Off(false)) => return Ok(None),
        Some(MasterSetting::Preset(preset)) => (preset.as_str(), MasterTweaks::default()),
        Some(MasterSetting::Tweaks(tweaks)) => (tweaks.preset.as_deref().unwrap_or("balanced"), tweaks.clone()),
        Some(MasterSetting::Off(true)) | None => ("balanced", MasterTweaks::default()),
    };
    let Some((_, base)) = MASTERS.iter().find(|(name, _)| *name == preset) else {
        let names: Vec<&str> = MASTERS.iter().map(|(name, _)| *name).collect();
        bail!("Unknown master \"{preset}\". Presets: {}, or false for none.", names.join(", "));
    };
    Ok(Some(Master {
        duck: tweaks.duck.unwrap_or(base.duck),
        ratio: tweaks.ratio.unwrap_or(base.ratio),
        threshold: tweaks.threshold.unwrap_or(base.threshold),
        low: tweaks.low.unwrap_or(base.low),
        high: tweaks.high.unwrap_or(base.high),
        lufs: tweaks.lufs.unwrap_or(base.lufs),
    }))
}

// Each part's fx.eq as written: only "low", "mid" and "high", as numbers from -24 to 24.
fn check_eq(score: &Value) -> Result<()> {
    for part in score["tracks"].as_array().into_iter().flatten() {
        for (band, gain) in part["fx"]["eq"].as_object().into_iter().flatten() {
            if !["low", "mid", "high"].contains(&band.as_str()) || gain.as_f64().is_none_or(|g| g.abs() > 24.0) {
                bail!("fx.eq takes \"low\", \"mid\" and \"high\" in dB, from -24 to 24 (got {band}: {}).", js_value(gain));
            }
        }
    }
    Ok(())
}

// Glue, tone and loudness: shelves, a slow compressor, then a limiter that runs at 4× the sample rate
// (so peaks between samples are caught too) and brings the song to the target loudness.
fn master_mix(raw: &str, output: &str, master: &Master, folder: &Path) -> Result<()> {
    let glued = file_in(folder, "glued.wav");
    let tone = [
        format!("lowshelf=g={}:f=100:w=0.7", js(master.low)),
        format!("highshelf=g={}:f=8000:w=0.7", js(master.high)),
        format!("acompressor=threshold={}:ratio={}:attack=30:release=250:knee=4:detection=rms", 10f64.powf(master.threshold / 20.0), js(master.ratio)),
    ];
    ffmpeg(&strings!["-i", raw, "-af", tone.join(","), "-c:a", "pcm_f32le", &glued])?; // 32-bit float: nothing clips before the limiter
    // The limiter takes off a little loudness when it works, so measure and correct once.
    let mut gain = master.lufs - listen::loudness(&glued)?.lufs;
    for _ in 0..2 {
        let limit = format!("volume={}dB,aresample=192000,alimiter=limit={}:attack=2:release=60:level=false,aresample=48000", to_fixed(gain, 2), 10f64.powf(-1.2 / 20.0));
        ffmpeg(&strings!["-i", &glued, "-af", limit, output])?;
        let off = master.lufs - listen::loudness(output)?.lufs;
        if off.abs() < 0.4 {
            break;
        }
        gain += off;
    }
    Ok(())
}


// ---------- check: what a producer would say about the writing ----------

/// One thing `check` or `compose` noticed: how much it matters (high, medium, low), where, and what to do.
#[derive(Debug, Clone, Serialize)]
struct Issue {
    severity: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    bar: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    part: Option<String>,
    problem: String,
    fix: String,
}

impl Issue {
    fn new(severity: &'static str, bar: Option<f64>, part: Option<&str>, problem: String, fix: impl Into<String>) -> Issue {
        Issue { severity, bar, part: part.map(str::to_string), problem, fix: fix.into() }
    }
    fn text(&self) -> String {
        let place = match (&self.part, self.bar) {
            (Some(part), Some(bar)) => format!("{part}, bar {bar}: "),
            (Some(part), None) => format!("{part}: "),
            (None, Some(bar)) => format!("bar {bar}: "),
            (None, None) => String::new(),
        };
        format!("{place}{} → {}", self.problem, self.fix)
    }
}

// Keys a score does not know (usually a typo: "volum", "melodie"), with their JSON path.
fn lint_keys(raw: &Value) -> Vec<Issue> {
    let mut issues = Vec::new();
    let mut unknown = |path: String, key: &str, known: &[&str]| {
        let near = closest(key, known).map(|k| format!(" (did you mean \"{k}\"?)")).unwrap_or_default();
        issues.push(Issue::new("high", None, None, format!("{path}.{key} is not a score key{near}, so it does nothing"), format!("keys here: {}", known.join(", "))));
    };
    for key in raw.as_object().into_iter().flatten().map(|(k, _)| k) {
        if !SCORE_KEYS.contains(&key.as_str()) {
            unknown("score".to_string(), key, SCORE_KEYS);
        }
    }
    for (n, part) in raw["tracks"].as_array().into_iter().flatten().enumerate() {
        for key in part.as_object().into_iter().flatten().map(|(k, _)| k) {
            if !PART_KEYS.contains(&key.as_str()) {
                unknown(format!("tracks[{n}]"), key, PART_KEYS);
            }
        }
    }
    for (n, section) in raw["sections"].as_array().into_iter().flatten().enumerate() {
        for key in section.as_object().into_iter().flatten().map(|(k, _)| k) {
            if !SECTION_KEYS.contains(&key.as_str()) {
                unknown(format!("sections[{n}]"), key, SECTION_KEYS);
            }
        }
    }
    for key in raw["drums"].as_object().into_iter().flatten().map(|(k, _)| k) {
        if !DRUM_KEYS.contains(&key.as_str()) {
            unknown("drums".to_string(), key, DRUM_KEYS);
        }
    }
    issues
}

// The chords a part sounds: at each moment a note starts, every note sounding (held-over notes too), sorted.
fn chords_played(events: &[Event]) -> Vec<(f64, Vec<f64>)> {
    let mut onsets: Vec<f64> = events.iter().map(|e| e.beat).collect();
    onsets.sort_by(f64::total_cmp);
    onsets.dedup_by(|a, b| (*a - *b).abs() < 0.07);
    onsets
        .into_iter()
        .map(|t| {
            let mut notes: Vec<f64> = events.iter().filter(|e| e.beat <= t + 0.07 && t < e.beat + e.length - 1e-6).map(|e| e.pitch).collect();
            notes.sort_by(f64::total_cmp);
            notes.dedup();
            (t, notes)
        })
        .collect()
}

fn mean(values: &[f64]) -> Option<f64> {
    if values.is_empty() { None } else { Some(values.iter().sum::<f64>() / values.len() as f64) }
}

// The writing, measured: voice movement, melody rhythm and register, bass and kick, harmony across the song,
// how the melody develops; and what to fix (bars count from 1).
fn check_arranged(score: &Score, arranged: &Arranged) -> Result<(Vec<Issue>, Map<String, Value>)> {
    let beats_per_bar = score.beats_per_bar.unwrap_or(4.0);
    let bar_of = |beat: f64| (beat / beats_per_bar).floor() + 1.0;
    let mut issues = Vec::new();
    let mut measured = Map::new();
    let parts = &arranged.parts;
    let of_role = |roles: &[Role]| -> Vec<&Played> { parts.iter().filter(|p| roles.contains(&p.plan.role) && p.plan.part.volume != Some(0.0)).collect() };
    let leads = of_role(&[Role::Lead]);
    let comps = of_role(&[Role::Chords, Role::Pad]);
    let basses = of_role(&[Role::Bass]);
    let label = |p: &Played| format!("track {} ({})", p.plan.index + 1, role_name(p.plan.role));
    let lead_notes: Vec<Event> = leads.iter().flat_map(|p| p.events.iter().copied()).collect();
    let comp_notes: Vec<Event> = comps.iter().flat_map(|p| p.events.iter().copied()).collect();

    // Voice leading: how far each voice moves when the chord changes.
    let mut moves = Vec::new();
    let mut mud: Option<(f64, String)> = None;
    for p in &comps {
        let mut before: Option<Vec<f64>> = None;
        for (at, notes) in chords_played(&p.events) {
            if notes.len() < 3 {
                continue;
            }
            if mud.is_none() && p.plan.family != Family::Guitar && notes.windows(2).any(|w| w[0] < 48.0 && w[1] - w[0] < 5.0) {
                mud = Some((bar_of(at), label(p)));
            }
            if let Some(b) = &before
                && *b != notes
            {
                let m = if b.len() == notes.len() {
                    notes.iter().zip(b).map(|(x, y)| (x - y).abs()).sum::<f64>() / notes.len() as f64
                } else {
                    notes.iter().map(|x| b.iter().map(|y| (x - y).abs()).fold(f64::INFINITY, f64::min)).sum::<f64>() / notes.len() as f64
                };
                if p.plan.family != Family::Guitar {
                    moves.push(m);
                }
            }
            before = Some(notes);
        }
    }
    let voice_movement = mean(&moves);
    if let Some(m) = voice_movement {
        measured.insert("voiceMovement".into(), json!(round_to(m, 2)));
        if m > 3.0 {
            issues.push(Issue::new(
                if m > 4.0 { "high" } else { "medium" },
                None,
                None,
                format!("the chords jump: each voice moves {} semitones per change on average (smooth writing moves 1-2)", js(round_to(m, 1))),
                "let the parts follow the harmony with their default voicing (no \"octave\"/\"voicing\": \"root\"), or write closer inversions (C G/B Am)",
            ));
        }
    }
    if let Some((bar, part)) = mud {
        issues.push(Issue::new("medium", Some(bar), Some(&part), "close chord notes under C3 sound muddy".into(), "raise the part's \"octave\", or play only the root and fifth down there"));
    }

    // The melody: off-beat notes, how it develops, how it is played, and whether it sits above the chords.
    if !lead_notes.is_empty() {
        let onsets: Vec<f64> = lead_notes.iter().map(|e| e.beat).collect();
        let off = onsets.iter().filter(|b| (*b - b.round()).abs() > 0.02).count() as f64 / onsets.len() as f64;
        measured.insert("melodyOffbeat".into(), json!(round_to(off, 2)));
        if off == 0.0 && onsets.len() >= 12 {
            issues.push(Issue::new(
                "medium",
                None,
                Some(&label(leads[0])),
                "every melody note starts on a beat: it sounds mechanical".into(),
                "add pickups and syncopation: start phrases on an \"and\" (- :0.5 first), anticipate the downbeat (G4:0.5 A4:1.5), use dotted rhythms",
            ));
        }
        let mut masked = 0;
        let mut first_masked = None;
        for e in &lead_notes {
            let top = comp_notes.iter().filter(|c| c.beat <= e.beat + 1e-6 && e.beat < c.beat + c.length - 1e-6).map(|c| c.pitch).fold(f64::NEG_INFINITY, f64::max);
            if e.pitch <= top {
                masked += 1;
                first_masked.get_or_insert(bar_of(e.beat));
            }
        }
        let share = f64::from(masked) / lead_notes.len() as f64;
        measured.insert("masking".into(), json!(round_to(share, 2)));
        if share > 0.25 {
            issues.push(Issue::new(
                if share > 0.5 { "high" } else { "medium" },
                first_masked,
                Some(&label(leads[0])),
                format!("{}% of melody notes are at or under the chords' top note: the tune gets lost in them", js(round(share * 100.0))),
                "move the melody up an octave, or the chord part down (\"octave\": 3); the default voicings stay under a melody",
            ));
        }
        // Development: how many different bars of melody there are.
        let mut bars: HashMap<i64, Vec<(i64, i64)>> = HashMap::new();
        for e in &lead_notes {
            let bar = (e.beat / beats_per_bar).floor() as i64;
            bars.entry(bar).or_default().push((e.pitch as i64, ((e.beat - bar as f64 * beats_per_bar) * 100.0).round() as i64));
        }
        let mut shapes: Vec<Vec<(i64, i64)>> = bars.values().cloned().map(|mut v| {
            v.sort();
            v
        }).collect();
        let total = shapes.len();
        shapes.sort();
        shapes.dedup();
        let variety = shapes.len() as f64 / total.max(1) as f64;
        measured.insert("melodyVariety".into(), json!(round_to(variety, 2)));
        if variety < 0.3 && total >= 8 {
            issues.push(Issue::new(
                "medium",
                None,
                Some(&label(leads[0])),
                format!("the melody repeats one short phrase unchanged ({} different bars in {total})", shapes.len()),
                "develop it: answer the phrase ($hook then $hook+2 or $hook[:3] with a new ending), give the chorus its own melody ({\"verse\": ..., \"chorus\": ...})",
            ));
        }
        let velocities: Vec<f64> = lead_notes.iter().map(|e| e.velocity).collect();
        let average = mean(&velocities).unwrap_or(0.0);
        let spread = (velocities.iter().map(|v| (v - average).powi(2)).sum::<f64>() / velocities.len() as f64).sqrt();
        measured.insert("melodyDynamics".into(), json!(round_to(spread, 1)));
        if spread < 3.0 && lead_notes.len() >= 12 {
            issues.push(Issue::new("low", None, Some(&label(leads[0])), "every melody note is played equally hard".into(), "leave out fixed @velocities, or accent a few notes (>E5)"));
        }
    } else if !comps.is_empty() {
        measured.insert("melody".into(), json!(false));
    }

    // Bass and kick: in grooves they land together. Measured both ways (the sparser of the two counts), and only
    // for bass lines meant to sit on the kick (an off-beat or walking bass is between the kicks on purpose).
    let kicks: Vec<f64> = arranged.drums.iter().filter(|e| e.pitch == drum("kick") || e.pitch == drum("kick2")).map(|e| e.beat).collect();
    let mut locks = Vec::new();
    for p in basses.iter().filter(|p| !p.plan.part.rhythm.as_ref().is_some_and(|r| r.values().iter().any(|v| ["offbeat", "walking"].contains(&v.as_str())))) {
        let bars_with_kicks: Vec<f64> = kicks.iter().map(|k| (k / beats_per_bar).floor()).collect();
        let notes: Vec<f64> = p.events.iter().map(|e| e.beat).filter(|b| bars_with_kicks.contains(&(b / beats_per_bar).floor())).collect();
        let near: Vec<f64> = kicks.iter().copied().filter(|k| notes.iter().any(|b| (b / beats_per_bar).floor() == (k / beats_per_bar).floor())).collect();
        if notes.len() >= 8 {
            let together = notes.iter().filter(|b| near.iter().any(|k| (k - *b).abs() < 0.06)).count() as f64;
            locks.push((together / notes.len().min(near.len()).max(1) as f64, p));
        }
    }
    if let Some((locked, p)) = locks.iter().min_by(|a, b| a.0.total_cmp(&b.0)) {
        measured.insert("bassKickLock".into(), json!(round_to(*locked, 2)));
        if *locked < 0.5 {
            issues.push(Issue::new(
                "medium",
                None,
                Some(&label(p)),
                format!("only {}% of the bass and kick hits land together: the low end flams", js(round(locked * 100.0))),
                "\"rhythm\": \"lock\" plays the bass with the kick (plus walk-ups into chord changes)",
            ));
        }
    }
    if let Some(p) = basses.iter().find(|p| !matches!(p.plan.source, Source::Synth(_)) && p.events.iter().any(|e| e.pitch < 28.0)) {
        issues.push(Issue::new("medium", None, Some(&label(p)), "bass notes under E1 are felt, not heard (phones and laptops lose them)".into(), "raise the bass an octave (\"octave\": 2), or use \"synth:808\" or \"synth:sub\" for a deep sub"));
    }

    // Harmony across the song: one loop in every section, or real changes? Read from the chords the parts play
    // (each beat's chord), so passing notes and voicings do not count.
    let total_beats = (arranged.bars * beats_per_bar).round().max(1.0) as usize;
    let mut beat_chords: Vec<Option<String>> = vec![None; total_beats];
    for p in parts.iter().filter(|p| matches!(p.plan.role, Role::Chords | Role::Pad | Role::Bass)) {
        for w in &p.windows {
            let id = format!("{}{:?}/{:?}", w.chord.root, w.chord.tones, w.chord.bass);
            let from = w.beat.round().max(0.0) as usize;
            let to = ((w.beat + w.length).round() as usize).min(total_beats);
            for slot in beat_chords.iter_mut().take(to).skip(from) {
                slot.get_or_insert_with(|| id.clone());
            }
        }
    }
    let per_bar = beats_per_bar.round().max(1.0) as usize;
    let bar_chords: Vec<Option<String>> = beat_chords
        .chunks(per_bar)
        .map(|beats| if beats.iter().all(Option::is_none) { None } else { Some(beats.iter().map(|b| b.clone().unwrap_or_default()).collect::<Vec<_>>().join(" ")) })
        .collect();
    let sounding: Vec<usize> = (0..bar_chords.len()).filter(|b| bar_chords[*b].is_some()).collect();
    let mut loop_bars = Value::Null;
    for p in 1..=16 {
        let pairs: Vec<(usize, usize)> = sounding.iter().map(|b| (*b, b + p)).filter(|(_, c)| *c < bar_chords.len() && bar_chords[*c].is_some()).collect();
        if pairs.len() >= 8 && pairs.iter().filter(|(a, c)| bar_chords[*a] == bar_chords[*c]).count() as f64 / pairs.len() as f64 >= 0.9 {
            loop_bars = json!(p);
            break;
        }
    }
    measured.insert("harmonyLoopBars".into(), loop_bars.clone());
    if let Some(spans) = &arranged.spans {
        let progressions: Vec<Vec<String>> = spans
            .iter()
            .map(|span| {
                let first = (span.start / beats_per_bar).round() as usize;
                (first..first + span.bars as usize).filter_map(|b| bar_chords.get(b).cloned().flatten()).collect::<Vec<String>>()
            })
            .filter(|seq| !seq.is_empty())
            .collect();
        // Two sections share their harmony when the shorter one's bars start the longer one.
        let mut distinct: Vec<&Vec<String>> = Vec::new();
        for p in &progressions {
            if !distinct.iter().any(|d| d.iter().zip(p.iter()).all(|(a, b)| a == b)) {
                distinct.push(p);
            }
        }
        measured.insert("sectionHarmonies".into(), json!(distinct.len()));
        if progressions.len() >= 3 && distinct.len() == 1 {
            issues.push(Issue::new(
                "high",
                None,
                None,
                "every section plays the same chords: the song is one loop".into(),
                "give sections their own \"chords\" (a verse, a pre-chorus that lifts, a chorus that lands), e.g. {\"name\": \"chorus\", \"bars\": 8, \"chords\": \"F G Am C\"}",
            ));
        }
    }

    // Ranges: notes an instrument cannot play (well).
    for p in parts {
        let (low, high) = instrument_range(&p.plan.source);
        if let Some(e) = p.events.iter().find(|e| e.pitch < low - 1e-6 || e.pitch > high + 1e-6) {
            issues.push(Issue::new("medium", Some(bar_of(e.beat)), Some(&label(p)), format!("note {} is outside this instrument's range", js(e.pitch)), "move it by an octave, or choose an instrument that reaches it"));
        }
    }

    // The whole band repeating itself exactly for 16 bars or more.
    let mut signature: Vec<Vec<(i64, i64, i64)>> = vec![Vec::new(); arranged.bars.max(1.0) as usize];
    for (n, p) in parts.iter().enumerate() {
        for e in &p.events {
            let bar = (e.beat / beats_per_bar).floor() as usize;
            if let Some(s) = signature.get_mut(bar) {
                s.push((n as i64, e.pitch as i64, ((e.beat - bar as f64 * beats_per_bar) * 48.0).round() as i64));
            }
        }
    }
    signature.iter_mut().for_each(|s| s.sort());
    let mut run = 0;
    let mut longest = 0;
    for b in 8..signature.len() {
        if !signature[b].is_empty() && signature[b] == signature[b - 8] {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    measured.insert("identicalBars".into(), json!(longest));
    if longest >= 16 {
        issues.push(Issue::new("low", None, None, format!("the whole arrangement repeats itself note for note for {longest} bars"), "vary the repeat: a counter-line, a different drum section, the melody up an octave, a new chord at the end"));
    }
    Ok((issues, measured))
}

/// Check a score's writing without playing it (milliseconds): chords that loop through every section, chords that
/// jump, a melody buried in the chords or stuck on the beat, a bass that flams with the kick, muddy low chords,
/// notes out of range, unknown keys. Answers issues (with bars and fixes) and the measurements.
pub fn check(score_file: &str) -> Result<Answer> {
    let raw = read_json(score_file)?;
    let mut issues = lint_keys(&raw);
    let score: Score = serde_json::from_value(raw).map_err(|error| anyhow!("{score_file}: {error}"))?;
    let arranged = arrange(&score)?;
    let (found, measured) = check_arranged(&score, &arranged)?;
    issues.extend(found);
    let rank = |s: &str| match s {
        "high" => 0,
        "medium" => 1,
        _ => 2,
    };
    issues.sort_by_key(|i| rank(i.severity));
    let verdict = match issues.first().map(|i| i.severity) {
        Some("high") => "fix the high ones before you render",
        Some("medium") => "good, with a few things to improve",
        _ => "well written",
    };
    answer(json!({ "verdict": verdict, "issues": issues, "measured": measured }))
}

// ---------- review: what a producer would hear ----------

// A rough tonal balance of a finished pop mix: each octave band in dB against the whole sound
// (31 Hz ... 16 kHz, like listen bands). Genres shift it (see GENRES); a reference track is the better yardstick.
const TYPICAL_MIX: [f64; 10] = [-14.0, -7.0, -6.0, -8.0, -10.0, -12.0, -15.0, -18.0, -22.0, -30.0];

/// The genres review knows: how each shifts the typical balance (low end, presence, air, in dB) and what is normal
/// for it (a squashed loudness range, no build).
pub const GENRES: &[(&str, f64, f64, f64, bool, bool)] = &[
    // name, low, presence, air, squashed is normal, flat energy is normal
    ("pop", 0.0, 0.0, 0.0, false, false),
    ("edm", 3.0, 0.0, 0.0, true, false),
    ("house", 3.0, 0.0, 0.0, true, true),
    ("hiphop", 3.5, -1.0, -2.0, true, true),
    ("trap", 4.0, -1.0, 0.0, true, true),
    ("rnb", 2.5, -1.0, -2.0, true, false),
    ("lofi", 1.0, -3.0, -8.0, true, true),
    ("rock", -1.0, 2.0, -1.0, true, false),
    ("metal", -1.0, 2.5, -2.0, true, false),
    ("jazz", -3.0, -1.0, -3.0, false, true),
    ("folk", -3.0, 0.0, -2.0, false, false),
    ("acoustic", -3.0, 0.0, -2.0, false, false),
    ("country", -2.0, 1.0, -1.0, false, false),
    ("cinematic", -1.0, -3.0, -6.0, false, false),
    ("orchestral", -3.0, -3.0, -10.0, false, false),
    ("ambient", -2.0, -2.0, -5.0, false, true),
];

// A 12-note profile (C, C#, … B) of each stretch of a sound: how much of each pitch it has, 80 Hz-2 kHz.
fn chroma(mono: &[f32], times: &[f64]) -> Vec<[f64; 12]> {
    use rustfft::{FftPlanner, num_complex::Complex};
    const SIZE: usize = 8192;
    let rate = f64::from(RATE);
    let fft = FftPlanner::<f64>::new().plan_fft_forward(SIZE);
    let window: Vec<f64> = (0..SIZE).map(|i| 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / (SIZE - 1) as f64).cos()).collect();
    let bins: Vec<(usize, usize)> = (1..SIZE / 2)
        .filter_map(|k| {
            let f = k as f64 * rate / SIZE as f64;
            if !(80.0..2000.0).contains(&f) {
                return None;
            }
            let pitch = 69.0 + 12.0 * (f / 440.0).log2();
            Some((k, (pitch.round() as i64).rem_euclid(12) as usize))
        })
        .collect();
    times
        .windows(2)
        .map(|w| {
            let (from, to) = ((w[0] * rate) as usize, ((w[1] * rate) as usize).min(mono.len()));
            let mut profile = [0f64; 12];
            let mut at = from;
            while at + SIZE <= to.max(from + SIZE).min(mono.len()) {
                let mut buffer: Vec<Complex<f64>> = (0..SIZE).map(|i| Complex::new(f64::from(mono[at + i]) * window[i], 0.0)).collect();
                fft.process(&mut buffer);
                for (k, pc) in &bins {
                    profile[*pc] += buffer[*k].norm();
                }
                at += SIZE / 2;
            }
            let length = profile.iter().map(|v| v * v).sum::<f64>().sqrt();
            if length > 0.0 {
                profile.iter_mut().for_each(|v| *v /= length);
            }
            profile
        })
        .collect()
}

// Loudness in dB of each 400 ms block of a sound (K-weighting left out: for comparing stems with each other).
fn block_levels(channels: &[Vec<f32>]) -> Vec<f64> {
    let block = (0.4 * f64::from(RATE)) as usize;
    let size = channels.first().map_or(0, Vec::len);
    (0..size / block)
        .map(|k| {
            let power: f64 = channels.iter().map(|c| c[k * block..(k + 1) * block].iter().map(|v| f64::from(*v).powi(2)).sum::<f64>()).sum::<f64>() / block as f64;
            10.0 * power.max(1e-20).log10()
        })
        .collect()
}

// The pitch (Hz) of a stretch of a single-voice sound by autocorrelation (through an FFT), if it is clearly pitched.
fn pitch_of(frame: &[f32]) -> Option<f64> {
    use rustfft::{FftPlanner, num_complex::Complex};
    let rate = f64::from(RATE);
    let (low, high) = ((rate / 1000.0) as usize, (rate / 55.0) as usize);
    let n = frame.len();
    if n < high * 3 {
        return None;
    }
    let energy: f64 = frame.iter().map(|v| f64::from(*v).powi(2)).sum();
    if energy < 1e-6 {
        return None;
    }
    let size = (2 * n).next_power_of_two();
    let mut planner = FftPlanner::<f64>::new();
    let mut buffer: Vec<Complex<f64>> = (0..size).map(|i| Complex::new(if i < n { f64::from(frame[i]) } else { 0.0 }, 0.0)).collect();
    planner.plan_fft_forward(size).process(&mut buffer);
    buffer.iter_mut().for_each(|c| *c = Complex::new(c.norm_sqr(), 0.0));
    planner.plan_fft_inverse(size).process(&mut buffer);
    let zero = buffer[0].re.max(1e-12);
    // Normalised, and corrected for the shrinking overlap at longer lags.
    let values: Vec<f64> = (low..=high).map(|lag| buffer[lag].re / zero * n as f64 / (n - lag) as f64).collect();
    let best = values.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    // The first peak that is nearly as strong as the best (not a multiple of the period).
    let k = (1..values.len() - 1).find(|&k| values[k] > 0.92 * best && values[k] >= values[k - 1] && values[k] >= values[k + 1])?;
    if values[k] < 0.85 {
        return None;
    }
    let (a, b, c) = (values[k - 1], values[k], values[k + 1]);
    let shift = 0.5 * (a - c) / (a - 2.0 * b + c);
    Some(rate / ((low + k) as f64 + if shift.is_finite() { shift } else { 0.0 }))
}

// When notes start in a sound (seconds): where its 10 ms energy jumps.
fn onsets_of(mono: &[f32]) -> Vec<f64> {
    let hop = (0.01 * f64::from(RATE)) as usize;
    let energy: Vec<f64> = mono.chunks(hop).map(|c| c.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>()).collect();
    let loudest = energy.iter().cloned().fold(0.0, f64::max);
    let mut out = Vec::new();
    let mut last = -1.0;
    for k in 3..energy.len() {
        let before = energy[k - 3..k].iter().sum::<f64>() / 3.0;
        let t = k as f64 * 0.01;
        if energy[k] > 0.02 * loudest && energy[k] > 3.0 * before.max(1e-12) && t - last > 0.08 {
            out.push(t);
            last = t;
        }
    }
    out
}

/// What a producer would hear: a score 0-10 and what to fix. Mix checks (loudness, tonal balance for the genre or
/// a reference, width, build and drops, the start and the ending) and musical ones: the harmony looping one short
/// progression the whole way, and, with the stems folder from compose --stems, the melody's level against the
/// band, the tuning of each melodic part, and whether the bass lands with the kick.
pub fn review(input: &str, reference: Option<&str>, genre: Option<&str>, stems: Option<&str>) -> Result<Answer> {
    require_file(input)?;
    let genre = match genre.filter(|g| !g.is_empty()) {
        Some(name) => Some(*GENRES.iter().find(|g| g.0 == name).ok_or_else(|| anyhow!("Unknown genre \"{name}\". Genres: {}", GENRES.iter().map(|g| g.0).collect::<Vec<_>>().join(", ")))?),
        None => None,
    };
    let target = match reference {
        Some(reference) => sound::band_levels(&sound::mono_of(&require_file(reference)?)?, RATE)?,
        None => {
            let (_, low, presence, air, _, _) = genre.unwrap_or(GENRES[0]);
            TYPICAL_MIX.iter().enumerate().map(|(k, v)| v + if k <= 2 { low } else if (6..=7).contains(&k) { presence } else if k >= 8 { air } else { 0.0 }).collect()
        }
    };
    let than = match (reference, genre) {
        (Some(_), _) => "the reference".to_string(),
        (None, Some(g)) => format!("a typical {} mix", g.0),
        _ => "a typical pop mix".to_string(),
    };
    let tone = if reference.is_some() { 2.0 } else { 1.0 }; // how much tonal problems count: less against the rough built-in balance
    let mut issues: Vec<(String, String, f64)> = Vec::new();
    let mut add = |weight: f64, problem: String, fix: String| issues.push((problem, fix, weight));
    let file = serde_json::to_string(input)?;
    let channels = sound::decode(input, 0.0, None)?;
    let length = channels[0].len() as f64 / f64::from(RATE);
    if length < 3.0 {
        bail!("A review needs at least 3 seconds of sound.");
    }
    let mut measured = Map::new();

    // Loudness: the level online video aims for, without clipping.
    let level = listen::loudness(input)?;
    for issue in &level.issues {
        add(2.0, issue.problem.clone(), issue.fix.clone());
    }
    let squashed_ok = genre.is_some_and(|g| g.4);
    if level.lufs > -60.0 && level.range < 2.0 && !squashed_ok {
        add(
            1.0,
            format!("squashed: hardly any loud and quiet parts (range {} LU)", js(level.range)),
            "let the verses be quieter than the choruses (lower energy, or fewer parts) instead of everything at full level".into(),
        );
    }

    // Tonal balance, against the reference (or a typical mix of the genre).
    let measured_bands = sound::band_levels(&sound::mono_of(input)?, RATE)?;
    let off = |from: usize, to: usize| (from..=to).map(|k| measured_bands[k] - target[k]).sum::<f64>() / (to - from + 1) as f64;
    // The low end is 63-125 Hz: music without a sub (a piano ballad, a string quartet) is not "thin" for an empty 31 Hz.
    let (low, mud, presence, air) = (off(1, 2), off(3, 4), off(6, 7), off(8, 9));
    let r1 = |v: f64| js(round_to(v, 1));
    if low < -8.0 {
        add(tone, format!("thin low end ({} dB under {than} below 150 Hz)", r1(low)), format!("{CLI} sound eq {file} fuller.wav --bass 4   (or a louder bass part / kick)"));
    }
    if low > 6.0 {
        add(tone, format!("boomy low end ({} dB over {than} below 150 Hz)", r1(low)), format!("{CLI} sound eq {file} tighter.wav --bass -4"));
    }
    if mud > 5.0 {
        add(tone, format!("muddy low-mids ({} dB over {than} at 250-500 Hz)", r1(mud)), "fewer parts in the same octave (raise the chords' \"octave\"), or \"fx\": {\"eq\": {\"low\": -4}} on pads and keys".into());
    }
    if presence < -7.0 {
        add(tone, format!("dull: little bite at 2-4 kHz ({} dB under {than})", r1(presence)), format!("{CLI} sound eq {file} brighter.wav --treble 4   (or \"fx\": {{\"eq\": {{\"high\": 3}}}} on the lead)"));
    }
    if presence > 6.0 {
        add(tone, format!("harsh 2-4 kHz ({} dB over {than})", r1(presence)), format!("{CLI} sound eq {file} softer.wav --treble -3"));
    }
    if air < -10.0 {
        add(1.0, format!("no air: little above 8 kHz ({} dB under {than})", r1(air)), "add hi-hats, shakers or a brighter reverb; or: sound eq --treble 3".into());
    }
    if let Some(reference) = reference
        && low.abs().max(mud.abs()).max(presence.abs()).max(air.abs()) > 4.0
    {
        add(0.0, "the tonal balance differs from the reference".into(), format!("{CLI} sound match {file} matched.wav --reference {}", serde_json::to_string(reference)?));
    }

    // Stereo width: how alike the left and right sides are (1 = the same, mono).
    if channels.len() > 1 {
        let (mut both, mut left, mut right) = (0f64, 0f64, 0f64);
        for i in (0..channels[0].len()).step_by(4) {
            let (l, r) = (f64::from(channels[0][i]), f64::from(channels[1][i]));
            both += l * r;
            left += l * l;
            right += r * r;
        }
        let alike = both / (left * right + 1e-12).sqrt();
        measured.insert("width".into(), json!(round_to(alike, 2)));
        if alike > 0.97 {
            add(1.0, "mono: left and right are the same, so it sounds small".into(), "pan parts apart (\"pan\": -0.4 / 0.4), \"double\": true on guitars or keys, or more \"space\"".into());
        }
        if alike < 0.2 {
            add(1.0, "very wide or out of phase: it may sound hollow, and parts vanish on a phone speaker".into(), "pan parts closer to the middle; keep bass and kick centred".into());
        }
    }

    // Energy over the song (2-second steps): does it build and drop, or stay the same all the way?
    let full = listen::energy(input, 0.5)?.full;
    let smooth: Vec<f64> = (0..full.len())
        .map(|i| {
            let (from, to) = (i.saturating_sub(2), (i + 2).min(full.len()));
            full[from..to].iter().sum::<f64>() / (to - from) as f64
        })
        .collect();
    let mut sorted: Vec<f64> = smooth.iter().copied().filter(|v| *v > -60.0).collect();
    sorted.sort_by(f64::total_cmp);
    let at = |share: f64| sorted[(sorted.len() as f64 * share).floor() as usize];
    let contrast = if sorted.is_empty() { 0.0 } else { round_to(at(0.9) - at(0.1), 1) };
    if length >= 20.0 && contrast < 3.0 && !genre.is_some_and(|g| g.5) {
        add(
            2.0,
            format!("flat: the energy stays the same all the way ({} dB between the quiet and loud parts)", js(contrast)),
            "give it sections: a sparser intro and verse, a fuller chorus, a break; bring parts in and out every 8 bars".into(),
        );
    }
    // The start and the ending.
    let quiet_start = full.iter().position(|v| *v > -50.0).map_or(-1.0, |i| i as f64) * 0.5;
    if quiet_start > 1.0 {
        add(1.0, format!("{} s of silence before the music starts", js(quiet_start)), format!("{CLI} sound trim {file} trimmed.wav --start {} --end {}", js(quiet_start), js(round(length))));
    }
    let end = full.iter().rev().take(2).sum::<f64>() / 2.0;
    let middle = if sorted.is_empty() { -60.0 } else { at(0.5) };
    if length >= 10.0 && end > middle - 3.0 {
        add(1.0, "it stops abruptly at full level".into(), format!("end on a held chord or let it ring out; or: {CLI} sound fade {file} ending.wav --out 2"));
    }

    // Harmony: the same short progression all the way through (the loop that makes music sound generated).
    if length >= 30.0
        && let Ok(beats) = listen::beats(input, 4)
        && beats.downbeats.len() >= 16
    {
        let mono: Vec<f32> = channels[0].iter().zip(&channels[1]).map(|(l, r)| (l + r) / 2.0).collect();
        let profiles = chroma(&mono, &beats.downbeats);
        let alike = |a: &[f64; 12], b: &[f64; 12]| a.iter().zip(b).map(|(x, y)| x * y).sum::<f64>();
        let sounding: Vec<usize> = (0..profiles.len()).filter(|k| profiles[*k].iter().any(|v| *v > 0.0)).collect();
        // For each loop length, how alike each bar is to the bar that many later (nine in ten pairs at least this).
        let mut loop_bars = None;
        for p in 1..=8 {
            let mut sims: Vec<f64> = sounding.iter().filter(|b| *b + p < profiles.len()).map(|b| alike(&profiles[*b], &profiles[b + p])).collect();
            if sims.len() < 12 {
                break;
            }
            sims.sort_by(f64::total_cmp);
            if sims[sims.len() / 10] >= 0.84 {
                loop_bars = Some(p);
                break;
            }
        }
        measured.insert("harmonyLoopBars".into(), json!(loop_bars));
        if let Some(p) = loop_bars.filter(|p| *p <= 4 && profiles.len() >= 24) {
            add(
                2.0,
                format!("the harmony is one {p}-bar loop from start to end ({} bars): it sounds like a demo loop, not a song", profiles.len()),
                "write sections with their own chords (score sections \"chords\"): a verse, a lift, a chorus that lands somewhere new".into(),
            );
        }
    }

    // With stems: is the melody heard, are the melodic parts in tune, does the bass land with the kick?
    if let Some(folder) = stems.filter(|s| !s.is_empty()) {
        let manifest = read_json(&path_string(Path::new(folder).join("stems.json"))).context("--stems is the folder compose --stems wrote (with stems.json)")?;
        let mut loaded: Vec<(String, sound::Channels)> = Vec::new();
        let mut locking: Vec<usize> = Vec::new(); // the bass stems meant to land with the kick
        for stem in manifest["stems"].as_array().into_iter().flatten() {
            let path = path_string(Path::new(folder).join(stem["file"].as_str().unwrap_or("")));
            if stem["role"] == "bass" && stem["locks"] != false {
                locking.push(loaded.len());
            }
            loaded.push((stem["role"].as_str().unwrap_or("").to_string(), sound::decode(&path, 0.0, None)?));
        }
        let levels: Vec<(String, Vec<f64>)> = loaded.iter().map(|(role, c)| (role.clone(), block_levels(c))).collect();
        // The melody against everything else, where it plays.
        let mut gaps = Vec::new();
        for (_, lead) in levels.iter().filter(|(r, _)| r == "lead") {
            let top = lead.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
            for (k, level) in lead.iter().enumerate() {
                if *level > top - 20.0 {
                    let rest: f64 = levels.iter().filter(|(r, _)| r != "lead").map(|(_, l)| 10f64.powf(l.get(k).copied().unwrap_or(-200.0) / 10.0)).sum();
                    gaps.push(level - 10.0 * rest.max(1e-20).log10());
                }
            }
        }
        if !gaps.is_empty() {
            gaps.sort_by(f64::total_cmp);
            let gap = gaps[gaps.len() / 2];
            measured.insert("melodyOverBand".into(), json!(round_to(gap, 1)));
            if gap < -9.0 {
                add(2.0, format!("the melody is buried: {} dB under the rest of the band where it plays", r1(gap)), "turn the lead up (\"volume\" 1 or more), thin the chords under it, or move it up an octave".into());
            }
        }
        // Tuning of single-line parts (lead, counter, bass).
        let mut cents = Vec::new();
        for (_, c) in loaded.iter().filter(|(r, _)| ["lead", "counter", "bass"].contains(&r.as_str())) {
            let mono: Vec<f32> = c[0].iter().zip(&c[1]).map(|(l, r)| (l + r) / 2.0).collect();
            let frame = 4096;
            let mut at = 0;
            while at + frame <= mono.len() {
                if let Some(f) = pitch_of(&mono[at..at + frame]) {
                    let semitones = 12.0 * (f / 440.0).log2();
                    cents.push(100.0 * (semitones - semitones.round()));
                }
                at += frame * 3;
            }
        }
        if cents.len() >= 10 {
            cents.sort_by(f64::total_cmp);
            let median = cents[cents.len() / 2];
            measured.insert("tuningCents".into(), json!(round_to(median, 1)));
            if median.abs() > 7.0 {
                add(2.0, format!("out of tune: the melodic parts sit {} cents {} the notes", r1(median.abs()), if median > 0.0 { "above" } else { "below" }), "re-render with the current version (the plucked string is tuned exactly now), or move the part to a SoundFont instrument".into());
            }
        }
        // Bass and kick together.
        let drums = loaded.iter().find(|(r, _)| r == "drums");
        let bass = locking.first().map(|k| &loaded[*k]);
        if let (Some((_, d)), Some((_, b))) = (drums, bass)
            && !genre.is_some_and(|g| g.0 == "jazz")
        {
            let low = |c: &sound::Channels| -> Vec<f32> {
                let mut mono = vec![c[0].iter().zip(&c[1]).map(|(l, r)| (l + r) / 2.0).collect::<Vec<f32>>()];
                eq(&mut mono, &[("lowpass", 150.0, 0.7, 0.0), ("lowpass", 150.0, 0.7, 0.0)]);
                mono.remove(0)
            };
            let kicks = onsets_of(&low(d));
            let notes = onsets_of(&low(b));
            if kicks.len() >= 8 && notes.len() >= 8 {
                let together = notes.iter().filter(|n| kicks.iter().any(|k| (*k - **n).abs() < 0.035)).count() as f64 / notes.len() as f64;
                measured.insert("bassKickLock".into(), json!(round_to(together, 2)));
                if together < 0.35 {
                    add(1.0, format!("the bass and kick rarely land together ({}% of bass notes)", js(round(together * 100.0))), "\"rhythm\": \"lock\" on the bass".into());
                }
            }
        }
    }

    let score = 0f64.max(10.0 - issues.iter().map(|(_, _, weight)| weight).sum::<f64>());
    let verdict = if score >= 9.0 {
        "ready to use"
    } else if score >= 6.0 {
        "good, with a few fixes"
    } else {
        "needs work"
    };
    measured.insert("lufs".into(), json!(level.lufs));
    measured.insert("peak".into(), json!(level.peak));
    measured.insert("range".into(), json!(level.range));
    measured.insert("contrast".into(), json!(contrast));
    measured.insert("low".into(), json!(round_to(low, 1)));
    measured.insert("lowMids".into(), json!(round_to(mud, 1)));
    measured.insert("presence".into(), json!(round_to(presence, 1)));
    measured.insert("air".into(), json!(round_to(air, 1)));
    answer(json!({
        "score": score,
        "verdict": verdict,
        "measured": measured,
        "issues": issues.iter().map(|(problem, fix, _)| json!({ "problem": problem, "fix": fix })).collect::<Vec<_>>(),
    }))
}


/// Everything the instruments command lists: instrument names, synths, drum sounds, kits, drum styles, rhythms,
/// voicings, roles, chords, amps, feels, section changes, genres and master presets.
pub fn instruments() -> Result<Answer> {
    let mut instruments: Vec<&str> = INSTRUMENTS.to_vec();
    instruments.push("pluck");
    let masters: Map<String, Value> = MASTERS.iter().map(|(name, master)| (name.to_string(), json!(master))).collect();
    let synths: Map<String, Value> = SYNTHS.iter().map(|(name, what)| (format!("synth:{name}"), json!(what))).collect();
    answer(json!({
        "aliases": INSTRUMENT_ALIASES.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
        "instruments": instruments,
        "synths": synths,
        "roles": ROLES.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
        "drums": DRUM_SOUNDS.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
        "kits": KITS.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
        "drumStyles": DRUM_STYLES.iter().map(|(name, _, _)| *name).collect::<Vec<_>>(),
        "rhythms": rhythm_names(),
        "voicings": VOICINGS.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
        "chords": CHORD_SHAPES.iter().map(|(shape, _)| format!("C{shape}")).collect::<Vec<_>>(),
        "keys": MODES.iter().map(|(name, _)| format!("A {name}")).collect::<Vec<_>>(),
        "amps": AMPS.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
        "reverbs": sound::room_names(),
        "feels": FEELS.iter().map(|(name, _, _)| *name).collect::<Vec<_>>(),
        "into": INTOS,
        "genres": GENRES.iter().map(|g| g.0).collect::<Vec<_>>(),
        "masters": masters,
    }))
}

// ---------- Songs (song pack, ACE-Step 1.5) ----------

/// The song pack's models.
pub const SONG_MODELS: &[&str] = &["turbo", "sft", "base", "xl"];

/// Options for song, sing, repaint and produce (lyrics: the words themselves, not a file).
#[derive(Debug, Clone, Default)]
pub struct SongOptions {
    pub lyrics: Option<String>,
    pub duration: Option<f64>,
    pub seed: Option<f64>,
    pub bpm: Option<f64>,
    pub steps: Option<f64>,
    pub model: Option<String>,
    pub guidance: Option<f64>,
    pub takes: Option<f64>,
    pub language: Option<String>,
    pub key: Option<String>,      // "A minor", "F# major"
    pub time: Option<f64>,        // beats per bar: 2, 3, 4 or 6
    pub strength: Option<f64>,    // produce: how closely it keeps the source (0..1)
}

// A usual tempo for the genre a prompt names (when no --bpm is given), so a lo-fi prompt is not made at 115 BPM.
const GENRE_TEMPOS: &[(&str, f64)] = &[
    ("lo-fi", 80.0), ("lofi", 80.0), ("boom bap", 90.0), ("hip-hop", 90.0), ("hip hop", 90.0), ("hiphop", 90.0), ("trap", 140.0), ("drill", 142.0),
    ("drum and bass", 174.0), ("drum & bass", 174.0), ("dnb", 174.0), ("jungle", 170.0), ("dubstep", 140.0), ("techno", 130.0), ("house", 124.0),
    ("disco", 118.0), ("funk", 106.0), ("reggaeton", 95.0), ("afrobeat", 105.0), ("synthwave", 100.0), ("punk", 170.0), ("ballad", 72.0),
    ("ambient", 70.0), ("r&b", 88.0), ("rnb", 88.0), ("neo-soul", 84.0), ("bossa", 130.0),
];

fn genre_tempo(prompt: &str) -> Option<f64> {
    let lower = prompt.to_lowercase();
    GENRE_TEMPOS.iter().find(|(word, _)| lower.contains(word)).map(|(_, bpm)| *bpm)
}

// The song pack's arguments that every task shares.
fn song_args(folder: &Path, prompt: &str, options: &SongOptions) -> Result<Vec<String>> {
    let model = options.model.as_deref().unwrap_or("");
    if !model.is_empty() && !SONG_MODELS.contains(&model) {
        bail!("--model must be one of: {}", SONG_MODELS.join(", "));
    }
    let most = if model.is_empty() || model == "turbo" { 20.0 } else { 100.0 };
    if options.steps.is_some_and(|s| !(s.fract() == 0.0 && s >= 1.0 && s <= most)) {
        bail!("--steps is a whole number from 1 to {most} (turbo is tuned for 8, the other models for 32).");
    }
    let mut args = strings![path_string(folder), "--prompt", prompt];
    if let Some(lyrics) = options.lyrics.as_deref().filter(|l| !l.is_empty()) {
        args.extend(strings!["--lyrics", lyrics]);
    }
    if let Some(bpm) = options.bpm.filter(|b| *b != 0.0) {
        args.extend(strings!["--bpm", js(bpm)]);
    }
    if let Some(steps) = options.steps.filter(|s| *s != 0.0) {
        args.extend(strings!["--steps", js(steps)]);
    }
    if !model.is_empty() {
        args.extend(strings!["--model", model]);
    }
    if let Some(guidance) = options.guidance {
        args.extend(strings!["--guidance", js(guidance)]);
    }
    if let Some(language) = options.language.as_deref().filter(|l| !l.is_empty()) {
        args.extend(strings!["--language", language]);
    }
    if let Some(key) = options.key.as_deref().filter(|k| !k.is_empty()) {
        let parsed = parse_key(key)?;
        let names = ["C", "C#", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B"];
        let minor = parsed.scale.get(2) == Some(&3);
        args.extend(strings!["--key", format!("{} {}", names[parsed.tonic as usize], if minor { "minor" } else { "major" })]);
    }
    if let Some(time) = options.time {
        if ![2.0, 3.0, 4.0, 6.0].contains(&time) {
            bail!("--time is the beats per bar: 2, 3, 4 or 6.");
        }
        args.extend(strings!["--time", js(time)]);
    }
    Ok(args)
}

// The pack's arguments plus the seed for one take (no seed: the pack picks one).
fn with_seed(args: &[String], seed: Option<f64>) -> Vec<String> {
    let mut all = args.to_vec();
    if let Some(seed) = seed {
        all.extend(strings!["--seed", js(seed)]);
    }
    all
}

// Make `takes` versions (seeds seed, seed+1, … or random ones), listen to each with review, keep the best.
// make(seed) runs one take and returns the pack's result with its file; finish(file) writes the output.
fn best_take(takes: f64, seed: Option<f64>, mut make: impl FnMut(Option<f64>) -> Result<Value>, finish: impl FnOnce(&str) -> Result<()>) -> Result<Value> {
    if !(takes.fract() == 0.0 && (1.0..=8.0).contains(&takes)) {
        bail!("--takes is 1 to 8.");
    }
    let mut heard: Vec<(Value, f64, String, Value)> = Vec::new(); // seed, score, file, result
    for n in 0..takes as usize {
        let mut result = make(seed.map(|s| s + n as f64))?;
        let file = match result.as_object_mut().and_then(|r| r.shift_remove("file")) {
            Some(Value::String(file)) => file,
            _ => bail!("The song pack did not say which file it made."),
        };
        let score = if takes > 1.0 { review(&file, None, None, None)?["score"].as_f64().unwrap_or(0.0) } else { 0.0 };
        heard.push((result["seed"].clone(), score, file, result));
    }
    // The best score wins; the first take wins a tie.
    let mut best = 0;
    for (k, take) in heard.iter().enumerate() {
        if take.1 > heard[best].1 {
            best = k;
        }
    }
    finish(&heard[best].2)?;
    let mut result = heard[best].3.clone();
    if takes > 1.0 {
        result["takes"] = Value::Array(heard.iter().map(|(seed, score, _, _)| json!({ "seed": seed, "score": score })).collect());
        result["kept"] = heard[best].0.clone();
    }
    Ok(result)
}

// The real length of what was made (the pack only knows what it was asked for).
fn with_duration(mut result: Value, output: &str) -> Result<Value> {
    result["duration"] = json!(round(sound::info(output)?.duration));
    Ok(result)
}

/// A whole song (with singing if there are lyrics) from a description (song pack). Answers the pack's result
/// (bench reads seconds, loadSeconds, ramGb, vramGb).
/// model: turbo (fast, default), sft or xl (guided, closer to the prompt, slower), base. takes: make several and
/// keep the one review scores best. Without --bpm, a genre the prompt names sets a usual tempo.
pub fn song(output: &str, prompt: &str, options: &SongOptions) -> Result<Answer> {
    if prompt.trim().is_empty() {
        bail!("Describe the music with --prompt, e.g. --prompt \"upbeat indie pop, female vocals, guitar\".");
    }
    let mut options = options.clone();
    if options.bpm.is_none() {
        options.bpm = genre_tempo(prompt);
    }
    with_temp_dir(|folder| {
        let mut args = song_args(folder, prompt, &options)?;
        args.extend(strings!["--duration", js(options.duration.unwrap_or(30.0))]);
        let result = best_take(
            options.takes.unwrap_or(1.0),
            options.seed,
            |seed| run_pack("song", &with_seed(&args, seed)),
            |file| sound::normalize(file, output).map(|_| ()),
        )?;
        let mut result = with_duration(result, output)?;
        if let Some(bpm) = options.bpm {
            result["bpm"] = json!(bpm);
        }
        answer(result)
    })
}

/// Sing lyrics over an instrumental (song pack with --extra base). vocals: also save the voice alone here.
/// ACE-Step's base model writes a lead vocal that fits the music it hears, so the beat, chords and length stay yours.
/// prompt describes the voice and style ("warm female pop vocal, breathy, close mic").
pub fn sing(instrumental: &str, output: &str, lyrics: &str, prompt: &str, options: &SongOptions, vocals: Option<&str>) -> Result<Answer> {
    require_file(instrumental)?;
    if lyrics.trim().is_empty() {
        bail!("sing needs --lyrics (a text file; [verse], [chorus] tags help).");
    }
    if prompt.trim().is_empty() {
        bail!("Describe the voice with --prompt, e.g. --prompt \"soulful male vocal, warm, close mic\".");
    }
    with_temp_dir(|folder| {
        let source = file_in(folder, "instrumental.wav");
        sound::normalize(instrumental, &source)?;
        let base = SongOptions { lyrics: Some(lyrics.to_string()), model: Some("base".to_string()), ..options.clone() };
        let mut args = song_args(folder, prompt, &base)?;
        args.extend(strings!["--task", "sing", "--source", &source]);
        let mut result = best_take(
            options.takes.unwrap_or(1.0),
            options.seed,
            |seed| {
                let mut take = run_pack("song", &with_seed(&args, seed))?;
                // The voice, sat on the instrumental: the instrumental a little under, in 32-bit float (no clipping
                // before the loudness step), then the whole mix to standard loudness.
                let voice = take["file"].as_str().unwrap_or_default().to_string();
                let mixed = file_in(folder, &format!("mix-{}.wav", js_value(&take["seed"])));
                ffmpeg(&strings!["-i", &source, "-i", &voice, "-filter_complex", "[0:a]volume=0.8[m];[m][1:a]amix=inputs=2:duration=first:normalize=0", "-ar", "48000", "-c:a", "pcm_f32le", &mixed])?;
                take["voice"] = json!(voice);
                take["file"] = json!(mixed);
                Ok(take)
            },
            |file| sound::normalize(file, output).map(|_| ()),
        )?;
        let voice = result.as_object_mut().and_then(|r| r.shift_remove("voice"));
        if let Some(vocals) = vocals {
            sound::normalize(voice.as_ref().and_then(Value::as_str).unwrap_or_default(), vocals)?;
            result["vocals"] = json!(vocals);
        }
        answer(with_duration(result, output)?)
    })
}

/// Make start..end of a song again, keeping the rest (song pack). Good for fixing a weak chorus, a wrong word,
/// or a bad ending without losing the take you like. Outside start..end the result is the original itself: the new
/// part is matched in level and crossfaded in over a quarter of a second at each side.
pub fn repaint(input: &str, output: &str, start: f64, end: f64, prompt: &str, options: &SongOptions) -> Result<Answer> {
    require_file(input)?;
    if !(end > start && start >= 0.0) {
        bail!("--end must be after --start (seconds).");
    }
    if prompt.trim().is_empty() {
        bail!("Describe the new part with --prompt (the song's style, plus what to change).");
    }
    let length = sound::info(input)?.duration;
    if start >= length {
        bail!("--start is after the end of the song ({} s).", js(round(length)));
    }
    let end = end.min(length);
    with_temp_dir(|folder| {
        let source = file_in(folder, "source.wav");
        sound::normalize(input, &source)?;
        let mut args = song_args(folder, prompt, options)?;
        args.extend(strings!["--task", "repaint", "--source", &source, "--start", js(start), "--end", js(end), "--duration", js(round(length))]);
        let result = best_take(
            options.takes.unwrap_or(1.0),
            options.seed,
            |seed| run_pack("song", &with_seed(&args, seed)),
            |file| splice(&source, file, start, end, output),
        )?;
        answer(with_duration(result, output)?)
    })
}

// The original outside start..end and the new take inside it, matched in level, with quarter-second crossfades.
fn splice(original: &str, new: &str, start: f64, end: f64, output: &str) -> Result<()> {
    let old = sound::decode(original, 0.0, None)?;
    let take = sound::decode(new, 0.0, None)?;
    let rate = f64::from(RATE);
    let fade = 0.25 * rate;
    let (from, to) = ((start * rate) as usize, (end * rate) as usize);
    // Level: compare the two around the edges, where both have the same music.
    let around = |c: &sound::Channels, a: usize, b: usize| -> f64 { rms(&c.iter().map(|ch| ch[a.min(ch.len())..b.min(ch.len())].to_vec()).collect::<Vec<_>>()) };
    let span = (1.5 * rate) as usize;
    let edges = [(from.saturating_sub(span), from), (to, to + span)];
    let (mut a, mut b) = (0.0, 0.0);
    for (x, y) in edges {
        a += around(&old, x, y);
        b += around(&take, x, y);
    }
    let gain = if b > 1e-9 && a > 1e-9 { (a / b).clamp(0.25, 4.0) } else { 1.0 };
    let mut out = old.clone();
    for (c, channel) in out.iter_mut().enumerate() {
        for (i, v) in channel.iter_mut().enumerate() {
            let i_f = i as f64;
            let mix = if i_f < from as f64 - fade || i_f > to as f64 + fade {
                0.0
            } else if i_f < from as f64 {
                1.0 - (from as f64 - i_f) / fade
            } else if i_f > to as f64 {
                1.0 - (i_f - to as f64) / fade
            } else {
                1.0
            };
            if mix > 0.0 {
                let new = take[c].get(i).copied().unwrap_or(0.0) as f64 * gain;
                // Equal-power crossfade.
                let angle = mix * std::f64::consts::FRAC_PI_2;
                *v = (f64::from(*v) * angle.cos() + new * angle.sin()) as f32;
            }
        }
    }
    sound::save_sound(&out, output)
}

/// Produce a composed (or any) track again as a real recording (song pack, ACE-Step "cover"): the form, chords,
/// tempo and section times of the source stay, ACE-Step supplies the playing and the production.
/// strength: how closely it keeps the source (0..1, default 0.5; 0.2 = only its style and shape).
pub fn produce(input: &str, output: &str, prompt: &str, options: &SongOptions) -> Result<Answer> {
    require_file(input)?;
    if prompt.trim().is_empty() {
        bail!("Describe the production with --prompt, e.g. --prompt \"warm lo-fi hip-hop, dusty Rhodes, vinyl crackle, tape saturation\".");
    }
    let strength = options.strength.unwrap_or(0.5);
    if !(0.0..=1.0).contains(&strength) {
        bail!("--strength is 0 to 1 (how closely it keeps the source).");
    }
    let length = sound::info(input)?.duration;
    with_temp_dir(|folder| {
        let source = file_in(folder, "source.wav");
        sound::normalize(input, &source)?;
        let mut args = song_args(folder, prompt, options)?;
        args.extend(strings!["--task", "cover", "--source", &source, "--strength", js(strength), "--duration", js(round(length))]);
        let result = best_take(
            options.takes.unwrap_or(1.0),
            options.seed,
            |seed| run_pack("song", &with_seed(&args, seed)),
            |file| sound::normalize(file, output).map(|_| ()),
        )?;
        answer(with_duration(result, output)?)
    })
}

// ---------- Commands ----------

// The song flags every song command shares (--lyrics is a text file, read here).
fn song_flags(a: &Args) -> Result<SongOptions> {
    let lyrics = match a.flag("lyrics").filter(|l| !l.is_empty()) {
        Some(file) => Some(std::fs::read_to_string(require_file(file)?)?),
        None => None,
    };
    Ok(SongOptions {
        lyrics,
        duration: None,
        seed: a.number("seed")?,
        bpm: a.number("bpm")?,
        steps: a.number("steps")?,
        guidance: a.number("guidance")?,
        takes: a.number("takes")?,
        model: a.flag_string("model"),
        language: a.flag_string("language"),
        key: a.flag_string("key"),
        time: a.number("time")?,
        strength: a.number("strength")?,
    })
}

pub fn commands() -> Commands {
    Commands::from([
        (
            "compose",
            Command::new("compose <score.json> <output.wav|.mp3|.mid> [--stems folder]  (needs: install instruments)", |a| {
                if a.positional.len() < 2 {
                    bail!("Give the score file and the output.");
                }
                compose(a.arg(0), a.arg(1), a.flag("stems"))
            }),
        ),
        (
            "check",
            Command::new("check <score.json>  → what to fix in the writing (one chord loop everywhere, jumpy chords, a buried or on-the-beat melody, bass off the kick, mud, ranges, typos), with bars; no sound needed", |a| {
                check(&require_file(a.arg(0))?)
            }),
        ),
        (
            "starters",
            Command::new(format!("starters  → a finished starting score for each genre ({})", STARTER_NAMES.join(", ")), |_| {
                let list: Vec<Value> = starters().iter().map(|(name, s)| json!({ "name": name, "description": s.description })).collect();
                answer(json!({ "starters": list }))
            }),
        ),
        (
            "starter",
            Command::new(format!("starter <{}> <score.json>  (writes a starting score to change and compose)", STARTER_NAMES.join("|")), |a| {
                let (name, output) = (a.arg(0), a.arg(1));
                let Some(starter) = starters().get(name) else {
                    bail!("Unknown starter \"{name}\". Starters: {}", starters().keys().copied().collect::<Vec<_>>().join(", "));
                };
                if output.is_empty() {
                    bail!("Give the score file to write, e.g. starter pop score.json");
                }
                // The score as written above (its keys in this order), indented by 2 spaces.
                let score = STARTER_SCORES.get(name).map(|(_, _, score)| score.clone()).unwrap_or_else(|| json!(starter.score));
                std::fs::write(output, json_pretty(&score))?;
                let next = format!("{CLI} music compose {} song.wav", serde_json::to_string(output)?);
                answer(json!({ "output": output, "description": starter.description, "notes": starter.notes, "next": next }))
            }),
        ),
        (
            "instruments",
            Command::new("instruments  → instrument names, synths, roles, drum sounds, kits, drum styles, rhythms, voicings, chords, keys, amps, feels, section changes, genres and master presets", |_| instruments()),
        ),
        (
            "review",
            Command::new(
                "review <song> [--reference track.mp3] [--genre pop|lofi|edm|rock|jazz|...] [--stems folder]  → score 0-10 and what a producer would fix: mix (loudness, muddy/thin/dull/harsh, width, build, ending) and music (one chord loop all through; with compose's --stems folder: a buried melody, out-of-tune parts, bass off the kick)",
                |a| review(&require_file(a.arg(0))?, a.flag("reference"), a.flag("genre"), a.flag("stems")),
            ),
        ),
        (
            "song",
            Command::new(
                r#"song <output.wav> --prompt "style, mood, instruments, voice" [--lyrics lyrics.txt] [--duration 30] [--bpm N] [--key "A minor"] [--time 4] [--seed N] [--steps N] [--model turbo|sft|base|xl] [--guidance 7] [--takes 1]  (needs: install song)"#,
                |a| {
                    if a.arg(0).is_empty() {
                        bail!("Missing output path.");
                    }
                    let mut options = song_flags(a)?;
                    options.duration = Some(optional_number_flag(a, "duration", 30.0)?);
                    song(a.arg(0), a.flag("prompt").unwrap_or(""), &options)
                },
            ),
        ),
        (
            "sing",
            Command::new(
                r#"sing <instrumental> <output.wav> --lyrics lyrics.txt --prompt "the voice and style" [--vocals voice.wav] [--language en] [--key "A minor"] [--bpm N] [--seed N] [--steps 32] [--guidance 7] [--takes 1]  (needs: install song --extra base)"#,
                |a| {
                    let (instrumental, output) = (a.arg(0), a.arg(1));
                    if instrumental.is_empty() || output.is_empty() {
                        bail!("Give the instrumental and the output: sing beat.wav song.wav --lyrics lyrics.txt --prompt ...");
                    }
                    let mut options = song_flags(a)?;
                    let lyrics = options.lyrics.take().unwrap_or_default();
                    sing(instrumental, output, &lyrics, a.flag("prompt").unwrap_or(""), &options, a.flag("vocals"))
                },
            ),
        ),
        (
            "repaint",
            Command::new(
                r#"repaint <song> <output.wav> --start S --end S --prompt "style, and what to change" [--lyrics lyrics.txt] [--language en] [--model turbo|sft|base|xl] [--seed N] [--steps N] [--guidance 7] [--takes 1]  (needs: install song)"#,
                |a| {
                    let (input, output) = (a.arg(0), a.arg(1));
                    if input.is_empty() || output.is_empty() {
                        bail!("Give the song and the output.");
                    }
                    repaint(input, output, number_flag(a, "start")?, number_flag(a, "end")?, a.flag("prompt").unwrap_or(""), &song_flags(a)?)
                },
            ),
        ),
        (
            "produce",
            Command::new(
                r#"produce <track> <output.wav> --prompt "the production" [--strength 0.5] [--lyrics lyrics.txt] [--bpm N] [--key "A minor"] [--model turbo|sft|base|xl] [--seed N] [--steps N] [--guidance 7] [--takes 1]  → your composed track played and produced again by ACE-Step (form, chords and timing kept)  (needs: install song)"#,
                |a| {
                    let (input, output) = (a.arg(0), a.arg(1));
                    if input.is_empty() || output.is_empty() {
                        bail!("Give the track and the output: produce song.wav produced.wav --prompt ...");
                    }
                    produce(input, output, a.flag("prompt").unwrap_or(""), &song_flags(a)?)
                },
            ),
        ),
    ])
}


// ---------- Starter scores: one per genre, to change rather than start from nothing ----------

// Each is a written arrangement: its own harmony per section, a melody built from a motif and developed, roles,
// grooves, sounds and a master. The notes say what makes it work, so a change can keep that.
// Kept as JSON (description, notes, score), so `starter` writes exactly these keys in this order.
static STARTER_SCORES: LazyLock<IndexMap<&'static str, (&'static str, &'static str, Value)>> = LazyLock::new(|| {
    IndexMap::from([
        (
            "pop",
            (
                "Bright pop: piano, bass, an FM-keys verse melody, a pre-chorus that climbs, a synth hook chorus with a borrowed iv, strings and a counter-line in the last chorus",
                "Harmony: verse vi-IV-I-V (Am7 Fmaj7 C G/B, the bass walks down), pre-chorus ii-iii-IV-V climbs, chorus lands on I with V/7 and a borrowed Fm before the last bar. Hook: the chorus motif ($hook) answers itself with a lifted second half; its pickup starts on the last beat of the pre-chorus. The verse melody starts after the beat and leaves bar 4 and 8 to breathe. Roles: the piano comps under the melody (pop-piano), bass locks to the kick, strings pad only in choruses, a pluck counter-line answers the hook in chorus 2.",
                json!({
                    "tempo": 104, "key": "C major", "master": "pop",
                    "motifs": {
                        "hook": "G5:0.5 E5:1 E5:0.5 D5:0.5 C5:1 D5:0.5",
                        "climb": "-:0.5 A4:0.5 A4:0.5 C5:0.5 D5:1 C5:1"
                    },
                    "sections": [
                        { "name": "intro", "bars": 4, "chords": "Fmaj7 | Am7 | Fmaj7 | Gsus4 G", "drums": false, "energy": 2 },
                        { "name": "verse", "bars": 8, "chords": "Am7 | Fmaj7 | C | G/B", "energy": 3 },
                        { "name": "pre", "bars": 4, "chords": "Dm7 | Em7 | Fmaj7 | Gsus4 G", "energy": 3 },
                        { "name": "chorus", "bars": 8, "chords": "C | G/B | Am7 | Fmaj7 | C | G/B | F | Fm . G .", "energy": 4 },
                        { "name": "verse2", "bars": 8, "chords": "Am7 | Fmaj7 | C | G/B", "energy": 3 },
                        { "name": "pre2", "bars": 4, "chords": "Dm7 | Em7 | Fmaj7 | Gsus4 G", "energy": 4 },
                        { "name": "chorus2", "bars": 8, "chords": "C | G/B | Am7 | Fmaj7 | C | G/B | F | Fm . G .", "energy": 5 },
                        { "name": "outro", "bars": 4, "chords": "Fmaj7 | Fm6 | C | C", "drums": false, "energy": 2 }
                    ],
                    "tracks": [
                        { "id": "keys", "instrument": "piano", "role": "chords", "rhythm": { "intro": "ballad", "outro": "ballad", "default": "pop-piano" } },
                        { "id": "bass", "instrument": "finger bass", "rhythm": "lock", "sections": ["verse", "pre", "chorus", "verse2", "pre2", "chorus2"] },
                        { "id": "strings", "instrument": "strings", "role": "pad", "sections": ["chorus", "pre2", "chorus2", "outro"] },
                        { "id": "verse-melody", "instrument": "synth:keys", "role": "lead", "sections": ["verse", "pre", "verse2", "pre2", "outro"], "melody": {
                            "default": "-:0.5 E5:0.5 E5:0.5 D5:0.5 C5:1 A4:1 -:0.5 C5:0.5 C5:0.5 A4:0.5 G4:0.5 A4:1.5 -:0.5 G4:0.5 E5:1 D5:0.5 C5:0.5 D5:1 B4:1.5 G4:0.5 -:2 -:0.5 E5:0.5 E5:0.5 D5:0.5 C5:0.5 D5:0.5 E5:1 F5:1 E5:0.5 D5:0.5 C5:1 A4:1 G4:0.5 C5:1 D5:0.5 E5:1 D5:1 D5:2 -:2",
                            "pre": "$climb $climb+1 $climb+2 G5:2 F5:0.5 D5:1.5",
                            "pre2": "$climb $climb+1 $climb+2 G5:2 F5:0.5 D5:1.5",
                            "outro": "$hook[:4] C5:1.5 C5:4 -:8"
                        } },
                        { "id": "hook", "instrument": "synth:lead", "role": "lead", "pickup": 1, "sections": ["chorus", "chorus2"], "melody": "C5:0.5 D5:0.5 $hook D5:1.5 B4:0.5 G4:1 -:1 E5:0.5 C5:1 C5:0.5 B4:0.5 A4:1 B4:0.5 C5:1.5 A4:0.5 G4:2 $hook D5:1.5 G5:0.5 G5:1 -:1 A5:1 G5:0.5 F5:0.5 E5:1 C5:1 D5:1 C5:1 D5:1" },
                        { "id": "counter", "instrument": "synth:pluck", "role": "counter", "sections": ["chorus2"], "melody": "-:3 G5:0.5 A5:0.5 B5:1 -:3 -:3 E5:0.5 G5:0.5 A5:2 -:2 -:3 G5:0.5 A5:0.5 B5:1 -:3 -:2 C6:1 A5:1 F5:2 -:2" }
                    ],
                    "drums": { "style": "pop" }
                }),
            ),
        ),
        (
            "lofi",
            (
                "Lo-fi hip-hop: a laid-back Rhodes on ii9-V13-Imaj9-VI7b9, a vibraphone tune that answers itself, a nylon-guitar B section, swung 16ths, a stop before the last A",
                "Harmony: A is a ii-V-I with a VI7b9 turnaround (Gm9 C13 Fmaj9 D7b9); B moves to the IV (Bbmaj9) and walks back through G13 and C7sus4. Melody: the vibes motif ($lo) opens bars 1 and 5, the second half answers higher; the nylon guitar takes B with a new idea. Feel: laid back (snare and keys behind the beat), swung 16ths, lofi-stabs comping with long notes, bass locked to the kick.",
                json!({
                    "tempo": 78, "key": "F major", "swing": 0.58, "swingNote": 16, "feel": "laidback", "master": { "preset": "lofi", "high": -5 }, "space": "room",
                    "motifs": { "lo": "-:0.5 D5:0.5 F5:0.75 E5:0.25 D5:1 A4:1" },
                    "sections": [
                        { "name": "intro", "bars": 4, "chords": "Fmaj9 | D7b9 | Gm9 | C13", "drums": false, "energy": 2 },
                        { "name": "A", "bars": 8, "chords": "Gm9 | C13 | Fmaj9 | D7b9", "energy": 3 },
                        { "name": "B", "bars": 8, "chords": "Bbmaj9 | Am7 | Dm9 | G13 | Gm9 | Am7 | Bbmaj7 | C7sus4 C7", "energy": 3 },
                        { "name": "break", "bars": 4, "chords": "Fmaj9 | D7b9 | Gm9 | C13", "drums": false, "energy": 2 },
                        { "name": "A2", "bars": 8, "chords": "Gm9 | C13 | Fmaj9 | D7b9", "energy": 4, "into": "stop" },
                        { "name": "outro", "bars": 4, "chords": "Gm9 | C13 | Fmaj9 | Fmaj9", "drums": false, "energy": 1 }
                    ],
                    "tracks": [
                        { "id": "rhodes", "instrument": "rhodes", "role": "chords", "rhythm": { "B": "neo-soul", "default": "lofi-stabs" }, "fx": { "eq": { "high": -4 } } },
                        { "id": "bass", "instrument": "upright bass", "rhythm": "lock", "sections": ["A", "B", "A2"] },
                        { "id": "vibes", "instrument": "vibes", "role": "lead", "sections": ["A", "A2", "outro"], "melody": {
                            "default": "$lo G4:0.5 A4:1 -:1.5 C5:0.5 E5:0.5 -:0.5 E5:0.5 G5:0.75 F5:0.25 E5:1 C5:1 A4:1.5 F#4:0.5 Eb5:1 -:1 $lo E5:0.5 G5:0.5 Bb5:1 A5:1 G5:1 A5:1.5 G5:0.5 E5:1 C5:1 C5:0.5 A4:0.5 F#4:1 -:2",
                            "outro": "$lo G4:0.5 A4:1 -:2.5 -:0.5 E5:0.5 G5:0.75 F5:0.25 E5:1 C5:1 A4:4"
                        } },
                        { "id": "nylon", "instrument": "nylon guitar", "role": "lead", "sections": ["B"], "melody": "-:1 D5:0.5 C5:0.5 D5:1 F5:1 E5:1.5 C5:0.5 -:2 -:0.5 E5:0.5 F5:0.5 A5:0.5 G5:1 F5:1 E5:2 D5:1 B4:1 -:1 Bb4:0.5 A4:0.5 Bb4:1 D5:1 C5:1.5 A4:0.5 -:2 -:0.5 F5:0.5 D5:0.5 C5:0.5 D5:2 C5:2 Bb4:1 G4:1" }
                    ],
                    "drums": { "style": "lofi", "volume": 0.8 }
                }),
            ),
        ),
        (
            "edm",
            (
                "EDM: a filtered supersaw intro that opens through the build, a snare-roll pre-drop, a pumping drop with a syncopated pluck hook, a soft breakdown with its own chords, a second build and drop",
                "Harmony: intro and build sit on i (Am) with slow changes; the drop is VI-VII-v-i (F G Em Am); the breakdown softens to Fmaj7 G Em7 Am7. The supersaw's filter sweeps from 300 Hz to fully open across the intro and build (\"filter\" per section). Hook: an off-beat pluck motif ($hook) sequenced up a step, answered higher in its second half; the breakdown plays it twice as slow ($hook*2) on a gliding lead. The bass plays the off-beats between the kicks and everything but the melody ducks under the kick (master edm).",
                json!({
                    "tempo": 126, "key": "A minor", "master": "edm", "feel": "tight",
                    "motifs": { "hook": "-:0.5 A5:0.5 C6:0.75 A5:0.25 G5:0.5 A5:1 E5:0.5", "hi": "-:0.5 C6:0.5 F6:0.75 C6:0.25 A5:0.5 C6:1 G5:0.5" },
                    "sections": [
                        { "name": "intro", "bars": 8, "chords": "Am | Am | F | F | C | C | G | G", "drums": { "kick": "x...x...x...x...", "hat": "..x...x...x...x." }, "energy": 2 },
                        { "name": "build", "bars": 8, "chords": "F | G | Em | Am", "drums": "halftime", "energy": 3 },
                        { "name": "drop", "bars": 16, "chords": "F | G | Em | Am", "energy": 5, "into": "build" },
                        { "name": "break", "bars": 8, "chords": "Fmaj7 | G | Em7 | Am7", "drums": false, "energy": 2 },
                        { "name": "build2", "bars": 4, "chords": "F | G | Esus4 | E", "drums": "halftime", "energy": 3 },
                        { "name": "drop2", "bars": 16, "chords": "F | G | Em | Am", "energy": 5, "into": "build" },
                        { "name": "outro", "bars": 8, "chords": "F | G | Em | Am", "drums": { "kick": "x...x...x...x..." }, "energy": 2 }
                    ],
                    "tracks": [
                        { "id": "saws", "instrument": "synth:supersaw", "role": "chords", "sections": ["intro", "build", "drop", "build2", "drop2", "outro"],
                          "rhythm": { "intro": "pulse", "build": "pulse", "build2": "pulse", "outro": "pad", "default": "stabs" },
                          "filter": { "intro": [300, 1200], "build": [1200, 9000], "build2": [2000, 12000], "outro": [6000, 500], "default": 16000 } },
                        { "id": "pad", "instrument": "synth:pad", "role": "pad", "sections": ["intro", "break"] },
                        { "id": "bass", "instrument": "synth:saw", "rhythm": { "build": "root", "build2": "root", "default": "offbeat" }, "octave": 2, "sections": ["build", "drop", "build2", "drop2"] },
                        { "id": "sub", "instrument": "synth:sub", "rhythm": "lock", "volume": 0.6, "sections": ["drop", "drop2"] },
                        { "id": "hook", "instrument": "synth:pluck", "role": "lead", "sections": ["drop", "drop2"], "melody": "$hook $hook+1 -:0.5 G5:0.5 B5:0.75 G5:0.25 E5:0.5 G5:1 B5:0.5 C6:1.5 B5:0.5 A5:2 $hook $hook+1 -:0.5 G5:0.5 B5:0.75 C6:0.25 D6:0.5 E6:1.5 E6:1 D6:0.5 C6:0.5 A5:2 $hi $hi+1 -:0.5 B5:0.5 E6:0.75 B5:0.25 G5:0.5 B5:1 D6:0.5 E6:1.5 D6:0.5 C6:1 A5:1 C6:0.5 A5:0.5 C6:0.5 F6:1 E6:0.5 C6:1 D6:0.5 B5:0.5 D6:0.5 G6:1 F6:0.5 D6:1 B5:1 G5:0.5 B5:0.5 E6:2 E6:1 C6:0.5 B5:0.5 A5:2" },
                        { "id": "break-lead", "instrument": "synth:lead", "role": "lead", "sections": ["break"], "melody": "$hook*2 -:1 G5:1 B5:1.5 G5:0.5 E5:1 G5:2 A5:1 $hook*2 -:1 G5:1 B5:1.5 D6:0.5 C6:1 B5:1 A5:2" }
                    ],
                    "drums": { "style": "four-on-floor" }
                }),
            ),
        ),
        (
            "jazz",
            (
                "Jazz: an AABA tune in F for alto sax with a minor ii-V bridge, rootless piano comping, walking bass, ride and hi-hat on 2 and 4, a sax solo chorus and a tag ending",
                "Harmony: A is I-VI7b9-ii-V twice through (Fmaj7 D7b9 Gm7 C7 Am7 D7 Gm7 C7); the bridge goes to the IV through its own ii-V (Cm7 F7 Bbmaj7) and a minor iv (Bbm6). Melody: the head ($head) is the same six bars with two endings; the solo is 8th-note lines that outline each chord with chromatic passing notes. The piano plays rootless voicings in Charleston and syncopated patterns under the sax; the bass walks with half-step approaches.",
                json!({
                    "tempo": 132, "key": "F major", "swing": 0.62, "feel": "loose", "master": "jazz", "space": "room",
                    "motifs": { "head": "-:0.5 A4:0.5 C5:0.5 E5:1.5 D5:0.5 C5:0.5 Eb5:1.5 D5:0.5 C5:0.5 A4:1 F#4:0.5 G4:1 -:0.5 Bb4:0.5 D5:0.5 F5:1 E5:0.5 E5:2 -:1 C5:0.5 D5:0.5 E5:0.5 G5:1 E5:0.5 C5:1 A4:1 F#5:1.5 E5:0.5 D5:0.5 C5:1 A4:0.5" },
                    "sections": [
                        { "name": "A", "bars": 8, "chords": "Fmaj7 | D7b9 | Gm7 | C7 | Am7 | D7 | Gm7 | C7", "drums": "brushes", "energy": 2 },
                        { "name": "A2", "bars": 8, "chords": "Fmaj7 | D7b9 | Gm7 | C7 | Am7 | D7 | Gm7 | C7", "energy": 3 },
                        { "name": "bridge", "bars": 8, "chords": "Cm7 | F7 | Bbmaj7 | Bbm6 | Am7 | D7b9 | Gm7 | C7alt", "energy": 3 },
                        { "name": "A3", "bars": 8, "chords": "Fmaj7 | D7b9 | Gm7 | C7 | Am7 | D7 | Gm7 | C7", "energy": 3 },
                        { "name": "solo", "bars": 16, "chords": "Fmaj7 | D7b9 | Gm7 | C7 | Am7 | D7 | Gm7 | C7", "energy": 5 },
                        { "name": "tag", "bars": 4, "chords": "Gm7 | C7 | Fmaj7 | Fmaj7", "drums": "brushes", "energy": 1 }
                    ],
                    "tracks": [
                        { "id": "piano", "instrument": "piano", "role": "chords", "rhythm": { "A": "charleston", "default": "jazz-comp" }, "voicing": "rootless" },
                        { "id": "bass", "instrument": "acoustic bass", "rhythm": "walking" },
                        { "id": "sax", "instrument": "alto sax", "role": "lead", "pan": 0.15, "melody": {
                            "A": "$head Bb4:0.5 D5:0.5 F5:0.5 A5:1.5 G5:0.5 F5:0.5 E5:1 C5:0.5 Bb4:1 -:1.5",
                            "A2": "$head Bb4:0.5 D5:0.5 F5:0.5 A5:1.5 G5:0.5 F5:0.5 E5:1 D5:0.5 C5:2.5",
                            "A3": "$head Bb4:0.5 D5:0.5 F5:0.5 A5:1.5 G5:0.5 F5:0.5 E5:1 D5:0.5 C5:2.5",
                            "bridge": "-:0.5 G4:0.5 Bb4:0.5 D5:0.5 Eb5:1.5 D5:0.5 C5:1 A4:0.5 Eb5:1.5 D5:0.5 C5:0.5 D5:3 -:1 -:0.5 Db5:0.5 F5:0.5 G5:1.5 F5:0.5 Db5:0.5 C5:1 E5:0.5 G5:1.5 E5:0.5 C5:0.5 Eb5:1.5 C5:0.5 A4:1 F#4:1 -:0.5 D5:0.5 F5:0.5 A5:1 G5:0.5 F5:1 E5:1 Db5:0.5 Bb4:0.5 Ab4:2",
                            "solo": "C5:0.5 D5:0.5 E5:0.5 G5:0.5 A5:0.5 G5:0.5 E5:0.5 C5:0.5 Eb5:0.5 D5:0.5 C5:0.5 A4:0.5 F#4:1 -:0.5 A4:0.5 Bb4:0.5 C5:0.5 D5:0.5 F5:0.5 A5:1 G5:0.5 F5:0.5 E5:0.5 G5:0.5 A5:0.5 G5:0.5 E5:0.5 Db5:0.5 C5:0.5 Bb4:0.5 -:0.5 C5:0.5 E5:0.5 G5:0.5 A5:1.5 G5:0.5 A5:0.5 F#5:0.5 D5:0.5 C5:0.5 A4:1 -:1 -:0.5 Bb4:0.5 D5:0.5 F5:0.5 E5:0.5 D5:0.5 C#5:0.5 D5:0.5 E5:1.5 C5:0.5 G4:2",
                            "tag": "Bb4:0.5 D5:0.5 F5:0.5 A5:1.5 G5:1 E5:2 C5:2 A4:4 -:4"
                        } }
                    ],
                    "drums": { "style": "jazz", "volume": 0.6 }
                }),
            ),
        ),
        (
            "rock",
            (
                "Rock: a palm-muted riff verse, an open power-chord chorus with a sung-style guitar lead, a bridge that drops to the IV, a stop before the last chorus",
                "Harmony: verse riffs on E5 with G5 and A5 pushes, the chorus opens to G5 D5 E5 C5-D5 (bVI-bVII lift), the bridge sits on A5 C5 E5 B5 and builds on the V. Guitars: two real takes, hard left and right, palm-muted 8ths in the verse, ringing 8ths in the chorus, through a crunch amp; the lead's second half answers its first a third higher. The bass doubles the guitars' 8ths (it locks with every kick), the drums push slightly ahead (feel pushed) and go to the ride in the last chorus.",
                json!({
                    "tempo": 132, "key": "E minor", "feel": "pushed", "master": "rock", "space": "room",
                    "sections": [
                        { "name": "intro", "bars": 4, "chords": "E5 . . G5 | A5 . . . | C5 . D5 . | E5 . . .", "energy": 3 },
                        { "name": "verse", "bars": 8, "chords": "E5 . . G5 | A5 . . . | C5 . D5 . | E5 . . .", "energy": 3 },
                        { "name": "chorus", "bars": 8, "chords": "G5 | D5 | E5 | C5 . D5 .", "energy": 4 },
                        { "name": "verse2", "bars": 8, "chords": "E5 . . G5 | A5 . . . | C5 . D5 . | E5 . . .", "energy": 3 },
                        { "name": "bridge", "bars": 4, "chords": "A5 | C5 | E5 | B5", "drums": "halftime", "energy": 2 },
                        { "name": "chorus2", "bars": 8, "chords": "G5 | D5 | E5 | C5 . D5 .", "energy": 5, "into": "stop" },
                        { "name": "end", "bars": 2, "chords": "E5 | E5", "drums": { "kick": "x...............", "crash": "x..............." }, "energy": 4 }
                    ],
                    "tracks": [
                        { "id": "guitars", "instrument": "pluck", "role": "chords", "voicing": "power", "octave": 3, "double": true, "fx": { "amp": "crunch", "eq": { "mid": -2, "high": -3 } },
                          "rhythm": { "chorus": "rock-8ths", "chorus2": "rock-8ths", "bridge": "pad", "end": "pad", "default": "chug" } },
                        { "id": "bass", "instrument": "pick bass", "rhythm": { "bridge": "root", "end": "pedal", "default": "root-8ths" }, "sections": ["verse", "chorus", "verse2", "bridge", "chorus2", "end"] },
                        { "id": "lead", "instrument": "pluck", "role": "lead", "fx": { "amp": "crunch", "eq": { "mid": 1, "high": -4 } }, "send": 0.25, "delay": 0.15, "sections": ["chorus", "chorus2"],
                          "melody": "B4:1 G4:0.5 A4:0.5 B4:1.5 D5:0.5 D5:1 A4:0.5 F#4:0.5 A4:2 -:0.5 E5:1 D5:0.5 B4:1 G4:1 G4:1.5 E4:0.5 F#4:2 D5:1 B4:0.5 C5:0.5 D5:1.5 G5:0.5 F#5:1 D5:0.5 A4:0.5 D5:2 -:0.5 G5:1 F#5:0.5 E5:1 B4:1 C5:2 D5:2" }
                    ],
                    "drums": { "style": "rock" }
                }),
            ),
        ),
        (
            "cinematic",
            (
                "Cinematic: a D-pedal opening, a horn theme that rises in sequence, strings that swell and an ostinato that drives the climax, where the theme returns high in the strings over a Neapolitan turn",
                "Harmony: the opening holds D in the bass (Dm Bb/D), the rise moves i-VI-III-VII and lands on the V (A), the swell darkens (Gm/Bb, Dm/C), the climax goes Bb F/A Gm Dm/F Eb Bb/D C A (the Eb is the Neapolitan colour). Melody: the horn theme ($theme) rises a third on its repeat and answers itself; at the climax the strings carry it two octaves up. Expression: strings, horns and choir swell into long notes and taper at phrase ends, the horn adds vibrato; the ostinato keeps 8ths/16ths moving under the long lines.",
                json!({
                    "tempo": 80, "key": "D minor", "master": "cinematic", "sounds": "musescore", "space": "hall",
                    "motifs": { "theme": "D4:1.5 E4:0.5 F4:1 A4:1 G4:1.5 F4:0.5 D4:2" },
                    "sections": [
                        { "name": "open", "bars": 4, "chords": "Dm | Bb/D | Dm | Bb/D", "drums": false, "energy": 1 },
                        { "name": "rise", "bars": 8, "chords": "Dm | Bb | F | C | Dm | Bb | Gm | A", "drums": false, "energy": 3 },
                        { "name": "swell", "bars": 8, "chords": "Bb | C | Dm | Dm/C | Gm/Bb | A | Dm | C/E", "drums": { "lowtom": "x.......x.......", "floortom": "..........x....." }, "energy": 4 },
                        { "name": "climax", "bars": 8, "chords": "Bb | F/A | Gm | Dm/F | Eb | Bb/D | C | A", "drums": "cinematic", "energy": 5, "into": "build" },
                        { "name": "end", "bars": 4, "chords": "Dm | Bb/D | Gm/D | Dm", "drums": false, "energy": 2 }
                    ],
                    "tracks": [
                        { "id": "strings", "instrument": "strings", "role": "pad", "rhythm": "swell", "octave": 3 },
                        { "id": "piano", "instrument": "piano", "role": "chords", "rhythm": "arp", "sections": ["open", "rise", "end"] },
                        { "id": "ostinato", "instrument": "strings", "role": "chords", "rhythm": "ostinato", "sections": ["swell", "climax"] },
                        { "id": "basses", "instrument": "contrabass", "rhythm": { "open": "pedal", "end": "pedal", "default": "ballad-bass" } },
                        { "id": "horn", "instrument": "french horn", "role": "lead", "sections": ["rise", "swell", "end"], "melody": {
                            "rise": "$theme F4:1.5 G4:0.5 A4:1 C5:1 E5:1.5 D5:0.5 C5:2 A4:1.5 Bb4:0.5 A4:1 F4:1 D5:2 Bb4:2 G4:1 Bb4:1 D5:1 C5:0.5 Bb4:0.5 A4:3 -:1",
                            "swell": "F4:1.5 G4:0.5 Bb4:1 D5:1 C5:1.5 Bb4:0.5 G4:2 A4:1.5 Bb4:0.5 A4:1 F4:1 D4:2 F4:2 G4:1.5 A4:0.5 Bb4:1 D5:1 C#5:2 E5:2 D5:1.5 C5:0.5 A4:2 G4:2 E4:1 G4:1",
                            "end": "A4:3 F4:1 F4:4 G4:2 Bb4:2 A4:4"
                        } },
                        { "id": "theme-high", "instrument": "strings", "role": "lead", "sections": ["climax"], "melody": "D6:1.5 C6:0.5 Bb5:1 F5:1 A5:1.5 G5:0.5 F5:2 G5:1.5 A5:0.5 Bb5:1 D6:1 C6:1.5 Bb5:0.5 A5:2 G5:1.5 Ab5:0.5 Bb5:1 Eb6:1 D6:2 Bb5:2 C6:1.5 D6:0.5 E6:2 C#6:4" },
                        { "id": "choir", "instrument": "choir", "role": "pad", "sections": ["climax"] },
                        { "id": "timpani", "instrument": "timpani", "role": "perc", "sections": ["climax"], "melody": "Bb2:0.5 Bb2:0.5 Bb2:1 -:2 F2:0.5 F2:0.5 F2:1 -:2 G2:0.5 G2:0.5 G2:1 -:2 F2:0.5 F2:0.5 F2:1 -:2 G2:0.5 G2:0.5 G2:1 -:2 F2:0.5 F2:0.5 F2:1 -:2 G2:0.25 G2:0.25 G2:0.25 G2:0.25 G2:1 -:2 A2:0.25 A2:0.25 A2:0.25 A2:0.25 A2:1 A2:2" }
                    ],
                    "drums": { "kit": "orchestral" }
                }),
            ),
        ),
        (
            "hiphop",
            (
                "Hip-hop: dark i-VI-iv-V keys with space for a rapper in the verse, an 808 that slides with the kick, a bell hook on the lifting VI-VII-v-i, vibraphone ear candy every 4 bars",
                "Harmony: verse Cm9 Abmaj7 Fm9 G7b9 (the G7b9 pulls back to Cm), hook Abmaj7 Bb Gm7 Cm9 (lifts, then lands). The verse leaves the middle free for a vocal: sparse neo-soul keys, a vibes figure only at the end of each 4 bars. Hook: a syncopated bell line whose second half answers higher. The 808 follows every kick and glides when notes overlap; snare and keys sit behind the beat (laidback), the hats swing.",
                json!({
                    "tempo": 90, "key": "C minor", "swing": 0.56, "swingNote": 16, "feel": "laidback", "master": "hiphop",
                    "sections": [
                        { "name": "intro", "bars": 4, "chords": "Cm9 | Abmaj7 | Fm9 | G7b9", "drums": false, "energy": 2 },
                        { "name": "verse", "bars": 16, "chords": "Cm9 | Abmaj7 | Fm9 | G7b9", "energy": 3 },
                        { "name": "hook", "bars": 8, "chords": "Abmaj7 | Bb | Gm7 | Cm9", "energy": 4 },
                        { "name": "verse2", "bars": 8, "chords": "Cm9 | Abmaj7 | Fm9 | G7b9", "energy": 3 },
                        { "name": "hook2", "bars": 8, "chords": "Abmaj7 | Bb | Gm7 | Cm9", "energy": 5 },
                        { "name": "outro", "bars": 4, "chords": "Cm9 | Abmaj7 | Fm9 | Cm9", "drums": { "hat": "x.x.x.x.x.x.x.x.", "kick": "x..............." }, "energy": 2 }
                    ],
                    "tracks": [
                        { "id": "keys", "instrument": "electric piano", "role": "chords", "rhythm": { "hook": "lofi-stabs", "hook2": "lofi-stabs", "default": "neo-soul" } },
                        { "id": "808", "instrument": "synth:808", "rhythm": "808", "sections": ["verse", "hook", "verse2", "hook2"] },
                        { "id": "strings", "instrument": "strings", "role": "pad", "sections": ["hook", "hook2"], "volume": 0.6 },
                        { "id": "hook", "instrument": "synth:bell", "role": "lead", "sections": ["hook", "hook2"], "melody": "-:0.5 G5:0.5 Eb5:0.5 C5:1 Eb5:0.5 G5:1 F5:1.5 D5:0.5 Bb4:1 -:1 -:0.5 G5:0.5 F5:0.5 D5:1 F5:0.5 G5:1 Eb5:2 D5:1 C5:1 -:0.5 G5:0.5 Eb5:0.5 C5:1 Eb5:0.5 G5:1 F5:1 G5:0.5 F5:0.5 D5:1 Bb4:1 -:0.5 Bb5:0.5 G5:0.5 F5:1 D5:0.5 F5:1 G5:2 -:2" },
                        { "id": "candy", "instrument": "vibes", "role": "counter", "sections": ["verse", "verse2"], "melody": "-:14 G5:0.5 Eb5:0.5 D5:0.5 B4:0.5 -:14 C5:0.5 D5:0.5 Eb5:0.5 G5:0.5" }
                    ],
                    "drums": { "style": "hiphop" }
                }),
            ),
        ),
        (
            "folk",
            (
                "Folk: a strummed steel-string guitar (two takes), upright bass, a harmonica verse tune and a fiddle chorus hook, light shaker and rim",
                "Harmony: the verse walks G Em7 Cadd9 G/B Am7 C to a Dsus4-D half cadence; the chorus starts on the IV (C G/B Am7 G) and turns through D/F# and Em C to Dsus4 D. Melodies: the harmonica starts after the beat and breathes every 4 bars; the fiddle hook repeats its first bar in bar 5 and climbs to the high B. Guitars strum D-DU-UDU with real 6-string shapes; the bass plays root and fifth with the kick.",
                json!({
                    "tempo": 96, "key": "G major", "feel": "loose", "master": "acoustic", "space": "room",
                    "sections": [
                        { "name": "intro", "bars": 4, "chords": "G | Em7 | Cadd9 | Dsus4 D", "drums": false, "energy": 2 },
                        { "name": "verse", "bars": 8, "chords": "G | Em7 | Cadd9 | G/B | Am7 | C | Dsus4 | D", "energy": 3 },
                        { "name": "chorus", "bars": 8, "chords": "C | G/B | Am7 | G | C | D/F# | Em C | Dsus4 D", "energy": 4 },
                        { "name": "verse2", "bars": 8, "chords": "G | Em7 | Cadd9 | G/B | Am7 | C | Dsus4 | D", "energy": 3 },
                        { "name": "chorus2", "bars": 8, "chords": "C | G/B | Am7 | G | C | D/F# | Em C | Dsus4 D", "energy": 5 },
                        { "name": "outro", "bars": 4, "chords": "C | G/B | Am7 | G", "drums": false, "energy": 2 }
                    ],
                    "tracks": [
                        { "id": "guitar", "instrument": "steel guitar", "role": "chords", "rhythm": { "intro": "picking", "outro": "picking", "default": "folk-strum" }, "double": true },
                        { "id": "bass", "instrument": "upright bass", "rhythm": "ballad-bass", "sections": ["verse", "chorus", "verse2", "chorus2"] },
                        { "id": "harmonica", "instrument": "harmonica", "role": "lead", "sections": ["verse", "verse2"], "melody": "-:1 D5:0.5 B4:0.5 D5:1 G5:1 E5:1.5 D5:0.5 B4:2 -:0.5 G4:0.5 C5:0.5 D5:0.5 E5:1 D5:1 B4:3 -:1 -:1 A4:0.5 C5:0.5 E5:1 D5:1 C5:1.5 E5:0.5 G5:2 G5:1 F#5:0.5 E5:0.5 D5:2 A4:2 -:2" },
                        { "id": "fiddle", "instrument": "fiddle", "role": "lead", "sections": ["chorus", "chorus2", "outro"], "melody": {
                            "default": "E5:0.5 G5:1 G5:0.5 A5:1 G5:1 D5:1.5 B4:0.5 D5:2 -:0.5 E5:0.5 G5:0.5 A5:0.5 C6:1 B5:1 G5:3 -:1 E5:0.5 G5:1 G5:0.5 A5:1 G5:1 F#5:1.5 E5:0.5 D5:2 E5:1 G5:1 E5:1 C5:1 D5:2 F#5:1 A5:1",
                            "outro": "E5:0.5 G5:1 G5:0.5 A5:1 G5:1 D5:1.5 B4:0.5 D5:2 C5:2 E5:2 D5:4"
                        } }
                    ],
                    "drums": { "pattern": { "kick": "x.......x.......", "rim": "....x.......x...", "shaker": "xoxoxoxoxoxoxoxo" }, "kit": "brush", "volume": 0.7 }
                }),
            ),
        ),
        (
            "orchestral",
            (
                "Orchestral: an A-B-A form in C with a descending bass line, flute theme, an A-minor oboe B section over harp, pizzicato, a horn counter-melody when A returns, and a plagal-perfect cadence",
                "Harmony: A walks the bass down C B A G F E D to G7 (C G/B Am Em/G F C/E Dm7 G7); B turns to A minor with its own walk (Am E/G# Am/G D/F# F C/E Dm E7); the coda closes Fmaj7, Dm7-G7, C. Melody: the flute theme answers its first 4 bars a fourth higher; the oboe takes B; when A returns a horn plays a slow counter-line under the flute (common tones, the 7th of G7 resolving). Strings swell, the cellos carry the bass line, pizzicato and harp keep the 8ths moving.",
                json!({
                    "tempo": 96, "key": "C major", "master": { "preset": "cinematic", "high": 4 }, "sounds": "musescore", "space": "hall",
                    "sections": [
                        { "name": "A", "bars": 8, "chords": "C | G/B | Am | Em/G | F | C/E | Dm7 | G7", "energy": 2 },
                        { "name": "B", "bars": 8, "chords": "Am | E/G# | Am/G | D/F# | F | C/E | Dm | E7", "energy": 4 },
                        { "name": "A2", "bars": 8, "chords": "C | G/B | Am | Em/G | F | C/E | Dm7 | G7", "energy": 4 },
                        { "name": "coda", "bars": 4, "chords": "Fmaj7 | Dm7 G7 | C | C", "energy": 2 }
                    ],
                    "tracks": [
                        { "id": "strings", "instrument": "strings", "role": "pad", "rhythm": "swell" },
                        { "id": "cellos", "instrument": "cello", "role": "bass", "octave": 3, "rhythm": { "coda": "pedal", "default": "ballad-bass" } },
                        { "id": "basses", "instrument": "contrabass", "rhythm": "pedal", "volume": 0.6, "sections": ["B", "A2", "coda"] },
                        { "id": "pizz", "instrument": "pizzicato strings", "role": "chords", "rhythm": "ballad", "sections": ["A", "A2"] },
                        { "id": "harp", "instrument": "harp", "role": "chords", "rhythm": "arp", "sections": ["B", "coda"] },
                        { "id": "flute", "instrument": "flute", "role": "lead", "sections": ["A", "A2", "coda"], "melody": {
                            "default": "E5:1 G5:1 C6:1.5 B5:0.5 B5:1 A5:0.5 G5:0.5 D5:2 C5:0.5 E5:0.5 A5:2 G5:1 G5:1.5 E5:0.5 B4:2 A5:1 C6:1 F6:1.5 E6:0.5 E6:1 D6:0.5 C6:0.5 G5:2 F5:0.5 A5:0.5 D6:1 C6:1 A5:1 B5:2 -:1 G5:1",
                            "coda": "A5:2 C6:1 E6:1 F6:1 D6:1 B5:1 G5:1 C6:4 -:4"
                        } },
                        { "id": "oboe", "instrument": "oboe", "role": "lead", "sections": ["B"], "melody": "-:1 E5:1 A5:1.5 G#5:0.5 B5:2 G#5:1 E5:1 C6:1.5 B5:0.5 A5:2 F#5:2 A5:1 D6:1 C6:1.5 A5:0.5 F5:2 G5:1 E5:1 C5:2 D5:0.5 F5:0.5 A5:1 G5:1 F5:1 E5:2 G#5:1 B5:1" },
                        { "id": "horn", "instrument": "french horn", "role": "counter", "sections": ["A2"], "melody": "C4:2 E4:2 D4:4 C4:2 E4:2 B3:4 C4:2 A3:2 G3:4 A3:2 F4:2 F4:2 D4:2" }
                    ]
                }),
            ),
        ),
        (
            "ambient",
            (
                "Ambient: slow lydian-coloured pads whose filter opens and closes, a sparse FM bell with long echoes, a held bass that enters when it blooms, no drums",
                "Harmony: drift holds each chord two bars (Dmaj9 Bm11 Gmaj7#11 Asus4-A), bloom moves every bar (Gmaj9 A6 F#m11 Bm9 Gmaj9 Em9 Asus4 A), the fade rests on Dmaj9. The pad's filter is part of the composition: 900 Hz in the drift, opening to 3 kHz through the bloom, closing at the end. The bell melody is mostly space; bloom answers drift a register higher. Everything sends to a long hall and the delay.",
                json!({
                    "tempo": 70, "key": "D major", "feel": "loose", "master": { "preset": "ambient", "high": 1.5 }, "space": "hall",
                    "sections": [
                        { "name": "drift", "bars": 8, "chords": "Dmaj9 | Dmaj9 | Bm11 | Bm11 | Gmaj7#11 | Gmaj7#11 | Asus4 | A", "energy": 2 },
                        { "name": "bloom", "bars": 8, "chords": "Gmaj9 | A6 | F#m11 | Bm9 | Gmaj9 | Em9 | Asus4 | A", "energy": 3 },
                        { "name": "drift2", "bars": 8, "chords": "Dmaj9 | Dmaj9 | Bm11 | Bm11 | Gmaj7#11 | Gmaj7#11 | Asus4 | A", "energy": 2 },
                        { "name": "fade", "bars": 4, "chords": "Dmaj9 | Dmaj9 | Dmaj9 | Dmaj9", "energy": 1 }
                    ],
                    "tracks": [
                        { "id": "pad", "instrument": "synth:pad", "role": "pad", "send": 0.45, "filter": { "drift": 900, "bloom": [900, 3200], "drift2": [3200, 1200], "fade": [1200, 400] } },
                        { "id": "halo", "instrument": "halo pad", "role": "fx", "octave": 5, "sections": ["bloom"], "volume": 0.7 },
                        { "id": "bass", "instrument": "fretless bass", "rhythm": "pedal", "sections": ["bloom", "drift2"] },
                        { "id": "bell", "instrument": "synth:bell", "role": "lead", "send": 0.5, "delay": 0.35, "volume": 0.55, "sections": ["drift", "bloom", "drift2", "fade"], "melody": {
                            "default": "-:1.5 F#5:1 A5:1.5 E5:4 -:1 D5:1.5 F#5:1.5 C#5:4 -:2.5 B5:1 A5:0.5 E5:3 -:1 -:1.5 E5:1.5 D5:1 A4:4",
                            "bloom": "-:1 A5:1.5 B5:0.5 D6:1 C#6:4 -:1.5 A5:1 F#5:1.5 E5:4 -:1 B5:1.5 D6:0.5 F#6:1 E6:4 -:2.5 D6:1 B5:0.5 A5:4",
                            "fade": "-:1.5 F#5:1 A5:1.5 E5:4 D5:8"
                        } }
                    ]
                }),
            ),
        ),
        (
            "rnb",
            (
                "R&B / neo-soul: a laid-back Rhodes on IVmaj9-iii7-ii9-V13, a clean guitar melody built from one motif moved down a step, a chorus with a minor ii-V turn, finger bass with the kick",
                "Harmony: verse Abmaj9 Gm7 Fm9 Bb13 in Eb, chorus Abmaj9 Bb13 then Gm7-C7b9 into Fm9-Bb7sus4. Melody: the motif ($s) is sequenced down a step ($s-1) and answered with a longer line; the chorus sits higher. Feel: laid back, swung 16ths, neo-soul comping with pushes; the bass locks with an R&B kick and walks up into chord changes.",
                json!({
                    "tempo": 84, "key": "Eb major", "swing": 0.57, "swingNote": 16, "feel": "laidback", "master": "hiphop", "space": "plate",
                    "motifs": { "s": "-:0.5 Eb5:0.25 F5:0.25 G5:1 Bb5:0.5 G5:0.5 F5:1" },
                    "sections": [
                        { "name": "intro", "bars": 4, "chords": "Abmaj9 | Gm7 | Fm9 | Bb13", "drums": false, "energy": 2 },
                        { "name": "verse", "bars": 8, "chords": "Abmaj9 | Gm7 | Fm9 | Bb13", "energy": 3 },
                        { "name": "chorus", "bars": 8, "chords": "Abmaj9 | Bb13 | Gm7 C7b9 | Fm9 Bb7sus4", "energy": 4 },
                        { "name": "verse2", "bars": 8, "chords": "Abmaj9 | Gm7 | Fm9 | Bb13", "energy": 3 },
                        { "name": "chorus2", "bars": 8, "chords": "Abmaj9 | Bb13 | Gm7 C7b9 | Fm9 Bb7sus4", "energy": 5 },
                        { "name": "outro", "bars": 4, "chords": "Abmaj9 | Gm7 | Fm9 | Ebmaj9", "drums": false, "energy": 2 }
                    ],
                    "tracks": [
                        { "id": "rhodes", "instrument": "rhodes", "role": "chords", "rhythm": { "intro": "pad", "outro": "pad", "default": "neo-soul" } },
                        { "id": "bass", "instrument": "finger bass", "rhythm": "lock", "sections": ["verse", "chorus", "verse2", "chorus2"] },
                        { "id": "pad", "instrument": "synth:pad", "role": "pad", "sections": ["chorus", "chorus2"], "volume": 0.6 },
                        { "id": "guitar", "instrument": "clean guitar", "role": "lead", "sections": ["verse", "chorus", "verse2", "chorus2"], "melody": {
                            "default": "$s D5:1.5 Bb4:0.5 -:2 $s-1 D5:1 F5:0.5 G5:2.5 $s D5:0.5 F5:0.5 G5:0.5 Bb5:1 G5:1.5 Ab5:1.5 G5:0.5 F5:0.5 Eb5:1.5 F5:2 -:2",
                            "chorus": "C6:1 Bb5:0.5 G5:1 Eb5:1.5 D5:0.5 F5:0.5 G5:1 F5:2 Bb5:1 G5:1 E5:1 Db5:1 C5:1 Ab4:1 Eb5:2",
                            "chorus2": "C6:1 Bb5:0.5 G5:1 Eb5:1.5 D5:0.5 F5:0.5 G5:1 F5:2 Bb5:1 G5:1 E5:1 Db5:1 C5:1 Ab4:1 Eb5:2"
                        } }
                    ],
                    "drums": { "style": "rnb" }
                }),
            ),
        ),
        (
            "trap",
            (
                "Trap: a dark F-minor bell loop in 3-3-2 rhythm, a gliding 808, hat rolls and triplets, a choir pad, a bare verse with pluck fills at the end of each 4 bars",
                "Harmony: Fm9 Dbmaj7 Bbm9 C7b9 (the C7b9's E natural is the pull home); the verse moves to Dbmaj7 Ebsus4 Cm7 C7b9 and leaves space for a rapper. Melody: the bell plays a 3-3-2 figure (dotted 8ths), its second half lands lower and resolves. The 808 hits with every kick and slides between notes; the hats roll (r, t in the pattern). Tight feel: trap is programmed, not played.",
                json!({
                    "tempo": 140, "key": "F minor", "feel": "tight", "master": "hiphop", "space": "plate",
                    "sections": [
                        { "name": "intro", "bars": 4, "chords": "Fm9 | Fm9 | Dbmaj7 | C7b9", "drums": false, "energy": 2 },
                        { "name": "hook", "bars": 8, "chords": "Fm9 | Dbmaj7 | Bbm9 | C7b9", "energy": 5 },
                        { "name": "verse", "bars": 8, "chords": "Dbmaj7 | Ebsus4 | Cm7 | C7b9", "energy": 3 },
                        { "name": "hook2", "bars": 8, "chords": "Fm9 | Dbmaj7 | Bbm9 | C7b9", "energy": 5 },
                        { "name": "outro", "bars": 4, "chords": "Fm9 | Dbmaj7 | Bbm9 | C7b9", "drums": false, "energy": 2 }
                    ],
                    "tracks": [
                        { "id": "choir", "instrument": "choir", "role": "pad", "octave": 4 },
                        { "id": "808", "instrument": "synth:808", "rhythm": "808", "sections": ["hook", "verse", "hook2"] },
                        { "id": "bell", "instrument": "synth:bell", "role": "lead", "sections": ["intro", "hook", "hook2", "outro"], "melody": { "hook2": "C6:0.75 Ab5:0.75 F5:0.5 G5:0.75 Ab5:0.75 Eb5:0.5 F5:1.5 C5:0.5 Db5:1 -:1 Db6:0.75 Bb5:0.75 F5:0.5 Ab5:0.75 Bb5:0.75 F5:0.5 E5:1.5 G5:0.5 Bb5:1 Db6:1 F6:0.75 C6:0.75 Ab5:0.5 Bb5:0.75 C6:0.75 G5:0.5 Ab5:1.5 F5:0.5 Db6:2 Db6:0.75 F6:0.75 Db6:0.5 Bb5:0.75 Ab5:0.75 F5:0.5 G5:2 E5:1 C5:1", "default": "C6:0.75 Ab5:0.75 F5:0.5 G5:0.75 Ab5:0.75 Eb5:0.5 F5:1.5 C5:0.5 Db5:1 -:1 Db6:0.75 Bb5:0.75 F5:0.5 Ab5:0.75 Bb5:0.75 F5:0.5 E5:1.5 G5:0.5 Bb5:1 Db6:1 C6:0.75 Ab5:0.75 F5:0.5 G5:0.75 Ab5:0.75 Eb5:0.5 Ab5:1.5 F5:0.5 C5:2 Db6:0.75 Bb5:0.75 F5:0.5 Ab5:0.75 Bb5:0.75 F5:0.5 C6:2 -:2" } },
                        { "id": "fills", "instrument": "synth:pluck", "role": "counter", "sections": ["verse"], "melody": "-:14 C6:0.5 Bb5:0.5 Ab5:0.5 G5:0.5 -:14 E6:0.5 Db6:0.5 C6:0.5 Bb5:0.5" }
                    ],
                    "drums": { "style": "trap" }
                }),
            ),
        ),
        (
            "house",
            (
                "House: a dorian i9-IV9 groove with off-beat bass and piano stabs, a pad breakdown on new chords, a drop with a call-and-response pluck hook",
                "Harmony: the groove vamps Am9 D9 (A dorian); the breakdown goes Fmaj9 Em9 Dm9 G13; the drop is Fmaj9 G6 Em7 Am9. The hook calls in bar 1, answers a step higher ($h+1), then lands. The bass sits on the off-beats between the kicks (it pumps with the sidechain), the piano plays classic off-beat house stabs, the open hat lifts every off-beat.",
                json!({
                    "tempo": 124, "key": "A dorian", "feel": "tight", "master": "edm",
                    "motifs": { "h": "-:0.5 C6:0.5 -:0.5 A5:0.5 -:0.5 G5:0.5 E5:1" },
                    "sections": [
                        { "name": "intro", "bars": 8, "chords": "Am9 | D9", "drums": { "kick": "x...x...x...x...", "hat": "..x...x...x...x." }, "energy": 2 },
                        { "name": "groove", "bars": 16, "chords": "Am9 | D9", "energy": 3 },
                        { "name": "break", "bars": 8, "chords": "Fmaj9 | Em9 | Dm9 | G13", "drums": false, "energy": 2 },
                        { "name": "drop", "bars": 16, "chords": "Fmaj9 | G6 | Em7 | Am9", "energy": 5, "into": "riser" },
                        { "name": "outro", "bars": 8, "chords": "Am9 | D9", "drums": { "kick": "x...x...x...x...", "hat": "..x...x...x...x." }, "energy": 2 }
                    ],
                    "tracks": [
                        { "id": "piano", "instrument": "piano", "role": "chords", "rhythm": "house-stabs", "sections": ["groove", "drop", "outro"] },
                        { "id": "pad", "instrument": "synth:pad", "role": "pad", "sections": ["intro", "break", "drop"], "filter": { "intro": [400, 2500], "break": 2500, "drop": 1800 } },
                        { "id": "bass", "instrument": "synth:sub", "rhythm": "offbeat", "sections": ["groove", "drop", "outro"] },
                        { "id": "hook", "instrument": "synth:pluck", "role": "lead", "sections": ["drop"], "melody": "$h $h+1 -:0.5 B5:0.5 -:0.5 G5:0.5 -:0.5 E5:0.5 D5:1 C6:1 B5:0.5 A5:2.5 $h $h+1 -:0.5 B5:0.5 -:0.5 D6:0.5 -:0.5 E6:0.5 G6:1 E6:1.5 D6:0.5 C6:2" },
                        { "id": "keys", "instrument": "synth:keys", "role": "lead", "sections": ["break"], "melody": "-:1 A5:1 C6:1.5 B5:0.5 G5:4 -:1 F5:1 A5:1.5 G5:0.5 D5:2 B4:1 D5:1 -:1 A5:1 C6:1.5 B5:0.5 G5:4 -:1 F5:1 A5:1 C6:1 B5:4" }
                    ],
                    "drums": { "style": "house" }
                }),
            ),
        ),
        (
            "synthwave",
            (
                "Synthwave: driving 8th-note saw bass, a 16th-note synth arpeggio, a gated-snare groove, a square-wave chorus lead that answers itself higher",
                "Harmony: verse Am Fmaj7 Dm7 Esus4-E (the E major pulls back to Am), chorus F G Em Am (VI-VII-v-i). Melody: the chorus phrase starts after the beat and repeats a register higher in its second half. Sounds: a saw bass on straight 8ths, a pluck arpeggio that thickens with energy, a soft pad with a closed filter in the verse that opens in the chorus.",
                json!({
                    "tempo": 100, "key": "A minor", "feel": "tight", "master": "pop", "space": "plate",
                    "sections": [
                        { "name": "intro", "bars": 4, "chords": "Am | Fmaj7 | Dm7 | Esus4 E", "drums": false, "energy": 2 },
                        { "name": "verse", "bars": 8, "chords": "Am | Fmaj7 | Dm7 | Esus4 E", "energy": 3 },
                        { "name": "chorus", "bars": 8, "chords": "F | G | Em | Am", "energy": 4 },
                        { "name": "verse2", "bars": 8, "chords": "Am | Fmaj7 | Dm7 | Esus4 E", "energy": 3 },
                        { "name": "chorus2", "bars": 8, "chords": "F | G | Em | Am", "energy": 5 },
                        { "name": "outro", "bars": 4, "chords": "F | G | Am | Am", "drums": false, "energy": 2 }
                    ],
                    "tracks": [
                        { "id": "pad", "instrument": "synth:pad", "role": "pad", "filter": { "intro": [500, 1200], "verse": 1200, "verse2": 1200, "default": 3500 } },
                        { "id": "arp", "instrument": "synth:pluck", "role": "chords", "rhythm": "arp", "sections": ["verse", "chorus", "verse2", "chorus2"] },
                        { "id": "bass", "instrument": "synth:saw", "rhythm": "root-8ths", "octave": 2, "sections": ["verse", "chorus", "verse2", "chorus2", "outro"] },
                        { "id": "lead", "instrument": "synth:square", "role": "lead", "delay": 0.2, "sections": ["chorus", "chorus2"], "melody": "-:0.5 A5:1 G5:0.5 F5:1 E5:1 D5:0.5 E5:1 G5:2.5 -:0.5 B5:1 A5:0.5 G5:1 E5:1 A5:3 -:1 -:0.5 C6:1 B5:0.5 A5:1 G5:1 F5:0.5 G5:1 B5:2.5 -:0.5 E6:1 D6:0.5 B5:1 G5:1 A5:4" },
                        { "id": "verse-lead", "instrument": "synth:lead", "role": "lead", "sections": ["verse2"], "melody": "-:1 E5:1 A5:1 B5:1 C6:2 A5:2 -:1 D5:1 F5:1 A5:1 B5:2 G#5:2 -:1 E5:1 A5:1 B5:1 C6:2 E6:2 -:1 D6:1 C6:1 A5:1 B5:4" }
                    ],
                    "drums": { "style": "synthwave" }
                }),
            ),
        ),
        (
            "funk",
            (
                "Funk: an E-dorian vamp with 16th-note muted guitar, a syncopated slap bass, clavinet stabs, a horn-section riff, and a B section that turns through B7#9",
                "Harmony: the vamp is Em9 A13 (dorian i-IV), the B section goes Cmaj7 B7#9 Em9 A13. The horns play one riff, then answer it with a falling line; in B they play a new line over B7#9. The groove is in the interlock: guitar scratches the 16ths, the bass hits with the kick and pushes the and-of-4, the snare ghosts.",
                json!({
                    "tempo": 106, "key": "E dorian", "swing": 0.54, "swingNote": 16, "master": "pop", "space": "room",
                    "sections": [
                        { "name": "intro", "bars": 4, "chords": "Em9 | A13", "drums": { "kick": "x.....x...x.....", "hat": "xxxxxxxxxxxxxxxx" }, "energy": 2 },
                        { "name": "A", "bars": 8, "chords": "Em9 | A13", "energy": 3 },
                        { "name": "B", "bars": 8, "chords": "Cmaj7 | B7#9 | Em9 | A13", "energy": 4 },
                        { "name": "A2", "bars": 8, "chords": "Em9 | A13", "energy": 5 },
                        { "name": "outro", "bars": 4, "chords": "Em9 | A13 | Em9 | Em9", "energy": 2 }
                    ],
                    "tracks": [
                        { "id": "guitar", "instrument": "clean guitar", "role": "chords", "rhythm": "funk-16ths", "voicing": "shell", "pan": -0.4 },
                        { "id": "clav", "instrument": "clavinet", "role": "chords", "rhythm": "x..x..x...x.x...", "pan": 0.4, "sections": ["A", "B", "A2"] },
                        { "id": "bass", "instrument": "slap bass 1", "rhythm": "syncopated" },
                        { "id": "horns", "instrument": "brass", "role": "lead", "sections": ["A", "B", "A2"], "melody": {
                            "default": "-:0.5 B4:0.5 D5:0.5 E5:0.5 -:0.5 G5:0.5 E5:0.5 D5:0.5 E5:0.75 F#5:0.25 E5:0.5 C#5:0.5 -:2 -:0.5 B4:0.5 D5:0.5 E5:0.5 -:0.5 G5:0.5 E5:0.5 D5:0.5 G5:0.5 F#5:0.5 E5:0.5 D5:0.5 B4:2",
                            "B": "-:0.5 E5:0.5 G5:0.5 B5:1 G5:0.5 E5:1 D#5:1 F#5:0.5 A5:1 D5:1.5 E5:0.5 G5:0.5 B5:0.5 A5:1 B5:0.5 G5:1 F#5:1 E5:0.5 C#5:0.5 E5:2",
                            "A2": "-:0.5 B4:0.5 D5:0.5 E5:0.5 -:0.5 G5:0.5 E5:0.5 D5:0.5 E5:0.75 F#5:0.25 E5:0.5 C#5:0.5 -:2 -:0.5 E5:0.5 G5:0.5 A5:0.5 -:0.5 B5:0.5 A5:0.5 G5:0.5 A5:0.75 B5:0.25 A5:0.5 F#5:0.5 E5:2 -:0.5 B4:0.5 D5:0.5 E5:0.5 -:0.5 G5:0.5 E5:0.5 D5:0.5 E5:0.75 F#5:0.25 E5:0.5 C#5:0.5 -:2 -:0.5 B5:0.5 A5:0.5 G5:0.5 E5:0.5 D5:0.5 B4:0.5 A4:0.5 B4:4"
                        } }
                    ],
                    "drums": { "style": "funk" }
                }),
            ),
        ),
        (
            "ballad",
            (
                "Piano ballad: broken-chord piano, a singing piano melody that rises into the chorus, strings that enter with the chorus, a cello counter-line in the second verse",
                "Harmony: the verse walks C G/B Am7 Em/G F C/E Dm7 to Gsus4-G; the chorus starts on the IV (F G Em7 Am7 Dm7 G/F) and turns Em7-A7 into Dm7-G7. Melody: the verse phrase starts after the beat and is sequenced a step higher in bar 5; the chorus climbs to C6 and D6. The piano's left hand holds the bass (root and fifth in the last chorus) and is pedalled at each chord change; the strings swell in the chorus; the cello answers the melody in verse 2.",
                json!({
                    "tempo": 72, "key": "C major", "master": { "preset": "acoustic", "high": 5 }, "space": "hall",
                    "sections": [
                        { "name": "intro", "bars": 4, "chords": "F | C/E | Dm7 | Gsus4 G", "energy": 2 },
                        { "name": "verse", "bars": 8, "chords": "C | G/B | Am7 | Em/G | F | C/E | Dm7 | Gsus4 G", "energy": 2 },
                        { "name": "chorus", "bars": 8, "chords": "F | G | Em7 | Am7 | Dm7 | G/F | Em7 A7 | Dm7 G7", "energy": 4 },
                        { "name": "verse2", "bars": 8, "chords": "C | G/B | Am7 | Em/G | F | C/E | Dm7 | Gsus4 G", "energy": 3 },
                        { "name": "chorus2", "bars": 8, "chords": "F | G | Em7 | Am7 | Dm7 | G/F | Em7 A7 | Dm7 G7", "energy": 5 },
                        { "name": "outro", "bars": 4, "chords": "F | G | C | C", "energy": 2 }
                    ],
                    "tracks": [
                        { "id": "piano", "instrument": "piano", "role": "chords", "rhythm": { "chorus2": "pop-piano", "default": "ballad" } },
                        { "id": "left-hand", "instrument": "piano", "role": "bass", "rhythm": { "chorus2": "ballad-bass", "default": "pedal" }, "octave": 2 },
                        { "id": "strings", "instrument": "strings", "role": "pad", "rhythm": "swell", "sections": ["chorus", "chorus2", "outro"] },
                        { "id": "melody", "instrument": "piano", "role": "lead", "sections": ["verse", "chorus", "verse2", "chorus2", "outro"], "melody": {
                            "default": "-:0.5 G4:0.5 C5:0.5 D5:0.5 E5:1.5 D5:0.5 D5:2 -:0.5 B4:0.5 C5:0.5 D5:0.5 E5:1.5 G5:0.5 E5:1 C5:1 B4:3 -:1 -:0.5 A4:0.5 C5:0.5 D5:0.5 F5:1.5 E5:0.5 E5:2 -:0.5 C5:0.5 D5:0.5 E5:0.5 F5:1.5 A5:0.5 F5:1 D5:1 C5:2 B4:2",
                            "chorus": "A5:1.5 G5:0.5 F5:1 C6:1 B5:2 -:1 G5:0.5 A5:0.5 B5:1.5 A5:0.5 G5:1 E5:1 C6:3 -:1 A5:1.5 G5:0.5 F5:1 D6:1 B5:2 -:1 G5:0.5 A5:0.5 B5:1 G5:1 C#6:1 E6:1 D6:2 B5:2",
                            "chorus2": "A5:1.5 G5:0.5 F5:1 C6:1 B5:2 -:1 G5:0.5 A5:0.5 B5:1.5 A5:0.5 G5:1 E5:1 C6:3 -:1 A5:1.5 G5:0.5 F5:1 D6:1 B5:2 -:1 G5:0.5 A5:0.5 B5:1 G5:1 C#6:1 E6:1 D6:2 B5:2",
                            "outro": "A5:1.5 G5:0.5 F5:1 C6:1 B5:2 D6:2 C6:4 -:4"
                        } },
                        { "id": "cello", "instrument": "cello", "role": "counter", "sections": ["verse2"], "melody": "-:2 E4:1 G4:1 G4:2 F4:2 E4:2 C4:2 B3:4 A3:2 C4:2 G3:2 C4:2 A3:2 F4:2 F4:2 D4:2" }
                    ]
                }),
            ),
        ),
        (
            "corporate",
            (
                "Uplifting / corporate: staccato piano 8ths, picked clean guitar, claps and kick, strings in the chorus, a glockenspiel hook that climbs by sequence",
                "Harmony: verse Cadd9 G/B Am7 Fmaj7 (the bass steps down), chorus F G Am C/E then F G Csus4 C (it builds to the sus and resolves). Melody: the chorus motif ($c) is moved up a step twice ($c+1, $c+2): a sequence, the classic way to make a hook climb. Bright and tight: pulse piano, picking guitar, pop drums, strings under the chorus.",
                json!({
                    "tempo": 118, "key": "C major", "feel": "tight", "master": "pop", "space": "plate",
                    "motifs": { "c": "-:0.5 C6:0.5 A5:0.5 C6:0.5 F6:1 C6:1" },
                    "sections": [
                        { "name": "intro", "bars": 4, "chords": "Cadd9 | G/B | Am7 | Fmaj7", "drums": false, "energy": 2 },
                        { "name": "verse", "bars": 8, "chords": "Cadd9 | G/B | Am7 | Fmaj7", "energy": 3 },
                        { "name": "chorus", "bars": 8, "chords": "F | G | Am | C/E | F | G | Csus4 | C", "energy": 4 },
                        { "name": "verse2", "bars": 8, "chords": "Cadd9 | G/B | Am7 | Fmaj7", "energy": 3 },
                        { "name": "chorus2", "bars": 8, "chords": "F | G | Am | C/E | F | G | Csus4 | C", "energy": 5 },
                        { "name": "outro", "bars": 2, "chords": "Fmaj7 | C", "drums": false, "energy": 2 }
                    ],
                    "tracks": [
                        { "id": "piano", "instrument": "piano", "role": "chords", "rhythm": { "intro": "arp", "outro": "pad", "default": "pulse" } },
                        { "id": "guitar", "instrument": "clean guitar", "role": "chords", "rhythm": "picking", "sections": ["verse", "chorus", "verse2", "chorus2"] },
                        { "id": "bass", "instrument": "pick bass", "rhythm": "lock", "sections": ["verse", "chorus", "verse2", "chorus2"] },
                        { "id": "strings", "instrument": "strings", "role": "pad", "sections": ["chorus", "chorus2", "outro"] },
                        { "id": "glock", "instrument": "glock", "role": "lead", "sections": ["verse", "chorus", "verse2", "chorus2"], "melody": {
                            "default": "-:1 E6:0.5 D6:0.5 C6:1 G5:1 -:1 D6:0.5 C6:0.5 B5:1 G5:1 -:1 C6:0.5 B5:0.5 A5:1 E5:1 F5:2 -:2",
                            "chorus": "$c $c+1 $c+2 G6:2 E6:1 C6:1 $c $c+1 F6:1 G6:1 F6:1 C6:1 E6:2 -:2",
                            "chorus2": "$c $c+1 $c+2 G6:2 E6:1 C6:1 $c $c+1 F6:1 G6:1 F6:1 C6:1 E6:2 -:2"
                        } }
                    ],
                    "drums": { "style": "pop" }
                }),
            ),
        ),
        (
            "dnb",
            (
                "Liquid drum & bass: a two-step break at 174, a reese bass under rich chords (ii9-V-Imaj9-IVmaj7 with a minor ii-V), a long-note lead that floats at half speed",
                "Harmony: Bbm9 Ebsus4 Abmaj9 Dbmaj7 Gm7b5 C7b9 Fm9 Fm9 (an 8-bar cycle that lands on the minor i through its own ii-V). Melody: long notes in half-time against the fast drums, starting after the beat; its second half climbs to C6 before falling home. The reese plays with the two-step kick; the Rhodes arpeggiates; the pad filter opens into the second roll.",
                json!({
                    "tempo": 174, "key": "F minor", "feel": "tight", "master": { "preset": "edm", "duck": 3 }, "space": "plate",
                    "sections": [
                        { "name": "intro", "bars": 8, "chords": "Bbm9 | Ebsus4 | Abmaj9 | Dbmaj7 | Gm7b5 | C7b9 | Fm9 | Fm9", "drums": false, "energy": 2 },
                        { "name": "roll", "bars": 16, "chords": "Bbm9 | Ebsus4 | Abmaj9 | Dbmaj7 | Gm7b5 | C7b9 | Fm9 | Fm9", "energy": 4 },
                        { "name": "break", "bars": 8, "chords": "Dbmaj7 | C7b9 | Fm9 | Ebsus4", "drums": false, "energy": 2 },
                        { "name": "roll2", "bars": 16, "chords": "Bbm9 | Ebsus4 | Abmaj9 | Dbmaj7 | Gm7b5 | C7b9 | Fm9 | Fm9", "energy": 5, "into": "build" },
                        { "name": "outro", "bars": 8, "chords": "Bbm9 | Ebsus4 | Abmaj9 | Abmaj9", "drums": false, "energy": 1 }
                    ],
                    "tracks": [
                        { "id": "pad", "instrument": "synth:pad", "role": "pad", "filter": { "intro": [500, 2500], "roll2": 4000, "default": 2500 } },
                        { "id": "rhodes", "instrument": "rhodes", "role": "chords", "rhythm": "arp", "sections": ["roll", "break", "roll2"] },
                        { "id": "reese", "instrument": "synth:reese", "rhythm": "lock", "sections": ["roll", "roll2"] },
                        { "id": "lead", "instrument": "synth:lead", "role": "lead", "delay": 0.25, "sections": ["roll", "roll2"], "melody": "-:0.5 F5:2.5 Ab5:1 Bb5:2 Ab5:1 Eb5:1 -:0.5 C6:2.5 Bb5:1 Ab5:4 Bb5:2 G5:1 Db5:1 E5:2 G5:1 Bb5:1 -:0.5 C6:1.5 Ab5:1 G5:1 F5:4 -:0.5 Ab5:2.5 C6:1 Db6:2 C6:1 Bb5:1 -:0.5 Eb6:2.5 Db6:1 C6:4 Db6:2 Bb5:1 G5:1 G5:2 Bb5:1 Db6:1 -:0.5 C6:1.5 Bb5:1 G5:1 F5:4" }
                    ],
                    "drums": { "style": "dnb" }
                }),
            ),
        ),
    ])
});

/// A starting score for a genre: what it is, what makes it work (notes), and the score.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Starter {
    pub description: String,
    pub notes: String,
    pub score: Score,
}

/// The starter names, in order (the usage line lists them).
pub const STARTER_NAMES: &[&str] = &[
    "pop", "lofi", "edm", "jazz", "rock", "cinematic", "hiphop", "folk", "orchestral", "ambient", "rnb", "trap", "house", "synthwave", "funk", "ballad",
    "corporate", "dnb",
];

/// The starter scores by genre. Each description ends with its real tempo and length.
pub fn starters() -> &'static IndexMap<&'static str, Starter> {
    static STARTERS: LazyLock<IndexMap<&'static str, Starter>> = LazyLock::new(|| {
        STARTER_SCORES
            .iter()
            .map(|(name, (description, notes, score))| {
                let score: Score = serde_json::from_value(score.clone()).expect("a starter score is a score");
                let tempo = score.tempo.unwrap_or(120.0);
                let beats: f64 = score.sections.iter().flatten().map(|s| s.bars).sum::<f64>() * score.beats_per_bar.unwrap_or(4.0);
                let description = format!("{description} ({} BPM, {} s)", js(tempo), js((beats * 60.0 / tempo).round()));
                (*name, Starter { description, notes: notes.to_string(), score })
            })
            .collect()
    });
    &STARTERS
}
