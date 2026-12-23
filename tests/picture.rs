//! The picture area: sizes, colors, text, fit, compose, batch, animate, and the AI commands (generate, upscale,
//! cutout, depth, parallax). Run with: cargo test --test picture

mod common;

use common::*;
use joedit::areas::{picture, video};
use joedit::core::shared::{FrameOptions, read_frames};
use serde_json::json;
use std::fs;
use std::sync::LazyLock;

// The details of a picture made by a test.
fn info(path: &str) -> picture::PictureInfo {
    picture::info(path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

// The same as { width, height, format } in the TypeScript tests.
fn picture_info(width: u32, height: u32, format: &str) -> picture::PictureInfo {
    picture::PictureInfo { width, height, format: format.to_string() }
}

// The numbers in a color text like "srgb(1,2,3)".
fn channels(color: &str) -> Vec<f64> {
    regex::Regex::new(r"[\d.]+").unwrap().find_iter(color).map(|m| m.as_str().parse().unwrap()).collect()
}

// A red ball (radius 70) on white, for the AI tests (made once).
static SUBJECT: LazyLock<String> = LazyLock::new(|| {
    let path = file("subject.png");
    paint(&path, 320, 240, |x, y| if in_circle(x, y, 160.0, 120.0, 70.0) { RED } else { WHITE });
    path
});

fn subject() -> String {
    SUBJECT.clone()
}

#[test]
fn info_reports_size_and_format() {
    setup();
    let result = ok_json(&["picture", "info", &file("in.png")]);
    assert_eq!(result, json!({ "ok": true, "width": 400, "height": 300, "format": "PNG" }));
}

#[test]
fn resize_keeps_aspect_ratio_with_only_width() {
    setup();
    ok(&["picture", "resize", &file("in.png"), &file("resize.png"), "--width", "200"]);
    assert_eq!(info(&file("resize.png")), picture_info(200, 150, "PNG"));
}

#[test]
fn resize_to_exact_size() {
    setup();
    ok(&["picture", "resize", &file("in.png"), &file("resize2.png"), "--width", "100", "--height", "100"]);
    assert_eq!(info(&file("resize2.png")).width, 100);
    assert_eq!(info(&file("resize2.png")).height, 100);
}

#[test]
fn crop() {
    setup();
    ok(&["picture", "crop", &file("in.png"), &file("crop.png"), "--x", "10", "--y", "10", "--width", "50", "--height", "40"]);
    let result = info(&file("crop.png"));
    assert_eq!((result.width, result.height), (50, 40));
}

#[test]
fn rotate_90_swaps_width_and_height() {
    setup();
    ok(&["picture", "rotate", &file("in.png"), &file("rotate.png"), "--degrees", "90"]);
    let result = info(&file("rotate.png"));
    assert_eq!((result.width, result.height), (300, 400));
    // Any other angle makes room for the turned picture, with see-through corners.
    ok(&["picture", "rotate", &file("in.png"), &file("rotate45.png"), "--degrees", "45"]);
    let turned = info(&file("rotate45.png"));
    assert_eq!((turned.width, turned.height), (495, 495));
    assert_eq!(rgba(&file("rotate45.png"), Some("1x1+2+2"))[3], 0);
}

#[test]
fn flip_horizontal_moves_blue_corner_to_the_left() {
    setup();
    ok(&["picture", "flip", &file("in.png"), &file("flipH.png"), "--direction", "horizontal"]);
    assert!(pixel(&file("flipH.png"), 10, 10).contains("(0,0,255)"));
}

#[test]
fn flip_vertical_moves_blue_corner_to_the_bottom() {
    setup();
    ok(&["picture", "flip", &file("in.png"), &file("flipV.png"), "--direction", "vertical"]);
    assert!(pixel(&file("flipV.png"), 390, 290).contains("(0,0,255)"));
}

#[test]
fn grayscale() {
    setup();
    ok(&["picture", "grayscale", &file("in.png"), &file("gray.png")]);
    // In a gray picture red, green and blue are equal.
    let c = channels(&pixel(&file("gray.png"), 10, 10));
    assert!(c[0] == c[1] && c[1] == c[2], "not gray: {c:?}");
    // The tone matches sharp: pure red, green and blue become 127, 220 and 76; white, black and gray stay.
    let colors: [[u8; 4]; 6] = [RED, [0, 255, 0, 255], BLUE, WHITE, BLACK, [128, 128, 128, 255]];
    paint(&file("gray-in.png"), 6, 1, |x, _| colors[x as usize]);
    ok(&["picture", "grayscale", &file("gray-in.png"), &file("gray-out.png")]);
    let tones: Vec<u8> = rgba(&file("gray-out.png"), None).chunks(4).map(|p| p[0]).collect();
    assert_eq!(tones, vec![127, 220, 76, 255, 0, 128]);
}

#[test]
fn svg_pictures_open_like_any_other() {
    // The shared picture loader (picture commands, compose, movie layers) draws SVG at its own size.
    fs::write(file("shape.svg"), r##"<svg xmlns="http://www.w3.org/2000/svg" width="60" height="30"><rect width="30" height="30" fill="#ff0000"/><rect x="30" width="30" height="30" fill="#0000ff"/></svg>"##).unwrap();
    ok(&["picture", "flip", &file("shape.svg"), &file("shape-flipped.png"), "--direction", "horizontal"]);
    let out = file("shape-flipped.png");
    assert_eq!(joedit::core::shared::probe(&out).unwrap().streams[0].width, 60);
    assert_eq!(pixel(&out, 10, 15), "srgb(0,0,255)");
    assert_eq!(pixel(&out, 50, 15), "srgb(255,0,0)");
}

#[test]
fn brightness_makes_it_brighter() {
    setup();
    ok(&["picture", "brightness", &file("in.png"), &file("bright.png"), "--amount", "40"]);
    assert!(mean(&file("bright.png"), None) > mean(&file("in.png"), None));
}

#[test]
fn contrast() {
    setup();
    ok(&["picture", "contrast", &file("in.png"), &file("contrast.png"), "--amount", "-50"]);
    assert!(fs::metadata(file("contrast.png")).is_ok());
    // Less contrast pulls red towards middle gray.
    let c = channels(&pixel(&file("contrast.png"), 10, 290));
    assert!(c[0] < 255.0 && c[1] > 0.0, "{c:?}");
}

#[test]
fn blur() {
    setup();
    ok(&["picture", "blur", &file("in.png"), &file("blur.png"), "--radius", "5"]);
    // The sharp edge between red and blue becomes a mix.
    let edge = pixel(&file("blur.png"), 200, 50);
    assert!(!edge.contains("(255,0,0)") && !edge.contains("(0,0,255)"), "{edge}");
}

#[test]
fn text_changes_the_picture() {
    setup();
    ok(&["picture", "text", &file("in.png"), &file("text.png"), "--text", "Hello", "--x", "20", "--y", "200", "--size", "40", "--color", "yellow"]);
    assert_ne!(mean(&file("text.png"), None), mean(&file("in.png"), None));
}

#[test]
fn convert_to_jpg() {
    setup();
    ok(&["picture", "convert", &file("in.png"), &file("out.jpg"), "--quality", "80"]);
    assert_eq!(info(&file("out.jpg")).format, "JPEG");
}

#[test]
fn grade_noir_makes_a_red_picture_gray() {
    setup();
    ok(&["picture", "grade", &file("in.png"), &file("noir.png"), "--look", "noir"]);
    let c = channels(&pixel(&file("noir.png"), 10, 290));
    assert!((c[0] - c[1]).abs() < 3.0 && (c[1] - c[2]).abs() < 3.0, "not gray: {c:?}");
    assert_eq!(cli(&["picture", "grade", &file("in.png"), &file("x.png"), "--look", "disco"]).code, 1);
}

#[test]
fn effects_letterbox_bars_and_vignette_corners() {
    setup();
    ok(&["picture", "effects", &file("in.png"), &file("fx.png"), "--letterbox", "2.39", "--vignette", "0.8"]);
    assert_eq!(info(&file("fx.png")), picture_info(400, 300, "PNG"));
    // 400 wide at 2.39:1 is 167 tall, so the bars are about 66 pixels each.
    assert_eq!(pixel(&file("fx.png"), 200, 10), "srgb(0,0,0)");
    assert_eq!(pixel(&file("fx.png"), 200, 290), "srgb(0,0,0)");
    assert!(mean(&file("fx.png"), None) < mean(&file("in.png"), None));
    assert_eq!(cli(&["picture", "effects", &file("in.png"), &file("x.png")]).code, 1);
}

#[test]
fn animate_turns_a_picture_into_a_video_with_a_camera_move() {
    setup();
    let result = ok_json(&["picture", "animate", &file("in.png"), &file("kb.mp4"), "--duration", "2", "--motion", "pan-right", "--width", "320", "--height", "180", "--amount", "0.5"]);
    assert_eq!(result["frames"], 60);
    let details = video::info(&file("kb.mp4")).unwrap();
    assert_eq!((details.width, details.height), (320, 180));
    // Panning moves the edge between red and blue, so the start and end frames differ.
    frame_at(&file("kb.mp4"), 0.0, &file("kb-start.png"));
    frame_at(&file("kb.mp4"), 1.95, &file("kb-end.png"));
    assert!(region_diff(&file("kb-start.png"), &file("kb-end.png"), "320x180+0+0") > 0.05);
    assert_eq!(cli(&["picture", "animate", &file("in.png"), &file("x.mp4"), "--motion", "spin"]).code, 1);
}

#[test]
fn animate_glides_from_edge_to_edge_and_makes_gifs() {
    setup();
    // A gray ramp, black on the left and white on the right: the gray of a pixel says where the view is.
    let ramp = file("ramp.png");
    paint(&ramp, 640, 360, |x, _| {
        let v = (x * 255 / 639) as u8;
        [v, v, v, 255]
    });
    let options = picture::AnimateOptions { motion: Some("pan-right".into()), amount: Some(0.5), width: Some(320.0), height: Some(180.0), duration: Some(1.0), fps: Some(10.0) };
    assert_eq!(picture::animate(&ramp, &file("ramp.mp4"), &options).unwrap().frames, 10);
    // Zoomed in 1.5x, the view is 2/3 of the picture: it starts at the left edge and ends at the right one, and the
    // middle of the frame moves on every frame (sub-pixel steps: no frame stands still).
    let gray = |n: u32, x: u32| {
        let still = file(&format!("ramp-{n}.png"));
        frame_at(&file("ramp.mp4"), f64::from(n) / 10.0, &still);
        channels(&pixel(&still, x, 90))[0]
    };
    let middles: Vec<f64> = (0..10).map(|n| gray(n, 160)).collect();
    near(middles[0], 85.0, 4.0);
    near(middles[9], 170.0, 4.0);
    assert!(middles.windows(2).all(|pair| pair[1] > pair[0]), "{middles:?}");
    near(gray(0, 0), 0.0, 4.0);
    near(gray(9, 319), 255.0, 4.0);
    // A .gif gets its own palette.
    assert_eq!(picture::animate(&ramp, &file("ramp.gif"), &options).unwrap().frames, 10);
    assert_eq!(info(&file("ramp.gif")), picture_info(320, 180, "GIF"));
}

#[test]
fn animate_moves_a_slow_pan_by_fractions_of_a_pixel() {
    setup();
    // Black on the left half, white on the right: how much of a row is dark says where the edge is, to a fraction
    // of a pixel.
    let edge = file("edge.png");
    paint(&edge, 320, 180, |x, _| if x < 160 { BLACK } else { WHITE });
    // Zoomed in 1.02x, the pan moves the picture 6.4 pixels in 20 frames (never a whole pixel from one to the next):
    // the edge eases from 163.2 to 156.8. A .mkv is encoded nearly lossless, so the encoder keeps the fractions.
    let options = picture::AnimateOptions { motion: Some("pan-right".into()), amount: Some(0.02), width: Some(320.0), height: Some(180.0), duration: Some(2.0), fps: Some(10.0) };
    assert_eq!(picture::animate(&edge, &file("edge.mkv"), &options).unwrap().frames, 20);
    let rows = 60..120;
    let edges: Vec<f64> = read_frames(&file("edge.mkv"), &FrameOptions::default())
        .unwrap()
        .map(|frame| {
            let pixels = frame.unwrap().pixels;
            let dark: f64 = pixels[rows.start * 320 * 4..rows.end * 320 * 4].chunks(4).map(|p| 1.0 - f64::from(p[0]) / 255.0).sum();
            dark / rows.len() as f64
        })
        .collect();
    assert_eq!(edges.len(), 20);
    // Every frame's edge is where the smooth move puts it: frames cut at whole pixels would be up to 0.5 off.
    for (n, found) in edges.iter().enumerate() {
        let p = 0.5 - 0.5 * (std::f64::consts::PI * n as f64 / 19.0).cos();
        near(*found, 163.2 - 6.4 * p, 0.15);
    }
}

#[test]
fn generate_makes_a_picture_from_a_description() {
    if !has_pack("image") {
        return skip("image pack not installed");
    }
    setup();
    let result = ok_json(&["picture", "generate", &file("made.jpg"), "--prompt", "a red apple on a white table", "--width", "512", "--height", "384", "--steps", "4", "--seed", "1"]);
    assert_eq!(result["seed"], 1);
    assert_eq!(info(&file("made.jpg")), picture_info(512, 384, "JPEG"));
    assert_eq!(cli(&["picture", "generate", &file("x.png")]).code, 1); // no --prompt
}

#[test]
fn upscale_makes_a_picture_bigger() {
    if !has_asset("upscaler") {
        return skip("upscaler asset not installed");
    }
    setup();
    ok(&["picture", "resize", &file("in.png"), &file("small.png"), "--width", "100"]);
    let result = ok_json(&["picture", "upscale", &file("small.png"), &file("big.png"), "--scale", "3"]);
    assert_eq!((result["width"].as_f64(), result["height"].as_f64()), (Some(300.0), Some(225.0)));
    assert_eq!(info(&file("big.png")), picture_info(300, 225, "PNG"));
    assert_eq!(cli(&["picture", "upscale", &file("small.png"), &file("x.png"), "--scale", "5"]).code, 1);
}

#[test]
fn cutout_removes_the_background() {
    if !has_model("cutout") {
        return skip("cutout model not installed");
    }
    setup();
    ok(&["picture", "cutout", &subject(), &file("cut.png")]);
    // The ball stays, the white around it becomes see-through.
    let middle = pixel(&file("cut.png"), 160, 120);
    assert!(regex::Regex::new(r"^srgba?\(25\d,").unwrap().is_match(&middle), "{middle}");
    assert_eq!(rgba(&file("cut.png"), Some("1x1+5+5"))[3], 0);
    ok(&["picture", "cutout", &subject(), &file("mask.png"), "--mask"]);
    let covered = mean(&file("mask.png"), None);
    assert!(covered > 0.1 && covered < 0.5, "{covered}");
    // A see-through result needs a format that keeps it.
    assert_eq!(cli(&["picture", "cutout", &subject(), &file("x.jpg")]).code, 1);
}

#[test]
fn depth_makes_a_near_white_far_black_map() {
    if !has_model("depth") {
        return skip("depth model not installed");
    }
    setup();
    let result = ok_json(&["picture", "depth", &subject(), &file("depth.png")]);
    assert_eq!((result["width"].as_u64(), result["height"].as_u64()), (Some(320), Some(240)));
    assert_eq!(info(&file("depth.png")), picture_info(320, 240, "PNG"));
}

#[test]
fn parallax_moves_near_parts_more_than_far_parts() {
    if !has_gpu() {
        return skip("no graphics chip");
    }
    setup();
    // A hand-made depth map: the top half is near (white), the bottom half far (black).
    paint(&file("halves-depth.png"), 400, 300, |_, y| if y < 150 { WHITE } else { BLACK });
    paint(&file("checks.png"), 400, 300, |x, y| if (x / 32 + y / 32) % 2 == 1 { WHITE } else { [128, 128, 128, 255] });
    let result = ok_json(&[
        "picture", "parallax", &file("checks.png"), &file("parallax.mp4"), "--depth", &file("halves-depth.png"),
        "--motion", "pan-right", "--duration", "1", "--width", "320", "--height", "240",
    ]);
    assert_eq!(result["frames"], 30);
    frame_at(&file("parallax.mp4"), 0.0, &file("px-start.png"));
    frame_at(&file("parallax.mp4"), 0.95, &file("px-end.png"));
    let near_move = region_diff(&file("px-start.png"), &file("px-end.png"), "320x80+0+20");
    let far_move = region_diff(&file("px-start.png"), &file("px-end.png"), "320x80+0+140");
    assert!(near_move > far_move, "near {near_move} should move more than far {far_move}");
    assert_eq!(cli(&["picture", "parallax", &file("checks.png"), &file("x.mp4"), "--motion", "spin"]).code, 1);
}

#[test]
fn fit_crops_to_a_shape_without_stretching() {
    setup();
    ok(&["picture", "fit", &file("in.png"), &file("fit.png"), "--aspect", "9:16", "--focus", "right"]);
    assert_eq!(info(&file("fit.png")), picture_info(169, 300, "PNG"));
    // Keeping the right side keeps the blue corner.
    assert_eq!(pixel(&file("fit.png"), 160, 10), "srgb(0,0,255)");
    ok(&["picture", "fit", &file("in.png"), &file("fit-square.jpg"), "--aspect", "1:1", "--width", "100"]);
    assert_eq!(info(&file("fit-square.jpg")), picture_info(100, 100, "JPEG"));
    assert_eq!(cli(&["picture", "fit", &file("in.png"), &file("x.png")]).code, 1); // no shape
}

#[test]
fn fit_smart_keeps_what_stands_out() {
    setup();
    // A detailed checkered patch on the right of a plain gray picture.
    paint(&file("busy-right.png"), 400, 200, |x, y| if x >= 300 && (x / 4 + y / 4) % 2 == 1 { WHITE } else if x >= 300 { BLACK } else { [128, 128, 128, 255] });
    let result = ok_json(&["picture", "fit", &file("busy-right.png"), &file("smart.png"), "--aspect", "1:1"]);
    assert_eq!(result["focus"], "smart");
    assert_eq!(info(&file("smart.png")), picture_info(200, 200, "PNG"));
    let c = channels(&pixel(&file("smart.png"), 190, 100));
    assert!(c[0] != 128.0, "the crop missed the detail: {c:?}");
}

#[test]
fn text_with_stroke_box_and_wrapping() {
    setup();
    let result = ok_json(&[
        "picture", "text", &file("in.png"), &file("styled.png"), "--text", "one two three four", "--max-width", "120",
        "--box", "#000000", "--x", "200", "--y", "20", "--align", "center", "--stroke", "white",
    ]);
    assert!(result["height"].as_f64().unwrap() > 60.0, "wrapped onto lines: {}", result["height"]);
    assert_eq!(pixel(&file("styled.png"), 200, 22), "srgb(0,0,0)"); // inside the box
}

#[test]
fn compose_draws_a_design_from_layers() {
    setup();
    let design = json!({
        "width": 300, "height": 200, "background": "#FFFFFF",
        "layers": [
            { "image": "in.png", "x": 0, "y": 0, "width": 150, "height": 100 },
            { "color": "primary", "x": 200, "y": 150, "width": 50, "height": 30 },
            { "text": "Hi", "x": 150, "y": 120, "size": 30, "color": "#000000", "align": "center" },
        ],
    });
    fs::write(file("design.json"), design.to_string()).unwrap();
    let result = ok_json(&["picture", "compose", &file("design.json"), &file("design.png")]);
    assert_eq!((result["width"].as_u64(), result["height"].as_u64(), result["layers"].as_u64()), (Some(300), Some(200), Some(3)));
    assert_eq!(pixel(&file("design.png"), 10, 90), "srgb(255,0,0)"); // the picture
    assert_eq!(pixel(&file("design.png"), 250, 10), "srgb(255,255,255)"); // background
    assert_eq!(pixel(&file("design.png"), 225, 165), "srgb(216,54,42)"); // the brand's primary colour
    fs::write(file("bad-design.json"), json!({ "layers": [{ "x": 1 }] }).to_string()).unwrap();
    assert!(cli(&["picture", "compose", &file("bad-design.json"), &file("x.png")]).stderr.contains("needs an image, a text or a color"));
}

#[test]
fn compose_outline_and_glow_follow_a_cutouts_shape_not_its_box() {
    setup();
    // A red circle (radius 30) on a see-through 100x100 picture.
    paint(&file("dot.png"), 100, 100, |x, y| if in_circle(x, y, 50.0, 50.0, 30.0) { RED } else { CLEAR });
    let design = json!({
        "width": 400, "height": 200, "background": "#000000",
        "layers": [
            { "image": "dot.png", "x": 50, "y": 50, "outline": 6, "outlineColor": "#FFFFFF" },
            { "image": "dot.png", "x": 250, "y": 50, "glow": 20, "glowColor": "#0000FF" },
        ],
    });
    fs::write(file("sticker.json"), design.to_string()).unwrap();
    ok(&["picture", "compose", &file("sticker.json"), &file("sticker.png")]);
    assert_eq!(pixel(&file("sticker.png"), 100, 100), "srgb(255,0,0)"); // the circle itself
    assert_eq!(pixel(&file("sticker.png"), 133, 100), "srgb(255,255,255)"); // outline just outside the circle
    assert_eq!(pixel(&file("sticker.png"), 56, 56), "srgb(0,0,0)"); // the box corner stays empty
    let c = channels(&pixel(&file("sticker.png"), 336, 100));
    assert!(c[2] > 20.0 && c[0] < 20.0, "no blue glow beside the circle: {c:?}");
}

#[test]
fn compose_blends_rotates_and_rejects_bad_layers() {
    setup();
    let design = json!({
        "width": 200, "height": 100, "background": "#808080",
        "layers": [
            { "color": "#FF0000", "x": 0, "y": 0, "width": 100, "height": 100, "blend": "multiply" },
            { "color": "#FFFFFF", "x": 100, "y": 0, "width": 100, "height": 100, "opacity": 0.5 },
            { "color": "#0000FF", "x": 40, "y": 40, "width": 20, "height": 20, "rotate": 45 },
        ],
    });
    fs::write(file("blends.json"), design.to_string()).unwrap();
    ok(&["picture", "compose", &file("blends.json"), &file("blends.png")]);
    let multiplied = channels(&pixel(&file("blends.png"), 10, 10));
    assert!((multiplied[0] - 128.0).abs() <= 2.0 && multiplied[1] == 0.0, "{multiplied:?}");
    let half = channels(&pixel(&file("blends.png"), 150, 50));
    assert!((half[0] - 192.0).abs() <= 2.0, "{half:?}");
    assert_eq!(pixel(&file("blends.png"), 50, 50), "srgb(0,0,255)"); // the turned square's middle
    fs::write(file("bad-blend.json"), json!({ "layers": [{ "color": "red", "blend": "glitter" }] }).to_string()).unwrap();
    assert!(cli(&["picture", "compose", &file("bad-blend.json"), &file("x.png")]).stderr.contains("Unknown blend"));
    fs::write(file("no-layers.json"), json!({ "width": 10 }).to_string()).unwrap();
    assert!(cli(&["picture", "compose", &file("no-layers.json"), &file("x.png")]).stderr.contains("needs \"layers\""));
}

#[test]
fn batch_converts_a_folder_of_pictures() {
    setup();
    fs::create_dir_all(file("batch-in")).unwrap();
    paint(&file("batch-in/a.png"), 400, 200, |_, _| RED);
    paint(&file("batch-in/b.png"), 200, 400, |_, _| BLUE);
    let result = ok_json(&["picture", "batch", &file("batch-in"), &file("batch-out"), "--width", "100", "--format", "webp"]);
    assert_eq!(result["count"], 2);
    assert_eq!(info(&file("batch-out/a.webp")), picture_info(100, 50, "WEBP"));
    assert_eq!(info(&file("batch-out/b.webp")), picture_info(100, 200, "WEBP"));
    // With a shape every picture is fitted to it.
    ok(&["picture", "batch", &file("batch-in"), &file("batch-square"), "--aspect", "1:1", "--width", "64"]);
    assert_eq!(info(&file("batch-square/b.png")), picture_info(64, 64, "PNG"));
}

#[test]
fn batch_never_writes_over_the_originals_and_skips_pictures_it_cannot_read() {
    setup();
    let folder = file("batch-mixed");
    fs::create_dir_all(&folder).unwrap();
    paint(&file("batch-mixed/a.png"), 40, 20, |_, _| RED);
    paint(&file("batch-mixed/b.png"), 20, 40, |_, _| BLUE);
    fs::write(file("batch-mixed/broken.png"), b"not a picture").unwrap();
    fs::write(file("batch-mixed/logo.svg"), r##"<svg xmlns="http://www.w3.org/2000/svg" width="30" height="30"><rect width="30" height="30" fill="#00ff00"/></svg>"##).unwrap();
    let before = fs::read(file("batch-mixed/a.png")).unwrap();
    // The same folder for input and output is refused, and nothing is touched.
    let same = cli(&["picture", "batch", &folder, &folder, "--format", "jpg"]);
    assert_eq!(same.code, 1);
    assert!(same.stderr.contains("originals"), "{}", same.stderr);
    assert_eq!(fs::read(file("batch-mixed/a.png")).unwrap(), before);
    // One unreadable picture is skipped; an SVG (which cannot be written) becomes a .jpg.
    let result = ok_json(&["picture", "batch", &folder, &file("batch-mixed-out"), "--aspect", "1:1", "--width", "10", "--quality", "50"]);
    assert_eq!(result["count"], 3);
    assert_eq!(result["skipped"][0]["file"], "broken.png");
    assert_eq!(info(&file("batch-mixed-out/a.png")), picture_info(10, 10, "PNG"));
    assert_eq!(info(&file("batch-mixed-out/logo.jpg")), picture_info(10, 10, "JPEG"));
    // Two pictures that would get the same name both keep theirs.
    paint(&file("batch-mixed/a.bmp"), 20, 20, |_, _| WHITE);
    ok(&["picture", "batch", &folder, &file("batch-mixed-webp"), "--format", "webp"]);
    assert!(fs::metadata(file("batch-mixed-webp/a.webp")).is_ok() && fs::metadata(file("batch-mixed-webp/a-png.webp")).is_ok());
}

#[test]
fn batch_never_writes_through_links_and_gives_every_picture_its_own_name() {
    setup();
    let (folder, out) = (file("batch-links"), file("batch-links-out"));
    fs::create_dir_all(&folder).unwrap();
    fs::create_dir_all(&out).unwrap();
    paint(&file("batch-links/original.png"), 32, 32, |_, _| RED);
    let before = fs::read(file("batch-links/original.png")).unwrap();
    // The output folder already holds a hard link (and a symbolic link) to an original under the output's name.
    fs::hard_link(file("batch-links/original.png"), file("batch-links-out/original.png")).unwrap();
    #[cfg(unix)]
    {
        paint(&file("batch-links/other.png"), 32, 32, |_, _| BLUE);
        std::os::unix::fs::symlink(file("batch-links/other.png"), file("batch-links-out/other.png")).unwrap();
    }
    let before_other = fs::read(file("batch-links/other.png")).ok();
    ok(&["picture", "batch", &folder, &out, "--width", "8"]);
    assert_eq!(fs::read(file("batch-links/original.png")).unwrap(), before, "the original was written through a hard link");
    assert_eq!(fs::read(file("batch-links/other.png")).ok(), before_other, "the original was written through a symbolic link");
    assert_eq!(info(&file("batch-links-out/original.png")), picture_info(8, 8, "PNG"));
    assert!(!fs::read_dir(&out).unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with(".joedit-")), "a temporary file was left");
    // Names that fall back to the same name ("a.png" → "a-png.webp", the name "a-png.webp" already has) stay apart.
    let names = picture::batch_names(&["a-png.webp".into(), "a.jpg".into(), "a.png".into(), "A.PNG".into()], Some("webp"));
    let names: Vec<String> = names.iter().map(|(base, ending)| format!("{base}.{}", ending.as_deref().unwrap_or(""))).collect();
    assert_eq!(names, ["a-png.webp", "a.webp", "a-png-2.webp", "A-png-3.webp"]);
    let mixed = file("batch-same-names");
    fs::create_dir_all(&mixed).unwrap();
    paint(&file("batch-source.png"), 16, 16, |_, _| RED);
    for name in ["a-png.webp", "a.jpg", "a.png"] {
        fs::copy(file("batch-source.png"), format!("{mixed}/{name}")).unwrap(); // pictures are read by their content
    }
    let result = ok_json(&["picture", "batch", &mixed, &file("batch-same-names-out"), "--format", "webp"]);
    assert_eq!(result["count"], 3);
    assert_eq!(fs::read_dir(file("batch-same-names-out")).unwrap().count(), 3, "a picture was written over another");
    // A picture joEdit cannot write keeps both of its possible names free (.jpg, or .png when see-through).
    let svg = picture::batch_names(&["logo.svg".into(), "logo.png".into()], None);
    assert_eq!(svg, [("logo".to_string(), None), ("logo-png".to_string(), Some("png".to_string()))]);
}

#[test]
fn compose_checks_its_size_and_keys_that_do_nothing() {
    setup();
    let refused = |name: &str, design: serde_json::Value, words: &str| {
        fs::write(file(name), design.to_string()).unwrap();
        let run = cli(&["picture", "compose", &file(name), &file("x.png")]);
        assert!(run.code == 1 && run.stderr.contains(words), "{name}: {}", run.stderr);
    };
    refused("neg.json", json!({ "width": -50, "height": 0.4, "layers": [] }), "at least 1 pixel");
    refused("huge.json", json!({ "width": 100000, "height": 100, "layers": [] }), "at most 16384");
    refused("bg-typo.json", json!({ "bakground": "#FF0000", "layers": [] }), "Did you mean \"background\"");
    refused("shape-pic.json", json!({ "layers": [{ "image": "bg.svg", "shape": "ellipse" }] }), "\"shape\" does nothing on a picture layer");
    refused("grad-text.json", json!({ "layers": [{ "text": "Hi", "gradient": ["red", "blue"] }] }), "\"gradient\" does nothing on a text layer");
    refused("size0.json", json!({ "layers": [{ "text": "Hi", "size": 0 }] }), "\"size\" must be 1 or more");
    refused("stroke.json", json!({ "layers": [{ "color": "red", "width": 10, "height": 10, "stroke": "blue", "strokeWidth": -3 }] }), "\"strokeWidth\"");
}

#[test]
fn compose_text_boxes_stay_inside_their_width_and_svgs_stay_sharp() {
    setup();
    // Two boxed texts side by side: each box, padding included, stays inside x..x+width, so they never overlap.
    let words = "Text that wraps inside its box";
    let design = json!({
        "width": 420, "height": 200, "background": "#FFFFFF",
        "layers": [
            { "text": words, "x": 0, "y": 0, "width": 200, "size": 40, "color": "#FFFFFF", "box": "#FF0000" },
            { "text": words, "x": 220, "y": 0, "width": 200, "size": 40, "color": "#FFFFFF", "box": "#0000FF" },
        ],
    });
    fs::write(file("boxes.json"), design.to_string()).unwrap();
    ok(&["picture", "compose", &file("boxes.json"), &file("boxes.png")]);
    assert!(mean(&file("boxes.png"), Some("20x200+200+0")) > 0.99, "a box spills past its width");
    // A small SVG drawn 20 times bigger is drawn again at that size: its edge stays sharp (a scaled-up bitmap
    // would be a soft ramp 20 pixels wide).
    fs::write(file("half.svg"), r##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20"><rect width="10" height="20" fill="#000000"/><rect x="10" width="10" height="20" fill="#FFFFFF"/></svg>"##).unwrap();
    fs::write(file("sharp.json"), json!({ "width": 400, "height": 400, "layers": [{ "image": "half.svg", "x": 0, "y": 0, "width": 400, "height": 400 }] }).to_string()).unwrap();
    ok(&["picture", "compose", &file("sharp.json"), &file("sharp.png")]);
    assert_eq!(pixel(&file("sharp.png"), 197, 200), "srgb(0,0,0)");
    assert_eq!(pixel(&file("sharp.png"), 202, 200), "srgb(255,255,255)");
}

#[test]
fn webp_keeps_see_through_parts_and_quality() {
    setup();
    paint(&file("dot-webp.png"), 64, 64, |x, y| if in_circle(x, y, 32.0, 32.0, 20.0) { RED } else { CLEAR });
    ok(&["picture", "convert", &file("dot-webp.png"), &file("dot.webp"), "--quality", "90"]);
    assert_eq!(info(&file("dot.webp")), picture_info(64, 64, "WEBP"));
    // Read with the image library (ffmpeg's own WebP reader does not read see-through WebP).
    let made = image::open(file("dot.webp")).unwrap().to_rgba8();
    assert_eq!(made.get_pixel(2, 2).0[3], 0);
    let middle = made.get_pixel(32, 32).0;
    assert!(middle[0] > 240 && middle[1] < 20 && middle[3] == 255, "{middle:?}");
}

#[test]
fn info_reports_the_upright_size_of_a_photo_stored_sideways() {
    setup();
    // A 40x20 JPEG with EXIF orientation 6 (turn 90° clockwise to show it): every command sees it as 20x40.
    paint(&file("wide.png"), 40, 20, |x, _| if x < 20 { RED } else { BLUE });
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut jpeg).encode_image(&image::open(file("wide.png")).unwrap().to_rgb8()).unwrap();
    // APP1 Exif segment with one IFD entry: Orientation (0x0112) = 6, inserted after the SOI marker.
    let tiff: Vec<u8> = [b"MM\x00\x2a\x00\x00\x00\x08\x00\x01".as_slice(), b"\x01\x12\x00\x03\x00\x00\x00\x01\x00\x06\x00\x00", b"\x00\x00\x00\x00"].concat();
    let mut app1 = vec![0xFF, 0xE1];
    app1.extend(((tiff.len() + 8) as u16).to_be_bytes());
    app1.extend(b"Exif\x00\x00");
    app1.extend(&tiff);
    let rotated: Vec<u8> = [&jpeg[..2], &app1[..], &jpeg[2..]].concat();
    fs::write(file("sideways.jpg"), rotated).unwrap();
    assert_eq!(info(&file("sideways.jpg")), picture_info(20, 40, "JPEG"));
    ok(&["picture", "convert", &file("sideways.jpg"), &file("upright.png")]);
    assert_eq!(info(&file("upright.png")), picture_info(20, 40, "PNG"));
}

#[test]
fn sizes_are_checked_before_any_work() {
    setup();
    let refused = |args: &[&str], words: &str| {
        let run = cli(args);
        assert_eq!(run.code, 1, "{args:?} should fail");
        assert!(run.stderr.contains(words), "{args:?}: {}", run.stderr);
    };
    refused(&["picture", "resize", &file("in.png"), &file("x.png"), "--width", "-100"], "1 or more");
    refused(&["picture", "resize", &file("in.png"), &file("x.png"), "--width", "0.4"], "1 or more");
    refused(&["picture", "resize", &file("in.png"), &file("x.png"), "--width", "100000", "--height", "100000"], "at most 16384");
    refused(&["picture", "crop", &file("in.png"), &file("x.png"), "--x", "700", "--y", "0", "--width", "10", "--height", "10"], "outside");
    refused(&["picture", "text", &file("in.png"), &file("x.png"), "--text", "hi", "--size", "-10"], "--size");
    refused(&["picture", "animate", &file("in.png"), &file("x.mp4"), "--fps", "0"], "--fps");
    refused(&["picture", "animate", &file("in.png"), &file("x.mp4"), "--duration", "-1"], "--duration");
    // A crop that starts outside keeps the part that overlaps the picture.
    ok(&["picture", "crop", &file("in.png"), &file("overlap.png"), "--x", "-50", "--y", "0", "--width", "100", "--height", "100"]);
    assert_eq!(info(&file("overlap.png")), picture_info(50, 100, "PNG"));
    // An odd video size goes up to an even one, and the result says so.
    let result = ok_json(&["picture", "animate", &file("in.png"), &file("odd.mp4"), "--duration", "0.5", "--width", "161", "--height", "91"]);
    assert!(result["note"].as_str().unwrap().contains("162x92"), "{result}");
    let details = video::info(&file("odd.mp4")).unwrap();
    assert_eq!((details.width, details.height), (162, 92));
}

#[test]
fn compose_shadow_and_glow_do_not_draw_a_see_through_picture_twice() {
    setup();
    // A half see-through red square on white. A white shadow or glow is invisible on white, so the square's middle
    // must look exactly as it does without one (drawing the picture again would make it solid red).
    paint(&file("half.png"), 60, 60, |_, _| [255, 0, 0, 128]);
    let design = json!({
        "width": 400, "height": 100, "background": "#FFFFFF",
        "layers": [
            { "image": "half.png", "x": 20, "y": 20 },
            { "image": "half.png", "x": 120, "y": 20, "shadow": 30, "shadowColor": "#FFFFFF" },
            { "image": "half.png", "x": 220, "y": 20, "glow": 20, "glowColor": "#FFFFFF" },
            { "image": "half.png", "x": 320, "y": 20, "shadow": 30 },
        ],
    });
    fs::write(file("half.json"), design.to_string()).unwrap();
    ok(&["picture", "compose", &file("half.json"), &file("half-out.png")]);
    let plain = rgba(&file("half-out.png"), Some("1x1+50+50"));
    for x in [150, 250] {
        let other = rgba(&file("half-out.png"), Some(&format!("1x1+{x}+50")));
        for c in 0..3 {
            assert!((i32::from(plain[c]) - i32::from(other[c])).abs() <= 2, "x {x}: {other:?} vs plain {plain:?}");
        }
    }
    // A dark shadow still shows, below the square.
    let c = channels(&pixel(&file("half-out.png"), 350, 88));
    assert!(c[0] < 250.0, "no shadow: {c:?}");
}

#[test]
fn compose_text_in_a_box_svg_backgrounds_and_misspelt_keys() {
    setup();
    fs::write(file("bg.svg"), r##"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="100"><rect width="200" height="100" fill="#0000ff"/></svg>"##).unwrap();
    // Centred text with a width sits in the middle of its box (x is the box's left edge).
    let design = json!({
        "background": "bg.svg",
        "layers": [{ "text": "II", "x": 100, "y": 30, "width": 100, "size": 40, "color": "#FFFFFF", "align": "center" }],
    });
    fs::write(file("boxed.json"), design.to_string()).unwrap();
    let result = ok_json(&["picture", "compose", &file("boxed.json"), &file("boxed.png")]);
    assert_eq!((result["width"].as_u64(), result["height"].as_u64()), (Some(200), Some(100)));
    assert_eq!(pixel(&file("boxed.png"), 10, 10), "srgb(0,0,255)"); // the SVG background
    let left_half = mean(&file("boxed.png"), Some("100x60+0+20"));
    let right_half = mean(&file("boxed.png"), Some("100x60+100+20"));
    assert!(right_half > left_half + 0.02, "the text is not in its box: {left_half} {right_half}");
    fs::write(file("typo.json"), json!({ "layers": [{ "color": "red", "width": 10, "height": 10, "sise": 3 }] }).to_string()).unwrap();
    let typo = cli(&["picture", "compose", &file("typo.json"), &file("x.png")]);
    assert!(typo.stderr.contains("unknown key \"sise\"") && typo.stderr.contains("size"), "{}", typo.stderr);
}

#[test]
fn compose_gradients_ellipses_outlines_and_text_that_shrinks_to_its_box() {
    setup();
    let design = json!({
        "width": 300, "height": 200, "background": "#FFFFFF",
        "layers": [
            { "gradient": ["#000000", "#FFFFFF"], "angle": 0, "x": 0, "y": 0, "width": 300, "height": 50 },
            { "shape": "ellipse", "color": "#FF0000", "x": 0, "y": 60, "width": 100, "height": 100, "stroke": "#0000FF", "strokeWidth": 8 },
            { "text": "Supercalifragilisticexpialidocious", "x": 150, "y": 60, "width": 140, "height": 60, "size": 80, "color": "#000000" },
        ],
    });
    fs::write(file("shapes.json"), design.to_string()).unwrap();
    ok(&["picture", "compose", &file("shapes.json"), &file("shapes.png")]);
    // The gradient goes from black on the left to white on the right.
    let (left, right) = (channels(&pixel(&file("shapes.png"), 5, 25)), channels(&pixel(&file("shapes.png"), 295, 25)));
    assert!(left[0] < 20.0 && right[0] > 235.0, "{left:?} {right:?}");
    assert_eq!(pixel(&file("shapes.png"), 50, 110), "srgb(255,0,0)"); // inside the ellipse
    assert_eq!(pixel(&file("shapes.png"), 3, 63), "srgb(255,255,255)"); // the corner of its box stays empty
    assert_eq!(pixel(&file("shapes.png"), 50, 62), "srgb(0,0,255)"); // its outline
    // The long word was made smaller to fit its box: nothing is drawn right of it.
    assert!(mean(&file("shapes.png"), Some("8x60+292+60")) > 0.99, "the text runs out of its box");
    assert!(mean(&file("shapes.png"), Some("140x60+150+60")) < 0.97, "no text in the box");
    fs::write(file("bad-gradient.json"), json!({ "layers": [{ "gradient": ["red"], "width": 10, "height": 10 }] }).to_string()).unwrap();
    assert!(cli(&["picture", "compose", &file("bad-gradient.json"), &file("x.png")]).stderr.contains("2 or more colors"));
}

#[test]
fn grade_and_effects_keep_see_through_parts() {
    setup();
    paint(&file("dot-grade.png"), 100, 100, |x, y| if in_circle(x, y, 50.0, 50.0, 30.0) { RED } else { CLEAR });
    ok(&["picture", "grade", &file("dot-grade.png"), &file("dot-noir.png"), "--look", "noir"]);
    assert_eq!(rgba(&file("dot-noir.png"), Some("1x1+3+3"))[3], 0);
    let middle = channels(&pixel(&file("dot-noir.png"), 50, 50));
    assert!((middle[0] - middle[1]).abs() < 3.0, "not graded: {middle:?}");
    ok(&["picture", "effects", &file("dot-grade.png"), &file("dot-fx.png"), "--vignette", "0.5", "--letterbox", "2.39"]);
    assert_eq!(rgba(&file("dot-fx.png"), Some("1x1+3+50"))[3], 0); // see-through beside the dot
    assert_eq!(pixel(&file("dot-fx.png"), 50, 2), "srgb(0,0,0)"); // the bars are solid black
    // Strength 0 is the picture unchanged.
    ok(&["picture", "grade", &file("in.png"), &file("noir0.png"), "--look", "noir", "--strength", "0"]);
    assert_eq!(rgba(&file("noir0.png"), None), rgba(&file("in.png"), None));
}

#[test]
fn cutout_finds_no_subject_in_a_plain_picture() {
    if !has_model("cutout") {
        return skip("cutout model not installed");
    }
    setup();
    paint(&file("plain-gray.png"), 320, 240, |_, _| [128, 128, 128, 255]);
    let result = ok_json(&["picture", "cutout", &file("plain-gray.png"), &file("plain-cut.png")]);
    assert_eq!(result["subject"], false, "{result}");
    assert!(result["coverage"].as_f64().unwrap() < 0.05, "{result}");
    let ball = ok_json(&["picture", "cutout", &subject(), &file("ball-cut.png")]);
    assert_eq!(ball["subject"], true, "{ball}");
    // A half see-through subject stays half see-through (never more solid than it was).
    paint(&file("half-ball.png"), 320, 240, |x, y| if in_circle(x, y, 160.0, 120.0, 70.0) { [255, 0, 0, 128] } else { [255, 255, 255, 255] });
    ok(&["picture", "cutout", &file("half-ball.png"), &file("half-ball-cut.png")]);
    assert!(rgba(&file("half-ball-cut.png"), Some("1x1+160+120"))[3] <= 129);
}

#[test]
fn generate_gives_exactly_the_size_asked_for() {
    if !has_pack("image") {
        return skip("image pack not installed");
    }
    setup();
    let result = ok_json(&["picture", "generate", &file("made-odd.png"), "--prompt", "a blue cup", "--width", "300", "--height", "270", "--steps", "2", "--seed", "3"]);
    assert_eq!(info(&file("made-odd.png")), picture_info(300, 270, "PNG"));
    assert_eq!((result["width"].as_f64(), result["height"].as_f64()), (Some(300.0), Some(270.0)));
    assert!(result["rendered"].is_string(), "{result}");
    assert_eq!(cli(&["picture", "generate", &file("x.png"), "--prompt", "a cup", "--width", "10"]).code, 1);
}

// The error of a command that must be refused.
fn refused(args: &[&str]) -> String {
    let run = cli(args);
    assert_eq!(run.code, 1, "{args:?}: {}", run.stdout);
    run.stdout + &run.stderr
}

#[test]
fn generate_and_edit_refuse_what_they_cannot_draw_before_starting_a_model() {
    setup();
    let (input, out) = (file("in.png"), file("never.png"));
    let said = refused(&["picture", "generate", &out, "--prompt", "a cup", "--model", "dall-e"]);
    assert!(said.contains("auto, z-image, klein"), "{said}");
    let said = refused(&["picture", "generate", &out, "--prompt", "a cup", "--model", "z-image", "--ref", &input]);
    assert!(said.contains("need klein"), "{said}");
    let said = refused(&["picture", "generate", &out, "--prompt", "a cup", "--ref", &file("no-such.png")]);
    assert!(said.contains("no-such.png"), "{said}");
    let said = refused(&["picture", "edit", &input, &out]);
    assert!(said.contains("Say what to change"), "{said}");
    let four = picture::Generate { prompt: "a cup".into(), refs: vec![input.clone(); 4], ..Default::default() };
    assert!(picture::generate(&out, &four).unwrap_err().to_string().contains("at most 3"));
    let said = refused(&["picture", "upscale", &input, &out, "--engine", "magic"]);
    assert!(said.contains("auto, seedvr2, esrgan"), "{said}");
}

#[test]
fn can_generate_says_how_to_install_the_picture_models() {
    let can = picture::can_generate();
    assert!(can["installed"].is_boolean() && can["engine"].is_string(), "{can}");
    assert!(can["install"].as_str().unwrap().ends_with("install image"), "{can}");
    assert!(can["secondsPerItem"].is_null() || can["secondsPerItem"].is_number(), "{can}");
}

#[test]
fn a_masked_edit_keeps_every_pixel_outside_the_mask() {
    let home = fake_home("picture-edit");
    if fake_image_pack(&home).is_none() {
        return skip("no uv");
    }
    // The stand-in pack answers a red picture whatever it is asked.
    paint(&file("blue.png"), 400, 200, |x, _| [0, 0, (x / 2) as u8, 255]);
    paint(&file("right.png"), 400, 200, |x, _| if x >= 200 { WHITE } else { [0, 0, 0, 255] });
    let run = |args: &[&str]| {
        let run = cli_in(&home, &home, args, &[]);
        assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
        fs::read_to_string(home.join("asked-with.txt")).unwrap()
    };
    let asked = run(&["picture", "edit", &file("blue.png"), &file("half.png"), "--prompt", "make it red", "--mask", &file("right.png"), "--ref", &file("right.png")]);
    assert_eq!(asked, "ref:1 edit:1 depth:0");
    assert_eq!(info(&file("half.png")), picture_info(400, 200, "PNG"));
    assert_eq!(rgba(&file("half.png"), Some("180x200+0+0")), rgba(&file("blue.png"), Some("180x200+0+0")));
    assert_eq!(pixel(&file("half.png"), 300, 100), "srgb(255,0,0)");
    // Without a mask the whole picture is the model's, at the input's size.
    run(&["picture", "edit", &file("blue.png"), &file("whole.png"), "--prompt", "make it red"]);
    assert_eq!((pixel(&file("whole.png"), 5, 5).as_str(), info(&file("whole.png")).width), ("srgb(255,0,0)", 400));
    let asked = run(&["picture", "generate", &file("three.png"), "--prompt", "x", "--ref", &file("blue.png"), "--ref2", &file("right.png"), "--depth", &file("right.png"), "--width", "64", "--height", "64"]);
    assert_eq!(asked, "ref:2 edit:0 depth:1");
    cli_in(&home, &home, &["jobs", "stop"], &[]);
}

// Real drawing with the installed klein model.
fn has_klein() -> bool {
    has_pack("image") && picture::can_generate()["installed"] == true
}

#[test]
fn a_depth_map_and_a_reference_shape_the_picture() {
    if !has_klein() {
        return skip("image pack not installed");
    }
    setup();
    // A near ball on the left of a far wall, and its color. (A reference that shows one plain thing in the middle of nothing
    // can win from the depth map: the model then keeps that thing where it was.)
    paint(&file("ball-red.png"), 320, 240, |_, _| [220, 30, 30, 255]);
    paint(&file("ball-depth.png"), 512, 320, |x, y| if in_circle(x, y, 130.0, 160.0, 90.0) { [230, 230, 230, 255] } else { [20, 20, 20, 255] });
    let result = ok_json(&[
        "picture", "generate", &file("ball.png"), "--prompt", "A glossy ball in the color of image 1 floats in front of a plain white wall. Studio photograph.",
        "--ref", &file("ball-red.png"), "--depth", &file("ball-depth.png"), "--width", "512", "--height", "320", "--seed", "1",
    ]);
    assert_eq!((result["model"].as_str(), result["steps"].as_f64()), (Some("klein"), Some(4.0)), "{result}");
    let redness = |region: &str| {
        let pixels = rgba(&file("ball.png"), Some(region));
        pixels.chunks(4).map(|p| f64::from(p[0]) - f64::from(p[1])).sum::<f64>() / (pixels.len() / 4) as f64
    };
    assert!(redness("60x60+100+130") > 80.0, "no red ball where the depth map has it: {}", redness("60x60+100+130"));
    assert!(redness("60x60+400+130") < 30.0, "red where the wall is: {}", redness("60x60+400+130"));
}

#[test]
fn edit_changes_what_it_is_told_to_at_the_same_size() {
    if !has_klein() {
        return skip("image pack not installed");
    }
    setup();
    let result = ok_json(&["picture", "edit", &subject(), &file("blue-ball.png"), "--prompt", "Make the red ball blue. Keep its place, its size and the white background the same.", "--seed", "1"]);
    assert_eq!((result["width"].as_f64(), result["height"].as_f64()), (Some(320.0), Some(240.0)));
    let middle = rgba(&file("blue-ball.png"), Some("1x1+160+120"));
    let corner = rgba(&file("blue-ball.png"), Some("1x1+10+10"));
    assert!(middle[2] > middle[0], "{middle:?}");
    assert!(corner[..3].iter().all(|c| *c > 200), "{corner:?}");
}

#[test]
fn errors_missing_file_missing_flag_unknown_command() {
    setup();
    assert_eq!(cli(&["picture", "resize", &file("nope.png"), &file("x.png"), "--width", "10"]).code, 1);
    assert_eq!(cli(&["picture", "crop", &file("in.png"), &file("x.png"), "--x", "1"]).code, 1);
    assert_eq!(cli(&["picture", "dance"]).code, 1);
    assert_eq!(cli(&["picture", "help"]).code, 0);
}
