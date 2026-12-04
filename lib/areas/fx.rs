//! fx: GPU effects for AI agents: looks, particles, transitions and LUTs, drawn by the graphics chip.
//! raylib (kept in libs/raylib, loaded with libloading) runs GLSL shaders off-screen in a hidden window;
//! frames go in and out as RGBA pixels. 41 effects, particles, the agent's own .glsl, .cube LUTs,
//! gl-transitions (libs/gl-transitions) plus joEdit's own transitions, a gallery and a live preview.
//! The agent can also write its own effect: a .glsl file with `vec4 effect(vec2 uv)`.
//! CLI:     joedit fx <command> ...
//! Library: fx::effect_frame, fx::transition_frame, fx::shader_frame
//!
//! OpenGL is used from one thread (the GPU context lives there): the first thread that draws owns the GPU.

use crate::areas::look::{self, Tile};
use crate::areas::video;
use crate::core::shared::*;
use libloading::Library;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, CString, c_char, c_void};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::thread::ThreadId;
use std::time::Instant;

const PICTURE_FILES: &[&str] = &["png", "jpg", "jpeg", "webp", "bmp", "tif", "tiff", "heic", "avif", "svg"];

fn is_picture(path: &str) -> bool {
    has_extension(path, PICTURE_FILES)
}

// Does an ffmpeg pixel format carry transparency (yuva420p, rgba, gbrap, ya8 ...)?
fn has_alpha(format: &str) -> bool {
    ["yuva", "gbrap", "ya", "rgba", "bgra", "argb", "abgr"].iter().any(|start| format.starts_with(start))
}

// ---------- The GPU engine (raylib) ----------
// One hidden window gives an OpenGL context. Each effect is a shader drawn over a full-size rectangle
// into an off-screen picture (a render texture), which is then read back as RGBA pixels.
// Texture coordinates: uv (0, 0) is the top-left corner, (1, 1) the bottom-right.

/// The raylib 6.2 library file for a system (Node-style names: platform darwin | win32 | linux, arch arm64 | x64).
/// libs/raylib has macOS (Intel and Apple), Windows x64 and Linux x64/arm64. This system: raylib_file(platform(), arch()).
pub fn raylib_file(platform: &str, arch: &str) -> PathBuf {
    let name = match (platform, arch) {
        ("darwin", _) => "libraylib.dylib",
        ("win32", _) => "raylib.dll",
        (_, "arm64") => "libraylib-arm64.so",
        _ => "libraylib.so",
    };
    LIBS.join("raylib").join(name)
}

// raylib's structs, exactly as its C header lays them out.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
struct Texture {
    id: u32,
    width: i32,
    height: i32,
    mipmaps: i32,
    format: i32,
}

// raylib's RenderTexture: an off-screen picture to draw into.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct Target {
    id: u32,
    texture: Texture,
    depth: Texture,
}

// raylib's Shader. `locs` is an int* in C; it is kept as an address (same size and passing) so prepared
// effects can be moved between threads like any other value.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct Shader {
    id: u32,
    locs: usize,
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
#[derive(Clone, Copy)]
struct Color {
    r: u8,
    g: u8,
    b: u8,
    a: u8,
}

const OPAQUE_WHITE: Color = Color { r: 255, g: 255, b: 255, a: 255 };
const HIDDEN_WINDOW: u32 = 0x80; // FLAG_WINDOW_HIDDEN

// The raylib functions fx uses.
struct Raylib {
    set_trace_log_level: unsafe extern "C" fn(i32),
    set_config_flags: unsafe extern "C" fn(u32),
    init_window: unsafe extern "C" fn(i32, i32, *const c_char),
    is_window_ready: unsafe extern "C" fn() -> bool,
    load_render_texture: unsafe extern "C" fn(i32, i32) -> Target,
    load_shader_from_memory: unsafe extern "C" fn(*const c_char, *const c_char) -> Shader,
    get_shader_location: unsafe extern "C" fn(Shader, *const c_char) -> i32,
    set_shader_value: unsafe extern "C" fn(Shader, i32, *const c_void, i32),
    set_shader_value_texture: unsafe extern "C" fn(Shader, i32, Texture),
    load_texture_from_image: unsafe extern "C" fn(Image) -> Texture,
    update_texture: unsafe extern "C" fn(Texture, *const c_void),
    set_texture_filter: unsafe extern "C" fn(Texture, i32),
    set_texture_wrap: unsafe extern "C" fn(Texture, i32),
    begin_texture_mode: unsafe extern "C" fn(Target),
    end_texture_mode: unsafe extern "C" fn(),
    begin_shader_mode: unsafe extern "C" fn(Shader),
    end_shader_mode: unsafe extern "C" fn(),
    draw_rectangle: unsafe extern "C" fn(i32, i32, i32, i32, Color),
    rl_disable_color_blend: unsafe extern "C" fn(),
    rl_enable_framebuffer: unsafe extern "C" fn(u32),
    rl_disable_framebuffer: unsafe extern "C" fn(),
    // the live preview window
    window_should_close: unsafe extern "C" fn() -> bool,
    begin_drawing: unsafe extern "C" fn(),
    end_drawing: unsafe extern "C" fn(),
    set_target_fps: unsafe extern "C" fn(i32),
    set_window_size: unsafe extern "C" fn(i32, i32),
    set_window_state: unsafe extern "C" fn(u32),
    clear_window_state: unsafe extern "C" fn(u32),
    set_window_title: unsafe extern "C" fn(*const c_char),
    get_screen_width: unsafe extern "C" fn() -> i32,
    get_screen_height: unsafe extern "C" fn() -> i32,
    get_render_width: unsafe extern "C" fn() -> i32,
    get_render_height: unsafe extern "C" fn() -> i32,
}

// OpenGL: read pixels back, and compile shaders to get readable error messages.
struct Gl {
    read_pixels: unsafe extern "system" fn(i32, i32, i32, i32, u32, u32, *mut c_void),
    create_shader: unsafe extern "system" fn(u32) -> u32,
    shader_source: unsafe extern "system" fn(u32, i32, *const *const c_char, *const i32),
    compile_shader: unsafe extern "system" fn(u32),
    get_shader_iv: unsafe extern "system" fn(u32, u32, *mut i32),
    get_shader_info_log: unsafe extern "system" fn(u32, i32, *mut i32, *mut c_char),
    delete_shader: unsafe extern "system" fn(u32),
    // Pixel buffers, to read frames back without waiting (see Readback). None when the driver lacks them.
    buffers: Option<GlBuffers>,
}

// The OpenGL functions for pixel buffers.
struct GlBuffers {
    gen_buffers: unsafe extern "system" fn(i32, *mut u32),
    delete_buffers: unsafe extern "system" fn(i32, *const u32),
    bind_buffer: unsafe extern "system" fn(u32, u32),
    buffer_data: unsafe extern "system" fn(u32, isize, *const c_void, u32),
    map_buffer_range: unsafe extern "system" fn(u32, isize, isize, u32) -> *mut c_void,
    unmap_buffer: unsafe extern "system" fn(u32) -> u8,
}

// raylib and OpenGL, loaded on first use. The libraries stay loaded while the program runs.
struct Gpu {
    ray: Raylib,
    gl: Gl,
    _libraries: (Library, Library),
}

// A function from a loaded library. The caller's type must match the function's C signature.
unsafe fn symbol<T: Copy>(library: &Library, name: &str) -> Result<T> {
    let found = unsafe { library.get::<T>(name) }.map_err(|error| anyhow!("The GPU library has no {name} ({error})."))?;
    Ok(*found)
}

/// A function the graphics driver gives as an address (Windows OpenGL: wglGetProcAddress, once the window exists).
/// `lookup(name)` answers the address. Drivers answer 0, 1, 2, 3 or -1 for "not found", which is explained.
pub fn driver_function(name: &str, lookup: impl Fn(&CStr) -> *const c_void) -> Result<*const c_void> {
    let wanted = CString::new(name)?;
    let address = lookup(&wanted) as isize;
    if (-1..=3).contains(&address) {
        bail!("The graphics driver has no {name}. Update the graphics driver (OpenGL 3.3 is needed).");
    }
    Ok(address as *const c_void)
}

// An OpenGL function. On Windows opengl32.dll only has OpenGL 1.1 (glReadPixels); the newer functions
// come from the graphics driver by name. Elsewhere the system's OpenGL library has them all.
unsafe fn gl_function<T: Copy>(library: &Library, name: &str) -> Result<T> {
    if cfg!(windows) && name != "glReadPixels" {
        let lookup: unsafe extern "system" fn(*const c_char) -> *const c_void = unsafe { symbol(library, "wglGetProcAddress")? };
        let address = driver_function(name, |wanted| unsafe { lookup(wanted.as_ptr()) })?;
        assert_eq!(size_of::<T>(), size_of::<*const c_void>(), "{name} is not a function type");
        return Ok(unsafe { std::mem::transmute_copy::<*const c_void, T>(&address) });
    }
    unsafe { symbol(library, name) }
}

fn start_gpu() -> Result<Gpu> {
    let file = raylib_file(platform(), arch());
    if !file.exists() {
        let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        bail!("GPU effects need raylib 6.2 at {}. joEdit includes macOS, Windows x64 and Linux builds; for this system place {name} there.", file.display());
    }
    let gl_file = match platform() {
        "darwin" => "/System/Library/Frameworks/OpenGL.framework/OpenGL",
        "win32" => "opengl32.dll",
        _ => "libGL.so.1",
    };
    // SAFETY: loading raylib and the system's OpenGL runs their start-up code, which is ordinary C.
    let raylib = unsafe { Library::new(path_string(&file)) }.map_err(|error| anyhow!("Could not load {}: {error}", file.display()))?;
    let gl_library = unsafe { Library::new(gl_file) }.map_err(|error| anyhow!("Could not load OpenGL ({gl_file}): {error}"))?;
    // SAFETY: every type below is the C signature from raylib.h / gl.h.
    let ray = unsafe {
        Raylib {
            set_trace_log_level: symbol(&raylib, "SetTraceLogLevel")?,
            set_config_flags: symbol(&raylib, "SetConfigFlags")?,
            init_window: symbol(&raylib, "InitWindow")?,
            is_window_ready: symbol(&raylib, "IsWindowReady")?,
            load_render_texture: symbol(&raylib, "LoadRenderTexture")?,
            load_shader_from_memory: symbol(&raylib, "LoadShaderFromMemory")?,
            get_shader_location: symbol(&raylib, "GetShaderLocation")?,
            set_shader_value: symbol(&raylib, "SetShaderValue")?,
            set_shader_value_texture: symbol(&raylib, "SetShaderValueTexture")?,
            load_texture_from_image: symbol(&raylib, "LoadTextureFromImage")?,
            update_texture: symbol(&raylib, "UpdateTexture")?,
            set_texture_filter: symbol(&raylib, "SetTextureFilter")?,
            set_texture_wrap: symbol(&raylib, "SetTextureWrap")?,
            begin_texture_mode: symbol(&raylib, "BeginTextureMode")?,
            end_texture_mode: symbol(&raylib, "EndTextureMode")?,
            begin_shader_mode: symbol(&raylib, "BeginShaderMode")?,
            end_shader_mode: symbol(&raylib, "EndShaderMode")?,
            draw_rectangle: symbol(&raylib, "DrawRectangle")?,
            rl_disable_color_blend: symbol(&raylib, "rlDisableColorBlend")?,
            rl_enable_framebuffer: symbol(&raylib, "rlEnableFramebuffer")?,
            rl_disable_framebuffer: symbol(&raylib, "rlDisableFramebuffer")?,
            window_should_close: symbol(&raylib, "WindowShouldClose")?,
            begin_drawing: symbol(&raylib, "BeginDrawing")?,
            end_drawing: symbol(&raylib, "EndDrawing")?,
            set_target_fps: symbol(&raylib, "SetTargetFPS")?,
            set_window_size: symbol(&raylib, "SetWindowSize")?,
            set_window_state: symbol(&raylib, "SetWindowState")?,
            clear_window_state: symbol(&raylib, "ClearWindowState")?,
            set_window_title: symbol(&raylib, "SetWindowTitle")?,
            get_screen_width: symbol(&raylib, "GetScreenWidth")?,
            get_screen_height: symbol(&raylib, "GetScreenHeight")?,
            get_render_width: symbol(&raylib, "GetRenderWidth")?,
            get_render_height: symbol(&raylib, "GetRenderHeight")?,
        }
    };
    let title = CString::new("joEdit fx")?;
    unsafe {
        (ray.set_trace_log_level)(5); // only errors
        (ray.set_config_flags)(HIDDEN_WINDOW);
        (ray.init_window)(320, 180, title.as_ptr());
        if !(ray.is_window_ready)() {
            let linux = if platform() == "linux" { " On Linux it needs a display (X11 or Wayland with Xwayland; on a server run under xvfb-run)." } else { "" };
            bail!("Could not start the GPU: raylib found no OpenGL 3.3 graphics.{linux}");
        }
    }
    // The OpenGL functions are looked up once the window (and so the OpenGL context) exists.
    let gl = unsafe {
        Gl {
            read_pixels: gl_function(&gl_library, "glReadPixels")?,
            create_shader: gl_function(&gl_library, "glCreateShader")?,
            shader_source: gl_function(&gl_library, "glShaderSource")?,
            compile_shader: gl_function(&gl_library, "glCompileShader")?,
            get_shader_iv: gl_function(&gl_library, "glGetShaderiv")?,
            get_shader_info_log: gl_function(&gl_library, "glGetShaderInfoLog")?,
            delete_shader: gl_function(&gl_library, "glDeleteShader")?,
            buffers: (|| -> Result<GlBuffers> {
                Ok(GlBuffers {
                    gen_buffers: gl_function(&gl_library, "glGenBuffers")?,
                    delete_buffers: gl_function(&gl_library, "glDeleteBuffers")?,
                    bind_buffer: gl_function(&gl_library, "glBindBuffer")?,
                    buffer_data: gl_function(&gl_library, "glBufferData")?,
                    map_buffer_range: gl_function(&gl_library, "glMapBufferRange")?,
                    unmap_buffer: gl_function(&gl_library, "glUnmapBuffer")?,
                })
            })()
            .ok(),
        }
    };
    unsafe { (ray.rl_disable_color_blend)() }; // shaders write their colors as they are (keeps transparency)
    Ok(Gpu { ray, gl, _libraries: (raylib, gl_library) })
}

// The GPU and the thread that owns its OpenGL context.
static GPU: Mutex<Option<(ThreadId, &'static Gpu)>> = Mutex::new(None);

fn engine() -> Result<&'static Gpu> {
    let mut gpu = GPU.lock().unwrap_or_else(PoisonError::into_inner);
    let here = std::thread::current().id();
    if let Some((owner, found)) = *gpu {
        if owner != here {
            bail!("GPU effects run on one thread (the OpenGL context lives there), and this is another thread.");
        }
        return Ok(found);
    }
    let started: &'static Gpu = Box::leak(Box::new(start_gpu()?));
    *gpu = Some((here, started));
    Ok(started)
}

// What is on the GPU already (only the GPU's thread uses it).
#[derive(Default)]
struct Cache {
    shaders: HashMap<String, Shader>,           // compiled shaders by source
    locations: HashMap<(u32, String), i32>,     // uniform locations by shader and name
    textures: HashMap<String, Texture>,         // pictures by "slot:WxH"
    sent: HashMap<String, Vec<u8>>,             // what a still's slot holds, so an unchanged still is not sent again
    targets: HashMap<String, Target>,           // off-screen pictures by "slot:WxH"
}

thread_local! {
    static CACHE: RefCell<Cache> = RefCell::default();
}

// Compile a fragment shader (once). header_lines: lines added before the agent's code, so errors point at its lines.
fn compile(source: &str, header_lines: usize) -> Result<Shader> {
    if let Some(known) = CACHE.with_borrow(|cache| cache.shaders.get(source).copied()) {
        return Ok(known);
    }
    let gpu = engine()?;
    let code = CString::new(source).map_err(|_| anyhow!("A shader cannot contain a zero byte."))?;
    // SAFETY: plain OpenGL calls on the GPU's thread, with buffers that outlive them.
    let shader = unsafe {
        let id = (gpu.gl.create_shader)(0x8b30); // GL_FRAGMENT_SHADER
        let text = code.as_ptr();
        (gpu.gl.shader_source)(id, 1, &text, std::ptr::null());
        (gpu.gl.compile_shader)(id);
        let mut status = 0;
        (gpu.gl.get_shader_iv)(id, 0x8b81, &mut status); // GL_COMPILE_STATUS
        if status == 0 {
            let mut size = 0;
            (gpu.gl.get_shader_iv)(id, 0x8b84, &mut size); // GL_INFO_LOG_LENGTH
            let mut log = vec![0u8; size.max(1) as usize];
            let mut written = 0;
            (gpu.gl.get_shader_info_log)(id, log.len() as i32, &mut written, log.as_mut_ptr().cast());
            (gpu.gl.delete_shader)(id);
            let text = String::from_utf8_lossy(&log);
            let text = text.split('\0').next().unwrap_or("");
            // "0:12" (source 0, line 12) becomes the line in the agent's own code.
            static LINE: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"0:(\d+)").expect("line pattern"));
            let text = LINE.replace_all(text, |found: &regex::Captures| {
                let line: i64 = found[1].parse().unwrap_or(0);
                format!("line {}", line - header_lines as i64)
            });
            bail!("The shader did not compile:\n{}", text.trim());
        }
        (gpu.gl.delete_shader)(id);
        (gpu.ray.load_shader_from_memory)(std::ptr::null(), code.as_ptr())
    };
    CACHE.with_borrow_mut(|cache| cache.shaders.insert(source.to_string(), shader));
    Ok(shader)
}

fn location(shader: Shader, name: &str) -> Result<i32> {
    let key = (shader.id, name.to_string());
    if let Some(found) = CACHE.with_borrow(|cache| cache.locations.get(&key).copied()) {
        return Ok(found);
    }
    let gpu = engine()?;
    let text = CString::new(name)?;
    let found = unsafe { (gpu.ray.get_shader_location)(shader, text.as_ptr()) };
    CACHE.with_borrow_mut(|cache| cache.locations.insert(key, found));
    Ok(found)
}

// Smooth sampling, and edges that repeat the last pixel instead of wrapping around.
fn smooth(gpu: &Gpu, texture: Texture) {
    unsafe {
        (gpu.ray.set_texture_filter)(texture, 1); // bilinear
        (gpu.ray.set_texture_wrap)(texture, 1); // clamp
    }
}

// Put RGBA pixels on the GPU, reusing one texture per slot and size.
fn upload(slot: &str, pixels: &[u8], width: u32, height: u32) -> Result<Texture> {
    if pixels.len() != width as usize * height as usize * 4 {
        bail!("A {width}x{height} picture needs {} bytes of RGBA, got {}.", width as usize * height as usize * 4, pixels.len());
    }
    let gpu = engine()?;
    let key = format!("{slot}:{width}x{height}");
    // Pictures handed to shader_frame (a parallax's photo and depth map) are often the same every frame:
    // those are only sent to the GPU when they changed.
    let still = slot.starts_with("picture:");
    if let Some(texture) = CACHE.with_borrow(|cache| cache.textures.get(&key).copied()) {
        if still && CACHE.with_borrow(|cache| cache.sent.get(&key).is_some_and(|sent| sent.as_slice() == pixels)) {
            return Ok(texture);
        }
        unsafe { (gpu.ray.update_texture)(texture, pixels.as_ptr().cast()) };
        if still {
            CACHE.with_borrow_mut(|cache| cache.sent.insert(key, pixels.to_vec()));
        }
        return Ok(texture);
    }
    if still {
        CACHE.with_borrow_mut(|cache| cache.sent.insert(key.clone(), pixels.to_vec()));
    }
    // 7 = RGBA, 8 bits each
    let image = Image { data: pixels.as_ptr().cast(), width: width as i32, height: height as i32, mipmaps: 1, format: 7 };
    let texture = unsafe { (gpu.ray.load_texture_from_image)(image) };
    smooth(gpu, texture);
    CACHE.with_borrow_mut(|cache| cache.textures.insert(key, texture));
    Ok(texture)
}

// An off-screen picture to draw into, one per slot and size.
fn target(slot: &str, width: u32, height: u32) -> Result<Target> {
    let key = format!("{slot}:{width}x{height}");
    if let Some(found) = CACHE.with_borrow(|cache| cache.targets.get(&key).copied()) {
        return Ok(found);
    }
    let gpu = engine()?;
    let found = unsafe { (gpu.ray.load_render_texture)(width as i32, height as i32) };
    smooth(gpu, found.texture);
    CACHE.with_borrow_mut(|cache| cache.targets.insert(key, found));
    Ok(found)
}

// Draw a shader over all of `into`, with these numbers and pictures as its inputs.
fn draw(shader: Shader, into: Target, uniforms: &[(&str, Vec<f32>)], pictures: &[(&str, Texture)]) -> Result<()> {
    let gpu = engine()?;
    // Where each input goes (-1: the shader does not use it).
    let numbers: Vec<(i32, &Vec<f32>)> = uniforms.iter().map(|(name, value)| Ok((location(shader, name)?, value))).collect::<Result<_>>()?;
    let samplers: Vec<(i32, Texture)> = pictures.iter().map(|(name, texture)| Ok((location(shader, name)?, *texture))).collect::<Result<_>>()?;
    unsafe {
        (gpu.ray.begin_texture_mode)(into);
        (gpu.ray.begin_shader_mode)(shader);
        for (at, value) in numbers {
            if at >= 0 {
                (gpu.ray.set_shader_value)(shader, at, value.as_ptr().cast(), value.len() as i32 - 1); // 0 = float, 1 = vec2, 2 = vec3, 3 = vec4
            }
        }
        for (at, texture) in samplers {
            if at >= 0 {
                (gpu.ray.set_shader_value_texture)(shader, at, texture);
            }
        }
        (gpu.ray.draw_rectangle)(0, 0, into.texture.width, into.texture.height, OPAQUE_WHITE);
        (gpu.ray.end_shader_mode)();
        (gpu.ray.end_texture_mode)();
    }
    Ok(())
}

// The pixels of an off-screen picture, top row first.
fn read_pixels(from: Target) -> Result<Vec<u8>> {
    let gpu = engine()?;
    let (width, height) = (from.texture.width, from.texture.height);
    let mut pixels = vec![0u8; width as usize * height as usize * 4];
    unsafe {
        (gpu.ray.rl_enable_framebuffer)(from.id);
        (gpu.gl.read_pixels)(0, 0, width, height, 0x1908, 0x1401, pixels.as_mut_ptr().cast()); // GL_RGBA, GL_UNSIGNED_BYTE
        (gpu.ray.rl_disable_framebuffer)();
    }
    Ok(pixels)
}

const PIXEL_PACK_BUFFER: u32 = 0x88eb;

// Reading frames back from the GPU without waiting for it. A plain read (read_pixels) waits until the GPU has
// finished the frame. Here each frame is copied into one of two pixel buffers on the GPU, and collected one frame
// later, while the GPU works on the next. read(frame) starts a frame and answers the one before it; last() answers
// the final one. Without pixel buffers in the driver, every read is a plain one.
struct Readback {
    buffers: Option<[u32; 2]>,
    width: u32,
    height: u32,
    next: usize,
    waiting: Option<usize>,
}

impl Readback {
    fn new(width: u32, height: u32) -> Result<Readback> {
        let gpu = engine()?;
        let mut readback = Readback { buffers: None, width, height, next: 0, waiting: None };
        if let Some(gl) = &gpu.gl.buffers {
            let mut buffers = [0u32; 2];
            let bytes = width as isize * height as isize * 4;
            // SAFETY: plain OpenGL calls on the GPU's thread.
            unsafe {
                (gl.gen_buffers)(2, buffers.as_mut_ptr());
                for buffer in buffers {
                    (gl.bind_buffer)(PIXEL_PACK_BUFFER, buffer);
                    (gl.buffer_data)(PIXEL_PACK_BUFFER, bytes, std::ptr::null(), 0x88e1); // GL_STREAM_READ
                }
                (gl.bind_buffer)(PIXEL_PACK_BUFFER, 0);
            }
            if buffers.iter().all(|b| *b != 0) {
                readback.buffers = Some(buffers);
            }
        }
        Ok(readback)
    }

    // Start reading this frame. Answers the frame before it (None at first), or this one with plain reads.
    fn read(&mut self, from: Target) -> Result<Option<Vec<u8>>> {
        let gpu = engine()?;
        let (Some(buffers), Some(gl)) = (self.buffers, &gpu.gl.buffers) else { return read_pixels(from).map(Some) };
        let (width, height) = (from.texture.width, from.texture.height);
        if (width as u32, height as u32) != (self.width, self.height) {
            bail!("A {width}x{height} frame does not fit {}x{} read buffers.", self.width, self.height);
        }
        // SAFETY: plain OpenGL calls on the GPU's thread; with a pixel buffer bound the pointer is an offset (0).
        unsafe {
            (gpu.ray.rl_enable_framebuffer)(from.id);
            (gl.bind_buffer)(PIXEL_PACK_BUFFER, buffers[self.next]);
            (gpu.gl.read_pixels)(0, 0, width, height, 0x1908, 0x1401, std::ptr::null_mut()); // GL_RGBA, GL_UNSIGNED_BYTE
            (gl.bind_buffer)(PIXEL_PACK_BUFFER, 0);
            (gpu.ray.rl_disable_framebuffer)();
        }
        let before = self.last()?;
        self.waiting = Some(self.next);
        self.next = 1 - self.next;
        Ok(before)
    }

    // The frame still waiting in a pixel buffer (None when there is none).
    fn last(&mut self) -> Result<Option<Vec<u8>>> {
        let (Some(index), Some(buffers)) = (self.waiting.take(), self.buffers) else { return Ok(None) };
        let gpu = engine()?;
        let gl = gpu.gl.buffers.as_ref().context("No pixel buffers.")?;
        let bytes = self.width as usize * self.height as usize * 4;
        let mut pixels = vec![0u8; bytes];
        // SAFETY: the mapped buffer holds `bytes` bytes until it is unmapped; they are copied before that.
        unsafe {
            (gl.bind_buffer)(PIXEL_PACK_BUFFER, buffers[index]);
            let mapped = (gl.map_buffer_range)(PIXEL_PACK_BUFFER, 0, bytes as isize, 0x0001); // GL_MAP_READ_BIT
            if mapped.is_null() {
                (gl.bind_buffer)(PIXEL_PACK_BUFFER, 0);
                bail!("The GPU could not hand back a frame (glMapBufferRange failed).");
            }
            std::ptr::copy_nonoverlapping(mapped.cast::<u8>(), pixels.as_mut_ptr(), bytes);
            (gl.unmap_buffer)(PIXEL_PACK_BUFFER);
            (gl.bind_buffer)(PIXEL_PACK_BUFFER, 0);
        }
        Ok(Some(pixels))
    }
}

impl Drop for Readback {
    fn drop(&mut self) {
        if let (Some(buffers), Ok(gpu)) = (self.buffers, engine())
            && let Some(gl) = &gpu.gl.buffers
        {
            // SAFETY: deleting the buffers made in new(), on the GPU's thread.
            unsafe { (gl.delete_buffers)(2, buffers.as_ptr()) };
        }
    }
}

// ---------- Effects ----------
// Every effect is GLSL that defines `vec4 effect(vec2 uv)`: the color at uv (0..1, top-left = 0,0).
// It can use pixel(uv) (the source picture), time, progress, amount, resolution, ratio
// and the helpers random, noise, luma, mirrored, blurred and edges. Settings are constants with defaults.

// A setting's default: one number, or several (a vec2/vec3/vec4 or a color).
type Numbers = Vec<f64>;

struct Effect {
    name: &'static str,
    kind: &'static str, // look | color | distort | particles
    does: &'static str,
    settings: &'static [(&'static str, &'static [f64])],
    own_amount: bool, // the effect uses `amount` itself (instead of being mixed with the original)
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

const EFFECT_HEADER: &str = r#"#version 330
out vec4 finalColor;
uniform sampler2D source;  // the picture or frame
uniform vec2 resolution;   // its size in pixels
uniform float time;        // seconds since the start
uniform float progress;    // 0 at the start of the clip, 1 at the end
uniform float amount;      // strength: 0 = none, 1 = full
#define ratio (resolution.x / resolution.y)
vec4 pixel(vec2 uv) { return texture(source, uv); }
float random(vec2 p) { return fract(sin(dot(p, vec2(12.9898, 78.233))) * 43758.5453); }
float noise(vec2 p) {
  vec2 i = floor(p), f = fract(p);
  f = f * f * (3.0 - 2.0 * f);
  return mix(mix(random(i), random(i + vec2(1.0, 0.0)), f.x), mix(random(i + vec2(0.0, 1.0)), random(i + vec2(1.0, 1.0)), f.x), f.y);
}
float luma(vec3 c) { return dot(c, vec3(0.2126, 0.7152, 0.0722)); }
vec2 mirrored(vec2 uv) { return 1.0 - abs(1.0 - mod(uv, 2.0)); }
vec4 blurred(vec2 uv, float radius) {
  vec4 sum = vec4(0.0);
  float total = 0.0;
  for (int x = -3; x <= 3; x++) for (int y = -3; y <= 3; y++) {
    float w = exp(-float(x * x + y * y) / 6.0);
    sum += texture(source, uv + vec2(x, y) * radius / 3.0 / resolution) * w;
    total += w;
  }
  return sum / total;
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

const EFFECTS: &[Effect] = &[
    Effect {
        name: "bloom",
        kind: "look",
        does: "bright parts glow (bright footage: lower strength or raise threshold)",
        settings: &[("threshold", &[0.7]), ("radius", &[16.0]), ("strength", &[0.8])],
        own_amount: false,
        glsl: r#"vec4 effect(vec2 uv) {
  vec4 c = pixel(uv);
  vec3 glow = vec3(0.0);
  float total = 0.0;
  for (int x = -4; x <= 4; x++) for (int y = -4; y <= 4; y++) {
    float w = exp(-float(x * x + y * y) / 8.0);
    vec3 s = pixel(uv + vec2(x, y) * radius / 4.0 / resolution).rgb;
    glow += max(s - threshold, 0.0) / (1.0 - threshold) * w;
    total += w;
  }
  return vec4(c.rgb + glow / total * strength, c.a);
}"#,
    },
    Effect {
        name: "dream",
        kind: "look",
        does: "soft glow and lifted shadows, dreamy",
        settings: &[("radius", &[20.0]), ("strength", &[0.6])],
        own_amount: false,
        glsl: r#"vec4 effect(vec2 uv) {
  vec4 c = pixel(uv);
  vec3 soft = blurred(uv, radius).rgb;
  vec3 screen = 1.0 - (1.0 - c.rgb) * (1.0 - soft * strength);
  return vec4(mix(vec3(luma(screen)), screen, 0.9) + 0.03, c.a);
}"#,
    },
    Effect {
        name: "grain",
        kind: "look",
        does: "moving film grain",
        settings: &[("size", &[1.5]), ("strength", &[0.12])],
        own_amount: false,
        glsl: r#"vec4 effect(vec2 uv) {
  vec4 c = pixel(uv);
  float n = random(floor(gl_FragCoord.xy / size) + fract(time * 7.31) * 113.0) - 0.5;
  return vec4(c.rgb + n * strength * 2.0, c.a);
}"#,
    },
    Effect {
        name: "film",
        kind: "look",
        does: "old film: warm color, grain, flicker, gate weave, scratches, vignette",
        settings: &[],
        own_amount: false,
        glsl: r#"vec4 effect(vec2 uv) {
  float frame = floor(time * 24.0);
  vec2 weave = (vec2(random(vec2(frame, 1.0)), random(vec2(frame, 2.0))) - 0.5) * 0.003;
  vec4 c = pixel(uv + weave);
  vec3 col = mix(vec3(luma(c.rgb)), c.rgb, 0.85) * vec3(1.07, 1.0, 0.9);
  col *= 0.95 + 0.05 * random(vec2(frame, 3.0));
  col += (random(gl_FragCoord.xy + frame * 17.0) - 0.5) * 0.1;
  float line = random(vec2(frame, 4.0));
  if (random(vec2(frame, 5.0)) > 0.65) col += 0.3 * (1.0 - smoothstep(0.0, 1.5 / resolution.x, abs(uv.x - line)));
  col *= mix(0.6, 1.0, smoothstep(1.0, 0.45, length(uv - 0.5) * 1.4142));
  return vec4(col, c.a);
}"#,
    },
    Effect {
        name: "vignette",
        kind: "look",
        does: "darker edges",
        settings: &[("size", &[0.85]), ("softness", &[0.55]), ("darkness", &[0.85])],
        own_amount: false,
        glsl: r#"vec4 effect(vec2 uv) {
  vec4 c = pixel(uv);
  float v = smoothstep(size, size - softness, length(uv - 0.5) * 1.4142);
  return vec4(c.rgb * mix(1.0 - darkness, 1.0, v), c.a);
}"#,
    },
    Effect {
        name: "blur",
        kind: "look",
        does: "soft focus (radius in pixels)",
        settings: &[("radius", &[8.0])],
        own_amount: false,
        glsl: r#"vec4 effect(vec2 uv) { return blurred(uv, radius); }"#,
    },
    Effect {
        name: "sharpen",
        kind: "look",
        does: "crisper detail",
        settings: &[("strength", &[1.0])],
        own_amount: false,
        glsl: r#"vec4 effect(vec2 uv) {
  vec2 p = 1.0 / resolution;
  vec4 c = pixel(uv);
  vec3 around = (pixel(uv + vec2(p.x, 0.0)).rgb + pixel(uv - vec2(p.x, 0.0)).rgb + pixel(uv + vec2(0.0, p.y)).rgb + pixel(uv - vec2(0.0, p.y)).rgb) * 0.25;
  return vec4(c.rgb + (c.rgb - around) * strength * 2.0, c.a);
}"#,
    },
    Effect {
        name: "chromatic",
        kind: "look",
        does: "red and blue split apart toward the edges, like a cheap lens (offset in pixels)",
        settings: &[("offset", &[6.0])],
        own_amount: false,
        glsl: r#"vec4 effect(vec2 uv) {
  vec2 o = (uv - 0.5) * 2.0 * offset / resolution;
  vec4 c = pixel(uv);
  return vec4(pixel(uv + o).r, c.g, pixel(uv - o).b, c.a);
}"#,
    },
    Effect {
        name: "glitch",
        kind: "look",
        does: "digital glitch: rows jump sideways, colors split",
        settings: &[("strength", &[1.0]), ("speed", &[1.0])],
        own_amount: true,
        glsl: r#"vec4 effect(vec2 uv) {
  float k = strength * amount;
  float t = floor(time * 12.0 * speed);
  float row = floor(uv.y * 24.0);
  float hit = step(1.0 - 0.3 * k, random(vec2(row, t)));
  vec2 u = vec2(uv.x + (random(vec2(t, row)) - 0.5) * 0.15 * hit * k, uv.y);
  float split = 0.008 * k * (0.4 + hit);
  vec4 c = pixel(u);
  vec3 col = vec3(pixel(u + vec2(split, 0.0)).r, c.g, pixel(u - vec2(split, 0.0)).b);
  if (hit > 0.5 && random(vec2(t, row + 9.0)) > 0.7) col = floor(col * 3.0) / 3.0 + vec3(0.1, 0.0, 0.15);
  return vec4(col, c.a);
}"#,
    },
    Effect {
        name: "crt",
        kind: "look",
        does: "old TV: curved glass, scanlines, RGB dots",
        settings: &[("curvature", &[0.15])],
        own_amount: true,
        glsl: r#"vec4 effect(vec2 uv) {
  vec2 q = uv * 2.0 - 1.0;
  q *= 1.0 + curvature * amount * q.yx * q.yx;
  vec2 u = q * 0.5 + 0.5;
  if (u.x < 0.0 || u.x > 1.0 || u.y < 0.0 || u.y > 1.0) return vec4(0.0, 0.0, 0.0, 1.0);
  vec3 col = pixel(u).rgb;
  col *= mix(1.0, 0.7 + 0.3 * sin(u.y * resolution.y * 3.14159), amount);
  float m = mod(gl_FragCoord.x, 3.0);
  vec3 mask = m < 1.0 ? vec3(1.0, 0.75, 0.75) : m < 2.0 ? vec3(0.75, 1.0, 0.75) : vec3(0.75, 0.75, 1.0);
  col *= mix(vec3(1.0), mask, amount) * mix(1.0, 1.3, amount);
  float edge = smoothstep(0.0, 0.08, min(min(u.x, 1.0 - u.x), min(u.y, 1.0 - u.y)));
  return vec4(col * mix(1.0, edge, amount), 1.0);
}"#,
    },
    Effect {
        name: "vhs",
        kind: "look",
        does: "VHS tape: wobble, color bleed, noise and a rolling tracking band",
        settings: &[],
        own_amount: false,
        glsl: r#"vec4 effect(vec2 uv) {
  float wobble = (noise(vec2(uv.y * 6.0, time * 3.0)) - 0.5) * 0.006;
  float band = 1.0 - smoothstep(0.0, 0.04, abs(uv.y - fract(time * 0.12)));
  vec2 u = vec2(uv.x + wobble + band * (random(vec2(time, uv.y)) - 0.5) * 0.03, uv.y);
  vec4 c = pixel(u);
  vec3 col = vec3(pixel(u + vec2(0.004, 0.0)).r, c.g, pixel(u - vec2(0.004, 0.0)).b);
  col = mix(col, vec3(luma(col)), 0.25) * vec3(1.05, 1.0, 1.1);
  col += (random(gl_FragCoord.xy + fract(time) * 100.0) - 0.5) * 0.08;
  col += band * random(vec2(gl_FragCoord.x, time)) * 0.35;
  col *= 0.93 + 0.07 * sin(gl_FragCoord.y * 1.7);
  return vec4(col, c.a);
}"#,
    },
    Effect {
        name: "scanlines",
        kind: "look",
        does: "dark horizontal lines (spacing in pixels)",
        settings: &[("spacing", &[3.0]), ("strength", &[0.3])],
        own_amount: false,
        glsl: r#"vec4 effect(vec2 uv) {
  vec4 c = pixel(uv);
  return vec4(c.rgb * (1.0 - strength * step(0.5, fract(gl_FragCoord.y / spacing))), c.a);
}"#,
    },
    Effect {
        name: "pixelate",
        kind: "look",
        does: "big square pixels (size in pixels)",
        settings: &[("size", &[16.0])],
        own_amount: true,
        glsl: r#"vec4 effect(vec2 uv) {
  vec2 cell = max(1.0, size * amount) / resolution;
  return pixel((floor(uv / cell) + 0.5) * cell);
}"#,
    },
    Effect {
        name: "posterize",
        kind: "look",
        does: "few flat color levels, like a poster",
        settings: &[("levels", &[5.0])],
        own_amount: false,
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
        own_amount: false,
        glsl: r#"vec4 effect(vec2 uv) {
  mat2 turn = mat2(0.7071, -0.7071, 0.7071, 0.7071);
  vec2 q = turn * gl_FragCoord.xy;
  vec2 cell = (floor(q / size) + 0.5) * size;
  vec3 col = pixel((transpose(turn) * cell) / resolution).rgb;
  float radius = size * 0.62 * sqrt(1.0 - clamp(luma(col), 0.0, 1.0));
  float ink = 1.0 - smoothstep(radius - 0.8, radius + 0.8, length(q - cell));
  return vec4(mix(vec3(0.97, 0.95, 0.9), vec3(0.08), ink), 1.0);
}"#,
    },
    Effect {
        name: "sketch",
        kind: "look",
        does: "pencil drawing on paper",
        settings: &[("strength", &[1.0])],
        own_amount: false,
        glsl: r#"vec4 effect(vec2 uv) {
  float ink = smoothstep(0.05, 0.35, edges(uv) * strength);
  return vec4(mix(vec3(0.97, 0.96, 0.93), vec3(0.12, 0.12, 0.15), ink), pixel(uv).a);
}"#,
    },
    Effect {
        name: "neon",
        kind: "look",
        does: "glowing rainbow outlines on a dark picture",
        settings: &[("strength", &[1.0])],
        own_amount: false,
        glsl: r#"vec4 effect(vec2 uv) {
  vec4 c = pixel(uv);
  float e = smoothstep(0.05, 0.4, edges(uv) * strength);
  vec3 hue = 0.5 + 0.5 * cos(6.2831 * (uv.x * 0.5 + time * 0.1 + vec3(0.0, 0.33, 0.67)));
  return vec4(c.rgb * 0.15 + hue * e * 1.5, c.a);
}"#,
    },
    Effect {
        name: "light-leak",
        kind: "look",
        does: "warm light drifting across the picture (bright footage: lower strength)",
        settings: &[("speed", &[1.0]), ("strength", &[0.4])],
        own_amount: false,
        glsl: r#"vec4 effect(vec2 uv) {
  vec4 c = pixel(uv);
  vec3 light = vec3(0.0);
  for (int i = 0; i < 3; i++) {
    float f = float(i);
    vec2 centre = vec2(0.5 + 0.7 * sin(time * 0.31 * speed + f * 2.1), 0.5 + 0.5 * cos(time * 0.23 * speed + f * 1.7));
    float d = length((uv - centre) * vec2(ratio, 1.0));
    light += mix(vec3(1.0, 0.5, 0.15), vec3(1.0, 0.25, 0.4), f / 2.0) * exp(-d * d * 3.0);
  }
  return vec4(1.0 - (1.0 - c.rgb) * (1.0 - min(light * strength, 1.0)), c.a);
}"#,
    },
    Effect {
        name: "letterbox",
        kind: "look",
        does: "black cinema bars to this aspect (2.39 = widescreen)",
        settings: &[("aspect", &[2.39])],
        own_amount: true,
        glsl: r#"vec4 effect(vec2 uv) {
  float bar = max(0.0, 1.0 - resolution.x / aspect / resolution.y) * 0.5 * amount;
  return uv.y < bar || uv.y > 1.0 - bar ? vec4(0.0, 0.0, 0.0, 1.0) : pixel(uv);
}"#,
    },
    Effect {
        name: "tilt-shift",
        kind: "look",
        does: "miniature look: sharp band (focus 0 = top, 1 = bottom), blurred above and below",
        settings: &[("focus", &[0.55]), ("width", &[0.15]), ("radius", &[10.0])],
        own_amount: false,
        glsl: r#"vec4 effect(vec2 uv) {
  float away = smoothstep(width, width + 0.25, abs(uv.y - focus));
  vec4 c = away > 0.01 ? blurred(uv, radius * away) : pixel(uv);
  return vec4(mix(vec3(luma(c.rgb)), c.rgb, 1.25), c.a);
}"#,
    },
    Effect {
        name: "grade",
        kind: "color",
        does: "exposure (stops), contrast, saturation and warmth (-1 cool .. 1 warm)",
        settings: &[("exposure", &[0.0]), ("contrast", &[1.0]), ("saturation", &[1.0]), ("warmth", &[0.0])],
        own_amount: false,
        glsl: r#"vec4 effect(vec2 uv) {
  vec4 c = pixel(uv);
  vec3 col = c.rgb * exp2(exposure);
  col = (col - 0.5) * contrast + 0.5;
  col = mix(vec3(luma(col)), col, saturation);
  col *= vec3(1.0 + warmth * 0.1, 1.0, 1.0 - warmth * 0.1);
  return vec4(col, c.a);
}"#,
    },
    Effect {
        name: "duotone",
        kind: "color",
        does: "two colors: dark parts take one, light parts the other",
        settings: &[("dark", &[0.1, 0.08, 0.3]), ("light", &[1.0, 0.75, 0.3])],
        own_amount: false,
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
        own_amount: false,
        glsl: r#"vec4 effect(vec2 uv) {
  vec4 c = pixel(uv);
  return vec4(mix(c.rgb, c.rgb * color / max(luma(color), 0.01), strength), c.a);
}"#,
    },
    Effect {
        name: "bw",
        kind: "color",
        does: "black and white",
        settings: &[("contrast", &[1.1])],
        own_amount: false,
        glsl: r#"vec4 effect(vec2 uv) {
  vec4 c = pixel(uv);
  return vec4(vec3((luma(c.rgb) - 0.5) * contrast + 0.5), c.a);
}"#,
    },
    Effect {
        name: "sepia",
        kind: "color",
        does: "brown old-photo tones",
        settings: &[],
        own_amount: false,
        glsl: r#"vec4 effect(vec2 uv) {
  vec4 c = pixel(uv);
  return vec4(dot(c.rgb, vec3(0.393, 0.769, 0.189)), dot(c.rgb, vec3(0.349, 0.686, 0.168)), dot(c.rgb, vec3(0.272, 0.534, 0.131)), c.a);
}"#,
    },
    Effect {
        name: "invert",
        kind: "color",
        does: "negative colors",
        settings: &[],
        own_amount: false,
        glsl: r#"vec4 effect(vec2 uv) { vec4 c = pixel(uv); return vec4(1.0 - c.rgb, c.a); }"#,
    },
    Effect {
        name: "thermal",
        kind: "color",
        does: "heat camera colors",
        settings: &[],
        own_amount: false,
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
        own_amount: false,
        glsl: r#"vec4 effect(vec2 uv) {
  float l = luma(pixel(uv).rgb) * 1.8 + (random(gl_FragCoord.xy + fract(time) * 50.0) - 0.5) * 0.25;
  l *= smoothstep(0.9, 0.3, length(uv - 0.5) * 1.4142) * (0.9 + 0.1 * sin(gl_FragCoord.y * 2.0));
  return vec4(vec3(0.15, 1.0, 0.25) * l, 1.0);
}"#,
    },
    Effect {
        name: "fisheye",
        kind: "distort",
        does: "bulging wide lens",
        settings: &[("strength", &[0.5])],
        own_amount: true,
        glsl: r#"vec4 effect(vec2 uv) {
  vec2 q = uv - 0.5;
  float k = strength * amount;
  return pixel(0.5 + q * (1.0 - k + k * 2.0 * dot(q, q)));
}"#,
    },
    Effect {
        name: "mirror",
        kind: "distort",
        does: "left half reflected onto the right",
        settings: &[],
        own_amount: false,
        glsl: r#"vec4 effect(vec2 uv) { return pixel(vec2(uv.x > 0.5 ? 1.0 - uv.x : uv.x, uv.y)); }"#,
    },
    Effect {
        name: "kaleidoscope",
        kind: "distort",
        does: "turning mirrored slices",
        settings: &[("segments", &[6.0]), ("speed", &[0.1])],
        own_amount: false,
        glsl: r#"vec4 effect(vec2 uv) {
  vec2 q = (uv - 0.5) * vec2(ratio, 1.0);
  float slice = 6.2831853 / segments;
  float a = mod(atan(q.y, q.x) + time * speed, slice);
  a = abs(a - slice * 0.5);
  vec2 p = length(q) * vec2(cos(a), sin(a));
  return pixel(mirrored(p / vec2(ratio, 1.0) + 0.5));
}"#,
    },
    Effect {
        name: "wave",
        kind: "distort",
        does: "wavy sideways ripple (strength in pixels)",
        settings: &[("strength", &[10.0]), ("speed", &[1.0])],
        own_amount: true,
        glsl: r#"vec4 effect(vec2 uv) { return pixel(vec2(uv.x + sin(uv.y * 18.0 + time * 4.0 * speed) * strength * amount / resolution.x, uv.y)); }"#,
    },
    Effect {
        name: "heat",
        kind: "distort",
        does: "rising heat shimmer (strength in pixels)",
        settings: &[("strength", &[5.0])],
        own_amount: true,
        glsl: r#"vec4 effect(vec2 uv) {
  vec2 n = vec2(noise(uv * vec2(10.0, 40.0) + vec2(0.0, time * 4.0)), noise(uv * vec2(10.0, 40.0) + vec2(7.0, time * 4.0))) - 0.5;
  return pixel(uv + n * 2.0 * strength * amount / resolution);
}"#,
    },
    Effect {
        name: "shake",
        kind: "distort",
        does: "hand-held camera shake (strength in pixels)",
        settings: &[("strength", &[14.0]), ("speed", &[1.0])],
        own_amount: true,
        glsl: r#"vec4 effect(vec2 uv) {
  float t = time * 7.0 * speed;
  vec2 move = (vec2(noise(vec2(t, 1.7)), noise(vec2(t, 9.3))) - 0.5) * 2.0 * strength * amount / resolution;
  float zoom = 1.0 - 2.0 * strength * amount / min(resolution.x, resolution.y);
  return pixel(0.5 + (uv - 0.5) * zoom + move);
}"#,
    },
    Effect {
        name: "snow",
        kind: "particles",
        does: "falling snow",
        settings: &[("density", &[1.0]), ("speed", &[1.0])],
        own_amount: false,
        glsl: r#"vec4 effect(vec2 uv) {
  vec4 c = pixel(uv);
  float flakes = 0.0;
  for (int i = 0; i < 4; i++) {
    float f = float(i);
    float scale = 4.0 + f * 4.0;
    vec2 p = uv * vec2(ratio, 1.0) * scale;
    p.y -= time * speed * (1.2 - f * 0.2);
    p.x += sin(time * 0.8 + f * 2.0 + p.y * 0.5) * 0.3;
    vec2 cell = floor(p);
    if (random(cell + f * 31.0) > 0.55 * density) continue;
    vec2 spot = 0.2 + 0.6 * vec2(random(cell + f * 7.0 + 1.3), random(cell + f * 5.0 + 4.1));
    float size = 0.05 + 0.04 * random(cell + 9.0);
    flakes += smoothstep(size, size * 0.3, length(fract(p) - spot)) * (1.0 - f * 0.18);
  }
  return covered(c, vec3(1.0), clamp(flakes, 0.0, 1.0));
}"#,
    },
    Effect {
        name: "rain",
        kind: "particles",
        does: "slanted rain streaks and a cooler, darker mood",
        settings: &[("density", &[1.0]), ("speed", &[1.0])],
        own_amount: false,
        glsl: r#"vec4 effect(vec2 uv) {
  vec4 c = pixel(uv);
  float drops = 0.0;
  for (int i = 0; i < 3; i++) {
    float f = float(i);
    float scale = 14.0 + f * 10.0;
    vec2 p = vec2((uv.x + uv.y * 0.12) * ratio * scale, uv.y * scale * 0.25);
    p.y -= time * speed * (3.0 + f);
    vec2 cell = floor(p);
    vec2 inCell = fract(p);
    if (random(cell + f * 13.0) > 0.45 * density) continue;
    float x = 0.2 + 0.6 * random(cell + f * 3.0);
    float y = random(cell + f * 5.0 + 2.0) * 0.5;
    drops += (1.0 - smoothstep(0.0, 0.06, abs(inCell.x - x))) * step(y, inCell.y) * step(inCell.y, y + 0.45) * (0.6 - f * 0.15);
  }
  return lit(vec4(c.rgb * vec3(0.85, 0.9, 0.98), c.a), vec3(drops * 0.5));
}"#,
    },
    Effect {
        name: "confetti",
        kind: "particles",
        does: "colorful spinning confetti",
        settings: &[("density", &[1.0]), ("speed", &[1.0])],
        own_amount: false,
        glsl: r#"vec4 effect(vec2 uv) {
  vec4 c = pixel(uv);
  vec4 col = c;
  for (int i = 0; i < 3; i++) {
    float f = float(i);
    float scale = 5.0 + f * 4.0;
    vec2 p = uv * vec2(ratio, 1.0) * scale;
    p.y -= time * speed * (0.8 + f * 0.3);
    p.x += sin(time * 1.5 + p.y + f) * 0.2;
    vec2 cell = floor(p);
    if (random(cell + f * 17.0) > 0.5 * density) continue;
    vec2 spot = 0.25 + 0.5 * vec2(random(cell + 1.7 + f), random(cell + 3.9 + f));
    float spin = time * (2.0 + 4.0 * random(cell + 5.0)) + random(cell) * 6.28;
    vec2 d = mat2(cos(spin), -sin(spin), sin(spin), cos(spin)) * (fract(p) - spot);
    float flip = abs(sin(time * 4.0 + random(cell + 2.0) * 10.0)) * 0.05 + 0.01;
    float inside = step(abs(d.x), 0.1) * step(abs(d.y), flip);
    col = covered(col, 0.55 + 0.45 * cos(6.2831 * (random(cell + 8.0) + vec3(0.0, 0.33, 0.67))), inside);
  }
  return col;
}"#,
    },
    Effect {
        name: "embers",
        kind: "particles",
        does: "glowing sparks rising, like from a fire",
        settings: &[("density", &[1.0]), ("speed", &[1.0])],
        own_amount: false,
        glsl: r#"vec4 effect(vec2 uv) {
  vec4 c = pixel(uv);
  vec3 light = vec3(0.0);
  for (int i = 0; i < 3; i++) {
    float f = float(i);
    float scale = 5.0 + f * 5.0;
    vec2 p = uv * vec2(ratio, 1.0) * scale;
    p.y += time * speed * (0.6 + f * 0.25);
    p.x += sin(time + p.y * 0.8 + f * 3.0) * 0.3;
    vec2 cell = floor(p);
    if (random(cell + f * 23.0) > 0.4 * density) continue;
    vec2 spot = 0.2 + 0.6 * vec2(random(cell + 2.3 + f), random(cell + 6.1 + f));
    float d = length(fract(p) - spot);
    float flicker = 0.6 + 0.4 * sin(time * 9.0 + random(cell) * 40.0);
    light += vec3(1.0, 0.45, 0.1) * (exp(-d * d * 1200.0) * 2.0 + exp(-d * d * 80.0) * 0.15) * flicker;
  }
  return lit(c, light);
}"#,
    },
    Effect {
        name: "dust",
        kind: "particles",
        does: "soft dust motes floating in the light",
        settings: &[("density", &[1.0]), ("speed", &[1.0])],
        own_amount: false,
        glsl: r#"vec4 effect(vec2 uv) {
  vec4 c = pixel(uv);
  float light = 0.0;
  for (int i = 0; i < 3; i++) {
    float f = float(i);
    float scale = 6.0 + f * 6.0;
    vec2 p = uv * vec2(ratio, 1.0) * scale + vec2(time * 0.05 * speed * (1.0 + f), -time * 0.03 * speed);
    p += 0.2 * vec2(sin(time * 0.5 + f), cos(time * 0.4 + f * 2.0));
    vec2 cell = floor(p);
    if (random(cell + f * 29.0) > 0.35 * density) continue;
    vec2 spot = 0.2 + 0.6 * vec2(random(cell + 1.1 + f), random(cell + 5.3 + f));
    float d = length(fract(p) - spot);
    light += exp(-d * d * 1500.0) * (0.35 + 0.25 * sin(time * 2.0 + random(cell) * 30.0));
  }
  return lit(c, light * vec3(1.0, 0.97, 0.9));
}"#,
    },
    Effect {
        name: "bokeh",
        kind: "particles",
        does: "big soft out-of-focus lights",
        settings: &[("density", &[1.0]), ("speed", &[1.0])],
        own_amount: false,
        glsl: r#"vec4 effect(vec2 uv) {
  vec4 c = pixel(uv);
  vec3 light = vec3(0.0);
  for (int i = 0; i < 2; i++) {
    float f = float(i);
    float scale = 2.5 + f * 2.0;
    vec2 p = uv * vec2(ratio, 1.0) * scale + vec2(time * 0.04 * speed, time * 0.02 * speed * (1.0 + f));
    vec2 cell = floor(p);
    if (random(cell + f * 11.0) > 0.5 * density) continue;
    vec2 spot = 0.32 + 0.36 * vec2(random(cell + 2.9 + f), random(cell + 8.3 + f));
    float r = 0.18 + 0.12 * random(cell + 4.0);
    float disc = smoothstep(r, r * 0.85, length(fract(p) - spot));
    light += mix(vec3(1.0, 0.75, 0.4), vec3(0.6, 0.8, 1.0), random(cell + 7.0)) * disc * (0.25 + 0.1 * sin(time + random(cell) * 20.0));
  }
  return lit(vec4(1.0 - (1.0 - c.rgb) * (1.0 - light), c.a), light * (1.0 - c.a));
}"#,
    },
    Effect {
        name: "fireflies",
        kind: "particles",
        does: "blinking fireflies drifting around",
        settings: &[("density", &[1.0]), ("speed", &[1.0])],
        own_amount: false,
        glsl: r#"vec4 effect(vec2 uv) {
  vec4 c = pixel(uv);
  vec3 light = vec3(0.0);
  for (int i = 0; i < 2; i++) {
    float f = float(i);
    vec2 p = uv * vec2(ratio, 1.0) * (4.0 + f * 3.0);
    vec2 cell = floor(p);
    if (random(cell + f * 19.0) > 0.35 * density) continue;
    float r0 = random(cell + f);
    vec2 spot = 0.5 + 0.25 * vec2(sin(time * 0.7 * speed + r0 * 20.0), cos(time * 0.5 * speed + r0 * 13.0));
    float d = length(fract(p) - spot);
    float blink = pow(0.5 + 0.5 * sin(time * 2.0 * speed + r0 * 40.0), 3.0);
    light += vec3(0.85, 1.0, 0.35) * (exp(-d * d * 1500.0) * 1.5 + exp(-d * d * 60.0) * 0.25) * blink;
  }
  return lit(c, light);
}"#,
    },
];

const LUT_EFFECT: &str = r#"uniform sampler2D lut;
vec4 effect(vec2 uv) {
  vec4 c = pixel(uv);
  vec3 v = clamp(c.rgb, 0.0, 1.0) * (lutSize - 1.0);
  float b0 = floor(v.b);
  float b1 = min(b0 + 1.0, lutSize - 1.0);
  vec2 rg = (v.rg + 0.5) / vec2(lutSize * lutSize, lutSize);
  vec3 low = texture(lut, rg + vec2(b0 / lutSize, 0.0)).rgb;
  vec3 high = texture(lut, rg + vec2(b1 / lutSize, 0.0)).rgb;
  return vec4(mix(low, high, v.b - b0), c.a);
}"#;

const TEST_CARD: &str = r#"vec4 effect(vec2 uv) {
  vec2 p = uv * vec2(ratio, 1.0);
  vec3 a = variant < 0.5 ? vec3(0.10, 0.45, 0.85) : vec3(0.90, 0.35, 0.20);
  vec3 b = variant < 0.5 ? vec3(0.95, 0.80, 0.30) : vec3(0.20, 0.75, 0.55);
  vec3 col = mix(a, b, uv.y) * (0.85 + 0.15 * mod(floor(p.x * 8.0) + floor(p.y * 8.0), 2.0));
  float circle = smoothstep(0.205, 0.195, length(p - vec2(ratio * 0.5, 0.5)));
  return vec4(mix(col, vec3(1.0), circle * 0.9), 1.0);
}"#;

const TRANSITION_HEADER: &str = r#"#version 330
out vec4 finalColor;
uniform sampler2D fromTexture;
uniform sampler2D toTexture;
uniform float progress;
uniform float ratio;
uniform vec2 resolution;
vec4 getFromColor(vec2 p) { return texture(fromTexture, vec2(p.x, 1.0 - p.y)); }
vec4 getToColor(vec2 p) { return texture(toTexture, vec2(p.x, 1.0 - p.y)); }
#define texture2D texture
"#;

const WHIP: &str = r#"vec4 transition(vec2 p) {
  float blur = sin(3.14159 * progress) * 0.2;
  vec4 sum = vec4(0.0);
  for (int i = 0; i < 16; i++) {
    vec2 q = p - direction * (progress + (float(i) / 15.0 - 0.5) * blur);
    sum += (q.x >= 0.0 && q.x <= 1.0 && q.y >= 0.0 && q.y <= 1.0) ? getFromColor(q) : getToColor(q + direction);
  }
  return sum / 16.0;
}"#;

const OWN_TRANSITIONS: &[OwnTransition] = &[
    OwnTransition { name: "whip-left", settings: &[("direction", &[-1.0, 0.0])], glsl: WHIP },
    OwnTransition { name: "whip-right", settings: &[("direction", &[1.0, 0.0])], glsl: WHIP },
    OwnTransition { name: "whip-up", settings: &[("direction", &[0.0, 1.0])], glsl: WHIP },
    OwnTransition { name: "whip-down", settings: &[("direction", &[0.0, -1.0])], glsl: WHIP },
    OwnTransition { name: "zoom", settings: &[("zoom", &[1.5]), ("strength", &[0.3])], glsl: r#"vec4 transition(vec2 p) {
  vec4 a = vec4(0.0), b = vec4(0.0);
  float blur = sin(3.14159 * progress) * strength;
  for (int i = 0; i < 12; i++) {
    float s = 1.0 - blur * float(i) / 11.0;
    a += getFromColor(0.5 + (p - 0.5) * s / (1.0 + progress * zoom));
    b += getToColor(0.5 + (p - 0.5) * s / (1.0 + (1.0 - progress) * zoom));
  }
  return mix(a, b, smoothstep(0.4, 0.6, progress)) / 12.0;
}"# },
    OwnTransition { name: "flash", settings: &[("color", &[1.0, 1.0, 1.0])], glsl: r#"vec4 transition(vec2 p) {
  vec4 c = progress < 0.5 ? getFromColor(p) : getToColor(p);
  return mix(c, vec4(color, 1.0), pow(1.0 - abs(progress - 0.5) * 2.0, 2.0));
}"# },
    OwnTransition { name: "blur", settings: &[("radius", &[0.03])], glsl: r#"vec4 transition(vec2 p) {
  float r = sin(3.14159 * progress) * radius;
  vec4 a = vec4(0.0), b = vec4(0.0);
  float total = 0.0;
  for (int x = -3; x <= 3; x++) for (int y = -3; y <= 3; y++) {
    float w = exp(-float(x * x + y * y) / 6.0);
    vec2 o = vec2(x, y) / 3.0 * r * vec2(1.0 / ratio, 1.0);
    a += getFromColor(p + o) * w;
    b += getToColor(p + o) * w;
    total += w;
  }
  return mix(a, b, smoothstep(0.3, 0.7, progress)) / total;
}"# },
    OwnTransition { name: "spin", settings: &[("turns", &[0.5])], glsl: r#"vec4 transition(vec2 p) {
  float angle = (progress < 0.5 ? progress : progress - 1.0) * turns * 6.2831853;
  vec2 q = (p - 0.5) * vec2(ratio, 1.0) * (1.0 + sin(3.14159 * progress) * 0.6);
  q = mat2(cos(angle), -sin(angle), sin(angle), cos(angle)) * q;
  vec2 m = 1.0 - abs(1.0 - mod(q / vec2(ratio, 1.0) + 0.5, 2.0));
  return mix(getFromColor(m), getToColor(m), smoothstep(0.45, 0.55, progress));
}"# },
    OwnTransition { name: "light-leak", settings: &[], glsl: r#"vec4 transition(vec2 p) {
  vec4 c = mix(getFromColor(p), getToColor(p), smoothstep(0.35, 0.65, progress));
  float glow = sin(3.14159 * progress);
  float d = length((p - vec2(progress * 1.4 - 0.2, 0.6)) * vec2(ratio, 1.0));
  vec3 light = vec3(1.0, 0.55, 0.2) * exp(-d * d * 1.5) * glow * 1.6 + vec3(1.0, 0.85, 0.6) * glow * 0.25;
  return vec4(1.0 - (1.0 - c.rgb) * (1.0 - min(light, 1.0)), c.a);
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

// ---------- Settings (--set) ----------

// A number as GLSL ("1" → "1.0").
fn glsl_number(n: f64) -> String {
    if n.fract() == 0.0 { format!("{n:.1}") } else { format!("{n}") }
}

fn glsl_constant(name: &str, value: &[f64]) -> String {
    if value.len() == 1 {
        return format!("const float {name} = {};", glsl_number(value[0]));
    }
    let numbers: Vec<String> = value.iter().map(|n| glsl_number(*n)).collect();
    format!("const vec{0} {name} = vec{0}({1});", value.len(), numbers.join(", "))
}

// Read one setting: "1.5", "0.5 0.2" (a vector) or "#FF8800" (a color).
fn parse_value(text: &str) -> Result<Numbers> {
    static HEX: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?i)^#([0-9a-f]{6}|[0-9a-f]{8})$").expect("hex pattern"));
    let trimmed = text.trim();
    if HEX.is_match(trimmed) {
        let digits = &trimmed[1..];
        return Ok((0..digits.len()).step_by(2).map(|i| round_to(f64::from(u8::from_str_radix(&digits[i..i + 2], 16).unwrap_or(0)) / 255.0, 4)).collect());
    }
    if trimmed == "true" || trimmed == "false" {
        return Ok(vec![if trimmed == "true" { 1.0 } else { 0.0 }]);
    }
    let numbers: Numbers = if trimmed.is_empty() { vec![0.0] } else { trimmed.split_whitespace().map(js_number).collect() };
    if numbers.iter().any(|n| n.is_nan()) {
        bail!("\"{text}\" is not a setting value. Use a number, numbers with spaces (\"1 0\") or a color (\"#FF8800\").");
    }
    Ok(numbers)
}

/// "strength=1.5, bloom.radius=20, dark=#102030" → { strength: "1.5", "bloom.radius": "20", dark: "#102030" }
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
fn settings_for(owner: &str, defaults: &IndexMap<String, Numbers>, set: &IndexMap<String, String>, used: &mut HashSet<String>) -> Result<IndexMap<String, Numbers>> {
    let mut values = defaults.clone();
    for (key, text) in set {
        let (prefix, name) = if key.contains('.') {
            let mut parts = key.split('.');
            (parts.next().unwrap_or(""), parts.next().unwrap_or(""))
        } else {
            (owner, key.as_str())
        };
        let Some(wanted) = defaults.get(name).filter(|_| prefix == owner) else { continue };
        let value = parse_value(text)?;
        if value.len() != wanted.len() {
            let takes = if wanted.len() == 1 { "a number".to_string() } else { format!("{} numbers or a color", wanted.len()) };
            bail!("{owner} {name} takes {takes}.");
        }
        values.insert(name.to_string(), value);
        used.insert(key.clone());
    }
    Ok(values)
}

// ---------- Effect chains ----------

/// One prepared effect: a compiled shader and its pictures (on the GPU).
#[non_exhaustive]
pub struct Step {
    pub name: String,
    /// The effect is mixed with the original by `amount` (false: it uses `amount` itself).
    pub mixes: bool,
    shader: Shader,
    pictures: Vec<(String, Texture)>,
}

// The full shader for an effect: header, settings as constants, the effect, then main().
// Answers the source and how many lines come before the effect's own code.
fn effect_source(code: &str, settings: &IndexMap<String, Numbers>, mixes: bool) -> (String, usize) {
    let constants: Vec<String> = settings.iter().map(|(name, value)| glsl_constant(name, value)).collect();
    let head = format!("{EFFECT_HEADER}{}\n", constants.join("\n"));
    let result = if mixes { "mix(pixel(uv), result, amount)" } else { "result" };
    let main = format!(
        "
void main() {{
  vec2 uv = gl_FragCoord.xy / resolution;
  vec4 result = effect(uv);
  finalColor = {result};
}}"
    );
    let header_lines = head.matches('\n').count();
    (format!("{head}{code}\n{main}"), header_lines)
}

// Read a .cube LUT file into a table picture on the GPU. Answers its size and the texture.
fn load_lut(file: &str) -> Result<(usize, Texture)> {
    let mut rows: Vec<[f64; 3]> = Vec::new();
    let mut size = 0usize;
    let mut low = [0.0, 0.0, 0.0];
    let mut high = [1.0, 1.0, 1.0];
    let three = |words: &[&str]| -> [f64; 3] { [0, 1, 2].map(|k| words.get(k).map(|w| js_number(w)).unwrap_or(f64::NAN)) };
    for raw in std::fs::read_to_string(require_file(file)?)?.split('\n') {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with("TITLE") {
            continue;
        }
        let words: Vec<&str> = line.split_whitespace().collect();
        let first = words[0];
        if first == "LUT_3D_SIZE" {
            size = words.get(1).map(|w| js_number(w)).filter(|n| n.is_finite() && *n > 0.0).unwrap_or(0.0) as usize;
        } else if first == "DOMAIN_MIN" {
            low = three(&words[1..]);
        } else if first == "DOMAIN_MAX" {
            high = three(&words[1..]);
        } else if first.strip_prefix('-').unwrap_or(first).starts_with(|c: char| c.is_ascii_digit() || c == '.') {
            // a row of numbers: red green blue
            rows.push(three(&words));
        }
    }
    if size == 0 || rows.len() != size * size * size {
        bail!("{file} is not a 3D .cube LUT (need LUT_3D_SIZE and size³ rows).");
    }
    // Rows go red fastest, then green, then blue. Table pixel (blue * size + red, green).
    let mut table = vec![0u8; size * size * size * 4];
    for (n, rgb) in rows.iter().enumerate() {
        let r = n % size;
        let g = (n / size) % size;
        let b = n / size / size;
        let at = (g * size * size + b * size + r) * 4;
        for k in 0..3 {
            table[at + k] = js_round(((rgb[k] - low[k]) / (high[k] - low[k])).clamp(0.0, 1.0) * 255.0) as u8;
        }
        table[at + 3] = 255;
    }
    let texture = upload(&format!("lut:{file}"), &table, (size * size) as u32, size as u32)?;
    Ok((size, texture))
}

/// Every built-in effect name (plus "lut").
pub fn effect_names() -> Vec<String> {
    EFFECTS.iter().map(|e| e.name.to_string()).chain(["lut".to_string()]).collect()
}

fn find_effect(name: &str) -> Option<&'static Effect> {
    EFFECTS.iter().find(|e| e.name == name)
}

/// Turn effect names (or .glsl files) and --set values into ready shaders, in order. lut: a .cube file.
pub fn prepare_effects(names: &[String], set: &IndexMap<String, String>, lut: Option<&str>) -> Result<Vec<Step>> {
    if names.is_empty() {
        bail!("Name at least one effect with --effect, e.g. --effect bloom,grain. See: {CLI} fx list");
    }
    let mut used = HashSet::new();
    let mut steps = Vec::new();
    for name in names {
        if name.ends_with(".glsl") {
            let code = std::fs::read_to_string(require_file(name)?)?;
            let (source, header_lines) = effect_source(&code, &IndexMap::new(), true);
            steps.push(Step { name: name.clone(), mixes: true, shader: compile(&source, header_lines)?, pictures: vec![] });
            continue;
        }
        if name == "lut" {
            let Some(lut) = lut else { bail!("The lut effect needs a .cube file: --lut look.cube") };
            let (size, texture) = load_lut(lut)?;
            let (source, _) = effect_source(LUT_EFFECT, &IndexMap::from([("lutSize".to_string(), vec![size as f64])]), true);
            steps.push(Step { name: name.clone(), mixes: true, shader: compile(&source, 0)?, pictures: vec![("lut".to_string(), texture)] });
            continue;
        }
        let Some(effect) = find_effect(name) else {
            bail!("Unknown effect \"{name}\". Effects: {}, or your own file.glsl", effect_names().join(", "));
        };
        let mixes = !effect.own_amount;
        let (source, header_lines) = effect_source(effect.glsl, &settings_for(name, &effect.defaults(), set, &mut used)?, mixes);
        steps.push(Step { name: name.clone(), mixes, shader: compile(&source, header_lines)?, pictures: vec![] });
    }
    let unused: Vec<&str> = set.keys().filter(|key| !used.contains(*key)).map(String::as_str).collect();
    if !unused.is_empty() {
        let known: Vec<String> = names.iter().flat_map(|n| find_effect(n).map(|e| e.settings).unwrap_or_default().iter().map(move |(s, _)| format!("{n}.{s}"))).collect();
        let known = if known.is_empty() { "none".to_string() } else { known.join(", ") };
        bail!("No effect here has the setting {}. Settings: {known}", unused.join(", "));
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

// Run the effects on a frame; the result stays on the GPU (for the preview window).
fn run_effects(pixels: &[u8], width: u32, height: u32, steps: &[Step], moment: Moment) -> Result<Target> {
    let texture = upload("source", pixels, width, height)?;
    run_effects_on(texture, width, height, steps, moment)
}

// Run the effects on a picture that is on the GPU already.
fn run_effects_on(source: Texture, width: u32, height: u32, steps: &[Step], moment: Moment) -> Result<Target> {
    let mut texture = source;
    let mut last = target("a", width, height)?;
    for (n, step) in steps.iter().enumerate() {
        last = target(if n % 2 == 1 { "b" } else { "a" }, width, height)?;
        let uniforms = [
            ("resolution", vec![width as f32, height as f32]),
            ("time", vec![moment.time as f32]),
            ("progress", vec![moment.progress as f32]),
            ("amount", vec![moment.amount.unwrap_or(1.0) as f32]),
        ];
        let mut pictures: Vec<(&str, Texture)> = vec![("source", texture)];
        pictures.extend(step.pictures.iter().map(|(name, picture)| (name.as_str(), *picture)));
        draw(step.shader, last, &uniforms, &pictures)?;
        texture = last.texture;
    }
    Ok(last)
}

/// Run effects on one frame of RGBA pixels and return the new pixels (movies use this for every frame).
pub fn effect_frame(pixels: Vec<u8>, width: u32, height: u32, steps: &[Step], moment: Moment) -> Result<Vec<u8>> {
    if steps.is_empty() {
        return Ok(pixels);
    }
    read_pixels(run_effects(&pixels, width, height, steps, moment)?)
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

/// Draw any complete fragment shader (GLSL 330 writing `finalColor`) into a width x height picture.
/// uniforms: numbers by name. pictures: RGBA pictures by sampler name. The shader can use
/// `gl_FragCoord.xy / resolution` as uv (top-left = 0,0); `resolution` is set for it.
pub fn shader_frame(source: &str, width: u32, height: u32, uniforms: &Uniforms, pictures: &[(&str, Pixels)]) -> Result<Vec<u8>> {
    let shader = compile(source, 0)?;
    let mut textures = Vec::new();
    for (name, picture) in pictures {
        textures.push((*name, upload(&format!("picture:{name}"), picture.pixels, picture.width, picture.height)?));
    }
    let into = target("a", width, height)?;
    let mut numbers = vec![("resolution", vec![width as f32, height as f32])];
    for (name, value) in uniforms {
        let list = match value {
            UniformValue::Number(n) => vec![*n as f32],
            UniformValue::List(list) => list.iter().map(|n| *n as f32).collect(),
        };
        numbers.retain(|(known, _)| known != name);
        numbers.push((name.as_str(), list));
    }
    draw(shader, into, &numbers, &textures)?;
    read_pixels(into)
}

// ---------- Transitions ----------
// From the gl-transitions collection (MIT/BSD, in libs) plus joEdit's own. Each defines
// `vec4 transition(vec2 p)` with getFromColor(p), getToColor(p), progress and ratio (p.y = 0 is the bottom).

/// A transition setting: its GLSL type and default value.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Setting {
    #[serde(rename = "type")]
    pub kind: String,
    pub value: Value,
}

/// A transition: GLSL defining `vec4 transition(vec2 p)`, and its settings.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Transition {
    pub glsl: String,
    pub settings: IndexMap<String, Setting>,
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
        let file = path_string(LIBS.join("gl-transitions").join("gl-transitions.json"));
        let collection = read_json(&file).unwrap_or_else(|error| panic!("joEdit's gl-transitions are missing or broken: {error:#}"));
        for t in collection.as_array().into_iter().flatten() {
            let name = t["name"].as_str().unwrap_or_default();
            if skip.contains(&name) {
                continue;
            }
            let mut settings = IndexMap::new();
            for (key, kind) in t["paramsTypes"].as_object().into_iter().flatten() {
                let kind = kind.as_str().unwrap_or("float").to_string();
                settings.insert(key.clone(), Setting { kind, value: t["defaultParams"][key].clone() });
            }
            list.insert(kebab(name), Transition { glsl: t["glsl"].as_str().unwrap_or_default().to_string(), settings });
        }
        for own in OWN_TRANSITIONS {
            let mut settings = IndexMap::new();
            for (key, value) in own.settings {
                let (kind, value) = if value.len() == 1 { ("float".to_string(), json!(value[0])) } else { (format!("vec{}", value.len()), json!(value)) };
                settings.insert(key.to_string(), Setting { kind, value });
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

// A setting as GLSL of its declared type (gl-transitions use int, bool, ivec2 and vecs too).
fn typed_literal(kind: &str, value: &[f64]) -> String {
    let one = |n: f64| {
        if kind.starts_with('i') {
            format!("{}", js_round(n)) // int, ivec2 ...
        } else if kind == "bool" {
            (n != 0.0 && !n.is_nan()).to_string()
        } else {
            glsl_number(n)
        }
    };
    if matches!(kind, "float" | "int" | "bool") {
        return one(value.first().copied().unwrap_or(f64::NAN));
    }
    let numbers: Vec<String> = value.iter().map(|n| one(*n)).collect();
    format!("{kind}({})", numbers.join(", "))
}

/// A transition compiled with its settings, ready to draw.
#[non_exhaustive]
pub struct TransitionShader {
    shader: Shader,
}

/// Turn a transition name and --set values into a ready shader.
pub fn prepare_transition(name: &str, set: &IndexMap<String, String>) -> Result<TransitionShader> {
    let Some(transition) = all_transitions().get(name) else {
        bail!("Unknown transition \"{name}\". See them all: {CLI} fx list (or fx gallery t.png --kind transitions)");
    };
    let mut used = HashSet::new();
    let defaults: IndexMap<String, Numbers> = transition.settings.iter().map(|(key, s)| (key.clone(), value_numbers(&s.value))).collect();
    let chosen = settings_for(name, &defaults, set, &mut used)?;
    let unused: Vec<&str> = set.keys().filter(|key| !used.contains(*key)).map(String::as_str).collect();
    if !unused.is_empty() {
        let names: Vec<&str> = defaults.keys().map(String::as_str).collect();
        let names = if names.is_empty() { "none".to_string() } else { names.join(", ") };
        bail!("{name} has no setting {}. Its settings: {names}", unused.join(", "));
    }
    // joEdit's own transitions get their settings as constants on top. gl-transitions declare settings as
    // uniforms: those become constants in place (other uniforms, like progress, come from the header).
    let code = if OWN_TRANSITIONS.iter().any(|own| own.name == name) {
        let constants: Vec<String> = chosen.iter().map(|(key, value)| glsl_constant(key, value)).collect();
        format!("{}\n{}", constants.join("\n"), transition.glsl)
    } else {
        static UNIFORM: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"uniform\s+(\w+)\s+(\w+)\s*;[^\n]*").expect("uniform pattern"));
        UNIFORM
            .replace_all(&transition.glsl, |found: &regex::Captures| match chosen.get(&found[2]).filter(|_| transition.settings.contains_key(&found[2])) {
                Some(value) => format!("const {} {} = {};", &found[1], &found[2], typed_literal(&found[1], value)),
                None => String::new(),
            })
            .into_owned()
    };
    let main = "
void main() {
  vec2 uv = gl_FragCoord.xy / resolution;
  finalColor = transition(vec2(uv.x, 1.0 - uv.y));
}";
    Ok(TransitionShader { shader: compile(&format!("{TRANSITION_HEADER}{code}{main}"), 0)? })
}

/// One frame of a transition: progress 0 = all `from`, 1 = all `to`. Eased so it starts and ends gently.
pub fn transition_frame(shader: &TransitionShader, from: &[u8], to: &[u8], width: u32, height: u32, progress: f64) -> Result<Vec<u8>> {
    let eased = progress * progress * (3.0 - 2.0 * progress);
    let into = target("a", width, height)?;
    let uniforms = [("progress", vec![eased as f32]), ("ratio", vec![width as f32 / height as f32]), ("resolution", vec![width as f32, height as f32])];
    let pictures = [("fromTexture", upload("from", from, width, height)?), ("toTexture", upload("to", to, width, height)?)];
    draw(shader.shader, into, &uniforms, &pictures)?;
    read_pixels(into)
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
// work at once. The GPU stays on its own thread (the OpenGL context lives there).

/// Writes RGBA frames into a video on its own thread, so the next frame is made while the last one is encoded.
/// `write(pixels)` for every frame, then `finish()`. A few frames wait in between, so memory stays small.
pub struct FrameWriter {
    frames: Option<std::sync::mpsc::SyncSender<Vec<u8>>>,
    worker: Option<std::thread::JoinHandle<Result<()>>>,
}

impl FrameWriter {
    /// Start writing a video (see `write_video`).
    pub fn start(output: &str, options: &VideoOptions) -> Result<FrameWriter> {
        let mut writer = write_video(output, options)?;
        let (frames, received) = std::sync::mpsc::sync_channel::<Vec<u8>>(3);
        let worker = std::thread::spawn(move || -> Result<()> {
            for pixels in received {
                writer.write(&pixels)?;
            }
            writer.finish()
        });
        Ok(FrameWriter { frames: Some(frames), worker: Some(worker) })
    }

    /// Add one frame (width * height * 4 bytes of RGBA). Fails when the encoder stopped (its error says why).
    pub fn write(&mut self, pixels: Vec<u8>) -> Result<()> {
        let sent = self.frames.as_ref().map(|frames| frames.send(pixels));
        if matches!(sent, Some(Err(_)) | None) {
            self.end()?;
            bail!("The video encoder stopped early.");
        }
        Ok(())
    }

    /// Close the video and wait for the encoder to finish.
    pub fn finish(mut self) -> Result<()> {
        self.end()
    }

    fn end(&mut self) -> Result<()> {
        self.frames = None;
        match self.worker.take() {
            Some(worker) => worker.join().map_err(|_| anyhow!("The video encoder stopped."))?,
            None => Ok(()),
        }
    }
}

impl Drop for FrameWriter {
    fn drop(&mut self) {
        let _ = self.end();
    }
}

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
    let amount = options.amount.unwrap_or(1.0);
    if is_picture(input) && is_picture(output) {
        let Frame { pixels, width, height, .. } = picture_frame(input, None)?;
        let result = effect_frame(pixels, width, height, &steps, Moment { time: 0.0, progress: 0.0, amount: Some(amount) })?;
        let picture = image::RgbaImage::from_raw(width, height, result).context("The GPU gave a picture of the wrong size.")?;
        save_picture(&picture, output, 0)?;
        return answer(json!({ "effects": options.effects }));
    }
    let (width, height, fps, duration, audio, see_through);
    if is_picture(input) {
        let still = picture_frame(input, None)?;
        see_through = still.pixels.chunks_exact(4).any(|p| p[3] < 255);
        (width, height, fps, duration, audio) = (even(f64::from(still.width)), even(f64::from(still.height)), 30.0, options.duration.unwrap_or(5.0), None);
    } else {
        let details = video::info(input)?;
        let rate = if details.fps > 0.0 { details.fps } else { 30.0 };
        (width, height, fps, duration) = (even(f64::from(details.width)), even(f64::from(details.height)), rate, details.duration);
        audio = details.has_audio.then(|| input.to_string());
        see_through = probe(input)?.video().and_then(|v| v.pix_fmt.clone()).is_some_and(|format| has_alpha(&format));
    }
    // A see-through picture or video stays see-through in a .mov (ProRes 4444) or .webm (VP9 with alpha).
    let transparent = see_through && has_extension(output, &["mov", "webm"]);
    let mut writer = FrameWriter::start(output, &VideoOptions { width, height, fps, audio, transparent, ..Default::default() })?;
    let size = ClipSize { width, height, fps };
    let mut frames = 0;
    if is_picture(input) {
        // A still: on the GPU once, then only the effects run for each frame.
        let still = picture_frame(input, Some((width, height)))?;
        let source = upload("still", &still.pixels, width, height)?;
        let count = js_round(duration * fps).max(1.0) as u64;
        let mut readback = Readback::new(width, height)?;
        for n in 0..count {
            let time = n as f64 / fps;
            let moment = Moment { time, progress: (time / duration).min(1.0), amount: Some(amount) };
            if let Some(pixels) = readback.read(run_effects_on(source, width, height, &steps, moment)?)? {
                writer.write(pixels)?;
            }
            frames += 1;
        }
        if let Some(pixels) = readback.last()? {
            writer.write(pixels)?;
        }
    } else {
        // A video: decoded ahead on one thread and encoded on another, while the GPU does the effects.
        let mut readback = Readback::new(width, height)?;
        for frame in read_ahead(input, size, None, None) {
            let frame = frame?;
            let moment = Moment { time: frame.time, progress: (frame.time / duration).min(1.0), amount: Some(amount) };
            if let Some(pixels) = readback.read(run_effects(&frame.pixels, width, height, &steps, moment)?)? {
                writer.write(pixels)?;
            }
            frames += 1;
        }
        if let Some(pixels) = readback.last()? {
            writer.write(pixels)?;
        }
    }
    writer.finish()?;
    answer(json!({ "effects": options.effects, "frames": frames }))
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
        let mut writer = FrameWriter::start(output, &VideoOptions { width, height, fps, audio, ..Default::default() })?;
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
    let card = |variant: f64| -> Result<Vec<u8>> {
        let (source, _) = effect_source(TEST_CARD, &IndexMap::from([("variant".to_string(), vec![variant])]), false);
        let step = Step { name: "card".to_string(), mixes: false, shader: compile(&source, 0)?, pictures: vec![] };
        effect_frame(vec![0; width as usize * height as usize * 4], width, height, &[step], Moment::default())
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
        let gap = 4u32;
        let tile_width = width * 3 + gap * 2;
        for name in all_transitions().keys() {
            let shader = prepare_transition(name, &IndexMap::new())?;
            let moments: Vec<Vec<u8>> = [0.25, 0.5, 0.75].iter().map(|p| transition_frame(&shader, &first, &second, width, height, *p)).collect::<Result<_>>()?;
            let mut pixels = vec![0u8; tile_width as usize * height as usize * 4];
            for (n, moment) in moments.iter().enumerate() {
                let left = n * (width + gap) as usize;
                for (row, line) in moment.chunks_exact(width as usize * 4).enumerate() {
                    let at = (row * tile_width as usize + left) * 4;
                    pixels[at..at + line.len()].copy_from_slice(line);
                }
            }
            tiles.push(Tile { pixels, width: tile_width, height, label: name.clone() });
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

/// Show effects live in a window for a person to watch (Esc or closing the window stops). Videos loop.
/// seconds: close after this long. Answers { shown, seconds }.
pub fn preview(input: &str, options: &PreviewOptions) -> Result<Answer> {
    require_file(input)?;
    let steps = if options.effects.is_empty() { Vec::new() } else { prepare_effects(&options.effects, &parse_set(options.set.as_deref().unwrap_or(""))?, options.lut.as_deref())? };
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
    let fps = if rate > 0.0 { rate } else { 30.0 };
    let gpu = engine()?;
    // The screen is upside down compared to the off-screen pictures.
    let (source, _) = effect_source("vec4 effect(vec2 uv) { return pixel(vec2(uv.x, 1.0 - uv.y)); }", &IndexMap::new(), false);
    let show = compile(&source, 0)?;
    let (resolution_at, source_at) = (location(show, "resolution")?, location(show, "source")?);
    let name = Path::new(input).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let chain = if steps.is_empty() { String::new() } else { format!("  [{}]", options.effects.join(", ")) };
    let title = CString::new(format!("joEdit fx: {name}{chain}  (Esc closes)"))?;
    unsafe {
        (gpu.ray.set_window_size)(width as i32, height as i32);
        (gpu.ray.set_window_title)(title.as_ptr());
        (gpu.ray.clear_window_state)(HIDDEN_WINDOW);
        (gpu.ray.set_target_fps)(js_round(fps) as i32);
    }
    let started = Instant::now();
    let over = || unsafe { (gpu.ray.window_should_close)() } || options.seconds.is_some_and(|s| started.elapsed().as_secs_f64() >= s);
    let mut shown = 0u64;
    let mut result = Ok(());
    'watching: while !over() {
        let before = shown;
        let frames = match clip_frames(input, ClipSize { width, height, fps }, None, if picture { Some(options.seconds.unwrap_or(3600.0)) } else { None }) {
            Ok(frames) => frames,
            Err(error) => {
                result = Err(error);
                break;
            }
        };
        for frame in frames {
            if over() {
                break;
            }
            let shown_frame = frame.and_then(|frame| {
                let time = if picture { started.elapsed().as_secs_f64() } else { frame.time };
                if steps.is_empty() {
                    upload("source", &frame.pixels, width, height)
                } else {
                    Ok(run_effects(&frame.pixels, width, height, &steps, Moment { time, progress: time / length, amount: options.amount })?.texture)
                }
            });
            let texture = match shown_frame {
                Ok(texture) => texture,
                Err(error) => {
                    result = Err(error);
                    break 'watching;
                }
            };
            unsafe {
                (gpu.ray.begin_drawing)();
                (gpu.ray.begin_shader_mode)(show);
                let size = [(gpu.ray.get_render_width)() as f32, (gpu.ray.get_render_height)() as f32];
                (gpu.ray.set_shader_value)(show, resolution_at, size.as_ptr().cast(), 1);
                (gpu.ray.set_shader_value_texture)(show, source_at, texture);
                (gpu.ray.draw_rectangle)(0, 0, (gpu.ray.get_screen_width)(), (gpu.ray.get_screen_height)(), OPAQUE_WHITE);
                (gpu.ray.end_shader_mode)();
                (gpu.ray.end_drawing)();
            }
            shown += 1;
        }
        if shown == before {
            break; // nothing to show (an empty clip): stop instead of trying forever
        }
    }
    unsafe { (gpu.ray.set_window_state)(HIDDEN_WINDOW) }; // hide the window again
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
        "yourOwn": "a .glsl file defining vec4 effect(vec2 uv) (uv 0..1, top-left 0,0). Use pixel(uv), time, progress, amount, resolution, ratio, random, noise, luma, mirrored, blurred(uv, px), edges(uv), lit(color, light), covered(color, rgb, k). Example: vec4 effect(vec2 uv) { vec4 c = pixel(uv); return vec4(c.rgb * (0.8 + 0.2 * sin(time * 6.0)), c.a); }",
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
                r#"apply <picture|video> <output> --effect bloom,grain|my.glsl [--set "bloom.strength=1.5,bloom.radius=20"] [--amount 1] [--lut look.cube] [--duration 5]  (picture in + video out: a clip of --duration s)"#,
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
            Command::new(r#"transition <first> <second> <output> --name fade|cross-zoom|whip-left|... [--duration 1] [--set "k=v"]  (pictures count as stills)"#, |a| {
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
            Command::new(r#"preview <picture|video> [--effect crt] [--set "k=v"] [--amount 1] [--lut look.cube] [--seconds N]  (live window for a person to watch; Esc closes)"#, |a| {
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
