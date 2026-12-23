# picture: make, edit, cut out, enlarge and design pictures

`joedit picture <command>`. `<in>` is an input file and `<out>` a new one. How to word a picture: `joedit guide prompts`.
```
info <in>                                   → width, height (upright, as every command sees it), format
resize <in> <out> [--width N] [--height N]  give one value to keep the shape
crop <in> <out> --x N --y N --width N --height N
rotate <in> <out> --degrees N               clockwise, any angle
flip <in> <out> --direction horizontal|vertical
grayscale <in> <out>
brightness <in> <out> --amount -100..100
contrast <in> <out> --amount -100..100
blur <in> <out> --radius N
text <in> <out> --text "words" [--x] [--y] [--size 32] [--color white] [--font Inter] [--weight 700] [--stroke black] [--stroke-width N]
     [--shadow N] [--box "#000000AA"] [--align left|center|right] [--max-width N]
fit <in> <out> [--aspect 9:16] [--width N] [--height N] [--focus smart|center|top|bottom|left|right]   crop to a shape, keeping what matters
compose <design.json> <out> [--brand brand.json]   a designed picture from layers (thumbnails, posters, slides)
batch <folder> <out-folder> [--width] [--height] [--aspect 1:1] [--format webp|jpg|png|avif] [--quality]
                                            → count, skipped (pictures that could not be read, with why)
grade <in> <out> --look cinematic|teal-orange|noir|vintage|warm|cool|bleach|vivid|film-print|film-night|film-portrait|film-slide|film-silver|film-faded|look.cube [--strength 0..1]
effects <in> <out> [--grain 0..1] [--vignette 0..1] [--letterbox 2.39] [--glow 0..1] [--chromatic PX] [--sharpen 0..1]   see-through parts stay see-through
animate <in> <out.mp4> [--duration 5] [--motion zoom-in|zoom-out|pan-left|pan-right|pan-up|pan-down|none] [--amount 0.15]
        [--width 1920] [--height 1080] [--fps 30]   slow camera move over a still
convert <in> <out> [--quality 1..100]       e.g. .png → .jpg
generate <out.png> --prompt "..." [--ref a.png] [--ref2 b.png] [--ref3 c.png] [--depth map.png] [--width 1024] [--height 1024] [--steps 4] [--seed N]
         [--model auto|z-image|klein]       new picture from a description, from references, or following a depth map
edit <in> <out.png> --prompt "what to change, and what stays" [--ref b.png] [--ref2 c.png] [--ref3 d.png] [--mask white-changes.png] [--steps 4] [--seed N]
                                            changes the picture by instruction, keeping its size and framing
upscale <in> <out> [--scale 2|3|4] [--style photo|art] [--engine auto|seedvr2|esrgan]   bigger, with AI-restored detail
cutout <in> <out.png> [--mask]              remove the background (see-through PNG), or a white-on-black mask of the subject
depth <in> <out.png>                        depth map: near = white, far = black
parallax <in> <out.mp4> [--motion dolly|orbit|pan-left|pan-right|rise|fall] [--duration 5] [--amount 1] [--depth map.png]
         [--width 1920] [--height 1080] [--fps 30]   3D camera move inside a still photo, on the GPU: near things move more than far things
```
- `compose` draws a JSON design. Each layer is one of `image`, `text` or `color` (a rectangle), with `x`, `y`, `width`, `height`, `fit` (cover|contain|fill), `opacity`, `blend` (multiply, screen, overlay …), `rotate`, `radius` (rounded corners), `shadow`/`shadowColor`, and text styling (`size`, `font`, `weight`, `color`, `stroke`, `shadow`, `box`, `align`, `maxWidth`). Colors and fonts can be brand names (`"accent"`, `"heading"`):
  `{"width": 1280, "height": 720, "background": "photo.jpg", "layers": [{"color": "#00000088", "x": 0, "y": 560, "width": 1280, "height": 160}, {"text": "Big news", "x": 640, "y": 590, "size": 72, "align": "center", "font": "heading", "color": "accent"}, {"image": "logo.png", "x": 1140, "y": 30, "width": 110, "height": 110, "fit": "contain"}]}`
- On an `image` layer, `shadow`, `glow`/`glowColor` and `outline`/`outlineColor` (pixels) follow the picture's own shape, so a `cutout` gets a sticker edge or a halo: `{"image": "cut.png", "x": 250, "y": 60, "height": 500, "outline": 8, "glow": 30, "glowColor": "#00E0FF"}`.
- A `text` layer with a `width` sits in that box like an image (`x`, `y` = its top-left; `align` places the lines inside it, and they wrap at the width). Its `box`, padding included, stays inside the width, so boxes laid side by side never overlap. With a `height` too, the text shrinks until it fits the box (long headlines never run off). Without a `width`, `x` is the point the text is aligned to.
- Shapes: a layer with a `color` or a `gradient` (2+ colors, top to bottom; `angle` 0 = left to right) and no image or text is a rectangle (`radius` rounds it) or, with `"shape": "ellipse"`, an ellipse. `stroke` and `strokeWidth` give it an outline. A gradient from `"#00000000"` to `"#000000CC"` darkens the bottom of a photo so a title reads. The `background` can be a color, `"none"` or a picture (SVG too). An SVG (background or layer) is drawn at the size it is shown, so it stays sharp however big. A misspelt key (`"colour"`, `"bakground"`) is an error that names the closest one; so is a key that does nothing on that kind of layer (`shape` on a picture, `gradient` on text), a `size` under 1, a negative `strokeWidth`, and a canvas size outside 1-16384 pixels.
- `fit --focus smart` keeps the most detailed, eye-catching part when changing shape.
- `generate` (`install image`, on Apple Silicon or an NVIDIA GPU with 8 GB or more) draws with FLUX.2 klein in 4 steps. Say the shot size and what fills the frame first, then who does what, the light, the lens and one phrase of style. The same seed, prompt and references give the same picture, so you can change
  one word and compare. The picture is exactly `--width` x `--height` (64-4096): the model draws in blocks of 16 pixels and about 2 megapixels at most, a bigger picture is enlarged from that, and `rendered` says what it drew. Words inside the picture come out garbled: set them with `text` or `compose`.
  Measured: 6 s for 768x768 and 30 to 60 s for 1920x1080 with references on a Mac with an M5 Pro; 9 s for 1280x720 on an RTX 4060 with 8 GB. `--model z-image` (`install image --extra z-image`) is a second model for candid photos, from words alone: 1344x768 in 27 s on that Mac.
- **References:** `--ref`, `--ref2` and `--ref3` keep a person, product, place or style from a picture. The prompt calls them image 1, 2 and 3; give each its job ("the woman from image 1 in the kitchen from image 2"). A reference on a plain background carries the thing and not its old frame.
- **`edit`** changes one picture by instruction: the hour, an object, a wrong hand, a new angle of the same place. There the picture itself is image 1, and `--ref` is image 2. Name the one thing that changes and end with "Keep everything else the same". `--mask` is a black and white picture of the same
  shape: only its white parts change, and every other pixel stays (`compose` draws one: a white ellipse on black). Work from the approved original each time: edits of edits drift.
- **`--depth`** holds a composition: the map can come from `picture depth`, or from a
  Blender scene (`3d render --passes depth`), which gives you exact blocking with a photographic surface. With a reference as well, use one shown in a scene: a lone object on a plain ground can keep its own place instead of the map's.
- `batch` never writes over the originals (the output folder must be another folder, and a hard or symbolic link to an original in it is replaced, not written through). Every picture gets its own output name (`a.png` and `a.jpg` → `a.webp` and `a-jpg.webp`), and a picture that fails leaves the old output as it was. Pictures it cannot read are listed under `skipped` and the rest are still done. `.heic` and `.svg` become `.jpg` (`.png` if see-through) unless `--format` is given. It uses every processor core.
- Sizes are checked before any work: 1-16384 pixels a side for pictures. Videos (`animate`, `parallax`) need even sizes, so an odd one goes up by one and the result's `note` says so.
- `upscale` restores detail when enlarging: old photos, small web pictures, generated pictures before printing. `--engine auto` takes SeedVR2 for photos when it is there (`install image --extra upscale`, Apple Silicon: faithful to skin and texture, to 3840x2160 in 40 s on an M5 Pro), else Real-ESRGAN
  (`install upscaler`, every system, quick). `--style art` is tuned for drawings, anime and graphics.
- `cutout` (`install cutout`) keeps hair and fine edges. Put the subject on a new background with `compose`, or use `--mask` to grade or blur only the subject or the background. The result has `coverage` (how much of the picture is subject, 0..1) and `subject` (false when the model found no clear subject, so little or nothing was kept). Parts already see-through stay see-through. The model needs about 9 GB of memory while it runs, for any picture size (its 1024x1024 input is fixed in the model); on a computer with less than 12 GB the result warns that it may be slow, so run one cutout at a time there.
- `depth` (`install depth`) is the base for parallax, fake depth of field, fog, and near/far masks.
- `animate` glides in steps smaller than a pixel (no jumps, however slow the move), in the picture's own colors (phone photos turned upright, Display P3 photos converted). 5 s at 1080p takes about a second.
- `parallax` (`install depth`) brings a still to life far more than `animate`: a slow `dolly` push in, an `orbit` sway, or a sideways pan. `--amount` above 1 moves more but starts to stretch the edges of near objects; check a frame. `--depth` reuses a map you already made.

Related: `prompts`, `colour`, `product` (a product scene from one photo), `video` (`generate --image`), `3d`.
