//! Platform-neutral gesture types and path geometry.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowAction {
    Focus,
    Minimize,
    Maximize,
    Restore,
    Close,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
}

impl MouseButton {
    pub fn from_str_loose(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "middle" | "mid" | "mmb" | "wheel" | "center" => Self::Middle,
            "right" | "rmb" => Self::Right,
            _ => Self::Left,
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Middle => "middle",
            Self::Right => "right",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct DragOptions<'a> {
    pub button: Option<MouseButton>,
    pub modifiers: Option<&'a str>,
    pub hold_ms: Option<u64>,
    pub step_ms: Option<u64>,
    pub steps: Option<i32>,
    /// Use pure relative `MOUSEEVENTF_MOVE` deltas while button is held (essential for
    /// Blender/3D viewport Continuous Grab orbit, pan, zoom, and camera rotation).
    pub relative: bool,
}

/// Splits a total `(dx, dy)` drag into `steps` integer relative deltas whose exact sum equals `(dx, dy)`.
pub fn compute_relative_drag_steps(total_dx: i32, total_dy: i32, steps: i32) -> Vec<(i32, i32)> {
    let n = steps.max(1);
    let mut out = Vec::with_capacity(n as usize);
    let mut acc_x = 0i32;
    let mut acc_y = 0i32;
    for i in 1..=n {
        let target_x = ((total_dx as f64) * (i as f64) / (n as f64)).round() as i32;
        let target_y = ((total_dy as f64) * (i as f64) / (n as f64)).round() as i32;
        out.push((target_x - acc_x, target_y - acc_y));
        acc_x = target_x;
        acc_y = target_y;
    }
    out
}

/// Subdivides a polyline so consecutive points are spaced at most `max_step_px` apart.
pub fn subdivide_polyline(pts: &[(i32, i32)], max_step_px: f64) -> Vec<(i32, i32)> {
    if pts.len() < 2 {
        return pts.to_vec();
    }
    let step_px = max_step_px.max(4.0);
    let mut out = Vec::with_capacity(pts.len() * 2);
    out.push(pts[0]);
    for win in pts.windows(2) {
        let (x0, y0) = win[0];
        let (x1, y1) = win[1];
        let dist = ((x1 - x0) as f64).hypot((y1 - y0) as f64);
        let n = ((dist / step_px).ceil() as usize).clamp(1, 80);
        for i in 1..=n {
            let t = i as f64 / n as f64;
            let ix = (x0 as f64 + (x1 - x0) as f64 * t).round() as i32;
            let iy = (y0 as f64 + (y1 - y0) as f64 * t).round() as i32;
            if out.last().copied() != Some((ix, iy)) {
                out.push((ix, iy));
            }
        }
    }
    out
}

/// Smooth centripetal Catmull-Rom spline resampling for organic Paint/canvas strokes (clouds,
/// birds, hills, trees, waves, handwriting).
pub fn catmull_rom_resample(pts: &[(i32, i32)], spacing_px: f64) -> Vec<(i32, i32)> {
    if pts.len() < 3 {
        return subdivide_polyline(pts, spacing_px);
    }
    let step_px = spacing_px.max(4.0);
    let mut out = Vec::with_capacity(pts.len() * 6);
    out.push(pts[0]);
    let n = pts.len();
    for i in 0..(n - 1) {
        let p0 = if i == 0 { pts[0] } else { pts[i - 1] };
        let p1 = pts[i];
        let p2 = pts[i + 1];
        let p3 = if i + 2 >= n { pts[n - 1] } else { pts[i + 2] };
        let chord = ((p2.0 - p1.0) as f64).hypot((p2.1 - p1.1) as f64);
        let segs = ((chord / step_px).ceil() as usize).clamp(4, 32);
        for s in 1..=segs {
            let t = s as f64 / segs as f64;
            let t2 = t * t;
            let t3 = t2 * t;
            let eval = |a: i32, b: i32, c: i32, d: i32| -> i32 {
                let v = 0.5
                    * ((2.0 * b as f64)
                        + (-a as f64 + c as f64) * t
                        + (2.0 * a as f64 - 5.0 * b as f64 + 4.0 * c as f64 - d as f64) * t2
                        + (-a as f64 + 3.0 * b as f64 - 3.0 * c as f64 + d as f64) * t3);
                v.round() as i32
            };
            let pt = (eval(p0.0, p1.0, p2.0, p3.0), eval(p0.1, p1.1, p2.1, p3.1));
            if out.last().copied() != Some(pt) {
                out.push(pt);
            }
        }
    }
    out
}

/// Generates a closed smooth circle/ellipse polyline around `(cx, cy)`.
pub fn generate_ellipse_points(cx: i32, cy: i32, rx: i32, ry: i32, segments: usize) -> Vec<(i32, i32)> {
    let segs = segments.clamp(12, 96);
    (0..=segs)
        .map(|i| {
            let theta = 2.0 * std::f64::consts::PI * (i as f64) / (segs as f64);
            (
                (cx as f64 + (rx as f64) * theta.cos()).round() as i32,
                (cy as f64 + (ry as f64) * theta.sin()).round() as i32,
            )
        })
        .collect()
}

/// Generates an arc polyline from `start_deg` to `end_deg` (0° = right, 90° = down, -90° = up).
pub fn generate_arc_points(
    cx: i32,
    cy: i32,
    rx: i32,
    ry: i32,
    start_deg: f64,
    end_deg: f64,
    segments: usize,
) -> Vec<(i32, i32)> {
    let segs = segments.clamp(6, 72);
    let a0 = start_deg.to_radians();
    let a1 = end_deg.to_radians();
    (0..=segs)
        .map(|i| {
            let theta = a0 + (a1 - a0) * (i as f64) / (segs as f64);
            (
                (cx as f64 + (rx as f64) * theta.cos()).round() as i32,
                (cy as f64 + (ry as f64) * theta.sin()).round() as i32,
            )
        })
        .collect()
}

/// Generates a closed N-pointed star polyline around `(cx, cy)`.
pub fn generate_star_points(cx: i32, cy: i32, r_outer: i32, r_inner: i32, tips: usize) -> Vec<(i32, i32)> {
    let n = tips.clamp(3, 16);
    let total = n * 2;
    let mut pts = Vec::with_capacity(total + 1);
    for i in 0..=total {
        let r = if i % 2 == 0 { r_outer as f64 } else { r_inner as f64 };
        let theta = -std::f64::consts::FRAC_PI_2 + std::f64::consts::PI * (i as f64) / (n as f64);
        pts.push((
            (cx as f64 + r * theta.cos()).round() as i32,
            (cy as f64 + r * theta.sin()).round() as i32,
        ));
    }
    pts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_mouse_buttons_and_exact_relative_drag_deltas() {
        assert_eq!(MouseButton::from_str_loose("middle"), MouseButton::Middle);
        assert_eq!(MouseButton::from_str_loose("MMB"), MouseButton::Middle);
        assert_eq!(MouseButton::from_str_loose("wheel"), MouseButton::Middle);
        assert_eq!(MouseButton::from_str_loose("right"), MouseButton::Right);
        assert_eq!(MouseButton::from_str_loose("left"), MouseButton::Left);

        let steps = compute_relative_drag_steps(247, -113, 30);
        assert_eq!(steps.len(), 30);
        let sum_x: i32 = steps.iter().map(|p| p.0).sum();
        let sum_y: i32 = steps.iter().map(|p| p.1).sum();
        assert_eq!((sum_x, sum_y), (247, -113));
    }

    #[test]
    fn generates_smooth_curves_ellipses_and_stars_for_paint() {
        let curve = catmull_rom_resample(&[(100, 100), (150, 60), (200, 100), (250, 60)], 10.0);
        assert!(curve.len() >= 15);
        assert_eq!(curve.first().copied(), Some((100, 100)));
        assert_eq!(curve.last().copied(), Some((250, 60)));

        let oval = generate_ellipse_points(500, 500, 80, 60, 24);
        assert_eq!(oval.len(), 25);
        assert_eq!(oval.first(), oval.last());

        let star = generate_star_points(500, 500, 60, 25, 5);
        assert_eq!(star.len(), 11);
        assert_eq!(star.first(), star.last());
    }
}
