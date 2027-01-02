//! Interactive SkyDive-inspired desktop text notes and contextual pointer answer popups.
//!
//! Two kinds of floating desktop cards share one lightweight renderer and hit-tester:
//! - `AnswerPopup`: opened right beside a pointed UI element when the user asks a pointing
//!   question (e.g. "what's this thing?"), offset so it never covers the target, and dismissible
//!   via the `×` button, `Esc`, or voice ("close popup" / "hide the output" / "done reading").
//! - `PlacedLabel`: SkyDive-style user-placed desktop text. Triggering placement lets the user
//!   click anywhere on the desktop with a live preview, type text directly in place, drag it to
//!   adjust its position, and switch color themes or text size (`A-` / `A+`) to stay readable on
//!   any background.
use crate::annotate::rounded_rect;
use crate::typography::{draw_text, inter, measure_text};
use buadive_core::config::OverlayScale;
use fontdue::Font;
use std::sync::atomic::{AtomicUsize, Ordering};
use tiny_skia::{Color, FillRule, LineCap, Paint, PathBuilder, Pixmap, Stroke, Transform};

#[cfg(windows)]
#[path = "desktop_notes/windows.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "desktop_notes/macos.rs"]
mod platform;
#[cfg(target_os = "linux")]
#[path = "desktop_notes/linux.rs"]
mod platform;

/// Maximum simultaneous user-placed desktop text cards.
pub(crate) const MAX_PLACED_NOTES: usize = 12;
const MAX_NOTE_CHARS: usize = 1500;
const SHADOW_PAD: f32 = 8.0;
const CARD_RADIUS: f32 = 12.0;
const TOOLBAR_H: f32 = 30.0;
const ANCHOR_CLEARANCE: i32 = 20;

static ACTIVE_NOTES: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn set_active_count(count: usize) {
    ACTIVE_NOTES.store(count, Ordering::Release);
}

/// Number of currently visible desktop popups and placed text notes.
pub fn active_count() -> usize {
    ACTIVE_NOTES.load(Ordering::Acquire)
}

/// High-contrast card color palettes readable on both light and dark desktop backgrounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NoteTheme {
    #[default]
    Midnight,
    Light,
    Amber,
    Sky,
    Mint,
}

impl NoteTheme {
    pub const ALL: [NoteTheme; 5] = [
        NoteTheme::Midnight,
        NoteTheme::Light,
        NoteTheme::Amber,
        NoteTheme::Sky,
        NoteTheme::Mint,
    ];

    pub fn from_index(index: usize) -> Option<Self> {
        Self::ALL.get(index).copied()
    }

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|&t| t == self).unwrap_or(0)
    }

    pub(crate) fn palette(self) -> ThemePalette {
        match self {
            NoteTheme::Midnight => ThemePalette {
                bg: (19, 26, 39, 242),
                fg: (241, 245, 255),
                muted: (148, 163, 184),
                border: (148, 163, 184, 96),
                divider: (255, 255, 255, 24),
                btn_bg: (255, 255, 255, 20),
                btn_hover: (255, 255, 255, 42),
                accent: (96, 165, 250),
                swatch: (30, 41, 59),
            },
            NoteTheme::Light => ThemePalette {
                bg: (248, 250, 252, 246),
                fg: (15, 23, 42),
                muted: (100, 116, 139),
                border: (100, 116, 139, 120),
                divider: (15, 23, 42, 22),
                btn_bg: (15, 23, 42, 16),
                btn_hover: (15, 23, 42, 34),
                accent: (37, 99, 235),
                swatch: (241, 245, 249),
            },
            NoteTheme::Amber => ThemePalette {
                bg: (254, 243, 199, 246),
                fg: (69, 26, 3),
                muted: (146, 64, 14),
                border: (217, 119, 6, 145),
                divider: (120, 53, 15, 28),
                btn_bg: (120, 53, 15, 18),
                btn_hover: (120, 53, 15, 36),
                accent: (217, 119, 6),
                swatch: (251, 191, 36),
            },
            NoteTheme::Sky => ThemePalette {
                bg: (12, 45, 72, 244),
                fg: (224, 242, 254),
                muted: (125, 211, 252),
                border: (56, 189, 248, 150),
                divider: (186, 230, 253, 30),
                btn_bg: (186, 230, 253, 22),
                btn_hover: (186, 230, 253, 46),
                accent: (56, 189, 248),
                swatch: (56, 189, 248),
            },
            NoteTheme::Mint => ThemePalette {
                bg: (6, 78, 59, 244),
                fg: (236, 253, 245),
                muted: (110, 231, 183),
                border: (52, 211, 153, 150),
                divider: (167, 243, 208, 30),
                btn_bg: (167, 243, 208, 22),
                btn_hover: (167, 243, 208, 46),
                accent: (52, 211, 153),
                swatch: (52, 211, 153),
            },
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct ThemePalette {
    pub bg: (u8, u8, u8, u8),
    pub fg: (u8, u8, u8),
    pub muted: (u8, u8, u8),
    pub border: (u8, u8, u8, u8),
    pub divider: (u8, u8, u8, u8),
    pub btn_bg: (u8, u8, u8, u8),
    pub btn_hover: (u8, u8, u8, u8),
    pub accent: (u8, u8, u8),
    pub swatch: (u8, u8, u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NoteSize {
    Small,
    #[default]
    Medium,
    Large,
}

impl NoteSize {
    pub fn smaller(self) -> Self {
        match self {
            NoteSize::Small => NoteSize::Small,
            NoteSize::Medium => NoteSize::Small,
            NoteSize::Large => NoteSize::Medium,
        }
    }

    pub fn larger(self) -> Self {
        match self {
            NoteSize::Small => NoteSize::Medium,
            NoteSize::Medium => NoteSize::Large,
            NoteSize::Large => NoteSize::Large,
        }
    }

    pub fn can_shrink(self) -> bool {
        self != NoteSize::Small
    }

    pub fn can_grow(self) -> bool {
        self != NoteSize::Large
    }

    pub(crate) fn font_px(self) -> f32 {
        match self {
            NoteSize::Small => 13.0,
            NoteSize::Medium => 15.5,
            NoteSize::Large => 20.0,
        }
    }

    pub(crate) fn max_card_width(self) -> f32 {
        match self {
            NoteSize::Small => 300.0,
            NoteSize::Medium => 360.0,
            NoteSize::Large => 440.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct NoteStyle {
    pub theme: NoteTheme,
    pub size: NoteSize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteKind {
    AnswerPopup,
    PlacedLabel,
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct RectF {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl RectF {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HitTarget {
    Close,
    Theme(usize),
    SizeDown,
    SizeUp,
    HeaderDrag,
    Body,
    Outside,
}

#[derive(Debug, Clone)]
pub(crate) struct DesktopNote {
    pub id: u64,
    pub kind: NoteKind,
    pub x: i32,
    pub y: i32,
    pub text: String,
    pub caret: usize,
    pub editing: bool,
    pub style: NoteStyle,
    pub hovered: Option<HitTarget>,
}

impl DesktopNote {
    pub fn new(
        id: u64,
        kind: NoteKind,
        x: i32,
        y: i32,
        text: impl Into<String>,
        style: NoteStyle,
        editing: bool,
    ) -> Self {
        let text: String = text.into().chars().take(MAX_NOTE_CHARS).collect();
        let caret = text.chars().count();
        Self {
            id,
            kind,
            x,
            y,
            text,
            caret,
            editing,
            style,
            hovered: None,
        }
    }

    fn byte_index_at_char(&self, char_idx: usize) -> usize {
        self.text
            .char_indices()
            .nth(char_idx)
            .map_or(self.text.len(), |(idx, _)| idx)
    }

    pub fn insert_char(&mut self, ch: char) -> bool {
        if ch.is_control() && ch != '\n' {
            return false;
        }
        if self.text.chars().count() >= MAX_NOTE_CHARS {
            return false;
        }
        let idx = self.byte_index_at_char(self.caret);
        self.text.insert(idx, ch);
        self.caret += 1;
        true
    }

    pub fn insert_str(&mut self, raw: &str) -> bool {
        let mut changed = false;
        for ch in raw.chars() {
            if ch == '\r' {
                continue;
            }
            if ch == '\t' {
                if self.insert_char(' ') {
                    changed = true;
                }
                continue;
            }
            if self.insert_char(ch) {
                changed = true;
            }
        }
        changed
    }

    pub fn backspace(&mut self) -> bool {
        if self.caret == 0 {
            return false;
        }
        let end = self.byte_index_at_char(self.caret);
        let start = self.byte_index_at_char(self.caret - 1);
        self.text.drain(start..end);
        self.caret -= 1;
        true
    }

    pub fn delete_forward(&mut self) -> bool {
        let count = self.text.chars().count();
        if self.caret >= count {
            return false;
        }
        let start = self.byte_index_at_char(self.caret);
        let end = self.byte_index_at_char(self.caret + 1);
        self.text.drain(start..end);
        true
    }

    pub fn move_left(&mut self) -> bool {
        if self.caret == 0 {
            return false;
        }
        self.caret -= 1;
        true
    }

    pub fn move_right(&mut self) -> bool {
        let count = self.text.chars().count();
        if self.caret >= count {
            return false;
        }
        self.caret += 1;
        true
    }

    pub fn move_home(&mut self) -> bool {
        if self.caret == 0 {
            return false;
        }
        self.caret = 0;
        true
    }

    pub fn move_end(&mut self) -> bool {
        let count = self.text.chars().count();
        if self.caret == count {
            return false;
        }
        self.caret = count;
        true
    }
}

#[derive(Debug, Clone)]
pub(crate) struct CardLayout {
    pub width: i32,
    pub height: i32,
    pub card: RectF,
    pub toolbar_bottom: f32,
    pub swatches: [RectF; 5],
    pub size_down: RectF,
    pub size_up: RectF,
    pub close_btn: RectF,
    pub text_x: f32,
    pub text_y: f32,
    pub font_px: f32,
    pub line_h: f32,
    pub lines: Vec<String>,
    pub placeholder: bool,
    pub caret_pos: Option<(usize, f32)>,
}

impl CardLayout {
    pub fn hit_test(&self, px: f32, py: f32) -> HitTarget {
        if !self.card.contains(px, py) {
            return HitTarget::Outside;
        }
        if self.close_btn.contains(px, py) {
            return HitTarget::Close;
        }
        for (i, swatch) in self.swatches.iter().enumerate() {
            if swatch.contains(px, py) {
                return HitTarget::Theme(i);
            }
        }
        if self.size_down.contains(px, py) {
            return HitTarget::SizeDown;
        }
        if self.size_up.contains(px, py) {
            return HitTarget::SizeUp;
        }
        if py <= self.toolbar_bottom {
            return HitTarget::HeaderDrag;
        }
        HitTarget::Body
    }
}

/// Word-wraps `text` into display lines within `max_width`, tracking where `caret_char` lands.
pub(crate) fn wrap_lines_with_caret(
    text: &str,
    font: Option<&Font>,
    px: f32,
    max_width: f32,
    max_lines: usize,
    caret_char: Option<usize>,
) -> (Vec<String>, Option<(usize, f32)>) {
    let limit = max_width.max(60.0);
    let mut lines: Vec<String> = Vec::new();
    let mut caret_pos: Option<(usize, f32)> = None;
    let mut char_cursor: usize = 0;

    let paragraphs: Vec<&str> = if text.is_empty() {
        vec![""]
    } else {
        text.split('\n').collect()
    };

    for (p_idx, para) in paragraphs.iter().enumerate() {
        if lines.len() >= max_lines {
            break;
        }
        if para.is_empty() {
            let line_idx = lines.len();
            if caret_char == Some(char_cursor) {
                caret_pos = Some((line_idx, 0.0));
            }
            lines.push(String::new());
            if p_idx + 1 < paragraphs.len() {
                char_cursor += 1; // newline char
            }
            continue;
        }

        let mut current = String::new();
        let mut line_start_char = char_cursor;
        let mut token_start = 0usize;
        let bytes = para.as_bytes();
        let len = para.len();

        while token_start < len {
            let is_space = bytes[token_start] == b' ';
            let mut token_end = token_start;
            while token_end < len && (bytes[token_end] == b' ') == is_space {
                let ch = para[token_end..].chars().next().unwrap();
                token_end += ch.len_utf8();
            }
            let token = &para[token_start..token_end];
            let token_chars = token.chars().count();

            let candidate = format!("{current}{token}");
            if current.is_empty() || measure_text(&candidate, px, font) <= limit {
                if measure_text(&candidate, px, font) <= limit {
                    current = candidate;
                    char_cursor += token_chars;
                } else {
                    // Single token exceeds line width: split by characters cleanly.
                    for ch in token.chars() {
                        let next = format!("{current}{ch}");
                        if !current.is_empty() && measure_text(&next, px, font) > limit {
                            let line_idx = lines.len();
                            if let Some(target) = caret_char
                                && caret_pos.is_none()
                                && target >= line_start_char
                                && target <= char_cursor
                            {
                                let offset_chars = target - line_start_char;
                                let prefix: String = current.chars().take(offset_chars).collect();
                                caret_pos = Some((line_idx, measure_text(&prefix, px, font)));
                            }
                            lines.push(std::mem::take(&mut current));
                            if lines.len() >= max_lines {
                                break;
                            }
                            line_start_char = char_cursor;
                        }
                        current.push(ch);
                        char_cursor += 1;
                    }
                }
            } else {
                let line_idx = lines.len();
                if let Some(target) = caret_char
                    && caret_pos.is_none()
                    && target >= line_start_char
                    && target <= char_cursor
                {
                    let offset_chars = target - line_start_char;
                    let prefix: String = current.chars().take(offset_chars).collect();
                    caret_pos = Some((line_idx, measure_text(&prefix, px, font)));
                }
                lines.push(std::mem::take(&mut current));
                if lines.len() >= max_lines {
                    break;
                }
                let trimmed = token.trim_start_matches(' ');
                let skipped = token_chars - trimmed.chars().count();
                char_cursor += skipped;
                line_start_char = char_cursor;
                if measure_text(trimmed, px, font) <= limit {
                    current.push_str(trimmed);
                    char_cursor += trimmed.chars().count();
                } else {
                    for ch in trimmed.chars() {
                        let next = format!("{current}{ch}");
                        if !current.is_empty() && measure_text(&next, px, font) > limit {
                            let idx = lines.len();
                            if let Some(target) = caret_char
                                && caret_pos.is_none()
                                && target >= line_start_char
                                && target <= char_cursor
                            {
                                let offset_chars = target - line_start_char;
                                let prefix: String = current.chars().take(offset_chars).collect();
                                caret_pos = Some((idx, measure_text(&prefix, px, font)));
                            }
                            lines.push(std::mem::take(&mut current));
                            if lines.len() >= max_lines {
                                break;
                            }
                            line_start_char = char_cursor;
                        }
                        current.push(ch);
                        char_cursor += 1;
                    }
                }
            }

            if lines.len() >= max_lines {
                break;
            }
            token_start = token_end;
        }

        if lines.len() < max_lines {
            let line_idx = lines.len();
            if let Some(target) = caret_char
                && caret_pos.is_none()
                && target >= line_start_char
                && target <= char_cursor
            {
                let offset_chars = target - line_start_char;
                let prefix: String = current.chars().take(offset_chars).collect();
                caret_pos = Some((line_idx, measure_text(&prefix, px, font)));
            }
            lines.push(current);
        }
        if p_idx + 1 < paragraphs.len() {
            char_cursor += 1;
        }
    }

    if lines.is_empty() {
        lines.push(String::new());
    }

    // Ellipsize last line if text was truncated due to max_lines on an answer popup.
    let truncated = text.chars().count() > char_cursor;
    if truncated && caret_char.is_none() {
        if let Some(last) = lines.last_mut() {
            let ell = "…";
            let ell_w = measure_text(ell, px, font);
            let fitted = crate::typography::fit(last, px, font, (limit - ell_w).max(20.0));
            if fitted.ends_with('…') {
                *last = fitted;
            } else {
                *last = format!("{fitted}…");
            }
        }
    }

    if caret_char.is_some() && caret_pos.is_none() {
        let last_idx = lines.len().saturating_sub(1);
        let w = measure_text(&lines[last_idx], px, font);
        caret_pos = Some((last_idx, w));
    }

    (lines, caret_pos)
}

pub(crate) fn layout_note(note: &DesktopNote, scale: OverlayScale, backing: f32) -> CardLayout {
    let s = (scale.size() * backing.max(1.0)).clamp(0.75, 3.0);
    let pad = (SHADOW_PAD * s).round();
    let toolbar_h = (TOOLBAR_H * s).round();
    let body_pad_x = (14.0 * s).round();
    let body_pad_top = (10.0 * s).round();
    let body_pad_bot = (12.0 * s).round();
    let font_px = note.style.size.font_px() * s * scale.text();
    let line_h = (font_px * 1.38).ceil();
    let min_card_w = (212.0 * s).round();
    let max_card_w = (note.style.size.max_card_width() * s).round().max(min_card_w);
    let max_text_w = (max_card_w - 2.0 * body_pad_x).max(80.0);
    let font = inter(false);

    let placeholder = note.text.is_empty() && note.kind == NoteKind::PlacedLabel;
    let display_text = if placeholder {
        "Type text… (Enter to pin)"
    } else {
        note.text.as_str()
    };
    let max_lines = match note.kind {
        NoteKind::AnswerPopup => 14,
        NoteKind::PlacedLabel => 12,
    };
    let caret_arg = if note.editing {
        Some(if placeholder { 0 } else { note.caret })
    } else {
        None
    };
    let (lines, caret_pos) =
        wrap_lines_with_caret(display_text, font, font_px, max_text_w, max_lines, caret_arg);

    let widest_line = lines
        .iter()
        .map(|l| measure_text(l, font_px, font))
        .fold(0.0f32, f32::max);
    let card_w = (widest_line.ceil() + 2.0 * body_pad_x + 4.0 * s)
        .clamp(min_card_w, max_card_w)
        .round();
    let body_h = (body_pad_top + (lines.len().max(1) as f32) * line_h + body_pad_bot).round();
    let card_h = (toolbar_h + body_h).round();
    let width = (card_w + 2.0 * pad).round() as i32;
    let height = (card_h + 2.0 * pad).round() as i32;

    let card = RectF::new(pad, pad, card_w, card_h);
    let toolbar_bottom = card.y + toolbar_h;

    let btn_h = (20.0 * s).round();
    let btn_y = card.y + ((toolbar_h - btn_h) * 0.5).round();

    let mut swatches = [RectF::default(); 5];
    let swatch_hit = (18.0 * s).round();
    let swatch_gap = (2.0 * s).round();
    let mut sx = card.x + (10.0 * s).round();
    let sy = card.y + ((toolbar_h - swatch_hit) * 0.5).round();
    for slot in &mut swatches {
        *slot = RectF::new(sx, sy, swatch_hit, swatch_hit);
        sx += swatch_hit + swatch_gap;
    }

    let close_w = (22.0 * s).round();
    let size_w = (24.0 * s).round();
    let btn_gap = (4.0 * s).round();
    let close_x = card.x + card.w - (8.0 * s).round() - close_w;
    let size_up_x = close_x - btn_gap - size_w;
    let size_down_x = size_up_x - btn_gap - size_w;

    CardLayout {
        width,
        height,
        card,
        toolbar_bottom,
        swatches,
        size_down: RectF::new(size_down_x, btn_y, size_w, btn_h),
        size_up: RectF::new(size_up_x, btn_y, size_w, btn_h),
        close_btn: RectF::new(close_x, btn_y, close_w, btn_h),
        text_x: card.x + body_pad_x,
        text_y: toolbar_bottom + body_pad_top,
        font_px,
        line_h,
        lines,
        placeholder,
        caret_pos,
    }
}

pub(crate) fn render_note(
    note: &DesktopNote,
    scale: OverlayScale,
    backing: f32,
) -> Option<(CardLayout, Pixmap)> {
    let layout = layout_note(note, scale, backing);
    let mut pixmap = Pixmap::new(layout.width as u32, layout.height as u32)?;
    let s = (scale.size() * backing.max(1.0)).clamp(0.75, 3.0);
    let pal = note.style.theme.palette();
    let radius = CARD_RADIUS * s;

    // Soft multi-pass drop shadow so cards stay crisp on light and dark wallpapers.
    let mut paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    for (spread, dy, alpha) in [(5.0 * s, 3.0 * s, 14), (2.5 * s, 1.5 * s, 26), (1.0 * s, 1.0 * s, 38)] {
        if let Some(shadow) = rounded_rect(
            layout.card.x - spread,
            layout.card.y + dy - spread * 0.6,
            layout.card.w + spread * 2.0,
            layout.card.h + spread * 2.0,
            radius + spread,
        ) {
            paint.set_color(Color::from_rgba8(0, 0, 0, alpha));
            pixmap.fill_path(&shadow, &paint, FillRule::Winding, Transform::identity(), None);
        }
    }

    // Main card surface + border.
    let card_path = rounded_rect(
        layout.card.x,
        layout.card.y,
        layout.card.w,
        layout.card.h,
        radius,
    )?;
    paint.set_color(Color::from_rgba8(pal.bg.0, pal.bg.1, pal.bg.2, pal.bg.3));
    pixmap.fill_path(&card_path, &paint, FillRule::Winding, Transform::identity(), None);

    if note.editing {
        paint.set_color(Color::from_rgba8(pal.accent.0, pal.accent.1, pal.accent.2, 215));
    } else {
        paint.set_color(Color::from_rgba8(
            pal.border.0,
            pal.border.1,
            pal.border.2,
            pal.border.3,
        ));
    }
    pixmap.stroke_path(
        &card_path,
        &paint,
        &Stroke {
            width: (if note.editing { 1.6 } else { 1.1 }) * s,
            ..Stroke::default()
        },
        Transform::identity(),
        None,
    );

    // Subtle divider under toolbar.
    let mut div_pb = PathBuilder::new();
    div_pb.move_to(layout.card.x + 8.0 * s, layout.toolbar_bottom);
    div_pb.line_to(layout.card.x + layout.card.w - 8.0 * s, layout.toolbar_bottom);
    if let Some(div) = div_pb.finish() {
        paint.set_color(Color::from_rgba8(
            pal.divider.0,
            pal.divider.1,
            pal.divider.2,
            pal.divider.3,
        ));
        pixmap.stroke_path(
            &div,
            &paint,
            &Stroke {
                width: (1.0 * s).max(1.0),
                ..Stroke::default()
            },
            Transform::identity(),
            None,
        );
    }

    // Color swatches.
    let selected_idx = note.style.theme.index();
    let dot_r = 5.2 * s;
    for (i, swatch_rect) in layout.swatches.iter().enumerate() {
        let theme = NoteTheme::ALL[i];
        let sw = theme.palette().swatch;
        let cx = swatch_rect.x + swatch_rect.w * 0.5;
        let cy = swatch_rect.y + swatch_rect.h * 0.5;
        if let Some(dot) = circle_path(cx, cy, dot_r) {
            paint.set_color(Color::from_rgba8(sw.0, sw.1, sw.2, 255));
            pixmap.fill_path(&dot, &paint, FillRule::Winding, Transform::identity(), None);
            let ring_alpha = if i == selected_idx {
                245
            } else if note.hovered == Some(HitTarget::Theme(i)) {
                165
            } else {
                90
            };
            let ring_rgb = if i == selected_idx { pal.accent } else { pal.fg };
            paint.set_color(Color::from_rgba8(ring_rgb.0, ring_rgb.1, ring_rgb.2, ring_alpha));
            pixmap.stroke_path(
                &dot,
                &paint,
                &Stroke {
                    width: (if i == selected_idx { 1.7 } else { 1.0 }) * s,
                    ..Stroke::default()
                },
                Transform::identity(),
                None,
            );
        }
    }

    // Size buttons (A- / A+) and close button (×).
    let bold = inter(true);
    let reg = inter(false);
    let btn_font_px = 10.5 * s;
    for (rect, label, target, enabled) in [
        (layout.size_down, "A-", HitTarget::SizeDown, note.style.size.can_shrink()),
        (layout.size_up, "A+", HitTarget::SizeUp, note.style.size.can_grow()),
    ] {
        let hovered = note.hovered == Some(target) && enabled;
        let bg = if hovered { pal.btn_hover } else { pal.btn_bg };
        if let Some(pill) = rounded_rect(rect.x, rect.y, rect.w, rect.h, 5.0 * s) {
            paint.set_color(Color::from_rgba8(bg.0, bg.1, bg.2, bg.3));
            pixmap.fill_path(&pill, &paint, FillRule::Winding, Transform::identity(), None);
        }
        if let Some(f) = bold.or(reg) {
            let tw = measure_text(label, btn_font_px, Some(f));
            let tx = (rect.x + (rect.w - tw) * 0.5).round() as i32;
            let ty = (rect.y + rect.h * 0.5 + btn_font_px * 0.36).round() as i32;
            let color = if enabled { pal.fg } else { pal.muted };
            draw_text(&mut pixmap, f, label, btn_font_px, tx, ty, color);
        }
    }

    // Close button (×).
    let close_hovered = note.hovered == Some(HitTarget::Close);
    if let Some(pill) = rounded_rect(
        layout.close_btn.x,
        layout.close_btn.y,
        layout.close_btn.w,
        layout.close_btn.h,
        5.0 * s,
    ) {
        if close_hovered {
            paint.set_color(Color::from_rgba8(239, 68, 68, 195));
        } else {
            paint.set_color(Color::from_rgba8(
                pal.btn_bg.0,
                pal.btn_bg.1,
                pal.btn_bg.2,
                pal.btn_bg.3,
            ));
        }
        pixmap.fill_path(&pill, &paint, FillRule::Winding, Transform::identity(), None);
    }
    let cx = layout.close_btn.x + layout.close_btn.w * 0.5;
    let cy = layout.close_btn.y + layout.close_btn.h * 0.5;
    let arm = 3.8 * s;
    let mut xpb = PathBuilder::new();
    xpb.move_to(cx - arm, cy - arm);
    xpb.line_to(cx + arm, cy + arm);
    xpb.move_to(cx + arm, cy - arm);
    xpb.line_to(cx - arm, cy + arm);
    if let Some(xpath) = xpb.finish() {
        let xcol = if close_hovered { (255, 255, 255) } else { pal.fg };
        paint.set_color(Color::from_rgba8(xcol.0, xcol.1, xcol.2, 240));
        pixmap.stroke_path(
            &xpath,
            &paint,
            &Stroke {
                width: (1.5 * s).max(1.2),
                line_cap: LineCap::Round,
                ..Stroke::default()
            },
            Transform::identity(),
            None,
        );
    }

    // Body text.
    if let Some(f) = reg.or(bold) {
        let text_color = if layout.placeholder { pal.muted } else { pal.fg };
        for (idx, line) in layout.lines.iter().enumerate() {
            let baseline = (layout.text_y + layout.font_px + idx as f32 * layout.line_h).round() as i32;
            draw_text(
                &mut pixmap,
                f,
                line,
                layout.font_px,
                layout.text_x.round() as i32,
                baseline,
                text_color,
            );
        }
    }

    // Active editing caret.
    if let Some((line_idx, caret_x)) = layout.caret_pos {
        let x = layout.text_x + caret_x + 1.0 * s;
        let y0 = layout.text_y + line_idx as f32 * layout.line_h + 1.0 * s;
        let y1 = y0 + layout.font_px * 1.12;
        let mut cpb = PathBuilder::new();
        cpb.move_to(x, y0);
        cpb.line_to(x, y1);
        if let Some(cpath) = cpb.finish() {
            paint.set_color(Color::from_rgba8(pal.accent.0, pal.accent.1, pal.accent.2, 250));
            pixmap.stroke_path(
                &cpath,
                &paint,
                &Stroke {
                    width: (1.8 * s).max(1.5),
                    line_cap: LineCap::Round,
                    ..Stroke::default()
                },
                Transform::identity(),
                None,
            );
        }
    }

    Some((layout, pixmap))
}

/// Renders the compact SkyDive placement preview card that follows the cursor before clicking.
pub(crate) fn render_picker_preview(
    style: NoteStyle,
    scale: OverlayScale,
    backing: f32,
) -> Option<Pixmap> {
    let s = (scale.size() * backing.max(1.0)).clamp(0.75, 3.0);
    let pal = style.theme.palette();
    let font_bold = inter(true);
    let font_reg = inter(false);
    let title = "Click anywhere to place text";
    let subtitle = "Drag to adjust · Esc to cancel";
    let title_px = 13.0 * s;
    let sub_px = 11.0 * s;
    let pad = (SHADOW_PAD * s).round();
    let inner_x = (12.0 * s).round();
    let content_w = measure_text(title, title_px, font_bold)
        .max(measure_text(subtitle, sub_px, font_reg))
        .ceil();
    let card_w = (content_w + inner_x * 2.0 + 18.0 * s).round();
    let card_h = (52.0 * s).round();
    let w = (card_w + pad * 2.0).round() as u32;
    let h = (card_h + pad * 2.0).round() as u32;
    let mut pixmap = Pixmap::new(w, h)?;
    let mut paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    if let Some(shadow) = rounded_rect(pad - 3.0 * s, pad + 2.0 * s, card_w + 6.0 * s, card_h + 6.0 * s, 13.0 * s) {
        paint.set_color(Color::from_rgba8(0, 0, 0, 28));
        pixmap.fill_path(&shadow, &paint, FillRule::Winding, Transform::identity(), None);
    }
    let card = rounded_rect(pad, pad, card_w, card_h, 11.0 * s)?;
    paint.set_color(Color::from_rgba8(pal.bg.0, pal.bg.1, pal.bg.2, pal.bg.3));
    pixmap.fill_path(&card, &paint, FillRule::Winding, Transform::identity(), None);
    paint.set_color(Color::from_rgba8(pal.accent.0, pal.accent.1, pal.accent.2, 220));
    pixmap.stroke_path(
        &card,
        &paint,
        &Stroke {
            width: 1.4 * s,
            ..Stroke::default()
        },
        Transform::identity(),
        None,
    );
    if let Some(dot) = circle_path(pad + inner_x + 4.0 * s, pad + 18.0 * s, 4.0 * s) {
        paint.set_color(Color::from_rgba8(pal.accent.0, pal.accent.1, pal.accent.2, 255));
        pixmap.fill_path(&dot, &paint, FillRule::Winding, Transform::identity(), None);
    }
    let text_x = (pad + inner_x + 14.0 * s).round() as i32;
    if let Some(f) = font_bold.or(font_reg) {
        draw_text(&mut pixmap, f, title, title_px, text_x, (pad + 22.0 * s).round() as i32, pal.fg);
    }
    if let Some(f) = font_reg.or(font_bold) {
        draw_text(&mut pixmap, f, subtitle, sub_px, text_x, (pad + 40.0 * s).round() as i32, pal.muted);
    }
    Some(pixmap)
}

fn circle_path(cx: f32, cy: f32, r: f32) -> Option<tiny_skia::Path> {
    let segs = 24;
    let mut pb = PathBuilder::new();
    for i in 0..=segs {
        let theta = std::f32::consts::TAU * (i as f32) / (segs as f32);
        let x = cx + r * theta.cos();
        let y = cy + r * theta.sin();
        if i == 0 {
            pb.move_to(x, y);
        } else {
            pb.line_to(x, y);
        }
    }
    pb.close();
    pb.finish()
}

/// Positions a popup beside `(anchor_x, anchor_y)` without covering the pointed item.
/// Prefers right -> left -> below -> above and clamps strictly inside `monitor`.
pub(crate) fn place_beside_anchor(
    anchor: (i32, i32),
    size: (i32, i32),
    monitor: (i32, i32, i32, i32),
) -> (i32, i32) {
    let (ax, ay) = anchor;
    let (w, h) = size;
    let (left, top, right, bottom) = monitor;
    let margin = 8;
    let min_x = left + margin;
    let max_x = (right - w - margin).max(min_x);
    let min_y = top + margin;
    let max_y = (bottom - h - margin).max(min_y);

    let beside_y = (ay - h / 3).clamp(min_y, max_y);
    // 1. Right of pointer
    let rx = ax + ANCHOR_CLEARANCE;
    if rx + w <= right - margin {
        return (rx.max(min_x), beside_y);
    }
    // 2. Left of pointer
    let lx = ax - ANCHOR_CLEARANCE - w;
    if lx >= min_x {
        return (lx.min(max_x), beside_y);
    }
    // 3. Below pointer
    let centered_x = (ax - w / 2).clamp(min_x, max_x);
    let by = ay + ANCHOR_CLEARANCE;
    if by + h <= bottom - margin {
        return (centered_x, by.max(min_y));
    }
    // 4. Above pointer
    let ty = ay - ANCHOR_CLEARANCE - h;
    if ty >= min_y {
        return (centered_x, ty.min(max_y));
    }
    // 5. Fallback clamp
    (centered_x, beside_y)
}

/// Places a user-clicked note so its text starts right where the user clicked, clamped on screen.
pub(crate) fn place_at_click(
    click: (i32, i32),
    layout: &CardLayout,
    monitor: (i32, i32, i32, i32),
) -> (i32, i32) {
    let x = click.0 - layout.text_x.round() as i32;
    let y = click.1 - layout.text_y.round() as i32;
    clamp_origin(x, y, (layout.width, layout.height), monitor)
}

/// Places the live click-to-place preview beside the cursor without blocking the clicked pixel.
pub(crate) fn place_preview_near_cursor(
    cursor: (i32, i32),
    size: (i32, i32),
    monitor: (i32, i32, i32, i32),
) -> (i32, i32) {
    let (cx, cy) = cursor;
    let (w, h) = size;
    let (left, top, right, bottom) = monitor;
    let gap = 18;
    let x = if cx + gap + w <= right - 6 {
        cx + gap
    } else {
        (cx - gap - w).max(left + 6)
    };
    let y = if cy + gap + h <= bottom - 6 {
        cy + gap
    } else {
        (cy - gap - h).max(top + 6)
    };
    clamp_origin(x, y, size, monitor)
}

pub(crate) fn clamp_origin(
    x: i32,
    y: i32,
    size: (i32, i32),
    monitor: (i32, i32, i32, i32),
) -> (i32, i32) {
    let (left, top, right, bottom) = monitor;
    let max_x = (right - size.0).max(left);
    let max_y = (bottom - size.1).max(top);
    (x.clamp(left, max_x), y.clamp(top, max_y))
}

/// Opens an interactive contextual answer popup anchored right beside `(anchor_x, anchor_y)`.
/// Replaces any earlier contextual answer popup while keeping user-placed text notes intact.
pub fn show_pointer_popup(anchor_x: i32, anchor_y: i32, text: &str, scale: OverlayScale) {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return;
    }
    platform::show_pointer_popup(
        anchor_x,
        anchor_y,
        trimmed.chars().take(MAX_NOTE_CHARS).collect(),
        scale,
    );
}

/// Starts interactive SkyDive-style placement mode: hover previews in place, left-click pins an
/// editable draggable text card right where you clicked, right-click or Esc cancels.
pub fn start_place_text(scale: OverlayScale) {
    platform::start_place_text(scale);
}

/// Places a draggable desktop text card directly at `(x, y)` (used programmatically or in tests).
pub fn place_text_at(x: i32, y: i32, text: &str, style: NoteStyle, scale: OverlayScale) {
    platform::place_text_at(
        x,
        y,
        text.chars().take(MAX_NOTE_CHARS).collect(),
        style,
        scale,
    );
}

/// Dismisses open contextual pointer answer popups (e.g. via voice "close popup" / "hide output").
pub fn dismiss_popups() {
    platform::dismiss_popups();
}

/// Clears all desktop answer popups, user-placed text notes, and any active placement preview.
pub fn clear_all() {
    platform::clear_all();
}

/// Updates overlay scale on all active desktop popups and placed text notes.
pub fn resize(scale: OverlayScale) {
    platform::resize(scale);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn default_scale() -> OverlayScale {
        OverlayScale {
            size_percent: 100,
            text_percent: 100,
        }
    }

    #[test]
    fn pointer_popup_avoids_covering_pointed_target_on_every_edge() {
        let mon = (0, 0, 1920, 1080);
        let size = (320, 140);
        for anchor in [
            (200, 300),   // middle-left -> opens to the right
            (1850, 300),  // near right edge -> flips to the left
            (1850, 1040), // bottom-right corner -> flips left & clamps upward
            (40, 20),     // top-left corner -> opens right & clamps downward
        ] {
            let (x, y) = place_beside_anchor(anchor, size, mon);
            assert!(x >= mon.0 && x + size.0 <= mon.2, "x out of bounds for {anchor:?}: {x}");
            assert!(y >= mon.1 && y + size.1 <= mon.3, "y out of bounds for {anchor:?}: {y}");
            let covers_anchor =
                anchor.0 >= x && anchor.0 <= x + size.0 && anchor.1 >= y && anchor.1 <= y + size.1;
            assert!(
                !covers_anchor,
                "popup ({x},{y},{size:?}) must not cover pointed anchor {anchor:?}"
            );
        }
    }

    #[test]
    fn placed_note_hit_testing_distinguishes_controls_drag_and_body() {
        let note = DesktopNote::new(
            1,
            NoteKind::PlacedLabel,
            200,
            200,
            "Click Save here",
            NoteStyle::default(),
            true,
        );
        let (layout, pixmap) = render_note(&note, default_scale(), 1.0).unwrap();
        assert!(pixmap.width() > 200 && pixmap.height() > 60);
        assert!(pixmap.pixels().iter().any(|p| p.alpha() > 200));

        // Close button
        let cx = layout.close_btn.x + layout.close_btn.w * 0.5;
        let cy = layout.close_btn.y + layout.close_btn.h * 0.5;
        assert_eq!(layout.hit_test(cx, cy), HitTarget::Close);

        // Every color swatch
        for (i, sw) in layout.swatches.iter().enumerate() {
            assert_eq!(
                layout.hit_test(sw.x + sw.w * 0.5, sw.y + sw.h * 0.5),
                HitTarget::Theme(i)
            );
        }

        // Size controls
        assert_eq!(
            layout.hit_test(
                layout.size_down.x + layout.size_down.w * 0.5,
                layout.size_down.y + layout.size_down.h * 0.5,
            ),
            HitTarget::SizeDown
        );
        assert_eq!(
            layout.hit_test(
                layout.size_up.x + layout.size_up.w * 0.5,
                layout.size_up.y + layout.size_up.h * 0.5,
            ),
            HitTarget::SizeUp
        );

        // Body & outside
        assert_eq!(
            layout.hit_test(layout.text_x + 12.0, layout.text_y + 8.0),
            HitTarget::Body
        );
        assert_eq!(layout.hit_test(0.0, 0.0), HitTarget::Outside);
    }

    #[test]
    fn note_size_and_theme_change_rendered_card() {
        let small = DesktopNote::new(
            1,
            NoteKind::AnswerPopup,
            0,
            0,
            "This button exports the project as a PNG image.",
            NoteStyle {
                theme: NoteTheme::Midnight,
                size: NoteSize::Small,
            },
            false,
        );
        let large = DesktopNote::new(
            1,
            NoteKind::AnswerPopup,
            0,
            0,
            "This button exports the project as a PNG image.",
            NoteStyle {
                theme: NoteTheme::Amber,
                size: NoteSize::Large,
            },
            false,
        );
        let (l_small, p_small) = render_note(&small, default_scale(), 1.0).unwrap();
        let (l_large, p_large) = render_note(&large, default_scale(), 1.0).unwrap();
        assert!(l_large.height > l_small.height);
        assert!(l_large.font_px > l_small.font_px);
        assert_ne!(p_small.data(), p_large.data());
        assert_eq!(NoteSize::Small.larger().larger(), NoteSize::Large);
        assert_eq!(NoteSize::Large.smaller().smaller(), NoteSize::Small);
    }

    #[test]
    fn inline_editing_handles_unicode_newlines_and_caret_movement() {
        let mut note = DesktopNote::new(1, NoteKind::PlacedLabel, 0, 0, "", NoteStyle::default(), true);
        assert!(note.insert_str("버튼 "));
        assert!(note.insert_str("클릭"));
        assert_eq!(note.text, "버튼 클릭");
        assert!(note.move_left());
        assert!(note.move_left());
        assert!(note.insert_char('\n'));
        assert_eq!(note.text, "버튼 \n클릭");
        assert!(note.backspace());
        assert_eq!(note.text, "버튼 클릭");
        assert!(note.move_home());
        assert!(note.delete_forward());
        assert_eq!(note.text, "튼 클릭");
        assert!(note.move_end());
        assert!(!note.move_right());
        let (layout, _) = render_note(&note, default_scale(), 1.0).unwrap();
        assert!(!layout.placeholder);
        assert!(layout.caret_pos.is_some());
    }

    #[test]
    fn picker_preview_renders_and_stays_on_screen() {
        let pm = render_picker_preview(NoteStyle::default(), default_scale(), 1.0).unwrap();
        assert!(pm.width() > 140 && pm.height() > 40);
        assert!(pm.pixels().iter().any(|p| p.alpha() > 200));
        let mon = (0, 0, 1920, 1080);
        let (px, py) = place_preview_near_cursor((1900, 1060), (pm.width() as i32, pm.height() as i32), mon);
        assert!(px + pm.width() as i32 <= mon.2);
        assert!(py + pm.height() as i32 <= mon.3);
    }
}
