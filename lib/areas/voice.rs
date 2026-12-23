//! Voice: speaks text (the kokoro model via ONNX Runtime, the expressive model on the audio engine, or macOS `say`),
//! makes a photo talk (the talk model on the audio engine) and clones voices (the clone model: Chatterbox via ONNX
//! Runtime), both with required consent, and splits music into stems (the stems model: Demucs v4 via ONNX Runtime).
//! Movies use it for "voiceover".
//! Kokoro reads sounds (phonemes), which eSpeak NG makes from the text (the pure Rust `espeak-ng` crate).

use crate::areas::listen::{lock, mono_samples, tensor};
use crate::core::shared::*;

/// Kokoro voices. The first letter is the language (a = American English, b = British English,
/// e = Spanish, f = French, i = Italian, p = Brazilian Portuguese), the second is f(emale) or m(ale).
pub const VOICES: &[(&str, &str)] = &[
    ("af_heart", "American woman, warm (best quality)"),
    ("af_bella", "American woman, bright and lively"),
    ("af_nicole", "American woman, soft and close (ASMR-like)"),
    ("af_sarah", "American woman, clear"),
    ("af_sky", "American woman, light"),
    ("af_nova", "American woman, calm"),
    ("af_river", "American woman, relaxed"),
    ("af_aoede", "American woman, smooth"),
    ("af_kore", "American woman, steady"),
    ("af_alloy", "American woman, neutral"),
    ("af_jessica", "American woman, friendly"),
    ("am_michael", "American man, warm"),
    ("am_fenrir", "American man, deep"),
    ("am_puck", "American man, playful"),
    ("am_echo", "American man, clear"),
    ("am_eric", "American man, confident"),
    ("am_liam", "American man, young"),
    ("am_onyx", "American man, low and serious"),
    ("am_adam", "American man, plain"),
    ("am_santa", "American man, jolly"),
    ("bf_emma", "British woman, polished"),
    ("bf_isabella", "British woman, warm"),
    ("bf_alice", "British woman, crisp"),
    ("bf_lily", "British woman, gentle"),
    ("bm_george", "British man, classic narrator"),
    ("bm_fable", "British man, storyteller"),
    ("bm_lewis", "British man, deep"),
    ("bm_daniel", "British man, calm"),
    ("ef_dora", "Spanish woman"),
    ("em_alex", "Spanish man"),
    ("ff_siwis", "French woman"),
    ("if_sara", "Italian woman"),
    ("im_nicola", "Italian man"),
    ("pf_dora", "Brazilian Portuguese woman"),
    ("pm_alex", "Brazilian Portuguese man"),
];

/// A voice's description by name (TypeScript's VOICES[name]).
pub fn voice(name: &str) -> Option<&'static str> {
    VOICES.iter().find(|(n, _)| *n == name).map(|(_, description)| *description)
}

/// How to speak. engine: "auto" (default), "kokoro" (steady narration), "expressive" (takes direction) or "say" (the
/// macOS voice, needs no model). auto is expressive when the voice, style, language or [Laughter]-like tags need it, else kokoro.
/// words: also save the time of every word to this words.json, for captions.
#[derive(Debug, Clone, Default)]
pub struct SpeakOptions {
    pub voice: Option<String>,
    pub speed: Option<f64>, // 1 = normal, 0.8 = slower, 1.2 = faster
    pub engine: Option<String>,
    pub words: Option<String>,
    pub style: Option<String>,    // expressive: how to say it ("warm, unhurried")
    pub language: Option<String>, // expressive: en, zh, de, es, fr, ja, ko
    pub seed: Option<f64>,        // expressive: another number is another take
}

// ---------- Text to sounds (phonemes) ----------
// Kokoro reads sounds (IPA phonemes), not letters. eSpeak NG turns text into them, like Kokoro does in Python.
// It is the `espeak-ng` crate (pure Rust), with the data of these five languages built into joEdit.

// The espeak-ng language of each voice's first letter.
fn espeak_language(voice: &str) -> &'static str {
    match voice.chars().next() {
        Some('a') => "en-us",
        Some('e') => "es",
        Some('f') => "fr-fr",
        Some('i') => "it",
        Some('p') => "pt-br",
        _ => "en", // b: British English
    }
}

// The language code of each voice's first letter (for finding word times).
fn language(voice: &str) -> &'static str {
    match voice.chars().next() {
        Some('e') => "es",
        Some('f') => "fr",
        Some('i') => "it",
        Some('p') => "pt",
        _ => "en",
    }
}

// The version of the espeak-ng crate (lib/Cargo.toml): its data folder is named after it.
const ESPEAK_VERSION: &str = "0.3.0";
// The list of every data file and its size, written into the data folder once all of them are there.
const ESPEAK_LIST: &str = "joedit-files.txt";

// espeak-ng reads its data from files (the sounds, the dictionaries and the language files such as lang/roa/pt-BR),
// so the data built into joEdit is written to a folder in the system's temporary folder. The folder is used when every
// file on its list is there with its size; otherwise (the system cleaned some old files away, or a write was cut short)
// the missing or wrong files are written again. Each file is put in place in one step (written aside, then renamed),
// so another joEdit reading the folder at the same time, or repairing it too, never sees half a file.
fn espeak_data() -> Result<std::path::PathBuf> {
    let folder = std::env::temp_dir().join(format!("joedit-espeak-ng-data-{ESPEAK_VERSION}"));
    if espeak_data_complete(&folder) {
        return Ok(folder);
    }
    let fresh = make_temp_dir("joedit-espeak-")?;
    let repaired = espeak_data_repair(&fresh, &folder);
    remove_folder(&fresh);
    repaired?;
    if !espeak_data_complete(&folder) {
        bail!("Could not write the espeak-ng data to {}.", folder.display());
    }
    Ok(folder)
}

// Every file on the folder's list is there with its size.
fn espeak_data_complete(folder: &std::path::Path) -> bool {
    let Ok(list) = std::fs::read_to_string(folder.join(ESPEAK_LIST)) else { return false };
    let mut files = 0;
    for line in list.lines() {
        let Some((size, name)) = line.split_once('\t') else { return false };
        if std::fs::metadata(folder.join(name)).map(|m| m.len().to_string()).ok().as_deref() != Some(size) {
            return false;
        }
        files += 1;
    }
    files > 0
}

// Write all the data into `fresh`, then move each file that is missing or wrong in `folder` there, and the list last.
fn espeak_data_repair(fresh: &std::path::Path, folder: &std::path::Path) -> Result<()> {
    espeak_ng::install_bundled_languages(fresh, &["en", "es", "fr", "it", "pt"])?;
    let mut list = String::new();
    let mut pending = vec![fresh.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir)? {
            let path = entry?.path();
            if path.is_dir() {
                pending.push(path);
                continue;
            }
            // The name inside the folder, with / on every system.
            let parts: Vec<String> = path.strip_prefix(fresh)?.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
            let name = parts.join("/");
            let size = std::fs::metadata(&path)?.len();
            list.push_str(&format!("{size}\t{name}\n"));
            let target = folder.join(&name);
            let in_place = |target: &std::path::Path| std::fs::metadata(target).is_ok_and(|m| m.is_file() && m.len() == size);
            if in_place(&target) {
                continue;
            }
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            // A failed rename is fine when another joEdit has just put the same file there.
            if std::fs::rename(&path, &target).is_err() && !in_place(&target) {
                bail!("Could not write the espeak-ng data file {}.", target.display());
            }
        }
    }
    let list_file = fresh.join(ESPEAK_LIST);
    std::fs::write(&list_file, list)?;
    // If this fails, another joEdit is putting the same list there (espeak_data checks the folder after).
    std::fs::rename(&list_file, folder.join(ESPEAK_LIST)).ok();
    Ok(())
}

// The sounds (IPA phonemes) of some text in a language (an espeak-ng voice: en-us, en, es, fr-fr, it, pt-br).
// espeak-ng answers one line per clause; they are joined with spaces.
fn phonemes(text: &str, language: &str) -> Result<String> {
    let translator = load_model(&format!("espeak:{language}"), || Ok(espeak_ng::Translator::new(language, Some(&espeak_data()?))?))?;
    let sounds = translator.text_to_ipa(text).map_err(|error| anyhow!("espeak-ng could not read \"{text}\": {error}"))?;
    Ok(sounds.split_whitespace().collect::<Vec<_>>().join(" "))
}

// A regular expression with look-around (fancy-regex). The patterns are fixed, so they always compile.
fn pattern(source: &str) -> fancy_regex::Regex {
    fancy_regex::Regex::new(source).expect("a valid pattern")
}

// Years and times as words are said: "1984" → "19 84", "2005" → "20 oh 5", "12:30" → "12 30", "3:00" → "3 o'clock".
fn split_num(number: &str) -> String {
    if number.contains('.') {
        return number.to_string();
    }
    if let Some((hours, minutes)) = number.split_once(':') {
        let (hours, minutes) = (js_number(hours), js_number(minutes));
        return if minutes == 0.0 {
            format!("{hours} o'clock")
        } else if minutes < 10.0 {
            format!("{hours} oh {minutes}")
        } else {
            format!("{hours} {minutes}")
        };
    }
    let year: u32 = number.chars().take(4).collect::<String>().parse().unwrap_or(0);
    if year < 1100 || year % 1000 < 10 {
        return number.to_string();
    }
    let (century, rest) = (&number[..2], number[2..4].parse::<u32>().unwrap_or(0));
    let plural = if number.ends_with('s') { "s" } else { "" };
    if (100..=999).contains(&(year % 1000)) {
        if rest == 0 {
            return format!("{century} hundred{plural}");
        }
        if rest < 10 {
            return format!("{century} oh {rest}{plural}");
        }
    }
    format!("{century} {rest}{plural}")
}

// Money as it is said: "$5" → "5 dollars", "£1.50" → "1 pound and 50 pence".
fn flip_money(money: &str) -> String {
    let dollar = money.starts_with('$');
    let unit = if dollar { "dollar" } else { "pound" };
    let amount: String = money.chars().skip(1).collect();
    if js_number(&amount).is_nan() {
        return format!("{amount} {unit}s");
    }
    let Some((whole, cents)) = amount.split_once('.') else {
        let plural = if amount == "1" { "" } else { "s" };
        return format!("{amount} {unit}{plural}");
    };
    let cents: u32 = format!("{cents:0<2}").parse().unwrap_or(0);
    let plural = if whole == "1" { "" } else { "s" };
    let small = match (dollar, cents == 1) {
        (true, true) => "cent",
        (true, false) => "cents",
        (false, true) => "penny",
        (false, false) => "pence",
    };
    format!("{whole} {unit}{plural} and {cents} {small}")
}

// Decimals as they are said: "3.14" → "3 point 1 4".
fn point_num(number: &str) -> String {
    let (whole, decimals) = number.split_once('.').unwrap_or((number, ""));
    let digits: Vec<String> = decimals.chars().map(String::from).collect();
    format!("{whole} point {}", digits.join(" "))
}

// English text tidied the way Kokoro's own normalize_text does it (quotes, titles, numbers, money, initials).
fn normalize_english(text: &str) -> String {
    let mut text = text.to_string();
    let simple: &[(&str, &str)] = &[
        (r"[‘’]", "'"),
        (r"«", "“"),
        (r"»", "”"),
        (r"[“”]", "\""),
        (r"\(", "«"),
        (r"\)", "»"),
        (r"、", ", "),
        (r"。", ". "),
        (r"！", "! "),
        (r"，", ", "),
        (r"：", ": "),
        (r"；", "; "),
        (r"？", "? "),
        (r"[^\S \n]", " "),
    ];
    for (find, put) in simple {
        text = pattern(find).replace_all(&text, *put).into_owned();
    }
    text = pattern("  +").replacen(&text, 1, " ").into_owned(); // only the first run of spaces, as Kokoro does
    let words: &[(&str, &str)] = &[
        (r"(?<=\n) +(?=\n)", ""),
        (r"\bD[Rr]\.(?= [A-Z])", "Doctor"),
        (r"\b(?:Mr\.|MR\.(?= [A-Z]))", "Mister"),
        (r"\b(?:Ms\.|MS\.(?= [A-Z]))", "Miss"),
        (r"\b(?:Mrs\.|MRS\.(?= [A-Z]))", "Mrs"),
        (r"(?i)\betc\.(?! [A-Z])", "etc"),
        (r"(?i)\b(y)eah?\b", "${1}e'a"),
    ];
    for (find, put) in words {
        text = pattern(find).replace_all(&text, *put).into_owned();
    }
    let years = pattern(r"\d*\.\d+|\b\d{4}s?\b|(?<!:)\b(?:[1-9]|1[0-2]):[0-5]\d\b(?!:)");
    text = years.replace_all(&text, |found: &fancy_regex::Captures| split_num(&found[0])).into_owned();
    text = pattern(r"(?<=\d),(?=\d)").replace_all(&text, "").into_owned();
    let money = pattern(r"(?i)[$£]\d+(?:\.\d+)?(?: hundred| thousand| (?:[bm]|tr)illion)*\b|[$£]\d+\.\d\d?\b");
    text = money.replace_all(&text, |found: &fancy_regex::Captures| flip_money(&found[0])).into_owned();
    text = pattern(r"\d*\.\d+").replace_all(&text, |found: &fancy_regex::Captures| point_num(&found[0])).into_owned();
    let rest: &[(&str, &str)] = &[(r"(?<=\d)-(?=\d)", " to "), (r"(?<=\d)S", " S"), (r"(?<=[BCDFGHJ-NP-TV-Z])'?s\b", "'S"), (r"(?<=X')S\b", "s")];
    for (find, put) in rest {
        text = pattern(find).replace_all(&text, *put).into_owned();
    }
    text = pattern(r"(?:[A-Za-z]\.){2,} [a-z]").replace_all(&text, |found: &fancy_regex::Captures| found[0].replace('.', "-")).into_owned();
    text = pattern(r"(?i)(?<=[A-Z])\.(?=[A-Z])").replace_all(&text, "-").into_owned();
    text.trim().to_string()
}

// Punctuation stays as it is (it shapes the pauses): the text between is turned into sounds.
// Answers the pieces in order, each with true when it is punctuation.
fn split_punctuation<'t>(text: &'t str, punctuation: &fancy_regex::Regex) -> Vec<(bool, &'t str)> {
    let mut pieces = Vec::new();
    let mut at = 0;
    for found in punctuation.find_iter(text).flatten() {
        if at < found.start() {
            pieces.push((false, &text[at..found.start()]));
        }
        pieces.push((true, found.as_str()));
        at = found.end();
    }
    if at < text.len() {
        pieces.push((false, &text[at..]));
    }
    pieces
}

// English text to Kokoro's sounds, as Kokoro's own phonemize does it (American "a" voices or British "b").
fn english_sounds(text: &str, american: bool) -> Result<String> {
    let text = normalize_english(text);
    let punctuation = pattern(r#"(\s*[;:,.!?¡¿—…"«»“”(){}\[\]]+\s*)+"#);
    let mut sounds = String::new();
    for (is_punctuation, piece) in split_punctuation(&text, &punctuation) {
        sounds += &if is_punctuation { piece.to_string() } else { phonemes(piece, if american { "en-us" } else { "en" })? };
    }
    // Kokoro's fixes for espeak's English: its own name, sounds it was not trained on, "hundred", plural "z".
    let fixes: &[(&str, &str)] = &[
        ("kəkˈoːɹoʊ", "kˈoʊkəɹoʊ"),
        ("kəkˈɔːɹoʊ", "kˈoʊkəɹoʊ"),
        ("kəkˈɔːɹəʊ", "kˈəʊkəɹəʊ"),
        ("ʲ", "j"),
        ("r", "ɹ"),
        ("x", "k"),
        ("ɬ", "l"),
        ("(?<=[a-zɹː])(?=hˈʌndɹɪd)", " "),
        (r#" z(?=[;:,.!?¡¿—…"«»“” ]|$)"#, "z"),
    ];
    for (find, put) in fixes {
        sounds = pattern(find).replace_all(&sounds, *put).into_owned();
    }
    if american {
        sounds = pattern("(?<=nˈaɪn)ti(?!ː)").replace_all(&sounds, "di").into_owned();
    }
    Ok(sounds.trim().to_string())
}

// Other languages: the words become espeak sounds, punctuation stays as it is.
fn other_sounds(text: &str, language: &str) -> Result<String> {
    let punctuation = pattern(r#"[.,;:!?¡¿—…"«»“”()]+\s*"#);
    let mut sounds = String::new();
    for (is_punctuation, piece) in split_punctuation(text, &punctuation) {
        sounds += &if is_punctuation || piece.trim().is_empty() { piece.to_string() } else { phonemes(piece, language)? };
    }
    Ok(sounds.trim().to_string())
}

// ---------- Kokoro (runs in ONNX Runtime) ----------

// Kokoro's sounds and their numbers (from the model's tokenizer.json: one number per sound).
fn kokoro_vocabulary() -> Result<std::sync::Arc<std::collections::HashMap<char, i64>>> {
    load_model("kokoro:vocabulary", || {
        let file = require_model("kokoro")?.join("tokenizer.json");
        let tokenizer = read_json(&path_string(&file))?;
        let Some(vocabulary) = tokenizer["model"]["vocab"].as_object() else { bail!("{} has no vocabulary.", file.display()) };
        Ok(vocabulary.iter().filter_map(|(sound, id)| Some((sound.chars().next()?, id.as_i64()?))).collect())
    })
}

// A voice's style: 510 rows of 256 numbers, one row per length of the sounds (voices/<voice>.bin in the model folder).
fn kokoro_voice(voice: &str) -> Result<std::sync::Arc<Vec<f32>>> {
    load_model(&format!("kokoro:voice:{voice}"), || {
        let file = require_model("kokoro")?.join("voices").join(format!("{voice}.bin"));
        let bytes = std::fs::read(&file).map_err(|_| anyhow!("The Kokoro voice {voice} is missing ({}). Add it with: {CLI} install kokoro", file.display()))?;
        Ok(bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect())
    })
}

// The Kokoro model, on the processor (CPU, as Kokoro runs everywhere). ONNX Runtime would otherwise hand it to
// CoreML on macOS, which takes minutes (or never finishes) to prepare this model.
fn kokoro_model() -> Result<std::sync::Arc<std::sync::Mutex<ort::session::Session>>> {
    use ort::session::{Session, builder::AutoDevicePolicy};
    let file = require_model("kokoro")?.join("onnx").join("model.onnx");
    load_model("kokoro:model", || {
        let session = Session::builder(&onnx_environment()?)
            .map_err(|e| anyhow!("{e}"))?
            .with_auto_device(AutoDevicePolicy::PreferCPU)
            .map_err(|e| anyhow!("{e}"))?
            .commit_from_file(&file)
            .map_err(|e| anyhow!("Could not load {}: {e}", file.display()))?;
        Ok(std::sync::Mutex::new(session))
    })
}

// ---------- Text that can be spoken ----------

// Emoji and pictographs (🎉 😀 ⭐ ✔), their skin tones, joiners and variation selectors, and flags: a voice
// would read their names aloud ("party popper"), so they are left out.
fn is_emoji(c: char) -> bool {
    matches!(c as u32,
        0x1F000..=0x1FAFF   // emoji, flags (regional indicators), skin tones, symbols and pictographs
        | 0x2600..=0x27BF   // weather, signs, dingbats (☀ ✔ ✨)
        | 0x2B00..=0x2BFF   // arrows and stars (⭐ ⬆)
        | 0x2300..=0x23FF   // ⌚ ⌛ ⏰
        | 0x200D            // zero-width joiner
        | 0x20E3            // keycap
        | 0xFE00..=0xFE0F   // variation selectors
        | 0xE0000..=0xE007F // tags (subdivision flags)
    )
}

// A letter of the Latin alphabet (with accents): the script every Kokoro voice reads.
fn is_latin_letter(c: char) -> bool {
    c.is_alphabetic() && (c.is_ascii() || matches!(c as u32, 0xC0..=0x24F | 0x1E00..=0x1EFF))
}

// The script of a letter outside the Latin alphabet, for messages.
fn script_name(c: char) -> &'static str {
    match c as u32 {
        0x0370..=0x03FF => "Greek",
        0x0400..=0x04FF => "Cyrillic",
        0x0590..=0x05FF => "Hebrew",
        0x0600..=0x06FF | 0x0750..=0x077F => "Arabic",
        0x0900..=0x097F => "Devanagari",
        0x0E00..=0x0E7F => "Thai",
        0x3040..=0x30FF => "Japanese",
        0xAC00..=0xD7AF | 0x1100..=0x11FF => "Korean",
        0x4E00..=0x9FFF | 0x3400..=0x4DBF => "Chinese",
        _ => "another script",
    }
}

/// The text a voice can say: emoji left out, and (for Kokoro, whose voices read the Latin alphabet) words in other
/// scripts left out with a warning. Text that is mostly in another script is refused with what to use instead.
/// Answers the text and the warnings.
fn speakable(text: &str, voice: &str, kokoro: bool) -> Result<(String, Vec<String>)> {
    let mut warnings = Vec::new();
    let without_emoji: String = text.chars().map(|c| if is_emoji(c) { ' ' } else { c }).collect();
    if without_emoji != text {
        warnings.push("Emoji were left out (a voice would read their names).".to_string());
    }
    let mut kept = without_emoji;
    if kokoro {
        let letters = kept.chars().filter(|c| c.is_alphabetic()).count();
        let other: Vec<char> = kept.chars().filter(|c| c.is_alphabetic() && !is_latin_letter(*c)).collect();
        if !other.is_empty() {
            let script = script_name(other[0]);
            if other.len() * 2 > letters {
                bail!(
                    "This text is mostly in {script}, which the Kokoro voices cannot speak ({voice} speaks {}). Kokoro speaks English, Spanish, French, Italian and Portuguese. The expressive voice also speaks Chinese, Japanese, Korean and German ({CLI} install expressive). On macOS, --engine say with a voice for that language works (see: {CLI} voice voices).",
                    language_name(voice)
                );
            }
            // A few words in another script: left out, word by word.
            let words: Vec<&str> = kept.split_whitespace().collect();
            let (foreign, own): (Vec<&str>, Vec<&str>) = words.into_iter().partition(|w| w.chars().any(|c| c.is_alphabetic() && !is_latin_letter(c)));
            warnings.push(format!("Left out words in {script}, which {voice} cannot speak: {}", foreign.join(" ")));
            kept = own.join(" ");
        }
    }
    let kept = kept.split(' ').filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
    if !kept.chars().any(char::is_alphanumeric) {
        bail!("There is nothing to say: the text has no words a voice can read.");
    }
    Ok((kept, warnings))
}

// The language a Kokoro voice speaks, for messages.
fn language_name(voice: &str) -> &'static str {
    match voice.chars().next() {
        Some('a') => "American English",
        Some('b') => "British English",
        Some('e') => "Spanish",
        Some('f') => "French",
        Some('i') => "Italian",
        Some('p') => "Portuguese",
        _ => "English",
    }
}

// Kokoro says up to about 500 sounds at once, so long text is spoken in pieces: paragraphs, then sentences.
fn pieces(text: &str) -> Vec<String> {
    let sentence_end = pattern(r"(?<=[.!?…])\s+");
    let mut result = Vec::new();
    for paragraph in text.split('\n').map(str::trim).filter(|p| !p.is_empty()) {
        let mut current = String::new();
        for sentence in sentence_end.split(paragraph).flatten() {
            if !current.is_empty() && current.chars().count() + sentence.chars().count() > 250 {
                result.push(std::mem::take(&mut current));
            }
            current = if current.is_empty() { sentence.to_string() } else { format!("{current} {sentence}") };
        }
        if !current.is_empty() {
            result.push(current);
        }
    }
    result
}

// Sounds to speech with a Kokoro voice: 24000-per-second mono sound.
fn kokoro_generate(sounds: &str, voice: &str, speed: f64) -> Result<Vec<f32>> {
    use ort::value::Tensor;
    let vocabulary = kokoro_vocabulary()?;
    // The sounds' numbers, at most 510 of them, between two 0s (Kokoro's start and end mark "$").
    // kokoro_speak splits text so this always fits; nothing is ever cut off without a word.
    let mut ids: Vec<i64> = sounds.chars().filter_map(|sound| vocabulary.get(&sound).copied()).collect();
    if ids.len() > 510 {
        bail!("Too many sounds to say at once ({}; at most 510).", ids.len());
    }
    ids.insert(0, 0);
    ids.push(0);
    // The voice's style for this many sounds.
    let styles = kokoro_voice(voice)?;
    let row = 256 * (ids.len() - 2).min(509);
    let Some(style) = styles.get(row..row + 256) else { bail!("The Kokoro voice {voice} is damaged. Add it again with: {CLI} install kokoro") };
    let session = kokoro_model()?;
    let mut session = lock(&session);
    let length = ids.len();
    let inputs = ort::inputs![
        "input_ids" => Tensor::from_array(([1, length], ids))?,
        "style" => Tensor::from_array(([1, 256], style.to_vec()))?,
        "speed" => Tensor::from_array(([1], vec![speed as f32]))?,
    ];
    let outputs = session.run(inputs)?;
    let (_, audio) = outputs[0].try_extract_tensor::<f32>()?;
    Ok(audio.to_vec())
}

// Speak text with a Kokoro voice. Returns 24000-per-second mono sound.
fn kokoro_speak(text: &str, voice: &str, speed: f64) -> Result<Vec<f32>> {
    require_model("kokoro")?;
    let vocabulary = kokoro_vocabulary()?;
    let mut all = Vec::new();
    for piece in pieces(text) {
        let parts = sound_parts(&piece, voice, &vocabulary)?;
        let last = parts.len() - 1;
        for (n, sounds) in parts.iter().enumerate() {
            all.extend(kokoro_generate(sounds, voice, speed)?);
            // A short breath between pieces; a shorter one where a long sentence was split.
            let pause: f64 = if n == last { 0.15 } else { 0.06 };
            all.extend(std::iter::repeat_n(0.0, (24000.0 * pause).round() as usize));
        }
    }
    Ok(all)
}

// The most sounds Kokoro says at once (it reads up to 510; a little room is kept).
const MOST_SOUNDS: usize = 480;

// A piece of text as one or more runs of sounds that each fit Kokoro. A piece with too many sounds (a long
// sentence without a full stop) is split at the comma, semicolon or dash nearest its middle, else at the
// space nearest its middle, and each half is checked again.
fn sound_parts(text: &str, voice: &str, vocabulary: &std::collections::HashMap<char, i64>) -> Result<Vec<String>> {
    let sounds = match voice.chars().next() {
        Some('a') | Some('b') => english_sounds(text, voice.starts_with('a'))?,
        _ => other_sounds(text, espeak_language(voice))?,
    };
    if sounds.chars().filter(|c| vocabulary.contains_key(c)).count() <= MOST_SOUNDS {
        return Ok(vec![sounds]);
    }
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let middle = text.len() / 2;
    let nearest = |is_break: &dyn Fn(char) -> bool| chars.iter().filter(|(at, c)| is_break(*c) && *at > 0 && *at + c.len_utf8() < text.len()).min_by_key(|(at, _)| at.abs_diff(middle)).map(|(at, c)| at + c.len_utf8());
    let Some(split) = nearest(&|c| matches!(c, ',' | ';' | ':' | '—' | '–')).or_else(|| nearest(&|c| c == ' ')) else {
        bail!("A word is too long to say: \"{}\".", text.chars().take(60).collect::<String>());
    };
    let (first, second) = text.split_at(split);
    let mut parts = sound_parts(first.trim(), voice, vocabulary)?;
    parts.extend(sound_parts(second.trim(), voice, vocabulary)?);
    Ok(parts)
}

// The time of every word of the script: Whisper listens to the speech, and its words are lined up with the
// script's, so every word keeps the script's own spelling ("joEdit", "3.0.0") with the time it was said.
// output: words.json, or a .srt/.vtt subtitle file. Answers how many words.
fn word_times(speech: &str, text: &str, language: &str, output: &str) -> Result<usize> {
    use crate::areas::listen::{self, Segment, Transcript, Word};
    let heard_file = path_string(std::path::Path::new(speech).with_extension("words.json"));
    listen::transcribe(speech, &heard_file, "base", language)?;
    let heard: Transcript = read_json_as(&heard_file)?;
    let script: Vec<&str> = text.split_whitespace().collect();
    let words: Vec<Word> = line_up(&script, &heard.words).into_iter().zip(&script).map(|((start, end), word)| Word { word: word.to_string(), start, end, speaker: None }).collect();
    // Sentences: a new one after . ? ! or a pause longer than 0.8 s.
    let mut segments: Vec<Segment> = Vec::new();
    let mut first = 0;
    for n in 0..words.len() {
        let ends = words[n].word.ends_with(['.', '?', '!']) || words.get(n + 1).is_none_or(|next| next.start - words[n].end > 0.8);
        if ends {
            let text = words[first..=n].iter().map(|w| w.word.as_str()).collect::<Vec<_>>().join(" ");
            segments.push(Segment { start: words[first].start, end: words[n].end, text });
            first = n + 1;
        }
    }
    let count = words.len();
    let transcript = Transcript { language: heard.language, text: script.join(" "), words, segments };
    let format = extension(output);
    if format == "srt" || format == "vtt" {
        std::fs::write(output, listen::subtitle_text(&transcript.words, &format, 42))?;
    } else {
        std::fs::write(output, json_pretty(&transcript))?;
    }
    Ok(count)
}

// The words as compared: lowercase letters and digits only ("joEdit," → "joedit").
fn plain(word: &str) -> String {
    word.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// When each script word was said, from the words a speech-to-text model heard: (start, end) for each script word.
/// Words that match exactly are anchors (the longest common run of words). Between anchors, the script's words
/// share the time of the heard words there, in proportion to their length, so a word heard as two ("joEdit" as
/// "Joe Edit") or a number said as several words ("3.0.0") still gets the right moment.
pub fn line_up(script: &[&str], heard: &[crate::areas::listen::Word]) -> Vec<(f64, f64)> {
    let (s, h): (Vec<String>, Vec<String>) = (script.iter().map(|w| plain(w)).collect(), heard.iter().map(|w| plain(&w.word)).collect());
    // Longest common subsequence of the words (a table of lengths, then walked back to the pairs).
    let mut table = vec![vec![0u32; h.len() + 1]; s.len() + 1];
    for i in (0..s.len()).rev() {
        for j in (0..h.len()).rev() {
            table[i][j] = if !s[i].is_empty() && s[i] == h[j] { table[i + 1][j + 1] + 1 } else { table[i + 1][j].max(table[i][j + 1]) };
        }
    }
    let mut anchors = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < s.len() && j < h.len() {
        if !s[i].is_empty() && s[i] == h[j] {
            anchors.push((i, j));
            i += 1;
            j += 1;
        } else if table[i + 1][j] >= table[i][j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    let mut times = vec![(0.0, 0.0); script.len()];
    let end_of_speech = heard.last().map_or(0.0, |w| w.end);
    // Each stretch between anchors (and before the first and after the last).
    let (mut si, mut hj, mut clock) = (0, 0, heard.first().map_or(0.0, |w| w.start));
    for &(ai, aj) in anchors.iter().chain(std::iter::once(&(script.len(), heard.len()))) {
        let (from, to) = if hj < aj {
            (heard[hj].start, heard[aj - 1].end)
        } else {
            let next = heard.get(aj).map_or(end_of_speech, |w| w.start);
            (clock, next.max(clock))
        };
        let lengths: Vec<f64> = script[si..ai].iter().map(|w| plain(w).chars().count().max(1) as f64).collect();
        let total: f64 = lengths.iter().sum();
        let mut at = from;
        for (k, length) in lengths.iter().enumerate() {
            let next = at + (to - from) * length / total;
            times[si + k] = (round(at), round(next));
            at = next;
        }
        if ai < script.len() {
            times[ai] = (heard[aj].start, heard[aj].end);
            clock = heard[aj].end;
        }
        (si, hj) = (ai + 1, aj + 1);
    }
    times
}

// ---------- The expressive voice (Ming 3.0 TTS on the audio engine) ----------
// It takes direction in plain words ("warm, unhurried") and sounds written in the text ([Laughter]). A voice is kept the
// same across lines and moods by its voice print (192 numbers), made once from a sample of that voice and kept in
// the model's voices/ folder: for the named voices below, and for any voice described in words.

/// The expressive voices: (name, the model's own voice or a description it makes one from, how it sounds).
/// Any other voice is a description of one.
pub const EXPRESSIVE_VOICES: &[(&str, &str, &str)] = &[
    ("james", "US_James", "American man, low and calm"),
    ("emma", "US_Emma", "American woman, clear and friendly"),
    ("george", "UK_George", "British man, measured"),
    ("charlotte", "A young British woman with a bright, clear, friendly voice.", "British woman, bright and clear"),
];

fn expressive_names() -> String {
    EXPRESSIVE_VOICES.iter().map(|(name, ..)| *name).collect::<Vec<_>>().join(", ")
}

/// Sounds that can be written in the text: (what the model reads, other ways to write it).
pub const VOICE_TAGS: &[(&str, &[&str])] = &[
    ("Laughter", &["laugh", "laughs", "laughing", "chuckle", "chuckles"]),
    ("Sigh", &["sighs", "sighing"]),
    ("Breathing", &["breath", "breathe", "breathes", "inhale", "inhales"]),
    ("Cough", &["coughs"]),
    ("Uhm", &["um", "uh", "hesitates"]),
    ("Surprise-oh", &["oh", "gasp", "gasps"]),
];

// The languages the expressive voice speaks.
const EXPRESSIVE_LANGUAGES: &[&str] = &["en", "zh", "de", "es", "fr", "ja", "ko"];

// The text with its tags the way the model reads them, the same text without tags (for word times and for the other
// engines), and the tags nothing can say (left out). Only [one or two words] in square brackets are tags.
fn read_tags(text: &str) -> (String, String, Vec<String>) {
    let mut unknown = Vec::new();
    let tidy = |text: String| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let tag = pattern(r"\[([A-Za-z][A-Za-z -]{0,30})\]");
    let tagged = tag.replace_all(text, |found: &fancy_regex::Captures| {
        let name = found[1].to_lowercase();
        match VOICE_TAGS.iter().find(|(tag, others)| tag.to_lowercase() == name || others.contains(&name.as_str())) {
            Some((tag, _)) => format!("[{tag}]"),
            None => {
                unknown.push(found[0].to_string());
                String::new()
            }
        }
    });
    let plain = tidy(tag.replace_all(text, "").into_owned());
    (tidy(tagged.into_owned()), plain, unknown)
}

// The language of a text by its script (the Latin alphabet: English, unless --language says otherwise).
fn script_language(text: &str) -> &'static str {
    let scripts: Vec<&str> = text.chars().filter(|c| c.is_alphabetic() && !is_latin_letter(*c)).map(script_name).collect();
    if scripts.len() * 2 <= text.chars().filter(|c| c.is_alphabetic()).count() {
        return "en";
    }
    if scripts.contains(&"Japanese") {
        "ja"
    } else if scripts.contains(&"Korean") {
        "ko"
    } else if scripts.contains(&"Chinese") {
        "zh"
    } else {
        "" // a script it cannot speak
    }
}

// The voice print of a named or described voice: made the first time (about 10 s), then kept.
fn voice_print(voice: &str) -> Result<std::path::PathBuf> {
    use sha2::Digest;
    let named = EXPRESSIVE_VOICES.iter().find(|(name, ..)| *name == voice);
    let name = if named.is_some() { voice.to_string() } else { hex::encode(&sha2::Sha256::digest(voice.trim().to_lowercase().as_bytes())[..8]) };
    let print = require_model("expressive")?.join("voices").join(format!("{name}.safetensors"));
    if print.exists() {
        return Ok(print);
    }
    with_temp_dir(|folder| {
        let (sample, made) = (file_in(folder, "sample.wav"), file_in(folder, "print.safetensors"));
        let text = "The harbor is quiet this evening, and the last boats are coming home. I have walked this road since I was young, and it still surprises me. Some things change slowly, and some things never change at all.";
        let mut args = strings!["--text", text, "--out", sample, "--request-option", "language=en", "--request-option"];
        let source = named.map_or(voice.trim(), |(_, source, _)| source);
        let task = if source.contains(' ') {
            args.push(format!("instruct={source}"));
            "vdes"
        } else {
            args.extend(strings![format!("voice_id={source}"), "--request-option", "template_name=ip"]);
            "tts"
        };
        run_audio_engine("expressive", "ming3_tts", task, &args)?;
        // Cloning a few words from the sample writes down its voice print.
        let words = strings![
            "--text", "Good evening.", "--voice-ref", sample, "--out", file_in(folder, "words.wav"), "--request-option", "language=en",
            "--request-option", format!("export_speaker_embedding_file={made}")
        ];
        run_audio_engine("expressive", "ming3_tts", "clon", &words)?;
        let voices = print.parent().context("no folder")?;
        std::fs::create_dir_all(voices)?;
        // Copied aside, then renamed: another joEdit making the same voice never reads half a file.
        let part = voices.join(format!(".{name}-{}", random_id(6)));
        std::fs::copy(&made, &part)?;
        std::fs::rename(&part, &print)?;
        Ok(())
    })?;
    Ok(print)
}

// How long speaking a text may take, in seconds: a slow voice, with time for every tag. Longer means the voice ran on
// after the words (a laugh that never ends).
fn longest(untagged: &str, tags: usize, language: &str) -> f64 {
    let speech = if matches!(language, "zh" | "ja" | "ko") { untagged.chars().count() as f64 * 0.4 } else { untagged.split_whitespace().count() as f64 * 0.7 };
    speech + tags as f64 * 3.0 + 3.0
}

// How much of a text is heard in a recording of it (0..1), and what was heard. None without the whisper model, or in a
// script where one sound is written many ways.
fn words_heard(speech: &str, text: &str, language: &str) -> Result<Option<(f64, String)>> {
    if !is_model_installed("whisper") || matches!(language, "zh" | "ja" | "ko") {
        return Ok(None);
    }
    let heard_file = format!("{speech}.json");
    crate::areas::listen::transcribe(speech, &heard_file, "base", language)?;
    let heard = read_json_as::<crate::areas::listen::Transcript>(&heard_file)?.text; // whole, not shortened as in the answer
    // Letters, not words, so "joEdit" heard as "Joe Edit" still counts.
    Ok(Some((strsim::normalized_levenshtein(&plain(text), &plain(&heard)), heard.trim().to_string())))
}

// Speak text (with its tags; untagged: without) with the expressive voice into a .wav at the level of the Kokoro voices,
// so lines of both, and quiet and loud moods, sit together in a mix. The voice now and then skips words or runs on, so
// each take is checked, and more are made with the next seeds. Answers the seed of the take, and the warnings.
fn expressive_speak(text: &str, untagged: &str, output: &str, voice: &str, language: &str, options: &SpeakOptions) -> Result<(f64, Vec<String>)> {
    let print = voice_print(voice)?;
    let first = options.seed.unwrap_or(1.0);
    let longest = longest(untagged, text.matches('[').count(), language);
    with_temp_dir(|folder| {
        // A take that runs on is stopped soon after the longest it may be (12.5 tokens are a second of speech).
        let most = ((longest + 1.0) * 12.5).ceil();
        let mut args = strings!["--text", text, "--request-option", format!("language={language}"), "--request-option", format!("speaker_embedding_file={}", path_string(&print)), "--request-option", format!("max_tokens={most}")];
        // Without direction, most laughs run on (4 of 6 takes; with it 1 of 12), so a laugh always gets some.
        let style = options.style.as_deref().map(str::trim).filter(|s| !s.is_empty()).or(text.contains("[Laughter]").then_some("amused, warm"));
        if let Some(style) = style {
            args.extend(strings!["--request-option", "template_name=freeform", "--request-option", format!("instruct={style}")]);
        }
        let mut best: Option<(f64, String, String, f64)> = None; // how much was heard, what, the take, its seed
        let mut warnings = Vec::new();
        let mut heard_takes = 0;
        for seed in (0..5).map(|n| first + f64::from(n)) {
            let take = file_in(folder, &format!("take-{seed}.wav"));
            let note = run_audio_engine("expressive", "ming3_tts", "tts", &[args.clone(), strings!["--seed", seed, "--out", take]].concat())?;
            if warnings.is_empty() {
                warnings.extend(note);
            }
            if probe(&take)?.duration() > longest {
                continue;
            }
            let (heard, words) = words_heard(&take, untagged, language)?.unwrap_or((1.0, String::new()));
            if best.as_ref().is_none_or(|(most, ..)| heard > *most) {
                best = Some((heard, words, take, seed));
            }
            heard_takes += 1;
            if heard >= 0.9 || heard_takes == 3 {
                break;
            }
        }
        let Some((heard, words, take, seed)) = best else {
            bail!("The voice ran on after the words in 5 takes. Try another --seed, or leave out the tag and ask for it in --style (\"laughing\").");
        };
        if heard < 0.8 {
            warnings.push(format!("Listening back, this was heard: \"{words}\". If words are wrong, try another --seed or spell them as they sound."));
        }
        let level = file_in(folder, "level.wav");
        crate::areas::sound::normalize_to(&take, &level, -20.0, -3.0)?;
        ffmpeg(&strings!["-i", level, "-af", format!("atempo={}", options.speed.unwrap_or(1.0)), output])?;
        Ok((seed, warnings))
    })
}

// The plain voices can speak here.
fn kokoro_here() -> bool {
    is_model_installed("kokoro") && require_add_on("onnxruntime").is_ok()
}

/// Can `speak` run here: { installed, engine (the best one here), install, expressive, secondsPerItem (its last line) }.
pub fn can_generate() -> Value {
    let expressive = require_audio_model("expressive").is_ok();
    json!({
        "installed": expressive || kokoro_here(),
        "engine": if expressive { "expressive" } else { "kokoro" },
        "install": format!("{CLI} install {}", if audio_engine_here().is_ok() { "expressive" } else { "kokoro" }),
        "expressive": expressive,
        "secondsPerItem": if expressive { seconds_last_time("voice expressive") } else { Value::Null },
    })
}

// One of the expressive voices, or a description of one ("an elderly British man, deep and slow").
fn is_expressive_voice(name: &str) -> bool {
    voice(name).is_none() && (name.contains(' ') || EXPRESSIVE_VOICES.iter().any(|(n, ..)| *n == name))
}

/// Who speaks a text with these options: the engine, the voice (None: the engine's own first one), and a warning when
/// not all of it can be done here. "auto" is a plain voice (Kokoro) for plain text and the expressive one for what only
/// it can do; with one of the two installed, that one speaks. Fails when there is no such engine or voice.
pub fn choose_engine(text: &str, options: &SpeakOptions) -> Result<(&'static str, Option<String>, Option<String>)> {
    let name = options.voice.as_deref().map(str::trim).filter(|name| !name.is_empty());
    let chosen = name.map(str::to_string);
    let plain = name.is_some_and(|name| voice(name).is_some());
    let style = options.style.as_deref().filter(|style| !style.trim().is_empty());
    let no_direction = |engine: &str| style.map(|_| format!("{engine} takes no direction: the style was left out. Use an expressive voice ({}).", expressive_names()));
    match options.engine.as_deref().unwrap_or("auto") {
        "say" => return Ok(("say", chosen, no_direction("The say engine"))),
        "kokoro" if name.is_none() || plain => return Ok(("kokoro", chosen, no_direction("The kokoro engine"))),
        "kokoro" => bail!("Unknown voice \"{}\". See: {CLI} voice voices", name.unwrap_or_default()),
        "expressive" if name.is_none_or(is_expressive_voice) => return Ok(("expressive", chosen, None)),
        "expressive" => bail!("\"{}\" is not an expressive voice. Voices: {}, or describe one: --voice \"an elderly British man, deep and slow\".", name.unwrap_or_default(), expressive_names()),
        "auto" => {}
        other => bail!("Unknown engine \"{other}\". Engines: auto (the default), kokoro, expressive, say (macOS)."),
    }
    if let Some(name) = name.filter(|_| plain) {
        return Ok(("kokoro", chosen.clone(), no_direction(&format!("{name} is a Kokoro voice, which"))));
    }
    if let Some(name) = name.filter(|name| !is_expressive_voice(name)) {
        bail!("Unknown voice \"{name}\". See: {CLI} voice voices");
    }
    let (tagged, _, _) = read_tags(text);
    let needs_expressive = name.is_some() || style.is_some() || options.language.is_some() || VOICE_TAGS.iter().any(|(tag, _)| tagged.contains(&format!("[{tag}]"))) || script_language(text) != "en";
    let expressive_here = require_audio_model("expressive").is_ok();
    if expressive_here && (needs_expressive || !kokoro_here()) {
        return Ok(("expressive", chosen, None));
    }
    if !needs_expressive {
        return Ok(("kokoro", None, None));
    }
    let missing = audio_engine_here().err().map_or_else(|| format!("add it with: {CLI} install expressive"), |error| format!("{error:#}"));
    Ok(("kokoro", None, Some(format!("Spoken by the plain Kokoro voice, without direction or tags: the expressive voice is not here ({missing})."))))
}

/// Speak text into a sound file. Answers { engine, ... }.
/// Any sound format works for the output (.wav, .mp3, …).
pub fn speak(output: &str, text: &str, options: &SpeakOptions) -> Result<Answer> {
    if text.trim().is_empty() {
        bail!("Give the words to say with --text (or --file script.txt).");
    }
    let speed = options.speed.unwrap_or(1.0);
    if !(0.5..=2.0).contains(&speed) {
        bail!("--speed must be between 0.5 (slower) and 2 (faster), got {}.", json_text(&speed));
    }
    let mut warnings = Vec::new();
    let (engine, voice_name, warning) = choose_engine(text, options)?;
    warnings.extend(warning);
    let (tagged, untagged, unknown) = read_tags(text);
    if !unknown.is_empty() {
        let tags: Vec<String> = VOICE_TAGS.iter().map(|(tag, _)| format!("[{tag}]")).collect();
        warnings.push(format!("Left out {}: no voice can say it. Tags: {}. Put a mood in --style and a sound effect in sound generate.", unknown.join(" "), tags.join(" ")));
    }
    let started = std::time::Instant::now();
    with_temp_dir(|folder| {
        let raw = file_in(folder, if engine == "say" { "speech.aiff" } else { "speech.wav" });
        let mut result = Answer::new();
        result.insert("engine".into(), json!(engine));
        let (spoken, more, language) = match engine {
            "say" => {
                if !has_program("say") {
                    bail!("The say engine is only on macOS. Use the kokoro engine (the default).");
                }
                let (spoken, warnings) = speakable(&untagged, "say", false)?;
                let mut args = Vec::new();
                if let Some(voice) = &voice_name {
                    args.extend(strings!["-v", voice]);
                }
                args.extend(strings!["-r", js_round(180.0 * speed), "-o", raw, spoken]);
                run("say", &args)?;
                result.insert("voice".into(), json!(voice_name.as_deref().unwrap_or("default")));
                (spoken, warnings, "") // the say voice's language is found by listening
            }
            "expressive" => {
                require_audio_model("expressive")?;
                let name = voice_name.as_deref().unwrap_or("james");
                let language = options.language.as_deref().unwrap_or_else(|| script_language(&untagged));
                let Some(language) = EXPRESSIVE_LANGUAGES.iter().find(|l| **l == language) else {
                    bail!("The expressive voice speaks {}. Kokoro also speaks Italian and Portuguese; on macOS, --engine say speaks many more.", EXPRESSIVE_LANGUAGES.join(", "));
                };
                let (words, mut warnings) = speakable(&tagged, name, false)?;
                let (seed, more) = expressive_speak(&words, &untagged, &raw, name, language, options)?;
                warnings.extend(more);
                remember_seconds("voice expressive", started.elapsed().as_secs_f64());
                result.insert("voice".into(), json!(name));
                result.insert("language".into(), json!(language));
                result.insert("seed".into(), json!(seed));
                if let Some(style) = &options.style {
                    result.insert("style".into(), json!(style));
                }
                (untagged.clone(), warnings, *language)
            }
            _ => {
                let voice_name = voice_name.as_deref().unwrap_or("af_heart");
                let (spoken, warnings) = speakable(&untagged, voice_name, true)?;
                let speech = kokoro_speak(&spoken, voice_name, speed)?;
                crate::areas::sound::write_wav(&raw, std::slice::from_ref(&speech), 24000)?;
                result.insert("voice".into(), json!(voice_name));
                (spoken, warnings, language(voice_name))
            }
        };
        warnings.extend(more);
        if let Some(words) = &options.words {
            result.insert("words".into(), json!(word_times(&raw, &spoken, language, words)?));
        }
        ffmpeg(&strings!["-i", raw, output])?;
        result.insert("duration".into(), json!(round(probe(output)?.duration())));
        if engine == "expressive" {
            result.insert("seconds".into(), json!(round_to(started.elapsed().as_secs_f64(), 1)));
        }
        if !warnings.is_empty() {
            result.insert("warnings".into(), json!(warnings));
        }
        Ok(result)
    })
}

/// The Kokoro, expressive and macOS say voices, and the tags. Answers { kokoro, expressive, tags, say }.
pub fn voices() -> Result<Answer> {
    let kokoro: Vec<Value> = VOICES.iter().map(|(name, description)| json!({ "name": name, "description": description })).collect();
    let mut say = Vec::new();
    if has_program("say") {
        // Lines look like: "Daniel              en_GB    # Hello! My name is Daniel."
        let spaces = pattern(r"\s{2,}");
        for line in run("say", &["-v", "?"])?.trim().split('\n') {
            let line = line.split('#').next().unwrap_or("").trim();
            say.push(spaces.replace_all(line, " ").into_owned());
        }
    }
    let expressive: Vec<Value> = EXPRESSIVE_VOICES.iter().map(|(name, _, description)| json!({ "name": name, "description": description })).collect();
    let tags: Vec<String> = VOICE_TAGS.iter().map(|(tag, _)| format!("[{tag}]")).collect();
    answer(json!({ "kokoro": kokoro, "expressive": expressive, "tags": tags, "say": say }))
}

// Stop with the message unless --consent says who agreed.
fn require_consent(consent: &str, message: &str) -> Result<()> {
    if consent.trim().chars().count() < 10 {
        bail!("{message}");
    }
    Ok(())
}

/// Speak text in the voice of a sample (the clone model: Chatterbox). consent: who agreed, and when (required).
/// emotion and pace: 0..1 (default 0.5). Answers { duration, device, seconds, loadSeconds?, consentFile, ... }
/// (bench reads seconds and loadSeconds).
/// The consent is saved next to the output and in its metadata, and the speech carries the Perth watermark.
pub fn clone(output: &str, sample: &str, text: &str, consent: &str, emotion: f64, pace: f64) -> Result<Answer> {
    use std::io::Write;
    require_file(sample)?;
    require_consent(
        consent,
        "Cloning a voice needs --consent \"...\" : who the voice belongs to and that they agreed, e.g. --consent \"Sam Lee agreed on 2026-11-18 to use their voice for the product video\".",
    )?;
    if text.trim().is_empty() {
        bail!("Give the words to say with --text (or --file script.txt).");
    }
    for (name, value) in [("emotion", emotion), ("pace", pace)] {
        if !(0.0..=1.0).contains(&value) {
            bail!("--{name} must be between 0 and 1, got {}.", json_text(&value));
        }
    }
    // The sample: speech of 5-20 seconds works best; under 2 seconds there is too little of the voice.
    let sample_info = probe(sample)?;
    if sample_info.audio().is_none() {
        bail!("The voice sample \"{sample}\" has no sound.");
    }
    let length = sample_info.duration();
    if length < 2.0 {
        bail!("The voice sample is {} s long: give 5-20 seconds of clear speech.", round(length));
    }
    require_model("clone")?;
    let started = std::time::Instant::now();
    let models = clone_models()?;
    let load_seconds = started.elapsed().as_secs_f64();
    let started = std::time::Instant::now();
    let (speech, cut_short) = chatterbox(&models, &mono_samples(sample, 24000, 0.0, None)?, text, emotion as f32, pace as f32)?;
    with_temp_dir(|folder| {
        let raw = file_in(folder, "speech.wav");
        crate::areas::sound::write_wav(&raw, &[speech], 24000)?;
        let marked = file_in(folder, "marked.wav");
        crate::areas::sound::write_wav(&marked, &[watermark(&models, &raw)?], WATERMARK_RATE)?;
        let comment = format!("comment=AI voice clone (Chatterbox, watermarked). Consent: {consent}");
        ffmpeg(&strings!["-i", marked, "-ar", "24000", "-metadata", comment, output])
    })?;
    let consent_file = write_consent(output, "voice clone", consent, &[("voice sample", sample)], "watermarked by Chatterbox/Perth")?;
    std::fs::OpenOptions::new().append(true).open(&consent_file)?.write_all(format!("text: {text}\n").as_bytes())?;
    let mut result = Answer::new();
    result.insert("duration".into(), json!(round(probe(output)?.duration())));
    result.insert("device".into(), json!("cpu"));
    result.insert("seconds".into(), json!(round_to(started.elapsed().as_secs_f64(), 1)));
    // Only when the models were loaded by this command (they stay loaded for the rest of a run, e.g. a movie).
    if load_seconds >= 0.1 {
        result.insert("loadSeconds".into(), json!(round_to(load_seconds, 1)));
    }
    result.insert("consentFile".into(), json!(consent_file));
    if length > 30.0 {
        result.insert("note".into(), json!(format!("The sample is {} s long; 5-20 seconds of clear speech works best.", round(length))));
    }
    if cut_short {
        result.insert("warnings".into(), json!([format!("The speech stopped at {} s, the most one clone says: clone a long script in parts.", MOST_SPEECH_TOKENS / 25)]));
    }
    Ok(result)
}

// ---------- A photo that talks (the talk model on the audio engine) ----------
// Ampixa TalkingHead: it hears the speech, moves the face (mouth, eyes, head) and puts it back into the photo, at 25
// frames a second. joEdit asks for the consent of the person pictured, like voice clone does.

/// How the person looks while talking. emotion: one of TALK_EMOTIONS (default: from the voice). motion: how much the
/// head moves, 1 = natural, 0 = still. seed: the same seed gives the same movement again.
#[derive(Debug, Clone, Default)]
pub struct TalkOptions {
    pub emotion: Option<String>,
    pub motion: Option<f64>,
    pub seed: Option<f64>,
}

pub const TALK_EMOTIONS: &[&str] = &["neutral", "happy", "sad", "angry", "surprise", "fear", "disgust", "contempt"];
const TALK_FPS: f64 = 25.0;

/// Can `talk` run here: { installed, engine, install, secondsPerItem (per second of speech, from the last run here) }.
pub fn can_talk() -> Value {
    let installed = require_audio_model("talk").is_ok();
    json!({ "installed": installed, "engine": "talk", "install": format!("{CLI} install talk"), "secondsPerItem": seconds_last_time("talk per second of speech") })
}

/// Make the face in a photo speak a voice recording. consent: who is pictured and that they agreed (required).
/// The picture keeps its framing (at most 1920 pixels on its long side); the sound is the recording itself.
/// Answers { duration, width, height, seed, seconds, consentFile }.
pub fn talk(photo: &str, speech: &str, output: &str, consent: &str, options: &TalkOptions) -> Result<Answer> {
    require_file(photo)?;
    require_file(speech)?;
    require_consent(
        consent,
        "Making a person talk needs --consent \"...\" : who is pictured and that they agreed (or that no real person is pictured), e.g. --consent \"Sam Lee agreed on 2026-11-18 to speak in the product video\".",
    )?;
    if !takes_audio(output) {
        bail!("The output is a video with sound: name it .mp4, .mov or .webm.");
    }
    if let Some(emotion) = options.emotion.as_deref().filter(|e| !TALK_EMOTIONS.contains(e)) {
        bail!("Unknown emotion \"{emotion}\". Emotions: {}", TALK_EMOTIONS.join(", "));
    }
    let motion = options.motion.unwrap_or(1.0);
    if !(0.0..=2.0).contains(&motion) {
        bail!("--motion is 0 (the head stays still) to 2 (a lot), 1 = natural.");
    }
    let info = probe(speech)?;
    if info.audio().is_none() {
        bail!("\"{speech}\" has no sound to speak.");
    }
    let duration = info.duration();
    require_audio_model("talk")?;
    let seed = options.seed.map_or_else(|| (random_u64() % 1_000_000) as f64, f64::floor);
    let started = std::time::Instant::now();
    let (width, height) = with_temp_dir(|folder| {
        // The photo upright, with even sides of at most 1920 pixels (the engine's own limit), and the speech as the
        // engine hears it (16,000 per second, mono).
        let picture = open_picture(photo)?;
        let scale = (1920.0 / f64::from(picture.width().max(picture.height()))).min(1.0);
        let side = |length: u32| even(f64::from(length) * scale);
        let (width, height) = (side(picture.width()), side(picture.height()));
        let still = file_in(folder, "photo.png");
        let picture = image::imageops::resize(&picture, width, height, image::imageops::FilterType::Lanczos3);
        image::DynamicImage::ImageRgba8(picture).to_rgb8().save(&still)?;
        let heard = file_in(folder, "speech.wav");
        ffmpeg(&strings!["-i", speech, "-vn", "-ac", "1", "-ar", "16000", heard])?;

        let mut args = strings![
            "--mode", "streaming", "--audio", heard, "--request-option", format!("reference_image_file={still}"),
            "--request-option", format!("head_motion={motion}"), "--request-option", format!("seed={seed}")
        ];
        if let Some(emotion) = &options.emotion {
            args.extend(strings!["--request-option", format!("emotion={emotion}")]);
        }
        // In the output's own format, so the finished file is a copy of it: a .webm holds other codecs than a .mp4.
        let made = file_in(folder, &format!("talk.{}", extension(output)));
        // On the GPU; when that fails for another reason than the photo, once more on the processor.
        talk_frames(&args, folder, &made, speech, width, height, duration, "")
            .or_else(|error| if error.to_string().contains("face") { Err(error) } else { talk_frames(&args, folder, &made, speech, width, height, duration, "cpu") })?;
        ffmpeg(&strings!["-i", made, "-map", "0", "-c", "copy", "-metadata", format!("comment=AI talking photo (TalkingHead). Consent: {consent}"), output])
            .map(|()| (width, height))
    })?;
    let seconds = started.elapsed().as_secs_f64();
    remember_seconds("talk per second of speech", seconds / duration.max(0.1));
    let consent_file = write_consent(output, "talking photo", consent, &[("photo", photo), ("voice", speech)], "made by TalkingHead")?;
    answer(json!({ "duration": round(probe(output)?.duration()), "width": width, "height": height, "seed": seed, "seconds": round_to(seconds, 1), "consentFile": consent_file }))
}

// Run the engine and encode its frames as they come: it writes each one as a raw picture file (7 MB at 1920 pixels),
// which is deleted once encoded, so a long speech fills neither the memory nor the disk.
#[allow(clippy::too_many_arguments)]
fn talk_frames(args: &[String], folder: &std::path::Path, output: &str, speech: &str, width: u32, height: u32, duration: f64, backend: &str) -> Result<()> {
    let frames = folder.join(format!("frames{backend}"));
    std::fs::create_dir_all(&frames)?;
    let (messages, stderr) = Messages::new()?;
    let mut command = audio_engine("talk", "talkinghead", "gen", backend)?;
    let mut engine = spawn_safely(command.args(args).arg("--out-dir").arg(&frames).stdout(std::process::Stdio::null()).stderr(stderr))?;
    let total = js_round(duration * TALK_FPS);
    let encoded = (|| -> Result<usize> {
        let mut video = write_video(output, &VideoOptions { width, height, fps: TALK_FPS, audio: Some(speech.to_string()), audio_end: Some(duration), ..Default::default() })?;
        let file = |n: usize| frames.join(format!("talkinghead_video_{n:06}.rgb"));
        let mut n = 0;
        loop {
            let ended = engine.try_wait()?;
            // A frame is complete once the next one is there (or the engine has ended).
            while file(n).exists() && (ended.is_some() || file(n + 1).exists()) {
                let rgb = std::fs::read(file(n))?;
                if rgb.len() != width as usize * height as usize * 3 {
                    bail!("The audio engine made a frame of another size than the photo.");
                }
                video.write(&rgb.chunks_exact(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect::<Vec<u8>>())?;
                std::fs::remove_file(file(n))?;
                n += 1;
                job_progress(&format!("talking photo: frame {n} of {total}"));
            }
            match ended {
                Some(status) if status.success() && n > 0 => return video.finish().map(|()| n),
                Some(_) => bail!("{}", audio_engine_error(&messages.read())),
                None => std::thread::sleep(std::time::Duration::from_millis(20)),
            }
        }
    })();
    if let Err(error) = encoded {
        let _ = engine.kill();
        let _ = engine.wait();
        let _ = std::fs::remove_dir_all(&frames);
        if error.to_string().contains("no usable face") {
            bail!("No face was found in the photo. Use one person looking at the camera, the face large and not covered, the mouth closed.");
        }
        bail!("The talking photo failed: {error:#}");
    }
    Ok(())
}

// Keep who agreed next to a made file (<output>.consent.txt): what it was made from, with each file's fingerprint.
fn write_consent(output: &str, what: &str, consent: &str, sources: &[(&str, &str)], made: &str) -> Result<String> {
    let name = |path: &str| std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut record = strings![format!("joEdit {what} record"), format!("date: {}", iso_now()), format!("consent: {consent}")];
    for (label, file) in sources {
        record.push(format!("{label}: {} (sha256 {})", name(file), sha256_of(std::path::Path::new(file))?));
    }
    // The command line hands a command a temporary output name (".joedit-k3x9q2-clone.wav") that becomes the real
    // name when it worked: the record names the real file.
    record.push(format!("output: {} ({made})", name(&final_output(output))));
    let file = format!("{output}.consent.txt");
    std::fs::write(&file, record.join("\n") + "\n")?;
    Ok(file)
}

// ---------- Voice cloning: Chatterbox in ONNX Runtime ----------
// Chatterbox (Resemble AI, MIT) as onnx-community exported it, run the way chatterbox-tts 0.1.7 runs it:
// 1. speech_encoder hears the sample (24 kHz): the voice for the language model, the sample's own speech tokens,
//    and the speaker's fingerprint and sound for the decoder.
// 2. embed_tokens + language_model write speech tokens (25 per second) for the text, one at a time. Each step is
//    run twice in one batch, with and without the text, and the difference is pushed further ("classifier-free
//    guidance"; --pace is how far). --emotion goes in as Chatterbox's exaggeration.
// 3. conditional_decoder turns the speech tokens into 24 kHz sound in the sample's voice.
// 4. Perth (watermark model) hides an inaudible watermark in it, as Chatterbox does.

// The speech tokens that start and end the speech.
const START_SPEECH: i64 = 6561;
const STOP_SPEECH: i64 = 6562;
// The most speech tokens one clone writes (40 seconds), like Chatterbox.
const MOST_SPEECH_TOKENS: usize = 1000;
// The language model's memory: 30 layers of 16 heads of 64 numbers; 1024 numbers per token.
const LAYERS: usize = 30;
const HEADS: usize = 16;
const HEAD_SIZE: usize = 64;
const WIDTH: usize = 1024;
// Where embed_tokens.onnx_data keeps text_pos_emb.weight (2050 positions x 1024 numbers) at the pinned revision,
// and the file's size, to know it is that file.
const TEXT_POSITIONS_AT: u64 = 36_450_304;
const TEXT_POSITIONS: usize = 2050;
const EMBED_DATA_SIZE: u64 = 61_640_704;
// Perth works at 32 kHz.
const WATERMARK_RATE: u32 = 32000;

type Model = std::sync::Arc<std::sync::Mutex<ort::session::Session>>;

// The models of clone, loaded once per run.
struct CloneModels {
    tokenizer: std::sync::Arc<tokenizers::Tokenizer>,
    encoder: Model,
    embed: Model,
    language: Model,
    decoder: Model,
    watermark: Model,
}

fn clone_models() -> Result<CloneModels> {
    let tokenizer = load_model("clone-tokenizer", || {
        tokenizers::Tokenizer::from_file(require_model("clone")?.join("tokenizer.json")).map_err(|e| anyhow!("Could not read the clone tokenizer: {e}"))
    })?;
    Ok(CloneModels {
        tokenizer,
        encoder: onnx_model("clone", "onnx/speech_encoder.onnx")?,
        embed: onnx_model("clone", "onnx/embed_tokens.onnx")?,
        language: onnx_model("clone", "onnx/language_model.onnx")?,
        decoder: clone_decoder()?,
        watermark: onnx_model("watermark", "perth_embed.onnx")?,
    })
}

// The decoder, run in ONNX Runtime's parallel mode: in the usual (sequential) mode, the ONNX Runtime joEdit has
// (1.31) takes about 30 s to plan the memory of this 24,000-step model before it can run; this way, 3.
fn clone_decoder() -> Result<Model> {
    use ort::session::{Session, builder::AutoDevicePolicy};
    let file = require_model("clone")?.join("onnx").join("conditional_decoder.onnx");
    load_model("clone:decoder", || {
        let session = Session::builder(&onnx_environment()?)
            .map_err(|e| anyhow!("{e}"))?
            .with_auto_device(AutoDevicePolicy::PreferCPU)
            .map_err(|e| anyhow!("{e}"))?
            .with_parallel_execution(true)
            .map_err(|e| anyhow!("{e}"))?
            .commit_from_file(&file)
            .map_err(|e| anyhow!("Could not load {}: {e}", file.display()))?;
        Ok(std::sync::Mutex::new(session))
    })
}

// The text the way Chatterbox cleans it (its punc_norm): a capital first letter, single spaces, plain punctuation,
// and a full stop at the end when there is no ending mark.
fn clone_text(text: &str) -> String {
    let mut text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some(first) = text.chars().next().filter(|c| c.is_lowercase()) {
        text = first.to_uppercase().chain(text.chars().skip(1)).collect();
    }
    for (old, new) in [("...", ", "), ("…", ", "), (":", ","), (" - ", ", "), (";", ", "), ("—", "-"), ("–", "-"), (" ,", ","), ("“", "\""), ("”", "\""), ("‘", "'"), ("’", "'")] {
        text = text.replace(old, new);
    }
    let mut text = text.trim_end().to_string();
    if !text.ends_with(['.', '!', '?', '-', ',']) {
        text.push('.');
    }
    text
}

// Quick random numbers for picking speech tokens (a fresh seed every run, like Chatterbox).
struct Random(u64);

impl Random {
    // A number from 0 to 1 (xorshift64*).
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 40) as f32 / (1u64 << 24) as f32
    }
}

// The next speech token from the language model's scores, as Chatterbox picks it: scores of tokens already said are
// lowered (repetition penalty 1.2), then one is drawn at temperature 0.8 from those at least 5% as likely as the
// likeliest (min_p 0.05).
fn pick_token(scores: &mut [f32], said: &std::collections::HashSet<i64>, random: &mut Random) -> i64 {
    for &token in said {
        let score = &mut scores[token as usize];
        *score = if *score < 0.0 { *score * 1.2 } else { *score / 1.2 };
    }
    let best = scores.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let mut chances: Vec<f32> = scores.iter().map(|&s| ((s - best) / 0.8).exp()).collect();
    for chance in chances.iter_mut().filter(|c| **c < 0.05) {
        *chance = 0.0;
    }
    let mut left = random.next() * chances.iter().sum::<f32>();
    for (token, &chance) in chances.iter().enumerate() {
        left -= chance;
        if left <= 0.0 && chance > 0.0 {
            return token as i64;
        }
    }
    scores.iter().enumerate().fold((0, f32::NEG_INFINITY), |b, (t, &s)| if s > b.1 { (t, s) } else { b }).0 as i64
}

// The text's positions alone (text_pos_emb), for the run without the text: Chatterbox zeroes the text's own
// embeddings there and keeps their positions.
fn text_positions(count: usize) -> Result<Vec<f32>> {
    use std::io::{Read, Seek};
    let path = require_model("clone")?.join("onnx/embed_tokens.onnx_data");
    let mut file = std::fs::File::open(&path)?;
    if file.metadata()?.len() != EMBED_DATA_SIZE || count > TEXT_POSITIONS {
        bail!("{} is not the expected file. Add the model again: delete it, then run {CLI} install clone", path.display());
    }
    let mut bytes = vec![0u8; count * WIDTH * 4];
    file.seek(std::io::SeekFrom::Start(TEXT_POSITIONS_AT))?;
    file.read_exact(&mut bytes)?;
    Ok(bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect())
}

// Embeddings for tokens at positions (with the exaggeration). Answers [count x 1024] numbers.
fn embed_tokens(models: &CloneModels, ids: Vec<i64>, positions: Vec<i64>, emotion: f32) -> Result<Vec<f32>> {
    let count = ids.len();
    let inputs = ort::inputs![
        "input_ids" => tensor(&[1, count], ids)?,
        "position_ids" => tensor(&[1, count], positions)?,
        "exaggeration" => tensor(&[1], vec![emotion])?,
    ];
    let mut session = lock(&models.embed);
    let outputs = session.run(inputs)?;
    Ok(outputs["inputs_embeds"].try_extract_tensor::<f32>()?.1.to_vec())
}

/// Chatterbox: the text in the voice of the sample (24 kHz samples). Answers 24 kHz speech, and whether it was cut
/// short at the most speech one clone says.
fn chatterbox(models: &CloneModels, sample: &[f32], text: &str, emotion: f32, pace: f32) -> Result<(Vec<f32>, bool)> {
    // The text's tokens: [EXAGGERATION] [START] text [STOP] [START_SPEECH] [START_SPEECH] (the tokenizer adds the marks).
    let ids: Vec<i64> = models.tokenizer.encode(clone_text(text), true).map_err(|e| anyhow!("{e}"))?.get_ids().iter().map(|&id| i64::from(id)).collect();
    if ids.len() > TEXT_POSITIONS - 2 {
        bail!("The text is too long to clone at once ({} tokens): clone it in parts.", ids.len());
    }
    // Text tokens count their positions from [START] = 0; the marks at or above START_SPEECH sit at position 0.
    let positions: Vec<i64> = ids.iter().enumerate().map(|(at, &id)| if id >= START_SPEECH { 0 } else { at as i64 - 1 }).collect();
    let text_part = embed_tokens(models, ids.clone(), positions.clone(), emotion)?;

    // The sample: the voice for the language model, and the speaker for the decoder.
    let (voice, voice_tokens, speaker, speaker_sound) = {
        let mut session = lock(&models.encoder);
        let outputs = session.run(ort::inputs!["audio_values" => tensor(&[1, sample.len()], sample.to_vec())?])?;
        let voice = outputs["audio_features"].try_extract_tensor::<f32>()?.1.to_vec();
        let voice_tokens = outputs["audio_tokens"].try_extract_tensor::<i64>()?.1.to_vec();
        let speaker = outputs["speaker_embeddings"].try_extract_tensor::<f32>()?.1.to_vec();
        let (shape, sound) = outputs["speaker_features"].try_extract_tensor::<f32>()?;
        (voice, voice_tokens, speaker, (shape[1] as usize, sound.to_vec()))
    };

    // The first input: the voice then the text, once with the text and (for --pace) once without it.
    let guided = pace > 0.0;
    let mut first = [voice.as_slice(), &text_part].concat();
    if guided {
        let mut without_text = text_part.clone();
        let table = text_positions(ids.len())?;
        for (at, (&id, &position)) in ids.iter().zip(&positions).enumerate() {
            if id < START_SPEECH {
                let row = position as usize * WIDTH;
                without_text[at * WIDTH..(at + 1) * WIDTH].copy_from_slice(&table[row..row + WIDTH]);
            }
        }
        first.extend_from_slice(&voice);
        first.extend_from_slice(&without_text);
    }
    let batch = if guided { 2 } else { 1 };
    let mut length = first.len() / batch / WIDTH;
    let mut input = tensor(&[batch, length, WIDTH], first)?;
    // The language model's memory, empty at first.
    let mut memory: Vec<(String, ort::value::DynValue)> = Vec::new();
    for layer in 0..LAYERS {
        for part in ["key", "value"] {
            memory.push((format!("past_key_values.{layer}.{part}"), tensor::<f32>(&[batch, HEADS, 0, HEAD_SIZE], Vec::new())?));
        }
    }

    let mut random = Random(random_u64() | 1);
    let mut said = std::collections::HashSet::from([START_SPEECH]);
    let mut speech_tokens: Vec<i64> = voice_tokens;
    let mut stopped = false;
    for step in 0..MOST_SPEECH_TOKENS {
        let mut inputs: Vec<(std::borrow::Cow<'_, str>, ort::session::SessionInputValue<'_>)> =
            vec![("inputs_embeds".into(), (&input).into()), ("attention_mask".into(), tensor(&[batch, length], vec![1i64; batch * length])?.into())];
        for (name, value) in &memory {
            inputs.push((name.as_str().into(), value.into()));
        }
        let mut scores = {
            let mut session = lock(&models.language);
            let outputs = session.run(inputs)?;
            let (shape, logits) = outputs["logits"].try_extract_tensor::<f32>()?;
            let (rows, vocabulary) = (shape[1] as usize, shape[2] as usize);
            let last = |b: usize| &logits[(b * rows + rows - 1) * vocabulary..(b * rows + rows) * vocabulary];
            let scores: Vec<f32> = if guided { last(0).iter().zip(last(1)).map(|(&with, &without)| with + pace * (with - without)).collect() } else { last(0).to_vec() };
            memory = outputs.into_iter().filter_map(|(name, value)| name.strip_prefix("present").map(|rest| (format!("past_key_values{rest}"), value))).collect();
            scores
        };
        let token = pick_token(&mut scores, &said, &mut random);
        if token == STOP_SPEECH {
            stopped = true;
            break;
        }
        said.insert(token);
        if token < START_SPEECH {
            speech_tokens.push(token);
        }
        let next = embed_tokens(models, vec![token], vec![step as i64 + 1], emotion)?;
        input = tensor(&[batch, 1, WIDTH], next.repeat(batch))?;
        length += 1;
    }

    // The speech tokens (after the sample's own) as sound.
    let mut session = lock(&models.decoder);
    let (frames, sound) = speaker_sound;
    let outputs = session.run(ort::inputs![
        "speech_tokens" => tensor(&[1, speech_tokens.len()], speech_tokens)?,
        "speaker_embeddings" => tensor(&[1, speaker.len()], speaker)?,
        "speaker_features" => tensor(&[1, frames, 80], sound)?,
    ])?;
    Ok((outputs["waveform"].try_extract_tensor::<f32>()?.1.to_vec(), !stopped))
}

// Perth's inaudible watermark on a sound file: answers its samples at 32 kHz.
fn watermark(models: &CloneModels, input: &str) -> Result<Vec<f32>> {
    let sound = mono_samples(input, WATERMARK_RATE, 0.0, None)?;
    let mut session = lock(&models.watermark);
    let outputs = session.run(ort::inputs!["audio" => tensor(&[sound.len()], sound)?])?;
    Ok(outputs["audio_marked"].try_extract_tensor::<f32>()?.1.to_vec())
}

/// How sure Perth is (0..1) that a sound carries its watermark (every voice clone does): about 1 when it does.
pub fn watermark_score(input: &str) -> Result<f64> {
    let detector = onnx_model("watermark", "perth_detect.onnx")?;
    let sound = mono_samples(input, WATERMARK_RATE, 0.0, None)?;
    let mut session = lock(&detector);
    let outputs = session.run(ort::inputs!["audio" => tensor(&[sound.len()], sound)?])?;
    Ok(f64::from(outputs["score"].try_extract_tensor::<f32>()?.1[0]))
}

/// The stems Demucs makes, in the order the model gives them.
pub const STEMS: &[&str] = &["drums", "bass", "other", "vocals"];

// The stems model hears 7.8 s at a time at 44.1 kHz (Demucs' training length), in pieces that overlap by a quarter.
const STEMS_RATE: u32 = 44100;
const PIECE: usize = 343_980;

// Split stereo music (44.1 kHz) into STEMS, each [left, right], the way Demucs does it (apply_model with its
// defaults, no random shift): the song is normalized, cut into 7.8 s pieces that overlap by a quarter, and the
// pieces are blended back with a triangle weight. The last piece is filled out with the music before it.
fn separate(music: &[Vec<f32>]) -> Result<Vec<Vec<Vec<f32>>>> {
    let length = music[0].len();
    let model = onnx_model("stems", "htdemucs_fp16weights.onnx")?;
    let mut session = lock(&model);
    // Normalize by the whole song's mono level (Demucs' separate_tensor).
    let mono = |i: usize| (f64::from(music[0][i]) + f64::from(music[1][i])) / 2.0;
    let mean = (0..length).map(mono).sum::<f64>() / length as f64;
    let spread = ((0..length).map(|i| (mono(i) - mean).powi(2)).sum::<f64>() / (length.max(2) - 1) as f64).sqrt() + 1e-8;
    let (mean, spread) = (mean as f32, spread as f32);
    // The blend weight: rises from the piece's start to its middle, falls to its end.
    let half = PIECE / 2;
    let weight: Vec<f32> = (0..PIECE).map(|i| if i < half { (i + 1) as f32 } else { (PIECE - i) as f32 } / half as f32).collect();
    let mut stems = vec![vec![vec![0f32; length]; 2]; STEMS.len()];
    let mut total = vec![0f32; length];
    let step = PIECE * 3 / 4;
    let pieces = length.div_ceil(step);
    for (n, offset) in (0..length).step_by(step).enumerate() {
        job_progress(&format!("stems: separating piece {} of {pieces}", n + 1));
        // A short last piece is centered in a full one, with the music around it (or silence past the ends).
        let used = PIECE.min(length - offset);
        let before = (PIECE - used) / 2;
        let mut input = vec![0f32; 2 * PIECE];
        for (channel, samples) in music.iter().enumerate() {
            for i in 0..PIECE {
                if let Some(at) = (offset + i).checked_sub(before).filter(|at| *at < length) {
                    input[channel * PIECE + i] = (samples[at] - mean) / spread;
                }
            }
        }
        let tensor = ort::value::Tensor::from_array((vec![1i64, 2, PIECE as i64], input)).map_err(|e| anyhow!("{e}"))?;
        let outputs = session.run(ort::inputs!["mix" => tensor]).map_err(|e| anyhow!("The stems model failed: {e}"))?;
        // stems: 1 x 4 stems x 2 channels x PIECE
        let (_, out) = outputs[0].try_extract_tensor::<f32>().map_err(|e| anyhow!("{e}"))?;
        for (s, stem) in stems.iter_mut().enumerate() {
            for (channel, samples) in stem.iter_mut().enumerate() {
                let from = (s * 2 + channel) * PIECE + before;
                for i in 0..used {
                    samples[offset + i] += weight[i] * out[from + i];
                }
            }
        }
        for i in 0..used {
            total[offset + i] += weight[i];
        }
    }
    for stem in &mut stems {
        for samples in stem.iter_mut() {
            for (sample, total) in samples.iter_mut().zip(&total) {
                *sample = *sample / total * spread + mean;
            }
        }
    }
    Ok(stems)
}

/// Split music into vocals.wav, drums.wav, bass.wav and other.wav (stems model: Demucs v4). only: one stem and the
/// rest ("" = all). model: htdemucs. Answers { folder, stems, device, seconds, loadSeconds }.
/// `only` keeps one stem plus everything else mixed together (e.g. only "vocals" gives vocals.wav and
/// without-vocals.wav: voice isolation and karaoke).
pub fn stems(input: &str, folder: &str, only: &str, model: &str) -> Result<Answer> {
    require_file(input)?;
    if !only.is_empty() && !STEMS.contains(&only) {
        bail!("--only must be one of: vocals, drums, bass, other");
    }
    if model != "htdemucs" {
        bail!("--model must be htdemucs (the one stems model).");
    }
    if probe(input)?.audio().is_none() {
        bail!("\"{input}\" has no sound to split.");
    }
    require_model("stems")?;
    let started = std::time::Instant::now();
    onnx_model("stems", "htdemucs_fp16weights.onnx")?;
    let load_seconds = started.elapsed().as_secs_f64();
    let bytes = run_bytes("ffmpeg", &strings!["-hide_banner", "-loglevel", "error", "-i", input, "-vn", "-af", crate::areas::sound::STEREO, "-ar", STEMS_RATE, "-f", "f32le", "-"])?;
    let mut music = vec![Vec::new(), Vec::new()];
    for frame in bytes.chunks_exact(8) {
        music[0].push(f32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]]));
        music[1].push(f32::from_le_bytes([frame[4], frame[5], frame[6], frame[7]]));
    }
    drop(bytes);
    if music[0].is_empty() {
        bail!("\"{input}\" has no sound to split.");
    }
    let working = std::time::Instant::now();
    let mut separated = separate(&music)?;
    let seconds = working.elapsed().as_secs_f64();
    drop(music);
    // Everything is worked out before anything is written: a job cancelled while separating leaves no files.
    std::fs::create_dir_all(folder)?;
    if !only.is_empty() {
        // The one stem, and the others added together.
        let kept = STEMS.iter().position(|name| *name == only).unwrap_or(0);
        let mut rest = vec![vec![0f32; separated[0][0].len()]; 2];
        for (_, stem) in separated.iter().enumerate().filter(|(s, _)| *s != kept) {
            for (sum, channel) in rest.iter_mut().zip(stem) {
                sum.iter_mut().zip(channel).for_each(|(sum, sample)| *sum += sample);
            }
        }
        separated = vec![separated.swap_remove(kept), rest];
    }
    let names: Vec<String> = if only.is_empty() { STEMS.iter().map(|s| s.to_string()).collect() } else { vec![only.to_string(), format!("without-{only}")] };
    // Stems an earlier split left in the folder go, so every stem there is from this song.
    for stem in STEMS {
        for old in [stem.to_string(), format!("without-{stem}")] {
            if !names.contains(&old) {
                let _ = std::fs::remove_file(file_in(folder, &format!("{old}.wav")));
            }
        }
    }
    for (name, mut stem) in names.iter().zip(separated) {
        // Turned down if it would clip.
        let peak = stem.iter().flatten().fold(0f32, |peak, s| peak.max(s.abs()));
        if peak > 0.99 {
            stem.iter_mut().flatten().for_each(|s| *s *= 0.99 / peak);
        }
        crate::areas::sound::write_wav_16(&file_in(folder, &format!("{name}.wav")), &stem, STEMS_RATE)?;
    }
    answer(json!({ "folder": folder, "stems": names, "device": "cpu", "seconds": round_to(seconds, 1), "loadSeconds": round_to(load_seconds, 1) }))
}

// ---------- Commands ----------

// The text to speak: --file (a text file) or --text.
fn text_flag(a: &Args) -> Result<String> {
    if let Some(file) = a.flag("file") {
        return Ok(std::fs::read_to_string(require_file(file)?)?);
    }
    Ok(a.flag("text").unwrap_or("").to_string())
}

pub fn commands() -> Commands {
    Commands::from([
        (
            "speak",
            Command::new(r#"speak <output.wav> --text "..." [--file script.txt] [--voice af_heart|james|"a description"] [--style "warm, unhurried"] [--speed 1] [--words words.json] [--engine auto|kokoro|expressive|say] [--language en|zh|de|es|fr|ja|ko] [--seed N]  (--style, a described voice and [Laughter] [Sigh] tags need: install expressive)"#, |a| {
                if a.arg(0).is_empty() {
                    bail!("Missing output path.");
                }
                let options = SpeakOptions {
                    voice: a.flag_string("voice"),
                    speed: Some(optional_number_flag(a, "speed", 1.0)?),
                    engine: a.flag_string("engine"),
                    words: a.flag_string("words"),
                    style: a.flag_string("style"),
                    language: a.flag_string("language"),
                    seed: a.number("seed")?,
                };
                speak(a.arg(0), &text_flag(a)?, &options)
            }),
        ),
        ("voices", Command::new("voices  → Kokoro, expressive and macOS say voices, and the tags the expressive one says", |_| voices())),
        (
            "clone",
            Command::new(r#"clone <output.wav> --sample voice.wav --text "..." [--file script.txt] --consent "who agreed, and when" [--emotion 0.5] [--pace 0.5]"#, |a| {
                if a.arg(0).is_empty() {
                    bail!("Missing output path.");
                }
                let Some(sample) = a.flag("sample") else { bail!("Give a voice sample with --sample (5-20 seconds of clear speech).") };
                clone(a.arg(0), sample, &text_flag(a)?, a.flag("consent").unwrap_or(""), optional_number_flag(a, "emotion", 0.5)?, optional_number_flag(a, "pace", 0.5)?)
            }),
        ),
        (
            "stems",
            Command::new("stems <input> <output-folder> [--only vocals|drums|bass|other] [--model htdemucs]  (vocals.wav, drums.wav, bass.wav, other.wav)", |a| {
                let (input, folder) = (a.arg(0), a.arg(1));
                if input.is_empty() || folder.is_empty() {
                    bail!("Give the music file and a folder for the stems.");
                }
                stems(input, folder, a.flag("only").unwrap_or(""), a.flag("model").unwrap_or("htdemucs"))
            }),
        ),
    ])
}
