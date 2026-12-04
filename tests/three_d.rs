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
    let arabic = cli(&["3d", "title", &file("x.png"), "--text", "مرحبا"]);
    assert!(arabic.code == 1 && arabic.stderr.contains("no letters"), "{}", arabic.stderr);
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
