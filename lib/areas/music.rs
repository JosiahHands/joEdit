//! Music: composes a score (JSON) → MIDI (own writer) → rustysynth with the instruments asset (GeneralUser GS or
//! MuseScore General); parts with fx (amps, EQ, reverb), double or the Karplus-Strong "pluck" render as stems,
//! then a master stage. Also songs with the song pack (ACE-Step 1.5): song, sing, repaint, and a mix review.
//! Movies use it for "music".
//!
//! SKELETON: every `todo!()` is to be filled in from areas/music.ts. Signatures are what the other areas use.
//! (The port uses crate::areas::sound for render_audio, room_echo, write_wav and normalize, like the TypeScript.)

use crate::core::shared::*;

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
    pub name: String, // intro, verse, chorus, bridge, drop, outro...
    pub bars: f64,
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

/// "C4" → 60 (middle C), "F#3" → 54, "Bb2" → 46. Numbers are MIDI note numbers already.
pub fn pitch_number(pitch: &NameOrNumber) -> Result<f64> {
    let _ = pitch;
    todo!("music::pitch_number")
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
    let _ = (score, options);
    todo!("music::score_to_midi")
}

/// The instrument sounds a score plays with: "generaluser" (default), "musescore", or the path of any .sf2/.sf3.
pub const SOUND_BANKS: &[(&str, &str)] = &[("generaluser", "GeneralUser-GS.sf2"), ("musescore", "MuseScore_General.sf3")];

/// A starting score for a genre.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Starter {
    pub description: String,
    pub score: Score,
}

/// The starter scores by genre (pop, lofi, rock, cinematic, edm, hiphop, jazz, folk, orchestral, ambient).
pub fn starters() -> &'static IndexMap<&'static str, Starter> {
    todo!("music::starters")
}

/// The starter names, in order (the usage line lists them).
pub const STARTER_NAMES: &[&str] = &["pop", "lofi", "rock", "cinematic", "edm", "hiphop", "jazz", "folk", "orchestral", "ambient"];

/// Play a score.json into a sound (.wav/.mp3) or write its .mid. stems: also save each part in this folder.
/// Answers what was made, including `beats` (the length in beats) and `stems` when asked.
pub fn compose(score_file: &str, output: &str, stems: Option<&str>) -> Result<Answer> {
    let _ = (score_file, output, stems);
    todo!("music::compose")
}

/// Everything the instruments command lists: instrument names, drum sounds, drum styles, chord rhythms, amps,
/// feels, section changes and master presets.
pub fn instruments() -> Result<Answer> {
    todo!("music::instruments")
}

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

/// A whole song (with singing if there are lyrics) from a description (song pack). Answers the pack's result
/// (bench reads seconds, loadSeconds, ramGb, vramGb).
pub fn song(output: &str, prompt: &str, options: &SongOptions) -> Result<Answer> {
    let _ = (output, prompt, options);
    todo!("music::song")
}

/// Sing lyrics over an instrumental (song pack with --extra base). vocals: also save the voice alone here.
pub fn sing(instrumental: &str, output: &str, lyrics: &str, prompt: &str, options: &SongOptions, vocals: Option<&str>) -> Result<Answer> {
    let _ = (instrumental, output, lyrics, prompt, options, vocals);
    todo!("music::sing")
}

/// Make start..end of a song again, keeping the rest (song pack).
pub fn repaint(input: &str, output: &str, start: f64, end: f64, prompt: &str, options: &SongOptions) -> Result<Answer> {
    let _ = (input, output, start, end, prompt, options);
    todo!("music::repaint")
}

/// What a mixing engineer would say: a score 0-10 and what to fix, against a typical mix or a reference.
pub fn review(input: &str, reference: Option<&str>) -> Result<Answer> {
    let _ = (input, reference);
    todo!("music::review")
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
                std::fs::write(output, json_pretty(&starter.score))?;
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

