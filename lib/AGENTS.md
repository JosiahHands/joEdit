# joEdit: Guide for AI Agents

joEdit is a studio for editing pictures, video and sound, making motion graphics and films, and **seeing and hearing the results**. Everything runs on this computer: no API keys, no cost per edit, no internet needed. Use it however suits the job: one command at a time, chained in a script, or from a script in any language (every command prints one line of JSON). When joEdit has no command for something, run its own ffmpeg directly (`doctor` shows its path) or extend joEdit.

```
joedit <area> <command> ...      areas: picture, video, sound, look, listen, graphics, fx, movie, voice, music, 3d
joedit                           prints every command
joedit setup                     once after installing: adds FFmpeg and brings add-ons and packs up to this version
joedit doctor                    shows what this computer has and how to add what is missing
```
`joedit` is the program in this folder: run it as `./joedit` on macOS and Linux, `.\joedit` on Windows, or `joEdit/joedit` from the folder above. Paths here are written as if you are in this folder.
`joedit update` updates joEdit to the newest release, keeps your add-ons, models, assets and packs, and runs `setup` (`joedit update --check` only says whether there is one; `joedit --version` prints `joEdit X.Y.Z`). A joEdit installed by another program that keeps it at one version has a `managed-by.json` next to it: there `update` names that program's update command instead.

## First run
1. Run `joedit setup`. The installers and `update` already did; after unzipping a release by hand, run it once. It adds the ffmpeg add-on (video and sound need it) and is quick and offline when everything is in place.
2. Ask the user what they make, then install only what that needs (`joedit install <name>`, one each; say how big a download is and ask before large ones):

| They make | Add |
|---|---|
| edited video, sound, podcasts, pictures, titles, motion graphics, composed music | nothing more (music compose: `instruments`) |
| captions, transcripts, cutting by what is said, filler removal | `whisper` |
| voice-overs | `kokoro` |
| GPU effects, transitions, looks (LUTs), particles, parallax | `raylib` |
| cut-outs, depth, photo parallax | `cutout`, `depth` (+ `raylib`) |
| footage search, tracking, reframing, face blurring, text in pictures | `vision`, `objects`, `faces`, `read` |
| splitting music into vocals, drums, bass and other | `stems` |
| cloned voices (with consent) | `clone` |
| AI songs, pictures, video | the packs `song`, `image`, `videogen` (need `uv`) |
| 3D | Blender (`doctor` says how); `three` for 3D in HTML pages |

AI models bring the `onnxruntime` add-on with them. Add more later when a task needs it: every missing piece says in one line what to install.

joEdit is written in Rust. Its source (on GitHub, in `lib/`) follows who calls whom, top to bottom:
```
joedit.rs        every command starts here, and passes it to its area
areas/           one file per area (picture.rs, video.rs, music.rs …); movie.rs combines the others into films
core/shared.rs   what every area uses: ffmpeg, frames, text, installs, hardware, pack workers, jobs
packs/           the Python side of the AI packs (run by shared.rs as workers; joedit_pack.py is their plumbing).
                 Their recipes are built into the program and written to packs/<name>/ when a pack is installed.
libs/            add-ons, downloaded on request (`install <name>`): ffmpeg, onnxruntime, raylib, three. In the source
                 also the fonts and gl-transitions, which are built into the program
```
To change how a command works, edit its area file; to change something every area shares, edit core/shared.rs. Then `cargo build --release` in `lib/` (needs Rust from rustup.rs). The released programs are built with `cargo build --profile dist` (link-time optimized and stripped: about 30% smaller, the same speed, slower to build).

## How it works
- **Output:** every command prints one line of JSON, often with extra facts (times, sizes, scores). Commands that make a file also describe it under `made`, e.g. `{"ok":true,"output":"out.mp4","made":{"duration":8,"width":1920,"height":1080,"hasAudio":true,"size":"4.1 MB"}}`, so you know what came out without another command. When something turned out differently than asked without failing (a font that is not installed, a size that had to shrink), the answer lists it under `warnings` (also printed on stderr). Errors exit with code 1 and print `Error: ...` and the correct usage to stderr.
- **Files:** each edit reads an input and writes an output file. The output's extension picks the format (`.mp4 .mov .webm .gif .png .jpg .webp .mp3 .wav`, …). Missing folders in the output path are created. The output can be the input itself (`video trim a.mp4 a.mp4 ...`, a hard link to it counts too): the edit is made safely on a copy that then replaces it. Every output is written under a temporary name and only renamed when the command succeeds, so a failed command leaves no broken file and keeps the old one. A format joEdit cannot write (`.heic` …) is refused before any work.
- **Flags:** `--width 100` or `--width=100`. A flag a command doesn't have is refused with the closest match ("Did you mean --strength?"), so a typo never passes silently. `<area> <command> --help` prints that command's usage; a command in the wrong area says where it lives.
- **Color:** video is made in BT.709, the HD standard, and tagged as such, so colors stay the same through any number of edits and look right in players and editors. Every H.264 file is 8-bit 4:2:0 (plays everywhere) and starts playing while it downloads. HDR footage (iPhone HLG, HDR10 PQ; `video info` says `hdr: true`) is tone-mapped to normal SDR colors wherever it is read: edits, stills, frames for effects and AI, movies. Display P3 and Adobe RGB photos are converted to sRGB as they open.
- **Units:** times are in seconds (`1.5`). Positions are in pixels from the top-left corner (movie layers use fractions of the frame, so drafts and finals match).
- **Engines:** joEdit is one program with Skia (pictures, text and drawing), Web Audio (mixing and sound design), a JavaScript engine for your canvas and sound scripts, fonts and transition shaders built in. Add-ons bring the bigger engines, each downloaded once: FFmpeg 8 (`setup` adds it), raylib (GPU effects), ONNX Runtime (AI models) and Three.js. No Node, Python or Rust needed for the core.
- **Adding more:** `packs` lists the add-ons and optional extras and `install <name>` adds one; it, `setup` and `update` are the only times joEdit downloads anything. Once installed, everything runs offline. Install an extra when a task needs it:
  - **Add-ons** (in `libs/`): `raylib` (fx, transitions, LUTs, parallax), `three` (Three.js for HTML pages), `onnxruntime` (comes with the first AI model), `ffmpeg` (added by `setup`). A command that needs a missing one says so in one line, e.g. `GPU effects need the raylib add-on: joedit install raylib`.
  - **AI models** (run inside joEdit): `whisper` (speech to text; `whisper-tiny/small/turbo` for other speeds), `kokoro` (voices), `cutout`, `depth`, `vision` (search pictures by meaning), `objects`, `faces`, `read` (text in pictures), `sounds` (search sounds by meaning), `speakers` (who speaks when), `stems` (split music into vocals, drums, bass and other), `clone` (voice cloning with consent; brings `watermark`).
  - **Assets**: `instruments` (sounds for music compose), `upscaler` (Real-ESRGAN), `interpolator` (RIFE, AI in-between frames), `browser` (a headless Chrome, only if Chrome is not installed and you render HTML pages).
  - **Packs** (Python, need `uv`): `image` (picture generate), `song` (AI songs), `videogen` (video generate, 8 GB+ GPU). `packs` says for each one whether it is `installed` and `supported` (runs on this system); installing one that does not run here says so.
  - **Programs**: Chrome (HTML pages), Blender (3d). `doctor` gives the install command.
- **Packs stay loaded:** the first command that uses a pack loads its models, then the pack keeps them for 10 minutes (2 when they hold over 40% of the RAM or of the GPU's memory), so the next song or picture starts at once. Only one pack holds the GPU at a time; asking for another pack frees it. Results include `seconds` (the work), `loadSeconds` (when it had to load), `ramGb` and `vramGb` (GPU memory; on Apple Silicon the most seen while it worked). While a pack works, progress and the time left are printed to stderr. `jobs stop` frees the memory now.
- **Background:** add `--background` to any command to get `{"job": id}` back at once and keep working; `jobs wait <id>` returns the command's normal result when it is done, `jobs list` shows every job, a running one with its `progress` (`{"line": "song: making 3/8, about 20 s left", "fraction": 0.375, "secondsLeft": 20}`: the last line it printed, with how far it is and the time left when that line says), `jobs cancel <id>` stops one together with every program it started (ffmpeg, Blender …) and deletes its temporary files (the loaded packs keep running for other work; Ctrl+C on a command cleans up the same way). Long work (songs, video generate, movie render) can run while you write the next part.
- **Brand:** commands with `--brand brand.json` (titles, captions, templates, canvas, compose) take their colors and fonts from that file. Any part can be left out and gets a default:
  `{"colors": {"background": "#0B0B0F", "text": "#FFFFFF", "primary": "#7C5CFF", "accent": "#FFD166"}, "fonts": {"heading": "Montserrat", "body": "Inter"}}`
  A font can also be the brand's own font file, relative to brand.json (`"heading": "fonts/Brand-Bold.ttf"`; .ttf, .otf, .woff, .woff2, .ttc).
- **Fonts** usable by name everywhere (built into the program): Inter, Montserrat, Bebas Neue, Playfair Display, JetBrains Mono.

## Seeing and hearing your work
You can't watch video or hear sound directly, so `look` and `listen` turn them into pictures and text you can read:
- `look watch` and `listen hear` tell everything about one video or one sound in one answer (shots, motion, text, things and faces with times, pictures to read; words, loudness, silences, beats, and what is speech, music or noise when). Start there with any new file.
- `look sheet` makes a contact sheet of a whole video in one PNG. Reading it is the quickest way to know what a video contains or whether an edit worked.
- `look strip` zooms in on a moment, such as a cut or a transition.
- `look index` writes one JSON log of a whole folder of footage (lengths, cuts, colors, things, faces, text on screen, speech, sounds) so you know the material without opening each file.
- `listen wave`, `listen loudness`, `listen silences` and `listen beats` describe sound as images and numbers.
- `listen transcribe` turns speech into words with timestamps, so you can find and cut by what is said.
- `check <file>` is a quick quality report: black or frozen picture, long silence, too quiet or too loud, picture and sound that end apart. Each problem comes with a suggested fix command.

Looking at results between steps catches most mistakes early. How often you look is up to you.

## Windows, Linux and macOS
Everything works the same on all three; `doctor` shows what this computer has and the install command for anything missing, for this system.
- **Windows:** use `.\joedit ...` from PowerShell or `joedit ...` from cmd. Paths with `C:\`, spaces or quotes are fine. Python packs need `uv` (`winget install astral-sh.uv`) and use the NVIDIA GPU through CUDA when there is one. On GPUs under 20 GB, picture `generate` keeps the model in main memory and moves each layer onto the GPU while it runs. `song` uses ACE-Step's settings for the GPU's memory (what waits in main memory, which language model) and runs its language model on PyTorch. Both report `seconds` and `vramGb` (peak GPU memory). Blender and Chrome/Edge are found in their usual install folders. JSON files saved by Windows editors (with a byte-order mark) read fine.
- **Linux:** GPU effects (`fx`, transitions, `parallax`) need a display; on a server, run under `xvfb-run`.
- **Apple Silicon** runs packs on the Metal GPU; the built-in AI models run on the CPU.

## Commands
`<in>` is an input file and `<out>` is a new output file.

**picture** (Skia)
```
info <in>                                   → width, height (upright, as every command sees it), format
resize <in> <out> [--width N] [--height N]  give one value to keep the shape
crop <in> <out> --x N --y N --width N --height N
rotate <in> <out> --degrees N               clockwise, any angle
flip <in> <out> --direction horizontal|vertical
grayscale | brightness --amount -100..100 | contrast --amount -100..100 | blur --radius N   (all: <in> <out>)
text <in> <out> --text "words" [--x] [--y] [--size 32] [--color white] [--font Inter] [--weight 700] [--stroke black] [--stroke-width N]
     [--shadow N] [--box "#000000AA"] [--align left|center|right] [--max-width N]
fit <in> <out> [--aspect 9:16] [--width N] [--height N] [--focus smart|center|top|bottom|left|right]   crop to a shape, keeping what matters
compose <design.json> <out> [--brand brand.json]   a designed picture from layers (thumbnails, posters, slides)
batch <folder> <out-folder> [--width] [--height] [--aspect 1:1] [--format webp|jpg|png|avif] [--quality]
                                            → count, skipped (pictures that could not be read, with why)
grade | effects                             same looks and effects as video (below); see-through parts stay see-through
animate <in> <out.mp4> [--duration 5] [--motion zoom-in|zoom-out|pan-left|pan-right|pan-up|pan-down|none] [--amount 0.15]   slow camera move over a still
convert <in> <out> [--quality 1..100]       e.g. .png → .jpg
generate <out.png> --prompt "..." [--width 1024] [--height 1024] [--seed N] [--steps 9]   new picture from a description
upscale <in> <out> [--scale 2|3|4] [--style photo|art]   bigger, with AI-restored detail
cutout <in> <out.png> [--mask]              remove the background (see-through PNG), or a white-on-black mask of the subject
depth <in> <out.png>                        depth map: near = white, far = black
parallax <in> <out.mp4> [--motion dolly|orbit|pan-left|pan-right|rise|fall] [--duration 5] [--amount 1] [--depth map.png]
                                            3D camera move inside a still photo, on the GPU: near things move more than far things
```
- `compose` draws a JSON design. Each layer is one of `image`, `text` or `color` (a rectangle), with `x`, `y`, `width`, `height`, `fit` (cover|contain|fill), `opacity`, `blend` (multiply, screen, overlay …), `rotate`, `radius` (rounded corners), `shadow`/`shadowColor`, and text styling (`size`, `font`, `weight`, `color`, `stroke`, `shadow`, `box`, `align`, `maxWidth`). Colors and fonts can be brand names (`"accent"`, `"heading"`):
  `{"width": 1280, "height": 720, "background": "photo.jpg", "layers": [{"color": "#00000088", "x": 0, "y": 560, "width": 1280, "height": 160}, {"text": "Big news", "x": 640, "y": 590, "size": 72, "align": "center", "font": "heading", "color": "accent"}, {"image": "logo.png", "x": 1140, "y": 30, "width": 110, "height": 110, "fit": "contain"}]}`
- On an `image` layer, `shadow`, `glow`/`glowColor` and `outline`/`outlineColor` (pixels) follow the picture's own shape, so a `cutout` gets a sticker edge or a halo: `{"image": "cut.png", "x": 250, "y": 60, "height": 500, "outline": 8, "glow": 30, "glowColor": "#00E0FF"}`.
- A `text` layer with a `width` sits in that box like an image (`x`, `y` = its top-left; `align` places the lines inside it, and they wrap at the width). Its `box`, padding included, stays inside the width, so boxes laid side by side never overlap. With a `height` too, the text shrinks until it fits the box (long headlines never run off). Without a `width`, `x` is the point the text is aligned to.
- Shapes: a layer with a `color` or a `gradient` (2+ colors, top to bottom; `angle` 0 = left to right) and no image or text is a rectangle (`radius` rounds it) or, with `"shape": "ellipse"`, an ellipse. `stroke` and `strokeWidth` give it an outline. A gradient from `"#00000000"` to `"#000000CC"` darkens the bottom of a photo so a title reads. The `background` can be a color, `"none"` or a picture (SVG too). An SVG (background or layer) is drawn at the size it is shown, so it stays sharp however big. A misspelt key (`"colour"`, `"bakground"`) is an error that names the closest one; so is a key that does nothing on that kind of layer (`shape` on a picture, `gradient` on text), a `size` under 1, a negative `strokeWidth`, and a canvas size outside 1-16384 pixels.
- `fit --focus smart` keeps the most detailed, eye-catching part when changing shape.
- `generate` (`install image`, Z-Image Turbo) makes photoreal or illustrated pictures in seconds on Apple Silicon or an NVIDIA GPU. Describe the subject, setting, light, lens and style in plain words (`"studio portrait, soft window light, 85mm, film grain"`). The same `--seed` and prompt give the same picture, so you can change one word and compare. It renders short text in the picture well. The picture is exactly `--width` x `--height` (64-4096): the model draws in blocks of 16 pixels, so it draws a little bigger and the middle is kept (`rendered` says what it drew).
- `batch` never writes over the originals (the output folder must be another folder, and a hard or symbolic link to an original in it is replaced, not written through). Every picture gets its own output name (`a.png` and `a.jpg` → `a.webp` and `a-jpg.webp`), and a picture that fails leaves the old output as it was. Pictures it cannot read are listed under `skipped` and the rest are still done. `.heic` and `.svg` become `.jpg` (`.png` if see-through) unless `--format` is given. It uses every processor core.
- Sizes are checked before any work: 1-16384 pixels a side for pictures. Videos (`animate`, `parallax`) need even sizes, so an odd one goes up by one and the result's `note` says so.
- `upscale` (`install upscaler`) restores detail when enlarging: old photos, small web pictures, generated pictures before printing. `--style art` is tuned for drawings, anime and graphics.
- `cutout` (`install cutout`) keeps hair and fine edges. Put the subject on a new background with `compose`, or use `--mask` to grade or blur only the subject or the background. The result has `coverage` (how much of the picture is subject, 0..1) and `subject` (false when the model found no clear subject, so little or nothing was kept). Parts already see-through stay see-through. The model needs about 9 GB of memory while it runs, for any picture size (its 1024x1024 input is fixed in the model); on a computer with less than 12 GB the result warns that it may be slow, so run one cutout at a time there.
- `depth` (`install depth`) is the base for parallax, fake depth of field, fog, and near/far masks.
- `animate` glides in steps smaller than a pixel (no jumps, however slow the move), in the picture's own colors (phone photos turned upright, Display P3 photos converted). 5 s at 1080p takes about a second.
- `parallax` (`install depth`) brings a still to life far more than `animate`: a slow `dolly` push in, an `orbit` sway, or a sideways pan. `--amount` above 1 moves more but starts to stretch the edges of near objects; check a frame. `--depth` reuses a map you already made.

**video** (FFmpeg)
```
info <in>                                   → duration, width, height, fps, hasAudio, rate (exact, "30000/1001"), avgFps, vfr, hdr, codec, pixFmt, audioCodec
trim <in> <out> --start S --end S           frame-exact, and fast at any point of a long file
resize | crop | flip                        same flags as picture
rotate <in> <out> --degrees 90|180|270
speed <in> <out> --factor 0.5..100          2 = twice as fast (sound too); the frame rate stays the clip's own
mute <in> <out>                             remove the sound
extract-audio <in> <out.mp3|.wav|.m4a>
add-audio <in> <out> --audio FILE           replaces the sound; stops at the shorter one
concat <in1> <in2> [...] <out>              one after another, at the first clip's size (other shapes get bars, never stretched)
fade <in> <out> [--in S] [--out S] [--color black|white]   picture and sound together
reverse <in> <out>                          plays backwards (any length)
stabilize <in> <out> [--strength 0..1] [--zoom 0.05]   calms shaky handheld video
overlay <in> <picture|video> <out> [--x 0..1] [--y 0..1] [--width 0..1] [--at S] [--duration S] [--opacity 0..1] [--fade S]
                                            a logo, watermark, sticker or second video on top; x/y = its center;
                                            a layer the video's size (a graphics lower third) covers the frame; --width 0 = its own size
frame <in> <out.png|.jpg> --time S          one still picture; the duration (or past the picture's end) gives the last frame
gif <in> <out.gif> [--fps 10] [--width 480]
text <in> <out> --text "words" [--at S] [--duration S] [--fade S] [same styling flags as picture text]   whole video, or only a while
convert <in> <out>                          copies the picture when the new container takes it as it is
grade <in> <out> --look cinematic|teal-orange|noir|vintage|warm|cool|bleach|vivid [--strength 0..1]
effects <in> <out> [--grain 0..1] [--vignette 0..1] [--letterbox 2.39] [--glow 0..1] [--chromatic PX] [--sharpen 0..1]
captions <in> <out> [--transcript words.json] [--style karaoke|pop|bold|minimal] [--position bottom|center|top] [--animation none|fade|pop]
         [--font "Bebas Neue"] [--size N] [--color white] [--highlight "#FFD166"] [--box "rgba(0,0,0,0.6)"|none] [--uppercase]
         [--max-chars N] [--max-lines 2] [--margin 0.12] [--speakers] [--brand brand.json]   (the same look flags as graphics captions)
remove-silence <in> <out> [--min 0.6] [--db -35] [--pad 0.1] [--transcript words.json --transcript-out cut.json]   automatic jump cuts: removes every pause longer than --min
remove-fillers <in> <out> [--transcript words.json] [--transcript-out cut.json] [--words um,uh,...] [--repeats true|false]   cuts um, uh and stutters
blur-faces <in> <out> [--every 0.2] [--strength 1] [--pad 0.3]   follows and blurs every face
reframe <in> <out> --aspect 9:16|1:1|4:5|16:9 [--x 0..1] [--y 0..1] [--width 1080]   crop to a new shape; --x 0 = keep left, 1 = keep right
reframe <in> <out> --aspect 9:16 --follow [--smooth 2] [--every 0.5] [--width 1080]   the crop follows the main subject as it moves
pip <main> <small> <out> [--corner bottom-right] [--size 0.3]   picture-in-picture (sound from main)
interpolate <in> <out> [--fps 60] [--method auto|ai|motion]   invents in-between frames: smoother motion, or slow motion with `speed`
upscale <in> <out> [--scale 2|3|4] [--width 1920] [--style photo|art|fast]   bigger, with AI-restored detail
generate <out.mp4> --prompt "..." [--image start.png] [--seconds 5] [--width 1280] [--height 720] [--seed N] [--upscale fast|photo|art|none]   AI video clip
```
- Every video a command writes plays everywhere (QuickTime, Safari, phones, TVs, browsers): 8-bit 4:2:0 H.264 (x264 `faster` at CRF 17: as sharp as the usual `medium` at CRF 18, in about 60% of the time) with the index at the front for the web (VP9 + Opus in `.webm`), even width and height (an odd size loses its last row or column), the exact frame rate of the input (24000/1001 stays exact). iPhone HDR (HLG or PQ, `info` says `hdr: true`) is tone-mapped to normal colors instead of coming out gray and washed out. Phone footage whose frame rate changes (`vfr: true`) is made steady at the rate the phone states (30 or 60) by every edit, even `convert`, and keeps its length and lip sync (`upscale` and `interpolate` use the standard rate nearest its average). A `.webm` is tagged BT.709 like the `.mp4`. `speed` keeps sharp sounds (claps, consonants) in sync with the picture in slow motion too.
- `captions` makes its own transcript (`install whisper`) when none is given. A transcript is any JSON with `{"words": [{"word", "start", "end"}]}`, so you can fix spellings in it, or write one by hand, before burning it in. Styles: `karaoke` lights each word as it is spoken, `pop` puts the spoken word on a colored tag, `bold` is big outlined capitals, `minimal` is plain subtitles on a dark box. `--speakers` gives each speaker their own color; use a transcript from `listen speakers` (its words carry a `speaker`). The look flags work as in `graphics captions`. A transcript made for another (or an uncut, or a trimmed) version of the file is refused: `listen transcribe` writes the file's `duration` into it and a different length is noticed (a hand-written transcript without `duration` is only refused when its words run past the end). To keep a transcript you fixed (spellings, speakers) through the cuts, give `remove-fillers` / `remove-silence` `--transcript-out cut.json`: it is saved for the cut file, the cut words taken out and the rest moved to their new times; else transcribe the result again. No speech (music only) is an error, not an invented word on screen.
- `remove-fillers` and `remove-silence` together make a talk tight in two commands. Cuts land on frame boundaries and the sound is cut at exactly the same moments with a 5 ms fade, so picture and sound stay in sync through hundreds of cuts (lip sync holds). `after` is the real length of the result. `remove-fillers` starts and ends each cut at the quietest moment around the word, so the next word is not clipped.
- `overlay` takes a see-through PNG as it is, so a `picture cutout`, a `graphics lower-third` still (always see-through) or a logo all sit cleanly on the video. A video on top is silent; the main video's sound is kept.
- `concat` keeps the sound even when some clips have none (they get silence).
- `blur-faces` (`install faces`) is for privacy: bystanders, kids, people who did not agree to be shown. Faces are followed between checks (one blur that moves with the face), a weak detection (score under 0.85) counts only when it is seen in three checks in a row (an arm, a shoulder or a big title letter can look like a face for a moment), blurs fade in and out over 3 frames instead of popping, and the blur is strong (the face is shrunk 8 times, 16 at `--strength 2`). About 4x faster than real time for 1080p on a laptop (30 s in about 8 s).
- `reframe --follow` (`install objects`, a small model: about 0.1 s a look and under 1 GB of memory) finds the subject every `--every` seconds and glides the crop along its path like a camera operator; `--smooth` is seconds of smoothing (bigger = calmer; a one-look mistake is dropped first). The subject is the biggest person (aimed at the upper body, and it stays with the same person), else the biggest thing; a find the model is less sure of (a ball, a product) is followed when it is near where the subject was. Where nothing is seen, the crop holds its place (before the subject first shows up: where it shows up; the middle when it never does). The result includes the crop `path` and `found` (how many looks saw the subject). Where the subject is found is cached per clip (`.joedit-cache/follow/` next to it), so a second reframe of the same clip, or of part of it, takes a moment, and a longer range only looks at the times not seen yet. A 16 s 1080p clip takes about 3 seconds on a laptop, 30 s about 10. For another thing, use `look track` and steer the crop yourself. `--width 1080` sizes the result (a 9:16 crop of 1080p is 606x1080; `--width 1080` makes 1080x1920).
- `stabilize` uses ffmpeg's deshake: good for walking and handheld wobble, not a full gimbal.
- `generate` (`install videogen`, FastWan 2.2 TI2V-5B, ~24 GB of models) makes a clip from a description, or animates `--image`, in 3 steps. It runs on NVIDIA GPUs from 8 GB and on Apple Silicon: it picks a memory plan from the hardware (`--memory`: `full` 24 GB+, `gpu` 14–24 GB, `offload` 10–14 GB streams the model onto the GPU layer by layer, `small` under 10 GB uses 4-bit models; the result reports the plan as `memory`). Each plan renders as big as it does well (480p on small GPUs, `rendered` in the result), then the clip is upscaled to `--width`x`--height` (`--upscale fast` by default with `install upscaler`; `photo` is slower and sharper; `none` keeps the rendered size). Clips longer than 5 seconds are made in 5-second pieces, each continuing from the last frame of the one before with matched colors; `--prompt "a dog runs to the door | the door opens | it runs outside"` gives each piece its own direction. The same prompt again is quicker (it is remembered), so try several `--seed`s and keep the best. Describe motion and camera (`"slow push in"`, `"handheld follow"`), not only the scene. A subject that rushes into close-up can come back looking different, so keep it at a steady distance, or start the next piece from a picture of it (`--image`). Measured on an M5 Pro Mac with 24 GB: about 4 minutes for a 5 s 720p clip, 7 minutes for 8 s; run it with `--background` and keep working.
- `upscale` (`install upscaler`) works on any video: `photo` for real footage (sharpest, but slow: about 2 s a frame for 360p on a laptop GPU, so minutes for a few seconds of video; run long clips with `--background`), `art` for drawn and animated, `fast` for a quick pass (about 10x quicker, a little softer). Both `upscale` and AI `interpolate` say how far they are (frames done, about how long is left) on stderr every 5 seconds and in `jobs`. `interpolate` uses AI (`install interpolator`, RIFE) when it is installed: smooth 24 → 60 fps, or slow motion when followed by `speed`; `--method motion` uses ffmpeg's motion interpolation instead.

**sound** (FFmpeg and Web Audio; also reads the sound of video files)
```
info <in>                                   → duration, sampleRate, channels, codec
trim <in> <out> --start S --end S
volume <in> <out> --factor N                2 = louder, 0.5 = quieter; never clips (a limiter holds the peaks) → peak
fade <in> <out> [--in S] [--out S]
speed <in> <out> --factor 0.5..100          pitch stays the same
pitch <in> <out> --semitones -12..12        length stays the same
normalize <in> <out> [--lufs -14] [--peak -1.5]   -14 online video, -16 podcasts, -23 broadcast → before, after, peak, reached
reverse | convert                           (both: <in> <out>)
loop <in> <out> --times N
concat <in1> <in2> [...] <out>              one after another
mix <in1> <in2> [...] <out>                 at the same time (e.g. voice over music)
timeline <clips.json> <out> [--duck DB] [--length S]   a whole mix: clips placed in time, music ducked under voices
fx <in> <out> [--reverb room|studio|hall|plate|cathedral] [--mix 0..1] [--voice podcast|warm|radio|telephone|megaphone] [--pan -1..1] [--width 0..2]
design <script.js> <out> [--duration S]     your own sound, built from Web Audio nodes
tone <out> [--frequency 440] [--duration 1]
sfx <out.wav> --type whoosh|swoosh|hit|boom|riser|pop|click|typewriter|ding|glitch [--duration S]
duck <music> <voice> <out> [--amount 12]    music dips whenever the voice speaks
denoise <in> <out> [--amount 1..40]         removes steady hiss/fan (20 ≈ 19 dB less in the pauses) and mains hum (50/60 Hz, found itself)
eq <in> <out> [--bass DB] [--treble DB]     e.g. --bass 4 --treble -2
match <in> <out> --reference ref.wav [--strength 1]   EQ toward the bass/middle/treble balance of a reference track
```
- A video given to a sound command keeps its picture untouched (copied, not re-encoded) when the output's container takes it; `.webm` outputs get VP9 and Opus.
- `normalize` turns the sound up or down to the target and holds true peaks 0.5 dB under `--peak` with a limiter at 4x the sample rate, so they stay under it after AAC/MP3 encoding (it measures the file it wrote and tightens once more if needed). A quiet voice with a few loud bangs is limited, never left quieter; `after` is the result's real loudness and `reached` says whether it hit the target.
- `duck` (and `timeline`, and movie ducking) judges each voice against its own level, so a quiet lavalier ducks the music as well as a loud one. Level very different voices first (`normalize` each), so the mix sounds balanced.
- `match` measures both sounds per octave (`listen bands`), sets an equalizer (at most ±12 dB per band) that moves `<in>` toward the reference, and returns the balance before and after. `--strength 0.5` goes half way. A video keeps its picture.
- `timeline` takes a list of clips: `[{"file": "music.mp3", "role": "music", "loop": true, "fadeOut": 2}, {"file": "voice.wav", "at": 1.5, "reverb": "room"}, {"file": "whoosh.wav", "at": 3, "role": "effect", "pan": -0.5}]`. Keys: `file, at, from, to, volume, fadeIn, fadeOut, loop, pan, reverb, role` (`voice`, `music` or `effect`); an unknown key, a capitalised role or impossible numbers are errors. A negative `at` starts the clip that far into its file. Music dips a moment before anyone speaks and comes back after. Only the part of each file that is heard is read, so long mixes fit in memory (a 40-minute mix needs about 1.8 GB).
- `fx --voice` shapes speech: `podcast` (close and clear), `warm`, `radio`, `telephone`, `megaphone`. A video input keeps its picture.
- `design` runs your script with a Web Audio `OfflineAudioContext`: `export default ({ ctx, duration, noise }) => { const o = ctx.createOscillator(); o.frequency.setValueAtTime(80, 0); o.frequency.exponentialRampToValueAtTime(30, duration); o.connect(ctx.destination); o.start(0); }`. `noise(seconds, "white"|"pink"|"brown")` gives a noise buffer (wind, rain, rumble). Oscillators, filters, gains with automation, delays, convolvers, wave shapers and panners all work: risers, drones, UI sounds, ambiences. The script runs in joEdit's own JavaScript engine (no Node needed): it can import other files next to it, read a sample with `readFileSync` from `node:fs` and `ctx.decodeAudioData`, but not npm packages. A script that runs longer than 120 seconds (an endless loop) is stopped with an error.
- Sound effects from `sfx` are made from scratch and all peak at the same level. Ideas: `whoosh`/`swoosh` on transitions, `hit`/`boom` on a title landing, `riser` before a reveal, `pop`/`click` when captions or icons appear.

**look**: pictures of video, to read
```
watch <video> [--output folder] [--count 12] [--every N]   everything about one video: shots, motion each second,
                                            text, objects and faces with times, a contact sheet and strips of the busiest moments
sheet <video> <out.png> [--count 12]        frames from the whole video, labelled with times
strip <video> <out.png> --start S --end S [--count 8]   close-up of one moment
scenes <video> [--threshold 0.3]            → times of shot changes (0.1 sensitive … 0.6 hard cuts only)
compare <pic1> <pic2> <out.png>             → difference 0..1, plus a picture marking differences in red
colors <picture|video> [--count 6] [--swatch out.png]   → main colors (hex) and their share of the picture
find <video|picture|folder> --query "a dog on a beach" [--top 5] [--every 1] [--sheet out.png]   search by meaning
objects <picture|video> [--what person,car] [--min 0.5] [--every 1] [--draw boxes.png]   80 kinds of things, with boxes
faces <picture|video> [--min 0.7] [--every 1] [--draw boxes.png]
read <picture|video> [--every 1] [--draw boxes.png]   the text in it (signs, slides, screens), with boxes and times
track <video> <track.json> [--what person|face|car|dog|...] [--every 0.2] [--draw track.png]   follow one thing through a video
index <folder> [--output index.json] [--every 2] [--only cuts,colors,things,faces,text,speech,sounds]   one JSON log of all the footage
```
- `watch` answers `{file, folder, duration, width, height, fps, hasAudio, sheet, sheetTimes, scenes: [{start, end}], motion: {every, values, average, still}, busiest: [{start, end, motion, strip}], text, objects, faces, colors, checkedEvery, next}`. `motion.values` is how much the picture changes each second (0 still, about 0.01 talking or a slow pan, 0.05+ fast movement; cuts do not count) and `still` lists stretches of 2 s or more where nothing moves; `busiest` has a close-up strip of each of the (up to 3) moments that move most. `text`, `objects` and `faces` have the shape of `index` (checked every `--every` seconds: 2, or at most 30 checks for long videos) and are left out, named in `notUsed`, when their model (`read`, `objects`, `faces`) is not installed. The pictures go into `--output`, or a new folder for each run in the system's temporary folder (runs older than a day are cleared). Then read the sheet and the strips.
- `sheet`, `strip` and `colors` take frames from the picture's own length, so a video whose sound goes on after the picture ends still works (a moment with no frame shows the last one, labelled "held").
- `find` (`install vision`) searches what footage shows, not what it is called: `"close-up of hands typing"`, `"crowd cheering"`, `"logo on a white background"`. Each match has the best `time` and the whole moment (`start`–`end`), ready for `video trim` or a movie scene's `from`/`to`. Scores only mean something relative to each other within one search (so one picture alone gives no useful score). Frames are cached in `.joedit-cache/`, so further searches of the same footage take seconds. In a folder, files that cannot be read are listed under `skipped` and the rest are searched.
- `read` on a video reads a frame only when it differs from the last frame read (reading takes about 2 s a frame), so slides, titles and still shots are quick.
- `objects`/`faces --draw` keep labels from covering each other. `faces` counts a face from `--min 0.7` (lower finds faces turned away, and more hands and patterns that only look like faces).
- `objects` and `track` need `install objects` (`--what face` needs `install faces`); `read` needs `install read`. `objects` knows the 80 everyday COCO kinds (person, car, dog, cup, laptop …); for anything else (a guitar pick, a logo, a character) use `find` with words, or `video reframe --follow` for the main subject.
- `track` saves `{label, width, height, every, points: [{time, x, y, width, height}]}`: the main thing's box every `--every` seconds, smoothed. Use it in a movie layer's `track` to make text or a picture follow it, or to steer your own crops and effects.
- `index` uses whichever AI models are installed and skips files that have not changed since the last run. It prints progress per file to stderr. `--only` picks parts (e.g. `--only cuts,speech` for a quick pass). Pictures and videos have the same shape: `things` is `[{label, most, moments}]` and `faces` is `{most, moments}` (`most`: how many at once; `moments` only for videos, the stretches that last more than one check). Text that is only a letter or two is left out, and speech is only transcribed where there is sound that is speech or singing, and only kept when it has more than one word, so the log does not invent words.
- `colors` gives a palette to match titles, captions and brand colors to the footage.

**listen**: sound as numbers, text and pictures
```
hear <sound|video> [--output folder] [--window 2]   everything about one sound: words with times, loudness, silences,
                                            beats and bpm, and which stretches are speech, music, silence or noise
wave <sound> <out.png>                      waveform with a time ruler (tall = loud, flat = silent)
spectrum <sound> <out.png>                  spectrogram (pitch over time, each octave the same height)
loudness <sound>                            → lufs, peak, verdict, suggested fixes (under 0.4 s: peak and rms instead)
silences <sound> [--db -35] [--min 0.5]     → silent parts (start, end)
beats <sound> [--beats-per-bar 4]          → bpm, confidence, the time of every beat, downbeats (beat 1 of each bar) and bars
bands <sound> [--reference ref.wav]         → bass/middle/treble balance per octave in dB; with a reference, the difference
energy <sound> [--every 0.1]                → loudness over time (full and low end) and the biggest jumps (drops, hits); at most 1200 values
transcribe <sound> <out.json|.srt|.vtt|.txt> [--model tiny|base|small|turbo] [--language en]   → every word with its time
subtitles <words.json> <out.srt|.vtt|.txt> [--max-chars 42]   a subtitle file from a transcript
find <sound|video> --query "dog barking" [--top 5] [--window 4]   search sounds by meaning
speakers <sound> <out.json> [--transcript words.json] [--speakers N]   who speaks when
```
- `hear` answers `{file, folder, duration, wave, loudness, silences, beats, every, sounds: [{start, end, kind, sounds}], shares, transcript}`: `sounds` names every `--window` seconds (2, at least 0.5, longer for sounds over 20 minutes; neighbours of one kind joined) as `speech`, `music`, `silence` or `noise`, with what it sounds like most (`"applause"`, `"a beep or a tone"` …), and `shares` says how much of the sound is each. That needs `install sounds`; without it stretches are only `silence` or `sound`. Beats inside silences are left out, and past 120 beats only the `first` 8 are listed (`listen beats` gives every one). `transcript` (`install whisper`) is made only where there is speech or singing, and holds the language, the number of words, the sentences with times and the words.json `file`. Missing models are named in `notUsed`. The wave picture and words.json go into `--output`, or a new folder for each run in the system's temporary folder.
- `transcribe` needs `install whisper` (`whisper-small` or `whisper-turbo` for harder audio). The language is found automatically, from up to five parts of the sound, so a music or noise intro does not decide it. Long recordings are read 30 seconds after another without losing or doubling sentences at the joins. Music, tones and noise give no words (and a `note`) instead of invented ones like "Thank you."; a no-speech stretch inside a longer file is left out, and `note` says where ("No speech in 57-63 s"). A `.json` transcript also has `duration` (the file's length), so `video captions` and the cuts notice a transcript made for another version. A `.srt` or `.vtt` output is a subtitle file for YouTube, Vimeo, players and the web (burned-in captions are `video captions`); `.txt` is the plain text. `subtitles` makes one from any words file, e.g. after you fix spellings, or from `voice speak --words`: up to two balanced lines of `--max-chars`, broken at sentence ends, pauses and commas, tiny one-word cues joined to a neighbor, each on screen at least a second.
- `beats` finds the downbeat from where the low end (kick, bass) is strongest; music with a kick on every beat (four-on-the-floor, constant double kick) can fool it, so treat `downbeats` there as a best guess and check against `energy`. `confidence` says how clear the pulse is (music with drums about 0.4 and up); silence, speech and free-time sound give `bpm: 0`, no beats and a `note`. When the tempo changes (live music, a song that speeds up) the beats follow it and `tempo` lists [time, bpm] every 4 seconds.
- `bands` answers "why does this sound thin or muddy": compare a mix with a reference track you like, then fix with `sound eq`, `sound match` or a part's `fx.eq` in a score. `energy` shows where a song builds and drops, to cut picture to it.
- `find` (`install sounds`) works best with short labels: `"applause"`, `"glass breaking"`, `"siren"`, `"laughter"`.
- `speakers` (`install speakers`) saves the transcript with a `speaker` on every word and segment, plus how long each person talks: ready for `video captions --speakers`, or to cut to whoever is speaking.

**graphics**: titles, motion graphics and your own drawings
```
title <out.mp4|.mov|.png> --text "Big title" [--subtitle "..."] [--duration 4] [--animation rise|fade|pop|slide|type|none] [--max-lines 3] [layout] [--brand brand.json] [--transparent]
lower-third <out.mov|.png> --text "Name" [--subtitle "Role"] [--duration 5] [--animation slide|fade|none] [--max-lines 2] [layout] [--brand brand.json]   see-through, for overlays
counter <out.mp4|.mov|.png> --to N [--from 0] [--decimals N] [--text "label"] [--prefix "$"] [--suffix "%"] [--duration 3] [--animation none] [layout]
captions <words.json> <out.mov|.png> [--style karaoke|pop|bold|minimal] [--position bottom|center|top] [--animation none|fade|pop] [--font F] [--size N] [--color C] [--highlight C] [--box C|none] [--uppercase] [--max-chars N] [--max-lines 2] [--margin 0.12] [--speakers] [--duration S] [--time S]
canvas <draw.mjs> <out.mp4|.mov|.png> --duration S [--width 1920] [--height 1080] [--fps 30] [--transparent] [--data file.json] [--audio sound] [--time S] [--brand brand.json] [--timeout 30]
render <page.html> <out.mp4|.mov|.webm|.gif> --duration S [--width] [--height] [--fps] [--transparent] [--data file.json] [--audio sound] [--timeout 30]
still <page.html> <out.png> --time S [--width] [--height] [--transparent] [--data file.json] [--timeout 30]
layout = [--align left|center|right] [--position top|center|bottom] [--size N] [--font "Bebas Neue"] [--color "#fff"] [--accent "#7C5CFF"]   (all take --width --height --fps)
```
- `title`, `lower-third`, `counter`, `captions` and `canvas` draw with Skia: fast, and no browser needed. Shadows and blurs cost almost nothing, so use them freely.
- The templates lay text out like a typesetter: lines break where the language allows (between Chinese and Japanese characters too), Arabic and Hebrew read right to left (a right-to-left lower third sits on the right), title lines are balanced, and text that would not fit the frame (a long title, a long name, one very long word) is made smaller instead of running off it; a `--size` that had to shrink, or a title made much smaller to fit (`--max-lines 1` on a long title), says so in `warnings`. Sizes follow the frame's shorter side, so a 1080x1920 phone title is as big as a 1920x1080 one, and on tall frames text sits clear of the apps' buttons. `--animation`: `rise` (words rise out of a blur, one after another), `fade`, `pop`, `slide`, `type` (one word at a time) or `none`. A `.png` shows the moment everything is in. `--color`, `--accent` and `--font` (the heading's font: a name or a `.ttf`/`.otf` file) override the brand for one graphic. A brand color that is not a color is an error, and a brand key joEdit does not know (`"colours"`) is named in `warnings`. `counter` lands exactly on `--to` with its decimals (99.95 → "99.95%"; `--decimals` to choose), its digits all the same width so it does not wobble, and answers `shows` (the final text). A brand font that is not installed falls back to Inter and is named in `warnings`.
- `captions` makes see-through captions from a transcript (`listen transcribe`, `voice speak --words`, or your own `{"words": [{"word", "start", "end"}]}`) to lay over a video with `video overlay`, with full control of their look: `--style` (as in `video captions`), font, size, colors (`--highlight` is the word being said), a box behind them (`--box`; `minimal` has one, `none` removes it), capitals, how much text one caption holds (`--max-chars`, `--max-lines`), the distance from the edge (`--margin`, part of the height; tall frames default to 0.2, above the phone apps' buttons) and how each caption comes in (`--animation`). Captions break at sentence ends, commas and pauses of 0.25 s or more; a phrase too long for one caption is cut into balanced parts (never one word left alone); `minimal` makes proper two-line subtitles, the other styles short phrases. Chinese and Japanese words are set with no spaces between them. A word never stays up more than about 1.5 s after it starts, however long the transcript says it lasts. A `.png` with `--time` shows one moment, to check the look first.
- `canvas` is for anything you can draw: charts, kinetic type, shapes, maps, generative art. Write a module that draws one frame; it is called for every frame with the time:
  ```js
  export default async function draw(ctx, t, info) {
    ctx.fillStyle = "#0B0B0F"; ctx.fillRect(0, 0, info.width, info.height);
    const grow = info.ease(info.clamp(t / 1.5));              // 0 → 1 over 1.5 s, gentle stop
    info.data.values.forEach((v, i) => { ctx.fillStyle = info.brand.colors.primary; ctx.fillRect(200 + i * 220, 900 - v * 50 * grow, 160, v * 50 * grow); });
    info.text(ctx, "Sales", info.width / 2, 80, { size: 96, font: "Bebas Neue", align: "center" });
  }
  ```
  `ctx` is a full Canvas 2D context (paths, gradients, `ctx.filter = "blur(8px)"`, `letterSpacing`, transforms, blend modes). `info` = `{width, height, fps, duration, frame, data, brand, audio, level, text(ctx, text, x, y, style), measure(ctx, text, style), ease(x), clamp(x), image(path)}` (in `text` and `measure` styles, brand names work as in the templates: `font: "heading"`, `color: "primary"`); `await info.image("logo.png")` loads a picture (cached; SVG too). With `--audio`, `audio` is `{bpm, beats, levels}` and `level` is this frame's loudness 0..1, for visuals that pulse with music; the sound goes into the video. A sound too short or too free to have a beat (an effect, a short voice line) gives `bpm: null` and no beats, and still has its levels. A frame that takes longer than `--timeout` seconds (default 30: an endless loop) stops the drawing with an error naming the line. Errors point at your file and line. The module runs in joEdit's own JavaScript engine (no Node needed). It can import its own files (relative, absolute or `file:` URLs, with `import.meta.url`), `node:fs`, `node:path` and `node:url`, and `@napi-rs/canvas` (joEdit's Skia canvas: `createCanvas` for offscreen canvases you can `drawImage`, `loadImage` for files, bytes and SVG, `Path2D`, `GlobalFonts.registerFromPath`); other npm packages are not there.
- `render` and `still` turn an HTML page into video in headless Chrome (install Chrome, or `install browser`): CSS animations, SVG, WebGL, GSAP if the page includes it. The page runs on a **virtual clock**, so renders are smooth and identical every time. `window.joedit` = `{time, fps, duration, width, height, data, audio}`, and `window.joedit.render = (time) => {...}` is called every frame. The joEdit fonts are available by name, and are loaded before the first frame (also when only a `<canvas>` uses them). Script errors, `console.error` and files the page could not load come back in `warnings`; a page whose script never finishes a frame is stopped after `--timeout` seconds (default 30).
  Real-time 3D in a page: add Three.js once (`joedit install three`), copy it next to the page (`cp -r joEdit/libs/three .`), then `<script type="importmap">{"imports": {"three": "./three/three.module.js", "three/addons/": "./three/addons/"}}</script>` and `import * as THREE from "three"` in a `<script type="module">`. Create the renderer with `preserveDrawingBuffer: true` and draw in `window.joedit.render`.
- `--transparent` with a `.mov` (ProRes 4444), `.webm` or `.png` output keeps a see-through background, ready to lay over video (titles then get a soft shadow so they read on footage). A `.jpg` cannot be see-through, so it is refused. Pictures keep the exact size asked for; videos are rounded to even sizes.
- A `.png` output (or `still`, or `canvas --time`) is a fast way to check a design before rendering the whole thing.

**fx**: GPU effects, particles and transitions (the raylib add-on: `install raylib`)
```
list                                        every effect, particle and transition, with its settings
apply <picture|video> <out> --effect bloom,grain|my.glsl [--set "bloom.radius=20,bloom.strength=1.5"] [--amount 1] [--lut look.cube] [--duration 5]
transition <first> <second> <out> --name cross-zoom|whip-left|cube|... [--duration 1] [--set "k=v"]
gallery <out.png> [--kind effects|transitions] [--input picture|video]   every effect or transition in one picture, to choose from
preview <picture|video> [--effect crt] [--set] [--amount] [--lut] [--seconds N]   a live window for a person to watch (Esc closes)
```
- Effects: looks (`bloom dream grain film vignette blur sharpen chromatic glitch crt vhs scanlines pixelate posterize halftone sketch neon light-leak letterbox tilt-shift`), color (`grade duotone tint bw sepia invert thermal night-vision`), distort (`fisheye mirror kaleidoscope wave heat shake`) and particles (`snow rain confetti embers dust bokeh fireflies`). Chain them in order with commas. `--amount` mixes the result with the original (0..1). Decoding, the GPU and encoding run at the same time, so effects on video run about as fast as the encoder.
- `--set` changes settings: `bloom.radius=20` for one effect, `strength=1.5` for every effect in the chain that has it (with `bloom,grain` that is both: name the effect to change one). Values are numbers, `"0.2 0.4"` for vectors, or `#ff8800` for colors. `list` shows every setting and its default. On footage that is already bright (snow, sky, white walls), `bloom` and `light-leak` wash out quickly: lower `strength` or raise `bloom.threshold`, and check a frame.
- `--lut look.cube` with `--effect lut` applies any `.cube` color look (from a colorist, a camera maker or a grading app).
- A picture in and a video out makes a clip of `--duration` seconds: snow over a photo, light leaks over a title card. Particles over a see-through picture (an empty transparent PNG, a cutout) make an overlay: a `.png`, or a `.mov`/`.webm` that keeps the transparency (see-through videos stay see-through too). SVG pictures work as inputs.
- Your own effect is a `.glsl` file with `vec4 effect(vec2 uv)` (uv 0..1, top-left is 0,0). Ready to use: `pixel(uv)`, `time`, `progress` (0..1 through the clip), `amount`, `resolution`, `ratio`, `random`, `noise`, `luma`, `mirrored`, `blurred(uv, px)`, `edges(uv)`, `lit(color, light)` (adds light; see-through areas show only the light) and `covered(color, rgb, k)` (lays a color over, by k). Example: `vec4 effect(vec2 uv) { vec4 c = pixel(uv); return vec4(c.rgb * (0.8 + 0.2 * sin(time * 6.0)), c.a); }`. Errors come back with your file's line numbers.
- Transitions: 74, from gl-transitions (`cube`, `cross-zoom`, `dreamy`, `ripple`, `swirl`, `burn`, `doorway`, `page-curl` …) and joEdit's own (`whip-left/right/up/down`, `zoom`, `flash`, `blur`, `spin`, `light-leak`, `glitch`). `gallery --kind transitions` shows each at a quarter, half and three quarters of the way. The sound crossfades too; the answer's `length` is the made clip's real length.

**movie**: a whole film from one JSON file
```
render <movie.json> <out.mp4> [--draft] [--sheet sheet.png]   → duration, scenes rendered/cached, time taken, a quality check, and a contact sheet
       [--codec h264|hevc] [--size WxH] [--fps N] [--quality CRF] [--audio-bitrate kbps]   (out.m4a, .wav or .mp3: the sound alone)
validate <movie.json>                       → every problem, each with a hint to fix it
templates                                   → starting points: short, ad, explainer, slideshow, lyric, podcast
template <name> <movie.json>                writes one; replace its placeholder files (validate lists them)
```
A movie file describes the film; joEdit does the cutting, transitions, layers, effects, sound mix, captions and look. Scenes render several at a time and each is cached in `.joedit-cache/` next to the movie file, so after changing one scene only that scene renders again. The finished picture is cached too: changing only sound (music, audio tracks, sfx, volumes) mixes the sound again and reuses the picture, which takes seconds. GPU transitions, caption overlays and transcriptions are cached the same way, so a re-render only redoes what changed. Each scene is encoded once (as a near-lossless working copy, `.mkv`) and the film once, at the end, at full quality (x264, as sharp as the usual "medium" preset in about half the time), so nothing loses quality on the way. Scenes, the music, the voice-over and the sound mix are made at the same time where they can be. `--draft` renders at a third of the size, quickly, for checking timing and layout (pixel-sized fx settings like grain and blur shrink with it, so the draft looks like a small copy). Paths are relative to the movie file; edits to files a canvas module or page imports or loads (helper modules, data, pictures, styles named in it) render its scene again.
Render options say how this render is written, so one movie file can be exported several ways: `--codec hevc` (x265, about as sharp in fewer bytes; tagged so Apple players open it; default `h264`), `--size 1280x720` (in the movie's shape: the film is laid out again at that size, text and pixel-sized fx settings scale with it), `--fps 25` (instead of the movie's), `--quality` (the encoder's CRF, 0 lossless to 51, lower is sharper; default 17 for h264, 22 for hevc) and `--audio-bitrate 128` (kbit/s, 32 to 512, for MP3 up to 320; default 192). An `.m4a` (AAC), `.mp3` or `.wav` output is the film's sound alone: the same mix and timing, no picture is finished (the scenes render as drafts, only for their sound, with nothing drawn on the GPU) and the picture options (`--codec`, `--size`, `--fps`, `--quality`) are ignored. With `--background`, `jobs list` shows the render's progress (scenes ready of all, then finishing the picture).
```json
{
  "size": "1920x1080",                     // or "1080x1920" (phone), "1080x1080" (square)
  "fps": 30,
  "brand": "brand.json",
  "look": "cinematic", "lookStrength": 0.8, // color grade for the footage (video and picture scenes; see video grade)
  "effects": {"vignette": 0.3},             // see video effects; on the footage (a letterbox frames the whole film)
  "fx": {"effect": "grain", "set": {"grain.strength": 0.08}},   // GPU effects over the whole film
  "scenes": [
    {"title": "Big title", "subtitle": "small line", "duration": 3,
     "layout": {"align": "left", "position": "bottom", "size": 120, "animation": "fade", "maxLines": 2, "color": "#ffffff", "accent": "#ff3366"}},
    {"video": "clip.mp4", "from": 2, "to": 8, "volume": 1, "fit": "cover", "transition": "cross-zoom", "speech": false},
    {"video": "wide.mp4", "from": 0, "to": 4, "speed": 0.5, "reframe": "follow"},   // slow motion, crop follows the subject
    {"image": "photo.jpg", "motion": "parallax", "duration": 4, "transition": {"type": "fade", "duration": 0.8},
     "fx": {"effect": "bloom,light-leak", "keys": [{"time": 0, "amount": 0}, {"time": 2, "amount": 1}]}},
    {"canvas": "chart.mjs", "data": {"values": [3, 7, 12]}, "duration": 5},
    {"html": "page.html", "duration": 4},
    {"color": "#000000", "duration": 1},
    {"video": "interview.mp4", "look": "warm",
     "text": [{"text": "Ada Lovelace", "subtitle": "Engineer", "at": 0.5, "duration": 3, "layout": {"animation": "fade"}}],
     "layers": [
       {"image": "logo.png", "x": 0.9, "y": 0.1, "width": 0.08, "opacity": 0.8},
       {"text": "Ada", "style": {"size": 64, "box": "#000000AA"}, "track": "ada-track.json"},
       {"video": "broll.mp4", "from": 3, "x": 0.8, "y": 0.75, "width": 0.3, "at": 2, "duration": 4, "fadeIn": 0.3,
        "keys": [{"time": 0, "scale": 0.8}, {"time": 0.5, "scale": 1}]},
       {"image": "flare.png", "width": 1, "blend": "screen", "keys": [{"time": 0, "x": 0.2}, {"time": 4, "x": 0.8}]}
     ]}
  ],
  "layers": [{"video": "hud.mov", "width": 1, "at": 2, "duration": 6},   // over the whole film (times from the film's start)
             {"image": "photo.jpg", "x": 0.25, "width": 0.5, "crop": {"left": 0.1, "right": 0.1}}],   // crop: hide 10% of each side
  "audio": [{"file": "music.mp3", "volume": 0.5, "duck": true, "loop": true, "fadeIn": 1, "fadeOut": 2, "from": 10},
            {"file": "clip.mp4", "from": 3, "at": 12, "duration": 4.5}],   // a video's own sound, 4.5 s of it
  "sfx": [{"type": "whoosh", "at": 2.9}, {"type": "boom", "at": 0, "volume": 1}],
  "voiceover": {"text": "Every great film starts with a voice.", "voice": "am_michael", "at": 0.5, "reverb": "room"},
  "music": {"score": "score.json", "volume": 0.7},   // or {"song": {"prompt": "...", "duration": 60}} or {"file": "track.mp3"}
  "captions": {"style": "karaoke", "position": "bottom", "speakers": true, "size": 64, "highlight": "#ffd400", "maxChars": 24, "animation": "pop"},   // or {"transcript": "words.json"}; true = defaults
  "beatSync": true,                        // move every cut to the nearest beat of "music" (or give a sound file)
  "master": "none",                        // keep the mix as given: no -14 LUFS, no limiter, no automatic ducking
  "notes": "free text for yourself"
}
```
(Comments above are explanations; JSON itself has no comments.)
- **Scenes** are one of `title`, `video`, `image`, `canvas` (your draw module, like `graphics canvas`), `html` (a page, needs Chrome) or `color`. Non-video scenes last 3 seconds unless `duration` is given. Image `motion` is a flat move (`zoom-in` (default), `zoom-out`, `pan-left/right/up/down`, `none`) or a 3D one: `parallax` (a push in), `parallax-orbit`, `parallax-pan-left/right`, `parallax-rise/fall`. Video scenes use `from`/`to` (or `duration`) and `fit`: `cover` fills the frame and crops the edges, `contain` shows the whole clip on a blurred copy of itself. `speed` (0.1–10) plays a video scene faster or in slow motion (sound too); the scene lasts `(to - from) / speed`. `"reframe": "follow"` crops a clip of another shape to the movie's shape, following the subject (`install objects`; the subject's path is cached per clip, like `video reframe --follow`). HDR clips (iPhone HLG, PQ) are tone-mapped to the film's normal colors. A title scene's `layout` sets `align` (left, center, right), `position` (top, center, bottom), `size` (pixels at full size), `animation` (rise, fade, pop, slide, type, none), `maxLines`, `color` and `accent` (the bar); a scene's `text` overlays are lower thirds (a name and its `subtitle`) unless `"style": "title"` makes them a centered title over the scene, and take the same `layout` (lower thirds animate with slide, fade or none). A canvas module that reads `info.audio` or `info.level` hears the movie's music from the moment its scene starts (beats, levels, loudness now).
- **Transitions** belong to the scene they lead into. Any fx transition works (`cube`, `cross-zoom`, `whip-left` …, with `"set"` for its settings), and so do ffmpeg's fast ones: `fade`, `fadeblack`, `fadewhite`, `dissolve`, `wipeleft/right/up/down`, `slideleft/right/up/down`, `smoothleft/right/up/down`, `circleopen`, `radial`, `pixelize`, `zoomin` and more (names that exist in both use ffmpeg's). Each transition overlaps the two scenes, so the film gets shorter by its duration.
- **Layers** go on top of a scene, in order: `image`, `video` (silent) or `text` (with `style`: `size` in pixels at full size, `font`, `weight`, `color`, `stroke`, `shadow`, `box`, `maxWidth`). Positions are fractions of the frame: `x`, `y` is the layer's center (default 0.5, 0.5), `width` is a fraction of the frame width (default 0.3). Also `scale`, `rotate` (degrees), `opacity`, `blend` (`normal multiply screen overlay add darken lighten soft-light hard-light difference color-dodge color-burn …`), `at`/`duration` (seconds within the scene), `fadeIn`/`fadeOut`, and `crop` (`{"left", "top", "right", "bottom"}`: the part of the source hidden from each side, as fractions of it; the layer keeps its place and size, so `x`, `y` and `width` are still the whole source's and only the rest shows). `keys` animate `x, y, width, scale, rotate, opacity`: each key is `{"time": seconds from the layer's start, ...values}` and values glide smoothly between keys. `track` (a `look track` file of this scene's video) makes the layer follow that thing; `x`/`y` then become offsets and `anchor` (`top` (default), `center`, `bottom`) picks where it sits on the box. The movie's own `layers` work the same way but lie over the whole film, across cuts and transitions (a HUD, a logo bug, a frame), with `at` counted from the film's start; they have no `track`.
- **fx** (on a scene or the whole film): `"bloom,grain"` or `{"effect": "...", "set": {...}, "amount": 1, "lut": "look.cube", "keys": [{"time": 0, "amount": 0}, ...]}`. Your own `.glsl` files work here too.
- **Look:** the film's `look` and `effects` (vignette, grain, glow, chromatic, sharpen) go on the footage (video and picture scenes) under any text; titles, canvas, html and color scenes keep their exact brand colors. A `letterbox` frames the whole film. Give a graphic scene its own `look` (or `fx`) to change it too.
- **Sound:** scene sound, `audio` tracks and `sfx` are mixed together and set to -14 LUFS, with true peaks held under -1 dB in the finished file. Tracks with `"duck": true` go quiet while people speak: in the voice-over, speech tracks (no `duck`), and scenes whose own sound is speech (found by listening; B-roll wind, traffic or a band playing leaves the music up). Say it yourself with a video scene's `"speech": true` or `false`. Tracks also take `pan` and `reverb`. `at` is seconds from the start of the film (0 or more; to start partway into a file, use `from`); `to` is where to stop in the file, or `duration` how long it plays (0.01 s or more). A video file works as a track too (its sound; one without sound is left out, with a warning; a file that cannot be read is an error). `"master": "none"` keeps the mix exactly as given, as an editor's timeline plays it: no loudness change or limiter, and music ducks only where a track says `"duck": true` (`music` then ducks only with `"duck": true` too); the check lists its loudness under `expected`. Only a sum that would clip is turned down as a whole. A mono sound plays at full level on both sides, as a browser plays it.
- **Music** is made once and cached: a `score` is composed (with exact beat times for `beatSync`), a `song` is generated by the song pack, a `file` is used as it is. It ducks under speech unless `"duck": false`, and fades out over 2 seconds unless `fadeOut` says otherwise.
- **Voice-over** is spoken with Kokoro, mixed in like an audio track (music with `duck` goes quiet under it), and cached. `reverb` puts it in a room.
- **Captions** use the transcript if given, else the voice-over's own word times, else they transcribe the film's speech (cached). `"speakers": true` colors each speaker (from the transcript's `speaker` fields, or found with `install speakers`). They take the `graphics captions` settings too: `font`, `size`, `color`, `highlight`, `background` (or `"none"`), `uppercase`, `maxChars`, `maxLines`, `margin` (part of the frame's height) and `animation` (none, fade, pop). No word stays up longer than 1.5 s, and a warning says when a transcript runs past the end of the film (is it for this one?). Captions at the bottom move to the top of the frame while a lower third is on screen (whole sentences, as TV subtitles do), so they never cover a name or its subtitle.
- After rendering, the result includes `check` (black frames, frozen picture, silence, loudness) and `warnings`, e.g. a voice-over longer than the film, music that runs past the end without a `fadeOut`, or a film over 25 Mbit/s (heavy grain). What the movie file explains (a title or chart holding still, a black color card, silence over scenes with no sound of their own where nothing else plays, a film with no sound sources) is listed under `check.expected` instead of `problems`. `--sheet` saves a contact sheet of the result in the same step.

**voice**: speech, voice cloning and stems
```
speak <out.wav> --text "..." [--file script.txt] [--voice af_heart] [--speed 1] [--words words.json] [--engine kokoro|say]
voices                                      → Kokoro voices (with descriptions) and the macOS say voices
clone <out.wav> --sample voice.wav (--text "..." | --file script.txt) --consent "who agreed, and when" [--emotion 0.5] [--pace 0.5]
stems <music> <folder> [--only vocals|drums|bass|other]   → vocals.wav drums.wav bass.wav other.wav
```
- `speak` uses Kokoro (`install kokoro`): natural voices in American and British English, plus Spanish, French, Italian and Portuguese. Good picks: `af_heart` (warm), `am_michael` (warm male), `bm_george` (classic narrator), `af_bella` (lively). `--words` saves the time of every word, ready for `video captions --transcript` (or a `.srt`/`.vtt` file); every word keeps the script's own spelling (names like "joEdit", numbers like "3.0.0"). `--engine say` uses the built-in macOS voices (any language they have). `--speed` is 0.5-2. Emoji are left out (a voice would read their names). Kokoro voices read the Latin alphabet: a few words in another script are left out with a warning, and text mostly in another script (Japanese, Arabic …) is refused with what to use instead. Long sentences are spoken whole: a sentence too long to say at once is split at a comma or a space.
- `clone` (`install clone`, Chatterbox, runs inside joEdit on the CPU) speaks new words in the voice of a 5–20 second sample, in English. It needs `--consent` with a sentence about whose voice it is and that they agreed; that statement is saved in `<out>.consent.txt` (with a fingerprint of the sample) and in the file's metadata, and the speech carries Chatterbox's inaudible Perth watermark. `--emotion` 0.25 (calm) … 1 (very expressive); `--pace` lower is slower and more deliberate (0 = plain, no guidance); both are 0..1. One clone says up to 40 s: clone a long script in parts. A sample under 2 seconds, or with no sound, is refused. The first clone in a run loads the models (`loadSeconds`); clones after it in the same run (a movie's lines) start at once.
- `stems` (`install stems`, Demucs v4) splits any song or video sound; about 1.5 s of work per 10 s of music on an Apple Silicon processor. `--only vocals` gives `vocals.wav` and `without-vocals.wav`: voice isolation from noisy footage, karaoke backing tracks, remixes, or ducking a song's music under new speech.

**music**: write music as a score, or generate whole songs
```
compose <score.json> <out.wav|.mp3|.mid> [--stems folder]   play a score: real instruments, synths, a mix and a master (install instruments)
check <score.json>                          → what to fix in the writing, with bar numbers (no sound needed, instant): run it before every compose
instruments                                 → instruments, synths, roles, drum sounds, kits, drum styles, rhythms, voicings, chords, keys, amps, genres, masters
starters / starter <genre> <score.json>     a written arrangement to start from: pop, lofi, edm, jazz, rock, cinematic, hiphop, folk, orchestral, ambient, rnb, trap, house, synthwave, funk, ballad, corporate, dnb
review <song> [--reference track.mp3] [--genre lofi] [--stems folder]   → what a producer would fix in the mix and in the music, and how sure it is
song <out.wav> --prompt "style, mood, instruments, voice" [--lyrics lyrics.txt] [--duration 30] [--bpm N] [--key "A minor"] [--time 4] [--seed N] [--model turbo|sft|base|xl] [--takes 1]
sing <instrumental> <out.wav> --lyrics lyrics.txt --prompt "the voice" [--vocals voice.wav] [--language en] [--takes 1]   vocals over your own music
repaint <song> <out.wav> --start S --end S --prompt "..." [--lyrics lyrics.txt]   remake one part of a song, keep the rest
produce <track> <out.wav> --prompt "the production" [--strength 0.5]   play your composed track again as a produced recording (song pack)
```
A score is JSON. You are the composer: you write the harmony, the melodies and the arrangement; joEdit voices the chords, plays every part like a player of its role would, and mixes and masters it. A real (short) song:
```json
{
  "tempo": 96, "key": "A minor", "master": "pop",
  "motifs": { "hook": "-:0.5 E5:0.5 G5:0.75 E5:0.25 D5:1 C5:1" },
  "sections": [
    { "name": "verse",  "bars": 8, "chords": "Am7 | Fmaj7 | C | G/B", "energy": 3 },
    { "name": "pre",    "bars": 4, "chords": "Dm7 | Em7 | Fmaj7 | Gsus4 G", "energy": 3 },
    { "name": "chorus", "bars": 8, "chords": "C | G/B | Am7 | F . Fm .", "energy": 4 }
  ],
  "tracks": [
    { "instrument": "piano", "rhythm": { "verse": "ballad", "default": "pop-piano" } },
    { "instrument": "finger bass", "rhythm": "lock", "sections": ["pre", "chorus"] },
    { "instrument": "strings", "role": "pad", "sections": ["chorus"] },
    { "instrument": "synth:lead", "melody": { "chorus": "$hook $hook+1 G5:1.5 E5:0.5 C5:2 -:4 $hook $hook[:3] -:0.5 A5:2 G5:4 -:4", "verse": "-:1 A4:0.5 C5:0.5 E5:2 D5:1 C5:1 A4:2 -:0.5 G4:0.5 C5:1 E5:1.5 D5:0.5 D5:4" } }
  ],
  "drums": { "style": "pop" }
}
```
- **Harmony per section.** `chords` on a section (or on the score, for every section that has none) is the song's harmony; every part without its own `chords` plays it. One chord per bar, or with bar lines: `"C G/B | Am7 | F . Fm ."` (a bar's chords share it; `.` holds the chord before). `beatsPerChord` changes the default. Three chords in a 4/4 bar share it evenly (1⅓ beats each, which `check` flags): write `"C . F G"` for 2 + 1 + 1. `N.C.` is no chord: the parts that follow the harmony rest there (the drums play on). Give the verse, pre-chorus, chorus and bridge their own progressions: one loop through every section is what makes music sound generated (`check` flags it). A part can still have its own `chords` (looping, as before), or one per section `{"verse": "...", "chorus": "..."}`.
- **Chords**: triads, `m`, `5`, `dim`, `aug`, `sus2`, `sus4`, `6`, `m6`, `6/9`, `7`, `maj7`, `m7`, `m(maj7)`, `m7b5` (`ø`), `dim7` (`o7`), `7sus4`, `add9`, `9`, `maj9`, `m9`, `9sus4`, `7b9`, `7#9`, `7#11`, `7b13`, `7alt`, `maj7#11`, `maj7#5`, `madd9`, `mmaj9`, `add13`, `9#11`, `13b9`, `13#11`, `13sus4`, `7b9b13`, `7#9b13`, `7#5#9`, `7b9#11`, `11`, `m11`, `13`, `m13`, `maj13`; also written `Cmaj`, `CM7`, `Cma7`, `CΔ7`, `Cmin7`, `Cmi7`, `C-7`, `Cm(add9)`, `C7sus` (= `7sus4`), `C9sus`, `Cm7-5` (= `m7b5`), `C7-9` (= `7b9`), `C7+5`. `C/E` puts E in the bass (the bass plays E; its fifth is still the chord's G).
- **Melody**: `"E5:0.5 G5 >A5:1.5 C6' D6_ -:0.5 E5+G5:2"`: each note is 1 beat unless `:length` (`0.5`, `1.5`, `1/3` for triplets); `-` (or `-:2`) is a rest and rests count, so a phrase keeps its length; `>` accents, `'` is short (staccato), `_` slurs into the next note (on a section's last note: tied over the bar line, so `"G5:4_"` two beats before the end rings two beats into the next section), `@100` sets a velocity, `+` plays notes together, `|` is a bar line for your eyes. Without `@` the playing shapes itself: downbeats stronger than off-beats, a rise to the phrase's high note, a softer last note. A melody loops through its section, so **count its length**: whole bars, and the section's length or a length that divides it (4, 8, 16, 32 beats in 4/4). Half a beat too many or too few and every repeat lands off the bar line or the end is cut off; `check` gives each melody's length, section and bar. `melody` can be one per section (`{"verse": ..., "chorus": ..., "default": ...}`; a section with no entry and no `default` rests). `pickup: 1` starts each section's melody a beat early (the pickup notes are the first beat of the melody, which stops a beat before the section ends); in the song's first section there is no beat before it, so those notes are left out (`check` says so). Write phrases that start off the beat, anticipate the bar line and breathe; `check` flags a melody that only plays on the beat or repeats one phrase.
- **Exact notes and the form**: `"notes": [["C4", 0, 1], ["E4", 1, 0.5, 100]]` is [pitch, beat, length in beats, velocity 1-127]. In a score without sections the notes play from the part's `start`, and `"repeat": 4` plays them 4 times, every `"length"` beats (default: whole bars). In a score with sections, beats count from each section's start and the notes play again in every section the part plays in; a note past the end of every such section **never plays**, and `repeat` does nothing (`check` names both). `"at": "song"` on the part counts beats from the song's start instead (each section plays the notes that fall inside it; `repeat` and `length` work again): use it for hits and stings at exact times. `"bars"` on the score is the song's length without sections (default: the longest part); with sections it is their sum. `"beatsPerBar"` counts quarter-note beats: 4 (default), 3 for 3/4, 5 or 7 for odd meters (drum styles are read bar by bar, so their downbeat stays on beat 1); 6/8 and 12/8 are `2` and `4` with triplet notes (`:1/3`, `:2/3`) or `"swing": 0.66`. To fit music to picture: bars = seconds × tempo / 60 / beatsPerBar; the result gives every section's `start` in seconds. Per-section maps (`melody`, `chords`, `rhythm`, `filter`) use the exact section names (capitals too; `check` flags a name that matches none): a section a map does not name (and no `"default"`) is a rest for `melody`, `chords` and `rhythm`, and no filter for `filter`.
- **Endings**: `"ending"`: `ring` (default: the band lands a final chord on the downbeat after the last bar, with a crash and kick when the drums play, and it rings through the tail; a quiet ending without drums lets its last chord ring on), `button` (a short final hit), `fade` (the last four bars and the tail fade out) or `cut` (stops on the bar line: for loops). `"tail"` is the seconds after the music for the ring (default 2; `hall` 3.5, `cathedral` 5, no space 1.5); only its last third fades.
- **Motifs**: name an idea in `"motifs": {"hook": "..."}` and develop it in melodies: `$hook` as written, `$hook+2` / `$hook-1` moved by scale steps (needs `"key"`: `"A minor"`, `"F"`, `"D dorian"`, `"E phrygian"`, `"G mixolydian"`, `"harmonic minor"` …; a section can change `key`), `$hook^-12` moved by semitones, `$hook*2` twice as slow, `$hook[:3]` its first three notes (`[2:]` from the third), `$hook!` upside down, `$hook<` backwards; combine them (`$hook[:4]+1`). Call and answer, sequence and fragment are how hooks are built.
- **Roles** set level, register, space and processing: `lead` (the melody: on top, the loudest after the drums, chords stay under it), `counter` (a second line, a little under the lead), `chords`, `pad` (wide, behind), `bass`, `perc`, `fx`. joEdit infers the role (a `melody` is a lead, a bass instrument or bass rhythm is the bass, held chords on strings/choir/pads are a pad); set `"role"` to say otherwise. The mix balances every part by its role, measured where it plays; `volume` is a trim around that (0.8 as balanced, 0.4 = 6 dB under, 1.6 = 6 dB over, 0 = muted). `pan`, `send` (reverb, 0..1) and `delay` (the tempo delay, 0..1) have role defaults; pads and comping electric pianos, organs and guitars play as two takes left and right.
- **Rhythms** (how a part plays the harmony; quiet sections play a sparser version, energy 4-5 a busier one): keys `pad` (held, common notes tied), `swell`, `block`, `pop-piano`, `ballad`, `arp`, `ostinato`, `tremolo`, `lofi-stabs`, `neo-soul`, `gospel`, `house-stabs`, `stabs`, `pulse`, `charleston`, `jazz-comp`, `freddie-green`, `reggae-skank`, `picking`; guitars `strum`, `folk-strum`, `pop-strum`, `funk-16ths`, `rock-8ths`, `chug` (palm-muted); bass `lock` (plays with the kick, walks up into chord changes; `bass` is the same), `root`, `root-8ths`, `octaves`, `offbeat` (house), `walking` (jazz), `808` (with the kick, sliding), `motown`, `ballad-bass`, `pedal`, `syncopated`. Or write your own 16th-note pattern: `"x--x--x-..x-x---"` (`x` hit, `X` accent, `o` soft, `-` hold, `.` rest; `1`-`9` one note of the chord; `d`/`u`/`m` down/up/muted strum; `R` bass note, `5` `3` `7` `8` fifth/third/seventh/octave, `a` approach note). A hit held into the next chord, or just before it, plays the new chord (a push).
- **Voicing**: chords are voiced like a player would: each chord moves the fewest semitones from the last (common notes kept), in the part's register, under the melody, never muddy low down. `voicing`: `close` (keys), `open`/`spread` (pads, strings), `rootless` and `shell` (jazz), `guitar` (real 5-6 string shapes; guitars use it), `power`, `root` (plain root position). `octave` moves a part's register (4 = around middle C; a bass part's 2).
- **Instruments**: any General MIDI name (`acoustic grand piano`, `cello`, `warm pad` …) or short names (piano, rhodes, wurlitzer, organ, guitar, electric guitar, bass, upright bass, synth bass, strings, violin, viola, cello, harp, choir, trumpet, brass, horn, sax, flute, lead, pad, vibes, bells, glock, celeste, music box, marimba). Built-in synths: `synth:supersaw`, `synth:saw`, `synth:square`, `synth:sub`, `synth:808` (punchy, sustained, glides between overlapping notes), `synth:reese`, `synth:pad`, `synth:pluck`, `synth:keys` (FM electric piano), `synth:bell`, `synth:lead` (mono, gliding, vibrato). `pluck` is a tuned plucked string (palm-muted on `chug`): with an amp it is the rock and metal guitar. `"filter"` on any part is a lowpass in Hz, per section and swept: `{"intro": [300, 1200], "build": [1200, 9000], "default": 16000}` (the filtered intro that opens into the drop). `"sounds"`: `generaluser` (default) or `musescore` (fuller orchestra), or any `.sf2`/`.sf3`.
- **Performance**: melodies and sustained parts are shaped by the phrase, not the note: every note speaks on its attack (horns, reeds and synth leads at full voice; strings lean into a phrase's first long note by under 3 dB), the phrase rises a little to its middle and its last long note tapers. Pads and the `swell` rhythm swell into each chord. Solo strings and winds add vibrato, pianos are pedalled at each chord, sustained melodies are legato. `"feel"`: `natural` (default), `tight` (programmed music), `loose`, `laidback` (snare and keys behind the beat: hip-hop, lo-fi, neo-soul), `pushed` (rock), `exact` (the grid as written); a part can have its own. Feel is a consistent pocket with a little drift, not random error. `"swing"`: 0.5 straight … 0.66 triplet, `"swingNote": 16` for 16ths. `"seed"` changes the performance; the same seed plays and sounds the same every time.
- `drums`: a `style` (`rock`, `pop`, `halftime`, `four-on-floor`, `house`, `techno`, `disco`, `hiphop`, `boombap`, `lofi`, `trap`, `rnb`, `funk`, `dnb`, `shuffle`, `ballad`, `country`, `synthwave`, `reggaeton`, `afrobeat`, `bossa`, `jazz`, `brushes`, `waltz`, `cinematic`), or your own `pattern`: `{"kick": "x...x...x...x...", "snare": "....x.......x...", "hat": "x.x.x.x.x.x.x.x."}`, each character a 16th (`x` hit, `X` accent, `o` soft, `1`-`9` a velocity, `r` a 32nd double, `t` a triplet roll, `.` rest; 32 characters = 2 bars). `kit`: `standard`, `room`, `power`, `electronic`, `808`, `dance`, `jazz`, `brush`, `orchestral` (SoundFont kits), `synth` (a synthesized drum machine: a 909-style kick with its pitch sweep and click, noise snare, clap, metallic hats) or `synth808` (the same with a long 808 kick tuned to the key). Each style has a default: `four-on-floor`, `house`, `techno`, `dnb`, `synthwave` and `reggaeton` play `synth`, `trap` and `rnb` play `synth808`, acoustic styles a SoundFont kit. The drummer phrases: lighter in quiet sections, a ride when full on, a fill or kick push every 4 bars, a bigger fill every 8, a crash on 8-bar phrases, ghost notes; `"fills": false` turns that off. Fills into a new section come from the style's own drummer (rock tom runs, funk ghost-note runs, a hip-hop kick-out, trap hat rolls, electronic snare rolls, jazz set-ups), chosen with the seed and longer for a bigger lift in energy. Drums: kick, kick2, snare, snare2, rim, clap, hat, pedalhat, openhat, crash, ride, ridebell, splash, china, hightom, midtom, lowtom, floortom, tambourine, cowbell, shaker, conga, lowconga, bongo, clave, woodblock, triangle.
- **Sections** give a song its form: `{"name": "chorus", "bars": 8, "chords": "...", "drums": "rock", "energy": 4, "into": "fill"}`; parts play in all sections unless `"sections": ["chorus"]`. `energy` (1-5, default 3) changes pattern density, voicing width, drum phrasing, velocity and the section's level (1.5 dB a step). `into` says how the section before leads in: `fill` (default with drums on both sides), `build` (a roll in the style's way, the kick drops out, a riser), `riser`, `reverse` (a reversed cymbal swelling into the downbeat), `drop-out` (the drums stop for the last bar), `stop` (the whole mix drops out for a beat) or `none`. `start` on a part is an entrance offset inside each section. The result lists each section's `start` in seconds.
- **Mix and master**: one shared reverb (`"space"`: `plate` (default), `room`, `studio`, `hall`, `cathedral`, or `false`) and a dotted-8th tempo delay, low cuts so only bass and kick own the low end, a 300 Hz dip on chords and pads, presence on the lead, gentle saturation on the bass, glue on the drums. The space is set to be heard: a lead's reverb sits about 15 dB under it on a plate, and the master preset says how wet the genre is (`cinematic` and `ambient` wetter, `acoustic` and `jazz` a little, `edm` and `hiphop` drier and closer). The melody is set against the band, section by section: a lead sits about 2 dB under everything else that plays with it (3 for `lofi`, `cinematic`, `ambient`; a counter-line 4 dB further in), so it stays on top as the arrangement fills up. The music (not the melody or drums) ducks under the kick. Everything stays 32-bit float until the limiter, the song lands within 0.1 LU of the master's loudness (0.5 LU for an encoded file such as .mp3), and the finished file's true peak stays under -1 dB (a sting shorter than 0.4 s is leveled by its loudness while it plays; a silent score stays silent). `"master"`: `balanced` (default), `pop`, `edm`, `hiphop`, `rock`, `lofi`, `acoustic`, `jazz`, `cinematic`, `ambient`, tweaks `{"preset": "edm", "duck": 8, "high": 2}` (`duck`, `ratio` 1 to 20, `threshold` -60 to 0 dB, `low`, `high`, `lufs` -70 to -5), or `false` (standard loudness only). The result has `balance` (each stem's measured loudness in the mix against the drums, where it plays, after the dynamics, ducking and ending) and `balanceBySection`, `space` (dB of each group's reverb under it: `lead`, `band`, `drums`, and the `delay`), `doubled` (the parts played as two takes, tuned a hair apart: keys and organs 2 cents, guitars, strings and pads 7) and `advice` from `check`. `--stems folder` saves every part, the drums, the reverb and the delay (they add up to the mix before the master) plus `stems.json` (each stem's measured `level`). `.mid` output keeps the notes, the expression, pedal and balance for any music app, with up to 15 parts plus drums; synths and the synthesized kits become their nearest General MIDI sound (`pluck` a steel guitar, or an overdriven or distortion guitar through an amp), and filters, doubles, effects and the space are not in it.
- `check` reads a score in milliseconds and says what a producer would, with the bar: a melody whose length was miscounted (it loops off the bar line or is cut off), section names in per-section maps that match no section (`"Chorus"`, `"chorous"`: that part never plays there), two leads playing at once, melody notes held on the beat a half step against the chord, a bass that leaps more than a 9th or misses the chord on beats 1 and 3, a song that stops dead, notes that never play (past every section, `repeat` with sections, a first-section pickup), uneven chord bars, a drum pattern that drifts in an odd meter, a bass locked to a ducked four-on-the-floor kick; and the same chords in every section, chords that jump (average voice movement), a melody under or inside the chords, a melody always on the beat or repeating one phrase, a bass that misses the kick, muddy low chords, notes outside an instrument's range (by name), bass under E1, the whole band repeating itself note for note, keys that do nothing (`volum`, with the JSON path) and a value of the wrong type (`sections[0].energy: invalid type`). `compose` puts the high and medium ones in `advice`. `check` cannot hear: listen with `review --stems` too.
- **Starters** are written arrangements, each with its `notes` (what makes it work: the harmony per section, how the hook develops, the roles): change the melody, the chords and the sections to make it yours, keeping what the notes describe.
- `song` (`install song`, ACE-Step 1.5) makes a full produced song from words: genre, mood, instruments and voice in `--prompt`; lyrics use section tags (`[verse]`, `[chorus]`, `[bridge]`). An instrumental gets section tags for its length so it has a form. Without `--bpm`, a genre the prompt names sets a usual tempo (lo-fi 80, house 124, drum and bass 174 …); `--key` and `--time` pin the key and meter. It is strongest at pop, electronic, hip-hop, ambient, cinematic and singer-songwriter; for exact timing, rock or metal, compose instead. `--model`: `turbo` (default, 8 steps), `sft` (closer to the prompt, `--guidance`, 32 steps), `xl` (the bigger sft, ~20 GB on Apple Silicon) or `base`; add them with `install song --extra sft,xl,base`. `--takes 3` makes three and keeps them all next to the output (`song-take1.wav` …) with what `review` hears in each; the output is the take with the fewest problems review names (mix, then music), which is a rule, not taste: listen and copy the one you like over it. The result's `duration` is the real length. `sing` (`install song --extra base`) writes a lead vocal over your instrumental (the beat, chords and section times stay yours); `--vocals` saves the voice alone; `--language` says the lyrics' language. `sing` follows lyrics loosely, `song` closely: check with `voice stems` + `listen transcribe`. `repaint` remakes `--start`..`--end` of a song and keeps the rest exactly (the original samples outside, matched and crossfaded at the edges). `produce` (ACE-Step "cover") plays a composed track again as a produced recording: compose the exact form, chords and timing, then `produce song.wav produced.wav --prompt "warm lo-fi, dusty Rhodes, tape" --strength 0.5` (higher keeps more of your track).
- `review` listens to any song and answers in two parts, each with its `confidence`, plus a `summary`; there is no single score or "ready" verdict, so listen to what it names and decide. `mix` (measured from the file): loudness and true peak, squashed dynamics, a thin/boomy/muddy/dull/harsh balance against a typical mix of `--genre` (pop, edm, house, hiphop, trap, rnb, lofi, rock, metal, jazz, folk, acoustic, country, cinematic, orchestral, ambient, funk, synthwave, ballad, corporate, dnb; each with what is normal for it) or a `--reference` track, mono or too-wide stereo, a silent start. `music`: no build, an abrupt end, the harmony looping one short progression from start to end, and `melodyProminence` (how far the strongest line stands clear of the next voice at its clearest: about 10 dB and more with a tune on top, 7 and under when it is buried or there is none; an estimate). Without stems the music is heard from the mix alone (`confidence: "low"`): a buried melody, wrong notes or a melody stuck on the beat can be missed. With `--stems` (a `compose --stems` folder) it measures the melody against the band (`melodyOverBand`), melody notes that rub a half step against the chords, a melody that only starts on the beat, the tuning of the melodic parts and whether the bass lands with the kick.

**Songwriting: what the tools give you**
- **Ways to make it:** `compose` gives exact control (every note, beat and section time), so it suits music cut to picture and any style you can write down. `song` gives a fully produced, sung track from words. Mixing them works too: compose an instrumental and `sing` over it, `produce` it as a recording, `repaint` part of a generated song, or use `voice stems` to take a generated song apart and rebuild it in a score.
- **What makes a score sound written, not generated:** sections with their own harmony (a verse that sets up, a pre-chorus that lifts, a chorus that lands, a bridge somewhere new); a hook built from a motif that answers and develops (`$hook`, `$hook+1`, a new ending); melodies that start off the beat and leave space; a counter-line or new part the second time a section comes round; contrast in energy (sparse verse, full chorus, a drop-out before the last chorus). Plenty of great music breaks these on purpose: a hypnotic loop, a drone, a through-composed cue. Run `check` and `review --stems` and decide.
- **Lyrics and prompts:** section tags (`[verse] [chorus] [bridge] [break]` …) steer the shape of a `song`; lines of similar length sing more naturally. The `--prompt` takes any description: genre or blend of genres, era, mood, voice, instruments, production ("lo-fi tape hiss", "huge stadium reverb").
- **Listening:** `review --genre` knows that lo-fi is dark and EDM is dense; `--reference` compares with a track you choose; `listen bands`, `listen loudness` and `look` the rest. `--takes` and different seeds give you options to choose from. Starters pass `check` and `review`; that only means nothing measurable is wrong, so listen before you ship.

**3d**: real 3D scenes rendered by Blender (free; `doctor` shows how to install it)
```
render <scene.py> <out.mp4|.mov|.webm|.png> [--duration 4] [--frame 1] [--width 1920] [--height 1080] [--fps 30]
       [--engine eevee|cycles] [--samples N] [--draft] [--transparent]
title <out.mp4|.png> --text "TITLE" [--subtitle "..."] [--color "#hex"] [--background "#hex"] [--font "Bebas Neue"] [--brand brand.json] [--duration 4]
turntable <model.glb|.gltf|.obj|.fbx|.stl|.ply> <out.mp4|.mov|.webm|.png> [--duration 6] [--turns 1] [--background "#0B0B0F"]
```
A scene is a short Python script. It starts with a dark sky, a camera looking at the middle and soft studio lights (each replaced as soon as your script makes its own), and has these ready to use:
```python
shape(kind, location=(0,0,0), size=1, rotation=(0,0,0), material=None, bevel=0)   # cube sphere cylinder cone torus plane monkey
text3d(text, size=1, depth=0.15, bevel=0.02, font="Bebas Neue", material=None, location=(0,0,0), rotation=(90,0,0))   # font: joEdit's name or a .ttf/.otf path; outlines are cleaned so a bevel never spikes
load(path, size=2.0, location=(0,0,0))     # import a model, scaled to `size` meters and standing on the ground
material(color="#FFFFFF", metal=0, rough=0.4, glow=0, glass=False)
ground(color, reflect=0, shadow_only=False)   sky(color, top=None, strength=1)   # the camera sees the sky's exact color; a bright one only lights the scene softly
studio_light(style="soft")                 # soft bright dramatic sunset cool
camera(location=(0,-8,2), target=(0,0,0.5), lens=50)
color_view("Standard")                     # colors exactly as given; the default "AgX" softens highlights but dulls colors
orbit_camera(target, radius=8, height=2, turns=1)
keyframe(obj, "location" | "rotation_euler" | "scale", {1: value, seconds(2): value}, ease=True)
FPS, FRAMES, WIDTH, HEIGHT, seconds(s), hex_color("#hex"), bpy   # bpy = all of Blender's Python API
```
Example scene, a gold ball dropping next to a slowly turning glass cube:
```python
sky("#0E1A2B", top="#2B4C7E")
ground("#0E1A2B", reflect=0.4)
ball = shape("sphere", location=(-1.2, 0, 0.5), material=material("#E8B04A", metal=1, rough=0.2))
cube = shape("cube", location=(1.2, 0, 0.5), material=material("#9AD1FF", glass=True), bevel=0.05)
keyframe(ball, "location", {1: (-1.2, 0, 3), seconds(1): (-1.2, 0, 0.5)})
keyframe(cube, "rotation_euler", {1: (0, 0, 0), FRAMES: (0, 0, 180)}, ease=False)
studio_light("sunset")
orbit_camera(radius=7, height=2.5, turns=0.25)
```
- Units are meters (things about 1–3 m across look right with the default camera), angles are degrees, Z is up, the camera looks toward +Y.
- `eevee` renders in seconds and looks great. `cycles` traces real light (glass, caustics, soft shadows); its first render on a machine compiles GPU code for a few minutes, after that it is quick. `--draft` (half size, few samples) is for checking motion; `render` to a `.png` with `--frame N` checks one moment.
- An error in the script comes back with the script's own line number. What the script `print`s comes back under `printed` (and with the error), handy for measuring a scene from Python.
- `--frame N` with a `.png` renders frame N of a scene that is `--duration` long, so `FRAMES` and `seconds()` mean the same as in the video.
- `--transparent` with `.mov`, `.webm` or `.png` keeps only the objects, ready to lay over video (with `--engine cycles`, `ground(shadow_only=True)` keeps their shadows too). A `.jpg` cannot be see-through, so it is refused.
- `title` and `turntable` show colors exactly (`#FFFFFF` is white, brand colors match 2D titles and cards). `title --brand` uses the brand's colors, its heading font for the title and its body font and text color for the subtitle; a long subtitle is made smaller to fit. Fonts are joEdit's by name (`"Bebas Neue"`, `"Montserrat"`, `"Inter"`, `"Playfair Display"`, `"JetBrains Mono"`), an installed font by its file name (`"Arial"`), or a `.ttf`/`.otf` path. An unknown font, or text the font has no letters for (Chinese in a Latin font), is an error rather than empty boxes. Blender's 3D text cannot join letters or write right to left, so Arabic, Hebrew and the Indic and Southeast Asian scripts are refused (in `title` and `text3d`): make those words with `graphics title` (a see-through `.mov`) and lay them over the 3D render with `video overlay`. A white or light `--background` is a clean studio backdrop: the objects stay lit by the studio lights and a white product stays visible on it. `title` and `turntable` both default to the brand background `#0B0B0F`.
- Ideas: 3D logo reveals (`title`), product spins from a model (`turntable`), charts as 3D bars (`shape("cube")` scaled by data), a generated picture on a `plane` as a backdrop, exporting what you build (`bpy.ops.export_scene.gltf(filepath=...)`) for Three.js pages.

**top level**
```
doctor                                      tools, libraries, machine (RAM, GPU memory, free disk), and what can be added
check <file>                                quality report with fix commands
packs                                       AI models, assets and packs: which are installed, and which run here (supported)
install <name>                              add one (the only command that downloads)
bench [--only image,song] [--save bench.json]   time, RAM and GPU memory of each installed pack, cold and warm
jobs list | wait <id> [--timeout 3600] | cancel <id> | stop   background jobs (--background) and loaded packs; cancel also stops what the job started
```
- `bench` runs one fixed job per pack (and for `clone`) twice: cold (loading the models) and warm. Use it to see what this computer can do before planning heavy work, and to compare computers. On a 24 GB Apple Silicon laptop: a 768×768 picture 28 s, a 30 s song 98 s cold and 47 s warm, a cloned sentence 8 s cold and 4 s warm (on the CPU; a `voice clone` command takes about 10 s, loading included).

## Examples
Ideas for combining commands, not fixed recipes.

**Tighten a talk**
```
joedit video remove-fillers talk.mp4 clean.mp4
joedit video remove-silence clean.mp4 tight.mp4 --min 0.6
joedit look strip tight.mp4 cut.png --start 11.5 --end 13.5      (check a cut)
```

**A finished film from a template**
```
joedit movie template short movie.json
(edit movie.json: your clips, words and music)
joedit movie validate movie.json
joedit movie render movie.json draft.mp4 --draft --sheet sheet.png
(read sheet.png, adjust, then the full render reuses every unchanged scene)
joedit movie render movie.json final.mp4
```

**Know a pile of footage**
```
joedit look index footage/ --output footage.json      (what is in every file: things, faces, text, speech, sounds)
joedit look find footage/ --query "sunset over water" --top 3 --sheet found.png
joedit listen find footage/street.mp4 --query "car horn"
```

**Narrated explainer, no microphone**
```
joedit voice speak narration.wav --file script.txt --voice bm_george --words words.json
joedit sound duck music.mp3 narration.wav mix.wav
joedit video add-audio visuals.mp4 narrated.mp4 --audio mix.wav
joedit video captions narrated.mp4 final.mp4 --transcript words.json --style minimal
```
(or put `"voiceover"` in a movie file, which does all of this)

**Interview with a name that follows the speaker**
```
joedit look track interview.mp4 ada.json --what person --draw ada.png
(movie scene: {"video": "interview.mp4", "layers": [{"text": "Ada Lovelace", "style": {"size": 56, "box": "#000000AA"}, "track": "ada.json", "duration": 4, "fadeIn": 0.3, "fadeOut": 0.3}]})
```

**Two-person podcast with a color per speaker**
```
joedit listen speakers podcast.mp4 words.json --speakers 2
joedit video reframe podcast.mp4 tall.mp4 --aspect 9:16 --follow
joedit video captions tall.mp4 final.mp4 --transcript words.json --style pop --speakers
```

**Clean up speech recorded in a noisy place**
```
joedit voice stems street-interview.mp4 parts --only vocals
joedit sound denoise parts/vocals.wav clean.wav
joedit sound fx clean.wav voice.wav --voice podcast
joedit video add-audio street-interview.mp4 fixed.mp4 --audio voice.wav
```

**Cut a montage to the music**
```
joedit listen beats song.mp3                   → bpm 120, beats [0.5, 1.0, 1.5, ...]
(movie file with the clips as scenes and "beatSync": "song.mp3", or trim clips to the beat spacing and concat)
```

**A stylized look of your own**
```
joedit fx gallery effects.png --input clip.mp4             (see every effect on this footage)
joedit fx apply clip.mp4 styled.mp4 --effect grade,bloom,grain --set "grade.saturation=1.2,bloom.radius=24"
joedit look strip styled.mp4 check.png --start 2 --end 3
```

**Snow falling on a still photo**
```
joedit picture parallax cabin.jpg move.mp4 --motion dolly --duration 6
joedit fx apply move.mp4 snowy.mp4 --effect snow,vignette
```

**Intro title with a sound hit**
```
joedit graphics title intro.mp4 --text "Summer Trip" --subtitle "2026" --brand brand.json
joedit sound sfx hit.wav --type boom
joedit video add-audio intro.mp4 intro-sound.mp4 --audio hit.wav
joedit fx transition intro-sound.mp4 trip.mp4 film.mp4 --name whip-left --duration 0.4
```

**Your own animated chart**
```
(write chart.mjs: bars that grow, values from info.data)
joedit graphics canvas chart.mjs check.png --time 1.5 --data numbers.json
joedit graphics canvas chart.mjs chart.mp4 --duration 4 --data numbers.json
```

**Product shot from one photo**
```
joedit picture cutout phone.jpg phone.png
joedit picture generate set.png --prompt "minimal marble table, soft morning light, blurred plants behind" --width 1920 --height 1080
(design.json: background set.png, layer {"image": "phone.png", "x": 660, "y": 140, "width": 600, "height": 800, "fit": "contain"})
joedit picture compose design.json scene.png
joedit look colors scene.png                   → pick title colors that fit
joedit picture parallax scene.png shot.mp4 --motion dolly --duration 5
```

**Branded upload with subtitles**
```
joedit video stabilize walk.mp4 steady.mp4
joedit video overlay steady.mp4 logo.png branded.mp4 --x 0.92 --y 0.08 --width 0.1 --opacity 0.85
joedit video fade branded.mp4 final.mp4 --in 0.5 --out 1
joedit listen transcribe final.mp4 final.srt                 (upload next to the video)
```

**Privacy before posting**
```
joedit video blur-faces crowd.mp4 safe.mp4
joedit look read safe.mp4 --every 2               (any names, plates or screens still readable?)
```

## Use from code
Every command prints one line of JSON and exits with code 1 on failure, so any script can drive joEdit: a shell loop, Python's `subprocess`, or anything else.
```bash
for f in clips/*.mp4; do ./joedit video trim "$f" "short/$(basename "$f")" --start 0 --end 4; done
./joedit look sheet short/a.mp4 sheet.png
```
joEdit is also a Rust library (from the source on GitHub: `joedit = { path = "joEdit/lib" }` in your Cargo.toml). Your program finds joEdit's files (the add-ons in `libs/`, packs, models) through the `JOEDIT_HOME` environment variable: set it to the folder holding `packs/` and `libs/` (e.g. `joEdit/lib`) before the first call. Every command is a function in its area (`extract-audio` → `joedit::areas::video::extract_audio`) that returns a `Result`. Lower-level building blocks live in `core/shared.rs` (`read_frames`/`write_video` for raw RGBA frames, with `.ahead(n)`/`.behind(n)` to decode and encode on their own threads while you work on a frame; `draw_on_frame`, `draw_text` and the other Skia helpers; `spawn_safely`/`output_safely` for starting programs with pipes from many threads without hangs) and `areas/fx.rs` (prepared effects and transitions, frame by frame), for frame-by-frame work of your own.
