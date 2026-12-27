//! AppKit panel used by the cursor and the screen highlights.
use anyhow::Result;
use buadive_macos::panel::{Image, Panel, rect};
use buadive_macos::{CGPoint, input, windows};
use tiny_skia::Pixmap;

pub(crate) struct Surface(Panel);

impl Surface {
    pub fn new(_annotations: bool) -> Result<Self> {
        Ok(Self(Panel::new()))
    }

    /// Positions are points; the pixmap holds `scale` pixels per point.
    pub fn present(&mut self, x: i32, y: i32, pixmap: &Pixmap, scale: f32, opacity: f32) {
        let (w, h) = (pixmap.width(), pixmap.height());
        let side = |px: u32| f64::from(px) / f64::from(scale);
        let image = Image { rgba: pixmap.data().to_vec(), width: w as usize, height: h as usize };
        self.0.present(image, rect(x.into(), y.into(), side(w), side(h)), opacity.into());
    }

    pub fn hide(&mut self) {
        self.0.hide();
    }

    /// The main thread serves panel events.
    pub fn pump(&self) {}
}

fn at(x: i32, y: i32) -> CGPoint {
    CGPoint { x: x.into(), y: y.into() }
}

/// `(left, top, right, bottom)` of the display holding a point.
pub(crate) fn monitor_bounds(x: i32, y: i32) -> Option<(i32, i32, i32, i32)> {
    let r = windows::display_bounds(at(x, y));
    let (l, t) = (r.origin.x as i32, r.origin.y as i32);
    Some((l, t, l + r.size.width as i32, t + r.size.height as i32))
}

pub(crate) fn scale_at(x: i32, y: i32) -> f32 {
    windows::display_scale(at(x, y)) as f32
}

pub(crate) fn is_escape_pressed() -> bool {
    !crate::input::is_synthetic_escape_active() && input::escape_down()
}
