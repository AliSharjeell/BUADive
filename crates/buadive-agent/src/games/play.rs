//! `play`: a short script the planner writes, run many times a second on the game picture.
//!
//! A model call per move is far too slow for a moving game, so the model writes the
//! reactions once and this runs them. The script sees only the play area, presses only
//! game keys, and ends on Stop, a lost window, a still picture or its time limit.

use crate::detect;
use crate::executor::ShotTransform;
use anyhow::{anyhow, Result};
use buadive_core::SteeringHub;
use buadive_cursor::{
    emergency_release_all_inputs, ensure_foreground_pointer_allowed, focus_window_by_hwnd,
    foreground_window_rect, hover_point, mouse_click, mouse_drag_cancellable, on_window, set_key, BatchCursorScope,
    DragOptions, RegionCapture,
};
use buadive_providers::is_consequential_label;
use buadive_uia::{Rect, UiSnapshot};
use rhai::{Array, Dynamic, Engine, EvalAltResult, ImmutableString, Map, Position};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const MIN_FRAME: Duration = Duration::from_millis(12);
const TAP_MS: i64 = 35;
/// The fastest a click is ever taken to show.
const CLICK_SHOWS: Duration = Duration::from_millis(50);
/// What a click is taken to need until play sees how long it takes here (an emulator or a
/// streamed screen is several times slower). A browser game takes about this long, and a shorter
/// guess clicks a target that is still growing in a second time.
const CLICK_EXPECTED: Duration = Duration::from_millis(100);
/// The longest wait for a clicked spot to change before play has seen any change, and after.
const CLICK_UNKNOWN: Duration = Duration::from_millis(450);
const CLICK_LONGEST: Duration = Duration::from_millis(700);
const MAX_INPUTS: u64 = 5_000;
const LOG_LINES: usize = 30;
/// A drag no longer than this hits something, as a slicing swipe does.
const SWIPE_PIXELS: i32 = 48;
/// A frame of a 60 Hz game and a little over: time for it to see where the pointer went.
const SETTLE_MS: i64 = 25;
/// Clicks in a row on spots the pointer did not change, after which clicks stop waiting.
const STILL_SPOTS: u8 = 3;

/// What the script can touch. Points are pixels of the play area's frame.
pub trait PlayIo {
    /// A new BGRA frame of the play area.
    fn frame(&mut self) -> Result<Vec<u8>>;
    fn key(&mut self, key: &str, down: bool) -> Result<()>;
    fn click(&mut self, x: i32, y: i32) -> Result<()>;
    fn hover(&mut self, x: i32, y: i32) -> Result<()>;
    fn drag(&mut self, from: (i32, i32), to: (i32, i32), ms: u64) -> Result<()>;
    /// Why play must end now, if it must.
    fn interrupted(&mut self) -> Option<String>;
    /// Whether something lies over the game at this point, so a click there would miss it.
    fn covered(&mut self, _x: i32, _y: i32) -> bool {
        false
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub duration: Duration,
    /// How long the picture may stay unchanged.
    pub still: Duration,
    /// How long the script may run without looking or sleeping.
    pub busy: Duration,
}

impl Limits {
    pub fn seconds(seconds: u64) -> Self {
        Self {
            duration: Duration::from_secs(seconds),
            still: Duration::from_secs(8),
            busy: Duration::from_secs(2),
        }
    }
}

#[derive(Debug, Default)]
pub struct PlayReport {
    pub elapsed: Duration,
    pub frames: u64,
    pub taps: u64,
    pub clicks: u64,
    pub drags: u64,
    /// Clicks and drags not sent because something else covers the game there.
    pub covered: u64,
    /// How long a click took to show, if it was seen.
    pub delay: Option<Duration>,
    pub log: VecDeque<String>,
    pub ended: String,
}

impl std::fmt::Display for PlayReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let secs = self.elapsed.as_secs_f64();
        write!(
            f,
            "Played {secs:.1} s: {} frames ({:.0}/s), {} key taps, {} clicks, {} drags. Ended: {}.",
            self.frames,
            self.frames as f64 / secs.max(0.001),
            self.taps,
            self.clicks,
            self.drags,
            self.ended
        )?;
        // A slow script reacts late, and the model cannot see that from the score alone.
        if secs >= 3.0 && (self.frames as f64 / secs) < 15.0 {
            write!(f, "\nIt looked only a few times a second: keep drags short (20 ms), avoid long sleeps and do less per frame.")?;
        }
        if self.covered > 0 {
            write!(f, "\n{} clicks or drags were not sent: something covers the game there (the taskbar or another window), so search only the game itself.", self.covered)?;
        }
        if let Some(delay) = self.delay.filter(|d| d.as_millis() > 200) {
            write!(f, "\nA click takes about {} ms to show here: aim that far ahead of what moves.", delay.as_millis())?;
        }
        for line in &self.log {
            write!(f, "\nprint: {line}")?;
        }
        Ok(())
    }
}

type Fail = Box<EvalAltResult>;

/// Ends the script. Unlike an error, `try` cannot catch it.
fn end(reason: impl Into<String>) -> Fail {
    Box::new(EvalAltResult::ErrorTerminated(Dynamic::from(reason.into()), Position::NONE))
}

fn fail(message: impl Into<String>) -> Fail {
    Box::new(EvalAltResult::ErrorRuntime(Dynamic::from(message.into()), Position::NONE))
}

struct Session {
    io: Box<dyn PlayIo>,
    width: i64,
    height: i64,
    frame: Vec<u8>,
    previous: Vec<u8>,
    limits: Limits,
    started: Instant,
    looked: Instant,
    changed: Instant,
    /// Whether anything has moved since the first frame.
    moved: bool,
    /// When the script last looked or slept.
    paused: Instant,
    held: Vec<String>,
    inputs: u64,
    /// Where the script has clicked since it last looked, and when.
    clicked: Vec<(i64, i64)>,
    clicked_at: Instant,
    /// How long a click takes to show here, by what has been seen so far.
    latency: Duration,
    /// Spots in a row that stayed as they were when the pointer got there.
    still_spots: u8,
    /// Whether the game reacts to where the pointer is, so every click waits for it to see.
    pointer_matters: bool,
    /// What `objects()` has seen.
    tracker: detect::Tracker,
    report: PlayReport,
}

#[derive(Debug, Clone, Copy)]
struct Blob {
    left: i64,
    top: i64,
    right: i64,
    bottom: i64,
    pixels: i64,
    /// Summed red, green and blue, for the patch's average colour.
    sum: [i64; 3],
}

impl Blob {
    fn to_map(self) -> Dynamic {
        let mut map = Map::new();
        for (key, value) in [
            ("x", (self.left + self.right) / 2),
            ("y", (self.top + self.bottom) / 2),
            ("w", self.right - self.left + 1),
            ("h", self.bottom - self.top + 1),
            ("n", self.pixels),
            ("color", self.sum.iter().fold(0, |c, s| c << 8 | s / self.pixels.max(1))),
        ] {
            map.insert(key.into(), value.into());
        }
        map.into()
    }
}

fn pixel(buf: &[u8], width: i64, x: i64, y: i64) -> i64 {
    let i = ((y * width + x) * 4) as usize;
    (buf[i + 2] as i64) << 16 | (buf[i + 1] as i64) << 8 | buf[i] as i64
}

fn near(a: i64, b: i64, tolerance: i64) -> bool {
    [16, 8, 0].iter().all(|shift| (((a >> shift) & 255) - ((b >> shift) & 255)).abs() <= tolerance)
}

impl Session {
    fn check(&mut self) -> Result<(), Fail> {
        if self.started.elapsed() >= self.limits.duration {
            return Err(end("time limit (call play again to keep going)"));
        }
        match self.io.interrupted() {
            Some(why) => Err(end(why)),
            None => Ok(()),
        }
    }

    fn capture(&mut self) -> Result<Vec<u8>, Fail> {
        let wait = MIN_FRAME.saturating_sub(self.looked.elapsed());
        if self.report.frames > 0 && !wait.is_zero() {
            std::thread::sleep(wait);
        }
        // Spaced from the start of a capture: capture itself waits for the screen's next frame.
        self.looked = Instant::now();
        let frame = self.io.frame().map_err(|e| end(format!("capture failed: {e}")))?;
        if frame.len() != (self.width * self.height * 4) as usize {
            return Err(end("capture returned the wrong size"));
        }
        self.report.frames += 1;
        Ok(frame)
    }

    /// Whether `frame` differs around a point from what the script last saw there.
    fn differs_at(&self, frame: &[u8], (x, y): (i64, i64)) -> bool {
        let (x0, y0, x1, y1) = self.clip(x - 3, y - 3, 7, 7);
        (y0..y1).any(|y| {
            (x0..x1).any(|x| !near(pixel(frame, self.width, x, y), pixel(&self.frame, self.width, x, y), 30))
        })
    }

    fn look(&mut self) -> Result<(), Fail> {
        self.check()?;
        let mut frame = self.capture()?;
        // A look taken sooner than a click shows sees what was just hit still there, and the
        // script clicks it again. A moving target changes its spot at once, so time counts too.
        let mut unchanged = false;
        while !self.clicked.is_empty() {
            let waited = self.clicked_at.elapsed();
            // Any spot: clicks sent together are shown together, and one on something that never
            // changes (an icon, a label) must not hold up the game.
            let shown = self.clicked.iter().any(|&spot| self.differs_at(&frame, spot));
            // A spot seen unchanged after the click and changed now tells how long a click takes.
            // Something moving across it looks the same, so a sample only counts for half and
            // never makes the screen out to be faster than a desktop.
            if shown && unchanged {
                let seen = waited.clamp(CLICK_SHOWS, CLICK_LONGEST);
                self.latency = (self.latency + seen) / 2;
                self.report.delay = Some(seen);
            }
            unchanged = !shown;
            let longest = match self.report.delay {
                Some(_) => (self.latency * 2).min(CLICK_LONGEST),
                None => CLICK_UNKNOWN,
            };
            if waited >= longest || (waited >= self.latency * 9 / 10 && shown) {
                break;
            }
            self.check()?;
            frame = self.capture()?;
        }
        self.clicked.clear();
        self.previous = std::mem::replace(&mut self.frame, frame);
        let now = Instant::now();
        if self.previous != self.frame {
            self.changed = now;
            self.moved |= !self.previous.is_empty();
        }
        self.paused = now;
        if now.duration_since(self.changed) >= self.limits.still {
            return Err(end(if self.moved {
                "the picture stopped changing (game over or paused?)"
            } else {
                "the picture never changed: the game had not started, or was already over"
            }));
        }
        Ok(())
    }

    /// `(x0, y0, x1, y1)` of a rectangle, clipped to the frame; x1 and y1 are exclusive.
    fn clip(&self, x: i64, y: i64, w: i64, h: i64) -> (i64, i64, i64, i64) {
        let x0 = x.clamp(0, self.width);
        let y0 = y.clamp(0, self.height);
        let x1 = x.saturating_add(w.max(0)).clamp(x0, self.width);
        let y1 = y.saturating_add(h.max(0)).clamp(y0, self.height);
        (x0, y0, x1, y1)
    }

    fn count(&self, area: (i64, i64, i64, i64), matches: impl Fn(i64, i64) -> bool) -> i64 {
        let (x0, y0, x1, y1) = area;
        (y0..y1).map(|y| (x0..x1).filter(|&x| matches(x, y)).count() as i64).sum()
    }

    /// Connected patches of matching pixels, largest first. Specks under 4 pixels are noise.
    fn blobs(&self, area: (i64, i64, i64, i64), matches: impl Fn(i64, i64) -> bool) -> Array {
        let (x0, y0, x1, y1) = area;
        let (w, h) = ((x1 - x0) as usize, (y1 - y0) as usize);
        let mut seen = vec![false; w * h];
        let mut stack = Vec::new();
        let mut found = Vec::new();
        for sy in 0..h {
            for sx in 0..w {
                if seen[sy * w + sx] || !matches(x0 + sx as i64, y0 + sy as i64) {
                    continue;
                }
                seen[sy * w + sx] = true;
                stack.push((sx, sy));
                let mut blob = Blob { left: i64::MAX, top: i64::MAX, right: 0, bottom: 0, pixels: 0, sum: [0; 3] };
                while let Some((cx, cy)) = stack.pop() {
                    let (px, py) = (x0 + cx as i64, y0 + cy as i64);
                    blob.left = blob.left.min(px);
                    blob.top = blob.top.min(py);
                    blob.right = blob.right.max(px);
                    blob.bottom = blob.bottom.max(py);
                    blob.pixels += 1;
                    let colour = pixel(&self.frame, self.width, px, py);
                    for (sum, shift) in blob.sum.iter_mut().zip([16, 8, 0]) {
                        *sum += (colour >> shift) & 255;
                    }
                    let neighbours = [(cx.wrapping_sub(1), cy), (cx + 1, cy), (cx, cy.wrapping_sub(1)), (cx, cy + 1)];
                    for (nx, ny) in neighbours {
                        if nx < w && ny < h && !seen[ny * w + nx] && matches(x0 + nx as i64, y0 + ny as i64) {
                            seen[ny * w + nx] = true;
                            stack.push((nx, ny));
                        }
                    }
                }
                if blob.pixels >= 4 {
                    found.push(blob);
                }
            }
        }
        found.sort_by_key(|b| std::cmp::Reverse(b.pixels));
        found.into_iter().take(64).map(Blob::to_map).collect()
    }

    /// The most common colour in the middle of each cell, so an icon or border does not decide it.
    fn grid(&self, area: (i64, i64, i64, i64), cols: i64, rows: i64) -> Array {
        let (x0, y0, x1, y1) = area;
        let (cols, rows) = (cols.clamp(1, 64), rows.clamp(1, 64));
        let (cw, ch) = ((x1 - x0) as f64 / cols as f64, (y1 - y0) as f64 / rows as f64);
        (0..rows)
            .map(|row| {
                let cells: Array = (0..cols)
                    .map(|col| {
                        let mut buckets: Vec<(i64, u32, i64)> = Vec::new();
                        for i in 0..25 {
                            let fx = 0.2 + 0.15 * (i % 5) as f64;
                            let fy = 0.2 + 0.15 * (i / 5) as f64;
                            let x = (x0 as f64 + (col as f64 + fx) * cw) as i64;
                            let y = (y0 as f64 + (row as f64 + fy) * ch) as i64;
                            if x >= self.width || y >= self.height {
                                continue;
                            }
                            let colour = pixel(&self.frame, self.width, x, y);
                            let bucket = colour & 0xf0f0f0;
                            match buckets.iter_mut().find(|b| b.0 == bucket) {
                                Some(b) => b.1 += 1,
                                None => buckets.push((bucket, 1, colour)),
                            }
                        }
                        let colour = buckets.iter().max_by_key(|b| b.1).map_or(-1, |b| b.2);
                        colour.into()
                    })
                    .collect();
                cells.into()
            })
            .collect()
    }

    /// The detector's things in `area` of the last look, as the script gets them.
    fn objects(&mut self, (x0, y0, x1, y1): (i64, i64, i64, i64)) -> Result<Array, Fail> {
        self.check()?;
        if x1 - x0 < 8 || y1 - y0 < 8 || self.frame.is_empty() {
            return Ok(Array::new());
        }
        let (width, area) = (self.width as usize, (x0 as usize, y0 as usize, x1 as usize, y1 as usize));
        let found = detect::find(&self.frame, width, area).map_err(|e| fail(format!("objects(): {e}")))?;
        let things = self.tracker.follow(&found, &self.frame, width, self.looked);
        Ok(things
            .into_iter()
            .map(|t| {
                let mut map = Map::new();
                for (key, value) in [("x", t.x), ("y", t.y), ("w", t.w), ("h", t.h), ("vx", t.vx), ("vy", t.vy)] {
                    map.insert(key.into(), (value.round() as i64).into());
                }
                for (key, value) in [("color", t.colour), ("kind", t.kind), ("id", t.id)] {
                    map.insert(key.into(), value.into());
                }
                map.insert("score".into(), (f64::from(t.score * 100.0).round() / 100.0).into());
                map.into()
            })
            .collect())
    }

    fn input(&mut self) -> Result<(), Fail> {
        self.check()?;
        self.inputs += 1;
        if self.inputs > MAX_INPUTS {
            return Err(end("too many inputs"));
        }
        Ok(())
    }

    fn press(&mut self, key: &str) -> Result<(), Fail> {
        let key = game_key(key)?;
        if !self.held.contains(&key) {
            self.input()?;
            self.io.key(&key, true).map_err(|e| end(e.to_string()))?;
            self.held.push(key);
        }
        Ok(())
    }

    fn release(&mut self, key: &str) -> Result<(), Fail> {
        let key = game_key(key)?;
        if self.held.contains(&key) {
            self.io.key(&key, false).map_err(|e| end(e.to_string()))?;
            self.held.retain(|k| *k != key);
        }
        Ok(())
    }

    /// Moves the pointer to a target and lets the game see it there before the press. Some games
    /// act on what the pointer was over at their last frame, so a press that arrives with the
    /// move hits nothing. Where the spot neither moves nor reacts to the pointer, clicks go
    /// straight through, which is faster.
    fn settle(&mut self, x: i32, y: i32) -> Result<(), Fail> {
        if !self.pointer_matters && self.still_spots >= STILL_SPOTS {
            return Ok(());
        }
        self.io.hover(x, y).map_err(|e| fail(e.to_string()))?;
        self.sleep(SETTLE_MS)?;
        if self.pointer_matters || self.frame.is_empty() {
            return Ok(());
        }
        let now = self.io.frame().map_err(|e| end(format!("capture failed: {e}")))?;
        let (x0, y0, x1, y1) = self.clip(x as i64 - 12, y as i64 - 12, 25, 25);
        let differing = (y0..y1)
            .flat_map(|y| (x0..x1).map(move |x| (x, y)))
            .filter(|&(x, y)| {
                now.len() == self.frame.len() && !near(pixel(&now, self.width, x, y), pixel(&self.frame, self.width, x, y), 30)
            })
            .count();
        if differing >= 6 {
            self.pointer_matters = true;
        } else {
            self.still_spots = self.still_spots.saturating_add(1);
        }
        Ok(())
    }

    fn sleep(&mut self, ms: i64) -> Result<(), Fail> {
        let until = Instant::now() + Duration::from_millis(ms.clamp(0, 2_000) as u64);
        loop {
            self.check()?;
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            std::thread::sleep(left.min(Duration::from_millis(10)));
        }
        self.paused = Instant::now();
        Ok(())
    }

    fn point(&self, x: i64, y: i64) -> (i32, i32) {
        (x.clamp(0, self.width - 1) as i32, y.clamp(0, self.height - 1) as i32)
    }
}

/// Only keys games use: no Ctrl, Alt, Windows or function keys, and Escape stays the user's.
fn game_key(name: &str) -> Result<String, Fail> {
    let lower = name.to_ascii_lowercase();
    let key = match lower.trim() {
        "" if lower == " " => "space",
        "arrowleft" | "arrow_left" => "left",
        "arrowright" | "arrow_right" => "right",
        "arrowup" | "arrow_up" => "up",
        "arrowdown" | "arrow_down" => "down",
        "spacebar" => "space",
        "return" => "enter",
        other => other,
    };
    let allowed = matches!(key, "left" | "right" | "up" | "down" | "space" | "enter" | "shift")
        || (key.len() == 1 && key.chars().all(|c| c.is_ascii_alphanumeric()));
    if allowed {
        Ok(key.to_string())
    } else {
        Err(fail(format!("play presses only arrows, space, enter, shift, letters and digits, not '{name}'")))
    }
}

/// Coordinates and times: scripts often compute floats.
fn num(value: &Dynamic) -> Result<i64, Fail> {
    value
        .as_int()
        .ok()
        .or_else(|| value.as_float().ok().map(|f| f.round() as i64))
        .ok_or_else(|| fail(format!("expected a number, got {}", value.type_name())))
}

/// A colour as 0xRRGGBB or "#rrggbb".
fn rgb(value: &Dynamic) -> Result<i64, Fail> {
    if let Ok(n) = value.as_int() {
        return Ok(n);
    }
    value
        .clone()
        .into_immutable_string()
        .ok()
        .and_then(|s| i64::from_str_radix(s.trim().trim_start_matches('#'), 16).ok())
        .ok_or_else(|| fail(format!("expected a colour like 0xff0000, got {value}")))
}

fn register(engine: &mut Engine, session: &Rc<RefCell<Session>>) {
    // Each function borrows the session only while it runs.
    macro_rules! on {
        ($name:literal, |$s:ident $(, $arg:ident : $ty:ty)*| -> $ret:ty $body:block) => {{
            let shared = session.clone();
            engine.register_fn($name, move |$($arg: $ty),*| -> Result<$ret, Fail> {
                #[allow(unused_mut)]
                let mut $s = shared.borrow_mut();
                $body
            });
        }};
    }
    // Colour queries over a rectangle, with an optional tolerance as the last argument.
    macro_rules! area {
        ($name:literal, $ret:ty, |$s:ident, $a:ident, $c:ident, $t:ident| $body:expr) => {{
            on!($name, |$s, colour: Dynamic, x: Dynamic, y: Dynamic, w: Dynamic, h: Dynamic| -> $ret {
                let ($c, $t) = (rgb(&colour)?, 40);
                let $a = $s.clip(num(&x)?, num(&y)?, num(&w)?, num(&h)?);
                Ok($body)
            });
            on!($name, |$s, colour: Dynamic, x: Dynamic, y: Dynamic, w: Dynamic, h: Dynamic, tolerance: Dynamic| -> $ret {
                let ($c, $t) = (rgb(&colour)?, num(&tolerance)?);
                let $a = $s.clip(num(&x)?, num(&y)?, num(&w)?, num(&h)?);
                Ok($body)
            });
        }};
    }

    on!("look", |s| -> () { s.look() });
    on!("width", |s| -> i64 { Ok(s.width) });
    on!("height", |s| -> i64 { Ok(s.height) });
    on!("now", |s| -> i64 { Ok(s.started.elapsed().as_millis() as i64) });
    on!("color", |s, x: Dynamic, y: Dynamic| -> i64 {
        let (x, y) = (num(&x)?, num(&y)?);
        let inside = (0..s.width).contains(&x) && (0..s.height).contains(&y);
        Ok(if inside { pixel(&s.frame, s.width, x, y) } else { -1 })
    });
    engine.register_fn("near", |a: Dynamic, b: Dynamic| -> Result<bool, Fail> { Ok(near(rgb(&a)?, rgb(&b)?, 40)) });
    engine.register_fn("near", |a: Dynamic, b: Dynamic, t: Dynamic| -> Result<bool, Fail> {
        Ok(near(rgb(&a)?, rgb(&b)?, num(&t)?))
    });
    area!("count", i64, |s, a, c, t| s.count(a, |x, y| near(pixel(&s.frame, s.width, x, y), c, t)));
    area!("other", i64, |s, a, c, t| s.count(a, |x, y| !near(pixel(&s.frame, s.width, x, y), c, t)));
    area!("find", Array, |s, a, c, t| s.blobs(a, |x, y| near(pixel(&s.frame, s.width, x, y), c, t)));
    area!("find_other", Array, |s, a, c, t| s.blobs(a, |x, y| !near(pixel(&s.frame, s.width, x, y), c, t)));
    on!("changed", |s, x: Dynamic, y: Dynamic, w: Dynamic, h: Dynamic| -> i64 {
        let area = s.clip(num(&x)?, num(&y)?, num(&w)?, num(&h)?);
        if s.previous.len() != s.frame.len() {
            return Ok(0);
        }
        Ok(s.count(area, |x, y| !near(pixel(&s.frame, s.width, x, y), pixel(&s.previous, s.width, x, y), 30)))
    });
    on!("moved", |s, x: Dynamic, y: Dynamic, w: Dynamic, h: Dynamic| -> Array {
        let area = s.clip(num(&x)?, num(&y)?, num(&w)?, num(&h)?);
        if s.previous.len() != s.frame.len() {
            return Ok(Array::new());
        }
        Ok(s.blobs(area, |x, y| !near(pixel(&s.frame, s.width, x, y), pixel(&s.previous, s.width, x, y), 30)))
    });
    on!("grid", |s, x: Dynamic, y: Dynamic, w: Dynamic, h: Dynamic, cols: Dynamic, rows: Dynamic| -> Array {
        let area = s.clip(num(&x)?, num(&y)?, num(&w)?, num(&h)?);
        Ok(s.grid(area, num(&cols)?, num(&rows)?))
    });

    on!("objects", |s| -> Array {
        let all = (0, 0, s.width, s.height);
        s.objects(all)
    });
    on!("objects", |s, x: Dynamic, y: Dynamic, w: Dynamic, h: Dynamic| -> Array {
        let area = s.clip(num(&x)?, num(&y)?, num(&w)?, num(&h)?);
        s.objects(area)
    });

    on!("press", |s, key: ImmutableString| -> () { s.press(&key) });
    on!("release", |s, key: ImmutableString| -> () { s.release(&key) });
    on!("tap", |s, key: ImmutableString| -> () {
        s.press(&key)?;
        s.sleep(TAP_MS)?;
        s.report.taps += 1;
        s.release(&key)
    });
    on!("tap", |s, key: ImmutableString, ms: Dynamic| -> () {
        s.press(&key)?;
        s.sleep(num(&ms)?)?;
        s.report.taps += 1;
        s.release(&key)
    });
    on!("click", |s, x: Dynamic, y: Dynamic| -> () {
        s.input()?;
        let (x, y) = s.point(num(&x)?, num(&y)?);
        if s.io.covered(x, y) {
            s.report.covered += 1;
            return Ok(());
        }
        s.settle(x, y)?;
        s.io.click(x, y).map_err(|e| fail(e.to_string()))?;
        s.clicked.push((x as i64, y as i64));
        s.clicked_at = Instant::now();
        s.report.clicks += 1;
        Ok(())
    });
    on!("hover", |s, x: Dynamic, y: Dynamic| -> () {
        s.input()?;
        let (x, y) = s.point(num(&x)?, num(&y)?);
        if s.io.covered(x, y) {
            s.report.covered += 1;
            return Ok(());
        }
        s.io.hover(x, y).map_err(|e| fail(e.to_string()))
    });
    on!("drag", |s, x1: Dynamic, y1: Dynamic, x2: Dynamic, y2: Dynamic, ms: Dynamic| -> () {
        s.input()?;
        let from = s.point(num(&x1)?, num(&y1)?);
        let to = s.point(num(&x2)?, num(&y2)?);
        let ms = num(&ms)?.clamp(20, 2_000) as u64;
        if s.io.covered(from.0, from.1) || s.io.covered(to.0, to.1) {
            s.report.covered += 1;
            return Ok(());
        }
        s.io.drag(from, to, ms).map_err(|e| fail(e.to_string()))?;
        s.report.drags += 1;
        if (to.0 - from.0).abs().max((to.1 - from.1).abs()) <= SWIPE_PIXELS {
            s.clicked.push((((from.0 + to.0) / 2) as i64, ((from.1 + to.1) / 2) as i64));
            s.clicked_at = Instant::now();
        }
        s.paused = Instant::now();
        Ok(())
    });
    // Typed, not `Dynamic`: Rhai's own `sleep` takes seconds and would win over a `Dynamic` one.
    on!("sleep", |s, ms: i64| -> () { s.sleep(ms) });
    on!("sleep", |s, ms: f64| -> () { s.sleep(ms.round() as i64) });
    engine.register_fn("done", || -> Result<(), Fail> { Err(end("done")) });
    engine.register_fn("done", |why: Dynamic| -> Result<(), Fail> { Err(end(format!("done: {why}"))) });
}

fn log(session: &Rc<RefCell<Session>>, line: String) {
    if let Ok(mut s) = session.try_borrow_mut() {
        if s.report.log.len() == LOG_LINES {
            s.report.log.pop_front();
        }
        s.report.log.push_back(line.chars().take(200).collect());
    }
}

/// Runs `script` until it ends. A script that does not compile is an error; anything that
/// ends it while playing, including its own mistakes, is in the report.
pub fn run(script: &str, io: Box<dyn PlayIo>, (width, height): (i32, i32), limits: Limits) -> Result<PlayReport> {
    let now = Instant::now();
    let session = Rc::new(RefCell::new(Session {
        io,
        width: width.max(1) as i64,
        height: height.max(1) as i64,
        frame: Vec::new(),
        previous: Vec::new(),
        limits,
        started: now,
        looked: now,
        changed: now,
        moved: false,
        paused: now,
        held: Vec::new(),
        inputs: 0,
        clicked: Vec::new(),
        clicked_at: now,
        latency: CLICK_EXPECTED,
        still_spots: 0,
        pointer_matters: false,
        tracker: detect::Tracker::default(),
        report: PlayReport::default(),
    }));
    let mut engine = Engine::new();
    engine.set_max_call_levels(32);
    engine.set_max_string_size(4_096);
    engine.set_max_array_size(20_000);
    engine.set_max_map_size(2_000);
    register(&mut engine, &session);
    let shared = session.clone();
    engine.on_print(move |text| log(&shared, text.to_string()));
    let shared = session.clone();
    engine.on_debug(move |text, _, _| log(&shared, text.to_string()));
    let shared = session.clone();
    engine.on_progress(move |operations| {
        if operations % 256 != 0 {
            return None;
        }
        let mut s = shared.try_borrow_mut().ok()?;
        if s.paused.elapsed() >= s.limits.busy {
            return Some("the script ran too long without look() or sleep()".into());
        }
        s.check().err().map(|e| match *e {
            EvalAltResult::ErrorTerminated(why, _) => why,
            other => other.to_string().into(),
        })
    });

    let ast = engine.compile(script).map_err(|e| anyhow!("the play script does not compile: {e}"))?;
    if script.contains("objects(") {
        detect::warm_up(); // loading it mid-game would cost frames
    }
    let first = session.borrow_mut().look();
    let outcome = first.and_then(|()| engine.run_ast(&ast));

    let mut s = session.borrow_mut();
    for key in std::mem::take(&mut s.held) {
        let _ = s.io.key(&key, false);
    }
    s.report.elapsed = s.started.elapsed();
    s.report.ended = match outcome {
        Ok(()) => "the script ended".into(),
        Err(error) => match error.unwrap_inner() {
            EvalAltResult::ErrorTerminated(why, _) => why.to_string(),
            _ => format!("script error: {error}"),
        },
    };
    Ok(std::mem::take(&mut s.report))
}

/// The real desktop: the area of the newest frame the model saw, inside one window.
struct Desktop {
    window: isize,
    area: ShotTransform,
    hub: Option<SteeringHub>,
    intent: u64,
    redirects: u64,
    /// Buttons that send, buy or delete, by screen rectangle.
    blocked: Vec<(String, Rect)>,
    pointer: bool,
    capture: RegionCapture,
}

impl Desktop {
    fn cancelled(&self) -> bool {
        self.hub.as_ref().is_some_and(|h| {
            h.is_cancelled() || h.intent_generation() != self.intent || h.redirect_epoch() != self.redirects
        })
    }

    fn point(&self, x: i32, y: i32) -> Result<(i32, i32)> {
        ensure_foreground_pointer_allowed(!self.pointer, "play's mouse")?;
        let (x, y) = self.area.to_screen_point(x as f64, y as f64);
        if let Some((name, _)) = self.blocked.iter().find(|(_, r)| r.contains_point(x, y)) {
            anyhow::bail!("that is the '{name}' button, which play does not press");
        }
        Ok((x, y))
    }
}

impl PlayIo for Desktop {
    fn frame(&mut self) -> Result<Vec<u8>> {
        let a = self.area;
        self.capture.frame((a.orig_left, a.orig_top, a.orig_width, a.orig_height), (a.img_width, a.img_height))
    }

    fn key(&mut self, key: &str, down: bool) -> Result<()> {
        set_key(key, down)
    }

    fn click(&mut self, x: i32, y: i32) -> Result<()> {
        let (x, y) = self.point(x, y)?;
        mouse_click(self.window, x, y, false, false)
    }

    fn hover(&mut self, x: i32, y: i32) -> Result<()> {
        let (x, y) = self.point(x, y)?;
        hover_point(self.window, x, y)
    }

    fn drag(&mut self, from: (i32, i32), to: (i32, i32), ms: u64) -> Result<()> {
        let (fx, fy) = self.point(from.0, from.1)?;
        let (tx, ty) = self.point(to.0, to.1)?;
        let options = DragOptions { duration_ms: Some(ms), quick: true, ..Default::default() };
        mouse_drag_cancellable(self.window, fx, fy, tx, ty, &options, None, || self.cancelled())
    }

    fn covered(&mut self, x: i32, y: i32) -> bool {
        let (x, y) = self.area.to_screen_point(x as f64, y as f64);
        !on_window(self.window, x, y)
    }

    fn interrupted(&mut self) -> Option<String> {
        if self.cancelled() {
            return Some("stopped by the user".into());
        }
        let front = foreground_window_rect().map_or(0, |w| w.0);
        (front != self.window).then(|| "the game window lost the focus".into())
    }
}

/// Plays `script` on the frame described by `area`, which must be part of `snap`'s window.
static PLAYING: AtomicUsize = AtomicUsize::new(0);

/// Whether a script is playing. The local eyes wait meanwhile: on a laptop GPU their reads
/// slowed a game loop from 70 frames a second to 11.
pub(crate) fn playing() -> bool {
    PLAYING.load(Ordering::Acquire) > 0
}

struct Playing;

impl Playing {
    fn begin() -> Self {
        PLAYING.fetch_add(1, Ordering::AcqRel);
        Self
    }
}

impl Drop for Playing {
    fn drop(&mut self) {
        PLAYING.fetch_sub(1, Ordering::AcqRel);
    }
}

pub(crate) async fn on_desktop(
    script: String,
    seconds: u64,
    area: Option<ShotTransform>,
    snap: Option<&UiSnapshot>,
    pointer: bool,
    hub: Option<SteeringHub>,
) -> Result<PlayReport> {
    let snap = snap.filter(|s| s.window.hwnd != 0).ok_or_else(|| anyhow!("play needs a game window"))?;
    let window = snap.window.hwnd;
    let area = area.ok_or_else(|| anyhow!("take a screenshot of the game first; play uses its pixel coordinates"))?;
    let bounds = snap.window.rect;
    let (right, bottom) = (area.orig_left + area.orig_width, area.orig_top + area.orig_height);
    // Window rectangles include a few pixels of invisible border.
    anyhow::ensure!(
        area.orig_left >= bounds.left - 16 && area.orig_top >= bounds.top - 16
            && right <= bounds.right + 16 && bottom <= bounds.bottom + 16,
        "the last screenshot is not of this window: take a new screenshot of the game first"
    );
    anyhow::ensure!(
        !snap.nodes.iter().any(|n| n.has_focus && matches!(n.role.as_str(), "edit" | "combo")),
        "a text box has the focus, so keys would be typed into it: click the game first"
    );
    let blocked = snap
        .nodes
        .iter()
        .filter(|n| n.is_interactive() && is_consequential_label(&n.name))
        .map(|n| (n.name.clone(), n.rect))
        .collect();
    focus_window_by_hwnd(window)?;
    let desktop = Desktop {
        window,
        area,
        intent: hub.as_ref().map_or(0, SteeringHub::intent_generation),
        redirects: hub.as_ref().map_or(0, SteeringHub::redirect_epoch),
        hub,
        blocked,
        pointer,
        capture: RegionCapture::default(),
    };
    let playing = Playing::begin();
    let report = tokio::task::spawn_blocking(move || {
        // Held by the script's own thread, which runs on even if the wait for it is dropped.
        let _playing = playing;
        // The user's pointer goes back where it was once, after the whole game.
        let _pointer = BatchCursorScope::enter();
        let size = (desktop.area.img_width, desktop.area.img_height);
        run(&script, Box::new(desktop), size, Limits::seconds(seconds))
    })
    .await;
    if report.is_err() {
        emergency_release_all_inputs();
    }
    report?
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: i32 = 120;
    const H: i32 = 80;
    const BACK: i64 = 0x202020;

    /// A game drawn from the frame number, recording what the script did.
    struct Fake {
        tick: i64,
        /// Draws from the milliseconds since the first click instead: a screen that answers in
        /// real time, however slowly a busy machine takes its frames.
        by_clock: bool,
        clicked_at: Option<Instant>,
        draw: fn(i64) -> Vec<(i64, i64, i64, i64, i64)>,
        events: Rc<RefCell<Vec<String>>>,
    }

    impl PlayIo for Fake {
        fn frame(&mut self) -> Result<Vec<u8>> {
            let mut colours = vec![BACK; (W * H) as usize];
            if self.by_clock {
                self.tick = self.clicked_at.map_or(0, |at| at.elapsed().as_millis() as i64);
            }
            for (x, y, w, h, colour) in (self.draw)(self.tick) {
                for py in y.max(0)..(y + h).min(H as i64) {
                    for px in x.max(0)..(x + w).min(W as i64) {
                        colours[(py * W as i64 + px) as usize] = colour;
                    }
                }
            }
            self.tick += 1;
            Ok(colours.iter().flat_map(|&c| [c as u8, (c >> 8) as u8, (c >> 16) as u8, 255]).collect())
        }
        fn key(&mut self, key: &str, down: bool) -> Result<()> {
            self.events.borrow_mut().push(format!("{key} {}", if down { "down" } else { "up" }));
            Ok(())
        }
        fn click(&mut self, x: i32, y: i32) -> Result<()> {
            self.clicked_at.get_or_insert_with(Instant::now);
            self.events.borrow_mut().push(format!("click {x} {y}"));
            Ok(())
        }
        fn hover(&mut self, x: i32, y: i32) -> Result<()> {
            self.events.borrow_mut().push(format!("hover {x} {y}"));
            Ok(())
        }
        fn drag(&mut self, from: (i32, i32), to: (i32, i32), _ms: u64) -> Result<()> {
            self.events.borrow_mut().push(format!("drag {from:?} {to:?}"));
            Ok(())
        }
        fn interrupted(&mut self) -> Option<String> {
            None
        }
        // A taskbar lies over the right-hand edge.
        fn covered(&mut self, x: i32, _y: i32) -> bool {
            x >= 115
        }
    }

    fn play(
        script: &str,
        draw: fn(i64) -> Vec<(i64, i64, i64, i64, i64)>,
        limits: Limits,
    ) -> (PlayReport, Vec<String>) {
        play_on(false, script, draw, limits)
    }

    fn play_on(
        by_clock: bool,
        script: &str,
        draw: fn(i64) -> Vec<(i64, i64, i64, i64, i64)>,
        limits: Limits,
    ) -> (PlayReport, Vec<String>) {
        let events = Rc::new(RefCell::new(Vec::new()));
        let io = Box::new(Fake { tick: 0, by_clock, clicked_at: None, draw, events: events.clone() });
        let report = run(script, io, (W, H), limits).expect("script compiles");
        let events = events.borrow().clone();
        (report, events)
    }

    fn short() -> Limits {
        Limits { duration: Duration::from_secs(5), still: Duration::from_millis(300), busy: Duration::from_millis(300) }
    }

    /// An obstacle 10 pixels wide, moving left 4 pixels a frame.
    fn runner(tick: i64) -> Vec<(i64, i64, i64, i64, i64)> {
        vec![(110 - 4 * tick, 60, 10, 10, 0xff0000)]
    }

    #[test]
    fn jumps_when_the_obstacle_arrives() {
        let (report, events) = play(
            r#"loop {
                look();
                if count(0xff0000, 30, 60, 8, 10) > 0 { tap("space"); print(color(34, 65)); done("jumped"); }
            }"#,
            runner,
            short(),
        );
        assert_eq!(report.ended, "done: jumped", "{report}");
        assert_eq!(events, ["space down", "space up"]);
        // The obstacle reaches x=38 after 18 frames.
        assert!((18..=20).contains(&report.frames), "{report}");
        assert_eq!(report.log, ["16711680"]);
    }

    #[test]
    fn clicks_the_middle_of_a_target() {
        let (report, events) = play(
            r#"let targets = find("00ff00", 0, 0, width(), height());
               click(targets[0].x, targets[0].y);
               click(targets[0].x + 0.4, targets[0].y);"#,
            |_| vec![(60, 20, 11, 11, 0x00ff00), (10, 10, 3, 3, 0x00ff00)],
            short(),
        );
        assert_eq!(report.ended, "the script ended", "{report}");
        assert_eq!(events, ["hover 65 25", "click 65 25", "hover 65 25", "click 65 25"]);
        assert_eq!(report.clicks, 2);
    }

    #[test]
    fn a_still_game_is_clicked_straight_away() {
        let (report, events) = play(
            r#"look(); click(10, 10); click(30, 10); click(50, 10); click(70, 10); click(90, 10);"#,
            |_| vec![(60, 20, 11, 11, 0x00ff00)],
            short(),
        );
        assert_eq!(report.clicks, 5, "{report}");
        assert_eq!(events.iter().filter(|e| e.starts_with("hover")).count(), 3, "{events:?}");
    }

    #[test]
    fn a_moving_target_is_pointed_at_before_every_press() {
        let (report, events) = play(
            r#"look(); click(100, 65); click(10, 10); click(30, 10); click(50, 10); click(70, 10);"#,
            runner,
            short(),
        );
        assert_eq!(report.clicks, 5, "{report}");
        assert_eq!(events.iter().filter(|e| e.starts_with("hover")).count(), 5, "{events:?}");
    }

    #[test]
    fn the_look_after_a_click_waits_for_the_screen_to_show_it() {
        // The target stays on screen for a few frames after it was hit, as on a real one.
        let (report, events) = play(
            r#"click(65, 25); click(5, 5); look(); print(color(65, 25)); click(5, 5); look(); print("on");"#,
            |tick| if tick < 5 { vec![(60, 20, 11, 11, 0x00ff00), (0, 0, 11, 11, 0x00ff00)] } else { vec![] },
            Limits { still: Duration::from_secs(2), ..short() },
        );
        assert_eq!(report.ended, "the script ended", "{report}");
        assert_eq!(report.log, [BACK.to_string(), "on".to_string()], "{report}");
        // Both clicks left together. A spot that never changes is waited for only so long.
        let clicked: Vec<&String> = events.iter().filter(|e| e.starts_with("click")).collect();
        assert_eq!(clicked, ["click 65 25", "click 5 5", "click 5 5"]);
        assert!(report.elapsed < Duration::from_secs(1), "{report}");
        // A moving target changes its spot at once, before the click can have shown.
        let (report, _) = play(
            r#"click(100, 65); let t = now(); look(); print(now() - t >= 40);"#,
            runner,
            short(),
        );
        assert_eq!(report.log, ["true"], "{report}");
    }

    #[test]
    fn a_click_on_something_fixed_does_not_hold_up_the_others() {
        // The target goes once hit; the icon in the corner never does.
        let (report, _) = play(
            r#"click(65, 25); click(5, 5); let t = now(); look(); print(now() - t < 300);"#,
            |tick| if tick < 3 { vec![(60, 20, 11, 11, 0x00ff00), (0, 0, 11, 11, 0x00ff00)] } else { vec![(0, 0, 11, 11, 0x00ff00)] },
            Limits { still: Duration::from_secs(2), ..short() },
        );
        assert_eq!(report.log, ["true"], "{report}");
    }

    #[test]
    fn a_slow_screen_is_learnt_and_waited_out() {
        // The target goes a quarter of a second after it was hit, as on an emulator.
        let (report, _) = play_on(
            true,
            r#"click(65, 25); look(); print(color(65, 25)); click(65, 25); let t = now(); look(); print(now() - t >= 200);"#,
            |ms| if ms < 250 { vec![(60, 20, 11, 11, 0x00ff00)] } else { vec![] },
            Limits { still: Duration::from_secs(2), ..short() },
        );
        assert_eq!(report.log, [BACK.to_string(), "true".to_string()], "{report}");
        assert!(report.to_string().contains("ms to show here"), "{report}");
    }

    #[test]
    fn a_short_swipe_is_waited_for_like_a_click() {
        let (report, _) = play(
            r#"drag(60, 25, 70, 25, 20); look(); print(color(65, 25)); let t = now(); drag(0, 0, 100, 0, 20); look(); print(now() - t < 100);"#,
            |tick| if tick < 5 { vec![(60, 20, 11, 11, 0x00ff00)] } else { vec![] },
            Limits { still: Duration::from_secs(2), ..short() },
        );
        assert_eq!(report.log, [BACK.to_string(), "true".to_string()], "{report}");
    }

    #[test]
    fn clicks_on_what_covers_the_game_are_not_sent() {
        let (report, events) = play(r#"click(117, 10); drag(10, 10, 119, 10, 20); hover(116, 1); click(10, 10);"#, runner, short());
        assert_eq!(events, ["hover 10 10", "click 10 10"]);
        assert_eq!(report.covered, 3, "{report}");
        assert!(report.to_string().contains("covers the game"), "{report}");
    }

    #[test]
    fn patches_carry_their_average_colour() {
        // A dark disc with a bright mark in the middle reads as dark, whatever its centre pixel is.
        let (report, _) = play(
            r#"let b = find_other(0x202020, 0, 0, width(), height(), 20)[0]; print(b.color); print(color(b.x, b.y));"#,
            |_| vec![(40, 20, 20, 20, 0x000000), (48, 28, 4, 4, 0xff0000)],
            short(),
        );
        assert_eq!(report.log, ["655360", "16711680"], "{report}");
    }

    #[test]
    fn reads_a_board_by_cells() {
        let (report, _) = play(
            r#"let g = grid(0, 0, 120, 80, 3, 2);
               print(g[0][0] == 0x0000ff); print(near(g[1][2], 0xffffff)); print(g[1][0] == 0x202020);"#,
            // The icon in the middle of the first cell does not decide its colour.
            |_| vec![(0, 0, 40, 40, 0x0000ff), (18, 18, 4, 4, 0xffffff), (80, 40, 40, 40, 0xfefefe)],
            short(),
        );
        assert_eq!(report.log, ["true", "true", "true"], "{report}");
    }

    #[test]
    fn presses_only_game_keys_and_lets_go() {
        let (report, events) = play(r#"press("ArrowLeft"); tap("ctrl");"#, runner, short());
        assert!(report.ended.contains("presses only"), "{report}");
        assert_eq!(events, ["left down", "left up"]);
    }

    #[test]
    fn done_ends_even_inside_try() {
        let (report, _) = play(
            r#"fn stop() { done("won") } try { stop() } catch { print("caught") } print("after");"#,
            runner,
            short(),
        );
        assert_eq!(report.ended, "done: won", "{report}");
        assert!(report.log.is_empty(), "{report}");
    }

    #[test]
    fn a_loop_that_never_looks_is_ended() {
        let started = Instant::now();
        let (report, _) = play("loop { }", runner, short());
        assert!(report.ended.contains("without look()"), "{report}");
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn a_still_picture_and_the_time_limit_end_play() {
        let (report, _) = play("loop { look(); }", |_| vec![], short());
        assert!(report.ended.contains("never changed"), "{report}");
        let (report, _) = play("loop { look(); }", |tick| vec![(tick.min(3), 0, 5, 5, 0xff0000)], short());
        assert!(report.ended.contains("stopped changing"), "{report}");
        let limits = Limits { duration: Duration::from_millis(200), ..short() };
        let (report, _) = play("loop { look(); sleep(20); }", runner, limits);
        assert!(report.ended.starts_with("time limit"), "{report}");
    }

    #[test]
    fn watches_movement_and_uses_the_mouse() {
        let (report, events) = play(
            r#"look();
               let blobs = moved(0, 0, width(), height());
               print(blobs.len() > 0 && changed(0, 0, 120, 80) > 0);
               print(other(0x202020, 0, 0, 120, 80));
               hover(1.6, 500); drag(0, 0, 10.0, 10, 100);
               let t = now(); sleep(40); sleep(10.0); print(now() - t < 500);"#,
            runner,
            short(),
        );
        assert_eq!(report.log, ["true", "100", "true"], "{report}");
        assert_eq!(events, ["hover 2 79", "drag (0, 0) (10, 10)"]);
    }

    #[test]
    fn mistakes_are_reported_with_their_line() {
        let (report, _) = play("look();\nclik(1, 2);", runner, short());
        assert!(report.ended.starts_with("script error:") && report.ended.contains("line 2"), "{report}");
        let events = Rc::new(RefCell::new(Vec::new()));
        let io = Box::new(Fake { tick: 0, by_clock: false, clicked_at: None, draw: runner, events });
        let error = run("let = ;", io, (W, H), short()).unwrap_err();
        assert!(error.to_string().contains("does not compile"), "{error}");
    }
}
