use anyhow::{anyhow, Result};
use buadive_agent::{AgentHarness, harness::Activity};
use buadive_core::{AppConfig, SteeringHub};
use buadive_voice::VoiceEngine;
use fontdue::Font;
use buadive_cursor::typography::{inter, advance, draw_text};
use parking_lot::RwLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tiny_skia::{
    Color, FillRule, FilterQuality, Paint, PathBuilder, Pixmap, PixmapPaint, Transform,
};

#[cfg_attr(windows, path = "notch_windows.rs")]
#[cfg_attr(target_os = "macos", path = "notch_macos.rs")]
mod platform;
use platform::Host;
pub use platform::{rebind, registered, release_shortcut, wake};

/// On a Mac, answers are written on the screen instead of holding it open.
const ANSWERS_ON_SCREEN: bool = cfg!(target_os = "macos");

/// Sleek, compact MacBook-Pro–style Dynamic Notch dimensions (logical px, DPI-scaled cleanly).
const IDLE_W: i32 = 166;
const IDLE_H: i32 = 26;
const EXP_W: i32 = 492;
const EXP_BASE_H: i32 = 114;
const ROW1_Y0: f32 = 6.0;
const ROW1_H: f32 = 28.0;
const ROW_H: f32 = 24.0;
const EXPAND_PAD_TOP: f32 = 4.0;
const EXPAND_LINE_H: f32 = 15.5;
const EXPAND_PAD_BOT: f32 = 10.0;
const MAX_EXPAND_LINES: usize = 7;

/// Keep notch gently visible for 14s after BUADive finishes answering so the user can read Output!
const OUTPUT_HOLD_SECS: u64 = 14;

pub struct NotchShared {
    pub harness: AgentHarness,
    pub voice: VoiceEngine,
    pub hub: SteeringHub,
    pub config: Arc<RwLock<AppConfig>>,
    pub open_companion: Arc<AtomicBool>,
}

struct NotchRows<'a> {
    flash: Option<(&'a str, f32)>,
    activity: Activity,
    clock: &'a str,
    seconds: f32,
    speech: &'a str,
    thinking: &'a str,
    tools: &'a str,
    tool_history: &'a [String],
    output: &'a str,
    running: bool,
    listening: bool,
}

/// What a platform needs to frame the finished drawing.
#[derive(Clone, Copy)]
#[cfg_attr(windows, allow(dead_code))]
struct Look<'a> {
    t: f32,
    scale: f32,
    wave: &'a [f32; 16],
}

#[derive(Clone, Copy, Default)]
struct RowGeometry {
    row_y: [(f32, f32); 4],
    detail_y: (f32, f32),
    total_h: f32,
}

struct NotchWindowState {
    shared: Arc<NotchShared>,
    font_bold: Option<&'static Font>,
    font_reg: Option<&'static Font>,
    expanded: bool,
    anim_progress: f32,
    extra_h: f32,
    extra_vel: f32,
    expanded_row: Option<usize>,
    hovered_row: Option<usize>,
    hovered_stop: bool,
    tracking_mouse: bool,
    dismissed_output_at: Option<Instant>,
    animation_origin: Instant,
    last_tick: Instant,
    velocity: f32,
    scale: f32,
    last_screen_w: i32,
    wave: [f32; 16],
    timer_running: bool,
    stop_flash_until: Option<Instant>,
    /// When the answer last written on the screen was published.
    caption: Option<Instant>,
    /// How much of an unfinished answer has been sent to the screen.
    drafted: usize,
}

static NOTCH_STATE: OnceLock<Arc<parking_lot::Mutex<Option<NotchWindowState>>>> = OnceLock::new();

fn state_slot() -> &'static Arc<parking_lot::Mutex<Option<NotchWindowState>>> {
    NOTCH_STATE.get_or_init(|| Arc::new(parking_lot::Mutex::new(None)))
}

fn bua_logo_pixmap() -> &'static Pixmap {
    static LOGO: OnceLock<Pixmap> = OnceLock::new();
    LOGO.get_or_init(|| {
        let raw = include_bytes!(concat!(env!("OUT_DIR"), "/logo.rgba"));
        let mut pix = Pixmap::new(256, 256).expect("256x256 logo pixmap");
        let dst = pix.data_mut();
        // Convert straight RGBA (from build.rs) -> premultiplied RGBA (required by tiny_skia!)
        for (s, d) in raw.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
            let a = s[3] as u16;
            d[0] = ((s[0] as u16 * a + 127) / 255) as u8;
            d[1] = ((s[1] as u16 * a + 127) / 255) as u8;
            d[2] = ((s[2] as u16 * a + 127) / 255) as u8;
            d[3] = s[3];
        }
        pix
    })
}

/// Spawns the native MacBook Pro–style Dynamic Notch overlay on a dedicated UI thread.
/// Uses zero idle CPU/GPU when collapsed and idle.
pub fn spawn_dynamic_notch(shared: Arc<NotchShared>) -> Result<()> {
    *state_slot().lock() = Some(NotchWindowState {
        shared: Arc::clone(&shared),
        font_bold: inter(true),
        font_reg: inter(false),
        expanded: false,
        anim_progress: 0.0,
        extra_h: 0.0,
        extra_vel: 0.0,
        expanded_row: None,
        hovered_row: None,
        hovered_stop: false,
        tracking_mouse: false,
        dismissed_output_at: None,
        animation_origin: Instant::now(),
        last_tick: Instant::now(),
        velocity: 0.0,
        scale: 1.0,
        last_screen_w: 0,
        wave: [0.0; 16],
        timer_running: false,
        stop_flash_until: None,
        caption: None,
        drafted: 0,
    });

    std::thread::Builder::new()
        .name("buadive-dynamic-notch".into())
        .spawn(move || {
            if let Err(e) = platform::run_notch_window(shared) {
                tracing::warn!("Dynamic Notch thread exited: {e:#}");
            }
        })?;
    Ok(())
}

fn ensure_timer(host: Host, st: &mut NotchWindowState, run: bool) {
    if run != st.timer_running {
        platform::set_timer(host, run);
        st.timer_running = run;
    }
}

fn toggle_mic(host: Host) {
    if let Some(st) = state_slot().lock().as_mut() {
        let on = st.shared.voice.toggle_listening();
        if !on {
            st.expanded_row = None;
        }
        st.last_tick = Instant::now();
        ensure_timer(host, st, true);
    }
}

fn stop_icon_bounds(anim_progress: f32) -> (f32, f32, f32, f32) {
    let w = IDLE_W as f32 + (EXP_W - IDLE_W) as f32 * anim_progress;
    // Compact 24x24 circular stop icon button on top-right (Row 1), with generous click target
    let cx = w - 22.0;
    let cy = ROW1_Y0 + ROW1_H * 0.5;
    (cx - 20.0, cy - 17.0, cx + 20.0, cy + 17.0)
}

fn compute_row_geometry(expanded_row: Option<usize>, extra_h: f32) -> RowGeometry {
    let mut g = RowGeometry::default();
    let mut y = ROW1_Y0;
    for r in 0..4 {
        let rh = if r == 0 { ROW1_H } else { ROW_H };
        g.row_y[r] = (y, y + rh);
        y += rh;
        if expanded_row == Some(r) && extra_h > 1.0 {
            g.detail_y = (y, y + extra_h);
            y += extra_h;
        }
    }
    g.total_h = (EXP_BASE_H as f32) + extra_h;
    g
}

fn hit_test_expanded(st: &NotchWindowState, client_x: i32, client_y: i32) -> (bool, Option<usize>) {
    if st.anim_progress < 0.75 {
        return (false, None);
    }
    let lx = client_x as f32 / st.scale.max(0.5);
    let ly = client_y as f32 / st.scale.max(0.5);
    let (sx0, sy0, sx1, sy1) = stop_icon_bounds(st.anim_progress);
    if lx >= sx0 && lx <= sx1 && ly >= sy0 && ly <= sy1 {
        return (true, None);
    }
    let g = compute_row_geometry(st.expanded_row, st.extra_h);
    if lx < 0. || lx > EXP_W as f32 { return (false, None); }
    for r in 0..4 {
        let (y0, y1) = g.row_y[r];
        if ly >= y0 && ly <= y1 {
            return (false, Some(r));
        }
    }
    // Clicking inside an open detail drawer collapses it cleanly
    if let Some(er) = st.expanded_row {
        if ly >= g.detail_y.0 && ly <= g.detail_y.1 {
            return (false, Some(er));
        }
    }
    (false, None)
}

fn update_hover(st: &mut NotchWindowState, client_x: i32, client_y: i32) {
    if !st.expanded {
        st.hovered_row = None;
        st.hovered_stop = false;
        return;
    }
    let (stop, row) = hit_test_expanded(st, client_x, client_y);
    st.hovered_stop = stop;
    st.hovered_row = row;
}

fn handle_notch_click(host: Host, x: i32, y: i32) {
    let mut guard = state_slot().lock();
    let Some(st) = guard.as_mut() else { return };
    if st.expanded {
        let (over_stop, over_row) = hit_test_expanded(st, x, y);
        if over_stop {
            let live = st.shared.harness.status();
            let already_stopping = st.shared.hub.is_cancelled();
            st.shared.hub.request_cancel();
            st.expanded_row = None;
            if live.running {
                st.shared.harness.set_status_text("Stopping…");
                // A second Stop click while cancelling also mutes the mic cleanly
                if already_stopping && st.shared.voice.is_listening() {
                    st.shared.voice.stop_listening();
                }
            } else {
                if st.shared.voice.is_listening() {
                    st.shared.voice.stop_listening();
                }
                st.dismissed_output_at = live.output_updated_at;
            }
            st.stop_flash_until = Some(Instant::now() + Duration::from_millis(280));
            st.last_tick = Instant::now();
            ensure_timer(host, st, true);
            drop(guard);
            render_and_present(host);
        } else if let Some(row_idx) = over_row {
            st.expanded_row = if st.expanded_row == Some(row_idx) {
                None
            } else {
                Some(row_idx)
            };
            st.last_tick = Instant::now();
            ensure_timer(host, st, true);
            drop(guard);
            render_and_present(host);
        }
    } else {
        drop(guard);
        toggle_mic(host);
    }
}

fn expanded_detail_lines(
    row_idx: usize,
    rows: &NotchRows<'_>,
    font: Option<&Font>,
    scale: f32,
) -> Vec<String> {
    let max_w = (EXP_W as f32 - 36.0) * scale;
    let font_px = 11.5 * scale;
    let source = match row_idx {
        0 => rows.speech.to_string(),
        1 => rows.thinking.to_string(),
        2 => {
            if rows.tool_history.is_empty() {
                rows.tools.to_string()
            } else {
                rows.tool_history
                    .iter()
                    .rev()
                    .take(MAX_EXPAND_LINES)
                    .rev()
                    .map(|item| format!("· {}", item))
                    .collect::<Vec<_>>()
                    .join("\n")
            }
        }
        _ => rows.output.to_string(),
    };
    let trimmed = source.trim();
    if trimmed.is_empty() {
        return vec!["(empty)".to_string()];
    }
    wrap_text_lines(trimmed, font, font_px, max_w, MAX_EXPAND_LINES)
}

fn target_extra_height(
    expanded_row: Option<usize>,
    rows: &NotchRows<'_>,
    font: Option<&Font>,
    scale: f32,
) -> f32 {
    let Some(r) = expanded_row else {
        return 0.0;
    };
    let lines = expanded_detail_lines(r, rows, font, scale);
    let n = lines.len().clamp(1, MAX_EXPAND_LINES) as f32;
    EXPAND_PAD_TOP + n * EXPAND_LINE_H + EXPAND_PAD_BOT
}

/// Writes each reply on the screen as it arrives, and clears it when the next task starts.
fn update_caption(st: &mut NotchWindowState, live: &buadive_agent::LiveStatus) {
    let draft = live.draft_text.trim();
    if !draft.is_empty() {
        if draft.len() != st.drafted {
            st.drafted = draft.len();
            buadive_cursor::stream_caption(draft);
        }
        return;
    }
    let text = live.output_text.trim();
    let latest = live.output_updated_at.filter(|at| !text.is_empty() && !live.output_quiet && st.dismissed_output_at != Some(*at));
    if latest == st.caption && st.drafted == 0 {
        return;
    }
    // A draft that ends without a new reply was withdrawn, so it is cleared.
    let new = latest.filter(|_| latest != st.caption);
    (st.caption, st.drafted) = (latest, 0);
    match new {
        Some(_) => buadive_cursor::show_caption(text, buadive_cursor::reading_time(text)),
        None => buadive_cursor::clear_caption(),
    }
}

fn tick_notch_animation(host: Host) {
    {
        let mut guard = state_slot().lock();
        let Some(st) = guard.as_mut() else { return };
        let dt = st.last_tick.elapsed().as_secs_f32().min(0.05);
        st.last_tick = Instant::now();
        let voice = st.shared.voice.ui_state();
        let live = st.shared.harness.status();
        if live.running
            && !buadive_cursor::is_synthetic_escape_active()
            && platform::escape_down()
        {
            st.shared.hub.request_cancel();
        }
        let listening = st.shared.voice.is_listening();
        let output_fresh = live.output_updated_at.is_some_and(|at| {
            st.dismissed_output_at != Some(at)
                && !live.output_text.trim().is_empty()
                && at.elapsed() < Duration::from_secs(OUTPUT_HOLD_SECS)
        });
        let output_fresh = output_fresh && !ANSWERS_ON_SCREEN;
        st.expanded = listening || live.running || output_fresh || st.expanded_row.is_some();
        let target = if st.expanded { 1.0 } else { 0.0 };
        if ANSWERS_ON_SCREEN {
            update_caption(st, &live);
        }

        // Critically damped spring for width/base expansion
        let diff = st.anim_progress - target;
        let rate = 24.0;
        let decay = (-rate * dt).exp();
        let v = st.velocity + rate * diff;
        st.anim_progress = target + (diff + v * dt) * decay;
        st.velocity = (st.velocity - rate * v * dt) * decay;

        // Smooth spring for individual clicked-row vertical expansion
        let speech_str = resolve_speech_text(&voice, &live, st.stop_flash_until);
        let rows = NotchRows {
            speech: &speech_str,
            flash: None,
            activity: live.activity,
            clock: &live.output_clock,
            seconds: st.animation_origin.elapsed().as_secs_f32() % 60.0,
            thinking: &live.thinking_text,
            tools: &live.tool_text,
            tool_history: &live.tool_history,
            output: &live.output_text,
            running: live.running,
            listening,
        };
        let target_extra = if st.expanded {
            target_extra_height(st.expanded_row, &rows, st.font_reg, st.scale)
        } else {
            0.0
        };
        let ediff = st.extra_h - target_extra;
        let ev = st.extra_vel + rate * ediff;
        st.extra_h = (target_extra + (ediff + ev * dt) * decay).max(0.0);
        st.extra_vel = (st.extra_vel - rate * ev * dt) * decay;

        for (bar, level) in st.wave.iter_mut().zip(voice.waveform) {
            *bar += (level - *bar) * (1.0 - (-22.0 * dt).exp());
        }

        let base_settled = (target - st.anim_progress).abs() < 0.001 && st.velocity.abs() < 0.04;
        let extra_settled = (target_extra - st.extra_h).abs() < 0.2 && st.extra_vel.abs() < 0.5;
        if base_settled && extra_settled {
            st.anim_progress = target;
            st.velocity = 0.0;
            st.extra_h = target_extra;
            st.extra_vel = 0.0;
            if !st.expanded {
                ensure_timer(host, st, false);
            }
        }
    }
    render_and_present(host);
}

fn resolve_speech_text(
    voice: &buadive_voice::VoiceUiState,
    live: &buadive_agent::LiveStatus,
    stop_flash_until: Option<Instant>,
) -> String {
    if stop_flash_until.is_some_and(|until| Instant::now() < until) {
        return "Stopped".to_string();
    }
    if !voice.partial_transcript.is_empty() {
        voice.partial_transcript.clone()
    } else if live.running && !live.goal.is_empty() {
        live.goal.clone()
    } else if !voice.last_heard.is_empty() {
        voice.last_heard.clone()
    } else if !live.goal.is_empty() {
        live.goal.clone()
    } else if voice.listening {
        "Listening…".to_string()
    } else {
        String::new()
    }
}

fn flash_strength(since_start: f32, since_last: f32) -> f32 {
    let t = (since_start / 0.18).min((1.95 - since_last) / 0.33).clamp(0., 1.);
    t * t * (3. - 2. * t)
}

fn render_and_present(host: Host) {
    let guard = state_slot().lock();
    let Some(st) = guard.as_ref() else { return };
    let voice = st.shared.voice.ui_state();
    let live = st.shared.harness.status();
    let speech = resolve_speech_text(&voice, &live, st.stop_flash_until);
    let rows = NotchRows {
        speech: &speech,
        flash: live.action_flash.as_ref().and_then(|(start, last, label)| {
            let strength = flash_strength(start.elapsed().as_secs_f32(), last.elapsed().as_secs_f32());
            (strength > 0. && matches!(live.activity, Activity::Acting | Activity::Idle)
                && !st.tracking_mouse && st.expanded_row.is_none()
                && !st.shared.hub.is_cancelled()).then_some((label.as_str(), strength))
        }),
        activity: live.activity,
        clock: &live.output_clock,
        seconds: st.animation_origin.elapsed().as_secs_f32() % 60.0,
        thinking: &live.thinking_text,
        tools: &live.tool_text,
        tool_history: &live.tool_history,
        output: &live.output_text,
        running: live.running,
        listening: st.shared.voice.is_listening(),
    };
    let flashing = st.stop_flash_until.is_some_and(|until| Instant::now() < until);
    if let Some(frame) = paint_notch(
        st.anim_progress,
        st.extra_h,
        st.scale,
        &st.wave,
        &rows,
        st.expanded_row,
        st.hovered_row,
        st.hovered_stop,
        flashing,
        st.font_reg,
        st.font_bold,
    ) {
        platform::present(host, frame, Look { t: st.anim_progress, scale: st.scale, wave: &st.wave });
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_notch(
    t: f32,
    extra_h: f32,
    scale: f32,
    wave: &[f32; 16],
    rows: &NotchRows<'_>,
    expanded_row: Option<usize>,
    hovered_row: Option<usize>,
    hovered_stop: bool,
    stop_flashing: bool,
    regular: Option<&Font>,
    bold: Option<&Font>,
) -> Option<Pixmap> {
    let lw = IDLE_W as f32 + (EXP_W - IDLE_W) as f32 * t;
    let lh = IDLE_H as f32 + (EXP_BASE_H - IDLE_H) as f32 * t + extra_h * t;
    let w = (lw * scale).round().max(1.0);
    let h = (lh * scale).round().max(1.0);
    let mut frame = Pixmap::new(w as u32, h as u32)?;

    // Pure borderless obsidian MacBook notch — ZERO white outline!
    let body = notch_path(w, h, (13.0 + t * 9.0) * scale)?;
    let mut paint = Paint::default();
    paint.set_color(Color::BLACK);
    paint.anti_alias = true;
    frame.fill_path(&body, &paint, FillRule::Winding, Transform::identity(), None);

    let transform = Transform::from_scale(scale, scale);

    // Crisp BUA PNG logo on the left (present in both idle pill and Row 1 of expanded notch!)
    let logo_size = (15.0 + t * 3.0) * scale;
    let logo_x = (14.0 + t * 1.0) * scale;
    let logo_y = ((IDLE_H as f32 * 0.5) * (1.0 - t) + (ROW1_Y0 + ROW1_H * 0.5) * t) * scale
        - logo_size * 0.5;
    let logo_scale = logo_size / 256.0;
    frame.draw_pixmap(
        0,
        0,
        bua_logo_pixmap().as_ref(),
        &PixmapPaint {
            quality: FilterQuality::Bicubic,
            ..Default::default()
        },
        Transform::from_row(logo_scale, 0.0, 0.0, logo_scale, logo_x, logo_y),
        None,
    );

    // Monochrome level meter.
    let bars = 16usize;
    let wave_x0 = (IDLE_W as f32 * 0.5 - 12.0) * (1.0 - t) + 40.0 * t;
    let wave_cy = (IDLE_H as f32 * 0.5) * (1.0 - t) + (ROW1_Y0 + ROW1_H * 0.5) * t;
    for i in 0..bars {
        let u = i as f32 / (bars - 1) as f32;
        let a = wave[i];
        let ease = (u * std::f32::consts::PI).sin();
        let active_amp = if rows.listening { a } else { a * 0.25 };
        let height = 2.2 + t * (2.2 + active_amp * 13.5) * ease;
        let bx = wave_x0 + i as f32 * (2.8 + t * 0.35);
        let by = wave_cy - height * 0.5;
        let level = (101. + t * (67. + 72. * active_amp.min(1.))) as u8;
        paint.set_color(Color::from_rgba8(level, level, level, 245));
        let bar = rounded_rect(bx, by, 1.5, height, 0.75)?;
        frame.fill_path(&bar, &paint, FillRule::Winding, transform, None);
    }

    if t <= 0.72 {
        return Some(frame);
    }

    let alpha_f = ((t - 0.72) / 0.28).clamp(0.0, 1.0);
    let alpha = (alpha_f * 255.0) as u8;
    let g = compute_row_geometry(expanded_row, extra_h);

    // Subtle hover/expanded row pill background (NO hard borders or divider lines!)
    for r in 0..4 {
        let is_exp = expanded_row == Some(r);
        let is_hov = hovered_row == Some(r);
        if is_exp || is_hov {
            let (y0, y1) = g.row_y[r];
            let rx0 = if r == 0 { 92.0 } else { 10.0 };
            let rx1 = if r == 0 { lw - 42.0 } else { lw - 10.0 };
            let bg_a = ((if is_exp { 36.0 } else { 22.0 }) * alpha_f) as u8;
            paint.set_color(Color::from_rgba8(255, 255, 255, bg_a));
            if let Some(bg) = rounded_rect(rx0, y0 + 1.0, (rx1 - rx0).max(20.0), (y1 - y0 - 2.0).max(12.0), 7.0) {
                frame.fill_path(&bg, &paint, FillRule::Winding, transform, None);
            }
        }
    }

    // Compact Stop Icon ONLY (top-right, Row 1) — NO giant white pill, NO "Stop" label!
    let stop_cx = lw - 22.0;
    let stop_cy = ROW1_Y0 + ROW1_H * 0.5;
    let stop_r = 10.5;
    if let Some(circle) = PathBuilder::from_circle(stop_cx, stop_cy, stop_r) {
        let circle_color = if stop_flashing {
            Color::from_rgba8(239, 68, 68, alpha)
        } else if hovered_stop {
            Color::from_rgba8(56, 56, 62, alpha)
        } else {
            Color::from_rgba8(32, 32, 36, alpha)
        };
        paint.set_color(circle_color);
        frame.fill_path(&circle, &paint, FillRule::Winding, transform, None);
    }
    let sq_color = if stop_flashing {
        Color::from_rgba8(255, 255, 255, alpha)
    } else if rows.running || hovered_stop {
        Color::from_rgba8(248, 113, 113, alpha)
    } else {
        Color::from_rgba8(224, 224, 230, alpha)
    };
    paint.set_color(sq_color);
    if let Some(sq) = rounded_rect(stop_cx - 3.6, stop_cy - 3.6, 7.2, 7.2, 1.8) {
        frame.fill_path(&sq, &paint, FillRule::Winding, transform, None);
    }

    // A steady label and a motion signature remain visible even before the first model token.
    let (phase, active_row) = match rows.activity {
        Activity::Thinking => ("Thinking", 1),
        Activity::Verifying => ("Verifying", 1),
        Activity::Reading => ("Reading", 2),
        Activity::Acting => ("Acting", 2),
        Activity::Watching => ("Watching", 2),
        Activity::Idle if rows.listening => ("Listening", 0),
        Activity::Idle => ("", 0),
    };
    let face = bold.or(regular);
    let badge_w = 34. + buadive_cursor::typography::measure_text(phase, 11. * scale, face) / scale;
    let badge_x = lw - 43. - badge_w;
    if !phase.is_empty() {
        paint.set_color(Color::from_rgba8(239, 239, 241, alpha));
        let badge = rounded_rect(badge_x, 9.5, badge_w, 21., 7.)?;
        frame.fill_path(&badge, &paint, FillRule::Winding, transform, None);
        // One restrained progress glyph, with a different cadence for action and thought.
        let turns = if rows.activity == Activity::Acting { 1.5 } else { 1. };
        let angle = rows.seconds * turns * std::f32::consts::TAU;
        for i in 0..10 {
            let a = angle + i as f32 * std::f32::consts::TAU / 10.;
            let x = badge_x + 12.5 + 4.2 * a.cos();
            let y = 20. + 4.2 * a.sin();
            let tick = PathBuilder::from_circle(x, y, 0.96)?;
            paint.set_color(Color::from_rgba8(19, 19, 21, ((50 + 22 * i) as f32 * alpha_f) as u8));
            frame.fill_path(&tick, &paint, FillRule::Winding, transform, None);
        }
        if let Some(f) = face {
            draw_text(&mut frame, f, phase, 11. * scale, ((badge_x + 23.) * scale) as i32,
                (24. * scale) as i32, scale_rgb((18, 18, 20), alpha_f));
        }
    }

    // Row 1: User spoken transcript / active goal (tail-truncated so newest spoken words stay in view)
    if let Some(f) = regular {
        let text_x = 98.0;
        let right = if phase.is_empty() { lw - 46. } else { badge_x - 10. };
        let max_w = (right - text_x - 14.).max(30.) * scale;
        let size = 13.0 * scale;
        let shown = if rows.speech.is_empty() {
            "Listening…".to_string()
        } else {
            truncate_tail(rows.speech, f, size, max_w)
        };
        let col = if rows.speech.is_empty() {
            scale_rgb((138, 138, 146), alpha_f)
        } else {
            scale_rgb((246, 246, 249), alpha_f)
        };
        let baseline = (g.row_y[0].0 + 18.5) * scale;
        draw_text(&mut frame, f, &shown, size, (text_x * scale) as i32, baseline as i32, col);
    }

    let row_specs = [
        (1, "Plan", rows.thinking, (215, 215, 220)),
        (2, "Tools", rows.tools, (184, 184, 192)),
        (3, "Reply", rows.output, (238, 238, 244)),
    ];
    for (r_idx, label, content, text_rgb) in row_specs {
        let (y0, y1) = g.row_y[r_idx];
        let cy = (y0 + y1) * 0.5;
        let active = r_idx == active_row;
        if active {
            let rail = rounded_rect(9., cy - 5., 2., 10., 1.)?;
            paint.set_color(Color::from_rgba8(222, 222, 226, alpha));
            frame.fill_path(&rail, &paint, FillRule::Winding, transform, None);
        }

        // Subtle micro tag ("Think", "Tools", "Reply")
        if let Some(fb) = bold.or(regular) {
            let tag_size = 10.2 * scale;
            draw_text(
                &mut frame,
                fb,
                label,
                tag_size,
                (17.0 * scale) as i32,
                ((cy + 3.6) * scale) as i32,
                scale_rgb(if active { (239, 239, 241) } else { (148, 148, 154) }, alpha_f),
            );
        }

        // Single-line compact content (head-truncated cleanly so replies & thoughts read left-to-right!)
        if let Some(f) = regular {
            let content_x = 59.0;
            let has_time = r_idx == 3 && !content.is_empty() && !rows.clock.is_empty();
            let inset = if has_time { 78. } else { 18. };
            if has_time {
                draw_text(&mut frame, f, rows.clock, 10.8 * scale, ((lw - 62.) * scale) as i32,
                    ((cy + 3.8) * scale) as i32, scale_rgb((155, 165, 173), alpha_f));
            }
            let max_w = (lw - inset - content_x).max(60.0) * scale;
            let size = if r_idx == 3 { 12.2 * scale } else { 11.6 * scale };
            let flat = content.trim().replace('\n', "  ");
            let display = if flat.is_empty() {
                if active { format!("{phase}…") } else { "—".into() }
            } else {
                truncate_head(&flat, f, size, max_w)
            };
            let col = if active {
                scale_rgb((233, 237, 245), alpha_f)
            } else if flat.is_empty() {
                scale_rgb((90, 90, 98), alpha_f)
            } else {
                scale_rgb(text_rgb, alpha_f)
            };
            draw_text(
                &mut frame,
                f,
                &display,
                size,
                (content_x * scale) as i32,
                ((cy + 4.0) * scale) as i32,
                col,
            );
        }
    }

    // Individually expanded row drawer (rendered softly inline right beneath the clicked row!)
    if let Some(er) = expanded_row {
        if extra_h > 6.0 {
            let (dy0, dy1) = g.detail_y;
            let drawer_h = (dy1 - dy0 - 4.0).max(8.0);
            paint.set_color(Color::from_rgba8(255, 255, 255, (14.0 * alpha_f) as u8));
            if let Some(box_p) = rounded_rect(12.0, dy0 + 1.0, lw - 24.0, drawer_h, 8.0) {
                frame.fill_path(&box_p, &paint, FillRule::Winding, transform, None);
            }
            if let Some(f) = regular {
                let lines = expanded_detail_lines(er, rows, Some(f), scale);
                let px = 11.5 * scale;
                let col = match er {
                    1 => scale_rgb((186, 186, 196), alpha_f),
                    2 => scale_rgb((196, 224, 220), alpha_f),
                    _ => scale_rgb((240, 240, 246), alpha_f),
                };
                for (i, line) in lines.iter().enumerate() {
                    let ly = dy0 + EXPAND_PAD_TOP + 12.0 + (i as f32) * EXPAND_LINE_H;
                    if ly + 3.0 > dy1 {
                        break;
                    }
                    draw_text(
                        &mut frame,
                        f,
                        line,
                        px,
                        (18.0 * scale) as i32,
                        (ly * scale) as i32,
                        col,
                    );
                }
            }
        }
    }

    // Keep the transcript, Stop and the timestamped reply available throughout the transition.
    let strength = rows.flash.map_or(0., |(_, a)| a) * alpha_f;
    if let Some((text, _)) = rows.flash {
        if let Some(f) = bold.or(regular) {
            let top = g.row_y[1].0;
            let bottom = if rows.output.is_empty() { g.row_y[3].1 } else { g.row_y[2].1 };
            let cover = rounded_rect(6., top, lw - 12., bottom - top, 10.)?;
            paint.set_color(Color::from_rgba8(0, 0, 0, (strength * 255.) as u8));
            frame.fill_path(&cover, &paint, FillRule::Winding, transform, None);
            let size = 19. * scale;
            let title = truncate_head(text, f, size, (lw - 50.) * scale);
            let width: f32 = title.chars().map(|c| advance(f.metrics(c, size).advance_width, size)).sum();
            let mut layer = Pixmap::new(w as u32, (36. * scale).ceil() as u32)?;
            draw_text(&mut layer, f, &title, size, ((w - width) * 0.5) as i32,
                (24. * scale) as i32, (246, 246, 248));
            let y = ((top + bottom) * 0.5 - 18. + (1. - strength) * 4.) * scale;
            let blur = (1. - strength) * 4. * scale;
            // A small, separable blur on the title only, never on the live controls.
            if blur >= 0.6 {
                for horizontal in [true, false] {
                    let src = layer.clone();
                    layer.fill(Color::TRANSPARENT);
                    for (k, weight) in [0.06, 0.24, 0.40, 0.24, 0.06].into_iter().enumerate() {
                        let delta = ((k as f32 - 2.) * blur * 0.65).round() as i32;
                        let (dx, dy) = if horizontal { (delta, 0) } else { (0, delta) };
                        layer.draw_pixmap(dx, dy, src.as_ref(), &PixmapPaint {
                            opacity: weight, blend_mode: tiny_skia::BlendMode::Plus, ..Default::default()
                        }, Transform::identity(), None);
                    }
                }
            }
            frame.draw_pixmap(0, y.round() as i32, layer.as_ref(), &PixmapPaint {
                opacity: strength, ..Default::default()
            }, Transform::identity(), None);
        }
    }
    Some(frame)
}

#[test]
fn action_flash_holds_through_a_burst_and_fades_out() {
    assert_eq!(flash_strength(0., 0.), 0.);
    assert_eq!(flash_strength(0.5, 0.5), 1.);
    assert_eq!(flash_strength(4., 0.01), 1.);
    assert_eq!(flash_strength(4., 2.), 0.);
}

fn scale_rgb(rgb: (u8, u8, u8), a: f32) -> (u8, u8, u8) {
    (
        (rgb.0 as f32 * a) as u8,
        (rgb.1 as f32 * a) as u8,
        (rgb.2 as f32 * a) as u8,
    )
}

fn truncate_tail(text: &str, f: &Font, size: f32, max_w: f32) -> String {
    let mut width = 0.0;
    let mut start = 0usize;
    for (idx, ch) in text.char_indices().rev() {
        width += advance(f.metrics(ch, size).advance_width, size);
        if width > max_w {
            start = idx + ch.len_utf8();
            if let Some(boundary) = text[start..].find(char::is_whitespace) {
                if boundary < 16 {
                    start += boundary + 1;
                }
            }
            break;
        }
    }
    if start == 0 {
        text.to_string()
    } else {
        format!("…{}", text[start..].trim_start())
    }
}

fn truncate_head(text: &str, f: &Font, size: f32, max_w: f32) -> String {
    let ellipsis_w = advance(f.metrics('…', size).advance_width, size);
    let mut width = 0.0;
    let mut cut = None;
    for (idx, ch) in text.char_indices() {
        let cw = advance(f.metrics(ch, size).advance_width, size);
        if width + cw + ellipsis_w > max_w {
            cut = Some(idx);
            break;
        }
        width += cw;
    }
    match cut {
        None => text.to_string(),
        Some(idx) => format!("{}…", text[..idx].trim_end()),
    }
}

fn wrap_text_lines(
    text: &str,
    font: Option<&Font>,
    size: f32,
    max_w: f32,
    max_lines: usize,
) -> Vec<String> {
    let measure = |s: &str| -> f32 {
        match font {
            Some(f) => s.chars().map(|c| advance(f.metrics(c, size).advance_width, size)).sum(),
            None => s.chars().count() as f32 * (size * 0.55),
        }
    };
    let mut out: Vec<String> = Vec::new();
    for para in text.lines() {
        let words: Vec<&str> = para.split_whitespace().collect();
        if words.is_empty() {
            continue;
        }
        let mut line = String::new();
        for word in words {
            let candidate = if line.is_empty() {
                word.to_string()
            } else {
                format!("{} {}", line, word)
            };
            if measure(&candidate) <= max_w || line.is_empty() {
                line = candidate;
            } else {
                out.push(line);
                if out.len() >= max_lines {
                    if let Some(last) = out.last_mut() {
                        if !last.ends_with('…') {
                            last.push('…');
                        }
                    }
                    return out;
                }
                line = word.to_string();
            }
        }
        if !line.is_empty() {
            out.push(line);
            if out.len() >= max_lines {
                return out;
            }
        }
    }
    out
}

fn notch_path(w: f32, h: f32, bottom_r: f32) -> Option<tiny_skia::Path> {
    let r = bottom_r.min(w * 0.45).min(h * 0.85);
    let mut pb = PathBuilder::new();
    pb.move_to(0.0, 0.0);
    pb.line_to(w, 0.0);
    pb.line_to(w, h - r);
    pb.quad_to(w, h, w - r, h);
    pb.line_to(r, h);
    pb.quad_to(0.0, h, 0.0, h - r);
    pb.close();
    pb.finish()
}

fn rounded_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<tiny_skia::Path> {
    let r = r.min(w * 0.5).min(h * 0.5);
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.quad_to(x + w, y, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.quad_to(x + w, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.quad_to(x, y + h, x, y + h - r);
    pb.line_to(x, y + r);
    pb.quad_to(x, y, x + r, y);
    pb.close();
    pb.finish()
}

pub fn preview(path: &str) -> Result<()> {
    let regular = inter(false);
    let bold = inter(true);
    let levels = [
        0.1, 0.2, 0.45, 0.32, 0.9, 0.62, 0.25, 0.15, 0.72, 0.9, 0.52, 0.2, 0.16, 0.36, 0.21, 0.1,
    ];
    let history = vec![
        "Opening Paint".to_string(),
        "Drawing the roof and windows".to_string(),
    ];
    let rows = NotchRows {
        flash: None,
        activity: Activity::Idle,
        clock: "14:08:37",
        seconds: 0.35,
        speech: "Draw a house with a red roof",
        thinking: "Checking the roof and windows against the canvas.",
        tools: "Drawing the roof and windows",
        tool_history: &history,
        output: "Drew the house in Paint with a red roof and two windows.",
        running: false,
        listening: true,
    };
    // Render compact 4-row preview
    paint_notch(
        1.0,
        0.0,
        1.5,
        &levels,
        &rows,
        None,
        None,
        false,
        false,
        regular,
        bold,
    )
    .ok_or_else(|| anyhow!("Could not paint notch"))?
    .save_png(path)?;

    for (activity, name) in [(Activity::Thinking, "thinking"), (Activity::Acting, "acting"),
        (Activity::Verifying, "verifying"), (Activity::Watching, "watching")] {
        let sample = NotchRows {
            flash: (activity == Activity::Acting).then_some(("Drawing the house", 1.)),
            activity, running: true, output: "", clock: "", thinking: "",
            tools: if activity == Activity::Watching { "Watching for changes…" } else { "Drawing the house…" },
            ..rows
        };
        paint_notch(1., 0., 1.5, &levels, &sample, None, None, false, false,
            regular, bold).ok_or_else(|| anyhow!("Could not paint activity"))?
            .save_png(format!("{}-{name}.png", path.trim_end_matches(".png")))?;
    }

    // Also render expanded Row 4 (Output) preview alongside for visual verification!
    let extra = target_extra_height(Some(3), &rows, regular, 1.5);
    let exp_path = if let Some(stem) = path.strip_suffix(".png") {
        format!("{}-expanded.png", stem)
    } else {
        format!("{}-expanded.png", path)
    };
    paint_notch(
        1.0,
        extra,
        1.5,
        &levels,
        &rows,
        Some(3),
        Some(3),
        false,
        false,
        regular,
        bold,
    )
    .ok_or_else(|| anyhow!("Could not paint expanded notch"))?
    .save_png(&exp_path)?;
    Ok(())
}
