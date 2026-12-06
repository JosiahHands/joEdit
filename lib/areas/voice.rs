//! Voice: speaks text (the kokoro model via ONNX Runtime, or macOS `say`), clones voices with required consent
//! (clone pack: Chatterbox) and splits music into stems (stems model: Demucs v4 on ONNX Runtime). Movies use it for "voiceover".
//! Kokoro reads sounds (phonemes), which eSpeak NG makes from the text (the pure Rust `espeak-ng` crate).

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

/// How to speak. engine: "kokoro" (default) or "say" (the macOS voice, needs no model).
/// words: also save the time of every word to this words.json (kokoro), for captions.
#[derive(Debug, Clone, Default)]
pub struct SpeakOptions {
    pub voice: Option<String>,
    pub speed: Option<f64>, // 1 = normal, 0.8 = slower, 1.2 = faster
    pub engine: Option<String>,
    pub words: Option<String>,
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
                    "This text is mostly in {script}, which the Kokoro voices cannot speak ({voice} speaks {}). Kokoro speaks English, Spanish, French, Italian and Portuguese. On macOS, --engine say with a voice for that language works (see: {CLI} voice voices).",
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
    let mut session = session.lock().unwrap_or_else(|e| e.into_inner());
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

/// Speak text into a sound file. Answers { engine, ... }.
/// Any sound format works for the output (.wav, .mp3, …).
pub fn speak(output: &str, text: &str, options: &SpeakOptions) -> Result<Answer> {
    if text.trim().is_empty() {
        bail!("Give the words to say with --text (or --file script.txt).");
    }
    let engine = options.engine.as_deref().unwrap_or("kokoro");
    if engine != "kokoro" && engine != "say" {
        bail!("Unknown engine \"{engine}\". Engines: kokoro (the default), say (macOS).");
    }
    let speed = options.speed.unwrap_or(1.0);
    if !(0.5..=2.0).contains(&speed) {
        bail!("--speed must be between 0.5 (slower) and 2 (faster), got {}.", json_text(&speed));
    }
    with_temp_dir(|folder| {
        let raw = file_in(folder, if engine == "say" { "speech.aiff" } else { "speech.wav" });
        let mut result = Answer::new();
        result.insert("engine".into(), json!(engine));
        let (spoken, warnings, language) = if engine == "say" {
            if !has_program("say") {
                bail!("The say engine is only on macOS. Use the kokoro engine (the default).");
            }
            let (spoken, warnings) = speakable(text, "say", false)?;
            let mut args = Vec::new();
            if let Some(voice) = &options.voice {
                args.extend(strings!["-v", voice]);
            }
            args.extend(strings!["-r", js_round(180.0 * speed), "-o", raw, spoken]);
            run("say", &args)?;
            result.insert("voice".into(), json!(options.voice.as_deref().unwrap_or("default")));
            (spoken, warnings, "") // the say voice's language is found by listening
        } else {
            let voice_name = options.voice.as_deref().unwrap_or("af_heart");
            if voice(voice_name).is_none() {
                bail!("Unknown voice \"{voice_name}\". See: {CLI} voice voices");
            }
            let (spoken, warnings) = speakable(text, voice_name, true)?;
            let speech = kokoro_speak(&spoken, voice_name, speed)?;
            crate::areas::sound::write_wav(&raw, std::slice::from_ref(&speech), 24000)?;
            result.insert("voice".into(), json!(voice_name));
            (spoken, warnings, language(voice_name))
        };
        if let Some(words) = &options.words {
            result.insert("words".into(), json!(word_times(&raw, &spoken, language, words)?));
        }
        ffmpeg(&strings!["-i", raw, output])?;
        result.insert("duration".into(), json!(round(probe(output)?.duration())));
        if !warnings.is_empty() {
            result.insert("warnings".into(), json!(warnings));
        }
        Ok(result)
    })
}

/// The Kokoro voices and the macOS say voices. Answers { kokoro, say }.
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
    answer(json!({ "kokoro": kokoro, "say": say }))
}

/// Speak text in the voice of a sample (clone pack). consent: who agreed, and when (required).
/// emotion and pace: 0..1 (default 0.5). Answers the pack's result plus { consentFile }
/// (bench reads seconds, loadSeconds, ramGb, vramGb).
/// The consent is saved next to the output and in its metadata, and Chatterbox watermarks the audio.
pub fn clone(output: &str, sample: &str, text: &str, consent: &str, emotion: f64, pace: f64) -> Result<Answer> {
    use sha2::{Digest, Sha256};
    require_file(sample)?;
    if consent.trim().chars().count() < 10 {
        bail!(
            "Cloning a voice needs --consent \"...\" : who the voice belongs to and that they agreed, e.g. --consent \"Sam Lee agreed on 2026-11-18 to use their voice for the product video\"."
        );
    }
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
    let made = with_temp_dir(|folder| {
        let prepared = file_in(folder, "sample.wav");
        ffmpeg(&strings!["-i", sample, "-ac", "1", "-ar", "24000", prepared])?;
        let raw = file_in(folder, "speech.wav");
        let made = run_pack("clone", &strings![raw, "--sample", prepared, "--text", text, "--emotion", emotion, "--pace", pace])?;
        ffmpeg(&strings!["-i", raw, "-metadata", format!("comment=AI voice clone (Chatterbox, watermarked). Consent: {consent}"), output])?;
        Ok(made)
    })?;
    let name = |path: &str| std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    // The command line hands this command a temporary output name (".joedit-k3x9q2-clone.wav") that becomes the
    // real name when it worked: the record names the real file.
    let output_name = name(&final_output(output));
    let record = [
        "joEdit voice clone record".to_string(),
        format!("date: {}", iso_now()),
        format!("consent: {consent}"),
        format!("voice sample: {} (sha256 {})", name(sample), hex::encode(Sha256::digest(std::fs::read(sample)?))),
        format!("output: {output_name} (watermarked by Chatterbox/Perth)"),
        format!("text: {text}"),
    ]
    .join("\n");
    let consent_file = format!("{output}.consent.txt");
    std::fs::write(&consent_file, record + "\n")?;
    let mut result = answer(made)?;
    result.insert("consentFile".into(), json!(consent_file));
    if length > 30.0 {
        result.insert("note".into(), json!(format!("The sample is {} s long; 5-20 seconds of clear speech works best.", round(length))));
    }
    Ok(result)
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
    let mut session = model.lock().unwrap_or_else(|e| e.into_inner());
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
    let bytes = run_bytes("ffmpeg", &strings!["-hide_banner", "-loglevel", "error", "-i", input, "-vn", "-ac", "2", "-ar", STEMS_RATE, "-f", "f32le", "-"])?;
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
            Command::new(r#"speak <output.wav> --text "..." [--file script.txt] [--voice af_heart] [--speed 1] [--words words.json] [--engine kokoro|say]"#, |a| {
                if a.arg(0).is_empty() {
                    bail!("Missing output path.");
                }
                let options = SpeakOptions {
                    voice: a.flag_string("voice"),
                    speed: Some(optional_number_flag(a, "speed", 1.0)?),
                    engine: Some(a.flag("engine").unwrap_or("kokoro").to_string()),
                    words: a.flag_string("words"),
                };
                speak(a.arg(0), &text_flag(a)?, &options)
            }),
        ),
        ("voices", Command::new("voices  → Kokoro voices and macOS say voices", |_| voices())),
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
