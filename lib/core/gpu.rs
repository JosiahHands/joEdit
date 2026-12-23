//! gpu: joEdit's one graphics engine. wgpu 30 (Metal, Vulkan, DirectX 12), with no window and no display needed.
//! Areas draw on it: fx.rs (effects, transitions, particles) and movie.rs (whole films).
//!
//! A `Picture` lives on the graphics chip and holds LIGHT, in 16-bit float: linear, BT.709 colours, premultiplied by its
//! alpha. 1.0 is SDR white (203 nits in HDR), more is brighter than white, below 0 is a colour outside BT.709 (P3, BT.2020).
//! Nothing is clipped or rounded between the frame that comes in and the frame that goes out:
//!
//!   frame bytes → Picture::from_frame → draw, blur, compose ... → Reader::read → frame bytes
//!
//! Brand colours survive: #FFD166 in is #FFD166 out (SDR goes in and out through the same sRGB curve, and the dither
//! never moves a colour that is already a whole 8-bit value).
//!
//! Every function can be called from any thread. Drawing answers at once, the chip works in the background; only reading
//! pixels back waits. A picture's memory is reused as soon as its last copy (`clone` shares it) is dropped.

use crate::core::shared::{anyhow, bail, Context, Result};
use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, PoisonError};

pub use wgpu;

/// How pictures are kept on the chip.
pub const LIGHT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

// ---------- The device ----------

/// The graphics chip: its device and queue (for your own wgpu work), and what it is.
pub struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    /// "Apple M5 Pro"
    pub name: String,
    /// "metal", "vulkan" or "dx12"
    pub backend: String,
    /// True when a program on the processor plays the chip (Mesa's llvmpipe, Windows' WARP): right pictures, slowly.
    pub software: bool,
    smooth: wgpu::Sampler,
    sharp: wgpu::Sampler, // for pictures seen at an angle (anisotropic)
    cover: wgpu::ShaderModule,
}

/// The graphics chip, started on first use. Fails with what to do when there is none.
pub fn gpu() -> Result<&'static Gpu> {
    static GPU: LazyLock<Result<Gpu, String>> = LazyLock::new(|| start().map_err(|error| error.to_string()));
    GPU.as_ref().map_err(|error| anyhow!("{error}"))
}

fn start() -> Result<Gpu> {
    // WGPU_BACKEND=vulkan|metal|dx12 chooses one by hand.
    let mut options = wgpu::InstanceDescriptor::new_without_display_handle();
    options.flags = wgpu::InstanceFlags::empty();
    let instance = wgpu::Instance::new(options.with_env());
    // The fastest chip that is there: a graphics card before the processor's own graphics, before software. Windows:
    // Vulkan before DirectX for the same chip (its shader compiler ships with the driver and takes any GLSL).
    let mut adapters = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::all()));
    adapters.retain(|adapter| {
        let use_ = adapter.get_texture_format_features(LIGHT).allowed_usages;
        use_.contains(wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING)
    });
    adapters.sort_by_key(|adapter| {
        let info = adapter.get_info();
        let kind = match info.device_type {
            wgpu::DeviceType::DiscreteGpu => 0,
            wgpu::DeviceType::IntegratedGpu => 1,
            wgpu::DeviceType::VirtualGpu | wgpu::DeviceType::Other => 2,
            wgpu::DeviceType::Cpu => 3,
        };
        (kind, info.backend == wgpu::Backend::Dx12)
    });
    let adapter = adapters.into_iter().next().context(match std::env::consts::OS {
        "linux" => "No graphics chip found (joEdit draws with Vulkan). Install your graphics driver's Vulkan part, or Mesa's software one: apt install mesa-vulkan-drivers. No display is needed.",
        "windows" => "No graphics chip found (joEdit draws with Vulkan or DirectX 12). Update the graphics driver.",
        _ => "No graphics chip found (joEdit draws with Metal).",
    })?;
    let info = adapter.get_info();
    let device = wgpu::DeviceDescriptor { label: Some("joEdit"), required_limits: adapter.limits(), memory_hints: wgpu::MemoryHints::Performance, ..Default::default() };
    let (device, queue) = pollster::block_on(adapter.request_device(&device)).map_err(|error| anyhow!("The graphics chip {} did not start: {error}", info.name))?;
    // A mistake in a drawing is kept and told by the next read (see `trouble`), instead of ending the program.
    device.on_uncaptured_error(Arc::new(|error| {
        TROUBLE.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert_with(|| error.to_string());
    }));
    let sampler = |anisotropy_clamp| {
        device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp,
            ..Default::default() // edges repeat the last pixel
        })
    };
    let (smooth, sharp) = (sampler(1), sampler(16));
    // One triangle that covers the whole picture.
    let cover = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("cover"),
        source: wgpu::ShaderSource::Wgsl(
            "@vertex fn cover(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f { return vec4f(f32(i & 1u) * 4.0 - 1.0, f32(i >> 1u) * 4.0 - 1.0, 0.0, 1.0); }".into(),
        ),
    });
    Ok(Gpu { name: info.name.clone(), backend: info.backend.to_string(), software: info.device_type == wgpu::DeviceType::Cpu, device, queue, smooth, sharp, cover })
}

// The first thing that went wrong on the chip since the last look.
static TROUBLE: Mutex<Option<String>> = Mutex::new(None);

fn trouble() -> Result<()> {
    match TROUBLE.lock().unwrap_or_else(PoisonError::into_inner).take() {
        Some(error) => bail!("The graphics chip stopped: {error}"),
        None => Ok(()),
    }
}

// ---------- Pictures ----------

/// A picture on the chip: linear light, premultiplied, 16-bit float (see the top of this file). `clone` shares it.
#[derive(Clone)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    held: Arc<Held>,
}

struct Held {
    texture: wgpu::Texture,
    view: wgpu::TextureView,   // all of it, to read
    target: wgpu::TextureView, // the full size only, to draw into
    small: OnceLock<Picture>,  // the same picture with smaller copies of itself (see with_mips)
}

// Free textures by width, height and number of sizes, so a film does not make new ones for every frame.
type Size = (u32, u32, u32);
static FREE: LazyLock<Mutex<HashMap<Size, Vec<Held>>>> = LazyLock::new(Default::default);
const MOST_FREE: u64 = 768 << 20; // bytes kept for reuse

// How many bytes the pictures in use hold: now, and the most so far.
static IN_USE: Mutex<(u64, u64)> = Mutex::new((0, 0));

/// The most memory pictures have held on the chip at once so far, in bytes (free ones kept for reuse not counted).
pub fn most_in_use() -> u64 {
    IN_USE.lock().unwrap_or_else(PoisonError::into_inner).1
}

fn bytes_of((width, height, _): &Size) -> u64 {
    u64::from(*width) * u64::from(*height) * 8
}

impl Drop for Picture {
    fn drop(&mut self) {
        // The last one out hands the texture back. Work already sent to the chip still finishes first: the queue is in order.
        let Some(held) = Arc::get_mut(&mut self.held) else { return };
        drop(held.small.take());
        let size = (held.texture.width(), held.texture.height(), held.texture.mip_level_count());
        IN_USE.lock().unwrap_or_else(PoisonError::into_inner).0 -= bytes_of(&size);
        let mut free = FREE.lock().unwrap_or_else(PoisonError::into_inner);
        if free.iter().map(|(size, list)| bytes_of(size) * list.len() as u64).sum::<u64>() + bytes_of(&size) > MOST_FREE {
            free.retain(|other, _| *other == size); // sizes from earlier work go first
        }
        let list = free.entry(size).or_default();
        if bytes_of(&size) * (list.len() as u64 + 1) <= MOST_FREE {
            list.push(Held { texture: held.texture.clone(), view: held.view.clone(), target: held.target.clone(), small: OnceLock::new() });
        }
    }
}

impl Picture {
    // A picture to draw into. What it holds is left over from earlier work: draw over all of it, or clear it.
    fn blank(width: u32, height: u32, mips: u32) -> Result<Picture> {
        let gpu = gpu()?;
        let most = gpu.device.limits().max_texture_dimension_2d;
        if width == 0 || height == 0 || width > most || height > most {
            bail!("A {width}x{height} picture does not fit the graphics chip (1 to {most} pixels each way).");
        }
        let reused = FREE.lock().unwrap_or_else(PoisonError::into_inner).get_mut(&(width, height, mips)).and_then(Vec::pop);
        let held = reused.unwrap_or_else(|| {
            let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("picture"),
                size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
                mip_level_count: mips,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: LIGHT,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let view = texture.create_view(&Default::default());
            let target = texture.create_view(&wgpu::TextureViewDescriptor { mip_level_count: Some(1), ..Default::default() });
            Held { texture, view, target, small: OnceLock::new() }
        });
        let mut in_use = IN_USE.lock().unwrap_or_else(PoisonError::into_inner);
        in_use.0 += bytes_of(&(width, height, mips));
        in_use.1 = in_use.1.max(in_use.0);
        Ok(Picture { width, height, held: Arc::new(held) })
    }

    /// A picture of one colour (linear light, premultiplied: see `colour`). [0.0; 4] is see-through.
    pub fn filled(width: u32, height: u32, colour: [f32; 4]) -> Result<Picture> {
        let gpu = gpu()?;
        let picture = Picture::blank(width, height, 1)?;
        let mut work = gpu.device.create_command_encoder(&Default::default());
        drop(pass(&mut work, &picture.held.target, Some(colour)));
        gpu.queue.submit([work.finish()]);
        Ok(picture)
    }

    /// A frame's bytes on the chip, as light.
    pub fn from_frame(bytes: &[u8], width: u32, height: u32, format: &Format) -> Result<Picture> {
        let gpu = gpu()?;
        let size = format.packing.bytes(width, height);
        if bytes.len() != size {
            bail!("A {width}x{height} {} frame is {size} bytes, got {}.", format.packing.ffmpeg(), bytes.len());
        }
        let picture = Picture::blank(width, height, 1)?;
        // The shader reads whole 4-byte words.
        let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor { label: Some("frame"), size: size.next_multiple_of(4) as u64, usage: wgpu::BufferUsages::STORAGE, mapped_at_creation: true });
        buffer.get_mapped_range_mut(..).map_err(|error| anyhow!("{error}"))?.slice(..size).copy_from_slice(bytes);
        buffer.unmap();
        let numbers = number_buffer(gpu, &format.numbers(width, height, false));
        let pipeline = &frame_pipelines(gpu).unpack;
        let inputs = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: numbers.as_entire_binding() }, wgpu::BindGroupEntry { binding: 1, resource: buffer.as_entire_binding() }],
        });
        let mut work = gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass = pass(&mut work, &picture.held.target, Some([0.0; 4]));
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &inputs, &[]);
            pass.draw(0..3, 0..1);
        }
        gpu.queue.submit([work.finish()]);
        Ok(picture)
    }

    /// A picture of numbers, 4 for each pixel, kept as they are (tables: LUTs, curves). Values are 16-bit floats.
    pub fn from_numbers(numbers: &[f32], width: u32, height: u32) -> Result<Picture> {
        let gpu = gpu()?;
        if numbers.len() != width as usize * height as usize * 4 {
            bail!("A {width}x{height} table needs {} numbers, got {}.", width as usize * height as usize * 4, numbers.len());
        }
        let picture = Picture::blank(width, height, 1)?;
        let halves: Vec<u8> = numbers.iter().flat_map(|n| half::f16::from_f32(*n).to_le_bytes()).collect();
        gpu.queue.write_texture(
            picture.held.texture.as_image_copy(),
            &halves,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(width * 8), rows_per_image: None },
            picture.held.texture.size(),
        );
        Ok(picture)
    }

    /// The picture as a frame's bytes. Waits for the chip: for the frames of a video use a `Reader`, which does not.
    pub fn to_frame(&self, format: &Format) -> Result<Vec<u8>> {
        let mut reader = Reader::new(self.width, self.height, format, 1)?;
        reader.read(self)?;
        reader.last()?.context("The graphics chip gave no frame back.")
    }

    /// The pixels as light: 4 linear, premultiplied floats for each pixel (tests, measuring). Waits for the chip.
    pub fn to_numbers(&self) -> Result<Vec<f32>> {
        let bytes = self.to_frame(&Format { packing: Packing::RgbaFloat, premultiplied: true, colour: Colour { curve: Curve::Linear, ..Colour::SRGB }, dither: false })?;
        Ok(bytes.chunks_exact(2).map(|b| half::f16::from_le_bytes([b[0], b[1]]).to_f32()).collect())
    }

    /// The wgpu texture (LIGHT; can be sampled, drawn into and copied) and its view, for your own wgpu work.
    /// Keep the Picture until that work is submitted.
    pub fn texture(&self) -> &wgpu::Texture {
        &self.held.texture
    }

    pub fn view(&self) -> &wgpu::TextureView {
        &self.held.view
    }

    /// The same picture with smaller copies of itself, so it looks clean when drawn much smaller. Made once and kept.
    pub fn with_mips(&self) -> Result<Picture> {
        let levels = 32 - self.width.max(self.height).leading_zeros();
        if self.held.texture.mip_level_count() > 1 || levels == 1 {
            return Ok(self.clone());
        }
        if let Some(made) = self.held.small.get() {
            return Ok(made.clone());
        }
        let gpu = gpu()?;
        let picture = Picture::blank(self.width, self.height, levels)?;
        let mut work = gpu.device.create_command_encoder(&Default::default());
        work.copy_texture_to_texture(self.held.texture.as_image_copy(), picture.held.texture.as_image_copy(), self.held.texture.size());
        let level = |n: u32| picture.held.texture.create_view(&wgpu::TextureViewDescriptor { base_mip_level: n, mip_level_count: Some(1), ..Default::default() });
        for n in 1..levels {
            let (from, into) = (level(n - 1), level(n));
            let numbers = [(self.width >> n).max(1) as f32, (self.height >> n).max(1) as f32, 0.0, 0.0].map(f32::to_bits);
            HALVE.shader()?.record(gpu, &mut work, &into, Some([0.0; 4]), &[&from], &numbers, 0..3, 0..1);
        }
        gpu.queue.submit([work.finish()]);
        Ok(self.held.small.get_or_init(|| picture).clone())
    }

    /// The picture at another size, sharp and without shimmer (Catmull-Rom, over every pixel that lands on a new one).
    pub fn resized(&self, width: u32, height: u32) -> Result<Picture> {
        if (width, height) == (self.width, self.height) {
            return Ok(self.clone());
        }
        let across = RESIZE.draw(width, self.height, &[self], &[("step", &[1.0, 0.0])])?;
        RESIZE.draw(width, height, &[&across], &[("step", &[0.0, 1.0])])
    }

    /// The picture out of focus: a Gaussian blur of any size (sigma in pixels), in light. Edges repeat the last pixel.
    pub fn blurred(&self, sigma: f32) -> Result<Picture> {
        if sigma.is_nan() || sigma < 0.1 {
            return Ok(self.clone());
        }
        // A wide blur is made on a smaller copy: nothing fine is left in it anyway. Halving and growing back blur a
        // little themselves, which is counted in.
        let mut small = self.clone();
        let (mut scale, mut spread) = (1.0f32, 0.0f32);
        while sigma / scale > 5.0 && small.width.min(small.height) > 8 {
            small = HALVE.draw(small.width.div_ceil(2), small.height.div_ceil(2), &[&small], &[])?;
            spread += 0.25 * scale * scale;
            scale *= 2.0;
        }
        if scale > 1.0 {
            spread += scale * scale / 6.0;
        }
        let left = (sigma * sigma - spread).max(0.0).sqrt() / scale;
        let across = BLUR.draw(small.width, small.height, &[&small], &[("sigma", &[left]), ("step", &[1.0, 0.0])])?;
        let both = BLUR.draw(small.width, small.height, &[&across], &[("sigma", &[left]), ("step", &[0.0, 1.0])])?;
        if scale == 1.0 { Ok(both) } else { GROW.draw(self.width, self.height, &[&both], &[]) }
    }

    // The picture to draw onto: itself when nobody else holds it, else a copy.
    fn into_target(self) -> Result<Picture> {
        if Arc::strong_count(&self.held) == 1 && self.held.texture.mip_level_count() == 1 && self.held.small.get().is_none() {
            return Ok(self);
        }
        let gpu = gpu()?;
        let copy = Picture::blank(self.width, self.height, 1)?;
        let mut work = gpu.device.create_command_encoder(&Default::default());
        work.copy_texture_to_texture(self.held.texture.as_image_copy(), copy.held.texture.as_image_copy(), wgpu::Extent3d { width: self.width, height: self.height, depth_or_array_layers: 1 });
        gpu.queue.submit([work.finish()]);
        Ok(copy)
    }
}

/// A colour's bytes (red, green, blue, alpha: "#FFD166") as light, premultiplied.
pub fn colour(rgba: [u8; 4]) -> [f32; 4] {
    let alpha = f32::from(rgba[3]) / 255.0;
    let light = |v: u8| {
        let v = f32::from(v) / 255.0;
        alpha * if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    [light(rgba[0]), light(rgba[1]), light(rgba[2]), alpha]
}

// Start drawing into a picture: cleared to a colour, or on top of what is there.
fn pass<'a>(work: &'a mut wgpu::CommandEncoder, into: &wgpu::TextureView, clear: Option<[f32; 4]>) -> wgpu::RenderPass<'a> {
    let load = match clear {
        Some([r, g, b, a]) => wgpu::LoadOp::Clear(wgpu::Color { r: f64::from(r), g: f64::from(g), b: f64::from(b), a: f64::from(a) }),
        None => wgpu::LoadOp::Load,
    };
    work.begin_render_pass(&wgpu::RenderPassDescriptor {
        color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: into, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load, store: wgpu::StoreOp::Store } })],
        ..Default::default()
    })
}

// Numbers for a shader, ready to bind.
fn number_buffer<T: bytemuck::NoUninit>(gpu: &Gpu, numbers: &[T]) -> wgpu::Buffer {
    use wgpu::util::DeviceExt;
    gpu.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(numbers), usage: wgpu::BufferUsages::UNIFORM })
}

// ---------- Frames in and out ----------

/// How a frame's bytes are laid out, by ffmpeg's -pix_fmt names. Frames are packed tight, with no padding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Packing {
    /// rgba: 8 bits
    Rgba8,
    /// rgba64le: 16 bits
    Rgba16,
    /// rgbaf16le: 16-bit float
    RgbaFloat,
    /// yuv420p: 8 bits, what players expect
    Yuv420p,
    /// nv12: 8 bits, what hardware encoders take
    Nv12,
    /// yuva420p: 8 bits with alpha (VP9)
    Yuva420p,
    /// yuv420p10le: 10 bits (x265 and x264)
    Yuv420p10,
    /// p010le: 10 bits, what hardware HEVC takes and hardware decoders give
    P010,
    /// yuv422p10le: 10 bits (ProRes 422)
    Yuv422p10,
    /// yuv444p10le: 10 bits (ProRes 4444)
    Yuv444p10,
    /// yuva444p10le: 10 bits with alpha (ProRes 4444)
    Yuva444p10,
}

// What the shaders must know of a packing: bits; how far the bits are shifted up in their 2 bytes; chroma pixels
// (across, down) for each luma pixel; blue and red chroma side by side; an alpha plane.
struct Planes {
    bits: u32,
    shift: u32,
    chroma: (u32, u32),
    paired: bool,
    alpha: bool,
}

impl Packing {
    /// The name ffmpeg knows it by (-pix_fmt).
    pub fn ffmpeg(self) -> &'static str {
        match self {
            Packing::Rgba8 => "rgba",
            Packing::Rgba16 => "rgba64le",
            Packing::RgbaFloat => "rgbaf16le",
            Packing::Yuv420p => "yuv420p",
            Packing::Nv12 => "nv12",
            Packing::Yuva420p => "yuva420p",
            Packing::Yuv420p10 => "yuv420p10le",
            Packing::P010 => "p010le",
            Packing::Yuv422p10 => "yuv422p10le",
            Packing::Yuv444p10 => "yuv444p10le",
            Packing::Yuva444p10 => "yuva444p10le",
        }
    }

    fn planes(self) -> Option<Planes> {
        let planes = |bits, shift, chroma, paired, alpha| Some(Planes { bits, shift, chroma, paired, alpha });
        match self {
            Packing::Rgba8 | Packing::Rgba16 | Packing::RgbaFloat => None,
            Packing::Yuv420p => planes(8, 0, (2, 2), false, false),
            Packing::Nv12 => planes(8, 0, (2, 2), true, false),
            Packing::Yuva420p => planes(8, 0, (2, 2), false, true),
            Packing::Yuv420p10 => planes(10, 0, (2, 2), false, false),
            Packing::P010 => planes(10, 6, (2, 2), true, false),
            Packing::Yuv422p10 => planes(10, 0, (2, 1), false, false),
            Packing::Yuv444p10 => planes(10, 0, (1, 1), false, false),
            Packing::Yuva444p10 => planes(10, 0, (1, 1), false, true),
        }
    }

    /// The bytes of one frame.
    pub fn bytes(self, width: u32, height: u32) -> usize {
        let pixels = width as usize * height as usize;
        match (self, self.planes()) {
            (Packing::Rgba8, _) => pixels * 4,
            (_, None) => pixels * 8,
            (_, Some(p)) => {
                let chroma = width.div_ceil(p.chroma.0) as usize * height.div_ceil(p.chroma.1) as usize;
                (pixels * (1 + usize::from(p.alpha)) + chroma * 2) * if p.bits > 8 { 2 } else { 1 }
            }
        }
    }
}

/// How code values become light.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Curve {
    /// SDR, BT.709 video and pictures alike: the screen's own curve, so colours come out as they went in.
    Srgb,
    /// HDR10 (SMPTE 2084), 1.0 = 203 nits
    Pq,
    /// HLG (iPhone, broadcast), shown on a 1000 nit screen, 1.0 = 203 nits
    Hlg,
    /// The values are light already.
    Linear,
}

/// The colours a format's red, green and blue stand for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Gamut {
    Bt709,
    P3,
    Bt2020,
}

/// How a YUV frame's brightness and colour are mixed from red, green and blue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Matrix {
    Bt601,
    Bt709,
    Bt2020,
}

/// What a frame's values mean. As ffprobe names them: matrix = color_space, full = color_range "pc",
/// curve = color_transfer, gamut = color_primaries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Colour {
    pub matrix: Matrix,
    pub full: bool,
    pub curve: Curve,
    pub gamut: Gamut,
}

impl Colour {
    /// Pictures and screens: sRGB, full range.
    pub const SRGB: Colour = Colour { matrix: Matrix::Bt709, full: true, curve: Curve::Srgb, gamut: Gamut::Bt709 };
    /// Ordinary HD video: BT.709, video range (what joEdit writes).
    pub const VIDEO: Colour = Colour { full: false, ..Colour::SRGB };
    /// HDR10.
    pub const HDR10: Colour = Colour { matrix: Matrix::Bt2020, full: false, curve: Curve::Pq, gamut: Gamut::Bt2020 };
    /// HLG, like an iPhone's HDR video.
    pub const HLG: Colour = Colour { curve: Curve::Hlg, ..Colour::HDR10 };
}

/// A frame's bytes: layout and meaning. 4:2:0 and 4:2:2 colour sits on the left luma pixel, as in H.264 and HEVC.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Format {
    pub packing: Packing,
    /// Colours are multiplied by alpha already (Skia's surfaces). Only for the rgba packings.
    pub premultiplied: bool,
    pub colour: Colour,
    /// Out: spread rounding errors as fine, still noise so skies do not band. Whole values stay as they are.
    pub dither: bool,
}

impl Format {
    /// RGBA, 8 bits, straight alpha: joEdit's `Frame`s, image's RgbaImage, ffmpeg's rgba.
    pub const RGBA: Format = Format { packing: Packing::Rgba8, premultiplied: false, colour: Colour::SRGB, dither: true };
    /// The pixels of a Skia raster surface: RGBA, 8 bits, premultiplied.
    pub const SKIA: Format = Format { premultiplied: true, ..Format::RGBA };

    /// Video frames of this layout: `Format::video(Packing::Nv12, Colour::VIDEO)`.
    pub const fn video(packing: Packing, colour: Colour) -> Format {
        Format { packing, premultiplied: false, colour, dither: true }
    }

    // Everything the two frame shaders need, in the order of their Frame struct.
    fn numbers(&self, width: u32, height: u32, out: bool) -> Vec<f32> {
        let planes = self.packing.planes();
        let p = planes.as_ref().unwrap_or(&Planes { bits: 8, shift: 0, chroma: (1, 1), paired: false, alpha: true });
        let kind = match (self.packing, &planes) {
            (Packing::Rgba8, _) => 0.0,
            (Packing::Rgba16, _) => 1.0,
            (Packing::RgbaFloat, _) => 2.0,
            _ => 3.0,
        };
        let step = f32::from(1u16 << (p.bits - 8));
        // luma low, luma range, chroma middle, chroma range
        let range = if self.colour.full { [0.0, 256.0 * step - 1.0, 128.0 * step, 256.0 * step - 1.0] } else { [16.0 * step, 219.0 * step, 128.0 * step, 224.0 * step] };
        let (kr, kb) = match self.colour.matrix {
            Matrix::Bt601 => (0.299, 0.114),
            Matrix::Bt709 => (0.2126, 0.0722),
            Matrix::Bt2020 => (0.2627, 0.0593),
        };
        let curve = match self.colour.curve {
            Curve::Srgb => 0.0,
            Curve::Pq => 1.0,
            Curve::Hlg => 2.0,
            Curve::Linear => 3.0,
        };
        // Colours to BT.709 (rows), and back.
        #[rustfmt::skip]
        let gamut: [[f32; 3]; 3] = match (self.colour.gamut, out) {
            (Gamut::Bt709, _) => [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            (Gamut::P3, false) => [[1.224_940_2, -0.224_940_2, 0.0], [-0.042_056_95, 1.042_057, 0.0], [-0.019_637_555, -0.078_636_05, 1.098_273_6]],
            (Gamut::P3, true) => [[0.822_461_97, 0.177_538_03, 0.0], [0.033_194_2, 0.966_805_8, 0.0], [0.017_082_632, 0.072_397_44, 0.910_519_96]],
            (Gamut::Bt2020, false) => [[1.660_491, -0.587_641_1, -0.072_849_9], [-0.124_550_5, 1.132_899_9, -0.008_349_4], [-0.018_150_8, -0.100_578_9, 1.118_729_7]],
            (Gamut::Bt2020, true) => [[0.627_403_9, 0.329_283_04, 0.043_313_07], [0.069_097_29, 0.919_540_4, 0.011_362_3], [0.016_391_44, 0.088_013_31, 0.895_595_3]],
        };
        let mut numbers = vec![width as f32, height as f32, kind, p.bits as f32];
        numbers.extend([p.chroma.0 as f32, p.chroma.1 as f32, f32::from(u8::from(p.paired)), f32::from(u8::from(p.alpha))]);
        numbers.extend(range);
        numbers.extend([kr, kb, curve, f32::from(1u16 << p.shift)]);
        for row in gamut {
            numbers.extend([row[0], row[1], row[2], 0.0]);
        }
        let top = if kind == 1.0 { 65535.0 } else { 256.0 * step - 1.0 };
        numbers.extend([f32::from(u8::from(self.premultiplied)), f32::from(u8::from(self.dither)), top, 0.0]);
        numbers
    }
}

/// Reads frames back without making the chip wait: up to `ahead` frames are on their way at once, so `read` answers an
/// earlier frame (None at first). After the last `read`, call `last` until it answers None. Frames stay in order.
pub struct Reader {
    width: u32,
    height: u32,
    format: Format,
    ahead: usize,
    size: usize,
    numbers: wgpu::Buffer,
    packed: wgpu::Buffer,
    free: Vec<wgpu::Buffer>,
    coming: VecDeque<Coming>,
    spare: Vec<Vec<u8>>,
}

// A frame on its way: where it lands, the work it waits for, and word that it can be read.
struct Coming {
    buffer: wgpu::Buffer,
    sent: wgpu::SubmissionIndex,
    told: Receiver<Result<(), wgpu::BufferAsyncError>>,
}

impl Reader {
    /// ahead: 2 or 3 keeps the chip and the encoder both busy (each holds one frame's bytes).
    pub fn new(width: u32, height: u32, format: &Format, ahead: usize) -> Result<Reader> {
        let gpu = gpu()?;
        let size = format.packing.bytes(width, height);
        let packed = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("packed frame"),
            size: size.next_multiple_of(4) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let numbers = number_buffer(gpu, &format.numbers(width, height, true));
        Ok(Reader { width, height, format: *format, ahead: ahead.max(1), size, numbers, packed, free: Vec::new(), coming: VecDeque::new(), spare: Vec::new() })
    }

    /// Start reading this picture. Answers the oldest frame once `ahead` frames are on their way, else None.
    pub fn read(&mut self, picture: &Picture) -> Result<Option<Vec<u8>>> {
        let gpu = gpu()?;
        if (picture.width, picture.height) != (self.width, self.height) {
            bail!("A {}x{} picture does not fit a {}x{} reader.", picture.width, picture.height, self.width, self.height);
        }
        let done = if self.coming.len() >= self.ahead { self.last()? } else { None };
        let pipeline = &frame_pipelines(gpu).pack;
        let inputs = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.numbers.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&picture.held.view) },
                wgpu::BindGroupEntry { binding: 2, resource: self.packed.as_entire_binding() },
            ],
        });
        let buffer = self.free.pop().unwrap_or_else(|| {
            gpu.device.create_buffer(&wgpu::BufferDescriptor { label: Some("read back"), size: self.packed.size(), usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false })
        });
        let mut work = gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass = work.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &inputs, &[]);
            // Groups of 64 words, in rows of 1024 groups.
            let groups = (self.packed.size() / 4).div_ceil(64) as u32;
            pass.dispatch_workgroups(groups.min(1024), groups.div_ceil(1024), 1);
        }
        work.copy_buffer_to_buffer(&self.packed, 0, &buffer, 0, self.packed.size());
        let sent = gpu.queue.submit([work.finish()]);
        let (tell, told) = channel();
        buffer.map_async(wgpu::MapMode::Read, .., move |result| {
            let _ = tell.send(result);
        });
        self.coming.push_back(Coming { buffer, sent, told });
        Ok(done)
    }

    /// The oldest frame still on its way (waits for it). None when there is none.
    pub fn last(&mut self) -> Result<Option<Vec<u8>>> {
        let Some(Coming { buffer, sent, told }) = self.coming.pop_front() else { return Ok(None) };
        let gpu = gpu()?;
        gpu.device.poll(wgpu::PollType::Wait { submission_index: Some(sent), timeout: None }).map_err(|error| anyhow!("The graphics chip did not finish a frame: {error}"))?;
        trouble()?;
        told.recv().context("The graphics chip dropped a frame.")?.map_err(|error| anyhow!("The graphics chip could not hand back a frame: {error}"))?;
        let mut bytes = self.spare.pop().unwrap_or_default();
        bytes.clear();
        bytes.extend_from_slice(&buffer.get_mapped_range(..).map_err(|error| anyhow!("{error}"))?[..self.size]);
        buffer.unmap();
        self.free.push(buffer);
        Ok(Some(bytes))
    }

    /// Give a used frame's bytes back, so a later frame uses the same memory.
    pub fn recycle(&mut self, bytes: Vec<u8>) {
        if bytes.capacity() >= self.size && self.spare.len() < self.ahead {
            self.spare.push(bytes);
        }
    }

    /// The layout this reader answers.
    pub fn format(&self) -> &Format {
        &self.format
    }
}

struct FramePipelines {
    unpack: wgpu::RenderPipeline,
    pack: wgpu::ComputePipeline,
}

fn frame_pipelines(gpu: &'static Gpu) -> &'static FramePipelines {
    static MADE: OnceLock<FramePipelines> = OnceLock::new();
    MADE.get_or_init(|| {
        let module = |label, code: &str| gpu.device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some(label), source: wgpu::ShaderSource::Wgsl(format!("{CURVES}{FRAME}{code}").into()) });
        let (unpack, pack) = (module("unpack", UNPACK), module("pack", PACK));
        FramePipelines {
            unpack: gpu.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("unpack"),
                layout: None,
                vertex: wgpu::VertexState { module: &gpu.cover, entry_point: None, compilation_options: Default::default(), buffers: &[] },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState { module: &unpack, entry_point: None, compilation_options: Default::default(), targets: &[Some(LIGHT.into())] }),
                multiview_mask: None,
                cache: None,
            }),
            pack: gpu.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor { label: Some("pack"), layout: None, module: &pack, entry_point: None, compilation_options: Default::default(), cache: None }),
        }
    })
}

/// WGSL every WGSL shader here starts with: `toLight` and `toDisplay` (the sRGB curve, also below 0 and above 1), `luma`.
const CURVES: &str = "
fn toLight(c: vec3f) -> vec3f {
  let v = abs(c);
  return sign(c) * select(pow((v + 0.055) / 1.055, vec3f(2.4)), v / 12.92, v <= vec3f(0.04045));
}
fn toDisplay(c: vec3f) -> vec3f {
  let v = abs(c);
  return sign(c) * select(1.055 * pow(v, vec3f(1.0 / 2.4)) - 0.055, v * 12.92, v <= vec3f(0.0031308));
}
fn luma(c: vec3f) -> f32 { return dot(c, vec3f(0.2126, 0.7152, 0.0722)); }
";

// Shared by UNPACK and PACK: the format, and its curves. Samples are numbered through the whole frame, plane after plane.
const FRAME: &str = "
struct Frame {
  size: vec2f, kind: f32, bits: f32,
  chroma: vec2f, paired: f32, alpha: f32,
  low: f32, range: f32, middle: f32, chromaRange: f32,
  kr: f32, kb: f32, curve: f32, shift: f32,
  red: vec4f, green: vec4f, blue: vec4f,
  premultiplied: f32, dither: f32, top: f32, unused: f32,
}
@group(0) @binding(0) var<uniform> f: Frame;
fn gamut(c: vec3f) -> vec3f { return vec3f(dot(f.red.xyz, c), dot(f.green.xyz, c), dot(f.blue.xyz, c)); }
fn decode(c: vec3f) -> vec3f {
  if (f.curve == 0.0) { return toLight(c); }
  if (f.curve == 1.0) {
    let p = pow(clamp(c, vec3f(0.0), vec3f(1.0)), vec3f(1.0 / 78.84375));
    return pow(max(p - 0.8359375, vec3f(0.0)) / (18.8515625 - 18.6875 * p), vec3f(1.0 / 0.1593017578125)) * (10000.0 / 203.0);
  }
  if (f.curve == 2.0) {
    let v = clamp(c, vec3f(0.0), vec3f(1.0));
    let scene = select((exp((v - 0.55991073) / 0.17883277) + 0.28466892) / 12.0, v * v / 3.0, v <= vec3f(0.5));
    return scene * pow(max(dot(scene, vec3f(0.2627, 0.6780, 0.0593)), 1e-6), 0.2) * (1000.0 / 203.0);
  }
  return c;
}
fn encode(c: vec3f) -> vec3f {
  if (f.curve == 0.0) { return toDisplay(c); }
  if (f.curve == 1.0) {
    let p = pow(clamp(c * (203.0 / 10000.0), vec3f(0.0), vec3f(1.0)), vec3f(0.1593017578125));
    return pow((0.8359375 + 18.8515625 * p) / (1.0 + 18.6875 * p), vec3f(78.84375));
  }
  if (f.curve == 2.0) {
    let light = clamp(c * (203.0 / 1000.0), vec3f(0.0), vec3f(1.0));
    let scene = light * pow(max(dot(light, vec3f(0.2627, 0.6780, 0.0593)), 1e-6), -1.0 / 6.0);
    return select(0.17883277 * log(max(12.0 * scene - 0.28466892, vec3f(1e-6))) + 0.55991073, sqrt(3.0 * scene), scene <= vec3f(1.0 / 12.0));
  }
  return c;
}
";

// A frame's bytes to light, for every pixel.
const UNPACK: &str = "
@group(0) @binding(1) var<storage, read> words: array<u32>;
fn sample(n: u32) -> f32 {
  if (f.bits > 8.0) { return f32((words[n >> 1u] >> ((n & 1u) * 16u)) & 0xffffu) / f.shift; }
  return f32((words[n >> 2u] >> ((n & 3u) * 8u)) & 0xffu);
}
// Blue and red chroma at a chroma pixel (edges repeat).
fn chroma(at: vec2i) -> vec2f {
  let size = vec2i(ceil(f.size / f.chroma));
  let p = clamp(at, vec2i(0), size - 1);
  let first = u32(f.size.x) * u32(f.size.y);
  let n = u32(p.y * size.x + p.x);
  if (f.paired > 0.0) { return vec2f(sample(first + n * 2u), sample(first + n * 2u + 1u)); }
  return vec2f(sample(first + n), sample(first + u32(size.x * size.y) + n));
}
@fragment fn unpack(@builtin(position) at: vec4f) -> @location(0) vec4f {
  let p = vec2u(at.xy);
  let n = p.y * u32(f.size.x) + p.x;
  var c = vec4f(0.0);
  if (f.kind == 0.0) { c = unpack4x8unorm(words[n]); }
  else if (f.kind == 1.0) { c = vec4f(unpack2x16unorm(words[n * 2u]), unpack2x16unorm(words[n * 2u + 1u])); }
  else if (f.kind == 2.0) { c = vec4f(unpack2x16float(words[n * 2u]), unpack2x16float(words[n * 2u + 1u])); }
  else {
    let y = (sample(n) - f.low) / f.range;
    // Colour is kept for fewer pixels (each on the left luma pixel, halfway between rows): blend the nearest ones.
    let where_ = vec2f(vec2u(p)) / f.chroma - vec2f(0.0, select(0.0, 0.25, f.chroma.y > 1.0));
    let corner = floor(where_);
    let part = where_ - corner;
    let i = vec2i(corner);
    var uv = mix(chroma(i), chroma(i + vec2i(1, 0)), part.x);
    if (part.y > 0.0) { uv = mix(uv, mix(chroma(i + vec2i(0, 1)), chroma(i + vec2i(1, 1)), part.x), part.y); }
    uv = (uv - f.middle) / f.chromaRange;
    let r = y + uv.y * 2.0 * (1.0 - f.kr);
    let b = y + uv.x * 2.0 * (1.0 - f.kb);
    c = vec4f(r, (y - f.kr * r - f.kb * b) / (1.0 - f.kr - f.kb), b, 1.0);
    if (f.alpha > 0.0) {
      let size = vec2u(ceil(f.size / f.chroma));
      c.a = sample(u32(f.size.x) * u32(f.size.y) + size.x * size.y * 2u + n) / f.top;
    }
  }
  if (f.premultiplied > 0.0) {
    if (f.curve == 3.0) { return vec4f(gamut(c.rgb), c.a); }
    if (c.a <= 0.0) { return vec4f(0.0); }
    c = vec4f(c.rgb / c.a, c.a);
  }
  return vec4f(gamut(decode(c.rgb)) * c.a, c.a);
}
";

// Light to a frame's bytes, 4 at a time.
const PACK: &str = "
@group(0) @binding(1) var picture: texture_2d<f32>;
@group(0) @binding(2) var<storage, read_write> words: array<u32>;
// The code values (0..1) at a pixel, straight or premultiplied as asked (edges repeat).
fn colour(at: vec2i) -> vec4f {
  let c = textureLoad(picture, clamp(at, vec2i(0), vec2i(f.size) - 1), 0);
  let a = clamp(c.a, 0.0, 1.0);
  // Linear and premultiplied is what the picture holds: nothing to undo (light that covers nothing is kept too).
  if (f.curve == 3.0 && f.premultiplied > 0.0) {
    let light = vec4f(gamut(c.rgb), c.a);
    if (f.kind == 2.0) { return light; }
    return clamp(light, vec4f(0.0), vec4f(1.0));
  }
  if (a <= 0.0) { return vec4f(0.0); }
  let code = encode(gamut(c.rgb / a));
  if (f.kind == 2.0) { return vec4f(select(code, code * a, f.premultiplied > 0.0), a); }
  let kept = clamp(code, vec3f(0.0), vec3f(1.0));
  return vec4f(select(kept, kept * a, f.premultiplied > 0.0), a);
}
// To a whole number. Dither: still, even noise of 0.4 of a step, so whole 8-bit values stay as they are (a 16-bit float
// can be 0.09 of a step off).
fn whole(v: f32, at: vec2i, plane: f32) -> u32 {
  let noise = fract(52.9829189 * fract(dot(vec2f(at) + plane * 17.0, vec2f(0.06711056, 0.00583715)))) - 0.5;
  return u32(max(floor(v + 0.5 + noise * 0.8 * f.dither), 0.0));
}
fn luminance(c: vec3f) -> f32 { return dot(c, vec3f(f.kr, 1.0 - f.kr - f.kb, f.kb)); }
// Blue and red chroma (-0.5..0.5) of a chroma pixel: the pixels it stands for, weighted around its place.
fn chroma(at: vec2i) -> vec2f {
  let p = at * vec2i(f.chroma);
  var c = vec3f(0.0);
  let rows = i32(f.chroma.y);
  for (var y = 0; y < rows; y++) {
    if (f.chroma.x > 1.0) { c += colour(p + vec2i(-1, y)).rgb * 0.25 + colour(p + vec2i(0, y)).rgb * 0.5 + colour(p + vec2i(1, y)).rgb * 0.25; }
    else { c += colour(p + vec2i(0, y)).rgb; }
  }
  c /= f32(rows);
  let y = luminance(c);
  return vec2f((c.b - y) / (2.0 * (1.0 - f.kb)), (c.r - y) / (2.0 * (1.0 - f.kr)));
}
fn sample(n: u32) -> u32 {
  let size = vec2u(f.size);
  let first = size.x * size.y;
  if (n < first) {
    let at = vec2i(vec2u(n % size.x, n / size.x));
    return min(whole(f.low + f.range * luminance(colour(at).rgb), at, 0.0), u32(f.top));
  }
  let small = vec2u(ceil(f.size / f.chroma));
  let each = small.x * small.y;
  var m = n - first;
  if (m < each * 2u) {
    var red = m / each;
    m = m % each;
    if (f.paired > 0.0) { let k = n - first; red = k & 1u; m = k >> 1u; }
    let at = vec2i(vec2u(m % small.x, m / small.x));
    return min(whole(f.middle + f.chromaRange * chroma(at)[red], at, 1.0 + f32(red)), u32(f.top));
  }
  m -= each * 2u;
  if (f.alpha == 0.0 || m >= first) { return 0u; }
  return u32(floor(colour(vec2i(vec2u(m % size.x, m / size.x))).a * f.top + 0.5));
}
@compute @workgroup_size(64) fn pack(@builtin(global_invocation_id) id: vec3u) {
  let n = id.y * 65536u + id.x;
  if (n >= arrayLength(&words)) { return; }
  if (f.kind == 3.0) {
    if (f.bits > 8.0) { words[n] = (sample(n * 2u) * u32(f.shift)) | ((sample(n * 2u + 1u) * u32(f.shift)) << 16u); }
    else { words[n] = sample(n * 4u) | (sample(n * 4u + 1u) << 8u) | (sample(n * 4u + 2u) << 16u) | (sample(n * 4u + 3u) << 24u); }
    return;
  }
  let width = u32(f.size.x);
  let pixel = select(n >> 1u, n, f.kind == 0.0);
  let at = vec2i(vec2u(pixel % width, pixel / width));
  let c = colour(at);
  if (f.kind == 2.0) { words[n] = pack2x16float(select(c.rg, c.ba, (n & 1u) == 1u)); return; }
  let v = vec4u(whole(c.r * f.top, at, 0.0), whole(c.g * f.top, at, 1.0), whole(c.b * f.top, at, 2.0), u32(floor(c.a * f.top + 0.5)));
  if (f.kind == 0.0) { words[n] = v.r | (v.g << 8u) | (v.b << 16u) | (v.a << 24u); return; }
  words[n] = select(v.r | (v.g << 16u), v.b | (v.a << 16u), (n & 1u) == 1u);
}
";

// ---------- Shaders ----------

/// A shader that makes one picture from others, for every pixel: `shade(uv)` answers light (linear, premultiplied);
/// uv (0, 0) is the top left corner, (1, 1) the bottom right. Its inputs are named: pictures, and numbers that can
/// change on every draw without building anything again. Built once and kept (`clone` shares it).
///
/// GLSL: `vec4 shade(vec2 uv)`, or a whole `void main()` that sets `finalColor`. A picture is read with
/// `texture(name, uv)`, a number by its name.
/// WGSL: `fn shade(uv: vec2f) -> vec4f`. A picture is read with `see(name, uv)`, a number as `n.name`.
/// Both have the output's size in pixels as `resolution`, and toLight, toDisplay and luma.
#[derive(Clone)]
pub struct Shader {
    held: Arc<Built>,
}

struct Built {
    name: String,
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    pictures: Vec<String>,
    numbers: Vec<Number>,
    size: usize, // of the numbers, in 4-byte words
}

// A number of a shader: its GLSL type, and where it is kept (std140, in 4-byte words).
struct Number {
    name: String,
    kind: String,
    at: usize,
    count: usize,
}

// GLSL may give a global variable its value from a uniform ("float quick = clamp(speed, 0.2, 1.0);" outside every
// function), which naga reads but gets wrong. So those values are set at the start of main instead.
// Answers the code with plain declarations (and without comments, lines kept), and the statements for main.
fn globals_set(code: &str) -> (String, String) {
    static COMMENT: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?s)/\*.*?\*/|//[^\n]*").expect("comment pattern"));
    static GLOBAL: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?s)^(\s*(?:highp\s+|mediump\s+|lowp\s+)?(?:float|int|uint|bool|[iub]?vec[234]|mat[234])\s+)(\w+\s*=.*)$").expect("global pattern"));
    let code = COMMENT.replace_all(code, |found: &regex::Captures| format!(" {}", "\n".repeat(found[0].matches('\n').count())));
    let (mut plain, mut first, mut statement, mut depth) = (String::new(), String::new(), String::new(), 0i32);
    for line in code.split_inclusive('\n') {
        if line.trim_start().starts_with('#') {
            plain += &std::mem::take(&mut statement);
            plain += line;
            continue;
        }
        for c in line.chars() {
            depth += match c {
                '{' | '(' | '[' => 1,
                '}' | ')' | ']' => -1,
                _ => 0,
            };
            if c == ';'
                && depth == 0
                && let Some(global) = GLOBAL.captures(&statement)
            {
                // "float a = 1.0, b = 2.0": cut at the commas between them, not at those inside brackets.
                let (mut parts, mut inside) = (vec![String::new()], 0);
                for c in global[2].chars() {
                    inside += i32::from(c == '(' || c == '[') - i32::from(c == ')' || c == ']');
                    if c == ',' && inside == 0 { parts.push(String::new()) } else { parts.last_mut().expect("one part").push(c) }
                }
                let names: Vec<&str> = parts.iter().map(|part| part.split('=').next().unwrap_or("").trim()).collect();
                first += &parts.iter().filter(|part| part.contains('=')).map(|part| format!("{}; ", part.trim().replace('\n', " "))).collect::<String>();
                plain += &format!("{}{};{}", &global[1], names.join(", "), "\n".repeat(global[2].matches('\n').count()));
                statement.clear();
                continue;
            }
            statement.push(c);
            if depth == 0 && (c == ';' || c == '}') {
                plain += &std::mem::take(&mut statement);
            }
        }
    }
    (plain + &statement, first)
}

/// How sprites land on the picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mix {
    /// In front, covering by their alpha.
    Over,
    /// As light: added. On a see-through picture the light shows on its own.
    Light,
}

// What is drawn: the whole picture, or many small ones on top of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    Whole,
    Sprites(Mix),
}

// Shaders by everything they are made of.
static SHADERS: LazyLock<Mutex<HashMap<String, Shader>>> = LazyLock::new(Default::default);

impl Shader {
    /// A GLSL shader (see `Shader`). numbers: (name, GLSL type), like ("strength", "float") or ("tint", "vec3"): float,
    /// vec2, vec3, vec4, int, ivec2 or bool. first_line: the line of `code` the agent's own code starts at (1 when it
    /// is all theirs), so an error names the line in their file.
    pub fn glsl(name: &str, code: &str, pictures: &[&str], numbers: &[(&str, &str)], first_line: usize) -> Result<Shader> {
        let own_main = code.contains("void main");
        let mut head = String::from("#version 450\nlayout(location = 0) out vec4 finalColor;\nlayout(set = 0, binding = 1) uniform sampler smooth_;\n");
        for (n, picture) in pictures.iter().enumerate() {
            head += &format!("layout(set = 0, binding = {}) uniform texture2D {picture}_;\n#define {picture} sampler2D({picture}_, smooth_)\n", n + 2);
        }
        head += "layout(set = 0, binding = 0, std140) uniform Numbers_ {\n  vec2 resolution;\n";
        for (number, kind) in numbers {
            head += &if *kind == "bool" { format!("  int {number}_;\n") } else { format!("  {kind} {number};\n") };
        }
        head += "};\n";
        for (number, _) in numbers.iter().filter(|(_, kind)| *kind == "bool") {
            head += &format!("#define {number} ({number}_ != 0)\n");
        }
        head += "
vec3 toLight(vec3 c) { vec3 v = abs(c); return sign(c) * mix(pow((v + 0.055) / 1.055, vec3(2.4)), v / 12.92, vec3(lessThanEqual(v, vec3(0.04045)))); }
vec3 toDisplay(vec3 c) { vec3 v = abs(c); return sign(c) * mix(1.055 * pow(v, vec3(1.0 / 2.4)) - 0.055, v * 12.92, vec3(lessThanEqual(v, vec3(0.0031308)))); }
float luma(vec3 c) { return dot(c, vec3(0.2126, 0.7152, 0.0722)); }
";
        let before = head.matches('\n').count() + first_line.max(1) - 1;
        let (mut code, first) = globals_set(code);
        if own_main {
            static MAIN: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"void\s+main\s*\([^)]*\)\s*\{").expect("main pattern"));
            code = MAIN.replace(&code, |found: &regex::Captures| format!("{} {first}", &found[0])).into_owned();
        } else {
            code += &format!("\nvoid main() {{ {first} finalColor = shade(gl_FragCoord.xy / resolution); }}\n");
        }
        let source = format!("{head}{code}");
        Shader::build(name, &source, pictures, numbers, Kind::Whole, |source| {
            use wgpu::naga::{ShaderStage, front::glsl};
            let module = glsl::Frontend::default().parse(&glsl::Options::from(ShaderStage::Fragment), source).map_err(|errors| {
                let lines: Vec<String> = errors
                    .errors
                    .iter()
                    .map(|error| {
                        let at = error.meta.location(source);
                        let own = source.lines().nth((at.line_number as usize).saturating_sub(1)).unwrap_or("").trim();
                        format!("line {}: {}  ({own})", i64::from(at.line_number) - before as i64, error.kind)
                    })
                    .collect();
                anyhow!("The shader {name} did not compile:\n{}", lines.join("\n"))
            })?;
            Ok(wgpu::ShaderSource::Naga(std::borrow::Cow::Owned(module)))
        })
    }

    /// A WGSL shader (see `Shader`).
    pub fn wgsl(name: &str, code: &str, pictures: &[&str], numbers: &[(&str, &str)]) -> Result<Shader> {
        let source = format!(
            "{}{code}\n@fragment fn main_(@builtin(position) at: vec4f) -> @location(0) vec4f {{ return shade(at.xy / n.resolution); }}\n",
            wgsl_head(pictures, numbers)
        );
        Shader::build(name, &source, pictures, numbers, Kind::Whole, |source| Ok(wgpu::ShaderSource::Wgsl(source.to_string().into())))
    }

    // Build a shader, or answer the one built before.
    fn build(name: &str, source: &str, pictures: &[&str], numbers: &[(&str, &str)], kind: Kind, module: impl FnOnce(&str) -> Result<wgpu::ShaderSource<'static>>) -> Result<Shader> {
        let key = format!("{kind:?}{source}");
        if let Some(known) = SHADERS.lock().unwrap_or_else(PoisonError::into_inner).get(&key) {
            return Ok(known.clone());
        }
        let gpu = gpu()?;
        let module = module(source)?;
        // Where each number goes: the size first, then as GLSL's std140 and WGSL's uniform rules place them.
        let (mut at, mut placed) = (2usize, Vec::new());
        for (number, kind) in numbers {
            let (count, align) = match *kind {
                "float" | "int" | "bool" => (1, 1),
                "vec2" | "ivec2" => (2, 2),
                "vec3" => (3, 4),
                "vec4" => (4, 4),
                other => bail!("The shader {name} has a number of type {other} ({number}). Use float, vec2, vec3, vec4, int, ivec2 or bool."),
            };
            at = at.next_multiple_of(align);
            placed.push(Number { name: number.to_string(), kind: kind.to_string(), at, count });
            at += count;
        }
        let entry = |binding: u32, ty| wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::VERTEX_FRAGMENT, ty, count: None };
        let mut entries = vec![
            entry(0, wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None }),
            entry(1, wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering)),
        ];
        let picture = wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false };
        entries.extend((0..pictures.len()).map(|n| entry(n as u32 + 2, picture)));
        // What the chip's compiler says about a shader is an error here, not later.
        let mistakes = gpu.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let layout = gpu.device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some(name), entries: &entries });
        let module = gpu.device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some(name), source: module });
        let blend = match kind {
            Kind::Whole => None,
            Kind::Sprites(Mix::Over) => Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
            Kind::Sprites(Mix::Light) => Some(ADD_LIGHT),
        };
        let (vertex, topology) = if kind == Kind::Whole { (&gpu.cover, wgpu::PrimitiveTopology::TriangleList) } else { (&module, wgpu::PrimitiveTopology::TriangleStrip) };
        let pipeline = gpu.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(name),
            layout: Some(&gpu.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some(name), bind_group_layouts: &[Some(&layout)], immediate_size: 0 })),
            vertex: wgpu::VertexState { module: vertex, entry_point: None, compilation_options: Default::default(), buffers: &[] },
            primitive: wgpu::PrimitiveState { topology, ..Default::default() },
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState { module: &module, entry_point: None, compilation_options: Default::default(), targets: &[Some(wgpu::ColorTargetState { format: LIGHT, blend, write_mask: Default::default() })] }),
            multiview_mask: None,
            cache: None,
        });
        if let Some(mistake) = pollster::block_on(mistakes.pop()) {
            bail!("The shader {name} did not compile:\n{mistake}");
        }
        let built = Built { name: name.to_string(), pipeline, layout, pictures: pictures.iter().map(|p| p.to_string()).collect(), numbers: placed, size: at.next_multiple_of(4) };
        let shader = Shader { held: Arc::new(built) };
        SHADERS.lock().unwrap_or_else(PoisonError::into_inner).insert(key, shader.clone());
        Ok(shader)
    }

    /// Draw a picture of this size. pictures: in the order they were named. numbers: every one the shader names (a bool
    /// is 0 or 1), in any order.
    pub fn draw(&self, width: u32, height: u32, pictures: &[&Picture], numbers: &[(&str, &[f32])]) -> Result<Picture> {
        let gpu = gpu()?;
        let picture = Picture::blank(width, height, 1)?;
        self.send(gpu, &picture, Some([0.0; 4]), pictures, numbers, 0..3, 0..1)?;
        Ok(picture)
    }

    #[allow(clippy::too_many_arguments)]
    fn send(&self, gpu: &Gpu, into: &Picture, clear: Option<[f32; 4]>, pictures: &[&Picture], numbers: &[(&str, &[f32])], corners: std::ops::Range<u32>, copies: std::ops::Range<u32>) -> Result<()> {
        let built = &self.held;
        if pictures.len() != built.pictures.len() {
            bail!("The shader {} takes {} pictures ({}), got {}.", built.name, built.pictures.len(), built.pictures.join(", "), pictures.len());
        }
        let mut words = vec![0u32; built.size];
        words[0] = (into.width as f32).to_bits();
        words[1] = (into.height as f32).to_bits();
        for number in &built.numbers {
            let Some((_, values)) = numbers.iter().find(|(name, _)| *name == number.name) else { bail!("The shader {} was not given its {}.", built.name, number.name) };
            if values.len() != number.count {
                bail!("{} of the shader {} is a {}: {} numbers, not {}.", number.name, built.name, number.kind, number.count, values.len());
            }
            for (n, value) in values.iter().enumerate() {
                words[number.at + n] = if matches!(number.kind.as_str(), "int" | "ivec2" | "bool") { value.round() as i32 as u32 } else { value.to_bits() };
            }
        }
        let views: Vec<&wgpu::TextureView> = pictures.iter().map(|p| p.view()).collect();
        let mut work = gpu.device.create_command_encoder(&Default::default());
        self.record(gpu, &mut work, &into.held.target, clear, &views, &words, corners, copies);
        gpu.queue.submit([work.finish()]);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn record(&self, gpu: &Gpu, work: &mut wgpu::CommandEncoder, into: &wgpu::TextureView, clear: Option<[f32; 4]>, pictures: &[&wgpu::TextureView], words: &[u32], corners: std::ops::Range<u32>, copies: std::ops::Range<u32>) {
        let numbers = number_buffer(gpu, words);
        let mut entries = vec![wgpu::BindGroupEntry { binding: 0, resource: numbers.as_entire_binding() }, wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&gpu.smooth) }];
        entries.extend(pictures.iter().enumerate().map(|(n, view)| wgpu::BindGroupEntry { binding: n as u32 + 2, resource: wgpu::BindingResource::TextureView(view) }));
        let inputs = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &self.held.layout, entries: &entries });
        let mut pass = pass(work, into, clear);
        pass.set_pipeline(&self.held.pipeline);
        pass.set_bind_group(0, &inputs, &[]);
        pass.draw(corners, copies);
    }
}

// Light added; where the picture is see-through, the brightest colour is how solid the light is.
const ADD_LIGHT: wgpu::BlendState = wgpu::BlendState {
    color: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Add },
    alpha: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha, operation: wgpu::BlendOperation::Add },
};

// The start of every WGSL shader: its inputs by name, the curves, and `see` to read a picture.
fn wgsl_head(pictures: &[&str], numbers: &[(&str, &str)]) -> String {
    let mut head = String::from("struct Numbers {\n  resolution: vec2f,\n");
    for (number, kind) in numbers {
        let kind = match *kind {
            "float" => "f32",
            "int" | "bool" => "i32",
            "vec2" => "vec2f",
            "ivec2" => "vec2i",
            "vec3" => "vec3f",
            _ => "vec4f",
        };
        head += &format!("  {number}: {kind},\n");
    }
    head += "}\n@group(0) @binding(0) var<uniform> n: Numbers;\n@group(0) @binding(1) var smooth_: sampler;\n";
    for (at, picture) in pictures.iter().enumerate() {
        head += &format!("@group(0) @binding({}) var {picture}: texture_2d<f32>;\n", at + 2);
    }
    head + CURVES + "fn see(picture: texture_2d<f32>, uv: vec2f) -> vec4f { return textureSampleLevel(picture, smooth_, uv, 0.0); }\n"
}

/// Many small shapes on a picture, each drawn by the chip on its own (particles, sparks, flakes): thousands are cheap,
/// because only the pixels they touch are worked on. WGSL with two functions:
/// `fn sprite(i: u32) -> Sprite`: where shape number i is now: `at` its middle in pixels, `x` and `y` from there to its
/// right and lower edge in pixels (turn or stretch it with these), `colour` and `more` for `paint`.
/// `fn paint(p: vec2f, s: Sprite) -> vec4f`: its light (premultiplied) at p, -1..1 from edge to edge.
/// Numbers and pictures as in a WGSL `Shader`.
#[derive(Clone)]
pub struct Sprites(Shader);

impl Sprites {
    pub fn wgsl(name: &str, code: &str, mix: Mix, pictures: &[&str], numbers: &[(&str, &str)]) -> Result<Sprites> {
        let source = format!("{}{SPRITES}{code}", wgsl_head(pictures, numbers));
        Ok(Sprites(Shader::build(name, &source, pictures, numbers, Kind::Sprites(mix), |source| Ok(wgpu::ShaderSource::Wgsl(source.to_string().into())))?))
    }

    /// Draw `count` of them onto a picture, number 0 first (put far ones first).
    pub fn draw(&self, onto: Picture, count: u32, pictures: &[&Picture], numbers: &[(&str, &[f32])]) -> Result<Picture> {
        let gpu = gpu()?;
        let onto = onto.into_target()?;
        if count > 0 {
            self.0.send(gpu, &onto, None, pictures, numbers, 0..4, 0..count)?;
        }
        Ok(onto)
    }
}

const SPRITES: &str = "
struct Sprite { at: vec2f, x: vec2f, y: vec2f, colour: vec4f, more: vec4f }
struct Corner_ {
  @builtin(position) place: vec4f,
  @location(0) p: vec2f,
  @location(1) @interpolate(flat, either) at: vec2f,
  @location(2) @interpolate(flat, either) axes: vec4f,
  @location(3) @interpolate(flat, either) colour: vec4f,
  @location(4) @interpolate(flat, either) more: vec4f,
}
@vertex fn corner_(@builtin(vertex_index) i: u32, @builtin(instance_index) number: u32) -> Corner_ {
  let s = sprite(number);
  let p = vec2f(f32(i & 1u), f32(i >> 1u)) * 2.0 - 1.0;
  let at = (s.at + s.x * p.x + s.y * p.y) / n.resolution;
  return Corner_(vec4f(at.x * 2.0 - 1.0, 1.0 - at.y * 2.0, 0.0, 1.0), p, s.at, vec4f(s.x, s.y), s.colour, s.more);
}
@fragment fn paint_(c: Corner_) -> @location(0) vec4f { return paint(c.p, Sprite(c.at, c.axes.xy, c.axes.zw, c.colour, c.more)); }
";

// The shaders this file uses itself.
struct Own {
    name: &'static str,
    code: &'static str,
    pictures: &'static [&'static str],
    numbers: &'static [(&'static str, &'static str)],
}

impl Own {
    fn shader(&self) -> Result<Shader> {
        Shader::wgsl(self.name, self.code, self.pictures, self.numbers)
    }

    fn draw(&self, width: u32, height: u32, pictures: &[&Picture], numbers: &[(&str, &[f32])]) -> Result<Picture> {
        self.shader()?.draw(width, height, pictures, numbers)
    }
}

// Half the size: the average of the pixels under each new one.
const HALVE: Own = Own {
    name: "halve",
    pictures: &["source"],
    numbers: &[],
    code: "fn shade(uv: vec2f) -> vec4f {
  let q = 0.25 / n.resolution;
  return (see(source, uv + vec2f(-q.x, -q.y)) + see(source, uv + vec2f(q.x, -q.y)) + see(source, uv + vec2f(-q.x, q.y)) + see(source, uv + q)) * 0.25;
}",
};

const GROW: Own = Own { name: "grow", pictures: &["source"], numbers: &[], code: "fn shade(uv: vec2f) -> vec4f { return see(source, uv); }" };

// One direction of a Gaussian blur. Each reading lies between two pixels, so it takes both at once.
const BLUR: Own = Own {
    name: "blur",
    pictures: &["source"],
    numbers: &[("step", "vec2"), ("sigma", "float")],
    code: "fn shade(uv: vec2f) -> vec4f {
  if (n.sigma < 0.05) { return see(source, uv); }
  var sum = see(source, uv);
  var total = 1.0;
  let k = -0.5 / (n.sigma * n.sigma);
  for (var i = 1.0; i <= ceil(n.sigma * 3.0); i += 2.0) {
    let a = exp(k * i * i);
    let b = exp(k * (i + 1.0) * (i + 1.0));
    let offset = n.step * (i + b / (a + b)) / n.resolution;
    sum += (see(source, uv + offset) + see(source, uv - offset)) * (a + b);
    total += 2.0 * (a + b);
  }
  return sum / total;
}",
};

// One direction of a resize: Catmull-Rom, wide enough to take in every pixel that lands on the new one.
const RESIZE: Own = Own {
    name: "resize",
    pictures: &["source"],
    numbers: &[("step", "vec2")],
    code: "fn cubic(x: f32) -> f32 {
  let v = abs(x);
  if (v < 1.0) { return (1.5 * v - 2.5) * v * v + 1.0; }
  if (v < 2.0) { return ((-0.5 * v + 2.5) * v - 4.0) * v + 2.0; }
  return 0.0;
}
fn shade(uv: vec2f) -> vec4f {
  let size = vec2f(textureDimensions(source));
  let step = vec2i(n.step);
  let wide = max(dot(size / n.resolution, n.step), 1.0);
  let place = uv * size - 0.5;
  let middle = dot(place, n.step);
  let other = vec2i(round(place)) * (vec2i(1) - step);
  var sum = vec4f(0.0);
  var total = 0.0;
  for (var i = i32(ceil(middle - 2.0 * wide)); i <= i32(floor(middle + 2.0 * wide)); i++) {
    let w = cubic((f32(i) - middle) / wide);
    sum += textureLoad(source, clamp(other + step * i, vec2i(0), vec2i(size) - 1), 0) * w;
    total += w;
  }
  let c = sum / total;
  return vec4f(c.rgb, clamp(c.a, 0.0, 1.0));
}",
};

// ---------- Composing ----------

/// How a layer mixes with what is under it. Normal and Add work in light; the others on display values, where
/// designers know them from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Blend {
    Normal,
    Add,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
    ColorDodge,
    ColorBurn,
    HardLight,
    SoftLight,
    Difference,
    Exclusion,
    Hue,
    Saturation,
    Color,
    Luminosity,
    /// Normal, but mixed on display values as design tools do, so a type's thin strokes, a soft shadow and a box at 60%
    /// look as they were drawn. For drawn things: text, logos (not in a movie.json: joEdit chooses it).
    Drawn,
}

impl Blend {
    /// Every blend mode by its name in a movie.json.
    pub const NAMES: &[(&str, Blend)] = &[
        ("normal", Blend::Normal),
        ("add", Blend::Add),
        ("multiply", Blend::Multiply),
        ("screen", Blend::Screen),
        ("overlay", Blend::Overlay),
        ("darken", Blend::Darken),
        ("lighten", Blend::Lighten),
        ("color-dodge", Blend::ColorDodge),
        ("color-burn", Blend::ColorBurn),
        ("hard-light", Blend::HardLight),
        ("soft-light", Blend::SoftLight),
        ("difference", Blend::Difference),
        ("exclusion", Blend::Exclusion),
        ("hue", Blend::Hue),
        ("saturation", Blend::Saturation),
        ("color", Blend::Color),
        ("luminosity", Blend::Luminosity),
    ];

    pub fn named(name: &str) -> Option<Blend> {
        Blend::NAMES.iter().find(|(known, _)| *known == name).map(|(_, blend)| *blend)
    }
}

/// Where a layer lies: how its corners map to pixels of the canvas (a 3x3 matrix, so perspective works too).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    /// Rows. (u, v, 1), 0..1 across the layer, becomes (x·w, y·w, w) in pixels.
    pub matrix: [[f32; 3]; 3],
}

impl Place {
    /// An upright rectangle, in pixels from the top left.
    pub fn rect(x: f32, y: f32, width: f32, height: f32) -> Place {
        Place { matrix: [[width, 0.0, x], [0.0, height, y], [0.0, 0.0, 1.0]] }
    }

    /// Around its middle, turned clockwise.
    pub fn around(x: f32, y: f32, width: f32, height: f32, degrees: f32) -> Place {
        let (sin, cos) = degrees.to_radians().sin_cos();
        let (a, b, c, d) = (cos * width, -sin * height, sin * width, cos * height);
        Place { matrix: [[a, b, x - (a + b) / 2.0], [c, d, y - (c + d) / 2.0], [0.0, 0.0, 1.0]] }
    }

    /// Pinned by its corners: top left, top right, bottom right, bottom left. With perspective (a screen in a shot).
    pub fn corners([a, b, c, d]: [[f32; 2]; 4]) -> Place {
        // Heckbert's square to quadrilateral.
        let (dx1, dy1, dx2, dy2) = (b[0] - c[0], b[1] - c[1], d[0] - c[0], d[1] - c[1]);
        let (sx, sy) = (a[0] - b[0] + c[0] - d[0], a[1] - b[1] + c[1] - d[1]);
        let whole = dx1 * dy2 - dx2 * dy1;
        let whole = if whole.abs() < 1e-9 { 1e-9 } else { whole };
        let (g, h) = ((sx * dy2 - dx2 * sy) / whole, (dx1 * sy - sx * dy1) / whole);
        Place { matrix: [[b[0] - a[0] + g * b[0], d[0] - a[0] + h * d[0], a[0]], [b[1] - a[1] + g * b[1], d[1] - a[1] + h * d[1], a[1]], [g, h, 1.0]] }
    }

    /// Where a point of the layer (0..1 across it) lands on the canvas, in pixels.
    pub fn at(&self, u: f32, v: f32) -> [f32; 2] {
        let [x, y, w] = self.matrix.map(|row| row[0] * u + row[1] * v + row[2]);
        [x / w, y / w]
    }
}

/// Shows only part of a layer: another picture's alpha or brightness.
#[derive(Clone, Copy)]
pub struct Mask<'a> {
    pub picture: &'a Picture,
    /// Use its brightness instead of its alpha.
    pub bright: bool,
    /// Show what it hides instead.
    pub inverted: bool,
    /// It lies over the whole canvas and stays there; else over the layer, and moves with it.
    pub canvas: bool,
}

/// A picture on the canvas.
#[derive(Clone)]
pub struct Layer<'a> {
    pub picture: &'a Picture,
    /// Where it is. Several places (at most 64), evenly through the time the shutter is open, make motion blur.
    pub places: Vec<Place>,
    /// The part of the picture that shows: x, y, width, height, 0..1.
    pub crop: [f32; 4],
    pub opacity: f32,
    pub blend: Blend,
    pub mask: Option<Mask<'a>>,
}

impl<'a> Layer<'a> {
    pub fn new(picture: &'a Picture, place: Place) -> Layer<'a> {
        Layer { picture, places: vec![place], crop: [0.0, 0.0, 1.0, 1.0], opacity: 1.0, blend: Blend::Normal, mask: None }
    }
}

/// Layers on top of a picture, the first one lowest. Edges are smooth, small copies do not shimmer. `under` sets the
/// size: start from the footage, `Picture::filled`, or see-through (`Picture::filled(w, h, [0.0; 4])`).
pub fn compose(under: Picture, layers: &[Layer]) -> Result<Picture> {
    let gpu = gpu()?;
    let mut canvas = under.into_target()?;
    let (width, height) = (canvas.width, canvas.height);
    let seen: Vec<&Layer> = layers.iter().filter(|layer| layer.opacity > 0.0 && !layer.places.is_empty()).collect();
    // A layer with motion blur or a blend mode of its own is drawn alone first.
    let mut ready: Vec<(Picture, Option<&Layer>, Blend)> = Vec::new();
    for layer in &seen {
        if layer.places.len() > 1 || !matches!(layer.blend, Blend::Normal | Blend::Add) {
            let alone = Picture::blank(width, height, 1)?;
            let layers = [(layer.picture.clone(), Some(*layer), if layer.places.len() > 1 { None } else { Some(Blend::Normal) })];
            draw_layers(gpu, &alone, Some([0.0; 4]), &layers)?;
            ready.push((alone, None, layer.blend));
        } else {
            ready.push((layer.picture.clone(), Some(*layer), layer.blend));
        }
    }
    let mut at = 0;
    while at < ready.len() {
        // As many as can be drawn in one go.
        let run = ready[at..].iter().take_while(|(_, _, blend)| matches!(blend, Blend::Normal | Blend::Add)).count();
        if run > 0 {
            let layers: Vec<_> = ready[at..at + run].iter().map(|(picture, layer, blend)| (picture.clone(), *layer, Some(*blend))).collect();
            draw_layers(gpu, &canvas, None, &layers)?;
            at += run;
            continue;
        }
        let (picture, _, blend) = &ready[at];
        canvas = BLEND.draw(width, height, &[&canvas, picture], &[("mode", &[*blend as u32 as f32])])?;
        at += 1;
    }
    Ok(canvas)
}

// Draw layers into a picture in one pass. Without a layer: a picture of the canvas's own size, as it is. Without a
// blend: all places of the layer, added up to one (motion blur).
fn draw_layers(gpu: &'static Gpu, into: &Picture, clear: Option<[f32; 4]>, layers: &[(Picture, Option<&Layer>, Option<Blend>)]) -> Result<()> {
    let pipelines = layer_pipelines(gpu);
    let whole = Place::rect(0.0, 0.0, into.width as f32, into.height as f32);
    let mut draws = Vec::new();
    for (picture, layer, blend) in layers {
        let plain = [whole];
        let places: &[Place] = layer.map_or(&plain, |layer| &layer.places[..layer.places.len().min(64)]);
        let crop = layer.map_or([0.0, 0.0, 1.0, 1.0], |layer| layer.crop);
        // Drawn much smaller than it is: with smaller copies of itself.
        let shrinks = places.iter().any(|place| {
            let side = |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).hypot(a[1] - b[1]);
            side(place.at(0.0, 0.0), place.at(1.0, 0.0)) < 0.8 * crop[2] * picture.width as f32 || side(place.at(0.0, 0.0), place.at(0.0, 1.0)) < 0.8 * crop[3] * picture.height as f32
        });
        let picture = if shrinks { picture.with_mips()? } else { picture.clone() };
        let mask = layer.and_then(|layer| layer.mask);
        let flag = |on: bool| f32::from(u8::from(on));
        let mut numbers = vec![into.width as f32, into.height as f32, layer.map_or(1.0, |layer| layer.opacity) / if blend.is_none() { places.len() as f32 } else { 1.0 }, 0.0];
        numbers.extend(crop);
        numbers.extend(mask.map_or([0.0; 4], |mask| [1.0, flag(mask.bright), flag(mask.inverted), flag(mask.canvas)]));
        // The matrices, column by column (each column fills 4 numbers).
        for place in places {
            for column in 0..3 {
                numbers.extend([place.matrix[0][column], place.matrix[1][column], place.matrix[2][column], 0.0]);
            }
        }
        use wgpu::util::DeviceExt;
        let numbers = gpu.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(&numbers), usage: wgpu::BufferUsages::STORAGE });
        let inputs = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipelines.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: numbers.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&gpu.sharp) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(picture.view()) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(mask.map_or(picture.view(), |mask| mask.picture.view())) },
            ],
        });
        let pipeline = match blend {
            Some(Blend::Add) => &pipelines.add,
            Some(_) => &pipelines.normal,
            None => &pipelines.sum,
        };
        draws.push((pipeline, inputs, places.len() as u32));
    }
    let mut work = gpu.device.create_command_encoder(&Default::default());
    {
        let mut pass = pass(&mut work, &into.held.target, clear);
        for (pipeline, inputs, places) in &draws {
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, inputs, &[]);
            pass.draw(0..4, 0..*places);
        }
    }
    gpu.queue.submit([work.finish()]);
    Ok(())
}

struct LayerPipelines {
    layout: wgpu::BindGroupLayout,
    normal: wgpu::RenderPipeline,
    add: wgpu::RenderPipeline,
    sum: wgpu::RenderPipeline,
}

fn layer_pipelines(gpu: &'static Gpu) -> &'static LayerPipelines {
    static MADE: OnceLock<LayerPipelines> = OnceLock::new();
    MADE.get_or_init(|| {
        let module = gpu.device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("layer"), source: wgpu::ShaderSource::Wgsl(LAYER.into()) });
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::VERTEX_FRAGMENT, ty, count: None };
        let picture = wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false };
        let layout = gpu.device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("layer"),
            entries: &[
                entry(0, wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: true }, has_dynamic_offset: false, min_binding_size: None }),
                entry(1, wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering)),
                entry(2, picture),
                entry(3, picture),
            ],
        });
        let shape = gpu.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("layer"), bind_group_layouts: &[Some(&layout)], immediate_size: 0 });
        let one = wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Add };
        let pipeline = |blend| {
            gpu.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("layer"),
                layout: Some(&shape),
                vertex: wgpu::VertexState { module: &module, entry_point: None, compilation_options: Default::default(), buffers: &[] },
                primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState { module: &module, entry_point: None, compilation_options: Default::default(), targets: &[Some(wgpu::ColorTargetState { format: LIGHT, blend: Some(blend), write_mask: Default::default() })] }),
                multiview_mask: None,
                cache: None,
            })
        };
        let (normal, add, sum) = (pipeline(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING), pipeline(ADD_LIGHT), pipeline(wgpu::BlendState { color: one, alpha: one }));
        LayerPipelines { normal, add, sum, layout }
    })
}

const LAYER: &str = "
struct Info { size: vec2f, opacity: f32, unused: f32, crop: vec4f, masked: f32, bright: f32, inverted: f32, canvas: f32, places: array<mat3x3f> }
@group(0) @binding(0) var<storage, read> info: Info;
@group(0) @binding(1) var smooth_: sampler;
@group(0) @binding(2) var picture: texture_2d<f32>;
@group(0) @binding(3) var mask: texture_2d<f32>;
struct Corner { @builtin(position) place: vec4f, @location(0) uv: vec2f }
@vertex fn corner(@builtin(vertex_index) i: u32, @builtin(instance_index) number: u32) -> Corner {
  let m = info.places[number];
  var uv = vec2f(f32(i & 1u), f32(i >> 1u));
  // A pixel wider all around, for smooth edges.
  let middle = m * vec3f(0.5, 0.5, 1.0);
  let across = m * vec3f(1.0, 0.5, 1.0);
  let down = m * vec3f(0.5, 1.0, 1.0);
  let half_ = vec2f(distance(across.xy / across.z, middle.xy / middle.z), distance(down.xy / down.z, middle.xy / middle.z));
  uv += (uv * 2.0 - 1.0) * 0.5 / max(half_, vec2f(0.01));
  let p = m * vec3f(uv, 1.0);
  return Corner(vec4f(p.x / info.size.x * 2.0 - p.z, p.z - p.y / info.size.y * 2.0, 0.0, p.z), uv);
}
@fragment fn layer(c: Corner) -> @location(0) vec4f {
  let dx = dpdx(c.uv);
  let dy = dpdy(c.uv);
  // How much of the pixel the layer covers.
  let step = max(vec2f(length(vec2f(dx.x, dy.x)), length(vec2f(dx.y, dy.y))), vec2f(1e-9));
  let edge = clamp(min(c.uv, 1.0 - c.uv) / step + 0.5, vec2f(0.0), vec2f(1.0));
  let inside = clamp(c.uv, vec2f(0.0), vec2f(1.0));
  // Stay half a pixel inside the crop, so what was cut off does not show at the edge.
  let half_ = min(0.5 / vec2f(textureDimensions(picture)), info.crop.zw * 0.5);
  let at = clamp(info.crop.xy + inside * info.crop.zw, info.crop.xy + half_, info.crop.xy + info.crop.zw - half_);
  var light = textureSampleGrad(picture, smooth_, at, dx * info.crop.zw, dy * info.crop.zw) * edge.x * edge.y * info.opacity;
  if (info.masked > 0.0) {
    let m = textureSampleLevel(mask, smooth_, select(inside, c.place.xy / info.size, info.canvas > 0.0), 0.0);
    var shows = m.a;
    if (info.bright > 0.0) {
      let y = clamp(dot(m.rgb, vec3f(0.2126, 0.7152, 0.0722)), 0.0, 1.0);
      shows = select(1.055 * pow(y, 1.0 / 2.4) - 0.055, y * 12.92, y <= 0.0031308); // as bright as it looks
    }
    light *= clamp(select(shows, 1.0 - shows, info.inverted > 0.0), 0.0, 1.0);
  }
  return light;
}
";

// The blend modes that look at what is under them (W3C compositing: https://www.w3.org/TR/compositing-1/).
const BLEND: Own = Own {
    name: "blend",
    pictures: &["under", "over"],
    numbers: &[("mode", "float")],
    code: "fn soft(b: f32, s: f32) -> f32 {
  if (s <= 0.5) { return b - (1.0 - 2.0 * s) * b * (1.0 - b); }
  let d = select(sqrt(b), ((16.0 * b - 12.0) * b + 4.0) * b, b <= 0.25);
  return b + (2.0 * s - 1.0) * (d - b);
}
fn grey(c: vec3f) -> f32 { return dot(c, vec3f(0.3, 0.59, 0.11)); }
fn spread(c: vec3f) -> f32 { return max(c.r, max(c.g, c.b)) - min(c.r, min(c.g, c.b)); }
fn withGrey(c: vec3f, l: f32) -> vec3f {
  let v = c + (l - grey(c));
  let k = grey(v);
  let low = min(v.r, min(v.g, v.b));
  let high = max(v.r, max(v.g, v.b));
  if (low < 0.0) { return k + (v - k) * k / max(k - low, 1e-6); }
  if (high > 1.0) { return k + (v - k) * (1.0 - k) / max(high - k, 1e-6); }
  return v;
}
fn withSpread(c: vec3f, s: f32) -> vec3f {
  let low = min(c.r, min(c.g, c.b));
  return (c - low) * s / max(spread(c), 1e-6);
}
fn mode(b: vec3f, s: vec3f) -> vec3f {
  switch (u32(n.mode)) {
    case 2u: { return b * s; }
    case 3u: { return b + s - b * s; }
    case 4u: { return select(1.0 - 2.0 * (1.0 - b) * (1.0 - s), 2.0 * b * s, b <= vec3f(0.5)); }
    case 5u: { return min(b, s); }
    case 6u: { return max(b, s); }
    case 7u: { return select(min(vec3f(1.0), b / max(1.0 - s, vec3f(1e-6))), vec3f(0.0), b <= vec3f(0.0)); }
    case 8u: { return select(1.0 - min(vec3f(1.0), (1.0 - b) / max(s, vec3f(1e-6))), vec3f(1.0), b >= vec3f(1.0)); }
    case 9u: { return select(1.0 - 2.0 * (1.0 - b) * (1.0 - s), 2.0 * b * s, s <= vec3f(0.5)); }
    case 10u: { return vec3f(soft(b.r, s.r), soft(b.g, s.g), soft(b.b, s.b)); }
    case 11u: { return abs(b - s); }
    case 12u: { return b + s - 2.0 * b * s; }
    case 13u: { return withGrey(withSpread(s, spread(b)), grey(b)); }
    case 14u: { return withGrey(withSpread(b, spread(s)), grey(b)); }
    case 15u: { return withGrey(s, grey(b)); }
    case 16u: { return withGrey(b, grey(s)); }
    default: { return s; }
  }
}
fn shade(uv: vec2f) -> vec4f {
  let b = see(under, uv);
  let s = see(over, uv);
  if (s.a <= 0.0) { return b; }
  if (u32(n.mode) == 17u) {
    let alpha = s.a + b.a * (1.0 - s.a);
    let mixed = toDisplay(s.rgb / s.a) * s.a + toDisplay(b.rgb / max(b.a, 1e-6)) * b.a * (1.0 - s.a);
    return vec4f(toLight(mixed / alpha) * alpha, alpha);
  }
  let shown = clamp(toDisplay(b.rgb / max(b.a, 1e-6)), vec3f(0.0), vec3f(1.0));
  let laid = clamp(toDisplay(s.rgb / s.a), vec3f(0.0), vec3f(1.0));
  let both = toLight(mode(shown, laid));
  return vec4f(s.rgb * (1.0 - b.a) + b.rgb * (1.0 - s.a) + both * s.a * b.a, s.a + b.a * (1.0 - s.a));
}",
};

/// Several pictures averaged in light, as film gathers them while the shutter is open: motion blur for a whole frame
/// (draw it at several moments, add each, then finish).
pub struct Average {
    sum: Option<Picture>,
    weight: f32,
}

impl Average {
    pub fn new() -> Average {
        Average { sum: None, weight: 0.0 }
    }

    pub fn add(&mut self, picture: &Picture, weight: f32) -> Result<()> {
        let sum = match self.sum.take() {
            None => SCALE.draw(picture.width, picture.height, &[picture], &[("by", &[weight])])?,
            Some(sum) => ADD.draw(sum.width, sum.height, &[&sum, picture], &[("by", &[weight])])?,
        };
        self.sum = Some(sum);
        self.weight += weight;
        Ok(())
    }

    pub fn finish(self) -> Result<Picture> {
        let sum = self.sum.context("Nothing was added to average.")?;
        SCALE.draw(sum.width, sum.height, &[&sum], &[("by", &[1.0 / self.weight])])
    }
}

impl Default for Average {
    fn default() -> Average {
        Average::new()
    }
}

const SCALE: Own = Own { name: "scale", pictures: &["source"], numbers: &[("by", "float")], code: "fn shade(uv: vec2f) -> vec4f { return see(source, uv) * n.by; }" };
const ADD: Own = Own { name: "add", pictures: &["sum", "source"], numbers: &[("by", "float")], code: "fn shade(uv: vec2f) -> vec4f { return see(sum, uv) + see(source, uv) * n.by; }" };
