# voice: speech, cloning and stems

`joedit voice <command>`. In a film, a shot's `line` is spoken for you, before its clip is made. How to write and direct a read: `joedit guide prompts` and `sound`.
```
speak <out.wav> --text "..." [--file script.txt] [--voice af_heart] [--speed 1] [--words words.json]
      [--engine auto|kokoro|expressive|say] [--style "warm, unhurried"]
voices                                      → Kokoro voices (with descriptions) and the macOS say voices
clone <out.wav> --sample voice.wav (--text "..." | --file script.txt) --consent "who agreed, and when" [--emotion 0.5] [--pace 0.5]
stems <music> <folder> [--only vocals|drums|bass|other]   → vocals.wav drums.wav bass.wav other.wav
```
- **`--style`** directs the expressive engine the way you'd direct a person: "tired, amused, close to the microphone, slower on the last sentence". Speak each line of a film separately, make two or three with different directions, and keep the one with the
  right thought behind it. `--engine auto` uses the best one installed.
CONFIRM: the expressive engine (install name, languages, `--style` wording and inline tags such as laughter or breaths, speed), and what `auto` picks.
- `speak` with Kokoro (`install kokoro`): natural voices in American and British English, plus Spanish, French, Italian and Portuguese. Good picks: `af_heart` (warm), `am_michael` (warm male), `bm_george` (classic narrator), `af_bella` (lively). `--words` saves the time of every word, ready for `video captions --transcript` (or a `.srt`/`.vtt` file); every word keeps the script's own spelling (names like "joEdit", numbers like "3.0.0"). `--engine say` uses the built-in macOS voices (any language they have). `--speed` is 0.5-2. Emoji are left out (a voice would read their names). Kokoro voices read the Latin alphabet: a few words in another script are left out with a warning, and text mostly in another script (Japanese, Arabic …) is refused with what to use instead. Long sentences are spoken whole: a sentence too long to say at once is split at a comma or a space.
- `clone` (`install clone`, Chatterbox, runs inside joEdit on the CPU) speaks new words in the voice of a 5–20 second sample, in English. It needs `--consent` with a sentence about whose voice it is and that they agreed; that statement is saved in `<out>.consent.txt` (with a fingerprint of the sample) and in the file's metadata, and the speech carries Chatterbox's inaudible Perth watermark. `--emotion` 0.25 (calm) … 1 (very expressive); `--pace` lower is slower and more deliberate (0 = plain, no guidance); both are 0..1. One clone says up to 40 s: clone a long script in parts. A sample under 2 seconds, or with no sound, is refused. The first clone in a run loads the models (`loadSeconds`); clones after it in the same run (a movie's lines) start at once.
- `stems` (`install stems`, Demucs v4) splits any song or video sound; about 1.5 s of work per 10 s of music on an Apple Silicon processor. `--only vocals` gives `vocals.wav` and `without-vocals.wav`: voice isolation from noisy footage, karaoke backing tracks, remixes, or ducking a song's music under new speech.

**Narration over finished pictures, no microphone**
```
joedit voice speak narration.wav --file script.txt --voice bm_george --words words.json
joedit sound duck music.mp3 narration.wav mix.wav
joedit video add-audio visuals.mp4 narrated.mp4 --audio mix.wav
joedit video captions narrated.mp4 final.mp4 --transcript words.json --style minimal
```
(or a film's `line`s, or `"voiceover"` in a movie file, which do all of this)

Related: `sound`, `video` (`talk`, `captions`), `listen` (`transcribe`, `speakers`).
