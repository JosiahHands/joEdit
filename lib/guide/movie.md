# movie: the engine's own format, one JSON file for a whole film

`film.json` compiles to this (`<folder>/.joedit-movie.json`, written by `film render`: render that file to export the same film in another codec or size). You can write it yourself when you want exact control: a montage of clips, a slideshow, a lyric film, a layered composite, an export for another program. `joedit movie <command>`:
```
render <movie.json> <out.mp4> [--draft] [--sheet sheet.png]   → duration, scenes rendered/cached, time taken, a quality check, and a contact sheet
       [--codec h264|hevc|hevc10|prores] [--size WxH] [--fps N] [--quality CRF] [--audio-bitrate kbps]   (out.m4a, .wav or .mp3: the sound alone)
validate <movie.json>                       → every problem, each with a hint to fix it
templates                                   → starting points: short, ad, explainer, slideshow, lyric, podcast
template <name> <movie.json>                writes one; replace its placeholder files (validate lists them)
```
A movie file describes the film; joEdit does the cutting, transitions, layers, effects, sound mix, captions and look.
- **Composed in light.** Every frame is put together on the graphics chip in 16-bit float light: footage, its look, text, layers, fx, the transition, captions, the film's own layers. Fades and glows add up as they do in a lens, dark gradients don't band, and brand colours come out exact. The film is encoded once.
- **Made in parts,** one per scene, a few at a time, and kept in `.joedit-cache/` next to the movie file. Change a scene and only its part is made again (and the one before it, when a transition joins them); change only sound (music, tracks, sfx, volumes) and the picture is reused, which takes seconds. Speech, music and transcripts are kept too. Edits
  to files that a canvas module or a page loads count as a change of its scene.
- `--draft` renders at a third of the size, for checking timing and layout; pixel-sized settings like grain and blur shrink with it, so it looks like a small copy.
- Paths are relative to the movie file. Only the picture needs a graphics chip; rendering the sound alone does not.
- **How long:** on an M5 Pro with 24 GB, with nothing cached, a 16 s ad of clips took 3 s, a 22 s teaser 4.5 s and a 28 s explainer 12 s, in 0.9 to 1.7 GB of memory.

Render options say how this render is written, so one movie file can be exported several ways: `--codec`, `--size 1280x720` (in the movie's shape: the film is laid out again at that size, text and pixel-sized fx settings scale with it), `--fps 25` (instead of the movie's), `--quality` (the encoder's CRF, 0 lossless to 51, lower is sharper; default 17 for h264, 22 for hevc) and `--audio-bitrate 128` (kbit/s, 32 to 512, for MP3 up to 320; default 192). An `.m4a` (AAC), `.mp3` or `.wav` output is the film's sound alone: the same mix and timing, no picture is finished (nothing is drawn) and the picture options (`--codec`, `--size`, `--fps`, `--quality`) are ignored.
| `--codec` | For |
|---|---|
| `h264` (the default) | plays everywhere |
| `hevc` | about as sharp in fewer bytes; Apple players open it |
| `hevc10` | the same in 10 bits: skies, fog and dark gradients stay smooth |
| `prores` | ProRes 422 HQ in a `.mov`, 10 bits: to go on editing or grading in another program (big: 60 Mbit/s and more) |

With `--background`, `jobs list` shows the render's progress (scenes ready of all, then finishing the picture).
```json
{
  "size": "1920x1080",                     // or "1080x1920" (phone), "1080x1080" (square)
  "fps": 30,
  "brand": "brand.json",
  "look": {"name": "film-print", "strength": 0.8}, // the grade for the footage: a name, a .cube file, or settings (below)
  "motionBlur": 0.5,                       // how long the shutter is open, as a part of a frame; 0 = sharp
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
    {"video": "interview.mp4", "look": "film-portrait",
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
- **Scenes** are one of `title`, `video`, `image`, `canvas` (your draw module, like `graphics canvas`), `html` (a page, needs Chrome) or `color`. Non-video scenes last 3 seconds unless `duration` is given. Image `motion` is a flat move (`zoom-in` (default), `zoom-out`, `pan-left/right/up/down`, `none`) or a 3D one: `parallax` (a push in), `parallax-orbit`, `parallax-pan-left/right`, `parallax-rise/fall`. Video scenes use `from`/`to` (or `duration`) and `fit`: `cover` fills the frame and crops the edges, `contain` shows the whole clip on a blurred copy of itself. `speed` (0.1–10) plays a video scene faster or in slow motion (sound too); the scene lasts `(to - from) / speed`; with a longer `duration` its last frame is held. `"reframe": "follow"` crops a clip of another shape to the movie's shape, following the subject (`install objects`; the subject's path is cached per clip, like `video reframe --follow`). HDR clips (iPhone HLG, PQ) are tone-mapped to the film's normal colors. A title scene's `layout` sets `align` (left, center, right; left when you don't say, or right for Arabic and Hebrew), `position` (top, center, bottom), `size` (pixels at full size), `animation` (rise, fade, pop, slide, type, none), `maxLines`, `color` and `accent` (a thin rule in that colour; none without it); a scene's `text` overlays are lower thirds (a name and its `subtitle`) unless `"style": "title"` makes them a centered title over the scene, and take the same `layout` (lower thirds animate with slide, fade or none). A canvas module that reads `info.audio` or `info.level` hears the movie's music from the moment its scene starts (beats, levels, loudness now).
- **Transitions** belong to the scene they lead into. There are 35 plain ones: `fade`, `fadeblack`, `fadewhite`, `dissolve`, `wipeleft/right/up/down`, `slideleft/right/up/down`, `smoothleft/right/up/down`, `coverleft/right`, `revealleft/right`, `circleopen`, `circleclose`, `circlecrop`, `rectcrop`, `radial`, `diagtl`, `diagbr`, `hlslice`, `hrslice`, `squeezeh`, `squeezev`, `pixelize`, `zoomin`, `hblur`, `distance`. They start and stop gently, moves are blurred as a camera would, and fades mix light like two films printed over each other. Every transition of `fx list` works too (`cube`, `cross-zoom`, `whip-left` …), with its settings as `"set": "strength=0.3"`, and so does your own `.glsl` file as the `type` (`joedit guide fx`). Each transition overlaps the two scenes, so the film gets shorter by its duration.
- **Layers** go on top of a scene, in order: `image`, `video` (silent) or `text` (with `style`: `size` in pixels at full size, `font`, `weight`, `color`, `stroke`, `shadow`, `box`, `maxWidth`). Positions are fractions of the frame: `x`, `y` is the layer's center (default 0.5, 0.5), `width` is a fraction of the frame width (default 0.3). Also `scale`, `rotate` (degrees), `opacity`, `blend` (`normal multiply screen overlay add darken lighten soft-light hard-light difference color-dodge color-burn …`), `at`/`duration` (seconds within the scene), `fadeIn`/`fadeOut`, and `crop` (`{"left", "top", "right", "bottom"}`: the part of the source hidden from each side, as fractions of it; the layer keeps its place and size, so `x`, `y` and `width` are still the whole source's and only the rest shows). `keys` animate `x, y, width, scale, rotate, opacity`: each key is `{"time": seconds from the layer's start, ...values}` and values glide smoothly between keys. `track` (a `look track` file of this scene's video) makes the layer follow that thing; `x`/`y` then become offsets and `anchor` (`top` (default), `center`, `bottom`) picks where it sits on the box. The movie's own `layers` work the same way but lie over the whole film, across cuts and transitions (a HUD, a logo bug, a frame), with `at` counted from the film's start; they have no `track`.
- **fx** (on a scene or the whole film): `"bloom,grain"` or `{"effect": "...", "set": {...}, "amount": 1, "lut": "look.cube", "keys": [{"time": 0, "amount": 0}, ...]}`. Your own `.glsl` files work here too. A setting can move by itself: `"set": {"blur.radius": "0@0>24@1.5"}` (value@second, see `joedit guide fx`).
- **Look:** the film's `look` and `effects` (vignette, grain, glow, chromatic, sharpen) go on the footage (video and picture scenes) under any text; titles, canvas, html and color scenes keep their exact brand colors. A scene's own `look` replaces the film's, and `{}` leaves that scene ungraded; on a graphic scene it goes over its text too. A `letterbox` frames the whole film.
  A look is a name (`joedit guide colour` says what each is like), a `.cube` file, or settings, on top of a name or of none: `{"name": "film-print", "lut": "show.cube", "strength": 0.8, "exposure": 0.2, "contrast": 0.1, "warmth": -0.1, "tint": 0, "saturation": 0.95, "palette": {"shadows": "#14202B", "middle": "#7A5A40", "highlights": "#F2B46A"}, "paletteStrength": 0.35,
  "halation": 0.2, "diffusion": 0.1, "grain": 0.05}`. `exposure` is in stops (-4 to 4); `contrast`, `warmth` and `tint` run from -1 to 1 and add to the name's own; `saturation` is 0 to 2; the rest 0 to 1.
- **Motion blur:** layers that move, and transitions that move, are blurred as a camera with its shutter open for half a frame would. `"motionBlur": 0` for hard, graphic motion; 1 for the most.
- **Sound:** scene sound, `audio` tracks and `sfx` are mixed together and set to -14 LUFS, with true peaks held under -1 dB in the finished file. Tracks with `"duck": true` go quiet while people speak: in the voice-over, speech tracks (no `duck`), and scenes whose own sound is speech (found by listening; B-roll wind, traffic or a band playing leaves the music up). Say it yourself with a video scene's `"speech": true` or `false`. Tracks also take `pan` and `reverb`, and a `role`: `"voice"` (the usual one without `duck`: music goes down under it, captions read it), `"ambience"` (a place's own sound: kept under the voices) or `"effect"`. Music and ambience dip as far as the words need. `at` is seconds from the start of the film (0 or more; to start partway into a file, use `from`); `to` is where to stop in the file, or `duration` how long it plays (0.01 s or more). A video file works as a track too (its sound; one without sound is left out, with a warning; a file that cannot be read is an error). `"master": "none"` keeps the mix exactly as given, as an editor's timeline plays it: no loudness change or limiter, and music ducks only where a track says `"duck": true` (`music` then ducks only with `"duck": true` too); the check lists its loudness under `expected`. Only a sum that would clip is turned down as a whole. A mono sound plays at full level on both sides, as a browser plays it.
- **Music** is made once and cached: a `score` is composed (with exact beat times for `beatSync`), a `song` is generated by the song pack, a `file` is used as it is. `volume` is 0.4 when somebody speaks in the film and 0.8 when nobody does, unless you give one. It ducks under speech unless `"duck": false`, and fades out over 2 seconds unless `fadeOut` says otherwise.
- **Voice-over** is spoken by `voice speak` (`voice`, `speed`, `style` and `engine` as there: `"voice": "charlotte", "style": "close, low, unhurried"` with `install expressive`), mixed in like an audio track (music with `duck` goes quiet under it), and cached. `reverb` puts it in a room.
- **Captions** use the transcript if given, else the voice-over's own word times, else they transcribe the film's speech (cached). `"speakers": true` colors each speaker (from the transcript's `speaker` fields, or found with `install speakers`). They take the `graphics captions` settings too: `font`, `size`, `color`, `highlight`, `background` (or `"none"`), `uppercase`, `maxChars`, `maxLines`, `margin` (part of the frame's height) and `animation` (none, fade, pop). No word stays up longer than 1.5 s, and a warning says when a transcript runs past the end of the film (is it for this one?). Captions at the bottom move to the top of the frame while a lower third is on screen (whole sentences, as TV subtitles do), so they never cover a name or its subtitle.
- `check` in the answer says whether the file is sound (`passed`, `problems`). For what is wrong with the film (cuts, words too small, a buried voice), run `joedit look review film.mp4`.
- After rendering, the result includes `check` (black frames, frozen picture, silence, loudness) and `warnings`, e.g. a voice-over longer than the film, music that runs past the end without a `fadeOut`, or a film over 25 Mbit/s (heavy grain). What the movie file explains (a title or chart holding still, a black color card, silence over scenes with no sound of their own where nothing else plays, a film with no sound sources) is listed under `check.expected` instead of `problems`. `--sheet` saves a contact sheet of the result in the same step.

**A film from a movie file**
```
joedit movie validate movie.json
joedit movie render movie.json draft.mp4 --draft --sheet sheet.png
(read sheet.png, adjust: the next render redoes only what changed at that size)
joedit movie render movie.json final.mp4
```
Drafts and finals are different sizes, so each keeps its own cached scenes.

Related: `cutting`, `fx` (all transitions and effects), `graphics` (canvas), `sound`, `footage`.
