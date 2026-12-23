# Video clips from a picture and a description, from a first and a last picture, or from a description alone,
# with Wan 2.2 (Apache-2.0) in two sizes:
#   wan-5b    Wan 2.2 TI2V-5B, distilled to 3 steps by FastVideo. Quick, and works from words alone; its colours
#             are bolder than real footage, and it may redraw a given picture. 24 frames a second.
#   wan-14b   Wan 2.2 I2V-A14B, distilled to 4 steps by lightx2v: two 14B models, one for the rough shape of the motion and
#             one for the detail. It starts from a picture, stays true to it, and can end on one. 16 frames a second.
# Usage: python run.py <frames-folder> --prompt "..." [--image start.png] [--end-image end.png] [--seconds 5]
#                      [--width 0] [--height 0] [--seed N] [--model auto|wan-5b|wan-14b] [--draft] [--memory auto|...]
# Writes <frames-folder>/00000.png, 00001.png, ... as they are made (joEdit turns them into a video).
# Prints one line of JSON: {"frames", "fps", "width", "height", "pieces", "model", "memory", "seed", "device", "seconds", "ramGb"}.
#
# This file knows how a clip is made; the engine runs the models: wan_mlx.py on Apple Silicon, wan_torch.py on NVIDIA.
# An engine has words(prompt), encode(model, pictures), network(model, part) and decode(model, latents), all with numpy
# arrays, channels last. The same seed gives the same noise on both.
# Longer clips are made in pieces of up to 5 seconds: each piece starts from the last frame of the one before.
import argparse
import hashlib
import math
import os
import random
import sys
import time
import urllib.request

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
import joedit_pack

MAC = sys.platform == "darwin"
PIECE_SECONDS = 5
FPS = {"wan-5b": 24, "wan-14b": 16}

# Every model file: (Hugging Face repo, revision, files). Pinned, so an install today and one next year are the same.
FASTMETAL = ("FastVideo/FastMetal-5B-QAD", "5e4819ec9c8dd062443cf015bd9022c700eca458")
FASTWAN = ("FastVideo/FastWan2.2-TI2V-5B-FullAttn-Diffusers", "3e187042a324f6f5fb68fd22110a78725253de8f")
WAN_14B = ("Wan-AI/Wan2.2-I2V-A14B-Diffusers", "596658fd9ca6b7b71d5057529bbf319ecbc61d74")
DISTILLED_14B = ("jayn7/WAN2.2-I2V_A14B-DISTILL-LIGHTX2V-4STEP-GGUF", "338fb8eedd8f485c9188cf1b1de541721fc81d66")
TEXT_GGUF = ("city96/umt5-xxl-encoder-gguf", "b535255bee98c2b0a59ea7c0ae2dcd0c6657b3b7")
# The small decoder for the 5B model on Macs (MIT): the address names the commit, and the file is checked.
TINY = ("https://raw.githubusercontent.com/madebyollin/taehv/9055eee0391548d1787938d040a161cbe396bf98/safetensors/taew2_2_super.safetensors",
        "06503c1f388993e5314e2d1c7ab1276af57b4adab2f467196ceff100d3a216c4")
TINY_FILE = os.path.join(joedit_pack.PACKS, "videogen", "models", "taew2_2_super.safetensors")
VAE = ["vae/config.json", "vae/diffusion_pytorch_model.safetensors"]
MODELS = {
    "wan-5b": [(*FASTMETAL, ["mlx_dit.safetensors", "tokenizer/tokenizer.json", *VAE]), (*TEXT_GGUF, ["umt5-xxl-encoder-Q8_0.gguf"])]
    if MAC
    else [(*FASTWAN, ["model_index.json", "text_encoder/*", "tokenizer/*", "transformer/*", "vae/*"])],
    "wan-14b": [
        (*WAN_14B, ["transformer/config.json", *VAE]),
        (*DISTILLED_14B, [f"{part}_noise_260412/wan2.2_i2v_A14b_{part}_noise_lightx2v_4step_720p_260412-Q5_K_S.gguf" for part in ("high", "low")]),
    ],
}

parser = argparse.ArgumentParser()
parser.add_argument("folder")
parser.add_argument("--prompt", required=True)  # one description, or "first | then | then" for each 5-second piece
parser.add_argument("--image", default=None)
parser.add_argument("--end-image", default=None)
parser.add_argument("--seconds", type=float, default=5)
parser.add_argument("--width", type=int, default=0)  # 0 = the biggest this computer renders well
parser.add_argument("--height", type=int, default=0)
parser.add_argument("--seed", type=int, default=-1)
parser.add_argument("--model", default="auto", choices=["auto", *MODELS])
parser.add_argument("--draft", action="store_true")
parser.add_argument("--memory", default="auto", choices=["auto", "full", "gpu", "offload", "small"])  # (NVIDIA only)


# `joedit install videogen` runs this once to add the 5B model and what both share (`--extra 14b` adds the 14B one);
# after that every run is offline.
def download():
    from huggingface_hub import snapshot_download

    extra = [name.strip().removeprefix("wan-") for name in os.environ.get("JOEDIT_EXTRA", "").split(",") if name.strip()]
    if set(extra) - {"14b"}:
        raise SystemExit("videogen's extra model is: 14b")
    wanted = ["wan-5b"] + [f"wan-{name}" for name in extra]
    for model in wanted:
        for repo, revision, files in MODELS[model]:
            snapshot_download(repo, revision=revision, allow_patterns=files)
    if MAC and not os.path.exists(TINY_FILE):
        with urllib.request.urlopen(TINY[0]) as page:
            data = page.read()
        if hashlib.sha256(data).hexdigest() != TINY[1]:
            raise SystemExit("The small video decoder arrived damaged. Run the install again.")
        with open(TINY_FILE + ".part", "wb") as file:
            file.write(data)
        os.replace(TINY_FILE + ".part", TINY_FILE)
    remember(models=[model for model in MODELS if is_installed(model)])
    return {"downloaded": wanted}


def remember(**facts):
    """What joEdit wants to know without starting Python (video.rs can_generate): {"models": installed ones, "seconds":
    {model: what 5 seconds take, going by the last clip}}."""
    path = os.path.join(joedit_pack.PACKS, "videogen", "clips.json")
    known = joedit_pack._read_json(path) or {}
    known["seconds"] = {**known.get("seconds", {}), **facts.pop("seconds", {})}
    joedit_pack._write_json(path, {**known, **facts})


def folder_of(source):
    """Where a repo's files are on this computer (an error when one is missing)."""
    from huggingface_hub import snapshot_download

    repo, revision, files = source
    return snapshot_download(repo, revision=revision, allow_patterns=files, local_files_only=True)


def is_installed(model):
    try:
        return bool([folder_of(source) for source in MODELS[model]])
    except Exception:
        return False


def load():
    if MAC:
        import wan_mlx as engines
    else:
        import wan_torch as engines
    # On a Mac the text model is a repo of its own; the full FastWan repo has it inside.
    places = {"wan-5b": folder_of(MODELS["wan-5b"][0]), "text": folder_of(MODELS["wan-5b"][-1]), "tiny": TINY_FILE}
    return {"engine": engines.Engine(places), "words": {}}


def find_14b(places):
    """Add the 14B model's folders once it is installed. Every job looks: it can be installed while a worker runs."""
    if "wan-14b" not in places and is_installed("wan-14b"):
        places["wan-14b"], places["distilled"] = (folder_of(source) for source in MODELS["wan-14b"])


KEPT_PROMPTS = 24  # 8 MB each; the longest clip has 12


def read_prompts(engine, known, prompts, progress):
    """The numbers of every prompt, into known: read now, or kept from an earlier job (the ones used last are kept)."""
    for prompt in dict.fromkeys(prompts):  # (all before the video model starts, so the text model is loaded once at most)
        words = known.pop(prompt, None)
        if words is None:
            progress(phase="reading the prompt")
            words = engine.words(prompt)
        known[prompt] = words
    for old in list(known)[:-KEPT_PROMPTS]:
        del known[old]


# ---------- How a clip is made ----------


def noise_level(t, shift=5):
    """Wan's noise levels are pushed towards the noisy end, where the motion is decided."""
    return shift * t / (1 + (shift - 1) * t)


def clip_5b(engine, words, start, width, height, frames, dice, tick):
    """The latents of a clip by the 5B model. A given picture is a finished latent that stays as it is, at noise 0."""
    import numpy

    levels = [noise_level(t) for t in (1, 0.757, 0.522)]
    shape = ((frames - 1) // 4 + 1, height // 16, width // 16, 48)
    noise = lambda: dice.standard_normal(shape, dtype=numpy.float32)
    given, known = numpy.zeros(shape, numpy.float32), numpy.zeros((shape[0], 1, 1, 1), numpy.float32)
    if start is not None:
        given[0], known[0] = engine.encode("wan-5b", [start])[0], 1
    network = engine.network("wan-5b", None)
    x = noise()
    for n, level in enumerate(levels):
        x = given * known + x * (1 - known)
        clean = x - level * network(x, words, 1000 * level * (1 - known[:, 0, 0, 0]), tick(n, len(levels)))
        after = levels[n + 1] if n + 1 < len(levels) else 0
        x = (1 - after) * clean + (after * noise() if after else 0)
    # Its 3 steps come out with about a third more contrast and colour than real footage: calm them down again.
    middle = x.mean(axis=(0, 1, 2))
    x = middle + 0.75 * (x - middle)
    return given * known + x * (1 - known)


def clip_14b(engine, words, start, end, width, height, frames, dice, tick):
    """The latents of a clip by the 14B models. They look at the given pictures beside the noise: 4 channels that say which
    frames are given, and 16 with those frames (grey where there is none)."""
    import numpy

    levels = [noise_level(t) for t in (1, 0.75, 0.5, 0.25)] + [0]
    shape = ((frames - 1) // 4 + 1, height // 8, width // 8, 16)

    def pictures():
        grey = numpy.zeros((4, height, width, 3), numpy.float32)
        yield start
        for n in range(1, shape[0] - 1):
            yield grey
        yield grey if end is None else numpy.concatenate([grey[:3], end])

    known = numpy.zeros((*shape[:3], 4), numpy.float32)
    known[0] = 1
    if end is not None:
        known[-1, ..., 3] = 1
    given = numpy.concatenate([known, engine.encode("wan-14b", pictures())], axis=-1)
    x = dice.standard_normal(shape, dtype=numpy.float32)
    for n in range(4):
        network = engine.network("wan-14b", "high" if n < 2 else "low")
        change = network(numpy.concatenate([x, given], axis=-1), words, [1000 * levels[n]] * shape[0], tick(n, 4))
        x = x + change * (levels[n + 1] - levels[n])
    return x


# The biggest size worth rendering: what a model was made for, and for a draft less than half the pixels.
MOST = {"wan-5b": (1280, 704), "wan-14b": (832, 480)}
DRAFT = {"wan-5b": (832, 480), "wan-14b": (512, 288)}


def render_size(most, width, height):
    """The size to render: the shape asked for, with at least 256 pixels on the short side and no more pixels in all than
    this computer renders well, in blocks of 32 (as the models work). A strip too long for both is made shorter: joEdit
    enlarges what comes out until it fills the size asked for, and trims the rest."""
    if not width or not height:
        width, height = most
    pixels = most[0] * most[1]
    longest = pixels / 256**2  # how many times the short side the long one can be
    width, height = min(width, height * longest), min(height, width * longest)
    scale = min(max(1.0, 256 / min(width, height)), math.sqrt(pixels / (width * height)))
    return round(width * scale / 32) * 32, round(height * scale / 32) * 32


def picture(path, width, height):
    """A picture as the models read it: filling the frame (cropped, never stretched), -1..1, as (1, height, width, 3)."""
    import numpy
    from PIL import Image, ImageOps

    with Image.open(path) as image:
        image = ImageOps.fit(ImageOps.exif_transpose(image).convert("RGB"), (width, height), Image.LANCZOS)
    return numpy.asarray(image, dtype=numpy.float32)[None] / 127.5 - 1


def make(models, args, progress):
    import numpy
    from PIL import Image

    started = time.time()
    engine = models["engine"]
    seed = args.seed if args.seed >= 0 else random.randint(0, 2**31 - 1)
    if not 0.5 <= args.seconds <= 60:
        raise SystemExit("--seconds is 0.5 to 60.")
    find_14b(engine.places)
    model = args.model
    if model == "auto":
        model = "wan-14b" if args.image and "wan-14b" in engine.places else "wan-5b"
    if model not in engine.places:
        raise SystemExit("wan-14b is not installed. Run: joedit install videogen --extra 14b")
    if model == "wan-5b" and args.end_image:
        raise SystemExit("--end-image needs a first picture (--image) and the wan-14b model (joedit install videogen --extra 14b).")
    if model == "wan-14b" and not args.image:
        raise SystemExit("wan-14b starts from a picture: give --image, or use --model wan-5b.")
    plan, most = engine.plan(args.memory)
    width, height = render_size(min(most, (DRAFT if args.draft else MOST)[model]), args.width, args.height)
    fps = FPS[model]
    prompts = [p.strip() for p in args.prompt.split("|") if p.strip()]
    pieces = math.ceil(args.seconds / PIECE_SECONDS - 1e-9)
    frames = max(1, round(args.seconds / pieces * fps / 4)) * 4 + 1  # the models make 4n + 1 frames
    prompts = [prompts[min(k, len(prompts) - 1)] for k in range(pieces)]
    read_prompts(engine, models["words"], prompts, progress)

    os.makedirs(args.folder, exist_ok=True)
    start = picture(args.image, width, height) if args.image else None
    last, made = None, 0
    for k in range(pieces):
        name = f"piece {k + 1} of {pieces}" if pieces > 1 else "making the clip"

        def tick(step, steps):
            return lambda block, blocks: progress((k * steps + step) * blocks + block, pieces * steps * blocks, phase=name)

        end = picture(args.end_image, width, height) if args.end_image and k == pieces - 1 else None
        words, dice = models["words"][prompts[k]], numpy.random.default_rng(seed + k)
        if model == "wan-5b":
            latents = clip_5b(engine, words, start, width, height, frames, dice, tick)
        else:
            latents = clip_14b(engine, words, start, end, width, height, frames, dice, tick)
        progress(phase="turning it into pictures")
        shift = None
        for n, frame in enumerate(engine.decode(model, latents)):
            if last is not None:
                # The first frame repeats the last one of the piece before. What its colours are off by, the whole piece is.
                if n == 0:
                    shift = last.mean(axis=(0, 1)) - frame.mean(axis=(0, 1))
                    continue
                frame = (frame + shift + 0.5).clip(0, 255).astype(numpy.uint8)
            Image.fromarray(frame).save(os.path.join(args.folder, f"{made:05d}.png"), compress_level=1)
            made += 1
            progress(phase="turning it into pictures")
        last, start = frame, frame[None].astype(numpy.float32) / 127.5 - 1
    if not args.draft:
        remember(seconds={model: round((time.time() - started) / pieces * PIECE_SECONDS * fps / frames)})
    return {"frames": made, "fps": fps, "width": width, "height": height, "pieces": pieces, "model": model, "memory": plan, "seed": seed, "device": engine.device}


if __name__ == "__main__":
    joedit_pack.main("videogen", parser, download, load, make)
