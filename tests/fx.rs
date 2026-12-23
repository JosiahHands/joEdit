//! fx: GPU effects, LUTs, the agent's own GLSL, transitions and galleries.
//! Run with: cargo test --test fx

mod common;

use common::*;
use joedit::areas::fx;
use joedit::strings;
use std::fs;
use std::sync::LazyLock;

// A 2 s clip of one color with a tone, another without sound, and a still, to check colors exactly.
static FX_FILES: LazyLock<()> = LazyLock::new(|| {
    run_ffmpeg(&[
        "-loglevel", "error", "-y", "-f", "lavfi", "-i", "color=c=0x204080:s=320x180:r=30:d=2", "-f", "lavfi", "-i", "sine=f=440:d=2",
        "-shortest", "-pix_fmt", "yuv420p", &file("fx-a.mp4"),
    ]);
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "color=c=0xE0C020:s=320x180:r=30:d=2", "-pix_fmt", "yuv420p", &file("fx-b.mp4")]);
    run_ffmpeg(&["-loglevel", "error", "-y", "-f", "lavfi", "-i", "color=c=0x204080:s=64x64", "-frames:v", "1", &file("fx-still.png")]);
});

fn fx_files() -> bool {
    if !has_gpu() {
        skip("no graphics chip");
        return false;
    }
    LazyLock::force(&FX_FILES);
    true
}

// The red, green and blue of a "srgb(r,g,b)" text.
fn channels(color: &str) -> Vec<i32> {
    regex::Regex::new(r"\d+").unwrap().find_iter(color).map(|m| m.as_str().parse().unwrap()).collect()
}

// A color within 6 of r, g, b.
fn near_color(actual: &str, r: i32, g: i32, b: i32) {
    let c = channels(actual);
    assert!((c[0] - r).abs() <= 6 && (c[1] - g).abs() <= 6 && (c[2] - b).abs() <= 6, "{actual} is not near {r},{g},{b}");
}

#[test]
fn raylib_is_included_for_every_system() {
    for (platform, arch) in [("darwin", "arm64"), ("win32", "x64"), ("linux", "x64"), ("linux", "arm64")] {
        assert!(fx::raylib_file(platform, arch).exists(), "{platform} {arch}");
    }
}

#[test]
fn list_names_the_effects_and_about_80_transitions() {
    let all = ok_json(&["fx", "list"]);
    let (effects, transitions) = (all["count"]["effects"].as_u64().unwrap(), all["count"]["transitions"].as_u64().unwrap());
    assert!(effects >= 40 && transitions >= 70, "{}", all["count"]);
    assert!(all["looks"]["bloom"].is_string() && all["particles"]["snow"].is_string());
    assert!(all["transitions"]["cross-zoom"].is_string() && all["transitions"]["whip-left"].is_string());
    // Settings read like the TypeScript catalog (whole numbers without ".0", lists with spaces).
    assert_eq!(all["looks"]["bloom"], "bright parts glow (bright footage: lower strength or raise threshold) (threshold=0.7, radius=16, strength=0.8)");
    assert_eq!(all["transitions"]["bounce"], "shadow_colour=0 0 0 0.6, shadow_height=0.075, bounces=3");
}

#[test]
fn apply_changes_every_frame_and_keeps_the_length_and_sound() {
    if !fx_files() {
        return;
    }
    let result = ok_json(&["fx", "apply", &file("fx-a.mp4"), &file("fx-inverted.mp4"), "--effect", "invert"]);
    assert_eq!(result["frames"], 60);
    assert!((result["made"]["duration"].as_f64().unwrap() - 2.0).abs() < 0.1 && result["made"]["hasAudio"] == true, "{result}");
    frame_at(&file("fx-inverted.mp4"), 1.0, &file("fx-inverted.png"));
    near_color(&pixel(&file("fx-inverted.png"), 100, 100), 0xdf, 0xbf, 0x7f);
    // amount 0.5 is halfway between the original and the effect
    ok(&["fx", "apply", &file("fx-still.png"), &file("fx-half.png"), "--effect", "invert", "--amount", "0.5"]);
    near_color(&pixel(&file("fx-half.png"), 10, 10), 128, 128, 128);
}

#[test]
fn apply_chains_effects_takes_settings_and_turns_a_picture_into_a_clip() {
    if !fx_files() {
        return;
    }
    ok(&["fx", "apply", &file("fx-still.png"), &file("fx-tinted.png"), "--effect", "bw,duotone", "--set", "dark=#000000,light=#FF0000"]);
    let c = channels(&pixel(&file("fx-tinted.png"), 10, 10));
    assert!(c[0] > 20 && c[0] < 40 && c[1] < 5 && c[2] < 5, "{c:?}"); // dark blue -> gray 0.21 -> red 0.11
    let clip = ok_json(&["fx", "apply", &file("fx-still.png"), &file("fx-snow.mp4"), "--effect", "snow", "--duration", "1.5"]);
    assert!((clip["made"]["duration"].as_f64().unwrap() - 1.5).abs() < 0.1, "{clip}");
    let wrong_setting = cli(&["fx", "apply", &file("fx-still.png"), &file("x.png"), "--effect", "bloom", "--set", "speed=2"]);
    assert!(wrong_setting.stderr.contains("bloom.radius"), "{}", wrong_setting.stderr);
    let unknown = cli(&["fx", "apply", &file("fx-still.png"), &file("x.png"), "--effect", "sparkle"]);
    assert!(unknown.stderr.contains("Unknown effect"), "{}", unknown.stderr);
}

#[test]
fn apply_runs_a_cube_lut_and_the_agents_own_glsl_with_line_numbers_on_errors() {
    if !fx_files() {
        return;
    }
    // A 2x2x2 LUT that swaps red and blue.
    fs::write(file("swap.cube"), "LUT_3D_SIZE 2\n0 0 0\n0 0 1\n0 1 0\n0 1 1\n1 0 0\n1 0 1\n1 1 0\n1 1 1\n").unwrap();
    ok(&["fx", "apply", &file("fx-still.png"), &file("fx-lut.png"), "--effect", "lut", "--lut", &file("swap.cube")]);
    near_color(&pixel(&file("fx-lut.png"), 10, 10), 0x80, 0x40, 0x20);
    fs::write(file("green.glsl"), "vec4 effect(vec2 uv) {\n  return vec4(0.0, 1.0, 0.0, 1.0);\n}\n").unwrap();
    ok(&["fx", "apply", &file("fx-still.png"), &file("fx-green.png"), "--effect", &file("green.glsl")]);
    near_color(&pixel(&file("fx-green.png"), 10, 10), 0, 255, 0);
    fs::write(file("broken.glsl"), "vec4 effect(vec2 uv) {\n  return pixel(uv) * nope;\n}\n").unwrap();
    let broken = cli(&["fx", "apply", &file("fx-still.png"), &file("x.png"), "--effect", &file("broken.glsl")]);
    assert!(regex::Regex::new(r"line 2.*nope").unwrap().is_match(&broken.stderr), "{}", broken.stderr);
}

#[test]
fn transition_overlaps_two_clips_and_crossfades_the_sound() {
    if !fx_files() {
        return;
    }
    let result = ok_json(&["fx", "transition", &file("fx-a.mp4"), &file("fx-b.mp4"), &file("fx-ab.mp4"), "--name", "fade", "--duration", "1"]);
    assert!((result["made"]["duration"].as_f64().unwrap() - 3.0).abs() < 0.1 && result["made"]["hasAudio"] == true, "{result}");
    for (time, [r, g, b]) in [(0.5, [0x20, 0x40, 0x80]), (2.5, [0xe0, 0xc0, 0x20])] {
        frame_at(&file("fx-ab.mp4"), time, &file("fx-ab.png"));
        near_color(&pixel(&file("fx-ab.png"), 100, 100), r, g, b);
    }
    frame_at(&file("fx-ab.mp4"), 1.5, &file("fx-ab.png")); // halfway: a blend of both
    near_color(&pixel(&file("fx-ab.png"), 100, 100), 0x80, 0x80, 0x50);
    let wrong = cli(&["fx", "transition", &file("fx-a.mp4"), &file("fx-b.mp4"), &file("x.mp4"), "--name", "fade", "--set", "nope=1"]);
    assert!(wrong.stderr.contains("no setting nope"), "{}", wrong.stderr);
}

#[test]
fn gallery_shows_every_effect_and_every_transition() {
    if !fx_files() {
        return;
    }
    assert!(ok_json(&["fx", "gallery", &file("fx-effects.png")])["count"].as_u64().unwrap() >= 40);
    let transitions = ok_json(&["fx", "gallery", &file("fx-transitions.png"), "--kind", "transitions", "--input", &file("fx-a.mp4")]);
    assert!(transitions["count"].as_u64().unwrap() >= 70 && transitions["made"]["width"].as_u64().unwrap() > 1000, "{transitions}");
    // Each transition's three moments sit in a light frame, so the groups stand apart: going down the first tile's
    // left edge, the first thing below the title is the frame, not a picture.
    let height = transitions["made"]["height"].as_u64().unwrap() as u32;
    let edge = rgba(&file("fx-transitions.png"), Some(&format!("1x{height}+9+0")));
    let below_title = edge.chunks(4).find(|p| p[..3] != [0x20, 0x20, 0x20]).unwrap().to_vec();
    assert_eq!(below_title, [0x70, 0x70, 0x78, 255]);
}

#[test]
fn transitions_refuse_no_length_and_report_the_real_length() {
    if !fx_files() {
        return;
    }
    // The agent's own: the second clip comes in from the left, up to `edge`.
    fs::write(file("own-wipe.glsl"), "uniform float edge = 1.0;\nvec4 transition(vec2 p) {\n  return p.x < edge * progress ? getToColor(p) : getFromColor(p);\n}\n").unwrap();
    let own = |set: &str| cli(&["fx", "transition", &file("fx-a.mp4"), &file("fx-b.mp4"), &file("fx-own.mp4"), "--name", &file("own-wipe.glsl"), "--duration", "1", "--set", set]);
    assert_eq!(own("edge=0.5").code, 0);
    assert!(own("nope=1").stderr.contains("Its settings: edge"));
    fs::write(file("own-wipe.glsl"), "vec4 effect(vec2 uv) { return pixel(uv); }").unwrap();
    assert!(own("").stderr.contains("vec4 transition(vec2 p)"));
    let zero = cli(&["fx", "transition", &file("fx-a.mp4"), &file("fx-b.mp4"), &file("x.mp4"), "--name", "fade", "--duration", "0"]);
    assert!(zero.code == 1 && zero.stderr.contains("more than 0"), "{}", zero.stderr);
    let result = ok_json(&["fx", "transition", &file("fx-still.png"), &file("fx-a.mp4"), &file("fx-still-a.mp4"), "--name", "cube", "--duration", "0.5"]);
    near(result["length"].as_f64().unwrap(), result["made"]["duration"].as_f64().unwrap(), 0.1);
}

#[test]
fn particles_over_a_see_through_picture_make_an_overlay() {
    if !fx_files() {
        return;
    }
    paint(&file("fx-clear.png"), 320, 180, |_, _| CLEAR);
    ok(&["fx", "apply", &file("fx-clear.png"), &file("fx-snow.png"), "--effect", "snow"]);
    let pixels = rgba(&file("fx-snow.png"), None);
    let flakes = pixels.chunks(4).filter(|p| p[3] > 200 && p[0] > 200).count();
    let clear = pixels.chunks(4).filter(|p| p[3] == 0).count();
    assert!(flakes > 20 && clear > pixels.len() / 8, "flakes {flakes}, clear {clear}");
    // As video, a .mov keeps the transparency.
    ok(&["fx", "apply", &file("fx-clear.png"), &file("fx-snow.mov"), "--effect", "snow", "--duration", "0.5"]);
    let format = joedit::core::shared::probe(&file("fx-snow.mov")).unwrap().streams[0].pix_fmt.clone().unwrap_or_default();
    assert!(format.starts_with("yuva"), "{format}");
    // On an opaque picture nothing turns see-through.
    ok(&["fx", "apply", &file("fx-still.png"), &file("fx-snow-still.png"), "--effect", "snow"]);
    assert!(rgba(&file("fx-snow-still.png"), None).chunks(4).all(|p| p[3] == 255));
}

#[test]
fn svg_pictures_go_through_effects() {
    if !fx_files() {
        return;
    }
    fs::write(file("fx-square.svg"), r##"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"><rect width="64" height="64" fill="#204080"/></svg>"##).unwrap();
    ok(&["fx", "apply", &file("fx-square.svg"), &file("fx-svg.png"), "--effect", "invert"]);
    near_color(&pixel(&file("fx-svg.png"), 10, 10), 0xdf, 0xbf, 0x7f);
}

#[test]
fn a_clip_goes_through_the_gpu_without_losing_or_reordering_frames() {
    if !fx_files() {
        return;
    }
    // A clip that gets brighter every frame: frames read ahead, drawn, read back late and written on another
    // thread must stay in order, and none may be lost.
    run_ffmpeg(&[
        "-loglevel", "error", "-y", "-f", "lavfi", "-i", "color=c=black:s=160x90:r=30:d=3,geq=lum='N*2':cb=128:cr=128", "-pix_fmt", "yuv420p",
        &file("fx-ramp.mp4"),
    ]);
    let result = ok_json(&["fx", "apply", &file("fx-ramp.mp4"), &file("fx-ramp-out.mkv"), "--effect", "invert"]);
    assert_eq!(result["frames"], 90);
    let mut last = 300.0;
    for time in [0.5, 1.5, 2.5] {
        frame_at(&file("fx-ramp-out.mkv"), time, &file("fx-ramp.png"));
        let level = mean(&file("fx-ramp.png"), None) * 255.0;
        assert!(level < last - 20.0, "frames out of order at {time} s: {level} after {last}");
        last = level;
    }
}

// Run effects on a small picture of one color; answers the middle pixel.
fn after(names: &str, set: &str, time: f64, color: [u8; 4]) -> [u8; 4] {
    let names: Vec<String> = names.split(',').map(String::from).collect();
    let steps = fx::prepare_effects(&names, &fx::parse_set(set).unwrap(), None).unwrap();
    let pixels = fx::effect_frame(color.repeat(32 * 32), 32, 32, &steps, fx::Moment { time, ..Default::default() }).unwrap();
    pixels[(16 * 32 + 16) * 4..][..4].try_into().unwrap()
}

#[test]
fn settings_move_between_their_keys() {
    if !has_gpu() {
        return skip("no graphics chip");
    }
    let grey = [200, 200, 200, 255];
    // `amount` goes from the picture to the inverted picture.
    let at = |time| i32::from(after("invert", "invert.amount=0@1>1@3", time, grey)[0]);
    assert_eq!((at(0.0), at(1.0), at(3.0), at(9.0)), (200, 200, 55, 55));
    assert!((at(2.0) - 128).abs() <= 1 && (at(1.5) - 177).abs() <= 1, "{} {}", at(2.0), at(1.5)); // smooth: 0.156 of the way at a quarter
    let linear = i32::from(after("invert", "amount=0@1>1@3:linear", 1.5, grey)[0]);
    let hold = i32::from(after("invert", "amount=0@1>1@3:hold", 2.9, grey)[0]);
    assert!((linear - 164).abs() <= 1 && hold == 200, "{linear} {hold}");
    // Colors move too, and "duotone.dark" is only for duotone.
    assert_eq!(after("duotone", "duotone.dark=#000000@0>#FF0000@2,light=#000000@0>#FF0000@2", 2.0, grey), [255, 0, 0, 255]);
    let mistake = |set: &str| fx::prepare_effects(&["blur".to_string()], &fx::parse_set(set).unwrap(), None).err().unwrap().to_string();
    assert!(mistake("radius=0@0>5").contains("value@second"), "{}", mistake("radius=0@0>5"));
    assert!(mistake("radius=0@2>5@1").contains("forward in time"));
}

#[test]
fn settings_in_pixels_shrink_in_a_draft_with_their_keys() {
    let set = fx::parse_set("blur.radius=0@0>24@1.5,strength=2").unwrap();
    let small = fx::scaled_settings(&["blur".to_string(), "bloom".to_string()], &set, 0.5).unwrap();
    assert_eq!(small["blur.radius"], "0@0:smooth>12@1.5:smooth");
    assert_eq!((small["bloom.radius"].as_str(), small["strength"].as_str()), ("8", "2"));
}

#[test]
fn a_lut_reads_the_colors_its_domain_says() {
    if !has_gpu() {
        return skip("no graphics chip");
    }
    let run = |cube: &str| {
        fs::write(file("domain.cube"), cube).unwrap();
        let steps = fx::prepare_effects(&["lut".to_string()], &Default::default(), Some(&file("domain.cube"))).unwrap();
        fx::effect_frame([200, 100, 50, 255].repeat(16), 4, 4, &steps, Default::default()).unwrap()[..3].to_vec()
    };
    // A table that changes nothing for colors 0..2: colors 0..1 lie in its first half.
    let rows = |most: f64| (0..8).map(|n| format!("{} {} {}\n", most * f64::from(n & 1), most * f64::from(n >> 1 & 1), most * f64::from(n >> 2))).collect::<String>();
    // Graphics chips round a little differently, so one step off is right too.
    let is = |found: Vec<u8>, wanted: [u8; 3]| assert!(found.iter().zip(wanted).all(|(a, b)| a.abs_diff(b) <= 1), "{found:?} is not {wanted:?}");
    is(run(&format!("LUT_3D_SIZE 2\nDOMAIN_MIN 0 0 0\nDOMAIN_MAX 2 2 2\n{}", rows(2.0))), [200, 100, 50]);
    is(run(&format!("LUT_3D_SIZE 2\nLUT_3D_INPUT_RANGE 0 2\n{}", rows(1.0))), [100, 50, 25]);
    fs::write(file("domain.cube"), format!("LUT_3D_SIZE 2\nDOMAIN_MIN 1 0 0\n{}", rows(1.0))).unwrap();
    let wrong = fx::prepare_effects(&["lut".to_string()], &Default::default(), Some(&file("domain.cube"))).err().unwrap().to_string();
    assert!(wrong.contains("DOMAIN_MIN"), "{wrong}");
}

#[test]
fn an_agents_glsl_declares_its_own_settings_and_can_work_in_light() {
    if !has_gpu() {
        return skip("no graphics chip");
    }
    // A global made from a setting works too.
    fs::write(file("mine.glsl"), "uniform float strength = 0.5;\nuniform vec3 tone = vec3(1.0, 0.0, 0.0);\nfloat twice = strength * 2.0;\nvec4 effect(vec2 uv) { return vec4(tone * twice, 1.0); }\n").unwrap();
    assert_eq!(after(&file("mine.glsl"), "", 0.0, [9, 9, 9, 255]), [255, 0, 0, 255]);
    assert_eq!(after(&file("mine.glsl"), "mine.strength=0@0>0.4@1,tone=#00FF00", 1.0, [9, 9, 9, 255]), [0, 204, 0, 255]);
    // A quarter of the light of white is 137, not 64.
    fs::write(file("half.glsl"), "vec4 effectInLight(vec2 uv) { vec4 c = lightAt(uv); return vec4(c.rgb * 0.25, c.a); }\n").unwrap();
    assert_eq!(after(&file("half.glsl"), "", 0.0, [255, 255, 255, 255]), [137, 137, 137, 255]);
}

#[test]
fn every_transition_starts_and_ends_on_its_pictures_and_takes_its_settings() {
    if !has_gpu() {
        return skip("no graphics chip");
    }
    let (from, to) = ([40, 90, 160, 255].repeat(64 * 36), [220, 180, 60, 255].repeat(64 * 36));
    let frame = |name: &str, set: &str, progress: f64| {
        let shader = fx::prepare_transition(name, &fx::parse_set(set).unwrap()).unwrap_or_else(|error| panic!("{name}: {error}"));
        let pixels = fx::transition_frame(&shader, &from, &to, 64, 36, progress).unwrap();
        <[u8; 4]>::try_from(&pixels[(10 * 64 + 40) * 4..][..4]).unwrap()
    };
    let near = |a: [u8; 4], b: &[u8]| a.iter().zip(b).all(|(a, b)| a.abs_diff(*b) <= 3);
    for name in fx::all_transitions().keys() {
        let (first, last) = (frame(name, "", 0.0), frame(name, "", 1.0));
        assert!(near(first, &from) && near(last, &to), "{name}: {first:?} {last:?}");
    }
    // These three keep their settings behind a note before the semicolon; 3.2 ignored them.
    assert!(near(frame("fadecolor", "color=#FF0000,colorPhase=0.5", 0.5), &[255, 0, 0, 255]));
    assert!(frame("burn", "color=#0000FF", 0.5)[2] > frame("burn", "color=#FF0000", 0.5)[2] + 60);
    assert!(near(frame("pixelize", "squaresMin=4 4,steps=0", 1.0), &to));
}

#[test]
fn a_see_through_webm_stays_see_through() {
    if !fx_files() {
        return;
    }
    // VP9 and VP8 keep transparency beside the picture; ffprobe calls both yuv420p.
    let alpha = |clip: &str| {
        let frame = joedit::core::shared::grab_frame(clip, 0.2, None).unwrap().unwrap();
        frame.pixels[(32 * 64 + 32) * 4..][..4].to_vec()
    };
    for (name, encoder) in [("vp9", strings!["-c:v", "libvpx-vp9"]), ("vp8", strings!["-c:v", "libvpx", "-auto-alt-ref", "0"])] {
        let clip = file(&format!("fx-clear-{name}.webm"));
        let mut args = strings!["-loglevel", "error", "-y", "-f", "lavfi", "-i", "color=c=0xE0C020@0.2:s=64x64:r=10:d=0.5,format=yuva420p"];
        args.extend(encoder);
        args.extend(strings!["-pix_fmt", "yuva420p", "-b:v", "1M", clip]);
        run_ffmpeg(&args.iter().map(String::as_str).collect::<Vec<_>>());
        assert_eq!(joedit::core::shared::probe(&clip).unwrap().video().unwrap().pix_fmt.as_deref(), Some("yuva420p"), "{name}");
        assert!(alpha(&clip)[3].abs_diff(51) <= 2, "{name}: {:?}", alpha(&clip));
        for output in ["webm", "mov"] {
            let made = file(&format!("fx-clear-{name}-out.{output}"));
            ok(&["fx", "apply", &clip, &made, "--effect", "invert"]);
            let color = alpha(&made);
            assert!(color[3].abs_diff(51) <= 2 && color[2] > 180 && color[0] < 60, "{name} to {output}: {color:?}");
        }
        // As a layer on a video, the video shows through: 80% of dark blue, 20% of yellow.
        let over = file(&format!("fx-clear-{name}-over.mp4"));
        ok(&["video", "overlay", &file("fx-a.mp4"), &clip, &over, "--width", "1"]);
        frame_at(&over, 0.2, &file("fx-over.png"));
        near_color(&pixel(&file("fx-over.png"), 160, 90), 0x46, 0x5a, 0x6d);
    }
}

#[test]
fn an_agents_whole_shader_reads_and_writes_plain_values() {
    if !has_gpu() {
        return skip("no graphics chip");
    }
    // White at half alpha, and a color where the picture covers nothing, come through as they are.
    let run = |code: &str, picture: &[u8]| {
        let source = format!("#version 330\nout vec4 finalColor;\nuniform sampler2D photo;\nuniform vec2 resolution;\nvoid main() {{ {code} }}\n");
        let pictures = [("photo", fx::Pixels { pixels: picture, width: 4, height: 4 })];
        fx::shader_frame(&source, 4, 4, &Default::default(), &pictures).unwrap()[..4].to_vec()
    };
    let hidden = [200, 100, 50, 0].repeat(16);
    assert_eq!(run("finalColor = vec4(1.0, 1.0, 1.0, 0.5) + texture(photo, vec2(0.5)) * 0.0;", &hidden), [255, 255, 255, 128]);
    assert_eq!(run("finalColor = texture(photo, gl_FragCoord.xy / resolution);", &hidden), hidden[..4]);
}
