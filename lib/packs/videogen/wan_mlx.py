# The Wan 2.2 video models on Apple Silicon, written straight on MLX (no PyTorch).
# run.py uses this on Macs; on NVIDIA it uses diffusers instead.
#
# Everything is built to stay small in memory, whatever the size of the model:
#   Weights       a model file (safetensors or GGUF), read from the SSD piece by piece, exactly as it was downloaded.
#   read_prompt   the text model (umT5) goes through memory one layer at a time.
#   Transformer   the video model does too: the next block is read while this one works. That costs almost nothing (a
#                 block reads in 0.05 s and works for a second or more). Blocks are unpacked to 16-bit numbers just before
#                 they work, because the M5's GPU multiplies those twice as fast as packed ones (measured).
#   Vae           pictures to latents and back. It decodes one moment (4 frames) at a time and hands the frames over at
#                 once, so a long clip never piles up in memory.
# Arrays are channels-last: a clip is (frames, height, width, channels), without a batch.
import json
import math
import os
import struct
import sys
from concurrent.futures import ThreadPoolExecutor

import mlx.core as mx
import numpy as np


def free():
    mx.synchronize()
    mx.clear_cache()


# ---------- Model files ----------


class Weights:
    """A model file whose arrays are read when asked for: raw(name) reads the bytes, array(name, bytes) makes numbers of them."""

    PLAIN = {"F32": (np.float32, mx.float32), "F16": (np.uint16, mx.float16), "BF16": (np.uint16, mx.bfloat16), "U32": (np.uint32, mx.uint32)}

    def __init__(self, path):
        self.file = os.open(path, os.O_RDONLY)
        if sys.platform == "darwin":
            import fcntl

            fcntl.fcntl(self.file, 48, 1)  # F_NOCACHE: a big model does not push everything else out of the file cache
        self.at = {}  # name: (kind, shape, start, size)
        with open(path, "rb") as file:
            (self._gguf if file.read(4) == b"GGUF" else self._safetensors)(path)

    def _safetensors(self, path):
        with open(path, "rb") as file:
            start = 8 + struct.unpack("<Q", file.read(8))[0]
            for name, item in json.loads(file.read(start - 8)).items():
                if name != "__metadata__":
                    begin, end = item["data_offsets"]
                    self.at[name] = (item["dtype"], item["shape"], start + begin, end - begin)

    def _gguf(self, path):
        with open(path, "rb") as file:
            number = lambda kind: struct.unpack("<" + kind, file.read(struct.calcsize(kind)))[0]
            text = lambda: file.read(number("Q")).decode("utf-8", "replace")

            def setting(kind):
                if kind == 8:
                    return text()
                if kind == 9:
                    inner, count = number("I"), number("Q")
                    return [setting(inner) for _ in range(count)]
                return number({0: "B", 1: "b", 2: "H", 3: "h", 4: "I", 5: "i", 6: "f", 7: "B", 10: "Q", 11: "q", 12: "d"}[kind])

            file.seek(8)
            count, settings = number("Q"), number("Q")
            align = 32
            for _ in range(settings):
                name = text()
                value = setting(number("I"))
                align = value if name == "general.alignment" else align
            arrays = []
            for _ in range(count):
                name = text()
                shape = [number("Q") for _ in range(number("I"))][::-1]
                arrays.append((name, shape, number("I"), number("Q")))
            start = -(-file.tell() // align) * align
        # Bytes per number: Q8_0 packs 32 numbers in 34 bytes, Q5_K 256 in 176.
        kinds = {0: ("F32", 4), 1: ("F16", 2), 30: ("BF16", 2), 8: ("Q8_0", 34 / 32), 13: ("Q5_K", 176 / 256)}
        for name, shape, kind, offset in arrays:
            if kind not in kinds:
                raise ValueError(f"{name} in {os.path.basename(path)} is packed in a way joEdit does not read (GGUF type {kind}).")
            self.at[name] = (kinds[kind][0], shape, start + offset, round(math.prod(shape) * kinds[kind][1]))

    def raw(self, name, begin=0, size=None):
        _, _, start, whole = self.at[name]
        size = whole if size is None else size
        data, done = bytearray(size), 0
        while done < size:
            got = os.preadv(self.file, [memoryview(data)[done : done + (1 << 30)]], start + begin + done)
            if not got:
                raise ValueError("A model file is cut short. Install the pack again.")
            done += got
        return data

    def array(self, name, data=None, shape=None):
        kind, whole, _, _ = self.at[name]
        shape = whole if shape is None else shape
        data = self.raw(name) if data is None else data
        if kind in self.PLAIN:
            store, dtype = self.PLAIN[kind]
            return mx.array(np.frombuffer(data, dtype=store)).view(dtype).reshape(shape)
        data = mx.array(np.frombuffer(data, dtype=np.uint8))
        if kind == "Q8_0":  # every 32 numbers share a scale
            rows = data.reshape(-1, 34)
            return (mx.contiguous(rows[:, 2:]).view(mx.int8).astype(mx.float16) * mx.contiguous(rows[:, :2]).view(mx.float16)).reshape(shape)
        # Q5_K: 8 groups of 32 numbers; each group has a 6-bit scale and a 6-bit lowest value, times the row's own two.
        rows = data.reshape(-1, 176)
        step, low = (mx.contiguous(rows[:, a : a + 2]).view(mx.float16).astype(mx.float32) for a in (0, 2))
        a, b, c = rows[:, 4:8], rows[:, 8:12], rows[:, 12:16]
        scale = mx.concatenate([a & 63, (c & 15) | ((a >> 2) & 48)], axis=1).astype(mx.float32) * step
        lowest = mx.concatenate([b & 63, (c >> 4) | ((b >> 2) & 48)], axis=1).astype(mx.float32) * low
        bits = mx.arange(8, dtype=mx.uint8)[None, :, None]
        high = ((rows[:, None, 16:48] >> bits) & 1) << 4
        halves = rows[:, 48:].reshape(-1, 4, 1, 32)
        values = mx.concatenate([halves & 15, halves >> 4], axis=2).reshape(-1, 8, 32) | high
        return (values.astype(mx.float32) * scale[:, :, None] - lowest[:, :, None]).astype(mx.float16).reshape(shape)


# ---------- The text model (umT5-XXL encoder) ----------


def read_prompt(path, tokenizer, prompt):
    """The prompt as the numbers the video model reads: (512, 4096), zeros after the words.
    path: the text model (GGUF); tokenizer: its tokenizer.json."""
    from tokenizers import Tokenizer

    ids = Tokenizer.from_file(tokenizer).encode(" ".join(prompt.split())).ids[:512]
    if ids[-1] != 1:  # the end-of-text token
        ids = ids[:511] + [1]
    model = Weights(path)

    # Only the rows of the words in the prompt are read from the big word table.
    _, (words, width), _, size = model.at["token_embd.weight"]
    row = size // words
    x = model.array("token_embd.weight", b"".join(model.raw("token_embd.weight", token * row, row) for token in ids), (len(ids), width)).astype(mx.bfloat16)

    # How far apart two words are, in buckets (T5's relative positions).
    place = np.arange(len(ids))
    apart = place[None, :] - place[:, None]
    far = np.abs(apart)
    big = 8 + (np.log(np.maximum(far, 1) / 8) / math.log(128 / 8) * 8).astype(np.int64)
    buckets = mx.array((apart > 0) * 16 + np.where(far < 8, far, np.minimum(big, 15)))

    def norm(values, weight):
        return mx.fast.rms_norm(values.astype(mx.float32), weight.astype(mx.float32), 1e-6).astype(mx.bfloat16)

    layers = 1 + max(int(name.split(".")[2]) for name in model.at if name.startswith("enc.blk."))
    for n in range(layers):
        get = lambda part: model.array(f"enc.blk.{n}.{part}.weight").astype(mx.bfloat16)
        y = norm(x, get("attn_norm"))
        q, k, v = ((y @ get(f"attn_{part}").T).reshape(len(ids), -1, 64).transpose(1, 0, 2)[None] for part in "qkv")
        bias = get("attn_rel_b")[buckets].transpose(2, 0, 1)[None]
        y = mx.fast.scaled_dot_product_attention(q, k, v, scale=1.0, mask=bias)[0]
        x = x + y.transpose(1, 0, 2).reshape(len(ids), -1) @ get("attn_o").T
        y = norm(x, get("ffn_norm"))
        gate = gelu((y @ get("ffn_gate").T).astype(mx.float32)).astype(mx.bfloat16)
        x = x + (gate * (y @ get("ffn_up").T)) @ get("ffn_down").T
        mx.eval(x)
    x = norm(x, model.array("enc.output_norm.weight"))
    out = np.zeros((512, width), dtype=np.float32)
    out[: len(ids)] = np.array(x.astype(mx.float32))
    del x
    free()
    return out


# ---------- The video model ----------


# Wan's own names for its layers (the 14B files use them), and FastVideo's (the 5B file), which are used here.
NAMES = {
    "text_embedding.0": "condition_embedder.text_embedder.linear_1", "text_embedding.2": "condition_embedder.text_embedder.linear_2",
    "time_embedding.0": "condition_embedder.time_embedder.linear_1", "time_embedding.2": "condition_embedder.time_embedder.linear_2",
    "time_projection.1": "condition_embedder.time_proj", "head.head": "proj_out", "head.modulation": "scale_shift_table",
    "self_attn.q": "to_q", "self_attn.k": "to_k", "self_attn.v": "to_v", "self_attn.o": "to_out",
    "self_attn.norm_q": "norm_q", "self_attn.norm_k": "norm_k", "cross_attn.q": "attn2.to_q", "cross_attn.k": "attn2.to_k",
    "cross_attn.v": "attn2.to_v", "cross_attn.o": "attn2.to_out", "cross_attn.norm_q": "attn2.norm_q", "cross_attn.norm_k": "attn2.norm_k",
    "norm3": "self_attn_residual_norm.norm", "ffn.0": "ffn.fc_in", "ffn.2": "ffn.fc_out", "modulation": "scale_shift_table",
}


def one_name(name):
    for old, new in NAMES.items():
        if name == old or name.startswith(old + "."):
            return new + name[len(old):]
    return name


def layer_norm(x, eps, weight=None, bias=None):
    return mx.fast.layer_norm(x.astype(mx.float32), weight, bias, eps)


def gelu(x):
    return 0.5 * x * (1 + mx.tanh(math.sqrt(2 / math.pi) * (x + 0.044715 * x * x * x)))


def rope(shape, head_dim):
    """Where every patch is in time, height and width, as rotations: (patches, head_dim / 2) cosines and sines."""
    side = 2 * (head_dim // 6)
    parts = []
    for axis, (count, dim) in enumerate(zip(shape, (head_dim - 2 * side, side, side))):
        angles = np.outer(np.arange(count), 1.0 / 10000 ** (np.arange(0, dim, 2) / dim))
        parts.append(np.broadcast_to(angles.reshape([count if a == axis else 1 for a in range(3)] + [-1]), (*shape, dim // 2)))
    angles = np.concatenate(parts, axis=-1).reshape(-1, head_dim // 2)
    return mx.array(np.cos(angles).astype(np.float32)), mx.array(np.sin(angles).astype(np.float32))


class Transformer:
    """A Wan 2.2 video model (5B or 14B). Its blocks stay on the SSD and are read just before they work."""

    head_dim = 128
    eps = 1e-6

    def __init__(self, path):
        self.model = Weights(path)
        self.parts = {}  # "" or a block's number: {our name: the file's name}
        for name in self.model.at:
            block, rest = "", name
            if name.startswith("blocks."):
                _, block, rest = name.split(".", 2)
            self.parts.setdefault(block, {})[one_name(rest)] = name
        self.blocks = len(self.parts) - 1
        self.outer = self._unpack(self._read(""))
        width, patch = self.outer["patch_embedding.weight"].shape[0], self.outer["patch_embedding.weight"]
        self.outer["patch_embedding.weight"] = patch.reshape(width, -1)
        self.heads = width // self.head_dim

    def _read(self, block):
        return {name: (source, self.model.raw(source)) for name, source in self.parts[str(block)].items()}

    def _unpack(self, read):
        """The bytes of a block as 16-bit numbers."""
        arrays = {name: self.model.array(source, data) for name, (source, data) in read.items()}
        ready = {}
        for name, array in arrays.items():
            if name.endswith((".scales", ".biases")):
                continue
            if f"{name}.scales" in arrays:  # MLX's own packing (8 bits, 64 numbers share a scale)
                array = mx.dequantize(array, arrays[f"{name}.scales"], arrays[f"{name}.biases"], group_size=64, bits=8)
            ready[name] = array.astype(mx.float16)
        mx.eval(ready)
        return ready

    def _linear(self, w, name, x):
        x = x @ w[f"{name}.weight"].T
        return x + w[f"{name}.bias"] if f"{name}.bias" in w else x

    def _attend(self, w, prefix, x, words=None, turn=None):
        """Attention: patches to each other (turn: their rope), or to the words of the prompt."""
        heads = lambda values: values.reshape(1, -1, self.heads, self.head_dim)
        source = x if words is None else words
        q = heads(mx.fast.rms_norm(self._linear(w, f"{prefix}to_q", x), w[f"{prefix}norm_q.weight"], self.eps))
        k = heads(mx.fast.rms_norm(self._linear(w, f"{prefix}to_k", source), w[f"{prefix}norm_k.weight"], self.eps))
        v = heads(self._linear(w, f"{prefix}to_v", source))
        if turn is not None:
            q, k = self._turn(q, turn), self._turn(k, turn)
        x = mx.fast.scaled_dot_product_attention(q.transpose(0, 2, 1, 3), k.transpose(0, 2, 1, 3), v.transpose(0, 2, 1, 3), scale=self.head_dim**-0.5)
        return self._linear(w, f"{prefix}to_out", x.transpose(0, 2, 1, 3).reshape(-1, self.heads * self.head_dim))

    def _turn(self, x, turn):
        cos, sin = turn[0][None, :, None], turn[1][None, :, None]
        a, b = x[..., 0::2].astype(mx.float32), x[..., 1::2].astype(mx.float32)
        return mx.stack([a * cos - b * sin, a * sin + b * cos], axis=-1).reshape(x.shape).astype(x.dtype)

    def _run_block(self, w, x, words, moment, turn, frames):
        # moment: how noisy each frame is, as (frames, 1, 6, width). Every patch of a frame shares it.
        change = w["scale_shift_table"].astype(mx.float32).reshape(1, 1, 6, -1) + moment
        shift, scale, gate, shift2, scale2, gate2 = (change[:, :, n] for n in range(6))

        def by_frame(values, how):
            return how(values.reshape(frames, -1, values.shape[-1])).reshape(values.shape)

        y = by_frame(layer_norm(x, self.eps), lambda v: v * (1 + scale) + shift).astype(x.dtype)
        y = self._attend(w, "", y, turn=turn)
        x = (x + by_frame(y.astype(mx.float32), lambda v: v * gate)).astype(x.dtype)
        mx.eval(x)  # (half a block at a time: lower peak memory)
        y = layer_norm(x, self.eps, w["self_attn_residual_norm.norm.weight"].astype(mx.float32), w["self_attn_residual_norm.norm.bias"].astype(mx.float32))
        x = x + self._attend(w, "attn2.", y.astype(x.dtype), words=words)
        y = by_frame(layer_norm(x, self.eps), lambda v: v * (1 + scale2) + shift2).astype(x.dtype)
        y = self._linear(w, "ffn.fc_out", gelu(self._linear(w, "ffn.fc_in", y)))
        x = (x + by_frame(y.astype(mx.float32), lambda v: v * gate2)).astype(x.dtype)
        mx.eval(x)
        return x

    def __call__(self, latents, words, noise, tick=None):
        """The direction from the clip to noise. latents: (frames, height, width, channels); words: read_prompt's answer;
        noise: how noisy each frame is, 0 to 1000; tick(block, blocks) is called after every block."""
        w = self.outer
        kind = mx.float16
        frames, height, width, channels = latents.shape
        rows, columns = height // 2, width // 2
        x = latents.reshape(frames, rows, 2, columns, 2, channels).transpose(0, 1, 3, 5, 2, 4).reshape(-1, channels * 4).astype(kind)
        x = self._linear(w, "patch_embedding", x)

        half = 128
        angles = mx.array(np.asarray(noise, dtype=np.float32))[:, None] * mx.exp(-math.log(10000) * mx.arange(half) / half)[None]
        time = mx.concatenate([mx.cos(angles), mx.sin(angles)], axis=-1).astype(kind)
        c = "condition_embedder."
        silu = lambda v: v * mx.sigmoid(v)
        time = self._linear(w, f"{c}time_embedder.linear_2", silu(self._linear(w, f"{c}time_embedder.linear_1", time)))
        moment = self._linear(w, f"{c}time_proj", silu(time)).astype(mx.float32).reshape(frames, 1, 6, -1)
        words = self._linear(w, f"{c}text_embedder.linear_2", gelu(self._linear(w, f"{c}text_embedder.linear_1", mx.array(words).astype(kind))))
        turn = rope((frames, rows, columns), self.head_dim)
        mx.eval(x, moment, words, turn)

        with ThreadPoolExecutor(1) as reader:
            coming = reader.submit(self._read, 0)
            for n in range(self.blocks):
                block = self._unpack(coming.result())
                if n + 1 < self.blocks:
                    coming = reader.submit(self._read, n + 1)
                x = self._run_block(block, x, words, moment, turn, frames)
                if tick:
                    tick(n + 1, self.blocks)
        del block

        change = w["scale_shift_table"].astype(mx.float32).reshape(1, 1, 2, -1) + time.astype(mx.float32).reshape(frames, 1, 1, -1)
        x = layer_norm(x, self.eps).reshape(frames, rows * columns, -1) * (1 + change[:, :, 1]) + change[:, :, 0]
        x = self._linear(w, "proj_out", x.reshape(frames * rows * columns, -1).astype(kind)).astype(mx.float32)
        out = x.shape[-1] // 4
        x = x.reshape(frames, rows, columns, 2, 2, out).transpose(0, 1, 3, 2, 4, 5).reshape(frames, height, width, out)
        mx.eval(x)
        return x


# ---------- The VAE ----------


class Vae:
    """Wan's picture codec (diffusers' files): 2.1 for the 14B model, 2.2 for the 5B one. It is causal: every moment only
    needs the two before it, which each layer remembers (self.memory)."""

    def __init__(self, folder, half):
        """half: "encoder" or "decoder", so only that one takes memory."""
        with open(f"{folder}/config.json", encoding="utf-8") as file:
            self.config = json.load(file)
        self.residual = bool(self.config.get("is_residual"))
        self.patch = self.config.get("patch_size") or 1
        self.shrink = 16 if self.residual else 8  # how many pixels wide one latent is
        self.mean = mx.array(self.config["latents_mean"], dtype=mx.float32)
        self.spread = mx.array(self.config["latents_std"], dtype=mx.float32)
        self.w = {}
        for name, array in mx.load(f"{folder}/diffusion_pytorch_model.safetensors").items():
            if name.split(".")[0] not in (half, "quant_conv" if half == "encoder" else "post_quant_conv"):
                continue
            array = array.astype(mx.float16)
            if array.ndim == 5:
                # A 3D convolution over 3 frames is a 2D one on each of them, added up: faster on Metal, and a third of the memory.
                array = array.transpose(2, 0, 3, 4, 1)  # (time, out, height, width, in)
            elif array.ndim == 4 and name.endswith("weight"):
                array = array.transpose(0, 2, 3, 1)
            elif name.endswith("gamma"):
                array = array.reshape(-1)
            self.w[name] = mx.contiguous(array)
        mx.eval(self.w)
        self.memory = {}

    def _conv2d(self, name, x, stride=1, padding=1):
        return mx.conv2d(x, self.w[f"{name}.weight"], stride=stride, padding=padding) + self.w[f"{name}.bias"]

    def _conv(self, name, x):
        """A causal convolution over time: each frame sees itself and the two frames before it."""
        weight, bias = self.w[f"{name}.weight"], self.w[f"{name}.bias"]
        if weight.shape[0] == 1:  # (one frame at a time)
            return mx.conv2d(x, weight[0], padding=weight.shape[2] // 2) + bias
        line = [*self.memory.get(name, [None, None]), *(mx.contiguous(x[t : t + 1]) for t in range(x.shape[0]))]
        self.memory[name] = line[-2:]
        return self._over_time(line, weight, bias, 1, weight.shape[2] // 2)

    def _over_time(self, line, weight, bias, stride, padding):
        """A convolution over 3 frames at every place in a line of frames (None: before the clip, black)."""
        done = []
        for t in range(0, len(line) - 2, stride):
            total = bias
            for frame, part in zip(line[t : t + 3], weight):
                if frame is not None:
                    total = total + mx.conv2d(frame, part, padding=padding)
                    mx.eval(total)
            done.append(total)
        return done[0] if len(done) == 1 else mx.concatenate(done, axis=0)

    def _norm(self, name, x):
        return mx.fast.rms_norm(x, self.w[f"{name}.gamma"], 1e-12)

    def _act(self, name, x):
        x = self._norm(name, x)
        return x * mx.sigmoid(x)

    def _res(self, name, x):
        y = self._conv(f"{name}.conv1", self._act(f"{name}.norm1", x))
        y = self._conv(f"{name}.conv2", self._act(f"{name}.norm2", y))
        x = y + (self._conv(f"{name}.conv_shortcut", x) if f"{name}.conv_shortcut.weight" in self.w else x)
        mx.eval(x)
        return x

    def _middle(self, name, x):
        x = self._res(f"{name}.resnets.0", x)
        frames, height, width, channels = x.shape
        y = self._conv2d(f"{name}.attentions.0.to_qkv", self._norm(f"{name}.attentions.0.norm", x), padding=0)
        q, k, v = (part[:, None] for part in mx.split(y.reshape(frames, height * width, -1), 3, axis=-1))
        y = mx.fast.scaled_dot_product_attention(q, k, v, scale=channels**-0.5).reshape(x.shape)
        return self._res(f"{name}.resnets.1", x + self._conv2d(f"{name}.attentions.0.proj", y, padding=0))

    def _up(self, name, x, first):
        """Twice as wide and high, and (with a time_conv) twice as many frames, except for the very first frame."""
        if f"{name}.time_conv.weight" in self.w and not first:
            x = self._conv(f"{name}.time_conv", x)
            frames, height, width, channels = x.shape
            x = x.reshape(frames, height, width, 2, channels // 2).transpose(0, 3, 1, 2, 4).reshape(frames * 2, height, width, channels // 2)
        return self._conv2d(f"{name}.resample.1", mx.repeat(mx.repeat(x, 2, axis=1), 2, axis=2))

    def _spread_out(self, x, out, times, first):
        """The shortcut around an upsampling block (2.2): channels become space (and time)."""
        frames, height, width, channels = x.shape
        x = mx.repeat(x, out * times * 4 // channels, axis=-1).reshape(frames, height, width, out, times, 2, 2)
        x = x.transpose(0, 4, 1, 5, 2, 6, 3).reshape(frames * times, height * 2, width * 2, out)
        return x[times - 1:] if first else x

    def _grow(self, n, x, first):
        """Decoder stages n and up, a frame at a time: a stage finishes one frame before the next one starts, so the big
        last stages never hold four at once. Yields finished pictures."""
        if n == 4:
            x = self._conv("decoder.conv_out", self._act("decoder.norm_out", x))
            if self.patch > 1:
                _, height, width, _ = x.shape
                x = x.reshape(1, height, width, 3, 2, 2).transpose(0, 1, 5, 2, 4, 3).reshape(1, height * 2, width * 2, 3)
            yield np.array(mx.clip((x[0].astype(mx.float32) + 1) * 127.5 + 0.5, 0, 255).astype(mx.uint8))
            return
        name, start = f"decoder.up_blocks.{n}", x
        for k in range(3):
            x = self._res(f"{name}.resnets.{k}", x)
        up = f"{name}.upsampler" if self.residual else f"{name}.upsamplers.0"
        if f"{up}.resample.1.weight" in self.w:
            x = self._up(up, x, first)
            if self.residual:
                x = x + self._spread_out(start, x.shape[-1], 2 if f"{up}.time_conv.weight" in self.w else 1, first)
        mx.eval(x)
        frames = [x[t : t + 1] for t in range(x.shape[0])]
        del x, start
        while frames:
            yield from self._grow(n + 1, frames.pop(0), first)

    def decode(self, latents):
        """The finished latents as pictures, one at a time: yields arrays of (height, width, 3) bytes."""
        self.memory = {}
        latents = latents * self.spread + self.mean
        for n in range(latents.shape[0]):
            x = self._conv("post_quant_conv", latents[n : n + 1].astype(mx.float16))
            x = self._middle("decoder.mid_block", self._conv("decoder.conv_in", x))
            yield from self._grow(0, x, n == 0)
        self.memory = {}
        free()

    def _down(self, name, x):
        x = self._conv2d(f"{name}.resample.1", mx.pad(x, [(0, 0), (0, 1), (0, 1), (0, 0)]), stride=2, padding=0)
        if f"{name}.time_conv.weight" not in self.w:
            return x
        before = self.memory.get(name)
        self.memory[name] = mx.contiguous(x[-1:])
        if before is None:
            return x
        line = [before, *(x[t : t + 1] for t in range(x.shape[0]))]
        return self._over_time(line, self.w[f"{name}.time_conv.weight"], self.w[f"{name}.time_conv.bias"], 2, 0)

    def _gather(self, x, out, times, wide):
        """The shortcut around a downsampling block (2.2): space (and time) become channels."""
        if x.shape[0] % times:
            x = mx.concatenate([mx.zeros((times - x.shape[0] % times, *x.shape[1:]), dtype=x.dtype), x], axis=0)
        frames, height, width, channels = x.shape
        x = x.reshape(frames // times, times, height // wide, wide, width // wide, wide, channels).transpose(0, 2, 4, 6, 1, 3, 5)
        return x.reshape(frames // times, height // wide, width // wide, out, -1).mean(axis=-1)

    def _encode_moment(self, x):
        x = self._conv("encoder.conv_in", x)
        if self.residual:
            for n in range(4):
                name, start = f"encoder.down_blocks.{n}", x
                for k in range(2):
                    x = self._res(f"{name}.resnets.{k}", x)
                down = f"{name}.downsampler"
                wide = 2 if f"{down}.resample.1.weight" in self.w else 1
                times = 2 if f"{down}.time_conv.weight" in self.w else 1
                if wide == 2:
                    x = self._down(down, x)
                x = x + self._gather(start, x.shape[-1], times, wide)
                mx.eval(x)
        else:
            count = 1 + max(int(name.split(".")[2]) for name in self.w if name.startswith("encoder.down_blocks."))
            for n in range(count):
                name = f"encoder.down_blocks.{n}"
                x = self._down(name, x) if f"{name}.resample.1.weight" in self.w else self._res(name, x)
        x = self._middle("encoder.mid_block", x)
        return self._conv("encoder.conv_out", self._act("encoder.norm_out", x))

    def encode(self, pictures):
        """Pictures (frames x height x width x 3, -1..1; 1 + a multiple of 4 frames, given in pieces of 1, then 4s) as latents.
        The same piece over and over (grey, where the 14B model is given no picture) soon gives the same latent: from
        then on it is copied."""
        self.memory = {}
        moments, before, settled = [], None, False
        for piece in pictures:
            settled = piece is before and len(moments) > 2 and (settled or mx.abs(moments[-1] - moments[-2]).max().item() < 0.002)
            before = piece
            if settled:
                moments.append(moments[-1])
                continue
            x = mx.array(piece).astype(mx.float16)
            if self.patch > 1:
                frames, height, width, _ = x.shape
                x = x.reshape(frames, height // 2, 2, width // 2, 2, 3).transpose(0, 1, 3, 5, 4, 2).reshape(frames, height // 2, width // 2, 12)
            x = self._conv("quant_conv", self._encode_moment(x)).astype(mx.float32)
            x = (x[..., : x.shape[-1] // 2] - self.mean) / self.spread  # the most likely latent
            mx.eval(x)
            moments.append(x)
        self.memory = {}
        free()
        return mx.concatenate(moments, axis=0)


class TinyDecoder:
    """The 2.2 VAE's decoder in small (TAEW2.2-Super by madebyollin, MIT): ten times faster, under 1 GB instead of 7, and
    hard to tell apart. Every block sees the frame it is on and the one before."""

    def __init__(self, path):
        self.w = {}
        for name, array in mx.load(path).items():
            part, _, rest = name.partition(".")
            if part == "decoder":
                array = array.astype(mx.float16)
                self.w[rest] = mx.contiguous(array.transpose(0, 2, 3, 1)) if array.ndim == 4 else array
        mx.eval(self.w)
        self.memory = {}

    def _conv(self, name, x, **options):
        x = mx.conv2d(x, self.w[f"{name}.weight"], **options)
        return x + self.w[f"{name}.bias"] if f"{name}.bias" in self.w else x

    def _block(self, n, x):
        both = mx.concatenate([x, self.memory.get(n, mx.zeros_like(x))], axis=-1)
        self.memory[n] = x
        both = self._conv(f"{n}.conv.0", both, padding=3, groups=both.shape[-1])
        return x + self._conv(f"{n}.conv.3", mx.maximum(self._conv(f"{n}.conv.1", both), 0))

    def _bigger(self, x):
        """Channels become space: twice as wide and high."""
        _, height, width, channels = x.shape
        return x.reshape(1, height, width, channels // 4, 2, 2).transpose(0, 1, 4, 2, 5, 3).reshape(1, height * 2, width * 2, channels // 4)

    def _grow(self, stage, x):
        if stage == 3:
            x = mx.clip(self._bigger(self._conv("22", x, padding=1))[0].astype(mx.float32), 0, 1)
            yield np.array((x * 255 + 0.5).astype(mx.uint8))
            return
        first = 1 + 7 * stage
        for n in range(3):
            x = self._block(first + n, x)
        x = self._bigger(mx.maximum(self._conv(f"{first + 3}", x, padding=1), 0))
        x = self._conv(f"{first + 6}.conv", x)
        mx.eval(x)
        for frame in mx.split(x, x.shape[-1] // self.w[f"{first + 6}.conv.weight"].shape[-1], axis=-1):
            yield from self._grow(stage + 1, frame)

    def decode(self, latents):
        """The finished latents as pictures, one at a time: yields arrays of (height, width, 3) bytes."""
        self.memory = {}
        latents = latents.astype(mx.float16)
        for n in range(latents.shape[0]):
            for k, frame in enumerate(self._grow(0, self._conv("0", latents[n : n + 1]))):
                if n or k == 3:  # (the first latent is one frame: the three before it are not real)
                    yield frame
        self.memory = {}
        free()


# ---------- What run.py uses ----------


class Engine:
    """Nothing stays loaded between two steps, so there is nothing to choose: any Mac that can hold one step can do them all."""

    device = "Apple GPU"
    DISTILLED = "{0}_noise_260412/wan2.2_i2v_A14b_{0}_noise_lightx2v_4step_720p_260412-Q5_K_S.gguf"

    def __init__(self, places):
        self.places = places
        mx.set_cache_limit(1 << 29)

    def plan(self, model, wanted, draft):
        return "streamed", (832, 480) if model == "wan-14b" or draft else (1280, 704)

    def words(self, prompt):
        return read_prompt(f"{self.places['text']}/umt5-xxl-encoder-Q8_0.gguf", f"{self.places['wan-5b']}/tokenizer/tokenizer.json", prompt)

    def encode(self, model, pictures):
        return np.array(Vae(f"{self.places[model]}/vae", "encoder").encode(pictures))

    def network(self, model, part):
        file = f"{self.places[model]}/mlx_dit.safetensors" if model == "wan-5b" else f"{self.places['distilled']}/{self.DISTILLED.format(part)}"

        def run(latents, words, noise, tick):
            free()
            return np.array(Transformer(file)(mx.array(latents, dtype=mx.float32), words, noise, tick))

        return run

    def decode(self, model, latents):
        free()
        if model == "wan-5b":
            yield from TinyDecoder(self.places["tiny"]).decode(mx.array(latents, dtype=mx.float32))
            return
        yield from Vae(f"{self.places[model]}/vae", "decoder").decode(mx.array(latents, dtype=mx.float32))
