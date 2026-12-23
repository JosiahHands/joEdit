# graphics: titles, captions, charts and anything you can draw

`joedit graphics <command>`. `canvas` is the one to reach for in a film: it draws exactly what you design. `title`, `lower-third` and `counter` are quick, quiet layouts: type on the frame, no boxes. Give them your film's font and colours. How to design type: `joedit guide type`.
```
title <out.mp4|.mov|.png> --text "Big title" [--subtitle "..."] [--duration 4] [--animation rise|fade|pop|slide|type|none] [--max-lines 3] [layout] [--brand brand.json] [--transparent]
lower-third <out.mov|.png> --text "Name" [--subtitle "Role"] [--duration 5] [--animation slide|fade|none] [--max-lines 2] [layout] [--brand brand.json]   see-through, for overlays
counter <out.mp4|.mov|.png> --to N [--from 0] [--decimals N] [--text "label"] [--prefix "$"] [--suffix "%"] [--duration 3] [--animation none] [layout] [--brand brand.json] [--transparent]
captions <words.json> <out.mov|.png> [--style karaoke|pop|bold|minimal] [--position bottom|center|top] [--animation none|fade|pop] [--font F] [--size N] [--color C] [--highlight C] [--box C|none] [--uppercase] [--max-chars N] [--max-lines 2] [--margin 0.12] [--speakers] [--duration S] [--time S] [--brand brand.json] [--width 1920] [--height 1080] [--fps 30]
canvas <draw.mjs> <out.mp4|.mov|.png> --duration S [--width 1920] [--height 1080] [--fps 30] [--transparent] [--data file.json] [--audio sound] [--time S] [--brand brand.json] [--timeout 30]
render <page.html> <out.mp4|.mov|.webm|.gif> --duration S [--width] [--height] [--fps] [--transparent] [--data file.json] [--audio sound] [--timeout 30]
still <page.html> <out.png> --time S [--width] [--height] [--transparent] [--data file.json] [--timeout 30]
layout = [--align left|center|right] [--position top|center|bottom] [--size N] [--font "Bebas Neue"] [--color "#fff"] [--accent "#D8362A"] [--width 1920] [--height 1080] [--fps 30]
```
- `title`, `lower-third`, `counter`, `captions` and `canvas` draw with Skia: fast, and no browser needed. Shadows and blurs cost almost nothing, so use them freely.
- The templates lay text out like a typesetter: lines break where the language allows (between Chinese and Japanese characters too), Arabic and Hebrew read right to left (a right-to-left lower third sits on the right), title lines are balanced, and text that would not fit the frame (a long title, a long name, one very long word) is made smaller instead of running off it; a `--size` that had to shrink, or a title made much smaller to fit (`--max-lines 1` on a long title), says so in `warnings`. Sizes follow the frame's shorter side, so a 1080x1920 phone title is as big as a 1920x1080 one, and on tall frames text sits clear of the apps' buttons. `--animation`: `rise` (words come up a little, one after another), `fade`, `pop`, `slide`, `type` (one word at a time) or `none`. A `.png` shows the moment everything is in. `--color` and `--font` (the heading's font: a name or a `.ttf`/`.otf` file) override the brand for one graphic; `--accent` adds a thin rule in that colour, under a title or beside a name (none without it). A brand color that is not a color is an error, and a brand key joEdit does not know (`"colours"`) is named in `warnings`. `counter` lands exactly on `--to` with its decimals (99.95 → "99.95%"; `--decimals` to choose), its digits all the same width so it does not wobble, and answers `shows` (the final text). A brand font that is not installed falls back to Inter and is named in `warnings`.
- **Left alone,** they keep to the left edge (right for Arabic and Hebrew) in Inter, off-white `#F2F4F3` on ink `#101213`: a title of up to 24 letters at 9.5% of the short side, longer ones at 7%, the line under it a quarter of that, and everything still once it has landed. A lower third is the name and role straight on the picture, which is
  shaded softly behind them, with no box. Without a `--brand`, a canvas gets the same colours, with a signal red as `primary` and subtitle yellow as `accent`.
- `captions` makes see-through captions from a transcript (`listen transcribe`, `voice speak --words`, or your own `{"words": [{"word", "start", "end"}]}`) to lay over a video with `video overlay`, with full control of their look: `--style` (as in `video captions`), font, size, colors (`--highlight` is the word being said), a box behind them (`--box`; `minimal` has one, `none` removes it), capitals, how much text one caption holds (`--max-chars`, `--max-lines`), the distance from the edge (`--margin`, part of the height; tall frames default to 0.2, above the phone apps' buttons) and how each caption comes in (`--animation`). Captions break at sentence ends, commas and pauses of 0.25 s or more; a phrase too long for one caption is cut into balanced parts (never one word left alone); `minimal` makes proper two-line subtitles, the other styles short phrases. Chinese and Japanese words are set with no spaces between them. A word never stays up more than about 1.5 s after it starts, however long the transcript says it lasts. A `.png` with `--time` shows one moment, to check the look first.
- `canvas` is for anything you can draw: charts, kinetic type, shapes, maps, generative art. Write a module that draws one frame; it is called for every frame with the time:
  ```js
  export default async function draw(ctx, t, info) {
    ctx.fillStyle = info.brand.colors.background; ctx.fillRect(0, 0, info.width, info.height);
    const grow = info.ease(info.clamp(t / 1.5));              // 0 → 1 over 1.5 s, gentle stop
    info.data.values.forEach((v, i) => { ctx.fillStyle = info.brand.colors.primary; ctx.fillRect(200 + i * 220, 900 - v * 50 * grow, 160, v * 50 * grow); });
    info.text(ctx, "Sales", info.width / 2, 80, { size: 96, font: "Bebas Neue", align: "center" });
  }
  ```
  `ctx` is a full Canvas 2D context (paths, gradients, `ctx.filter = "blur(8px)"`, `letterSpacing`, transforms, blend modes). `info` = `{width, height, fps, duration, frame, data, brand, audio, level, text(ctx, text, x, y, style), measure(ctx, text, style), ease(x), clamp(x), image(path)}` (in `text` and `measure` styles, brand names work as in the templates: `font: "heading"`, `color: "primary"`); `await info.image("logo.png")` loads a picture (cached; SVG too). With `--audio`, `audio` is `{bpm, beats, levels}` and `level` is this frame's loudness 0..1, for visuals that pulse with music; the sound goes into the video. A sound too short or too free to have a beat (an effect, a short voice line) gives `bpm: null` and no beats, and still has its levels. A frame that takes longer than `--timeout` seconds (default 30: an endless loop) stops the drawing with an error naming the line. Errors point at your file and line. `Math.random()` gives the same numbers in every run, so a drawing comes out the same each time. The module runs in joEdit's own JavaScript engine (no Node needed). It can import its own files (relative, absolute or `file:` URLs, with `import.meta.url`), `node:fs`, `node:path` and `node:url`, and `@napi-rs/canvas` (joEdit's Skia canvas: `createCanvas` for offscreen canvases you can `drawImage`, `loadImage` for files, bytes and SVG, `Path2D`, `GlobalFonts.registerFromPath`); other npm packages are not there.
- `render` and `still` turn an HTML page into video in headless Chrome (install Chrome, or `install browser`): CSS animations, SVG, WebGL, GSAP if the page includes it. The page runs on a **virtual clock**, so renders are smooth and identical every time. `window.joedit` = `{time, fps, duration, width, height, data, audio}`, and `window.joedit.render = (time) => {...}` is called every frame. The joEdit fonts are available by name, and are loaded before the first frame (also when only a `<canvas>` uses them). Script errors, `console.error` and files the page could not load come back in `warnings`; a page whose script never finishes a frame is stopped after `--timeout` seconds (default 30).
  Real-time 3D in a page: add Three.js once (`joedit install three`), copy it next to the page (`cp -r joEdit/libs/three .`), then `<script type="importmap">{"imports": {"three": "./three/three.module.js", "three/addons/": "./three/addons/"}}</script>` and `import * as THREE from "three"` in a `<script type="module">`. Create the renderer with `preserveDrawingBuffer: true` and draw in `window.joedit.render`.
- `--transparent` with a `.mov` (ProRes 4444), `.webm` or `.png` output keeps a see-through background, ready to lay over video (light titles then get a soft shadow so they read on footage). A `.jpg` cannot be see-through, so it is refused. Pictures keep the exact size asked for; videos are rounded to even sizes.
- A `.png` output (or `still`, or `canvas --time`) is a fast way to check a design before rendering the whole thing.

**An opening title with its own sound**
```
joedit graphics title intro.mp4 --text "Summer Trip" --subtitle "2026" --brand brand.json
joedit sound generate hit.wav --prompt "a heavy book dropped on a wooden table, close" --duration 1
joedit video add-audio intro.mp4 intro-sound.mp4 --audio hit.wav
joedit fx transition intro-sound.mp4 trip.mp4 film.mp4 --name whip-left --duration 0.4
```
**Your own animated chart**
```
(write chart.mjs: bars that grow, values from info.data)
joedit graphics canvas chart.mjs check.png --time 1.5 --data numbers.json
joedit graphics canvas chart.mjs chart.mp4 --duration 4 --data numbers.json
```
A chart that lands: one message, said in the title; the bar that matters in the light colour and the rest in a quiet tone; numbers on the bars instead of an axis; grown in 0.8 to 1.5 s, then still while it is read.

Related: `type`, `explainer` (a drawing that builds in steps), `music-video` (drawing to sound), `movie` (`canvas` scenes).
