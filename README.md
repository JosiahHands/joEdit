# joEdit

**A media studio for AI agents.** Your coding agent (Claude Code, Codex, Gemini CLI, …) edits and creates video, pictures, sound, music and 3D, and checks its own work through contact sheets, loudness, beats and transcripts. Everything runs on your computer: no API keys, no per-use cost, just your AI subscription.

## Install

macOS (Apple Silicon), Windows or Linux. One program, nothing else to install. Run the same command again any time to update; your AI models and packs are kept.

```bash
curl -fsSL https://raw.githubusercontent.com/JosiahHands/joEdit/main/install.sh | bash      # macOS / Linux
```
```powershell
irm https://raw.githubusercontent.com/JosiahHands/joEdit/main/install.ps1 | iex             # Windows PowerShell
```
```bat
powershell -NoProfile -ExecutionPolicy Bypass -Command "irm https://raw.githubusercontent.com/JosiahHands/joEdit/main/install.ps1 | iex"
```
(The last one is for Windows Command Prompt.)

Or download the zip for your system from [Releases](https://github.com/JosiahHands/joEdit/releases/latest), unzip it, and update later with `joEdit/joedit update`.

Then paste this into your AI CLI, from the folder that holds `joEdit/`:
```text
Read joEdit/AGENTS.md, run `joEdit/joedit doctor`, and tell me which optional models and packs would help with what I make (`joEdit/joedit packs`). Ask me before large downloads.
```

And ask for what you want:
- "Turn `talk.mp4` into a 9:16 clip with the ums and pauses cut and karaoke captions."
- "Make a 30 second explainer with a voice-over, music, an animated chart and a 3D title."
- "Remove the background from `product.jpg` and make a slow parallax shot of it with falling snow."

## What you get with 3.0

joEdit 3.0 was rewritten in Rust, audited end to end and rebuilt where it fell short.

| | 2.x | 3.0 |
|---|---|---|
| Setup | Node.js + `npm install` | one program, one command; `joedit update` |
| Music | one 4-chord loop per song | written sections, voice leading, genre grooves, real synths, a mixed and mastered sound |
| Canvas animation with shadows (3 s) | 40 s | **0.5 s** |
| Captions on a 30 s clip | 28 s | **7.5 s** |
| Face blurring (16 s) | 56 s | **under 8 s** |
| Subject-following reframe (30 s) | 63 s, 10 GB RAM | **11–20 s, 0.9 GB** |
| Movie render (31 s, 1080p) | 38 s | **20 s** |
| 40 photos to WebP | 178 s | **8 s** |
| iPhone HDR / P3 colour | washed out | correct |
| Plays in QuickTime, Safari, iOS | not always | always |
| Jump cuts after 80 cuts | up to 200 ms out of sync | in sync |
| Transcripts on music and noise | invented words | clean |
| Chinese, Japanese, Arabic titles | overflowed / backwards | wrapped, right to left |
| A failed command | could leave a broken file | leaves nothing broken |

400+ tests run on macOS, Windows and Linux for every change.

## What's inside

- **Films from one JSON file:** scenes, 100+ transitions, layers with keyframes, titles, captions, voice-over, music that ducks under speech, GPU effects and looks. Cached, so a music change re-renders in seconds.
- **Edit:** trims, joins, jump cuts, filler removal, phone reframes that follow the subject, face blurring, stabilizing, grades, mixing, denoising.
- **Create:** titles and motion graphics, your own canvas animations and GLSL, designed pictures, sound design, composed music and AI songs, 3D scenes in Blender.
- **AI, run locally (optional):** speech-to-text, voices, speakers, object and face tracking, on-screen text, search by meaning, background removal, depth, upscaling, plus packs for picture, song, voice-clone and video generation.
- **See & hear:** contact sheets, footage index, loudness, beats, transcripts, subtitles and a one-command quality `check` with fixes.

Every command is `joedit <area> <command>` and prints one line of JSON. The full guide, written for agents, is [lib/AGENTS.md](lib/AGENTS.md). To build from source: install Rust, then `cargo build --release` in `lib/`.

## License

GPL-3.0-or-later (joEdit includes a GPL build of FFmpeg). Bundled fonts are under the SIL Open Font License, raylib under zlib; each optional model and pack shows its own license in `packs`.
