"""Trains the play detector, which finds the things in a game picture, on synth.py's scenes.

    python train_detector.py --out out [--steps 40000] [--minutes 40]

Writes out/play_detector.onnx and out/metrics.json. The exported graph takes one BGR picture
(1 x 3 x 256 x 416, 0..255) and gives, on a grid of 4 pixel cells: `peaks` (confidence, kept
only where it is the largest nearby), `size` (log of width and height in cells) and `offset`.
"""
import argparse
import json
import math
import os
import random
import time

import cv2
import numpy as np
import torch
import torch.nn as nn
import torch.nn.functional as F
from torch.utils.data import DataLoader, IterableDataset, get_worker_info

import synth

STRIDE = 4
GW, GH = synth.W // STRIDE, synth.H // STRIDE


def targets(boxes):
    heat = np.zeros((1, GH, GW), np.float32)
    size, off = np.zeros((2, GH, GW), np.float32), np.zeros((2, GH, GW), np.float32)
    mask = np.zeros((1, GH, GW), np.float32)
    for x0, y0, x1, y1 in boxes:
        w, h = x1 - x0, y1 - y0
        cx, cy = (x0 + x1) / 2 / STRIDE, (y0 + y1) / 2 / STRIDE
        ix, iy = min(GW - 1, max(0, int(cx))), min(GH - 1, max(0, int(cy)))
        sigma = max(0.6, min(w, h) / STRIDE / 6)
        r = int(3 * sigma) + 1
        xs = np.arange(max(0, ix - r), min(GW, ix + r + 1))
        ys = np.arange(max(0, iy - r), min(GH, iy + r + 1))
        g = np.exp(-((xs - ix) ** 2 + (ys[:, None] - iy) ** 2) / (2 * sigma ** 2))
        area = heat[0, ys[0]:ys[-1] + 1, xs[0]:xs[-1] + 1]
        np.maximum(area, g, out=area)
        size[:, iy, ix] = math.log(max(w, 1) / STRIDE), math.log(max(h, 1) / STRIDE)
        off[:, iy, ix] = cx - ix, cy - iy
        mask[0, iy, ix] = 1
    return heat, size, off, mask


class Scenes(IterableDataset):
    def __iter__(self):
        cv2.setNumThreads(0)  # one thread a worker, or they fight over the cores
        info = get_worker_info()
        rng = random.Random((os.getpid() << 16) ^ int(time.time()) ^ (info.id if info else 0))
        while True:
            img, boxes = synth.scene(rng)
            yield (torch.from_numpy(img.transpose(2, 0, 1).copy()), *map(torch.from_numpy, targets(boxes)))


def conv(i, o, s=1, k=3, g=1):
    return nn.Sequential(nn.Conv2d(i, o, k, s, k // 2, groups=g, bias=False), nn.BatchNorm2d(o), nn.ReLU6(inplace=True))


def dw(i, o, s=1):
    return nn.Sequential(conv(i, i, s, 3, i), conv(i, o, 1, 1))


def up(x):
    return F.interpolate(x, scale_factor=2.0, mode="nearest")


class Detector(nn.Module):
    def __init__(self):
        super().__init__()
        self.stem = conv(3, 24, 2)
        self.c4 = nn.Sequential(dw(24, 48, 2), dw(48, 48))
        self.c8 = nn.Sequential(dw(48, 96, 2), dw(96, 96))
        self.c16 = nn.Sequential(dw(96, 144, 2), dw(144, 144), dw(144, 144))
        self.c32 = nn.Sequential(dw(144, 192, 2), dw(192, 192))
        self.l32, self.l16, self.l8, self.l4 = conv(192, 96, k=1), conv(144, 96, k=1), conv(96, 96, k=1), conv(48, 64, k=1)
        self.m16, self.m8, self.head = dw(96, 96), dw(96, 64), nn.Sequential(dw(64, 64), dw(64, 64))
        self.heat, self.size, self.off = nn.Conv2d(64, 1, 1), nn.Conv2d(64, 2, 1), nn.Conv2d(64, 2, 1)
        nn.init.constant_(self.heat.bias, -4.6)  # start by believing there is little to find

    def forward(self, x):
        a = self.c4(self.stem(x / 255.0 - 0.5))
        b = self.c8(a)
        c = self.c16(b)
        p = self.l32(self.c32(c))
        p = self.m16(up(p) + self.l16(c))
        p = self.m8(up(p) + self.l8(b))
        p = self.head(up(p) + self.l4(a))
        return self.heat(p), self.size(p), self.off(p)


class Exported(nn.Module):
    def __init__(self, model):
        super().__init__()
        self.model = model

    def forward(self, image):
        heat, size, off = self.model(image)
        heat = torch.sigmoid(heat)
        peaks = heat * (F.max_pool2d(heat, 3, 1, 1) == heat).float()
        return peaks, size, off


def losses(pred, heat, size, off, mask):
    p = torch.sigmoid(pred[0]).clamp(1e-4, 1 - 1e-4)
    pos = heat.eq(1).float()
    focal = -(torch.log(p) * (1 - p) ** 2 * pos + torch.log(1 - p) * p ** 2 * (1 - heat) ** 4 * (1 - pos)).sum()
    n = pos.sum().clamp(min=1)
    return focal / n, (F.l1_loss(pred[1] * mask, size * mask, reduction="sum")) / n, \
        (F.l1_loss(pred[2] * mask, off * mask, reduction="sum")) / n


def echo(x, heat, size, off, mask):
    """The same batch again, mirrored, its colour channels swapped and its light changed."""
    x = (x[:, torch.randperm(3, device=x.device)].flip(-1).float() * random.uniform(0.85, 1.15)).clamp(0, 255)
    heat, size, off, mask = (t.flip(-1) for t in (heat, size, off, mask))
    off = torch.cat([(1 - off[:, :1]) * mask, off[:, 1:]], 1)  # a mirrored cell's x offset counts back
    return x, heat, size, off, mask


def batches(loader, device):
    for batch in loader:
        batch = [t.to(device, non_blocking=True) for t in batch]
        yield batch
        yield echo(*batch)  # a second look costs a GPU step; a new scene costs far more


def decode(peaks, size, off, threshold=0.3):
    found = []
    ys, xs = np.nonzero(peaks[0] > threshold)
    for y, x in zip(ys, xs):
        cx, cy = (x + off[0, y, x]) * STRIDE, (y + off[1, y, x]) * STRIDE
        w, h = math.exp(size[0, y, x]) * STRIDE, math.exp(size[1, y, x]) * STRIDE
        found.append((peaks[0, y, x], cx - w / 2, cy - h / 2, cx + w / 2, cy + h / 2))
    return sorted(found, reverse=True)


def iou(a, b):
    x0, y0, x1, y1 = max(a[0], b[0]), max(a[1], b[1]), min(a[2], b[2]), min(a[3], b[3])
    inter = max(0, x1 - x0) * max(0, y1 - y0)
    return inter / max(1e-6, (a[2] - a[0]) * (a[3] - a[1]) + (b[2] - b[0]) * (b[3] - b[1]) - inter)


@torch.no_grad()
def evaluate(model, val, device, threshold=0.3):
    model.eval()
    exported = Exported(model)
    hit = found_total = truth_total = 0
    error = []
    for start in range(0, len(val), 64):
        batch = val[start:start + 64]
        x = torch.stack([torch.from_numpy(img.transpose(2, 0, 1).copy()) for img, _ in batch]).to(device).float()
        peaks, size, off = (t.float().cpu().numpy() for t in exported(x))
        for i, (_, boxes) in enumerate(batch):
            found = decode(peaks[i], size[i], off[i], threshold)
            unused = list(boxes)
            for _, *box in found:
                best = max(range(len(unused)), key=lambda k: iou(box, unused[k]), default=None)
                if best is not None and iou(box, unused[best]) >= 0.4:
                    t = unused.pop(best)
                    hit += 1
                    error.append(math.hypot((box[0] + box[2] - t[0] - t[2]) / 2, (box[1] + box[3] - t[1] - t[3]) / 2))
            found_total += len(found)
            truth_total += len(boxes)
    model.train()
    precision, recall = hit / max(1, found_total), hit / max(1, truth_total)
    return {"precision": round(precision, 4), "recall": round(recall, 4),
            "f1": round(2 * precision * recall / max(1e-9, precision + recall), 4),
            "centre_error_px": round(float(np.median(error)) if error else -1, 2)}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--out", default="out")
    parser.add_argument("--steps", type=int, default=40000)
    parser.add_argument("--minutes", type=float, default=40)
    parser.add_argument("--batch", type=int, default=128)
    parser.add_argument("--lr", type=float, default=4e-3)
    args = parser.parse_args()
    os.makedirs(args.out, exist_ok=True)
    device = "cuda" if torch.cuda.is_available() else "cpu"
    workers = os.cpu_count() or 4
    val = [synth.scene(random.Random(10_000_000 + i)) for i in range(1000)]
    loader = DataLoader(Scenes(), batch_size=args.batch, num_workers=workers, pin_memory=device == "cuda",
                        prefetch_factor=4, persistent_workers=True)
    model = Detector().to(device).train()
    print("parameters", sum(p.numel() for p in model.parameters()), "workers", workers, flush=True)
    opt = torch.optim.AdamW(model.parameters(), lr=args.lr, weight_decay=0.02)
    scaler = torch.amp.GradScaler(enabled=device == "cuda")
    started = time.time()
    for step, (x, heat, size, off, mask) in enumerate(batches(loader, device), 1):
        # Decayed by whichever runs out first, the steps or the time.
        progress = max(step / args.steps, (time.time() - started) / (args.minutes * 60))
        lr = args.lr * min(1.0, step / 500) * 0.5 * (1 + math.cos(math.pi * min(1.0, progress)))
        for group in opt.param_groups:
            group["lr"] = max(lr, args.lr * 0.01)
        with torch.autocast(device, dtype=torch.float16, enabled=device == "cuda"):
            pred = model(x.float())
        focal, size_loss, off_loss = losses(tuple(p.float() for p in pred), heat, size, off, mask)
        loss = focal + size_loss + off_loss
        opt.zero_grad(set_to_none=True)
        scaler.scale(loss).backward()
        scaler.unscale_(opt)
        torch.nn.utils.clip_grad_norm_(model.parameters(), 10)
        scaler.step(opt)
        scaler.update()
        if step % 200 == 0:
            rate = step / (time.time() - started)
            left = min((args.steps - step) / rate, args.minutes * 60 - (time.time() - started))
            print(f"step {step} loss {loss.item():.3f} (heat {focal.item():.3f} size {size_loss.item():.3f}) "
                  f"{rate:.1f} steps/s, {max(0, left) / 60:.0f} min left", flush=True)
        if step % 2000 == 0:
            print("val", step, evaluate(model, val, device), flush=True)
        if progress >= 1:
            break
    metrics = {"steps": step, "minutes": round((time.time() - started) / 60, 1),
               "val": {str(t): evaluate(model, val, device, t) for t in (0.2, 0.3, 0.45)},
               "parameters": sum(p.numel() for p in model.parameters())}
    print("final", metrics, flush=True)
    torch.save(model.state_dict(), os.path.join(args.out, "play_detector.pt"))
    exported = Exported(model.eval().cpu().float())
    torch.onnx.export(exported, torch.zeros(1, 3, synth.H, synth.W), os.path.join(args.out, "play_detector.onnx"),
                      input_names=["image"], output_names=["peaks", "size", "offset"], opset_version=17, dynamo=False)
    with open(os.path.join(args.out, "metrics.json"), "w") as f:
        json.dump(metrics, f, indent=2)


if __name__ == "__main__":
    main()
