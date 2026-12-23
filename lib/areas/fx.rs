//! fx: GPU effects for AI agents: looks, particles, transitions and LUTs, drawn by the graphics chip (core/gpu.rs: no
//! window, 16-bit float). 41 effects, the agent's own .glsl, .cube LUTs, gl-transitions (libs/gl-transitions) plus
//! joEdit's own transitions, a gallery, and a live preview (that one opens a window, with the raylib add-on).
//! Every setting can stand still ("24") or change over time ("0@0>24@1.5"): settings are numbers the chip reads anew
//! for every frame.
//! The agent can also write its own effect: a .glsl file with `vec4 effect(vec2 uv)`.
//! CLI:     joedit fx <command> ...
//! Library: fx::run_effects and fx::run_transition on gpu::Pictures; effect_frame, transition_frame and shader_frame on
//!          RGBA bytes. From any thread.

use crate::areas::look::{self, Tile};
use crate::areas::video;
use crate::core::gpu::{self, Format, Mix, Picture, Reader, Shader, Sprites};
use crate::core::shared::*;
use libloading::Library;
use std::collections::HashSet;
use std::ffi::{CString, c_char, c_void};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::Instant;

const PICTURE_FILES: &[&str] = &["png", "jpg", "jpeg", "webp", "bmp", "tif", "tiff", "heic", "avif", "svg"];

fn is_picture(path: &str) -> bool {
    has_extension(path, PICTURE_FILES)
}

/// Start the graphics chip now (else the first effect starts it), to learn early that there is none.
pub fn start_gpu() -> Result<()> {
    gpu::gpu().map(|_| ())
}

// ---------- Effects ----------
// Every effect is GLSL that answers the colour at uv (0..1, top-left = 0,0), in one of two ways:
// - `vec4 effect(vec2 uv)`: display values, 0..1 as in a picture file; pixel(uv) reads the picture so. For looks that
//   are about values: posterize, duotone, an agent's own files.
// - `vec4 effectInLight(vec2 uv)`: linear light; lightAt(uv) reads the picture so. For everything that light does:
//   glow, blur, lenses, exposure. Light adds up as in a camera, so glows stay bright and colourful.
// It can use time, progress, amount, resolution, ratio, clock (time, but running at the effect's `speed`) and the helpers
// below. Its settings are numbers it reads by name. Particles are WGSL sprites instead (see PARTICLES).

// A setting's value: one number, or several (a vec2/vec3/vec4 or a color).
type Numbers = Vec<f64>;

// What is made before the effect runs, and read there with soft(uv) (light, premultiplied).
#[derive(Clone, Copy, PartialEq)]
enum Before {
    Nothing,
    /// The picture, out of focus by the setting `radius` (pixels).
    Blur,
    /// The light brighter than the setting `threshold`, spread wide by the setting `radius`: a glow.
    Glow,
    /// Bright lines along the picture's edges, and their glow.
    Neon,
    /// Nothing, but the picture can be read in smaller copies (textureLod), for wide blurs of its own.
    Sizes,
}

struct Effect {
    name: &'static str,
    kind: &'static str, // look | color | distort | particles
    does: &'static str,
    settings: &'static [(&'static str, &'static [f64])],
    pixels: &'static [&'static str], // the settings measured in pixels
    own_amount: bool,                // the effect uses `amount` itself (instead of being mixed with the original)
    before: Before,
    glsl: &'static str,
}

impl Effect {
    fn defaults(&self) -> IndexMap<String, Numbers> {
        self.settings.iter().map(|(name, value)| (name.to_string(), value.to_vec())).collect()
    }
}

struct OwnTransition {
    name: &'static str,
    settings: &'static [(&'static str, &'static [f64])],
    glsl: &'static str,
}

const EFFECT_HEADER: &str = r#"
#define ratio (resolution.x / resolution.y)
// The picture as light, and as display values (both with the color as it is, not multiplied by alpha).
vec4 lightAt(vec2 uv) { vec4 c = textureLod(source, uv, 0.0); return c.a <= 0.0 ? vec4(0.0) : vec4(c.rgb / c.a, c.a); }
vec4 pixel(vec2 uv) { vec4 c = lightAt(uv); return vec4(toDisplay(c.rgb), c.a); }
// Random numbers from whole-number arithmetic: the same on every graphics chip.
float random(vec2 p) {
  uvec2 v = floatBitsToUint(p + vec2(0.0));
  uint h = (v.x * 1664525u + 1013904223u) ^ (v.y * 22695477u + 1u);
  h = ((h >> ((h >> 28u) + 4u)) ^ h) * 277803737u;
  h = (h >> 22u) ^ h;
  h = h * 747796405u + 2891336453u;
  h = ((h >> ((h >> 28u) + 4u)) ^ h) * 277803737u;
  return float(((h >> 22u) ^ h) >> 8u) / 16777216.0;
}
float noise(vec2 p) {
  vec2 i = floor(p), f = fract(p);
  f = f * f * (3.0 - 2.0 * f);
  return mix(mix(random(i), random(i + vec2(1.0, 0.0)), f.x), mix(random(i + vec2(0.0, 1.0)), random(i + vec2(1.0, 1.0)), f.x), f.y);
}
vec2 mirrored(vec2 uv) { return 1.0 - abs(1.0 - mod(uv, 2.0)); }
// Out of focus, radius in pixels.
vec4 blurred(vec2 uv, float radius) {
  vec4 sum = vec4(0.0);
  float total = 0.0;
  for (int x = -3; x <= 3; x++) for (int y = -3; y <= 3; y++) {
    float w = exp(-float(x * x + y * y) / 6.0);
    sum += textureLod(source, uv + vec2(x, y) * radius / 3.0 / resolution, log2(max(radius / 3.0, 1.0))) * w;
    total += w;
  }
  return sum.a <= 0.0 ? vec4(0.0) : vec4(toDisplay(sum.rgb / sum.a), sum.a / total);
}
// Light added to a color. Where the picture is see-through, the light shows on its own (particles over a
// transparent picture make an overlay).
vec4 lit(vec4 c, vec3 light) {
  float a = max(c.a, clamp(max(light.r, max(light.g, light.b)), 0.0, 1.0));
  return a <= 0.0 ? vec4(0.0) : vec4((c.rgb * c.a + light) / a, a);
}
// A color laid over a picture, covering it by k (0..1), see-through pictures too.
vec4 covered(vec4 c, vec3 color, float k) {
  float a = k + c.a * (1.0 - k);
  return a <= 0.0 ? vec4(0.0) : vec4((color * k + c.rgb * c.a * (1.0 - k)) / a, a);
}
float edges(vec2 uv) {
  vec2 p = 1.0 / resolution;
  float tl = luma(pixel(uv - p).rgb), t = luma(pixel(uv + vec2(0.0, -p.y)).rgb), tr = luma(pixel(uv + vec2(p.x, -p.y)).rgb);
  float l = luma(pixel(uv + vec2(-p.x, 0.0)).rgb), r = luma(pixel(uv + vec2(p.x, 0.0)).rgb);
  float bl = luma(pixel(uv + vec2(-p.x, p.y)).rgb), b = luma(pixel(uv + vec2(0.0, p.y)).rgb), br = luma(pixel(uv + p).rgb);
  return length(vec2(tr + 2.0 * r + br - tl - 2.0 * l - bl, bl + 2.0 * b + br - tl - 2.0 * t - tr));
}
"#;

// More helpers, for joEdit's own effects only (an agent's file may use these names itself).
const OWN_HEADER: &str = r#"
// Film grain at a pixel: soft clumps `size` pixels wide, new for every seed. Around 0, spread like a bell (about -2..2).
float grainAt(vec2 at, float size, float seed) {
  vec2 q = at / max(size, 0.75) + vec2(random(vec2(seed, 3.0)), random(vec2(seed, 5.0))) * 61.0;
  vec2 i = floor(q), f = fract(q);
  f = f * f * (3.0 - 2.0 * f);
  vec4 w = vec4((1.0 - f.x) * (1.0 - f.y), f.x * (1.0 - f.y), (1.0 - f.x) * f.y, f.x * f.y);
  vec4 sum = vec4(0.0);
  for (int k = 0; k < 3; k++) {
    float z = seed * 7.0 + float(k) * 131.0;
    sum += vec4(random(i + z), random(i + vec2(1.0, 0.0) + z), random(i + vec2(0.0, 1.0) + z), random(i + vec2(1.0, 1.0) + z)) - 0.5;
  }
  return dot(sum, w) / length(w) * 2.0;
}
// How visible grain is at this brightness: strongest in the middle, gone in pure black and white.
float grainWeight(float l) { return 0.25 + 0.75 * sqrt(clamp(4.0 * l * (1.0 - l), 0.0, 1.0)); }
// A still noise of 0..1, even over neighbours: spreads the steps of a blur so they do not show.
float speckle() { return fract(52.9829189 * fract(dot(gl_FragCoord.xy, vec2(0.06711056, 0.00583715)))); }
// Light on top of light, easing into white instead of cutting off.
vec3 glowing(vec3 c, vec3 light) { return c + light * clamp(1.0 - c * 0.75, 0.0, 1.0); }
// More or less contrast around middle grey, on display values: a soft S that keeps black black and white white.
vec3 contrasted(vec3 c, float k) {
  vec3 v = clamp(c, 0.0, 1.0);
  vec3 low = 0.5 * pow(2.0 * v, vec3(k)), high = 1.0 - 0.5 * pow(2.0 * (1.0 - v), vec3(k));
  return mix(low, high, step(0.5, v)) + max(c - 1.0, 0.0);
}
// The picture through an open lens, out of focus by radius pixels: bright points become discs.
vec4 lens(vec2 uv, float radius) {
  vec4 sum = vec4(0.0);
  float turn = speckle() * 6.2831853;
  float level = log2(max(radius / 5.0, 1.0));
  for (int i = 0; i < 64; i++) {
    float a = float(i) * 2.3999632 + turn;
    float d = sqrt((float(i) + 0.5) / 64.0) * radius;
    sum += textureLod(source, uv + vec2(cos(a), sin(a)) * d / resolution, level);
  }
  return sum.a <= 0.0 ? vec4(0.0) : vec4(sum.rgb / sum.a, sum.a / 64.0);
}
"#;

const EFFECTS: &[Effect] = &[
    Effect {
        name: "bloom",
        kind: "look",
        does: "bright parts glow (bright footage: lower strength or raise threshold)",
        settings: &[("threshold", &[0.7]), ("radius", &[16.0]), ("strength", &[0.8])],
        pixels: &["radius"],
        own_amount: false,
        before: Before::Glow,
        glsl: r#"vec4 effectInLight(vec2 uv) {
  vec4 c = lightAt(uv);
  return vec4(glowing(c.rgb, soft(uv).rgb * strength), c.a);
}"#,
    },
    Effect {
        name: "dream",
        kind: "look",
        does: "soft glow and lifted shadows, dreamy",
        settings: &[("radius", &[20.0]), ("strength", &[0.6])],
        pixels: &["radius"],
        own_amount: false,
        before: Before::Blur,
        glsl: r#"vec4 effectInLight(vec2 uv) {
  vec4 c = lightAt(uv);
  vec3 col = toDisplay(1.0 - (1.0 - min(c.rgb, 1.0)) * (1.0 - min(soft(uv).rgb * strength * 1.25, 1.0)));
  return vec4(toLight(mix(vec3(luma(col)), col, 0.95) * 0.95 + 0.04), c.a);
}"#,
    },
    Effect {
        name: "grain",
        kind: "look",
        does: "moving film grain",
        settings: &[("size", &[1.5]), ("strength", &[0.12])],
        pixels: &["size"],
        own_amount: false,
        before: Before::Nothing,
        glsl: r#"vec4 effect(vec2 uv) {
  vec4 c = pixel(uv);
  vec3 n = vec3(grainAt(gl_FragCoord.xy, size, time * 60.0));
  n = mix(n, vec3(grainAt(gl_FragCoord.xy, size, time * 60.0 + 0.3), n.g, grainAt(gl_FragCoord.xy, size, time * 60.0 + 0.6)), 0.25);
  return vec4(c.rgb + n * strength * 0.6 * grainWeight(luma(c.rgb)), c.a);
}"#,
    },
    Effect {
        name: "film",
        kind: "look",
        does: "old film: warm color, grain, flicker, gate weave, dust, scratches, vignette",
        settings: &[],
        pixels: &[],
        own_amount: false,
        before: Before::Nothing,
        glsl: r#"vec4 effect(vec2 uv) {
  float frame = floor(time * 24.0);
  float unit = resolution.y / 1080.0;
  vec2 weave = (vec2(noise(vec2(time * 5.0, 1.0)), noise(vec2(time * 5.0, 9.0))) - 0.5) * 0.005 + (vec2(random(vec2(frame, 1.0)), random(vec2(frame, 2.0))) - 0.5) * 0.0012;
  vec4 c = pixel(0.5 + (uv - 0.5) * 0.994 + weave);
  vec3 col = contrasted(c.rgb, 1.08);
  float l = luma(col);
  // Faded print: less color, warm light parts, lifted brown-green shadows.
  col = mix(vec3(l), col, 0.8) * mix(vec3(1.02, 1.0, 0.94), vec3(1.07, 1.0, 0.86), l) * 0.94 + vec3(0.045, 0.036, 0.024) * (1.0 - l);
  vec3 light = toLight(col);
  light *= 0.93 + 0.1 * random(vec2(frame, 3.0));
  float v = smoothstep(1.05, 0.35, length((uv - 0.5) * vec2(1.0, 0.9)) * 1.4142);
  light *= mix(0.3, 1.0, v);
  col = toDisplay(light);
  col += grainAt(gl_FragCoord.xy, 1.7 * max(unit, 0.6), frame) * 0.02 * grainWeight(luma(col));
  // A scratch that stays a few frames, trembling; specks and a hair of dust that last one frame.
  float held = floor(time * 5.0);
  if (random(vec2(held, 5.0)) > 0.55) {
    float line = random(vec2(held, 4.0)) + (random(vec2(frame, 6.0)) - 0.5) * 0.002;
    float width = (0.6 + random(vec2(held, 7.0))) * unit;
    col += 0.3 * smoothstep(width + 1.0, width * 0.3, abs(uv.x - line) * resolution.x) * (0.4 + 0.6 * noise(vec2(uv.y * 9.0, held)));
  }
  for (int i = 0; i < 5; i++) {
    float f = float(i);
    if (random(vec2(frame, 20.0 + f)) < 0.62) continue;
    vec2 d = (uv - vec2(random(vec2(frame, 30.0 + f)), random(vec2(frame, 40.0 + f)))) * vec2(ratio, 1.0) * 1080.0;
    float bump = noise(d * 0.45 + f * 9.0) * 3.0;
    float speck = smoothstep(1.5, 0.0, length(d) - 1.0 - 3.0 * random(vec2(frame, 50.0 + f)) - bump);
    col = mix(col, vec3(random(vec2(frame, 60.0 + f)) > 0.4 ? 0.95 : 0.06), speck * 0.75);
  }
  return vec4(col, c.a);
}"#,
    },
    Effect {
        name: "vignette",
        kind: "look",
        does: "darker edges",
        settings: &[("size", &[0.85]), ("softness", &[0.55]), ("darkness", &[0.85])],
        pixels: &[],
        own_amount: false,
        before: Before::Nothing,
        glsl: r#"vec4 effectInLight(vec2 uv) {
  vec4 c = lightAt(uv);
  float v = 1.0 - smoothstep(size - softness, size, length(uv - 0.5) * 1.4142);
  return vec4(c.rgb * pow(mix(1.0 - darkness, 1.0, v), 2.2), c.a);
}"#,
    },
    Effect {
        name: "blur",
        kind: "look",
        does: "soft focus (radius in pixels)",
        settings: &[("radius", &[8.0])],
        pixels: &["radius"],
        own_amount: false,
        before: Before::Blur,
        glsl: r#"vec4 effectInLight(vec2 uv) { vec4 c = soft(uv); return c.a <= 0.0 ? vec4(0.0) : vec4(c.rgb / c.a, c.a); }"#,
    },
    Effect {
        name: "sharpen",
        kind: "look",
        does: "crisper detail",
        settings: &[("strength", &[1.0])],
        pixels: &[],
        own_amount: false,
        before: Before::Nothing,
        glsl: r#"vec4 effect(vec2 uv) {
  vec2 p = 1.0 / resolution;
  vec4 c = pixel(uv);
  float l = luma(c.rgb), n = luma(pixel(uv - vec2(0.0, p.y)).rgb), s = luma(pixel(uv + vec2(0.0, p.y)).rgb), w = luma(pixel(uv - vec2(p.x, 0.0)).rgb), e = luma(pixel(uv + vec2(p.x, 0.0)).rgb);
  // Brightness only, so color noise stays quiet; and little further than the neighbours, so edges get no bright rim.
  float low = min(l, min(min(n, s), min(w, e))), high = max(l, max(max(n, s), max(w, e)));
  float room = 0.05 + 0.1 * strength;
  float sharp = clamp(l + (l - (n + s + w + e) * 0.25) * strength * 2.0, low - room, high + room);
  return vec4(c.rgb + sharp - l, c.a);
}"#,
    },
    Effect {
        name: "chromatic",
        kind: "look",
        does: "red and blue split apart toward the edges, like a cheap lens (offset in pixels)",
        settings: &[("offset", &[6.0])],
        pixels: &["offset"],
        own_amount: false,
        before: Before::Nothing,
        glsl: r#"vec4 effectInLight(vec2 uv) {
  // The colors of the rainbow, each a little further out than the one before.
  vec2 o = (uv - 0.5) * 2.0 * offset / resolution;
  vec3 sum = vec3(0.0), total = vec3(0.0);
  float a = 0.0;
  for (int i = 0; i < 13; i++) {
    float t = (float(i) + speckle() - 0.5) / 6.0 - 1.0; // -1 blue .. 1 red
    vec3 w = max(1.0 - abs(vec3(t - 0.75, t, t + 0.75)) * vec3(1.5, 2.0, 1.5), 0.0);
    vec4 c = lightAt(uv + o * t);
    sum += c.rgb * w;
    total += w;
    a += c.a / 13.0;
  }
  return vec4(sum / total, a);
}"#,
    },
    Effect {
        name: "glitch",
        kind: "look",
        does: "digital glitch: rows jump sideways, colors split",
        settings: &[("strength", &[1.0]), ("speed", &[1.0])],
        pixels: &[],
        own_amount: true,
        before: Before::Nothing,
        glsl: r#"vec4 effect(vec2 uv) {
  float k = strength * amount;
  float t = floor(clock * 12.0);
  // Rows of different heights.
  float row = floor(uv.y * 24.0) + floor(uv.y * 7.0 + random(vec2(t, 2.0))) * 31.0;
  float hit = step(1.0 - 0.3 * k, random(vec2(row, t)));
  vec2 u = vec2(uv.x + (random(vec2(t, row)) - 0.5) * 0.15 * hit * k, uv.y);
  float split = 0.008 * k * (0.4 + hit);
  vec4 c = pixel(u);
  vec3 col = vec3(pixel(u + vec2(split, 0.0)).r, c.g, pixel(u - vec2(split, 0.0)).b);
  if (hit > 0.5 && random(vec2(t, row + 9.0)) > 0.7) {
    // Broken blocks: few levels, wrong color.
    vec4 b = pixel((floor(u * vec2(48.0 * ratio, 48.0)) + 0.5) / vec2(48.0 * ratio, 48.0));
    col = floor(mix(col, b.rgb, 0.6) * 4.0) / 4.0 + vec3(0.1, 0.0, 0.15) * k;
  }
  return vec4(col, c.a);
}"#,
    },
    Effect {
        name: "crt",
        kind: "look",
        does: "old TV: curved glass, scanlines, RGB dots",
        settings: &[("curvature", &[0.15])],
        pixels: &[],
        own_amount: true,
        before: Before::Sizes,
        glsl: r#"vec4 effectInLight(vec2 uv) {
  float unit = max(resolution.y / 1080.0, 0.34);
  vec2 q = uv * 2.0 - 1.0;
  q *= 1.0 + curvature * amount * q.yx * q.yx;
  vec2 u = q * 0.5 + 0.5;
  vec2 inside = smoothstep(vec2(-1.0), vec2(1.0), (0.5 - abs(u - 0.5)) * resolution);
  // The beam is soft, and bright parts bleed into the glass around them.
  vec3 col = textureLod(source, u, 0.6).rgb;
  vec3 bleed = vec3(0.0);
  for (int i = 0; i < 24; i++) {
    float a = float(i) * 2.3999632;
    bleed += textureLod(source, u + vec2(cos(a), sin(a)) * sqrt(float(i) + 0.5) * 6.0 * unit / resolution, 3.0).rgb / 24.0;
  }
  col = mix(lightAt(uv).rgb, col * 0.85 + bleed * 0.3, amount);
  // Scanlines 4 pixels apart (at 1080): a bright line fills more of its gap than a dark one.
  float line = abs(fract(u.y * resolution.y / (4.0 * unit)) - 0.5) * 2.0;
  float bright = clamp(max(col.r, max(col.g, col.b)), 0.0, 1.0);
  float beam = exp(-line * line * mix(3.5, 0.9, sqrt(bright)));
  // Red, green and blue stripes, every other row shifted like bricks.
  float stripe = fract(gl_FragCoord.x / (3.0 * max(unit, 1.0)) + 0.5 * mod(floor(gl_FragCoord.y / (4.0 * unit)), 2.0));
  vec3 mask = 0.55 + 0.45 * cos(6.2831853 * (stripe - vec3(1.0, 3.0, 5.0) / 6.0));
  col *= mix(vec3(1.0), beam * mask * 2.6, amount);
  float corner = smoothstep(0.0, 0.12, min(min(u.x, 1.0 - u.x), min(u.y, 1.0 - u.y)) + 0.03);
  return vec4(col * mix(1.0, corner, amount) * inside.x * inside.y, 1.0);
}"#,
    },
    Effect {
        name: "vhs",
        kind: "look",
        does: "VHS tape: wobble, color bleed, noise and a rolling tracking band",
        settings: &[],
        pixels: &[],
        own_amount: false,
        before: Before::Nothing,
        glsl: r#"vec4 effect(vec2 uv) {
  float unit = resolution.y / 1080.0;
  float line = floor(uv.y * 480.0); // a tape's lines
  float frame = floor(time * 30.0);
  float wobble = (noise(vec2(uv.y * 6.0, time * 3.0)) - 0.5) * 0.006 + (random(vec2(line, frame)) - 0.5) * 0.0009;
  float band = 1.0 - smoothstep(0.0, 0.035, abs(uv.y - fract(time * 0.12) * 1.1 + 0.05));
  float skew = smoothstep(0.985, 1.0, uv.y) * (0.02 + 0.03 * noise(vec2(time * 9.0, 2.0))); // the torn bottom edge
  vec2 u = vec2(uv.x + wobble + skew + band * (random(vec2(line, frame + 0.5)) - 0.5) * 0.045, uv.y);
  // Brightness is a little soft with a ringing edge; color is much softer, and late.
  float y = 0.0;
  vec3 smear = vec3(0.0);
  float total = 0.0;
  for (int i = 0; i < 12; i++) {
    float t = (float(i) + speckle()) / 12.0;
    float w = 1.0 - t;
    smear += pixel(u + vec2(0.004 - t * 0.022, 0.0)).rgb * w;
    total += w;
  }
  smear /= total;
  vec4 c = pixel(u);
  float left = luma(pixel(u - vec2(2.5 * unit / resolution.x, 0.0)).rgb), right = luma(pixel(u + vec2(2.5 * unit / resolution.x, 0.0)).rgb);
  y = luma(c.rgb) * 0.6 + (left + right) * 0.2;
  y += (y - luma(pixel(u - vec2(7.0 * unit / resolution.x, 0.0)).rgb)) * 0.22;
  vec3 col = y + (smear - luma(smear)) * 0.85;
  col = col * vec3(1.03, 0.97, 1.05) * 0.93 + 0.035;
  // Noise lies along the lines.
  col += (noise(vec2(uv.x * 420.0, line * 3.0 + frame * 17.0)) - 0.5) * 0.06;
  col += (vec3(noise(vec2(uv.x * 70.0, line + frame * 5.0)), 0.5, noise(vec2(uv.x * 70.0, line + frame * 9.0 + 400.0))) - 0.5) * 0.05;
  float drop = step(0.9994 - band * 0.12, random(vec2(line, frame + 3.0)));
  col += drop * step(0.55, noise(vec2(uv.x * 22.0 + frame * 7.0, line))) * 0.6;
  col += band * (noise(vec2(uv.x * 160.0, line * 7.0 + frame * 3.0)) - 0.35) * 0.35;
  col *= 0.95 + 0.05 * sin(uv.y * 480.0 * 6.2831853);
  return vec4(col, c.a);
}"#,
    },
    Effect {
        name: "scanlines",
        kind: "look",
        does: "dark horizontal lines (spacing in pixels)",
        settings: &[("spacing", &[3.0]), ("strength", &[0.3])],
        pixels: &["spacing"],
        own_amount: false,
        before: Before::Nothing,
        glsl: r#"vec4 effect(vec2 uv) {
  vec4 c = pixel(uv);
  // How much of this row of pixels lies in the dark half of a line (exact, so no spacing shimmers).
  float a = (gl_FragCoord.y - 0.5) / spacing, b = (gl_FragCoord.y + 0.5) / spacing;
  float dark = (floor(b) * 0.5 + max(fract(b) - 0.5, 0.0) - floor(a) * 0.5 - max(fract(a) - 0.5, 0.0)) / (b - a);
  return vec4(c.rgb * (1.0 - strength * dark * 1.15), c.a);
}"#,
    },
    Effect {
        name: "pixelate",
        kind: "look",
        does: "big square pixels (size in pixels)",
        settings: &[("size", &[16.0])],
        pixels: &["size"],
        own_amount: true,
        before: Before::Nothing,
        glsl: r#"vec4 effectInLight(vec2 uv) {
  vec2 cell = max(1.0, size * amount) / resolution;
  // Each square is the average of what it covers, so it does not flicker as things move.
  vec4 sum = vec4(0.0);
  for (int x = 0; x < 8; x++) for (int y = 0; y < 8; y++) sum += textureLod(source, (floor(uv / cell) + (vec2(x, y) + 0.5) / 8.0) * cell, 0.0) / 64.0;
  return sum.a <= 0.0 ? vec4(0.0) : vec4(sum.rgb / sum.a, sum.a);
}"#,
    },
    Effect {
        name: "posterize",
        kind: "look",
        does: "few flat color levels, like a poster",
        settings: &[("levels", &[5.0])],
        pixels: &[],
        own_amount: false,
        before: Before::Nothing,
        glsl: r#"vec4 effect(vec2 uv) {
  vec4 c = pixel(uv);
  return vec4(floor(c.rgb * (levels - 1.0) + 0.5) / (levels - 1.0), c.a);
}"#,
    },
    Effect {
        name: "halftone",
        kind: "look",
        does: "printed ink dots on paper (size in pixels)",
        settings: &[("size", &[8.0])],
        pixels: &["size"],
        own_amount: false,
        before: Before::Sizes,
        glsl: r#"vec4 effect(vec2 uv) {
  mat2 turn = mat2(0.7071, -0.7071, 0.7071, 0.7071);
  vec2 q = turn * gl_FragCoord.xy;
  // Neighbouring dots grow into each other in the dark parts.
  float ink = 0.0;
  for (int x = -1; x <= 1; x++) for (int y = -1; y <= 1; y++) {
    vec2 cell = (floor(q / size) + vec2(x, y) + 0.5) * size;
    float dark = 1.0 - clamp(luma(toDisplay(textureLod(source, (transpose(turn) * cell) / resolution, log2(max(size * 0.7, 1.0))).rgb)), 0.0, 1.0);
    float radius = size * 0.72 * sqrt(dark) - 0.35;
    ink = max(ink, 1.0 - smoothstep(radius - 0.7, radius + 0.7, length(q - cell)));
  }
  float paper = 0.985 + 0.015 * noise(gl_FragCoord.xy * 0.35);
  return vec4(mix(vec3(0.97, 0.95, 0.9) * paper, vec3(0.08), ink), 1.0);
}"#,
    },
    Effect {
        name: "sketch",
        kind: "look",
        does: "pencil drawing on paper",
        settings: &[("strength", &[1.0])],
        pixels: &[],
        own_amount: false,
        before: Before::Sizes,
        glsl: r#"float stroke(vec2 p, float angle) { // pencil lines in one direction, uneven like a hand's
  vec2 q = vec2(cos(angle) * p.x + sin(angle) * p.y, cos(angle) * p.y - sin(angle) * p.x);
  return smoothstep(0.35, 0.75, noise(vec2(q.x * 0.018, q.y * 0.42)) * 0.75 + noise(q * vec2(0.09, 0.8)) * 0.25 + 0.1);
}
vec4 effect(vec2 uv) {
  vec2 p = uv * vec2(ratio, 1.0) * 1080.0;
  float tooth = noise(p * 0.7) * 0.6 + noise(p * 0.33) * 0.4; // the paper's grain
  float tremble = (noise(p * 0.02) - 0.5) * 2.5 / 1080.0;
  float line = smoothstep(0.05, 0.4, edges(uv + tremble) * strength) + 0.5 * smoothstep(0.1, 0.5, edges(uv - tremble * 1.7) * strength);
  float dark = 1.0 - luma(toDisplay(textureLod(source, uv, 2.0).rgb));
  float shade = smoothstep(0.35, 1.0, dark) * stroke(p, 0.8) * 0.42 + smoothstep(0.62, 1.0, dark) * stroke(p + 300.0, 2.2) * 0.34;
  float ink = clamp(line * 0.9 + shade * strength, 0.0, 1.0) * (0.62 + 0.55 * tooth);
  return vec4(mix(vec3(0.97, 0.96, 0.93) * (0.97 + 0.04 * tooth), vec3(0.13, 0.13, 0.16), clamp(ink, 0.0, 0.95)), pixel(uv).a);
}"#,
    },
    Effect {
        name: "neon",
        kind: "look",
        does: "glowing rainbow outlines on a dark picture",
        settings: &[("strength", &[1.0])],
        pixels: &[],
        own_amount: false,
        before: Before::Neon,
        glsl: r#"vec4 effectInLight(vec2 uv) {
  vec4 c = lightAt(uv);
  return vec4(c.rgb * 0.02 + soft(uv).rgb, c.a);
}"#,
    },
    Effect {
        name: "light-leak",
        kind: "look",
        does: "warm light drifting across the picture (bright footage: lower strength)",
        settings: &[("speed", &[1.0]), ("strength", &[0.4])],
        pixels: &[],
        own_amount: false,
        before: Before::Nothing,
        glsl: r#"vec4 effectInLight(vec2 uv) {
  vec4 c = lightAt(uv);
  vec3 light = vec3(0.0);
  for (int i = 0; i < 4; i++) {
    float f = float(i);
    vec2 centre = vec2(0.5 + 0.75 * sin(clock * 0.31 + f * 2.1), 0.5 + 0.55 * cos(clock * 0.23 + f * 1.7));
    vec2 d = (uv - centre) * vec2(ratio, 1.0);
    float turn = 0.6 + f * 0.9 + clock * 0.05;
    d = mat2(cos(turn), sin(turn), -sin(turn), cos(turn)) * d * vec2(0.75, 1.45); // long, slanted
    float k = dot(d, d);
    light += mix(vec3(1.0, 0.36, 0.07), vec3(1.0, 0.10, 0.12), f / 3.0) * exp(-k * 3.2) + vec3(1.0, 0.72, 0.38) * exp(-k * 14.0) * 0.35;
  }
  light *= 0.8 + 0.2 * noise(vec2(clock * 1.3, 4.0));
  return vec4(glowing(c.rgb, light * strength), c.a);
}"#,
    },
    Effect {
        name: "letterbox",
        kind: "look",
        does: "black cinema bars to this aspect (2.39 = widescreen)",
        settings: &[("aspect", &[2.39])],
        pixels: &[],
        own_amount: true,
        before: Before::Nothing,
        glsl: r#"vec4 effectInLight(vec2 uv) {
  float bar = max(0.0, 1.0 - resolution.x / aspect / resolution.y) * 0.5 * amount;
  float shows = clamp((0.5 - abs(uv.y - 0.5) - bar) * resolution.y + 0.5, 0.0, 1.0); // smooth while the bars move
  vec4 c = lightAt(uv);
  return mix(vec4(0.0, 0.0, 0.0, 1.0), c, bar <= 0.0 ? 1.0 : shows);
}"#,
    },
    Effect {
        name: "tilt-shift",
        kind: "look",
        does: "miniature look: sharp band (focus 0 = top, 1 = bottom), blurred above and below",
        settings: &[("focus", &[0.55]), ("width", &[0.15]), ("radius", &[10.0])],
        pixels: &["radius"],
        own_amount: false,
        before: Before::Sizes,
        glsl: r#"vec4 effectInLight(vec2 uv) {
  float away = smoothstep(width, width + 0.25, abs(uv.y - focus)) * radius * 1.25;
  vec4 c = away > 0.4 ? lens(uv, away) : lightAt(uv);
  vec3 col = toDisplay(c.rgb);
  return vec4(toLight(max(mix(vec3(luma(col)), col, 1.25), 0.0)), c.a);
}"#,
    },
    Effect {
        name: "grade",
        kind: "color",
        does: "exposure (stops), contrast, saturation and warmth (-1 cool .. 1 warm)",
        settings: &[("exposure", &[0.0]), ("contrast", &[1.0]), ("saturation", &[1.0]), ("warmth", &[0.0])],
        pixels: &[],
        own_amount: false,
        before: Before::Nothing,
        glsl: r#"vec4 effect(vec2 uv) {
  vec4 c = lightAt(uv);
  // Exposure and warmth are light, as on a camera. Opened up, the brightest parts ease into white.
  vec3 light = c.rgb * exp2(exposure) * vec3(1.0 + warmth * 0.22, 1.0, 1.0 - warmth * 0.22) / (1.0 + warmth * 0.0309);
  float knee = 1.0 - 0.45 * clamp(exposure, 0.0, 1.0);
  if (knee < 1.0) light = mix(light, knee + (1.0 - knee) * (1.0 - exp(-(light - knee) / (1.0 - knee))), step(knee, light));
  vec3 col = contrasted(toDisplay(light), contrast);
  return vec4(mix(vec3(luma(col)), col, saturation), c.a);
}"#,
    },
    Effect {
        name: "duotone",
        kind: "color",
        does: "two colors: dark parts take one, light parts the other",
        settings: &[("dark", &[0.1, 0.08, 0.3]), ("light", &[1.0, 0.75, 0.3])],
        pixels: &[],
        own_amount: false,
        before: Before::Nothing,
        glsl: r#"vec4 effect(vec2 uv) {
  vec4 c = pixel(uv);
  return vec4(mix(dark, light, smoothstep(0.0, 1.0, luma(c.rgb))), c.a);
}"#,
    },
    Effect {
        name: "tint",
        kind: "color",
        does: "wash the picture with a color",
        settings: &[("color", &[1.0, 0.6, 0.3]), ("strength", &[0.3])],
        pixels: &[],
        own_amount: false,
        before: Before::Nothing,
        glsl: r#"vec4 effectInLight(vec2 uv) {
  vec4 c = lightAt(uv);
  vec3 glass = toLight(color); // like a colored glass over the lens, as bright as before
  return vec4(mix(c.rgb, c.rgb * glass / max(luma(glass), 0.01), strength), c.a);
}"#,
    },
    Effect {
        name: "bw",
        kind: "color",
        does: "black and white",
        settings: &[("contrast", &[1.1])],
        pixels: &[],
        own_amount: false,
        before: Before::Nothing,
        glsl: r#"vec4 effect(vec2 uv) {
  vec4 c = lightAt(uv);
  return vec4(contrasted(toDisplay(vec3(luma(c.rgb))), contrast), c.a);
}"#,
    },
    Effect {
        name: "sepia",
        kind: "color",
        does: "brown old-photo tones",
        settings: &[],
        pixels: &[],
        own_amount: false,
        before: Before::Nothing,
        glsl: r#"vec4 effect(vec2 uv) {
  vec4 c = pixel(uv);
  float l = contrasted(vec3(luma(c.rgb)), 1.15).r;
  // Deep brown to cream, with no color cut off at the top.
  return vec4(pow(vec3(l), vec3(0.66, 0.79, 0.98)) * vec3(1.0, 0.965, 0.85), c.a);
}"#,
    },
    Effect {
        name: "invert",
        kind: "color",
        does: "negative colors",
        settings: &[],
        pixels: &[],
        own_amount: false,
        before: Before::Nothing,
        glsl: r#"vec4 effect(vec2 uv) { vec4 c = pixel(uv); return vec4(1.0 - clamp(c.rgb, 0.0, 1.0), c.a); }"#,
    },
    Effect {
        name: "thermal",
        kind: "color",
        does: "heat camera colors",
        settings: &[],
        pixels: &[],
        own_amount: false,
        before: Before::Nothing,
        glsl: r#"vec4 effect(vec2 uv) {
  float l = clamp(luma(blurred(uv, 2.0).rgb), 0.0, 1.0);
  vec3 col = l < 0.25 ? mix(vec3(0.0, 0.0, 0.15), vec3(0.35, 0.0, 0.7), l / 0.25)
    : l < 0.5 ? mix(vec3(0.35, 0.0, 0.7), vec3(0.95, 0.1, 0.2), (l - 0.25) / 0.25)
    : l < 0.75 ? mix(vec3(0.95, 0.1, 0.2), vec3(1.0, 0.75, 0.0), (l - 0.5) / 0.25)
    : mix(vec3(1.0, 0.75, 0.0), vec3(1.0, 1.0, 0.9), (l - 0.75) / 0.25);
  return vec4(col, pixel(uv).a);
}"#,
    },
    Effect {
        name: "night-vision",
        kind: "color",
        does: "green night-vision goggles",
        settings: &[],
        pixels: &[],
        own_amount: false,
        before: Before::Sizes,
        glsl: r#"vec4 effect(vec2 uv) {
  float unit = resolution.y / 1080.0;
  // Bright parts bloom in the tube.
  float glow = luma(textureLod(source, uv, 5.0).rgb) * 0.6 + luma(textureLod(source, uv, 6.5).rgb) * 0.4;
  float l = toDisplay(vec3(luma(lightAt(uv).rgb) * 2.0 + glow * 0.2)).r;
  l = contrasted(vec3(1.0 - exp(-l * 2.0)), 1.6).r;
  l += grainAt(gl_FragCoord.xy, 1.8 * max(unit, 0.6), floor(time * 30.0)) * 0.028;
  l *= smoothstep(0.95, 0.4, length((uv - 0.5) * vec2(1.0, 0.85)) * 1.4142) * (0.93 + 0.07 * sin(gl_FragCoord.y / max(unit, 0.5) * 2.0944));
  return vec4(mix(vec3(0.08, 1.0, 0.22), vec3(0.75, 1.0, 0.8), smoothstep(0.75, 1.1, l)) * l, 1.0);
}"#,
    },
    Effect {
        name: "fisheye",
        kind: "distort",
        does: "bulging wide lens",
        settings: &[("strength", &[0.5])],
        pixels: &[],
        own_amount: true,
        before: Before::Nothing,
        glsl: r#"vec4 effectInLight(vec2 uv) {
  vec2 q = uv - 0.5;
  float k = strength * amount;
  return lightAt(0.5 + q * (1.0 - k + k * 2.0 * dot(q, q)));
}"#,
    },
    Effect {
        name: "mirror",
        kind: "distort",
        does: "left half reflected onto the right",
        settings: &[],
        pixels: &[],
        own_amount: false,
        before: Before::Nothing,
        glsl: r#"vec4 effectInLight(vec2 uv) { return lightAt(vec2(uv.x > 0.5 ? 1.0 - uv.x : uv.x, uv.y)); }"#,
    },
    Effect {
        name: "kaleidoscope",
        kind: "distort",
        does: "turning mirrored slices",
        settings: &[("segments", &[6.0]), ("speed", &[0.1])],
        pixels: &[],
        own_amount: false,
        before: Before::Nothing,
        glsl: r#"vec4 effectInLight(vec2 uv) {
  vec2 q = (uv - 0.5) * vec2(ratio, 1.0);
  float slice = 6.2831853 / segments;
  float a = mod(atan(q.y, q.x) + clock, slice);
  a = abs(a - slice * 0.5);
  vec2 p = length(q) * vec2(cos(a), sin(a));
  return lightAt(mirrored(p / vec2(ratio, 1.0) + 0.5));
}"#,
    },
    Effect {
        name: "wave",
        kind: "distort",
        does: "wavy sideways ripple (strength in pixels)",
        settings: &[("strength", &[10.0]), ("speed", &[1.0])],
        pixels: &["strength"],
        own_amount: true,
        before: Before::Nothing,
        glsl: r#"vec4 effectInLight(vec2 uv) { return lightAt(vec2(uv.x + sin(uv.y * 18.0 + clock * 4.0) * strength * amount / resolution.x, uv.y)); }"#,
    },
    Effect {
        name: "heat",
        kind: "distort",
        does: "rising heat shimmer (strength in pixels)",
        settings: &[("strength", &[5.0])],
        pixels: &["strength"],
        own_amount: true,
        before: Before::Nothing,
        glsl: r#"vec4 effectInLight(vec2 uv) {
  vec2 p = uv * vec2(ratio * 14.0, 22.0) + vec2(0.0, time * 4.0);
  vec2 n = vec2(noise(p), noise(p + 37.0)) * 0.65 + vec2(noise(p * 2.3 + 11.0), noise(p * 2.3 + 71.0)) * 0.35 - 0.5;
  return lightAt(uv + n * 2.4 * strength * amount / resolution);
}"#,
    },
    Effect {
        name: "shake",
        kind: "distort",
        does: "hand-held camera shake (strength in pixels)",
        settings: &[("strength", &[14.0]), ("speed", &[1.0])],
        pixels: &["strength"],
        own_amount: true,
        before: Before::Nothing,
        glsl: r#"vec4 effectInLight(vec2 uv) {
  float t = clock * 7.0;
  vec2 move = ((vec2(noise(vec2(t * 0.4, 1.7)), noise(vec2(t * 0.4, 9.3))) - 0.5) * 1.2 + (vec2(noise(vec2(t, 21.7)), noise(vec2(t, 29.3))) - 0.5) * 0.8) * strength * amount / resolution;
  float roll = (noise(vec2(t * 0.5, 41.0)) - 0.5) * 0.5 * strength * amount / resolution.y;
  float zoom = 1.0 - 2.4 * strength * amount / min(resolution.x, resolution.y);
  vec2 q = (uv - 0.5) * zoom * vec2(ratio, 1.0);
  return lightAt(0.5 + mat2(cos(roll), sin(roll), -sin(roll), cos(roll)) * q / vec2(ratio, 1.0) + move);
}"#,
    },
    Effect {
        name: "snow",
        kind: "particles",
        does: "falling snow",
        settings: &[("density", &[1.0]), ("speed", &[1.0])],
        pixels: &[],
        own_amount: true,
        before: Before::Nothing,
        glsl: "",
    },
    Effect {
        name: "rain",
        kind: "particles",
        does: "slanted rain streaks and a cooler, darker mood",
        settings: &[("density", &[1.0]), ("speed", &[1.0])],
        pixels: &[],
        own_amount: true,
        before: Before::Nothing,
        glsl: "",
    },
    Effect {
        name: "confetti",
        kind: "particles",
        does: "colorful spinning confetti",
        settings: &[("density", &[1.0]), ("speed", &[1.0])],
        pixels: &[],
        own_amount: true,
        before: Before::Nothing,
        glsl: "",
    },
    Effect {
        name: "embers",
        kind: "particles",
        does: "glowing sparks rising, like from a fire",
        settings: &[("density", &[1.0]), ("speed", &[1.0])],
        pixels: &[],
        own_amount: true,
        before: Before::Nothing,
        glsl: "",
    },
    Effect {
        name: "dust",
        kind: "particles",
        does: "soft dust motes floating in the light",
        settings: &[("density", &[1.0]), ("speed", &[1.0])],
        pixels: &[],
        own_amount: true,
        before: Before::Nothing,
        glsl: "",
    },
    Effect {
        name: "bokeh",
        kind: "particles",
        does: "big soft out-of-focus lights",
        settings: &[("density", &[1.0]), ("speed", &[1.0])],
        pixels: &[],
        own_amount: true,
        before: Before::Nothing,
        glsl: "",
    },
    Effect {
        name: "fireflies",
        kind: "particles",
        does: "blinking fireflies drifting around",
        settings: &[("density", &[1.0]), ("speed", &[1.0])],
        pixels: &[],
        own_amount: true,
        before: Before::Nothing,
        glsl: "",
    },
];

// ---------- Particles ----------
// Each one is a small picture of its own (gpu::Sprites): where it is follows from its number and the time alone, so any
// frame can be drawn on its own and a clip looks the same every time. Number 0 is the farthest; near ones are bigger,
// faster and softer (out of focus). Sizes are parts of the picture's height, so every size of film looks alike.
// `sprite(i)` places number i, `paint(p, s)` colours it (see gpu::Sprites).

struct Particles {
    name: &'static str,
    count: f64, // at density 1
    mix: Mix,
    under: Option<&'static str>, // what happens to the picture behind them (an effectInLight)
    wgsl: &'static str,
}

// density: how many of the `count` there are; most: the highest density in the clip (that many are kept ready).
const PARTICLE_NUMBERS: &[(&str, &str)] = &[("clock", "float"), ("time", "float"), ("density", "float"), ("most", "float"), ("count", "float"), ("amount", "float")];

const PARTICLE_HEADER: &str = r#"
const TURN = 6.2831853;
fn mixed(v: u32) -> u32 {
  let s = v * 747796405u + 2891336453u;
  let w = ((s >> ((s >> 28u) + 4u)) ^ s) * 277803737u;
  return (w >> 22u) ^ w;
}
// Random numbers 0..1 that belong to particle i, by what they are for.
fn rnd(i: u32, what: u32) -> f32 { return f32(mixed(i * 1973u + mixed(what * 9277u + 26699u)) >> 8u) / 16777216.0; }
fn wave(i: u32, what: u32, speed: f32) -> f32 { return sin(n.clock * speed * (0.7 + 0.6 * rnd(i, what)) + rnd(i, what + 1u) * TURN); }
fn height() -> f32 { return n.resolution.y; }
fn aspect() -> f32 { return n.resolution.x / n.resolution.y; }
// 0 = the farthest, 1 = the nearest.
fn near(i: u32) -> f32 { return (f32(i) + 0.5) / (n.count * n.most); }
// 0..1: is it there at this density (coming in softly), times the effect's amount.
fn there(i: u32) -> f32 { return clamp((n.density / n.most - rnd(i, 90u)) * 12.0 + 1.0, 0.0, 1.0) * n.amount; }
// A place that leaves on one side and comes back on the other: from, 0..1 across, to pixels, `edge` heights beyond the picture.
fn around(at: vec2f, edge: f32) -> vec2f {
  let wide = vec2f(aspect(), 1.0) + 2.0 * edge;
  return (fract(at / wide) * wide - edge) * height();
}
fn disc(p: vec2f, soft: f32) -> f32 { return 1.0 - smoothstep(1.0 - soft, 1.0, length(p)); }
// A round thing, never smaller than a pixel (a smaller one is fainter instead): radius in pixels, light.
fn round(at: vec2f, radius: f32, colour: vec4f, more: vec4f) -> Sprite {
  let r = max(radius, 0.9);
  return Sprite(at, vec2f(r, 0.0), vec2f(0.0, r), colour * (radius / r) * (radius / r), more);
}
"#;

const PARTICLES: &[Particles] = &[
    Particles {
        name: "snow",
        count: 900.0,
        mix: Mix::Over,
        under: None,
        wgsl: r#"
fn sprite(i: u32) -> Sprite {
  let z = near(i);
  let size = mix(0.0018, 0.0078, z * z) * (0.7 + 0.6 * rnd(i, 1u));
  // Out of focus: the nearest few are big and faint, the rest nearly sharp.
  let blur = pow(max(z - 0.86, 0.0) / 0.14, 2.0) * 0.007 + (1.0 - z) * 0.0004;
  let fall = mix(0.10, 0.36, z) * (0.85 + 0.3 * rnd(i, 2u));
  let drift = vec2f(0.05 * n.clock * z + 0.022 * wave(i, 3u, 0.9) + 0.008 * wave(i, 5u, 2.3), fall * n.clock);
  let at = around(vec2f(rnd(i, 7u) * 7.0, rnd(i, 8u) * 7.0) + drift, 0.03);
  let radius = (size + blur) * height();
  let sharp = size / (size + blur);
  // A falling flake smears a little downwards while the shutter is open.
  let smear = fall * height() / 110.0;
  let light = there(i) * mix(0.55, 0.95, z) * mix(0.50, 1.0, sharp * sharp);
  var s = round(at, radius, vec4f(light), vec4f(clamp(0.35 + 0.65 * sharp, 0.0, 1.0), 0.0, 0.0, 0.0));
  s.y = vec2f(s.x.x * 0.1, s.y.y + smear * 0.5);
  return s;
}
fn paint(p: vec2f, s: Sprite) -> vec4f { return s.colour * vec4f(0.93, 0.965, 1.0, 1.0) * disc(p, s.more.x); }"#,
    },
    Particles {
        name: "rain",
        count: 1500.0,
        mix: Mix::Light,
        under: Some("vec4 effectInLight(vec2 uv) { vec4 c = lightAt(uv); vec3 wet = mix(vec3(luma(c.rgb)), c.rgb, 0.88) * vec3(0.72, 0.82, 0.87); return vec4(mix(c.rgb, wet, amount), c.a); }"),
        wgsl: r#"
fn sprite(i: u32) -> Sprite {
  let z = near(i);
  let speed = mix(1.7, 3.6, z) * (0.9 + 0.2 * rnd(i, 1u));
  let slant = vec2f(-0.12 + 0.012 * (rnd(i, 2u) - 0.5), 1.0);
  let at = around(vec2f(rnd(i, 3u) * 5.0, rnd(i, 4u) * 5.0) + slant * speed * n.clock, 0.09);
  // As long as the drop falls while the shutter is open.
  let half_ = slant * speed * height() / 100.0;
  let wide = mix(0.00045, 0.0014, z * z) * height();
  let shown = max(wide, 0.65);
  let light = there(i) * mix(0.09, 0.34, z) * (0.6 + 0.8 * rnd(i, 5u)) * wide / shown * 1.5;
  return Sprite(at, vec2f(shown, 0.0), half_, vec4f(vec3f(0.80, 0.90, 1.0) * light, 0.0), vec4f(0.0));
}
fn paint(p: vec2f, s: Sprite) -> vec4f {
  let across = 1.0 - p.x * p.x;
  let along = smoothstep(-1.0, 0.5, p.y) * (1.0 - smoothstep(0.86, 1.0, p.y));
  let light = s.colour.rgb * across * along;
  return vec4f(light, max(light.r, max(light.g, light.b)));
}"#,
    },
    Particles {
        name: "confetti",
        count: 320.0,
        mix: Mix::Over,
        under: None,
        wgsl: r#"
fn sprite(i: u32) -> Sprite {
  let z = near(i);
  let fall = mix(0.13, 0.42, z) * (0.8 + 0.4 * rnd(i, 1u));
  let sway = vec2f(0.05 * wave(i, 2u, 1.7), 0.015 * wave(i, 4u, 3.1));
  let at = around(vec2f(rnd(i, 6u) * 7.0, rnd(i, 7u) * 7.0) + vec2f(0.0, fall * n.clock) + sway, 0.04);
  let size = mix(0.0065, 0.0185, z * z) * (0.8 + 0.4 * rnd(i, 8u)) * height();
  // A flat piece of paper tumbling: it turns in the picture, and tips over about its own long side.
  let spin = rnd(i, 9u) * TURN + n.clock * (rnd(i, 10u) - 0.5) * 5.0;
  let tip = rnd(i, 11u) * TURN + n.clock * mix(2.5, 7.0, rnd(i, 12u));
  let roll = rnd(i, 13u) * TURN + n.clock * mix(0.5, 2.0, rnd(i, 14u));
  let long = vec2f(cos(spin), sin(spin)) * size * (0.55 + 0.45 * abs(cos(roll)));
  let short = vec2f(-sin(spin), cos(spin)) * size * mix(0.42, 0.8, rnd(i, 15u)) * (abs(cos(tip)) + 0.04);
  // Bright when it faces the light, darker on its back, with a flash as it turns through.
  let facing = cos(tip);
  let shine = 0.42 + 0.58 * abs(facing) + 1.6 * pow(max(cos(tip - 0.7), 0.0), 40.0);
  let papers = array<vec3f, 7>(vec3f(0.95, 0.11, 0.17), vec3f(1.0, 0.62, 0.05), vec3f(0.98, 0.86, 0.12), vec3f(0.10, 0.74, 0.35), vec3f(0.07, 0.45, 0.95), vec3f(0.52, 0.20, 0.92), vec3f(1.0, 0.30, 0.62));
  let paper = toLight(papers[u32(rnd(i, 16u) * 6.999)]) * shine * select(0.62, 1.0, facing > 0.0);
  let blur = max(pow(max(z - 0.9, 0.0) * 10.0, 2.0) * 0.45, 0.0);
  return Sprite(at, long, short, vec4f(paper, there(i)), vec4f(length(long), length(short), blur, 0.0));
}
fn paint(p: vec2f, s: Sprite) -> vec4f {
  // Smooth edges: how far inside, in pixels.
  let inside = (1.0 - abs(p)) * max(s.more.xy, vec2f(0.5));
  let edge = clamp(inside / (1.0 + s.more.z * s.more.xy), vec2f(0.0), vec2f(1.0));
  let k = edge.x * edge.y * s.colour.a;
  return vec4f(s.colour.rgb * k, k);
}"#,
    },
    Particles {
        name: "embers",
        count: 230.0,
        mix: Mix::Light,
        under: None,
        wgsl: r#"
fn path(i: u32, clock: f32) -> vec2f { // rising, carried about by hot air
  let z = near(i);
  let up = mix(0.10, 0.34, z) * (0.7 + 0.6 * rnd(i, 1u));
  let a = rnd(i, 2u) * TURN;
  let b = rnd(i, 3u) * TURN;
  let sway = 0.050 * sin(clock * 0.9 + a) + 0.022 * sin(clock * 2.3 + b) + 0.008 * sin(clock * 5.1 + a * 3.0);
  return vec2f(rnd(i, 4u) * 7.0 + sway, 7.0 - (rnd(i, 5u) * 7.0 + up * clock + 0.02 * sin(clock * 1.7 + b)));
}
fn sprite(i: u32) -> Sprite {
  let z = near(i);
  let now = path(i, n.clock);
  let at = around(now + vec2f(0.0, 70.0), 0.05);
  // It smears along its way while the shutter is open.
  let move_ = (now - path(i, n.clock - 0.012)) * height() * 0.9;
  let core = mix(0.0010, 0.0030, z * z) * (0.6 + 0.8 * rnd(i, 6u)) * height();
  let r = max(core, 0.7) * 11.0; // room for the glow
  let along = move_ / max(length(move_), 1e-4);
  let long = along * (r + length(move_));
  let wide = vec2f(-along.y, along.x) * r;
  // They cool as they rise, and flicker.
  let hot = clamp(at.y / height() * 0.75 + 0.35, 0.0, 1.0) * (0.55 + 0.45 * rnd(i, 7u));
  let flicker = 0.62 + 0.38 * sin(n.time * mix(5.0, 13.0, rnd(i, 8u)) + rnd(i, 9u) * TURN);
  let heat = mix(vec3f(1.0, 0.10, 0.012), vec3f(1.0, 0.42, 0.10), hot);
  let light = there(i) * flicker * hot * mix(0.5, 1.4, z) * min(core / 0.7, 1.0);
  return Sprite(at, wide, long, vec4f(heat * light, 0.0), vec4f(r, length(long), max(core, 0.7), 0.0));
}
fn paint(p: vec2f, s: Sprite) -> vec4f {
  // The distance to the line it draws, in pixels.
  let q = vec2f(p.x * s.more.x, max(abs(p.y) * s.more.y - (s.more.y - s.more.x), 0.0));
  let d = length(q) / s.more.z;
  let fade = 1.0 - smoothstep(0.6, 1.0, length(q) / s.more.x);
  let light = s.colour.rgb * (vec3f(7.0, 6.0, 5.0) * exp(-d * d * 0.9) + (0.42 / (1.0 + d * d * 0.55)) * fade);
  return vec4f(light, clamp(max(light.r, max(light.g, light.b)), 0.0, 1.0));
}"#,
    },
    Particles {
        name: "dust",
        count: 420.0,
        mix: Mix::Light,
        under: None,
        wgsl: r#"
fn sprite(i: u32) -> Sprite {
  let z = near(i);
  let drift = vec2f(0.018, -0.008) * n.clock * (0.4 + 1.2 * z) + 0.02 * vec2f(wave(i, 1u, 0.4), wave(i, 3u, 0.33)) + 0.006 * vec2f(wave(i, 5u, 1.1), wave(i, 7u, 1.3));
  let at = around(vec2f(rnd(i, 9u) * 7.0, rnd(i, 10u) * 7.0 + 70.0) + drift, 0.03);
  // In focus only at one distance: nearer and farther motes are bigger, softer and fainter.
  let away = abs(z - 0.45);
  let size = mix(0.0009, 0.0016, rnd(i, 11u));
  let blur = away * away * 0.034 * rnd(i, 12u);
  let radius = (size + blur) * height();
  let spread = size / (size + blur);
  // They glint as they turn in the light.
  let glint = 0.45 + 0.55 * pow(0.5 + 0.5 * wave(i, 13u, 1.6), 2.0) + 0.9 * pow(0.5 + 0.5 * wave(i, 15u, 0.9), 14.0);
  let light = there(i) * glint * mix(0.055, 0.62, spread * spread);
  return round(at, radius, vec4f(vec3f(1.0, 0.86, 0.66) * light, 0.0), vec4f(mix(0.55, 1.0, spread), 0.0, 0.0, 0.0));
}
fn paint(p: vec2f, s: Sprite) -> vec4f {
  let light = s.colour.rgb * disc(p, s.more.x);
  return vec4f(light, clamp(max(light.r, max(light.g, light.b)), 0.0, 1.0));
}"#,
    },
    Particles {
        name: "bokeh",
        count: 34.0,
        mix: Mix::Light,
        under: None,
        wgsl: r#"
fn sprite(i: u32) -> Sprite {
  let z = near(i);
  let drift = vec2f(0.016, -0.009) * n.clock * (0.5 + z) + 0.02 * vec2f(wave(i, 1u, 0.35), wave(i, 3u, 0.27));
  let at = around(vec2f(rnd(i, 5u) * 7.0, rnd(i, 6u) * 7.0 + 70.0) + drift, 0.16);
  let radius = mix(0.028, 0.125, pow(rnd(i, 7u), 1.6)) * height();
  let lamps = array<vec3f, 5>(vec3f(1.0, 0.44, 0.12), vec3f(1.0, 0.63, 0.30), vec3f(1.0, 0.24, 0.10), vec3f(0.30, 0.55, 1.0), vec3f(1.0, 0.80, 0.55));
  let twinkle = 0.72 + 0.28 * wave(i, 8u, 0.8);
  // The bigger the disc, the more its light is spread out.
  let light = there(i) * twinkle * mix(0.30, 0.10, sqrt(radius / (0.125 * height())));
  return round(at, radius, vec4f(lamps[u32(rnd(i, 10u) * 4.999)] * light, 0.0), vec4f(3.0 / max(radius, 3.0) + 0.02 + 0.05 * rnd(i, 11u), 0.0, 0.0, 0.0));
}
fn paint(p: vec2f, s: Sprite) -> vec4f {
  let d = length(p);
  // A lens leaves a brighter rim.
  let light = s.colour.rgb * disc(p, s.more.x) * (0.72 + 0.28 * d * d + 0.55 * smoothstep(0.80, 0.95, d));
  return vec4f(light, clamp(max(light.r, max(light.g, light.b)), 0.0, 1.0));
}"#,
    },
    Particles {
        name: "fireflies",
        count: 64.0,
        mix: Mix::Light,
        under: None,
        wgsl: r#"
fn path(i: u32, clock: f32) -> vec2f { // wandering, never in a straight line
  let a = rnd(i, 1u) * TURN;
  let b = rnd(i, 2u) * TURN;
  let calm = 0.6 + 0.8 * rnd(i, 3u);
  return vec2f(rnd(i, 4u) * 7.0 + 0.10 * sin(clock * 0.45 * calm + a) + 0.045 * sin(clock * 1.1 * calm + b), rnd(i, 5u) * 7.0 + 70.0 + 0.07 * cos(clock * 0.38 * calm + b) + 0.035 * sin(clock * 1.35 * calm + a));
}
fn sprite(i: u32) -> Sprite {
  let z = near(i);
  let now = path(i, n.clock);
  let at = around(now, 0.05);
  let core = mix(0.0020, 0.0052, z * z) * height();
  let r = max(core, 0.7) * 13.0;
  // It swells up quickly, glows and fades, each at its own pace.
  let beat = fract(n.clock * mix(0.22, 0.42, rnd(i, 6u)) + rnd(i, 7u));
  let blink = smoothstep(0.0, 0.10, beat) * (1.0 - smoothstep(0.22, 0.62, beat));
  let light = there(i) * blink * mix(0.45, 1.15, z);
  return Sprite(at, vec2f(r, 0.0), vec2f(0.0, r), vec4f(vec3f(0.62, 1.0, 0.11) * light, 0.0), vec4f(r / max(core, 0.7), 0.0, 0.0, 0.0));
}
fn paint(p: vec2f, s: Sprite) -> vec4f {
  let d = length(p) * s.more.x;
  let light = s.colour.rgb * (exp(-d * d * 0.7) * vec3f(6.0, 4.6, 9.0) + 0.42 / (1.0 + d * d * 0.30) * (1.0 - smoothstep(0.5, 1.0, length(p))));
  return vec4f(light, clamp(max(light.r, max(light.g, light.b)), 0.0, 1.0));
}"#,
    },
];

const LUT_EFFECT: &str = r#"
// Row after row, 1024 colors to a row; red goes fastest, then green, then blue.
vec3 entry(vec3 at) { int n = int(at.r + (at.g + at.b * lutSize) * lutSize + 0.5); return texelFetch(lut, ivec2(n % 1024, n / 1024), 0).rgb; }
vec4 effect(vec2 uv) {
  vec4 c = pixel(uv);
  vec3 v = clamp((c.rgb - lutLow) / (lutHigh - lutLow), 0.0, 1.0) * (lutSize - 1.0);
  vec3 a = min(floor(v), max(lutSize - 2.0, 0.0)), f = v - a;
  // Between the table's colors along the six tetrahedra of its cube, as grading programs do: greys stay grey.
  vec3 first = f.r >= f.g ? (f.r >= f.b ? vec3(1, 0, 0) : vec3(0, 0, 1)) : (f.g >= f.b ? vec3(0, 1, 0) : vec3(0, 0, 1));
  vec3 last = f.r < f.g ? (f.r < f.b ? vec3(1, 0, 0) : vec3(0, 0, 1)) : (f.g < f.b ? vec3(0, 1, 0) : vec3(0, 0, 1));
  float high = max(f.r, max(f.g, f.b)), low = min(f.r, min(f.g, f.b)), middle = f.r + f.g + f.b - high - low;
  vec3 one = lutSize < 2.0 ? vec3(0.0) : vec3(1.0);
  vec3 color = entry(a) * (1.0 - high) + entry(a + first * one) * (high - middle) + entry(a + (vec3(1.0) - last) * one) * (middle - low) + entry(a + one) * low;
  return vec4(color, c.a);
}"#;

const TEST_CARD: &str = r#"
vec4 effect(vec2 uv) {
  vec2 p = uv * vec2(ratio, 1.0);
  vec3 a = variant < 0.5 ? vec3(0.10, 0.45, 0.85) : vec3(0.90, 0.35, 0.20);
  vec3 b = variant < 0.5 ? vec3(0.95, 0.80, 0.30) : vec3(0.20, 0.75, 0.55);
  vec3 col = mix(a, b, uv.y) * (0.85 + 0.15 * mod(floor(p.x * 8.0) + floor(p.y * 8.0), 2.0));
  float circle = smoothstep(0.205, 0.195, length(p - vec2(ratio * 0.5, 0.5)));
  return vec4(mix(col, vec3(1.0), circle * 0.9), 1.0);
}"#;

// ---------- Settings (--set) ----------

/// How a value travels to a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ease {
    Smooth, // starts and ends gently
    Linear,
    Hold, // jumps when the key is reached
    In,   // starts gently
    Out,  // ends gently
}

const EASES: &[(&str, Ease)] = &[("smooth", Ease::Smooth), ("linear", Ease::Linear), ("hold", Ease::Hold), ("in", Ease::In), ("out", Ease::Out)];

impl Ease {
    fn at(self, f: f64) -> f64 {
        match self {
            Ease::Smooth => f * f * (3.0 - 2.0 * f),
            Ease::Linear => f,
            Ease::Hold => 0.0,
            Ease::In => f * f,
            Ease::Out => f * (2.0 - f),
        }
    }

    // How much of the way was travelled, summed from 0 to f (the area under `at`).
    fn area(self, f: f64) -> f64 {
        match self {
            Ease::Smooth => f * f * f - f * f * f * f / 2.0,
            Ease::Linear => f * f / 2.0,
            Ease::Hold => 0.0,
            Ease::In => f * f * f / 3.0,
            Ease::Out => f * f - f * f * f / 3.0,
        }
    }
}

/// A setting over time: one value, or keys it moves between.
#[derive(Debug, Clone, PartialEq)]
struct Setting {
    keys: Vec<Key>,
}

#[derive(Debug, Clone, PartialEq)]
struct Key {
    time: f64,
    value: Numbers,
    ease: Ease,
}

impl Setting {
    fn still(value: Numbers) -> Setting {
        Setting { keys: vec![Key { time: 0.0, value, ease: Ease::Smooth }] }
    }

    // "1.5", "0.5 0.2" (a vector), "#FF8800" (a color), or keys: "0@0>24@1.5" (0 at the start, 24 at 1.5 s),
    // "#000000@0>#FF8800@2:linear" (how it gets there: smooth, linear, hold, in, out).
    fn parse(text: &str) -> Result<Setting> {
        if !text.contains('@') {
            return Ok(Setting::still(parse_value(text)?));
        }
        let mut keys: Vec<Key> = Vec::new();
        for part in text.split('>') {
            let help = || format!("\"{}\" is not a key. Write value@second with > between keys: \"0@0>24@1.5\", \"#000000@0>#FF8800@2:linear\" (smooth, linear, hold, in, out).", part.trim());
            let (value, when) = part.rsplit_once('@').with_context(help)?;
            let (time, ease) = when.split_once(':').unwrap_or((when, "smooth"));
            let time = js_number(time.trim().trim_end_matches('s'));
            let ease = EASES.iter().find(|(name, _)| *name == ease.trim()).with_context(help)?.1;
            let value = parse_value(value)?;
            if !time.is_finite() || when.trim().is_empty() {
                bail!("{}", help());
            }
            if keys.last().is_some_and(|before| before.time >= time) {
                bail!("The keys \"{text}\" must go forward in time.");
            }
            if keys.first().is_some_and(|first| first.value.len() != value.len()) {
                bail!("The keys \"{text}\" must all have the same kind of value.");
            }
            keys.push(Key { time, value, ease });
        }
        Ok(Setting { keys })
    }

    fn text(&self) -> String {
        let one = |value: &Numbers| value.iter().map(|n| format!("{n}")).collect::<Vec<_>>().join(" ");
        if let [key] = self.keys.as_slice() {
            return one(&key.value);
        }
        let ease = |ease: Ease| EASES.iter().find(|(_, known)| *known == ease).map_or("smooth", |(name, _)| name);
        self.keys.iter().map(|key| format!("{}@{}:{}", one(&key.value), key.time, ease(key.ease))).collect::<Vec<_>>().join(">")
    }

    fn at(&self, time: f64) -> Numbers {
        let after = self.keys.iter().position(|key| key.time > time);
        match after {
            Some(0) => self.keys[0].value.clone(),
            None => self.keys[self.keys.len() - 1].value.clone(),
            Some(n) => {
                let (a, b) = (&self.keys[n - 1], &self.keys[n]);
                let f = b.ease.at((time - a.time) / (b.time - a.time));
                a.value.iter().zip(&b.value).map(|(a, b)| a + (b - a) * f).collect()
            }
        }
    }

    // Its (first) value added up from second 0 to `time`: how far something has come that moves at this speed. So a
    // changing speed changes how fast things go, and nothing ever jumps.
    fn travelled(&self, time: f64) -> f64 {
        let (first, last) = (&self.keys[0], &self.keys[self.keys.len() - 1]);
        // From the first key on (a negative stretch before it counts back).
        let upto = |time: f64| -> f64 {
            if time <= first.time {
                return first.value[0] * (time - first.time);
            }
            let mut sum = 0.0;
            for pair in self.keys.windows(2) {
                let (a, b) = (&pair[0], &pair[1]);
                let length = b.time - a.time;
                let f = ((time - a.time) / length).clamp(0.0, 1.0);
                sum += length * (a.value[0] * f + (b.value[0] - a.value[0]) * b.ease.area(f));
            }
            sum + last.value[0] * (time - last.time).max(0.0)
        };
        upto(time) - upto(0.0)
    }

    fn most(&self) -> f64 {
        self.keys.iter().map(|key| key.value[0]).fold(0.0, f64::max)
    }
}

// Read one value: "1.5", "0.5 0.2" (a vector) or "#FF8800" (a color).
fn parse_value(text: &str) -> Result<Numbers> {
    static HEX: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?i)^#([0-9a-f]{6}|[0-9a-f]{8})$").expect("hex pattern"));
    let trimmed = text.trim();
    if HEX.is_match(trimmed) {
        let digits = &trimmed[1..];
        return Ok((0..digits.len()).step_by(2).map(|i| f64::from(u8::from_str_radix(&digits[i..i + 2], 16).unwrap_or(0)) / 255.0).collect());
    }
    if trimmed == "true" || trimmed == "false" {
        return Ok(vec![if trimmed == "true" { 1.0 } else { 0.0 }]);
    }
    let numbers: Numbers = if trimmed.is_empty() { vec![0.0] } else { trimmed.split_whitespace().map(js_number).collect() };
    if numbers.iter().any(|n| n.is_nan()) {
        bail!("\"{text}\" is not a setting value. Use a number, numbers with spaces (\"1 0\") or a color (\"#FF8800\"), or keys over time (\"0@0>1.5@2\").");
    }
    Ok(numbers)
}

/// "strength=1.5, bloom.radius=0@0>20@1, dark=#102030" → { strength: "1.5", "bloom.radius": "0@0>20@1", dark: "#102030" }
pub fn parse_set(text: &str) -> Result<IndexMap<String, String>> {
    let mut set = IndexMap::new();
    for part in text.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let mut pieces = part.split('=');
        let (key, value) = (pieces.next().unwrap_or(""), pieces.next());
        let Some(value) = value.filter(|_| !key.is_empty()) else {
            bail!("--set takes name=value pairs, like --set \"strength=1.5,radius=20\". Got \"{part}\".");
        };
        set.insert(key.trim().to_string(), value.trim().to_string());
    }
    Ok(set)
}

// The settings in `set` that belong to one effect or transition (plain "name" or "effect.name").
fn settings_for(owner: &str, defaults: &IndexMap<String, Numbers>, set: &IndexMap<String, String>, used: &mut HashSet<String>) -> Result<IndexMap<String, Setting>> {
    let mut values: IndexMap<String, Setting> = defaults.iter().map(|(name, value)| (name.clone(), Setting::still(value.clone()))).collect();
    // "bloom.radius" goes before a plain "radius".
    for (key, text) in set.iter().filter(|(key, _)| !key.contains('.')).chain(set.iter().filter(|(key, _)| key.contains('.'))) {
        let (prefix, name) = key.split_once('.').unwrap_or((owner, key.as_str()));
        let Some(wanted) = defaults.get(name).filter(|_| prefix == owner) else { continue };
        let value = Setting::parse(text)?;
        if value.keys[0].value.len() != wanted.len() {
            let takes = if wanted.len() == 1 { "a number".to_string() } else { format!("{} numbers or a color", wanted.len()) };
            bail!("{owner} {name} takes {takes}.");
        }
        values.insert(name.to_string(), value);
        used.insert(key.clone());
    }
    Ok(values)
}

/// The settings of a film drawn at another size: `unit` is the size (a draft at a third: 1/3). Settings measured in
/// pixels shrink along (also their defaults and their keys), so a draft looks like a small copy of the film.
pub fn scaled_settings(names: &[String], set: &IndexMap<String, String>, unit: f64) -> Result<IndexMap<String, String>> {
    let mut set = set.clone();
    if unit == 1.0 {
        return Ok(set);
    }
    for effect in names.iter().filter_map(|name| find_effect(name)) {
        // Grain is also fainter in a draft: a full-size film's grain, seen at a third of the size, averages out.
        let faint: &[&str] = if effect.name == "grain" && unit < 1.0 { &["strength"] } else { &[] };
        for name in effect.pixels.iter().chain(faint) {
            let key = format!("{}.{name}", effect.name);
            let mut setting = match set.get(&key).or_else(|| set.get(*name)) {
                Some(given) => Setting::parse(given)?,
                None => Setting::still(effect.defaults()[*name].clone()),
            };
            setting.keys.iter_mut().flat_map(|key| key.value.iter_mut()).for_each(|n| *n = round_to(*n * unit, 4));
            set.insert(key, setting.text());
        }
    }
    Ok(set)
}

// ---------- Effect chains ----------

/// One prepared effect: its shader (or particles), its settings over time, and its pictures.
#[non_exhaustive]
pub struct Step {
    pub name: String,
    draws: Draws,
    before: Before,
    settings: IndexMap<String, Setting>,
    /// How strong it is over time (the setting `amount`), on top of the Moment's.
    amount: Setting,
    table: Option<Picture>, // the LUT
}

enum Draws {
    Shader(Shader),
    Particles { under: Option<Shader>, sprites: Sprites, count: f64 },
}

// What every effect is given for a frame; its own settings come after these.
const MOMENT: &[(&str, &str)] = &[("time", "float"), ("progress", "float"), ("amount", "float"), ("clock", "float")];

// The GLSL type for a setting with this many numbers.
fn glsl_type(count: usize) -> &'static str {
    ["float", "float", "vec2", "vec3", "vec4"][count.min(4)]
}

// The full shader for an effect: header, the effect, then `shade`, which mixes by `amount` (unless the effect does that
// itself) and answers light. own: an agent's file (it gets only the helpers it knows).
fn effect_shader(name: &str, code: &str, settings: &[(&str, &str)], mixes: bool, pictures: &[&str], own: bool) -> Result<Shader> {
    let in_light = code.contains("vec4 effectInLight");
    let soft = if pictures.contains(&"softened") { "vec4 soft(vec2 uv) { return textureLod(softened, uv, 0.0); }\n" } else { "" };
    let head = format!("{EFFECT_HEADER}{}{soft}", if own { "" } else { OWN_HEADER });
    let mix = |read: &str| if mixes { format!("  if (amount != 1.0) c = mix({read}(uv), c, amount);\n") } else { String::new() };
    let tail = if in_light {
        format!("\nvec4 shade(vec2 uv) {{\n  vec4 c = effectInLight(uv);\n{}  c.a = clamp(c.a, 0.0, 1.0);\n  return vec4(c.rgb * c.a, c.a);\n}}", mix("lightAt"))
    } else {
        format!("\nvec4 shade(vec2 uv) {{\n  vec4 c = effect(uv);\n{}  c.a = clamp(c.a, 0.0, 1.0);\n  return vec4(toLight(max(c.rgb, 0.0)) * c.a, c.a);\n}}", mix("pixel"))
    };
    let numbers: Vec<(&str, &str)> = MOMENT.iter().chain(settings).copied().collect();
    Shader::glsl(name, &format!("{head}{code}{tail}"), pictures, &numbers, head.matches('\n').count() + 1)
}

// A .cube LUT: its table on the chip (colours as they are written, also above 1 or below 0), size, and the range of
// colours it is for.
struct Lut {
    size: usize,
    low: [f64; 3],
    high: [f64; 3],
    table: Picture,
}

fn load_lut(file: &str) -> Result<Lut> {
    let mut rows: Vec<[f64; 3]> = Vec::new();
    let mut size = 0usize;
    let mut low = [0.0, 0.0, 0.0];
    let mut high = [1.0, 1.0, 1.0];
    let three = |words: &[&str]| -> [f64; 3] { [0, 1, 2].map(|k| words.get(k).map(|w| js_number(w)).unwrap_or(f64::NAN)) };
    for raw in std::fs::read_to_string(require_file(file)?)?.trim_start_matches('\u{feff}').lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with("TITLE") {
            continue;
        }
        let words: Vec<&str> = line.split_whitespace().collect();
        match words[0] {
            "LUT_3D_SIZE" => size = words.get(1).map(|w| js_number(w)).filter(|n| n.is_finite() && *n > 0.0).unwrap_or(0.0) as usize,
            "DOMAIN_MIN" => low = three(&words[1..]),
            "DOMAIN_MAX" => high = three(&words[1..]),
            // DaVinci Resolve's way to say the same for all three.
            "LUT_3D_INPUT_RANGE" => {
                let range = three(&words[1..]);
                (low, high) = ([range[0]; 3], [range[1]; 3]);
            }
            first if first.trim_start_matches('-').starts_with(|c: char| c.is_ascii_digit() || c == '.') => rows.push(three(&words)), // red green blue
            _ => {}
        }
    }
    if size == 0 || size > 256 || rows.len() != size * size * size {
        bail!("{file} is not a 3D .cube LUT (need LUT_3D_SIZE and size³ rows).");
    }
    if let Some(row) = rows.iter().position(|row| row.iter().any(|n| !n.is_finite())) {
        bail!("{file} has a color that is not three numbers (color {} of the table).", row + 1);
    }
    if (0..3).any(|k| !(low[k].is_finite() && high[k].is_finite() && low[k] < high[k])) {
        bail!("{file} has a DOMAIN_MIN that is not below its DOMAIN_MAX.");
    }
    let height = rows.len().div_ceil(1024);
    let mut table: Vec<f32> = rows.iter().flat_map(|rgb| [rgb[0] as f32, rgb[1] as f32, rgb[2] as f32, 1.0]).collect();
    table.resize(1024 * height * 4, 0.0);
    Ok(Lut { size, low, high, table: Picture::from_numbers(&table, 1024, height as u32)? })
}

/// Every built-in effect name (plus "lut").
pub fn effect_names() -> Vec<String> {
    EFFECTS.iter().map(|e| e.name.to_string()).chain(["lut".to_string()]).collect()
}

fn find_effect(name: &str) -> Option<&'static Effect> {
    EFFECTS.iter().find(|e| e.name == name)
}

// The settings an agent's file declares: `uniform float strength = 0.5;`. Their lines are emptied (so errors keep their
// line numbers); joEdit declares them itself.
fn own_settings(code: &str) -> (String, IndexMap<String, (String, Numbers)>) {
    static UNIFORM: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"(?m)^[ \t]*uniform\s+(float|int|bool|vec2|vec3|vec4|ivec2)\s+(\w+)\s*(?:=\s*([^;]+))?;").expect("uniform pattern"));
    let mut settings = IndexMap::new();
    let code = UNIFORM.replace_all(code, |found: &regex::Captures| {
        let kind = found[1].to_string();
        let count = match kind.as_str() {
            "vec2" | "ivec2" => 2,
            "vec3" => 3,
            "vec4" => 4,
            _ => 1,
        };
        let given = found.get(3).map_or("0", |value| value.as_str()).trim();
        let inner = given.rsplit_once('(').map_or(given, |(_, inside)| inside.trim_end_matches(')'));
        let mut value: Numbers = inner.split(',').map(|n| if n.trim() == "true" { 1.0 } else { js_number(n.trim()) }).map(|n| if n.is_finite() { n } else { 0.0 }).collect();
        let last = value.last().copied().unwrap_or(0.0);
        value.resize(count, last); // vec3(0.5)
        if !MOMENT.iter().any(|(name, _)| *name == &found[2]) && &found[2] != "resolution" {
            settings.insert(found[2].to_string(), (kind, value));
        }
        "\n".repeat(found[0].matches('\n').count())
    });
    (code.into_owned(), settings)
}

/// Turn effect names (or .glsl files) and --set values into ready effects, in order. lut: a .cube file.
pub fn prepare_effects(names: &[String], set: &IndexMap<String, String>, lut: Option<&str>) -> Result<Vec<Step>> {
    if names.is_empty() {
        bail!("Name at least one effect with --effect, e.g. --effect bloom,grain. See: {CLI} fx list");
    }
    let mut used = HashSet::new();
    let mut known = Vec::new();
    let mut steps = Vec::new();
    for name in names {
        // Every effect has `amount`; an agent's file goes by its name without the folder and ending.
        let owner = if name.ends_with(".glsl") { Path::new(name).file_stem().map(path_string).unwrap_or_default() } else { name.clone() };
        let mut take = |defaults: IndexMap<String, Numbers>| -> Result<(IndexMap<String, Setting>, Setting)> {
            known.extend(defaults.keys().map(|setting| format!("{owner}.{setting}")));
            let mut all = defaults;
            all.insert("amount".to_string(), vec![1.0]);
            let mut settings = settings_for(&owner, &all, set, &mut used)?;
            let amount = settings.shift_remove("amount").unwrap_or_else(|| Setting::still(vec![1.0]));
            Ok((settings, amount))
        };
        if name.ends_with(".glsl") {
            let (code, declared) = own_settings(&std::fs::read_to_string(require_file(name)?)?);
            let kinds: Vec<(&str, &str)> = declared.iter().map(|(name, (kind, _))| (name.as_str(), kind.as_str())).collect();
            let shader = effect_shader(name, &code, &kinds, true, &["source"], true)?;
            let (settings, amount) = take(declared.iter().map(|(name, (_, value))| (name.clone(), value.clone())).collect())?;
            let before = if code.contains("blurred") { Before::Sizes } else { Before::Nothing };
            steps.push(Step { name: name.clone(), draws: Draws::Shader(shader), before, settings, amount, table: None });
            continue;
        }
        if name == "lut" {
            let Some(lut) = lut else { bail!("The lut effect needs a .cube file: --lut look.cube") };
            let lut = load_lut(lut)?;
            let shader = effect_shader(name, LUT_EFFECT, &[("lutSize", "float"), ("lutLow", "vec3"), ("lutHigh", "vec3")], true, &["source", "lut"], false)?;
            let (_, amount) = take(IndexMap::new())?;
            let settings = [("lutSize", vec![lut.size as f64]), ("lutLow", lut.low.to_vec()), ("lutHigh", lut.high.to_vec())];
            let settings = settings.into_iter().map(|(name, value)| (name.to_string(), Setting::still(value))).collect();
            steps.push(Step { name: name.clone(), draws: Draws::Shader(shader), before: Before::Nothing, settings, amount, table: Some(lut.table) });
            continue;
        }
        let Some(effect) = find_effect(name) else {
            bail!("Unknown effect \"{name}\". Effects: {}, or your own file.glsl", effect_names().join(", "));
        };
        let (settings, amount) = take(effect.defaults())?;
        let draws = match PARTICLES.iter().find(|p| p.name == effect.name) {
            Some(particles) => Draws::Particles {
                under: particles.under.map(|code| effect_shader(name, code, &[], false, &["source"], false)).transpose()?,
                sprites: Sprites::wgsl(name, &format!("{PARTICLE_HEADER}{}", particles.wgsl), particles.mix, &[], PARTICLE_NUMBERS)?,
                count: particles.count,
            },
            None => {
                let kinds: Vec<(&str, &str)> = effect.settings.iter().map(|(name, value)| (*name, glsl_type(value.len()))).collect();
                let pictures: &[&str] = if matches!(effect.before, Before::Nothing | Before::Sizes) { &["source"] } else { &["source", "softened"] };
                Draws::Shader(effect_shader(name, effect.glsl, &kinds, !effect.own_amount, pictures, false)?)
            }
        };
        steps.push(Step { name: name.clone(), draws, before: effect.before, settings, amount, table: None });
    }
    let unused: Vec<&str> = set.keys().filter(|key| !used.contains(*key)).map(String::as_str).collect();
    if !unused.is_empty() {
        let known = if known.is_empty() { "none".to_string() } else { known.join(", ") };
        bail!("No effect here has the setting {}. Settings: {known} (and amount for each)", unused.join(", "));
    }
    Ok(steps)
}

/// The moment a frame is at: time in seconds, progress 0..1 through the clip, amount 0..1 (default 1).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Moment {
    pub time: f64,
    pub progress: f64,
    pub amount: Option<f64>,
}

/// Run effects on a picture on the chip. Settings with keys take the value they have at `moment.time`.
pub fn run_effects(source: &Picture, steps: &[Step], moment: Moment) -> Result<Picture> {
    let mut picture = source.clone();
    for step in steps {
        let amount = moment.amount.unwrap_or(1.0) * step.amount.at(moment.time)[0];
        let mut numbers: Vec<(&str, Vec<f32>)> = vec![("time", vec![moment.time as f32]), ("progress", vec![moment.progress as f32]), ("amount", vec![amount as f32])];
        // `clock` runs at the effect's own speed.
        let clock = step.settings.get("speed").map_or(moment.time, |speed| speed.travelled(moment.time));
        numbers.push(("clock", vec![clock as f32]));
        numbers.extend(step.settings.iter().map(|(name, setting)| (name.as_str(), setting.at(moment.time).iter().map(|n| *n as f32).collect())));
        let setting = |name: &str| step.settings.get(name).map_or(0.0, |setting| setting.at(moment.time)[0] as f32);
        let (width, height) = (picture.width, picture.height);
        picture = match &step.draws {
            Draws::Particles { under, sprites, count } => {
                let under = match under {
                    Some(shader) => shader.draw(width, height, &[&picture], &borrowed(&numbers))?,
                    None => picture,
                };
                let most = step.settings["density"].most().min(40.0);
                if most <= 0.0 || amount <= 0.0 {
                    under
                } else {
                    numbers.extend([("most", vec![most as f32]), ("count", vec![*count as f32])]);
                    sprites.draw(under, (count * most).ceil() as u32, &[], &borrowed(&numbers))?
                }
            }
            Draws::Shader(shader) => {
                let softened = match step.before {
                    Before::Nothing | Before::Sizes => None,
                    Before::Blur => Some(picture.blurred(setting("radius") * 0.577)?),
                    Before::Glow => Some(glow(&picture, setting("threshold"), setting("radius"))?),
                    Before::Neon => Some(neon(&picture, setting("strength"), moment.time as f32)?),
                };
                if step.before == Before::Sizes {
                    picture = picture.with_mips()?;
                }
                let pictures: Vec<&Picture> = [&picture].into_iter().chain(&softened).chain(&step.table).collect();
                shader.draw(width, height, &pictures, &borrowed(&numbers))?
            }
        };
    }
    Ok(picture)
}

fn borrowed<'a>(numbers: &'a [(&'a str, Vec<f32>)]) -> Vec<(&'a str, &'a [f32])> {
    numbers.iter().map(|(name, value)| (*name, value.as_slice())).collect()
}

// The light above a threshold, spread the way a lens does it: tight and bright around the source, wide and faint
// further out. radius: how far the main part reaches, in pixels.
fn glow(picture: &Picture, threshold: f32, radius: f32) -> Result<Picture> {
    let (width, height) = (picture.width, picture.height);
    let bright = Shader::glsl("bright", BRIGHT, &["source"], &[("threshold", "float")], 1)?.draw(width, height, &[picture], &[("threshold", &[threshold])])?;
    spread(&bright, radius)
}

const BRIGHT: &str = "vec4 shade(vec2 uv) {
  vec4 c = textureLod(source, uv, 0.0);
  float l = toDisplay(vec3(max(c.r, max(c.g, c.b)))).r;
  // Comes in softly around the threshold, so nothing pops as the light changes.
  float knee = 0.12;
  float over = clamp(l - threshold + knee, 0.0, 2.0 * knee);
  float k = max(l - threshold, over * over / (4.0 * knee)) / max(l, 1e-4) / max(1.0 - threshold, 0.05);
  // White in a picture file is where the file ends, not the light: a lamp is brighter than the paper beside it.
  return vec4(c.rgb * min(k, 1.0) * (1.0 + 3.0 * smoothstep(0.88, 1.0, l)), 0.0);
}";

fn spread(light: &Picture, radius: f32) -> Result<Picture> {
    let near = light.blurred(radius * 0.3)?;
    let middle = near.blurred(radius * 0.75)?;
    let far = middle.blurred(radius * 2.4)?;
    let code = "vec4 shade(vec2 uv) { return textureLod(near, uv, 0.0) * 0.65 + textureLod(middle, uv, 0.0) * 0.55 + textureLod(far, uv, 0.0) * 0.6; }";
    Shader::glsl("spread", code, &["near", "middle", "far"], &[], 1)?.draw(light.width, light.height, &[&near, &middle, &far], &[])
}

// Tubes of light along the edges of a picture, with the glow around them.
fn neon(picture: &Picture, strength: f32, time: f32) -> Result<Picture> {
    let (width, height) = (picture.width, picture.height);
    let unit = height as f32 / 1080.0;
    let calm = picture.blurred(1.1 * unit)?; // fine texture is not an edge
    let code = format!(
        "{EFFECT_HEADER}
vec4 shade(vec2 uv) {{
  float e = smoothstep(0.10, 0.55, edges(uv) * strength * 1.5);
  vec3 hue = 0.5 + 0.5 * cos(6.2831 * (uv.x * 0.5 + time * 0.1 + vec3(0.0, 0.33, 0.67)));
  return vec4(toLight(hue) * e * 1.6, 0.0);
}}"
    );
    let lines = Shader::glsl("neon lines", &code, &["source"], &[("time", "float"), ("strength", "float")], 1)?.draw(width, height, &[&calm], &[("time", &[time]), ("strength", &[strength])])?;
    let glow = spread(&lines, 14.0 * unit)?;
    let code = "vec4 shade(vec2 uv) { vec3 line = textureLod(lines, uv, 0.0).rgb; return vec4(line + min(dot(line, vec3(0.3)), 1.0) * 0.35 + textureLod(glow, uv, 0.0).rgb * 1.1, 0.0); }";
    Shader::glsl("neon", code, &["lines", "glow"], &[], 1)?.draw(width, height, &[&lines, &glow], &[])
}

/// Run effects on one frame of RGBA pixels and return the new pixels.
pub fn effect_frame(pixels: Vec<u8>, width: u32, height: u32, steps: &[Step], moment: Moment) -> Result<Vec<u8>> {
    if steps.is_empty() {
        return Ok(pixels);
    }
    run_effects(&Picture::from_frame(&pixels, width, height, &Format::RGBA)?, steps, moment)?.to_frame(&Format::RGBA)
}

/// A setting value: a number, or numbers (a vec2/vec3/vec4, or a color "#FF8800" as 3 numbers).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum UniformValue {
    Number(f64),
    List(Vec<f64>),
}

/// Shader uniforms by name.
pub type Uniforms = IndexMap<String, UniformValue>;

/// RGBA pixels of a picture handed to a shader.
#[derive(Debug, Clone, Copy)]
pub struct Pixels<'a> {
    pub pixels: &'a [u8],
    pub width: u32,
    pub height: u32,
}

// Pictures handed to shader_frame lately, with their bytes: a parallax's photo and depth map are the same every frame,
// and need to go to the chip only once.
static SENT: Mutex<Vec<(Vec<u8>, Picture)>> = Mutex::new(Vec::new());

// Values as they are, 0..255 as 0..1, with no idea of light.
const VALUES: Format = Format { premultiplied: true, colour: gpu::Colour { curve: gpu::Curve::Linear, ..gpu::Colour::SRGB }, ..Format::RGBA };

/// Draw any complete fragment shader (GLSL 330 with its own `void main`, writing `finalColor`) into a width x height
/// picture. uniforms: numbers by name. pictures: RGBA pictures by sampler name; the shader reads and writes plain values,
/// 0..1 as in the bytes. It can use `gl_FragCoord.xy / resolution` as uv (top-left = 0,0); `resolution` is set for it.
pub fn shader_frame(source: &str, width: u32, height: u32, uniforms: &Uniforms, pictures: &[(&str, Pixels)]) -> Result<Vec<u8>> {
    // What the engine declares itself is taken out (lines kept, so errors still name the right one).
    static OWN: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"(?m)^[ \t]*(?:#version[^\n]*|(?:layout\s*\([^)]*\)\s*)?out\s+vec4\s+finalColor\s*;|uniform\s+(\w+)\s+(\w+)\s*;)").expect("declaration pattern"));
    let mut kinds: Vec<(String, String)> = Vec::new();
    let code = OWN.replace_all(source, |found: &regex::Captures| {
        if let (Some(kind), Some(name)) = (found.get(1), found.get(2))
            && kind.as_str() != "sampler2D"
            && name.as_str() != "resolution"
        {
            kinds.push((name.as_str().to_string(), kind.as_str().to_string()));
        }
        ""
    });
    let kinds: Vec<(&str, &str)> = kinds.iter().map(|(name, kind)| (name.as_str(), kind.as_str())).collect();
    let names: Vec<&str> = pictures.iter().map(|(name, _)| *name).collect();
    let shader = Shader::glsl("your shader", &code, &names, &kinds, 1)?;
    let mut inputs = Vec::new();
    for (_, picture) in pictures {
        let mut sent = SENT.lock().unwrap_or_else(PoisonError::into_inner);
        let known = sent.iter().find(|(bytes, on_chip)| (on_chip.width, on_chip.height) == (picture.width, picture.height) && bytes == picture.pixels);
        let on_chip = match known {
            Some((_, on_chip)) => on_chip.clone(),
            None => {
                let on_chip = Picture::from_frame(picture.pixels, picture.width, picture.height, &VALUES)?;
                if sent.len() >= 4 {
                    sent.remove(0);
                }
                sent.push((picture.pixels.to_vec(), on_chip.clone()));
                on_chip
            }
        };
        inputs.push(on_chip);
    }
    // A number the shader has but was not given is 0, as in OpenGL.
    let numbers: Vec<(&str, Vec<f32>)> = kinds
        .iter()
        .map(|(name, kind)| {
            let given = match uniforms.get(*name) {
                Some(UniformValue::Number(n)) => vec![*n as f32],
                Some(UniformValue::List(list)) => list.iter().map(|n| *n as f32).collect(),
                None => vec![0.0; if kind.contains("vec") { kind.chars().last().and_then(|c| c.to_digit(10)).unwrap_or(1) as usize } else { 1 }],
            };
            (*name, given)
        })
        .collect();
    shader.draw(width, height, &inputs.iter().collect::<Vec<_>>(), &borrowed(&numbers))?.to_frame(&VALUES)
}

// ---------- Transitions ----------
// From the gl-transitions collection (MIT/BSD, in libs) plus joEdit's own. Each defines
// `vec4 transition(vec2 p)` with getFromColor(p), getToColor(p), progress and ratio (p.y = 0 is the bottom).
// The collection was made for display values and gets those. joEdit's own, and those that smear the picture (IN_LIGHT),
// get light: a moving highlight leaves a bright streak, as on film.

const IN_LIGHT: &[&str] = &["cross-zoom", "linear-blur", "simple-zoom", "directional-warp"];

const TRANSITION_HEADER: &str = "
vec4 toStraight(vec4 c) { return c.a <= 0.0 ? vec4(0.0) : vec4(toDisplay(c.rgb / c.a), c.a); }
vec4 getFromColor(vec2 p) { return SEEN(textureLod(fromTexture, vec2(p.x, 1.0 - p.y), 0.0)); }
vec4 getToColor(vec2 p) { return SEEN(textureLod(toTexture, vec2(p.x, 1.0 - p.y), 0.0)); }
float speckle() { return fract(52.9829189 * fract(dot(gl_FragCoord.xy, vec2(0.06711056, 0.00583715)))); }
";

// The camera swings away: slow, very fast in the middle, slow. The smear is as long as the way it goes in that moment.
const WHIP: &str = r#"vec4 transition(vec2 p) {
  float blur = sin(3.14159 * progress) * 0.28;
  vec4 sum = vec4(0.0);
  for (int i = 0; i < 40; i++) {
    vec2 q = p - direction * (progress + ((float(i) + speckle()) / 40.0 - 0.5) * blur);
    bool first = q == clamp(q, 0.0, 1.0) || dot(q - 0.5, direction) > 0.0;
    sum += first ? getFromColor(1.0 - abs(1.0 - abs(q))) : getToColor(1.0 - abs(1.0 - abs(q + direction)));
  }
  return sum / 40.0;
}"#;

const OWN_TRANSITIONS: &[OwnTransition] = &[
    OwnTransition { name: "whip-left", settings: &[("direction", &[-1.0, 0.0])], glsl: WHIP },
    OwnTransition { name: "whip-right", settings: &[("direction", &[1.0, 0.0])], glsl: WHIP },
    OwnTransition { name: "whip-up", settings: &[("direction", &[0.0, 1.0])], glsl: WHIP },
    OwnTransition { name: "whip-down", settings: &[("direction", &[0.0, -1.0])], glsl: WHIP },
    OwnTransition { name: "zoom", settings: &[("zoom", &[1.5]), ("strength", &[0.3])], glsl: r#"vec4 transition(vec2 p) {
  vec4 a = vec4(0.0), b = vec4(0.0);
  float blur = sin(3.14159 * progress) * strength;
  for (int i = 0; i < 32; i++) {
    float s = 1.0 - blur * (float(i) + speckle()) / 32.0;
    a += getFromColor(0.5 + (p - 0.5) * s / (1.0 + progress * zoom));
    b += getToColor(0.5 + (p - 0.5) * s / (1.0 + (1.0 - progress) * zoom));
  }
  return mix(a, b, smoothstep(0.4, 0.6, progress)) / 32.0;
}"# },
    OwnTransition { name: "flash", settings: &[("color", &[1.0, 1.0, 1.0])], glsl: r#"vec4 transition(vec2 p) {
  vec4 c = progress < 0.5 ? getFromColor(p) : getToColor(p);
  // Too much light, as when a flash goes off: bright parts burn out first, then everything is the color.
  float k = 1.0 - abs(progress - 0.5) * 2.0;
  vec3 burnt = c.rgb * exp2(k * 2.5);
  return vec4(mix(burnt, toLight(color), pow(k, 2.6)), mix(c.a, 1.0, pow(k, 2.6)));
}"# },
    OwnTransition { name: "blur", settings: &[("radius", &[0.03])], glsl: r#"vec4 transition(vec2 p) { return mix(getFromColor(p), getToColor(p), smoothstep(0.3, 0.7, progress)); }"# },
    OwnTransition { name: "spin", settings: &[("turns", &[0.5])], glsl: r#"vec4 transition(vec2 p) {
  vec4 sum = vec4(0.0);
  float swing = sin(3.14159 * progress);
  for (int i = 0; i < 24; i++) {
    // The picture turns on while the shutter is open.
    float at = progress + ((float(i) + speckle()) / 24.0 - 0.5) * 0.06 * swing;
    float angle = (at < 0.5 ? at : at - 1.0) * turns * 6.2831853;
    vec2 q = (p - 0.5) * vec2(ratio, 1.0) * (1.0 + swing * 0.6);
    q = mat2(cos(angle), -sin(angle), sin(angle), cos(angle)) * q;
    vec2 m = 1.0 - abs(1.0 - mod(q / vec2(ratio, 1.0) + 0.5, 2.0));
    sum += at < 0.5 ? getFromColor(m) : getToColor(m);
  }
  return sum / 24.0;
}"# },
    OwnTransition { name: "light-leak", settings: &[], glsl: r#"vec4 transition(vec2 p) {
  vec4 c = mix(getFromColor(p), getToColor(p), smoothstep(0.35, 0.65, progress));
  float glow = sin(3.14159 * progress);
  vec2 d = (p - vec2(progress * 1.5 - 0.25, 0.62)) * vec2(ratio, 1.0);
  float a = dot(d, d);
  vec2 e = mat2(0.86, 0.5, -0.5, 0.86) * (d + vec2(0.35, 0.2)) * vec2(0.6, 1.8);
  vec3 light = vec3(1.0, 0.27, 0.05) * exp(-a * 1.6) * 2.2 + vec3(1.0, 0.62, 0.28) * exp(-a * 7.0) * 2.4 + vec3(1.0, 0.14, 0.10) * exp(-dot(e, e) * 2.2) * 0.9 + vec3(1.0, 0.50, 0.22) * 0.12;
  light *= glow * glow;
  return vec4(c.rgb + light * clamp(1.0 - c.rgb * 0.6, 0.0, 1.0), max(c.a, clamp(light.r, 0.0, 1.0)));
}"# },
    OwnTransition { name: "glitch", settings: &[], glsl: r#"float hash(vec2 p) { return fract(sin(dot(p, vec2(12.9898, 78.233))) * 43758.5453); }
vec4 pick(vec2 q) { return progress > 0.5 ? getToColor(q) : getFromColor(q); }
vec4 transition(vec2 p) {
  float k = sin(3.14159 * progress);
  float t = floor(progress * 30.0);
  float row = floor(p.y * 20.0);
  float hit = step(1.0 - 0.6 * k, hash(vec2(row, t)));
  vec2 q = vec2(p.x + (hash(vec2(t, row)) - 0.5) * 0.3 * hit * k, p.y);
  float split = 0.02 * k;
  vec4 c = pick(q);
  return vec4(pick(q + vec2(split, 0.0)).r, c.g, pick(q - vec2(split, 0.0)).b, c.a);
}"# },
];

/// A transition setting: its GLSL type and default value.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TransitionSetting {
    #[serde(rename = "type")]
    pub kind: String,
    pub value: Value,
}

/// A transition: GLSL defining `vec4 transition(vec2 p)`, and its settings.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Transition {
    pub glsl: String,
    pub settings: IndexMap<String, TransitionSetting>,
}

// "CrossZoom" → "cross-zoom", "wipeLeft" → "wipe-left", "rotate_scale_fade" → "rotate-scale-fade"
fn kebab(name: &str) -> String {
    static WORD: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"([a-z0-9])([A-Z])").expect("word pattern"));
    WORD.replace_all(&name.replace('_', "-"), "$1-$2").to_lowercase()
}

/// Every transition by name (gl-transitions in kebab-case, plus joEdit's own).
pub fn all_transitions() -> &'static IndexMap<String, Transition> {
    static LIST: LazyLock<IndexMap<String, Transition>> = LazyLock::new(|| {
        let mut list = IndexMap::new();
        let skip = ["luma", "displacement", "cannabisleaf"]; // these need extra pictures, or do not suit a studio
        // Built into the program (lib/libs/gl-transitions, MIT).
        let collection: Value = serde_json::from_str(include_str!("../libs/gl-transitions/gl-transitions.json")).expect("joEdit's gl-transitions are broken");
        for t in collection.as_array().into_iter().flatten() {
            let name = t["name"].as_str().unwrap_or_default();
            if skip.contains(&name) {
                continue;
            }
            let mut settings = IndexMap::new();
            for (key, kind) in t["paramsTypes"].as_object().into_iter().flatten() {
                let kind = kind.as_str().unwrap_or("float").to_string();
                settings.insert(key.clone(), TransitionSetting { kind, value: t["defaultParams"][key].clone() });
            }
            list.insert(kebab(name), Transition { glsl: t["glsl"].as_str().unwrap_or_default().to_string(), settings });
        }
        for own in OWN_TRANSITIONS {
            let mut settings = IndexMap::new();
            for (key, value) in own.settings {
                let (kind, value) = if value.len() == 1 { ("float".to_string(), json!(value[0])) } else { (format!("vec{}", value.len()), json!(value)) };
                settings.insert(key.to_string(), TransitionSetting { kind, value });
            }
            list.insert(own.name.to_string(), Transition { glsl: own.glsl.to_string(), settings });
        }
        list
    });
    &LIST
}

// A setting's value as numbers (true = 1, false = 0).
fn value_numbers(value: &Value) -> Numbers {
    let one = |v: &Value| v.as_f64().or_else(|| v.as_bool().map(|b| if b { 1.0 } else { 0.0 })).unwrap_or(f64::NAN);
    match value {
        Value::Array(items) => items.iter().map(one).collect(),
        other => vec![one(other)],
    }
}

/// A transition ready to draw: its shader, and its settings (their keys go by progress: 0 at the start, 1 at the end).
#[non_exhaustive]
pub struct TransitionShader {
    shader: Shader,
    settings: IndexMap<String, Setting>,
    softens: bool, // both pictures go out of focus on the way (the "blur" transition)
}

// An agent's own transition: a .glsl file with `vec4 transition(vec2 p)` and settings like `uniform float soft = 0.1;`.
fn own_transition(file: &str) -> Result<Transition> {
    let (glsl, declared) = own_settings(&std::fs::read_to_string(require_file(file)?)?);
    if !glsl.contains("vec4 transition(") {
        bail!("{file} has no `vec4 transition(vec2 p)`. Example: vec4 transition(vec2 p) {{ return mix(getFromColor(p), getToColor(p), progress); }}");
    }
    let settings = declared.into_iter().map(|(name, (kind, value))| (name, TransitionSetting { kind, value: json!(value) })).collect();
    Ok(Transition { glsl, settings })
}

/// Turn a transition name (or a .glsl file) and --set values into a ready shader.
pub fn prepare_transition(name: &str, set: &IndexMap<String, String>) -> Result<TransitionShader> {
    let own;
    let transition = if name.ends_with(".glsl") {
        own = own_transition(name)?;
        &own
    } else if let Some(known) = all_transitions().get(name) {
        known
    } else {
        bail!("Unknown transition \"{name}\". See them all: {CLI} fx list (or fx gallery t.png --kind transitions), or give your own file.glsl");
    };
    let mut used = HashSet::new();
    let defaults: IndexMap<String, Numbers> = transition.settings.iter().map(|(key, s)| (key.clone(), value_numbers(&s.value))).collect();
    let settings = settings_for(name, &defaults, set, &mut used)?;
    let unused: Vec<&str> = set.keys().filter(|key| !used.contains(*key)).map(String::as_str).collect();
    if !unused.is_empty() {
        let names: Vec<&str> = defaults.keys().map(String::as_str).collect();
        let names = if names.is_empty() { "none".to_string() } else { names.join(", ") };
        bail!("{name} has no setting {}. Its settings: {names}", unused.join(", "));
    }
    // gl-transitions declare their settings and progress themselves; the engine does that here, so those lines go. Some
    // have a note before the semicolon ("uniform vec3 color /* = vec3(0.9, 0.4, 0.2) */;").
    static UNIFORM: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?m)^[ \t]*uniform\s+\w+\s+\w+\s*(?:/\*.*?\*/\s*)?;[^\n]*").expect("uniform pattern"));
    let code = UNIFORM.replace_all(&transition.glsl, "");
    let in_light = IN_LIGHT.contains(&name) || OWN_TRANSITIONS.iter().any(|own| own.name == name && name != "glitch");
    let head = format!("#define SEEN {}{TRANSITION_HEADER}", if in_light { "" } else { "toStraight" });
    let answer = if in_light { "return c;" } else { "c.a = clamp(c.a, 0.0, 1.0); return vec4(toLight(max(c.rgb, 0.0)) * c.a, c.a);" };
    let tail = format!("\nvec4 shade(vec2 uv) {{ vec4 c = transition(vec2(uv.x, 1.0 - uv.y)); {answer} }}");
    let mut numbers = vec![("progress", "float"), ("ratio", "float")];
    numbers.extend(transition.settings.iter().map(|(name, setting)| (name.as_str(), setting.kind.as_str())));
    let shader = Shader::glsl(name, &format!("{head}{code}{tail}"), &["fromTexture", "toTexture"], &numbers, head.matches('\n').count() + 1)?;
    Ok(TransitionShader { shader, settings, softens: name == "blur" })
}

/// One picture of a transition: progress 0 = all `from`, 1 = all `to`. Eased so it starts and ends gently.
pub fn run_transition(shader: &TransitionShader, from: &Picture, to: &Picture, progress: f64) -> Result<Picture> {
    let eased = progress * progress * (3.0 - 2.0 * progress);
    let (width, height) = (from.width, from.height);
    let mut numbers: Vec<(&str, Vec<f32>)> = vec![("progress", vec![eased as f32]), ("ratio", vec![width as f32 / height as f32])];
    numbers.extend(shader.settings.iter().map(|(name, setting)| (name.as_str(), setting.at(progress).iter().map(|n| *n as f32).collect())));
    if shader.softens {
        let sigma = ((std::f64::consts::PI * eased).sin() * shader.settings["radius"].at(progress)[0] * f64::from(height) * 0.577) as f32;
        return shader.shader.draw(width, height, &[&from.blurred(sigma)?, &to.blurred(sigma)?], &borrowed(&numbers));
    }
    shader.shader.draw(width, height, &[from, to], &borrowed(&numbers))
}

/// One frame of a transition, on RGBA pixels (see run_transition).
pub fn transition_frame(shader: &TransitionShader, from: &[u8], to: &[u8], width: u32, height: u32, progress: f64) -> Result<Vec<u8>> {
    let (from, to) = (Picture::from_frame(from, width, height, &Format::RGBA)?, Picture::from_frame(to, width, height, &Format::RGBA)?);
    run_transition(shader, &from, &to, progress)?.to_frame(&Format::RGBA)
}

// ---------- Frames of pictures and videos ----------

/// The size and frame rate clips are read at.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ClipSize {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
}

// A picture as RGBA pixels, at exactly width x height when a size is given (filling, middle kept).
fn picture_frame(input: &str, size: Option<(u32, u32)>) -> Result<Frame> {
    let mut picture = open_picture(input)?;
    if let Some((width, height)) = size {
        picture = image::DynamicImage::ImageRgba8(picture).resize_to_fill(width, height, image::imageops::FilterType::Lanczos3).to_rgba8();
    }
    let (width, height) = picture.dimensions();
    Ok(Frame { time: 0.0, pixels: picture.into_raw(), width, height })
}

type Frames = Box<dyn Iterator<Item = Result<Frame>>>;

// Frames of a picture (repeated for `duration` seconds) or a video, at an exact size and frame rate.
fn clip_frames(input: &str, size: ClipSize, start: Option<f64>, duration: Option<f64>) -> Result<Frames> {
    if is_picture(input) {
        let still = picture_frame(input, Some((size.width, size.height)))?;
        let count = js_round(duration.unwrap_or(1.0) * size.fps).max(0.0) as u64;
        let start = start.unwrap_or(0.0);
        return Ok(Box::new((0..count).map(move |n| Ok(Frame { time: start + n as f64 / size.fps, ..still.clone() }))));
    }
    let options = FrameOptions { width: Some(size.width), height: Some(size.height), fps: Some(size.fps), start, duration, ..Default::default() };
    Ok(Box::new(read_frames(input, &options)?))
}

/// The frames of a transition: the end of `first` (from `head` seconds on) blending into the start of `second`,
/// over `duration` seconds. Both clips are read at exactly the size and frame rate. Pictures count as stills.
pub fn transition_frames<'a>(
    shader: &'a TransitionShader,
    first: &str,
    second: &str,
    size: ClipSize,
    head: f64,
    duration: f64,
) -> Result<Box<dyn Iterator<Item = Result<Vec<u8>>> + 'a>> {
    let mut tail = clip_frames(first, size, Some(head), Some(duration))?;
    let mut start = clip_frames(second, size, None, Some(duration))?;
    let count = js_round(duration * size.fps).max(1.0) as u64;
    let (mut from, mut to): (Option<Vec<u8>>, Option<Vec<u8>>) = (None, None);
    let mut n = 0;
    Ok(Box::new(std::iter::from_fn(move || {
        if n >= count {
            return None;
        }
        // A clip that ends early holds its last frame.
        for (reader, held) in [(&mut tail, &mut from), (&mut start, &mut to)] {
            match reader.next() {
                Some(Ok(frame)) => *held = Some(frame.pixels),
                Some(Err(error)) => {
                    n = count;
                    return Some(Err(error));
                }
                None => {}
            }
        }
        let (Some(a), Some(b)) = (&from, &to) else {
            n = count;
            return None;
        };
        let progress = (n as f64 + 0.5) / count as f64;
        n += 1;
        Some(transition_frame(shader, a, b, size.width, size.height, progress))
    })))
}

// ---------- Frames in and out on their own threads ----------
// Decoding, the GPU and encoding each take time. Run one after the other for every frame, each waits on the
// others; with the decoder and the encoder on their own threads (a few frames queued in between) all three
// work at once. Encoding uses shared's `VideoWriter::behind`; reading uses read_ahead below (pictures count as
// stills, so not only FrameReader::ahead).

// The frames of a clip (see clip_frames), read on their own thread a few frames ahead.
fn read_ahead(input: &str, size: ClipSize, start: Option<f64>, duration: Option<f64>) -> std::sync::mpsc::Receiver<Result<Frame>> {
    let (sender, frames) = std::sync::mpsc::sync_channel(3);
    let input = input.to_string();
    std::thread::spawn(move || match clip_frames(&input, size, start, duration) {
        Ok(reader) => {
            for frame in reader {
                if sender.send(frame).is_err() {
                    break; // nobody wants more frames (an error, or the end): stop reading
                }
            }
        }
        Err(error) => {
            let _ = sender.send(Err(error));
        }
    });
    frames
}

// ---------- Commands ----------

/// Options for `apply`. Defaults: amount 1, duration 5 (a picture in + a video out makes a clip that long).
#[derive(Debug, Clone, Default)]
pub struct ApplyOptions {
    pub effects: Vec<String>,
    pub set: Option<String>,
    pub amount: Option<f64>,
    pub lut: Option<String>,
    pub duration: Option<f64>,
}

/// Apply effects to a picture or video. A picture with a video output becomes a clip of `duration` seconds
/// (particles over a photo). The sound of a video is kept. Answers { effects, frames? }.
pub fn apply(input: &str, output: &str, options: &ApplyOptions) -> Result<Answer> {
    require_file(input)?;
    let steps = prepare_effects(&options.effects, &parse_set(options.set.as_deref().unwrap_or(""))?, options.lut.as_deref())?;
    let frames = on_every_frame(input, output, options.duration, |picture, _, moment| run_effects(&picture, &steps, Moment { amount: options.amount, ..moment }))?;
    match frames {
        None => answer(json!({ "effects": options.effects })),
        Some(frames) => answer(json!({ "effects": options.effects, "frames": frames })),
    }
}

/// Draw on every frame of a video (or on a picture) on the graphics chip: draw(picture, frame number, moment). A picture
/// with a video output becomes a clip of `duration` seconds (default 5). The sound is kept. Answers how many frames a
/// video got.
pub fn on_every_frame(input: &str, output: &str, duration: Option<f64>, draw: impl Fn(Picture, u64, Moment) -> Result<Picture>) -> Result<Option<u64>> {
    if is_picture(input) && is_picture(output) {
        let Frame { pixels, width, height, .. } = picture_frame(input, None)?;
        let result = draw(Picture::from_frame(&pixels, width, height, &Format::RGBA)?, 0, Moment::default())?.to_frame(&Format::RGBA)?;
        let picture = image::RgbaImage::from_raw(width, height, result).context("The GPU gave a picture of the wrong size.")?;
        save_picture(&picture, output, 0)?;
        return Ok(None);
    }
    let length = duration;
    let (width, height, fps, duration, audio, see_through);
    if is_picture(input) {
        let still = picture_frame(input, None)?;
        see_through = still.pixels.chunks_exact(4).any(|p| p[3] < 255);
        (width, height, fps, duration, audio) = (even(f64::from(still.width)), even(f64::from(still.height)), 30.0, length.unwrap_or(5.0), None);
    } else {
        let details = video::info(input)?;
        let rate = if details.fps > 0.0 { details.fps } else { 30.0 };
        // An odd size loses a row or column, as in every other video edit.
        (width, height, fps, duration) = ((details.width & !1).max(2), (details.height & !1).max(2), rate, details.duration);
        audio = details.has_audio.then(|| input.to_string());
        see_through = probe(input)?.video().is_some_and(Stream::has_alpha);
    }
    // A see-through picture or video stays see-through in a .mov (ProRes 4444) or .webm (VP9 with alpha).
    let transparent = see_through && has_extension(output, &["mov", "webm"]);
    let mut writer = write_video(output, &VideoOptions { width, height, fps, audio, transparent, ..Default::default() })?.behind(3);
    let moment = |time: f64| Moment { time, progress: (time / duration).min(1.0), amount: None };
    let mut readback = Reader::new(width, height, &Format::RGBA, 3)?;
    let mut frames = 0;
    let mut show = |done: Picture| -> Result<()> {
        if let Some(pixels) = readback.read(&done)? {
            writer.write(pixels)?;
            readback.recycle(writer.spare(0));
        }
        frames += 1;
        Ok(())
    };
    if is_picture(input) {
        // A still: on the GPU once, then only the effects run for each frame.
        let still = picture_frame(input, Some((width, height)))?;
        let source = Picture::from_frame(&still.pixels, width, height, &Format::RGBA)?;
        for n in 0..js_round(duration * fps).max(1.0) as u64 {
            show(draw(source.clone(), n, moment(n as f64 / fps))?)?;
        }
    } else {
        // A video: decoded ahead on one thread and encoded on another, while the GPU does the effects.
        for (n, frame) in (0..).zip(read_ahead(input, ClipSize { width, height, fps }, None, None)) {
            let frame = frame?;
            show(draw(Picture::from_frame(&frame.pixels, width, height, &Format::RGBA)?, n, moment(frame.time))?)?;
        }
    }
    while let Some(pixels) = readback.last()? {
        writer.write(pixels)?;
    }
    writer.finish()?;
    Ok(Some(frames))
}

// A clip's size, frame rate, length and sound, for joining. Pictures count as stills of `still_length` seconds.
struct Clip {
    width: u32,
    height: u32,
    fps: f64,
    length: f64,
    has_audio: bool,
}

fn describe_clip(file: &str, still_length: f64) -> Result<Clip> {
    if is_picture(file) {
        let still = picture_frame(file, None)?;
        return Ok(Clip { width: still.width, height: still.height, fps: 0.0, length: still_length, has_audio: false });
    }
    let d = video::info(file)?;
    Ok(Clip { width: d.width, height: d.height, fps: d.fps, length: d.duration, has_audio: d.has_audio })
}

/// Join two clips with a transition: the end of the first blends into the start of the second over `duration`
/// seconds. Pictures count as stills of duration + 1 seconds. The sound crossfades too.
/// Answers { transition, duration, length }.
pub fn transition(first: &str, second: &str, output: &str, name: &str, duration: f64, set: Option<&str>) -> Result<Answer> {
    require_file(first)?;
    require_file(second)?;
    if !(duration > 0.0 && duration.is_finite()) {
        bail!("--duration is the transition's length in seconds, more than 0 (for a straight cut use: {CLI} video concat).");
    }
    let shader = prepare_transition(name, &parse_set(set.unwrap_or(""))?)?;
    let wanted = duration;
    let a = describe_clip(first, wanted + 1.0)?;
    let b = describe_clip(second, wanted + 1.0)?;
    let (width, height) = (even(f64::from(a.width)), even(f64::from(a.height)));
    let fps = [a.fps, b.fps].into_iter().find(|f| *f > 0.0).unwrap_or(30.0);
    let duration = wanted.min(a.length).min(b.length);
    let head = a.length - duration;

    with_temp_dir(|folder| {
        // The sound: a crossfade (silence stands in for a clip without sound).
        let mut audio = None;
        if a.has_audio || b.has_audio {
            let sound = file_in(folder, "sound.wav");
            let source = |file: &str, has: bool, length: f64| if has { strings!["-i", file] } else { strings!["-f", "lavfi", "-t", length, "-i", "anullsrc=r=48000:cl=stereo"] };
            let mut args = source(first, a.has_audio, a.length);
            args.extend(source(second, b.has_audio, b.length));
            args.extend(strings!["-filter_complex", format!("[0:a]aresample=48000[a];[1:a]aresample=48000[b];[a][b]acrossfade=d={duration}"), sound]);
            ffmpeg(&args)?;
            audio = Some(sound);
        }
        let mut writer = write_video(output, &VideoOptions { width, height, fps, audio, ..Default::default() })?.behind(3);
        let size = ClipSize { width, height, fps };
        let mut frames = 0u64;
        // 1. The first clip until the transition starts.
        if head > 0.0 {
            for frame in read_ahead(first, size, None, Some(head)) {
                writer.write(frame?.pixels)?;
                frames += 1;
            }
        }
        // 2. The overlap: both clips at once.
        for pixels in transition_frames(&shader, first, second, size, head, duration)? {
            writer.write(pixels?)?;
            frames += 1;
        }
        // 3. The rest of the second clip.
        for frame in read_ahead(second, size, Some(duration), Some(b.length - duration)) {
            writer.write(frame?.pixels)?;
            frames += 1;
        }
        writer.finish()?;
        // The length of what was written (frames), not what was hoped for.
        answer(json!({ "transition": name, "duration": duration, "length": round(frames as f64 / fps) }))
    })
}

/// One picture showing every effect (or every transition halfway) on a test card or your own picture.
/// kind: "effects" | "transitions". Answers { kind, count }.
pub fn gallery(output: &str, kind: Option<&str>, input: Option<&str>) -> Result<Answer> {
    let kind = kind.unwrap_or("effects");
    if kind != "effects" && kind != "transitions" {
        bail!("--kind is \"effects\" or \"transitions\".");
    }
    let (width, height) = (320u32, 180u32);
    let card = |variant: f32| -> Result<Vec<u8>> {
        let shader = effect_shader("card", TEST_CARD, &[("variant", "float")], false, &["source"], false)?;
        let numbers: [(&str, &[f32]); 5] = [("time", &[0.0]), ("progress", &[0.0]), ("amount", &[1.0]), ("clock", &[0.0]), ("variant", &[variant])];
        shader.draw(width, height, &[&Picture::filled(width, height, [0.0; 4])?], &numbers)?.to_frame(&Format::RGBA)
    };
    let first = match input {
        None => card(0.0)?,
        Some(input) if is_picture(&require_file(input)?) => picture_frame(input, Some((width, height)))?.pixels,
        Some(input) => {
            let middle = video::info(input)?.duration / 2.0;
            let mut frames = clip_frames(input, ClipSize { width, height, fps: 1.0 }, Some(middle), Some(1.0))?;
            frames.next().context(format!("\"{input}\" has no frame to show."))??.pixels
        }
    };
    let mut tiles = Vec::new();
    if kind == "effects" {
        for effect in EFFECTS {
            let steps = prepare_effects(&[effect.name.to_string()], &IndexMap::new(), None)?;
            let pixels = effect_frame(first.clone(), width, height, &steps, Moment { time: 1.5, progress: 0.5, amount: None })?;
            tiles.push(Tile { pixels, width, height, label: effect.name.to_string() });
        }
    } else {
        // Each transition at a quarter, half and three quarters of the way, side by side: many look like a plain
        // color or one of the two pictures at any single moment.
        let second = card(1.0)?;
        // The three moments of one transition sit in a light frame, so each group (and its name) stands apart.
        let (gap, frame) = (3u32, 4u32);
        let (tile_width, tile_height) = (width * 3 + gap * 2 + frame * 2, height + frame * 2);
        for name in all_transitions().keys() {
            let shader = prepare_transition(name, &IndexMap::new())?;
            let moments: Vec<Vec<u8>> = [0.25, 0.5, 0.75].iter().map(|p| transition_frame(&shader, &first, &second, width, height, *p)).collect::<Result<_>>()?;
            let mut pixels = [0x70u8, 0x70, 0x78, 255].repeat(tile_width as usize * tile_height as usize);
            for (n, moment) in moments.iter().enumerate() {
                let left = frame as usize + n * (width + gap) as usize;
                for (row, line) in moment.chunks_exact(width as usize * 4).enumerate() {
                    let at = ((row + frame as usize) * tile_width as usize + left) * 4;
                    pixels[at..at + line.len()].copy_from_slice(line);
                }
            }
            tiles.push(Tile { pixels, width: tile_width, height: tile_height, label: name.clone() });
        }
    }
    let (columns, title) = if kind == "effects" { (6, "fx effects (at 1.5 s)") } else { (4, "fx transitions (at 1/4, 1/2 and 3/4 of the way)") };
    look::board(&tiles, columns, output, Some(title))?;
    answer(json!({ "kind": kind, "count": tiles.len() }))
}

/// Options for `preview`.
#[derive(Debug, Clone, Default)]
pub struct PreviewOptions {
    pub effects: Vec<String>,
    pub set: Option<String>,
    pub amount: Option<f64>,
    pub lut: Option<String>,
    pub seconds: Option<f64>,
}

// The live window is the one thing raylib does (the raylib add-on in libs/raylib): the engine draws, raylib shows.

/// The raylib 6.2 library file for a system (Node-style names: platform darwin | win32 | linux, arch arm64 | x64),
/// in the raylib add-on (libs/raylib: `joedit install raylib`). This system: raylib_file(platform(), arch()).
pub fn raylib_file(platform: &str, arch: &str) -> PathBuf {
    LIBS.join("raylib").join(raylib_library(platform, arch))
}

// raylib's structs, exactly as its C header lays them out.
#[repr(C)]
#[derive(Clone, Copy)]
struct Texture {
    id: u32,
    width: i32,
    height: i32,
    mipmaps: i32,
    format: i32,
}

#[repr(C)]
struct Image {
    data: *const c_void,
    width: i32,
    height: i32,
    mipmaps: i32,
    format: i32,
}

#[repr(C)]
struct Vector2 {
    x: f32,
    y: f32,
}

#[repr(C)]
struct Rectangle {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

#[repr(C)]
struct Color {
    r: u8,
    g: u8,
    b: u8,
    a: u8,
}

// The raylib functions the preview uses.
struct Raylib {
    set_trace_log_level: unsafe extern "C" fn(i32),
    init_window: unsafe extern "C" fn(i32, i32, *const c_char),
    is_window_ready: unsafe extern "C" fn() -> bool,
    close_window: unsafe extern "C" fn(),
    window_should_close: unsafe extern "C" fn() -> bool,
    set_target_fps: unsafe extern "C" fn(i32),
    load_texture_from_image: unsafe extern "C" fn(Image) -> Texture,
    update_texture: unsafe extern "C" fn(Texture, *const c_void),
    begin_drawing: unsafe extern "C" fn(),
    clear_background: unsafe extern "C" fn(Color),
    draw_texture_pro: unsafe extern "C" fn(Texture, Rectangle, Rectangle, Vector2, f32, Color),
    end_drawing: unsafe extern "C" fn(),
    get_screen_width: unsafe extern "C" fn() -> i32,
    get_screen_height: unsafe extern "C" fn() -> i32,
    _library: Library,
}

fn load_raylib() -> Result<Raylib> {
    require_add_on("raylib")?;
    let file = raylib_file(platform(), arch());
    // SAFETY: loading raylib runs its start-up code, which is ordinary C; every type above is the signature in raylib.h.
    unsafe {
        let library = Library::new(path_string(&file)).map_err(|error| anyhow!("Could not load {}: {error}", file.display()))?;
        unsafe fn symbol<T: Copy>(library: &Library, name: &str) -> Result<T> {
            Ok(*unsafe { library.get::<T>(name) }.map_err(|error| anyhow!("The raylib library has no {name} ({error})."))?)
        }
        Ok(Raylib {
            set_trace_log_level: symbol(&library, "SetTraceLogLevel")?,
            init_window: symbol(&library, "InitWindow")?,
            is_window_ready: symbol(&library, "IsWindowReady")?,
            close_window: symbol(&library, "CloseWindow")?,
            window_should_close: symbol(&library, "WindowShouldClose")?,
            set_target_fps: symbol(&library, "SetTargetFPS")?,
            load_texture_from_image: symbol(&library, "LoadTextureFromImage")?,
            update_texture: symbol(&library, "UpdateTexture")?,
            begin_drawing: symbol(&library, "BeginDrawing")?,
            clear_background: symbol(&library, "ClearBackground")?,
            draw_texture_pro: symbol(&library, "DrawTexturePro")?,
            end_drawing: symbol(&library, "EndDrawing")?,
            get_screen_width: symbol(&library, "GetScreenWidth")?,
            get_screen_height: symbol(&library, "GetScreenHeight")?,
            _library: library,
        })
    }
}

/// Show effects live in a window for a person to watch (Esc or closing the window stops). Videos loop.
/// seconds: close after this long. Answers { shown, seconds }. On macOS only the program's main thread can open it.
pub fn preview(input: &str, options: &PreviewOptions) -> Result<Answer> {
    require_file(input)?;
    let ray = load_raylib()?;
    let picture = is_picture(input);
    let (full_width, full_height, rate, length) = if picture {
        let still = picture_frame(input, None)?;
        (still.width, still.height, 30.0, 3600.0)
    } else {
        let d = video::info(input)?;
        (d.width, d.height, d.fps, d.duration)
    };
    let scale = 1f64.min(1280.0 / f64::from(full_width)).min(720.0 / f64::from(full_height));
    let (width, height) = (even(f64::from(full_width) * scale), even(f64::from(full_height) * scale));
    // The window is smaller than the film, so what is measured in pixels shrinks along.
    let set = scaled_settings(&options.effects, &parse_set(options.set.as_deref().unwrap_or(""))?, scale)?;
    let steps = if options.effects.is_empty() { Vec::new() } else { prepare_effects(&options.effects, &set, options.lut.as_deref())? };
    let fps = if rate > 0.0 { rate } else { 30.0 };
    let name = Path::new(input).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let chain = if steps.is_empty() { String::new() } else { format!("  [{}]", options.effects.join(", ")) };
    let title = CString::new(format!("joEdit fx: {name}{chain}  (Esc closes)"))?;
    let blank = vec![0u8; width as usize * height as usize * 4];
    let texture = unsafe {
        (ray.set_trace_log_level)(5); // only errors
        (ray.init_window)(width as i32, height as i32, title.as_ptr());
        if !(ray.is_window_ready)() {
            bail!("Could not open a window for the preview: it needs a display and OpenGL 3.3. Everything else in fx works without.");
        }
        (ray.set_target_fps)(js_round(fps) as i32);
        (ray.load_texture_from_image)(Image { data: blank.as_ptr().cast(), width: width as i32, height: height as i32, mipmaps: 1, format: 7 }) // 7 = RGBA, 8 bits each
    };
    let started = Instant::now();
    let over = || unsafe { (ray.window_should_close)() } || options.seconds.is_some_and(|s| started.elapsed().as_secs_f64() >= s);
    let show = |frame: Frame| -> Result<()> {
        let time = if picture { started.elapsed().as_secs_f64() } else { frame.time };
        let pixels = effect_frame(frame.pixels, width, height, &steps, Moment { time, progress: time / length, amount: options.amount })?;
        unsafe {
            (ray.update_texture)(texture, pixels.as_ptr().cast());
            (ray.begin_drawing)();
            (ray.clear_background)(Color { r: 0, g: 0, b: 0, a: 255 });
            let from = Rectangle { x: 0.0, y: 0.0, width: width as f32, height: height as f32 };
            let into = Rectangle { x: 0.0, y: 0.0, width: (ray.get_screen_width)() as f32, height: (ray.get_screen_height)() as f32 };
            (ray.draw_texture_pro)(texture, from, into, Vector2 { x: 0.0, y: 0.0 }, 0.0, Color { r: 255, g: 255, b: 255, a: 255 });
            (ray.end_drawing)();
        }
        Ok(())
    };
    let mut shown = 0u64;
    let mut play = || -> Result<()> {
        while !over() {
            let before = shown;
            for frame in clip_frames(input, ClipSize { width, height, fps }, None, if picture { Some(options.seconds.unwrap_or(3600.0)) } else { None })? {
                if over() {
                    break;
                }
                show(frame?)?;
                shown += 1;
            }
            if shown == before {
                break; // nothing to show (an empty clip): stop instead of trying forever
            }
        }
        Ok(())
    };
    let result = play();
    unsafe { (ray.close_window)() };
    result?;
    answer(json!({ "shown": shown, "seconds": round_to(started.elapsed().as_secs_f64(), 1) }))
}

// A setting's value the way JavaScript writes it in text: 16, 0.7, "0 0 0 0.6" for lists, true/false.
fn setting_text(value: &Value) -> String {
    let one = |v: &Value| match v {
        Value::Number(n) => n.as_f64().map(|f| format!("{f}")).unwrap_or_else(|| n.to_string()),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    match value {
        Value::Array(items) => items.iter().map(one).collect::<Vec<_>>().join(" "),
        other => one(other),
    }
}

/// Every effect, particle and transition, with its settings (for agents to choose from).
pub fn list() -> Result<Answer> {
    let describe = |e: &Effect| {
        let settings: Vec<String> = e.settings.iter().map(|(k, v)| format!("{k}={}", v.iter().map(|n| format!("{n}")).collect::<Vec<_>>().join(" "))).collect();
        if settings.is_empty() { e.does.to_string() } else { format!("{} ({})", e.does, settings.join(", ")) }
    };
    let group = |kind: &str| -> Map<String, Value> { EFFECTS.iter().filter(|e| e.kind == kind).map(|e| (e.name.to_string(), json!(describe(e)))).collect() };
    let mut transitions = Map::new();
    for (name, t) in all_transitions() {
        let settings: Vec<String> = t.settings.iter().map(|(k, s)| format!("{k}={}", setting_text(&s.value))).collect();
        transitions.insert(name.clone(), json!(settings.join(", ")));
    }
    answer(json!({
        "looks": group("look"),
        "color": group("color"),
        "distort": group("distort"),
        "particles": group("particles"),
        "lut": "lut: a .cube color look, --effect lut --lut look.cube",
        "yourOwn": "a .glsl file defining vec4 effect(vec2 uv) (uv 0..1, top-left 0,0). Use pixel(uv), time, progress, amount, resolution, ratio, random, noise, luma, mirrored, blurred(uv, px), edges(uv), lit(color, light), covered(color, rgb, k). Your own settings: uniform float strength = 0.5; then --set \"strength=0.8\" (or file.strength). For glows and lenses write vec4 effectInLight(vec2 uv) instead: linear light, read with lightAt(uv); toLight and toDisplay convert. Example: vec4 effect(vec2 uv) { vec4 c = pixel(uv); return vec4(c.rgb * (0.8 + 0.2 * sin(time * 6.0)), c.a); }",
        "overTime": "every setting (and amount) can move: --set \"blur.radius=0@0>24@1.5\" is value@second; add :linear, :hold, :in or :out to a key (default smooth). In a transition the time is its progress, 0 to 1.",
        "transitions": transitions,
        "count": { "effects": EFFECTS.len() + 1, "transitions": all_transitions().len() },
    }))
}

// ---------- Commands ----------

// "bloom, grain" → ["bloom", "grain"].
fn effect_list(text: Option<&str>) -> Vec<String> {
    text.map(|t| t.split(',').map(str::trim).filter(|e| !e.is_empty()).map(str::to_string).collect()).unwrap_or_default()
}

pub fn commands() -> Commands {
    Commands::from([
        ("list", Command::new("list  (every effect, particle and transition, with its settings)", |_| list())),
        (
            "apply",
            Command::new(
                r#"apply <picture|video> <output> --effect bloom,grain|my.glsl [--set "bloom.strength=1.5,blur.radius=0@0>24@1.5"] [--amount 1] [--lut look.cube] [--duration 5]  (picture in + video out: a clip of --duration s)"#,
                |a| {
                    let options = ApplyOptions {
                        effects: effect_list(Some(&string_flag(a, "effect")?)),
                        set: a.flag_string("set"),
                        amount: Some(optional_number_flag(a, "amount", 1.0)?),
                        lut: a.flag_string("lut"),
                        duration: Some(optional_number_flag(a, "duration", 5.0)?),
                    };
                    apply(&require_file(a.arg(0))?, a.arg(1), &options)
                },
            ),
        ),
        (
            "transition",
            Command::new(r#"transition <first> <second> <output> --name fade|cross-zoom|whip-left|...|my.glsl [--duration 1] [--set "k=v"]  (pictures count as stills)"#, |a| {
                if a.arg(2).is_empty() {
                    bail!("Give two clips and an output: transition a.mp4 b.mp4 out.mp4 --name fade");
                }
                transition(a.arg(0), a.arg(1), a.arg(2), &string_flag(a, "name")?, optional_number_flag(a, "duration", 1.0)?, a.flag("set"))
            }),
        ),
        (
            "gallery",
            Command::new("gallery <output.png> [--kind effects|transitions] [--input picture|video]  (every effect or transition in one picture)", |a| {
                gallery(a.arg(0), a.flag("kind"), a.flag("input"))
            }),
        ),
        (
            "preview",
            Command::new(r#"preview <picture|video> [--effect crt] [--set "k=v"] [--amount 1] [--lut look.cube] [--seconds N]  (live window for a person to watch; Esc closes; needs the raylib add-on)"#, |a| {
                let options = PreviewOptions {
                    effects: effect_list(a.flag("effect")),
                    set: a.flag_string("set"),
                    amount: Some(optional_number_flag(a, "amount", 1.0)?),
                    lut: a.flag_string("lut"),
                    seconds: a.number("seconds")?,
                };
                preview(&require_file(a.arg(0))?, &options)
            }),
        ),
    ])
}
