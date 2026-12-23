# sound: half the film, and the half that makes it feel expensive

## Four layers, and silence
| Layer | Does | Where it sits under a voice |
|---|---|---|
| **Voice** | tells | the reference, 0 |
| **Contacts and effects** | make things real: feet, cloth, doors, tools | -6 to -14 dB; a hero sound at 0 or above |
| **Ambience** | makes a place, joins the cuts | -20 to -28 dB: missed when it's gone, not noticed when it's there |
| **Music** | says how to feel, or how fast | -14 to -20 dB under words, up to -4 when it's alone |

Decide who leads each stretch of the film; the others step back. Two leaders at once is noise. **Silence is the fifth layer:** half a second with even the ambience gone makes the next
sound huge.

## Before the pictures are locked
1. **Ambience for every place,** at least 2 s longer than its scenes at both ends. Change it on the cut, or up to a second before.
2. **Everything visible that touches something** gets a sound, on the frame where it touches. If you do only one thing, do this.
3. **One hero sound,** close and detailed: the crust, the latch, the zip. It's what people remember.
4. **What we can't see:** a tram outside, a neighbour's radio, a fridge. Off-screen sound is the cheapest set you can build.
5. **What has to stop.** Ambience runs under every shot in its place. A sound that must stop dead (the rain, when the earbud seats) goes in `cues`, with its length in `duration`, and comes back later, faint, as another cue.
6. **Overlaps:** let sound lead or trail the picture on a few cuts (`lead`, `tail`).
7. **Music last,** and ask if it is needed at all.

In film.json that is `sound.ambience` per place, `cues` per shot, `line` with `lead` and `tail`, and `sound.music` with `in` naming the shot where it starts, `out` where it stops
and `back` the shot where it returns. Cues and ambience take words, a file or a sound design script; music takes `prompt`, `file` or `score`.

## Making the sounds
- **Real things:** `sound generate out.wav --prompt "dough slapped on steel, close, dry" --duration 1.5`. One event per file. Make two or three with different seeds and use different ones for repeats: the same
  footstep twice is a machine.
- **A contact that feels real is built from three:** the hit (sharp, short), the body (what it's made of), the tail (the room). `sound timeline` puts them within 20 ms of each other.
- **Things with no recording** (a risen tone, a drone, an interface, a machine from nowhere): `sound design`, a Web Audio script.
- `sound sfx` makes ten stock types from scratch. They are quick placeholders, and they sound like it.
- **Your own recording** of the actual thing beats all of these.

`sound generate` has two models. `sfx` (`install sfx`) follows the words best and makes up to 30 s, in about half a minute (26 to 32 s on an M5 Pro, 20 s on an RTX 4060). `stable-audio` (`install stable-audio`; read its licence first) makes up to 2 minutes, in stereo, in 1 to 6 s on that Mac: good for
ambience and for trying ideas. For a longer ambience, `loop` one. The answer's `hit` is the moment the sound lands: put it on a cut by placing the file at the cut minus `hit` (cues in film.json do that for you).

## Placing them
- On the frame of contact, or a frame early: late is what people notice. `listen wave` shows where a file's hit really starts.
- Far away is quieter, duller (`sound eq --treble -6`) and wetter (`sound fx --reverb hall --mix 0.3`), not only quieter.
- Pan by where it is in the picture, a little (0.2 to 0.4). Voice stays in the middle.
- Same room, same reverb, for everything in it, voice included, faintly.

## Music
- Match the pace of the cut and the size of the picture. One instrument suits a kitchen.
- **Enter late,** on a decision rather than on the first frame. **Leave before the payoff,** by a second or on the `hold`, and let the hero sound have the room.
- **Cut on beats by counting.** At 96 beats a minute a beat is 0.625 s, so shots of 1.25, 1.875 and 2.5 s keep every cut on one. Choose the tempo from the pace you want, then write the lengths.
- Its end is an edit: finish on a phrase, or let a ring-out cross into the ambience.
- Keep out of the voice's way: few notes between 1 and 4 kHz while somebody's speaking. No vocals under vocals.
- `joedit guide music` writes music to exact times: bars = seconds x tempo / 60 / beats per bar.

## Voice
2.2 words a second reads naturally, slower for weight. A gap every 6 to 8 words. The first word 0.3 s or more after a scene's sound has settled, and the last word clear before the end. Close and dry feels private; a little room makes it part of the scene.
Details: `joedit guide voice`.

## Finishing
Mix by the voice, then set the whole to **-14 LUFS with peaks under -1 dB** (online video; -16 podcasts, -23 broadcast). Films are mastered for you. Then `listen hear film.mp4`: is every word there, does anything jump, where is it empty by accident? Check
`timeline.png`: a flat, solid block of loudness means nothing leads.

| You notice | Try |
|---|---|
| it feels like slides | ambience under every cut, two or three overlaps |
| it feels cheap | swap stock whooshes for the real contact; make the hero sound twice as detailed |
| the words are hard to follow | the music down 3 dB or thinner, before the voice goes up |
| the voice sounds pasted on | the scene's own reverb at 5 to 10%, ambience 2 dB up |
| the ending has no weight | take everything out for 0.4 s before it |

## Every sound command
FFmpeg and Web Audio; these also read the sound of video files.
```
info <in>                                   → duration, sampleRate, channels, codec
trim <in> <out> --start S --end S
volume <in> <out> --factor N                2 = louder, 0.5 = quieter; never clips (a limiter holds the peaks) → peak
fade <in> <out> [--in S] [--out S]
speed <in> <out> --factor 0.5..100          pitch stays the same
pitch <in> <out> --semitones -12..12        length stays the same
normalize <in> <out> [--lufs -14] [--peak -1.5]   -14 online video, -16 podcasts, -23 broadcast → before, after, peak, reached
reverse <in> <out>
convert <in> <out>                          the extension picks the format
loop <in> <out> --times N
concat <in1> <in2> [...] <out>              one after another
mix <in1> <in2> [...] <out>                 at the same time (e.g. voice over music)
timeline <clips.json> <out> [--duck DB] [--length S]   a whole mix: clips placed in time, music and ambience kept under the voices (--duck: music by exactly DB)
fx <in> <out> [--reverb room|studio|hall|plate|cathedral] [--mix 0..1] [--voice podcast|warm|radio|telephone|megaphone] [--pan -1..1] [--width 0..2]
design <script.js> <out> [--duration S]     your own sound, built from Web Audio nodes
tone <out> [--frequency 440] [--duration 1]
generate <out.wav> --prompt "dough slapped on steel" [--duration 3] [--seed N] [--model auto|sfx|stable-audio]   a real-sounding effect or ambience from words
sfx <out.wav> --type whoosh|swoosh|hit|boom|riser|pop|click|typewriter|ding|glitch [--duration S]
duck <music> <voice> <out> [--amount DB]    music dips while the voice speaks, as far as the voice needs (12 dB or more), or by exactly --amount
denoise <in> <out> [--amount 1..40]         removes steady hiss/fan (20 ≈ 19 dB less in the pauses) and mains hum (50/60 Hz, found itself)
eq <in> <out> [--bass DB] [--treble DB]     e.g. --bass 4 --treble -2
match <in> <out> --reference ref.wav [--strength 1]   EQ toward the bass/middle/treble balance of a reference track
```
- A video given to a sound command keeps its picture untouched (copied, not re-encoded) when the output's container takes it; `.webm` outputs get VP9 and Opus.
- `normalize` turns the sound up or down to the target and holds true peaks 0.5 dB under `--peak` with a limiter at 4x the sample rate, so they stay under it after AAC/MP3 encoding (it measures the file it wrote and tightens once more if needed). A quiet voice with a few loud bangs is limited, never left quieter; `after` is the result's real loudness and `reached` says whether it hit the target.
- `duck` (and `timeline`, and movie ducking) judges each voice against its own level, so a quiet lavalier ducks the music as well as a loud one. Level very different voices first (`normalize` each), so the mix sounds balanced.
- `match` measures both sounds per octave (`listen bands`), sets an equalizer (at most ±12 dB per band) that moves `<in>` toward the reference, and returns the balance before and after. `--strength 0.5` goes half way. A video keeps its picture.
- `timeline` takes a list of clips: `[{"file": "music.mp3", "role": "music", "loop": true, "fadeOut": 2}, {"file": "voice.wav", "at": 1.5, "reverb": "room"}, {"file": "whoosh.wav", "at": 3, "role": "effect", "pan": -0.5}]`. Keys: `file, at, from, to, volume, fadeIn, fadeOut, loop, pan, reverb, role` (`voice`, `music`, `ambience` or `effect`); an unknown key, a capitalised role or impossible numbers are errors. A negative `at` starts the clip that far into its file. Music dips a moment before anyone speaks and comes back after. Only the part of each file that is heard is read, so long mixes fit in memory (a 40-minute mix needs about 1.8 GB).
- `fx --voice` shapes speech: `podcast` (close and clear), `warm`, `radio`, `telephone`, `megaphone`. A video input keeps its picture.
- `design` runs your script with a Web Audio `OfflineAudioContext`: `export default ({ ctx, duration, noise }) => { const o = ctx.createOscillator(); o.frequency.setValueAtTime(80, 0); o.frequency.exponentialRampToValueAtTime(30, duration); o.connect(ctx.destination); o.start(0); }`. `noise(seconds, "white"|"pink"|"brown")` gives a noise buffer (wind, rain, rumble). Oscillators, filters, gains with automation, delays, convolvers, wave shapers and panners all work: risers, drones, UI sounds, ambiences. The script runs in joEdit's own JavaScript engine (no Node needed): it can import other files next to it, read a sample with `readFileSync` from `node:fs` and `ctx.decodeAudioData`, but not npm packages. A script that runs longer than 120 seconds (an endless loop) is stopped with an error.
- Sound effects from `sfx` are made from scratch and all peak at the same level: handy for interface clicks, typing and rough cuts. In a finished film, a `whoosh` or `boom` wants something in the picture that causes it; `generate`, `design` or a recording gives it a material and a room.

Related: `voice`, `music`, `listen`, `cutting` (sound across cuts), `prompts` (sounds in words).
