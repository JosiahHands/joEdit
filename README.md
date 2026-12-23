# joEdit

**A film studio for AI agents.** Give your coding agent (Claude Code, Codex, Gemini CLI, …) one sentence, and it plans the film, makes the pictures, clips, voices, sounds and music, cuts them together, looks at the result and fixes it. It edits your own footage, pictures and sound just as well. Everything runs on your computer: no API keys, no credits, no uploads, just your AI subscription.

## Install

macOS (Apple Silicon), Windows or Linux. One command installs joEdit and sets it up. Run the same command again any time to update; your add-ons, AI models and packs are kept.

```bash
curl -fsSL https://raw.githubusercontent.com/JosiahHands/joEdit/main/install.sh | bash
```
```powershell
irm https://raw.githubusercontent.com/JosiahHands/joEdit/main/install.ps1 | iex
```
```bat
powershell -NoProfile -ExecutionPolicy Bypass -Command "irm https://raw.githubusercontent.com/JosiahHands/joEdit/main/install.ps1 | iex"
```
(The last one is for Windows Command Prompt.)

Or download the zip for your system from [Releases](https://github.com/JosiahHands/joEdit/releases/latest), unzip it, run `joEdit/joedit setup` once, and update later with `joEdit/joedit update`.

Then paste this into your AI CLI, from the folder that holds `joEdit/`:
```text
Read joEdit/AGENTS.md, then make me this: <your film in one sentence>. Ask me before large downloads.
```

**From another program** that installs one exact joEdit: download its zip from `releases/download/vX.Y.Z/`, check it against that release's `SHA256SUMS`, unzip it, put a `managed-by.json` next to the program (`{"name": "Core Editor", "update": "core-editor update"}`: `joedit update` then points to your update instead of replacing your version) and run `joedit setup`. `joedit --version` prints `joEdit X.Y.Z` offline, and `joedit jobs list` gives each background job's progress as JSON.

Things to ask for:
- "Make an ad for my bakery that opens at 5am."
- "Explain in 40 seconds why bridges have gaps in them."
- "There are two hours of our boat race in `rushes/`. Find the film in it."
- "Turn `talk.mp4` into a 9:16 clip with the ums and pauses cut and captions."
- "Remove the background from `product.jpg` and make a slow parallax shot of it with falling snow."

## How a film gets made

```
joedit film new bakery --idea "Make an ad for my bakery that opens at 5am" --kind ad --shape 9:16 --length 16
joedit film check bakery        the plan: does every line fit, can every word be read?
joedit film stills bakery       two stills per shot; your agent picks
joedit film shoot bakery        the picked stills, moving
joedit film render bakery       cut, mixed and titled
joedit film review bakery       pictures to look at, and measured faults to fix
```
Your agent writes the plan (`film.json`): the idea, the look, the people and places, and every shot with its job, its framing and its sound. joEdit makes the parts, remembers every take, and redoes only what changed. There is a complete film to watch from the first rough cut on.

The craft is built in: `joedit guide` holds short, practical pages on ads, stories, explainers, product films, camera, cutting, type, colour, sound and prompts, next to a reference for every command.

CONFIRM: what a machine needs for generated pictures and clips (memory, download size, seconds per shot, with the machine named).

## What's inside

- **Films from an idea:** shot plan, consistent people and places, stills, clips, voice, sound, music, type, review.
- **Films from one JSON file:** scenes, 100+ transitions, layers with keyframes, titles, captions, voice-over, music that ducks under speech, GPU effects and looks. Cached, so a music change re-renders in seconds.
- **Edit:** trims, joins, jump cuts, filler removal, phone reframes that follow the subject, face blurring, stabilizing, grades, mixing, denoising.
- **Create:** titles and motion graphics, your own canvas animations and GLSL, designed pictures, sound design, composed music and AI songs, 3D scenes in Blender.
- **AI, run locally (optional):** speech-to-text, voices, speakers, object and face tracking, on-screen text, search by meaning, background removal, depth, upscaling, voice cloning, plus packs for picture, song and video generation.
- **See & hear:** contact sheets, footage index, loudness, beats, transcripts, subtitles and a one-command quality `check` with fixes.

Every command is `joedit <area> <command>` and prints one line of JSON. The guide, written for agents, starts at [lib/AGENTS.md](lib/AGENTS.md); its topics are in [lib/guide](lib/guide) and in the program (`joedit guide`). 400+ tests run on macOS, Windows and Linux for every change. To build from source: install Rust, then `cargo build --release` in `lib/`.

## License

GPL-3.0-or-later (joEdit's ffmpeg add-on is a GPL build of FFmpeg). The built-in fonts are under the SIL Open Font License; each add-on (raylib: zlib, ONNX Runtime and Three.js: MIT), model and pack shows its own license in `packs`.
