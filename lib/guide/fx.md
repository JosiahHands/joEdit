# fx: GPU effects, particles, transitions and your own shaders

`joedit fx <command>`. An effect is worth it when it has a cause in the picture: dust in a beam, rain on a window, a light leak from the sun in shot.
```
list                                        every effect, particle and transition, with its settings
apply <picture|video> <out> --effect bloom,grain|my.glsl [--set "bloom.strength=1.5,blur.radius=0@0>24@1.5"] [--amount 1] [--lut look.cube] [--duration 5]
transition <first> <second> <out> --name cross-zoom|whip-left|cube|...|my.glsl [--duration 1] [--set "k=v"]
gallery <out.png> [--kind effects|transitions] [--input picture|video]   every effect or transition in one picture, to choose from
preview <picture|video> [--effect crt] [--set] [--amount] [--lut] [--seconds N]   a live window for a person to watch (Esc closes; `install raylib`)
```
- Effects: looks (`bloom dream grain film vignette blur sharpen chromatic glitch crt vhs scanlines pixelate posterize halftone sketch neon light-leak letterbox tilt-shift`), color (`grade duotone tint bw sepia invert thermal night-vision`), distort (`fisheye mirror kaleidoscope wave heat shake`) and particles (`snow rain confetti embers dust bokeh fireflies`). Chain them in order with commas. `--amount` mixes the result with the original (0..1). Decoding, the GPU and encoding run at the same time, so effects on video run about as fast as the encoder.
- `--set` changes settings: `bloom.radius=20` for one effect, `strength=1.5` for every effect in the chain that has it (with `bloom,grain` that is both: name the effect to change one). Values are numbers, `"0.2 0.4"` for vectors, or `#ff8800` for colors. `list` shows every setting and its default. On footage that is already bright (snow, sky, white walls), `bloom` and `light-leak` wash out quickly: lower `strength` or raise `bloom.threshold`, and check a frame.
- **Settings that change over time:** `value@second`, joined with `>`: `--set "blur.radius=0@0>24@1.5"` goes from sharp to soft in 1.5 s, and `"grade.exposure=0@0>0@2>-1@2.4:out"` holds, then darkens. Each key can say how it is reached: `:linear`, `:hold`, `:in` or `:out` (left out: gently at both ends). In a movie or film file the same words
  go into `set`: `{"effect": "blur", "set": {"blur.radius": "0@0>24@1.5"}}`. Every setting of every effect can do this, your own too; in a transition the time is its progress, 0 to 1.
- `--lut look.cube` with `--effect lut` applies any `.cube` color look (from a colorist, a camera maker or a grading app). For a grade, `video grade` and `look.grade` do more: `joedit guide colour`.
- A picture in and a video out makes a clip of `--duration` seconds: snow over a photo, light leaks over a title card. Particles over a see-through picture (an empty transparent PNG, a cutout) make an overlay: a `.png`, or a `.mov`/`.webm` that keeps the transparency (see-through videos stay see-through too). SVG pictures work as inputs.
- Your own effect is a `.glsl` file with `vec4 effect(vec2 uv)` (uv 0..1, top-left is 0,0). Ready to use: `pixel(uv)`, `time`, `progress` (0..1 through the clip), `amount`, `resolution`, `ratio`, `random`, `noise`, `luma`, `mirrored`, `blurred(uv, px)`, `edges(uv)`, `lit(color, light)` (adds light; see-through areas show only the light) and `covered(color, rgb, k)` (lays a color over, by k). Example: `vec4 effect(vec2 uv) { vec4 c = pixel(uv); return vec4(c.rgb * (0.8 + 0.2 * sin(time * 6.0)), c.a); }`. Errors come back with your file's line numbers.
  A `uniform float size = 0.3;` in it is a setting: `--set "size=0.5"`, or with keys. Colours there are as you see them on screen; for glows, blurs and exposure write `vec4 effectInLight(vec2 uv)` and read with `lightAt(uv)`, where light adds up as it does in a lens.
- Effects work in 16-bit float light, so a chain of them does not band or clip on the way, and they need no window, display or add-on (Metal, Vulkan or DirectX 12).
- Transitions: 74, from gl-transitions (`cube`, `cross-zoom`, `dreamy`, `ripple`, `swirl`, `burn`, `doorway`, `page-curl` …) and joEdit's own (`whip-left/right/up/down`, `zoom`, `flash`, `blur`, `spin`, `light-leak`, `glitch`). `gallery --kind transitions` shows each at a quarter, half and three quarters of the way. The sound crossfades too; the answer's `length` is the made clip's real length.
- Your own transition is a `.glsl` file with `vec4 transition(vec2 p)` (p 0..1, bottom-left is 0,0): `getFromColor(p)`, `getToColor(p)`, `progress` (0..1, already eased) and `ratio`; settings as `uniform float soft = 0.1;`, set with `--set "soft=0.2"`. Two clips that start from the same framing, and a shape that grows from one into the other, make a reveal no model can time: ground that dries, a room that lights up, a season that changes. Give both clips the shot's length and `--duration` the same, and the answer is one shot of that length. In film.json it is a `cut`, in movie.json a `transition`: `{"type": "ring.glsl", "duration": 1, "set": "soft=0.2"}`, its path relative to that file.

**A look of your own**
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
Related: `colour` (grading), `cutting` (which transition, and why), `movie` (`fx` on scenes, with keyframes).
