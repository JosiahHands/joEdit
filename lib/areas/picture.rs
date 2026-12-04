//! Picture editing: resize, crop, rotate, flip, colors, blur, text, fit, compose (layers of pictures, text and
//! shapes), batch, animate (Ken Burns), AI generate (image pack), upscale (upscaler asset), cutout and depth
//! (ONNX models) and parallax (a GPU shader via fx). Pictures are `image::RgbaImage`s (see shared.rs);
//! drawing is Skia.
//!
//! SKELETON: every `todo!()` is to be filled in from areas/picture.ts. Signatures are what the other areas use.
//! Done already (joedit's tests use them): info, resize, grayscale.

use crate::areas::video;
use crate::core::shared::*;
use image::imageops::FilterType;

/// Width, height and format of a picture.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PictureInfo {
    pub width: u32,
    pub height: u32,
    pub format: String, // PNG, JPEG, WEBP, GIF, TIFF, BMP, AVIF, HEIC ...
}

// Format names for the codecs pictures are stored in.
const FORMATS: &[(&str, &str)] = &[("png", "PNG"), ("mjpeg", "JPEG"), ("webp", "WEBP"), ("gif", "GIF"), ("tiff", "TIFF"), ("bmp", "BMP"), ("av1", "AVIF"), ("hevc", "HEIC")];

/// Width, height and format of a picture.
pub fn info(input: &str) -> Result<PictureInfo> {
    let probed = probe(input)?;
    let Some(picture) = probed.video() else { bail!("\"{input}\" is not a picture.") };
    let format = FORMATS.iter().find(|(codec, _)| *codec == picture.codec_name).map(|(_, name)| name.to_string()).unwrap_or_else(|| picture.codec_name.to_uppercase());
    Ok(PictureInfo { width: picture.width, height: picture.height, format })
}

/// Resize. Give width, height, or both (0 = not given). With one, the aspect ratio is kept.
pub fn resize(input: &str, output: &str, width: f64, height: f64) -> Result<()> {
    if width == 0.0 && height == 0.0 {
        bail!("Give --width, --height, or both.");
    }
    let picture = open_picture(input)?;
    let (w, h) = (picture.width() as f64, picture.height() as f64);
    // Both sizes: stretch to exactly that. One size: the other follows the picture's shape.
    let (new_w, new_h) = match (width, height) {
        (w2, h2) if w2 != 0.0 && h2 != 0.0 => (w2, h2),
        (w2, _) if w2 != 0.0 => (w2, js_round(h * w2 / w)),
        (_, h2) => (js_round(w * h2 / h), h2),
    };
    let resized = image::imageops::resize(&picture, (new_w as u32).max(1), (new_h as u32).max(1), FilterType::Lanczos3);
    save_picture(&resized, output, 0)
}

/// Cut out a rectangle starting at (x, y). Parts outside the picture are left out.
pub fn crop(input: &str, output: &str, x: f64, y: f64, width: f64, height: f64) -> Result<()> {
    let _ = (input, output, x, y, width, height);
    todo!("picture::crop")
}

/// Turn the picture (any angle; corners become see-through).
pub fn rotate(input: &str, output: &str, degrees: f64) -> Result<()> {
    let _ = (input, output, degrees);
    todo!("picture::rotate")
}

/// Mirror the picture: "horizontal" or "vertical".
pub fn flip(input: &str, output: &str, direction: &str) -> Result<()> {
    let _ = (input, output, direction);
    todo!("picture::flip")
}

/// Make the picture black and white (see-through parts stay see-through).
pub fn grayscale(input: &str, output: &str) -> Result<()> {
    let mut picture = open_picture(input)?;
    for pixel in picture.pixels_mut() {
        let [r, g, b, a] = pixel.0;
        // Rec. 709 luma, like libvips.
        let grey = js_round(0.2126 * f64::from(r) + 0.7152 * f64::from(g) + 0.0722 * f64::from(b)).clamp(0.0, 255.0) as u8;
        pixel.0 = [grey, grey, grey, a];
    }
    save_picture(&picture, output, 0)
}

/// Change brightness. amount: -100 (darker) to 100 (brighter).
pub fn brightness(input: &str, output: &str, amount: f64) -> Result<()> {
    let _ = (input, output, amount);
    todo!("picture::brightness")
}

/// Change contrast. amount: -100 (flat) to 100 (punchy).
pub fn contrast(input: &str, output: &str, amount: f64) -> Result<()> {
    let _ = (input, output, amount);
    todo!("picture::contrast")
}

/// Gaussian blur of `radius` pixels.
pub fn blur(input: &str, output: &str, radius: f64) -> Result<()> {
    let _ = (input, output, radius);
    todo!("picture::blur")
}

/// Write text on a picture. (x, y) is the top of the text. Returns the text block's size (rounded).
pub fn text(input: &str, output: &str, words: &str, x: f64, y: f64, style: &TextStyle) -> Result<Size> {
    let _ = (input, output, words, x, y, style);
    todo!("picture::text")
}

/// Parse "9:16" or "1.78" into a number (width / height).
pub fn parse_aspect(aspect: &str) -> Result<f64> {
    video::parse_aspect(aspect)
}

/// Where `fit` keeps the picture when it crops.
pub const FOCUS: &[&str] = &["smart", "center", "top", "bottom", "left", "right"];

/// Options for `fit`: a shape (aspect) and/or a size, and where to keep (focus).
#[derive(Debug, Clone, Default)]
pub struct FitOptions {
    pub aspect: Option<String>,
    pub width: Option<f64>,
    pub height: Option<f64>,
    pub focus: Option<String>,
}

/// Crop and resize to a shape or size, keeping the interesting part. Answers { width, height, focus }.
pub fn fit(input: &str, output: &str, options: &FitOptions) -> Result<Answer> {
    let _ = (input, output, options);
    todo!("picture::fit")
}

/// One layer of a design: a picture, text (with a TextStyle) or a shape.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Layer {
    #[serde(flatten)]
    pub style: TextStyle,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub x: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub y: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fit: Option<String>, // how an image fills its box: cover (default), contain, fill
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opacity: Option<f64>, // 0..1
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blend: Option<String>, // normal, multiply, screen, overlay, darken, lighten, soft-light, hard-light, difference, color-dodge ...
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rotate: Option<f64>, // degrees clockwise, around the layer's centre
    #[serde(skip_serializing_if = "Option::is_none")]
    pub radius: Option<f64>, // rounded corners for images and rectangles
    // Images: shadow, glow and outline follow the picture's own shape (a cutout PNG gets a cutout-shaped edge).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outline: Option<f64>, // outline thickness in pixels around the picture's shape
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outline_color: Option<String>, // default white
    #[serde(skip_serializing_if = "Option::is_none")]
    pub glow: Option<f64>, // soft glow size in pixels
    #[serde(skip_serializing_if = "Option::is_none")]
    pub glow_color: Option<String>, // default white
}
// Note: TypeScript's Layer also had `color` (a rectangle's fill); it is TextStyle's `color` here (the same JSON field).

/// A design.json: a canvas size, a background and layers.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Design {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
    pub layers: Vec<Layer>,
}

/// Load a picture file as a Skia image for drawing on a canvas.
pub fn load_picture(path: &str) -> Result<skia_safe::Image> {
    let _ = path;
    todo!("picture::load_picture")
}

/// Draw one layer. `folder` is where relative image paths start from; brand names (primary, heading ...) work as values.
pub fn draw_layer(canvas: &skia_safe::Canvas, layer: &Layer, folder: &str, brand: Option<&Brand>) -> Result<()> {
    let _ = (canvas, layer, folder, brand);
    todo!("picture::draw_layer")
}

/// Make a picture from a design.json. Answers { width, height, layers }.
pub fn compose(design_file: &str, output: &str, brand_file: Option<&str>) -> Result<Answer> {
    let _ = (design_file, output, brand_file);
    todo!("picture::compose")
}

/// Options for `batch`.
#[derive(Debug, Clone, Default)]
pub struct BatchOptions {
    pub width: Option<f64>,
    pub height: Option<f64>,
    pub aspect: Option<String>,
    pub format: Option<String>,
    pub quality: Option<f64>,
}

/// Resize/fit/convert every picture in a folder. Answers { count, folder }.
pub fn batch(folder: &str, out_folder: &str, options: &BatchOptions) -> Result<Answer> {
    let _ = (folder, out_folder, options);
    todo!("picture::batch")
}

/// Camera moves over a still picture.
pub const MOTIONS: &[&str] = &["zoom-in", "zoom-out", "pan-left", "pan-right", "pan-up", "pan-down", "none"];

/// Options for `animate` and `animate_args`. Defaults: 5 s, zoom-in, 1920x1080, 30 fps, amount 0.15.
#[derive(Debug, Clone, Default)]
pub struct AnimateOptions {
    pub duration: Option<f64>,
    pub motion: Option<String>,
    pub width: Option<f64>,
    pub height: Option<f64>,
    pub fps: Option<f64>,
    pub amount: Option<f64>,
}

/// How many frames were made.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Frames {
    pub frames: u32,
}

/// A still picture as a video with a slow camera move (Ken Burns).
pub fn animate(input: &str, output: &str, options: &AnimateOptions) -> Result<Frames> {
    let _ = (input, output, options);
    todo!("picture::animate")
}

/// The ffmpeg arguments `animate` runs (movie runs them itself, in the background).
#[derive(Debug, Clone, PartialEq)]
pub struct AnimateArgs {
    pub args: Vec<String>,
    pub frames: u32,
}

pub fn animate_args(input: &str, output: &str, options: &AnimateOptions) -> Result<AnimateArgs> {
    let _ = (input, output, options);
    todo!("picture::animate_args")
}

/// Options for `generate`. Defaults: 1024x1024, 9 steps.
#[derive(Debug, Clone, Default)]
pub struct GenerateOptions {
    pub width: Option<f64>,
    pub height: Option<f64>,
    pub steps: Option<f64>,
    pub seed: Option<f64>,
}

/// Make a picture from a description (image pack). Answers the pack's result (bench reads seconds, loadSeconds, ramGb, vramGb).
pub fn generate(output: &str, prompt: &str, options: &GenerateOptions) -> Result<Answer> {
    let _ = (output, prompt, options);
    todo!("picture::generate")
}

/// Make a picture bigger with AI-restored detail (upscaler asset). scale 2-4; style photo | art. Answers { width, height, model }.
pub fn upscale(input: &str, output: &str, scale: f64, style: &str) -> Result<Answer> {
    let _ = (input, output, scale, style);
    todo!("picture::upscale")
}

/// The subject's mask (cutout model): one byte per pixel, 255 = subject.
#[derive(Debug, Clone, PartialEq)]
pub struct Mask {
    pub mask: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

pub fn subject_mask(input: &str) -> Result<Mask> {
    let _ = input;
    todo!("picture::subject_mask")
}

/// Remove the background (or save only the mask). Answers { model, width, height }.
pub fn cutout(input: &str, output: &str, mask: bool) -> Result<Answer> {
    let _ = (input, output, mask);
    todo!("picture::cutout")
}

/// Depth map: near = white, far = black. Answers { width, height }.
pub fn depth(input: &str, output: &str) -> Result<Answer> {
    let _ = (input, output);
    todo!("picture::depth")
}

/// Camera moves for parallax.
pub const PARALLAX_MOTIONS: &[&str] = &["dolly", "orbit", "pan-left", "pan-right", "rise", "fall"];

/// Options for `parallax`. Defaults: 5 s, dolly, amount 1, 1920x1080, 30 fps. depth_map: a depth picture to use.
#[derive(Debug, Clone, Default)]
pub struct ParallaxOptions {
    pub duration: Option<f64>,
    pub motion: Option<String>,
    pub amount: Option<f64>,
    pub width: Option<f64>,
    pub height: Option<f64>,
    pub fps: Option<f64>,
    pub depth_map: Option<String>,
}

/// A 3D camera move from a depth map, rendered on the GPU (fx::shader_frame). Answers { frames, motion }.
pub fn parallax(input: &str, output: &str, options: &ParallaxOptions) -> Result<Answer> {
    let _ = (input, output, options);
    todo!("picture::parallax")
}

/// Change format by the output's extension. quality 1..100 (0 = the format's default).
pub fn convert(input: &str, output: &str, quality: u32) -> Result<()> {
    let _ = (input, output, quality);
    todo!("picture::convert")
}

// ---------- Commands ----------

pub fn commands() -> Commands {
    Commands::from([
        ("info", Command::new("info <input>", |a| answer(info(&require_file(a.arg(0))?)?))),
        (
            "resize",
            Command::new("resize <input> <output> [--width N] [--height N]", |a| {
                let (input, output) = in_out(a)?;
                resize(&input, &output, optional_number_flag(a, "width", 0.0)?, optional_number_flag(a, "height", 0.0)?)?;
                answer(())
            }),
        ),
        (
            "crop",
            Command::new("crop <input> <output> --x N --y N --width N --height N", |a| {
                let (input, output) = in_out(a)?;
                crop(&input, &output, number_flag(a, "x")?, number_flag(a, "y")?, number_flag(a, "width")?, number_flag(a, "height")?)?;
                answer(())
            }),
        ),
        (
            "rotate",
            Command::new("rotate <input> <output> --degrees N", |a| {
                let (input, output) = in_out(a)?;
                rotate(&input, &output, number_flag(a, "degrees")?)?;
                answer(())
            }),
        ),
        (
            "flip",
            Command::new("flip <input> <output> --direction horizontal|vertical", |a| {
                let (input, output) = in_out(a)?;
                flip(&input, &output, &string_flag(a, "direction")?)?;
                answer(())
            }),
        ),
        (
            "grayscale",
            Command::new("grayscale <input> <output>", |a| {
                let (input, output) = in_out(a)?;
                grayscale(&input, &output)?;
                answer(())
            }),
        ),
        (
            "brightness",
            Command::new("brightness <input> <output> --amount -100..100", |a| {
                let (input, output) = in_out(a)?;
                brightness(&input, &output, number_flag(a, "amount")?)?;
                answer(())
            }),
        ),
        (
            "contrast",
            Command::new("contrast <input> <output> --amount -100..100", |a| {
                let (input, output) = in_out(a)?;
                contrast(&input, &output, number_flag(a, "amount")?)?;
                answer(())
            }),
        ),
        (
            "blur",
            Command::new("blur <input> <output> --radius N", |a| {
                let (input, output) = in_out(a)?;
                blur(&input, &output, number_flag(a, "radius")?)?;
                answer(())
            }),
        ),
        (
            "text",
            Command::new(format!("text <input> <output> --text \"words\" [--x N] [--y N] {TEXT_FLAGS}"), |a| {
                let (input, output) = in_out(a)?;
                answer(text(&input, &output, &string_flag(a, "text")?, optional_number_flag(a, "x", 10.0)?, optional_number_flag(a, "y", 10.0)?, &text_style(a, 32.0)?)?)
            }),
        ),
        (
            "fit",
            Command::new(format!("fit <input> <output> [--aspect 9:16] [--width N] [--height N] [--focus {}]", FOCUS.join("|")), |a| {
                let (input, output) = in_out(a)?;
                // An empty or "0" size counts as not given.
                let size = |name: &str| -> Result<Option<f64>> { if a.flag(name).is_some_and(|v| !v.is_empty()) { number_flag(a, name).map(Some) } else { Ok(None) } };
                let options = FitOptions { aspect: a.flag_string("aspect"), width: size("width")?, height: size("height")?, focus: a.flag_string("focus") };
                fit(&input, &output, &options)
            }),
        ),
        (
            "compose",
            Command::new("compose <design.json> <output> [--brand brand.json]  (layers of pictures, text and shapes)", |a| {
                let (input, output) = in_out(a)?;
                compose(&input, &output, a.flag("brand"))
            }),
        ),
        (
            "batch",
            Command::new("batch <folder> <out-folder> [--width N] [--height N] [--aspect 1:1] [--format webp|jpg|png|avif] [--quality 1..100]", |a| {
                let (folder, out_folder) = (a.arg(0), a.arg(1));
                if folder.is_empty() || out_folder.is_empty() {
                    bail!("Give a folder of pictures and an output folder.");
                }
                let options = BatchOptions { width: a.number("width")?, height: a.number("height")?, aspect: a.flag_string("aspect"), format: a.flag_string("format"), quality: a.number("quality")? };
                batch(folder, out_folder, &options)
            }),
        ),
        (
            "animate",
            Command::new(
                format!("animate <picture> <output.mp4> [--duration 5] [--motion {}] [--amount 0.15] [--width 1920] [--height 1080] [--fps 30]", MOTIONS.join("|")),
                |a| {
                    let (input, output) = in_out(a)?;
                    let options = AnimateOptions {
                        duration: Some(optional_number_flag(a, "duration", 5.0)?),
                        motion: Some(a.flag("motion").unwrap_or("zoom-in").to_string()),
                        amount: Some(optional_number_flag(a, "amount", 0.15)?),
                        width: Some(optional_number_flag(a, "width", 1920.0)?),
                        height: Some(optional_number_flag(a, "height", 1080.0)?),
                        fps: Some(optional_number_flag(a, "fps", 30.0)?),
                    };
                    answer(animate(&input, &output, &options)?)
                },
            ),
        ),
        (
            "generate",
            Command::new(
                r#"generate <output.png> --prompt "what to show, style, light" [--width 1024] [--height 1024] [--seed N] [--steps 9]  (needs: install image)"#,
                |a| {
                    if a.arg(0).is_empty() {
                        bail!("Missing output path.");
                    }
                    let options = GenerateOptions {
                        width: Some(optional_number_flag(a, "width", 1024.0)?),
                        height: Some(optional_number_flag(a, "height", 1024.0)?),
                        steps: Some(optional_number_flag(a, "steps", 9.0)?),
                        seed: a.number("seed")?,
                    };
                    generate(a.arg(0), a.flag("prompt").unwrap_or(""), &options)
                },
            ),
        ),
        (
            "upscale",
            Command::new("upscale <input> <output> [--scale 2|3|4] [--style photo|art]  (needs: install upscaler)", |a| {
                let (input, output) = in_out(a)?;
                upscale(&input, &output, optional_number_flag(a, "scale", 4.0)?, a.flag("style").unwrap_or("photo"))
            }),
        ),
        (
            "cutout",
            Command::new("cutout <input> <output.png> [--mask]  (removes the background; needs: install cutout)", |a| {
                let (input, output) = in_out(a)?;
                cutout(&input, &output, a.is_true("mask"))
            }),
        ),
        (
            "depth",
            Command::new("depth <input> <output.png>  (near = white, far = black; needs: install depth)", |a| {
                let (input, output) = in_out(a)?;
                depth(&input, &output)
            }),
        ),
        (
            "parallax",
            Command::new(
                format!(
                    "parallax <picture> <output.mp4> [--motion {}] [--duration 5] [--amount 1] [--depth depth.png] [--width 1920] [--height 1080] [--fps 30]  (3D camera move from a depth map, on the GPU; needs: install depth)",
                    PARALLAX_MOTIONS.join("|")
                ),
                |a| {
                    let (input, output) = in_out(a)?;
                    let options = ParallaxOptions {
                        duration: Some(optional_number_flag(a, "duration", 5.0)?),
                        motion: Some(a.flag("motion").unwrap_or("dolly").to_string()),
                        amount: Some(optional_number_flag(a, "amount", 1.0)?),
                        width: Some(optional_number_flag(a, "width", 1920.0)?),
                        height: Some(optional_number_flag(a, "height", 1080.0)?),
                        fps: Some(optional_number_flag(a, "fps", 30.0)?),
                        depth_map: a.flag_string("depth"),
                    };
                    parallax(&input, &output, &options)
                },
            ),
        ),
        // Looks and effects are shared with video (ffmpeg works on single pictures too).
        (
            "grade",
            Command::new("grade <input> <output> --look cinematic|teal-orange|noir|vintage|warm|cool|bleach|vivid [--strength 0..1]", |a| {
                let (input, output) = in_out(a)?;
                video::grade(&input, &output, &string_flag(a, "look")?, optional_number_flag(a, "strength", 1.0)?)?;
                answer(())
            }),
        ),
        (
            "effects",
            Command::new("effects <input> <output> [--grain 0..1] [--vignette 0..1] [--letterbox 2.39] [--glow 0..1] [--chromatic PX] [--sharpen 0..1]", |a| {
                let (input, output) = in_out(a)?;
                video::effects(&input, &output, &video::effect_flags(a)?)?;
                answer(())
            }),
        ),
        (
            "convert",
            Command::new("convert <input> <output> [--quality 1..100]", |a| {
                let (input, output) = in_out(a)?;
                convert(&input, &output, optional_number_flag(a, "quality", 0.0)? as u32)?;
                answer(())
            }),
        ),
    ])
}
