//! The 3d area: scene scripts, 3D titles and turntables rendered by headless Blender, and finding Blender.
//! (The file is three_d.rs, as a test name cannot start with a digit.) Run with: cargo test --test three_d

mod common;

use common::*;
use joedit::areas::{picture, three_d, video};
use std::fs;
use std::path::Path;

#[test]
fn title_renders_3d_letters_at_the_asked_size() {
    if !has_blender() {
        return skip("Blender not found");
    }
    let result = ok_json(&["3d", "title", &file("title3d.png"), "--text", "HELLO", "--width", "320", "--height", "180"]);
    assert_eq!(result["output"], file("title3d.png"));
    let info = picture::info(&file("title3d.png")).unwrap();
    assert_eq!((info.width, info.height, info.format.as_str()), (320, 180, "PNG"));
    // The letters in the middle are brighter than the dark background in the corner.
    assert!(mean(&file("title3d.png"), Some("120x40+100+50")) > mean(&file("title3d.png"), Some("40x30+0+0")) + 0.05);
    assert_eq!(cli(&["3d", "title", &file("x.png")]).code, 1); // no --text
}

#[test]
fn render_runs_a_scene_script_and_animates_it() {
    if !has_blender() {
        return skip("Blender not found");
    }
    fs::write(file("scene.py"), "ball = shape(\"sphere\", size=1, material=material(\"#FF3B30\"))\nkeyframe(ball, \"location\", {1: (-2, 0, 0.5), FRAMES: (2, 0, 0.5)})").unwrap();
    let result = ok_json(&["3d", "render", &file("scene.py"), &file("scene.mp4"), "--duration", "0.5", "--width", "320", "--height", "180", "--draft"]);
    assert_eq!(result["frames"], 15);
    let details = video::info(&file("scene.mp4")).unwrap();
    assert_eq!((details.width, details.height), (160, 90)); // draft = half size
    frame_at(&file("scene.mp4"), 0.0, &file("scene-start.png"));
    frame_at(&file("scene.mp4"), 0.45, &file("scene-end.png"));
    assert!(region_diff(&file("scene-start.png"), &file("scene-end.png"), "160x90+0+0") > 0.02);
}

#[test]
fn frame_renders_one_moment_of_the_full_length_scene_and_print_output_comes_back() {
    if !has_blender() {
        return skip("Blender not found");
    }
    fs::write(file("frames.py"), "shape(\"cube\")\nprint(\"frames\", FRAMES)\n").unwrap();
    let result = ok_json(&[
        "3d", "render", &file("frames.py"), &file("frame30.png"), "--duration", "2", "--frame", "30", "--fps", "30", "--width", "160", "--height", "90", "--draft",
    ]);
    assert_eq!(result["printed"], serde_json::json!(["frames 60"]));
}

#[test]
fn blender_is_found_in_the_windows_install_folders_newest_version_first() {
    let root = file("Blender Foundation");
    for version in ["Blender 4.2", "Blender 4.10", "Blender 5.0", "Blender 3.6"] {
        fs::create_dir_all(Path::new(&root).join(version)).unwrap();
        if version != "Blender 5.0" {
            fs::write(Path::new(&root).join(version).join("blender.exe"), "").unwrap(); // 5.0 is half-uninstalled
        }
    }
    let found: Vec<String> = three_d::windows_blenders(&root)
        .iter()
        .map(|p| Path::new(p).parent().unwrap().file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(found, ["Blender 4.10", "Blender 4.2", "Blender 3.6"]);
}

#[test]
fn a_broken_scene_script_reports_its_own_line() {
    if !has_blender() {
        return skip("Blender not found");
    }
    fs::write(file("broken.py"), "shape(\"pyramid\")\n").unwrap();
    let result = cli(&["3d", "render", &file("broken.py"), &file("x.png")]);
    assert_eq!(result.code, 1);
    assert!(result.stderr.contains("broken.py\", line 1"), "{}", result.stderr);
    assert!(result.stderr.contains("Unknown shape 'pyramid'"), "{}", result.stderr);
}

#[test]
fn title_colors_are_exact_and_follow_the_brand() {
    if !has_blender() {
        return skip("Blender not found");
    }
    // White is white (not 197 grey), and the brand's background is exactly its color, like in 2D graphics.
    ok(&["3d", "title", &file("white3d.png"), "--text", "HI", "--background=#FFFFFF", "--width", "160", "--height", "90"]);
    assert_eq!(pixel(&file("white3d.png"), 2, 2), "srgb(255,255,255)");
    fs::write(file("brand3d.json"), r##"{"colors": {"background": "#101820", "primary": "#FF5A36", "text": "#F2E9DC"}, "fonts": {"heading": "Bebas Neue", "body": "Inter"}}"##).unwrap();
    ok(&["3d", "title", &file("brand3d.png"), "--text", "HI", "--brand", &file("brand3d.json"), "--width", "160", "--height", "90"]);
    assert_eq!(pixel(&file("brand3d.png"), 2, 2), "srgb(16,24,32)");
}

#[test]
fn title_fonts_by_name_and_long_subtitles_fit() {
    if !has_blender() {
        return skip("Blender not found");
    }
    // "Bebas Neue" (the name used everywhere else) and "BebasNeue" are the same font.
    ok(&["3d", "title", &file("bebas1.png"), "--text", "HI", "--font", "Bebas Neue", "--width", "160", "--height", "90"]);
    ok(&["3d", "title", &file("bebas2.png"), "--text", "HI", "--font", "BebasNeue", "--width", "160", "--height", "90"]);
    assert!(region_diff(&file("bebas1.png"), &file("bebas2.png"), "160x90+0+0") < 0.01);
    let unknown = cli(&["3d", "title", &file("x.png"), "--text", "HI", "--font", "Comic Sansz"]);
    assert!(unknown.code == 1 && unknown.stderr.contains("Unknown font"), "{}", unknown.stderr);
    let chinese = cli(&["3d", "title", &file("x.png"), "--text", "你好"]);
    assert!(chinese.code == 1 && chinese.stderr.contains("no letters"), "{}", chinese.stderr);
    // A long subtitle is made smaller to fit: the frame's left and right edges look the same as with none.
    let long = "Built for every day, in every kind of weather, by people who care about the details";
    ok(&["3d", "title", &file("sub-none.png"), "--text", "AERO", "--width", "320", "--height", "180"]);
    ok(&["3d", "title", &file("sub-long.png"), "--text", "AERO", "--subtitle", long, "--width", "320", "--height", "180"]);
    assert!(region_diff(&file("sub-none.png"), &file("sub-long.png"), "8x60+0+100") < 0.02, "the subtitle runs off the left edge");
    assert!(region_diff(&file("sub-none.png"), &file("sub-long.png"), "8x60+312+100") < 0.02, "the subtitle runs off the right edge");
    assert!(region_diff(&file("sub-none.png"), &file("sub-long.png"), "200x40+60+110") > 0.01, "no subtitle");
}

#[test]
fn render_checks_its_settings_and_scripts_use_font_names() {
    if !has_blender() {
        return skip("Blender not found");
    }
    fs::write(file("words3d.py"), "text3d(\"HI\", font=\"Bebas Neue\")\n").unwrap();
    ok(&["3d", "render", &file("words3d.py"), &file("words3d.png"), "--width", "160", "--height", "90", "--draft"]);
    fs::write(file("badfont.py"), "text3d(\"HI\", font=\"Nope Sans\")\n").unwrap();
    let bad = cli(&["3d", "render", &file("badfont.py"), &file("x.png"), "--width", "160", "--height", "90", "--draft"]);
    assert!(bad.code == 1 && bad.stderr.contains("Unknown font 'Nope Sans'"), "{}", bad.stderr);
    let jpg = cli(&["3d", "render", &file("words3d.py"), &file("x.jpg"), "--transparent"]);
    assert!(jpg.code == 1 && jpg.stderr.contains("--transparent"), "{}", jpg.stderr);
    assert_eq!(cli(&["3d", "render", &file("words3d.py"), &file("x.png"), "--width", "0"]).code, 1);
    assert_eq!(cli(&["3d", "render", &file("words3d.py"), &file("x.mp4"), "--fps", "0"]).code, 1);
}

#[test]
fn turntable_spins_a_model() {
    if !has_blender() {
        return skip("Blender not found");
    }
    // A small pyramid written by hand as an .obj model.
    fs::write(file("pyramid.obj"), ["v -1 -1 0", "v 1 -1 0", "v 1 1 0", "v -1 1 0", "v 0 0 1.5", "f 1 2 5", "f 2 3 5", "f 3 4 5", "f 4 1 5", "f 1 4 3 2"].join("\n")).unwrap();
    let result = ok_json(&["3d", "turntable", &file("pyramid.obj"), &file("turn.mp4"), "--duration", "1", "--width", "320", "--height", "180", "--draft"]);
    assert_eq!(result["frames"], 30);
    near(video::info(&file("turn.mp4")).unwrap().duration, 1.0, 0.1);
}

// How many pixels of each row (top to bottom) are the title's purple.
fn purple_rows(path: &str) -> Vec<usize> {
    let picture = image::open(path).unwrap().to_rgb8();
    let purple = |[r, g, b]: [u8; 3]| b > 120 && b > g.saturating_add(50) && r < 210;
    (0..picture.height()).map(|y| (0..picture.width()).filter(|&x| purple(picture.get_pixel(x, y).0)).count()).collect()
}

// The rows where the letters are (more than a fifth of the widest row is purple), and the first and last rows with
// any purple at all.
fn letter_rows(rows: &[usize]) -> (usize, usize, usize, usize) {
    let widest = *rows.iter().max().unwrap();
    assert!(widest > 50, "no title ({widest} purple pixels in the widest row)");
    let full = |count: &usize| *count > widest / 5;
    let any = |count: &usize| *count > 0;
    (rows.iter().position(full).unwrap(), rows.iter().rposition(full).unwrap(), rows.iter().position(any).unwrap(), rows.iter().rposition(any).unwrap())
}

#[test]
fn title_letters_have_no_spikes() {
    if !has_blender() {
        return skip("Blender not found");
    }
    // Bebas Neue's "A" has a tiny back-and-forth step in its outline, which a bevel turned into a spike hanging
    // below the letter. Now there is no purple below the letters' last full row, only the white backdrop.
    ok(&["3d", "title", &file("ava.png"), "--text", "AVA", "--color", "#7C5CFF", "--background", "#FFFFFF", "--width", "640", "--height", "360"]);
    let (_, bottom, _, last) = letter_rows(&purple_rows(&file("ava.png")));
    assert!(last - bottom <= 4, "purple reaches {} rows below the letters (a spike)", last - bottom);
    // A rough hand-drawn font (thousands of tiny wiggles) stays inside its letters too.
    let rough = ["/System/Library/Fonts/Supplemental/Chalkduster.ttf", "C:\\Windows\\Fonts\\CHILLER.TTF"].into_iter().find(|f| Path::new(f).exists());
    if let Some(font) = rough {
        ok(&["3d", "title", &file("rough.png"), "--text", "BRAND", "--color", "#7C5CFF", "--font", font, "--background", "#FFFFFF", "--width", "640", "--height", "360"]);
        let (top, bottom, first, last) = letter_rows(&purple_rows(&file("rough.png")));
        assert!(top - first <= 12 && last - bottom <= 12, "spikes: purple from row {first} to {last}, the letters from {top} to {bottom}");
    }
}

#[test]
fn a_white_backdrop_keeps_a_white_model_visible() {
    if !has_blender() {
        return skip("Blender not found");
    }
    // A white world lit the scene so brightly that a white cube on white was pure white.
    let cube = ["v -1 -1 -1", "v 1 -1 -1", "v 1 1 -1", "v -1 1 -1", "v -1 -1 1", "v 1 -1 1", "v 1 1 1", "v -1 1 1"];
    let faces = ["f 1 2 3 4", "f 5 8 7 6", "f 1 5 6 2", "f 2 6 7 3", "f 3 7 8 4", "f 4 8 5 1"];
    fs::write(file("cube.obj"), [&cube[..], &faces[..]].concat().join("\n")).unwrap();
    ok(&["3d", "turntable", &file("cube.obj"), &file("white-cube.png"), "--background", "#FFFFFF", "--width", "320", "--height", "180"]);
    assert_eq!(pixel(&file("white-cube.png"), 2, 2), "srgb(255,255,255)"); // the backdrop is exactly white
    let middle = mean(&file("white-cube.png"), Some("100x100+110+50"));
    assert!(middle < 0.9, "the white cube disappears into the white backdrop (brightness {middle})");
    assert!(mean(&file("white-cube.png"), Some("20x170+0+5")) > 0.97, "the backdrop is not white at the sides");
}

#[test]
fn right_to_left_and_joined_scripts_are_refused_with_a_way_that_works() {
    // Blender's 3D text does no shaping: Arabic would come out unjoined and backwards, so it is refused before
    // Blender starts, pointing at the 2D title (not at another font, which would not help).
    for text in ["مرحبا بكم", "שלום", "नमस्ते", "สวัสดี"] {
        assert!(three_d::unshaped_script(text).is_some(), "{text}");
        let refused = cli(&["3d", "title", &file("x.png"), "--text", text]);
        let error = refused.stderr.lines().next().unwrap_or("");
        assert!(refused.code == 1 && error.contains("graphics title") && !error.contains("--font"), "{}", refused.stderr);
    }
    for text in ["HELLO", "Grüße", "Привет", "你好", "こんにちは", "Ελληνικά"] {
        assert_eq!(three_d::unshaped_script(text), None, "{text}");
    }
    if !has_blender() {
        return skip("Blender not found");
    }
    fs::write(file("arabic3d.py"), "text3d(\"مرحبا\")\n").unwrap();
    let script = cli(&["3d", "render", &file("arabic3d.py"), &file("x.png"), "--width", "160", "--height", "90", "--draft"]);
    assert!(script.code == 1 && script.stderr.contains("graphics title"), "{}", script.stderr);
}
