//! gpu: the graphics engine: frames in and out unchanged, light that adds up, layers in their place.
//! Run with: cargo test --test gpu

mod common;

use common::*;
use joedit::core::gpu::*;

fn has_gpu() -> bool {
    match gpu() {
        Ok(_) => true,
        Err(error) => {
            skip(&error.to_string());
            false
        }
    }
}

// A picture with every grey, many colours, and see-through parts.
fn colours(width: u32, height: u32, see_through: bool) -> Vec<u8> {
    (0..width * height)
        .flat_map(|n| {
            let alpha = if see_through { (n / width * 255 / (height - 1)) as u8 } else { 255 };
            [(n * 7 % 256) as u8, (n * 13 % 256) as u8, (n / 3 % 256) as u8, alpha]
        })
        .collect()
}

fn pixel_at(numbers: &[f32], width: u32, x: u32, y: u32) -> [f32; 4] {
    let at = ((y * width + x) * 4) as usize;
    numbers[at..at + 4].try_into().unwrap()
}

// Exact on the screen: a quarter of the smallest step of an 8-bit frame. Chips round differently: an RTX 4060 leaves
// 0.000004 of the light beside a layer's edge, and Windows' software chip makes white the last half float before 1.
const EXACT: f32 = 0.001;

fn close(actual: [f32; 4], wanted: [f32; 4], within: f32) {
    assert!(actual.iter().zip(wanted).all(|(a, b)| (a - b).abs() <= within), "{actual:?} is not near {wanted:?}");
}

#[test]
fn pictures_come_back_exactly_as_they_went_in() {
    if !has_gpu() {
        return;
    }
    let (width, height) = (61, 37); // odd, so no row is a whole number of words
    let pixels = colours(width, height, false);
    let back = Picture::from_frame(&pixels, width, height, &Format::RGBA).unwrap().to_frame(&Format::RGBA).unwrap();
    assert_eq!(pixels.iter().zip(&back).filter(|(a, b)| a != b).count(), 0);
    // See-through: the alpha is exact, colours are where there is enough alpha to hold them.
    let pixels = colours(width, height, true);
    let back = Picture::from_frame(&pixels, width, height, &Format::RGBA).unwrap().to_frame(&Format::RGBA).unwrap();
    for (a, b) in pixels.chunks(4).zip(back.chunks(4)) {
        assert_eq!(a[3], b[3]);
        assert!(a[3] < 8 || (0..3).all(|k| a[k].abs_diff(b[k]) <= 1), "{a:?} {b:?}");
    }
    // Linear light inside: half the light of white is 188 on a screen.
    close(colour([188, 188, 188, 255]), [0.5, 0.5, 0.5, 1.0], 0.005);
}

#[test]
fn float_frames_hold_the_colour_their_format_asks_for() {
    if !has_gpu() {
        return;
    }
    // Premultiplied values (red 0.25 at half alpha), in and out in the same format: they come back.
    let floats = |bytes: Vec<u8>| -> [f32; 4] { bytes[..8].chunks(2).map(|b| half::f16::from_le_bytes([b[0], b[1]]).to_f32()).collect::<Vec<_>>().try_into().unwrap() };
    let bytes = |c: [f32; 4]| -> Vec<u8> { c.iter().flat_map(|v| half::f16::from_f32(*v).to_le_bytes()).collect::<Vec<_>>().repeat(16) };
    let wide = [Gamut::Bt709, Gamut::P3, Gamut::Bt2020];
    for (curve, gamut) in [Curve::Srgb, Curve::Pq, Curve::Hlg, Curve::Linear].into_iter().flat_map(|curve| wide.map(|gamut| (curve, gamut))) {
        for premultiplied in [true, false] {
            let format = Format { packing: Packing::RgbaFloat, premultiplied, colour: Colour { curve, gamut, ..Colour::SRGB }, dither: false };
            let values = [0.25, 0.2, 0.15, 0.5];
            let back = floats(Picture::from_frame(&bytes(values), 4, 4, &format).unwrap().to_frame(&format).unwrap());
            assert!(back.iter().zip(values).all(|(a, b)| (a - b).abs() < 0.004), "{curve:?} {gamut:?} premultiplied {premultiplied}: {back:?}");
        }
    }
    // Light inside, sRGB out: half the light of white at half alpha is 0.735 x 0.5.
    let half_light = Picture::filled(4, 4, [0.25, 0.25, 0.25, 0.5]).unwrap();
    let srgb = Format { packing: Packing::RgbaFloat, premultiplied: true, colour: Colour::SRGB, dither: false };
    close(floats(half_light.to_frame(&srgb).unwrap()), [0.3677, 0.3677, 0.3677, 0.5], 0.002);
    // Light that covers nothing (a glow on see-through) and light above white stay in linear floats.
    let glow = [2.0, 0.5, 0.1, 0.0];
    let linear = Format { colour: Colour { curve: Curve::Linear, ..Colour::SRGB }, ..srgb };
    close(floats(Picture::from_frame(&bytes(glow), 4, 4, &linear).unwrap().to_frame(&linear).unwrap()), glow, 0.001);
}

#[test]
fn every_video_layout_keeps_its_values() {
    if !has_gpu() {
        return;
    }
    let (width, height) = (62, 38);
    for (packing, colour) in [
        (Packing::Yuv420p, Colour::VIDEO),
        (Packing::Nv12, Colour::VIDEO),
        (Packing::Yuva420p, Colour { matrix: Matrix::Bt601, ..Colour::VIDEO }),
        (Packing::Yuv420p10, Colour { full: true, ..Colour::VIDEO }),
        (Packing::P010, Colour::HDR10),
        (Packing::Yuv422p10, Colour::VIDEO),
        (Packing::Yuv444p10, Colour::HLG),
        (Packing::Yuva444p10, Colour { gamut: Gamut::P3, ..Colour::VIDEO }),
        (Packing::Rgba16, Colour::SRGB),
    ] {
        let format = Format { dither: false, ..Format::video(packing, colour) };
        // Smooth colours, all inside the gamut: a ramp of light.
        let light: Vec<f32> = (0..width * height).flat_map(|n| [(n % width) as f32 / 80.0 + 0.1, (n / width) as f32 / 60.0 + 0.15, 0.4, 1.0]).collect();
        let picture = Picture::from_numbers(&light, width, height).unwrap();
        let bytes = picture.to_frame(&format).unwrap();
        assert_eq!(bytes.len(), packing.bytes(width, height), "{packing:?}");
        let back = Picture::from_frame(&bytes, width, height, &format).unwrap().to_numbers().unwrap();
        let worst = light.iter().zip(&back).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(worst < 0.05, "{packing:?} {colour:?}: off by {worst}");
        // ffmpeg reads the layout the same way.
        if colour == Colour::VIDEO {
            std::fs::write(file("gpu.raw"), &bytes).unwrap();
            let size = format!("{width}x{height}");
            run_ffmpeg(&[
                "-loglevel", "error", "-y", "-f", "rawvideo", "-pix_fmt", packing.ffmpeg(), "-s", &size, "-i", &file("gpu.raw"), "-vf",
                "scale=in_color_matrix=bt709:in_range=tv:flags=accurate_rnd+full_chroma_int,format=rgba", &file("gpu-raw.png"),
            ]);
            let theirs = rgba(&file("gpu-raw.png"), None);
            let ours = picture.to_frame(&Format { dither: false, ..Format::RGBA }).unwrap();
            let worst = theirs.iter().zip(&ours).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
            assert!(worst <= 6, "{packing:?}: ffmpeg sees it {worst} levels off");
        }
    }
}

#[test]
fn frames_read_behind_stay_in_order() {
    if !has_gpu() {
        return;
    }
    let mut reader = Reader::new(33, 9, &Format::RGBA, 3).unwrap();
    let mut seen = Vec::new();
    for n in 0..10u8 {
        let picture = Picture::filled(33, 9, colour([n * 20, 0, 0, 255])).unwrap();
        if let Some(frame) = reader.read(&picture).unwrap() {
            seen.push(frame[0]);
            reader.recycle(frame);
        }
    }
    while let Some(frame) = reader.last().unwrap() {
        seen.push(frame[0]);
    }
    assert_eq!(seen, (0..10).map(|n| n * 20).collect::<Vec<u8>>());
}

#[test]
fn layers_land_where_they_are_put_and_blend_in_light() {
    if !has_gpu() {
        return;
    }
    let (white, red) = (Picture::filled(8, 8, [1.0; 4]).unwrap(), Picture::filled(8, 8, [1.0, 0.0, 0.0, 1.0]).unwrap());
    let canvas = |layers: &[Layer]| compose(Picture::filled(100, 60, [0.0, 0.0, 0.0, 1.0]).unwrap(), layers).unwrap().to_numbers().unwrap();
    let at = |numbers: &[f32], x, y| pixel_at(numbers, 100, x, y);

    // On whole pixels the edge is exact.
    let square = canvas(&[Layer::new(&white, Place::rect(10.0, 20.0, 30.0, 16.0))]);
    close(at(&square, 10, 20), [1.0; 4], EXACT);
    close(at(&square, 39, 35), [1.0; 4], EXACT);
    close(at(&square, 9, 20), [0.0, 0.0, 0.0, 1.0], EXACT);
    close(at(&square, 40, 35), [0.0, 0.0, 0.0, 1.0], EXACT);
    // Between pixels it is smooth.
    let halfway = canvas(&[Layer::new(&white, Place::rect(10.5, 20.0, 30.0, 16.0))]);
    close(at(&halfway, 10, 25), [0.5, 0.5, 0.5, 1.0], 0.02);
    // Turned a quarter, and pinned by its corners.
    let turned = canvas(&[Layer::new(&white, Place::around(50.0, 30.0, 40.0, 10.0, 90.0))]);
    close(at(&turned, 50, 12), [1.0; 4], EXACT);
    close(at(&turned, 35, 30), [0.0, 0.0, 0.0, 1.0], EXACT);
    let corners = Place::corners([[10.0, 10.0], [90.0, 20.0], [80.0, 50.0], [20.0, 55.0]]);
    for (uv, wanted) in [((0.0, 0.0), [10.0, 10.0]), ((1.0, 0.0), [90.0, 20.0]), ((1.0, 1.0), [80.0, 50.0]), ((0.0, 1.0), [20.0, 55.0])] {
        let [x, y] = corners.at(uv.0, uv.1);
        assert!((x - wanted[0]).abs() < 0.01 && (y - wanted[1]).abs() < 0.01, "{x} {y}");
    }

    // Half red over white is half the light of each; add adds; multiply works on what the screen shows.
    let whole = Place::rect(0.0, 0.0, 100.0, 60.0);
    let over = canvas(&[Layer::new(&white, whole), Layer { opacity: 0.5, ..Layer::new(&red, whole) }]);
    close(at(&over, 50, 30), [1.0, 0.5, 0.5, 1.0], 0.002);
    let added = canvas(&[Layer::new(&white, whole), Layer { blend: Blend::Add, ..Layer::new(&red, whole) }]);
    close(at(&added, 50, 30), [2.0, 1.0, 1.0, 1.0], 0.002);
    let grey = Picture::filled(4, 4, colour([128, 128, 128, 255])).unwrap();
    let multiplied = canvas(&[Layer::new(&grey, whole), Layer { blend: Blend::Multiply, ..Layer::new(&grey, whole) }]);
    close(at(&multiplied, 50, 30), colour([64, 64, 64, 255]), 0.002);
    // A mask of the canvas, inverted; motion blur spreads a layer evenly over its places.
    let left = compose(Picture::filled(100, 60, [0.0; 4]).unwrap(), &[Layer::new(&white, Place::rect(0.0, 0.0, 50.0, 60.0))]).unwrap();
    let mask = Mask { picture: &left, bright: false, inverted: true, canvas: true };
    let masked = canvas(&[Layer { mask: Some(mask), ..Layer::new(&red, whole) }]);
    close(at(&masked, 20, 30), [0.0, 0.0, 0.0, 1.0], EXACT);
    close(at(&masked, 80, 30), [1.0, 0.0, 0.0, 1.0], EXACT);
    let places = (0..4).map(|n| Place::rect(n as f32 * 10.0, 0.0, 10.0, 60.0)).collect();
    let blurred = canvas(&[Layer { places, ..Layer::new(&white, whole) }]);
    close(at(&blurred, 5, 30), [0.25, 0.25, 0.25, 1.0], 0.002);
    close(at(&blurred, 35, 30), [0.25, 0.25, 0.25, 1.0], 0.002);
}

#[test]
fn blur_and_resize_keep_the_light() {
    if !has_gpu() {
        return;
    }
    // A bright spot in the middle: blurring spreads its light and loses none, at any width.
    let mut numbers = vec![0.0f32; 256 * 256 * 4];
    for y in 124..132 {
        for x in 124..132 {
            numbers[(y * 256 + x) * 4..][..4].copy_from_slice(&[4.0, 4.0, 4.0, 1.0]);
        }
    }
    let spot = Picture::from_numbers(&numbers, 256, 256).unwrap();
    for sigma in [1.0f32, 3.0, 9.0, 24.0] {
        let blurred = spot.blurred(sigma).unwrap().to_numbers().unwrap();
        let (mut sum, mut spread) = (0.0f64, 0.0f64);
        for (n, p) in blurred.chunks(4).enumerate() {
            sum += f64::from(p[0]);
            spread += f64::from(p[0]) * ((n % 256) as f64 - 127.5).powi(2);
        }
        assert!((sum - 256.0).abs() < 4.0, "sigma {sigma}: {sum}");
        let measured = (spread / sum - 5.25).sqrt(); // 5.25: the spot's own spread
        assert!((measured - f64::from(sigma)).abs() < 0.06 * f64::from(sigma), "sigma {sigma}: {measured}");
    }
    // Fine stripes shrink to an even half of the light.
    let stripes: Vec<f32> = (0..128 * 128).flat_map(|n| if n % 2 == 0 { [1.0; 4] } else { [0.0, 0.0, 0.0, 1.0] }).collect();
    let small = Picture::from_numbers(&stripes, 128, 128).unwrap().resized(31, 31).unwrap().to_numbers().unwrap();
    close(pixel_at(&small, 31, 15, 15), [0.5, 0.5, 0.5, 1.0], 0.02);
}

#[test]
fn shaders_take_numbers_by_name_and_name_the_line_of_a_mistake() {
    if !has_gpu() {
        return;
    }
    let numbers = [("lift", "float"), ("tint", "vec3"), ("on", "bool"), ("grid", "ivec2"), ("last", "vec2")];
    let values: [(&str, &[f32]); 5] = [("last", &[0.5, 0.75]), ("lift", &[0.25]), ("on", &[1.0]), ("tint", &[1.0, 2.0, 3.0]), ("grid", &[4.0, 5.0])];
    let glsl = Shader::glsl("glsl", "vec4 shade(vec2 uv) { return on ? vec4(lift + tint.z, float(grid.y), last.y, tint.x) : vec4(0.0); }", &[], &numbers, 1).unwrap();
    close(pixel_at(&glsl.draw(3, 3, &[], &values).unwrap().to_numbers().unwrap(), 3, 1, 1), [3.25, 5.0, 0.75, 1.0], 0.0);
    let wgsl = Shader::wgsl("wgsl", "fn shade(uv: vec2f) -> vec4f { return vec4f(n.lift + n.tint.z, f32(n.grid.y), n.last.y, n.tint.x); }", &[], &numbers).unwrap();
    close(pixel_at(&wgsl.draw(3, 3, &[], &values).unwrap().to_numbers().unwrap(), 3, 1, 1), [3.25, 5.0, 0.75, 1.0], 0.0);
    let missing = glsl.draw(3, 3, &[], &values[1..]).err().unwrap().to_string();
    assert!(missing.contains("not given its last"), "{missing}");
    let broken = Shader::glsl("broken", "vec4 shade(vec2 uv) {\n  return vec4(nope);\n}", &[], &[], 1).err().unwrap().to_string();
    assert!(broken.contains("line 2") && broken.contains("nope"), "{broken}");
    // Sprites: light adds up, and shows on a see-through picture.
    let code = "fn sprite(i: u32) -> Sprite { return Sprite(vec2f(8.0), vec2f(4.0, 0.0), vec2f(0.0, 4.0), vec4f(0.25), vec4f(0.0)); }
      fn paint(p: vec2f, s: Sprite) -> vec4f { return s.colour; }";
    let sprites = Sprites::wgsl("dots", code, Mix::Light, &[], &[]).unwrap();
    let lit = sprites.draw(Picture::filled(16, 16, [0.0; 4]).unwrap(), 2, &[], &[]).unwrap().to_numbers().unwrap();
    close(pixel_at(&lit, 16, 8, 8), [0.5, 0.5, 0.5, 0.4375], 0.001);
    close(pixel_at(&lit, 16, 1, 1), [0.0; 4], 0.0);
}

// How fast frames go through (not a check): cargo test --release --test gpu speed -- --ignored --nocapture
#[test]
#[ignore]
fn speed() {
    let chip = gpu().unwrap();
    println!("{} ({})", chip.name, chip.backend);
    for (name, width, height) in [("1080p", 1920u32, 1080u32), ("4K", 3840, 2160)] {
        let video = Format::video(Packing::Nv12, Colour::VIDEO);
        let ten = Format::video(Packing::P010, Colour::VIDEO);
        let frame = vec![120u8; Packing::Nv12.bytes(width, height)];
        let rgba = vec![120u8; Packing::Rgba8.bytes(width, height)];
        let still = Picture::from_frame(&rgba, width, height, &Format::RGBA).unwrap();
        let time = |what: &str, input: &[u8], from: &Format, out: &Format, work: &dyn Fn(Picture) -> Picture| {
            let mut reader = Reader::new(width, height, out, 3).unwrap();
            let mut run = |frames: u32| {
                let start = std::time::Instant::now();
                for _ in 0..frames {
                    let picture = Picture::from_frame(input, width, height, from).unwrap();
                    if let Some(bytes) = reader.read(&work(picture)).unwrap() {
                        reader.recycle(bytes);
                    }
                }
                while reader.last().unwrap().is_some() {}
                f64::from(frames) / start.elapsed().as_secs_f64()
            };
            run(30);
            println!("{name} {what}: {:.0} fps", run(240));
        };
        let layers = |picture: Picture| {
            let places = |n: u32| Place::around(200.0 + n as f32 * 180.0, 500.0, width as f32 * 0.4, height as f32 * 0.4, n as f32 * 7.0);
            let layers: Vec<Layer> = (0..8).map(|n| Layer { opacity: 0.8, ..Layer::new(&still, places(n)) }).collect();
            compose(picture, &layers).unwrap()
        };
        time("rgba in, rgba out", &rgba, &Format::RGBA, &Format::RGBA, &|p| p);
        time("nv12 in, nv12 out", &frame, &video, &video, &|p| p);
        time("nv12 in, p010 out", &frame, &video, &ten, &|p| p);
        time("nv12, 8 turned layers, nv12", &frame, &video, &video, &layers);
        time("nv12, 8 layers + 30 px blur, nv12", &frame, &video, &video, &|p| layers(p).blurred(30.0).unwrap());
    }
}
