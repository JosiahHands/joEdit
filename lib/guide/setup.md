# setup: installs, this computer, long work, brand files, using joEdit from code

## Adding what a job needs
`joedit setup` once after installing: it adds FFmpeg, brings add-ons and packs up to this version, and works offline when everything is in place. After that, add things when a task needs them, with
`joedit install <name>`. Tell the user how big a download is, and ask before a large one. `install`, `setup` and `update` are the only commands that go online: after an install, everything runs offline.
| For | Add |
|---|---|
| **a film from an idea** | `film`: all of `image`, `videogen` with `14b`, `song`, `sfx`, `expressive`, `talk`, `kokoro`, `depth`, `read`, `whisper`, `vision` and `instruments`, in one go: about 60 GB on a Mac, 95 GB with an NVIDIA GPU. What can't run here is named, and the rest goes on |
| edited video, films from footage and drawings, sound, podcasts, pictures, titles; looks, effects, transitions, particles | nothing more |
| pictures from words and references, edits by instruction | `image` (FLUX.2 klein: 5 GB on a Mac, about 25 GB with NVIDIA). `--extra z-image` adds a model for candid photos from words alone; `--extra upscale` adds SeedVR2, the better enlarger for photos (Apple Silicon) |
| clips from a still or from words | `videogen` (Wan 2.2: 14 GB on a Mac, 24 GB or more with NVIDIA), best with `--extra 14b` (21 GB more), which stays true to a still and can end on a chosen picture |
| sound effects and ambience from words | `sfx` (4 GB, about half a minute a sound), or `stable-audio` (1.7 GB, seconds a sound, up to 2 minutes long, stereo; its licence has conditions) |
| songs from words | `song` (about 10 GB) |
| composed music | `instruments` |
| captions, transcripts, cutting by what is said, filler removal | `whisper` (`whisper-tiny`, `whisper-small`, `whisper-turbo` for other speeds) |
| voice-overs; a voice that takes direction, laughs and speaks 7 languages | `kokoro` (330 MB); `expressive` (1.7 GB) |
| a photo that speaks a recording, with consent | `talk` (195 MB) |
| cloned voices, with consent | `clone` (brings `watermark`) |
| cut-outs; depth and depth moves on photos | `cutout`; `depth` |
| searching footage, tracking, reframing, blurring faces, reading text in pictures | `vision`, `objects`, `faces`, `read` |
| searching and naming sounds; who speaks when | `sounds`; `speakers` |
| splitting music into vocals, drums, bass and other | `stems` |
| bigger pictures and video; smoother or slower motion | `upscaler` (Real-ESRGAN); `interpolator` (RIFE) |
| 3D | Blender (`doctor` says how to install it), and `3d`: a starter set of models, surfaces, skies and people (390 MB); one more by name, `3d:sofa_02,marble_01` (`joedit 3d assets <words>` finds them) |
| HTML pages as video; 3D in those pages | Chrome, or `browser`; `three` |
| a live window to try effects in, for a person (`fx preview`) | `raylib` |

`image`, `videogen` and `song` are Python packs: they need `uv` (`doctor` says how to add it) and Apple Silicon or an NVIDIA GPU with 8 GB or more. Nothing else needs `uv`.

- `joedit packs` lists everything with its licence, whether it is `installed`, and whether it is `supported` on this system. `joedit doctor` shows the whole computer: tools, memory, GPU, free disk, and the command for anything missing.
- Models whose licence has conditions print their terms and wait for `--accept-licence`. Show the terms to the user: it is their agreement.
- Models bring the add-on that runs them: `onnxruntime`, or `audio` (audio.cpp, for `sfx`, `stable-audio`, `expressive` and `talk`; there is none for Linux on ARM). Add-ons live in `libs/` (`ffmpeg`, `onnxruntime`, `audio`, `raylib`, `three`), models in `.models/`, assets in `.assets/`, packs in `.packs/`.

**Updating:** `joedit update` gets the newest release, checks it against the release's checksums, keeps your add-ons, models, assets and packs, and runs `setup`. `--check` only looks; `joedit --version` prints `joEdit X.Y.Z`. A joEdit that another program
installed at one version has a `managed-by.json` beside it, and `update` then names that program's own update command.

## Windows, Linux and macOS
Everything works the same on all three; `doctor` gives each fix for this system.
- **Windows:** `.\joedit ...` in PowerShell, `joedit ...` in cmd. Paths with `C:\`, spaces or quotes are fine, and so are JSON files saved with a byte-order mark. Packs need `uv` (`winget install astral-sh.uv`) and use an NVIDIA GPU
  through CUDA when there is one. On GPUs under 20 GB, `picture generate` uses 4-bit weights (made from the full model in its first run) and keeps only the part at work on the GPU; about 5 GB waits in main memory. `song` uses ACE-Step's settings for the GPU's memory (what waits in main memory, which
  language model) and runs its language model on PyTorch. Both report `seconds` and `vramGb` (peak GPU memory). Blender and Chrome or Edge are found in their usual folders.
- **Linux:** the picture of a film, looks, effects and `parallax` need a Vulkan driver and no display, so they run on a server too. Without a graphics card, Mesa's software driver draws the same pictures, slowly (`apt install mesa-vulkan-drivers`).
- **Which chip does what:** films, looks and effects are drawn on the graphics chip (Metal, Vulkan or DirectX 12). Depth, objects, reading text, transcripts, speakers, sounds from words, the expressive voice and talking photos use it too when they can, and the processor when they can't;
  `JOEDIT_AI_CPU=1` keeps the first five on the processor. The other models run on the processor.

## Long work
- **Background:** `--background` on any command answers `{"job": id}` at once. `jobs wait <id>` returns the command's normal result when it is done; `jobs list` shows every job, a running one with its `progress`
  (`{"line": "song: making 3/8, about 20 s left", "fraction": 0.375, "secondsLeft": 20}`: the last line it printed, with how far it is and the time left when that line says); `jobs cancel <id>` stops one together with every program it started
  (FFmpeg, Blender ...) and deletes its temporary files. The loaded packs keep running for other work; Ctrl+C on a command cleans up the same way.
- **Packs stay loaded:** the first command that uses a pack loads its models, then keeps them for 10 minutes (2 when they hold over 40% of the RAM or of the GPU's memory), so the next picture or song starts at once. One pack holds the GPU at a time;
  asking for another frees it, so do all the stills, then all the clips. Results include `seconds` (the work), `loadSeconds` (when it had to load), `ramGb` and `vramGb` (GPU memory; on Apple Silicon the most seen while it worked).
  Progress and the time left go to stderr. `jobs stop` frees the memory now.
- **How fast is this computer?** `bench` runs one fixed job per pack (and for `clone`) twice: cold (loading the models) and warm. Use it before planning heavy work. Measured on a 24 GB Mac with an M5 Pro: a 768x768 picture 8 s cold and 6 s warm, a
  1920x1080 one with one to three references 29 to 64 s, an edit at 1024x1024 21 s, a 5 s clip from a still 8 to 10 minutes with the 14B model (`--draft` 2.5 minutes), one from words with the 5B model 104 s (`--draft` 37 s), a sound 26 to 32 s, a line in the expressive
  voice 6 to 14 s, a talking face 1 to 1.5 s for each second of speech. With joEdit 3.2 on a 24 GB Apple Silicon laptop: a 30 s song 98 s cold and 47 s warm, a cloned sentence 8 s cold and 4 s warm.
  On a Windows PC with an NVIDIA RTX 4060 (8 GB) and 32 GB of RAM: a 1280x720 picture 9 s, a 1920x1080 one 17 s (27 s from two references), a line in the expressive voice 6 s, a generated sound 20 s, a talking face 17 s for 6 s of speech,
  a 5 s clip 107 s with the 5B model, and with the 14B model 3.2 minutes for 2.5 s, 6.6 minutes for 4.8 s (1280x720, drawn at 480p). Models there take about 25 GB for pictures and 51 GB for video with `--extra 14b`.

```
doctor                                      tools, libraries, machine (RAM, GPU memory, free disk), and what can be added
setup                                       what every install needs, brought up to this version
check <file>                                quality report with fix commands: black or frozen picture, long silence, loudness, picture and sound that end apart
packs                                       add-ons, AI models, assets and packs: which are installed, and which run here (supported)
install <name> [--extra 14b] [--accept-licence]   add one, everything for films (`install film`), or 3D things by name (`install 3d:sofa_02`). --extra adds a pack's other models:
                                            videogen 14b; image z-image,upscale; song sft,base,xl
bench [--only image,song] [--save bench.json]  time, RAM and GPU memory of each installed pack, cold and warm
jobs list | wait <id> [--timeout 3600] | cancel <id> | stop   background jobs (--background) and loaded packs
update [--check]                            the newest joEdit, in place
guide [topic ...]                           these pages
--version                                   joEdit X.Y.Z
```

## How files and colour are handled
- **Answers:** one line of JSON, often with extra facts (times, sizes, scores). A command that makes a file also describes it under `made`: `{"ok":true,"output":"out.mp4","made":{"duration":8,"width":1920,"height":1080,"hasAudio":true,"size":"4.1 MB"}}`.
  When something turned out differently than asked without failing (a font that is not installed, a size that had to shrink), it is listed under `warnings` (also on stderr). Errors exit with code 1 and print `Error: ...` and the correct usage to stderr.
- **Files:** the output's extension picks the format (`.mp4 .mov .webm .gif .png .jpg .webp .mp3 .wav` ...). Missing folders in the output path are created. The output can be the input itself (`video trim a.mp4 a.mp4 ...`, a hard link to it counts too):
  the edit is made on a copy that then replaces it. Every output is written under a temporary name and renamed when the command succeeds, so a failed command leaves no broken file and keeps the old one. A format joEdit cannot write (`.heic` ...) is
  refused before any work.
- **Flags:** `--width 100` or `--width=100`. A flag a command doesn't have is refused with the closest match, so a typo never passes silently. A command in the wrong area says where it lives.
- **Colour:** video is BT.709, the HD standard, and tagged as such, so colours stay the same through any number of edits and look right in players and editors. H.264 files are 8-bit 4:2:0 (they play everywhere) and start playing while they download; `movie render --codec hevc10` or `prores` keeps 10 bits. Films, looks and effects are worked out in 16-bit float light in between. HDR
  footage (iPhone HLG, HDR10 PQ; `video info` says `hdr: true`) is tone-mapped to normal SDR colours wherever it is read: edits, stills, frames for effects and AI, films. Display P3 and Adobe RGB photos are converted to sRGB as they open.
- **Engines:** Skia (pictures, text, drawing), Web Audio (mixing, sound design), a JavaScript engine for canvas and sound scripts, fonts and transition shaders are built in. Add-ons bring FFmpeg 8 and ONNX Runtime (AI models). No Node, Python or Rust
  is needed for the core.

## Brand files
Commands with `--brand brand.json` (titles, captions, canvas, compose, 3D titles) and movie files take their colours and fonts from it; any part can be left out.
```json
{"colors": {"background": "#14202B", "text": "#FFF6E8", "primary": "#F2B46A", "accent": "#D9572B"}, "fonts": {"heading": "Playfair Display", "body": "Inter"}}
```
A font can be the brand's own file, relative to brand.json (`"heading": "fonts/Brand-Bold.ttf"`; .ttf, .otf, .woff, .woff2, .ttc). Built in, by name: Inter, Montserrat, Bebas Neue, Playfair Display, JetBrains Mono.

## From code
Every command prints one line of JSON and exits with code 1 on failure, so a shell loop, Python's `subprocess` or anything else can drive joEdit:
```bash
for f in clips/*.mp4; do ./joedit video trim "$f" "short/$(basename "$f")" --start 0 --end 4; done
./joedit look sheet short/a.mp4 sheet.png
```
joEdit is also a Rust library (from the source on GitHub: `joedit = { path = "joEdit/lib" }` in your Cargo.toml). Your program finds joEdit's files (the add-ons in `libs/`, packs, models) through the `JOEDIT_HOME` environment variable: set it to the
folder holding `packs/` and `libs/` (e.g. `joEdit/lib`) before the first call. Every command is a function in its area (`extract-audio` → `joedit::areas::video::extract_audio`) that returns a `Result`. Lower-level building blocks live in
`core/shared.rs` (`read_frames`/`write_video` for raw RGBA frames, with `.ahead(n)`/`.behind(n)` to decode and encode on their own threads while you work on a frame; `draw_on_frame`, `draw_text` and the other Skia helpers;
`spawn_safely`/`output_safely` for starting programs with pipes from many threads without hangs) and `areas/fx.rs` (prepared effects and transitions, frame by frame), for frame-by-frame work of your own. `core/gpu.rs` draws on the graphics chip in 16-bit float light: `Picture::from_frame` puts a frame there, `Shader::glsl` or `Shader::wgsl` draws with
your own shader, `compose` lays pictures over each other with blend modes and masks, `Reader` brings frames back. `areas/film.rs` takes its picture, clip, voice and sound makers as an `Engines` value, so a program can bring its own.

**Changing joEdit itself.** The source, in `lib/`, follows who calls whom, top to bottom:
```
joedit.rs        every command starts here, and passes it to its area
areas/           one file per area (picture.rs, video.rs, music.rs ...); film.rs and movie.rs combine the others into films
core/shared.rs   what every area uses: ffmpeg, frames, text, installs, hardware, pack workers, jobs (core/gpu.rs: the GPU)
guide/           these pages, built into the program
packs/           the Python side of the AI packs (run by shared.rs as workers; joedit_pack.py is their plumbing).
                 Their recipes are built into the program and written to packs/<name>/ when a pack is installed.
libs/            add-ons, downloaded on request; in the source also the fonts and gl-transitions, which are built into the program
```
To change how a command works, edit its area file; to change something every area shares, edit core/shared.rs. Then `cargo build --release` in `lib/` (needs Rust from rustup.rs). The released programs are built with `cargo build --profile dist` (link-time
optimized and stripped: about 30% smaller, the same speed, slower to build).
