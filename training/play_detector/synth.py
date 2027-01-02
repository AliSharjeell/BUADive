"""Made-up game scenes for the play detector: things to find, on backgrounds to ignore.

Everything here is drawn by this file. No screen of a real or benchmark game is used, so the
detector can be tested on those honestly.

    python synth.py preview.png [seed]     a sheet of scenes with their labels
"""
import math
import random

import cv2
import numpy as np

W, H = 416, 256
S = 64  # sprites are drawn on S x S and scaled into the scene


def colour(rng, vivid=True):
    hsv = np.uint8([[[rng.randrange(180), rng.randrange(120 if vivid else 0, 256),
                      rng.randrange(110 if vivid else 20, 256)]]])
    return tuple(int(c) for c in cv2.cvtColor(hsv, cv2.COLOR_HSV2BGR)[0, 0])


def shade(c, k):
    return tuple(int(max(0, min(255, v * k))) for v in c)


def noise(rng, w, h, cell):
    """Smooth value noise in 0..1."""
    nrng = np.random.default_rng(rng.randrange(1 << 30))
    small = nrng.random((max(2, h // cell), max(2, w // cell)), dtype=np.float32)
    return cv2.resize(small, (w, h), interpolation=cv2.INTER_CUBIC).clip(0, 1)


def mix(a, b, t):
    return (np.float32(a) + (np.float32(b) - np.float32(a)) * t[..., None]).astype(np.uint8)


# --- backgrounds: nothing in them is labelled ---------------------------------

def bg_solid(rng):
    return np.full((H, W, 3), colour(rng, rng.random() < 0.5), np.uint8)


def bg_gradient(rng):
    t = np.linspace(0, 1, H, dtype=np.float32)[:, None].repeat(W, 1)
    if rng.random() < 0.3:
        t = t.T if t.T.shape == (H, W) else np.linspace(0, 1, W, dtype=np.float32)[None].repeat(H, 0)
    return mix(colour(rng, False), colour(rng, False), t)


def bg_noise(rng):
    base = mix(colour(rng, rng.random() < 0.3), colour(rng, rng.random() < 0.3), noise(rng, W, H, rng.choice([24, 48, 96])))
    fine = noise(rng, W, H, rng.choice([3, 6, 12])) - 0.5
    return (base.astype(np.float32) + fine[..., None] * rng.uniform(10, 60)).clip(0, 255).astype(np.uint8)


def bg_tiles(rng):
    img = bg_solid(rng)
    c = colour(rng, rng.random() < 0.4)
    size = rng.randrange(12, 56)
    kind = rng.choice(["checker", "bricks", "stripes", "grid", "dots"])
    for row, y in enumerate(range(0, H, size)):
        for col, x in enumerate(range(-size, W, size)):
            if kind == "checker" and (row + col) % 2:
                cv2.rectangle(img, (x, y), (x + size, y + size), shade(c, 1), -1)
            elif kind == "bricks":
                off = (row % 2) * size // 2
                cv2.rectangle(img, (x + off, y), (x + off + size - 2, y + size // 2 - 2), shade(c, rng.uniform(0.85, 1.1)), -1)
                cv2.rectangle(img, (x + off + size // 2, y + size // 2), (x + off + size * 3 // 2 - 2, y + size - 2), shade(c, rng.uniform(0.85, 1.1)), -1)
            elif kind == "stripes" and col % 2:
                cv2.rectangle(img, (x, y), (x + size // 2, y + size), c, -1)
            elif kind == "grid":
                cv2.rectangle(img, (x, y), (x + size, y + size), c, 1)
            elif kind == "dots":
                cv2.circle(img, (x + size // 2, y + size // 2), max(1, size // 10), c, -1, cv2.LINE_AA)
    return img


def bg_road(rng):
    """A runner's view: sky, ground and a road going away, with lane lines and scenery."""
    img = bg_gradient(rng)
    horizon = rng.randrange(H // 5, H // 2)
    img[horizon:] = mix(colour(rng, False), colour(rng, False), noise(rng, W, H - horizon, 20))
    vx = W // 2 + rng.randrange(-30, 30)
    half_top, half_bottom = rng.randrange(8, 40), rng.randrange(W // 3, W // 2 + 60)
    road = np.array([(vx - half_top, horizon), (vx + half_top, horizon), (vx + half_bottom, H), (vx - half_bottom, H)])
    cv2.fillConvexPoly(img, road, shade(colour(rng, False), rng.uniform(0.5, 1.1)), cv2.LINE_AA)
    line = colour(rng, False)
    lanes = rng.choice([2, 3, 3, 4])
    for i in range(1, lanes):
        f = i / lanes * 2 - 1
        for k in range(8):
            a, b = (k + rng.random() * 0.3) / 8, (k + 0.5) / 8
            pa = (int(vx + f * (half_top + (half_bottom - half_top) * a * a)), int(horizon + (H - horizon) * a * a))
            pb = (int(vx + f * (half_top + (half_bottom - half_top) * b * b)), int(horizon + (H - horizon) * b * b))
            cv2.line(img, pa, pb, line, max(1, int(1 + 5 * a)), cv2.LINE_AA)
    for _ in range(rng.randrange(0, 12)):  # buildings and trees beside the road
        side = rng.choice([-1, 1])
        depth = rng.random()
        x = int(vx + side * (half_top + (half_bottom - half_top) * depth + rng.randrange(10, 90)))
        base = int(horizon + (H - horizon) * depth)
        height, width = int(20 + 140 * depth), int(8 + 50 * depth)
        cv2.rectangle(img, (x - width // 2, base - height), (x + width // 2, base), colour(rng, False), -1)
    return img


def bg_hills(rng):
    img = bg_gradient(rng)
    for layer in range(rng.randrange(1, 4)):
        base = H * (0.45 + 0.18 * layer) + rng.randrange(-20, 20)
        xs = np.linspace(0, W, 12)
        ys = [base - rng.random() * 60 for _ in xs]
        pts = np.array([(int(x), int(y)) for x, y in zip(xs, ys)] + [(W, H), (0, H)])
        cv2.fillPoly(img, [pts], colour(rng, rng.random() < 0.3), cv2.LINE_AA)
    for _ in range(rng.randrange(0, 12)):  # clouds
        c = shade(colour(rng, False), 1.2)
        x, y = rng.randrange(W), rng.randrange(H // 2)
        over = img.copy()
        cv2.ellipse(over, (x, y), (rng.randrange(20, 70), rng.randrange(6, 20)), 0, 0, 360, c, -1, cv2.LINE_AA)
        cv2.addWeighted(over, rng.uniform(0.25, 0.7), img, 0.6, 0, img)
    return img


def bg_space(rng):
    img = (bg_noise(rng).astype(np.float32) * rng.uniform(0.08, 0.35)).astype(np.uint8)
    for _ in range(rng.randrange(40, 300)):
        cv2.circle(img, (rng.randrange(W), rng.randrange(H)), rng.choice([0, 0, 0, 1]),
                   shade((255, 255, 255), rng.uniform(0.4, 1)), -1)
    return img


BACKGROUNDS = [bg_solid, bg_gradient, bg_noise, bg_noise, bg_tiles, bg_road, bg_hills, bg_space]


def scenery(rng, img):
    """Terrain, vines and poles: part of the world, not things to act on."""
    for _ in range(rng.choice([0, 0, 1, 2, 3, 5])):
        kind = rng.choice(["platform", "platform", "vine", "pole", "blob"])
        c = colour(rng, rng.random() < 0.3)
        if kind == "platform":
            x, y, w = rng.randrange(-60, W), rng.randrange(40, H), rng.randrange(60, 360)
            xs = np.linspace(x, x + w, 10)
            top = [(int(px), int(y + rng.randrange(-5, 6))) for px in xs]
            bottom = [(int(px), int(y + rng.randrange(12, 34))) for px in xs[::-1]]
            cv2.fillPoly(img, [np.array(top + bottom)], c, cv2.LINE_AA)
            cv2.polylines(img, [np.array(top)], False, shade(c, rng.uniform(0.5, 1.6)), rng.randrange(1, 4), cv2.LINE_AA)
        elif kind == "vine":
            x = rng.randrange(W)
            pts = [(int(x + 14 * math.sin(k * rng.uniform(0.5, 1.5))), k * 24) for k in range(12)]
            cv2.polylines(img, [np.array(pts)], False, c, rng.randrange(5, 18), cv2.LINE_AA)
        elif kind == "pole":
            x = rng.randrange(W)
            cv2.rectangle(img, (x, 0), (x + rng.randrange(3, 10), H), c, -1)
        else:
            over = img.copy()
            pts = np.array([(rng.randrange(W), rng.randrange(H)) for _ in range(rng.randrange(3, 7))])
            cv2.fillPoly(over, [cv2.convexHull(pts)], c, cv2.LINE_AA)
            cv2.addWeighted(over, rng.uniform(0.1, 0.4), img, 0.8, 0, img)


def hud(rng, img):
    """Score text, bars and panels at the edges: to be ignored."""
    for _ in range(rng.choice([0, 0, 1, 2, 3])):
        y = rng.choice([rng.randrange(4, 26), rng.randrange(H - 22, H - 2)])
        x = rng.randrange(2, W - 90)
        if rng.random() < 0.5:
            cv2.rectangle(img, (x - 3, y - 13), (x + rng.randrange(50, 150), y + 5), colour(rng, False), -1)
        words = rng.choice(["Score", "Wave", "Level", "Time", "Lives", "Shots", "Saved", "Goal", "Released"])
        cv2.putText(img, f"{words}: {rng.randrange(1000)}", (x, y), cv2.FONT_HERSHEY_SIMPLEX,
                    rng.uniform(0.35, 0.65), colour(rng, False), rng.choice([1, 1, 2]), cv2.LINE_AA)
    if rng.random() < 0.15:
        y = rng.randrange(H - 14, H - 6)
        cv2.rectangle(img, (10, y), (W - 10, y + 5), colour(rng, False), -1)
        cv2.rectangle(img, (10, y), (rng.randrange(20, W - 10), y + 5), colour(rng), -1)


# --- sprites: every one drawn is labelled -------------------------------------

def canvas():
    return np.zeros((S, S, 4), np.uint8)


def fill(img, shape, c, outline=None):
    pts = np.array(shape, np.int32)
    cv2.fillPoly(img, [pts], (*c, 255), cv2.LINE_AA)
    if outline:
        cv2.polylines(img, [pts], True, (*outline, 255), 2, cv2.LINE_AA)


def ellipse(img, centre, axes, c, angle=0, thickness=-1):
    cv2.ellipse(img, centre, axes, angle, 0, 360, (*c, 255), thickness, cv2.LINE_AA)


def eyes(img, rng, x, y, gap, r):
    for side in (-1, 1):
        ellipse(img, (x + side * gap, y), (r, r), (255, 255, 255))
        ellipse(img, (x + side * gap + rng.randrange(-1, 2), y), (max(1, r // 2), max(1, r // 2)), (10, 10, 10))


def creature(rng):
    img, body = canvas(), colour(rng, rng.random() < 0.7)
    rx, ry = rng.randrange(14, 26), rng.randrange(18, 30)
    ellipse(img, (32, 34), (rx, ry), body)
    if rng.random() < 0.7:
        ellipse(img, (32, 40), (rx * 2 // 3, ry * 2 // 3), colour(rng, False))
    eyes(img, rng, 32, 24, rng.randrange(5, 10), rng.randrange(3, 7))
    accent = colour(rng)
    if rng.random() < 0.6:
        fill(img, [(26, 30), (38, 30), (32, 38)], accent)
    for side in (-1, 1):
        if rng.random() < 0.7:
            ellipse(img, (32 + side * 10, 60), (8, 4), accent)
        if rng.random() < 0.35:
            fill(img, [(32 + side * rx, 30), (32 + side * 31, rng.randrange(14, 46)), (32 + side * rx, 40)], body)
    return img


def bird(rng):
    img, body = canvas(), colour(rng, rng.random() < 0.5)
    wing = rng.randrange(-22, 23)
    ellipse(img, (30, 36), (rng.randrange(18, 26), rng.randrange(8, 14)), body)
    fill(img, [(22, 36), (30, 36 - wing), (42, 34)], shade(body, rng.uniform(0.7, 1.3)))
    head = colour(rng) if rng.random() < 0.5 else body
    ellipse(img, (50, 30), (rng.randrange(7, 11),) * 2, head)
    fill(img, [(56, 28), (63, 31), (56, 34)], colour(rng))
    ellipse(img, (52, 28), (2, 2), (255, 255, 255))
    fill(img, [(8, 30), (16, 36), (8, 44)], body)
    return img


def ball(rng):
    img, c = canvas(), colour(rng)
    r = rng.randrange(22, 30)
    ellipse(img, (32, 34), (r, int(r * rng.uniform(0.85, 1.1))), c)
    ellipse(img, (24, 24), (r // 4, r // 5), shade(c, 1.6))
    if rng.random() < 0.6:
        cv2.line(img, (32, 34 - r), (36, 34 - r - 8), (40, 90, 60, 255), 3, cv2.LINE_AA)
        ellipse(img, (42, 34 - r - 4), (7, 3), (50, 150, 60), -25)
    if rng.random() < 0.25:  # a cut or striped fruit
        ellipse(img, (32, 34), (r - 6, r - 6), shade(c, 1.35))
        for a in range(0, 360, 45):
            cv2.line(img, (32, 34), (int(32 + (r - 7) * math.cos(math.radians(a))), int(34 + (r - 7) * math.sin(math.radians(a)))), (*shade(c, 0.9), 255), 1, cv2.LINE_AA)
    return img


def coin(rng):
    img = canvas()
    c = rng.choice([(40, 200, 250), (60, 180, 230), (200, 200, 210), colour(rng)])
    rx = rng.randrange(12, 28)
    ellipse(img, (32, 32), (rx, 28), c)
    ellipse(img, (32, 32), (max(2, rx - 6), 21), shade(c, 0.75), thickness=3)
    if rng.random() < 0.5:
        cv2.putText(img, rng.choice("$*1C+"), (24, 41), cv2.FONT_HERSHEY_SIMPLEX, 0.9, (*shade(c, 0.6), 255), 2, cv2.LINE_AA)
    return img


def bomb(rng):
    img = canvas()
    dark = shade(colour(rng, False), 0.25)
    ellipse(img, (30, 38), (22, 22), dark)
    ellipse(img, (22, 30), (6, 4), shade(dark, 3), -30)
    cv2.line(img, (42, 22), (50, 10), (60, 90, 130, 255), 3, cv2.LINE_AA)
    ellipse(img, (52, 8), (6, 6), rng.choice([(0, 160, 255), (0, 220, 255), (40, 60, 255)]))
    if rng.random() < 0.4:
        cv2.line(img, (20, 30), (40, 48), (40, 40, 230, 255), 5, cv2.LINE_AA)
        cv2.line(img, (40, 30), (20, 48), (40, 40, 230, 255), 5, cv2.LINE_AA)
    return img


def star(rng, points=None, inner=None):
    img, c = canvas(), colour(rng)
    n = points or rng.randrange(5, 11)
    r = inner or rng.uniform(0.4, 0.7)
    pts = [(int(32 + 30 * (1 if i % 2 == 0 else r) * math.sin(math.pi * i / n)),
            int(32 - 30 * (1 if i % 2 == 0 else r) * math.cos(math.pi * i / n))) for i in range(2 * n)]
    fill(img, pts, c, shade(c, 0.5) if rng.random() < 0.5 else None)
    return img


def spikes(rng):
    img, c = canvas(), colour(rng, rng.random() < 0.4)
    n = rng.randrange(2, 6)
    step = 60 // n
    for i in range(n):
        fill(img, [(2 + i * step, 58), (2 + i * step + step // 2, rng.randrange(6, 30)), (2 + (i + 1) * step, 58)], c, shade(c, 0.5))
    return img


def crate(rng):
    img, c = canvas(), colour(rng, rng.random() < 0.6)
    x0, y0 = rng.randrange(2, 12), rng.randrange(2, 14)
    fill(img, [(x0, y0), (64 - x0, y0), (64 - x0, 62), (x0, 62)], c, shade(c, 0.5))
    style = rng.choice(["cross", "bricks", "plain", "panel"])
    if style == "cross":
        cv2.line(img, (x0, y0), (64 - x0, 62), (*shade(c, 0.6), 255), 4, cv2.LINE_AA)
        cv2.line(img, (64 - x0, y0), (x0, 62), (*shade(c, 0.6), 255), 4, cv2.LINE_AA)
    elif style == "bricks":
        for y in range(y0 + 10, 60, 12):
            cv2.line(img, (x0, y), (64 - x0, y), (*shade(c, 0.6), 255), 2)
    elif style == "panel":
        cv2.rectangle(img, (x0 + 7, y0 + 7), (57 - x0, 55), (*shade(c, 1.25), 255), -1)
    return img


def barrier(rng):
    img, a, b = canvas(), colour(rng), rng.choice([(255, 255, 255), (20, 20, 20), colour(rng)])
    top, bottom = rng.randrange(14, 30), rng.randrange(38, 48)
    cv2.rectangle(img, (2, top), (62, bottom), (*a, 255), -1)
    for x in range(-20, 64, 16):
        fill(img, [(max(2, x), bottom), (max(2, min(62, x + 12)), top), (max(2, min(62, x + 20)), top), (max(2, min(62, x + 8)), bottom)], b)
    for x in (10, 50):
        cv2.rectangle(img, (x, bottom), (x + 4, 62), (*shade(a, 0.6), 255), -1)
    return img


def vehicle(rng):
    img, c = canvas(), colour(rng, rng.random() < 0.7)
    fill(img, [(8, 6), (56, 6), (60, 12), (60, 54), (4, 54), (4, 12)], c, shade(c, 0.5))
    cv2.rectangle(img, (12, 14), (52, rng.randrange(26, 36)), (*shade(colour(rng, False), 1.1), 255), -1)
    for x in (14, 50):
        ellipse(img, (x, 45), (5, 5), (180, 240, 255))
        ellipse(img, (x, 58), (7, 5), (20, 20, 20))
    return img


def gem(rng):
    img, c = canvas(), colour(rng)
    fill(img, [(32, 2), (58, 24), (32, 62), (6, 24)], c, shade(c, 0.6))
    fill(img, [(32, 2), (42, 24), (32, 62), (22, 24)], shade(c, 1.35))
    return img


def heart(rng):
    img, c = canvas(), colour(rng)
    ellipse(img, (20, 22), (16, 16), c)
    ellipse(img, (44, 22), (16, 16), c)
    fill(img, [(5, 28), (59, 28), (32, 60)], c)
    return img


def ghost(rng):
    img, c = canvas(), colour(rng)
    ellipse(img, (32, 30), (24, 26), c)
    cv2.rectangle(img, (8, 30), (56, 52), (*c, 255), -1)
    for i in range(4):
        ellipse(img, (14 + 12 * i, 52), (6, 9), c)
    eyes(img, rng, 32, 28, 10, 7)
    return img


def mushroom(rng):
    img, c = canvas(), colour(rng)
    cv2.rectangle(img, (22, 32), (42, 60), (*shade(colour(rng, False), 1.2), 255), -1)
    cv2.ellipse(img, (32, 34), (28, 26), 0, 180, 360, (*c, 255), -1, cv2.LINE_AA)
    for _ in range(rng.randrange(0, 4)):
        ellipse(img, (rng.randrange(14, 50), rng.randrange(14, 30)), (5, 4), (255, 255, 255))
    return img


def person(rng):
    img, skin, shirt = canvas(), rng.choice([(140, 180, 240), (80, 120, 170), colour(rng)]), colour(rng)
    ellipse(img, (32, 12), (10, 10), skin)
    fill(img, [(22, 22), (42, 22), (44, 42), (20, 42)], shirt)
    leg = shade(colour(rng, False), 0.6)
    spread = rng.randrange(0, 14)
    for side in (-1, 1):
        cv2.line(img, (32 + side * 6, 42), (32 + side * (6 + spread), 62), (*leg, 255), 7, cv2.LINE_AA)
        cv2.line(img, (32 + side * 10, 26), (32 + side * (16 + rng.randrange(8)), rng.randrange(14, 44)), (*shirt, 255), 5, cv2.LINE_AA)
    return img


def rock(rng):
    img, c = canvas(), colour(rng, False)
    pts = [(int(32 + rng.uniform(18, 30) * math.cos(a)), int(34 + rng.uniform(16, 28) * math.sin(a)))
           for a in np.linspace(0, 2 * math.pi, rng.randrange(7, 12), endpoint=False)]
    fill(img, pts, c, shade(c, 0.5))
    return img


def composite(rng):
    """Something unheard of: a few shapes stuck together."""
    img = canvas()
    for _ in range(rng.randrange(2, 6)):
        c = colour(rng)
        kind = rng.randrange(3)
        x, y = rng.randrange(16, 48), rng.randrange(16, 48)
        if kind == 0:
            ellipse(img, (x, y), (rng.randrange(6, 16), rng.randrange(6, 16)), c, rng.randrange(180))
        elif kind == 1:
            w, h = rng.randrange(8, 28), rng.randrange(8, 28)
            fill(img, [(x - w // 2, y - h // 2), (x + w // 2, y - h // 2), (x + w // 2, y + h // 2), (x - w // 2, y + h // 2)], c)
        else:
            pts = np.array([(rng.randrange(2, 62), rng.randrange(2, 62)) for _ in range(4)])
            fill(img, cv2.convexHull(pts)[:, 0].tolist(), c)
    return img


def tile(rng):
    img, c = canvas(), rng.choice([(245, 245, 245), colour(rng, False), colour(rng)])
    fill(img, [(6, 4), (58, 4), (60, 8), (60, 56), (58, 60), (6, 60), (4, 56), (4, 8)], c, shade(c, 0.5))
    cv2.putText(img, rng.choice("AKQJ2345789XO#?"), (16, 46), cv2.FONT_HERSHEY_SIMPLEX, 1.3,
                (*colour(rng), 255), 3, cv2.LINE_AA)
    return img


SPRITES = [creature, creature, bird, bird, ball, ball, coin, bomb, star, spikes, crate, barrier, vehicle,
           gem, heart, ghost, mushroom, person, rock, composite, composite, tile]


def transform(rng, sprite, w, h):
    if rng.random() < 0.5:
        sprite = sprite[:, ::-1]
    if rng.random() < 0.35:
        m = cv2.getRotationMatrix2D((S / 2, S / 2), rng.uniform(-35, 35) if rng.random() < 0.8 else rng.uniform(0, 360), 0.85)
        sprite = cv2.warpAffine(sprite, m, (S, S))
    ys, xs = np.nonzero(sprite[..., 3] > 100)
    if len(xs) == 0:
        return None
    sprite = sprite[ys.min():ys.max() + 1, xs.min():xs.max() + 1]
    aspect = sprite.shape[1] / sprite.shape[0]
    long = max(w, h)
    size = (max(3, int(long if aspect >= 1 else long * aspect)), max(3, int(long / aspect if aspect >= 1 else long)))
    sprite = cv2.resize(np.ascontiguousarray(sprite), size, interpolation=cv2.INTER_AREA)
    if rng.random() < 0.06:  # motion blur
        k = rng.randrange(3, 9)
        kernel = np.zeros((k, k), np.float32)
        cv2.line(kernel, (0, rng.randrange(k)), (k - 1, rng.randrange(k)), 1.0, 1)
        sprite = cv2.filter2D(sprite, -1, kernel / max(1e-6, kernel.sum()))
    if rng.random() < 0.5:  # light from above and some grain, as painted sprites have
        h, w = sprite.shape[:2]
        light = np.linspace(rng.uniform(1.0, 1.35), rng.uniform(0.6, 1.0), h, dtype=np.float32)[:, None]
        grain = 1 + (noise(rng, w, h, rng.choice([2, 4])) - 0.5) * rng.uniform(0, 0.4)
        rgb = sprite[..., :3].astype(np.float32) * (light * grain)[..., None]
        sprite = np.dstack([rgb.clip(0, 255).astype(np.uint8), sprite[..., 3]])
    if rng.random() < 0.25:  # a dark or light outline
        sprite = np.ascontiguousarray(np.pad(sprite, ((1, 1), (1, 1), (0, 0))))
        edge = (cv2.dilate(sprite[..., 3], np.ones((3, 3), np.uint8)) > 100) & (sprite[..., 3] <= 100)
        sprite[edge] = (*shade(colour(rng, False), rng.choice([0.2, 0.2, 1.4])), 255)
    return sprite


def paste(img, owner, sprite, x, y, index, alpha_scale=1.0):
    h, w = sprite.shape[:2]
    x0, y0 = int(x - w / 2), int(y - h / 2)
    cx0, cy0, cx1, cy1 = max(0, x0), max(0, y0), min(W, x0 + w), min(H, y0 + h)
    if cx1 - cx0 < 2 or cy1 - cy0 < 2:
        return None
    part = sprite[cy0 - y0:cy1 - y0, cx0 - x0:cx1 - x0]
    alpha = part[..., 3:4].astype(np.float32) / 255 * alpha_scale
    roi = img[cy0:cy1, cx0:cx1]
    roi[:] = (roi + (part[..., :3].astype(np.float32) - roi) * alpha).astype(np.uint8)
    solid = part[..., 3] > 100
    owner[cy0:cy1, cx0:cx1][solid] = index
    # The box of what is on screen, and how much of the sprite that is.
    ys, xs = np.nonzero(solid)
    if len(xs) == 0:
        return None
    seen = solid.sum() / max(1, (sprite[..., 3] > 100).sum())
    return [cx0 + xs.min(), cy0 + ys.min(), cx0 + xs.max() + 1, cy0 + ys.max() + 1], seen, int(solid.sum())


def shadow(img, x, y, w, h, rng):
    over = img.copy()
    cv2.ellipse(over, (int(x), int(y + h * 0.48)), (max(2, int(w * 0.5)), max(1, int(h * 0.1))), 0, 0, 360, (0, 0, 0), -1, cv2.LINE_AA)
    cv2.addWeighted(over, rng.uniform(0.2, 0.5), img, 0.7, 0, img)


def placements(rng, road):
    """(kind, x, y, size) for the things of one scene."""
    mode = rng.choice(["road", "road", "free"] if road else ["free", "free", "rows", "grid", "swarm"])
    kinds = [rng.choice(SPRITES) for _ in range(rng.randrange(1, 5))]
    seeds = [rng.randrange(1 << 30) for _ in kinds]  # the same seed draws the same look
    pick = lambda: rng.randrange(len(kinds))
    base = math.exp(rng.uniform(math.log(9), math.log(72)))
    things = []
    if mode == "road":
        horizon = H * rng.uniform(0.25, 0.45)
        for _ in range(rng.randrange(1, 12)):
            depth = rng.random() ** 0.7
            y = horizon + (H - horizon) * depth
            x = W / 2 + rng.choice([-1, 0, 0, 1]) * (20 + 130 * depth) + rng.uniform(-10, 10)
            things.append((pick(), x, y - (8 + 40 * depth) / 2, 8 + 80 * depth * rng.uniform(0.7, 1.2)))
        things.sort(key=lambda t: t[2])
    elif mode == "rows":
        for _ in range(rng.randrange(1, 4)):
            y, x = rng.uniform(20, H - 10), rng.uniform(0, W / 2)
            kind = pick()
            for _ in range(rng.randrange(2, 12)):
                things.append((kind, x, y + rng.uniform(-3, 3), base * rng.uniform(0.9, 1.1)))
                x += base * rng.uniform(0.9, 2.2)
    elif mode == "grid":
        step = base * rng.uniform(1.05, 1.9)
        x0, y0 = rng.uniform(10, W / 2), rng.uniform(10, H / 2)
        for row in range(rng.randrange(2, 7)):
            for col in range(rng.randrange(2, 9)):
                if rng.random() < 0.65 and x0 + col * step < W and y0 + row * step < H:
                    things.append((pick(), x0 + col * step, y0 + row * step, base))
    else:
        count = rng.randrange(12, 40) if mode == "swarm" else rng.randrange(0, 14)
        for _ in range(count):
            size = base * (rng.uniform(0.9, 1.1) if mode == "swarm" else math.exp(rng.uniform(-0.6, 0.6)))
            if mode == "swarm":
                size = min(size, 30)
            things.append((pick(), rng.uniform(0, W), rng.uniform(0, H), size))
    return kinds, seeds, things


def scene(rng):
    """One picture (H x W x 3, BGR) and the boxes [x0, y0, x1, y1] of the things on it."""
    background = rng.choice(BACKGROUNDS)
    img = background(rng)
    if background is not bg_road:
        scenery(rng, img)
    kinds, seeds, things = placements(rng, background is bg_road)
    owner = np.full((H, W), -1, np.int16)
    drawn, looks = [], {}
    for kind, x, y, size in things:
        if kind not in looks or rng.random() < 0.15:  # mostly the same look, as in a game
            looks[kind] = kinds[kind](random.Random(seeds[kind] + (rng.randrange(3) if rng.random() < 0.3 else 0)))
        sprite = transform(rng, looks[kind], size, size)
        if sprite is None:
            continue
        if rng.random() < 0.1:
            shadow(img, x, y, sprite.shape[1], sprite.shape[0], rng)
        alpha = rng.uniform(0.6, 0.9) if rng.random() < 0.04 else 1.0
        placed = paste(img, owner, sprite, x, y, len(drawn), alpha)
        if placed:
            drawn.append(placed)
    left = np.bincount(owner[owner >= 0], minlength=len(drawn))
    boxes = [box for index, (box, seen, area) in enumerate(drawn)
             if seen > 0.35 and left[index] > 0.45 * area and box[2] - box[0] >= 4 and box[3] - box[1] >= 4]
    if rng.random() < 0.6:
        hud(rng, img)
    return degrade(rng, img), np.array(boxes, np.float32).reshape(-1, 4)


def degrade(rng, img):
    """What capture, scaling and streaming do to a picture."""
    if rng.random() < 0.5:
        img = (img.astype(np.float32) * rng.uniform(0.75, 1.2) + rng.uniform(-20, 20)).clip(0, 255).astype(np.uint8)
    if rng.random() < 0.2:
        f = rng.uniform(0.5, 0.85)
        img = cv2.resize(cv2.resize(img, None, fx=f, fy=f), (W, H))
    if rng.random() < 0.3:
        ok, data = cv2.imencode(".jpg", img, [cv2.IMWRITE_JPEG_QUALITY, rng.randrange(35, 90)])
        img = cv2.imdecode(data, cv2.IMREAD_COLOR)
    if rng.random() < 0.1:
        img = img[..., rng.choice([[0, 1, 2], [2, 1, 0], [1, 2, 0]])]
    return np.ascontiguousarray(img)


def preview(path, seed=0, count=12):
    sheet = []
    for i in range(count):
        img, boxes = scene(random.Random(seed * 1000 + i))
        for x0, y0, x1, y1 in boxes.astype(int):
            cv2.rectangle(img, (x0, y0), (x1, y1), (255, 0, 255), 1)
        sheet.append(img)
    rows = [np.hstack(sheet[i:i + 3]) for i in range(0, count, 3)]
    cv2.imwrite(path, np.vstack(rows))


if __name__ == "__main__":
    import sys
    preview(sys.argv[1], int(sys.argv[2]) if len(sys.argv) > 2 else 0)
