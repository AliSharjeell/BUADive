#!/usr/bin/env python3
"""Join the adapter weights llama.cpp keeps joined in the base model.

llama.cpp's model converter stores the linear attention's query/key/value and gate as one
tensor ([qkv | gate]) and beta and alpha as another ([beta | alpha]), but its LoRA converter
writes them apart, and the server then rejects the adapter. Two rank-r updates side by side
are one update of rank 2r; llama.cpp scales by alpha / rank, so B is doubled to keep the
scale. Standard library only.

    python join_adapter.py adapter.gguf joined.gguf
"""

from __future__ import annotations

import math
import re
import struct
import sys
from pathlib import Path

JOINED = {"attn_qkv_gate": ("attn_qkv", "attn_gate"), "ssm_beta_alpha": ("ssm_beta", "ssm_alpha")}
SIZES = {0: 4, 1: 2}  # F32, F16
PACK = {0: "f", 1: "e"}


def read(data: bytes):
    """The header's metadata bytes, the alignment and every tensor's name, shape, type and bytes."""
    at = 4

    def take(fmt: str):
        nonlocal at
        value = struct.unpack_from("<" + fmt, data, at)[0]
        at += struct.calcsize("<" + fmt)
        return value

    def string() -> str:
        nonlocal at
        length = take("Q")
        at += length
        return data[at - length:at].decode("utf-8")

    def value(kind: int):
        if kind == 8:
            return string()
        if kind == 9:
            inner, count = take("I"), take("Q")
            return [value(inner) for _ in range(count)]
        return take({0: "B", 1: "b", 2: "H", 3: "h", 4: "I", 5: "i", 6: "f", 7: "?", 10: "Q", 11: "q", 12: "d"}[kind])

    if data[:4] != b"GGUF":
        raise ValueError("not a GGUF file")
    version, count, keys = take("I"), take("Q"), take("Q")
    metadata_start, alignment = at, 32
    for _ in range(keys):
        key = string()
        found = value(take("I"))
        if key == "general.alignment":
            alignment = found
    metadata = data[metadata_start:at]
    infos = []
    for _ in range(count):
        name = string()
        dims = [take("Q") for _ in range(take("I"))]
        kind, offset = take("I"), take("Q")
        infos.append((name, dims, kind, offset))
    start = math.ceil(at / alignment) * alignment
    tensors = {name: (dims, kind, data[start + offset:start + offset + math.prod(dims) * SIZES[kind]])
               for name, dims, kind, offset in infos}
    return version, keys, metadata, alignment, tensors


def join_pair(first, second, second_first: bool):
    """`A` is (rank, in) and `B` is (out, rank) with rows stored one after another."""
    (dims1, kind, raw1), (dims2, kind2, raw2) = first, second
    if kind != kind2:
        raise ValueError("mixed tensor types")
    if not second_first:  # A: stack the rows
        if dims1[0] != dims2[0]:
            raise ValueError(f"A inputs differ: {dims1} {dims2}")
        return [dims1[0], dims1[1] + dims2[1]], kind, raw1 + raw2
    # B: block diagonal, each block scaled by new rank / its rank so alpha / rank stays the same.
    rank1, rank2 = dims1[0], dims2[0]
    rank, size = rank1 + rank2, SIZES[kind]
    out = bytearray()
    for raw, own, left, right in ((raw1, rank1, 0, rank2), (raw2, rank2, rank1, 0)):
        fmt = f"<{own}{PACK[kind]}"
        for row in range(len(raw) // (own * size)):
            values = struct.unpack_from(fmt, raw, row * own * size)
            out += bytes(left * size) + struct.pack(fmt, *(v * rank / own for v in values)) + bytes(right * size)
    return [rank, dims1[1] + dims2[1]], kind, bytes(out)


def join(source: Path, target: Path) -> int:
    version, keys, metadata, alignment, tensors = read(source.read_bytes())
    joined = 0
    result = {}
    for name, tensor in tensors.items():
        match = re.fullmatch(r"(blk\.\d+\.)(\w+)(\.weight\.lora_[ab])", name)
        prefix, part, suffix = match.groups() if match else (None, None, None)
        pair = next(((whole, parts) for whole, parts in JOINED.items() if part in parts), None)
        if pair is None:
            result[name] = tensor
            continue
        whole, (first, second) = pair
        new_name = prefix + whole + suffix
        if new_name not in result:
            result[new_name] = join_pair(tensors[prefix + first + suffix], tensors[prefix + second + suffix],
                                         suffix.endswith("b"))
            joined += 1

    def pad(length: int) -> int:
        return math.ceil(length / alignment) * alignment

    head = bytearray(b"GGUF" + struct.pack("<IQQ", version, len(result), keys) + metadata)
    offset = 0
    for name, (dims, kind, raw) in result.items():
        encoded = name.encode("utf-8")
        head += struct.pack("<Q", len(encoded)) + encoded + struct.pack("<I", len(dims))
        head += struct.pack(f"<{len(dims)}Q", *dims) + struct.pack("<IQ", kind, offset)
        offset += pad(len(raw))
    head += bytes(pad(len(head)) - len(head))
    with target.open("wb") as f:
        f.write(head)
        for _, _, raw in result.values():
            f.write(raw + bytes(pad(len(raw)) - len(raw)))
    return joined


if __name__ == "__main__":
    source, target = Path(sys.argv[1]), Path(sys.argv[2])
    print(f"joined {join(source, target)} tensor pairs into {target}")
