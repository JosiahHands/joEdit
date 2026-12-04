//! Graphics: HTML pages in Chrome (still, render), the Skia templates (title, lower third, counter) and the
//! agent's own canvas draw modules (run in QuickJS). Run with: cargo test --test graphics

mod common;

use common::*;
use joedit::core::shared::probe;
use std::fs;

// A page with a box that slides right by 100px per second (CSS animation) and a canvas
// that is drawn from window.joedit (time, data and audio).
const PAGE: &str = r##"<!doctype html><html><body style="margin:0;background:#000">
<div id="box" style="position:absolute;top:0;left:0;width:40px;height:40px;background:#fff;animation:go 2s linear forwards"></div>
<canvas id="c" width="160" height="40" style="position:absolute;top:50px;left:0"></canvas>
<style>@keyframes go{from{transform:translateX(0)}to{transform:translateX(200px)}}</style>
<script>
  window.joedit.render = () => {
    const c = document.getElementById("c").getContext("2d");
    const data = window.joedit.data || {};
    const fast = (window.joedit.audio || {}).bpm > 100;
    c.fillStyle = data.color || (fast ? "#0f0" : "#f00");
    c.fillRect(0, 0, 160, 40);
  };
</script></body></html>"##;

// The page, written once per test program.
fn page() -> String {
    let path = file("page.html");
    if !std::path::Path::new(&path).exists() {
        fs::write(&path, PAGE).unwrap();
    }
    path
}

// Width and height of a video, and its length.
fn video_info(path: &str) -> (u32, u32, f64, bool) {
    let probed = probe(path).unwrap();
    let picture = probed.video().unwrap();
    (picture.width, picture.height, probed.duration(), probed.audio().is_some())
}

#[test]
fn still_is_frozen_in_time_same_time_same_picture() {
    if !has_chrome() {
        return skip("Chrome not found");
    }
    let page = page();
    let size = ["--width", "320", "--height", "120"];
    ok(&[&["graphics", "still", &page, &file("t0.png"), "--time", "0"], &size[..]].concat());
    ok(&[&["graphics", "still", &page, &file("t1.png"), "--time", "1"], &size[..]].concat());
    ok(&[&["graphics", "still", &page, &file("t1-again.png"), "--time", "1"], &size[..]].concat());
    // At 1 second the box has moved 100px.
    assert_eq!(pixel(&file("t0.png"), 20, 20), "srgb(255,255,255)");
    assert_eq!(pixel(&file("t1.png"), 20, 20), "srgb(0,0,0)");
    assert_eq!(pixel(&file("t1.png"), 120, 20), "srgb(255,255,255)");
    assert_eq!(region_diff(&file("t1.png"), &file("t1-again.png"), "320x120+0+0"), 0.0);
}

#[test]
fn render_makes_a_video_with_the_right_length_and_frames() {
    if !has_chrome() {
        return skip("Chrome not found");
    }
    let result = ok_json(&["graphics", "render", &page(), &file("page.mp4"), "--duration", "1", "--fps", "10", "--width", "320", "--height", "120"]);
    assert_eq!(result["frames"], 10);
    let (width, _, duration, _) = video_info(&file("page.mp4"));
    assert_eq!(width, 320);
    near(duration, 1.0, 0.15);
}

#[test]
fn render_passes_data_to_the_page() {
    if !has_chrome() {
        return skip("Chrome not found");
    }
    fs::write(file("data.json"), r##"{"color":"#00f"}"##).unwrap();
    ok(&["graphics", "still", &page(), &file("data.png"), "--time", "0", "--width", "320", "--height", "120", "--data", &file("data.json")]);
    assert_eq!(pixel(&file("data.png"), 80, 70), "srgb(0,0,255)");
}

#[test]
fn render_passes_audio_to_the_page() {
    if !has_chrome() {
        return skip("Chrome not found");
    }
    setup();
    // The click track is 120 BPM, so the page draws green, and the sound is in the video.
    ok(&["graphics", "render", &page(), &file("beat.mp4"), "--duration", "1", "--fps", "10", "--width", "320", "--height", "120", "--audio", &file("click120.wav")]);
    assert!(video_info(&file("beat.mp4")).3);
    frame_at(&file("beat.mp4"), 0.5, &file("beat.png"));
    let color = rgba(&file("beat.png"), Some("1x1+80+70"));
    assert!(color[1] > 200 && color[0] < 50, "canvas not green: {color:?}");
}

#[test]
fn title_lower_third_see_through_and_counter_templates() {
    let size = ["--width", "640", "--height", "360"];
    ok(&[&["graphics", "title", &file("title.png"), "--text", "Hello joEdit", "--subtitle", "test"], &size[..]].concat());
    let picture = ok_json(&["picture", "info", &file("title.png")]);
    assert_eq!((picture["width"].clone(), picture["height"].clone(), picture["format"].clone()), (640.into(), 360.into(), "PNG".into()));
    ok(&[&["graphics", "lower-third", &file("lt.mov"), "--text", "Ada Lovelace", "--subtitle", "Engineer", "--duration", "1"], &size[..]].concat());
    let stream = &probe(&file("lt.mov")).unwrap().streams[0];
    assert!(stream.pix_fmt.as_deref().unwrap_or("").contains('a'), "no alpha: {:?}", stream.pix_fmt);
    ok(&[&["graphics", "counter", &file("counter.mp4"), "--to", "100", "--duration", "1"], &size[..]].concat());
    near(video_info(&file("counter.mp4")).2, 1.0, 0.15);
    assert_eq!(cli(&["graphics", "title", &file("x.png")]).code, 1);
}

#[test]
fn canvas_runs_the_agents_draw_code_for_each_frame() {
    // A box that moves 100 px per second and is colored from --data.
    fs::write(
        file("draw.mjs"),
        r##"export default function draw(ctx, t, info) {
      ctx.fillStyle = "#ffffff";
      ctx.fillRect(0, 0, info.width, info.height);
      ctx.fillStyle = info.data.color;
      ctx.fillRect(t * 100, 0, 40, 40);
    }"##,
    )
    .unwrap();
    fs::write(file("box.json"), r##"{"color":"#ff0000"}"##).unwrap();
    let size = ["--width", "320", "--height", "120", "--data", &file("box.json")];
    ok(&[&["graphics", "canvas", &file("draw.mjs"), &file("box0.png"), "--time", "0"], &size[..]].concat());
    ok(&[&["graphics", "canvas", &file("draw.mjs"), &file("box1.png"), "--time", "1"], &size[..]].concat());
    assert_eq!(pixel(&file("box0.png"), 20, 20), "srgb(255,0,0)");
    assert_eq!(pixel(&file("box1.png"), 20, 20), "srgb(255,255,255)");
    assert_eq!(pixel(&file("box1.png"), 120, 20), "srgb(255,0,0)");
    let result = ok_json(&[&["graphics", "canvas", &file("draw.mjs"), &file("box.mp4"), "--duration", "1", "--fps", "10"], &size[..]].concat());
    assert_eq!(result["frames"], 10);
    // A draw file with a mistake gives a clear error with its line.
    fs::write(file("bad.mjs"), "export default function draw(ctx) {\n  ctx.nope();\n}").unwrap();
    let stderr = cli(&["graphics", "canvas", &file("bad.mjs"), &file("bad.png"), "--time", "0"]).stderr;
    assert!(regex::Regex::new(r"nope.*bad\.mjs line 2").unwrap().is_match(&stderr), "{stderr}");
}

// Beyond the TypeScript tests: the Canvas 2D API that draw modules rely on, in QuickJS over Skia.
#[test]
fn canvas_draws_with_the_usual_canvas_2d_api() {
    fs::write(
        file("api.mjs"),
        r##"import { half } from "./api-helper.mjs";
export default async function draw(ctx, t, info) {
  // Transforms, save/restore, paths and arcs.
  ctx.save();
  ctx.translate(50, 50);
  ctx.fillStyle = "rgb(0, 0, 255)";
  ctx.beginPath();
  ctx.arc(0, 0, 30, 0, Math.PI * 2);
  ctx.fill();
  ctx.restore();
  // A gradient from red to red (so the pixel is exact), a Path2D and globalAlpha.
  const gradient = ctx.createLinearGradient(100, 0, 200, 0);
  gradient.addColorStop(0, "#ff0000");
  gradient.addColorStop(1, "#ff0000");
  ctx.fillStyle = gradient;
  ctx.fill(new Path2D("M100 0 H200 V100 H100 Z"));
  ctx.globalAlpha = half(1);
  ctx.fillStyle = "#00ff00";
  ctx.fillRect(200, 0, 100, 100);
  ctx.globalAlpha = 1;
  // Reading pixels back, clipping and text measuring.
  const pixel = ctx.getImageData(50, 50, 1, 1).data;
  if (pixel[2] !== 255 || pixel[3] !== 255) throw new Error("getImageData read " + Array.from(pixel));
  ctx.save();
  ctx.beginPath();
  ctx.rect(0, 100, 50, 50);
  ctx.clip();
  ctx.fillStyle = "#ffff00";
  ctx.fillRect(0, 100, 300, 50);
  if (ctx.fillStyle !== "#ffff00") throw new Error("fillStyle does not read back");
  ctx.restore();
  ctx.font = "bold 40px Inter";
  if (!(ctx.measureText("Hello").width > 50)) throw new Error("measureText is too small");
  if (ctx.fillStyle !== "#00ff00" || ctx.lineWidth !== 1) throw new Error("restore did not bring the state back");
  // A picture loaded next to the module, drawn scaled.
  const image = await info.image("api.png");
  ctx.drawImage(image, 250, 100, 50, 50);
  info.text(ctx, "Hi", 0, 0, { size: 10, color: "#ffffff" });
}
"##,
    )
    .unwrap();
    fs::write(file("api-helper.mjs"), "export const half = (x) => x / 2;\n").unwrap();
    paint(&file("api.png"), 4, 4, |_, _| RED);
    ok(&["graphics", "canvas", &file("api.mjs"), &file("api-out.png"), "--width", "300", "--height", "150"]);
    let out = file("api-out.png");
    assert_eq!(pixel(&out, 50, 50), "srgb(0,0,255)"); // the circle, drawn around the translated origin
    assert_eq!(pixel(&out, 50, 5), "srgba(0,0,0,0)"); // outside it the canvas stays see-through
    assert_eq!(pixel(&out, 150, 50), "srgb(255,0,0)"); // gradient through a Path2D
    let half = rgba(&out, Some("1x1+250+50"));
    assert!(half[1] == 255 && (126..=129).contains(&half[3]), "half-transparent green: {half:?}");
    assert_eq!(pixel(&out, 25, 125), "srgb(255,255,0)"); // inside the clip
    assert_eq!(pixel(&out, 150, 125), "srgba(0,0,0,0)"); // outside the clip
    assert_eq!(pixel(&out, 275, 125), "srgb(255,0,0)"); // the picture
}

#[test]
fn canvas_says_when_a_module_does_not_export_a_drawing() {
    fs::write(file("nothing.mjs"), "export const x = 1;\n").unwrap();
    let run = cli(&["graphics", "canvas", &file("nothing.mjs"), &file("nothing.png")]);
    assert_eq!(run.code, 1);
    assert!(run.stderr.contains("must export its drawing"), "{}", run.stderr);
    // A syntax error points at its line too.
    fs::write(file("broken.mjs"), "export default function draw(ctx) {\n\n  ctx.fillRect(0, 0,, 1);\n}\n").unwrap();
    let run = cli(&["graphics", "canvas", &file("broken.mjs"), &file("broken.png")]);
    assert!(run.stderr.contains("broken.mjs line 3"), "{}", run.stderr);
}

// A file: URL for a path (for imports written as URLs).
fn file_url(path: &str) -> String {
    let path = path.replace('\\', "/").replace(' ', "%20");
    if path.starts_with('/') { format!("file://{path}") } else { format!("file:///{path}") }
}

#[test]
fn every_canvas_frame_starts_fresh_like_save_and_restore_around_it() {
    // Each frame moves and clips the canvas; the next frame must start with no transform and no clip,
    // and ctx.reset() must undo a transform made in the same frame.
    fs::write(
        file("fresh.mjs"),
        r#"export default function draw(ctx, t, info) {
  if (ctx.getTransform().e !== 0) throw new Error("transform leaked from the frame before: " + ctx.getTransform().e);
  ctx.fillStyle = "red";
  ctx.fillRect(20, 20, 4, 4);
  const p = ctx.getImageData(21, 21, 1, 1).data;
  if (p[0] !== 255 || p[3] !== 255) throw new Error("clip leaked from the frame before: " + Array.from(p));
  ctx.translate(5, 0);
  ctx.reset();
  if (ctx.getTransform().e !== 0) throw new Error("reset left a transform");
  ctx.translate(10, 0);
  ctx.beginPath();
  ctx.rect(0, 0, 5, 5);
  ctx.clip();
}"#,
    )
    .unwrap();
    let result = ok_json(&["graphics", "canvas", &file("fresh.mjs"), &file("fresh.mp4"), "--duration", "0.3", "--fps", "10", "--width", "40", "--height", "40"]);
    assert_eq!(result["frames"], 3);
}

#[test]
fn canvas_modules_can_use_napi_canvas_node_built_ins_and_file_imports() {
    paint(&file("napi-red.png"), 4, 4, |_, _| RED);
    fs::write(file("napi-blue.mjs"), "export const blue = \"#0000ff\";\n").unwrap();
    fs::write(file("napi-green.mjs"), "export const green = \"#00ff00\";\n").unwrap();
    let font = lib().join("libs").join("fonts").join("BebasNeue.ttf").to_string_lossy().into_owned();
    fs::write(file("napi-font.json"), serde_json::json!({ "font": font }).to_string()).unwrap();
    let module = r#"import { createCanvas, loadImage, GlobalFonts } from "@napi-rs/canvas";
import { readFileSync, existsSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { blue } from "BLUE";
import { green } from "GREEN";
const here = path.dirname(fileURLToPath(import.meta.url));
export default async function draw(ctx, t, info) {
  if (!existsSync(path.join(here, "napi-red.png"))) throw new Error("import.meta.url, node:path and node:fs do not agree: " + here);
  // An offscreen canvas, drawn scaled onto the frame.
  const off = createCanvas(10, 10);
  const o = off.getContext("2d");
  o.fillStyle = blue;
  o.fillRect(0, 0, 10, 10);
  ctx.drawImage(off, 0, 0, 20, 20);
  // Pictures from a URL next to the module, and from bytes.
  ctx.drawImage(await loadImage(new URL("./napi-red.png", import.meta.url)), 20, 0, 20, 20);
  const again = await loadImage(readFileSync(path.join(here, "napi-red.png")));
  if (again.width !== 4) throw new Error("a picture from bytes is " + again.width + " wide");
  ctx.fillStyle = green;
  ctx.fillRect(40, 0, 20, 20);
  // A font from a file, under a name of our own.
  if (!GlobalFonts.registerFromPath(info.data.font, "Brand Font")) throw new Error("the font was not registered");
  if (!GlobalFonts.has("Brand Font")) throw new Error("the font is not there");
  ctx.font = "40px 'Brand Font'";
  const brand = ctx.measureText("ABC").width;
  ctx.font = "40px 'Bebas Neue'";
  const bebas = ctx.measureText("ABC").width;
  ctx.font = "40px Inter";
  const inter = ctx.measureText("ABC").width;
  if (Math.abs(brand - bebas) > 0.5 || Math.abs(brand - inter) < 1) throw new Error(`font widths: brand ${brand}, bebas ${bebas}, inter ${inter}`);
  // toBuffer makes a PNG.
  if (off.toBuffer("image/png")[1] !== 0x50) throw new Error("toBuffer did not make a PNG");
}
"#
    .replace("BLUE", &file("napi-blue.mjs").replace('\\', "\\\\"))
    .replace("GREEN", &file_url(&file("napi-green.mjs")));
    fs::write(file("napi.mjs"), module).unwrap();
    ok(&["graphics", "canvas", &file("napi.mjs"), &file("napi.png"), "--width", "60", "--height", "20", "--data", &file("napi-font.json")]);
    let out = file("napi.png");
    assert_eq!(pixel(&out, 10, 10), "srgb(0,0,255)"); // the offscreen canvas, scaled
    assert_eq!(pixel(&out, 30, 10), "srgb(255,0,0)"); // the loaded picture
    assert_eq!(pixel(&out, 50, 10), "srgb(0,255,0)"); // the color from the file: URL import
    // Packages that are not there say what a module can import.
    fs::write(file("napi-missing.mjs"), "import sharp from \"sharp\";\nexport default function draw() {}\n").unwrap();
    let run = cli(&["graphics", "canvas", &file("napi-missing.mjs"), &file("napi-missing.png")]);
    assert!(run.code == 1 && run.stderr.contains("@napi-rs/canvas"), "{}", run.stderr);
}

#[test]
fn canvas_draws_svg_pictures() {
    fs::write(file("logo.svg"), r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40"><rect width="20" height="40" fill="#ff0000"/><circle cx="30" cy="20" r="8" fill="#0000ff"/></svg>"##).unwrap();
    fs::write(
        file("svg.mjs"),
        r##"import { loadImage } from "@napi-rs/canvas";
export default async function draw(ctx, t, info) {
  const logo = await info.image("logo.svg");
  if (logo.width !== 40 || logo.height !== 40) throw new Error(`the SVG is ${logo.width}x${logo.height}`);
  ctx.drawImage(logo, 0, 0);
  // An SVG in a data: URL, drawn twice as big.
  const inline = await loadImage('data:image/svg+xml,<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect width="10" height="10" fill="%2300ff00"/></svg>');
  ctx.drawImage(inline, 40, 0, 20, 20);
}"##,
    )
    .unwrap();
    ok(&["graphics", "canvas", &file("svg.mjs"), &file("svg.png"), "--width", "60", "--height", "40"]);
    let out = file("svg.png");
    assert_eq!(pixel(&out, 10, 20), "srgb(255,0,0)");
    assert_eq!(pixel(&out, 30, 20), "srgb(0,0,255)");
    assert_eq!(pixel(&out, 50, 10), "srgb(0,255,0)");
}

#[test]
fn a_pattern_moves_with_its_set_transform() {
    paint(&file("pattern-red.png"), 1, 1, |_, _| RED);
    fs::write(
        file("pattern.mjs"),
        r#"export default async function draw(ctx, t, info) {
  // A 1x1 red picture, not repeated, made 10 times bigger and moved 20 px down.
  const pattern = ctx.createPattern(await info.image("pattern-red.png"), "no-repeat");
  pattern.setTransform({ a: 10, b: 0, c: 0, d: 10, e: 0, f: 20 });
  ctx.fillStyle = pattern;
  ctx.fillRect(0, 0, 40, 40);
}"#,
    )
    .unwrap();
    ok(&["graphics", "canvas", &file("pattern.mjs"), &file("pattern.png"), "--width", "40", "--height", "40"]);
    let out = file("pattern.png");
    let inside = rgba(&out, Some("1x1+5+25"));
    assert!(inside[0] == 255 && inside[3] > 200, "inside the moved pattern: {inside:?}");
    assert_eq!(rgba(&out, Some("1x1+5+5"))[3], 0, "the pattern did not move down");
    assert_eq!(rgba(&out, Some("1x1+15+25"))[3], 0, "the pattern was not made bigger only 10 times");
}

#[test]
fn typography_settings_change_drawing_and_measuring() {
    fs::write(
        file("type.mjs"),
        r#"export default function draw(ctx, t, info) {
  const check = (ok, what) => { if (!ok) throw new Error(what); };
  ctx.font = "40px Inter";
  const base = ctx.measureText("a a").width;
  ctx.wordSpacing = "20px";
  check(Math.abs(ctx.measureText("a a").width - base - 20) < 0.5, "wordSpacing: " + (ctx.measureText("a a").width - base));
  ctx.wordSpacing = "0px";
  ctx.letterSpacing = "10px";
  check(Math.abs(ctx.measureText("a a").width - base - 30) < 0.5, "letterSpacing: " + (ctx.measureText("a a").width - base));
  ctx.letterSpacing = "0px";
  // Kerning pulls A and V together; without it they are further apart.
  const kerned = ctx.measureText("AVAVAV").width;
  ctx.fontKerning = "none";
  check(ctx.measureText("AVAVAV").width > kerned + 1, "fontKerning none did not widen AVAVAV");
  ctx.fontKerning = "normal";
  // Right to left: textAlign "start" is the right edge, so the text is left of x.
  ctx.direction = "rtl";
  check(ctx.measureText("MMM").actualBoundingBoxLeft > 20, "direction rtl with start did not put the text left of x");
  ctx.direction = "ltr";
  // The drawn text has the word spacing too: with 100 px between words, "I" lands at x 100 and up.
  ctx.fillStyle = "white";
  ctx.wordSpacing = "100px";
  ctx.textBaseline = "top";
  ctx.fillText("I I", 0, 0);
}"#,
    )
    .unwrap();
    ok(&["graphics", "canvas", &file("type.mjs"), &file("type.png"), "--width", "160", "--height", "50"]);
    let out = file("type.png");
    let ink_between = mean(&out, Some("80x40+20+5"));
    let ink_after = mean(&out, Some("40x40+110+5"));
    assert!(ink_between < 0.01 && ink_after > 0.02, "word spacing not drawn: between {ink_between}, after {ink_after}");
}
