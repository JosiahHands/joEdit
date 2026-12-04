//! Look: lets the agent see results. Contact sheets and strips, scene cuts, picture comparison, colors,
//! search by meaning (SigLIP 2), objects and tracking (D-FINE), faces (YuNet), reading text (Florence-2)
//! and a one-file index of a folder of footage. AI models run with ONNX Runtime from .models/.
//!
//! SKELETON: every `todo!()` is to be filled in from areas/look.ts. Signatures are what the other areas use.

use crate::core::shared::*;

/// One picture on a board, with its label.
#[derive(Debug, Clone, PartialEq)]
pub struct Tile {
    pub pixels: Vec<u8>, // RGBA
    pub width: u32,
    pub height: u32,
    pub label: String,
}

/// Lay pictures out in a grid with their labels (and a title on top), and save it.
pub fn board(tiles: &[Tile], columns: usize, output: &str, title: Option<&str>) -> Result<()> {
    let _ = (tiles, columns, output, title);
    todo!("look::board")
}

/// The moments a sheet or strip shows.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Times {
    pub times: Vec<f64>,
}

/// A contact sheet: `count` frames spread over the video, each `width` wide, with their times.
pub fn sheet(input: &str, output: &str, count: usize, width: u32) -> Result<Times> {
    let _ = (input, output, count, width);
    todo!("look::sheet")
}

/// A strip of `count` frames between start and end.
pub fn strip(input: &str, output: &str, start: f64, end: f64, count: usize, width: u32) -> Result<Times> {
    let _ = (input, output, start, end, count, width);
    todo!("look::strip")
}

/// Where the shots change.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Scenes {
    pub cuts: Vec<f64>,
    pub count: usize,
}

/// Find the cuts between shots. threshold: 0.1 (sensitive) .. 0.6.
pub fn scenes(input: &str, threshold: f64) -> Result<Scenes> {
    let _ = (input, threshold);
    todo!("look::scenes")
}

/// How different two pictures are.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Comparison {
    pub difference: f64,
    pub same: bool,
}

/// Compare two pictures and save a picture of where they differ.
pub fn compare(first: &str, second: &str, output: &str) -> Result<Comparison> {
    let _ = (first, second, output);
    todo!("look::compare")
}

/// A search result: a file, and the time (pictures in a video) or range, with its score.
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

/// SigLIP vectors of pictures (cached in cache_file when given).
pub fn picture_vectors(pictures: &[String], cache_file: Option<&str>) -> Result<Vec<Vec<f32>>> {
    let _ = (pictures, cache_file);
    todo!("look::picture_vectors")
}

/// The SigLIP vector of a description.
pub fn words_vector(text: &str) -> Result<Vec<f32>> {
    let _ = text;
    todo!("look::words_vector")
}

/// How well a picture fits a description, 0..1.
pub fn match_score(picture: &[f32], words: &[f32]) -> f64 {
    let _ = (picture, words);
    todo!("look::match_score")
}

/// Options for `find`. Defaults: top 5, every 1 second.
#[derive(Debug, Clone, Default)]
pub struct FindOptions {
    pub top: Option<usize>,
    pub every: Option<f64>,
    pub sheet: Option<String>,
}

/// Search a video, a picture or a folder by meaning. Answers { query, searched, matches, sheet? }.
pub fn find(input: &str, query: &str, options: &FindOptions) -> Result<Answer> {
    let _ = (input, query, options);
    todo!("look::find")
}

/// The main colors of a picture or video (and a swatch picture). Answers { colors, swatch? }.
pub fn colors(input: &str, count: usize, swatch: Option<&str>) -> Result<Answer> {
    let _ = (input, count, swatch);
    todo!("look::colors")
}

/// A thing found in a picture: its label, how sure (0..1) and its box in pixels.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Thing {
    pub label: String,
    pub score: f64,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// The 80 kinds of things the objects model knows.
pub fn object_labels() -> Result<Vec<String>> {
    todo!("look::object_labels")
}

/// Options for `objects` and `faces`. what: only these labels. min: how sure (0..1). draw: save boxes on a picture.
#[derive(Debug, Clone, Default)]
pub struct ObjectsOptions {
    pub what: Option<Vec<String>>,
    pub min: Option<f64>,
    pub every: Option<f64>,
    pub draw: Option<String>,
}

/// Find things in a picture or video. Answers { every, checked, seen, draw? }.
pub fn objects(input: &str, options: &ObjectsOptions) -> Result<Answer> {
    let _ = (input, options);
    todo!("look::objects")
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

/// Follow one thing (person, face, car ...) through a video and write track.json.
/// Answers { label, points, start, end, coverage, others }.
pub fn track(input: &str, output: &str, what: &str, options: &TrackOptions) -> Result<Answer> {
    let _ = (input, output, what, options);
    todo!("look::track")
}

/// The things seen at one moment.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Seen {
    pub time: f64,
    pub things: Vec<Thing>,
}

/// The things (of these labels; "face" uses the faces model) seen every `every` seconds.
pub fn things_over_time(input: &str, what: &[String], every: f64, min: Option<f64>) -> Result<Vec<Seen>> {
    let _ = (input, what, every, min);
    todo!("look::things_over_time")
}

/// A line of text found in a picture, with its box in pixels.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextLine {
    pub text: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Read the text in a picture or video. Answers { every, checked, texts }.
pub fn read(input: &str, every: f64, draw: Option<&str>) -> Result<Answer> {
    let _ = (input, every, draw);
    todo!("look::read")
}

/// The parts of a footage index.
pub const INDEX_PARTS: &[&str] = &["cuts", "colors", "things", "faces", "text", "speech", "sounds"];

/// Options for `index`. Defaults: every 2 seconds, all parts whose models are installed.
#[derive(Debug, Clone, Default)]
pub struct IndexOptions {
    pub every: Option<f64>,
    pub only: Option<Vec<String>>,
}

/// One JSON log of all the footage in a folder (output default: index.json in it). Answers a summary.
pub fn index(folder: &str, output: Option<&str>, options: &IndexOptions) -> Result<Answer> {
    let _ = (folder, output, options);
    todo!("look::index")
}

/// Find faces (objects with what = ["face"]).
pub fn faces(input: &str, options: &ObjectsOptions) -> Result<Answer> {
    objects(input, &ObjectsOptions { what: Some(vec!["face".to_string()]), ..options.clone() })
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
            Command::new("faces <picture|video> [--min 0.6] [--every 1] [--draw boxes.png]  (needs: install faces)", |a| {
                let options = ObjectsOptions { what: None, min: a.number("min")?, every: Some(optional_number_flag(a, "every", 1.0)?), draw: a.flag_string("draw") };
                faces(&require_file(a.arg(0))?, &options)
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
