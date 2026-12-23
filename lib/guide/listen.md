# listen: sound as numbers, words and pictures

You can't hear sound directly, so `listen` describes it. `joedit listen <command>`: **`hear`** tells everything about one file in one answer; `transcribe` turns speech into words with times, so you can cut by what is said; `beats` and
`energy` give the times music hits; `loudness` and `wave` say whether a mix works.
```
hear <sound|video> [--output folder] [--window 2]   everything about one sound: words with times, loudness, silences,
                                            beats and bpm, and which stretches are speech, music, silence or noise
wave <sound> <out.png> [--width 1200] [--height 240]   waveform with a time ruler (tall = loud, flat = silent)
spectrum <sound> <out.png>                  spectrogram (pitch over time, each octave the same height)
loudness <sound>                            → lufs, peak, verdict, suggested fixes (under 0.4 s: peak and rms instead)
silences <sound> [--db -35] [--min 0.5]     → silent parts (start, end)
beats <sound> [--beats-per-bar 4]          → bpm, confidence, the time of every beat, downbeats (beat 1 of each bar) and bars
bands <sound> [--reference ref.wav]         → bass/middle/treble balance per octave in dB; with a reference, the difference
energy <sound> [--every 0.1]                → loudness over time (full and low end) and the biggest jumps (drops, hits); at most 1200 values
transcribe <sound> <out.json|.srt|.vtt|.txt> [--model tiny|base|small|turbo] [--language en]   → every word with its time
subtitles <words.json> <out.srt|.vtt|.txt> [--max-chars 42]   a subtitle file from a transcript
find <sound|video> --query "dog barking" [--top 5] [--window 4]   search sounds by meaning
speakers <sound> <out.json> [--transcript words.json] [--speakers N] [--model base]   who speaks when
```
- `hear` answers `{file, folder, duration, wave, loudness, silences, beats, every, sounds: [{start, end, kind, sounds}], shares, transcript}`: `sounds` names every `--window` seconds (2, at least 0.5, longer for sounds over 20 minutes; neighbours of one kind joined) as `speech`, `music`, `silence` or `noise`, with what it sounds like most (`"applause"`, `"a beep or a tone"` …), and `shares` says how much of the sound is each. That needs `install sounds`; without it stretches are only `silence` or `sound`. Beats inside silences are left out, and past 120 beats only the `first` 8 are listed (`listen beats` gives every one). `transcript` (`install whisper`) is made whenever the speech model hears words, whatever `sounds` made of the file (skipped below -40 LUFS, and past 10 minutes when no speech or singing was heard), and holds the language, the number of words, the sentences with times and the words.json `file`. Missing models are named in `notUsed`. The wave picture and words.json go into `--output`, or a new folder for each run in the system's temporary folder.
- `transcribe` needs `install whisper` (`whisper-small` or `whisper-turbo` for harder audio). The language is found automatically, from up to five parts of the sound, so a music or noise intro does not decide it. Long recordings are read 30 seconds after another without losing or doubling sentences at the joins. Music, tones and noise give no words (and a `note`) instead of invented ones like "Thank you."; a no-speech stretch inside a longer file is left out, and `note` says where ("No speech in 57-63 s"). A `.json` transcript also has `duration` (the file's length), so `video captions` and the cuts notice a transcript made for another version. A `.srt` or `.vtt` output is a subtitle file for YouTube, Vimeo, players and the web (burned-in captions are `video captions`); `.txt` is the plain text. `subtitles` makes one from any words file, e.g. after you fix spellings, or from `voice speak --words`: up to two balanced lines of `--max-chars`, broken at sentence ends, pauses and commas, tiny one-word cues joined to a neighbor, each on screen at least a second.
- `beats` finds the downbeat from where the low end (kick, bass) is strongest; music with a kick on every beat (four-on-the-floor, constant double kick) can fool it, so treat `downbeats` there as a best guess and check against `energy`. `confidence` says how clear the pulse is (music with drums about 0.4 and up); silence, speech and free-time sound give `bpm: 0`, no beats and a `note`. When the tempo changes (live music, a song that speeds up) the beats follow it and `tempo` lists [time, bpm] every 4 seconds.
- `bands` answers "why does this sound thin or muddy": compare a mix with a reference track you like, then fix with `sound eq`, `sound match` or a part's `fx.eq` in a score. `energy` shows where a song builds and drops, to cut picture to it.
- `find` (`install sounds`) works best with short labels: `"applause"`, `"glass breaking"`, `"siren"`, `"laughter"`.
- `speakers` (`install speakers`) saves the transcript with a `speaker` on every word and segment, plus how long each person talks: ready for `video captions --speakers`, or to cut to whoever is speaking.

Related: `sound`, `music-video` (cutting to a song), `footage` (cutting by transcript), `video` (captions).
