//! Music: composes a score (JSON) → MIDI (own writer) → rustysynth with the instruments asset (GeneralUser GS or
//! MuseScore General); parts with fx (amps, EQ, reverb), double or the Karplus-Strong "pluck" render as stems,
//! then a master stage. Also songs with the song pack (ACE-Step 1.5): song, sing, repaint, and a mix review.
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

/// How human the playing is: "exact" (the grid), "tight", "natural" (default) or "loose".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Feel {
    Exact,
    Tight,
    Natural,
    Loose,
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

/// One instrument's part of a score.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Part {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instrument: Option<NameOrNumber>, // a General MIDI name ("piano", "strings"), a number 0-127, or "pluck"
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<Vec<Note>>, // exact notes: ["C4", beat, lengthInBeats, velocity 1-127]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub melody: Option<String>, // quick melody: "E4 D4 C4:2 - G4:0.5" (each note 1 beat unless :length, "-" is a rest)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chords: Option<String>, // "Am F C G" (each chord lasts one bar unless beatsPerChord)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rhythm: Option<String>, // how chords are played: pad, block, arp, strum, pulse, bass, chug
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub octave: Option<f64>, // octave for chords (default 4, bass 2)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub beats_per_chord: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<f64>, // beat where this part starts
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat: Option<f64>, // play the chords/melody this many times
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<f64>, // 0..1
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pan: Option<f64>, // -1 (left) .. 1 (right)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fx: Option<PartFxSetting>, // an amp, distortion, EQ and reverb for this part only
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub double: Option<bool>, // play it twice, hard left and hard right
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

/// One section of a song. The parts and drums loop to fill it; the change into it gets a fill, build, riser or stop.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Section {
    #[serde(default)]
    pub name: String, // intro, verse, chorus, bridge, drop, outro... (parts pick sections by name)
    #[serde(default)]
    pub bars: f64, // (missing: 0, which arrangement() explains)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drums: Option<SectionDrums>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub energy: Option<f64>, // 1 (quiet) to 5 (full out), default 3
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub into: Option<String>, // "fill" | "build" | "riser" | "stop" | "none"
}

/// The drums of a score.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Drums {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<String>, // four-on-floor, hiphop, rock, halftime, trap, bossa, waltz
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<IndexMap<String, String>>, // {"kick": "x...x...", "snare": "....x..."}: each character is a 16th note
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
    pub tracks: Option<Vec<Part>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drums: Option<Drums>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sections: Option<Vec<Section>>, // the song's form (then "bars" is their total)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sounds: Option<String>, // "generaluser" (default), "musescore", or a .sf2/.sf3 file
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub master: Option<MasterSetting>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feel: Option<Feel>, // how human the playing is (default "natural")
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swing: Option<f64>, // 0.5 = straight; 0.54-0.58 subtle, 0.6-0.62 groove, 0.66 = triplet shuffle
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swing_note: Option<u32>, // 8 (default) or 16
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<f64>, // the same seed plays the same human feel again (default 1)
}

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
    ("piano", 0), ("electric piano", 4), ("rhodes", 4), ("organ", 16), ("guitar", 25), ("acoustic guitar", 25),
    ("electric guitar", 27), ("bass", 33), ("synth bass", 38), ("strings", 48), ("violin", 40), ("cello", 42),
    ("harp", 46), ("choir", 52), ("trumpet", 56), ("brass", 61), ("sax", 65), ("flute", 73),
    ("lead", 81), ("synth lead", 81), ("pad", 89), ("synth pad", 89), ("bells", 14), ("music box", 10),
    ("marimba", 12),
];

/// Drum sounds (General MIDI channel 10 note numbers).
pub const DRUM_SOUNDS: &[(&str, u8)] = &[
    ("kick", 36), ("snare", 38), ("rim", 37), ("clap", 39), ("hat", 42), ("pedalhat", 44),
    ("openhat", 46), ("crash", 49), ("ride", 51), ("hightom", 50), ("midtom", 47), ("lowtom", 45),
    ("tambourine", 54), ("cowbell", 56), ("shaker", 70), ("conga", 63), ("bongo", 60),
];

/// Ready-made one-bar drum grooves (16 steps per bar of 4 beats). x = hit, X = accent, o = soft, . = rest.
pub const DRUM_STYLES: &[(&str, &[(&str, &str)])] = &[
    ("four-on-floor", &[("kick", "x...x...x...x..."), ("clap", "....x.......x..."), ("hat", "o.x.o.x.o.x.o.x."), ("openhat", "..o...o...o...o.")]),
    ("hiphop", &[("kick", "x......x..x....."), ("snare", "....X.......X..."), ("hat", "x.x.x.x.x.x.x.xo")]),
    ("rock", &[("kick", "x.......x.x....."), ("snare", "....X.......X..."), ("hat", "x.x.x.x.x.x.x.x.")]),
    ("halftime", &[("kick", "x.........x....."), ("snare", "........X......."), ("hat", "x.x.x.x.x.x.x.x.")]),
    ("trap", &[("kick", "x......x...x...."), ("snare", "........X......."), ("hat", "xoxoxoxoxoxxxoxo")]),
    ("bossa", &[("kick", "x..x..x.x..x..x."), ("rim", "x..x...x..x..x.."), ("hat", "xxxxxxxxxxxxxxxx")]),
    ("waltz", &[("kick", "x..........."), ("snare", "....o...o..."), ("hat", "x...x...x...")]),
];

/// How chords are played.
pub const RHYTHMS: &[&str] = &["pad", "block", "arp", "strum", "pulse", "bass", "chug"];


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

const AMPS: &[(&str, Amp)] = &[
    ("clean", Amp { drive: 1.5, second: None, before: &[("highpass", 80.0, None, None)], cabinet: &[("peaking", 2500.0, Some(2.0), Some(1.0)), ("lowpass", 7500.0, Some(0.0), Some(0.7))] }),
    (
        "crunch",
        Amp {
            drive: 8.0,
            second: None,
            before: &[("highpass", 90.0, None, None), ("peaking", 800.0, Some(4.0), Some(0.8))],
            cabinet: &[("highpass", 80.0, None, None), ("peaking", 120.0, Some(2.0), Some(1.0)), ("lowpass", 6000.0, Some(0.0), Some(0.7))],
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
                ("peaking", 2600.0, Some(4.0), Some(1.0)),
                ("lowpass", 5500.0, Some(0.0), Some(0.8)),
            ],
        },
    ),
];

// How human each feel plays: "tight" (almost on the grid), "natural" (a good session player), "loose" (laid back, live),
// or "exact" (the grid itself, like the MIDI file you wrote).
const FEELS: &[(&str, Feel, f64)] = &[("exact", Feel::Exact, 0.0), ("tight", Feel::Tight, 0.4), ("natural", Feel::Natural, 1.0), ("loose", Feel::Loose, 2.0)];

fn feel_amount(feel: Feel) -> f64 {
    FEELS.iter().find(|(_, f, _)| *f == feel).map(|(_, _, amount)| *amount).unwrap_or(1.0)
}

// Chord shapes: semitones above the root. In the order `instruments` lists them (as JavaScript listed its keys).
const CHORD_SHAPES: &[(&str, &[f64])] = &[
    ("5", &[0.0, 7.0, 12.0]), // "5" = power chord (root, fifth, octave)
    ("6", &[0.0, 4.0, 7.0, 9.0]),
    ("7", &[0.0, 4.0, 7.0, 10.0]),
    ("9", &[0.0, 4.0, 7.0, 10.0, 14.0]),
    ("", &[0.0, 4.0, 7.0]),
    ("m", &[0.0, 3.0, 7.0]),
    ("maj7", &[0.0, 4.0, 7.0, 11.0]),
    ("m7", &[0.0, 3.0, 7.0, 10.0]),
    ("dim", &[0.0, 3.0, 6.0]),
    ("aug", &[0.0, 4.0, 8.0]),
    ("sus2", &[0.0, 2.0, 7.0]),
    ("sus4", &[0.0, 5.0, 7.0]),
    ("add9", &[0.0, 4.0, 7.0, 14.0]),
    ("m6", &[0.0, 3.0, 7.0, 9.0]),
    ("m9", &[0.0, 3.0, 7.0, 10.0, 14.0]),
    ("maj9", &[0.0, 4.0, 7.0, 11.0, 14.0]),
];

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
    let step = match found[1].to_ascii_uppercase().as_str() {
        "C" => 0.0,
        "D" => 2.0,
        "E" => 4.0,
        "F" => 5.0,
        "G" => 7.0,
        "A" => 9.0,
        _ => 11.0, // B
    };
    let shift = match &found[2] {
        "#" => 1.0,
        "b" => -1.0,
        _ => 0.0,
    };
    let octave: f64 = found[3].parse()?;
    Ok((octave + 1.0) * 12.0 + step + shift)
}

// "Am7" in octave 4 → its notes. "C/E" puts E in the bass.
fn chord_notes(name: &str, octave: f64) -> Result<Vec<f64>> {
    static CHORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([A-G])([#b]?)(.*)$").expect("chord pattern"));
    let mut pieces = name.split('/');
    let chord = pieces.next().unwrap_or("");
    let bass = pieces.next().filter(|b| !b.is_empty());
    let found = CHORD.captures(chord);
    let shape = found.as_ref().and_then(|f| CHORD_SHAPES.iter().find(|(n, _)| *n == &f[3])).map(|(_, steps)| *steps);
    let (Some(found), Some(shape)) = (found, shape) else {
        bail!("\"{name}\" is not a chord I know. Examples: C, Am, G7, Fmaj7, Dm7, Esus4, Cadd9, Bdim, C/E.");
    };
    let root = note_number(&format!("{}{}{}", &found[1], &found[2], js(octave)))?;
    let mut notes: Vec<f64> = shape.iter().map(|step| root + step).collect();
    if let Some(bass) = bass {
        notes.insert(0, note_number(&format!("{bass}{}", js(octave - 1.0)))?);
    }
    Ok(notes)
}

fn is_pluck(part: &Part) -> bool {
    matches!(&part.instrument, Some(NameOrNumber::Name(name)) if name.trim().to_lowercase() == "pluck")
}

// A General MIDI program number for an instrument name (default: piano).
fn instrument_number(instrument: Option<&NameOrNumber>) -> Result<f64> {
    let name = match instrument {
        None => return Ok(0.0),
        Some(NameOrNumber::Number(n)) => return Ok(*n),
        Some(NameOrNumber::Name(name)) => name,
    };
    let lower = name.trim().to_lowercase();
    if lower == "pluck" {
        return Ok(30.0); // in a .mid file, the plucked string becomes "distortion guitar"
    }
    if let Some((_, program)) = INSTRUMENT_ALIASES.iter().find(|(alias, _)| *alias == lower) {
        return Ok(f64::from(*program));
    }
    if let Some(index) = INSTRUMENTS.iter().position(|n| *n == lower) {
        return Ok(index as f64);
    }
    if let Some(index) = INSTRUMENTS.iter().position(|n| n.contains(&lower)) {
        return Ok(index as f64);
    }
    bail!("Unknown instrument \"{name}\". See: {CLI} music instruments")
}

fn drum_sound(name: &str) -> Option<f64> {
    DRUM_SOUNDS.iter().find(|(n, _)| *n == name).map(|(_, note)| f64::from(*note))
}

// A drum sound's note number, for the names this file uses.
fn drum(name: &str) -> f64 {
    drum_sound(name).unwrap_or(0.0)
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Event {
    beat: f64,
    length: f64,
    pitch: f64,
    velocity: f64,
}

// Turn one part into timed notes (on the grid; humanize() adds the feel).
fn part_events(part: &Part, beats_per_bar: f64, tempo: f64) -> Result<Vec<Event>> {
    let mut events = Vec::new();
    let start = part.start.unwrap_or(0.0);
    let repeat = part.repeat.unwrap_or(1.0);
    for note in part.notes.iter().flatten() {
        events.push(Event { beat: start + note.beat(), length: note.length(), pitch: pitch_number(note.pitch())?, velocity: note.velocity().unwrap_or(90.0) });
    }
    if let Some(melody) = part.melody.as_deref().filter(|m| !m.is_empty()) {
        let tokens: Vec<&str> = melody.split_whitespace().collect();
        let mut beat = start;
        let mut r = 0.0;
        while r < repeat {
            for token in &tokens {
                let mut pieces = token.split(':');
                let name = pieces.next().unwrap_or("");
                let length = match pieces.next().filter(|l| !l.is_empty()) {
                    Some(len) => js_number(len),
                    None => 1.0,
                };
                if name != "-" {
                    events.push(Event { beat, length: length * 0.95, pitch: note_number(name)?, velocity: 95.0 });
                }
                beat += length;
            }
            r += 1.0;
        }
    }
    if let Some(chords) = part.chords.as_deref().filter(|c| !c.is_empty()) {
        let rhythm = part.rhythm.as_deref().unwrap_or("pad");
        if !RHYTHMS.contains(&rhythm) {
            bail!("Unknown rhythm \"{rhythm}\". Rhythms: {}", RHYTHMS.join(", "));
        }
        let octave = part.octave.unwrap_or(if rhythm == "bass" { 2.0 } else { 4.0 });
        let span = part.beats_per_chord.unwrap_or(beats_per_bar);
        let chords: Vec<&str> = chords.split(|c: char| c.is_whitespace() || c == '|').filter(|c| !c.is_empty()).collect();
        let mut beat = start;
        let mut r = 0.0;
        while r < repeat {
            for chord in &chords {
                let notes = chord_notes(chord, octave)?;
                let mut add = |at: f64, length: f64, pitch: f64, velocity: f64| events.push(Event { beat: beat + at, length, pitch, velocity });
                match rhythm {
                    "pad" => notes.iter().for_each(|&p| add(0.0, span, p, 75.0)),
                    "block" => {
                        let mut b = 0.0;
                        while b < span {
                            notes.iter().for_each(|&p| add(b, 0.9, p, if b == 0.0 { 90.0 } else { 72.0 }));
                            b += 1.0;
                        }
                    }
                    "pulse" => {
                        let mut b = 0.0;
                        while b < span {
                            notes.iter().for_each(|&p| add(b, 0.4, p, if b % 1.0 == 0.0 { 85.0 } else { 65.0 }));
                            b += 0.5;
                        }
                    }
                    "arp" => {
                        let mut up = notes.clone();
                        up.push(notes[0] + 12.0);
                        let (mut b, mut k) = (0.0, 0);
                        while b < span {
                            add(b, 0.5, up[k % up.len()], 80.0);
                            b += 0.5;
                            k += 1;
                        }
                    }
                    "strum" => {
                        // A guitar-like pattern: down, down-up, up-down. A down strum sweeps low to high (12 ms a string);
                        // an up strum sweeps high to low, faster and softer, catching only the top strings.
                        let string = |ms: f64| (ms / 1000.0) * (tempo / 60.0); // milliseconds in beats
                        for at in [0.0, 1.5, 2.5, 3.0].into_iter().filter(|t| *t < span) {
                            let down = at % 1.0 == 0.0;
                            let strings: Vec<f64> = if down { notes.clone() } else { notes.iter().rev().take(3).copied().collect() };
                            for (k, p) in strings.into_iter().enumerate() {
                                let velocity = if at == 0.0 { 92.0 } else if down { 80.0 } else { 66.0 };
                                add(at + k as f64 * string(if down { 12.0 } else { 8.0 }), 0.9, p, velocity);
                            }
                        }
                    }
                    "bass" => {
                        let root = notes[0];
                        for (at, pitch) in [(0.0, root), (1.5, root), (2.0, root + 7.0), (3.0, root)] {
                            if at < span {
                                add(at, 0.45, pitch, if at == 0.0 { 100.0 } else { 85.0 });
                            }
                        }
                    }
                    _ => {
                        // "chug": rock and metal rhythm guitar, short (palm-muted) eighth notes, harder on the beat.
                        let mut b = 0.0;
                        while b < span {
                            let on_beat = b % 1.0 == 0.0;
                            notes.iter().for_each(|&p| add(b, if on_beat { 0.45 } else { 0.3 }, p, if on_beat { 112.0 } else { 88.0 }));
                            b += 0.5;
                        }
                    }
                }
                beat += span;
            }
            r += 1.0;
        }
    }
    Ok(events)
}

// Turn the drum part into timed hits.
fn drum_events(drums: &Drums, beats_per_bar: f64, total_bars: f64) -> Result<Vec<Event>> {
    let pattern: Vec<(String, String)> = match &drums.pattern {
        Some(pattern) => pattern.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        None => {
            let style = drums.style.as_deref().unwrap_or("rock");
            let Some((_, groove)) = DRUM_STYLES.iter().find(|(name, _)| *name == style) else {
                let styles: Vec<&str> = DRUM_STYLES.iter().map(|(name, _)| *name).collect();
                bail!("Unknown drum style \"{style}\". Styles: {}", styles.join(", "));
            };
            groove.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
        }
    };
    let mut events = Vec::new();
    let start = drums.start.unwrap_or(0.0);
    let bars = drums.bars.unwrap_or_else(|| 1f64.max(total_bars - (start / beats_per_bar).floor()));
    let velocity = |c: char| match c {
        'x' => Some(100.0),
        'X' => Some(122.0),
        'o' => Some(62.0),
        _ => None,
    };
    for (name, steps) in &pattern {
        let Some(note) = drum_sound(name) else {
            let names: Vec<&str> = DRUM_SOUNDS.iter().map(|(n, _)| *n).collect();
            bail!("Unknown drum \"{name}\". Drums: {}", names.join(", "));
        };
        // Each character is a 16th note; a pattern shorter or longer than a bar simply repeats.
        let steps: Vec<char> = steps.chars().collect();
        if steps.is_empty() {
            continue;
        }
        let total = bars * beats_per_bar * 4.0;
        let mut step = 0usize;
        while (step as f64) < total {
            if let Some(v) = velocity(steps[step % steps.len()]) {
                events.push(Event { beat: start + step as f64 / 4.0, length: 0.25, pitch: note, velocity: v });
            }
            step += 1;
        }
    }
    if drums.crash != Some(false) {
        events.push(Event { beat: start, length: 1.0, pitch: drum("crash"), velocity: 105.0 });
    }
    Ok(events)
}

// ---------- Sections: the song's form ----------

// A section placed in the song: where it starts (in beats), how long it is, and how it is led into.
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
}

// Where each section starts (in beats) and how it is led into. None when the score has no sections.
fn arrangement(score: &Score) -> Result<Option<Vec<Span>>> {
    let Some(sections) = &score.sections else { return Ok(None) };
    let beats_per_bar = score.beats_per_bar.unwrap_or(4.0);
    if sections.is_empty() {
        bail!("\"sections\" is a list, e.g. [{{\"name\": \"verse\", \"bars\": 8}}, {{\"name\": \"chorus\", \"bars\": 8}}].");
    }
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
        spans.push(Span { name: section.name.clone(), bars: section.bars, drums: section.drums.clone(), start, beats, into, energy, has_drums });
        start += beats;
    }
    Ok(Some(spans))
}

// How hard a section plays: energy 3 as written, 1 softer (×0.8), 5 harder (×1.2).
fn energy_scale(events: Vec<Event>, energy: f64) -> Vec<Event> {
    events.into_iter().map(|e| Event { velocity: 127f64.min(e.velocity * (0.7 + 0.1 * energy)), ..e }).collect()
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

// A part's notes laid out over the song: on its own, or looped through each section it plays in.
fn arranged_part(score: &Score, part: &Part, tempo: f64) -> Result<Vec<Event>> {
    let beats_per_bar = score.beats_per_bar.unwrap_or(4.0);
    let spans = arrangement(score)?;
    let looped = part_events(part, beats_per_bar, tempo)?;
    let Some(spans) = spans else { return Ok(looped) };
    let names: Vec<&str> = spans.iter().map(|s| s.name.as_str()).collect();
    for name in part.sections.iter().flatten() {
        if !names.contains(&name.as_str()) {
            bail!("A part plays in section \"{name}\", but the sections are: {}", names.join(", "));
        }
    }
    // The part repeats every whole number of bars it takes.
    let longest = looped.iter().map(|e| e.beat + e.length).fold(0f64, f64::max);
    let loop_beats = 1f64.max((longest / beats_per_bar - 1e-6).ceil()) * beats_per_bar;
    let mut events = Vec::new();
    for span in &spans {
        if part.sections.as_ref().is_some_and(|s| !s.contains(&span.name)) {
            continue;
        }
        let end = span.start + span.beats;
        let mut here = Vec::new();
        let mut offset = 0.0;
        while offset < span.beats {
            for e in &looped {
                let beat = span.start + offset + e.beat;
                if beat < end - 1e-6 {
                    here.push(Event { beat, length: e.length.min(end - beat), ..*e });
                }
            }
            offset += loop_beats;
        }
        events.extend(energy_scale(here, span.energy));
    }
    Ok(stop_gaps(events, &spans))
}

// The drums over the song: each section's groove, a crash at each new section, and the fills and builds between them.
fn arranged_drums(score: &Score, bars: f64) -> Result<Vec<Event>> {
    let beats_per_bar = score.beats_per_bar.unwrap_or(4.0);
    let Some(spans) = arrangement(score)? else {
        return match &score.drums {
            Some(drums) => drum_events(drums, beats_per_bar, bars),
            None => Ok(Vec::new()),
        };
    };
    let mut events: Vec<Event> = Vec::new();
    let hit = |events: &mut Vec<Event>, beat: f64, name: &str, velocity: f64| events.push(Event { beat, length: 0.25, pitch: drum(name), velocity });
    // Clear a stretch of the groove for a fill, keeping the kick on the beat.
    let clear = |events: &mut Vec<Event>, from: f64, to: f64| {
        events.retain(|e| e.beat < from - 1e-6 || e.beat >= to - 1e-6 || (e.pitch == drum("kick") && e.beat % 1.0 == 0.0));
    };
    for span in &spans {
        if !span.has_drums {
            continue;
        }
        // The section's groove: a style name, a pattern, or (none) the score's own drums.
        let mut drums = score.drums.clone().unwrap_or_default();
        match &span.drums {
            Some(SectionDrums::Style(style)) => {
                drums.style = Some(style.clone());
                drums.pattern = None;
            }
            Some(SectionDrums::Pattern(pattern)) => drums.pattern = Some(pattern.clone()),
            Some(SectionDrums::Off(true)) => drums.pattern = Some(IndexMap::new()), // `true` is no pattern at all
            _ => {}
        }
        drums.start = Some(span.start);
        drums.bars = Some(span.bars);
        drums.crash = Some(false);
        let here = drum_events(&drums, beats_per_bar, span.bars)?;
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
                clear(&mut events, end - 2.0, end);
                for (i, name) in ["hightom", "hightom", "midtom", "midtom", "lowtom", "lowtom", "snare", "snare"].iter().enumerate() {
                    hit(&mut events, end - 2.0 + i as f64 / 4.0, name, 88.0 + i as f64 * 4.0);
                }
            } else {
                // Otherwise: four snare 16ths, getting louder.
                clear(&mut events, end - 1.0, end);
                for (i, velocity) in [72.0, 84.0, 96.0, 110.0].iter().enumerate() {
                    hit(&mut events, end - 1.0 + i as f64 / 4.0, "snare", *velocity);
                }
            }
        }
        if span.into == "build" {
            // A snare roll over the last bar: 8ths, then 16ths, louder and louder.
            let from = end - beats_per_bar;
            clear(&mut events, from, end);
            let mut at = from;
            while at < end - 1e-6 {
                hit(&mut events, at, "snare", 50.0 + (70.0 * (at - from)) / beats_per_bar);
                at += if at < end - beats_per_bar / 2.0 { 0.5 } else { 0.25 };
            }
        }
    }
    Ok(stop_gaps(events, &spans))
}

// Turn a sound up or down section by section to match its energy (3 = as is), gliding over 50 ms at each change.
fn section_volume(channels: &mut [Vec<f32>], score: &Score) -> Result<()> {
    let Some(spans) = arrangement(score)? else { return Ok(()) };
    let samples_per_beat = (60.0 * f64::from(RATE)) / score.tempo.unwrap_or(120.0);
    let glide = 0.05 * f64::from(RATE);
    let level = |span: &Span| 0.7 + 0.1 * span.energy;
    for (k, span) in spans.iter().enumerate() {
        let from = js_round(span.start * samples_per_beat) as usize;
        let before = if k > 0 { level(&spans[k - 1]) } else { level(span) };
        for channel in channels.iter_mut() {
            let to = if k + 1 < spans.len() { js_round(spans[k + 1].start * samples_per_beat) as usize } else { channel.len() };
            for i in from..to.min(channel.len()) {
                channel[i] *= (before + (level(span) - before) * (1f64.min((i - from) as f64 / glide))) as f32;
            }
        }
    }
    Ok(())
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

// Random numbers for sounds that should differ every time (Math.random): plucks and risers.
struct Noise(u64);

impl Noise {
    fn new() -> Noise {
        Noise(random_u64() | 1)
    }
    // A number from 0 up to (not including) 1.
    fn next(&mut self) -> f64 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f64 / (1u64 << 53) as f64
    }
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
    let mut noise = Noise::new();
    for span in &spans {
        let end = js_round(span.start * seconds_per_beat * rate) as usize;
        let length = end.min(js_round(2.0 * score.beats_per_bar.unwrap_or(4.0) * seconds_per_beat * rate) as usize);
        for channel in out.iter_mut() {
            let (mut low, mut band) = (0.0, 0.0); // a simple resonant filter (state variable), swept from 300 Hz up to 9 kHz
            for i in 0..length {
                let t = i as f64 / length as f64;
                let f = 2.0 * (std::f64::consts::PI * 300.0 * 30f64.powf(t) / rate).sin();
                let high = noise.next() * 2.0 - 1.0 - low - 0.6 * band;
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

// ---------- Feel: playing like a person ----------

// A repeatable random number generator (mulberry32): the same seed gives the same "performance" every time.
struct Random(u32);

impl Random {
    fn new(seed: f64) -> Random {
        // JavaScript's `seed >>> 0 || 1`.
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

fn is_drum_pitch(pitch: f64) -> bool {
    DRUM_SOUNDS.iter().any(|(_, note)| f64::from(*note) == pitch)
}

fn is_hat(pitch: f64) -> bool {
    ["hat", "pedalhat", "openhat", "ride", "shaker", "tambourine"].iter().any(|name| drum(name) == pitch)
}

fn is_backbeat(pitch: f64) -> bool {
    ["snare", "clap", "rim"].iter().any(|name| drum(name) == pitch)
}

struct Playing {
    tempo: f64,
    feel: Feel,
    swing: f64,
    swing_note: u32,
    seed: f64,
    drums: bool,
}

// Play notes like a person: swing, small timing drifts, uneven velocities, hi-hats that lean on the beat,
// a snare that sits a hair late, and the kick that stays locked (the beat everything else follows).
// The numbers are what good session players do: timing spread of a few milliseconds, velocity ±5 or so.
fn humanize(events: Vec<Event>, o: &Playing) -> Result<Vec<Event>> {
    let amount = feel_amount(o.feel);
    let swing = o.swing;
    if !(0.5..=0.75).contains(&swing) {
        bail!("swing is from 0.5 (straight) to 0.75 (hard shuffle); 0.58 is a light swing.");
    }
    let mut random = Random::new(o.seed);
    let beats = |ms: f64| (ms / 1000.0) * (o.tempo / 60.0);
    let step = if o.swing_note == 16 { 0.5 } else { 1.0 }; // the swing pair: two 16ths (half a beat) or two 8ths (a beat)
    let mut together: HashMap<i64, f64> = HashMap::new(); // the notes of one chord or strum drift together
    let mut played = Vec::with_capacity(events.len());
    for e in events {
        let mut beat = e.beat;
        // Swing: the second note of each pair comes later (a strum that starts there moves with it).
        let late = (((beat - step / 2.0) % step) + step) % step;
        if swing > 0.5 && (late < 0.15 * step || late > step - 0.01) {
            beat += (swing - 0.5) * step;
        }
        let mut velocity = e.velocity;
        if amount > 0.0 {
            let is_drum = o.drums && is_drum_pitch(e.pitch);
            let kick = is_drum && e.pitch == drum("kick");
            // Timing: drums are tighter than other parts, the kick tightest of all. Each drum is its own limb;
            // the notes of a chord move as one hand, with only a hair between them.
            if is_drum {
                beat += beats(random.bell(if kick { 1.5 } else { 3.0 } * amount));
            } else {
                let slot = ((e.beat + 0.05) * 4.0).floor() as i64;
                let hand = *together.entry(slot).or_insert_with(|| random.bell(6.0 * amount));
                beat += beats(hand + random.bell(1.5 * amount));
            }
            if is_drum && is_backbeat(e.pitch) {
                beat += beats(4.0 * amount.min(1.5)); // the snare sits back a little
            }
            // Velocity: a little uneven; hi-hats louder on the beat than between beats.
            velocity += random.bell(4.0 * amount);
            if is_drum && is_hat(e.pitch) && e.velocity == 100.0 {
                let position = ((e.beat % 1.0) + 1.0) % 1.0;
                velocity *= if position < 0.01 {
                    1.0
                } else if (position - 0.5).abs() < 0.01 {
                    0.82
                } else {
                    0.68
                };
            }
        }
        played.push(Event { beat: beat.max(0.0), velocity: velocity.clamp(1.0, 127.0), ..e });
    }
    Ok(played)
}

// A soft "ghost" snare now and then, a 16th before a backbeat: what makes a groove sound played, not programmed.
fn ghost_notes(events: Vec<Event>, seed: f64) -> Vec<Event> {
    let mut random = Random::new(seed + 7.0);
    let snare = drum("snare");
    // First pick the backbeats (one random number each), then make their ghosts (one more each), like the TypeScript.
    let picked: Vec<Event> = events.iter().filter(|e| e.pitch == snare && e.velocity >= 100.0).filter(|_| random.next() < 0.35).copied().collect();
    let ghosts: Vec<Event> = picked
        .iter()
        .map(|e| Event { beat: e.beat - 0.25, length: 0.25, pitch: snare, velocity: 30.0 + random.next() * 14.0 })
        .filter(|g| g.beat >= 0.0 && !events.iter().any(|e| e.pitch == snare && (e.beat - g.beat).abs() < 0.01))
        .collect();
    let mut all = events;
    all.extend(ghosts);
    all
}

// The notes of a part as played (with the score's feel).
fn played_part(score: &Score, part: &Part, n: usize) -> Result<Vec<Event>> {
    let tempo = score.tempo.unwrap_or(120.0);
    let playing = Playing {
        tempo,
        feel: part.feel.or(score.feel).unwrap_or(Feel::Natural),
        swing: score.swing.unwrap_or(0.5),
        swing_note: score.swing_note.unwrap_or(8),
        seed: score.seed.unwrap_or(1.0) * 101.0 + n as f64,
        drums: false,
    };
    humanize(arranged_part(score, part, tempo)?, &playing)
}

// The drum hits as played.
fn played_drums(score: &Score, bars: f64) -> Result<Vec<Event>> {
    let feel = score.feel.unwrap_or(Feel::Natural);
    let hits = arranged_drums(score, bars)?;
    if hits.is_empty() {
        return Ok(hits);
    }
    let seed = score.seed.unwrap_or(1.0) * 101.0 + 99.0;
    let hits = if feel == Feel::Exact || feel == Feel::Tight { hits } else { ghost_notes(hits, seed) };
    let playing = Playing { tempo: score.tempo.unwrap_or(120.0), feel, swing: score.swing.unwrap_or(0.5), swing_note: score.swing_note.unwrap_or(8), seed, drums: true };
    humanize(hits, &playing)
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

// One MIDI track: setup messages, then note on/off messages in time order.
fn track_chunk(setup: Vec<Vec<u8>>, events: &[Event], channel: u8) -> Vec<u8> {
    let mut messages: Vec<(i64, Vec<u8>, u8)> = setup.into_iter().map(|bytes| (0, bytes, 0)).collect();
    for e in events {
        let on = js_round(e.beat * TICKS) as i64;
        let off = (on + 1).max(js_round((e.beat + e.length) * TICKS) as i64);
        let velocity = js_round(e.velocity).clamp(1.0, 127.0) as u8;
        messages.push((on, vec![0x90 | channel, byte(e.pitch), velocity], 2));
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

/// Options for `score_to_midi`. A stem renders one track alone: first_part is that track's number (so it keeps its
/// own feel), and drums: false leaves the drums out (default true).
#[derive(Debug, Clone, Default)]
pub struct MidiOptions {
    pub first_part: Option<usize>,
    pub drums: Option<bool>,
}

/// Build a complete MIDI file from a score.
pub fn score_to_midi(score: &Score, options: &MidiOptions) -> Result<Midi> {
    let tempo = score.tempo.unwrap_or(120.0);
    let beats_per_bar = score.beats_per_bar.unwrap_or(4.0);
    let tracks: &[Part] = score.tracks.as_deref().unwrap_or(&[]);
    // The length comes from the notes on the grid (or the sections), so the small human drifts never add a bar.
    let section_bars: f64 = score.sections.iter().flatten().map(|s| s.bars).sum();
    let part_beats = if section_bars != 0.0 {
        section_bars * beats_per_bar
    } else {
        let mut longest = 0f64;
        for part in tracks {
            for e in part_events(part, beats_per_bar, tempo)? {
                longest = longest.max(e.beat + e.length);
            }
        }
        longest
    };
    let bars = score.bars.unwrap_or_else(|| 1f64.max((part_beats / beats_per_bar).ceil()));
    let first = options.first_part.unwrap_or(0);
    let parts: Vec<Vec<Event>> = tracks.iter().enumerate().map(|(n, part)| played_part(score, part, first + n)).collect::<Result<_>>()?;
    let drums = if options.drums == Some(false) { Vec::new() } else { played_drums(score, bars)? };
    let beats = (bars * beats_per_bar).max(part_beats);
    if parts.iter().all(Vec::is_empty) && drums.is_empty() {
        bail!("The score has no notes. Add \"tracks\" (notes, melody or chords) or \"drums\".");
    }

    // Track 0: tempo and time signature.
    let microseconds = js_round(60_000_000.0 / tempo) as u32;
    let tempo_track = track_chunk(
        vec![
            vec![0xff, 0x51, 0x03, (microseconds >> 16) as u8, (microseconds >> 8) as u8, microseconds as u8],
            vec![0xff, 0x58, 0x04, byte(beats_per_bar), 2, 24, 8],
        ],
        &[],
        0,
    );
    let mut chunks = vec![tempo_track];
    for (n, part) in tracks.iter().enumerate() {
        let channel = if n >= 9 { n + 1 } else { n }; // channel 10 (index 9) is for drums
        if channel > 15 {
            bail!("A score can have at most 15 tracks plus drums.");
        }
        let channel = channel as u8;
        let setup = vec![
            vec![0xc0 | channel, byte(instrument_number(part.instrument.as_ref())?)],
            vec![0xb0 | channel, 7, byte(js_round(part.volume.unwrap_or(0.8) * 127.0))],
            vec![0xb0 | channel, 10, byte(js_round(64.0 + part.pan.unwrap_or(0.0) * 63.0))],
        ];
        chunks.push(track_chunk(setup, &parts[n], channel));
    }
    if !drums.is_empty() {
        let volume = score.drums.as_ref().and_then(|d| d.volume).unwrap_or(0.9);
        chunks.push(track_chunk(vec![vec![0xb9, 7, byte(js_round(volume * 127.0))]], &drums, 9));
    }

    let mut header = Vec::new();
    header.extend(1u16.to_be_bytes()); // format 1: several tracks played together
    header.extend((chunks.len() as u16).to_be_bytes());
    header.extend((TICKS as u16).to_be_bytes());
    let mut midi = chunk(b"MThd", &header);
    for track in chunks {
        midi.extend(track);
    }
    Ok(Midi { midi, beats })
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

// ---------- Plucked strings and part effects ----------

// A plucked string (Karplus-Strong): a burst of noise goes round a short loop as long as one wave of the note,
// softened a little each time round, which is how a real string rings and dies away.
// Notes shorter than half a beat are palm-muted: they die quickly and sound darker (the "chug" of metal guitars).
fn pluck(events: &[Event], tempo: f64, seconds: f64) -> Vec<f32> {
    let rate = f64::from(RATE);
    let mut out = vec![0f32; (seconds * rate).ceil() as usize];
    let seconds_per_beat = 60.0 / tempo;
    let mut noise = Noise::new();
    for e in events {
        let start = js_round(e.beat * seconds_per_beat * rate) as usize;
        let period = 2f64.max(js_round(rate / (440.0 * 2f64.powf((e.pitch - 69.0) / 12.0)))) as usize;
        let muted = e.length < 0.5;
        let held = js_round(e.length * seconds_per_beat * rate) as usize; // until the note is let go
        let release = js_round(if muted { 0.03 } else { 0.15 } * rate) as usize; // then it stops quickly
        let keep = if muted { 0.986 } else { 0.998 }; // how much of the sound is kept each time round
        let mut ring = vec![0f32; period];
        let mut soft = 0.0;
        for value in ring.iter_mut() {
            // The pick: softer for a mute.
            soft = if muted { 0.75 } else { 0.35 } * soft + (noise.next() * 2.0 - 1.0) * if muted { 0.25 } else { 0.65 };
            *value = (soft * (e.velocity / 127.0)) as f32;
        }
        let mut at = 0;
        let mut i = 0;
        while i < held + release && start + i < out.len() {
            let value = ring[at];
            let next = (at + 1) % period;
            ring[at] = (keep * 0.5 * (f64::from(value) + f64::from(ring[next]))) as f32;
            at = next;
            out[start + i] += if i < held { value } else { value * (1.0 - (i - held) as f32 / release as f32) };
            i += 1;
        }
    }
    out
}

// A mono sound placed left or right (equal loudness wherever it is).
fn placed(mono: &[f32], pan: f64) -> sound::Channels {
    let angle = ((pan.clamp(-1.0, 1.0) + 1.0) * std::f64::consts::PI) / 4.0;
    let (left, right) = (angle.cos() as f32, angle.sin() as f32);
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
fn part_effects(channels: &[Vec<f32>], fx: &PartFxSetting, seconds: f64) -> Result<sound::Channels> {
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
            room.set_buffer(sound::room_echo(ctx, reverb)?);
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

// One part (or the drums) on its own, with its effects.
struct Stem {
    name: String,
    channels: sound::Channels,
}

// What a stem's file name leaves out of an instrument name.
static NOT_A_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)[^a-z0-9]+").expect("name pattern"));

// Each part (and the drums) on its own, with its effects: these add up to the song, and are the --stems files.
fn render_stems(score: &Score, seconds: f64) -> Result<Vec<Stem>> {
    let tempo = score.tempo.unwrap_or(120.0);
    let beats_per_bar = score.beats_per_bar.unwrap_or(4.0);
    let bars = (score_to_midi(score, &MidiOptions::default())?.beats / beats_per_bar).ceil();
    let mut stems = Vec::new();
    for (n, part) in score.tracks.iter().flatten().enumerate() {
        let mut channels = if is_pluck(part) {
            let events = played_part(score, part, n)?;
            let volume = part.volume.unwrap_or(0.8) as f32;
            let take = || pluck(&events, tempo, seconds).into_iter().map(|v| v * volume).collect::<Vec<f32>>();
            // Doubled: two separate takes (each pluck is a little different), one hard left and one hard right.
            if part.double == Some(true) { vec![take(), take()] } else { placed(&take(), part.pan.unwrap_or(0.0)) }
        } else {
            let alone = Score { bars: Some(bars), tracks: Some(vec![part.clone()]), ..score.clone() };
            let mut channels = synthesize(&score_to_midi(&alone, &MidiOptions { first_part: Some(n), drums: Some(false) })?.midi, seconds, score.sounds.as_deref())?;
            if part.double == Some(true) {
                // The same part, a moment later on the other side.
                let late = js_round(0.018 * f64::from(RATE)) as usize;
                let mono: Vec<f32> = channels[0].iter().zip(&channels[1]).map(|(l, r)| (l + r) / 2.0).collect();
                let delayed = (0..mono.len()).map(|i| if i >= late { mono[i - late] } else { 0.0 }).collect();
                channels = vec![mono, delayed];
            }
            channels
        };
        if let Some(fx) = &part.fx {
            channels = part_effects(&channels, fx, seconds)?;
            // Distortion evens out how hard notes are played, so a driven part also gets each section's energy as volume.
            let fx = part_fx(fx);
            if fx.amp.is_some() || fx.drive.is_some_and(|d| d != 0.0) {
                section_volume(&mut channels, score)?;
            }
        }
        let name = match &part.instrument {
            Some(NameOrNumber::Name(name)) => NOT_A_NAME.replace_all(name, "-").into_owned(),
            Some(NameOrNumber::Number(n)) => format!("instrument-{}", js(*n)),
            None => "instrument-0".to_string(),
        };
        stems.push(Stem { name: format!("{}-{name}", n + 1), channels });
    }
    if !played_drums(score, bars)?.is_empty() {
        let drums = Score { bars: Some(bars), tracks: Some(Vec::new()), ..score.clone() };
        stems.push(Stem { name: "drums".to_string(), channels: synthesize(&score_to_midi(&drums, &MidiOptions::default())?.midi, seconds, score.sounds.as_deref())? });
    }
    Ok(stems)
}

// ---------- Starter scores: one per genre, to change rather than start from nothing ----------

// Each is a finished arrangement (form, groove, feel, master). Change the chords, melody, tempo and sections to make it yours.
// Kept as JSON (description, score), so `starter` writes exactly these keys in this order.
static STARTER_SCORES: LazyLock<IndexMap<&'static str, (&'static str, Value)>> = LazyLock::new(|| {
    IndexMap::from([
        (
            "pop",
            (
                "Bright pop: piano, bass, strings lift into the chorus, a hook melody (104 BPM, 72 s)",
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
                }),
            ),
        ),
        (
            "lofi",
            (
                "Lo-fi hip-hop: dusty electric piano, swung 16ths, warm pumping master (78 BPM, 80 s)",
                json!({
                    "tempo": 78, "swing": 0.6, "swingNote": 16, "feel": "loose", "master": "lofi",
                    "sections": [
                        { "name": "intro", "bars": 4, "drums": false, "energy": 2 },
                        { "name": "beat", "bars": 8, "energy": 3 },
                        { "name": "break", "bars": 4, "drums": false, "energy": 2 },
                        { "name": "beat2", "bars": 8, "energy": 3, "into": "stop" },
                        { "name": "outro", "bars": 2, "drums": false, "energy": 1 }
                    ],
                    "tracks": [
                        { "instrument": "rhodes", "chords": "Dm9 G9 Cmaj9 Am7", "rhythm": "block", "volume": 0.6, "pan": -0.4, "fx": { "eq": { "high": -4 }, "reverb": "room", "mix": 0.25 } },
                        { "instrument": "finger bass", "chords": "Dm9 G9 Cmaj9 Am7", "rhythm": "bass", "sections": ["beat", "beat2"] },
                        { "instrument": "vibraphone", "melody": "A4:2 C5 D5 E5:2 C5:2 - - D5:2 B4:2 G4:2", "volume": 0.5, "pan": 0.5, "sections": ["beat", "break", "beat2"] }
                    ],
                    "drums": { "style": "hiphop", "volume": 0.8 }
                }),
            ),
        ),
        (
            "rock",
            (
                "Rock: doubled crunch guitars, pick bass, a lead line in the chorus (132 BPM, 62 s)",
                json!({
                    "tempo": 132, "master": "rock",
                    "sections": [
                        { "name": "intro", "bars": 4, "drums": false, "energy": 2 },
                        { "name": "verse", "bars": 8, "drums": "halftime", "energy": 3 },
                        { "name": "chorus", "bars": 8, "energy": 5 },
                        { "name": "bridge", "bars": 4, "drums": "halftime", "energy": 3 },
                        { "name": "chorus2", "bars": 8, "energy": 5, "into": "stop" }
                    ],
                    "tracks": [
                        { "instrument": "pluck", "chords": "E5 C5 G5 D5", "rhythm": "chug", "octave": 2, "double": true, "volume": 0.45, "fx": { "amp": "crunch", "eq": { "mid": -3, "high": -6 } } },
                        { "instrument": "pick bass", "chords": "E5 C5 G5 D5", "rhythm": "bass", "sections": ["verse", "chorus", "bridge", "chorus2"] },
                        { "instrument": "pluck", "melody": "B4:2 A4:2 G4:2 F#4:2 E4:2 D4:2 E4:4", "volume": 0.55, "fx": { "amp": "crunch", "eq": { "mid": -2, "high": -6 }, "reverb": "room" }, "sections": ["chorus", "chorus2"] }
                    ],
                    "drums": { "style": "rock" }
                }),
            ),
        ),
        (
            "cinematic",
            (
                "Cinematic build: strings and piano, horns and taiko-like toms, a climax (70 BPM, 82 s)",
                json!({
                    "tempo": 70, "master": "cinematic", "sounds": "musescore",
                    "sections": [
                        { "name": "open", "bars": 4, "drums": false, "energy": 1 },
                        { "name": "rise", "bars": 8, "drums": { "lowtom": "x.......x...x..." }, "energy": 3 },
                        { "name": "climax", "bars": 8, "drums": { "kick": "x.......x.......", "lowtom": "x...x...x.x.x..." }, "energy": 5, "into": "build" },
                        { "name": "end", "bars": 4, "drums": false, "energy": 2 }
                    ],
                    "tracks": [
                        { "instrument": "strings", "chords": "Dm Bb F C", "octave": 3, "volume": 0.7 },
                        { "instrument": "piano", "chords": "Dm Bb F C", "rhythm": "arp", "volume": 0.5, "sections": ["open", "rise", "end"] },
                        { "instrument": "french horn", "melody": "A4:2 F4:2 D5:4 C5:2 A4:2 G4:4", "sections": ["rise", "climax"] },
                        { "instrument": "choir", "chords": "Dm Bb F C", "volume": 0.5, "sections": ["climax"] },
                        { "instrument": "timpani", "melody": "D2 D2 D2:2 A1 A1 A1:2 F2 F2 F2:2 C2 C2 C2:2", "volume": 0.6, "sections": ["climax"] }
                    ]
                }),
            ),
        ),
        (
            "edm",
            (
                "EDM: filtered intro, a build with snare roll and riser, a pumping drop, a breakdown, a second drop (126 BPM, 122 s)",
                json!({
                    "tempo": 126, "master": "edm",
                    "sections": [
                        { "name": "intro", "bars": 8, "drums": { "kick": "x...x...x...x...", "hat": "..x...x...x...x." }, "energy": 2 },
                        { "name": "build", "bars": 8, "drums": "halftime", "energy": 3 },
                        { "name": "drop", "bars": 16, "energy": 5, "into": "build" },
                        { "name": "break", "bars": 8, "drums": false, "energy": 2 },
                        { "name": "drop2", "bars": 16, "energy": 5, "into": "stop" },
                        { "name": "outro", "bars": 8, "drums": { "kick": "x...x...x...x..." }, "energy": 2 }
                    ],
                    "tracks": [
                        { "instrument": "warm pad", "chords": "Am F C G", "volume": 0.5 },
                        { "instrument": "synth bass", "chords": "Am F C G", "rhythm": "pulse", "octave": 2, "sections": ["build", "drop", "drop2", "outro"] },
                        { "instrument": "saw lead", "chords": "Am F C G", "rhythm": "pulse", "octave": 4, "volume": 0.6, "sections": ["drop", "drop2"] },
                        { "instrument": "saw lead", "melody": "E5:1.5 C5:1.5 A4 C5:1.5 D5:1.5 E5 G5:2 E5:2 D5:4", "volume": 0.5, "pan": 0.2, "sections": ["drop", "break", "drop2"] }
                    ],
                    "drums": { "style": "four-on-floor" }
                }),
            ),
        ),
        (
            "hiphop",
            (
                "Hip-hop: swung 16th hats, electric piano chords, deep bass, a bell hook (90 BPM, 75 s)",
                json!({
                    "tempo": 90, "swing": 0.56, "swingNote": 16, "master": "hiphop",
                    "sections": [
                        { "name": "intro", "bars": 4, "drums": false, "energy": 2 },
                        { "name": "verse", "bars": 16, "energy": 3 },
                        { "name": "hook", "bars": 8, "energy": 4 },
                        { "name": "outro", "bars": 4, "drums": { "hat": "x.x.x.x.x.x.x.x." }, "energy": 2 }
                    ],
                    "tracks": [
                        { "instrument": "electric piano", "chords": "Cm7 Abmaj7 Ebmaj7 Bb", "rhythm": "block", "volume": 0.6, "pan": -0.4 },
                        { "instrument": "synth bass", "chords": "Cm7 Abmaj7 Ebmaj7 Bb", "rhythm": "bass", "octave": 1, "sections": ["verse", "hook"] },
                        { "instrument": "bells", "melody": "G5 - Eb5 - C5:2 - - Ab5 - G5 - Eb5:2 - - G5 - F5 - Eb5:2 D5:2 Bb4:4 - - - -", "volume": 0.4, "pan": 0.5, "sections": ["hook"] }
                    ],
                    "drums": { "style": "hiphop" }
                }),
            ),
        ),
        (
            "jazz",
            (
                "Jazz trio plus sax: a ii-V-I with walking bass, swung ride, loose feel (120 BPM, 48 s)",
                json!({
                    "tempo": 120, "swing": 0.66, "feel": "loose", "master": "jazz",
                    "sections": [
                        { "name": "head", "bars": 8, "energy": 2 },
                        { "name": "solo", "bars": 8, "energy": 4 },
                        { "name": "head2", "bars": 8, "energy": 3 }
                    ],
                    "tracks": [
                        { "instrument": "piano", "chords": "Dm7 G7 Cmaj7 Cmaj7 Em7 A7 Dm7 G7", "rhythm": "block", "volume": 0.5, "pan": -0.5 },
                        { "instrument": "acoustic bass", "melody": "D2 F2 A2 C3 B1 D2 F2 A2 C2 E2 G2 B2 C2 E2 G2 E2 E2 G2 B2 D3 A1 C#2 E2 G2 D2 F2 A2 C3 G1 B1 D2 F2", "volume": 0.8 },
                        { "instrument": "tenor sax", "melody": "A4 C5 E5 D5:2 B4 G4 C5:4 - E4 G4 B4 D5:2 C#5:2 F5 E5 D5 C5 B4:4 - - - - -", "sections": ["head", "head2"], "pan": 0.45 },
                        { "instrument": "tenor sax", "melody": "F5 E5 D5 C5 B4 D5 F5 A5 G5:2 E5 C5 B4:2 - G4 B4 D5 G5 F5 E5 C#5 A4:2 D5 F5 A5 G5 F5 D5 B4:2", "sections": ["solo"], "pan": 0.45 }
                    ],
                    "drums": { "pattern": { "ride": "x...x.x.x...x.x.", "pedalhat": "....x.......x...", "kick": "o..............." }, "volume": 0.6 }
                }),
            ),
        ),
        (
            "folk",
            (
                "Folk: strummed acoustic guitar, upright bass, a fiddle tune in the chorus, light shaker groove (96 BPM, 80 s)",
                json!({
                    "tempo": 96, "feel": "loose", "master": "acoustic",
                    "sections": [
                        { "name": "intro", "bars": 4, "drums": false, "energy": 2 },
                        { "name": "verse", "bars": 8, "energy": 3 },
                        { "name": "chorus", "bars": 8, "energy": 4 },
                        { "name": "verse2", "bars": 8, "energy": 3 },
                        { "name": "chorus2", "bars": 8, "energy": 4 }
                    ],
                    "tracks": [
                        { "instrument": "acoustic guitar", "chords": "G D Em C", "rhythm": "strum", "volume": 0.8, "double": true },
                        { "instrument": "acoustic bass", "chords": "G D Em C", "rhythm": "bass", "sections": ["verse", "chorus", "verse2", "chorus2"] },
                        { "instrument": "fiddle", "melody": "B4 D5 G5:2 F#5 E5 D5:2 E5 G5 B4:2 C5 B4 A4 G4", "pan": 0.5, "volume": 0.6, "sections": ["chorus", "chorus2"] }
                    ],
                    "drums": { "pattern": { "kick": "x.......x.......", "rim": "....x.......x...", "shaker": "xoxoxoxoxoxoxoxo" }, "volume": 0.7 }
                }),
            ),
        ),
        (
            "orchestral",
            (
                "Orchestral: strings, pizzicato, woodwinds and horns in an A-B-A form, no drums (96 BPM, 70 s)",
                json!({
                    "tempo": 96, "master": { "preset": "cinematic", "high": 2.5 }, "sounds": "musescore",
                    "sections": [
                        { "name": "A", "bars": 8, "energy": 3 },
                        { "name": "B", "bars": 8, "energy": 4 },
                        { "name": "A2", "bars": 8, "energy": 3 },
                        { "name": "coda", "bars": 4, "energy": 2 }
                    ],
                    "tracks": [
                        { "instrument": "strings", "chords": "C G Am Em F C F G", "rhythm": "block", "octave": 3, "volume": 0.6 },
                        { "instrument": "cello", "chords": "C G Am Em F C F G", "octave": 2, "volume": 0.6, "pan": 0.2 },
                        { "instrument": "contrabass", "chords": "C G Am Em F C F G", "rhythm": "bass", "octave": 1, "volume": 0.6 },
                        { "instrument": "pizzicato strings", "chords": "C G Am Em F C F G", "rhythm": "pulse", "pan": -0.3, "sections": ["A", "A2"], "volume": 0.5 },
                        { "instrument": "flute", "melody": "E5 G5 C6:2 B5 G5 E5:2 A5 G5 F5 E5 D5:4 F5 A5 C6:2 B5 G5 D5:2 E5 F5 G5 E5 C5:4", "sections": ["A", "A2"], "pan": 0.3 },
                        { "instrument": "french horn", "melody": "C4:4 B3:4 A3:4 G3:4 F3:4 E3:4 F3:4 G3:4", "sections": ["B"] },
                        { "instrument": "oboe", "melody": "G5:2 E5:2 D5:4 C5:2 B4:2 C5:4", "sections": ["B", "coda"], "pan": -0.3 }
                    ]
                }),
            ),
        ),
        (
            "ambient",
            (
                "Ambient: slow pads that drift and bloom, sparse bells, no drums (70 BPM, 82 s)",
                json!({
                    "tempo": 70, "feel": "loose", "master": { "preset": "ambient", "high": 3 },
                    "sections": [
                        { "name": "drift", "bars": 8, "energy": 2 },
                        { "name": "bloom", "bars": 8, "energy": 3 },
                        { "name": "drift2", "bars": 8, "energy": 2 }
                    ],
                    "tracks": [
                        { "instrument": "warm pad", "chords": "Cmaj7 Am7 Fmaj7 G", "beatsPerChord": 8, "volume": 0.7, "fx": { "reverb": "hall", "mix": 0.4 } },
                        { "instrument": "halo pad", "chords": "Cmaj7 Am7 Fmaj7 G", "beatsPerChord": 8, "octave": 5, "volume": 0.4, "sections": ["bloom"] },
                        { "instrument": "fretless bass", "melody": "C2:8 A1:8 F1:8 G1:8", "volume": 0.5 },
                        { "instrument": "music box", "melody": "E5:3 G5 B5:4 - - A5:2 C6:4 G5:6 - - E5:2 D5:4 - -", "volume": 0.5, "pan": 0.3, "fx": { "reverb": "hall", "mix": 0.5 } }
                    ]
                }),
            ),
        ),
    ])
});

/// A starting score for a genre.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Starter {
    pub description: String,
    pub score: Score,
}

/// The starter names, in order (the usage line lists them).
pub const STARTER_NAMES: &[&str] = &["pop", "lofi", "rock", "cinematic", "edm", "hiphop", "jazz", "folk", "orchestral", "ambient"];

/// The starter scores by genre (pop, lofi, rock, cinematic, edm, hiphop, jazz, folk, orchestral, ambient).
pub fn starters() -> &'static IndexMap<&'static str, Starter> {
    static STARTERS: LazyLock<IndexMap<&'static str, Starter>> = LazyLock::new(|| {
        STARTER_SCORES
            .iter()
            .map(|(name, (description, score))| {
                let score = serde_json::from_value(score.clone()).expect("a starter score is a score");
                (*name, Starter { description: description.to_string(), score })
            })
            .collect()
    });
    &STARTERS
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

// Glue, tone and loudness: shelves, a slow compressor, then a limiter that runs at 4× the sample rate
// (so peaks between samples are caught too) and brings the song to the target loudness.
fn master_mix(raw: &str, output: &str, master: &Master, folder: &Path) -> Result<()> {
    let glued = file_in(folder, "glued.wav");
    let tone = [
        format!("lowshelf=g={}:f=100:w=0.7", js(master.low)),
        format!("highshelf=g={}:f=8000:w=0.7", js(master.high)),
        format!("acompressor=threshold={}:ratio={}:attack=30:release=250:knee=4:detection=rms", 10f64.powf(master.threshold / 20.0), js(master.ratio)),
    ];
    ffmpeg(&strings!["-i", raw, "-af", tone.join(","), &glued])?;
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

// Add one sound into another, sample by sample.
fn add_into(target: &mut [Vec<f32>], sound: &[Vec<f32>], level: f32) {
    for (into, from) in target.iter_mut().zip(sound) {
        for (a, b) in into.iter_mut().zip(from) {
            *a += b * level;
        }
    }
}

/// Play a score.json into a sound (.wav/.mp3) or write its .mid. stems: also save each part in this folder.
/// Answers what was made, including `beats` (the length in beats) and `stems` when asked.
pub fn compose(score_file: &str, output: &str, stems: Option<&str>) -> Result<Answer> {
    let stems = stems.filter(|folder| !folder.is_empty());
    let mut raw = read_json(score_file)?;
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
    let Midi { midi, beats } = score_to_midi(&score, &MidiOptions::default())?;
    let tempo = score.tempo.unwrap_or(120.0);
    let seconds = round((beats * 60.0) / tempo);
    let mut result = json!({ "tempo": tempo, "beats": round(beats), "seconds": seconds });
    if let Some(sections) = section_times(&score)? {
        result["sections"] = json!(sections);
    }
    if midi_only {
        std::fs::write(output, midi)?;
        return answer(result);
    }
    // The musical length plus a moment for the last notes to ring, faded out, then mastered.
    let length = seconds + 1.5;
    let master = master_settings(score.master.as_ref())?;
    let tracks = score.tracks.as_deref().unwrap_or(&[]);
    let bars = (beats / score.beats_per_bar.unwrap_or(4.0)).ceil();
    let kicks: Vec<f64> = played_drums(&score, bars)?.iter().filter(|e| e.pitch == drum("kick")).map(|e| (e.beat * 60.0) / tempo).collect();
    // The music ducks under the kick, so it needs the drums on their own (a drums-only score has nothing to duck).
    let duck = master.filter(|m| m.duck > 0.0 && !kicks.is_empty() && !tracks.is_empty());
    let separate = stems.is_some() || tracks.iter().any(|p| p.fx.is_some() || p.double == Some(true) || is_pluck(p));
    let mut drums: Option<sound::Channels> = None;
    let mut stem_files: Vec<String> = Vec::new();
    // Everything but the drums (or everything, when it does not duck).
    let mut channels = if !separate && duck.is_none() {
        synthesize(&midi, length, score.sounds.as_deref())? // everything in one go (fastest)
    } else if !separate {
        let alone = Score { tracks: Some(Vec::new()), ..score.clone() };
        drums = Some(synthesize(&score_to_midi(&alone, &MidiOptions::default())?.midi, length, score.sounds.as_deref())?);
        synthesize(&score_to_midi(&score, &MidiOptions { first_part: None, drums: Some(false) })?.midi, length, score.sounds.as_deref())?
    } else {
        let parts = render_stems(&score, length)?;
        let size = (length * f64::from(RATE)).ceil() as usize;
        let mut music = vec![vec![0f32; size], vec![0f32; size]];
        for stem in &parts {
            if stem.name == "drums" {
                drums = Some(stem.channels.clone());
            } else {
                add_into(&mut music, &stem.channels, 1.0);
            }
        }
        if let Some(folder) = stems {
            std::fs::create_dir_all(folder)?;
            for stem in &parts {
                let file = path_string(Path::new(folder).join(format!("{}.wav", stem.name)));
                sound::write_wav(&file, &stem.channels, RATE)?;
                stem_files.push(file);
            }
        }
        music
    };
    if let Some(master) = duck {
        duck_under(&mut channels, &kicks, master.duck, tempo);
    }
    if let Some(drums) = &drums {
        add_into(&mut channels, drums, 1.0);
    }
    if let Some(riser) = risers(&score, length)? {
        // At its peak the riser is about as loud as the song (a swell grows as time², so its peak is √5 × its average).
        let sounding: Vec<Vec<f32>> = riser.iter().map(|c| c.iter().copied().filter(|v| *v != 0.0).collect()).collect();
        let level = (0.8 * rms(&channels)) / (5f64.sqrt() * rms(&sounding)).max(1e-9);
        add_into(&mut channels, &riser, level as f32);
        if let Some(folder) = stems {
            let file = path_string(Path::new(folder).join("riser.wav"));
            let leveled: Vec<Vec<f32>> = riser.iter().map(|c| c.iter().map(|v| v * level as f32).collect()).collect();
            sound::write_wav(&file, &leveled, RATE)?;
            stem_files.push(file);
        }
    }
    // "stop": cut the whole mix for the beat before the section, ringing notes and echoes too (10 ms fades, no clicks).
    let rate = f64::from(RATE);
    for span in arrangement(&score)?.unwrap_or_default() {
        if span.into != "stop" || span.start == 0.0 {
            continue;
        }
        let from = js_round(((span.start - 1.0) * 60.0 * rate) / tempo) as usize;
        let to = js_round((span.start * 60.0 * rate) / tempo) as usize;
        let fade = js_round(0.01 * rate) as usize;
        for channel in channels.iter_mut() {
            for i in from..to.min(channel.len()) {
                let level = ((from + fade) as f64 - i as f64).max(i as f64 - (to - fade) as f64) / fade as f64;
                channel[i] *= level.clamp(0.0, 1.0) as f32;
            }
        }
    }
    let fade_start = ((seconds + 0.5) * rate).floor() as usize;
    for channel in channels.iter_mut() {
        let total = channel.len();
        for (i, v) in channel.iter_mut().enumerate().skip(fade_start) {
            *v *= 1.0 - (i - fade_start) as f32 / (total - fade_start) as f32;
        }
    }
    with_temp_dir(|folder| {
        let raw = file_in(folder, "raw.wav");
        sound::write_wav(&raw, &channels, RATE)?;
        match &master {
            Some(master) => master_mix(&raw, output, master, folder),
            None => sound::normalize(&raw, output).map(|_| ()),
        }
    })?;
    if !stem_files.is_empty() {
        result["stems"] = json!(stem_files);
    }
    answer(result)
}

/// Everything the instruments command lists: instrument names, drum sounds, drum styles, chord rhythms, amps,
/// feels, section changes and master presets.
pub fn instruments() -> Result<Answer> {
    let mut instruments: Vec<&str> = INSTRUMENTS.to_vec();
    instruments.push("pluck");
    let masters: Map<String, Value> = MASTERS.iter().map(|(name, master)| (name.to_string(), json!(master))).collect();
    answer(json!({
        "aliases": INSTRUMENT_ALIASES.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
        "instruments": instruments,
        "drums": DRUM_SOUNDS.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
        "drumStyles": DRUM_STYLES.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
        "rhythms": RHYTHMS,
        "chords": CHORD_SHAPES.iter().map(|(shape, _)| format!("C{shape}")).collect::<Vec<_>>(),
        "amps": AMPS.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
        "reverbs": sound::room_names(),
        "feels": FEELS.iter().map(|(name, _, _)| *name).collect::<Vec<_>>(),
        "into": INTOS,
        "masters": masters,
    }))
}

// ---------- Songs (song pack, ACE-Step 1.5) ----------

/// The song pack's models.
pub const SONG_MODELS: &[&str] = &["turbo", "sft", "base", "xl"];

/// Options for song, sing and repaint (lyrics: the words themselves, not a file).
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
        let score = if takes > 1.0 { review(&file, None)?["score"].as_f64().unwrap_or(0.0) } else { 0.0 };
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

/// A whole song (with singing if there are lyrics) from a description (song pack). Answers the pack's result
/// (bench reads seconds, loadSeconds, ramGb, vramGb).
/// model: turbo (fast, default), sft or xl (guided, closer to the prompt, slower), base. takes: make several and
/// keep the one review scores best.
pub fn song(output: &str, prompt: &str, options: &SongOptions) -> Result<Answer> {
    if prompt.trim().is_empty() {
        bail!("Describe the music with --prompt, e.g. --prompt \"upbeat indie pop, female vocals, guitar\".");
    }
    with_temp_dir(|folder| {
        let mut args = song_args(folder, prompt, options)?;
        args.extend(strings!["--duration", js(options.duration.unwrap_or(30.0))]);
        let result = best_take(
            options.takes.unwrap_or(1.0),
            options.seed,
            |seed| run_pack("song", &with_seed(&args, seed)),
            |file| sound::normalize(file, output).map(|_| ()),
        )?;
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
                // The voice, sat on the instrumental: the instrumental a little under, then the whole mix to standard loudness.
                let voice = take["file"].as_str().unwrap_or_default().to_string();
                let mixed = file_in(folder, &format!("mix-{}.wav", js_value(&take["seed"])));
                ffmpeg(&strings!["-i", &source, "-i", &voice, "-filter_complex", "[0:a]volume=0.8[m];[m][1:a]amix=inputs=2:duration=first:normalize=0", "-ar", "48000", &mixed])?;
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
        answer(result)
    })
}

/// Make start..end of a song again, keeping the rest (song pack). Good for fixing a weak chorus, a wrong word,
/// or a bad ending without losing the take you like.
pub fn repaint(input: &str, output: &str, start: f64, end: f64, prompt: &str, options: &SongOptions) -> Result<Answer> {
    require_file(input)?;
    if !(end > start && start >= 0.0) {
        bail!("--end must be after --start (seconds).");
    }
    if prompt.trim().is_empty() {
        bail!("Describe the new part with --prompt (the song's style, plus what to change).");
    }
    with_temp_dir(|folder| {
        let source = file_in(folder, "source.wav");
        sound::normalize(input, &source)?;
        let mut args = song_args(folder, prompt, options)?;
        args.extend(strings!["--task", "repaint", "--source", &source, "--start", js(start), "--end", js(end)]);
        let result = best_take(
            options.takes.unwrap_or(1.0),
            options.seed,
            |seed| run_pack("song", &with_seed(&args, seed)),
            |file| sound::normalize(file, output).map(|_| ()),
        )?;
        answer(result)
    })
}

// ---------- review: what a mixing engineer would say ----------

// A rough tonal balance of a finished pop mix: each octave band in dB against the whole sound
// (31 Hz ... 16 kHz, like listen bands). Genres differ (lo-fi is darker, EDM has more low end),
// so a reference track in the style you want (--reference) is the better yardstick.
const TYPICAL_MIX: [f64; 10] = [-14.0, -7.0, -6.0, -8.0, -10.0, -12.0, -15.0, -18.0, -22.0, -30.0];

/// What a mixing engineer would say: a score 0-10 and what to fix, against a typical mix or a reference.
/// Loudness, tonal balance (muddy, thin, dull, harsh), stereo width, how much the energy builds and drops,
/// the start and the ending. Each problem comes with a fix (a command, or what to change in a score).
pub fn review(input: &str, reference: Option<&str>) -> Result<Answer> {
    require_file(input)?;
    let target = match reference {
        Some(reference) => sound::band_levels(&sound::mono_of(&require_file(reference)?)?, RATE)?,
        None => TYPICAL_MIX.to_vec(),
    };
    let than = if reference.is_some() { "the reference" } else { "a typical pop mix" };
    let tone = if reference.is_some() { 2.0 } else { 1.0 }; // how much tonal problems count: less against the rough built-in balance
    let mut issues: Vec<(String, String, f64)> = Vec::new();
    let mut add = |weight: f64, problem: String, fix: String| issues.push((problem, fix, weight));
    let file = serde_json::to_string(input)?;
    let channels = sound::decode(input, 0.0, None)?;
    let length = channels[0].len() as f64 / f64::from(RATE);
    if length < 3.0 {
        bail!("A review needs at least 3 seconds of sound.");
    }

    // Loudness: the level online video aims for, without clipping.
    let level = listen::loudness(input)?;
    for issue in &level.issues {
        add(2.0, issue.problem.clone(), issue.fix.clone());
    }
    if level.lufs > -60.0 && level.range < 2.0 {
        add(
            1.0,
            format!("squashed: hardly any loud and quiet parts (range {} LU)", js(level.range)),
            "let the verses be quieter than the choruses (lower part volumes, or fewer parts) instead of everything at full level".into(),
        );
    }

    // Tonal balance, against the reference (or a typical pop mix).
    let measured = sound::band_levels(&sound::mono_of(input)?, RATE)?;
    let off = |from: usize, to: usize| (from..=to).map(|k| measured[k] - target[k]).sum::<f64>() / (to - from + 1) as f64;
    let (low, mud, presence, air) = (off(0, 2), off(3, 4), off(6, 7), off(8, 9));
    let r1 = |v: f64| js(round_to(v, 1));
    if low < -8.0 {
        add(tone, format!("thin low end ({} dB under {than} below 150 Hz)", r1(low)), format!("{CLI} sound eq {file} fuller.wav --bass 4   (or a louder bass part / kick)"));
    }
    if low > 6.0 {
        add(tone, format!("boomy low end ({} dB over {than} below 150 Hz)", r1(low)), format!("{CLI} sound eq {file} tighter.wav --bass -4"));
    }
    if mud > 5.0 {
        add(
            tone,
            format!("muddy low-mids ({} dB over {than} at 250-500 Hz)", r1(mud)),
            "cut 250-500 Hz on pads, keys and guitars: \"fx\": {\"eq\": {\"low\": -4}} on those parts, or fewer parts playing in the same octave".into(),
        );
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
        if alike > 0.97 {
            add(1.0, "mono: left and right are the same, so it sounds small".into(), "pan parts apart (\"pan\": -0.4 / 0.4), \"double\": true on guitars or keys, or a wider reverb".into());
        }
        if alike < 0.3 {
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
    if length >= 20.0 && contrast < 3.0 {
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

    let score = 0f64.max(10.0 - issues.iter().map(|(_, _, weight)| weight).sum::<f64>());
    let verdict = if score >= 9.0 {
        "ready to use"
    } else if score >= 6.0 {
        "good, with a few fixes"
    } else {
        "needs work"
    };
    answer(json!({
        "score": score,
        "verdict": verdict,
        "measured": {
            "lufs": level.lufs, "peak": level.peak, "range": level.range, "contrast": contrast,
            "low": round_to(low, 1), "lowMids": round_to(mud, 1), "presence": round_to(presence, 1), "air": round_to(air, 1),
        },
        "issues": issues.iter().map(|(problem, fix, _)| json!({ "problem": problem, "fix": fix })).collect::<Vec<_>>(),
    }))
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
            "starters",
            Command::new("starters  → a finished starting score for each genre (pop, lofi, rock, cinematic, edm, hiphop, jazz, folk, orchestral, ambient)", |_| {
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
                let score = STARTER_SCORES.get(name).map(|(_, score)| score.clone()).unwrap_or_else(|| json!(starter.score));
                std::fs::write(output, json_pretty(&score))?;
                let next = format!("{CLI} music compose {} song.wav", serde_json::to_string(output)?);
                answer(json!({ "output": output, "description": starter.description, "next": next }))
            }),
        ),
        (
            "instruments",
            Command::new("instruments  → instrument names, drum sounds, drum styles, chord rhythms, amps, feels, section changes and master presets", |_| instruments()),
        ),
        (
            "review",
            Command::new(
                "review <song> [--reference track.mp3]  → score 0-10, what a mixing engineer would fix (loudness, muddy/thin/dull/harsh, width, build and drops, ending) and how",
                |a| review(&require_file(a.arg(0))?, a.flag("reference")),
            ),
        ),
        (
            "song",
            Command::new(
                r#"song <output.wav> --prompt "style, mood, instruments, voice" [--lyrics lyrics.txt] [--duration 30] [--bpm N] [--seed N] [--steps N] [--model turbo|sft|base|xl] [--guidance 7] [--takes 1]  (needs: install song)"#,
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
                r#"sing <instrumental> <output.wav> --lyrics lyrics.txt --prompt "the voice and style" [--vocals voice.wav] [--language en] [--seed N] [--steps 32] [--guidance 7] [--takes 1]  (needs: install song --extra base)"#,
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
    ])
}

