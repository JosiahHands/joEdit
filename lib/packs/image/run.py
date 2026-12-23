# Pictures: made from a description, kept consistent with reference pictures, edited by instruction, shaped by a depth
# map, and enlarged with restored detail.
# Usage: python run.py <out.png> --prompt "..." [--ref a.png ...] [--edit photo.png] [--depth map.png]
#                      [--width 1024] [--height 1024] [--steps N] [--seed N] [--model klein|z-image]
#        python run.py <out.png> --upscale small.png --width 2688 --height 1536
#   klein    FLUX.2 [klein] 4B: makes, edits, follows references and depth maps. 4 steps. Installed by default.
#   z-image  Z-Image-Turbo: text to picture only, candid photographs. 9 steps. `install image --extra z-image`.
#   upscale  SeedVR2 3B, on Apple Silicon only. `install image --extra upscale`.
# Prints one line of JSON: {"seed", "width", "height", "model", "engine", "seconds", "ramGb"}, plus "vramGb" (peak GPU memory).
# Runs as a joEdit worker too (see ../joedit_pack.py): one model stays loaded between pictures.
import argparse
import gc
import os
import platform
import random
import shutil
import sys
import tempfile
import time

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
import joedit_pack

APPLE = sys.platform == "darwin" and platform.machine() == "arm64"
HOME = os.environ.get("HF_HOME", "")  # .packs/image/models

# Each model: the repo, its pinned revision, and the files to leave out or to take ("" = all).
if APPLE:
    MODELS = {
        "klein": ("mflux-community/flux2-klein-4b-mflux-q4", "794cd159538149ad9830848508c31f0ea7088e58", {}),
        "z-image": ("mflux-community/z-image-turbo-mflux-q4", "f427e257d8e6ffa03edd4d9ac554a05809da456c", {}),
        "upscale": ("numz/SeedVR2_comfyUI", "09ced71023636e9bc8cdf9cdecfb2625d1e691e8",
                    {"allow_patterns": ["ema_vae_fp16.safetensors", "seedvr2_ema_3b_fp16.safetensors"]}),
    }
else:
    MODELS = {
        "klein": ("black-forest-labs/FLUX.2-klein-4B", "e7b7dc27f91deacad38e78976d1f2b499d76a294",
                  {"ignore_patterns": ["flux-2-klein-4b.safetensors", "*.jpg", "*.png"]}),  # the same weights a second time
        "z-image": ("Tongyi-MAI/Z-Image-Turbo", "f332072aa78be7aecdf3ee76d5c247082da564a6", {"ignore_patterns": ["assets/*"]}),
    }
STEPS = {"klein": 4, "z-image": 9}

# The most pixels drawn at once. Bigger pictures are drawn at this size (joEdit then enlarges them).
MOST_PIXELS = 1920 * 1088
# The most pixels restored at once (4K).
MOST_UPSCALED = 3840 * 2160
# References are shrunk to this many pixels: enough to keep a face, a product or a place, small enough that the
# camera is free to move (a full-size picture of a place pins every shot to its framing), and quicker.
REFERENCE_PIXELS = 704 * 704
# The picture being edited, and a depth map, keep more: their framing is the point.
FRAMING_PIXELS = 1024 * 1024

parser = argparse.ArgumentParser()
parser.add_argument("output")
parser.add_argument("--prompt", default="")
parser.add_argument("--ref", action="append", default=[])
parser.add_argument("--edit", default="")
parser.add_argument("--depth", default="")
parser.add_argument("--upscale", default="")
parser.add_argument("--width", type=int, default=1024)
parser.add_argument("--height", type=int, default=1024)
parser.add_argument("--steps", type=int, default=0)  # 0 = the model's own
parser.add_argument("--seed", type=int, default=-1)
parser.add_argument("--model", default="klein", choices=["klein", "z-image"])


# ---------- The models on disk ----------


def ready_file(name):
    """Written when a model has been downloaded whole; holds its revision (picture.rs looks for it too)."""
    return os.path.join(HOME, f"{name}.ready")


def model_folder(name):
    from huggingface_hub import snapshot_download

    if name not in MODELS:
        raise SystemExit(f'The "{name}" model runs on Apple Silicon only.')
    if not os.path.exists(ready_file(name)):
        extra = "" if name == "klein" else f" --extra {name}"
        raise SystemExit(f'The "{name}" picture model is not installed. Run: joedit install image{extra}')
    repo, revision, files = MODELS[name]
    return snapshot_download(repo, revision=revision, local_files_only=True, **files)


# `joedit install image` runs this once to add klein; JOEDIT_EXTRA (from `install image --extra z-image,upscale`) adds
# the others. After that every run is offline.
def download():
    from huggingface_hub import snapshot_download

    extra = [name.strip() for name in os.environ.get("JOEDIT_EXTRA", "").split(",") if name.strip()]
    for name in extra:
        if name not in MODELS:
            raise SystemExit(f"Unknown picture model {name}. Models here: {', '.join(MODELS)}")
    for name in dict.fromkeys(["klein", *extra]):
        repo, revision, files = MODELS[name]
        snapshot_download(repo, revision=revision, **files)
        with open(ready_file(name), "w") as file:
            file.write(revision)
    # joEdit 3's Mac model, replaced by klein and the Apache-2.0 copy of Z-Image.
    shutil.rmtree(os.path.join(HOME, "hub", "models--filipstrand--Z-Image-Turbo-mflux-4bit"), ignore_errors=True)
    return {"downloaded": list(dict.fromkeys(["klein", *extra]))}


# ---------- Loading ----------


def load():
    return {"name": None, "model": None}  # use_model loads what a job asks for


def use_model(models, name, progress):
    """Have this model loaded, letting go of the one before it (two never share the memory). Answers the seconds it took."""
    if models["name"] == name:
        return 0.0
    folder = model_folder(name)
    progress(phase="loading the model")
    started = time.time()
    models.update(name=None, model=None)
    gc.collect()
    models["model"] = (load_mflux if APPLE else load_diffusers)(name, folder)
    models["name"] = name
    return round(time.time() - started, 1)


def load_mflux(name, folder):
    """Apple Silicon: MLX through mflux, with ready-made 4-bit models (small, fast)."""
    import mlx.core as mx

    mx.clear_cache()
    mx.set_cache_limit(1000**3)  # MLX keeps freed memory for reuse; without a limit that grows to many GB
    if name == "klein":
        from mflux.models.flux2.variants import Flux2KleinEdit

        model = Flux2KleinEdit(model_path=folder)
    elif name == "z-image":
        from mflux.models.common.config.model_config import ModelConfig
        from mflux.models.z_image.variants.z_image import ZImage

        model = ZImage(model_path=folder, model_config=ModelConfig.z_image_turbo())
    else:
        from mflux.models.common.vae.tiling_config import TilingConfig
        from mflux.models.seedvr2.variants.upscale.seedvr2 import SeedVR2

        model = SeedVR2(model_path=folder, quantize=8)
        model.tiling_config = TilingConfig()
    model.report = StepReport()
    model.callbacks.register(model.report)  # mflux calls it at every step of the drawing
    return model


def load_diffusers(name, folder, device=None):
    """NVIDIA (or the CPU, slowly): PyTorch through diffusers. Cards of 20 GB and more hold the models at full precision."""
    import torch
    from diffusers import Flux2KleinPipeline, PipelineQuantizationConfig, ZImagePipeline

    pipeline = {"klein": Flux2KleinPipeline, "z-image": ZImagePipeline}[name]
    device = device or ("cuda" if torch.cuda.is_available() else "cpu")
    if device == "cpu" or (device == "cuda" and torch.cuda.get_device_properties(0).total_memory >= 20 * 1024**3):
        return pipeline.from_pretrained(folder, torch_dtype=torch.bfloat16).to(device)
    # Smaller cards (8 GB and up): 4-bit weights, as on a Mac, and only the part at work (reading the prompt, drawing,
    # developing the picture) on the GPU. The rest waits in RAM, about 5 GB of it.
    # Made from the full model (15 GB to read) the first time, then kept beside it: later starts read only that.
    small = os.path.join(HOME, f"{name}-4bit-{MODELS[name][1][:8]}")
    if os.path.exists(small):
        pipe = pipeline.from_pretrained(small, torch_dtype=torch.bfloat16)
    else:
        bits = PipelineQuantizationConfig(
            quant_backend="bitsandbytes_4bit", components_to_quantize=["transformer", "text_encoder"],
            quant_kwargs={"load_in_4bit": True, "bnb_4bit_quant_type": "nf4", "bnb_4bit_compute_dtype": torch.bfloat16},
        )
        pipe = pipeline.from_pretrained(folder, quantization_config=bits, torch_dtype=torch.bfloat16)
        part = f"{small}.part"  # (it gets its real name when whole)
        shutil.rmtree(part, ignore_errors=True)
        try:
            pipe.save_pretrained(part)
            os.replace(part, small)
        except OSError as error:  # a full disk is no reason to stop: the next start makes it again
            print(f"The 4-bit copy was not kept: {error}", file=sys.stderr)
            shutil.rmtree(part, ignore_errors=True)
    pipe.enable_model_cpu_offload(device=device)
    pipe.vae.enable_tiling()
    return pipe


class StepReport:
    """An mflux in-loop callback: reports each step to joEdit's progress, which also stops the job when it is cancelled
    (progress raises Cancelled, so the drawing ends at its next step)."""

    def __init__(self):
        self.progress, self.total, self.done = None, 0, 0

    def start(self, progress, total):
        self.progress, self.total, self.done = progress, total, 0

    def call_in_loop(self, t, seed, prompt, latents, config, time_steps):
        if self.progress:
            self.done += 1
            self.progress(self.done, self.total)


# ---------- One picture ----------


def model_size(width, height):
    """The size the model draws at: blocks of 16 pixels, at least 256 on the short side and at most MOST_PIXELS in all
    (give or take the last block). The shape stays the same, so joEdit only resizes and trims it to the exact size asked
    for; a strip too long for both is made shorter, and joEdit trims more."""
    longest = MOST_PIXELS / 256**2  # how many times the short side the long one can be
    width, height = min(width, height * longest), min(height, width * longest)
    scale = max(1.0, 256 / min(width, height))
    scale = min(scale, (MOST_PIXELS / (width * height)) ** 0.5)
    return [-(-round(side * scale) // 16) * 16 for side in (width, height)]


def fitted(path, pixels):
    """A picture as RGB (see-through parts on white) with at most this many pixels."""
    from PIL import Image

    picture = Image.open(path).convert("RGBA")
    picture = Image.alpha_composite(Image.new("RGBA", picture.size, "white"), picture).convert("RGB")
    scale = min(1.0, (pixels / (picture.width * picture.height)) ** 0.5)
    if scale == 1.0 and min(picture.size) >= 64:
        return picture
    scale = max(scale, 64 / min(picture.size))
    return picture.resize((round(picture.width * scale), round(picture.height * scale)), Image.LANCZOS)


def make(models, args, progress):
    seed = args.seed if args.seed >= 0 else random.randint(0, 2**31 - 1)
    if args.upscale:
        return upscale(models, args, seed, progress)
    # The pictures klein looks at, in the order the prompt counts them: the one being edited, the references, the depth map.
    pictures = [fitted(args.edit, FRAMING_PIXELS)] if args.edit else []
    pictures += [fitted(path, REFERENCE_PIXELS) for path in args.ref]
    prompt = args.prompt
    if args.depth:
        pictures.append(fitted(args.depth, FRAMING_PIXELS))
        prompt += (f" Image {len(pictures)} is a depth map (near is white, far is black): "
                   "the picture has exactly its composition, perspective and shapes.")
    if pictures and args.model != "klein":
        raise SystemExit("Only klein can use references, a depth map or a picture to edit. Leave --model out.")
    loading = use_model(models, args.model, progress)
    width, height = model_size(args.width, args.height)
    steps = args.steps or STEPS[args.model]
    progress(phase="drawing")
    draw = draw_mflux if APPLE else draw_diffusers
    draw(models["model"], args.model, prompt, pictures, width, height, steps, seed, progress).save(args.output)
    return {"seed": seed, "width": width, "height": height, "steps": steps, "model": args.model,
            "engine": "mflux" if APPLE else "diffusers", "loadSeconds": loading}


def upscale(models, args, seed, progress):
    """The picture restored at a bigger size (SeedVR2: one step, faithful to what is there)."""
    loading = use_model(models, "upscale", progress)
    scale = min(1.0, (MOST_UPSCALED / (args.width * args.height)) ** 0.5)
    progress(phase="restoring")
    model = models["model"]
    model.report.start(progress, 1)
    try:
        picture = model.generate_image(seed=seed, image_path=args.upscale, resolution=round(min(args.width, args.height) * scale)).image
    finally:
        model.report.progress = None
    picture.save(args.output)
    return {"seed": seed, "width": picture.width, "height": picture.height, "model": "seedvr2-3b", "engine": "mflux", "loadSeconds": loading}


def draw_mflux(model, name, prompt, pictures, width, height, steps, seed, progress):
    options = {"seed": seed, "prompt": prompt, "width": width, "height": height, "num_inference_steps": steps}
    model.report.start(progress, steps)
    try:
        if name != "klein":
            return model.generate_image(**options).image
        # mflux has two classes around the same klein weights: one draws from words alone, the other looks at pictures.
        from mflux.models.flux2.variants import Flux2Klein, Flux2KleinEdit

        model.__class__ = Flux2KleinEdit if pictures else Flux2Klein
        with tempfile.TemporaryDirectory() as folder:  # mflux reads the pictures from files
            paths = [os.path.join(folder, f"{i}.png") for i in range(len(pictures))]
            for picture, path in zip(pictures, paths):
                picture.save(path)
            return model.generate_image(**options, **({"image_paths": paths} if paths else {})).image
    finally:
        model.report.progress = None


def draw_diffusers(pipe, name, prompt, pictures, width, height, steps, seed, progress):
    import torch

    def step_done(pipe, step, timestep, values):
        progress(step + 1, steps)
        return values

    device = "cuda" if torch.cuda.is_available() else "cpu"
    options = {"image": pictures} if pictures else {}
    return pipe(
        prompt=prompt, width=width, height=height, num_inference_steps=steps, guidance_scale=1.0 if name == "klein" else 0.0,
        generator=torch.Generator(device).manual_seed(seed), callback_on_step_end=step_done, **options,
    ).images[0]


if __name__ == "__main__":
    joedit_pack.main("image", parser, download, load, make)
