//! Graphics: HTML pages in Chrome (still, render), the Skia templates (title, lower third, counter) and the
//! agent's own canvas draw modules (run in QuickJS). Run with: cargo test --test graphics

mod common;

use common::*;
use joedit::areas::graphics;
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
    // A '#' in a name imported as a file: URL is %23 there, not the start of a fragment.
    fs::write(file("napi-green #1.mjs"), "export const green = \"#00ff00\";\n").unwrap();
    let font = lib().join("libs").join("fonts").join("BebasNeue.ttf").to_string_lossy().into_owned();
    fs::write(file("napi-font.json"), serde_json::json!({ "font": font }).to_string()).unwrap();
    let module = r#"import { createCanvas, loadImage, GlobalFonts } from "@napi-rs/canvas";
import { readFileSync, existsSync } from "node:fs";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { blue } from "BLUE";
import { green } from "GREEN";
const here = path.dirname(fileURLToPath(import.meta.url));
export default async function draw(ctx, t, info) {
  if (!existsSync(path.join(here, "napi-red.png"))) throw new Error("import.meta.url, node:path and node:fs do not agree: " + here);
  const hashed = path.join(here, "napi-green #1.mjs");
  if (!pathToFileURL(hashed).href.endsWith("/napi-green%20%231.mjs") || fileURLToPath(pathToFileURL(hashed)) !== hashed) throw new Error("file: URL of " + hashed + ": " + pathToFileURL(hashed));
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
    .replace("GREEN", &joedit::areas::sound::file_url(file("napi-green #1.mjs")).unwrap());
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

// ---------- v3: speed, text layout, layout options, captions, timeouts ----------

// The box (left, top, right, bottom) around the bright pixels of a picture (text on a dark background, or on
// a see-through one), or None when there are none.
fn ink_box(path: &str, width: u32) -> Option<(u32, u32, u32, u32)> {
    let pixels = rgba(path, None);
    let mut found: Option<(u32, u32, u32, u32)> = None;
    for (i, p) in pixels.chunks(4).enumerate() {
        if p[3] > 128 && p.iter().take(3).any(|c| *c > 100) {
            let (x, y) = (i as u32 % width, i as u32 / width);
            found = Some(found.map_or((x, y, x, y), |(l, t, r, b)| (l.min(x), t.min(y), r.max(x), b.max(y))));
        }
    }
    found
}

#[test]
fn shadows_are_fast_and_still_land_where_they_should() {
    // Twelve shadowed shapes and a shadowed title on a full HD frame: each used to blur the whole frame.
    fs::write(
        file("shadows.mjs"),
        r##"export default function draw(ctx, t, info) {
  ctx.fillStyle = "#ffffff"; ctx.fillRect(0, 0, info.width, info.height);
  ctx.shadowColor = "rgba(0,0,0,1)"; ctx.shadowBlur = 20; ctx.shadowOffsetX = 40; ctx.shadowOffsetY = 40;
  ctx.fillStyle = "#ff0000";
  for (let i = 0; i < 12; i++) ctx.fillRect(100 + i * 140, 600, 80, 200);
  ctx.font = "bold 96px Inter"; ctx.fillText("Shadowed title", 100, 200);
  // A shadow with a filter goes through a layer: it must still reach outside the shape.
  ctx.filter = "blur(1px)"; ctx.fillStyle = "#0000ff"; ctx.fillRect(100, 300, 100, 100);
}"##,
    )
    .unwrap();
    let started = std::time::Instant::now();
    let result = ok_json(&["graphics", "canvas", &file("shadows.mjs"), &file("shadows.mp4"), "--duration", "1", "--fps", "10"]);
    assert_eq!(result["frames"], 10);
    assert!(started.elapsed().as_secs_f64() < 20.0, "10 shadowed full HD frames took {:?}", started.elapsed());
    ok(&["graphics", "canvas", &file("shadows.mjs"), &file("shadows.png")]);
    let out = file("shadows.png");
    assert_eq!(pixel(&out, 140, 700), "srgb(255,0,0)"); // the shape
    assert!(mean(&out, Some("10x10+195+815")) < 0.2, "no shadow 40 px down and right of the bar"); // its shadow
    assert!(mean(&out, Some("10x10+215+425")) < 0.3, "no shadow outside the filtered (layered) shape");
    assert!(mean(&out, Some("10x10+600+500")) > 0.95, "shadow where there should be none");
}

#[test]
fn titles_fit_the_frame_wrap_cjk_and_long_words_and_read_right_to_left() {
    // A long title, a long Japanese title and one word longer than a phone frame all stay inside the frame.
    let cases: [(&str, &[&str], u32); 3] = [
        (
            "fit-long.png",
            &[
                "--text",
                "The Quick Brown Fox Jumps Over The Lazy Dog While The Cat Watches From The Windowsill Quietly Tonight",
                "--subtitle",
                "A subtitle that is long enough to need two lines when it is set in the frame",
            ],
            1920,
        ),
        ("fit-cjk.png", &["--text", "新しいビデオへようこそ、今日は編集について話します"], 1920),
        ("fit-word.png", &["--text", "Supercalifragilisticexpialidocious", "--width", "1080", "--height", "1920"], 1080),
    ];
    for (name, args, width) in cases {
        ok(&[&["graphics", "title", &file(name)], args].concat());
        let (left, top, right, bottom) = ink_box(&file(name), width).expect("no text drawn");
        let height = if width == 1080 { 1920 } else { 1080 };
        assert!(left > 20 && right < width - 20 && top > 20 && bottom < height - 20, "{name}: text at {left},{top}..{right},{bottom}");
    }
    // The Japanese title breaks into lines (it used to be one line wider than the frame).
    let (_, top, _, bottom) = ink_box(&file("fit-cjk.png"), 1920).unwrap();
    assert!(bottom - top > 250, "the Japanese title is one line");
    // The still of a long title shows every word: the same as the title without animation.
    let long = "The Quick Brown Fox Jumps Over The Lazy Dog While The Cat Watches";
    ok(&["graphics", "title", &file("still-none.png"), "--text", long, "--animation", "none"]);
    ok(&["graphics", "title", &file("still-rise.png"), "--text", long]);
    assert!(region_diff(&file("still-none.png"), &file("still-rise.png"), "1920x1080+0+0") < 0.01, "the still misses words");
    // Arabic reads right to left: the first word comes in first, at the right end of the title. Measured against the
    // whole title, as each system's Arabic font is its own width (one line on macOS, two with Linux's DejaVu Sans).
    assert!(joedit::areas::graphics::right_to_left("مرحبا بكم") && !joedit::areas::graphics::right_to_left("Hello مرحبا"));
    ok(&["graphics", "title", &file("rtl.mp4"), "--text", "مرحبا بكم في العرض الجديد", "--width", "640", "--height", "360", "--duration", "3"]);
    frame_at(&file("rtl.mp4"), 0.05, &file("rtl-early.png")); // the second word starts at 0.07 s
    frame_at(&file("rtl.mp4"), 2.0, &file("rtl-full.png"));
    let (left, _, right, _) = ink_box(&file("rtl-early.png"), 640).expect("no word in yet");
    let (full_left, _, full_right, _) = ink_box(&file("rtl-full.png"), 640).expect("no title");
    let middle = (full_left + full_right) / 2;
    assert!(left > middle && right + 10 >= full_right, "the first Arabic word is at {left}..{right}, not at the right of the title {full_left}..{full_right}");
}

#[test]
fn templates_scale_for_phones_and_take_layout_options() {
    // On a phone frame the title is as big as on a 1920x1080 frame (it used to be half the size).
    ok(&["graphics", "title", &file("wide.png"), "--text", "Summer"]);
    ok(&["graphics", "title", &file("phone.png"), "--text", "Summer", "--width", "1080", "--height", "1920"]);
    let height = |name: &str, width: u32| ink_box(&file(name), width).map(|(_, t, _, b)| b - t).unwrap();
    let (wide, phone) = (height("wide.png", 1920), height("phone.png", 1080));
    assert!(phone as f64 > wide as f64 * 0.9, "phone title {phone} px tall, wide {wide} px");
    // Align and position move it; size sets it.
    ok(&["graphics", "title", &file("left.png"), "--text", "Left aligned", "--align", "left", "--position", "top", "--size", "100"]);
    ok(&["graphics", "title", &file("left2.png"), "--text", "Left aligned", "--align", "left", "--position", "top", "--size", "200"]);
    let (left, top, right, _) = ink_box(&file("left.png"), 1920).unwrap();
    let (_, _, right2, _) = ink_box(&file("left2.png"), 1920).unwrap();
    assert!(left < 300 && top < 300, "left/top title at {left},{top}");
    assert!(f64::from(right2 - left) > f64::from(right - left) * 1.7, "--size 200 is not twice --size 100: {} and {}", right2 - left, right - left);
    let wrong = cli(&["graphics", "title", &file("x.png"), "--text", "x", "--animation", "spin"]);
    assert!(wrong.code == 1 && wrong.stderr.contains("rise, fade, pop, slide, type, none"), "{}", wrong.stderr);
    // A size that does not fit is made smaller, and says so.
    let big = ok_json(&["graphics", "title", &file("big.png"), "--text", "Far too big", "--size", "900"]);
    assert!(big["warnings"][0].as_str().unwrap().contains("made smaller"), "{big}");
    // Every animation renders.
    for animation in ["rise", "fade", "pop", "slide", "type", "none"] {
        ok(&["graphics", "title", &file("anim.mp4"), "--text", "Two words", "--animation", animation, "--width", "320", "--height", "180", "--duration", "1"]);
    }
    // A lower third with a long name wraps inside the frame; a right-to-left name sits on the right.
    ok(&[
        "graphics",
        "lower-third",
        &file("lt-long.png"),
        "--text",
        "Maximilian Alexander von Habsburg-Lothringen the Third of Austria",
        "--subtitle",
        "Director of International Partnerships and Strategic Initiatives",
    ]);
    let (_, _, right, _) = ink_box(&file("lt-long.png"), 1920).unwrap();
    assert!(right < 1900, "the lower third runs off the frame ({right})");
    ok(&["graphics", "lower-third", &file("lt-rtl.png"), "--text", "داود الأحمد", "--subtitle", "مهندس"]);
    let (left, _, _, _) = ink_box(&file("lt-rtl.png"), 1920).unwrap();
    assert!(left > 960, "the Arabic lower third is not on the right ({left})");
    // An unknown brand font is named in a warning.
    fs::write(file("brand-font.json"), r#"{"fonts": {"heading": "Comic Sansz"}}"#).unwrap();
    let warned = ok_json(&["graphics", "title", &file("x.png"), "--text", "x", "--brand", &file("brand-font.json")]);
    assert!(warned["warnings"][0].as_str().unwrap().contains("Comic Sansz"), "{warned}");
}

#[test]
fn counters_land_on_the_exact_final_value() {
    for (args, shows) in [
        (vec!["--to", "99.95", "--suffix", "%"], "99.95%"),
        (vec!["--to", "1.25", "--prefix", "$"], "$1.25"),
        (vec!["--to", "0.005", "--suffix", " s"], "0.005 s"),
        (vec!["--to", "1234567"], "1,234,567"),
        (vec!["--to", "2", "--decimals", "1"], "2.0"),
    ] {
        let result = ok_json(&[&["graphics", "counter", &file("count.png")], &args[..]].concat());
        assert_eq!(result["shows"], shows, "{args:?}");
    }
}

#[test]
fn see_through_jpgs_are_refused_and_pictures_keep_their_exact_size() {
    let run = cli(&["graphics", "title", &file("t.jpg"), "--text", "x", "--transparent"]);
    assert!(run.code == 1 && run.stderr.contains("cannot be see-through"), "{}", run.stderr);
    let run = cli(&["graphics", "lower-third", &file("lt.jpg"), "--text", "x"]);
    assert!(run.code == 1 && run.stderr.contains(".jpg cannot be"), "{}", run.stderr);
    let made = ok_json(&["graphics", "title", &file("odd.png"), "--text", "Odd", "--width", "641", "--height", "361"]);
    assert_eq!((made["made"]["width"].clone(), made["made"]["height"].clone()), (641.into(), 361.into()));
}

#[test]
fn a_drawing_that_never_finishes_is_stopped_with_its_line() {
    fs::write(file("loop.mjs"), "export default function draw(ctx, t) {\n  if (t > 0.05) {\n    while (true) {}\n  }\n}\n").unwrap();
    let started = std::time::Instant::now();
    let run = cli(&["graphics", "canvas", &file("loop.mjs"), &file("loop.mp4"), "--duration", "1", "--fps", "10", "--timeout", "1"]);
    assert!(run.code == 1 && run.stderr.contains("did not finish within 1 s") && run.stderr.contains("loop.mjs line"), "{}", run.stderr);
    assert!(started.elapsed().as_secs_f64() < 15.0, "took {:?}", started.elapsed());
}

#[test]
fn canvas_audio_takes_short_sounds_without_a_beat() {
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=880:duration=1", &file("beep.wav")]);
    fs::write(
        file("beep.mjs"),
        r##"export default function draw(ctx, t, info) {
  if (info.audio.bpm !== null || info.audio.beats.length !== 0 || info.audio.levels.length === 0) throw new Error(JSON.stringify(info.audio).slice(0, 80));
  ctx.fillStyle = "#fff"; ctx.fillRect(0, 0, 10, 10);
}"##,
    )
    .unwrap();
    ok(&["graphics", "canvas", &file("beep.mjs"), &file("beep.mp4"), "--duration", "1", "--fps", "10", "--width", "64", "--height", "64", "--audio", &file("beep.wav")]);
    assert!(video_info(&file("beep.mp4")).3, "the sound is not in the video");
}

// A transcript: words 0.3 s apart, the last one claiming a long silence.
fn caption_words() -> String {
    let text = "so today we are going to talk about how to make a video look great. with simple tools and a little patience";
    let mut words: Vec<serde_json::Value> =
        text.split(' ').enumerate().map(|(i, w)| serde_json::json!({"word": w, "start": 0.3 + i as f64 * 0.3, "end": 0.55 + i as f64 * 0.3})).collect();
    let last = words.len() - 1;
    words[last]["end"] = serde_json::json!(30.0);
    let path = file("caption-words.json");
    fs::write(&path, serde_json::json!({ "words": words }).to_string()).unwrap();
    path
}

#[test]
fn captions_have_layout_options_style_aware_groups_and_never_linger() {
    let words = caption_words();
    // Subtitles (minimal) hold a whole phrase; the word-by-word styles hold a few words, fewer on a phone.
    let groups = |extra: &[&str]| ok_json(&[&["graphics", "captions", &words, &file("cap.png"), "--time", "1"], extra].concat())["groups"].as_u64().unwrap();
    let (minimal, pop, phone) = (groups(&["--style", "minimal"]), groups(&["--style", "pop"]), groups(&["--style", "pop", "--width", "1080", "--height", "1920"]));
    assert!(minimal < pop && pop <= phone, "groups: minimal {minimal}, pop {pop}, phone {phone}");
    // Layout options: a top caption in a box.
    ok(&["graphics", "captions", &words, &file("cap-top.png"), "--time", "1", "--position", "top", "--box", "rgba(0,0,255,1)", "--size", "60", "--highlight", "#00ff00"]);
    let (_, top, _, bottom) = ink_box(&file("cap-top.png"), 1920).unwrap();
    assert!(top < 300 && bottom < 400, "top caption at {top}..{bottom}");
    assert!(rgba(&file("cap-top.png"), None).chunks(4).any(|p| p == [0, 0, 255, 255]), "no box");
    // The last word does not stay on screen through the 30 s it claims.
    ok(&["graphics", "captions", &words, &file("cap-late.png"), "--time", "15"]);
    assert!(ink_box(&file("cap-late.png"), 1920).is_none(), "a caption is still up 8 s after the last word");
    // A video overlay with an entrance animation.
    let made = ok_json(&["graphics", "captions", &words, &file("cap.mov"), "--animation", "pop", "--width", "640", "--height", "360", "--duration", "4"]);
    assert!(made["groups"].as_u64().unwrap() > 1);
    let wrong = cli(&["graphics", "captions", &words, &file("cap.png"), "--animation", "spin"]);
    assert!(wrong.code == 1 && wrong.stderr.contains("none, fade, pop"), "{}", wrong.stderr);
}

#[test]
fn a_page_that_never_finishes_is_stopped_and_page_errors_are_reported() {
    if !has_chrome() {
        return skip("Chrome not found");
    }
    fs::write(file("hang.html"), "<!doctype html><body><script>window.joedit.render = (t) => { if (t > 0.5) while (true) {} };</script></body>").unwrap();
    let started = std::time::Instant::now();
    let run = cli(&["graphics", "still", &file("hang.html"), &file("hang.png"), "--time", "1", "--width", "64", "--height", "64", "--timeout", "2"]);
    assert!(run.code == 1 && run.stderr.contains("did not answer within 2 s"), "{}", run.stderr);
    assert!(started.elapsed().as_secs_f64() < 60.0, "took {:?}", started.elapsed());
    fs::write(file("bad.html"), "<!doctype html><body><script>console.error('oops here'); nope();</script></body>").unwrap();
    let result = ok_json(&["graphics", "still", &file("bad.html"), &file("bad.png"), "--time", "0", "--width", "64", "--height", "64"]);
    let warnings = result["warnings"].to_string();
    assert!(warnings.contains("oops here") && warnings.contains("nope"), "{result}");
}

// ---------- Final round: captions in Chinese and Japanese, caption groups, brand names and fonts ----------

// Caption words from (word, start, end).
fn timed(words: &[(&str, f64, f64)]) -> Vec<graphics::CaptionWord> {
    let list: Vec<serde_json::Value> = words.iter().map(|(word, start, end)| serde_json::json!({ "word": word, "start": start, "end": end })).collect();
    serde_json::from_value(serde_json::Value::Array(list)).unwrap()
}

fn texts(groups: &[Vec<graphics::CaptionWord>]) -> Vec<String> {
    groups.iter().map(|g| g.iter().map(|w| w.word.trim()).collect::<Vec<_>>().join(" ")).collect()
}

#[test]
fn captions_break_at_pauses_and_split_long_phrases_into_even_parts() {
    // A pause of 0.3 s ends a caption even with no punctuation.
    let paused = timed(&[("we", 0.0, 0.2), ("start", 0.25, 0.5), ("here", 0.55, 0.8), ("then", 1.1, 1.3), ("go", 1.35, 1.5)]);
    assert_eq!(texts(&graphics::caption_groups(&paused, 40)), ["we start here", "then go"]);
    // A phrase a little too long for one caption becomes two even halves, never a full caption and one word.
    let said = ["seven", "short", "words", "spoken", "without", "any", "break"];
    let words: Vec<(&str, f64, f64)> = said.iter().enumerate().map(|(i, w)| (*w, i as f64 * 0.3, i as f64 * 0.3 + 0.25)).collect();
    let groups = texts(&graphics::caption_groups(&timed(&words), 36));
    assert_eq!(groups.len(), 2, "{groups:?}");
    assert!(groups.iter().all(|g| g.split(' ').count() >= 3), "a word left alone: {groups:?}");
    // Japanese words have no spaces between them, so they count (and fit) without them.
    let japanese = timed(&[("今日", 0.0, 0.3), ("は", 0.35, 0.5), ("とても", 0.55, 0.9), ("いい", 0.95, 1.2), ("天気", 1.25, 1.5)]);
    assert_eq!(graphics::caption_groups(&japanese, 11).len(), 1);
    assert!(graphics::joined_words("今日", "は") && !graphics::joined_words("today", "は") && !graphics::joined_words("안녕", "하세요"));
}

#[test]
fn japanese_captions_have_no_spaces_between_words() {
    // Whisper gives Japanese as words ("今日 / は / とても …"); on screen they are one run of text, as wide as the
    // same sentence given as one word.
    let words = [("今日", 0.0, 0.3), ("は", 0.35, 0.5), ("とても", 0.55, 0.9), ("いい", 0.95, 1.2), ("天気", 1.25, 1.5), ("です", 1.55, 1.8), ("ね。", 1.85, 2.1)];
    let list: Vec<serde_json::Value> = words.iter().map(|(word, start, end)| serde_json::json!({ "word": word, "start": start, "end": end })).collect();
    fs::write(file("ja-words.json"), serde_json::json!({ "words": list }).to_string()).unwrap();
    fs::write(file("ja-one.json"), serde_json::json!({ "words": [{ "word": "今日はとてもいい天気ですね。", "start": 0.0, "end": 2.1 }] }).to_string()).unwrap();
    for name in ["ja-words", "ja-one"] {
        ok(&["graphics", "captions", &file(&format!("{name}.json")), &file(&format!("{name}.png")), "--time", "1.0", "--style", "minimal", "--width", "960", "--height", "540"]);
    }
    let (left, _, right, _) = ink_box(&file("ja-words.png"), 960).unwrap();
    let (one_left, _, one_right, _) = ink_box(&file("ja-one.png"), 960).unwrap();
    assert!((right - left).abs_diff(one_right - one_left) <= 6, "words {} px wide, one run {} px", right - left, one_right - one_left);
}

#[test]
fn canvas_text_takes_brand_font_and_color_names() {
    // info.text with font "heading" and color "primary" draws in the brand's heading font and primary color.
    fs::write(file("brand-text.json"), r##"{"colors": {"primary": "#FF0000"}, "fonts": {"heading": "Playfair Display"}}"##).unwrap();
    for (name, style) in [("named", r#"{ size: 60, font: "heading", color: "primary" }"#), ("direct", r##"{ size: 60, font: "Playfair Display", color: "#FF0000" }"##)] {
        let code = format!("export default function draw(ctx, t, info) {{ ctx.fillStyle = \"#fff\"; ctx.fillRect(0, 0, info.width, info.height); info.text(ctx, \"Quality\", 10, 10, {style}); }}");
        fs::write(file(&format!("brand-{name}.mjs")), code).unwrap();
        let (module, picture) = (file(&format!("brand-{name}.mjs")), file(&format!("brand-{name}.png")));
        ok(&["graphics", "canvas", &module, &picture, "--time", "0", "--width", "320", "--height", "100", "--brand", &file("brand-text.json")]);
    }
    assert!(region_diff(&file("brand-named.png"), &file("brand-direct.png"), "320x100+0+0") < 0.001);
    assert!(rgba(&file("brand-named.png"), None).chunks(4).any(|p| p[0] > 240 && p[1] < 30 && p[2] < 30), "not in the brand's red");
}

#[test]
fn templates_take_a_font_warn_when_much_smaller_and_check_the_brand() {
    let size = ["--width", "640", "--height", "360"];
    ok(&[&["graphics", "title", &file("font-bebas.png"), "--text", "Hello", "--font", "Bebas Neue"], &size[..]].concat());
    ok(&[&["graphics", "title", &file("font-play.png"), "--text", "Hello", "--font", "Playfair Display"], &size[..]].concat());
    assert!(region_diff(&file("font-bebas.png"), &file("font-play.png"), "640x360+0+0") > 0.002, "--font changed nothing");
    let long = "A very long title that cannot fit on one single line of this frame at any readable size";
    let small = ok_json(&[&["graphics", "title", &file("one-line.png"), "--text", long, "--max-lines", "1"], &size[..]].concat());
    assert!(small["warnings"].to_string().contains("much smaller"), "{small}");
    fs::write(file("bad-brand.json"), r##"{"colors": {"primary": "#GGGGGG"}}"##).unwrap();
    let bad = cli(&[&["graphics", "title", &file("x.png"), "--text", "Hi", "--brand", &file("bad-brand.json")], &size[..]].concat());
    assert!(bad.code == 1 && bad.stderr.contains("colors.primary"), "{}", bad.stderr);
    fs::write(file("typo-brand.json"), r##"{"colours": {"primary": "#FF0000"}}"##).unwrap();
    let typo = ok_json(&[&["graphics", "title", &file("x.png"), "--text", "Hi", "--brand", &file("typo-brand.json")], &size[..]].concat());
    assert!(typo["warnings"].to_string().contains("colors"), "{typo}");
}

#[test]
fn a_page_font_used_only_on_a_canvas_is_ready_on_the_first_frame() {
    if !has_chrome() {
        return skip("Chrome not found");
    }
    // Inter is used only by the canvas (no text on the page uses it): frame 0 is drawn in Inter, the same as on a
    // page whose text uses Inter too (off screen), not in a fallback font.
    let page = r##"<!doctype html><body style="margin:0;background:#fff"><canvas id="c" width="400" height="100"></canvas>EXTRA<script>
        window.joedit.render = () => { const ctx = document.getElementById("c").getContext("2d"); ctx.fillStyle = "#fff"; ctx.fillRect(0, 0, 400, 100);
          ctx.fillStyle = "#000"; ctx.font = "bold 56px Inter"; ctx.fillText("Quality", 10, 70); };</script></body>"##;
    fs::write(file("canvas-font.html"), page.replace("EXTRA", "")).unwrap();
    fs::write(file("dom-font.html"), page.replace("EXTRA", r#"<div style="position:absolute;left:-999px;font:bold 56px Inter">Quality</div>"#)).unwrap();
    ok(&["graphics", "still", &file("canvas-font.html"), &file("font-canvas.png"), "--time", "0", "--width", "400", "--height", "100"]);
    ok(&["graphics", "still", &file("dom-font.html"), &file("font-dom.png"), "--time", "0", "--width", "400", "--height", "100"]);
    assert!(region_diff(&file("font-canvas.png"), &file("font-dom.png"), "400x100+0+0") < 0.001, "the first frame is not in Inter");
}
