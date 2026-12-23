//! Look: lets the agent see results. Contact sheets and strips, scene cuts, picture comparison, colors,
//! search by meaning (SigLIP 2), objects and tracking (D-FINE), faces (YuNet), reading text (Florence-2)
//! a one-file index of a folder of footage, and watch: everything about one video in one answer. AI models run with
//! ONNX Runtime from .models/.
//!
//! An agent cannot watch a video, but it can read `look watch`: the shots, how much moves each second, text, things
//! and faces with their times, and a contact sheet and close-up strips to read.
//! CLI:     joedit look <command> ...
//! Library: joedit::areas::look::sheet(...)

use crate::areas::listen::{lock, unit};
use crate::areas::{listen, sound, video};
use crate::core::shared::*;
use base64::prelude::{BASE64_STANDARD, Engine};
use image::RgbaImage;
use image::imageops::FilterType;
use ort::session::SessionInputValue;
use ort::value::{DynValue, Tensor};
use sha2::{Digest, Sha256};
use skia_safe::{Canvas, Paint, PaintStyle, Rect};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::{Arc, LazyLock};
use std::time::{Instant, UNIX_EPOCH};

const PICTURE_FILES: &[&str] = &["png", "jpg", "jpeg", "webp", "gif", "bmp", "tif", "tiff", "heic"];
const VIDEO_FILES: &[&str] = &["mp4", "mov", "m4v", "mkv", "webm", "avi"];

fn is_picture(path: &str) -> bool {
    has_extension(path, PICTURE_FILES)
}

fn is_video(path: &str) -> bool {
    has_extension(path, VIDEO_FILES)
}

fn is_sound(path: &str) -> bool {
    has_extension(path, sound::SOUND_FILES)
}

// The file name of a path ("clips/a.mp4" → "a.mp4").
fn base_name(path: &str) -> String {
    Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

// ---------- Boards: pictures laid out in a grid ----------

/// One picture on a board, with its label.
#[derive(Debug, Clone, PartialEq)]
pub struct Tile {
    pub pixels: Vec<u8>, // RGBA
    pub width: u32,
    pub height: u32,
    pub label: String,
}

/// Lay pictures out in a grid on a dark background, each labelled underneath, with a title on top, and save it.
pub fn board(tiles: &[Tile], columns: usize, output: &str, title: Option<&str>) -> Result<()> {
    if tiles.is_empty() {
        bail!("There is nothing to put on the board.");
    }
    let columns = columns.max(1);
    let gap = 8.0;
    let label_height = 22.0;
    let cell_width = f64::from(tiles.iter().map(|t| t.width).max().unwrap_or(0));
    let cell_height = f64::from(tiles.iter().map(|t| t.height).max().unwrap_or(0)) + label_height;
    let rows = tiles.len().div_ceil(columns) as f64;
    let width = columns as f64 * cell_width + (columns as f64 + 1.0) * gap;
    // The title wraps onto more lines when the grid is narrow.
    let title_style = TextStyle {
        size: Some(16.0),
        weight: Some(Weight::Number(600.0)),
        align: Some("center".into()),
        max_width: Some(width - 16.0),
        ..Default::default()
    };
    let title_height = title.map(|t| measure_text(t, &title_style).height + 12.0).unwrap_or(0.0);
    let mut surface = new_surface(width as u32, (title_height + rows * cell_height + (rows + 1.0) * gap) as u32)?;
    let canvas = surface.canvas();
    canvas.clear(parse_color("#202020")?);
    if let Some(title) = title {
        draw_text(canvas, title, width / 2.0, 8.0, &title_style)?;
    }
    let label_style = TextStyle { size: Some(14.0), weight: Some(Weight::Number(500.0)), align: Some("center".into()), ..Default::default() };
    for (n, tile) in tiles.iter().enumerate() {
        let x = gap + (n % columns) as f64 * (cell_width + gap) + (cell_width - f64::from(tile.width)) / 2.0;
        let y = title_height + gap + (n / columns) as f64 * (cell_height + gap);
        put_pixels(canvas, &tile.pixels, tile.width, tile.height, js_round(x), y.trunc())?;
        draw_text(canvas, &tile.label, x + f64::from(tile.width) / 2.0, y + f64::from(tile.height) + 3.0, &label_style)?;
    }
    save_canvas(&mut surface, output, 0)
}

// Copy RGBA pixels onto a canvas at (x, y), replacing what is there (like putImageData).
fn put_pixels(canvas: &Canvas, pixels: &[u8], width: u32, height: u32, x: f64, y: f64) -> Result<()> {
    let info = skia_safe::ImageInfo::new((width as i32, height as i32), skia_safe::ColorType::RGBA8888, skia_safe::AlphaType::Unpremul, None);
    let image = skia_safe::images::raster_from_data(&info, skia_safe::Data::new_copy(pixels), width as usize * 4).context("Wrong pixel count for a tile.")?;
    let mut paint = Paint::default();
    paint.set_blend_mode(skia_safe::BlendMode::Src);
    canvas.draw_image(&image, (x as f32, y as f32), Some(&paint));
    Ok(())
}

// A picture scaled to `width`, the height keeping its shape (sharp's resize(width)).
fn resize_width(picture: &RgbaImage, width: u32) -> RgbaImage {
    let width = width.max(1);
    let height = js_round(f64::from(picture.height()) * f64::from(width) / f64::from(picture.width())).max(1.0) as u32;
    if (width, height) == picture.dimensions() {
        return picture.clone();
    }
    image::imageops::resize(picture, width, height, FilterType::Lanczos3)
}

// A picture as a tile, scaled to `width`.
fn tile_of(picture: &RgbaImage, width: u32, label: String) -> Tile {
    let small = resize_width(picture, width);
    Tile { width: small.width(), height: small.height(), pixels: small.into_raw(), label }
}

// A picture file as a tile, scaled to `width`.
fn picture_tile(file: &str, width: u32, label: String) -> Result<Tile> {
    Ok(tile_of(&open_picture(file)?, width, label))
}

// One frame at each time (8 read at once, each by its own ffmpeg).
fn grab_frames(input: &str, times: &[f64], width: u32) -> Result<Vec<Option<Frame>>> {
    let mut frames = Vec::new();
    for chunk in times.chunks(8) {
        let read: Vec<Result<Option<Frame>>> = std::thread::scope(|scope| {
            let readers: Vec<_> = chunk.iter().map(|&time| scope.spawn(move || grab_frame(input, time, Some(width)))).collect();
            readers.into_iter().map(|reader| reader.join().unwrap_or_else(|_| Err(anyhow!("A frame reader stopped.")))).collect()
        });
        for frame in read {
            frames.push(frame?);
        }
    }
    Ok(frames)
}

// One frame at each time, as tiles labelled with their timestamps. A time with no frame to read (past the
// picture's end, or a gap) shows the last frame before it, so a sheet never fails over one missing frame.
fn frame_tiles(input: &str, times: &[f64], width: u32) -> Result<Vec<Tile>> {
    let frames = grab_frames(input, times, width)?;
    let mut tiles: Vec<Tile> = Vec::new();
    for (frame, &time) in frames.into_iter().zip(times) {
        let frame = match frame {
            Some(frame) => Some(frame),
            None if tiles.is_empty() => grab_frame(input, 0.0, Some(width))?,
            None => None,
        };
        let tile = match frame {
            Some(frame) => Tile { pixels: frame.pixels, width: frame.width, height: frame.height, label: format_time(time) },
            None => match tiles.last() {
                Some(last) => Tile { label: format!("{} (held)", format_time(time)), ..last.clone() },
                None => bail!("Could not read a frame at {}.", format_time(time)),
            },
        };
        tiles.push(tile);
    }
    Ok(tiles)
}

/// How long a video's picture lasts, in seconds. This can be shorter than the file (its sound may go on after
/// the picture ends), so frames are taken from here. 0 when unknown.
pub fn picture_length(input: &str) -> f64 {
    let mut command = std::process::Command::new(FFPROBE.as_str());
    command
        .args(["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=duration:stream_tags=DURATION:format=duration", "-of", "json", input])
        .stdin(std::process::Stdio::null());
    let output = output_safely(&mut command);
    let Ok(output) = output else { return 0.0 };
    let data: Value = serde_json::from_slice(&output.stdout).unwrap_or(Value::Null);
    let stream = &data["streams"][0];
    // Seconds ("2.000000"), or a clock time in the tags ("00:00:02.000000000", Matroska and WebM).
    let seconds = |value: &Value| -> Option<f64> {
        let text = value.as_str()?;
        let total = text.split(':').try_fold(0.0, |sum, part| part.parse::<f64>().ok().map(|n| sum * 60.0 + n))?;
        (total > 0.0).then_some(total)
    };
    seconds(&stream["duration"]).or_else(|| seconds(&stream["tags"]["DURATION"])).or_else(|| seconds(&data["format"]["duration"])).unwrap_or(0.0)
}

// The last moment a frame can be read from (a frame before the picture's end).
fn last_frame_time(input: &str, details: &video::VideoInfo) -> f64 {
    let length = match picture_length(input) {
        0.0 => details.duration,
        length => length,
    };
    let frame = if details.fps > 0.0 { 1.0 / details.fps } else { 0.04 };
    (length - frame).max(0.0)
}

// Grab one frame at each time and arrange them in a grid, each labelled with its timestamp.
fn frame_grid(input: &str, output: &str, times: &[f64], columns: usize, width: u32, title: &str) -> Result<()> {
    board(&frame_tiles(input, times, width)?, columns, output, Some(title))
}

// A frame width of at least `width` at which the picture is still 2 px or more tall (a 7680x90 video 64 wide would
// be 0 px).
fn frame_width(details: &video::VideoInfo, width: u32) -> u32 {
    width.max((2 * details.width).div_ceil(details.height.max(1)))
}

// A helpful error if the file has no picture (for example an mp3).
fn require_video(input: &str) -> Result<video::VideoInfo> {
    let details = video::info(input)?;
    if details.width == 0 {
        bail!("This file has no picture. For sound, use: listen wave");
    }
    Ok(details)
}

// ---------- Sheets, strips, cuts and comparisons ----------

/// The moments a sheet or strip shows.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Times {
    pub times: Vec<f64>,
}

/// A contact sheet: `count` frames spread over the video, each `width` wide, with their times.
/// This is the main way for an agent to "watch" a video.
pub fn sheet(input: &str, output: &str, count: usize, width: u32) -> Result<Times> {
    if count < 1 {
        bail!("--count must be 1 or more.");
    }
    let details = require_video(input)?;
    // Take each frame from the middle of its slice of the picture (which may end before the sound does).
    let last = last_frame_time(input, &details);
    let span = last + if details.fps > 0.0 { 1.0 / details.fps } else { 0.04 };
    let times: Vec<f64> = (0..count).map(|n| ((n as f64 + 0.5) * span / count as f64).min(last)).collect();
    let columns = (count as f64).sqrt().ceil() as usize;
    // The header names the picture's real file (a movie's sheet is made while it still has its temporary name) and
    // the picture's length (not the sound's, which may go on longer).
    let title = format!("{}   {}   {}x{}", base_name(&final_output(input)), format_time(span), details.width, details.height);
    frame_grid(input, output, &times, columns, frame_width(&details, width), &title)?;
    Ok(Times { times: times.into_iter().map(round).collect() })
}

/// A strip of `count` frames between start and end, in one row.
/// Use it to check a cut, a transition or a moment closely.
pub fn strip(input: &str, output: &str, start: f64, end: f64, count: usize, width: u32) -> Result<Times> {
    if end <= start {
        bail!("--end must be bigger than --start.");
    }
    if count < 2 {
        bail!("--count must be 2 or more.");
    }
    let details = require_video(input)?;
    // Stay before the picture's last frame (the sound may go on after it), where there may be no frame to read.
    let last = end.min(last_frame_time(input, &details));
    if last <= start {
        bail!("--start {start} is after the picture ends ({}).", format_time(last));
    }
    let times: Vec<f64> = (0..count).map(|n| start + n as f64 * (last - start) / (count - 1) as f64).collect();
    let title = format!("{}   {} - {}", base_name(input), format_time(start), format_time(end));
    frame_grid(input, output, &times, count, frame_width(&details, width), &title)?;
    Ok(Times { times: times.into_iter().map(round).collect() })
}

/// Where the shots change.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Scenes {
    pub cuts: Vec<f64>,
    pub count: usize,
}

/// Find the cuts between shots (where the picture suddenly becomes another one, on dark cards too).
/// threshold: 0.1 (sensitive) .. 0.6 (only hard cuts).
pub fn scenes(input: &str, threshold: f64) -> Result<Scenes> {
    require_video(input)?;
    let mut reader = read_frames(input, &FrameOptions { fps: steady_fps(input)?, width: Some(160), ..Default::default() })?;
    let (fps, width, height) = (reader.fps, reader.width as usize, reader.height as usize);
    let (mut meter, mut pixels) = (CutMeter::default(), Vec::new());
    while reader.read_into(&mut pixels)?.is_some() {
        meter.add(small_light(&pixels, width, height));
    }
    // A picture that starts within the first moments (one black frame, a title that appears) is the first shot's start.
    let cuts: Vec<f64> = meter.cuts(threshold).into_iter().map(|frame| round(frame as f64 / fps)).filter(|time| *time >= 0.1).collect();
    Ok(Scenes { count: cuts.len(), cuts })
}

// The frame rate to read a video at: its own (None), or its average when the rate changes (phones), so a frame's
// number gives its time.
fn steady_fps(input: &str) -> Result<Option<f64>> {
    Ok(probe(input)?.video().filter(|video| video.is_vfr()).map(|video| round_to(video.avg_fps(), 3)))
}

// The brightness (0..255) of a frame as a small picture, SMALL wide.
#[derive(Default)]
struct SmallLight {
    light: Vec<f32>,
    rows: usize,
}

const SMALL: usize = 80;

fn small_light(rgba: &[u8], width: usize, height: usize) -> SmallLight {
    let rows = ((SMALL * height) as f64 / width as f64).round().max(2.0) as usize;
    let mut light = Vec::with_capacity(SMALL * rows);
    for row in 0..rows {
        let (top, bottom) = (row * height / rows, ((row + 1) * height / rows).max(row * height / rows + 1));
        for column in 0..SMALL {
            let (left, right) = (column * width / SMALL, ((column + 1) * width / SMALL).max(column * width / SMALL + 1));
            let mut sum = 0u32;
            for y in top..bottom {
                sum += rgba[(y * width + left) * 4..(y * width + right) * 4].chunks_exact(4).map(|p| (u32::from(p[0]) * 54 + u32::from(p[1]) * 183 + u32::from(p[2]) * 19) >> 8).sum::<u32>();
            }
            light.push(sum as f32 / ((bottom - top) * (right - left)) as f32);
        }
    }
    SmallLight { light, rows }
}

impl SmallLight {
    // The middle brightness (a card's background) and how far the picture is from it in all.
    fn spread(&self) -> f32 {
        let mut sorted = self.light.clone();
        let middle = sorted.len() / 2;
        let (_, median, _) = sorted.select_nth_unstable_by(middle, f32::total_cmp);
        let median = *median;
        self.light.iter().map(|v| (v - median).abs()).sum()
    }

    // How much edge there is in each block of 4 x 4 (noise left out): a small movement stays in its block.
    fn edges(&self) -> Vec<f32> {
        let (across, down) = ((SMALL - 1) / 4, (self.rows - 1).div_ceil(4));
        let mut blocks = vec![0f32; across * down];
        for y in 0..self.rows - 1 {
            for x in 0..across * 4 {
                let at = y * SMALL + x;
                let edge = (self.light[at] - self.light[at + 1]).abs() + (self.light[at] - self.light[at + SMALL]).abs();
                blocks[y / 4 * across + x / 4] += (edge - 3.0).max(0.0) / 16.0;
            }
        }
        blocks
    }
}

// How different two pictures are, 0..1: `light` and `edges` out of the most they could be (`all_light`, `all_edges`),
// which is what both pictures hold, not white. So a cut between two dark cards counts as much as one between two
// bright shots.
#[derive(Clone, Copy)]
struct Change {
    light: f32,
    all_light: f32,
    edges: f32,
    all_edges: f32,
}

impl Change {
    fn between(a: &Look, b: &Look) -> Change {
        let light = a.small.light.iter().zip(&b.small.light).map(|(a, b)| (a - b).abs()).sum();
        let (mut edges, mut all_edges) = (0.0, 0.05 * a.edges.len() as f32);
        for (a, b) in a.edges.iter().zip(&b.edges) {
            edges += (a - b).abs();
            all_edges += a.max(*b);
        }
        Change { light, all_light: a.spread + b.spread + 0.6 * a.small.light.len() as f32, edges, all_edges }
    }

    fn size(&self) -> f32 {
        self.size_in(self)
    }

    // This change, measured against what another change's pictures hold.
    fn size_in(&self, other: &Change) -> f32 {
        ((self.light / self.all_light.max(other.all_light)).min(1.0) + self.edges / self.all_edges.max(other.all_edges)) / 2.0
    }
}

// A frame as the cut meter sees it.
struct Look {
    small: SmallLight,
    spread: f32,
    edges: Vec<f32>,
}

// Finds cuts, frame by frame. A cut is a picture that is suddenly another one: it stands out from the frames around it,
// so fast movement and a caption that changes are not cuts. A short transition (a flash, a whip) changes many frames in
// a row: it counts when the pictures before and after it differ.
#[derive(Default)]
struct CutMeter {
    recent: std::collections::VecDeque<Look>, // the last 4 frames
    changes: Vec<Change>,                     // how each frame differs from the one before it
    busy: Option<(usize, Look)>,              // frames that change a lot in a row: the first, and the picture before it
    transitions: Vec<(usize, usize, f64)>,    // the first and last frame of short transitions, and how different the pictures around them are
}

impl CutMeter {
    const BUSY: f32 = 0.15; // a frame that changes more than this is part of a transition (or of fast movement)
    const LONGEST: usize = 24; // frames of a transition: longer is a scene that moves

    fn add(&mut self, small: SmallLight) {
        let now = Look { spread: small.spread(), edges: small.edges(), small };
        if let Some(last) = self.recent.back() {
            let change = Change::between(last, &now);
            let frame = self.changes.len() + 1;
            self.changes.push(change);
            if self.busy.is_none() && change.size() > Self::BUSY {
                self.busy = self.recent.pop_back().map(|before| (frame, before));
            }
            // Three calm frames: whatever it was is over.
            let calm = self.changes.len() >= 3 && self.changes[self.changes.len() - 3..].iter().all(|c| c.size() <= Self::BUSY);
            if calm && let Some((first, before)) = self.busy.take() {
                let end = frame - 3;
                let fierce = self.changes[first - 1..end].iter().any(|c| c.size() > 0.6); // text that fades in is not
                if fierce && end > first && end - first < Self::LONGEST {
                    self.transitions.push((first, end, f64::from(Change::between(&before, &now).size())));
                }
            }
        }
        self.recent.push_back(now);
        if self.recent.len() > 4 {
            self.recent.pop_front();
        }
    }

    // How suddenly the picture becomes another one at a frame (counted from 0): about 0 inside a shot, up to 1 at a cut.
    fn suddenness(&self, frame: usize) -> f64 {
        let Some(step) = frame.checked_sub(1).filter(|step| *step < self.changes.len()) else { return 0.0 };
        let change = &self.changes[step];
        let around = (step.saturating_sub(2)..(step + 3).min(self.changes.len())).filter(|n| *n != step).map(|n| self.changes[n].size_in(change)).fold(0f32, f32::max);
        f64::from((change.size() - around).max(0.0))
    }

    // The first frame of every new shot. 1.35: puts the usual threshold, 0.3, where it finds the most cuts and the
    // fewest false ones.
    fn cuts(&self, threshold: f64) -> Vec<usize> {
        let mut cuts: Vec<usize> = (1..=self.changes.len()).filter(|frame| self.suddenness(*frame) * 1.35 >= threshold).collect();
        for (first, last, change) in &self.transitions {
            if change * 1.35 >= threshold * 2.0 && !cuts.iter().any(|cut| (*first..=*last + 1).contains(cut)) {
                cuts.push((first + last) / 2);
            }
        }
        cuts.sort_unstable();
        cuts
    }
}

/// How different two pictures are.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Comparison {
    pub difference: f64,
    pub same: bool,
}

/// Compare two pictures: saves them side by side with a third panel showing the differences in red.
/// difference: 0 = identical, 1 = completely different.
pub fn compare(first: &str, second: &str, output: &str) -> Result<Comparison> {
    // Both at the first picture's size (so pictures of different sizes can be compared).
    let a = open_picture(first)?;
    let (width, height) = a.dimensions();
    let mut b = open_picture(second)?;
    if b.dimensions() != (width, height) {
        b = image::imageops::resize(&b, width, height, FilterType::Lanczos3);
    }

    // Root-mean-square difference of red, green and blue, from 0 to 1.
    // The differences panel is the first picture faded out, with changed pixels in red.
    let mut sum = 0.0;
    let mut diff = vec![0u8; width as usize * height as usize * 4];
    for (i, (p, q)) in a.as_raw().chunks_exact(4).zip(b.as_raw().chunks_exact(4)).enumerate() {
        let mut changed = false;
        for c in 0..3 {
            let d = f64::from(p[c]) - f64::from(q[c]);
            sum += d * d;
            if d.abs() > 8.0 {
                changed = true;
            }
        }
        let faded = (255.0 - (255.0 - (f64::from(p[0]) + f64::from(p[1]) + f64::from(p[2])) / 3.0) * 0.2) as u8;
        let color = if changed { [230, 30, 30, 255] } else { [faded, faded, faded, 255] };
        diff[i * 4..i * 4 + 4].copy_from_slice(&color);
    }
    let difference = round_to((sum / (f64::from(width) * f64::from(height) * 3.0)).sqrt() / 255.0, 4);

    // Panels are shown at most 480 pixels wide.
    let panel_width = js_round(f64::from(width) * (480.0 / f64::from(width)).min(1.0)) as u32;
    let diff = RgbaImage::from_raw(width, height, diff).context("Could not make the differences panel.")?;
    let panels = [tile_of(&a, panel_width, "first".into()), tile_of(&b, panel_width, "second".into()), tile_of(&diff, panel_width, "differences".into())];
    board(&panels, 3, output, None)?;
    Ok(Comparison { difference, same: difference < 0.01 })
}

// ---------- Colors ----------

/// A main color and how much of the picture it covers (0..1).
#[derive(Debug, Clone, PartialEq, Serialize)]
struct ColorShare {
    hex: String,
    share: f64,
}

// The main colors of a picture or video, biggest share first.
fn palette(input: &str, count: usize) -> Result<Vec<ColorShare>> {
    require_file(input)?;
    // The pixels to read: a small copy of the picture, or 6 frames from across a video.
    let mut pixels: Vec<Vec<u8>> = Vec::new();
    if is_picture(input) {
        let picture = open_picture(input)?;
        let (w, h) = (f64::from(picture.width()), f64::from(picture.height()));
        // At most 200 pixels a side (never bigger); see-through edges don't pick up the color of invisible pixels.
        let scale = (200.0 / w).min(200.0 / h).min(1.0);
        let size = (js_round(w * scale).max(1.0) as u32, js_round(h * scale).max(1.0) as u32);
        let small = if size == picture.dimensions() { picture } else { crate::areas::picture::scale_picture(&picture, size.0, size.1) };
        pixels.push(small.into_raw());
    } else {
        let details = require_video(input)?;
        let last = last_frame_time(input, &details);
        let times: Vec<f64> = (0..6).map(|n| ((f64::from(n) + 0.5) * last / 6.0).min(last)).collect();
        pixels = grab_frames(input, &times, 160)?.into_iter().flatten().map(|f| f.pixels).collect();
    }
    // See-through pixels have no color to count (a cutout's empty background is not "black").
    let points: Vec<[f64; 3]> =
        pixels.iter().flat_map(|b| b.chunks_exact(4).filter(|p| p[3] >= 128).map(|p| [f64::from(p[0]), f64::from(p[1]), f64::from(p[2])])).collect();
    if points.is_empty() {
        bail!("There are no pixels to read the colors of (the picture is see-through).");
    }

    // k-means: start from colors far apart from each other, then move each to the average of its pixels.
    let distance = |a: &[f64; 3], b: &[f64; 3]| ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt();
    let mut centres = vec![points[0]];
    while centres.len() < count {
        let mut far = points[0];
        let mut best = -1.0;
        for p in &points {
            let d = centres.iter().map(|c| distance(c, p)).fold(f64::INFINITY, f64::min);
            if d > best {
                best = d;
                far = *p;
            }
        }
        if best < 1.0 {
            break; // fewer different colors than asked for
        }
        centres.push(far);
    }
    let mut sizes = vec![0usize; centres.len()];
    for _ in 0..10 {
        let mut sums = vec![[0.0; 3]; centres.len()];
        sizes = vec![0; centres.len()];
        for p in &points {
            let mut nearest = 0;
            for c in 1..centres.len() {
                if distance(&centres[c], p) < distance(&centres[nearest], p) {
                    nearest = c;
                }
            }
            sizes[nearest] += 1;
            for k in 0..3 {
                sums[nearest][k] += p[k];
            }
        }
        for n in 0..centres.len() {
            if sizes[n] > 0 {
                centres[n] = sums[n].map(|s| s / sizes[n] as f64);
            }
        }
    }
    // Merge colors that look the same (soft edges make near-copies) into the bigger one.
    let mut merged: Vec<([f64; 3], usize)> = Vec::new();
    for (n, c) in centres.iter().enumerate() {
        if sizes[n] == 0 {
            continue;
        }
        match merged.iter_mut().find(|(color, _)| distance(color, c) < 20.0) {
            Some(same) => same.1 += sizes[n],
            None => merged.push((*c, sizes[n])),
        }
    }
    merged.sort_by_key(|m| std::cmp::Reverse(m.1));
    let hex = |c: &[f64; 3]| format!("#{:02X}{:02X}{:02X}", js_round(c[0]) as u8, js_round(c[1]) as u8, js_round(c[2]) as u8);
    Ok(merged.iter().map(|(color, pixels)| ColorShare { hex: hex(color), share: round_to(*pixels as f64 / points.len() as f64, 3) }).collect())
}

/// The main colors of a picture or video, biggest share first, as hex codes (and a swatch picture). Answers { colors, swatch? }.
/// Useful to match text, titles and brand colors to the footage.
pub fn colors(input: &str, count: usize, swatch: Option<&str>) -> Result<Answer> {
    if !(1..=32).contains(&count) {
        bail!("--count must be between 1 and 32.");
    }
    let palette = palette(input, count)?;
    if let Some(swatch) = swatch {
        let mut tiles = Vec::new();
        for c in &palette {
            let [r, g, b, _] = color_rgba(&c.hex)?;
            let pixels = [r, g, b, 255].repeat(160 * 120);
            tiles.push(Tile { pixels, width: 160, height: 120, label: format!("{}  {}%", c.hex, js_round(c.share * 100.0)) });
        }
        board(&tiles, tiles.len(), swatch, None)?;
    }
    let mut result = json!({ "colors": palette });
    if let Some(swatch) = swatch {
        result["swatch"] = json!(swatch);
    }
    answer(result)
}

// ---------- Model inputs ----------

// RGB pixels (what the models want) from RGBA pixels.
fn rgb_from(rgba: &[u8]) -> Vec<u8> {
    rgba.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect()
}

// Resize RGB pixels the way Transformers.js does for bilinear and bicubic (sharp's affine): every new pixel is read
// from its point in the original (x * scale, measured from pixel corners like libvips), with no smoothing first.
// Values stay whole numbers 0..255, as in a picture.
fn resample(rgb: &[u8], width: u32, height: u32, to_width: u32, to_height: u32, cubic: bool) -> Vec<u8> {
    let (w, h) = (width as isize, height as isize);
    let at = |x: isize, y: isize, c: usize| f64::from(rgb[(y.clamp(0, h - 1) * w + x.clamp(0, w - 1)) as usize * 3 + c]);
    let (sx, sy) = (f64::from(width) / f64::from(to_width), f64::from(height) / f64::from(to_height));
    let mut out = Vec::with_capacity(to_width as usize * to_height as usize * 3);
    for oy in 0..to_height {
        let fy = f64::from(oy) * sy;
        let (y0, ty) = (fy.floor(), fy - fy.floor());
        for ox in 0..to_width {
            let fx = f64::from(ox) * sx;
            let (x0, tx) = (fx.floor(), fx - fx.floor());
            let (x0, y0i) = (x0 as isize, y0 as isize);
            for c in 0..3 {
                let value = if cubic {
                    let mut sum = 0.0;
                    for j in -1..=2isize {
                        let wy = cubic_weight(ty - j as f64);
                        for i in -1..=2isize {
                            sum += cubic_weight(tx - i as f64) * wy * at(x0 + i, y0i + j, c);
                        }
                    }
                    sum
                } else {
                    let top = at(x0, y0i, c) * (1.0 - tx) + at(x0 + 1, y0i, c) * tx;
                    let bottom = at(x0, y0i + 1, c) * (1.0 - tx) + at(x0 + 1, y0i + 1, c) * tx;
                    top * (1.0 - ty) + bottom * ty
                };
                out.push(js_round(value).clamp(0.0, 255.0) as u8);
            }
        }
    }
    out
}

// Catmull-Rom, the bicubic of libvips.
fn cubic_weight(t: f64) -> f64 {
    let t = t.abs();
    if t <= 1.0 {
        (1.5 * t - 2.5) * t * t + 1.0
    } else if t < 2.0 {
        ((-0.5 * t + 2.5) * t - 4.0) * t + 2.0
    } else {
        0.0
    }
}

// RGB pixels as a model reads them: value / 255, then (value - mean) / std, as a red, a green and a blue plane.
fn planes(rgb: &[u8], mean: [f64; 3], std: [f64; 3]) -> Vec<f32> {
    const RESCALE: f64 = 0.003_921_568_627_450_98; // 1 / 255, as the models' preprocessor_config.json says
    let count = rgb.len() / 3;
    let mut out = vec![0f32; rgb.len()];
    for i in 0..count {
        for c in 0..3 {
            out[c * count + i] = ((f64::from(rgb[i * 3 + c]) * RESCALE - mean[c]) / std[c]) as f32;
        }
    }
    out
}

// The values of one output as numbers, with its shape.
fn output_numbers(outputs: &ort::session::SessionOutputs, name: &str) -> Result<(Vec<usize>, Vec<f32>)> {
    let value = outputs.get(name).with_context(|| format!("The model gave no \"{name}\"."))?;
    let (shape, data) = value.try_extract_tensor::<f32>()?;
    Ok((shape.iter().map(|&d| d as usize).collect(), data.to_vec()))
}

// A tokenizer from a model's tokenizer.json.
fn load_tokenizer(name: &str) -> Result<Arc<tokenizers::Tokenizer>> {
    let file = require_model(name)?.join("tokenizer.json");
    load_model(&format!("tokenizer:{name}"), || {
        let mut tokenizer = tokenizers::Tokenizer::from_file(&file).map_err(|e| anyhow!("Could not load {}: {e}", file.display()))?;
        if name == "vision" {
            // SigLIP 2 was trained on text padded (and cut) to 64 tokens.
            tokenizer.with_padding(Some(tokenizers::PaddingParams {
                strategy: tokenizers::PaddingStrategy::Fixed(64),
                pad_id: 0,
                pad_token: "<pad>".into(),
                ..Default::default()
            }));
            tokenizer
                .with_truncation(Some(tokenizers::TruncationParams { max_length: 64, ..Default::default() }))
                .map_err(|e| anyhow!("{e}"))?;
        }
        Ok(tokenizer)
    })
}

// Text as token numbers (with the model's special tokens).
fn token_ids(tokenizer: &tokenizers::Tokenizer, text: &str) -> Result<Vec<i64>> {
    let encoding = tokenizer.encode(text, true).map_err(|e| anyhow!("Could not read the text: {e}"))?;
    Ok(encoding.get_ids().iter().map(|&id| i64::from(id)).collect())
}

// ---------- Meaning (SigLIP 2) ----------
// Pictures and words become vectors (lists of 768 numbers); a picture and a description that mean
// the same thing point the same way. score = sigmoid(similarity * SCALE + BIAS), SigLIP 2's own trained values.
const SIGLIP_SCALE: f64 = 112.6689;
const SIGLIP_BIAS: f64 = -16.7717;

// Pictures that could not be read: (number in the list, why).
type Failed = Vec<(usize, String)>;

// SigLIP vectors of the pictures that can be read; the others get an empty vector and are listed with their error.
// With cache_file, vectors are saved (only when every picture was read) and reused when the same pictures are searched again.
fn picture_vectors(pictures: &[String], cache_file: Option<&str>) -> Result<(Vec<Vec<f32>>, Failed)> {
    let names: Vec<String> = pictures.iter().map(|p| base_name(p)).collect();
    if let Some(cache) = cache_file
        && let Some(saved) = fs::read(cache).ok().and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok()) // a broken cache is made again
        && saved["names"] == json!(names)
        && let (Some(size), Some(text)) = (saved["size"].as_u64().filter(|s| *s > 0), saved["vectors"].as_str())
        && let Ok(bytes) = BASE64_STANDARD.decode(text)
    {
        let all: Vec<f32> = bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
        if all.len() == names.len() * size as usize {
            return Ok((all.chunks(size as usize).map(<[f32]>::to_vec).collect(), Vec::new()));
        }
    }
    require_model("vision")?;
    let model = onnx_model("vision", "onnx/vision_model.onnx")?;
    let mut vectors: Vec<Vec<f32>> = vec![Vec::new(); pictures.len()];
    let mut failed = Vec::new();
    for (b, batch) in pictures.chunks(16).enumerate() {
        // SigLIP looks at 224x224 pictures (bilinear), values -1..1.
        let mut data = Vec::new();
        let mut read = Vec::new(); // the numbers of the pictures in this batch that could be read
        for (k, picture) in batch.iter().enumerate() {
            let n = b * 16 + k;
            match open_picture(picture) {
                Ok(picture) => {
                    let small = resample(&rgb_from(picture.as_raw()), picture.width(), picture.height(), 224, 224, false);
                    data.extend(planes(&small, [0.5; 3], [0.5; 3]));
                    read.push(n);
                }
                Err(error) => failed.push((n, error.to_string().lines().next().unwrap_or("").to_string())),
            }
        }
        if read.is_empty() {
            continue;
        }
        let mut session = lock(&model);
        let outputs = session.run(ort::inputs!["pixel_values" => Tensor::from_array(([read.len(), 3, 224, 224], data))?])?;
        let (shape, pooled) = output_numbers(&outputs, "pooler_output")?;
        let size = shape[1];
        for (k, n) in read.into_iter().enumerate() {
            vectors[n] = unit(&pooled[k * size..(k + 1) * size]);
        }
    }
    if let Some(cache) = cache_file
        && failed.is_empty()
        && let Some(first) = vectors.first()
    {
        let bytes: Vec<u8> = vectors.iter().flatten().flat_map(|v| v.to_le_bytes()).collect();
        fs::write(cache, json_text(&json!({ "names": names, "size": first.len(), "vectors": BASE64_STANDARD.encode(&bytes) })))?;
    }
    Ok((vectors, failed))
}

/// The SigLIP vector of a description. SigLIP 2 was trained on lowercase text padded to 64 tokens.
pub fn words_vector(text: &str) -> Result<Vec<f32>> {
    let tokenizer = load_tokenizer("vision")?;
    let ids = token_ids(&tokenizer, &text.to_lowercase())?;
    let model = onnx_model("vision", "onnx/text_model_quantized.onnx")?;
    let mut session = lock(&model);
    let outputs = session.run(ort::inputs!["input_ids" => Tensor::from_array(([1, ids.len()], ids))?])?;
    Ok(unit(&output_numbers(&outputs, "pooler_output")?.1))
}

/// How well a picture fits a description, 0..1.
pub fn match_score(picture: &[f32], words: &[f32]) -> f64 {
    let similarity: f64 = picture.iter().zip(words).map(|(p, w)| f64::from(*p) * f64::from(*w)).sum();
    1.0 / (1.0 + (-(similarity * SIGLIP_SCALE + SIGLIP_BIAS)).exp())
}

/// A search result: a file, and the time (pictures in a video) or range, with its score.
/// time: the best frame; start / end: the whole moment that matches (videos only).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Match {
    pub file: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end: Option<f64>,
    pub score: f64,
}

/// Options for `find`. Defaults: top 5, every 1 second.
#[derive(Debug, Clone, Default)]
pub struct FindOptions {
    pub top: Option<usize>,
    pub every: Option<f64>,
    pub sheet: Option<String>,
}

// The first 16 hex digits of a text's SHA-256 (cache names).
fn short_hash(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))[..16].to_string()
}

// A path made absolute (Node's resolve).
fn resolve(path: &str) -> String {
    std::path::absolute(path).map(path_string).unwrap_or_else(|_| path.to_string())
}

// When a file was last changed, in milliseconds (Node's mtimeMs).
fn modified_ms(path: &str) -> f64 {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as f64 * 1000.0 + f64::from(d.subsec_nanos()) / 1e6)
        .unwrap_or(0.0)
}

// One picture on disk to search: a picture file, or one frame of a video.
struct Candidate {
    picture: String,
    file: String,
    time: Option<f64>,
}

/// Search a video, a picture or a folder by meaning: "a dog on a beach", "close-up of hands typing" (vision model).
/// Videos are sampled every `every` seconds. Frames and their vectors are cached in .joedit-cache/ next to the input,
/// so the next search is fast. Answers { query, searched, matches, sheet? }.
pub fn find(input: &str, query: &str, options: &FindOptions) -> Result<Answer> {
    require_file(input)?;
    if query.trim().is_empty() {
        bail!("Describe what to find with --query, e.g. --query \"a red car\".");
    }
    let (top, every) = (options.top.unwrap_or(5), options.every.unwrap_or(1.0));
    let is_folder = Path::new(input).is_dir();
    let files: Vec<String> = if is_folder {
        let mut names: Vec<String> = fs::read_dir(input)?.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| is_picture(n) || is_video(n)).collect();
        names.sort();
        names.iter().map(|n| file_in(input, n)).collect()
    } else {
        vec![input.to_string()]
    };
    if files.is_empty() {
        bail!("No pictures or videos in this folder.");
    }
    let cache_root = if is_folder { Path::new(input).to_path_buf() } else { Path::new(input).parent().unwrap_or(Path::new("")).to_path_buf() }.join(".joedit-cache").join("find");

    // A file that cannot be read (broken, half-copied) is skipped and listed; the rest are still searched.
    let mut candidates: Vec<Candidate> = Vec::new();
    let mut skipped: Vec<Value> = Vec::new();
    for file in &files {
        if is_picture(file) {
            candidates.push(Candidate { picture: file.clone(), file: file.clone(), time: None });
            continue;
        }
        match video_candidates(file, every, &cache_root) {
            Ok(found) => candidates.extend(found),
            Err(error) if is_folder => skipped.push(json!({ "file": file, "error": error.to_string().lines().next().unwrap_or("") })),
            Err(error) => return Err(error),
        }
    }

    fs::create_dir_all(&cache_root)?;
    let key = short_hash(&candidates.iter().map(|c| resolve(&c.picture)).collect::<Vec<_>>().join("|"));
    let pictures: Vec<String> = candidates.iter().map(|c| c.picture.clone()).collect();
    let (vectors, failed) = picture_vectors(&pictures, Some(&file_in(&cache_root, &format!("{key}.json"))))?;
    if !is_folder && let Some((_, error)) = failed.first() {
        bail!("{error}");
    }
    for (n, error) in &failed {
        skipped.push(json!({ "file": candidates[*n].file, "error": error }));
    }
    let words = words_vector(query)?;
    // A picture that could not be read scores -1, so it is never a match.
    let scores: Vec<f64> = vectors.iter().map(|v| if v.is_empty() { -1.0 } else { match_score(v, &words) }).collect();
    let searched = scores.iter().filter(|s| **s >= 0.0).count();
    if searched == 0 && !skipped.is_empty() {
        bail!("None of the files could be read: {}", json_text(&skipped));
    }

    // Best first. For a video, a match grows into a moment (start - end) over the neighbouring frames
    // that also match well, and frames inside a moment already found are skipped.
    // Matches far weaker than the best one (under a tenth of its score) are left out.
    let best = scores.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let mut order: Vec<usize> = (0..candidates.len()).collect();
    order.sort_by(|&a, &b| scores[b].total_cmp(&scores[a]));
    let mut chosen: Vec<(usize, Option<(f64, f64)>)> = Vec::new();
    for n in order {
        if chosen.len() == top || scores[n] < best * 0.1 {
            break;
        }
        let candidate = &candidates[n];
        let Some(time) = candidate.time else {
            chosen.push((n, None));
            continue;
        };
        if chosen.iter().any(|(m, span)| candidates[*m].file == candidate.file && span.is_some_and(|(start, end)| time >= start && time <= end)) {
            continue;
        }
        let same_moment = |m: usize| candidates[m].file == candidate.file && scores[m] >= scores[n] * 0.5;
        let (mut first, mut last) = (n, n);
        while first > 0 && same_moment(first - 1) {
            first -= 1;
        }
        while last + 1 < candidates.len() && same_moment(last + 1) {
            last += 1;
        }
        let start = round((candidates[first].time.unwrap_or(0.0) - every / 2.0).max(0.0));
        let end = round(candidates[last].time.unwrap_or(0.0) + every / 2.0);
        chosen.push((n, Some((start, end))));
    }
    let matches: Vec<Match> = chosen
        .iter()
        .map(|&(n, span)| Match {
            file: candidates[n].file.clone(),
            time: candidates[n].time,
            start: span.map(|s| s.0),
            end: span.map(|s| s.1),
            score: round_to(scores[n], 4),
        })
        .collect();

    // Optional picture of the matches, best first, labelled with the file, time and score.
    if let Some(sheet) = &options.sheet
        && !chosen.is_empty()
    {
        let mut tiles = Vec::new();
        for &(n, span) in &chosen {
            let moment = span.map(|(start, end)| format!(" {}-{}", format_time(start), format_time(end))).unwrap_or_default();
            let label = format!("{}{moment}  {}", base_name(&candidates[n].file), round_to(scores[n], 3));
            tiles.push(picture_tile(&candidates[n].picture, 320, label)?);
        }
        board(&tiles, chosen.len().min(5), sheet, Some(query))?;
    }
    let mut result = json!({ "query": query, "searched": searched, "matches": matches });
    if let Some(sheet) = &options.sheet {
        result["sheet"] = json!(sheet);
    }
    if searched == 1 {
        result["note"] = json!("Only one picture was searched: a score only means something compared with other pictures' scores for the same words.");
    }
    if !skipped.is_empty() {
        result["skipped"] = json!(skipped);
    }
    answer(result)
}

// The frames of a video to search: one small frame from the middle of every `every` seconds, cached in
// .joedit-cache/find (made again when the video changes).
fn video_candidates(file: &str, every: f64, cache_root: &Path) -> Result<Vec<Candidate>> {
    let length = video::info(file)?.duration;
    let folder = cache_root.join(short_hash(&format!("{}|{}|{every}", resolve(file), modified_ms(file))));
    if !folder.join("done").exists() {
        fs::create_dir_all(&folder)?;
        ffmpeg(&strings!["-i", file, "-vf", format!("fps=1/{every},scale=384:-2"), "-q:v", "3", file_in(&folder, "%05d.jpg")])?;
        fs::write(folder.join("done"), "")?;
    }
    let mut frames: Vec<String> = fs::read_dir(&folder)?.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.ends_with(".jpg")).collect();
    frames.sort();
    let mut candidates = Vec::new();
    for (n, name) in frames.iter().enumerate() {
        let time = round((n as f64 + 0.5) * every);
        if time < length {
            candidates.push(Candidate { picture: file_in(&folder, name), file: file.to_string(), time: Some(time) });
        }
    }
    Ok(candidates)
}

// ---------- Things and faces ----------

/// A thing found in a picture: its label, how sure (0..1) and its box in pixels of the original picture or video
/// (x, y = top-left corner).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Thing {
    pub label: String,
    pub score: f64,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// The 80 kinds of things the objects model knows ("person", "car", "dog", "cup" ...).
pub fn object_labels() -> Result<Vec<String>> {
    let config = require_model("objects")?.join("config.json");
    let labels = load_model("objects:labels", || {
        let config = read_json(&path_string(&config))?;
        let names = config["id2label"].as_object().context("The objects model's config.json has no labels.")?;
        let mut labels: Vec<(u64, String)> = names.iter().map(|(id, name)| (id.parse().unwrap_or(0), name.as_str().unwrap_or("").to_string())).collect();
        labels.sort_by_key(|(id, _)| *id);
        Ok(labels.into_iter().map(|(_, name)| plain_label(&name)).collect::<Vec<String>>())
    })?;
    Ok(labels.as_ref().clone())
}

// Things in a picture (RGB pixels), at least `min` sure, with D-FINE. what: only these kinds.
fn detect_objects(rgb: &[u8], width: u32, height: u32, min: f64, what: Option<&[String]>) -> Result<Vec<Thing>> {
    let labels = object_labels()?;
    let model = onnx_model("objects", "onnx/model.onnx")?;
    // D-FINE looks at a 640x640 picture (bilinear), values 0..1.
    let data = planes(&resample(rgb, width, height, 640, 640, false), [0.0; 3], [1.0; 3]);
    let mut session = lock(&model);
    let outputs = session.run(ort::inputs!["pixel_values" => Tensor::from_array(([1usize, 3, 640, 640], data))?])?;
    let (shape, logits) = output_numbers(&outputs, "logits")?;
    let (_, boxes) = output_numbers(&outputs, "pred_boxes")?;
    let (queries, classes) = (shape[1], shape[2]);
    let (w, h) = (f64::from(width), f64::from(height));
    let mut things = Vec::new();
    // Each query guesses one thing: its most likely kind (softmax) and a box (centre and size, 0..1).
    for q in 0..queries {
        let scores = &logits[q * classes..(q + 1) * classes];
        let mut best = 0;
        for (k, s) in scores.iter().enumerate() {
            if *s > scores[best] {
                best = k;
            }
        }
        if best == classes - 1 {
            continue; // Transformers.js takes the last kind as "background" and skips it
        }
        let top = f64::from(scores[best]);
        let score = 1.0 / scores.iter().map(|s| (f64::from(*s) - top).exp()).sum::<f64>();
        if score < min {
            continue;
        }
        let label = labels.get(best).cloned().unwrap_or_default();
        if what.is_some_and(|what| !what.iter().any(|w| plain_label(w) == label)) {
            continue;
        }
        let b = &boxes[q * 4..q * 4 + 4];
        let (cx, cy, bw, bh) = (f64::from(b[0]), f64::from(b[1]), f64::from(b[2]), f64::from(b[3]));
        let whole = |v: f64| f64::from(v as i32); // Transformers.js keeps whole pixels
        let (x0, y0) = (whole((cx - bw / 2.0) * w), whole((cy - bh / 2.0) * h));
        let (x1, y1) = (whole((cx + bw / 2.0) * w), whole((cy + bh / 2.0) * h));
        things.push(Thing { label, score: round_to(score, 3), x: round_to(x0, 1), y: round_to(y0, 1), width: round_to(x1 - x0, 1), height: round_to(y1 - y0, 1) });
    }
    Ok(things)
}

// How much two boxes overlap: 0 = not at all, 1 = the same box.
fn overlap(a: &Thing, b: &Thing) -> f64 {
    let w = ((a.x + a.width).min(b.x + b.width) - a.x.max(b.x)).max(0.0);
    let h = ((a.y + a.height).min(b.y + b.height) - a.y.max(b.y)).max(0.0);
    let shared = w * h;
    let union = a.width * a.height + b.width * b.height - shared;
    shared / if union == 0.0 { 1.0 } else { union }
}

// Faces in a picture (RGB pixels), with YuNet (OpenCV's face finder). min: how sure, 0..1.
fn detect_faces(rgb: &[u8], width: u32, height: u32, min: f64) -> Result<Vec<Thing>> {
    const SIZE: usize = 640;
    let model = onnx_model("faces", "face_detection_yunet_2023mar.onnx")?;
    // YuNet looks at a 640x640 picture: scale ours to fit in the top-left corner. It wants B, G, R planes, 0..255.
    let scale = (SIZE as f64 / f64::from(width)).min(SIZE as f64 / f64::from(height));
    let w = (js_round(f64::from(width) * scale).max(1.0) as usize).min(SIZE);
    let h = (js_round(f64::from(height) * scale).max(1.0) as usize).min(SIZE);
    let picture = image::RgbImage::from_raw(width, height, rgb.to_vec()).context("Wrong pixel count for the faces model.")?;
    let small = if (w as u32, h as u32) == (width, height) { picture } else { image::imageops::resize(&picture, w as u32, h as u32, FilterType::Lanczos3) };
    let small = small.as_raw();
    let mut data = vec![0f32; 3 * SIZE * SIZE];
    for y in 0..h {
        for x in 0..w {
            let from = (y * w + x) * 3;
            let to = y * SIZE + x;
            data[to] = f32::from(small[from + 2]);
            data[SIZE * SIZE + to] = f32::from(small[from + 1]);
            data[2 * SIZE * SIZE + to] = f32::from(small[from]);
        }
    }
    let mut session = lock(&model);
    let outputs = session.run(ort::inputs!["input" => Tensor::from_array(([1usize, 3, SIZE, SIZE], data))?])?;
    // Every cell of three grids (8, 16 and 32 pixels apart) guesses one face: how sure, and its box.
    let mut faces: Vec<Thing> = Vec::new();
    for step in [8usize, 16, 32] {
        let columns = SIZE / step;
        let sure = output_numbers(&outputs, &format!("cls_{step}"))?.1;
        let there = output_numbers(&outputs, &format!("obj_{step}"))?.1;
        let boxes = output_numbers(&outputs, &format!("bbox_{step}"))?.1;
        for cell in 0..sure.len() {
            let score = (f64::from(sure[cell]).clamp(0.0, 1.0) * f64::from(there[cell]).clamp(0.0, 1.0)).sqrt();
            if score < min {
                continue;
            }
            let step = step as f64;
            let cx = ((cell % columns) as f64 + f64::from(boxes[cell * 4])) * step;
            let cy = ((cell / columns) as f64 + f64::from(boxes[cell * 4 + 1])) * step;
            let bw = f64::from(boxes[cell * 4 + 2]).exp() * step;
            let bh = f64::from(boxes[cell * 4 + 3]).exp() * step;
            faces.push(Thing {
                label: "face".into(),
                score: round_to(score, 3),
                x: round_to((cx - bw / 2.0) / scale, 1),
                y: round_to((cy - bh / 2.0) / scale, 1),
                width: round_to(bw / scale, 1),
                height: round_to(bh / scale, 1),
            });
        }
    }
    // Many cells see the same face: keep the surest box and drop the ones that overlap it.
    faces.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut kept: Vec<Thing> = Vec::new();
    for face in faces {
        if kept.iter().all(|k| overlap(k, &face) < 0.3) {
            kept.push(face);
        }
    }
    Ok(kept)
}

// Things or faces in RGB pixels. what: "face", or kinds of things (empty = all).
fn detect(rgb: &[u8], width: u32, height: u32, what: &[String], min: Option<f64>) -> Result<Vec<Thing>> {
    if what.iter().any(|w| w == "face") {
        return detect_faces(rgb, width, height, min.unwrap_or(0.6));
    }
    detect_objects(rgb, width, height, min.unwrap_or(0.5), (!what.is_empty()).then_some(what))
}

// The model's old-style COCO names ("diningtable", "tvmonitor") as people write them ("dining table", "tv").
// The old names still work in --what.
fn plain_label(name: &str) -> String {
    const NAMES: &[(&str, &str)] =
        &[("diningtable", "dining table"), ("pottedplant", "potted plant"), ("tvmonitor", "tv"), ("motorbike", "motorcycle"), ("aeroplane", "airplane"), ("sofa", "couch")];
    NAMES.iter().find(|(old, _)| *old == name).map_or(name, |(_, new)| new).to_string()
}

// Check that every name in --what is something the models know.
fn check_what(what: &[String]) -> Result<()> {
    if what.iter().any(|w| w == "face") {
        if what.len() > 1 {
            bail!("Look for faces on their own: --what face");
        }
        return Ok(());
    }
    let known = object_labels()?;
    for name in what {
        if !known.contains(&plain_label(name)) {
            bail!("\"{name}\" is not something the objects model knows. It knows: face, {}", known.join(", "));
        }
    }
    Ok(())
}

// Draw labelled boxes on a canvas `canvas_width` wide. scale: canvas pixels per original pixel. show_score: add "87%".
fn draw_things(canvas: &Canvas, (canvas_width, canvas_height): (f64, f64), things: &[Thing], scale: f64, show_score: bool) -> Result<()> {
    const COLORS: [&str; 5] = ["#FFD400", "#00E5FF", "#FF4FD8", "#7CFF4F", "#FF8A00"];
    let mut kinds: Vec<&str> = Vec::new();
    for thing in things {
        if !kinds.contains(&thing.label.as_str()) {
            kinds.push(&thing.label);
        }
    }
    let color_of = |thing: &Thing| COLORS[kinds.iter().position(|k| *k == thing.label).unwrap_or(0) % COLORS.len()];
    for thing in things {
        let mut paint = Paint::default();
        paint.set_anti_alias(true).set_style(PaintStyle::Stroke).set_stroke_width((canvas_width / 300.0).max(2.0) as f32).set_color(parse_color(color_of(thing))?);
        canvas.draw_rect(Rect::from_xywh((thing.x * scale) as f32, (thing.y * scale) as f32, (thing.width * scale) as f32, (thing.height * scale) as f32), &paint);
    }
    // Labels go on top of all the boxes. One that would cover another label moves down until it is clear,
    // so busy scenes stay readable.
    let mut placed: Vec<(f64, f64, f64, f64)> = Vec::new();
    for thing in things {
        let color = color_of(thing);
        let size = js_round(canvas_width / 45.0).max(11.0);
        let label = if show_score { format!("{} {}%", thing.label, js_round(thing.score * 100.0)) } else { thing.label.clone() };
        let style = TextStyle {
            size: Some(size),
            weight: Some(Weight::Number(700.0)),
            color: Some("#000".into()),
            box_color: Some(color.into()),
            padding: Some(3.0),
            ..Default::default()
        };
        let block = measure_text(&label, &style);
        let x = thing.x * scale;
        let mut y = (thing.y * scale - size - 6.0).max(0.0);
        let covers = |y: f64, placed: &[(f64, f64, f64, f64)]| {
            placed.iter().any(|&(px, py, pw, ph)| x < px + pw && px < x + block.width && y < py + ph && py < y + block.height)
        };
        for _ in 0..16 {
            if !covers(y, &placed) {
                break;
            }
            y += block.height + 2.0;
        }
        // Always inside the picture (a label pushed past the bottom or right edge comes back in).
        let x = x.min(canvas_width - block.width).max(0.0);
        let y = y.min(canvas_height - block.height).max(0.0);
        placed.push((x, y, block.width, block.height));
        draw_text(canvas, &label, x, y, &style)?;
    }
    Ok(())
}

// Frames of a video every `every` seconds, scaled to at most 640 wide (enough for the models),
// each with how many video pixels one frame pixel is. Decoded ahead on another thread while the models look.
fn sample_frames(input: &str, every: f64) -> Result<impl Iterator<Item = Result<(Frame, f64)>>> {
    let details = require_video(input)?;
    let reader = read_frames(input, &FrameOptions { fps: Some(1.0 / every), width: Some(frame_width(&details, details.width.min(640))), ..Default::default() })?.ahead(2);
    Ok(reader.map(move |frame| {
        frame.map(|mut frame| {
            frame.time = round_to(frame.time, 3);
            let scale = f64::from(details.width) / f64::from(frame.width);
            (frame, scale)
        })
    }))
}

// The same box measured in the original video's pixels.
fn scale_thing(thing: &Thing, scale: f64) -> Thing {
    Thing {
        x: round_to(thing.x * scale, 1),
        y: round_to(thing.y * scale, 1),
        width: round_to(thing.width * scale, 1),
        height: round_to(thing.height * scale, 1),
        ..thing.clone()
    }
}

// A drawing of things on RGBA pixels, as a picture.
fn drawn_picture(pixels: &[u8], width: u32, height: u32, things: &[Thing], scale: f64, show_score: bool) -> Result<RgbaImage> {
    let mut surface = surface_from_pixels(pixels, width, height)?;
    draw_things(surface.canvas(), (f64::from(width), f64::from(height)), things, scale, show_score)?;
    RgbaImage::from_raw(width, height, surface_pixels(&mut surface)).context("Could not read the drawing.")
}

/// Options for `objects` and `faces`. what: only these labels. min: how sure (0..1). draw: save boxes on a picture.
#[derive(Debug, Clone, Default)]
pub struct ObjectsOptions {
    pub what: Option<Vec<String>>,
    pub min: Option<f64>,
    pub every: Option<f64>,
    pub draw: Option<String>,
}

/// Find things (or faces) in a picture or a video.
/// Picture: every thing with its box. Answers { count, things, draw? }.
/// Video: when each kind is seen (moments), how many at most, checked every `every` seconds. Answers { every, checked, seen, draw? }.
/// draw: a picture with the boxes drawn on (for a video, a sheet of up to 12 frames where something was found).
pub fn objects(input: &str, options: &ObjectsOptions) -> Result<Answer> {
    require_file(input)?;
    let what = options.what.clone().unwrap_or_default();
    check_what(&what)?;
    if is_picture(input) {
        let picture = open_picture(input)?;
        let (width, height) = picture.dimensions();
        let things = detect(&rgb_from(picture.as_raw()), width, height, &what, options.min)?;
        let mut result = json!({ "count": things.len(), "things": things });
        if let Some(draw) = &options.draw {
            save_picture(&drawn_picture(picture.as_raw(), width, height, &things, 1.0, true)?, draw, 0)?;
            result["draw"] = json!(draw);
        }
        return answer(result);
    }
    let every = options.every.unwrap_or(1.0);
    let mut frames: Vec<Seen> = Vec::new();
    let mut drawn: Vec<Tile> = Vec::new(); // frames with their boxes drawn on (only with draw)
    for frame in sample_frames(input, every)? {
        let (frame, scale) = frame?;
        let found = detect(&rgb_from(&frame.pixels), frame.width, frame.height, &what, options.min)?;
        if options.draw.is_some() && !found.is_empty() {
            let picture = drawn_picture(&frame.pixels, frame.width, frame.height, &found, 1.0, true)?;
            drawn.push(tile_of(&picture, 320, format!("{}  {} found", format_time(frame.time), found.len())));
        }
        frames.push(Seen { time: frame.time, things: found.iter().map(|t| scale_thing(t, scale)).collect() });
    }
    // Moments: when each kind is in view (gaps shorter than 1.5 checks are joined).
    let mut labels: Vec<String> = frames.iter().flat_map(|f| f.things.iter().map(|t| t.label.clone())).collect();
    labels.sort();
    labels.dedup();
    let mut seen = Vec::new();
    for label in labels {
        let mut moments: Vec<[f64; 2]> = Vec::new();
        let mut most = 0;
        for frame in &frames {
            let count = frame.things.iter().filter(|t| t.label == label).count();
            most = most.max(count);
            if count == 0 {
                continue;
            }
            match moments.last_mut() {
                Some(last) if frame.time - last[1] <= every * 1.5 => last[1] = round(frame.time + every),
                _ => moments.push([frame.time, round(frame.time + every)]),
            }
        }
        seen.push(json!({ "label": label, "most": most, "moments": moments }));
    }
    if let Some(draw) = &options.draw
        && !drawn.is_empty()
    {
        // Up to 12 of the frames where something was found, spread over the video.
        let tiles: Vec<Tile> = if drawn.len() <= 12 {
            drawn
        } else {
            (0..12).map(|k| drawn[js_round(k as f64 * (drawn.len() - 1) as f64 / 11.0) as usize].clone()).collect()
        };
        let title = if what.is_empty() { "everything found".to_string() } else { what.join(", ") };
        board(&tiles, tiles.len().min(4), draw, Some(&title))?;
    }
    let mut result = json!({ "every": every, "checked": frames.len(), "seen": seen });
    if let Some(draw) = &options.draw {
        result["draw"] = json!(draw);
    }
    answer(result)
}

/// Where a tracked thing is at a moment (pixels).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TrackPoint {
    pub time: f64,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Options for `track`. Defaults: every 0.2 s.
#[derive(Debug, Clone, Default)]
pub struct TrackOptions {
    pub every: Option<f64>,
    pub min: Option<f64>,
    pub draw: Option<String>,
}

// A track point as a thing (to measure overlaps and draw it).
fn point_thing(point: &TrackPoint, label: &str) -> Thing {
    Thing { label: label.to_string(), score: 1.0, x: point.x, y: point.y, width: point.width, height: point.height }
}

// JSON indented by 1 space (JSON.stringify(value, null, 1)), whole numbers without ".0".
fn json_indent1(value: &impl Serialize) -> String {
    let value: Value = serde_json::from_str(&json_text(value)).unwrap_or(Value::Null);
    let mut out = Vec::new();
    let mut serializer = serde_json::Serializer::with_formatter(&mut out, serde_json::ser::PrettyFormatter::with_indent(b" "));
    let _ = value.serialize(&mut serializer);
    String::from_utf8(out).unwrap_or_default()
}

/// Follow one thing (the main person, the dog, a face) through a video and save where it is every `every` seconds.
/// The box path is joined across short gaps and smoothed, so it can steer crops, follow-text and blur.
/// The main thing is the one seen the longest (then the biggest). Saved as JSON: { label, width, height, every, points }.
/// Answers { label, points, start, end, coverage, others }.
pub fn track(input: &str, output: &str, what: &str, options: &TrackOptions) -> Result<Answer> {
    let every = options.every.unwrap_or(0.2);
    let details = require_video(input)?;
    let (width, height, duration) = (details.width, details.height, details.duration);
    let kinds = vec![what.to_string()];
    check_what(&kinds)?;
    // 1. Things in every checked frame, joined into paths: each box continues the path it overlaps most.
    let mut paths: Vec<Vec<TrackPoint>> = Vec::new();
    for frame in sample_frames(input, every)? {
        let (frame, scale) = frame?;
        let mut found: Vec<Thing> = detect(&rgb_from(&frame.pixels), frame.width, frame.height, &kinds, options.min)?.iter().map(|t| scale_thing(t, scale)).collect();
        found.sort_by(|a, b| b.score.total_cmp(&a.score));
        let mut used = HashSet::new();
        for thing in found {
            let mut best = None;
            let mut best_overlap = 0.1;
            for (n, path) in paths.iter().enumerate() {
                let Some(last) = path.last() else { continue };
                if used.contains(&n) || frame.time - last.time > 1.5 {
                    continue; // a path ends after 1.5 s unseen
                }
                let shared = overlap(&point_thing(last, what), &thing);
                if shared > best_overlap {
                    best = Some(n);
                    best_overlap = shared;
                }
            }
            let point = TrackPoint { time: frame.time, x: thing.x, y: thing.y, width: thing.width, height: thing.height };
            let n = match best {
                Some(n) => {
                    paths[n].push(point);
                    n
                }
                None => {
                    paths.push(vec![point]);
                    paths.len() - 1
                }
            };
            used.insert(n);
        }
    }
    if paths.is_empty() {
        bail!("No {what} was found in this video. Try --min 0.3, or look first: {CLI} look objects {}", serde_json::to_string(input)?);
    }
    let size = |p: &Vec<TrackPoint>| p.iter().map(|q| q.width * q.height).sum::<f64>() / p.len() as f64;
    paths.sort_by(|a, b| b.len().cmp(&a.len()).then(size(b).total_cmp(&size(a))));
    let main = &paths[0];

    // 2. A point at every check from the first sighting to the last (gaps filled in a straight line), then smoothed.
    let mut filled: Vec<TrackPoint> = Vec::new();
    for (n, a) in main.iter().enumerate() {
        filled.push(*a);
        let Some(b) = main.get(n + 1) else { break };
        let steps = js_round((b.time - a.time) / every) as i64;
        for k in 1..steps {
            let f = k as f64 / steps as f64;
            let mix = |p: f64, q: f64| p + (q - p) * f;
            filled.push(TrackPoint { time: round_to(a.time + k as f64 * every, 3), x: mix(a.x, b.x), y: mix(a.y, b.y), width: mix(a.width, b.width), height: mix(a.height, b.height) });
        }
    }
    let points: Vec<TrackPoint> = (0..filled.len())
        .map(|n| {
            let near = &filled[n.saturating_sub(2)..(n + 3).min(filled.len())]; // an average of 5 checks: steady, like a camera operator
            let average = |key: fn(&TrackPoint) -> f64| round_to(near.iter().map(key).sum::<f64>() / near.len() as f64, 1);
            TrackPoint { time: filled[n].time, x: average(|q| q.x), y: average(|q| q.y), width: average(|q| q.width), height: average(|q| q.height) }
        })
        .collect();
    fs::write(output, json_indent1(&json!({ "label": what, "width": width, "height": height, "every": every, "points": points })))?;

    // 3. Optional sheet: 8 frames along the track with its box drawn on.
    if let Some(draw) = &options.draw {
        let count = points.len().min(8);
        let chosen: Vec<TrackPoint> = (0..count).map(|k| points[js_round(k as f64 * (points.len() - 1) as f64 / (count.max(2) - 1) as f64) as usize]).collect();
        let tiles = frame_tiles(input, &chosen.iter().map(|p| p.time).collect::<Vec<_>>(), 320)?;
        let mut drawn = Vec::new();
        for (tile, point) in tiles.into_iter().zip(&chosen) {
            let picture = drawn_picture(&tile.pixels, tile.width, tile.height, &[point_thing(point, what)], f64::from(tile.width) / f64::from(width), true)?;
            drawn.push(Tile { pixels: picture.into_raw(), ..tile });
        }
        board(&drawn, 4, draw, Some(&format!("track: {what}")))?;
    }
    let start = points[0].time;
    let end = points[points.len() - 1].time;
    answer(json!({
        "label": what,
        "points": points.len(),
        "start": start,
        "end": end,
        "coverage": round((end - start + every) / duration.max(every)),
        "others": paths.len() - 1,
    }))
}

/// The things seen at one moment.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Seen {
    pub time: f64,
    pub things: Vec<Thing>,
}

/// The things (of these labels; "face" uses the faces model) seen every `every` seconds, with boxes in the video's own pixels.
pub fn things_over_time(input: &str, what: &[String], every: f64, min: Option<f64>) -> Result<Vec<Seen>> {
    check_what(what)?;
    let mut checks = Vec::new();
    for frame in sample_frames(input, every)? {
        let (frame, scale) = frame?;
        let found = detect(&rgb_from(&frame.pixels), frame.width, frame.height, what, min)?;
        checks.push(Seen { time: frame.time, things: found.iter().map(|t| scale_thing(t, scale)).collect() });
    }
    Ok(checks)
}

/// Find faces (objects with what = ["face"]).
/// min defaults to 0.7 (lower finds more faces, and more hands and patterns that only look like faces).
pub fn faces(input: &str, options: &ObjectsOptions) -> Result<Answer> {
    objects(input, &ObjectsOptions { what: Some(vec!["face".to_string()]), min: options.min.or(Some(0.7)), ..options.clone() })
}

// ---------- Read text (OCR, Florence-2) ----------

/// A line of text found in a picture, with its box in pixels.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextLine {
    pub text: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

// Florence-2's text decoder: 6 layers, 12 heads of 64 numbers (config.json), and its special tokens.
const DECODER_LAYERS: usize = 6;
const DECODER_HEADS: usize = 12;
const HEAD_SIZE: usize = 64;
const BOS: i64 = 0; // <s>, forced first
const EOS: i64 = 2; // </s>, the end (and the decoder's start token)
const MAX_NEW_TOKENS: usize = 512;

// Words as Florence-2's token vectors (embed_tokens.onnx): [count, 768] numbers.
fn embed_tokens(ids: &[i64]) -> Result<(usize, Vec<f32>)> {
    let model = onnx_model("read", "onnx/embed_tokens.onnx")?;
    let mut session = lock(&model);
    let outputs = session.run(ort::inputs!["input_ids" => Tensor::from_array(([1, ids.len()], ids.to_vec()))?])?;
    let (shape, data) = output_numbers(&outputs, "inputs_embeds")?;
    Ok((shape[2], data))
}

// Tidy the spaces the tokenizer leaves before punctuation (clean_up_tokenization_spaces in tokenizer_config.json).
fn clean_up_spaces(text: &str) -> String {
    let pairs = [(" .", "."), (" ?", "?"), (" !", "!"), (" ,", ","), (" ' ", "'"), (" n't", "n't"), (" 'm", "'m"), (" 's", "'s"), (" 've", "'ve"), (" 're", "'re")];
    pairs.iter().fold(text.to_string(), |text, (from, to)| text.replace(from, to))
}

static QUAD_BOXES: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(.+?)<loc_(\d+)><loc_(\d+)><loc_(\d+)><loc_(\d+)><loc_(\d+)><loc_(\d+)><loc_(\d+)><loc_(\d+)>").expect("regex"));

// The lines of text in RGB pixels, top to bottom, with Florence-2 (its "<OCR_WITH_REGION>" task).
fn read_lines(rgb: &[u8], width: u32, height: u32) -> Result<Vec<TextLine>> {
    require_model("read")?;
    let tokenizer = load_tokenizer("read")?;
    // 1. The picture as Florence-2 sees it: 768x768 (bicubic), normalized like CLIP.
    let pixels = planes(&resample(rgb, width, height, 768, 768, true), [0.485, 0.456, 0.406], [0.229, 0.224, 0.225]);
    let image_features = {
        let model = onnx_model("read", "onnx/vision_encoder.onnx")?;
        let mut session = lock(&model);
        let outputs = session.run(ort::inputs!["pixel_values" => Tensor::from_array(([1usize, 3, 768, 768], pixels))?])?;
        output_numbers(&outputs, "image_features")?.1
    };
    // 2. The picture, then the task's question, through the encoder.
    let prompt = token_ids(&tokenizer, "What is the text in the image, with regions?")?;
    let (hidden, text_features) = embed_tokens(&prompt)?;
    let mut inputs_embeds = image_features;
    inputs_embeds.extend(text_features);
    let length = inputs_embeds.len() / hidden;
    let encoded = {
        let model = onnx_model("read", "onnx/encoder_model_q4.onnx")?;
        let mut session = lock(&model);
        let outputs = session.run(ort::inputs![
            "attention_mask" => Tensor::from_array(([1, length], vec![1i64; length]))?,
            "inputs_embeds" => Tensor::from_array(([1, length, hidden], inputs_embeds))?,
        ])?;
        output_numbers(&outputs, "last_hidden_state")?.1
    };
    // 3. Write the answer one token at a time. Transformers.js takes the likeliest token each step (its beam search
    //    keeps one beam), with the model's generation_config.json: <s> first, no 3 tokens repeated, </s> at the limit.
    let decoder = onnx_model("read", "onnx/decoder_model_merged_q4.onnx")?;
    let encoder_states = Tensor::from_array(([1, length, hidden], encoded))?;
    let encoder_mask = Tensor::from_array(([1, length], vec![1i64; length]))?;
    let mut past: Vec<(String, DynValue)> = Vec::new();
    for layer in 0..DECODER_LAYERS {
        for part in ["decoder.key", "decoder.value", "encoder.key", "encoder.value"] {
            let empty = Tensor::from_array(([1, DECODER_HEADS, 0, HEAD_SIZE], Vec::<f32>::new()))?;
            past.push((format!("past_key_values.{layer}.{part}"), empty.into_dyn()));
        }
    }
    let max_length = 1 + MAX_NEW_TOKENS;
    let mut tokens: Vec<i64> = vec![EOS];
    loop {
        let (_, embeds) = embed_tokens(&tokens[tokens.len() - 1..])?;
        let first = tokens.len() == 1;
        let mut inputs: Vec<(Cow<str>, SessionInputValue)> = vec![
            ("encoder_attention_mask".into(), (&encoder_mask).into()),
            ("encoder_hidden_states".into(), (&encoder_states).into()),
            ("inputs_embeds".into(), Tensor::from_array(([1, 1, hidden], embeds))?.into()),
            ("use_cache_branch".into(), Tensor::from_array(([1usize], vec![!first]))?.into()),
        ];
        for (name, value) in &past {
            inputs.push((name.as_str().into(), value.into()));
        }
        let mut session = lock(&decoder);
        let mut outputs = session.run(inputs)?;
        let (_, mut logits) = output_numbers(&outputs, "logits")?;
        // No 3 tokens in a row twice: ban what came after the last 2 tokens before.
        if tokens.len() >= 2 {
            let tail = &tokens[tokens.len() - 2..];
            for window in tokens.windows(3) {
                if window[..2] == *tail {
                    logits[window[2] as usize] = f32::NEG_INFINITY;
                }
            }
        }
        let forced = if first { Some(BOS) } else if tokens.len() == max_length - 1 { Some(EOS) } else { None };
        let next = match forced {
            Some(token) => token,
            None => (0..logits.len()).fold(0, |best, k| if logits[k] > logits[best] { k } else { best }) as i64,
        };
        tokens.push(next);
        if next == EOS || tokens.len() >= max_length {
            break;
        }
        // Keep what the decoder remembers: its own keys and values grow each step; the encoder's come from the first step.
        let mut kept = Vec::new();
        for (name, old) in past.drain(..) {
            if !first && name.contains(".encoder.") {
                kept.push((name, old));
            } else {
                let present = name.replace("past_key_values", "present");
                let value = outputs.remove(present.as_str()).with_context(|| format!("The read model gave no \"{present}\"."))?;
                kept.push((name, value));
            }
        }
        past = kept;
    }

    // 4. The answer: each line of text followed by the 4 corners of its box (x1, y1, ... x4, y4), in 1000ths of the picture.
    let ids: Vec<u32> = tokens.iter().map(|&t| t as u32).collect();
    let text = clean_up_spaces(&tokenizer.decode(&ids, false).map_err(|e| anyhow!("{e}"))?).replace("<s>", "").replace("</s>", "");
    let size = [f64::from(width), f64::from(height)];
    let mut lines = Vec::new();
    for found in QUAD_BOXES.captures_iter(&text) {
        let corners: Vec<f64> = (0..8).map(|i| (js_number(&found[i + 2]) + 0.5) / 1000.0 * size[i % 2]).collect();
        let xs: Vec<f64> = corners.iter().step_by(2).copied().collect();
        let ys: Vec<f64> = corners.iter().skip(1).step_by(2).copied().collect();
        let x = xs.iter().copied().fold(f64::INFINITY, f64::min);
        let y = ys.iter().copied().fold(f64::INFINITY, f64::min);
        let right = xs.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let bottom = ys.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let words = found[1].trim().replace("<pad>", "").trim().to_string();
        lines.push(TextLine { text: words, x: round_to(x, 1), y: round_to(y, 1), width: round_to(right - x, 1), height: round_to(bottom - y, 1) });
    }
    // A box too thin to hold text is a misread.
    lines.retain(|l| !l.text.is_empty() && l.width >= 4.0 && l.height >= 4.0);
    lines.sort_by(|a, b| a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x)));
    Ok(lines)
}

// A text on screen in a video, and when.
#[derive(Debug, Clone, PartialEq, Serialize)]
struct ShownText {
    text: String,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    start: f64,
    end: f64,
}

/// Read the text in a picture or video: signs, titles, slides, screens, labels.
/// Picture: every line with its box (draw: the boxes drawn on). Answers { text, lines, draw? }.
/// Video: each text and when it is on screen, checked every `every` seconds. Answers { every, checked, texts }.
pub fn read(input: &str, every: f64, draw: Option<&str>) -> Result<Answer> {
    require_file(input)?;
    if is_picture(input) {
        let picture = open_picture(input)?;
        let (width, height) = picture.dimensions();
        let lines = read_lines(&rgb_from(picture.as_raw()), width, height)?;
        let text = lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join("\n");
        let mut result = json!({ "text": text, "lines": lines });
        if let Some(draw) = draw {
            let things: Vec<Thing> = lines.iter().map(|l| Thing { label: l.text.clone(), score: 1.0, x: l.x, y: l.y, width: l.width, height: l.height }).collect();
            save_picture(&drawn_picture(picture.as_raw(), width, height, &things, 1.0, false)?, draw, 0)?;
            result["draw"] = json!(draw);
        }
        return answer(result);
    }
    if draw.is_some() {
        bail!("--draw works on pictures. For a video, take a frame first: {CLI} video frame <video> frame.png --time S");
    }
    let details = require_video(input)?;
    let until = |time: f64| round((time + every).min(details.duration)); // a check covers until the next one
    // Text that stays on screen is one entry; it ends when a check no longer sees it.
    let mut texts: Vec<ShownText> = Vec::new();
    let mut showing: HashMap<String, usize> = HashMap::new();
    let mut checked = 0;
    // Reading is slow (about 2 s a frame), so a frame that looks the same as the last one read keeps its lines.
    let mut last_read: Option<(Vec<u8>, Vec<TextLine>)> = None;
    for frame in read_frames(input, &FrameOptions { fps: Some(1.0 / every), width: Some(frame_width(&details, details.width.min(1280))), ..Default::default() })?.ahead(2) {
        let frame = frame?;
        checked += 1;
        let scale = f64::from(details.width) / f64::from(frame.width);
        let time = round_to(frame.time, 3);
        let lines = match &last_read {
            Some((pixels, lines)) if same_picture(pixels, &frame.pixels, frame.width, frame.height) => lines.clone(),
            _ => {
                let lines = read_lines(&rgb_from(&frame.pixels), frame.width, frame.height)?;
                last_read = Some((frame.pixels.clone(), lines.clone()));
                lines
            }
        };
        let mut next: HashMap<String, usize> = HashMap::new();
        for line in lines {
            let key = line.text.to_lowercase();
            match showing.get(&key).or_else(|| next.get(&key)).copied() {
                Some(n) => {
                    texts[n].end = until(time);
                    next.insert(key, n);
                }
                None => {
                    texts.push(ShownText {
                        text: line.text.clone(),
                        x: round_to(line.x * scale, 1),
                        y: round_to(line.y * scale, 1),
                        width: round_to(line.width * scale, 1),
                        height: round_to(line.height * scale, 1),
                        start: time,
                        end: until(time),
                    });
                    next.insert(key, texts.len() - 1);
                }
            }
        }
        showing = next;
    }
    answer(json!({ "every": every, "checked": checked, "texts": texts }))
}

/// True when two RGBA frames of the same size show the same picture: no 16x16 block of their brightness differs
/// by more than a few steps on average. Video noise stays under that; a changed word or digit does not.
pub fn same_picture(a: &[u8], b: &[u8], width: u32, height: u32) -> bool {
    const BLOCK: usize = 16;
    let (width, height) = (width as usize, height as usize);
    if a.len() != b.len() || a.len() != width * height * 4 {
        return false;
    }
    let luma = |p: &[u8]| (u32::from(p[0]) * 54 + u32::from(p[1]) * 183 + u32::from(p[2]) * 19) >> 8;
    for top in (0..height).step_by(BLOCK) {
        for left in (0..width).step_by(BLOCK) {
            let (mut sum, mut count) = (0u32, 0u32);
            for y in top..(top + BLOCK).min(height) {
                for x in left..(left + BLOCK).min(width) {
                    let i = (y * width + x) * 4;
                    sum += luma(&a[i..i + 3]).abs_diff(luma(&b[i..i + 3]));
                    count += 1;
                }
            }
            if sum > 6 * count {
                return false;
            }
        }
    }
    true
}

// ---------- Index: one log of all the footage ----------

/// The parts of a footage index.
pub const INDEX_PARTS: &[&str] = &["cuts", "colors", "things", "faces", "text", "speech", "sounds"];

// The AI model a part needs (None: it needs none).
fn part_model(part: &str) -> Option<&'static str> {
    match part {
        "things" => Some("objects"),
        "faces" => Some("faces"),
        "text" => Some("read"),
        "speech" => Some("whisper"),
        "sounds" => Some("sounds"),
        _ => None,
    }
}

static LETTER: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"\p{L}").expect("regex"));

// Text worth keeping: at least 3 letters (the text model also "reads" patterns in gravel or leaves).
fn looks_like_text(text: &str) -> bool {
    LETTER.find_iter(text).count() >= 3
}

// Moments from an answer's JSON.
fn moments_of(value: &Value) -> Vec<[f64; 2]> {
    serde_json::from_value(value.clone()).unwrap_or_default()
}

// Everything joEdit can tell about one file, using the AI models that are installed.
// Guesses the models make on weak evidence are left out: text seen in only one check of a video, things seen
// in only one check, and speech in sound that is too quiet (or, with the sounds model, does not sound like speech).
// with_sound: false leaves out loudness and speech (watch asks only what a video looks like; loudness decodes all of it).
// kind: "picture", "video" or "sound".
fn index_file(file: &str, kind: &str, every: f64, cache: &Path, parts: &[String], with_sound: bool) -> Result<Map<String, Value>> {
    let want = |part: &str| parts.iter().any(|p| p == part) && part_model(part).is_none_or(is_model_installed);
    let mut entry = Map::new();
    entry.insert("kind".into(), json!(kind));
    let details = if kind == "picture" { None } else { Some(video::info(file)?) };
    if let Some(details) = &details {
        entry.insert("duration".into(), json!(round(details.duration)));
        if kind == "video" {
            entry.insert("width".into(), json!(details.width));
            entry.insert("height".into(), json!(details.height));
            entry.insert("fps".into(), json!(details.fps));
            if want("cuts") {
                entry.insert("cuts".into(), json!(scenes(file, 0.3)?.cuts));
            }
        }
    } else {
        // The size as stored (like sharp's metadata); pictures the image library cannot read are opened in full.
        let (width, height) = match image::image_dimensions(file) {
            Ok(size) => size,
            Err(_) => open_picture(file)?.dimensions(),
        };
        entry.insert("width".into(), json!(width));
        entry.insert("height".into(), json!(height));
    }
    // A moment that lasts more than one check (one check alone is often a false alarm).
    let steady = |moments: Vec<[f64; 2]>| moments.into_iter().filter(|[start, end]| end - start > every * 1.5).collect::<Vec<_>>();
    let checks = ObjectsOptions { every: Some(every), ..Default::default() };
    // What it looks like.
    if kind != "sound" {
        if want("colors") {
            entry.insert("colors".into(), json!(palette(file, 5)?.into_iter().map(|c| c.hex).collect::<Vec<_>>()));
        }
        if want("things") {
            let found = objects(file, &checks)?;
            // The same shape for pictures and videos: [{label, most, moments?}] (most: how many at once).
            let things = if kind == "picture" {
                let mut counts: IndexMap<String, usize> = IndexMap::new();
                for thing in found["things"].as_array().into_iter().flatten() {
                    *counts.entry(thing["label"].as_str().unwrap_or("").to_string()).or_default() += 1;
                }
                json!(counts.into_iter().map(|(label, most)| json!({ "label": label, "most": most })).collect::<Vec<_>>())
            } else {
                let seen: Vec<Value> = found["seen"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|s| json!({ "label": s["label"], "most": s["most"], "moments": steady(moments_of(&s["moments"])) }))
                    .filter(|s| s["moments"].as_array().is_some_and(|m| !m.is_empty()))
                    .collect();
                json!(seen)
            };
            entry.insert("things".into(), things);
        }
        if want("faces") {
            let found = faces(file, &checks)?;
            let faces = if kind == "picture" {
                json!({ "most": found["count"].as_u64().unwrap_or(0) })
            } else {
                let first = &found["seen"][0];
                json!({ "most": first["most"].as_u64().unwrap_or(0), "moments": steady(moments_of(&first["moments"])) })
            };
            entry.insert("faces".into(), faces);
        }
        if want("text") {
            let found = read(file, every, None)?;
            let text = if kind == "picture" {
                let lines: Vec<&str> = found["lines"].as_array().into_iter().flatten().filter_map(|l| l["text"].as_str()).filter(|t| looks_like_text(t)).collect();
                json!(lines.join("\n"))
            } else {
                let texts: Vec<Value> = found["texts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|t| {
                        let (start, end) = (t["start"].as_f64().unwrap_or(0.0), t["end"].as_f64().unwrap_or(0.0));
                        looks_like_text(t["text"].as_str().unwrap_or("")) && end - start > every * 1.5
                    })
                    .map(|t| json!({ "text": t["text"], "start": t["start"], "end": t["end"] }))
                    .collect();
                json!(texts)
            };
            entry.insert("text".into(), text);
        }
    }
    // What it sounds like.
    if with_sound && (kind == "sound" || details.as_ref().is_some_and(|d| d.has_audio)) {
        let lufs = listen::loudness(file)?.lufs;
        entry.insert("lufs".into(), json!(lufs));
        let sounds = if want("sounds") { Some(listen::sound_tags(file, 4.0)?) } else { None };
        if let Some(sounds) = &sounds {
            entry.insert("sounds".into(), json!(sounds));
        }
        if want("speech") {
            // Speech-to-text "hears" words in wind and hum, so it only runs when there can be speech.
            let heard_speech = sounds.as_ref().is_none_or(|sounds| sounds.iter().any(|s| s.label == "speech" || s.label == "singing"));
            let speech = if lufs < -40.0 {
                json!({ "skipped": format!("too quiet for speech ({lufs} LUFS)") })
            } else if !heard_speech {
                json!({ "skipped": "no speech heard (sounds model)" })
            } else {
                let words = path_string(cache.join(format!("{}.words.json", base_name(file))));
                let said = listen::transcribe(file, &words, "base", "")?;
                // One word alone over music or a tone is usually the speech model hearing things ("You").
                if said.words < 2 {
                    json!({ "skipped": format!("too few words to trust (heard {})", json_text(&said.text.trim())) })
                } else {
                    json!({ "language": said.language, "words": said.words, "text": said.text, "transcript": words })
                }
            };
            entry.insert("speech".into(), speech);
        }
    }
    Ok(entry)
}

/// Options for `index`. Defaults: every 2 seconds, all parts whose models are installed.
#[derive(Debug, Clone, Default)]
pub struct IndexOptions {
    pub every: Option<f64>,
    pub only: Option<Vec<String>>,
}

/// One JSON log of every picture, video and sound in a folder (output default: index.json in it): size, length, cuts,
/// colors, things, faces, text on screen, loudness, what is said and what can be heard. Read it to know the footage
/// without opening each file. Files that did not change since the last index are not looked at again. Each AI part
/// runs only when its model is installed. only: some of INDEX_PARTS. Progress goes to stderr, one line per file.
/// Answers { output, files, looked, reused, notUsed? }.
pub fn index(folder: &str, output: Option<&str>, options: &IndexOptions) -> Result<Answer> {
    require_file(folder)?;
    if !Path::new(folder).is_dir() {
        bail!("index looks at a folder. For one file, use look objects, look read or listen transcribe.");
    }
    let every = options.every.unwrap_or(2.0);
    let parts: Vec<String> = options.only.clone().unwrap_or_else(|| INDEX_PARTS.iter().map(|p| p.to_string()).collect());
    if let Some(unknown) = parts.iter().find(|p| !INDEX_PARTS.contains(&p.as_str())) {
        bail!("Unknown part \"{unknown}\" for --only. Parts: {}.", INDEX_PARTS.join(", "));
    }
    let target = output.map(str::to_string).unwrap_or_else(|| file_in(folder, "index.json"));
    let cache = Path::new(folder).join(".joedit-cache").join("index");
    fs::create_dir_all(&cache)?;
    // Files already in the index are skipped when unchanged. A broken index.json is simply made again.
    let before: Map<String, Value> = if Path::new(&target).exists() {
        read_json(&target).ok().and_then(|index| index.get("files").and_then(Value::as_object).cloned()).unwrap_or_default()
    } else {
        Map::new()
    };
    let mut names: Vec<String> = fs::read_dir(folder)?.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| is_picture(n) || is_video(n) || is_sound(n)).collect();
    names.sort();
    if names.is_empty() {
        bail!("No pictures, videos or sounds in this folder.");
    }
    let resolved = resolve(folder);
    let all_parts = INDEX_PARTS.join(",");
    let parts_key = parts.join(",");
    let mut files = Map::new();
    let mut looked = 0;
    for (n, name) in names.iter().enumerate() {
        let path = file_in(folder, name);
        let bytes = fs::metadata(&path)?.len();
        let modified = js_round(modified_ms(&path));
        if let Some(old) = before.get(name)
            && old["bytes"].as_f64() == Some(bytes as f64)
            && old["modified"].as_f64() == Some(modified)
            && old["every"].as_f64() == Some(every)
            && old["parts"].as_str().unwrap_or(&all_parts) == parts_key
        {
            files.insert(name.clone(), old.clone());
            continue;
        }
        looked += 1;
        let started = Instant::now();
        eprint!("index: {}/{} {name} ...", n + 1, names.len());
        let mut record = Map::new();
        record.insert("bytes".into(), json!(bytes));
        record.insert("modified".into(), json!(modified));
        record.insert("every".into(), json!(every));
        record.insert("parts".into(), json!(parts_key));
        let kind = if is_picture(&path) { "picture" } else if is_video(&path) { "video" } else { "sound" };
        match index_file(&path, kind, every, &cache, &parts, true) {
            Ok(entry) => record.extend(entry),
            Err(error) => {
                record.insert("error".into(), json!(error.to_string()));
            }
        }
        eprintln!(" {}s", round_to(started.elapsed().as_secs_f64(), 1));
        files.insert(name.clone(), Value::Object(record));
        fs::write(&target, json_indent1(&json!({ "folder": resolved, "files": files })))?; // saved after each file, so a stop loses little
    }
    fs::write(&target, json_indent1(&json!({ "folder": resolved, "files": files })))?;
    let missing: Vec<&str> = parts.iter().filter_map(|p| part_model(p)).filter(|m| !is_model_installed(m)).collect();
    let mut result = json!({ "output": target, "files": names.len(), "looked": looked, "reused": names.len() - looked });
    if !missing.is_empty() {
        result["notUsed"] = json!(format!("Models not installed (their parts are left out): {}. Add with: {CLI} install <name>", missing.join(", ")));
    }
    answer(result)
}

// ---------- Watch: everything about one video ----------

/// The folder `look watch` and `listen hear` write their pictures and files into: `output`, or a new one for every
/// run in the system's temporary folder (joedit-<kind>/<name>-<hash>-<random>), so two runs at once never share one.
/// Runs there more than a day old are removed then: only folders a run made (they hold RUN_MARK), and never through
/// a link. A read-only sandbox cannot make it, and says what to do.
pub fn run_folder(kind: &str, input: &str, output: Option<&str>) -> Result<String> {
    const RUN_MARK: &str = ".joedit-run";
    let folder = match output {
        Some(folder) => folder.to_string(),
        None => {
            let parent = std::env::temp_dir().join(format!("joedit-{kind}"));
            if fs::symlink_metadata(&parent).is_ok_and(|m| !m.is_dir()) {
                bail!("{} is a link or a file, not joEdit's folder. Remove it, or give --output.", path_string(&parent));
            }
            let day_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(24 * 3600);
            for entry in fs::read_dir(&parent).into_iter().flatten().flatten() {
                let ours = entry.file_type().is_ok_and(|t| t.is_dir()) && entry.path().join(RUN_MARK).is_file();
                if ours && entry.metadata().and_then(|m| m.modified()).is_ok_and(|changed| changed < day_ago) {
                    let _ = fs::remove_dir_all(entry.path());
                }
            }
            // The name's start (a folder name holds at most 255 bytes).
            let mut name = Path::new(input).file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            while name.len() > 100 {
                name.pop();
            }
            path_string(parent.join(format!("{name}-{}-{}", &short_hash(&resolve(input))[..8], random_id(6))))
        }
    };
    fs::create_dir_all(&folder).map_err(|error| {
        anyhow!("Could not make the folder {folder} ({error}). If you run in a read-only sandbox, run this command again with write access: it writes only its own pictures and notes there.")
    })?;
    if output.is_none() {
        fs::write(file_in(&folder, RUN_MARK), "")?;
    }
    Ok(folder)
}

// How much the picture moves: the average change of each pixel's brightness (0..1) between small frames taken 4
// times a second, averaged over every `every` seconds. 0 is a still picture; about 0.01 is someone talking or a slow
// pan; 0.05 and more is fast movement. A change across a cut is left out, so cuts do not count as movement.
fn motion(input: &str, details: &video::VideoInfo, length: f64, every: f64, cuts: &[f64]) -> Result<Vec<f64>> {
    const SAMPLES: f64 = 4.0;
    let count = ((length / every - 0.001).ceil() as usize).max(1);
    let (mut sums, mut seen) = (vec![0.0; count], vec![0usize; count]);
    let mut reader = read_frames(input, &FrameOptions { fps: Some(SAMPLES), width: Some(frame_width(details, 64)), ..Default::default() })?;
    let (mut pixels, mut last) = (Vec::new(), Vec::new());
    let mut last_time = -1.0;
    let brightness = |p: &[u8]| 0.299 * f64::from(p[0]) + 0.587 * f64::from(p[1]) + 0.114 * f64::from(p[2]);
    while let Some(time) = reader.read_into(&mut pixels)? {
        let across = cuts.iter().any(|c| *c > last_time - 0.5 / SAMPLES && *c <= time + 0.5 / SAMPLES);
        if last_time >= 0.0 && !across && last.len() == pixels.len() {
            let change: f64 = pixels.chunks_exact(4).zip(last.chunks_exact(4)).map(|(now, before)| (brightness(now) - brightness(before)).abs()).sum();
            let slot = (((last_time + time) / 2.0 / every) as usize).min(count - 1);
            sums[slot] += change / ((pixels.len() / 4) as f64 * 255.0);
            seen[slot] += 1;
        }
        std::mem::swap(&mut pixels, &mut last);
        last_time = time;
    }
    Ok(sums.iter().zip(&seen).map(|(sum, n)| if *n > 0 { round_to(sum / *n as f64, 3) } else { 0.0 }).collect())
}

/// Everything joEdit can see in one video, in one answer, so an agent knows what happens and when without watching
/// it: the shots, how much moves every second (and where the picture stands still), the text on screen, things and
/// faces with their times (each only when its AI model is installed), the main colors, a contact sheet of the whole
/// video and close-up strips of the moments that move most. The pictures go into one folder (`run_folder`).
/// every: seconds between AI checks (None = every 2 s, at most 30 checks for long videos). count: frames on the sheet.
/// Answers { file, folder, duration, width, height, fps, hasAudio, sheet, sheetTimes, scenes, motion, busiest,
/// text?, objects?, faces?, colors, notUsed?, checkedEvery, next }.
pub fn watch(input: &str, output: Option<&str>, count: usize, every: Option<f64>) -> Result<Answer> {
    let details = video::info(&require_file(input)?)?;
    // Cover art in a music file is no picture to watch.
    if !probe(input)?.streams.iter().any(|s| s.codec_type == "video" && s.disposition.attached_pic == 0) {
        bail!("This file has no picture. For its sound, use: {CLI} listen hear {}", json_text(&input));
    }
    if count < 1 {
        bail!("--count must be 1 or more.");
    }
    let folder = run_folder("watch", input, output)?;
    let length = match picture_length(input) {
        0.0 => details.duration,
        length => length,
    };
    let mut out = json!({
        "file": input, "folder": folder, "duration": round(details.duration), "width": details.width, "height": details.height,
        "fps": round(details.fps), "hasAudio": details.has_audio,
    });
    // The whole video at a glance.
    let sheet_file = file_in(&folder, "sheet.png");
    let shown = sheet(input, &sheet_file, count, 320)?;
    out["sheet"] = json!(sheet_file);
    out["sheetTimes"] = json!(shown.times);
    // The shots.
    let cuts = scenes(input, 0.3)?.cuts;
    let mut edges = vec![0.0];
    edges.extend(cuts.iter().copied().filter(|c| *c > 0.0 && *c < length));
    edges.push(round(length));
    out["scenes"] = json!(edges.windows(2).map(|pair| json!({ "start": pair[0], "end": pair[1] })).collect::<Vec<_>>());
    // Movement each second (each few seconds for videos over 10 minutes), and stretches of 2 s or more where nothing moves.
    let every_second = (length / 600.0).ceil().max(1.0);
    let moves = motion(input, &details, length, every_second, &cuts)?;
    let average = moves.iter().sum::<f64>() / moves.len().max(1) as f64;
    let mut still = Vec::new();
    let mut run_start = None;
    for i in 0..=moves.len() {
        let quiet = moves.get(i).is_some_and(|m| *m < 0.002);
        match (quiet, run_start) {
            (true, None) => run_start = Some(i),
            (false, Some(start)) => {
                let (from, to) = (start as f64 * every_second, (i as f64 * every_second).min(round(length)));
                if to - from >= 2.0 {
                    still.push([from, to]);
                }
                run_start = None;
            }
            _ => {}
        }
    }
    out["motion"] = json!({ "every": every_second, "values": moves, "average": round_to(average, 3), "still": still });
    // Close-ups of the moments that move most (up to 3, at least 3 s apart).
    let mut order: Vec<usize> = (0..moves.len()).collect();
    order.sort_by(|a, b| moves[*b].total_cmp(&moves[*a]));
    let mut picked: Vec<usize> = Vec::new();
    for i in order {
        if picked.len() == 3 || moves[i] < 0.01 {
            break;
        }
        if picked.iter().all(|p| p.abs_diff(i) as f64 * every_second >= 3.0) {
            picked.push(i);
        }
    }
    picked.sort_unstable();
    let last = last_frame_time(input, &details);
    let mut busiest = Vec::new();
    for (n, i) in picked.into_iter().enumerate() {
        let start = ((i as f64 - 0.5) * every_second).max(0.0);
        let end = ((i as f64 + 1.5) * every_second).min(last);
        if end - start < 0.2 {
            continue;
        }
        let file = file_in(&folder, &format!("strip-{}.png", n + 1));
        strip(input, &file, start, end, 6, 240)?;
        busiest.push(json!({ "start": round(start), "end": round(end), "motion": moves[i], "strip": file }));
    }
    out["busiest"] = json!(busiest);
    // What the AI models see, each only when it is installed. A model that fails is a warning: the rest still comes.
    let checks = every.unwrap_or_else(|| (length / 30.0).ceil().max(2.0));
    let mut missing = Vec::new();
    for part in ["text", "things", "faces", "colors"] {
        if let Some(model) = part_model(part).filter(|m| !is_model_installed(m)) {
            missing.push(model);
            continue;
        }
        match index_file(input, "video", checks, Path::new(&folder), &[part.to_string()], false) {
            Ok(mut found) => out[if part == "things" { "objects" } else { part }] = found.remove(part).unwrap_or(Value::Null),
            Err(error) => warn(&format!("{part} were left out: {error}")),
        }
    }
    if !missing.is_empty() {
        out["notUsed"] = json!(format!("AI models not installed (their parts are left out): {}. Add with: {CLI} install <name>", missing.join(", ")));
    }
    out["checkedEvery"] = json!(checks);
    let sound = if details.has_audio { format!(" For its sound: {CLI} listen hear {}", json_text(&input)) } else { String::new() };
    out["next"] = json!(format!("Read the sheet and the strips.{sound}"));
    answer(out)
}

// ---------- Commands ----------

pub fn commands() -> Commands {
    Commands::from([
        (
            "objects",
            Command::new("objects <picture|video> [--what person,car] [--min 0.5] [--every 1] [--draw boxes.png]  (needs: install objects)", |a| {
                let options = ObjectsOptions {
                    what: a.flag("what").map(|w| w.split(',').map(|w| w.trim().to_string()).collect()),
                    min: a.number("min")?,
                    every: Some(optional_number_flag(a, "every", 1.0)?),
                    draw: a.flag_string("draw"),
                };
                objects(&require_file(a.arg(0))?, &options)
            }),
        ),
        (
            "faces",
            Command::new("faces <picture|video> [--min 0.7] [--every 1] [--draw boxes.png]  (needs: install faces)", |a| {
                let options = ObjectsOptions { what: None, min: a.number("min")?, every: Some(optional_number_flag(a, "every", 1.0)?), draw: a.flag_string("draw") };
                faces(&require_file(a.arg(0))?, &options)
            }),
        ),
        (
            "watch",
            Command::new(
                "watch <video> [--output folder] [--count 12] [--every N]  (everything about one video: shots, motion each second, text, objects and faces with times, a contact sheet and close-up strips of the busiest moments)",
                |a| {
                    let every = a.number("every")?;
                    if every.is_some_and(|e| e <= 0.0) {
                        bail!("--every is seconds, more than 0.");
                    }
                    watch(a.arg(0), a.flag("output"), optional_number_flag(a, "count", 12.0)?.max(0.0) as usize, every)
                },
            ),
        ),
        (
            "index",
            Command::new(
                "index <folder> [--output index.json] [--every 2] [--only cuts,colors,things,faces,text,speech,sounds]  (one JSON log of all the footage; uses the AI models that are installed)",
                |a| {
                    let options = IndexOptions {
                        every: Some(optional_number_flag(a, "every", 2.0)?),
                        only: a.flag("only").map(|o| o.split(',').map(str::trim).filter(|p| !p.is_empty()).map(str::to_string).collect()),
                    };
                    index(&require_file(a.arg(0))?, a.flag("output"), &options)
                },
            ),
        ),
        (
            "read",
            Command::new("read <picture|video> [--every 1] [--draw boxes.png]  (the text in it, with boxes; video: when each text shows; needs: install read)", |a| {
                read(&require_file(a.arg(0))?, optional_number_flag(a, "every", 1.0)?, a.flag("draw"))
            }),
        ),
        (
            "track",
            Command::new("track <video> <track.json> [--what person|face|car|dog|...] [--every 0.2] [--min 0.5] [--draw track.png]  (needs: install objects or faces)", |a| {
                let (input, output) = in_out(a)?;
                let options = TrackOptions { every: Some(optional_number_flag(a, "every", 0.2)?), min: a.number("min")?, draw: a.flag_string("draw") };
                track(&input, &output, a.flag("what").unwrap_or("person"), &options)
            }),
        ),
        (
            "find",
            Command::new(r#"find <video|picture|folder> --query "what to find" [--top 5] [--every 1] [--sheet matches.png]  (needs: install vision)"#, |a| {
                let options = FindOptions { top: Some(optional_number_flag(a, "top", 5.0)? as usize), every: Some(optional_number_flag(a, "every", 1.0)?), sheet: a.flag_string("sheet") };
                find(&require_file(a.arg(0))?, a.flag("query").unwrap_or(""), &options)
            }),
        ),
        (
            "colors",
            Command::new("colors <picture|video> [--count 6] [--swatch palette.png]", |a| {
                colors(&require_file(a.arg(0))?, optional_number_flag(a, "count", 6.0)? as usize, a.flag("swatch"))
            }),
        ),
        (
            "sheet",
            Command::new("sheet <video> <output.png> [--count 12] [--width 320]", |a| {
                let (input, output) = in_out(a)?;
                answer(sheet(&input, &output, optional_number_flag(a, "count", 12.0)? as usize, optional_number_flag(a, "width", 320.0)? as u32)?)
            }),
        ),
        (
            "strip",
            Command::new("strip <video> <output.png> --start SECONDS --end SECONDS [--count 8] [--width 240]", |a| {
                let (input, output) = in_out(a)?;
                let (start, end) = (number_flag(a, "start")?, number_flag(a, "end")?);
                answer(strip(&input, &output, start, end, optional_number_flag(a, "count", 8.0)? as usize, optional_number_flag(a, "width", 240.0)? as u32)?)
            }),
        ),
        (
            "scenes",
            Command::new("scenes <video> [--threshold 0.1..0.6]", |a| answer(scenes(&require_file(a.arg(0))?, optional_number_flag(a, "threshold", 0.3)?)?)),
        ),
        (
            "compare",
            Command::new("compare <picture1> <picture2> <output.png>", |a| {
                if a.positional.len() < 3 {
                    bail!("Give 2 pictures and 1 output.");
                }
                answer(compare(a.arg(0), a.arg(1), a.arg(2))?)
            }),
        ),
    ])
}
