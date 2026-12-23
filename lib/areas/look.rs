//! Look: lets the agent see results. Contact sheets and strips, scene cuts, picture comparison, colors,
//! search by meaning (SigLIP 2), objects and tracking (D-FINE), faces (YuNet), reading text (Florence-2)
//! a one-file index of a folder of footage, watch: everything about one video in one answer, and review: what is
//! wrong with a finished film or one generated take, measured. AI models run with ONNX Runtime from .models/.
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
    SmallLight { light: light_of(rgba, width, height, SMALL, rows), rows }
}

// A frame's brightness (0..255) as a picture of `columns` x `rows`: the average of the pixels under each.
fn light_of(rgba: &[u8], width: usize, height: usize, columns: usize, rows: usize) -> Vec<f32> {
    let mut light = Vec::with_capacity(columns * rows);
    for row in 0..rows {
        let (top, bottom) = (row * height / rows, ((row + 1) * height / rows).max(row * height / rows + 1));
        for column in 0..columns {
            let (left, right) = (column * width / columns, ((column + 1) * width / columns).max(column * width / columns + 1));
            let mut sum = 0u32;
            for y in top..bottom {
                sum += rgba[(y * width + left) * 4..(y * width + right) * 4].chunks_exact(4).map(luma).sum::<u32>();
            }
            light.push(sum as f32 / ((bottom - top) * (right - left)) as f32);
        }
    }
    light
}

// A pixel's brightness, 0..255.
fn luma(p: &[u8]) -> u32 {
    (u32::from(p[0]) * 54 + u32::from(p[1]) * 183 + u32::from(p[2]) * 19) >> 8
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
    let mut vectors: Vec<Vec<f32>> = vec![Vec::new(); pictures.len()];
    let mut failed = Vec::new();
    for (b, batch) in pictures.chunks(16).enumerate() {
        let mut data = Vec::new();
        let mut read = Vec::new(); // the numbers of the pictures in this batch that could be read
        for (k, picture) in batch.iter().enumerate() {
            let n = b * 16 + k;
            match open_picture(picture) {
                Ok(picture) => {
                    data.extend(vision_input(&picture));
                    read.push(n);
                }
                Err(error) => failed.push((n, error.to_string().lines().next().unwrap_or("").to_string())),
            }
        }
        if read.is_empty() {
            continue;
        }
        for (vector, n) in vision_run(data)?.into_iter().zip(read) {
            vectors[n] = vector;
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

// SigLIP looks at 224x224 pictures (bilinear), values -1..1.
fn vision_input(picture: &RgbaImage) -> Vec<f32> {
    planes(&resample(&rgb_from(picture.as_raw()), picture.width(), picture.height(), 224, 224, false), [0.5; 3], [0.5; 3])
}

fn vision_run(inputs: Vec<f32>) -> Result<Vec<Vec<f32>>> {
    let model = onnx_model("vision", "onnx/vision_model.onnx")?;
    let mut session = lock(&model);
    let outputs = session.run(ort::inputs!["pixel_values" => Tensor::from_array(([inputs.len() / (3 * 224 * 224), 3, 224, 224], inputs))?])?;
    let (shape, pooled) = output_numbers(&outputs, "pooler_output")?;
    Ok(pooled.chunks(shape[1]).map(unit).collect())
}

// The SigLIP vectors of pictures in memory.
fn vision_vectors(pictures: &[&RgbaImage]) -> Result<Vec<Vec<f32>>> {
    let mut vectors = Vec::new();
    for batch in pictures.chunks(16) {
        vectors.extend(vision_run(batch.iter().flat_map(|p| vision_input(p)).collect())?);
    }
    Ok(vectors)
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

// ---------- Review: what is wrong with a film, or with one take ----------
// Faults are measured, each with its shot, its time, the evidence and a fix. They never add up to "passed": `unseen`
// says what joEdit cannot judge. P0: do not deliver. P1: should be fixed. P2: a note.

/// What a reviewer is told about each shot of a film: when it is, what a stranger should see in it (`see`), for how
/// many seconds it is meant to stand still or silent (`hold`), and its words on screen (`text`, one text per line).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ReviewShot {
    pub id: String,
    pub start: f64,
    pub end: f64,
    pub see: String,
    pub hold: Option<f64>,
    pub text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
struct Fault {
    code: &'static str,
    level: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    shot: Option<String>,
    at: [f64; 2], // seconds, from and to
    evidence: String,
    fix: String,
}

fn fault(code: &'static str, level: &'static str, shot: Option<&ReviewShot>, at: [f64; 2], evidence: String, fix: &str) -> Fault {
    Fault { code, level, shot: shot.map(|s| s.id.clone()), at: at.map(round), evidence, fix: fix.into() }
}

const DEAD_TIME: f64 = 3.0; // seconds with nothing changing that a shot may have without a `hold`
const SMALLEST_TEXT: f64 = 0.026; // of the frame's short side: about 10 px on a phone
const BLACK: u8 = 16; // the brightest spot of a black picture (0..255)

// One frame, as the review remembers it.
struct ReelFrame {
    cells: Vec<u8>, // its brightness, SMALL wide
    color: [f64; 3], // its middle red, green and blue: a tint moves them, one red thing does not
    sharp: f64, // fine detail, compared with the picture's contrast
}

impl ReelFrame {
    // The average change of brightness (0..255) from another frame.
    fn change(&self, other: &ReelFrame) -> f64 {
        self.cells.iter().zip(&other.cells).map(|(a, b)| f64::from(a.abs_diff(*b))).sum::<f64>() / self.cells.len() as f64
    }

    // The same picture to a viewer: under 0.2% of it changed (noise and compression do less).
    fn same(&self, other: &ReelFrame) -> bool {
        self.cells.iter().zip(&other.cells).filter(|(a, b)| a.abs_diff(**b) > 2).count() * 500 <= self.cells.len()
    }

    // The brightness that only `share` of the picture is above.
    fn bright(&self, share: f64) -> u8 {
        let mut cells = self.cells.clone();
        let at = ((cells.len() - 1) as f64 * (1.0 - share)) as usize;
        *cells.select_nth_unstable(at).1
    }

    fn black(&self) -> bool {
        self.cells.iter().all(|c| *c < BLACK)
    }

    // One flat tone: nothing to see.
    fn flat(&self) -> bool {
        self.bright(0.002).abs_diff(self.bright(0.998)) < 8
    }
}

// Words on screen, followed through their shot: the place they were read, in half-size reel pixels.
struct Followed {
    from: usize, // frames
    to: usize,
    left: usize,
    top: usize,
    width: usize,
    height: usize,
    picture: Vec<f32>,
    shift: (i32, i32),
    seen: Vec<usize>, // the frames that show it
}

impl Followed {
    // The part of a frame `shift` away from where the words were read (outside the frame: None).
    fn part(&self, light: &[f32], columns: usize, rows: usize, shift: (i32, i32)) -> Option<Vec<f32>> {
        let left = usize::try_from(self.left as i32 + shift.0).ok()?;
        let top = usize::try_from(self.top as i32 + shift.1).ok()?;
        if left + self.width > columns || top + self.height > rows {
            return None;
        }
        Some((top..top + self.height).flat_map(|y| &light[y * columns + left..y * columns + left + self.width]).copied().collect())
    }

    // Look for the words in a frame: where they were last, then up to 8 pixels around.
    fn look(&mut self, frame: usize, light: &[f32], columns: usize, rows: usize) {
        if !(self.from..self.to).contains(&frame) {
            return;
        }
        let close = |shift| self.part(light, columns, rows, shift).is_some_and(|part| alike(&self.picture, &part) > 0.5);
        let around = || (-8..=8).flat_map(|y| (-8..=8).map(move |x| (x, y)));
        if let Some(shift) = std::iter::once(self.shift).chain(around()).find(|shift| close(*shift)) {
            self.shift = shift;
            self.seen.push(frame);
        }
    }

    // How many frames in a row show the words around `frame` (3 missed ones are a flicker of the measurement).
    fn run_at(&self, frame: usize) -> (usize, usize) {
        let runs = self.seen.chunk_by(|a, b| b - a <= 4).map(|run| (run[0], run[run.len() - 1] + 1));
        runs.min_by_key(|(from, to)| if (*from..*to).contains(&frame) { 0 } else { from.abs_diff(frame).min(to.abs_diff(frame)) }).unwrap_or((frame, frame))
    }
}

// How alike two small pictures are, -1..1 (their correlation); 0 when the second has under 60% of the first's contrast
// (words that are still fading in).
fn alike(a: &[f32], b: &[f32]) -> f32 {
    let mean = |v: &[f32]| v.iter().sum::<f32>() / v.len().max(1) as f32;
    let (ma, mb) = (mean(a), mean(b));
    let (mut ab, mut aa, mut bb) = (0.0, 0.0, 0.0);
    for (a, b) in a.iter().zip(b) {
        ab += (a - ma) * (b - mb);
        aa += (a - ma).powi(2);
        bb += (b - mb).powi(2);
    }
    if bb < 0.36 * aa || aa == 0.0 { 0.0 } else { ab / (aa * bb).sqrt() }
}

// A video read once from start to end, small: everything the review measures about the picture.
struct Reel {
    fps: f64,
    width: u32,
    height: u32,
    frames: Vec<ReelFrame>,
    meter: CutMeter,
    kept: HashMap<usize, RgbaImage>,
}

// The size a reel is read at: 640 wide, or as wide as a phone for an upright video.
fn reel_width(details: &video::VideoInfo) -> u32 {
    frame_width(details, if details.width > details.height { 640 } else { 390 })
}

impl Reel {
    // keep: the frames to keep as pictures, and how wide.
    fn read(input: &str, details: &video::VideoInfo, fps: Option<f64>, keep: &HashMap<usize, u32>, followed: &mut [Followed]) -> Result<Reel> {
        let mut reader = read_frames(input, &FrameOptions { fps, width: Some(reel_width(details)), ..Default::default() })?;
        let mut reel = Reel { fps: reader.fps, width: reader.width, height: reader.height, frames: Vec::new(), meter: CutMeter::default(), kept: HashMap::new() };
        let (width, height) = (reader.width as usize, reader.height as usize);
        let mut pixels = Vec::new();
        while reader.read_into(&mut pixels)?.is_some() {
            let frame = reel.frames.len();
            let small = small_light(&pixels, width, height);
            reel.frames.push(ReelFrame {
                cells: small.light.iter().map(|v| v.round() as u8).collect(),
                color: middle_color(&pixels),
                sharp: sharpness(&pixels, width, height),
            });
            reel.meter.add(small);
            if followed.iter().any(|f| (f.from..f.to).contains(&frame)) {
                let light = light_of(&pixels, width, height, width / 2, height / 2);
                followed.iter_mut().for_each(|f| f.look(frame, &light, width / 2, height / 2));
            }
            if let Some(wide) = keep.get(&frame) {
                let picture = RgbaImage::from_raw(reel.width, reel.height, pixels.clone()).context("Wrong frame size.")?;
                reel.kept.insert(frame, resize_width(&picture, *wide));
            }
        }
        if reel.frames.is_empty() {
            bail!("\"{input}\" has no frame that can be read.");
        }
        Ok(reel)
    }

    fn length(&self) -> f64 {
        self.frames.len() as f64 / self.fps
    }

    fn time(&self, frame: usize) -> f64 {
        frame as f64 / self.fps
    }

    fn frame(&self, time: f64) -> usize {
        ((time * self.fps).round().max(0.0) as usize).min(self.frames.len())
    }

    // Stretches of frames in a row (from, to) for which `test` is true.
    fn runs(&self, from: usize, to: usize, test: impl Fn(&ReelFrame) -> bool) -> Vec<(usize, usize)> {
        stretches(from, to.min(self.frames.len()), |n| test(&self.frames[n]))
    }

    // Stretches where the picture stays the same as at the stretch's start (a slow move soon differs from it).
    fn still(&self, from: usize, to: usize) -> Vec<(usize, usize)> {
        let to = to.min(self.frames.len());
        let (mut runs, mut start) = (Vec::new(), from);
        for frame in from + 1..=to {
            if frame == to || !self.frames[start].same(&self.frames[frame]) {
                runs.push((start, frame));
                start = frame;
            }
        }
        runs
    }

    // Where footage stops dead: the whole picture moves for 0.8 s or more, and from one frame to the next nothing does. An animation that
    // lands slows down first, and only a part of it moves.
    fn stops(&self, from: usize, to: usize) -> Option<(usize, usize)> {
        let to = to.min(self.frames.len());
        let change = |n: usize| self.frames[n].change(&self.frames[n - 1]);
        let (before, long) = ((self.fps * 0.4).ceil() as usize, (self.fps * 0.8).ceil() as usize);
        (from + 1..to).collect::<Vec<_>>().chunk_by(|a, b| (change(*a) < 0.06) == (change(*b) < 0.06)).filter(|run| change(run[0]) < 0.06).map(|run| (run[0], run[run.len() - 1] + 1)).find(|(start, end)| {
            // Footage was moving all the time; something that happened quickly and is over was not.
            if *start < from + 1 + long || self.time(end - start) < 0.5 || (start - long..*start).filter(|n| change(*n) < 0.06).count() * 10 > long {
                return false;
            }
            let moving: Vec<f64> = (start - before..*start).map(change).collect();
            let usual = moving.iter().sum::<f64>() / before as f64;
            let last = moving.iter().rev().take(3).sum::<f64>() / 3.0;
            let (a, b) = (&self.frames[start - before], &self.frames[*start]);
            let part = a.cells.iter().zip(&b.cells).filter(|(a, b)| a.abs_diff(**b) > 2).count() as f64 / a.cells.len() as f64;
            usual > 0.35 && last > 0.6 * usual && part > 0.3
        })
    }

    // 1 to 3 frames of another picture between two cuts: a stray frame. A flash (one bright tone) and a fast blend are not.
    fn strays(&self) -> Vec<(usize, usize)> {
        let change = |frame: usize| self.meter.changes.get(frame.wrapping_sub(1)).map_or(0.0, |c| f64::from(c.size()));
        let mut found = Vec::new();
        for start in 1..self.frames.len() {
            for end in start + 1..=(start + 3).min(self.frames.len() - 1) {
                let calm = |frames: std::ops::Range<usize>| frames.into_iter().all(|f| change(f) < 0.12);
                if change(start) < 0.3 || change(end) < 0.3 || !calm(start.saturating_sub(4)..start) || !calm(start + 1..end) || !calm(end + 1..end + 5) {
                    continue;
                }
                let (before, stray, after) = (&self.frames[start - 1], &self.frames[start], &self.frames[end]);
                // A flash: one bright tone, or the same picture under white.
                let light = |f: &ReelFrame| f.cells.iter().map(|c| f32::from(*c)).collect::<Vec<_>>();
                let (now, was) = (light(stray), light(before));
                let washed = now.iter().sum::<f32>() > was.iter().sum::<f32>() && alike(&now, &was) > 0.9;
                let flash = washed || (stray.flat() && stray.bright(0.5) > 60);
                // A blend sits between its neighbours everywhere.
                let between = stray.cells.iter().zip(before.cells.iter().zip(&after.cells)).filter(|(s, (a, b))| (**s as i32) >= **a.min(b) as i32 - 6 && (**s as i32) <= **a.max(b) as i32 + 6).count();
                if !flash && between * 10 < stray.cells.len() * 9 {
                    found.push((start, end));
                }
            }
        }
        found
    }

    // A stretch where the light goes up and down 4 times a second or more: in the whole picture, or in a part of it.
    fn flicker(&self, from: usize, to: usize) -> Option<(usize, usize)> {
        let to = to.min(self.frames.len());
        let rows = self.frames[0].cells.len() / SMALL;
        // The light of the whole picture, then of 9 parts (3 x 3).
        for part in 0..10 {
            let (columns, lines) = if part == 0 { (0..SMALL, 0..rows) } else { let (x, y) = ((part - 1) % 3, (part - 1) / 3); (x * SMALL / 3..(x + 1) * SMALL / 3, y * rows / 3..(y + 1) * rows / 3) };
            let light = |frame: usize| lines.clone().map(|y| columns.clone().map(|x| u32::from(self.frames[frame].cells[y * SMALL + x])).sum::<u32>()).sum::<u32>() as f64 / (columns.len() * lines.len()).max(1) as f64;
            let (swing, least) = if part == 0 { (2.5, 0.75) } else { (7.0, 0.85) };
            // The turning points: where the light went `swing` one way, then `swing` back.
            let (mut turns, mut up, mut most, mut at) = (Vec::new(), None, 0.0, from);
            for frame in from..to {
                let now = light(frame);
                if frame == from {
                    most = now;
                }
                match up {
                    Some(true) if now > most => (most, at) = (now, frame),
                    Some(false) if now < most => (most, at) = (now, frame),
                    _ if (now - most).abs() >= swing => {
                        if up.is_some() {
                            turns.push(at);
                        }
                        (up, most, at) = (Some(now > most), now, frame);
                    }
                    _ => {}
                }
            }
            // Light that flickers changes everywhere at once; something that moves makes some spots brighter and others darker.
            let together = |a: usize, b: usize| {
                let (mut brighter, mut darker) = (0, 0);
                for cell in lines.clone().flat_map(|y| columns.clone().map(move |x| y * SMALL + x)) {
                    match self.frames[b].cells[cell].cmp(&self.frames[a].cells[cell]) {
                        std::cmp::Ordering::Greater => brighter += 1,
                        std::cmp::Ordering::Less => darker += 1,
                        std::cmp::Ordering::Equal => {}
                    }
                }
                brighter.max(darker) as f64 / (columns.len() * lines.len()) as f64
            };
            let second = self.fps.ceil() as usize;
            if let Some(eight) = turns.windows(8).find(|t| t[7] - t[0] <= second && t.windows(2).all(|pair| together(pair[0], pair[1]) > least)) {
                let last = turns.iter().rev().find(|t| **t >= eight[7]).copied().unwrap_or(eight[7]);
                return Some((eight[0], last));
            }
        }
        None
    }
}

// The middle red, green and blue of a picture, each by itself (0..255).
fn middle_color(rgba: &[u8]) -> [f64; 3] {
    let mut counts = [[0u32; 256]; 3];
    for p in rgba.chunks_exact(4 * 4) {
        (0..3).for_each(|c| counts[c][usize::from(p[c])] += 1);
    }
    let half = (rgba.len() / 32) as u32;
    counts.map(|count| {
        let mut sum = 0;
        count.iter().position(|n| { sum += n; sum > half }).unwrap_or(0) as f64
    })
}

// Fine detail (what a blur takes away), compared with the picture's contrast.
fn sharpness(rgba: &[u8], width: usize, height: usize) -> f64 {
    let light = |x: usize, y: usize| luma(&rgba[(y * width + x) * 4..]) as i32;
    let spots = || (1..height.saturating_sub(1)).step_by(2).flat_map(|y| (1..width.saturating_sub(1)).step_by(2).map(move |x| (x, y)));
    let count = spots().count().max(1) as i64;
    let middle = (spots().map(|(x, y)| i64::from(light(x, y))).sum::<i64>() / count) as i32;
    let (mut detail, mut contrast) = (0i64, 0i64);
    for (x, y) in spots() {
        let here = light(x, y);
        detail += i64::from((4 * here - light(x - 1, y) - light(x + 1, y) - light(x, y - 1) - light(x, y + 1)).abs());
        contrast += i64::from((here - middle).abs());
    }
    detail as f64 / (contrast + 2 * count) as f64
}

// A color as CIE Lab: lightness 0..100, green-red, blue-yellow.
fn lab(color: [f64; 3]) -> [f64; 3] {
    let [r, g, b] = color.map(|v| ((v / 255.0 + 0.055) / 1.055).powf(2.4));
    let f = |v: f64| if v > 0.008856 { v.cbrt() } else { 7.787 * v + 16.0 / 116.0 };
    let (x, y, z) = (f((0.4124 * r + 0.3576 * g + 0.1805 * b) / 0.9505), f(0.2126 * r + 0.7152 * g + 0.0722 * b), f((0.0193 * r + 0.1192 * g + 0.9505 * b) / 1.089));
    [116.0 * y - 16.0, 500.0 * (x - y), 200.0 * (y - z)]
}

// ---------- Review: words on screen ----------

// The words of a text, plain: "Hear what matters." → hear, what, matters.
fn plain_words(text: &str) -> Vec<String> {
    text.to_lowercase().replace('’', "'").split(|c: char| !c.is_alphanumeric() && c != '\'').map(|w| w.replace('\'', "")).filter(|w| !w.is_empty()).collect()
}

fn same_word(a: &str, b: &str) -> bool {
    strsim::normalized_levenshtein(a, b) >= 0.75
}

// How much of a planned text was read (0..1), and the lines that hold it. A line belongs when half its words are the
// plan's, so a caption that shares "the" with it does not.
fn find_text<'a>(wanted: &[String], lines: &'a [TextLine]) -> (f64, Vec<&'a TextLine>) {
    let mine: Vec<(&TextLine, Vec<String>)> = lines
        .iter()
        .map(|line| (line, plain_words(&line.text)))
        .filter(|(_, words)| !words.is_empty() && words.iter().filter(|w| wanted.iter().any(|p| same_word(w, p))).count() * 2 >= words.len())
        .collect();
    let read = wanted.iter().filter(|p| mine.iter().any(|(_, words)| words.iter().any(|w| same_word(w, p)))).count() as f64 / wanted.len().max(1) as f64;
    // Letters set wide apart are read as one word, or as many.
    let joined = wanted.concat();
    if read < 1.0
        && let Some((close, line)) = lines.iter().map(|l| (strsim::normalized_levenshtein(&plain_words(&l.text).concat(), &joined), l)).max_by(|a, b| a.0.total_cmp(&b.0))
        && close > read.max(0.7)
    {
        return (close, vec![line]);
    }
    (read, mine.into_iter().map(|(line, _)| line).collect())
}

// The contrast of the words in a box (WCAG, 1..21): the box's pixels fall into two groups, the letters and what is
// behind them.
fn text_contrast(frame: &Frame, line: &TextLine) -> f64 {
    let (left, top) = (line.x.max(0.0) as u32, line.y.max(0.0) as u32);
    let (right, bottom) = (((line.x + line.width) as u32).min(frame.width), ((line.y + line.height) as u32).min(frame.height));
    let mut light: Vec<u8> = (top..bottom).flat_map(|y| (left..right).map(move |x| luma(&frame.pixels[((y * frame.width + x) * 4) as usize..]) as u8)).collect();
    if light.len() < 16 {
        return 21.0;
    }
    light.sort_unstable();
    // Where the two groups part (Otsu: the split that leaves each group most alike).
    let mut sums = vec![0f64];
    light.iter().for_each(|v| sums.push(sums[sums.len() - 1] + f64::from(*v)));
    let (count, all) = (light.len(), sums[light.len()]);
    let apart = |n: usize| (sums[n] / n as f64 - (all - sums[n]) / (count - n) as f64).powi(2) * n as f64 * (count - n) as f64;
    let split = (1..count).max_by(|a, b| apart(*a).total_cmp(&apart(*b))).unwrap_or(1);
    // Thin letters are mostly soft edge: their own tone is the far end of their group.
    let (dark, bright) = if split < count - split { (light[split / 5], light[(split + count) / 2]) } else { (light[split / 2], light[count - 1 - (count - split) / 5]) };
    let linear = |v: u8| ((f64::from(v) / 255.0 + 0.055) / 1.055).powf(2.4);
    (linear(bright) + 0.05) / (linear(dark) + 0.05)
}

// A planned text of a shot, as it was read.
struct ReadText {
    shot: usize,
    words: String,
    time: f64,
    read: f64, // the part of its words that was read
    said: String,
    size: f64, // its smallest line, as a part of the frame's short side
    contrast: f64,
    area: [f64; 4], // left, top, right, bottom, as parts of the frame
    followed: Option<Followed>,
}

// The part of the picture a phone app leaves free on an upright video: left, top, right, bottom.
const PHONE_SAFE: [f64; 4] = [0.05, 0.07, 0.94, 0.82];

// Read the planned words in the middle of each shot. Words that are not there yet (or gone) are looked for at more
// moments before they are called missing.
fn read_texts(input: &str, details: &video::VideoInfo, shots: &[ReviewShot], clear: &[[f64; 2]], fps: f64) -> Result<Vec<ReadText>> {
    let mut texts: Vec<ReadText> = Vec::new();
    for (n, shot) in shots.iter().enumerate() {
        for words in shot.text.iter().flat_map(|t| t.lines()).map(str::trim).filter(|t| looks_like_text(t)) {
            texts.push(ReadText { shot: n, words: words.into(), time: 0.0, read: 0.0, said: String::new(), size: 1.0, contrast: 21.0, area: [0.5; 4], followed: None });
        }
    }
    let width = frame_width(details, details.width.min(1280));
    let columns = (reel_width(details) / 2) as usize;
    for part in [0.5, 0.8, 0.3, 0.65, 0.92, 0.15] {
        let mut waiting: Vec<usize> = texts.iter().filter(|t| t.read < 0.9).map(|t| t.shot).collect();
        waiting.dedup();
        let times: Vec<f64> = waiting.iter().map(|n| clear[*n][0] + (clear[*n][1] - clear[*n][0]) * part).collect();
        for ((frame, time), shot) in grab_frames(input, &times, width)?.into_iter().zip(times).zip(waiting) {
            let Some(frame) = frame else { continue };
            let lines = read_lines(&rgb_from(&frame.pixels), frame.width, frame.height)?;
            for text in texts.iter_mut().filter(|t| t.shot == shot && t.read < 0.9) {
                let (read, mine) = find_text(&plain_words(&text.words), &lines);
                if read <= text.read {
                    continue;
                }
                let (w, h) = (f64::from(frame.width), f64::from(frame.height));
                let most = |f: fn(&TextLine) -> f64, pick: fn(f64, f64) -> f64| mine.iter().map(|l| f(l)).reduce(pick).unwrap_or(0.0);
                let area = [most(|l| l.x, f64::min) / w, most(|l| l.y, f64::min) / h, most(|l| l.x + l.width, f64::max) / w, most(|l| l.y + l.height, f64::max) / h].map(|v| v.clamp(0.0, 1.0));
                *text = ReadText {
                    time,
                    read,
                    said: mine.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join(" "),
                    size: most(|l| l.height, f64::min) / w.min(h),
                    contrast: mine.iter().map(|l| text_contrast(&frame, l)).fold(21.0, f64::min),
                    area,
                    followed: None,
                    words: std::mem::take(&mut text.words),
                    shot,
                };
                // Followed through the shot at the size the reel is read.
                let rows = (js_round(f64::from(columns as u32 * 2) * h / w / 2.0)) as usize;
                let light = light_of(&frame.pixels, frame.width as usize, frame.height as usize, columns, rows);
                let (left, top) = ((area[0] * columns as f64) as usize, (area[1] * rows as f64) as usize);
                let mut followed = Followed {
                    from: (shots[shot].start * fps).round() as usize,
                    to: (shots[shot].end * fps).round() as usize,
                    left,
                    top,
                    width: ((area[2] * columns as f64).ceil() as usize).min(columns) - left,
                    height: ((area[3] * rows as f64).ceil() as usize).min(rows) - top,
                    picture: Vec::new(),
                    shift: (0, 0),
                    seen: Vec::new(),
                };
                followed.picture = followed.part(&light, columns, rows, (0, 0)).unwrap_or_default();
                text.followed = Some(followed);
            }
        }
    }
    Ok(texts)
}

fn text_faults(reel: &Reel, shots: &[ReviewShot], texts: &[ReadText], upright: bool) -> Vec<Fault> {
    let mut faults = Vec::new();
    for (n, text) in texts.iter().enumerate() {
        let shot = &shots[text.shot];
        let words = &text.words;
        let whole = [shot.start, shot.end];
        if text.read < 0.5 {
            faults.push(fault("text-missing", "P1", Some(shot), whole, format!("\"{words}\" could not be read at any of 6 moments"), "look at the shot: put the text above the picture, make it bigger, or give it more contrast"));
            continue;
        }
        let run = text.followed.as_ref().map(|f| f.run_at(reel.frame(text.time))).unwrap_or((0, 0));
        let at = [reel.time(run.0), reel.time(run.1)];
        if text.read < 0.8 {
            faults.push(fault("text-wrong", "P1", Some(shot), at, format!("\"{words}\" reads as \"{}\"", text.said), "look at it: letters drawn by a picture model must be replaced by real text, and covered letters moved"));
        }
        // The box around a line is about 1.2 times the size of its letters.
        let size = text.size / 1.2;
        if size < SMALLEST_TEXT {
            faults.push(fault("text-small", "P1", Some(shot), at, format!("\"{words}\" is {}% of the short side: about {} px high on a phone", round_to(size * 100.0, 1), js_round(size * 390.0)), "make it at least 2.6% of the short side, with fewer words if it does not fit"));
        }
        let least = if size < 0.05 { 4.5 } else { 3.0 };
        if text.contrast < least {
            let level = if text.contrast < 3.0 { "P1" } else { "P2" };
            faults.push(fault("text-contrast", level, Some(shot), at, format!("\"{words}\" has a contrast of {}:1 with what is behind it ({least}:1 is readable)", round_to(text.contrast, 1)), "use a lighter or darker color, or put a shade behind it"));
        }
        let [left, top, right, bottom] = text.area;
        if left <= 0.004 || top <= 0.004 || right >= 0.996 || bottom >= 0.996 {
            faults.push(fault("text-cut-off", "P1", Some(shot), at, format!("\"{words}\" runs off the edge of the frame"), "make it smaller, break it into two lines, or move it in"));
        } else if upright && (left < PHONE_SAFE[0] || top < PHONE_SAFE[1] || right > PHONE_SAFE[2] || bottom > PHONE_SAFE[3]) {
            let side = if bottom > PHONE_SAFE[3] { "the caption and the account name" } else if top < PHONE_SAFE[1] { "the app's top bar" } else { "the app's buttons or the screen's edge" };
            faults.push(fault("text-unsafe", "P1", Some(shot), at, format!("\"{words}\" is where {side} cover it on a phone"), "keep words between 7% and 82% of the height, and 6% off the sides"));
        }
        // Reading time: half a second, and 0.3 s a word.
        let (shown, needed) = (at[1] - at[0], 0.5 + 0.3 * words.split_whitespace().count() as f64);
        let last = n == texts.len() - 1 && shot.end > reel.length() - 0.5;
        if shown < 0.85 * needed {
            let level = if shown < 0.5 * needed { "P0" } else { "P1" };
            faults.push(fault("text-too-fast", level, Some(shot), at, format!("\"{words}\" can be read for {} s and needs {} s", round_to(shown, 1), round_to(needed, 1)), "show it longer, or say it in fewer words"));
        } else if last && shown < 1.9 {
            faults.push(fault("last-text-short", "P1", Some(shot), at, format!("the film's last words can be read for {} s", round_to(shown, 1)), "hold the last words for 2 s or more"));
        }
    }
    faults
}

// ---------- Review: the sound ----------

const STEP: usize = sound::RATE as usize / 50; // the sound is measured every 20 ms

// What the review measures in a film's sound: levels in dB every 20 ms.
struct Heard {
    level: Vec<f64>,
    speech: Vec<f64>,        // only where speech is: 300 to 4000 Hz
    loud: Vec<f64>,          // LUFS over the last 0.4 s, every 0.1 s
    hits: Vec<(f64, f64)>,   // where a sound starts, and by how many dB it jumps
    lufs: f64,
    peak: f64,
    words: Vec<listen::Word>,
}

fn hear_film(input: &str, folder: &str) -> Result<Heard> {
    let channels = sound::decode(input, 0.0, None)?;
    let levels = |parts: &[&[f32]]| -> Vec<f64> {
        let count = parts[0].len().div_ceil(STEP);
        (0..count)
            .map(|n| {
                let power: f64 = parts.iter().map(|c| c[n * STEP..((n + 1) * STEP).min(c.len())].iter().map(|v| f64::from(*v).powi(2)).sum::<f64>()).sum();
                10.0 * (power / (STEP * parts.len()) as f64).max(1e-10).log10()
            })
            .collect()
    };
    let level = levels(&[&channels[0], &channels[1]]);
    let mono: Vec<f32> = channels[0].iter().zip(&channels[1]).map(|(l, r)| (l + r) / 2.0).collect();
    let low = listen::low_pass(&mono, 300.0, sound::RATE);
    let speech: Vec<f32> = listen::low_pass(&mono, 4000.0, sound::RATE).iter().zip(&low).map(|(a, b)| a - b).collect();
    let speech = levels(&[&speech]);
    let mut meter = ebur128::EbuR128::new(2, sound::RATE, ebur128::Mode::I | ebur128::Mode::M | ebur128::Mode::TRUE_PEAK)?;
    let mut loud = Vec::new();
    for (left, right) in channels[0].chunks(STEP * 5).zip(channels[1].chunks(STEP * 5)) {
        meter.add_frames_planar_f32(&[left, right])?;
        loud.push(meter.loudness_momentary()?.max(-70.0));
    }
    let peak = 20.0 * meter.true_peak(0)?.max(meter.true_peak(1)?).max(1e-5).log10();
    // A hit: 10 dB louder than anything in the 0.2 s before it.
    let mut hits: Vec<(f64, f64)> = Vec::new();
    for n in 1..level.len() {
        let jump = level[n] - level[n.saturating_sub(10)..n].iter().copied().fold(-100.0, f64::max).max(-60.0);
        let time = n as f64 * 0.02;
        if jump >= 10.0 && level[n] > -35.0 && hits.last().is_none_or(|(at, _)| time - at > 0.15) {
            hits.push((time, jump));
        }
    }
    // The words, when Whisper is installed.
    let mut words = Vec::new();
    if is_model_installed("whisper") && level.iter().any(|l| *l > -50.0) {
        let file = file_in(folder, "words.json");
        match listen::transcribe(input, &file, "base", "") {
            Ok(_) => words = listen::transcript_words(&read_json(&file)?, &file)?,
            Err(error) => warn(&format!("the words were not heard: {error}")),
        }
    }
    let lufs = meter.loudness_global()?;
    Ok(Heard { level, speech, loud, hits, lufs: if lufs.is_finite() { round_to(lufs, 1) } else { -70.0 }, peak: round_to(peak, 1), words })
}

fn sound_faults(heard: &Heard, shots: &[ReviewShot], length: f64) -> Vec<Fault> {
    let mut faults = Vec::new();
    let whole = [0.0, length];
    if heard.lufs <= -60.0 {
        return vec![fault("silent", "P1", None, whole, "the film has no sound to hear".into(), "give it a line, sounds, ambience or music")];
    }
    let shot_at = |time: f64| shots.iter().rev().find(|s| s.start <= time + 0.01);
    if heard.lufs < -17.0 || heard.lufs > -11.0 {
        let level = if heard.lufs < -20.0 || heard.lufs > -9.0 { "P1" } else { "P2" };
        faults.push(fault("loudness", level, None, whole, format!("{} LUFS: online video plays at about -14", heard.lufs), if heard.lufs < -14.0 { "turn the mix up" } else { "turn the mix down" }));
    }
    if heard.peak > -0.5 {
        let level = if heard.peak > 0.5 { "P1" } else { "P2" };
        faults.push(fault("clipping", level, None, whole, format!("the loudest moment is {} dB: above -1 it may crackle once uploaded", heard.peak), "turn down the loudest sound, or master the mix to a peak of -1 dB"));
    }
    // Silence. The film may ring out into its last 0.75 s.
    let quiet: Vec<usize> = (0..heard.level.len()).filter(|n| heard.level[*n] < -55.0).collect();
    for run in quiet.chunk_by(|a, b| b - a == 1) {
        let (from, to) = (run[0] as f64 * 0.02, ((run[run.len() - 1] + 1) as f64 * 0.02).min(length));
        let shot = shot_at(from + 0.05);
        let meant = shot.and_then(|s| s.hold).map_or(0.0, |hold| hold + 0.1) + if to > length - 0.1 { 0.75 } else { 0.0 };
        if to - from >= 1.0 && to - from > meant {
            faults.push(fault("silence", "P1", shot, [from, to], format!("{} s with no sound at all", round_to(to - from, 1)), "give the place ambience, or let a sound run over the cut; a silence that is meant needs a `hold`"));
        }
    }
    // A sound that is still loud on the last frame was cut, not ended.
    let count = heard.level.len();
    if count > 60 {
        let average = |part: &[f64]| 10.0 * (part.iter().map(|l| 10f64.powf(l / 10.0)).sum::<f64>() / part.len() as f64).log10();
        // The very last 20 ms may be the sound format's own padding.
        let (end, before) = (average(&heard.level[count - 5..count - 2]), average(&heard.level[count - 60..count - 5]));
        if end > -32.0 && end > before - 6.0 {
            faults.push(fault("sound-cut-off", "P1", shots.last(), [length - 0.1, length], format!("the sound is still at {} dB when the film ends", js_round(end)), "let the music end or fade out over the last second"));
        }
    }
    // Speech goes up and down all the time (its level falls 20 dB and more between sounds). What plays under it fills
    // those gaps: at a fall of 11 dB the voice is about 8 dB above the rest, at 10 dB about 6 dB.
    for sentence in listen::sentences(&heard.words) {
        let part = (sentence.start * 50.0) as usize..((sentence.end * 50.0) as usize).min(heard.speech.len());
        if part.len() < 50 || sentence.text.split_whitespace().count() < 3 {
            continue;
        }
        let mut levels = heard.speech[part].to_vec();
        levels.sort_by(f64::total_cmp);
        let fall = levels[levels.len() * 85 / 100] - levels[levels.len() / 10];
        if fall < 11.0 {
            let level = if fall < 10.0 { "P1" } else { "P2" };
            faults.push(fault("voice-buried", level, shot_at((sentence.start + sentence.end) / 2.0), [sentence.start, sentence.end], format!("\"{}\": the sound falls only {} dB between its syllables, so something almost as loud plays under it (a clear voice falls 12 or more)", short(&sentence.text, 40), round_to(fall, 1)), "turn the music down under the voice (duck it), or the voice up"));
        }
    }
    if let Some(word) = heard.words.last().filter(|w| w.end >= length - 0.05 && heard.level.len() > 6 && heard.level[heard.level.len() - 6..heard.level.len() - 2].iter().any(|l| *l > -35.0)) {
        faults.push(fault("voice-cut", "P1", shots.last(), [word.start, length], format!("the film ends on the word \"{}\"", word.word), "let the last shot run until the line is over"));
    }
    faults
}

// The start of a text, with "..." when it is longer.
fn short(text: &str, most: usize) -> String {
    if text.chars().count() <= most { text.into() } else { format!("{}...", text.chars().take(most.saturating_sub(3)).collect::<String>().trim_end()) }
}

// ---------- Review: the pictures to look at ----------

const PAGE: u32 = 1544; // the widest and highest a review picture is: an agent sees it at its own size

// Boards of tiles, `columns` wide, on as many pages as they need. The first page is <name>.png, then <name>-2.png.
fn pages(tiles: &[Tile], columns: usize, folder: &str, name: &str, title: &str) -> Result<Vec<String>> {
    let tall = tiles.iter().map(|t| t.height).max().unwrap_or(1) + 30;
    let on_page = columns * ((PAGE - 40) / tall).max(1) as usize;
    let mut files = Vec::new();
    for (n, page) in tiles.chunks(on_page).enumerate() {
        let file = file_in(folder, &if n == 0 { format!("{name}.png") } else { format!("{name}-{}.png", n + 1) });
        let of = if tiles.len() > on_page { format!("   ({} of {})", n + 1, tiles.len().div_ceil(on_page)) } else { String::new() };
        board(page, columns, &file, Some(&format!("{title}{of}")))?;
        files.push(file);
    }
    Ok(files)
}

// The frames each review picture shows: (frame, label) for shots.png, cuts.png and phone.png.
struct Plan {
    shots: Vec<(usize, String)>,
    cuts: Vec<(usize, String)>,
    phone: Vec<(usize, String)>,
    wide: [u32; 3], // how wide a tile of each is
    columns: [usize; 3],
}

const CUT_TILES: usize = 8;

impl Plan {
    fn new(shots: &[ReviewShot], clear: &[[f64; 2]], fps: f64, count: usize, upright: bool) -> Plan {
        let at = |time: f64| ((time * fps + 0.01).floor().max(0.0) as usize).min(count.saturating_sub(1));
        let (wide, columns) = if upright { ([244, 184, 380], [6, CUT_TILES, 4]) } else { ([376, 184, 390], [4, CUT_TILES, 3]) };
        let mut plan = Plan { shots: Vec::new(), cuts: Vec::new(), phone: Vec::new(), wide, columns };
        let letters = (f64::from(wide[0]) / 7.2) as usize;
        // The phone picture shows up to 12 shots, spread over the film.
        let every = shots.len().div_ceil(12).max(1);
        for (n, shot) in shots.iter().enumerate() {
            let [from, to] = clear[n];
            let middle = at((from + to) / 2.0);
            plan.shots.push((at(from), format!("{} starts {}", short(&shot.id, 20), format_time(from))));
            let see = if shot.see.is_empty() { String::new() } else { format!(": {}", shot.see) };
            plan.shots.push((middle, short(&format!("{}{see}", short(&shot.id, 20)), letters)));
            if n % every == 0 {
                plan.phone.push((middle, short(&shot.id, 30)));
            }
            let Some(next) = shots.get(n + 1) else { continue };
            let (first, last) = (at(next.start.min(shot.end) + 0.5 / fps), at(shot.end.max(next.start) + 0.5 / fps));
            if last > first + 1 {
                // A transition: 8 moments across it.
                for k in 0..CUT_TILES {
                    let frame = (first as f64 - 2.0 + (last - first + 4) as f64 * k as f64 / (CUT_TILES - 1) as f64).max(0.0) as usize;
                    plan.cuts.push((frame.min(count - 1), format!("{} {:.2}", if k < CUT_TILES / 2 { short(&shot.id, 14) } else { short(&next.id, 14) }, frame as f64 / fps)));
                }
            } else {
                for k in [-10i64, -3, -2, -1, 0, 1, 2, 10] {
                    let label = if k < 0 { format!("{} {k}f", short(&shot.id, 16)) } else { format!("{} +{k}f", short(&next.id, 16)) };
                    plan.cuts.push(((last as i64 + k).clamp(0, count as i64 - 1) as usize, label));
                }
            }
        }
        plan
    }

    // Every frame to keep, and how wide.
    fn keep(&self) -> HashMap<usize, u32> {
        let mut keep = HashMap::new();
        for (tiles, wide) in [&self.shots, &self.cuts, &self.phone].into_iter().zip(self.wide) {
            for (frame, _) in tiles {
                let most = keep.entry(*frame).or_insert(0);
                *most = wide.max(*most);
            }
        }
        keep
    }

    fn save(&self, reel: &Reel, folder: &str, upright: bool) -> Result<Answer> {
        let mut kept: Vec<usize> = reel.kept.keys().copied().collect();
        kept.sort_unstable();
        let mut pictures = Answer::new();
        let mut more = Vec::new();
        for (n, (name, tiles, title)) in [
            ("shots", &self.shots, "Every shot: its start and its middle"),
            ("cuts", &self.cuts, "Every cut: frame by frame across it"),
            ("phone", &self.phone, if upright { "As big as on a phone (outside the lines, the app covers the picture)" } else { "As big as on a phone held upright" }),
        ]
        .into_iter()
        .enumerate()
        {
            let mut shown = Vec::new();
            for (frame, label) in tiles {
                // A video with fewer frames than it says shows the last one it has.
                let Some(picture) = reel.kept.get(frame).or_else(|| kept.last().and_then(|last| reel.kept.get(last))) else { continue };
                let mut tile = tile_of(picture, self.wide[n], label.clone());
                if n == 2 && upright {
                    let (width, height) = (tile.width as f32, tile.height as f32);
                    let [left, top, right, bottom] = PHONE_SAFE.map(|v| v as f32);
                    draw_on_frame(&mut tile.pixels, tile.width, tile.height, |canvas| {
                        let mut paint = Paint::default();
                        paint.set_style(PaintStyle::Stroke).set_stroke_width(1.0).set_color(skia_safe::Color::from_argb(200, 255, 60, 160));
                        canvas.draw_rect(Rect::new(left * width, top * height, right * width, bottom * height), &paint);
                    })?;
                }
                shown.push(tile);
            }
            if shown.is_empty() {
                continue;
            }
            let files = pages(&shown, self.columns[n], folder, name, title)?;
            pictures.insert(name.into(), json!(files[0]));
            more.extend_from_slice(&files[1..]);
        }
        if !more.is_empty() {
            pictures.insert("more".into(), json!(more));
        }
        Ok(pictures)
    }
}

// The film as a timeline: shots, faults, the words, what starts, what sounds under them and the loudness, with every
// cut as a line through all of it.
fn draw_timeline(output: &str, shots: &[ReviewShot], heard: Option<&Heard>, faults: &[Fault], length: f64) -> Result<()> {
    const LEFT: f64 = 112.0;
    let width = f64::from(PAGE);
    let seconds = (width - LEFT - 12.0) / length.max(0.1);
    let x = |time: f64| LEFT + time.clamp(0.0, length) * seconds;
    let marked: Vec<&Fault> = faults.iter().filter(|f| f.at[1] - f.at[0] < 0.9 * length).collect();
    let shots_top = 34.0;
    let faults_top = shots_top + 46.0;
    let voice_top = faults_top + 14.0 + 17.0 * marked.len().clamp(1, 8) as f64;
    let (hits_top, bed_top, loud_top) = (voice_top + 62.0, voice_top + 126.0, voice_top + 190.0);
    let bottom = if heard.is_some() { loud_top + 170.0 } else { voice_top + 40.0 };
    let mut surface = new_surface(PAGE, (bottom + 30.0) as u32)?;
    let canvas = surface.canvas();
    canvas.clear(parse_color("#191919")?);
    let write = |text: &str, x: f64, y: f64, size: f64, color: &str| -> Result<f64> {
        let style = TextStyle { size: Some(size), weight: Some(Weight::Number(500.0)), color: Some(color.into()), ..Default::default() };
        draw_text(canvas, text, x, y, &style)?;
        Ok(measure_text(text, &style).width)
    };
    let fill = |color: &str, left: f64, top: f64, right: f64, bottom: f64| -> Result<()> {
        let mut paint = Paint::default();
        paint.set_anti_alias(true).set_color(parse_color(color)?);
        canvas.draw_rect(Rect::new(left as f32, top as f32, right as f32, bottom as f32), &paint);
        Ok(())
    };
    const INK: &str = "#e8e8e4";
    const SOFT: &str = "#a3a29c";
    // The seconds.
    let step = [0.5, 1.0, 2.0, 5.0, 10.0, 20.0, 30.0, 60.0, 120.0, 300.0].into_iter().find(|s| s * seconds >= 60.0).unwrap_or(600.0);
    for n in 0..=(length / step) as usize {
        let time = n as f64 * step;
        fill("#2c2c2a", x(time), shots_top, x(time) + 1.0, bottom)?;
        write(&format!("{time} s"), x(time) + 3.0, 10.0, 12.0, SOFT)?;
    }
    write("shots", 10.0, shots_top + 9.0, 14.0, INK)?;
    for (n, shot) in shots.iter().enumerate() {
        fill(if n % 2 == 0 { "#4a4a46" } else { "#383835" }, x(shot.start), shots_top, x(shot.end) - 1.0, shots_top + 32.0)?;
        let room = ((x(shot.end) - x(shot.start) - 8.0) / 7.5) as usize;
        if room >= 2 {
            write(&short(&shot.id, room.max(3)), x(shot.start) + 5.0, shots_top + 9.0, 13.0, INK)?;
        }
    }
    write("faults", 10.0, faults_top + 4.0, 14.0, INK)?;
    if marked.is_empty() {
        write("none with a place in time", LEFT + 4.0, faults_top + 5.0, 12.0, SOFT)?;
    }
    for (n, fault) in marked.iter().enumerate() {
        let y = faults_top + 5.0 + 17.0 * (n % 8) as f64;
        let color = if fault.level == "P0" { "#d03b3b" } else if fault.level == "P1" { "#ec835a" } else { "#8f8e88" };
        fill(color, x(fault.at[0]), y + 1.0, x(fault.at[1]).max(x(fault.at[0]) + 4.0), y + 13.0)?;
        let label = format!("{} {}", fault.level, fault.code);
        let right = x(fault.at[1]).max(x(fault.at[0]) + 4.0) + 5.0;
        let place = if right + label.len() as f64 * 7.0 > width { x(fault.at[0]) - label.len() as f64 * 7.0 - 4.0 } else { right };
        write(&label, place, y, 12.0, INK)?;
    }
    if let Some(heard) = heard {
        write("words heard", 10.0, voice_top + 12.0, 14.0, INK)?;
        let mut free = 0.0;
        for word in &heard.words {
            fill("#3987e5", x(word.start), voice_top + 4.0, x(word.end) - 1.0, voice_top + 18.0)?;
            if x(word.start) >= free {
                free = x(word.start) + write(&word.word, x(word.start), voice_top + 22.0, 12.0, INK)? + 5.0;
            }
        }
        if heard.words.is_empty() {
            write(if is_model_installed("whisper") { "no speech" } else { "not listened to: whisper is not installed" }, LEFT + 4.0, voice_top + 5.0, 12.0, SOFT)?;
        }
        write("sounds start", 10.0, hits_top + 22.0, 14.0, INK)?;
        for (time, jump) in &heard.hits {
            fill("#c98500", x(*time), hits_top + 50.0 - (jump.min(45.0) + 4.0), x(*time) + 2.0, hits_top + 50.0)?;
        }
        // Music and ambience: what still sounds when the words and hits are left out (the quietest fifth of each 0.6 s).
        write("under them", 10.0, bed_top + 22.0, 14.0, INK)?;
        let bed = |n: usize| {
            let mut near = heard.level[n.saturating_sub(15)..(n + 15).min(heard.level.len())].to_vec();
            near.sort_by(f64::total_cmp);
            near[near.len() / 5]
        };
        for n in (0..heard.level.len()).step_by(2) {
            let tall = ((bed(n) + 60.0) / 60.0).clamp(0.0, 1.0) * 50.0;
            let time = n as f64 * 0.02;
            fill("#199e70", x(time), bed_top + 52.0 - tall, x(time + 0.04) + 0.5, bed_top + 52.0)?;
        }
        // Loudness, -50 to 0 LUFS.
        let y = |lufs: f64| loud_top + 6.0 - lufs.clamp(-50.0, 0.0) * 3.0;
        write("loudness", 10.0, loud_top + 20.0, 14.0, INK)?;
        write(&format!("{} LUFS", heard.lufs), 10.0, loud_top + 40.0, 13.0, SOFT)?;
        write(&format!("peak {} dB", heard.peak), 10.0, loud_top + 58.0, 13.0, SOFT)?;
        for (lufs, color) in [(-14.0, "#77766f"), (-30.0, "#383835"), (-50.0, "#383835")] {
            fill(color, LEFT, y(lufs), width - 12.0, y(lufs) + 1.0)?;
            write(&format!("{lufs}"), LEFT - 28.0, y(lufs) - 7.0, 12.0, SOFT)?;
        }
        let mut line = skia_safe::PathBuilder::new();
        for (n, lufs) in heard.loud.iter().enumerate() {
            let point = (x((n + 1) as f64 * 0.1) as f32, y(*lufs) as f32);
            if n == 0 { line.move_to(point) } else { line.line_to(point) };
        }
        let mut paint = Paint::default();
        paint.set_anti_alias(true).set_style(PaintStyle::Stroke).set_stroke_width(2.0).set_color(parse_color(INK)?);
        canvas.draw_path(&line.detach(), &paint);
    }
    let line = if shots.len() > 30 { "#ffffff40" } else { "#ffffff80" };
    for shot in shots.iter().skip(1) {
        fill(line, x(shot.start), shots_top, x(shot.start) + 1.0, bottom)?;
    }
    save_canvas(&mut surface, output, 0)
}

// ---------- Review: a film, and a take ----------

// Stretches of numbers in a row (from, to) for which `test` is true.
fn stretches(from: usize, to: usize, test: impl Fn(usize) -> bool) -> Vec<(usize, usize)> {
    let hits: Vec<usize> = (from..to).filter(|n| test(*n)).collect();
    hits.chunk_by(|a, b| b - a == 1).map(|run| (run[0], run[run.len() - 1] + 1)).collect()
}

// What is wrong with the picture of a film. plan_end: where the plan ends (None: the shots are the cuts that were found).
fn picture_faults(reel: &Reel, shots: &[ReviewShot], clear: &[[f64; 2]], plan_end: Option<f64>, texts: &[ReadText]) -> Vec<Fault> {
    let mut faults = Vec::new();
    let count = reel.frames.len();
    let frame = 1.0 / reel.fps;
    let shot_at = |time: f64| shots.iter().rev().find(|s| s.start <= time + 0.5 * frame).or(shots.first());
    let held = |shot: Option<&ReviewShot>| shot.and_then(|s| s.hold).unwrap_or(0.0) + 0.1;
    if let Some(end) = plan_end.filter(|end| (end - reel.length()).abs() > 0.15) {
        faults.push(fault("length-off", "P1", None, [end.min(reel.length()), end.max(reel.length())], format!("the picture is {} s long and the plan {} s", round(reel.length()), round(end)), "render again, or correct the plan's times"));
    }
    // The first thing a viewer sees.
    let begin = reel.frame(0.3).max(1).min(count);
    let empty = reel.runs(0, begin, |f| f.black() || f.flat());
    let opens_empty = empty.first() == Some(&(0, begin));
    if opens_empty {
        faults.push(fault("empty-opening", "P1", shots.first(), [0.0, 0.3], "the first 0.3 s show an empty frame, which is also what a feed shows before it plays".into(), "start on the picture: no fade in from black, and no title that waits"));
    }
    // A shot with a `hold` may be black for that long. It excuses its own frames, not black that goes on in the next shot.
    let mut black: Vec<bool> = reel.frames.iter().map(ReelFrame::black).collect();
    for (n, shot) in shots.iter().enumerate().filter(|(_, s)| s.hold.is_some()) {
        let until = shots.get(n + 1).map_or(count, |next| reel.frame(next.start));
        for (from, to) in reel.runs(reel.frame(shot.start), until, ReelFrame::black).into_iter().filter(|(from, to)| reel.time(to - from) <= held(Some(shot))) {
            black[from..to].fill(false);
        }
    }
    for (from, to) in stretches(0, count, |n| black[n]) {
        let (at, seconds) = ([reel.time(from), reel.time(to)], reel.time(to - from));
        let shot = shot_at(at[0]);
        // A film may end in black for a second.
        if seconds < if to == count { 1.2 } else { 0.4 } || (from == 0 && opens_empty && seconds < 1.0) {
            continue;
        }
        faults.push(fault("black", if seconds >= 1.0 { "P0" } else { "P1" }, shot, at, format!("black for {} s", round(seconds)), "give the shot a picture, or cut the time out; black that is meant needs a `hold`"));
    }
    for (from, to) in reel.strays() {
        let inside = |s: &[ReviewShot]| s[1].start < s[0].end - 1.5 * frame && reel.time(from) >= s[1].start - frame && reel.time(to) <= s[0].end + frame;
        if !shots.windows(2).any(inside) {
            faults.push(fault("flash-frame", "P1", shot_at(reel.time(from)), [reel.time(from), reel.time(to)], format!("{} frame{} of another picture", to - from, if to - from == 1 { "" } else { "s" }), "trim the clip there: a cut that is a frame off shows the wrong shot"));
        }
    }
    for (n, shot) in shots.iter().enumerate() {
        let (from, to) = (reel.frame(clear[n][0]), reel.frame(clear[n][1]).max(reel.frame(clear[n][0]) + 1).min(count));
        if from >= to {
            continue;
        }
        let black = |run: &(usize, usize)| reel.frames[run.0].black() || (run.0 == 0 && opens_empty && reel.time(run.1) < 1.0);
        // Nothing changes for too long; or footage that stops dead before its shot is over.
        let limit = held(Some(shot)).max(DEAD_TIME);
        for run in reel.still(from, to).into_iter().filter(|run| reel.time(run.1 - run.0) > limit && !black(run)) {
            let hold = shot.hold.map_or(String::new(), |h| format!(" (`hold` is {h} s)"));
            faults.push(fault("frozen", "P1", Some(shot), [reel.time(run.0), reel.time(run.1)], format!("nothing changes for {} s{hold}", round_to(reel.time(run.1 - run.0), 1)), "shorten the shot, move the camera or something in it, or say how long it is meant to stand still with `hold`"));
        }
        if let Some(run) = reel.stops(from, to).filter(|run| reel.time(run.1 - run.0) > held(Some(shot)).max(0.5) && !black(run) && !faults.iter().any(|f| f.code == "frozen" && f.shot.as_deref() == Some(&shot.id))) {
            faults.push(fault("frozen", "P1", Some(shot), [reel.time(run.0), reel.time(run.1)], format!("the picture moves, then stops dead for {} s", round_to(reel.time(run.1 - run.0), 1)), "the clip is shorter than its shot: shorten the shot, slow the clip down, or use a longer take"));
        }
        // Too dark to see: even its brightest spots are dark. A card with words is not (its words were read).
        let mut bright: Vec<u8> = reel.frames[from..to].iter().step_by(3).map(|f| f.bright(0.003)).collect();
        bright.sort_unstable();
        let middle = bright[bright.len() / 2];
        if middle < 40 && reel.time(to - from) >= 0.5 && !reel.frames[(from + to) / 2].black() && !reel.frames[(from + to) / 2].flat() && !texts.iter().any(|t| t.shot == n && t.read >= 0.5) {
            faults.push(fault("too-dark", "P1", Some(shot), clear[n], format!("the brightest parts are at {}% of white", js_round(f64::from(middle) / 2.55)), "light the subject, or raise the exposure: on a phone in daylight this is a black screen"));
        }
        if let Some((a, b)) = reel.flicker(from, to) {
            faults.push(fault("flicker", "P1", Some(shot), [reel.time(a), reel.time(b)], "the light goes up and down more than 4 times a second".into(), "use another take, or smooth it; a strobe that is meant can hurt viewers"));
        }
    }
    // Cuts where the plan has none (well over the size at which one is found: a planned pop or flash is smaller).
    if plan_end.is_some() {
        for cut in reel.meter.cuts(UNPLANNED).into_iter().map(|f| reel.time(f)) {
            let near = shots.windows(2).any(|s| cut >= s[0].end.min(s[1].start) - 2.5 * frame && cut <= s[0].end.max(s[1].start) + 2.5 * frame);
            // The edges of a stray frame or a black stretch are that fault, not another one.
            let known = faults.iter().any(|f| ["flash-frame", "black", "empty-opening"].contains(&f.code) && f.at.iter().any(|at| (at - cut).abs() < 0.2));
            if !near && !known && cut > 0.1 && cut < reel.length() - 0.05 {
                faults.push(fault("unplanned-cut", "P1", shot_at(cut), [cut, cut], format!("the picture changes at {} s, inside the shot", round(cut)), "look at the shot: the take has a cut in it (trim to one side of it), or the plan's times are off"));
            }
        }
    }
    faults
}

const UNPLANNED: f64 = 0.45;
const UNRELATED: f64 = 0.05; // SigLIP: under this, words and a picture have nothing to do with each other (0.07 to 0.22 when they do)

// Hard cuts between two views that hardly differ (a jump cut), or two views of one place in other colors.
fn neighbour_faults(reel: &Reel, shots: &[ReviewShot], vectors: Option<&[Vec<f32>]>) -> Vec<Fault> {
    let mut faults = Vec::new();
    for (n, pair) in shots.windows(2).enumerate() {
        let cut = reel.frame(pair[1].start);
        if pair[0].end > pair[1].start + 1.5 / reel.fps || cut < 6 || cut + 6 >= reel.frames.len() {
            continue;
        }
        // The frame where the picture changes most is the cut (a plan's time may be a frame or two off).
        let change = |frame: usize| reel.frames[frame].change(&reel.frames[frame - 1]);
        let cut = (cut - 2..=cut + 2).max_by(|a, b| change(*a).total_cmp(&change(*b))).unwrap_or(cut);
        let usual = (change(cut - 2) + change(cut - 3) + change(cut + 2) + change(cut + 3)) / 4.0;
        let (a, b) = (&reel.frames[cut - 1], &reel.frames[cut]);
        let at = [reel.time(cut), reel.time(cut)];
        let light = |s: &ReelFrame| s.cells.iter().map(|c| f32::from(*c)).collect::<Vec<_>>();
        let (la, lb) = (light(a), light(b));
        // Cards share an empty ground; a picture has detail everywhere.
        let middle = a.bright(0.5);
        let detailed = a.cells.iter().filter(|c| c.abs_diff(middle) > 8).count() * 2 > a.cells.len();
        let moved = a.cells.iter().zip(&b.cells).filter(|(a, b)| a.abs_diff(**b) > 12).count() as f64 / a.cells.len() as f64;
        let same_view = detailed && alike(&la, &lb) > 0.85;
        if same_view && moved > 0.06 && change(cut) > 3.0 * usual {
            faults.push(fault("jump-cut", "P1", Some(&pair[1]), at, format!("the shot before it has almost the same view: {}% of the picture jumps", js_round(moved * 100.0)), "change the size or the angle clearly, put another shot between them, or join them into one"));
        }
        let similar: f64 = vectors.map_or(0.0, |v| v[n].iter().zip(&v[n + 1]).map(|(a, b)| f64::from(a * b)).sum());
        let ([_, a1, b1], [_, a2, b2]) = (lab(a.color), lab(b.color));
        let apart = (a1 - a2).hypot(b1 - b2);
        // Two parts of one place may have other colors; one view may not.
        if (same_view && apart > 10.0) || (detailed && similar > 0.8 && apart > 15.0) {
            faults.push(fault("color-jump", if same_view { "P1" } else { "P2" }, Some(&pair[1]), at, format!("it looks like the same scene as the shot before, in other colors ({} apart; under 5 is not seen)", js_round(apart)), "grade the two shots to match, or make one again with the other as its reference"));
        }
    }
    faults
}

// A shot whose picture fits what another shot should show better than what it should show itself.
fn see_faults(shots: &[ReviewShot], vectors: &[Vec<f32>], clear: &[[f64; 2]]) -> Result<Vec<Fault>> {
    let described: Vec<usize> = (0..shots.len()).filter(|n| !shots[*n].see.trim().is_empty()).collect();
    if described.len() < 3 {
        return Ok(Vec::new());
    }
    let words: Vec<Vec<f32>> = described.iter().map(|n| words_vector(&shots[*n].see)).collect::<Result<_>>()?;
    let fits = |picture: usize, see: usize| vectors[described[picture]].iter().zip(&words[see]).map(|(a, b)| f64::from(a * b)).sum::<f64>();
    let mut faults = Vec::new();
    for (k, n) in described.iter().enumerate() {
        // Compared with how well the other pictures fit these words: some words fit every picture.
        let others = (0..described.len()).filter(|o| *o != k).map(|o| fits(o, k));
        let usual = others.clone().sum::<f64>() / (described.len() - 1) as f64;
        if fits(k, k) < (usual - 0.02).max(UNRELATED) {
            let better = (0..described.len()).filter(|o| *o != k).max_by(|a, b| fits(*a, k).total_cmp(&fits(*b, k))).unwrap_or(k);
            faults.push(fault("see-mismatch", "P2", Some(&shots[*n]), clear[*n], if fits(better, k) > fits(k, k) { format!("\"{}\" fits \"{}\" better than this shot", short(&shots[*n].see, 60), shots[described[better]].id) } else { format!("the picture does not look like \"{}\"", short(&shots[*n].see, 60)) }, "look at it: does a stranger see what `see` says?"));
        }
    }
    Ok(faults)
}

/// Review a finished film against its plan. Writes shots.png (the start and middle of every shot), cuts.png (frame by
/// frame across every cut), phone.png (the film as big as on a phone) and timeline.png (words, sounds and loudness
/// against the cuts) into `folder`, and measures what is wrong. With no shots, the cuts that are found divide the film.
/// Answers { pictures, faults: [{ code, level, shot, at, evidence, fix }], unseen }.
pub fn review_cut(video: &str, shots: &[ReviewShot], folder: &str) -> Result<Value> {
    let details = require_video(&require_file(video)?)?;
    fs::create_dir_all(folder)?;
    let fps = steady_fps(video)?;
    let rate = fps.unwrap_or(if details.fps > 0.0 { details.fps } else { 30.0 });
    let length = match picture_length(video) {
        0.0 => details.duration,
        length => length,
    };
    let planned = !shots.is_empty();
    let plan_end = shots.last().map(|s| s.end);
    let shots: Vec<ReviewShot> = if planned {
        shots.iter().filter(|s| s.start < length - 0.5 / rate).cloned().collect() // a plan may go on after the film ends
    } else {
        let mut edges = vec![0.0];
        edges.extend(scenes(video, 0.3)?.cuts.into_iter().filter(|c| *c < length));
        edges.push(length);
        edges.windows(2).enumerate().map(|(n, pair)| ReviewShot { id: format!("{}", n + 1), start: pair[0], end: pair[1], ..Default::default() }).collect()
    };
    let shots = shots.as_slice();
    if shots.is_empty() {
        bail!("The film ends ({length} s) before the plan's first shot starts.");
    }
    if let Some(shot) = shots.iter().find(|s| s.end <= s.start) {
        bail!("Shot \"{}\" ends ({}) before it starts ({}).", shot.id, shot.end, shot.start);
    }
    // The part of each shot with no transition over it.
    let clear: Vec<[f64; 2]> = (0..shots.len())
        .map(|n| {
            let from = if n > 0 { shots[n].start.max(shots[n - 1].end) } else { shots[n].start };
            let to = shots.get(n + 1).map_or(shots[n].end, |next| shots[n].end.min(next.start));
            if to > from { [from, to] } else { [shots[n].start, shots[n].end] }
        })
        .collect();
    let upright = f64::from(details.height) > 1.5 * f64::from(details.width);
    let mut unseen: Vec<String> = Vec::new();
    // The sound and the words on screen are read at the same time (each keeps other parts of the computer busy).
    let has_text = shots.iter().any(|s| s.text.as_ref().is_some_and(|t| !t.trim().is_empty()));
    let (heard, texts) = std::thread::scope(|scope| {
        let sound = details.has_audio.then(|| scope.spawn(|| hear_film(video, folder)));
        let texts = if has_text && is_model_installed("read") { read_texts(video, &details, shots, &clear, rate) } else { Ok(Vec::new()) };
        (sound.map(|s| s.join().unwrap_or_else(|_| Err(anyhow!("The sound check stopped.")))).transpose(), texts)
    });
    let (heard, mut texts) = (heard?, texts?);
    let plan = Plan::new(shots, &clear, rate, (length * rate).round().max(1.0) as usize, upright);
    let mut followed: Vec<Followed> = texts.iter_mut().filter_map(|t| t.followed.take()).collect();
    let reel = Reel::read(video, &details, fps, &plan.keep(), &mut followed)?;
    let mut followed = followed.into_iter();
    for text in texts.iter_mut().filter(|t| t.read > 0.0) {
        text.followed = followed.next();
    }

    let mut faults = picture_faults(&reel, shots, &clear, plan_end, &texts);
    faults.extend(text_faults(&reel, shots, &texts, upright));
    // What each shot's middle shows, when the vision model is installed.
    let vectors = if is_model_installed("vision") && shots.len() > 1 {
        let middles: Vec<&RgbaImage> = plan.shots.iter().skip(1).step_by(2).map(|(frame, _)| reel.kept.get(frame).or_else(|| reel.kept.values().next()).context("No frame was kept.")).collect::<Result<_>>()?;
        Some(vision_vectors(&middles)?)
    } else {
        unseen.push(format!("whether neighbouring shots match in color, and whether each fits its `see`: {CLI} install vision measures both"));
        None
    };
    faults.extend(neighbour_faults(&reel, shots, vectors.as_deref()));
    if let Some(vectors) = &vectors {
        faults.extend(see_faults(shots, vectors, &clear)?);
    }
    match &heard {
        Some(heard) => faults.extend(sound_faults(heard, shots, length)),
        None => faults.push(fault("silent", "P1", None, [0.0, length], "the file has no sound".into(), "give it a line, sounds, ambience or music")),
    }
    faults.sort_by(|a, b| a.level.cmp(b.level).then(a.at[0].total_cmp(&b.at[0])));

    let mut pictures = plan.save(&reel, folder, upright)?;
    let timeline = file_in(folder, "timeline.png");
    draw_timeline(&timeline, shots, heard.as_ref(), &faults, length)?;
    pictures.insert("timeline".into(), json!(timeline));

    if has_text && !is_model_installed("read") {
        unseen.push(format!("the words on screen: {CLI} install read checks that they are there, big enough, readable and long enough"));
    } else if shots.iter().filter_map(|s| s.text.as_ref()).flat_map(|t| t.lines()).any(|t| !t.trim().is_empty() && !looks_like_text(t)) {
        unseen.push("words on screen in this alphabet: read them in phone.png".into());
    } else if !planned {
        unseen.push("words on screen and shots held on purpose: give the plan (--shots) to have them checked".into());
    }
    if details.has_audio && !is_model_installed("whisper") {
        unseen.push(format!("whether the voice is covered or cut: {CLI} install whisper hears the words"));
    }
    unseen.push("whether a stranger understands each shot, whether the right thing moves, hands and faces, lip sync, whether each sound fits what is seen, and whether the story lands: look at the pictures".into());
    Ok(json!({ "pictures": pictures, "faults": faults, "unseen": unseen }))
}

/// Review one take (a generated clip), against the still it was made from when there is one: black, frozen or flickering
/// stretches, a cut nobody asked for, a picture that gets soft, and one that leaves the still. Writes a strip of the take
/// next to it (<clip>-review.png), or into `folder`. Answers { duration, use, strip, faults, unseen }; `use` is the part
/// between its bad ends.
pub fn review_clip(clip: &str, still: Option<&str>) -> Result<Value> {
    review_take(clip, still, None)
}

fn review_take(clip: &str, still: Option<&str>, folder: Option<&str>) -> Result<Value> {
    let details = require_video(&require_file(clip)?)?;
    let fps = steady_fps(clip)?;
    let rate = fps.unwrap_or(if details.fps > 0.0 { details.fps } else { 30.0 });
    let count = ((picture_length(clip) * rate).round() as usize).max(1);
    // 8 frames for the strip, from the first to the last.
    let shown: Vec<usize> = (0..CUT_TILES).map(|n| n * (count - 1) / (CUT_TILES - 1)).collect();
    let keep = shown.iter().map(|n| (*n, 376)).collect();
    let reel = Reel::read(clip, &details, fps, &keep, &mut [])?;
    let count = reel.frames.len();
    let whole = [0.0, reel.length()];
    let mut faults = Vec::new();
    let mut good = (0, count); // the part between its bad ends
    let mut leave_out = |from: usize, to: usize| {
        if from <= good.0 + 2 { good.0 = to.max(good.0) } else if to + 2 >= good.1 { good.1 = from.min(good.1) }
    };
    for (from, to) in reel.runs(0, count, |f| f.black() || f.flat()) {
        if to - from >= 2 {
            faults.push(fault("black", if reel.time(to - from) >= 1.0 { "P0" } else { "P1" }, None, [reel.time(from), reel.time(to)], format!("{} s of empty picture", round(reel.time(to - from))), "make another take, or trim it off"));
            leave_out(from, to);
        }
    }
    for (from, to) in reel.still(0, count) {
        let seconds = reel.time(to - from);
        if to - from == count && count > 1 {
            faults.push(fault("frozen", "P0", None, whole, "nothing moves in the whole take".into(), "make another take, with one clear thing that moves; or use the still with a camera move"));
        } else if seconds >= 1.0 && !reel.frames[from].black() {
            faults.push(fault("frozen", "P1", None, [reel.time(from), reel.time(to)], format!("nothing moves for {} s", round_to(seconds, 1)), "trim it off, or make another take"));
            leave_out(from, to);
        }
    }
    if let Some((from, to)) = reel.stops(0, count).filter(|_| !faults.iter().any(|f| f.code == "frozen")) {
        faults.push(fault("frozen", "P1", None, [reel.time(from), reel.time(to)], format!("the picture moves, then stops dead for {} s", round_to(reel.time(to - from), 1)), "trim it off, or make another take"));
        leave_out(from, to);
    }
    for cut in reel.meter.cuts(0.3).into_iter().filter(|f| *f > 1) {
        let at = [reel.time(cut), reel.time(cut)];
        faults.push(fault("unasked-cut", "P0", None, at, format!("the picture becomes another one at {} s", round(at[0])), "use only the part before or after it, or make another take; ask for \"one continuous shot\""));
    }
    if let Some((from, to)) = reel.flicker(0, count) {
        faults.push(fault("flicker", "P1", None, [reel.time(from), reel.time(to)], "the light goes up and down more than 4 times a second".into(), "make another take with another seed"));
    }
    // A take that gets softer from its start to its end (models lose detail as they go).
    let sharp = |from: usize, to: usize| {
        let mut values: Vec<f64> = reel.frames[from..to].iter().map(|f| f.sharp).collect();
        values.sort_by(f64::total_cmp);
        values[values.len() / 2]
    };
    let light = |n: usize| reel.frames[n].cells.iter().map(|c| f32::from(*c)).collect::<Vec<_>>();
    let cut_inside = faults.iter().any(|f| f.code == "unasked-cut");
    if count >= 16 && !cut_inside && sharp(0, count / 5) > 0.02 {
        let kept = sharp(count - count / 5, count) / sharp(0, count / 5);
        // A picture that became another one (a camera that moves far) has another amount of detail.
        if kept < 0.6 && alike(&light(0), &light(count - 1)) > 0.4 {
            faults.push(fault("softens", "P1", None, [reel.time(count - count / 5), reel.length()], format!("the last part has {}% of the fine detail of the first", js_round(kept * 100.0)), "use the first part, or make a shorter take"));
        }
    }
    let mut unseen = vec!["whether the action happens, hands and faces, and things that melt or appear: look at the strip".to_string()];
    let mut tiles = Vec::new();
    if let Some(still) = still {
        let picture = open_picture(still)?;
        let (width, height) = (reel.width as usize, reel.height as usize);
        // The still filling the clip's frame (a clip of another shape crops it).
        let filled = image::DynamicImage::ImageRgba8(picture.clone()).resize_to_fill(reel.width, reel.height, FilterType::Triangle).into_rgba8();
        let still_light = small_light(filled.as_raw(), width, height).light;
        let still_color = lab(middle_color(filled.as_raw()));
        let first = alike(&still_light, &light(0));
        if first < SAME_START {
            faults.push(fault("wrong-start", "P1", None, [0.0, reel.time(1)], format!("the first frame is not the still (they match {}%)", js_round(f64::from(first.max(0.0)) * 100.0)), "check that the take was made from this still"));
        }
        let last = lab(reel.frames[count - 1].color);
        let color = (still_color[1] - last[1]).hypot(still_color[2] - last[2]);
        if color > 12.0 && !cut_inside {
            faults.push(fault("color-drift", "P1", None, [0.0, reel.length()], format!("the colors end {} away from the still's (under 5 is not seen)", js_round(color)), "use the first part, or make another take"));
        }
        let ends = [reel.kept.get(&shown[CUT_TILES / 2]), reel.kept.get(&shown[CUT_TILES - 1]).or_else(|| reel.kept.values().next())];
        if is_model_installed("vision") {
            let mut looked = vec![&picture];
            looked.extend(ends.iter().flatten());
            let vectors = vision_vectors(&looked)?;
            let similar: f64 = vectors[0].iter().zip(&vectors[vectors.len() - 1]).map(|(a, b)| f64::from(a * b)).sum();
            if similar < DRIFT && first >= SAME_START && !cut_inside {
                faults.push(fault("drift", "P1", None, [reel.length() * 0.5, reel.length()], format!("the take ends on something else than the still shows (they match {} of 1)", round(similar)), "look at the strip: use the part that still matches, or make another take with a simpler action"));
            }
        } else {
            unseen.push(format!("whether the subject stays the same: {CLI} install vision measures it"));
        }
        // Letters that were not in the still: models write them into pictures.
        if is_model_installed("read") {
            let words = |picture: &RgbaImage| -> Result<Vec<TextLine>> { Ok(read_lines(&rgb_from(picture.as_raw()), picture.width(), picture.height())?.into_iter().filter(|l| looks_like_text(&l.text) && l.text.chars().count() >= 4).collect()) };
            // A still with letters of its own (signs, screens) reads another way at every moment.
            if !words(&picture)?.is_empty() {
                unseen.push("whether the letters in the picture stay right: look at the strip".into());
            } else if let Some(end) = grab_frame(clip, last_frame_time(clip, &details), Some(frame_width(&details, details.width.min(1280))))? {
                let end = RgbaImage::from_raw(end.width, end.height, end.pixels).context("Wrong frame size.")?;
                let lines = words(&end)?;
                let new: Vec<&str> = lines.iter().map(|l| l.text.as_str()).collect();
                if !new.is_empty() {
                    let big = lines.iter().any(|l| l.height > 0.03 * f64::from(end.width().min(end.height())));
                    faults.push(fault("unwanted-text", if big { "P1" } else { "P2" }, None, [0.0, reel.length()], format!("letters that are not in the still: \"{}\"", short(&new.join("\", \""), 80)), "make another take, or cover them; add real text in the film"));
                }
            }
        }
        tiles.push(tile_of(&picture, 376, "the still".into()));
    }
    let mut kept: Vec<usize> = reel.kept.keys().copied().collect();
    kept.sort_unstable();
    tiles.extend(kept.iter().map(|n| tile_of(&reel.kept[n], 376, format!("{:.2} s", reel.time(*n)))));
    let strip = match folder {
        Some(folder) => {
            fs::create_dir_all(folder)?;
            file_in(folder, "strip.png")
        }
        None => format!("{}-review.png", clip.rsplit_once('.').map_or(clip, |(name, _)| name)),
    };
    board(&tiles, if details.height > details.width { 9 } else { 4 }, &strip, Some(&base_name(clip)))?;
    faults.sort_by(|a, b| a.level.cmp(b.level).then(a.at[0].total_cmp(&b.at[0])));
    Ok(json!({ "duration": round(reel.length()), "use": { "from": round(reel.time(good.0)), "to": round(reel.time(good.1.max(good.0))) }, "strip": strip, "faults": faults, "unseen": unseen }))
}

const SAME_START: f32 = 0.75; // how alike (their light) the first frame and the still must be
const DRIFT: f64 = 0.78; // how alike (SigLIP) the end of a take and its still must be: 0.84 to 0.98 in real footage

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
            "review",
            Command::new(
                "review <film> [--shots shots.json] [--output folder]  (what is wrong with a finished film, measured, and four pictures to look at; shots.json: [{ id, start, end, see, hold, text }])",
                |a| {
                    let film = require_file(a.arg(0))?;
                    let shots: Vec<ReviewShot> = a.flag("shots").map(read_json_as).transpose()?.unwrap_or_default();
                    let folder = run_folder("review", &film, a.flag("output"))?;
                    let mut out = answer(review_cut(&film, &shots, &folder)?)?;
                    out.insert("next".into(), json!("Read the pictures, then fix P0 and P1 faults."));
                    Ok(out)
                },
            ),
        ),
        (
            "take",
            Command::new("take <clip> [--still still.png] [--output folder]  (what is wrong with one generated clip, measured, and a strip to look at)", |a| {
                let clip = require_file(a.arg(0))?;
                let folder = run_folder("take", &clip, a.flag("output"))?;
                answer(review_take(&clip, a.flag("still"), Some(&folder))?)
            }),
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
