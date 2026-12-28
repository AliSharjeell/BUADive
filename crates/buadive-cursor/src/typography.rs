//! Inter is shipped with the app so native overlays and the Rune UI share metrics.
use fontdue::{Font, FontSettings};
use std::sync::OnceLock;
use tiny_skia::Pixmap;

pub const TRACKING: f32 = -0.06;

pub fn inter(semibold: bool) -> Option<&'static Font> {
    static REGULAR: OnceLock<Option<Font>> = OnceLock::new();
    static SEMIBOLD: OnceLock<Option<Font>> = OnceLock::new();
    let (slot, bytes): (_, &[u8]) = if semibold {
        (
            &SEMIBOLD,
            include_bytes!("../../../assets/fonts/Inter-SemiBold.ttf"),
        )
    } else {
        (
            &REGULAR,
            include_bytes!("../../../assets/fonts/Inter-Regular.ttf"),
        )
    };
    slot.get_or_init(|| Font::from_bytes(bytes, FontSettings::default()).ok())
        .as_ref()
}

pub fn advance(width: f32, size: f32) -> f32 {
    (width + size * TRACKING).max(0.)
}

pub fn measure_text(text: &str, px: f32, font: Option<&Font>) -> f32 {
    let Some(f) = font else {
        return text.chars().count() as f32 * px * 0.55;
    };
    text.chars()
        .map(|c| advance(f.metrics(c, px).advance_width, px))
        .sum()
}

pub fn fit(text: &str, px: f32, font: Option<&Font>, limit: f32) -> String {
    let text = text.trim();
    if measure_text(text, px, font) <= limit {
        return text.into();
    }
    let mut width = measure_text("…", px, font);
    for (i, c) in text.char_indices() {
        width += font.map_or(px * 0.55, |f| advance(f.metrics(c, px).advance_width, px));
        if width > limit {
            return format!("{}…", text[..i].trim_end());
        }
    }
    text.into()
}

#[test]
fn bundled_faces_and_tracked_truncation() {
    for bold in [false, true] {
        let font = inter(bold).unwrap();
        let line = fit("Résumé — detailed project notes.pdf", 14., Some(font), 110.);
        assert!(line.ends_with('…'));
        assert!(measure_text(&line, 14., Some(font)) <= 110.);
        assert_eq!(advance(10., 20.), 8.8);
    }
}

pub fn draw_text(
    pixmap: &mut Pixmap,
    font: &Font,
    text: &str,
    px: f32,
    start_x: i32,
    baseline_y: i32,
    rgb: (u8, u8, u8),
) {
    let w = pixmap.width() as i32;
    let h = pixmap.height() as i32;
    let data = pixmap.data_mut();
    let mut pen_x = start_x as f32;

    for ch in text.chars() {
        let (metrics, bitmap) = font.rasterize(ch, px);
        let gx0 = pen_x.round() as i32 + metrics.xmin;
        let gy0 = baseline_y - metrics.height as i32 - metrics.ymin;

        for row in 0..metrics.height {
            let dy = gy0 + row as i32;
            if dy < 0 || dy >= h {
                continue;
            }
            for col in 0..metrics.width {
                let dx = gx0 + col as i32;
                if dx < 0 || dx >= w {
                    continue;
                }
                let cov = bitmap[row * metrics.width + col];
                if cov == 0 {
                    continue;
                }
                let idx = ((dy * w + dx) * 4) as usize;
                let sa = cov as f32 / 255.0;
                let inv = 1.0 - sa;
                data[idx] = (rgb.0 as f32 * sa + data[idx] as f32 * inv).min(255.0) as u8;
                data[idx + 1] = (rgb.1 as f32 * sa + data[idx + 1] as f32 * inv).min(255.0) as u8;
                data[idx + 2] = (rgb.2 as f32 * sa + data[idx + 2] as f32 * inv).min(255.0) as u8;
                data[idx + 3] = (sa * 255.0 + data[idx + 3] as f32 * inv).min(255.0) as u8;
            }
        }
        pen_x += advance(metrics.advance_width, px);
    }
}

/// Text for any background: a contrasting outline keeps it readable without a box behind it.
/// Position and size are in points.
#[allow(clippy::too_many_arguments)]
pub fn draw_outlined(pixmap: &mut Pixmap, font: &Font, text: &str, px: f32, scale: f32, x: f32, baseline: f32, face: (u8, u8, u8), edge: (u8, u8, u8)) {
    let (x, y) = ((x * scale) as i32, (baseline * scale) as i32);
    let radius = (1.6 * scale).round() as i32;
    for dy in -radius..=radius {
        for dx in -radius..=radius {
            if (dx, dy) != (0, 0) && dx * dx + dy * dy <= radius * radius + 1 {
                draw_text(pixmap, font, text, px * scale, x + dx, y + dy, edge);
            }
        }
    }
    draw_text(pixmap, font, text, px * scale, x, y, face);
}

#[test]
fn outlined_text_has_a_light_face_and_dark_edge_but_no_box() {
    let mut pixmap = Pixmap::new(200, 60).unwrap();
    draw_outlined(&mut pixmap, inter(true).unwrap(), "Save", 15., 2., 10., 20., (255, 255, 255), (14, 14, 16));
    let pixels = pixmap.pixels();
    assert!(pixels.iter().any(|p| p.alpha() == 255 && p.red() > 240));
    assert!(pixels.iter().any(|p| p.alpha() == 255 && p.red() < 30));
    let clear = pixels.iter().filter(|p| p.alpha() == 0).count();
    assert!(clear * 2 > pixels.len(), "only the letters should be drawn");
}
