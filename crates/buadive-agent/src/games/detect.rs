//! The play detector finds the things in a game picture in a few milliseconds, so a `play` script
//! can act on them where colour alone cannot tell them from the background. The network is trained
//! by `training/play_detector` on scenes drawn in code. It says where things are, not what they
//! are, so things that look alike are given the same `kind` here and each is followed from frame
//! to frame.

use anyhow::{anyhow, Result};
use ort::session::Session;
use ort::value::Tensor;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const MODEL: &[u8] = include_bytes!("../../models/play_detector.onnx");
/// The size of picture the network takes.
const IN_W: usize = 416;
const IN_H: usize = 256;
/// Input pixels to one cell of what it gives back.
const STRIDE: usize = 4;
const CONFIDENT: f32 = 0.4;
const MOST: usize = 64;
const MOST_KINDS: usize = 32;
/// Share of their colours two things have in common to be of one kind.
const ALIKE: f32 = 0.6;
/// A thing unseen this long is forgotten. One seen again sooner keeps its number.
const FORGOTTEN: Duration = Duration::from_millis(500);

/// A box in frame pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Found {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub score: f32,
}

static SESSION: Mutex<Option<Session>> = Mutex::new(None);

fn with_session<T>(run: impl FnOnce(&mut Session) -> Result<T>) -> Result<T> {
    let mut held = SESSION.lock().unwrap_or_else(|e| e.into_inner());
    if held.is_none() {
        *held = Some(open()?);
    }
    run(held.as_mut().expect("just opened"))
}

fn open() -> Result<Session> {
    // The voice pack is where the app puts ONNX Runtime.
    let pack = buadive_core::paths::local_data_root().unwrap_or_default().join("BUADive-Computer").join("voice-0.6");
    let env = buadive_voice::onnx_environment(&pack.join("play_detector.onnx"))?;
    // Four threads that sleep between frames: the game needs the rest of the machine.
    Session::builder(&env)
        .map_err(|e| anyhow!("Session::builder: {e}"))?
        .with_intra_threads(4)
        .map_err(|e| anyhow!("with_intra_threads: {e}"))?
        .with_intra_op_spinning(false)
        .map_err(|e| anyhow!("with_intra_op_spinning: {e}"))?
        .commit_from_memory(MODEL)
        .map_err(|e| anyhow!("the play detector does not load: {e}"))
}

/// Loads the network ahead of the first frame.
pub(crate) fn warm_up() {
    let _ = with_session(|_| Ok(()));
}

/// Where a part of the frame lies in the network's picture.
struct Fit {
    area: (usize, usize, usize, usize),
    /// Size the area is drawn at, and the bars left of and above it.
    size: (usize, usize),
    pad: (usize, usize),
}

/// The area `(x0, y0, x1, y1)` of a BGRA frame as the network takes it: planes of blue, green and
/// red, scaled to fit with its shape kept.
fn letterbox(frame: &[u8], width: usize, area: (usize, usize, usize, usize)) -> (Vec<f32>, Fit) {
    let (x0, y0, x1, y1) = area;
    let (aw, ah) = (x1 - x0, y1 - y0);
    let scale = (IN_W as f32 / aw as f32).min(IN_H as f32 / ah as f32).min(2.0);
    let w = ((aw as f32 * scale).round() as usize).clamp(1, IN_W);
    let h = ((ah as f32 * scale).round() as usize).clamp(1, IN_H);
    let pad = ((IN_W - w) / 2, (IN_H - h) / 2);
    // The source pixels behind each destination pixel are averaged.
    let spans = |to: usize, from: usize| -> Vec<(usize, usize)> {
        (0..to).map(|d| (d * from / to, ((d + 1) * from / to).max(d * from / to + 1))).collect()
    };
    let (cols, rows) = (spans(w, aw), spans(h, ah));
    let plane = IN_W * IN_H;
    let mut input = vec![0.0f32; 3 * plane];
    let mut sum = [0.0f32; 3];
    for (dy, &(top, bottom)) in rows.iter().enumerate() {
        for (dx, &(left, right)) in cols.iter().enumerate() {
            let mut total = [0u32; 3];
            for sy in top..bottom {
                let row = ((y0 + sy) * width + x0) * 4;
                for pixel in frame[row + left * 4..row + right * 4].chunks_exact(4) {
                    for (t, &v) in total.iter_mut().zip(pixel) {
                        *t += v as u32;
                    }
                }
            }
            let n = ((bottom - top) * (right - left)) as f32;
            let at = (pad.1 + dy) * IN_W + pad.0 + dx;
            for c in 0..3 {
                let value = total[c] as f32 / n;
                input[c * plane + at] = value;
                sum[c] += value;
            }
        }
    }
    // The bars take the picture's average colour, so their edges draw no attention.
    for c in 0..3 {
        let mean = sum[c] / (w * h) as f32;
        for (at, value) in input[c * plane..(c + 1) * plane].iter_mut().enumerate() {
            let (x, y) = (at % IN_W, at / IN_W);
            if x < pad.0 || x >= pad.0 + w || y < pad.1 || y >= pad.1 + h {
                *value = mean;
            }
        }
    }
    (input, Fit { area, size: (w, h), pad })
}

fn overlap(a: &Found, b: &Found) -> f32 {
    let wide = (a.right.min(b.right) - a.left.max(b.left)).max(0.0);
    let high = (a.bottom.min(b.bottom) - a.top.max(b.top)).max(0.0);
    let both = wide * high;
    both / ((a.right - a.left) * (a.bottom - a.top) + (b.right - b.left) * (b.bottom - b.top) - both).max(1e-6)
}

/// The network's grids as boxes in frame pixels, surest first. `size` and `offset` hold a plane
/// for x and then one for y.
fn decode(peaks: &[f32], size: &[f32], offset: &[f32], fit: &Fit) -> Vec<Found> {
    let (gw, cells) = (IN_W / STRIDE, IN_W / STRIDE * (IN_H / STRIDE));
    let (x0, y0, x1, y1) = fit.area;
    let sx = (x1 - x0) as f32 / fit.size.0 as f32;
    let sy = (y1 - y0) as f32 / fit.size.1 as f32;
    let mut found = Vec::new();
    for (i, &score) in peaks.iter().enumerate().take(cells) {
        if score < CONFIDENT {
            continue;
        }
        let x = ((i % gw) as f32 + offset[i]) * STRIDE as f32 - fit.pad.0 as f32;
        let y = ((i / gw) as f32 + offset[cells + i]) * STRIDE as f32 - fit.pad.1 as f32;
        if !(0.0..fit.size.0 as f32).contains(&x) || !(0.0..fit.size.1 as f32).contains(&y) {
            continue;
        }
        let w = size[i].min(6.0).exp() * STRIDE as f32;
        let h = size[cells + i].min(6.0).exp() * STRIDE as f32;
        found.push(Found {
            left: (x0 as f32 + (x - w / 2.0) * sx).max(x0 as f32),
            top: (y0 as f32 + (y - h / 2.0) * sy).max(y0 as f32),
            right: (x0 as f32 + (x + w / 2.0) * sx).min(x1 as f32),
            bottom: (y0 as f32 + (y + h / 2.0) * sy).min(y1 as f32),
            score,
        });
    }
    found.sort_by(|a, b| b.score.total_cmp(&a.score));
    // The network keeps one peak in a neighbourhood; a large thing can still have two.
    let mut kept: Vec<Found> = Vec::new();
    for candidate in found {
        if kept.len() < MOST && kept.iter().all(|k| overlap(k, &candidate) < 0.5) {
            kept.push(candidate);
        }
    }
    kept
}

/// The things in the area `(x0, y0, x1, y1)` of a BGRA frame, surest first.
pub(crate) fn find(frame: &[u8], width: usize, area: (usize, usize, usize, usize)) -> Result<Vec<Found>> {
    let (input, fit) = letterbox(frame, width, area);
    with_session(|session| {
        let image = Tensor::from_array(([1usize, 3, IN_H, IN_W], input))?;
        let outputs = session.run(ort::inputs!["image" => image])?;
        let (_, peaks) = outputs["peaks"].try_extract_tensor::<f32>()?;
        let (_, size) = outputs["size"].try_extract_tensor::<f32>()?;
        let (_, offset) = outputs["offset"].try_extract_tensor::<f32>()?;
        let cells = IN_W / STRIDE * (IN_H / STRIDE);
        anyhow::ensure!(
            peaks.len() == cells && size.len() == 2 * cells && offset.len() == 2 * cells,
            "the play detector gave the wrong shapes"
        );
        Ok(decode(peaks, size, offset, &fit))
    })
}

/// The colours in the middle of a box: their average as 0xRRGGBB, and a histogram of them.
fn colours(frame: &[u8], width: usize, found: &Found) -> (i64, [f32; 64]) {
    let height = frame.len() / 4 / width.max(1);
    let middle = |low: f32, high: f32, end: usize| {
        let (centre, half) = ((low + high) / 2.0, (high - low) * 0.3);
        let from = ((centre - half).max(0.0) as usize).min(end.saturating_sub(1));
        let to = ((centre + half).ceil() as usize).clamp(from + 1, end.max(from + 1));
        (from, to, ((to - from) / 16).max(1))
    };
    let (x0, x1, step_x) = middle(found.left, found.right, width);
    let (y0, y1, step_y) = middle(found.top, found.bottom, height);
    let (mut sum, mut histogram, mut n) = ([0u32; 3], [0.0f32; 64], 0u32);
    for y in (y0..y1).step_by(step_y) {
        for x in (x0..x1).step_by(step_x) {
            let i = (y * width + x) * 4;
            let rgb = [frame[i + 2], frame[i + 1], frame[i]];
            // Each value is shared between the two levels nearest it, so that a colour a shade
            // off does not count as another one.
            let levels = rgb.map(|v| {
                let place = v as f32 * 3.0 / 255.0;
                let low = (place as usize).min(2);
                [(low, 1.0 - (place - low as f32)), (low + 1, place - low as f32)]
            });
            for (r, wr) in levels[0] {
                for (g, wg) in levels[1] {
                    for (b, wb) in levels[2] {
                        histogram[r * 16 + g * 4 + b] += wr * wg * wb;
                    }
                }
            }
            for (s, v) in sum.iter_mut().zip(rgb) {
                *s += v as u32;
            }
            n += 1;
        }
    }
    let n = n.max(1);
    histogram.iter_mut().for_each(|h| *h /= n as f32);
    let colour = sum.iter().fold(0i64, |c, &s| c << 8 | (s / n) as i64);
    (colour, histogram)
}

/// A thing in view, in frame pixels; `vx` and `vy` in pixels a second.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Thing {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub score: f32,
    pub colour: i64,
    pub kind: i64,
    pub id: i64,
    pub vx: f32,
    pub vy: f32,
}

struct Track {
    id: i64,
    kind: i64,
    x: f32,
    y: f32,
    velocity: Option<(f32, f32)>,
    seen: Instant,
}

/// What the things of one game have looked like and where they were.
#[derive(Default)]
pub(crate) struct Tracker {
    kinds: Vec<[f32; 64]>,
    tracks: Vec<Track>,
    numbered: i64,
}

impl Tracker {
    fn kind(&mut self, histogram: [f32; 64]) -> i64 {
        let common = |other: &[f32; 64]| histogram.iter().zip(other).map(|(a, b)| a.min(*b)).sum::<f32>();
        let best = self.kinds.iter().map(common).enumerate().max_by(|a, b| a.1.total_cmp(&b.1));
        match best {
            Some((index, share)) if share >= ALIKE || self.kinds.len() >= MOST_KINDS => index as i64,
            _ => {
                self.kinds.push(histogram);
                self.kinds.len() as i64 - 1
            }
        }
    }

    /// Numbers and groups what was found in the frame captured `at`.
    pub(crate) fn follow(&mut self, found: &[Found], frame: &[u8], width: usize, at: Instant) -> Vec<Thing> {
        self.tracks.retain(|t| at.saturating_duration_since(t.seen) <= FORGOTTEN);
        let mut taken = vec![false; self.tracks.len()];
        let mut things = Vec::with_capacity(found.len());
        for seen in found {
            let (colour, histogram) = colours(frame, width, seen);
            let kind = self.kind(histogram);
            let (x, y) = ((seen.left + seen.right) / 2.0, (seen.top + seen.bottom) / 2.0);
            let (w, h) = (seen.right - seen.left, seen.bottom - seen.top);
            // The nearest of its kind to where each was heading.
            let mut best: Option<(usize, f32)> = None;
            for (i, track) in self.tracks.iter().enumerate().take(taken.len()) {
                if taken[i] || track.kind != kind {
                    continue;
                }
                let dt = at.saturating_duration_since(track.seen).as_secs_f32();
                let (vx, vy) = track.velocity.unwrap_or_default();
                let off = (x - track.x - vx * dt).hypot(y - track.y - vy * dt);
                let reach = w.max(h) * 1.5 + 24.0 + vx.hypot(vy) * dt * 0.5;
                if off <= reach && best.is_none_or(|(_, nearest)| off < nearest) {
                    best = Some((i, off));
                }
            }
            let (id, velocity) = match best {
                Some((i, _)) => {
                    taken[i] = true;
                    let track = &mut self.tracks[i];
                    let dt = at.saturating_duration_since(track.seen).as_secs_f32();
                    if dt > 0.005 {
                        let (vx, vy) = ((x - track.x) / dt, (y - track.y) / dt);
                        track.velocity = Some(match track.velocity {
                            Some((px, py)) => ((px + vx) / 2.0, (py + vy) / 2.0),
                            None => (vx, vy),
                        });
                        (track.x, track.y, track.seen) = (x, y, at);
                    }
                    (track.id, track.velocity.unwrap_or_default())
                }
                None => {
                    self.numbered += 1;
                    self.tracks.push(Track { id: self.numbered, kind, x, y, velocity: None, seen: at });
                    (self.numbered, (0.0, 0.0))
                }
            };
            things.push(Thing { x, y, w, h, score: seen.score, colour, kind, id, vx: velocity.0, vy: velocity.1 });
        }
        things
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A BGRA frame of one colour with squares `(x, y, side, rgb)` on it.
    fn frame(width: usize, height: usize, squares: &[(usize, usize, usize, u32)]) -> Vec<u8> {
        let mut out = [40u8, 40, 40, 255].repeat(width * height);
        for &(x, y, side, rgb) in squares {
            for py in y..y + side {
                for px in x..x + side {
                    let i = (py * width + px) * 4;
                    (out[i], out[i + 1], out[i + 2]) = (rgb as u8, (rgb >> 8) as u8, (rgb >> 16) as u8);
                }
            }
        }
        out
    }

    fn square(x: f32, y: f32, side: f32) -> Found {
        Found { left: x, top: y, right: x + side, bottom: y + side, score: 0.9 }
    }

    #[test]
    fn boxes_come_back_in_frame_pixels() {
        // An 832 x 400 area is drawn at half size, with bars above and below.
        let picture = frame(900, 500, &[]);
        let (input, fit) = letterbox(&picture, 900, (60, 80, 892, 480));
        assert_eq!((fit.size, fit.pad), ((416, 200), (0, 28)));
        assert_eq!(input.len(), 3 * IN_W * IN_H);
        let cells = IN_W / STRIDE * (IN_H / STRIDE);
        let (mut peaks, mut size, mut offset) = (vec![0.0; cells], vec![0.0; 2 * cells], vec![0.0; 2 * cells]);
        // Centred at (102, 50) of the network's picture, 16 x 8 there.
        let i = (50 / STRIDE) * (IN_W / STRIDE) + 100 / STRIDE;
        (peaks[i], offset[i], offset[cells + i]) = (0.8, 0.5, 0.5);
        (size[i], size[cells + i]) = (4.0f32.ln(), 2.0f32.ln());
        let found = decode(&peaks, &size, &offset, &fit);
        assert_eq!(found, vec![Found { left: 248.0, top: 116.0, right: 280.0, bottom: 132.0, score: 0.8 }]);
    }

    #[test]
    fn a_thing_keeps_its_number_and_gets_a_speed() {
        let (mut tracker, start) = (Tracker::default(), Instant::now());
        let first = frame(300, 100, &[(10, 40, 20, 0xff0000), (200, 40, 20, 0x00ff00), (250, 10, 20, 0xff0000)]);
        let seen = [square(10.0, 40.0, 20.0), square(200.0, 40.0, 20.0), square(250.0, 10.0, 20.0)];
        let before = tracker.follow(&seen, &first, 300, start);
        assert_eq!(before.iter().map(|t| (t.id, t.kind)).collect::<Vec<_>>(), [(1, 0), (2, 1), (3, 0)]);
        assert_eq!(before[0].colour, 0xff0000);
        // 100 ms on, the first has moved 12 pixels right and the green one is gone.
        let next = frame(300, 100, &[(22, 40, 20, 0xff0000), (250, 10, 20, 0xff0000)]);
        let seen = [square(250.0, 10.0, 20.0), square(22.0, 40.0, 20.0)];
        let after = tracker.follow(&seen, &next, 300, start + Duration::from_millis(100));
        assert_eq!(after.iter().map(|t| t.id).collect::<Vec<_>>(), [3, 1]);
        assert!((after[1].vx - 120.0).abs() < 1.0 && after[1].vy.abs() < 1.0, "{after:?}");
        // Long after, it is a new thing.
        let later = tracker.follow(&seen[1..], &next, 300, start + Duration::from_secs(2));
        assert_eq!(later[0].id, 4);
    }

    /// Prints what is in raw BGRA pictures: `BUADIVE_DETECT_RAW=file,width;file,width`.
    #[test]
    #[ignore = "needs onnxruntime.dll and BUADIVE_DETECT_RAW"]
    fn finds_in_pictures() {
        for spec in std::env::var("BUADIVE_DETECT_RAW").expect("file,width;...").split(';') {
            let (path, width) = spec.rsplit_once(',').unwrap();
            let width: usize = width.parse().unwrap();
            let frame = std::fs::read(path).unwrap();
            let start = Instant::now();
            let found = find(&frame, width, (0, 0, width, frame.len() / 4 / width)).unwrap();
            println!("picture {path} {:.1} ms", start.elapsed().as_secs_f64() * 1000.0);
            for t in Tracker::default().follow(&found, &frame, width, Instant::now()) {
                println!("thing {:.0} {:.0} {:.0} {:.0} {:.2} {}", t.x, t.y, t.w, t.h, t.score, t.kind);
            }
        }
    }

    /// Needs ONNX Runtime from the voice pack.
    #[test]
    #[ignore = "needs onnxruntime.dll"]
    fn finds_drawn_things() {
        let picture = frame(832, 512, &[(100, 100, 48, 0xff3030), (500, 300, 48, 0xff3030), (650, 80, 40, 0x30d0ff)]);
        let start = Instant::now();
        let found = find(&picture, 832, (0, 0, 832, 512)).unwrap();
        println!("first {} ms: {found:?}", start.elapsed().as_millis());
        let start = Instant::now();
        for _ in 0..20 {
            find(&picture, 832, (0, 0, 832, 512)).unwrap();
        }
        println!("each {:.1} ms", start.elapsed().as_secs_f64() * 50.0);
        assert_eq!(found.len(), 3, "{found:?}");
    }
}
