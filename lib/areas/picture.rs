//! Picture editing: resize, crop, rotate, flip, colors, blur, text, fit, compose (layers of pictures, text and
//! shapes), batch, animate (Ken Burns), AI generate and edit (image pack, with reference pictures and depth maps),
//! upscale (image pack's SeedVR2, or the upscaler asset), cutout and depth (ONNX models) and parallax (on the graphics
//! chip, core/gpu.rs). Pictures are `image::RgbaImage`s (see shared.rs); drawing (text, design layers, rotation, blur) is Skia.
//! CLI:     joedit picture <command> <input> <output> [--flags]
//! Library: picture::resize, picture::fit, picture::compose ...

use crate::areas::video;
use crate::core::gpu::{self, Picture, Shader};
use crate::core::shared::*;
use image::imageops::{self, FilterType};
use image::RgbaImage;
use rayon::prelude::*;
use skia_safe::{BlendMode, Canvas, ClipOp, Color, Paint, Point, RRect, Rect, SamplingOptions, TileMode, color_filters, image_filters};
use std::path::Path;

/// Width, height and format of a picture.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PictureInfo {
    pub width: u32,
    pub height: u32,
    pub format: String, // PNG, JPEG, WEBP, GIF, TIFF, BMP, AVIF, HEIC ...
}

// Format names for the codecs pictures are stored in.
const FORMATS: &[(&str, &str)] = &[("png", "PNG"), ("mjpeg", "JPEG"), ("webp", "WEBP"), ("gif", "GIF"), ("tiff", "TIFF"), ("bmp", "BMP"), ("av1", "AVIF"), ("hevc", "HEIC")];

// Files that count as pictures (compose backgrounds, batch folders).
const PICTURE_FILES: &[&str] = &["png", "jpg", "jpeg", "webp", "avif", "gif", "bmp", "tif", "tiff", "heic", "heif", "svg"];

// Picture formats joEdit can write (save_picture). Others (.heic, .svg) are read only.
const WRITABLE: &[&str] = &["png", "jpg", "jpeg", "webp", "avif", "gif", "bmp", "tif", "tiff"];

/// Width, height and format of a picture, the way every picture command sees it: turned upright
/// (a phone photo stored sideways with an EXIF rotation reports its upright size).
pub fn info(input: &str) -> Result<PictureInfo> {
    require_file(input)?;
    // Most pictures: the size and rotation from the file's header, without reading the pixels.
    if let Some(found) = header_info(input) {
        return Ok(found);
    }
    let probed = probe(input)?;
    let Some(picture) = probed.video() else { bail!("\"{input}\" is not a picture.") };
    let format = FORMATS.iter().find(|(codec, _)| *codec == picture.codec_name).map(|(_, name)| name.to_string()).unwrap_or_else(|| picture.codec_name.to_uppercase());
    // Pictures only ffmpeg reads (.heic …) and SVG: the size they open at, so it matches what edits see.
    if (probed.duration() == 0.0 || has_extension(input, &["heic", "heif", "avif", "svg", "svgz"]))
        && let Ok(opened) = open_picture(input)
    {
        return Ok(PictureInfo { width: opened.width(), height: opened.height(), format });
    }
    Ok(PictureInfo { width: picture.width, height: picture.height, format })
}

// Size, rotation and format from a picture's header (None when the image library cannot read it).
fn header_info(input: &str) -> Option<PictureInfo> {
    use image::{ImageDecoder, ImageFormat, metadata::Orientation};
    let reader = image::ImageReader::open(input).ok()?.with_guessed_format().ok()?;
    let format = match reader.format()? {
        ImageFormat::Png => "PNG",
        ImageFormat::Jpeg => "JPEG",
        ImageFormat::WebP => "WEBP",
        ImageFormat::Gif => "GIF",
        ImageFormat::Tiff => "TIFF",
        ImageFormat::Bmp => "BMP",
        _ => return None,
    };
    let mut decoder = reader.into_decoder().ok()?;
    let (width, height) = decoder.dimensions();
    let sideways = matches!(decoder.orientation().ok()?, Orientation::Rotate90 | Orientation::Rotate270 | Orientation::Rotate90FlipH | Orientation::Rotate270FlipH);
    let (width, height) = if sideways { (height, width) } else { (width, height) };
    Some(PictureInfo { width, height, format: format.to_string() })
}

/// Check a picture size before making it: whole pixels, 1 to 16384 on a side, at most 268 million pixels (1 GB).
pub fn check_size(width: f64, height: f64) -> Result<(u32, u32)> {
    for (name, value) in [("width", width), ("height", height)] {
        if !value.is_finite() || value.round() < 1.0 {
            bail!("The {name} must be at least 1 pixel, got {}.", json_text(&value));
        }
        if value.round() > 16384.0 {
            bail!("The {name} can be at most 16384 pixels, got {}.", json_text(&value));
        }
    }
    let (width, height) = (width.round() as u32, height.round() as u32);
    if u64::from(width) * u64::from(height) > 1 << 28 {
        bail!("{width}x{height} is too big (more than 268 million pixels).");
    }
    Ok((width, height))
}

// A video size must be even (the encoders need it): odd sizes go up by one, and the result says so.
fn even_video_size(width: f64, height: f64) -> Result<(u32, u32, Option<String>)> {
    let (width, height) = check_size(width, height)?;
    let (even_w, even_h) = (width + width % 2, height + height % 2);
    let note = ((even_w, even_h) != (width, height)).then(|| format!("Video sizes must be even: made {even_w}x{even_h} instead of {width}x{height}."));
    Ok((even_w, even_h, note))
}

// Check a frame rate and a length for a video.
fn check_timing(fps: f64, duration: f64) -> Result<()> {
    if !fps.is_finite() || !(1.0..=240.0).contains(&fps) {
        bail!("--fps must be between 1 and 240, got {}.", json_text(&fps));
    }
    if !duration.is_finite() || duration <= 0.0 || duration > 3600.0 {
        bail!("--duration must be more than 0 and at most 3600 seconds, got {}.", json_text(&duration));
    }
    Ok(())
}

// ---------- Helpers: resizing and drawing through Skia ----------

// A color value 0..1 as a byte.
fn byte(value: f32) -> u8 {
    (value * 255.0).round().clamp(0.0, 255.0) as u8
}

/// Resize to exactly width x height with Lanczos3 (as sharp does). See-through pictures are resized with their
/// colors multiplied by alpha, so edges don't pick up the color of invisible pixels (dark fringes).
pub fn scale_picture(picture: &RgbaImage, width: u32, height: u32) -> RgbaImage {
    let (width, height) = (width.max(1), height.max(1));
    if picture.dimensions() == (width, height) {
        return picture.clone();
    }
    if picture.pixels().all(|p| p.0[3] == 255) {
        return imageops::resize(picture, width, height, FilterType::Lanczos3);
    }
    let premultiplied = image::Rgba32FImage::from_fn(picture.width(), picture.height(), |x, y| {
        let [r, g, b, a] = picture.get_pixel(x, y).0.map(|c| f32::from(c) / 255.0);
        image::Rgba([r * a, g * a, b * a, a])
    });
    let resized = imageops::resize(&premultiplied, width, height, FilterType::Lanczos3);
    RgbaImage::from_fn(width, height, |x, y| {
        let [r, g, b, a] = resized.get_pixel(x, y).0;
        let a = a.clamp(0.0, 1.0);
        if a <= 0.0 { image::Rgba([0, 0, 0, 0]) } else { image::Rgba([byte(r / a), byte(g / a), byte(b / a), byte(a)]) }
    })
}

/// Shrink to fit inside width x height (keeping the shape; never enlarged). None = no limit that way.
fn shrink_inside(picture: RgbaImage, width: Option<f64>, height: Option<f64>) -> RgbaImage {
    let (w, h) = (f64::from(picture.width()), f64::from(picture.height()));
    let scale = width.map_or(f64::INFINITY, |limit| limit / w).min(height.map_or(f64::INFINITY, |limit| limit / h));
    if scale >= 1.0 || !scale.is_finite() {
        return picture;
    }
    scale_picture(&picture, js_round(w * scale) as u32, js_round(h * scale) as u32)
}

// Draw on a new see-through Skia canvas of this size and read the result back as a picture.
fn skia_draw(width: u32, height: u32, draw: impl FnOnce(&Canvas) -> Result<()>) -> Result<RgbaImage> {
    let mut surface = new_surface(width, height)?;
    draw(surface.canvas())?;
    RgbaImage::from_raw(width, height, surface_pixels(&mut surface)).context("Could not read the canvas.")
}

// Smooth sampling for drawing pictures smaller or bigger (mipmaps keep shrunk pictures from shimmering).
fn smooth() -> SamplingOptions {
    SamplingOptions::new(skia_safe::FilterMode::Linear, skia_safe::MipmapMode::Linear)
}

// ---------- Simple edits ----------

/// Resize. Give width, height, or both (0 = not given). With one, the aspect ratio is kept.
pub fn resize(input: &str, output: &str, width: f64, height: f64) -> Result<()> {
    if width == 0.0 && height == 0.0 {
        bail!("Give --width, --height, or both.");
    }
    for value in [width, height] {
        if value != 0.0 && (value.is_nan() || value < 1.0) {
            bail!("--width and --height are sizes in pixels (1 or more), got {}.", json_text(&value));
        }
    }
    let picture = open_picture(input)?;
    let (w, h) = (f64::from(picture.width()), f64::from(picture.height()));
    // Both sizes: stretch to exactly that. One size: the other follows the picture's shape.
    let (new_w, new_h) = match (width, height) {
        (w2, h2) if w2 != 0.0 && h2 != 0.0 => (w2, h2),
        (w2, _) if w2 != 0.0 => (w2, js_round(h * w2 / w).max(1.0)),
        (_, h2) => (js_round(w * h2 / h).max(1.0), h2),
    };
    let (new_w, new_h) = check_size(new_w, new_h)?;
    save_picture(&scale_picture(&picture, new_w, new_h), output, 0)
}

/// Cut out a rectangle starting at (x, y). Parts outside the picture are left out
/// (x = -50 with width 100 keeps the 50 pixels that overlap the picture).
pub fn crop(input: &str, output: &str, x: f64, y: f64, width: f64, height: f64) -> Result<()> {
    if [x, y, width, height].iter().any(|v| !v.is_finite()) || width < 1.0 || height < 1.0 {
        bail!("The crop needs numbers for --x and --y, and a --width and --height of at least 1 pixel.");
    }
    let picture = open_picture(input)?;
    let (w, h) = (f64::from(picture.width()), f64::from(picture.height()));
    // The part of the rectangle that is inside the picture.
    let (left, top) = (x.round().max(0.0), y.round().max(0.0));
    let (right, bottom) = ((x + width).round().min(w), (y + height).round().min(h));
    if right - left < 1.0 || bottom - top < 1.0 {
        bail!("The crop ({x}, {y}, {width}x{height}) is outside the {w}x{h} picture.");
    }
    let cut = imageops::crop_imm(&picture, left as u32, top as u32, (right - left) as u32, (bottom - top) as u32).to_image();
    save_picture(&cut, output, 0)
}

/// Turn the picture clockwise by any number of degrees (corners that open up are see-through; white in a jpg).
pub fn rotate(input: &str, output: &str, degrees: f64) -> Result<()> {
    let picture = open_picture(input)?;
    // Quarter turns move pixels exactly; other angles are drawn turned, on a canvas big enough to hold them.
    let turned = match degrees.rem_euclid(360.0) {
        0.0 => picture,
        90.0 => imageops::rotate90(&picture),
        180.0 => imageops::rotate180(&picture),
        270.0 => imageops::rotate270(&picture),
        _ => {
            let (w, h) = (f64::from(picture.width()), f64::from(picture.height()));
            let angle = degrees.to_radians();
            let (sin, cos) = (angle.sin().abs(), angle.cos().abs());
            let (new_w, new_h) = (js_round(w * cos + h * sin).max(1.0) as u32, js_round(w * sin + h * cos).max(1.0) as u32);
            let image = skia_image(&picture)?;
            skia_draw(new_w, new_h, |canvas| {
                canvas.translate((new_w as f32 / 2.0, new_h as f32 / 2.0));
                canvas.rotate(degrees as f32, None);
                let mut paint = Paint::default();
                paint.set_anti_alias(true);
                let at = Rect::from_xywh(-w as f32 / 2.0, -h as f32 / 2.0, w as f32, h as f32);
                canvas.draw_image_rect_with_sampling_options(&image, None, at, smooth(), &paint);
                Ok(())
            })?
        }
    };
    save_picture(&turned, output, 0)
}

/// Mirror the picture: "horizontal" (left-right) or "vertical" (top-bottom).
pub fn flip(input: &str, output: &str, direction: &str) -> Result<()> {
    let flipped = match direction {
        "horizontal" => imageops::flip_horizontal(&open_picture(input)?),
        "vertical" => imageops::flip_vertical(&open_picture(input)?),
        _ => bail!("--direction must be \"horizontal\" or \"vertical\"."),
    };
    save_picture(&flipped, output, 0)
}

/// Make the picture black and white (see-through parts stay see-through).
pub fn grayscale(input: &str, output: &str) -> Result<()> {
    // Like sharp (libvips): the brightness people see is mixed from light, not from the stored sRGB numbers.
    // Each color goes to linear light, Rec. 709 mixes them (luminance), and the result goes back to sRGB.
    // So pure red, green and blue become 127, 220 and 76 (not 54, 182 and 18).
    let to_light = |c: u8| {
        let c = f64::from(c) / 255.0;
        if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    };
    let light: Vec<f64> = (0..=255).map(to_light).collect();
    let to_srgb = |y: f64| {
        let c = if y <= 0.003_130_8 { y * 12.92 } else { 1.055 * y.powf(1.0 / 2.4) - 0.055 };
        js_round(c * 255.0).clamp(0.0, 255.0) as u8
    };
    let mut picture = open_picture(input)?;
    for pixel in picture.pixels_mut() {
        let [r, g, b, a] = pixel.0;
        let y = 0.2126 * light[r as usize] + 0.7152 * light[g as usize] + 0.0722 * light[b as usize];
        let grey = to_srgb(y);
        pixel.0 = [grey, grey, grey, a];
    }
    save_picture(&picture, output, 0)
}

// red, green and blue become slope * value + offset (alpha stays), like sharp's linear().
fn linear(input: &str, output: &str, slope: f64, offset: f64) -> Result<()> {
    let mut picture = open_picture(input)?;
    for pixel in picture.pixels_mut() {
        for c in 0..3 {
            pixel.0[c] = js_round(slope * f64::from(pixel.0[c]) + offset).clamp(0.0, 255.0) as u8;
        }
    }
    save_picture(&picture, output, 0)
}

/// Change brightness. amount: -100 (darker) to 100 (brighter).
pub fn brightness(input: &str, output: &str, amount: f64) -> Result<()> {
    linear(input, output, 1.0, amount / 100.0 * 255.0)
}

/// Change contrast. amount: -100 (flat gray) to 100 (more), around middle gray.
pub fn contrast(input: &str, output: &str, amount: f64) -> Result<()> {
    let slope = (std::f64::consts::PI * (amount / 100.0 + 1.0) / 4.0).tan().max(0.0);
    linear(input, output, slope, 127.5 * (1.0 - slope))
}

/// Gaussian blur; radius is the blur's sigma in pixels (bigger = more blur). Under 0.3 the picture is only re-saved.
pub fn blur(input: &str, output: &str, radius: f64) -> Result<()> {
    let picture = open_picture(input)?;
    if radius.is_nan() || radius < 0.3 {
        return save_picture(&picture, output, 0);
    }
    let image = skia_image(&picture)?;
    // Clamp: the edges are blurred with copies of the edge pixels, so they don't fade out.
    let blurred = skia_draw(picture.width(), picture.height(), |canvas| {
        let mut paint = Paint::default();
        paint.set_image_filter(image_filters::blur((radius as f32, radius as f32), TileMode::Clamp, None, None));
        canvas.draw_image(&image, (0, 0), Some(&paint));
        Ok(())
    })?;
    save_picture(&blurred, output, 0)
}

/// Write text on a picture. (x, y) is the top of the text, and its left edge (or centre / right edge with align).
/// Any font family, color emoji, outline (stroke), shadow, a box behind it, and wrapping at max_width.
/// Returns the text block's size (rounded). The size defaults to 32.
pub fn text(input: &str, output: &str, words: &str, x: f64, y: f64, style: &TextStyle) -> Result<Size> {
    let size = style.size.unwrap_or(32.0);
    if !(size > 0.0 && size <= 4000.0) {
        bail!("--size is the text height in pixels (more than 0, at most 4000), got {}.", json_text(&size));
    }
    let mut surface = picture_canvas(input)?;
    let style = TextStyle { size: Some(size), ..style.clone() };
    let size = draw_text(surface.canvas(), words, x, y, &style)?;
    save_canvas(&mut surface, output, 0)?;
    Ok(Size { width: js_round(size.width), height: js_round(size.height) })
}

// ---------- Fit: an exact shape without stretching ----------

/// Parse "9:16" (or "1.5") into a width / height ratio.
pub fn parse_aspect(aspect: &str) -> Result<f64> {
    let parts: Vec<f64> = aspect.split(':').map(js_number).collect();
    let (w, h) = (parts[0], parts.get(1).copied().unwrap_or(f64::NAN));
    let ratio = if h != 0.0 && !h.is_nan() { w / h } else { w };
    if ratio.is_nan() || ratio <= 0.0 {
        bail!("--aspect must look like 9:16 or 1.5, not \"{aspect}\".");
    }
    Ok(ratio)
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

/// Crop and resize to an exact shape without stretching: 9:16 for phones, 1:1 for posts, 16:9 for YouTube.
/// focus "smart" keeps the most interesting part (detail, skin tones, strong color); others keep that side.
/// Answers { width, height, focus }.
pub fn fit(input: &str, output: &str, options: &FitOptions) -> Result<Answer> {
    let focus = options.focus.as_deref().unwrap_or("smart");
    if !FOCUS.contains(&focus) {
        bail!("--focus must be one of: {}", FOCUS.join(", "));
    }
    let (fitted, width, height) = fit_picture(&open_picture(input)?, options)?;
    save_picture(&fitted, output, 0)?;
    answer(json!({ "width": width, "height": height, "focus": focus }))
}

// `fit` on a picture in memory: the fitted picture and the width and height asked for.
fn fit_picture(picture: &RgbaImage, options: &FitOptions) -> Result<(RgbaImage, f64, f64)> {
    let focus = options.focus.as_deref().unwrap_or("smart");
    let (w, h) = (f64::from(picture.width()), f64::from(picture.height()));
    // 0 (or nothing) counts as not given.
    let given = |value: Option<f64>| value.filter(|v| *v != 0.0 && !v.is_nan());
    let (mut width, mut height) = (given(options.width), given(options.height));
    if let Some(aspect) = options.aspect.as_deref().filter(|a| !a.is_empty()) {
        let ratio = parse_aspect(aspect)?;
        match (width, height) {
            (Some(known), None) => height = Some(js_round(known / ratio)),
            (None, Some(known)) => width = Some(js_round(known * ratio)),
            // No size given: the biggest part of the picture with that shape.
            (None, None) => (width, height) = (Some(w.min(js_round(h * ratio))), Some(h.min(js_round(w / ratio)))),
            _ => {}
        }
    }
    let (Some(width), Some(height)) = (given(width), given(height)) else { bail!("Give --aspect (e.g. 9:16), or both --width and --height.") };
    let (target_w, target_h) = check_size(js_round(width).max(1.0), js_round(height).max(1.0))?;
    // "cover": scale so the shape is filled, then cut off what sticks out on the side that focus does not keep.
    let scale = (f64::from(target_w) / w).max(f64::from(target_h) / h);
    let (big_w, big_h) = ((js_round(w * scale) as u32).max(target_w), (js_round(h * scale) as u32).max(target_h));
    let big = scale_picture(picture, big_w, big_h);
    let (spare_x, spare_y) = (big_w - target_w, big_h - target_h);
    let (left, top) = match focus {
        "smart" => attention_crop(&big, target_w, target_h),
        "top" => (spare_x / 2, 0),
        "bottom" => (spare_x / 2, spare_y),
        "left" => (0, spare_y / 2),
        "right" => (spare_x, spare_y / 2),
        _ => (spare_x / 2, spare_y / 2),
    };
    Ok((imageops::crop_imm(&big, left, top, target_w, target_h).to_image(), width, height))
}

// Where to crop for focus "smart", the idea of libvips' "attention": on a small copy, every pixel scores for
// edges (detail), skin tones and strong colors; the scores are blurred and the crop is centred on the hottest
// spot (kept inside the picture). A picture where nothing stands out is cropped in the middle.
fn attention_crop(picture: &RgbaImage, width: u32, height: u32) -> (u32, u32) {
    let (w, h) = picture.dimensions();
    let (small_w, small_h) = ((w / 8).max(1), (h / 8).max(1));
    let small = imageops::resize(picture, small_w, small_h, FilterType::Triangle);
    let luma = |x: u32, y: u32| {
        let [r, g, b, _] = small.get_pixel(x.min(small_w - 1), y.min(small_h - 1)).0.map(f32::from);
        0.2126 * r + 0.7152 * g + 0.0722 * b
    };
    let mut score = image::ImageBuffer::<image::Luma<f32>, Vec<f32>>::new(small_w, small_h);
    for (x, y, value) in score.enumerate_pixels_mut() {
        let [r, g, b, a] = small.get_pixel(x, y).0.map(f32::from);
        // Edges: how different a pixel is from its four neighbours (a Laplacian of the brightness).
        let around = luma(x.saturating_sub(1), y) + luma(x + 1, y) + luma(x, y.saturating_sub(1)) + luma(x, y + 1);
        let edges = (4.0 * luma(x, y) - around).abs().min(255.0);
        // Skin: colors pointing the way of a skin tone (from smartcrop.js), not too dark.
        let length = (r * r + g * g + b * b).sqrt().max(1.0);
        let distance = ((r / length - 0.78).powi(2) + (g / length - 0.57).powi(2) + (b / length - 0.44).powi(2)).sqrt();
        let skin = if 1.0 - distance > 0.8 && luma(x, y) > 50.0 { (0.2 - distance) / 0.2 * 255.0 } else { 0.0 };
        // Strong colors.
        let chroma = r.max(g).max(b) - r.min(g).min(b);
        let saturated = if chroma >= 140.0 { 255.0 } else { 0.0 };
        *value = image::Luma([(edges + skin + saturated) * a / 255.0]);
    }
    let score = imageops::blur(&score, (small_w.min(small_h) as f32 / 10.0).max(1.0));
    // The hottest spot; among equal ones the one nearest the middle.
    let mut best = (0.0f32, small_w / 2, small_h / 2);
    for (x, y, value) in score.enumerate_pixels() {
        let off_centre = (x as f32 - small_w as f32 / 2.0).abs() / small_w as f32 + (y as f32 - small_h as f32 / 2.0).abs() / small_h as f32;
        let value = value.0[0] - off_centre * 1e-3;
        if value > best.0 {
            best = (value, x, y);
        }
    }
    let centre_x = (f64::from(best.1) + 0.5) * f64::from(w) / f64::from(small_w);
    let centre_y = (f64::from(best.2) + 0.5) * f64::from(h) / f64::from(small_h);
    let place = |centre: f64, size: u32, total: u32| (centre - f64::from(size) / 2.0).round().clamp(0.0, f64::from(total - size)) as u32;
    (place(centre_x, width, w), place(centre_y, height, h))
}

// ---------- Compose: a designed picture from layers (thumbnails, posters, slides) ----------

/// One layer of a design. Exactly one of image, text or color says what it is (color alone = a rectangle).
/// x, y: top-left in pixels (for text: the anchor point, see align). width/height: the box to fill.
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
    // Shapes (a layer with a color or a gradient and no image or text): "rect" (default) or "ellipse".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shape: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gradient: Option<Vec<String>>, // a shape's fill: colors from top to bottom (or along `angle`)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub angle: Option<f64>, // the gradient's direction in degrees: 90 = top to bottom (default), 0 = left to right
}
// A shape's fill is the text style's `color`, its outline the text style's `stroke` (color) and `strokeWidth`.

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

// How a layer mixes with what is under it.
const BLENDS: &[(&str, BlendMode)] = &[
    ("normal", BlendMode::SrcOver),
    ("multiply", BlendMode::Multiply),
    ("screen", BlendMode::Screen),
    ("overlay", BlendMode::Overlay),
    ("darken", BlendMode::Darken),
    ("lighten", BlendMode::Lighten),
    ("color-dodge", BlendMode::ColorDodge),
    ("color-burn", BlendMode::ColorBurn),
    ("hard-light", BlendMode::HardLight),
    ("soft-light", BlendMode::SoftLight),
    ("difference", BlendMode::Difference),
    ("exclusion", BlendMode::Exclusion),
    ("hue", BlendMode::Hue),
    ("saturation", BlendMode::Saturation),
    ("color", BlendMode::Color),
    ("luminosity", BlendMode::Luminosity),
];

// Brand names ("primary", "accent", "text", "background", "heading", "body") turn into the brand's colors and fonts.
fn branded(value: Option<&str>, brand: Option<&Brand>) -> Option<String> {
    let value = value?;
    let Some(brand) = brand else { return Some(value.to_string()) };
    let (colors, fonts) = (&brand.colors, &brand.fonts);
    Some(
        match value {
            "background" => &colors.background,
            "text" => &colors.text,
            "primary" => &colors.primary,
            "accent" => &colors.accent,
            "heading" => &fonts.heading,
            "body" => &fonts.body,
            other => other,
        }
        .to_string(),
    )
}

// A path from a design: relative paths start at the design's folder.
fn resolve(folder: &str, path: &str) -> String {
    path_string(Path::new(folder).join(path))
}

/// Load a picture file (any format `open_picture` reads, turned upright) as a Skia image for drawing on a canvas.
pub fn load_picture(path: &str) -> Result<skia_safe::Image> {
    load_image(&require_file(path)?)
}

// Paint that draws a soft canvas-style shadow (canvas blur ≈ 2 × sigma) under what it draws, or with `only` the
// shadow alone: for shadows and glows under a picture drawn once on top (so its see-through parts stay see-through).
fn shadow_paint(color: Color, blur: f64, offset_y: f64, only: bool) -> Paint {
    let (offset, sigma) = ((0.0, offset_y as f32), ((blur / 2.0) as f32, (blur / 2.0) as f32));
    let shadow = if only { image_filters::drop_shadow_only } else { image_filters::drop_shadow };
    let mut paint = Paint::default();
    paint.set_anti_alias(true);
    paint.set_image_filter(shadow(offset, sigma, color, None, None, None));
    paint
}

/// Draw one layer. `folder` is where relative image paths start from; brand names (primary, heading ...) work as values.
pub fn draw_layer(canvas: &Canvas, layer: &Layer, folder: &str, brand: Option<&Brand>) -> Result<()> {
    let blend_name = layer.blend.as_deref().unwrap_or("normal");
    let Some((_, blend)) = BLENDS.iter().find(|(name, _)| *name == blend_name) else {
        bail!("Unknown blend \"{blend_name}\". Blends: {}", BLENDS.iter().map(|(name, _)| *name).collect::<Vec<_>>().join(", "));
    };
    for (key, value) in [("shadow", layer.style.shadow), ("glow", layer.glow), ("outline", layer.outline)] {
        if let Some(value) = value
            && (value.is_nan() || value < 0.0)
        {
            bail!("A layer's \"{key}\" is a size in pixels (0 or more), got {}.", json_text(&value));
        }
    }
    // The layer is drawn on its own and then mixed in with its opacity and blend, in one step.
    let mut mix = Paint::default();
    mix.set_alpha_f(layer.opacity.unwrap_or(1.0).clamp(0.0, 1.0) as f32);
    mix.set_blend_mode(*blend);
    canvas.save_layer(&skia_safe::canvas::SaveLayerRec::default().paint(&mix));
    let drawn = draw_layer_content(canvas, layer, folder, brand);
    canvas.restore();
    drawn
}

fn draw_layer_content(canvas: &Canvas, layer: &Layer, folder: &str, brand: Option<&Brand>) -> Result<()> {
    let (x, y) = (layer.x.unwrap_or(0.0), layer.y.unwrap_or(0.0));
    let mut style = TextStyle {
        color: branded(layer.style.color.as_deref(), brand),
        stroke: branded(layer.style.stroke.as_deref(), brand),
        box_color: branded(layer.style.box_color.as_deref(), brand),
        font: branded(layer.style.font.as_deref(), brand),
        ..layer.style.clone()
    };
    // Text with a width wraps inside it, its box padding and outline included (so text boxes laid side by side
    // never overlap).
    let text_room = |style: &TextStyle| -> Option<f64> {
        let size = style.size.unwrap_or(48.0);
        let pad = if style.box_color.is_some() { style.padding.unwrap_or(size / 3.0) } else { 0.0 };
        let stroke = if style.stroke.is_some() { style.stroke_width.unwrap_or(size / 8.0) } else { 0.0 };
        layer.style.max_width.or(layer.width.map(|width| (width - 2.0 * pad - stroke).max(1.0)))
    };
    style.max_width = text_room(&style);
    // Text with a width and a height fits in that box: the size shrinks until every line fits.
    if let (Some(text), Some(width), Some(height)) = (&layer.text, layer.width, layer.height) {
        let mut size = style.size.unwrap_or(48.0);
        while size > 6.0 {
            let mut trial = TextStyle { size: Some(size), ..style.clone() };
            trial.max_width = text_room(&trial);
            let block = measure_text(text, &trial);
            if block.width <= width + 0.5 && block.height <= height + 0.5 {
                break;
            }
            size = (size * 0.95).floor();
        }
        style.size = Some(size);
        style.max_width = text_room(&style);
    }

    // The layer's box, for rotation and shadows: x, y, width, height.
    let mut area = (x, y, layer.width.unwrap_or(0.0), layer.height.unwrap_or(0.0));
    let mut picture = None;
    // Text with a width sits in that box like a picture does (x, y = its top-left): centred or right-aligned
    // text lines up inside the box. Without a width, x is the point the text is aligned to.
    let anchor_x = match (layer.text.is_some(), layer.width, style.align.as_deref()) {
        (true, Some(width), Some("center")) => x + width / 2.0,
        (true, Some(width), Some("right")) => x + width,
        _ => x,
    };
    if let Some(text) = &layer.text {
        let size = measure_text(text, &style);
        let left = match style.align.as_deref() {
            Some("center") => anchor_x - size.width / 2.0,
            Some("right") => anchor_x - size.width,
            _ => x,
        };
        area = (left, y, size.width, size.height);
    } else if let Some(image) = layer.image.as_deref().filter(|image| !image.is_empty()) {
        let path = resolve(folder, image);
        let found = load_picture(&path)?;
        let (pw, ph) = (f64::from(found.width()), f64::from(found.height()));
        // A missing width or height keeps the picture's shape.
        let width = layer.width.unwrap_or(match layer.height {
            Some(height) if height != 0.0 && !height.is_nan() => pw * height / ph,
            _ => pw,
        });
        let height = layer.height.unwrap_or(ph * width / pw);
        area = (x, y, width, height);
        // A drawing (SVG) is drawn again at the size it is shown, so it stays sharp when made bigger.
        let grow = (width / pw).max(height / ph);
        picture = Some(if has_extension(&path, &["svg", "svgz"]) && grow > 1.0 && grow.is_finite() {
            let scale = grow.min(16384.0 / pw.max(ph));
            let size = ((pw * scale).round().max(1.0) as u32, (ph * scale).round().max(1.0) as u32);
            skia_image(&svg_picture_sized(&std::fs::read(&path)?, Path::new(&path).parent(), Some(size))?)?
        } else {
            found
        });
    }
    if let Some(degrees) = layer.rotate.filter(|d| *d != 0.0 && !d.is_nan()) {
        let centre = Point::new((area.0 + area.2 / 2.0) as f32, (area.1 + area.3 / 2.0) as f32);
        canvas.rotate(degrees as f32, Some(centre));
    }

    if let Some(text) = &layer.text {
        draw_text(canvas, text, anchor_x, y, &style)?;
    } else if let Some(picture) = picture {
        draw_picture_layer(canvas, layer, &picture, area, brand)?;
    } else if style.color.is_some() || layer.gradient.is_some() {
        draw_shape(canvas, layer, &style, area, brand)?;
    } else {
        bail!("Every layer needs an image, a text or a color (or a gradient).");
    }
    Ok(())
}

// A shape layer: a rectangle (rounded with radius) or an ellipse, filled with a color or a gradient, with an
// optional outline (stroke, strokeWidth). Its shadow is drawn from its shape.
fn draw_shape(canvas: &Canvas, layer: &Layer, style: &TextStyle, (x, y, width, height): (f64, f64, f64, f64), brand: Option<&Brand>) -> Result<()> {
    let rect = Rect::from_xywh(x as f32, y as f32, width as f32, height as f32);
    let radius = layer.radius.unwrap_or(0.0) as f32;
    let shape = layer.shape.as_deref().unwrap_or("rect");
    let draw = |paint: &Paint| match shape {
        "ellipse" => {
            canvas.draw_oval(rect, paint);
        }
        _ => {
            canvas.draw_rrect(RRect::new_rect_xy(rect, radius, radius), paint);
        }
    };
    if !["rect", "ellipse"].contains(&shape) {
        bail!("Unknown shape \"{shape}\". Shapes: rect, ellipse.");
    }
    let mut paint = match layer.style.shadow.filter(|s| *s > 0.0) {
        Some(shadow) => shadow_paint(parse_color(&branded(layer.style.shadow_color.as_deref(), brand).unwrap_or("rgba(0,0,0,0.5)".into()))?, shadow, shadow / 4.0, false),
        None => Paint::default(),
    };
    paint.set_anti_alias(true);
    match &layer.gradient {
        Some(colors) => {
            if colors.len() < 2 {
                bail!("A gradient needs 2 or more colors, e.g. \"gradient\": [\"#FF5A36\", \"#7C5CFF\"].");
            }
            use skia_safe::gradient;
            let colors: Vec<skia_safe::Color4f> = colors.iter().map(|c| parse_color(&branded(Some(c), brand).unwrap_or_default()).map(skia_safe::Color4f::from)).collect::<Result<_>>()?;
            // From one side of the box to the other, through its middle, along the angle (90 = top to bottom).
            let angle = layer.angle.unwrap_or(90.0).to_radians();
            let (dx, dy) = (angle.cos(), angle.sin());
            let reach = (width * dx.abs() + height * dy.abs()) / 2.0;
            let (cx, cy) = (x + width / 2.0, y + height / 2.0);
            let start = Point::new((cx - dx * reach) as f32, (cy - dy * reach) as f32);
            let end = Point::new((cx + dx * reach) as f32, (cy + dy * reach) as f32);
            let spread = gradient::Gradient::new(gradient::Colors::new(&colors, None, TileMode::Clamp, None), gradient::Interpolation::from_flags(0));
            let shader = gradient::shaders::linear_gradient((start, end), &spread, None).context("Could not make the gradient.")?;
            paint.set_shader(shader);
        }
        None => {
            paint.set_color(parse_color(style.color.as_deref().unwrap_or("#000000"))?);
        }
    }
    draw(&paint);
    if let Some(stroke) = &style.stroke {
        let mut outline = Paint::default();
        outline.set_anti_alias(true).set_style(skia_safe::PaintStyle::Stroke).set_stroke_width(style.stroke_width.unwrap_or(2.0) as f32).set_color(parse_color(stroke)?);
        draw(&outline);
    }
    Ok(())
}

// A picture layer: the fitted picture is drawn once on its own canvas (the sprite), which is then used for the
// shadow, glow, outline and the picture itself, so all of them follow the picture's own shape.
fn draw_picture_layer(canvas: &Canvas, layer: &Layer, picture: &skia_safe::Image, (x, y, width, height): (f64, f64, f64, f64), brand: Option<&Brand>) -> Result<()> {
    let mut sprite = new_surface((width.ceil() as u32).max(1), (height.ceil() as u32).max(1))?;
    {
        let s = sprite.canvas();
        let radius = layer.radius.unwrap_or(0.0) as f32;
        s.clip_rrect(RRect::new_rect_xy(Rect::from_xywh(0.0, 0.0, width as f32, height as f32), radius, radius), ClipOp::Intersect, true);
        let (pw, ph) = (f64::from(picture.width()), f64::from(picture.height()));
        // cover: crop the picture to the box's shape. contain: show all of it inside the box. fill: stretch.
        let fit_mode = layer.fit.as_deref().unwrap_or("cover");
        let scale = if fit_mode == "contain" { (width / pw).min(height / ph) } else { (width / pw).max(height / ph) };
        let place = if fit_mode == "fill" {
            Rect::from_xywh(0.0, 0.0, width as f32, height as f32)
        } else {
            Rect::from_xywh(((width - pw * scale) / 2.0) as f32, ((height - ph * scale) / 2.0) as f32, (pw * scale) as f32, (ph * scale) as f32)
        };
        s.draw_image_rect_with_sampling_options(picture, None, place, smooth(), &Paint::default());
    }
    let sprite = sprite.image_snapshot();
    let at = (x as f32, y as f32);
    let color_of = |value: &Option<String>, fallback: &str| parse_color(&branded(value.as_deref(), brand).unwrap_or(fallback.to_string()));
    if let Some(shadow) = layer.style.shadow.filter(|s| *s > 0.0) {
        canvas.draw_image(&sprite, at, Some(&shadow_paint(color_of(&layer.style.shadow_color, "rgba(0,0,0,0.5)")?, shadow, shadow / 4.0, true)));
    }
    if let Some(glow) = layer.glow.filter(|g| *g > 0.0) {
        // Two passes make the glow visible around thin shapes too.
        let paint = shadow_paint(color_of(&layer.glow_color, "#FFFFFF")?, glow, 0.0, true);
        canvas.draw_image(&sprite, at, Some(&paint));
        canvas.draw_image(&sprite, at, Some(&paint));
    }
    if let Some(outline) = layer.outline.filter(|o| *o > 0.0) {
        // The picture's shape in one color, drawn in a ring around the picture, makes an outline that follows its edge.
        let mut paint = Paint::default();
        paint.set_color_filter(color_filters::blend(color_of(&layer.outline_color, "#FFFFFF")?, BlendMode::SrcIn));
        let steps = (outline * 4.0).ceil().max(16.0) as usize;
        for i in 0..steps {
            let angle = i as f64 / steps as f64 * std::f64::consts::TAU;
            canvas.draw_image(&sprite, ((x + angle.cos() * outline) as f32, (y + angle.sin() * outline) as f32), Some(&paint));
        }
    }
    canvas.draw_image(&sprite, at, None);
    Ok(())
}

/// Make a picture from a design (JSON): a background and layers of pictures, text and shapes.
/// Answers { width, height, layers }.
pub fn compose(design_file: &str, output: &str, brand_file: Option<&str>) -> Result<Answer> {
    let data = read_json(design_file)?;
    if !data["layers"].is_array() {
        bail!("A design needs \"layers\": [ ... ].");
    }
    let design: Design = serde_json::from_value(data.clone()).map_err(|error| anyhow!("{design_file}: {error}"))?;
    check_layer_keys(&data, &design)?;
    let brand = load_brand(brand_file)?; // the default brand when no file is given
    let folder = std::path::absolute(design_file)?.parent().map(path_string).unwrap_or_else(|| ".".into());
    let background = branded(design.background.as_deref(), Some(&brand)).unwrap_or_else(|| "#000000".into());
    // The size comes from the design, else from a background picture, else 1920x1080.
    let background_picture = if has_extension(&background, PICTURE_FILES) { Some(resolve(&folder, &background)) } else { None };
    let background_size = match &background_picture {
        Some(path) => Some(load_picture(path)?.dimensions()),
        None => None,
    };
    let width = design.width.or(background_size.map(|size| f64::from(size.width))).unwrap_or(1920.0);
    let height = design.height.or(background_size.map(|size| f64::from(size.height))).unwrap_or(1080.0);
    let (width, height) = check_size(width, height).map_err(|error| anyhow!("{design_file}: {error}"))?;
    let mut surface = new_surface(width, height)?;
    let (width, height) = (f64::from(width), f64::from(height));
    let canvas = surface.canvas();
    if let Some(path) = background_picture {
        draw_layer(canvas, &Layer { image: Some(path), width: Some(width), height: Some(height), ..Default::default() }, ".", None)?;
    } else if background != "none" {
        let mut paint = Paint::default();
        paint.set_color(parse_color(&background)?);
        canvas.draw_rect(Rect::from_xywh(0.0, 0.0, width as f32, height as f32), &paint);
    }
    for (n, layer) in design.layers.iter().enumerate() {
        draw_layer(canvas, layer, &folder, Some(&brand)).map_err(|error| anyhow!("Layer {}: {error}", n + 1))?;
    }
    save_canvas(&mut surface, output, 0)?;
    answer(json!({ "width": width, "height": height, "layers": design.layers.len() }))
}

// A misspelt key ("colour", "sise", "bakground") would be ignored without a word: refuse it and suggest the
// closest one. The keys a layer knows are the ones it gives back when written out again. Keys that do nothing on
// this kind of layer (a shape on a picture, a gradient on text), and sizes that cannot be, are refused too.
#[allow(clippy::needless_update)] // ..Default::default(): style fields added later still compile
fn check_layer_keys(data: &Value, design: &Design) -> Result<()> {
    const DESIGN_KEYS: &[&str] = &["width", "height", "background", "layers"];
    for key in data.as_object().into_iter().flat_map(|o| o.keys()) {
        if !DESIGN_KEYS.contains(&key.as_str()) {
            let hint = closest(key, DESIGN_KEYS).map(|k| format!(" Did you mean \"{k}\"?")).unwrap_or_default();
            bail!("Unknown design key \"{key}\".{hint} A design has: {}.", DESIGN_KEYS.join(", "));
        }
    }
    for (n, layer) in design.layers.iter().enumerate() {
        let kind = if layer.text.is_some() {
            "text"
        } else if layer.image.as_deref().is_some_and(|image| !image.is_empty()) {
            "picture"
        } else {
            "shape"
        };
        let misplaced = match kind {
            "text" => vec![("shape", layer.shape.is_some()), ("gradient", layer.gradient.is_some()), ("fit", layer.fit.is_some()), ("outline", layer.outline.is_some())],
            "picture" => vec![("shape", layer.shape.is_some()), ("gradient", layer.gradient.is_some()), ("size", layer.style.size.is_some()), ("font", layer.style.font.is_some())],
            _ => vec![("fit", layer.fit.is_some()), ("size", layer.style.size.is_some()), ("font", layer.style.font.is_some())],
        };
        if let Some((key, _)) = misplaced.iter().find(|(_, given)| *given) {
            bail!("Layer {}: \"{key}\" does nothing on a {kind} layer.", n + 1);
        }
        for (key, value, least) in [("size", layer.style.size, 1.0), ("strokeWidth", layer.style.stroke_width, 0.0), ("padding", layer.style.padding, 0.0), ("radius", layer.radius, 0.0)] {
            if let Some(value) = value
                && (!value.is_finite() || value < least)
            {
                bail!("Layer {}: \"{key}\" must be {least} or more, got {}.", n + 1, json_text(&value));
            }
        }
        for (key, value) in [("width", layer.width), ("height", layer.height)] {
            if let Some(value) = value
                && (!value.is_finite() || value <= 0.0)
            {
                bail!("Layer {}: \"{key}\" must be more than 0, got {}.", n + 1, json_text(&value));
            }
        }
    }
    // Every key, for the hint (a layer with every field given, written out).
    let all_keys = serde_json::to_value(Layer {
        style: TextStyle {
            size: Some(0.0),
            font: Some(String::new()),
            weight: Some(Weight::Number(0.0)),
            italic: Some(false),
            color: Some(String::new()),
            stroke: Some(String::new()),
            stroke_width: Some(0.0),
            shadow: Some(0.0),
            shadow_color: Some(String::new()),
            box_color: Some(String::new()),
            padding: Some(0.0),
            align: Some(String::new()),
            max_width: Some(0.0),
            line_height: Some(0.0),
            letter_spacing: Some(0.0),
            ..Default::default()
        },
        image: Some(String::new()),
        text: Some(String::new()),
        x: Some(0.0),
        y: Some(0.0),
        width: Some(0.0),
        height: Some(0.0),
        fit: Some(String::new()),
        opacity: Some(0.0),
        blend: Some(String::new()),
        rotate: Some(0.0),
        radius: Some(0.0),
        outline: Some(0.0),
        outline_color: Some(String::new()),
        glow: Some(0.0),
        glow_color: Some(String::new()),
        shape: Some(String::new()),
        gradient: Some(Vec::new()),
        angle: Some(0.0),
    })?;
    let mut known: Vec<&str> = all_keys.as_object().into_iter().flat_map(|o| o.keys().map(String::as_str)).collect();
    known.sort();
    for (n, (raw, layer)) in data["layers"].as_array().into_iter().flatten().zip(&design.layers).enumerate() {
        // Keys that came back when the parsed layer is written out are known; null values count as not given.
        let kept = serde_json::to_value(layer)?;
        for (key, value) in raw.as_object().into_iter().flatten() {
            if value.is_null() || kept.get(key).is_some() {
                continue;
            }
            let hint = closest(key, &known).map(|k| format!(" Did you mean \"{k}\"?")).unwrap_or_default();
            bail!("Layer {}: unknown key \"{key}\".{hint} Layers know: {}.", n + 1, known.join(", "));
        }
    }
    Ok(())
}

// ---------- Batch ----------

/// Options for `batch`.
#[derive(Debug, Clone, Default)]
pub struct BatchOptions {
    pub width: Option<f64>,
    pub height: Option<f64>,
    pub aspect: Option<String>,
    pub format: Option<String>,
    pub quality: Option<f64>,
}

/// Do the same thing to every picture in a folder: fit a shape, resize (never bigger), change format.
/// The output folder must be another folder (the originals are never written over, also not through a link in
/// the output folder). Pictures that cannot be read are skipped and listed. A format joEdit cannot write (.heic,
/// .svg) becomes .jpg (.png if see-through).
/// Answers { count, folder, skipped? }.
pub fn batch(folder: &str, out_folder: &str, options: &BatchOptions) -> Result<Answer> {
    require_file(folder)?;
    if !Path::new(folder).is_dir() {
        bail!("batch works on a folder of pictures. For one picture, use resize, fit or convert.");
    }
    if same_file(folder, out_folder) {
        bail!("The output folder is the input folder, so the originals would be written over. Give another folder, e.g. {folder}-done.");
    }
    if let Some(format) = options.format.as_deref()
        && !WRITABLE.contains(&format.trim_start_matches('.').to_lowercase().as_str())
    {
        bail!("--format must be one of: webp, jpg, png, avif, gif, bmp, tiff (got \"{format}\").");
    }
    let quality = options.quality.unwrap_or(0.0);
    if !(0.0..=100.0).contains(&quality) {
        bail!("--quality must be between 1 and 100.");
    }
    let mut files: Vec<String> = std::fs::read_dir(folder)?.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|name| has_extension(name, PICTURE_FILES)).collect();
    files.sort();
    if files.is_empty() {
        bail!("No pictures in this folder.");
    }
    std::fs::create_dir_all(out_folder)?;
    let names = batch_names(&files, options.format.as_deref());
    let given = |value: Option<f64>| value.filter(|v| *v != 0.0 && !v.is_nan());
    let one = |n: usize| -> Result<String> {
        let input = file_in(folder, &files[n]);
        let (base, format) = &names[n];
        let picture = open_picture(&input)?;
        // A see-through .heic or .svg is kept see-through (both its names were kept free).
        let see_through = format.is_none() && picture.pixels().any(|p| p.0[3] < 255);
        let output = file_in(out_folder, &format!("{base}.{}", format.as_deref().unwrap_or(if see_through { "png" } else { "jpg" })));
        let picture = match options.aspect.as_deref().filter(|a| !a.is_empty()) {
            Some(aspect) => fit_picture(&picture, &FitOptions { aspect: Some(aspect.to_string()), width: options.width, height: options.height, focus: None })?.0,
            None => shrink_inside(picture, given(options.width), given(options.height)),
        };
        // Written under a temporary name, then renamed: a file already at the output's name (a hard or symbolic
        // link to an original, an earlier result) is replaced, never written through, and a failed picture
        // leaves the old file as it was.
        let temporary = file_in(out_folder, &format!(".joedit-{}-{base}.{}", random_id(6), extension(&output)));
        let saved = save_picture(&picture, &temporary, quality as u32).and_then(|()| Ok(std::fs::rename(&temporary, &output)?));
        if let Err(error) = saved {
            let _ = std::fs::remove_file(&temporary);
            return Err(error);
        }
        Ok(output)
    };
    // A work queue: one worker per processor core (up to 16), each takes the next picture when it is done.
    // Very big photos take a lot of memory each, so fewer of them are done at once (at most a quarter of the RAM).
    let biggest = files.iter().filter_map(|name| header_info(&file_in(folder, name))).map(|i| u64::from(i.width) * u64::from(i.height)).max().unwrap_or(24_000_000);
    let mut system = sysinfo::System::new();
    system.refresh_memory();
    let fit_in_memory = (system.total_memory() / 4 / (biggest * 4 * 3).max(1)).max(1) as usize;
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results: std::sync::Mutex<Vec<(usize, Result<String>)>> = std::sync::Mutex::new(Vec::new());
    let workers = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(1, 16).min(fit_in_memory).min(files.len());
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let n = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if n >= files.len() {
                        break;
                    }
                    let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| one(n))).unwrap_or_else(|_| Err(anyhow!("The picture could not be processed.")));
                    results.lock().unwrap_or_else(|e| e.into_inner()).push((n, done));
                }
            });
        }
    });
    let mut results = results.into_inner().unwrap_or_else(|e| e.into_inner());
    results.sort_by_key(|(n, _)| *n);
    let mut skipped = Vec::new();
    for (n, done) in &results {
        if let Err(error) = done {
            let why = error.to_string();
            skipped.push(json!({ "file": files[*n], "error": why.lines().next().unwrap_or("").to_string() }));
        }
    }
    let count = files.len() - skipped.len();
    if count == 0 {
        bail!("None of the {} pictures could be done. The first error: {}", files.len(), skipped[0]["error"].as_str().unwrap_or(""));
    }
    let mut result = json!({ "count": count, "folder": out_folder });
    if !skipped.is_empty() {
        result["skipped"] = json!(skipped);
    }
    answer(result)
}

/// The output names of a batch, in the order of `files`: (name without extension, extension). The extension is
/// None for a picture joEdit cannot write (.heic, .svg) when no format is given: it becomes .jpg, or .png when it
/// is see-through, so both names are kept for it. Every name is different (letter case ignored): "a.png" and
/// "a.jpg" → .webp give "a.webp" and "a-jpg.webp" (or "a-jpg-2.webp" when that is taken too).
pub fn batch_names(files: &[String], format: Option<&str>) -> Vec<(String, Option<String>)> {
    let mut taken: Vec<String> = Vec::new();
    let mut names = Vec::new();
    for name in files {
        let stem = Path::new(name).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let original = extension(name);
        let format = match format {
            Some(format) => Some(format.trim_start_matches('.').to_lowercase()),
            None if WRITABLE.contains(&original.as_str()) => Some(original.clone()),
            None => None,
        };
        let endings: Vec<&str> = match &format {
            Some(format) => vec![format],
            None => vec!["jpg", "png"],
        };
        let mut base = stem.clone();
        for n in 1.. {
            if endings.iter().all(|ending| !taken.contains(&format!("{base}.{ending}").to_lowercase())) {
                break;
            }
            base = if n == 1 { format!("{stem}-{original}") } else { format!("{stem}-{original}-{n}") };
        }
        taken.extend(endings.iter().map(|ending| format!("{base}.{ending}").to_lowercase()));
        names.push((base, format));
    }
    names
}

// ---------- Animate: a camera move over a still picture ----------

/// Camera moves over a still picture.
pub const MOTIONS: &[&str] = &["zoom-in", "zoom-out", "pan-left", "pan-right", "pan-up", "pan-down", "none"];

/// Options for `animate`. Defaults: 5 s, zoom-in, 1920x1080, 30 fps, amount 0.15.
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

/// How far a picture's camera move is zoomed in, and where the view is across and down the room it has (0 = left or
/// top, 1 = right or bottom). `time` goes from 0 to 1; the move starts and ends gently.
pub fn move_at(motion: &str, amount: f64, time: f64) -> (f64, f64, f64) {
    let p = 0.5 - 0.5 * (std::f64::consts::PI * time).cos();
    match motion {
        "zoom-in" => (1.0 + amount * p, 0.5, 0.5),
        "zoom-out" => (1.0 + amount * (1.0 - p), 0.5, 0.5),
        "pan-left" => (1.0 + amount, 1.0 - p, 0.5),
        "pan-right" => (1.0 + amount, p, 0.5),
        "pan-up" => (1.0 + amount, 0.5, 1.0 - p),
        "pan-down" => (1.0 + amount, 0.5, p),
        _ => (1.0, 0.5, 0.5), // none
    }
}

/// Turn a still picture into a video with a slow camera move (the "Ken Burns" effect); movie's picture scenes are
/// made with it too. amount: how far it zooms or pans (0.15 = 15%). The picture is cropped to fill width x height.
/// Every frame is cut from the picture at sub-pixel positions (so the slow move has no 1-pixel steps) and resized by
/// fast_image_resize (SIMD), many frames at once on every core (rayon), while ffmpeg encodes the frames before them.
pub fn animate(input: &str, output: &str, options: &AnimateOptions) -> Result<Frames> {
    require_file(input)?;
    let duration = options.duration.unwrap_or(5.0);
    let motion = options.motion.as_deref().unwrap_or("zoom-in");
    let (width, height, _) = even_video_size(options.width.unwrap_or(1920.0), options.height.unwrap_or(1080.0))?;
    let (fps, amount) = (options.fps.unwrap_or(30.0), options.amount.unwrap_or(0.15));
    check_timing(fps, duration)?;
    if !MOTIONS.contains(&motion) {
        bail!("Unknown motion \"{motion}\". Motions: {}", MOTIONS.join(", "));
    }
    let frames = js_round(duration * fps).max(1.0) as u32;
    let (w, h) = (f64::from(width), f64::from(height));
    let closest = (1.0 + amount).clamp(1.0, 10.0); // the most it zooms in
    // A picture bigger than the closest view needs is made that size once, so each frame is a small resize.
    let mut picture = open_picture(input)?;
    let cover = (f64::from(picture.width()) / w).min(f64::from(picture.height()) / h); // picture pixels per frame pixel
    if cover > closest {
        let scale = closest / cover;
        let mut smaller = RgbaImage::new(js_round(f64::from(picture.width()) * scale) as u32, js_round(f64::from(picture.height()) * scale) as u32);
        fast_image_resize::Resizer::new().resize(&picture, &mut smaller, None)?;
        picture = smaller;
    }
    // The part of the picture the frame shows at zoom 1: its middle, at the frame's shape.
    let (pw, ph) = (f64::from(picture.width()), f64::from(picture.height()));
    let cover = (pw / w).min(ph / h);
    let (fw, fh) = ((w * cover).min(pw), (h * cover).min(ph));
    // One frame: the view at frame n, resized to the frame's size into `pixels` (memory of one frame).
    let frame = |(n, pixels): (u32, Vec<u8>)| -> Result<Vec<u8>> {
        let (zoom, across, down) = move_at(motion, amount, f64::from(n) / f64::from(frames.saturating_sub(1).max(1)));
        let (cw, ch) = (fw / zoom.clamp(1.0, 10.0), fh / zoom.clamp(1.0, 10.0));
        let (left, top) = ((pw - fw) / 2.0 + (fw - cw) * across, (ph - fh) / 2.0 + (fh - ch) * down);
        // The video has no see-through parts, so colors are resized as they are (no work on alpha).
        let view = fast_image_resize::ResizeOptions::new().crop(left, top, cw, ch).use_alpha(false);
        let mut pixels = RgbaImage::from_raw(width, height, pixels).context("A frame's memory is the wrong size.")?;
        fast_image_resize::Resizer::new().resize(&picture, &mut pixels, &view)?;
        Ok(pixels.into_raw())
    };
    // A few frames at a time, each on its own processor core (rayon), while ffmpeg encodes the ones before. 8 at
    // once make frames faster than ffmpeg encodes them (66 MB at 1080p); bigger frames go fewer at a time, so a
    // batch stays under 64 MiB (one at a time at 8K), and each frame reuses the memory of one already written.
    let frame_bytes = width as usize * height as usize * 4;
    let batch = rayon::current_num_threads().min(8).min((64 << 20) / frame_bytes).max(1) as u32;
    let mut writer = write_video(output, &VideoOptions { width, height, fps, ..Default::default() })?.behind(2);
    for first in (0..frames).step_by(batch as usize) {
        let numbers = first..(first + batch).min(frames);
        let memory: Vec<Vec<u8>> = numbers.clone().map(|_| writer.spare(frame_bytes)).collect();
        let made: Vec<Result<Vec<u8>>> = numbers.into_par_iter().zip(memory).map(frame).collect();
        for pixels in made {
            writer.write(pixels?)?;
        }
    }
    writer.finish()?;
    Ok(Frames { frames })
}

// ---------- AI: make, enlarge, cut out, measure depth ----------

/// What to draw (generate) or change (edit). Defaults: 1024x1024, the model's own number of steps, a random seed.
#[derive(Debug, Clone, Default)]
pub struct Generate {
    pub prompt: String,
    /// Up to MOST_REFS pictures of what must stay the same (a person, a product, a place, a style). The prompt
    /// calls them "image 1", "image 2" ... in this order.
    pub refs: Vec<String>,
    /// A depth map (near = white) whose composition the picture follows: from `picture depth`, a 3D render or drawn.
    pub depth: Option<String>,
    pub width: Option<f64>,
    pub height: Option<f64>,
    pub steps: Option<f64>,
    pub seed: Option<f64>,
    /// "auto" (klein), "klein" or "z-image" (text only; `install image --extra z-image`).
    pub model: Option<String>,
}

/// The most reference pictures one drawing can use.
pub const MOST_REFS: usize = 3;
/// The picture models of the image pack.
pub const PICTURE_MODELS: &[&str] = &["auto", "z-image", "klein"];

// A model of the image pack that is on disk (packs/image/run.py writes <name>.ready when it has downloaded one).
fn has_picture_model(name: &str) -> bool {
    PACK_ENVIRONMENTS.join("image").join("models").join(format!("{name}.ready")).exists()
}

// How long the last picture took on this computer, for can_generate.
fn last_seconds_file() -> std::path::PathBuf {
    PACK_ENVIRONMENTS.join("image").join("last-seconds")
}

/// Whether pictures can be made here: { installed, engine, install, secondsPerItem (how long the last one took on this
/// computer, null before the first), references, depth, models }.
pub fn can_generate() -> Value {
    let seconds = std::fs::read_to_string(last_seconds_file()).ok().and_then(|text| text.trim().parse::<f64>().ok());
    let models: Vec<&str> = ["klein", "z-image"].into_iter().filter(|name| has_picture_model(name)).collect();
    json!({
        "installed": is_pack_installed("image") && has_picture_model("klein"),
        "engine": "FLUX.2 klein 4B",
        "install": format!("{CLI} install image"),
        "secondsPerItem": seconds,
        "references": MOST_REFS,
        "depth": true,
        "models": models,
    })
}

/// Make a picture from a description, with the image pack. References keep a person, product or place the same from
/// picture to picture, and a depth map sets the composition. The same seed, prompt and references give the same picture.
/// Answers the pack's result (bench reads seconds, loadSeconds, ramGb, vramGb).
pub fn generate(output: &str, options: &Generate) -> Result<Answer> {
    if options.prompt.trim().is_empty() {
        bail!("Describe the picture with --prompt, e.g. --prompt \"a lighthouse at dawn, film photo\".");
    }
    let size = (options.width.unwrap_or(1024.0), options.height.unwrap_or(1024.0));
    draw(None, output, options, size)
}

/// Change a picture by describing the change ("make it night, keep everything else the same"). The result has the
/// input's size and framing. The prompt calls the input "image 1" and the references "image 2" ...
/// mask: a black and white picture of the same shape; only its white parts change, the rest stays the input's own pixels.
pub fn edit(input: &str, output: &str, options: &Generate, mask: Option<&str>) -> Result<Answer> {
    if options.prompt.trim().is_empty() {
        bail!("Say what to change with --prompt, e.g. --prompt \"Make it night. Keep everything else the same.\"");
    }
    let picture = open_picture(&require_file(input)?)?;
    let mask = mask.map(|mask| open_picture(&require_file(mask)?)).transpose()?;
    let size = (f64::from(picture.width()), f64::from(picture.height()));
    if mask.is_none() {
        return draw(Some(&picture), output, options, size);
    }
    with_temp_dir(|folder| {
        let edited = file_in(folder, "edited.png");
        let result = draw(Some(&picture), &edited, options, size)?;
        save_picture(&keep_outside(&picture, &open_picture(&edited)?, &mask.expect("a mask")), output, 0)?;
        Ok(result)
    })
}

// The edited picture where the mask is white and the original where it is black, with a soft edge between them.
fn keep_outside(original: &RgbaImage, edited: &RgbaImage, mask: &RgbaImage) -> RgbaImage {
    let (width, height) = original.dimensions();
    let mask = image::DynamicImage::ImageRgba8(scale_picture(mask, width, height)).to_luma8();
    let mask = imageops::blur(&mask, (width.min(height) as f32 / 400.0).max(0.5));
    RgbaImage::from_fn(width, height, |x, y| {
        let (old, new, amount) = (original.get_pixel(x, y).0, edited.get_pixel(x, y).0, u32::from(mask.get_pixel(x, y).0[0]));
        image::Rgba(std::array::from_fn(|c| ((u32::from(new[c]) * amount + u32::from(old[c]) * (255 - amount) + 127) / 255) as u8))
    })
}

// Run the image pack for generate (no input) or edit, and save exactly width x height pixels.
fn draw(input: Option<&RgbaImage>, output: &str, options: &Generate, (width, height): (f64, f64)) -> Result<Answer> {
    for (name, value) in [("width", width), ("height", height)] {
        if input.is_none() && !(64.0..=4096.0).contains(&value) {
            bail!("--{name} must be between 64 and 4096 pixels, got {}.", json_text(&value));
        }
    }
    if let Some(steps) = options.steps
        && !(1.0..=100.0).contains(&steps)
    {
        bail!("--steps must be between 1 and 100, got {}.", json_text(&steps));
    }
    if options.refs.len() > MOST_REFS {
        bail!("Give at most {MOST_REFS} reference pictures, got {}.", options.refs.len());
    }
    let model = options.model.as_deref().unwrap_or("auto");
    if !PICTURE_MODELS.contains(&model) {
        bail!("--model must be one of {}, got \"{model}\".", PICTURE_MODELS.join(", "));
    }
    if model == "z-image" && (input.is_some() || !options.refs.is_empty() || options.depth.is_some()) {
        bail!("z-image only draws from words: references, --depth and edit need klein (leave --model out).");
    }
    let (width, height) = (width.round(), height.round());
    with_temp_dir(|folder| {
        let made = file_in(folder, "made.png");
        let mut args = strings![made, "--prompt", options.prompt, "--width", width, "--height", height];
        // The pack gets every picture as an upright PNG, whatever format it was (HEIC, SVG, a rotated phone photo).
        let copy = |picture: &RgbaImage, name: &str| -> Result<String> {
            let path = file_in(folder, name);
            save_picture(picture, &path, 0)?;
            Ok(path)
        };
        if let Some(picture) = input {
            args.extend(strings!["--edit", copy(picture, "input.png")?]);
        }
        for (n, path) in options.refs.iter().enumerate() {
            args.extend(strings!["--ref", copy(&open_picture(&require_file(path)?)?, &format!("ref-{n}.png"))?]);
        }
        if let Some(path) = &options.depth {
            // In the picture's own shape: a map of another shape is trimmed like a photo would be, not squashed.
            let shape = FitOptions { aspect: Some(format!("{width}:{height}")), focus: Some("center".into()), ..Default::default() };
            args.extend(strings!["--depth", copy(&fit_picture(&open_picture(&require_file(path)?)?, &shape)?.0, "depth.png")?]);
        }
        for (name, value) in [("--steps", options.steps), ("--seed", options.seed)] {
            if let Some(value) = value {
                args.extend(strings![name, value.round()]);
            }
        }
        if model == "z-image" {
            args.extend(strings!["--model", model]);
        }
        let mut result = answer(run_pack("image", &args)?)?;
        if let Some(seconds) = result.get("seconds") {
            let _ = std::fs::write(last_seconds_file(), seconds.to_string());
        }
        // The model draws in blocks of 16 pixels (at least 256 on a side, at most about 2 megapixels in all): resized and
        // trimmed here to the exact size asked for.
        let picture = open_picture(&made)?;
        let rendered = format!("{}x{}", picture.width(), picture.height());
        let exact = if picture.dimensions() == (width as u32, height as u32) {
            picture
        } else {
            fit_picture(&picture, &FitOptions { width: Some(width), height: Some(height), focus: Some("center".into()), ..Default::default() })?.0
        };
        save_picture(&exact, output, 0)?;
        result.insert("width".into(), json!(width));
        result.insert("height".into(), json!(height));
        result.insert("rendered".into(), json!(rendered));
        Ok(result)
    })
}

/// The engines `upscale` can use.
pub const UPSCALE_ENGINES: &[&str] = &["auto", "seedvr2", "esrgan"];

/// Make a picture bigger with AI-restored detail. scale: 2, 3 or 4. style: "photo" for real-world pictures, "art" for
/// drawings, anime and graphics. engine: "seedvr2" (the image pack's restorer, Apple Silicon, the most faithful),
/// "esrgan" (the upscaler asset, any system) or "auto" (seedvr2 for photos where it is installed, else esrgan).
/// Answers { width, height, model }.
pub fn upscale(input: &str, output: &str, scale: f64, style: &str, engine: &str) -> Result<Answer> {
    require_file(input)?;
    if ![2.0, 3.0, 4.0].contains(&scale) {
        bail!("--scale must be 2, 3 or 4.");
    }
    if !UPSCALE_ENGINES.contains(&engine) {
        bail!("--engine must be one of {}, got \"{engine}\".", UPSCALE_ENGINES.join(", "));
    }
    let esrgan = ASSETS.join("upscaler").join(exe_name("realesrgan-ncnn-vulkan")).exists();
    if engine == "seedvr2" || (engine == "auto" && has_picture_model("upscale") && (style != "art" || !esrgan)) {
        return upscale_seedvr2(input, output, scale);
    }
    if !esrgan {
        let best = if cfg!(all(target_os = "macos", target_arch = "aarch64")) { format!(" (or, slower and more faithful: {CLI} install image --extra upscale)") } else { String::new() };
        bail!("Upscaling needs the upscaler. Run: {CLI} install upscaler{best}");
    }
    upscale_esrgan(input, output, scale, style)
}

// SeedVR2, in the image pack's worker.
fn upscale_seedvr2(input: &str, output: &str, scale: f64) -> Result<Answer> {
    let picture = open_picture(input)?;
    let (width, height) = (f64::from(picture.width()) * scale, f64::from(picture.height()) * scale);
    with_temp_dir(|temp| {
        let (source, big) = (file_in(temp, "in.png"), file_in(temp, "big.png"));
        save_picture(&picture, &source, 0)?;
        let mut result = answer(run_pack("image", &strings![big, "--upscale", source, "--width", width, "--height", height])?)?;
        resize(&big, output, width, height)?;
        result.insert("width".into(), json!(width));
        result.insert("height".into(), json!(height));
        Ok(result)
    })
}

// Real-ESRGAN, a program of its own.
fn upscale_esrgan(input: &str, output: &str, scale: f64, style: &str) -> Result<Answer> {
    let folder = ASSETS.join("upscaler");
    let program = folder.join(exe_name("realesrgan-ncnn-vulkan"));
    let model = if style == "art" { "realesrgan-x4plus-anime" } else { "realesrgan-x4plus" };
    // The upright picture as a PNG for the upscaler.
    let picture = open_picture(input)?;
    let (width, height) = (f64::from(picture.width()) * scale, f64::from(picture.height()) * scale);
    with_temp_dir(|temp| {
        let (source, big) = (file_in(temp, "in.png"), file_in(temp, "big.png"));
        save_picture(&picture, &source, 0)?;
        // The models make 4x; smaller scales are resized down from that, which keeps the restored detail.
        run(&path_string(&program), &strings!["-i", source, "-o", big, "-n", model, "-s", "4", "-m", path_string(folder.join("models"))])?;
        resize(&big, output, width, height)
    })?;
    answer(json!({ "width": width, "height": height, "model": model }))
}

// Run an ONNX model with one picture-shaped input (1 x 3 x height x width); answers its first output's numbers.
fn run_model(name: &str, pixels: Vec<f32>, width: u32, height: u32) -> Result<Vec<f32>> {
    let model = onnx_model(name, "onnx/model.onnx")?;
    let mut session = model.lock().unwrap_or_else(|e| e.into_inner());
    let tensor = ort::value::Tensor::from_array((vec![1i64, 3, i64::from(height), i64::from(width)], pixels)).map_err(|e| anyhow!("{e}"))?;
    let input = session.inputs()[0].name().to_string();
    let outputs = session.run(ort::inputs![input => tensor]).map_err(|e| anyhow!("The {name} model failed: {e}"))?;
    let (_, numbers) = outputs[0].try_extract_tensor::<f32>().map_err(|e| anyhow!("{e}"))?;
    Ok(numbers.to_vec())
}

// The ImageNet averages and spreads that both models were trained with.
const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
const SPREAD: [f32; 3] = [0.229, 0.224, 0.225];

/// About how much memory (GB) the cutout model takes while it runs (measured: 9.2 GB for any picture size).
pub const CUTOUT_RAM_GB: f64 = 9.0;

// Where the subject is (BiRefNet, the cutout model, prepared the same way rembg does it): one byte per pixel,
// 255 = subject, 0 = background, soft in between; and how sure the model is that there is a subject (0..1: the
// most certain pixel). See-through parts of the picture are never subject.
fn picture_mask(picture: &RgbaImage) -> Result<(Vec<u8>, f32)> {
    const SIZE: u32 = 1024;
    let (width, height) = picture.dimensions();
    require_model("cutout")?;
    // BiRefNet takes about 9 GB while it runs, whatever the picture's size: its 1024x1024 input is fixed in the
    // model, and most of it is the decoder's deformable convolutions (ONNX session options, fp16 and smaller
    // re-exports were measured: none is smaller and as good). Say so on a computer where that means swapping.
    let ram = hardware().ram_gb;
    if ram > 0.0 && ram < CUTOUT_RAM_GB + 3.0 {
        warn(&format!("The cutout model needs about {CUTOUT_RAM_GB} GB of memory while it runs and this computer has {ram} GB, so it may be slow; close other programs, and run one cutout at a time."));
    }
    // The model sees 1024x1024, scaled by the brightest value, minus the ImageNet averages, as planes of R, G and B.
    let small = imageops::resize(picture, SIZE, SIZE, FilterType::Lanczos3);
    let brightest = f32::from(small.pixels().flat_map(|p| [p.0[0], p.0[1], p.0[2]]).max().unwrap_or(0).max(1));
    let plane = (SIZE * SIZE) as usize;
    let mut pixels = vec![0f32; 3 * plane];
    for (i, pixel) in small.pixels().enumerate() {
        for c in 0..3 {
            pixels[c * plane + i] = (f32::from(pixel.0[c]) / brightest - MEAN[c]) / SPREAD[c];
        }
    }
    drop(small);
    let scores = run_model("cutout", pixels, SIZE, SIZE)?;
    // Scores become 0..1 (sigmoid). When the model found a subject (a clear difference between subject and
    // background), they are stretched to the full range as rembg does; otherwise they are kept as they are, so a
    // picture with no subject (a plain wall, a flat color) gives an empty mask instead of random blobs.
    let chance: Vec<f32> = scores.iter().take(plane).map(|s| 1.0 / (1.0 + (-s).exp())).collect();
    let low = chance.iter().copied().fold(f32::INFINITY, f32::min);
    let high = chance.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let (low, range) = if high - low > 0.5 { (low, high - low) } else { (0.0, 1.0) };
    let bytes: Vec<u8> = chance.iter().map(|c| ((c - low) / range * 255.0).round().clamp(0.0, 255.0) as u8).collect();
    let small_mask = image::GrayImage::from_raw(SIZE, SIZE, bytes).context("The cutout model gave a wrong-sized mask.")?;
    // A smooth (not sharpening) resize back to the picture's size; cheap even for very big photos.
    let mut mask = imageops::resize(&small_mask, width, height, FilterType::Triangle).into_raw();
    for (value, pixel) in mask.iter_mut().zip(picture.pixels()) {
        *value = ((u32::from(*value) * u32::from(pixel.0[3]) + 127) / 255) as u8;
    }
    Ok((mask, high))
}

/// Remove the background. Output is a PNG with a see-through background, or with mask = true a black and white
/// picture (white = the subject). Answers { model, width, height, coverage, subject } (coverage: how much of the
/// picture is subject, 0..1; subject false: the model found no clear subject, so the result is mostly empty).
pub fn cutout(input: &str, output: &str, mask: bool) -> Result<Answer> {
    require_file(input)?;
    if !has_extension(output, &["png", "webp"]) && !mask {
        bail!("Use a .png (or .webp) output so the background can be see-through.");
    }
    let mut picture = open_picture(input)?;
    let (width, height) = picture.dimensions();
    let (alpha, certainty) = picture_mask(&picture)?;
    let coverage = alpha.iter().map(|a| f64::from(*a)).sum::<f64>() / 255.0 / alpha.len().max(1) as f64;
    // The picture is changed in place (one copy of a big photo in memory, not three).
    for (pixel, a) in picture.pixels_mut().zip(&alpha) {
        pixel.0 = if mask { [*a, *a, *a, 255] } else { [pixel.0[0], pixel.0[1], pixel.0[2], *a] };
    }
    drop(alpha);
    save_picture(&picture, output, 0)?;
    let subject = certainty > 0.5 && coverage > 0.002;
    let mut result = json!({ "model": "cutout (BiRefNet lite)", "width": width, "height": height, "coverage": round_to(coverage, 3), "subject": subject });
    if !subject {
        result["note"] = json!("The model found no clear subject in this picture, so little or nothing was kept.");
    }
    answer(result)
}

/// Depth map (Depth Anything V2): near = white, far = black. Useful for parallax, fog, focus effects and masks.
/// Answers { width, height }.
pub fn depth(input: &str, output: &str) -> Result<Answer> {
    require_model("depth")?;
    // Upright, as RGB (see-through parts keep their color; alpha is dropped).
    let picture = image::DynamicImage::ImageRgba8(open_picture(&require_file(input)?)?).to_rgb8();
    let (width, height) = picture.dimensions();
    // Prepared like the model's processor (DPT): the side closest to 518 px decides the scale, both sides
    // a multiple of 14, bicubic, then 0..1 minus the ImageNet averages.
    let (mut scale_w, mut scale_h) = (518.0 / f64::from(width), 518.0 / f64::from(height));
    if (1.0 - scale_w).abs() < (1.0 - scale_h).abs() {
        scale_h = scale_w;
    } else {
        scale_w = scale_h;
    }
    let multiple = |value: f64| ((value / 14.0).round_ties_even() * 14.0).max(14.0) as u32;
    let (model_w, model_h) = (multiple(scale_w * f64::from(width)), multiple(scale_h * f64::from(height)));
    let small = imageops::resize(&picture, model_w, model_h, FilterType::CatmullRom);
    let plane = (model_w * model_h) as usize;
    let mut pixels = vec![0f32; 3 * plane];
    for (i, pixel) in small.pixels().enumerate() {
        for c in 0..3 {
            pixels[c * plane + i] = (f32::from(pixel.0[c]) / 255.0 - MEAN[c]) / SPREAD[c];
        }
    }
    let mut predicted = run_model("depth", pixels, model_w, model_h)?;
    if predicted.len() < plane {
        bail!("The depth model gave a wrong-sized answer.");
    }
    // Sized back to the picture (image's resize, bilinear), stretched so the nearest point is white and the
    // farthest black. Stretched before too, as image's resize keeps float pictures within 0..1.
    let stretch = |values: &mut [f32]| {
        let low = values.iter().copied().fold(f32::INFINITY, f32::min);
        let high = values.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        values.iter_mut().for_each(|v| *v = (*v - low) / (high - low).max(1e-6));
    };
    predicted.truncate(plane);
    stretch(&mut predicted);
    let map = image::ImageBuffer::<image::Luma<f32>, Vec<f32>>::from_raw(model_w, model_h, predicted).context("depth map size")?;
    let mut map = imageops::resize(&map, width, height, FilterType::Triangle);
    stretch(&mut map);
    let picture = RgbaImage::from_fn(width, height, |x, y| {
        let v = (map.get_pixel(x, y).0[0] * 255.0) as u8;
        image::Rgba([v, v, v, 255])
    });
    save_picture(&picture, output, 0)?;
    answer(json!({ "width": width, "height": height }))
}

// ---------- Parallax: a 3D camera move from a depth map ----------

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

/// A 2.5D camera move on the graphics chip: the picture moves by its depth map, near things more than far things.
/// Films draw their parallax scenes with it too.
pub struct Parallax {
    picture: Picture,
    depth: Picture,
    cover: [f32; 2],
    motion: String,
    amount: f64,
    size: (u32, u32),
}

impl Parallax {
    /// depth_map: near is white, far is black (from `depth`).
    pub fn new(input: &str, depth_map: &str, motion: &str, amount: f64, width: u32, height: u32) -> Result<Parallax> {
        if !PARALLAX_MOTIONS.contains(&motion) {
            bail!("Unknown motion \"{motion}\". Motions: {}", PARALLAX_MOTIONS.join(", "));
        }
        let load = |file: &str| -> Result<RgbaImage> { Ok(shrink_inside(open_picture(file)?, Some(2560.0), Some(2560.0))) };
        let (picture, depth) = (load(input)?, load(depth_map)?);
        // The depth is a table of numbers, not a colour.
        let numbers = gpu::Format { colour: gpu::Colour { curve: gpu::Curve::Linear, ..gpu::Colour::SRGB }, ..gpu::Format::RGBA };
        // "cover": show the middle of the picture at the frame's shape.
        let frame_shape = width as f32 / height as f32;
        let shape = picture.width() as f32 / picture.height() as f32;
        let cover = if frame_shape > shape { [1.0, shape / frame_shape] } else { [frame_shape / shape, 1.0] };
        // As sharp as the closest view needs, no bigger: a bigger one would shimmer.
        let fit = (width as f32 / cover[0] * 1.25 / picture.width() as f32).min(1.0);
        let small = |side: u32| ((side as f32 * fit).round() as u32).max(1);
        let image = Picture::from_frame(picture.as_raw(), picture.width(), picture.height(), &gpu::Format::RGBA)?;
        Ok(Parallax {
            cover,
            picture: image.resized(small(picture.width()), small(picture.height()))?,
            depth: Picture::from_frame(depth.as_raw(), depth.width(), depth.height(), &numbers)?,
            motion: motion.to_string(),
            amount,
            size: (width, height),
        })
    }

    /// The picture at `time` (0 to 1) through the move.
    pub fn at(&self, time: f64) -> Result<Picture> {
        let numbers = [("offset", "vec2"), ("cover", "vec2"), ("zoom", "float"), ("focus", "float")];
        let shader = Shader::wgsl("parallax", PARALLAX_SHADER, &["image", "depth"], &numbers)?;
        let (t, amount) = (time.clamp(0.0, 1.0), self.amount);
        let ease = 0.5 - 0.5 * (std::f64::consts::PI * t).cos();
        let (mut ox, mut oy, mut zoom, mut focus) = (0.0, 0.0, 0.06 * amount, 0.5); // a little zoom hides the picture's edges
        match self.motion.as_str() {
            "dolly" => (zoom, focus) = (0.06 * amount + 0.16 * amount * ease, 0.2),
            "orbit" => (ox, oy) = (0.03 * amount * (std::f64::consts::TAU * t).sin(), 0.015 * amount * (std::f64::consts::TAU * t).cos()),
            "pan-left" => ox = 0.035 * amount * (1.0 - 2.0 * ease),
            "pan-right" => ox = -0.035 * amount * (1.0 - 2.0 * ease),
            "rise" => oy = 0.03 * amount * (1.0 - 2.0 * ease),
            _ => oy = -0.03 * amount * (1.0 - 2.0 * ease), // fall
        }
        let numbers: [(&str, &[f32]); 4] = [("offset", &[ox as f32, oy as f32]), ("cover", &self.cover), ("zoom", &[zoom as f32]), ("focus", &[focus as f32])];
        shader.draw(self.size.0, self.size.1, &[&self.picture, &self.depth], &numbers)
    }
}

/// 2.5D camera move: the picture is split into layers by its depth map and the "camera" moves, so near things
/// move more than far things. Rendered on the GPU (Parallax). Answers { frames, motion }.
pub fn parallax(input: &str, output: &str, options: &ParallaxOptions) -> Result<Answer> {
    require_file(input)?;
    let (duration, amount) = (options.duration.unwrap_or(5.0), options.amount.unwrap_or(1.0));
    let motion = options.motion.as_deref().unwrap_or("dolly");
    let (width, height, note) = even_video_size(options.width.unwrap_or(1920.0), options.height.unwrap_or(1080.0))?;
    let fps = options.fps.unwrap_or(30.0);
    check_timing(fps, duration)?;
    if !PARALLAX_MOTIONS.contains(&motion) {
        bail!("Unknown motion \"{motion}\". Motions: {}", PARALLAX_MOTIONS.join(", "));
    }
    with_temp_dir(|folder| {
        let map = match &options.depth_map {
            Some(map) => map.clone(),
            None => {
                let map = file_in(folder, "depth.png");
                depth(input, &map)?;
                map
            }
        };
        let scene = Parallax::new(input, &map, motion, amount, width, height)?;
        let mut writer = write_video(output, &VideoOptions { width, height, fps, ..Default::default() })?;
        let mut reader = gpu::Reader::new(width, height, &gpu::Format::RGBA, 2)?;
        let frames = js_round(duration * fps).max(1.0) as u32;
        for n in 0..frames {
            if let Some(done) = reader.read(&scene.at(f64::from(n) / fps / duration)?)? {
                writer.write(&done)?;
                reader.recycle(done);
            }
        }
        while let Some(done) = reader.last()? {
            writer.write(&done)?;
        }
        writer.finish()?;
        let mut result = json!({ "frames": frames, "motion": motion });
        if let Some(note) = &note {
            result["note"] = json!(note);
        }
        answer(result)
    })
}

// For every pixel, find which part of the picture lands there after the camera moves (a few refinement steps), so near
// and far parts move by different amounts.
const PARALLAX_SHADER: &str = "fn shade(uv: vec2f) -> vec4f {
  let screen = 0.5 + (uv - 0.5) * n.cover; // fill the frame, keeping the picture's shape
  var s = screen;
  for (var k = 0; k < 8; k++) {
    let d = see(depth, s).r;                       // 1 = near, 0 = far
    let z = 1.0 + n.zoom * (0.25 + 0.75 * d);      // near things grow more when the camera moves in
    s = 0.5 + (screen - 0.5) / z - n.offset * (d - n.focus);
  }
  return vec4f(see(image, clamp(s, vec2f(0.001), vec2f(0.999))).rgb, 1.0);
}";

/// Color grade a picture with the same looks as video (see video::grade). strength 0..1 mixes it with the original.
/// See-through parts stay see-through, and any picture joEdit reads works (SVG, HEIC, phone photos turned upright).
pub fn grade(input: &str, output: &str, look: &str, strength: f64) -> Result<()> {
    let look = video::LookSpec::Name(look.to_string()).look()?;
    if strength <= 0.0 {
        return convert(input, output, 0);
    }
    with_look(input, output, &video::Look { strength: strength.min(1.0), ..look }, None)
}

/// Film effects on a picture (see video::effects). See-through parts stay see-through; letterbox bars are solid black.
pub fn effects(input: &str, output: &str, chosen: &video::Effects) -> Result<()> {
    chosen.check()?;
    with_look(input, output, &video::Look::default().with_effects(chosen), chosen.frame())
}

fn with_look(input: &str, output: &str, look: &video::Look, letterbox: Option<f64>) -> Result<()> {
    let picture = open_picture(input)?;
    let (width, height) = picture.dimensions();
    let light = Picture::from_frame(picture.as_raw(), width, height, &gpu::Format::RGBA)?;
    let done = video::letterboxed(look.prepare(1.0)?.draw(&light, 0)?, letterbox)?.to_frame(&gpu::Format::RGBA)?;
    save_picture(&RgbaImage::from_raw(width, height, done).context("The graphics chip gave a picture of the wrong size.")?, output, 0)
}

/// Change format based on the output file extension (e.g. .png -> .jpg, .webp, .avif). quality 1..100 (0 = the format's default).
pub fn convert(input: &str, output: &str, quality: u32) -> Result<()> {
    save_picture(&open_picture(input)?, output, quality)
}

// ---------- Commands ----------

// The flags generate and edit share.
fn generate_flags(a: &Args) -> Result<Generate> {
    Ok(Generate {
        prompt: a.flag("prompt").unwrap_or("").to_string(),
        refs: ["ref", "ref2", "ref3"].iter().filter_map(|name| a.flag_string(name)).collect(),
        depth: a.flag_string("depth"),
        width: a.number("width")?,
        height: a.number("height")?,
        steps: a.number("steps")?,
        seed: a.number("seed")?,
        model: a.flag_string("model"),
    })
}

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
                    let (_, _, note) = even_video_size(options.width.unwrap_or(1920.0), options.height.unwrap_or(1080.0))?;
                    let mut result = answer(animate(&input, &output, &options)?)?;
                    if let Some(note) = note {
                        result.insert("note".into(), json!(note));
                    }
                    Ok(result)
                },
            ),
        ),
        (
            "generate",
            Command::new(
                format!(
                    r#"generate <output.png> --prompt "what to show, style, light" [--ref a.png] [--ref2 b.png] [--ref3 c.png] [--depth map.png] [--width 1024] [--height 1024] [--steps 4] [--seed N] [--model {}]  (--ref: a person, product or place to keep the same, "image 1" in the prompt; needs: install image)"#,
                    PICTURE_MODELS.join("|")
                ),
                |a| {
                    if a.arg(0).is_empty() {
                        bail!("Missing output path.");
                    }
                    generate(a.arg(0), &generate_flags(a)?)
                },
            ),
        ),
        (
            "edit",
            Command::new(
                r#"edit <input> <output.png> --prompt "what to change" [--ref a.png] [--ref2 b.png] [--ref3 c.png] [--mask white-changes.png] [--steps 4] [--seed N]  (keeps the size and framing; the input is "image 1" in the prompt, --ref "image 2"; needs: install image)"#,
                |a| {
                    let (input, output) = in_out(a)?;
                    edit(&input, &output, &generate_flags(a)?, a.flag("mask"))
                },
            ),
        ),
        (
            "upscale",
            Command::new(
                format!(
                    "upscale <input> <output> [--scale 2|3|4] [--style photo|art] [--engine {}]  (needs: install upscaler, or on Apple Silicon the better install image --extra upscale)",
                    UPSCALE_ENGINES.join("|")
                ),
                |a| {
                    let (input, output) = in_out(a)?;
                    upscale(&input, &output, optional_number_flag(a, "scale", 4.0)?, a.flag("style").unwrap_or("photo"), a.flag("engine").unwrap_or("auto"))
                },
            ),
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
            Command::new("grade <input> <output> --look cinematic|teal-orange|noir|vintage|warm|cool|bleach|vivid|film-print|film-night|film-portrait|film-slide|film-silver|film-faded|look.cube [--strength 0..1]", |a| {
                let (input, output) = in_out(a)?;
                grade(&input, &output, &string_flag(a, "look")?, optional_number_flag(a, "strength", 1.0)?)?;
                answer(())
            }),
        ),
        (
            "effects",
            Command::new("effects <input> <output> [--grain 0..1] [--vignette 0..1] [--letterbox 2.39] [--glow 0..1] [--chromatic PX] [--sharpen 0..1]", |a| {
                let (input, output) = in_out(a)?;
                effects(&input, &output, &video::effect_flags(a)?)?;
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
